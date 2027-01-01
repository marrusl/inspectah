//! What every export says about the machine-state class: the provisioning
//! steps a deployed machine owes, the "Machine state" table and the export
//! notices. The same surfaces carry the one owed step that is not a
//! machine-state file: the kernel arguments the kargs file leaves out
//! because redaction replaced their values.
//!
//! Every surface is built here from the snapshot, so the audit report, the
//! HTML report, the Containerfile, the README, `x-export-warnings` and the scan's stderr
//! list the same steps in the same order. Notices are derived from each
//! row's member, never stored. All text is enum-owned, a path or a kernel
//! argument with its redacted value shown as `<value>`; no file content
//! reaches any surface.

use std::collections::BTreeMap;

use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::machine_state::{
    BaseRelease, MachineStateMember, MachineStateReason, OverrideLevel, ProvisioningNotice,
    ProvisioningStep,
};

use super::comment::escape_comment_text;
use super::configtree::{owed_kernel_arguments, unwritable_kernel_arguments};
use super::md_literal::{md_code, md_code_cell};
use crate::export_warning::ExportWarning;

/// The most bytes of a path the export header carries in a `warn`
/// override notice.
const NOTICE_PATH_MAX: usize = 200;

/// How a deployed machine gets a kernel argument the image leaves out.
const KARGS_INSTALL_STEP: &str = "bootc install to-disk --karg";

/// One machine-state row, from any of the snapshot's three class lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassRow<'a> {
    pub path: &'a str,
    pub member: MachineStateMember,
    /// The snapshot holds the file's content: a carriable member entry.
    pub content_captured: bool,
    /// An operator override carries it into the image.
    pub included: bool,
    /// The config entry's disposition, on a row that holds content; a
    /// withheld row has none.
    pub disposition: Option<&'a Disposition>,
    pub mode: Option<u32>,
    pub size: Option<u64>,
}

/// Every class row: each machine-state config path, each
/// `config.withheld` row and each `unmanaged_files.withheld` row, sorted
/// by path. A fleet path with several variants (spec § 6.9) is one row,
/// standing for its included variant when one is included, else its
/// first, so counts and notices name each path once.
pub fn class_rows(snap: &InspectionSnapshot) -> Vec<ClassRow<'_>> {
    let mut rows: Vec<ClassRow<'_>> = Vec::new();
    if let Some(config) = &snap.config {
        for entry in &config.files {
            if let Some(member) = entry.disposition.machine_state_member() {
                if let Some(row) = rows.iter_mut().find(|r| r.path == entry.path) {
                    if entry.disposition.is_included() {
                        row.included = true;
                        row.disposition = Some(&entry.disposition);
                    }
                    continue;
                }
                rows.push(ClassRow {
                    path: &entry.path,
                    member: MachineStateMember::Carriable(member),
                    content_captured: true,
                    included: entry.disposition.is_included(),
                    disposition: Some(&entry.disposition),
                    mode: None,
                    size: None,
                });
            }
        }
        rows.extend(config.withheld.iter().map(|w| ClassRow {
            path: &w.path,
            member: w.member,
            content_captured: false,
            included: false,
            disposition: None,
            mode: w.mode,
            size: w.size,
        }));
    }
    if let Some(unmanaged) = &snap.unmanaged_files {
        rows.extend(unmanaged.withheld.iter().map(|w| ClassRow {
            path: &w.path,
            member: w.member,
            content_captured: false,
            included: false,
            disposition: None,
            mode: w.mode,
            size: w.size,
        }));
    }
    rows.sort_by(|a, b| a.path.cmp(b.path));
    rows
}

/// The owed provisioning steps of the rows not overridden, deduplicated
/// by step, each with its paths, in [`ProvisioningStep`] declaration
/// order. Automatic and `None` notices are not steps, and an overridden
/// row owes nothing.
pub fn provisioning_steps(snap: &InspectionSnapshot) -> Vec<(ProvisioningStep, Vec<&str>)> {
    let base = base_release(snap);
    let mut steps: BTreeMap<ProvisioningStep, Vec<&str>> = BTreeMap::new();
    for row in class_rows(snap) {
        if row.included {
            continue;
        }
        if let ProvisioningNotice::Owed { step } = row.member.notice(base) {
            steps.entry(step).or_default().push(row.path);
        }
    }
    steps.into_iter().collect()
}

