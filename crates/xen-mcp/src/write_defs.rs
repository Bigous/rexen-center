//! The write tools' definitions (`tools/list`): titles, descriptions and
//! argument schemas.

use serde_json::{Map, Value, json};

use crate::config::{Approval, WriteConfig};
use crate::tools::tool;
use crate::write_checks::OBJECT_KINDS;
use crate::writes::ToolSpec;

const ONLY_ALLOWED: &str = "Only VMs the server's write rules allow.";

/// (title, description, properties, required) of write tool `name`.
fn parts(name: &str) -> (&'static str, String, Value, &'static [&'static str]) {
    let vm = json!({"type": "string", "description": "VM UUID or name."});
    let snapshot = json!({"type": "string", "description": "Snapshot UUID or name."});
    let force = json!({"type": "boolean", "description": "Force (hard) instead of a clean operation through the guest (default false)."});
    let sr = json!({"type": "string", "description": "SR UUID or name; it must be in the server's allowed targets."});
    let disk = json!({"type": "string", "description": "The disk: its UUID, its name, or its position on the VM (0, 1…)."});
    let kind =
        json!({"type": "string", "enum": OBJECT_KINDS, "description": "The kind of object."});
    let object = json!({"type": "string", "description": "The object's UUID or name (not needed for the pool)."});
    let only = |text: &str| format!("{text} {ONLY_ALLOWED}");
    match name {
        "vm_start" => ("Start VM", "Start a halted VM. Only VMs in the server's write allow-list.".into(), json!({"vm": vm}), &["vm"]),
        "vm_shutdown" => ("Shut down VM", "Shut a VM down: cleanly through the guest, or forced (power off) with force: true. Only VMs in the server's write allow-list.".into(), json!({"vm": vm, "force": force}), &["vm"]),
        "vm_reboot" => ("Reboot VM", "Reboot a running VM: cleanly, or forced with force: true. Only VMs in the server's write allow-list.".into(), json!({"vm": vm, "force": force}), &["vm"]),
        "vm_suspend" => ("Suspend VM", "Suspend a running VM to disk. Only VMs in the server's write allow-list.".into(), json!({"vm": vm}), &["vm"]),
        "vm_resume" => ("Resume VM", "Resume a suspended VM. Only VMs in the server's write allow-list.".into(), json!({"vm": vm}), &["vm"]),
        "vm_pause" => ("Pause VM", only("Pause a running VM (it stays in memory and stops running)."), json!({"vm": vm}), &["vm"]),
        "vm_unpause" => ("Unpause VM", only("Let a paused VM run again."), json!({"vm": vm}), &["vm"]),
        "vm_snapshot" => (
            "Take snapshot",
            "Take a snapshot of a VM (with memory: true, a checkpoint of a running VM). Only VMs in the server's write allow-list.".into(),
            json!({
                "vm": vm,
                "name": {"type": "string", "description": "The snapshot's name."},
                "description": {"type": "string"},
                "memory": {"type": "boolean", "description": "Include the memory (running VMs only; default false)."}
            }),
            &["vm", "name"],
        ),
        "vm_snapshot_revert" => ("Revert to snapshot", "Revert a VM to one of its snapshots; its current state is lost. Only snapshots of VMs in the server's write allow-list.".into(), json!({"snapshot": snapshot}), &["snapshot"]),
        "vm_snapshot_delete" => ("Delete snapshot", "Delete a snapshot with its own disks. Only snapshots of VMs in the server's write allow-list.".into(), json!({"snapshot": snapshot}), &["snapshot"]),
        "vm_set_memory" => (
            "Set VM memory",
            only("Change a VM's memory: memory_bytes for a fixed amount, or dynamic_min_bytes and dynamic_max_bytes for a range (guests with ballooning). Changing the maximum of a VM that is not halted shuts it down and starts it again, which needs allow_reboot: true."),
            json!({
                "vm": vm,
                "memory_bytes": {"type": "integer", "minimum": 1, "description": "A fixed amount of memory, bytes."},
                "dynamic_min_bytes": {"type": "integer", "minimum": 1},
                "dynamic_max_bytes": {"type": "integer", "minimum": 1},
                "static_max_bytes": {"type": "integer", "minimum": 1, "description": "The most the VM can be given without a restart (default: unchanged, or the dynamic maximum if that is larger)."},
                "allow_reboot": {"type": "boolean", "description": "The user agreed that the VM is shut down and started again (default false)."}
            }),
            &["vm"],
        ),
        "vm_set_name_description" => (
            "Rename VM",
            only("Change a VM's name, its description or both."),
            json!({"vm": vm, "name": {"type": "string"}, "description": {"type": "string"}}),
            &["vm"],
        ),
        "vm_cd_insert" => (
            "Insert ISO",
            only("Load an ISO into a VM's DVD drive."),
            json!({
                "vm": vm,
                "iso": {"type": "string", "description": "ISO UUID or name (see list_isos)."},
                "drive": {"type": "string", "description": "The drive's position, when the VM has several (default: the first)."}
            }),
            &["vm", "iso"],
        ),
        "vm_cd_eject" => (
            "Eject ISO",
            only("Empty a VM's DVD drive."),
            json!({"vm": vm, "drive": {"type": "string", "description": "The drive's position, when the VM has several (default: the first)."}}),
            &["vm"],
        ),
        "vm_vif_add" => (
            "Add network interface",
            only("Add a network interface to a VM. The network must be in the server's allowed targets."),
            json!({
                "vm": vm,
                "network": {"type": "string", "description": "Network UUID or name."},
                "mac": {"type": "string", "description": "MAC address (default: generated by the server)."}
            }),
            &["vm", "network"],
        ),
        "vm_vif_remove" => (
            "Remove network interface",
            only("Remove a network interface from a VM."),
            json!({"vm": vm, "interface": {"type": "string", "description": "The interface's device number (0, 1…), MAC address or UUID."}}),
            &["vm", "interface"],
        ),
        "vm_disk_add" => (
            "Add disk",
            only("Make a new virtual disk on an SR and attach it to a VM."),
            json!({
                "vm": vm,
                "sr": sr,
                "name": {"type": "string", "description": "The disk's name."},
                "description": {"type": "string"},
                "size_bytes": {"type": "integer", "minimum": 1}
            }),
            &["vm", "sr", "name", "size_bytes"],
        ),
        "vm_disk_attach" => (
            "Attach disk",
            only("Attach an existing disk that no other VM uses. The disk's SR must be in the server's allowed targets."),
            json!({
                "vm": vm,
                "disk": {"type": "string", "description": "The disk's UUID or name."},
                "read_only": {"type": "boolean"}
            }),
            &["vm", "disk"],
        ),
        "vm_disk_detach" => ("Detach disk", only("Detach a disk from a VM; the disk and its data are kept."), json!({"vm": vm, "disk": disk}), &["vm", "disk"]),
        "vm_disk_resize" => (
            "Grow disk",
            only("Make a VM's disk larger (a disk cannot shrink). The guest still has to grow its partition and file system."),
            json!({"vm": vm, "disk": disk, "size_bytes": {"type": "integer", "minimum": 1, "description": "The new size, bytes."}}),
            &["vm", "disk", "size_bytes"],
        ),
        "vm_disk_move" => ("Move disk", only("Move one disk of a VM to another SR (storage live migration while the VM runs)."), json!({"vm": vm, "disk": disk, "sr": sr}), &["vm", "disk", "sr"]),
        "vm_disk_delete" => ("Delete disk", only("Delete a disk of a halted VM with its data. This cannot be undone."), json!({"vm": vm, "disk": disk}), &["vm", "disk"]),
        "vm_migrate" => (
            "Migrate VM",
            only("Move a running VM to another server of its pool without stopping it. The server must be in the allowed targets."),
            json!({"vm": vm, "host": {"type": "string", "description": "Host UUID or name."}}),
            &["vm", "host"],
        ),
        "vm_move_storage" => ("Move VM storage", only("Move every disk of a halted VM to another SR. For a running VM, move its disks one at a time with vm_disk_move."), json!({"vm": vm, "sr": sr}), &["vm", "sr"]),
        "vm_create_from_template" => (
            "New VM from template",
            "Make a VM from a template, with the template's CPUs, memory and disks unless said otherwise. Every SR, network and host named must be in the server's allowed targets. The new VM may be managed by the write tools afterwards.".into(),
            json!({
                "template": {"type": "string", "description": "Template UUID or name (see list_templates)."},
                "name": {"type": "string", "description": "The new VM's name."},
                "description": {"type": "string"},
                "sr": {"type": "string", "description": "SR for the disks. Needed when the template makes new disks; for a custom template, a full copy to this SR instead of a fast clone."},
                "networks": {"type": "array", "items": {"type": "string"}, "description": "Networks (UUID or name), one interface each. None: no interface."},
                "host": {"type": "string", "description": "Home server (default: the pool chooses)."},
                "iso": {"type": "string", "description": "ISO to put in the DVD drive (see list_isos)."},
                "memory_bytes": {"type": "integer", "minimum": 1},
                "vcpus": {"type": "integer", "minimum": 1},
                "start": {"type": "boolean", "description": "Start the VM once made (default false)."}
            }),
            &["template", "name"],
        ),
        "vm_clone" => (
            "Copy VM",
            only("Copy a halted VM: a fast clone in the same SRs, or with 'sr' a full copy to that SR. The copy may be managed by the write tools afterwards."),
            json!({"vm": vm, "name": {"type": "string", "description": "The copy's name."}, "description": {"type": "string"}, "sr": sr}),
            &["vm", "name"],
        ),
        "vm_convert_to_template" => ("Convert to template", only("Turn a halted VM into a template. It can no longer be started, and this cannot be undone."), json!({"vm": vm}), &["vm"]),
        "vm_delete" => (
            "Delete VM",
            only("Delete a halted VM. This cannot be undone."),
            json!({
                "vm": vm,
                "delete_disks": {"type": "boolean", "description": "Also delete the disks only this VM uses (default false: they are kept)."},
                "delete_snapshots": {"type": "boolean", "description": "Also delete the VM's snapshots (default false)."}
            }),
            &["vm"],
        ),
        "set_tags" => (
            "Set tags",
            "Add tags to an object and take tags off it. Any VM, host, SR, network or the pool of a server that has write rules. A tag that decides which VMs the write tools may touch cannot be changed here.".into(),
            json!({
                "kind": kind,
                "object": object,
                "add": {"type": "array", "items": {"type": "string"}},
                "remove": {"type": "array", "items": {"type": "string"}}
            }),
            &["kind"],
        ),
        "set_folder" => (
            "Set folder",
            "Put an object in a folder (made if it does not exist), or take it out of its folder. Any VM, host, SR, network or the pool of a server that has write rules.".into(),
            json!({"kind": kind, "object": object, "folder": {"type": "string", "description": "The folder's path, like /Team/Web. Absent or empty: no folder."}}),
            &["kind"],
        ),
        "set_custom_field" => (
            "Set custom field",
            "Set or clear the value of a custom field of an object. The field must exist (custom fields are made in the window).".into(),
            json!({
                "kind": kind,
                "object": object,
                "field": {"type": "string", "description": "The custom field's name."},
                "value": {"type": "string", "description": "The value; a date field takes 2026-11-26 or 2026-11-26T10:00:00Z. Absent or empty: cleared."}
            }),
            &["kind", "field"],
        ),
        "alert_dismiss" => (
            "Dismiss alerts",
            "Dismiss alerts: they are removed from the pool for every user. Servers that have write rules only.".into(),
            json!({"alerts": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "Alert UUIDs (see list_alerts)."}}),
            &["alerts"],
        ),
        _ => ("", String::new(), json!({}), &[]),
    }
}

