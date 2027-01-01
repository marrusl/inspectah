use super::advisory::ReportAdvisory;
use super::aggregate::{AggregatePrevalence, VariantSelection};
use super::destination::Destination;
use super::units::UnitName;
use super::warnings::Warning;
use super::{AdvisoryType, Disposition};
use serde::{Deserialize, Serialize};

/// authselect's record of the selected profile and its features: the
/// profile id on the first line, one feature per line after it. The
/// export carries a config entry at this path as an `authselect select`
/// line, never as a copied file.
pub const AUTHSELECT_CONF_PATH: &str = "/etc/authselect/authselect.conf";

/// A snapshot warning of the config inspector that refine shows too, with
/// its sentence in the catalog under its wire name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConfigWarning {
    /// The scan left out the certificate at `mod_ssl`'s default path. The
    /// path alone cannot tell the one `httpd` generates from a site's own,
    /// so the sentence covers both.
    DefaultCertificateLeftOut,
}

impl ConfigWarning {
    /// The snapshot warning: the catalog sentence as its message, its wire
    /// name as its code.
    pub fn into_warning(self) -> Warning {
        super::rpm::coded_warning("config", &self)
    }

    /// Whether `warnings` holds this one, by its code.
    pub fn is_in(self, warnings: &[Warning]) -> bool {
        let own = self.into_warning();
        warnings.iter().any(|w| w.code() == own.code())
    }
}

/// The directory `systemctl --global enable` writes user unit links in,
/// with its trailing slash. An administrator's user unit files live
/// directly in it.
pub const USER_UNIT_DIR: &str = "/etc/systemd/user/";

/// The dependency directory suffixes whose links a user unit's
/// enablement is read from.
const USER_UNIT_LINK_DIRS: &[&str] = &[".wants", ".requires"];

/// A user unit enabled for every user: a link at
/// `/etc/systemd/user/<dependency>.wants/<unit>` (or `.requires/`) whose
/// unit file is directly in `/etc/systemd/user`.
///
/// Read from the link's path alone. Which candidate file backs the unit
/// is [`ConfigSection::user_unit_file`]'s answer, so the collector and
/// the renderer apply one rule. The collector admits a link only when it
/// also resolves to that file and the file is an administrator's config
/// entry; a link to a vendor unit is never recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserUnitEnablement {
    /// The unit `systemctl --global enable` names: the link's own name.
    pub unit: UnitName,
    /// `/etc/systemd/user/<unit>`: the file systemd loads the unit from
    /// when it exists, an instance's concrete file included.
    own_file: String,
    /// For an instance, its template's file, which systemd falls back to
    /// when no concrete file exists.
    template_file: Option<String>,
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
        let template_file = unit
            .instance()
            .map(|instance| format!("{USER_UNIT_DIR}{}", instance.template().as_str()));
        Some(Self {
            own_file: format!("{USER_UNIT_DIR}{}", unit.as_str()),
            template_file,
            unit,
        })
    }

    /// The files that can back the unit, in the order systemd looks for
    /// them: the unit's own name, then for an instance its template's.
    pub fn candidate_files(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.own_file.as_str()).chain(self.template_file.as_deref())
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

