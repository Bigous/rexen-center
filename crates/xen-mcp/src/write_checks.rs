//! What each write tool asks for, and the checks that turn it into the
//! request the window would send ([`crate::writes`] lists the checks).

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use xapi::{
    Host, HostRecord, Network, Ref, Sr, SrRecord, VbdRecord, Vdi, VdiRecord, Vm, VmPowerState,
    VmRecord,
};
use xen_core::actions::vm_action_available;
use xen_core::memory::{self, MemoryChange, MemoryEdit, MemoryMode};
use xen_core::network::{self, VifSpec};
use xen_core::objects::{self, VmKind};
use xen_core::org::{self, CustomFieldType, CustomFieldValue, OrgObject, OrgRequest};
use xen_core::provisioning::{
    self, BootMode, CopyMode, DiskSource, DiskSpec, InstallMedia, NewVmDisk, NewVmSpec, NewVmVif,
};
use xen_core::{ActionRequest, ConnectionModel, ConnectionView, VmAction, devices, migrate};

use crate::server::{Args, Call, McpServer, SessionState, Slot, ToolError, resolve};
use crate::writes::{Follow, Prepared, action_name, check_roles, not_offered};

/// Arguments every write tool takes.
const COMMON: [&str; 3] = ["server", "confirm", "dry_run"];

/// The kinds of object the organization tools take.
pub(crate) const OBJECT_KINDS: [&str; 5] = ["vm", "host", "sr", "network", "pool"];

/// A lifecycle operation, before its VM is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Life {
    Start,
    Shutdown { force: bool },
    Reboot { force: bool },
    Suspend,
    Resume,
    Pause,
    Unpause,
}

/// What a write tool was asked to do: its arguments, checked for type and
/// name only.
#[derive(Debug, Clone)]
pub(crate) enum Ask {
    Life {
        vm: String,
        life: Life,
    },
    Snapshot {
        vm: String,
        name: String,
        description: String,
        memory: bool,
    },
    Revert {
        snapshot: String,
    },
    DeleteSnapshot {
        snapshot: String,
    },
    SetMemory {
        vm: String,
        fixed: Option<u64>,
        dynamic_min: Option<u64>,
        dynamic_max: Option<u64>,
        static_max: Option<u64>,
        allow_reboot: bool,
    },
    SetNames {
        vm: String,
        name: Option<String>,
        description: Option<String>,
    },
    CdInsert {
        vm: String,
        iso: String,
        drive: Option<String>,
    },
    CdEject {
        vm: String,
        drive: Option<String>,
    },
    VifAdd {
        vm: String,
        network: String,
        mac: Option<String>,
    },
    VifRemove {
        vm: String,
        interface: String,
    },
    DiskAdd {
        vm: String,
        sr: String,
        name: String,
        description: String,
        size: u64,
    },
    DiskAttach {
        vm: String,
        disk: String,
        read_only: bool,
    },
    DiskDetach {
        vm: String,
        disk: String,
    },
    DiskResize {
        vm: String,
        disk: String,
        size: u64,
    },
    DiskMove {
        vm: String,
        disk: String,
        sr: String,
    },
    DiskDelete {
        vm: String,
        disk: String,
    },
    Migrate {
        vm: String,
        host: String,
    },
    MoveStorage {
        vm: String,
        sr: String,
    },
    Create {
        template: String,
        name: String,
        description: String,
        sr: Option<String>,
        networks: Vec<String>,
        host: Option<String>,
        iso: Option<String>,
        memory: Option<u64>,
        vcpus: Option<u64>,
        start: bool,
    },
    Clone {
        vm: String,
        name: String,
        description: String,
        sr: Option<String>,
    },
    ToTemplate {
        vm: String,
    },
    Delete {
        vm: String,
        disks: bool,
        snapshots: bool,
    },
    Tags {
        kind: String,
        object: Option<String>,
        add: Vec<String>,
        remove: Vec<String>,
    },
    Folder {
        kind: String,
        object: Option<String>,
        folder: Option<String>,
    },
    CustomField {
        kind: String,
        object: Option<String>,
        field: String,
        value: Option<String>,
    },
    DismissAlerts {
        alerts: Vec<String>,
    },
}

fn only(args: &Args<'_>, known: &[&str]) -> Result<(), ToolError> {
    let mut all: Vec<&str> = vec!["server"];
    all.extend(known);
    all.extend(&COMMON[1..]);
    args.only(&all)
}

fn owned(value: Option<&str>) -> Option<String> {
    value.map(str::to_owned)
}

fn list(args: &Args<'_>, key: &str) -> Result<Vec<String>, ToolError> {
    Ok(args
        .str_list(key)?
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect())
}

fn kind_and_object(args: &Args<'_>) -> Result<(String, Option<String>), ToolError> {
    let kind = args.req_str("kind")?.to_ascii_lowercase();
    if !OBJECT_KINDS.contains(&kind.as_str()) {
        return Err(ToolError::Invalid(format!(
            "'kind' must be one of: {}",
            OBJECT_KINDS.join(", ")
        )));
    }
    let object = owned(args.str("object")?.filter(|s| !s.trim().is_empty()));
    if object.is_none() && kind != "pool" {
        return Err(ToolError::Invalid("'object' is required".into()));
    }
    Ok((kind, object))
}

