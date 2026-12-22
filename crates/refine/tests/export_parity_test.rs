use inspectah_core::baseline::BaselineData;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
use inspectah_refine::session::RefineSession;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// ── § 12.2 single-host parity over the named manifest ────────────────
//
// The scan tarball equals an untouched refine export of it. "Equals" is
// over § 12.2's manifest: the files and directories below compared byte
// for byte (with their modes, and a link by its target), the snapshot
// compared as a value, exactly the three scan-only files present in the
// scan and absent from the export, and no other member on either side.

#[path = "../../cli/tests/support/unit_hosts.rs"]
mod unit_hosts;

// The ownership matrix's hosts, loaded once by `ownership_parity_test`.
use crate::ownership_parity_test::ownership_support;

mod manifest_parity {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    use inspectah_core::machine_state::ScreenedExecutor;
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::containers::ComposeFile;
    use inspectah_core::types::nonrpm::{
        FileType, NonRpmItem, NonRpmSoftwareSection, UnmanagedFile,
    };
    use inspectah_pipeline::redaction::{RedactOptions, redact};
    use inspectah_pipeline::render;
    use inspectah_refine::session::RefineSession;

    use super::{ownership_support, unit_hosts};
    use unit_hosts::UnitHost;

    /// Written by the scan and left out of every refine export.
    const SCAN_ONLY: [&str; 3] = ["audit-report.html", "README.md", "kickstart-suggestion.ks"];
    /// Required in both, compared byte for byte.
    const REQUIRED_FILES: [&str; 3] = ["Containerfile", "audit-report.md", "secrets-review.md"];
    /// Compared byte for byte when either side writes them.
    const OPTIONAL_FILES: [&str; 5] = [
        "inspectah-users.ks",
        "inspectah-users.toml",
        render::verify_base::VERIFY_BASE,
        render::links_tar::UNMANAGED_LINKS_TAR,
        render::links_tar::UNMANAGED_LINKS_LIST,
    ];
    /// Every member under each is compared byte for byte.
    const COMPARED_DIRS: [&str; 16] = [
        "config",
        "subscription",
        render::sysusers::SYSUSERS_DIR,
        render::configtree::BASE_LINKS_DIR,
        "drop-ins",
        "quadlet",
        "flatpak",
        "tuned",
        "env-files",
        "compose",
        "language-packages",
        "unmanaged",
        "repoless-packages",
        "selinux",
        "aggregate",
        "schema",
    ];
    /// Compared as a value.
    const SNAPSHOT: &str = "inspection-snapshot.json";

