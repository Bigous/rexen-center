//! The inventory export: what the connected pools contain, as CSV files
//! (UTF-8, a header row, RFC 4180 quoting), in a folder or in one ZIP file.
//!
//! The columns are listed in the README and are stable: adding one is
//! fine, renaming one is a breaking change. Sizes are bytes, times are UTC
//! in ISO 8601, booleans are `true` / `false`, lists are joined with `; `,
//! and what a server does not say is left empty. Every row starts with its
//! pool's name and UUID.
//!
//! Only fields an administrator reads in the console are written. The maps
//! that can carry credentials (a PBD's `device_config`, the power-on
//! configuration, `other_config`, `xenstore_data`…) never are.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use xapi::{Host, Network, Ref, Sr, Vm, VmRecord};

use crate::format;
use crate::health::{Check, Finding};
use crate::model::ConnectionModel;
use crate::objects::{self, GuestTools, LinkStatus, VmKind};
use crate::provisioning::{self, BootMode};

/// A table to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Csv {
    /// The file's name, `vms.csv`.
    pub file: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Csv {
    /// The file's text. Lines end with CR LF, as the format asks for.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for row in std::iter::once(&self.columns).chain(&self.rows) {
            for (i, cell) in row.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if cell.contains(['"', ',', '\n', '\r'])
                    || cell.starts_with(' ')
                    || cell.ends_with(' ')
                {
                    out.push('"');
                    out.push_str(&cell.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(cell);
                }
            }
            out.push_str("\r\n");
        }
        out
    }
}

/// A pool to export.
pub struct Source<'a> {
    pub model: &'a ConnectionModel,
    pub findings: &'a [Finding],
    /// Unix seconds.
    pub now: i64,
}

/// `(file, columns)` of every table, in the order they are written.
pub const TABLES: [(&str, &[&str]); 11] = [
    (
        "pools.csv",
        &[
            "pool",
            "pool_uuid",
            "description",
            "coordinator",
            "coordinator_uuid",
            "servers",
            "vms",
            "running_vms",
            "default_storage",
            "default_storage_uuid",
            "ha_enabled",
            "ha_failures_to_tolerate",
            "tags",
        ],
    ),
    (
        "servers.csv",
        &[
            "pool",
            "pool_uuid",
            "name",
            "uuid",
            "description",
            "hostname",
            "address",
            "coordinator",
            "enabled",
            "live",
            "maintenance_mode",
            "product",
            "version",
            "build",
            "xen_version",
            "kernel_version",
            "cpu_model",
            "cpu_sockets",
            "cpus",
            "memory_total_bytes",
            "memory_free_bytes",
            "running_vms",
            "manufacturer",
            "model",
            "serial_number",
            "started",
            "tags",
        ],
    ),
    (
        "server_nics.csv",
        &[
            "pool",
            "pool_uuid",
            "server",
            "server_uuid",
            "name",
            "uuid",
            "device",
            "mac",
            "mtu",
            "vlan",
            "network",
            "network_uuid",
            "link",
            "speed_mbit",
            "management",
            "ip_mode",
            "ip",
            "netmask",
            "gateway",
            "dns",
        ],
    ),
    (
        "vms.csv",
        &[
            "pool",
            "pool_uuid",
            "name",
            "uuid",
            "description",
            "power_state",
            "server",
            "server_uuid",
            "home_server",
            "vcpus",
            "vcpus_max",
            "memory_static_max_bytes",
            "memory_dynamic_min_bytes",
            "memory_dynamic_max_bytes",
            "memory_actual_bytes",
            "os",
            "ip_addresses",
            "guest_tools",
            "guest_tools_version",
            "boot_mode",
            "ha_restart_priority",
            "started",
            "disks",
            "disks_bytes",
            "snapshots",
            "tags",
        ],
    ),
    (
        "vm_disks.csv",
        &[
            "pool",
            "pool_uuid",
            "vm",
            "vm_uuid",
            "position",
            "device",
            "bootable",
            "read_only",
            "attached",
            "disk",
            "disk_uuid",
            "size_bytes",
            "storage",
            "storage_uuid",
        ],
    ),
    (
        "vm_interfaces.csv",
        &[
            "pool",
            "pool_uuid",
            "vm",
            "vm_uuid",
            "uuid",
            "device",
            "mac",
            "mtu",
            "network",
            "network_uuid",
            "attached",
            "ip_addresses",
        ],
    ),
    (
        "snapshots.csv",
        &[
            "pool",
            "pool_uuid",
            "vm",
            "vm_uuid",
            "name",
            "uuid",
            "description",
            "taken",
            "with_memory",
            "scheduled",
            "disks_bytes",
        ],
    ),
    (
        "storage.csv",
        &[
            "pool",
            "pool_uuid",
            "name",
            "uuid",
            "description",
            "type",
            "content",
            "shared",
            "default",
            "server",
            "connected",
            "size_bytes",
            "used_bytes",
            "allocated_bytes",
            "tags",
        ],
    ),
    (
        "disks.csv",
        &[
            "pool",
            "pool_uuid",
            "name",
            "uuid",
            "description",
            "storage",
            "storage_uuid",
            "type",
            "size_bytes",
            "used_bytes",
            "read_only",
            "snapshot",
            "snapshot_of_uuid",
            "attached_to",
            "changed_block_tracking",
            "tags",
        ],
    ),
    (
        "networks.csv",
        &[
            "pool",
            "pool_uuid",
            "name",
            "uuid",
            "description",
            "bridge",
            "vlan",
            "nic",
            "mtu",
            "vm_interfaces",
            "tags",
        ],
    ),
    (
        "health.csv",
        &[
            "pool",
            "pool_uuid",
            "severity",
            "area",
            "check",
            "object_type",
            "object",
            "object_uuid",
            "finding",
            "explanation",
            "ignored",
        ],
    ),
];

