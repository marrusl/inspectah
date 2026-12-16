//! The carried-file ownership contract (spec § 10.1), end to end over
//! collector-produced snapshots.
//!
//! Every snapshot here comes from `ownership_support::matrix_snapshots`:
//! the real inspectors over a mock executor, through the scan command's
//! own calls (`collect_shared`, the unmanaged walk, `finish_ownership`),
//! then only the edits refine or a fleet merge make. No ownership section
//! is built by hand. Each export is rendered as `inspectah scan` writes
//! it: the unmanaged payloads bundled from a host root holding them at
//! their host modes, `render_all`, then the tarball.
//!
//! [`ownership_contract_matrix`] is one table with a row per T id. Each
//! row asserts the spec's Expected column on the rendered Containerfile,
//! the tarball's members and modes, the `/var` fragment, the kickstart
//! and blueprint, the reports and the export warnings, and checks the
//! plan only to name which rule placed a path. Every row runs; the test
//! then fails naming each row that did not hold.
//!
//! Rows the matrix does not hold:
//! - T12 (parity) and T16's refine half run in the refine crate's
//!   `ownership_parity_test`, over the same snapshots.
//! - T33 and T34's executed halves are R10, a real-host check.
//! - T17b: the accounts mirror it pruned is gone; `sysusers/` declares
//!   only what nothing else creates (containerfile simplification spec
//!   § 7.3), and `account_plan_test` holds those cases.
//! - T37's "no recorded uid" user: no collector writes a local user
//!   without a uid, and an aggregate's merged `ownership.paths` is
//!   empty (the convergence spec's), so its excluded user's file falls
//!   back as not recorded. Both stay unit tests in `render/ownership.rs`.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use inspectah_core::baseline::BaselinePackageEntry;
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::ownership::{AccountRef, Mode, Ownership, PathRecord};
use inspectah_pipeline::export_warning::ExportWarning;
use inspectah_pipeline::render::ownership::{
    AccountPlan, FallbackCause, FirstLayer, FirstLayerCause, Namespace, NoticeRow, OwnershipPlan,
    PlannedPath, SnapshotScope, Subject, Uncreatable,
};
use inspectah_pipeline::render::ownership_notice::{after_deployment_notice, export_warnings};
use inspectah_pipeline::render::sysusers::SYSUSERS_DIR;
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::render::unmanaged::bundle_unmanaged_files;
use inspectah_pipeline::render::users::DeliveryGap;
use inspectah_pipeline::render::{render_all, users};

#[path = "ownership_support/mod.rs"]
mod ownership_support;

use ownership_support::*;

/// The `/var` fragment the export stages.
const VAR_CONF: &str = "config/usr/lib/tmpfiles.d/migrated-var.conf";
/// The tarball's top-level directory.
const TARBALL_PREFIX: &str = "export";
/// The Containerfile header of the package install.
const PACKAGES_HEADER: &str = "# === Packages (";
/// The Containerfile header of the users block.
const USERS_HEADER: &str = "# === Users and Groups ===";
/// The audit report's notice that a preserved hash is in an image layer.
const HASH_NOTICE: &str = "written into an image layer";
/// One rendered export and everything the rows read from it.
struct Export {
    snap: InspectionSnapshot,
    plan: OwnershipPlan,
    containerfile: String,
    /// Regular members under the top-level directory: mode and bytes.
    members: Members,
    var_conf: String,
    /// `sysusers/`, by file name.
    sysusers: BTreeMap<String, String>,
    verify: String,
    kickstart: String,
    blueprint: String,
    audit: String,
    html: String,
    warnings: Vec<ExportWarning>,
    tarball: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

/// Render `built` as the scan's export path does.
fn export(built: &Built) -> Export {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join(TARBALL_PREFIX);
    let mut snap = built.snapshot.clone();
    if let Some(host) = &built.host {
        let root = host.payload_root();
        let exec = host.executor();
        bundle_unmanaged_files(&mut snap, &out, root.path(), &ScreenedExecutor::new(&exec))
            .expect("bundle");
    }
    render_all(&snap, &RenderContext { target: None }, &out).expect("render");
    let tarball = dir.path().join("export.tar.gz");
    create_tarball(
        &out,
        &tarball,
        TARBALL_PREFIX,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("tarball");
    let read = |name: &str| fs::read_to_string(out.join(name)).unwrap_or_default();
    let plan = OwnershipPlan::from_snapshot(&snap, &Default::default());
    Export {
        containerfile: read("Containerfile"),
        members: members(&tarball),
        var_conf: read(VAR_CONF),
        sysusers: fs::read_dir(out.join(SYSUSERS_DIR))
            .into_iter()
            .flatten()
            .map(|entry| {
                let entry = entry.expect("an entry");
                let text = fs::read_to_string(entry.path()).expect("a sysusers file");
                (entry.file_name().to_string_lossy().into_owned(), text)
            })
            .collect(),
        verify: read("verify-base.sh"),
        kickstart: read("inspectah-users.ks"),
        blueprint: read("inspectah-users.toml"),
        audit: read("audit-report.md"),
        html: read("audit-report.html"),
        warnings: export_warnings(&plan),
        plan,
        snap,
        tarball,
        _dir: dir,
    }
}

impl Export {
    /// The mode of tarball member `path`.
    fn mode(&self, path: &str) -> u32 {
        self.members
            .get(path)
            .unwrap_or_else(|| panic!("no member {path}: {:?}", self.members.keys()))
            .0
    }

    /// The plan's entry for `path`.
    fn planned(&self, path: &str) -> &PlannedPath {
        self.plan
            .paths
            .iter()
            .find(|p| p.path.as_str() == path)
            .unwrap_or_else(|| panic!("{path} is not planned"))
    }

    fn is_planned(&self, path: &str) -> bool {
        self.plan.paths.iter().any(|p| p.path.as_str() == path)
    }

    /// The scan's record for `path`.
    fn record(&self, path: &str) -> &PathRecord {
        let section = self.snap.ownership.as_ref().expect("an ownership section");
        section
            .paths
            .iter()
            .find(|(dest, _)| dest.as_str() == path)
            .map(|(_, record)| record)
            .unwrap_or_else(|| panic!("{path} is not recorded"))
    }

    /// The ownership block's lines: from its header to the next section.
    fn ownership_block(&self) -> Vec<&str> {
        section_lines(&self.containerfile, "# === Ownership ===")
    }

    /// The `owner:group` the ownership block gives `path`: a file's
    /// `chown -h` or a directory's plain `chown`.
    fn chown(&self, path: &str) -> Option<String> {
        self.ownership_commands().into_iter().find_map(|c| {
            let words: Vec<&str> = c.split_whitespace().collect();
            match words.as_slice() {
                ["chown", "-h", pair, last] | ["chown", pair, last] if *last == path => {
                    Some(pair.to_string())
                }
                _ => None,
            }
        })
    }

    /// The mode the ownership block's `chmod` gives `path`.
    fn chmod(&self, path: &str) -> Option<String> {
        self.ownership_commands().into_iter().find_map(|c| {
            let words: Vec<&str> = c.split_whitespace().collect();
            match words.as_slice() {
                ["chmod", mode, last] if *last == path => Some(mode.to_string()),
                _ => None,
            }
        })
    }

    /// The `owner:group` and the mode the install `RUN`'s directory
    /// commands give `path`: `install -d`, or `chown` then `chmod`.
    fn directory_set(&self, path: &str) -> (Option<String>, Option<String>) {
        let tail = self.install_tail();
        let mut set = (None, None);
        for command in tail.split("&&").map(str::trim) {
            let words: Vec<&str> = command.split_whitespace().collect();
            if words.last() != Some(&path) {
                continue;
            }
            match words[0] {
                "install" => {
                    set = (
                        Some(format!("{}:{}", words[3], words[5])),
                        Some(words[7].to_string()),
                    );
                }
                "chown" => set.0 = Some(words[1].to_string()),
                "chmod" => set.1 = Some(words[1].to_string()),
                _ => {}
            }
        }
        set
    }

    /// Whether the ownership block names `path` anywhere: an operand of
    /// `chown`, `chmod` or the link refusal.
    fn block_names(&self, path: &str) -> bool {
        self.ownership_block()
            .iter()
            .any(|l| l.split([' ', ';']).any(|w| w == path))
    }

    /// The audit report's notice rows for `path`.
    fn rows(&self, path: &str) -> Vec<&str> {
        let head = format!("- `{path}`");
        self.audit
            .lines()
            .filter(|l| l.starts_with(&head))
            .collect()
    }

    /// The position of `needle` in the Containerfile.
    fn at(&self, needle: &str) -> usize {
        self.containerfile
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} is not rendered:\n{}", self.containerfile))
    }

    /// The `sysusers/` lines that declare `name` in `namespace`.
    fn declaration(&self, namespace: Namespace, name: &str) -> Vec<&str> {
        let kind = match namespace {
            Namespace::User => "u",
            Namespace::Group => "g",
        };
        self.sysusers
            .values()
            .flat_map(|text| text.lines())
            .filter(|line| {
                let mut fields = line.split_whitespace();
                fields.next() == Some(kind) && fields.next() == Some(name)
            })
            .collect()
    }

    /// Whether any line names `name` as an account to create: a
    /// `sysusers/` line, `groupadd` or `useradd`.
    fn creates(&self, name: &str) -> bool {
        !self.declaration(Namespace::User, name).is_empty()
            || !self.declaration(Namespace::Group, name).is_empty()
            || self.containerfile.lines().any(|l| {
                (l.contains("groupadd") || l.contains("useradd"))
                    && l.split_whitespace().any(|w| w == name)
            })
    }

    /// `verify-base.sh`'s `check_account` lines.
    fn checks(&self) -> Vec<&str> {
        self.verify
            .lines()
            .filter(|l| l.starts_with("check_account "))
            .collect()
    }

    /// The plan for account `name` in `namespace`.
    fn account(&self, namespace: Namespace, name: &str) -> Option<&AccountPlan> {
        self.plan.accounts().get(&(namespace, self::name(name)))
    }
}

/// The lines of the section `header` opens, up to the next blank line
/// that precedes another `# ===` header or the end.
fn section_lines<'a>(text: &'a str, header: &str) -> Vec<&'a str> {
    let Some(start) = text.find(header) else {
        return Vec::new();
    };
    let body = &text[start + header.len()..];
    let end = body.find("\n# === ").unwrap_or(body.len());
    body[..end].lines().collect()
}

fn name(n: &str) -> AccountName {
    AccountName::parse(n).unwrap_or_else(|e| panic!("{n}: {e}"))
}

fn mode(bits: u16) -> Mode {
    Mode::new(bits).expect("a mode")
}

/// The exports, built once: every matrix snapshot, by name.
struct Matrix {
    exports: BTreeMap<&'static str, Export>,
}

impl Matrix {
    fn get(&self, name: &str) -> &Export {
        &self.exports[name]
    }

    fn main(&self) -> &Export {
        self.get("main")
    }

    fn image(&self) -> &Export {
        self.get("main-image")
    }
}

// ── The rows ────────────────────────────────────────────────────────

type Check = fn(&Matrix);

/// One row per T id of spec § 10.1 that the matrix holds.
const ROWS: &[(&str, Check)] = &[
    ("T1", t1),
    ("T2", t2),
    ("T3", t3),
    ("T4", t4),
    ("T5", t5),
    ("T6", t6),
    ("T7", t7),
    ("T8", t8),
    ("T9", t9),
    ("T10", t10),
    ("T11", t11),
    ("T13", t13),
    ("T14", t14),
    ("T15", t15),
    ("T16", t16),
    ("T17", t17),
    ("T17a", t17a),
    ("T18", t18),
    ("T19", t19),
    ("T20", t20),
    ("T21", t21),
    ("T22", t22),
    ("T23", t23),
    ("T24", t24),
    ("T25", t25),
    ("T26", t26),
    ("T27", t27),
    ("T28", t28),
    ("T29", t29),
    ("T30", t30),
    ("T31", t31),
    ("T32", t32),
    ("T33", t33),
    ("T34", t34),
    ("T35", t35),
    ("T36", t36),
    ("T37", t37),
    ("T38", t38),
    ("T39", t39),
    ("T40", t40),
];

/// Spec § 10.1, every row, over collector-produced snapshots.
#[test]
fn ownership_contract_matrix() {
    let matrix = Matrix {
        exports: matrix_snapshots()
            .iter()
            .map(|built| (built.name, export(built)))
            .collect(),
    };
    let failed: Vec<String> = ROWS
        .iter()
        .filter_map(|(id, check)| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(&matrix)))
                .err()
                .map(|panic| {
                    let why = panic
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    format!("{id}: {why}")
                })
        })
        .collect();
    assert!(
        failed.is_empty(),
        "{} rows failed:\n{}",
        failed.len(),
        failed.join("\n\n")
    );
}

/// T1: bind, which the build installs, creates group `named`: nothing
/// declares it; `chown -h root:named`; staged `0640`.
fn t1(m: &Matrix) {
    let e = m.main();
    assert_eq!(
        e.account(Namespace::Group, "named"),
        Some(&AccountPlan::PackageCreates {
            package: "bind".into(),
            file: "named.conf".into(),
        })
    );
    assert!(!e.creates("named"), "{:?}\n{}", e.sysusers, e.containerfile);
    assert_eq!(e.chown("/etc/named.conf").as_deref(), Some("root:named"));
    assert_eq!(e.mode("config/etc/named.conf"), 0o640);
}

/// T2: the system account its package creates, so nothing declares it;
/// the directory made by a plain directory command at the end of the
/// install `RUN`, staged at its mode, and its owner given back by the
/// ownership block after the `COPY`.
fn t2(m: &Matrix) {
    let e = m.main();
    assert!(
        !e.creates("appsvc"),
        "{:?}\n{}",
        e.sysusers,
        e.containerfile
    );
    assert_eq!(e.chown("/etc/appsvc").as_deref(), Some("appsvc:appsvc"));
    assert_eq!(e.chmod("/etc/appsvc"), None);
    assert_eq!(e.staged_dir_mode("config/etc/appsvc"), 0o750);
    // Nothing in the base or the install set creates it: the install
    // `RUN` makes it at its owner and mode.
    assert_eq!(
        e.directory_set("/etc/appsvc"),
        (Some("appsvc:appsvc".into()), Some("00750".into()))
    );
    assert_eq!(
        e.chown("/etc/appsvc/secret.conf").as_deref(),
        Some("appsvc:appsvc")
    );
    assert_eq!(e.mode("config/etc/appsvc/secret.conf"), 0o600);
}

/// T3: a modified RPM config at `0600 root:root` is staged and packed
/// `0600`, with no `chown`.
fn t3(m: &Matrix) {
    let e = m.main();
    assert_eq!(e.mode("config/etc/ssh/sshd_config"), 0o600);
    assert_eq!(e.chown("/etc/ssh/sshd_config"), None);
    assert!(!e.block_names("/etc/ssh/sshd_config"));
}

/// T4: `stat` failing on a file and a directory: `Unknown`; `root:root`
/// `0600` and `0700`, the directory made at `0700` in the install `RUN`
/// and staged so, with no ownership line; rows; never `0644`.
fn t4(m: &Matrix) {
    let e = m.main();
    for path in ["/etc/t4-unread.conf", "/etc/t4-dir"] {
        let host = match e.record(path) {
            PathRecord::File { host, .. } | PathRecord::Directory { host, .. } => host,
            PathRecord::Symlink => panic!("{path} is a link"),
        };
        assert!(
            matches!(host, Ownership::Unknown { .. }),
            "{path}: {host:?}"
        );
        let planned = e.planned(path);
        assert_eq!(planned.owner, Subject::Fallback(FallbackCause::StatFailed));
        assert_eq!(planned.group, Subject::Fallback(FallbackCause::StatFailed));
    }
    // A COPY writes both root:root, the image's owner for each, so the
    // ownership block names neither; the install `RUN` makes the
    // directory at its mode, and staging carries it.
    assert_eq!(e.chown("/etc/t4-unread.conf"), None);
    assert_eq!(e.chown("/etc/t4-dir"), None);
    assert_eq!(e.mode("config/etc/t4-unread.conf"), 0o600);
    assert_eq!(e.chmod("/etc/t4-unread.conf"), None);
    assert_eq!(e.chmod("/etc/t4-dir"), None);
    assert_eq!(
        e.directory_set("/etc/t4-dir"),
        (Some("root:root".into()), Some("00700".into()))
    );
    assert_eq!(e.staged_dir_mode("config/etc/t4-dir"), 0o700);
    let rows = [e.rows("/etc/t4-unread.conf"), e.rows("/etc/t4-dir")];
    assert!(
        rows[0].iter().any(|r| r.contains("`root:root 0600`")),
        "{rows:?}"
    );
    assert!(
        rows[1].iter().any(|r| r.contains("`root:root 0700`")),
        "{rows:?}"
    );
    assert!(!e.containerfile.contains("0644"), "{}", e.containerfile);
}

/// T5: an orphan owner with a system group: `chown -h root:appgrp`, the
/// setuid bit cleared, rows.
fn t5(m: &Matrix) {
    let e = m.main();
    let path = "/opt/t5/orphan.bin";
    assert_eq!(e.chown(path).as_deref(), Some("root:appgrp"));
    assert_eq!(e.chmod(path), None);
    assert_eq!(e.mode(&format!("unmanaged{path}")), 0o750);
    assert_eq!(
        e.planned(path).owner,
        Subject::Fallback(FallbackCause::OrphanId(ORPHAN))
    );
    let rows = e.rows(path);
    assert!(
        rows.iter().any(|r| r.contains("owner falls back to root")),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|r| r.contains("setuid dropped")),
        "{rows:?}"
    );
}