/// How many class rows left out of the image owe no step: recreated
/// without operator action, or needed by nothing.
pub fn automatic_count(snap: &InspectionSnapshot) -> usize {
    let base = base_release(snap);
    class_rows(snap)
        .iter()
        .filter(|r| {
            !r.included && !matches!(r.member.notice(base), ProvisioningNotice::Owed { .. })
        })
        .count()
}

/// The release of the base the Containerfile builds on, which some
/// members' notices depend on: read from the resolved target image, so a
/// `--base-image` override moves it. No target is not measured.
pub fn base_release(snap: &InspectionSnapshot) -> BaseRelease {
    BaseRelease::of_image(&snap.target_image.image_ref)
}

/// How many class rows the export leaves out.
pub fn left_out_count(snap: &InspectionSnapshot) -> usize {
    class_rows(snap).iter().filter(|r| !r.included).count()
}

/// The `notice` the export header and the scan's stderr carry when a
/// provisioning step is owed: a count of the class rows left out and the
/// steps, enum text only. None when nothing is owed: files recreated
/// without operator action need no notice.
pub fn left_out_notice(snap: &InspectionSnapshot) -> Option<ExportWarning> {
    let steps: Vec<&str> = provisioning_steps(snap)
        .iter()
        .map(|(step, _)| step.leading())
        .collect();
    if steps.is_empty() {
        return None;
    }
    let left_out = left_out_count(snap);
    let files = if left_out == 1 { "file" } else { "files" };
    Some(ExportWarning::notice(format!(
        "{left_out} machine-state {files} left out. At provisioning: {}.",
        steps.join(", ")
    )))
}

/// One `notice` per `warn` member an operator included: every machine
/// built from the image shares that identity. In a fleet a member that
/// names the machine is at `warn` whatever its own level (decision 37).
pub fn warn_override_notices(snap: &InspectionSnapshot) -> Vec<ExportWarning> {
    let fleet = snap.aggregate_meta.is_some();
    class_rows(snap)
        .iter()
        .filter(|r| {
            r.included
                && r.disposition
                    .map_or_else(|| r.member.override_level(), |d| d.level(fleet))
                    == OverrideLevel::Warn
        })
        .map(|r| {
            ExportWarning::notice(format!(
                "Host identity included in the image: {}",
                header_path(r.path)
            ))
        })
        .collect()
}

/// A path bound for the warnings header: control characters (a newline
/// would be header injection) become `?`, and it is cut to
/// [`NOTICE_PATH_MAX`] bytes on a character boundary, ending in `...`.
fn header_path(path: &str) -> String {
    const ELLIPSIS: &str = "...";
    let clean: String = path
        .chars()
        .map(|c| {
            if c.is_control() || !c.is_ascii() {
                '?'
            } else {
                c
            }
        })
        .collect();
    if clean.len() <= NOTICE_PATH_MAX {
        return clean;
    }
    format!("{}{ELLIPSIS}", &clean[..NOTICE_PATH_MAX - ELLIPSIS.len()])
}

/// The `notice` the export header and the scan's stderr carry when the
/// kargs file leaves out kernel arguments whose values were redacted: a
/// count and the install-time step, fixed text only. None when nothing
/// is owed.
pub fn owed_kernel_arguments_notice(snap: &InspectionSnapshot) -> Option<ExportWarning> {
    let owed = owed_kernel_arguments(snap).len();
    if owed == 0 {
        return None;
    }
    let args = if owed == 1 { "argument" } else { "arguments" };
    Some(ExportWarning::notice(format!(
        "{owed} kernel {args} left out: the value was redacted. At install time: \
         {KARGS_INSTALL_STEP}."
    )))
}