/// The arguments of write tool `name`: types and names only.
pub(crate) fn parse(name: &str, args: &Args<'_>) -> Result<Ask, ToolError> {
    let vm = || args.req_str("vm").map(str::to_owned);
    let ask = match name {
        "vm_start" | "vm_suspend" | "vm_resume" | "vm_pause" | "vm_unpause" => {
            only(args, &["vm"])?;
            Ask::Life {
                vm: vm()?,
                life: match name {
                    "vm_start" => Life::Start,
                    "vm_suspend" => Life::Suspend,
                    "vm_resume" => Life::Resume,
                    "vm_pause" => Life::Pause,
                    _ => Life::Unpause,
                },
            }
        }
        "vm_shutdown" | "vm_reboot" => {
            let force = args.bool("force")?.unwrap_or(false);
            only(args, &["vm", "force"])?;
            Ask::Life {
                vm: vm()?,
                life: if name == "vm_shutdown" {
                    Life::Shutdown { force }
                } else {
                    Life::Reboot { force }
                },
            }
        }
        "vm_snapshot" => {
            let name = args.req_str("name")?.to_owned();
            let description = args.str("description")?.unwrap_or_default().to_owned();
            let memory = args.bool("memory")?.unwrap_or(false);
            only(args, &["vm", "name", "description", "memory"])?;
            Ask::Snapshot {
                vm: vm()?,
                name,
                description,
                memory,
            }
        }
        "vm_snapshot_revert" | "vm_snapshot_delete" => {
            only(args, &["snapshot"])?;
            let snapshot = args.req_str("snapshot")?.to_owned();
            if name == "vm_snapshot_revert" {
                Ask::Revert { snapshot }
            } else {
                Ask::DeleteSnapshot { snapshot }
            }
        }
        "vm_set_memory" => {
            only(
                args,
                &[
                    "vm",
                    "memory_bytes",
                    "dynamic_min_bytes",
                    "dynamic_max_bytes",
                    "static_max_bytes",
                    "allow_reboot",
                ],
            )?;
            let ask = Ask::SetMemory {
                vm: vm()?,
                fixed: args.u64("memory_bytes")?,
                dynamic_min: args.u64("dynamic_min_bytes")?,
                dynamic_max: args.u64("dynamic_max_bytes")?,
                static_max: args.u64("static_max_bytes")?,
                allow_reboot: args.bool("allow_reboot")?.unwrap_or(false),
            };
            if let Ask::SetMemory {
                fixed,
                dynamic_min,
                dynamic_max,
                static_max,
                ..
            } = &ask
            {
                let range = dynamic_min.is_some() || dynamic_max.is_some() || static_max.is_some();
                if fixed.is_some() == range {
                    return Err(ToolError::Invalid(
                        "give memory_bytes (a fixed amount), or dynamic_min_bytes and dynamic_max_bytes (a range, with static_max_bytes if the maximum changes)"
                            .into(),
                    ));
                }
                if range && (dynamic_min.is_none() || dynamic_max.is_none()) {
                    return Err(ToolError::Invalid(
                        "a range needs both dynamic_min_bytes and dynamic_max_bytes".into(),
                    ));
                }
            }
            ask
        }
        "vm_set_name_description" => {
            only(args, &["vm", "name", "description"])?;
            let name = owned(args.str("name")?);
            let description = owned(args.str("description")?);
            if name.is_none() && description.is_none() {
                return Err(ToolError::Invalid(
                    "give 'name', 'description' or both".into(),
                ));
            }
            if name.as_deref().is_some_and(|n| n.trim().is_empty()) {
                return Err(ToolError::Invalid("'name' cannot be empty".into()));
            }
            Ask::SetNames {
                vm: vm()?,
                name,
                description,
            }
        }
        "vm_cd_insert" => {
            only(args, &["vm", "iso", "drive"])?;
            Ask::CdInsert {
                vm: vm()?,
                iso: args.req_str("iso")?.to_owned(),
                drive: owned(args.str("drive")?),
            }
        }
        "vm_cd_eject" => {
            only(args, &["vm", "drive"])?;
            Ask::CdEject {
                vm: vm()?,
                drive: owned(args.str("drive")?),
            }
        }
        "vm_vif_add" => {
            only(args, &["vm", "network", "mac"])?;
            Ask::VifAdd {
                vm: vm()?,
                network: args.req_str("network")?.to_owned(),
                mac: owned(args.str("mac")?.filter(|m| !m.trim().is_empty())),
            }
        }
        "vm_vif_remove" => {
            only(args, &["vm", "interface"])?;
            Ask::VifRemove {
                vm: vm()?,
                interface: args.req_str("interface")?.to_owned(),
            }
        }
        "vm_disk_add" => {
            only(args, &["vm", "sr", "name", "description", "size_bytes"])?;
            Ask::DiskAdd {
                vm: vm()?,
                sr: args.req_str("sr")?.to_owned(),
                name: args.req_str("name")?.trim().to_owned(),
                description: args.str("description")?.unwrap_or_default().to_owned(),
                size: required_u64(args, "size_bytes")?,
            }
        }
        "vm_disk_attach" => {
            only(args, &["vm", "disk", "read_only"])?;
            Ask::DiskAttach {
                vm: vm()?,
                disk: args.req_str("disk")?.to_owned(),
                read_only: args.bool("read_only")?.unwrap_or(false),
            }
        }
        "vm_disk_detach" | "vm_disk_delete" => {
            only(args, &["vm", "disk"])?;
            let disk = args.req_str("disk")?.to_owned();
            if name == "vm_disk_detach" {
                Ask::DiskDetach { vm: vm()?, disk }
            } else {
                Ask::DiskDelete { vm: vm()?, disk }
            }
        }
        "vm_disk_resize" => {
            only(args, &["vm", "disk", "size_bytes"])?;
            Ask::DiskResize {
                vm: vm()?,
                disk: args.req_str("disk")?.to_owned(),
                size: required_u64(args, "size_bytes")?,
            }
        }
        "vm_disk_move" => {
            only(args, &["vm", "disk", "sr"])?;
            Ask::DiskMove {
                vm: vm()?,
                disk: args.req_str("disk")?.to_owned(),
                sr: args.req_str("sr")?.to_owned(),
            }
        }
        "vm_migrate" => {
            only(args, &["vm", "host"])?;
            Ask::Migrate {
                vm: vm()?,
                host: args.req_str("host")?.to_owned(),
            }
        }
        "vm_move_storage" => {
            only(args, &["vm", "sr"])?;
            Ask::MoveStorage {
                vm: vm()?,
                sr: args.req_str("sr")?.to_owned(),
            }
        }
        "vm_create_from_template" => {
            only(
                args,
                &[
                    "template",
                    "name",
                    "description",
                    "sr",
                    "networks",
                    "host",
                    "iso",
                    "memory_bytes",
                    "vcpus",
                    "start",
                ],
            )?;
            Ask::Create {
                template: args.req_str("template")?.to_owned(),
                name: args.req_str("name")?.trim().to_owned(),
                description: args.str("description")?.unwrap_or_default().to_owned(),
                sr: owned(args.str("sr")?),
                networks: list(args, "networks")?,
                host: owned(args.str("host")?),
                iso: owned(args.str("iso")?),
                memory: args.u64("memory_bytes")?,
                vcpus: args.u64("vcpus")?,
                start: args.bool("start")?.unwrap_or(false),
            }
        }
        "vm_clone" => {
            only(args, &["vm", "name", "description", "sr"])?;
            Ask::Clone {
                vm: vm()?,
                name: args.req_str("name")?.trim().to_owned(),
                description: args.str("description")?.unwrap_or_default().to_owned(),
                sr: owned(args.str("sr")?),
            }
        }
        "vm_convert_to_template" => {
            only(args, &["vm"])?;
            Ask::ToTemplate { vm: vm()? }
        }
        "vm_delete" => {
            only(args, &["vm", "delete_disks", "delete_snapshots"])?;
            Ask::Delete {
                vm: vm()?,
                disks: args.bool("delete_disks")?.unwrap_or(false),
                snapshots: args.bool("delete_snapshots")?.unwrap_or(false),
            }
        }
        "set_tags" => {
            only(args, &["kind", "object", "add", "remove"])?;
            let (kind, object) = kind_and_object(args)?;
            let (add, remove) = (list(args, "add")?, list(args, "remove")?);
            if add.is_empty() && remove.is_empty() {
                return Err(ToolError::Invalid(
                    "give the tags to 'add', to 'remove' or both".into(),
                ));
            }
            Ask::Tags {
                kind,
                object,
                add,
                remove,
            }
        }
        "set_folder" => {
            only(args, &["kind", "object", "folder"])?;
            let (kind, object) = kind_and_object(args)?;
            Ask::Folder {
                kind,
                object,
                folder: owned(args.str("folder")?.filter(|f| !f.trim().is_empty())),
            }
        }
        "set_custom_field" => {
            only(args, &["kind", "object", "field", "value"])?;
            let (kind, object) = kind_and_object(args)?;
            Ask::CustomField {
                kind,
                object,
                field: args.req_str("field")?.to_owned(),
                value: owned(args.str("value")?.filter(|v| !v.is_empty())),
            }
        }
        "alert_dismiss" => {
            only(args, &["alerts"])?;
            let alerts = list(args, "alerts")?;
            if alerts.is_empty() {
                return Err(ToolError::Invalid(
                    "'alerts' must list at least one alert UUID (see list_alerts)".into(),
                ));
            }
            Ask::DismissAlerts { alerts }
        }
        other => return Err(ToolError::Invalid(format!("unknown tool {other}"))),
    };
    Ok(ask)
}

fn required_u64(args: &Args<'_>, key: &str) -> Result<u64, ToolError> {
    args.u64(key)?
        .ok_or_else(|| ToolError::Invalid(format!("'{key}' is required")))
}

fn obj(role: &str, kind: &str, uuid: &str, name: &str) -> Value {
    json!({"role": role, "kind": kind, "uuid": uuid, "name": name})
}

fn bytes(n: i64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let n = n as f64;
    if n >= GIB {
        format!("{:.1} GiB", n / GIB)
    } else {
        format!("{:.0} MiB", n / MIB)
    }
}

/// A VM's disk: its drive and its virtual disk.
type Disk = (Ref<xapi::Vbd>, Arc<VbdRecord>, Ref<Vdi>, Arc<VdiRecord>);

/// The server a call is about, and the rules of its configuration.
struct Ctx<'a> {
    server: &'a McpServer,
    session: Arc<SessionState>,
    slot: &'a Slot,
    conn: &'a Arc<ConnectionView>,
}

/// The kind of target `[writes.allow_targets]` lists.
#[derive(Clone, Copy)]
enum Target {
    Sr,
    Network,
    Host,
}

