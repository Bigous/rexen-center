//! User-interface strings of the server updates: the Updates view of the
//! notifications area, the General tab's Updates row, the Install Updates
//! wizard, the operation titles and steps, and the errors
//! [`xen_core::host_updates_run`] reports itself.
//!
//! All of them are this console's own: the original never handled
//! XCP-ng's updates.

use xen_core::host_updates::errors;
use xen_core::{UpdateStep, UpdatesKind};

use crate::i18n::fill;
use crate::locale::string_table;

string_table! {
    namespace = "host_updates", struct HostUpdatesStrings, fn host_updates_strings;

    // ---- menus and the notifications area ----------------------------------
    menu_install = "Install Updates...",
    view_title = "Updates",
    /// `{count}`: pools and servers with something to do.
    view_title_count = "Updates ({count})",
    check_now = "Check Now",
    checking = "Checking...",
    no_servers = "No servers are connected.",
    install_button = "Install Updates...",
    resume_button = "Resume...",
    discard_button = "Discard",
    col_server = "Server",
    col_status = "Status",
    col_package = "Package",
    col_version = "New version",
    col_result = "Result",

    // ---- status texts ------------------------------------------------------
    row_updates = "Updates",
    status_unknown = "Not checked",
    status_denied = "Your role may not check for updates",
    status_failed = "The check failed: {error}",
    status_up_to_date = "Up to date",
    status_one = "1 update available",
    status_many = "{count} updates available",
    status_restart = "restart required",
    /// A pool's summary. `{outdated}` of `{hosts}` servers, `{packages}`
    /// distinct packages.
    pool_outdated = "{outdated} of {hosts} servers have updates ({packages} packages)",
    pool_restart = "{count} must restart",
    pool_failed = "{count} could not be checked",
    pool_mixed = "The servers of this pool are not at the same update level.",
    /// `{when}`: a relative time ("5 minutes").
    checked_ago = "checked {when} ago",
    under_minute = "less than a minute",
    plan_interrupted = "A rolling update of '{pool}' was interrupted ({done} of {total} servers done).",
    plan_newer = "A rolling update of '{pool}' was started by a newer version of this application; it can be discarded but not resumed here.",
    plan_unreadable = "The record of a rolling update of '{pool}' cannot be read; it can only be discarded.",

    // ---- the wizard --------------------------------------------------------
    wizard_title = "Install Updates",
    page_select = "Select Servers",
    page_rbac = "Permissions",
    page_mode = "Update Mode",
    page_prechecks = "Prechecks",
    page_install = "Install",
    page_summary = "Summary",
    select_title = "Choose the pool or server to update",
    select_blurb = "A pool is updated as a whole. Updates come from the repositories each server is configured with.",
    select_none = "There is no connected server.",
    select_resume_note = "Next resumes it after checking the pool again.",
    rbac_blocked = "Your current role ({role}) may not install updates. Log in with a pool administrator account.",
    rbac_ok = "Your role allows installing updates. Click Next to continue.",
    mode_title = "Choose how to install the updates",
    mode_rolling = "Rolling pool update",
    mode_rolling_hint = "Every server gets its updates, then each is emptied by migrating its VMs, restarted and enabled again, one at a time, the coordinator first. The VMs keep running.",
    mode_standalone = "Install and restart this server",
    mode_standalone_hint = "A standalone server cannot move its VMs elsewhere: the next page asks what to do with the running ones.",
    mode_install_only = "Install only, restart later",
    mode_install_only_hint = "The updates are installed on every server and nothing restarts. The servers then show that a restart is required.",
    mode_move_back = "Move the VMs back to their original servers afterwards",
    mode_timeout = "Wait for a restarted server (minutes):",
    prechecks_title = "Checking that the update can run",
    prechecks_running = "Asking the servers...",
    prechecks_ok = "Nothing stands in the way.",
    prechecks_blocked = "Resolve the problems marked below to continue.",
    check_again = "Check Again",
    resolve_all = "For every VM listed:",
    choose = "Choose...",
    halt_shut_down = "Shut down, start afterwards",
    halt_suspend = "Suspend, resume afterwards",
    /// `{host}`, `{count}` packages.
    will_install = "{host}: {count} packages to install",
    will_install_one = "{host}: 1 package to install",
    will_restart_only = "{host}: no update to install, restart required",
    will_skip = "{host}: up to date",
    find_nothing = "No server has updates to install or needs a restart.",
    find_not_live = "Server '{host}' cannot be reached.",
    find_disabled = "Server '{host}' is disabled (maintenance mode). It is updated and restarted too, and left disabled.",
    find_check_failed = "Server '{host}' could not be checked for updates: {error}",
    find_evacuation_unknown = "Server '{host}' could not say which VMs can be migrated: {error}",
    find_blocker = "VM '{vm}' cannot be migrated off '{host}': {reason}",
    find_ha = "High availability is on. It must be turned off while the servers restart.",
    find_ha_accept = "Turn HA off for the update and on again afterwards",
    find_tasks = "Other tasks are running on this pool: {names}",
    find_plan = "A rolling update of this pool was already started. Resume or discard it first.",
    install_title = "Installing the updates",
    install_starting = "Starting...",
    install_cancel = "Cancel",
    install_cancel_hint = "Stops after the current step. A server is never left half-updated or in the middle of a restart.",
    install_cancelling = "Stopping after the current step...",
    install_close_note = "You can close this window: the update goes on and is shown under Events.",
    summary_title = "Summary",
    summary_ok = "The updates were installed.",
    summary_cancelled = "The update was stopped. It can be resumed from the Updates view.",
    summary_failed = "The update stopped: {error}",
    summary_resume_note = "What was done is recorded on the pool: once the problem is fixed, resume it from the Updates view.",
    host_pending = "Waiting",
    host_installed_n = "{count} packages installed",
    host_installed_one = "1 package installed",
    /// `{installed}`: one of the two texts above.
    host_done_installed = "Done ({installed})",
    host_nothing = "Nothing to install",
    host_restarting = "Restarting",
    host_done = "Done",
    button_install = "Install",
    button_close = "Close",
    discard_title = "Discard Rolling Update",
    discard_text = "Forget the interrupted rolling update of '{pool}'?\n\nServers it disabled are enabled again and VMs it shut down or suspended are started or resumed. Updates already installed stay installed.",
    discard_restore_ha = "Turn high availability on again",

    // ---- options -----------------------------------------------------------
    options_check = "Check servers for updates",
    options_check_hint = "After connecting and then once a day, ask each server which updates it has pending. The servers contact their update repositories.",

    // ---- operation titles and steps ----------------------------------------
    op_install = "Installing updates on '{pool}'",
    op_rolling = "Rolling update of '{pool}'",
    op_resume = "Resuming the rolling update of '{pool}'",
    op_discard = "Discarding the rolling update of '{pool}'",
    step_disabling_ha = "Turning off high availability",
    step_checking = "Checking '{host}' for updates",
    step_installing = "Installing updates on '{host}' ({index} of {count})",
    step_shutting_down = "Shutting down '{vm}'",
    step_suspending = "Suspending '{vm}'",
    step_evacuating = "Migrating VMs off '{host}'",
    step_restarting = "Restarting '{host}'",
    step_waiting = "Waiting for '{host}' to come back",
    step_enabling = "Enabling '{host}'",
    step_starting = "Starting '{vm}'",
    step_resuming = "Resuming '{vm}'",
    step_moving_back = "Moving '{vm}' back to '{host}'",
    step_enabling_ha = "Turning high availability on again",

    // ---- errors ------------------------------------------------------------
    err_bad_answer = "The server's answer about its updates could not be read: {why}",
    err_restart_timeout = "Server '{host}' did not come back in time. Once it is up again, resume the rolling update.",
    err_still_pending = "Server '{host}' restarted but still reports that a restart is required.",
    err_connection_lost = "The connection to the pool did not come back in time.",
    err_no_plan = "There is no rolling update recorded on this pool.",
    err_plan_unreadable = "The recorded rolling update cannot be read by this version ({why}).",
    err_not_moved_back = "The updates were installed, but these VMs could not be moved back to their servers: {vms}",
    err_ha_not_restored = "High availability could not be turned on again: {why}",
    err_missing_plugin = "This server has no update plugin (updater.py). Only XCP-ng servers can be updated from here.",
    err_busy = "The server's update plugin is busy with another operation. Try again in a moment.",
    /// A failed `yum`: the plugin's message, then what `yum` printed.
    err_command = "The update command failed on the server.\n{message}\n{details}",
}

