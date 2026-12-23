//! Import from VMware: the wizard that logs in to an ESXi host or a vCenter,
//! lists its VMs and pulls the chosen ones into a pool
//! ([`xen_core::vmware_run`]).
//!
//! Pages: Source (address, user, password, the certificate's fingerprint),
//! Virtual Machines (by datacenter and cluster; the ones that cannot be
//! imported are greyed with the reason), Destination, Permissions for a
//! restricted user, Storage, Networking, Options, Summary, then the progress
//! of each VM and what is left to do in the guests. It may be closed while
//! the import runs: it comes back for the question after a failure and at
//! the end.

use std::collections::BTreeSet;

use egui::{Button, ComboBox, Context, DragValue, Grid, ProgressBar, RichText, ScrollArea, Ui};
use xapi::{Fingerprint, Host, Network, Ref, Sr, Vm};
use xen_core::provisioning::{BootMode, vtpm_allowed};
use xen_core::rbac::{self, RbacCheck};
use xen_core::vmware_import::{self as vmware, PowerState};
use xen_core::vmware_run::{
    self, Control, Source, SourceHandle, SourceState, SourceTarget, VmProgress, VmSpec, VmStatus,
    VmwareImport,
};
use xen_core::{
    ActionRequest, AppState, BackendHandle, Command, ConnectionId, ConnectionView, OperationKind,
    guest_os, ovf_rules, xva as rules,
};

use crate::controls::{ButtonRole, dialog_buttons};
use crate::i18n::{self, fill, strings};
use crate::ops_ui::{Entry, OpsUi};
use crate::ovf_ui::{storage_choice, storage_shortage};
use crate::pool_ui::connection_name;
use crate::prov_strings::prov_strings;
use crate::provision_ui::DialogRequest;
use crate::vmware_strings::{count_text, reason_text, source_error, vm_step, vmware_strings};
use crate::window_frame::dialog_window;
use crate::xva_ui::{error_label, nav, page_list, summary, target_picker};

/// XCP-ng's guide, with the section on VMware.
const GUIDE: &str = "https://docs.xcp-ng.org/installation/migrate-to-xcp-ng/";
/// The most VMs copied at the same time.
const MOST_AT_ONCE: usize = 8;

type Target = Option<(ConnectionId, Option<Ref<Host>>)>;

/// "Import from VMware..." of a pool (`None`) or a server.
pub fn import_entry(conn: &ConnectionView, host: Option<Ref<Host>>) -> Entry {
    Entry::Dialog {
        label: vmware_strings().menu,
        enabled: conn.status.is_connected(),
        dialog: DialogRequest::ImportFromVmware(host),
    }
}

fn size(bytes: u64) -> String {
    xen_core::format::disk_size(i64::try_from(bytes).unwrap_or(i64::MAX))
}

fn boot_text(boot: BootMode) -> &'static str {
    let p = prov_strings();
    match boot {
        BootMode::Bios => p.boot_bios,
        BootMode::Uefi => p.boot_uefi,
        BootMode::UefiSecure => p.boot_secure,
    }
}

/// Every reason `vm` cannot be imported, in words.
fn reasons(vm: &vmware::Vm) -> Vec<String> {
    vm.ineligibilities()
        .iter()
        .map(|r| {
            let (key, details) = vmware_run::reason_parts(r);
            reason_text(key, &details)
        })
        .collect()
}

