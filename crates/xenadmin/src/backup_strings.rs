//! User-interface strings of the backups: the Backups dialog, the New
//! Backup Job wizard, Restore from Backup, the titles, steps and errors of
//! the operations. All of them are this console's own: the original has no
//! backups.

use xen_core::backup::{JobError, Note, PointError};
use xen_core::{BackupKind, BackupStep, OperationStep};

use crate::i18n::fill;
use crate::locale::string_table;

string_table! {
    namespace = "backup", struct BackupStrings, fn backup_strings;

    // ---- menus -------------------------------------------------------------
    menu_backups = "Backups...",
    menu_restore = "Restore from Backup...",

    // ---- the Backups dialog ------------------------------------------------
    title = "Backups",
    blurb = "Backup jobs export VMs to a folder of this computer or a share it has mounted. Jobs run here with Run Now, and on their schedule once this computer's scheduler starts them.",
    no_folder = "There is no configuration folder, so backup jobs cannot be saved.",
    no_jobs = "There are no backup jobs yet.",
    bad_file = "The backup jobs could not be read: {error}",
    button_new = "New...",
    button_properties = "Properties",
    button_enable = "Enable",
    button_disable = "Disable",
    button_run = "Run Now",
    button_delete = "Delete",
    button_restore = "Restore...",
    button_schedule = "Schedule on This Computer...",
    button_close = "Close",
    col_name = "Name",
    col_status = "Status",
    col_server = "Server",
    col_vms = "VMs",
    col_next = "Next Run",
    col_last = "Last Result",
    col_size = "Size",
    enabled = "Enabled",
    disabled = "Disabled",
    running = "Running",
    unknown = "Unknown",
    due_now = "Due now",
    never_run = "Not yet run",
    succeeded = "Succeeded",
    failed = "Failed",
    cancelled = "Cancelled",
    connect_first = "Connect to {server} to run this job.",
    history = "Run history of '{name}':",
    history_empty = "This job has not run yet.",
    col_started = "Started",
    col_duration = "Duration",
    col_result = "Result",
    col_vm = "VM",
    col_kind = "Kind",
    col_details = "Details",
    kind_full = "Full",
    kind_delta = "Incremental",
    vms_of = "{done} of {count} VMs",
    test_passed = "Restore test passed",
    test_passed_agent = "Restore test passed; the guest agent answered",
    test_failed = "Restore test failed: {error}",
    duration_h = "{h} h {m} min",
    duration_m = "{m} min {s} s",
    duration_s = "{s} s",

    // ---- notes -------------------------------------------------------------
    note_base_missing = "A full backup was made: the snapshot kept for the next increment is gone from the pool.",
    note_previous_missing = "A full backup was made: the previous restore point is missing or incomplete.",
    note_base_mismatch = "A full backup was made: the snapshot kept on the pool does not match the previous restore point.",
    note_no_deltas = "A full backup was made: the server cannot export only the changes on this storage.",
    note_vtpm = "The contents of the virtual TPM are not in the backup.",
    note_retention = "Old restore points could not be removed.",
    note_snapshot = "The snapshot could not be removed from the pool.",

    // ---- deleting ----------------------------------------------------------
    delete_title = "Delete Backup Job",
    delete_text = "Delete the backup job '{name}'?",
    delete_files = "Also delete the restore points it made in {folder}",
    delete_snapshots = "Also delete the {count} snapshot(s) it keeps in the pool",
    delete_snapshots_left = "Snapshots the job keeps in its pool stay there: connect to {server} to delete them too.",
    delete_failed = "The restore points of '{name}' could not all be deleted: {error}",
    save_failed = "The backup jobs could not be saved: {error}",
    yes = "Yes",
    no = "No",
    ok = "OK",
    cancel = "Cancel",

    // ---- the job -----------------------------------------------------------
    wizard_title = "New Backup Job",
    properties_title = "'{name}' Backup Job Properties",
    page_name = "Name",
    page_general = "General",
    page_server = "Server",
    page_vms = "Virtual Machines",
    page_mode = "Mode",
    page_destination = "Destination",
    page_schedule = "Schedule",
    page_retention = "Retention",
    page_test = "Restore Test",
    page_finish = "Finish",
    name_blurb = "The job's name. It cannot be changed later: the restore points are filed under it.",
    name_label = "Name:",
    server_label = "Server:",
    job_enabled = "Run this job on its schedule",
    server_blurb = "The pool or server whose VMs the job backs up. Connect to a server first if it is not here.",
    server_not_saved = "This server is not in the saved list, so the job can only run from this window.",
    server_none = "No server is connected.",
    server_denied = "The user {user} may not back up VMs here. It needs one of the roles: {roles}",
    vms_blurb = "Tick the VMs to back up, the tags whose VMs to back up, or both. A VM tagged later is included from then on.",
    vms_search = "Search",
    vms_tags = "Every VM tagged:",
    vms_no_tags = "No VM of this pool has a tag.",
    vms_count = "VMs backed up: {count}",
    vms_disconnected = "Connect to {server} to choose VMs from a list.",
    vms_missing = "'{name}' is not a VM of this pool.",
    vms_ambiguous = "{count} VMs are named '{name}'.",
    remove = "Remove",
    mode_blurb = "The VMs keep running: a snapshot of their disks is backed up. The contents of a running VM's memory are not.",
    mode_incremental = "Incremental",
    mode_incremental_blurb = "A full backup, then only what changed since the last one. The snapshot of the last backup stays on the pool as the base of the next. On thick-provisioned storage (LVM) that snapshot takes as much space as the disks.",
    mode_full = "Full",
    mode_full_blurb = "The whole VM each time, as an XVA file that any XCP-ng host can import. Nothing is kept on the pool.",
    full_every = "Start again with a full backup after this many increments:",
    compress = "Compress the files (gzip, on this computer)",
    concurrency = "VMs backed up at the same time:",
    destination_blurb = "A folder of this computer. For a network share (NFS or SMB), mount it with the system and choose its folder.",
    destination_label = "Folder:",
    destination_missing = "This folder does not exist.",
    destination_absolute = "Type the folder's whole path.",
    destination_readonly = "This folder cannot be written to.",
    destination_free = "{free} free. The disks of the chosen VMs use {used}.",
    destination_little = "That may not be enough for one full backup.",
    schedule_blurb = "When the job is due, in this computer's time.",
    schedule_window = "This window does not start jobs by itself. Use Schedule on This Computer in the Backups dialog to have the system start them.",
    every_hour = "Hourly",
    every_day = "Daily",
    every_week = "Weekly",
    at_minute = "At this many minutes past the hour:",
    at_time = "At:",
    next_run = "Next run: {time}",
    retention_blurb = "Older restore points are deleted after a backup of the VM succeeds. A full backup is deleted together with the increments that build on it, once none of them is among those kept.",
    keep = "Restore points kept per VM:",
    test_blurb = "A backup is only as good as its restore. With this, each new restore point is restored to the storage below without any network interface, started, and destroyed once it runs and its guest agent answers.",
    test_on = "Test every new restore point",
    test_sr = "Storage:",
    test_missing = "This storage repository is not in the pool.",
    finish_blurb = "The job is ready to be saved.",
    summary_name = "Name:",
    summary_server = "Server:",
    summary_vms = "VMs:",
    summary_mode = "Mode:",
    summary_destination = "Destination:",
    summary_schedule = "Schedule:",
    summary_keep = "Restore points kept:",
    summary_test = "Restore test:",
    hourly_at = "Hourly, {minute} minutes past the hour",
    daily_at = "Daily at {time}",
    weekly_at = "Weekly at {time} on {days}",
    run_now = "Run the job now",
    finish = "Finish",
    err_name = "Type a name.",
    err_name_taken = "There is another job with this name.",
    err_no_vms = "Choose a VM or a tag.",
    err_days = "Choose a day.",
    err_other = "The job cannot be saved: {error}",

    // ---- scheduling --------------------------------------------------------
    schedule_title = "Schedule on This Computer",
    schedule_help = "Add this to the system's scheduler. It starts {command} every 15 minutes, which runs the jobs that are due and ends. It uses the saved servers and passwords, so the entry must run as you. Nothing is installed by this dialog.",
    copy = "Copy",
    scheduler_systemd = "systemd",
    scheduler_cron = "cron",
    scheduler_launchd = "launchd",
    scheduler_schtasks = "Task Scheduler",

    // ---- Restore from Backup -----------------------------------------------
    restore_title = "Restore from Backup",
    page_source = "Backup",
    page_home = "Home Server",
    page_rbac = "Permissions",
    page_storage = "Storage",
    page_network = "Networking",
    source_blurb = "The folder a backup job writes to.",
    source_label = "Folder:",
    source_look = "Look",
    source_looking = "Looking for restore points...",
    source_none = "There are no restore points in this folder.",
    source_vms = "VM:",
    source_points = "Restore points:",
    col_date = "Date",
    col_job = "Job",
    col_state = "State",
    point_complete = "Complete",
    point_unreadable = "Its manifest cannot be read",
    point_format = "Made by another version (format {format})",
    point_chain = "Incomplete: {point} is missing",
    point_file = "Incomplete: {file} is missing or cut short",
    point_damaged = "Damaged: {file}",
    verify_button = "Verify Backup",
    test_button = "Test Restore...",
    result_ok = "{what}: succeeded",
    result_failed = "{what}: {error}",
    result_cancelled = "{what}: cancelled",
    home_blurb = "Choose the server that starts the restored VM, or the pool to let it choose.",
    rbac_ok = "Your role may restore VMs.",
    rbac_denied = "Your role ({role}) may not restore VMs to this pool.",
    storage_blurb = "Where the restored disks go.",
    col_disk = "Disk",
    col_disk_size = "Size",
    col_sr = "Storage",
    all_disks = "All disks",
    sr_free = "{name} ({free} free)",
    sr_none = "No storage repository can hold the disks.",
    sr_little = "{name} has {free} free; the disks may grow to {size}.",
    network_blurb = "The networks the restored VM is connected to.",
    network_none = "The VM had no network interface.",
    col_interface = "Interface",
    col_mac = "Original MAC Address",
    col_network = "Network",
    interface = "interface {device}",
    not_connected = "(no interface)",
    keep_macs = "Keep the original MAC addresses",
    keep_macs_warning = "If the original VM still runs on the same network, the two will disturb each other.",
    restore_finish_blurb = "The VM is made anew beside any VM of the same name; nothing that exists is changed.",
    summary_vm = "VM:",
    summary_point = "Restore point:",
    summary_home = "Home server:",
    summary_storage = "Storage:",
    summary_network = "Network:",
    verify_first = "Verify the files first",
    start_vm = "Start the new VM automatically",
    restore_button = "Restore",

    // ---- Test Restore ------------------------------------------------------
    test_title = "Test Restore",
    test_dialog_blurb = "Restores '{vm}' without any network interface, starts it, and destroys it once it runs and its guest agent answers.",
    test_pool = "Pool:",
    test_start = "Test",

    // ---- the Snapshots tab -------------------------------------------------
    snapshot_owned = "Kept by the backup job '{job}' as the base of its next increment.",
    snapshot_delete = "The backup job '{job}' keeps this snapshot as the base of its next increment. Without it, the next run makes a full backup.",

    // ---- operations --------------------------------------------------------
    op_run = "Backing up the VMs of job '{job}' on '{pool}'",
    op_restore = "Restoring VM '{vm}' to '{pool}'",
    op_test = "Testing the backup {point} of VM '{vm}'",
    op_verify = "Verifying the backup {point} of VM '{vm}'",
    step_vms = "{done} of {count} VMs done",
    step_vm = "{vm} ({percent}%)",
    step_checking = "Checking {file}...",
    step_testing = "Starting the restored '{vm}'...",
    step_agent = "Waiting for the guest agent of the restored '{vm}'...",

    // ---- errors ------------------------------------------------------------
    err_running = "The backup job '{0}' is already running.",
    err_not_started = "The backup could not start: {0}",
    err_job = "The backup job cannot run: {0}",
    err_destination = "The destination folder does not exist: {0}",
    err_match = "The job's VMs and tags match no VM.",
    err_vm_missing = "No VM is named '{0}'.",
    err_vm_ambiguous = "{1} VMs are named '{0}'. Choose the VM in the job's Properties.",
    err_vms_failed = "{0} of {1} VMs could not be backed up. {2}: {3}",
    err_tests_failed = "The restore test failed for {0} of {1} VMs. {2}: {3}",
    err_file = "A file could not be read or written: {0}",
    err_transfer = "The transfer of {0} failed: {1}",
    err_incomplete = "The transfer of {0} ended early.",
    err_manifest = "The restore point's manifest cannot be read: {0}",
    err_format = "The restore point was made by another version of this program (format {0}) and cannot be read by this one.",
    err_chain = "The restore point builds on {0}, which is missing.",
    err_missing_file = "A file of the backup is missing or incomplete: {0}",
    err_damaged = "A file of the backup is damaged: {0}",
    err_no_sr = "No storage repository was chosen for the disk '{0}'.",
    err_test_sr = "The storage repository of the restore test is not in the pool.",
    err_test_agent = "The restored VM started, but its guest agent did not answer in time.",
}