/// The history title of an update operation.
pub fn updates_title(kind: &UpdatesKind) -> String {
    let s = host_updates_strings();
    match kind {
        UpdatesKind::Install { pool } => fill(s.op_install, &[("pool", pool)]),
        UpdatesKind::Rolling {
            pool,
            resume: false,
        } => fill(s.op_rolling, &[("pool", pool)]),
        UpdatesKind::Rolling { pool, resume: true } => fill(s.op_resume, &[("pool", pool)]),
        UpdatesKind::Discard { pool } => fill(s.op_discard, &[("pool", pool)]),
    }
}

/// What an update operation is doing.
pub fn updates_step(step: &UpdateStep) -> String {
    let s = host_updates_strings();
    match step {
        UpdateStep::DisablingHa => s.step_disabling_ha.to_owned(),
        UpdateStep::Checking { host } => fill(s.step_checking, &[("host", host)]),
        UpdateStep::Installing { host, index, count } => fill(
            s.step_installing,
            &[
                ("host", host),
                ("index", &index.to_string()),
                ("count", &count.to_string()),
            ],
        ),
        UpdateStep::HaltingVm { vm, suspend: false } => fill(s.step_shutting_down, &[("vm", vm)]),
        UpdateStep::HaltingVm { vm, suspend: true } => fill(s.step_suspending, &[("vm", vm)]),
        UpdateStep::Evacuating { host } => fill(s.step_evacuating, &[("host", host)]),
        UpdateStep::Restarting { host } => fill(s.step_restarting, &[("host", host)]),
        UpdateStep::WaitingFor { host } => fill(s.step_waiting, &[("host", host)]),
        UpdateStep::Enabling { host } => fill(s.step_enabling, &[("host", host)]),
        UpdateStep::RestoringVm { vm, resume: false } => fill(s.step_starting, &[("vm", vm)]),
        UpdateStep::RestoringVm { vm, resume: true } => fill(s.step_resuming, &[("vm", vm)]),
        UpdateStep::MovingBack { vm, host } => {
            fill(s.step_moving_back, &[("vm", vm), ("host", host)])
        }
        UpdateStep::EnablingHa => s.step_enabling_ha.to_owned(),
    }
}