/// T6: setuid with both subjects system accounts: `chmod 4750` after the
/// `chown`; listed.
fn t6(m: &Matrix) {
    let e = m.main();
    let path = "/opt/app/bin/helper";
    assert_eq!(e.chown(path).as_deref(), Some("appsvc:appgrp"));
    assert_eq!(e.chmod(path).as_deref(), Some("4750"));
    assert!(e.at(&format!("chown -h appsvc:appgrp {path}")) < e.at(&format!("chmod 4750 {path}")));
    assert!(
        e.rows(path)
            .iter()
            .any(|r| r.contains("carried setuid as `appsvc:appgrp 4750`")),
        "{:?}",
        e.rows(path)
    );
}

/// T7: the six special-bit files.
fn t7(m: &Matrix) {
    let e = m.main();
    // Stripped with rows: world-writable, owner fallback, group-writable
    // under a delivered local user, a refused local user.
    for (path, staged) in [
        ("/opt/t7/world", 0o777),
        ("/opt/t7/fallback", 0o755),
        ("/opt/t7/local-groupw", 0o775),
        ("/opt/t7/refused", 0o755),
    ] {
        assert!(e.planned(path).special.is_empty(), "{path}");
        assert_eq!(e.mode(&format!("unmanaged{path}")), staged, "{path}");
        assert_eq!(e.chmod(path), None, "{path}");
        assert!(
            e.rows(path).iter().any(|r| r.contains("setuid dropped")),
            "{path}: {:?}",
            e.rows(path)
        );
    }
    // The sixth's rows name the gap.
    assert!(
        e.rows("/opt/t7/refused")
            .iter()
            .any(|r| r.contains("refused for provisioning: the home directory")),
        "{:?}",
        e.rows("/opt/t7/refused")
    );
    // Kept: a delivered local user with the provisioning warning row, a
    // directory account with the directory warning row; each listed with
    // path, mode, uid:gid and account name.
    for (path, ids, names, warning) in [
        (
            "/opt/t7/local",
            "1001:1001",
            "appuser:appuser",
            "Confirm the fixed-id check (R11)",
        ),
        (
            "/opt/t7/directory",
            "70002:70002",
            "diruser:dirusers",
            "owned by a number a directory service serves",
        ),
    ] {
        assert_eq!(e.chmod(path).as_deref(), Some("4755"), "{path}");
        let rows = e.rows(path);
        let listing = format!(
            "carried setuid as `{ids} 4755`, host uid:gid `{ids}`, recorded at scan as `{names}`"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains(&listing) && r.contains(warning)),
            "{path}: {rows:?}"
        );
    }
}

/// T8: the `/etc` clamp recorded with the host mode unchanged, the image
/// modes matching it, `/opt` carried wide; rows.
fn t8(m: &Matrix) {
    let e = m.main();
    for (path, host, clamped) in [
        ("/etc/foo.conf", 0o666, 0o664),
        ("/etc/drop", 0o777, 0o775),
        ("/etc/spool", 0o1777, 0o1775),
    ] {
        let (host_mode, clamp) = match e.record(path) {
            PathRecord::File {
                host: Ownership::Recorded { mode, .. },
                clamp,
            }
            | PathRecord::Directory {
                host: Ownership::Recorded { mode, .. },
                clamp,
            } => (*mode, *clamp),
            other => panic!("{path}: {other:?}"),
        };
        assert_eq!(host_mode, mode(host), "{path}");
        assert_eq!(clamp.map(|c| c.mode), Some(mode(clamped)), "{path}");
        assert!(
            e.rows(path).iter().any(|r| r.contains("narrowed")),
            "{path}: {:?}",
            e.rows(path)
        );
    }
    assert_eq!(e.mode("config/etc/foo.conf"), 0o664);
    assert_eq!(e.staged_dir_mode("config/etc/drop"), 0o775);
    assert_eq!(e.staged_dir_mode("config/etc/spool"), 0o1775);
    assert_eq!(e.chmod("/etc/drop"), None);
    assert_eq!(e.chmod("/etc/spool"), None);
    assert_eq!(e.mode("unmanaged/opt/foo"), 0o666);
    assert!(
        e.rows("/opt/foo")
            .iter()
            .any(|r| r.contains("carried world-writable at `0666`")),
        "{:?}",
        e.rows("/opt/foo")
    );
}

/// T9: a file redaction rewrote is staged at its host mode.
fn t9(m: &Matrix) {
    let e = m.main();
    let (mode, bytes) = &e.members["config/etc/app.conf"];
    assert_eq!(*mode, 0o640);
    assert!(
        !String::from_utf8_lossy(bytes).contains("hunter2"),
        "the member is the redacted content"
    );
    assert_eq!(e.chown("/etc/app.conf").as_deref(), Some("root:app"));
}

/// T10: a `/var` parent and its leaf: two `d` lines, parent first.
fn t10(m: &Matrix) {
    let e = m.main();
    let parent = "d /var/lib/pgsql 0700 postgres postgres -";
    let leaf = "d /var/lib/pgsql/data 0700 postgres postgres -";
    let lines: Vec<&str> = e.var_conf.lines().collect();
    let at = |l: &str| {
        lines
            .iter()
            .position(|x| *x == l)
            .unwrap_or_else(|| panic!("{l:?} not in:\n{}", e.var_conf))
    };
    assert!(at(parent) < at(leaf));
}

/// T11: a tmpfiles line naming a local user: under `Provisioning` no
/// account line, no tmpfiles row and no id check, a required-accounts
/// row; under `Image` the users block creates the user.
fn t11(m: &Matrix) {
    let e = m.main();
    assert!(!e.creates("appuser"), "{}", e.containerfile);
    assert!(!e.containerfile.contains(USERS_HEADER));
    assert!(
        !e.audit
            .lines()
            .any(|l| l.contains("/run/app") || l.contains("user `appuser`: ")),
        "no tmpfiles row names appuser"
    );
    assert!(
        e.audit.contains(
            "- user `appuser`, uid 1001, primary group `appuser`, gid 1001: \
             provisioning must create it at these ids"
        ),
        "{}",
        e.audit
    );

    let image = m.image();
    let block = section_lines(&image.containerfile, USERS_HEADER).join("\n");
    assert!(
        block.contains("useradd") && block.contains("appuser"),
        "{block}"
    );
}

/// T13: values that fail to load, and a host sysusers file whose name no
/// bare shell word can hold: kept as the host has it, its package still
/// the creator, the name quoted where the install `RUN` applies it.
fn t13(m: &Matrix) {
    let e = m.main();
    let json: serde_json::Value =
        serde_json::from_str(&e.snap.to_validated_json().expect("serializes")).expect("parses");
    let loads = |v: &serde_json::Value| {
        InspectionSnapshot::load(&crate::own_base::own_base_json(&v.to_string())).is_ok()
    };
    assert!(loads(&json), "the scanned snapshot loads");
    let mut bad = Vec::new();
    for value in ["10644", "644", "0o644"] {
        let mut v = json.clone();
        v["ownership"]["paths"]["/etc/named.conf"]["host"]["mode"] = value.into();
        bad.push((format!("mode {value}"), v));
    }
    let mut v = json.clone();
    v["ownership"]["paths"]["/etc/named.conf"]["host"]["group"]["name"] = "app svc".into();
    bad.push(("account name with a space".into(), v));
    let mut v = json.clone();
    v["ownership"]["paths"]["/etc/named.conf"]["kind"] = "socket".into();
    bad.push(("path record kind socket".into(), v));
    for (case, value) in &bad {
        assert!(!loads(value), "{case} loads");
    }

    // `refsvc`'s file keeps its host name; its package, which the build
    // installs, creates it, so nothing is written under any name. The
    // matrix base records no rpm version, so the install `RUN` applies
    // the file, by its name quoted as one shell word.
    let section = e.snap.ownership.as_ref().expect("section");
    let refsvc = serde_json::to_value(&section.users[&name("refsvc")]).expect("json");
    assert_eq!(refsvc["declared_by"], REFUSED_SYSUSERS_NAME);
    assert_eq!(
        e.account(Namespace::User, "refsvc"),
        Some(&AccountPlan::PackageCreates {
            package: "refsvc".into(),
            file: REFUSED_SYSUSERS_NAME.into(),
        })
    );
    let quoted = format!("'/usr/lib/sysusers.d/{REFUSED_SYSUSERS_NAME}'");
    assert_eq!(
        e.containerfile.matches(REFUSED_SYSUSERS_NAME).count(),
        1,
        "{}",
        e.containerfile
    );
    assert!(
        e.containerfile
            .lines()
            .any(|l| l.starts_with("    && systemd-sysusers ") && l.contains(&quoted)),
        "{}",
        e.containerfile
    );
    assert!(!e.containerfile.contains("/etc/sysusers.d/"));
    assert!(!e.creates("refsvc"), "{:?}", e.sysusers);
}

/// T14: a directory name that is no valid account name: `Unnamed` with
/// the host name, and the fallback.
fn t14(m: &Matrix) {
    let e = m.main();
    let path = "/opt/t14/jdoe.txt";
    match e.record(path) {
        PathRecord::File {
            host: Ownership::Recorded { owner, .. },
            ..
        } => assert_eq!(
            *owner,
            AccountRef::Unnamed {
                id: JDOE,
                host_name: Some("jdoe@ad.example.com".into())
            }
        ),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        e.planned(path).owner,
        Subject::Fallback(FallbackCause::InvalidName(_))
    ));
    assert_eq!(e.chown(path), None);
    assert!(
        e.rows(path)
            .iter()
            .any(|r| r.contains("owner falls back to root")),
        "{:?}",
        e.rows(path)
    );
}

/// `verify-base.sh`'s id checks for a provisioned `appuser` 1001:1001.
const APPUSER_CHECKS: [&str; 2] = [
    "check_account passwd appuser 1001 \"the kickstart or blueprint, and the chown lines in the Containerfile\"",
    "check_account group appuser 1001 \"the kickstart or blueprint, and the chown lines in the Containerfile\"",
];

/// T15: a local user's file: numeric, with `verify-base.sh` checking
/// both ids, and a row under `Provisioning`; by name with no check under
/// `Image`.
fn t15(m: &Matrix) {
    let path = "/opt/tools/report.sh";
    let e = m.main();
    assert_eq!(e.chown(path).as_deref(), Some("1001:1001"));
    for check in APPUSER_CHECKS {
        assert!(e.checks().contains(&check), "{check}:\n{}", e.verify);
    }
    assert!(
        e.audit
            .contains("user `appuser`, uid 1001, primary group `appuser`, gid 1001")
    );

    let image = m.image();
    assert_eq!(image.chown(path).as_deref(), Some("appuser:appuser"));
    assert!(
        !image.checks().iter().any(|l| l.contains("appuser")),
        "{}",
        image.verify
    );
}

/// T16: build's extraction of the scan tarball keeps a `0600` config
/// member's mode. The refine download's half is in the refine crate.
fn t16(m: &Matrix) {
    let e = m.get("main-without-links");
    let out = inspectah_pipeline::staging::StagingDir::new().expect("staging");
    inspectah_pipeline::build::extract_context(
        &e.tarball,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        &out,
    )
    .expect("extract");
    let extracted = fs::metadata(out.path().join("config/etc/ssh/sshd_config"))
        .expect("extracted")
        .permissions()
        .mode();
    assert_eq!(extracted & 0o7777, 0o600);
}

/// The accounts the main host's carried files need that nothing creates:
/// each file of `sysusers/` and its declaration lines.
const MAIN_DECLARED: [(&str, &str); 6] = [
    ("00-app.conf", "g app 991"),
    ("00-batchgrp.conf", "g batchgrp 993"),
    (
        "00-batchsvc.conf",
        "u batchsvc 986:batchgrp \"batchsvc\" /var/lib/batchsvc",
    ),
    (
        "00-postgres.conf",
        // The host's login shell is carried; a nologin one is left to
        // the `systemd-sysusers` default.
        "g postgres 26\nu postgres 26:postgres \"postgres\" /var/lib/pgsql /bin/bash",
    ),
    ("00-tmpgrp.conf", "g tmpgrp 982"),
    (
        "00-tmpsvc.conf",
        "u tmpsvc 982:tmpgrp \"tmpsvc\" /var/lib/tmpsvc",
    ),
];

/// T17: `sysusers/` declares exactly the accounts nothing creates, one
/// file per name; the accounts a carried package declares are left to
/// it; one `systemd-sysusers` call names every file, before the
/// packages; `verify-base.sh` checks each file. The base facts hold no
/// rpm version, so the install `RUN` applies the creating packages' own
/// files after them, quoting the one a bare shell word cannot hold.
fn t17(m: &Matrix) {
    let e = m.main();
    let files: Vec<&str> = e.sysusers.keys().map(String::as_str).collect();
    assert_eq!(
        files,
        MAIN_DECLARED.map(|(file, _)| file),
        "{:?}",
        e.sysusers
    );
    for (file, lines) in MAIN_DECLARED {
        let declared: Vec<&str> = e.sysusers[file]
            .lines()
            .filter(|l| !l.starts_with('#'))
            .collect();
        assert_eq!(declared.join("\n"), lines, "{file}");
    }
    for account in ["appsvc", "appwork", "appgrp", "named", "refsvc"] {
        assert!(!e.creates(account), "{account}");
    }
    let call = format!(
        "RUN systemd-sysusers {}",
        MAIN_DECLARED
            .map(|(file, _)| format!("/usr/lib/sysusers.d/{file}"))
            .join(" ")
    );
    assert_eq!(
        e.containerfile
            .lines()
            .filter(|l| l.starts_with("RUN systemd-sysusers"))
            .count(),
        1,
        "{}",
        e.containerfile
    );
    let packages_call = "    && systemd-sysusers /usr/lib/sysusers.d/appsvc.conf \
                         /usr/lib/sysusers.d/named.conf '/usr/lib/sysusers.d/x;y.conf' \\";
    assert!(
        e.at(PACKAGES_HEADER) < e.at(packages_call)
            && e.at(packages_call) < e.at("    && dnf clean all")
            && e.at(packages_call) < e.at("install -d -o appsvc"),
        "{}",
        e.containerfile
    );
    assert!(
        e.at("COPY sysusers/ /usr/lib/sysusers.d/") < e.at(&call),
        "{}",
        e.containerfile
    );
    assert!(e.at(&call) < e.at(PACKAGES_HEADER));
    for (file, _) in MAIN_DECLARED {
        assert!(e.verify.contains(file), "{file}:\n{}", e.verify);
    }
}

/// T17a: one package file declaring two accounts and a group: each, in
/// its own namespace, plans as created by that package.
fn t17a(m: &Matrix) {
    let e = m.main();
    let package = AccountPlan::PackageCreates {
        package: "appsvc".into(),
        file: "appsvc.conf".into(),
    };
    for (namespace, account) in [
        (Namespace::User, "appsvc"),
        (Namespace::User, "appwork"),
        (Namespace::Group, "appgrp"),
        (Namespace::Group, "appsvc"),
    ] {
        assert_eq!(e.account(namespace, account), Some(&package), "{account}");
    }
}

/// T18: a recorded `/var` directory's line, and a create-only line with
/// a row for the one the scan could not read; no `RUN mkdir`.
fn t18(m: &Matrix) {
    let e = m.main();
    let lines: Vec<&str> = e.var_conf.lines().collect();
    assert!(
        lines.contains(&"d /var/lib/app 0750 appsvc appsvc -"),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"d /var/lib/t18-unread :0700 :root :root -"),
        "{lines:?}"
    );
    assert!(
        !e.containerfile
            .lines()
            .any(|l| l.contains("mkdir") && l.contains("/var/")),
        "{}",
        e.containerfile
    );
    assert!(
        e.rows("/var/lib/t18-unread")
            .iter()
            .any(|r| r.contains("applies only when it creates the directory")),
        "{:?}",
        e.rows("/var/lib/t18-unread")
    );
}

/// T19: the audit report, the HTML report and the export warnings the
/// plan builds each carry the after-deployment text once, all four
/// items. The warnings an actual refine export returns are checked in the
/// refine crate's `ownership_parity_test`.
fn t19(m: &Matrix) {
    let e = m.main();
    let warnings: String = e
        .warnings
        .iter()
        .map(|w| format!("{}\n", w.text()))
        .collect();
    assert_eq!(
        e.warnings
            .iter()
            .filter(|w| **w == after_deployment_notice())
            .count(),
        1
    );
    for (surface, text) in [
        ("audit-report.md", &e.audit),
        ("audit-report.html", &e.html),
        ("export warnings", &warnings),
    ] {
        for item in AFTER_DEPLOYMENT_ITEMS {
            assert_eq!(text.matches(item).count(), 1, "{surface}: {item:?}");
        }
    }
}

/// T20: unmanaged symlinks are recorded as links, never planned, never
/// a `chown` or `chmod` operand.
fn t20(m: &Matrix) {
    let e = m.main();
    for path in ["/opt/t20/crontab", "/opt/t20/rel", "/opt/t20/missing"] {
        assert_eq!(*e.record(path), PathRecord::Symlink, "{path}");
        assert!(!e.is_planned(path), "{path}");
        assert!(!e.block_names(path), "{path}");
    }
}

/// T21: a config file under an `/etc` directory link is recorded only at
/// its real path. The link's spelling is not recorded or staged, so the
/// export never writes a directory where the image may hold the link; the
/// real directory carries the target's `0750 root:named`, and a scan
/// warning names the link.
fn t21(m: &Matrix) {
    let e = m.main();
    let link = "/etc/named.d";
    let section = e.snap.ownership.as_ref().expect("an ownership section");
    assert!(
        !section
            .paths
            .keys()
            .any(|dest| dest.as_str() == link || dest.as_str().starts_with("/etc/named.d/")),
        "{:?}",
        section.paths.keys().collect::<Vec<_>>()
    );
    let path = "/etc/named-live";
    match e.record(path) {
        PathRecord::Directory {
            host:
                Ownership::Recorded {
                    owner,
                    group,
                    mode: m,
                },
            ..
        } => {
            assert_eq!(owner.id(), ROOT);
            assert_eq!(group.id(), NAMED);
            assert_eq!(*m, mode(0o750));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        e.record("/etc/named-live/zones.conf"),
        PathRecord::File { .. }
    ));
    assert_eq!(e.chown(path).as_deref(), Some("root:named"));
    assert_eq!(e.chmod(path), None);
    assert_eq!(e.staged_dir_mode("config/etc/named-live"), 0o750);
    assert_eq!(
        e.directory_set(path),
        (Some("root:named".into()), Some("00750".into()))
    );
    assert!(
        !e.containerfile.contains(link),
        "the export names {link}:\n{}",
        e.containerfile
    );
    assert!(
        e.snap.warnings.iter().any(|w| w
            .message
            .starts_with("/etc/named.d is a link to /etc/named-live:")),
        "{:?}",
        e.snap.warnings
    );
}

