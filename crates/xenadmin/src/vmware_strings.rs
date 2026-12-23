//! User-interface strings of Import from VMware: the wizard, the title,
//! steps and errors of its operation. All of them are this console's own:
//! the original imports nothing from a running vSphere.

use xen_core::vmware_run::{VmStep, errors};
use xen_core::{OperationKind, OperationStep};

use crate::i18n::fill;
use crate::locale::string_table;

string_table! {
    namespace = "vmware", struct VmwareStrings, fn vmware_strings;

    // ---- the wizard --------------------------------------------------------
    menu = "Import from VMware...",
    title = "Import from VMware",
    page_source = "Source",
    page_vms = "Virtual Machines",
    page_destination = "Destination",
    page_rbac = "Permissions",
    page_storage = "Storage",
    page_network = "Networking",
    page_options = "Options",
    page_summary = "Summary",
    page_progress = "Import",
    // Source
    source_title = "Connect to an ESXi host or a vCenter",
    source_blurb = "Powered-off VMs without snapshots are copied straight into a pool. Nothing is changed on the VMware side.",
    source_address = "Address:",
    source_address_hint = "ESXi host or vCenter, name or IP address",
    source_user = "User name:",
    source_password = "Password:",
    source_password_note = "The password is used to log in now and is not saved.",
    before_title = "Best done before, while the VMs still run on VMware",
    before_tools = "Uninstall VMware Tools, and take mounted ISO files out of the VMs.",
    before_linux = "On Linux systems that use dracut (Red Hat, Rocky, AlmaLinux, Oracle), add the Xen drivers: dracut --add-drivers \"xen-blkfront xen-netfront\" --force. Without them the copy may not find its disk.",
    source_connected = "Connected to {product}.",
    source_connecting = "Connecting to {address}...",
    source_listing = "Reading the list of virtual machines...",
    cert_unknown = "{server} presented a certificate that is not trusted yet. VMware hosts use self-signed certificates by default. The password has not been sent.",
    cert_advice = "Compare it with the thumbprint of the host's certificate before trusting it.",
    // Virtual Machines
    vms_title = "Choose the virtual machines to import",
    vms_none = "No virtual machine is visible to this user.",
    vms_no_match = "No virtual machine matches the search.",
    vms_search = "Search",
    vms_select_all = "Select All",
    vms_select_none = "Clear",
    vms_refresh = "Refresh",
    vms_selected = "{count} selected, {size} of disks",
    vm_details = "{state}  ·  {guest}  ·  {cpus}  ·  {memory}  ·  {disks}, {size}  ·  {firmware}  ·  {snapshots}",
    vm_unknown_guest = "Unknown guest",
    vm_snapshots = "has snapshots",
    vm_no_snapshots = "no snapshots",
    cpus_one = "1 CPU",
    cpus_many = "{count} CPUs",
    disks_one = "1 disk",
    disks_many = "{count} disks",
    vm_more_reasons = "{reason} (and {count} more)",
    other_vms = "Other virtual machines",
    state_off = "Powered off",
    state_on = "Powered on",
    state_suspended = "Suspended",
    state_unknown = "Unknown state",
    firmware_bios = "BIOS",
    firmware_uefi = "UEFI",
    firmware_secure = "UEFI Secure Boot",
    // Destination, permissions, storage, networking
    destination_title = "Choose where the VMs go",
    destination_blurb = "Choose the home server of the new VMs, or the pool to let it choose.",
    rbac_ok = "Your role may import VMs.",
    rbac_denied = "Your role ({role}) may not import VMs to this pool.",
    storage_title = "Choose the storage",
    storage_blurb = "Where the disks of the new VMs go.",
    network_title = "Choose the networks",
    network_blurb = "The network each port group of the VMs becomes.",
    network_none = "The VMs have no network interface.",
    col_port_group = "VMware Port Group",
    col_network = "Network",
    port_group_unknown = "(not connected)",
    not_imported = "(leave these interfaces out)",
    keep_macs = "Keep the MAC addresses",
    keep_macs_warning = "Do not run a VM on VMware and its copy at the same time: they have the same addresses.",
    // Options
    options_title = "Choose how the VMs are made",
    options_blurb = "The boot mode is the one the VM has now: a guest starts only in the mode it was installed with.",
    col_vm = "VM",
    col_boot = "Boot Mode",
    col_template = "Platform Settings of Template",
    template_none = "(none)",
    at_once = "VMs to copy at the same time:",
    start_vms = "Start the new VMs automatically",
    // Summary
    summary_title = "Ready to import",
    summary_source = "Source:",
    summary_destination = "Destination:",
    summary_vms = "Virtual machines:",
    summary_vm = "{vm}: {disks}, {size}",
    summary_networks = "Networks:",
    summary_network = "{group} becomes {network}",
    summary_macs = "MAC addresses:",
    summary_macs_kept = "Kept",
    summary_macs_new = "New ones",
    summary_start = "Start the new VMs:",
    summary_yes = "Yes",
    summary_no = "No",
    summary_vtpm = "{vm} gets an empty vTPM: what the original holds cannot be copied. Have the recovery key of an encrypted disk (BitLocker) at hand.",
    summary_vtpm_lost = "{vm} has a vTPM that the new VM will not have. Have the recovery key of an encrypted disk (BitLocker) at hand.",
    summary_off = "Leave the VMs powered off on VMware until the import ends.",
    import = "Import",
    // Progress and results
    progress_title = "Importing the virtual machines",
    progress_blurb = "You can close this window: the import goes on, and the window comes back when it ends or has a question.",
    results_title = "The import has ended",
    not_started = "The import did not start.",
    question = "'{vm}' could not be imported: {error}",
    question_ask_one = "Import the other VM all the same?",
    question_ask = "Import the other {count} VMs all the same?",
    question_yes = "Continue",
    question_no = "Stop",
    cancel_import = "Cancel the Import",
    close = "Close",
    vm_waiting = "Waiting",
    vm_done = "Imported",
    vm_done_as = "Imported as '{name}'",
    vm_failed = "Failed: {error}. Nothing of it was kept.",
    vm_cancelled = "Cancelled. Nothing of it was kept.",
    vm_skipped = "Not imported",
    vm_step_checking = "Checking the source VM...",
    vm_step_creating = "Creating the VM...",
    vm_step_reading = "Reading disk {disk} of {disks} to find its data...",
    vm_step_copying = "Copying disk {disk} of {disks}...",
    vm_step_finishing = "Finishing...",
    vm_step_removing = "Removing what was made...",
    next_title = "What to do next in the guests",
    next_check = "Start each VM and check it before you delete the original from VMware.",
    next_linux = "Linux: remove VMware Tools (or open-vm-tools), then install the XCP-ng guest tools. Check the name of the network interface: it may have changed.",
    next_windows = "Windows: uninstall VMware Tools, then install the XCP-ng or XenServer PV drivers. Until then the disks and the network are emulated and slow. If Windows does not find its boot disk (INACCESSIBLE_BOOT_DEVICE), starting it once in Safe Mode usually helps.",
    next_link = "XCP-ng's migration guide",
    // ---- the operation -----------------------------------------------------
    op_import_one = "Importing a VM from VMware {address} to '{pool}'",
    op_import = "Importing {count} VMs from VMware {address} to '{pool}'",
    step_vms = "{done} of {count} VMs done",
    step_vm = "{vm} ({percent}%)",
    step_question = "'{vm}' failed. Waiting for an answer in the Import from VMware window...",
    // ---- why a VM cannot be imported ---------------------------------------
    why_powered_on = "It is powered on",
    why_suspended = "It is suspended",
    why_power_unknown = "Its power state is not known",
    why_template = "It is a template",
    why_unreachable = "VMware cannot reach it ({0})",
    why_settings_unreadable = "Its settings cannot be read: this user may lack permissions",
    why_snapshots = "It has snapshots",
    why_disk_parent = "{0} is a linked clone or a snapshot",
    why_disk_raw = "{0} is a raw device mapping (RDM)",
    why_disk_independent = "{0} is an independent disk",
    why_disk_shared = "{0} is shared with other VMs",
    why_disk_encrypted = "{0} is encrypted",
    why_disk_format = "{0} is in a format that cannot be read ({1})",
    why_disk_object = "{0} is on a {1} datastore, whose disks cannot be downloaded",
    why_disk_datastore = "The datastore of {0} is not visible to this user",
    why_disk_size = "The size of {0} is not valid",
    // ---- errors ------------------------------------------------------------
    err_ineligible = "The VM cannot be imported any more: {reason}.",
    err_changed = "The VM was changed while it was copied: {reason}.",
    err_vms_failed = "{0} of {1} VMs could not be imported. {2}: {3}",
    err_address = "The address is not valid: {0}",
    err_certificate = "The certificate of {0} is not trusted.",
    err_connection = "The VMware server could not be reached: {0}",
    err_timeout = "The VMware server did not answer in time.",
    err_not_vsphere = "This is not an ESXi host or a vCenter.",
    err_version = "vSphere {0} is too old: version 6.7 or later is needed.",
    err_login = "The user name or the password is wrong.",
    err_permission = "The VMware user has no permission for this. {0}",
    err_session = "The session on the VMware server has ended. Connect again.",
    err_file_missing = "{0} is not on the datastore any more.",
    err_file_changed = "{0} changed while it was read.",
    err_interrupted = "Reading {0} kept failing: {1}",
    err_disk_parent = "{0} is a linked clone or a snapshot.",
    err_disk_encrypted = "{0} is encrypted.",
    err_disk = "The disk {0} cannot be read: {1}",
    err_other = "VMware reported an error: {0}",
}