/// The title of a backup operation.
pub fn backup_title(kind: &BackupKind) -> String {
    let s = backup_strings();
    match kind {
        BackupKind::Run { job, pool } => fill(s.op_run, &[("job", job), ("pool", pool)]),
        BackupKind::Restore { vm, pool } => fill(s.op_restore, &[("vm", vm), ("pool", pool)]),
        BackupKind::Test { vm, point } => fill(s.op_test, &[("vm", vm), ("point", point)]),
        BackupKind::Verify { vm, point } => fill(s.op_verify, &[("vm", vm), ("point", point)]),
    }
}

/// The step of a running backup operation, when it is one.
pub fn backup_step(step: &OperationStep) -> Option<String> {
    let s = backup_strings();
    let OperationStep::Backup(step) = step else {
        return None;
    };
    Some(match step {
        BackupStep::Vms {
            current,
            done,
            count,
        } => {
            let mut text = fill(
                s.step_vms,
                &[("done", &done.to_string()), ("count", &count.to_string())],
            );
            for (i, (vm, percent)) in current.iter().enumerate() {
                text.push_str(if i == 0 { ": " } else { ", " });
                text.push_str(&fill(
                    s.step_vm,
                    &[("vm", vm), ("percent", &percent.to_string())],
                ));
            }
            text
        }
        BackupStep::Checking { file } => fill(s.step_checking, &[("file", file)]),
        BackupStep::Testing {
            vm,
            waiting_for_agent: false,
        } => fill(s.step_testing, &[("vm", vm)]),
        BackupStep::Testing { vm, .. } => fill(s.step_agent, &[("vm", vm)]),
    })
}

