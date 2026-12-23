//! The guest OS of another hypervisor's VM and the settings of its VM here:
//! which template of the pool is closest, and the platform settings taken
//! from it (Windows needs `viridian`, for one).
//!
//! VMware names a guest with an identifier (`windows2019srv_64Guest`,
//! `debian11_64Guest`) and a text ("Debian GNU/Linux 11 (64-bit)"). The
//! templates are known by their names ("Debian Bullseye 11"), which every
//! version of XCP-ng and XenServer spells in its own way, so both are read
//! as a family and a version.

use std::sync::Arc;

use xapi::{Ref, Vm, VmRecord};

use crate::model::ConnectionModel;

/// A family of guests a template can be made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    WindowsServer,
    Windows,
    Ubuntu,
    Debian,
    CentOs,
    RedHat,
    Rocky,
    Alma,
    Oracle,
    Suse,
    /// A Linux without templates of its own.
    Linux,
}

/// VMware's identifiers whose name is not the version sold, longest first
/// where one starts another.
const WINDOWS_IDS: &[(&str, Family, u32)] = &[
    ("windows2022srvnext", Family::WindowsServer, 2025),
    ("windows2019srvnext", Family::WindowsServer, 2022),
    ("windows2019srv", Family::WindowsServer, 2019),
    ("windows9server", Family::WindowsServer, 2016),
    ("windows8server", Family::WindowsServer, 2012),
    ("windows7server", Family::WindowsServer, 2008),
    ("winlonghorn", Family::WindowsServer, 2008),
    ("winnet", Family::WindowsServer, 2003),
    ("windows12", Family::Windows, 12),
    ("windows11", Family::Windows, 11),
    ("windows9", Family::Windows, 10),
    ("windows8", Family::Windows, 8),
    ("windows7", Family::Windows, 7),
];

/// Names in identifiers, texts and templates, more particular ones first.
const FAMILIES: &[(&str, Family)] = &[
    ("windows server", Family::WindowsServer),
    ("windows", Family::Windows),
    ("ubuntu", Family::Ubuntu),
    ("debian", Family::Debian),
    ("centos", Family::CentOs),
    ("rocky", Family::Rocky),
    ("alma", Family::Alma),
    ("oracle", Family::Oracle),
    ("rhel", Family::RedHat),
    ("red hat", Family::RedHat),
    ("suse", Family::Suse),
    ("sles", Family::Suse),
    ("linux", Family::Linux),
    ("fedora", Family::Linux),
    ("coreos", Family::Linux),
    ("photon", Family::Linux),
];

/// The first number of a name, leaving out the 64 of "64-bit".
fn version(name: &str) -> Option<u32> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .find(|n| *n != 64 && *n != 32)
}

/// The family and version a name says.
fn guess(name: &str) -> Option<(Family, Option<u32>)> {
    let name = name.to_lowercase();
    if let Some((_, family, version)) = WINDOWS_IDS.iter().find(|(id, ..)| name.starts_with(id)) {
        return Some((*family, Some(*version)));
    }
    FAMILIES
        .iter()
        .find(|(key, _)| name.contains(key))
        .map(|(_, family)| (*family, version(&name)))
}

/// The guest of `id` and `text`: the identifier, with the version of the
/// text when it has none (`ubuntu64Guest`); the text alone when the
/// identifier says nothing (`otherGuest64`).
fn guest(id: &str, text: &str) -> Option<(Family, Option<u32>)> {
    match (guess(id), guess(text)) {
        (Some((Family::Linux, _)), Some(t)) if t.0 != Family::Linux => Some(t),
        (Some((family, None)), Some((other, version))) if family == other => {
            Some((family, version))
        }
        (Some(g), _) | (None, Some(g)) => Some(g),
        (None, None) => None,
    }
}

/// The pool's default templates, by name.
pub fn default_templates(model: &ConnectionModel) -> Vec<(&Ref<Vm>, &Arc<VmRecord>)> {
    let mut templates: Vec<_> = model
        .vms
        .iter()
        .filter(|(_, t)| t.is_a_template && t.is_default_template)
        .collect();
    templates.sort_by(|a, b| a.1.name_label.cmp(&b.1.name_label));
    templates
}