impl ConfigSection {
    /// The file `enablement`'s unit loads from: the first of its
    /// [`UserUnitEnablement::candidate_files`] the section holds a row
    /// for, an entry or a withheld row, as systemd takes an instance's
    /// concrete file over its template's whenever the concrete one
    /// exists. The unit's own file when the section holds neither.
    ///
    /// The one rule for both sides: the collector admits a link only
    /// when it points at this file and the file is carried, and the
    /// renderer enables the unit only when this file is staged. A
    /// concrete instance file excluded in refine therefore omits the
    /// unit rather than falling back to a template the host never used.
    pub fn user_unit_file<'e>(&self, enablement: &'e UserUnitEnablement) -> &'e str {
        enablement
            .candidate_files()
            .find(|file| {
                self.files.iter().any(|f| f.path == *file)
                    || self.withheld.iter().any(|w| w.path == *file)
            })
            .unwrap_or(&enablement.own_file)
    }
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

    /// The link path alone decides the unit and the files that can back
    /// it, in lookup order: a plain unit, an instance with its concrete
    /// file and its template's, and the names and places the rule refuses.
    #[test]
    fn user_unit_enablement_is_read_from_the_link_path() {
        /// The unit a link names and its candidate files, in lookup order.
        type Expected<'a> = Option<(&'a str, &'a [&'a str])>;
        let cases: &[(&str, Expected)] = &[
            (
                "/etc/systemd/user/default.target.wants/sync.service",
                Some(("sync.service", &["/etc/systemd/user/sync.service"])),
            ),
            (
                "/etc/systemd/user/timers.target.requires/backup.timer",
                Some(("backup.timer", &["/etc/systemd/user/backup.timer"])),
            ),
            (
                "/etc/systemd/user/default.target.wants/agent@work.service",
                Some((
                    "agent@work.service",
                    &[
                        "/etc/systemd/user/agent@work.service",
                        "/etc/systemd/user/agent@.service",
                    ],
                )),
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
            let got = UserUnitEnablement::from_link_path(path).map(|e| {
                let files: Vec<String> = e.candidate_files().map(str::to_owned).collect();
                (e.unit.as_str().to_owned(), files)
            });
            let expected = expected.map(|(u, files)| {
                (
                    u.to_owned(),
                    files.iter().map(|f| (*f).to_owned()).collect::<Vec<_>>(),
                )
            });
            assert_eq!(got, expected, "{path}");
        }
    }

    /// An instance loads from its concrete file whenever the section
    /// holds a row there, whatever that row's disposition or list, and
    /// from its template's otherwise; a plain unit always from its own.
    #[test]
    fn user_unit_file_prefers_the_concrete_instance_file() {
        use super::super::machine_state::{MachineStateMember, WithheldConfigEntry};
        const CONCRETE: &str = "/etc/systemd/user/agent@work.service";
        const TEMPLATE: &str = "/etc/systemd/user/agent@.service";
        let row = |path: &str, included: bool| ConfigFileEntry {
            path: path.into(),
            disposition: Disposition::from_bool(included),
            ..Default::default()
        };
        let instance = UserUnitEnablement::from_link_path(
            "/etc/systemd/user/default.target.wants/agent@work.service",
        )
        .expect("an instance link");
        let cases: &[(ConfigSection, &str, &str)] = &[
            (
                ConfigSection {
                    files: vec![row(TEMPLATE, true)],
                    ..Default::default()
                },
                TEMPLATE,
                "only the template: the template backs the instance",
            ),
            (
                ConfigSection {
                    files: vec![row(TEMPLATE, true), row(CONCRETE, true)],
                    ..Default::default()
                },
                CONCRETE,
                "both: the concrete file wins",
            ),
            (
                ConfigSection {
                    files: vec![row(TEMPLATE, true), row(CONCRETE, false)],
                    ..Default::default()
                },
                CONCRETE,
                "a concrete file excluded in refine still backs the instance",
            ),
            (
                ConfigSection {
                    files: vec![row(TEMPLATE, true)],
                    withheld: vec![WithheldConfigEntry {
                        path: CONCRETE.into(),
                        kind: ConfigFileKind::Unowned,
                        package: None,
                        member: MachineStateMember::PrivateKeyFile,
                        mode: None,
                        size: None,
                        aggregate: None,
                    }],
                },
                CONCRETE,
                "a withheld concrete file still backs the instance",
            ),
            (
                ConfigSection::default(),
                CONCRETE,
                "neither: the unit's own file",
            ),
        ];
        for (section, expected, why) in cases {
            assert_eq!(section.user_unit_file(&instance), *expected, "{why}");
        }
        let plain = UserUnitEnablement::from_link_path(
            "/etc/systemd/user/default.target.wants/sync.service",
        )
        .expect("a plain link");
        assert_eq!(
            ConfigSection::default().user_unit_file(&plain),
            "/etc/systemd/user/sync.service"
        );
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
