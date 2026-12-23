//! The health checks in the window against the mock: the Health tab and
//! page, the fix buttons, ignoring, Options > Health, the badge and the
//! report; the Balance Load dialog; the inventory export and the search
//! grid's.

use std::path::PathBuf;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use xapi::Ref;

use super::provisioning::{conn_id, last_enabled, press, select, shows, tab};
use super::xva::{open_menu, succeeded, wait_end};
use super::*;
use crate::health_strings::health_strings;

pub(super) const POOL: &str = "OpaqueRef:pool-0001";
pub(super) const H1: &str = "OpaqueRef:host-0001";
pub(super) const H2: &str = "OpaqueRef:host-0002";
const WEB: &str = "OpaqueRef:vm-web";
const ISO: &str = "OpaqueRef:sr-iso";
const APPS: [&str; 3] = [
    "OpaqueRef:vm-app-1",
    "OpaqueRef:vm-app-2",
    "OpaqueRef:vm-app-3",
];

const ISO_BROKEN: &str = "'ISO library' is not connected on 'xcp-host-02'.";
const MAINTENANCE: &str = "'xcp-host-02' is in maintenance mode.";
const PINNED: &str =
    "'web-01' cannot be migrated off 'xcp-host-01': its disk 'web-01 root' is on local storage.";

/// A folder of this test's own, removed at the end.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rexen-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn window(
    runtime: &tokio::runtime::Runtime,
    records: Value,
    store: Arc<Store>,
) -> (MockServer, Harness<'static, XenAdminApp>) {
    let server = runtime.block_on(MockServer::start_with_records(false, records));
    server.set_task_timing(2, Duration::from_millis(20));
    let mut h = app_harness_with(runtime, store);
    connect(&mut h, &server);
    (server, h)
}

fn connect(h: &mut Harness<'_, XenAdminApp>, server: &MockServer) {
    connect_through_dialog(h, &server.address(), xapi_mock::PASSWORD);
    step_until(h, "the pool", |h| {
        first_conn(h).is_some_and(|c| c.rbac.is_some() && c.model.pool().is_some())
    });
    settle(h);
}

fn lab(runtime: &tokio::runtime::Runtime) -> (MockServer, Harness<'static, XenAdminApp>) {
    window(
        runtime,
        xapi_mock::fixture_records(),
        Arc::new(Store::default()),
    )
}

/// Opens the pool's Health tab.
fn health_tab(h: &mut Harness<'_, XenAdminApp>) {
    let c = conn_id(h);
    h.state_mut().events_open = false;
    select(h, Selection::Pool(c, Ref::new(POOL)));
    tab(h, health_strings().tab_health);
    assert_eq!(h.state().tab, Tab::Health);
}

/// The lab pool with both servers in service and three VMs that can move
/// on the first, which is overloaded.
pub(super) fn loaded_lab() -> Value {
    let mut db = xapi_mock::fixture_records();
    let h2 = &mut db["host"][H2];
    h2["enabled"] = json!(true);
    h2["other_config"] = json!({});
    for (i, id) in APPS.iter().enumerate() {
        let n = i + 1;
        let mut vm = db["vm"][WEB].clone();
        vm["uuid"] = json!(format!("aaaaaaaa-0000-4000-8000-00000000000{n}"));
        vm["name_label"] = json!(format!("app-{n}"));
        for list in ["VBDs", "VIFs", "snapshots"] {
            vm[list] = json!([]);
        }
        vm["resident_on"] = json!(H1);
        db["vm"][*id] = vm;
        db["host"][H1]["resident_VMs"]
            .as_array_mut()
            .unwrap()
            .push(json!(id));
    }
    db
}

pub(super) fn set_loads(runtime: &tokio::runtime::Runtime, server: &MockServer) {
    runtime.block_on(server.serve_member(H2));
    server.set_load(H1, "cpu_avg", Some(0.95));
    server.set_load(H2, "cpu_avg", Some(0.10));
    for id in APPS {
        server.set_load(id, "cpu_usage", Some(0.15));
    }
}

