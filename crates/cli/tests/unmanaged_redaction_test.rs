//! Unmanaged payloads through redaction, end to end: a host with an
//! `.env` file and a compose file under `/opt`, scanned by the real
//! collectors, bundled with `--include-unmanaged`'s bundler, rendered,
//! packed, and exported again by refine.

use crate::sysctl_hosts::{SysctlHost, bundled_export, export_session, pkg_source, reload};
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::containers::ContainersInspector;
use inspectah_collect::inspectors::kernelboot::KernelbootInspector;
use inspectah_collect::inspectors::nonrpm::NonRpmInspector;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::selinux::SelinuxInspector;
use inspectah_collect::inspectors::storage::StorageInspector;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::types::nonrpm::{PayloadRedaction, UncheckedPayload};
use inspectah_refine::session::RefineSession;

/// The token and the password the planted files hold.
const API_TOKEN: &str = "DRIFTIFY_FAKE_TOKEN_12345";
const MONGO_PASSWORD: &str = "m0ng0pass";
const PG_PASSWORD: &str = "DRIFTIFY_FAKE_pgpass123";

const ENV_PATH: &str = "/opt/myapp/.env";
const COMPOSE_PATH: &str = "/opt/myapp/docker-compose.yml";
const PLAIN_PATH: &str = "/opt/myapp/settings.ini";

fn env_file() -> String {
    format!(
        "API_TOKEN={API_TOKEN}\nMONGODB_URL=mongodb://admin:{MONGO_PASSWORD}@mongo.internal:27017/admin\n"
    )
}

fn compose_file() -> String {
    format!(
        "version: \"3.8\"\n\
         services:\n  \
           db:\n    \
             image: docker.io/library/postgres:16\n    \
             environment:\n      \
               POSTGRES_PASSWORD: {PG_PASSWORD}\n"
    )
}

/// A file with no credential: it ships byte for byte.
const PLAIN: &str = "[server]\nport = 8080\nworkers = 4\n";

/// The three payloads, in the mock host and on disk under the host root
/// the bundler copies from.
fn host() -> (MockExecutor, tempfile::TempDir) {
    host_of(&[
        (ENV_PATH, env_file().into_bytes()),
        (COMPOSE_PATH, compose_file().into_bytes()),
        (PLAIN_PATH, PLAIN.as_bytes().to_vec()),
    ])
}

/// `files` in the mock host and on disk under the host root the bundler
/// copies from.
fn host_of(files: &[(&str, Vec<u8>)]) -> (MockExecutor, tempfile::TempDir) {
    host_with(SysctlHost::new(), files)
}

/// [`host_of`] over a host that already answers some commands.
pub(crate) fn host_with(
    mut host: SysctlHost,
    files: &[(&str, Vec<u8>)],
) -> (MockExecutor, tempfile::TempDir) {
    let root = tempfile::tempdir().expect("a host root");
    for (path, content) in files {
        host = host.file_bytes(path, content);
        let on_disk = root.path().join(path.trim_start_matches('/'));
        std::fs::create_dir_all(on_disk.parent().unwrap()).unwrap();
        std::fs::write(on_disk, content).unwrap();
    }
    (host.build(), root)
}

/// The scan with `--include-unmanaged`, in `scan.rs`'s order: the
/// collectors that read these files, validation, redaction (none when
/// `raw`, as `--no-redaction` runs), then the unmanaged walk through the
/// read gate into the same ownership recorder, then the ownership pass,
/// then `finish_scan`.
pub(crate) fn scan(
    exec: &MockExecutor,
    raw: bool,
    extra: Vec<Box<dyn Inspector>>,
) -> InspectionSnapshot {
    scan_with(exec, raw, extra, true)
}

/// [`scan`], with the unmanaged walk only when `include_unmanaged`.
fn scan_with(
    exec: &MockExecutor,
    raw: bool,
    extra: Vec<Box<dyn Inspector>>,
    include_unmanaged: bool,
) -> InspectionSnapshot {
    let mut inspectors: Vec<Box<dyn Inspector>> = vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
        Box::new(NonRpmInspector::with_roots(vec!["/opt".into()])),
        Box::new(ContainersInspector::new()),
    ];
    inspectors.extend(extra);
    let gate = inspectah_core::machine_state::ScreenedExecutor::new(exec);
    let accounts = inspectah_collect::accounts::index_host_accounts(&gate);
    let ownership = inspectah_core::ownership_recorder::OwnershipRecorder::new();
    let collected = inspectah_pipeline::collect::collect_shared(
        &pkg_source(),
        &gate,
        &inspectors,
        &inspectah_core::test_support::test_target(),
        &inspectah_core::test_support::test_base(),
        &inspectah_core::traits::progress::NullProgress,
        &std::sync::atomic::AtomicBool::new(false),
        &accounts,
        &ownership,
    );
    let mut snap = inspectah_pipeline::validate::validate(collected)
        .expect("the snapshot validates")
        .state
        .snapshot;
    if raw {
        snap.sensitive_snapshot = true;
        snap.redaction_state = Some(inspectah_core::types::redaction::RedactionState::Raw);
        snap.secrets_in_place = inspectah_pipeline::redaction::in_place::secrets_in_place(&snap);
    } else {
        inspectah_pipeline::redaction::redact(
            &mut snap,
            &inspectah_pipeline::redaction::RedactOptions::default(),
        );
    }
    if include_unmanaged {
        snap.unmanaged_files = Some(inspectah_collect::inspectors::nonrpm::scan_unmanaged_files(
            &gate,
            &ownership,
            &[],
            &[],
            &mut Vec::new(),
        ));
        // As the scan does: the walk runs after redaction.
        inspectah_pipeline::redaction::engine::redact_unmanaged_link_targets(&mut snap);
    }
    inspectah_pipeline::collect::finish_ownership(&mut snap, &gate, &accounts, ownership);
    inspectah_pipeline::orchestrate::finish_scan(&mut snap, exec);
    inspectah_pipeline::redaction::engine::drop_rows_of_withheld_files(&mut snap);
    inspectah_pipeline::redaction::in_place::list_link_targets(&mut snap);
    reload(&snap)
}

/// What one scan produced: the snapshot as the bundler left it, the scan
/// export, and a refine session opened on the packed scan tarball, which
/// `_packed` keeps on disk for the session's export to read.
pub(crate) struct Exported {
    pub(crate) snap: InspectionSnapshot,
    pub(crate) scan_tree: tempfile::TempDir,
    pub(crate) session: RefineSession,
    pub(crate) _packed: tempfile::TempDir,
}

pub(crate) fn export(exec: &MockExecutor, root: &std::path::Path, raw: bool) -> Exported {
    export_with(exec, root, raw, Vec::new())
}

/// [`export`] with `extra` inspectors run beside the four it always runs.
fn export_with(
    exec: &MockExecutor,
    root: &std::path::Path,
    raw: bool,
    extra: Vec<Box<dyn Inspector>>,
) -> Exported {
    export_snapshot(scan(exec, raw, extra), exec, root)
}

/// [`export`] of a snapshot already scanned.
pub(crate) fn export_snapshot(
    mut snap: InspectionSnapshot,
    exec: &MockExecutor,
    root: &std::path::Path,
) -> Exported {
    let scan_tree = bundled_export(&mut snap, exec, root);
    let packed = tempfile::tempdir().unwrap();
    let tarball = packed.path().join("scan.tar.gz");
    inspectah_pipeline::render::tarball::create_tarball(
        scan_tree.path(),
        &tarball,
        "host",
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the scan tarball packs");
    let mut session = inspectah_refine::tarball::from_tarball(&tarball).expect("refine opens it");
    session.set_tarball_path(tarball);
    Exported {
        snap,
        scan_tree,
        session,
        _packed: packed,
    }
}

/// Every file under `dir`, with its bytes.
fn files(dir: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for entry in std::fs::read_dir(&d).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                out.push((path.display().to_string(), bytes));
            }
        }
    }
    out
}

fn contains(bytes: &[u8], needle: &str) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// The release check's S1: no planted secret is in either export or the
/// snapshot; the bundled `.env` is the redacted copy `env-files/` holds;
/// the compose file ships redacted; `secrets-review.md` names each
/// shipped copy and does not call either unmatched; refine asks for the
/// acknowledgment. The control file ships byte for byte.
#[test]
fn unmanaged_credentials_ship_redacted_on_both_export_paths() {
    let (exec, root) = host();
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);

    let items = &snap.unmanaged_files.as_ref().expect("a section").items;
    let state = |path: &str| {
        items
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is an item"))
            .payload_redaction
    };
    assert_eq!(state(ENV_PATH), PayloadRedaction::Redacted);
    assert_eq!(state(COMPOSE_PATH), PayloadRedaction::Redacted);
    assert_eq!(state(PLAIN_PATH), PayloadRedaction::Unchanged);

    let refine_tree = export_session(&session);
    let mut all = vec![(
        "snapshot".to_string(),
        serde_json::to_vec(&snap).expect("the snapshot serializes"),
    )];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for secret in [API_TOKEN, MONGO_PASSWORD, PG_PASSWORD] {
        for (where_, bytes) in &all {
            assert!(!contains(bytes, secret), "{where_} holds {secret}");
        }
    }

    for (via, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
        crate::copy_source_exists_test::assert_every_copy_source_exists(via, tree);
        let shipped = |path: &str| {
            std::fs::read_to_string(tree.join("unmanaged").join(&path[1..]))
                .unwrap_or_else(|e| panic!("{via}: {path} ships: {e}"))
        };
        let env = shipped(ENV_PATH);
        assert!(env.contains("REDACTED_"), "{via}: {env}");
        assert_eq!(
            env,
            std::fs::read_to_string(tree.join("env-files/opt/myapp/.env")).unwrap(),
            "{via}: one redacted text for the .env file"
        );
        let compose = shipped(COMPOSE_PATH);
        assert!(compose.contains("POSTGRES_PASSWORD"), "{via}: {compose}");
        assert!(compose.contains("REDACTED"), "{via}: {compose}");
        assert_eq!(
            shipped(PLAIN_PATH),
            PLAIN,
            "{via}: the control ships as read"
        );

        let review = std::fs::read_to_string(tree.join("secrets-review.md")).unwrap();
        for path in [ENV_PATH, COMPOSE_PATH] {
            let section = review
                .split("\n## ")
                .find(|s| s.starts_with(&format!("`{path}`")))
                .unwrap_or_else(|| panic!("{via}: a section for {path}:\n{review}"));
            assert!(
                section.contains(&format!("`unmanaged{path}`")),
                "{via}: names the shipped copy:\n{section}"
            );
            assert!(section.contains("with placeholders in place"), "{section}");
            assert!(!section.contains("Not matched"), "{via}:\n{section}");
        }
        let cf = std::fs::read_to_string(tree.join("Containerfile")).unwrap();
        assert!(cf.contains("REDACTED_* placeholders"), "{via}:\n{cf}");
    }

    assert!(session.is_sensitive(), "refine asks for the acknowledgment");
    let view = inspectah_web::adapter::build_web_view(&session);
    assert!(serde_json::to_value(&view).unwrap()["session_is_sensitive"] == true);
}

/// `--no-redaction` keeps the raw bundle by design: every payload ships
/// byte for byte, nothing is marked redacted, and the session is
/// sensitive because the snapshot is.
#[test]
fn no_redaction_ships_unmanaged_payloads_raw() {
    let (exec, root) = host();
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), true);
    for (path, content) in [
        (ENV_PATH, env_file()),
        (COMPOSE_PATH, compose_file()),
        (PLAIN_PATH, PLAIN.to_string()),
    ] {
        let shipped =
            std::fs::read_to_string(scan_tree.path().join("unmanaged").join(&path[1..])).unwrap();
        assert_eq!(shipped, content, "{path}");
    }
    assert!(
        snap.unmanaged_files
            .as_ref()
            .unwrap()
            .items
            .iter()
            .all(|f| f.payload_redaction == PayloadRedaction::Unchanged)
    );
    assert!(snap.sensitive_snapshot);
    assert!(session.is_sensitive());
}