/// T22: an RPM-owned repository file with no config twin is recorded
/// and staged at its mode.
fn t22(m: &Matrix) {
    let e = m.main();
    let path = "/etc/yum.repos.d/vendor.repo";
    assert!(matches!(
        e.record(path),
        PathRecord::File { host: Ownership::Recorded { mode: m, .. }, .. } if *m == mode(0o640)
    ));
    assert!(
        !e.snap
            .config
            .as_ref()
            .expect("config")
            .files
            .iter()
            .any(|c| c.path == path),
        "no config twin"
    );
    assert_eq!(e.mode(&format!("config{path}")), 0o640);
}

/// T23: a drop-in its config entry shadows, and a config entry a
/// repository shadows, both recorded and staged `0640`.
fn t23(m: &Matrix) {
    let e = m.main();
    let drop_in = "/etc/systemd/system/app.service.d/override.conf";
    let repo = "/etc/yum.repos.d/custom.repo";
    let shadowed = |path: &str| {
        e.snap
            .config
            .as_ref()
            .expect("config")
            .files
            .iter()
            .find(|c| c.path == path)
            .and_then(|c| c.shadowed_by.clone())
    };
    assert!(
        shadowed(drop_in).is_some(),
        "the drop-in's config entry is shadowed"
    );
    assert!(
        shadowed(repo).is_some(),
        "the repo's config entry is shadowed"
    );
    for path in [drop_in, repo] {
        assert!(
            matches!(e.record(path), PathRecord::File { host: Ownership::Recorded { mode: m, .. }, .. } if *m == mode(0o640)),
            "{path}"
        );
    }
    assert_eq!(e.mode(&format!("drop-ins{drop_in}")), 0o640);
    assert_eq!(e.mode(&format!("config{repo}")), 0o640);
}

/// T24: accounts a root-owned tmpfiles fragment names only in its
/// content are filled and declared.
fn t24(m: &Matrix) {
    let e = m.main();
    let section = e.snap.ownership.as_ref().expect("section");
    assert!(section.users.contains_key(&name("tmpsvc")));
    assert!(section.groups.contains_key(&name("tmpgrp")));
    assert_eq!(e.declaration(Namespace::Group, "tmpgrp"), ["g tmpgrp 982"]);
    assert_eq!(
        e.declaration(Namespace::User, "tmpsvc"),
        ["u tmpsvc 982:tmpgrp \"tmpsvc\" /var/lib/tmpsvc"]
    );
}

/// T25: a system user whose primary gid has no name, and a tmpfiles
/// line naming an account NSS does not know: fallbacks, rows, no
/// `useradd`.
fn t25(m: &Matrix) {
    let e = m.main();
    assert_eq!(
        e.planned("/opt/t25/nogrp.dat").owner,
        Subject::Fallback(FallbackCause::Uncreatable {
            name: name("nogrpsvc"),
            why: Uncreatable::PrimaryGroupUnnamed,
        })
    );
    assert!(e.plan.rows.iter().any(|r| matches!(
        r,
        NoticeRow::TmpfilesFallback { cause: FallbackCause::NotFound(n), .. } if n.as_str() == "ghostuser"
    )));
    assert!(
        e.audit
            .contains("- user `nogrpsvc`: its primary group has no name")
    );
    assert!(
        e.audit
            .contains("the host did not know the account `ghostuser`")
    );
    for account in ["nogrpsvc", "ghostuser", "ghostgrp"] {
        assert!(!e.containerfile.contains(account), "{account}");
    }
}

/// T26: a directory account's file: numeric, its id checked by
/// `verify-base.sh`, a row, no account line; its `/var` line numeric.
fn t26(m: &Matrix) {
    let e = m.main();
    assert_eq!(e.chown("/opt/t26/dir.dat").as_deref(), Some("70002:70002"));
    assert!(
        e.checks()
            .iter()
            .any(|l| l.starts_with("check_account passwd diruser 70002 ")),
        "{}",
        e.verify
    );
    assert!(e.audit.contains(
        "- user `diruser`, uid 70002: a directory service serves it; files are owned by number"
    ));
    assert!(!e.creates("diruser"), "{}", e.containerfile);
    assert!(
        e.var_conf
            .lines()
            .any(|l| l == "d /var/lib/diruser 0750 70002 70002 -"),
        "{}",
        e.var_conf
    );
}

/// T27: SSSD files keep their host modes; no `chmod 0600`.
fn t27(m: &Matrix) {
    let e = m.main();
    assert_eq!(e.mode("config/etc/sssd/sssd.conf"), 0o400);
    assert_eq!(e.mode("config/etc/sssd/conf.d/a.conf"), 0o600);
    assert!(!e.containerfile.contains("chmod 0600"));
}

/// T28: mixed subjects resolve separately; an id check only for the
/// numeric subject.
fn t28(m: &Matrix) {
    let e = m.main();
    assert_eq!(
        e.chown("/opt/t28/local-named").as_deref(),
        Some("1001:named")
    );
    assert_eq!(
        e.chown("/opt/t28/fallback-local").as_deref(),
        Some("root:1001")
    );
    let checks = e.checks().join("\n");
    assert!(!checks.contains("named"), "{checks}");
    assert!(!checks.contains(&ORPHAN.to_string()), "{checks}");
    assert!(
        checks.contains("check_account group appuser 1001 "),
        "{checks}"
    );
}

/// T29: an excluded config file the base also ships, and a recorded
/// directory with nothing included beneath: no plan entry.
fn t29(m: &Matrix) {
    let e = m.get("main-edited");
    for path in ["/etc/ssh/sshd_config", "/etc/sssd"] {
        assert!(!e.is_planned(path), "{path}");
        assert!(!e.block_names(path), "{path}");
    }
    assert!(m.main().is_planned("/etc/sssd"), "planned while included");
}

/// T30: a file with no owner read bit is staged `0440` and set to its
/// host mode by its one ownership line, a `chmod` with no `chown`.
fn t30(m: &Matrix) {
    let e = m.main();
    let path = "/opt/t30/odd";
    assert_eq!(e.mode(&format!("unmanaged{path}")), 0o440);
    assert_eq!(commands_for(e, path), [format!("chmod 0040 {path}")]);
}

/// T31: ACL and capability detection on the host and in the aggregate.
fn t31(m: &Matrix) {
    let e = m.main();
    let section = e.snap.ownership.as_ref().expect("section");
    assert!(section.acl.paths.is_empty());
    assert_eq!(section.acl.gaps.len(), 3, "{:?}", section.acl.gaps);
    assert_eq!(
        section.capabilities.paths.iter().collect::<Vec<_>>(),
        [CAPABILITY_PATH]
    );
    let roots: Vec<&str> = section
        .capabilities
        .gaps
        .iter()
        .map(|g| g.root.as_str())
        .collect();
    assert_eq!(roots, ["/opt"]);
    let notice = detection_rows(&e.audit);
    assert!(
        notice.contains(&format!("- file capability: `{CAPABILITY_PATH}`")),
        "{notice:?}"
    );
    // A missing tool is one row saying so, with no root.
    let row = "- `getfacl` is not installed, so ACLs were not checked";
    assert_eq!(notice.iter().filter(|r| *r == row).count(), 1, "{notice:?}");
    assert!(
        !notice.iter().any(|r| r.contains("ACL check could not run")),
        "{notice:?}"
    );

    let fleet = m.get("aggregate");
    let section = fleet.snap.ownership.as_ref().expect("aggregate section");
    assert_eq!(section.acl.paths.iter().collect::<Vec<_>>(), [ACL_PATH]);
    assert_eq!(section.acl.gaps.len(), 3);
    for gap in &section.acl.gaps {
        assert_eq!(gap.host.as_deref(), Some("matrix-host"), "{gap:?}");
    }
    // The notice names the first host's finding and the second host's
    // gaps, each with its host.
    let notice = detection_rows(&fleet.audit);
    assert!(
        notice.contains(&format!("- ACL: `{ACL_PATH}`")),
        "{notice:?}"
    );
    let row = "- `getfacl` is not installed on host `matrix-host`, so ACLs were not checked there";
    assert_eq!(notice.iter().filter(|r| *r == row).count(), 1, "{notice:?}");
    let row = "- the file capability check could not run on `/opt` on host `matrix-host`: \
               `getcap exited 1: permission denied`";
    assert!(notice.iter().any(|r| r == row), "{row}: {notice:?}");
}

/// The rows of the ownership notice's ACL and capability group.
fn detection_rows(audit: &str) -> Vec<String> {
    let start = audit
        .find("### ACLs and File Capabilities Not Carried")
        .unwrap_or_else(|| panic!("no detection group:\n{audit}"));
    let body = &audit[start..];
    let end = body[1..].find("\n#").map_or(body.len(), |i| i + 1);
    body[..end]
        .lines()
        .filter(|l| l.starts_with("- "))
        .map(str::to_string)
        .collect()
}

/// T32: directory special bits, set where the directory is made, with
/// an explicit `root:root`, and staged so; the ownership block gives back
/// only an owner or group that is not root and sets no mode.
fn t32(m: &Matrix) {
    let e = m.main();
    for (dir, staged) in [
        ("/opt/t32/shared", 0o2775),
        ("/opt/t32/tmp", 0o1777),
        ("/opt/t32/lost", 0o700),
    ] {
        assert_eq!(
            e.staged_dir_mode(&format!("unmanaged{dir}")),
            staged,
            "{dir}"
        );
        assert_eq!(e.chmod(dir), None, "{dir}");
    }
    assert_eq!(e.chown("/opt/t32/shared").as_deref(), Some("root:appgrp"));
    assert_eq!(e.chown("/opt/t32/tmp"), None);
    assert_eq!(e.chown("/opt/t32/lost"), None);
    assert_eq!(
        e.directory_set("/opt/t32/shared"),
        (Some("root:appgrp".into()), Some("02775".into()))
    );
    assert_eq!(
        e.directory_set("/opt/t32/tmp"),
        (Some("root:root".into()), Some("01777".into()))
    );
    assert_eq!(
        e.directory_set("/opt/t32/lost"),
        (Some("root:root".into()), Some("00700".into()))
    );
    // The parent with no record was `0755 root:root` and has no setgid
    // ancestor: `install -d` of its children makes it so.
    assert!(
        !names(&e.install_tail(), "/opt/t32"),
        "{}",
        e.install_tail()
    );
    assert!(
        e.rows("/opt/t32/lost")
            .iter()
            .any(|r| r.contains("setgid dropped")),
        "{:?}",
        e.rows("/opt/t32/lost")
    );
}

/// T33: a provisioned local user: `verify-base.sh` checks its uid, so a
/// base that gives the name another id stops the build (R10 runs it).
fn t33(m: &Matrix) {
    let e = m.main();
    assert!(e.checks().contains(&APPUSER_CHECKS[0]), "{}", e.verify);
}

/// T34: on a single host one `systemd-sysusers` call names every file,
/// and no `getent` test guards it.
fn t34(m: &Matrix) {
    let e = m.main();
    let calls: Vec<&str> = e
        .containerfile
        .lines()
        .filter(|l| l.starts_with("RUN systemd-sysusers "))
        .collect();
    assert_eq!(calls.len(), 1, "{calls:?}");
    for file in e.sysusers.keys() {
        assert!(
            calls[0].contains(&format!("/usr/lib/sysusers.d/{file}")),
            "{file}"
        );
    }
    assert!(
        !e.containerfile.contains("if ! getent "),
        "{}",
        e.containerfile
    );
}

/// T35: every matrix snapshot round-trips, and together they hold each
/// listed variant.
fn t35(m: &Matrix) {
    let mut seen = String::new();
    for (name, e) in &m.exports {
        let text = e.snap.to_validated_json().expect("serializes");
        let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&text))
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        // Compared as values: some sections serialize a hash map, whose
        // key order differs between two runs.
        let value = |json: &str| -> serde_json::Value { serde_json::from_str(json).expect("json") };
        assert_eq!(
            value(&loaded.to_validated_json().expect("serializes")),
            value(&text),
            "{name} round-trips"
        );
        assert_eq!(loaded.ownership, e.snap.ownership, "{name}");
        seen.push_str(&serde_json::to_string(&e.snap.ownership).expect("json"));
    }
    for variant in [
        r#""state":"recorded""#,
        r#""state":"unknown""#,
        r#""kind":"named""#,
        r#""kind":"unnamed","id":4242}"#,
        r#""host_name":"jdoe@ad.example.com""#,
        r#""mode":"0000""#,
        r#""mode":"7777""#,
        r#""kind":"file""#,
        r#""kind":"directory""#,
        r#""kind":"symlink""#,
        r#""clamp":{"#,
        r#""state":"found""#,
        r#""state":"not_found""#,
        r#""declared_by":""#,
        r#""host":"matrix-host""#,
        r#""/etc/named.conf":{"#,
    ] {
        assert!(seen.contains(variant), "no snapshot holds {variant}");
    }
    // Detections with and without gaps.
    let detections: Vec<_> = m
        .exports
        .values()
        .filter_map(|e| e.snap.ownership.as_ref())
        .flat_map(|s| [&s.acl, &s.capabilities])
        .collect();
    assert!(detections.iter().any(|d| d.gaps.is_empty()));
    assert!(detections.iter().any(|d| !d.gaps.is_empty()));
    // A gap with no host: the single host's.
    assert!(
        m.main()
            .snap
            .ownership
            .as_ref()
            .expect("section")
            .acl
            .gaps
            .iter()
            .all(|g| g.host.is_none())
    );
}

/// T36: § 0 under both values.
fn t36(m: &Matrix) {
    for name in ["main", "main-image", "main-edited", "image-preserve"] {
        let e = m.get(name);
        assert!(
            e.kickstart.contains("user --name=appuser"),
            "{name}: {}",
            e.kickstart
        );
        assert!(
            e.blueprint
                .contains("[[customizations.user]]\nname = \"appuser\""),
            "{name}: {}",
            e.blueprint
        );
        let image = name.contains("image");
        let block = section_lines(&e.containerfile, USERS_HEADER).join("\n");
        assert_eq!(!block.is_empty(), image, "{name}: {block}");
        assert_eq!(
            block.contains("not recommended for production"),
            image,
            "{name}"
        );
        let notices = usize::from(name == "image-preserve");
        for (report, text) in [("md", &e.audit), ("html", &e.html)] {
            assert_eq!(
                text.matches(HASH_NOTICE).count(),
                notices,
                "{name} {report}"
            );
        }
    }
    // `main-edited` set appuser's `include: false`: ignored on a single
    // host.
    let edited = m.get("main-edited");
    let user = edited
        .snap
        .users_groups
        .as_ref()
        .expect("users")
        .users
        .iter()
        .find(|u| u["name"] == "appuser")
        .expect("appuser");
    assert_eq!(user["include"], serde_json::json!(false));
    assert_eq!(
        edited.chown("/opt/tools/report.sh").as_deref(),
        Some("1001:1001")
    );
    assert_eq!(
        users::render_kickstart(&edited.snap),
        users::render_kickstart(&m.main().snap)
    );
}

/// T37: local owners the kickstart and blueprint do not write fall back
/// with their gap; `ProvisioningDelivery` matches the rendered lines.
fn t37(m: &Matrix) {
    let e = m.main();
    let path = "/opt/t37/weird.dat";
    let gap = DeliveryGap::Refused("the home directory is not a plain absolute path");
    assert_eq!(
        e.planned(path).owner,
        Subject::Fallback(FallbackCause::NotDelivered {
            name: name("appweird"),
            why: gap,
        })
    );
    assert_eq!(e.chown(path).as_deref(), Some("root:1005"));
    assert!(
        !e.checks()
            .iter()
            .any(|l| l.starts_with("check_account passwd appweird ")
                || l.starts_with("check_account passwd") && l.contains(" 1005 ")),
        "{}",
        e.verify
    );
    assert!(e.plan.rows.contains(&NoticeRow::NotDelivered {
        namespace: inspectah_pipeline::render::ownership::Namespace::User,
        name: name("appweird"),
        why: gap,
    }));
    assert!(
        e.rows(path)
            .iter()
            .any(|r| r.contains("local account `appweird` is not delivered")),
        "{:?}",
        e.rows(path)
    );
    let fixme =
        "# FIXME: user appweird not created: the home directory is not a plain absolute path";
    assert!(e.kickstart.contains(fixme), "{}", e.kickstart);
    assert!(e.blueprint.contains(fixme), "{}", e.blueprint);

    // In the aggregate, `appuser` is excluded: neither fragment creates
    // it, and its file, whose ownership the fleet merge records, falls
    // back as not delivered.
    let fleet = m.get("aggregate");
    assert!(
        !fleet.kickstart.contains("user --name=appuser"),
        "{}",
        fleet.kickstart
    );
    assert!(
        !fleet
            .blueprint
            .contains("[[customizations.user]]\nname = \"appuser\""),
        "{}",
        fleet.blueprint
    );
    assert_eq!(
        fleet.planned(LOCAL_USER_FILE).owner,
        Subject::Fallback(FallbackCause::NotDelivered {
            name: name("appuser"),
            why: DeliveryGap::Excluded,
        })
    );
    // The owner falls back with no check; its custom group stays
    // included, so provisioning places the group by number.
    assert_eq!(fleet.chown(LOCAL_USER_FILE), Some("root:1001".to_string()));
    assert!(
        !fleet.checks().iter().any(|l| l.contains("passwd appuser")),
        "{}",
        fleet.verify
    );
}