    /// A tarball member: a regular file's mode and bytes, a link's
    /// target, or a directory's mode.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) enum Member {
        File { mode: u32, bytes: Vec<u8> },
        Link { target: String },
        Dir { mode: u32 },
    }

    /// Every file, link and directory of `tarball`, by its path under the
    /// single top-level directory, which is named for the tarball (both
    /// writers pack under the file's stem). An entry outside that root, or
    /// the root as anything but a directory, fails here; the root itself
    /// is not a member.
    pub(super) fn members(tarball: &Path) -> BTreeMap<String, Member> {
        let stem = tarball
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".tar.gz"))
            .expect("a .tar.gz name");
        let file = std::fs::File::open(tarball).expect("the tarball opens");
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        let mut out = BTreeMap::new();
        for entry in archive.entries().expect("entries") {
            let mut entry = entry.expect("entry");
            let raw = entry.path().expect("path").to_string_lossy().to_string();
            let kind = entry.header().entry_type();
            if raw.trim_end_matches('/') == stem {
                assert_eq!(
                    kind,
                    tar::EntryType::Directory,
                    "{raw}: the archive root is not a directory"
                );
                continue;
            }
            let Some(path) = raw.strip_prefix(&format!("{stem}/")) else {
                panic!("{raw}: outside the archive root {stem}/");
            };
            let path = path.trim_end_matches('/').to_owned();
            let member = match kind {
                tar::EntryType::Regular => {
                    let mode = entry.header().mode().expect("mode") & 0o7777;
                    let mut bytes = Vec::new();
                    std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read");
                    Member::File { mode, bytes }
                }
                tar::EntryType::Symlink => Member::Link {
                    target: entry
                        .link_name()
                        .expect("link name")
                        .expect("a link has a target")
                        .to_string_lossy()
                        .into_owned(),
                },
                tar::EntryType::Directory => Member::Dir {
                    mode: entry.header().mode().expect("mode") & 0o7777,
                },
                other => panic!("{path}: unexpected member type {other:?}"),
            };
            assert!(
                out.insert(path.clone(), member).is_none(),
                "{path} is in the tarball twice"
            );
        }
        out
    }

    /// The compared directory `path` is, or is under.
    fn in_dir(path: &str) -> Option<&'static str> {
        COMPARED_DIRS.iter().copied().find(|dir| {
            path.strip_prefix(dir)
                .is_some_and(|r| r.is_empty() || r.starts_with('/'))
        })
    }

    fn describe(member: Option<&Member>) -> String {
        match member {
            None => "absent".into(),
            Some(Member::Link { target }) => format!("a link to {target}"),
            Some(Member::Dir { mode }) => format!("a directory, mode {mode:o}"),
            Some(Member::File { mode, bytes }) => format!(
                "mode {mode:o}, {} bytes:\n{}",
                bytes.len(),
                String::from_utf8_lossy(bytes)
            ),
        }
    }

    /// Every way `export` differs from `scan` over § 12.2's manifest,
    /// one line each. Empty when single-host parity holds.
    pub(super) fn manifest_differences(
        scan: &BTreeMap<String, Member>,
        export: &BTreeMap<String, Member>,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for name in SCAN_ONLY {
            if !scan.contains_key(name) {
                out.push(format!("{name}: missing from the scan tarball"));
            }
            if export.contains_key(name) {
                out.push(format!("{name}: in the refine export"));
            }
        }
        for name in REQUIRED_FILES {
            if !scan.contains_key(name) || !export.contains_key(name) {
                out.push(format!(
                    "{name}: required in both (scan {}, export {})",
                    scan.contains_key(name),
                    export.contains_key(name)
                ));
            }
        }
        match (scan.get(SNAPSHOT), export.get(SNAPSHOT)) {
            (Some(Member::File { bytes: s, .. }), Some(Member::File { bytes: e, .. })) => {
                let s: serde_json::Value = serde_json::from_slice(s).expect("the scan's snapshot");
                let e: serde_json::Value =
                    serde_json::from_slice(e).expect("the export's snapshot");
                if s != e {
                    out.push(format!(
                        "{SNAPSHOT}: the values differ:\n{}",
                        json_differences(Some(&s), Some(&e), String::new()).join("\n")
                    ));
                }
            }
            (s, e) => out.push(format!(
                "{SNAPSHOT}: required in both as a file (scan {}, export {})",
                s.is_some(),
                e.is_some()
            )),
        }
        let paths: BTreeSet<&String> = scan.keys().chain(export.keys()).collect();
        for path in paths {
            let compared = REQUIRED_FILES.contains(&path.as_str())
                || OPTIONAL_FILES.contains(&path.as_str())
                || in_dir(path).is_some();
            if compared {
                let (s, e) = (scan.get(path), export.get(path));
                if s != e {
                    out.push(format!(
                        "{path}: scan {}\n  export {}",
                        describe(s),
                        describe(e)
                    ));
                }
            } else if path != SNAPSHOT && !SCAN_ONLY.contains(&path.as_str()) {
                out.push(format!(
                    "{path}: not in the manifest (scan {}, export {})",
                    scan.contains_key(path),
                    export.contains_key(path)
                ));
            }
        }
        out
    }

    /// Each JSON pointer at which `a` and `b` differ, with both values; a
    /// member one side lacks reads `absent`, never `null`. For messages
    /// only: every comparison is of whole values.
    pub(super) fn json_differences(
        a: Option<&serde_json::Value>,
        b: Option<&serde_json::Value>,
        at: String,
    ) -> Vec<String> {
        use serde_json::Value;
        match (a, b) {
            (Some(Value::Object(x)), Some(Value::Object(y))) => {
                let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
                keys.into_iter()
                    .flat_map(|k| json_differences(x.get(k), y.get(k), format!("{at}/{k}")))
                    .collect()
            }
            (Some(Value::Array(x)), Some(Value::Array(y))) if x.len() == y.len() => x
                .iter()
                .zip(y)
                .enumerate()
                .flat_map(|(i, (p, q))| json_differences(Some(p), Some(q), format!("{at}/{i}")))
                .collect(),
            _ if a == b => Vec::new(),
            _ => {
                let show = |v: Option<&Value>| v.map_or("absent".to_owned(), Value::to_string);
                vec![format!("  {at}: scan {} | export {}", show(a), show(b))]
            }
        }
    }

    /// The scan's output tree for `snap`, as `inspectah scan` writes it
    /// after `finish_scan`: the unmanaged payloads bundled from
    /// `host_root`, every artifact rendered, the cached repo-less RPMs
    /// staged, then packed.
    pub(super) fn scan_tarball(
        snap: &mut InspectionSnapshot,
        host_root: &Path,
        exec: &inspectah_collect::executor::mock::MockExecutor,
        dir: &Path,
    ) -> PathBuf {
        let tree = dir.join("scan-tree");
        std::fs::create_dir_all(&tree).expect("the scan tree");
        crate::own_base::give_own_base(snap);
        render::unmanaged::bundle_unmanaged_files(
            snap,
            &tree,
            host_root,
            &ScreenedExecutor::new(exec),
        )
        .expect("the unmanaged payloads bundle");
        render::render_all(snap, &RenderContext { target: None }, &tree).expect("render");
        let refused = render::repoless::write_cached_rpms(snap, &tree).expect("the RPMs stage");
        assert!(refused.is_empty(), "{refused:?}");
        let tarball = dir.join("host-inspectah.tar.gz");
        render::tarball::create_tarball(
            &tree,
            &tarball,
            "host-inspectah",
            &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        )
        .expect("pack");
        tarball
    }

    /// `tarball` opened the way `inspectah refine <tarball>` opens it.
    pub(super) fn open(tarball: &Path) -> RefineSession {
        let mut session =
            inspectah_refine::tarball::from_tarball(tarball).expect("refine opens it");
        session.set_tarball_path(tarball.to_path_buf());
        session
    }

    /// `session` exported at its current generation.
    pub(super) fn export_untouched(session: &RefineSession, dir: &Path) -> PathBuf {
        let tarball = dir.join("host-refined.tar.gz");
        session
            .export_plan(session.generation())
            .expect("the generation matches")
            .render(&tarball)
            .expect("the export writes");
        tarball
    }

    fn assert_parity(name: &str, scan: &Path, export: &Path) {
        let differences = manifest_differences(&members(scan), &members(export));
        assert!(
            differences.is_empty(),
            "{name}: the scan tarball and its untouched export differ:\n{}",
            differences.join("\n")
        );
    }

    /// The repo-less package whose RPM the host's dnf cache holds.
    pub(super) const CACHED_REPOLESS: &str = "vendor-agent";
    /// Its RPM's file name, as the dnf cache holds it.
    pub(super) const CACHED_RPM: &str = "vendor-agent-1.0-1.el9.x86_64.rpm";

    /// A repo-less package the dnf cache does not hold, which the upload
    /// case resolves.
    pub(super) const UPLOADED_REPOLESS: &str = "local-tool";
    /// The upload's file name.
    pub(super) const UPLOADED_RPM: &str = "local-tool-1.0-1.el9.x86_64.rpm";

    const SERVICE: &str =
        "[Service]\nExecStart=/usr/bin/true\n[Install]\nWantedBy=multi-user.target\n";
    const TIMER: &str = "[Timer]\nOnCalendar=daily\n[Install]\nWantedBy=timers.target\n";
    const OWN_REPO: &str =
        "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:example:inspectah.repo";

    /// A host with one row for each default of § 5.1 a scan writes: a
    /// leaf and the package it pulls in, a carried unit owner, a package
    /// nothing needs, a repo-less package whose RPM the dnf cache holds
    /// and one it does not,
    /// anaconda's three classes, a machine-state member, inspectah's own
    /// repo, an incompatible service enabled with a drop-in, a runtime
    /// updater, an orphaned config, a local unit and a cron job. The dnf
    /// cache lists `cache`'s RPM.
    pub(super) fn defaults_host(cache: &Path) -> UnitHost {
        UnitHost::new()
            .base_package("glibc")
            .preset("enable dnf-makecache.timer")
            .preset("disable *")
            .enabled_repos(&["appstream", "baseos"])
            .package("httpd")
            .package("httpd-core")
            .userinstalled(&["httpd"])
            .requires("httpd", &["httpd-core"])
            .package("firewalld")
            .unit("firewalld.service", "enabled")
            .vendor_unit("firewalld.service", SERVICE, Some("firewalld"))
            .package("rhc")
            .package_from(CACHED_REPOLESS, "@commandline")
            .package_from(UPLOADED_REPOLESS, "@commandline")
            .command(
                "find /var/cache/dnf -name *.rpm -type f",
                &format!("{}\n", cache.display()),
            )
            .package_from("grub2-tools", "anaconda")
            .package_from("lshw", "anaconda")
            .package_from("tmux", "anaconda")
            .available("grub2-tools", "baseos")
            .available("lshw", "baseos")
            .available("tmux", "baseos")
            .file("/etc/hostname", "web01\n")
            .file(
                OWN_REPO,
                "[copr:copr.fedorainfracloud.org:example:inspectah]\nname=inspectah\n\
                 baseurl=https://example.invalid/inspectah\nenabled=1\n",
            )
            .package("PackageKit")
            .unit("packagekit.service", "enabled")
            .vendor_unit("packagekit.service", SERVICE, Some("PackageKit"))
            .dir("/etc/systemd/system/packagekit.service.d")
            .file(
                "/etc/systemd/system/packagekit.service.d/override.conf",
                "[Service]\nNice=10\n",
            )
            .package("dnf-automatic")
            .unit("dnf-automatic.timer", "enabled")
            .vendor_unit("dnf-automatic.timer", TIMER, Some("dnf-automatic"))
            .command(
                "dnf history list --reverse",
                "ID     | Command line  | Date and time    | Action(s) | Altered\n\
                \x20    2 | remove oldapp | 2026-01-01 10:00 | Removed   |    1\n",
            )
            .command("dnf history info 2", "Transaction ID : 2\nPackages Altered:\n    Removed oldapp-1.0-1.el9.noarch @@System\n")
            .dir("/etc/oldapp")
            .file("/etc/oldapp/oldapp.conf.rpmsave", "setting=1\n")
            .unit("site-report.service", "enabled")
            .etc_unit("site-report.service", SERVICE)
            .dir("/etc/cron.d")
            .file(
                "/etc/cron.d/backup",
                "0 2 * * * root /usr/local/bin/backup\n",
            )
    }

    /// Language environments the mock host has no collector for: one at
    /// high confidence with a manifest, two below it (§ 5.1
    /// `low_confidence`), one with a manifest.
    fn language_environments() -> NonRpmSoftwareSection {
        let venv = |path: &str, confidence: &str| NonRpmItem {
            path: path.into(),
            name: path.into(),
            method: inspectah_core::util::METHOD_PYTHON_VENV.into(),
            confidence: confidence.into(),
            lang: "python".into(),
            manifest_files: [(
                "requirements.txt".to_owned(),
                "requests==2.31.0\n".to_owned(),
            )]
            .into(),
            ..Default::default()
        };
        NonRpmSoftwareSection {
            items: vec![
                venv("/opt/app/venv", "high"),
                venv("/opt/tool/venv", "medium"),
                venv("/opt/odd/venv", ""),
            ],
            ..Default::default()
        }
    }

    /// The defaults host scanned as `inspectah scan` scans it, with the
    /// language environments recorded before the scan's last changes, so
    /// `decide_host` decides them too. Returns the snapshot and the cache
    /// directory, which must outlive the scan tarball's staging.
    pub(super) fn defaults_scan() -> (InspectionSnapshot, tempfile::TempDir) {
        let cache = tempfile::tempdir().expect("the dnf cache");
        let rpm = cache.path().join(CACHED_RPM);
        std::fs::write(&rpm, b"cached RPM bytes\n").expect("the cached RPM");
        let mut snap = unit_hosts::scan_unredacted(defaults_host(&rpm));
        snap.non_rpm_software = Some(language_environments());
        redact(&mut snap, &RedactOptions::default());
        inspectah_pipeline::orchestrate::finish_scan(&mut snap, &defaults_host(&rpm).build());
        (snap, cache)
    }

    /// § 12.2, single host: the scan tarball equals an untouched refine
    /// export of it, over the defaults host and the ownership matrix's
    /// scanned hosts (unmanaged payloads, links, users, quadlets).
    #[test]
    fn scan_tarball_equals_untouched_export() {
        let dir = tempfile::tempdir().expect("tempdir");

        let (mut snap, _cache) = defaults_scan();
        let case = dir.path().join("defaults");
        std::fs::create_dir_all(&case).expect("case dir");
        let empty_root = tempfile::tempdir().expect("host root");
        let exec = inspectah_collect::executor::mock::MockExecutor::new();
        let scan = scan_tarball(&mut snap, empty_root.path(), &exec, &case);
        let export = export_untouched(&open(&scan), &case);
        let scan_members = members(&scan);
        assert!(
            scan_members.contains_key(&format!("repoless-packages/{CACHED_RPM}")),
            "the fixture's cached RPM is the case under test"
        );
        assert!(
            scan_members
                .keys()
                .any(|p| p.starts_with("language-packages/")),
            "the fixture's language manifest is the case under test"
        );
        assert_parity("defaults host", &scan, &export);

        for built in ownership_support::matrix_snapshots() {
            let Some(host) = built.host.as_ref() else {
                continue;
            };
            if !matches!(built.name, "main" | "acl-host") {
                // The rest are the scanned snapshot edited by hand, not
                // a scan.
                continue;
            }
            let case = dir.path().join(built.name);
            std::fs::create_dir_all(&case).expect("case dir");
            let mut snap = built.snapshot.clone();
            let root = host.payload_root();
            let exec = host.executor();
            let scan = scan_tarball(&mut snap, root.path(), &exec, &case);
            let export = export_untouched(&open(&scan), &case);
            if built.name == "main" {
                assert!(
                    members(&scan).keys().any(|p| p.starts_with("unmanaged/")),
                    "the matrix host's unmanaged payloads are the case under test"
                );
            }
            assert_parity(built.name, &scan, &export);
        }
    }

    /// Each file a `--preserve subscription` scan stages under
    /// `subscription/`, by its path there: the host path the snapshot
    /// records, the base64 the snapshot holds, and the bytes it decodes
    /// to. Made-up material, never a real certificate or key.
    const SUBSCRIPTION_FILES: [(&str, &str, &str, &[u8]); 5] = [
        (
            "subscription/entitlement/1234.pem",
            "/etc/pki/entitlement/1234.pem",
            "bWFkZS11cCBjZXJ0aWZpY2F0ZSBmb3IgYSB0ZXN0Cg==",
            b"made-up certificate for a test\n",
        ),
        (
            "subscription/entitlement/1234-key.pem",
            "/etc/pki/entitlement/1234-key.pem",
            "bWFkZS11cCBrZXkgZm9yIGEgdGVzdAo=",
            b"made-up key for a test\n",
        ),
        (
            "subscription/rhsm/ca/redhat-uep.pem",
            "/etc/rhsm/ca/redhat-uep.pem",
            "bWFkZS11cCBDQSBmb3IgYSB0ZXN0Cg==",
            b"made-up CA for a test\n",
        ),
        (
            "subscription/rhsm/rhsm.conf",
            "/etc/rhsm/rhsm.conf",
            "W3Joc21dCm1hZGUtdXAgcmhzbS5jb25mCg==",
            b"[rhsm]\nmade-up rhsm.conf\n",
        ),
        (
            "subscription/redhat.repo",
            "/etc/yum.repos.d/redhat.repo",
            "W21hZGUtdXAtcmVwb10KZW5hYmxlZD0xCg==",
            b"[made-up-repo]\nenabled=1\n",
        ),
    ];

    /// `snap` as `inspectah scan --preserve subscription` records it, with
    /// [`SUBSCRIPTION_FILES`] as the host's subscription material.
    fn preserve_subscription(snap: &mut InspectionSnapshot) {
        use inspectah_core::types::subscription::{SubscriptionFile, SubscriptionSection};
        let file = |host_path: &str, content: &str, bytes: &[u8]| SubscriptionFile {
            path: host_path.into(),
            content: content.into(),
            size_bytes: bytes.len() as u64,
            cert_expiry: None,
        };
        let [cert, key, ca, conf, repo] = SUBSCRIPTION_FILES.map(|(_, p, c, b)| file(p, c, b));
        snap.preserved_subscription = true;
        snap.sensitive_snapshot = true;
        snap.subscription = Some(SubscriptionSection {
            entitlement_certs: vec![cert, key],
            ca_certs: vec![ca],
            config_files: vec![conf, repo],
            ..Default::default()
        });
    }

    /// The text of the regular file `path` in `members`.
    fn text(members: &BTreeMap<String, Member>, path: &str) -> String {
        match members.get(path) {
            Some(Member::File { bytes, .. }) => String::from_utf8_lossy(bytes).into_owned(),
            other => panic!("{path}: not a file ({})", describe(other)),
        }
    }

    /// An untouched export carries `subscription/` exactly when the scan
    /// tarball has it, with the same names and bytes, and tells the
    /// operator to mount it only then. The secrets review of a carrying
    /// export names the private key it holds.
    #[test]
    fn export_carries_subscription_exactly_when_the_scan_has_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let empty_root = tempfile::tempdir().expect("host root");
        let exec = inspectah_collect::executor::mock::MockExecutor::new();

        let (mut snap, _cache) = defaults_scan();
        preserve_subscription(&mut snap);
        let case = dir.path().join("preserved");
        std::fs::create_dir_all(&case).expect("case dir");
        let scan = scan_tarball(&mut snap, empty_root.path(), &exec, &case);
        let export = export_untouched(&open(&scan), &case);
        let (scan_members, export_members) = (members(&scan), members(&export));
        for (path, _, _, bytes) in SUBSCRIPTION_FILES {
            match scan_members.get(path) {
                Some(Member::File { bytes: got, .. }) => {
                    assert_eq!(got.as_slice(), bytes, "{path} in the scan tarball")
                }
                other => panic!("{path}: the scan tarball has {}", describe(other)),
            }
        }
        let subscription_paths = |m: &BTreeMap<String, Member>| -> Vec<String> {
            m.keys()
                .filter(|p| p.starts_with("subscription/"))
                .cloned()
                .collect()
        };
        assert_eq!(
            subscription_paths(&export_members),
            subscription_paths(&scan_members),
            "the export's subscription/ names"
        );
        assert_parity("preserved subscription", &scan, &export);
        let containerfile = text(&export_members, "Containerfile");
        assert!(
            containerfile.contains("$(pwd)/subscription/entitlement:"),
            "{containerfile}"
        );
        let review = text(&export_members, "secrets-review.md");
        assert!(
            review.contains("$(pwd)/subscription/entitlement:"),
            "{review}"
        );
        assert!(review.contains("private key"), "{review}");

        let (mut snap, _cache) = defaults_scan();
        let case = dir.path().join("not-preserved");
        std::fs::create_dir_all(&case).expect("case dir");
        let scan = scan_tarball(&mut snap, empty_root.path(), &exec, &case);
        let export = export_untouched(&open(&scan), &case);
        let export_members = members(&export);
        assert_eq!(
            subscription_paths(&export_members),
            Vec::<String>::new(),
            "an export of a scan without --preserve subscription"
        );
        assert!(!export_members.contains_key("subscription"));
        for file in ["Containerfile", "secrets-review.md"] {
            let body = text(&export_members, file);
            assert!(!body.contains("subscription/"), "{file}:\n{body}");
        }
    }

    /// `dnf group list --installed` on the groups host.
    const GROUP_LIST: &str = "Installed Groups:\n   Container Management\n   \
        Development Tools\n   System Tools\n   Web Server\n";
    /// `dnf group info` for the four groups, as RHEL's dnf prints it.
    ///
    /// - `Container Management`, as on the release check's RHEL 9 and 10
    ///   hosts: `podman` is in the base image, `buildah` and
    ///   `containernetworking-plugins` are nothing's leaf, and the optional
    ///   `python3-psutil` is a dependency of `cockpit`. Degraded.
    /// - `Development Tools`: `make` is installed and included, but the
    ///   default member `gdb` is not installed, so `dnf group install`
    ///   would add a package the host does not have.
    /// - `System Tools`: `strace` is included, and the optional `nmap` is
    ///   installed and included, which a group install leaves out.
    /// - `Web Server`: its whole mandatory and default set is installed
    ///   and included.
    const GROUP_INFO: &str = "Group: Container Management\n \
        Description: Tools for managing Linux containers\n \
        Mandatory Packages:\n   buildah\n   containernetworking-plugins\n   podman\n \
        Optional Packages:\n   python3-psutil\n\
        Group: Development Tools\n \
        Description: A basic development environment\n \
        Mandatory Packages:\n   make\n \
        Default Packages:\n   gdb\n\
        Group: System Tools\n \
        Description: Various system tools\n \
        Mandatory Packages:\n   strace\n \
        Optional Packages:\n   nmap\n\
        Group: Web Server\n \
        Description: Allows the system to act as a web server\n \
        Mandatory Packages:\n   httpd\n";

    /// The groups host scanned, its scan tarball and its untouched refine
    /// export in `dir`, and the scan's Containerfile.
    fn groups_scan(dir: &Path) -> (InspectionSnapshot, PathBuf, PathBuf, String) {
        groups_scan_with(dir, GROUP_INFO, |_| {})
    }

    /// [`groups_scan`], with `dnf group info` printing `info`, and `edit`
    /// applied to the scanned snapshot before its tarball is written.
    fn groups_scan_with(
        dir: &Path,
        info: &'static str,
        edit: impl Fn(&mut InspectionSnapshot),
    ) -> (InspectionSnapshot, PathBuf, PathBuf, String) {
        let cache = tempfile::tempdir().expect("the dnf cache");
        let rpm = cache.path().join(CACHED_RPM);
        std::fs::write(&rpm, b"cached RPM bytes\n").expect("the cached RPM");
        let host = || {
            defaults_host(&rpm)
                .base_package("podman")
                .package("buildah")
                .package("containernetworking-plugins")
                .package("python3-psutil")
                .package("cockpit")
                .package("make")
                .package("strace")
                .package("nmap")
                .userinstalled(&["httpd", "cockpit", "make", "strace", "nmap"])
                .requires("cockpit", &["python3-psutil"])
                .command("env LC_ALL=C dnf -C group list --installed", GROUP_LIST)
                .command(
                    "env LC_ALL=C dnf -C group info Container Management Development Tools \
                     System Tools Web Server",
                    info,
                )
        };
        let mut snap = unit_hosts::scan_unredacted(host());
        redact(&mut snap, &RedactOptions::default());
        inspectah_pipeline::orchestrate::finish_scan(&mut snap, &host().build());
        let groups = snap
            .rpm
            .as_ref()
            .and_then(|r| r.installed_groups.as_ref())
            .map(|g| g.iter().map(|g| g.name.as_str()).collect::<Vec<_>>());
        assert_eq!(
            groups,
            Some(vec![
                "Container Management",
                "Development Tools",
                "System Tools",
                "Web Server"
            ]),
            "the fixture's installed groups are the case under test"
        );

        edit(&mut snap);

        let empty_root = tempfile::tempdir().expect("host root");
        let exec = inspectah_collect::executor::mock::MockExecutor::new();
        let scan = scan_tarball(&mut snap, empty_root.path(), &exec, dir);
        let export = export_untouched(&open(&scan), dir);
        let Some(Member::File { bytes, .. }) = members(&scan).remove("Containerfile") else {
            panic!("the scan writes a Containerfile")
        };
        let containerfile = String::from_utf8(bytes).expect("UTF-8");
        (snap, scan, export, containerfile)
    }

    /// `snap`'s installed groups as a scan before the membership proof
    /// recorded them, through their JSON: each group's `members` and
    /// `optional_installed` and nothing else, and with `fold_optional`, the
    /// optional packages listed among `members`, as the collector listed
    /// them then.
    fn as_older_scan(snap: &mut InspectionSnapshot, fold_optional: bool) {
        let rpm = snap.rpm.as_mut().expect("an rpm section");
        let mut groups = serde_json::to_value(&rpm.installed_groups).expect("serializes");
        for group in groups.as_array_mut().expect("the groups") {
            let group = group.as_object_mut().expect("a group");
            group.retain(|k, _| ["name", "members", "optional_installed"].contains(&k.as_str()));
            if fold_optional {
                let optional = group.insert("optional_installed".into(), serde_json::json!([]));
                let members = group["members"].as_array_mut().expect("members");
                members.extend(
                    optional
                        .and_then(|o| o.as_array().cloned())
                        .unwrap_or_default(),
                );
            }
        }
        rpm.installed_groups = serde_json::from_value(groups).expect("the older groups load");
    }

    /// The `membership` the snapshot records for the group `name`, as JSON.
    fn membership_of(snap: &InspectionSnapshot, name: &str) -> serde_json::Value {
        let groups = serde_json::to_value(&snap.rpm.as_ref().expect("rpm").installed_groups)
            .expect("serializes");
        groups
            .as_array()
            .expect("the groups")
            .iter()
            .find(|g| g["name"] == name)
            .map(|g| g["membership"].clone())
            .unwrap_or_else(|| panic!("a group {name}"))
    }

    /// The operands of every `<verb> -y` command in `containerfile` that
    /// opens a `RUN` or follows an `&&` (a later dnf command of the
    /// install `RUN`), one per line up to the `&&` that ends the list,
    /// quotes removed.
    fn install_operands(containerfile: &str, verb: &str) -> Vec<String> {
        let heads = [format!("RUN {verb} -y"), format!("&& {verb} -y")];
        let lines: Vec<&str> = containerfile.lines().collect();
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            if !heads.iter().any(|head| line.trim().starts_with(head)) {
                continue;
            }
            for line in &lines[i + 1..] {
                let word = line.trim().trim_end_matches('\\').trim();
                if word.starts_with("&&") {
                    break;
                }
                if !word.is_empty() && !word.starts_with('-') {
                    out.push(word.trim_matches('"').to_owned());
                }
            }
        }
        out
    }

    /// Every included added package is installed: by name in a
    /// `dnf install`, or as a member of a group the Containerfile installs.
    fn assert_every_included_package_installed(snap: &InspectionSnapshot, containerfile: &str) {
        let rpm = snap.rpm.as_ref().expect("an rpm section");
        let by_name = install_operands(containerfile, "dnf install");
        let groups = install_operands(containerfile, "dnf group install");
        let by_group: Vec<&String> = rpm
            .installed_groups
            .iter()
            .flatten()
            .filter(|g| groups.contains(&g.name))
            .flat_map(|g| &g.members)
            .collect();
        for pkg in rpm
            .packages_added
            .iter()
            .filter(|p| p.disposition.is_included())
        {
            assert!(
                by_name.contains(&pkg.name) || by_group.contains(&&pkg.name),
                "{} is included but nothing installs it:\n{containerfile}",
                pkg.name
            );
        }
    }

    /// § 12.2, single host, with installed DNF groups: the scan renders
    /// each group as an untouched refine session does, the degraded
    /// group's comment included, in both Containerfiles.
    #[test]
    fn scan_tarball_with_installed_groups_equals_untouched_export() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_, scan, export, containerfile) = groups_scan(dir.path());
        assert_parity("groups host", &scan, &export);
        assert!(
            containerfile.contains(
                "# \"Container Management\" degraded (member excluded): members rendered \
                 individually"
            ),
            "the scan's Containerfile renders the groups:\n{containerfile}"
        );
    }

    /// A group one of whose default members the host does not have is not
    /// installed as a group, which would add that member: its installed
    /// members are installed by name.
    #[test]
    fn group_with_an_absent_default_member_installs_its_members_by_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (snap, _, _, containerfile) = groups_scan(dir.path());
        assert!(
            !install_operands(&containerfile, "dnf group install")
                .contains(&"Development Tools".to_owned()),
            "no group install adds the absent gdb:\n{containerfile}"
        );
        assert!(
            install_operands(&containerfile, "dnf install").contains(&"make".to_owned()),
            "the installed member is installed by name:\n{containerfile}"
        );
        assert!(!containerfile.contains("gdb"), "{containerfile}");
        assert_every_included_package_installed(&snap, &containerfile);
    }

    /// An included optional member of a group installed as a group is
    /// installed by name too: `dnf group install` leaves optional packages
    /// out.
    #[test]
    fn group_with_an_included_optional_member_keeps_it_installed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (snap, _, _, containerfile) = groups_scan(dir.path());
        assert!(
            install_operands(&containerfile, "dnf group install")
                .contains(&"System Tools".to_owned()),
            "{containerfile}"
        );
        assert!(
            install_operands(&containerfile, "dnf install").contains(&"nmap".to_owned()),
            "the optional member is installed by name:\n{containerfile}"
        );
        assert_every_included_package_installed(&snap, &containerfile);
    }

    /// A group whose whole mandatory and default set is installed and
    /// included is one group line, and every included package is still
    /// installed.
    #[test]
    fn group_with_its_full_default_set_renders_one_group_line() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (snap, _, _, containerfile) = groups_scan(dir.path());
        assert_eq!(
            install_operands(&containerfile, "dnf group install"),
            vec!["System Tools", "Web Server"],
            "{containerfile}"
        );
        for group in ["System Tools", "Web Server"] {
            assert_eq!(
                membership_of(&snap, group)["kind"],
                "verified",
                "the scan records the proof that {group} was read completely"
            );
        }
        assert!(
            !install_operands(&containerfile, "dnf install").contains(&"httpd".to_owned()),
            "the group installs its member:\n{containerfile}"
        );
        assert_every_included_package_installed(&snap, &containerfile);
    }

    /// A scan from before the membership proof, whose group lacks a
    /// default member the host no longer has, installs the group's members
    /// by name: nothing proves the group install adds nothing.
    #[test]
    fn older_snapshot_group_with_an_absent_default_member_installs_by_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (snap, scan, export, containerfile) =
            groups_scan_with(dir.path(), GROUP_INFO, |s| as_older_scan(s, false));
        assert!(
            install_operands(&containerfile, "dnf group install").is_empty(),
            "no unproved group is installed as a group:\n{containerfile}"
        );
        assert!(
            install_operands(&containerfile, "dnf install").contains(&"make".to_owned()),
            "{containerfile}"
        );
        assert_every_included_package_installed(&snap, &containerfile);
        assert_parity("older groups host", &scan, &export);
    }

    /// A scan from before the membership proof, which listed a group's
    /// optional packages among its members, installs an included optional
    /// package by name.
    #[test]
    fn older_snapshot_with_an_optional_member_in_members_installs_it_by_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (snap, _, _, containerfile) =
            groups_scan_with(dir.path(), GROUP_INFO, |s| as_older_scan(s, true));
        assert!(
            install_operands(&containerfile, "dnf install").contains(&"nmap".to_owned()),
            "the optional package is installed by name:\n{containerfile}"
        );
        assert_every_included_package_installed(&snap, &containerfile);
    }

    /// `dnf group info` for the groups host with a package list the
    /// collector does not know inside `Web Server`'s block.
    const GROUP_INFO_PARTIAL: &str = "Group: Container Management\n \
        Description: Tools for managing Linux containers\n \
        Mandatory Packages:\n   buildah\n   containernetworking-plugins\n   podman\n \
        Optional Packages:\n   python3-psutil\n\
        Group: Development Tools\n \
        Description: A basic development environment\n \
        Mandatory Packages:\n   make\n \
        Default Packages:\n   gdb\n\
        Group: System Tools\n \
        Description: Various system tools\n \
        Mandatory Packages:\n   strace\n \
        Optional Packages:\n   nmap\n\
        Group: Web Server\n \
        Description: Allows the system to act as a web server\n \
        Mandatory Packages:\n   httpd\n \
        Extra Packages:\n   mod_ssl\n";

    /// A group whose `dnf group info` block the collector cannot read
    /// completely is unverified, and its members are installed by name.
    #[test]
    fn partially_parsed_group_is_unverified_and_installs_by_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (snap, scan, export, containerfile) =
            groups_scan_with(dir.path(), GROUP_INFO_PARTIAL, |_| {});
        assert_eq!(membership_of(&snap, "Web Server")["kind"], "unverified");
        assert!(
            !install_operands(&containerfile, "dnf group install")
                .contains(&"Web Server".to_owned()),
            "{containerfile}"
        );
        assert!(
            install_operands(&containerfile, "dnf install").contains(&"httpd".to_owned()),
            "{containerfile}"
        );
        assert_every_included_package_installed(&snap, &containerfile);
        assert_parity("partial groups host", &scan, &export);
    }

    /// The defaults host scanned as `hostname`, its tarball written as the
    /// scan writes it, and its snapshot read back from that tarball, as the
    /// aggregate command reads an input. `extra` adds to the host what the
    /// fleet's hosts disagree on; `payloads` are unmanaged binaries the
    /// host holds, bundled into the tarball as the scan bundles them.
    fn fleet_input(
        hostname: &str,
        dir: &Path,
        payloads: &[(&str, &[u8])],
        extra: impl Fn(UnitHost) -> UnitHost,
    ) -> (InspectionSnapshot, PathBuf) {
        fleet_input_edited(hostname, dir, payloads, extra, |_| {})
    }

    /// [`fleet_input`], with `edit` applied to the scanned snapshot before
    /// redaction, for a row the mock host has no collector for.
    fn fleet_input_edited(
        hostname: &str,
        dir: &Path,
        payloads: &[(&str, &[u8])],
        extra: impl Fn(UnitHost) -> UnitHost,
        edit: impl Fn(&mut InspectionSnapshot),
    ) -> (InspectionSnapshot, PathBuf) {
        let cache = tempfile::tempdir().expect("the dnf cache");
        let rpm = cache.path().join(CACHED_RPM);
        std::fs::write(&rpm, b"cached RPM bytes\n").expect("the cached RPM");
        let host = || extra(defaults_host(&rpm).file("/etc/hostname", &format!("{hostname}\n")));
        let mut snap = unit_hosts::scan_unredacted(host());
        snap.meta.insert("hostname".into(), hostname.into());
        snap.non_rpm_software = Some(language_environments());
        let root = tempfile::tempdir().expect("host root");
        let mut exec = inspectah_collect::executor::mock::MockExecutor::new();
        for (path, bytes) in payloads {
            let on_disk = root.path().join(path.trim_start_matches('/'));
            std::fs::create_dir_all(on_disk.parent().expect("a parent")).expect("the payload dir");
            std::fs::write(&on_disk, bytes).expect("the payload");
            exec = exec.with_file_bytes(path, bytes);
            snap.unmanaged_files
                .get_or_insert_with(Default::default)
                .items
                .push(UnmanagedFile {
                    path: (*path).into(),
                    size: bytes.len() as u64,
                    file_type: FileType::ElfBinary,
                    disposition: Disposition::included(),
                    ..Default::default()
                });
        }
        edit(&mut snap);
        redact(&mut snap, &RedactOptions::default());
        inspectah_pipeline::orchestrate::finish_scan(&mut snap, &host().build());
        let case = dir.join(hostname);
        std::fs::create_dir_all(&case).expect("case dir");
        let scan = scan_tarball(&mut snap, root.path(), &exec, &case);
        let Some(Member::File { bytes, .. }) = members(&scan).remove(SNAPSHOT) else {
            panic!("{SNAPSHOT} is in the scan tarball")
        };
        let snap = InspectionSnapshot::load(std::str::from_utf8(&bytes).expect("UTF-8"))
            .expect("the scan's snapshot loads");
        (snap, scan)
    }

    /// The aggregate tarball of `hosts`, each a snapshot and the tarball it
    /// came from, written as `inspectah aggregate` writes it: each input's
    /// unmanaged payloads and cached RPMs read into the store, merged,
    /// decided by the fleet pass, rendered, the store, the fleet's
    /// `repoless-packages/` and its `unmanaged/` staged, packed.
    fn aggregate_tarball(hosts: Vec<(InspectionSnapshot, PathBuf)>, dir: &Path) -> PathBuf {
        use inspectah_pipeline::fleet_payloads::{FLEET_PAYLOAD_STORE_DIR, PayloadStore};
        let store_dir = tempfile::tempdir().expect("the store");
        let mut store = PayloadStore::new(store_dir.path().to_path_buf());
        for (snap, tarball) in &hosts {
            let warnings = store
                .read_input(tarball, snap, &tarball.display().to_string())
                .expect("no limit is crossed");
            assert!(warnings.is_empty(), "{warnings:?}");
        }
        let snapshots = hosts
            .into_iter()
            .map(|(mut snap, _)| {
                store.record_held(&mut snap);
                snap
            })
            .collect();
        let (facts, _) = inspectah_core::aggregate::merge_snapshots(snapshots, Some("fleet"), None)
            .expect("the hosts merge");
        let merged = inspectah_pipeline::defaults::decide_fleet(facts);
        let tree = dir.join("aggregate-tree");
        std::fs::create_dir_all(&tree).expect("the aggregate tree");
        render::render_all(&merged, &RenderContext { target: None }, &tree).expect("render");
        store
            .write_fleet_store(&merged, &tree)
            .expect("the store writes");
        store
            .write_fleet_rpms(&merged, &tree)
            .expect("the cached RPMs write");
        render::unmanaged::stage_fleet_unmanaged(
            &merged,
            &tree.join(FLEET_PAYLOAD_STORE_DIR),
            &tree,
            &inspectah_core::types::verified_upload::VerifiedUploads::new(),
        )
        .expect("the fleet stages");
        pack(&tree, dir, "aggregate-fleet")
    }

    /// § 12.2, fleet: the aggregate tarball equals an untouched refine
    /// export of it. The fleet holds every default of § 5.1 a scan
    /// writes, a package on one host, a config with two variants and a
    /// machine-identity path; no unmanaged payload, which
    /// `untouched_fleet_parity_with_offered_payload` adds.
    #[test]
    fn aggregate_tarball_equals_untouched_export() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hosts = vec![
            fleet_input("web01", dir.path(), &[], |h| {
                h.dir("/etc/app")
                    .file("/etc/app/app.conf", "workers=4\n")
                    .package("nginx")
            }),
            fleet_input("web02", dir.path(), &[], |h| {
                h.dir("/etc/app").file("/etc/app/app.conf", "workers=8\n")
            }),
        ];
        let aggregate = aggregate_tarball(hosts, dir.path());
        let export = export_untouched(&open(&aggregate), dir.path());
        let aggregate_members = members(&aggregate);
        assert!(
            !aggregate_members
                .keys()
                .any(|p| p.starts_with("unmanaged/")),
            "the fleet case stages no unmanaged payload"
        );
        assert!(
            aggregate_members.contains_key(&format!("repoless-packages/{CACHED_RPM}")),
            "the hosts' cached RPM is the case under test"
        );
        let differences = manifest_differences(&aggregate_members, &members(&export));
        assert!(
            differences.is_empty(),
            "the aggregate tarball and its untouched export differ:\n{}",
            differences.join("\n")
        );
    }

    /// § 12.2, fleet, with an included offered payload: the hosts hold two
    /// contents at one unmanaged path, so the aggregate tarball stages the
    /// selected one from its store under `aggregate/unmanaged/`. An
    /// untouched refine export stages the same `unmanaged/` from the store
    /// it carries, and equals the aggregate tarball over the manifest.
    #[test]
    fn untouched_fleet_parity_with_offered_payload() {
        const TOOL: &str = "/opt/app/bin/tool";
        const ELF_A: &[u8] = b"\x7fELF\x02\x01\x01\x00 tool build a \xff";
        const ELF_B: &[u8] = b"\x7fELF\x02\x01\x01\x00 tool build b \xff";
        let dir = tempfile::tempdir().expect("tempdir");
        let hosts = vec![
            fleet_input("web01", dir.path(), &[(TOOL, ELF_A)], |h| h),
            fleet_input("web02", dir.path(), &[(TOOL, ELF_A)], |h| h),
            fleet_input("web03", dir.path(), &[(TOOL, ELF_B)], |h| h),
        ];
        let aggregate = aggregate_tarball(hosts, dir.path());
        let export = export_untouched(&open(&aggregate), dir.path());
        let aggregate_members = members(&aggregate);
        assert!(
            matches!(
                aggregate_members.get(&format!("unmanaged{TOOL}")),
                Some(Member::File { bytes, .. }) if bytes == ELF_A
            ),
            "the selected offered payload is the case under test"
        );
        let stored = aggregate_members
            .keys()
            .filter(|p| p.starts_with("aggregate/unmanaged/"))
            .count();
        assert_eq!(stored, 2, "the store holds both offered keys");
        let differences = manifest_differences(&aggregate_members, &members(&export));
        assert!(
            differences.is_empty(),
            "the aggregate tarball and its untouched export differ:\n{}",
            differences.join("\n")
        );
    }

    /// Fleet parity with no ops, for hosts whose kernel command lines hold
    /// the interleaved huge-page arguments and a redacted argument
    /// (kernel argument rows spec § 10): the aggregate tarball and an
    /// untouched refine export write the same kargs.d file, in the hosts'
    /// order, and owe the same argument.
    #[test]
    fn untouched_fleet_parity_with_kernel_arguments() {
        const CMDLINE: &str = "BOOT_IMAGE=/vmlinuz root=/dev/vda1 hugepagesz=1G hugepages=4 \
             hugepagesz=2M hugepages=1500 rd.iscsi.password=hunter2 nosmt";
        const KARGS: &str = "usr/lib/bootc/kargs.d/inspectah-migrated.toml";
        let dir = tempfile::tempdir().expect("tempdir");
        let with_cmdline = |s: &mut InspectionSnapshot| {
            s.kernel_boot.get_or_insert_with(Default::default).cmdline = CMDLINE.into();
        };
        let hosts = vec![
            fleet_input_edited("web01", dir.path(), &[], |h| h, with_cmdline),
            fleet_input_edited("web02", dir.path(), &[], |h| h, with_cmdline),
        ];
        let aggregate = aggregate_tarball(hosts, dir.path());
        let export = export_untouched(&open(&aggregate), dir.path());
        let aggregate_members = members(&aggregate);
        let kargs = aggregate_members
            .iter()
            .find(|(path, _)| path.ends_with(KARGS))
            .map(|(_, member)| member);
        let Some(Member::File { bytes, .. }) = kargs else {
            panic!("the aggregate tarball writes the kargs.d file");
        };
        #[derive(serde::Deserialize)]
        struct KargsFile {
            kargs: Vec<String>,
        }
        let file: KargsFile =
            toml::from_str(std::str::from_utf8(bytes).expect("UTF-8")).expect("bootc's TOML");
        assert_eq!(
            file.kargs,
            [
                "hugepagesz=1G",
                "hugepages=4",
                "hugepagesz=2M",
                "hugepages=1500",
                "nosmt"
            ],
            "the interleaved line, with the redacted argument owed"
        );
        let differences = manifest_differences(&aggregate_members, &members(&export));
        assert!(
            differences.is_empty(),
            "the aggregate tarball and its untouched export differ:\n{}",
            differences.join("\n")
        );
    }

    /// A compose file as the containers collector records it: its path
    /// relative to the host root, its images and its captured content.
    fn compose_file(content: &str, image: &str) -> ComposeFile {
        ComposeFile {
            path: COMPOSE.into(),
            images: vec![inspectah_core::types::containers::ComposeService {
                service: "web".into(),
                image: image.into(),
            }],
            disposition: Disposition::included(),
            raw_content: Some(content.into()),
            ..Default::default()
        }
    }

    const COMPOSE: &str = "opt/app/docker-compose.yml";

    fn add_compose(snap: &mut InspectionSnapshot, file: ComposeFile) {
        snap.containers
            .get_or_insert_with(Default::default)
            .compose_files
            .push(file);
    }

    /// § 12.2 over `compose/`: a scan with a compose file and a fleet
    /// whose hosts hold two versions of one each write `compose/` as their
    /// untouched refine export does, the fleet's from the winning version,
    /// with the other under `aggregate/variants/`.
    #[test]
    fn untouched_parity_with_compose_files() {
        const WINNER: &str = "services:\n  web:\n    image: app:2\n";
        const OTHER: &str = "services:\n  web:\n    image: app:1\n";
        let dir = tempfile::tempdir().expect("tempdir");

        let (mut snap, _cache) = defaults_scan();
        add_compose(&mut snap, compose_file(WINNER, "app:2"));
        let case = dir.path().join("single");
        std::fs::create_dir_all(&case).expect("case dir");
        let empty_root = tempfile::tempdir().expect("host root");
        let exec = inspectah_collect::executor::mock::MockExecutor::new();
        let scan = scan_tarball(&mut snap, empty_root.path(), &exec, &case);
        let export = export_untouched(&open(&scan), &case);
        assert!(
            matches!(
                members(&scan).get(&format!("compose/{COMPOSE}")),
                Some(Member::File { bytes, .. }) if bytes == WINNER.as_bytes()
            ),
            "the scan's compose file is the case under test"
        );
        assert_parity("single host with compose", &scan, &export);

        // The other version is listed last, where the export's old writer
        // let it overwrite the winner.
        let hosts = vec![
            fleet_input_edited(
                "web01",
                dir.path(),
                &[],
                |h| h,
                |s| {
                    add_compose(s, compose_file(WINNER, "app:2"));
                },
            ),
            fleet_input_edited(
                "web02",
                dir.path(),
                &[],
                |h| h,
                |s| {
                    add_compose(s, compose_file(WINNER, "app:2"));
                },
            ),
            fleet_input_edited(
                "web03",
                dir.path(),
                &[],
                |h| h,
                |s| {
                    add_compose(s, compose_file(OTHER, "app:1"));
                },
            ),
        ];
        let fleet_dir = dir.path().join("fleet");
        std::fs::create_dir_all(&fleet_dir).expect("fleet dir");
        let aggregate = aggregate_tarball(hosts, &fleet_dir);
        let export = export_untouched(&open(&aggregate), &fleet_dir);
        let aggregate_members = members(&aggregate);
        assert!(
            matches!(
                aggregate_members.get(&format!("compose/{COMPOSE}")),
                Some(Member::File { bytes, .. }) if bytes == WINNER.as_bytes()
            ),
            "the winning version ships"
        );
        assert!(
            aggregate_members.iter().any(|(p, m)| p
                .starts_with(&format!("aggregate/variants/{COMPOSE}/"))
                && matches!(m, Member::File { bytes, .. } if bytes == OTHER.as_bytes())),
            "the other version is kept under aggregate/variants/"
        );
        let differences = manifest_differences(&aggregate_members, &members(&export));
        assert!(
            differences.is_empty(),
            "the aggregate tarball and its untouched export differ:\n{}",
            differences.join("\n")
        );
    }

    /// § 12.2 with a file context rule: the scan's Containerfile and the
    /// untouched export's both write the rule as a plain line of the
    /// SELinux `RUN`, and the two tarballs match.
    #[test]
    fn untouched_parity_with_a_file_context_rule() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut snap, _cache) = defaults_scan();
        snap.selinux
            .get_or_insert_with(Default::default)
            .fcontext_rules
            .push(inspectah_core::types::selinux::FcontextRule::Label {
                spec: "/srv/www(/.*)?".into(),
                file_type: inspectah_core::types::selinux::FcontextFileType::All,
                context: inspectah_core::types::selinux::SelinuxContext {
                    user: "system_u".into(),
                    role: "object_r".into(),
                    type_: "httpd_sys_content_t".into(),
                    level: Some("s0".into()),
                },
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            });
        let empty_root = tempfile::tempdir().expect("host root");
        let exec = inspectah_collect::executor::mock::MockExecutor::new();
        let scan = scan_tarball(&mut snap, empty_root.path(), &exec, dir.path());
        let export = export_untouched(&open(&scan), dir.path());
        for tarball in [&scan, &export] {
            let members = members(tarball);
            let Some(Member::File {
                bytes: containerfile,
                ..
            }) = members.get("Containerfile")
            else {
                panic!("no Containerfile in {}", tarball.display());
            };
            let containerfile = String::from_utf8_lossy(containerfile);
            // The rule is one command of the SELinux `RUN`: its first line,
            // or a ` && ` continuation, with or without the trailing `\`.
            let rule = "semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?'";
            assert!(
                containerfile.lines().any(|l| {
                    let command = l
                        .strip_prefix("RUN ")
                        .or_else(|| l.strip_prefix(" && "))
                        .unwrap_or_default();
                    command.strip_suffix(" \\").unwrap_or(command) == rule
                }),
                "{}: the Containerfile writes the rule:\n{containerfile}",
                tarball.display()
            );
        }
        assert_parity("single host with a file context rule", &scan, &export);
    }

    /// Containerfile simplification spec § 11.1 "Both export paths": the
    /// scan tarball and the untouched export stage the same
    /// `verify-base.sh`, which the Containerfile copies in, and the same
    /// `base-links/` tree for a file under a directory the base holds as a
    /// link.
    #[test]
    fn verify_base_staged_in_both_exports() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut snap, _cache) = defaults_scan();
        snap.config.get_or_insert_with(Default::default).files.push(
            inspectah_core::types::config::ConfigFileEntry {
                path: "/etc/linked/app.conf".into(),
                content: "key = value\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        );
        snap.baseline.paths.insert(
            inspectah_core::types::destination::Destination::new("/etc/linked").expect("a path"),
            inspectah_core::baseline::BasePath::DirectoryLink {
                target: "/usr/share/linked".into(),
            },
        );
        let empty_root = tempfile::tempdir().expect("host root");
        let exec = inspectah_collect::executor::mock::MockExecutor::new();
        let scan = scan_tarball(&mut snap, empty_root.path(), &exec, dir.path());
        let export = export_untouched(&open(&scan), dir.path());
        let (scan_members, export_members) = (members(&scan), members(&export));
        for (tarball, members) in [(&scan, &scan_members), (&export, &export_members)] {
            let Some(Member::File {
                bytes: containerfile,
                ..
            }) = members.get("Containerfile")
            else {
                panic!("no Containerfile in {}", tarball.display());
            };
            let containerfile = String::from_utf8_lossy(containerfile);
            assert!(
                containerfile
                    .lines()
                    .any(|l| l == "COPY verify-base.sh /tmp/verify-base.sh"),
                "{}: the Containerfile copies the script:\n{containerfile}",
                tarball.display()
            );
            assert!(
                matches!(
                    members.get(render::verify_base::VERIFY_BASE),
                    Some(Member::File { bytes, .. })
                        if String::from_utf8_lossy(bytes).starts_with("#!/bin/bash\n")
                ),
                "{}: the script is staged",
                tarball.display()
            );
            assert!(
                members.contains_key("base-links/etc/linked/app.conf"),
                "{}: the file under the base link is staged outside config/",
                tarball.display()
            );
            assert!(!members.contains_key("config/etc/linked/app.conf"));
        }
        assert_eq!(
            scan_members.get(render::verify_base::VERIFY_BASE),
            export_members.get(render::verify_base::VERIFY_BASE),
            "the two scripts are byte-equal"
        );
        assert_parity("single host with a base link", &scan, &export);
    }

    /// Unmanaged payloads under a directory the base holds as a link
    /// (containerfile simplification spec § 7.5) are staged under
    /// `base-links/` by the scan's bundler and extracted there again by
    /// refine, a regular file and a link alike, so neither export copies
    /// them and the untouched export equals the scan tarball.
    #[test]
    fn unmanaged_under_a_base_link_staged_in_both_exports() {
        use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut snap, _cache) = defaults_scan();
        snap.baseline.paths.insert(
            inspectah_core::types::destination::Destination::new("/opt/shared").expect("a path"),
            inspectah_core::baseline::BasePath::DirectoryLink {
                target: "/usr/share/shared".into(),
            },
        );
        let host_root = tempfile::tempdir().expect("host root");
        let mut exec = inspectah_collect::executor::mock::MockExecutor::new();
        let mut items = Vec::new();
        for path in ["/opt/shared/a.bin", "/opt/shared/b.bin"] {
            let on_disk = host_root.path().join(&path[1..]);
            std::fs::create_dir_all(on_disk.parent().expect("a parent")).expect("host dir");
            std::fs::write(&on_disk, b"payload\n").expect("host file");
            exec = exec.with_file_bytes(path, b"payload\n");
            items.push(UnmanagedFile {
                path: path.into(),
                file_type: FileType::DataFile,
                disposition: Disposition::included(),
                ..Default::default()
            });
        }
        std::os::unix::fs::symlink("/usr/bin/true", host_root.path().join("opt/shared/tool"))
            .expect("host link");
        items.push(UnmanagedFile {
            path: "/opt/shared/tool".into(),
            file_type: FileType::Symlink,
            link_target: "/usr/bin/true".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items,
            ..Default::default()
        });
        let scan = scan_tarball(&mut snap, host_root.path(), &exec, dir.path());
        let export = export_untouched(&open(&scan), dir.path());
        for tarball in [&scan, &export] {
            let members = members(tarball);
            for kept in ["a.bin", "b.bin", "tool"] {
                assert!(
                    members.contains_key(&format!("base-links/opt/shared/{kept}")),
                    "{}: {kept} is staged under base-links/",
                    tarball.display()
                );
            }
            assert!(
                !members
                    .keys()
                    .any(|k| k.starts_with("unmanaged/opt/shared")),
                "{}: nothing under the link is in the copied tree",
                tarball.display()
            );
        }
        assert_parity(
            "single host with unmanaged files under a base link",
            &scan,
            &export,
        );
    }

    /// A configuration file and an unmanaged file under one directory the
    /// base holds as a link are both staged under `base-links/`, by two
    /// writers: the scan's bundler, then the config tree's stager. Neither
    /// export fails on the directories they share, each holds both
    /// payloads, and the untouched export equals the scan tarball.
    #[test]
    fn config_and_unmanaged_files_share_a_base_link_in_both_exports() {
        use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut snap, _cache) = defaults_scan();
        snap.baseline.paths.insert(
            inspectah_core::types::destination::Destination::new("/opt/shared").expect("a path"),
            inspectah_core::baseline::BasePath::DirectoryLink {
                target: "/usr/share/shared".into(),
            },
        );
        snap.config.get_or_insert_with(Default::default).files.push(
            inspectah_core::types::config::ConfigFileEntry {
                path: "/opt/shared/conf/app.conf".into(),
                content: "key = value\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        );
        let host_root = tempfile::tempdir().expect("host root");
        let path = "/opt/shared/conf/a.bin";
        let on_disk = host_root.path().join(&path[1..]);
        std::fs::create_dir_all(on_disk.parent().expect("a parent")).expect("host dir");
        std::fs::write(&on_disk, b"payload\n").expect("host file");
        let exec = inspectah_collect::executor::mock::MockExecutor::new()
            .with_file_bytes(path, b"payload\n");
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: path.into(),
                file_type: FileType::DataFile,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let scan = scan_tarball(&mut snap, host_root.path(), &exec, dir.path());
        let export = export_untouched(&open(&scan), dir.path());
        for tarball in [&scan, &export] {
            let members = members(tarball);
            for kept in ["app.conf", "a.bin"] {
                assert!(
                    members.contains_key(&format!("base-links/opt/shared/conf/{kept}")),
                    "{}: {kept} is staged under base-links/",
                    tarball.display()
                );
            }
            let Some(Member::File {
                bytes: containerfile,
                ..
            }) = members.get("Containerfile")
            else {
                panic!("no Containerfile in {}", tarball.display());
            };
            let containerfile = String::from_utf8_lossy(containerfile);
            assert_eq!(
                containerfile
                    .lines()
                    .filter(|l| l.starts_with("# FIXME: /opt/shared is a symbolic link"))
                    .count(),
                1,
                "{}: the link is named once:\n{containerfile}",
                tarball.display()
            );
        }
        assert_parity(
            "single host with a config file and an unmanaged file under one base link",
            &scan,
            &export,
        );
    }

    /// Containerfile simplification spec § 11.1 "Both export paths": an
    /// account nothing creates is declared in `sysusers/00-<name>.conf`, and
    /// the scan tarball and the untouched export stage the same tree.
    #[test]
    fn sysusers_files_in_both_exports() {
        use inspectah_core::types::account_name::AccountName;
        use inspectah_core::types::destination::Destination;
        use inspectah_core::types::ownership::{
            AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership,
            PathRecord, UserLookup,
        };
        const FILE: &str = "/etc/appsvc/app.conf";
        let name = |s: &str| AccountName::parse(s).expect("a name");
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut snap, _cache) = defaults_scan();
        snap.config.get_or_insert_with(Default::default).files.push(
            inspectah_core::types::config::ConfigFileEntry {
                path: FILE.into(),
                content: "key = value\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        );
        let ownership = snap.ownership.get_or_insert_with(Default::default);
        ownership.paths.insert(
            Destination::new(FILE).expect("a path"),
            PathRecord::File {
                host: Ownership::Recorded {
                    owner: AccountRef::Named {
                        name: name("appsvc"),
                        id: 975,
                    },
                    group: AccountRef::Named {
                        name: name("appgrp"),
                        id: 970,
                    },
                    mode: Mode::new(0o640).expect("a mode"),
                },
                clamp: None,
            },
        );
        ownership.users.insert(
            name("appsvc"),
            UserLookup::Found(HostUser {
                uid: 975,
                primary_group: AccountRef::Named {
                    name: name("appgrp"),
                    id: 970,
                },
                home: "/var/lib/appsvc".into(),
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );
        ownership.groups.insert(
            name("appgrp"),
            GroupLookup::Found(HostGroup {
                gid: 970,
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );
        let empty_root = tempfile::tempdir().expect("host root");
        let exec = inspectah_collect::executor::mock::MockExecutor::new();
        let scan = scan_tarball(&mut snap, empty_root.path(), &exec, dir.path());
        let export = export_untouched(&open(&scan), dir.path());
        let (scan_members, export_members) = (members(&scan), members(&export));
        for (tarball, members) in [(&scan, &scan_members), (&export, &export_members)] {
            for file in ["sysusers/00-appsvc.conf", "sysusers/00-appgrp.conf"] {
                assert!(
                    matches!(members.get(file), Some(Member::File { .. })),
                    "{}: {file} is staged",
                    tarball.display()
                );
            }
        }
        let sysusers = |members: &BTreeMap<String, Member>| -> Vec<(String, Member)> {
            members
                .iter()
                .filter(|(path, _)| path.starts_with("sysusers/"))
                .map(|(path, member)| (path.clone(), member.clone()))
                .collect()
        };
        assert_eq!(
            sysusers(&scan_members),
            sysusers(&export_members),
            "the two sysusers/ trees are byte-equal"
        );
        assert_parity("single host with a declared account", &scan, &export);
    }

    /// The gate B RHEL 10.2 single-host snapshot (`testdata/fixtures/gate-b`).
    const GATE_B: &str = include_str!("../../../testdata/fixtures/gate-b/rhel10-single.json");

    /// Containerfile simplification spec § 11.1 "Both export paths": the
    /// gate B fixture's scan tarball and its untouched refine export
    /// render the same Containerfile, `verify-base.sh`, `sysusers/` and
    /// `selinux/` files, and § 12.2's whole manifest holds. The fixture
    /// holds no payload bytes, so the host root holds a placeholder for
    /// each included regular unmanaged file and the cached repo-less RPM:
    /// the parity checked is the rendered files, not the payloads.
    #[test]
    fn gate_b_fixture_in_both_exports() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut snap = InspectionSnapshot::load(&crate::own_base::own_base_json(GATE_B))
            .expect("the gate B fixture loads");
        let host_root = tempfile::tempdir().expect("host root");
        let payloads: Vec<String> = snap
            .unmanaged_files
            .as_ref()
            .expect("gate B carries unmanaged files")
            .items
            .iter()
            .filter(|f| f.disposition.is_included() && f.file_type != FileType::Symlink)
            .map(|f| f.path.clone())
            .collect();
        assert!(!payloads.is_empty(), "gate B has no unmanaged payload");
        // A payload the snapshot also holds as text (a compose file) must
        // match that text, or the bundle leaves it out as changed since
        // the scan.
        let twins: BTreeMap<String, String> = snap
            .containers
            .iter()
            .flat_map(|c| &c.compose_files)
            .filter_map(|c| {
                let path = format!("/{}", c.path.trim_start_matches('/'));
                Some((path, c.raw_content.clone()?))
            })
            .collect();
        // The bundle screens each payload through the executor, then
        // copies it from the host root: both hold the same placeholder.
        let mut exec = inspectah_collect::executor::mock::MockExecutor::new();
        for path in &payloads {
            let placeholder = twins
                .get(path)
                .cloned()
                .unwrap_or_else(|| format!("placeholder test payload for {path}\n"));
            let on_disk = host_root.path().join(path.trim_start_matches('/'));
            std::fs::create_dir_all(on_disk.parent().expect("a parent")).expect("the parent");
            std::fs::write(&on_disk, &placeholder).expect("the placeholder");
            exec = exec.with_file(path, &placeholder);
        }
        // The cached repo-less RPM is read from the machine running the
        // scan: point each at a placeholder under the host root.
        for pkg in &mut snap.rpm.as_mut().expect("an rpm section").packages_added {
            let Some(cache_path) = pkg.cache_path.as_mut() else {
                continue;
            };
            let placeholder = host_root.path().join(cache_path.trim_start_matches('/'));
            std::fs::create_dir_all(placeholder.parent().expect("a parent")).expect("the parent");
            std::fs::write(&placeholder, b"placeholder test RPM\n").expect("the placeholder");
            *cache_path = placeholder.display().to_string();
        }
        let scan = scan_tarball(&mut snap, host_root.path(), &exec, dir.path());
        let export = export_untouched(&open(&scan), dir.path());
        let (scan_members, export_members) = (members(&scan), members(&export));
        let compared = |members: &BTreeMap<String, Member>| -> Vec<(String, Member)> {
            members
                .iter()
                .filter(|(path, _)| {
                    *path == "Containerfile"
                        || *path == render::verify_base::VERIFY_BASE
                        || path.starts_with(&format!("{}/", render::sysusers::SYSUSERS_DIR))
                        || path.starts_with("selinux/")
                })
                .map(|(path, member)| (path.clone(), member.clone()))
                .collect()
        };
        let scan_files = compared(&scan_members);
        for name in ["Containerfile", render::verify_base::VERIFY_BASE] {
            assert!(
                scan_files.iter().any(|(path, _)| path == name),
                "{name} is not in the scan tarball"
            );
        }
        assert_eq!(
            scan_files,
            compared(&export_members),
            "the scan tarball and the untouched export render gate B differently"
        );
        assert_parity("gate B", &scan, &export);
    }

    /// Opening a fleet changes no disposition: every row of the session's
    /// snapshot reads as the fleet pass wrote it, over a fleet whose
    /// defaults include every rule refine's fleet passes used to rewrite
    /// (a non-leaf dependency, a package and a config not on every host,
    /// an incompatible service, inspectah's own repo, a low-confidence
    /// language environment).
    #[test]
    fn fleet_load_changes_no_disposition() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hosts = vec![
            fleet_input("web01", dir.path(), &[], |h| {
                h.dir("/etc/app")
                    .file("/etc/app/app.conf", "workers=4\n")
                    .package("nginx")
            }),
            fleet_input("web02", dir.path(), &[], |h| h),
        ];
        let aggregate = aggregate_tarball(hosts, dir.path());
        let Some(Member::File { bytes, .. }) = members(&aggregate).remove(SNAPSHOT) else {
            panic!("{SNAPSHOT} is in the aggregate tarball")
        };
        let written: serde_json::Value = serde_json::from_slice(&bytes).expect("parses");
        let session = open(&aggregate);
        let opened = serde_json::to_value(session.snapshot()).expect("serializes");
        let differences = json_differences(Some(&written), Some(&opened), String::new());
        assert!(
            differences.is_empty(),
            "opening the fleet changed its snapshot:\n{}",
            differences.join("\n")
        );
    }

    /// Pack `tree` as `<dir>/<name>.tar.gz` under the root `<name>`, as
    /// both writers pack.
    fn pack(tree: &Path, dir: &Path, name: &str) -> PathBuf {
        let tarball = dir.join(format!("{name}.tar.gz"));
        render::tarball::create_tarball(
            tree,
            &tarball,
            name,
            &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        )
        .expect("pack");
        tarball
    }

    /// An empty directory the manifest does not list is a member, and
    /// fails parity on the side that has it; an empty directory under a
    /// compared directory is compared like a file.
    #[test]
    fn an_unlisted_or_unmatched_directory_fails_parity() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path().join("base");
        std::fs::create_dir_all(base.join("config/etc")).expect("tree");
        std::fs::write(base.join("config/etc/a.conf"), "a\n").expect("file");
        let plain = members(&pack(&base, dir.path(), "plain"));

        let extra = dir.path().join("extra");
        std::fs::create_dir_all(extra.join("config/etc")).expect("tree");
        std::fs::write(extra.join("config/etc/a.conf"), "a\n").expect("file");
        std::fs::create_dir_all(extra.join("stray")).expect("unlisted dir");
        std::fs::create_dir_all(extra.join("config/empty")).expect("compared dir");
        let stray = members(&pack(&extra, dir.path(), "stray"));

        let found = manifest_differences(&plain, &stray);
        for path in ["stray", "config/empty"] {
            assert!(
                found.iter().any(|d| d.starts_with(&format!("{path}:"))),
                "{path} is reported: {found:?}"
            );
        }
    }

    /// An entry outside the single archive root fails the read.
    #[test]
    #[should_panic(expected = "outside the archive root")]
    fn an_entry_outside_the_root_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tarball = dir.path().join("host.tar.gz");
        let file = std::fs::File::create(&tarball).expect("create");
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            file,
            flate2::Compression::default(),
        ));
        for path in ["host/Containerfile", "elsewhere/README.md"] {
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_mode(0o644);
            header.set_cksum();
            archive
                .append_data(&mut header, path, &b"x"[..])
                .expect("append");
        }
        archive
            .into_inner()
            .expect("finish")
            .finish()
            .expect("gzip");
        members(&tarball);
    }

    /// The four package fields § 5.2 lets an upload change.
    const UPLOAD_FIELDS: [&str; 4] = [
        "uploaded",
        "repoless_cached",
        "cache_path",
        "uploaded_version",
    ];

    fn snapshot_value(members: &BTreeMap<String, Member>) -> serde_json::Value {
        let Some(Member::File { bytes, .. }) = members.get(SNAPSHOT) else {
            panic!("{SNAPSHOT} is a file in both tarballs")
        };
        serde_json::from_slice(bytes).expect("the snapshot parses")
    }

    /// The `packages_added` entry for `name`.
    fn package_mut<'a>(snap: &'a mut serde_json::Value, name: &str) -> &'a mut serde_json::Value {
        snap["rpm"]["packages_added"]
            .as_array_mut()
            .expect("packages_added")
            .iter_mut()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("{name} is in the snapshot"))
    }

    /// The only form `package`'s repo-less block may take in the scan
    /// tarball: no repo source and no cached RPM, so a manual step that
    /// names no file.
    fn scan_block(name: &str) -> Vec<String> {
        vec![
            format!("# MANUAL: {name} (no repo source, RPM not in cache)\n"),
            "# Provide the RPM via the refine UI upload, add a repo, or uncomment:\n".into(),
            format!("# RUN dnf install {name}\n"),
        ]
    }

    /// The only form the same block may take in the export once an upload
    /// is recorded and the package is still excluded: the upload's
    /// provenance and the step to include it, naming no file.
    fn excluded_upload_block(name: &str, arch: &str) -> Vec<String> {
        vec![
            format!("# Repo-less package: {name} (uploaded RPM, no repository provenance)\n"),
            "# WARNING: This package has no upstream repo and no GPG verification.\n".into(),
            format!(
                "# Not included: include {name}.{arch} in refine to install it from the upload.\n"
            ),
        ]
    }

    /// Where `block` occurs in `lines`, line for line. `None` unless it
    /// occurs exactly once.
    fn exact_block(lines: &[&str], block: &[String]) -> Option<usize> {
        let found: Vec<usize> = (0..=lines.len().saturating_sub(block.len()))
            .filter(|&i| {
                lines[i..i + block.len()]
                    .iter()
                    .zip(block)
                    .all(|(l, b)| *l == b.as_str())
            })
            .collect();
        (found.len() == 1).then(|| found[0])
    }

    /// Every way `export` differs from `scan` beyond § 5.2's exception for
    /// one upload of `package`, which the operator has not included:
    /// - the export's snapshot, with only the package's four upload fields
    ///   set back to the scan's (a field the scan lacks removed), equals the
    ///   scan's as a whole value;
    /// - the Containerfile holds the package's block exactly once in each
    ///   permitted form (the scan's manual step, the export's not-included
    ///   upload), at the same line, and with those lines taken out the two
    ///   are byte-identical, so order and multiplicity hold everywhere and
    ///   nothing else can ride inside the block;
    /// - every other member is byte-identical.
    ///
    /// Also fails when the upload left `uploaded` unchanged.
    pub(super) fn upload_exception_differences(
        scan: &BTreeMap<String, Member>,
        export: &BTreeMap<String, Member>,
        package: &str,
    ) -> Vec<String> {
        let mut out = Vec::new();
        let mut scan_snap = snapshot_value(scan);
        let mut export_snap = snapshot_value(export);
        let scan_pkg = package_mut(&mut scan_snap, package).clone();
        let export_pkg = package_mut(&mut export_snap, package);
        if export_pkg.get("uploaded") == scan_pkg.get("uploaded") {
            out.push(format!("{package}: the upload is not recorded"));
        }
        let fields = export_pkg.as_object_mut().expect("a package object");
        for field in UPLOAD_FIELDS {
            match scan_pkg.get(field) {
                Some(value) => fields.insert(field.to_owned(), value.clone()),
                None => fields.remove(field),
            };
        }
        if export_snap != scan_snap {
            out.push(format!(
                "{SNAPSHOT}: differs outside § 5.2's four fields:\n{}",
                json_differences(Some(&scan_snap), Some(&export_snap), String::new()).join("\n")
            ));
        }
        let text = |m: &BTreeMap<String, Member>| match m.get("Containerfile") {
            Some(Member::File { bytes, .. }) => String::from_utf8(bytes.clone()).expect("utf-8"),
            other => panic!("the Containerfile is a file: {other:?}"),
        };
        let (scan_text, export_text) = (text(scan), text(export));
        let scan_lines: Vec<&str> = scan_text.split_inclusive('\n').collect();
        let export_lines: Vec<&str> = export_text.split_inclusive('\n').collect();
        // The permitted block, matched exactly on each side, at the same
        // line; everything else byte-identical. A line added inside the
        // block's span, or the block in any other form, is a difference.
        let arch = scan_pkg["arch"].as_str().expect("the package's arch");
        let (expected_scan, expected_export) =
            (scan_block(package), excluded_upload_block(package, arch));
        match (
            exact_block(&scan_lines, &expected_scan),
            exact_block(&export_lines, &expected_export),
        ) {
            (Some(at), Some(eat)) => {
                let without = |lines: &[&str], len: usize| {
                    let mut kept = lines[..at].to_vec();
                    kept.extend_from_slice(&lines[at + len..]);
                    kept.concat()
                };
                if at != eat
                    || without(&scan_lines, expected_scan.len())
                        != without(&export_lines, expected_export.len())
                {
                    out.push(format!(
                        "Containerfile: differs outside {package}'s permitted block \
                         (scan line {at}, export line {eat})"
                    ));
                }
            }
            (s, e) => out.push(format!(
                "Containerfile: {package}'s block is not exactly the permitted form once \
                 (scan {s:?}, export {e:?})"
            )),
        }
        let mut same_containerfile = export.clone();
        same_containerfile.insert("Containerfile".into(), scan["Containerfile"].clone());
        out.extend(
            manifest_differences(scan, &same_containerfile)
                .into_iter()
                .filter(|d| !d.starts_with(SNAPSHOT)),
        );
        out
    }

    /// The defaults scan's tarball members, and those of its export after
    /// one upload of [`UPLOADED_REPOLESS`] is recorded through the real
    /// matcher and `set_uploaded`, with nothing else done.
    fn upload_case() -> (BTreeMap<String, Member>, BTreeMap<String, Member>) {
        upload_case_including(false)
    }

    /// [`upload_case`], with the uploaded package also included (with the
    /// acknowledgement its `warn` reason asks for) when `include` is set.
    fn upload_case_including(
        include: bool,
    ) -> (BTreeMap<String, Member>, BTreeMap<String, Member>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut snap, _cache) = defaults_scan();
        let empty_root = tempfile::tempdir().expect("host root");
        let exec = inspectah_collect::executor::mock::MockExecutor::new();
        let scan = scan_tarball(&mut snap, empty_root.path(), &exec, dir.path());

        let mut session = open(&scan);
        session.set_upload_dir(dir.path().join("uploads"));
        session.ensure_upload_dir().expect("the upload directory");
        let staged = session
            .upload_dir_canon()
            .expect("prepared")
            .join(UPLOADED_RPM);
        let rpm = inspectah_core::test_support::rpm::TestRpm::new(
            UPLOADED_REPOLESS,
            "1.0",
            "1.el9",
            "x86_64",
        );
        assert_eq!(rpm.filename(), UPLOADED_RPM);
        std::fs::write(&staged, rpm.bytes()).expect("the upload");
        let matched = session
            .match_uploaded_rpm(UPLOADED_RPM, &rpm.identity())
            .expect("the header agrees with the filename")
            .expect("the upload matches the repo-less package");
        assert_eq!(matched.canonical(), format!("{UPLOADED_REPOLESS}.x86_64"));
        session.set_uploaded(
            &matched.name,
            &matched.arch,
            staged,
            matched.uploaded_version.clone(),
        );
        if include {
            session
                .apply(inspectah_refine::types::RefinementOp::SetInclude {
                    item_id: inspectah_refine::types::ItemId::Package {
                        name: UPLOADED_REPOLESS.into(),
                        arch: "x86_64".into(),
                    },
                    include: true,
                    acknowledged: true,
                })
                .expect("the include applies");
        }
        let export = export_untouched(&session, dir.path());
        (members(&scan), members(&export))
    }

    /// Every `repoless-packages/<file>` a Containerfile line names, active
    /// or commented out.
    fn named_repoless_files(members: &BTreeMap<String, Member>) -> BTreeSet<String> {
        let Some(Member::File { bytes, .. }) = members.get("Containerfile") else {
            panic!("the Containerfile is a file")
        };
        String::from_utf8_lossy(bytes)
            .split(|c: char| c.is_whitespace())
            .filter_map(|word| word.strip_prefix("repoless-packages/"))
            .filter(|file| !file.is_empty())
            .map(|file| format!("repoless-packages/{file}"))
            .collect()
    }

    /// Each named file the archive does not hold as a regular file.
    fn missing_repoless_files(members: &BTreeMap<String, Member>) -> Vec<String> {
        named_repoless_files(members)
            .into_iter()
            .filter(|path| !matches!(members.get(path), Some(Member::File { .. })))
            .collect()
    }

    /// Every `repoless-packages/` file a Containerfile names, commented or
    /// not, is in the same archive: a cached RPM in the scan tarball and
    /// its untouched export (excluded, commented), an upload recorded on an
    /// excluded package, and the same upload once the package is included
    /// (an active `COPY`). Each case also names at least one file, or
    /// holds none it could name, so none passes empty.
    #[test]
    fn every_named_repoless_rpm_is_in_the_archive() {
        let (scan, excluded_upload) = upload_case_including(false);
        let (_, included_upload) = upload_case_including(true);
        let dir = tempfile::tempdir().expect("tempdir");
        let scan_path = dir.path().join("host-inspectah.tar.gz");
        // The untouched export of the same scan.
        let (mut snap, _cache) = defaults_scan();
        let empty_root = tempfile::tempdir().expect("host root");
        let exec = inspectah_collect::executor::mock::MockExecutor::new();
        let scanned = scan_tarball(&mut snap, empty_root.path(), &exec, dir.path());
        assert_eq!(scanned, scan_path);
        let untouched = members(&export_untouched(&open(&scanned), dir.path()));

        let cached = format!("repoless-packages/{CACHED_RPM}");
        let uploaded = format!("repoless-packages/{UPLOADED_RPM}");
        assert!(
            named_repoless_files(&scan).contains(&cached),
            "the scan names the cached RPM"
        );
        assert!(named_repoless_files(&untouched).contains(&cached));
        assert!(
            named_repoless_files(&included_upload).contains(&uploaded),
            "an included upload is copied by name"
        );
        for (case, members) in [
            ("scan tarball", &scan),
            ("untouched export", &untouched),
            ("excluded upload", &excluded_upload),
            ("included upload", &included_upload),
        ] {
            let missing = missing_repoless_files(members);
            assert!(
                missing.is_empty(),
                "{case}: the Containerfile names files the archive lacks: {missing:?}"
            );
        }
    }

    /// § 12.2 and § 5.2: recording one upload in refine changes the
    /// export only by § 5.2's list. No disposition moves, so the package
    /// stays excluded: the snapshot differs only in its four upload fields,
    /// the Containerfile only in the package's own commented block, which
    /// now says it was uploaded and is not included and names no file,
    /// and no RPM is staged for it.
    #[test]
    fn upload_differs_only_by_section_5_2_list() {
        let (scan, export) = upload_case();
        let differences = upload_exception_differences(&scan, &export, UPLOADED_REPOLESS);
        assert!(differences.is_empty(), "{}", differences.join("\n"));
        let rpm = format!("repoless-packages/{UPLOADED_RPM}");
        assert!(!scan.contains_key(&rpm) && !export.contains_key(&rpm));
        let Member::File { bytes, .. } = &export["Containerfile"] else {
            panic!("the Containerfile is a file")
        };
        let text = String::from_utf8_lossy(bytes);
        assert!(
            text.contains(&format!(
                "# Repo-less package: {UPLOADED_REPOLESS} (uploaded RPM, no repository provenance)"
            )) && text.contains(&format!(
                "# Not included: include {UPLOADED_REPOLESS}.x86_64 in refine to install it from the upload."
            )),
            "the upload changed the package's block, the case under test:\n{text}"
        );
        assert!(
            !text.contains(&rpm),
            "an excluded upload's block names no file the export lacks:\n{text}"
        );
    }

    /// The upload comparison is lossless: a Containerfile with two
    /// instructions swapped, one repeated, or an unrelated active
    /// instruction added inside the uploaded package's block, and a
    /// snapshot with one
    /// null-valued field removed outside the package's upload fields, each
    /// fail it.
    #[test]
    fn upload_exception_refuses_reordering_repetition_and_a_dropped_null() {
        let (scan, export) = upload_case();
        assert!(upload_exception_differences(&scan, &export, UPLOADED_REPOLESS).is_empty());

        let containerfile = |m: &BTreeMap<String, Member>| match &m["Containerfile"] {
            Member::File { mode, bytes } => {
                (*mode, String::from_utf8(bytes.clone()).expect("utf-8"))
            }
            other => panic!("the Containerfile is a file: {other:?}"),
        };
        let (mode, text) = containerfile(&export);
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        // Two adjacent, different package names of the install
        // instruction, outside the uploaded package's block.
        let at = (0..lines.len() - 1)
            .find(|&i| {
                lines[i].starts_with("    ")
                    && lines[i + 1].starts_with("    ")
                    && lines[i] != lines[i + 1]
            })
            .expect("two adjacent, different instruction lines to swap");
        let with = |lines: Vec<&str>| {
            let mut changed = export.clone();
            changed.insert(
                "Containerfile".into(),
                Member::File {
                    mode,
                    bytes: lines.concat().into_bytes(),
                },
            );
            changed
        };
        let mut swapped = lines.clone();
        swapped.swap(at, at + 1);
        let mut repeated = lines.clone();
        repeated.insert(at, lines[at]);
        // An unrelated active instruction placed inside the uploaded
        // package's block, after its last line and before the next header.
        let block_end = (lines
            .iter()
            .position(|l| l.starts_with(&format!("# Repo-less package: {UPLOADED_REPOLESS} ")))
            .expect("the uploaded package's block")..lines.len())
            .find(|&i| lines[i].starts_with("# Not included: "))
            .expect("the block's last line")
            + 1;
        let mut smuggled = lines.clone();
        smuggled.insert(block_end, "RUN dnf install -y unrelated-package\n");
        for (case, changed) in [
            ("swapped", with(swapped)),
            ("repeated", with(repeated)),
            ("smuggled into the block", with(smuggled)),
        ] {
            assert!(
                !upload_exception_differences(&scan, &changed, UPLOADED_REPOLESS).is_empty(),
                "a {case} instruction passed"
            );
        }

        // The first null-valued object member outside the package's four
        // upload fields, removed.
        fn null_member(value: &serde_json::Value, at: &mut Vec<String>) -> bool {
            match value {
                serde_json::Value::Object(map) => map.iter().any(|(k, v)| {
                    at.push(k.clone());
                    if (v.is_null() && !UPLOAD_FIELDS.contains(&k.as_str())) || null_member(v, at) {
                        return true;
                    }
                    at.pop();
                    false
                }),
                serde_json::Value::Array(items) => items.iter().enumerate().any(|(i, v)| {
                    at.push(i.to_string());
                    if null_member(v, at) {
                        return true;
                    }
                    at.pop();
                    false
                }),
                _ => false,
            }
        }
        let mut snap = snapshot_value(&export);
        let mut path = Vec::new();
        assert!(
            null_member(&snap, &mut path),
            "the snapshot holds a null-valued member"
        );
        let (field, parents) = path.split_last().expect("a member path");
        let parent = parents.iter().fold(&mut snap, |v, k| match v {
            serde_json::Value::Array(a) => &mut a[k.parse::<usize>().expect("an index")],
            other => &mut other[k.as_str()],
        });
        parent.as_object_mut().expect("an object").remove(field);
        let mut dropped = export.clone();
        dropped.insert(
            SNAPSHOT.into(),
            Member::File {
                mode: 0o644,
                bytes: serde_json::to_vec(&snap).expect("serializes"),
            },
        );
        assert!(
            !upload_exception_differences(&scan, &dropped, UPLOADED_REPOLESS).is_empty(),
            "removing the null member /{} passed",
            path.join("/")
        );
    }
}

