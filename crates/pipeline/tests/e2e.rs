//! End-to-end integration tests for the inspectah pipeline.
//!
//! Uses MockExecutor exclusively — these tests run offline on any platform.
//! Proves RPM-section correctness via round-trip validation.
use inspectah_core::types::Disposition;

use std::sync::atomic::AtomicBool;

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::completeness::Completeness;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::system::SourceSystem;
use inspectah_pipeline::archive::{ArchiveError, ArchiveLimits, read_archive};
use inspectah_pipeline::collect::collect;
use inspectah_pipeline::orchestrate::run_pipeline;
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};
use inspectah_pipeline::render;
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::validate::validate;
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Test helpers
// ---------------------------------------------------------------------------

/// Each member's path below the top directory, through the reader.
fn list_tarball_entries(tarball_path: &std::path::Path) -> Vec<String> {
    let mut entries = Vec::new();
    read_archive(tarball_path, &ArchiveLimits::SCAN, |m| {
        entries.push(m.rel().as_path().display().to_string());
        Ok::<(), ArchiveError>(())
    })
    .expect("the tarball passes the reader");
    entries
}

fn test_os_release() -> OsRelease {
    OsRelease {
        name: "Red Hat Enterprise Linux".into(),
        version_id: "9.4".into(),
        id: "rhel".into(),
        ..Default::default()
    }
}

