//! What an export says about itself when secrets were kept: a
//! `--no-redaction` export is named and bannered as unredacted, a
//! `--preserve` export names what it kept, and a default one says neither.
//! Fleets run through the real `inspectah aggregate`, and every marked
//! tarball is loaded back by the readers an unmarked one goes through.

use std::path::{Path, PathBuf};
use std::process::Output;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::redaction::{
    DetectionMethod, RedactionFinding, RedactionKind, RedactionState,
};
use inspectah_pipeline::archive::ArchiveLimits;
use inspectah_pipeline::render;
use inspectah_pipeline::render::tarball::create_tarball;

const RAW_FLEET: &str = "> **UNREDACTED:** at least one host in this fleet was scanned with \
     `--no-redaction`, so this export can contain passwords, tokens and other secrets in plain \
     text. Do not attach it to a ticket or share it.";
const SUFFIX: &str = "-UNREDACTED";
/// Every artifact that carries the banner; refine's export has the last two.
const BANNERED: [&str; 4] = [
    "README.md",
    "audit-report.html",
    "audit-report.md",
    "secrets-review.md",
];

fn host(hostname: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.meta
        .insert("hostname".into(), serde_json::json!(hostname));
    snap
}

/// A host scanned with `--no-redaction`, as the scan records it.
fn raw(hostname: &str) -> InspectionSnapshot {
    let mut snap = host(hostname);
    snap.sensitive_snapshot = true;
    snap.redaction_state = Some(RedactionState::Raw);
    snap
}

/// A host scanned with redaction on, which redacted one secret.
fn redacted(hostname: &str) -> InspectionSnapshot {
    let mut snap = host(hostname);
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah".into(),
        config_hash: String::new(),
    });
    snap.redactions = vec![RedactionFinding {
        path: "/etc/app.conf".into(),
        source: "pattern".into(),
        kind: RedactionKind::Inline,
        pattern: "password".into(),
        remediation: "value-removed".into(),
        line: Some(1),
        replacement: None,
        detection_method: DetectionMethod::Pattern,
        confidence: None,
        finding_kind: None,
    }];
    snap
}

/// `snap` rendered and packed as a scan packs it, at `dir/<hostname>.tar.gz`.
fn scan_tarball(snap: InspectionSnapshot, dir: &Path) -> PathBuf {
    let snap = crate::own_base::with_own_base(snap);
    let hostname = snap.meta["hostname"].as_str().expect("a hostname");
    let tree = tempfile::tempdir().expect("tempdir");
    render::render_all(&snap, &RenderContext { target: None }, tree.path()).expect("renders");
    let tarball = dir.join(format!("{hostname}.tar.gz"));
    create_tarball(tree.path(), &tarball, hostname, &ArchiveLimits::SCAN).expect("packs");
    tarball
}