impl<'a> Ctx<'a> {
    fn model(&self) -> &'a ConnectionModel {
        &self.conn.model
    }

    fn addresses(&self) -> [&str; 2] {
        [self.slot.address.as_str(), self.conn.server.as_str()]
    }

    fn busy(&self, vm: &Ref<Vm>) -> bool {
        self.conn.busy_vms.contains(vm)
    }

    /// The guest `query` names.
    fn guest(&self, query: &str) -> Result<(Ref<Vm>, Arc<VmRecord>), ToolError> {
        let model = self.model();
        let r = resolve(
            model
                .vms
                .iter()
                .filter(|(_, v)| objects::vm_kind(v) == VmKind::Guest)
                .map(|(r, v)| (r, v.uuid.as_str(), v.name_label.as_str())),
            query,
            "VM",
        )?;
        Ok((r.clone(), model.vms[r].clone()))
    }

    /// Check 4 for a VM: refuses unless it is allowed on this server.
    fn vm_allowed(&self, vm: &VmRecord) -> Result<(), ToolError> {
        let config = &self.server.config;
        let addresses = self.addresses();
        let entries = config.allowed_for(&addresses);
        let tags = config.allowed_tags_for(&addresses);
        if entries.is_none() && tags.is_empty() {
            return Err(ToolError::Refused(format!(
                "server {} has no write allow-list (`[writes.allow]` in mcp.toml)",
                self.slot.address
            )));
        }
        if vm.tags.iter().any(|t| tags.contains(t)) || self.session.allows(&vm.uuid) {
            return Ok(());
        }
        let guests_named = |name: &str| {
            self.model()
                .vms
                .values()
                .filter(|v| objects::vm_kind(v) == VmKind::Guest && v.name_label == name)
                .count()
        };
        let mut ambiguous = false;
        for entry in entries.unwrap_or_default() {
            let entry = entry.trim();
            if entry.eq_ignore_ascii_case(&vm.uuid) {
                return Ok(());
            }
            if entry == vm.name_label {
                if guests_named(entry) == 1 {
                    return Ok(());
                }
                ambiguous = true;
            }
        }
        Err(ToolError::Refused(format!(
            "VM '{}' ({}) is not in the write allow-list of server {}{}",
            vm.name_label,
            vm.uuid,
            self.slot.address,
            if ambiguous {
                " (its name is listed, but several VMs share it: list the UUID instead)"
            } else {
                ""
            }
        )))
    }

    /// The allowed guest `query` names, with the audit target set.
    fn allowed_guest(
        &self,
        call: &mut Call,
        query: &str,
    ) -> Result<(Ref<Vm>, Arc<VmRecord>), ToolError> {
        let (r, vm) = self.guest(query)?;
        call.target = Some(json!({"kind": "vm", "uuid": vm.uuid, "name": vm.name_label}));
        self.vm_allowed(&vm)?;
        Ok((r, vm))
    }

    /// Check 4 for a target: refuses unless it is in
    /// `[writes.allow_targets]`. `sharing` is how many targets of its
    /// kind carry its name.
    fn target_allowed(
        &self,
        kind: Target,
        uuid: &str,
        name: &str,
        sharing: usize,
    ) -> Result<(), ToolError> {
        let (word, key) = match kind {
            Target::Sr => ("SR", "srs"),
            Target::Network => ("network", "networks"),
            Target::Host => ("host", "hosts"),
        };
        let Some(targets) = self.server.config.targets_for(&self.addresses()) else {
            return Err(ToolError::Refused(format!(
                "server {} has no `[writes.allow_targets]` entry in mcp.toml, so no SR, network or host may be used as a target",
                self.slot.address
            )));
        };
        let entries = match kind {
            Target::Sr => &targets.srs,
            Target::Network => &targets.networks,
            Target::Host => &targets.hosts,
        };
        let mut ambiguous = false;
        for entry in entries {
            let entry = entry.trim();
            if entry.eq_ignore_ascii_case(uuid) {
                return Ok(());
            }
            if entry == name {
                if sharing == 1 {
                    return Ok(());
                }
                ambiguous = true;
            }
        }
        Err(ToolError::Refused(format!(
            "{word} '{name}' ({uuid}) is not in `[writes.allow_targets]` ({key}) of server {}{}",
            self.slot.address,
            if ambiguous {
                " (its name is listed, but several share it: list the UUID instead)"
            } else {
                ""
            }
        )))
    }

    /// The SR `query` names, allowed as a target.
    fn sr_target(&self, query: &str) -> Result<(Ref<Sr>, Arc<SrRecord>), ToolError> {
        let model = self.model();
        let r = resolve(
            model
                .srs
                .iter()
                .map(|(r, s)| (r, s.uuid.as_str(), s.name_label.as_str())),
            query,
            "SR",
        )?;
        let sr = model.srs[r].clone();
        let sharing = model
            .srs
            .values()
            .filter(|s| s.name_label == sr.name_label)
            .count();
        self.target_allowed(Target::Sr, &sr.uuid, &sr.name_label, sharing)?;
        Ok((r.clone(), sr))
    }

    /// The network `query` names, allowed as a target.
    fn network_target(&self, query: &str) -> Result<(Ref<Network>, String, String), ToolError> {
        let model = self.model();
        let names: Vec<(Ref<Network>, String, String)> = model
            .networks
            .iter()
            .map(|(r, n)| (r.clone(), n.uuid.clone(), objects::network_name(model, n)))
            .collect();
        let r = resolve(
            names.iter().map(|(r, u, n)| (r, u.as_str(), n.as_str())),
            query,
            "network",
        )?;
        let (_, uuid, name) = names
            .iter()
            .find(|(x, _, _)| x == r)
            .expect("resolved among them");
        let sharing = names.iter().filter(|(_, _, n)| n == name).count();
        self.target_allowed(Target::Network, uuid, name, sharing)?;
        Ok((r.clone(), uuid.clone(), name.clone()))
    }

    /// The host `query` names, allowed as a target.
    fn host_target(&self, query: &str) -> Result<(Ref<Host>, Arc<HostRecord>), ToolError> {
        let model = self.model();
        let r = resolve(
            model
                .hosts
                .iter()
                .map(|(r, h)| (r, h.uuid.as_str(), h.name_label.as_str())),
            query,
            "host",
        )?;
        let host = model.hosts[r].clone();
        let sharing = model
            .hosts
            .values()
            .filter(|h| h.name_label == host.name_label)
            .count();
        self.target_allowed(Target::Host, &host.uuid, &host.name_label, sharing)?;
        Ok((r.clone(), host))
    }

    /// The disk of `vm` that `query` names (the VDI's UUID or name, or
    /// the drive's position).
    fn vm_disk(&self, vm: &VmRecord, query: &str) -> Result<Disk, ToolError> {
        let disks = provisioning::vm_disks(self.model(), vm);
        let found = match disks
            .iter()
            .find(|(_, b, _, _)| b.userdevice == query.trim())
        {
            Some(d) => d,
            None => {
                let vdi = resolve(
                    disks
                        .iter()
                        .map(|(_, _, r, v)| (*r, v.uuid.as_str(), v.name_label.as_str())),
                    query,
                    "disk",
                )?;
                disks
                    .iter()
                    .find(|(_, _, r, _)| *r == vdi)
                    .expect("resolved among them")
            }
        };
        Ok((
            found.0.clone(),
            found.1.clone(),
            found.2.clone(),
            found.3.clone(),
        ))
    }

    fn prepared(&self, request: ActionRequest, summary: String) -> Prepared {
        Prepared {
            conn: self.conn.clone(),
            request,
            summary,
            objects: Vec::new(),
            creates: Vec::new(),
            destroys: Vec::new(),
            notes: Vec::new(),
            vm: None,
            follow: Follow::Nothing,
            makes_vm: false,
            tag_created: None,
        }
    }

    /// A request on one allowed VM.
    fn on_vm(
        &self,
        vm_ref: &Ref<Vm>,
        vm: &VmRecord,
        request: ActionRequest,
        summary: String,
    ) -> Prepared {
        let mut p = self.prepared(request, summary);
        p.objects.push(obj("vm", "vm", &vm.uuid, &vm.name_label));
        p.vm = Some(vm_ref.clone());
        p
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn signed(value: u64, key: &str) -> Result<i64, ToolError> {
    i64::try_from(value).map_err(|_| ToolError::Invalid(format!("'{key}' is too large")))
}

/// Checks 3 to 7 for `ask`: the request the window would send.
pub(crate) async fn check(
    server: &McpServer,
    call: &mut Call,
    on: Option<&str>,
    ask: Ask,
) -> Result<Prepared, ToolError> {
    let (slot, conn) = server.connection(call, on).await?;
    let ctx = Ctx {
        server,
        session: call.session.clone(),
        slot,
        conn: &conn,
    };
    let prepared = build(&ctx, call, ask)?;
    // 7. RBAC.
    check_roles(&conn, &prepared.request)?;
    Ok(prepared)
}

fn build(ctx: &Ctx<'_>, call: &mut Call, ask: Ask) -> Result<Prepared, ToolError> {
    let model = ctx.model();
    match ask {
        Ask::Life { vm, life } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let action = match life {
                Life::Start => VmAction::Start,
                Life::Shutdown { force: false } => VmAction::CleanShutdown,
                Life::Shutdown { force: true } => VmAction::HardShutdown,
                Life::Reboot { force: false } => VmAction::CleanReboot,
                Life::Reboot { force: true } => VmAction::HardReboot,
                Life::Suspend => VmAction::Suspend,
                Life::Resume => VmAction::Resume,
                Life::Pause => VmAction::Pause,
                Life::Unpause => VmAction::Unpause,
            };
            let busy = ctx.busy(&vm_ref);
            if !vm_action_available(model, &vm, &action, busy) {
                return Err(not_offered(&vm, action_name(&action), busy));
            }
            // 6. HA-protected starts go through the window's HA planner.
            if matches!(action, VmAction::Start | VmAction::Resume)
                && model.pool().is_some_and(|(_, p)| p.ha_enabled)
                && xen_core::ha::priority(&vm).is_restart()
            {
                return Err(ToolError::Refused(
                    "the pool's HA protects this VM; start or resume it from the window, which checks the HA plan first".into(),
                ));
            }
            let follow = match action {
                VmAction::Start
                | VmAction::Resume
                | VmAction::CleanReboot
                | VmAction::HardReboot
                | VmAction::Unpause => Follow::Power(VmPowerState::Running),
                VmAction::CleanShutdown | VmAction::HardShutdown => {
                    Follow::Power(VmPowerState::Halted)
                }
                VmAction::Suspend => Follow::Power(VmPowerState::Suspended),
                VmAction::Pause => Follow::Power(VmPowerState::Paused),
                _ => Follow::Nothing,
            };
            let summary = format!("{} of VM '{}'", action_name(&action), vm.name_label);
            let mut p = ctx.on_vm(
                &vm_ref,
                &vm,
                ActionRequest::Vm {
                    vm: vm_ref.clone(),
                    action,
                },
                summary,
            );
            p.follow = follow;
            Ok(p)
        }
        Ask::Snapshot {
            vm,
            name,
            description,
            memory,
        } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let busy = ctx.busy(&vm_ref);
            if !provisioning::can_snapshot(&vm, busy) {
                return Err(not_offered(&vm, "snapshot", busy));
            }
            if memory && !provisioning::can_checkpoint(&vm) {
                return Err(ToolError::NotOffered(
                    "a snapshot with memory needs a running VM that allows checkpoints".into(),
                ));
            }
            let summary = format!(
                "take the snapshot '{name}' of VM '{}'{}",
                vm.name_label,
                if memory { " with its memory" } else { "" }
            );
            let mut p = ctx.on_vm(
                &vm_ref,
                &vm,
                ActionRequest::Snapshot {
                    vm: vm_ref.clone(),
                    name: name.clone(),
                    description,
                    memory,
                },
                summary,
            );
            p.creates.push(format!("snapshot '{name}'"));
            p.follow = Follow::Snapshot;
            Ok(p)
        }
        Ask::Revert { snapshot } => snapshot_request(ctx, call, &snapshot, true),
        Ask::DeleteSnapshot { snapshot } => snapshot_request(ctx, call, &snapshot, false),
        Ask::SetMemory {
            vm,
            fixed,
            dynamic_min,
            dynamic_max,
            static_max,
            allow_reboot,
        } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let busy = ctx.busy(&vm_ref);
            if busy || !memory::can_edit(model, &[&vm], now()) {
                return Err(not_offered(&vm, "a memory change", busy));
            }
            let (dmin, dmax, smax) = match (fixed, dynamic_min, dynamic_max) {
                (Some(f), _, _) => {
                    let f = signed(f, "memory_bytes")?;
                    (f, f, f)
                }
                (None, Some(lo), Some(hi)) => {
                    let lo = signed(lo, "dynamic_min_bytes")?;
                    let hi = signed(hi, "dynamic_max_bytes")?;
                    let top = match static_max {
                        Some(s) => signed(s, "static_max_bytes")?,
                        None => vm.memory_static_max.max(hi),
                    };
                    (lo, hi, top)
                }
                _ => return Err(ToolError::Invalid("no memory amount was given".into())),
            };
            let limit = memory::max_mem_allowed(model, &vm);
            if !(vm.memory_static_min <= dmin && dmin <= dmax && dmax <= smax && smax <= limit) {
                return Err(ToolError::Refused(format!(
                    "the memory must satisfy {} (static minimum) <= dynamic minimum <= dynamic maximum <= static maximum <= {} (the most this VM may have)",
                    vm.memory_static_min, limit
                )));
            }
            if dmin != smax || dmax != smax {
                let edit = MemoryEdit::new(model, std::slice::from_ref(&vm_ref));
                let range_offered = edit
                    .as_ref()
                    .is_some_and(|e| e.mode == MemoryMode::Advanced || e.dynamic_allowed());
                if !range_offered {
                    return Err(ToolError::NotOffered(format!(
                        "a memory range is not offered for '{}' (dynamic memory needs the guest tools with ballooning support); give memory_bytes instead",
                        vm.name_label
                    )));
                }
            }
            let mut change = MemoryChange {
                vm: vm_ref.clone(),
                static_min: vm.memory_static_min,
                static_max: smax,
                dynamic_min: dmin,
                dynamic_max: dmax,
                methods: Vec::new(),
            };
            if !change.static_changed(&vm)
                && dmin == vm.memory_dynamic_min
                && dmax == vm.memory_dynamic_max
            {
                return Err(ToolError::Invalid(
                    "the VM already has this memory: nothing would change".into(),
                ));
            }
            let reboot = change.needs_reboot(&vm);
            if reboot && !allow_reboot {
                return Err(ToolError::Refused(format!(
                    "this change shuts '{}' down and starts it again (its static maximum changes while it is {}); ask the user, then pass allow_reboot: true",
                    vm.name_label,
                    vm.power_state.as_str()
                )));
            }
            change.methods = change.rbac_methods(model);
            let summary = format!(
                "set the memory of VM '{}' to {}{}",
                vm.name_label,
                if dmin == smax {
                    bytes(smax)
                } else {
                    format!(
                        "{} to {} (maximum {})",
                        bytes(dmin),
                        bytes(dmax),
                        bytes(smax)
                    )
                },
                if reboot {
                    ", shutting it down and starting it again"
                } else {
                    ""
                }
            );
            let request =
                ActionRequest::Device(Box::new(devices::DeviceRequest::SetMemory(change)));
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            let shown = vm_ref.clone();
            p.follow = Follow::Check(Box::new(move |m| {
                m.vms.get(&shown).is_some_and(|v| {
                    v.memory_static_max == smax
                        && v.memory_dynamic_min == dmin
                        && v.memory_dynamic_max == dmax
                })
            }));
            if reboot {
                p.notes.push("the VM is shut down and started again".into());
            }
            Ok(p)
        }
        Ask::SetNames {
            vm,
            name,
            description,
        } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let name = name
                .map(|n| n.trim().to_owned())
                .filter(|n| *n != vm.name_label);
            let description = description.filter(|d| *d != vm.name_description);
            if name.is_none() && description.is_none() {
                return Err(ToolError::Invalid(
                    "the VM already has this name and description: nothing would change".into(),
                ));
            }
            let summary = match (&name, &description) {
                (Some(n), Some(_)) => format!(
                    "rename VM '{}' to '{n}' and change its description",
                    vm.name_label
                ),
                (Some(n), None) => format!("rename VM '{}' to '{n}'", vm.name_label),
                _ => format!("change the description of VM '{}'", vm.name_label),
            };
            let request = ActionRequest::Org(Box::new(OrgRequest::VmNames {
                vm: vm_ref.clone(),
                name: name.clone(),
                description: description.clone(),
            }));
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            let shown = vm_ref.clone();
            p.follow = Follow::Check(Box::new(move |m| {
                m.vms.get(&shown).is_some_and(|v| {
                    name.as_ref().is_none_or(|n| *n == v.name_label)
                        && description
                            .as_ref()
                            .is_none_or(|d| *d == v.name_description)
                })
            }));
            if ctx
                .server
                .config
                .allowed_for(&ctx.addresses())
                .is_some_and(|e| e.iter().any(|x| x.trim() == vm.name_label))
            {
                p.notes.push(
                    "the allow-list names this VM by its current name: once renamed it is no longer allowed (list its UUID instead)"
                        .into(),
                );
            }
            Ok(p)
        }
        Ask::CdInsert { vm, iso, drive } => {
            cd_request(ctx, call, &vm, drive.as_deref(), Some(&iso))
        }
        Ask::CdEject { vm, drive } => cd_request(ctx, call, &vm, drive.as_deref(), None),
        Ask::VifAdd { vm, network, mac } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let (net_ref, net_uuid, net_name) = ctx.network_target(&network)?;
            let busy = ctx.busy(&vm_ref);
            if busy || vm.power_state == VmPowerState::Suspended {
                return Err(not_offered(&vm, "adding an interface", busy));
            }
            if !network::vif_networks(model, false)
                .iter()
                .any(|(r, _)| **r == net_ref)
            {
                return Err(ToolError::Refused(format!(
                    "network '{net_name}' is not one a VM interface can use (a bond member, an SR-IOV or a hidden network)"
                )));
            }
            if vm.vifs.len() >= network::max_vifs(&vm) {
                return Err(ToolError::NotOffered(format!(
                    "'{}' already has the most interfaces it may have ({})",
                    vm.name_label,
                    network::max_vifs(&vm)
                )));
            }
            let mac = mac.map(|m| m.trim().to_owned()).unwrap_or_default();
            if !mac.is_empty() {
                if !network::is_valid_mac(&mac) {
                    return Err(ToolError::Invalid(format!(
                        "'{mac}' is not a MAC address (six pairs of hexadecimal digits separated by colons)"
                    )));
                }
                if let Some(other) = network::duplicate_mac(model, &mac, None) {
                    return Err(ToolError::Refused(format!(
                        "the MAC address {mac} is already used by '{}'",
                        other.name_label
                    )));
                }
            }
            let device = network::next_vif_device(model, &vm).to_string();
            let summary = format!(
                "add interface {device} on network '{net_name}' to VM '{}'",
                vm.name_label
            );
            let request = ActionRequest::NewVif {
                vm: vm_ref.clone(),
                spec: VifSpec {
                    network: net_ref,
                    mac,
                    device: device.clone(),
                    qos_algorithm_type: String::new(),
                    qos_algorithm_params: Default::default(),
                },
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects
                .push(obj("network", "network", &net_uuid, &net_name));
            p.creates.push(format!("interface {device}"));
            let (shown, before) = (vm_ref.clone(), vm.vifs.len());
            p.follow = Follow::Check(Box::new(move |m| {
                m.vms.get(&shown).is_some_and(|v| v.vifs.len() > before)
            }));
            Ok(p)
        }
        Ask::VifRemove { vm, interface } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let wanted = interface.trim();
            let found = vm
                .vifs
                .iter()
                .filter_map(|r| model.vifs.get_key_value(r))
                .find(|(_, v)| {
                    v.device == wanted
                        || v.uuid.eq_ignore_ascii_case(wanted)
                        || v.mac.eq_ignore_ascii_case(wanted)
                });
            let Some((vif_ref, vif)) = found else {
                return Err(ToolError::Invalid(format!(
                    "'{}' has no interface with the device number, MAC address or UUID '{wanted}'",
                    vm.name_label
                )));
            };
            let busy = ctx.busy(&vm_ref);
            if busy || !network::vif_can_remove(vif) {
                return Err(not_offered(&vm, "removing this interface", busy));
            }
            let summary = format!(
                "remove interface {} ({}) from VM '{}'",
                vif.device, vif.mac, vm.name_label
            );
            let request = ActionRequest::DeleteVif {
                vif: vif_ref.clone(),
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects
                .push(obj("interface", "vif", &vif.uuid, &vif.device));
            p.destroys.push(format!("interface {}", vif.device));
            let gone = vif_ref.clone();
            p.follow = Follow::Check(Box::new(move |m| !m.vifs.contains_key(&gone)));
            Ok(p)
        }
        Ask::DiskAdd {
            vm,
            sr,
            name,
            description,
            size,
        } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let (sr_ref, sr) = ctx.sr_target(&sr)?;
            let size = signed(size, "size_bytes")?;
            let busy = ctx.busy(&vm_ref);
            if busy {
                return Err(not_offered(&vm, "adding a disk", busy));
            }
            if !provisioning::disk_srs(model, Some(&vm))
                .iter()
                .any(|(r, _)| **r == sr_ref)
            {
                return Err(ToolError::Refused(format!(
                    "SR '{}' cannot take a disk of '{}' (an ISO library, detached or broken, or not attached to the VM's server)",
                    sr.name_label, vm.name_label
                )));
            }
            if size <= 0 || size > provisioning::sr_free(&sr) {
                return Err(ToolError::Refused(format!(
                    "SR '{}' has {} free: a disk of {} does not fit",
                    sr.name_label,
                    bytes(provisioning::sr_free(&sr)),
                    bytes(size)
                )));
            }
            let summary = format!(
                "add the {} disk '{name}' on SR '{}' to VM '{}'",
                bytes(size),
                sr.name_label,
                vm.name_label
            );
            let request = ActionRequest::NewDisk {
                vm: vm_ref.clone(),
                disk: DiskSpec {
                    name: name.clone(),
                    description,
                    sr: sr_ref,
                    size,
                },
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects.push(obj("sr", "sr", &sr.uuid, &sr.name_label));
            p.creates.push(format!("disk '{name}' ({})", bytes(size)));
            let (shown, before) = (vm_ref.clone(), vm.vbds.len());
            p.follow = Follow::Check(Box::new(move |m| {
                m.vms.get(&shown).is_some_and(|v| v.vbds.len() > before)
            }));
            Ok(p)
        }
        Ask::DiskAttach {
            vm,
            disk,
            read_only,
        } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let busy = ctx.busy(&vm_ref);
            if busy {
                return Err(not_offered(&vm, "attaching a disk", busy));
            }
            let candidates = provisioning::attachable_vdis(model, &vm_ref, &vm);
            let vdi_ref = resolve(
                candidates
                    .iter()
                    .map(|(r, v)| (*r, v.uuid.as_str(), v.name_label.as_str())),
                &disk,
                "attachable disk",
            )?
            .clone();
            let vdi = model.vdis[&vdi_ref].clone();
            // A disk another VM has a drive for (a halted VM's disk can
            // be attached) is that VM's: it must be allowed too, or the
            // allow-list would not protect its data.
            for owner in vdi
                .vbds
                .iter()
                .filter_map(|b| model.get(b))
                .filter_map(|b| model.vms.get(&b.vm))
            {
                if ctx.vm_allowed(owner).is_err() {
                    return Err(ToolError::Refused(format!(
                        "the disk '{}' belongs to '{}', which the write rules do not allow: it is attached in the window only",
                        vdi.name_label, owner.name_label
                    )));
                }
            }
            let Some(sr) = model.srs.get(&vdi.sr) else {
                return Err(ToolError::Refused(
                    "the disk's SR is not in the cache".into(),
                ));
            };
            let sharing = model
                .srs
                .values()
                .filter(|s| s.name_label == sr.name_label)
                .count();
            ctx.target_allowed(Target::Sr, &sr.uuid, &sr.name_label, sharing)?;
            let summary = format!(
                "attach the disk '{}' (SR '{}') to VM '{}'{}",
                vdi.name_label,
                sr.name_label,
                vm.name_label,
                if read_only { " read-only" } else { "" }
            );
            let request = ActionRequest::AttachDisk {
                vm: vm_ref.clone(),
                vdi: vdi_ref,
                read_only,
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects
                .push(obj("disk", "vdi", &vdi.uuid, &vdi.name_label));
            p.objects.push(obj("sr", "sr", &sr.uuid, &sr.name_label));
            let (shown, before) = (vm_ref.clone(), vm.vbds.len());
            p.follow = Follow::Check(Box::new(move |m| {
                m.vms.get(&shown).is_some_and(|v| v.vbds.len() > before)
            }));
            Ok(p)
        }
        Ask::DiskDetach { vm, disk } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let (vbd_ref, vbd, _, vdi) = ctx.vm_disk(&vm, &disk)?;
            let busy = ctx.busy(&vm_ref);
            if busy || !provisioning::can_detach(&vm, &vbd) {
                return Err(not_offered(&vm, "detaching this disk", busy));
            }
            let summary = format!(
                "detach the disk '{}' from VM '{}' (the disk is kept)",
                vdi.name_label, vm.name_label
            );
            let request = ActionRequest::DetachDisk {
                vm: vm_ref.clone(),
                vbd: vbd_ref.clone(),
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects
                .push(obj("disk", "vdi", &vdi.uuid, &vdi.name_label));
            if provisioning::is_system_disk(&vdi, Some(&vbd)) {
                p.notes
                    .push("this is the VM's system disk: without it the VM may not start".into());
            }
            p.follow = Follow::Check(Box::new(move |m| !m.vbds.contains_key(&vbd_ref)));
            Ok(p)
        }
        Ask::DiskResize { vm, disk, size } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let (_, _, vdi_ref, vdi) = ctx.vm_disk(&vm, &disk)?;
            let size = signed(size, "size_bytes")?;
            let busy = ctx.busy(&vm_ref);
            let resizable = vdi.allowed_operations.is_empty()
                || vdi
                    .allowed_operations
                    .contains(&xapi::VdiOperations::Resize)
                || vdi
                    .allowed_operations
                    .contains(&xapi::VdiOperations::ResizeOnline);
            if busy || vdi.is_a_snapshot || !resizable {
                return Err(not_offered(&vm, "resizing this disk", busy));
            }
            // Less than 10 MiB more is no change, as in the window.
            if size - vdi.virtual_size <= 10 << 20 {
                return Err(ToolError::Refused(format!(
                    "a disk can only grow, by more than 10 MiB: '{}' has {} bytes",
                    vdi.name_label, vdi.virtual_size
                )));
            }
            let free = model
                .srs
                .get(&vdi.sr)
                .map_or(i64::MAX, |sr| provisioning::sr_free(sr));
            if size - vdi.virtual_size > free {
                return Err(ToolError::Refused(format!(
                    "the disk's SR has {} free: growing by {} does not fit",
                    bytes(free),
                    bytes(size - vdi.virtual_size)
                )));
            }
            let summary = format!(
                "grow the disk '{}' of VM '{}' from {} to {}",
                vdi.name_label,
                vm.name_label,
                bytes(vdi.virtual_size),
                bytes(size)
            );
            let request = ActionRequest::ResizeDisk {
                vdi: vdi_ref.clone(),
                size,
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects
                .push(obj("disk", "vdi", &vdi.uuid, &vdi.name_label));
            p.follow = Follow::Check(Box::new(move |m| {
                m.vdis.get(&vdi_ref).is_some_and(|v| v.virtual_size >= size)
            }));
            Ok(p)
        }
        Ask::DiskMove { vm, disk, sr } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let (_, _, vdi_ref, vdi) = ctx.vm_disk(&vm, &disk)?;
            let (sr_ref, sr) = ctx.sr_target(&sr)?;
            let busy = ctx.busy(&vm_ref);
            if busy || vdi.is_a_snapshot {
                return Err(not_offered(&vm, "moving this disk", busy));
            }
            if !provisioning::move_targets(model, &vdi)
                .iter()
                .any(|(r, _)| **r == sr_ref)
            {
                return Err(ToolError::Refused(format!(
                    "the disk '{}' cannot move to SR '{}' (it is there already, the SR has no room for it, or the VM cannot see the SR)",
                    vdi.name_label, sr.name_label
                )));
            }
            let live = provisioning::vdi_attached(model, &vdi);
            let summary = format!(
                "move the disk '{}' of VM '{}' to SR '{}'{}",
                vdi.name_label,
                vm.name_label,
                sr.name_label,
                if live { " while the VM runs" } else { "" }
            );
            let request = ActionRequest::MoveDisk {
                vdi: vdi_ref,
                sr: sr_ref.clone(),
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects
                .push(obj("disk", "vdi", &vdi.uuid, &vdi.name_label));
            p.objects.push(obj("sr", "sr", &sr.uuid, &sr.name_label));
            let shown = vm_ref.clone();
            p.follow = Follow::Check(Box::new(move |m| {
                m.vms.get(&shown).is_some_and(|v| {
                    provisioning::vm_disks(m, v)
                        .iter()
                        .any(|(_, _, _, d)| d.sr == sr_ref)
                })
            }));
            Ok(p)
        }
        Ask::DiskDelete { vm, disk } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let (_, vbd, vdi_ref, vdi) = ctx.vm_disk(&vm, &disk)?;
            let busy = ctx.busy(&vm_ref);
            // Stricter than the window, which also deletes a disk a
            // running guest lets go of: here the VM must be halted.
            if vm.power_state != VmPowerState::Halted {
                return Err(ToolError::NotOffered(format!(
                    "'{}' is {}: a disk is deleted only while its VM is halted",
                    vm.name_label,
                    vm.power_state.as_str()
                )));
            }
            if busy || !provisioning::can_delete_disk(model, &vdi) {
                return Err(not_offered(&vm, "deleting this disk", busy));
            }
            let others: Vec<&str> = vdi
                .vbds
                .iter()
                .filter_map(|b| model.get(b))
                .filter(|b| b.vm != vm_ref)
                .filter_map(|b| model.vms.get(&b.vm))
                .map(|v| v.name_label.as_str())
                .collect();
            if !others.is_empty() {
                return Err(ToolError::Refused(format!(
                    "the disk '{}' is also used by {}: it is deleted in the window only",
                    vdi.name_label,
                    others.join(", ")
                )));
            }
            let summary = format!(
                "delete the disk '{}' ({}) of VM '{}' with its data",
                vdi.name_label,
                bytes(vdi.virtual_size),
                vm.name_label
            );
            let request = ActionRequest::DeleteDisk {
                vdi: vdi_ref.clone(),
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects
                .push(obj("disk", "vdi", &vdi.uuid, &vdi.name_label));
            p.destroys.push(format!("disk '{}'", vdi.name_label));
            if provisioning::is_system_disk(&vdi, Some(&vbd)) {
                p.notes
                    .push("this is the VM's system disk: without it the VM does not start".into());
            }
            p.follow = Follow::Check(Box::new(move |m| !m.vdis.contains_key(&vdi_ref)));
            Ok(p)
        }
        Ask::Migrate { vm, host } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let (host_ref, host) = ctx.host_target(&host)?;
            let action = VmAction::Migrate(host_ref.clone());
            let busy = ctx.busy(&vm_ref);
            if !vm_action_available(model, &vm, &action, busy) {
                use xen_core::actions::{HostProblem, target_host_problem};
                let why = match target_host_problem(
                    model,
                    &vm,
                    &host_ref,
                    &host,
                    xen_core::HostMenu::Migrate,
                ) {
                    Some(HostProblem::CurrentServer) => " (the VM already runs there)",
                    Some(HostProblem::Offline) => " (that server is not live)",
                    Some(HostProblem::Disabled) => " (that server is in maintenance mode)",
                    Some(HostProblem::OlderThanCurrent) => {
                        " (that server runs an older version than the VM's server)"
                    }
                    Some(HostProblem::IncompatibleCpu) => {
                        " (that server's CPU is of another vendor)"
                    }
                    None => "",
                };
                return Err(not_offered(
                    &vm,
                    &format!("migration to '{}'{why}", host.name_label),
                    busy,
                ));
            }
            let summary = format!(
                "migrate the running VM '{}' to server '{}'",
                vm.name_label, host.name_label
            );
            let request = ActionRequest::Vm {
                vm: vm_ref.clone(),
                action,
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects
                .push(obj("host", "host", &host.uuid, &host.name_label));
            let shown = vm_ref.clone();
            p.follow = Follow::Check(Box::new(move |m| {
                m.vms.get(&shown).is_some_and(|v| v.resident_on == host_ref)
            }));
            Ok(p)
        }
        Ask::MoveStorage { vm, sr } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let (sr_ref, sr) = ctx.sr_target(&sr)?;
            let busy = ctx.busy(&vm_ref);
            if vm.power_state == VmPowerState::Running {
                return Err(ToolError::NotOffered(format!(
                    "'{}' is running: move its disks one at a time with vm_disk_move (storage live migration), or shut it down first",
                    vm.name_label
                )));
            }
            if !migrate::can_be_moved(model, &vm, busy) {
                return Err(not_offered(&vm, "moving its disks", busy));
            }
            let disks = provisioning::vm_disks(model, &vm);
            let needed: i64 = disks
                .iter()
                .filter(|(_, _, _, d)| d.sr != sr_ref)
                .map(|(_, _, _, d)| d.virtual_size)
                .sum();
            if !provisioning::disk_srs(model, Some(&vm))
                .iter()
                .any(|(r, _)| **r == sr_ref)
            {
                return Err(ToolError::Refused(format!(
                    "SR '{}' cannot take the disks of '{}' (an ISO library, detached or broken, or not attached to the VM's server)",
                    sr.name_label, vm.name_label
                )));
            }
            if needed == 0 {
                return Err(ToolError::Invalid(format!(
                    "every disk of '{}' is on SR '{}' already: nothing would change",
                    vm.name_label, sr.name_label
                )));
            }
            if needed > provisioning::sr_free(&sr) {
                return Err(ToolError::Refused(format!(
                    "SR '{}' has {} free: the disks need {}",
                    sr.name_label,
                    bytes(provisioning::sr_free(&sr)),
                    bytes(needed)
                )));
            }
            let Some(home) = objects::vm_home(model, &vm)
                .cloned()
                .or_else(|| model.pool().map(|(_, p)| p.master.clone()))
            else {
                return Err(ToolError::Refused("the pool is not in the cache".into()));
            };
            let storage = disks
                .iter()
                .map(|(_, _, vdi, _)| ((*vdi).clone(), sr_ref.clone()))
                .collect();
            let summary = format!(
                "move the {} disk(s) of the halted VM '{}' to SR '{}' ({})",
                disks.len(),
                vm.name_label,
                sr.name_label,
                bytes(needed)
            );
            let request = ActionRequest::MoveVm {
                vm: vm_ref.clone(),
                host: home,
                storage,
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.objects.push(obj("sr", "sr", &sr.uuid, &sr.name_label));
            let shown = vm_ref.clone();
            p.follow = Follow::Check(Box::new(move |m| {
                m.vms.get(&shown).is_some_and(|v| {
                    provisioning::vm_disks(m, v)
                        .iter()
                        .all(|(_, _, _, d)| d.sr == sr_ref)
                })
            }));
            Ok(p)
        }
        Ask::Create {
            template,
            name,
            description,
            sr,
            networks,
            host,
            iso,
            memory,
            vcpus,
            start,
        } => create_request(
            ctx,
            call,
            Create {
                template,
                name,
                description,
                sr,
                networks,
                host,
                iso,
                memory,
                vcpus,
                start,
            },
        ),
        Ask::Clone {
            vm,
            name,
            description,
            sr,
        } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let (mode, summary, target) = match sr {
                None => (
                    CopyMode::Clone,
                    format!(
                        "make the fast clone '{name}' of VM '{}' (in the same SRs)",
                        vm.name_label
                    ),
                    None,
                ),
                Some(query) => {
                    let (sr_ref, sr) = ctx.sr_target(&query)?;
                    if !provisioning::disk_srs(model, None)
                        .iter()
                        .any(|(r, _)| **r == sr_ref)
                    {
                        return Err(ToolError::Refused(format!(
                            "SR '{}' cannot take a VM's disks (an ISO library, detached or broken)",
                            sr.name_label
                        )));
                    }
                    (
                        CopyMode::Copy(sr_ref),
                        format!(
                            "make the full copy '{name}' of VM '{}' on SR '{}'",
                            vm.name_label, sr.name_label
                        ),
                        Some(sr),
                    )
                }
            };
            let busy = ctx.busy(&vm_ref);
            if !provisioning::can_copy(&vm, busy) {
                return Err(not_offered(&vm, "a copy", busy));
            }
            let request = ActionRequest::CopyVm {
                vm: vm_ref.clone(),
                name: name.clone(),
                description,
                mode,
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            if let Some(sr) = target {
                p.objects.push(obj("sr", "sr", &sr.uuid, &sr.name_label));
            }
            p.creates.push(format!("VM '{name}'"));
            made_vm(ctx, &mut p);
            Ok(p)
        }
        Ask::ToTemplate { vm } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let busy = ctx.busy(&vm_ref);
            if !provisioning::can_make_template(&vm, busy) {
                return Err(not_offered(&vm, "conversion to a template", busy));
            }
            let summary = format!(
                "convert VM '{}' to a template (it can no longer be started; this cannot be undone)",
                vm.name_label
            );
            let request = ActionRequest::MakeTemplate { vm: vm_ref.clone() };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            let shown = vm_ref.clone();
            p.follow = Follow::Check(Box::new(move |m| {
                m.vms.get(&shown).is_some_and(|v| v.is_a_template)
            }));
            Ok(p)
        }
        Ask::Delete {
            vm,
            disks,
            snapshots,
        } => {
            let (vm_ref, vm) = ctx.allowed_guest(call, &vm)?;
            let busy = ctx.busy(&vm_ref);
            if !provisioning::can_delete(&vm, busy) {
                return Err(not_offered(&vm, "deletion", busy));
            }
            let (deletable, own_snapshots) = provisioning::deletable_items(model, &vm_ref, &vm);
            let mut destroys = vec![format!("VM '{}'", vm.name_label)];
            let disk_refs = if disks {
                destroys.extend(deletable.iter().map(|d| format!("disk '{}'", d.name)));
                deletable.iter().map(|d| d.vdi.clone()).collect()
            } else {
                Vec::new()
            };
            let snapshot_refs = if snapshots {
                destroys.extend(
                    own_snapshots
                        .iter()
                        .map(|(_, name)| format!("snapshot '{name}'")),
                );
                own_snapshots.iter().map(|(r, _)| r.clone()).collect()
            } else {
                Vec::new()
            };
            let summary = format!(
                "delete VM '{}'{}{}",
                vm.name_label,
                if disks {
                    format!(" with its {} disk(s)", deletable.len())
                } else {
                    " (its disks are kept)".to_owned()
                },
                if snapshots {
                    format!(" and its {} snapshot(s)", own_snapshots.len())
                } else {
                    String::new()
                }
            );
            let request = ActionRequest::DeleteVm {
                vm: vm_ref.clone(),
                disks: disk_refs,
                snapshots: snapshot_refs,
            };
            let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
            p.destroys = destroys;
            if !snapshots && !own_snapshots.is_empty() {
                p.notes.push(format!(
                    "the VM's {} snapshot(s) are kept",
                    own_snapshots.len()
                ));
            }
            p.vm = None;
            p.follow = Follow::VmGone(vm_ref);
            Ok(p)
        }
        Ask::Tags {
            kind,
            object,
            add,
            remove,
        } => {
            let (target, uuid, name) = org_object(ctx, call, &kind, object.as_deref())?;
            let guarded = ctx.server.config.allowed_tags_for(&ctx.addresses());
            if let Some(tag) = add.iter().chain(&remove).find(|t| guarded.contains(t)) {
                return Err(ToolError::Refused(format!(
                    "the tag '{tag}' decides which VMs the write tools may touch (`[writes.allow_tags]`): it is given and taken away in the window only"
                )));
            }
            let old: Vec<String> = target.tags(model).unwrap_or_default().to_vec();
            let mut tags: Vec<String> = old
                .iter()
                .filter(|t| !remove.contains(t))
                .cloned()
                .collect();
            for tag in &add {
                if !tags.contains(tag) {
                    tags.push(tag.clone());
                }
            }
            tags.sort();
            let mut sorted_old = old.clone();
            sorted_old.sort();
            if tags == sorted_old {
                return Err(ToolError::Invalid(format!(
                    "{kind} '{name}' already has these tags: nothing would change"
                )));
            }
            let summary = format!("set the tags of {kind} '{name}' to [{}]", tags.join(", "));
            let request = ActionRequest::Org(Box::new(OrgRequest::FolderAndTags {
                folder: org::folder_of(model, &target),
                object: target.clone(),
                tags: tags.clone(),
            }));
            let mut p = ctx.prepared(request, summary);
            p.objects.push(obj("object", &kind, &uuid, &name));
            p.follow = Follow::Check(Box::new(move |m| {
                target.tags(m).is_some_and(|now| {
                    let mut now = now.to_vec();
                    now.sort();
                    now == tags
                })
            }));
            Ok(p)
        }
        Ask::Folder {
            kind,
            object,
            folder,
        } => {
            let (target, uuid, name) = org_object(ctx, call, &kind, object.as_deref())?;
            let folder = match folder {
                None => None,
                Some(path) => Some(org::normalise(&path).ok_or_else(|| {
                    ToolError::Invalid(format!("'{path}' is not a folder path (like /Team/Web)"))
                })?),
            };
            let current = org::folder_of(model, &target);
            if folder == current {
                return Err(ToolError::Invalid(format!(
                    "{kind} '{name}' is already there: nothing would change"
                )));
            }
            let summary = match &folder {
                Some(path) => format!("put {kind} '{name}' in the folder '{path}'"),
                None => format!("take {kind} '{name}' out of its folder"),
            };
            let request = ActionRequest::Org(Box::new(OrgRequest::FolderAndTags {
                object: target.clone(),
                folder: folder.clone(),
                tags: target.tags(model).unwrap_or_default().to_vec(),
            }));
            let mut p = ctx.prepared(request, summary);
            p.objects.push(obj("object", &kind, &uuid, &name));
            p.follow = Follow::Check(Box::new(move |m| org::folder_of(m, &target) == folder));
            Ok(p)
        }
        Ask::CustomField {
            kind,
            object,
            field,
            value,
        } => {
            let (target, uuid, name) = org_object(ctx, call, &kind, object.as_deref())?;
            let definitions = org::definitions(model);
            let Some(definition) = definitions.iter().find(|d| d.name == field) else {
                return Err(ToolError::Refused(format!(
                    "no custom field is named '{field}' (the pool has: {}); custom fields are made in the window",
                    if definitions.is_empty() {
                        "none".to_owned()
                    } else {
                        definitions
                            .iter()
                            .map(|d| d.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                )));
            };
            let value = match (value, definition.kind) {
                (None, _) => None,
                (Some(text), CustomFieldType::String) => Some(CustomFieldValue::Text(text)),
                (Some(text), CustomFieldType::Date) => Some(CustomFieldValue::Date(
                    org::parse_date(&text).ok_or_else(|| {
                        ToolError::Invalid(format!(
                            "'{field}' is a date field: '{text}' is not a date (like 2026-11-26 or 2026-11-26T10:00:00Z)"
                        ))
                    })?,
                )),
            };
            let values =
                org::changed_values(model, &target, &[(definition.clone(), value.clone())]);
            if values.is_empty() {
                return Err(ToolError::Invalid(format!(
                    "{kind} '{name}' already has this value: nothing would change"
                )));
            }
            let summary = match &value {
                Some(v) => format!(
                    "set the custom field '{field}' of {kind} '{name}' to '{}'",
                    v.display()
                ),
                None => format!("clear the custom field '{field}' of {kind} '{name}'"),
            };
            let request = ActionRequest::Org(Box::new(OrgRequest::SaveCustomFields {
                object: target,
                values,
            }));
            let mut p = ctx.prepared(request, summary);
            p.objects.push(obj("object", &kind, &uuid, &name));
            Ok(p)
        }
        Ask::DismissAlerts { alerts } => {
            needs_write_entry(ctx)?;
            let known = xen_core::alerts::alerts(model);
            let mut messages = Vec::new();
            let mut objects = Vec::new();
            for wanted in &alerts {
                let Some(alert) = known
                    .iter()
                    .find(|a| a.record.uuid.eq_ignore_ascii_case(wanted))
                else {
                    return Err(ToolError::Invalid(format!(
                        "no alert has the UUID '{wanted}' (see list_alerts)"
                    )));
                };
                if !messages.contains(&alert.message) {
                    messages.push(alert.message.clone());
                    objects.push(obj(
                        "alert",
                        "alert",
                        &alert.record.uuid,
                        &alert.record.name,
                    ));
                }
            }
            call.target = Some(json!({"kind": "alerts", "count": messages.len()}));
            let summary = format!("dismiss {} alert(s)", messages.len());
            let gone = messages.clone();
            let mut p = ctx.prepared(ActionRequest::DismissAlerts { messages }, summary);
            p.destroys = objects
                .iter()
                .map(|o| format!("alert '{}'", o["name"].as_str().unwrap_or_default()))
                .collect();
            p.objects = objects;
            p.follow = Follow::Check(Box::new(move |m| {
                gone.iter().all(|g| !m.messages.contains_key(g))
            }));
            Ok(p)
        }
    }
}