/// Helper: Create a source tarball with the given directory structure.
/// Each entry is a (path, content) tuple. Paths should NOT have leading slashes.
/// The tarball includes a top-level directory prefix (like "hostname-inspectah/")
/// to match the format produced by the scan command.
fn create_source_tarball(
    tarball_path: &Path,
    entries: Vec<(&str, &str)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let file = std::fs::File::create(tarball_path)?;
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut archive = tar::Builder::new(encoder);

    // Add a top-level directory prefix to match real tarball format
    let prefix = "test-host-inspectah";

    // The reader needs a snapshot member to accept the source.
    let snapshot = [("inspection-snapshot.json", "{}")];
    for (path, content) in snapshot.into_iter().chain(entries) {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        // Prepend the prefix directory
        let full_path = format!("{}/{}", prefix, path);
        archive.append_data(&mut header, &full_path, content.as_bytes())?;
    }

    archive.into_inner()?.finish()?;
    Ok(())
}

/// Helper: Extract all file paths from a tarball (excluding directories).
/// Strips the tarball prefix directory.
fn tarball_file_set(tarball_path: &Path) -> BTreeSet<String> {
    let file = std::fs::File::open(tarball_path).unwrap();
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    let stem = tarball_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let prefix = stem
        .strip_suffix(".tar.gz")
        .or_else(|| stem.strip_suffix(".tgz"))
        .unwrap_or(&stem);
    let prefix_slash = format!("{prefix}/");

    let mut files = BTreeSet::new();
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        if entry.header().entry_type() == tar::EntryType::Regular {
            let raw = entry.path().unwrap().to_string_lossy().to_string();
            let stripped = raw.strip_prefix(&prefix_slash).unwrap_or(&raw).to_string();
            files.insert(stripped);
        }
    }
    files
}