/// A raw scan lists the credentials in what it bundles, each with its line,
/// and a file it could not read as text as not checked. Every payload still
/// ships as read, the snapshot stays raw with no redaction recorded, and
/// refine's export keeps the list. An edit there takes a value out of the
/// image's file and not out of the snapshot: the review still lists it, says
/// that it was found at scan time and names the snapshot.
#[test]
fn no_redaction_lists_what_the_bundled_files_hold() {
    use inspectah_core::types::redaction::{InPlaceBasis, RedactionState};
    use inspectah_refine::types::{ItemId, RefinementOp};
    const EDITED: &str = "/etc/myapp/app.conf";
    const AS_SCANNED: &str = "# app\npassword=raw-edited-0-pw\n";
    const TOOL: &str = "/opt/tool/bin/tool";
    const KEPT_CONF: &str = "/opt/app/kept.conf";
    let mut payloads = reproducers();
    payloads.extend([
        (ENV_PATH, env_file().into_bytes()),
        (COMPOSE_PATH, compose_file().into_bytes()),
        (PLAIN_PATH, PLAIN.as_bytes().to_vec()),
        (KEPT_CONF, service_conf(1, "raw-listed-0-pw")),
        (TOOL, ELF.to_vec()),
    ]);
    // Key material is withheld from every scan, raw or not.
    payloads.retain(|(path, _)| ![KEYED_ENV, TEMPLATE].contains(path));
    let host = SysctlHost::new()
        .file(EDITED, AS_SCANNED)
        .link(CRED_LINK, CRED_LINK_TARGET)
        .command(&format!("test -L {CRED_LINK}"), 0, "", "");
    let (exec, root) = host_with(host, &payloads);
    let on_disk = root.path().join(&CRED_LINK[1..]);
    std::fs::create_dir_all(on_disk.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(CRED_LINK_TARGET, on_disk).unwrap();
    let Exported {
        snap,
        scan_tree,
        mut session,
        _packed,
    } = export(&exec, root.path(), true);

    for (path, content) in &payloads {
        let shipped = std::fs::read(scan_tree.path().join("unmanaged").join(&path[1..])).unwrap();
        assert!(shipped == *content, "{path} ships as read");
    }
    assert_eq!(snap.redaction_state, Some(RedactionState::Raw));
    assert_eq!(snap.redactions, []);

    let not_checked = |why| InPlaceBasis::NotChecked { why };
    let rows: Vec<_> = snap
        .secrets_in_place
        .iter()
        .map(|r| (r.path.trim_start_matches('/'), r.line, r.basis.clone()))
        .collect();
    for (path, line, basis) in [
        (ENV_PATH, Some(1), InPlaceBasis::Matched),
        (ENV_PATH, Some(2), InPlaceBasis::Matched),
        (COMPOSE_PATH, Some(6), InPlaceBasis::Matched),
        (KEPT_CONF, Some(4), InPlaceBasis::Matched),
        (EDITED, Some(2), InPlaceBasis::Matched),
        (CRED_LINK, None, InPlaceBasis::Matched),
        (LATIN1_ENV, None, not_checked(UncheckedPayload::NotUtf8)),
        (HUGE_LOG, None, not_checked(UncheckedPayload::TooLarge)),
    ] {
        let row = (&path[1..], line, basis);
        assert!(rows.contains(&row), "{row:?} is not in {rows:#?}");
    }
    for clean in [PLAIN_PATH, CA_BUNDLE, TOOL] {
        assert!(!rows.iter().any(|(path, ..)| *path == &clean[1..]));
    }

    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config {
                path: EDITED.into(),
            },
            content: "enabled=true\n".into(),
            based_on: None,
            acknowledged: false,
        })
        .expect("the edit applies");
    let refined = export_session(&session);
    let read = |name: &str| std::fs::read_to_string(refined.path().join(name)).unwrap();
    assert_eq!(read(&format!("config{EDITED}")), "enabled=true\n");
    let json = read("inspection-snapshot.json");
    assert!(json.contains("raw-edited-0-pw"), "the host's version stays");
    let refined = InspectionSnapshot::load(&json).expect("the refined snapshot loads");
    assert_eq!(refined.secrets_in_place, snap.secrets_in_place);
    let review = read("secrets-review.md");
    for text in [
        "A later edit, in refine too, can move a line or take a value out of the file.",
        "`inspection-snapshot.json` can hold it, and keeps the host's version of a file edited in \
         refine.",
        "## `/etc/myapp/app.conf`\n\n**To move it out:** The image carries this file. If a value \
         listed here is still in it, have each machine",
        "| 2 | `password` | known pattern |",
    ] {
        assert!(review.contains(text), "{text}: {review}");
    }
}

/// The token every reproducer holds, and a key body split into groups of
/// four by spaces, which the key screening passes and from which removing
/// the spaces recovers the key.
const TOKEN: &str = "supersecretvalue123";
const KEY_BODY: &str =
    "MC4C AQAw BQYD K2Vw BCIE IBQh 0WfR 6aXE BHdg fX4i x5qD YmYR BZGZ EmNF dzJ1 Owlp";
/// Two runs of `KEY_BODY` with the spaces taken out.
const KEY_RUNS: [&str; 2] = [
    "MC4CAQAwBQYDK2VwBCIEIBQh0WfR6aXE",
    "BHdgfX4ix5qDYmYRBZGZEmNFdzJ1Owlp",
];

const LATIN1_ENV: &str = "/opt/legacy/.env";
const KEYED_ENV: &str = "/opt/keyed/.env";
const TEMPLATE: &str = "/opt/tmpl/template.json";
const HUGE_LOG: &str = "/opt/logs/huge.log";
const CA_BUNDLE: &str = "/opt/trust/ca-bundle.pem";

/// A CA bundle of two certificates.
const CA_BUNDLE_TEXT: &str = "-----BEGIN CERTIFICATE-----\n\
    MIIFazCCA1OgAwIBAgIRAIIQz7DSQONZRGPgu2OCiwAwDQYJKoZIhvcNAQELBQAw\n\
    TzELMAkGA1UEBhMCVVMxKTAnBgNVBAoTIEludGVybmV0IFNlY3VyaXR5IFJlc2Vh\n\
    cmNoIEdyb3VwMRUwEwYDVQQDEwxJU1JHIFJvb3QgWDEwHhcNMTUwNjA0MTEwNDM4\n\
    -----END CERTIFICATE-----\n\
    -----BEGIN CERTIFICATE-----\n\
    MIICGzCCAaGgAwIBAgIQQdKd0XLq7qeAwSxs6S+HUjAKBggqhkjOPQQDAzBPMQsw\n\
    CQYDVQQGEwJVUzEpMCcGA1UEChMgSW50ZXJuZXQgU2VjdXJpdHkgUmVzZWFyY2gg\n\
    -----END CERTIFICATE-----\n";

/// The size of the oversized text file: over the 8 MiB the bundler reads
/// whole to redact.
const HUGE_LEN: usize = 8 * 1024 * 1024 + 1;

/// The reviewer's reproducers: a Latin-1 `.env` with a token; an `.env`
/// holding a space-split private key and a token; a JSON template with a
/// token between private-key markers and between certificate markers; an
/// oversized log with a password; and a real CA bundle.
fn reproducers() -> Vec<(&'static str, Vec<u8>)> {
    let mut latin1 = b"# caf\xe9\nAPI_TOKEN=".to_vec();
    latin1.extend_from_slice(TOKEN.as_bytes());
    latin1.push(b'\n');
    let keyed = format!(
        "TLS_KEY=\"-----BEGIN PRIVATE KEY----- {KEY_BODY} -----END PRIVATE KEY-----\"\n\
         API_TOKEN={TOKEN}\n"
    );
    let template = format!(
        "{{\n  \"key\": {{\n    \"begin\": \"-----BEGIN PRIVATE KEY-----\",\n    \
         \"api_token\": \"{TOKEN}\",\n    \"end\": \"-----END PRIVATE KEY-----\"\n  }},\n  \
         \"cert\": {{\n    \"begin\": \"-----BEGIN CERTIFICATE-----\",\n    \
         \"password\": \"{TOKEN}\",\n    \"end\": \"-----END CERTIFICATE-----\"\n  }}\n}}\n"
    );
    let mut huge = format!("password={TOKEN}\n").into_bytes();
    huge.resize(HUGE_LEN, b'x');
    vec![
        (LATIN1_ENV, latin1),
        (KEYED_ENV, keyed.into_bytes()),
        (TEMPLATE, template.into_bytes()),
        (HUGE_LOG, huge),
        (CA_BUNDLE, CA_BUNDLE_TEXT.as_bytes().to_vec()),
    ]
}

/// No reproducer ships a credential on either export path: the Latin-1
/// `.env` and the oversized log are withheld, each with a refine row
/// saying why, an excluded `secrets-review.md` entry, no `COPY` and no
/// bundled copy; the space-split key is gone from `unmanaged/`,
/// `env-files/` and the snapshot; the template's tokens are replaced with
/// its markers kept; the CA bundle ships byte for byte. Refine asks for
/// the acknowledgment.
#[test]
fn unmanaged_reproducers_never_ship_a_credential() {
    let (exec, root) = host_of(&reproducers());
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);

    let items = &snap.unmanaged_files.as_ref().expect("a section").items;
    let state = |path: &str| {
        items
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is an item"))
            .payload_redaction
    };
    assert_eq!(
        state(LATIN1_ENV),
        PayloadRedaction::Withheld(UncheckedPayload::NotUtf8)
    );
    assert_eq!(
        state(HUGE_LOG),
        PayloadRedaction::Withheld(UncheckedPayload::TooLarge)
    );
    assert_eq!(state(KEYED_ENV), PayloadRedaction::Redacted);
    assert_eq!(state(TEMPLATE), PayloadRedaction::Redacted);
    assert_eq!(state(CA_BUNDLE), PayloadRedaction::Unchanged);

    let refine_tree = export_session(&session);
    let mut all = vec![(
        "snapshot".to_string(),
        serde_json::to_vec(&snap).expect("the snapshot serializes"),
    )];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for (where_, bytes) in &all {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(TOKEN), "{where_} holds the token");
        for run in KEY_RUNS {
            let packed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            assert!(!packed.contains(run), "{where_} holds key material");
        }
    }

    for (via, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
        crate::copy_source_exists_test::assert_every_copy_source_exists(via, tree);
        let bundled = |path: &str| tree.join("unmanaged").join(&path[1..]);
        let cf = std::fs::read_to_string(tree.join("Containerfile")).unwrap();
        let review = std::fs::read_to_string(tree.join("secrets-review.md")).unwrap();
        for path in [LATIN1_ENV, HUGE_LOG] {
            assert!(!bundled(path).exists(), "{via}: {path} is bundled");
            assert!(
                !cf.lines()
                    .any(|l| !l.starts_with('#') && l.contains(&path[1..])),
                "{via}: {path} is copied:\n{cf}"
            );
            let section = review
                .split("\n## ")
                .find(|s| s.starts_with(&format!("`{path}`")))
                .unwrap_or_else(|| panic!("{via}: a section for {path}:\n{review}"));
            assert!(
                section.contains("Left out of this export"),
                "{via}:\n{section}"
            );
            assert!(section.contains("whole file left out"), "{via}:\n{section}");
        }
        let keyed = std::fs::read_to_string(bundled(KEYED_ENV)).unwrap();
        assert!(keyed.contains("REDACTED_"), "{via}: {keyed}");
        assert_eq!(
            keyed,
            std::fs::read_to_string(tree.join("env-files/opt/keyed/.env")).unwrap(),
            "{via}: one redacted text for the .env file"
        );
        let template = std::fs::read_to_string(bundled(TEMPLATE)).unwrap();
        for marker in [
            "-----BEGIN PRIVATE KEY-----",
            "-----END PRIVATE KEY-----",
            "-----BEGIN CERTIFICATE-----",
            "-----END CERTIFICATE-----",
        ] {
            assert!(template.contains(marker), "{via}: {template}");
        }
        assert_eq!(
            std::fs::read_to_string(bundled(CA_BUNDLE)).unwrap(),
            CA_BUNDLE_TEXT,
            "{via}: the CA bundle ships as read"
        );
    }

    assert!(session.is_sensitive(), "refine asks for the acknowledgment");
    let view = serde_json::to_value(inspectah_web::adapter::build_web_view(&session)).unwrap();
    let row = |path: &str| {
        view["unmanaged_files"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["items"].as_array().unwrap())
            .find(|i| i["path"] == path)
            .unwrap_or_else(|| panic!("a refine row for {path}"))
            .clone()
    };
    for path in [LATIN1_ENV, HUGE_LOG] {
        let withheld = &row(path)["withheld"];
        assert_eq!(withheld["why"], "UncheckedPayload", "{path}: {withheld}");
        assert!(
            withheld["text"]
                .as_str()
                .unwrap()
                .contains("could not check this unmanaged file for credentials"),
            "{path}: {withheld}"
        );
    }
    assert!(row(CA_BUNDLE).get("withheld").is_none());
}

/// `--no-redaction` ships the reproducers as the host had them, the
/// oversized log and the Latin-1 file included, and records nothing
/// withheld.
#[test]
fn no_redaction_ships_the_reproducers_raw() {
    let files = reproducers();
    let (exec, root) = host_of(&files);
    let Exported {
        snap, scan_tree, ..
    } = export(&exec, root.path(), true);
    for (path, content) in &files {
        let shipped = std::fs::read(scan_tree.path().join("unmanaged").join(&path[1..])).unwrap();
        assert!(shipped == *content, "{path}");
    }
    assert!(
        snap.unmanaged_files
            .as_ref()
            .unwrap()
            .items
            .iter()
            .all(|f| f.payload_redaction == PayloadRedaction::Unchanged)
    );
}

const NUL_ENV: &str = "/opt/nul/.env";
const NUL_LOG: &str = "/opt/logs/nul.log";
const PROXY_ENV: &str = "/opt/proxy/.env";
const PROXY_CONF: &str = "/opt/proxy/dnf.conf";
const ELF_BIN: &str = "/opt/tools/bin/tool";
const GZIP_DATA: &str = "/opt/tools/share/data.gz";

