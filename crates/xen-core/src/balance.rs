//! The load balancing advisor: which running VMs to move to which hosts of
//! a pool so that no host is overloaded and the load is spread.
//!
//! [`Snapshot::new`] reads the hosts, VMs and measured figures of a pool;
//! [`Snapshot::plan`] proposes moves. Both are pure and deterministic: the
//! same input always gives the same plan. [`crate::balance_run`] asks the
//! server about each proposed move and runs the ones the user accepts;
//! nothing moves on its own.
//!
//! The plan (mode *Performance*, spreading the load):
//!
//! 1. a host's load is the higher of its CPU average and its memory use, in
//!    percent. It is *overloaded* above either threshold; the pool is
//!    *unbalanced* when the most and the least loaded host are further
//!    apart than the margin;
//! 2. the VM of the most loaded host whose move helps most goes to the
//!    least loaded host that can take it, and the figures are worked out
//!    again with the VM there;
//! 3. it stops when nothing is overloaded and the spread is inside the
//!    margin, when no move helps, or after the largest number of moves.
//!
//! VMs tagged [`NO_BALANCE`] stay; VMs sharing an `anti-affinity:<group>`
//! tag are never put together. With high availability on, a move is
//! proposed only if the protected VMs could still restart afterwards.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use xapi::{Host, Ref, Vm, VmPowerState};

use crate::actions::{self, HostMenu, VmAction};
use crate::health::{self, anti_affinity_groups};
use crate::load::{self, LoadData, LoadWindow};
use crate::model::ConnectionModel;
use crate::objects::{self, VmKind};
use crate::{ha, network};

/// The tag of VMs the advisor never moves.
pub const NO_BALANCE: &str = "no-balance";

/// A move must gain this many points to be worth a migration.
const WORTH: f64 = 1.0;

/// More combinations of failed hosts than this are not worked out.
const MAX_FAILURES: usize = 5_000;

/// What the balancing aims at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Spread the load over the hosts.
    #[default]
    Performance,
}

/// The advisor's thresholds (`[health.balance]` in `settings.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BalanceSettings {
    pub mode: Mode,
    /// A host is overloaded above this CPU average, percent.
    pub cpu_percent: u32,
    /// Or above this memory use, percent.
    pub memory_percent: u32,
    /// The pool is unbalanced above this difference, points.
    pub margin: u32,
    pub max_moves: u32,
}

impl Default for BalanceSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Performance,
            cpu_percent: 80,
            memory_percent: 85,
            margin: 25,
            max_moves: 5,
        }
    }
}

/// A host's load, in percent of what it has.
#[derive(Debug, Clone, PartialEq)]
pub struct HostLoad {
    pub host: Ref<Host>,
    pub name: String,
    pub cpu: f64,
    /// The highest minute (or hour) of the window; `None` after a move,
    /// when it is not known.
    pub cpu_peak: Option<f64>,
    pub memory: f64,
    /// Bytes.
    pub memory_total: f64,
    /// Physical CPUs.
    cpus: f64,
}

impl HostLoad {
    /// The higher of the two.
    pub fn load(&self) -> f64 {
        self.cpu.max(self.memory)
    }

    fn free(&self) -> f64 {
        self.memory_total * (100.0 - self.memory) / 100.0
    }
}

/// Why a VM is not considered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Excluded {
    /// Tagged [`NO_BALANCE`].
    Tagged,
    /// Local disks, a local ISO, or a device of the host.
    Pinned,
    /// The server does not offer to migrate it now.
    NotOffered,
    /// The host has no CPU figures for it.
    NoFigures,
}

/// A running VM and what it uses.
#[derive(Debug, Clone, PartialEq)]
pub struct VmLoad {
    pub vm: Ref<Vm>,
    pub uuid: String,
    pub name: String,
    pub host: Ref<Host>,
    /// Average physical CPUs in use.
    pub cpus: f64,
    /// Bytes it takes on its host.
    pub memory: f64,
    pub excluded: Option<Excluded>,
    groups: Vec<String>,
    /// High availability restarts it, needing this much memory, bytes.
    restart: Option<f64>,
}

