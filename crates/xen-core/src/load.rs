//! How loaded the hosts and VMs of a pool are over a recent window: what
//! the health checks ([`crate::health`]) and the balancing advisor
//! ([`crate::balance`]) read.
//!
//! The figures come from the hosts' RRDs with one `rrd_updates?host=true`
//! request per live host, whose answer has the columns of the host and of
//! every VM running there (never one request per VM). The averages and
//! peaks are computed here; [`crate::health_run`] does the requests.

use std::collections::HashMap;

use xapi::{Host, HostRecord, Ref, VmRecord};
use xen_rrd::{ObjectKind, Updates};

use crate::model::ConnectionModel;

/// The window the averages cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LoadWindow {
    #[default]
    QuarterHour,
    Hour,
    Day,
}

impl LoadWindow {
    pub const ALL: [Self; 3] = [Self::QuarterHour, Self::Hour, Self::Day];

    pub fn seconds(self) -> i64 {
        match self {
            Self::QuarterHour => 15 * 60,
            Self::Hour => 60 * 60,
            Self::Day => 24 * 60 * 60,
        }
    }

    pub fn minutes(self) -> i64 {
        self.seconds() / 60
    }

    /// The archive asked for, by its step: minute rows, or hour rows for a
    /// day (XAPI keeps two hours of the former and a week of the latter).
    pub fn interval(self) -> i64 {
        match self {
            Self::QuarterHour | Self::Hour => 60,
            Self::Day => 3600,
        }
    }
}

/// The average and the highest row of one figure over the window.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Figure {
    pub average: f64,
    pub peak: f64,
}

/// What the RRDs say about one host or VM. `None`: the server has no such
/// data source, or no value in the window.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ObjectLoad {
    /// CPU use as a fraction (0 to 1) of the object's own CPUs.
    pub cpu: Option<Figure>,
    /// A VM's memory, bytes (average).
    pub memory: Option<f64>,
    /// `memory_internal_free` as reported (average); its unit depends on
    /// the object and the release, see [`dom0_free`].
    pub internal_free: Option<f64>,
}

/// A host's clock compared with this computer's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockReading {
    /// The host's time minus this computer's, seconds.
    pub offset: f64,
    /// How far off `offset` can be: half the round trip plus the second
    /// `host.get_servertime` rounds to.
    pub uncertainty: f64,
}

/// What was measured on one connection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadData {
    pub window: LoadWindow,
    /// By object UUID.
    pub objects: HashMap<String, ObjectLoad>,
    pub clocks: HashMap<Ref<Host>, ClockReading>,
    /// Hosts whose figures could not be read in the last round.
    pub failed: Vec<Ref<Host>>,
    /// Finished rounds; 0 while the first one runs (with the figures of the
    /// hosts that have answered so far).
    pub rounds: u64,
}

impl LoadData {
    pub fn host(&self, host: &HostRecord) -> Option<&ObjectLoad> {
        self.objects.get(&host.uuid)
    }

    pub fn vm(&self, vm: &VmRecord) -> Option<&ObjectLoad> {
        self.objects.get(&vm.uuid)
    }

    /// Adds what one host answered, using only rows after `since` (the
    /// host's time).
    pub fn merge(&mut self, updates: &Updates, since: i64) {
        for (uuid, load) in object_loads(updates, since) {
            self.objects.insert(uuid, load);
        }
    }
}