/// The start of an x86-64 ELF executable: its 64-byte header and its
/// first instructions.
pub(crate) const ELF: &[u8] = b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x02\x00\x3e\x00\x01\x00\x00\x00\x40\x10\x40\x00\x00\x00\x00\x00\
    \x40\x00\x00\x00\x00\x00\x00\x00\x98\x3a\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x40\x00\x38\x00\x0d\x00\x40\x00\x1f\x00\x1e\x00\
    \xf3\x0f\x1e\xfa\x31\xed\x49\x89\xd1";

/// `hello` compressed by gzip.
const GZIP: &[u8] = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03\xcb\x48\xcd\xc9\xc9\x07\x00\
    \x86\xa6\x10\x36\x05\x00\x00\x00";

/// The round-two reproducers: a NUL byte in a valid UTF-8 `.env` and in
/// an oversized log, and a proxy password opening a private key whose
/// body is split by spaces, in an `.env` the snapshot also holds and in
/// a file only the bundle holds. Controls: a real ELF and gzip header.
fn nul_and_proxy_reproducers() -> Vec<(&'static str, Vec<u8>)> {
    let nul_env = format!("#\x00\nAPI_TOKEN={TOKEN}\n");
    let mut nul_log = format!("password={TOKEN}\n\x00").into_bytes();
    nul_log.resize(HUGE_LEN, b'x');
    let proxy = format!(
        "proxy_password=-----BEGIN PRIVATE KEY-----\n{KEY_BODY}\n-----END PRIVATE KEY-----\n"
    );
    vec![
        (NUL_ENV, nul_env.into_bytes()),
        (NUL_LOG, nul_log),
        (PROXY_ENV, proxy.clone().into_bytes()),
        (PROXY_CONF, proxy.into_bytes()),
        (ELF_BIN, ELF.to_vec()),
        (GZIP_DATA, GZIP.to_vec()),
    ]
}

/// A NUL byte does not decide "binary", and a masker never hides a key
/// from the pattern pass: on both export paths no token or key material
/// is in `unmanaged/`, `env-files/` or the snapshot. The NUL `.env` and
/// the proxy `.env` ship the snapshot's own redacted copy, the oversized
/// log is withheld, and the ELF and gzip files ship byte for byte.
#[test]
fn nul_bytes_and_masked_key_markers_never_ship_a_credential() {
    let (exec, root) = host_of(&nul_and_proxy_reproducers());
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);

    let items = &snap.unmanaged_files.as_ref().expect("a section").items;
    let state = |path: &str| {
        items
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is an item"))
            .payload_redaction
    };
    for path in [NUL_ENV, PROXY_ENV, PROXY_CONF] {
        assert_eq!(state(path), PayloadRedaction::Redacted, "{path}");
    }
    assert_eq!(
        state(NUL_LOG),
        PayloadRedaction::Withheld(UncheckedPayload::TooLarge)
    );
    for path in [ELF_BIN, GZIP_DATA] {
        assert_eq!(state(path), PayloadRedaction::Unchanged, "{path}");
    }

    let refine_tree = export_session(&session);
    let mut all = vec![(
        "snapshot".to_string(),
        serde_json::to_vec(&snap).expect("the snapshot serializes"),
    )];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for (where_, bytes) in &all {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(TOKEN), "{where_} holds the token");
        let packed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        for run in KEY_RUNS {
            assert!(!packed.contains(run), "{where_} holds key material");
        }
    }

    for (via, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
        crate::copy_source_exists_test::assert_every_copy_source_exists(via, tree);
        let bundled = |path: &str| tree.join("unmanaged").join(&path[1..]);
        for path in [NUL_ENV, PROXY_ENV] {
            assert_eq!(
                std::fs::read(bundled(path)).unwrap(),
                std::fs::read(tree.join("env-files").join(&path[1..])).unwrap(),
                "{via}: {path} ships the snapshot's copy"
            );
        }
        assert!(!bundled(NUL_LOG).exists(), "{via}: the NUL log is bundled");
        assert_eq!(std::fs::read(bundled(ELF_BIN)).unwrap(), ELF, "{via}");
        assert_eq!(std::fs::read(bundled(GZIP_DATA)).unwrap(), GZIP, "{via}");
    }
    assert!(session.is_sensitive(), "refine asks for the acknowledgment");
}

const URL_ENV: &str = "/opt/svc/.env";
const PEM_COMPOSE: &str = "/opt/pem/docker-compose.yml";
const PLAIN_ENV: &str = "/opt/plain/.env";
const PLAIN_COMPOSE: &str = "/opt/plain/docker-compose.yml";

/// The URL password the `.env` reproducer holds under a neutral name.
const URL_PASSWORD: &str = "orchid92";

/// The round-three reproducers, both in files the snapshot also holds: an
/// `.env` URL password under a name no hint reads, and a compose private
/// key whose `BEGIN` marker sits on a line the compose pass rewrites,
/// with its body split by spaces. Controls: an `.env` and a compose file
/// with no credential.
fn original_text_reproducers() -> Vec<(&'static str, Vec<u8>)> {
    let url_env = format!("SERVICE_URL=https://deploy:{URL_PASSWORD}@api.example.test/v1\n");
    let pem_compose = format!(
        "services:\n  app:\n    image: docker.io/library/nginx:1.27\n    environment:\n      \
         PRIVATE_KEY: -----BEGIN PRIVATE KEY-----\n        {KEY_BODY}\n        \
         -----END PRIVATE KEY-----\n"
    );
    vec![
        (URL_ENV, url_env.into_bytes()),
        (PEM_COMPOSE, pem_compose.into_bytes()),
        (PLAIN_ENV, b"PORT=8080\nLOG_LEVEL=info\n".to_vec()),
        (
            PLAIN_COMPOSE,
            b"services:\n  web:\n    image: docker.io/library/nginx:1.27\n    environment:\n      TZ: UTC\n"
                .to_vec(),
        ),
    ]
}

/// The snapshot pass matches on the original text, so neither reproducer
/// ships its credential on either export path: not in `unmanaged/`,
/// `env-files/`, the snapshot JSON (compose `raw_content` included) or
/// any `COPY` source. The controls ship byte for byte everywhere.
#[test]
fn snapshot_twins_match_secrets_on_the_original_text() {
    let reproducers = original_text_reproducers();
    let (exec, root) = host_of(&reproducers);
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);

    let original = |path: &str| {
        reproducers
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, bytes)| String::from_utf8(bytes.clone()).unwrap())
            .unwrap()
    };
    let compose_copy = |path: &str| {
        snap.containers
            .iter()
            .flat_map(|c| &c.compose_files)
            .find(|c| c.path.trim_start_matches('/') == &path[1..])
            .and_then(|c| c.raw_content.clone())
            .unwrap_or_else(|| panic!("the snapshot holds {path}"))
    };
    let env_copy = |path: &str| {
        snap.non_rpm_software
            .iter()
            .flat_map(|n| &n.env_files)
            .find(|e| e.path.trim_start_matches('/') == &path[1..])
            .map(|e| e.content.clone())
            .unwrap_or_else(|| panic!("the snapshot holds {path}"))
    };
    assert_eq!(env_copy(PLAIN_ENV), original(PLAIN_ENV));
    assert_eq!(compose_copy(PLAIN_COMPOSE), original(PLAIN_COMPOSE));
    assert!(compose_copy(PEM_COMPOSE).contains("PRIVATE_KEY: "));

    let items = &snap.unmanaged_files.as_ref().expect("a section").items;
    let state = |path: &str| {
        items
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is an item"))
            .payload_redaction
    };
    assert_eq!(state(URL_ENV), PayloadRedaction::Redacted);
    assert_eq!(state(PEM_COMPOSE), PayloadRedaction::Redacted);
    assert_eq!(state(PLAIN_ENV), PayloadRedaction::Unchanged);
    assert_eq!(state(PLAIN_COMPOSE), PayloadRedaction::Unchanged);

    let refine_tree = export_session(&session);
    let mut all = vec![(
        "snapshot".to_string(),
        serde_json::to_vec(&snap).expect("the snapshot serializes"),
    )];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for (where_, bytes) in &all {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(URL_PASSWORD), "{where_} holds the password");
        let packed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        for run in KEY_RUNS {
            assert!(!packed.contains(run), "{where_} holds key material");
        }
    }

    for (via, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
        crate::copy_source_exists_test::assert_every_copy_source_exists(via, tree);
        let bundled = |path: &str| {
            std::fs::read_to_string(tree.join("unmanaged").join(&path[1..]))
                .unwrap_or_else(|e| panic!("{via}: {path} ships: {e}"))
        };
        let env_file = |path: &str| {
            std::fs::read_to_string(tree.join("env-files").join(&path[1..]))
                .unwrap_or_else(|e| panic!("{via}: {path} is in env-files: {e}"))
        };
        assert_eq!(bundled(URL_ENV), env_file(URL_ENV), "{via}");
        assert_eq!(bundled(URL_ENV), env_copy(URL_ENV), "{via}");
        assert_eq!(bundled(PEM_COMPOSE), compose_copy(PEM_COMPOSE), "{via}");
        for path in [PLAIN_ENV, PLAIN_COMPOSE] {
            assert_eq!(bundled(path), original(path), "{via}: {path} ships as read");
        }
        assert_eq!(env_file(PLAIN_ENV), original(PLAIN_ENV), "{via}");
    }
}

/// A compose file the snapshot holds no copy of: `/usr/local` is an
/// unmanaged walk root but not a compose search root.
const LONE_COMPOSE: &str = "/usr/local/deploy/docker-compose.yml";
const LONE_PLAIN_COMPOSE: &str = "/usr/local/web/compose.yaml";

/// A compose file only the bundle holds takes the URL credential maskers:
/// the password in a `command:` URL is in no export tree and not in the
/// snapshot, on either export path. A secret-free compose file ships byte
/// for byte.
#[test]
fn lone_compose_files_mask_url_credentials() {
    let lone = format!(
        "services:\n  app:\n    image: docker.io/library/nginx:1.27\n    \
         command: curl https://deploy:{URL_PASSWORD}@api.example.test/v1\n"
    );
    let plain = b"services:\n  web:\n    image: docker.io/library/nginx:1.27\n    environment:\n      TZ: UTC\n";
    let (exec, root) = host_of(&[
        (LONE_COMPOSE, lone.into_bytes()),
        (LONE_PLAIN_COMPOSE, plain.to_vec()),
    ]);
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);

    let items = &snap.unmanaged_files.as_ref().expect("a section").items;
    let state = |path: &str| {
        items
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is an item"))
            .payload_redaction
    };
    assert_eq!(state(LONE_COMPOSE), PayloadRedaction::Redacted);
    assert_eq!(state(LONE_PLAIN_COMPOSE), PayloadRedaction::Unchanged);

    let refine_tree = export_session(&session);
    let mut all = vec![(
        "snapshot".to_string(),
        serde_json::to_vec(&snap).expect("the snapshot serializes"),
    )];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for (where_, bytes) in &all {
        assert!(
            !contains(bytes, URL_PASSWORD),
            "{where_} holds the password"
        );
    }

    for (via, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
        let bundled = |path: &str| {
            std::fs::read(tree.join("unmanaged").join(&path[1..]))
                .unwrap_or_else(|e| panic!("{via}: {path} ships: {e}"))
        };
        assert!(
            contains(&bundled(LONE_COMPOSE), "api.example.test/v1"),
            "{via}"
        );
        assert_eq!(bundled(LONE_PLAIN_COMPOSE), plain, "{via}");
    }
}

/// The placeholder form an inline finding names, as `secrets-review.md`
/// gives it, without the per-run number.
fn placeholder_form(f: &inspectah_core::types::redaction::RedactionFinding) -> String {
    match f.source.as_str() {
        "pattern" => format!("REDACTED_{}_", f.pattern.to_uppercase()),
        "proxy_credential" | "url_user_name" => "[REDACTED]".into(),
        other => panic!("{}: no placeholder form for source {other}: {f:#?}", f.path),
    }
}

/// One URL credential is one `secrets-review.md` row, and the row names a
/// placeholder the shipped file holds. A URL password the patterns have
/// no rule for is the URL masker's row alone; one the patterns also match
/// (a `mongodb://` password) is the pattern's row alone, because the
/// merged edit writes the pattern token and the masker's `[REDACTED]` is
/// never in the file. The user name beside each is a row of its own.
#[test]
fn each_url_credential_is_one_row_naming_a_shipped_placeholder() {
    let url_env = format!("SERVICE_URL=https://deploy:{URL_PASSWORD}@api.example.test/v1\n");
    let (exec, root) = host_of(&[
        (URL_ENV, url_env.into_bytes()),
        (ENV_PATH, env_file().into_bytes()),
    ]);
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);
    let refine_tree = export_session(&session);

    let rows = |path: &str| -> Vec<_> {
        snap.redactions
            .iter()
            .filter(|f| f.path.trim_start_matches('/') == &path[1..])
            .collect()
    };
    let url_rows = rows(URL_ENV);
    assert_eq!(url_rows.len(), 2, "{url_rows:#?}");
    let mongo_line: Vec<_> = rows(ENV_PATH)
        .into_iter()
        .filter(|f| f.line == Some(2))
        .collect();
    assert_eq!(mongo_line.len(), 2, "{mongo_line:#?}");

    for (via, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
        for (path, findings) in [(URL_ENV, &url_rows), (ENV_PATH, &rows(ENV_PATH))] {
            let shipped = std::fs::read_to_string(tree.join("unmanaged").join(&path[1..]))
                .unwrap_or_else(|e| panic!("{via}: {path} ships: {e}"));
            let inline = findings
                .iter()
                .filter(|f| f.kind == inspectah_core::types::redaction::RedactionKind::Inline);
            for f in inline {
                let form = placeholder_form(f);
                assert!(
                    shipped.contains(&form),
                    "{via}: {path} row names {form}, which the file does not hold:\n{shipped}"
                );
            }
        }
    }
}

