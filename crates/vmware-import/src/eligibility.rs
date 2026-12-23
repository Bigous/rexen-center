//! Which VMs can be imported, and why the others cannot.

use crate::inventory::{Disk, DiskBacking, PowerState, Vm};

/// A reason a VM cannot be imported. Disks are named by their label.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Ineligible {
    #[error("it is powered on")]
    PoweredOn,
    #[error("it is suspended")]
    Suspended,
    #[error("its power state is not known")]
    PowerStateUnknown,
    #[error("it is a template")]
    Template,
    /// The host is disconnected, or the VM's files are gone; `state` is the
    /// server's word for it.
    #[error("the server cannot reach it ({state})")]
    Unreachable { state: String },
    #[error("its settings cannot be read (the user may lack permissions)")]
    SettingsUnreadable,
    #[error("it has snapshots")]
    HasSnapshots,
    /// A disk builds on another one although the VM has no snapshots: a
    /// linked clone, or a snapshot left behind.
    #[error("{disk} depends on a parent disk")]
    DiskHasParent { disk: String },
    #[error("{disk} is a raw device mapping")]
    RawDevice { disk: String },
    #[error("{disk} is an independent disk")]
    IndependentDisk { disk: String },
    /// Multi-writer, or on a controller with bus sharing.
    #[error("{disk} is shared with other virtual machines")]
    SharedDisk { disk: String },
    #[error("{disk} is encrypted")]
    EncryptedDisk { disk: String },
    /// The disk is not flat.
    #[error("{disk} is in a format that cannot be read ({format})")]
    UnreadableFormat { disk: String, format: String },
    /// vSAN and vVol disks are objects, not files that can be downloaded.
    #[error("{disk} is on a {datastore_type} datastore, whose disks cannot be downloaded")]
    ObjectStorage {
        disk: String,
        datastore_type: String,
    },
    #[error("the datastore of {disk} is not visible to this user")]
    DatastoreUnknown { disk: String },
    #[error("the size of {disk} is not valid")]
    BadSize { disk: String },
}

/// Every reason `vm` cannot be imported; none if it can.
///
/// Encryption is judged by the disks: a vTPM makes vSphere encrypt the VM's
/// own files ([`Vm::home_encrypted`]), which an import does not read.
pub fn ineligibilities(vm: &Vm) -> Vec<Ineligible> {
    let mut out = state_reasons(vm.power_state, &vm.connection_state, vm.has_snapshots);
    if vm.template {
        out.push(Ineligible::Template);
    }
    if !vm.readable {
        out.push(Ineligible::SettingsUnreadable);
    }
    for disk in &vm.disks {
        disk_reasons(disk, vm.has_snapshots, &mut out);
    }
    out
}

/// The reasons that come and go while a VM exists.
pub(crate) fn state_reasons(
    power: PowerState,
    connection: &str,
    has_snapshots: bool,
) -> Vec<Ineligible> {
    let mut out = Vec::new();
    match power {
        PowerState::Off => {}
        PowerState::On => out.push(Ineligible::PoweredOn),
        PowerState::Suspended => out.push(Ineligible::Suspended),
        PowerState::Unknown => out.push(Ineligible::PowerStateUnknown),
    }
    if connection != "connected" {
        out.push(Ineligible::Unreachable {
            state: connection.to_owned(),
        });
    }
    if has_snapshots {
        out.push(Ineligible::HasSnapshots);
    }
    out
}

fn disk_reasons(d: &Disk, snapshots: bool, out: &mut Vec<Ineligible>) {
    let disk = || {
        if d.label.is_empty() {
            format!("disk {}", d.key)
        } else {
            d.label.clone()
        }
    };
    let raw = matches!(d.backing, DiskBacking::RawDevice { .. });
    if raw {
        out.push(Ineligible::RawDevice { disk: disk() });
    }
    // With snapshots every disk has a parent, which says nothing more.
    if d.has_parent && !snapshots {
        out.push(Ineligible::DiskHasParent { disk: disk() });
    }
    if d.mode.is_independent() {
        out.push(Ineligible::IndependentDisk { disk: disk() });
    }
    if d.multi_writer || d.controller.shared_bus {
        out.push(Ineligible::SharedDisk { disk: disk() });
    }
    if d.encrypted {
        out.push(Ineligible::EncryptedDisk { disk: disk() });
    }
    let format = match &d.backing {
        DiskBacking::Flat | DiskBacking::RawDevice { .. } => None,
        DiskBacking::Sparse => Some("sparse"),
        DiskBacking::SeSparse => Some("seSparse"),
        DiskBacking::Other(name) if name.is_empty() => Some("unknown"),
        DiskBacking::Other(name) => Some(name.as_str()),
    };
    if let Some(format) = format {
        out.push(Ineligible::UnreadableFormat {
            disk: disk(),
            format: format.to_owned(),
        });
    }
    if ["vsan", "vsanD", "vvol"]
        .iter()
        .any(|t| d.datastore_type.eq_ignore_ascii_case(t))
    {
        out.push(Ineligible::ObjectStorage {
            disk: disk(),
            datastore_type: d.datastore_type.clone(),
        });
    }
    if d.location.is_none() && !raw {
        out.push(Ineligible::DatastoreUnknown { disk: disk() });
    }
    if d.capacity == 0 || !d.capacity.is_multiple_of(512) {
        out.push(Ineligible::BadSize { disk: disk() });
    }
}
