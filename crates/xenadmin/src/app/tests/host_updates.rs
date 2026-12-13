//! Server updates in the window, against the mock: the Updates view of the
//! notifications area and the General tab's row, the Install Updates
//! wizard through a rolling update of the lab pool, a precheck that blocks
//! until it is answered, and an interrupted run offered again and
//! discarded.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use xapi::Ref;
use xen_core::host_updates::{Halt, PLAN_KEY, Plan, UpdateSpec};

use super::provisioning::{last_enabled, press, select, shows};
use super::xva::{open_menu, pool_window, succeeded, wait_end};
use super::*;
use crate::host_updates_strings::host_updates_strings;
use crate::host_updates_ui::{ModeChoice, Page};

const POOL: &str = "OpaqueRef:pool-0001";
const H1: &str = "OpaqueRef:host-0001";
const H2: &str = "OpaqueRef:host-0002";
const WEB: &str = "OpaqueRef:vm-web";

const KERNEL: (&str, &str, &str) = ("kernel", "4.19.19", "8.0.44.1.xcpng8.3");
const XAPI: (&str, &str, &str) = ("xapi-core", "25.6.0", "1.9.xcpng8.3");

fn page(h: &Harness<'_, XenAdminApp>) -> Option<Page> {
    h.state().host_updates.wizard.as_ref().map(|w| w.page)
}

fn show_updates(h: &mut Harness<'_, XenAdminApp>) {
    h.state_mut().events_open = true;
    h.state_mut().notifications = Notifications::Updates;
    settle(h);
}

fn open_wizard(h: &mut Harness<'_, XenAdminApp>) {
    let c = first_conn(h).unwrap().id;
    select(h, Selection::Pool(c, Ref::new(POOL)));
    open_menu(h, crate::pool_strings::pool_strings().menu_pool);
    press(h, host_updates_strings().menu_install);
    assert_eq!(page(h), Some(Page::Select));
}

/// The wizard's window is no bigger than the main window.
fn assert_wizard_fits(h: &Harness<'_, XenAdminApp>) {
    let id = egui::Id::unique("install-updates-wizard");
    let rect = h.ctx.memory(|m| m.area_rect(id)).expect("the wizard");
    let screen = h.ctx.content_rect();
    assert!(
        rect.width() < screen.width() && rect.height() < screen.height(),
        "{rect:?} in {screen:?}"
    );
}

#[test]
fn updates_view_and_general_row() {
    let runtime = runtime();
    let (server, mut h) = pool_window(&runtime);
    let s = host_updates_strings();
    server.set_pending_updates(H1, &[KERNEL, XAPI]);
    show_updates(&mut h);
    // Nothing is known until asked.
    assert!(shows(&h, s.view_title) && shows(&h, s.status_unknown));
    press(&mut h, s.check_now);
    step_until(&mut h, "the servers checked", |h| {
        shows(h, "1 of 2 servers have updates (2 packages)")
    });
    // The title counts the pool; its packages are listed under the server.
    assert!(shows(&h, "Updates (1)"));
    assert!(shows(&h, "kernel") && shows(&h, "4.19.19-8.0.44.1.xcpng8.3"));
    assert!(shows(&h, "2 updates available") && shows(&h, s.status_up_to_date));
    assert!(shows(&h, s.pool_mixed));
    assert_eq!(
        server
            .plugin_calls()
            .iter()
            .filter(|(p, f)| p == "updater.py" && f == "check_update")
            .count(),
        2
    );
    // The General tab of the server and of the pool say the same.
    h.state_mut().events_open = false;
    let c = first_conn(&h).unwrap().id;
    select(&mut h, Selection::Host(c, Ref::new(H1)));
    assert!(shows(&h, s.row_updates) && shows(&h, "2 updates available"));
    select(&mut h, Selection::Host(c, Ref::new(H2)));
    assert!(shows(&h, s.row_updates) && shows(&h, s.status_up_to_date));
    select(&mut h, Selection::Pool(c, Ref::new(POOL)));
    assert!(shows(&h, "1 of 2 servers have updates (2 packages)"));
}

#[test]
fn the_wizard_runs_a_rolling_update() {
    let runtime = runtime();
    let (server, mut h) = pool_window(&runtime);
    let s = host_updates_strings();
    let n = crate::net_strings::net_strings();
    server.set_pending_updates(H1, &[KERNEL, XAPI]);
    server.set_pending_updates(H2, &[KERNEL]);
    open_wizard(&mut h);
    assert!(shows(&h, s.select_title));
    assert_wizard_fits(&h);
    press(&mut h, n.next);
    // The local superuser has no Permissions page.
    assert_eq!(page(&h), Some(Page::Mode));
    assert!(shows(&h, s.mode_rolling) && shows(&h, s.mode_install_only));
    assert!(shows(&h, s.mode_move_back));
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(Page::Prechecks));
    step_until(&mut h, "the prechecks", |h| {
        h.state()
            .host_updates
            .wizard
            .as_ref()
            .is_some_and(|w| w.checks.is_some())
    });
    settle(&mut h);
    assert!(shows(&h, "xcp-host-01: 2 packages to install"));
    assert!(shows(&h, "xcp-host-02: 1 package to install"));
    assert!(shows(&h, s.prechecks_ok));
    assert!(last_enabled(&h, s.button_install));
    assert_wizard_fits(&h);
    press(&mut h, s.button_install);
    assert_eq!(page(&h), Some(Page::Install));
    step_until(&mut h, "the summary", |h| page(h) == Some(Page::Summary));
    settle(&mut h);
    assert!(shows(&h, s.summary_ok), "the run succeeded");
    // Every server is done, whatever the last record seen said.
    assert!(shows(&h, "Done (2 packages installed)"));
    assert!(shows(&h, "Done (1 package installed)"));
    assert!(!shows(&h, s.host_restarting));
    let status = wait_end(&mut h, "Rolling update of 'Lab Pool'");
    assert!(succeeded(&status), "{status:?}");
    assert_eq!(server.updates_installed(), vec![H1, H2]);
    assert_eq!(server.host_reboots(), vec![H1, H2]);
    assert_eq!(server.vm_power_state(WEB), "Running");
    assert_eq!(server.field("vm", WEB, "resident_on"), Some(json!(H1)));
    assert_wizard_fits(&h);
    press(&mut h, s.button_close);
    assert!(h.state().host_updates.wizard.is_none());
    // The view agrees once the pool is checked again.
    show_updates(&mut h);
    step_until(&mut h, "up to date", |h| {
        shows(h, s.status_up_to_date) && shows(h, s.view_title)
    });
}

