//! The name lists the defaults read: the services incompatible with an
//! image-based host, the runtime package updaters and the boot-chain
//! packages the anaconda installer lays down. Each is keyed on a name
//! alone, so every host gives a name the same answer.

/// A systemd service known to be incompatible with immutable /usr.
#[derive(Debug, Clone, PartialEq)]
pub struct IncompatibleServiceEntry {
    pub unit: &'static str,
    pub reason: &'static str,
}

/// Systemd services incompatible with immutable /usr.
///
/// These are package-manager services that assume a mutable /usr. A
/// runtime package updater is not here: [`RUNTIME_UPDATERS`] is its one
/// owner, so it can be included (§ 10.4 of the units spec).
pub const INCOMPATIBLE_SERVICES: &[IncompatibleServiceEntry] = &[
    IncompatibleServiceEntry {
        unit: "dnf-makecache.service",
        reason: "package-manager service incompatible with immutable /usr",
    },
    IncompatibleServiceEntry {
        unit: "dnf-makecache.timer",
        reason: "package-manager timer incompatible with immutable /usr",
    },
    IncompatibleServiceEntry {
        unit: "packagekit.service",
        reason: "package-manager service incompatible with immutable /usr",
    },
];

/// Units that change, or prepare to change, installed packages on a
/// running host (§ 10.4 of the units spec). The target's `/usr` is
/// read-only and its update path is a new image, so each is collected and
/// excluded by default, and the operator can include one in refine. A `*`
/// matches any run of characters; any other entry is a whole name.
pub const RUNTIME_UPDATERS: &[&str] =
    &["dnf-automatic*.timer", "packagekit-offline-update.service"];

/// Whether `unit` is on [`RUNTIME_UPDATERS`].
pub fn is_runtime_updater(unit: &str) -> bool {
    RUNTIME_UPDATERS
        .iter()
        .any(|entry| match entry.split_once('*') {
            Some((prefix, suffix)) => {
                unit.len() >= prefix.len() + suffix.len()
                    && unit.starts_with(prefix)
                    && unit.ends_with(suffix)
            }
            None => unit == *entry,
        })
}

/// Whether `unit` is on [`INCOMPATIBLE_SERVICES`].
pub fn is_incompatible_service(unit: &str) -> bool {
    INCOMPATIBLE_SERVICES.iter().any(|e| e.unit == unit)
}

/// The `source_repo` a package installed by the anaconda installer
/// records.
pub const ANACONDA_SOURCE_REPO: &str = "anaconda";

/// Boot-chain packages that conflict with bootc's bootloader management.
/// Installed by anaconda, they are platform plumbing: locked.
const PLATFORM_PLUMBING_PREFIXES: &[&str] = &["grub2-", "grubby", "shim-", "efibootmgr"];

/// Whether package `name` is boot-chain plumbing
/// ([`PLATFORM_PLUMBING_PREFIXES`]).
pub fn is_platform_plumbing(name: &str) -> bool {
    PLATFORM_PLUMBING_PREFIXES
        .iter()
        .any(|p| name.starts_with(p) || name == *p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incompatible_services_constant() {
        assert_eq!(INCOMPATIBLE_SERVICES.len(), 3);

        let unit_names: Vec<&str> = INCOMPATIBLE_SERVICES.iter().map(|e| e.unit).collect();
        assert!(unit_names.contains(&"dnf-makecache.service"));
        assert!(unit_names.contains(&"dnf-makecache.timer"));
        assert!(unit_names.contains(&"packagekit.service"));

        for entry in INCOMPATIBLE_SERVICES {
            assert!(entry.reason.contains("package-manager"));
            assert!(entry.reason.contains("immutable /usr"));
        }
    }

    /// § 10.4: the updater list is the glob and the one service, exactly.
    #[test]
    fn runtime_updaters_constant() {
        assert_eq!(
            RUNTIME_UPDATERS,
            ["dnf-automatic*.timer", "packagekit-offline-update.service"]
        );
    }

    /// The two lists share no unit: a unit on both would be locked when
    /// enabled and could never be included (§ 10.4). Each entry of
    /// either is checked against the other's matcher.
    #[test]
    fn runtime_updaters_and_incompatible_services_share_no_unit() {
        for entry in INCOMPATIBLE_SERVICES {
            assert!(!is_runtime_updater(entry.unit), "{}", entry.unit);
        }
        for entry in RUNTIME_UPDATERS {
            assert!(
                INCOMPATIBLE_SERVICES
                    .iter()
                    .all(|i| i.unit != *entry && !is_runtime_updater(i.unit)),
                "{entry}"
            );
        }
        assert!(
            !INCOMPATIBLE_SERVICES
                .iter()
                .any(|e| e.unit == "packagekit-offline-update.service")
        );
    }

    /// The glob matches the timer and its variants, and nothing that only
    /// shares a prefix or a suffix.
    #[test]
    fn runtime_updater_names_match_the_glob_or_the_whole_name() {
        for (unit, updater) in [
            ("dnf-automatic.timer", true),
            ("dnf-automatic-install.timer", true),
            ("dnf-automatic-download.timer", true),
            ("dnf-automatic-notifyonly.timer", true),
            ("packagekit-offline-update.service", true),
            ("dnf-automatic.service", false),
            ("dnf-automatic-install.service", false),
            ("dnf-makecache.timer", false),
            ("packagekit.service", false),
            ("packagekit-offline-update.timer", false),
            ("my-dnf-automatic.timer", false),
        ] {
            assert_eq!(is_runtime_updater(unit), updater, "{unit}");
        }
    }

    #[test]
    fn incompatible_service_names_match_whole_names_only() {
        for (unit, listed) in [
            ("dnf-makecache.timer", true),
            ("dnf-makecache.service", true),
            ("packagekit.service", true),
            ("packagekit-offline-update.service", false),
            ("dnf-makecache.timer.d", false),
        ] {
            assert_eq!(is_incompatible_service(unit), listed, "{unit}");
        }
    }
}
