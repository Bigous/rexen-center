//! Storage tabs: a VM's disks (`VMStoragePage`), the SRs of a host or pool
//! (`PhysicalStoragePage`) and the virtual disks of an SR (`SrStoragePage`).
//! The StorageLink "Volume" column of the original is left out.

use std::collections::HashSet;

use xapi::{Host, Ref, SrRecord, VbdMode, VbdRecord, VbdType, VdiRecord, Vm, VmRecord};
use xen_core::format::disk_size;
use xen_core::objects;

use super::general::sr_type_name;
use super::{Ctx, Meter, Table, vm_display_name, yes_no};
use crate::i18n::fill;
use crate::tab_strings::tab_strings;

/// `VDI.SizeText()`: empty for snapshots.
fn vdi_size(vdi: &VdiRecord) -> String {
    if vdi.is_a_snapshot {
        String::new()
    } else {
        disk_size(vdi.virtual_size)
    }
}

/// The columns of a VM's disk list.
pub fn vm_disk_columns() -> Vec<&'static str> {
    let t = tab_strings();
    vec![
        t.col_position,
        t.col_name,
        t.col_description,
        t.col_sr,
        t.col_size,
        t.col_read_only,
        t.col_priority,
        t.col_active,
        t.col_device_path,
    ]
}

/// The cells of one disk of a VM's list (`VMStoragePage`).
pub fn vm_disk_row(ctx: Ctx<'_>, vbd: &VbdRecord, vdi: &VdiRecord) -> Vec<String> {
    let t = tab_strings();
    let m = ctx.model;
    let priority: i64 = vbd
        .qos_algorithm_params
        .get("class")
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let priority = match priority {
        0 => fill(t.priority_lowest, &[("n", "0")]),
        7 => fill(t.priority_highest, &[("n", "7")]),
        n => n.to_string(),
    };
    vec![
        vbd.userdevice.clone(),
        objects::vdi_name(m, vdi),
        vdi.name_description.clone(),
        m.get(&vdi.sr)
            .map(|sr| sr.name_label.clone())
            .unwrap_or_default(),
        vdi_size(vdi),
        yes_no(vbd.mode == VbdMode::Ro),
        priority,
        yes_no(vbd.currently_attached),
        if vbd.device.is_empty() {
            t.unknown_angle.to_owned()
        } else {
            format!("/dev/{}", vbd.device)
        },
    ]
}

/// Whether a VM's disk list shows this disk: not a CD drive, shown
/// (hidden disks only with View > Hidden Objects), not on the tools SR.
pub fn vm_disk_shown(ctx: Ctx<'_>, vbd: &VbdRecord, vdi: &VdiRecord) -> bool {
    vbd.r#type != VbdType::Cd
        && objects::vdi_is_shown(vdi, ctx.show_hidden)
        && ctx
            .model
            .get(&vdi.sr)
            .is_some_and(|sr| !objects::is_tools_sr(sr))
}

/// The disks of a VM (CD drives excluded), by position.
#[cfg(test)]
pub fn vm_disks(ctx: Ctx<'_>, vm: &VmRecord) -> Table {
    let m = ctx.model;
    let mut table = Table::new(vm_disk_columns());
    let mut rows = Vec::new();
    for vbd in vm.vbds.iter().filter_map(|r| m.get(r)) {
        let Some(vdi) = m.get(&vbd.vdi).filter(|v| vm_disk_shown(ctx, vbd, v)) else {
            continue;
        };
        rows.push(vm_disk_row(ctx, vbd, vdi));
    }
    rows.sort_by(|a, b| objects::natural_cmp(&a[0], &b[0]));
    for row in rows {
        table.push(row);
    }
    table
}

/// "{percent}% ({used} used)".
pub fn sr_usage(sr: &SrRecord) -> String {
    let percent = if sr.physical_size > 0 {
        (100.0 * sr.physical_utilisation as f64 / sr.physical_size as f64) as i64
    } else {
        0
    };
    fill(
        tab_strings().usage_value,
        &[
            ("percent", &percent.to_string()),
            ("used", &disk_size(sr.physical_utilisation)),
        ],
    )
}