/// Helper: Extract Containerfile content from export tarball.
fn extract_containerfile(tarball_path: &Path) -> String {
    let file = std::fs::File::open(tarball_path).unwrap();
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().to_string();
        if path.ends_with("Containerfile") {
            let mut content = String::new();
            std::io::Read::read_to_string(&mut entry, &mut content).unwrap();
            return content;
        }
    }
    panic!("Containerfile not found in export tarball");
}

/// Helper: Extract all COPY source paths from Containerfile that start with the given prefix.
fn extract_copy_paths(containerfile: &str, prefix: &str) -> Vec<String> {
    containerfile
        .lines()
        .filter_map(|line| {
            // Match "COPY <prefix>/path dest" or "COPY <prefix>/path/ dest/"
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("COPY ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if let Some(src) = parts.first()
                    && src.starts_with(prefix)
                {
                    return Some(src.to_string());
                }
            }
            None
        })
        .collect()
}

#[test]
fn containerfile_unmanaged_copy_paths_match_export_layout() {
    // Build a snapshot with unmanaged files (include: true).
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        withheld: Vec::new(),
        items: vec![
            UnmanagedFile {
                path: "/opt/splunk/bin/splunkd".into(),
                size: 1024 * 1024,
                file_type: FileType::ElfBinary,
                disposition: Disposition::included(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/opt/splunk/bin/btool".into(),
                size: 512 * 1024,
                file_type: FileType::ElfBinary,
                disposition: Disposition::included(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/usr/local/bin/custom-script".into(),
                size: 4096,
                file_type: FileType::Script,
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        usr_entries: Vec::new(),
        total_size: 1024 * 1024 + 512 * 1024 + 4096,
        total_count: 3,
    });
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah 0.8.0".into(),
        config_hash: "abc123".into(),
    });
    snap.baseline = BaselineData {
        image_digest: "sha256:test".into(),
        packages: BTreeMap::new(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };

    // Create a source tarball with those files under unmanaged/.
    let tempdir = tempfile::tempdir().unwrap();
    let source_tarball = tempdir.path().join("source.tar.gz");
    create_source_tarball(
        &source_tarball,
        vec![
            (
                "unmanaged/opt/splunk/bin/splunkd",
                "fake ELF binary content",
            ),
            ("unmanaged/opt/splunk/bin/btool", "fake tool binary"),
            (
                "unmanaged/usr/local/bin/custom-script",
                "#!/bin/bash\necho hello",
            ),
        ],
    )
    .unwrap();

    // Create session and set the source tarball path.
    let mut session = RefineSession::new(snap);
    session.set_tarball_path(source_tarball.clone());

    // Export with the source tarball.
    let export_tarball = tempdir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&export_tarball)
        .unwrap();

    // Extract Containerfile and verify COPY lines.
    let containerfile = extract_containerfile(&export_tarball);
    let copy_paths = extract_copy_paths(&containerfile, "unmanaged/");

    // Verify that COPY lines exist for unmanaged files.
    // The renderer groups by directory, so we expect either individual
    // COPY lines or directory-level COPY lines.
    assert!(
        !copy_paths.is_empty(),
        "Containerfile must contain COPY lines for unmanaged files"
    );

    // Extract all files from the export tarball.
    let export_files = tarball_file_set(&export_tarball);

    // Every COPY source path must exist in the export tarball.
    for copy_path in &copy_paths {
        // Directory COPY lines end with '/' — strip it for file lookups.
        let normalized = copy_path.trim_end_matches('/');

        // For directory COPY, verify at least one file under that prefix exists.
        if copy_path.ends_with('/') {
            assert!(
                export_files.iter().any(|f| f.starts_with(normalized)),
                "COPY {copy_path} exists in Containerfile but no files under {normalized}/ in export"
            );
        } else {
            // For file COPY, verify the exact file exists.
            assert!(
                export_files.contains(normalized),
                "COPY {copy_path} exists in Containerfile but file {normalized} not in export"
            );
        }
    }

    // Verify that specific expected files are present.
    assert!(
        export_files.contains("unmanaged/opt/splunk/bin/splunkd")
            || export_files
                .iter()
                .any(|f| f.starts_with("unmanaged/opt/splunk/bin/")),
        "export must contain unmanaged/opt/splunk/bin/splunkd or directory"
    );
}