#[test]
fn the_tab_lists_what_is_wrong_and_ignores_on_request() {
    let runtime = runtime();
    let store = Arc::new(Store::default());
    let (server, mut h) = window(&runtime, xapi_mock::fixture_records(), store.clone());
    runtime.block_on(server.serve_member(H2));
    let s = health_strings();
    // The pool's icon says it from the start.
    assert!(shows(&h, s.badge_hint_one));
    health_tab(&mut h);
    step_until(&mut h, "the figures", |h| !shows(h, s.measuring));
    for text in [ISO_BROKEN, MAINTENANCE, PINNED] {
        assert!(shows(&h, text), "{text}");
    }
    assert!(shows(&h, s.error_one) && shows(&h, s.area_storage) && shows(&h, s.area_vms));
    // By object, and without the errors.
    press(&mut h, s.group_object);
    assert!(shows(&h, "xcp-host-02") && !shows(&h, s.area_vms));
    press(&mut h, s.error_one);
    assert!(!shows(&h, ISO_BROKEN) && shows(&h, MAINTENANCE));
    press(&mut h, s.error_one);
    press(&mut h, s.group_area);

    // Opened, it explains and offers the repair; ignored, it moves to the
    // end and the badge goes.
    assert!(!shows(&h, s.ignore));
    press(&mut h, ISO_BROKEN);
    assert!(shows(&h, s.ignore));
    press(&mut h, s.ignore);
    step_until(&mut h, "ignored", |h| !shows(h, ISO_BROKEN));
    settle(&mut h);
    assert!(!shows(&h, s.badge_hint_one));
    assert!(shows(&h, "Ignored (1)"));

    // Another run of the console with the same settings.
    drop(h);
    let mut h = app_harness_with(&runtime, store);
    step_until(&mut h, "the server connected again", |h| {
        first_conn(h).is_some_and(|c| c.rbac.is_some() && c.model.pool().is_some())
    });
    settle(&mut h);
    assert!(!shows(&h, s.badge_hint_one));
    health_tab(&mut h);
    // The figures move the list when they come: not under the pointer.
    step_until(&mut h, "the figures again", |h| !shows(h, s.measuring));
    settle(&mut h);
    assert!(!shows(&h, ISO_BROKEN) && shows(&h, MAINTENANCE));
    press(&mut h, "Ignored (1)");
    // The list opens over some frames.
    step_until(&mut h, "the ignored finding", |h| shows(h, ISO_BROKEN));
    settle(&mut h);
    press(&mut h, s.restore);
    step_until(&mut h, "the badge back", |h| shows(h, s.badge_hint_one));
    settle(&mut h);
    assert!(shows(&h, ISO_BROKEN) && !shows(&h, "Ignored (1)"));
}