/// Whether a guest known by VMware's identifier and text is a Windows.
pub fn is_windows(id: &str, text: &str) -> bool {
    matches!(
        guest(id, text),
        Some((Family::Windows | Family::WindowsServer, _))
    )
}

/// The default template closest to a guest known by VMware's identifier
/// and text: of the same family, with the same version, else the next one,
/// else the one before; without one, the generic Linux template of the
/// firmware, or "Other install media".
pub fn closest_template<'a>(
    model: &'a ConnectionModel,
    id: &str,
    text: &str,
    uefi: bool,
) -> Option<(&'a Ref<Vm>, &'a Arc<VmRecord>)> {
    let templates = default_templates(model);
    let named = |words: &[&str]| {
        templates
            .iter()
            .find(|(_, t)| {
                let name = t.name_label.to_lowercase();
                words.iter().all(|w| name.contains(w))
            })
            .copied()
    };
    let wanted = guest(id, text);
    if let Some((family, version)) = wanted
        && family != Family::Linux
    {
        let of_family = templates.iter().filter_map(|(r, t)| {
            let (f, v) = guess(&t.name_label)?;
            (f == family).then_some((*r, *t, v.unwrap_or(0)))
        });
        let best = of_family.min_by_key(|(_, _, v)| match version {
            Some(w) if *v >= w => (0, v - w),
            Some(w) => (1, w - v),
            // The newest one.
            None => (0, u32::MAX - v),
        });
        if let Some((r, t, _)) = best {
            return Some((r, t));
        }
    }
    let linux = wanted.is_some_and(|(f, _)| !matches!(f, Family::Windows | Family::WindowsServer));
    let firmware = if uefi { "uefi" } else { "bios" };
    linux
        .then(|| {
            named(&["generic linux", firmware]).or_else(|| {
                // Any Linux: its settings are nearly the same.
                templates
                    .iter()
                    .find(|(_, t)| {
                        guess(&t.name_label).is_some_and(|(f, _)| {
                            !matches!(f, Family::Windows | Family::WindowsServer)
                        })
                    })
                    .copied()
            })
        })
        .flatten()
        .or_else(|| named(&["other install media"]))
}

/// Gives `vm` the platform settings of a template, not its size, boot mode
/// or devices.
pub fn apply_platform(vm: &mut VmRecord, template: &VmRecord) {
    let mut platform = template.platform.clone();
    for own in ["cores-per-socket", "secureboot", "vtpm"] {
        platform.remove(own);
    }
    vm.platform.extend(platform);
    if template.hvm_shadow_multiplier > 0.0 {
        vm.hvm_shadow_multiplier = template.hvm_shadow_multiplier;
    }
    vm.recommendations = template.recommendations.clone();
    vm.reference_label = template.reference_label.clone();
}

/// Sets how `vm` starts.
pub fn set_boot(vm: &mut VmRecord, uefi: bool, secure: bool) {
    let firmware = if uefi { "uefi" } else { "bios" };
    vm.hvm_boot_params
        .insert("firmware".to_owned(), firmware.to_owned());
    vm.platform
        .insert("secureboot".to_owned(), (uefi && secure).to_string());
}