#[test]
fn containerfile_repoless_copy_paths_match_export_layout() {
    // Build a snapshot with a repoless RPM (disposition: Disposition::included(), cached: true).
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "custom-tool".into(),
            version: "1.2.3".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: String::new(),
            disposition: Disposition::included(),
            repoless_cached: true,
            repoless_annotation: "No repo source: cached RPM bundled".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah 0.8.0".into(),
        config_hash: "abc123".into(),
    });
    snap.baseline = BaselineData {
        image_digest: "sha256:test".into(),
        packages: BTreeMap::new(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };

    // Create a source tarball with the RPM under repoless-packages/.
    let tempdir = tempfile::tempdir().unwrap();
    let source_tarball = tempdir.path().join("source.tar.gz");
    let rpm_filename = "custom-tool-1.2.3-1.el9.x86_64.rpm";
    create_source_tarball(
        &source_tarball,
        vec![(
            &format!("repoless-packages/{rpm_filename}"),
            "fake RPM binary content",
        )],
    )
    .unwrap();

    // Create session and set the source tarball path.
    let mut session = RefineSession::new(snap);
    session.set_tarball_path(source_tarball.clone());

    // Repoless packages are pre-excluded by the classifier (Task 9).
    // Explicitly include it to test the active COPY rendering.
    session
        .apply(inspectah_refine::types::RefinementOp::SetInclude {
            item_id: inspectah_refine::types::ItemId::Package {
                name: "custom-tool".into(),
                arch: "x86_64".into(),
            },
            include: true,
            acknowledged: false,
        })
        .unwrap();

    // Export with the source tarball.
    let export_tarball = tempdir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&export_tarball)
        .unwrap();

    // Extract Containerfile and verify COPY lines.
    let containerfile = extract_containerfile(&export_tarball);

    let copy_paths = extract_copy_paths(&containerfile, "repoless-packages/");

    // Verify that COPY lines exist for repoless packages.
    // After explicit inclusion, repoless packages should render active COPY lines.
    assert!(
        !copy_paths.is_empty(),
        "Containerfile must contain active COPY lines for explicitly-included repoless packages"
    );

    // Extract all files from the export tarball.
    let export_files = tarball_file_set(&export_tarball);

    // Every COPY source path must exist in the export tarball.
    for copy_path in &copy_paths {
        let normalized = copy_path.trim_end_matches('/');
        assert!(
            export_files.contains(normalized),
            "COPY {copy_path} exists in Containerfile but file {normalized} not in export"
        );
    }

    // Verify that the specific RPM file is present.
    assert!(
        export_files.contains(&format!("repoless-packages/{rpm_filename}")),
        "export must contain repoless-packages/{rpm_filename}"
    );
}

