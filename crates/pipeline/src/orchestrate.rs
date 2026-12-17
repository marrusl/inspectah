//! Pipeline orchestration — chains collect -> validate -> redact -> render -> tarball.
//!
//! Provides the top-level `run_pipeline` function used by both the CLI and E2E tests.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use inspectah_collect::inspectors::rpm::repoless::scan_dnf_cache_for_repoless;
use inspectah_core::baseline::{BaselineData, TargetImageIdentity};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::Executor;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::system::SourceSystem;

use crate::collect::collect;
use crate::redaction::engine::{RedactOptions, redact};
use crate::render;
use crate::render::tarball::{create_tarball, get_output_stamp};
use crate::validate::validate;

/// Errors from pipeline orchestration.
#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("validation failed: {0}")]
    Validation(#[from] crate::validate::ValidationError),
    #[error("render failed: {0}")]
    Render(#[from] inspectah_core::traits::renderer::RenderError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Pack(#[from] crate::render::tarball::PackError),
}

/// The scan's last snapshot changes, run after redaction (or after
/// `--no-redaction` marks the snapshot raw) and before anything
/// serializes or renders it: the repo-less cache annotation, the scan's
/// defaults (`decide_host`), then the reconciliation passes,
/// `settle_repo_ownership` and the generated-timer pass. No later step
/// writes a disposition. The scan command and [`run_pipeline`] both call
/// it, so the two paths cannot drift.
///
/// - The dnf cache pass writes `repoless_annotation`, which the defaults
///   read: without it a repo-less package routes by name and is not given
///   `unknown_provenance`. A dnf query it could not run is a scan warning;
///   when the rpm collector's `dnf makecache` did not finish
///   (`RpmSection::metadata_refresh`, set by the collector), it runs none.
/// - `decide_host` writes every single-host default, and must follow
///   every step that writes `repoless_annotation`.
/// - Redaction rewrites repo file content after collection, so a
///   `gpgkey=` reference that matched a credential pattern no longer names
///   its key. Settling repo ownership again excludes such a key, which no
///   stored repo file names any more, and keeps every config twin shadowed.
/// - A generated timer follows its cron job's decision.
/// - Last, once every decision is written: a warning for each
///   Containerfile instruction that holds hidden characters, so the
///   operator learns of them outside the file.
pub fn finish_scan(snapshot: &mut InspectionSnapshot, executor: &dyn Executor) {
    if let Some(rpm) = snapshot.rpm.as_mut() {
        let refresh = rpm.metadata_refresh;
        let warnings = scan_dnf_cache_for_repoless(executor, rpm, refresh);
        snapshot.warnings.extend(warnings);
    }
    crate::defaults::decide_host(snapshot);
    inspectah_core::repo_ownership::settle_repo_ownership(snapshot);
    crate::defaults::exclude_timers_of_excluded_cron_jobs(snapshot);
    let hidden = render::containerfile::hidden_character_warnings(snapshot);
    snapshot.warnings.extend(hidden);
}

/// Run the full pipeline: collect -> validate -> redact -> render -> tarball,
/// compared with `baseline`, read from `target`.
///
/// Returns the final snapshot (post-redaction) and the path to the tarball.
pub fn run_pipeline(
    source: &SourceSystem,
    executor: &inspectah_core::machine_state::ScreenedExecutor<'_>,
    inspectors: &[Box<dyn Inspector>],
    (target, baseline): (&TargetImageIdentity, &BaselineData),
    output_dir: &Path,
    hostname: &str,
) -> Result<(InspectionSnapshot, std::path::PathBuf), PipelineError> {
    // Collect
    let collected = collect(
        source,
        executor,
        inspectors,
        target,
        baseline,
        &NullProgress,
        &AtomicBool::new(false),
    );

    // Validate
    let validated = validate(collected)?;

    // Redact
    let mut snapshot = validated.state.snapshot;
    redact(&mut snapshot, &RedactOptions::default());
    finish_scan(&mut snapshot, executor);

    // Render all artifacts
    let render_context = RenderContext { target: None };
    render::render_all(&snapshot, &render_context, output_dir)?;

    // Stage the cached RPMs the Containerfile's repo-less block copies,
    // as the scan command does, so no `COPY` names a missing file.
    for line in render::repoless::write_cached_rpms(&snapshot, output_dir)? {
        eprintln!("Warning: {line}");
    }

    // Create tarball
    let stamp = get_output_stamp(hostname);
    let tarball_path = output_dir
        .parent()
        .unwrap_or(output_dir)
        .join(format!("{stamp}.tar.gz"));

    create_tarball(
        output_dir,
        &tarball_path,
        &stamp,
        &crate::archive::ArchiveLimits::SCAN,
    )?;

    Ok((snapshot, tarball_path))
}