/// The SRs of a host (its PBDs) or, with `host` `None`, of the whole pool.
pub fn physical_storage(ctx: Ctx<'_>, host: Option<&Ref<Host>>) -> Table {
    let t = tab_strings();
    let m = ctx.model;
    let mut table = Table::new(vec![
        t.col_name,
        t.col_description,
        t.col_type,
        t.col_shared,
        t.col_usage,
        t.col_size,
        t.col_virtual_allocation,
    ]);
    let pbds: Vec<&xapi::PbdRecord> = match host.and_then(|h| m.hosts.get(h)) {
        Some(host) => host
            .pbds
            .iter()
            .filter_map(|p| m.get(p))
            .map(|p| &**p)
            .collect(),
        None => m.pbds.values().map(|p| &**p).collect(),
    };
    let mut seen = HashSet::new();
    let mut srs: Vec<(&Ref<xapi::Sr>, &SrRecord)> = Vec::new();
    for pbd in pbds {
        let Some((sr_ref, sr)) = m.srs.get_key_value(&pbd.sr) else {
            continue;
        };
        if objects::is_tools_sr(sr)
            || !objects::sr_is_shown(sr, ctx.show_hidden)
            || !seen.insert(sr_ref)
        {
            continue;
        }
        srs.push((sr_ref, sr));
    }
    // The original keeps the server's PBD order; a cache has none, so sort
    // by name for a stable list.
    srs.sort_by(|(ra, a), (rb, b)| {
        objects::natural_cmp(&a.name_label, &b.name_label).then_with(|| ra.cmp(rb))
    });
    for (_, sr) in srs {
        let cells = vec![
            sr.name_label.clone(),
            sr.name_description.clone(),
            sr_type_name(ctx, sr),
            yes_no(sr.shared),
            sr_usage(sr),
            disk_size(sr.physical_size),
            disk_size(sr.virtual_allocation),
        ];
        match used_fraction(sr) {
            Some(fraction) => table.push_with_meter(
                cells,
                Meter {
                    column: 4,
                    permille: (fraction * 1000.0).round() as u16,
                    // DVD drives and removable storage are always full.
                    warn: sr.r#type != "udev",
                },
            ),
            None => table.push(cells),
        }
    }
    table
}

/// How full an SR is, from 0 to 1 (none when it reports no size).
pub fn used_fraction(sr: &SrRecord) -> Option<f32> {
    (sr.physical_size > 0)
        .then(|| (sr.physical_utilisation as f64 / sr.physical_size as f64).clamp(0.0, 1.0) as f32)
}

/// What fills an SR: its biggest disks, the rest of them together, the
/// space no disk accounts for, and what is free (this console's own).
#[derive(Debug, Clone, PartialEq)]
pub struct SrUsage {
    pub total: i64,
    pub used: i64,
    /// What the SR's disks could grow to (thin provisioning).
    pub allocated: i64,
    /// The used space in parts, biggest disk first.
    pub parts: Vec<UsagePart>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsagePart {
    pub name: String,
    pub bytes: i64,
    pub kind: PartKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    /// One disk, numbered by size (for its colour).
    Disk(usize),
    /// The smaller disks together.
    OtherDisks,
    /// Used space no disk accounts for (metadata, deleted disks).
    OtherData,
}

/// How many disks of an SR's bar get a part of their own.
const NAMED_DISKS: usize = 5;

/// An SR's usage for its bar: none for an SR that reports no size.
pub fn sr_usage_parts(ctx: Ctx<'_>, sr: &SrRecord) -> Option<SrUsage> {
    if sr.physical_size <= 0 {
        return None;
    }
    let t = tab_strings();
    let m = ctx.model;
    let mut disks: Vec<(String, i64)> = sr
        .vdis
        .iter()
        .filter_map(|r| m.vdis.get(r))
        // A hidden disk's space counts as other data, unnamed.
        .filter(|v| v.physical_utilisation > 0 && objects::vdi_is_shown(v, ctx.show_hidden))
        .map(|v| (objects::vdi_name(m, v), v.physical_utilisation))
        .collect();
    disks.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| objects::natural_cmp(&a.0, &b.0)));
    let used = sr.physical_utilisation.clamp(0, sr.physical_size);
    let mut parts: Vec<UsagePart> = Vec::new();
    let mut accounted = 0;
    for (i, (name, bytes)) in disks.iter().take(NAMED_DISKS).enumerate() {
        parts.push(UsagePart {
            name: name.clone(),
            bytes: *bytes,
            kind: PartKind::Disk(i),
        });
        accounted += bytes;
    }
    let rest = &disks[disks.len().min(NAMED_DISKS)..];
    if !rest.is_empty() {
        let bytes: i64 = rest.iter().map(|d| d.1).sum();
        parts.push(UsagePart {
            name: fill(t.usage_other_disks, &[("count", &rest.len().to_string())]),
            bytes,
            kind: PartKind::OtherDisks,
        });
        accounted += bytes;
    }
    if used > accounted {
        parts.push(UsagePart {
            name: t.usage_other_data.to_owned(),
            bytes: used - accounted,
            kind: PartKind::OtherData,
        });
    }
    Some(SrUsage {
        total: sr.physical_size,
        used,
        allocated: sr.virtual_allocation,
        parts,
    })
}