/// Two URL credentials on one line, each also matched by a pattern: a
/// `mongodb://` password and an AWS key standing as a user name. The
/// `.env` copy takes the snapshot pass, the `.conf` file the bundle's
/// payload pass.
const MIXED_ENV: &str = "/opt/mixed/.env";
const MIXED_CONF: &str = "/opt/mixed/app.conf";
const MIXED_PASSWORD: &str = "mixedpw4471";
const MIXED_AWS_KEY: &str = "AKIA0123456789ABCDEF";

/// Each credential on a line holding two is masked under its own
/// placeholder, and every inline row names a placeholder the shipped file
/// holds, on both export paths and through both redaction passes: the
/// URL maskers' rewrites are separate edits, so one never joins the two
/// pattern tokens into one span that writes only the first.
#[test]
fn mixed_url_credentials_on_one_line_each_name_a_shipped_placeholder() {
    let line = format!("mongodb://u:{MIXED_PASSWORD}@db https://{MIXED_AWS_KEY}@host/\n");
    let (exec, root) = host_of(&[
        (MIXED_ENV, line.clone().into_bytes()),
        (MIXED_CONF, line.into_bytes()),
    ]);
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);
    let refine_tree = export_session(&session);

    let mut all = vec![(
        "snapshot".to_string(),
        serde_json::to_vec(&snap).expect("the snapshot serializes"),
    )];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for secret in [MIXED_PASSWORD, MIXED_AWS_KEY] {
        for (where_, bytes) in &all {
            assert!(!contains(bytes, secret), "{where_} holds {secret}");
        }
    }

    for path in [MIXED_ENV, MIXED_CONF] {
        let inline: Vec<_> = snap
            .redactions
            .iter()
            .filter(|f| f.path.trim_start_matches('/') == &path[1..])
            .filter(|f| f.kind == inspectah_core::types::redaction::RedactionKind::Inline)
            .collect();
        // The password, the AWS key and the `mongodb://` user name.
        assert_eq!(
            inline.len(),
            3,
            "{path}: one row per credential: {inline:#?}"
        );
        for (via, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
            let shipped = std::fs::read_to_string(tree.join("unmanaged").join(&path[1..]))
                .unwrap_or_else(|e| panic!("{via}: {path} ships: {e}"));
            for f in &inline {
                let form = placeholder_form(f);
                assert!(
                    shipped.contains(&form),
                    "{via}: {path} row names {form}, which the file does not hold:\n{shipped}"
                );
            }
        }
    }
}

/// Several URL credentials on one line that no pattern has a rule for:
/// two `user:password@` URLs and a token standing as a user name. The
/// `.env` copy takes the snapshot pass, the `.conf` file the bundle's
/// payload pass.
const MULTI_ENV: &str = "/opt/multi/.env";
const MULTI_CONF: &str = "/opt/multi/mirrors.conf";
const MULTI_SECRETS: [&str; 3] = ["firstpw8812", "secondpw3307", "deploytoken0123456789xyz"];
/// A fourth credential on the same line: a password holding an `@`, as
/// its two halves. The masker once stopped at the first `@` and shipped
/// the tail.
const AT_PASSWORD: [&str; 2] = ["atpwhead4471", "atpwtail9940"];

/// Every URL credential on a line is masked, not only the first: no
/// secret survives in the snapshot, the scan export or the refine
/// export, and each is one inline row naming a placeholder the shipped
/// file holds.
#[test]
fn every_url_credential_on_one_line_ships_masked() {
    let [first, second, token] = MULTI_SECRETS;
    let [at_head, at_tail] = AT_PASSWORD;
    let line = format!(
        "MIRRORS=https://a:{first}@h1.example.test https://b:{second}@h2.example.test \
         https://{token}@git.example.test/repo https://c:{at_head}@{at_tail}@h3.example.test\n"
    );
    // And the user names `a`, `b` and `c`.
    let credentials = MULTI_SECRETS.len() + 1 + 3;
    let (exec, root) = host_of(&[
        (MULTI_ENV, line.clone().into_bytes()),
        (MULTI_CONF, line.into_bytes()),
    ]);
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);
    let refine_tree = export_session(&session);

    let mut all = vec![(
        "snapshot".to_string(),
        serde_json::to_vec(&snap).expect("the snapshot serializes"),
    )];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for secret in MULTI_SECRETS.into_iter().chain(AT_PASSWORD) {
        for (where_, bytes) in &all {
            assert!(!contains(bytes, secret), "{where_} holds {secret}");
        }
    }

    for path in [MULTI_ENV, MULTI_CONF] {
        let inline: Vec<_> = snap
            .redactions
            .iter()
            .filter(|f| f.path.trim_start_matches('/') == &path[1..])
            .filter(|f| f.kind == inspectah_core::types::redaction::RedactionKind::Inline)
            .collect();
        assert_eq!(
            inline.len(),
            credentials,
            "{path}: one row per credential: {inline:#?}"
        );
        for (via, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
            let shipped = std::fs::read_to_string(tree.join("unmanaged").join(&path[1..]))
                .unwrap_or_else(|e| panic!("{via}: {path} ships: {e}"));
            assert_eq!(
                shipped.matches("[REDACTED]").count(),
                credentials,
                "{via}: {path}:\n{shipped}"
            );
        }
    }
}

const USER_NAME_CONF: &str = "/opt/remote/remote.conf";
const PLAIN_USER_NAME: &str = "plainuser7731";

/// A URL user name is masked whatever it looks like, a plain name too, so
/// no export holds it; `--no-redaction` ships it as the host had it.
#[test]
fn url_user_names_ship_masked_unless_redaction_is_off() {
    let line = format!("url=https://{PLAIN_USER_NAME}@git.example.test/r\n");
    let (exec, root) = host_of(&[(USER_NAME_CONF, line.clone().into_bytes())]);

    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);
    let refine_tree = export_session(&session);
    let mut all = vec![(
        "snapshot".to_string(),
        serde_json::to_vec(&snap).expect("the snapshot serializes"),
    )];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for (where_, bytes) in &all {
        assert!(!contains(bytes, PLAIN_USER_NAME), "{where_} holds it");
    }
    let shipped = std::fs::read_to_string(
        scan_tree
            .path()
            .join("unmanaged")
            .join(&USER_NAME_CONF[1..]),
    )
    .expect("it ships");
    assert_eq!(shipped, "url=https://[REDACTED]@git.example.test/r\n");

    let Exported { scan_tree, .. } = export(&exec, root.path(), true);
    let shipped = std::fs::read(
        scan_tree
            .path()
            .join("unmanaged")
            .join(&USER_NAME_CONF[1..]),
    )
    .expect("it ships");
    assert_eq!(shipped, line.into_bytes());
}

/// One host file per credential class the redaction rework closed, each
/// holding fake secrets no other test plants: a URL password in an
/// ordinary config file, which only the URL pass reads; database URL
/// passwords holding an `@`, in a config file and a compose file; a
/// compact lockfile with two credentialed members; and values that run
/// past a space, an INI password and a quoted Wi-Fi PSK.
fn credential_class_files() -> Vec<(&'static str, String)> {
    vec![
        (
            "/etc/e2e/proxy.conf",
            "HTTPS_PROXY=https://u:cfgurlpw5521@proxy.example.test:3128\n".into(),
        ),
        (
            "/etc/e2e/cache.conf",
            "CACHE_URL=redis://:p@redistail5521@cache.example.test/0\n".into(),
        ),
        (
            "/opt/e2e/docker-compose.yml",
            "services:\n  web:\n    environment:\n      \
             DATABASE_URL: postgres://u:p@pgtail5521@db.example.test/app\n"
                .into(),
        ),
        (
            "/opt/e2enpm/package-lock.json",
            r#"{"name":"e2enpm","lockfileVersion":3,"packages":{"node_modules/a":{"resolved":"https://u:lockfirst5521@npm.example.test/a.tgz"},"node_modules/b":{"resolved":"https://v:locksecond5521@npm.example.test/b.tgz"}}}"#
                .to_string()
                + "\n",
        ),
        (
            "/etc/e2e/app.ini",
            "[db]\npassword=inialpha5521 inibravo5521\n".into(),
        ),
        (
            "/opt/e2e/app.ini",
            "[db]\npassword=optalpha5521 optbravo5521\n".into(),
        ),
        (
            "/etc/wpa_supplicant/wpa_supplicant.conf",
            "network={\n  ssid=\"home\"\n  psk=\"pskcorrect5521 pskhorse5521\"\n}\n".into(),
        ),
        (
            "/opt/e2epip/requirements.txt",
            "widget @ https://u:pipdirect5521@pypi.example.test/widget.whl\n".into(),
        ),
    ]
}

/// URL credentials the kernel and storage inspectors read, which no file
/// the config pass scrubs holds: a kernel argument, an fstab source and
/// the runtime mount table's copy of it.
const KERNEL_CMDLINE: &str =
    "root=/dev/vda1 ro inst.repo=https://u:cmdlinepw5521@repo.example.test/os/\n";
const FSTAB: &str = "https://u:fstabpw5521@files.example.test/share /srv/webdav davfs \
                     _netdev 0 0\n";
const FINDMNT_JSON: &str = r#"{"filesystems":[{"target":"/srv/webdav","source":"https://u:mountpw5521@files.example.test/share","fstype":"fuse","options":"rw,nosuid"}]}"#;
/// A line the SELinux inspector cannot place as a rule, which it keeps
/// raw for the Containerfile's FIXME.
const FCONTEXT_LOCAL_PATH: &str = "/etc/selinux/targeted/contexts/files/file_contexts.local";
const FCONTEXT_LOCAL: &str = "https://u:selinuxpw8812@repo.example/\n";

/// Every fake secret [`credential_class_files`] plants.
const CREDENTIAL_CLASS_SECRETS: &[&str] = &[
    "cfgurlpw5521",
    "redistail5521",
    "pgtail5521",
    "lockfirst5521",
    "locksecond5521",
    "inialpha5521",
    "inibravo5521",
    "optalpha5521",
    "optbravo5521",
    "pskcorrect5521",
    "pskhorse5521",
    "pipdirect5521",
    "cmdlinepw5521",
    "fstabpw5521",
    "mountpw5521",
    "selinuxpw8812",
];

/// No credential of any class the redaction rework closed survives in the
/// snapshot, the scan export or the refine export: each file goes through
/// the collectors that read it, redaction and both export paths.
#[test]
fn every_credential_class_ships_masked_on_both_export_paths() {
    let files = credential_class_files();
    let mut planted: Vec<(&str, Vec<u8>)> = files
        .iter()
        .map(|(path, text)| (*path, text.clone().into_bytes()))
        .collect();
    planted.push(("/proc/cmdline", KERNEL_CMDLINE.as_bytes().to_vec()));
    planted.push(("/etc/fstab", FSTAB.as_bytes().to_vec()));
    planted.push((FCONTEXT_LOCAL_PATH, FCONTEXT_LOCAL.as_bytes().to_vec()));
    let host = SysctlHost::new().command("findmnt --json", 0, FINDMNT_JSON, "");
    let (exec, root) = host_with(host, &planted);
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export_with(
        &exec,
        root.path(),
        false,
        vec![
            Box::new(KernelbootInspector::new()),
            Box::new(StorageInspector::new()),
            Box::new(SelinuxInspector::new()),
        ],
    );
    let refine_tree = export_session(&session);

    let snapshot = serde_json::to_vec(&snap).expect("the snapshot serializes");
    // Each file reached the snapshot, so the sweep below reads them all.
    for (path, _) in &files {
        assert!(
            contains(&snapshot, &path[1..]),
            "{path} is not in the snapshot"
        );
    }
    // So did each copy the kernel and storage inspectors read.
    let kernel = snap.kernel_boot.as_ref().expect("a kernel section");
    assert!(kernel.cmdline.contains("inst.repo="), "{}", kernel.cmdline);
    let storage = snap.storage.as_ref().expect("a storage section");
    assert_eq!(storage.fstab_entries.len(), 1, "{storage:#?}");
    assert_eq!(storage.mount_points.len(), 1, "{storage:#?}");
    let selinux = snap.selinux.as_ref().expect("an SELinux section");
    assert!(
        selinux.fcontext_rules.iter().any(|rule| matches!(
            rule,
            inspectah_core::types::selinux::FcontextRule::Unparsed { raw, .. }
                if raw.contains("repo.example")
        )),
        "{selinux:#?}"
    );
    let mut all = vec![("snapshot".to_string(), snapshot)];
    all.extend(self::files(scan_tree.path()));
    all.extend(self::files(refine_tree.path()));
    for secret in CREDENTIAL_CLASS_SECRETS {
        for (where_, bytes) in &all {
            assert!(!contains(bytes, secret), "{where_} holds {secret}");
        }
    }
}

