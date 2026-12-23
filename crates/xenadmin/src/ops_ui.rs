//! VM and host operations in the window: the menus and toolbar buttons
//! (offered by `allowed_operations`, see [`xen_core::actions`]), the
//! confirmation questions, the RBAC check made before an operation and the
//! role elevation dialog, the maintenance mode dialog, and the server
//! submenus of Start on / Resume on / Migrate to Server (each server
//! checked with `VM.assert_can_boot_here`, like the original).
//!
//! An operation goes through [`OpsUi::request`]: maintenance mode may open
//! its dialog, operations the original confirms ask first, then
//! [`OpsUi::dispatch`] checks the session's roles and either sends the
//! command or opens the role elevation dialog.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{Align2, Button, Context, Grid, Key, RichText, TextEdit, Ui};
use xapi::{Host, HostRecord, Ref, Vm, VmRecord};
use xen_core::actions::{self, HostProblem};
use xen_core::operations::operation_kind;
use xen_core::rbac::{self, RbacCheck};
use xen_core::{
    ActionRequest, AppState, BackendHandle, Command, ConnectionId, ConnectionView,
    ElevationOutcome, HostAction, HostMenu, Notification, Precheck, PrecheckResult, VmAction,
};

use crate::branding;
use crate::controls::{ButtonRole, dialog_buttons};
use crate::i18n::{self, fill, strings};
use crate::ops_strings::ops_strings;
use crate::window_frame::dialog_window;

/// How long a server check of a submenu stays valid.
const CHECK_TTL: Duration = Duration::from_secs(15);

/// One entry of a VM or host menu.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Item {
        label: &'static str,
        enabled: bool,
        request: ActionRequest,
    },
    /// An item that opens a dialog (VM creation, snapshots, disks).
    Dialog {
        label: &'static str,
        enabled: bool,
        dialog: crate::provision_ui::DialogRequest,
    },
    /// A submenu listing the pool's servers.
    Servers {
        label: &'static str,
        enabled: bool,
        menu: HostMenu,
    },
    /// An item with a computed label (a server or pool name) that opens a
    /// dialog; `hint` explains why it is disabled.
    Named {
        label: String,
        enabled: bool,
        hint: Option<String>,
        dialog: crate::provision_ui::DialogRequest,
    },
    /// A submenu of other entries.
    Submenu {
        label: String,
        enabled: bool,
        entries: Vec<Entry>,
    },
    Separator,
}

/// A server of a Start on / Resume on / Migrate to submenu
/// ([`OpsUi::server_choices`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ServerChoice {
    /// The server's name, with why it cannot be chosen.
    pub text: String,
    /// What choosing it asks for; `None` while it cannot be chosen.
    pub request: Option<ActionRequest>,
}

/// The menu of a guest VM, in the original's order (`ContextMenuBuilder`
/// `SingleVM`), plus Pause / Unpause (toolbar-only in the original).
pub fn vm_entries(conn: &ConnectionView, vm_ref: &Ref<Vm>, vm: &VmRecord) -> Vec<Entry> {
    let o = ops_strings();
    let usable = conn.status.is_connected();
    let busy = conn.busy_vms.contains(vm_ref);
    let item = |action: VmAction| Entry::Item {
        label: i18n::action_label(&action),
        enabled: usable && actions::vm_action_available(&conn.model, vm, &action, busy),
        request: ActionRequest::Vm {
            vm: vm_ref.clone(),
            action,
        },
    };
    let servers = |label, menu| Entry::Servers {
        label,
        enabled: usable && actions::host_menu_available(&conn.model, vm, menu, busy),
        menu,
    };
    vec![
        item(VmAction::CleanShutdown),
        item(VmAction::Start),
        item(VmAction::Resume),
        item(VmAction::Suspend),
        item(VmAction::CleanReboot),
        item(VmAction::Pause),
        item(VmAction::Unpause),
        Entry::Separator,
        item(VmAction::HardShutdown),
        item(VmAction::HardReboot),
        Entry::Separator,
    ]
    .into_iter()
    .chain(crate::vapp_ui::vm_entries(
        conn,
        std::slice::from_ref(vm_ref),
    ))
    .chain([
        Entry::Separator,
        servers(o.start_on_server, HostMenu::StartOn),
        servers(o.resume_on_server, HostMenu::ResumeOn),
        Entry::Servers {
            label: o.migrate_to_server,
            // The submenu also holds the Migrate VM wizard.
            enabled: usable
                && (actions::host_menu_available(&conn.model, vm, HostMenu::Migrate, busy)
                    || xen_core::migrate::can_open_migrate(&conn.model, vm, busy)),
            menu: HostMenu::Migrate,
        },
    ])
    .collect()
}