/// T38: a declared system user's primary group is declared with it; a
/// local or directory primary group stops the user.
fn t38(m: &Matrix) {
    let e = m.main();
    assert_eq!(
        e.declaration(Namespace::Group, "batchgrp"),
        ["g batchgrp 993"]
    );
    assert_eq!(
        e.declaration(Namespace::User, "batchsvc"),
        ["u batchsvc 986:batchgrp \"batchsvc\" /var/lib/batchsvc"]
    );
    for (path, user, why) in [
        (
            "/opt/t38/local.dat",
            "svclocal",
            Uncreatable::PrimaryGroupLocal {
                group: name("localgrp"),
                scope: SnapshotScope::Host,
            },
        ),
        (
            "/opt/t38/dir.dat",
            "svcdir",
            Uncreatable::PrimaryGroupDirectory(name("dirgrp")),
        ),
    ] {
        assert_eq!(
            e.planned(path).owner,
            Subject::Fallback(FallbackCause::Uncreatable {
                name: name(user),
                why: why.clone(),
            }),
            "{path}"
        );
        assert!(e.plan.rows.contains(&NoticeRow::Uncreatable {
            name: name(user),
            why,
        }));
        assert!(!e.containerfile.contains(&format!(" {user}")), "{user}");
        assert!(
            e.audit
                .contains(&format!("- user `{user}`: its primary group"))
        );
    }
    assert!(
        e.audit.contains(
            "its primary group `localgrp` is a local group, created after the System Accounts section"
        ),
        "{}",
        e.audit
    );
}

/// T39: a quadlet unit carries host bytes: it stages and packs at its
/// host mode under `quadlet/`, and the ownership block gives it the
/// host's owner and group at the path its `COPY` puts it.
fn t39(m: &Matrix) {
    let e = m.main();
    assert!(e.at("COPY quadlet/ /etc/containers/systemd/") < e.at("# === Ownership ==="));
    assert_eq!(e.mode("quadlet/app.container"), 0o600);
    assert_eq!(
        e.members["quadlet/app.container"].1,
        QUADLET_UNIT.as_bytes()
    );
    assert_eq!(e.chown(QUADLET_PATH).as_deref(), Some("appsvc:appsvc"));
    let planned = e.planned(QUADLET_PATH);
    assert_eq!(planned.owner, Subject::ByName(name("appsvc")));
    assert_eq!(planned.image_mode(), mode(0o600));
    assert!(planned.notes.is_empty(), "{:?}", planned.notes);
}

/// T40: a recorded `0700` directory holding only an included link is
/// made at the end of the install `RUN` at its host mode; the ownership
/// block, which gives back only an owner that is not root, does not name
/// it; the link is recreated and never an operand.
fn t40(m: &Matrix) {
    let e = m.main();
    assert!(matches!(e.record("/opt/t40"), PathRecord::Directory { .. }));
    assert!(matches!(e.record("/opt/t40/current"), PathRecord::Symlink));
    assert_eq!(
        e.directory_set("/opt/t40"),
        (Some("root:root".into()), Some("00700".into()))
    );
    assert!(!e.block_names("/opt/t40"));
    assert!(!e.is_planned("/opt/t40/current"));
    assert!(!e.block_names("/opt/t40/current"));
}

/// Convergence spec § 6.10, decision 16: a name local on one host and a
/// directory account on another is a directory account, so under either
/// `local_user_delivery` no `useradd`, `groupadd`, kickstart or blueprint
/// line names it, and a notice row does. A users list that still lists it
/// (an aggregate written before the merge left such names out) is refused
/// the same way.
#[test]
fn directory_account_never_created() {
    use inspectah_core::aggregate::merge_snapshots;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::users::LocalUserDelivery;
    use inspectah_pipeline::render::ownership::Namespace;

    const SHARED: &str = "/opt/shared/jdoe.dat";
    let local = Host::new("dir-local")
        .file(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\njdoe:x:5000:5000::/home/jdoe:/bin/bash\n",
            0o644,
            ROOT,
            ROOT,
        )
        .file(
            "/etc/group",
            "root:x:0:\njdoe:x:5000:\nprojects:x:6000:jdoe\n",
            0o644,
            ROOT,
            ROOT,
        )
        .package("setup-2.13.7-10.el9.noarch", &["/etc/passwd", "/etc/group"])
        .unmanaged(SHARED, 0o640, 5000, 6000);
    let joined = Host::new("dir-joined")
        .file(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\n",
            0o644,
            ROOT,
            ROOT,
        )
        .file("/etc/group", "root:x:0:\n", 0o644, ROOT, ROOT)
        .package("setup-2.13.7-10.el9.noarch", &["/etc/passwd", "/etc/group"])
        .directory_user("jdoe:*:5000:5000::/home/jdoe:/bin/bash")
        .directory_group("jdoe:*:5000:")
        .directory_group("projects:*:6000:jdoe")
        .unmanaged(SHARED, 0o640, 5000, 6000);
    let (merged, _) = merge_snapshots(
        vec![scan_bundled(&local), scan_bundled(&joined)],
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("the hosts merge: {e:?}"));
    let mut fleet = inspectah_pipeline::defaults::decide_fleet(merged);
    for item in &mut fleet
        .unmanaged_files
        .as_mut()
        .expect("an unmanaged section")
        .items
    {
        item.disposition = Disposition::included();
    }

    // The merge leaves both names out of the users list.
    let ug = fleet.users_groups.as_ref().expect("a users section");
    assert!(
        !ug.users.iter().any(|u| u["name"] == "jdoe"),
        "{:?}",
        ug.users
    );
    assert!(
        !ug.groups
            .iter()
            .any(|g| g["name"] == "jdoe" || g["name"] == "projects"),
        "{:?}",
        ug.groups
    );

    // The same aggregate with the local host's entries put back, as an
    // aggregate written before the merge left them out still lists them.
    let mut listed = fleet.clone();
    let host_ug = scan(&local).users_groups.expect("a users section");
    let ug = listed.users_groups.as_mut().expect("a users section");
    ug.users.extend(host_ug.users);
    ug.groups.extend(host_ug.groups);

    let names = |line: &str| {
        line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .any(|w| w == "jdoe" || w == "projects")
    };
    for (label, base) in [("merged", &fleet), ("listed", &listed)] {
        for delivery in [LocalUserDelivery::Provisioning, LocalUserDelivery::Image] {
            let mut snap = base.clone();
            set_delivery(&mut snap, delivery);
            let e = export(&Built {
                name: "directory-account",
                snapshot: snap,
                host: None,
            });
            let case = format!("{label}, {delivery:?}");
            for (what, text) in [("kickstart", &e.kickstart), ("blueprint", &e.blueprint)] {
                assert!(
                    !text.lines().any(names),
                    "{case}: the {what} names a directory account:\n{text}"
                );
            }
            assert!(
                !e.containerfile
                    .lines()
                    .any(|l| (l.contains("useradd") || l.contains("groupadd")) && names(l)),
                "{case}: the Containerfile creates a directory account:\n{}",
                e.containerfile
            );
            assert!(
                !e.sysusers.values().any(|text| text.lines().any(names)),
                "{case}: {:?}",
                e.sysusers
            );
            for (namespace, who) in [
                (Namespace::User, "jdoe"),
                (Namespace::Group, "jdoe"),
                (Namespace::Group, "projects"),
            ] {
                assert!(
                    e.plan.rows.contains(&NoticeRow::DirectoryNotCreated {
                        namespace,
                        name: name(who),
                    }),
                    "{case}: no notice row for {namespace:?} {who}: {:?}",
                    e.plan.rows
                );
            }
            assert!(
                e.audit
                    .lines()
                    .any(|l| l.contains("`jdoe`") && l.contains("never created")),
                "{case}: the audit report has no row for jdoe:\n{}",
                e.audit
            );
            // The file is owned by number, as any directory account's.
            assert_eq!(e.chown(SHARED).as_deref(), Some("5000:6000"), "{case}");
        }
    }
}

/// Convergence spec § 6.12: only a name that is itself a directory
/// account leaves the users list. A local user whose supplementary
/// group, or whose primary group, is a directory account is still
/// created, under either `local_user_delivery`; the directory group is
/// left off its lines, and nothing creates it. A primary group that is a
/// directory account is replaced by the base's `users` group (gid 100).
#[test]
fn local_user_in_directory_group_is_kept() {
    use inspectah_core::aggregate::merge_snapshots;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::users::LocalUserDelivery;
    use inspectah_pipeline::render::ownership::Namespace;

    const ALICE_FILE: &str = "/opt/shared/alice.dat";
    const BOB_FILE: &str = "/opt/shared/bob.dat";
    let local = Host::new("grp-local")
        .file(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\n\
             alice:x:1001:1001::/home/alice:/bin/bash\n\
             bob:x:1002:7000::/home/bob:/bin/bash\n",
            0o644,
            ROOT,
            ROOT,
        )
        .file(
            "/etc/group",
            "root:x:0:\nalice:x:1001:\nprojects:x:6000:alice\nstaff:x:7000:\n",
            0o644,
            ROOT,
            ROOT,
        )
        .package("setup-2.13.7-10.el9.noarch", &["/etc/passwd", "/etc/group"])
        .unmanaged(ALICE_FILE, 0o640, 1001, 6000)
        .unmanaged(BOB_FILE, 0o640, 1002, 7000);
    let joined = Host::new("grp-joined")
        .file(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\n",
            0o644,
            ROOT,
            ROOT,
        )
        .file("/etc/group", "root:x:0:\n", 0o644, ROOT, ROOT)
        .package("setup-2.13.7-10.el9.noarch", &["/etc/passwd", "/etc/group"])
        .directory_group("projects:*:6000:")
        .directory_group("staff:*:7000:")
        .unmanaged(ALICE_FILE, 0o640, ROOT, 6000)
        .unmanaged(BOB_FILE, 0o640, ROOT, 7000);
    let (merged, _) = merge_snapshots(
        vec![scan_bundled(&local), scan_bundled(&joined)],
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("the hosts merge: {e:?}"));
    let mut fleet = inspectah_pipeline::defaults::decide_fleet(merged);
    for item in &mut fleet
        .unmanaged_files
        .as_mut()
        .expect("an unmanaged section")
        .items
    {
        item.disposition = Disposition::included();
    }

    let names = |line: &str| {
        line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .any(|w| w == "projects" || w == "staff")
    };
    for delivery in [LocalUserDelivery::Provisioning, LocalUserDelivery::Image] {
        let mut snap = fleet.clone();
        set_delivery(&mut snap, delivery);
        let e = export(&Built {
            name: "directory-group",
            snapshot: snap,
            host: None,
        });
        let case = format!("{delivery:?}");
        for (what, text) in [("kickstart", &e.kickstart), ("blueprint", &e.blueprint)] {
            assert!(
                !text.lines().any(names),
                "{case}: the {what} names a directory group:\n{text}"
            );
        }
        assert!(
            e.kickstart
                .lines()
                .any(|l| l == "user --name=alice --uid=1001 --gid=1001 --shell=/bin/bash --homedir=/home/alice"),
            "{case}: alice is not created:\n{}",
            e.kickstart
        );
        assert!(
            e.kickstart.lines().any(|l| l
                == "user --name=bob --uid=1002 --gid=100 --shell=/bin/bash --homedir=/home/bob"),
            "{case}: bob is not created in group users:\n{}",
            e.kickstart
        );
        assert!(
            e.blueprint
                .contains("[[customizations.user]]\nname = \"alice\""),
            "{case}: {}",
            e.blueprint
        );
        assert!(
            e.blueprint
                .contains("[[customizations.user]]\nname = \"bob\""),
            "{case}: {}",
            e.blueprint
        );
        // A directory group is written by number, as for any file it
        // owns; no line creates one.
        assert!(
            !e.containerfile
                .lines()
                .any(|l| (l.contains("useradd") || l.contains("groupadd")) && names(l)),
            "{case}: the Containerfile creates a directory group:\n{}",
            e.containerfile
        );
        if delivery == LocalUserDelivery::Image {
            assert!(
                e.containerfile
                    .lines()
                    .any(|l| l.starts_with("RUN useradd -M -u 1001 -g alice -s")),
                "{case}: alice is not created:\n{}",
                e.containerfile
            );
            assert!(
                e.containerfile
                    .lines()
                    .any(|l| l.starts_with("RUN useradd -M -u 1002 -g users -s")),
                "{case}: bob is not created in group users:\n{}",
                e.containerfile
            );
        }
        for who in ["projects", "staff"] {
            assert!(
                e.plan.rows.contains(&NoticeRow::DirectoryNotCreated {
                    namespace: Namespace::Group,
                    name: name(who),
                }),
                "{case}: no notice row for {who}: {:?}",
                e.plan.rows
            );
        }
    }
}

// ── Directory rows (containerfile simplification spec § 7.4, § 11.1) ─

/// The vendor repository every directory-row package comes from.
const VENDOR_REPO: &str =
    "[vendor]\nname=Vendor\nbaseurl=https://vendor.example.com/el9\nenabled=1\ngpgcheck=0\n";

/// The `RUN` that runs `verify-base.sh` and removes it.
const VERIFY_CALL: &str = "bash /tmp/verify-base.sh && rm /tmp/verify-base.sh";

/// A host with the matrix's accounts and the vendor repository, and no
/// carried directory yet.
fn dir_host(name: &str) -> Host {
    Host::new(name)
        .file("/etc/passwd", PASSWD, 0o644, ROOT, ROOT)
        .file("/etc/group", GROUP, 0o644, ROOT, ROOT)
        .package("setup-2.13.7-10.el9.noarch", &["/etc/passwd", "/etc/group"])
        .package(
            "vendor-release-1.0-1.el9.noarch",
            &["/etc/yum.repos.d/vendor.repo"],
        )
        .file(
            "/etc/yum.repos.d/vendor.repo",
            VENDOR_REPO,
            0o644,
            ROOT,
            ROOT,
        )
}

/// `host` scanned and exported as `inspectah scan` does.
fn dir_export(host: Host) -> Export {
    export(&Built {
        name: "directory-row",
        snapshot: scan(&host),
        host: Some(host),
    })
}

/// `lines` from `start`, a `RUN`, through its last continued line, as one
/// line: each line's trailing ` \` and leading indent dropped.
fn joined_run(lines: &[&str], start: usize) -> String {
    let mut words: Vec<&str> = Vec::new();
    for line in &lines[start..] {
        words.push(line.trim_end_matches('\\').trim());
        if !line.ends_with('\\') {
            break;
        }
    }
    words.join(" ")
}

impl Export {
    /// Every `RUN`, each joined into one line, in file order.
    fn runs(&self) -> Vec<String> {
        let lines: Vec<&str> = self.containerfile.lines().collect();
        (0..lines.len())
            .filter(|&i| lines[i].starts_with("RUN "))
            .map(|i| joined_run(&lines, i))
            .collect()
    }

    /// Every `RUN` outside the Ownership section, which gives back the
    /// owner of every planned directory that is not root.
    fn runs_outside_ownership(&self) -> Vec<String> {
        let ownership: Vec<String> = {
            let block = self.ownership_block();
            (0..block.len())
                .filter(|&i| block[i].starts_with("RUN "))
                .map(|i| joined_run(&block, i))
                .collect()
        };
        self.runs()
            .into_iter()
            .filter(|run| !ownership.contains(run))
            .collect()
    }

    /// The install `RUN`, which holds every package transaction, joined
    /// into one line.
    fn install_run(&self) -> String {
        let lines: Vec<&str> = self.containerfile.lines().collect();
        let run = lines
            .iter()
            .position(|l| {
                l.starts_with("RUN dnf install") || l.starts_with("RUN dnf group install")
            })
            .unwrap_or_else(|| panic!("no install RUN:\n{}", self.containerfile));
        joined_run(&lines, run)
    }

    /// What the install `RUN` runs after `verify-base.sh`.
    fn install_tail(&self) -> String {
        let run = self.install_run();
        let (_, tail) = run
            .split_once(VERIFY_CALL)
            .unwrap_or_else(|| panic!("no verify-base.sh call in: {run}"));
        tail.to_string()
    }