/// Sets the topology of `vm`, when it is known.
pub fn set_cores_per_socket(vm: &mut VmRecord, cores: Option<u64>) {
    if let Some(cores) = cores {
        vm.platform
            .insert("cores-per-socket".to_owned(), cores.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(names: &[&str]) -> ConnectionModel {
        let mut m = ConnectionModel::default();
        for n in names {
            m.vms.insert(
                Ref::new(*n),
                Arc::new(VmRecord {
                    name_label: (*n).to_owned(),
                    is_a_template: true,
                    is_default_template: true,
                    ..Default::default()
                }),
            );
        }
        m
    }

    const XCP_NG: &[&str] = &[
        "AlmaLinux 8",
        "AlmaLinux 9",
        "CentOS 7",
        "CentOS Stream 9",
        "Debian Bullseye 11",
        "Debian Bookworm 12",
        "Generic Linux BIOS",
        "Generic Linux UEFI",
        "Oracle Linux 8",
        "Other install media",
        "Red Hat Enterprise Linux 8",
        "Red Hat Enterprise Linux 9",
        "Rocky Linux 9",
        "SUSE Linux Enterprise 15 (64-bit)",
        "Ubuntu Focal Fossa 20.04",
        "Ubuntu Noble Numbat 24.04",
        "Windows 10 (64-bit)",
        "Windows 11",
        "Windows Server 2016 (64-bit)",
        "Windows Server 2019 (64-bit)",
        "Windows Server 2022 (64-bit)",
        "Windows Server 2025 (64-bit)",
    ];

    #[test]
    fn templates_are_matched_by_family_and_version() {
        let m = model(XCP_NG);
        for (id, text, uefi, want) in [
            (
                "windows9Server64Guest",
                "",
                false,
                "Windows Server 2016 (64-bit)",
            ),
            (
                "windows2019srv_64Guest",
                "",
                true,
                "Windows Server 2019 (64-bit)",
            ),
            (
                "windows2019srvNext_64Guest",
                "",
                true,
                "Windows Server 2022 (64-bit)",
            ),
            (
                "windows2022srvNext_64Guest",
                "",
                true,
                "Windows Server 2025 (64-bit)",
            ),
            // Older than any: the next one.
            (
                "windows7Server64Guest",
                "",
                false,
                "Windows Server 2016 (64-bit)",
            ),
            ("windows9_64Guest", "", false, "Windows 10 (64-bit)"),
            ("windows11_64Guest", "", true, "Windows 11"),
            ("debian11_64Guest", "", false, "Debian Bullseye 11"),
            // Newer than any: the last one.
            ("debian13_64Guest", "", false, "Debian Bookworm 12"),
            (
                "ubuntu64Guest",
                "Ubuntu Linux (64-bit)",
                false,
                "Ubuntu Noble Numbat 24.04",
            ),
            (
                "ubuntu64Guest",
                "Ubuntu 20.04.6 LTS",
                false,
                "Ubuntu Focal Fossa 20.04",
            ),
            ("centos7_64Guest", "", false, "CentOS 7"),
            ("centos8_64Guest", "", false, "CentOS Stream 9"),
            ("rhel8_64Guest", "", false, "Red Hat Enterprise Linux 8"),
            ("rockylinux_64Guest", "", true, "Rocky Linux 9"),
            ("almalinux_64Guest", "", true, "AlmaLinux 9"),
            ("oracleLinux8_64Guest", "", false, "Oracle Linux 8"),
            (
                "sles15_64Guest",
                "",
                false,
                "SUSE Linux Enterprise 15 (64-bit)",
            ),
            ("other5xLinux64Guest", "", true, "Generic Linux UEFI"),
            ("other5xLinux64Guest", "", false, "Generic Linux BIOS"),
            (
                "other5xLinux64Guest",
                "Debian GNU/Linux 11",
                false,
                "Debian Bullseye 11",
            ),
            ("fedora64Guest", "", false, "Generic Linux BIOS"),
            (
                "freebsd13_64Guest",
                "FreeBSD 13",
                false,
                "Other install media",
            ),
            (
                "",
                "Microsoft Windows Server 2022 (64-bit)",
                true,
                "Windows Server 2022 (64-bit)",
            ),
            ("", "", true, "Other install media"),
        ] {
            let found = closest_template(&m, id, text, uefi).map(|(_, t)| t.name_label.as_str());
            assert_eq!(found, Some(want), "{id} {text}");
        }
        assert!(closest_template(&model(&[]), "debian11_64Guest", "", false).is_none());
    }

    #[test]
    fn the_platform_is_the_templates_and_the_rest_the_vms() {
        let template = VmRecord {
            platform: [
                ("viridian", "true"),
                ("secureboot", "auto"),
                ("cores-per-socket", "2"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
            ..Default::default()
        };
        let mut vm = VmRecord::default();
        vm.platform.insert("nx".into(), "true".into());
        apply_platform(&mut vm, &template);
        set_boot(&mut vm, true, false);
        set_cores_per_socket(&mut vm, None);
        assert_eq!(vm.platform["viridian"], "true");
        assert_eq!(vm.platform["nx"], "true");
        assert_eq!(vm.platform["secureboot"], "false");
        assert!(!vm.platform.contains_key("cores-per-socket"));
        assert_eq!(vm.hvm_boot_params["firmware"], "uefi");
        // Secure Boot needs UEFI.
        set_boot(&mut vm, false, true);
        assert_eq!(vm.platform["secureboot"], "false");
    }
}
