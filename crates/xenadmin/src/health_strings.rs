//! User-interface strings of the health checks, the load balancing advisor
//! and the inventory export. All of them are this console's own: the
//! original had none of these.
//!
//! What a check says ([`xen_core::health::TEXTS`]) is a data table of its
//! own in the catalogue, [`CHECK_TEXTS`]: the MCP server and the exported
//! files use the same texts in English.

use xen_core::OperationStep;
use xen_core::health::{self, Area, Severity};

use crate::i18n::fill;
use crate::locale::{TableInfo, string_table, translated};

/// The checks' titles, statements and explanations.
pub static CHECK_TEXTS: TableInfo = TableInfo {
    namespace: "health_checks",
    fields: &[],
    pairs: health::TEXTS,
};

/// The active language's text of a [`health::TEXTS`] entry.
pub fn check_text(key: &'static str) -> &'static str {
    translated(&CHECK_TEXTS, key).unwrap_or_else(|| health::text(key))
}

string_table! {
    namespace = "health", struct HealthStrings, fn health_strings;

    // ---- the view ----------------------------------------------------------
    tab_health = "Health",
    page_title = "Health of the Connected Pools",
    page_none = "No servers are connected.",
    /// On the home page. `{errors}`, `{warnings}`: "3 errors", "1 warning".
    home_button = "Health: {errors}, {warnings}",
    /// `{count}`: how many.
    errors = "{count} errors",
    error_one = "1 error",
    warnings = "{count} warnings",
    warning_one = "1 warning",
    information = "{count} notes",
    information_one = "1 note",
    /// Severities, in the report and read out for the icons.
    severity_error = "Error",
    severity_warning = "Warning",
    severity_information = "Information",
    group_area = "By Area",
    group_object = "By Object",
    sort_label = "Sort by:",
    sort_severity = "Severity",
    sort_name = "Name",
    refresh = "Refresh",
    copy_report = "Copy Report",
    save_report = "Save Report...",
    options = "Options...",
    col_pool = "Pool",
    measuring = "Measuring the servers' load...",
    /// `{hosts}`: names.
    not_measured = "The load of {hosts} could not be measured.",
    all_good = "No problems found.",
    all_filtered = "Nothing to show with this filter.",
    show_more = "Show {count} more",
    ignore = "Ignore",
    ignore_hint = "Do not show this for this object again. Ignored findings are listed at the end, where you can restore them.",
    ignored = "Ignored ({count})",
    restore = "Restore",
    area_hosts = "Servers",
    area_storage = "Storage",
    area_network = "Network",
    area_vms = "Virtual Machines",
    area_ha = "High Availability",
    area_pool = "Pool",
    area_alerts = "Alerts",
    /// The pool icon's badge in the tree. `{count}` errors.
    badge_hint = "The health checks found {count} errors. See the Health tab.",
    badge_hint_one = "The health checks found an error. See the Health tab.",

    // ---- fixes -------------------------------------------------------------
    fix_storage = "Open Storage",
    fix_show_disks = "Show the Disks",
    fix_nics = "Open NICs",
    fix_snapshots = "Open Snapshots",
    fix_eject = "Eject",
    fix_move_disk = "Move Virtual Disk...",
    fix_alerts = "Open Alerts",

    // ---- the report --------------------------------------------------------
    report_title = "Health Report",
    /// `{date}`: date and time, UTC.
    report_made = "Made on {date} UTC with {product}.",
    /// `{error}`: the system's message.
    save_failed = "The file could not be saved: {error}",
    filter_markdown = "Markdown Files (*.md)",

    // ---- Options > Health --------------------------------------------------
    options_general = "General",
    options_tab = "Health",
    options_blurb = "The checks of the Health tab, and when they warn.",
    options_balance = "Load Balancing",
    options_reset = "Restore Defaults",
    opt_host_cpu = "Average above",
    opt_host_memory = "Free memory below",
    opt_dom0_memory = "Free memory below",
    opt_host_disabled = "For more than",
    opt_host_clock = "More than",
    opt_host_certificate = "Expires within",
    opt_sr_warning = "Warning above",
    opt_sr_error = "Error above",
    opt_sr_overcommit = "Disks above",
    opt_orphans = "Seen for more than",
    opt_snapshots = "Older than",
    opt_halted = "For more than",
    opt_cpu = "A server is overloaded above this CPU load:",
    opt_memory = "Or above this memory use:",
    opt_margin = "Servers may differ by:",
    opt_moves = "Propose at most:",
    unit_percent = " %",
    unit_size_percent = " % of the size",
    unit_days = " days",
    unit_seconds = " s",
    unit_points = " points",
    unit_moves = " moves",

    // ---- the balancing advisor ---------------------------------------------
    balance_menu = "Balance Load...",
    /// `{pool}`: a name.
    balance_title = "Balance Load - {pool}",
    balance_blurb = "Moves running VMs between the servers of the pool so that none is overloaded. Nothing moves until you press Apply.",
    balance_window = "Load over the last:",
    window_quarter = "15 minutes",
    window_hour = "Hour",
    window_day = "Day",
    balance_refresh = "Measure Again",
    balance_measuring = "Measuring the load of the servers...",
    balance_checking = "Checking the moves with the server...",
    balance_col_server = "Server",
    balance_col_cpu = "CPU",
    balance_col_memory = "Memory",
    balance_now = "Now",
    balance_after = "After",
    /// `{peak}`: the highest value of the window, percent.
    balance_peak = "Highest in this time: {peak}%",
    balance_moves = "Recommended Moves",
    /// Move lines. Names.
    balance_move = "{vm}: {from} to {to}",
    /// Percentages of the two servers, before and after.
    balance_effect = "CPU: {from} {from_cpu}% to {from_cpu_after}%, {to} {to_cpu}% to {to_cpu_after}%. Memory: {from} {from_memory}% to {from_memory_after}%, {to} {to_memory}% to {to_memory_after}%.",
    balance_why_cpu = "The CPUs of {from} are overloaded.",
    balance_why_memory = "The memory of {from} is nearly full.",
    balance_why_spread = "{from} is much busier than {to}.",
    balance_balanced = "The pool is balanced. No VM needs to move.",
    balance_solved = "These moves balance the pool.",
    balance_improved = "These moves help, but do not balance the pool completely.",
    balance_stuck = "The pool is not balanced, but no VM can move to improve it.",
    balance_one_host = "The pool needs at least two servers that are running and not in maintenance mode.",
    balance_no_figures = "The servers gave no performance data.",
    /// `{hosts}`: names.
    balance_unknown = "Not considered, as their load is not known: {hosts}.",
    /// VMs that stay where they are. `{count}` VMs; `{reasons}`: the texts
    /// below.
    balance_excluded = "{count} running VMs stay where they are: {reasons}.",
    balance_excluded_tagged = "{count} tagged 'no-balance'",
    balance_excluded_pinned = "{count} with local disks or devices",
    balance_excluded_not_offered = "{count} the server cannot migrate now",
    balance_excluded_no_figures = "{count} without performance data",
    balance_failed = "The moves could not be checked: {error}",
    balance_apply = "Apply",
    balance_confirm_title = "Balance Load",
    /// `{moves}`: one line per move.
    balance_confirm = "These VMs will be migrated while they run, one at a time:\n\n{moves}\n\nIf a move fails, the ones after it are not started.",
    balance_confirm_yes = "Migrate",
    /// The operation's title and step.
    op_balance = "Balancing the load of '{pool}' ({count} moves)",
    op_balance_one = "Balancing the load of '{pool}'",
    step_balance = "Migrating '{vm}' to '{host}' ({index} of {count})...",

    // ---- the inventory export ----------------------------------------------
    export_menu = "Export Inventory...",
    export_title = "Export Inventory",
    export_blurb = "Writes what the pools contain as CSV files: servers, VMs, disks, networks, snapshots, storage and the findings of the health checks. No password or key is included.",
    export_pools = "Pools and servers:",
    export_as = "Write:",
    export_folder = "A folder of CSV files",
    export_zip = "One ZIP file",
    export_to = "To:",
    export_browse_hint = "Choose where to write",
    export_button = "Export",
    export_exists = "The files of an earlier export there will be replaced.",
    export_running = "Writing the files...",
    /// `{files}`: how many; `{path}`: where.
    export_done = "{files} files were written to {path}.",
    export_done_zip = "The inventory was written to {path}.",
    export_failed = "The inventory could not be exported: {error}",
    filter_zip = "ZIP Files (*.zip)",
    filter_csv = "CSV Files (*.csv)",
    search_export = "Export to CSV...",
    /// Columns of that file: the groups an object is listed in, and its UUID.
    col_group = "Group",
    col_uuid = "UUID",
}

/// "3 errors", "1 warning".
pub fn count_text(severity: Severity, count: usize) -> String {
    let s = health_strings();
    let (one, many) = match severity {
        Severity::Error => (s.error_one, s.errors),
        Severity::Warning => (s.warning_one, s.warnings),
        Severity::Information => (s.information_one, s.information),
    };
    if count == 1 {
        one.to_owned()
    } else {
        fill(many, &[("count", &count.to_string())])
    }
}

pub fn severity_name(severity: Severity) -> &'static str {
    let s = health_strings();
    match severity {
        Severity::Error => s.severity_error,
        Severity::Warning => s.severity_warning,
        Severity::Information => s.severity_information,
    }
}

pub fn area_name(area: Area) -> &'static str {
    let s = health_strings();
    match area {
        Area::Hosts => s.area_hosts,
        Area::Storage => s.area_storage,
        Area::Network => s.area_network,
        Area::Vms => s.area_vms,
        Area::Ha => s.area_ha,
        Area::Pool => s.area_pool,
        Area::Alerts => s.area_alerts,
    }
}

/// The title of a balancing operation.
pub fn balance_title(pool: &str, count: usize) -> String {
    let s = health_strings();
    let template = if count == 1 {
        s.op_balance_one
    } else {
        s.op_balance
    };
    fill(template, &[("pool", pool), ("count", &count.to_string())])
}

/// The step of a balancing operation.
pub fn balance_step(step: &OperationStep) -> Option<String> {
    match step {
        OperationStep::BalancingMove {
            vm,
            host,
            index,
            count,
        } => Some(fill(
            health_strings().step_balance,
            &[
                ("vm", vm),
                ("host", host),
                ("index", &index.to_string()),
                ("count", &count.to_string()),
            ],
        )),
        _ => None,
    }
}
