//! `inspectah scan` subcommand.
//!
//! Wires the full pipeline: detect source system -> resolve target image ->
//! extract baseline -> collect (all inspectors) -> validate -> redact ->
//! render_all -> create_tarball.
//!
//! With `--inspect-only`, writes the JSON snapshot and exits without producing
//! a tarball or rendered artifacts.

use anyhow::{Context, Result};
use clap::{ArgAction, Args};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::progress::receipt::{ScanEndState, ScanFinalize, VersionChangeSummary};
use crate::progress::{TerminalProgress, detect_mode, use_color};
use inspectah_collect::accounts::index_host_accounts;
use inspectah_collect::baseline::ExtractedBaseline;
use inspectah_collect::executor::real::RealExecutor;
use inspectah_collect::executor::rpmdb_guard::RpmDbGuard;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::containers::ContainersInspector;
use inspectah_collect::inspectors::kernelboot::KernelbootInspector;
use inspectah_collect::inspectors::network::NetworkInspector;
use inspectah_collect::inspectors::nonrpm::{
    NonRpmInspector, default_scan_roots, scan_unmanaged_files,
};
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::scheduled::ScheduledTasksInspector;
use inspectah_collect::inspectors::selinux::SelinuxInspector;
use inspectah_collect::inspectors::storage::StorageInspector;
use inspectah_collect::inspectors::subscription::SubscriptionInspector;
use inspectah_collect::inspectors::units::UnitsInspector;
use inspectah_collect::inspectors::users::{
    NON_SYSTEM_UID_MAX, NON_SYSTEM_UID_MIN, UserGroupOptions, UsersGroupsInspector,
};
use inspectah_core::baseline::{
    BaselineData, NormalizedImageRef, ResolutionError, ScanRefusal, TargetImageIdentity,
    UblueMetadata, check_source_release, check_target_ref, check_target_release,
    normalize_image_ref, resolve_base_image,
};
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::traits::executor::Executor;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::traits::progress::ProgressSink;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::completeness::Completeness;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::archive::{ArchiveLimits, LimitAt, LimitKind};
use inspectah_pipeline::collect::{collect_shared, finish_ownership};
use inspectah_pipeline::orchestrate::finish_scan;
use inspectah_pipeline::redaction::engine::{
    RedactOptions, drop_rows_of_withheld_files, redact, redact_unmanaged_link_targets,
};
use inspectah_pipeline::redaction::in_place::{list_link_targets, secrets_in_place};
use inspectah_pipeline::render;
use inspectah_pipeline::render::baseline_fmt;
use inspectah_pipeline::render::findings::InPlaceCounts;
use inspectah_pipeline::render::not_carried::not_carried_notice;
use inspectah_pipeline::render::sensitivity::{export_stem, unmarked_name_line};
use inspectah_pipeline::render::tarball::{PackError, create_tarball, get_output_stamp};
use inspectah_pipeline::validate::validate;

use super::pull_progress;

/// Maps snapshot completeness to process exit semantics.
/// Exit codes reflect report trustworthiness, not scan perfection.
pub enum ScanOutcome {
    /// Exit 0 — report is trustworthy.
    Clean,
    /// Exit 0 — report is trustworthy but has caveats.
    Degraded,
    /// Exit 2 — report has blind spots (inspector failed).
    Incomplete,
    /// Exit 130 — user interrupted with SIGINT.
    Interrupted,
}

impl ScanOutcome {
    fn from_completeness(completeness: &Completeness) -> Self {
        match completeness {
            Completeness::Complete => ScanOutcome::Clean,
            Completeness::Partial { .. } => ScanOutcome::Degraded,
            Completeness::Incomplete { .. } => ScanOutcome::Incomplete,
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            ScanOutcome::Clean | ScanOutcome::Degraded => 0,
            ScanOutcome::Incomplete => 2,
            ScanOutcome::Interrupted => 130,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PreserveItem {
    #[value(name = "password-hashes")]
    PasswordHashes,
    #[value(name = "ssh-keys")]
    SshKeys,
    #[value(name = "subscription")]
    Subscription,
    #[value(name = "all")]
    All,
}

impl PreserveItem {
    /// Expand `All` into concrete variants. `All` itself is consumed — it never
    /// appears in the returned vec.
    pub fn expand(items: &[PreserveItem]) -> Vec<PreserveItem> {
        let mut result = Vec::new();
        let has_all = items.iter().any(|i| matches!(i, PreserveItem::All));
        if has_all {
            result.push(PreserveItem::PasswordHashes);
            result.push(PreserveItem::SshKeys);
            result.push(PreserveItem::Subscription);
        } else {
            for item in items {
                if !result.contains(item) {
                    result.push(*item);
                }
            }
        }
        result
    }
}

#[derive(Args)]
pub struct ScanArgs {
    /// Write JSON snapshot only, skip tarball/artifact generation
    #[arg(long)]
    pub inspect_only: bool,

    /// Output file path (tarball) or directory (with --inspect-only)
    #[arg(long, short)]
    pub output: Option<PathBuf>,

    /// Target base image for cross-distro conversion (e.g., registry.redhat.io/rhel9/rhel-bootc:9.6)
    #[arg(long)]
    pub base_image: Option<String>,

    /// Preserve sensitive data in the snapshot
    #[arg(long, value_delimiter = ',', value_name = "ITEM")]
    pub preserve: Vec<PreserveItem>,

    /// Skip the redaction phase — secrets remain unmasked in output
    #[arg(long)]
    pub no_redaction: bool,

    /// Acknowledge sensitive data in the snapshot (required with --preserve or --no-redaction)
    #[arg(long = "ack-sensitive", visible_alias = "acknowledge-sensitive")]
    pub ack_sensitive: bool,

    /// Progress display mode: pretty (default TTY), flat (non-TTY/CI)
    #[arg(long, value_name = "MODE")]
    pub progress: Option<crate::progress::ProgressMode>,

    /// Show sub-step detail for all inspectors, including fast ones
    #[arg(long, short, conflicts_with = "quiet")]
    pub verbose: bool,

    /// Suppress the scan progress checklist (completion summary still prints)
    #[arg(long, short, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Catalog and bundle unmanaged files from /opt, /srv, /usr/local.
    /// Prompts with total size before bundling (suppressed by -y/--yes).
    #[arg(long)]
    pub include_unmanaged: bool,

    /// Exclude specific paths from unmanaged file collection (repeatable)
    #[arg(long = "exclude-path", value_name = "PATH")]
    pub exclude_path: Vec<String>,

    /// Scan home directories for non-RPM software.
    /// Value: 'all' for users with UID 1000 through 59999, or a comma-separated list of usernames.
    /// A home of / is not scanned.
    #[arg(long, value_name = "all|USER,...")]
    pub scan_home: Option<String>,

    /// Add extra scan paths for non-RPM software detection (repeatable)
    #[arg(long, value_name = "PATH", action = ArgAction::Append)]
    pub scan_path: Vec<String>,
}

/// Detect the source system by reading /etc/os-release.
fn detect_source_system(
    executor: &dyn inspectah_core::traits::executor::Executor,
) -> Result<SourceSystem> {
    let os_release_content = executor
        .read_file(std::path::Path::new("/etc/os-release"))
        .context("failed to read /etc/os-release")?;
    let os_release = OsRelease::parse(&os_release_content);

    // Phase 1: only package-based systems. bootc/rpm-ostree detection is Phase 2.
    Ok(SourceSystem::PackageBased { os_release })
}

/// Get hostname for tarball naming.
fn get_hostname(executor: &dyn inspectah_core::traits::executor::Executor) -> String {
    let result = executor.run("hostname", &[]);
    let hostname = result.stdout.trim().to_string();
    if hostname.is_empty() {
        "unknown".to_string()
    } else {
        hostname
    }
}

fn validate_sensitivity_flags(args: &ScanArgs) -> Result<()> {
    let has_preserve = !args.preserve.is_empty();
    let has_no_redaction = args.no_redaction;

    if (has_preserve || has_no_redaction) && !args.ack_sensitive {
        let msg = match (has_preserve, has_no_redaction) {
            (true, true) => {
                "--preserve and --no-redaction require --ack-sensitive to acknowledge sensitive data in the snapshot"
            }
            (true, false) => {
                "--preserve requires --ack-sensitive to acknowledge sensitive data in the snapshot"
            }
            (false, true) => {
                "--no-redaction requires --ack-sensitive to acknowledge unredacted secrets in the snapshot"
            }
            (false, false) => unreachable!(),
        };
        anyhow::bail!(msg);
    }
    Ok(())
}

/// Why a user-supplied path cannot be a scan root.
#[derive(Debug, PartialEq, Eq)]
enum RootRejection {
    /// The path does not start with `/`.
    Relative,
    /// The path has a `..` segment.
    ParentSegment,
}

/// Lexically normalize a user-supplied scan root.
///
/// Collapses repeated slashes and drops `.` segments and trailing slashes, so
/// `/srv//app/./` becomes `/srv/app` and `/.` becomes `/`. The filesystem is
/// not consulted: the scan may target a mounted root, so canonicalizing here
/// would resolve symlinks on the wrong host. For the same reason a `..`
/// segment is refused rather than resolved, since `a/..` is not `.` when `a`
/// is a symlink.
fn normalize_scan_root(path: &str) -> Result<String, RootRejection> {
    if !path.starts_with('/') {
        return Err(RootRejection::Relative);
    }
    let mut segments = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => return Err(RootRejection::ParentSegment),
            name => segments.push(name),
        }
    }
    Ok(format!("/{}", segments.join("/")))
}

/// Turn a passwd home field into a scan root, or `None` when it cannot be one.
///
/// The home is normalized by [`normalize_scan_root`]. A home that is or
/// normalizes to `/`, an empty home, a relative home, and a home with a `..`
/// segment are rejected: `nobody`'s home is `/`, and adding it would walk the
/// whole filesystem.
fn home_scan_root(home: &str) -> Option<String> {
    normalize_scan_root(home).ok().filter(|root| root != "/")
}

/// Resolve home directory users from a `--scan-home` spec.
///
/// Returns `(username, home_dir)` pairs, with `home_dir` normalized by
/// [`home_scan_root`]; users whose home cannot be a scan root are dropped.
/// When `spec` is `"all"`, discovers users in the regular UID range
/// (`NON_SYSTEM_UID_MIN..NON_SYSTEM_UID_MAX`) via `getent passwd`. When a
/// comma-separated list, looks up each user individually (any UID is included
/// when explicitly named).
fn resolve_home_users(
    exec: &dyn inspectah_core::traits::executor::Executor,
    spec: &str,
) -> Vec<(String, String)> {
    let mut users = Vec::new();
    if spec == "all" {
        let result = exec.run("getent", &["passwd"]);
        if result.exit_code == 0 {
            for line in result.stdout.lines() {
                let fields: Vec<&str> = line.split(':').collect();
                if fields.len() >= 6 {
                    let uid: u32 = fields[2].parse().unwrap_or(0);
                    if !(NON_SYSTEM_UID_MIN..NON_SYSTEM_UID_MAX).contains(&uid) {
                        continue;
                    }
                    match home_scan_root(fields[5]) {
                        Some(home) => users.push((fields[0].to_string(), home)),
                        None => eprintln!(
                            "Warning: user '{}' has home '{}', which cannot be a scan root, skipping",
                            fields[0], fields[5]
                        ),
                    }
                }
            }
        }
    } else {
        for username in spec.split(',') {
            let username = username.trim();
            if username.is_empty() {
                continue;
            }
            let result = exec.run("getent", &["passwd", username]);
            if result.exit_code == 0 {
                let fields: Vec<&str> = result.stdout.trim().split(':').collect();
                if fields.len() >= 6 {
                    match home_scan_root(fields[5]) {
                        Some(home) => users.push((fields[0].to_string(), home)),
                        None => eprintln!(
                            "Warning: user '{}' has home '{}', which cannot be a scan root, skipping",
                            fields[0], fields[5]
                        ),
                    }
                }
            } else {
                eprintln!("Warning: user '{}' not found, skipping", username);
            }
        }
    }
    users
}

/// Build the effective scan root list from defaults + CLI flags.
///
/// Returns `(effective_roots, home_users, extra_paths)`. All stderr
/// messages (warnings, progress) go through `eprintln!` to preserve
/// the `--inspect-only` stdout purity contract.
fn build_scan_roots(
    args: &ScanArgs,
    exec: &dyn inspectah_core::traits::executor::Executor,
) -> Result<(Vec<String>, Vec<String>, Vec<String>)> {
    let mut roots = default_scan_roots();
    let mut home_users = Vec::new();
    let mut extra_paths = Vec::new();

    // --scan-home
    if let Some(ref home_arg) = args.scan_home {
        if home_arg.is_empty() {
            anyhow::bail!("--scan-home requires 'all' or a comma-separated user list");
        }
        let users = resolve_home_users(exec, home_arg);
        // Preserve the "all" sentinel so downstream consumers know the full
        // scan was requested, not a specific user list.
        if home_arg == "all" {
            home_users = vec!["all".to_string()];
        } else {
            home_users = users.iter().map(|(u, _)| u.clone()).collect();
        }
        for (_, home_dir) in &users {
            let home_path = Path::new(home_dir);
            if !roots.iter().any(|r| home_path.starts_with(r.as_str())) {
                roots.push(home_dir.clone());
            }
        }
        if !users.is_empty() {
            eprintln!("  Scan home: {} user(s) added", users.len(),);
        }
    }

    // --scan-path (with validation)
    for raw_path in &args.scan_path {
        let path = match normalize_scan_root(raw_path) {
            Ok(path) => path,
            Err(RootRejection::Relative) => {
                eprintln!(
                    "Warning: --scan-path requires absolute paths, skipping '{}'",
                    raw_path
                );
                continue;
            }
            Err(RootRejection::ParentSegment) => {
                eprintln!(
                    "Warning: --scan-path '{}' contains '..', skipping; give the path without it",
                    raw_path
                );
                continue;
            }
        };

        // Warn on broad paths (fewer than 2 meaningful path segments).
        let normal_components = std::path::Path::new(&path)
            .components()
            .filter(|c| matches!(c, std::path::Component::Normal(_)))
            .count();
        if normal_components < 2 {
            eprintln!(
                "Warning: --scan-path '{}' is very broad. Consider a more specific path",
                path,
            );
        }

        // Check existence via executor (works in container context).
        if !exec.file_exists(std::path::Path::new(&path)) {
            eprintln!("Warning: --scan-path '{}' does not exist, skipping", path);
            continue;
        }

        extra_paths.push(path.clone());
        let scan_path = Path::new(&path);
        if !roots.iter().any(|r| scan_path.starts_with(r.as_str())) {
            roots.push(path.clone());
        }
    }

    Ok((roots, home_users, extra_paths))
}

/// Wraps `host` in the machine-state read gate, or refuses with the
/// gap's message when the gate's inventory could not list every
/// machine-state file: it could not then recognize a hard link or bind
/// mount of one it missed, so the scan does not run on it.
fn open_gate(
    host: &dyn inspectah_core::traits::executor::HostRead,
) -> Result<inspectah_core::machine_state::ScreenedExecutor<'_>> {
    let gate = inspectah_core::machine_state::ScreenedExecutor::new(host);
    if let Some(gap) = gate.gap() {
        anyhow::bail!("{gap}");
    }
    Ok(gate)
}