/// A mount option and an `.env` line that hold a credential where a path
/// or a variable name is expected.
const HINT_FSTAB: &str = "//srv/a /mnt/a cifs credentials=user:FakeFstabCred1,uid=0 0 0\n\
     //srv/b /mnt/b cifs credentials=/etc/cifs-b,uid=0 0 0\n";
const HINT_FINDMNT: &str = r#"{"filesystems":[{"target":"/mnt/a","source":"//srv/a","fstype":"cifs","options":"rw,credentials=user:FakeRuntimeCred2"}]}"#;
const HINT_ENV: &str = "password: FakeColonPw3\n\
     export DB_PASSWORD=FakeExportPw4\n";
const HINT_SECRETS: &[&str] = &[
    "FakeFstabCred1",
    "FakeRuntimeCred2",
    "FakeColonPw3",
    "FakeExportPw4",
];

/// What a scan records about a possible secret never repeats it: not the
/// snapshot's hints and findings, nor any report made from them.
#[test]
fn a_hint_never_repeats_the_credential_it_is_about() {
    let host = SysctlHost::new().command("findmnt --json", 0, HINT_FINDMNT, "");
    let (exec, root) = host_with(
        host,
        &[
            (ENV_PATH, HINT_ENV.as_bytes().to_vec()),
            ("/etc/fstab", HINT_FSTAB.as_bytes().to_vec()),
        ],
    );
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export_with(
        &exec,
        root.path(),
        false,
        vec![Box::new(StorageInspector::new())],
    );
    let refine_tree = export_session(&session);

    let storage = snap.storage.as_ref().expect("a storage section");
    assert_eq!(storage.fstab_entries.len(), 2, "{storage:#?}");
    assert_eq!(storage.mount_points.len(), 1, "{storage:#?}");
    let paths: Vec<&str> = storage
        .credential_refs
        .iter()
        .map(|c| c.credential_path.as_str())
        .collect();
    assert_eq!(paths, ["/etc/cifs-b"]);
    let env = &snap.non_rpm_software.as_ref().unwrap().env_files;
    assert_eq!(env.len(), 1, "{env:#?}");
    assert!(env[0].content.contains("REDACTED_"), "{env:#?}");
    assert!(
        snap.redaction_hints.iter().any(|h| h.path == ENV_PATH[1..]),
        "no hint for {ENV_PATH}"
    );
    let fstab: Vec<&str> = snap
        .redactions
        .iter()
        .filter(|f| f.path == "/etc/fstab")
        .map(|f| f.pattern.as_str())
        .collect();
    assert_eq!(fstab, ["credential_mount_option", "credential_file_ref"]);

    let mut all = vec![("snapshot".to_string(), serde_json::to_vec(&snap).unwrap())];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for secret in HINT_SECRETS {
        for (where_, bytes) in &all {
            assert!(!contains(bytes, secret), "{where_} holds {secret}");
        }
    }
}

/// A link alone in its directory, as driftify plants it: no regular file
/// beside it, so no `COPY` creates the directory.
const LONE_LINK: &str = "/opt/tool/bin/run";
/// The link's own target. On the release check host it is itself a link
/// to `/usr/bin/actual-tool`, which `readlink -f` recorded instead.
const LONE_LINK_TARGET: &str = "/usr/local/bin/run-tool";
/// A second link beside it whose literal target opens with `-`, which
/// `ln` would read as an option without `--`.
const DASH_LINK: &str = "/opt/tool/bin/odd";
const DASH_LINK_TARGET: &str = "--bad-target";

/// A lone unmanaged symlink builds: the Containerfile creates its
/// directory before `ln` runs, on both export paths, and recreates the
/// link with the host's own target rather than the end of its chain,
/// even a target that opens with `-`.
#[test]
fn lone_unmanaged_symlink_gets_its_directory_and_own_target() {
    let root = tempfile::tempdir().expect("a host root");
    let host = SysctlHost::new()
        .file(PLAIN_PATH, PLAIN)
        .link(LONE_LINK, LONE_LINK_TARGET)
        .command(&format!("test -L {LONE_LINK}"), 0, "", "")
        .link(DASH_LINK, DASH_LINK_TARGET)
        .command(&format!("test -L {DASH_LINK}"), 0, "", "");
    let on_disk = root.path().join(&PLAIN_PATH[1..]);
    std::fs::create_dir_all(on_disk.parent().unwrap()).unwrap();
    std::fs::write(on_disk, PLAIN).unwrap();
    let links = [(LONE_LINK, LONE_LINK_TARGET), (DASH_LINK, DASH_LINK_TARGET)];
    for (link, target) in links {
        let link_on_disk = root.path().join(&link[1..]);
        std::fs::create_dir_all(link_on_disk.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, &link_on_disk).unwrap();
    }
    let exec = host.build();

    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);
    for (link, target) in links {
        let item = snap
            .unmanaged_files
            .as_ref()
            .expect("a section")
            .items
            .iter()
            .find(|f| f.path == link)
            .expect("the link is an item");
        assert_eq!(item.link_target, target);
    }

    // Unpacked with plain `tar` rather than `export_session`: that helper
    // uses `inspectah build`'s extractor, which refuses an absolute link
    // target (the open item "inspectah build likely rejects real scan
    // tarballs that hold an unmanaged symlink").
    let refine_tree = tempfile::tempdir().unwrap();
    let packed = refine_tree.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&packed)
        .expect("the export writes");
    let unpacked = refine_tree.path().join("unpacked");
    tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(&packed).unwrap(),
    ))
    .unpack(&unpacked)
    .expect("the export unpacks");
    let refine_root = std::fs::read_dir(&unpacked)
        .unwrap()
        .next()
        .expect("one top-level directory")
        .unwrap()
        .path();
    for (via, tree) in [
        ("scan", scan_tree.path()),
        ("refine", refine_root.as_path()),
    ] {
        crate::copy_source_exists_test::assert_every_copy_source_exists(via, tree);
        let containerfile = std::fs::read_to_string(tree.join("Containerfile")).unwrap();
        for (link, target) in links {
            let expected =
                format!("RUN mkdir -p -- '/opt/tool/bin' && ln -sfn -- '{target}' '{link}'");
            assert!(
                containerfile.lines().any(|l| l == expected),
                "{via}: no `{expected}` in:\n{containerfile}"
            );
            // Its directory is staged; the `ln -sfn` line makes the link,
            // and no link is staged under `unmanaged/`.
            let shipped = tree.join("unmanaged").join(&link[1..]);
            assert!(shipped.parent().unwrap().is_dir(), "{via}: {link}");
            assert!(
                std::fs::symlink_metadata(&shipped).is_err(),
                "{via}: {link} is staged as a link"
            );
        }
    }
}

/// Every link name in the gzipped tarball at `path`, with its target.
fn tarball_links(path: &std::path::Path) -> Vec<(String, String)> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(path).unwrap(),
    ));
    archive
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter_map(|entry| {
            let target = entry.link_name().unwrap()?.display().to_string();
            Some((entry.path().unwrap().display().to_string(), target))
        })
        .collect()
}

/// A credentialed unmanaged link the walk reads after redaction ran.
const CRED_LINK: &str = "/opt/tool/bin/source";
const CRED_LINK_TARGET: &str = "https://u:linkpw8812@host.example/repo";
const CRED_LINK_SECRET: &str = "linkpw8812";

/// An `--include-unmanaged` symlink whose target holds a URL credential
/// is withheld: the snapshot keeps the target masked, neither export's
/// Containerfile recreates it (a FIXME names it), and neither archive
/// holds the link or the credential. An ordinary link beside it is still
/// recreated with its own target.
#[test]
fn credentialed_unmanaged_link_does_not_ship() {
    let host = SysctlHost::new()
        .link(CRED_LINK, CRED_LINK_TARGET)
        .command(&format!("test -L {CRED_LINK}"), 0, "", "")
        .link(LONE_LINK, LONE_LINK_TARGET)
        .command(&format!("test -L {LONE_LINK}"), 0, "", "");
    let (exec, root) = host_with(host, &[(PLAIN_PATH, PLAIN.as_bytes().to_vec())]);
    for (link, target) in [(CRED_LINK, CRED_LINK_TARGET), (LONE_LINK, LONE_LINK_TARGET)] {
        let on_disk = root.path().join(&link[1..]);
        std::fs::create_dir_all(on_disk.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, on_disk).unwrap();
    }
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export(&exec, root.path(), false);

    let item = |path: &str| {
        snap.unmanaged_files
            .as_ref()
            .expect("a section")
            .items
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is an item"))
            .clone()
    };
    let cred = item(CRED_LINK);
    assert_eq!(
        cred.payload_redaction,
        PayloadRedaction::LinkTargetCredential
    );
    assert!(
        cred.link_target.contains("host.example/repo"),
        "{}",
        cred.link_target
    );
    assert_eq!(item(LONE_LINK).link_target, LONE_LINK_TARGET);
    let json = serde_json::to_string(&snap).expect("the snapshot serializes");
    assert!(!json.contains(CRED_LINK_SECRET), "the snapshot holds it");

    // The refine export, packed as `refine` writes it.
    let refine_dir = tempfile::tempdir().unwrap();
    let refine_tarball = refine_dir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&refine_tarball)
        .expect("the export writes");
    let unpacked = refine_dir.path().join("unpacked");
    tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(&refine_tarball).unwrap(),
    ))
    .unpack(&unpacked)
    .expect("the export unpacks");
    let refine_root = std::fs::read_dir(&unpacked)
        .unwrap()
        .next()
        .expect("one top-level directory")
        .unwrap()
        .path();

    for (via, tree) in [
        ("scan", scan_tree.path()),
        ("refine", refine_root.as_path()),
    ] {
        let containerfile = std::fs::read_to_string(tree.join("Containerfile")).unwrap();
        assert!(
            !containerfile.contains(CRED_LINK_SECRET),
            "{via}:\n{containerfile}"
        );
        assert!(
            containerfile
                .lines()
                .any(|l| l.starts_with("# FIXME:") && l.contains(CRED_LINK)),
            "{via}: no FIXME for {CRED_LINK} in:\n{containerfile}"
        );
        assert!(
            !containerfile
                .lines()
                .any(|l| l.contains("ln -sf") && l.contains(CRED_LINK)),
            "{via}: {CRED_LINK} recreated in:\n{containerfile}"
        );
        let control = format!("ln -sfn -- '{LONE_LINK_TARGET}' '{LONE_LINK}'");
        assert!(containerfile.contains(&control), "{via}:\n{containerfile}");
        assert!(
            std::fs::symlink_metadata(tree.join("unmanaged").join(&CRED_LINK[1..])).is_err(),
            "{via}: the link ships"
        );
        for (where_, bytes) in files(tree) {
            assert!(
                !contains(&bytes, CRED_LINK_SECRET),
                "{via}: {where_} holds it"
            );
        }
    }

    let scan_tarball = _packed.path().join("scan.tar.gz");
    for archive in [scan_tarball.as_path(), refine_tarball.as_path()] {
        // No link is archived under `unmanaged/`, the credentialed one
        // included; the control is carried by its `ln -sfn` line, above.
        let links = tarball_links(archive);
        assert!(
            links.is_empty(),
            "{}: a link is archived: {links:?}",
            archive.display()
        );
    }
}

/// A script the mode test plants beside the `.env` file.
const SCRIPT_PATH: &str = "/opt/myapp/bin/start.sh";
const SCRIPT: &str = "#!/bin/sh\nexec /opt/myapp/bin/server\n";

/// The permission bits of each regular `unmanaged/` member of the gzipped
/// tarball at `path`, keyed by host path.
fn unmanaged_member_modes(path: &std::path::Path) -> std::collections::BTreeMap<String, u32> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(path).unwrap(),
    ));
    archive
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.header().entry_type() == tar::EntryType::Regular)
        .filter_map(|entry| {
            let name = entry.path().unwrap().display().to_string();
            let (_, rel) = name.split_once("/unmanaged/")?;
            Some((format!("/{rel}"), entry.header().mode().unwrap()))
        })
        .collect()
}

/// The mode bits of the file at `path`, special bits included.
fn disk_mode(path: &std::path::Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o7777)
}

/// A file whose group is an id the host has no name for: the group falls
/// back to `root`, so the plan clears its group bits.
const ORPHAN_GROUP_PATH: &str = "/opt/myapp/shared.conf";
const ORPHAN_GID: u32 = 4242;
/// A file the snapshot has no ownership record for: the plan fails it
/// closed.
const UNRECORDED_PATH: &str = "/opt/myapp/unrecorded.conf";