#[test]
fn every_fix_leads_to_the_action_for_its_object() {
    let runtime = runtime();
    let (server, mut h) = lab(&runtime);
    let s = health_strings();
    health_tab(&mut h);
    let c = conn_id(&h);

    // Repair of the SR: the storage view's own dialog.
    press(&mut h, ISO_BROKEN);
    let sr = crate::sr_strings::sr_strings();
    press(&mut h, sr.repair);
    assert!(
        h.query_all_by_label_contains("Repair").count() > 1,
        "the Repair dialog"
    );
    press(&mut h, strings().cancel);
    press(&mut h, ISO_BROKEN);

    // Move the disk that ties the VM to its server.
    press(&mut h, PINNED);
    assert!(shows(&h, s.fix_move_disk));
    press(&mut h, s.fix_move_disk);
    assert!(
        h.query_all_by_label_contains("web-01 root").count() > 1,
        "the Move dialog"
    );
    press(&mut h, strings().cancel);
    press(&mut h, PINNED);

    // Exit Maintenance Mode runs as from the menu.
    press(&mut h, MAINTENANCE);
    press(&mut h, crate::ops_strings::ops_strings().exit_maintenance);
    step_until(&mut h, "out of maintenance", |h| !shows(h, MAINTENANCE));
    step_until(&mut h, "enabled", |_| {
        server.field("host", H2, "enabled") == Some(json!(true))
    });

    // Disks attached to nothing: shown marked on their SR's Storage tab.
    let mut settings = h.state().backend.state().settings.health.clone();
    settings.set_on(xen_core::health::Check::OrphanDisks, true);
    settings.orphan_days = 0;
    h.state()
        .backend
        .send(Command::SetHealthOptions(Box::new(settings)));
    let nfs = "OpaqueRef:sr-nfs";
    server.add_object("vdi", "OpaqueRef:vdi-orphan", {
        let mut vdi = server.record("vdi", "OpaqueRef:vdi-web-data").unwrap();
        vdi["uuid"] = json!("bbbbbbbb-0000-4000-8000-000000000001");
        vdi["name_label"] = json!("left over");
        vdi["VBDs"] = json!([]);
        vdi["SR"] = json!(nfs);
        vdi
    });
    let mut vdis = server.field("sr", nfs, "VDIs").unwrap();
    vdis.as_array_mut()
        .unwrap()
        .push(json!("OpaqueRef:vdi-orphan"));
    server.set_field("sr", nfs, "VDIs", vdis);
    step_until(&mut h, "the disk found", |h| {
        h.query_by_label_contains("attached to nothing").is_some()
            || h.state()
                .health
                .findings(c)
                .iter()
                .any(|f| f.check == xen_core::health::Check::OrphanDisks)
    });
    settle(&mut h);
    let text = h
        .state()
        .health
        .findings(c)
        .iter()
        .find(|f| f.check == xen_core::health::Check::OrphanDisks)
        .unwrap()
        .statement_en();
    press(&mut h, &text);
    press(&mut h, s.fix_show_disks);
    assert_eq!(h.state().selection, Some(Selection::Sr(c, Ref::new(nfs))));
    assert_eq!(h.state().tab, Tab::SrStorage);
    let marked = h.state().health.marked.clone().expect("marked disks");
    assert!(marked.disks.contains(&Ref::new("OpaqueRef:vdi-orphan")));
    assert!(shows(&h, "left over"));
    // The marks go with the selection.
    select(&mut h, Selection::Sr(c, Ref::new(ISO)));
    assert_eq!(h.state().health.marked, None);
}

#[test]
fn unread_alerts_open_the_alerts_view() {
    let runtime = runtime();
    let (server, mut h) = lab(&runtime);
    server.create_message("HA_HOST_FAILED", 1, "Host", "", "");
    health_tab(&mut h);
    let c = conn_id(&h);
    let check = xen_core::health::Check::Alerts;
    let find = move |h: &Harness<'_, XenAdminApp>| {
        h.state()
            .health
            .findings(c)
            .iter()
            .find(|f| f.check == check)
            .map(|f| f.statement_en())
    };
    step_until(&mut h, "the alert", |h| find(h).is_some());
    settle(&mut h);
    let text = find(&h).unwrap();
    press(&mut h, &text);
    press(&mut h, health_strings().fix_alerts);
    assert!(h.state().events_open);
    assert_eq!(h.state().notifications, Notifications::Alerts);
}