/// Why the advisor has nothing to work with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotReady {
    /// A pool needs two running, enabled hosts.
    OneHost,
    /// The hosts gave no CPU figures (yet).
    NoFigures,
}

/// A pool's hosts and VMs as measured.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// The enabled hosts with figures, by name.
    pub hosts: Vec<HostLoad>,
    pub vms: Vec<VmLoad>,
    /// Names of the enabled hosts without figures: left alone.
    pub unknown: Vec<String>,
    /// VM and host pairs the console itself rules out (an older version,
    /// another CPU vendor…).
    barred: HashSet<(Ref<Vm>, Ref<Host>)>,
    /// Host failures high availability must survive; 0 without it.
    tolerate: usize,
}

/// Why a move is proposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The host's CPUs are over the threshold.
    Cpu,
    /// The host's memory is.
    Memory,
    /// The hosts differ too much.
    Spread,
}

/// A host's figures before and after a move, percent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    pub cpu: (f64, f64),
    pub memory: (f64, f64),
}

/// One proposed migration.
#[derive(Debug, Clone, PartialEq)]
pub struct Move {
    pub vm: Ref<Vm>,
    pub vm_uuid: String,
    pub vm_name: String,
    pub from: Ref<Host>,
    pub from_name: String,
    pub to: Ref<Host>,
    pub to_name: String,
    pub why: Why,
    /// What it does to the host it leaves and to the one it joins.
    pub leaving: Change,
    pub joining: Change,
}

/// How the pool stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing is overloaded and the spread is inside the margin.
    Balanced,
    /// The moves bring it there.
    Solved,
    /// The moves help, but not all the way.
    Improved,
    /// It is not balanced, and no allowed move helps.
    Stuck,
}

/// The advisor's proposal.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub verdict: Verdict,
    pub moves: Vec<Move>,
}

type Placement = HashMap<Ref<Vm>, Ref<Host>>;

/// Points: how far over the thresholds the hosts are in all, and the
/// spread.
#[derive(Debug, Clone, Copy)]
struct Score {
    excess: f64,
    spread: f64,
}

impl Score {
    fn better_than(self, other: Self) -> bool {
        if self.excess < other.excess - WORTH {
            return true;
        }
        self.excess <= other.excess + 1e-6 && self.spread < other.spread - WORTH
    }

    fn cmp(self, other: Self) -> Ordering {
        self.excess
            .total_cmp(&other.excess)
            .then(self.spread.total_cmp(&other.spread))
    }
}

fn percent(part: f64, whole: f64) -> f64 {
    if whole > 0.0 {
        part / whole * 100.0
    } else {
        0.0
    }
}