fn yes(b: bool) -> String {
    b.to_string()
}

fn join<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> String {
    let items: Vec<S> = items.into_iter().collect();
    let items: Vec<&str> = items.iter().map(AsRef::as_ref).collect();
    items.join("; ")
}

fn sorted(tags: &[String]) -> String {
    let mut tags = tags.to_vec();
    tags.sort_by(|a, b| objects::natural_cmp(a, b));
    join(tags)
}

/// A server's date: empty when it is not set (XAPI's 1970).
fn time(dt: &xapi::DateTime) -> String {
    dt.unix_seconds()
        .filter(|s| *s > 0)
        .map(format::iso_utc)
        .unwrap_or_default()
}

/// A size the server knows: XAPI says -1 (or 0 for a disk's use) otherwise.
fn size(n: i64) -> String {
    if n < 0 { String::new() } else { n.to_string() }
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

fn by_name<'a, C, R>(
    items: impl Iterator<Item = (&'a Ref<C>, &'a R)>,
    name: impl Fn(&R) -> String,
    uuid: impl Fn(&R) -> String,
) -> Vec<(&'a Ref<C>, &'a R)>
where
    R: 'a,
{
    let mut items: Vec<_> = items.collect();
    items.sort_by(|a, b| {
        objects::natural_cmp(&name(a.1), &name(b.1)).then_with(|| uuid(a.1).cmp(&uuid(b.1)))
    });
    items
}

struct Pool<'a> {
    m: &'a ConnectionModel,
    now: i64,
    name: String,
    uuid: String,
}