#[test]
fn the_page_covers_every_pool_and_writes_the_report() {
    let runtime = runtime();
    let (_server, mut h) = lab(&runtime);
    let alone = runtime.block_on(MockServer::start_lab(false, "b", 2));
    let s = health_strings();
    h.state_mut().events_open = false;
    h.state().backend.send(Command::Connect {
        server: alone.address(),
        username: xapi_mock::USERNAME.into(),
        password: Some(xapi_mock::PASSWORD.into()),
        remember_password: false,
    });
    step_until(&mut h, "both servers", |h| {
        let state = h.state().backend.state();
        state.connections.len() == 2 && state.connections.iter().all(|c| c.model.pool().is_some())
    });
    // From the home page.
    h.state_mut().selection = None;
    settle(&mut h);
    let label = h.state().health.home_label();
    press(&mut h, &label);
    assert_eq!(h.state().selection, Some(Selection::Health));
    assert!(shows(&h, s.page_title) && shows(&h, s.col_pool));
    assert!(shows(&h, ISO_BROKEN));

    let dir = TempDir::new("health-report");
    let path = dir.path("report.md");
    crate::file_dialog::tests::answer_next(Some(&path));
    press(&mut h, s.save_report);
    let report = std::fs::read_to_string(&path).unwrap();
    assert!(report.starts_with("# Health Report"), "{report}");
    assert!(report.contains("Lab Pool") && report.contains("ISO library"));
    assert!(!report.contains(xapi_mock::PASSWORD));
    // One that cannot be written says so.
    crate::file_dialog::tests::answer_next(Some(&dir.path("missing/report.md")));
    press(&mut h, s.save_report);
    assert_eq!(h.state().errors.len(), 1);
    h.state_mut().errors.clear();

    // A pool of the summary leads to its tab.
    h.get_by_role_and_label(Role::Link, "Lab Pool").click();
    settle(&mut h);
    assert!(matches!(h.state().selection, Some(Selection::Pool(..))));
    assert_eq!(h.state().tab, Tab::Health);

    // The page is in the menu of the views too, and a standalone server
    // has the tab.
    press(&mut h, crate::org_strings::org_strings().nav_more);
    press(&mut h, s.page_title);
    assert_eq!(h.state().selection, Some(Selection::Health));
    let other = h.state().backend.state().connections[1].clone();
    let host = other.model.hosts.keys().next().unwrap().clone();
    select(&mut h, Selection::Host(other.id, host));
    tab(&mut h, s.tab_health);
    assert_eq!(h.state().tab, Tab::Health);
}

#[test]
fn options_change_the_checks_at_once() {
    let runtime = runtime();
    let (_server, mut h) = lab(&runtime);
    let s = health_strings();
    health_tab(&mut h);
    assert!(shows(&h, MAINTENANCE));
    press(&mut h, s.options);
    assert!(h.state().options_open);
    assert!(shows(&h, s.options_blurb));
    // No taller than the window whatever the page.
    let options = |h: &Harness<'_, XenAdminApp>| {
        let id = egui::Id::unique("options");
        h.ctx.memory(|m| m.area_rect(id)).expect("the dialog")
    };
    let screen = h.ctx.content_rect();
    let size = options(&h).size();
    assert!(size.y < screen.height() - 100.0, "{size:?}");
    assert!(size.x < 620.0, "{size:?}");
    let title =
        crate::health_strings::check_text(xen_core::health::Check::HostDisabled.title_key());
    press(&mut h, title);
    step_until(&mut h, "the check off", |h| !shows(h, MAINTENANCE));
    settle(&mut h);
    assert_eq!(options(&h).size(), size, "it keeps its size");
    press(&mut h, s.options_reset);
    step_until(&mut h, "the check on", |h| shows(h, MAINTENANCE));
    settle(&mut h);
    press(&mut h, s.options_general);
    assert!(shows(&h, strings().options_restore));
    press(&mut h, strings().close);
    assert!(!h.state().options_open);
}

/// Moves of the last proposal, or `None` while it is being worked out.
fn proposed(h: &Harness<'_, XenAdminApp>) -> Option<usize> {
    h.state().balance.proposed()
}

fn open_balance(h: &mut Harness<'_, XenAdminApp>) {
    let c = conn_id(h);
    h.state_mut().events_open = true;
    select(h, Selection::Pool(c, Ref::new(POOL)));
    open_menu(h, crate::pool_strings::pool_strings().menu_pool);
    press(h, health_strings().balance_menu);
    step_until(h, "the recommendation", |h| proposed(h).is_some());
    settle(h);
}

fn residents(server: &MockServer, host: &str) -> usize {
    server
        .residents()
        .iter()
        .filter(|(vm, on)| on == host && APPS.contains(&vm.as_str()))
        .count()
}