/// The text for one, or the one for another number of things.
pub fn counted(count: usize, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

/// The text for `count` things, with the number in it.
pub fn count_text(count: usize, one: &'static str, many: &'static str) -> String {
    fill(counted(count, one, many), &[("count", &count.to_string())])
}

/// Puts `params` in the `{0}`, `{1}`… of `text`.
fn numbered(text: &str, params: &[String]) -> String {
    let mut out = text.to_owned();
    for i in 0..4 {
        let value = params.get(i).map(String::as_str).unwrap_or_default();
        out = out.replace(&format!("{{{i}}}"), value);
    }
    out.trim_end().to_owned()
}

/// Why a VM cannot be imported ([`xen_core::vmware_run::reason_parts`]).
pub fn reason_text(key: &str, details: &[String]) -> String {
    let s = vmware_strings();
    let text = match key {
        "powered_on" => s.why_powered_on,
        "suspended" => s.why_suspended,
        "template" => s.why_template,
        "unreachable" => s.why_unreachable,
        "settings_unreadable" => s.why_settings_unreadable,
        "snapshots" => s.why_snapshots,
        "disk_parent" => s.why_disk_parent,
        "disk_raw" => s.why_disk_raw,
        "disk_independent" => s.why_disk_independent,
        "disk_shared" => s.why_disk_shared,
        "disk_encrypted" => s.why_disk_encrypted,
        "disk_format" => s.why_disk_format,
        "disk_object" => s.why_disk_object,
        "disk_datastore" => s.why_disk_datastore,
        "disk_size" => s.why_disk_size,
        _ => s.why_power_unknown,
    };
    numbered(text, details)
}

/// What is wrong with the VMware server
/// ([`xen_core::vmware_run::error_parts`]).
pub fn source_error(key: &str, details: &[String]) -> String {
    let s = vmware_strings();
    let text = match key {
        "address" => s.err_address,
        "certificate" => s.err_certificate,
        "connection" => s.err_connection,
        "timeout" => s.err_timeout,
        "not_vsphere" => s.err_not_vsphere,
        "version" => s.err_version,
        "login" => s.err_login,
        "permission" => s.err_permission,
        "session" => s.err_session,
        "file_missing" => s.err_file_missing,
        "file_changed" => s.err_file_changed,
        "interrupted" => s.err_interrupted,
        "disk_parent" => s.err_disk_parent,
        "disk_encrypted" => s.err_disk_encrypted,
        "disk" => s.err_disk,
        _ => s.err_other,
    };
    numbered(text, details)
}

/// The words of an import's error, when it is one.
pub fn vmware_error(code: &str, params: &[String]) -> Option<String> {
    let s = vmware_strings();
    let (key, details) = match params.split_first() {
        Some((key, details)) => (key.as_str(), details),
        None => ("", params),
    };
    let reason = |text: &str| fill(text, &[("reason", &reason_text(key, details))]);
    match code {
        errors::SOURCE => Some(source_error(key, details)),
        errors::INELIGIBLE => Some(reason(s.err_ineligible)),
        errors::CHANGED => Some(reason(s.err_changed)),
        errors::VMS_FAILED => {
            // The first failure comes with its own code and parameters.
            let mut params = params.to_vec();
            if params.len() > 4 || params.get(3).is_some_and(|c| !c.contains(' ')) {
                let inner = params.split_off(4);
                let code = params.remove(3);
                let inner = xapi::Error::Api {
                    code,
                    params: inner,
                };
                params.push(crate::i18n::describe_xapi_error(&inner));
            }
            Some(numbered(s.err_vms_failed, &params))
        }
        _ => None,
    }
}

/// The title of the operation, when it is one.
pub fn vmware_title(kind: &OperationKind) -> Option<String> {
    let OperationKind::ImportVmware {
        address,
        pool,
        count,
    } = kind
    else {
        return None;
    };
    let s = vmware_strings();
    Some(fill(
        counted(*count, s.op_import_one, s.op_import),
        &[
            ("count", &count.to_string()),
            ("address", address),
            ("pool", pool),
        ],
    ))
}

/// The step of a running import, when it is one.
pub fn vmware_step(step: &OperationStep) -> Option<String> {
    let s = vmware_strings();
    match step {
        OperationStep::ImportingVmware {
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
            Some(text)
        }
        OperationStep::VmwareQuestion { vm } => Some(fill(s.step_question, &[("vm", vm)])),
        _ => None,
    }
}

/// What the import of a VM is doing.
pub fn vm_step(step: VmStep) -> String {
    let s = vmware_strings();
    let disks = |text: &str, disk: usize, disks: usize| {
        fill(
            text,
            &[("disk", &disk.to_string()), ("disks", &disks.to_string())],
        )
    };
    match step {
        VmStep::Checking => s.vm_step_checking.to_owned(),
        VmStep::Creating => s.vm_step_creating.to_owned(),
        VmStep::Reading { disk, disks: n } => disks(s.vm_step_reading, disk, n),
        VmStep::Copying { disk, disks: n } => disks(s.vm_step_copying, disk, n),
        VmStep::Finishing => s.vm_step_finishing.to_owned(),
        VmStep::Removing => s.vm_step_removing.to_owned(),
    }
}