/// The operations a tree row's context menu offers for `object`, the same
/// in the Infrastructure tree and in the organization views and saved
/// searches (`ContextMenuBuilder`): a pool's and a server's New VM, New
/// SR, Import and Export then their own operations, a guest's operations,
/// a template's or snapshot's, an SR's. Empty for the other objects.
pub fn object_entries(
    state: &AppState,
    conn: &ConnectionView,
    object: &xen_core::search_eval::ObjKey,
) -> Vec<Entry> {
    use xen_core::search_eval::ObjKey;
    match object {
        ObjKey::Pool(..) => {
            // `Helpers.PoolHasEnabledHosts`.
            let host_ok = conn
                .model
                .hosts
                .values()
                .any(|h| h.enabled && xen_core::objects::host_is_live(&conn.model, h));
            let mut entries = vec![
                crate::provision_ui::new_vm_entry(conn, None),
                crate::storage_ui::new_sr_entry(conn),
                crate::xva_ui::import_entry(conn, None),
                crate::vmware_ui::import_entry(conn, None),
                crate::backup_ui::restore_entry(conn, None),
                crate::xva_ui::export_entry(state, conn, &[], host_ok),
                Entry::Separator,
            ];
            entries.extend(crate::pool_ui::pool_entries(state, conn));
            entries
        }
        ObjKey::Host(_, host) => {
            let Some(record) = conn.model.hosts.get(host) else {
                return Vec::new();
            };
            let host_ok = record.enabled && xen_core::objects::host_is_live(&conn.model, record);
            let mut entries = vec![
                crate::provision_ui::new_vm_entry(conn, Some(host.clone())),
                crate::storage_ui::new_sr_entry(conn),
                crate::xva_ui::import_entry(conn, Some(host.clone())),
                crate::vmware_ui::import_entry(conn, Some(host.clone())),
                crate::backup_ui::restore_entry(conn, Some(host.clone())),
                crate::xva_ui::export_entry(state, conn, &[], host_ok),
                Entry::Separator,
            ];
            entries.extend(host_entries(conn, host, record));
            entries.extend(crate::pool_ui::host_entries(state, conn, host, record));
            entries
        }
        ObjKey::Vm(_, vm) => {
            let Some(record) = conn.model.vms.get(vm) else {
                return Vec::new();
            };
            if xen_core::model::is_guest(record) {
                let mut entries = vm_entries(conn, vm, record);
                entries.extend(crate::provision_ui::vm_entries(conn, vm, record));
                entries.push(crate::xva_ui::export_entry(
                    state,
                    conn,
                    std::slice::from_ref(vm),
                    false,
                ));
                entries
            } else {
                crate::provision_ui::template_entries(conn, vm, record)
            }
        }
        ObjKey::Sr(_, sr) => conn
            .model
            .srs
            .get(sr)
            .map(|record| crate::storage_ui::sr_entries(conn, sr, record))
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The menu of a host (`SingleAliveHostInPool` / `DeadHosts`).
pub fn host_entries(conn: &ConnectionView, host_ref: &Ref<Host>, host: &HostRecord) -> Vec<Entry> {
    let usable = conn.status.is_connected();
    let busy = conn.busy_hosts.contains(host_ref);
    let item = |action: HostAction| Entry::Item {
        label: i18n::host_action_label(action),
        enabled: usable && actions::host_action_available(&conn.model, host, action, busy),
        request: ActionRequest::Host {
            host: host_ref.clone(),
            action,
        },
    };
    let maintenance = if host.enabled {
        HostAction::EnterMaintenance
    } else {
        HostAction::ExitMaintenance
    };
    vec![
        item(HostAction::PowerOn),
        Entry::Separator,
        item(maintenance),
        Entry::Separator,
        item(HostAction::Reboot),
        item(HostAction::Shutdown),
        item(HostAction::RestartToolstack),
    ]
}

/// The toolbar buttons of a guest VM: Start or Shut Down, Reboot, Resume
/// or Suspend, Pause or Unpause, and the forced operations when the clean
/// ones are not offered (`ShowOnMainToolBar` in the original).
pub fn vm_toolbar(conn: &ConnectionView, vm_ref: &Ref<Vm>, vm: &VmRecord) -> Vec<Entry> {
    let entries = vm_entries(conn, vm_ref, vm);
    let find = |action: &VmAction| {
        entries
            .iter()
            .find(|e| matches!(e, Entry::Item { request: ActionRequest::Vm { action: a, .. }, .. } if a == action))
            .cloned()
            .expect("menu entry")
    };
    let enabled = |e: &Entry| matches!(e, Entry::Item { enabled: true, .. });
    let pick = |a: VmAction, b: VmAction| {
        let first = find(&a);
        if enabled(&first) { first } else { find(&b) }
    };
    let mut bar = vec![
        find(&VmAction::Start),
        find(&VmAction::CleanShutdown),
        find(&VmAction::CleanReboot),
        pick(VmAction::Resume, VmAction::Suspend),
        pick(VmAction::Unpause, VmAction::Pause),
    ];
    let clean = |a| enabled(&find(&a));
    for (forced, clean_one) in [
        (VmAction::HardShutdown, VmAction::CleanShutdown),
        (VmAction::HardReboot, VmAction::CleanReboot),
    ] {
        let entry = find(&forced);
        if enabled(&entry) && !clean(clean_one) {
            bar.push(entry);
        }
    }
    bar
}

/// The toolbar buttons of a host.
pub fn host_toolbar(conn: &ConnectionView, host_ref: &Ref<Host>, host: &HostRecord) -> Vec<Entry> {
    host_entries(conn, host_ref, host)
        .into_iter()
        .filter(|e| {
            matches!(e, Entry::Item { request: ActionRequest::Host { action, .. }, .. }
                if matches!(action, HostAction::PowerOn | HostAction::Reboot | HostAction::Shutdown))
        })
        .collect()
}

/// A confirmation question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    pub title: &'static str,
    pub text: String,
    pub yes: &'static str,
    /// "No" is the default button (host reboot and shut down).
    pub no_default: bool,
}

/// The question the original asks before `request`, if any.
pub fn confirmation(conn: &ConnectionView, request: &ActionRequest) -> Option<Confirmation> {
    let o = ops_strings();
    let model = &conn.model;
    let plain = |title, text: &str| Confirmation {
        title,
        text: text.to_owned(),
        yes: o.yes,
        no_default: false,
    };
    match request {
        ActionRequest::Balance { moves } => Some(crate::balance_ui::confirmation(conn, moves)),
        ActionRequest::Vm { vm, action } => {
            let record = model.vms.get(vm)?;
            let ha = actions::vm_ha_protected(model, record);
            let tasks = conn.busy_vms.contains(vm);
            Some(match action {
                VmAction::CleanShutdown => plain(
                    o.confirm_shutdown_vm_title,
                    if ha {
                        o.ha_confirm_shutdown_vm
                    } else {
                        o.confirm_shutdown_vm
                    },
                ),
                VmAction::CleanReboot => plain(o.confirm_reboot_vm_title, o.confirm_reboot_vm),
                VmAction::Suspend => plain(
                    o.confirm_suspend_vm_title,
                    if ha {
                        o.ha_confirm_suspend_vm
                    } else {
                        o.confirm_suspend_vm
                    },
                ),
                VmAction::HardShutdown => plain(
                    o.confirm_force_shutdown_vm_title,
                    match (ha, tasks) {
                        (true, true) => o.ha_confirm_force_shutdown_vm,
                        (true, false) => o.ha_confirm_force_shutdown_vm_no_tasks,
                        (false, true) => o.confirm_force_shutdown_vm,
                        (false, false) => o.confirm_force_shutdown_vm_no_tasks,
                    },
                ),
                VmAction::HardReboot => plain(
                    o.confirm_force_reboot_vm_title,
                    if tasks {
                        o.confirm_force_reboot_vm
                    } else {
                        o.confirm_force_reboot_vm_no_tasks
                    },
                ),
                VmAction::Migrate(h) => plain(
                    o.confirm_migrate_title,
                    &fill(
                        o.confirm_migrate,
                        &[
                            ("vm", &record.name_label),
                            (
                                "host",
                                &model
                                    .hosts
                                    .get(h)
                                    .map(|x| x.name_label.clone())
                                    .unwrap_or_default(),
                            ),
                        ],
                    ),
                ),
                _ => return None,
            })
        }
        // Asked by the Alerts view and the F7 dialogs themselves; saving
        // alerts is not confirmed.
        ActionRequest::Host { host, action } => {
            let record = model.hosts.get(host)?;
            let name = ("host", record.name_label.as_str());
            match action {
                HostAction::Reboot => Some(Confirmation {
                    title: o.confirm_reboot_host_title,
                    text: fill(o.confirm_reboot_host, &[name]),
                    yes: o.confirm_reboot_host_yes,
                    no_default: true,
                }),
                HostAction::Shutdown => {
                    let mut text = fill(o.confirm_shutdown_host, &[name]);
                    if xen_core::objects::is_coordinator(model, host) && model.hosts.len() > 1 {
                        text.push_str("\n\n");
                        text.push_str(&fill(o.shutdown_coordinator, &[name]));
                    }
                    Some(Confirmation {
                        title: o.confirm_shutdown_host_title,
                        text,
                        yes: o.confirm_shutdown_host_yes,
                        no_default: true,
                    })
                }
                HostAction::RestartToolstack => Some(plain(
                    o.confirm_restart_toolstack_title,
                    &fill(
                        o.confirm_restart_toolstack,
                        &[name, ("product", branding::PRODUCT_NAME)],
                    ),
                )),
                _ => None,
            }
        }
        ActionRequest::Sr { sr, action } => {
            use xen_core::storage::SrAction;
            let s = crate::sr_strings::sr_strings();
            let name = model
                .srs
                .get(sr)
                .map(|r| r.name_label.clone())
                .unwrap_or_default();
            let question = |title, text: String, yes, no_default| Confirmation {
                title,
                text,
                yes,
                no_default,
            };
            match action {
                SrAction::Detach => Some(question(
                    s.detach_title,
                    s.detach_text.to_owned(),
                    s.yes,
                    false,
                )),
                SrAction::Forget => Some(question(
                    s.forget_title,
                    fill(s.forget_text, &[("name", &name)]),
                    s.forget_yes,
                    true,
                )),
                SrAction::Destroy => Some(question(
                    s.destroy_title,
                    fill(s.destroy_text, &[("name", &name)]),
                    s.destroy_yes,
                    true,
                )),
                SrAction::Trim => {
                    Some(question(s.trim_title, s.trim_text.to_owned(), s.yes, false))
                }
                _ => None,
            }
        }
        ActionRequest::Device(r) => crate::dev_ui::confirmation(conn, r),
        request if request.is_vapp() => crate::vapp_ui::confirmation(conn, request),
        request if request.is_vmss() => crate::vmss_ui::confirmation(conn, request),
        request if request.is_pool() => crate::pool_ui::confirmation(conn, request),
        request if request.is_ha() || request.is_ad() => crate::ha_ui::confirmation(conn, request),
        request => crate::net_ui::confirmation(conn, request),
    }
}

struct ConfirmDialog {
    connection: ConnectionId,
    request: ActionRequest,
    question: Confirmation,
    focus: bool,
}

/// Sends `request` for connection `connection`.
fn send(connection: ConnectionId, request: ActionRequest, backend: &BackendHandle) {
    backend.send(match request {
        ActionRequest::Vm { vm, action } => Command::Vm {
            connection,
            vm,
            action,
        },
        ActionRequest::Host { host, action } => Command::Host {
            connection,
            host,
            action,
        },
        request => Command::Action {
            connection,
            request,
        },
    });
}

/// The role elevation dialog (`RoleElevationDialog`).
pub struct ElevationDialog {
    connection: ConnectionId,
    request: ActionRequest,
    action_title: String,
    server: String,
    is_pool: bool,
    current_user: String,
    current_roles: String,
    authorized: String,
    username: String,
    password: String,
    /// The request id while the credentials are being checked.
    pending: Option<u64>,
    error: Option<String>,
    focus: bool,
}

/// One VM in the maintenance mode dialog.
struct EvacuatedVm {
    vm: Ref<Vm>,
    name: String,
}

/// The maintenance mode dialog (`EvacuateHostDialog`, simplified).
struct MaintenanceDialog {
    connection: ConnectionId,
    host: Ref<Host>,
    host_name: String,
    coordinator: bool,
    /// The server chosen as new coordinator (a coordinator of several).
    new_coordinator: Option<Ref<Host>>,
    vms: Vec<EvacuatedVm>,
    /// Precheck id while asking.
    pending: Option<u64>,
    result: Option<Result<HashMap<Ref<Vm>, String>, String>>,
}

/// The server check of one submenu.
struct HostChecks {
    requested: Instant,
    /// `None` while asking; per host, why it cannot be used (if it cannot).
    result: Option<HashMap<Ref<Host>, Option<String>>>,
}

type ChecksKey = (ConnectionId, Ref<Vm>, HostMenu);

/// What a pending precheck is for.
enum PendingCheck {
    Submenu(ChecksKey),
    Maintenance,
    /// A server operation of an HA pool waits for the planner
    /// (`MaybeReduceNtolBeforeOp`).
    HaHost(ConnectionId, ActionRequest),
    /// A VM start of an HA pool waits for its agility (`VMStartAction`).
    HaAgility(ConnectionId, ActionRequest),
}

/// Operation state of the window.
#[derive(Default)]
pub struct OpsUi {
    confirm: Option<ConfirmDialog>,
    pub elevation: Option<ElevationDialog>,
    maintenance: Option<MaintenanceDialog>,
    checks: HashMap<ChecksKey, HostChecks>,
    pending: HashMap<u64, PendingCheck>,
    next_id: u64,
    /// Error messages for the window's error list.
    pub errors: Vec<String>,
    /// VMs this window just asked to start or resume (the window shows
    /// their Console tab once they run).
    pub started: Vec<(xen_core::ConnectionId, Ref<Vm>)>,
    /// Dialogs a menu asked for (opened by the window).
    pub dialog_requests: Vec<(ConnectionId, crate::provision_ui::DialogRequest)>,
}

impl OpsUi {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Asks for `request`: maintenance mode may open its dialog, and the
    /// operations the original confirms ask first.
    pub fn request(
        &mut self,
        conn: &ConnectionView,
        request: ActionRequest,
        backend: &BackendHandle,
    ) {
        if let ActionRequest::Host {
            host,
            action: HostAction::EnterMaintenance,
        } = &request
        {
            self.enter_maintenance(conn, host, backend);
            return;
        }
        match confirmation(conn, &request) {
            Some(question) => {
                self.confirm = Some(ConfirmDialog {
                    connection: conn.id,
                    request,
                    question,
                    focus: true,
                });
            }
            None => self.dispatch(conn, request, backend),
        }
    }

    /// Runs `request` if the session may; otherwise opens the role
    /// elevation dialog.
    pub fn dispatch(
        &mut self,
        conn: &ConnectionView,
        request: ActionRequest,
        backend: &BackendHandle,
    ) {
        if let ActionRequest::Vm { vm, action } = &request
            && matches!(
                action,
                VmAction::Start | VmAction::StartOn(_) | VmAction::Resume | VmAction::ResumeOn(_)
            )
        {
            self.started.push((conn.id, vm.clone()));
        }
        match rbac::check(&conn.model, conn.rbac.as_deref(), &request.rbac_methods()) {
            RbacCheck::Allowed => {
                if let Some(check) = self.ha_check(conn, &request) {
                    let id = self.next_id();
                    let pending = match &check {
                        Precheck::HaMaxFailures { .. } => PendingCheck::HaHost(conn.id, request),
                        _ => PendingCheck::HaAgility(conn.id, request),
                    };
                    self.pending.insert(id, pending);
                    backend.send(Command::Precheck {
                        connection: conn.id,
                        id,
                        check,
                    });
                    return;
                }
                send(conn.id, request, backend);
            }
            RbacCheck::Denied { authorized } => {
                tracing::info!(
                    "the session's roles do not allow this operation; asking for other credentials"
                );
                let kind = operation_kind(&conn.model, &request);
                let pool = conn.model.pool();
                let is_pool = conn.model.hosts.len() > 1;
                let server = pool
                    .map(|(_, p)| xen_core::objects::pool_name(&conn.model, p))
                    .unwrap_or_else(|| conn.server.clone());
                self.elevation = Some(ElevationDialog {
                    connection: conn.id,
                    action_title: i18n::operation_title(&kind, &conn.server),
                    request,
                    server,
                    is_pool,
                    current_user: conn.username.clone(),
                    current_roles: i18n::session_roles_text(conn),
                    authorized: authorized
                        .iter()
                        .map(|r| i18n::role_name(&r.name_label))
                        .collect::<Vec<_>>()
                        .join(", "),
                    username: String::new(),
                    password: String::new(),
                    pending: None,
                    error: None,
                    focus: true,
                });
            }
        }
    }

    /// The HA check `request` waits for, if any: the planner before a
    /// server of an HA pool goes away, a protected VM's agility before it
    /// starts.
    fn ha_check(&self, conn: &ConnectionView, request: &ActionRequest) -> Option<Precheck> {
        let model = &conn.model;
        let (_, pool) = model.pool().filter(|(_, p)| p.ha_enabled)?;
        let _ = pool;
        match request {
            ActionRequest::Host { action, .. } if xen_core::ha_run::takes_host_away(*action) => {
                Some(Precheck::HaMaxFailures {
                    restart: xen_core::ha::current_priorities(model)
                        .into_iter()
                        .collect(),
                })
            }
            ActionRequest::Vm { vm, action }
                if matches!(
                    action,
                    VmAction::Start
                        | VmAction::StartOn(_)
                        | VmAction::Resume
                        | VmAction::ResumeOn(_)
                ) && model
                    .vms
                    .get(vm)
                    .is_some_and(|v| xen_core::ha::priority(v).is_restart()) =>
            {
                Some(Precheck::Agility {
                    vms: vec![vm.clone()],
                })
            }
            _ => None,
        }
    }

    /// Asks `question` before running `request` (Yes runs it).
    fn ask(&mut self, conn: ConnectionId, request: ActionRequest, question: Confirmation) {
        self.confirm = Some(ConfirmDialog {
            connection: conn,
            request,
            question,
            focus: true,
        });
    }

    /// The planner answered for a server operation of an HA pool
    /// (`AddHostToPoolCommand.NtolDialog`).
    fn on_ha_host(
        &mut self,
        conn: &ConnectionView,
        request: ActionRequest,
        max: Option<i64>,
        backend: &BackendHandle,
    ) {
        let h = crate::ha_strings::ha_strings();
        let (Some(max), Some((_, pool)), ActionRequest::Host { host, action }) =
            (max, conn.model.pool(), &request)
        else {
            send(conn.id, request, backend);
            return;
        };
        let current = pool.ha_host_failures_to_tolerate;
        let Some(target) = xen_core::ha::ntol_before_host_operation(current, max) else {
            send(conn.id, request, backend);
            return;
        };
        let pool_name = crate::pool_ui::connection_name(conn);
        let host_name = conn
            .model
            .hosts
            .get(host)
            .map(|h| h.name_label.clone())
            .unwrap_or_default();
        let template = match (action, target) {
            (HostAction::EnterMaintenance, 0) => h.host_disable_ntol_zero,
            (HostAction::Reboot, 0) => h.host_reboot_ntol_zero,
            (_, 0) => h.host_shutdown_ntol_zero,
            (HostAction::EnterMaintenance, _) => h.host_disable_ntol_drop,
            (HostAction::Reboot, _) => h.host_reboot_ntol_drop,
            _ => h.host_shutdown_ntol_drop,
        };
        let text = fill(
            template,
            &[
                ("pool", &pool_name),
                ("host", &host_name),
                ("current", &current.to_string()),
                ("target", &target.to_string()),
            ],
        );
        let request = ActionRequest::HaHost {
            host: host.clone(),
            action: *action,
            ntol: target,
        };
        self.ask(
            conn.id,
            request,
            Confirmation {
                title: h.high_availability,
                text,
                yes: ops_strings().yes,
                no_default: true,
            },
        );
    }

    /// A protected VM's agility is known (`VMStartAbstractAction`): not
    /// agile, its priority must be cleared first.
    fn on_ha_agility(
        &mut self,
        conn: &ConnectionView,
        request: ActionRequest,
        agile: bool,
        backend: &BackendHandle,
    ) {
        let ActionRequest::Vm { vm, action } = &request else {
            return;
        };
        if agile {
            send(conn.id, request, backend);
            return;
        }
        let h = crate::ha_strings::ha_strings();
        let start = matches!(action, VmAction::Start | VmAction::StartOn(_));
        let name = conn
            .model
            .vms
            .get(vm)
            .map(|v| v.name_label.clone())
            .unwrap_or_default();
        let text = fill(
            if start {
                h.invalid_config_start
            } else {
                h.invalid_config_resume
            },
            &[("vm", &name)],
        );
        let request = ActionRequest::HaVm {
            vm: vm.clone(),
            action: action.clone(),
            unprotect: true,
            ntol: None,
        };
        self.ask(
            conn.id,
            request,
            Confirmation {
                title: h.high_availability,
                text,
                yes: h.ok,
                no_default: false,
            },
        );
    }

    /// A VM start broke the failover plan
    /// (`VMOperationCommand.StartDiagnosisForm`): offer a lower ntol, or
    /// say HA would have to be turned off. Returns whether it was that.
    fn on_start_broke_plan(
        &mut self,
        state: &AppState,
        operation: xen_core::OperationId,
        error: &xapi::Error,
    ) -> bool {
        if !error.is_api("HA_OPERATION_WOULD_BREAK_FAILOVER_PLAN") {
            return false;
        }
        let Some(op) = state.operation(operation) else {
            return false;
        };
        let (Some(c), Some(xen_core::OperationObject::Vm(vm))) = (op.connection, &op.object) else {
            return false;
        };
        let xen_core::OperationKind::VmAction {
            action, vm_name, ..
        } = &op.kind
        else {
            return false;
        };
        let start = match action {
            VmAction::Start | VmAction::StartOn(_) => true,
            VmAction::Resume | VmAction::ResumeOn(_) => false,
            _ => return false,
        };
        let Some(conn) = state.connection(c) else {
            return false;
        };
        let Some((_, pool)) = conn.model.pool() else {
            return false;
        };
        let h = crate::ha_strings::ha_strings();
        let pool_name = crate::pool_ui::connection_name(conn);
        match xen_core::ha_run::vm_start_with_lower_ntol(&conn.model, vm, action) {
            Some(request) => {
                let ActionRequest::HaVm {
                    ntol: Some(target), ..
                } = &request
                else {
                    return false;
                };
                let text = fill(
                    if start {
                        h.vm_start_ntol_drop
                    } else {
                        h.vm_resume_ntol_drop
                    },
                    &[
                        ("pool", &pool_name),
                        ("current", &pool.ha_host_failures_to_tolerate.to_string()),
                        ("vm", vm_name),
                        ("target", &target.to_string()),
                    ],
                );
                self.ask(
                    c,
                    request,
                    Confirmation {
                        title: h.high_availability,
                        text,
                        yes: ops_strings().yes,
                        no_default: true,
                    },
                );
            }
            None => self.errors.push(fill(
                if start {
                    h.vm_start_ntol_zero
                } else {
                    h.vm_resume_ntol_zero
                },
                &[("pool", &pool_name), ("vm", vm_name)],
            )),
        }
        true
    }

    fn enter_maintenance(
        &mut self,
        conn: &ConnectionView,
        host: &Ref<Host>,
        backend: &BackendHandle,
    ) {
        let o = ops_strings();
        let model = &conn.model;
        let Some(record) = model.hosts.get(host) else {
            return;
        };
        let coordinator = xen_core::objects::is_coordinator(model, host);
        if coordinator && model.pool().is_some_and(|(_, p)| p.ha_enabled) {
            self.errors.push(fill(
                o.ha_cannot_evacuate_coordinator,
                &[("host", &record.name_label)],
            ));
            return;
        }
        let vms: Vec<EvacuatedVm> = actions::running_guests(model, record)
            .into_iter()
            .map(|(r, v)| EvacuatedVm {
                vm: r.clone(),
                name: v.name_label.clone(),
            })
            .collect();
        let request = ActionRequest::Host {
            host: host.clone(),
            action: HostAction::EnterMaintenance,
        };
        // Nothing to move: no dialog (`HostMaintenanceModeCommand`).
        if vms.is_empty() && (model.hosts.len() == 1 || !coordinator) {
            self.dispatch(conn, request, backend);
            return;
        }
        let mut dialog = MaintenanceDialog {
            connection: conn.id,
            host: host.clone(),
            host_name: record.name_label.clone(),
            coordinator: coordinator && model.hosts.len() > 1,
            new_coordinator: xen_core::pool::new_coordinator_candidates(model, host)
                .first()
                .map(|(r, _)| (*r).clone()),
            vms,
            pending: None,
            result: None,
        };
        self.check_evacuation(&mut dialog, backend);
        self.maintenance = Some(dialog);
    }

    fn check_evacuation(&mut self, dialog: &mut MaintenanceDialog, backend: &BackendHandle) {
        let id = self.next_id();
        self.pending.insert(id, PendingCheck::Maintenance);
        dialog.pending = Some(id);
        dialog.result = None;
        backend.send(Command::Precheck {
            connection: dialog.connection,
            id,
            check: Precheck::Evacuation {
                host: dialog.host.clone(),
            },
        });
    }

    /// Takes the notifications meant for operations; returns the others.
    pub fn on_notification(
        &mut self,
        notification: Notification,
        state: &AppState,
        backend: &BackendHandle,
    ) -> Option<Notification> {
        match notification {
            Notification::ActionFailed {
                connection,
                kind,
                error,
                operation,
            } => {
                if self.on_start_broke_plan(state, operation, &error) {
                    return None;
                }
                let conn = state.connection(connection).map(|c| &**c);
                let server = conn.map(|c| c.server.as_str()).unwrap_or_default();
                self.errors.push(fill(
                    ops_strings().operation_failed,
                    &[
                        ("operation", &i18n::operation_title(&kind, server)),
                        ("error", &i18n::describe_xapi_error_in(conn, &error)),
                    ],
                ));
                None
            }
            Notification::Elevation {
                request_id,
                outcome,
            } => {
                let o = ops_strings();
                if let Some(dialog) = self
                    .elevation
                    .as_mut()
                    .filter(|d| d.pending == Some(request_id))
                {
                    dialog.pending = None;
                    match outcome {
                        ElevationOutcome::Authorized { .. } => self.elevation = None,
                        ElevationOutcome::NotAuthorized => {
                            dialog.error = Some(format!(
                                "{}: {}",
                                o.permission_denied, o.user_not_authorized
                            ));
                            dialog.password.clear();
                        }
                        ElevationOutcome::LoginFailed(e) => {
                            let conn = state.connection(dialog.connection).map(|c| &**c);
                            dialog.error = Some(fill(
                                o.user_authorization_failed,
                                &[
                                    ("product", branding::PRODUCT_NAME),
                                    ("user", dialog.username.trim()),
                                    ("error", &i18n::describe_xapi_error_in(conn, &e)),
                                ],
                            ));
                            dialog.password.clear();
                        }
                        ElevationOutcome::NotConnected => {
                            dialog.error = Some(strings().op_not_connected.to_owned());
                        }
                    }
                }
                None
            }
            Notification::Precheck {
                connection,
                id,
                result,
            } => {
                // Another part of the window asked (the New SR wizard).
                let Some(pending) = self.pending.remove(&id) else {
                    return Some(Notification::Precheck {
                        connection,
                        id,
                        result,
                    });
                };
                if let PendingCheck::HaHost(c, request) | PendingCheck::HaAgility(c, request) =
                    pending
                {
                    if let Some(conn) = state.connection(c) {
                        match result {
                            PrecheckResult::HaMaxFailures(max) => {
                                self.on_ha_host(conn, request, max.ok(), backend)
                            }
                            PrecheckResult::Agility(v) => {
                                let agile = v.iter().all(|(_, why)| why.is_none());
                                self.on_ha_agility(conn, request, agile, backend)
                            }
                            _ => send(c, request, backend),
                        }
                    }
                    return None;
                }
                match (Some(pending), result) {
                    (Some(PendingCheck::Submenu(key)), PrecheckResult::BootHosts(hosts)) => {
                        let conn = state.connection(key.0).map(|c| &**c);
                        let map = hosts
                            .into_iter()
                            .map(|(h, e)| {
                                let why = e.map(|e| match conn {
                                    Some(_) => i18n::short_error(&e),
                                    None => i18n::describe_xapi_error(&e),
                                });
                                (h, why)
                            })
                            .collect();
                        if let Some(c) = self.checks.get_mut(&key) {
                            c.result = Some(map);
                        }
                    }
                    (Some(PendingCheck::Maintenance), PrecheckResult::Evacuation(result)) => {
                        if let Some(d) = self.maintenance.as_mut().filter(|d| d.pending == Some(id))
                        {
                            d.pending = None;
                            let conn = state.connection(d.connection).map(|c| &**c);
                            d.result = Some(
                                result
                                    .map(|blocked| {
                                        blocked
                                            .into_iter()
                                            .map(|(vm, mut reason)| {
                                                let code = if reason.is_empty() {
                                                    String::new()
                                                } else {
                                                    reason.remove(0)
                                                };
                                                let e = xapi::Error::Api {
                                                    code,
                                                    params: reason,
                                                };
                                                (vm, i18n::describe_xapi_error_in(conn, &e))
                                            })
                                            .collect()
                                    })
                                    .map_err(|e| i18n::describe_xapi_error_in(conn, &e)),
                            );
                        }
                    }
                    _ => {}
                }
                None
            }
            Notification::HaNtolRaise {
                connection,
                host,
                current,
                max,
            } => {
                if let Some(conn) = state.connection(connection) {
                    let h = crate::ha_strings::ha_strings();
                    let host_name = conn
                        .model
                        .hosts
                        .get(&host)
                        .map(|r| r.name_label.clone())
                        .unwrap_or_default();
                    let text = fill(
                        h.host_enable_ntol_raise,
                        &[
                            ("pool", &crate::pool_ui::connection_name(conn)),
                            ("host", &host_name),
                            ("current", &current.to_string()),
                            ("max", &max.to_string()),
                        ],
                    );
                    self.ask(
                        connection,
                        ActionRequest::SetHaNtol { ntol: max },
                        Confirmation {
                            title: h.high_availability,
                            text,
                            yes: ops_strings().yes,
                            no_default: true,
                        },
                    );
                }
                None
            }
            other => Some(other),
        }
    }

    // ---- menus -------------------------------------------------------------

    /// Draws `entries` as menu items; `only_enabled` leaves out the items
    /// that cannot run (context menus, like the original's `AddIfEnabled`).
    /// Returns whether an item was chosen.
    #[allow(clippy::too_many_arguments)]
    pub fn menu(
        &mut self,
        ui: &mut Ui,
        conn: &ConnectionView,
        vm: Option<(&Ref<Vm>, &VmRecord)>,
        entries: Vec<Entry>,
        only_enabled: bool,
        backend: &BackendHandle,
    ) -> bool {
        let mut chosen = None;
        let mut dialog = None;
        let drawn = self.draw_entries(
            ui,
            conn,
            vm,
            entries,
            only_enabled,
            backend,
            &mut chosen,
            &mut dialog,
        );
        if drawn == 0 {
            ui.add_enabled(false, Button::new(ops_strings().host_menu_empty));
        }
        if let Some(dialog) = dialog {
            self.dialog_requests.push((conn.id, dialog));
            ui.close();
            return true;
        }
        match chosen {
            Some(request) => {
                self.request(conn, request, backend);
                ui.close();
                true
            }
            None => false,
        }
    }

    /// Draws `entries`; returns how many were drawn.
    #[allow(clippy::too_many_arguments)]
    fn draw_entries(
        &mut self,
        ui: &mut Ui,
        conn: &ConnectionView,
        vm: Option<(&Ref<Vm>, &VmRecord)>,
        entries: Vec<Entry>,
        only_enabled: bool,
        backend: &BackendHandle,
        chosen: &mut Option<ActionRequest>,
        dialog: &mut Option<crate::provision_ui::DialogRequest>,
    ) -> usize {
        let mut pending_separator = false;
        let mut drawn = 0;
        for entry in entries {
            match entry {
                Entry::Separator => pending_separator = drawn > 0,
                Entry::Dialog {
                    label,
                    enabled,
                    dialog: request,
                } => {
                    if only_enabled && !enabled {
                        continue;
                    }
                    if std::mem::take(&mut pending_separator) {
                        ui.separator();
                    }
                    drawn += 1;
                    if ui.add_enabled(enabled, Button::new(label)).clicked() {
                        *dialog = Some(request);
                    }
                }
                Entry::Named {
                    label,
                    enabled,
                    hint,
                    dialog: request,
                } => {
                    if only_enabled && !enabled {
                        continue;
                    }
                    if std::mem::take(&mut pending_separator) {
                        ui.separator();
                    }
                    drawn += 1;
                    let mut response = ui.add_enabled(enabled, Button::new(label));
                    if let Some(hint) = hint {
                        response = response.on_disabled_hover_text(hint);
                    }
                    if response.clicked() {
                        *dialog = Some(request);
                    }
                }
                Entry::Item {
                    label,
                    enabled,
                    request,
                } => {
                    if only_enabled && !enabled {
                        continue;
                    }
                    if std::mem::take(&mut pending_separator) {
                        ui.separator();
                    }
                    drawn += 1;
                    if ui.add_enabled(enabled, Button::new(label)).clicked() {
                        *chosen = Some(request);
                    }
                }
                Entry::Submenu {
                    label,
                    enabled,
                    entries,
                } => {
                    if only_enabled && !enabled {
                        continue;
                    }
                    if std::mem::take(&mut pending_separator) {
                        ui.separator();
                    }
                    drawn += 1;
                    if !enabled {
                        ui.add_enabled(false, Button::new(label));
                        continue;
                    }
                    crate::controls::menu_button(ui, label, |ui| {
                        let n = self
                            .draw_entries(ui, conn, vm, entries, false, backend, chosen, dialog);
                        if n == 0 {
                            ui.add_enabled(false, Button::new(ops_strings().host_menu_empty));
                        }
                    });
                }
                Entry::Servers {
                    label,
                    enabled,
                    menu,
                } => {
                    if only_enabled && !enabled {
                        continue;
                    }
                    if std::mem::take(&mut pending_separator) {
                        ui.separator();
                    }
                    drawn += 1;
                    let Some((vm_ref, vm)) = vm else { continue };
                    if !enabled {
                        ui.add_enabled(false, Button::new(label));
                        continue;
                    }
                    crate::controls::menu_button(ui, label, |ui| {
                        let can_pool_migrate =
                            actions::host_menu_available(&conn.model, vm, menu, false);
                        if (menu != HostMenu::Migrate || can_pool_migrate)
                            && let Some(request) =
                                self.servers_menu(ui, conn, vm_ref, vm, menu, backend)
                        {
                            *chosen = Some(request);
                        }
                        // `MigrateVMToolStripMenuItem.AddAdditionalMenuItems`.
                        if menu == HostMenu::Migrate {
                            ui.separator();
                            let wizard = crate::migrate_ui::migrate_wizard_entry(conn, vm_ref, vm);
                            self.draw_entries(
                                ui,
                                conn,
                                Some((vm_ref, vm)),
                                vec![wizard],
                                false,
                                backend,
                                chosen,
                                dialog,
                            );
                        }
                    });
                }
            }
        }
        drawn
    }

    /// The servers of a Start on / Resume on / Migrate to submenu: the home
    /// server first, then every host; each enabled once the server agrees.
    fn servers_menu(
        &mut self,
        ui: &mut Ui,
        conn: &ConnectionView,
        vm_ref: &Ref<Vm>,
        vm: &VmRecord,
        menu: HostMenu,
        backend: &BackendHandle,
    ) -> Option<ActionRequest> {
        let (choices, checking) = self.server_choices(conn, vm_ref, vm, menu, backend, true);
        let mut chosen = None;
        for choice in choices {
            if ui
                .add_enabled(choice.request.is_some(), Button::new(choice.text))
                .clicked()
            {
                chosen = choice.request;
            }
        }
        if checking {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        chosen
    }

    /// The items of a Start on / Resume on / Migrate to submenu: the home
    /// server first, then every host, each with what choosing it asks for
    /// once the server agrees (`None` while not), and whether the server is
    /// still being asked. The server is asked again when its last answer is
    /// stale and `refresh` (only when it never was otherwise).
    pub fn server_choices(
        &mut self,
        conn: &ConnectionView,
        vm_ref: &Ref<Vm>,
        vm: &VmRecord,
        menu: HostMenu,
        backend: &BackendHandle,
        refresh: bool,
    ) -> (Vec<ServerChoice>, bool) {
        let o = ops_strings();
        let model = &conn.model;
        let hosts: Vec<(Ref<Host>, std::sync::Arc<HostRecord>)> =
            xen_core::objects::sorted_hosts(model)
                .into_iter()
                .map(|(r, h)| (r.clone(), h.clone()))
                .collect();
        let key = (conn.id, vm_ref.clone(), menu);
        let stale = self
            .checks
            .get(&key)
            .is_none_or(|c| refresh && c.requested.elapsed() > CHECK_TTL);
        if stale {
            // Only hosts without a known problem are asked about.
            let ask: Vec<Ref<Host>> = hosts
                .iter()
                .filter(|(r, h)| actions::target_host_problem(model, vm, r, h, menu).is_none())
                .map(|(r, _)| r.clone())
                .collect();
            let id = self.next_id();
            self.pending.insert(id, PendingCheck::Submenu(key.clone()));
            self.checks.insert(
                key.clone(),
                HostChecks {
                    requested: Instant::now(),
                    result: None,
                },
            );
            backend.send(Command::Precheck {
                connection: conn.id,
                id,
                check: Precheck::BootHosts {
                    vm: vm_ref.clone(),
                    hosts: ask,
                },
            });
        }
        let checks = self.checks.get(&key).and_then(|c| c.result.as_ref());
        // `None`: still asking; `Some(None)`: usable; `Some(Some(why))`: not.
        let verdict = |r: &Ref<Host>, h: &HostRecord| -> Option<Option<String>> {
            if let Some(problem) = actions::target_host_problem(model, vm, r, h, menu) {
                return Some(Some(problem_text(problem).to_owned()));
            }
            let checks = checks?;
            Some(checks.get(r).cloned().unwrap_or(None))
        };
        let choice = |label: &str, target: Option<&Ref<Host>>| {
            let host = target.and_then(|r| hosts.iter().find(|(h, _)| h == r));
            let (text, usable) = match host {
                None => (
                    fill(
                        o.host_with_reason,
                        &[("host", label), ("reason", o.reason_no_home)],
                    ),
                    None,
                ),
                Some((r, h)) => match verdict(r, h) {
                    None => (fill(o.host_checking, &[("host", label)]), None),
                    Some(None) => (label.to_owned(), Some(r)),
                    Some(Some(why)) => (
                        fill(o.host_with_reason, &[("host", label), ("reason", &why)]),
                        None,
                    ),
                },
            };
            ServerChoice {
                text,
                request: usable.map(|r| ActionRequest::Vm {
                    vm: vm_ref.clone(),
                    action: menu.action(r.clone()),
                }),
            }
        };
        let mut choices = vec![choice(o.home_server, vm.affinity.non_null())];
        choices.extend(hosts.iter().map(|(r, h)| choice(&h.name_label, Some(r))));
        (choices, checks.is_none())
    }

    // ---- windows -----------------------------------------------------------

    /// Draws the open dialogs.
    pub fn windows(&mut self, ctx: &Context, state: &AppState, backend: &BackendHandle) {
        self.confirm_window(ctx, state, backend);
        self.elevation_window(ctx, state, backend);
        self.maintenance_window(ctx, state, backend);
        // Checks of connections that went away are dropped.
        self.checks.retain(|k, _| state.connection(k.0).is_some());
    }

    fn confirm_window(&mut self, ctx: &Context, state: &AppState, backend: &BackendHandle) {
        let Some(dialog) = self.confirm.as_mut() else {
            return;
        };
        let o = ops_strings();
        let mut answer = None;
        dialog_window(dialog.question.title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                ui.label(&dialog.question.text);
                ui.add_space(10.0);
                dialog_buttons(ui, |row| {
                    let yes = row.button(ButtonRole::Primary, dialog.question.yes);
                    let no = row.button(ButtonRole::Cancel, o.no);
                    if std::mem::take(&mut dialog.focus) {
                        if dialog.question.no_default {
                            no.request_focus();
                        } else {
                            yes.request_focus();
                        }
                    }
                    if yes.clicked() {
                        answer = Some(true);
                    }
                    if no.clicked() || row.ui().input(|i| i.key_pressed(Key::Escape)) {
                        answer = Some(false);
                    }
                });
            });
        if let Some(yes) = answer {
            let dialog = self.confirm.take().expect("open dialog");
            if yes && let Some(conn) = state.connection(dialog.connection) {
                self.dispatch(conn, dialog.request, backend);
            }
        }
    }

    fn elevation_window(&mut self, ctx: &Context, state: &AppState, backend: &BackendHandle) {
        let Some(dialog) = self.elevation.as_mut() else {
            return;
        };
        if state.connection(dialog.connection).is_none() {
            self.elevation = None;
            return;
        }
        let o = ops_strings();
        let s = strings();
        let mut submit = false;
        let mut cancel = false;
        dialog_window(branding::PRODUCT_NAME)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.strong(o.elevation_blurb);
                ui.add_space(6.0);
                Grid::new("elevation-info")
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        let rows = [
                            (o.elevation_action, dialog.action_title.as_str()),
                            (
                                if dialog.is_pool {
                                    o.elevation_pool
                                } else {
                                    o.elevation_server
                                },
                                dialog.server.as_str(),
                            ),
                            (o.elevation_user, dialog.current_user.as_str()),
                            (o.elevation_role, dialog.current_roles.as_str()),
                            (o.elevation_authorized, dialog.authorized.as_str()),
                        ];
                        for (label, value) in rows {
                            ui.label(label);
                            ui.label(value);
                            ui.end_row();
                        }
                    });
                ui.separator();
                let busy = dialog.pending.is_some();
                Grid::new("elevation-form")
                    .num_columns(2)
                    .spacing([8.0, 8.0])
                    .show(ui, |ui| {
                        let label = ui.label(o.elevation_username);
                        let user = ui
                            .add_enabled(
                                !busy,
                                TextEdit::singleline(&mut dialog.username).desired_width(220.0),
                            )
                            .labelled_by(label.id);
                        if std::mem::take(&mut dialog.focus) {
                            user.request_focus();
                        }
                        ui.end_row();
                        let label = ui.label(o.elevation_password);
                        let password = ui
                            .add_enabled(
                                !busy,
                                TextEdit::singleline(&mut dialog.password)
                                    .password(true)
                                    .desired_width(220.0),
                            )
                            .labelled_by(label.id);
                        if password.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            submit = true;
                        }
                        ui.end_row();
                    });
                if let Some(error) = &dialog.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                if busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(o.elevation_checking);
                    });
                }
                ui.add_space(6.0);
                dialog_buttons(ui, |row| {
                    let ready =
                        !busy && !dialog.username.trim().is_empty() && !dialog.password.is_empty();
                    if row
                        .add_enabled(
                            ButtonRole::Primary,
                            ready,
                            Button::new(o.elevation_authorize),
                        )
                        .clicked()
                    {
                        submit = true;
                    }
                    if row.button(ButtonRole::Cancel, s.cancel).clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            self.elevation = None;
            return;
        }
        let ready = dialog.pending.is_none()
            && !dialog.username.trim().is_empty()
            && !dialog.password.is_empty();
        if submit && ready {
            self.next_id += 1;
            let id = self.next_id;
            let dialog = self.elevation.as_mut().expect("open dialog");
            dialog.pending = Some(id);
            dialog.error = None;
            backend.send(Command::RunElevated {
                connection: dialog.connection,
                request: dialog.request.clone(),
                username: dialog.username.trim().to_owned(),
                password: std::mem::take(&mut dialog.password).into(),
                request_id: id,
            });
        }
    }

    fn maintenance_window(&mut self, ctx: &Context, state: &AppState, backend: &BackendHandle) {
        let Some(mut dialog) = self.maintenance.take() else {
            return;
        };
        let Some(conn) = state.connection(dialog.connection).cloned() else {
            return;
        };
        let o = ops_strings();
        let s = strings();
        let mut evacuate = false;
        let mut check_again = false;
        let mut cancel = false;
        dialog_window(fill(o.evacuate_title, &[("host", &dialog.host_name)]))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.label(o.evacuate_blurb);
                if dialog.coordinator {
                    let p = crate::pool_strings::pool_strings();
                    ui.add_space(4.0);
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        fill(
                            p.new_coordinator_blurb,
                            &[("console", branding::PRODUCT_NAME)],
                        ),
                    );
                    let candidates =
                        xen_core::pool::new_coordinator_candidates(&conn.model, &dialog.host);
                    let problem = xen_core::pool::new_coordinator_problem(&conn.model);
                    ui.horizontal(|ui| {
                        ui.label(p.new_coordinator_label);
                        let shown = dialog
                            .new_coordinator
                            .as_ref()
                            .and_then(|r| conn.model.hosts.get(r))
                            .map(|h| h.name_label.clone())
                            .unwrap_or_default();
                        ui.add_enabled_ui(problem.is_none(), |ui| {
                            egui::ComboBox::from_id_salt("new-coordinator")
                                .selected_text(shown)
                                .show_ui(ui, |ui| {
                                    for (r, h) in &candidates {
                                        ui.selectable_value(
                                            &mut dialog.new_coordinator,
                                            Some((*r).clone()),
                                            &h.name_label,
                                        );
                                    }
                                });
                        });
                    });
                    if let Some(problem) = problem {
                        use xen_core::pool::NewCoordinatorProblem as P;
                        let text = match problem {
                            P::SecretRotationPending => p.new_coordinator_psr,
                            P::HaEnabling => p.new_coordinator_ha_enabling,
                            P::HaDisabling => p.new_coordinator_ha_disabling,
                            P::ClusterCreating => p.new_coordinator_cluster,
                            P::NotAllowed => "",
                        };
                        if !text.is_empty() {
                            ui.colored_label(ui.visuals().warn_fg_color, text);
                        }
                    }
                }
                ui.add_space(6.0);
                ui.strong(o.evacuate_vms);
                if dialog.vms.is_empty() {
                    ui.label(RichText::new(o.evacuate_no_vms).weak());
                }
                Grid::new("evacuate-vms")
                    .num_columns(2)
                    .spacing([16.0, 4.0])
                    .show(ui, |ui| {
                        for vm in &dialog.vms {
                            ui.label(&vm.name);
                            match &dialog.result {
                                None => {
                                    ui.label(RichText::new(o.evacuate_checking).weak());
                                }
                                Some(Err(_)) => {
                                    ui.label("");
                                }
                                Some(Ok(blocked)) => match blocked.get(&vm.vm) {
                                    Some(why) => {
                                        ui.colored_label(ui.visuals().error_fg_color, why);
                                    }
                                    None => {
                                        ui.label(o.evacuate_ok);
                                    }
                                },
                            }
                            ui.end_row();
                        }
                    });
                if let Some(Err(e)) = &dialog.result {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        fill(o.evacuate_check_failed, &[("error", e)]),
                    );
                }
                if dialog.pending.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(o.evacuate_checking);
                    });
                }
                ui.add_space(8.0);
                dialog_buttons(ui, |row| {
                    let ready = matches!(&dialog.result, Some(Ok(b)) if b.is_empty())
                        && conn.status.is_connected()
                        && (!dialog.coordinator
                            || (dialog.new_coordinator.is_some()
                                && xen_core::pool::new_coordinator_problem(&conn.model).is_none()));
                    if row
                        .add_enabled(ButtonRole::Primary, ready, Button::new(o.evacuate_button))
                        .clicked()
                    {
                        evacuate = true;
                    }
                    if row
                        .add_enabled(
                            ButtonRole::Other,
                            dialog.pending.is_none(),
                            Button::new(o.evacuate_check_again),
                        )
                        .clicked()
                    {
                        check_again = true;
                    }
                    if row.button(ButtonRole::Cancel, s.cancel).clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            return;
        }
        if evacuate {
            let request = match (&dialog.new_coordinator, dialog.coordinator) {
                (Some(new_coordinator), true) => ActionRequest::EvacuateCoordinator {
                    host: dialog.host.clone(),
                    new_coordinator: new_coordinator.clone(),
                },
                _ => ActionRequest::Host {
                    host: dialog.host.clone(),
                    action: HostAction::EnterMaintenance,
                },
            };
            self.dispatch(&conn, request, backend);
            return;
        }
        if check_again {
            self.check_evacuation(&mut dialog, backend);
        }
        self.maintenance = Some(dialog);
    }
}