/// A VM made by this session stays allowed, by a tag when one is
/// configured.
fn made_vm(ctx: &Ctx<'_>, p: &mut Prepared) {
    p.makes_vm = true;
    p.follow = Follow::Created;
    p.tag_created = ctx
        .server
        .config
        .allowed_tags_for(&ctx.addresses())
        .first()
        .cloned();
    match &p.tag_created {
        Some(tag) => p.notes.push(format!(
            "the new VM is given the tag '{tag}', so that the write tools may touch it"
        )),
        None => p.notes.push(
            "no `[writes.allow_tags]` entry names a tag for the new VM: the write tools may touch it during this session only"
                .into(),
        ),
    }
}

/// The organization and alert tools work on any object, but only on a
/// server that has a write entry.
fn needs_write_entry(ctx: &Ctx<'_>) -> Result<(), ToolError> {
    if ctx.server.config.has_write_entry(&ctx.addresses()) {
        Ok(())
    } else {
        Err(ToolError::Refused(format!(
            "server {} has no write allow-list (`[writes.allow]` in mcp.toml)",
            ctx.slot.address
        )))
    }
}

/// The object an organization tool names: (the object, its UUID, its
/// name).
fn org_object(
    ctx: &Ctx<'_>,
    call: &mut Call,
    kind: &str,
    query: Option<&str>,
) -> Result<(OrgObject, String, String), ToolError> {
    let model = ctx.model();
    let query = query.unwrap_or_default();
    let found = match kind {
        "vm" => {
            let r = resolve(
                model
                    .vms
                    .iter()
                    .filter(|(_, v)| {
                        matches!(
                            objects::vm_kind(v),
                            VmKind::Guest | VmKind::UserTemplate | VmKind::DefaultTemplate
                        )
                    })
                    .map(|(r, v)| (r, v.uuid.as_str(), v.name_label.as_str())),
                query,
                "VM",
            )?;
            let v = &model.vms[r];
            (
                OrgObject::Vm(r.clone()),
                v.uuid.clone(),
                v.name_label.clone(),
            )
        }
        "host" => {
            let r = resolve(
                model
                    .hosts
                    .iter()
                    .map(|(r, h)| (r, h.uuid.as_str(), h.name_label.as_str())),
                query,
                "host",
            )?;
            let h = &model.hosts[r];
            (
                OrgObject::Host(r.clone()),
                h.uuid.clone(),
                h.name_label.clone(),
            )
        }
        "sr" => {
            let r = resolve(
                model
                    .srs
                    .iter()
                    .map(|(r, s)| (r, s.uuid.as_str(), s.name_label.as_str())),
                query,
                "SR",
            )?;
            let s = &model.srs[r];
            (
                OrgObject::Sr(r.clone()),
                s.uuid.clone(),
                s.name_label.clone(),
            )
        }
        "network" => {
            let names: Vec<(Ref<Network>, String, String)> = model
                .networks
                .iter()
                .map(|(r, n)| (r.clone(), n.uuid.clone(), objects::network_name(model, n)))
                .collect();
            let r = resolve(
                names.iter().map(|(r, u, n)| (r, u.as_str(), n.as_str())),
                query,
                "network",
            )?;
            let (_, uuid, name) = names
                .iter()
                .find(|(x, _, _)| x == r)
                .expect("resolved among them");
            (OrgObject::Network(r.clone()), uuid.clone(), name.clone())
        }
        _ => {
            let Some((r, p)) = model.pool() else {
                return Err(ToolError::Failed("the pool is not in the cache".into()));
            };
            (
                OrgObject::Pool(r.clone()),
                p.uuid.clone(),
                objects::pool_name(model, p),
            )
        }
    };
    call.target = Some(json!({"kind": kind, "uuid": found.1, "name": found.2}));
    needs_write_entry(ctx)?;
    Ok(found)
}

