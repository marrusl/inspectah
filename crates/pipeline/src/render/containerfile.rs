//! Containerfile renderer — produces a Containerfile from an InspectionSnapshot.
//!
//! Section order:
//! 1. FROM, system accounts, repos + GPG + modules + packages (dnf install
//!    -y), then the accounts' sysusers.d declarations
//! 2. Services (enable/disable)
//! 3. Firewall zones
//! 4. Scheduled tasks (timer COPYs)
//! 5. Config files (COPY per top-level dir)
//! 6. Non-RPM software
//! 7. Containers (quadlet COPYs)
//! 8. Users
//! 9. Kernel/boot (kargs.d, tuned activation)
//! 10. Security & Access Control (SELinux, FIPS, PAM, audit)
//! 11. Network (routes, hosts, proxy)
//! 12. Secrets comments
//!     12b. /var directory provisioning (tmpfiles.d; create-only lines for
//!     directories whose ownership the scan could not read)
//! 13. Epilogue (tmpfiles, RUN bootc container lint)

use inspectah_core::aggregate::notices::AccountNamespace;
use inspectah_core::baseline::{BaselineData, ResolutionStrategy};
use inspectah_core::ownership_recorder::CARRIED_ROOTS;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::completeness::{Completeness, InspectorId};
use inspectah_core::types::group_render::{OperatorIncludes, RenderContext};
use inspectah_core::types::os::SystemType;
use inspectah_core::types::redaction::RedactionKind;
use inspectah_core::types::repo::{LookupFailure, RepoAttribution, parse_repo_sections};
use inspectah_core::types::rpm::{PackageEntry, RepoFile, RpmSection};
use inspectah_core::types::selinux::{ModuleOrigin, is_boolean_name, is_module_name};
use inspectah_core::types::units::UnitAction;
use inspectah_core::types::verified_upload::VerifiedUploads;

use inspectah_core::types::group_render::{DegradationReason, GroupRenderState};

use super::comment::escape_comment_text;
use super::configtree::{
    Destination, ETC_UNIT_DIR, KARGS_PATH, StagedFileKind, StagedWrites, UnstagedWhy, is_staged,
    staged_count, staged_unit_file, staged_writes, unstaged_files, validate_path,
};
use super::fleet_notices::AccountComment;
use super::language_packages;
use super::not_carried::{NOT_CARRIED_REASON, named_unit_owners, not_carried_packages};
use super::ownership::{
    BlockEntry, Namespace, NoticeRow, NumericGuard, NumericVia, OwnershipPlan, PlannedKind,
    Subject, SystemAccount, SysusersOverride, VarLine, VarLineKind,
};
use super::repoless::PackageRoute;
use super::safety::{
    BareWord, CopyToken, ExportPath, double_quoted_word_refusal, is_shell_operand,
    is_valid_tuned_profile, operand_refusal, sanitize_shell_value, shell_operand_refusal,
    shell_word,
};
use super::unit_plan::{
    GeneratedSource, OmissionReason, declined_line, generated_unit_name, is_package_installable,
    manual_follow_up_line, plan_units, systemctl_lines, unit_state_lines,
};
use super::users::{ContainerfileUserPlan, CreationStep};
use super::var_dirs::{EffectiveBacking, UnresolvedReason, VarDirOutcome, effective_var_backing};

/// Human-readable label for a `DegradationReason`.
fn degradation_reason_label(reason: &DegradationReason) -> &'static str {
    match reason {
        DegradationReason::MemberExcluded => "member excluded",
        DegradationReason::MemberOverridden => "member overridden",
        DegradationReason::MultilibConflict => "multilib conflict",
        DegradationReason::MemberMissing => "member not installed",
        DegradationReason::MembershipUnverified => "membership not verified",
    }
}

/// Emit a section header + body only when the body is non-empty.
///
/// This is the **sole** place that produces `# === ... ===` banners.
/// Individual section functions compute their body lines and pass them
/// through here — they never format the banner themselves.  This makes
/// it structurally impossible to emit an empty section header.
///
/// A trailing blank line is appended automatically after the body.
pub(crate) fn section(header: &str, body: Vec<String>) -> Vec<String> {
    if body.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![format!("# === {} ===", header)];
    lines.extend(body);
    lines.push(String::new());
    lines
}

/// Render the Containerfile content from a snapshot.
///
/// When `materialized_roots` is provided, COPY lines are derived from the
/// directories the config tree actually wrote — guaranteeing the
/// Containerfile and config tree describe the same system. When `None`,
/// roots are computed from the snapshot (standalone rendering without
/// prior materialization).
pub fn render_containerfile(
    snap: &InspectionSnapshot,
    materialized_roots: Option<&[String]>,
    render_ctx: Option<&RenderContext>,
) -> String {
    render_containerfile_inner(snap, materialized_roots, None, render_ctx)
}

pub fn render_containerfile_with_originals(
    snap: &InspectionSnapshot,
    materialized_roots: Option<&[String]>,
    original_includes: &std::collections::HashMap<String, bool>,
    render_ctx: Option<&RenderContext>,
) -> String {
    render_containerfile_inner(
        snap,
        materialized_roots,
        Some(original_includes),
        render_ctx,
    )
}

fn render_containerfile_inner(
    snap: &InspectionSnapshot,
    materialized_roots: Option<&[String]>,
    original_includes: Option<&std::collections::HashMap<String, bool>>,
    render_ctx: Option<&RenderContext>,
) -> String {
    let base = base_image_from_snapshot(snap);
    let base_str = base.as_deref().unwrap_or("");
    let mut lines: Vec<String> = Vec::new();
    // The uploads this render proved: the only evidence that an upload
    // installs, for every section that asks what the image installs.
    let no_uploads = VerifiedUploads::new();
    let uploads = render_ctx.map_or(&no_uploads, |c| &c.verified_uploads);

    // Subscription mount instructions — show before any other build content
    if snap.preserved_subscription {
        lines.push("# === RHEL Subscription ===".into());
        lines.push("# This build requires RHEL entitlement certificates for repo access.".into());
        lines.push("# Build with:".into());
        lines.push("#   podman build \\".into());
        lines.push(
            "#     -v ./subscription/entitlement:/run/secrets/etc-pki-entitlement:z \\".into(),
        );
        lines.push("#     -v ./subscription/rhsm:/run/secrets/rhsm:z \\".into());
        lines.push("#     -v ./subscription/redhat.repo:/run/secrets/redhat.repo:z \\".into());
        lines.push("#     -f Containerfile .".into());
        lines.push("#".into());
        lines.push("# Or use: inspectah build <tarball> -t <name:tag>".into());
        lines.push(String::new());
    }

    // Completeness warning — surface before any build instructions
    let affected_ids: Vec<_> = match &snap.completeness {
        Completeness::Partial {
            degraded_sections, ..
        } => degraded_sections.clone(),
        Completeness::Incomplete {
            failed_sections,
            degraded_sections,
            ..
        } => {
            let mut ids = failed_sections.clone();
            ids.extend(degraded_sections.iter().copied());
            ids
        }
        Completeness::Complete => vec![],
    };
    if !affected_ids.is_empty() {
        let section_names: Vec<String> = affected_ids
            .iter()
            .map(|id| format!("{:?}", id).to_lowercase())
            .collect();
        lines.push(
            "# WARNING: This Containerfile was generated from an incomplete inspection.".into(),
        );
        lines.push(format!(
            "# The following inspector sections may be missing or degraded: {}",
            section_names.join(", ")
        ));
        lines.push("# Review the audit report for details before building.".into());
        lines.push(String::new());
    }

    // 1. FROM, the system accounts carried files need (in a fleet with
    //    image delivery, every account the build creates: convergence
    //    spec § 6.10), then the packages (repos + GPG + modules + groups
    //    + packages) and the sysusers.d declarations of those accounts
    //    (spec § 5.3).
    let ownership = OwnershipPlan::from_snapshot(snap, uploads);
    let users = ContainerfileUserPlan::from_snapshot(snap, uploads);
    let base_image_overridden = snap
        .target_image
        .as_ref()
        .is_some_and(|t| t.strategy == ResolutionStrategy::CliOverride);
    lines.extend(from_lines(
        base.as_deref(),
        snap.baseline.as_ref(),
        base_image_overridden,
    ));
    lines.extend(accounts_section_lines(
        &ownership,
        &users,
        &super::fleet_notices::account_comments(snap),
    ));
    lines.extend(packages_section_lines(snap, original_includes, render_ctx));
    // The carried directories, after the packages so none of theirs is
    // claimed, and before the first COPY that writes into one (§ 5.3).
    lines.extend(directory_section_lines(&ownership));
    lines.extend(sysusers_section_lines(&ownership));

    // bootc label for ostree-desktops base images
    if matches!(snap.system_type, SystemType::RpmOstree | SystemType::Bootc)
        && base_str.contains("fedora-ostree-desktops")
    {
        lines.push("# ostree-desktops images may need bootc label for compatibility".into());
        lines.push("LABEL containers.bootc 1".into());
        lines.push(String::new());
    }

    // 2. Unit drop-ins and full shadows. The unit state section follows
    //    the Configuration Files section (§ 10.7), so the units notice is
    //    written before each of the two.
    let units_degraded = is_degraded(&snap.completeness, InspectorId::Units);
    if units_degraded {
        lines.push(UNITS_DEGRADED_FIXME.into());
    }
    lines.extend(drop_ins_section_lines(snap));

    // 4. Scheduled tasks
    if is_degraded(&snap.completeness, InspectorId::ScheduledTasks) {
        lines.push(
            "# FIXME: scheduled_tasks data may be incomplete (inspector returned degraded)".into(),
        );
    }
    lines.extend(scheduled_tasks_section_lines(snap, uploads));

    // 5. Config files
    if is_degraded(&snap.completeness, InspectorId::Config) {
        lines.push("# FIXME: config data may be incomplete (inspector returned degraded)".into());
    }
    lines.extend(config_section_lines(snap, materialized_roots));

    // 5b. Unit state: after every COPY that can stage a file for a
    //     collected unit (drop-ins and shadows, the config tree), so each
    //     command acts on the file the image loads (§ 10.7).
    if units_degraded {
        lines.push(UNITS_DEGRADED_FIXME.into());
    }
    lines.extend(unit_state_section_lines(snap, uploads));

    // 6. Non-RPM software
    if is_degraded(&snap.completeness, InspectorId::NonRpmSoftware) {
        lines.push(
            "# FIXME: non_rpm_software data may be incomplete (inspector returned degraded)".into(),
        );
    }
    lines.extend(non_rpm_section_lines(snap));

    // 7. Containers
    if is_degraded(&snap.completeness, InspectorId::Containers) {
        lines.push(
            "# FIXME: containers data may be incomplete (inspector returned degraded)".into(),
        );
    }
    lines.extend(containers_section_lines(snap, uploads));

    // 7b. Compose stacks (reference-only comment block)
    lines.extend(compose_comment_lines(snap));

    // 8. Users
    if is_degraded(&snap.completeness, InspectorId::UsersGroups) {
        lines.push(
            "# FIXME: users_groups data may be incomplete (inspector returned degraded)".into(),
        );
    }
    lines.extend(super::users::render_containerfile_users(snap, uploads));

    // 8b. Ownership: after every COPY and every account the image gets,
    //     so each `chown` names an account that exists (spec § 5.3).
    lines.extend(ownership_section_lines(&ownership));

    // 9. Kernel/boot
    if is_degraded(&snap.completeness, InspectorId::KernelBoot) {
        lines.push(
            "# FIXME: kernel_boot data may be incomplete (inspector returned degraded)".into(),
        );
    }
    lines.extend(kernel_boot_section_lines(snap));

    // 10. Security & Access Control
    if is_degraded(&snap.completeness, InspectorId::Selinux) {
        lines.push("# FIXME: selinux data may be incomplete (inspector returned degraded)".into());
    }
    lines.extend(selinux_section_lines(snap));

    // 11. Network. Firewall zones get no section of their own: they are
    //     config files, carried by the configuration COPY.
    if is_degraded(&snap.completeness, InspectorId::Network) {
        lines.push("# FIXME: network data may be incomplete (inspector returned degraded)".into());
    }
    lines.extend(network_section_lines(snap));

    // 12. Secrets comments
    lines.extend(secrets_comment_lines(snap));

    // 12b. /var directory provisioning (tmpfiles.d)
    let tmpfiles_staged = var_conf(snap, &ownership, uploads).is_some();
    lines.extend(var_dir_section_lines(
        snap,
        &ownership,
        tmpfiles_staged,
        uploads,
    ));

    // 13. Epilogue
    lines.extend(tmpfiles_lines());
    lines.extend(validate_lines());

    super::comment::join_lines(&lines)
}

/// Check whether a specific inspector section is degraded (not failed).
fn is_degraded(completeness: &Completeness, id: InspectorId) -> bool {
    match completeness {
        Completeness::Partial {
            degraded_sections, ..
        } => degraded_sections.contains(&id),
        Completeness::Incomplete {
            degraded_sections, ..
        } => degraded_sections.contains(&id),
        Completeness::Complete => false,
    }
}

/// Returns the base image reference from the snapshot, if determinable.
///
/// Uses `target_image.image_ref` (normalized ref from resolution).
/// Returns `None` when unavailable — callers render a comment.
pub fn base_image_from_snapshot(snap: &InspectionSnapshot) -> Option<String> {
    snap.target_image.as_ref().map(|ti| ti.image_ref.clone())
}

// --- Packages section ---

fn canonical_package_id(name: &str, arch: &str) -> String {
    format!("{name}.{arch}")
}

fn install_name_for_package(
    pkg: &PackageEntry,
    duplicate_name_counts: &std::collections::HashMap<String, usize>,
) -> String {
    if duplicate_name_counts
        .get(&pkg.name)
        .copied()
        .unwrap_or_default()
        > 1
        && !pkg.arch.is_empty()
    {
        canonical_package_id(&pkg.name, &pkg.arch)
    } else {
        pkg.name.clone()
    }
}

/// Section id prefix of the CodeReady Builder repository, lowercased.
const CRB_ID_PREFIX: &str = "codeready-builder-";

/// Infixes that mark a CRB section as a debuginfo or source mirror rather
/// than the binary repo EPEL packages resolve against.
const CRB_ID_EXCLUDED_INFIXES: [&str; 2] = ["-debug-", "-source-"];

/// Why the CRB flags are there, said once per Containerfile.
const CRB_BANNER: &str = "# CRB was enabled on the source host; EPEL packages may depend on it.";

/// The CRB section ids this export carries enabled, as the host wrote them.
///
/// The set is keyed on the exact spelling, not on `RepoId`, whose
/// equality folds ASCII case: dnf treats `codeready-builder-site` and
/// `codeready-builder-SITE` as two repos, so each gets its own flag.
///
/// `--enablerepo` takes an id verbatim: nothing here reconstructs one from
/// a prefix. That is also why no `$(arch)` can reach a `RUN` line -- an id
/// containing it fails `sanitize_shell_value`, which rejects `$`, `(` and
/// `)`, so the property is the filter's rather than a separate check's.
fn crb_ids(rpm: &RpmSection) -> Vec<String> {
    let mut ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for file in rpm
        .repo_files
        .iter()
        .filter(|f| f.disposition.is_included())
    {
        for sec in parse_repo_sections(&file.content) {
            let lower = sec.id.as_str().to_ascii_lowercase();
            if sec.enabled
                && lower.starts_with(CRB_ID_PREFIX)
                && !CRB_ID_EXCLUDED_INFIXES.iter().any(|m| lower.contains(m))
                && sanitize_shell_value(sec.id.as_str()).is_some()
            {
                ids.insert(sec.id.as_str().to_owned());
            }
        }
    }
    ids.into_iter().collect()
}

/// The `--enablerepo` flags and one-time banner that CRB adds to the
/// package, group, module-stream, repo-enabling and disabled-repo
/// transactions.
///
/// Those five ask for it by name (the disabled-repo one through
/// [`CrbFlags::with_repos`]). § 3.1's `RUN dnf install -y
/// policycoreutils-python-utils` at the head of the SELinux block does
/// not, and cannot: it is a `const` in `selinux.rs` that nothing here
/// rewrites. Scoping by call site rather than by sweeping `dnf install`
/// lines is what keeps that exclusion from regressing when a later
/// transaction is added.
struct CrbFlags {
    /// Appended straight after the `dnf` subcommand; empty when no CRB
    /// section is carried.
    flags: String,
    banner_pending: bool,
}

impl CrbFlags {
    fn new(rpm: &RpmSection) -> CrbFlags {
        let ids = crb_ids(rpm);
        CrbFlags {
            flags: ids
                .iter()
                .map(|id| format!(" --enablerepo={id}"))
                .collect::<String>(),
            banner_pending: !ids.is_empty(),
        }
    }

    /// These flags plus `--enablerepo=<id>` for each of `ids`, for a
    /// transaction that also needs repos the source host kept disabled.
    /// The banner stays with `self`. Every id must already have passed
    /// `sanitize_shell_value`.
    fn with_repos<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> CrbFlags {
        CrbFlags {
            flags: ids.into_iter().fold(self.flags.clone(), |flags, id| {
                format!("{flags} --enablerepo={id}")
            }),
            banner_pending: false,
        }
    }

    /// The banner, for the first transaction that asks.
    fn banner(&mut self) -> Option<String> {
        if !self.banner_pending {
            return None;
        }
        self.banner_pending = false;
        Some(CRB_BANNER.to_string())
    }
}

/// A `RUN dnf install -y` transaction over `names`, with the cleanup tail
/// every install block in this file carries.
fn dnf_install_lines(names: &[&str], crb: &CrbFlags) -> Vec<String> {
    dnf_install_with_local_lines(names, &[], crb)
}

/// [`dnf_install_lines`] that also installs RPM files the build copied to
/// `/tmp/`, in the same transaction, and removes them after.
fn dnf_install_with_local_lines(
    names: &[&str],
    local: &[&inspectah_core::rpm_filename::StagedName],
    crb: &CrbFlags,
) -> Vec<String> {
    let mut body = vec![format!("RUN dnf install -y{} \\", crb.flags)];
    for name in names {
        body.push(format!("    {} \\", name));
    }
    for rpm in local {
        body.push(format!("    /tmp/{} \\", rpm.as_str()));
    }
    if !local.is_empty() {
        let paths: Vec<String> = local
            .iter()
            .map(|rpm| format!("/tmp/{}", rpm.as_str()))
            .collect();
        body.push(format!("    && rm {} \\", paths.join(" ")));
    }
    body.push("    && dnf clean all \\".into());
    body.push("    && rm -rf \\".into());
    body.push("        /var/cache/dnf \\".into());
    body.push("        /var/lib/dnf/history* \\".into());
    body.push("        /var/log/dnf* \\".into());
    body.push("        /var/log/hawkey.log \\".into());
    body.push("        /var/log/rhsm".into());
    body
}

/// Upstream "latest" RPM URLs for release packages whose project
/// publishes one. Advice on a `#` line only: it reaches the network,
/// which installing from the copied definition does not have to.
const RELEASE_PERMALINKS: &[(&str, &str)] = &[(
    "epel-release",
    "https://dl.fedoraproject.org/pub/epel/epel-release-latest-{major}.noarch.rpm",
)];

/// What a permalink substitutes the host's OS major version into.
const OS_MAJOR_PLACEHOLDER: &str = "{major}";

/// The permalink for `pkg` and the host it points at, when the project
/// publishes one and the snapshot recorded an OS version to fill in.
fn release_permalink(snap: &InspectionSnapshot, pkg: &PackageEntry) -> Option<(String, String)> {
    let (_, template) = RELEASE_PERMALINKS
        .iter()
        .find(|(name, _)| *name == pkg.name)?;
    let version_id = &snap.os_release.as_ref()?.version_id;
    let major = sanitize_shell_value(version_id.split('.').next()?).filter(|m| !m.is_empty())?;
    let url = template.replace(OS_MAJOR_PLACEHOLDER, major);
    let host = url.split_once("://")?.1.split('/').next()?.to_string();
    Some((url, host))
}

/// Longest line the repo-enabling narration wraps to, counting the
/// leading `# `. § 5.2's block text is this wrap over its sentences.
const NARRATION_WIDTH: usize = 80;

/// Greedy word wrap into `# `-prefixed comment lines.
fn comment_paragraph(text: &str) -> Vec<String> {
    comment_paragraph_to(text, NARRATION_WIDTH)
}

/// Greedy word wrap into `# `-prefixed comment lines of at most `width`
/// characters, the leading `# ` counted.
fn comment_paragraph_to(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::from("#");
    for word in text.split_whitespace() {
        if current.len() > 1 && current.len() + 1 + word.len() > width {
            lines.push(std::mem::replace(&mut current, String::from("#")));
        }
        current.push(' ');
        current.push_str(word);
    }
    if current.len() > 1 {
        lines.push(current);
    }
    lines
}

/// § 5.2's narration for one repo-enabling package: why it installs by
/// name from the copied definition, and what the build needs for that to
/// work.
fn repo_enabling_narration(
    snap: &InspectionSnapshot,
    rpm: &RpmSection,
    pkg: &PackageEntry,
) -> Vec<String> {
    let mut text = format!(
        "{} was installed outside any repo on the source host; the host's enabled repos \
         served it, and its repo files and key are copied above, so it installs from the \
         copied definition. The build needs those repo endpoints reachable with any \
         credentials and CA trust they require.",
        super::language_packages::sanitize_for_comment(&pkg.name)
    );
    if let Some(file) = super::repo_enabling::owned_repo_file_name(rpm, pkg) {
        text.push_str(&format!(
            " Installing after the COPY may leave a cosmetic {}.rpmnew.",
            super::language_packages::sanitize_for_comment(file)
        ));
    }
    let permalink = release_permalink(snap, pkg);
    if let Some((_, host)) = &permalink {
        text.push_str(&format!(" Alternative, when {host} is reachable:"));
    }
    let mut lines = comment_paragraph(&text);
    if let Some((url, _)) = &permalink {
        lines.push(format!("# RUN dnf install -y {url}"));
    }
    lines
}

/// § 3.3's demotion line, printed in place of the active install when no
/// serving repo definition survives the export: for a repo-enabling
/// package that lost its proof, and for any other package whose repo the
/// export no longer carries ([`PackageRoute::LostRepo`]).
///
/// Every action it names is one refine offers for this package: the repo
/// switch that [`serving_loss`] or `lost_route_loss` found serves it
/// again, and the RPM upload. Only a full switch is said to re-include the
/// repo's packages; a carriage-only one brings back its files and keys. It never tells
/// the operator to include a repo file under Configuration Files: refine
/// has no row for an owned, unmodified `.repo` file, and a row that does
/// exist does not bring back the repo-file decision the install reads.
/// The line is the package's only advice: [`repoless::repoless_plan`]
/// leaves out the MANUAL block for it.
///
/// [`serving_loss`]: super::repo_enabling::serving_loss
/// [`repoless::repoless_plan`]: super::repoless::repoless_plan
fn demotion_fixme(pkg: &PackageEntry, loss: &super::repo_enabling::ServingLoss) -> String {
    let name = super::language_packages::sanitize_for_comment(&pkg.name);
    let id = super::language_packages::sanitize_for_comment(loss.id.as_str());
    let tail =
        format!("{name} installs from repo {id}, whose definition this export does not carry");
    match &loss.restore {
        Some(restore) => {
            let repo = super::language_packages::sanitize_for_comment(&restore.repo);
            let reach = if restore.cascades {
                "which also re-includes its packages"
            } else {
                "which brings back its repo files and keys"
            };
            format!("# FIXME: re-include repo {repo}, {reach}, or upload the RPM; {tail}")
        }
        // No repo the toggle accepts restores it, so the advice that
        // would name one is dropped, not invented.
        None => format!(
            "# FIXME: upload the RPM; {tail}, and re-including no repo in refine restores it"
        ),
    }
}

/// Hex digits of the base digest the `FROM` comment shows (spec § 7.1).
const FROM_DIGEST_HEX_SHOWN: usize = 12;

/// Longest `FROM` comment line, counting the leading `# `: § 7.1's block
/// text is this wrap over its sentences.
const FROM_COMMENT_WIDTH: usize = 78;

/// The tag whose image moves to each new minor release (spec decision 5).
const LATEST_TAG: &str = "latest";

/// What the `FROM` comment says when the snapshot has no `baseline`
/// (spec § 6.1 "Base unknown").
const BASE_UNKNOWN_COMMENT: &str =
    "# Not checked against a base image: the scan could not read one.";

/// The `FROM` line, or why it is omitted, the comment recording the base
/// the scan checked against (spec § 7.1), and the blank line after them.
/// Split out of [`packages_section_lines`] so the accounts block can sit
/// between `FROM` and the packages.
///
/// The sentence saying that `latest` moves is written only when inspectah
/// chose a `latest` tag for a RHEL base: a `--base-image` reference is the
/// user's (decision 2), and only RHEL's default tag follows minor releases.
fn from_lines(
    base: Option<&str>,
    baseline: Option<&BaselineData>,
    base_image_overridden: bool,
) -> Vec<String> {
    let from = match base {
        // The reference is a bare `FROM` argument, so it is proved.
        Some(b) => match BareWord::parse_image_ref(b) {
            Ok(image) => format!("FROM {image}"),
            Err(e) => format!(
                "# FIXME: target image {} refused ({e}); FROM line omitted. Use --base-image to specify.",
                language_packages::sanitize_for_comment(b)
            ),
        },
        None => "# FROM line omitted \u{2014} target image could not be determined. Use --base-image to specify.".to_string(),
    };
    let mut lines = vec![from];
    match baseline {
        None => lines.push(BASE_UNKNOWN_COMMENT.to_string()),
        Some(baseline) => {
            let mut text = format!(
                "Checked against {} (digest {}).",
                baseline.release_label(),
                short_digest(&baseline.image_digest)
            );
            let follows_latest = !base_image_overridden
                && baseline.release.id == "rhel"
                && base.is_some_and(|b| image_tag(b) == Some(LATEST_TAG));
            if follows_latest {
                text.push_str(&format!(
                    " latest moves to each new {} minor release.",
                    baseline.release_major_label()
                ));
            }
            text.push_str(
                " verify-base.sh, after the packages, stops the build if the base no \
                 longer has what this file relies on, and notes a different release.",
            );
            lines.extend(comment_paragraph_to(&text, FROM_COMMENT_WIDTH));
        }
    }
    lines.push(String::new());
    lines
}

/// A digest as the `FROM` comment shows it: the algorithm and the first
/// [`FROM_DIGEST_HEX_SHOWN`] hex digits (`sha256:c31402d782de`).
fn short_digest(digest: &str) -> String {
    match digest.split_once(':') {
        Some((algorithm, hex)) => format!(
            "{algorithm}:{}",
            hex.chars().take(FROM_DIGEST_HEX_SHOWN).collect::<String>()
        ),
        None => digest.chars().take(FROM_DIGEST_HEX_SHOWN).collect(),
    }
}

/// The tag of an image reference, if it has one: the text after the last
/// `:` that follows the last `/`, before any `@` digest.
fn image_tag(image_ref: &str) -> Option<&str> {
    let name = image_ref.split('@').next().unwrap_or(image_ref);
    let last = name.rsplit('/').next().unwrap_or(name);
    last.rsplit_once(':').map(|(_, tag)| tag)
}

/// The repository directory, below `/`.
const REPO_DIR: &str = "etc/yum.repos.d";

/// The standard GPG key directory, below `/`: rpm reads every key in it,
/// so its keys need no `rpm --import`.
const STANDARD_GPG_DIR: &str = "etc/pki/rpm-gpg";

/// Where the packages block copies each included, staged GPG key, by its
/// destination, and the `# FIXME:` for each key it cannot copy. The
/// packages block renders from it, and [`early_copies`] reads it, so the
/// ownership plan knows what those copies write.
#[derive(Default)]
struct GpgPlacement {
    fixmes: Vec<String>,
    standard_keys: Vec<String>,
    nonstandard_keys: Vec<String>,
    root_keys: Vec<String>,
    /// Each non-standard key directory below `/`, with its shell-safe
    /// spelling when it has one: only those are copied.
    nonstandard_dirs: Vec<(String, Option<String>)>,
}

fn place_gpg_keys(included: &[&RepoFile], staged: &StagedWrites<'_>) -> GpgPlacement {
    let mut placement = GpgPlacement::default();
    let mut nonstandard_dirs: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut placed: std::collections::BTreeSet<Destination> = std::collections::BTreeSet::new();

    // Classify keys: safe vs unsafe, standard-dir vs non-standard vs
    // root. Each is placed, copied and imported by its destination
    // (`Destination`, the path the stager writes), never by the path as
    // a `gpgkey=` value spelled it: `/etc/pki/rpm-gpg//K` is the
    // standard directory's `K`, and is one key with `/etc/pki/rpm-gpg/K`.
    for key in included {
        // Host paths are absolute — check for traversal, NUL, and whitespace
        if key.path.contains("..") || key.path.contains('\0') {
            placement.fixmes.push(format!(
                "# FIXME: copy this GPG key in by hand, or exclude it, then rebuild; \
                 its path contains unsafe characters: {}",
                super::safety::html_escape(&key.path)
            ));
            continue;
        }
        // The config tree stager does not write a key whose path it
        // refuses, so nothing below may name one.
        if let Err(e) = validate_path(key.path.trim_start_matches('/')) {
            placement.fixmes.push(format!(
                "# FIXME: GPG key {} not copied: {e}",
                language_packages::sanitize_for_comment(&key.path)
            ));
            continue;
        }
        // A key whose path the stager refuses (an empty path, one
        // longer than a filesystem allows) is named here, since the
        // config section leaves refused keys to this one.
        let dest = match Destination::new(&key.path) {
            Ok(dest) => dest,
            Err(e) => {
                placement.fixmes.push(format!(
                    "# FIXME: GPG key {} not copied: {e}",
                    language_packages::sanitize_for_comment(&key.path)
                ));
                continue;
            }
        };
        // A key the stager withholds is named in the config section's
        // FIXME; neither a COPY nor an import may name it here.
        if !is_staged(staged, &key.path) {
            continue;
        }
        if super::safety::sanitize_shell_value(&key.path).is_none() {
            placement.fixmes.push(format!(
                "# FIXME: copy this GPG key in by hand, or exclude it, then rebuild; \
                 its path is unsafe for the shell: {}",
                super::safety::html_escape(&key.path)
            ));
            continue;
        }
        // `rpm --import` takes the path as a positional operand, so a
        // relative path that starts with `-` or `#` is refused here,
        // before it reaches either the COPY or the import line.
        if !key.path.starts_with('/') {
            placement.fixmes.push(format!(
                "# FIXME: copy this GPG key in by hand, or exclude it, then rebuild; \
                 its path is not absolute: {}",
                language_packages::sanitize_for_comment(&key.path)
            ));
            continue;
        }
        if !placed.insert(dest.clone()) {
            continue;
        }
        let path = dest.as_str().to_owned();
        let rel = path.trim_start_matches('/');
        match rel.rsplit_once('/') {
            Some((dir, _)) if !dir.is_empty() => {
                if dir == STANDARD_GPG_DIR {
                    placement.standard_keys.push(path);
                } else {
                    nonstandard_dirs.insert(dir.to_string());
                    placement.nonstandard_keys.push(path);
                }
            }
            _ => {
                // Root-level key (e.g., /good-key) — stage the file directly
                placement.root_keys.push(path.clone());
                placement.nonstandard_keys.push(path);
            }
        }
    }
    placement.nonstandard_dirs = nonstandard_dirs
        .into_iter()
        .map(|dir| {
            let safe = super::safety::sanitize_shell_value(&dir).map(str::to_string);
            (dir, safe)
        })
        .collect();
    placement
}

/// What the `COPY` lines before the packages write: whole trees (the
/// repository directory and the GPG key directories) and single files
/// (keys at the top level). Each creates its destination and any missing
/// parent at `0755 root:root`, in a layer before the directory block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EarlyCopies {
    pub(crate) trees: Vec<CopiedTree>,
    pub(crate) files: Vec<Destination>,
}

/// One `COPY config/<dir>/ /<dir>/` before the packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CopiedTree {
    pub(crate) root: Destination,
    /// Every directory below `root` that the staged source holds: a
    /// parent of a file the stager writes under `config/` there. The
    /// `COPY` makes these and no other descendant of `root`.
    pub(crate) dirs: std::collections::BTreeSet<Destination>,
}

/// The `COPY` lines [`packages_section_lines`] writes before the package
/// install, from the same decisions, each tree with the directories the
/// staged tree it copies holds.
pub(crate) fn early_copies(snap: &InspectionSnapshot) -> EarlyCopies {
    let mut copies = EarlyCopies::default();
    let Some(rpm) = &snap.rpm else {
        return copies;
    };
    let staged = staged_writes(snap);
    let dest = |rel: &str| Destination::new(&format!("/{rel}")).ok();
    let mut roots: Vec<Destination> = Vec::new();
    // Only the repo count is read, which no upload changes.
    if super::repoless::InstallRepos::from_staged(snap, &staged, &VerifiedUploads::new())
        .custom_count()
        > 0
    {
        roots.extend(dest(REPO_DIR));
    }
    let included: Vec<&RepoFile> = rpm
        .gpg_keys
        .iter()
        .filter(|k| k.disposition.is_included())
        .collect();
    let placement = place_gpg_keys(&included, &staged);
    if !placement.standard_keys.is_empty() {
        roots.extend(dest(STANDARD_GPG_DIR));
    }
    roots.extend(
        placement
            .nonstandard_dirs
            .iter()
            .filter_map(|(_, safe)| dest(safe.as_deref()?)),
    );
    copies.trees = roots
        .into_iter()
        .map(|root| {
            let dirs = staged
                .writes
                .iter()
                .filter(|(_, write)| write.source.in_config_tree())
                .flat_map(|(file, _)| std::iter::successors(file.parent(), Destination::parent))
                .filter(|dir| {
                    dir.as_str()
                        .strip_prefix(root.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
                })
                .collect();
            CopiedTree { root, dirs }
        })
        .collect();
    copies.files.extend(
        placement
            .root_keys
            .iter()
            .filter_map(|path| Destination::new(path).ok()),
    );
    copies
}

fn packages_section_lines(
    snap: &InspectionSnapshot,
    original_includes: Option<&std::collections::HashMap<String, bool>>,
    render_ctx: Option<&RenderContext>,
) -> Vec<String> {
    let mut lines = Vec::new();

    let rpm = match &snap.rpm {
        Some(rpm) => rpm,
        None => return lines,
    };

    // Partial leaf authority indicator for aggregate snapshots
    if let (Some(auth), Some(total)) = (rpm.leaf_authority_hosts, rpm.leaf_total_hosts)
        && auth < total
    {
        lines.push(format!(
            "# Leaf classification: {}/{} hosts (partial authority)",
            auth, total
        ));
        lines.push(String::new());
    }

    // Repo files
    // Counted from what the stager writes: a repo file it refuses or
    // withholds is not under `config/`, and the config section below names
    // it in a FIXME.
    let staged = staged_writes(snap);
    let no_uploads = VerifiedUploads::new();
    let verified = render_ctx.map_or(&no_uploads, |c| &c.verified_uploads);
    let install_repos = super::repoless::InstallRepos::from_staged(snap, &staged, verified);
    let included_repos = install_repos.custom_count();
    if included_repos > 0 {
        let mut body = copy_guard(&staged, &format!("/{REPO_DIR}"));
        body.push(format!("COPY config/{REPO_DIR}/ /{REPO_DIR}/"));
        let no_exclusions = std::collections::BTreeSet::new();
        let excluded = render_ctx.map_or(&no_exclusions, |c| &c.excluded_repos);
        body.extend(super::repo_owned::shared_file_lines(
            snap, &staged, excluded,
        ));
        body.extend(super::repo_owned::version_lines(
            snap,
            &staged,
            inspectah_core::repo_ownership::OwnedKind::RepoFile,
        ));
        lines.extend(section(
            &format!("Custom Repositories ({included_repos})"),
            body,
        ));
    }

    // GPG keys — batch standard-dir keys, per-key import for non-standard
    let included_gpg: Vec<_> = rpm
        .gpg_keys
        .iter()
        .filter(|k| k.disposition.is_included())
        .collect();
    // Keys left to the base image, named once each so the reader sees why
    // a key the repos name is not copied.
    let base_shipped: std::collections::BTreeMap<&str, String> = rpm
        .gpg_keys
        .iter()
        .filter(|k| !k.disposition.is_included())
        .filter_map(|k| Some((k.path.as_str(), k.base_image_ships_reason()?)))
        .collect();
    if !included_gpg.is_empty() || !base_shipped.is_empty() {
        let mut gpg_body: Vec<String> = Vec::new();

        let GpgPlacement {
            fixmes,
            standard_keys,
            nonstandard_keys,
            root_keys,
            nonstandard_dirs,
        } = place_gpg_keys(&included_gpg, &staged);
        gpg_body.extend(fixmes);

        // Standard-dir keys: single directory COPY, no rpm --import needed
        // (RPM automatically picks up keys in /etc/pki/rpm-gpg/)
        if !standard_keys.is_empty() {
            gpg_body.extend(copy_guard(&staged, &format!("/{STANDARD_GPG_DIR}")));
            gpg_body.push(format!(
                "COPY config/{STANDARD_GPG_DIR}/ /{STANDARD_GPG_DIR}/"
            ));
        }

        // Non-standard directory keys: COPY parent dir + per-key rpm --import
        for (dir, safe) in &nonstandard_dirs {
            match safe {
                Some(safe) => {
                    gpg_body.extend(copy_guard(&staged, &format!("/{safe}")));
                    gpg_body.push(format!("COPY config/{safe}/ /{safe}/"));
                }
                None => gpg_body.push(format!(
                    "# FIXME: GPG directory path contains unsafe characters: {}",
                    super::safety::html_escape(dir)
                )),
            }
        }

        // COPY root-level keys directly (no parent directory)
        for path in &root_keys {
            let rel = path.trim_start_matches('/');
            gpg_body.push(format!("COPY config/{rel} {path}"));
        }

        // rpm --import only for non-standard keys (standard-dir keys are auto-imported)
        for path in &nonstandard_keys {
            gpg_body.push(format!("RUN rpm --import {path}"));
        }
        for (path, reason) in &base_shipped {
            gpg_body.push(format!(
                "# Not copied: {}: {}",
                language_packages::sanitize_for_comment(path),
                language_packages::sanitize_for_comment(reason)
            ));
        }
        gpg_body.extend(super::repo_owned::version_lines(
            snap,
            &staged,
            inspectah_core::repo_ownership::OwnedKind::GpgKey,
        ));
        // Counted from what the stager writes, once per destination: a key
        // it withholds or refuses is named in a FIXME, not carried.
        let staged_gpg = included_gpg
            .iter()
            .filter(|k| is_staged(&staged, &k.path))
            .filter_map(|k| Destination::new(&k.path).ok())
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        lines.extend(section(&format!("GPG Keys ({staged_gpg})"), gpg_body));
    }

    let mut crb = CrbFlags::new(rpm);

    // Module streams
    let enabled_modules: Vec<_> = rpm
        .module_streams
        .iter()
        .filter(|ms| ms.disposition.is_included() && !ms.baseline_match)
        .collect();
    if !enabled_modules.is_empty() {
        let mut mod_body: Vec<String> = Vec::new();
        for ms in &enabled_modules {
            // Sanitize all host-derived values before shell interpolation.
            // `name:stream/profiles` is one operand of `dnf module enable`,
            // so none of its parts may start like an option or a comment.
            if !is_shell_operand(&ms.module_name) || !is_shell_operand(&ms.stream) {
                mod_body.push(format!(
                    "# FIXME: module stream contains unsafe characters, skipped: {:?}:{:?}",
                    ms.module_name, ms.stream
                ));
                continue;
            }
            let profiles = if ms.profiles.is_empty() {
                String::new()
            } else {
                // Sanitize each profile name
                let safe_profiles: Vec<&str> = ms
                    .profiles
                    .iter()
                    .filter(|p| is_shell_operand(p))
                    .map(String::as_str)
                    .collect();
                if safe_profiles.len() != ms.profiles.len() {
                    mod_body.push(format!(
                        "# FIXME: module profile contains unsafe characters, skipped: {:?}",
                        ms.profiles
                    ));
                    continue;
                }
                format!("/{}", safe_profiles.join(","))
            };
            if let Some(banner) = crb.banner() {
                mod_body.push(banner);
            }
            mod_body.push(format!(
                "RUN dnf module enable -y{} {}:{}{}",
                crb.flags, ms.module_name, ms.stream, profiles
            ));
        }
        lines.extend(section("Module Streams", mod_body));
    }

    // Package Groups: the renderable groups and their member names, so the
    // members can be suppressed from the individual packages section. The
    // `dnf group install` itself is emitted further down, after the
    // repo-enabling block and the combined local and disabled-repo
    // install.
    let mut refused_groups: Vec<String> = Vec::new();
    let (renderable_groups, group_member_suppressed): (
        Vec<&inspectah_core::types::rpm::InstalledGroup>,
        std::collections::HashSet<String>,
    ) = {
        let mut suppressed = std::collections::HashSet::new();
        let mut renderable: Vec<&inspectah_core::types::rpm::InstalledGroup> = Vec::new();

        if let Some(ctx) = render_ctx
            && let Some(groups) = &rpm.installed_groups
        {
            // Collect renderable groups sorted alphabetically by name
            // A group whose name cannot sit inside the double quotes of
            // `dnf group install` is not rendered as a group: it gets a
            // FIXME below, and its members install on their own.
            renderable = groups
                .iter()
                .filter(|g| ctx.is_renderable(&g.name))
                .filter(|g| {
                    // The quotes keep the name one word, but a name that
                    // starts with `-` is refused at an operand site.
                    let refusal =
                        double_quoted_word_refusal(&g.name).or_else(|| operand_refusal(&g.name));
                    if let Some(why) = refusal {
                        refused_groups.push(format!(
                            "# FIXME: package group {} not installed as a group: the name {why}",
                            language_packages::sanitize_for_comment(&g.name)
                        ));
                    }
                    refusal.is_none()
                })
                .collect();
            renderable.sort_by(|a, b| a.name.cmp(&b.name));

            // Build the member suppression set from all renderable groups
            for g in &renderable {
                for member in &g.members {
                    suppressed.insert(member.clone());
                }
                // NOTE: optional_installed are NOT suppressed here.
                // `dnf group install` does not install optional members,
                // so they must appear in the individual packages section.
            }
        }

        (renderable, suppressed)
    };

    // Provenance comments — explain why group members appear individually.
    // Provenance comments for groups whose members appear individually.
    // Ungrouped groups emit NO comment — their members silently join the
    // individual packages section (per design: ungrouping = treat as leaf).
    // Degraded groups get an explanatory comment. Optional spillover is
    // always noted regardless of group state. Emitted after the group
    // install, just before the individual packages they explain.
    let mut provenance_lines: Vec<String> = Vec::new();
    if let Some(ctx) = render_ctx
        && let Some(groups) = &rpm.installed_groups
    {
        // Collect by group, sorted alphabetically
        let mut sorted_groups: Vec<&inspectah_core::types::rpm::InstalledGroup> =
            groups.iter().collect();
        sorted_groups.sort_by(|a, b| a.name.cmp(&b.name));

        for g in &sorted_groups {
            if let Some(GroupRenderState::Degraded { reason }) = ctx.group_states.get(&g.name) {
                provenance_lines.push(format!(
                    "# \"{}\" degraded ({}): members rendered individually",
                    g.name,
                    degradation_reason_label(reason),
                ));
            }
            // Optional spillover — always emitted regardless of group state
            if !g.optional_installed.is_empty() {
                provenance_lines.push(format!("# Optional members from \"{}\"", g.name));
            }
        }
    }

    // Packages
    let mut install_names = Vec::new();
    let mut refused_packages: Vec<String> = Vec::new();

    let leaf_filter: Option<std::collections::HashSet<String>> = rpm
        .leaf_packages
        .as_ref()
        .map(|leaf_packages| leaf_packages.iter().cloned().collect());

    let baseline_suppressed_set: std::collections::HashSet<String> = rpm
        .baseline_suppressed
        .as_ref()
        .map(|v| v.iter().cloned().collect())
        .unwrap_or_default();

    let pulled_in = super::unit_plan::leaf_tree_pulled_in(rpm, &install_repos);
    let leaf_pulled_in = super::unit_plan::pulled_in_by_installed_leaves(rpm, &install_repos);
    let no_operator_includes = OperatorIncludes::default();
    let operator_includes = render_ctx.map_or(&no_operator_includes, |c| &c.operator_includes);
    let unit_owners = named_unit_owners(snap, verified, operator_includes);

    let installable_packages: Vec<&PackageEntry> = rpm
        .packages_added
        .iter()
        .filter(|pkg| is_package_installable(pkg))
        .filter(|pkg| {
            !baseline_suppressed_set.contains(&canonical_package_id(&pkg.name, &pkg.arch))
        })
        .filter(|pkg| {
            // A package from a disabled repo that an included package
            // depends on is named in the combined install, whatever its
            // own disposition and leaf status. A plain or group
            // transaction does not enable that repo, so dnf cannot pull it
            // in there.
            // The disposition is left as it is: refine's non-leaf default
            // and an operator's exclusion both still read as excluded.
            if pulled_in.contains(&canonical_package_id(&pkg.name, &pkg.arch))
                && matches!(
                    super::repoless::route_for(rpm, &install_repos, pkg),
                    PackageRoute::DisabledRepo(_)
                )
            {
                return true;
            }
            if !pkg.disposition.is_included() {
                return false;
            }
            // Locked packages are already decided — skip leaf filter
            if pkg.disposition.is_locked() {
                return true;
            }
            // Anaconda-classified packages with include=true had their
            // include state set by the anaconda classifier, not by
            // leaf classification. Bypass the leaf filter.
            if pkg.source_repo == "anaconda" && pkg.disposition.is_included() {
                return true;
            }
            let id = canonical_package_id(&pkg.name, &pkg.arch);
            // An auto package that owns a unit enabled on the source host
            // is carried by default, so it is named although it is no leaf,
            // unless an installed leaf already brings it. A leaf is always
            // named, so this cannot leave out two owners that need each
            // other, as asking every root would. Every package such an
            // owner may pull in comes from a repo the image enables
            // (`not_carried::owner_hold`), so it needs no disabled repo;
            // one held on a lost repo is here only when the render context
            // says the operator included it, never because the scan left
            // it included (`not_carried::named_unit_owners`).
            if unit_owners.contains(&id) && !leaf_pulled_in.contains(&id) {
                return true;
            }
            if let Some(orig) = original_includes {
                let was_included = orig
                    .get(&id)
                    .copied()
                    .unwrap_or(pkg.disposition.is_included());
                if was_included != pkg.disposition.is_included() {
                    return true;
                }
            }
            leaf_filter
                .as_ref()
                .is_none_or(|leaf_ids| leaf_ids.contains(&id))
        })
        .collect();

    let duplicate_name_counts: std::collections::HashMap<String, usize> = installable_packages
        .iter()
        .fold(std::collections::HashMap::new(), |mut counts, pkg| {
            *counts.entry(pkg.name.clone()).or_insert(0) += 1;
            counts
        });

    // Repo-enabling packages (e.g. epel-release) install in an earlier
    // transaction so their GPG keys and repo configs are present when DNF
    // verifies signatures of packages from those repos. Which packages
    // those are is `repo_enabling_from` and nothing else: deciding it by a
    // name ending in `-release` rendered a package the host's repos never
    // served as an active install *and* as a MANUAL block.
    let mut repo_enabling: Vec<(&PackageEntry, String)> = Vec::new();
    let mut demoted: Vec<(&PackageEntry, super::repo_enabling::ServingLoss)> = Vec::new();
    // Packages whose repo the export no longer carries, by that repo: one
    // FIXME each, in the repo-less advice below.
    let mut lost_routes: Vec<(&PackageEntry, inspectah_core::types::repo::SectionId)> = Vec::new();
    // Packages installed from a repo the source host has disabled, by repo.
    // They come from the same selection as the plain list, so a non-leaf
    // dependency is left to dnf here as it is there, and naming and
    // multiarch handling match. Keyed by the id exactly as the route
    // spells it, not by `RepoId`, whose equality folds case: `[ab]` and
    // `[AB]` are two repos to dnf, and folding them into one key left the
    // transaction enabling only one of them.
    let mut disabled_repo_installs: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();

    for pkg in &installable_packages {
        let route = super::repoless::route_for(rpm, &install_repos, pkg);
        // Suppress packages whose name is covered by a renderable group,
        // except one from a disabled repo: the group transaction does not
        // enable that repo, so it cannot install the member.
        if !matches!(route, PackageRoute::DisabledRepo(_))
            && group_member_suppressed.contains(&pkg.name)
        {
            continue;
        }
        let install_name = install_name_for_package(pkg, &duplicate_name_counts);
        if let Some(why) = shell_operand_refusal(&install_name) {
            refused_packages.push(format!(
                "# FIXME: package {} not installed: the name {why}",
                language_packages::sanitize_for_comment(&install_name)
            ));
            continue;
        }
        // The repo-enabling match comes first: a package that lost its
        // proof carries the repo-less annotation `demote_lost_routes`
        // gave it, and still owes the operator the FIXME naming what to
        // re-include.
        match super::repo_enabling::repo_enabling_export(rpm, &install_repos, pkg) {
            super::repo_enabling::RepoEnablingExport::NotEnabling => match route {
                PackageRoute::ByName => install_names.push(install_name),
                PackageRoute::DisabledRepo(id) => disabled_repo_installs
                    .entry(id.as_str().to_owned())
                    .or_default()
                    .push(install_name),
                // Installing it by name would need a repo the export no
                // longer carries; it gets the demotion FIXME instead.
                PackageRoute::LostRepo(id) => lost_routes.push((pkg, id)),
                // No enabled repo on the source host serves a repo-less
                // package, so a plain `dnf install` of it fails with
                // `Unable to find a match`. It renders in the repo-less
                // block, from the upload when there is one.
                PackageRoute::Upload(_) | PackageRoute::Repoless => {}
            },
            super::repo_enabling::RepoEnablingExport::Served => {
                repo_enabling.push((pkg, install_name))
            }
            // A demoted package the operator uploaded an RPM for installs
            // from it in the repo-less block, which settles the FIXME.
            super::repo_enabling::RepoEnablingExport::Lost => {
                if !matches!(route, PackageRoute::Upload(_)) {
                    let loss = super::repo_enabling::serving_loss(snap, pkg).expect(
                        "a lost proof belongs to a repo-enabling package of this rpm section",
                    );
                    demoted.push((pkg, loss));
                }
            }
        }
    }

    if !repo_enabling.is_empty() || !demoted.is_empty() {
        let mut repo_body: Vec<String> = Vec::new();
        for (pkg, _) in &repo_enabling {
            repo_body.extend(repo_enabling_narration(snap, rpm, pkg));
        }
        for (pkg, loss) in &demoted {
            repo_body.push(demotion_fixme(pkg, loss));
        }
        if !repo_enabling.is_empty() {
            let mut names: Vec<&str> = repo_enabling.iter().map(|(_, n)| n.as_str()).collect();
            names.sort();
            if let Some(banner) = crb.banner() {
                repo_body.push(banner);
            }
            repo_body.extend(dnf_install_lines(&names, &crb));
        }
        lines.extend(section(
            &format!(
                "Repo-enabling packages ({})",
                repo_enabling.len() + demoted.len()
            ),
            repo_body,
        ));
    }

    // Packages installed from repos the source host has disabled, and the
    // RPMs the export installs from file (verified uploads and included
    // cached RPMs), in one transaction. That transaction enables every
    // one of the disabled repos and names both sets, so dnf resolves them
    // together whichever depends on which, across several hops and
    // through cycles; separate steps had to guess an order and could
    // guess wrong in either direction. Only these packages are named, and
    // no other transaction carries the disabled-repo flags, so enabling
    // those repos cannot change what a group or a plain-list package
    // resolves to. It runs after the repo-enabling block, whose repos it
    // may resolve against, and before the group and plain installs and
    // every service action, any of which can need it. Installing a
    // package early is harmless when nothing needs it.
    // A demoted package's FIXME above is its advice; a MANUAL block for it
    // would say the opposite.
    let advised: std::collections::BTreeSet<(&str, &str)> = demoted
        .iter()
        .map(|(pkg, _)| (pkg.name.as_str(), pkg.arch.as_str()))
        .collect();
    let repoless = super::repoless::repoless_plan(snap, render_ctx, &advised);
    let mut names: Vec<&str> = disabled_repo_installs
        .values()
        .flatten()
        .map(String::as_str)
        .collect();
    names.sort();
    names.dedup();
    if !names.is_empty() || !repoless.local.is_empty() {
        let mut body: Vec<String> = Vec::new();
        if let Some(banner) = crb.banner() {
            body.push(banner);
        }
        for id in disabled_repo_installs.keys() {
            body.push(format!(
                "# '{id}' is disabled on the source host (enabled=0); enabled for this install only."
            ));
        }
        for rpm in &repoless.local {
            body.extend(rpm.notes.iter().cloned());
            body.push(format!(
                "COPY repoless-packages/{} /tmp/",
                rpm.name.as_str()
            ));
        }
        let local: Vec<&inspectah_core::rpm_filename::StagedName> =
            repoless.local.iter().map(|rpm| &rpm.name).collect();
        body.extend(dnf_install_with_local_lines(
            &names,
            &local,
            &crb.with_repos(disabled_repo_installs.keys().map(String::as_str)),
        ));
        let header = match (names.len(), local.len()) {
            (n, 0) => format!("Packages from repos disabled on the source host ({n})"),
            (0, k) => format!("Repo-less RPM installs ({k})"),
            (n, k) => format!(
                "Repo-less RPMs and packages from repos disabled on the source host ({})",
                n + k
            ),
        };
        lines.extend(section(&header, body));
    }

    // Advice for the repo-less packages the export cannot install: a lost
    // route's demotion FIXME, the MANUAL block, the FIXMEs, and a
    // pre-excluded cached RPM's commented block, kept together beside the
    // install above. A lost route's answer depends on its section alone,
    // so it is worked out once per section, by exact spelling: `[site]`
    // and `[SITE]` are two repos with two answers.
    let mut losses: std::collections::BTreeMap<
        inspectah_core::types::repo::SectionId,
        super::repo_enabling::ServingLoss,
    > = std::collections::BTreeMap::new();
    let mut advice: Vec<String> = Vec::new();
    for (pkg, id) in &lost_routes {
        let loss = losses
            .entry(id.clone())
            .or_insert_with(|| super::repo_enabling::lost_route_loss(snap, id));
        advice.push(demotion_fixme(pkg, loss));
    }
    advice.extend(repoless.advice);
    if !advice.is_empty() {
        lines.push(String::new());
        lines.push("# === Repo-less RPM packages ===".into());
        lines.extend(advice);
    }

    if !refused_groups.is_empty() {
        lines.push(String::new());
        lines.extend(refused_groups);
    }

    if !refused_packages.is_empty() {
        lines.push(String::new());
        lines.extend(refused_packages);
    }

    if !renderable_groups.is_empty() {
        let mut grp_body: Vec<String> = Vec::new();
        if let Some(banner) = crb.banner() {
            grp_body.push(banner);
        }
        grp_body.push(format!("RUN dnf group install -y{} \\", crb.flags));
        for g in &renderable_groups {
            grp_body.push(format!("    \"{}\" \\", g.name));
        }
        grp_body.push("    && dnf clean all \\".into());
        grp_body.push("    && rm -rf \\".into());
        grp_body.push("        /var/cache/dnf \\".into());
        grp_body.push("        /var/lib/dnf/history* \\".into());
        grp_body.push("        /var/log/dnf* \\".into());
        grp_body.push("        /var/log/hawkey.log \\".into());
        grp_body.push("        /var/log/rhsm".into());
        lines.extend(section(
            &format!("Package Groups ({})", renderable_groups.len()),
            grp_body,
        ));
    }

    if !provenance_lines.is_empty() {
        lines.extend(provenance_lines);
        lines.push(String::new());
    }

    if !install_names.is_empty() {
        install_names.sort();
        let names: Vec<&str> = install_names.iter().map(|n| n.as_str()).collect();
        let mut pkg_body: Vec<String> = Vec::new();
        if let Some(banner) = crb.banner() {
            pkg_body.push(banner);
        }
        pkg_body.extend(dnf_install_lines(&names, &crb));
        lines.extend(section(
            &format!("Packages ({})", install_names.len()),
            pkg_body,
        ));
    }

    lines.extend(not_carried_lines(snap, verified));
    lines.extend(source_repo_unknown_lines(rpm));

    // A package the export installs from its bundled RPM needs no
    // follow-up: the TODO would ask for the RPM this file installs. Nor
    // does one the operator excluded: it is not going into the image.
    let bundled: std::collections::BTreeSet<(&str, &str)> = repoless
        .local
        .iter()
        .map(|rpm| (rpm.package.0.as_str(), rpm.package.1.as_str()))
        .collect();
    let todo_lines: Vec<String> = rpm
        .packages_added
        .iter()
        .filter(|pkg| pkg.disposition.is_included())
        .filter(|pkg| !bundled.contains(&(pkg.name.as_str(), pkg.arch.as_str())))
        .filter_map(manual_follow_up_line)
        .collect();
    if !todo_lines.is_empty() {
        lines.push(String::new());
        lines.extend(section("Manual Follow-up Required", todo_lines));
    }

    // Version locks
    let included_locks: Vec<_> = rpm
        .version_locks
        .iter()
        .filter(|vl| vl.disposition.is_included())
        .collect();
    if !included_locks.is_empty() {
        let mut safe_locks = Vec::new();
        let mut unsafe_locks = Vec::new();
        for vl in &included_locks {
            if is_shell_operand(&vl.raw_pattern) {
                safe_locks.push(vl);
            } else {
                unsafe_locks.push(vl);
            }
        }
        if !safe_locks.is_empty() {
            let mut vl_body: Vec<String> = Vec::new();
            vl_body.push("RUN dnf install -y python3-dnf-plugin-versionlock && \\".into());
            for vl in &safe_locks {
                vl_body.push(format!("    dnf versionlock add {} && \\", vl.raw_pattern));
            }
            vl_body.push("    dnf clean all".into());
            lines.extend(section("Version Locks", vl_body));
        }
        for vl in &unsafe_locks {
            lines.push(format!(
                "# FIXME: version lock pattern contains unsafe characters, skipped: {:?}",
                vl.raw_pattern
            ));
        }
        if !unsafe_locks.is_empty() {
            lines.push(String::new());
        }
    }

    lines
}

/// The `# Not carried:` block: a header with the reason and count, then
/// one line per [`not_carried_packages`] entry, in its order, naming any
/// units the package had enabled and, for a unit owner not carried by
/// default, why ([`inspectah_core::defaults::reasons::OwnerHold`]). Comments only, so
/// nothing in it is installed. Empty, with no header, when the list is.
///
/// The name and the units come from the snapshot, which an imported one
/// can fill with anything, so each is sanitized: a newline in either
/// would end the comment and turn the rest into an active instruction.
/// Exclusion keeps these packages away from the install-token checks, so
/// nothing upstream has screened them.
fn not_carried_lines(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Vec<String> {
    let list = not_carried_packages(snap, uploads);
    if list.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![format!(
        "# Not carried: {NOT_CARRIED_REASON} ({})",
        list.len()
    )];
    for pkg in &list {
        let name = language_packages::sanitize_for_comment(&pkg.display_name());
        let units: Vec<String> = pkg
            .enabled_units
            .iter()
            .map(|unit| language_packages::sanitize_for_comment(unit))
            .collect();
        let enabled = match units.as_slice() {
            [] => None,
            [unit] => Some(format!("{unit} was enabled")),
            units => Some(format!("{} were enabled", units.join(", "))),
        };
        let hold = pkg
            .hold
            .map(|hold| super::not_carried::hold_reason(hold).to_string());
        let notes: Vec<String> = enabled.into_iter().chain(hold).collect();
        lines.push(if notes.is_empty() {
            format!("#   {name}")
        } else {
            format!("#   {name} ({})", notes.join("; "))
        });
    }
    lines.push(String::new());
    lines
}

/// What the scan's failed source-repo lookup asks of the operator: the
/// `# Source repo unknown:` block, one line per excluded added package
/// whose lookup failed ([`RepoAttribution::LookupFailed`]), one block per
/// cause, since each asks for a different repair. Comments only.
/// Such a package is never repo-less: it gets no MANUAL block, no `COPY`
/// and no upload FIXME. An included one is not installed either, since
/// nothing says a repo serves it; its re-scan advice is its TODO line
/// (`unit_plan::manual_follow_up_line`). Empty, with no header, when no
/// excluded package's lookup failed.
///
/// [`RepoAttribution::LookupFailed`]: inspectah_core::types::repo::RepoAttribution::LookupFailed
fn source_repo_unknown_lines(rpm: &RpmSection) -> Vec<String> {
    let mut lines = Vec::new();
    for (cause, header) in [
        (
            LookupFailure::QueryFailed,
            "# Source repo unknown: the scan could not look up which repository \
             these packages came from. Re-scan with repository access.",
        ),
        (
            LookupFailure::DnfUnavailable,
            "# Source repo unknown: dnf could not be run on the host, so the scan could \
             not look up which repository these packages came from. Make the dnf command \
             usable on the host, then re-scan.",
        ),
    ] {
        let names: Vec<String> = rpm
            .packages_added
            .iter()
            .filter(|p| p.repo_attribution == RepoAttribution::LookupFailed { cause })
            .filter(|p| !p.disposition.is_included())
            .map(|p| language_packages::sanitize_for_comment(&format!("{}.{}", p.name, p.arch)))
            .collect();
        if names.is_empty() {
            continue;
        }
        lines.push(format!("{header} ({})", names.len()));
        lines.extend(names.into_iter().map(|name| format!("#   {name}")));
        lines.push(String::new());
    }
    lines
}

// --- Unit state section (delegated to the unit plan) ---

/// The notice before each units section when the units inspector returned
/// degraded data.
const UNITS_DEGRADED_FIXME: &str =
    "# FIXME: units data may be incomplete (inspector returned degraded)";

/// The unit state section (§ 10.1), its mount advisories (§ 10.6)
/// included: empty when the plan has no line to write, so a caller can ask
/// whether the export has one.
pub(crate) fn unit_state_section_lines(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> Vec<String> {
    let plan = plan_units(snap, &staged_writes(snap), uploads);
    section("Systemd Unit State", unit_state_lines(&plan))
}

// --- Service Drop-ins section ---

/// Where the drop-in `COPY` writes.
const DROP_IN_DIR: &str = "/etc/systemd/system";

fn drop_ins_section_lines(snap: &InspectionSnapshot) -> Vec<String> {
    // Counted from what the stager writes under `drop-ins/`: a drop-in it
    // withholds is named in the config section's FIXME, and with none
    // written there is no tree to copy.
    let staged = staged_writes(snap);
    let included_count = staged_count(&staged, StagedFileKind::DropIn);
    if included_count == 0 {
        return Vec::new();
    }

    let mut body = Vec::new();
    body.push(format!(
        "# {} unit drop-in(s): override snippets for systemd units",
        included_count
    ));
    let files: Vec<&str> = staged
        .writes
        .iter()
        .filter(|(_, w)| w.source == StagedFileKind::DropIn)
        .map(|(d, _)| d.as_str())
        .collect();
    body.extend(guard_copy_of(DROP_IN_DIR, &files));
    body.push("COPY drop-ins/etc/systemd/system/ /etc/systemd/system/".into());

    section("Service Drop-ins", body)
}

// --- Network section ---

fn network_section_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let mut lines = Vec::new();
    let network = match &snap.network {
        Some(n) => n,
        None => return lines,
    };

    // Static route files and firewall zones get no section: a list or count
    // of files asks nothing of the reader, the config tree carries the files,
    // and the kickstart and audit report say how to translate the routes.
    {
        let mut body: Vec<String> = Vec::new();
        if !network.hosts_additions.is_empty() {
            body.push("# FIXME: These /etc/hosts entries need to be added to the image:".into());
            for h in &network.hosts_additions {
                body.push(format!("#   {}", h));
            }
        }
        lines.extend(section("/etc/hosts Additions", body));
    }

    {
        let body: Vec<String> = network
            .proxy
            .iter()
            .map(|p| format!("# {}: {}", p.source, p.line))
            .collect();
        lines.extend(section("Proxy Configuration", body));
    }

    lines
}

// --- Scheduled Tasks section ---

/// The stem of the unit file under `/etc/systemd/system` that loads the
/// local timer `timer`: its own name's, unless it is an instance timer
/// described from its template's file (its `path` is the template's),
/// then the template's (`worker@` for `worker@a`).
fn timer_file_stem(timer: &inspectah_core::types::scheduled::SystemdTimer) -> String {
    inspectah_core::types::units::UnitName::try_from(format!("{}.timer", timer.name))
        .ok()
        .and_then(|unit| unit.instance().map(|parts| parts.template()))
        .filter(|template| {
            format!("{ETC_UNIT_DIR}/{}", template.as_str()) == format!("/{}", timer.path)
        })
        .and_then(|template| template.as_str().strip_suffix(".timer").map(str::to_owned))
        .unwrap_or_else(|| timer.name.clone())
}

fn scheduled_tasks_section_lines(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> Vec<String> {
    let st = match &snap.scheduled_tasks {
        Some(s) => s,
        None => return Vec::new(),
    };

    // A local timer is described here and controlled elsewhere (§ 8): its
    // files are config entries and its enable is a unit row's.
    let local_timers: Vec<_> = st
        .systemd_timers
        .iter()
        .filter(|t| t.source == "local")
        .collect();

    let included_timers: Vec<_> = st
        .generated_timer_units
        .iter()
        .filter(|u| u.disposition.is_included())
        .collect();

    let has_content =
        !local_timers.is_empty() || !included_timers.is_empty() || !st.at_jobs.is_empty();
    if !has_content {
        return Vec::new();
    }

    let mut body = Vec::new();
    let staged = staged_writes(snap);
    let plan = plan_units(snap, &staged, uploads);

    // The generated units the plan enables are copied here, before their
    // enable (§ 10.7).
    if !plan.scheduled.is_empty() {
        body.push("COPY config/etc/systemd/system/ /etc/systemd/system/".into());
    }

    // A local timer's file is carried by its config or drop-in row (§ 8):
    // the comment says which timers that row put in the export and which
    // it did not. Timer names are snapshot strings: every one that reaches
    // a comment is escaped, or a newline in it would end the comment. An
    // instance timer described from its template has no file of its own
    // name: it is carried when its template's file is (§ 8).
    let (carried, not_carried): (Vec<_>, Vec<_>) = local_timers.iter().partition(|t| {
        staged_unit_file(&timer_file_stem(t), "timer")
            .is_some_and(|file| is_staged(&staged, &format!("{ETC_UNIT_DIR}/{file}")))
    });
    // A carried timer whose enable the operator excluded on its unit row
    // ships disabled: calling it carried would read as if it runs.
    let excluded_enables: Vec<&str> = snap
        .units
        .iter()
        .flat_map(|u| &u.state_changes)
        .filter(|sc| !sc.disposition.is_included())
        .map(|sc| sc.unit().name().as_str())
        .collect();
    let (not_enabled, carried): (Vec<_>, Vec<_>) =
        carried
            .into_iter()
            .partition(|t: &&&inspectah_core::types::scheduled::SystemdTimer| {
                excluded_enables.contains(&format!("{}.timer", t.name).as_str())
            });
    let shown = |t: &&&inspectah_core::types::scheduled::SystemdTimer| {
        language_packages::sanitize_for_comment(&format!("{}.timer", t.name))
    };
    if !carried.is_empty() {
        let names: Vec<String> = carried.iter().map(shown).collect();
        body.push(format!(
            "# Local timers carried with their configuration or drop-in row ({}): {}",
            carried.len(),
            names.join(", ")
        ));
    }
    if !not_enabled.is_empty() {
        let names: Vec<String> = not_enabled.iter().map(shown).collect();
        body.push(format!(
            "# Local timers carried but not enabled, their unit row is excluded ({}): {}",
            not_enabled.len(),
            names.join(", ")
        ));
    }
    if !not_carried.is_empty() {
        let reason = OmissionReason::UnitFileNotStaged.describe();
        let names: Vec<String> = not_carried
            .iter()
            .map(|t| format!("{} ({reason})", shown(t)))
            .collect();
        body.push(format!(
            "# Local timers not carried ({}): {}",
            not_carried.len(),
            names.join(", ")
        ));
    }

    if !included_timers.is_empty() {
        let names: Vec<String> = included_timers
            .iter()
            .filter(|u| !u.name.is_empty())
            .map(|u| language_packages::sanitize_for_comment(&u.name))
            .collect();
        body.push(format!(
            "# Converted from cron: {} timer(s): {}",
            included_timers.len(),
            names.join(", ")
        ));
    }

    // A name the stager refuses, or that is no unit name, is named in a
    // FIXME here: it is no plan request. Every other request is the
    // plan's, enabled with the shared helper or declined with its line.
    for u in included_timers.iter().filter(|u| !u.name.is_empty()) {
        let suffix = if u.cron_expr == "@reboot" {
            "service"
        } else {
            "timer"
        };
        refused_generated_name_fixme(&u.name, suffix, &mut body);
    }
    for decline in plan
        .generated_declined
        .iter()
        .filter(|d| matches!(d.source, GeneratedSource::Cron { .. }))
    {
        body.push(escape_comment_text(
            &declined_line(&decline.unit, UnitAction::Enable, &decline.reason).comment(),
        ));
    }
    let reboot_services: Vec<&str> = plan
        .scheduled
        .iter()
        .map(|p| p.name().as_str())
        .filter(|name| name.ends_with(".service"))
        .collect();
    if !reboot_services.is_empty() {
        body.push(format!(
            "# @reboot cron job(s), boot-triggered oneshot service(s): {}",
            reboot_services.join(", ")
        ));
    }
    body.extend(systemctl_lines(None, &plan.scheduled));

    if !st.at_jobs.is_empty() {
        body.push(format!(
            "# FIXME: {} at job(s) found — convert to systemd timers or cron",
            st.at_jobs.len()
        ));
        for a in &st.at_jobs {
            body.push(format!(
                "#   at job: {}",
                language_packages::sanitize_for_comment(&a.command)
            ));
        }
    }

    section("Scheduled Tasks", body)
}

/// Push a FIXME when the generated unit `name.suffix` is no plan request
/// ([`generated_unit_name`]): the config tree would not stage it under that
/// name ([`staged_unit_file`]), or it is no [`UnitName`], or it starts like
/// an option. The name is escaped as comment text.
fn refused_generated_name_fixme(name: &str, suffix: &str, body: &mut Vec<String>) {
    let shown = language_packages::sanitize_for_comment(name);
    if staged_unit_file(name, suffix).is_none() {
        body.push(format!(
            "# FIXME: timer {shown} not staged: the name is not a single path component"
        ));
    } else if generated_unit_name(name, suffix).is_none() {
        body.push(format!(
            "# FIXME: Timer unit name contains unsafe characters: {shown}"
        ));
    }
}

// --- Config section ---

fn config_section_lines(
    snap: &InspectionSnapshot,
    materialized_roots: Option<&[String]>,
) -> Vec<String> {
    let mut lines = Vec::new();

    // COPY per top-level dir — use materialized roots when available
    // (single source of truth from write_config_tree), fall back to
    // snapshot-derived roots for standalone rendering.
    let config_roots: Vec<String> = match materialized_roots {
        Some(roots) => roots.to_vec(),
        None => config_copy_roots_from_snapshot(snap),
    };

    // Every file the config tree stager refuses or withholds, from the
    // stager's own decision. A GPG key refused by path is left to the GPG
    // section, which names it and keeps it off its `rpm --import` line.
    let unstaged: Vec<_> = unstaged_files(snap)
        .into_iter()
        .filter(|u| !(u.kind == StagedFileKind::GpgKey && matches!(u.why, UnstagedWhy::Refused(_))))
        .collect();

    let has_config_content = !config_roots.is_empty()
        || !unstaged.is_empty()
        || snap
            .config
            .as_ref()
            .is_some_and(|c| c.files.iter().any(|f| f.disposition.is_included()));

    if has_config_content {
        let mut cfg_body: Vec<String> = Vec::new();

        // Config inventory comment
        if let Some(config) = &snap.config {
            let total = config
                .files
                .iter()
                .filter(|f| f.disposition.is_included())
                .count();
            if total > 0 {
                cfg_body.push(format!("# {} config file(s) captured", total));
            }

            let has_diffs = config.files.iter().any(|f| f.diff_against_rpm.is_some());
            if has_diffs {
                cfg_body.push(
                    "# Config diffs (--config-diffs): see audit-report.md and audit-report.html for per-file diffs."
                        .into(),
                );
            }
        }
        if !cfg_body.is_empty() {
            cfg_body.push(String::new());
        }

        // A file the config tree stager refuses or withholds is never
        // written, so say so here.
        for u in &unstaged {
            cfg_body.push(format!(
                "# FIXME: {} {} not copied: {}",
                u.kind.label(),
                language_packages::sanitize_for_comment(&u.path),
                u.why
            ));
        }

        // A root is a bare COPY argument, so it is a proved `CopyToken`.
        let staged = staged_writes(snap);
        for root in &config_roots {
            match CopyToken::parse(root) {
                Ok(root) => {
                    cfg_body.extend(copy_guard(&staged, &format!("/{root}")));
                    cfg_body.push(format!("COPY config/{root}/ /{root}/"));
                }
                Err(e) => cfg_body.push(format!(
                    "# FIXME: config directory /{} not copied: {e}",
                    language_packages::sanitize_for_comment(root)
                )),
            }
        }
        lines.extend(section("Configuration Files", cfg_body));
    }

    // Provisioning: the steps a machine deployed from the image owes for
    // the machine-state files left out. Comments only, so it needs no COPY
    // and stands whatever else the export holds.
    lines.extend(section(
        "Provisioning",
        super::machine_state::containerfile_lines(snap),
    ));

    // CA trust anchors
    if let Some(config) = &snap.config {
        let has_ca = config.files.iter().any(|f| {
            f.disposition.is_included()
                && f.path
                    .trim_start_matches('/')
                    .starts_with("etc/pki/ca-trust/source/anchors/")
        });
        if has_ca {
            let ca_body = vec![
                "# Custom CA certificates detected in /etc/pki/ca-trust/source/anchors/".into(),
                "RUN update-ca-trust".into(),
            ];
            lines.extend(section("CA Trust Store", ca_body));
        }
    }

    // Crypto policy
    lines.extend(crypto_policy_lines(snap));

    // authselect profile: after the COPY, so a custom profile is in place
    lines.extend(super::authselect::authselect_lines(snap));

    lines
}

/// Compute top-level directory roots from included config files in the snapshot.
/// Used as a fallback when materialized roots aren't available (standalone rendering).
/// What a directory `COPY`'s guard says when a directory it writes into
/// is a link in the image: the `COPY` would replace the link with a
/// directory holding only the carried files.
const COPY_REPLACES_LINK: &str = "inspectah: $p is a symlink in the image but a directory on the source host, so the next COPY would replace the link. Move the export's files under it to the path the link points to, or exclude them, then rebuild.";

/// The guard before `COPY config/<dest>/ <dest>/` ([`guard_copy_of`]): a `RUN` refusing a link
/// at `dest` or at any directory below it the staged config tree writes
/// into ([`link_checked`]), placed before the first `COPY` that writes
/// there, since a `COPY` replaces such a link with a directory and a
/// later check would find the directory. Empty when the tree writes
/// nothing under `dest`.
fn copy_guard(staged: &StagedWrites<'_>, dest: &str) -> Vec<String> {
    let prefix = format!("{dest}/");
    let files: Vec<&str> = staged
        .writes
        .iter()
        .filter(|(d, w)| w.source.in_config_tree() && d.as_str().starts_with(&prefix))
        .map(|(d, _)| d.as_str())
        .collect();
    guard_copy_of(dest, &files)
}

/// The guard before a `COPY` into `dest` that writes `files`: a `RUN`
/// refusing a link at `dest` or at any directory above a file below it
/// ([`link_checked`]). Empty when `files` is.
fn guard_copy_of(dest: &str, files: &[&str]) -> Vec<String> {
    if files.is_empty() {
        return Vec::new();
    }
    let checked = link_checked(&[dest], files);
    if checked.is_empty() {
        return Vec::new();
    }
    run_chain(vec![link_refusal(&checked, COPY_REPLACES_LINK)])
}

fn config_copy_roots_from_snapshot(snap: &InspectionSnapshot) -> Vec<String> {
    let config = match &snap.config {
        Some(c) => c,
        None => return Vec::new(),
    };

    let mut roots: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for f in &config.files {
        if !f.disposition.is_included() {
            continue;
        }
        let rel = f.path.trim_start_matches('/');
        // The stager writes nothing for a refused path, so it adds no root.
        if rel.is_empty() || validate_path(rel).is_err() {
            continue;
        }
        if let Some(top) = rel.split('/').next() {
            roots.insert(top.to_string());
        }
    }
    roots.into_iter().collect()
}

fn crypto_policy_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let config = match &snap.config {
        Some(c) => c,
        None => return Vec::new(),
    };

    for f in &config.files {
        if f.path == "/etc/crypto-policies/config" && f.disposition.is_included() {
            let policy = f
                .content
                .lines()
                .next()
                .unwrap_or("")
                .split('#')
                .next()
                .unwrap_or("")
                .trim();
            if policy.is_empty() || policy == "DEFAULT" {
                return Vec::new();
            }
            if !is_valid_tuned_profile(policy) {
                return vec![
                    format!(
                        "# WARNING: crypto policy name contains unexpected characters, skipped: {:?}",
                        policy
                    ),
                    String::new(),
                ];
            }
            return vec![
                format!("# System crypto policy: {policy}"),
                format!("RUN update-crypto-policies --set {policy}"),
                String::new(),
            ];
        }
    }
    Vec::new()
}

// --- Containers section ---

fn containers_section_lines(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Vec<String> {
    let mut lines = Vec::new();
    let containers = match &snap.containers {
        Some(c) => c,
        None => return lines,
    };

    let included_quadlets: usize = containers
        .quadlet_units
        .iter()
        .filter(|u| u.disposition.is_included())
        .count();
    let included_flatpaks: usize = containers
        .flatpak_apps
        .iter()
        .filter(|a| a.disposition.is_included())
        .count();

    if included_quadlets == 0 && included_flatpaks == 0 {
        return lines;
    }

    let mut body: Vec<String> = Vec::new();
    if included_quadlets > 0 {
        let staged = super::configtree::staged_quadlets(snap);
        let files: Vec<&str> = staged.keys().map(Destination::as_str).collect();
        body.extend(guard_copy_of(super::configtree::QUADLET_DIR, &files));
        body.push("COPY quadlet/ /etc/containers/systemd/".into());
    }
    if included_flatpaks > 0 {
        // The provisioning service is a plan request (§ 10.2 item 3): its
        // COPY and its enable sit together here, after the unit state
        // section, only when the plan enables it; a declined request is
        // named here.
        let plan = plan_units(snap, &staged_writes(snap), uploads);
        if !plan.workloads.is_empty() {
            body.push("# Flatpak applications: installed on first boot via oneshot service".into());
        }
        for decline in plan
            .generated_declined
            .iter()
            .filter(|d| d.source == GeneratedSource::FlatpakProvisioning)
        {
            body.push(escape_comment_text(
                &declined_line(&decline.unit, UnitAction::Enable, &decline.reason).comment(),
            ));
        }
        body.push("# Manifest: flatpak/flatpak-install.json".into());
        body.push("COPY flatpak/ /usr/share/inspectah/flatpak/".into());
        if !plan.workloads.is_empty() {
            body.push(
                "COPY flatpak/flatpak-provision.service /etc/systemd/system/flatpak-provision.service"
                    .into(),
            );
            body.extend(systemctl_lines(None, &plan.workloads));
        }
    }
    let total_workloads = included_quadlets + included_flatpaks;
    lines.extend(section(
        &format!("Container Workloads ({total_workloads})"),
        body,
    ));
    lines
}

// --- Compose comment block (reference-only) ---

/// Generates a Containerfile comment block for detected compose stacks.
///
/// No COPY or RUN directives — compose is reference-only. The comment
/// lists detected stacks and nudges toward Quadlet migration.
fn compose_comment_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let mut lines = Vec::new();
    let containers = match &snap.containers {
        Some(c) => c,
        None => return lines,
    };

    let compose_files: Vec<_> = containers
        .compose_files
        .iter()
        .filter(|c| c.disposition.is_included())
        .collect();

    if compose_files.is_empty() {
        return lines;
    }

    let mut body: Vec<String> = vec![
        "# === Compose stacks detected ===".into(),
        "# The following compose stacks were running on the source host.".into(),
        "# These are application workloads, not OS configuration.".into(),
        "# See compose/ in the build context for the original files.".into(),
        "#".into(),
        "# Consider converting to Quadlet units \u{2014} .container files under".into(),
        "# /etc/containers/systemd/ that let systemd manage your container".into(),
        "# workloads natively.".into(),
        "#   man quadlet(5)".into(),
        "#   https://docs.podman.io/en/latest/markdown/podman-systemd.unit.5.html".into(),
        "#   https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/10/html/building_running_and_managing_containers/porting-containers-to-systemd-using-podman".into(),
        "#".into(),
    ];

    for cf in &compose_files {
        let svc_count = cf.images.len();
        let svc_label = if svc_count == 1 {
            "1 service".to_string()
        } else {
            format!("{svc_count} services")
        };
        // Sanitize path for comment rendering: replace control characters
        // and newlines to prevent comment injection.
        let safe_path: String = cf
            .path
            .chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .collect();
        body.push(format!("#   - /{safe_path} ({svc_label})"));
    }

    lines.extend(section("Compose Stacks (reference only)", body));
    lines
}

// --- Non-RPM Software section ---

fn non_rpm_section_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let mut lines = Vec::new();

    // Language package sections (executable, not advisory).
    let lang_lines = language_packages::language_package_lines(snap);
    if !lang_lines.is_empty() {
        lines.extend(section("Language Packages", lang_lines));
    }

    // Unmanaged files section (opt-in via --include-unmanaged)
    lines.extend(super::unmanaged::unmanaged_file_lines(snap));

    // Remaining non-RPM items that aren't language packages
    // (ELF binaries, .env files, git repos — still advisory).
    let nrs = match &snap.non_rpm_software {
        Some(n) => n,
        None => return lines,
    };

    // An item an operator or a default excluded gets no stub: the stubs
    // follow the row's decision as refine's projection writes it, so
    // excluding one of two same-name binaries drops only its own lines.
    let migration_items: Vec<_> = nrs
        .items
        .iter()
        .filter(|item| {
            item.review_status == "migration_planned"
                && !language_packages::is_language_env(item)
                && !(item.disposition.is_decided() && !item.disposition.is_included())
        })
        .collect();

    if migration_items.is_empty() {
        return lines;
    }

    let mut body: Vec<String> = Vec::new();
    body.push(
        "# WARNING: These stubs are advisory — source files are NOT in the build context.".into(),
    );
    body.push("# You must manually stage each referenced file/package before building.".into());
    body.push("#".into());

    for item in &migration_items {
        let note = if item.notes.is_empty() {
            String::new()
        } else {
            format!(" — {}", item.notes)
        };

        if (item.lang == "go" || item.method == "go binary") && item.r#static {
            let dest = std::path::Path::new(&item.path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            body.push(format!(
                "# COPY {} /usr/local/bin/{}{}",
                item.path, dest, note
            ));
        } else if item.lang == "shell" || item.path.ends_with(".sh") {
            let dest = std::path::Path::new(&item.path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            body.push(format!(
                "# COPY {} /usr/local/bin/{}{}",
                item.path, dest, note
            ));
        } else if !item.shared_libs.is_empty() {
            body.push(format!(
                "# {} — dynamic binary, shared libs: {}{}",
                item.path,
                item.shared_libs.join(", "),
                note
            ));
            body.push("# Dependency analysis required before COPY".into());
        } else if item.r#static {
            let dest = std::path::Path::new(&item.path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            body.push(format!(
                "# COPY {} /usr/local/bin/{}{}",
                item.path, dest, note
            ));
        } else {
            body.push(format!(
                "# {} ({}) — review required for migration{}",
                item.path, item.method, note
            ));
        }
    }
    lines.extend(section("Non-RPM Software (migration planned)", body));
    lines
}

// Users section — delegated to render::users::render_containerfile_users()

// --- Kernel/Boot section ---

/// The `config.files` entry of `profile`'s own `tuned.conf`, when that
/// entry exists and the export is not carrying it.
///
/// `None` covers both the stock-profile case (no entry under
/// `/etc/tuned/<profile>/`, because nothing there was collected) and the
/// included case, which are the two ways activation is consistent.
fn excluded_tuned_profile_file<'a>(
    snap: &'a InspectionSnapshot,
    profile: &str,
) -> Option<&'a inspectah_core::types::config::ConfigFileEntry> {
    let path = format!("/etc/tuned/{profile}/tuned.conf");
    let entry = snap
        .config
        .as_ref()?
        .files
        .iter()
        .find(|f| f.path == path)?;
    (!entry.disposition.is_included()).then_some(entry)
}

fn kernel_boot_section_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let kb = match &snap.kernel_boot {
        Some(k) => k,
        None => return Vec::new(),
    };

    // Compute all sub-section content first, then only emit the
    // outer header if there's actual content to show.
    let mut body = Vec::new();

    // Kernel arguments, when the stager writes the kargs file: one it
    // withholds is named in the config section's FIXME.
    if is_staged(&staged_writes(snap), KARGS_PATH) {
        body.push("# Kernel Arguments (bootc-native kargs.d)".into());
        body.push(
            "# These are applied at install and honored across image upgrades. See bootc documentation:"
                .into(),
        );
        body.push("# https://containers.github.io/bootc/building/kernel-arguments.html".into());
        body.push("RUN mkdir -p /usr/lib/bootc/kargs.d".into());
        body.push(
            "COPY config/usr/lib/bootc/kargs.d/inspectah-migrated.toml /usr/lib/bootc/kargs.d/"
                .into(),
        );
    }

    // Tuned — gated on include flag (set by collectors / aggregate merge).
    // The profile's own file is a `config.files` entry with its own
    // decision, so activation can outlive the file: when the operator
    // excluded it, naming the profile would point the image at a file it
    // does not carry.
    let tuned_included = kb.tuned_disposition.is_included();
    if tuned_included && !kb.tuned_active.is_empty() {
        if !is_valid_tuned_profile(&kb.tuned_active) {
            body.push(format!(
                "# FIXME: tuned profile name contains unsafe characters: {:?}",
                kb.tuned_active
            ));
        } else if let Some(entry) = excluded_tuned_profile_file(snap, &kb.tuned_active) {
            // Name the Configuration Files row only when refine can include
            // it: an advisory or inventory row, or a locked one, refuses.
            let excluded = &entry.path;
            let toggleable = matches!(
                entry.disposition,
                inspectah_core::types::Disposition::Decided { .. }
            ) && !entry.disposition.is_locked();
            body.push(if toggleable {
                format!(
                    "# FIXME: include {excluded} under Configuration Files or activate a stock \
                     profile; the active profile is custom and its file is excluded"
                )
            } else {
                format!(
                    "# FIXME: activate a stock profile; the active profile is custom and its \
                     file {excluded} is not carried, and refine cannot include its \
                     Configuration Files row"
                )
            });
        } else {
            body.push(format!("# Tuned profile: {}", kb.tuned_active));
            body.push(format!(
                "RUN echo \"{}\" > /etc/tuned/active_profile",
                kb.tuned_active
            ));
            body.push("RUN echo \"manual\" > /etc/tuned/profile_mode".into());
        }
    }

    section("Kernel and Boot Configuration", body)
}

// --- Security & Access Control section ---

/// Protocols a port label renders with: the two the collector reads from
/// `semanage port -l -C`. semanage also takes `dccp` and `sctp`, but no scan
/// records them.
const PORT_LABEL_PROTOCOLS: [&str; 2] = ["tcp", "udp"];

/// The port numbers `semanage port` accepts.
const PORT_NUMBERS: std::ops::RangeInclusive<u16> = 1..=u16::MAX;

/// `port` as semanage takes it: one number, or an ascending `low-high`
/// range, each in [`PORT_NUMBERS`] and written in decimal digits only.
fn port_operand_ok(port: &str) -> bool {
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u16>().ok())
            .flatten()
            .filter(|n| PORT_NUMBERS.contains(n))
    };
    match port.split_once('-') {
        None => number(port).is_some(),
        Some((low, high)) => matches!((number(low), number(high)), (Some(l), Some(h)) if l <= h),
    }
}

/// Whether a port label renders as a `semanage port` command rather than a
/// FIXME. The install precondition and the port loop read the same answer, so
/// the block never installs `semanage` for a command it will not emit.
///
/// The three operands are written unquoted, so each is held to the values
/// semanage takes rather than to the shell-safety check alone, which admits
/// glob characters and words semanage refuses.
fn port_label_renders(pl: &inspectah_core::types::selinux::SelinuxPortLabel) -> bool {
    PORT_LABEL_PROTOCOLS.contains(&pl.protocol.as_str())
        && port_operand_ok(&pl.port)
        && is_shell_operand(&pl.label_type)
        && super::selinux::bare_token_fault(&pl.label_type).is_none()
}

/// `names` as Rust string literals, comma-separated: each reads as one
/// value, and a line terminator or control in it is written as an escape,
/// so it cannot end the comment it is in.
fn quoted_list(names: &[&str]) -> String {
    names
        .iter()
        .map(|n| format!("{n:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn selinux_section_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let sel = match &snap.selinux {
        Some(s) => s,
        None => return Vec::new(),
    };

    // Compute all sub-section content first, then only emit the
    // outer header if there's actual content to show.
    let mut body = Vec::new();

    // A module name comes from a directory entry in the host's store, or
    // from an imported snapshot, and can hold anything. Only a name
    // libsemanage accepts goes into a command suggestion, written or
    // implied (`semodule -c -E <name>`): an operator uncommenting one, or
    // running it on the host, would otherwise run what the name holds. Any
    // other name is quoted in a FIXME of its own, which stays one comment
    // line whatever it contains.
    let (custom, custom_refused): (Vec<&str>, Vec<&str>) = sel
        .custom_modules
        .iter()
        .map(String::as_str)
        .partition(|name| is_module_name(name));

    // The snapshot names the modules but does not hold them, so the export
    // cannot carry them: name each and say how to get it from the host.
    if !custom.is_empty() {
        body.push(format!(
            "# FIXME: {} custom SELinux policy module(s) not carried: {}",
            custom.len(),
            custom.join(", ")
        ));
    }
    if !custom_refused.is_empty() {
        body.push(format!(
            "# FIXME: {} custom SELinux policy module(s) whose name libsemanage does not \
             accept, not carried, no command suggested: {}",
            custom_refused.len(),
            quoted_list(&custom_refused)
        ));
    }
    if !custom.is_empty() {
        body.push(
            "# On the host, `semodule -c -E <name>` writes <name>.cil. Put each file in".into(),
        );
        body.push("# config/selinux/ and uncomment the two lines below.".into());
        body.push("# COPY config/selinux/ /tmp/selinux/".into());
        body.push("# RUN semodule -i /tmp/selinux/*.cil && rm -rf /tmp/selinux/".into());
    }

    // Modules turned off with `semodule -d`. Named, with the command
    // commented out rather than run: a module the target's policy does not
    // ship fails the build, disabling a base module changes confinement
    // for everything it covers, and a fleet aggregate does not record
    // which hosts disabled it. A custom one is not in the image at all
    // until it is carried, so it has to be installed first.
    let (disabled, disabled_refused): (Vec<_>, Vec<_>) = sel
        .disabled_modules
        .iter()
        .partition(|m| is_module_name(&m.name));
    if !disabled.is_empty() {
        let names: Vec<&str> = disabled.iter().map(|m| m.name.as_str()).collect();
        body.push(format!(
            "# FIXME: {} SELinux policy module(s) disabled on the host with `semodule -d`, \
             not carried: {}",
            names.len(),
            names.join(", ")
        ));
    }
    if !disabled_refused.is_empty() {
        let names: Vec<&str> = disabled_refused.iter().map(|m| m.name.as_str()).collect();
        body.push(format!(
            "# FIXME: {} SELinux policy module(s) disabled on the host whose name libsemanage \
             does not accept, no command suggested: {}",
            names.len(),
            quoted_list(&names)
        ));
    }
    if !disabled.is_empty() {
        let local: Vec<&str> = disabled
            .iter()
            .filter(|m| m.origin == ModuleOrigin::Local)
            .map(|m| m.name.as_str())
            .collect();
        if !local.is_empty() {
            body.push(format!(
                "# Custom, so install it first (`semodule -c -E <name>` on the host writes \
                 <name>.cil): {}",
                local.join(", ")
            ));
        }
        let flags: Vec<String> = disabled.iter().map(|m| format!("-d {}", m.name)).collect();
        body.push(format!("# RUN semodule {}", flags.join(" ")));
    }

    // Booleans set persistently on the host. `setsebool -P` writes the
    // image's policy store at build time (it succeeds in a container
    // build), so each one is carried as the command that set it. A name
    // outside the policy's boolean grammar is never a boolean the target
    // defines and could be a shell glob, so it is named instead. A boolean
    // a fleet's hosts set differently is named with the hosts on each
    // side and not set: running both values would let host order choose.
    let booleans = sel.boolean_overrides.len() + sel.boolean_conflicts.len();
    if booleans > 0 {
        body.push(format!(
            "# {booleans} SELinux boolean(s) set persistently on the host"
        ));
        for b in &sel.boolean_overrides {
            if is_boolean_name(&b.name) {
                body.push(format!("RUN setsebool -P {} {}", b.name, b.value_word()));
            } else {
                body.push(format!(
                    "# FIXME: boolean name is not an SELinux boolean name, skipped: {:?}={}",
                    b.name,
                    b.value_word()
                ));
            }
        }
        for c in &sel.boolean_conflicts {
            body.push(format!(
                "# FIXME: boolean {} is set differently across hosts, not carried: \
                 on on {}; off on {}",
                c.name,
                c.on_hosts.join(", "),
                c.off_hosts.join(", ")
            ));
        }
    }

    // The fcontext rules, and the precondition that installs the tool their
    // commands need. The precondition sits here rather than beside the port
    // labels because it has to precede whichever `semanage` command the block
    // emits first (spec § 3.1).
    let fcontext = super::selinux::render_fcontext_rules(snap);
    // Only the port labels the operator kept in refine: an excluded label
    // renders no command, so it must not pull in the install either.
    let port_labels: Vec<_> = sel
        .port_labels
        .iter()
        .filter(|pl| pl.disposition.is_included())
        .collect();
    let ports_need_semanage = port_labels.iter().any(|pl| port_label_renders(pl));
    body.extend(fcontext.preamble);
    if fcontext.emits_command || ports_need_semanage {
        body.extend(
            super::selinux::INSTALL_PRECONDITION
                .iter()
                .map(|l| (*l).to_string()),
        );
    }
    body.extend(fcontext.rules);

    if !port_labels.is_empty() {
        body.push(format!(
            "# {} custom SELinux port label(s) detected",
            port_labels.len()
        ));
        for pl in &port_labels {
            if port_label_renders(pl) {
                body.push(format!(
                    "RUN semanage port -a -t {} -p {} {}",
                    pl.label_type, pl.protocol, pl.port
                ));
            } else {
                body.push(format!(
                    "# FIXME: port label is not one semanage port takes, skipped: {:?} {:?} {:?}",
                    pl.label_type, pl.protocol, pl.port
                ));
            }
        }
    }

    if sel.fips_mode {
        body.push(
            "# FIXME: host has FIPS mode enabled — enable FIPS in the bootc image via fips-mode-setup"
                .into(),
        );
    }

    section("Security & Access Control", body)
}

// --- Secrets comment lines ---

fn secrets_comment_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let mut excluded = Vec::new();
    let mut flagged = Vec::new();

    for finding in &snap.redactions {
        if finding.source != "file" {
            continue;
        }
        match finding.kind {
            RedactionKind::Excluded => excluded.push(finding),
            RedactionKind::Flagged => flagged.push(finding),
            RedactionKind::Inline => {}
        }
    }

    if excluded.is_empty() && flagged.is_empty() {
        return Vec::new();
    }

    let mut lines = Vec::new();
    if !excluded.is_empty() {
        let mut body = vec![format!(
            "# {} file(s) excluded from the image for security:",
            excluded.len()
        )];
        for f in &excluded {
            body.push(format!("#   {} ({})", f.path, f.remediation));
        }
        body.push("# See secrets-review.md for details and remediation steps.".into());
        lines.extend(section("Secrets: Excluded Files", body));
    }
    if !flagged.is_empty() {
        let mut body = vec![format!(
            "# {} file(s) flagged for manual review:",
            flagged.len()
        )];
        for f in &flagged {
            body.push(format!("#   {}", f.path));
        }
        body.push("# See secrets-review.md for details.".into());
        lines.extend(section("Secrets: Flagged for Review", body));
    }
    lines
}

// --- /var directory provisioning ---

/// The comment that precedes a provisioned directory whose source-host
/// creator this export does not carry.
/// `creator` is host-sourced in every case the caller can reach: a
/// tmpfiles.d fragment path, a unit filename, or a package name, each an
/// unrestricted `String` inside `VarDirBacking`. This comment goes into
/// `migrated-var.conf`, where a newline ends the comment and promotes
/// the rest to a directive, so it is escaped rather than refused: a
/// comment that only labels cannot execute once its newline is gone, and
/// refusing would cost the operator the reason for a line they are being
/// asked to act on.
fn lost_creator_comment(path: &ExportPath, creator: &str) -> String {
    let path = path.as_str();
    let creator = super::language_packages::sanitize_for_comment(creator);
    format!("# {path}: created on the host by {creator}, which this export does not carry")
}

/// The tmpfiles.d prefix that makes a mode, user or group field apply
/// only when the line creates the directory (systemd `v252`, § 12 Q6).
const CREATE_ONLY: &str = ":";

/// The `d` entry of a `/var` line, from the plan (§ 5.6): active for a
/// provisioned directory, commented for an advisory one.
///
/// Every field is a proved type: the path an [`ExportPath`], the mode a
/// `Mode`, and the owner and group a `root`, a validated account name
/// or a number ([`Subject::tmpfiles_field`]). tmpfiles.d records are
/// newline-separated and their fields whitespace-separated, so an
/// unproved value in any field could end the record. A create-only line
/// prefixes all three of mode, user and group.
fn var_dir_line(path: &ExportPath, line: &VarLine) -> String {
    let prefix = if line.create_only { CREATE_ONLY } else { "" };
    format!(
        "d {} {prefix}{} {prefix}{} {prefix}{} -",
        path.as_str(),
        line.mode,
        line.owner.tmpfiles_field(),
        line.group.tmpfiles_field()
    )
}

/// Why a directory got an instruction instead of a build step.
const REFUSED_PATH_REASON: &str =
    "its path has characters this export will not write into a build instruction";

/// The line a directory renders in place of its `d` entry when one of
/// its own fields is refused.
///
/// Rejection is rejection: there is no sanitized form of a path that
/// names the directory the host had, and no stand-in for a mode that is
/// still the host's mode, so the export hands the operator an
/// instruction instead of writing a build step it cannot vouch for. The
/// path is escaped rather than refused here because this line is a
/// comment, and naming the directory is the whole point of it.
fn refused_field_comment(path: &str, reason: &str) -> String {
    format!(
        "# FIXME: create {} by hand; {reason}",
        super::language_packages::sanitize_for_comment(path)
    )
}

/// The two-line FIXME an `Unresolved` directory renders: an imperative
/// instruction naming the cause (§ 5.6), then the plan's advisory `d`
/// line to uncomment.
///
/// Both `migrated-var.conf` and the Containerfile's Storage block carry
/// it, so the wording is produced in one place.
///
/// `path` and the line's fields are proved, not escaped: the commented
/// `d` line exists to be uncommented, so it has to be a line that is safe
/// once the `#` comes off.
fn unresolved_fixme_lines(
    path: &ExportPath,
    line: &VarLine,
    creator: &str,
    reason: UnresolvedReason,
) -> Vec<String> {
    debug_assert_eq!(line.kind, VarLineKind::Advisory);
    vec![
        format!(
            "# FIXME: confirm the base image creates {}; on the host {} created it and {}; \
             if the base does not, uncomment the next line",
            path.as_str(),
            super::language_packages::sanitize_for_comment(creator),
            reason.reason_text()
        ),
        format!("#{}", var_dir_line(path, line)),
    ]
}

/// Generate tmpfiles.d conf content for the /var directories this export
/// has to provision or cannot resolve.
///
/// `Provision` gets an active `d` line from the ownership plan's
/// `var_lines`, preceded by the lost-creator comment when the verdict
/// named a creator the export drops; a directory whose ownership the scan
/// could not read gets the plan's create-only line. `Unresolved` gets the
/// two-line FIXME and no active line. `Carried` gets nothing: a creator
/// the export carries already makes the directory, and a second `d` line
/// would duplicate it.
///
/// Returns `None` when no directory produces a line.
pub(crate) fn render_tmpfiles_conf(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> Option<String> {
    var_conf(snap, &OwnershipPlan::from_snapshot(snap, uploads), uploads)
}

/// [`render_tmpfiles_conf`] for a render that already holds its plan.
fn var_conf(
    snap: &InspectionSnapshot,
    plan: &OwnershipPlan,
    uploads: &VerifiedUploads,
) -> Option<String> {
    let storage = snap.storage.as_ref()?;
    let var_lines = var_lines_by_path(plan);
    let mut lines = Vec::new();

    for (d, outcome) in var_dirs_by_path(storage, snap, uploads) {
        match &outcome.outcome {
            EffectiveBacking::Carried => {}
            EffectiveBacking::Provision { lost } => {
                let Ok(path) = ExportPath::parse(&d.path) else {
                    lines.push(refused_field_comment(&d.path, REFUSED_PATH_REASON));
                    continue;
                };
                if let Some(creator) = lost {
                    lines.push(lost_creator_comment(&path, creator));
                }
                let line = var_lines
                    .get(d.path.as_str())
                    .expect("the plan has a line for every provisioned directory");
                debug_assert_eq!(line.kind, VarLineKind::Provision);
                lines.push(var_dir_line(&path, line));
            }
            EffectiveBacking::Unresolved { creator, reason } => {
                let Ok(path) = ExportPath::parse(&d.path) else {
                    lines.push(refused_field_comment(&d.path, REFUSED_PATH_REASON));
                    continue;
                };
                let line = var_lines
                    .get(d.path.as_str())
                    .expect("the plan has a line for every unresolved directory");
                lines.extend(unresolved_fixme_lines(&path, line, creator, *reason));
            }
        }
    }

    if lines.is_empty() {
        return None;
    }

    Some(super::comment::join_lines(&lines) + "\n")
}

/// The plan's `/var` lines by directory path.
fn var_lines_by_path(plan: &OwnershipPlan) -> std::collections::HashMap<&str, &VarLine> {
    plan.var_lines
        .iter()
        .map(|line| (line.path.as_str(), line))
        .collect()
}

/// Every `/var` directory with its verdict, sorted by path (§ 5.6), so a
/// kept parent's line precedes its leaf's.
fn var_dirs_by_path<'a>(
    storage: &'a inspectah_core::types::storage::StorageSection,
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> Vec<(
    &'a inspectah_core::types::storage::VarDirectory,
    VarDirOutcome,
)> {
    let mut dirs: Vec<_> = storage
        .var_directories
        .iter()
        .zip(effective_var_backing(snap, uploads))
        .inspect(|(d, outcome)| debug_assert_eq!(d.path, outcome.path))
        .collect();
    dirs.sort_by(|(a, _), (b, _)| a.path.cmp(&b.path));
    dirs
}

fn var_dir_section_lines(
    snap: &InspectionSnapshot,
    plan: &OwnershipPlan,
    tmpfiles_staged: bool,
    uploads: &VerifiedUploads,
) -> Vec<String> {
    let storage = match &snap.storage {
        Some(s) => s,
        None => return Vec::new(),
    };

    let var_lines = var_lines_by_path(plan);
    let mut body = Vec::new();

    if tmpfiles_staged {
        body.push("# /var directories provisioned via tmpfiles.d".into());
        body.push(
            "COPY config/usr/lib/tmpfiles.d/migrated-var.conf /usr/lib/tmpfiles.d/migrated-var.conf"
                .into(),
        );
    }

    for (d, outcome) in var_dirs_by_path(storage, snap, uploads) {
        // A provisioned directory's line is in the tmpfiles.d conf.
        if let EffectiveBacking::Unresolved { creator, reason } = &outcome.outcome {
            let Ok(path) = ExportPath::parse(&d.path) else {
                body.push(refused_field_comment(&d.path, REFUSED_PATH_REASON));
                continue;
            };
            let line = var_lines
                .get(d.path.as_str())
                .expect("the plan has a line for every unresolved directory");
            body.extend(unresolved_fixme_lines(&path, line, creator, *reason));
        }
    }

    section("/var directory provisioning", body)
}

// --- Epilogue ---

fn tmpfiles_lines() -> Vec<String> {
    // Placeholder — no content to emit yet. When systemd-tmpfiles
    // directives are captured by the inspector, content will be
    // rendered here conditionally. Until then, emit nothing.
    Vec::new()
}

// --- System accounts and their sysusers.d declarations (spec § 5.3) ---

/// The sysusers.d file the accounts block mirrors each account it creates
/// into, at the id the build gave it.
const ACCOUNTS_MIRROR: &str = "/usr/lib/sysusers.d/inspectah-accounts.conf";

/// Where the sysusers block moves the mirror while it reads every other
/// declaration, so the glob does not list it and it is read last.
const ACCOUNTS_MIRROR_ASIDE: &str = "/tmp/inspectah-accounts.conf";

/// Where packages declare their accounts.
const PACKAGE_SYSUSERS_DIR: &str = "/usr/lib/sysusers.d";

/// Where a same-named file replaces a package's sysusers.d file whole.
const OVERRIDE_SYSUSERS_DIR: &str = "/etc/sysusers.d";

/// One shell command, as lines, joined into a `RUN` by [`run_chain`].
type ShellCommand = Vec<String>;

/// Join `commands` into one `RUN`: the first opens with `RUN `, each
/// later one with ` && `, and every line but the last continues with
/// ` \`. Each command's continuation lines carry their own indent, which
/// `RUN ` and ` && ` (both four columns) line up with.
fn run_chain(commands: Vec<ShellCommand>) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for (i, command) in commands.into_iter().enumerate() {
        let opener = if i == 0 { "RUN " } else { " && " };
        if let Some(last) = lines.last_mut() {
            last.push_str(" \\");
        }
        for (j, line) in command.into_iter().enumerate() {
            lines.push(if j == 0 {
                format!("{opener}{line}")
            } else {
                line
            });
        }
    }
    lines
}

/// The commands that create one accounts-block entry when the image
/// lacks it and mirror it in [`ACCOUNTS_MIRROR`]. One `if` per account:
/// `&&` and `||` have equal precedence in `sh`, so a bare
/// `getent || add` chain would carry on past a refused `groupadd`.
fn account_command(account: &SystemAccount) -> ShellCommand {
    match account {
        SystemAccount::Group { name, gid } => {
            let name = name.as_str();
            // A group a fleet left unpinned is created without `-g` and
            // mirrored at the gid the image gave it.
            let (add, refused, mirrored) = match gid {
                Some(gid) => (
                    format!("groupadd -r -g {gid} {name}"),
                    format!("gid {gid} is taken in the image"),
                    gid.to_string(),
                ),
                None => (
                    format!("groupadd -r {name}"),
                    "groupadd failed".to_string(),
                    format!("$(getent group {name} | cut -d: -f3)"),
                ),
            };
            vec![
                format!("if ! getent group {name} >/dev/null; then \\"),
                format!("      {add} \\"),
                format!(
                    "        || {{ echo \"inspectah: group {name}: {refused}\" >&2; exit 1; }}; \\"
                ),
                format!("      echo \"g {name} {mirrored}\" >> {ACCOUNTS_MIRROR}; \\"),
                "    fi".to_string(),
            ]
        }
        SystemAccount::User {
            name,
            uid,
            primary_group,
            home,
            shell,
        } => {
            let (name, group) = (name.as_str(), primary_group.as_str());
            let (home, shell) = (home.as_str(), shell.as_str());
            // As for a group: no `-u` for a user a fleet left unpinned.
            let (uid_flag, refused, mirrored) = match uid {
                Some(uid) => (
                    format!("-u {uid} "),
                    format!("uid {uid} is taken in the image"),
                    uid.to_string(),
                ),
                None => (
                    String::new(),
                    "useradd failed".to_string(),
                    format!("$(id -u {name})"),
                ),
            };
            vec![
                format!("if ! getent passwd {name} >/dev/null; then \\"),
                format!("      useradd -r -M {uid_flag}-g {group} -d {home} -s {shell} {name} \\"),
                format!(
                    "        || {{ echo \"inspectah: user {name}: {refused}\" >&2; exit 1; }}; \\"
                ),
                format!(
                    "      echo \"u {name} {mirrored}:$(getent group {group} | cut -d: -f3) - {home} {shell}\" \\"
                ),
                format!("        >> {ACCOUNTS_MIRROR}; \\"),
                "    fi".to_string(),
            ]
        }
    }
}

/// The accounts block: every system account the plan creates, groups
/// first and fixed ids before unpinned ones in each namespace, at the
/// source host's ids, before any package can allocate one.
/// Every account line comes from the plan. `listed` holds a fleet's
/// account listing comments ([`super::fleet_notices::account_comments`]);
/// the one for each account the block creates is printed ahead of the
/// `RUN`, in the order the block creates them, since a comment cannot sit
/// inside a continued `RUN`. When the users block's lines go here too
/// ([`ContainerfileUserPlan::creates_before_packages`]), the block is the
/// fleet's one accounts phase ([`accounts_phase_lines`]).
fn accounts_section_lines(
    plan: &OwnershipPlan,
    users: &ContainerfileUserPlan,
    listed: &[AccountComment],
) -> Vec<String> {
    if users.creates_before_packages() {
        return accounts_phase_lines(plan, users, listed);
    }
    if plan.create.is_empty() {
        return Vec::new();
    }
    let mut body = vec![
        "# Accounts carried files need, created at the source host's ids before".to_string(),
        "# any package can allocate them. Each stops the build if its id is taken.".to_string(),
    ];
    body.extend(plan.create.iter().flat_map(|a| account_comments(a, listed)));
    body.extend(run_chain(plan.create.iter().map(account_command).collect()));
    section("System Accounts", body)
}

/// The comment lines before the accounts phase's own lines.
const ACCOUNTS_PHASE_COMMENT: [&str; 5] = [
    "# Every account the build creates, system accounts and local users, in one",
    "# phase before any package can allocate an id: groups with a fixed gid, then",
    "# the other groups, then users with a fixed uid, then the other users. So no",
    "# account created without a fixed id can take a fixed one. An account with a",
    "# fixed id stops the build if the image already uses that id differently.",
];

/// A fleet's accounts phase under image delivery (convergence spec
/// § 6.10, decision 58): the accounts block's system accounts and the
/// users block's group and `useradd` lines, step by step in
/// [`CreationStep::ORDER`], all before the packages. Each step's system
/// accounts are one `RUN`, with their listing comments ahead of it; the
/// local lines keep their own form and comments. Passwords, homes and
/// keys stay in the users block after the packages.
fn accounts_phase_lines(
    plan: &OwnershipPlan,
    users: &ContainerfileUserPlan,
    listed: &[AccountComment],
) -> Vec<String> {
    let step_of = |a: &SystemAccount| match a {
        SystemAccount::Group { gid, .. } => CreationStep::group(gid.is_some()),
        SystemAccount::User { uid, .. } => CreationStep::user(uid.is_some()),
    };
    let mut body: Vec<String> = ACCOUNTS_PHASE_COMMENT
        .iter()
        .map(|l| l.to_string())
        .collect();
    body.extend(users.intro_lines());
    for step in CreationStep::ORDER {
        let system: Vec<&SystemAccount> =
            plan.create.iter().filter(|a| step_of(a) == step).collect();
        body.extend(system.iter().flat_map(|a| account_comments(a, listed)));
        body.extend(run_chain(system.into_iter().map(account_command).collect()));
        body.extend(users.step_lines(step, listed));
    }
    section("Accounts", body)
}

/// The listing comments for one system account.
fn account_comments<'a>(
    account: &'a SystemAccount,
    listed: &'a [AccountComment],
) -> impl Iterator<Item = String> + 'a {
    let (namespace, name) = match account {
        SystemAccount::Group { name, .. } => (AccountNamespace::Group, name),
        SystemAccount::User { name, .. } => (AccountNamespace::User, name),
    };
    listed
        .iter()
        .filter(move |c| c.namespace == namespace && c.name == name.as_str())
        .map(|c| c.line.clone())
}

/// The `awk` lines both sysusers.d programs open with: the characters a
/// field's quoting uses, made with `sprintf` so no quote or backslash
/// sits in the program text; `fields`, which splits a line the way the
/// scan's `sysusers_fields` and `systemd-sysusers` do (a `"..."` or
/// `'...'` run is one piece of a field with its quotes removed, a
/// backslash takes the next character as it is, and an unterminated
/// quote or a trailing backslash refuses the line with `-1`), leaving
/// each field unquoted in `F`, where it starts in `S` and where it ends
/// in `E`; and a rule that parses every line into `n` fields of type `t`
/// (`n` is 0 for a comment).
const SYSUSERS_FIELDS_AWK: [&str; 24] = [
    "        BEGIN { bs = sprintf(\"%c\", 92); dq = sprintf(\"%c\", 34); sq = sprintf(\"%c\", 39); tab = sprintf(\"%c\", 9); cr = sprintf(\"%c\", 13) } \\",
    "        function fields(s,    i, n, c, q, inf) { \\",
    "          n = 0; inf = 0; i = 1; \\",
    "          while (i <= length(s)) { \\",
    "            c = substr(s, i, 1); \\",
    "            if (c == \" \" || c == tab || c == cr) { if (inf) { E[n] = i - 1; inf = 0 }; i++; continue }; \\",
    "            if (!inf) { n++; F[n] = \"\"; S[n] = i; inf = 1 }; \\",
    "            if (c == bs) { if (i == length(s)) return -1; F[n] = F[n] substr(s, i + 1, 1); i += 2; continue }; \\",
    "            if (c == dq || c == sq) { \\",
    "              q = c; i++; \\",
    "              while (1) { \\",
    "                if (i > length(s)) return -1; \\",
    "                c = substr(s, i, 1); \\",
    "                if (c == q) { i++; break }; \\",
    "                if (c == bs) { if (i == length(s)) return -1; F[n] = F[n] substr(s, i + 1, 1); i += 2; continue }; \\",
    "                F[n] = F[n] c; i++ \\",
    "              }; \\",
    "              continue \\",
    "            }; \\",
    "            F[n] = F[n] c; i++ \\",
    "          }; \\",
    "          if (inf) E[n] = length(s); \\",
    "          return n \\",
    "        } \\",
];

/// The per-line parse both programs run first, after
/// [`SYSUSERS_FIELDS_AWK`]: `n` fields, `t` the type, and `isu` for a
/// user line, `u` or `u!`.
const SYSUSERS_PARSE_AWK: &str = "        { n = fields($0); if (n > 0 && substr($0, S[1], 1) == \"#\") n = 0; t = (n >= 1 ? F[1] : \"\"); isu = (t == \"u\" || t == \"u!\") } \\";

/// The command that prunes [`ACCOUNTS_MIRROR`] by namespace and name: a
/// `g n` line goes when another file declares `g n`, or a user line
/// `u n` or `u! n` with no `:` in its id field; a `u n` line goes only
/// when another file declares the user. A line stays when that
/// declaration fixes an id other than the mirror's: the image gave the
/// account another id (a fleet left it unpinned), and the package's line
/// must not be the only one left. Fields are read as the scan reads them
/// ([`SYSUSERS_FIELDS_AWK`]). It names no account.
fn mirror_prune_command() -> ShellCommand {
    let mut command = vec![
        format!("f={ACCOUNTS_MIRROR}; m={ACCOUNTS_MIRROR_ASIDE}; \\"),
        "    if [ -e \"$f\" ]; then \\".to_string(),
        "      mv \"$f\" \"$m\"; \\".to_string(),
        format!("      set -- {PACKAGE_SYSUSERS_DIR}/*.conf; [ -e \"$1\" ] || set --; \\"),
        "      awk -v m=\"$m\" ' \\".to_string(),
    ];
    command.extend(SYSUSERS_FIELDS_AWK.iter().map(|l| l.to_string()));
    command.extend([
        SYSUSERS_PARSE_AWK.to_string(),
        "        function fixed(v,    c) { c = index(v, \":\"); if (c > 0) v = substr(v, 1, c - 1); return (v ~ /^[0-9]+$/ ? v : \"\") } \\"
            .to_string(),
        "        FILENAME != m && n >= 2 && isu { id = fixed(n >= 3 ? F[3] : \"-\"); u[F[2]] = id; if (n < 3 || index(F[3], \":\") == 0) g[F[2]] = id } \\"
            .to_string(),
        "        FILENAME != m && n >= 2 && t == \"g\" { g[F[2]] = fixed(n >= 3 ? F[3] : \"-\") } \\"
            .to_string(),
        "        FILENAME == m { id = fixed(n >= 3 ? F[3] : \"-\") } \\".to_string(),
        "        FILENAME == m && !(n >= 2 && ((isu && (F[2] in u) && (u[F[2]] == \"\" || u[F[2]] == id)) || (t == \"g\" && (F[2] in g) && (g[F[2]] == \"\" || g[F[2]] == id)))) \\"
            .to_string(),
        "      ' \"$@\" \"$m\" > \"$f\" \\".to_string(),
        "        || { echo \"inspectah: could not prune $f\" >&2; exit 1; }; \\".to_string(),
        "      rm -f \"$m\"; \\".to_string(),
        "      [ -s \"$f\" ] || rm -f \"$f\"; \\".to_string(),
        "    fi".to_string(),
    ]);
    command
}

/// The `awk` program of one override, after [`SYSUSERS_FIELDS_AWK`] and
/// [`SYSUSERS_PARSE_AWK`]: each planned user's uid part and each planned
/// group's id field set to the image's id, every implied group the file
/// does not declare appended, every other line unchanged. The id field
/// is replaced in place, so the rest of the line keeps its bytes; the
/// new field is written bare, or double-quoted when it holds a blank, a
/// quote or a backslash.
const OVERRIDE_AWK: [&str; 12] = [
    "        BEGIN { nu = split(users, a, \" \"); for (i = 1; i <= nu; i++) { split(a[i], kv, \"=\"); u[kv[1]] = kv[2] }; \\",
    "                ng = split(groups, b, \" \"); for (i = 1; i <= ng; i++) { split(b[i], kv, \"=\"); g[kv[1]] = kv[2]; order[i] = kv[1] } } \\",
    "        function word(v,    i, c, w) { \\",
    "          if (v != \"\" && index(v, \" \") == 0 && index(v, tab) == 0 && index(v, dq) == 0 && index(v, sq) == 0 && index(v, bs) == 0) return v; \\",
    "          w = dq; for (i = 1; i <= length(v); i++) { c = substr(v, i, 1); if (c == dq || c == bs) w = w bs; w = w c }; \\",
    "          return w dq \\",
    "        } \\",
    "        function put(v) { if (n >= 3) $0 = substr($0, 1, S[3] - 1) word(v) substr($0, E[3] + 1); else $0 = $0 \" \" word(v) } \\",
    "        n >= 2 && isu && (F[2] in u) { v = (n >= 3 ? F[3] : \"-\"); c = index(v, \":\"); put(c == 0 ? u[F[2]] : u[F[2]] substr(v, c)) } \\",
    "        n >= 2 && t == \"g\" && (F[2] in g) { put(g[F[2]]); seen[F[2]] = 1 } \\",
    "        { print } \\",
    "        END { for (i = 1; i <= ng; i++) if (!(order[i] in seen)) print \"g\", order[i], g[order[i]] } \\",
];

/// The command that writes one package file's override at
/// `/etc/sysusers.d/<file>`: the package's file, read once, with every
/// planned account it declares without a fixed id pinned at the id the
/// image holds after packages. File names are `SysusersFileName`s and
/// account names `AccountName`s, so neither leaves its operand.
fn sysusers_override_command(over: &SysusersOverride) -> ShellCommand {
    let file = over.file.as_str();
    let users: Vec<(String, &str)> = over
        .users
        .iter()
        .enumerate()
        .map(|(i, n)| (format!("u{}", i + 1), n.as_str()))
        .collect();
    let groups: Vec<(String, &str)> = over
        .groups
        .iter()
        .enumerate()
        .map(|(i, n)| (format!("g{}", i + 1), n.as_str()))
        .collect();
    let lookups = |vars: &[(String, &str)], db: &str| {
        vars.iter()
            .map(|(var, n)| format!("{var}=$(getent {db} {n} | cut -d: -f3);"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let pairs = |vars: &[(String, &str)]| {
        vars.iter()
            .map(|(var, n)| format!("{n}=${var}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let checks = users
        .iter()
        .chain(&groups)
        .map(|(var, _)| format!("[ -n \"${var}\" ]"))
        .collect::<Vec<_>>()
        .join(" && ");

    let mut command = vec![format!("if [ -e {PACKAGE_SYSUSERS_DIR}/{file} ]; then \\")];
    if !users.is_empty() {
        command.push(format!("      {} \\", lookups(&users, "passwd")));
    }
    if !groups.is_empty() {
        command.push(format!("      {} \\", lookups(&groups, "group")));
    }
    command.push(format!("      {checks} \\"));
    command.push(format!(
        "        || {{ echo \"inspectah: {file} override: an account is missing from the image\" >&2; exit 1; }}; \\"
    ));
    // The RHEL 9 and RHEL 10 systemd packages ship no /etc/sysusers.d,
    // so the override's directory is made first; a failure here surfaces
    // as the write failing below.
    command.push(format!("      mkdir -p {OVERRIDE_SYSUSERS_DIR}; \\"));
    command.push(format!(
        "      awk -v users=\"{}\" -v groups=\"{}\" ' \\",
        pairs(&users),
        pairs(&groups)
    ));
    command.extend(SYSUSERS_FIELDS_AWK.iter().map(|l| l.to_string()));
    command.push(SYSUSERS_PARSE_AWK.to_string());
    command.extend(OVERRIDE_AWK.iter().map(|l| l.to_string()));
    command.push(format!(
        "      ' {PACKAGE_SYSUSERS_DIR}/{file} > {OVERRIDE_SYSUSERS_DIR}/{file} \\"
    ));
    command.push(format!(
        "        || {{ echo \"inspectah: could not write the {file} override\" >&2; exit 1; }}; \\"
    ));
    command.push("    fi".to_string());
    command
}

/// The sysusers block, one `RUN` after the packages: the mirror pruned of
/// every account a package declares, then one override per package file
/// that declares a planned account without a fixed id.
fn sysusers_section_lines(plan: &OwnershipPlan) -> Vec<String> {
    if plan.create.is_empty() {
        return Vec::new();
    }
    let mut body = vec![
        "# Keep a sysusers.d line only for accounts no package declares: a".to_string(),
        "# package's own line already covers its account.".to_string(),
    ];
    if !plan.overrides.is_empty() {
        body.extend([
            "# A package file that declares one of these accounts with no fixed id is".to_string(),
            "# copied to /etc/sysusers.d with the image's id pinned. The copy replaces".to_string(),
            "# the package's whole file and follows it on every rebuild; edited on a".to_string(),
            "# host, it masks every later change to that file.".to_string(),
        ]);
    }
    let mut commands = vec![mirror_prune_command()];
    commands.extend(plan.overrides.iter().map(sysusers_override_command));
    body.extend(run_chain(commands));
    section("System Account Declarations", body)
}

// --- Ownership block (spec § 5.3, § 5.5) ---

/// Why the guards are there, when every numeric account is provisioned.
const GUARD_COMMENT_PROVISIONING: [&str; 3] = [
    "# Accounts created at install, at the source host's ids. Files below are",
    "# owned by number; the build stops if the image uses an id or a name",
    "# differently.",
];

/// Why the guards are there, when every numeric account is a directory's.
const GUARD_COMMENT_DIRECTORY: [&str; 3] = [
    "# Accounts a directory service serves, at the source host's ids. Files",
    "# below are owned by number; the build stops if the image uses an id or a",
    "# name differently.",
];

/// Why the guards are there, when numeric accounts come from both.
const GUARD_COMMENT_MIXED: [&str; 3] = [
    "# Accounts created at install or served by a directory, at the source",
    "# host's ids. Files below are owned by number; the build stops if the image",
    "# uses an id or a name differently.",
];

/// Why the ownership `RUN` is there, and why it is the place to fix it.
const OWNERSHIP_COMMENT: [&str; 3] = [
    "# Owner, group and special bits from the source host. Fix ownership here",
    "# and rebuild: on a deployed host a chown freezes an /etc file against",
    "# every later image, and /opt and /usr/local are read-only.",
];

/// The leading digit that makes a directory's `chmod` an exact
/// assignment. GNU `chmod` keeps a directory's setuid and setgid under a
/// four-digit numeric mode unless a fifth digit clears them, so `02775`
/// sets and `00700` clears them where `0700` would leave a base
/// directory's `2700` in place. `Mode` itself stays four digits.
const DIRECTORY_MODE_PREFIX: &str = "0";

/// A subject's field in `chown -h <owner>:<group>`; `None` when the image
/// gets `root` for it.
fn chown_field(subject: &Subject) -> Option<String> {
    match subject {
        Subject::Root | Subject::Fallback(_) => None,
        Subject::ByName(name) => Some(name.as_str().to_string()),
        Subject::ByNumber { id, .. } => Some(id.to_string()),
    }
}

/// `items` grouped by key, each group in the order its first item comes,
/// each group's paths in item order.
fn group_paths<'a, K: PartialEq>(
    items: impl Iterator<Item = (K, &'a str)>,
) -> Vec<(K, Vec<&'a str>)> {
    let mut groups: Vec<(K, Vec<&'a str>)> = Vec::new();
    for (key, path) in items {
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, paths)) => paths.push(path),
            None => groups.push((key, vec![path])),
        }
    }
    groups
}

/// The two checks of one numeric subject: the id is not another
/// account's, and the name is not at another id. `AccountName` refuses an
/// all-digit name, so `getent <db> <id>` cannot mean a name.
fn guard_commands(guard: &NumericGuard) -> [ShellCommand; 2] {
    let (id, name) = (guard.id, guard.name.as_str());
    let (db, id_kind, label) = match guard.namespace {
        Namespace::User => ("passwd", "uid", name.to_string()),
        Namespace::Group => ("group", "gid", format!("group {name}")),
    };
    let whose = match guard.via {
        NumericVia::Provisioning => "created at install",
        NumericVia::Directory => "served by a directory",
    };
    let account = match guard.namespace {
        Namespace::User => "user",
        Namespace::Group => "group",
    };
    [
        vec![
            format!(
                "if getent {db} {id} >/dev/null && [ \"$(getent {db} {id} | cut -d: -f1)\" != {name} ]; then \\"
            ),
            format!(
                "      echo \"inspectah: {id_kind} {id} ({label}, {whose}) is taken in the image\" >&2; exit 1; fi"
            ),
        ],
        vec![
            format!(
                "if getent {db} {name} >/dev/null && [ \"$(getent {db} {name} | cut -d: -f3)\" != {id} ]; then \\"
            ),
            format!(
                "      echo \"inspectah: the image already has {account} {name} at another {id_kind}\" >&2; exit 1; fi"
            ),
        ],
    ]
}

/// The guards' comment, by how the numeric accounts come to exist.
fn guard_comment(guards: &[NumericGuard]) -> [&'static str; 3] {
    let provisioned = guards.iter().any(|g| g.via == NumericVia::Provisioning);
    let directory = guards.iter().any(|g| g.via == NumericVia::Directory);
    match (provisioned, directory) {
        (true, true) => GUARD_COMMENT_MIXED,
        (false, true) => GUARD_COMMENT_DIRECTORY,
        _ => GUARD_COMMENT_PROVISIONING,
    }
}

/// The directory block's comment.
const DIRECTORY_COMMENT: [&str; 3] = [
    "# Carried directories, made with their owner and mode before any COPY",
    "# writes into them: a deployed bootc host keeps a directory's owner and",
    "# mode from the first image layer that holds it.",
];

/// The mode the directory block gives an ancestor it makes: a parent
/// with no record had `0755 root:root` on the host.
const ANCESTOR_DIRECTORY_MODE: &str = "00755";

/// The paths a link refusal checks before commands act on `operands`:
/// each of `finals`, the operands `chmod` (which has no `-h`) or `mkdir`
/// would act through, and every directory above any operand, since
/// `chown -h`, `chmod` and `mkdir` all follow a link in a directory above
/// theirs. A carried root (`/etc`, `/opt`, `/usr/local`) and anything
/// above it is the base's and is not checked; a path under none is
/// checked up to `/`. Sorted, each once.
fn link_checked(finals: &[&str], operands: &[&str]) -> Vec<String> {
    let root_of = |path: &str| {
        CARRIED_ROOTS
            .iter()
            .filter(|root| {
                path.strip_prefix(**root)
                    .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|root| root.len())
            .copied()
            .unwrap_or("")
    };
    let mut checked: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for path in operands {
        let root = root_of(path);
        let mut dir = *path;
        while let Some((parent, _)) = dir.rsplit_once('/') {
            if parent.len() <= root.len() {
                break;
            }
            checked.insert(parent.to_string());
            dir = parent;
        }
    }
    checked.extend(
        finals
            .iter()
            .filter(|p| !CARRIED_ROOTS.contains(p))
            .map(|p| p.to_string()),
    );
    checked.into_iter().collect()
}

/// What the ownership and directory blocks' guards say about a link.
const LINK_IN_IMAGE: &str = "inspectah: $p is a symlink in the image";

/// The `RUN` refusing a link at any of `paths` ([`link_checked`]), echoing
/// `message`. Each path is one shell word, quoted when it needs it, so a
/// staged directory name is never shell syntax.
fn link_refusal(paths: &[String], message: &str) -> ShellCommand {
    let words: Vec<String> = paths.iter().map(|p| shell_word(p)).collect();
    vec![
        format!("for p in {}; do \\", words.join(" ")),
        format!("      [ ! -L \"$p\" ] || {{ echo \"{message}\" >&2; exit 1; }}; \\"),
        "    done".to_string(),
    ]
}

/// The command that makes one directory of the directory block. Every
/// directory it makes gets `chown -h`, `root:root` included, since a
/// directory made under a setgid parent takes the parent's group, and a
/// five-digit `chmod`, which clears the setgid it inherits too.
fn block_entry_command(entry: &BlockEntry) -> ShellCommand {
    match entry {
        BlockEntry::Ancestor(path) => {
            let p = path.as_str();
            vec![format!(
                "if [ ! -e {p} ]; then mkdir {p} && chown -h root:root {p} && chmod {ANCESTOR_DIRECTORY_MODE} {p}; fi"
            )]
        }
        BlockEntry::Held(dir) => {
            let p = dir.path.as_str();
            vec![format!(
                "if [ ! -e {p} ]; then mkdir {p} && chown -h {}:{} {p} && chmod {DIRECTORY_MODE_PREFIX}{} {p}; fi",
                dir.owner, dir.group, dir.mode
            )]
        }
        BlockEntry::Planned(dir) => {
            let p = dir.path.as_str();
            vec![
                format!("if [ -e {p} ]; then \\"),
                format!(
                    "      echo \"inspectah: {p} is already in the image, so a deployed host keeps the owner and mode of the layer that made it\"; \\"
                ),
                "    else \\".to_string(),
                format!(
                    "      mkdir {p} && chown -h {}:{} {p} && chmod {DIRECTORY_MODE_PREFIX}{} {p}; \\",
                    dir.owner, dir.group, dir.mode
                ),
                "    fi".to_string(),
            ]
        }
    }
}

/// The directory block (§ 5.3), right after the packages: one `RUN` that
/// refuses a link at any planned directory, then makes each directory
/// the image lacks, parents first, with `chown -h` and a five-digit
/// `chmod`, so this layer is the first to hold it. A planned directory
/// the image already holds is named in the build output and left alone.
/// Every line comes from the plan; a directory the token set refuses is a
/// `# FIXME:`.
fn directory_section_lines(plan: &OwnershipPlan) -> Vec<String> {
    let block = &plan.directories;
    let mut body = Vec::new();
    if !block.entries.is_empty() {
        // Every directory the block may make, and every one above it.
        let made: Vec<&str> = block.entries.iter().map(|e| e.path().as_str()).collect();
        let checked = link_checked(&made, &made);
        let mut commands: Vec<ShellCommand> = Vec::new();
        if !checked.is_empty() {
            commands.push(link_refusal(&checked, LINK_IN_IMAGE));
        }
        commands.extend(block.entries.iter().map(block_entry_command));
        body.extend(DIRECTORY_COMMENT.map(str::to_string));
        body.extend(run_chain(commands));
    }
    for dest in &block.refused {
        body.push(format!(
            "# FIXME: directory {} is not made here: the path cannot be named in a build instruction, so a deployed host gets the owner and mode of the layer that first holds it",
            language_packages::sanitize_for_comment(dest.as_str())
        ));
    }
    section("Carried Directories", body)
}

/// The ownership block, after the users block: one `RUN` of guards for
/// the numeric owners, then one `RUN` that refuses any `chmod` operand
/// that is a link in the image, `chown -h` grouped by owner and group,
/// directory `chmod`, then `chmod` for the file modes the staged tree
/// cannot carry. Every line comes from the plan; a path the token set
/// refuses is a `# FIXME:`.
fn ownership_section_lines(plan: &OwnershipPlan) -> Vec<String> {
    let mut body = Vec::new();

    if !plan.guards.is_empty() {
        body.extend(guard_comment(&plan.guards).map(str::to_string));
        body.extend(run_chain(
            plan.guards.iter().flat_map(guard_commands).collect(),
        ));
    }

    // A file's `COPY` writes it `root:root`, so a root file needs no
    // `chown`. Every planned directory gets one, `root:root` included: a
    // directory a package or the base made keeps its owner when the
    // export copies only a file into it.
    let chowns = group_paths(plan.paths.iter().filter_map(|p| {
        let (owner, group) = (chown_field(&p.owner), chown_field(&p.group));
        if owner.is_none() && group.is_none() && p.kind == PlannedKind::File {
            return None;
        }
        let root = || "root".to_string();
        let pair = format!(
            "{}:{}",
            owner.unwrap_or_else(root),
            group.unwrap_or_else(root)
        );
        Some((pair, p.path.as_str()))
    }));
    let chmod_of = |kind: PlannedKind| {
        group_paths(
            plan.paths
                .iter()
                .filter(|p| p.kind == kind && p.chmod_restores())
                .map(|p| {
                    let mode = match kind {
                        PlannedKind::Directory => {
                            format!("{DIRECTORY_MODE_PREFIX}{}", p.image_mode())
                        }
                        PlannedKind::File => p.image_mode().to_string(),
                    };
                    (mode, p.path.as_str())
                }),
        )
    };
    let chmods: Vec<_> = chmod_of(PlannedKind::Directory)
        .into_iter()
        .chain(chmod_of(PlannedKind::File))
        .collect();
    let chmod_operands: Vec<&str> = plan
        .paths
        .iter()
        .filter(|p| p.chmod_restores())
        .map(|p| p.path.as_str())
        .collect();
    let operands: Vec<&str> = chowns
        .iter()
        .flat_map(|(_, paths)| paths.iter().copied())
        .chain(chmod_operands.iter().copied())
        .collect();

    let mut commands: Vec<ShellCommand> = Vec::new();
    // `chmod` has no `-h`, so a link at its operand stops the build rather
    // than redirect it; `chown -h` acts on a link itself, but both follow
    // a link in a directory above their operand.
    let checked = link_checked(&chmod_operands, &operands);
    if !checked.is_empty() {
        commands.push(link_refusal(&checked, LINK_IN_IMAGE));
    }
    commands.extend(
        chowns
            .into_iter()
            .map(|(pair, paths)| vec![format!("chown -h {pair} {}", paths.join(" "))]),
    );
    commands.extend(
        chmods
            .into_iter()
            .map(|(mode, paths)| vec![format!("chmod {mode} {}", paths.join(" "))]),
    );
    if !commands.is_empty() {
        body.extend(OWNERSHIP_COMMENT.map(str::to_string));
        body.extend(run_chain(commands));
    }

    for row in &plan.rows {
        if let NoticeRow::RefusedPath { path, kind, .. } = row {
            let kind = match kind {
                PlannedKind::File => "file",
                PlannedKind::Directory => "directory",
            };
            body.push(format!(
                "# FIXME: {kind} {} keeps root:root: the path cannot be named in a chown or chmod, so its owner, group and special bits are not carried",
                language_packages::sanitize_for_comment(path.as_str())
            ));
        }
    }

    // The notice's counts, one line; the audit report lists each row. It
    // heads the section when the section has a line of its own, and
    // stands alone otherwise, so it never opens a section with nothing
    // in it.
    let counts = plan.containerfile_counts_line();
    if body.is_empty() {
        return counts
            .map(|line| vec![line, String::new()])
            .unwrap_or_default();
    }
    body.splice(0..0, counts);
    section("Ownership", body)
}

fn validate_lines() -> Vec<String> {
    section(
        "Validate bootc compatibility",
        vec!["RUN bootc container lint".into()],
    )
}

#[cfg(test)]
mod tests {
    /// A carried unit from the vendor directory, owned as given.
    fn test_carried_unit(
        name: inspectah_core::types::units::UnitName,
        owning_package: Option<String>,
    ) -> inspectah_core::types::units::CarriedUnit {
        use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
        let fragment = UnitFragment::Vendor {
            file: name.clone(),
            owning_package,
        };
        CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
            .expect("a test unit is carried")
    }

    use super::*;
    use inspectah_core::types::completeness::{Completeness, InspectorId};
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
    use inspectah_core::types::{Disposition, ReportAdvisory};

    fn snapshot_with_packages(names: &[&str]) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: names
                .iter()
                .map(|n| PackageEntry {
                    name: n.to_string(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        snap
    }

    // --- Repo-enabling fixtures (Task 17) -------------------------------

    const EPEL_REPO_PATH: &str = "/etc/yum.repos.d/epel.repo";
    const EPEL_KEY_PATH: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9";
    const EPEL_REPO_CONTENT: &str = "[epel]\n\
         name=EPEL\n\
         baseurl=https://example.invalid/epel\n\
         enabled=1\n\
         gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9\n";

    fn repo_file(
        path: &str,
        content: &str,
        included: bool,
    ) -> inspectah_core::types::rpm::RepoFile {
        inspectah_core::types::rpm::RepoFile {
            path: path.into(),
            content: content.into(),
            is_default_repo: false,
            disposition: Disposition::from_bool(included),
            aggregate: None,
            gpgkey_references: Default::default(),
            shipped_by_base: None,
            verified_base_owner: None,
            redaction_changed: Default::default(),
            rejected: None,
            variant_selection: Default::default(),
        }
    }

    fn owns(package: &str, paths: &[&str]) -> inspectah_core::types::rpm::FileOwnershipEntry {
        inspectah_core::types::rpm::FileOwnershipEntry {
            package_name: package.into(),
            paths: paths.iter().map(|p| (*p).to_string()).collect(),
        }
    }

    /// Make `name` repo-enabling the way a scan records it: installed
    /// `@commandline`, served by `[epel]`, owning the `epel.repo` and key
    /// this export is carrying.
    fn make_epel_repo_enabling(snap: &mut InspectionSnapshot, name: &str) {
        let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
        for pkg in rpm.packages_added.iter_mut().filter(|p| p.name == name) {
            pkg.source_repo = "@commandline".into();
            pkg.repo_enabling_from = vec![inspectah_core::types::repo::RepoId::new("epel")];
        }
        rpm.repo_files
            .push(repo_file(EPEL_REPO_PATH, EPEL_REPO_CONTENT, true));
        rpm.gpg_keys.push(repo_file(EPEL_KEY_PATH, "", true));
        rpm.file_ownership
            .push(owns(name, &[EPEL_REPO_PATH, EPEL_KEY_PATH]));
    }

    /// Refine renders the projected snapshot, where `epel-release` has
    /// already been demoted and annotated. The annotation used to send it
    /// past the repo-enabling match, so the FIXME naming what to re-include
    /// never rendered and only the MANUAL block remained.
    #[test]
    fn a_demoted_repo_enabling_package_keeps_its_fixme_after_projection() {
        let mut snap = snapshot_with_packages(&["epel-release", "htop"]);
        make_epel_repo_enabling(&mut snap, "epel-release");
        repo_file_mut(&mut snap, EPEL_REPO_PATH).disposition = Disposition::excluded();
        super::super::repo_enabling::demote_lost_routes(&mut snap);
        assert!(
            !snap
                .rpm
                .as_ref()
                .expect("fixture has an rpm section")
                .packages_added[0]
                .repoless_annotation
                .is_empty(),
            "the fixture must be the projected, annotated state"
        );

        let output = render_containerfile(&snap, None, None);

        assert!(
            output.contains(
                "# FIXME: re-include repo epel, which also re-includes its packages, or \
                 upload the RPM; epel-release installs from repo epel, whose definition \
                 this export does not carry"
            ),
            "{output}"
        );
        // The FIXME is its only advice: no MANUAL block contradicts it.
        assert!(!output.contains("# MANUAL: epel-release"), "{output}");
        assert!(!output.contains("    epel-release \\"), "{output}");
    }

    /// Re-include `repo` the way refine's repo toggle does: its member
    /// packages, every captured repo file defining that exact section,
    /// unless locked, and every key its sections name that the base image
    /// does not ship.
    fn reinclude_repo_as_refine_does(snap: &mut InspectionSnapshot, repo: &str) {
        let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
        for pkg in rpm
            .packages_added
            .iter_mut()
            .filter(|p| p.source_repo == repo && !p.disposition.is_locked())
        {
            pkg.disposition = Disposition::included();
        }
        let mut key_paths: Vec<String> = Vec::new();
        for file in rpm.repo_files.iter_mut() {
            let sections = inspectah_core::types::repo::parse_repo_sections(&file.content);
            let defining: Vec<_> = sections
                .into_iter()
                .filter(|s| s.id.as_str() == repo)
                .collect();
            if defining.is_empty() {
                continue;
            }
            key_paths.extend(
                defining
                    .iter()
                    .flat_map(|s| s.local_keys().map(str::to_owned)),
            );
            if !file.disposition.is_locked() {
                file.disposition = Disposition::included();
            }
        }
        for key in rpm.gpg_keys.iter_mut().filter(|k| {
            k.shipped_by_base.is_none() && key_paths.iter().any(|p| k.is_key_named_by(p))
        }) {
            key.disposition = Disposition::included();
        }
    }

    /// The release check's case, measured on a RHEL 9 host: the operator
    /// excluded repo `epel`, which dropped `epel.repo`, its key and every
    /// EPEL package, then re-included `epel-release` alone. The FIXME told
    /// them to include `epel.repo` under Configuration Files, which has no
    /// row for it, and a MANUAL block for the same package said to add a
    /// repo or uncomment an install that cannot work. The package now gets
    /// one piece of advice, and every action in it is one refine offers.
    #[test]
    fn a_release_package_re_included_after_its_repo_gets_one_followable_advice() {
        let mut snap = snapshot_with_packages(&["epel-release", "htop"]);
        make_epel_repo_enabling(&mut snap, "epel-release");
        {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            rpm.packages_added[1].source_repo = "epel".into();
        }
        let host = snap.clone();
        // What excluding repo epel did, then the package re-included.
        {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            rpm.packages_added[1].disposition = Disposition::excluded();
        }
        // The key stays: on the host other enabled EPEL sections name it,
        // so the exclude kept it carried.
        repo_file_mut(&mut snap, EPEL_REPO_PATH).disposition = Disposition::excluded();
        let mut projected = snap.clone();
        super::super::repo_enabling::demote_lost_routes(&mut projected);

        let output = render_containerfile(&projected, None, None);

        let advice: Vec<&str> = output
            .lines()
            .filter(|l| {
                ["# FIXME", "# MANUAL", "# TODO"]
                    .iter()
                    .any(|tag| l.starts_with(tag))
            })
            .filter(|l| l.contains("epel-release"))
            .collect();
        assert_eq!(
            advice,
            vec![
                "# FIXME: re-include repo epel, which also re-includes its packages, or \
                 upload the RPM; epel-release installs from repo epel, whose definition \
                 this export does not carry"
            ],
            "{output}"
        );
        assert!(!output.contains("under Configuration Files"), "{output}");
        assert!(!output.contains("RUN dnf install epel-release"), "{output}");

        // Following the advice serves the package by name again.
        reinclude_repo_as_refine_does(&mut snap, "epel");
        super::super::repo_enabling::demote_lost_routes(&mut snap);
        let followed = render_containerfile(&snap, None, None);
        assert!(
            followed.contains("    epel-release \\") && !followed.contains("# FIXME: re-include"),
            "{followed}"
        );
        assert_eq!(
            render_containerfile(&host, None, None),
            followed,
            "following the advice restores the host's export"
        );
    }

    /// A repo-enabling package served by `[epel]` alone, owning no file,
    /// with `files` as `(name under /etc/yum.repos.d, content, included)`,
    /// demoted as refine projects it.
    fn epel_served_by(files: &[(&str, &str, bool)]) -> InspectionSnapshot {
        let mut snap = snapshot_with_packages(&["epel-release"]);
        let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
        rpm.packages_added[0].source_repo = "@commandline".into();
        rpm.packages_added[0].repo_enabling_from =
            vec![inspectah_core::types::repo::RepoId::new("epel")];
        rpm.repo_files = files
            .iter()
            .map(|(name, content, included)| {
                repo_file(&format!("/etc/yum.repos.d/{name}"), content, *included)
            })
            .collect();
        super::super::repo_enabling::demote_lost_routes(&mut snap);
        snap
    }

    /// The export's verdict on `epel-release`, asked three ways that must
    /// agree: the rendered install, the projection's demotion and the
    /// audit's "Carried by Export". `Ok(())` is served; `Err(fixme)` is
    /// demoted, with the FIXME the Containerfile prints.
    fn epel_release_verdict(snap: &InspectionSnapshot) -> Result<(), String> {
        let output = render_containerfile(snap, None, None);
        let installed = output
            .lines()
            .any(|l| l.trim_end_matches(" \\") == "    epel-release");
        let fixme = output
            .lines()
            .find(|l| l.starts_with("# FIXME:") && l.contains("epel-release installs"))
            .map(str::to_string);
        let demoted = !snap.rpm.as_ref().expect("an rpm section").packages_added[0]
            .repoless_annotation
            .is_empty();
        let audit = crate::render::audit::render_audit(snap, &Default::default());
        let carried = audit.lines().any(|l| l == "| epel-release | epel | yes |");
        let not_carried = audit.lines().any(|l| l == "| epel-release | epel | no |");
        assert_eq!(installed, fixme.is_none(), "install or FIXME:\n{output}");
        assert_eq!(installed, !demoted, "install and demotion disagree");
        assert_eq!(
            (installed, !installed),
            (carried, not_carried),
            "audit:\n{audit}"
        );
        fixme.map_or(Ok(()), Err)
    }

    /// The proof judges the definition dnf uses among the repo files the
    /// build has: the first file in dnf's read order to define the serving
    /// id. A shadowed copy, enabled, does not keep the package served, and
    /// the FIXME names a file whose re-inclusion would serve it again.
    /// Every case runs with the files in both orders.
    #[test]
    fn the_repo_enabling_proof_reads_dnfs_definition_in_either_file_order() {
        const ON: &str = "[epel]\nbaseurl=https://example.invalid/epel\nenabled=1\n";
        const OFF: &str = "[epel]\nbaseurl=https://example.invalid/epel\nenabled=0\n";
        const OTHER: &str = "[other]\nbaseurl=https://example.invalid/other\n";
        const UPLOAD_ONLY: &str = "# FIXME: upload the RPM; epel-release installs from repo \
                                   epel, whose definition this export does not carry, and \
                                   re-including no repo in refine restores it";
        const REINCLUDE_EPEL: &str = "# FIXME: re-include repo epel, which also re-includes its \
                                      packages, or upload the RPM; epel-release installs from \
                                      repo epel, whose definition this export does not carry";
        type Case<'a> = (&'a str, Vec<(&'a str, &'a str, bool)>, Result<(), String>);
        let cases: Vec<Case> = vec![
            (
                "the first file disables it, a shadowed one enables it",
                vec![("a.repo", OFF, true), ("b.repo", ON, true)],
                Err(UPLOAD_ONLY.to_string()),
            ),
            (
                "the first file enables it, a shadowed one disables it",
                vec![("a.repo", ON, true), ("b.repo", OFF, true)],
                Ok(()),
            ),
            (
                // Re-including repo epel brings a.repo back as dnf's
                // definition.
                "an excluded first file enables it",
                vec![("a.repo", ON, false), ("b.repo", OFF, true)],
                Err(REINCLUDE_EPEL.to_string()),
            ),
            (
                // Only c.repo would serve it, and refine has no control for
                // c.repo alone: the repo toggle brings a.repo back too, whose
                // copy dnf reads first and which disables epel, so the
                // toggle refuses epel as host-disabled.
                "only the later excluded file would serve it",
                vec![
                    ("a.repo", OFF, false),
                    ("c.repo", ON, false),
                    ("z.repo", OTHER, true),
                ],
                Err(UPLOAD_ONLY.to_string()),
            ),
        ];
        for (what, files, expected) in cases {
            let mut reversed = files.clone();
            reversed.reverse();
            for (order, set) in [("in order", files.clone()), ("reversed", reversed)] {
                assert_eq!(
                    epel_release_verdict(&epel_served_by(&set)),
                    expected,
                    "{what}, {order}"
                );
            }
        }
    }

    /// dnf cannot install from a definition with no `baseurl`, `metalink`
    /// or `mirrorlist`, however enabled and keyed it is. When the export
    /// leaves the working file out and a source-less copy of the section
    /// becomes dnf's definition, the package is demoted and the FIXME
    /// names the file that would serve it again. A source cleared by a
    /// later assignment is no source. Every case runs with the files in
    /// both orders, and the verdict is checked on the projection, the
    /// Containerfile and the audit.
    #[test]
    fn a_source_less_definition_does_not_keep_a_repo_enabling_package_served() {
        const ON: &str = "[epel]\nbaseurl=https://example.invalid/epel\nenabled=1\n";
        const NO_SOURCE: &str = "[epel]\nenabled=1\n";
        const CLEARED: &str = "[epel]\nbaseurl=https://example.invalid/epel\nenabled=1\nbaseurl=\n";
        const CLEARED_IN_A_LATER_BLOCK: &str = "[epel]\nmetalink=https://example.invalid/epel\n\
                                                enabled=1\n[epel]\nmetalink=\n";
        const UPLOAD_ONLY: &str = "# FIXME: upload the RPM; epel-release installs from repo \
                                   epel, whose definition this export does not carry, and \
                                   re-including no repo in refine restores it";
        const REINCLUDE_EPEL: &str = "# FIXME: re-include repo epel, which also re-includes its \
                                      packages, or upload the RPM; epel-release installs from \
                                      repo epel, whose definition this export does not carry";
        type Case<'a> = (String, Vec<(&'a str, &'a str, bool)>, Result<(), String>);
        let mut cases: Vec<Case> = Vec::new();
        for (how, source_less) in [
            ("no source", NO_SOURCE),
            ("a source cleared later", CLEARED),
            (
                "a source cleared in a later block",
                CLEARED_IN_A_LATER_BLOCK,
            ),
        ] {
            cases.push((
                format!("{how}, the working file sorts first and is excluded"),
                vec![("a.repo", ON, false), ("b.repo", source_less, true)],
                Err(REINCLUDE_EPEL.to_string()),
            ));
            // The source-less copy sorts first, so re-including the repo
            // would leave it shadowed: no repo is named.
            cases.push((
                format!("{how}, the source-less copy sorts first"),
                vec![("a.repo", source_less, true), ("b.repo", ON, false)],
                Err(UPLOAD_ONLY.to_string()),
            ));
        }
        for (what, files, expected) in cases {
            let mut reversed = files.clone();
            reversed.reverse();
            for (order, set) in [("in order", files.clone()), ("reversed", reversed)] {
                assert_eq!(
                    epel_release_verdict(&epel_served_by(&set)),
                    expected,
                    "{what}, {order}"
                );
            }
        }
    }

    /// A repo-enabling package whose serving section names a key the
    /// export includes but the stager withholds is demoted: the GPG Keys
    /// section copies only what is staged, so dnf cannot verify it. The
    /// base image shipping the key keeps it served.
    #[test]
    fn a_withheld_serving_key_demotes_the_repo_enabling_package() {
        const KEYED: &str = "[epel]\nbaseurl=https://example.invalid/epel\nenabled=1\n\
                             gpgkey=file:///etc/pki/rpm-gpg/KEY-epel\n";
        for (what, shipped_by_base, served) in [
            ("withheld", None, false),
            (
                "withheld, shipped by the base image",
                Some("vendor-keys"),
                true,
            ),
        ] {
            let mut snap = snapshot_with_packages(&["epel-release"]);
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            rpm.packages_added[0].source_repo = "@commandline".into();
            rpm.packages_added[0].repo_enabling_from =
                vec![inspectah_core::types::repo::RepoId::new("epel")];
            rpm.repo_files = vec![repo_file("/etc/yum.repos.d/epel.repo", KEYED, true)];
            let mut key = repo_file("/etc/pki/rpm-gpg/KEY-epel", "key-data", true);
            key.shipped_by_base = shipped_by_base.map(String::from);
            rpm.gpg_keys = vec![key];
            snap.config = Some(inspectah_core::types::config::ConfigSection {
                withheld: Vec::new(),
                files: vec![inspectah_core::types::config::ConfigFileEntry {
                    path: "/etc/pki/rpm-gpg/KEY-epel/stray".into(),
                    content: "x\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
            });
            super::super::repo_enabling::demote_lost_routes(&mut snap);
            assert_eq!(epel_release_verdict(&snap).is_ok(), served, "{what}");
        }
    }

    /// The repo a demotion FIXME names is one whose re-inclusion, staged as
    /// the export would stage it, serves the package again. An included
    /// config entry at `a.repo/stray` makes the stager withhold both it and
    /// an included `a.repo`, so while that conflict remains the FIXME names
    /// the repo only when another file it brings back serves. Each case
    /// follows the advice and checks the projection, the Containerfile and
    /// the audit again.
    #[test]
    fn following_the_recovery_advice_serves_the_package_through_staging() {
        const ON: &str = "[epel]\nbaseurl=https://example.invalid/epel\nenabled=1\n";
        const OTHER: &str = "[other]\nbaseurl=https://example.invalid/other\n";
        const STRAY: &str = "/etc/yum.repos.d/a.repo/stray";
        const UPLOAD_ONLY: &str = "# FIXME: upload the RPM; epel-release installs from repo \
                                   epel, whose definition this export does not carry, and \
                                   re-including no repo in refine restores it";
        const REINCLUDE_EPEL: &str = "# FIXME: re-include repo epel, which also re-includes its \
                                      packages, or upload the RPM; epel-release installs from \
                                      repo epel, whose definition this export does not carry";
        let build = |files: &[(&str, &str, bool)], stray: bool| {
            let mut snap = snapshot_with_packages(&["epel-release"]);
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            rpm.packages_added[0].source_repo = "@commandline".into();
            rpm.packages_added[0].repo_enabling_from =
                vec![inspectah_core::types::repo::RepoId::new("epel")];
            rpm.repo_files = files
                .iter()
                .map(|(name, content, included)| {
                    repo_file(&format!("/etc/yum.repos.d/{name}"), content, *included)
                })
                .collect();
            if stray {
                snap.config = Some(inspectah_core::types::config::ConfigSection {
                    withheld: Vec::new(),
                    files: vec![inspectah_core::types::config::ConfigFileEntry {
                        path: STRAY.into(),
                        content: "x\n".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    }],
                });
            }
            snap
        };
        // `(what, files, stray config entry, what the FIXME says)`.
        type Case<'a> = (&'a str, Vec<(&'a str, &'a str, bool)>, bool, String);
        let cases: Vec<Case> = vec![
            (
                "no conflict: epel is named",
                vec![("a.repo", ON, false), ("z.repo", OTHER, true)],
                false,
                REINCLUDE_EPEL.to_string(),
            ),
            (
                "a.repo would be withheld: nothing is named",
                vec![("a.repo", ON, false), ("z.repo", OTHER, true)],
                true,
                UPLOAD_ONLY.to_string(),
            ),
            (
                "a.repo would be withheld: epel is named for c.repo, which serves",
                vec![
                    ("a.repo", ON, false),
                    ("c.repo", ON, false),
                    ("z.repo", OTHER, true),
                ],
                true,
                REINCLUDE_EPEL.to_string(),
            ),
        ];
        for (what, files, stray, fixme) in cases {
            let mut snap = build(&files, stray);
            super::super::repo_enabling::demote_lost_routes(&mut snap);
            assert_eq!(epel_release_verdict(&snap), Err(fixme.clone()), "{what}");

            // Follow the advice: re-include the repo it names, from the
            // snapshot as it was before the projection demoted anything.
            if fixme != REINCLUDE_EPEL {
                continue;
            }
            let mut snap = build(&files, stray);
            reinclude_repo_as_refine_does(&mut snap, "epel");
            super::super::repo_enabling::demote_lost_routes(&mut snap);
            assert_eq!(
                epel_release_verdict(&snap),
                Ok(()),
                "{what}: re-including epel serves the package"
            );
        }
    }

    /// A repo-enabling leaf, `epel-release`, demoted because the export
    /// drops its serving repo, with an excluded dependency, `openh264`,
    /// from a host-disabled repo that owns an enabled unit. `uploaded` is
    /// the leaf's flag only: whether the upload is proved is the render
    /// context's.
    fn demoted_epel_leaf(uploaded: bool) -> InspectionSnapshot {
        let mut snap = snapshot_with_packages(&["epel-release", "openh264"]);
        make_epel_repo_enabling(&mut snap, "epel-release");
        repo_file_mut(&mut snap, EPEL_REPO_PATH).disposition = Disposition::excluded();
        {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            rpm.repo_files
                .push(repo_file(DISABLED_REPO_PATH, DISABLED_REPO_CONTENT, true));
            rpm.packages_added[0].uploaded = uploaded;
            rpm.packages_added[1].disposition = Disposition::excluded();
            rpm.baseline_package_names = Some(vec!["bash".into()]);
            rpm.leaf_packages = Some(vec!["epel-release.x86_64".into()]);
            rpm.auto_packages = Some(vec!["openh264.x86_64".into()]);
            rpm.leaf_dep_tree = serde_json::json!({ "epel-release.x86_64": ["openh264.x86_64"] });
        }
        make_disabled_repo_package(&mut snap, "openh264", DISABLED_REPO_ID);
        super::super::repo_enabling::demote_lost_routes(&mut snap);
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                inspectah_core::types::units::UnitStateChange::new(
                    test_carried_unit(
                        "openh264.service".to_owned().try_into().unwrap(),
                        Some("openh264".into()),
                    ),
                    inspectah_core::types::units::UnitState::Enabled,
                    Some(inspectah_core::types::units::PresetDefault::Disable),
                )
                .unwrap(),
            ],
            inventory: vec![],
            drop_ins: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });
        snap
    }

    /// A demoted repo-enabling leaf the operator uploaded installs from the
    /// upload, so dnf resolves its dependencies: an excluded dependency
    /// from a host-disabled repo is still named in that repo's
    /// transaction and keeps its `systemctl enable`. Without the upload
    /// the leaf is a FIXME only, which is the control: the dependency is
    /// not named, is not carried, and its unit is omitted as such.
    #[test]
    fn an_uploaded_demoted_leaf_still_pulls_in_its_dependencies() {
        const UPLOAD: &str = "epel-release-9-1.el9.x86_64.rpm";
        const ENABLEREPO: &str = "RUN dnf install -y --enablerepo=epel-cisco-openh264 \\";

        // Uploaded: the leaf installs from the upload.
        let mut ctx = RenderContext::default();
        ctx.verified_uploads.insert(
            "epel-release.x86_64".into(),
            inspectah_core::types::verified_upload::VerifiedUpload {
                canonical: "epel-release.x86_64".into(),
                basename: inspectah_core::rpm_filename::StagedName::parse(UPLOAD)
                    .expect("a valid basename"),
                uploaded_version: None,
            },
        );
        let output = render_containerfile(&demoted_epel_leaf(true), None, Some(&ctx));
        assert!(
            output.contains(&format!("    /tmp/{UPLOAD} \\")),
            "the leaf installs from its upload:\n{output}"
        );
        assert!(output.contains(ENABLEREPO), "{output}");
        assert!(
            output.lines().any(|l| l == "    openh264 \\"),
            "the dependency is named in its repo's transaction:\n{output}"
        );
        assert!(
            output
                .lines()
                .any(|l| !l.starts_with('#') && l.contains("openh264.service")),
            "the dependency keeps its unit:\n{output}"
        );
        assert!(!output.contains("# Omitted: openh264.service"), "{output}");

        // The control: no upload, so the leaf is a FIXME only.
        let output = render_containerfile(
            &demoted_epel_leaf(false),
            None,
            Some(&RenderContext::default()),
        );
        assert!(output.contains("# FIXME: re-include repo epel"), "{output}");
        assert!(!output.contains(ENABLEREPO), "{output}");
        assert!(!output.lines().any(|l| l == "    openh264 \\"), "{output}");
        assert!(
            output.contains("# Omitted: openh264.service (package 'openh264' is not carried"),
            "{output}"
        );
    }

    /// A repo-less leaf, `vendor-tool`, carrying what refine records for an
    /// upload (`uploaded`, `repoless_cached` and the staged `cache_path`),
    /// with an excluded auto dependency, `libvendor`, that owns an enabled
    /// unit.
    fn repoless_uploaded_leaf() -> InspectionSnapshot {
        let mut snap = snapshot_with_packages(&["vendor-tool", "libvendor"]);
        let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
        {
            let tool = &mut rpm.packages_added[0];
            tool.source_repo = "@commandline".into();
            tool.version = "1.0".into();
            tool.release = "1.el9".into();
            tool.repoless_annotation = "No repo source \u{2014} manual resolution needed".into();
            tool.uploaded = true;
            tool.repoless_cached = true;
            tool.cache_path = Some("/staging/vendor-tool-1.0-1.el9.x86_64.rpm".into());
        }
        rpm.packages_added[1].disposition = Disposition::excluded();
        rpm.baseline_package_names = Some(vec!["bash".into()]);
        rpm.leaf_packages = Some(vec!["vendor-tool.x86_64".into()]);
        rpm.auto_packages = Some(vec!["libvendor.x86_64".into()]);
        rpm.leaf_dep_tree = serde_json::json!({ "vendor-tool.x86_64": ["libvendor.x86_64"] });
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                inspectah_core::types::units::UnitStateChange::new(
                    test_carried_unit(
                        "libvendor.service".to_owned().try_into().unwrap(),
                        Some("libvendor".into()),
                    ),
                    inspectah_core::types::units::UnitState::Enabled,
                    Some(inspectah_core::types::units::PresetDefault::Disable),
                )
                .unwrap(),
            ],
            inventory: vec![],
            drop_ins: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });
        snap
    }

    /// An `uploaded` flag is not an upload: only one the export proved
    /// installs. With the upload proved, the leaf installs from it, so dnf
    /// resolves its excluded dependency, which keeps its unit and is not
    /// listed as not carried. With the flag alone, the Containerfile
    /// renders the leaf as a FIXME and installs nothing, so the dependency
    /// is not credited as pulled in: its unit is omitted and the
    /// not-carried block lists it. Both for a repo-less leaf and for a
    /// repo-enabling leaf demoted for a dropped repo.
    #[test]
    fn an_upload_counts_only_when_the_export_proves_it() {
        struct Case {
            what: &'static str,
            snap: InspectionSnapshot,
            leaf: &'static str,
            upload: &'static str,
            dep: &'static str,
            fixme: &'static str,
        }
        let cases = [
            Case {
                what: "repo-less leaf",
                snap: repoless_uploaded_leaf(),
                leaf: "vendor-tool",
                upload: "vendor-tool-1.0-1.el9.x86_64.rpm",
                dep: "libvendor",
                fixme: "# FIXME: upload the RPM for vendor-tool.x86_64 again in refine",
            },
            Case {
                what: "demoted repo-enabling leaf",
                snap: demoted_epel_leaf(true),
                leaf: "epel-release",
                upload: "epel-release-9-1.el9.x86_64.rpm",
                dep: "openh264",
                fixme: "# FIXME: re-include repo epel",
            },
        ];
        for case in &cases {
            let what = case.what;
            let unit = format!("{}.service", case.dep);
            let omitted = format!("# Omitted: {unit} (package '{}' is not carried", case.dep);
            let listed = format!("#   {}", case.dep);
            let copy = format!("COPY repoless-packages/{} /tmp/", case.upload);

            // Proved: the leaf installs from its upload.
            let mut proved = RenderContext::default();
            let canonical = format!("{}.x86_64", case.leaf);
            proved.verified_uploads.insert(
                canonical.clone(),
                inspectah_core::types::verified_upload::VerifiedUpload {
                    canonical,
                    basename: inspectah_core::rpm_filename::StagedName::parse(case.upload)
                        .expect("a valid basename"),
                    uploaded_version: None,
                },
            );
            let output = render_containerfile(&case.snap, None, Some(&proved));
            assert!(output.contains(&copy), "{what}: proved, COPY:\n{output}");
            assert!(
                output
                    .lines()
                    .any(|l| !l.starts_with('#') && l.contains(&unit)),
                "{what}: proved, the dependency keeps its unit:\n{output}"
            );
            assert!(!output.contains(&omitted), "{what}: proved:\n{output}");
            assert!(
                !output.lines().any(|l| l.starts_with(&listed)),
                "{what}: proved:\n{output}"
            );

            // The flag alone: a FIXME, and nothing installed.
            let output = render_containerfile(&case.snap, None, Some(&RenderContext::default()));
            assert!(output.contains(case.fixme), "{what}: flag only:\n{output}");
            assert!(!output.contains(&copy), "{what}: flag only:\n{output}");
            assert!(
                !output
                    .lines()
                    .any(|l| !l.starts_with('#') && l.contains(&unit)),
                "{what}: flag only, no unit command:\n{output}"
            );
            assert!(
                output.contains(&omitted),
                "{what}: flag only, the unit is omitted:\n{output}"
            );
            assert!(
                output.lines().any(|l| l.starts_with(&listed)),
                "{what}: flag only, the dependency is listed as not carried:\n{output}"
            );
        }
    }

    /// The other half of the double render: a `@commandline` package the
    /// scan left repo-less got an active `dnf install` from `source_repo`
    /// alone, next to its own MANUAL block. `@commandline` is not a repo,
    /// and nothing proves one serves this package.
    #[test]
    fn a_repoless_commandline_package_is_never_an_active_install() {
        let mut snap = snapshot_with_packages(&["vendor-release", "htop"]);
        for pkg in snap
            .rpm
            .as_mut()
            .expect("fixture has an rpm section")
            .packages_added
            .iter_mut()
            .filter(|p| p.name == "vendor-release")
        {
            pkg.source_repo = "@commandline".into();
            pkg.repoless_annotation = "No repo source \u{2014} manual resolution needed".into();
        }
        let output = render_containerfile(&snap, None, None);

        assert!(
            output.contains("# MANUAL: vendor-release"),
            "the repo-less block is where it belongs:\n{output}"
        );
        assert!(
            !output.contains("    vendor-release \\"),
            "and it must not also be installed by name:\n{output}"
        );
        assert!(
            output.contains("    htop \\"),
            "the control: an ordinary package still installs:\n{output}"
        );
    }

    const DISABLED_REPO_ID: &str = "epel-cisco-openh264";
    const DISABLED_REPO_PATH: &str = "/etc/yum.repos.d/fedora-cisco-openh264.repo";
    const DISABLED_REPO_CONTENT: &str = "[epel-cisco-openh264]\n\
         name=openh264\n\
         metalink=https://example.invalid/metalink\n\
         enabled=0\n";

    /// Mark `name` as the scan records a package from a repo the host
    /// keeps disabled: repo-less, with that repo as its `source_repo`.
    fn make_disabled_repo_package(snap: &mut InspectionSnapshot, name: &str, source_repo: &str) {
        let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
        for pkg in rpm.packages_added.iter_mut().filter(|p| p.name == name) {
            pkg.source_repo = source_repo.into();
            pkg.repoless_annotation = format!(
                "No repo source: repo '{source_repo}' not in enabled repos, manual resolution needed"
            );
        }
    }

    /// A package installed from a repo the source host has disabled
    /// renders once: from that repo with `--enablerepo` while the export
    /// carries the repo's definition, and in the repo-less block
    /// otherwise. Never in the plain package list, where it fails the
    /// build with `Unable to find a match`. It is selected the way the
    /// plain list selects, except that a dependency of an included package
    /// is named whatever its disposition, since the dependent's transaction
    /// cannot reach the repo. Group membership does not suppress it.
    #[test]
    fn a_disabled_repo_package_renders_once() {
        const CRB_CONTENT: &str = "[codeready-builder-for-rhel-9-aarch64-rpms]\n\
             baseurl=https://example.invalid/crb\nenabled=1\n";
        const ENABLEREPO: &str = "--enablerepo=epel-cisco-openh264";
        const INSTALL_LINE: &str = "    openh264 \\";
        const GROUP: &str = "Multimedia";
        const KEY_PATH: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-cisco";
        const KEYED: &str = "[epel-cisco-openh264]\n\
             metalink=https://example.invalid/metalink\n\
             enabled=0\n\
             gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-cisco\n";

        #[derive(Clone, Copy)]
        enum Want {
            /// One install, carrying the flag; no repo-less block.
            FromRepo,
            /// The repo-less block; no flag, no install by name. `todo`
            /// says whether the manual follow-up names it too.
            Repoless { todo: bool },
            /// Nowhere: no install, no flag, no repo-less block.
            Nothing,
        }
        #[derive(Clone, Copy)]
        enum Leaf {
            /// The snapshot carries no leaf data.
            Unknown,
            /// A package nothing else depends on.
            TopLevel,
            /// A dependency of the included leaf `htop`.
            Dependency,
            /// A dependency of an excluded leaf only.
            DependencyOfExcluded,
        }
        struct Case {
            name: &'static str,
            source_repo: &'static str,
            repo_file: Option<(&'static str, bool)>,
            crb: bool,
            included: bool,
            state: PackageState,
            leaf: Leaf,
            group_member: bool,
            /// The section names a `gpgkey=file://` key: `Some(included)`.
            key: Option<bool>,
            want: Want,
        }
        const BASE: Case = Case {
            name: "disabled repo shipped, package included",
            source_repo: DISABLED_REPO_ID,
            repo_file: Some((DISABLED_REPO_CONTENT, true)),
            crb: false,
            included: true,
            state: PackageState::Added,
            leaf: Leaf::Unknown,
            group_member: false,
            key: None,
            want: Want::FromRepo,
        };
        let cases = [
            BASE,
            Case {
                name: "disabled repo shipped alongside CRB",
                crb: true,
                ..BASE
            },
            Case {
                name: "disabled repo not captured",
                repo_file: None,
                want: Want::Repoless { todo: false },
                ..BASE
            },
            Case {
                name: "disabled repo excluded in refine",
                repo_file: Some((DISABLED_REPO_CONTENT, false)),
                want: Want::Repoless { todo: false },
                ..BASE
            },
            Case {
                name: "package excluded in refine",
                included: false,
                want: Want::Nothing,
                ..BASE
            },
            Case {
                name: "@commandline package is unchanged",
                source_repo: "@commandline",
                want: Want::Repoless { todo: true },
                ..BASE
            },
            Case {
                name: "a no-repo state is not installable by name, whatever its repo",
                state: PackageState::NoRepo,
                want: Want::Repoless { todo: true },
                ..BASE
            },
            Case {
                name: "a leaf installs from its repo",
                leaf: Leaf::TopLevel,
                ..BASE
            },
            Case {
                name: "a non-leaf dependency of an included package installs from its repo",
                leaf: Leaf::Dependency,
                ..BASE
            },
            Case {
                name: "the same dependency, excluded, still installs: it is pulled in",
                leaf: Leaf::Dependency,
                included: false,
                ..BASE
            },
            Case {
                name: "a dependency of an excluded leaf only is not named",
                leaf: Leaf::DependencyOfExcluded,
                want: Want::Nothing,
                ..BASE
            },
            Case {
                name: "a group member still installs: the group transaction lacks the repo",
                group_member: true,
                ..BASE
            },
            Case {
                name: "the section's GPG key ships",
                repo_file: Some((KEYED, true)),
                key: Some(true),
                ..BASE
            },
            Case {
                name: "the section's GPG key is excluded",
                repo_file: Some((KEYED, true)),
                key: Some(false),
                want: Want::Repoless { todo: false },
                ..BASE
            },
            Case {
                name: "the section's GPG key was never captured",
                repo_file: Some((KEYED, true)),
                want: Want::Repoless { todo: false },
                ..BASE
            },
        ];

        for case in &cases {
            let mut snap = snapshot_with_packages(&["openh264", "htop"]);
            make_disabled_repo_package(&mut snap, "openh264", case.source_repo);
            let mut ctx = RenderContext::default();
            {
                let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
                let pkg = rpm
                    .packages_added
                    .iter_mut()
                    .find(|p| p.name == "openh264")
                    .expect("fixture has openh264");
                pkg.disposition = Disposition::from_bool(case.included);
                pkg.state = case.state.clone();
                if let Some((content, included)) = case.repo_file {
                    rpm.repo_files
                        .push(repo_file(DISABLED_REPO_PATH, content, included));
                }
                if case.crb {
                    rpm.repo_files
                        .push(repo_file("/etc/yum.repos.d/crb.repo", CRB_CONTENT, true));
                }
                if let Some(included) = case.key {
                    rpm.gpg_keys.push(repo_file(KEY_PATH, "", included));
                }
                match case.leaf {
                    Leaf::Unknown => {}
                    Leaf::TopLevel => {
                        rpm.leaf_packages =
                            Some(vec!["openh264.x86_64".into(), "htop.x86_64".into()]);
                    }
                    Leaf::Dependency => {
                        rpm.leaf_packages = Some(vec!["htop.x86_64".into()]);
                        rpm.leaf_dep_tree =
                            serde_json::json!({ "htop.x86_64": ["openh264.x86_64"] });
                    }
                    Leaf::DependencyOfExcluded => {
                        let mut parent = rpm.packages_added[1].clone();
                        parent.name = "vlc".into();
                        parent.disposition = Disposition::excluded();
                        rpm.packages_added.push(parent);
                        rpm.leaf_packages = Some(vec!["htop.x86_64".into(), "vlc.x86_64".into()]);
                        rpm.leaf_dep_tree =
                            serde_json::json!({ "vlc.x86_64": ["openh264.x86_64"] });
                    }
                }
                if case.group_member {
                    rpm.installed_groups = Some(vec![inspectah_core::types::rpm::InstalledGroup {
                        name: GROUP.into(),
                        members: vec!["openh264".into()],
                        optional_installed: vec![],
                        membership: inspectah_core::types::rpm::GroupMembership::Verified {
                            missing: vec![],
                        },
                    }]);
                    ctx.group_states
                        .insert(GROUP.into(), GroupRenderState::Renderable);
                }
            }
            let output = render_containerfile(&snap, None, Some(&ctx));
            let installs = output.lines().filter(|l| *l == INSTALL_LINE).count();
            let todo = output.contains("# TODO: 'openh264");

            match case.want {
                Want::FromRepo => {
                    assert_eq!(installs, 1, "{}: one install:\n{output}", case.name);
                    let flagged: Vec<&str> = output
                        .lines()
                        .filter(|l| l.starts_with("RUN dnf install") && l.contains(ENABLEREPO))
                        .collect();
                    assert_eq!(
                        flagged.len(),
                        1,
                        "{}: one flagged RUN:\n{output}",
                        case.name
                    );
                    assert_eq!(
                        flagged[0].contains("--enablerepo=codeready-builder-"),
                        case.crb,
                        "{}: CRB flags ride along exactly when CRB ships:\n{output}",
                        case.name
                    );
                    assert!(
                        !output.contains("# MANUAL: openh264")
                            && !output.contains("Repo-less RPM packages"),
                        "{}: not in the repo-less block:\n{output}",
                        case.name
                    );
                    assert!(!todo, "{}: no manual follow-up:\n{output}", case.name);
                }
                Want::Repoless { todo: want_todo } => {
                    assert_eq!(installs, 0, "{}: no install by name:\n{output}", case.name);
                    assert!(
                        !output.contains("--enablerepo"),
                        "{}: no flag:\n{output}",
                        case.name
                    );
                    assert!(
                        output.contains("# MANUAL: openh264"),
                        "{}: the repo-less block keeps it:\n{output}",
                        case.name
                    );
                    assert_eq!(
                        todo, want_todo,
                        "{}: manual follow-up:\n{output}",
                        case.name
                    );
                }
                Want::Nothing => {
                    assert_eq!(installs, 0, "{}: no install:\n{output}", case.name);
                    assert!(
                        !output.contains("--enablerepo"),
                        "{}: no flag:\n{output}",
                        case.name
                    );
                    assert!(
                        !output.contains("openh264"),
                        "{}: named nowhere:\n{output}",
                        case.name
                    );
                }
            }
            assert!(
                output.contains("    htop \\"),
                "{}: the control, an ordinary package, still installs:\n{output}",
                case.name
            );
        }
    }

    /// The package transactions run repo-enabling first, then the combined
    /// install of the disabled-repo packages and local RPMs, then the group
    /// install, then the plain list. A group member or plain package may
    /// depend on a disabled-repo package, and neither of those
    /// transactions enables its repo.
    #[test]
    fn disabled_repo_transactions_run_before_the_group_and_plain_ones() {
        const GROUP: &str = "Multimedia";
        let mut snap = snapshot_with_packages(&["epel-release", "openh264", "htop"]);
        make_epel_repo_enabling(&mut snap, "epel-release");
        make_disabled_repo_package(&mut snap, "openh264", DISABLED_REPO_ID);
        {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            rpm.repo_files
                .push(repo_file(DISABLED_REPO_PATH, DISABLED_REPO_CONTENT, true));
            rpm.installed_groups = Some(vec![inspectah_core::types::rpm::InstalledGroup {
                name: GROUP.into(),
                members: vec!["gstreamer1".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }]);
        }
        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert(GROUP.into(), GroupRenderState::Renderable);

        let output = render_containerfile(&snap, None, Some(&ctx));
        let at = |needle: &str| {
            output
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle:?}:\n{output}"))
        };
        let order = [
            at("# === Repo-enabling packages (1) ==="),
            at("# === Packages from repos disabled on the source host (1) ==="),
            at("# === Package Groups (1) ==="),
            at("# === Packages (1) ==="),
        ];
        assert!(
            order.windows(2).all(|w| w[0] < w[1]),
            "transaction order {order:?}:\n{output}"
        );
        assert_eq!(
            output
                .lines()
                .filter(|l| l.starts_with("RUN dnf install") && l.contains("--enablerepo="))
                .count(),
            1,
            "one transaction for the disabled repos:\n{output}"
        );
    }

    /// A leaf from one disabled repo depends on a package from another,
    /// and the repos sort the opposite way round. A transaction per repo in
    /// id order installed the leaf first, with its dependency's repo still
    /// disabled. One transaction enabling both resolves them together.
    #[test]
    fn disabled_repos_install_together_whatever_their_dependency_order() {
        const APP_REPO: &str = "/etc/yum.repos.d/a-app.repo";
        const LIB_REPO: &str = "/etc/yum.repos.d/z-lib.repo";
        let mut snap = snapshot_with_packages(&["vendor-app", "vendor-lib", "htop"]);
        make_disabled_repo_package(&mut snap, "vendor-app", "a-app");
        make_disabled_repo_package(&mut snap, "vendor-lib", "z-lib");
        {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            rpm.repo_files.push(repo_file(
                APP_REPO,
                "[a-app]\nbaseurl=https://example.invalid/app\nenabled=0\n",
                true,
            ));
            rpm.repo_files.push(repo_file(
                LIB_REPO,
                "[z-lib]\nbaseurl=https://example.invalid/lib\nenabled=0\n",
                true,
            ));
            rpm.leaf_packages = Some(vec!["vendor-app.x86_64".into(), "htop.x86_64".into()]);
            rpm.leaf_dep_tree = serde_json::json!({ "vendor-app.x86_64": ["vendor-lib.x86_64"] });
        }

        let output = render_containerfile(&snap, None, None);
        let flagged: Vec<&str> = output
            .lines()
            .filter(|l| l.starts_with("RUN dnf install") && l.contains("--enablerepo="))
            .collect();
        assert_eq!(
            flagged,
            vec!["RUN dnf install -y --enablerepo=a-app --enablerepo=z-lib \\"],
            "one transaction enabling both repos:\n{output}"
        );
        let body = &output[output.find(flagged[0]).expect("the flagged transaction")..];
        let body = &body[..body.find("&& dnf clean all").expect("the tail")];
        assert!(
            body.contains("    vendor-app \\") && body.contains("    vendor-lib \\"),
            "both packages in it:\n{output}"
        );
        assert!(
            output.contains("Packages from repos disabled on the source host (2)"),
            "{output}"
        );
    }

    /// Two disabled repos and one upload, in each dependency direction.
    /// `vendor-app` comes from `a-app` and depends on `vendor-lib` from
    /// `z-lib`; one of the two is uploaded. Whichever it is, the upload and
    /// the disabled-repo package install in the same transaction, so dnf
    /// resolves the dependency from the file or from the enabled repo.
    #[test]
    fn an_upload_and_a_disabled_repo_package_install_together_either_way() {
        struct Case {
            uploaded: &'static str,
            from_repo: &'static str,
            repo: &'static str,
        }
        let cases = [
            Case {
                uploaded: "vendor-lib",
                from_repo: "vendor-app",
                repo: "a-app",
            },
            Case {
                uploaded: "vendor-app",
                from_repo: "vendor-lib",
                repo: "z-lib",
            },
        ];
        for case in &cases {
            let mut snap = snapshot_with_packages(&["vendor-app", "vendor-lib", "htop"]);
            make_disabled_repo_package(&mut snap, "vendor-app", "a-app");
            make_disabled_repo_package(&mut snap, "vendor-lib", "z-lib");
            {
                let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
                rpm.repo_files.push(repo_file(
                    "/etc/yum.repos.d/a-app.repo",
                    "[a-app]\nbaseurl=https://example.invalid/app\nenabled=0\n",
                    true,
                ));
                rpm.repo_files.push(repo_file(
                    "/etc/yum.repos.d/z-lib.repo",
                    "[z-lib]\nbaseurl=https://example.invalid/lib\nenabled=0\n",
                    true,
                ));
                rpm.leaf_packages = Some(vec!["vendor-app.x86_64".into(), "htop.x86_64".into()]);
                rpm.leaf_dep_tree =
                    serde_json::json!({ "vendor-app.x86_64": ["vendor-lib.x86_64"] });
            }
            let upload = format!("{}-2-1.el9.x86_64.rpm", case.uploaded);
            let mut ctx = RenderContext::default();
            ctx.verified_uploads.insert(
                format!("{}.x86_64", case.uploaded),
                inspectah_core::types::verified_upload::VerifiedUpload {
                    canonical: format!("{}.x86_64", case.uploaded),
                    basename: inspectah_core::rpm_filename::StagedName::parse(&upload)
                        .expect("a valid basename"),
                    uploaded_version: None,
                },
            );

            let output = render_containerfile(&snap, None, Some(&ctx));
            let runs: Vec<&str> = output
                .lines()
                .filter(|l| {
                    l.starts_with("RUN dnf install") || l.starts_with("RUN dnf localinstall")
                })
                .collect();
            let expected_run = format!("RUN dnf install -y --enablerepo={} \\", case.repo);
            assert_eq!(
                runs,
                vec![expected_run.as_str(), "RUN dnf install -y \\"],
                "{}: one combined transaction, then the plain list:\n{output}",
                case.uploaded
            );
            let start = output.find(&expected_run).expect("checked above");
            let body = &output[start..];
            let body = &body[..body.find("&& dnf clean all").expect("the tail")];
            for operand in [
                format!("    {} \\", case.from_repo),
                format!("    /tmp/{upload} \\"),
            ] {
                assert!(
                    body.lines().any(|l| l == operand),
                    "{}: {operand:?} in the combined transaction:\n{output}",
                    case.uploaded
                );
            }
            assert_eq!(
                output
                    .matches(&format!("COPY repoless-packages/{upload} /tmp/"))
                    .count(),
                1,
                "{}: one COPY:\n{output}",
                case.uploaded
            );
            assert!(
                output.find(&format!("COPY repoless-packages/{upload}")) < Some(start),
                "{}: the COPY precedes the install:\n{output}",
                case.uploaded
            );
        }
    }

    /// A cached repo-less RPM installs in the package phase, before the
    /// `systemctl enable` of a unit it owns.
    #[test]
    fn a_cached_repoless_rpm_installs_before_its_unit_is_enabled() {
        let mut snap = snapshot_with_packages(&["custom-tool", "htop"]);
        {
            let pkg = &mut snap.rpm.as_mut().expect("rpm").packages_added[0];
            pkg.source_repo = "@commandline".into();
            pkg.version = "1.0".into();
            pkg.release = "1.el9".into();
            pkg.repoless_cached = true;
            pkg.repoless_annotation = "No repo source \u{2014} cached RPM bundled".into();
        }
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                inspectah_core::types::units::UnitStateChange::new(
                    test_carried_unit(
                        "custom-tool.service".to_owned().try_into().unwrap(),
                        Some("custom-tool".into()),
                    ),
                    inspectah_core::types::units::UnitState::Enabled,
                    Some(inspectah_core::types::units::PresetDefault::Disable),
                )
                .unwrap(),
            ],
            inventory: vec![],
            drop_ins: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });

        let output = render_containerfile(&snap, None, None);
        let at = |needle: &str| {
            output
                .lines()
                .position(|l| l == needle)
                .unwrap_or_else(|| panic!("missing {needle:?}:\n{output}"))
        };
        let install = at("    /tmp/custom-tool-1.0-1.el9.x86_64.rpm \\");
        let enable = at("    custom-tool.service");
        assert!(install < enable, "{output}");
        assert_eq!(
            output
                .matches("COPY repoless-packages/custom-tool-1.0-1.el9.x86_64.rpm")
                .count(),
            1
        );
    }

    /// The case the multiarch naming fix was for: both arches are non-leaf
    /// disabled-repo dependencies of an included leaf. Naming came from
    /// counts over the plain list's selection, which leaves non-leaf
    /// packages out, so the pair fell back to a bare name and dedup
    /// collapsed it to one operand.
    #[test]
    fn a_non_leaf_multiarch_pair_from_a_disabled_repo_keeps_both_arches() {
        let mut snap = snapshot_with_packages(&["openh264", "htop"]);
        {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            let mut i686 = rpm.packages_added[0].clone();
            i686.arch = "i686".into();
            rpm.packages_added.push(i686);
            rpm.repo_files
                .push(repo_file(DISABLED_REPO_PATH, DISABLED_REPO_CONTENT, true));
            rpm.leaf_packages = Some(vec!["htop.x86_64".into()]);
            rpm.leaf_dep_tree =
                serde_json::json!({ "htop.x86_64": ["openh264.x86_64", "openh264.i686"] });
        }
        make_disabled_repo_package(&mut snap, "openh264", DISABLED_REPO_ID);

        let output = render_containerfile(&snap, None, None);

        assert!(
            output.contains("Packages from repos disabled on the source host (2)"),
            "{output}"
        );
        assert!(output.contains("    openh264.i686 \\"), "{output}");
        assert!(output.contains("    openh264.x86_64 \\"), "{output}");
        assert!(!output.contains("    openh264 \\"), "{output}");
    }

    /// A cached local RPM routes its leaf tree like any installed leaf, as
    /// released: `local-app` came from `@commandline` with its RPM cached,
    /// and on the host it pulled in both providers of a capability it
    /// requires, `provider-a` and `provider-b`, which only a disabled repo
    /// serves. Both are excluded, and both are named in the transaction
    /// that enables that repo, beside the cached RPM, so dnf can resolve
    /// `local-app` there.
    #[test]
    fn a_cached_local_rpm_routes_its_leaf_tree_as_released() {
        let mut snap = snapshot_with_packages(&["local-app", "provider-a", "provider-b"]);
        {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            let app = &mut rpm.packages_added[0];
            app.source_repo = "@commandline".into();
            app.version = "1.0".into();
            app.release = "1".into();
            app.repoless_cached = true;
            app.repoless_annotation = "No repo source \u{2014} cached RPM bundled".into();
            for provider in &mut rpm.packages_added[1..] {
                provider.disposition = Disposition::excluded();
            }
            rpm.repo_files
                .push(repo_file(DISABLED_REPO_PATH, DISABLED_REPO_CONTENT, true));
            rpm.leaf_packages = Some(vec!["local-app.x86_64".into()]);
            rpm.auto_packages = Some(vec!["provider-a.x86_64".into(), "provider-b.x86_64".into()]);
            rpm.leaf_dep_tree = serde_json::json!({
                "local-app.x86_64": ["provider-a.x86_64", "provider-b.x86_64"],
            });
        }
        make_disabled_repo_package(&mut snap, "provider-a", DISABLED_REPO_ID);
        make_disabled_repo_package(&mut snap, "provider-b", DISABLED_REPO_ID);

        let output = render_containerfile(&snap, None, None);
        let run = format!("RUN dnf install -y --enablerepo={DISABLED_REPO_ID} \\");
        let start = output
            .find(&run)
            .unwrap_or_else(|| panic!("a transaction enables the repo:\n{output}"));
        let body = &output[start..];
        let body = &body[..body.find("&& dnf clean all").expect("the tail")];
        for operand in [
            "    provider-a \\",
            "    provider-b \\",
            "    /tmp/local-app-1.0-1.x86_64.rpm \\",
        ] {
            assert!(
                body.lines().any(|l| l == operand),
                "{operand:?} in the combined transaction:\n{output}"
            );
        }
    }

    /// An operator's upload wins over the disabled repo: the package renders
    /// once, from the uploaded RPM in the repo-less block, with no
    /// `--enablerepo` transaction. Without the upload the same snapshot
    /// installs from the repo, which is the control.
    #[test]
    fn a_verified_upload_wins_over_a_disabled_repo() {
        const UPLOAD: &str = "openh264-2.4.2-1.el9.x86_64.rpm";
        let mut snap = snapshot_with_packages(&["openh264", "htop"]);
        snap.rpm
            .as_mut()
            .expect("fixture has an rpm section")
            .repo_files
            .push(repo_file(DISABLED_REPO_PATH, DISABLED_REPO_CONTENT, true));
        make_disabled_repo_package(&mut snap, "openh264", DISABLED_REPO_ID);

        let without = render_containerfile(&snap, None, Some(&RenderContext::default()));
        assert!(
            without.contains("--enablerepo=epel-cisco-openh264"),
            "{without}"
        );

        let mut ctx = RenderContext::default();
        ctx.verified_uploads.insert(
            "openh264.x86_64".into(),
            inspectah_core::types::verified_upload::VerifiedUpload {
                canonical: "openh264.x86_64".into(),
                basename: inspectah_core::rpm_filename::StagedName::parse(UPLOAD)
                    .expect("a valid basename"),
                uploaded_version: None,
            },
        );
        let with = render_containerfile(&snap, None, Some(&ctx));

        assert!(!with.contains("--enablerepo"), "{with}");
        assert!(
            with.contains(&format!("COPY repoless-packages/{UPLOAD} /tmp/")),
            "{with}"
        );
        assert!(!with.contains("    openh264 \\"), "{with}");
    }

    /// Both arches of a multiarch pair from a disabled repo install, each
    /// by `name.arch` as the plain list names them, and the header counts
    /// what the transaction installs.
    #[test]
    fn a_disabled_repo_multiarch_pair_installs_both_arches() {
        let mut snap = snapshot_with_packages(&["openh264", "htop"]);
        {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            let mut i686 = rpm.packages_added[0].clone();
            i686.arch = "i686".into();
            rpm.packages_added.push(i686);
            rpm.repo_files
                .push(repo_file(DISABLED_REPO_PATH, DISABLED_REPO_CONTENT, true));
        }
        make_disabled_repo_package(&mut snap, "openh264", DISABLED_REPO_ID);

        let output = render_containerfile(&snap, None, None);

        assert!(
            output.contains("Packages from repos disabled on the source host (2)"),
            "{output}"
        );
        assert!(output.contains("    openh264.i686 \\"), "{output}");
        assert!(output.contains("    openh264.x86_64 \\"), "{output}");
        assert!(!output.contains("    openh264 \\"), "{output}");
    }

    #[test]
    fn repo_enabling_block_replaces_the_duplicate_manual_block() {
        let mut snap = snapshot_with_packages(&["epel-release", "htop"]);
        make_epel_repo_enabling(&mut snap, "epel-release");
        snap.os_release = Some(inspectah_core::types::os::OsRelease {
            version_id: "9.6".into(),
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);

        // § 5.2's block text, hand-transcribed, through the active install.
        let expected = r"# === Repo-enabling packages (1) ===
# epel-release was installed outside any repo on the source host; the host's
# enabled repos served it, and its repo files and key are copied above, so it
# installs from the copied definition. The build needs those repo endpoints
# reachable with any credentials and CA trust they require. Installing after the
# COPY may leave a cosmetic epel.repo.rpmnew. Alternative, when
# dl.fedoraproject.org is reachable:
# RUN dnf install -y https://dl.fedoraproject.org/pub/epel/epel-release-latest-9.noarch.rpm
RUN dnf install -y \
    epel-release \";
        assert!(
            output.contains(expected),
            "§ 5.2 block text:\nexpected:\n{expected}\ngot:\n{output}"
        );

        // § 8.3's active lines, in order.
        let repos_at = output
            .find("COPY config/etc/yum.repos.d/ /etc/yum.repos.d/")
            .expect("the repo files are copied");
        let keys_at = output
            .find("COPY config/etc/pki/rpm-gpg/ /etc/pki/rpm-gpg/")
            .expect("the GPG keys are copied");
        let install_at = output.find(expected).expect("checked above");
        assert!(
            repos_at < keys_at && keys_at < install_at,
            "the COPYs must precede the install:\n{output}"
        );

        // The permalink is advice, never an instruction.
        for line in output
            .lines()
            .filter(|l| l.contains("dl.fedoraproject.org"))
        {
            assert!(
                line.starts_with('#'),
                "the permalink reached an active line: {line}"
            );
        }
        assert!(
            !output.contains("# MANUAL: epel-release"),
            "the package that used to render twice still does:\n{output}"
        );
        assert!(
            !output.contains("# TODO: 'epel-release"),
            "a repo-enabling package needs no manual follow-up:\n{output}"
        );
    }

    /// `vendor-release` owns `vendor.repo` but is served by `[bootstrap]`
    /// from a file it does not own -- the two-repository case, where
    /// losing either half is a demotion.
    fn two_repository_snapshot() -> InspectionSnapshot {
        let mut snap = snapshot_with_packages(&["vendor-release", "htop"]);
        let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
        for pkg in rpm
            .packages_added
            .iter_mut()
            .filter(|p| p.name == "vendor-release")
        {
            pkg.source_repo = "@commandline".into();
            pkg.repo_enabling_from = vec![inspectah_core::types::repo::RepoId::new("bootstrap")];
        }
        rpm.repo_files.push(repo_file(
            "/etc/yum.repos.d/vendor.repo",
            "[vendor]\nbaseurl=https://example.invalid/vendor\nenabled=1\n\
             gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-VENDOR\n",
            true,
        ));
        rpm.repo_files.push(repo_file(
            "/etc/yum.repos.d/bootstrap.repo",
            "[bootstrap]\nbaseurl=https://example.invalid/bootstrap\nenabled=1\n\
             gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-BOOTSTRAP\n",
            true,
        ));
        rpm.gpg_keys
            .push(repo_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-VENDOR", "", true));
        rpm.gpg_keys.push(repo_file(
            "/etc/pki/rpm-gpg/RPM-GPG-KEY-BOOTSTRAP",
            "",
            true,
        ));
        rpm.file_ownership.push(owns(
            "vendor-release",
            &[
                "/etc/yum.repos.d/vendor.repo",
                "/etc/pki/rpm-gpg/RPM-GPG-KEY-VENDOR",
            ],
        ));
        snap
    }

    fn repo_file_mut<'a>(
        snap: &'a mut InspectionSnapshot,
        path: &str,
    ) -> &'a mut inspectah_core::types::rpm::RepoFile {
        snap.rpm
            .as_mut()
            .expect("fixture has an rpm section")
            .repo_files
            .iter_mut()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("fixture carries {path}"))
    }

    fn exclude_key(snap: &mut InspectionSnapshot, name: &str) {
        let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
        for key in rpm.gpg_keys.iter_mut().filter(|k| k.path.ends_with(name)) {
            key.disposition = Disposition::excluded();
        }
    }

    /// One way the export can lose a repo-enabling package's proof, and
    /// the section and repo the FIXME must then name.
    struct DemotionCase {
        label: &'static str,
        mutate: fn(&mut InspectionSnapshot),
        id: &'static str,
        /// The repo the FIXME names, when re-including it in refine would
        /// serve the package again.
        repo: Option<&'static str>,
    }

    #[test]
    fn losing_the_serving_repo_demotes_the_package() {
        const ACTIVE_INSTALL: &str = "    vendor-release \\";
        const FIXME_TAIL: &str = "vendor-release installs from repo bootstrap, whose \
                                  definition this export does not carry";

        // The control: everything carried, so the demotion half below can
        // fail. Re-including bootstrap.repo is this same state.
        let served = render_containerfile(&two_repository_snapshot(), None, None);
        assert!(
            served.contains(ACTIVE_INSTALL),
            "the carried case must install by name, or every case below is vacuous:\n{served}"
        );
        assert!(
            !served.contains("# FIXME:"),
            "the carried case must not warn:\n{served}"
        );

        // Each way the export can lose the proof, and the repo the FIXME
        // names for it. A repo is named only when the refine toggle accepts
        // it and re-including it would serve the package again: [bootstrap]
        // carried with enabled=0 is host-disabled, which the toggle
        // refuses. A dropped file or key the package owns comes back only
        // with [vendor], the repo its own file defines.
        let cases = [
            DemotionCase {
                label: "bootstrap.repo excluded",
                mutate: |s| {
                    repo_file_mut(s, "/etc/yum.repos.d/bootstrap.repo").disposition =
                        Disposition::excluded();
                },
                id: "bootstrap",
                repo: Some("bootstrap"),
            },
            DemotionCase {
                label: "[bootstrap] carried with enabled=0",
                mutate: |s| {
                    repo_file_mut(s, "/etc/yum.repos.d/bootstrap.repo").content =
                        "[bootstrap]\nbaseurl=https://example.invalid/bootstrap\nenabled=0\n"
                            .into();
                },
                id: "bootstrap",
                repo: None,
            },
            DemotionCase {
                label: "[bootstrap]'s gpgkey excluded",
                mutate: |s| {
                    let rpm = s.rpm.as_mut().expect("fixture has an rpm section");
                    for key in rpm
                        .gpg_keys
                        .iter_mut()
                        .filter(|k| k.path.ends_with("RPM-GPG-KEY-BOOTSTRAP"))
                    {
                        key.disposition = Disposition::excluded();
                    }
                },
                id: "bootstrap",
                repo: Some("bootstrap"),
            },
            DemotionCase {
                label: "the vendor.repo the package owns is excluded",
                mutate: |s| {
                    repo_file_mut(s, "/etc/yum.repos.d/vendor.repo").disposition =
                        Disposition::excluded();
                },
                id: "bootstrap",
                repo: Some("vendor"),
            },
            // Re-including [bootstrap] brings z.repo back but leaves the
            // owned vendor.repo dropped; [vendor] restores the proof.
            DemotionCase {
                label: "the owned vendor.repo is excluded beside an excluded later [bootstrap]",
                mutate: |s| {
                    repo_file_mut(s, "/etc/yum.repos.d/vendor.repo").disposition =
                        Disposition::excluded();
                    s.rpm
                        .as_mut()
                        .expect("fixture has an rpm section")
                        .repo_files
                        .push(repo_file(
                            "/etc/yum.repos.d/z.repo",
                            "[bootstrap]\nbaseurl=https://example.invalid/z\nenabled=1\n",
                            false,
                        ));
                },
                id: "bootstrap",
                repo: Some("vendor"),
            },
            // An included a.repo dnf reads before bootstrap.repo defines
            // [bootstrap] disabled, which the toggle refuses as host-disabled.
            // Re-including [vendor] leaves that copy the one dnf uses, so
            // no repo is named.
            DemotionCase {
                label: "the owned vendor.repo is excluded and a.repo shadows [bootstrap] disabled",
                mutate: |s| {
                    repo_file_mut(s, "/etc/yum.repos.d/vendor.repo").disposition =
                        Disposition::excluded();
                    s.rpm
                        .as_mut()
                        .expect("fixture has an rpm section")
                        .repo_files
                        .push(repo_file(
                            "/etc/yum.repos.d/a.repo",
                            "[bootstrap]\nbaseurl=https://example.invalid/a\nenabled=0\n",
                            true,
                        ));
                },
                id: "bootstrap",
                repo: None,
            },
            DemotionCase {
                label: "the vendor key the package owns is excluded",
                mutate: |s| exclude_key(s, "RPM-GPG-KEY-VENDOR"),
                id: "bootstrap",
                repo: Some("vendor"),
            },
            DemotionCase {
                label: "the owned vendor key is excluded and a.repo shadows [bootstrap] disabled",
                mutate: |s| {
                    exclude_key(s, "RPM-GPG-KEY-VENDOR");
                    s.rpm
                        .as_mut()
                        .expect("fixture has an rpm section")
                        .repo_files
                        .push(repo_file(
                            "/etc/yum.repos.d/a.repo",
                            "[bootstrap]\nbaseurl=https://example.invalid/a\nenabled=0\n",
                            true,
                        ));
                },
                id: "bootstrap",
                repo: None,
            },
        ];

        for DemotionCase {
            label,
            mutate,
            id,
            repo,
        } in cases
        {
            let mut snap = two_repository_snapshot();
            mutate(&mut snap);

            // Following the advice must serve the package: re-including
            // the named repo as refine does restores the active install.
            if let Some(repo) = repo {
                let mut followed = snap.clone();
                reinclude_repo_as_refine_does(&mut followed, repo);
                let restored = render_containerfile(&followed, None, None);
                assert!(
                    restored.contains(ACTIVE_INSTALL) && !restored.contains("# FIXME:"),
                    "{label}: re-including {repo} must serve the package again:\n{restored}"
                );
            }

            let output = render_containerfile(&snap, None, None);
            assert_eq!(id, "bootstrap", "the tail names the first serving id");
            let expected = match repo {
                Some(repo) => format!(
                    "# FIXME: re-include repo {repo}, which also re-includes its packages, or \
                     upload the RPM; {FIXME_TAIL}"
                ),
                None => format!(
                    "# FIXME: upload the RPM; {FIXME_TAIL}, and re-including no repo in refine \
                     restores it"
                ),
            };
            assert!(
                output.contains(&expected),
                "{label}:\nexpected:\n{expected}\ngot:\n{output}"
            );
            assert!(
                !output.contains(ACTIVE_INSTALL),
                "{label}: the renderer kept an active install:\n{output}"
            );

            // The projection half: the annotation is what returns the
            // upload control, and what makes the repo-less block render.
            super::super::repo_enabling::demote_lost_routes(&mut snap);
            let demoted = snap
                .rpm
                .as_ref()
                .expect("fixture has an rpm section")
                .packages_added
                .iter()
                .find(|p| p.name == "vendor-release")
                .expect("fixture has vendor-release");
            assert_eq!(
                demoted.repoless_annotation,
                format!(
                    "No repo source: the repo that served vendor-release ({id}) \
                     is not carried by this export"
                ),
                "{label}"
            );
            let after = render_containerfile(&snap, None, None);
            assert!(
                !after.contains("# MANUAL: vendor-release"),
                "{label}: the FIXME is the demoted package's only advice:\n{after}"
            );
            assert!(
                after.contains(&expected),
                "{label}: the annotation must not cost the FIXME:\n{after}"
            );
            assert!(
                !after.contains(ACTIVE_INSTALL),
                "{label}: still no active install after demotion:\n{after}"
            );
        }

        // A serving id no captured file defines: the toggle refuses it,
        // and [vendor] does not restore it, so no repo is named.
        let mut snap = two_repository_snapshot();
        for pkg in snap
            .rpm
            .as_mut()
            .expect("fixture has an rpm section")
            .packages_added
            .iter_mut()
            .filter(|p| p.name == "vendor-release")
        {
            pkg.repo_enabling_from = vec![inspectah_core::types::repo::RepoId::new("mirror")];
        }
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains(
                "# FIXME: upload the RPM; vendor-release installs from repo mirror, whose \
                 definition this export does not carry, and re-including no repo in refine \
                 restores it"
            ),
            "an undefined serving id:\n{output}"
        );
        assert!(
            !output.contains("under Configuration Files"),
            "no file exists to name:\n{output}"
        );
    }

    #[test]
    fn crb_flags_every_dnf_transaction() {
        use inspectah_core::types::selinux::{SelinuxPortLabel, SelinuxSection};

        const CRB_MATCHED: &str = "codeready-builder-for-rhel-9-aarch64-rpms";
        const CRB_VERBATIM: &str = "codeready-builder-rhel9-internal";
        const CRB_REPO_PATH: &str = "/etc/yum.repos.d/crb.repo";
        // The last section is the input the `$(arch)` assertion needs: an
        // id carrying a command substitution reaches the filter and has
        // to be refused there, or "no line contains $(arch)" is satisfied
        // by the fixture rather than by the code.
        const CRB_CONTENT: &str = "[codeready-builder-for-rhel-9-aarch64-rpms]\nenabled=1\n\
             [codeready-builder-rhel9-internal]\nenabled=1\n\
             [crb-mirror-rhel9]\nenabled=1\n\
             [codeready-builder-for-rhel-9-aarch64-debug-rpms]\nenabled=1\n\
             [codeready-builder-for-rhel-9-aarch64-source-rpms]\nenabled=1\n\
             [codeready-builder-$(arch)-rpms]\nenabled=1\n";

        let mut snap = snapshot_with_packages(&["epel-release", "htop"]);
        make_epel_repo_enabling(&mut snap, "epel-release");
        {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            rpm.repo_files
                .push(repo_file(CRB_REPO_PATH, CRB_CONTENT, true));
            rpm.module_streams
                .push(inspectah_core::types::rpm::EnabledModuleStream {
                    module_name: "nodejs".into(),
                    stream: "18".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                });
            rpm.installed_groups = Some(vec![InstalledGroup {
                name: "Development Tools".into(),
                members: vec!["make".into()],
                ..Default::default()
            }]);
        }
        // An SELinux block, so § 3.1's precondition is in the output and
        // the exclusion below is reachable rather than vacuous.
        snap.selinux = Some(SelinuxSection {
            port_labels: vec![SelinuxPortLabel {
                protocol: "tcp".into(),
                port: "8443".into(),
                label_type: "http_port_t".into(),
                disposition: Disposition::included(),
                aggregate: None,
            }],
            ..Default::default()
        });
        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Development Tools".into(), GroupRenderState::Renderable);
        let output = render_containerfile(&snap, None, Some(&ctx));

        // Identify the precondition by the package it installs, not by
        // equality with the const: a line that gained a flag stops being
        // equal to the const, which would take an equality-based filter
        // or guard out of the picture exactly when it should fire.
        const PRECONDITION_PACKAGE: &str = "policycoreutils-python-utils";
        let transactions: Vec<&str> = output
            .lines()
            .filter(|l| l.starts_with("RUN dnf ") && !l.contains(PRECONDITION_PACKAGE))
            .collect();
        assert_eq!(
            transactions.len(),
            4,
            "bootstrap, module stream, group and package list:\n{output}"
        );
        for line in &transactions {
            assert!(
                line.contains(&format!("--enablerepo={CRB_MATCHED}"))
                    && line.contains(&format!("--enablerepo={CRB_VERBATIM}")),
                "transaction missing a CRB flag: {line}"
            );
        }
        assert_eq!(
            output
                .matches("# CRB was enabled on the source host; EPEL packages may depend on it.")
                .count(),
            1,
            "the comment appears once:\n{output}"
        );
        // § 3.1's exclusion, in one assertion: the precondition renders,
        // and it renders verbatim -- so any flag it acquired shows up as
        // the difference rather than as an unsatisfiable predicate that
        // passes.
        let precondition_line = output
            .lines()
            .find(|l| l.starts_with("RUN dnf ") && l.contains(PRECONDITION_PACKAGE))
            .unwrap_or_else(|| {
                panic!("the precondition must render, or the exclusion is vacuous:\n{output}")
            });
        assert_eq!(
            precondition_line,
            super::super::selinux::INSTALL_PRECONDITION[2],
            "§ 3.1's precondition must carry no --enablerepo"
        );
        assert!(
            !output.contains("crb-mirror-rhel9"),
            "a name that merely contains crb is not a CRB section:\n{output}"
        );
        assert!(
            !output.contains("-debug-rpms") && !output.contains("-source-rpms"),
            "debug and source mirrors are not enabled:\n{output}"
        );
        assert!(
            !output.contains("$(arch)"),
            "no id is reconstructed:\n{output}"
        );

        // The debug and source sections alone emit nothing.
        let mut only_excluded = snapshot_with_packages(&["htop"]);
        only_excluded
            .rpm
            .as_mut()
            .expect("fixture has an rpm section")
            .repo_files
            .push(repo_file(
                CRB_REPO_PATH,
                "[codeready-builder-for-rhel-9-aarch64-debug-rpms]\nenabled=1\n\
                 [codeready-builder-for-rhel-9-aarch64-source-rpms]\nenabled=1\n",
                true,
            ));
        let output = render_containerfile(&only_excluded, None, None);
        assert!(
            !output.contains("--enablerepo") && !output.contains("# CRB was enabled"),
            "debug and source sections alone emit nothing:\n{output}"
        );

        // A section the export is not carrying does not reach a RUN line.
        let mut dropped = snapshot_with_packages(&["htop"]);
        dropped
            .rpm
            .as_mut()
            .expect("fixture has an rpm section")
            .repo_files
            .push(repo_file(CRB_REPO_PATH, CRB_CONTENT, false));
        let output = render_containerfile(&dropped, None, None);
        assert!(
            !output.contains("--enablerepo"),
            "an excluded repo file enables nothing:\n{output}"
        );

        // Ids are case-sensitive to dnf: two CRB sections whose ids differ
        // only by case are two repos, and each keeps its own flag with its
        // own spelling, whichever file comes first.
        const CRB_LOWER: &str = "codeready-builder-site-rpms";
        const CRB_UPPER: &str = "codeready-builder-SITE-rpms";
        let lower_file = repo_file(
            "/etc/yum.repos.d/crb-lower.repo",
            &format!("[{CRB_LOWER}]\nenabled=1\n"),
            true,
        );
        let upper_file = repo_file(
            "/etc/yum.repos.d/crb-upper.repo",
            &format!("[{CRB_UPPER}]\nenabled=1\n"),
            true,
        );
        for files in [
            [lower_file.clone(), upper_file.clone()],
            [upper_file.clone(), lower_file.clone()],
        ] {
            let mut snap = snapshot_with_packages(&["epel-release", "htop"]);
            make_epel_repo_enabling(&mut snap, "epel-release");
            snap.rpm
                .as_mut()
                .expect("fixture has an rpm section")
                .repo_files
                .extend(files);
            let output = render_containerfile(&snap, None, None);
            let transactions: Vec<&str> = output
                .lines()
                .filter(|l| l.starts_with("RUN dnf "))
                .collect();
            assert_eq!(
                transactions.len(),
                2,
                "bootstrap and package list:\n{output}"
            );
            for line in &transactions {
                for id in [CRB_LOWER, CRB_UPPER] {
                    // The trailing space keeps a prefix match from passing.
                    assert!(
                        line.contains(&format!("--enablerepo={id} ")),
                        "case-variant CRB id {id} lost its own flag: {line}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_containerfile_package_based() {
        let snap = snapshot_with_packages(&["httpd", "vim-enhanced"]);
        let output = render_containerfile(&snap, None, None);
        // No target_image or rpm.base_image → FROM omitted
        assert!(
            output.contains("# FROM line omitted"),
            "must omit FROM when no base image source"
        );
        assert!(
            output.contains("RUN dnf install -y \\"),
            "must contain dnf install with continuation"
        );
        assert!(output.contains("httpd"), "must contain httpd");
        assert!(output.contains("vim-enhanced"), "must contain vim-enhanced");
        assert!(
            output.contains("&& dnf clean all"),
            "must contain cleanup commands"
        );
    }

    #[test]
    fn test_containerfile_leaf_packages_use_canonical_ids_but_render_package_names() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "httpd".into(),
                    arch: "i686".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::excluded(),
                    ..Default::default()
                },
            ],
            leaf_packages: Some(vec!["httpd.x86_64".into()]),
            auto_packages: Some(vec!["httpd.i686".into()]),
            ..Default::default()
        });

        let output = render_containerfile(&snap, None, None);

        // Packages are now one-per-line; check the indented package lines
        assert!(
            output.lines().any(|line| line.trim().starts_with("httpd")),
            "must render httpd as a package line"
        );
        assert!(
            !output.contains("httpd.x86_64"),
            "must not leak canonical leaf identity"
        );
        assert!(
            !output.contains("httpd.i686"),
            "must not install the non-leaf arch"
        );
    }

    #[test]
    fn test_containerfile_non_leaf_manual_follow_up_survives_leaf_filter() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "local-tool".into(),
                    arch: "x86_64".into(),
                    state: PackageState::LocalInstall,
                    source_repo: String::new(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "orphan-pkg".into(),
                    arch: "x86_64".into(),
                    state: PackageState::NoRepo,
                    source_repo: String::new(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "mystery".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: String::new(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            leaf_packages: Some(vec!["httpd.x86_64".into()]),
            auto_packages: Some(vec![
                "local-tool.x86_64".into(),
                "orphan-pkg.x86_64".into(),
                "mystery.x86_64".into(),
            ]),
            ..Default::default()
        });

        let output = render_containerfile(&snap, None, None);

        // Packages are now one-per-line; collect indented package lines
        let pkg_lines: Vec<&str> = output
            .lines()
            .filter(|l| l.starts_with("    ") && !l.contains("&&") && !l.starts_with("    /"))
            .collect();
        let pkg_text = pkg_lines.join(" ");

        assert!(
            pkg_text.contains("httpd"),
            "leaf package must appear in install block"
        );
        assert!(
            !pkg_text.contains("local-tool")
                && !pkg_text.contains("orphan-pkg")
                && !pkg_text.contains("mystery"),
            "non-leaf unresolved packages must stay off the install block"
        );
        assert!(
            output.contains("# === Manual Follow-up Required ==="),
            "manual follow-up section must be present, got:\n{output}"
        );
        for package in ["local-tool", "orphan-pkg", "mystery"] {
            assert!(
                output.contains(package),
                "manual follow-up must mention {package}, got:\n{output}"
            );
        }
    }

    /// The Manual Follow-up list names only packages going into the image.
    /// An excluded repo-less package is the operator's settled decision,
    /// so it gets no TODO; the same package included keeps its TODO,
    /// unless the repo-less block installs it from its cached RPM.
    #[test]
    fn test_containerfile_manual_follow_up_skips_excluded_packages() {
        const HEADER: &str = "# === Manual Follow-up Required ===";
        struct Case {
            name: &'static str,
            state: PackageState,
            source_repo: &'static str,
            cached: bool,
            included: bool,
            want_todo: bool,
        }
        let cases = [
            Case {
                name: "no recorded repo, excluded",
                state: PackageState::Added,
                source_repo: "",
                cached: false,
                included: false,
                want_todo: false,
            },
            Case {
                name: "no recorded repo, included",
                state: PackageState::Added,
                source_repo: "",
                cached: false,
                included: true,
                want_todo: true,
            },
            Case {
                name: "no-repo state, excluded",
                state: PackageState::NoRepo,
                source_repo: "",
                cached: false,
                included: false,
                want_todo: false,
            },
            Case {
                name: "local install, excluded",
                state: PackageState::LocalInstall,
                source_repo: "@commandline",
                cached: false,
                included: false,
                want_todo: false,
            },
            Case {
                name: "local install, included",
                state: PackageState::LocalInstall,
                source_repo: "@commandline",
                cached: false,
                included: true,
                want_todo: true,
            },
            Case {
                name: "cached RPM, excluded",
                state: PackageState::NoRepo,
                source_repo: "",
                cached: true,
                included: false,
                want_todo: false,
            },
            Case {
                name: "cached RPM, included: the repo-less block installs it",
                state: PackageState::NoRepo,
                source_repo: "",
                cached: true,
                included: true,
                want_todo: false,
            },
        ];
        for case in &cases {
            let mut snap = InspectionSnapshot::new();
            snap.rpm = Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "vendor-tool".into(),
                    version: "1.0".into(),
                    release: "1.el9".into(),
                    arch: "x86_64".into(),
                    state: case.state.clone(),
                    source_repo: case.source_repo.into(),
                    disposition: Disposition::from_bool(case.included),
                    repoless_cached: case.cached,
                    repoless_annotation: "No repo source".into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let output = render_containerfile(&snap, None, None);
            let todo = output
                .lines()
                .any(|l| l.starts_with("# TODO: 'vendor-tool.x86_64'"));
            assert_eq!(todo, case.want_todo, "{}:\n{output}", case.name);
            assert_eq!(
                output.contains(HEADER),
                case.want_todo,
                "{}: the section is there exactly when it has a TODO:\n{output}",
                case.name
            );
        }
    }

    #[test]
    fn test_containerfile_section_ordering() {
        use inspectah_core::types::units::{PresetDefault, UnitState, UnitStateChange};
        // Build a snapshot with data in multiple sections to verify ordering
        let mut snap = snapshot_with_packages(&["httpd"]);
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit("httpd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });
        snap.selinux = Some(inspectah_core::types::selinux::SelinuxSection {
            fips_mode: true,
            ..Default::default()
        });

        let output = render_containerfile(&snap, None, None);

        // Verify section order: packages before services before selinux before epilogue
        let packages_pos = output.find("dnf install -y").unwrap();
        let services_pos = output.find("Systemd Unit State").unwrap();
        let selinux_pos = output.find("Security & Access Control").unwrap();
        let epilogue_pos = output.find("bootc container lint").unwrap();

        assert!(
            packages_pos < services_pos,
            "packages must come before services"
        );
        assert!(
            services_pos < selinux_pos,
            "services must come before selinux"
        );
        assert!(
            selinux_pos < epilogue_pos,
            "selinux must come before epilogue"
        );
    }

    #[test]
    fn test_containerfile_empty_snapshot() {
        let snap = InspectionSnapshot::new();
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("# FROM line omitted"),
            "empty snapshot must omit FROM with comment"
        );
        assert!(
            !output.starts_with("FROM "),
            "empty snapshot must not have a FROM directive"
        );
        assert!(
            output.contains("RUN bootc container lint"),
            "must contain lint epilogue"
        );
    }

    #[test]
    fn test_containerfile_custom_base_image() {
        use inspectah_core::baseline::{ResolutionStrategy, TargetImageIdentity};
        let mut snap = InspectionSnapshot::new();
        snap.target_image = Some(TargetImageIdentity {
            image_ref: "quay.io/custom/image:latest".into(),
            strategy: ResolutionStrategy::CliOverride,
        });
        let output = render_containerfile(&snap, None, None);
        assert!(output.contains("FROM quay.io/custom/image:latest"));
    }

    #[test]
    fn test_containerfile_services() {
        use inspectah_core::types::units::{
            PresetDefault, UnitInventoryEntry, UnitState, UnitStateChange,
        };
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit("httpd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("sshd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("cups.service".to_owned().try_into().unwrap(), None),
                    UnitState::Disabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
            ],
            // The inventory holds every unit: not used by renderer
            inventory: vec![
                UnitInventoryEntry {
                    unit: "httpd.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "sshd.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "chronyd.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "cups.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Disabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "NetworkManager.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Disabled,
                    preset: None,
                },
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("systemctl enable -- \\\n    httpd.service \\\n    sshd.service"),
            "enable must use multi-line continuation"
        );
        assert!(
            output.contains("systemctl disable -- \\\n    cups.service"),
            "disable must use multi-line continuation"
        );
        // Preset-matching units from the inventory must NOT appear
        assert!(
            !output.contains("chronyd"),
            "preset-matching enabled unit must not appear"
        );
        assert!(
            !output.contains("NetworkManager"),
            "preset-matching disabled unit must not appear"
        );
    }

    #[test]
    fn test_containerfile_unsafe_package_skipped() {
        let snap = snapshot_with_packages(&["safe-pkg", "bad;pkg"]);
        let output = render_containerfile(&snap, None, None);
        assert!(output.contains("safe-pkg"));
        // The unsafe package reaches no instruction, and a FIXME names it.
        assert!(
            output
                .lines()
                .all(|l| l.starts_with('#') || !l.contains("bad;pkg")),
            "{output}"
        );
        assert!(
            output.contains("# FIXME: package bad;pkg not installed"),
            "{output}"
        );
    }

    #[test]
    fn test_containerfile_shell_metachar_package_rejected() {
        // Package name with shell command injection
        let snap = snapshot_with_packages(&["legit-pkg", "pkg$(whoami)", "pkg`id`"]);
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("legit-pkg"),
            "safe package must be included"
        );
        // Unsafe packages must not appear in any RUN line
        for line in output.lines() {
            if line.starts_with("RUN ") {
                assert!(
                    !line.contains("$(whoami)"),
                    "RUN line must not contain shell substitution: {line}"
                );
                assert!(
                    !line.contains("`id`"),
                    "RUN line must not contain backtick substitution: {line}"
                );
            }
        }
    }

    #[test]
    fn test_containerfile_unsafe_module_stream_skipped() {
        use inspectah_core::types::rpm::EnabledModuleStream;
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            module_streams: vec![
                EnabledModuleStream {
                    module_name: "safe-module".into(),
                    stream: "1.0".into(),
                    profiles: vec![],
                    disposition: Disposition::included(),
                    baseline_match: false,
                    ..Default::default()
                },
                EnabledModuleStream {
                    module_name: "evil$(whoami)".into(),
                    stream: "2.0".into(),
                    profiles: vec![],
                    disposition: Disposition::included(),
                    baseline_match: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("RUN dnf module enable -y safe-module:1.0"),
            "safe module must be rendered"
        );
        // The unsafe module must not appear in any RUN line
        for line in output.lines() {
            if line.starts_with("RUN ") {
                assert!(
                    !line.contains("$(whoami)"),
                    "RUN line must not contain shell metacharacters: {line}"
                );
            }
        }
        assert!(
            output.contains("FIXME: module stream contains unsafe characters"),
            "unsafe module must produce a FIXME comment"
        );
    }

    #[test]
    fn test_containerfile_unsafe_version_lock_skipped() {
        use inspectah_core::types::rpm::VersionLockEntry;
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            version_locks: vec![
                VersionLockEntry {
                    raw_pattern: "httpd-0:2.4.57-5.el9.*".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                VersionLockEntry {
                    raw_pattern: "pkg;rm -rf /".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("dnf versionlock add httpd"),
            "safe version lock must be rendered"
        );
        // The unsafe pattern must not appear in any RUN line
        for line in output.lines() {
            if line.starts_with("RUN ") || line.starts_with("    dnf ") {
                assert!(
                    !line.contains("rm -rf"),
                    "RUN line must not contain unsafe version lock: {line}"
                );
            }
        }
        assert!(
            output.contains("FIXME: version lock pattern contains unsafe characters"),
            "unsafe version lock must produce a FIXME comment"
        );
    }

    #[test]
    fn test_containerfile_partial_completeness_warning() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Config],
            degraded_sections: vec![],
            reason: "config inspector timed out".into(),
        };
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains(
                "WARNING: This Containerfile was generated from an incomplete inspection"
            ),
            "must contain completeness warning"
        );
        assert!(
            output.contains("config"),
            "must list the incomplete section"
        );
        // Warning must appear before the FROM/omitted comment
        let warning_pos = output.find("WARNING").unwrap();
        let from_pos = output.find("# FROM line omitted").unwrap();
        assert!(
            warning_pos < from_pos,
            "completeness warning must appear before FROM comment"
        );
    }

    #[test]
    fn test_containerfile_full_completeness_no_warning() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Complete;
        let output = render_containerfile(&snap, None, None);
        assert!(
            !output.contains(
                "WARNING: This Containerfile was generated from an incomplete inspection"
            ),
            "complete status must not produce warning"
        );
    }

    #[test]
    fn test_containerfile_unsafe_timer_fixme() {
        use inspectah_core::types::scheduled::{GeneratedTimerUnit, ScheduledTaskSection};
        let mut snap = InspectionSnapshot::new();
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            generated_timer_units: vec![GeneratedTimerUnit {
                name: "evil$(whoami)".into(),
                cron_expr: "0 2 * * *".into(),
                timer_content: "[Timer]".into(),
                service_content: "[Service]".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("FIXME: Timer unit name contains unsafe characters"),
            "unsafe timer must produce FIXME comment, got:\n{output}"
        );
        assert!(
            output.contains("evil$(whoami)"),
            "FIXME must include original unsafe name"
        );
        // Must NOT appear in any RUN line
        for line in output.lines() {
            if line.starts_with("RUN ") {
                assert!(
                    !line.contains("$(whoami)"),
                    "RUN line must not contain unsafe timer name: {line}"
                );
            }
        }
    }

    /// A key is placed, copied and imported by its destination, never by
    /// the spelling a `gpgkey=` value gave it: a doubled slash or a `./`
    /// in the standard directory is still the directory `COPY` with no
    /// import, elsewhere it is one clean `COPY` and import, and two
    /// spellings of one key are one key.
    #[test]
    fn test_containerfile_gpg_keys_by_destination() {
        let key = |path: &str| inspectah_core::types::rpm::RepoFile {
            path: path.into(),
            content: "key-data".into(),
            disposition: Disposition::included(),
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            gpg_keys: vec![
                key("/etc/pki/rpm-gpg//RPM-GPG-KEY-shared"),
                key("/etc/pki/rpm-gpg/RPM-GPG-KEY-shared"),
                key("/etc/pki/rpm-gpg/./RPM-GPG-KEY-dot"),
                key("/opt//custom/keys/signing-key.asc"),
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        let gpg: Vec<&str> = output
            .lines()
            .skip_while(|l| !l.contains("GPG Keys"))
            .take_while(|l| !l.is_empty())
            .collect();
        assert!(gpg[0].contains("GPG Keys (3)"), "{output}");
        // Each directory COPY follows the guard for the directories it
        // writes into.
        let guard = |dirs: &str| {
            [
                format!("RUN for p in {dirs}; do \\"),
                format!(
                    "      [ ! -L \"$p\" ] || {{ echo \"{COPY_REPLACES_LINK}\" >&2; exit 1; }}; \\"
                ),
                "    done".to_string(),
            ]
        };
        let mut expected: Vec<String> = guard("/etc/pki /etc/pki/rpm-gpg").to_vec();
        expected.push("COPY config/etc/pki/rpm-gpg/ /etc/pki/rpm-gpg/".into());
        expected.extend(guard("/opt/custom /opt/custom/keys"));
        expected.push("COPY config/opt/custom/keys/ /opt/custom/keys/".into());
        expected.push("RUN rpm --import /opt/custom/keys/signing-key.asc".into());
        assert_eq!(gpg[1..], expected, "{output}");
        assert!(!output.contains("//"), "{output}");
        assert!(!output.contains("/./"), "{output}");
    }

    #[test]
    fn test_containerfile_gpg_keys_actual_paths() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            gpg_keys: vec![
                inspectah_core::types::rpm::RepoFile {
                    path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9".into(),
                    content: "key-data".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                inspectah_core::types::rpm::RepoFile {
                    path: "/opt/custom/keys/signing-key.asc".into(),
                    content: "key-data".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        // Standard-dir key should NOT have rpm --import (auto-imported)
        assert!(
            !output.contains("rpm --import /etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9"),
            "standard-dir key must NOT have rpm --import (auto-imported)"
        );
        // Standard-dir key should have directory COPY
        assert!(
            output.contains("COPY config/etc/pki/rpm-gpg/ /etc/pki/rpm-gpg/"),
            "standard-dir key must have directory COPY"
        );
        assert!(
            output.contains("rpm --import /opt/custom/keys/signing-key.asc"),
            "must have rpm --import for non-standard path key"
        );
    }

    #[test]
    fn test_containerfile_gpg_unsafe_path_fixme() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            gpg_keys: vec![
                inspectah_core::types::rpm::RepoFile {
                    path: "/etc/pki/rpm-gpg/GOOD-KEY".into(),
                    content: "key-data".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                inspectah_core::types::rpm::RepoFile {
                    path: "../../etc/shadow".into(),
                    content: "bad".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(output.contains("FIXME"), "unsafe path must produce FIXME");
        assert!(
            !output.contains("rpm --import ../../etc/shadow"),
            "traversal path must NOT reach rpm --import"
        );
        // GOOD-KEY is in the standard GPG dir — gets directory COPY, no rpm --import
        assert!(
            output.contains("COPY config/etc/pki/rpm-gpg/ /etc/pki/rpm-gpg/"),
            "safe standard-dir key must get directory COPY"
        );
        assert!(
            !output.contains("rpm --import /etc/pki/rpm-gpg/GOOD-KEY"),
            "standard-dir key must NOT have rpm --import (auto-imported)"
        );
    }

    #[test]
    fn test_containerfile_gpg_whitespace_path_fixme() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            gpg_keys: vec![inspectah_core::types::rpm::RepoFile {
                path: "/opt/custom keys/signing-key.asc".into(),
                content: "key-data".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("FIXME"),
            "whitespace path must produce FIXME"
        );
        assert!(
            !output.contains("rpm --import /opt/custom keys"),
            "whitespace path must NOT reach rpm --import"
        );
    }

    #[test]
    fn test_gpg_standard_dir_single_copy() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            gpg_keys: vec![
                inspectah_core::types::rpm::RepoFile {
                    path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9".into(),
                    content: "key1".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                inspectah_core::types::rpm::RepoFile {
                    path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-centosofficial".into(),
                    content: "key2".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        let copy_lines: Vec<_> = output
            .lines()
            .filter(|l| l.contains("COPY") && l.contains("rpm-gpg"))
            .collect();
        assert_eq!(
            copy_lines.len(),
            1,
            "standard dir keys should be single COPY, got: {:?}",
            copy_lines
        );
        assert!(
            !output.contains("rpm --import"),
            "standard dir keys should not have explicit imports"
        );
    }

    #[test]
    fn test_gpg_mixed_paths() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            gpg_keys: vec![
                inspectah_core::types::rpm::RepoFile {
                    path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9".into(),
                    content: "key1".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                inspectah_core::types::rpm::RepoFile {
                    path: "/opt/custom/keys/signing-key.asc".into(),
                    content: "key2".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        // Standard dir key gets directory COPY
        assert!(
            output.contains("COPY config/etc/pki/rpm-gpg/"),
            "standard dir keys should get directory COPY"
        );
        // Non-standard key gets per-key COPY + import
        assert!(
            output.contains("rpm --import /opt/custom/keys/signing-key.asc"),
            "non-standard key should get rpm --import"
        );
    }

    #[test]
    fn test_service_backslash_continuation_over_3() {
        use inspectah_core::types::units::{PresetDefault, UnitState, UnitStateChange};
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit("httpd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("sshd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("chronyd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("firewalld.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("systemctl enable -- \\"),
            "4+ services should use continuation, got:\n{}",
            output
        );
        assert!(
            output.contains("    httpd.service \\"),
            "services on indented lines with continuation"
        );
    }

    #[test]
    fn test_service_multi_line_even_under_4() {
        use inspectah_core::types::units::{PresetDefault, UnitState, UnitStateChange};
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit("httpd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("sshd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("systemctl enable -- \\\n    httpd.service \\\n    sshd.service"),
            "2 services must use multi-line continuation"
        );
    }

    #[test]
    fn test_containerfile_masked_services() {
        use inspectah_core::types::units::{PresetDefault, UnitState, UnitStateChange};
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit("cups.service".to_owned().try_into().unwrap(), None),
                    UnitState::Masked,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("httpd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("systemctl mask -- \\\n    cups.service"),
            "masked service must produce systemctl mask with continuation, got:\n{}",
            output
        );
        assert!(
            output.contains("systemctl enable -- \\\n    httpd.service"),
            "enabled service must still work alongside masked"
        );
    }

    #[test]
    fn test_service_disable_backslash_continuation_over_3() {
        use inspectah_core::types::units::{PresetDefault, UnitState, UnitStateChange};
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit("cups.service".to_owned().try_into().unwrap(), None),
                    UnitState::Disabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("avahi-daemon.service".to_owned().try_into().unwrap(), None),
                    UnitState::Disabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("bluetooth.service".to_owned().try_into().unwrap(), None),
                    UnitState::Disabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit("ModemManager.service".to_owned().try_into().unwrap(), None),
                    UnitState::Disabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("systemctl disable -- \\"),
            "4+ disabled services should use continuation"
        );
    }

    #[test]
    fn test_containerfile_gpg_root_path_staged() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            gpg_keys: vec![inspectah_core::types::rpm::RepoFile {
                path: "/good-key".into(),
                content: "key-data".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("COPY config/good-key /good-key"),
            "root-level key must have direct COPY"
        );
        assert!(
            output.contains("rpm --import /good-key"),
            "root-level key must have rpm --import after staging"
        );
    }

    // -- Phase 6: Dynamic FROM tests ------------------------------------------

    #[test]
    fn test_from_uses_target_image() {
        use inspectah_core::baseline::{ResolutionStrategy, TargetImageIdentity};
        let mut snap = InspectionSnapshot::new();
        snap.target_image = Some(TargetImageIdentity {
            image_ref: "registry.redhat.io/rhel9/rhel-bootc:9.6".into(),
            strategy: ResolutionStrategy::OsRelease,
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("FROM registry.redhat.io/rhel9/rhel-bootc:9.6"),
            "must use target_image.image_ref for FROM, got:\n{output}"
        );
    }

    #[test]
    fn test_from_omitted_when_no_target_image() {
        let snap = InspectionSnapshot::new();
        let result = base_image_from_snapshot(&snap);
        assert!(result.is_none(), "no target_image must return None");
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("# FROM line omitted"),
            "must contain omission comment"
        );
        assert!(
            !output.lines().any(|l| l.starts_with("FROM ")),
            "must not contain a FROM directive"
        );
    }

    #[test]
    fn test_from_no_target_image_returns_none() {
        let snap = InspectionSnapshot::new();
        let result = base_image_from_snapshot(&snap);
        assert!(result.is_none(), "no target_image must return None");
    }

    #[test]
    fn test_from_target_image_returns_ref() {
        use inspectah_core::baseline::{ResolutionStrategy, TargetImageIdentity};
        let mut snap = InspectionSnapshot::new();
        snap.target_image = Some(TargetImageIdentity {
            image_ref: "registry.redhat.io/rhel9/rhel-bootc:9.6".into(),
            strategy: ResolutionStrategy::OsRelease,
        });
        let result = base_image_from_snapshot(&snap);
        assert_eq!(
            result.unwrap(),
            "registry.redhat.io/rhel9/rhel-bootc:9.6",
            "target_image.image_ref must be returned"
        );
    }

    #[test]
    fn test_excluded_quadlet_generates_no_containerfile_output() {
        use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
        let mut snap = InspectionSnapshot::new();
        // Aggregate context: explicit include=false is honored (prevalence-based).
        // Single-host snapshots override include=false for quadlets.
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "test".into(),
            host_count: 3,
            hostnames: vec![],
            merged_at: String::new(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                name: "excluded.container".into(),
                content: "[Container]\nImage=quay.io/test:latest".into(),
                disposition: Disposition::excluded(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            !output.contains("COPY quadlet/"),
            "excluded quadlet must NOT produce COPY quadlet/ line"
        );
        assert!(
            !output.contains("Container Workloads"),
            "excluded quadlet must NOT produce Container Workloads section"
        );
    }

    #[test]
    fn test_included_quadlet_renders_containerfile_output() {
        use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
        let mut snap = InspectionSnapshot::new();
        // Quadlets with include=true (set by collectors) produce output.
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                name: "app.container".into(),
                content: "[Container]\nImage=quay.io/test:latest".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("COPY quadlet/"),
            "included quadlet must produce COPY quadlet/ line"
        );
        assert!(
            output.contains("Container Workloads"),
            "included quadlet must produce Container Workloads section"
        );
    }

    #[test]
    fn test_included_tuned_renders_containerfile_output() {
        use inspectah_core::types::kernelboot::KernelBootSection;
        let mut snap = InspectionSnapshot::new();
        // Tuned with include=true (set by collectors) produces output.
        snap.kernel_boot = Some(KernelBootSection {
            tuned_active: "virtual-guest".into(),
            tuned_disposition: Disposition::included(),
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("tuned"),
            "included tuned must produce tuned output"
        );
        assert!(
            output.contains("RUN echo \"manual\" > /etc/tuned/profile_mode"),
            "included tuned must set the profile mode"
        );
        // Whether tuned.service is enabled is its unit row's (§ 10.2).
        assert!(
            !output.contains("tuned.service"),
            "the kernel section writes no tuned.service line:\n{output}"
        );
    }

    #[test]
    fn test_excluded_flatpak_generates_no_containerfile_output() {
        use inspectah_core::types::containers::{ContainerSection, FlatpakApp};
        let mut snap = InspectionSnapshot::new();
        // Flatpaks with include=false produce no output.
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "test".into(),
            host_count: 3,
            hostnames: vec![],
            merged_at: String::new(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.containers = Some(ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.example.Excluded".into(),
                origin: "flathub".into(),
                branch: "stable".into(),
                disposition: Disposition::excluded(),
                aggregate: None,
                remote: "flathub".into(),
                remote_url: "https://flathub.org/repo/".into(),
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            !output.contains("flatpak"),
            "excluded flatpak must NOT produce any flatpak output"
        );
        assert!(
            !output.contains("Container Workloads"),
            "excluded flatpak must NOT produce Container Workloads section"
        );
    }

    #[test]
    fn test_containerfile_excludes_baseline_suppressed_packages() {
        use inspectah_core::snapshot::InspectionSnapshot;
        use inspectah_core::types::rpm::{PackageEntry, RpmSection};

        // Build an RpmSection with baseline_suppressed packages
        // and verify they don't appear in the rendered containerfile
        let snap = InspectionSnapshot {
            rpm: Some(RpmSection {
                packages_added: vec![
                    PackageEntry {
                        name: "httpd".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "kernel".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "baseos".into(),
                        ..Default::default()
                    },
                ],
                leaf_packages: Some(vec!["httpd.x86_64".into(), "kernel.x86_64".into()]),
                baseline_suppressed: Some(vec!["kernel.x86_64".into()]),
                ..Default::default()
            }),
            ..Default::default()
        };

        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("httpd"),
            "non-suppressed package should be in containerfile"
        );
        assert!(
            !output.contains("kernel"),
            "baseline-suppressed package must not be in containerfile"
        );
    }

    #[test]
    fn test_containerfile_excluded_service_generates_no_systemctl() {
        use inspectah_core::types::units::{PresetDefault, UnitState, UnitStateChange};
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit("httpd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
                {
                    let mut change = UnitStateChange::new(
                        test_carried_unit("excluded.service".to_owned().try_into().unwrap(), None),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap();
                    change.disposition = Disposition::excluded(); // excluded by triage
                    change
                },
            ],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("httpd.service"),
            "included service must produce systemctl line"
        );
        assert!(
            !output.contains("excluded.service"),
            "service with include=false must NOT appear in containerfile"
        );
    }

    /// End-to-end: containerfile service section uses implied_action via the
    /// unit plan: enabled/disabled/masked services produce
    /// the correct systemctl verbs.
    #[test]
    fn test_containerfile_services_use_implied_action() {
        use inspectah_core::types::units::{PresetDefault, UnitState, UnitStateChange};
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            baseline_package_names: Some(vec!["httpd".into(), "cups".into(), "avahi".into()]),
            packages_added: vec![],
            ..Default::default()
        });
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit(
                        "httpd.service".to_owned().try_into().unwrap(),
                        Some("httpd".into()),
                    ),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit(
                        "cups.service".to_owned().try_into().unwrap(),
                        Some("cups".into()),
                    ),
                    UnitState::Masked,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
                UnitStateChange::new(
                    test_carried_unit(
                        "avahi-daemon.service".to_owned().try_into().unwrap(),
                        Some("avahi".into()),
                    ),
                    UnitState::Disabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });

        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("systemctl enable -- \\\n    httpd.service"),
            "enabled service must produce systemctl enable with continuation"
        );
        assert!(
            output.contains("systemctl mask -- \\\n    cups.service"),
            "masked service must produce systemctl mask with continuation"
        );
        assert!(
            output.contains("systemctl disable -- \\\n    avahi-daemon.service"),
            "disabled service must produce systemctl disable with continuation"
        );
    }

    #[test]
    fn test_containerfile_tuned_excluded_no_output() {
        use inspectah_core::types::kernelboot::KernelBootSection;
        let mut snap = InspectionSnapshot::new();
        // Aggregate context: explicit tuned_include=false is honored.
        // Single-host snapshots override to included when tuned_active is set.
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "test".into(),
            host_count: 3,
            hostnames: vec![],
            merged_at: String::new(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.kernel_boot = Some(KernelBootSection {
            tuned_active: "virtual-guest".into(),
            tuned_disposition: Disposition::excluded(),
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            !output.contains("tuned"),
            "excluded tuned must produce no tuned output, got:\n{output}"
        );
    }

    /// § 3.5: the custom profile travels under `config/etc/tuned/` with
    /// the rest of the config tree, so the Containerfile's tuned block is
    /// the activation decision and nothing else.
    ///
    /// The earlier form of this test asserted the
    /// `COPY tuned/etc/tuned/ /etc/tuned/` line, which came from the
    /// `tuned/` promoted root: a second copy path for a file the config
    /// tree already carries.
    #[test]
    fn test_containerfile_tuned_activation_without_a_promoted_root() {
        use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
        use inspectah_core::types::kernelboot::KernelBootSection;
        let mut snap = InspectionSnapshot::new();
        snap.kernel_boot = Some(KernelBootSection {
            tuned_active: "my-profile".into(),
            tuned_disposition: Disposition::included(),
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/tuned/my-profile/tuned.conf".into(),
                category: ConfigCategory::Tuned,
                content: "[main]\nsummary=Custom".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            !output.contains("COPY tuned/"),
            "the tuned/ promoted root is gone, got:\n{output}"
        );
        assert!(
            output.contains("RUN echo \"my-profile\" > /etc/tuned/active_profile"),
            "must set active_profile"
        );
        assert!(
            !output.contains("systemctl"),
            "the kernel section leaves tuned.service to its unit row:\n{output}"
        );
    }

    /// § 3.5: activation and the profile file are two decisions on two
    /// entities, so they can disagree. Activating a profile whose file the
    /// operator excluded would bake a reference to a file the image does
    /// not carry, so the renderer names the contradiction instead.
    #[test]
    fn test_containerfile_tuned_activation_without_the_profile_file() {
        use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
        use inspectah_core::types::kernelboot::KernelBootSection;
        let mut snap = InspectionSnapshot::new();
        snap.kernel_boot = Some(KernelBootSection {
            tuned_active: "my-profile".into(),
            tuned_disposition: Disposition::included(),
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/tuned/my-profile/tuned.conf".into(),
                category: ConfigCategory::Tuned,
                content: "[main]\nsummary=Custom".into(),
                disposition: Disposition::excluded(),
                ..Default::default()
            }],
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains(
                "# FIXME: include /etc/tuned/my-profile/tuned.conf under Configuration Files \
                 or activate a stock profile; the active profile is custom and its file is \
                 excluded"
            ),
            "an excluded custom profile with activation included must render the FIXME, got:\n{output}"
        );
        assert!(
            !output.contains("active_profile"),
            "the activation lines must not render alongside the FIXME, got:\n{output}"
        );
        assert!(
            !output.contains("COPY tuned/"),
            "the tuned/ promoted root is gone, got:\n{output}"
        );

        // A row refine cannot include is not named as one to include.
        for (what, disposition, locked) in [
            (
                "advisory",
                Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(
                        inspectah_core::types::finding::AdvisoryType::Modernization,
                        "test",
                    )),
                },
                false,
            ),
            ("locked", Disposition::excluded(), true),
        ] {
            let mut snap = snap.clone();
            let entry = &mut snap.config.as_mut().expect("config").files[0];
            entry.disposition = if locked {
                Disposition::Locked {
                    reason: inspectah_core::defaults::reasons::LockReason::InspectahOwnRepo,
                }
            } else {
                disposition
            };
            let output = render_containerfile(&snap, None, None);
            assert!(
                output.contains(
                    "# FIXME: activate a stock profile; the active profile is custom and its \
                     file /etc/tuned/my-profile/tuned.conf is not carried, and refine cannot \
                     include its Configuration Files row"
                ),
                "{what}:\n{output}"
            );
            assert!(
                !output.contains("under Configuration Files"),
                "{what}:\n{output}"
            );
        }
    }

    /// The `RUN` lines just before `copy`: the guard every directory
    /// `COPY` gets, up to its `done`.
    fn guard_before<'a>(output: &'a str, copy: &str) -> Vec<&'a str> {
        let lines: Vec<&str> = output.lines().collect();
        let at = lines
            .iter()
            .position(|l| *l == copy)
            .unwrap_or_else(|| panic!("no {copy:?}:\n{output}"));
        assert!(at >= 3, "{output}");
        lines[at - 3..at].to_vec()
    }

    /// The drop-in `COPY` writes into `/etc/systemd/system` and each
    /// unit's `.d` directory there, so a guard before it refuses a link at
    /// any of them, as the config tree's copies do.
    #[test]
    fn drop_in_copy_is_guarded_first() {
        use inspectah_core::types::units::{SystemdDropIn, UnitSection};
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "httpd.service".into(),
                path: "etc/systemd/system/httpd.service.d/limits.conf".into(),
                content: "[Service]\nLimitNOFILE=65535".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        let guard = guard_before(
            &output,
            "COPY drop-ins/etc/systemd/system/ /etc/systemd/system/",
        );
        assert_eq!(
            guard[0],
            "RUN for p in /etc/systemd /etc/systemd/system \
             /etc/systemd/system/httpd.service.d; do \\",
            "{output}"
        );
        assert!(guard[1].contains(COPY_REPLACES_LINK), "{output}");
    }

    /// The quadlet `COPY` writes into `/etc/containers/systemd`, whatever
    /// directory the scan read each unit from, so it gets the same guard.
    #[test]
    fn quadlet_copy_is_guarded_first() {
        use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
        let mut snap = InspectionSnapshot::new();
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                name: "app.container".into(),
                path: "/usr/share/containers/systemd/app.container".into(),
                content: "[Container]\nImage=quay.io/test:latest".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        let guard = guard_before(&output, "COPY quadlet/ /etc/containers/systemd/");
        assert_eq!(
            guard[0], "RUN for p in /etc/containers /etc/containers/systemd; do \\",
            "{output}"
        );
        assert!(guard[1].contains(COPY_REPLACES_LINK), "{output}");
    }

    #[test]
    fn test_included_drop_in_generates_copy_line() {
        use inspectah_core::types::units::{SystemdDropIn, UnitSection};
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "httpd.service".into(),
                path: "etc/systemd/system/httpd.service.d/limits.conf".into(),
                content: "[Service]\nLimitNOFILE=65535".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("COPY drop-ins/etc/systemd/system/ /etc/systemd/system/"),
            "included drop-in must produce COPY drop-ins/ line, got:\n{output}"
        );
        assert!(
            output.contains("Service Drop-ins"),
            "included drop-in must produce Service Drop-ins section header"
        );
    }

    #[test]
    fn test_partial_leaf_authority_comment_appears() {
        let mut snap = snapshot_with_packages(&["httpd"]);
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "test".into(),
            host_count: 3,
            hostnames: vec!["a".into(), "b".into(), "c".into()],
            merged_at: "2026-06-09T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.rpm.as_mut().unwrap().leaf_authority_hosts = Some(2);
        snap.rpm.as_mut().unwrap().leaf_total_hosts = Some(3);

        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("# Leaf classification: 2/3 hosts (partial authority)"),
            "partial authority comment must appear when auth < total, got:\n{output}"
        );
    }

    #[test]
    fn test_full_leaf_authority_no_comment() {
        let mut snap = snapshot_with_packages(&["httpd"]);
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "test".into(),
            host_count: 2,
            hostnames: vec!["a".into(), "b".into()],
            merged_at: "2026-06-09T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.rpm.as_mut().unwrap().leaf_authority_hosts = Some(2);
        snap.rpm.as_mut().unwrap().leaf_total_hosts = Some(2);

        let output = render_containerfile(&snap, None, None);
        assert!(
            !output.contains("partial authority"),
            "full authority must not produce partial authority comment"
        );
    }

    #[test]
    fn test_excluded_drop_in_generates_no_copy_line() {
        use inspectah_core::types::units::{SystemdDropIn, UnitSection};
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "httpd.service".into(),
                path: "etc/systemd/system/httpd.service.d/limits.conf".into(),
                content: "[Service]\nLimitNOFILE=65535".into(),
                disposition: Disposition::excluded(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        assert!(
            !output.contains("COPY drop-ins/"),
            "excluded drop-in must NOT produce COPY drop-ins/ line"
        );
        assert!(
            !output.contains("Service Drop-ins"),
            "excluded drop-in must NOT produce Service Drop-ins section"
        );
    }

    #[test]
    fn test_aggregate_containerfile_leaf_only_packages() {
        // A hand-built aggregate whose packages_added holds only leaf
        // packages, with no transitive deps.
        let mut snap = InspectionSnapshot::new();
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "web-tier".into(),
            host_count: 3,
            hostnames: vec!["web-01".into(), "web-02".into(), "web-03".into()],
            merged_at: "2026-06-09T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.rpm = Some(RpmSection {
            // Only leaf package — merge already filtered out perl-libs
            packages_added: vec![PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            leaf_packages: Some(vec!["git.x86_64".into()]),
            auto_packages: Some(Vec::new()),
            ..Default::default()
        });

        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("git"),
            "leaf package 'git' must appear in containerfile install line"
        );
        assert!(
            !output.contains("perl-libs"),
            "transitive dep 'perl-libs' must NOT appear (pre-filtered by merge)"
        );
    }

    #[test]
    fn test_containerfile_repo_enabling_packages_split() {
        // The basis is `repo_enabling_from`, not the name: this fixture
        // used to pass on the `-release` suffix alone, and would pass that
        // way again if the suffix came back.
        let mut snap = snapshot_with_packages(&["bat", "epel-release", "htop"]);
        make_epel_repo_enabling(&mut snap, "epel-release");
        let output = render_containerfile(&snap, None, None);

        // epel-release must appear in its own install step before the other packages
        let repo_pos = output
            .find("Repo-enabling packages")
            .expect("must have a repo-enabling section");
        let pkg_pos = output
            .find("Packages (2)")
            .expect("must have a packages section with the remaining 2");
        assert!(
            repo_pos < pkg_pos,
            "repo-enabling section must come before regular packages section"
        );

        // The repo-enabling section should contain epel-release
        let repo_section = &output[repo_pos..pkg_pos];
        assert!(
            repo_section.contains("epel-release"),
            "repo-enabling section must contain epel-release"
        );

        // The regular packages section should NOT contain epel-release
        let pkg_section = &output[pkg_pos..];
        assert!(
            !pkg_section.contains("epel-release"),
            "regular packages section must not contain epel-release"
        );
        assert!(pkg_section.contains("bat"), "must contain bat");
        assert!(pkg_section.contains("htop"), "must contain htop");
    }

    #[test]
    fn test_containerfile_no_repo_packages_single_block() {
        // `vendor-release` is the whole point of this fixture: its name
        // ends in `-release` and nothing records a serving repo for it, so
        // a single block is correct *because* no package carries
        // `repo_enabling_from`. Before, the fixture simply had no
        // `-release` name in it and this assertion was true for a reason
        // that no longer exists.
        let snap = snapshot_with_packages(&["httpd", "vim-enhanced", "git", "vendor-release"]);
        let output = render_containerfile(&snap, None, None);

        // No repo-enabling section should exist
        assert!(
            !output.contains("Repo-enabling packages"),
            "a name ending in -release is not the basis; only repo_enabling_from is:\n{output}"
        );
        // Single packages section with all 4
        assert!(
            output.contains("Packages (4)"),
            "must have a single packages section with all 4 packages:\n{output}"
        );
        assert!(output.contains("httpd"), "must contain httpd");
        assert!(output.contains("vim-enhanced"), "must contain vim-enhanced");
        assert!(output.contains("git"), "must contain git");
        assert!(
            output.contains("vendor-release"),
            "must contain vendor-release"
        );
    }

    // --- Group install rendering tests ---

    use inspectah_core::types::group_render::{GroupRenderState, RenderContext};
    use inspectah_core::types::rpm::InstalledGroup;

    /// Build a snapshot with packages AND installed groups.
    fn snapshot_with_packages_and_groups(
        pkg_names: &[&str],
        groups: Vec<InstalledGroup>,
    ) -> InspectionSnapshot {
        let mut snap = snapshot_with_packages(pkg_names);
        if let Some(ref mut rpm) = snap.rpm {
            rpm.installed_groups = Some(groups);
        }
        snap
    }

    #[test]
    fn test_containerfile_renders_group_install_section() {
        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "make", "vim-enhanced"],
            vec![
                InstalledGroup {
                    name: "Development Tools".into(),
                    members: vec!["gcc".into(), "make".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
                InstalledGroup {
                    name: "Container Management".into(),
                    members: vec!["podman".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
            ],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Development Tools".into(), GroupRenderState::Renderable);
        ctx.group_states
            .insert("Container Management".into(), GroupRenderState::Renderable);

        let output = render_containerfile(&snap, None, Some(&ctx));

        // Group section present with correct count
        assert!(
            output.contains("Package Groups (2)"),
            "must have Package Groups (2) section header"
        );
        // dnf group install command
        assert!(
            output.contains("RUN dnf group install -y"),
            "must contain dnf group install command"
        );
        // Group names quoted and sorted alphabetically
        assert!(
            output.contains("\"Container Management\""),
            "must contain quoted group name Container Management"
        );
        assert!(
            output.contains("\"Development Tools\""),
            "must contain quoted group name Development Tools"
        );
        // Container Management sorts before Development Tools
        let cm_pos = output.find("\"Container Management\"").unwrap();
        let dt_pos = output.find("\"Development Tools\"").unwrap();
        assert!(
            cm_pos < dt_pos,
            "Container Management must sort before Development Tools"
        );

        // Group members suppressed from individual packages
        assert!(
            !output.contains("    gcc "),
            "gcc must be suppressed from individual packages (member of renderable group)"
        );
        assert!(
            !output.contains("    make "),
            "make must be suppressed from individual packages (member of renderable group)"
        );

        // Non-member packages still present
        assert!(
            output.contains("httpd"),
            "httpd must remain in individual packages"
        );
        assert!(
            output.contains("vim-enhanced"),
            "vim-enhanced must remain in individual packages"
        );

        // Group section comes before individual packages section
        let group_pos = output.find("Package Groups").unwrap();
        let pkg_pos = output.find("Packages (").unwrap();
        assert!(
            group_pos < pkg_pos,
            "group section must come before individual packages section"
        );
    }

    #[test]
    fn test_containerfile_no_group_section_without_render_ctx() {
        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "make"],
            vec![InstalledGroup {
                name: "Development Tools".into(),
                members: vec!["gcc".into(), "make".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        // render_ctx is None — all packages render individually
        let output = render_containerfile(&snap, None, None);

        assert!(
            !output.contains("Package Groups"),
            "must not have group section when render_ctx is None"
        );
        assert!(
            !output.contains("dnf group install"),
            "must not have dnf group install when render_ctx is None"
        );
        // All packages present individually
        assert!(output.contains("gcc"), "gcc must be in individual packages");
        assert!(
            output.contains("make"),
            "make must be in individual packages"
        );
        assert!(
            output.contains("httpd"),
            "httpd must be in individual packages"
        );
        assert!(
            output.contains("Packages (3)"),
            "must show all 3 packages individually"
        );
    }

    #[test]
    fn test_containerfile_excluded_groups_not_rendered() {
        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "make"],
            vec![InstalledGroup {
                name: "Development Tools".into(),
                members: vec!["gcc".into(), "make".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Development Tools".into(), GroupRenderState::Excluded);

        let output = render_containerfile(&snap, None, Some(&ctx));

        assert!(
            !output.contains("Package Groups"),
            "excluded group must not produce a group section"
        );
        assert!(
            !output.contains("dnf group install"),
            "excluded group must not produce dnf group install"
        );
        // Members render individually since group is excluded
        assert!(
            output.contains("gcc"),
            "gcc must be in individual packages when group is excluded"
        );
        assert!(
            output.contains("make"),
            "make must be in individual packages when group is excluded"
        );
    }

    #[test]
    fn test_containerfile_optional_installed_not_suppressed_by_renderable_group() {
        // optional_installed members MUST appear individually even when the
        // parent group is renderable — `dnf group install` does not install
        // optional members, so suppressing them loses them entirely.
        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "gdb"],
            vec![InstalledGroup {
                name: "Development Tools".into(),
                members: vec!["gcc".into()],
                optional_installed: vec!["gdb".into()],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Development Tools".into(), GroupRenderState::Renderable);

        let output = render_containerfile(&snap, None, Some(&ctx));

        assert!(
            output.contains("Package Groups (1)"),
            "must have Package Groups (1) section"
        );
        // Mandatory member suppressed — reproduced by dnf group install
        assert!(
            !output.contains("    gcc "),
            "gcc must be suppressed (mandatory member reproduced by group install)"
        );
        // Optional member NOT suppressed — must appear individually
        assert!(
            output.contains("gdb"),
            "gdb must appear individually (optional_installed, not installed by group install)"
        );
        assert!(
            output.contains("httpd"),
            "httpd must remain in individual packages"
        );
        // Provenance comment for optional members
        assert!(
            output.contains("# Optional members from \"Development Tools\""),
            "must have optional provenance comment"
        );
    }

    #[test]
    fn test_containerfile_mixed_renderable_and_degraded_groups() {
        use inspectah_core::types::group_render::DegradationReason;

        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "make", "podman", "skopeo"],
            vec![
                InstalledGroup {
                    name: "Development Tools".into(),
                    members: vec!["gcc".into(), "make".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
                InstalledGroup {
                    name: "Container Management".into(),
                    members: vec!["podman".into(), "skopeo".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
            ],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Development Tools".into(), GroupRenderState::Renderable);
        ctx.group_states.insert(
            "Container Management".into(),
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberExcluded,
            },
        );

        let output = render_containerfile(&snap, None, Some(&ctx));

        // Only the renderable group appears in group section
        assert!(
            output.contains("Package Groups (1)"),
            "must have Package Groups (1) — only Development Tools is renderable"
        );
        assert!(
            output.contains("\"Development Tools\""),
            "must contain Development Tools in group install"
        );
        // Container Management must not appear in the dnf group install block
        let group_install_block = output
            .find("dnf group install")
            .map(|pos| {
                &output[pos..output[pos..]
                    .find("dnf clean all")
                    .map_or(output.len(), |end| pos + end)]
            })
            .unwrap_or("");
        assert!(
            !group_install_block.contains("Container Management"),
            "Container Management is degraded, must not appear in dnf group install block"
        );
        // But it SHOULD appear in the degraded provenance comment
        assert!(
            output.contains("# \"Container Management\" degraded (member excluded): members rendered individually"),
            "degraded group must have provenance comment"
        );

        // Renderable group members suppressed
        assert!(
            !output.contains("    gcc "),
            "gcc suppressed (renderable group member)"
        );
        assert!(
            !output.contains("    make "),
            "make suppressed (renderable group member)"
        );

        // Degraded group members render individually
        assert!(
            output.contains("podman"),
            "podman must render individually (degraded group)"
        );
        assert!(
            output.contains("skopeo"),
            "skopeo must render individually (degraded group)"
        );
    }

    // --- Provenance comment annotation tests (Task 15) ---

    #[test]
    fn test_containerfile_ungrouped_no_comment() {
        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "make"],
            vec![InstalledGroup {
                name: "Dev Tools".into(),
                members: vec!["gcc".into(), "make".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Dev Tools".into(), GroupRenderState::Ungrouped);

        let output = render_containerfile(&snap, None, Some(&ctx));

        // Ungrouped groups emit NO provenance comment — members silently
        // join the individual packages section.
        assert!(
            !output.contains("Ungrouped"),
            "ungrouped group must not produce a provenance comment, got:\n{output}"
        );
        // No dnf group install for this group
        assert!(
            !output.contains("dnf group install"),
            "ungrouped group must not produce dnf group install"
        );
        // Members render individually
        assert!(output.contains("gcc"), "gcc must render individually");
        assert!(output.contains("make"), "make must render individually");
    }

    #[test]
    fn test_containerfile_degraded_comment() {
        use inspectah_core::types::group_render::DegradationReason;

        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "make"],
            vec![InstalledGroup {
                name: "Dev Tools".into(),
                members: vec!["gcc".into(), "make".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states.insert(
            "Dev Tools".into(),
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberExcluded,
            },
        );

        let output = render_containerfile(&snap, None, Some(&ctx));

        // Degraded comment must appear
        assert!(
            output.contains(
                "# \"Dev Tools\" degraded (member excluded): members rendered individually"
            ),
            "must contain degraded provenance comment, got:\n{output}"
        );
        // Members render individually
        assert!(output.contains("gcc"), "gcc must render individually");
        assert!(output.contains("make"), "make must render individually");
    }

    #[test]
    fn test_containerfile_optional_provenance_comment() {
        // Optional members get a provenance comment AND appear individually
        // in the packages section — they are never suppressed because
        // `dnf group install` does not install optional members.
        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "gdb", "valgrind"],
            vec![InstalledGroup {
                name: "Dev Tools".into(),
                members: vec!["gcc".into()],
                optional_installed: vec!["gdb".into(), "valgrind".into()],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Dev Tools".into(), GroupRenderState::Renderable);

        let output = render_containerfile(&snap, None, Some(&ctx));

        // Optional members comment must appear
        assert!(
            output.contains("# Optional members from \"Dev Tools\""),
            "must contain optional provenance comment, got:\n{output}"
        );
        // Optional members MUST appear in individual packages
        assert!(
            output.contains("gdb"),
            "gdb must appear individually (optional member not installed by group install)"
        );
        assert!(
            output.contains("valgrind"),
            "valgrind must appear individually (optional member not installed by group install)"
        );
    }

    #[test]
    fn test_containerfile_optional_provenance_from_excluded_group() {
        // Optional members are ALWAYS independent — even when the parent
        // group is excluded, optional members that are installed should
        // get a provenance comment.
        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "gdb"],
            vec![InstalledGroup {
                name: "Dev Tools".into(),
                members: vec!["gcc".into()],
                optional_installed: vec!["gdb".into()],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Dev Tools".into(), GroupRenderState::Excluded);

        let output = render_containerfile(&snap, None, Some(&ctx));

        // Optional provenance comment must still appear even for excluded groups
        assert!(
            output.contains("# Optional members from \"Dev Tools\""),
            "optional provenance comment must appear even for excluded groups, got:\n{output}"
        );
        // gdb renders individually (not suppressed — group is excluded)
        assert!(
            output.contains("gdb"),
            "gdb must render individually when parent group is excluded"
        );
    }

    #[test]
    fn test_containerfile_optional_installed_survive_excluded_parent() {
        // Optional members are independent of parent group state per spec.
        // Even when the parent group is excluded, optional members that are
        // installed must appear individually with provenance.
        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "gdb", "strace"],
            vec![InstalledGroup {
                name: "Debug Tools".into(),
                members: vec!["gcc".into()],
                optional_installed: vec!["gdb".into(), "strace".into()],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Debug Tools".into(), GroupRenderState::Excluded);

        let output = render_containerfile(&snap, None, Some(&ctx));

        // No group install section — group is excluded
        assert!(
            !output.contains("dnf group install"),
            "excluded group must not produce a dnf group install block"
        );
        // Optional members appear individually
        assert!(
            output.contains("gdb"),
            "gdb must appear individually (optional member, parent excluded)"
        );
        assert!(
            output.contains("strace"),
            "strace must appear individually (optional member, parent excluded)"
        );
        // Provenance comment present
        assert!(
            output.contains("# Optional members from \"Debug Tools\""),
            "must have optional provenance comment for excluded group"
        );
        // httpd also appears (non-group package)
        assert!(
            output.contains("httpd"),
            "httpd must remain in individual packages"
        );
    }

    #[test]
    fn test_containerfile_degraded_reason_member_overridden() {
        use inspectah_core::types::group_render::DegradationReason;

        let snap = snapshot_with_packages_and_groups(
            &["gcc", "make"],
            vec![InstalledGroup {
                name: "Dev Tools".into(),
                members: vec!["gcc".into(), "make".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states.insert(
            "Dev Tools".into(),
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberOverridden,
            },
        );

        let output = render_containerfile(&snap, None, Some(&ctx));
        assert!(
            output.contains(
                "# \"Dev Tools\" degraded (member overridden): members rendered individually"
            ),
            "must show member_overridden reason, got:\n{output}"
        );
    }

    #[test]
    fn test_containerfile_degraded_reason_multilib() {
        use inspectah_core::types::group_render::DegradationReason;

        let snap = snapshot_with_packages_and_groups(
            &["gcc"],
            vec![InstalledGroup {
                name: "Dev Tools".into(),
                members: vec!["gcc".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states.insert(
            "Dev Tools".into(),
            GroupRenderState::Degraded {
                reason: DegradationReason::MultilibConflict,
            },
        );

        let output = render_containerfile(&snap, None, Some(&ctx));
        assert!(
            output.contains(
                "# \"Dev Tools\" degraded (multilib conflict): members rendered individually"
            ),
            "must show multilib_conflict reason, got:\n{output}"
        );
    }

    // ── Task 16: Excluded group with excluded members emits nothing ──

    #[test]
    fn test_containerfile_excluded_group_emits_nothing() {
        // Snapshot where group members have include: false (truly excluded)
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "gcc".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::excluded(), // member excluded
                    ..Default::default()
                },
                PackageEntry {
                    name: "make".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::excluded(), // member excluded
                    ..Default::default()
                },
            ],
            installed_groups: Some(vec![InstalledGroup {
                name: "Development Tools".into(),
                members: vec!["gcc".into(), "make".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }]),
            ..Default::default()
        });

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Development Tools".into(), GroupRenderState::Excluded);

        let output = render_containerfile(&snap, None, Some(&ctx));

        // No group section at all
        assert!(
            !output.contains("Package Groups"),
            "excluded group must not produce a group section"
        );
        assert!(
            !output.contains("dnf group install"),
            "excluded group must not produce dnf group install"
        );
        // Group name must not appear anywhere in group install context
        assert!(
            !output.contains("\"Development Tools\""),
            "excluded group name must not appear in dnf group install output"
        );
        // Members with include:false must not appear in individual packages
        assert!(
            !output.contains("    gcc"),
            "gcc (include:false) must not appear in individual packages"
        );
        assert!(
            !output.contains("    make"),
            "make (include:false) must not appear in individual packages"
        );
        // Non-member package still renders
        assert!(
            output.contains("httpd"),
            "httpd (non-member, include:true) must still render"
        );
    }

    // ── Task 16b: Overlap-precedence proof matrix ──

    #[test]
    fn test_containerfile_no_duplicate_across_group_and_individual_sections() {
        // A package covered by a renderable group must NOT appear in the
        // individual packages section — even when it would otherwise qualify.
        let snap = snapshot_with_packages_and_groups(
            &["httpd", "gcc", "make"],
            vec![InstalledGroup {
                name: "Development Tools".into(),
                members: vec!["gcc".into(), "make".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }],
        );

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Development Tools".into(), GroupRenderState::Renderable);

        let output = render_containerfile(&snap, None, Some(&ctx));

        // Group section must exist
        assert!(
            output.contains("Package Groups (1)"),
            "must have Package Groups section"
        );
        assert!(
            output.contains("\"Development Tools\""),
            "must contain group name in dnf group install"
        );
        // Members suppressed from individual packages section
        assert!(
            !output.contains("    gcc "),
            "gcc must not appear in individual packages (covered by renderable group)"
        );
        assert!(
            !output.contains("    make "),
            "make must not appear in individual packages (covered by renderable group)"
        );
        // Non-member still present individually
        assert!(
            output.contains("httpd"),
            "httpd must remain in individual packages (not a group member)"
        );

        // Count: gcc/make must appear exactly once each in the entire output
        // (only inside the group install command, not in the individual section)
        let gcc_count = output.matches("gcc").count();
        assert!(
            gcc_count <= 1,
            "gcc must appear at most once (in group install suppression set), found {gcc_count} occurrences"
        );
    }

    #[test]
    fn test_containerfile_precedence_renderable_suppresses_individual() {
        use inspectah_core::types::group_render::DegradationReason;

        // Package "gcc" belongs to two groups:
        //   - "Development Tools" (Renderable)
        //   - "Build Essentials" (Degraded)
        // The renderable group should suppress gcc from individual packages,
        // even though the degraded group would normally spill its members.
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "gcc".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "make".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "cmake".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            installed_groups: Some(vec![
                InstalledGroup {
                    name: "Development Tools".into(),
                    members: vec!["gcc".into(), "make".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
                InstalledGroup {
                    name: "Build Essentials".into(),
                    members: vec!["gcc".into(), "cmake".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
            ]),
            ..Default::default()
        });

        let mut ctx = RenderContext::default();
        ctx.group_states
            .insert("Development Tools".into(), GroupRenderState::Renderable);
        ctx.group_states.insert(
            "Build Essentials".into(),
            GroupRenderState::Degraded {
                reason: DegradationReason::MemberExcluded,
            },
        );

        let output = render_containerfile(&snap, None, Some(&ctx));

        // Only Development Tools in group install section
        assert!(
            output.contains("Package Groups (1)"),
            "must have exactly 1 renderable group"
        );
        assert!(
            output.contains("\"Development Tools\""),
            "Development Tools must be in group install"
        );
        // Scope the check to the dnf group install block — the provenance
        // comment legitimately contains "Build Essentials" in quotes.
        let group_install_block = output
            .find("dnf group install")
            .map(|pos| {
                &output[pos..output[pos..]
                    .find("dnf clean all")
                    .map_or(output.len(), |end| pos + end)]
            })
            .unwrap_or("");
        assert!(
            !group_install_block.contains("Build Essentials"),
            "Build Essentials (degraded) must not be in dnf group install block"
        );

        // gcc is a member of the renderable group — must be suppressed
        // from individual packages even though it's also in the degraded group
        assert!(
            !output.contains("    gcc "),
            "gcc must be suppressed: renderable group membership takes precedence"
        );

        // make is only in the renderable group — also suppressed
        assert!(
            !output.contains("    make "),
            "make must be suppressed (renderable group member)"
        );

        // cmake is only in the degraded group — it renders individually
        // (degraded groups spill their members to individual packages)
        assert!(
            output.contains("cmake"),
            "cmake must render individually (only in degraded group, not suppressed)"
        );

        // httpd is not in any group — renders individually
        assert!(
            output.contains("httpd"),
            "httpd must render individually (not a group member)"
        );

        // Degraded provenance comment must appear
        assert!(
            output.contains("# \"Build Essentials\" degraded"),
            "degraded provenance comment must appear for Build Essentials"
        );
    }

    // --- Compose comment block tests ---

    #[test]
    fn compose_comment_block_emitted() {
        use inspectah_core::types::containers::{ComposeFile, ComposeService, ContainerSection};

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            containers: Some(ContainerSection {
                compose_files: vec![
                    ComposeFile {
                        path: "opt/myapp/docker-compose.yml".to_string(),
                        images: vec![
                            ComposeService {
                                service: "web".to_string(),
                                image: "nginx:latest".to_string(),
                            },
                            ComposeService {
                                service: "db".to_string(),
                                image: "postgres:16".to_string(),
                            },
                        ],
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    ComposeFile {
                        path: "srv/monitoring/compose.yml".to_string(),
                        images: vec![ComposeService {
                            service: "prometheus".to_string(),
                            image: "prom/prometheus".to_string(),
                        }],
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        };

        let output = render_containerfile(&snap, None, None);
        assert!(output.contains("Compose stacks detected"));
        assert!(output.contains("quadlet(5)"));
        assert!(output.contains("podman-systemd.unit.5.html"));
        assert!(output.contains("porting-containers-to-systemd-using-podman"));
        assert!(output.contains("opt/myapp/docker-compose.yml (2 services)"));
        assert!(output.contains("srv/monitoring/compose.yml (1 service)"));
        // No COPY or RUN for compose
        assert!(!output.contains("COPY compose/"));
        assert!(!output.contains("RUN compose"));
    }

    #[test]
    fn compose_comment_block_absent_when_no_compose() {
        use inspectah_core::types::containers::ContainerSection;

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            containers: Some(ContainerSection::default()),
            ..Default::default()
        };

        let output = render_containerfile(&snap, None, None);
        assert!(!output.contains("Compose stacks detected"));
    }

    #[test]
    fn compose_comment_excludes_non_included() {
        use inspectah_core::types::containers::{ComposeFile, ContainerSection};

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            containers: Some(ContainerSection {
                compose_files: vec![ComposeFile {
                    path: "opt/excluded/docker-compose.yml".to_string(),
                    disposition: Disposition::excluded(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let output = render_containerfile(&snap, None, None);
        assert!(!output.contains("Compose stacks detected"));
    }

    // --- tmpfiles.d /var directory provisioning tests ---

    use inspectah_core::accounts::account_ref;
    use inspectah_core::types::ownership::{Mode, Ownership};
    use inspectah_core::types::storage::{StorageSection, VarDirBacking, VarDirectory};

    /// The ownership the collector records for these `stat` fields; a
    /// mode `stat` could not have printed is `Unknown`.
    fn stat_ownership(
        mode: &str,
        uid: u32,
        gid: u32,
        owner: Option<&str>,
        group: Option<&str>,
    ) -> Ownership {
        match Mode::try_from(mode.to_string()) {
            Ok(mode) => Ownership::Recorded {
                owner: account_ref(uid, owner.map(String::from)),
                group: account_ref(gid, group.map(String::from)),
                mode,
            },
            Err(err) => Ownership::Unknown {
                reason: err.to_string(),
            },
        }
    }

    fn var_dir(path: &str, backing: VarDirBacking) -> VarDirectory {
        VarDirectory {
            path: path.into(),
            ownership: Ownership::Unknown {
                reason: "not read".into(),
            },
            backing: Some(backing),
        }
    }

    fn var_dir_with_mode(
        path: &str,
        mode: &str,
        uid: u32,
        gid: u32,
        owner: Option<&str>,
        group: Option<&str>,
    ) -> VarDirectory {
        VarDirectory {
            path: path.into(),
            ownership: stat_ownership(mode, uid, gid, owner, group),
            backing: Some(VarDirBacking::Unbacked),
        }
    }

    #[test]
    fn tmpfiles_conf_none_when_no_storage() {
        let snap = InspectionSnapshot::new();
        assert!(render_tmpfiles_conf(&snap, &Default::default()).is_none());
    }

    /// A backed directory produces no conf only when the export can
    /// prove it carries the creator. The same directory with nothing to
    /// prove it by is unresolved, not carried: an earlier version of
    /// this test asserted the absence outright, which is the defect
    /// `effective_var_backing` exists to fix.
    #[test]
    fn tmpfiles_conf_none_when_the_owning_package_is_in_the_base() {
        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![var_dir(
                "/var/log",
                VarDirBacking::RpmOwned {
                    package: "filesystem".into(),
                },
            )],
            ..Default::default()
        });

        // No rpm section: the owner can be neither placed nor ruled out.
        let content =
            render_tmpfiles_conf(&snap, &Default::default()).expect("unresolved produces a FIXME");
        assert!(content.contains("# FIXME: confirm the base image creates /var/log;"));
        assert!(content.contains("#d /var/log :0700 :root :root -"));
        assert!(!content.lines().any(|l| l.starts_with("d /var/log")));

        // A baseline naming the owner proves the base creates it.
        snap.rpm = Some(RpmSection {
            baseline_package_names: Some(vec!["filesystem".into()]),
            ..Default::default()
        });
        assert!(render_tmpfiles_conf(&snap, &Default::default()).is_none());
    }

    /// A directory whose ownership the scan could not read gets a
    /// create-only line: an existing directory keeps its owner and mode.
    #[test]
    fn tmpfiles_conf_create_only_when_no_mode_data() {
        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![var_dir("/var/lib/myapp", VarDirBacking::Unbacked)],
            ..Default::default()
        });
        let content = render_tmpfiles_conf(&snap, &Default::default()).expect("a create-only line");
        assert_eq!(content, "d /var/lib/myapp :0700 :root :root -\n");
    }

    #[test]
    fn tmpfiles_conf_root_ownership() {
        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![var_dir_with_mode(
                "/var/lib/myapp",
                "0755",
                0,
                0,
                Some("root"),
                Some("root"),
            )],
            ..Default::default()
        });
        let content =
            render_tmpfiles_conf(&snap, &Default::default()).expect("should produce content");
        assert_eq!(content, "d /var/lib/myapp 0755 root root -\n");
    }

    #[test]
    fn tmpfiles_conf_materialized_user() {
        use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};

        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![var_dir_with_mode(
                "/var/lib/myapp",
                "0750",
                1001,
                1001,
                Some("myapp"),
                Some("myapp"),
            )],
            ..Default::default()
        });
        snap.users_groups = Some(UserGroupSection {
            local_user_delivery: LocalUserDelivery::Image,
            users: vec![serde_json::json!({
                "name": "myapp",
                "uid": 1001,
                "gid": 1001,
                "include": true,
                "primary_group": "myapp",
                "group_gids": {"myapp": 1001}
            })],
            ..Default::default()
        });

        let content =
            render_tmpfiles_conf(&snap, &Default::default()).expect("should produce content");
        assert_eq!(content, "d /var/lib/myapp 0750 myapp myapp -\n");
        // No comment for materialized users — the name is guaranteed
        assert!(!content.contains('#'));
    }

    /// An account the ownership section does not record falls back to
    /// `root`, with the group bits cleared, and the line carries no
    /// comment: the fallback is a notice row.
    #[test]
    fn tmpfiles_conf_unrecorded_account_falls_back() {
        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![var_dir_with_mode(
                "/var/lib/someapp",
                "0750",
                500,
                500,
                Some("someapp"),
                Some("someapp"),
            )],
            ..Default::default()
        });
        let content =
            render_tmpfiles_conf(&snap, &Default::default()).expect("should produce content");
        assert_eq!(content, "d /var/lib/someapp 0700 root root -\n");
    }

    /// A name the export will not write falls back like an unrecorded
    /// one; nothing numeric reaches the line.
    #[test]
    fn tmpfiles_conf_refused_name_falls_back() {
        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![VarDirectory {
                path: "/var/lib/thing".into(),
                ownership: stat_ownership("0755", 999, 999, Some("bad name"), Some("bad name")),
                backing: Some(VarDirBacking::Unbacked),
            }],
            ..Default::default()
        });

        let content =
            render_tmpfiles_conf(&snap, &Default::default()).expect("should produce content");
        assert_eq!(content, "d /var/lib/thing 0705 root root -\n");
    }

    #[test]
    fn tmpfiles_conf_non_default_modes() {
        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![
                var_dir_with_mode("/var/lib/sticky", "1777", 0, 0, Some("root"), Some("root")),
                var_dir_with_mode("/var/lib/sgid", "2770", 0, 0, Some("root"), Some("root")),
                var_dir_with_mode("/var/lib/tight", "0700", 0, 0, Some("root"), Some("root")),
            ],
            ..Default::default()
        });

        let content =
            render_tmpfiles_conf(&snap, &Default::default()).expect("should produce content");
        assert!(content.contains("d /var/lib/sticky 1777 root root -"));
        assert!(content.contains("d /var/lib/sgid 2770 root root -"));
        assert!(content.contains("d /var/lib/tight 0700 root root -"));
    }

    #[test]
    fn tmpfiles_mixed_output_three_dirs() {
        // 3 unbacked dirs:
        //   1. full metadata (mode + owner) -> tmpfiles entry
        //   2. mode but no owner name -> tmpfiles entry, owner fallback
        //   3. no mode at all -> create-only tmpfiles entry
        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![
                // Dir 1: full metadata, root-owned
                var_dir_with_mode("/var/lib/full", "0755", 0, 0, Some("root"), Some("root")),
                // Dir 2: mode present, no owner name -> fallback
                VarDirectory {
                    path: "/var/lib/numeric".into(),
                    ownership: stat_ownership("0700", 500, 500, None, None),
                    backing: Some(VarDirBacking::Unbacked),
                },
                // Dir 3: no mode -> create-only
                var_dir("/var/lib/nomode", VarDirBacking::Unbacked),
            ],
            ..Default::default()
        });

        let content =
            render_tmpfiles_conf(&snap, &Default::default()).expect("should produce content");
        assert_eq!(
            content,
            "d /var/lib/full 0755 root root -\n\
             d /var/lib/nomode :0700 :root :root -\n\
             d /var/lib/numeric 0700 root root -\n"
        );

        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains(
                "COPY config/usr/lib/tmpfiles.d/migrated-var.conf /usr/lib/tmpfiles.d/migrated-var.conf"
            ),
            "must have COPY for tmpfiles.d: {output}"
        );
        assert!(!output.contains("RUN mkdir"), "no RUN mkdir: {output}");
    }

    #[test]
    fn var_dir_all_have_mode_no_mkdir() {
        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![var_dir_with_mode(
                "/var/lib/app",
                "0755",
                0,
                0,
                Some("root"),
                Some("root"),
            )],
            ..Default::default()
        });

        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("COPY config/usr/lib/tmpfiles.d/migrated-var.conf"),
            "must emit COPY"
        );
        assert!(
            !output.contains("RUN mkdir"),
            "no mkdir when all dirs have mode"
        );
    }

    #[test]
    fn var_dir_none_have_mode_create_only_lines() {
        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![
                var_dir("/var/lib/a", VarDirBacking::Unbacked),
                var_dir("/var/lib/b", VarDirBacking::Unbacked),
            ],
            ..Default::default()
        });

        let output = render_containerfile(&snap, None, None);
        assert!(
            output.contains("COPY config/usr/lib/tmpfiles.d/migrated-var.conf"),
            "must emit COPY: {output}"
        );
        assert!(!output.contains("RUN mkdir"), "no RUN mkdir: {output}");
        assert_eq!(
            render_tmpfiles_conf(&snap, &Default::default()).expect("create-only lines"),
            "d /var/lib/a :0700 :root :root -\nd /var/lib/b :0700 :root :root -\n"
        );
    }

    /// A `/var` path the export has to provision reaches a tmpfiles.d
    /// `d` line, whether or not the scan read its mode, where a newline
    /// would add a directive of its own. No `RUN` names one, and no line
    /// carries a path the allowlist refuses.
    #[test]
    fn var_dir_refused_path_reaches_neither_emission() {
        const SHELL_PATH: &str = "/var/lib/app;id";
        const CONF_PATH: &str = "/var/lib/two\nd /etc/shadow 0777 root root -";

        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![
                var_dir(SHELL_PATH, VarDirBacking::Unbacked),
                var_dir_with_mode(CONF_PATH, "0755", 0, 0, Some("root"), Some("root")),
            ],
            ..Default::default()
        });

        let output = render_containerfile(&snap, None, None);
        assert!(
            !output
                .lines()
                .any(|l| l.starts_with("RUN ") && l.contains("app;id")),
            "a path with a command separator must not reach a RUN: {output}"
        );
        let conf = render_tmpfiles_conf(&snap, &Default::default())
            .expect("the refusal lines are content");
        assert!(
            conf.contains("# FIXME: create /var/lib/app;id by hand"),
            "the refusal must name the directory it skipped: {conf}"
        );
        assert!(
            !conf.lines().any(|l| l.starts_with("d /etc/shadow")),
            "a newline in a path must not add a directive: {conf}"
        );
        assert!(
            conf.contains("# FIXME: create /var/lib/two"),
            "the refusal must name the directory it skipped: {conf}"
        );
    }

    /// The active (non-comment, non-blank) lines of an artifact are the
    /// instructions it executes. Asserting on that set, rather than on
    /// the absence of one bad string, is the only assertion that holds
    /// when the injection arrives through a field nobody thought of.
    fn active_lines(output: &str) -> Vec<&str> {
        output
            .lines()
            .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
            .collect()
    }

    /// Timer names reach the Containerfile in inventory comments, FIXMEs
    /// and `systemctl enable`. A newline in one closes its comment, and a
    /// name the config-tree writer refuses names a unit that was never
    /// staged. Neither may add an active line; the ordinary timers beside
    /// them are still enabled.
    #[test]
    fn refused_timer_names_add_no_active_instruction() {
        use inspectah_core::types::scheduled::{
            AtJob, GeneratedTimerUnit, ScheduledTaskSection, SystemdTimer,
        };
        // A local timer is a description: its name reaches only a comment.
        let local = |name: &str| SystemdTimer {
            name: name.into(),
            source: "local".into(),
            ..Default::default()
        };
        let generated = |name: &str, cron_expr: &str| GeneratedTimerUnit {
            name: name.into(),
            cron_expr: cron_expr.into(),
            timer_content: "[Timer]".into(),
            service_content: "[Service]".into(),
            disposition: Disposition::included(),
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            systemd_timers: vec![
                local("ok\nRUN touch /pwned-local\n#"),
                local("cr\rRUN touch /pwned-cr"),
                local("/etc/abs"),
                local("good"),
            ],
            generated_timer_units: vec![
                generated(
                    "../../victim/planted\nRUN touch /pwned-cron\n#",
                    "0 2 * * *",
                ),
                generated("../../../../../victim/planted", "0 2 * * *"),
                generated("../../victim/boot", "@reboot"),
                generated("backup", "0 3 * * *"),
            ],
            at_jobs: vec![AtJob {
                command: "echo hi\nRUN touch /pwned-at".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let output = render_containerfile(&snap, None, None);
        let active = active_lines(&output);
        for bad in ["pwned", "victim", "/etc/abs"] {
            assert!(
                !active.iter().any(|l| l.contains(bad)),
                "{bad} reached an active line: {active:#?}"
            );
        }
        assert!(
            !output
                .lines()
                .any(|l| l.starts_with('\r') || l.contains("\rRUN")),
            "a carriage return reached the output: {output}"
        );
        assert!(
            active
                .windows(2)
                .any(|w| w == ["RUN systemctl enable -- \\", "    backup.timer"]),
            "the generated timer is not enabled: {active:#?}"
        );
        assert!(
            !active.iter().any(|l| l.contains("good.timer")),
            "a local timer's enable is its unit row's: {active:#?}"
        );
        for refused in ["../../../../../victim/planted", "../../victim/boot"] {
            assert!(
                output.contains(&format!("# FIXME: timer {refused} not staged")),
                "no FIXME for {refused}: {output}"
            );
        }
    }

    /// `d {path} {mode} {owner} {group} -` has four host-sourced fields
    /// and a newline in any of them ends the record and starts a
    /// directive of its own. Each directory below poisons a different
    /// one: the mode, the owner, the group, the creator a `Provision`
    /// names, and the creator an `Unresolved` names. The assertion is
    /// the whole active-line set of each artifact, because that is the
    /// only form that covers the field nobody listed.
    ///
    /// The owner and the group need separate directories, so that each
    /// fallback is reached on its own. `/var/lib/bad-group` keeps a
    /// guaranteed owner so that the group is the only field in doubt.
    #[test]
    fn var_dir_hostile_fields_add_no_directive() {
        // The age field the format string appends lands on the injected
        // line, so this payload leaves no dangling token behind it.
        const PAYLOAD: &str = "\nd /etc/shadow 0777 root root";

        let unbacked =
            |path: &str, mode: String, uid: u32, owner: &str, group: &str| VarDirectory {
                path: path.into(),
                ownership: stat_ownership(&mode, uid, uid, Some(owner), Some(group)),
                backing: Some(VarDirBacking::Unbacked),
            };

        use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};

        let mut snap = InspectionSnapshot::new();
        // `appone` is in the users block, so it is written by name.
        snap.users_groups = Some(UserGroupSection {
            local_user_delivery: LocalUserDelivery::Image,
            users: vec![serde_json::json!({
                "name": "appone",
                "uid": 1001,
                "gid": 1001,
                "include": true,
                "primary_group": "appone",
                "group_gids": {"appone": 1001}
            })],
            ..Default::default()
        });
        snap.storage = Some(StorageSection {
            var_directories: vec![
                unbacked(
                    "/var/lib/bad-mode",
                    format!("0755{PAYLOAD}"),
                    0,
                    "root",
                    "root",
                ),
                unbacked(
                    "/var/lib/bad-owner",
                    "0750".into(),
                    1001,
                    &format!("appone -{PAYLOAD}"),
                    "appone",
                ),
                unbacked(
                    "/var/lib/bad-group",
                    "0751".into(),
                    1001,
                    "appone",
                    &format!("appone -{PAYLOAD}"),
                ),
                VarDirectory {
                    path: "/var/lib/bad-creator".into(),
                    ownership: stat_ownership("0700", 0, 0, Some("root"), Some("root")),
                    backing: Some(VarDirBacking::Tmpfiles {
                        conf: format!("/etc/tmpfiles.d/appone.conf{PAYLOAD}"),
                        line: "d /var/lib/bad-creator 0700 root root -".into(),
                    }),
                },
                VarDirectory {
                    path: "/var/lib/bad-unit".into(),
                    ownership: stat_ownership("0755", 0, 0, Some("root"), Some("root")),
                    backing: Some(VarDirBacking::StateDirectory {
                        declared_by: vec![format!(
                            "/usr/lib/systemd/system/appone.service{PAYLOAD}"
                        )],
                    }),
                },
            ],
            ..Default::default()
        });

        let conf = render_tmpfiles_conf(&snap, &Default::default())
            .expect("every directory produces a line");
        assert_eq!(
            active_lines(&conf),
            vec![
                "d /var/lib/bad-creator 0700 root root -",
                // A refused group falls back to `root` alone, with its
                // bits cleared.
                "d /var/lib/bad-group 0701 appone root -",
                // A refused mode is no mode: the scan could not read the
                // directory, so its line is create-only.
                "d /var/lib/bad-mode :0700 :root :root -",
                // A refused owner falls back to `root` alone.
                "d /var/lib/bad-owner 0750 root appone -",
                // The payload puts a `/` in the declaring path, so the
                // parent is no longer a system unit directory and the
                // declarer is not a unit the manager would load. The
                // export provisions the directory itself, and every
                // field of the line it writes comes from the directory
                // record rather than from the creator.
                "d /var/lib/bad-unit 0755 root root -",
            ],
            "the conf executes exactly the five directives it intends: {conf}"
        );

        let output = render_containerfile(&snap, None, None);
        let active = active_lines(&output);
        assert!(
            !active.iter().any(|l| l.starts_with("d ")),
            "a tmpfiles directive is never an active Containerfile line: {output}"
        );
        assert!(
            !active.iter().any(|l| l.contains("shadow")),
            "no payload reaches an active line: {output}"
        );
    }

    /// A unit-backed directory is excluded from active provisioning in
    /// both artifacts, but only when the export carries the unit. With
    /// no evidence either way it renders a commented line and a FIXME —
    /// never an active one. An earlier version of this test asserted the
    /// unconditional exclusion, which is the defect
    /// `effective_var_backing` exists to fix.
    #[test]
    fn var_dir_unit_backed_dirs_are_never_actively_provisioned() {
        use inspectah_core::types::config::{
            ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
        };

        let mut snap = InspectionSnapshot::new();
        snap.storage = Some(StorageSection {
            var_directories: vec![
                var_dir(
                    "/var/log",
                    VarDirBacking::LogsDirectory {
                        declared_by: vec![
                            "/etc/systemd/system/rsyslog.service".into(),
                            "/usr/lib/systemd/system/rsyslog.service".into(),
                        ],
                    },
                ),
                var_dir(
                    "/var/cache",
                    VarDirBacking::CacheDirectory {
                        declared_by: vec![
                            "/etc/systemd/system/dnf-makecache.service".into(),
                            "/usr/lib/systemd/system/dnf-makecache.service".into(),
                        ],
                    },
                ),
                var_dir_with_mode("/var/lib/app", "0755", 0, 0, Some("root"), Some("root")),
            ],
            ..Default::default()
        });

        // Neither unit is a config entry or RPM-owned: unresolved.
        let content =
            render_tmpfiles_conf(&snap, &Default::default()).expect("should produce content");
        for path in ["/var/log", "/var/cache"] {
            assert!(content.contains(&format!("#d {path} :0700 :root :root -")));
            assert!(
                !content
                    .lines()
                    .any(|l| l.starts_with(&format!("d {path} ")))
            );
        }
        let output = render_containerfile(&snap, None, None);
        assert!(!output.contains("RUN mkdir -p /var/log"));
        assert!(!output.contains("RUN mkdir -p /var/cache"));

        // Both units carried as included config entries: neither
        // artifact mentions the directories at all.
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: ["rsyslog.service", "dnf-makecache.service"]
                .iter()
                .map(|unit| ConfigFileEntry {
                    path: format!("/etc/systemd/system/{unit}"),
                    kind: ConfigFileKind::Unowned,
                    category: ConfigCategory::Other,
                    content: "[Unit]\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                })
                .collect(),
        });
        let content =
            render_tmpfiles_conf(&snap, &Default::default()).expect("should produce content");
        assert!(!content.contains("/var/log"), "carried dir excluded");
        assert!(!content.contains("/var/cache"), "carried dir excluded");
    }

    // --- Not carried block -------------------------------------------------

    /// A host with one leaf and five auto packages nothing it needs:
    /// `cronie` owns two enabled units, `firewalld` one, and both arches of
    /// `glibc` are unneeded, so each prints as `name.arch`. Dispositions are
    /// as collected; the not-carried list stays empty until they are set.
    fn not_carried_host() -> InspectionSnapshot {
        use inspectah_core::types::units::{UnitInventoryEntry, UnitSection, UnitState};
        let auto = |name: &str, arch: &str| PackageEntry {
            name: name.into(),
            arch: arch.into(),
            state: PackageState::Added,
            source_repo: "baseos".into(),
            disposition: Disposition::included(),
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                auto("httpd", "x86_64"),
                auto("apr", "x86_64"),
                auto("dracut-config-rescue", "x86_64"),
                auto("firewalld", "noarch"),
                auto("cronie", "x86_64"),
                auto("glibc", "x86_64"),
                auto("glibc", "i686"),
            ],
            leaf_packages: Some(vec!["httpd.x86_64".into()]),
            auto_packages: Some(
                [
                    "apr.x86_64",
                    "dracut-config-rescue.x86_64",
                    "firewalld.noarch",
                    "cronie.x86_64",
                    "glibc.x86_64",
                    "glibc.i686",
                ]
                .iter()
                .map(|id| (*id).to_string())
                .collect(),
            ),
            leaf_dep_tree: serde_json::json!({ "httpd.x86_64": ["apr.x86_64"] }),
            file_ownership: vec![
                owns("firewalld", &["/usr/lib/systemd/system/firewalld.service"]),
                owns(
                    "cronie",
                    &[
                        "/usr/lib/systemd/system/crond.service",
                        "/usr/lib/systemd/system/crond-backup.timer",
                    ],
                ),
            ],
            ..Default::default()
        });
        snap.units = Some(UnitSection {
            inventory: vec![
                UnitInventoryEntry {
                    unit: "firewalld.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "crond.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "crond-backup.timer"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
            ],
            ..Default::default()
        });
        snap
    }

    fn scanned_not_carried_host() -> InspectionSnapshot {
        let mut snap = not_carried_host();
        super::super::not_carried::exclude_the_auto_class(&mut snap);
        snap
    }

    /// The unit owners of `not_carried_host`, which the scan carries.
    const HOST_UNIT_OWNERS: [&str; 2] = ["cronie.x86_64", "firewalld.noarch"];

    /// The scanned host after an operator excluded both unit owners, so
    /// every not-carried kind is listed.
    fn owners_excluded_host() -> InspectionSnapshot {
        let mut snap = scanned_not_carried_host();
        for pkg in &mut snap
            .rpm
            .as_mut()
            .expect("fixture has an rpm section")
            .packages_added
        {
            if HOST_UNIT_OWNERS.contains(&format!("{}.{}", pkg.name, pkg.arch).as_str()) {
                pkg.disposition = Disposition::excluded();
            }
        }
        snap
    }

    /// The `# Not carried:` block: its header through the line before the
    /// next blank line. Empty when the output has no header.
    fn not_carried_block(output: &str) -> Vec<&str> {
        output
            .lines()
            .skip_while(|l| !l.starts_with("# Not carried:"))
            .take_while(|l| !l.is_empty())
            .collect()
    }

    /// The scan carries the auto packages that own an enabled unit: the
    /// install line names them although they are not leaves, and the block
    /// lists only the rest.
    #[test]
    fn the_scan_installs_unit_owners_and_lists_the_rest() {
        let output = render_containerfile(&scanned_not_carried_host(), None, None);
        let install: Vec<&str> = output
            .lines()
            .filter(|l| !l.starts_with('#'))
            .flat_map(str::split_whitespace)
            .collect();
        for name in ["httpd", "cronie", "firewalld"] {
            assert!(install.contains(&name), "{name} is installed:\n{output}");
        }
        assert_eq!(
            not_carried_block(&output),
            [
                format!("# Not carried: {NOT_CARRIED_REASON} (3)").as_str(),
                "#   dracut-config-rescue",
                "#   glibc.i686",
                "#   glibc.x86_64",
            ],
            "{output}"
        );
    }

    #[test]
    fn not_carried_block_lists_each_package_after_the_install_lines() {
        let output = render_containerfile(&owners_excluded_host(), None, None);

        assert_eq!(
            not_carried_block(&output),
            [
                format!("# Not carried: {NOT_CARRIED_REASON} (5)").as_str(),
                "#   cronie (crond-backup.timer, crond.service were enabled)",
                "#   firewalld (firewalld.service was enabled)",
                "#   dracut-config-rescue",
                "#   glibc.i686",
                "#   glibc.x86_64",
            ],
            "{output}"
        );

        let header = output.find("# Not carried:").expect("block is rendered");
        let install = output
            .find("# === Packages (")
            .expect("the leaf is installed");
        assert!(
            install < header,
            "the block follows the install lines:\n{output}"
        );
        insta::assert_snapshot!(output);
    }

    #[test]
    fn not_carried_block_is_absent_without_a_list() {
        let cases: Vec<(&str, InspectionSnapshot)> = vec![
            (
                "dispositions as collected leave the list empty",
                not_carried_host(),
            ),
            ("no leaf data, so no classification", {
                let mut snap = not_carried_host();
                let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
                rpm.leaf_packages = None;
                rpm.auto_packages = None;
                super::super::not_carried::exclude_the_auto_class(&mut snap);
                snap
            }),
        ];
        for (why, snap) in cases {
            let output = render_containerfile(&snap, None, None);
            assert!(!output.contains("Not carried"), "{why}:\n{output}");
        }
    }

    #[test]
    fn not_carried_block_is_comments_only() {
        let snap = scanned_not_carried_host();
        let output = render_containerfile(&snap, None, None);
        let block = not_carried_block(&output);
        assert!(!block.is_empty(), "the fixture lists packages");
        assert!(block.iter().all(|l| l.starts_with('#')), "{output}");

        let listed = super::super::not_carried::not_carried_packages(&snap, &Default::default());
        let installed: Vec<&str> = output
            .lines()
            .filter(|l| !l.starts_with('#'))
            .flat_map(str::split_whitespace)
            .collect();
        for pkg in &listed {
            for name in [pkg.name.clone(), pkg.display_name()] {
                assert!(
                    !installed.contains(&name.as_str()),
                    "{name} is installed:\n{output}"
                );
            }
        }
    }

    /// Refine's leaf default keeps leaves as decided and excludes every
    /// auto package but the unit owners. Set by hand here, it renders the
    /// same block as the scan defaults; the cross-crate check against
    /// refine's export lives in the CLI crate.
    #[test]
    fn not_carried_block_matches_under_leaf_default_dispositions() {
        let mut leaf_default = not_carried_host();
        let rpm = leaf_default
            .rpm
            .as_mut()
            .expect("fixture has an rpm section");
        let leaves = rpm.leaf_packages.clone().expect("fixture has leaf data");
        for pkg in &mut rpm.packages_added {
            let id = canonical_package_id(&pkg.name, &pkg.arch);
            if !leaves.contains(&id) && !HOST_UNIT_OWNERS.contains(&id.as_str()) {
                pkg.disposition = Disposition::excluded();
            }
        }

        let scan = render_containerfile(&scanned_not_carried_host(), None, None);
        let refine_like = render_containerfile(&leaf_default, None, None);
        assert!(!not_carried_block(&scan).is_empty(), "{scan}");
        assert_eq!(not_carried_block(&refine_like), not_carried_block(&scan));
    }

    /// A snapshot field that reaches the block carrying a newline cannot
    /// end the comment: each hostile field still renders as one `#` line,
    /// and no line outside a comment carries the payload.
    #[test]
    fn not_carried_block_keeps_hostile_fields_inside_the_comment() {
        use inspectah_core::types::units::{UnitName, UnitNameError};

        const PAYLOAD: &str = "\nRUN touch /tmp/injected\n#";

        /// Add an auto package nothing needs, so it is in the class.
        fn add_unneeded(snap: &mut InspectionSnapshot, name: &str, arch: &str) {
            let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
            rpm.packages_added.push(PackageEntry {
                name: name.into(),
                arch: arch.into(),
                state: PackageState::Added,
                source_repo: "baseos".into(),
                disposition: Disposition::included(),
                ..Default::default()
            });
            rpm.auto_packages
                .as_mut()
                .expect("fixture has auto data")
                .push(format!("{name}.{arch}"));
        }

        let cases: Vec<(&str, InspectionSnapshot)> = vec![
            ("package name", {
                let mut snap = not_carried_host();
                add_unneeded(&mut snap, &format!("unused{PAYLOAD}"), "x86_64");
                snap
            }),
            ("arch of an arch-qualified display name", {
                let mut snap = not_carried_host();
                add_unneeded(&mut snap, "twoarch", "x86_64");
                add_unneeded(&mut snap, "twoarch", &format!("i686{PAYLOAD}"));
                snap
            }),
        ];

        // An enabled unit name cannot carry the payload: the inventory holds
        // parsed names only, and the parse refuses the newline.
        let refused = UnitName::try_from(format!("evil{PAYLOAD}.service"))
            .expect_err("a newline is not a unit name character");
        assert_eq!(refused, UnitNameError::InvalidCharacter { ch: '\n' });

        for (field, mut snap) in cases {
            super::super::not_carried::exclude_the_auto_class(&mut snap);
            let listed =
                super::super::not_carried::not_carried_packages(&snap, &Default::default()).len();
            let output = render_containerfile(&snap, None, None);
            let block = not_carried_block(&output);

            assert_eq!(
                block.len(),
                listed + 1,
                "{field}: one header and one line per package:\n{output}"
            );
            assert!(
                block.iter().all(|l| l.starts_with('#')),
                "{field}:\n{output}"
            );
            assert!(
                block.iter().any(|l| l.contains("RUN touch /tmp/injected")),
                "{field}: the payload is listed, escaped:\n{output}"
            );
            assert!(
                output
                    .lines()
                    .filter(|l| l.contains("injected"))
                    .all(|l| l.starts_with('#')),
                "{field}: the payload stays in a comment:\n{output}"
            );
        }
    }
}

/// The accounts block and the sysusers block (spec § 5.3), rendered from
/// the ownership plan. The `awk` programs are executed against sample
/// sysusers.d files under `sh`, with a stub `getent` first on `PATH`.
#[cfg(test)]
mod account_block_tests {
    use super::*;
    use crate::render::ownership::{NoticeRow, OwnershipPlan, SystemAccount, SysusersOverride};
    use crate::render::safety::AccountName;
    use inspectah_core::baseline::{ResolutionStrategy, TargetImageIdentity};
    use inspectah_core::types::Disposition;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::ownership::{
        AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership,
        OwnershipSection, PathRecord, SysusersDeclaration, SysusersFile, SysusersFileName,
        SysusersId, UserLookup,
    };
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};
    use inspectah_core::types::users::UserGroupSection;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;

    const BASE: &str = "registry.redhat.io/rhel9/rhel-bootc:9.8";
    const REPO_COPY: &str = "COPY config/etc/yum.repos.d/ /etc/yum.repos.d/";

    fn name(s: &str) -> AccountName {
        AccountName::parse(s).expect("valid account name")
    }

    fn named(s: &str, id: u32) -> AccountRef {
        AccountRef::Named { name: name(s), id }
    }

    fn file_name(s: &str) -> SysusersFileName {
        SysusersFileName::parse(s).expect("valid sysusers file name")
    }

    fn unpinned(file: &str) -> Option<SysusersDeclaration> {
        Some(SysusersDeclaration {
            file: SysusersFile::Named {
                name: file_name(file),
            },
            id: SysusersId::Unpinned,
        })
    }

    /// A host snapshot with a base image, one carried package and one
    /// custom repository, so the render has a repository `COPY`.
    struct Host {
        snap: InspectionSnapshot,
    }

    impl Host {
        fn new() -> Self {
            let mut snap = InspectionSnapshot::new();
            snap.target_image = Some(TargetImageIdentity {
                image_ref: BASE.into(),
                strategy: ResolutionStrategy::CliOverride,
            });
            snap.rpm = Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "bind".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "custom".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                repo_files: vec![RepoFile {
                    path: "/etc/yum.repos.d/custom.repo".into(),
                    content: "[custom]\nname=Custom\nbaseurl=https://example.invalid/\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            snap.config = Some(ConfigSection::default());
            snap.ownership = Some(OwnershipSection::default());
            snap.users_groups = Some(UserGroupSection::default());
            Self { snap }
        }

        fn section(&mut self) -> &mut OwnershipSection {
            self.snap.ownership.as_mut().expect("ownership section")
        }

        /// An included config file with `content`, recorded at
        /// `bits` and owned `owner:group`.
        fn config(
            mut self,
            path: &str,
            content: &str,
            owner: AccountRef,
            group: AccountRef,
            bits: u16,
        ) -> Self {
            self.snap
                .config
                .as_mut()
                .expect("config")
                .files
                .push(ConfigFileEntry {
                    path: path.into(),
                    content: content.into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                });
            let host = Ownership::Recorded {
                owner,
                group,
                mode: Mode::new(bits).expect("valid mode"),
            };
            self.section().paths.insert(
                Destination::new(path).expect("valid destination"),
                PathRecord::File { host, clamp: None },
            );
            self
        }

        fn dir(mut self, path: &str, owner: AccountRef, group: AccountRef, bits: u16) -> Self {
            let host = Ownership::Recorded {
                owner,
                group,
                mode: Mode::new(bits).expect("valid mode"),
            };
            self.section().paths.insert(
                Destination::new(path).expect("valid destination"),
                PathRecord::Directory { host, clamp: None },
            );
            self
        }

        fn user(self, user: &str, uid: u32, primary: AccountRef, home: &str, shell: &str) -> Self {
            self.user_declared(
                user,
                uid,
                primary,
                home,
                shell,
                None,
                AccountSource::LocalFiles,
            )
        }

        #[allow(clippy::too_many_arguments)]
        fn user_declared(
            mut self,
            user: &str,
            uid: u32,
            primary: AccountRef,
            home: &str,
            shell: &str,
            declared_by: Option<SysusersDeclaration>,
            source: AccountSource,
        ) -> Self {
            self.section().users.insert(
                name(user),
                UserLookup::Found(HostUser {
                    uid,
                    primary_group: primary,
                    home: home.into(),
                    shell: shell.into(),
                    source,
                    declared_by,
                }),
            );
            self
        }

        fn group(self, group: &str, gid: u32) -> Self {
            self.group_declared(group, gid, None, AccountSource::LocalFiles)
        }

        fn group_declared(
            mut self,
            group: &str,
            gid: u32,
            declared_by: Option<SysusersDeclaration>,
            source: AccountSource,
        ) -> Self {
            self.section().groups.insert(
                name(group),
                GroupLookup::Found(HostGroup {
                    gid,
                    source,
                    declared_by,
                }),
            );
            self
        }

        /// A custom local group in the users section.
        fn local_group(mut self, group: &str, gid: u32) -> Self {
            self.snap
                .users_groups
                .as_mut()
                .expect("users section")
                .groups
                .push(serde_json::json!({"name": group, "gid": gid, "source": "custom"}));
            self.group(group, gid)
        }

        fn render(&self) -> String {
            render_containerfile(&self.snap, None, None)
        }

        fn plan(&self) -> OwnershipPlan {
            OwnershipPlan::from_snapshot(&self.snap, &Default::default())
        }
    }

    /// T1 and T2's host: `named.conf` group-owned by `named`, and the
    /// `appsvc` system account owning its directory and secret.
    fn t1_t2_host() -> Host {
        Host::new()
            .config(
                "/etc/named.conf",
                "options {};\n",
                named("root", 0),
                named("named", 25),
                0o640,
            )
            .config(
                "/etc/appsvc/secret.conf",
                "token = x\n",
                named("appsvc", 985),
                named("appsvc", 985),
                0o600,
            )
            .dir(
                "/etc/appsvc",
                named("appsvc", 985),
                named("appsvc", 985),
                0o750,
            )
            .group("named", 25)
            .group("appsvc", 985)
            .user(
                "appsvc",
                985,
                named("appsvc", 985),
                "/var/lib/appsvc",
                "/sbin/nologin",
            )
    }

    /// The first `RUN` instruction after `marker`, its continuation lines
    /// included, as rendered.
    fn run_after<'a>(output: &'a str, marker: &str) -> Vec<&'a str> {
        let start = output
            .find(marker)
            .unwrap_or_else(|| panic!("{marker:?} is not rendered:\n{output}"));
        let mut lines = Vec::new();
        for line in output[start..]
            .lines()
            .skip_while(|l| !l.starts_with("RUN "))
        {
            lines.push(line);
            if !line.ends_with('\\') {
                break;
            }
        }
        assert!(!lines.is_empty(), "no RUN after {marker:?}:\n{output}");
        lines
    }

    /// `lines` as `/bin/sh -c` receives them: each trailing `\` and its
    /// newline removed, as the build's parser folds a continuation, and
    /// the `RUN ` keyword dropped.
    fn fold(lines: &[&str]) -> String {
        let joined: String = lines
            .iter()
            .map(|l| l.strip_suffix('\\').unwrap_or(l))
            .collect();
        joined
            .strip_prefix("RUN ")
            .expect("the instruction starts with RUN")
            .to_string()
    }

    /// Whether `sh` and `awk` are on `PATH`; prints why a case skips.
    fn shell_tools_present(case: &str) -> bool {
        let ok = Command::new("sh")
            .arg("-c")
            .arg("command -v awk >/dev/null")
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("{case}: skipped, `sh` or `awk` is not on PATH");
        }
        ok
    }

    /// A temporary image root with `usr/lib/sysusers.d` and a `bin`
    /// holding a stub `getent` that answers from `passwd` and `group`
    /// lines given here. Like the RHEL 9 and RHEL 10 bases, it has no
    /// `etc/sysusers.d`.
    struct Image {
        root: tempfile::TempDir,
    }

    impl Image {
        fn new(passwd: &[&str], group: &[&str]) -> Self {
            let root = tempfile::tempdir().expect("temp dir");
            for dir in ["usr/lib/sysusers.d", "bin", "tmp", "db"] {
                fs::create_dir_all(root.path().join(dir)).expect("create dir");
            }
            fs::write(root.path().join("db/passwd"), lines(passwd)).expect("passwd");
            fs::write(root.path().join("db/group"), lines(group)).expect("group");
            let db = root.path().join("db");
            let stub = format!(
                "#!/bin/sh\n\
                 # getent <db> <name>: the entry whose first field is <name>.\n\
                 grep \"^$2:\" '{}'/\"$1\" || exit 2\n",
                db.display()
            );
            let getent = root.path().join("bin/getent");
            fs::write(&getent, stub).expect("stub getent");
            fs::set_permissions(&getent, fs::Permissions::from_mode(0o755)).expect("chmod");
            Self { root }
        }

        fn path(&self, rel: &str) -> std::path::PathBuf {
            self.root.path().join(rel)
        }

        fn write(&self, rel: &str, content: &str) {
            fs::write(self.path(rel), content).expect("write sample file");
        }

        fn read(&self, rel: &str) -> Option<String> {
            fs::read_to_string(self.path(rel)).ok()
        }

        /// Run the folded `RUN` with every image path moved under this
        /// root. Returns the exit status and stderr.
        fn run(&self, script: &str) -> (bool, String) {
            let root = self.root.path().display().to_string();
            let script = script
                .replace("/usr/lib/sysusers.d", &format!("{root}/usr/lib/sysusers.d"))
                .replace("/etc/sysusers.d", &format!("{root}/etc/sysusers.d"))
                .replace(
                    "/tmp/inspectah-accounts.conf",
                    &format!("{root}/tmp/inspectah-accounts.conf"),
                );
            let path = format!(
                "{}:{}",
                self.path("bin").display(),
                std::env::var("PATH").unwrap_or_default()
            );
            let out = Command::new("sh")
                .arg("-c")
                .arg(&script)
                .env("PATH", path)
                .output()
                .expect("run sh");
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        }
    }

    fn lines(entries: &[&str]) -> String {
        entries.iter().map(|e| format!("{e}\n")).collect()
    }

    fn file_lines(content: &str) -> Vec<&str> {
        content.lines().collect()
    }

    /// A plan for the sysusers block alone: `create` and `overrides` as
    /// given, nothing else.
    fn plan_with(create: Vec<SystemAccount>, overrides: Vec<SysusersOverride>) -> OwnershipPlan {
        OwnershipPlan {
            create,
            overrides,
            ..Default::default()
        }
    }

    fn group_entry(n: &str, gid: u32) -> SystemAccount {
        SystemAccount::Group {
            name: name(n),
            gid: Some(gid),
        }
    }

    fn user_entry(n: &str, uid: u32, primary: &str) -> SystemAccount {
        SystemAccount::User {
            name: name(n),
            uid: Some(uid),
            primary_group: name(primary),
            home: ExportPath::parse(&format!("/var/lib/{n}")).expect("home"),
            shell: ExportPath::parse("/sbin/nologin").expect("shell"),
        }
    }

    fn override_for(file: &str, users: &[&str], groups: &[&str]) -> SysusersOverride {
        SysusersOverride {
            file: file_name(file),
            users: users.iter().map(|u| name(u)).collect(),
            groups: groups.iter().map(|g| name(g)).collect(),
        }
    }

    /// The sysusers block's `RUN`, folded.
    fn sysusers_script(plan: &OwnershipPlan) -> String {
        let body = sysusers_section_lines(plan).join("\n");
        fold(&run_after(&body, "sysusers"))
    }

    const APPSVC_PASSWD: &str = "appsvc:x:985:985::/var/lib/appsvc:/sbin/nologin";
    const APPSVC_GROUP: &str = "appsvc:x:985:";

    #[test]
    fn t1_t2_accounts_before_packages() {
        let output = t1_t2_host().render();
        let at = |needle: &str| {
            output
                .find(needle)
                .unwrap_or_else(|| panic!("{needle:?} is not rendered:\n{output}"))
        };
        let from = at(&format!("FROM {BASE}"));
        let named_group = at("groupadd -r -g 25 named");
        let appsvc_group = at("groupadd -r -g 985 appsvc");
        let appsvc_user =
            at("useradd -r -M -u 985 -g appsvc -d /var/lib/appsvc -s /sbin/nologin appsvc");
        let repo = at(REPO_COPY);
        assert!(
            from < named_group && named_group < repo,
            "group named belongs between FROM and the repository COPY:\n{output}"
        );
        assert!(
            from < appsvc_group && appsvc_group < appsvc_user && appsvc_user < repo,
            "appsvc's group, then appsvc, between FROM and the repository COPY:\n{output}"
        );
        // Each account is its own `if`, and each mirrors only itself.
        for line in [
            "RUN if ! getent group appsvc >/dev/null; then \\",
            " && if ! getent group named >/dev/null; then \\",
            " && if ! getent passwd appsvc >/dev/null; then \\",
            "      echo \"g appsvc 985\" >> /usr/lib/sysusers.d/inspectah-accounts.conf; \\",
            "      echo \"g named 25\" >> /usr/lib/sysusers.d/inspectah-accounts.conf; \\",
            "      echo \"u appsvc 985:$(getent group appsvc | cut -d: -f3) - /var/lib/appsvc /sbin/nologin\" \\",
            "        >> /usr/lib/sysusers.d/inspectah-accounts.conf; \\",
            "        || { echo \"inspectah: group named: gid 25 is taken in the image\" >&2; exit 1; }; \\",
            "        || { echo \"inspectah: user appsvc: uid 985 is taken in the image\" >&2; exit 1; }; \\",
        ] {
            assert!(
                output.lines().any(|l| l == line),
                "missing line {line:?}:\n{output}"
            );
        }
        assert!(
            output.contains(
                "# Accounts carried files need, created at the source host's ids before\n\
                 # any package can allocate them. Each stops the build if its id is taken.\n\
                 RUN if"
            ),
            "the block comment:\n{output}"
        );
    }

    /// A fleet account with no id left to pin is created without one,
    /// and its mirror line records the id the image gave it.
    #[test]
    fn unpinned_account_has_no_fixed_id() {
        let plan = plan_with(
            vec![
                SystemAccount::Group {
                    name: name("dup"),
                    gid: None,
                },
                SystemAccount::User {
                    name: name("dup"),
                    uid: None,
                    primary_group: name("dup"),
                    home: ExportPath::parse("/var/lib/dup").expect("home"),
                    shell: ExportPath::parse("/sbin/nologin").expect("shell"),
                },
            ],
            Vec::new(),
        );
        let users = crate::render::users::ContainerfileUserPlan::from_snapshot(
            &InspectionSnapshot::new(),
            &VerifiedUploads::new(),
        );
        let lines = accounts_section_lines(&plan, &users, &[]);
        for line in [
            "      groupadd -r dup \\",
            "        || { echo \"inspectah: group dup: groupadd failed\" >&2; exit 1; }; \\",
            "      echo \"g dup $(getent group dup | cut -d: -f3)\" >> /usr/lib/sysusers.d/inspectah-accounts.conf; \\",
            "      useradd -r -M -g dup -d /var/lib/dup -s /sbin/nologin dup \\",
            "        || { echo \"inspectah: user dup: useradd failed\" >&2; exit 1; }; \\",
            "      echo \"u dup $(id -u dup):$(getent group dup | cut -d: -f3) - /var/lib/dup /sbin/nologin\" \\",
        ] {
            assert!(
                lines
                    .iter()
                    .any(|l| l.ends_with(line.trim_start()) && l.contains(line.trim())),
                "missing line {line:?}:\n{}",
                lines.join("\n")
            );
        }
    }

    #[test]
    fn t34_one_if_per_account() {
        let host = t1_t2_host();
        let plan = host.plan();
        let output = host.render();
        let run = run_after(&output, "# Accounts carried files need");
        let ifs = run.iter().filter(|l| l.contains("if ! getent ")).count();
        assert_eq!(
            ifs,
            plan.create.len(),
            "one if per account:\n{}",
            run.join("\n")
        );
        let fis = run
            .iter()
            .filter(|l| l.trim_start().starts_with("fi"))
            .count();
        assert_eq!(
            fis,
            plan.create.len(),
            "each if closes:\n{}",
            run.join("\n")
        );
        for line in &run {
            assert!(
                !(line.contains("getent")
                    && (line.contains("|| groupadd") || line.contains("|| useradd"))),
                "a bare getent || add chain: {line}"
            );
        }
        // Accounts are joined only between whole `if` commands.
        for line in run.iter().filter(|l| l.starts_with(" && ")) {
            assert!(
                line.starts_with(" && if ! getent "),
                "a join inside an account: {line}"
            );
        }

        // Executed: a refused groupadd stops the build before any useradd.
        if !shell_tools_present("t34_one_if_per_account") {
            return;
        }
        let image = Image::new(&[], &[]);
        let marker = image.path("useradd-ran");
        for (tool, body) in [
            ("groupadd", "exit 4\n".to_string()),
            ("useradd", format!("touch '{}'\n", marker.display())),
        ] {
            let stub = image.path(&format!("bin/{tool}"));
            fs::write(&stub, format!("#!/bin/sh\n{body}")).expect("stub");
            fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let (ok, stderr) = image.run(&fold(&run));
        assert!(!ok, "a refused groupadd must fail the RUN");
        assert!(
            stderr.contains("inspectah: group appsvc: gid 985 is taken in the image"),
            "{stderr}"
        );
        assert!(
            !Path::new(&marker).exists(),
            "useradd ran after a refused groupadd"
        );
    }

    #[test]
    fn t17_override() {
        let plan = plan_with(
            vec![
                group_entry("appsvc", 985),
                user_entry("appsvc", 985, "appsvc"),
            ],
            vec![override_for("appsvc.conf", &["appsvc"], &["appsvc"])],
        );
        let script = sysusers_script(&plan);
        assert_eq!(
            script
                .matches("if [ -e /usr/lib/sysusers.d/appsvc.conf ]")
                .count(),
            1,
            "one override for the file:\n{script}"
        );
        if !shell_tools_present("t17_override") {
            return;
        }
        let image = Image::new(&[APPSVC_PASSWD], &[APPSVC_GROUP]);
        image.write(
            "usr/lib/sysusers.d/inspectah-accounts.conf",
            "g appsvc 985\nu appsvc 985:985 - /var/lib/appsvc /sbin/nologin\n",
        );
        image.write(
            "usr/lib/sysusers.d/appsvc.conf",
            "# App service\nu appsvc - \"App service\" /var/lib/appsvc\n",
        );
        let (ok, stderr) = image.run(&script);
        assert!(ok, "the sysusers RUN failed: {stderr}");
        let written = image
            .read("etc/sysusers.d/appsvc.conf")
            .expect("the override is written");
        assert_eq!(
            file_lines(&written),
            [
                "# App service",
                "u appsvc 985 \"App service\" /var/lib/appsvc",
                "g appsvc 985",
            ]
        );
        assert_eq!(
            image.read("usr/lib/sysusers.d/appsvc.conf").as_deref(),
            Some("# App service\nu appsvc - \"App service\" /var/lib/appsvc\n"),
            "the package's own file is untouched"
        );
        assert_eq!(
            image.read("usr/lib/sysusers.d/inspectah-accounts.conf"),
            None,
            "`u appsvc -` declares both, so the mirror empties and goes"
        );
        assert_eq!(image.read("tmp/inspectah-accounts.conf"), None);
    }

    #[test]
    fn t17a_one_file_many_accounts() {
        let plan = plan_with(
            vec![
                group_entry("appgrp", 990),
                group_entry("appsvc", 985),
                user_entry("appsvc", 985, "appsvc"),
                user_entry("appwork", 986, "appgrp"),
            ],
            vec![override_for(
                "appsvc.conf",
                &["appsvc", "appwork"],
                &["appgrp", "appsvc"],
            )],
        );
        let script = sysusers_script(&plan);
        assert_eq!(
            script.matches("/usr/lib/sysusers.d/appsvc.conf > ").count(),
            1,
            "the file is read once:\n{script}"
        );
        if !shell_tools_present("t17a_one_file_many_accounts") {
            return;
        }
        let image = Image::new(
            &[
                APPSVC_PASSWD,
                "appwork:x:986:990::/var/lib/appwork:/sbin/nologin",
            ],
            &[APPSVC_GROUP, "appgrp:x:990:"],
        );
        image.write(
            "usr/lib/sysusers.d/appsvc.conf",
            "u appsvc -\nu appwork -:appgrp\ng appgrp /etc/appgrp-owner\nu pinned 500\n",
        );
        let (ok, stderr) = image.run(&script);
        assert!(ok, "the sysusers RUN failed: {stderr}");
        let written = image
            .read("etc/sysusers.d/appsvc.conf")
            .expect("the override is written");
        assert_eq!(
            file_lines(&written),
            [
                "u appsvc 985",
                "u appwork 986:appgrp",
                "g appgrp 990",
                "u pinned 500",
                "g appsvc 985",
            ],
            "every planned account pinned, every other line unchanged"
        );
    }

    #[test]
    fn t17_override_stops_on_a_missing_account() {
        let plan = plan_with(
            vec![
                group_entry("appsvc", 985),
                user_entry("appsvc", 985, "appsvc"),
            ],
            vec![override_for("appsvc.conf", &["appsvc"], &["appsvc"])],
        );
        let script = sysusers_script(&plan);
        if !shell_tools_present("t17_override_stops_on_a_missing_account") {
            return;
        }
        let image = Image::new(&[], &[APPSVC_GROUP]);
        image.write("usr/lib/sysusers.d/appsvc.conf", "u appsvc -\n");
        let (ok, stderr) = image.run(&script);
        assert!(!ok, "a missing account must fail the RUN");
        assert!(
            stderr
                .contains("inspectah: appsvc.conf override: an account is missing from the image"),
            "{stderr}"
        );
        assert_eq!(image.read("etc/sysusers.d/appsvc.conf"), None);
    }

    /// The prune and override programs read a sysusers.d line the way
    /// the scanner does: quoted fields unquoted, `u!` a user line, and
    /// a quoted `-:group` id field. Each package file is collected by the
    /// scan's own index, the render plans from what it declares, and the
    /// rendered sysusers block runs against the same file.
    #[test]
    fn t17_programs_read_fields_as_the_scanner_does() {
        use inspectah_collect::accounts::index_host_accounts;
        use inspectah_collect::executor::mock::MockExecutor;
        use inspectah_core::traits::executor::ExecResult;

        const MIRROR: &str = "g appsvc 985\nu appsvc 985:985 - /var/lib/appsvc /sbin/nologin\n";
        let ok = |stdout: &str| ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        };
        let cases: [(&str, &[&str], Option<&str>); 3] = [
            (
                "u \"appsvc\" - \"App service\" /var/lib/appsvc\n",
                &[
                    "u \"appsvc\" 985 \"App service\" /var/lib/appsvc",
                    "g appsvc 985",
                ],
                None,
            ),
            (
                "u! appsvc - \"App service\" /var/lib/appsvc\n",
                &[
                    "u! appsvc 985 \"App service\" /var/lib/appsvc",
                    "g appsvc 985",
                ],
                None,
            ),
            (
                "u appsvc \"-:appsvc\" \"App service\" /var/lib/appsvc\n",
                &["u appsvc 985:appsvc \"App service\" /var/lib/appsvc"],
                Some("g appsvc 985\n"),
            ),
        ];
        for (package, pinned, mirror_left) in cases {
            // Declaration collection, as the scan reads the host.
            let passwd = format!("{APPSVC_PASSWD}\n");
            let group = format!("{APPSVC_GROUP}\n");
            let exec = MockExecutor::new()
                .with_command("getent passwd", ok(&passwd))
                .with_command("getent group", ok(&group))
                .with_file("/etc/passwd", &passwd)
                .with_file("/etc/group", &group)
                .with_dir("/usr/lib/sysusers.d", vec!["appsvc.conf"])
                .with_file("/usr/lib/sysusers.d/appsvc.conf", package);
            let accounts = index_host_accounts(&exec);
            let user = accounts.user(&name("appsvc"));
            let UserLookup::Found(found) = &user else {
                panic!("{package:?}: appsvc is not found: {user:?}");
            };
            assert_eq!(
                found.declared_by,
                unpinned("appsvc.conf"),
                "{package:?}: the scan reads the declaration"
            );
            let mut host = Host::new().config(
                "/etc/appsvc.conf",
                "x\n",
                named("appsvc", 985),
                named("appsvc", 985),
                0o640,
            );
            host.section().users.insert(name("appsvc"), user.clone());
            host.section()
                .groups
                .insert(name("appsvc"), accounts.group(&name("appsvc")));
            let output = host.render();
            let script = fold(&run_after(&output, "# === System Account Declarations ==="));

            if !shell_tools_present("t17_programs_read_fields_as_the_scanner_does") {
                return;
            }
            let image = Image::new(&[APPSVC_PASSWD], &[APPSVC_GROUP]);
            image.write("usr/lib/sysusers.d/inspectah-accounts.conf", MIRROR);
            image.write("usr/lib/sysusers.d/appsvc.conf", package);
            let (ok, stderr) = image.run(&script);
            assert!(
                ok,
                "{package:?}: the sysusers RUN failed: {stderr}\n{script}"
            );
            let written = image
                .read("etc/sysusers.d/appsvc.conf")
                .unwrap_or_else(|| panic!("{package:?}: no override:\n{script}"));
            assert_eq!(file_lines(&written), pinned, "{package:?}");
            assert_eq!(
                image
                    .read("usr/lib/sysusers.d/inspectah-accounts.conf")
                    .as_deref(),
                mirror_left,
                "{package:?}: the mirror keeps only what the package does not declare"
            );
        }
    }

    /// A package that fixes an account's id cannot win over the id the
    /// image gave an account a fleet left unpinned: the package's file is
    /// overridden at the image's id, and the mirror keeps its lines,
    /// since the package's fixed id is not the image's.
    #[test]
    fn unpinned_account_overrides_fixed_package_id() {
        use inspectah_core::types::advisory::{IdHosts, SourceHosts};
        use inspectah_core::types::ownership::AccountTally;
        let declared = |id: SysusersId| {
            Some(SysusersDeclaration {
                file: SysusersFile::Named {
                    name: file_name("app.conf"),
                },
                id,
            })
        };
        let unpinned_tally = || AccountTally {
            ids: vec![IdHosts {
                id: 995,
                hosts: vec!["a".into()],
            }],
            pinned: None,
            sources: vec![SourceHosts {
                source: AccountSource::LocalFiles,
                hosts: vec!["a".into()],
            }],
        };
        let mut host = Host::new()
            .config(
                "/etc/app.conf",
                "x\n",
                named("app", 995),
                named("app", 995),
                0o640,
            )
            .group_declared(
                "app",
                995,
                declared(SysusersId::Unpinned),
                AccountSource::LocalFiles,
            )
            .user_declared(
                "app",
                995,
                named("app", 995),
                "/var/lib/app",
                "/sbin/nologin",
                declared(SysusersId::Pinned { id: 995 }),
                AccountSource::LocalFiles,
            );
        host.section()
            .fleet
            .users
            .insert(name("app"), unpinned_tally());
        host.section()
            .fleet
            .groups
            .insert(name("app"), unpinned_tally());
        assert_eq!(
            host.plan().overrides,
            vec![override_for("app.conf", &["app"], &["app"])]
        );
        let output = host.render();
        let script = fold(&run_after(&output, "# === System Account Declarations ==="));

        if !shell_tools_present("unpinned_account_overrides_fixed_package_id") {
            return;
        }
        const MIRROR: &str = "g app 1001\nu app 1001:1001 - /var/lib/app /sbin/nologin\n";
        let image = Image::new(
            &["app:x:1001:1001::/var/lib/app:/sbin/nologin"],
            &["app:x:1001:"],
        );
        image.write("usr/lib/sysusers.d/inspectah-accounts.conf", MIRROR);
        image.write("usr/lib/sysusers.d/app.conf", "u app 995 - /var/lib/app\n");
        let (ok, stderr) = image.run(&script);
        assert!(ok, "the sysusers RUN failed: {stderr}\n{script}");
        let written = image
            .read("etc/sysusers.d/app.conf")
            .unwrap_or_else(|| panic!("no override:\n{script}"));
        assert_eq!(
            file_lines(&written),
            ["u app 1001 - /var/lib/app", "g app 1001"],
            "the override declares the image's ids"
        );
        assert_eq!(
            image
                .read("usr/lib/sysusers.d/inspectah-accounts.conf")
                .as_deref(),
            Some(MIRROR),
            "the package's fixed 995 is not the image's 1001: no line is pruned"
        );
    }

    #[test]
    fn t17b_prune_by_namespace() {
        let plan = plan_with(
            vec![
                group_entry("appsvc", 985),
                user_entry("appsvc", 985, "appsvc"),
            ],
            Vec::new(),
        );
        let script = sysusers_script(&plan);
        assert!(
            !script.contains("appsvc"),
            "no account name in the prune RUN:\n{script}"
        );
        if !shell_tools_present("t17b_prune_by_namespace") {
            return;
        }
        const MIRROR: &str = "g appsvc 985\nu appsvc 985:985 - /var/lib/appsvc /sbin/nologin\n";
        for (package, kept) in [
            (
                "g appsvc -\n",
                Some(vec!["u appsvc 985:985 - /var/lib/appsvc /sbin/nologin"]),
            ),
            ("u appsvc 985:appgrp\n", Some(vec!["g appsvc 985"])),
            ("u appsvc -\n", None),
        ] {
            let image = Image::new(&[], &[]);
            image.write("usr/lib/sysusers.d/inspectah-accounts.conf", MIRROR);
            image.write("usr/lib/sysusers.d/appsvc.conf", package);
            let (ok, stderr) = image.run(&script);
            assert!(ok, "{package:?}: the prune failed: {stderr}");
            let mirror = image.read("usr/lib/sysusers.d/inspectah-accounts.conf");
            assert_eq!(
                mirror.as_deref().map(file_lines),
                kept,
                "package declares {package:?}"
            );
            assert_eq!(image.read("tmp/inspectah-accounts.conf"), None);
        }

        // No other file: the mirror is kept whole.
        let image = Image::new(&[], &[]);
        image.write("usr/lib/sysusers.d/inspectah-accounts.conf", MIRROR);
        let (ok, stderr) = image.run(&script);
        assert!(ok, "the prune failed alone: {stderr}");
        assert_eq!(
            image
                .read("usr/lib/sysusers.d/inspectah-accounts.conf")
                .as_deref(),
            Some(MIRROR)
        );

        // No mirror, because the base held every account: nothing to do.
        let image = Image::new(&[], &[]);
        let (ok, stderr) = image.run(&script);
        assert!(ok, "the prune failed with no mirror: {stderr}");
        assert_eq!(
            image.read("usr/lib/sysusers.d/inspectah-accounts.conf"),
            None
        );
    }

    #[test]
    fn sysusers_block_follows_packages() {
        let output = t1_t2_host().render();
        let install = output.find("dnf install").expect("packages are installed");
        let prune = output
            .find("RUN f=/usr/lib/sysusers.d/inspectah-accounts.conf; m=/tmp/inspectah-accounts.conf; \\")
            .unwrap_or_else(|| panic!("the prune RUN is rendered:\n{output}"));
        let config = output
            .find("# === Configuration Files")
            .expect("config is copied");
        assert!(install < prune && prune < config, "{output}");
    }

    #[test]
    fn no_accounts_no_blocks() {
        let output = Host::new()
            .config(
                "/etc/app.conf",
                "x\n",
                named("root", 0),
                named("root", 0),
                0o644,
            )
            .render();
        assert!(!output.contains("getent"), "{output}");
        assert!(!output.contains("sysusers.d"), "{output}");
    }

    #[test]
    fn t13_refused_file_no_override() {
        let host = Host::new()
            .config(
                "/etc/appsvc.conf",
                "x\n",
                named("appsvc", 985),
                named("appsvc", 985),
                0o640,
            )
            .group("appsvc", 985)
            .user_declared(
                "appsvc",
                985,
                named("appsvc", 985),
                "/var/lib/appsvc",
                "/sbin/nologin",
                Some(SysusersDeclaration {
                    file: SysusersFile::Refused {
                        host_name: "x;y.conf".into(),
                    },
                    id: SysusersId::Unpinned,
                }),
                AccountSource::LocalFiles,
            );
        let plan = host.plan();
        assert!(plan.overrides.is_empty(), "{:#?}", plan.overrides);
        assert!(
            plan.rows.iter().any(|r| matches!(
                r,
                NoticeRow::RefusedSysusersFile { host_name, name: n, .. }
                    if host_name == "x;y.conf" && n.as_str() == "appsvc"
            )),
            "{:#?}",
            plan.rows
        );
        let output = host.render();
        assert!(
            output.contains("useradd -r -M -u 985 -g appsvc"),
            "{output}"
        );
        assert!(!output.contains("/etc/sysusers.d"), "{output}");
        assert!(!output.contains("x;y.conf"), "{output}");
    }

    #[test]
    fn t17_override_rendered_from_the_snapshot() {
        let output = Host::new()
            .config(
                "/etc/appsvc.conf",
                "x\n",
                named("appsvc", 985),
                named("appsvc", 985),
                0o640,
            )
            .group_declared(
                "appsvc",
                985,
                unpinned("appsvc.conf"),
                AccountSource::LocalFiles,
            )
            .user_declared(
                "appsvc",
                985,
                named("appsvc", 985),
                "/var/lib/appsvc",
                "/sbin/nologin",
                unpinned("appsvc.conf"),
                AccountSource::LocalFiles,
            )
            .render();
        let accounts = output
            .find("groupadd -r -g 985 appsvc")
            .expect("accounts block");
        let install = output.find("dnf install").expect("packages");
        let over = output
            .find(" && if [ -e /usr/lib/sysusers.d/appsvc.conf ]; then \\")
            .unwrap_or_else(|| panic!("the override is rendered:\n{output}"));
        assert!(accounts < install && install < over, "{output}");
        for line in [
            "      u1=$(getent passwd appsvc | cut -d: -f3); \\",
            "      g1=$(getent group appsvc | cut -d: -f3); \\",
            "      [ -n \"$u1\" ] && [ -n \"$g1\" ] \\",
            "      mkdir -p /etc/sysusers.d; \\",
            "      awk -v users=\"appsvc=$u1\" -v groups=\"appsvc=$g1\" ' \\",
            "      ' /usr/lib/sysusers.d/appsvc.conf > /etc/sysusers.d/appsvc.conf \\",
        ] {
            assert!(
                output.lines().any(|l| l == line),
                "missing {line:?}:\n{output}"
            );
        }
    }

    #[test]
    fn t24_tmpfiles_account_created() {
        let output = Host::new()
            .config(
                "/etc/tmpfiles.d/app.conf",
                "d /var/lib/app 0750 appsvc appgrp -\n",
                named("root", 0),
                named("root", 0),
                0o644,
            )
            .group("appgrp", 990)
            .user(
                "appsvc",
                985,
                named("appgrp", 990),
                "/var/lib/app",
                "/sbin/nologin",
            )
            .render();
        let group = output
            .find("groupadd -r -g 990 appgrp")
            .unwrap_or_else(|| panic!("the fragment's group is created:\n{output}"));
        let user = output
            .find("useradd -r -M -u 985 -g appgrp -d /var/lib/app -s /sbin/nologin appsvc")
            .unwrap_or_else(|| panic!("the fragment's user is created:\n{output}"));
        let repo = output.find(REPO_COPY).expect("repository COPY");
        assert!(group < user && user < repo, "{output}");
    }

    #[test]
    fn t38_closure_rendered() {
        let output = Host::new()
            // appgrp is named by no carried path: only appsvc's primary group.
            .config(
                "/etc/appsvc.conf",
                "x\n",
                named("appsvc", 985),
                named("root", 0),
                0o640,
            )
            .group("appgrp", 990)
            .user(
                "appsvc",
                985,
                named("appgrp", 990),
                "/var/lib/appsvc",
                "/sbin/nologin",
            )
            // A system user whose primary group is a custom local group.
            .config(
                "/etc/locald.conf",
                "x\n",
                named("locald", 970),
                named("root", 0),
                0o640,
            )
            .local_group("staff", 1050)
            .user(
                "locald",
                970,
                named("staff", 1050),
                "/var/lib/locald",
                "/sbin/nologin",
            )
            // One whose primary group a directory serves.
            .config(
                "/etc/dird.conf",
                "x\n",
                named("dird", 960),
                named("root", 0),
                0o640,
            )
            .group_declared("adgroup", 700_000, None, AccountSource::Directory)
            .user(
                "dird",
                960,
                named("adgroup", 700_000),
                "/var/lib/dird",
                "/sbin/nologin",
            )
            .render();
        let group = output
            .find("groupadd -r -g 990 appgrp")
            .unwrap_or_else(|| panic!("the primary group closes in:\n{output}"));
        let user = output
            .find("useradd -r -M -u 985 -g appgrp")
            .unwrap_or_else(|| panic!("appsvc is created:\n{output}"));
        assert!(group < user, "{output}");
        let created = |tool: &str, n: &str| {
            output
                .lines()
                .any(|l| l.contains(tool) && l.split_whitespace().any(|w| w == n))
        };
        for (tool, n) in [
            ("useradd", "locald"),
            ("useradd", "dird"),
            ("groupadd", "staff"),
            ("groupadd", "adgroup"),
        ] {
            assert!(
                !created(tool, n),
                "{tool} {n} must not be rendered:\n{output}"
            );
        }
    }

    #[test]
    fn home_shell_fallback() {
        let output = Host::new()
            .config(
                "/etc/appsvc.conf",
                "x\n",
                named("appsvc", 985),
                named("appsvc", 985),
                0o640,
            )
            .group("appsvc", 985)
            .user(
                "appsvc",
                985,
                named("appsvc", 985),
                "/var/lib/app svc",
                "/bin/sh;reboot",
            )
            .render();
        assert!(
            output.contains("useradd -r -M -u 985 -g appsvc -d / -s /sbin/nologin appsvc"),
            "{output}"
        );
        assert!(
            output.contains(
                "echo \"u appsvc 985:$(getent group appsvc | cut -d: -f3) - / /sbin/nologin\""
            ),
            "{output}"
        );
        assert!(!output.contains("app svc"), "{output}");
        assert!(!output.contains("reboot"), "{output}");
    }

    /// The ownership block (spec § 5.3, § 5.5): every line from the plan.
    mod ownership_block_tests {
        use super::*;
        use crate::render::ownership::{
            Namespace, NumericGuard, NumericVia, PlannedKind, PlannedPath, SpecialBits, Subject,
        };
        use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
        use inspectah_core::types::users::LocalUserDelivery;
        use serde_json::json;

        /// The comment the ownership `RUN` opens with.
        const OWNERSHIP_MARKER: &str = "# Owner, group and special bits from the source host.";
        /// The comment the provisioned guards' `RUN` opens with.
        const GUARD_MARKER: &str = "# Accounts created at install, at the source host's ids.";

        fn root() -> AccountRef {
            named("root", 0)
        }

        impl Host {
            fn unmanaged_entry(&mut self, path: &str, file_type: FileType) {
                self.snap
                    .unmanaged_files
                    .get_or_insert_with(UnmanagedFileSection::default)
                    .items
                    .push(UnmanagedFile {
                        path: path.into(),
                        file_type,
                        disposition: Disposition::included(),
                        ..Default::default()
                    });
            }

            /// An included unmanaged file recorded at `bits`, owned
            /// `owner:group`.
            fn unmanaged(
                mut self,
                path: &str,
                owner: AccountRef,
                group: AccountRef,
                bits: u16,
            ) -> Self {
                self.unmanaged_entry(path, FileType::DataFile);
                let host = Ownership::Recorded {
                    owner,
                    group,
                    mode: Mode::new(bits).expect("valid mode"),
                };
                self.section().paths.insert(
                    Destination::new(path).expect("valid destination"),
                    PathRecord::File { host, clamp: None },
                );
                self
            }

            /// An included unmanaged symlink, recorded as one.
            fn unmanaged_link(mut self, path: &str) -> Self {
                self.unmanaged_entry(path, FileType::Symlink);
                self.section().paths.insert(
                    Destination::new(path).expect("valid destination"),
                    PathRecord::Symlink,
                );
                self
            }

            /// A local user in the users section, with its own group, and
            /// the host entries the scan records for both.
            fn local_user(mut self, user: &str, uid: u32, gid: u32) -> Self {
                self.snap
                    .users_groups
                    .as_mut()
                    .expect("users section")
                    .users
                    .push(json!({
                        "name": user, "uid": uid, "gid": gid,
                        "home": format!("/home/{user}"), "shell": "/bin/bash",
                        "primary_group": user, "group_gids": {user: gid},
                        "supplementary_groups": []
                    }));
                self.user(
                    user,
                    uid,
                    named(user, gid),
                    &format!("/home/{user}"),
                    "/bin/bash",
                )
                .group(user, gid)
            }

            fn delivery(mut self, delivery: LocalUserDelivery) -> Self {
                self.snap
                    .users_groups
                    .as_mut()
                    .expect("users section")
                    .local_user_delivery = delivery;
                self
            }
        }

        /// The rendered ownership `RUN`, its lines as written.
        fn ownership_run(output: &str) -> Vec<&str> {
            run_after(output, OWNERSHIP_MARKER)
        }

        /// The rendered guard `RUN`, its lines as written.
        fn guard_run(output: &str) -> Vec<&str> {
            run_after(output, GUARD_MARKER)
        }

        /// Where `needle` starts in `lines`.
        fn position(lines: &[&str], needle: &str) -> usize {
            lines
                .iter()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("{needle:?} is not in:\n{}", lines.join("\n")))
        }

        /// What every ownership render holds: each `chown` is `chown -h`,
        /// and no `chown` or `chmod` operand ends in `/`, which would
        /// resolve a link.
        fn assert_operands(output: &str) {
            for line in output.lines().filter(|l| !l.trim_start().starts_with('#')) {
                let Some(at) = line.find("chown").or_else(|| line.find("chmod ")) else {
                    continue;
                };
                let command = &line[at..];
                if command.starts_with("chown") {
                    assert!(
                        command.starts_with("chown -h "),
                        "a chown without -h: {line:?}\n{output}"
                    );
                }
                for word in command.trim_end_matches(" \\").split_whitespace().skip(2) {
                    assert!(!word.ends_with('/'), "operand {word:?} ends in /: {line:?}");
                }
            }
        }

        fn render(host: &Host) -> String {
            let output = host.render();
            assert_operands(&output);
            output
        }

        #[test]
        fn t1_chown_named() {
            let output = render(&t1_t2_host());
            let run = ownership_run(&output);
            assert!(
                run.contains(&" && chown -h root:named /etc/named.conf \\")
                    || run.contains(&" && chown -h root:named /etc/named.conf"),
                "{}",
                run.join("\n")
            );
            // 0640 has the owner read bit and no special bit: the staged
            // tree carries it, and no chmod names the file.
            assert!(
                !run.iter()
                    .any(|l| l.contains("chmod") && l.contains("/etc/named.conf")),
                "{}",
                run.join("\n")
            );
        }

        #[test]
        fn t2_directory_chown_chmod() {
            let output = render(&t1_t2_host());
            let run = ownership_run(&output);
            let chown = position(
                &run,
                "chown -h appsvc:appsvc /etc/appsvc /etc/appsvc/secret.conf",
            );
            let chmod = position(&run, "chmod 00750 /etc/appsvc");
            assert!(chown < chmod, "{}", run.join("\n"));
            // The directory is a chmod operand, so the link refusal names it.
            assert_eq!(
                run[0],
                "RUN for p in /etc/appsvc; do \\",
                "{}",
                run.join("\n")
            );
            assert!(
                run.contains(
                    &"      [ ! -L \"$p\" ] || { echo \"inspectah: $p is a symlink in the image\" >&2; exit 1; }; \\"
                ),
                "{}",
                run.join("\n")
            );
            // The block comes after the config COPY that stages the files.
            let copy = output.find("COPY config/etc/ /etc/").expect("config COPY");
            let block = output.find(OWNERSHIP_MARKER).expect("ownership block");
            assert!(copy < block, "{output}");
            assert!(
                output.contains(
                    "# Owner, group and special bits from the source host. Fix ownership here\n\
                     # and rebuild: on a deployed host a chown freezes an /etc file against\n\
                     # every later image, and /opt and /usr/local are read-only.\n\
                     RUN for p in"
                ),
                "the block comment:\n{output}"
            );
        }

        /// The guard a directory `COPY` gets: what it echoes when a
        /// directory it writes into is a link in the image.
        const COPY_GUARD_ECHO: &str = "[ ! -L \"$p\" ] || { echo \"inspectah: $p is a symlink in the image but a directory on the source host, so the next COPY would replace the link. Move the export's files under it to the path the link points to, or exclude them, then rebuild.\" >&2; exit 1; }; \\";

        /// The `RUN` lines of the guard that opens with `opening`, up to
        /// its `done`.
        fn guard_lines<'a>(output: &'a str, opening: &str) -> Vec<&'a str> {
            let lines: Vec<&str> = output.lines().collect();
            let start = lines
                .iter()
                .position(|l| l.starts_with(opening))
                .unwrap_or_else(|| panic!("no guard {opening:?}:\n{output}"));
            lines[start..=start + 2].to_vec()
        }

        /// `COPY config/etc/ /etc/` replaces a link in the image with the
        /// directory the staged tree holds (measured on RHEL 9.8 and
        /// 10.2 with `/etc/ssl/certs`), so the link check for every
        /// directory under `/etc` the tree writes into runs before that
        /// `COPY`, stops the build there, and says how to recover.
        #[test]
        fn config_copy_is_preceded_by_its_link_check() {
            let output = render(&Host::new().config(
                "/etc/ssl/certs/site-ca.pem",
                "ca\n",
                root(),
                root(),
                0o644,
            ));
            let copy = output.find("COPY config/etc/ /etc/").expect("config COPY");
            let check = output
                .find("RUN for p in /etc/ssl /etc/ssl/certs ")
                .unwrap_or_else(|| panic!("no link check:\n{output}"));
            assert!(check < copy, "{output}");
            assert!(output[check..copy].contains(COPY_GUARD_ECHO), "{output}");
        }

        /// A staged directory name holding shell syntax or a space is one
        /// quoted word in the guard's loop, never a command substitution
        /// or two words.
        #[test]
        fn copy_guard_quotes_every_directory() {
            let output = render(&Host::new().config(
                "/etc/my app/$(id)/x.conf",
                "x\n",
                root(),
                root(),
                0o644,
            ));
            let guard = guard_lines(&output, "RUN for p in '/etc/my app'");
            assert_eq!(
                guard[0], "RUN for p in '/etc/my app' '/etc/my app/$(id)' /etc/yum.repos.d; do \\",
                "{output}"
            );
        }

        /// A key outside the standard directory is copied with its whole
        /// staged directory before the packages, so that `COPY` is the
        /// first to write into a directory below it: its guard comes
        /// before it and names the nested directory, so a base link there
        /// stops the build before any `COPY` can replace it.
        #[test]
        fn an_early_key_directory_copy_is_guarded_first() {
            let mut host =
                Host::new().config("/etc/ssl/certs/site-ca.pem", "ca\n", root(), root(), 0o644);
            host.snap
                .rpm
                .as_mut()
                .expect("rpm")
                .gpg_keys
                .push(RepoFile {
                    path: "/etc/ssl/vendor.asc".into(),
                    content: "key-data".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                });
            let output = render(&host);
            let copy = output
                .find("COPY config/etc/ssl/ /etc/ssl/")
                .unwrap_or_else(|| panic!("no early key COPY:\n{output}"));
            let check = output
                .find("RUN for p in /etc/ssl /etc/ssl/certs; do \\")
                .unwrap_or_else(|| panic!("no guard for the key directory:\n{output}"));
            assert!(check < copy, "{output}");
            assert!(output[check..copy].contains(COPY_GUARD_ECHO), "{output}");
        }

        #[test]
        fn t5_orphan() {
            let output = render(
                &Host::new()
                    .unmanaged(
                        "/opt/app/bin/tool",
                        AccountRef::Unnamed {
                            id: 4242,
                            host_name: None,
                        },
                        named("appgrp", 990),
                        0o4750,
                    )
                    .group("appgrp", 990),
            );
            let run = ownership_run(&output);
            assert!(
                run.iter()
                    .any(|l| l.ends_with("chown -h root:appgrp /opt/app/bin/tool")),
                "{}",
                run.join("\n")
            );
            // The owner falls back, so setuid is cleared: 0750 keeps the
            // owner read bit and needs no chmod.
            assert!(!output.contains("chmod 4750"), "{output}");
            assert!(
                !run.iter().any(|l| l.contains("chmod")),
                "{}",
                run.join("\n")
            );
        }

        #[test]
        fn t6_setuid_after_chown() {
            let output = render(
                &Host::new()
                    .unmanaged(
                        "/opt/app/bin/helper",
                        named("appsvc", 985),
                        named("appgrp", 990),
                        0o4750,
                    )
                    .group("appgrp", 990)
                    .user(
                        "appsvc",
                        985,
                        named("appgrp", 990),
                        "/var/lib/appsvc",
                        "/sbin/nologin",
                    ),
            );
            let run = ownership_run(&output);
            let chown = position(&run, "chown -h appsvc:appgrp /opt/app/bin/helper");
            let chmod = position(&run, "chmod 4750 /opt/app/bin/helper");
            assert!(chown < chmod, "chown clears setuid:\n{}", run.join("\n"));
            assert_eq!(
                run[0],
                "RUN for p in /opt/app /opt/app/bin /opt/app/bin/helper; do \\"
            );
        }

        #[test]
        fn t15_numeric_with_guards() {
            let host = || {
                Host::new().local_user("appuser", 1001, 1001).unmanaged(
                    "/opt/tools/report.sh",
                    named("appuser", 1001),
                    named("appuser", 1001),
                    0o755,
                )
            };

            let output = render(&host());
            let run = ownership_run(&output);
            assert!(
                run.iter()
                    .any(|l| l.ends_with("chown -h 1001:1001 /opt/tools/report.sh")),
                "{}",
                run.join("\n")
            );
            let guards = guard_run(&output);
            assert_eq!(
                guards,
                vec![
                    "RUN if getent passwd 1001 >/dev/null && [ \"$(getent passwd 1001 | cut -d: -f1)\" != appuser ]; then \\",
                    "      echo \"inspectah: uid 1001 (appuser, created at install) is taken in the image\" >&2; exit 1; fi \\",
                    " && if getent passwd appuser >/dev/null && [ \"$(getent passwd appuser | cut -d: -f3)\" != 1001 ]; then \\",
                    "      echo \"inspectah: the image already has user appuser at another uid\" >&2; exit 1; fi \\",
                    " && if getent group 1001 >/dev/null && [ \"$(getent group 1001 | cut -d: -f1)\" != appuser ]; then \\",
                    "      echo \"inspectah: gid 1001 (group appuser, created at install) is taken in the image\" >&2; exit 1; fi \\",
                    " && if getent group appuser >/dev/null && [ \"$(getent group appuser | cut -d: -f3)\" != 1001 ]; then \\",
                    "      echo \"inspectah: the image already has group appuser at another gid\" >&2; exit 1; fi",
                ]
            );
            assert!(
                output.contains(
                    "# Accounts created at install, at the source host's ids. Files below are\n\
                     # owned by number; the build stops if the image uses an id or a name\n\
                     # differently.\n\
                     RUN if getent passwd 1001"
                ),
                "the guard comment:\n{output}"
            );
            let guard = output.find(GUARD_MARKER).expect("guards");
            let block = output.find(OWNERSHIP_MARKER).expect("ownership block");
            assert!(guard < block, "the guards open the block:\n{output}");

            let output = render(&host().delivery(LocalUserDelivery::Image));
            let run = ownership_run(&output);
            assert!(
                run.iter()
                    .any(|l| l.ends_with("chown -h appuser:appuser /opt/tools/report.sh")),
                "{}",
                run.join("\n")
            );
            assert!(!output.contains(GUARD_MARKER), "{output}");
            assert!(!output.contains("getent passwd 1001"), "{output}");
            // The users block creates the account before any chown names it.
            let users = output
                .find("# === Users and Groups ===")
                .unwrap_or_else(|| panic!("the users block is rendered:\n{output}"));
            let block = output.find(OWNERSHIP_MARKER).expect("ownership block");
            assert!(users < block, "{output}");
        }

        #[test]
        fn t20_no_link_operand() {
            let output = render(
                &Host::new()
                    .unmanaged_link("/opt/app/crontab-link")
                    .unmanaged_link("/opt/app/lib-link")
                    .unmanaged_link("/opt/app/dangling")
                    .unmanaged(
                        "/opt/app/data",
                        named("appsvc", 985),
                        named("appsvc", 985),
                        0o640,
                    )
                    .group("appsvc", 985)
                    .user(
                        "appsvc",
                        985,
                        named("appsvc", 985),
                        "/var/lib/appsvc",
                        "/sbin/nologin",
                    ),
            );
            for link in [
                "/opt/app/crontab-link",
                "/opt/app/lib-link",
                "/opt/app/dangling",
            ] {
                assert!(
                    !output.lines().any(|l| (l.contains("chown")
                        || l.contains("chmod")
                        || l.contains("for p in"))
                        && l.contains(link)),
                    "{link} is an operand:\n{output}"
                );
            }
            assert!(
                output.contains("chown -h appsvc:appsvc /opt/app/data"),
                "{output}"
            );
        }

        #[test]
        fn t21_link_refusal_names_directory() {
            // The host's /etc/named is a link to a 0750 root:named
            // directory; the scan records the directory at the link's path.
            let output = render(
                &Host::new()
                    .config(
                        "/etc/named/zones.conf",
                        "zone x {};\n",
                        root(),
                        named("named", 25),
                        0o640,
                    )
                    .dir("/etc/named", root(), named("named", 25), 0o750)
                    .group("named", 25),
            );
            let run = ownership_run(&output);
            assert_eq!(
                run[0],
                "RUN for p in /etc/named; do \\",
                "{}",
                run.join("\n")
            );
            let chown = position(&run, "chown -h root:named /etc/named /etc/named/zones.conf");
            let chmod = position(&run, "chmod 00750 /etc/named");
            assert!(0 < chown && chown < chmod, "{}", run.join("\n"));
        }

        #[test]
        fn t26_directory_guard() {
            let output = render(
                &Host::new()
                    .unmanaged("/opt/x", named("jdoe", 1_234_567), root(), 0o640)
                    .user_declared(
                        "jdoe",
                        1_234_567,
                        named("staff", 50),
                        "/home/jdoe",
                        "/bin/bash",
                        None,
                        AccountSource::Directory,
                    ),
            );
            assert!(output.contains("chown -h 1234567:root /opt/x"), "{output}");
            let guards = run_after(&output, "# Accounts a directory service serves");
            assert_eq!(
                guards,
                vec![
                    "RUN if getent passwd 1234567 >/dev/null && [ \"$(getent passwd 1234567 | cut -d: -f1)\" != jdoe ]; then \\",
                    "      echo \"inspectah: uid 1234567 (jdoe, served by a directory) is taken in the image\" >&2; exit 1; fi \\",
                    " && if getent passwd jdoe >/dev/null && [ \"$(getent passwd jdoe | cut -d: -f3)\" != 1234567 ]; then \\",
                    "      echo \"inspectah: the image already has user jdoe at another uid\" >&2; exit 1; fi",
                ]
            );
            assert!(!output.contains("useradd"), "never created:\n{output}");
            assert!(
                !output.contains(GUARD_MARKER),
                "not created at install:\n{output}"
            );
        }

        #[test]
        fn t27_sssd_no_chmod_0600() {
            let host = Host::new()
                .config("/etc/sssd/sssd.conf", "[sssd]\n", root(), root(), 0o400)
                .config("/etc/sssd/conf.d/a.conf", "[pam]\n", root(), root(), 0o600);
            let plan = host.plan();
            let mode_of = |p: &str| {
                plan.paths
                    .iter()
                    .find(|x| x.path.as_str() == p)
                    .unwrap_or_else(|| panic!("{p} is planned"))
                    .image_mode()
                    .bits()
            };
            assert_eq!(mode_of("/etc/sssd/sssd.conf"), 0o400);
            assert_eq!(mode_of("/etc/sssd/conf.d/a.conf"), 0o600);
            let output = render(&host);
            assert!(!output.contains("chmod 0600"), "{output}");
            assert!(
                !output
                    .lines()
                    .any(|l| l.contains("sssd") && (l.contains("chmod") || l.contains("chown"))),
                "{output}"
            );
            assert!(!output.contains("sssd reads its configuration"), "{output}");
        }

        #[test]
        fn t28_guards_only_numeric() {
            let output = render(
                &Host::new()
                    .local_user("appuser", 1001, 1001)
                    .group("named", 25)
                    .unmanaged("/opt/a", named("appuser", 1001), named("named", 25), 0o640)
                    .unmanaged(
                        "/opt/b",
                        AccountRef::Unnamed {
                            id: 4242,
                            host_name: None,
                        },
                        named("appuser", 1001),
                        0o640,
                    ),
            );
            assert!(output.contains("chown -h 1001:named /opt/a"), "{output}");
            assert!(output.contains("chown -h root:1001 /opt/b"), "{output}");
            let guards = guard_run(&output).join("\n");
            for checked in [
                "getent passwd 1001 ",
                "getent passwd appuser ",
                "getent group 1001 ",
                "getent group appuser ",
            ] {
                assert!(
                    guards.contains(checked),
                    "{checked:?} is checked:\n{guards}"
                );
            }
            for unchecked in ["named", "4242", " 25 "] {
                assert!(
                    !guards.contains(unchecked),
                    "{unchecked:?} is guarded:\n{guards}"
                );
            }
        }

        #[test]
        fn t30_no_owner_read_bit() {
            let output = render(
                &Host::new()
                    .config("/etc/app/key", "k\n", root(), named("named", 25), 0o040)
                    .group("named", 25),
            );
            let run = ownership_run(&output);
            let chown = position(&run, "chown -h root:named /etc/app/key");
            let chmod = position(&run, "chmod 0040 /etc/app/key");
            assert!(chown < chmod, "{}", run.join("\n"));
            assert_eq!(run[0], "RUN for p in /etc/app /etc/app/key; do \\");
        }

        #[test]
        fn t32_directory_bits() {
            let output = render(
                &Host::new()
                    .unmanaged("/opt/shared/a", root(), root(), 0o644)
                    .dir("/opt/shared", root(), named("appgrp", 990), 0o2775)
                    .unmanaged("/opt/drop/b", root(), root(), 0o644)
                    .dir("/opt/drop", root(), root(), 0o1777)
                    .unmanaged("/opt/lost/c", root(), root(), 0o644)
                    .dir(
                        "/opt/lost",
                        root(),
                        AccountRef::Unnamed {
                            id: 5555,
                            host_name: None,
                        },
                        0o2770,
                    )
                    .group("appgrp", 990),
            );
            let run = ownership_run(&output);
            let joined = run.join("\n");
            assert_eq!(
                run[0], "RUN for p in /opt/drop /opt/lost /opt/shared; do \\",
                "{joined}"
            );
            let chown = position(&run, "chown -h root:appgrp /opt/shared");
            assert!(
                chown < position(&run, "chmod 02775 /opt/shared"),
                "{joined}"
            );
            assert!(chown < position(&run, "chmod 01777 /opt/drop"), "{joined}");
            // The group falls back: setgid and the group bits go, and the
            // five-digit form clears a setgid the image directory has.
            // That GNU chmod clears it is checked on a real host, not here.
            assert!(chown < position(&run, "chmod 00700 /opt/lost"), "{joined}");
            assert!(
                !run.iter().any(|l| l.contains("chmod 0700 ")),
                "a directory mode is five digits: {joined}"
            );
            assert!(!joined.contains("2770"), "{joined}");
            // Every planned directory is chowned, root:root and a
            // fallback to root included; the root:root files are not.
            let root_chown = position(&run, "chown -h root:root /opt/drop /opt/lost");
            assert!(
                root_chown < position(&run, "chmod 01777 /opt/drop"),
                "{joined}"
            );
            for file in ["/opt/shared/a", "/opt/drop/b", "/opt/lost/c"] {
                assert!(!joined.contains(file), "{file}: {joined}");
            }
        }

        /// A planned `root:root` directory gets an explicit `chown -h`
        /// before its `chmod`: a directory an installed package ships at
        /// a non-root owner, holding one unmanaged file the export copies
        /// on its own, keeps the package's owner otherwise. A root file
        /// still needs none, since its `COPY` writes it `root:root`.
        #[test]
        fn root_owned_directory_chowned() {
            let mut host = Host::new()
                .unmanaged("/opt/vendor/extra.conf", root(), root(), 0o644)
                .dir("/opt/vendor", root(), root(), 0o750)
                .unmanaged("/opt/lost/c", root(), root(), 0o644)
                .dir(
                    "/opt/lost",
                    root(),
                    AccountRef::Unnamed {
                        id: 5555,
                        host_name: None,
                    },
                    0o770,
                );
            // bind is installed and ships the directory at its own owner.
            host.snap.rpm.as_mut().expect("rpm").file_ownership.push(
                inspectah_core::types::rpm::FileOwnershipEntry {
                    package_name: "bind".into(),
                    paths: vec!["/opt/vendor".into()],
                },
            );
            let output = render(&host);
            let run = ownership_run(&output);
            let joined = run.join("\n");
            let chown = position(&run, "chown -h root:root /opt/lost /opt/vendor");
            assert!(
                chown < position(&run, "chmod 00750 /opt/vendor"),
                "{joined}"
            );
            assert!(chown < position(&run, "chmod 00700 /opt/lost"), "{joined}");
            assert!(!joined.contains("extra.conf"), "{joined}");
        }

        /// The link refusal checks every directory above a mutated path,
        /// below its carried root, as well as each `chmod` operand: `chown
        /// -h`, `chmod` and `mkdir` all follow a link in a directory
        /// above their operand. Executed, a directory link at
        /// `/opt/alias` stops the build before any of them runs.
        #[test]
        fn link_refusal_covers_every_ancestor() {
            let output = render(
                &Host::new()
                    .unmanaged(
                        "/opt/alias/private/f",
                        named("appsvc", 985),
                        named("appsvc", 985),
                        0o640,
                    )
                    .dir("/opt/alias/private", root(), root(), 0o700)
                    .group("appsvc", 985)
                    .user(
                        "appsvc",
                        985,
                        named("appsvc", 985),
                        "/var/lib/appsvc",
                        "/sbin/nologin",
                    ),
            );
            let ownership = ownership_run(&output);
            assert_eq!(
                ownership[0],
                "RUN for p in /opt/alias /opt/alias/private; do \\",
                "{}",
                ownership.join("\n")
            );
            let directories = run_after(&output, "# === Carried Directories ===");
            assert_eq!(
                directories[0],
                "RUN for p in /opt/alias /opt/alias/private; do \\",
                "{}",
                directories.join("\n")
            );

            if !shell_tools_present("link_refusal_covers_every_ancestor") {
                return;
            }
            let root_dir = tempfile::tempdir().expect("temp dir");
            let at = root_dir.path().display().to_string();
            fs::create_dir_all(root_dir.path().join("opt/real/private")).expect("mkdir");
            std::os::unix::fs::symlink("real", root_dir.path().join("opt/alias")).expect("symlink");
            let refusal: Vec<&str> = ownership
                .iter()
                .take_while(|l| !l.starts_with("    done"))
                .copied()
                .chain(["    done"])
                .collect();
            let script = fold(&refusal).replace(" /opt/", &format!(" {at}/opt/"));
            let out = Command::new("sh")
                .arg("-c")
                .arg(&script)
                .output()
                .expect("run sh");
            assert!(!out.status.success(), "{script}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains(&format!(
                    "inspectah: {at}/opt/alias is a symlink in the image"
                )),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        #[test]
        fn t33_name_check_rendered() {
            let mut host = Host::new().local_user("appuser", 1001, 1001).unmanaged(
                "/opt/tools/report.sh",
                named("appuser", 1001),
                named("appuser", 1001),
                0o750,
            );
            // A carried package that creates `appuser` at its own id.
            host.snap
                .rpm
                .as_mut()
                .expect("rpm")
                .packages_added
                .push(PackageEntry {
                    name: "appuser-tools".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "custom".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                });
            let output = render(&host);
            let guards = guard_run(&output);
            assert!(
                guards.contains(
                    &" && if getent passwd appuser >/dev/null && [ \"$(getent passwd appuser | cut -d: -f3)\" != 1001 ]; then \\"
                ),
                "{}",
                guards.join("\n")
            );
            // The guards run after the packages that could create it.
            let install = output.find("dnf install").expect("packages are installed");
            let guard = output.find(GUARD_MARKER).expect("guards");
            assert!(install < guard, "{output}");
        }

        /// A path the token set refuses is named only in a `# FIXME:`,
        /// through `sanitize_for_comment`.
        #[test]
        fn refused_path_fixme() {
            let output = render(
                &Host::new()
                    .unmanaged(
                        "/opt/it's/x",
                        named("appsvc", 985),
                        named("appsvc", 985),
                        0o640,
                    )
                    .group("appsvc", 985)
                    .user(
                        "appsvc",
                        985,
                        named("appsvc", 985),
                        "/var/lib/appsvc",
                        "/sbin/nologin",
                    ),
            );
            assert!(
                output.lines().any(|l| l
                    == "# FIXME: file /opt/it''s/x keeps root:root: the path cannot be named in a chown or chmod, so its owner, group and special bits are not carried"),
                "{output}"
            );
            assert!(
                !output.lines().any(|l| !l.starts_with('#')
                    && (l.contains("chown") || l.contains("chmod"))
                    && l.contains("it's")),
                "{output}"
            );
        }

        /// A plan with nothing to change renders no block and no
        /// Ownership section: the notice's counts line, here for the
        /// fixture's unrecorded repo file, stands alone.
        #[test]
        fn root_only_no_block() {
            let output = render(&Host::new().config("/etc/app.conf", "x\n", root(), root(), 0o644));
            assert!(!output.contains(OWNERSHIP_MARKER), "{output}");
            assert!(!output.contains("# === Ownership ==="), "{output}");
            assert_eq!(
                output
                    .lines()
                    .filter(|l| l.starts_with("# Carried file ownership: "))
                    .count(),
                1,
                "{output}"
            );
        }

        /// Hand-built plans: lines group by owner and group and by mode in
        /// path order, directories' chmod before files', and the refusal
        /// lists every chmod operand once.
        #[test]
        fn grouping_from_the_plan() {
            let path = |p: &str, kind, owner, group, bits: u16, special: u16| PlannedPath {
                path: ExportPath::parse(p).expect("path"),
                kind,
                owner,
                group,
                mode: Mode::new(bits).expect("mode"),
                special: SpecialBits::of(Mode::new(special).expect("mode")),
                notes: Vec::new(),
                host: None,
            };
            let by = |n: &str| Subject::ByName(name(n));
            let plan = OwnershipPlan {
                paths: vec![
                    path(
                        "/etc/a",
                        PlannedKind::Directory,
                        by("svc"),
                        by("svc"),
                        0o750,
                        0,
                    ),
                    path(
                        "/etc/a/f",
                        PlannedKind::File,
                        by("svc"),
                        by("svc"),
                        0o640,
                        0,
                    ),
                    path(
                        "/etc/b",
                        PlannedKind::Directory,
                        Subject::Root,
                        Subject::Root,
                        0o750,
                        0,
                    ),
                    path(
                        "/opt/h",
                        PlannedKind::File,
                        by("svc"),
                        by("grp"),
                        0o750,
                        0o4000,
                    ),
                    path(
                        "/opt/n",
                        PlannedKind::File,
                        Subject::ByNumber {
                            id: 1001,
                            name: name("u"),
                            via: NumericVia::Provisioning,
                        },
                        Subject::Root,
                        0o040,
                        0,
                    ),
                ],
                guards: vec![NumericGuard {
                    namespace: Namespace::User,
                    id: 1001,
                    name: name("u"),
                    via: NumericVia::Provisioning,
                }],
                ..Default::default()
            };
            let body = ownership_section_lines(&plan);
            let run = run_after_lines(&body, OWNERSHIP_MARKER);
            assert_eq!(
                run,
                vec![
                    "RUN for p in /etc/a /etc/b /opt/h /opt/n; do \\",
                    "      [ ! -L \"$p\" ] || { echo \"inspectah: $p is a symlink in the image\" >&2; exit 1; }; \\",
                    "    done \\",
                    " && chown -h svc:svc /etc/a /etc/a/f \\",
                    " && chown -h root:root /etc/b \\",
                    " && chown -h svc:grp /opt/h \\",
                    " && chown -h 1001:root /opt/n \\",
                    " && chmod 00750 /etc/a /etc/b \\",
                    " && chmod 4750 /opt/h \\",
                    " && chmod 0040 /opt/n",
                ]
            );
            assert_eq!(body[0], "# === Ownership ===");
        }

        fn run_after_lines(body: &[String], marker: &str) -> Vec<String> {
            let joined = body.join("\n");
            run_after(&joined, marker)
                .into_iter()
                .map(str::to_string)
                .collect()
        }

        /// § 5.3's directory block: carried directories made, with their
        /// owner and mode, in the first layer that holds them.
        mod directory_block_tests {
            use super::*;
            use crate::render::ownership::{DirectoryHolder, FirstLayerCause};
            use crate::render::ownership_notice::OwnershipNotice;
            use inspectah_core::types::rpm::{FileOwnershipEntry, RepoFile};

            /// The comment the directory `RUN` opens with.
            const DIRS_MARKER: &str =
                "# Carried directories, made with their owner and mode before any";
            const DIRS_HEADER: &str = "# === Carried Directories ===";

            impl Host {
                /// `package` ships `paths`, as `rpm -qa` lists them.
                fn ships(mut self, package: &str, paths: &[&str]) -> Self {
                    self.snap
                        .rpm
                        .as_mut()
                        .expect("rpm")
                        .file_ownership
                        .push(FileOwnershipEntry {
                            package_name: package.into(),
                            paths: paths.iter().map(|p| p.to_string()).collect(),
                        });
                    self
                }

                /// The base image's package names.
                fn base(mut self, packages: &[&str]) -> Self {
                    self.snap.rpm.as_mut().expect("rpm").baseline_package_names =
                        Some(packages.iter().map(|p| p.to_string()).collect());
                    self
                }
            }

            /// A base whose `filesystem` package ships `/etc` and `/opt`.
            fn based() -> Host {
                Host::new()
                    .base(&["filesystem", "sudo"])
                    .ships("filesystem", &["/etc", "/opt"])
            }

            fn appsvc() -> AccountRef {
                named("appsvc", 985)
            }

            fn with_appsvc(host: Host) -> Host {
                host.group("appsvc", 985).user(
                    "appsvc",
                    985,
                    appsvc(),
                    "/var/lib/appsvc",
                    "/sbin/nologin",
                )
            }

            fn dir_run(output: &str) -> Vec<&str> {
                run_after(output, DIRS_MARKER)
            }

            fn first_layer_rows(host: &Host) -> Vec<NoticeRow> {
                host.plan()
                    .rows
                    .into_iter()
                    .filter(|r| matches!(r, NoticeRow::FirstLayerDirectory { .. }))
                    .collect()
            }

            fn audit_rows(host: &Host) -> String {
                OwnershipNotice::of(&host.plan())
                    .markdown_lines()
                    .join("\n")
            }

            /// A planned directory's command: made and set when the image
            /// lacks it, named in the build output otherwise.
            fn planned(path: &str, owner: &str, mode: &str) -> Vec<String> {
                vec![
                    format!(" && if [ -e {path} ]; then \\"),
                    format!(
                        "      echo \"inspectah: {path} is already in the image, so a deployed host keeps the owner and mode of the layer that made it\"; \\"
                    ),
                    "    else \\".to_string(),
                    format!(
                        "      mkdir {path} && chown -h {owner} {path} && chmod {mode} {path}; \\"
                    ),
                    "    fi \\".to_string(),
                ]
            }

            /// A held directory's command: made and set at its planned
            /// owner and mode only when the package that ships it did not
            /// create it.
            fn held(path: &str, owner: &str, mode: &str) -> String {
                format!(
                    " && if [ ! -e {path} ]; then mkdir {path} && chown -h {owner} {path} && chmod {mode} {path}; fi \\"
                )
            }

            /// An ancestor's command: made `0755 root:root` when missing.
            fn ancestor(path: &str) -> String {
                format!(
                    " && if [ ! -e {path} ]; then mkdir {path} && chown -h root:root {path} && chmod 00755 {path}; fi \\"
                )
            }

            /// `run` as rendered, with the last line's missing ` \` added,
            /// so the expected lines can be built from the helpers above.
            fn continued(run: &[&str]) -> Vec<String> {
                run.iter()
                    .map(|l| {
                        if l.ends_with('\\') {
                            l.to_string()
                        } else {
                            format!("{l} \\")
                        }
                    })
                    .collect()
            }

            fn link_refusal(paths: &str) -> Vec<String> {
                vec![
                    format!("RUN for p in {paths}; do \\"),
                    "      [ ! -L \"$p\" ] || { echo \"inspectah: $p is a symlink in the image\" >&2; exit 1; }; \\".to_string(),
                    "    done \\".to_string(),
                ]
            }

            fn certain_rows(host: &Host) -> Vec<NoticeRow> {
                first_layer_rows(host)
                    .into_iter()
                    .filter(|r| {
                        matches!(r, NoticeRow::FirstLayerDirectory { cause, .. } if cause.is_certain())
                    })
                    .collect()
            }

            fn maybe_base(path: &str, package: Option<&str>) -> NoticeRow {
                NoticeRow::FirstLayerDirectory {
                    path: ExportPath::parse(path).expect("path"),
                    cause: FirstLayerCause::MaybeBase {
                        package: package.map(str::to_string),
                    },
                }
            }

            /// The block sits after the package install and before the
            /// first `COPY` after it. Parents come first; an ancestor with
            /// no record is made `0755 root:root` when missing; a planned
            /// directory is made and set when the image lacks it, and
            /// named and left when the image holds it. No RPM ships either
            /// planned directory, so each gets a conditional row.
            #[test]
            fn placed_after_packages_parents_first() {
                let host = with_appsvc(
                    based()
                        .config(
                            "/etc/appsvc/secret.conf",
                            "token = x\n",
                            appsvc(),
                            appsvc(),
                            0o600,
                        )
                        .dir("/etc/appsvc", appsvc(), appsvc(), 0o750)
                        .unmanaged("/opt/app/lost/f", root(), root(), 0o644)
                        .dir("/opt/app/lost", root(), root(), 0o700),
                );
                let output = render(&host);
                let mut expected = link_refusal("/etc/appsvc /opt/app /opt/app/lost");
                expected.extend(planned("/etc/appsvc", "appsvc:appsvc", "00750"));
                expected.push(ancestor("/opt/app"));
                expected.extend(planned("/opt/app/lost", "root:root", "00700"));
                assert_eq!(continued(&dir_run(&output)), expected, "{output}");
                let header = output.find(DIRS_HEADER).expect("the block");
                let install = output.find("dnf install").expect("packages");
                let first_copy = install
                    + output[install..]
                        .find("\nCOPY ")
                        .expect("a COPY after the packages");
                assert!(install < header && header < first_copy, "{output}");
                assert!(
                    output.find("# === System Accounts ===").expect("accounts") < header,
                    "{output}"
                );
                // The ownership block still sets them: the COPY resets an
                // existing directory's mode in the image.
                let run = ownership_run(&output);
                assert!(
                    run.iter().any(|l| l.contains("chmod 00750 /etc/appsvc")),
                    "{}",
                    run.join("\n")
                );
                assert_eq!(
                    first_layer_rows(&host),
                    vec![
                        maybe_base("/etc/appsvc", None),
                        maybe_base("/opt/app/lost", None)
                    ]
                );
                let audit = audit_rows(&host);
                assert!(
                    audit.lines().any(|l| l.starts_with("- `/etc/appsvc` (directory): ")
                        && l.contains("if the base image already holds this directory, a deployed host keeps the base's owner and mode")),
                    "{audit}"
                );
                assert!(
                    output.contains("2 directories a deployed host gets at the image's owner and mode only if the base image lacks them"),
                    "{output}"
                );
            }

            /// A directory made under a setgid parent takes the parent's
            /// group, so every directory the block makes gets `chown -h`,
            /// `root:root` included, and a five-digit `chmod` that clears
            /// the setgid it inherits.
            #[test]
            fn made_under_a_setgid_parent() {
                let host = based()
                    .ships("bind", &["/opt/shared"])
                    .unmanaged("/opt/shared/f", root(), named("appgrp", 970), 0o640)
                    .dir("/opt/shared", root(), named("appgrp", 970), 0o2775)
                    .unmanaged("/opt/shared/priv/f", root(), root(), 0o600)
                    .dir("/opt/shared/priv", root(), root(), 0o750)
                    .unmanaged("/opt/shared/a/b/f", root(), root(), 0o600)
                    .dir("/opt/shared/a/b", root(), root(), 0o700)
                    .group("appgrp", 970);
                let output = render(&host);
                let mut expected =
                    link_refusal("/opt/shared /opt/shared/a /opt/shared/a/b /opt/shared/priv");
                expected.push(held("/opt/shared", "root:appgrp", "02775"));
                expected.push(ancestor("/opt/shared/a"));
                expected.extend(planned("/opt/shared/a/b", "root:root", "00700"));
                expected.extend(planned("/opt/shared/priv", "root:root", "00750"));
                assert_eq!(continued(&dir_run(&output)), expected, "{output}");
                // The package's 2775 parent is left to it when it exists,
                // with a row.
                assert_eq!(
                    certain_rows(&host),
                    vec![NoticeRow::FirstLayerDirectory {
                        path: ExportPath::parse("/opt/shared").expect("path"),
                        cause: FirstLayerCause::Held(DirectoryHolder::Package {
                            package: "bind".into()
                        }),
                    }]
                );
            }

            /// A GPG key directory outside the standard one is copied
            /// before the packages: that `COPY` makes the carried
            /// directory first, so the block leaves it and a row says a
            /// deployed host keeps the `COPY`'s `0755 root:root`.
            #[test]
            fn earlier_copy_directory_gets_a_row() {
                let mut host = based().dir("/opt/custom/keys", root(), root(), 0o700);
                host.snap
                    .rpm
                    .as_mut()
                    .expect("rpm")
                    .gpg_keys
                    .push(RepoFile {
                        path: "/opt/custom/keys/signing-key.asc".into(),
                        content: "key-data".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    });
                let output = render(&host);
                let copy = output
                    .find("COPY config/opt/custom/keys/ /opt/custom/keys/")
                    .expect("the key directory is copied");
                let install = output.find("dnf install").expect("packages");
                assert!(copy < install, "{output}");
                assert!(!output.contains(DIRS_HEADER), "{output}");
                assert!(
                    ownership_run(&output)
                        .iter()
                        .any(|l| l.contains("chmod 00700 /opt/custom/keys")),
                    "{output}"
                );
                assert_eq!(
                    first_layer_rows(&host),
                    vec![NoticeRow::FirstLayerDirectory {
                        path: ExportPath::parse("/opt/custom/keys").expect("path"),
                        cause: FirstLayerCause::EarlierCopy,
                    }]
                );
                let audit = audit_rows(&host);
                assert!(
                    audit
                        .lines()
                        .any(|l| l.starts_with("- `/opt/custom/keys` (directory): ")
                            && l.contains("a deployed host keeps 0755 root:root from that COPY")),
                    "{audit}"
                );
            }

            /// A directory row names the layer that holds it first: a base
            /// package, then a `COPY` before the packages, then an installed
            /// package. A key directory an installed package also ships is
            /// the early `COPY`'s, since that layer comes first; one a base
            /// package ships stays the base's.
            #[test]
            fn earlier_copy_comes_before_an_installed_package() {
                let mut host = based()
                    .dir("/opt/custom/keys", root(), root(), 0o700)
                    .dir("/etc/pki/vendor", root(), root(), 0o700)
                    .ships("bind", &["/opt/custom/keys"])
                    .ships("sudo", &["/etc/pki/vendor"]);
                for path in [
                    "/opt/custom/keys/signing-key.asc",
                    "/etc/pki/vendor/key.asc",
                ] {
                    host.snap
                        .rpm
                        .as_mut()
                        .expect("rpm")
                        .gpg_keys
                        .push(RepoFile {
                            path: path.into(),
                            content: "key-data".into(),
                            disposition: Disposition::included(),
                            ..Default::default()
                        });
                }
                let output = render(&host);
                assert!(!output.contains(DIRS_HEADER), "{output}");
                assert_eq!(
                    first_layer_rows(&host),
                    vec![
                        NoticeRow::FirstLayerDirectory {
                            path: ExportPath::parse("/etc/pki/vendor").expect("path"),
                            cause: FirstLayerCause::Held(DirectoryHolder::Base {
                                package: "sudo".into(),
                            }),
                        },
                        NoticeRow::FirstLayerDirectory {
                            path: ExportPath::parse("/opt/custom/keys").expect("path"),
                            cause: FirstLayerCause::EarlierCopy,
                        },
                    ]
                );
            }

            /// A `COPY` of a key directory makes only the directories its
            /// staged source holds. Below `/opt/vendor`, copied for its key,
            /// a planned directory that holds only unmanaged files is not in
            /// that source: a later `COPY` would make it, so the block
            /// does. A directory the staged source does hold, a config
            /// directory below the copied `/etc/pki/vendor`, is the early
            /// `COPY`'s.
            #[test]
            fn earlier_copy_covers_only_staged_directories() {
                let mut host = based()
                    .unmanaged("/opt/vendor/private/data", root(), root(), 0o600)
                    .dir("/opt/vendor/private", root(), root(), 0o700)
                    .config(
                        "/etc/pki/vendor/conf.d/x.conf",
                        "x\n",
                        root(),
                        root(),
                        0o640,
                    )
                    .dir("/etc/pki/vendor/conf.d", root(), root(), 0o750);
                for key in ["/opt/vendor/key.asc", "/etc/pki/vendor/key.asc"] {
                    host.snap
                        .rpm
                        .as_mut()
                        .expect("rpm")
                        .gpg_keys
                        .push(RepoFile {
                            path: key.into(),
                            content: "key-data".into(),
                            disposition: Disposition::included(),
                            ..Default::default()
                        });
                }
                let output = render(&host);
                let install = output.find("dnf install").expect("packages");
                for copy in [
                    "COPY config/opt/vendor/ /opt/vendor/",
                    "COPY config/etc/pki/vendor/ /etc/pki/vendor/",
                ] {
                    assert!(output.find(copy).expect(copy) < install, "{output}");
                }
                let run = continued(&dir_run(&output));
                let mut made = vec![ancestor("/opt/vendor")];
                made.extend(planned("/opt/vendor/private", "root:root", "00700"));
                assert!(
                    run.windows(made.len()).any(|w| w == made.as_slice()),
                    "{}",
                    run.join("\n")
                );
                assert!(
                    !run.iter().any(|l| l.contains("/etc/pki/vendor/conf.d")),
                    "{}",
                    run.join("\n")
                );
                assert_eq!(
                    first_layer_rows(&host),
                    vec![
                        NoticeRow::FirstLayerDirectory {
                            path: ExportPath::parse("/etc/pki/vendor/conf.d").expect("path"),
                            cause: FirstLayerCause::EarlierCopy,
                        },
                        maybe_base("/opt/vendor/private", None),
                    ]
                );
            }

            /// A directory a package the image installs ships is left to
            /// the package when it exists: still set by the ownership
            /// block, and a row says a deployed host keeps the package's.
            /// A package that only lists it (`%ghost`) does not create it,
            /// and the scan's RPM data cannot tell, so the block makes it
            /// at its planned owner and mode when the image lacks it, never
            /// at `0755 root:root`, and the row says so. A directory below
            /// it is made after it.
            #[test]
            fn package_owned_directory_excluded_with_row() {
                let host = based()
                    .ships("bind", &["/etc/named"])
                    .config(
                        "/etc/named/zone.conf",
                        "zone {};\n",
                        root(),
                        named("named", 25),
                        0o640,
                    )
                    .dir("/etc/named", root(), named("named", 25), 0o750)
                    .config(
                        "/etc/named/keys/k.conf",
                        "key {};\n",
                        root(),
                        named("named", 25),
                        0o640,
                    )
                    .dir("/etc/named/keys", root(), named("named", 25), 0o700)
                    .group("named", 25);
                let output = render(&host);
                let mut expected = link_refusal("/etc/named /etc/named/keys");
                expected.push(held("/etc/named", "root:named", "00750"));
                expected.extend(planned("/etc/named/keys", "root:named", "00700"));
                assert_eq!(continued(&dir_run(&output)), expected, "{output}");
                let ownership = ownership_run(&output);
                assert!(
                    ownership
                        .iter()
                        .any(|l| l.contains("chmod 00750 /etc/named")),
                    "{}",
                    ownership.join("\n")
                );
                assert_eq!(
                    certain_rows(&host),
                    vec![NoticeRow::FirstLayerDirectory {
                        path: ExportPath::parse("/etc/named").expect("path"),
                        cause: FirstLayerCause::Held(DirectoryHolder::Package {
                            package: "bind".into()
                        }),
                    }]
                );
                let audit = audit_rows(&host);
                assert!(
                    audit
                        .lines()
                        .any(|l| l.starts_with("- `/etc/named` (directory): ")
                            && l.contains("`bind`")
                            && l.contains("the package's owner and mode")
                            && l.ends_with(
                                "; if the package does not create it, the build makes it \
                                 with the image's owner and mode"
                            )),
                    "{audit}"
                );
                assert!(
                    output.contains(
                        "1 directory a deployed host does not get at the image's owner and mode"
                    ),
                    "{output}"
                );
            }

            /// A package-held directory with nothing planned below it is
            /// made at its planned owner and mode when the package did not
            /// create it, too: otherwise the `COPY` of its file would make
            /// it `0755 root:root`.
            #[test]
            fn package_owned_leaf_directory_made_only_when_missing() {
                let host = based()
                    .ships("bind", &["/etc/named"])
                    .config(
                        "/etc/named/zone.conf",
                        "zone {};\n",
                        root(),
                        named("named", 25),
                        0o640,
                    )
                    .dir("/etc/named", root(), named("named", 25), 0o750)
                    .group("named", 25);
                let output = render(&host);
                let mut expected = link_refusal("/etc/named");
                expected.push(held("/etc/named", "root:named", "00750"));
                assert_eq!(continued(&dir_run(&output)), expected, "{output}");
            }

            /// A directory the base ships keeps the base's metadata on a
            /// deployed host whatever a later layer does: not made, still
            /// set in the image, with a row.
            #[test]
            fn base_held_directory_excluded_with_row() {
                let host = based()
                    .ships("sudo", &["/etc/sudoers.d"])
                    .config(
                        "/etc/sudoers.d/ops",
                        "ops ALL=(ALL) ALL\n",
                        root(),
                        root(),
                        0o440,
                    )
                    .dir("/etc/sudoers.d", root(), root(), 0o750);
                let output = render(&host);
                assert!(!output.contains(DIRS_HEADER), "{output}");
                assert!(
                    ownership_run(&output)
                        .iter()
                        .any(|l| l.contains("chmod 00750 /etc/sudoers.d")),
                    "{output}"
                );
                assert_eq!(
                    first_layer_rows(&host),
                    vec![NoticeRow::FirstLayerDirectory {
                        path: ExportPath::parse("/etc/sudoers.d").expect("path"),
                        cause: FirstLayerCause::Held(DirectoryHolder::Base {
                            package: "sudo".into()
                        }),
                    }]
                );
                let audit = audit_rows(&host);
                assert!(
                    audit
                        .lines()
                        .any(|l| l.starts_with("- `/etc/sudoers.d` (directory): ")
                            && l.contains("`sudo`")
                            && l.contains("the base image's owner and mode")),
                    "{audit}"
                );
            }

            /// With no base package set, a directory a package the image
            /// does not install ships may be the base's: the block makes
            /// it only when missing, and a row names the package.
            #[test]
            fn unknown_base_made_when_missing_with_row() {
                let host = Host::new()
                    .ships("sudo", &["/etc/sudoers.d"])
                    .config(
                        "/etc/sudoers.d/ops",
                        "ops ALL=(ALL) ALL\n",
                        root(),
                        root(),
                        0o440,
                    )
                    .dir("/etc/sudoers.d", root(), root(), 0o750);
                let output = render(&host);
                let mut expected = link_refusal("/etc/sudoers.d");
                expected.push(ancestor("/etc"));
                expected.extend(planned("/etc/sudoers.d", "root:root", "00750"));
                assert_eq!(continued(&dir_run(&output)), expected, "{output}");
                assert_eq!(
                    first_layer_rows(&host),
                    vec![maybe_base("/etc/sudoers.d", Some("sudo"))]
                );
            }

            /// A refused directory is a `# FIXME:` in the block and is not
            /// made; nothing else names it.
            #[test]
            fn refused_directory_fixme() {
                let host = based().unmanaged("/opt/it's/x", root(), root(), 0o640).dir(
                    "/opt/it's",
                    root(),
                    root(),
                    0o700,
                );
                let output = render(&host);
                let section = &output[output.find(DIRS_HEADER).expect("the block")..];
                let section = &section[..section.find("\n\n").unwrap_or(section.len())];
                assert_eq!(
                    section
                        .lines()
                        .filter(|l| l.starts_with("# FIXME: "))
                        .collect::<Vec<_>>(),
                    vec![
                        "# FIXME: directory /opt/it''s is not made here: the path cannot be named in a build instruction, so a deployed host gets the owner and mode of the layer that first holds it"
                    ],
                    "{output}"
                );
                assert!(!section.lines().any(|l| l.starts_with("RUN ")), "{output}");
                assert!(
                    !output.lines().any(|l| !l.starts_with('#')
                        && l.contains("it's")
                        && (l.contains("mkdir") || l.contains("chmod"))),
                    "{output}"
                );
            }

            /// A local user the users block creates later is written by the
            /// number it gets there, since the name does not resolve yet.
            #[test]
            fn users_block_account_by_number() {
                let host = based()
                    .local_user("alice", 1001, 1001)
                    .delivery(LocalUserDelivery::Image)
                    .unmanaged(
                        "/opt/alice/notes",
                        named("alice", 1001),
                        named("alice", 1001),
                        0o600,
                    )
                    .dir(
                        "/opt/alice",
                        named("alice", 1001),
                        named("alice", 1001),
                        0o700,
                    );
                let output = render(&host);
                let run = dir_run(&output);
                assert!(
                    run.contains(
                        &"      mkdir /opt/alice && chown -h 1001:1001 /opt/alice && chmod 00700 /opt/alice; \\"
                    ),
                    "{}",
                    run.join("\n")
                );
                assert!(
                    ownership_run(&output)
                        .iter()
                        .any(|l| l.contains("chown -h alice:alice /opt/alice")),
                    "{output}"
                );
                assert!(certain_rows(&host).is_empty());
            }

            /// A local user the users block creates with no `-u` has no
            /// number yet: the block leaves that subject `root`, and a row
            /// says a deployed host has root for the owner.
            #[test]
            fn users_block_account_without_uid_stays_root() {
                let mut host = based()
                    .delivery(LocalUserDelivery::Image)
                    .unmanaged(
                        "/opt/bob/notes",
                        named("bob", 1002),
                        named("bob", 1002),
                        0o600,
                    )
                    .dir("/opt/bob", named("bob", 1002), named("bob", 1002), 0o700)
                    .user("bob", 1002, named("bob", 1002), "/home/bob", "/bin/bash")
                    .group("bob", 1002);
                host.snap
                    .users_groups
                    .as_mut()
                    .expect("users section")
                    .users
                    .push(json!({
                        "name": "bob", "gid": 1002,
                        "home": "/home/bob", "shell": "/bin/bash",
                        "primary_group": "bob", "group_gids": {"bob": 1002},
                        "supplementary_groups": []
                    }));
                let output = render(&host);
                let run = dir_run(&output);
                assert!(
                    run.contains(
                        &"      mkdir /opt/bob && chown -h root:1002 /opt/bob && chmod 00700 /opt/bob; \\"
                    ),
                    "{}",
                    run.join("\n")
                );
                assert_eq!(
                    certain_rows(&host),
                    vec![NoticeRow::FirstLayerDirectory {
                        path: ExportPath::parse("/opt/bob").expect("path"),
                        cause: FirstLayerCause::LateAccount {
                            namespace: Namespace::User,
                            name: name("bob"),
                        },
                    }]
                );
                let audit = audit_rows(&host);
                assert!(
                    audit
                        .lines()
                        .any(|l| l.starts_with("- `/opt/bob` (directory): ")
                            && l.contains("a deployed host has root for its owner")),
                    "{audit}"
                );
            }
        }
    }
}

/// § 5.6: `/var` directory lines in `migrated-var.conf`, written from the
/// ownership plan's `var_lines`.
#[cfg(test)]
mod var_line_tests {
    use super::*;
    use crate::render::ownership::{FallbackCause, Namespace, NoticeRow, OwnershipPlan};
    use crate::render::safety::AccountName;
    use inspectah_core::types::ownership::{
        AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership,
        OwnershipSection, UserLookup,
    };
    use inspectah_core::types::storage::{StorageSection, VarDirBacking, VarDirectory};
    use inspectah_core::types::users::UserGroupSection;

    fn name(s: &str) -> AccountName {
        AccountName::parse(s).expect("valid account name")
    }

    fn named(s: &str, id: u32) -> AccountRef {
        AccountRef::Named { name: name(s), id }
    }

    fn recorded(owner: &str, id: u32, bits: u16) -> Ownership {
        Ownership::Recorded {
            owner: named(owner, id),
            group: named(owner, id),
            mode: Mode::new(bits).expect("valid mode"),
        }
    }

    fn unknown() -> Ownership {
        Ownership::Unknown {
            reason: "stat failed".into(),
        }
    }

    /// A host whose `/var` directories are all unbacked, so the export
    /// provisions each one.
    struct Host {
        snap: InspectionSnapshot,
    }

    impl Host {
        fn new() -> Self {
            let mut snap = InspectionSnapshot::new();
            snap.ownership = Some(OwnershipSection::default());
            snap.users_groups = Some(UserGroupSection::default());
            snap.storage = Some(StorageSection::default());
            Self { snap }
        }

        fn section(&mut self) -> &mut OwnershipSection {
            self.snap.ownership.as_mut().expect("ownership section")
        }

        /// A user and its same-named primary group, from `source`.
        fn account(mut self, user: &str, id: u32, source: AccountSource) -> Self {
            self.section().users.insert(
                name(user),
                UserLookup::Found(HostUser {
                    uid: id,
                    primary_group: named(user, id),
                    home: "/".into(),
                    shell: "/sbin/nologin".into(),
                    source,
                    declared_by: None,
                }),
            );
            self.section().groups.insert(
                name(user),
                GroupLookup::Found(HostGroup {
                    gid: id,
                    source,
                    declared_by: None,
                }),
            );
            self
        }

        /// A local user the users section lists, delivered by provisioning.
        fn local_user(mut self, user: &str, id: u32) -> Self {
            self.snap
                .users_groups
                .as_mut()
                .expect("users section")
                .users
                .push(serde_json::json!({
                    "name": user, "uid": id, "gid": id,
                    "home": format!("/home/{user}"), "shell": "/bin/bash",
                    "primary_group": user, "group_gids": {user: id},
                    "supplementary_groups": []
                }));
            self.account(user, id, AccountSource::LocalFiles)
        }

        fn var(mut self, path: &str, ownership: Ownership) -> Self {
            self.snap
                .storage
                .as_mut()
                .expect("storage section")
                .var_directories
                .push(VarDirectory {
                    path: path.into(),
                    backing: Some(VarDirBacking::Unbacked),
                    ownership,
                });
            self
        }

        /// A directory whose creator the export can neither place nor
        /// rule out: no base set is known for its package.
        fn unresolved(mut self, path: &str, ownership: Ownership) -> Self {
            self.snap
                .storage
                .as_mut()
                .expect("storage section")
                .var_directories
                .push(VarDirectory {
                    path: path.into(),
                    backing: Some(VarDirBacking::RpmOwned {
                        package: "vendor-dirs".into(),
                    }),
                    ownership,
                });
            self
        }

        fn conf(&self) -> String {
            render_tmpfiles_conf(&self.snap, &Default::default()).expect("the fragment has lines")
        }

        fn render(&self) -> String {
            render_containerfile(&self.snap, None, None)
        }

        fn plan(&self) -> OwnershipPlan {
            OwnershipPlan::from_snapshot(&self.snap, &Default::default())
        }
    }

    /// T10 (render half): a kept parent's line comes before its leaf's,
    /// whatever order the scan listed them in, across more than one base.
    #[test]
    fn t10_parent_line_first() {
        let host = Host::new()
            .account("postgres", 26, AccountSource::LocalFiles)
            .account("appsvc", 985, AccountSource::LocalFiles)
            .var("/var/lib/pgsql/data", recorded("postgres", 26, 0o700))
            .var("/var/cache/app", recorded("appsvc", 985, 0o750))
            .var("/var/lib/pgsql", recorded("postgres", 26, 0o700))
            .var("/var/lib/app", recorded("appsvc", 985, 0o750));
        assert_eq!(
            host.conf(),
            "d /var/cache/app 0750 appsvc appsvc -\n\
             d /var/lib/app 0750 appsvc appsvc -\n\
             d /var/lib/pgsql 0700 postgres postgres -\n\
             d /var/lib/pgsql/data 0700 postgres postgres -\n"
        );
    }

    /// T18: a recorded line names its accounts; an `Unknown` directory
    /// gets a create-only line and a row, never a `RUN mkdir`.
    #[test]
    fn t18_lines() {
        let host = Host::new()
            .account("appsvc", 985, AccountSource::LocalFiles)
            .var("/var/lib/unread", unknown())
            .var("/var/lib/app", recorded("appsvc", 985, 0o750));
        assert_eq!(
            host.conf(),
            "d /var/lib/app 0750 appsvc appsvc -\n\
             d /var/lib/unread :0700 :root :root -\n"
        );
        let rows = host.plan().rows;
        for namespace in [Namespace::User, Namespace::Group] {
            assert!(
                rows.contains(&NoticeRow::VarFallback {
                    path: "/var/lib/unread".into(),
                    namespace,
                    cause: FallbackCause::StatFailed,
                }),
                "no {namespace:?} fallback row: {rows:?}"
            );
        }
        let output = host.render();
        assert!(!output.contains("RUN mkdir"), "{output}");
        assert!(
            output.contains(
                "COPY config/usr/lib/tmpfiles.d/migrated-var.conf /usr/lib/tmpfiles.d/migrated-var.conf"
            ),
            "{output}"
        );
    }

    /// T26 (`/var` half): a directory account's line is numeric; a
    /// provisioned local account's line names it.
    #[test]
    fn t26_directory_account_numeric() {
        let host = Host::new()
            .account("jdoe", 1_234_567, AccountSource::Directory)
            .local_user("appuser", 1001)
            .var("/var/lib/dirsvc", recorded("jdoe", 1_234_567, 0o750))
            .var("/var/lib/appuser", recorded("appuser", 1001, 0o750));
        assert_eq!(
            host.conf(),
            "d /var/lib/appuser 0750 appuser appuser -\n\
             d /var/lib/dirsvc 0750 1234567 1234567 -\n"
        );
    }

    /// Ruling 2 with T10: an `Unknown` kept parent listed after its leaf
    /// still comes first, both lines create-only, each with fallback
    /// rows, and nothing becomes a `RUN mkdir`.
    #[test]
    fn unknown_parent_and_leaf_parent_first() {
        let host = Host::new()
            .var("/var/lib/pgsql/data", unknown())
            .var("/var/lib/pgsql", unknown());
        assert_eq!(
            host.conf(),
            "d /var/lib/pgsql :0700 :root :root -\n\
             d /var/lib/pgsql/data :0700 :root :root -\n"
        );
        let rows = host.plan().rows;
        for path in ["/var/lib/pgsql", "/var/lib/pgsql/data"] {
            for namespace in [Namespace::User, Namespace::Group] {
                assert!(
                    rows.contains(&NoticeRow::VarFallback {
                        path: path.into(),
                        namespace,
                        cause: FallbackCause::StatFailed,
                    }),
                    "no {namespace:?} row for {path}: {rows:?}"
                );
            }
        }
        let output = host.render();
        assert!(!output.contains("RUN mkdir"), "{output}");
    }

    /// An advisory line takes its fields from the plan like an active
    /// one: a system account by name, a directory account by number, and
    /// a group that falls back loses its group bits. It is commented in
    /// both artifacts and plans no account.
    #[test]
    fn advisory_lines_share_the_plan() {
        let host = Host::new()
            .account("appsvc", 985, AccountSource::LocalFiles)
            .account("jdoe", 1_234_567, AccountSource::Directory)
            .unresolved("/var/lib/dirsvc", recorded("jdoe", 1_234_567, 0o750))
            .unresolved("/var/lib/app", recorded("appsvc", 985, 0o750))
            .unresolved(
                "/var/lib/grp",
                Ownership::Recorded {
                    owner: named("appsvc", 985),
                    group: named("nobody-here", 4242),
                    mode: Mode::new(0o755).expect("valid mode"),
                },
            );
        let commented: Vec<String> = host
            .conf()
            .lines()
            .filter(|l| l.starts_with("#d "))
            .map(String::from)
            .collect();
        assert_eq!(
            commented,
            vec![
                "#d /var/lib/app 0750 appsvc appsvc -",
                "#d /var/lib/dirsvc 0750 1234567 1234567 -",
                "#d /var/lib/grp 0705 appsvc root -",
            ]
        );
        let output = host.render();
        assert!(
            !output.lines().any(|l| l.starts_with("d ")),
            "an advisory line is never active: {output}"
        );
        let plan = host.plan();
        assert!(plan.create.is_empty(), "{:?}", plan.create);
        assert!(plan.guards.is_empty(), "{:?}", plan.guards);
    }
}