    /// The staged mode of directory `rel` in the build context.
    fn staged_dir_mode(&self, rel: &str) -> u32 {
        let path = self._dir.path().join(TARBALL_PREFIX).join(rel);
        fs::symlink_metadata(&path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
            .permissions()
            .mode()
            & 0o7777
    }
}

/// Every directory command in `text`: each `install -d`, `chown` and
/// `chmod` with its operands, up to the next `&&`. A joined `RUN`'s
/// leading `RUN ` is dropped first, so its first command counts too.
fn directory_commands(text: &str) -> Vec<&str> {
    let text = text.strip_prefix("RUN ").unwrap_or(text);
    text.split("&&")
        .map(str::trim)
        .filter(|c| {
            c.starts_with("install -d")
                || (c.starts_with("chown ") && !c.starts_with("chown -h"))
                || c.starts_with("chmod ")
        })
        .collect()
}

/// Whether any command in `text` names `path` as its last word.
fn names(text: &str, path: &str) -> bool {
    text.split("&&")
        .any(|c| c.split_whitespace().last() == Some(path))
}

/// A directory a package the build installs ships, matching it and
/// root-owned: no directory command names it anywhere.
#[test]
fn package_dir_matching_root_owned_renders_nothing() {
    let e = dir_export(
        dir_host("pkg-match")
            .package("nginx-1.20-1.el9.x86_64", &["/etc/nginx/conf.d"])
            .dir("/etc/nginx/conf.d", 0o700, ROOT, ROOT)
            .file(
                "/etc/nginx/conf.d/site.conf",
                "server {}\n",
                0o644,
                ROOT,
                ROOT,
            ),
    );
    for run in e.runs_outside_ownership() {
        assert!(
            !directory_commands(&run)
                .iter()
                .any(|c| c.ends_with(" /etc/nginx/conf.d")),
            "{run}"
        );
    }
    assert!(
        !e.containerfile.contains("install -d"),
        "{}",
        e.containerfile
    );
    assert_eq!(
        e.plan
            .directories()
            .get(&Destination::new("/etc/nginx/conf.d").expect("a path"))
            .map(|d| &d.first_layer),
        Some(&FirstLayer::AlreadyRight)
    );
}

/// `rpm -Va` flags a package directory's mode: the install `RUN` ends with
/// its correction, both subjects then a five-digit mode, and makes
/// nothing.
#[test]
fn package_dir_differs_fixed_in_install_run() {
    let e = dir_export(
        dir_host("pkg-differs")
            .package("nginx-1.20-1.el9.x86_64", &["/etc/nginx/conf.d"])
            .dir("/etc/nginx/conf.d", 0o700, ROOT, ROOT)
            .directory_differs("/etc/nginx/conf.d", ".M.......")
            .file(
                "/etc/nginx/conf.d/site.conf",
                "server {}\n",
                0o644,
                ROOT,
                ROOT,
            ),
    );
    let run = e.install_run();
    assert!(
        run.ends_with("&& chown root:root /etc/nginx/conf.d && chmod 00700 /etc/nginx/conf.d"),
        "{run}"
    );
    assert!(
        !e.containerfile.contains("install -d"),
        "{}",
        e.containerfile
    );
}

/// A `root:root 0700` directory nothing in the image creates, one holding
/// a file a file-form `COPY` writes and one holding only links: each made
/// in the install `RUN`, and neither corrected.
#[test]
fn unheld_0700_dir_made_after_install() {
    let e = dir_export(
        dir_host("unheld")
            .package("nginx-1.20-1.el9.x86_64", &["/usr/sbin/nginx"])
            .dir("/opt/app", 0o700, ROOT, ROOT)
            .unmanaged("/opt/app/f", 0o644, ROOT, ROOT)
            .dir("/opt/links", 0o700, ROOT, ROOT)
            .unmanaged("/opt/lib/x", 0o644, ROOT, ROOT)
            .link("/opt/links/current", "/opt/lib/x", ROOT, ROOT),
    );
    let tail = e.install_tail();
    for dir in ["/opt/app", "/opt/links"] {
        assert!(
            tail.contains(&format!("install -d -o root -g root -m 00700 {dir}")),
            "{dir}: {tail}"
        );
        assert!(!tail.contains(&format!("chown root:root {dir}")), "{tail}");
        assert!(!tail.contains(&format!("chmod 00700 {dir}")), "{tail}");
    }
}

/// `/opt/app` as two hosts run `app` at different versions, only the
/// second's shipping the directory: each host recorded it `root:root` at
/// `mode`, and the second's `rpm -V` flags `flags` on it, when given. The
/// merged ownership lists the path for `app`.
fn version_shipped_dir_export(mode: u32, flags: Option<&str>) -> Export {
    use inspectah_core::aggregate::merge_snapshots;
    use inspectah_core::types::Disposition;

    let host = |name: &str, nvra: &str, paths: &[&str]| {
        dir_host(name)
            .package(nvra, paths)
            .dir(VERSION_DIR, mode, ROOT, ROOT)
            .unmanaged("/opt/app/f", 0o644, ROOT, ROOT)
    };
    let old = host("app-old", "app-1.0-1.el9.x86_64", &["/usr/bin/app"]);
    let mut new = host(
        "app-new",
        "app-2.0-1.el9.x86_64",
        &["/usr/bin/app", VERSION_DIR],
    );
    if let Some(flags) = flags {
        new = new.directory_differs(VERSION_DIR, flags);
    }
    let (merged, _) = merge_snapshots(vec![scan_bundled(&old), scan_bundled(&new)], None, None)
        .unwrap_or_else(|e| panic!("the hosts merge: {e:?}"));
    let mut fleet = inspectah_pipeline::defaults::decide_fleet(merged);
    for item in &mut fleet
        .unmanaged_files
        .as_mut()
        .expect("an unmanaged section")
        .items
    {
        item.disposition = Disposition::included();
    }
    assert!(
        fleet
            .rpm
            .as_ref()
            .expect("an rpm section")
            .file_ownership
            .iter()
            .any(|o| o.package_name == "app" && o.paths.iter().any(|p| p == VERSION_DIR)),
        "precondition: the merged ownership lists {VERSION_DIR} for app"
    );
    export(&Built {
        name: "version-shipped-dir",
        snapshot: fleet,
        host: None,
    })
}

/// The directory [`version_shipped_dir_export`] builds.
const VERSION_DIR: &str = "/opt/app";

/// A directory only one host's version of an installed package ships is
/// no proof the build's version creates it, so the install `RUN` makes
/// it: unflagged at `0700`, and flagged by `rpm -V` at `0755`, where a
/// `chown` on a directory the build's version left out would fail.
#[test]
fn dir_only_one_hosts_package_version_ships_is_made_after_install() {
    for (mode, flags) in [(0o700, None), (0o755, Some(".M......."))] {
        let e = version_shipped_dir_export(mode, flags);
        let run = e.install_run();
        assert!(
            run.contains(&format!(
                "install -d -o root -g root -m {mode:05o} {VERSION_DIR}"
            )),
            "{mode:o}: {run}"
        );
        assert!(
            !run.contains(&format!("chown root:root {VERSION_DIR}")),
            "{mode:o}: {run}"
        );
    }
}

/// `/opt/app` as two hosts run the same `app.x86_64`, the second also
/// `app.i686`, which alone ships the directory, recorded `root:root` at
/// `0700`. The export includes `app.x86_64` and excludes `app.i686`.
fn other_arch_shipped_dir_export() -> Export {
    use inspectah_core::aggregate::merge_snapshots;
    use inspectah_core::types::Disposition;

    let host = |name: &str| {
        dir_host(name)
            .package("app-1.0-1.el9.x86_64", &["/usr/bin/app"])
            .dir(VERSION_DIR, 0o700, ROOT, ROOT)
            .unmanaged("/opt/app/f", 0o644, ROOT, ROOT)
    };
    // A second x86_64 package keeps x86_64 the host's architecture.
    let both = host("app-x86-64")
        .package("app-1.0-1.el9.i686", &[VERSION_DIR])
        .package("tool-1.0-1.el9.x86_64", &["/usr/bin/tool"]);
    let (merged, _) = merge_snapshots(
        vec![scan_bundled(&host("app-one")), scan_bundled(&both)],
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("the hosts merge: {e:?}"));
    let mut fleet = inspectah_pipeline::defaults::decide_fleet(merged);
    for item in &mut fleet
        .unmanaged_files
        .as_mut()
        .expect("an unmanaged section")
        .items
    {
        item.disposition = Disposition::included();
    }
    let rpm = fleet.rpm.as_mut().expect("an rpm section");
    let mut arches = Vec::new();
    for pkg in rpm.packages_added.iter_mut().filter(|p| p.name == "app") {
        assert!(
            pkg.aggregate
                .as_ref()
                .is_none_or(|a| a.other_payload_counts.is_empty()),
            "precondition: one copy of app.{} on every host",
            pkg.arch
        );
        pkg.disposition = if pkg.arch == "x86_64" {
            Disposition::included()
        } else {
            Disposition::excluded()
        };
        arches.push(pkg.arch.clone());
    }
    arches.sort();
    assert_eq!(arches, ["i686", "x86_64"], "precondition: two app rows");
    export(&Built {
        name: "other-arch-shipped-dir",
        snapshot: fleet,
        host: None,
    })
}

/// A directory only an architecture the build leaves out ships is no
/// proof the installed one creates it: the install `RUN` makes it.
#[test]
fn dir_only_another_arch_ships_is_made_after_install() {
    let run = other_arch_shipped_dir_export().install_run();
    assert!(
        run.contains(&format!(
            "install -d -o root -g root -m 00700 {VERSION_DIR}"
        )),
        "{run}"
    );
    assert!(
        !run.contains(&format!("chown root:root {VERSION_DIR}")),
        "{run}"
    );
}

/// A directory no build instruction can name gets no directory command;
/// its refused-path row is the only record of it.
#[test]
fn refused_directory_gets_no_command() {
    let e = dir_export(
        dir_host("refused-dir")
            .package("nginx-1.20-1.el9.x86_64", &["/usr/sbin/nginx"])
            .dir("/opt/it's", 0o700, ROOT, ROOT)
            .unmanaged("/opt/it's/x", 0o640, ROOT, ROOT),
    );
    assert!(
        !e.containerfile
            .lines()
            .any(|l| !l.trim_start().starts_with('#')
                && l.contains("it's")
                && (l.contains("install -d") || l.contains("chmod") || l.contains("chown"))),
        "{}",
        e.containerfile
    );
    assert!(
        e.plan.rows.iter().any(
            |r| matches!(r, NoticeRow::RefusedPath { path, .. } if path.as_str() == "/opt/it's")
        ),
        "{:#?}",
        e.plan.rows
    );
}

/// An unheld `0700` parent above an account-owned child: the parent's
/// `install -d` comes first.
#[test]
fn parent_made_before_account_child() {
    let e = dir_export(
        dir_host("parent-child")
            .package("nginx-1.20-1.el9.x86_64", &["/usr/sbin/nginx"])
            .dir("/opt/app", 0o700, ROOT, ROOT)
            .dir("/opt/app/data", 0o750, APPSVC, APPGRP)
            .unmanaged("/opt/app/data/f", 0o640, APPSVC, APPGRP),
    );
    let tail = e.install_tail();
    assert!(
        tail.contains(
            "install -d -o root -g root -m 00700 /opt/app && install -d -o appsvc -g appgrp -m 00750 /opt/app/data"
        ),
        "{tail}"
    );
}

/// A directory a package lists only as `%ghost` is not created by it:
/// the install `RUN` makes it.
#[test]
fn ghost_dir_made() {
    let e = dir_export(
        dir_host("ghost")
            .package("app-1.0-1.el9.x86_64", &["/etc/app/run"])
            .ghost("/etc/app/run")
            .dir("/etc/app/run", 0o750, ROOT, ROOT)
            .file("/etc/app/run/state.conf", "s = 1\n", 0o644, ROOT, ROOT),
    );
    let tail = e.install_tail();
    assert!(
        tail.contains("install -d -o root -g root -m 00750 /etc/app/run"),
        "{tail}"
    );
    assert!(!tail.contains("chown root:root /etc/app/run"), "{tail}");
}

/// The host for the early `COPY` rows: a key under `/opt/vendor/keys`,
/// copied before the packages, with `/opt/vendor` `owner:group mode` on
/// the host and shipped by a package the build installs.
fn vendor_key_host(name: &str, uid: u32, gid: u32, mode: u32) -> Host {
    let repo = format!("{VENDOR_REPO}gpgkey=file:///opt/vendor/keys/RPM-GPG-KEY-vendor\n")
        .replace("gpgcheck=0", "gpgcheck=1");
    dir_host(name)
        .file("/etc/yum.repos.d/vendor.repo", &repo, 0o644, ROOT, ROOT)
        .package("vendor-dirs-1.0-1.el9.noarch", &["/opt/vendor"])
        .dir("/opt/vendor", mode, uid, gid)
        .dir("/opt/vendor/keys", 0o755, ROOT, ROOT)
        .file(
            "/opt/vendor/keys/RPM-GPG-KEY-vendor",
            "-----BEGIN PGP PUBLIC KEY BLOCK-----\n",
            0o644,
            ROOT,
            ROOT,
        )
}

/// The line index of the early directory `RUN` in `e`, after asserting it
/// is `expected` and stands directly before the first `COPY` ahead of the
/// packages (the repository `COPY` here), and before the key `COPY`.
fn early_run_at(e: &Export, expected: &str) -> usize {
    let lines: Vec<&str> = e.containerfile.lines().collect();
    let first_copy = lines
        .iter()
        .position(|l| l.starts_with("COPY config/"))
        .unwrap_or_else(|| panic!("no early COPY:\n{}", e.containerfile));
    let key_copy = lines
        .iter()
        .position(|l| *l == "COPY config/opt/vendor/keys/ /opt/vendor/keys/")
        .unwrap_or_else(|| panic!("no key COPY:\n{}", e.containerfile));
    assert_eq!(lines[first_copy - 1], expected, "{}", e.containerfile);
    assert!(first_copy <= key_copy, "{}", e.containerfile);
    first_copy - 1
}

/// A key copied before the install into `/opt/vendor/keys`, `/opt/vendor`
/// `root:root 0700` and shipped so by an installed package: the early
/// `RUN` makes it before the first `COPY` ahead of the packages, and the
/// install `RUN` writes nothing for it. With the package shipping it at
/// `0755`, the install `RUN` also corrects it.
#[test]
fn early_copy_dir_made_before_copy() {
    for (case, differs) in [("matches", false), ("differs", true)] {
        let mut host = vendor_key_host(case, ROOT, ROOT, 0o700);
        if differs {
            host = host.directory_differs("/opt/vendor", ".M.......");
        }
        let e = dir_export(host);
        early_run_at(&e, "RUN install -d -o root -g root -m 00700 /opt/vendor");
        let tail = e.install_tail();
        assert!(!tail.contains("install -d"), "{case}: {tail}");
        assert_eq!(
            tail.contains("chown root:root /opt/vendor && chmod 00700 /opt/vendor"),
            differs,
            "{case}: {tail}"
        );
    }
}

/// A package directory at `2770` whose final mode is `0700`: `chown` to
/// both subjects, then a five-digit `chmod` that clears setgid.
#[test]
fn setgid_package_dir_cleared() {
    let e = dir_export(
        dir_host("setgid-cleared")
            .package("shared-1.0-1.el9.x86_64", &["/etc/shared"])
            .dir("/etc/shared", 0o700, ROOT, ROOT)
            .directory_differs("/etc/shared", ".M....G..")
            .file("/etc/shared/a.conf", "a = 1\n", 0o644, ROOT, ROOT),
    );
    let tail = e.install_tail();
    assert!(
        tail.contains("chown root:root /etc/shared && chmod 00700 /etc/shared"),
        "{tail}"
    );
}

/// The setgid tree of § 11.1: a package's `/opt/shared` at
/// `root:appgrp 02775`; below it `/opt/shared/priv` `0750`, `/opt/shared/a`
/// `0755` above `/opt/shared/a/b` `0700`, and `/opt/shared/links` `0755`
/// holding only links. Every directory between the setgid parent and a
/// made one is made, parents first, the link-only one before the
/// unmanaged `mkdir -p`. Under a `0755` parent, nothing is made for the
/// `0755` ones.
#[test]
fn made_under_a_setgid_parent() {
    let tree = |name: &str, mode: u32, gid: u32| {
        dir_host(name)
            .package("shared-1.0-1.el9.x86_64", &["/opt/shared"])
            .dir("/opt/shared", mode, ROOT, gid)
            .unmanaged("/opt/shared/f", 0o640, ROOT, gid)
            .dir("/opt/shared/priv", 0o750, ROOT, ROOT)
            .unmanaged("/opt/shared/priv/f", 0o600, ROOT, ROOT)
            .dir("/opt/shared/a", 0o755, ROOT, ROOT)
            .dir("/opt/shared/a/b", 0o700, ROOT, ROOT)
            .unmanaged("/opt/shared/a/b/f", 0o600, ROOT, ROOT)
            .dir("/opt/shared/links", 0o755, ROOT, ROOT)
            .unmanaged("/opt/lib/x", 0o644, ROOT, ROOT)
            .link("/opt/shared/links/current", "/opt/lib/x", ROOT, ROOT)
    };
    let e = dir_export(tree("setgid", 0o2775, APPGRP));
    let tail = e.install_tail();
    let at = |needle: &str| {
        tail.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} is not in: {tail}"))
    };
    at("install -d -o root -g root -m 00750 /opt/shared/priv");
    assert!(
        at("install -d -o root -g root -m 00755 /opt/shared/a ")
            < at("install -d -o root -g root -m 00700 /opt/shared/a/b"),
        "{tail}"
    );
    at("install -d -o root -g root -m 00755 /opt/shared/links");
    assert!(!names(&tail, "/opt/shared"), "{tail}");
    let made = e.at("install -d -o root -g root -m 00755 /opt/shared/links");
    let mkdir = e.at("mkdir -p -- '/opt/shared/links'");
    assert!(made < mkdir, "{}", e.containerfile);

    let plain = dir_export(tree("plain", 0o755, ROOT));
    let tail = plain.install_tail();
    assert!(!names(&tail, "/opt/shared/a"), "{tail}");
    assert!(!names(&tail, "/opt/shared/links"), "{tail}");
    assert!(
        tail.contains("install -d -o root -g root -m 00700 /opt/shared/a/b"),
        "{tail}"
    );
}

/// No install line: the same commands in one `RUN`, opened by the
/// `verify-base.sh` call, before the first `COPY` after the packages.
#[test]
fn no_install_line_directory_run() {
    let e = dir_export(
        Host::new("no-install")
            .file("/etc/passwd", PASSWD, 0o644, ROOT, ROOT)
            .file("/etc/group", GROUP, 0o644, ROOT, ROOT)
            .dir("/opt/app", 0o700, ROOT, ROOT)
            .unmanaged("/opt/app/f", 0o644, ROOT, ROOT),
    );
    assert!(
        !e.containerfile.contains("dnf install"),
        "{}",
        e.containerfile
    );
    let runs = e.runs();
    let run = runs
        .iter()
        .find(|r| r.contains("install -d"))
        .unwrap_or_else(|| panic!("no directory RUN:\n{}", e.containerfile));
    assert_eq!(
        run,
        &format!("RUN {VERIFY_CALL} && install -d -o root -g root -m 00700 /opt/app"),
        "{}",
        e.containerfile
    );
    let at = e.at(run.split(" && install").next().expect("the call"));
    assert!(
        e.containerfile[at..].contains("\nCOPY unmanaged/opt/app/"),
        "{}",
        e.containerfile
    );
}