/// The line under a VM's name.
fn details(vm: &vmware::Vm) -> String {
    let s = vmware_strings();
    let state = match vm.power_state {
        PowerState::Off => s.state_off,
        PowerState::On => s.state_on,
        PowerState::Suspended => s.state_suspended,
        PowerState::Unknown => s.state_unknown,
    };
    let guest = match vm.guest_full_name.as_str() {
        "" => s.vm_unknown_guest,
        name => name,
    };
    let memory = i64::try_from(vm.memory_mib << 20).unwrap_or(i64::MAX);
    fill(
        s.vm_details,
        &[
            ("state", state),
            ("guest", guest),
            (
                "cpus",
                &count_text(vm.cpus as usize, s.cpus_one, s.cpus_many),
            ),
            ("memory", &xen_core::format::memory_size(memory, false)),
            (
                "disks",
                &count_text(vm.disks.len(), s.disks_one, s.disks_many),
            ),
            ("size", &size(vm.disks_size())),
            (
                "firmware",
                match vmware_run::boot_mode_of(vm) {
                    BootMode::Bios => s.firmware_bios,
                    BootMode::Uefi => s.firmware_uefi,
                    BootMode::UefiSecure => s.firmware_secure,
                },
            ),
            (
                "snapshots",
                if vm.has_snapshots {
                    s.vm_snapshots
                } else {
                    s.vm_no_snapshots
                },
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Source,
    Vms,
    Destination,
    Rbac,
    Storage,
    Network,
    Options,
    Summary,
    /// The import runs, or has ended.
    Progress,
}

/// One line of the list of VMs; all are as high.
enum Line {
    Place { depth: usize, name: String },
    Name(usize),
    Details(usize),
}

/// A VM that was ticked, with the choices made for it.
pub(crate) struct Chosen {
    moref: String,
    pub(crate) name: String,
    /// Device key, name and size of each disk, and its SR.
    disks: Vec<(i32, String, u64, Option<Ref<Sr>>)>,
    pub(crate) boot: BootMode,
    pub(crate) template: Option<Ref<Vm>>,
    vtpm: bool,
    windows: bool,
}

/// A port group of the chosen VMs and its network.
pub(crate) type PortGroup = (String, Option<Ref<Network>>);

/// What stays once the import has begun.
struct Run {
    connection: ConnectionId,
    control: Control,
    /// Name on VMware, and whether it is a Windows.
    vms: Vec<(String, bool)>,
}

pub struct VmwareWizard {
    pub(crate) page: Page,
    pub(crate) address: String,
    pub(crate) username: String,
    /// Emptied once logged in.
    pub(crate) password: String,
    connecting: Option<SourceHandle>,
    pub(crate) source: Option<Source>,
    /// Address and user of `source`.
    logged_in: (String, String),
    search: String,
    pub(crate) ticked: BTreeSet<String>,
    pub(crate) target: Target,
    rbac_needed: bool,
    rbac_blocked: Option<String>,
    pub(crate) chosen: Vec<Chosen>,
    /// The target `chosen` was made for.
    chosen_for: Target,
    all_on_one: bool,
    sr: Option<Ref<Sr>>,
    pub(crate) port_groups: Vec<PortGroup>,
    pub(crate) keep_macs: bool,
    pub(crate) at_once: usize,
    pub(crate) start: bool,
    run: Option<Run>,
    error: Option<String>,
}

impl VmwareWizard {
    fn new(target: Target) -> Self {
        Self {
            page: Page::Source,
            address: String::new(),
            username: "root".to_owned(),
            password: String::new(),
            connecting: None,
            source: None,
            logged_in: Default::default(),
            search: String::new(),
            ticked: BTreeSet::new(),
            target,
            rbac_needed: false,
            rbac_blocked: None,
            chosen: Vec::new(),
            chosen_for: None,
            all_on_one: true,
            sr: None,
            port_groups: Vec::new(),
            keep_macs: true,
            at_once: 1,
            start: false,
            run: None,
            error: None,
        }
    }

    fn pages(&self) -> Vec<Page> {
        let mut pages = vec![Page::Source, Page::Vms, Page::Destination];
        if self.rbac_needed {
            pages.push(Page::Rbac);
        }
        pages.extend([
            Page::Storage,
            Page::Network,
            Page::Options,
            Page::Summary,
            Page::Progress,
        ]);
        pages
    }

    fn page_name(page: Page) -> &'static str {
        let s = vmware_strings();
        match page {
            Page::Source => s.page_source,
            Page::Vms => s.page_vms,
            Page::Destination => s.page_destination,
            Page::Rbac => s.page_rbac,
            Page::Storage => s.page_storage,
            Page::Network => s.page_network,
            Page::Options => s.page_options,
            Page::Summary => s.page_summary,
            Page::Progress => s.page_progress,
        }
    }

    // ---- the source ----------------------------------------------------------------------

    /// Whether `source` is of the address and user in the fields.
    fn is_logged_in(&self) -> bool {
        self.source.is_some()
            && self.password.is_empty()
            && (self.address.trim(), self.username.trim())
                == (self.logged_in.0.as_str(), self.logged_in.1.as_str())
    }

    fn connect(&mut self, trust: Option<Fingerprint>, backend: &BackendHandle) {
        self.source = None;
        self.logged_in = (
            self.address.trim().to_owned(),
            self.username.trim().to_owned(),
        );
        self.send(
            SourceTarget::Login {
                address: self.logged_in.0.clone(),
                username: self.logged_in.1.clone(),
                password: self.password.as_str().into(),
                trust,
            },
            backend,
        );
    }

    fn send(&mut self, target: SourceTarget, backend: &BackendHandle) {
        let (handle, link) = vmware_run::pair();
        self.error = None;
        self.connecting = Some(handle);
        backend.send(Command::ConnectVmware { target, link });
    }

    /// Takes what connecting gave.
    fn poll(&mut self) {
        match self.connecting.as_ref().map(SourceHandle::state) {
            Some(SourceState::Ready(source)) => {
                self.connecting = None;
                self.password.clear();
                // What cannot be imported any more is not ticked any more.
                self.ticked
                    .retain(|m| source.vm(m).is_some_and(|v| v.ineligibilities().is_empty()));
                self.source = Some(source);
                if self.page == Page::Source {
                    self.page = Page::Vms;
                }
            }
            Some(SourceState::Failed(e)) => {
                self.connecting = None;
                if matches!(*e, vmware::Error::SessionExpired) {
                    self.source = None;
                    self.page = Page::Source;
                }
                let (key, details) = vmware_run::error_parts(&e);
                self.error = Some(source_error(key, &details));
            }
            _ => {}
        }
    }

    fn waiting(&self) -> bool {
        matches!(
            self.connecting.as_ref().map(SourceHandle::state),
            Some(SourceState::Connecting | SourceState::Listing)
        )
    }

    /// What connecting is doing.
    fn connecting_label(&self, ui: &mut Ui) {
        let s = vmware_strings();
        let text = match self.connecting.as_ref().map(SourceHandle::state) {
            Some(SourceState::Connecting) => {
                fill(s.source_connecting, &[("address", &self.logged_in.0)])
            }
            Some(SourceState::Listing) => s.source_listing.to_owned(),
            _ => return,
        };
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(text);
        });
    }

    fn source_page(&mut self, ui: &mut Ui, backend: &BackendHandle) {
        let s = vmware_strings();
        ui.heading(s.source_title);
        ui.label(s.source_blurb);
        ui.add_space(8.0);
        let mut changed = false;
        ui.add_enabled_ui(!self.waiting(), |ui| {
            Grid::new("vmware-source")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    let mut field = |ui: &mut Ui, label: &str, edit: egui::TextEdit<'_>| {
                        let label = ui.label(label);
                        let edit = ui.add_sized([360.0, ui.spacing().interact_size.y], edit);
                        changed |= edit.labelled_by(label.id).changed();
                        ui.end_row();
                    };
                    let line = egui::TextEdit::singleline;
                    field(
                        ui,
                        s.source_address,
                        line(&mut self.address).hint_text(s.source_address_hint),
                    );
                    field(ui, s.source_user, line(&mut self.username));
                    field(
                        ui,
                        s.source_password,
                        line(&mut self.password).password(true),
                    );
                });
        });
        if changed {
            // Another server, or another try.
            self.connecting = None;
            self.error = None;
        }
        ui.label(RichText::new(s.source_password_note).weak());
        ui.add_space(8.0);
        ui.label(RichText::new(s.before_title).strong());
        ui.label(s.before_tools);
        ui.label(s.before_linux);
        ui.add_space(8.0);
        self.connecting_label(ui);
        if let (true, Some(source)) = (self.is_logged_in(), &self.source) {
            ui.label(fill(s.source_connected, &[("product", source.product())]));
        }
        if let Some(SourceState::Untrusted {
            host,
            fingerprint,
            previous,
        }) = self.connecting.as_ref().map(SourceHandle::state)
        {
            self.certificate(ui, &host, fingerprint, previous, backend);
        }
    }

    fn certificate(
        &mut self,
        ui: &mut Ui,
        host: &str,
        fingerprint: Fingerprint,
        previous: Option<Fingerprint>,
        backend: &BackendHandle,
    ) {
        let (s, t) = (vmware_strings(), strings());
        let warn = ui.visuals().warn_fg_color;
        if previous.is_some() {
            ui.colored_label(warn, fill(t.cert_changed, &[("server", host)]));
        } else {
            ui.label(fill(s.cert_unknown, &[("server", host)]));
        }
        ui.add_space(4.0);
        ui.label(t.cert_fingerprint);
        ui.label(RichText::new(fingerprint.to_string()).monospace().small());
        if let Some(p) = previous {
            ui.label(t.cert_previous);
            ui.label(RichText::new(p.to_string()).monospace().small().weak());
        }
        ui.label(RichText::new(s.cert_advice).weak());
        if ui.button(t.cert_trust).clicked() {
            self.connect(Some(fingerprint), backend);
        }
    }

    #[cfg(test)]
    pub(crate) fn search_for(&mut self, text: &str) {
        self.search = text.to_owned();
    }

    // ---- the virtual machines ------------------------------------------------------------

    /// The lines of the list, and the VMs shown.
    fn lines(&self, source: &Source) -> (Vec<Line>, Vec<usize>) {
        let inventory = source.inventory();
        let wanted = self.search.trim().to_lowercase();
        let matches = |i: &usize| {
            let vm = &inventory.vms[*i];
            wanted.is_empty()
                || vm.name.to_lowercase().contains(&wanted)
                || vm.guest_full_name.to_lowercase().contains(&wanted)
        };
        let (mut lines, mut shown) = (Vec::new(), Vec::new());
        let mut add = |lines: &mut Vec<Line>, vms: Vec<usize>| {
            for i in vms {
                lines.extend([Line::Name(i), Line::Details(i)]);
                shown.push(i);
            }
        };
        let place = |depth: usize, name: &str| Line::Place {
            depth,
            name: name.to_owned(),
        };
        let tree = inventory.tree();
        for datacenter in &tree.datacenters {
            let mut first = true;
            for compute in &datacenter.computes {
                let vms: Vec<_> = compute.vms.iter().copied().filter(|i| matches(i)).collect();
                if vms.is_empty() {
                    continue;
                }
                if std::mem::take(&mut first) {
                    lines.push(place(0, &datacenter.path));
                }
                lines.push(place(1, &compute.name));
                add(&mut lines, vms);
            }
        }
        let others: Vec<_> = tree.others.iter().copied().filter(|i| matches(i)).collect();
        if !others.is_empty() && !lines.is_empty() {
            lines.push(place(0, vmware_strings().other_vms));
        }
        add(&mut lines, others);
        (lines, shown)
    }

    fn vms_page(&mut self, ui: &mut Ui, backend: &BackendHandle) {
        let s = vmware_strings();
        let Some(source) = self.source.clone() else {
            return;
        };
        let vms = &source.inventory().vms;
        ui.heading(s.vms_title);
        let (lines, shown) = self.lines(&source);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(s.vms_search)
                    .desired_width(220.0),
            );
            if ui.button(s.vms_select_all).clicked() {
                let good = shown.iter().map(|i| &vms[*i]);
                let good = good.filter(|v| v.ineligibilities().is_empty());
                self.ticked.extend(good.map(|v| v.moref.clone()));
            }
            if ui.button(s.vms_select_none).clicked() {
                self.ticked.clear();
            }
            if ui
                .add_enabled(!self.waiting(), Button::new(s.vms_refresh))
                .clicked()
            {
                self.send(SourceTarget::Again(source.clone()), backend);
            }
            if self.waiting() {
                ui.spinner();
            }
        });
        ui.add_space(4.0);
        if lines.is_empty() {
            let none = if vms.is_empty() {
                s.vms_none
            } else {
                s.vms_no_match
            };
            ui.label(RichText::new(none).italics());
        }
        let height = ui.spacing().interact_size.y;
        ScrollArea::vertical()
            .id_salt("vmware-vms")
            .max_height(270.0)
            .auto_shrink([false, false])
            .show_rows(ui, height, lines.len(), |ui, range| {
                for line in &lines[range] {
                    let size = egui::vec2(ui.available_width(), height);
                    let layout = egui::Layout::left_to_right(egui::Align::Center);
                    ui.allocate_ui_with_layout(size, layout, |ui| {
                        ui.set_min_size(size);
                        self.vm_line(ui, vms, line);
                    });
                }
            });
        ui.add_space(4.0);
        let chosen = vms.iter().filter(|v| self.ticked.contains(&v.moref));
        let total = chosen.fold((0, 0), |(n, b), v| (n + 1, b + v.disks_size()));
        ui.label(fill(
            s.vms_selected,
            &[("count", &total.0.to_string()), ("size", &size(total.1))],
        ));
    }

    fn vm_line(&mut self, ui: &mut Ui, vms: &[vmware::Vm], line: &Line) {
        let s = vmware_strings();
        match line {
            Line::Place { depth, name } => {
                ui.add_space(*depth as f32 * 14.0);
                ui.strong(name);
            }
            Line::Name(i) => {
                let vm = &vms[*i];
                let why = reasons(vm);
                ui.add_space(28.0);
                let mut on = self.ticked.contains(&vm.moref);
                let tick = egui::Checkbox::new(&mut on, &vm.name);
                if ui.add_enabled(why.is_empty(), tick).changed() {
                    if on {
                        self.ticked.insert(vm.moref.clone());
                    } else {
                        self.ticked.remove(&vm.moref);
                    }
                }
                let Some(first) = why.first() else { return };
                let text = match why.len() {
                    1 => first.clone(),
                    n => fill(
                        s.vm_more_reasons,
                        &[("reason", first), ("count", &(n - 1).to_string())],
                    ),
                };
                let text = RichText::new(text).color(ui.visuals().warn_fg_color);
                ui.add(egui::Label::new(text).truncate())
                    .on_hover_text(why.join("\n"));
            }
            Line::Details(i) => {
                ui.add_space(50.0);
                let text = RichText::new(details(&vms[*i])).weak().small();
                ui.add(egui::Label::new(text).truncate());
            }
        }
    }

    // ---- the choices ---------------------------------------------------------------------

    /// The rows of the next pages, with what is proposed for each VM. The
    /// choices of a VM that was already there are kept.
    fn make_rows(&mut self, conn: &ConnectionView, show_hidden: bool) {
        let Some(source) = &self.source else { return };
        let m = &conn.model;
        let host = self.target.as_ref().and_then(|(_, h)| h.clone());
        let same = self.chosen_for == self.target;
        let srs = rules::import_srs(m, host.as_ref());
        let default_sr = ovf_rules::default_sr(m, &srs);
        if !same || self.sr.is_none() {
            self.sr = default_sr.clone();
        }
        let mut old = std::mem::take(&mut self.chosen);
        let mut groups = BTreeSet::new();
        for vm in &source.inventory().vms {
            if !self.ticked.contains(&vm.moref) {
                continue;
            }
            groups.extend(vm.nics.iter().map(|n| n.network.name().to_owned()));
            if same && let Some(i) = old.iter().position(|c| c.moref == vm.moref) {
                self.chosen.push(old.swap_remove(i));
                continue;
            }
            let boot = vmware_run::boot_mode_of(vm);
            let (id, text) = (&vm.guest_id, &vm.guest_full_name);
            let template = guest_os::closest_template(m, id, text, boot != BootMode::Bios);
            self.chosen.push(Chosen {
                moref: vm.moref.clone(),
                name: vm.name.clone(),
                disks: vm
                    .disks
                    .iter()
                    .map(|d| (d.key, d.label.clone(), d.capacity, default_sr.clone()))
                    .collect(),
                boot,
                template: template.map(|(r, _)| r.clone()),
                vtpm: vm.vtpm,
                windows: guest_os::is_windows(id, text),
            });
        }
        let nets = rules::import_networks(m, host.as_ref(), show_hidden);
        let old = std::mem::take(&mut self.port_groups);
        self.port_groups = groups
            .into_iter()
            .map(|name| {
                if same && let Some(kept) = old.iter().find(|(n, _)| *n == name) {
                    return kept.clone();
                }
                let named = nets.iter().find(|(_, n)| n.name_label == name);
                let network = named.or(nets.first()).map(|(r, _)| (*r).clone());
                (name, network)
            })
            .collect();
        self.chosen_for = self.target.clone();
    }

    fn configure_rbac(&mut self, conn: &ConnectionView) {
        self.rbac_needed = conn.rbac.as_ref().is_some_and(|r| !r.is_local_superuser);
        self.rbac_blocked = None;
        let methods = self.request().map(|r| r.rbac_methods()).unwrap_or_default();
        if let RbacCheck::Denied { .. } = rbac::check(&conn.model, conn.rbac.as_deref(), &methods) {
            let role = i18n::session_roles_text(conn);
            self.rbac_blocked = Some(fill(vmware_strings().rbac_denied, &[("role", &role)]));
        }
    }

    fn storage_error(&self, conn: &ConnectionView) -> Option<String> {
        let disks = self.chosen.iter().flat_map(|vm| {
            vm.disks.iter().filter_map(|(_, label, size, sr)| {
                let sr = if self.all_on_one { &self.sr } else { sr };
                Some((sr.clone()?, *size, format!("{} - {label}", vm.name)))
            })
        });
        storage_shortage(conn, disks)
    }

    fn storage_page(&mut self, ui: &mut Ui, conn: &ConnectionView) {
        let s = vmware_strings();
        ui.heading(s.storage_title);
        ui.label(s.storage_blurb);
        ui.add_space(6.0);
        let host = self.target.as_ref().and_then(|(_, h)| h.clone());
        let rows = self.chosen.iter_mut().flat_map(|vm| {
            let name = vm.name.clone();
            vm.disks.iter_mut().map(move |(_, label, bytes, sr)| {
                (format!("{name} - {label} ({})", size(*bytes)), sr)
            })
        });
        storage_choice(
            ui,
            conn,
            host.as_ref(),
            "vmware",
            &mut self.all_on_one,
            &mut self.sr,
            rows,
        );
        if let Some(e) = self.storage_error(conn) {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
    }

    fn network_page(&mut self, ui: &mut Ui, conn: &ConnectionView, show_hidden: bool) {
        let s = vmware_strings();
        ui.heading(s.network_title);
        if self.port_groups.is_empty() {
            ui.label(s.network_none);
            return;
        }
        ui.label(s.network_blurb);
        ui.add_space(6.0);
        let host = self.target.as_ref().and_then(|(_, h)| h.clone());
        let nets = rules::import_networks(&conn.model, host.as_ref(), show_hidden);
        Grid::new("vmware-networks")
            .num_columns(2)
            .striped(true)
            .spacing([14.0, 4.0])
            .show(ui, |ui| {
                ui.strong(s.col_port_group);
                ui.strong(s.col_network);
                ui.end_row();
                for (i, (group, network)) in self.port_groups.iter_mut().enumerate() {
                    ui.label(match group.as_str() {
                        "" => s.port_group_unknown,
                        name => name,
                    });
                    ComboBox::from_id_salt(("vmware-net", i))
                        .selected_text(network_name(conn, network.as_ref()))
                        .width(320.0)
                        .show_ui(ui, |ui| {
                            for (r, _) in &nets {
                                let r = Some((*r).clone());
                                let name = network_name(conn, r.as_ref());
                                ui.selectable_value(network, r, name);
                            }
                            ui.selectable_value(network, None, s.not_imported);
                        });
                    ui.end_row();
                }
            });
        ui.add_space(8.0);
        ui.checkbox(&mut self.keep_macs, s.keep_macs);
        if self.keep_macs {
            ui.label(RichText::new(s.keep_macs_warning).weak());
        }
    }

    fn options_page(&mut self, ui: &mut Ui, conn: &ConnectionView) {
        let s = vmware_strings();
        ui.heading(s.options_title);
        ui.label(s.options_blurb);
        ui.add_space(6.0);
        let templates = guest_os::default_templates(&conn.model);
        let template_name = |r: &Option<Ref<Vm>>| {
            let t = r.as_ref().and_then(|r| conn.model.vms.get(r));
            t.map_or(s.template_none.to_owned(), |t| t.name_label.clone())
        };
        Grid::new("vmware-options")
            .num_columns(3)
            .striped(true)
            .spacing([14.0, 4.0])
            .show(ui, |ui| {
                ui.strong(s.col_vm);
                ui.strong(s.col_boot);
                ui.strong(s.col_template);
                ui.end_row();
                for (i, vm) in self.chosen.iter_mut().enumerate() {
                    ui.label(&vm.name);
                    ComboBox::from_id_salt(("vmware-boot", i))
                        .selected_text(boot_text(vm.boot))
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for b in [BootMode::Bios, BootMode::Uefi, BootMode::UefiSecure] {
                                ui.selectable_value(&mut vm.boot, b, boot_text(b));
                            }
                        });
                    ComboBox::from_id_salt(("vmware-template", i))
                        .selected_text(template_name(&vm.template))
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut vm.template, None, s.template_none);
                            for (r, t) in &templates {
                                let r = Some((*r).clone());
                                ui.selectable_value(&mut vm.template, r, &t.name_label);
                            }
                        });
                    ui.end_row();
                }
            });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let label = ui.label(s.at_once);
            ui.add(DragValue::new(&mut self.at_once).range(1..=MOST_AT_ONCE))
                .labelled_by(label.id);
        });
        ui.checkbox(&mut self.start, s.start_vms);
    }

    fn summary_page(&mut self, ui: &mut Ui, conn: &ConnectionView) {
        let s = vmware_strings();
        ui.heading(s.summary_title);
        ui.add_space(4.0);
        let row = |k: &str, v: String| (k.to_owned(), v);
        let mut rows = Vec::new();
        if let Some(source) = &self.source {
            let text = format!("{} ({})", source.address(), source.product());
            rows.push(row(s.summary_source, text));
        }
        let host = self.target.as_ref().and_then(|(_, h)| h.as_ref());
        let host = host.and_then(|h| conn.model.hosts.get(h));
        rows.push(row(
            s.summary_destination,
            host.map_or_else(|| connection_name(conn), |h| h.name_label.clone()),
        ));
        for (i, vm) in self.chosen.iter().enumerate() {
            let text = fill(
                s.summary_vm,
                &[
                    ("vm", &vm.name),
                    (
                        "disks",
                        &count_text(vm.disks.len(), s.disks_one, s.disks_many),
                    ),
                    ("size", &size(vm.disks.iter().map(|d| d.2).sum())),
                ],
            );
            rows.push(row(if i == 0 { s.summary_vms } else { "" }, text));
        }
        for (i, (group, network)) in self.port_groups.iter().enumerate() {
            let group = match group.as_str() {
                "" => s.port_group_unknown,
                name => name,
            };
            let network = network_name(conn, network.as_ref());
            let text = fill(
                s.summary_network,
                &[("group", group), ("network", &network)],
            );
            rows.push(row(if i == 0 { s.summary_networks } else { "" }, text));
        }
        let macs = if self.keep_macs {
            s.summary_macs_kept
        } else {
            s.summary_macs_new
        };
        let start = if self.start {
            s.summary_yes
        } else {
            s.summary_no
        };
        rows.push(row(s.summary_macs, macs.to_owned()));
        rows.push(row(s.summary_start, start.to_owned()));
        summary(ui, "vmware-summary", &rows);
        ui.add_space(8.0);
        ui.label(s.summary_off);
        for vm in self.chosen.iter().filter(|v| v.vtpm) {
            let kept = vm.boot != BootMode::Bios && vtpm_allowed(&conn.model);
            let text = if kept {
                s.summary_vtpm
            } else {
                s.summary_vtpm_lost
            };
            ui.colored_label(ui.visuals().warn_fg_color, fill(text, &[("vm", &vm.name)]));
        }
    }

    /// The import the wizard's choices make.
    pub(crate) fn request(&self) -> Option<ActionRequest> {
        let source = self.source.clone()?;
        let vms = self.chosen.iter().map(|vm| VmSpec {
            moref: vm.moref.clone(),
            srs: vm
                .disks
                .iter()
                .filter_map(|(key, _, _, sr)| {
                    let sr = if self.all_on_one { &self.sr } else { sr };
                    Some((*key, sr.clone()?))
                })
                .collect(),
            boot: vm.boot,
            template: vm.template.clone(),
        });
        let networks = self
            .port_groups
            .iter()
            .filter_map(|(name, n)| Some((name.clone(), n.clone()?)));
        Some(ActionRequest::ImportVmware(Box::new(VmwareImport {
            source,
            vms: vms.collect(),
            networks: networks.collect(),
            keep_macs: self.keep_macs,
            affinity: self.target.as_ref().and_then(|(_, h)| h.clone()),
            start: self.start,
            at_once: self.at_once,
            control: Control::new(self.chosen.iter().map(|v| v.name.clone())),
        })))
    }

    fn begin(&mut self, conn: &ConnectionView, ops: &mut OpsUi, backend: &BackendHandle) {
        let Some(request) = self.request() else {
            return;
        };
        let ActionRequest::ImportVmware(spec) = &request else {
            unreachable!("made above");
        };
        self.run = Some(Run {
            connection: conn.id,
            control: spec.control.clone(),
            vms: self
                .chosen
                .iter()
                .map(|v| (v.name.clone(), v.windows))
                .collect(),
        });
        // The import logs out when it ends.
        self.source = None;
        self.page = Page::Progress;
        ops.request(conn, request, backend);
    }

    // ---- progress and results ------------------------------------------------------------

    fn is_over(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.control.is_over())
    }

    /// The window must be seen: a question waits, or it has ended.
    fn calls(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| r.control.is_over() || r.control.question().is_some())
    }

    fn progress_page(&mut self, ui: &mut Ui) {
        let s = vmware_strings();
        let Some(run) = &self.run else { return };
        let vms = run.control.vms();
        let over = run.control.is_over();
        if over && vms.iter().all(|v| matches!(v.status, VmStatus::Waiting)) {
            ui.heading(s.not_started);
            return;
        }
        ui.heading(if over {
            s.results_title
        } else {
            s.progress_title
        });
        if !over {
            ui.label(s.progress_blurb);
        }
        ui.add_space(6.0);
        if let Some(q) = run.control.question() {
            let error = i18n::describe_xapi_error(&q.error);
            ui.colored_label(
                ui.visuals().error_fg_color,
                fill(s.question, &[("vm", &q.vm), ("error", &error)]),
            );
            ui.label(count_text(q.left, s.question_ask_one, s.question_ask));
            ui.horizontal(|ui| {
                if ui.button(s.question_yes).clicked() {
                    run.control.answer(true);
                }
                if ui.button(s.question_no).clicked() {
                    run.control.answer(false);
                }
            });
            ui.add_space(6.0);
        }
        for (vm, (original, _)) in vms.iter().zip(&run.vms) {
            vm_progress(ui, vm, original);
        }
        let done = |windows: bool| {
            let mut all = vms.iter().zip(&run.vms);
            all.any(|(v, (_, w))| *w == windows && matches!(v.status, VmStatus::Done(_)))
        };
        let (linux, windows) = (done(false), done(true));
        if over && (linux || windows) {
            ui.add_space(8.0);
            ui.strong(s.next_title);
            ui.label(s.next_check);
            if linux {
                ui.label(s.next_linux);
            }
            if windows {
                ui.label(s.next_windows);
            }
            if ui.link(s.next_link).on_hover_text(GUIDE).clicked() {
                crate::update_ui::open_page(GUIDE);
            }
        }
    }

    /// Cancels the import, from its own window.
    fn cancel_run(&self, state: &AppState, backend: &BackendHandle) {
        let Some(run) = &self.run else { return };
        let ours = state.operations.iter().find(|o| {
            o.connection == Some(run.connection)
                && o.is_running()
                && o.cancellable
                && matches!(o.kind, OperationKind::ImportVmware { .. })
        });
        if let Some(op) = ours {
            backend.send(Command::CancelOperation { operation: op.id });
        }
    }

    // ---- the window ----------------------------------------------------------------------

    fn page_ok(&self, state: &AppState, conn: Option<&ConnectionView>) -> bool {
        match self.page {
            Page::Source => {
                !self.waiting()
                    && !self.address.trim().is_empty()
                    && !self.username.trim().is_empty()
                    && (!self.password.is_empty() || self.is_logged_in())
            }
            Page::Vms => !self.ticked.is_empty() && !self.waiting(),
            Page::Destination => self
                .target
                .as_ref()
                .and_then(|(c, _)| state.connection(*c))
                .is_some_and(|c| c.status.is_connected()),
            Page::Rbac => self.rbac_blocked.is_none(),
            Page::Storage => {
                let chosen = if self.all_on_one {
                    self.sr.is_some()
                } else {
                    let mut disks = self.chosen.iter().flat_map(|v| &v.disks);
                    disks.all(|d| d.3.is_some())
                };
                chosen && conn.is_some_and(|c| self.storage_error(c).is_none())
            }
            Page::Network | Page::Options => true,
            Page::Summary => conn.is_some_and(|c| c.status.is_connected()),
            Page::Progress => false,
        }
    }

    fn next(
        &mut self,
        state: &AppState,
        conn: Option<&ConnectionView>,
        ops: &mut OpsUi,
        backend: &BackendHandle,
        show_hidden: bool,
    ) {
        self.error = None;
        match (self.page, conn) {
            (Page::Source, _) if !self.is_logged_in() => return self.connect(None, backend),
            (Page::Vms, None) => {
                // The only place there is.
                let mut there = state.connections.iter();
                if let (Some(c), None) = (there.next(), there.next()) {
                    self.target = Some((c.id, None));
                }
            }
            (Page::Destination, Some(c)) => {
                self.make_rows(c, show_hidden);
                self.configure_rbac(c);
            }
            (Page::Summary, Some(c)) => return self.begin(c, ops, backend),
            _ => {}
        }
        let pages = self.pages();
        let i = pages.iter().position(|p| *p == self.page).unwrap_or(0);
        self.page = pages[(i + 1).min(pages.len() - 1)];
    }

    /// Returns false once the window is closed.
    fn show(
        &mut self,
        ctx: &Context,
        state: &AppState,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) -> bool {
        let s = vmware_strings();
        self.poll();
        let show_hidden = state.settings.preferences.show_hidden_objects;
        let conn = self
            .target
            .as_ref()
            .and_then(|(c, _)| state.connection(*c))
            .cloned();
        let conn = conn.as_deref();
        let mut open = true;
        let mut close = false;
        dialog_window(s.title)
            .id(egui::Id::unique("vmware-wizard"))
            .collapsible(false)
            .resizable(false)
            .fixed_size([840.0, 480.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    let pages = self.pages();
                    let index = pages.iter().position(|p| *p == self.page).unwrap_or(0);
                    let names: Vec<_> = pages.iter().map(|p| Self::page_name(*p)).collect();
                    page_list(ui, &names, index);
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_min_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt(("vmware-page", index))
                            .max_height(390.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| match (self.page, conn) {
                                (Page::Source, _) => self.source_page(ui, backend),
                                (Page::Vms, _) => self.vms_page(ui, backend),
                                (Page::Destination, _) => {
                                    ui.heading(s.destination_title);
                                    ui.label(s.destination_blurb);
                                    ui.add_space(6.0);
                                    target_picker(ui, state, &mut self.target);
                                }
                                (Page::Rbac, _) => {
                                    ui.heading(s.page_rbac);
                                    match &self.rbac_blocked {
                                        Some(why) => {
                                            ui.colored_label(ui.visuals().error_fg_color, why);
                                        }
                                        None => {
                                            ui.label(s.rbac_ok);
                                        }
                                    }
                                }
                                (Page::Storage, Some(c)) => self.storage_page(ui, c),
                                (Page::Network, Some(c)) => self.network_page(ui, c, show_hidden),
                                (Page::Options, Some(c)) => self.options_page(ui, c),
                                (Page::Summary, Some(c)) => self.summary_page(ui, c),
                                (Page::Progress, _) => self.progress_page(ui),
                                _ => {}
                            });
                        error_label(ui, &self.error);
                    });
                });
                ui.add_space(8.0);
                if self.page == Page::Progress {
                    let over = self.is_over();
                    dialog_buttons(ui, |row| {
                        close = row.button(ButtonRole::Primary, s.close).clicked();
                        if !over && row.button(ButtonRole::Cancel, s.cancel_import).clicked() {
                            self.cancel_run(state, backend);
                        }
                    });
                    return;
                }
                let next = if self.page == Page::Summary {
                    s.import
                } else {
                    crate::net_strings::net_strings().next
                };
                let ok = self.page_ok(state, conn);
                let (previous, next, cancel) = nav(ui, self.page != Page::Source, ok, next);
                if previous {
                    self.error = None;
                    let pages = self.pages();
                    let i = pages.iter().position(|p| *p == self.page).unwrap_or(1);
                    self.page = pages[i - 1];
                }
                if next {
                    self.next(state, conn, ops, backend, show_hidden);
                }
                close = cancel;
            });
        open && !close
    }
}

