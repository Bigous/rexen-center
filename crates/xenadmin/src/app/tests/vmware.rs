//! Import from VMware in the window, from the mock vSphere server to the
//! mock pool: the certificate shown before the password is sent, a wrong
//! password, the list with the VMs that cannot be imported greyed with the
//! reason, the search; two VMs imported with the networks, boot modes and
//! storage of the pages; the wizard closed while it runs, back for the
//! question after a failure; what to do next in the guests; and a role that
//! may not.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use vmware_import::PowerState;
use vmware_import::mock::{MockInventory, MockVsphere, PASSWORD};
use xapi::Ref;

use super::provisioning::{last_enabled, press, shows};
use super::xva::{open_menu, pool_window, succeeded, wait_end};
use super::*;
use crate::vmware_strings::{source_error, vmware_strings};
use crate::vmware_ui::{Page, VmwareWizard};

pub(super) fn wizard<'a>(h: &'a mut Harness<'_, XenAdminApp>) -> &'a mut VmwareWizard {
    h.state_mut().vmware.wizard.as_mut().expect("the wizard")
}

fn next(h: &mut Harness<'_, XenAdminApp>) {
    press(h, crate::net_strings::net_strings().next);
}

/// Whether some text has `part` in it.
fn tells(h: &Harness<'_, XenAdminApp>, part: &str) -> bool {
    h.query_all_by_label_contains(part).next().is_some()
}