/// An image-delivered local user owns a made directory. On a single
/// host the install `RUN` names it by the users block's fixed uid and
/// gid; with no fixed uid, `root` and the late-account row. In a fleet,
/// whose accounts phase creates it first, by name.
#[test]
fn image_delivered_single_host_install_d() {
    use inspectah_core::aggregate::merge_snapshots;
    use inspectah_core::types::users::LocalUserDelivery;

    let host = || {
        dir_host("image-user")
            .package("nginx-1.20-1.el9.x86_64", &["/usr/sbin/nginx"])
            .dir("/opt/ua", 0o700, APPUSER, APPUSER)
            .unmanaged("/opt/ua/f", 0o600, APPUSER, APPUSER)
    };
    let built = |snapshot: InspectionSnapshot, host: Host| Built {
        name: "image-user",
        snapshot,
        host: Some(host),
    };

    let mut snap = scan(&host());
    set_delivery(&mut snap, LocalUserDelivery::Image);
    let e = export(&built(snap.clone(), host()));
    let tail = e.install_tail();
    assert!(
        tail.contains("install -d -o 1001 -g 1001 -m 00700 /opt/ua"),
        "{tail}"
    );

    set_user(&mut snap, "appuser", "uid", serde_json::json!(0));
    let e = export(&built(snap, host()));
    let tail = e.install_tail();
    assert!(
        tail.contains("install -d -o root -g ") && tail.contains(" -m 00700 /opt/ua"),
        "{tail}"
    );
    assert!(
        e.plan.rows.iter().any(|r| matches!(
            r,
            NoticeRow::FirstLayerDirectory {
                path,
                cause: FirstLayerCause::LateAccount { name: n, .. },
            } if path.as_str() == "/opt/ua" && n.as_str() == "appuser"
        )),
        "{:?}",
        e.plan.rows
    );
    let rows = e.rows("/opt/ua");
    assert!(
        rows.iter()
            .any(|r| r.contains("; the install RUN makes it `root:")
                && r.contains(
                    " 0700`, with root for an account that does not exist yet, so the first layer \
                 holds root and the chown after the last COPY restores the image's \
                 `appuser:appuser`"
                )),
        "{rows:?}\n{}",
        e.audit
    );

    let other = Host::new("image-user-b")
        .file("/etc/passwd", PASSWD, 0o644, ROOT, ROOT)
        .file("/etc/group", GROUP, 0o644, ROOT, ROOT)
        .package("setup-2.13.7-10.el9.noarch", &["/etc/passwd", "/etc/group"]);
    let (merged, _) = merge_snapshots(
        vec![scan_bundled(&host()), scan_bundled(&other)],
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("the hosts merge: {e:?}"));
    let mut fleet = inspectah_pipeline::defaults::decide_fleet(merged);
    for item in &mut fleet
        .unmanaged_files
        .as_mut()
        .expect("an unmanaged section")
        .items
    {
        item.disposition = inspectah_core::types::Disposition::included();
    }
    set_delivery(&mut fleet, LocalUserDelivery::Image);
    let e = export(&Built {
        name: "image-user-fleet",
        snapshot: fleet,
        host: None,
    });
    assert!(
        e.runs()
            .iter()
            .any(|r| r.contains("install -d -o appuser -g appuser -m 00700 /opt/ua")),
        "{}",
        e.containerfile
    );
}

/// An installed package ships a directory an image-delivered local user
/// with no fixed uid owns, at another owner and mode: the install `RUN`'s
/// correction writes `root` for the user, and the first-writer row says
/// so rather than claiming the image's owner.
#[test]
fn image_delivered_late_account_package_dir_fixed() {
    use inspectah_core::types::users::LocalUserDelivery;

    let host = || {
        dir_host("image-user-fix")
            .package("nginx-1.20-1.el9.x86_64", &["/usr/sbin/nginx", "/opt/ua"])
            .dir("/opt/ua", 0o700, APPUSER, APPUSER)
            .directory_differs("/opt/ua", ".M...UG..")
            .unmanaged("/opt/ua/f", 0o600, APPUSER, APPUSER)
    };
    let mut snap = scan(&host());
    set_delivery(&mut snap, LocalUserDelivery::Image);
    set_user(&mut snap, "appuser", "uid", serde_json::json!(0));
    let e = export(&Built {
        name: "image-user-fix",
        snapshot: snap,
        host: Some(host()),
    });
    let run = e.install_run();
    assert!(
        run.contains("chown root:") && run.contains(" /opt/ua && chmod 00700 /opt/ua"),
        "{run}"
    );
    let rows = e.rows("/opt/ua");
    assert!(
        rows.iter().any(|r| r.contains(
            "first written by package `nginx`, which the image installs; the package ships it \
             with another owner or mode, and the install RUN sets it to `root:"
        ) && r.contains(
            " 0700`, with root for an account that does not exist yet, so the first layer \
             holds root and the chown after the last COPY restores the image's \
             `appuser:appuser`"
        )),
        "{rows:?}\n{}",
        e.audit
    );
}

/// An account a package the build installs creates, named by a directory
/// command before an early `COPY`, does not exist yet: `root` there, with
/// the late-account row (§ 7.11).
#[test]
fn package_account_before_early_copy_is_root() {
    let host = vendor_key_host("pkg-account-early", APPSVC, APPSVC, 0o750)
        .package(
            "appsvc-1.0-1.el9.x86_64",
            &["/usr/lib/sysusers.d/appsvc.conf"],
        )
        .file(
            "/usr/lib/sysusers.d/appsvc.conf",
            APPSVC_SYSUSERS,
            0o644,
            ROOT,
            ROOT,
        );
    let e = dir_export(host);
    assert!(
        matches!(
            e.account(Namespace::User, "appsvc"),
            Some(AccountPlan::PackageCreates { .. })
        ),
        "{:?}",
        e.plan.accounts()
    );
    early_run_at(&e, "RUN install -d -o root -g root -m 00750 /opt/vendor");
    assert!(
        e.plan.rows.iter().any(|r| matches!(
            r,
            NoticeRow::FirstLayerDirectory {
                path,
                cause: FirstLayerCause::LateAccount { name: n, .. },
            } if path.as_str() == "/opt/vendor" && n.as_str() == "appsvc"
        )),
        "{:?}",
        e.plan.rows
    );
    let rows = e.rows("/opt/vendor");
    assert!(
        rows.iter().any(|r| r.contains(
            "first written by a COPY ahead of the packages; a RUN before that COPY makes it \
             `root:root 0750`, with root for an account that does not exist yet, so the first \
             layer holds root and the chown after the last COPY restores the image's \
             `appsvc:appsvc`"
        )),
        "{rows:?}\n{}",
        e.audit
    );
}

/// The rpm RHEL 9 ships, which does not apply a package's sysusers.d
/// files at install.
const RHEL9_RPM: &str = "4.16.1.3";
/// The rpm RHEL 10 ships, which does.
const RHEL10_RPM: &str = "4.19.1.1";

/// [`package_account_before_early_copy_is_root`]'s host with `appsvc`'s
/// package in the base rather than installed, the base holding no
/// `appsvc` account, and the base's rpm at `rpm`, or no rpm version in
/// the base facts.
fn base_package_account_early_export(rpm: Option<&str>) -> Export {
    let host = vendor_key_host("base-pkg-account-early", APPSVC, APPSVC, 0o750)
        .package(
            "appsvc-1.0-1.el9.x86_64",
            &["/usr/lib/sysusers.d/appsvc.conf"],
        )
        .file(
            "/usr/lib/sysusers.d/appsvc.conf",
            APPSVC_SYSUSERS,
            0o644,
            ROOT,
            ROOT,
        );
    let mut snapshot = scan(&host);
    snapshot
        .rpm
        .as_mut()
        .expect("an rpm section")
        .packages_added
        .retain(|p| p.name != "appsvc");
    let base = snapshot.baseline.as_mut().expect("a baseline");
    let mut in_base = vec![("appsvc", "1.0")];
    in_base.extend(rpm.map(|version| ("rpm", version)));
    for (package, version) in in_base {
        base.packages.insert(
            format!("{package}.x86_64"),
            BaselinePackageEntry {
                name: package.into(),
                epoch: None,
                version: version.into(),
                release: "1.el9".into(),
                arch: "x86_64".into(),
            },
        );
    }
    export(&Built {
        name: "base-pkg-account-early",
        snapshot,
        host: Some(host),
    })
}

/// An account a package already in the base creates, where the base's
/// rpm did not apply that package's sysusers.d file (rpm before 4.19, or
/// no rpm version in the base facts), does not exist until the
/// `systemd-sysusers` line after the packages: a directory command
/// before an early `COPY` writes `root` for it, with the late-account
/// row, and the ownership block after the sysusers line restores it.
/// On an rpm 4.19 base the package created it when the base was built,
/// so the early `RUN` names it.
#[test]
fn base_package_account_before_early_copy() {
    for (case, rpm) in [("RHEL 9 base", Some(RHEL9_RPM)), ("no rpm version", None)] {
        let e = base_package_account_early_export(rpm);
        assert!(
            matches!(
                e.account(Namespace::User, "appsvc"),
                Some(AccountPlan::PackageCreates { package, .. }) if package == "appsvc"
            ),
            "{case}: {:?}",
            e.plan.accounts()
        );
        let early = early_run_at(&e, "RUN install -d -o root -g root -m 00750 /opt/vendor");
        assert!(
            e.plan.rows.iter().any(|r| matches!(
                r,
                NoticeRow::FirstLayerDirectory {
                    path,
                    cause: FirstLayerCause::LateAccount { name: n, package: Some(p), .. },
                } if path.as_str() == "/opt/vendor" && n.as_str() == "appsvc" && p == "appsvc"
            )),
            "{case}: {:?}",
            e.plan.rows
        );
        let lines: Vec<&str> = e.containerfile.lines().collect();
        let sysusers = lines
            .iter()
            .position(|l| l.contains("systemd-sysusers /usr/lib/sysusers.d/appsvc.conf"))
            .unwrap_or_else(|| panic!("{case}: no package sysusers line:\n{}", e.containerfile));
        let chown = lines
            .iter()
            .position(|l| l.contains("chown appsvc:appsvc /opt/vendor"))
            .unwrap_or_else(|| panic!("{case}: no chown of /opt/vendor:\n{}", e.containerfile));
        assert!(
            early < sysusers && sysusers < chown,
            "{case}:\n{}",
            e.containerfile
        );
        let rows = e.rows("/opt/vendor");
        assert!(
            rows.iter().any(|r| r.contains(
                "package `appsvc` creates user `appsvc` after the directory is made before a \
                 COPY ahead of the packages, so a deployed host has root for its owner"
            )),
            "{case}: {rows:?}"
        );
        assert_eq!(
            e.chown("/opt/vendor").as_deref(),
            Some("appsvc:appsvc"),
            "{case}:\n{}",
            e.containerfile
        );
    }

    let e = base_package_account_early_export(Some(RHEL10_RPM));
    early_run_at(
        &e,
        "RUN install -d -o appsvc -g appsvc -m 00750 /opt/vendor",
    );
    assert!(
        !e.plan.rows.iter().any(|r| matches!(
            r,
            NoticeRow::FirstLayerDirectory {
                cause: FirstLayerCause::LateAccount { .. },
                ..
            }
        )),
        "RHEL 10 base: {:?}",
        e.plan.rows
    );
    assert!(
        !e.containerfile
            .contains("systemd-sysusers /usr/lib/sysusers.d/appsvc.conf"),
        "RHEL 10 base:\n{}",
        e.containerfile
    );
}

/// The fixtures the directory rows build, each exported.
fn directory_fixtures() -> Vec<Export> {
    vec![
        dir_export(
            dir_host("fx-differs")
                .package("nginx-1.20-1.el9.x86_64", &["/etc/nginx/conf.d"])
                .dir("/etc/nginx/conf.d", 0o2750, ROOT, APPGRP)
                .directory_differs("/etc/nginx/conf.d", ".M....G..")
                .file(
                    "/etc/nginx/conf.d/site.conf",
                    "server {}\n",
                    0o644,
                    ROOT,
                    ROOT,
                ),
        ),
        dir_export(
            dir_host("fx-made")
                .package("nginx-1.20-1.el9.x86_64", &["/usr/sbin/nginx"])
                .dir("/opt/app", 0o700, ROOT, ROOT)
                .dir("/opt/app/data", 0o750, APPSVC, APPGRP)
                .unmanaged("/opt/app/data/f", 0o640, APPSVC, APPGRP),
        ),
        dir_export(vendor_key_host("fx-early", ROOT, ROOT, 0o700)),
    ]
}

/// Every directory command in every ownership fixture names both owner
/// and group, and gives a five-digit mode.
#[test]
fn every_directory_command_names_both_subjects() {
    let mut exports: Vec<Export> = matrix_snapshots().iter().map(export).collect();
    exports.extend(directory_fixtures());
    let mut seen = 0;
    for e in &exports {
        for run in e.runs() {
            for command in directory_commands(&run) {
                let words: Vec<&str> = command.split_whitespace().collect();
                let mode = match words[0] {
                    "install" => {
                        assert_eq!(
                            &words[1..7],
                            &["-d", "-o", words[3], "-g", words[5], "-m"],
                            "{command}"
                        );
                        assert!(!words[3].is_empty() && !words[5].is_empty(), "{command}");
                        Some(words[7])
                    }
                    "chown" => {
                        let pair = words[1];
                        let (owner, group) = pair
                            .split_once(':')
                            .unwrap_or_else(|| panic!("{command}: no group"));
                        assert!(!owner.is_empty() && !group.is_empty(), "{command}");
                        None
                    }
                    _ => Some(words[1]),
                };
                if let Some(mode) = mode
                    && (words[0] == "install" || run.contains(VERIFY_CALL))
                {
                    assert!(
                        mode.len() == 5 && mode.chars().all(|c| c.is_ascii_digit()),
                        "{command}"
                    );
                }
                seen += 1;
            }
        }
    }
    assert!(seen > 0, "no directory command was rendered");
}

/// Each directory command operand in the install `RUN`, and each
/// ancestor below its carried root, is on `verify-base.sh`'s list; a
/// link-only directory below a package's, with no `COPY` into either:
/// both listed.
#[test]
fn install_d_operands_listed() {
    let e = dir_export(
        dir_host("operands")
            .package("pkg-1.0-1.el9.x86_64", &["/opt/pkg"])
            .dir("/opt/pkg", 0o755, ROOT, ROOT)
            .dir("/opt/pkg/links", 0o700, ROOT, ROOT)
            .unmanaged("/opt/lib/x", 0o644, ROOT, ROOT)
            .link("/opt/pkg/links/current", "/opt/lib/x", ROOT, ROOT)
            .dir("/opt/app", 0o700, ROOT, ROOT)
            .dir("/opt/app/data", 0o750, APPSVC, APPGRP)
            .unmanaged("/opt/app/data/f", 0o640, APPSVC, APPGRP),
    );
    let listed: Vec<&str> = e
        .verify
        .lines()
        .filter_map(|l| l.strip_prefix("    "))
        .filter(|l| l.starts_with('/'))
        .collect();
    for dir in ["/opt/pkg", "/opt/pkg/links", "/opt/app", "/opt/app/data"] {
        assert!(listed.contains(&dir), "{dir} not in {listed:?}");
    }
    assert!(
        e.install_tail()
            .contains("install -d -o root -g root -m 00700 /opt/pkg/links"),
        "{}",
        e.install_tail()
    );
}

/// A package-created link at an ancestor of an `install -d` operand no
/// `COPY` writes stops the build at `verify-base.sh`, naming the link,
/// before any directory command runs (§ 11.2 "Link before directory
/// commands").
#[test]
fn package_link_stops_before_directory_commands() {
    use std::process::Command;

    let e = dir_export(
        dir_host("pkg-link")
            .package("pkg-1.0-1.el9.x86_64", &["/opt/pkg"])
            .dir("/opt/pkg", 0o755, ROOT, ROOT)
            .dir("/opt/pkg/links", 0o700, ROOT, ROOT)
            .unmanaged("/opt/lib/x", 0o644, ROOT, ROOT)
            .link("/opt/pkg/links/current", "/opt/lib/x", ROOT, ROOT),
    );
    let tail = e.install_tail();
    assert!(tail.contains("/opt/pkg/links"), "{tail}");

    let stub = tempfile::tempdir().expect("stub root");
    let root = stub.path().display().to_string();
    let image = format!("{root}/image");
    let bin = stub.path().join("bin");
    fs::create_dir_all(&bin).expect("bin");
    fs::create_dir_all(format!("{image}/opt/elsewhere")).expect("target");
    std::os::unix::fs::symlink(format!("{image}/opt/elsewhere"), format!("{image}/opt/pkg"))
        .expect("the package's link");
    fs::create_dir_all(stub.path().join("etc")).expect("etc");
    fs::write(
        stub.path().join("etc/os-release"),
        "ID=\"rhel\"\nVERSION_ID=\"\"\nPRETTY_NAME=\"stub\"\n",
    )
    .expect("os-release");
    for tool in ["install", "chown", "chmod"] {
        let path = bin.join(tool);
        fs::write(
            &path,
            format!("#!/bin/sh\nprintf '%s %s\\n' {tool} \"$*\" >> '{root}/calls.log'\n"),
        )
        .expect("stub");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod stub");
    }
    let rooted = |text: &str| {
        text.replace("/etc/os-release", &format!("{root}/etc/os-release"))
            .replace("/tmp/verify-base.sh", &format!("{root}/verify-base.sh"))
            .replace(" /opt/", &format!(" {image}/opt/"))
            .replace("\n    /opt/", &format!("\n    {image}/opt/"))
    };
    fs::write(stub.path().join("verify-base.sh"), rooted(&e.verify)).expect("the script");
    let chain = rooted(&format!("{VERIFY_CALL}{tail}"));
    let out = Command::new("bash")
        .arg("-c")
        .arg(&chain)
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("run the chain");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{chain}\n{stderr}");
    assert!(
        stderr.contains(&format!("{image}/opt/pkg is a symbolic link in this image")),
        "{stderr}"
    );
    assert!(
        !stub.path().join("calls.log").exists(),
        "a directory command ran: {}",
        fs::read_to_string(stub.path().join("calls.log")).unwrap_or_default()
    );
}