fn problem_text(problem: HostProblem) -> &'static str {
    let o = ops_strings();
    match problem {
        HostProblem::CurrentServer => o.reason_current_server,
        HostProblem::Offline => o.reason_offline,
        HostProblem::Disabled => o.reason_disabled,
        HostProblem::OlderThanCurrent => o.reason_older,
        HostProblem::IncompatibleCpu => o.reason_cpu,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use xen_core::{ConnectionModel, ConnectionStatus, SessionRbac};

    fn conn() -> ConnectionView {
        let model = ConnectionModel::from_database(&xapi_mock::fixture_records());
        ConnectionView {
            id: 1,
            server: "s".into(),
            username: "root".into(),
            status: ConnectionStatus::Connected {
                api_version: (2, 21),
            },
            model: Arc::new(model),
            busy_vms: Arc::default(),
            busy_hosts: Arc::default(),
            busy_srs: Arc::default(),
            rbac: Some(Arc::new(SessionRbac::superuser())),
            updates: Default::default(),
            pool_uuid: None,
            authority: "s".into(),
        }
    }

    fn labels(entries: &[Entry]) -> Vec<(&'static str, bool)> {
        entries
            .iter()
            .filter_map(|e| match e {
                Entry::Item { label, enabled, .. }
                | Entry::Servers { label, enabled, .. }
                | Entry::Dialog { label, enabled, .. } => Some((*label, *enabled)),
                Entry::Named { .. } | Entry::Submenu { .. } | Entry::Separator => None,
            })
            .collect()
    }

    #[test]
    fn running_vm_menu_and_toolbar() {
        let c = conn();
        let r = Ref::new("OpaqueRef:vm-web");
        let vm = c.model.vms[&r].clone();
        let enabled: Vec<_> = labels(&vm_entries(&c, &r, &vm))
            .into_iter()
            .filter(|(_, e)| *e)
            .map(|(l, _)| l)
            .collect();
        assert_eq!(
            enabled,
            [
                "Shut Down",
                "Suspend",
                "Reboot",
                "Pause",
                "Force Shut Down",
                "Force Reboot",
                "Migrate to Server"
            ]
        );
        let bar = labels(&vm_toolbar(&c, &r, &vm));
        assert_eq!(
            bar,
            [
                ("Start", false),
                ("Shut Down", true),
                ("Reboot", true),
                ("Suspend", true),
                ("Pause", true)
            ]
        );
    }

    #[test]
    fn confirmations_follow_the_original() {
        let c = conn();
        let vm = Ref::new("OpaqueRef:vm-web");
        let ask = |action| {
            confirmation(
                &c,
                &ActionRequest::Vm {
                    vm: vm.clone(),
                    action,
                },
            )
        };
        assert_eq!(ask(VmAction::CleanReboot).unwrap().title, "Reboot VM");
        assert!(ask(VmAction::Pause).is_none());
        assert!(ask(VmAction::Resume).is_none());
        assert!(
            ask(VmAction::HardShutdown)
                .unwrap()
                .text
                .ends_with("This operation can result in data loss.")
        );
        let host = Ref::new("OpaqueRef:host-0001");
        let q = confirmation(
            &c,
            &ActionRequest::Host {
                host,
                action: HostAction::Shutdown,
            },
        )
        .unwrap();
        assert_eq!(q.yes, "Yes, Shut Down");
        assert!(q.no_default);
        assert!(q.text.contains("is the pool coordinator"));
    }

    #[test]
    fn host_menu_by_state() {
        let c = conn();
        let r = Ref::new("OpaqueRef:host-0002");
        let host = c.model.hosts[&r].clone();
        let enabled: Vec<_> = labels(&host_entries(&c, &r, &host))
            .into_iter()
            .filter(|(_, e)| *e)
            .map(|(l, _)| l)
            .collect();
        assert_eq!(
            enabled,
            [
                "Exit Maintenance Mode",
                "Reboot",
                "Shut Down",
                "Restart Toolstack"
            ]
        );
    }
}