/// Unmanaged files reach the build context at the ownership plan's mode
/// through the bundle, the scan tarball, refine's export and `inspectah
/// build`'s extraction, which is the build context `COPY` reads its mode
/// from: the redacted 0600 `.env` file stays 0600, the 0755 script keeps
/// its exec bits, a 0644 file stays 0644, a 0660 file whose group falls
/// back stages 0600, a file with no ownership record stages 0600 whatever
/// its host mode, and a withheld 0600 file ships nowhere.
#[test]
fn unmanaged_files_stage_the_planned_mode_on_both_export_paths() {
    use std::os::unix::fs::PermissionsExt;
    let mut latin1 = b"# caf\xe9\nAPI_TOKEN=".to_vec();
    latin1.extend_from_slice(TOKEN.as_bytes());
    // Path, content, host mode, staged mode (`None`: withheld).
    let planted: [(&str, Vec<u8>, u32, Option<u32>); 6] = [
        (ENV_PATH, env_file().into_bytes(), 0o600, Some(0o600)),
        (SCRIPT_PATH, SCRIPT.as_bytes().to_vec(), 0o755, Some(0o755)),
        (PLAIN_PATH, PLAIN.as_bytes().to_vec(), 0o644, Some(0o644)),
        (LATIN1_ENV, latin1, 0o600, None),
        (
            ORPHAN_GROUP_PATH,
            PLAIN.as_bytes().to_vec(),
            0o660,
            Some(0o600),
        ),
        (
            UNRECORDED_PATH,
            PLAIN.as_bytes().to_vec(),
            0o755,
            Some(0o600),
        ),
    ];
    let files: Vec<(&str, Vec<u8>)> = planted
        .iter()
        .map(|(p, bytes, ..)| (*p, bytes.clone()))
        .collect();
    let (exec, root) = host_of(&files);
    let exec = planted
        .iter()
        .fold(exec, |exec, (path, _, mode, _)| {
            exec.with_file_mode(path, *mode)
        })
        .with_owner(ORPHAN_GROUP_PATH, 0, ORPHAN_GID);
    for (path, _, mode, _) in &planted {
        std::fs::set_permissions(
            root.path().join(&path[1..]),
            std::fs::Permissions::from_mode(*mode),
        )
        .unwrap();
    }
    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = {
        let mut snap = scan(&exec, false, Vec::new());
        let unrecorded = inspectah_core::types::destination::Destination::new(UNRECORDED_PATH)
            .expect("a destination");
        snap.ownership
            .as_mut()
            .expect("an ownership section")
            .paths
            .remove(&unrecorded)
            .expect("the scan recorded it");
        export_snapshot(snap, &exec, root.path())
    };
    let state = |path: &str| {
        snap.unmanaged_files
            .as_ref()
            .expect("a section")
            .items
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is an item"))
            .payload_redaction
    };
    assert_eq!(state(ENV_PATH), PayloadRedaction::Redacted);
    assert_eq!(
        state(LATIN1_ENV),
        PayloadRedaction::Withheld(UncheckedPayload::NotUtf8)
    );
    let recorded = |path: &str| {
        snap.ownership
            .as_ref()
            .and_then(|o| o.host_ownership(path))
            .cloned()
    };
    assert!(
        matches!(
            recorded(ORPHAN_GROUP_PATH),
            Some(inspectah_core::types::ownership::Ownership::Recorded {
                group: inspectah_core::types::ownership::AccountRef::Unnamed { id: ORPHAN_GID, .. },
                ..
            })
        ),
        "{:?}",
        recorded(ORPHAN_GROUP_PATH)
    );
    assert_eq!(recorded(UNRECORDED_PATH), None);

    let scan_tarball = _packed.path().join("scan.tar.gz");
    let work = tempfile::tempdir().unwrap();
    let refine_tarball = work.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&refine_tarball)
        .expect("the export writes");

    let mut table = Vec::new();
    for (via, tarball) in [("scan", &scan_tarball), ("refine", &refine_tarball)] {
        let members = unmanaged_member_modes(tarball);
        let staging = inspectah_pipeline::staging::StagingDir::new().expect("staging");
        inspectah_pipeline::build::extract_context(
            tarball,
            &inspectah_pipeline::archive::ArchiveLimits::SCAN,
            &staging,
        )
        .unwrap_or_else(|e| panic!("{via}: the build extracts it: {e}"));
        let context = staging.path().to_path_buf();
        let containerfile = std::fs::read_to_string(context.join("Containerfile")).unwrap();
        for copy in [
            "COPY unmanaged/opt/myapp/ /opt/myapp/",
            "COPY unmanaged/opt/myapp/bin/start.sh /opt/myapp/bin/start.sh",
        ] {
            assert!(
                containerfile.lines().any(|l| l == copy),
                "{via}: no `{copy}` in:\n{containerfile}"
            );
        }
        for (path, ..) in &planted {
            let rel = format!("unmanaged/{}", &path[1..]);
            table.push((
                *path,
                via,
                disk_mode(&scan_tree.path().join(&rel)),
                members.get(*path).copied(),
                disk_mode(&context.join(&rel)),
            ));
        }
    }
    let shown: Vec<String> = table
        .iter()
        .map(|(path, via, bundle, member, context)| {
            let o = |m: &Option<u32>| m.map_or("absent".to_string(), |m| format!("{m:04o}"));
            format!(
                "{path} {via}: bundle {} member {} build context {}",
                o(bundle),
                o(member),
                o(context)
            )
        })
        .collect();
    for (path, via, bundle, member, context) in &table {
        let expected = planted.iter().find(|(p, ..)| p == path).unwrap().3;
        assert_eq!(
            (*bundle, *member, *context),
            (expected, expected, expected),
            "{path} via {via}:\n{}",
            shown.join("\n")
        );
    }
}

/// Refine stages a re-extracted payload at its own plan's mode, not the
/// scan tarball member's: a tarball whose member is wider than the plan
/// (one packed before payloads took the plan's mode) still exports the
/// narrowed mode, and a recorded mode the plan keeps is kept.
#[test]
fn refine_narrows_a_payload_the_scan_tarball_carries_wider() {
    use std::os::unix::fs::PermissionsExt;
    let planted: [(&str, u32, u32); 2] = [
        (ORPHAN_GROUP_PATH, 0o660, 0o600),
        (PLAIN_PATH, 0o644, 0o644),
    ];
    let files: Vec<(&str, Vec<u8>)> = planted
        .iter()
        .map(|(p, ..)| (*p, PLAIN.as_bytes().to_vec()))
        .collect();
    let (exec, root) = host_of(&files);
    let exec = planted
        .iter()
        .fold(exec, |exec, (path, mode, _)| {
            exec.with_file_mode(path, *mode)
        })
        .with_owner(ORPHAN_GROUP_PATH, 0, ORPHAN_GID);
    let mut snap = scan(&exec, false, Vec::new());
    let scan_tree = bundled_export(&mut snap, &exec, root.path());
    for (path, host, _) in &planted {
        std::fs::set_permissions(
            scan_tree.path().join("unmanaged").join(&path[1..]),
            std::fs::Permissions::from_mode(*host),
        )
        .unwrap();
    }
    let work = tempfile::tempdir().unwrap();
    let scan_tarball = work.path().join("scan.tar.gz");
    inspectah_pipeline::render::tarball::create_tarball(
        scan_tree.path(),
        &scan_tarball,
        "host",
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the scan tarball packs");
    let scan_members = unmanaged_member_modes(&scan_tarball);
    assert_eq!(scan_members.get(ORPHAN_GROUP_PATH), Some(&0o660));

    let mut session =
        inspectah_refine::tarball::from_tarball(&scan_tarball).expect("refine opens it");
    session.set_tarball_path(scan_tarball);
    let refine_tarball = work.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&refine_tarball)
        .expect("the export writes");
    let members = unmanaged_member_modes(&refine_tarball);
    for (path, _, expected) in &planted {
        assert_eq!(members.get(*path), Some(expected), "{path}: {members:?}");
    }
}

/// Where the DER and PKCS#12 cases plant their files; the fixtures were
/// generated with OpenSSL, as `crates/core/testdata/der-credentials`
/// records.
const PEM_KEY_PATH: &str = "/opt/certs/server.pem";
const P12_PATH: &str = "/opt/certs/keystore.p12";
const TRUSTSTORE_PATH: &str = "/opt/certs/truststore.p12";
const DER_KEY_PATH: &str = "/opt/certs/client.der";
const PEM_LINK: &str = "/opt/certs/current.pem";
const P12_LINK: &str = "/opt/certs/current.p12";
const P12_HARD_LINK: &str = "/opt/certs/keystore-copy.bin";

/// A PEM private key of synthetic base64, for the DER cases to match.
fn pem_key() -> String {
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}-----END PRIVATE KEY-----\n",
        "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7\n".repeat(4)
    )
}

