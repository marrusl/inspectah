use super::advisory::ReportAdvisory;
use super::aggregate::{AggregatePrevalence, VariantSelection};
use super::destination::Destination;
use super::units::UnitName;
use super::{AdvisoryType, Disposition};
use serde::{Deserialize, Serialize};

/// authselect's record of the selected profile and its features: the
/// profile id on the first line, one feature per line after it. The
/// export carries a config entry at this path as an `authselect select`
/// line, never as a copied file.
pub const AUTHSELECT_CONF_PATH: &str = "/etc/authselect/authselect.conf";

/// The directory `systemctl --global enable` writes user unit links in,
/// with its trailing slash. An administrator's user unit files live
/// directly in it.
pub const USER_UNIT_DIR: &str = "/etc/systemd/user/";

/// The dependency directory suffixes whose links a user unit's
/// enablement is read from.
const USER_UNIT_LINK_DIRS: &[&str] = &[".wants", ".requires"];

/// A user unit enabled for every user: a link at
/// `/etc/systemd/user/<dependency>.wants/<unit>` (or `.requires/`) whose
/// unit file is `/etc/systemd/user/<unit>`, or for an instance, the
/// template's file.
///
/// Read from the link's path alone, so the collector and the renderer
/// apply one rule. The collector admits a link only when it also
/// resolves to [`Self::file`] and that file is an administrator's config
/// entry; a link to a vendor unit is never recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserUnitEnablement {
    /// The unit `systemctl --global enable` names: the link's own name.
    pub unit: UnitName,
    /// The absolute path of the unit file the link must point to.
    pub file: String,
}