/// The `notice` the export header and the scan's stderr carry when the
/// kargs file leaves out kernel arguments no spelling can write beside
/// another ([`unwritable_kernel_arguments`]): a count and the catalog's
/// `unwritable_kernel_argument` sentence. None when there are none.
pub fn unwritable_kernel_arguments_notice(snap: &InspectionSnapshot) -> Option<ExportWarning> {
    let left_out = unwritable_kernel_arguments(snap);
    if left_out == 0 {
        return None;
    }
    let args = if left_out == 1 {
        "argument"
    } else {
        "arguments"
    };
    Some(ExportWarning::notice(format!(
        "{left_out} kernel {args} left out: {}",
        inspectah_core::catalog::sentence(&DefaultReason::UnwritableKernelArgument)
    )))
}

/// Every class notice the export header carries, in header order: the
/// left-out notice, the owed kernel arguments, the unwritable ones, then
/// one per `warn` override.
pub fn export_notices(snap: &InspectionSnapshot) -> Vec<ExportWarning> {
    left_out_notice(snap)
        .into_iter()
        .chain(owed_kernel_arguments_notice(snap))
        .chain(unwritable_kernel_arguments_notice(snap))
        .chain(warn_override_notices(snap))
        .collect()
}

/// The Containerfile's `Provisioning` section body: a note a person would
/// leave, with the steps and no paths (the audit report has the paths),
/// then each kernel argument owed at install time. Empty when nothing is
/// owed.
pub fn containerfile_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let steps = provisioning_steps(snap);
    let mut lines = Vec::new();
    if !steps.is_empty() {
        lines.push("# Not in the image: this host's identity. At provisioning:".to_string());
        lines.extend(
            steps
                .iter()
                .map(|(step, _)| format!("#   {}", escape_comment_text(step.short()))),
        );
    }
    let kargs = owed_kernel_arguments(snap);
    if !kargs.is_empty() {
        lines.push(
            "# Not in the image: kernel arguments whose values were redacted. Pass each at \
             install time, for example:"
                .to_string(),
        );
        lines.extend(kargs.iter().map(|karg| {
            format!(
                "#   {}",
                escape_comment_text(&format!("{KARGS_INSTALL_STEP} {karg}"))
            )
        }));
    }
    lines
}

/// The heading of what a deployed machine owes, in every report.
pub const PROVISIONING_TITLE: &str = "Provisioning steps";

/// Shown above the steps of the files left out.
const STEPS_LEAD: &str = "These files belong to this host, so the image leaves them out. Run \
                          each step when you deploy a machine from the image:";

/// What the audit report, the README and the HTML report say a deployed
/// machine owes, before each writes it in its own markup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisioningReport<'a> {
    /// The steps and the paths each covers, under [`STEPS_LEAD`].
    pub steps: Vec<(ProvisioningStep, Vec<&'a str>)>,
    pub steps_lead: &'static str,
    /// Each kernel argument owed at install time, under its lead, whose
    /// backticks mark a command.
    pub kernel_arguments: Vec<String>,
    pub kernel_arguments_lead: String,
    /// The count of files recreated without a step, when a step is owed.
    pub automatic: Option<String>,
}

/// None when no step is owed.
pub fn provisioning_report(snap: &InspectionSnapshot) -> Option<ProvisioningReport<'_>> {
    let steps = provisioning_steps(snap);
    let kernel_arguments = owed_kernel_arguments(snap);
    if steps.is_empty() && kernel_arguments.is_empty() {
        return None;
    }
    let count = automatic_count(snap);
    let files = if count == 1 { "file is" } else { "files are" };
    let automatic = (!steps.is_empty() && count > 0)
        .then(|| format!("{count} other machine-state {files} recreated without operator action."));
    Some(ProvisioningReport {
        steps,
        steps_lead: STEPS_LEAD,
        kernel_arguments,
        kernel_arguments_lead: format!(
            "These kernel arguments had their values redacted, so the image's kernel arguments \
             file leaves them out. Pass each with its real value at install time, for example \
             with {}:",
            md_code(KARGS_INSTALL_STEP)
        ),
        automatic,
    })
}

