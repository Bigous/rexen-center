//! User-interface strings of the disks of other hypervisors (VMDK, VHDX,
//! qcow2): what the Import wizard says of a disk it converts, and why one
//! cannot be read. All of them are this console's own: the original
//! converts nothing.

use crate::i18n::fill;
use crate::locale::string_table;

string_table! {
    namespace = "disk", struct DiskStrings, fn disk_strings;

    // ---- the Import wizard's summary ---------------------------------------
    summary_converted = "Converted disk:",
    summary_converted_value = "{file}: {format}, disk of {size}, {data} of data",
    summary_converted_no_data = "{file}: {format}, disk of {size}",
    summary_converted_counting = "{file}: {format}, disk of {size}, adding up its data...",
    summary_platform = "Platform settings from:",
    summary_vm_platform = "{vm} platform settings from:",
    // ---- operations --------------------------------------------------------
    step_reading = "Reading '{file}' to find its data...",
    // ---- errors ------------------------------------------------------------
    warn_vmware_required = "The package needs the VMware setting '{name}', which {console} does not know.",
    err_format = "{file} is a {found} disk, but the package says it is {declared}.",
    err_io = "The disk {file} could not be read: {detail}",
    err_corrupt = "The disk image {file} is damaged: {detail}",
    err_unknown_format = "{file} is not a VMDK, VHDX or qcow2 disk image.",
    err_missing_extent = "The disk {file} is kept in several files and one is missing: {detail}. Put it in the same folder.",
    err_bad_extent_name = "The disk {file} names a file outside of its folder: {detail}.",
    err_empty = "The disk {file} has a size of 0.",
    err_too_large = "The disk {file} is too large: {detail} bytes.",
    err_size_not_sectors = "The size of the disk {file} ({detail} bytes) is not a multiple of 512.",
    err_vmdk_snapshot = "{file} is a snapshot of a VMware disk ({detail}). Consolidate the VM's snapshots in VMware, then import the disk.",
    err_vmdk_parent = "{file} holds only the changes made to another disk (a snapshot or a linked clone). Consolidate the VM's snapshots, or make a full clone, then import that disk.",
    err_vmdk_part = "{file} is one part of a disk kept in several files. Choose the disk's descriptor, the small .vmdk file without a number in its name.",
    err_vmdk_device = "{file} stands for a physical disk or LUN, whose data is not in the file.",
    err_vmdk_encrypted = "{file} is encrypted. Decrypt the VM in VMware first.",
    err_vhdx_differencing = "{file} is a differencing VHDX: its data needs its parent. Merge it in Hyper-V first.",
    err_vhdx_not_closed = "{file} was not closed cleanly: changes are still in its log. Attach it once in Hyper-V or Windows and detach it, then import it.",
    err_qcow2_backing = "{file} needs its backing file. Convert it to an image of its own first (qemu-img convert).",
    err_qcow2_encrypted = "{file} is encrypted. Decrypt it first.",
    err_qcow2_external_data = "{file} keeps its data in another file. Convert it to an image of its own first (qemu-img convert).",
    err_qcow2_marked_corrupt = "{file} is marked as damaged. Repair it first (qemu-img check -r all).",
    err_unsupported = "{file} uses something {console} does not read: {detail}.",
}

/// Why a disk cannot be read: `key` is one of
/// [`xen_core::disk::DiskError::key`]'s.
pub fn disk_problem(file: &str, key: &str, detail: &str) -> String {
    let s = disk_strings();
    let text = match key {
        "io" => s.err_io,
        "corrupt" => s.err_corrupt,
        "unknown_format" => s.err_unknown_format,
        "missing_extent" => s.err_missing_extent,
        "bad_extent_name" => s.err_bad_extent_name,
        "empty" => s.err_empty,
        "too_large" => s.err_too_large,
        "size_not_sectors" => s.err_size_not_sectors,
        "vmdk_snapshot" => s.err_vmdk_snapshot,
        "vmdk_parent" => s.err_vmdk_parent,
        "vmdk_part" => s.err_vmdk_part,
        "vmdk_device" => s.err_vmdk_device,
        "vmdk_encrypted" => s.err_vmdk_encrypted,
        "vhdx_differencing" => s.err_vhdx_differencing,
        "vhdx_not_closed" => s.err_vhdx_not_closed,
        "qcow2_backing" => s.err_qcow2_backing,
        "qcow2_encrypted" => s.err_qcow2_encrypted,
        "qcow2_external_data" => s.err_qcow2_external_data,
        "qcow2_marked_corrupt" => s.err_qcow2_marked_corrupt,
        _ => s.err_unsupported,
    };
    fill(
        text,
        &[
            ("file", file),
            ("detail", detail),
            ("console", crate::branding::PRODUCT_NAME),
        ],
    )
}

/// The words of a disk's error, when it is one.
pub fn disk_error(code: &str, params: &[String]) -> Option<String> {
    use xen_core::ovf_run::errors as e;
    let p = |i: usize| params.get(i).map(String::as_str).unwrap_or_default();
    match code {
        e::DISK_UNREADABLE => Some(disk_problem(p(0), p(1), p(2))),
        e::OVF_DISK_FORMAT => Some(fill(
            disk_strings().err_format,
            &[("file", p(0)), ("declared", p(1)), ("found", p(2))],
        )),
        _ => None,
    }
}

/// What the summary says of a converted disk.
pub fn converted_disk(disk: &xen_core::ovf_rules::ConvertedDisk) -> String {
    let s = disk_strings();
    let bytes = |n: u64| xen_core::format::disk_size(i64::try_from(n).unwrap_or(i64::MAX));
    let (text, data) = match disk.data_size() {
        Some(Some(n)) => (s.summary_converted_value, bytes(n)),
        Some(None) => (s.summary_converted_no_data, String::new()),
        None => (s.summary_converted_counting, String::new()),
    };
    fill(
        text,
        &[
            ("file", &disk.file),
            ("format", disk.format.name()),
            ("size", &bytes(disk.virtual_size)),
            ("data", &data),
        ],
    )
}