impl UserUnitEnablement {
    /// The enablement a link at `path` records, or `None` when `path` is
    /// not a `.wants` or `.requires` link directly below
    /// [`USER_UNIT_DIR`] named as a unit or an instance. A template name
    /// is refused: `systemctl` never makes a link named as one.
    pub fn from_link_path(path: &str) -> Option<Self> {
        let rest = path.strip_prefix(USER_UNIT_DIR)?;
        let (dir, name) = rest.split_once('/')?;
        if name.contains('/') {
            return None;
        }
        let dependency = USER_UNIT_LINK_DIRS
            .iter()
            .find_map(|suffix| dir.strip_suffix(suffix))?;
        UnitName::try_from(dependency.to_owned()).ok()?;
        let unit = UnitName::try_from(name.to_owned()).ok()?;
        if unit.is_template() {
            return None;
        }
        let file_name = match unit.instance() {
            Some(instance) => instance.template().as_str().to_owned(),
            None => unit.as_str().to_owned(),
        };
        Some(Self {
            file: format!("{USER_UNIT_DIR}{file_name}"),
            unit,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigFileKind {
    RpmOwnedDefault,
    RpmOwnedModified,
    #[default]
    Unowned,
    Orphaned,
    #[serde(alias = "baseline_match")]
    BaselineMatch,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigCategory {
    Tmpfiles,
    Environment,
    Audit,
    /// `/etc/pam.d/`.
    Pam,
    /// `/etc/tuned/`.
    Tuned,
    /// `/etc/modules-load.d/` and `/etc/modprobe.d/` — which kernel
    /// modules load and with what options.
    KernelModule,
    /// `/etc/dracut.conf.d/` — how the initramfs is built.
    Initramfs,
    LibraryPath,
    Journal,
    Logrotate,
    Automount,
    Sysctl,
    CryptoPolicy,
    Identity,
    Limits,
    #[default]
    Other,
}

/// The decision a config file's content travels under when it is not the
/// file's own. A shadowed entry is inventory: its content reaches the
/// image through the shadowing decision and never through a copy of the
/// file itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigShadow {
    /// The file's path appears in `units.drop_ins`, which materializes
    /// it under `drop-ins/` on that entry's own decision.
    ///
    /// Named for the owning set rather than for the field's name:
    /// `units.drop_ins` carries full unit shadows under
    /// `/etc/systemd/system/` as well as `*.service.d/*.conf`, so a
    /// `ServiceDropIn` spelling would promise less than the variant owns.
    Units,
    /// The file's destination is that of an entry of `rpm.repo_files` or
    /// `rpm.gpg_keys`: the repo toggle decides whether it ships, and the
    /// repo inventory's entry is what the stager writes.
    Repositories,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigFileEntry {
    #[serde(default)]
    pub path: String,
    pub kind: ConfigFileKind,
    pub category: ConfigCategory,
    #[serde(default)]
    pub content: String,
    pub rpm_va_flags: Option<String>,
    pub package: Option<String>,
    pub diff_against_rpm: Option<String>,
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(default)]
    pub variant_selection: VariantSelection,
    pub aggregate: Option<AggregatePrevalence>,
    /// Set when another section's decision carries this file's content.
    /// `disposition` is `Inventory` whenever this is `Some`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadowed_by: Option<ConfigShadow>,
}

impl ConfigFileEntry {
    /// Whether the collector captured this file's content.
    ///
    /// False for a `ContentNotCaptured` advisory: the file exists on the
    /// host, but `content` is empty because the read failed, not because
    /// the file is. False for a link placeholder too
    /// ([`Self::is_link_placeholder`]): the link is recorded, never copied, so `content` is empty because there
    /// is no payload. Neither entry is evidence of what the file holds.
    pub fn content_captured(&self) -> bool {
        !self.is_link_placeholder()
            && !matches!(
                self.disposition.advisory(),
                Some(ReportAdvisory {
                    advisory_type: AdvisoryType::ContentNotCaptured,
                    ..
                })
            )
    }

    /// Whether this row is a cross-tree symlink placeholder: the
    /// `CrossTreeSymlink` advisory the config inspector records for a link
    /// it does not copy. It has no payload.
    pub fn is_cross_tree_placeholder(&self) -> bool {
        matches!(
            self.disposition.advisory(),
            Some(ReportAdvisory {
                advisory_type: AdvisoryType::CrossTreeSymlink,
                ..
            })
        )
    }

    /// The user unit enablement this row records, when it is a
    /// `UserUnitEnablement` placeholder at a link path the rule admits.
    pub fn user_unit_enablement(&self) -> Option<UserUnitEnablement> {
        matches!(
            self.disposition.advisory(),
            Some(ReportAdvisory {
                advisory_type: AdvisoryType::UserUnitEnablement,
                ..
            })
        )
        .then(|| UserUnitEnablement::from_link_path(&self.path))
        .flatten()
    }

    /// Whether this row records a link and has no payload: a cross-tree
    /// symlink placeholder or a user unit enablement link.
    pub fn is_link_placeholder(&self) -> bool {
        self.is_cross_tree_placeholder()
            || matches!(
                self.disposition.advisory(),
                Some(ReportAdvisory {
                    advisory_type: AdvisoryType::UserUnitEnablement,
                    ..
                })
            )
    }

    /// Whether this row is a machine-state class member: its disposition
    /// names a member, or its path is a carriable member's. The collector
    /// records the class by path alone and `decide_host` writes its
    /// default, so a pass that runs during the scan, before that default,
    /// reads the path.
    pub fn is_machine_state(&self) -> bool {
        self.disposition.is_machine_state()
            || matches!(
                crate::machine_state::classify_path(&self.path),
                Some(crate::machine_state::RuleTarget::Carriable(_))
            )
    }
}

/// Mark every entry of `config` whose path is one of `owners` as
/// inventory shadowed by `shadow`, comparing by [`Destination`], so a
/// `//` path matches the absolute path another section records.
///
/// An advisory lives in the same field, and shadowing would erase it:
/// `config_advisories` matches on an informational row's advisory, so the operator
/// would lose the warning that the file points outside /etc. An advisory
/// entry is already never materialized, so the shadow would buy nothing in
/// exchange. A machine-state entry is decided in its own list and is left
/// alone too, and so is a locked entry: a lock is final (spec § 4.6 step
/// 9), and the one config lock, inspectah's own repo file, already keeps
/// the file out of the image.
pub fn shadow_matching_config_entries(
    config: Option<&mut ConfigSection>,
    owners: &std::collections::BTreeSet<Destination>,
    shadow: ConfigShadow,
) {
    let Some(config) = config else {
        return;
    };
    for entry in &mut config.files {
        if entry.disposition.is_advisory()
            || entry.is_machine_state()
            || entry.disposition.is_locked()
        {
            continue;
        }
        if Destination::new(&entry.path).is_ok_and(|d| owners.contains(&d)) {
            entry.shadowed_by = Some(shadow.clone());
            entry.disposition = Disposition::informational();
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigSection {
    #[serde(default)]
    pub files: Vec<ConfigFileEntry>,
    /// Machine-state files whose content the snapshot does not hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withheld: Vec<super::machine_state::WithheldConfigEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Disposition;

    #[test]
    fn test_config_section_roundtrip() {
        let section = ConfigSection {
            files: vec![ConfigFileEntry {
                path: "/etc/httpd/conf/httpd.conf".into(),
                kind: ConfigFileKind::RpmOwnedModified,
                category: ConfigCategory::Other,
                content: "ServerRoot \"/etc/httpd\"".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let json = serde_json::to_string(&section).unwrap();
        let parsed: ConfigSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    /// The link path alone decides the unit and the file it must point
    /// to: a plain unit, an instance of a template, and the names and
    /// places the rule refuses.
    #[test]
    fn user_unit_enablement_is_read_from_the_link_path() {
        let cases: &[(&str, Option<(&str, &str)>)] = &[
            (
                "/etc/systemd/user/default.target.wants/sync.service",
                Some(("sync.service", "/etc/systemd/user/sync.service")),
            ),
            (
                "/etc/systemd/user/timers.target.requires/backup.timer",
                Some(("backup.timer", "/etc/systemd/user/backup.timer")),
            ),
            (
                "/etc/systemd/user/default.target.wants/agent@work.service",
                Some(("agent@work.service", "/etc/systemd/user/agent@.service")),
            ),
            // A template name is never a link systemctl makes.
            (
                "/etc/systemd/user/default.target.wants/agent@.service",
                None,
            ),
            // Bare names directly in the directory: aliases and masks.
            ("/etc/systemd/user/sync.service", None),
            // Not a dependency directory systemd reads enablement from here.
            (
                "/etc/systemd/user/default.target.upholds/sync.service",
                None,
            ),
            ("/etc/systemd/user/sync.service.d/override.conf", None),
            // Nested below the dependency directory.
            (
                "/etc/systemd/user/default.target.wants/x/sync.service",
                None,
            ),
            // The system directory has its own owner.
            (
                "/etc/systemd/system/multi-user.target.wants/sync.service",
                None,
            ),
            // Not a unit name.
            ("/etc/systemd/user/default.target.wants/notes.txt", None),
            ("/etc/systemd/user/bogus.wants/sync.service", None),
        ];
        for (path, expected) in cases {
            let got = UserUnitEnablement::from_link_path(path)
                .map(|e| (e.unit.as_str().to_owned(), e.file));
            let expected = expected.map(|(u, f)| (u.to_owned(), f.to_owned()));
            assert_eq!(got, expected, "{path}");
        }
    }

    #[test]
    fn test_baseline_match_roundtrip() {
        assert_eq!(
            serde_json::to_string(&ConfigFileKind::BaselineMatch).unwrap(),
            r#""baseline_match""#
        );
        let parsed: ConfigFileKind = serde_json::from_str(r#""baseline_match""#).unwrap();
        assert_eq!(parsed, ConfigFileKind::BaselineMatch);
    }

    #[test]
    fn test_config_file_kind_values() {
        assert_eq!(
            serde_json::to_string(&ConfigFileKind::RpmOwnedDefault).unwrap(),
            r#""rpm_owned_default""#
        );
        assert_eq!(
            serde_json::to_string(&ConfigFileKind::RpmOwnedModified).unwrap(),
            r#""rpm_owned_modified""#
        );
    }
}