/// The wording of the errors of an update, if `code` is one: those
/// [`xen_core::host_updates_run`] reports itself, and the plugin's own
/// (a missing plugin, a busy one, a failed `yum`).
pub fn updates_error(code: &str, params: &[String]) -> Option<String> {
    let s = host_updates_strings();
    let p = |i: usize| params.get(i).map(String::as_str).unwrap_or_default();
    let error = xapi::Error::Api {
        code: code.to_owned(),
        params: params.to_vec(),
    };
    if xen_core::host_updates::is_busy(&error) {
        return Some(s.err_busy.to_owned());
    }
    Some(match code {
        errors::BAD_ANSWER => fill(s.err_bad_answer, &[("why", p(0))]),
        errors::RESTART_TIMEOUT => fill(s.err_restart_timeout, &[("host", p(0))]),
        errors::STILL_PENDING => fill(s.err_still_pending, &[("host", p(0))]),
        errors::CONNECTION_LOST => s.err_connection_lost.to_owned(),
        errors::NO_PLAN => s.err_no_plan.to_owned(),
        errors::PLAN_UNREADABLE => fill(s.err_plan_unreadable, &[("why", p(0))]),
        errors::NOT_MOVED_BACK => fill(s.err_not_moved_back, &[("vms", p(0))]),
        errors::HA_NOT_RESTORED => fill(s.err_ha_not_restored, &[("why", p(0))]),
        "XENAPI_MISSING_PLUGIN" if p(0) == xen_core::host_updates::PLUGIN => {
            s.err_missing_plugin.to_owned()
        }
        _ if code.parse::<i64>().is_ok() && p(0).starts_with("Command ") => {
            fill(s.err_command, &[("message", p(0)), ("details", p(1))])
        }
        _ => return None,
    })
}