/// An excluded unmanaged file is in neither the Containerfile nor the
/// export. An excluded cached repo-less RPM has no active `COPY`, and is
/// carried as the scan staged it (§ 12.2), so the export can be refined
/// again and include it.
#[test]
fn excluded_items_have_no_copy_and_only_the_cached_rpm_is_carried() {
    // Build a snapshot with an unmanaged file (include: false) and
    // a repoless RPM (include: false).
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        withheld: Vec::new(),
        items: vec![UnmanagedFile {
            path: "/opt/excluded/binary".into(),
            size: 1024,
            file_type: FileType::ElfBinary,
            disposition: Disposition::excluded(), // Excluded
            ..Default::default()
        }],
        usr_entries: Vec::new(),
        total_size: 1024,
        total_count: 1,
    });
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "excluded-tool".into(),
            version: "2.0".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: String::new(),
            disposition: Disposition::excluded(), // Excluded
            repoless_cached: true,
            repoless_annotation: "No repo source: cached RPM bundled".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah 0.8.0".into(),
        config_hash: "abc123".into(),
    });
    snap.baseline = BaselineData {
        image_digest: "sha256:test".into(),
        packages: BTreeMap::new(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };

    // Create a source tarball with these items (even though they're excluded).
    let tempdir = tempfile::tempdir().unwrap();
    let source_tarball = tempdir.path().join("source.tar.gz");
    create_source_tarball(
        &source_tarball,
        vec![
            ("unmanaged/opt/excluded/binary", "fake binary content"),
            (
                "repoless-packages/excluded-tool-2.0-1.el9.x86_64.rpm",
                "fake RPM content",
            ),
        ],
    )
    .unwrap();

    // Create session and set the source tarball path.
    let mut session = RefineSession::new(snap);
    session.set_tarball_path(source_tarball.clone());

    // Export with the source tarball.
    let export_tarball = tempdir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&export_tarball)
        .unwrap();

    // Extract Containerfile.
    let containerfile = extract_containerfile(&export_tarball);

    // Assert: no active COPY lines reference these excluded items.
    // Pre-excluded repoless packages may appear as commented-out COPY lines,
    // but unmanaged files should not appear at all when include=false.
    assert!(
        !containerfile.contains("COPY unmanaged/opt/excluded/binary"),
        "excluded unmanaged file must not have active COPY line in Containerfile"
    );

    // Extract all files from the export tarball.
    let export_files = tarball_file_set(&export_tarball);

    // Assert: excluded items are not present in the export directory.
    assert!(
        !export_files.contains("unmanaged/opt/excluded/binary"),
        "excluded unmanaged file must not be in export tarball"
    );
    assert!(
        !containerfile
            .lines()
            .any(|l| l.starts_with("COPY") && l.contains("excluded-tool")),
        "an excluded repo-less RPM has no active COPY line"
    );
    assert!(
        export_files.contains("repoless-packages/excluded-tool-2.0-1.el9.x86_64.rpm"),
        "the scan's cached RPM is carried, as the scan tarball holds it"
    );

    // No unmanaged file is in the export when every one is excluded.
    assert!(
        !export_files.iter().any(|f| f.starts_with("unmanaged/")),
        "export must not contain any unmanaged/ files when all are excluded"
    );
}