/// Opens the wizard from the File menu and logs in.
pub(super) fn log_in(
    h: &mut Harness<'_, XenAdminApp>,
    vsphere: &MockVsphere,
    at_certificate: impl FnOnce(&mut Harness<'_, XenAdminApp>),
) {
    let s = vmware_strings();
    open_menu(h, strings().menu_file);
    press(h, s.menu);
    assert!(shows(h, s.source_title));
    let n = crate::net_strings::net_strings();
    assert!(!last_enabled(h, n.next));
    wizard(h).address = vsphere.address();
    wizard(h).password = PASSWORD.to_owned();
    settle(h);
    next(h);
    let cert = strings().cert_trust;
    step_until(h, "the certificate", |h| shows(h, cert));
    // Nothing was sent to a server that is not trusted.
    assert_eq!(vsphere.calls(), []);
    assert!(shows(h, &vsphere.fingerprint().to_string()));
    at_certificate(h);
    press(h, cert);
    step_until(h, "the VMs", |h| shows(h, s.vms_title));
    settle(h);
}

/// Goes from the list to the summary with these VMs.
pub(super) fn to_summary(h: &mut Harness<'_, XenAdminApp>, names: &[&str]) {
    let s = vmware_strings();
    for name in names {
        wizard(h).search_for(name);
        settle(h);
        press(h, name);
    }
    assert_eq!(wizard(h).ticked.len(), names.len());
    next(h);
    assert!(shows(h, s.destination_title));
    next(h);
    assert!(shows(h, s.storage_title));
    next(h);
    assert!(shows(h, s.network_title));
    next(h);
    assert!(shows(h, s.options_title));
    next(h);
    assert!(shows(h, s.summary_title));
}

/// The built-in template of a Windows server, which the mock pool lacks.
pub(super) fn add_windows_template(server: &MockServer) {
    let mut template = server.record("vm", "OpaqueRef:vm-template-debian").unwrap();
    template["name_label"] = json!("Windows Server 2019 (64-bit)");
    template["uuid"] = json!("5e0a7d5e-0000-4000-8000-000000002019");
    template["platform"] = json!({"viridian": "true", "device_id": "0002"});
    template["VBDs"] = json!([]);
    template["VIFs"] = json!([]);
    server.add_object("vm", "OpaqueRef:vm-template-w2019", template);
}

fn title(vsphere: &MockVsphere, count: usize) -> String {
    let address = vsphere.address();
    format!("Importing {count} VMs from VMware {address} to 'Lab Pool'")
}

fn vm(server: &MockServer, name: &str) -> Option<String> {
    let mut vms = server.refs("vm").into_iter();
    vms.find(|r| server.field("vm", r, "name_label") == Some(name.into()))
}

#[test]
fn the_list_greys_what_cannot_be_imported() {
    let runtime = runtime();
    let (_server, mut h) = pool_window(&runtime);
    let vsphere = runtime.block_on(MockVsphere::start(MockInventory::vcenter_lab()));
    let s = vmware_strings();
    log_in(&mut h, &vsphere, |_| {});
    // The password is gone once it was used.
    assert!(wizard(&mut h).password.is_empty());

    let n = crate::net_strings::net_strings();
    assert!(!last_enabled(&h, n.next), "nothing is ticked");
    // By datacenter and cluster.
    assert!(shows(&h, "Europe/DC 1") && shows(&h, "Cluster A"));
    assert!(last_enabled(&h, "accounting"));
    assert!(tells(&h, "Microsoft Windows Server 2019 (64-bit)"));
    for (name, why) in [
        ("bad-powered-on", s.why_powered_on),
        ("bad-snapshots", s.why_snapshots),
        ("bad-rdm", "Hard disk 1 is a raw device mapping (RDM)"),
        ("bad-encrypted", "Hard disk 1 is encrypted"),
        ("bad-independent", "Hard disk 1 is an independent disk"),
        ("bad-shared-bus", "Hard disk 1 is shared with other VMs"),
        ("bad-template", s.why_template),
        ("bad-suspended", s.why_suspended),
    ] {
        // The list draws the lines in sight only: the search brings each.
        wizard(&mut h).search_for(name);
        settle(&mut h);
        assert!(shows(&h, name) && !last_enabled(&h, name), "{name}");
        assert!(tells(&h, why), "{name}: {why}");
        assert!(!shows(&h, "accounting"), "the search leaves it out");
    }
    wizard(&mut h).search_for("");
    settle(&mut h);

    // Select All takes the ones that can be imported.
    press(&mut h, s.vms_select_all);
    assert_eq!(wizard(&mut h).ticked.len(), 3);
    // One is started on VMware: Refresh unticks it.
    let source = wizard(&mut h).source.clone().unwrap();
    let web = source.inventory().vms.iter().find(|v| v.name == "web");
    let web = web.unwrap().moref.clone();
    vsphere.change(|i| i.change_vm(&web, |v| v.power_state = PowerState::On));
    press(&mut h, s.vms_refresh);
    step_until(&mut h, "the list again", |h| {
        h.state().vmware.wizard.as_ref().unwrap().ticked.len() == 2
    });
    drop(source);

    // Cancel logs out.
    press(&mut h, strings().cancel);
    assert!(h.state().vmware.wizard.is_none());
    assert!(runtime.block_on(vsphere.wait_logged_out()));
    assert_eq!(vsphere.changing_calls(), []);
}

#[test]
fn a_wrong_password_is_told() {
    let runtime = runtime();
    let (_server, mut h) = pool_window(&runtime);
    let vsphere = runtime.block_on(MockVsphere::start(MockInventory::esxi_lab()));
    log_in(&mut h, &vsphere, |_| {});
    press(&mut h, crate::net_strings::net_strings().previous);
    wizard(&mut h).password = "wrong".to_owned();
    settle(&mut h);
    next(&mut h);
    // The certificate is known now.
    step_until(&mut h, "the refusal", |h| {
        shows(h, &source_error("login", &[]))
    });
    assert_eq!(wizard(&mut h).page, Page::Source);
}

#[test]
fn two_vms_are_imported() {
    let runtime = runtime();
    let (server, mut h) = pool_window(&runtime);
    add_windows_template(&server);
    let vsphere = runtime.block_on(MockVsphere::start(MockInventory::esxi_lab()));
    let s = vmware_strings();
    log_in(&mut h, &vsphere, |_| {});
    to_summary(&mut h, &["accounting", "web"]);
    // What the pages proposed.
    {
        let w = wizard(&mut h);
        let groups: Vec<_> = w.port_groups.iter().map(|g| g.0.as_str()).collect();
        assert_eq!(groups, ["Backup", "VM Network"]);
        assert!(w.keep_macs && !w.start && w.at_once == 1);
        assert!(w.chosen.iter().all(|c| c.template.is_some()));
        w.port_groups[1].1 = Some(Ref::new("OpaqueRef:net-vlan20"));
    }
    settle(&mut h);
    assert!(shows(&h, "accounting: 2 disks, 2.5 MB"));
    assert!(shows(&h, "web: 1 disk, 1 MB"));
    assert!(tells(&h, "accounting gets an empty vTPM"));
    press(&mut h, s.import);
    assert!(succeeded(&wait_end(&mut h, &title(&vsphere, 2))));
    settle(&mut h);
    assert!(shows(&h, s.results_title));
    assert!(shows(&h, s.next_linux) && shows(&h, s.next_windows));
    let accounting = vm(&server, "accounting").expect("the VM");
    let field = |f: &str| server.field("vm", &accounting, f).unwrap();
    assert_eq!(field("HVM_boot_params")["firmware"], "uefi");
    // Windows needs it; it comes from the template.
    assert_eq!(field("platform")["viridian"], "true");
    let vif = field("VIFs")[0].as_str().unwrap().to_owned();
    assert_eq!(
        server.field("vif", &vif, "network"),
        Some("OpaqueRef:net-vlan20".into())
    );
    press(&mut h, s.close);
    assert!(h.state().vmware.wizard.is_none());
    assert_eq!(vsphere.changing_calls(), []);
    assert!(runtime.block_on(vsphere.wait_logged_out()));
}

#[test]
fn a_closed_wizard_comes_back_with_its_question() {
    let runtime = runtime();
    let (server, mut h) = pool_window(&runtime);
    let vsphere = runtime.block_on(MockVsphere::start(MockInventory::esxi_lab()));
    let s = vmware_strings();
    log_in(&mut h, &vsphere, |_| {});
    to_summary(&mut h, &["accounting", "web"]);
    // Making the vTPM of the first one fails, a while after it began.
    server.fail_method("VTPM.create", Some(("INTERNAL_ERROR", &["no vTPM"])));
    server.fail_method("VTPM.create", Some(("INTERNAL_ERROR", &["no vTPM"])));
    let before = server.refs("vm").len();
    press_once(&mut h, s.import);
    press_once(&mut h, s.close);
    step_until(&mut h, "the question", |h| shows(h, s.question_yes));
    settle(&mut h);
    assert!(tells(&h, "'accounting' could not be imported"));
    assert!(shows(&h, s.question_ask_one));
    assert_eq!(server.refs("vm").len(), before, "nothing of it is left");
    press(&mut h, s.question_yes);
    step_until(&mut h, "the end", |h| shows(h, s.results_title));
    settle(&mut h);
    assert!(tells(&h, "Nothing of it was kept."));
    assert!(shows(&h, s.vm_done) || tells(&h, "Imported as"));
    assert_eq!(server.refs("vm").len(), before + 1);
    // Only the Linux advice: the Windows VM did not come over.
    assert!(shows(&h, s.next_linux) && !shows(&h, s.next_windows));
    assert!(!succeeded(&wait_end(&mut h, &title(&vsphere, 2))));
    // The reason is in words, in the Events panel too.
    let state = h.state().backend.state();
    let op = state
        .operations
        .iter()
        .find(|o| i18n::operation_title(&o.kind, &o.server) == title(&vsphere, 2));
    let xen_core::OperationStatus::Failed(xen_core::OperationFailure::Xapi(e)) =
        &op.unwrap().status
    else {
        panic!("{op:?}");
    };
    let text = i18n::describe_xapi_error(e);
    assert!(
        text.starts_with("1 of 2 VMs could not be imported. accounting: "),
        "{text}"
    );
    assert!(!text.contains("INTERNAL_ERROR"), "{text}");
}

#[test]
fn a_vm_operator_is_stopped_before_the_import() {
    let runtime = runtime();
    let server = runtime.block_on(MockServer::start(false));
    super::ha::domain_with_vm_operator(&runtime, &server);
    let mut h = app_harness(&runtime);
    h.state_mut().connect.username = "LAB\\alice".into();
    connect_through_dialog_as(&mut h, &server.address(), "alice-password");
    step_until(&mut h, "tree", |h| {
        shows(h, "Lab Pool") && first_conn(h).is_some_and(|c| c.rbac.is_some())
    });
    let vsphere = runtime.block_on(MockVsphere::start(MockInventory::esxi_lab()));
    let s = vmware_strings();
    log_in(&mut h, &vsphere, |_| {});
    wizard(&mut h).search_for("web");
    settle(&mut h);
    press(&mut h, "web");
    next(&mut h);
    assert!(shows(&h, s.destination_title));
    next(&mut h);
    assert_eq!(wizard(&mut h).page, Page::Rbac);
    assert!(shows(
        &h,
        "Your role (VM Operator) may not import VMs to this pool."
    ));
    assert!(!last_enabled(&h, crate::net_strings::net_strings().next));
}

/// Clicks a button and lets one frame pass.
fn press_once(h: &mut Harness<'_, XenAdminApp>, label: &str) {
    h.query_all_by_label(label).last().expect(label).click();
    h.step();
    h.step();
}