/// Build a MockExecutor with realistic RPM data for the full pipeline.
fn build_full_rpm_mock_executor() -> MockExecutor {
    let rpm_qa_output = "\
0:bash-5.2.26-3.el9.x86_64
0:httpd-2.4.57-5.el9.x86_64
0:vim-enhanced-9.0.1592-1.el9.x86_64
0:curl-8.2.1-1.el9.x86_64
0:openssl-3.0.7-18.el9.x86_64
";
    MockExecutor::new()
        // The file-flags query: no %ghost path.
        .with_command(
            "rpm -qa --queryformat [%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES:shescape}\\n]",
            ExecResult::default(),
        )
        .with_command(
            "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
            ExecResult {
                stdout: rpm_qa_output.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
}

/// Build source as owned local; callers pass source + executor separately.
fn build_source() -> SourceSystem {
    SourceSystem::PackageBased {
        os_release: test_os_release(),
    }
}

/// Build a MockExecutor that contains a planted secret in its RPM data output.
fn mock_with_planted_secret(secret_line: &str) -> MockExecutor {
    // The secret is planted in the RPM output; config files carry it via
    // the config section we add manually after collection.
    let rpm_qa_output = "\
0:bash-5.2.26-3.el9.x86_64
0:httpd-2.4.57-5.el9.x86_64
";
    MockExecutor::new()
        .with_command(
            "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
            ExecResult {
                stdout: rpm_qa_output.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_file("/etc/myapp/config", secret_line)
}

/// Run the full pipeline stages with a given MockExecutor and return the
/// (snapshot, tarball_path).
fn run_full_pipeline_from_mock(
    mock: MockExecutor,
    config_overlay: Option<ConfigSection>,
) -> (InspectionSnapshot, std::path::PathBuf, TempDir) {
    let source = build_source();
    let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];

    // Collect
    let collected = collect(
        &source,
        &inspectah_core::machine_state::ScreenedExecutor::new(&mock),
        &inspectors,
        &inspectah_core::test_support::test_target(),
        &inspectah_core::test_support::test_base(),
        &NullProgress,
        &AtomicBool::new(false),
    );

    // Validate
    let validated = validate(collected).expect("validation should pass");

    // Redact — optionally overlay a config section with a planted secret
    let mut snapshot = validated.state.snapshot;
    if let Some(config) = config_overlay {
        snapshot.config = Some(config);
    }
    redact(&mut snapshot, &RedactOptions::default());

    // Render
    let output_dir = TempDir::new().expect("tempdir");
    let render_dir = output_dir.path().join("output");
    std::fs::create_dir_all(&render_dir).unwrap();

    let render_context = RenderContext { target: None };
    render::render_all(&snapshot, &render_context, &render_dir).expect("render should pass");

    // Write schema placeholder
    let schema_dir = render_dir.join("schema");
    std::fs::create_dir_all(&schema_dir).unwrap();
    std::fs::write(
        schema_dir.join("snapshot.schema.json"),
        r#"{"$schema":"http://json-schema.org/draft-07/schema#","title":"InspectionSnapshot","description":"Phase 7 placeholder","type":"object"}"#,
    )
    .unwrap();

    // Create tarball
    let tarball_path = output_dir.path().join("test-output.tar.gz");
    create_tarball(
        &render_dir,
        &tarball_path,
        "inspectah-test",
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("tarball should be created");

    (snapshot, tarball_path, output_dir)
}

/// Extract text content from a tarball entry by name suffix.
fn extract_text_files(tarball_path: &std::path::Path) -> Vec<(String, String)> {
    use flate2::read::GzDecoder;
    use std::io::Read;
    let f = std::fs::File::open(tarball_path).expect("open tarball");
    let gz = GzDecoder::new(f);
    let mut ar = tar::Archive::new(gz);

    let mut files = Vec::new();
    for entry in ar.entries().expect("read entries") {
        let mut entry = entry.expect("entry");
        let path = entry.path().expect("path").to_string_lossy().to_string();

        // Skip directories and non-text files
        if entry.header().entry_type().is_dir() {
            continue;
        }

        // Only read text-like files
        let text_exts = [
            ".json",
            ".md",
            ".html",
            ".ks",
            ".toml",
            ".conf",
            ".repo",
            "Containerfile",
            "README.md",
        ];
        let is_text = text_exts.iter().any(|ext| path.ends_with(ext))
            || path.contains("Containerfile")
            || path.contains("README");

        if is_text {
            let mut content = String::new();
            let _ = entry.read_to_string(&mut content);
            files.push((path, content));
        }
    }
    files
}

// ---------------------------------------------------------------------------
// Test 1: Full pipeline produces valid tarball with all 8 artifacts
// ---------------------------------------------------------------------------

#[test]
fn test_full_pipeline_produces_valid_tarball() {
    let exec = build_full_rpm_mock_executor();
    let source = build_source();
    let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];

    let output_dir = TempDir::new().unwrap();
    let (_, tarball_path) = run_pipeline(
        &source,
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectors,
        (
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
        ),
        &output_dir.path().join("artifacts"),
        "testhost",
    )
    .expect("pipeline should succeed");

    // Verify all 8 always-written artifacts are present
    let entries = list_tarball_entries(&tarball_path);
    let required = [
        "inspection-snapshot.json",
        "Containerfile",
        "README.md",
        "audit-report.html",
        "audit-report.md",
        "secrets-review.md",
        "kickstart-suggestion.ks",
        "schema/snapshot.schema.json",
    ];
    for artifact in &required {
        assert!(
            entries.iter().any(|e| e.ends_with(artifact)),
            "missing always-written artifact: {artifact}\nentries: {entries:?}"
        );
    }

    // Verify non-empty
    for artifact in &required {
        let matching: Vec<_> = entries.iter().filter(|e| e.ends_with(artifact)).collect();
        assert!(!matching.is_empty(), "no entry matching {artifact}");
    }
}

// ---------------------------------------------------------------------------
// Test 2: No secrets leak into any artifact
// ---------------------------------------------------------------------------

#[test]
fn test_no_secrets_in_any_artifact() {
    // Plant a known secret in mock config data
    let secret = "db_password = s3cretP@ss";
    let mock = mock_with_planted_secret(secret);

    // Overlay a config section with the planted secret
    let config = ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/myapp/config".to_string(),
            content: secret.to_string(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
    };

    let (_, tarball_path, _output_dir) = run_full_pipeline_from_mock(mock, Some(config));

    // Extract and check every text artifact for the secret
    let text_files = extract_text_files(&tarball_path);
    assert!(
        !text_files.is_empty(),
        "tarball should contain text files to check"
    );

    for (name, content) in &text_files {
        assert!(
            !content.contains("s3cretP@ss"),
            "secret leaked into artifact: {name}"
        );
    }
}

// ---------------------------------------------------------------------------
// Test 3: Rust RPM section self-roundtrip
// ---------------------------------------------------------------------------

#[test]
fn test_rpm_section_self_roundtrip() {
    // RPM section round-trips faithfully through serialize/deserialize.
    use inspectah_core::types::rpm::RpmSection;

    let exec = build_full_rpm_mock_executor();
    let source = build_source();
    let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];
    let collected = collect(
        &source,
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectors,
        &inspectah_core::test_support::test_target(),
        &inspectah_core::test_support::test_base(),
        &NullProgress,
        &AtomicBool::new(false),
    );
    let validated = validate(collected).expect("validation");

    let rpm = validated
        .state
        .snapshot
        .rpm
        .expect("RPM section must exist");
    let json = serde_json::to_string_pretty(&rpm).expect("serialize");
    let parsed: RpmSection = serde_json::from_str(&json).expect("deserialize");

    // Verify round-trip preserves data
    assert_eq!(rpm.packages_added.len(), parsed.packages_added.len());
    for (orig, rt) in rpm.packages_added.iter().zip(parsed.packages_added.iter()) {
        assert_eq!(orig.name, rt.name);
        assert_eq!(orig.epoch, rt.epoch);
        assert_eq!(orig.version, rt.version);
        assert_eq!(orig.state, rt.state);
    }
}

// ---------------------------------------------------------------------------
// Test 4: Exported snapshot carries trust state
// ---------------------------------------------------------------------------

#[test]
fn test_exported_snapshot_carries_trust_state() {
    let mock = build_full_rpm_mock_executor();
    let (snapshot, tarball_path, _output_dir) = run_full_pipeline_from_mock(mock, None);

    // Verify the in-memory snapshot has trust state
    assert!(
        snapshot.redaction_state.is_some(),
        "pipeline snapshot must carry redaction_state"
    );
    assert_eq!(
        snapshot.completeness,
        Completeness::Complete,
        "pipeline snapshot must have Full completeness"
    );

    // Also verify the serialized snapshot in the tarball carries trust state
    let text_files = extract_text_files(&tarball_path);
    let snapshot_entry = text_files
        .iter()
        .find(|(name, _)| name.ends_with("inspection-snapshot.json"))
        .expect("tarball must contain inspection-snapshot.json");

    let exported: InspectionSnapshot =
        serde_json::from_str(&snapshot_entry.1).expect("exported snapshot must be valid JSON");

    assert!(
        exported.redaction_state.is_some(),
        "exported snapshot must carry redaction_state"
    );
    assert_eq!(
        exported.completeness,
        Completeness::Complete,
        "exported snapshot must have Full completeness"
    );
}

// ---------------------------------------------------------------------------
// run_pipeline: repo-less routing is known before the package defaults
// ---------------------------------------------------------------------------

/// `run_pipeline` runs the dnf-cache pass before the scan's package
/// defaults, as the scan command does. Without it, an auto `@commandline`
/// package nothing needs carried no `repoless_annotation`, routed by name,
/// and was excluded and listed as not carried instead of keeping its
/// repo-less handling. `rhc` is the control: an ordinary auto package
/// nothing needs, so the class is computed and the check is not vacuous.
/// `httpd` is carried, so `httpd-core`, which it pulls in, is not listed.
#[test]
fn run_pipeline_keeps_an_unneeded_repoless_auto_package_out_of_the_class() {
    use inspectah_pipeline::render::not_carried::not_carried_packages;

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }
    const HOST: &[(&str, &str)] = &[
        ("httpd", "appstream"),
        ("httpd-core", "appstream"),
        ("rhc", "baseos"),
        ("vendor-agent", "@commandline"),
    ];
    let rpm_qa: String = HOST
        .iter()
        .map(|(name, _)| format!("0:{name}-1.0-1.el9.x86_64\n"))
        .collect();
    let from_repo: String = HOST
        .iter()
        .map(|(name, repo)| format!("{name} x86_64 {repo}\n"))
        .collect();
    let exec = MockExecutor::new()
        .with_command(
            "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
            ok(&rpm_qa),
        )
        .with_command_prefix(
            "dnf repoquery --installed --queryformat %{name} %{arch} %{from_repo}\n",
            ok(&from_repo),
        )
        .with_command(
            "rpm -qa --queryformat @@%{NAME}\\n[%{FILENAMES}\\n]",
            ok("@@httpd\n/usr/sbin/httpd\n"),
        )
        .with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ok("httpd.x86_64\n"),
        )
        .with_command_prefix(
            "dnf repoquery --requires --resolve --recursive --installed",
            ok(""),
        )
        .with_command(
            "dnf repoquery --requires --resolve --recursive --installed \
             --queryformat %{name}.%{arch}\n httpd.x86_64",
            ok("httpd-core.x86_64\n"),
        )
        .with_command("dnf makecache", ok("Metadata cache created.\n"))
        .with_command(
            "dnf -C repolist --enabled -q",
            ok("repo id    repo name\nbaseos     BaseOS\nappstream  AppStream\n"),
        )
        .with_command("find /var/cache/dnf -name *.rpm -type f", ok(""));

    let output_dir = TempDir::new().unwrap();
    let (snapshot, tarball_path) = run_pipeline(
        &build_source(),
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &[Box::new(RpmInspector::new()) as Box<dyn Inspector>],
        (
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
        ),
        &output_dir.path().join("artifacts"),
        "testhost",
    )
    .expect("pipeline should succeed");

    let listed: Vec<String> = not_carried_packages(&snapshot, &Default::default())
        .into_iter()
        .map(|pkg| pkg.name)
        .collect();
    assert_eq!(
        listed,
        ["rhc"],
        "the unneeded package, not the repo-less one"
    );

    let agent = snapshot
        .rpm
        .as_ref()
        .expect("rpm section")
        .packages_added
        .iter()
        .find(|pkg| pkg.name == "vendor-agent")
        .expect("vendor-agent is collected");
    assert!(
        !agent.repoless_annotation.is_empty(),
        "the dnf-cache pass ran"
    );
    assert_eq!(
        agent.disposition,
        Disposition::decided(
            false,
            Some(inspectah_core::defaults::reasons::DefaultReason::UnknownProvenance)
        ),
        "a repo-less package keeps its handling: excluded for its provenance, not as unneeded"
    );

    let containerfile = extract_text_files(&tarball_path)
        .into_iter()
        .find(|(path, _)| path.ends_with("Containerfile"))
        .expect("Containerfile in tarball")
        .1;
    let block: Vec<&str> = containerfile
        .lines()
        .skip_while(|l| !l.starts_with("# Not carried:"))
        .take_while(|l| !l.is_empty())
        .collect();
    // It owns no enabled unit and has no changed files, so the block
    // counts it.
    assert_eq!(
        block[1..],
        ["#   1 package with no enabled unit and no changed files, listed in audit-report.md"],
        "{containerfile}"
    );
}