/// § 7 parity for the accounts carried tmpfiles.d fragments name: a
/// session imported from a bare snapshot, with no source tarball and so
/// no unmanaged payloads, plans the same accounts as the CLI export,
/// because the scan recorded each fragment's names in the snapshot.
#[test]
fn bare_snapshot_session_plans_fragment_accounts() {
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::ownership::{
        AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership,
        OwnershipSection, PathRecord, TmpfilesLine, UserLookup,
    };
    use inspectah_pipeline::render::ownership::{AccountPlan, OwnershipPlan};

    const FRAGMENT: &str = "/usr/local/lib/tmpfiles.d/appsvc.conf";
    let name = |s: &str| AccountName::parse(s).expect("valid name");
    let root = || AccountRef::Named {
        name: name("root"),
        id: 0,
    };
    let mut ownership = OwnershipSection::default();
    ownership.paths.insert(
        Destination::new(FRAGMENT).expect("path"),
        PathRecord::File {
            host: Ownership::Recorded {
                owner: root(),
                group: root(),
                mode: Mode::new(0o644).expect("mode"),
            },
            clamp: None,
        },
    );
    ownership.users.insert(
        name("appsvc"),
        UserLookup::Found(HostUser {
            uid: 985,
            primary_group: AccountRef::Named {
                name: name("appgrp"),
                id: 990,
            },
            home: "/var/lib/appsvc".into(),
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    ownership.groups.insert(
        name("appgrp"),
        GroupLookup::Found(HostGroup {
            gid: 990,
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    ownership.tmpfiles_accounts.insert(
        Destination::new(FRAGMENT).expect("path"),
        vec![TmpfilesLine {
            path: "/run/appsvc".into(),
            user: Some(name("appsvc")),
            group: Some(name("appgrp")),
            refused_user: None,
            refused_group: None,
        }],
    );
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items: vec![UnmanagedFile {
            path: FRAGMENT.into(),
            file_type: FileType::Config,
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.ownership = Some(ownership);
    crate::own_base::give_own_base(&mut snap);

    let cli = OwnershipPlan::from_snapshot(&snap, &Default::default());
    let text = snap.to_validated_json().expect("serializes");
    let imported = InspectionSnapshot::load(&text).expect("loads");
    let session = RefineSession::new(imported);
    assert!(session.source_tarball_path().is_none());
    let refine = OwnershipPlan::from_snapshot(&session.snapshot_projected(), &Default::default());

    let mut declared: Vec<&str> = cli
        .accounts()
        .iter()
        .filter(|(_, plan)| matches!(plan, AccountPlan::Declare { .. }))
        .map(|((_, name), _)| name.as_str())
        .collect();
    declared.sort_unstable();
    assert_eq!(declared, vec!["appgrp", "appsvc"]);
    assert_eq!(refine, cli);
}

// ── Carried-file ownership through a refine session (§ 7) ────────────

mod ownership {
    use super::*;
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::config::{
        ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
    };
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::network::{FirewallZone, NetworkSection};
    use inspectah_core::types::ownership::{
        AccountRef, AccountSource, ClampReason, GroupLookup, HostGroup, Mode, ModeClamp, Ownership,
        OwnershipSection, PathRecord,
    };
    use inspectah_core::types::rpm::RepoFile;
    use inspectah_core::types::units::{SystemdDropIn, UnitSection};
    use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
    use inspectah_pipeline::export_warning::ExportWarningKind;
    use inspectah_pipeline::render;
    use inspectah_refine::types::{ItemId, RefinementOp};
    use std::collections::BTreeMap;

    const PRIVATE: &str = "/etc/app/private.conf";
    const SHARED: &str = "/etc/app/shared.conf";
    const WIDE: &str = "/etc/app/wide.conf";
    const REPO: &str = "/etc/yum.repos.d/site.repo";
    const GPG_KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-site";
    const ZONE: &str = "/etc/firewalld/zones/public.xml";
    const DROP_IN: &str = "/etc/systemd/system/sshd.service.d/override.conf";
    const UNMANAGED: &str = "/opt/app/app.ini";
    /// A system group the host resolves, which `sysusers/` declares.
    const APP_GROUP: (&str, u32) = ("appgrp", 990);

    fn name(s: &str) -> AccountName {
        AccountName::parse(s).expect("valid name")
    }

    fn root() -> AccountRef {
        AccountRef::Named {
            name: name("root"),
            id: 0,
        }
    }

    fn app_group() -> AccountRef {
        AccountRef::Named {
            name: name(APP_GROUP.0),
            id: APP_GROUP.1,
        }
    }

    fn record(group: AccountRef, mode: u16, clamp: Option<ModeClamp>) -> PathRecord {
        PathRecord::File {
            host: Ownership::Recorded {
                owner: root(),
                group,
                mode: Mode::new(mode).expect("mode"),
            },
            clamp,
        }
    }

    fn config(path: &str) -> ConfigFileEntry {
        ConfigFileEntry {
            path: path.into(),
            kind: ConfigFileKind::Unowned,
            category: ConfigCategory::Other,
            content: format!("# {path}\n"),
            disposition: Disposition::included(),
            ..Default::default()
        }
    }

    /// Carried config files at `0600` and `0640`, a world-writable one the
    /// scan clamped, a repo file, a GPG key, a firewall zone, a drop-in and
    /// an unmanaged file, each with its record in `ownership.paths`, and a
    /// users section at the scan's delivery value.
    fn scanned() -> InspectionSnapshot {
        let mut ownership = OwnershipSection::default();
        let clamp = ModeClamp {
            mode: Mode::new(0o664).expect("mode"),
            reason: ClampReason::WorldWritableUnderEtc,
        };
        for (path, record) in [
            (PRIVATE, record(root(), 0o600, None)),
            (SHARED, record(app_group(), 0o640, None)),
            (WIDE, record(root(), 0o666, Some(clamp))),
            (REPO, record(root(), 0o644, None)),
            (GPG_KEY, record(root(), 0o644, None)),
            (ZONE, record(root(), 0o640, None)),
            (DROP_IN, record(root(), 0o600, None)),
            (UNMANAGED, record(app_group(), 0o640, None)),
        ] {
            ownership
                .paths
                .insert(Destination::new(path).expect("path"), record);
        }
        ownership.groups.insert(
            name(APP_GROUP.0),
            GroupLookup::Found(HostGroup {
                gid: APP_GROUP.1,
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );

        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            files: [PRIVATE, SHARED, WIDE].into_iter().map(config).collect(),
            ..Default::default()
        });
        snap.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: REPO.into(),
                content: format!(
                    "[site]\nname=Site\nbaseurl=https://repo.example.com/\nenabled=1\ngpgcheck=1\ngpgkey=file://{GPG_KEY}\n"
                ),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            gpg_keys: vec![RepoFile {
                path: GPG_KEY.into(),
                content: "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nmQENBF\n-----END PGP PUBLIC KEY BLOCK-----\n"
                    .into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.network = Some(NetworkSection {
            firewall_zones: vec![FirewallZone {
                path: ZONE.into(),
                name: "public".into(),
                content: "<zone/>\n".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "sshd.service".into(),
                path: DROP_IN.into(),
                content: "[Service]\nNice=5\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: UNMANAGED.into(),
                file_type: FileType::Config,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.users_groups = Some(UserGroupSection::default());
        snap.ownership = Some(ownership);
        crate::own_base::with_own_base(snap)
    }

    /// The snapshot as a refine session imports it: through its JSON.
    fn imported(snap: &InspectionSnapshot) -> RefineSession {
        let text = snap.to_validated_json().expect("serializes");
        RefineSession::new(InspectionSnapshot::load(&text).expect("loads"))
    }

    /// Every regular member of a tarball, by its path under the single
    /// top-level directory, with its mode and content.
    fn members(tarball: &Path) -> BTreeMap<String, (u32, Vec<u8>)> {
        let file = std::fs::File::open(tarball).expect("the tarball opens");
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        let mut out = BTreeMap::new();
        for entry in archive.entries().expect("entries") {
            let mut entry = entry.expect("entry");
            if entry.header().entry_type() != tar::EntryType::Regular {
                continue;
            }
            let raw = entry.path().expect("path").to_string_lossy().to_string();
            let path = raw.split_once('/').map_or(raw.clone(), |(_, p)| p.into());
            let mode = entry.header().mode().expect("mode") & 0o7777;
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read");
            out.insert(path, (mode, bytes));
        }
        out
    }

    fn cli_tarball(snap: &InspectionSnapshot, dir: &Path) -> std::path::PathBuf {
        let staged = dir.join("scan");
        render::render_all(snap, &RenderContext { target: None }, &staged).expect("render");
        let tarball = dir.join("scan.tar.gz");
        render::tarball::create_tarball(
            &staged,
            &tarball,
            "host",
            &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        )
        .expect("pack");
        tarball
    }

    fn refine_tarball(
        session: &RefineSession,
        dir: &Path,
    ) -> (
        std::path::PathBuf,
        Vec<inspectah_pipeline::export_warning::ExportWarning>,
    ) {
        let tarball = dir.join("export.tar.gz");
        let warnings = session
            .export_plan(session.generation())
            .expect("the generation matches")
            .render(&tarball)
            .expect("the export writes");
        (tarball, warnings)
    }

    fn snapshot_json(members: &BTreeMap<String, (u32, Vec<u8>)>) -> serde_json::Value {
        let (_, bytes) = &members["inspection-snapshot.json"];
        serde_json::from_slice(bytes).expect("the snapshot parses")
    }

    fn config_modes(members: &BTreeMap<String, (u32, Vec<u8>)>) -> BTreeMap<String, u32> {
        members
            .iter()
            .filter(|(path, _)| path.starts_with("config/"))
            .map(|(path, (mode, _))| (path.clone(), *mode))
            .collect()
    }

    /// § 10.1 T12, single host: an unedited export of an imported snapshot
    /// equals the CLI tarball in its Containerfile, its staged modes and
    /// its `ownership` section, and § 0's switch is unchanged.
    #[test]
    fn t12_unedited_export_matches_tarball() {
        let snap = scanned();
        let dir = tempfile::tempdir().expect("tempdir");
        let cli = members(&cli_tarball(&snap, dir.path()));
        let (export, _) = refine_tarball(&imported(&snap), dir.path());
        let refine = members(&export);

        let text = |m: &BTreeMap<String, (u32, Vec<u8>)>| {
            String::from_utf8(m["Containerfile"].1.clone()).expect("utf-8")
        };
        assert_eq!(text(&refine), text(&cli), "the Containerfiles differ");
        assert!(
            text(&cli).contains(&format!("chown -h root:{} {SHARED}", APP_GROUP.0)),
            "the fixture's ownership block is the case under test:\n{}",
            text(&cli)
        );

        let modes = config_modes(&cli);
        assert_eq!(modes[&format!("config{PRIVATE}")], 0o600);
        assert_eq!(modes[&format!("config{SHARED}")], 0o640);
        assert_eq!(modes[&format!("config{WIDE}")], 0o664);
        assert_eq!(config_modes(&refine), modes, "the staged modes differ");

        let (cli_snap, refine_snap) = (snapshot_json(&cli), snapshot_json(&refine));
        assert_eq!(refine_snap["ownership"], cli_snap["ownership"]);
        assert!(cli_snap["ownership"]["paths"].as_object().is_some());
        let delivery = |s: &serde_json::Value| s["users_groups"]["local_user_delivery"].clone();
        assert_eq!(delivery(&refine_snap), delivery(&cli_snap));
        assert_eq!(delivery(&cli_snap), "provisioning");
    }

    /// Containerfile simplification spec § 7.5: files carried under a
    /// directory the base holds as a link are staged under `base-links/`
    /// at their recorded modes in both exports, though no `COPY` reads
    /// them and the ownership plan does not carry them.
    #[test]
    fn base_link_files_keep_their_recorded_modes() {
        const LINKED_PRIVATE: &str = "/etc/linked/private.conf";
        const LINKED_SCRIPT: &str = "/etc/linked/run.sh";
        let mut snap = scanned();
        let files = &mut snap.config.as_mut().expect("the config section").files;
        files.push(config(LINKED_PRIVATE));
        files.push(config(LINKED_SCRIPT));
        let ownership = snap.ownership.as_mut().expect("the ownership section");
        for (path, mode) in [(LINKED_PRIVATE, 0o600), (LINKED_SCRIPT, 0o755)] {
            ownership.paths.insert(
                Destination::new(path).expect("path"),
                record(root(), mode, None),
            );
        }
        snap.baseline = BaselineData {
            image_digest: "sha256:test".into(),
            packages: BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: [(
                Destination::new("/etc/linked").expect("path"),
                inspectah_core::baseline::BasePath::DirectoryLink {
                    target: "/usr/share/linked".into(),
                },
            )]
            .into_iter()
            .collect(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        // The base's release, as the scan records it.
        crate::own_base::give_own_base(&mut snap);

        let dir = tempfile::tempdir().expect("tempdir");
        let cli = members(&cli_tarball(&snap, dir.path()));
        let (export, _) = refine_tarball(&imported(&snap), dir.path());
        let refine = members(&export);
        for (label, members) in [("CLI tarball", &cli), ("refine download", &refine)] {
            assert!(
                !members.contains_key(&format!("config{LINKED_PRIVATE}")),
                "{label}: nothing under the link is in config/"
            );
            for (path, mode) in [(LINKED_PRIVATE, 0o600), (LINKED_SCRIPT, 0o755)] {
                let member = format!("base-links{path}");
                let staged = members
                    .get(&member)
                    .unwrap_or_else(|| panic!("{label}: {member} is staged"))
                    .0;
                assert_eq!(
                    staged, mode,
                    "{label}: {member} is mode {staged:o}, recorded {mode:o}"
                );
            }
        }
    }

    /// § 10.1 T16, refine half: a `0600` config file is a `0600` member of
    /// the refine download.
    #[test]
    fn t16_refine_download_keeps_0600() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (export, _) = refine_tarball(&imported(&scanned()), dir.path());
        let members = members(&export);
        assert_eq!(members[&format!("config{PRIVATE}")].0, 0o600);
        assert_eq!(members[&format!("drop-ins{DROP_IN}")].0, 0o600);
    }

    /// § 5.8: the refine download's `x-export-warnings` carries the
    /// ownership notice the plan builds, then the after-deployment text.
    #[test]
    fn export_warnings_carry_the_ownership_notice() {
        let dir = tempfile::tempdir().expect("tempdir");
        let snap = scanned();
        let (_, warnings) = refine_tarball(&imported(&snap), dir.path());
        let plan = inspectah_pipeline::render::ownership::OwnershipPlan::from_snapshot(
            &snap,
            &Default::default(),
        );
        let notice = plan.export_notice().expect("the fixture's plan has notes");
        assert_eq!(notice.kind(), ExportWarningKind::Notice);
        assert_eq!(
            notice.text().expect("a text entry"),
            "Carried file ownership: 1 account declared in sysusers/ because nothing creates it; \
             1 world-writable path narrowed under /etc. See audit-report.md."
        );
        let at = warnings
            .iter()
            .position(|w| *w == notice)
            .unwrap_or_else(|| panic!("the ownership notice is missing: {warnings:?}"));
        assert_eq!(
            warnings.get(at + 1),
            Some(&inspectah_pipeline::render::ownership_notice::after_deployment_notice()),
            "{warnings:?}"
        );
    }

    /// § 7: each config, repository, GPG key, firewall zone, drop-in and
    /// unmanaged row carries the scan's record at its own path, read-only.
    #[test]
    fn ownership_detail_projected() {
        let snap = scanned();
        let session = imported(&snap);
        let recorded = |path: &str| {
            snap.ownership.as_ref().expect("section").paths[&Destination::new(path).expect("path")]
                .clone()
        };

        for path in [PRIVATE, SHARED, WIDE] {
            let row = session
                .view()
                .config_files
                .iter()
                .find(|c| c.entry.path == path)
                .unwrap_or_else(|| panic!("a config row at {path}"));
            assert_eq!(row.ownership, Some(recorded(path)), "config row {path}");
        }
        for path in [REPO, GPG_KEY] {
            let entry = session
                .repo_owned()
                .iter()
                .find(|e| e.destination == path)
                .unwrap_or_else(|| panic!("a repo-owned entry at {path}"));
            assert_eq!(entry.ownership, Some(recorded(path)), "repo-owned {path}");
        }
        let zone = &session.reference().network.firewall_zones[0];
        assert_eq!(zone.ownership, Some(recorded(ZONE)));
        let drop_in = &session.decisions().unit_dropins[0];
        assert_eq!(drop_in.ownership, Some(recorded(DROP_IN)));
        assert_eq!(
            inspectah_refine::projection::row_ownership(&session.snapshot_projected(), UNMANAGED),
            Some(recorded(UNMANAGED))
        );

        // The clamp travels with the host mode, and a path with no record
        // has no detail.
        assert!(matches!(
            recorded(WIDE),
            PathRecord::File { clamp: Some(_), .. }
        ));
        assert_eq!(
            inspectah_refine::projection::row_ownership(&snap, "/etc/app/absent.conf"),
            None
        );
    }

    /// § 7: refine writes no host's `ownership`. An include edit and the
    /// delivery switch leave the session's section byte-equal to the
    /// scan's. A guard: refine's only write to the section is a fleet
    /// path's record following its selected variant (convergence spec
    /// § 6.10, decision 59), which a single host never has.
    #[test]
    fn refine_never_writes_ownership() {
        let mut snap = scanned();
        // The delivery switch takes Image only with a baseline.
        snap.baseline = BaselineData {
            image_digest: "sha256:test".into(),
            packages: BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        // The base's release, as the scan records it.
        crate::own_base::give_own_base(&mut snap);
        let mut session = imported(&snap);
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config {
                    path: SHARED.into(),
                },
                include: false,
                acknowledged: false,
            })
            .expect("the include edit applies");
        session
            .apply(RefinementOp::SetLocalUserDelivery {
                delivery: LocalUserDelivery::Image,
            })
            .expect("the delivery switch applies");

        let json = |s: &InspectionSnapshot| {
            serde_json::to_string(&s.ownership).expect("the section serializes")
        };
        assert_eq!(json(&session.snapshot_projected()), json(&snap));
        assert_eq!(json(session.snapshot()), json(&snap));
    }
}