/// The words of a backup error, when it is one.
pub fn backup_error(code: &str, params: &[String]) -> Option<String> {
    use xen_core::backup_run::errors;
    let s = backup_strings();
    let text = match code {
        errors::RUNNING => s.err_running,
        errors::NOT_STARTED => s.err_not_started,
        errors::JOB => s.err_job,
        errors::DESTINATION => s.err_destination,
        errors::NO_VMS => s.err_match,
        errors::VM_MISSING => s.err_vm_missing,
        errors::VM_AMBIGUOUS => s.err_vm_ambiguous,
        errors::VMS_FAILED => s.err_vms_failed,
        errors::TESTS_FAILED => s.err_tests_failed,
        errors::FILE => s.err_file,
        errors::TRANSFER => s.err_transfer,
        errors::INCOMPLETE => s.err_incomplete,
        errors::MANIFEST => s.err_manifest,
        errors::FORMAT => s.err_format,
        errors::CHAIN => s.err_chain,
        errors::MISSING_FILE => s.err_missing_file,
        errors::DAMAGED => s.err_damaged,
        errors::NO_SR => s.err_no_sr,
        errors::TEST_SR => s.err_test_sr,
        errors::TEST_AGENT => s.err_test_agent,
        _ => return None,
    };
    let args: Vec<(String, &str)> = params
        .iter()
        .enumerate()
        .map(|(i, p)| (i.to_string(), p.as_str()))
        .collect();
    let args: Vec<(&str, &str)> = args.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    Some(fill(text, &args))
}