/// DER private keys and PKCS#12 archives (key-bearing and truststore
/// only), Java keystores, PuTTY keys and NSS key databases are withheld
/// on a normal scan and under `--no-redaction`, take
/// the same surfaces a PEM key does, and a symlink or hard link to one
/// gets the same answer as one to a PEM key. Certificates, CRLs, public
/// keys, NSS certificate and module databases, ordinary SQLite and
/// binaries ship byte for byte.
///
/// The keystores are the real tools' files (`testdata/keystores/README`).
/// Among them is the 40-key `key3.db` that shipped from a real scan, its
/// password records past the first 16 KiB, and a copy of it with its
/// PKCS#12 OIDs blanked, so only those late records name it, and two
/// UTF-16 `key4.db` rebuilds whose schema record splits across pages,
/// so only their layout names them.
#[test]
fn der_keys_and_pkcs12_archives_are_withheld_like_pem_keys() {
    use inspectah_core::types::machine_state::MachineStateMember as M;
    use inspectah_refine::types::{ItemId, RefineError, RefinementOp};
    let key3_40 = include_bytes!("../../core/testdata/keystores/key3-40-keys.db");
    let pkcs12_oid_arc = b"\x2a\x86\x48\x86\xf7\x0d\x01\x0c";
    let mut key3_late = key3_40.to_vec();
    let oid_offsets: Vec<usize> = key3_40
        .windows(pkcs12_oid_arc.len())
        .enumerate()
        .filter_map(|(i, w)| (w == pkcs12_oid_arc).then_some(i))
        .collect();
    assert!(
        !oid_offsets.is_empty(),
        "the 40-key database holds key entries"
    );
    for at in oid_offsets {
        key3_late[at..at + pkcs12_oid_arc.len()].fill(0);
    }
    let positives: Vec<(&str, Vec<u8>, M)> = vec![
        (PEM_KEY_PATH, pem_key().into_bytes(), M::PrivateKeyFile),
        (
            DER_KEY_PATH,
            include_bytes!("../../core/testdata/der-credentials/pkcs8-ec.der").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/client-enc.der",
            include_bytes!("../../core/testdata/der-credentials/pkcs8-encrypted.der").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/rsa.key",
            include_bytes!("../../core/testdata/der-credentials/pkcs1-rsa.der").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/ec.key",
            include_bytes!("../../core/testdata/der-credentials/sec1-ec.der").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            P12_PATH,
            include_bytes!("../../core/testdata/der-credentials/keystore.p12").to_vec(),
            M::Pkcs12Archive,
        ),
        (
            TRUSTSTORE_PATH,
            include_bytes!("../../core/testdata/der-credentials/truststore.p12").to_vec(),
            M::Pkcs12Archive,
        ),
        (
            "/opt/certs/dsa.key",
            include_bytes!("../../core/testdata/der-credentials/dsa-traditional.der").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/rsa3.key",
            include_bytes!("../../core/testdata/der-credentials/pkcs1-rsa-multiprime.der").to_vec(),
            M::PrivateKeyFile,
        ),
        // BER spellings OpenSSL imports: an indefinite outer length, a
        // high-tag SEQUENCE and a length padded with zero octets.
        (
            "/opt/certs/client.bin",
            [
                &[0x30, 0x80][..],
                &include_bytes!("../../core/testdata/der-credentials/pkcs8-ec.der")[3..],
                &[0, 0],
            ]
            .concat(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/alias.p12",
            [
                &[0x3f, 0x10][..],
                &include_bytes!("../../core/testdata/der-credentials/truststore.p12")[1..],
            ]
            .concat(),
            M::Pkcs12Archive,
        ),
        (
            "/opt/certs/padded.p12",
            [
                &[0x30, 0x85, 0x00, 0x00, 0x00, 0x04, 0x14][..],
                &include_bytes!("../../core/testdata/der-credentials/keystore.p12")[4..],
            ]
            .concat(),
            M::Pkcs12Archive,
        ),
        // Keystores, by their first bytes, and NSS key databases by their
        // records anywhere.
        (
            "/opt/certs/server.jks",
            include_bytes!("../../core/testdata/keystores/keystore.jks").to_vec(),
            M::JavaKeystore,
        ),
        (
            "/opt/certs/trust.jks",
            include_bytes!("../../core/testdata/keystores/truststore.jks").to_vec(),
            M::JavaKeystore,
        ),
        (
            "/opt/certs/secrets.jceks",
            include_bytes!("../../core/testdata/keystores/keystore.jceks").to_vec(),
            M::JavaKeystore,
        ),
        (
            "/opt/certs/secret.jceks",
            include_bytes!("../../core/testdata/keystores/secret.jceks").to_vec(),
            M::JavaKeystore,
        ),
        (
            "/opt/certs/id_ed25519.ppk",
            include_bytes!("../../core/testdata/keystores/id_ed25519_v3.ppk").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/id_rsa.ppk",
            include_bytes!("../../core/testdata/keystores/id_rsa_v2.ppk").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/id_ecdsa.ppk",
            include_bytes!("../../core/testdata/keystores/id_ecdsa_v3_enc.ppk").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/nssdb/key4.db",
            include_bytes!("../../core/testdata/keystores/key4.db").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/nssdb-password/key4.db",
            include_bytes!("../../core/testdata/keystores/key4-password.db").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/nssdb-32k/key4.db",
            include_bytes!("../../core/testdata/keystores/key4-32k-pages.db").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/nssdb-utf16le/key4.db",
            include_bytes!("../../core/testdata/keystores/key4-utf16le.db").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/nssdb-utf16be/key4.db",
            include_bytes!("../../core/testdata/keystores/key4-utf16be-512.db").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/nssdb-split-le/key4.db",
            include_bytes!("../../core/testdata/keystores/key4-utf16le-512-reserved.db").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/nssdb-split-be/key4.db",
            include_bytes!("../../core/testdata/keystores/key4-utf16be-512-reserved.db").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/legacy/key3.db",
            include_bytes!("../../core/testdata/keystores/key3.db").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/legacy-40/key3.db",
            key3_40.to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/legacy-late/key3.db",
            key3_late,
            M::PrivateKeyFile,
        ),
        // A WAL-mode key database: the log holds the key row the
        // database does not, and goes with the database.
        (
            "/opt/certs/nssdb-wal/key4.db",
            include_bytes!("../../core/testdata/keystores/wal/key4.db").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/nssdb-wal/key4.db-wal",
            include_bytes!("../../core/testdata/keystores/wal/key4.db-wal").to_vec(),
            M::PrivateKeyFile,
        ),
        (
            "/opt/certs/nssdb-wal/key4.db-shm",
            include_bytes!("../../core/testdata/keystores/wal/key4.db-shm").to_vec(),
            M::PrivateKeyFile,
        ),
    ];
    let mut elf = b"\x7fELF\x02\x01\x01\x00".to_vec();
    elf.extend_from_slice(include_bytes!(
        "../../core/testdata/der-credentials/pkcs8-ec.der"
    ));
    let mut gzip = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03".to_vec();
    gzip.extend_from_slice(include_bytes!(
        "../../core/testdata/der-credentials/keystore.p12"
    ));
    let mut jar = b"PK\x03\x04\x14\x00\x00\x00\x08\x00".to_vec();
    jar.extend_from_slice(include_bytes!(
        "../../core/testdata/der-credentials/pkcs1-rsa.der"
    ));
    let negatives: Vec<(&str, Vec<u8>)> = vec![
        (
            "/opt/certs/ca.der",
            include_bytes!("../../core/testdata/der-credentials/cert.der").to_vec(),
        ),
        (
            "/opt/certs/revoked.crl",
            include_bytes!("../../core/testdata/der-credentials/crl.der").to_vec(),
        ),
        (
            "/opt/certs/pub.der",
            include_bytes!("../../core/testdata/der-credentials/spki-ec.der").to_vec(),
        ),
        (
            "/opt/certs/nssdb/cert9.db",
            include_bytes!("../../core/testdata/keystores/cert9.db").to_vec(),
        ),
        (
            "/opt/certs/legacy/cert8.db",
            include_bytes!("../../core/testdata/keystores/cert8.db").to_vec(),
        ),
        (
            "/opt/certs/legacy/secmod.db",
            include_bytes!("../../core/testdata/keystores/secmod.db").to_vec(),
        ),
        (
            "/opt/certs/app.db",
            include_bytes!("../../core/testdata/keystores/plain.db").to_vec(),
        ),
        (
            "/opt/certs/nssdb-wal/cert9.db",
            include_bytes!("../../core/testdata/keystores/wal/cert9.db").to_vec(),
        ),
        (
            "/opt/certs/nssdb-wal/cert9.db-wal",
            include_bytes!("../../core/testdata/keystores/wal/cert9.db-wal").to_vec(),
        ),
        (
            "/opt/app/state/app.db",
            include_bytes!("../../core/testdata/keystores/wal/app.db").to_vec(),
        ),
        (
            "/opt/app/state/app.db-wal",
            include_bytes!("../../core/testdata/keystores/wal/app.db-wal").to_vec(),
        ),
        (
            "/opt/certs/README.txt",
            b"Convert the key with puttygen; the file opens PuTTY-User-Key-File-3:\n".to_vec(),
        ),
        ("/opt/app/tool", elf),
        ("/opt/app/data.gz", gzip),
        ("/opt/app/lib.jar", jar),
        // Every byte value, from NUL up: binary, and no byte-order mark.
        (
            "/opt/app/random.bin",
            (0u8..=255).cycle().take(4096).collect(),
        ),
    ];

    for raw in [false, true] {
        let root = tempfile::tempdir().expect("a host root");
        let mut host = SysctlHost::new();
        for (path, bytes) in positives
            .iter()
            .map(|(p, b, _)| (*p, b))
            .chain(negatives.iter().map(|(p, b)| (*p, b)))
        {
            host = host.file_bytes(path, bytes);
            let on_disk = root.path().join(path.trim_start_matches('/'));
            std::fs::create_dir_all(on_disk.parent().unwrap()).unwrap();
            std::fs::write(on_disk, bytes).unwrap();
        }
        host = host
            .link(PEM_LINK, PEM_KEY_PATH)
            .link(P12_LINK, P12_PATH)
            .hard_link(P12_HARD_LINK, P12_PATH);
        let on_disk = |p: &str| root.path().join(p.trim_start_matches('/'));
        std::os::unix::fs::symlink(on_disk(PEM_KEY_PATH), on_disk(PEM_LINK)).unwrap();
        std::os::unix::fs::symlink(on_disk(P12_PATH), on_disk(P12_LINK)).unwrap();
        std::fs::hard_link(on_disk(P12_PATH), on_disk(P12_HARD_LINK)).unwrap();
        let exec = host.build();
        let Exported {
            snap,
            scan_tree,
            mut session,
            _packed,
        } = export(&exec, root.path(), raw);
        let via = if raw { "--no-redaction" } else { "redacted" };

        let unmanaged = snap.unmanaged_files.as_ref().expect("an unmanaged section");
        let member_of = |path: &str| {
            unmanaged
                .withheld
                .iter()
                .find(|w| w.path == path)
                .map(|w| w.member)
        };
        for (path, _, member) in &positives {
            assert_eq!(member_of(path), Some(*member), "{via}: {path}");
        }
        assert_eq!(member_of(P12_HARD_LINK), Some(M::Pkcs12Archive), "{via}");
        let link_answer = |path: &str| {
            (
                member_of(path).map(|m| m.reason()),
                unmanaged.items.iter().any(|i| i.path == path),
            )
        };
        assert_eq!(link_answer(P12_LINK), link_answer(PEM_LINK), "{via}: links");
        for (path, _) in &negatives {
            assert!(member_of(path).is_none(), "{via}: {path} is not withheld");
            assert!(
                unmanaged.items.iter().any(|i| i.path == *path),
                "{via}: {path} is an item"
            );
        }

        let refine_tree = export_session(&session);
        let mut artifacts = vec![(
            "snapshot".to_string(),
            serde_json::to_vec(&snap).expect("the snapshot serializes"),
        )];
        for (label, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
            crate::copy_source_exists_test::assert_every_copy_source_exists(label, tree);
            for (path, bytes) in &negatives {
                let shipped = std::fs::read(tree.join("unmanaged").join(&path[1..])).ok();
                assert!(
                    shipped.as_ref() == Some(bytes),
                    "{via} {label}: {path} ships byte for byte"
                );
            }
            for surface in ["audit-report.md", "secrets-review.md", "Containerfile"] {
                let text = std::fs::read_to_string(tree.join(surface)).unwrap_or_default();
                for path in [DER_KEY_PATH, P12_PATH, TRUSTSTORE_PATH] {
                    assert_eq!(
                        text.contains(path),
                        text.contains(PEM_KEY_PATH),
                        "{via} {label} {surface}: {path} appears where the PEM key does"
                    );
                }
            }
            let audit = std::fs::read_to_string(tree.join("audit-report.md")).unwrap();
            assert!(audit.contains(TRUSTSTORE_PATH), "{via} {label}:\n{audit}");
            assert!(
                audit.contains("whether or not it holds a private key"),
                "{via} {label}:\n{audit}"
            );
            let cf = std::fs::read_to_string(tree.join("Containerfile")).unwrap();
            assert!(
                cf.contains("supply the PKCS#12 archives at deploy time"),
                "{via} {label}:\n{cf}"
            );
            artifacts.extend(files(tree));
        }
        for (path, bytes, _) in &positives {
            // A window of each credential's bytes that no shipped file
            // holds on its own: a key carries its public key, which the
            // public-key file ships. The binaries under `/opt/app` hold
            // copies of some after their own header, which is not where a
            // DER structure is read.
            let window = bytes
                .windows(24)
                .find(|w| {
                    !negatives
                        .iter()
                        .filter(|(p, _)| p.starts_with("/opt/certs/"))
                        .any(|(_, n)| n.windows(24).any(|x| x == *w))
                })
                .expect("a window only the credential holds");
            for (file, content) in artifacts
                .iter()
                .filter(|(f, _)| !f.contains("/unmanaged/opt/app/"))
            {
                assert!(
                    !content.windows(window.len()).any(|w| w == window),
                    "{via}: {path}'s bytes are in {file}"
                );
            }
        }

        let view = inspectah_web::adapter::build_web_view(&session);
        let row = view
            .machine_state
            .iter()
            .find(|r| r.path == TRUSTSTORE_PATH)
            .expect("a view row for the truststore");
        assert_eq!(
            serde_json::to_value(row).unwrap()["override"],
            serde_json::json!("never")
        );
        assert!(row.item_id.is_none());
        let before = session.generation();
        match session.apply(RefinementOp::SetInclude {
            item_id: ItemId::UnmanagedFile {
                path: TRUSTSTORE_PATH.into(),
            },
            include: true,
            acknowledged: false,
        }) {
            Err(RefineError::NotCarriable(_)) => {}
            other => panic!("{via}: expected NotCarriable, got {other:?}"),
        }
        assert_eq!(session.generation(), before, "{via}: nothing recorded");
        let out = tempfile::tempdir().unwrap();
        let warnings: Vec<String> = session
            .export_plan(session.generation())
            .unwrap()
            .render(&out.path().join("e.tar.gz"))
            .unwrap()
            .into_iter()
            .map(|w| w.to_string())
            .collect();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("supply the PKCS#12 archives at deploy time")),
            "{via}: {warnings:?}"
        );
    }
}

const SERVICE_CONF: &str = "/opt/app/service.conf";
const LEGACY_CONF: &str = "/opt/legacy/app.conf";

/// An INI file whose only credential is `password`, with `port` set.
fn service_conf(port: u16, password: &str) -> Vec<u8> {
    format!("[db]\nport={port}\nuser=svc\npassword={password}\n").into_bytes()
}

/// A Latin-1 file holding the token: text redaction cannot check it.
fn latin1_conf() -> Vec<u8> {
    let mut bytes = b"# caf\xe9\npassword=".to_vec();
    bytes.extend_from_slice(TOKEN.as_bytes());
    bytes.push(b'\n');
    bytes
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

/// `files` on a host named `hostname` whose `sha256sum` answers for each
/// of them as a real host's does, so a collector that hashes the host's
/// file gets the digest of the unredacted bytes.
pub(crate) fn hashing_host(
    hostname: &str,
    files: &[(&str, Vec<u8>)],
) -> (MockExecutor, tempfile::TempDir) {
    let mut host = SysctlHost::new().file("/etc/hostname", &format!("{hostname}\n"));
    for (path, bytes) in files {
        host = host.command(
            &format!("sha256sum {path}"),
            0,
            &format!("{}  {path}\n", sha256_hex(bytes)),
            "",
        );
    }
    host_with(host, files)
}

fn unmanaged_item<'a>(
    snap: &'a InspectionSnapshot,
    path: &str,
) -> &'a inspectah_core::types::nonrpm::UnmanagedFile {
    snap.unmanaged_files
        .as_ref()
        .expect("a section")
        .items
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} is an item"))
}