/// Revert to a snapshot, or delete it.
fn snapshot_request(
    ctx: &Ctx<'_>,
    call: &mut Call,
    query: &str,
    revert: bool,
) -> Result<Prepared, ToolError> {
    let model = ctx.model();
    let snapshot_ref = resolve(
        model
            .vms
            .iter()
            .filter(|(_, v)| v.is_a_snapshot)
            .map(|(r, v)| (r, v.uuid.as_str(), v.name_label.as_str())),
        query,
        "snapshot",
    )?
    .clone();
    let record = model.vms[&snapshot_ref].clone();
    let vm_ref = record.snapshot_of.clone();
    let vm = model.vms.get(&vm_ref).cloned();
    call.target = Some(json!({
        "kind": "snapshot",
        "uuid": record.uuid,
        "name": record.name_label,
        "vm": vm.as_ref().map_or(Value::Null, |v| json!({"uuid": v.uuid, "name": v.name_label})),
    }));
    let Some(vm) = vm else {
        return Err(ToolError::Refused(
            "the snapshot's VM is not in the cache, so the allow-list cannot be checked".into(),
        ));
    };
    ctx.vm_allowed(&vm)?;
    let busy = ctx.busy(&vm_ref);
    let (request, summary, follow) = if revert {
        if busy || !provisioning::can_revert(model, &record) {
            return Err(not_offered(&record, "revert", busy));
        }
        (
            ActionRequest::Revert {
                snapshot: snapshot_ref.clone(),
                snapshot_first: None,
            },
            format!(
                "revert VM '{}' to its snapshot '{}' (its current state is lost)",
                vm.name_label, record.name_label
            ),
            Follow::Nothing,
        )
    } else {
        if !provisioning::can_delete_snapshot(&record) {
            return Err(not_offered(&record, "destroy", false));
        }
        (
            ActionRequest::DeleteSnapshots {
                snapshots: vec![snapshot_ref.clone()],
            },
            format!(
                "delete the snapshot '{}' of VM '{}' with its own disks",
                record.name_label, vm.name_label
            ),
            Follow::SnapshotsGone(vec![snapshot_ref.clone()]),
        )
    };
    let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
    p.objects.insert(
        0,
        obj("snapshot", "snapshot", &record.uuid, &record.name_label),
    );
    if !revert {
        p.destroys.push(format!("snapshot '{}'", record.name_label));
    }
    p.follow = follow;
    Ok(p)
}