pub fn note_text(note: Note) -> &'static str {
    let s = backup_strings();
    match note {
        Note::BaseMissing => s.note_base_missing,
        Note::PreviousMissing => s.note_previous_missing,
        Note::BaseMismatch => s.note_base_mismatch,
        Note::NoDeltas => s.note_no_deltas,
        Note::VtpmEmpty => s.note_vtpm,
        Note::RetentionFailed => s.note_retention,
        Note::SnapshotLeft => s.note_snapshot,
    }
}

/// Why a point cannot be restored, for the list.
pub fn point_state(e: &PointError) -> String {
    let s = backup_strings();
    match e {
        PointError::Unreadable(_) => s.point_unreadable.to_owned(),
        PointError::Format(n) => fill(s.point_format, &[("format", &n.to_string())]),
        PointError::MissingParent(p) => fill(s.point_chain, &[("point", p)]),
        PointError::MissingFile(f) => fill(s.point_file, &[("file", f)]),
        PointError::Damaged(f) => fill(s.point_damaged, &[("file", f)]),
    }
}

/// What is wrong with a job, for the form.
pub fn job_error(e: JobError) -> String {
    let s = backup_strings();
    match e {
        JobError::NoName => s.err_name.to_owned(),
        JobError::DuplicateName => s.err_name_taken.to_owned(),
        JobError::NoVms => s.err_no_vms.to_owned(),
        JobError::Destination => s.destination_absolute.to_owned(),
        JobError::NoDays => s.err_days.to_owned(),
        other => fill(s.err_other, &[("error", &other.to_string())]),
    }
}