fn network_name(conn: &ConnectionView, network: Option<&Ref<Network>>) -> String {
    network
        .and_then(|r| conn.model.networks.get(r))
        .map_or_else(
            || vmware_strings().not_imported.to_owned(),
            |n| xen_core::objects::network_name(&conn.model, n),
        )
}

/// A VM of a running or ended import.
fn vm_progress(ui: &mut Ui, vm: &VmProgress, original: &str) {
    let s = vmware_strings();
    let error = ui.visuals().error_fg_color;
    ui.strong(original);
    match &vm.status {
        VmStatus::Waiting => {
            ui.label(RichText::new(s.vm_waiting).weak());
        }
        VmStatus::Running(step) => {
            ui.add(ProgressBar::new(vm.fraction as f32).show_percentage());
            ui.label(vm_step(*step));
        }
        VmStatus::Done(_) if vm.name == original => {
            ui.label(s.vm_done);
        }
        VmStatus::Done(_) => {
            ui.label(fill(s.vm_done_as, &[("name", &vm.name)]));
        }
        VmStatus::Failed(e) => {
            let text = i18n::describe_xapi_error(e);
            let text = text.trim_end_matches('.');
            ui.colored_label(error, fill(s.vm_failed, &[("error", text)]));
        }
        VmStatus::Cancelled => {
            ui.label(s.vm_cancelled);
        }
        VmStatus::Skipped => {
            ui.label(RichText::new(s.vm_skipped).weak());
        }
    }
    ui.add_space(4.0);
}

/// The wizard, shown or waiting for its import.
#[derive(Default)]
pub struct VmwareUi {
    pub(crate) wizard: Option<VmwareWizard>,
    /// Closed while the import runs.
    hidden: bool,
}

impl VmwareUi {
    /// Opens the wizard, or shows the import that runs.
    pub fn open(&mut self, target: Target) {
        let running = self.wizard.as_ref().is_some_and(|w| w.run.is_some());
        if !(running && self.hidden) {
            self.wizard = Some(VmwareWizard::new(target));
        }
        self.hidden = false;
    }

    pub fn windows(
        &mut self,
        ctx: &Context,
        state: &AppState,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        let Some(wizard) = &mut self.wizard else {
            return;
        };
        self.hidden &= !wizard.calls();
        if self.hidden || wizard.show(ctx, state, ops, backend) {
            return;
        }
        if wizard.run.is_some() && !wizard.is_over() {
            self.hidden = true;
        } else {
            self.wizard = None;
        }
    }
}