impl Pool<'_> {
    fn host(&self, r: &Ref<Host>) -> [String; 2] {
        self.m
            .get(r)
            .map(|h| [h.name_label.clone(), h.uuid.clone()])
            .unwrap_or_default()
    }

    fn network(&self, r: &Ref<Network>) -> [String; 2] {
        self.m
            .get(r)
            .map(|n| [objects::network_name(self.m, n), n.uuid.clone()])
            .unwrap_or_default()
    }

    fn sr(&self, r: &Ref<Sr>) -> [String; 2] {
        self.m
            .get(r)
            .map(|s| [s.name_label.clone(), s.uuid.clone()])
            .unwrap_or_default()
    }

    fn row(&self, cells: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut row = vec![self.name.clone(), self.uuid.clone()];
        row.extend(cells);
        row
    }

    fn vms(&self, kind: impl Fn(VmKind) -> bool) -> Vec<(&Ref<Vm>, &VmRecord)> {
        by_name(
            self.m
                .vms
                .iter()
                .map(|(r, v)| (r, &**v))
                .filter(|(_, v)| kind(objects::vm_kind(v))),
            |v| v.name_label.clone(),
            |v| v.uuid.clone(),
        )
    }

    fn pools(&self) -> Vec<Vec<String>> {
        let Some((_, p)) = self.m.pool() else {
            return Vec::new();
        };
        let guests = self.vms(|k| k == VmKind::Guest);
        let running = guests
            .iter()
            .filter(|(_, v)| v.power_state == xapi::VmPowerState::Running)
            .count();
        let mut row = vec![p.name_description.clone()];
        row.extend(self.host(&p.master));
        row.extend([
            self.m.hosts.len().to_string(),
            guests.len().to_string(),
            running.to_string(),
        ]);
        row.extend(self.sr(&p.default_sr));
        row.extend([
            yes(p.ha_enabled),
            p.ha_host_failures_to_tolerate.to_string(),
            sorted(&p.tags),
        ]);
        vec![self.row(row)]
    }

    fn servers(&self) -> Vec<Vec<String>> {
        objects::sorted_hosts(self.m)
            .into_iter()
            .map(|(r, h)| {
                let text = |map: &std::collections::HashMap<String, String>, key: &str| {
                    map.get(key).cloned().unwrap_or_default()
                };
                let memory = objects::host_memory(self.m, h);
                let running = h
                    .resident_vms
                    .iter()
                    .filter_map(|v| self.m.get(v))
                    .filter(|v| !v.is_control_domain)
                    .count();
                self.row([
                    h.name_label.clone(),
                    h.uuid.clone(),
                    h.name_description.clone(),
                    h.hostname.clone(),
                    h.address.clone(),
                    yes(objects::is_coordinator(self.m, r)),
                    yes(h.enabled),
                    yes(objects::host_is_live(self.m, h)),
                    yes(objects::host_in_maintenance(h)),
                    text(&h.software_version, "product_brand"),
                    text(&h.software_version, "product_version"),
                    text(&h.software_version, "build_number"),
                    text(&h.software_version, "xen"),
                    text(&h.software_version, "linux"),
                    text(&h.cpu_info, "modelname"),
                    text(&h.cpu_info, "socket_count"),
                    opt(crate::load::host_cpus(h).map(|n| n as i64)),
                    opt(memory.map(|m| m.total)),
                    opt(memory.map(|m| m.free)),
                    running.to_string(),
                    text(&h.bios_strings, "system-manufacturer"),
                    text(&h.bios_strings, "system-product-name"),
                    text(&h.bios_strings, "system-serial-number"),
                    h.other_config
                        .get("boot_time")
                        .and_then(|t| t.trim_end_matches('.').parse::<f64>().ok())
                        .filter(|t| *t > 0.0)
                        .map(|t| format::iso_utc(t as i64))
                        .unwrap_or_default(),
                    sorted(&h.tags),
                ])
            })
            .collect()
    }

    fn server_nics(&self) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        for (_, h) in objects::sorted_hosts(self.m) {
            let pifs = by_name(
                h.pifs
                    .iter()
                    .filter_map(|r| self.m.pifs.get_key_value(r))
                    .map(|(r, p)| (r, &**p)),
                |p| format!("{} {}", p.device, p.vlan.max(0)),
                |p| p.uuid.clone(),
            );
            for (_, p) in pifs {
                let link = match objects::pif_link_status(self.m, p) {
                    LinkStatus::Connected => "up",
                    LinkStatus::Disconnected => "down",
                    LinkStatus::Unknown => "",
                };
                let speed = self.m.get(&p.metrics).map(|m| m.speed).filter(|s| *s > 0);
                let mut row = vec![
                    h.name_label.clone(),
                    h.uuid.clone(),
                    objects::pif_name(self.m, p),
                    p.uuid.clone(),
                    p.device.clone(),
                    p.mac.clone(),
                    p.mtu.to_string(),
                    opt((p.vlan >= 0).then_some(p.vlan)),
                ];
                row.extend(self.network(&p.network));
                row.extend([
                    link.to_owned(),
                    opt(speed),
                    yes(p.management),
                    p.ip_configuration_mode.as_str().to_owned(),
                    p.ip.clone(),
                    p.netmask.clone(),
                    p.gateway.clone(),
                    p.dns.clone(),
                ]);
                rows.push(self.row(row));
            }
        }
        rows
    }

    fn vm_table(&self) -> Vec<Vec<String>> {
        self.vms(|k| k == VmKind::Guest)
            .into_iter()
            .map(|(_, v)| {
                let (tools, version) = match objects::guest_tools(self.m, v, self.now) {
                    GuestTools::Unknown => ("", None),
                    GuestTools::Missing => ("missing", None),
                    GuestTools::OutOfDate(v) => ("out of date", Some(v)),
                    GuestTools::Installed(v) => ("installed", v),
                };
                let mut ips: Vec<String> = Vec::new();
                for vif in self.vifs(v) {
                    for ip in objects::vif_ip_addresses(self.m, v, &vif.device) {
                        if !ips.contains(&ip) {
                            ips.push(ip);
                        }
                    }
                }
                let disks = provisioning::vm_disks(self.m, v);
                let mut row = vec![
                    v.name_label.clone(),
                    v.uuid.clone(),
                    v.name_description.clone(),
                    v.power_state.as_str().to_owned(),
                ];
                row.extend(self.host(&v.resident_on));
                row.extend([
                    self.host(&v.affinity)[0].clone(),
                    v.vcpus_at_startup.to_string(),
                    v.vcpus_max.to_string(),
                    v.memory_static_max.to_string(),
                    v.memory_dynamic_min.to_string(),
                    v.memory_dynamic_max.to_string(),
                    opt(objects::vm_memory_actual(self.m, v)),
                    objects::vm_os_name(self.m, v).unwrap_or_default(),
                    join(ips),
                    tools.to_owned(),
                    version.unwrap_or_default(),
                    match BootMode::of(v) {
                        BootMode::Bios => "bios",
                        BootMode::Uefi => "uefi",
                        BootMode::UefiSecure => "uefi_secure_boot",
                    }
                    .to_owned(),
                    v.ha_restart_priority.clone(),
                    if v.power_state == xapi::VmPowerState::Running {
                        self.m
                            .get(&v.metrics)
                            .map(|m| time(&m.start_time))
                            .unwrap_or_default()
                    } else {
                        String::new()
                    },
                    disks.len().to_string(),
                    disks
                        .iter()
                        .map(|(_, _, _, d)| d.virtual_size.max(0))
                        .sum::<i64>()
                        .to_string(),
                    provisioning::snapshots(self.m, v).len().to_string(),
                    sorted(&v.tags),
                ]);
                self.row(row)
            })
            .collect()
    }

    fn vifs(&self, vm: &VmRecord) -> Vec<&xapi::VifRecord> {
        let mut vifs: Vec<_> = vm
            .vifs
            .iter()
            .filter_map(|r| self.m.get(r))
            .map(|v| &**v)
            .collect();
        vifs.sort_by(|a, b| objects::natural_cmp(&a.device, &b.device));
        vifs
    }

    fn vm_disks(&self) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        for (_, v) in self.vms(|k| k == VmKind::Guest) {
            for (_, vbd, _, vdi) in provisioning::vm_disks(self.m, v) {
                let mut row = vec![
                    v.name_label.clone(),
                    v.uuid.clone(),
                    vbd.userdevice.clone(),
                    vbd.device.clone(),
                    yes(vbd.bootable),
                    yes(vbd.mode == xapi::VbdMode::Ro),
                    yes(vbd.currently_attached),
                    vdi.name_label.clone(),
                    vdi.uuid.clone(),
                    size(vdi.virtual_size),
                ];
                row.extend(self.sr(&vdi.sr));
                rows.push(self.row(row));
            }
        }
        rows
    }

    fn vm_interfaces(&self) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        for (_, v) in self.vms(|k| k == VmKind::Guest) {
            for vif in self.vifs(v) {
                let mut row = vec![
                    v.name_label.clone(),
                    v.uuid.clone(),
                    vif.uuid.clone(),
                    vif.device.clone(),
                    vif.mac.clone(),
                    vif.mtu.to_string(),
                ];
                row.extend(self.network(&vif.network));
                row.extend([
                    yes(vif.currently_attached),
                    join(objects::vif_ip_addresses(self.m, v, &vif.device)),
                ]);
                rows.push(self.row(row));
            }
        }
        rows
    }

    fn snapshots(&self) -> Vec<Vec<String>> {
        self.vms(|k| k == VmKind::Snapshot)
            .into_iter()
            .map(|(_, s)| {
                let of = self
                    .m
                    .get(&s.snapshot_of)
                    .map(|v| [v.name_label.clone(), v.uuid.clone()])
                    .unwrap_or_default();
                let mut row = of.to_vec();
                row.extend([
                    s.name_label.clone(),
                    s.uuid.clone(),
                    s.name_description.clone(),
                    time(&s.snapshot_time),
                    yes(provisioning::snapshot_has_memory(s)),
                    yes(s.is_vmss_snapshot),
                    provisioning::vm_disks(self.m, s)
                        .iter()
                        .map(|(_, _, _, d)| d.virtual_size.max(0))
                        .sum::<i64>()
                        .to_string(),
                ]);
                self.row(row)
            })
            .collect()
    }

    fn srs(&self) -> Vec<(&Ref<Sr>, &xapi::SrRecord)> {
        by_name(
            self.m
                .srs
                .iter()
                .map(|(r, s)| (r, &**s))
                .filter(|(_, s)| !objects::is_tools_sr(s)),
            |s| s.name_label.clone(),
            |s| s.uuid.clone(),
        )
    }

    fn storage(&self) -> Vec<Vec<String>> {
        let default = self.m.pool().map(|(_, p)| &p.default_sr);
        self.srs()
            .into_iter()
            .map(|(r, s)| {
                self.row([
                    s.name_label.clone(),
                    s.uuid.clone(),
                    s.name_description.clone(),
                    s.r#type.clone(),
                    s.content_type.clone(),
                    yes(s.shared),
                    yes(default == Some(r)),
                    objects::sr_home(self.m, s)
                        .filter(|_| !s.shared)
                        .map(|h| self.host(h)[0].clone())
                        .unwrap_or_default(),
                    yes(!objects::sr_is_detached(self.m, s) && !objects::sr_is_broken(self.m, s)),
                    size(s.physical_size),
                    size(s.physical_utilisation),
                    size(s.virtual_allocation),
                    sorted(&s.tags),
                ])
            })
            .collect()
    }

    fn disks(&self) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        for (r, s) in self.srs() {
            let disks = by_name(
                self.m
                    .vdis
                    .iter()
                    .map(|(r, v)| (r, &**v))
                    .filter(|(_, v)| &v.sr == r && v.managed && !v.missing),
                |v| v.name_label.clone(),
                |v| v.uuid.clone(),
            );
            for (_, v) in disks {
                let mut users: Vec<String> = v
                    .vbds
                    .iter()
                    .filter_map(|b| self.m.get(b))
                    .filter_map(|b| self.m.get(&b.vm))
                    .map(|vm| vm.name_label.clone())
                    .collect();
                users.sort_by(|a, b| objects::natural_cmp(a, b));
                users.dedup();
                rows.push(self.row([
                    v.name_label.clone(),
                    v.uuid.clone(),
                    v.name_description.clone(),
                    s.name_label.clone(),
                    s.uuid.clone(),
                    v.r#type.as_str().to_owned(),
                    size(v.virtual_size),
                    size(v.physical_utilisation),
                    yes(v.read_only),
                    yes(v.is_a_snapshot),
                    opt(self.m.get(&v.snapshot_of).map(|o| o.uuid.clone())),
                    join(users),
                    yes(v.cbt_enabled),
                    sorted(&v.tags),
                ]));
            }
        }
        rows
    }

    fn networks(&self) -> Vec<Vec<String>> {
        by_name(
            self.m
                .networks
                .iter()
                .map(|(r, n)| (r, &**n))
                .filter(|(_, n)| !objects::is_guest_installer_network(n)),
            |n| objects::network_name(self.m, n),
            |n| n.uuid.clone(),
        )
        .into_iter()
        .map(|(_, n)| {
            let coordinator = self.m.pool().map(|(_, p)| &p.master);
            let pif = n
                .pifs
                .iter()
                .filter_map(|r| self.m.get(r))
                .find(|p| Some(&p.host) == coordinator)
                .or_else(|| n.pifs.iter().find_map(|r| self.m.get(r)));
            self.row([
                objects::network_name(self.m, n),
                n.uuid.clone(),
                n.name_description.clone(),
                n.bridge.clone(),
                opt(pif.filter(|p| p.vlan >= 0).map(|p| p.vlan)),
                opt(pif.map(|p| objects::pif_name(self.m, p))),
                n.mtu.to_string(),
                n.vifs.len().to_string(),
                sorted(&n.tags),
            ])
        })
        .collect()
    }

    fn health(&self, findings: &[Finding]) -> Vec<Vec<String>> {
        findings
            .iter()
            .map(|f| {
                self.row([
                    f.severity.id().to_owned(),
                    Check::area(f.check).id().to_owned(),
                    f.check.id().to_owned(),
                    f.object.class().to_owned(),
                    f.name.clone(),
                    f.uuid.clone(),
                    f.statement_en(),
                    f.why_en(),
                    yes(f.ignored),
                ])
            })
            .collect()
    }
}