/// The `## Provisioning steps` section the audit report and the README
/// carry: one bullet per step with the paths it covers, then each kernel
/// argument owed at install time, then the count of files recreated
/// without a step. Empty when no step is owed.
pub fn provisioning_markdown(snap: &InspectionSnapshot) -> Vec<String> {
    let Some(report) = provisioning_report(snap) else {
        return Vec::new();
    };
    let mut lines = vec![format!("## {PROVISIONING_TITLE}"), String::new()];
    if !report.steps.is_empty() {
        lines.push(report.steps_lead.to_string());
        lines.push(String::new());
        for (step, paths) in &report.steps {
            let paths: Vec<String> = paths.iter().map(|p| md_code(p)).collect();
            lines.push(format!(
                "- {}: {}",
                md_code(step.command()),
                paths.join(", ")
            ));
        }
        lines.push(String::new());
    }
    if !report.kernel_arguments.is_empty() {
        lines.push(report.kernel_arguments_lead);
        lines.push(String::new());
        lines.extend(
            report
                .kernel_arguments
                .iter()
                .map(|karg| format!("- {}", md_code(karg))),
        );
        lines.push(String::new());
    }
    if let Some(automatic) = report.automatic {
        lines.push(automatic);
        lines.push(String::new());
    }
    lines
}

/// The heading of the table of class rows, in both reports.
pub const TABLE_TITLE: &str = "Machine state";

/// The columns of that table.
pub const TABLE_COLUMNS: [&str; 4] = ["Path", "Reason", "Notice", "File"];

/// One row of the "Machine state" table: the host's path, which each
/// report escapes its own way, and fixed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRow<'a> {
    pub path: &'a str,
    pub reason: &'static str,
    pub notice: String,
    /// For a row whose content the snapshot does not hold, its mode and size.
    pub file: String,
}

/// The "Machine state" table: every class row with its reason and notice.
pub fn table_rows(snap: &InspectionSnapshot) -> Vec<TableRow<'_>> {
    let base = base_release(snap);
    class_rows(snap)
        .into_iter()
        .map(|row| {
            let reason = match row.member.reason() {
                MachineStateReason::HostIdentity => "host identity",
                MachineStateReason::HostCredential => "host credential",
                MachineStateReason::Generated => "generated",
            };
            let notice = if row.included {
                "included in the image by override".to_string()
            } else {
                notice_text(row.member.notice(base))
            };
            let file = if row.content_captured {
                "contents captured".to_string()
            } else {
                let mode = row
                    .mode
                    .map_or("mode unknown".to_string(), |m| format!("mode {m:04o}"));
                let size = row
                    .size
                    .map_or("size unknown".to_string(), |s| format!("{s} bytes"));
                format!("{mode}, {size}, contents not captured")
            };
            TableRow {
                path: row.path,
                reason,
                notice,
                file,
            }
        })
        .collect()
}

/// The audit report's "Machine state" table under Configuration.
pub fn audit_table(snap: &InspectionSnapshot) -> Vec<String> {
    let rows = table_rows(snap);
    if rows.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        format!("#### {TABLE_TITLE} ({})", rows.len()),
        String::new(),
        format!("| {} |", TABLE_COLUMNS.join(" | ")),
        "|------|--------|--------|------|".to_string(),
    ];
    lines.extend(rows.iter().map(|row| {
        format!(
            "| {} | {} | {} | {} |",
            md_code_cell(row.path),
            row.reason,
            row.notice,
            row.file
        )
    }));
    lines.push(String::new());
    lines
}