/// Print a release refusal's catalog sentence and exit 1, as a target that
/// cannot be resolved does.
fn refuse_scan(refusal: &inspectah_core::baseline::ScanRefusal) -> ! {
    eprint!("{}", super::pull_failure::format_scan_refusal(refusal));
    std::process::exit(1);
}

/// What steps 1 to 3 of a scan hand to collection.
struct PreparedBaseline {
    source: SourceSystem,
    target_image: TargetImageIdentity,
    baseline: BaselineData,
    warnings: Vec<inspectah_core::types::warnings::Warning>,
}

/// Why a scan stops before collection.
#[derive(Debug)]
enum BaselineStop {
    /// A release check refused the host or its target.
    Refused(ScanRefusal),
    /// No base image could be named for the host.
    Unresolved(ResolutionError),
    /// Reading the host or naming the image failed.
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for BaselineStop {
    fn from(e: anyhow::Error) -> Self {
        Self::Failed(e)
    }
}

/// Steps 1 to 3 of a scan: detect the source, resolve the target image
/// and extract its baseline through `pull`. Each release check runs before
/// the step it protects: the source's before anything is resolved, so a
/// release with no bootc base pulls nothing and a `--base-image` does not
/// get around it; a reference's before the pull; the base's own
/// os-release before collection.
fn prepare_baseline(
    executor: &dyn Executor,
    base_image: Option<&str>,
    pull: &mut dyn FnMut(&NormalizedImageRef) -> ExtractedBaseline,
) -> std::result::Result<PreparedBaseline, BaselineStop> {
    eprintln!("Detecting source system...");
    let source = detect_source_system(executor).context("source system detection failed")?;
    let pretty = &source.os_release().pretty_name;
    if !pretty.is_empty() {
        eprintln!("  {pretty}");
    }
    check_source_release(source.os_release()).map_err(BaselineStop::Refused)?;

    eprintln!("Resolving target image...");
    let ublue_metadata = read_ublue_metadata(executor)?;
    let bootc_ref = read_bootc_status_ref(executor);
    let resolution = resolve_base_image(
        source.os_release(),
        ublue_metadata.as_ref(),
        bootc_ref.as_deref(),
        base_image,
    )
    .map_err(BaselineStop::Unresolved)?;
    let norm =
        normalize_image_ref(&resolution.image_ref).context("image ref normalization failed")?;
    eprintln!("  {} ({:?})", norm.as_str(), resolution.strategy);
    // A reference that names its release is checked before the pull; any
    // other waits for the base's own os-release.
    check_target_ref(source.os_release(), norm.as_str()).map_err(BaselineStop::Refused)?;

    let extracted = pull(&norm);
    check_target_release(source.os_release(), norm.as_str(), &extracted.data.release)
        .map_err(BaselineStop::Refused)?;
    eprintln!(
        "  Baseline extracted: {} packages",
        extracted.data.packages.len()
    );
    eprintln!(
        "  Resolved via: {}",
        baseline_fmt::strategy_label(&resolution.strategy)
    );
    Ok(PreparedBaseline {
        source,
        target_image: TargetImageIdentity {
            image_ref: norm.as_str().to_string(),
            strategy: resolution.strategy,
        },
        baseline: extracted.data,
        warnings: extracted.warnings,
    })
}

pub fn run_scan(args: &ScanArgs, assume_yes: bool) -> Result<ScanOutcome> {
    // Require root: scanning reads system state that needs elevated privileges.
    // SAFETY: geteuid() is a simple syscall with no preconditions or invariants.
    let euid = unsafe { libc::geteuid() };
    if euid != 0 {
        eprintln!("Error: inspectah scan requires root privileges.");
        eprintln!("Run with: sudo inspectah scan [options]");
        std::process::exit(1);
    }

    validate_sensitivity_flags(args)?;

    let preserved = PreserveItem::expand(&args.preserve);
    let has_password_hashes = preserved.contains(&PreserveItem::PasswordHashes);
    let has_ssh_keys = preserved.contains(&PreserveItem::SshKeys);
    let has_subscription = preserved.contains(&PreserveItem::Subscription);

    // The only production executor, wrapped at once: every host read the
    // scan makes goes through the machine-state read gate, and no command
    // that would create a missing rpm database runs.
    let real_executor = RealExecutor::new();
    let rpmdb = RpmDbGuard::new(&real_executor);
    if let Some(blocked) = rpmdb.blocked() {
        eprintln!("Warning: {blocked}; no rpm or dnf command will run.");
    }
    let executor = open_gate(&rpmdb)?;

    // Build effective scan roots from defaults + CLI flags.
    let (effective_roots, home_users, extra_paths) =
        build_scan_roots(args, &executor).context("scan root construction failed")?;

    // Resolve rendering mode early — governs both pull viewport and scan progress.
    // Priority: CLI flag > INSPECTAH_PROGRESS env > TTY auto-detect.
    let mode = detect_mode(args.progress.as_ref());

    // Steps 1 to 3: detect the source, resolve the target image and
    // extract its baseline. The pull shows its progress here.
    let mut pull = |norm: &NormalizedImageRef| -> ExtractedBaseline {
        eprintln!("Preparing baseline image {}...", norm.as_str());

        let use_viewport = mode == crate::progress::Mode::Pretty;
        let mut collected_lines: Vec<String> = Vec::new();

        let extracted = if use_viewport {
            // TTY: viewport rendering
            let (term_width, term_height) = terminal_size::terminal_size()
                .map(|(w, h)| (w.0 as usize, h.0 as usize))
                .unwrap_or((80, 24));

            if term_width >= pull_progress::MIN_VIEWPORT_WIDTH {
                let content_width = pull_progress::viewport_content_width(term_width);
                let viewport_lines = pull_progress::viewport_height(term_height);
                let mut ring: Vec<String> = (0..viewport_lines).map(|_| String::new()).collect();
                let mut ring_pos: usize = 0;

                let result = {
                    let mut stderr_out = std::io::stderr().lock();
                    let mut callback = pull_progress::tty_viewport_callback(
                        &mut collected_lines,
                        &mut ring,
                        &mut ring_pos,
                        content_width,
                        &mut stderr_out,
                    );
                    inspectah_collect::baseline::extract_baseline(&executor, norm, &mut callback)
                };
                match result {
                    Ok(extracted) => {
                        // Only clear viewport if lines were actually rendered.
                        if ring_pos > 0 {
                            pull_progress::viewport_cleanup(viewport_lines);
                        }
                        extracted
                    }
                    Err(e) => {
                        if ring_pos > 0 {
                            pull_progress::viewport_cleanup(viewport_lines);
                        }
                        let stderr_combined = collected_lines.join("\n");
                        let msg = super::pull_failure::format_baseline_error(
                            &e,
                            norm.as_str(),
                            &stderr_combined,
                        );
                        eprint!("{msg}");
                        std::process::exit(3);
                    }
                }
            } else {
                // Narrow terminal — fall back to non-TTY
                let result = {
                    let mut stderr_out = std::io::stderr().lock();
                    let mut callback =
                        pull_progress::non_tty_callback(&mut collected_lines, &mut stderr_out);
                    inspectah_collect::baseline::extract_baseline(&executor, norm, &mut callback)
                };
                match result {
                    Ok(extracted) => extracted,
                    Err(e) => {
                        let stderr_combined = collected_lines.join("\n");
                        let msg = super::pull_failure::format_baseline_error(
                            &e,
                            norm.as_str(),
                            &stderr_combined,
                        );
                        eprint!("{msg}");
                        std::process::exit(3);
                    }
                }
            }
        } else {
            // Non-TTY: prefixed passthrough
            let result = {
                let mut stderr_out = std::io::stderr().lock();
                let mut callback =
                    pull_progress::non_tty_callback(&mut collected_lines, &mut stderr_out);
                inspectah_collect::baseline::extract_baseline(&executor, norm, &mut callback)
            };
            match result {
                Ok(extracted) => extracted,
                Err(e) => {
                    let stderr_combined = collected_lines.join("\n");
                    let msg = super::pull_failure::format_baseline_error(
                        &e,
                        norm.as_str(),
                        &stderr_combined,
                    );
                    eprint!("{msg}");
                    std::process::exit(3);
                }
            }
        };

        // Summary line: says whether the image was pulled or used from
        // local storage, so a stored copy is not reported as a pull.
        let blob_count = pull_progress::count_completed_blobs(&collected_lines);
        eprintln!(
            "{}",
            pull_progress::baseline_summary_line(
                norm.as_str(),
                &extracted.data.image_digest,
                extracted.source,
                blob_count,
            )
        );
        extracted
    };
    let prepared = match prepare_baseline(&executor, args.base_image.as_deref(), &mut pull) {
        Ok(prepared) => prepared,
        Err(BaselineStop::Refused(refusal)) => refuse_scan(&refusal),
        Err(BaselineStop::Unresolved(e)) => {
            let msg = super::pull_failure::format_resolution_error(&e.to_string());
            eprint!("{msg}");
            std::process::exit(1);
        }
        Err(BaselineStop::Failed(e)) => return Err(e),
    };
    let source = prepared.source;
    let target_image = prepared.target_image;
    let baseline_data = prepared.baseline;
    let baseline_warnings = prepared.warnings;

    // Step 4: Collect — run all inspectors
    let hostname = get_hostname(&executor);
    eprintln!("Inspecting host {hostname}...");

    // Build UserGroupOptions from CLI flags
    let user_group_options = UserGroupOptions {
        strategy_override: None,
        preserve_password_hashes: has_password_hashes,
        preserve_ssh_keys: has_ssh_keys,
    };

    let mut inspectors: Vec<Box<dyn Inspector>> = vec![
        Box::new(RpmInspector::new()),
        Box::new(UnitsInspector::new()),
        Box::new(StorageInspector::new()),
        Box::new(KernelbootInspector::new()),
        Box::new(NetworkInspector::new()),
        Box::new(ContainersInspector::new()),
        Box::new(UsersGroupsInspector::with_options(user_group_options)),
        Box::new(ScheduledTasksInspector::new()),
        Box::new(ConfigInspector::new()),
        Box::new(SelinuxInspector::new()),
        Box::new(NonRpmInspector::with_roots(effective_roots.clone())),
    ];

    // Add SubscriptionInspector when subscription is preserved
    if has_subscription {
        inspectors.push(Box::new(SubscriptionInspector::new()));
    }

    let verbosity = if args.quiet {
        crate::progress::Verbosity::Quiet
    } else if args.verbose {
        crate::progress::Verbosity::Verbose
    } else {
        crate::progress::Verbosity::Normal
    };

    let color = use_color();
    let progress = TerminalProgress::new(mode, color, verbosity, has_subscription);
    let scan_start = std::time::Instant::now();

    // Install SIGINT handler so Ctrl-C exits cleanly with code 130.
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancelled_hook = cancelled.clone();
    ctrlc::set_handler(move || {
        cancelled_hook.store(true, Ordering::SeqCst);
    })
    .expect("failed to install SIGINT handler");

    // One account index and one ownership recorder for the whole scan:
    // the inspectors and the unmanaged walk below record into the same
    // recorder, finished once after both.
    let accounts = index_host_accounts(&executor);
    let ownership = OwnershipRecorder::new();
    let collected = collect_shared(
        &source,
        &executor,
        &inspectors,
        &target_image,
        &baseline_data,
        &progress,
        &cancelled,
        &accounts,
        &ownership,
    );

    // SIGINT: stop the spinner, reconcile unfinished inspectors, finalize.
    if cancelled.load(Ordering::SeqCst) {
        progress.cancel();

        // The renderer is the authoritative outcome ledger.
        // Synthesize Interrupted events for any inspector that didn't finish.
        let finished = progress.finished_inspectors();
        let active_order = crate::progress::display::active_display_order(has_subscription);

        for (id, _name) in active_order {
            if !finished.contains(id) {
                progress.emit(
                    inspectah_core::types::progress::ProgressEvent::InspectorFinished {
                        id: *id,
                        outcome: inspectah_core::types::progress::InspectorOutcome::Interrupted,
                    },
                );
            }
        }

        let end_state = ScanEndState::Interrupted {
            completed: finished.len(),
            total: active_order.len(),
        };
        progress.finalize(ScanFinalize {
            elapsed: scan_start.elapsed(),
            end_state: end_state.clone(),
            version_changes: None,
        });
        if verbosity == crate::progress::Verbosity::Quiet {
            print_quiet_footer(scan_start.elapsed(), &end_state, None);
        }

        return Ok(ScanOutcome::Interrupted);
    }

    // Derive exit outcome from collection completeness
    let outcome = ScanOutcome::from_completeness(&collected.state.snapshot.completeness);

    // Step 5: Validate
    let validated = validate(collected).context("snapshot validation failed")?;

    // Step 6: Redact
    let mut snapshot = validated.state.snapshot;

    snapshot.warnings.extend(baseline_warnings);
    snapshot.warnings.extend(rpmdb.warning());
    // Set sensitivity metadata from CLI flags
    snapshot.sensitive_snapshot =
        has_password_hashes || has_ssh_keys || has_subscription || args.no_redaction;
    snapshot.preserved_credentials = has_password_hashes;
    snapshot.preserved_ssh_keys = has_ssh_keys;
    snapshot.preserved_subscription = has_subscription;

    // Persist scan scope in snapshot meta for downstream consumers.
    snapshot.meta.insert(
        "scan_roots".into(),
        serde_json::to_value(&effective_roots).unwrap(),
    );
    snapshot.meta.insert(
        "scan_home_users".into(),
        serde_json::to_value(&home_users).unwrap(),
    );
    snapshot.meta.insert(
        "scan_extra_paths".into(),
        serde_json::to_value(&extra_paths).unwrap(),
    );

    // Build version change summary for renderer (populated by RPM inspector during collection).
    let version_changes = build_version_change_summary(&snapshot);

    if args.no_redaction {
        snapshot.redaction_state = Some(RedactionState::Raw);
        snapshot.secrets_in_place = secrets_in_place(&snapshot);
    } else {
        redact(&mut snapshot, &RedactOptions::default());
    }

    // Scan for unmanaged files when --include-unmanaged is set.
    // Must run after collect() so language environment paths are available
    // for the exclusion layer, and before the size prompt which reads the result.
    if args.include_unmanaged {
        // Collect ONLY Tier 1 language environment paths to avoid
        // double-counting. Non-Tier-1 items (ELF findings, git repos)
        // must NOT suppress Tier 2 unmanaged file collection.
        let language_env_paths: Vec<String> = snapshot
            .non_rpm_software
            .as_ref()
            .map(|nrs| {
                nrs.items
                    .iter()
                    .filter(|item| {
                        use inspectah_core::util::*;
                        item.method == METHOD_PYTHON_VENV
                            || item.method == METHOD_PIP_DIST_INFO
                            || item.method == METHOD_NPM_LOCKFILE
                            || item.method == METHOD_NPM_MANIFEST
                            || item.method == METHOD_NPM_GLOBAL
                            || item.method == METHOD_GEM_LOCKFILE
                            || item.method == METHOD_GEM_SYSTEM
                    })
                    .map(|item| {
                        if item.path.starts_with('/') {
                            item.path.clone()
                        } else {
                            format!("/{}", item.path)
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        snapshot.unmanaged_files = Some(scan_unmanaged_files(
            &executor,
            &ownership,
            &language_env_paths,
            &args.exclude_path,
            &mut snapshot.warnings,
        ));
        // The walk runs after `redact()`, so its link targets are
        // screened here, before any JSON is written.
        redact_unmanaged_link_targets(&mut snapshot);
    }

    // Every path is recorded: walk the ancestors once, with the index the
    // inspectors used, and move the section into the snapshot.
    finish_ownership(&mut snapshot, &executor, &accounts, ownership);

    // The scan's last snapshot changes (`finish_scan`): the repo-less
    // cache annotation, the scan's defaults that read it (`decide_host`),
    // and the repo ownership reconciliation, which redaction made
    // necessary. After the unmanaged scan, which writes only `unmanaged_files`, and before the
    // --inspect-only branch, so its JSON and the tarball's snapshot are
    // one value. Only what concerns the unmanaged files is written after
    // this point: the prompt can drop them, `drop_rows_of_withheld_files`
    // drops the other rows of a withheld one, `list_link_targets` adds to
    // `secrets_in_place`, and the bundler records what it did with each and
    // what it found in it.
    finish_scan(&mut snapshot, &executor);

    // Prompt for unmanaged file bundling if --include-unmanaged was used.
    // Skip when --inspect-only: metadata is kept for the JSON snapshot,
    // but bundling and the size prompt are irrelevant without a tarball.
    if !args.inspect_only
        && args.include_unmanaged
        && let Some(ref unmanaged) = snapshot.unmanaged_files
        && !unmanaged.items.is_empty()
    {
        let size_display = format_size(unmanaged.total_size);
        let roots = describe_scan_roots(&unmanaged.items);
        if !assume_yes {
            eprintln!(
                "Found {} unmanaged files in {} ({} total)",
                unmanaged.total_count, roots, size_display,
            );
            eprint!("Include in tarball? [Y/n] ");
            use std::io::Write;
            std::io::stderr().flush().ok();
            let mut input = String::new();
            std::io::stdin().read_line(&mut input).ok();
            let input = input.trim().to_lowercase();
            if input == "n" || input == "no" {
                // Clear unmanaged files from snapshot
                snapshot.unmanaged_files = None;
            }
        }
    }

    // A file the walk withheld has no row in another section, once the
    // prompt has settled whether the export has the unmanaged files at all.
    drop_rows_of_withheld_files(&mut snapshot);

    // A raw scan lists the unmanaged links that hold a credential, once the
    // prompt has settled whether the export has the section at all.
    list_link_targets(&mut snapshot);

    // If --inspect-only, write JSON and exit
    if args.inspect_only {
        finish_inspect_only(
            &snapshot,
            args.output.as_deref(),
            inspect_only_summary(&progress, verbosity, scan_start, version_changes),
            &mut std::io::stdout(),
            &mut std::io::stderr(),
        )?;
        return Ok(outcome);
    }

    // Step 7: Render all artifacts to a temp directory, removed even when
    // it stages directories without the owner write bit.
    let render_dir = inspectah_pipeline::staging::StagingDir::new()
        .context("failed to create temp directory")?;

    // Bundle unmanaged files first: the bundler redacts what it copies and
    // records that in the snapshot, which the render then describes.
    render::unmanaged::bundle_unmanaged_files(
        &mut snapshot,
        render_dir.path(),
        executor.host_root(),
        &executor,
    )
    .context("failed to bundle unmanaged files")?;

    let render_context = RenderContext { target: None };
    render::render_all(&snapshot, &render_context, render_dir.path()).context("render failed")?;

    // Bundle repo-less RPMs from dnf cache into render directory, on the
    // route the Containerfile's repo-less block copies them by.
    let refused = render::repoless::write_cached_rpms(&snapshot, render_dir.path())
        .context("failed to bundle repo-less RPMs")?;
    for line in refused {
        eprintln!("Warning: {line}");
    }

    // Step 8: Create tarball
    let (stamp, tarball_path) = scan_output(&snapshot, &hostname, args.output.as_deref());

    if let Some(parent) = tarball_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).context("failed to create output directory")?;
    }

    match create_tarball(
        render_dir.path(),
        &tarball_path,
        &stamp,
        &ArchiveLimits::SCAN,
    ) {
        Ok(()) => {
            let sensitivity = build_sensitivity_notice(&snapshot, &tarball_path);
            let end_state = ScanEndState::Completed {
                path: tarball_path.clone(),
                sensitivity: sensitivity.clone(),
            };
            progress.finalize(ScanFinalize {
                elapsed: scan_start.elapsed(),
                end_state: end_state.clone(),
                version_changes,
            });
            if verbosity == crate::progress::Verbosity::Quiet {
                print_quiet_footer(scan_start.elapsed(), &end_state, sensitivity.as_deref());
            }
            print_export_notices(&snapshot, &mut std::io::stderr());
            print_collection_notices(&snapshot, &mut std::io::stderr());
            Ok(outcome)
        }
        Err(e) => {
            progress.finalize(ScanFinalize {
                elapsed: scan_start.elapsed(),
                end_state: ScanEndState::WriteFailure {
                    error: e.to_string(),
                },
                version_changes,
            });
            match pack_hint(&e) {
                Some(hint) => anyhow::bail!("failed to write report: {e}; {hint}"),
                None => anyhow::bail!("failed to write report: {e}"),
            }
        }
    }
}

/// A scan tarball's top directory and path: named by the host and time, and
/// marked when the scan is unredacted, except that a path given with `-o`
/// is kept exactly as given.
fn scan_output(
    snapshot: &inspectah_core::snapshot::InspectionSnapshot,
    hostname: &str,
    output: Option<&Path>,
) -> (String, PathBuf) {
    let stamp = export_stem(get_output_stamp(hostname), snapshot);
    let path = output.map_or_else(
        || PathBuf::from(format!("{stamp}.tar.gz")),
        Path::to_path_buf,
    );
    (stamp, path)
}

/// The way out of a refused tarball the operator has: a single unmanaged
/// file over the member size limit can be left out with `--exclude-path`.
fn pack_hint(e: &PackError) -> Option<String> {
    match e {
        PackError::Limit {
            kind: LimitKind::Member,
            at: LimitAt::Member(member),
            ..
        } => member
            .strip_prefix("unmanaged/")
            .map(|path| format!("leave the file out with --exclude-path /{path}")),
        _ => None,
    }
}

/// The file `--inspect-only` writes inside an output directory.
const INSPECT_ONLY_SNAPSHOT_FILE: &str = "inspection-snapshot.json";

/// Where `--inspect-only -o <output>` writes the snapshot: inside
/// `output` when it is an existing directory or ends in a path
/// separator, which `--help` documents as the directory form, else
/// `output` itself.
fn inspect_only_output_file(output: &Path) -> PathBuf {
    let names_directory = output
        .as_os_str()
        .to_string_lossy()
        .ends_with(std::path::MAIN_SEPARATOR);
    if output.is_dir() || names_directory {
        output.join(INSPECT_ONLY_SNAPSHOT_FILE)
    } else {
        output.to_path_buf()
    }
}

/// Write the `--inspect-only` snapshot JSON and finish the scan's output.
///
/// The JSON goes to `output` when one is given (inside it, when it names a
/// directory: [`inspect_only_output_file`]), else to `stdout`, which
/// then carries nothing else. `summarize` prints the receipt for the end
/// state; the collection notices follow it on `stderr`.
fn finish_inspect_only(
    snapshot: &inspectah_core::snapshot::InspectionSnapshot,
    output: Option<&Path>,
    summarize: impl Fn(&ScanEndState),
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> Result<()> {
    let json = snapshot
        .to_validated_json()
        .context("failed to write the snapshot")?;
    match output {
        Some(output) => {
            let path = inspect_only_output_file(output);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).context("failed to create output directory")?;
            }
            if let Err(e) = std::fs::write(&path, &json) {
                summarize(&ScanEndState::WriteFailure {
                    error: e.to_string(),
                });
                anyhow::bail!("failed to write output: {e}");
            }
            summarize(&ScanEndState::InspectOnly { path });
        }
        None => {
            writeln!(stdout, "{json}").context("failed to write the snapshot to stdout")?;
            summarize(&ScanEndState::InspectOnlyStdout);
        }
    }
    print_collection_notices(snapshot, stderr);
    Ok(())
}

/// Print, after the summary, the notices about what the tarball's export
/// changed or left out. In every verbosity: quiet hides progress, not
/// results. The scan passes its stderr, so nothing reaches stdout. The
/// notices point at the tarball's audit report and Containerfile, so only
/// the scan branch that wrote them prints them.
fn print_export_notices(
    snapshot: &inspectah_core::snapshot::InspectionSnapshot,
    stderr: &mut dyn std::io::Write,
) {
    // Stderr is where a write failure would be reported, so there is
    // nowhere left to report one: each write's result is dropped.
    // A scan stages no upload, so it proves none.
    let no_uploads = VerifiedUploads::new();
    if let Some(notice) = not_carried_notice(snapshot, &no_uploads) {
        let _ = writeln!(stderr, "{notice}");
    }
    if let Some(notice) =
        inspectah_pipeline::render::unmanaged::unmanaged_redaction_notice(snapshot)
    {
        let _ = writeln!(stderr, "{notice}");
    }
    // The ownership notice's counts, from the plan the export renders
    // (spec § 5.8); the audit report lists each row. Right after them,
    // the ownership entries that carry a catalog message: the kept SSH
    // keys the image holds.
    let ownership =
        inspectah_pipeline::render::ownership::OwnershipPlan::from_snapshot(snapshot, &no_uploads);
    if let Some(notice) = ownership.export_notice() {
        let _ = writeln!(stderr, "{notice}");
    }
    for notice in inspectah_pipeline::render::ownership_notice::export_warnings(&ownership)
        .iter()
        .filter(|w| w.message().is_some())
    {
        let _ = writeln!(stderr, "{notice}");
    }
    // The machine-state notice follows: enum text and a count.
    for notice in inspectah_pipeline::render::machine_state::export_notices(snapshot) {
        let _ = writeln!(stderr, "{notice}");
    }
    // The repo notices: an entry no copied repo file names. A scan or an
    // aggregate has no refine exclusion, so no shared-file notice.
    for notice in inspectah_pipeline::render::repo_owned::export_notices(
        snapshot,
        &inspectah_pipeline::render::configtree::staged_writes(snapshot),
        &Default::default(),
    ) {
        let _ = writeln!(stderr, "{notice}");
    }
}

/// Print, after the summary, the collection warnings a scan repeats on
/// stderr whatever it wrote: a failed `rpm -Va`, the snapshot warning the
/// audit report lists, so the scan does not lose it silently. Both output
/// modes end here, in every verbosity: quiet hides progress, not results.
fn print_collection_notices(
    snapshot: &inspectah_core::snapshot::InspectionSnapshot,
    stderr: &mut dyn std::io::Write,
) {
    if let Some(failure) = inspectah_pipeline::render::rpm_verify::rpm_va_failed_notice(snapshot) {
        // Stderr is where a write failure would be reported, so there is
        // nowhere left to report one.
        let _ = writeln!(stderr, "{failure}");
    }
}

/// The receipt an `--inspect-only` scan prints once its JSON is written,
/// and in quiet mode the footer that stands in for it. A write failure
/// gets no quiet footer: the error itself reports it.
fn inspect_only_summary(
    progress: &TerminalProgress,
    verbosity: crate::progress::Verbosity,
    scan_start: std::time::Instant,
    version_changes: Option<VersionChangeSummary>,
) -> impl Fn(&ScanEndState) + '_ {
    move |end_state| {
        progress.finalize(ScanFinalize {
            elapsed: scan_start.elapsed(),
            end_state: end_state.clone(),
            version_changes: version_changes.clone(),
        });
        if verbosity == crate::progress::Verbosity::Quiet {
            print_quiet_footer(scan_start.elapsed(), end_state, None);
        }
    }
}

/// Read Universal Blue metadata from the well-known path.
/// Returns Ok(None) if file doesn't exist, Err if file exists but is malformed.
fn read_ublue_metadata(executor: &dyn Executor) -> Result<Option<UblueMetadata>> {
    let content = match executor.read_file(Path::new("/usr/share/ublue-os/image-info.json")) {
        Ok(c) => c,
        Err(_) => return Ok(None), // file not found -> not a UBlue system
    };
    // File exists — parse must succeed or fail closed
    let metadata: UblueMetadata = serde_json::from_str(&content)
        .context("Universal Blue metadata at /usr/share/ublue-os/image-info.json is malformed")?;
    Ok(Some(metadata))
}

/// Read the booted image ref from `bootc status --json`.
fn read_bootc_status_ref(executor: &dyn Executor) -> Option<String> {
    let result = executor.run("bootc", &["status", "--json"]);
    if !result.success() {
        return None;
    }
    // Parse status.booted.image.image.image
    let val: serde_json::Value = serde_json::from_str(&result.stdout).ok()?;
    val.get("status")?
        .get("booted")?
        .get("image")?
        .get("image")?
        .get("image")?
        .as_str()
        .map(String::from)
}

/// Build a `VersionChangeSummary` from the snapshot's RPM version change data.
///
/// Returns `None` when RPM comparison data is unavailable.
fn build_version_change_summary(
    snapshot: &inspectah_core::snapshot::InspectionSnapshot,
) -> Option<VersionChangeSummary> {
    let vcs = baseline_fmt::version_changes_for_display(snapshot)?;
    if vcs.is_empty() {
        return None;
    }
    use inspectah_core::types::rpm::VersionChangeDirection;
    let target_newer = vcs
        .iter()
        .filter(|vc| vc.direction == VersionChangeDirection::Upgrade)
        .count();
    let host_newer = vcs.len() - target_newer;
    Some(VersionChangeSummary {
        total: vcs.len(),
        target_newer,
        host_newer,
    })
}

/// Format a cert expiry line for the scan summary.
///
/// Returns `None` when the snapshot has no subscription section or no expiry date.
/// Uses `time::OffsetDateTime::now_utc()` to compute days remaining.
fn format_cert_expiry_line(
    snapshot: &inspectah_core::snapshot::InspectionSnapshot,
) -> Option<String> {
    let sub = snapshot.subscription.as_ref()?;
    let expiry = sub.earliest_expiry?;

    let now = time::OffsetDateTime::now_utc();
    let diff = expiry - now;
    let days = diff.whole_days();

    let format =
        time::format_description::parse("[year]-[month]-[day]").expect("static format description");
    let date_str = expiry.format(&format).unwrap_or_else(|_| "unknown".into());

    if days < 0 {
        let abs_days = days.unsigned_abs();
        let day_word = if abs_days == 1 { "day" } else { "days" };
        Some(format!(
            "   \u{26a0} Subscription certs EXPIRED: {date_str} ({abs_days} {day_word} ago). \
             Will not work on unregistered systems"
        ))
    } else if days < 7 {
        let day_word = if days == 1 { "day" } else { "days" };
        Some(format!(
            "   \u{26a0} Subscription certs expire: {date_str} ({days} {day_word}). \
             Rebuild soon"
        ))
    } else {
        Some(format!(
            "   Subscription certs expire: {date_str} ({days} days)"
        ))
    }
}

/// Build the sensitivity notice string for the `Completed` footer of the
/// scan written to `tarball`.
///
/// Returns `None` when the snapshot has no sensitive data.
fn build_sensitivity_notice(
    snapshot: &inspectah_core::snapshot::InspectionSnapshot,
    tarball: &Path,
) -> Option<String> {
    if !snapshot.sensitive_snapshot {
        return None;
    }

    let mut preserved_items = Vec::new();
    if snapshot.preserved_credentials {
        preserved_items.push("password-hashes");
    }
    if snapshot.preserved_ssh_keys {
        preserved_items.push("ssh-keys");
    }
    if snapshot.preserved_subscription {
        preserved_items.push("subscription");
    }

    let mut lines = Vec::new();
    lines.push("\u{26a0}  Snapshot contains sensitive data:".to_string());
    if !preserved_items.is_empty() {
        lines.push(format!("   Preserved: {}", preserved_items.join(", ")));
    }

    // Show cert expiry warning when subscription material is preserved
    if snapshot.preserved_subscription
        && let Some(expiry_line) = format_cert_expiry_line(snapshot)
    {
        lines.push(expiry_line);
    }

    if let Some(in_place) = InPlaceCounts::of(snapshot) {
        lines.push(format!("   Redaction: {}", in_place.closing()));
        lines.extend(unmarked_name_line(snapshot, tarball).map(str::to_string));
    } else {
        lines.push("   Redaction: active".to_string());
    }

    Some(lines.join("\n"))
}

/// Print a minimal footer for `--quiet` mode (Null renderer swallows finalize).
///
/// Matches `ScanEndState` variants so each end-state gets the right output:
/// - Completed: timing + report path + refine hint + sensitivity notice
/// - InspectOnly: timing + output path (no refine hint)
/// - InspectOnlyStdout: timing only
/// - WriteFailure: nothing; the caller returns the error and `main` prints it
/// - Interrupted: cancellation message only
fn print_quiet_footer(
    elapsed: std::time::Duration,
    end_state: &ScanEndState,
    sensitivity: Option<&str>,
) {
    let secs = elapsed.as_secs_f64();
    match end_state {
        ScanEndState::Completed { path, .. } => {
            eprintln!("Scan complete ({secs:.0}s)");
            eprintln!("Report: {}", path.display());
            eprintln!("To review: inspectah refine {}", path.display());
            if let Some(notice) = sensitivity {
                for line in notice.lines() {
                    eprintln!("  {line}");
                }
            }
        }
        ScanEndState::InspectOnly { path } => {
            eprintln!("Scan complete ({secs:.0}s)");
            eprintln!("Output: {}", path.display());
        }
        ScanEndState::InspectOnlyStdout => {
            eprintln!("Scan complete ({secs:.0}s)");
        }
        // A failed write is not a completed scan: `main` prints the
        // `error: ...` line once the error propagates, so no footer here.
        ScanEndState::WriteFailure { .. } => {}
        ScanEndState::Interrupted { .. } => {
            eprintln!("Scan cancelled. No report written.");
        }
    }
}

/// Format a byte count as human-readable size string.
fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} bytes", bytes)
    }
}