/// A base-held directory is staged at the base's mode, not the source
/// host's, and no directory command names it (§ 11.1 Ownership table).
#[test]
fn in_base_dir_staged_at_base_mode() {
    let e = dir_export(
        dir_host("in-base")
            .base_dir("/etc/sudoers.d", 0o750, ROOT, ROOT)
            .dir("/etc/sudoers.d", 0o700, ROOT, ROOT)
            .file(
                "/etc/sudoers.d/admins",
                "%wheel ALL=(ALL) ALL\n",
                0o440,
                ROOT,
                ROOT,
            ),
    );
    assert_eq!(e.staged_dir_mode("config/etc/sudoers.d"), 0o750);
    assert!(
        matches!(
            e.plan
                .directories()
                .get(&Destination::new("/etc/sudoers.d").expect("a path"))
                .map(|d| &d.first_layer),
            Some(FirstLayer::InBase {
                host_differs: Some(_)
            })
        ),
        "{:?}",
        e.plan.directories()
    );
    for run in e.runs_outside_ownership() {
        assert!(
            !directory_commands(&run)
                .iter()
                .any(|c| c.ends_with(" /etc/sudoers.d")),
            "{run}"
        );
    }
}

/// Whether the scan recorded `path`: it leaves out a `root:root 0755`
/// directory.
fn is_recorded(e: &Export, path: &str) -> bool {
    e.snap
        .ownership
        .as_ref()
        .is_some_and(|s| s.paths.keys().any(|d| d.as_str() == path))
}

/// A package ships `/etc/app` at `0700` and the host has it at the
/// `root:root 0755` the scan does not record: the install `RUN` still
/// corrects it to `0755`.
#[test]
fn unrecorded_package_dir_corrected_to_default() {
    let e = dir_export(
        dir_host("unrecorded-differs")
            .package("app-1.0-1.el9.x86_64", &["/etc/app"])
            .dir("/etc/app", 0o755, ROOT, ROOT)
            .directory_differs("/etc/app", ".M.......")
            .file("/etc/app/app.conf", "a = 1\n", 0o644, ROOT, ROOT),
    );
    assert!(!is_recorded(&e, "/etc/app"), "{:?}", e.snap.ownership);
    let run = e.install_run();
    assert!(
        run.ends_with("&& chown root:root /etc/app && chmod 00755 /etc/app"),
        "{run}"
    );
    assert_eq!(
        e.plan
            .directories()
            .get(&Destination::new("/etc/app").expect("a path"))
            .map(|d| &d.first_layer),
        Some(&FirstLayer::FixAfterInstall {
            package: "app".into()
        })
    );
}

/// A base-held directory the host has at the unrecorded `root:root 0755`,
/// while the base has it at `0750`: staged at the base's mode, with the
/// host's default metadata as the difference, and no directory command.
#[test]
fn unrecorded_in_base_dir_staged_at_base_mode() {
    let e = dir_export(
        dir_host("unrecorded-in-base")
            .base_dir("/etc/sudoers.d", 0o750, ROOT, ROOT)
            .dir("/etc/sudoers.d", 0o755, ROOT, ROOT)
            .file(
                "/etc/sudoers.d/admins",
                "%wheel ALL=(ALL) ALL\n",
                0o440,
                ROOT,
                ROOT,
            ),
    );
    assert!(!is_recorded(&e, "/etc/sudoers.d"), "{:?}", e.snap.ownership);
    assert_eq!(e.staged_dir_mode("config/etc/sudoers.d"), 0o750);
    let plan = e
        .plan
        .directories()
        .get(&Destination::new("/etc/sudoers.d").expect("a path"))
        .unwrap_or_else(|| panic!("no plan: {:?}", e.plan.directories()));
    assert_eq!(plan.final_metadata.mode.bits(), 0o750);
    match &plan.first_layer {
        FirstLayer::InBase {
            host_differs: Some(host),
        } => assert_eq!(host.mode.bits(), 0o755),
        other => panic!("{other:?}"),
    }
    for run in e.runs_outside_ownership() {
        assert!(
            !directory_commands(&run)
                .iter()
                .any(|c| c.ends_with(" /etc/sudoers.d")),
            "{run}"
        );
    }
}

/// `snap` with one renderable group, `name`, whose members are
/// `members`.
fn with_group(mut snap: InspectionSnapshot, name: &str, members: &[&str]) -> InspectionSnapshot {
    use inspectah_core::types::rpm::{GroupMembership, InstalledGroup};
    snap.rpm.as_mut().expect("an rpm section").installed_groups = Some(vec![InstalledGroup {
        name: name.into(),
        members: members.iter().map(|m| m.to_string()).collect(),
        optional_installed: vec![],
        membership: GroupMembership::Verified { missing: vec![] },
    }]);
    snap
}

/// The repo the disabled-repo package comes from, `enabled=0` on the
/// source host.
const DISABLED_REPO: &str = "[vendor-extras]\nname=Vendor extras\nbaseurl=https://vendor.example.com/extras\nenabled=0\ngpgcheck=0\n";

/// The correction of `/etc/extras`, which the disabled-repo package
/// ships at other metadata than the host's `root:root 0700`.
const EXTRAS_FIX: &str = "chown root:root /etc/extras && chmod 00700 /etc/extras";

/// `host` with the disabled repo and `extras`, a package from it that
/// ships `/etc/extras`, at `uid:gid mode` on the host and other metadata
/// in the package.
fn with_extras(host: Host, uid: u32, gid: u32, mode: u32) -> Host {
    host.file(
        "/etc/yum.repos.d/vendor-extras.repo",
        DISABLED_REPO,
        0o644,
        ROOT,
        ROOT,
    )
    .package("extras-1.0-1.el9.x86_64", &["/etc/extras"])
    .dir("/etc/extras", mode, uid, gid)
    .directory_differs("/etc/extras", ".M...UG..")
    .file("/etc/extras/x.conf", "x = 1\n", 0o644, ROOT, ROOT)
}

/// `host` scanned, with `extras` routed to the disabled repo and
/// `members` the members of the renderable group `App Tools`, and
/// exported.
fn extras_export(name: &'static str, host: Host, members: &[&str]) -> Export {
    let mut snapshot = scan(&host);
    for pkg in snapshot
        .rpm
        .as_mut()
        .expect("an rpm section")
        .packages_added
        .iter_mut()
        .filter(|p| p.name == "extras")
    {
        pkg.source_repo = "vendor-extras".into();
        pkg.repoless_annotation =
            "No repo source: repo 'vendor-extras' not in enabled repos".into();
    }
    if !members.is_empty() {
        snapshot = with_group(snapshot, "App Tools", members);
    }
    export(&Built {
        name,
        snapshot,
        host: Some(host),
    })
}

/// The one `RUN` that installs packages, after asserting there is only
/// one.
fn the_install_run(e: &Export) -> String {
    let runs: Vec<String> = e
        .runs()
        .into_iter()
        .filter(|r| r.starts_with("RUN dnf "))
        .collect();
    assert_eq!(runs.len(), 1, "{}", e.containerfile);
    runs.into_iter().next().expect("checked above")
}

/// Every package transaction is a command of the one install `RUN`, in
/// order: the disabled-repo install, the group install, then the plain
/// list. One cleanup follows them, then `verify-base.sh`, then every
/// directory command, among them the correction of a directory the
/// disabled-repo command's package ships.
#[test]
fn every_transaction_in_one_install_run() {
    let host = with_extras(dir_host("one-run"), ROOT, ROOT, 0o700)
        .package("app-1.0-1.el9.x86_64", &["/etc/app"])
        .dir("/etc/app", 0o700, ROOT, ROOT)
        .directory_differs("/etc/app", ".M.......")
        .file("/etc/app/app.conf", "a = 1\n", 0o644, ROOT, ROOT)
        .package("nginx-1.20-1.el9.x86_64", &["/usr/sbin/nginx"]);
    let e = extras_export("one-run", host, &["app"]);
    let run = the_install_run(&e);
    let at = |needle: &str| {
        run.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} not in: {run}"))
    };
    let order = [
        at("RUN dnf install -y --enablerepo=vendor-extras extras && dnf group install"),
        at("&& dnf group install -y \"App Tools\" && dnf install -y "),
        at(" nginx "),
        at("&& dnf clean all && rm -rf "),
        at(VERIFY_CALL),
        at(EXTRAS_FIX),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}: {run}");
    assert_eq!(run.matches("dnf clean all").count(), 1, "{run}");
    assert_eq!(run.matches("rm -rf").count(), 1, "{run}");
    assert_eq!(
        run.matches("--enablerepo=vendor-extras").count(),
        1,
        "{run}"
    );
    let (before, after) = run.split_once(VERIFY_CALL).expect("checked above");
    assert!(directory_commands(before).is_empty(), "{run}");
    assert!(after.contains(EXTRAS_FIX), "{run}");
    assert!(
        after.contains("chown root:root /etc/app && chmod 00700 /etc/app"),
        "{run}"
    );
    assert_eq!(
        e.runs_outside_ownership()
            .iter()
            .filter(|r| names(r, "/etc/extras"))
            .count(),
        1,
        "{}",
        e.containerfile
    );
}

/// With the disabled-repo install the only package transaction, its
/// section holds the install `RUN`, which still ends with the cleanup,
/// `verify-base.sh`, then the correction.
#[test]
fn one_transaction_run_checks_before_correction() {
    let host = with_extras(Host::new("one-command"), ROOT, ROOT, 0o700)
        .file("/etc/passwd", PASSWD, 0o644, ROOT, ROOT)
        .file("/etc/group", GROUP, 0o644, ROOT, ROOT);
    let e = extras_export("one-command", host, &[]);
    let run = the_install_run(&e);
    assert!(
        run.starts_with("RUN dnf install -y --enablerepo=vendor-extras extras && dnf clean all"),
        "{run}"
    );
    assert!(
        run.ends_with(&format!("/var/log/rhsm && {VERIFY_CALL} && {EXTRAS_FIX}")),
        "{run}"
    );
    let header = e.at("# === Packages from repos disabled on the source host (1) ===");
    assert!(header < e.at("RUN dnf install"), "{}", e.containerfile);
    assert!(
        !e.containerfile.contains(PACKAGES_HEADER),
        "{}",
        e.containerfile
    );
}

/// A directory the disabled-repo command's package ships, owned on the
/// host by an account a plain-list package creates: the correction runs
/// after every package is in, so it names the account, with no late
/// account row.
#[test]
fn package_account_resolves_in_the_install_run() {
    let host = with_extras(dir_host("late-creator"), APPSVC, APPSVC, 0o750)
        .package(
            "appsvc-1.0-1.el9.x86_64",
            &["/usr/lib/sysusers.d/appsvc.conf"],
        )
        .file(
            "/usr/lib/sysusers.d/appsvc.conf",
            APPSVC_SYSUSERS,
            0o644,
            ROOT,
            ROOT,
        );
    let e = extras_export("late-creator", host, &[]);
    assert!(
        matches!(
            e.account(Namespace::User, "appsvc"),
            Some(AccountPlan::PackageCreates { .. })
        ),
        "{:?}",
        e.plan.accounts()
    );
    let run = the_install_run(&e);
    let fix = "chown appsvc:appsvc /etc/extras && chmod 00750 /etc/extras";
    let at = |needle: &str| {
        run.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} not in: {run}"))
    };
    let order = [
        at("RUN dnf install -y --enablerepo=vendor-extras extras "),
        at("&& dnf install -y "),
        at(" appsvc "),
        at(VERIFY_CALL),
        at(fix),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}: {run}");
    assert!(
        !e.plan.rows.iter().any(|r| matches!(
            r,
            NoticeRow::FirstLayerDirectory {
                path,
                cause: FirstLayerCause::LateAccount { .. },
            } if path.as_str() == "/etc/extras"
        )),
        "{:?}",
        e.plan.rows
    );
}

/// The vendor-key host scanned from an image-based source, where `rpm
/// -Va` does not run: `/opt/vendor`, which the package the build installs
/// ships, is still made before the early `COPY`, and the audit says its
/// owner and mode were not compared, in the early `COPY`'s terms.
#[test]
fn early_copy_dir_not_compared_on_image_source() {
    use inspectah_core::types::os::SystemType;

    let host = vendor_key_host("image-source", ROOT, ROOT, 0o700);
    let mut snapshot = scan(&host);
    snapshot.system_type = SystemType::Bootc;
    snapshot
        .rpm
        .as_mut()
        .expect("an rpm section")
        .rpm_va
        .clear();
    let e = export(&Built {
        name: "image-source",
        snapshot,
        host: Some(host),
    });
    early_run_at(&e, "RUN install -d -o root -g root -m 00700 /opt/vendor");
    assert!(
        e.plan.rows.iter().any(|r| matches!(
            r,
            NoticeRow::FirstLayerDirectory {
                path,
                cause: FirstLayerCause::EarlyCopyNotCompared { package },
            } if path.as_str() == "/opt/vendor" && package == "vendor-dirs"
        )),
        "{:#?}",
        e.plan.rows
    );
    let rows = e.rows("/opt/vendor");
    assert!(
        rows.iter().any(|r| r.contains(
            "package `vendor-dirs`, which the image installs, ships it, but a COPY ahead of the \
             packages, or the RUN that makes the directory for it, holds it first; the scan has \
             no rpm -Va to compare the host's owner and mode with the package's, so a deployed \
             host keeps that first layer's owner and mode and the image may show the package's"
        )),
        "{rows:?}\n{}",
        e.audit
    );
}

/// As [`early_copy_dir_not_compared_on_image_source`], with `/opt/vendor`
/// at `root:root 0755`, which the scan does not record: the not-compared
/// row says the carried directory defaults to that, rather than only that
/// nothing was recorded.
#[test]
fn not_compared_unrecorded_dir_names_the_default() {
    use inspectah_core::types::os::SystemType;

    let host = vendor_key_host("image-source-default", ROOT, ROOT, 0o755);
    let mut snapshot = scan(&host);
    snapshot.system_type = SystemType::Bootc;
    snapshot
        .rpm
        .as_mut()
        .expect("an rpm section")
        .rpm_va
        .clear();
    let e = export(&Built {
        name: "image-source-default",
        snapshot,
        host: Some(host),
    });
    let rows: Vec<&str> = e
        .rows("/opt/vendor")
        .into_iter()
        .filter(|r| r.contains("no rpm -Va to compare"))
        .collect();
    assert_eq!(rows.len(), 1, "{}", e.audit);
    assert!(
        rows[0].starts_with(
            "- `/opt/vendor` (directory): no host ownership recorded, so the carried directory \
             defaults to `root:root 0755`;"
        ),
        "{}",
        rows[0]
    );
}

// ── The Ownership `RUN` (containerfile simplification spec § 7.4) ───

/// The `sssd` group's gid in the fixtures that carry `/etc/sssd`.
const SSSD: u32 = 995;

/// The Ownership section's comment, both lines (§ 7.4).
const OWNERSHIP_COMMENT: [&str; 2] = [
    "# COPY writes every directory and file as root and drops special bits.",
    "# These get the source host's owner and mode back.",
];

/// `host` with `getfacl` and `getcap` installed and finding nothing on
/// every carried root, so the notice has no detection rows.
fn clean_detections(host: Host) -> Host {
    let clean = || Tool::Runs {
        stdout: String::new(),
        stderr: String::new(),
        exit_code: 0,
    };
    ["/etc", "/opt", "/usr/local"]
        .into_iter()
        .fold(host, |host, root| {
            host.getfacl(root, clean()).getcap(root, clean())
        })
}

/// A host whose `sssd-common` package creates the `sssd` group through its
/// sysusers.d file and ships `/etc/sssd`, held at the package's own
/// `root:sssd 0750`, with a modified config file in it. `getfacl` and
/// `getcap` run clean, so the notice reports nothing.
fn sssd_host(name: &str) -> Host {
    clean_detections(dir_host(name))
        .file(
            "/etc/group",
            &format!("{GROUP}sssd:x:{SSSD}:\n"),
            0o644,
            ROOT,
            ROOT,
        )
        .package(
            "sssd-common-2.9.5-1.el9.x86_64",
            &["/etc/sssd", "/usr/lib/sysusers.d/sssd.conf"],
        )
        .file(
            "/usr/lib/sysusers.d/sssd.conf",
            &format!("g sssd {SSSD}\n"),
            0o644,
            ROOT,
            ROOT,
        )
        .dir("/etc/sssd", 0o750, ROOT, SSSD)
        .file("/etc/sssd/sssd.conf", "[sssd]\n", 0o600, ROOT, ROOT)
        .modified_config("/etc/sssd/sssd.conf")
}

impl Export {
    /// The Ownership section's lines that are not blank.
    fn ownership_lines(&self) -> Vec<&str> {
        self.ownership_block()
            .into_iter()
            .filter(|l| !l.is_empty())
            .collect()
    }

    /// The Ownership `RUN`, joined into one line; empty with none.
    fn ownership_run(&self) -> String {
        let block = self.ownership_block();
        block
            .iter()
            .position(|l| l.starts_with("RUN "))
            .map(|i| joined_run(&block, i))
            .unwrap_or_default()
    }

    /// The Ownership `RUN`'s commands, in order.
    fn ownership_commands(&self) -> Vec<String> {
        let run = self.ownership_run();
        run.strip_prefix("RUN ")
            .unwrap_or(&run)
            .split("&&")
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect()
    }