/// Every table, with the rows of all `sources`.
pub fn tables(sources: &[Source<'_>]) -> Vec<Csv> {
    let mut out: Vec<Csv> = TABLES
        .iter()
        .map(|(file, columns)| Csv {
            file: (*file).to_owned(),
            columns: columns.iter().map(|c| (*c).to_owned()).collect(),
            rows: Vec::new(),
        })
        .collect();
    for source in sources {
        let Some((_, record)) = source.model.pool() else {
            continue;
        };
        let pool = Pool {
            m: source.model,
            now: source.now,
            name: objects::pool_name(source.model, record),
            uuid: record.uuid.clone(),
        };
        let rows = [
            pool.pools(),
            pool.servers(),
            pool.server_nics(),
            pool.vm_table(),
            pool.vm_disks(),
            pool.vm_interfaces(),
            pool.snapshots(),
            pool.storage(),
            pool.disks(),
            pool.networks(),
            pool.health(source.findings),
        ];
        for (csv, rows) in out.iter_mut().zip(rows) {
            debug_assert!(rows.iter().all(|r| r.len() == csv.columns.len()));
            csv.rows.extend(rows);
        }
    }
    out
}

// ---- writing --------------------------------------------------------------------

/// `<path>.tmp`, the name a file has until it is complete.
pub fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

/// Writes `path` as a whole or not at all: to [`tmp_path`] first, renamed
/// when complete.
fn write_with(path: &Path, write: impl FnOnce(&mut fs::File) -> io::Result<()>) -> io::Result<()> {
    let tmp = tmp_path(path);
    let done = (|| {
        let mut file = fs::File::create(&tmp)?;
        write(&mut file)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// Writes one file as a whole or not at all.
pub fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(path, |f| f.write_all(bytes))
}

/// Whether [`write_folder`] would replace files in `dir`.
pub fn folder_has_export(dir: &Path) -> bool {
    TABLES.iter().any(|(file, _)| dir.join(file).exists())
}

/// Writes every table into `dir` (made if missing), replacing an earlier
/// export. All the files are complete before the first one takes its name.
pub fn write_folder(dir: &Path, tables: &[Csv]) -> io::Result<()> {
    let made = !dir.exists();
    fs::create_dir_all(dir)?;
    let paths: Vec<PathBuf> = tables.iter().map(|t| dir.join(&t.file)).collect();
    let done = (|| {
        for (table, path) in tables.iter().zip(&paths) {
            let mut file = fs::File::create(tmp_path(path))?;
            file.write_all(table.text().as_bytes())?;
            file.sync_all()?;
        }
        paths
            .iter()
            .try_for_each(|path| fs::rename(tmp_path(path), path))
    })();
    if done.is_err() {
        for path in &paths {
            let _ = fs::remove_file(tmp_path(path));
        }
        if made {
            // Only when nothing is in it.
            let _ = fs::remove_dir(dir);
        }
    }
    done
}

/// Writes every table into the ZIP file `path`.
pub fn write_zip(path: &Path, tables: &[Csv]) -> io::Result<()> {
    write_with(path, |file| {
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for table in tables {
            zip.start_file(&table.file, options)?;
            zip.write_all(table.text().as_bytes())?;
        }
        zip.finish()?;
        Ok(())
    })
}

#[cfg(test)]
#[path = "inventory_tests.rs"]
mod tests;