impl Snapshot {
    /// Reads `model` and what was measured on it.
    pub fn new(model: &ConnectionModel, load: &LoadData) -> Result<Self, NotReady> {
        let enabled: Vec<_> = objects::sorted_hosts(model)
            .into_iter()
            .filter(|(_, h)| h.enabled && objects::host_is_live(model, h))
            .filter(|(_, h)| !objects::host_in_maintenance(h))
            .collect();
        if enabled.len() < 2 {
            return Err(NotReady::OneHost);
        }
        let mut hosts = Vec::new();
        let mut unknown = Vec::new();
        for (r, h) in &enabled {
            let known = load
                .host(h)
                .and_then(|l| l.cpu)
                .zip(objects::host_memory(model, h).filter(|m| m.total > 0))
                .zip(load::host_cpus(h));
            match known {
                Some(((cpu, memory), cpus)) => hosts.push(HostLoad {
                    host: (*r).clone(),
                    name: h.name_label.clone(),
                    cpu: cpu.average * 100.0,
                    cpu_peak: Some(cpu.peak * 100.0),
                    memory: percent((memory.total - memory.free) as f64, memory.total as f64),
                    memory_total: memory.total as f64,
                    cpus,
                }),
                None => unknown.push(h.name_label.clone()),
            }
        }
        if hosts.len() < 2 {
            return Err(NotReady::NoFigures);
        }
        let pool = model.pool().map(|(_, p)| p);
        let ha_on = pool.is_some_and(|p| p.ha_enabled);
        let mut vms: Vec<VmLoad> = Vec::new();
        let mut barred = HashSet::new();
        for (r, vm) in &model.vms {
            if objects::vm_kind(vm) != VmKind::Guest
                || !matches!(vm.power_state, VmPowerState::Running | VmPowerState::Paused)
                || !hosts.iter().any(|h| h.host == vm.resident_on)
            {
                continue;
            }
            let cpu = load.vm(vm).and_then(|l| l.cpu);
            let offered = vm.power_state == VmPowerState::Running
                && actions::host_menu_available(model, vm, HostMenu::Migrate, false);
            let excluded = if vm.tags.iter().any(|t| t.trim() == NO_BALANCE) {
                Some(Excluded::Tagged)
            } else if !health::pins(model, vm).is_empty() {
                Some(Excluded::Pinned)
            } else if !offered {
                Some(Excluded::NotOffered)
            } else if cpu.is_none() {
                Some(Excluded::NoFigures)
            } else {
                None
            };
            if excluded.is_none() {
                for h in &hosts {
                    let action = VmAction::Migrate(h.host.clone());
                    if h.host != vm.resident_on
                        && !actions::vm_action_available(model, vm, &action, false)
                    {
                        barred.insert((r.clone(), h.host.clone()));
                    }
                }
            }
            let actual = objects::vm_memory_actual(model, vm)
                .filter(|m| *m > 0)
                .unwrap_or(vm.memory_dynamic_max);
            vms.push(VmLoad {
                vm: r.clone(),
                uuid: vm.uuid.clone(),
                name: vm.name_label.clone(),
                host: vm.resident_on.clone(),
                cpus: cpu.map_or(0.0, |c| c.average * load::vm_vcpus(model, vm)),
                memory: (actual + vm.memory_overhead) as f64,
                excluded,
                groups: anti_affinity_groups(vm).map(str::to_owned).collect(),
                restart: (ha_on && ha::priority(vm).is_restart())
                    .then_some((vm.memory_static_max + vm.memory_overhead) as f64),
            });
        }
        vms.sort_by(|a, b| {
            objects::natural_cmp(&a.name, &b.name).then_with(|| a.uuid.cmp(&b.uuid))
        });
        Ok(Self {
            hosts,
            vms,
            unknown,
            barred,
            tolerate: pool
                .filter(|p| p.ha_enabled)
                .map_or(0, |p| p.ha_host_failures_to_tolerate.max(0) as usize),
        })
    }

    fn placement(&self) -> Placement {
        self.vms
            .iter()
            .map(|v| (v.vm.clone(), v.host.clone()))
            .collect()
    }

    /// `hosts` once `vm` moved from one to the other.
    fn moved(hosts: &[HostLoad], vm: &VmLoad, from: &Ref<Host>, to: &Ref<Host>) -> Vec<HostLoad> {
        let mut out = hosts.to_vec();
        for h in &mut out {
            let sign = if &h.host == from {
                -1.0
            } else if &h.host == to {
                1.0
            } else {
                continue;
            };
            h.cpu = (h.cpu + sign * percent(vm.cpus, h.cpus)).clamp(0.0, 100.0);
            h.memory = (h.memory + sign * percent(vm.memory, h.memory_total)).max(0.0);
            h.cpu_peak = None;
        }
        out
    }