    /// The directories `verify-base.sh` lists.
    fn listed_directories(&self) -> Vec<&str> {
        self.verify
            .lines()
            .filter_map(|l| l.strip_prefix("    "))
            .filter(|l| l.starts_with('/'))
            .collect()
    }
}

/// `/etc/sssd` at `root:sssd 0750`, its package's own owner and mode: the
/// Ownership section is exactly § 7.10's after block, one plain `chown`,
/// and the audit names the package as the directory's first writer.
#[test]
fn owned_dir_chowned_after_copy() {
    let e = dir_export(sssd_host("sssd-owned"));
    assert_eq!(
        e.ownership_lines(),
        [
            OWNERSHIP_COMMENT[0],
            OWNERSHIP_COMMENT[1],
            "RUN chown root:sssd /etc/sssd"
        ],
        "{}",
        e.containerfile
    );
    assert!(
        !directory_commands(&e.install_run())
            .iter()
            .any(|c| c.ends_with(" /etc/sssd")),
        "{}",
        e.install_run()
    );
    let rows = e.rows("/etc/sssd");
    assert!(
        rows.iter().any(|r| r.contains(
            "first written by package `sssd-common`, which the image installs; that layer \
             already has the image's owner and mode"
        )),
        "{rows:?}\n{}",
        e.audit
    );
}

/// The `sssd` group's gid in a base whose `sssd` is not the host's
/// [`SSSD`].
const BASE_SSSD: u32 = 993;

/// The § 7.4 comment for a base-held directory the source host had at
/// other metadata, after the path.
const IN_BASE_COMMENT_TAIL: &str =
    "in the base. A deployed host keeps the base's first layer, which no later layer can change.";

/// The audit's first-writer tail for a base-held directory the host had
/// at the base's metadata.
const IN_BASE_MATCHES: &str = "the base's owner and mode match the source host's";

/// `host` scanned against a base that names `groups`, and exported.
fn base_named_export(host: Host, groups: &[(&str, u32)]) -> Export {
    let mut snapshot = scan(&host);
    let base = snapshot.baseline.as_mut().expect("a baseline");
    for (group, gid) in groups {
        base.accounts.groups.insert(name(group), *gid);
    }
    export(&Built {
        name: "in-base-by-name",
        snapshot,
        host: Some(host),
    })
}

/// A base-held directory compares with the source host's by account name
/// and mode, and by number only where the base names no account (§ 7.4):
/// the same `sssd` group at another gid is no difference, a mode is, and
/// an unnamed base gid is compared by number. Each case: the base's
/// directory, the groups the base names, and the expected comment, if
/// any.
#[test]
fn in_base_dir_compared_by_name() {
    struct Case {
        what: &'static str,
        host: Host,
        base_groups: &'static [(&'static str, u32)],
        path: &'static str,
        comment: Option<&'static str>,
    }
    let sshd = |host: Host| {
        host.dir("/etc/ssh/sshd_config.d", 0o700, ROOT, ROOT).file(
            "/etc/ssh/sshd_config.d/50-site.conf",
            "PermitRootLogin no\n",
            0o600,
            ROOT,
            ROOT,
        )
    };
    let cases = [
        Case {
            what: "same name, other gid, same mode",
            host: sssd_host("sssd-base-same").base_dir("/etc/sssd", 0o750, ROOT, BASE_SSSD),
            base_groups: &[("sssd", BASE_SSSD)],
            path: "/etc/sssd",
            comment: None,
        },
        Case {
            what: "same name, other gid, other mode",
            host: sssd_host("sssd-base-mode").base_dir("/etc/sssd", 0o755, ROOT, BASE_SSSD),
            base_groups: &[("sssd", BASE_SSSD)],
            path: "/etc/sssd",
            comment: Some("# /etc/sssd is 0750 on the source host and 0755"),
        },
        Case {
            what: "base names no group for its gid",
            host: sssd_host("sssd-base-unnamed").base_dir("/etc/sssd", 0o750, ROOT, BASE_SSSD),
            base_groups: &[],
            path: "/etc/sssd",
            comment: Some("# /etc/sssd is root:sssd 0750 on the source host and root:993 0750"),
        },
        Case {
            what: "root on both sides, other mode",
            host: sshd(clean_detections(dir_host("sshd-base-mode"))).base_dir(
                "/etc/ssh/sshd_config.d",
                0o755,
                ROOT,
                ROOT,
            ),
            base_groups: &[],
            path: "/etc/ssh/sshd_config.d",
            comment: Some("# /etc/ssh/sshd_config.d is 0700 on the source host and 0755"),
        },
    ];
    for case in cases {
        let e = base_named_export(case.host, case.base_groups);
        let comments: Vec<&str> = e
            .ownership_lines()
            .into_iter()
            .filter(|l| l.starts_with(&format!("# {} is ", case.path)))
            .collect();
        let expected: Vec<String> = case
            .comment
            .map(|c| format!("{c} {IN_BASE_COMMENT_TAIL}"))
            .into_iter()
            .collect();
        assert_eq!(comments, expected, "{}:\n{}", case.what, e.containerfile);
        let rows = e.rows(case.path);
        assert_eq!(
            rows.iter().any(|r| r.ends_with(IN_BASE_MATCHES)),
            case.comment.is_none(),
            "{}: {rows:?}\n{}",
            case.what,
            e.audit
        );
    }
}

/// A host with one carried file per file row of the § 11.1 Ownership
/// table, under directories nothing records.
fn file_rows_host() -> Host {
    dir_host("file-rows")
        .package(
            "appsvc-1.0-1.el9.x86_64",
            &["/usr/lib/sysusers.d/appsvc.conf"],
        )
        .file(
            "/usr/lib/sysusers.d/appsvc.conf",
            APPSVC_SYSUSERS,
            0o644,
            ROOT,
            ROOT,
        )
        .unmanaged("/usr/local/bin/root-helper", 0o4755, ROOT, ROOT)
        .unmanaged("/opt/odd/file", 0o040, ROOT, ROOT)
        .unmanaged("/opt/app/data.dat", 0o640, APPSVC, APPSVC)
        .unmanaged("/opt/app/bin/helper", 0o4750, APPSVC, APPGRP)
}

/// The Ownership `RUN`'s commands that name `path`, in order.
fn commands_for(e: &Export, path: &str) -> Vec<String> {
    e.ownership_commands()
        .into_iter()
        .filter(|c| c.split_whitespace().last() == Some(path))
        .collect()
}

/// A root-owned setuid file: `chmod 4755` and no `chown`.
#[test]
fn root_setuid_file_chmod_only() {
    let e = dir_export(file_rows_host());
    assert_eq!(
        commands_for(&e, "/usr/local/bin/root-helper"),
        ["chmod 4755 /usr/local/bin/root-helper"],
        "{}",
        e.ownership_run()
    );
}

/// A root-owned `0040` file, staged with `u+r`: `chmod 0040` and no
/// `chown`.
#[test]
fn root_0040_file_chmod_only() {
    let e = dir_export(file_rows_host());
    assert_eq!(
        commands_for(&e, "/opt/odd/file"),
        ["chmod 0040 /opt/odd/file"],
        "{}",
        e.ownership_run()
    );
}

/// An account's `0640` file: `chown -h` and no `chmod`.
#[test]
fn account_0640_file_chown_only() {
    let e = dir_export(file_rows_host());
    assert_eq!(
        commands_for(&e, "/opt/app/data.dat"),
        ["chown -h appsvc:appsvc /opt/app/data.dat"],
        "{}",
        e.ownership_run()
    );
}

/// An account's setuid file: `chown -h`, then the `chmod` that restores
/// the bit the `chown` clears.
#[test]
fn account_setuid_file_chown_then_chmod() {
    let e = dir_export(file_rows_host());
    assert_eq!(
        commands_for(&e, "/opt/app/bin/helper"),
        [
            "chown -h appsvc:appgrp /opt/app/bin/helper",
            "chmod 4750 /opt/app/bin/helper"
        ],
        "{}",
        e.ownership_run()
    );
}

/// Directories come first in the Ownership `RUN`, then the files, and no
/// command sets a directory's mode: the staged tree carries it.
#[test]
fn ownership_run_orders_directories_then_files() {
    let e = dir_export(file_rows_host().dir("/opt/app", 0o750, APPSVC, APPSVC).dir(
        "/opt/app/bin",
        0o700,
        ROOT,
        ROOT,
    ));
    let commands = e.ownership_commands();
    let first_file = commands
        .iter()
        .position(|c| c.starts_with("chown -h ") || c.starts_with("chmod "))
        .unwrap_or(commands.len());
    assert!(
        commands[..first_file]
            .iter()
            .all(|c| c.starts_with("chown ") && !c.starts_with("chown -h ")),
        "{commands:?}"
    );
    assert_eq!(
        commands[..first_file],
        ["chown appsvc:appsvc /opt/app"],
        "{commands:?}"
    );
    assert!(
        commands[first_file..]
            .iter()
            .all(|c| c.starts_with("chown -h ") || c.starts_with("chmod ")),
        "{commands:?}"
    );
    for dir in ["/opt/app", "/opt/app/bin"] {
        assert!(
            !commands
                .iter()
                .any(|c| c.starts_with("chmod ") && c.ends_with(&format!(" {dir}"))),
            "{commands:?}"
        );
    }
}

/// `/etc/sudoers.d` is `0700` on the host and `0750` in the base: one
/// comment naming both modes, no command anywhere, and an audit row
/// naming the base as its first writer.
#[test]
fn in_base_dir_differs_comment() {
    let e = dir_export(
        dir_host("in-base-differs")
            .base_dir("/etc/sudoers.d", 0o750, ROOT, ROOT)
            .dir("/etc/sudoers.d", 0o700, ROOT, ROOT)
            .file(
                "/etc/sudoers.d/admins",
                "%wheel ALL=(ALL) ALL\n",
                0o440,
                ROOT,
                ROOT,
            ),
    );
    let comment = "# /etc/sudoers.d is 0700 on the source host and 0750 in the base. A \
                   deployed host keeps the base's first layer, which no later layer can change.";
    assert_eq!(
        e.containerfile.lines().filter(|l| *l == comment).count(),
        1,
        "{}",
        e.containerfile
    );
    assert!(
        e.ownership_block().contains(&comment),
        "{}",
        e.containerfile
    );
    for run in e.runs() {
        assert!(!names(&run, "/etc/sudoers.d"), "{run}");
    }
    let rows = e.rows("/etc/sudoers.d");
    assert!(
        rows.iter().any(|r| r.contains("mode `0700`")
            && r.contains("the image gets `root:root 0750`")
            && r.contains("first written by the base image; a deployed host keeps the base's")),
        "{rows:?}\n{}",
        e.audit
    );
}

/// A base-held directory whose base owner is not root gets that owner
/// back after the `COPY`, never the source host's.
#[test]
fn in_base_dir_owner_is_the_bases() {
    let e = dir_export(
        dir_host("in-base-owner")
            .base_dir("/etc/appsvc", 0o750, ROOT, APPGRP)
            .dir("/etc/appsvc", 0o750, APPSVC, APPSVC)
            .file("/etc/appsvc/app.conf", "a = 1\n", 0o644, ROOT, ROOT),
    );
    assert_eq!(
        commands_for(&e, "/etc/appsvc"),
        [format!("chown root:{APPGRP} /etc/appsvc")],
        "{}",
        e.containerfile
    );
}

/// `appsvc` comes from a package the export leaves out (decision 14): its
/// file and directory are copied `root:root` with a comment, and no
/// `chown` names either.
#[test]
fn creator_not_in_image_comment_no_chown() {
    use inspectah_core::types::Disposition;

    let host = dir_host("creator-not-in-image")
        .package(
            "appsvc-1.0-1.el9.x86_64",
            &["/usr/lib/sysusers.d/appsvc.conf"],
        )
        .file(
            "/usr/lib/sysusers.d/appsvc.conf",
            APPSVC_SYSUSERS,
            0o644,
            ROOT,
            ROOT,
        )
        .dir("/etc/appsvc", 0o750, APPSVC, APPSVC)
        .file("/etc/appsvc/app.conf", "a = 1\n", 0o640, APPSVC, APPSVC);
    let mut snapshot = scan(&host);
    for pkg in &mut snapshot
        .rpm
        .as_mut()
        .expect("an rpm section")
        .packages_added
    {
        if pkg.name == "appsvc" {
            pkg.disposition = Disposition::excluded();
        }
    }
    let e = export(&Built {
        name: "creator-not-in-image",
        snapshot,
        host: Some(host),
    });
    assert!(
        matches!(
            e.account(Namespace::User, "appsvc"),
            Some(AccountPlan::CreatorNotInImage { .. })
        ),
        "{:?}",
        e.plan.accounts()
    );
    let lines: Vec<&str> = e.containerfile.lines().collect();
    assert!(
        lines.windows(2).any(|w| w
            == [
                "# /etc/appsvc/app.conf: owned by appsvc on the source host; appsvc comes from",
                "# appsvc, which this image does not install.",
            ]),
        "{}",
        e.containerfile
    );
    for path in ["/etc/appsvc", "/etc/appsvc/app.conf"] {
        assert!(commands_for(&e, path).is_empty(), "{}", e.ownership_run());
    }
    assert!(!e.creates("appsvc"), "{}", e.containerfile);
}

/// A package directory `rpm -V` flags, owned by an account: the install
/// `RUN` corrects it, and the Ownership `RUN` gives the owner back after
/// the configuration `COPY` writes it `root:root` (§ 11.1 Ownership
/// table).
#[test]
fn package_dir_differs_chowned_after_copy_too() {
    let e = dir_export(
        sssd_host("sssd-differs")
            .dir("/etc/sssd", 0o700, ROOT, SSSD)
            .directory_differs("/etc/sssd", ".M.......")
            .file("/etc/sssd/sssd.conf", "[sssd]\n", 0o600, ROOT, ROOT),
    );
    assert!(
        e.install_tail()
            .ends_with("&& chown root:sssd /etc/sssd && chmod 00700 /etc/sssd"),
        "{}",
        e.install_tail()
    );
    assert_eq!(
        commands_for(&e, "/etc/sssd"),
        ["chown root:sssd /etc/sssd"],
        "{}",
        e.ownership_run()
    );
}

/// A root-owned directory gets no Ownership line, whatever its mode and
/// first writer.
#[test]
fn root_owned_dirs_get_no_ownership_line() {
    let e = dir_export(
        dir_host("root-dirs")
            .package("nginx-1.20-1.el9.x86_64", &["/etc/nginx/conf.d"])
            .dir("/etc/nginx/conf.d", 0o700, ROOT, ROOT)
            .file(
                "/etc/nginx/conf.d/site.conf",
                "server {}\n",
                0o644,
                ROOT,
                ROOT,
            )
            .dir("/opt/app", 0o700, ROOT, ROOT)
            .unmanaged("/opt/app/f", 0o644, ROOT, ROOT),
    );
    assert!(
        e.ownership_run().is_empty(),
        "{}",
        e.ownership_block().join("\n")
    );
    for dir in ["/etc/nginx/conf.d", "/opt/app"] {
        assert!(!e.block_names(dir), "{}", e.ownership_block().join("\n"));
    }
}

/// Every Ownership `RUN` operand's directory is on `verify-base.sh`'s
/// list: each directory a `chown` names, and each directory above a file
/// a `chown -h` or `chmod` names, up to its carried root (§ 7.2 check 1).
#[test]
fn ownership_operands_listed() {
    let e = dir_export(sssd_host("ownership-operands").unmanaged(
        "/opt/app/bin/helper",
        0o4755,
        ROOT,
        ROOT,
    ));
    assert!(
        e.ownership_commands()
            .iter()
            .any(|c| c == "chmod 4755 /opt/app/bin/helper"),
        "{}",
        e.ownership_run()
    );
    let listed = e.listed_directories();
    for dir in ["/etc/sssd", "/opt/app", "/opt/app/bin"] {
        assert!(listed.contains(&dir), "{dir} not in {listed:?}");
    }
}

/// Two hosts whose sysusers files share a name but declare `appsvc` at
/// different ids merge to one declaration, at the collector boundary: the
/// scan records only the declaring file's name, so their two votes count
/// together and beat a third host's `a.conf`, which would win a split
/// tie by name.
#[test]
fn same_sysusers_file_name_with_different_ids_is_one_declaration() {
    use inspectah_core::aggregate::merge_snapshots;
    use inspectah_core::types::ownership::UserLookup;

    let host = |hostname: &str, file: &str, line: &str| {
        dir_host(hostname)
            .file(
                &format!("/usr/lib/sysusers.d/{file}"),
                line,
                0o644,
                ROOT,
                ROOT,
            )
            .unmanaged("/opt/app/data.dat", 0o640, APPSVC, APPSVC)
    };
    let hosts = [
        host("decl-a", "x.conf", "u appsvc 985 \"App service\"\n"),
        host("decl-b", "x.conf", "u appsvc 975 \"App service\"\n"),
        host("decl-c", "a.conf", "u appsvc 985 \"App service\"\n"),
    ];
    let declared_by = |snap: &InspectionSnapshot| {
        let section = snap.ownership.as_ref().expect("an ownership section");
        match section.users.get(&name("appsvc")) {
            Some(UserLookup::Found(user)) => user.declared_by.clone(),
            other => panic!("appsvc: {other:?}"),
        }
    };
    let scans: Vec<InspectionSnapshot> = hosts.iter().map(scan_bundled).collect();
    let recorded: Vec<Option<String>> = scans.iter().map(declared_by).collect();
    assert_eq!(
        recorded,
        [
            Some("x.conf".to_string()),
            Some("x.conf".to_string()),
            Some("a.conf".to_string())
        ]
    );
    let (merged, _) =
        merge_snapshots(scans, None, None).unwrap_or_else(|e| panic!("the hosts merge: {e:?}"));
    let fleet = inspectah_pipeline::defaults::decide_fleet(merged);
    assert_eq!(declared_by(&fleet).as_deref(), Some("x.conf"));
}