/// The VMs using a VDI (`VDI.VMsOfVDI`): through VBDs, as a crash dump or as
/// a suspend image. Snapshots are marked.
fn vms_of_vdi(ctx: Ctx<'_>, vdi_ref: &Ref<xapi::Vdi>, vdi: &VdiRecord) -> String {
    let m = ctx.model;
    let mut vms: Vec<(&Ref<Vm>, &VmRecord)> = Vec::new();
    let mut push = |r: &Ref<Vm>| {
        if let Some((r, vm)) = m.vms.get_key_value(r)
            && objects::vm_is_shown(vm, true)
            && !vms.iter().any(|(x, _)| *x == r)
        {
            vms.push((r, vm));
        }
    };
    for vbd in vdi.vbds.iter().filter_map(|r| m.get(r)) {
        push(&vbd.vm);
    }
    for dump in vdi.crash_dumps.iter().filter_map(|r| m.get(r)) {
        push(&dump.vm);
    }
    for (r, vm) in &m.vms {
        if &vm.suspend_vdi == vdi_ref {
            push(r);
        }
    }
    vms.sort_by(|a, b| objects::vm_cmp(*a, *b));
    vms.iter()
        .map(|(_, vm)| {
            if vm.is_a_snapshot {
                fill(tab_strings().snapshot_suffix, &[("name", &vm.name_label)])
            } else {
                vm_display_name(vm)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The virtual disks of an SR.
#[cfg(test)]
pub fn sr_disks(ctx: Ctx<'_>, sr: &SrRecord) -> Table {
    sr_disks_marked(ctx, sr, &[])
}

/// [`sr_disks`] with the rows of `marked` marked (what a finding of the
/// health checks pointed at).
pub fn sr_disks_marked(ctx: Ctx<'_>, sr: &SrRecord, marked: &[Ref<xapi::Vdi>]) -> Table {
    let t = tab_strings();
    let m = ctx.model;
    let mut table = Table::new(vec![
        t.col_name,
        t.col_description,
        t.col_size,
        t.col_vm,
        t.col_cbt,
    ]);
    let mut vdis: Vec<(&Ref<xapi::Vdi>, &VdiRecord)> = sr
        .vdis
        .iter()
        .filter_map(|r| m.vdis.get_key_value(r))
        .map(|(r, v)| (r, &**v))
        .filter(|(_, v)| {
            objects::vdi_is_shown(v, ctx.show_hidden) && !v.sm_config.contains_key("base_mirror")
        })
        .collect();
    // The original keeps the server's order; sort by name for stability.
    vdis.sort_by(|(ra, a), (rb, b)| {
        objects::natural_cmp(&objects::vdi_name(m, a), &objects::vdi_name(m, b))
            .then_with(|| ra.cmp(rb))
    });
    for (r, vdi) in vdis {
        table.push(vec![
            objects::vdi_name(m, vdi),
            vdi.name_description.clone(),
            vdi_size(vdi),
            vms_of_vdi(ctx, r, vdi),
            if vdi.cbt_enabled {
                t.cbt_enabled
            } else {
                t.cbt_disabled
            }
            .to_owned(),
        ]);
        if let Some(row) = table.rows.last_mut() {
            row.marked = marked.contains(r);
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    #[test]
    fn vm_disks_skip_cds_and_hidden_disks() {
        let m = fixture();
        let t = tab_strings();
        let web = &m.vms[&Ref::new("OpaqueRef:vm-web")];
        let table = vm_disks(ctx(&m), web);
        assert_eq!(table.column(t.col_position), ["0", "1"]);
        assert_eq!(table.column(t.col_name), ["web-01 root", "web-01 data"]);
        assert_eq!(table.column(t.col_sr), ["Local storage", "NFS VM storage"]);
        assert_eq!(table.column(t.col_size), ["20 GB", "100 GB"]);
        assert_eq!(table.column(t.col_priority), ["0 (Lowest)", "7 (Highest)"]);
        assert_eq!(table.column(t.col_device_path), ["/dev/xvda", "/dev/xvdb"]);
        assert_eq!(table.column(t.col_active), ["Yes", "Yes"]);
        let db = &m.vms[&Ref::new("OpaqueRef:vm-db")];
        let table = vm_disks(ctx(&m), db);
        assert_eq!(table.column(t.col_device_path), [t.unknown_angle]);
        assert_eq!(table.column(t.col_active), ["No"]);
        // Snapshot disks have no size.
        let snap = &m.vms[&Ref::new("OpaqueRef:vm-web-snap")];
        assert_eq!(vm_disks(ctx(&m), snap).column(t.col_size), [""]);
        let legacy = &m.vms[&Ref::new("OpaqueRef:vm-legacy")];
        assert_eq!(vm_disks(ctx(&m), legacy).column(t.col_read_only), ["Yes"]);
    }

    #[test]
    fn physical_storage_of_host_and_pool() {
        let m = fixture();
        let t = tab_strings();
        let host = Ref::new("OpaqueRef:host-0001");
        let table = physical_storage(ctx(&m), Some(&host));
        assert_eq!(
            table.column(t.col_name),
            ["ISO library", "Local storage", "NFS VM storage"]
        );
        assert_eq!(table.column(t.col_type), ["ISO", "LVM", "NFS"]);
        assert_eq!(table.column(t.col_shared), ["Yes", "No", "Yes"]);
        assert_eq!(
            table.column(t.col_usage),
            ["40% (40 GB used)", "24% (120 GB used)", "29% (600 GB used)"]
        );
        assert_eq!(table.column(t.col_size), ["100 GB", "500 GB", "2 TB"]);
        assert_eq!(table.column(t.col_virtual_allocation)[2], "158 GB");
        let pool = physical_storage(ctx(&m), None);
        assert_eq!(pool.rows.len(), 4);
    }

    #[test]
    fn sr_lists_carry_usage_meters() {
        let m = fixture();
        let host = Ref::new("OpaqueRef:host-0001");
        let table = physical_storage(ctx(&m), Some(&host));
        let permille: Vec<u16> = table
            .rows
            .iter()
            .map(|r| r.meter.expect("a meter").permille)
            .collect();
        assert_eq!(permille, [400, 240, 293]);
        assert!(table.rows.iter().all(|r| r.meter.unwrap().column == 4));
    }

    #[test]
    fn an_sr_s_usage_splits_by_disk() {
        let mut m = fixture();
        let nfs = Ref::new("OpaqueRef:sr-nfs");
        let sr = (*m.srs[&nfs]).clone();
        // Seven disks of 1..7 GB: the five biggest named, two together, and
        // the used space they leave unaccounted for.
        let gb = 1 << 30;
        let mut vdis = Vec::new();
        for i in 1..=7 {
            let r = Ref::<xapi::Vdi>::new(format!("OpaqueRef:vdi-usage-{i}"));
            let v = VdiRecord {
                name_label: format!("disk {i}"),
                physical_utilisation: i * gb,
                sr: nfs.clone(),
                managed: true,
                ..Default::default()
            };
            m.vdis.insert(r.clone(), std::sync::Arc::new(v));
            vdis.push(r);
        }
        let mut sr = sr;
        sr.vdis = vdis;
        sr.physical_size = 100 * gb;
        sr.physical_utilisation = 30 * gb;
        let usage = sr_usage_parts(ctx(&m), &sr).expect("a size");
        assert_eq!(usage.total, 100 * gb);
        assert_eq!(usage.used, 30 * gb);
        let names: Vec<&str> = usage.parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names[..5],
            ["disk 7", "disk 6", "disk 5", "disk 4", "disk 3"]
        );
        assert_eq!(usage.parts[5].kind, PartKind::OtherDisks);
        assert_eq!(usage.parts[5].bytes, 3 * gb);
        assert_eq!(usage.parts[6].kind, PartKind::OtherData);
        assert_eq!(usage.parts[6].bytes, 2 * gb);
        // No size, no bar.
        sr.physical_size = 0;
        assert!(sr_usage_parts(ctx(&m), &sr).is_none());
    }

    #[test]
    fn sr_disks_list_vms_and_hide_hidden_disks() {
        let m = fixture();
        let t = tab_strings();
        let nfs = &m.srs[&Ref::new("OpaqueRef:sr-nfs")];
        let table = sr_disks(ctx(&m), nfs);
        assert_eq!(table.column(t.col_name), ["db-01 root", "web-01 data"]);
        assert_eq!(table.column(t.col_vm), ["db-01", "web-01"]);
        assert_eq!(table.column(t.col_cbt), [t.cbt_disabled, t.cbt_enabled]);
        let hidden = Ctx {
            show_hidden: true,
            connection: None,
            ..ctx(&m)
        };
        assert_eq!(sr_disks(hidden, nfs).rows.len(), 3);
        let local = &m.srs[&Ref::new("OpaqueRef:sr-local-01")];
        let table = sr_disks(ctx(&m), local);
        assert_eq!(
            table.column(t.col_vm),
            ["legacy-app", "web-01", "web-01 before upgrade (snapshot)"]
        );
        assert_eq!(table.column(t.col_size), ["8 GB", "20 GB", ""]);
    }

    #[test]
    fn real_capture_storage_tables_build() {
        let m = capture();
        let c = ctx(&m);
        let total: usize = m.srs.values().map(|sr| sr_disks(c, sr).rows.len()).sum();
        assert!(total > 0);
        for vm in m.vms.values() {
            vm_disks(c, vm);
        }
        assert!(!physical_storage(c, None).rows.is_empty());
    }
}
