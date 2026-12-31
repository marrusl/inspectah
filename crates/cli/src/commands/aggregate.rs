//! `inspectah aggregate` top-level command.
//!
//! Combines multiple host scan tarballs into a single aggregate snapshot.

use anyhow::{Context, Result, bail};
use clap::Args;
use std::path::{Path, PathBuf};

use inspectah_core::aggregate::validate::{
    AggregateValidationError, AggregateWarning, HostIdentity,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::aggregate::TargetAgreement;
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::archive::{ArchiveError, ArchiveLimits};
use inspectah_pipeline::defaults::{decide_fleet, merge_fleet};
use inspectah_pipeline::fleet_input::{self, FleetInputError};
use inspectah_pipeline::fleet_payloads::{FLEET_PAYLOAD_STORE_DIR, PayloadStore, PayloadWarning};
use inspectah_pipeline::render;
use inspectah_pipeline::render::not_carried::not_carried_notice;
use inspectah_pipeline::render::sensitivity::{export_stem, unmarked_name_line};
use inspectah_pipeline::render::tarball::{create_tarball, get_output_stamp};
use inspectah_pipeline::render::unmanaged::stage_fleet_unmanaged;

#[derive(Debug, Args)]
pub struct AggregateArgs {
    /// Input tarballs or directory containing tarballs
    pub inputs: Vec<PathBuf>,

    /// Override the target image reference for baseline comparison
    #[arg(long)]
    pub target_image: Option<String>,

    /// Output directory for the aggregate tarball
    #[arg(long)]
    pub output_dir: Option<PathBuf>,

    /// Output file path for the aggregate tarball
    #[arg(long, short = 'o')]
    pub output_file: Option<PathBuf>,

    /// Write JSON snapshot instead of tarball (to stdout, --output-file, or --output-dir)
    #[arg(long)]
    pub json_only: bool,

    /// Treat warnings as errors
    #[arg(long)]
    pub strict: bool,

    /// Show per-host detail in output
    #[arg(long, short)]
    pub verbose: bool,

    /// Acknowledge that the merged output may contain sensitive data (subscription certs, password hashes, SSH keys)
    #[arg(long = "ack-sensitive", visible_alias = "acknowledge-sensitive")]
    pub ack_sensitive: bool,
}

/// Entry point for `inspectah aggregate`.
pub fn run_aggregate_command(args: &AggregateArgs) -> Result<()> {
    run_aggregate(args)
}

// ---------------------------------------------------------------------------
// Aggregate implementation
// ---------------------------------------------------------------------------

/// A successfully loaded host tarball.
struct HostInput {
    path: PathBuf,
    snapshot: InspectionSnapshot,
}

fn run_aggregate(args: &AggregateArgs) -> Result<()> {
    // --- Flag validation ---
    if args.output_file.is_some() && args.output_dir.is_some() {
        bail!("--output-file and --output-dir are mutually exclusive");
    }

    // --- Step 1: Resolve inputs ---
    let (tarball_paths, label) = resolve_inputs(args)?;

    if tarball_paths.is_empty() {
        bail!("no tarball files found");
    }

    // --- Step 2: Load snapshots from tarballs ---
    let mut hosts = load_inputs(&tarball_paths, &ArchiveLimits::SCAN)?;

    // --- Step 3: Check for sensitive data in input snapshots ---
    let has_sensitive = hosts.iter().any(|h| h.snapshot.sensitive_snapshot);

    if has_sensitive && !args.ack_sensitive {
        // Collect which types of sensitive data are present
        let mut sensitive_types = std::collections::HashSet::new();
        for snapshot in hosts.iter().map(|h| &h.snapshot) {
            if snapshot.preserved_subscription {
                sensitive_types.insert("subscription certs");
            }
            if snapshot.preserved_credentials {
                sensitive_types.insert("password hashes");
            }
            if snapshot.preserved_ssh_keys {
                sensitive_types.insert("SSH keys");
            }
            if snapshot.is_unredacted() {
                sensitive_types.insert("unredacted secrets");
            }
        }

        let type_list: Vec<&str> = sensitive_types.into_iter().collect();
        let type_list_str = type_list.join(", ");

        bail!(
            "Aggregate contains snapshots with sensitive data ({}).\n\
             To export, re-run with --ack-sensitive",
            type_list_str
        );
    }

    // --- Step 3.5: Read each input's unmanaged payloads (spec § 6.2) and cached RPMs ---
    // In hostname order, so the store keeps each key's bytes from the
    // first host that holds them. Every input's rows then record whether
    // any input held their key's bytes, before the merge decides which
    // entries are offered.
    hosts.sort_by_cached_key(|h| HostIdentity::of(&h.snapshot));
    let store_dir = tempfile::tempdir().context("failed to create temp directory")?;
    let mut store = PayloadStore::new(store_dir.path().to_path_buf());
    let payload_warnings = read_payloads(&mut store, &hosts, &ArchiveLimits::SCAN)?;
    let snapshots: Vec<InspectionSnapshot> = hosts
        .into_iter()
        .map(|mut h| {
            store.record_held(&mut h.snapshot);
            h.snapshot
        })
        .collect();

    // --- Step 3.6: Merge snapshots ---
    let (facts, warnings) = merge_fleet(snapshots, Some(&label), args.target_image.as_deref())
        .map_err(|errors| format_validation_errors(&errors))?;
    // Both output paths, the JSON and the tarball, write exactly what the
    // fleet pass returns.
    let merged = decide_fleet(facts);

    // --- Step 4: Collect all warnings (core + CLI-layer) ---
    let mut all_warnings: Vec<String> = Vec::new();

    for w in &warnings {
        all_warnings.push(format_warning(w));
    }
    all_warnings.extend(payload_warnings.iter().map(ToString::to_string));

    // Print warnings
    for w in &all_warnings {
        eprintln!("warning: {w}");
    }

    // --strict: promote warnings to errors.
    let warning_count = all_warnings.len();
    if args.strict && warning_count > 0 {
        bail!("aborting due to --strict: {warning_count} warning(s)");
    }

    // --- Step 5: JSON-only output mode ---
    if args.json_only {
        let json = merged
            .to_validated_json()
            .context("failed to write the merged snapshot")?;

        if let Some(path) = &args.output_file {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent).context("failed to create output directory")?;
            }
            std::fs::write(path, &json)
                .with_context(|| format!("failed to write {}", path.display()))?;
            eprintln!("Snapshot written to {}", path.display());
        } else if let Some(dir) = &args.output_dir {
            std::fs::create_dir_all(dir).context("failed to create output directory")?;
            let path = dir.join("inspection-snapshot.json");
            std::fs::write(&path, &json)
                .with_context(|| format!("failed to write {}", path.display()))?;
            eprintln!("Snapshot written to {}", path.display());
        } else {
            println!("{json}");
        }
        return Ok(());
    }

    // --- Step 6: Render all artifacts to temp dir ---
    // Removed even when it stages directories without the owner write bit.
    let render_dir = inspectah_pipeline::staging::StagingDir::new()
        .context("failed to create temp directory")?;

    let render_context = RenderContext { target: None };
    // The tree is `render_all`'s plus the fleet's payloads, which refine's
    // export stages with the same function, so the tarball equals an
    // untouched refine export of it (spec § 12.2). The baseline and
    // whether it is provisional are in the audit report's aggregate
    // summary.
    render::render_all(&merged, &render_context, render_dir.path()).context("render failed")?;
    // The offered payloads' store, then the fleet's `unmanaged/` staged
    // from it by the function refine's export of a fleet calls too.
    store
        .write_fleet_store(&merged, render_dir.path())
        .context("failed to write the fleet payload store")?;
    // The cached repo-less RPMs, which refine's export extracts from here.
    store
        .write_fleet_rpms(&merged, render_dir.path())
        .context("failed to write the fleet's repo-less RPMs")?;
    // The aggregate command stages no upload, so it proves none.
    stage_fleet_unmanaged(
        &merged,
        &render_dir.path().join(FLEET_PAYLOAD_STORE_DIR),
        render_dir.path(),
        &inspectah_core::types::verified_upload::VerifiedUploads::new(),
    )
    .context("failed to stage the fleet's unmanaged payloads")?;

    // --- Step 7: Create tarball ---
    let stamp = export_stem(get_output_stamp(&stamp_prefix(&label)), &merged);
    let tarball_name = format!("{stamp}.tar.gz");

    let tarball_path = if let Some(path) = &args.output_file {
        path.clone()
    } else if let Some(dir) = &args.output_dir {
        dir.join(&tarball_name)
    } else {
        PathBuf::from(&tarball_name)
    };

    if let Some(parent) = tarball_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).context("failed to create output directory")?;
    }

    create_tarball(
        render_dir.path(),
        &tarball_path,
        &stamp,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .with_context(|| format!("failed to create tarball at {}", tarball_path.display()))?;

    // --- Step 8: Output summary ---
    let aggregate_meta = merged.aggregate_meta.as_ref();
    let host_count = aggregate_meta.map_or(0, |m| m.host_count);
    let pkg_count = merged.rpm.as_ref().map_or(0, |r| r.packages_added.len());
    let config_count = merged.config.as_ref().map_or(0, |c| c.files.len());
    let svc_count = merged.units.as_ref().map_or(0, |s| s.state_changes.len());

    eprintln!("{}", summary_line(&label, host_count));

    // Report baseline provenance
    {
        let target_image = &merged.target_image;
        let provenance = TargetAgreement::of(
            aggregate_meta.is_some_and(|meta| meta.baseline_provisional),
            &target_image.strategy,
        );
        eprintln!(
            "Baseline ({}): {}",
            provenance.word(),
            target_image.image_ref
        );
    }

    eprintln!("Merged: {pkg_count} packages, {config_count} config files, {svc_count} services");

    if args.verbose
        && let Some(meta) = aggregate_meta
    {
        eprintln!("Hosts:");
        for hostname in &meta.hostnames {
            eprintln!("  - {hostname}");
        }
        if !meta.section_host_counts.is_empty() {
            eprintln!("Section coverage:");
            for (section, count) in &meta.section_host_counts {
                eprintln!("  {section}: {count}/{host_count} hosts");
            }
        }
    }

    eprintln!("Output: {}", tarball_path.display());
    if merged.is_unredacted() {
        eprintln!(
            "\u{26a0}  Unredacted: at least one host in this fleet was scanned with --no-redaction"
        );
        if let Some(line) = unmarked_name_line(&merged, &tarball_path) {
            eprintln!("{line}");
        }
    }

    // Last, as the scan prints it: the fleet export's audit report and
    // Containerfile, which the notice points at, are in this tarball.
    // A fleet merge stages no upload, so it proves none.
    if let Some(notice) = not_carried_notice(&merged, &VerifiedUploads::new()) {
        eprintln!("{notice}");
    }
    for notice in inspectah_pipeline::render::machine_state::export_notices(&merged) {
        eprintln!("{notice}");
    }
    // The repo notices: an entry no copied repo file names. A scan or an
    // aggregate has no refine exclusion, so no shared-file notice.
    for notice in inspectah_pipeline::render::repo_owned::export_notices(
        &merged,
        &inspectah_pipeline::render::configtree::staged_writes(&merged),
        &Default::default(),
    ) {
        eprintln!("{notice}");
    }
    // The hosts' changes the image leaves out and the accounts whose ids
    // differ (convergence spec § 10), the lines refine's export sends.
    for notice in inspectah_pipeline::render::fleet_notices::export_warnings(&merged) {
        eprintln!("{notice}");
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Input resolution
// ---------------------------------------------------------------------------

/// The fleet label when the inputs do not name one: tarball arguments, or
/// a directory with no name of its own. The HTML report and refine's
/// export show it as the fleet's name.
const DEFAULT_LABEL: &str = "aggregate";

/// The output stamp's prefix: `aggregate-` and the label, or `aggregate`
/// alone for the default label, so the file name does not say it twice.
fn stamp_prefix(label: &str) -> String {
    if label == DEFAULT_LABEL {
        DEFAULT_LABEL.to_string()
    } else {
        format!("aggregate-{label}")
    }
}

/// The summary's first line, naming the label unless it is the default.
fn summary_line(label: &str, host_count: usize) -> String {
    if label == DEFAULT_LABEL {
        format!("Aggregate ({host_count} hosts)")
    } else {
        format!("Aggregate: {label} ({host_count} hosts)")
    }
}

/// Resolve CLI arguments into a list of tarball paths and a label.
fn resolve_inputs(args: &AggregateArgs) -> Result<(Vec<PathBuf>, String)> {
    // Mode 1: Single directory input
    if args.inputs.len() == 1 && args.inputs[0].is_dir() {
        let dir = &args.inputs[0];
        let label = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(DEFAULT_LABEL)
            .to_string();

        let mut paths = list_tarballs_in_dir(dir)?;
        paths.sort();

        return Ok((paths, label));
    }

    // Mode 2: Multiple explicit tarball paths
    if !args.inputs.is_empty() {
        let label = DEFAULT_LABEL.to_string();
        let paths = args.inputs.clone();

        return Ok((paths, label));
    }

    bail!("no inputs specified: provide tarball paths or a directory");
}

/// List `.tar.gz` files in a directory (non-recursive).
fn list_tarballs_in_dir(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut tarballs = Vec::new();

    let entries = std::fs::read_dir(dir)
        .with_context(|| format!("failed to read directory {}", dir.display()))?;

    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.is_file()
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.ends_with(".tar.gz")
        {
            tarballs.push(path);
        }
    }

    Ok(tarballs)
}

// ---------------------------------------------------------------------------
// Tarball loading
// ---------------------------------------------------------------------------

/// Each input's snapshot, held to `limits`. An input past a limit fails
/// the run at once: a tarball no reader accepts is not one to merge
/// around. Every other failure fails the run too, once each input is
/// read, with every refused input named.
fn load_inputs(paths: &[PathBuf], limits: &ArchiveLimits) -> Result<Vec<HostInput>> {
    let mut hosts = Vec::new();
    // Inputs that do not parse, or that load but were not compared with a
    // base of their own major: a fleet cannot be built without them, so
    // they stop the run, every one named by its file name alone.
    let mut refused = Vec::new();
    for path in paths {
        let name = path.file_name().unwrap_or(path.as_os_str()).display();
        match fleet_input::load_snapshot(path, limits) {
            Ok(snapshot) => hosts.push(HostInput {
                path: path.clone(),
                snapshot,
            }),
            // The error names the file already, by its name alone.
            Err(FleetInputError::Archive(e @ ArchiveError::Limit { .. })) => return Err(e.into()),
            // As is the reader's every other refusal.
            Err(FleetInputError::Archive(e)) => {
                refused.push(inspectah_pipeline::archive::error_text(&e))
            }
            Err(FleetInputError::Refused(refusal)) => refused.push(format!("{name}: {refusal}")),
            Err(e @ FleetInputError::Parse(_)) => refused.push(format!("{name}: {e}")),
        }
    }
    if !refused.is_empty() {
        bail!("inputs refused:\n  {}", refused.join("\n  "));
    }
    Ok(hosts)
}

/// Read every host's unmanaged payloads and cached RPMs into `store`, in
/// the order given, held to `limits`. A read past a limit fails the run;
/// every other problem is a warning.
fn read_payloads(
    store: &mut PayloadStore,
    hosts: &[HostInput],
    limits: &ArchiveLimits,
) -> Result<Vec<PayloadWarning>> {
    let mut warnings = Vec::new();
    for host in hosts {
        // A host label is not unique (two unnamed hosts, or one host
        // scanned twice); the input's path is.
        let name = format!(
            "{} ({})",
            HostIdentity::of(&host.snapshot),
            host.path.display()
        );
        // The error names the file already, by its name alone.
        let read = store.read_input_with_limits(&host.path, &host.snapshot, &name, limits)?;
        warnings.extend(read);
    }
    Ok(warnings)
}

#[cfg(test)]
/// The snapshot in a host tarball, at the production limits.
fn load_snapshot_from_tarball(tarball_path: &Path) -> Result<InspectionSnapshot> {
    Ok(fleet_input::load_snapshot(
        tarball_path,
        &ArchiveLimits::SCAN,
    )?)
}

// ---------------------------------------------------------------------------
// Warning / error formatting
// ---------------------------------------------------------------------------

fn format_warning(w: &AggregateWarning) -> String {
    match w {
        AggregateWarning::StaleScanDates { spread_description } => {
            format!("stale scan dates: {spread_description}")
        }
        AggregateWarning::UnreadableScanDates { hosts, scans } => {
            format!(
                "scan dates could not be read: {} ({} of {scans} scans); the stale scan dates check did not include them",
                hosts.join(", "),
                hosts.len()
            )
        }
        AggregateWarning::BaselineConflict {
            distribution,
            selected,
        } => {
            let dist: Vec<String> = distribution
                .iter()
                .map(|(img, count)| format!("{img} ({count})"))
                .collect();
            format!(
                "baseline conflict: selected {selected} from [{}]",
                dist.join(", ")
            )
        }
        AggregateWarning::MinorVersionSpread { versions } => {
            format!("minor version spread: {}", versions.join(", "))
        }
        AggregateWarning::SystemTypeMismatch { types } => {
            format!("system type mismatch: {}", types.join(", "))
        }
        AggregateWarning::Inputs(warning) => inspectah_core::catalog::sentence(warning),
    }
}

fn format_validation_errors(errors: &[AggregateValidationError]) -> anyhow::Error {
    let msgs: Vec<String> = errors
        .iter()
        .map(|e| match e {
            AggregateValidationError::TooFewSnapshots { count } => {
                format!("too few snapshots: {count} (need at least 2)")
            }
            AggregateValidationError::SchemaVersionMismatch { versions } => {
                format!("schema version mismatch: {:?}", versions)
            }
            AggregateValidationError::DuplicateHostname { hostname } => {
                format!("duplicate hostname: {hostname}")
            }
            AggregateValidationError::ReservedHostname { hostname } => {
                format!(
                    "hostname {hostname:?} begins with `<`, which aggregate reserves for hosts with no hostname; correct meta.hostname in that snapshot or re-scan the host"
                )
            }
            AggregateValidationError::DuplicateUnnamedScan {
                scanned_at: Some(ts),
            } => {
                format!(
                    "the same snapshot appears more than once: a snapshot with no hostname, scanned at {ts}, is given twice with identical content"
                )
            }
            AggregateValidationError::DuplicateUnnamedScan { scanned_at: None } => {
                "the same snapshot appears more than once: a snapshot with no hostname and no scan timestamp is given twice with identical content".to_string()
            }
            AggregateValidationError::ArchitectureMismatch { architectures } => {
                format!("architecture mismatch: {}", architectures.join(", "))
            }
            AggregateValidationError::EmptySnapshot { hostname } => {
                format!("empty snapshot: {hostname}")
            }
            AggregateValidationError::OsMajorVersionMismatch { versions } => {
                format!("OS major version mismatch: {}", versions.join(", "))
            }
            AggregateValidationError::Inputs(refusal) => inspectah_core::catalog::sentence(refusal),
        })
        .collect();

    anyhow::anyhow!("aggregate validation failed:\n  {}", msgs.join("\n  "))
}

#[cfg(test)]
mod tests {
    mod current_dispositions {
        include!("../../../core/tests/support/current_dispositions.rs");
    }

    use super::*;

    /// The default label is not said twice in the file name or the
    /// summary line; a directory's name still follows `aggregate-`.
    #[test]
    fn the_default_label_is_not_repeated() {
        let cases = [
            (DEFAULT_LABEL, "aggregate", "Aggregate (2 hosts)"),
            ("scans", "aggregate-scans", "Aggregate: scans (2 hosts)"),
            ("web", "aggregate-web", "Aggregate: web (2 hosts)"),
        ];
        for (label, prefix, summary) in cases {
            assert_eq!(stamp_prefix(label), prefix, "{label}");
            assert_eq!(summary_line(label, 2), summary, "{label}");
        }
    }

    /// The unreadable-dates warning names the hosts and says the stale
    /// check left them out, apart from the stale scan dates warning.
    #[test]
    fn unreadable_scan_dates_warning_names_the_hosts() {
        let text = format_warning(&AggregateWarning::UnreadableScanDates {
            hosts: vec!["host-2".into(), "host-3".into()],
            scans: 3,
        });
        assert_eq!(
            text,
            "scan dates could not be read: host-2, host-3 (2 of 3 scans); \
             the stale scan dates check did not include them"
        );
    }

    /// A host tarball in `dir` holding a snapshot for `hostname`, then each
    /// of `extra` as a regular member below the top directory. Returns its
    /// path and its uncompressed length.
    fn host_tarball(dir: &Path, hostname: &str, extra: &[(&str, &[u8])]) -> (PathBuf, u64) {
        host_tarball_of(dir, hostname, |json| json, extra)
    }

    /// The snapshot's JSON with its `baseline` removed, as a snapshot
    /// written before the base was required.
    fn without_baseline(mut json: serde_json::Value) -> serde_json::Value {
        json.as_object_mut()
            .expect("a snapshot is an object")
            .remove("baseline");
        json
    }

    /// [`host_tarball`], with `finish` applied to the snapshot's JSON
    /// before it is written.
    fn host_tarball_of(
        dir: &Path,
        hostname: &str,
        finish: fn(serde_json::Value) -> serde_json::Value,
        extra: &[(&str, &[u8])],
    ) -> (PathBuf, u64) {
        let mut snap = InspectionSnapshot::new();
        snap.meta
            .insert("hostname".into(), serde_json::json!(hostname));
        let snap = crate::own_base::with_own_base(snap);
        let json = serde_json::to_vec(&finish(serde_json::to_value(&snap).unwrap())).unwrap();
        let mut builder = tar::Builder::new(Vec::new());
        let members = std::iter::once(("inspection-snapshot.json", json.as_slice()))
            .chain(extra.iter().copied());
        for (name, data) in members {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(data.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, format!("{hostname}/{name}"), data)
                .unwrap();
        }
        let tar_bytes = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &tar_bytes).unwrap();
        let path = dir.join(format!("{hostname}.tar.gz"));
        std::fs::write(&path, gz.finish().unwrap()).unwrap();
        (path, tar_bytes.len() as u64)
    }

    /// A refusal of the inputs prints the catalog's sentence.
    #[test]
    fn an_input_refusal_prints_the_catalog_sentence() {
        use inspectah_core::aggregate::validate::InputRefusal;
        let refusal = InputRefusal::TargetImageNotScanned {
            target_image: "quay.io/centos-bootc/centos-bootc:stream9".into(),
            scanned: vec!["registry.redhat.io/rhel9/rhel-bootc:latest".into()],
        };
        let text = format_validation_errors(&[AggregateValidationError::Inputs(refusal.clone())])
            .to_string();
        assert_eq!(
            text,
            format!(
                "aggregate validation failed:\n  {}",
                inspectah_core::catalog::sentence(&refusal)
            )
        );
    }

    /// An input not compared with a base stops the run before anything
    /// merges, every such input named by its file name alone with the
    /// catalog's sentence; it is never skipped as an unparseable file.
    #[test]
    fn an_input_not_compared_with_a_base_fails_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let (good, _) = host_tarball(dir.path(), "host-a", &[]);
        let (bare_b, _) = host_tarball_of(dir.path(), "host-b", without_baseline, &[]);
        let (bare_c, _) = host_tarball_of(dir.path(), "host-c", without_baseline, &[]);
        let err = match load_inputs(&[good, bare_b, bare_c], &ArchiveLimits::SCAN) {
            Ok(_) => panic!("inputs with no base loaded"),
            Err(e) => format!("{e:#}"),
        };
        let sentence = inspectah_core::catalog::sentence(
            &inspectah_core::snapshot::SnapshotRefusalKind::SnapshotWithoutBaseline,
        );
        for name in ["host-b.tar.gz", "host-c.tar.gz"] {
            assert!(err.contains(&format!("{name}: {sentence}")), "{err}");
        }
        assert!(!err.contains("host-a"), "{err}");
        assert!(!err.contains(&dir.path().display().to_string()), "{err}");
    }

    /// An input that does not parse stops the run like a refused one:
    /// every input that failed is listed with its file name alone and
    /// its error, before anything merges. It is never skipped.
    #[test]
    fn an_input_that_does_not_parse_fails_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let (good, _) = host_tarball(dir.path(), "host-a", &[]);
        let broken = dir.path().join("broken.tar.gz");
        std::fs::write(&broken, b"not a tarball").unwrap();
        let (bare, _) = host_tarball_of(dir.path(), "host-b", without_baseline, &[]);
        let err = match load_inputs(&[good, broken, bare], &ArchiveLimits::SCAN) {
            Ok(_) => panic!("an input that does not parse was skipped"),
            Err(e) => format!("{e:#}"),
        };
        let line = err
            .lines()
            .find(|l| l.contains("broken.tar.gz"))
            .unwrap_or_else(|| panic!("the input is named:\n{err}"));
        assert!(
            line.len() > "  broken.tar.gz: ".len(),
            "with its error: {err}"
        );
        assert!(
            err.contains("host-b.tar.gz"),
            "the refusal is listed too: {err}"
        );
        assert!(!err.contains("host-a"), "{err}");
        assert!(!err.contains(&dir.path().display().to_string()), "{err}");
    }

    /// A read past a limit, of a snapshot or of the payloads, fails the
    /// run naming the file (by its name alone), the limit and the member;
    /// it is never one of the warnings `--strict` counts.
    #[test]
    fn limit_breach_fails_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let (over, _) = host_tarball(dir.path(), "host-a", &[("misc/a", b""), ("misc/b", b"")]);
        let limits = ArchiveLimits {
            members: 2,
            ..ArchiveLimits::SCAN
        };
        let err = match load_inputs(std::slice::from_ref(&over), &limits) {
            Ok(_) => panic!("an input past the member count loaded"),
            Err(e) => format!("{e:#}"),
        };
        // The file name once, never its directory.
        let directory = dir.path().display().to_string();
        assert_eq!(err.matches("host-a.tar.gz").count(), 1, "{err}");
        assert!(!err.contains(&directory), "{err}");
        assert!(err.contains("member count limit of 2"), "{err}");
        assert!(err.contains("misc/b"), "{err}");

        let payload = vec![b'p'; 4096];
        let (input, len) = host_tarball(dir.path(), "host-b", &[("unmanaged/opt/x", &payload)]);
        let hosts = vec![HostInput {
            snapshot: fleet_input::load_snapshot(&input, &ArchiveLimits::SCAN).unwrap(),
            path: input,
        }];
        let store_dir = tempfile::tempdir().unwrap();
        let mut store = PayloadStore::new(store_dir.path().to_path_buf());
        let limits = ArchiveLimits {
            stream_bytes: len - 1,
            ..ArchiveLimits::SCAN
        };
        let err = match read_payloads(&mut store, &hosts, &limits) {
            Ok(w) => panic!("a payload read past the stream limit passed: {w:?}"),
            Err(e) => format!("{e:#}"),
        };
        assert_eq!(err.matches("host-b.tar.gz").count(), 1, "{err}");
        assert!(!err.contains(&directory), "{err}");
        assert!(err.contains("decompressed stream limit"), "{err}");
        assert!(err.contains("unmanaged/opt/x"), "{err}");
        assert_eq!(
            std::fs::read_dir(store_dir.path()).unwrap().count(),
            0,
            "nothing from the input is held"
        );
    }

    // -----------------------------------------------------------------------
    // Aggregate init metadata extraction regression tests
    // -----------------------------------------------------------------------

    /// Build a .tar.gz containing a single `inspection-snapshot.json` with
    /// the given JSON value. Returns the path to the tarball.
    fn make_test_tarball(dir: &Path, name: &str, json: &serde_json::Value) -> PathBuf {
        let tarball_path = dir.join(name);
        let file = std::fs::File::create(&tarball_path).unwrap();
        let gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut builder = tar::Builder::new(gz);

        let json_bytes = crate::own_base::own_base_json(&json.to_string()).into_bytes();
        let mut header = tar::Header::new_gnu();
        header.set_size(json_bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();

        builder
            .append_data(
                &mut header,
                "host-a/inspection-snapshot.json",
                &json_bytes[..],
            )
            .unwrap();
        builder.finish().unwrap();

        tarball_path
    }

    // -----------------------------------------------------------------------
    // --json-only output matrix regression tests
    // -----------------------------------------------------------------------

    /// Helper: build AggregateArgs with specific output flags.
    fn make_aggregate_args(
        output_file: Option<PathBuf>,
        output_dir: Option<PathBuf>,
        json_only: bool,
    ) -> AggregateArgs {
        AggregateArgs {
            inputs: vec![],
            target_image: None,
            output_dir,
            output_file,
            json_only,
            strict: false,
            verbose: false,
            ack_sensitive: false,
        }
    }

    /// `scan` takes `-o` for its output file, so `aggregate` takes it too.
    #[test]
    fn short_o_sets_the_output_file() {
        use clap::Parser;
        #[derive(Parser)]
        struct Wrapper {
            #[command(flatten)]
            args: AggregateArgs,
        }
        let parsed = Wrapper::try_parse_from(["aggregate", "-o", "/tmp/out.tar.gz", "/srv/scans"])
            .expect("-o parses");
        assert_eq!(
            parsed.args.output_file,
            Some(PathBuf::from("/tmp/out.tar.gz"))
        );
    }

    #[test]
    fn test_output_file_and_output_dir_conflict() {
        let args = make_aggregate_args(
            Some(PathBuf::from("/tmp/out.tar.gz")),
            Some(PathBuf::from("/tmp/outdir")),
            false,
        );
        let result = run_aggregate(&args);
        assert!(result.is_err(), "should reject conflicting output flags");
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("mutually exclusive"),
            "error should mention mutual exclusivity, got: {msg}"
        );
    }

    /// A schema-25 host tarball predates the `content_not_captured`
    /// advisory, so a config file its scan could not read is an included
    /// entry with empty content. The aggregate loader refuses it, and the
    /// merge never sees it.
    #[test]
    fn a_schema_25_host_tarball_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json = serde_json::json!({
            "schema_version": 25,
            "meta": {"hostname": "host-a.example.com"},
            "os_release": {"name": "RHEL", "version_id": "9.6", "id": "rhel"},
            "config": {"files": [{
                "path": "/etc/httpd/conf.d/ssl.conf",
                "kind": "rpm_owned_modified",
                "category": "other",
                "content": "",
                "disposition": {"kind": "decided", "include": true, "edited": false}
            }]}
        });
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 25 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 25"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-26 host tarball predates the sysctl precedence model: its
    /// per-key sysctl overrides may name files the host shadowed. The
    /// aggregate loader refuses it, and the merge never sees it.
    #[test]
    fn schema_26_snapshot_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-26-sysctl-overrides.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 26 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 26"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-29 host tarball's SELinux booleans are runtime-only
    /// changes in a form that no longer deserializes. The aggregate loader
    /// refuses it by version, not with a field error.
    #[test]
    fn schema_29_snapshot_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-29-selinux-runtime-booleans.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 29 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 29"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-30 host tarball carries its keytab as ordinary config. The
    /// aggregate loader refuses it by version, so no host's credential
    /// reaches the merge.
    #[test]
    fn schema_30_snapshot_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-30-keytab-carried.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 30 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 30"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-32 host tarball has no ownership section, so every
    /// host-byte write in the merged export would render as `Unknown`.
    /// The aggregate loader refuses it by version.
    #[test]
    fn schema_32_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-32-no-ownership.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 32 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 32"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-33 host tarball may hold the SHA-256 of an unmanaged file
    /// as the host had it, beside a redacted or withheld copy, and the
    /// merge would key variants on it and carry it into the aggregate.
    /// The aggregate loader refuses it by version.
    #[test]
    fn schema_33_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-33-host-file-digest.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 33 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 33"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-34 host tarball writes its dispositions in the old format.
    /// The aggregate loader refuses it by version, not with a field error.
    #[test]
    fn schema_34_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-34-finding-kind-dispositions.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 34 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 34"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-35 input is refused by version, whether a host scan or an
    /// aggregate: the merge reads only current snapshots.
    #[test]
    fn schema_35_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-35-aggregate-without-tallies.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 35 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 35"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-36 host tarball's baseline holds packages only, none of
    /// the base facts; the aggregate loader refuses it by version.
    #[test]
    fn schema_36_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-36-baseline-packages-only.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 36 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 36"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-37 host tarball records the host's `LANG` alone; the
    /// aggregate loader refuses it by version.
    #[test]
    fn schema_37_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-37-locale-lang-only.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 37 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 37"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-38 host tarball records no kernel argument rows; the
    /// aggregate loader refuses it by version.
    #[test]
    fn schema_38_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-38-kernel-arguments-without-decisions.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 38 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 38"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-41 aggregate's user holds the first host's password hash
    /// and kept key, with no record that the hosts disagreed; the
    /// aggregate loader refuses it by version.
    #[test]
    fn schema_41_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-41-aggregate-users-first-host.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "fleet.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 41 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 41"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-42 personal crontab's row holds neither its text nor why
    /// there is none; the aggregate loader refuses it by version.
    #[test]
    fn schema_42_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-42-crontab-path-only.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 42 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 42"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-43 certificate finding has a kind nothing reads any more;
    /// the aggregate loader refuses it by version, not with a field error.
    #[test]
    fn schema_43_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-43-certificate-finding.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 43 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 43"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-44 program is listed by a guess at its language; the
    /// aggregate loader refuses it by version.
    #[test]
    fn schema_44_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-44-program-with-guessed-language.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 44 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 44"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-31 host tarball sets a per-user Containerfile strategy
    /// nothing reads any more. The aggregate loader refuses it by version,
    /// not with a field error.
    #[test]
    fn schema_31_refused() {
        let dir = tempfile::tempdir().unwrap();
        let json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-31-user-strategy.json"
        ))
        .unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &json);

        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 31 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 31"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-27 host tarball holds services only, under `services`:
    /// every socket and timer state the host had is absent from it with
    /// nothing to say so. The aggregate loader refuses it, and the merge
    /// never sees it. The same section under `units` at the current
    /// version, its three unit name lists replaced by the one inventory,
    /// loads, so the version gate is what refuses it.
    #[test]
    fn schema_27_snapshot_is_refused() {
        let schema_27: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-27-services-section.json"
        ))
        .unwrap();

        let mut current = schema_27.clone();
        let object = current.as_object_mut().unwrap();
        let mut section = object.remove("services").expect("fixture has `services`");
        let lists = section.as_object_mut().unwrap();
        for list in ["enabled_units", "disabled_units", "preset_matched_units"] {
            lists.remove(list).expect("schema 27 has the list");
        }
        lists.insert(
            "inventory".into(),
            serde_json::json!([{"unit": "httpd.service", "state": "enabled", "preset": "disable"}]),
        );
        lists.insert("mount_findings".into(), serde_json::json!([]));
        lists.insert("manual_links".into(), serde_json::json!([]));
        lists.insert("undetermined_installs".into(), serde_json::json!([]));
        let change = &mut lists.get_mut("state_changes").unwrap()[0];
        let owner = change
            .as_object_mut()
            .unwrap()
            .remove("owning_package")
            .expect("schema 27 state change has an owner");
        change["unit"] = serde_json::json!({
            "name": "httpd.service", "fragment": "vendor", "file": "httpd.service",
            "owning_package": owner
        });
        object.insert("units".into(), section);
        object.insert(
            "schema_version".into(),
            inspectah_core::snapshot::SCHEMA_VERSION.into(),
        );
        current_dispositions::current_dispositions(&mut current);
        let dir = tempfile::tempdir().unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &current);
        let loaded = load_snapshot_from_tarball(&tarball)
            .expect("the same section under `units` loads at the current version");
        let units = loaded.units.expect("the `units` section is present");
        assert_eq!(
            units.state_changes[0].unit().name().as_str(),
            "httpd.service"
        );

        let dir = tempfile::tempdir().unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &schema_27);
        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 27 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 27"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// A schema-28 host tarball records leaf dependency closures only, so
    /// the dependencies of an auto package an export carries read as not
    /// installed. The aggregate loader refuses it, and the merge never sees
    /// it. The same payload with the closures and the current version
    /// loads, so the version gate is what refuses it.
    #[test]
    fn schema_28_snapshot_is_refused() {
        let schema_28: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../testdata/fixtures/snapshot/schema-28-leaf-closures-only.json"
        ))
        .unwrap();

        let mut current = schema_28.clone();
        current["rpm"]["dep_closures"] = serde_json::json!({
            "firewalld.noarch": ["python3-firewall.noarch"],
            "python3-firewall.noarch": []
        });
        current["schema_version"] = inspectah_core::snapshot::SCHEMA_VERSION.into();
        current_dispositions::current_dispositions(&mut current);
        let dir = tempfile::tempdir().unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &current);
        let loaded = load_snapshot_from_tarball(&tarball)
            .expect("the same payload with the closures loads at the current version");
        assert!(
            loaded
                .rpm
                .and_then(|rpm| rpm.dep_closures)
                .is_some_and(|tree| tree.contains_key("firewalld.noarch")),
            "the closures are recorded"
        );

        let dir = tempfile::tempdir().unwrap();
        let tarball = make_test_tarball(dir.path(), "host-a.tar.gz", &schema_28);
        let err = load_snapshot_from_tarball(&tarball).expect_err("schema 28 is refused");
        assert!(
            format!("{err:#}").contains("unsupported schema version: 28"),
            "expected the schema refusal, got: {err:#}"
        );
    }

    /// Build two valid aggregate-ready tarballs in `dir`. Each snapshot has
    /// an `os_release` section so it passes the non-empty check, and uses
    /// distinct hostnames to avoid the duplicate-hostname error.
    fn make_aggregate_pair(dir: &Path) -> (PathBuf, PathBuf) {
        let json_a = serde_json::json!({
            "schema_version": 45,
            "meta": {"hostname": "host-a.example.com"},
            "os_release": {"name": "RHEL", "version_id": "9.6", "id": "rhel"},
            "target_image": {"image_ref": "registry.example.com/img:1", "strategy": "bootc-status"}
        });
        let json_b = serde_json::json!({
            "schema_version": 45,
            "meta": {"hostname": "host-b.example.com"},
            "os_release": {"name": "RHEL", "version_id": "9.6", "id": "rhel"},
            "target_image": {"image_ref": "registry.example.com/img:1", "strategy": "bootc-status"}
        });
        let a = make_test_tarball(dir, "host-a.tar.gz", &json_a);
        let b = make_test_tarball(dir, "host-b.tar.gz", &json_b);
        (a, b)
    }

    #[test]
    fn test_json_only_with_output_dir_writes_to_dir() {
        let dir = tempfile::tempdir().unwrap();
        let (t1, t2) = make_aggregate_pair(dir.path());

        let out_dir = dir.path().join("json-output");
        let args = AggregateArgs {
            inputs: vec![t1, t2],

            target_image: None,
            output_dir: Some(out_dir.clone()),
            output_file: None,
            json_only: true,
            strict: false,
            verbose: false,
            ack_sensitive: false,
        };

        run_aggregate(&args).expect("--json-only --output-dir should succeed");

        let expected = out_dir.join("inspection-snapshot.json");
        assert!(
            expected.exists(),
            "should write inspection-snapshot.json to output dir"
        );

        // Verify it's valid JSON
        let content = std::fs::read_to_string(&expected).unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(&content).expect("output should be valid JSON");
        assert!(parsed.is_object(), "parsed JSON should be an object");
    }

    #[test]
    fn test_json_only_with_output_file_writes_to_file() {
        let dir = tempfile::tempdir().unwrap();
        let (t1, t2) = make_aggregate_pair(dir.path());

        let out_file = dir.path().join("custom-output.json");
        let args = AggregateArgs {
            inputs: vec![t1, t2],

            target_image: None,
            output_dir: None,
            output_file: Some(out_file.clone()),
            json_only: true,
            strict: false,
            verbose: false,
            ack_sensitive: false,
        };

        run_aggregate(&args).expect("--json-only --output-file should succeed");

        assert!(
            out_file.exists(),
            "should write to the specified output file"
        );

        let content = std::fs::read_to_string(&out_file).unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(&content).expect("output should be valid JSON");
        assert!(parsed.is_object(), "parsed JSON should be an object");
    }

    /// Every output writes exactly the snapshot `decide_fleet` returns for
    /// the inputs, as a value (§ 4.2): the JSON and the tarball, each to a
    /// named file and into an output directory. A package on one of two
    /// hosts comes out excluded, as the fleet pass decides, and the merge's
    /// own rows are never written.
    #[test]
    fn each_aggregate_output_writes_the_decided_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let host = |name: &str, packages: &[&str]| {
            serde_json::json!({
                "schema_version": inspectah_core::snapshot::SCHEMA_VERSION,
                "meta": {"hostname": name},
                "os_release": {"name": "RHEL", "version_id": "9.6", "id": "rhel"},
                "rpm": {"packages_added": packages.iter().map(|p| serde_json::json!({
                    "name": p, "arch": "x86_64", "state": "added"
                })).collect::<Vec<_>>()},
            })
        };
        let inputs = vec![
            make_test_tarball(dir.path(), "a.tar.gz", &host("host-a", &["httpd", "vim"])),
            make_test_tarball(dir.path(), "b.tar.gz", &host("host-b", &["httpd"])),
        ];
        let expected = {
            let hosts = inputs
                .iter()
                .map(|t| load_snapshot_from_tarball(t).unwrap())
                .collect();
            let (facts, _) = merge_fleet(hosts, Some("aggregate"), None).unwrap();
            decide_fleet(facts)
        };
        let vim = |snapshot: &InspectionSnapshot| {
            snapshot
                .rpm
                .as_ref()
                .unwrap()
                .packages_added
                .iter()
                .find(|p| p.name == "vim")
                .map(|p| p.disposition.clone())
        };
        assert_eq!(
            vim(&expected),
            Some(inspectah_core::types::Disposition::decided(
                false,
                Some(inspectah_core::defaults::reasons::DefaultReason::NotOnEveryHost)
            ))
        );
        let without_time = |mut snapshot: InspectionSnapshot| {
            snapshot.aggregate_meta.as_mut().unwrap().merged_at.clear();
            snapshot
        };

        let json_out = dir.path().join("fleet.json");
        let mut args = make_aggregate_args(Some(json_out.clone()), None, true);
        args.inputs = inputs.clone();
        run_aggregate(&args).expect("the JSON path");
        let written =
            InspectionSnapshot::load(&std::fs::read_to_string(&json_out).unwrap()).unwrap();
        assert_eq!(without_time(written), without_time(expected.clone()));

        let tarball_out = dir.path().join("fleet.tar.gz");
        let mut args = make_aggregate_args(Some(tarball_out.clone()), None, false);
        args.inputs = inputs.clone();
        run_aggregate(&args).expect("the tarball path");
        let written = load_snapshot_from_tarball(&tarball_out).unwrap();
        assert_eq!(without_time(written), without_time(expected.clone()));

        let json_dir = dir.path().join("json-dir");
        let mut args = make_aggregate_args(None, Some(json_dir.clone()), true);
        args.inputs = inputs.clone();
        run_aggregate(&args).expect("the JSON directory path");
        let written = InspectionSnapshot::load(
            &std::fs::read_to_string(json_dir.join("inspection-snapshot.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(without_time(written), without_time(expected.clone()));

        let tarball_dir = dir.path().join("tarball-dir");
        let mut args = make_aggregate_args(None, Some(tarball_dir.clone()), false);
        args.inputs = inputs;
        run_aggregate(&args).expect("the tarball directory path");
        let tarballs: Vec<_> = std::fs::read_dir(&tarball_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(
            tarballs.len(),
            1,
            "one tarball in the directory: {tarballs:?}"
        );
        let written = load_snapshot_from_tarball(&tarballs[0]).unwrap();
        assert_eq!(without_time(written), without_time(expected));
    }

    // -----------------------------------------------------------------------
    // --ack-sensitive export gate tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_aggregate_refuses_sensitive_snapshot_without_ack() {
        let dir = tempfile::tempdir().unwrap();

        // Create one normal snapshot and one sensitive snapshot
        let json_normal = serde_json::json!({
            "schema_version": 45,
            "meta": {"hostname": "host-normal.example.com"},
            "os_release": {"name": "RHEL", "version_id": "9.6", "id": "rhel"},
            "target_image": {"image_ref": "registry.example.com/img:1", "strategy": "bootc-status"},
            "sensitive_snapshot": false
        });

        let json_sensitive = serde_json::json!({
            "schema_version": 45,
            "meta": {"hostname": "host-sensitive.example.com"},
            "os_release": {"name": "RHEL", "version_id": "9.6", "id": "rhel"},
            "target_image": {"image_ref": "registry.example.com/img:1", "strategy": "bootc-status"},
            "sensitive_snapshot": true,
            "preserved_subscription": true,
            "preserved_credentials": false,
            "preserved_ssh_keys": false
        });

        let t1 = make_test_tarball(dir.path(), "host-normal.tar.gz", &json_normal);
        let t2 = make_test_tarball(dir.path(), "host-sensitive.tar.gz", &json_sensitive);

        let args = AggregateArgs {
            inputs: vec![t1, t2],

            target_image: None,
            output_dir: None,
            output_file: None,
            json_only: false,
            strict: false,
            verbose: false,
            ack_sensitive: false,
        };

        let result = run_aggregate(&args);
        assert!(
            result.is_err(),
            "should refuse to export sensitive data without --ack-sensitive"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("sensitive data"),
            "error should mention sensitive data, got: {err_msg}"
        );
        assert!(
            err_msg.contains("subscription certs"),
            "error should list subscription certs as present, got: {err_msg}"
        );
        assert!(
            err_msg.contains("--ack-sensitive"),
            "error should instruct to use --ack-sensitive, got: {err_msg}"
        );
    }

    #[test]
    fn test_aggregate_allows_sensitive_snapshot_with_ack() {
        let dir = tempfile::tempdir().unwrap();

        let json_sensitive = serde_json::json!({
            "schema_version": 45,
            "meta": {"hostname": "host-a.example.com"},
            "os_release": {"name": "RHEL", "version_id": "9.6", "id": "rhel"},
            "target_image": {"image_ref": "registry.example.com/img:1", "strategy": "bootc-status"},
            "sensitive_snapshot": true,
            "preserved_subscription": true,
            "preserved_credentials": false,
            "preserved_ssh_keys": false
        });

        let json_b = serde_json::json!({
            "schema_version": 45,
            "meta": {"hostname": "host-b.example.com"},
            "os_release": {"name": "RHEL", "version_id": "9.6", "id": "rhel"},
            "target_image": {"image_ref": "registry.example.com/img:1", "strategy": "bootc-status"},
            "sensitive_snapshot": false
        });

        let t1 = make_test_tarball(dir.path(), "host-a.tar.gz", &json_sensitive);
        let t2 = make_test_tarball(dir.path(), "host-b.tar.gz", &json_b);

        let out_dir = dir.path().join("output");
        let args = AggregateArgs {
            inputs: vec![t1, t2],

            target_image: None,
            output_dir: Some(out_dir.clone()),
            output_file: None,
            json_only: false,
            strict: false,
            verbose: false,
            ack_sensitive: true,
        };

        let result = run_aggregate(&args);
        assert!(
            result.is_ok(),
            "should allow export with --ack-sensitive: {:?}",
            result.err()
        );

        // Verify output was created
        let tarballs: Vec<_> = std::fs::read_dir(&out_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("gz"))
            .collect();
        assert_eq!(tarballs.len(), 1, "should create one tarball");
    }
}