/// No digest of a payload's unredacted bytes leaves the host: not in the
/// snapshot the walk writes (`--inspect-only`), not in the bundled
/// snapshot, the scan tarball's tree or the refine export, for a payload
/// shipped redacted and for one withheld unchecked. A digest beside a
/// redacted copy would let anyone who knows the rest of the file test
/// guesses of the secret. The redacted payload's digest is that of the
/// bytes it ships, and the withheld one has none.
#[test]
fn no_digest_of_an_unredacted_payload_is_exported() {
    let payloads = vec![
        (SERVICE_CONF, service_conf(5432, TOKEN)),
        (LEGACY_CONF, latin1_conf()),
    ];
    let (exec, root) = hashing_host("host-a", &payloads);
    let host_digests: Vec<String> = payloads.iter().map(|(_, b)| sha256_hex(b)).collect();

    let walked = scan(&exec, false, Vec::new());
    let inspect_only = serde_json::to_vec(&walked).expect("the snapshot serializes");
    for digest in &host_digests {
        assert!(
            !contains(&inspect_only, digest),
            "the --inspect-only snapshot holds {digest}"
        );
    }

    let Exported {
        snap,
        scan_tree,
        session,
        _packed,
    } = export_snapshot(walked, &exec, root.path());
    let service = unmanaged_item(&snap, SERVICE_CONF);
    let legacy = unmanaged_item(&snap, LEGACY_CONF);
    assert_eq!(service.payload_redaction, PayloadRedaction::Redacted);
    assert_eq!(
        legacy.payload_redaction,
        PayloadRedaction::Withheld(UncheckedPayload::NotUtf8)
    );
    let shipped = std::fs::read(scan_tree.path().join("unmanaged").join(&SERVICE_CONF[1..]))
        .expect("the redacted copy ships");
    assert!(!contains(&shipped, TOKEN));
    assert_eq!(service.content_hash, sha256_hex(&shipped));
    assert_eq!(legacy.content_hash, "", "a withheld payload has no digest");

    let refine_tree = export_session(&session);
    let mut all = vec![(
        "snapshot".to_string(),
        serde_json::to_vec(&snap).expect("the snapshot serializes"),
    )];
    all.extend(files(scan_tree.path()));
    all.extend(files(refine_tree.path()));
    for digest in &host_digests {
        for (where_, bytes) in &all {
            assert!(!contains(bytes, digest), "{where_} holds {digest}");
        }
    }
}

/// Two hosts whose file differs only in a secret redaction replaces ship
/// the same bytes, so the fleet merge makes them one variant on both
/// hosts. A difference redaction leaves in place still makes two.
#[test]
fn hosts_differing_only_in_a_redacted_secret_are_one_fleet_variant() {
    use inspectah_core::types::aggregate::VariantSelection;
    let merged_rows = |a: Vec<u8>, b: Vec<u8>| {
        let hosts = [("host-a", a), ("host-b", b)]
            .into_iter()
            .map(|(name, content)| {
                let (exec, root) = hashing_host(name, &[(SERVICE_CONF, content)]);
                reload(&export(&exec, root.path(), false).snap)
            })
            .collect();
        let (merged, _) =
            inspectah_core::aggregate::merge_snapshots(hosts, None, None).expect("the hosts merge");
        inspectah_pipeline::defaults::decide_fleet(merged)
            .unmanaged_files
            .expect("a section")
            .items
            .into_iter()
            .filter(|f| f.path == SERVICE_CONF)
            .collect::<Vec<_>>()
    };

    let rows = merged_rows(
        service_conf(5432, "alpha-secret-1"),
        service_conf(5432, "bravo-secret-2"),
    );
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0].variant_selection, VariantSelection::Only);
    assert_eq!(rows[0].aggregate.as_ref().expect("prevalence").count, 2);
    assert!(!rows[0].content_hash.is_empty());

    let rows = merged_rows(
        service_conf(5432, "alpha-secret-1"),
        service_conf(6432, "alpha-secret-1"),
    );
    assert_eq!(rows.len(), 2, "{rows:#?}");
}

/// Every disposition in `snap`, by its JSON pointer: each `disposition`
/// and `tuned_disposition` value, wherever it sits.
fn dispositions(snap: &InspectionSnapshot) -> Vec<(String, serde_json::Value)> {
    fn walk(value: &serde_json::Value, at: &str, out: &mut Vec<(String, serde_json::Value)>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    let here = format!("{at}/{key}");
                    if key == "disposition" || key == "tuned_disposition" {
                        out.push((here.clone(), child.clone()));
                    }
                    walk(child, &here, out);
                }
            }
            serde_json::Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    walk(child, &format!("{at}/{i}"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(
        &serde_json::to_value(snap).expect("the snapshot serializes"),
        "",
        &mut out,
    );
    out
}

/// Spec § 4.2: after `finish_scan` nothing writes a disposition. The
/// bundler records each payload's redaction and digest, and every
/// disposition after it equals the one `decide_host` wrote.
#[test]
fn dispositions_unchanged_by_unmanaged_bundling() {
    let (exec, root) = host();
    let mut snap = scan(&exec, false, Vec::new());
    let decided = dispositions(&snap);
    assert!(
        decided
            .iter()
            .any(|(at, _)| at.starts_with("/unmanaged_files/")),
        "the unmanaged rows have dispositions: {decided:?}"
    );

    let _tree = bundled_export(&mut snap, &exec, root.path());

    let env = snap
        .unmanaged_files
        .as_ref()
        .expect("a section")
        .items
        .iter()
        .find(|f| f.path == ENV_PATH)
        .expect("the env file is an item");
    assert_eq!(
        env.payload_redaction,
        PayloadRedaction::Redacted,
        "the bundler ran and recorded the redaction"
    );
    assert_eq!(dispositions(&snap), decided);
}

/// Spec § 6.2 (decision 39): placeholders are numbered within each stored
/// text. An `.env` file the snapshot also holds ships the snapshot's
/// redacted copy; redacted on two hosts whose other files hold different
/// secrets, it is still one fleet variant.
#[test]
fn env_file_redacted_on_two_hosts_is_one_variant() {
    const OTHER_ENV: &str = "/opt/aaa/.env";
    let env = |token: &str| format!("API_TOKEN={token}\n").into_bytes();
    let hosts = [
        (
            "host-a",
            vec![
                (OTHER_ENV, env("ALPHA_FAKE_TOKEN_98765")),
                (ENV_PATH, env("ALPHA_FAKE_TOKEN_11111")),
            ],
        ),
        ("host-b", vec![(ENV_PATH, env("BRAVO_FAKE_TOKEN_22222"))]),
    ]
    .into_iter()
    .map(|(name, files)| {
        let (exec, root) = hashing_host(name, &files);
        let exported = export(&exec, root.path(), false);
        let item = unmanaged_item(&exported.snap, ENV_PATH);
        assert_eq!(item.payload_redaction, PayloadRedaction::Redacted, "{name}");
        reload(&exported.snap)
    })
    .collect();
    let (merged, _) =
        inspectah_core::aggregate::merge_snapshots(hosts, None, None).expect("the hosts merge");
    let rows: Vec<_> = inspectah_pipeline::defaults::decide_fleet(merged)
        .unmanaged_files
        .expect("a section")
        .items
        .into_iter()
        .filter(|f| f.path == ENV_PATH)
        .collect();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0].aggregate.as_ref().expect("prevalence").count, 2);
}

/// The base64 line of [`pem_key`], in no other fixture.
const PEM_KEY_BODY: &str = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7";
const KEY_ENV: &str = "/opt/lines/.env";
const ONE_LINE_KEY_ENV: &str = "/opt/oneline/.env";
const KEY_COMPOSE: &str = "/opt/web/docker-compose.yml";
const KEY_QUADLET: &str = "/opt/svc/.config/containers/systemd/web.container";
const KEY_BINARY: &str = "/opt/tool/agent";

/// Files other collectors also hold as rows, each with a private key in it.
fn files_holding_a_key() -> Vec<(&'static str, Vec<u8>)> {
    let key = pem_key();
    let one_line = key.replace('\n', "\\n");
    let indented = key.replace('\n', "\n      ");
    let binary = [b"\x7fELF\x02\x01\x01\x00\xff\n", key.as_bytes()].concat();
    vec![
        (
            KEY_ENV,
            format!("PORT=8080\nJWT_KEY=\"{key}\"\nAPI_TOKEN={API_TOKEN}\n").into_bytes(),
        ),
        (
            ONE_LINE_KEY_ENV,
            format!("PORT=8080\nJWT_KEY=\"{one_line}\"\n").into_bytes(),
        ),
        (
            KEY_COMPOSE,
            format!(
                "services:\n  web:\n    image: docker.io/library/nginx:1\n\
                 configs:\n  tls:\n    content: |\n      {indented}\n"
            )
            .into_bytes(),
        ),
        (
            KEY_QUADLET,
            format!(
                "[Container]\nImage=docker.io/library/nginx:1\nEnvironment=\"KEY={one_line}\"\n"
            )
            .into_bytes(),
        ),
        (KEY_BINARY, binary),
        (ENV_PATH, env_file().into_bytes()),
    ]
}

/// A host named `hostname` with [`files_holding_a_key`].
fn key_host(hostname: &str) -> (MockExecutor, tempfile::TempDir) {
    let host = SysctlHost::new()
        .file("/etc/hostname", &format!("{hostname}\n"))
        .file("/etc/passwd", "svc:x:1000:1000::/opt/svc:/bin/bash\n")
        .command("readelf --version", 0, "GNU readelf version 2.40\n", "")
        .command(
            &format!("readelf -S {KEY_BINARY}"),
            0,
            include_str!("../../../testdata/fixtures/nonrpm/readelf-sections-c.txt"),
            "",
        );
    host_with(host, &files_holding_a_key())
}

/// The paths of the rows other collectors hold a file's text in.
fn text_rows(snap: &InspectionSnapshot) -> Vec<String> {
    let env = snap.non_rpm_software.iter().flat_map(|s| &s.env_files);
    let containers = || snap.containers.iter();
    let mut paths: Vec<String> = env
        .map(|f| &f.path)
        .chain(containers().flat_map(|s| &s.compose_files).map(|f| &f.path))
        .chain(containers().flat_map(|s| &s.quadlet_units).map(|f| &f.path))
        .map(|p| format!("/{}", p.trim_start_matches('/')))
        .collect();
    paths.sort();
    paths
}

/// A private key inside a file another collector also reads does not end
/// the scan, redacted or raw, with or without `--include-unmanaged`. With
/// it the file is left out and named, as any unmanaged file with a key in
/// it is, and nothing else describes it. Without it the row stays, with a
/// placeholder unless the scan is raw.
#[test]
fn a_private_key_in_a_file_another_collector_holds_does_not_end_the_scan() {
    let (exec, root) = key_host("host-a");
    let held = [KEY_ENV, ONE_LINE_KEY_ENV, KEY_QUADLET, KEY_COMPOSE];
    for (raw, include_unmanaged) in [(false, true), (true, true), (false, false), (true, false)] {
        let label = format!("raw: {raw}, unmanaged: {include_unmanaged}");
        let Exported {
            snap,
            scan_tree,
            session,
            _packed,
        } = export_snapshot(
            scan_with(&exec, raw, Vec::new(), include_unmanaged),
            &exec,
            root.path(),
        );
        let rows = text_rows(&snap);
        assert!(rows.contains(&ENV_PATH.into()), "{label}: {rows:?}");
        for path in held {
            assert_eq!(
                rows.contains(&path.into()),
                !include_unmanaged,
                "{label}: {path} in {rows:?}"
            );
        }
        let binaries = &snap.non_rpm_software.as_ref().expect("a section").items;
        assert!(
            binaries.iter().any(|i| KEY_BINARY.ends_with(&i.path)),
            "{label}: the program is still in the inventory"
        );

        let refine_tree = export_session(&session);
        for (via, tree) in [("scan", scan_tree.path()), ("refine", refine_tree.path())] {
            let audit = std::fs::read_to_string(tree.join("audit-report.md")).unwrap();
            let review = std::fs::read_to_string(tree.join("secrets-review.md")).unwrap();
            for path in held.iter().chain([&KEY_BINARY]) {
                let left_out = audit
                    .lines()
                    .any(|l| l.contains(&format!("`{path}` | host credential")));
                assert_eq!(
                    left_out, include_unmanaged,
                    "{label}, {via}: {path}\n{audit}"
                );
                if include_unmanaged {
                    assert!(!review.contains(path), "{label}, {via}: {path}\n{review}");
                }
            }
            let holds_key = files(tree)
                .into_iter()
                .filter(|(_, bytes)| contains(bytes, PEM_KEY_BODY))
                .count();
            assert_eq!(
                holds_key > 0,
                raw && !include_unmanaged,
                "{label}, {via}: files with the key"
            );
        }
    }
}

/// Hosts that hold one path differently still aggregate: left out on the
/// host scanned with `--include-unmanaged`, a row on the one without it.
#[test]
fn a_file_left_out_on_one_host_is_left_out_of_the_fleet() {
    let hosts = [("host-a", true), ("host-b", false)]
        .map(|(name, include_unmanaged)| {
            let (exec, _root) = key_host(name);
            scan_with(&exec, false, Vec::new(), include_unmanaged)
        })
        .to_vec();
    let (merged, _) =
        inspectah_core::aggregate::merge_snapshots(hosts, None, None).expect("the hosts merge");
    let fleet = reload(&inspectah_pipeline::defaults::decide_fleet(merged));
    assert_eq!(text_rows(&fleet), [ENV_PATH]);
}