// ---------------------------------------------------------------------------
// A gpgkey= path written with dnf variables reaches the image
// ---------------------------------------------------------------------------

/// EL10's `epel.repo` names its key as `RPM-GPG-KEY-EPEL-$releasever_major`.
/// The export must stage the key at the expanded path and copy it in, or
/// the build fails at `dnf install` on `Curl error (37)`.
#[test]
fn el10_epel_key_named_with_a_dnf_variable_is_staged_and_copied() {
    const KEY_PATH: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10";
    let mock = build_full_rpm_mock_executor()
        .with_dir("/etc/yum.repos.d", vec!["epel.repo"])
        .with_file(
            "/etc/yum.repos.d/epel.repo",
            "[epel]\nname=EPEL $releasever_major\nmetalink=https://mirrors.fedoraproject.org/metalink?repo=epel-$releasever_major&arch=$basearch\nenabled=1\ngpgcheck=1\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major\n",
        )
        .with_file(KEY_PATH, "-----BEGIN PGP PUBLIC KEY BLOCK-----\nepel10\n")
        .with_command(
            "rpm -q --whatprovides system-release(releasever) --queryformat \
             @@%{NAME}\t%{VERSION}\n[%{PROVIDENAME}\t%{PROVIDEFLAGS}\t%{PROVIDEVERSION}\n]",
            ExecResult {
                stdout: "@@redhat-release\t10.2\nsystem-release(releasever)\t8\t10.2\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_command(
            "uname -m",
            ExecResult {
                stdout: "x86_64\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        );

    let (snapshot, tarball_path, _dir) = run_full_pipeline_from_mock(mock, None);

    let rpm = snapshot.rpm.as_ref().expect("rpm section");
    assert!(
        rpm.gpg_keys.iter().any(|k| k.path == KEY_PATH),
        "the key must be recorded at its expanded path: {:?}",
        rpm.gpg_keys.iter().map(|k| &k.path).collect::<Vec<_>>()
    );

    let entries = list_tarball_entries(&tarball_path);
    assert!(
        entries
            .iter()
            .any(|e| e.ends_with("config/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10")),
        "the export must stage the key: {entries:?}"
    );
    let files = extract_text_files(&tarball_path);
    let containerfile = files
        .iter()
        .find(|(p, _)| p.ends_with("Containerfile"))
        .map(|(_, c)| c.as_str())
        .expect("Containerfile in tarball");
    assert!(
        containerfile.contains("COPY config/etc/pki/rpm-gpg/ /etc/pki/rpm-gpg/"),
        "the Containerfile must copy the key directory:\n{containerfile}"
    );
}

// ---------------------------------------------------------------------------
// A failed source-repo lookup is unknown provenance, never repo-less
// ---------------------------------------------------------------------------

/// Run the pipeline over a host whose `dnf repoquery --installed` fails:
/// on the first call (`partial` false), so every package's lookup failed,
/// or only on the batch after it (`partial` true), so `aaa-known` keeps
/// its repo. `cached` puts the unknown packages' RPMs in the dnf cache.
fn pipeline_with_failed_lookup(
    partial: bool,
    cached: bool,
) -> (InspectionSnapshot, String, Vec<String>) {
    pipeline_with_lookup_failing_as(
        partial,
        cached,
        ExecResult {
            stderr: "Error: rpmdb open failed\n".into(),
            exit_code: 1,
            ..Default::default()
        },
    )
}

/// As [`pipeline_with_failed_lookup`], with the failed query answering
/// `failed`.
fn pipeline_with_lookup_failing_as(
    partial: bool,
    cached: bool,
    failed: ExecResult,
) -> (InspectionSnapshot, String, Vec<String>) {
    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }
    const QUERY: &str = "dnf repoquery --installed --queryformat %{name} %{arch} %{from_repo}\n";
    let mut exec = MockExecutor::new()
        .with_command(
            "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
            ok(
                "0:aaa-known-1.0-1.el9.x86_64\n0:mystery-tool-1.0-1.el9.x86_64\n\
                0:vendor-agent-1.0-1.el9.x86_64\n",
            ),
        )
        .with_command(
            "rpm -qa --queryformat @@%{NAME}\\n[%{FILENAMES}\\n]",
            ok("@@aaa-known\n/usr/bin/aaa\n"),
        )
        .with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ok("aaa-known.x86_64\nmystery-tool.x86_64\nvendor-agent.x86_64\n"),
        )
        .with_command_prefix(
            "dnf repoquery --requires --resolve --recursive --installed",
            ok(""),
        )
        .with_command("dnf makecache", ok("Metadata cache created.\n"))
        .with_command(
            "dnf -C repolist --enabled -q",
            ok("repo id    repo name\nbaseos     BaseOS\n"),
        )
        .with_command_prefix("dnf -C repoquery --available", ok("aaa-known baseos\n"))
        .with_command(
            "find /var/cache/dnf -name *.rpm -type f",
            ok(if cached {
                "/var/cache/dnf/baseos/packages/mystery-tool-1.0-1.el9.x86_64.rpm\n\
                 /var/cache/dnf/baseos/packages/vendor-agent-1.0-1.el9.x86_64.rpm\n"
            } else {
                ""
            }),
        );
    if partial {
        exec = exec
            .with_command(
                &format!("{QUERY} aaa-known"),
                ok("aaa-known x86_64 baseos\n"),
            )
            .with_command(&format!("{QUERY} mystery-tool vendor-agent"), failed);
    } else {
        exec = exec.with_command_prefix(QUERY, failed);
    }

    let output_dir = TempDir::new().unwrap();
    let (snapshot, tarball_path) = run_pipeline(
        &build_source(),
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &[Box::new(RpmInspector::new()) as Box<dyn Inspector>],
        (
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
        ),
        &output_dir.path().join("artifacts"),
        "testhost",
    )
    .expect("pipeline should succeed");
    let containerfile = extract_text_files(&tarball_path)
        .into_iter()
        .find(|(path, _)| path.ends_with("Containerfile"))
        .expect("Containerfile in tarball")
        .1;
    let entries = list_tarball_entries(&tarball_path);
    (snapshot, containerfile, entries)
}

/// A package whose source-repo lookup failed, wholly or for its batch,
/// with or without its RPM in the dnf cache, is recorded as unknown, is
/// excluded for review with that cause, and renders as re-scan advice:
/// never a MANUAL block, a bundled RPM or a `COPY`.
#[test]
fn a_failed_source_repo_lookup_is_never_repoless() {
    use inspectah_core::defaults::reasons::{DefaultReason, NeedsReviewCause};

    for partial in [false, true] {
        for cached in [false, true] {
            let case = format!("partial {partial}, cached {cached}");
            let (snapshot, containerfile, entries) = pipeline_with_failed_lookup(partial, cached);
            let rpm = snapshot.rpm.as_ref().expect("rpm section");
            let unknown: Vec<&str> = rpm
                .packages_added
                .iter()
                .filter(|p| p.repo_attribution.lookup_failed())
                .map(|p| p.name.as_str())
                .collect();
            let expected: &[&str] = if partial {
                &["mystery-tool", "vendor-agent"]
            } else {
                &["aaa-known", "mystery-tool", "vendor-agent"]
            };
            assert_eq!(unknown, expected, "{case}");
            for pkg in rpm
                .packages_added
                .iter()
                .filter(|p| unknown.contains(&p.name.as_str()))
            {
                assert!(pkg.repoless_annotation.is_empty(), "{case}: {pkg:?}");
                assert!(!pkg.repoless_cached, "{case}: {pkg:?}");
                assert_eq!(pkg.cache_path, None, "{case}");
                assert_eq!(
                    pkg.disposition,
                    Disposition::decided(
                        false,
                        Some(DefaultReason::NeedsReview {
                            cause: NeedsReviewCause::SourceRepoUnknown
                        })
                    ),
                    "{case}: {}",
                    pkg.name
                );
            }
            if partial {
                let known = &rpm.packages_added[0];
                assert_eq!(known.source_repo, "baseos", "{case}");
            }
            assert!(
                snapshot
                    .warnings
                    .iter()
                    .any(|w| w.code() == Some("dnf_source_repos_unknown")),
                "{case}"
            );

            let block: Vec<&str> = containerfile
                .lines()
                .skip_while(|l| !l.starts_with("# Source repo unknown:"))
                .take_while(|l| !l.is_empty())
                .collect();
            let listed: Vec<String> = expected.iter().map(|n| format!("#   {n}.x86_64")).collect();
            let block: Vec<String> = block.iter().skip(1).map(|l| l.to_string()).collect();
            assert_eq!(block, listed, "{case}: {containerfile}");
            for name in expected {
                assert!(
                    !containerfile
                        .lines()
                        .any(|l| l.contains(name) && (l.contains("MANUAL") || l.contains("COPY"))),
                    "{case}: {containerfile}"
                );
            }
            assert!(!containerfile.contains("localinstall"), "{case}");
            assert!(
                !entries.iter().any(|e| e.contains("repoless-packages")),
                "{case}: {entries:?}"
            );
        }
    }
}

/// An operator who includes such a package gets the re-scan advice as
/// its TODO, not an install it cannot prove nor a repo-less route.
#[test]
fn an_included_lookup_failed_package_gets_re_scan_advice() {
    let (mut snapshot, _, _) = pipeline_with_failed_lookup(false, true);
    let rpm = snapshot.rpm.as_mut().expect("rpm section");
    for pkg in rpm.packages_added.iter_mut() {
        pkg.disposition = Disposition::decided(true, None);
    }
    let containerfile = render::containerfile::render_containerfile(&snapshot, None, None);
    assert!(
        containerfile.contains(
            "# TODO: 'mystery-tool.x86_64': source repo unknown, the scan could not look up \
             its repository. Re-scan with repository access."
        ),
        "{containerfile}"
    );
    assert!(
        !containerfile
            .lines()
            .any(|l| l.contains("mystery-tool") && !l.trim_start().starts_with('#')),
        "{containerfile}"
    );
    assert!(
        !containerfile.contains("# Source repo unknown:"),
        "{containerfile}"
    );
    assert!(
        !containerfile.contains("COPY repoless-packages"),
        "{containerfile}"
    );
    assert!(!containerfile.contains("# MANUAL"), "{containerfile}");
}

// ---------------------------------------------------------------------------
// The refresh outcome reaches the repo-less pass without the warnings
// ---------------------------------------------------------------------------

/// The repo-less pass learns that the rpm collector's `dnf makecache` did
/// not finish from the collector itself, not from the snapshot's
/// warnings: with every warning dropped before `finish_scan`, it still
/// runs no metadata query.
#[test]
fn the_repoless_pass_skips_its_queries_without_the_refresh_warning() {
    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }
    let exec = MockExecutor::new()
        .with_command(
            "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
            ok("0:mystery-tool-1.0-1.el9.x86_64\n"),
        )
        .with_command(
            "dnf repoquery --installed --queryformat %{name} %{arch} %{from_repo}\n \
             mystery-tool",
            ok("mystery-tool x86_64 @System\n"),
        )
        .with_command(
            "dnf makecache",
            ExecResult {
                stderr: "Error: Failed to download metadata for repo 'baseos'\n".into(),
                exit_code: 1,
                ..Default::default()
            },
        )
        .with_command(
            "dnf -C repolist --enabled -q",
            ok("repo id    repo name\nbaseos     BaseOS\n"),
        )
        .with_command_prefix("dnf -C repoquery --available", ok(""));
    let screened = inspectah_core::machine_state::ScreenedExecutor::new(&exec);
    let collected = collect(
        &build_source(),
        &screened,
        &[Box::new(RpmInspector::new()) as Box<dyn Inspector>],
        &inspectah_core::test_support::test_target(),
        &inspectah_core::test_support::test_base(),
        &NullProgress,
        &AtomicBool::new(false),
    );
    let mut snapshot = validate(collected)
        .expect("validation should pass")
        .state
        .snapshot;
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w.code() == Some("dnf_metadata_refresh_failed"))
    );
    snapshot.warnings.clear();
    let before = exec.command_log().len();
    inspectah_pipeline::orchestrate::finish_scan(&mut snapshot, &screened);
    let after: Vec<String> = exec.command_log().split_off(before);
    assert!(
        !after.iter().any(|l| l.contains(" -C ")),
        "the repo-less pass ran a metadata query: {after:?}"
    );
    let skipped: Vec<&str> = snapshot
        .warnings
        .iter()
        .filter(|w| w.code() == Some("dnf_query_failed"))
        .map(|w| w.extra["failure"]["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        skipped,
        ["refresh_did_not_finish", "refresh_did_not_finish"],
        "{:?}",
        snapshot.warnings
    );
}