#[test]
fn balancing_recommends_asks_and_migrates_the_ticked_moves() {
    let runtime = runtime();
    let (server, mut h) = window(&runtime, loaded_lab(), Arc::new(Store::default()));
    set_loads(&runtime, &server);
    let s = health_strings();
    open_balance(&mut h);
    let moves = proposed(&h).unwrap();
    assert!(moves >= 2, "{moves}");
    assert!(shows(&h, s.balance_moves) && shows(&h, s.balance_after));
    let id = egui::Id::unique("balance-load");
    let rect = h.ctx.memory(|m| m.area_rect(id)).expect("the dialog");
    let screen = h.ctx.content_rect();
    assert!(screen.contains_rect(rect), "{rect:?}");
    assert!(rect.width() < 760.0 && rect.height() < 600.0, "{rect:?}");

    // Without the first one.
    let title = "app-1: xcp-host-01 to xcp-host-02";
    assert!(shows(&h, title));
    press(&mut h, title);
    press(&mut h, s.balance_apply);
    // Nothing moved yet: the question names what is ticked.
    assert_eq!(residents(&server, H2), 0);
    let question = h
        .query_all_by_label_contains("one at a time")
        .next()
        .and_then(|n| n.accesskit_node().label().or(n.accesskit_node().value()))
        .expect("the question");
    assert!(question.contains("app-2") && !question.contains("app-1"));
    press(&mut h, s.balance_confirm_yes);
    step_until(&mut h, "the dialog closed", |h| proposed(h).is_none());
    let title = crate::health_strings::balance_title("Lab Pool", moves - 1);
    let status = wait_end(&mut h, &title);
    assert!(succeeded(&status), "{status:?}");
    assert_eq!(residents(&server, H2), moves - 1);
    assert_eq!(
        server.field("vm", APPS[0], "resident_on"),
        Some(json!(H1)),
        "the unticked one stayed"
    );
}

#[test]
fn balancing_stops_at_a_failed_move() {
    let runtime = runtime();
    let (server, mut h) = window(&runtime, loaded_lab(), Arc::new(Store::default()));
    set_loads(&runtime, &server);
    let s = health_strings();
    // From the finding's button.
    health_tab(&mut h);
    let cpu = "The CPUs of 'xcp-host-01' averaged 95% over the last 15 minutes.";
    step_until(&mut h, "the load", |h| shows(h, cpu));
    settle(&mut h);
    press(&mut h, cpu);
    press(&mut h, s.balance_menu);
    step_until(&mut h, "the recommendation", |h| proposed(h).is_some());
    settle(&mut h);
    let moves = proposed(&h).unwrap();
    for vm in APPS {
        server.refuse_boot(vm, H2, Some(("HOST_NOT_ENOUGH_FREE_MEMORY", &["1", "0"])));
    }
    press(&mut h, s.balance_apply);
    press(&mut h, s.balance_confirm_yes);
    let title = crate::health_strings::balance_title("Lab Pool", moves);
    let status = wait_end(&mut h, &title);
    assert!(
        matches!(status, xen_core::OperationStatus::Failed(_)),
        "{status:?}"
    );
    assert_eq!(residents(&server, H2), 0);
}

#[test]
fn balancing_a_pool_in_order_or_with_one_server() {
    let runtime = runtime();
    let (server, mut h) = window(&runtime, loaded_lab(), Arc::new(Store::default()));
    runtime.block_on(server.serve_member(H2));
    server.set_load(H1, "cpu_avg", Some(0.20));
    server.set_load(H2, "cpu_avg", Some(0.15));
    for id in APPS {
        server.set_load(id, "cpu_usage", Some(0.05));
    }
    let s = health_strings();
    open_balance(&mut h);
    assert_eq!(proposed(&h), Some(0));
    assert!(shows(&h, s.balance_balanced));
    assert!(!last_enabled(&h, s.balance_apply));
    press(&mut h, strings().cancel);
    // The lab as it is has a server in maintenance mode.
    let (server, mut h) = lab(&runtime);
    runtime.block_on(server.serve_member(H2));
    let c = conn_id(&h);
    select(&mut h, Selection::Pool(c, Ref::new(POOL)));
    open_menu(&mut h, crate::pool_strings::pool_strings().menu_pool);
    press(&mut h, s.balance_menu);
    step_until(&mut h, "why not", |h| shows(h, s.balance_one_host));
    assert!(!last_enabled(&h, s.balance_apply));
}