fn is_core(name: &str) -> bool {
    name.strip_prefix("cpu")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The figures of every host and VM in one `rrd_updates` answer.
pub fn object_loads(updates: &Updates, since: i64) -> HashMap<String, ObjectLoad> {
    #[derive(Default)]
    struct Columns {
        /// `cpu_avg` of a host, `cpu_usage` of a VM.
        total: Option<usize>,
        cores: Vec<usize>,
        memory: Option<usize>,
        internal_free: Option<usize>,
    }
    let mut columns: HashMap<&str, Columns> = HashMap::new();
    for (i, id) in updates.legend.iter().enumerate() {
        if !matches!(id.kind, ObjectKind::Host | ObjectKind::Vm) {
            continue;
        }
        let c = columns.entry(id.uuid.as_str()).or_default();
        match id.name.as_str() {
            "cpu_avg" | "cpu_usage" => c.total = Some(i),
            "memory" => c.memory = Some(i),
            "memory_internal_free" => c.internal_free = Some(i),
            n if is_core(n) => c.cores.push(i),
            _ => {}
        }
    }
    let rows: Vec<&[f64]> = updates
        .rows
        .iter()
        .filter(|r| r.t > since)
        .map(|r| r.values.as_slice())
        .collect();
    let value = |row: &[f64], i: usize| row.get(i).copied().filter(|v| v.is_finite());
    let figure = |of: &dyn Fn(&[f64]) -> Option<f64>| -> Option<Figure> {
        let values: Vec<f64> = rows.iter().filter_map(|r| of(r)).collect();
        (!values.is_empty()).then(|| Figure {
            average: values.iter().sum::<f64>() / values.len() as f64,
            peak: values.iter().copied().fold(f64::MIN, f64::max),
        })
    };
    let single = |column: Option<usize>| column.and_then(|i| figure(&|r| value(r, i)));
    columns
        .into_iter()
        .map(|(uuid, c)| {
            // Older releases have no total: the mean of the cores is one.
            let cpu = single(c.total).or_else(|| {
                figure(&|r| {
                    let cores: Vec<f64> = c.cores.iter().filter_map(|i| value(r, *i)).collect();
                    (!cores.is_empty()).then(|| cores.iter().sum::<f64>() / cores.len() as f64)
                })
            });
            let load = ObjectLoad {
                cpu,
                memory: single(c.memory).map(|f| f.average),
                internal_free: single(c.internal_free).map(|f| f.average),
            };
            (uuid.to_owned(), load)
        })
        .collect()
}

/// The control domain's free memory in bytes. Its `memory_internal_free`
/// is in bytes on XCP-ng 8.3 (`xcp_rrdd.ml`: `mem_available`), while a
/// guest's is in KiB and an older dom0's may be: a value that would exceed
/// the domain's memory as KiB is bytes.
pub fn dom0_free(load: &ObjectLoad, dom0_memory: i64) -> Option<f64> {
    let free = load.internal_free?;
    if dom0_memory <= 0 || free < 0.0 {
        return None;
    }
    let total = dom0_memory as f64;
    let bytes = if free * 1024.0 <= total {
        free * 1024.0
    } else {
        free
    };
    (bytes <= total * 1.05).then_some(bytes)
}

/// Physical CPUs of a host: `cpu_info["cpu_count"]`, else its CPU records.
pub fn host_cpus(host: &HostRecord) -> Option<f64> {
    host.cpu_info
        .get("cpu_count")
        .and_then(|n| n.parse::<f64>().ok())
        .or(Some(host.host_cpus.len() as f64))
        .filter(|n| *n > 0.0)
}

/// Virtual CPUs a VM runs with.
pub fn vm_vcpus(model: &ConnectionModel, vm: &VmRecord) -> f64 {
    model
        .get(&vm.metrics)
        .map(|m| m.vcpus_number)
        .filter(|n| *n > 0)
        .unwrap_or(vm.vcpus_at_startup)
        .max(1) as f64
}

#[cfg(test)]
mod tests {
    use xen_rrd::{SourceId, UpdateRow};

    use super::*;

    fn updates(legend: &[&str], rows: &[(i64, &[f64])]) -> Updates {
        Updates {
            start: 0,
            end: 0,
            step: 60,
            legend: legend.iter().map(|l| SourceId::parse(l).unwrap()).collect(),
            rows: rows
                .iter()
                .map(|(t, v)| UpdateRow {
                    t: *t,
                    values: v.to_vec(),
                })
                .collect(),
        }
    }

    #[test]
    fn averages_and_peaks_cover_only_the_window() {
        let u = updates(
            &[
                "AVERAGE:host:h1:cpu_avg",
                "AVERAGE:vm:v1:cpu0",
                "AVERAGE:vm:v1:cpu1",
                "AVERAGE:vm:v1:memory",
                "AVERAGE:sr:s1:cpu_avg",
            ],
            &[
                (300, &[0.6, 0.2, 0.4, 1024.0, 9.0]),
                (240, &[0.2, f64::NAN, 0.1, 2048.0, 9.0]),
                (100, &[1.0, 1.0, 1.0, 9999.0, 9.0]),
            ],
        );
        let loads = object_loads(&u, 200);
        assert_eq!(loads.len(), 2, "SRs have no load");
        let host = loads["h1"].cpu.unwrap();
        assert!((host.average - 0.4).abs() < 1e-9);
        assert!((host.peak - 0.6).abs() < 1e-9);
        // Without cpu_usage, the mean of the cores that have a value.
        let vm = loads["v1"];
        assert!((vm.cpu.unwrap().average - 0.2).abs() < 1e-9);
        assert_eq!(vm.memory, Some(1536.0));
        assert_eq!(vm.internal_free, None);
        // cpu_usage wins over the cores.
        let u = updates(
            &["AVERAGE:vm:v:cpu0", "AVERAGE:vm:v:cpu_usage"],
            &[(10, &[0.9, 0.1])],
        );
        assert_eq!(object_loads(&u, 0)["v"].cpu.unwrap().average, 0.1);
        // Nothing in the window: no figure, not zero.
        assert_eq!(object_loads(&u, 10)["v"].cpu, None);
    }

    #[test]
    fn dom0_free_memory_is_read_in_either_unit() {
        let gib = 1i64 << 30;
        let load = |free: f64| ObjectLoad {
            internal_free: Some(free),
            ..ObjectLoad::default()
        };
        let half = (gib / 2) as f64;
        assert_eq!(dom0_free(&load(half), gib), Some(half), "bytes");
        assert_eq!(dom0_free(&load(half / 1024.0), gib), Some(half), "KiB");
        assert_eq!(dom0_free(&ObjectLoad::default(), gib), None);
        assert_eq!(dom0_free(&load(half), 0), None);
    }

    #[test]
    fn the_real_shaped_answers_give_host_and_vm_figures() {
        let body = include_bytes!("../../../tests/fixtures/rrd/rrd_updates.json");
        let u = xen_rrd::parse_updates(body).unwrap();
        let loads = object_loads(&u, 0);
        assert!(loads.values().any(|l| l.cpu.is_some()));
        for l in loads.values() {
            if let Some(c) = l.cpu {
                assert!(c.peak + 1e-9 >= c.average && c.average >= 0.0);
            }
        }
    }
}