/// A host where dnf cannot be run at all (exit 127) gets advice to make
/// the dnf command usable before re-scanning, in the warning, the
/// review cause, the Containerfile block and an included package's TODO;
/// re-scanning with repository access alone would fail again.
#[test]
fn a_lookup_with_no_dnf_says_to_make_dnf_usable() {
    let not_found = ExecResult {
        stderr: "env: 'dnf': No such file or directory\n".into(),
        exit_code: 127,
        ..Default::default()
    };
    let (snapshot, containerfile, _) = pipeline_with_lookup_failing_as(false, false, not_found);
    let rpm = snapshot.rpm.as_ref().expect("rpm section");
    for pkg in &rpm.packages_added {
        let cause = serde_json::to_value(&pkg.disposition).unwrap()["reason"]["cause"].clone();
        assert_eq!(
            cause, "dnf_unavailable",
            "{}: {:?}",
            pkg.name, pkg.disposition
        );
    }
    let warning = snapshot
        .warnings
        .iter()
        .find(|w| w.code() == Some("dnf_unavailable"))
        .unwrap_or_else(|| panic!("{:?}", snapshot.warnings));
    assert!(
        warning.message.contains("Make the dnf command usable"),
        "{}",
        warning.message
    );
    assert!(
        containerfile.contains(
            "# Source repo unknown: dnf could not be run on the host, so the scan could not \
             look up which repository these packages came from. Make the dnf command usable \
             on the host, then re-scan. (3)"
        ),
        "{containerfile}"
    );

    let mut included = snapshot.clone();
    for pkg in included.rpm.as_mut().unwrap().packages_added.iter_mut() {
        pkg.disposition = Disposition::decided(true, None);
    }
    let containerfile = render::containerfile::render_containerfile(&included, None, None);
    assert!(
        containerfile.contains(
            "# TODO: 'mystery-tool.x86_64': source repo unknown, dnf could not be run on the \
             host. Make the dnf command usable on the host, then re-scan."
        ),
        "{containerfile}"
    );
}