/// Describe which scan roots contain unmanaged files.
fn describe_scan_roots(items: &[inspectah_core::types::nonrpm::UnmanagedFile]) -> String {
    let mut roots: Vec<&str> = Vec::new();
    for item in items {
        for root in &["/opt", "/srv", "/usr/local"] {
            if item.path.starts_with(root) && !roots.contains(root) {
                roots.push(root);
            }
        }
    }
    if roots.is_empty() {
        "unknown".to_string()
    } else {
        roots.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file too large for the tarball under `unmanaged/` names the flag
    /// that leaves it out; any other refusal gives no hint.
    #[test]
    fn member_limit_on_unmanaged_suggests_exclude_path() {
        use inspectah_pipeline::archive::{LimitAt, LimitKind};
        use inspectah_pipeline::render::tarball::PackError;
        let refusal = |kind, at: &str| PackError::Limit {
            file: "scan.tar.gz".into(),
            kind,
            limit: 1,
            at: LimitAt::Member(at.into()),
        };
        assert_eq!(
            pack_hint(&refusal(LimitKind::Member, "unmanaged/opt/big.bin")).as_deref(),
            Some("leave the file out with --exclude-path /opt/big.bin")
        );
        assert_eq!(pack_hint(&refusal(LimitKind::Member, "config/etc/x")), None);
        assert_eq!(
            pack_hint(&refusal(LimitKind::Members, "unmanaged/opt/x")),
            None
        );
    }

    #[test]
    fn test_parse_os_release() {
        let content = r#"NAME="Red Hat Enterprise Linux"
VERSION_ID="9.4"
ID=rhel
ID_LIKE="fedora"
PRETTY_NAME="Red Hat Enterprise Linux 9.4 (Plow)"
VERSION="9.4 (Plow)"
VARIANT_ID="workstation"
"#;
        let os = OsRelease::parse(content);
        assert_eq!(os.name, "Red Hat Enterprise Linux");
        assert_eq!(os.version_id, "9.4");
        assert_eq!(os.id, "rhel");
        assert_eq!(os.id_like, "fedora");
        assert_eq!(os.pretty_name, "Red Hat Enterprise Linux 9.4 (Plow)");
        assert_eq!(os.variant_id, "workstation");
    }

    #[test]
    fn test_parse_os_release_minimal() {
        let content = "ID=fedora\nVERSION_ID=40\n";
        let os = OsRelease::parse(content);
        assert_eq!(os.id, "fedora");
        assert_eq!(os.version_id, "40");
        assert_eq!(os.name, "");
    }

    #[test]
    fn test_cli_creates_all_inspectors() {
        // Verify all 11 inspectors are registered
        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(RpmInspector::new()),
            Box::new(UnitsInspector::new()),
            Box::new(StorageInspector::new()),
            Box::new(KernelbootInspector::new()),
            Box::new(NetworkInspector::new()),
            Box::new(ContainersInspector::new()),
            Box::new(UsersGroupsInspector::new()),
            Box::new(ScheduledTasksInspector::new()),
            Box::new(ConfigInspector::new()),
            Box::new(SelinuxInspector::new()),
            Box::new(NonRpmInspector::new()),
        ];
        assert_eq!(inspectors.len(), 11);
    }

    #[test]
    fn test_cli_wave2_ids_present() {
        use inspectah_core::types::completeness::InspectorId;

        // Verify Wave 2 inspector IDs are present
        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(RpmInspector::new()),
            Box::new(UnitsInspector::new()),
            Box::new(StorageInspector::new()),
            Box::new(KernelbootInspector::new()),
            Box::new(NetworkInspector::new()),
            Box::new(ContainersInspector::new()),
            Box::new(UsersGroupsInspector::new()),
            Box::new(ScheduledTasksInspector::new()),
            Box::new(ConfigInspector::new()),
            Box::new(SelinuxInspector::new()),
            Box::new(NonRpmInspector::new()),
        ];

        let ids: Vec<_> = inspectors.iter().map(|i| i.id()).collect();
        assert!(ids.contains(&InspectorId::ScheduledTasks));
        assert!(ids.contains(&InspectorId::Config));
        assert!(ids.contains(&InspectorId::Selinux));
        assert!(ids.contains(&InspectorId::NonRpmSoftware));
    }

    // --- Helper for test isolation ---

    fn base_args() -> ScanArgs {
        ScanArgs {
            inspect_only: false,
            output: None,
            base_image: None,
            preserve: vec![],
            no_redaction: false,
            ack_sensitive: false,
            progress: None,
            verbose: false,
            quiet: false,
            include_unmanaged: false,
            exclude_path: vec![],
            scan_home: None,
            scan_path: vec![],
        }
    }

    // --- ack-sensitive validation ---

    #[test]
    fn preserve_without_ack_is_error() {
        let args = ScanArgs {
            preserve: vec![PreserveItem::SshKeys],
            ..base_args()
        };
        let result = validate_sensitivity_flags(&args);
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("--preserve requires --ack-sensitive"));
    }

    #[test]
    fn no_redaction_without_ack_is_error() {
        let args = ScanArgs {
            no_redaction: true,
            ..base_args()
        };
        let result = validate_sensitivity_flags(&args);
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("--no-redaction requires --ack-sensitive"));
    }

    #[test]
    fn both_without_ack_is_error() {
        let args = ScanArgs {
            preserve: vec![PreserveItem::All],
            no_redaction: true,
            ..base_args()
        };
        let result = validate_sensitivity_flags(&args);
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("--preserve and --no-redaction require --ack-sensitive"));
    }

    #[test]
    fn preserve_with_ack_is_ok() {
        let args = ScanArgs {
            preserve: vec![PreserveItem::SshKeys],
            ack_sensitive: true,
            ..base_args()
        };
        assert!(validate_sensitivity_flags(&args).is_ok());
    }

    #[test]
    fn no_redaction_with_ack_is_ok() {
        let args = ScanArgs {
            no_redaction: true,
            ack_sensitive: true,
            ..base_args()
        };
        assert!(validate_sensitivity_flags(&args).is_ok());
    }

    #[test]
    fn no_sensitive_flags_is_ok() {
        let args = base_args();
        assert!(validate_sensitivity_flags(&args).is_ok());
    }

    // --- PreserveItem expansion ---

    #[test]
    fn expand_all_returns_concrete_variants() {
        let items = vec![PreserveItem::All];
        let expanded = PreserveItem::expand(&items);
        assert_eq!(expanded.len(), 3);
        assert!(expanded.contains(&PreserveItem::PasswordHashes));
        assert!(expanded.contains(&PreserveItem::SshKeys));
        assert!(expanded.contains(&PreserveItem::Subscription));
        assert!(!expanded.contains(&PreserveItem::All));
    }

    #[test]
    fn expand_deduplicates_redundant_with_all() {
        let items = vec![PreserveItem::All, PreserveItem::SshKeys];
        let expanded = PreserveItem::expand(&items);
        assert_eq!(expanded.len(), 3);
    }

    #[test]
    fn expand_deduplicates_repeated_items() {
        let items = vec![PreserveItem::SshKeys, PreserveItem::SshKeys];
        let expanded = PreserveItem::expand(&items);
        assert_eq!(expanded.len(), 1);
        assert_eq!(expanded[0], PreserveItem::SshKeys);
    }

    #[test]
    fn expand_empty_returns_empty() {
        let items: Vec<PreserveItem> = vec![];
        let expanded = PreserveItem::expand(&items);
        assert!(expanded.is_empty());
    }

    #[test]
    fn expand_single_item() {
        let items = vec![PreserveItem::Subscription];
        let expanded = PreserveItem::expand(&items);
        assert_eq!(expanded.len(), 1);
        assert_eq!(expanded[0], PreserveItem::Subscription);
    }

    // --- cert expiry line formatting ---

    fn snapshot_with_expiry(
        expiry: time::OffsetDateTime,
    ) -> inspectah_core::snapshot::InspectionSnapshot {
        let mut snap = inspectah_core::snapshot::InspectionSnapshot::new();
        snap.preserved_subscription = true;
        snap.subscription = Some(inspectah_core::types::subscription::SubscriptionSection {
            earliest_expiry: Some(expiry),
            ..Default::default()
        });
        snap
    }

    #[test]
    fn cert_expiry_far_future_shows_days() {
        let expiry = time::OffsetDateTime::now_utc() + time::Duration::days(30);
        let snap = snapshot_with_expiry(expiry);
        let line = format_cert_expiry_line(&snap).expect("should produce line");
        assert!(line.contains("Subscription certs expire:"));
        assert!(line.contains("days)"));
        // No warning symbol in normal case
        assert!(!line.contains("\u{26a0}"));
    }

    #[test]
    fn cert_expiry_within_7_days_warns() {
        let expiry = time::OffsetDateTime::now_utc() + time::Duration::days(3);
        let snap = snapshot_with_expiry(expiry);
        let line = format_cert_expiry_line(&snap).expect("should produce line");
        assert!(line.contains("\u{26a0}"));
        assert!(line.contains("Rebuild soon"));
    }

    #[test]
    fn cert_expiry_already_expired_shows_error() {
        let expiry = time::OffsetDateTime::now_utc() - time::Duration::days(2);
        let snap = snapshot_with_expiry(expiry);
        let line = format_cert_expiry_line(&snap).expect("should produce line");
        assert!(line.contains("EXPIRED"));
        assert!(line.contains("ago)"));
        assert!(line.contains("Will not work"));
    }

    #[test]
    fn cert_expiry_none_returns_none() {
        let mut snap = inspectah_core::snapshot::InspectionSnapshot::new();
        snap.preserved_subscription = true;
        snap.subscription =
            Some(inspectah_core::types::subscription::SubscriptionSection::default());
        assert!(format_cert_expiry_line(&snap).is_none());
    }

    #[test]
    fn cert_expiry_no_subscription_returns_none() {
        let snap = inspectah_core::snapshot::InspectionSnapshot::new();
        assert!(format_cert_expiry_line(&snap).is_none());
    }

    /// A raw scan's name and top directory are marked; a path given with
    /// `-o` is kept and the footer says it is unmarked. A redacted or
    /// `--preserve` scan gets no marker.
    #[test]
    fn only_a_raw_scan_is_named_unredacted() {
        let mut snap = inspectah_core::snapshot::InspectionSnapshot::new();
        snap.sensitive_snapshot = true;
        snap.preserved_credentials = true;
        let given = Path::new("/srv/out/web.tar.gz");
        let unmarked = "not marked UNREDACTED";

        let (top, path) = scan_output(&snap, "web01", None);
        assert!(top.starts_with("web01-") && top.ends_with('Z'), "{top}");
        assert_eq!(path, PathBuf::from(format!("{top}.tar.gz")));
        let notice = build_sensitivity_notice(&snap, given).unwrap();
        assert!(!notice.contains(unmarked), "{notice}");

        snap.redaction_state = Some(RedactionState::Raw);
        let (top, path) = scan_output(&snap, "web01", None);
        assert!(top.ends_with("Z-UNREDACTED"), "{top}");
        assert_eq!(path, PathBuf::from(format!("{top}.tar.gz")));
        let notice = build_sensitivity_notice(&snap, &path).unwrap();
        assert!(!notice.contains(unmarked), "{notice}");

        let (top, path) = scan_output(&snap, "web01", Some(given));
        assert!(top.ends_with("Z-UNREDACTED"), "{top}");
        assert_eq!(path, given);
        let notice = build_sensitivity_notice(&snap, &path).unwrap();
        assert!(notice.contains(unmarked), "{notice}");
    }

    #[test]
    fn sensitivity_notice_includes_cert_expiry() {
        let expiry = time::OffsetDateTime::now_utc() + time::Duration::days(5);
        let mut snap = snapshot_with_expiry(expiry);
        snap.sensitive_snapshot = true;
        let notice = build_sensitivity_notice(&snap, Path::new("scan.tar.gz"))
            .expect("should produce notice");
        assert!(notice.contains("Preserved: subscription"));
        assert!(notice.contains("Subscription certs expire:"));
        assert!(notice.contains("Rebuild soon"));
    }

    #[test]
    fn sensitivity_notice_no_subscription_no_expiry() {
        let mut snap = inspectah_core::snapshot::InspectionSnapshot::new();
        snap.sensitive_snapshot = true;
        snap.preserved_ssh_keys = true;
        let notice = build_sensitivity_notice(&snap, Path::new("scan.tar.gz"))
            .expect("should produce notice");
        assert!(notice.contains("ssh-keys"));
        assert!(!notice.contains("Subscription certs"));
    }

    // =========================================================================
    // Scan expansion tests (--scan-home, --scan-path)
    // =========================================================================

    /// Lightweight mock executor for scan root tests.
    struct ScanTestExecutor {
        commands: std::collections::HashMap<String, inspectah_core::traits::executor::ExecResult>,
        existing_dirs: Vec<String>,
    }

    impl ScanTestExecutor {
        fn new() -> Self {
            Self {
                commands: std::collections::HashMap::new(),
                existing_dirs: Vec::new(),
            }
        }

        fn with_command(
            mut self,
            cmd: &str,
            result: inspectah_core::traits::executor::ExecResult,
        ) -> Self {
            self.commands.insert(cmd.to_string(), result);
            self
        }

        fn with_existing_dir(mut self, path: &str) -> Self {
            self.existing_dirs.push(path.to_string());
            self
        }
    }

    impl inspectah_core::traits::executor::Executor for ScanTestExecutor {
        fn run(&self, cmd: &str, args: &[&str]) -> inspectah_core::traits::executor::ExecResult {
            let full = if args.is_empty() {
                cmd.to_string()
            } else {
                format!("{} {}", cmd, args.join(" "))
            };
            self.commands.get(&full).cloned().unwrap_or(
                inspectah_core::traits::executor::ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 127,
                },
            )
        }

        fn run_with_timeout(
            &self,
            cmd: &str,
            args: &[&str],
            _timeout: std::time::Duration,
        ) -> inspectah_core::traits::executor::ExecResult {
            self.run(cmd, args)
        }

        fn run_with_line_callback(
            &self,
            cmd: &str,
            args: &[&str],
            _on_stderr_line: &mut dyn FnMut(&str),
        ) -> inspectah_core::traits::executor::ExecResult {
            self.run(cmd, args)
        }

        fn read_file(&self, _path: &std::path::Path) -> Result<String, std::io::Error> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn read_file_bytes(
            &self,
            _path: &std::path::Path,
            _max: usize,
        ) -> Result<Vec<u8>, std::io::Error> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn file_magic(
            &self,
            _path: &std::path::Path,
            _links: inspectah_core::traits::executor::FinalLink,
        ) -> Result<inspectah_core::traits::executor::FileMagic, std::io::Error> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn file_exists(&self, path: &std::path::Path) -> bool {
            self.existing_dirs
                .iter()
                .any(|d| d == path.to_string_lossy().as_ref())
        }

        fn read_dir(&self, _path: &std::path::Path) -> Result<Vec<String>, std::io::Error> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn read_dir_strict(&self, _path: &std::path::Path) -> Result<Vec<String>, std::io::Error> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn read_link(&self, _path: &std::path::Path) -> Result<String, std::io::Error> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn file_kind(
            &self,
            _path: &std::path::Path,
        ) -> Result<inspectah_core::traits::executor::FileKind, std::io::Error> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn host_root(&self) -> &std::path::Path {
            std::path::Path::new("/")
        }

        fn resolve_final_target(
            &self,
            path: &std::path::Path,
        ) -> Result<std::path::PathBuf, std::io::Error> {
            Ok(path.to_path_buf())
        }

        fn file_metadata(
            &self,
            _path: &std::path::Path,
        ) -> Result<inspectah_core::traits::executor::FileMetadata, std::io::Error> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn symlink_metadata(
            &self,
            _path: &std::path::Path,
        ) -> Result<inspectah_core::traits::executor::FileMetadata, std::io::Error> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }
    }

    impl inspectah_core::traits::executor::HostRead for ScanTestExecutor {
        fn read_head(&self, _path: &std::path::Path, _n: usize) -> std::io::Result<Vec<u8>> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn open_regular(
            &self,
            _path: &std::path::Path,
            _links: inspectah_core::traits::executor::FinalLink,
        ) -> std::io::Result<(
            inspectah_core::traits::executor::FileMetadata,
            Box<dyn std::io::Read + '_>,
        )> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn read_dir_raw(
            &self,
            _path: &std::path::Path,
        ) -> std::io::Result<Vec<std::ffi::OsString>> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn open_read(
            &self,
            _path: &std::path::Path,
        ) -> std::io::Result<Box<dyn std::io::Read + '_>> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "not found",
            ))
        }

        fn mount_id(&self, _path: &std::path::Path) -> Option<u64> {
            None
        }
    }

    /// The scan's gate refuses to open on an inventory gap, before any
    /// file is read: here a name that is not UTF-8 in the private-key
    /// directory, which the rule takes whatever it is called. A Latin-1
    /// name directly under `/etc`, which no rule can match, opens the
    /// gate and the scan reads on.
    #[test]
    fn the_scan_gate_refuses_only_a_real_inventory_gap() {
        use inspectah_collect::executor::mock::MockExecutor;
        let gap_host = MockExecutor::new()
            .with_dir("/etc/pki/tls/private", vec![])
            .with_raw_dir_entry("/etc/pki/tls/private", b"key\xff.pem")
            .with_file("/etc/os-release", "ID=rhel\n");
        let message = match open_gate(&gap_host) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("the gate opened over an inventory gap"),
        };
        assert!(message.contains("/etc/pki/tls/private"), "{message}");
        assert!(message.contains("re-run the scan"), "{message}");
        assert!(gap_host.read_log().is_empty(), "{:?}", gap_host.read_log());

        let unrelated = MockExecutor::new()
            .with_dir("/etc", vec!["os-release"])
            .with_raw_dir_entry("/etc", b"\xe9quipe.conf")
            .with_file("/etc/os-release", "ID=rhel\n");
        let gate = open_gate(&unrelated).expect("an unrelated name leaves no gap");
        assert_eq!(
            gate.read_file(Path::new("/etc/os-release")).unwrap(),
            "ID=rhel\n"
        );
    }

    // --- Test 1: --scan-home bare flag (no argument) is rejected by clap ---

    #[test]
    fn scan_home_bare_flag_is_error() {
        // clap requires a value for Option<String>; bare --scan-home errors.
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            scan: ScanArgs,
        }
        let result = <Cli as clap::Parser>::try_parse_from(["test", "--scan-home"]);
        assert!(result.is_err(), "--scan-home without a value must error");
    }

    // --- Test 2: --scan-home all discovers users with UID 1000 through 59999 ---

    #[test]
    fn scan_home_all_discovers_regular_users() {
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd",
            inspectah_core::traits::executor::ExecResult {
                stdout: "root:x:0:0:root:/root:/bin/bash\n\
                         nginx:x:998:996:nginx:/var/lib/nginx:/sbin/nologin\n\
                         deploy:x:1000:1000:deploy:/home/deploy:/bin/bash\n\
                         app:x:1001:1001:app:/home/app:/bin/bash\n"
                    .to_string(),
                stderr: String::new(),
                exit_code: 0,
            },
        );

        let users = resolve_home_users(&exec, "all");
        assert_eq!(
            users.len(),
            2,
            "should find 2 users with UID 1000 through 59999"
        );
        assert_eq!(users[0].0, "deploy");
        assert_eq!(users[0].1, "/home/deploy");
        assert_eq!(users[1].0, "app");
        assert_eq!(users[1].1, "/home/app");
    }

    // --- Test 3: --scan-home nonexistent warns and continues ---

    #[test]
    fn scan_home_nonexistent_user_warns() {
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd nonexistent",
            inspectah_core::traits::executor::ExecResult {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: 2, // getent returns 2 for "key not found"
            },
        );

        let users = resolve_home_users(&exec, "nonexistent");
        assert!(
            users.is_empty(),
            "nonexistent user should produce empty list"
        );
    }

    // --- Test 4: --scan-home nginx (system user, UID < 1000) included when named ---

    #[test]
    fn scan_home_system_user_included_when_named() {
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd nginx",
            inspectah_core::traits::executor::ExecResult {
                stdout: "nginx:x:998:996:nginx user:/var/lib/nginx:/sbin/nologin\n".to_string(),
                stderr: String::new(),
                exit_code: 0,
            },
        );

        let users = resolve_home_users(&exec, "nginx");
        assert_eq!(
            users.len(),
            1,
            "explicitly named system user must be included"
        );
        assert_eq!(users[0].0, "nginx");
        assert_eq!(users[0].1, "/var/lib/nginx");
    }

    // --- Test 5: --scan-path /nonexistent warns and skips ---

    #[test]
    fn scan_path_nonexistent_warns_and_skips() {
        let exec = ScanTestExecutor::new();
        // /nonexistent is NOT in existing_dirs

        let args = ScanArgs {
            scan_path: vec!["/nonexistent".to_string()],
            ..base_args()
        };
        let (roots, _, extra_paths) = build_scan_roots(&args, &exec).unwrap();

        // /nonexistent should not appear in effective roots or extra_paths
        assert!(
            !roots.contains(&"/nonexistent".to_string()),
            "nonexistent path must not be in roots"
        );
        assert!(
            extra_paths.is_empty(),
            "nonexistent path must not be in extra_paths"
        );
    }

    // --- Test 6: Broad --scan-path / produces warning (still added if exists) ---

    #[test]
    fn scan_path_broad_path_warns() {
        let exec = ScanTestExecutor::new().with_existing_dir("/");

        let args = ScanArgs {
            scan_path: vec!["/".to_string()],
            ..base_args()
        };
        // The warning goes to stderr (eprintln). We verify the path is still
        // added to extra_paths when it exists — the warning is advisory.
        let (roots, _, extra_paths) = build_scan_roots(&args, &exec).unwrap();

        assert!(
            extra_paths.contains(&"/".to_string()),
            "existing broad path should be in extra_paths"
        );
        assert!(
            roots.contains(&"/".to_string()),
            "existing broad path should be in roots"
        );
    }

    // --- Test 7: Duplicate suppression (home dir under existing root) ---

    #[test]
    fn scan_home_under_existing_root_not_duplicated() {
        // /opt is already a default root. A home dir under /opt should not
        // add a duplicate root entry.
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd appuser",
            inspectah_core::traits::executor::ExecResult {
                stdout: "appuser:x:1000:1000:app:/opt/appuser:/bin/bash\n".to_string(),
                stderr: String::new(),
                exit_code: 0,
            },
        );

        let args = ScanArgs {
            scan_home: Some("appuser".to_string()),
            ..base_args()
        };
        let (roots, home_users, _) = build_scan_roots(&args, &exec).unwrap();

        assert_eq!(home_users, vec!["appuser".to_string()]);
        // /opt/appuser starts with /opt (a default root), so no new root added.
        let opt_count = roots.iter().filter(|r| r.starts_with("/opt")).count();
        assert_eq!(opt_count, 1, "should not duplicate /opt-based root");
    }

    // --- Test 8: --inspect-only stdout purity with --scan-home/--scan-path ---
    //
    // Verifies that build_scan_roots and resolve_home_users communicate
    // warnings/progress via eprintln (stderr), never println (stdout).
    // The actual --inspect-only JSON parsing test requires root and a live
    // system — this unit test verifies the component-level contract.

    #[test]
    fn scan_root_functions_do_not_write_stdout() {
        // build_scan_roots returns data via return values, not stdout.
        // All warnings go through eprintln. This test exercises the code
        // paths that produce warnings (nonexistent path, broad path,
        // nonexistent user) and verifies the return values are correct.
        let exec = ScanTestExecutor::new().with_existing_dir("/").with_command(
            "getent passwd ghost",
            inspectah_core::traits::executor::ExecResult {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: 2,
            },
        );

        let args = ScanArgs {
            scan_home: Some("ghost".to_string()),
            scan_path: vec!["/nonexistent".to_string(), "/".to_string()],
            ..base_args()
        };

        let (roots, home_users, extra_paths) = build_scan_roots(&args, &exec).unwrap();

        // Verify return values are sane — if anything leaked to stdout,
        // a --inspect-only pipe to serde_json::from_str would fail.
        assert!(home_users.is_empty(), "ghost user not found");
        assert_eq!(extra_paths, vec!["/".to_string()]);
        // Default roots + "/" (nonexistent was skipped)
        assert!(roots.contains(&"/opt".to_string()));
        assert!(roots.contains(&"/var/www".to_string()));
        assert!(roots.contains(&"/".to_string()));
    }

    // --- Test 9: empty --scan-home returns error (not process::exit) ---

    #[test]
    fn scan_home_empty_string_returns_error() {
        let exec = ScanTestExecutor::new();
        let args = ScanArgs {
            scan_home: Some(String::new()),
            ..base_args()
        };
        let result = build_scan_roots(&args, &exec);
        assert!(result.is_err(), "empty --scan-home must return Err");
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("--scan-home requires"));
    }

    // --- Test 10: scan_home_users preserves "all" sentinel ---

    #[test]
    fn scan_home_all_preserves_sentinel() {
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd",
            inspectah_core::traits::executor::ExecResult {
                stdout: "deploy:x:1000:1000:deploy:/home/deploy:/bin/bash\n".to_string(),
                stderr: String::new(),
                exit_code: 0,
            },
        );

        let args = ScanArgs {
            scan_home: Some("all".to_string()),
            ..base_args()
        };
        let (_, home_users, _) = build_scan_roots(&args, &exec).unwrap();
        assert_eq!(
            home_users,
            vec!["all".to_string()],
            "scan_home_users must preserve the 'all' sentinel"
        );
    }

    // --- --scan-home never adds / or an empty home as a scan root ---

    /// The stock RHEL 9 passwd entry for `nobody` (from the `setup` package).
    const STOCK_NOBODY_LINE: &str = "nobody:x:65534:65534:Kernel Overflow User:/:/sbin/nologin";

    fn getent_ok(stdout: &str) -> inspectah_core::traits::executor::ExecResult {
        inspectah_core::traits::executor::ExecResult {
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code: 0,
        }
    }

    #[test]
    fn scan_home_all_skips_nobody_and_keeps_regular_user() {
        let passwd = format!(
            "root:x:0:0:root:/root:/bin/bash\n{STOCK_NOBODY_LINE}\n\
             mrussell:x:1000:1000:mrussell:/home/mrussell:/bin/bash\n"
        );
        let exec = ScanTestExecutor::new().with_command("getent passwd", getent_ok(&passwd));
        let args = ScanArgs {
            scan_home: Some("all".to_string()),
            ..base_args()
        };
        let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();

        assert!(
            !roots.contains(&"/".to_string()),
            "nobody's home / must not become a scan root, got {roots:?}"
        );
        assert!(
            roots.contains(&"/home/mrussell".to_string()),
            "regular user's home must be a scan root, got {roots:?}"
        );
    }

    #[test]
    fn scan_home_all_selects_only_the_regular_uid_range() {
        // (uid, selected) at and around each bound.
        let cases: &[(u32, bool)] = &[
            (999, false),
            (1000, true),
            (59999, true),
            (60000, false),
            (65534, false),
            (4294967294, false),
        ];
        let passwd: String = cases
            .iter()
            .map(|(uid, _)| format!("u{uid}:x:{uid}:{uid}:u:/home/u{uid}:/bin/bash\n"))
            .collect();
        let exec = ScanTestExecutor::new().with_command("getent passwd", getent_ok(&passwd));

        let users = resolve_home_users(&exec, "all");
        let names: Vec<&str> = users.iter().map(|(u, _)| u.as_str()).collect();
        for (uid, selected) in cases {
            let name = format!("u{uid}");
            assert_eq!(
                names.contains(&name.as_str()),
                *selected,
                "uid {uid}: expected selected={selected}, got {names:?}"
            );
        }
    }

    #[test]
    fn scan_home_never_adds_root_or_empty_home() {
        // Every spelling of an unusable home, reached both through `all`
        // (in-range uid) and by naming the user.
        for home in ["/", "", "//", "home/svc", "../etc"] {
            let line = format!("svc:x:1500:1500:svc:{home}:/bin/bash\n");
            let exec = ScanTestExecutor::new()
                .with_command("getent passwd", getent_ok(&line))
                .with_command("getent passwd svc", getent_ok(&line));
            for spec in ["all", "svc"] {
                let args = ScanArgs {
                    scan_home: Some(spec.to_string()),
                    ..base_args()
                };
                let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();
                assert_eq!(
                    roots,
                    default_scan_roots(),
                    "home {home:?} via --scan-home {spec} must add no root"
                );
            }
        }
    }

    #[test]
    fn scan_home_named_nobody_adds_no_root() {
        let exec = ScanTestExecutor::new()
            .with_command("getent passwd nobody", getent_ok(STOCK_NOBODY_LINE));
        let args = ScanArgs {
            scan_home: Some("nobody".to_string()),
            ..base_args()
        };
        let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();
        assert!(
            !roots.contains(&"/".to_string()),
            "a named user with home / must not add / as a root, got {roots:?}"
        );
    }

    #[test]
    fn scan_home_trailing_slash_home_is_trimmed() {
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd bob",
            getent_ok("bob:x:1001:1001:bob:/home/bob/:/bin/bash\n"),
        );
        let args = ScanArgs {
            scan_home: Some("bob".to_string()),
            ..base_args()
        };
        let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();
        assert!(
            roots.contains(&"/home/bob".to_string()),
            "trailing slash must be trimmed so child paths join cleanly, got {roots:?}"
        );
    }

    #[test]
    fn user_supplied_roots_are_normalized_at_the_cli_boundary() {
        // (spelling, root it must become, or None when it must add no root).
        // A home that resolves to `/` is refused like `/` itself; a scan path
        // that resolves to `/` is kept as `/`, which --scan-path allows with
        // a warning. `..` is refused for both flags.
        let cases: &[(&str, Option<&str>, Option<&str>)] = &[
            // (spelling, as --scan-home, as --scan-path)
            ("/", None, Some("/")),
            ("//", None, Some("/")),
            ("/.", None, Some("/")),
            ("/./", None, Some("/")),
            ("/var/..", None, None),
            ("/home/..", None, None),
            ("/data/app/../", None, None),
            ("/data/app/", Some("/data/app"), Some("/data/app")),
            ("/data//app/./", Some("/data/app"), Some("/data/app")),
            ("/data/./app", Some("/data/app"), Some("/data/app")),
            ("/data/app", Some("/data/app"), Some("/data/app")),
        ];
        for (spelling, as_home, as_path) in cases {
            let line = format!("svc:x:1500:1500:svc:{spelling}:/bin/bash\n");
            let exec = ScanTestExecutor::new()
                .with_command("getent passwd svc", getent_ok(&line))
                .with_existing_dir("/")
                .with_existing_dir("/data/app");

            let home_args = ScanArgs {
                scan_home: Some("svc".to_string()),
                ..base_args()
            };
            let (roots, _, _) = build_scan_roots(&home_args, &exec).unwrap();
            assert_eq!(
                roots,
                roots_with(*as_home),
                "--scan-home with home {spelling:?}"
            );

            let path_args = ScanArgs {
                scan_path: vec![spelling.to_string()],
                ..base_args()
            };
            let (roots, _, extra_paths) = build_scan_roots(&path_args, &exec).unwrap();
            assert_eq!(
                roots,
                roots_with(*as_path),
                "--scan-path {spelling:?}: the roots the inspectors walk"
            );
            assert_eq!(
                extra_paths,
                as_path.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
                "--scan-path {spelling:?}: extra paths"
            );
        }
    }

    /// The default scan roots, plus `added` when there is one.
    fn roots_with(added: Option<&str>) -> Vec<String> {
        let mut roots = default_scan_roots();
        roots.extend(added.map(str::to_string));
        roots
    }

    /// A venv whose `pyvenv.cfg` sits directly in a `--scan-path` given with a
    /// trailing slash: the scan root is the venv itself, so an untrimmed root
    /// became the stored venv path.
    #[test]
    fn venv_at_a_trailing_slash_scan_path_is_stored_without_it() {
        use inspectah_collect::executor::mock::MockExecutor;
        use inspectah_collect::inspectors::nonrpm::NonRpmInspector;
        use inspectah_core::traits::inspector::{InspectionContext, Inspector, RpmState};
        use inspectah_core::traits::progress::NullProgress;
        use inspectah_core::types::completeness::SectionData;
        use inspectah_core::types::system::SourceSystem;

        let exec = MockExecutor::new()
            .with_dir("/data/app", vec!["pyvenv.cfg"])
            .with_file(
                "/data/app/pyvenv.cfg",
                "home = /usr/bin\ninclude-system-site-packages = false\n",
            );
        let args = ScanArgs {
            scan_path: vec!["/data/app/".to_string()],
            ..base_args()
        };
        let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();
        assert_eq!(roots, roots_with(Some("/data/app")));

        let source = SourceSystem::PackageBased {
            os_release: Default::default(),
        };
        let rpm_state = RpmState::default();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = NonRpmInspector::with_roots(roots)
            .inspect(&ctx, &NullProgress)
            .unwrap();
        let SectionData::NonRpmSoftware(section) = &output.section else {
            panic!("expected the non-RPM section, got {:?}", output.section);
        };
        let venvs: Vec<&str> = section
            .items
            .iter()
            .filter(|item| item.method == "python venv")
            .map(|item| item.path.as_str())
            .collect();
        assert_eq!(venvs, ["data/app"]);
    }

    // =========================================================================
    // Sibling-prefix regression tests (component-aware path matching)
    // =========================================================================

    #[test]
    fn sibling_prefix_not_suppressed_var_www2() {
        // /var/www is a default root. /var/www2 is a sibling, NOT a child.
        // It must NOT be suppressed by /var/www.
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd webuser",
            inspectah_core::traits::executor::ExecResult {
                stdout: "webuser:x:1000:1000:web:/var/www2:/bin/bash\n".to_string(),
                stderr: String::new(),
                exit_code: 0,
            },
        );

        let args = ScanArgs {
            scan_home: Some("webuser".to_string()),
            ..base_args()
        };
        let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();
        assert!(
            roots.contains(&"/var/www2".to_string()),
            "/var/www must NOT suppress sibling /var/www2"
        );
    }

    #[test]
    fn sibling_prefix_not_suppressed_opt_app() {
        // /opt is a default root. /opt-app is a sibling, NOT a child.
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd appuser",
            inspectah_core::traits::executor::ExecResult {
                stdout: "appuser:x:1000:1000:app:/opt-app/appuser:/bin/bash\n".to_string(),
                stderr: String::new(),
                exit_code: 0,
            },
        );

        let args = ScanArgs {
            scan_home: Some("appuser".to_string()),
            ..base_args()
        };
        let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();
        assert!(
            roots.contains(&"/opt-app/appuser".to_string()),
            "/opt must NOT suppress sibling /opt-app/appuser"
        );
    }

    #[test]
    fn child_path_suppressed_opt_subdir() {
        // /opt is a default root. /opt/subdir IS a child and should be suppressed.
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd appuser",
            inspectah_core::traits::executor::ExecResult {
                stdout: "appuser:x:1000:1000:app:/opt/subdir:/bin/bash\n".to_string(),
                stderr: String::new(),
                exit_code: 0,
            },
        );

        let args = ScanArgs {
            scan_home: Some("appuser".to_string()),
            ..base_args()
        };
        let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();
        assert!(
            !roots.contains(&"/opt/subdir".to_string()),
            "/opt SHOULD suppress child /opt/subdir"
        );
    }

    #[test]
    fn child_path_suppressed_var_www_html() {
        // /var/www is a default root. /var/www/html IS a child.
        let exec = ScanTestExecutor::new().with_command(
            "getent passwd webuser",
            inspectah_core::traits::executor::ExecResult {
                stdout: "webuser:x:1000:1000:web:/var/www/html:/bin/bash\n".to_string(),
                stderr: String::new(),
                exit_code: 0,
            },
        );

        let args = ScanArgs {
            scan_home: Some("webuser".to_string()),
            ..base_args()
        };
        let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();
        assert!(
            !roots.contains(&"/var/www/html".to_string()),
            "/var/www SHOULD suppress child /var/www/html"
        );
    }

    #[test]
    fn sibling_prefix_scan_path_not_suppressed() {
        // Verify --scan-path also uses component-aware matching.
        // /var/www is a default root. /var/www2/data is a sibling path.
        let exec = ScanTestExecutor::new().with_existing_dir("/var/www2/data");

        let args = ScanArgs {
            scan_path: vec!["/var/www2/data".to_string()],
            ..base_args()
        };
        let (roots, _, _) = build_scan_roots(&args, &exec).unwrap();
        assert!(
            roots.contains(&"/var/www2/data".to_string()),
            "/var/www must NOT suppress sibling /var/www2/data via --scan-path"
        );
    }

    /// `--inspect-only` prints the failed-`rpm -Va` warning on stderr
    /// exactly once, whether the JSON goes to stdout or to `--output`,
    /// and in quiet mode too: quiet hides progress, not results. Stdout
    /// stays the snapshot JSON alone.
    #[test]
    fn inspect_only_prints_a_failed_rpm_va_once_on_stderr() {
        use crate::progress::{Mode, Verbosity};
        use inspectah_core::types::rpm::{RPM_VA_FAILED_WARNING, rpm_va_failed_warning};

        let mut failed = inspectah_core::snapshot::InspectionSnapshot::new();
        failed.warnings.push(rpm_va_failed_warning());
        let clean = inspectah_core::snapshot::InspectionSnapshot::new();
        let tmp = tempfile::tempdir().unwrap();

        for verbosity in [Verbosity::Quiet, Verbosity::Normal] {
            for to_file in [false, true] {
                for (snap, expected) in [(&failed, 1), (&clean, 0)] {
                    let case = format!("{verbosity:?}, to_file {to_file}, expected {expected}");
                    let progress = TerminalProgress::new(Mode::Flat, false, verbosity, false);
                    let path = tmp.path().join(format!("{verbosity:?}-{expected}.json"));
                    let output = to_file.then_some(path.as_path());
                    let (mut out, mut err) = (Vec::new(), Vec::new());
                    finish_inspect_only(
                        snap,
                        output,
                        inspect_only_summary(&progress, verbosity, std::time::Instant::now(), None),
                        &mut out,
                        &mut err,
                    )
                    .unwrap();

                    let err = String::from_utf8(err).unwrap();
                    assert_eq!(
                        err.matches(RPM_VA_FAILED_WARNING).count(),
                        expected,
                        "{case}: {err}"
                    );
                    let json = if to_file {
                        assert!(out.is_empty(), "{case}: stdout carries nothing");
                        std::fs::read(&path).unwrap()
                    } else {
                        out
                    };
                    let parsed: serde_json::Value = serde_json::from_slice(&json)
                        .unwrap_or_else(|e| panic!("{case}: not JSON: {e}"));
                    assert!(parsed.is_object(), "{case}");
                }
            }
        }
    }

    /// `--inspect-only -o <dir>` writes `inspection-snapshot.json` inside
    /// the directory, whether it exists already or is named with a
    /// trailing slash and does not.
    #[test]
    fn inspect_only_output_directory_gets_the_snapshot_file() {
        use crate::progress::{Mode, Verbosity};

        let snap = inspectah_core::snapshot::InspectionSnapshot::new();
        let tmp = tempfile::tempdir().unwrap();
        let existing = tmp.path().join("existing");
        std::fs::create_dir(&existing).unwrap();
        let new_dir = format!("{}/", tmp.path().join("new").display());

        for (output, dir) in [
            (existing.clone(), existing.clone()),
            (PathBuf::from(&new_dir), tmp.path().join("new")),
        ] {
            let progress = TerminalProgress::new(Mode::Flat, false, Verbosity::Quiet, false);
            let (mut out, mut err) = (Vec::new(), Vec::new());
            finish_inspect_only(
                &snap,
                Some(&output),
                inspect_only_summary(&progress, Verbosity::Quiet, std::time::Instant::now(), None),
                &mut out,
                &mut err,
            )
            .unwrap_or_else(|e| panic!("{}: {e:#}", output.display()));
            let json = std::fs::read(dir.join("inspection-snapshot.json"))
                .unwrap_or_else(|e| panic!("{}: {e}", output.display()));
            let parsed: serde_json::Value = serde_json::from_slice(&json).unwrap();
            assert!(parsed.is_object());
        }
    }

    /// `scan_stderr_count`: a tarball scan prints, after the summary and
    /// right after the unmanaged redaction notice, the ownership plan's
    /// notice count, pointing at the audit report (spec § 5.8); with
    /// nothing to report it prints no ownership line. The scan passes
    /// these lines its stderr.
    #[test]
    fn scan_stderr_count() {
        use inspectah_core::types::destination::Destination;
        use inspectah_core::types::finding::Disposition;
        use inspectah_core::types::nonrpm::{
            PayloadRedaction, UnmanagedFile, UnmanagedFileSection,
        };
        use inspectah_core::types::ownership::{
            AccountRef, Mode, Ownership, OwnershipSection, PathRecord,
        };

        // Each file with the ownership the scan recorded for it: `uid`
        // as owner and group, mode `0644`.
        let file = |path: &str, uid: u32, redaction: PayloadRedaction| {
            let item = UnmanagedFile {
                path: path.into(),
                disposition: Disposition::included(),
                payload_redaction: redaction,
                ..Default::default()
            };
            let id = AccountRef::Unnamed {
                id: uid,
                host_name: None,
            };
            let host = Ownership::Recorded {
                owner: id.clone(),
                group: id,
                mode: Mode::new(0o644).expect("valid mode"),
            };
            (item, host)
        };
        let snapshot = |planted: Vec<(UnmanagedFile, Ownership)>| {
            let mut snap = inspectah_core::snapshot::InspectionSnapshot::new();
            let mut ownership = OwnershipSection::default();
            let mut items = Vec::new();
            for (item, host) in planted {
                ownership.paths.insert(
                    Destination::new(&item.path).expect("valid path"),
                    PathRecord::File { host, clamp: None },
                );
                items.push(item);
            }
            snap.unmanaged_files = Some(UnmanagedFileSection {
                items,
                ..Default::default()
            });
            snap.ownership = Some(ownership);
            snap
        };
        let redacted = "Notice: 1 unmanaged file redacted before bundling; see secrets-review.md.";
        // A uid the host has no name for falls back to root, owner and
        // group, so each such file is one path.
        let owners = |n: &str| {
            format!(
                "Notice: Carried file ownership: {n} falling back to root for an owner \
                 or group. See audit-report.md."
            )
        };
        let cases: Vec<(
            &str,
            inspectah_core::snapshot::InspectionSnapshot,
            Vec<String>,
        )> = vec![
            (
                "two qualify, one redacted",
                snapshot(vec![
                    file("/opt/app/env", 1001, PayloadRedaction::Redacted),
                    file("/opt/app/run", 1001, PayloadRedaction::default()),
                    file("/opt/app/README", 0, PayloadRedaction::default()),
                ]),
                vec![redacted.into(), owners("2 paths")],
            ),
            (
                "one qualifies, none redacted",
                snapshot(vec![file(
                    "/opt/app/run",
                    1001,
                    PayloadRedaction::default(),
                )]),
                vec![owners("1 path")],
            ),
            (
                "none qualifies, one redacted",
                snapshot(vec![file("/opt/app/env", 0, PayloadRedaction::Redacted)]),
                vec![redacted.into()],
            ),
            (
                "none qualifies",
                snapshot(vec![file(
                    "/opt/app/README",
                    0,
                    PayloadRedaction::default(),
                )]),
                vec![],
            ),
        ];
        for (name, snap, expected) in cases {
            let mut err = Vec::new();
            print_export_notices(&snap, &mut err);
            let err = String::from_utf8(err).unwrap();
            assert_eq!(err.lines().collect::<Vec<_>>(), expected, "{name}");
        }

        // Kept SSH keys in the image: the catalog sentence, once, on the
        // line right after the ownership counts line; none under
        // Provisioning or when the scan kept no keys.
        use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
        let users = |delivery: LocalUserDelivery, keys: &[&str]| {
            let mut snap = inspectah_core::snapshot::InspectionSnapshot::new();
            snap.preserved_ssh_keys = !keys.is_empty();
            snap.users_groups = Some(UserGroupSection {
                users: vec![serde_json::json!({
                    "name": "alice",
                    "uid": 1001,
                    "gid": 1001,
                    "home": "/home/alice",
                    "shell": "/bin/bash",
                    "primary_group": "alice",
                    "group_gids": {"alice": 1001},
                    "ssh_key_count": keys.len(),
                    "ssh_keys": keys
                })],
                local_user_delivery: delivery,
                ..Default::default()
            });
            snap
        };
        let kept_keys = format!(
            "Notice: {}",
            inspectah_core::catalog::sentence(&serde_json::json!({
                "key": "image_holds_kept_ssh_keys",
                "users": 1
            }))
        );
        assert!(
            kept_keys.contains("for 1 of its local users"),
            "{kept_keys}"
        );
        let key = ["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleOnly alice@laptop"];
        let printed = |snap: &inspectah_core::snapshot::InspectionSnapshot| {
            let mut err = Vec::new();
            print_export_notices(snap, &mut err);
            String::from_utf8(err).unwrap()
        };

        let err = printed(&users(LocalUserDelivery::Image, &key));
        let lines: Vec<&str> = err.lines().collect();
        assert_eq!(
            lines.iter().filter(|l| **l == kept_keys).count(),
            1,
            "{err}"
        );
        let at = lines.iter().position(|l| *l == kept_keys).expect("printed");
        assert!(
            at > 0 && lines[at - 1].starts_with("Notice: Carried file ownership: "),
            "{err}"
        );

        for (name, snap) in [
            ("provisioning", users(LocalUserDelivery::Provisioning, &key)),
            ("no kept keys", users(LocalUserDelivery::Image, &[])),
        ] {
            let err = printed(&snap);
            assert!(!err.contains("SSH keys"), "{name}: {err}");
        }
    }

    /// The release checks guard the steps they protect through the scan's
    /// own sequence: an unsupported source resolves and pulls nothing, a
    /// reference naming another major release is never pulled, any other
    /// reference reaches the base read, and a refused base never reaches
    /// collection.
    #[test]
    fn release_checks_stop_the_scan_before_the_step_they_protect() {
        use inspectah_collect::baseline::ImageSource;
        use inspectah_collect::executor::mock::MockExecutor;
        use inspectah_core::traits::executor::ExecResult;

        #[derive(Debug, PartialEq)]
        enum Ends {
            Collects,
            RefusesSource,
            RefusesTarget,
        }
        const RHEL8: &str = "ID=rhel\nNAME=\"Red Hat Enterprise Linux\"\nVERSION_ID=\"8.10\"\n";
        const RHEL9: &str = "ID=rhel\nNAME=\"Red Hat Enterprise Linux\"\nVERSION_ID='9.8'\n";
        const RHEL96: &str = "ID=rhel\nNAME=\"Red Hat Enterprise Linux\"\nVERSION_ID=\"9.6\"\n";
        const RHEL10: &str = "ID=rhel\nNAME=\"Red Hat Enterprise Linux\"\nVERSION_ID=\"10.2\"\n";
        const FEDORA41: &str = "ID=fedora\nNAME=\"Fedora Linux\"\nVERSION_ID=41\n";
        const UBLUE: &str = r#"{"image-ref": "ghcr.io/ublue-os/bluefin:41"}"#;
        let digest = format!("quay.io/example/base@sha256:{}", "a".repeat(64));

        struct Case<'a> {
            name: &'a str,
            host: &'a str,
            ublue: Option<&'a str>,
            bootc: Option<&'a str>,
            base_image: Option<&'a str>,
            base: &'a str,
            pulled: bool,
            ends: Ends,
        }
        let cases = [
            Case {
                name: "rhel8 default",
                host: RHEL8,
                ublue: None,
                bootc: None,
                base_image: None,
                base: RHEL96,
                pulled: false,
                ends: Ends::RefusesSource,
            },
            Case {
                name: "rhel8 --base-image",
                host: RHEL8,
                ublue: None,
                bootc: None,
                base_image: Some("registry.redhat.io/rhel9/rhel-bootc:9.6"),
                base: RHEL96,
                pulled: false,
                ends: Ends::RefusesSource,
            },
            Case {
                name: "rhel9 default",
                host: RHEL9,
                ublue: None,
                bootc: None,
                base_image: None,
                base: RHEL96,
                pulled: true,
                ends: Ends::Collects,
            },
            Case {
                name: "rhel9 --base-image rhel10",
                host: RHEL9,
                ublue: None,
                bootc: None,
                base_image: Some("registry.redhat.io/rhel10/rhel-bootc:latest"),
                base: RHEL10,
                pulled: false,
                ends: Ends::RefusesTarget,
            },
            Case {
                name: "rhel9 bootc status stream10",
                host: RHEL9,
                ublue: None,
                bootc: Some("quay.io/centos-bootc/centos-bootc:stream10"),
                base_image: None,
                base: RHEL10,
                pulled: false,
                ends: Ends::RefusesTarget,
            },
            Case {
                name: "rhel9 unnamed base of 10",
                host: RHEL9,
                ublue: None,
                bootc: None,
                base_image: Some("quay.io/example/base:latest"),
                base: RHEL10,
                pulled: true,
                ends: Ends::RefusesTarget,
            },
            Case {
                name: "rhel9 unnamed base of 9",
                host: RHEL9,
                ublue: None,
                bootc: None,
                base_image: Some("quay.io/example/base:latest"),
                base: RHEL96,
                pulled: true,
                ends: Ends::Collects,
            },
            Case {
                name: "rhel9 digest",
                host: RHEL9,
                ublue: None,
                bootc: None,
                base_image: Some(digest.as_str()),
                base: RHEL96,
                pulled: true,
                ends: Ends::Collects,
            },
            Case {
                name: "fedora41 universal blue",
                host: FEDORA41,
                ublue: Some(UBLUE),
                bootc: None,
                base_image: None,
                base: FEDORA41,
                pulled: true,
                ends: Ends::Collects,
            },
        ];

        for Case {
            name,
            host,
            ublue,
            bootc,
            base_image,
            base,
            pulled,
            ends,
        } in cases
        {
            let mut exec = MockExecutor::new().with_file("/etc/os-release", host);
            if let Some(json) = ublue {
                exec = exec.with_file("/usr/share/ublue-os/image-info.json", json);
            }
            if let Some(image) = bootc {
                let status = format!(
                    r#"{{"status":{{"booted":{{"image":{{"image":{{"image":"{image}"}}}}}}}}}}"#
                );
                exec = exec.with_command(
                    "bootc status --json",
                    ExecResult {
                        stdout: status,
                        ..Default::default()
                    },
                );
            }
            let mut pulls = Vec::new();
            let mut pull = |norm: &NormalizedImageRef| {
                pulls.push(norm.as_str().to_string());
                ExtractedBaseline {
                    data: BaselineData {
                        image_digest: "sha256:0".into(),
                        packages: Default::default(),
                        extracted_at: String::new(),
                        release: OsRelease::parse(base),
                        accounts: Default::default(),
                        paths: Default::default(),
                        installs_weak_deps: true,
                        selinux: Default::default(),
                        locale: Default::default(),
                    },
                    source: ImageSource::Local,
                    warnings: Vec::new(),
                }
            };

            let result = prepare_baseline(&exec, base_image, &mut pull);
            let got = match result {
                Ok(_) => Ends::Collects,
                Err(BaselineStop::Refused(ScanRefusal::SourceReleaseUnsupported { .. })) => {
                    Ends::RefusesSource
                }
                Err(BaselineStop::Refused(ScanRefusal::TargetMajorMismatch { .. })) => {
                    Ends::RefusesTarget
                }
                Err(other) => panic!("{name}: {other:?}"),
            };
            assert_eq!(got, ends, "{name}");
            assert_eq!(!pulls.is_empty(), pulled, "{name}: pulled {pulls:?}");
            if ends == Ends::RefusesSource {
                // Nothing past the host's os-release was read or run.
                assert_eq!(
                    exec.event_log(),
                    vec!["read_file: /etc/os-release".to_string()],
                    "{name}"
                );
            }
        }
    }
}