#[test]
fn the_inventory_goes_to_a_folder_or_a_zip() {
    let runtime = runtime();
    let (_server, mut h) = lab(&runtime);
    let s = health_strings();
    let dir = TempDir::new("inventory");
    open_menu(&mut h, strings().menu_file);
    press(&mut h, s.export_menu);
    assert!(shows(&h, s.export_blurb));
    assert!(!last_enabled(&h, s.export_button), "no folder yet");
    let id = egui::Id::unique("export-inventory");
    let rect = h.ctx.memory(|m| m.area_rect(id)).expect("the dialog");
    assert!(rect.width() < 560.0 && rect.height() < 420.0, "{rect:?}");
    let folder = dir.path("lab");
    crate::file_dialog::tests::answer_next(Some(&folder));
    press(&mut h, strings().browse);
    press(&mut h, s.export_button);
    let done = format!("11 files were written to {folder}.");
    step_until(&mut h, "the export", |h| shows(h, &done));
    let read = |file: &str| std::fs::read_to_string(dir.0.join("lab").join(file)).unwrap();
    assert!(read("vms.csv").contains("web-01"));
    assert!(read("health.csv").contains("sr_broken"));
    // Again: it says what it replaces.
    settle(&mut h);
    press(&mut h, strings().close);
    open_menu(&mut h, strings().menu_file);
    press(&mut h, s.export_menu);
    crate::file_dialog::tests::answer_next(Some(&folder));
    press(&mut h, strings().browse);
    assert!(shows(&h, s.export_exists));

    // As one file; without a pool there is nothing to write.
    press(&mut h, s.export_zip);
    let zip = dir.path("lab");
    crate::file_dialog::tests::answer_next(Some(&zip));
    press(&mut h, strings().browse);
    press(&mut h, "Lab Pool");
    assert!(!last_enabled(&h, s.export_button));
    press(&mut h, "Lab Pool");
    press(&mut h, s.export_button);
    let done = format!("The inventory was written to {zip}.zip.");
    step_until(&mut h, "the ZIP file", |h| shows(h, &done));
    let bytes = std::fs::read(format!("{zip}.zip")).unwrap();
    assert_eq!(&bytes[..4], b"PK\x03\x04");
    // Nothing half-written is left.
    let left: Vec<_> = std::fs::read_dir(&dir.0)
        .unwrap()
        .chain(std::fs::read_dir(dir.0.join("lab")).unwrap())
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert_eq!(left, Vec::<String>::new());
}

#[test]
fn the_search_grid_exports_what_it_shows() {
    let runtime = runtime();
    let (_server, mut h) = lab(&runtime);
    let s = health_strings();
    let dir = TempDir::new("search-csv");
    let c = conn_id(&h);
    select(&mut h, Selection::Pool(c, Ref::new(POOL)));
    tab(&mut h, crate::org_strings::org_strings().tab_search);
    let path = dir.path("grid.csv");
    crate::file_dialog::tests::answer_next(Some(&path));
    press(&mut h, s.search_export);
    let text = std::fs::read_to_string(&path).unwrap();
    let head = text.lines().next().unwrap();
    assert!(head.contains("Name,") && head.ends_with(",UUID"), "{head}");
    let web = text.lines().find(|l| l.contains("web-01")).expect("a VM");
    let uuid = &h.state().backend.state().connections[0].model.vms[&Ref::new(WEB)]
        .uuid
        .clone();
    assert!(web.ends_with(uuid.as_str()), "{web}");
    // Cancelled: nothing happens.
    crate::file_dialog::tests::answer_next(None);
    press(&mut h, s.search_export);
    assert!(h.state().errors.is_empty());
}

/// The views on the records of a real XCP-ng 8.3 server.
#[test]
fn a_real_shaped_server_draws_quickly() {
    let runtime = runtime();
    let (_server, mut h) = window(
        &runtime,
        xapi_mock::capture_records(),
        Arc::new(Store::default()),
    );
    h.state_mut().selection = Some(Selection::Health);
    settle(&mut h);
    let started = Instant::now();
    for _ in 0..30 {
        h.step();
    }
    let each = started.elapsed() / 30;
    // Unoptimised and on a busy machine; a stutter would be much more.
    assert!(each < Duration::from_millis(150), "{each:?} a frame");
}