#[test]
fn a_vm_that_cannot_move_blocks_until_answered() {
    let runtime = runtime();
    let (server, mut h) = pool_window(&runtime);
    let s = host_updates_strings();
    let n = crate::net_strings::net_strings();
    server.set_pending_updates(H1, &[KERNEL]);
    let allowed = json!(["clean_shutdown", "hard_shutdown", "suspend"]);
    server.set_field("vm", WEB, "allowed_operations", allowed);
    open_wizard(&mut h);
    press(&mut h, n.next);
    press(&mut h, n.next);
    step_until(&mut h, "the prechecks", |h| {
        h.state()
            .host_updates
            .wizard
            .as_ref()
            .is_some_and(|w| w.checks.is_some())
    });
    settle(&mut h);
    assert!(shows(&h, s.prechecks_blocked));
    assert!(
        h.query_all_by_label_contains("VM 'web-01' cannot be migrated off 'xcp-host-01'")
            .next()
            .is_some()
    );
    assert!(!last_enabled(&h, s.button_install));
    // For every VM listed: suspend.
    press(&mut h, s.halt_suspend);
    settle(&mut h);
    {
        let w = h.state().host_updates.wizard.as_ref().unwrap();
        assert_eq!(w.halt, vec![(Ref::new(WEB), Halt::Suspend)]);
        assert_eq!(w.spec().halt.len(), 1);
    }
    assert!(last_enabled(&h, s.button_install));
    // Without restarts the VM does not matter: back, the other mode.
    press(&mut h, n.previous);
    h.state_mut().host_updates.wizard.as_mut().unwrap().mode = ModeChoice::InstallOnly;
    settle(&mut h);
    press(&mut h, n.next);
    step_until(&mut h, "the prechecks again", |h| {
        h.state()
            .host_updates
            .wizard
            .as_ref()
            .is_some_and(|w| w.checks.is_some())
    });
    settle(&mut h);
    assert!(shows(&h, s.prechecks_ok));
    press(&mut h, s.button_install);
    step_until(&mut h, "the summary", |h| page(h) == Some(Page::Summary));
    assert_eq!(server.updates_installed(), vec![H1]);
    assert!(server.host_reboots().is_empty());
    // The server now waits for its restart.
    step_until(&mut h, "restart required", |h| {
        first_conn(h).is_some_and(|c| {
            xen_core::host_updates::restart_required(&c.model.hosts[&Ref::new(H1)])
        })
    });
}

#[test]
fn an_interrupted_run_is_offered_again_and_discarded() {
    let runtime = runtime();
    let (server, mut h) = pool_window(&runtime);
    let s = host_updates_strings();
    // A run that stopped after the first server, its second left disabled.
    let model = first_conn(&h).unwrap().model.clone();
    let mut plan = Plan::new(&model, &UpdateSpec::default());
    plan.hosts[0].installed = true;
    plan.hosts[0].done = true;
    plan.hosts[1].installed = true;
    plan.hosts[1].disabled = true;
    let mut other = server.field("pool", POOL, "other_config").unwrap();
    other[PLAN_KEY] = json!(plan.to_text());
    server.set_field("pool", POOL, "other_config", other);
    server.set_field("host", H2, "enabled", json!(false));
    show_updates(&mut h);
    let text = "A rolling update of 'Lab Pool' was interrupted (1 of 2 servers done).";
    step_until(&mut h, "the record seen", |h| shows(h, text));
    assert!(shows(&h, "Updates (1)"));
    // Resume opens the wizard on that pool; its first page says so.
    press(&mut h, s.resume_button);
    assert_eq!(page(&h), Some(Page::Select));
    assert!(shows(&h, s.select_resume_note));
    press(&mut h, crate::net_strings::net_strings().cancel);
    assert!(h.state().host_updates.wizard.is_none());
    // Discard asks, then puts the server back and removes the record.
    press(&mut h, s.discard_button);
    assert!(h.state().host_updates.discard.is_some());
    assert!(shows(&h, s.discard_title));
    press(&mut h, s.discard_button);
    let status = wait_end(&mut h, "Discarding the rolling update of 'Lab Pool'");
    assert!(succeeded(&status), "{status:?}");
    assert_eq!(server.field("host", H2, "enabled"), Some(json!(true)));
    assert!(
        server
            .field("pool", POOL, "other_config")
            .unwrap()
            .get(PLAN_KEY)
            .is_none()
    );
    step_until(&mut h, "the record gone", |h| !shows(h, text));
}