/// `inspectah aggregate --ack-sensitive` over `inputs`, run in `cwd`.
fn aggregate(inputs: &[PathBuf], cwd: &Path, args: &[&str]) -> Output {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_inspectah"))
        .current_dir(cwd)
        .arg("aggregate")
        .args(inputs)
        .arg("--ack-sensitive")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("inspectah aggregate runs");
    assert!(output.status.success(), "{}", stderr(&output));
    output
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The one tarball in `dir`.
fn only_tarball(dir: &Path) -> PathBuf {
    let found: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("the directory lists")
        .map(|e| e.expect("an entry").path())
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    found[0].clone()
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

/// The tarball's one top directory, and the text of each member.
fn unpack(tarball: &Path) -> (String, std::collections::BTreeMap<String, String>) {
    use std::io::Read;
    let file = std::fs::File::open(tarball).expect("the tarball opens");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut top = std::collections::BTreeSet::new();
    let mut members = std::collections::BTreeMap::new();
    for entry in archive.entries().expect("entries") {
        let mut entry = entry.expect("an entry");
        let path = entry.path().unwrap().to_string_lossy().into_owned();
        let (dir, rel) = path.split_once('/').unwrap_or((&path, ""));
        top.insert(dir.to_string());
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).expect("a member reads");
        members.insert(
            rel.to_string(),
            String::from_utf8_lossy(&bytes).into_owned(),
        );
    }
    assert_eq!(top.len(), 1, "one top directory: {top:?}");
    (top.pop_first().unwrap(), members)
}

/// The tarball loads through each reader: refine, aggregate's input and
/// `inspectah build`'s extraction.
fn assert_loads(tarball: &Path) {
    inspectah_refine::tarball::from_tarball(tarball).expect("refine opens it");
    inspectah_pipeline::fleet_input::load_snapshot(tarball, &ArchiveLimits::SCAN)
        .expect("aggregate reads it");
    let context = inspectah_pipeline::staging::StagingDir::new().expect("staging");
    inspectah_pipeline::build::extract_context(tarball, &ArchiveLimits::SCAN, &context)
        .expect("build unpacks it");
}

/// A fleet with one raw host is marked by name, top directory, banner and
/// terminal line, wherever inspectah picks the name, although its secrets
/// review lists the redacted host's findings; refine's export of it keeps
/// the banner, and a fleet built from it stays marked.
#[test]
fn a_mixed_fleet_is_marked_unredacted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let inputs = [
        scan_tarball(raw("web-1"), dir.path()),
        scan_tarball(redacted("web-2"), dir.path()),
    ];
    let cwd = tempfile::tempdir().expect("tempdir");
    let fleets = tempfile::tempdir().expect("tempdir");
    aggregate(&inputs, cwd.path(), &[]);
    let out = aggregate(
        &inputs,
        cwd.path(),
        &["--output-dir", &fleets.path().to_string_lossy()],
    );
    for tarball in [only_tarball(cwd.path()), only_tarball(fleets.path())] {
        let name = file_name(&tarball);
        assert!(name.ends_with("Z-UNREDACTED.tar.gz"), "{name}");
        let (top, members) = unpack(&tarball);
        assert_eq!(format!("{top}.tar.gz"), name);
        for md in ["README.md", "audit-report.md", "secrets-review.md"] {
            let lines: Vec<&str> = members[md].lines().collect();
            assert!(lines[0].starts_with("# "), "{md}: {}", lines[0]);
            assert_eq!(lines[2], RAW_FLEET, "{md}");
        }
        assert!(members["secrets-review.md"].contains("/etc/app.conf"));
        assert!(members["audit-report.html"].contains("UNREDACTED:"));
        assert_loads(&tarball);
    }
    let printed = stderr(&out);
    assert!(
        printed.contains("at least one host in this fleet was scanned with --no-redaction"),
        "{printed}"
    );
    assert!(!printed.contains("File name:"), "{printed}");

    let fleet = only_tarball(fleets.path());
    let session = inspectah_refine::tarball::from_tarball(&fleet).expect("refine opens it");
    let refined = dir.path().join("refined.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&refined)
        .expect("the export writes");
    let (_, members) = unpack(&refined);
    for md in ["audit-report.md", "secrets-review.md"] {
        assert_eq!(members[md].lines().nth(2), Some(RAW_FLEET), "refined {md}");
    }

    // Directory input: a marked fleet beside a redacted host.
    scan_tarball(redacted("web-3"), fleets.path());
    let refused = std::process::Command::new(env!("CARGO_BIN_EXE_inspectah"))
        .arg("aggregate")
        .arg(fleets.path())
        .output()
        .expect("inspectah aggregate runs");
    assert!(stderr(&refused).contains("(unredacted secrets)"));
    let again = tempfile::tempdir().expect("tempdir");
    aggregate(&[fleets.path().to_path_buf()], again.path(), &[]);
    let nested = only_tarball(again.path());
    assert!(file_name(&nested).contains(SUFFIX), "{nested:?}");
    let (top, members) = unpack(&nested);
    assert!(top.ends_with(SUFFIX), "{top}");
    assert_eq!(members["README.md"].lines().nth(2), Some(RAW_FLEET));
    assert_loads(&nested);
}

/// `-o` is written exactly as asked; the top directory is still marked,
/// and the terminal says when the file name is not.
#[test]
fn an_operator_named_fleet_keeps_its_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let inputs = [
        scan_tarball(raw("web-1"), dir.path()),
        scan_tarball(raw("web-2"), dir.path()),
    ];
    for (name, unmarked) in [("prod.tar.gz", true), ("prod-UNREDACTED.tar.gz", false)] {
        let out = tempfile::tempdir().expect("tempdir");
        let output = aggregate(&inputs, out.path(), &["-o", name]);
        let tarball = only_tarball(out.path());
        assert_eq!(file_name(&tarball), name);
        assert!(unpack(&tarball).0.ends_with(SUFFIX));
        let printed = stderr(&output);
        assert_eq!(printed.contains("File name:"), unmarked, "{printed}");
        assert_loads(&tarball);
    }
}

/// A fleet of redacted hosts, one scanned with `--preserve`, gets the
/// sensitive banner and no suffix; a fleet of default scans gets neither.
#[test]
fn a_redacted_fleet_has_no_suffix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut kept = redacted("web-1");
    kept.sensitive_snapshot = true;
    kept.preserved_ssh_keys = true;
    let kept = scan_tarball(kept, dir.path());
    let plain = [
        scan_tarball(redacted("web-2"), dir.path()),
        scan_tarball(redacted("web-3"), dir.path()),
    ];
    for (inputs, sensitive) in [
        (vec![kept, plain[0].clone()], true),
        (plain.to_vec(), false),
    ] {
        let out = tempfile::tempdir().expect("tempdir");
        let output = aggregate(&inputs, out.path(), &[]);
        let tarball = only_tarball(out.path());
        assert!(!file_name(&tarball).contains(SUFFIX));
        let (top, members) = unpack(&tarball);
        assert!(!top.contains(SUFFIX));
        for artifact in BANNERED {
            let text = &members[artifact];
            assert!(!text.contains("UNREDACTED:"), "{artifact}");
            assert_eq!(
                text.contains("Sensitive:") && text.contains("can contain SSH keys."),
                sensitive,
                "{artifact}"
            );
        }
        assert!(!stderr(&output).contains("--no-redaction"));
    }
}