/// Load an ISO into a DVD drive (`iso`), or empty the drive.
fn cd_request(
    ctx: &Ctx<'_>,
    call: &mut Call,
    vm: &str,
    drive: Option<&str>,
    iso: Option<&str>,
) -> Result<Prepared, ToolError> {
    let model = ctx.model();
    let (vm_ref, vm) = ctx.allowed_guest(call, vm)?;
    let drives = provisioning::cd_drives(model, &vm);
    let found = match drive.map(str::trim) {
        Some(position) => drives.iter().find(|(_, b)| b.userdevice == position),
        None => drives.first(),
    };
    let Some((vbd_ref, vbd)) = found else {
        return Err(ToolError::NotOffered(match drive {
            Some(d) => format!("'{}' has no DVD drive at position {d}", vm.name_label),
            None => format!(
                "'{}' has no DVD drive (add one in the window)",
                vm.name_label
            ),
        }));
    };
    let busy = ctx.busy(&vm_ref);
    if busy || !provisioning::can_change_cd(&vm, vbd) {
        return Err(not_offered(&vm, "changing the DVD drive", busy));
    }
    let (request_iso, summary, extra) = match iso {
        Some(query) => {
            let groups = provisioning::iso_groups(model, Some(&vm));
            let isos: Vec<(&Ref<Vdi>, &Arc<VdiRecord>)> = groups
                .iter()
                .flat_map(|g| g.isos.iter())
                .filter_map(|(r, _)| model.vdis.get_key_value(r))
                .collect();
            let iso_ref = resolve(
                isos.iter()
                    .map(|(r, v)| (*r, v.uuid.as_str(), v.name_label.as_str())),
                query,
                "ISO",
            )?
            .clone();
            let record = &model.vdis[&iso_ref];
            if !vbd.empty && vbd.vdi == iso_ref {
                return Err(ToolError::Invalid(format!(
                    "'{}' is in the drive already: nothing would change",
                    record.name_label
                )));
            }
            (
                Some(iso_ref),
                format!(
                    "load the ISO '{}' into DVD drive {} of VM '{}'",
                    record.name_label, vbd.userdevice, vm.name_label
                ),
                Some(obj("iso", "vdi", &record.uuid, &record.name_label)),
            )
        }
        None => {
            if vbd.empty {
                return Err(ToolError::Invalid(format!(
                    "DVD drive {} of '{}' is empty already: nothing would change",
                    vbd.userdevice, vm.name_label
                )));
            }
            (
                None,
                format!(
                    "empty DVD drive {} of VM '{}'",
                    vbd.userdevice, vm.name_label
                ),
                None,
            )
        }
    };
    let request = ActionRequest::ChangeCd {
        vm: vm_ref.clone(),
        vbd: (*vbd_ref).clone(),
        iso: request_iso.clone(),
    };
    let mut p = ctx.on_vm(&vm_ref, &vm, request, summary);
    p.objects.extend(extra);
    let drive_ref = (*vbd_ref).clone();
    p.follow = Follow::Check(Box::new(move |m| {
        m.vbds.get(&drive_ref).is_some_and(|b| match &request_iso {
            Some(iso) => !b.empty && b.vdi == *iso,
            None => b.empty,
        })
    }));
    Ok(p)
}