/// How the configured approval reads in a tool's `confirm` argument.
pub(crate) fn confirm_description(approval: Approval) -> &'static str {
    match approval {
        Approval::Confirm => "Must be true: the user agreed to this change.",
        Approval::Client => {
            "Not needed: the MCP client asks the user to approve the change before it runs."
        }
        Approval::Window => {
            "Not needed: the user approves the change in the ReXen Center window before it runs."
        }
    }
}

/// The definition of one write tool.
pub(crate) fn definition(spec: &ToolSpec, config: &WriteConfig) -> Value {
    let (title, description, properties, required) = parts(spec.name);
    let mut props: Map<String, Value> = properties.as_object().cloned().unwrap_or_default();
    props.insert(
        "dry_run".into(),
        json!({"type": "boolean", "description": "Check everything and say what would be done, without doing it (needs no confirmation)."}),
    );
    props.insert(
        "confirm".into(),
        json!({"type": "boolean", "description": confirm_description(config.approval)}),
    );
    let mut required: Vec<&str> = required.to_vec();
    // Before groups, every write tool required `confirm`; with them, a dry
    // run needs none.
    if config.legacy() {
        required.push("confirm");
    }
    tool(
        spec.name,
        title,
        &description,
        Value::Object(props),
        &required,
        true,
    )
}