/// A notice as one line of prose.
pub fn notice_text(notice: ProvisioningNotice) -> String {
    use inspectah_core::types::machine_state::RecreatedBy;
    match notice {
        ProvisioningNotice::Owed { step } => format!("at provisioning: {}", step.command()),
        ProvisioningNotice::Automatic {
            by: RecreatedBy::FirstBoot,
        } => "recreated at first boot".to_string(),
        ProvisioningNotice::Automatic {
            by: RecreatedBy::Provisioning,
        } => "set at provisioning by the installer, cloud-init or DHCP".to_string(),
        ProvisioningNotice::Automatic {
            by: RecreatedBy::CarriedSetting,
        } => "rewritten from a setting the image carries".to_string(),
        ProvisioningNotice::Automatic {
            by: RecreatedBy::FirmwareUuid,
        } => "derived from each machine's firmware UUID".to_string(),
        ProvisioningNotice::None => "not needed in the image".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
    use inspectah_core::types::machine_state::{CarriableMember, WithheldConfigEntry};

    fn withheld(path: &str, member: MachineStateMember) -> WithheldConfigEntry {
        WithheldConfigEntry {
            path: path.into(),
            kind: ConfigFileKind::Unowned,
            package: None,
            member,
            mode: Some(0o600),
            size: Some(82),
            aggregate: None,
        }
    }

    fn snap() -> InspectionSnapshot {
        InspectionSnapshot {
            config: Some(ConfigSection {
                files: vec![ConfigFileEntry {
                    path: "/etc/iscsi/initiatorname.iscsi".into(),
                    disposition: Disposition::decided(
                        false,
                        Some(DefaultReason::MachineState {
                            member: CarriableMember::IscsiInitiatorName,
                        }),
                    ),
                    ..Default::default()
                }],
                withheld: vec![
                    withheld("/etc/krb5.keytab", MachineStateMember::KerberosKeytab),
                    withheld("/etc/krb5.keytab.ad", MachineStateMember::KerberosKeytab),
                    withheld(
                        "/etc/insights-client/machine-id",
                        MachineStateMember::InsightsState,
                    ),
                    withheld("/etc/machine-id", MachineStateMember::MachineId),
                ],
            }),
            ..InspectionSnapshot::new()
        }
    }

    #[test]
    fn steps_are_deduplicated_in_declaration_order() {
        let snap = snap();
        let steps = provisioning_steps(&snap);
        assert_eq!(
            steps,
            vec![
                (
                    ProvisioningStep::RealmJoin,
                    vec!["/etc/krb5.keytab", "/etc/krb5.keytab.ad"]
                ),
                (
                    ProvisioningStep::InsightsRegister,
                    vec!["/etc/insights-client/machine-id"]
                ),
            ]
        );
        assert_eq!(automatic_count(&snap), 2);
        assert_eq!(left_out_count(&snap), 5);
        assert_eq!(
            left_out_notice(&snap)
                .unwrap()
                .text()
                .expect("a text entry"),
            "5 machine-state files left out. At provisioning: realm join, insights-client \
             --register."
        );
        assert_eq!(
            containerfile_lines(&snap),
            vec![
                "# Not in the image: this host's identity. At provisioning:",
                "#   realm join (or ipa-client-install, adcli join)",
                "#   insights-client --register (or rhc connect)",
            ]
        );
    }

    #[test]
    fn an_overridden_warn_row_owes_nothing_and_says_so() {
        let mut snap = snap();
        let entry = &mut snap.config.as_mut().unwrap().files[0];
        entry.disposition = entry.disposition.with_edit(true);
        assert_eq!(left_out_count(&snap), 4);
        let notices = warn_override_notices(&snap);
        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices[0].text().expect("a text entry"),
            "Host identity included in the image: /etc/iscsi/initiatorname.iscsi"
        );
    }

    /// A kernel argument whose value was redacted is owed at install time
    /// on every surface the machine-state steps reach, alone or beside
    /// them, by its name with the value shown as `<value>`.
    #[test]
    fn a_redacted_kernel_argument_is_an_owed_step_everywhere() {
        use inspectah_core::types::kernelboot::KernelBootSection;
        let with_cmdline = |mut snap: InspectionSnapshot| {
            let cmdline = "ro nosmt=force rd.iscsi.password=REDACTED_PASSWORD_1";
            let (argument_tallies, argument_order) =
                crate::defaults::host_argument_rows(cmdline, "web01");
            snap.kernel_boot = Some(KernelBootSection {
                cmdline: cmdline.into(),
                argument_tallies,
                argument_order,
                ..Default::default()
            });
            snap
        };
        let owed_line = "#   bootc install to-disk --karg rd.iscsi.password=<value>";
        let notice = "1 kernel argument left out: the value was redacted. At install time: \
                      bootc install to-disk --karg.";

        // Alone: the section exists for the kernel argument only.
        let alone = with_cmdline(InspectionSnapshot::new());
        let md = provisioning_markdown(&alone).join("\n");
        assert!(md.starts_with("## Provisioning steps"), "{md}");
        assert!(md.contains("- `rd.iscsi.password=<value>`"), "{md}");
        assert!(!md.contains("These files belong to this host"), "{md}");
        assert!(!md.contains("REDACTED"), "{md}");
        let cf = containerfile_lines(&alone);
        assert_eq!(cf.len(), 2, "{cf:?}");
        assert_eq!(cf[1], owed_line);
        let notices: Vec<String> = export_notices(&alone)
            .iter()
            .map(|n| n.text().expect("a text entry").to_owned())
            .collect();
        assert_eq!(notices, vec![notice.to_owned()]);

        // Beside the machine-state steps: both, machine state first.
        let both = with_cmdline(snap());
        let md = provisioning_markdown(&both).join("\n");
        let realm = md.find("realm join").expect("the realm step");
        let karg = md.find("rd.iscsi.password=<value>").expect("the karg");
        assert!(realm < karg, "{md}");
        assert!(md.contains("recreated without operator action"), "{md}");
        let cf = containerfile_lines(&both);
        assert_eq!(cf.last().map(String::as_str), Some(owed_line), "{cf:?}");
        let notices: Vec<String> = export_notices(&both)
            .iter()
            .map(|n| n.text().expect("a text entry").to_owned())
            .collect();
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert_eq!(notices[1], notice);
    }

    const RHEL9_BASE: &str = "registry.redhat.io/rhel9/rhel-bootc:9.8";
    const RHEL10_BASE: &str = "registry.redhat.io/rhel10/rhel-bootc:10.2";

    /// The snapshot of [`snap`] scanned on RHEL `version_id` with `target`
    /// as the Containerfile's base, and `/etc/nvme/hostnqn` left out.
    fn snap_with_nvme(version_id: &str, target: &str) -> InspectionSnapshot {
        let mut snap = snap();
        snap.os_release = Some(inspectah_core::types::os::OsRelease {
            id: "rhel".into(),
            version_id: version_id.into(),
            ..Default::default()
        });
        snap.target_image = inspectah_core::baseline::TargetImageIdentity {
            image_ref: target.into(),
            strategy: inspectah_core::baseline::ResolutionStrategy::OsRelease,
        };
        snap.config.as_mut().unwrap().files.push(ConfigFileEntry {
            path: "/etc/nvme/hostnqn".into(),
            disposition: Disposition::decided(
                false,
                Some(DefaultReason::MachineState {
                    member: CarriableMember::NvmeHostId,
                }),
            ),
            ..Default::default()
        });
        snap
    }

    fn table_row(snap: &InspectionSnapshot, path: &str) -> String {
        let table = audit_table(snap);
        table
            .iter()
            .find(|l| l.contains(path))
            .unwrap_or_else(|| panic!("{path}: {table:?}"))
            .clone()
    }

    /// Nothing gives a machine built from the RHEL 9 bootc base its own
    /// NVMe host id, so a RHEL 9 host owes the step on every surface and
    /// the count of files recreated without operator action leaves it out.
    #[test]
    fn the_nvme_host_id_is_an_owed_step_on_rhel_9() {
        let snap = snap_with_nvme("9.8", RHEL9_BASE);
        let nvme = table_row(&snap, "/etc/nvme/hostnqn");
        assert!(
            nvme.contains("at provisioning: nvme gen-hostnqn > /etc/nvme/hostnqn"),
            "{nvme}"
        );
        assert!(!nvme.contains("first boot"), "{nvme}");
        assert!(!nvme.contains('\u{2014}'), "{nvme}");
        let steps = provisioning_steps(&snap);
        assert_eq!(
            steps.last(),
            Some(&(
                ProvisioningStep::RegenerateNvmeHostId,
                vec!["/etc/nvme/hostnqn"]
            ))
        );
        // The IQN and machine-id only: the NVMe file is owed.
        assert_eq!(automatic_count(&snap), 2);
        let md = provisioning_markdown(&snap).join("\n");
        assert!(
            md.contains("2 other machine-state files are recreated without operator action."),
            "{md}"
        );
        assert!(
            md.contains(&format!(
                "- `{}`: `/etc/nvme/hostnqn`",
                ProvisioningStep::RegenerateNvmeHostId.command()
            )),
            "{md}"
        );
        assert!(md.contains("rd.nvmf.hostnqn="), "{md}");
        let cf = containerfile_lines(&snap);
        assert!(
            cf.iter().any(|l| l.contains("nvme gen-hostnqn")
                && l.contains("/etc/nvme/hostid")
                && l.contains("rd.nvmf.hostid=")),
            "{cf:?}"
        );
        let notice = left_out_notice(&snap).unwrap();
        assert!(
            notice.text().expect("a text entry").ends_with(
                "insights-client --register, nvme gen-hostnqn > /etc/nvme/hostnqn and its UUID \
                 to /etc/nvme/hostid."
            ),
            "{}",
            notice
        );
        assert!(table_row(&snap, "/etc/machine-id").contains("recreated at first boot"));
    }

    /// RHEL 10 derives the NVMe host id from each machine's firmware, so
    /// nothing is owed for it and it counts as recreated.
    #[test]
    fn the_nvme_host_id_is_automatic_on_rhel_10() {
        let snap = snap_with_nvme("10.2", RHEL10_BASE);
        assert_nvme_automatic(&snap);
    }

    /// The release comes from the base the Containerfile builds on, not
    /// the scanned host: `--base-image` moves it either way.
    #[test]
    fn the_nvme_host_id_follows_the_target_base_not_the_host() {
        assert_nvme_automatic(&snap_with_nvme("9.8", RHEL10_BASE));
        assert_nvme_owed(&snap_with_nvme("10.2", RHEL9_BASE));
    }

    /// A base whose release cannot be read from its reference owes the
    /// step whatever the host runs.
    #[test]
    fn the_nvme_host_id_is_owed_on_an_unknown_target() {
        for target in [
            "quay.io/example/derived:latest",
            "quay.io/example/derived@sha256:0123456789abcdef",
        ] {
            assert_nvme_owed(&snap_with_nvme("10.2", target));
        }
    }

    fn assert_nvme_owed(snap: &InspectionSnapshot) {
        assert!(
            provisioning_steps(snap)
                .iter()
                .any(|(step, _)| *step == ProvisioningStep::RegenerateNvmeHostId),
            "{:?}",
            snap.target_image
        );
        assert_eq!(automatic_count(snap), 2, "{:?}", snap.target_image);
    }

    fn assert_nvme_automatic(snap: &InspectionSnapshot) {
        let nvme = table_row(snap, "/etc/nvme/hostnqn");
        assert!(
            nvme.contains("derived from each machine's firmware UUID"),
            "{nvme}"
        );
        assert!(
            provisioning_steps(snap)
                .iter()
                .all(|(step, _)| *step != ProvisioningStep::RegenerateNvmeHostId)
        );
        assert_eq!(automatic_count(snap), 3, "{:?}", snap.target_image);
    }

    #[test]
    fn nothing_owed_and_nothing_left_out_writes_nothing() {
        let snap = InspectionSnapshot::new();
        assert!(provisioning_markdown(&snap).is_empty());
        assert!(containerfile_lines(&snap).is_empty());
        assert!(export_notices(&snap).is_empty());
        assert!(audit_table(&snap).is_empty());
    }
}