    /// The hosts' figures once these VMs run there.
    pub fn after<'a>(
        &self,
        moves: impl IntoIterator<Item = (&'a Ref<Vm>, &'a Ref<Host>)>,
    ) -> Vec<HostLoad> {
        let mut hosts = self.hosts.clone();
        let mut placement = self.placement();
        for (vm, to) in moves {
            let Some(v) = self.vms.iter().find(|v| &v.vm == vm) else {
                continue;
            };
            let from = placement.insert(vm.clone(), to.clone());
            if let Some(from) = from.filter(|f| f != to) {
                hosts = Self::moved(&hosts, v, &from, to);
            }
        }
        hosts
    }

    fn score(hosts: &[HostLoad], s: &BalanceSettings) -> Score {
        let excess = hosts
            .iter()
            .map(|h| {
                (h.cpu - f64::from(s.cpu_percent)).max(0.0)
                    + (h.memory - f64::from(s.memory_percent)).max(0.0)
            })
            .sum();
        let loads = hosts.iter().map(HostLoad::load);
        let most = loads.clone().fold(f64::MIN, f64::max);
        let least = loads.fold(f64::MAX, f64::min);
        Score {
            excess,
            spread: most - least,
        }
    }

    fn balanced(score: Score, s: &BalanceSettings) -> bool {
        score.excess <= 0.0 && score.spread <= f64::from(s.margin)
    }

    /// Whether the protected VMs could restart, whichever hosts fail:
    /// worked out by packing the largest first, so a plan it refuses might
    /// still exist, but one it accepts does.
    fn survives(&self, hosts: &[HostLoad], placement: &Placement) -> bool {
        if self.tolerate == 0 {
            return true;
        }
        if self.tolerate >= hosts.len() {
            return false;
        }
        let mut failed: Vec<usize> = (0..self.tolerate).collect();
        for _ in 0..MAX_FAILURES {
            let mut free: Vec<f64> = hosts
                .iter()
                .enumerate()
                .filter(|(i, _)| !failed.contains(i))
                .map(|(_, h)| h.free())
                .collect();
            let mut restart: Vec<f64> = self
                .vms
                .iter()
                .filter(|v| {
                    placement
                        .get(&v.vm)
                        .is_some_and(|h| failed.iter().any(|i| &hosts[*i].host == h))
                })
                .filter_map(|v| v.restart)
                .collect();
            restart.sort_by(|a, b| b.total_cmp(a));
            for need in restart {
                match free.iter_mut().find(|f| **f >= need) {
                    Some(f) => *f -= need,
                    None => return false,
                }
            }
            // The next combination, in order.
            let n = hosts.len();
            let k = failed.len();
            let Some(i) = (0..k).rev().find(|i| failed[*i] < n - k + i) else {
                return true;
            };
            failed[i] += 1;
            for j in i + 1..k {
                failed[j] = failed[j - 1] + 1;
            }
        }
        // Too many combinations to be sure.
        false
    }

    fn can_take(
        &self,
        vm: &VmLoad,
        to: &HostLoad,
        after: &HostLoad,
        placement: &Placement,
        refused: &HashSet<(Ref<Vm>, Ref<Host>)>,
        s: &BalanceSettings,
    ) -> bool {
        let pair = (vm.vm.clone(), to.host.clone());
        if refused.contains(&pair) || self.barred.contains(&pair) {
            return false;
        }
        if vm.memory > to.free()
            || after.memory > f64::from(s.memory_percent)
            || after.cpu > f64::from(s.cpu_percent)
        {
            return false;
        }
        !self.vms.iter().any(|other| {
            other.vm != vm.vm
                && placement.get(&other.vm) == Some(&to.host)
                && other.groups.iter().any(|g| vm.groups.contains(g))
        })
    }

    /// The moves to propose, without those in `refused` (the server said
    /// no).
    pub fn plan(&self, s: &BalanceSettings, refused: &HashSet<(Ref<Vm>, Ref<Host>)>) -> Plan {
        let mut hosts = self.hosts.clone();
        let mut placement = self.placement();
        let mut moves: Vec<Move> = Vec::new();
        let mut moved: HashSet<Ref<Vm>> = HashSet::new();
        while moves.len() < s.max_moves as usize {
            let now = Self::score(&hosts, s);
            if Self::balanced(now, s) {
                break;
            }
            let Some((next, after)) = self.next_move(&hosts, &placement, &moved, now, refused, s)
            else {
                break;
            };
            placement.insert(next.vm.clone(), next.to.clone());
            // Once is enough: a VM never moves twice in one plan.
            moved.insert(next.vm.clone());
            moves.push(next);
            hosts = after;
        }
        let done = Self::balanced(Self::score(&hosts, s), s);
        let verdict = match (moves.is_empty(), done) {
            (true, true) => Verdict::Balanced,
            (false, true) => Verdict::Solved,
            (false, false) => Verdict::Improved,
            (true, false) => Verdict::Stuck,
        };
        Plan { verdict, moves }
    }

    fn next_move(
        &self,
        hosts: &[HostLoad],
        placement: &Placement,
        moved: &HashSet<Ref<Vm>>,
        now: Score,
        refused: &HashSet<(Ref<Vm>, Ref<Host>)>,
        s: &BalanceSettings,
    ) -> Option<(Move, Vec<HostLoad>)> {
        let mut by_load: Vec<&HostLoad> = hosts.iter().collect();
        // `hosts` is by name, and the sort is stable.
        by_load.sort_by(|a, b| b.load().total_cmp(&a.load()));
        let over = |h: &HostLoad| {
            h.cpu > f64::from(s.cpu_percent) || h.memory > f64::from(s.memory_percent)
        };
        // The most loaded host, then any other that is overloaded.
        let sources = by_load
            .iter()
            .enumerate()
            .filter(|(i, h)| *i == 0 || over(h))
            .map(|(_, h)| *h);
        for from in sources {
            let mut choices: Vec<(Score, &VmLoad, &HostLoad, Vec<HostLoad>)> = Vec::new();
            for vm in &self.vms {
                if vm.excluded.is_some()
                    || moved.contains(&vm.vm)
                    || placement.get(&vm.vm) != Some(&from.host)
                {
                    continue;
                }
                // The least loaded host that can take it.
                let target = by_load
                    .iter()
                    .rev()
                    .filter(|to| to.host != from.host)
                    .find_map(|to| {
                        let after = Self::moved(hosts, vm, &from.host, &to.host);
                        let there = after.iter().find(|h| h.host == to.host)?;
                        self.can_take(vm, to, there, placement, refused, s)
                            .then_some((*to, after))
                    });
                if let Some((to, after)) = target {
                    let score = Self::score(&after, s);
                    if score.better_than(now) {
                        choices.push((score, vm, to, after));
                    }
                }
            }
            // Equal gains: the smaller VM moves faster; then by name.
            choices.sort_by(|a, b| {
                a.0.cmp(b.0)
                    .then(a.1.memory.total_cmp(&b.1.memory))
                    .then_with(|| objects::natural_cmp(&a.1.name, &b.1.name))
                    .then_with(|| a.1.uuid.cmp(&b.1.uuid))
            });
            let held = self.survives(hosts, placement);
            for (_, vm, to, after) in choices {
                let mut then = placement.clone();
                then.insert(vm.vm.clone(), to.host.clone());
                // A plan that does not hold already is no reason to leave
                // the other VMs where they are.
                let may = self.survives(&after, &then) || (!held && vm.restart.is_none());
                if !may {
                    continue;
                }
                let change = |h: &HostLoad| {
                    let then = after.iter().find(|a| a.host == h.host).unwrap_or(h);
                    Change {
                        cpu: (h.cpu, then.cpu),
                        memory: (h.memory, then.memory),
                    }
                };
                let why = if from.cpu > f64::from(s.cpu_percent) {
                    Why::Cpu
                } else if from.memory > f64::from(s.memory_percent) {
                    Why::Memory
                } else {
                    Why::Spread
                };
                let next = Move {
                    vm: vm.vm.clone(),
                    vm_uuid: vm.uuid.clone(),
                    vm_name: vm.name.clone(),
                    from: from.host.clone(),
                    from_name: from.name.clone(),
                    to: to.host.clone(),
                    to_name: to.name.clone(),
                    why,
                    leaving: change(from),
                    joining: change(to),
                };
                return Some((next, after));
            }
        }
        None
    }
}

/// Whether `model` has a pool the advisor can work on.
pub fn available(model: &ConnectionModel) -> bool {
    model.hosts.len() > 1 && network::coordinator(model).is_some()
}

/// The window the figures cover by default.
pub const DEFAULT_WINDOW: LoadWindow = LoadWindow::QuarterHour;

#[cfg(test)]
#[path = "balance_tests.rs"]
mod tests;