struct Create {
    template: String,
    name: String,
    description: String,
    sr: Option<String>,
    networks: Vec<String>,
    host: Option<String>,
    iso: Option<String>,
    memory: Option<u64>,
    vcpus: Option<u64>,
    start: bool,
}

/// New VM from a template, with the wizard's defaults for what the call
/// does not say.
fn create_request(ctx: &Ctx<'_>, call: &mut Call, c: Create) -> Result<Prepared, ToolError> {
    let model = ctx.model();
    let template_ref = resolve(
        model
            .vms
            .iter()
            .filter(|(_, v)| {
                matches!(
                    objects::vm_kind(v),
                    VmKind::UserTemplate | VmKind::DefaultTemplate
                )
            })
            .map(|(r, v)| (r, v.uuid.as_str(), v.name_label.as_str())),
        &c.template,
        "template",
    )?
    .clone();
    let template = model.vms[&template_ref].clone();
    call.target =
        Some(json!({"kind": "template", "uuid": template.uuid, "name": template.name_label}));
    needs_write_entry(ctx)?;
    let mut objects = vec![obj(
        "template",
        "template",
        &template.uuid,
        &template.name_label,
    )];
    let sr = match &c.sr {
        Some(query) => {
            let (sr_ref, sr) = ctx.sr_target(query)?;
            if !provisioning::disk_srs(model, None)
                .iter()
                .any(|(r, _)| **r == sr_ref)
            {
                return Err(ToolError::Refused(format!(
                    "SR '{}' cannot take a VM's disks (an ISO library, detached or broken)",
                    sr.name_label
                )));
            }
            objects.push(obj("sr", "sr", &sr.uuid, &sr.name_label));
            Some((sr_ref, sr))
        }
        None => None,
    };
    let mut vifs = Vec::new();
    for query in &c.networks {
        let (net_ref, uuid, name) = ctx.network_target(query)?;
        if !network::vif_networks(model, false)
            .iter()
            .any(|(r, _)| **r == net_ref)
        {
            return Err(ToolError::Refused(format!(
                "network '{name}' is not one a VM interface can use"
            )));
        }
        objects.push(obj("network", "network", &uuid, &name));
        vifs.push(NewVmVif {
            network: net_ref,
            mac: String::new(),
        });
    }
    let affinity = match &c.host {
        Some(query) => {
            let (host_ref, host) = ctx.host_target(query)?;
            objects.push(obj("host", "host", &host.uuid, &host.name_label));
            Some(host_ref)
        }
        None => None,
    };
    if !provisioning::can_create_from(&template) {
        return Err(not_offered(&template, "a new VM from this template", false));
    }
    // The disks, as the wizard's Storage page fills them.
    let provision = template
        .other_config
        .get("disks")
        .map(|xml| provisioning::parse_provision(xml))
        .unwrap_or_default();
    let mut disks = Vec::new();
    let mut creates = vec![format!("VM '{}'", c.name)];
    let mut full_copy_sr = None;
    if !provision.is_empty() {
        let Some((sr_ref, sr)) = &sr else {
            return Err(ToolError::Invalid(format!(
                "the template '{}' makes new disks: 'sr' says where",
                template.name_label
            )));
        };
        let needed: i64 = provision.iter().map(|d| d.size).sum();
        if needed > provisioning::sr_free(sr) {
            return Err(ToolError::Refused(format!(
                "SR '{}' has {} free: the template's disks need {}",
                sr.name_label,
                bytes(provisioning::sr_free(sr)),
                bytes(needed)
            )));
        }
        for disk in provision {
            let name = format!("{} {}", c.name, disk.device);
            creates.push(format!("disk '{name}' ({})", bytes(disk.size)));
            disks.push(NewVmDisk {
                source: DiskSource::Provision,
                system: disk.kind == "system",
                name,
                userdevice: disk.device,
                description: "Created by template provisioner".to_owned(),
                size: disk.size,
                sr: sr_ref.clone(),
                bootable: disk.bootable,
            });
        }
    } else {
        let custom = !template.other_config.contains_key("default_template");
        for (_, vbd, vdi_ref, vdi) in provisioning::vm_disks(model, &template) {
            let target = match &sr {
                Some((sr_ref, _)) if custom => sr_ref.clone(),
                _ => vdi.sr.clone(),
            };
            creates.push(format!(
                "a copy of disk '{}' ({})",
                vdi.name_label,
                bytes(vdi.virtual_size)
            ));
            disks.push(NewVmDisk {
                source: DiskSource::Template(vdi_ref.clone()),
                system: vdi.r#type == xapi::VdiType::System,
                userdevice: vbd.userdevice.clone(),
                name: vdi.name_label.clone(),
                description: vdi.name_description.clone(),
                size: vdi.virtual_size,
                sr: target,
                bootable: vbd.bootable,
            });
        }
        if custom
            && let Some((sr_ref, _)) = &sr
            && disks.iter().any(|d| {
                matches!(&d.source, DiskSource::Template(v) if model.vdis.get(v).is_some_and(|x| x.sr != *sr_ref))
            })
        {
            full_copy_sr = Some(sr_ref.clone());
        }
    }
    let media = match &c.iso {
        Some(query) => {
            let groups = provisioning::iso_groups(model, None);
            let isos: Vec<(&Ref<Vdi>, &Arc<VdiRecord>)> = groups
                .iter()
                .flat_map(|g| g.isos.iter())
                .filter_map(|(r, _)| model.vdis.get_key_value(r))
                .collect();
            let iso = resolve(
                isos.iter()
                    .map(|(r, v)| (*r, v.uuid.as_str(), v.name_label.as_str())),
                query,
                "ISO",
            )?
            .clone();
            let record = &model.vdis[&iso];
            objects.push(obj("iso", "vdi", &record.uuid, &record.name_label));
            InstallMedia::Iso(iso)
        }
        None => InstallMedia::None,
    };
    let (max_vcpus, max_memory) = provisioning::template_limits(&template);
    let memory = match c.memory {
        Some(m) => {
            let m = signed(m, "memory_bytes")?;
            if m < template.memory_static_min || m > max_memory {
                return Err(ToolError::Refused(format!(
                    "the template '{}' allows {} to {} bytes of memory",
                    template.name_label, template.memory_static_min, max_memory
                )));
            }
            Some(m)
        }
        None => None,
    };
    let vcpus = match c.vcpus {
        Some(n) => {
            let n = signed(n, "vcpus")?;
            if !(1..=max_vcpus).contains(&n) {
                return Err(ToolError::Refused(format!(
                    "the template '{}' allows 1 to {max_vcpus} vCPUs",
                    template.name_label
                )));
            }
            Some(n)
        }
        None => None,
    };
    let boot_mode: Option<BootMode> = provisioning::default_boot_mode(&template);
    let spec = NewVmSpec {
        template: template_ref,
        name: c.name.clone(),
        description: c.description,
        media,
        affinity,
        vcpus_max: vcpus.unwrap_or(template.vcpus_max.max(1)),
        vcpus_at_startup: vcpus.unwrap_or_else(|| {
            template
                .vcpus_at_startup
                .clamp(1, template.vcpus_max.max(1))
        }),
        cores_per_socket: None,
        memory_static_max: memory.unwrap_or(template.memory_static_max),
        memory_dynamic_min: memory.unwrap_or(template.memory_dynamic_min),
        memory_dynamic_max: memory.unwrap_or(template.memory_dynamic_max),
        disks,
        full_copy_sr,
        vifs,
        boot_mode,
        vtpm: false,
        start: c.start,
    };
    let summary = format!(
        "make the VM '{}' from the template '{}'{}{}",
        c.name,
        template.name_label,
        match &sr {
            Some((_, sr)) => format!(" on SR '{}'", sr.name_label),
            None => String::new(),
        },
        if c.start { " and start it" } else { "" }
    );
    let mut p = ctx.prepared(ActionRequest::NewVm(Box::new(spec)), summary);
    p.objects = objects;
    p.creates = creates;
    if c.networks.is_empty() {
        p.notes
            .push("no network was named: the VM gets no interface".into());
    }
    made_vm(ctx, &mut p);
    Ok(p)
}
