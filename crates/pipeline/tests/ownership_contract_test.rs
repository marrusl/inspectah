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
//! - T37's "no recorded uid" user: no collector writes a local user
//!   without a uid, and an aggregate's merged `ownership.paths` is
//!   empty (the convergence spec's), so its excluded user's file falls
//!   back as not recorded. Both stay unit tests in `render/ownership.rs`.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::ownership::{AccountRef, Mode, Ownership, PathRecord};
use inspectah_pipeline::build::extract::TarballExtractor;
use inspectah_pipeline::export_warning::ExportWarning;
use inspectah_pipeline::render::ownership::{
    FallbackCause, NoticeRow, OwnershipPlan, PlannedPath, SnapshotScope, Subject, SystemAccount,
    Uncreatable,
};
use inspectah_pipeline::render::ownership_notice::{after_deployment_notice, export_warnings};
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::render::unmanaged::bundle_unmanaged_files;
use inspectah_pipeline::render::users::DeliveryGap;
use inspectah_pipeline::render::{render_all, users};

#[path = "ownership_support/mod.rs"]
mod ownership_support;

use ownership_support::*;

/// The `/var` fragment the export stages.
const VAR_CONF: &str = "config/usr/lib/tmpfiles.d/inspectah-var.conf";
/// The tarball's top-level directory.
const TARBALL_PREFIX: &str = "export";
/// The Containerfile header of the package install.
const PACKAGES_HEADER: &str = "# === Packages (";
/// The Containerfile header of the directory block.
const DIRECTORY_HEADER: &str = "# === Carried Directories ===";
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
    create_tarball(&out, &tarball, TARBALL_PREFIX).expect("tarball");
    let read = |name: &str| fs::read_to_string(out.join(name)).unwrap_or_default();
    let plan = OwnershipPlan::from_snapshot(&snap, &Default::default());
    Export {
        containerfile: read("Containerfile"),
        members: members(&tarball),
        var_conf: read(VAR_CONF),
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

    /// The `owner:group` the ownership block's `chown -h` gives `path`.
    fn chown(&self, path: &str) -> Option<String> {
        operand_word(&self.ownership_block(), "chown -h ", path)
    }

    /// The mode the ownership block's `chmod` gives `path`.
    fn chmod(&self, path: &str) -> Option<String> {
        operand_word(&self.ownership_block(), "chmod ", path)
    }

    /// The directory block's lines: from its header to the next section.
    fn directory_block(&self) -> Vec<&str> {
        section_lines(&self.containerfile, DIRECTORY_HEADER)
    }

    /// The `owner:group` and the mode the directory block gives `path`.
    fn directory_set(&self, path: &str) -> (Option<String>, Option<String>) {
        let block = self.directory_block();
        (
            operand_word(&block, "chown -h ", path),
            operand_word(&block, "chmod ", path),
        )
    }

    /// The directory block sits after the package install and before
    /// the first `COPY` after it.
    fn assert_directory_block_placed(&self) {
        let header = self.at(DIRECTORY_HEADER);
        let install = self.at("dnf install");
        let first_copy = install
            + self.containerfile[install..]
                .find("\nCOPY ")
                .expect("a COPY after the packages");
        assert!(
            install < header && header < first_copy,
            "{}",
            self.containerfile
        );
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

    /// The accounts block's `RUN`.
    fn accounts_block(&self) -> Vec<&str> {
        run_after(&self.containerfile, "# Accounts carried files need")
    }

    /// The numeric guard's `RUN`.
    fn guards(&self) -> Vec<&str> {
        let marker = "# Accounts created at install";
        if self.containerfile.contains(marker) {
            run_after(&self.containerfile, marker)
        } else {
            Vec::new()
        }
    }
}

/// The word after `command` on the line of `lines` whose operands
/// include `path`: a `chown -h` pair or a `chmod` mode.
fn operand_word(lines: &[&str], command: &str, path: &str) -> Option<String> {
    lines.iter().find_map(|line| {
        let rest = line.split(command).nth(1)?;
        let mut words = rest.trim_end_matches(" \\").split(' ');
        let word = words.next()?;
        words
            .any(|w| w.trim_end_matches(';') == path)
            .then(|| word.to_string())
    })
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

/// The `RUN` instruction after `marker`, one line per element.
fn run_after<'a>(text: &'a str, marker: &str) -> Vec<&'a str> {
    let start = text
        .find(marker)
        .unwrap_or_else(|| panic!("{marker:?} is not rendered:\n{text}"));
    let mut lines = Vec::new();
    for line in text[start..].lines().skip_while(|l| !l.starts_with("RUN ")) {
        lines.push(line);
        if !line.ends_with('\\') {
            break;
        }
    }
    lines
}

/// `lines` as `/bin/sh -c` receives them: continuations folded, the
/// `RUN` keyword dropped.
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

// ── Sample image for the sysusers.d blocks (T17, T17a, T17b) ────────

/// A temporary image root with `usr/lib/sysusers.d`, account databases
/// and stub `getent`, `groupadd` and `useradd` that read and write them,
/// so the rendered accounts and sysusers blocks run against sample
/// files. Like the RHEL bases, it has no `etc/sysusers.d`.
struct Image {
    root: tempfile::TempDir,
}

impl Image {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("temp dir");
        for dir in ["usr/lib/sysusers.d", "bin", "tmp", "db"] {
            fs::create_dir_all(root.path().join(dir)).expect("create dir");
        }
        fs::write(
            root.path().join("db/passwd"),
            "root:x:0:0::/root:/bin/bash\n",
        )
        .expect("passwd");
        fs::write(root.path().join("db/group"), "root:x:0:\n").expect("group");
        let db = root.path().join("db");
        let db = db.display();
        let stubs = [
            ("getent", format!("grep \"^$2:\" '{db}'/\"$1\" || exit 2\n")),
            (
                "groupadd",
                // groupadd -r -g <gid> <name>
                format!("echo \"$4:x:$3:\" >> '{db}/group'\n"),
            ),
            (
                "useradd",
                // useradd -r -M -u <uid> -g <group> -d <home> -s <shell> <name>
                format!(
                    "gid=$(grep \"^$6:\" '{db}/group' | cut -d: -f3)\n\
                     echo \"${{11}}:x:$4:$gid::$8:${{10}}\" >> '{db}/passwd'\n"
                ),
            ),
        ];
        for (tool, body) in stubs {
            let path = root.path().join("bin").join(tool);
            fs::write(&path, format!("#!/bin/sh\n{body}")).expect("stub");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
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

    /// Run a folded `RUN` with every image path moved under this root.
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

/// Whether `sh` and `awk` are on `PATH`; prints why a check skips.
fn shell_tools_present(case: &str) -> bool {
    let ok = Command::new("sh")
        .arg("-c")
        .arg("command -v awk >/dev/null")
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("{case}: execution skipped, `sh` or `awk` is not on PATH");
    }
    ok
}

/// The sysusers block's `RUN`: the mirror prune, then the overrides.
fn sysusers_block(e: &Export) -> String {
    fold(&run_after(
        &e.containerfile,
        "# === System Account Declarations ===",
    ))
}

/// An image after the main export's accounts block ran, with `packages`
/// (file name, content) in `/usr/lib/sysusers.d`.
fn image_after_accounts(e: &Export, packages: &[(&str, &str)]) -> Image {
    let image = Image::new();
    let (ok, stderr) = image.run(&fold(&e.accounts_block()));
    assert!(ok, "the accounts block runs: {stderr}");
    for (file, content) in packages {
        image.write(&format!("usr/lib/sysusers.d/{file}"), content);
    }
    image
}

/// The mirror the accounts block writes.
const MIRROR: &str = "usr/lib/sysusers.d/inspectah-accounts.conf";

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
    ("T17b", t17b),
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

/// T1: group `named` at the host gid before the packages; `chown -h
/// root:named`; staged `0640`.
fn t1(m: &Matrix) {
    let e = m.main();
    assert!(e.at("groupadd -r -g 25 named") < e.at(PACKAGES_HEADER));
    assert_eq!(e.chown("/etc/named.conf").as_deref(), Some("root:named"));
    assert_eq!(e.mode("config/etc/named.conf"), 0o640);
}

/// T2: the system account at 985 before packages; the directory made
/// with its `chown -h` and five-digit `chmod` in the directory block,
/// after the packages and before the first `COPY`, and set again by the
/// ownership block.
fn t2(m: &Matrix) {
    let e = m.main();
    let packages = e.at(PACKAGES_HEADER);
    assert!(e.at("groupadd -r -g 985 appsvc") < packages);
    assert!(
        e.at("useradd -r -M -u 985 -g appsvc -d /var/lib/appsvc -s /sbin/nologin appsvc")
            < packages
    );
    assert_eq!(e.chown("/etc/appsvc").as_deref(), Some("appsvc:appsvc"));
    assert_eq!(e.chmod("/etc/appsvc").as_deref(), Some("00750"));
    e.assert_directory_block_placed();
    assert_eq!(
        e.directory_set("/etc/appsvc"),
        (Some("appsvc:appsvc".into()), Some("00750".into()))
    );
    // No package ships it, so only the build can tell whether the base
    // holds it: the block makes it when missing, and the row is
    // conditional.
    assert!(
        e.rows("/etc/appsvc").iter().any(|r| r.contains(
            "if the base image already holds this directory, a deployed host keeps the base's owner and mode"
        )),
        "{:?}",
        e.rows("/etc/appsvc")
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
/// `0600` and `0700`, the directory with an explicit `chown -h`; rows;
/// never `0644`.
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
    // A file's COPY writes it root:root; a directory is chowned
    // explicitly, so an image directory another layer made is reset.
    assert_eq!(e.chown("/etc/t4-unread.conf"), None);
    assert_eq!(e.chown("/etc/t4-dir").as_deref(), Some("root:root"));
    assert_eq!(e.mode("config/etc/t4-unread.conf"), 0o600);
    assert_eq!(e.chmod("/etc/t4-unread.conf"), None);
    assert_eq!(e.chmod("/etc/t4-dir").as_deref(), Some("00700"));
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
    assert_eq!(e.chmod("/etc/drop").as_deref(), Some("00775"));
    assert_eq!(e.chmod("/etc/spool").as_deref(), Some("01775"));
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
/// account line and no tmpfiles row, a required-accounts row; under
/// `Image` the users block creates the user.
fn t11(m: &Matrix) {
    let e = m.main();
    assert!(
        !e.accounts_block().iter().any(|l| l.contains("appuser")),
        "{:?}",
        e.accounts_block()
    );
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
/// override may use: `Refused`, no override, a row.
fn t13(m: &Matrix) {
    let e = m.main();
    let json: serde_json::Value =
        serde_json::from_str(&e.snap.to_validated_json().expect("serializes")).expect("parses");
    let loads = |v: &serde_json::Value| InspectionSnapshot::load(&v.to_string()).is_ok();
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
    for file in ["x.conf;curl x|sh;#.conf", ".conf", "-x.conf", "named"] {
        let mut v = json.clone();
        v["ownership"]["users"]["appsvc"]["declared_by"]["file"]["name"] = file.into();
        bad.push((format!("sysusers file name {file:?}"), v));
    }
    for (case, value) in &bad {
        assert!(!loads(value), "{case} loads");
    }

    let section = e.snap.ownership.as_ref().expect("section");
    let refsvc = serde_json::to_value(&section.users[&name("refsvc")]).expect("json");
    assert_eq!(
        refsvc["declared_by"]["file"],
        serde_json::json!({"kind": "refused", "host_name": REFUSED_SYSUSERS_NAME})
    );
    assert!(!e.containerfile.contains(REFUSED_SYSUSERS_NAME));
    assert_eq!(
        e.containerfile.matches("/etc/sysusers.d/").count(),
        e.containerfile
            .matches("/etc/sysusers.d/appsvc.conf")
            .count(),
        "only appsvc.conf is overridden"
    );
    assert!(
        e.audit.contains(&format!(
            "user `refsvc` is declared by `{REFUSED_SYSUSERS_NAME}`, a file name the build \
             cannot write, so no override pins it"
        )),
        "{}",
        e.audit
    );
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

/// The four guard checks for a provisioned `appuser` 1001:1001.
const APPUSER_GUARDS: [&str; 4] = [
    "getent passwd 1001 >/dev/null && [ \"$(getent passwd 1001 | cut -d: -f1)\" != appuser ]",
    "getent passwd appuser >/dev/null && [ \"$(getent passwd appuser | cut -d: -f3)\" != 1001 ]",
    "getent group 1001 >/dev/null && [ \"$(getent group 1001 | cut -d: -f1)\" != appuser ]",
    "getent group appuser >/dev/null && [ \"$(getent group appuser | cut -d: -f3)\" != 1001 ]",
];

/// T15: a local user's file: numeric with four guard checks and a row
/// under `Provisioning`; by name with no guard under `Image`.
fn t15(m: &Matrix) {
    let path = "/opt/tools/report.sh";
    let e = m.main();
    assert_eq!(e.chown(path).as_deref(), Some("1001:1001"));
    let guards = e.guards().join("\n");
    for check in APPUSER_GUARDS {
        assert!(guards.contains(check), "{check}:\n{guards}");
    }
    assert!(
        e.audit
            .contains("user `appuser`, uid 1001, primary group `appuser`, gid 1001")
    );

    let image = m.image();
    assert_eq!(image.chown(path).as_deref(), Some("appuser:appuser"));
    assert!(
        !image.guards().iter().any(|l| l.contains("appuser")),
        "{:?}",
        image.guards()
    );
}

/// T16: extracting the scan tarball keeps a `0600` config member's mode.
/// The refine download's half is in the refine crate. The export without
/// unmanaged links, which the extractor refuses (backlog item
/// `inspectah-build-rejects-tarballs-with-unmanaged-symlinks`).
fn t16(m: &Matrix) {
    let e = m.get("main-without-links");
    let out = tempfile::tempdir().expect("tempdir");
    TarballExtractor::new(out.path().to_path_buf())
        .extract(&e.tarball)
        .expect("extract");
    let extracted = fs::metadata(out.path().join("config/etc/ssh/sshd_config"))
        .expect("extracted")
        .permissions()
        .mode();
    assert_eq!(extracted & 0o7777, 0o600);
}

/// The host's sysusers.d files the sample image holds.
fn package_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("appsvc.conf", APPSVC_SYSUSERS),
        ("named.conf", NAMED_SYSUSERS),
        (REFUSED_SYSUSERS_NAME, REFUSED_SYSUSERS),
    ]
}

/// T17: an account the accounts block creates and a carried package
/// declares with no fixed id: one override that sets the uid and appends
/// the group; the override row with the freeze text; the override's
/// output and the pruned mirror, line by line.
fn t17(m: &Matrix) {
    let e = m.main();
    assert!(e.at("useradd -r -M -u 985 -g appsvc") < e.at(PACKAGES_HEADER));
    assert_eq!(
        e.containerfile
            .matches("if [ -e /usr/lib/sysusers.d/appsvc.conf ]")
            .count(),
        1
    );
    assert!(
        e.audit.contains(
            "- `/etc/sysusers.d/appsvc.conf` pins user `appsvc`, user `appwork`, group \
             `appgrp`, group `appsvc`. It replaces the package's whole file as of the \
             build; a host edit to it masks every later change to that file."
        ),
        "{}",
        e.audit
    );
    if !shell_tools_present("T17") {
        return;
    }
    let image = image_after_accounts(e, &package_files());
    let (ok, stderr) = image.run(&sysusers_block(e));
    assert!(ok, "the sysusers block runs: {stderr}");
    assert_eq!(
        image
            .read("etc/sysusers.d/appsvc.conf")
            .expect("the override is written"),
        "u appsvc 985 \"App service\" /var/lib/appsvc\n\
         u appwork 984:appgrp \"App worker\" /var/lib/appwork\n\
         g appgrp 990\n\
         g appsvc 985\n"
    );
    // The mirror keeps only accounts no package declares.
    assert_eq!(
        image.read(MIRROR).expect("the mirror stays"),
        "g app 991\n\
         g batchgrp 993\n\
         g postgres 26\n\
         g tmpgrp 982\n\
         u batchsvc 986:993 - /var/lib/batchsvc /sbin/nologin\n\
         u postgres 26:26 - /var/lib/pgsql /bin/bash\n\
         u tmpsvc 982:982 - /var/lib/tmpsvc /sbin/nologin\n"
    );
}

/// T17a: one package file declaring two planned accounts and a planned
/// group: one override, read once, no pin lost.
fn t17a(m: &Matrix) {
    let e = m.main();
    let overrides: Vec<_> = e
        .plan
        .overrides
        .iter()
        .filter(|o| o.file.as_str() == "appsvc.conf")
        .collect();
    assert_eq!(overrides.len(), 1, "{:?}", e.plan.overrides);
    let names = |set: &std::collections::BTreeSet<AccountName>| {
        set.iter()
            .map(|n| n.as_str().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&overrides[0].users), ["appsvc", "appwork"]);
    assert_eq!(names(&overrides[0].groups), ["appgrp", "appsvc"]);
    let block = sysusers_block(e);
    assert_eq!(
        block
            .matches("' /usr/lib/sysusers.d/appsvc.conf > /etc/sysusers.d/appsvc.conf")
            .count(),
        1,
        "the file is read once:\n{block}"
    );
    // The executed output, every pin in place, is T17's.
}

/// T17b: the mirror is pruned by namespace against what packages declare.
fn t17b(m: &Matrix) {
    let e = m.main();
    if !shell_tools_present("T17b") {
        return;
    }
    // Each case: the package file, and which of appsvc's lines the
    // mirror keeps.
    for (declares, keeps_user, keeps_group) in [
        ("g appsvc -\n", true, false),
        ("u appsvc 985:appgrp\n", false, true),
        ("u appsvc -\n", false, false),
    ] {
        let image = image_after_accounts(e, &[("other.conf", declares)]);
        let mirror = image
            .read(MIRROR)
            .expect("the accounts block writes the mirror");
        assert!(mirror.lines().any(|l| l == "g appsvc 985"), "{mirror}");
        assert!(
            mirror.lines().any(|l| l.starts_with("u appsvc 985:")),
            "{mirror}"
        );
        let (ok, stderr) = image.run(&sysusers_block(e));
        assert!(ok, "{declares}: {stderr}");
        let pruned = image.read(MIRROR).unwrap_or_default();
        assert_eq!(
            pruned.lines().any(|l| l.starts_with("u appsvc ")),
            keeps_user,
            "{declares}: {pruned}"
        );
        assert_eq!(
            pruned.lines().any(|l| l == "g appsvc 985"),
            keeps_group,
            "{declares}: {pruned}"
        );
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
    assert_eq!(e.chmod(path).as_deref(), Some("00750"));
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
/// content are filled and created.
fn t24(m: &Matrix) {
    let e = m.main();
    let section = e.snap.ownership.as_ref().expect("section");
    assert!(section.users.contains_key(&name("tmpsvc")));
    assert!(section.groups.contains_key(&name("tmpgrp")));
    let packages = e.at(PACKAGES_HEADER);
    assert!(e.at("groupadd -r -g 982 tmpgrp") < packages);
    assert!(e.at("useradd -r -M -u 982 -g tmpgrp") < packages);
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

/// T26: a directory account's file: numeric, guarded, a row, no account
/// or mirror line; its `/var` line numeric.
fn t26(m: &Matrix) {
    let e = m.main();
    assert_eq!(e.chown("/opt/t26/dir.dat").as_deref(), Some("70002:70002"));
    let guards = e.guards().join("\n");
    assert!(
        guards.contains("getent passwd 70002 >/dev/null")
            && guards.contains("getent passwd diruser >/dev/null"),
        "{guards}"
    );
    assert!(e.audit.contains(
        "- user `diruser`, uid 70002: a directory service serves it; files are owned by number"
    ));
    assert!(!e.accounts_block().iter().any(|l| l.contains("diruser")));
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

/// T28: mixed subjects resolve separately; guards only for the numeric
/// subject.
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
    let guards = e.guards().join("\n");
    assert!(!guards.contains("named"), "{guards}");
    assert!(!guards.contains(&ORPHAN.to_string()), "{guards}");
    assert!(guards.contains("getent group 1001 >/dev/null"), "{guards}");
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
/// host mode after the `chown` lines.
fn t30(m: &Matrix) {
    let e = m.main();
    let path = "/opt/t30/odd";
    assert_eq!(e.mode(&format!("unmanaged{path}")), 0o440);
    assert_eq!(e.chmod(path).as_deref(), Some("0040"));
    let block = e.ownership_block();
    let last_chown = block.iter().rposition(|l| l.contains("chown -h"));
    let chmod = block
        .iter()
        .position(|l| l.contains("chmod 0040 "))
        .expect("the chmod");
    assert!(last_chown.is_none_or(|c| c < chmod), "{block:?}");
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
               `getcap exited 1: getcap: /opt/t31: Permission denied`";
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
/// an explicit `root:root`, and again by the ownership block.
fn t32(m: &Matrix) {
    let e = m.main();
    assert_eq!(e.chmod("/opt/t32/shared").as_deref(), Some("02775"));
    assert_eq!(e.chmod("/opt/t32/tmp").as_deref(), Some("01777"));
    assert_eq!(e.chmod("/opt/t32/lost").as_deref(), Some("00700"));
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
    // The parent with no record is made `0755 root:root` when missing,
    // before its children.
    let block = e.directory_block();
    let at = |needle: &str| {
        block
            .iter()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} is not in:\n{}", block.join("\n")))
    };
    assert!(
        at(
            "if [ ! -e /opt/t32 ]; then mkdir /opt/t32 && chown -h root:root /opt/t32 && chmod 00755 /opt/t32; fi"
        ) < at("mkdir /opt/t32/lost "),
        "{}",
        block.join("\n")
    );
    assert!(
        e.rows("/opt/t32/lost")
            .iter()
            .any(|r| r.contains("setgid dropped")),
        "{:?}",
        e.rows("/opt/t32/lost")
    );
}

/// T33: the guard's name check is rendered, so a package that created
/// the local user at its own id stops the build (R10 runs it).
fn t33(m: &Matrix) {
    let guards = m.main().guards().join("\n");
    assert!(guards.contains(APPUSER_GUARDS[1]), "{guards}");
}

/// T34: each account in the accounts block is its own `if`.
fn t34(m: &Matrix) {
    let e = m.main();
    let block = e.accounts_block();
    let ifs = block.iter().filter(|l| l.contains("if ! getent ")).count();
    let fis = block
        .iter()
        .filter(|l| l.trim_start().starts_with("fi"))
        .count();
    assert_eq!(ifs, e.plan.create.len(), "{block:?}");
    assert_eq!(fis, e.plan.create.len(), "{block:?}");
    for line in block.iter().filter(|l| l.starts_with(" && ")) {
        assert!(line.starts_with(" && if ! getent "), "{line}");
    }
}

/// T35: every matrix snapshot round-trips, and together they hold each
/// listed variant.
fn t35(m: &Matrix) {
    let mut seen = String::new();
    for (name, e) in &m.exports {
        let text = e.snap.to_validated_json().expect("serializes");
        let loaded = InspectionSnapshot::load(&text).unwrap_or_else(|err| panic!("{name}: {err}"));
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
        r#""kind":"refused""#,
        r#""kind":"pinned""#,
        r#""kind":"unpinned""#,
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
        !e.guards()
            .iter()
            .any(|l| l.contains("getent passwd appweird") || l.contains("getent passwd 1005")),
        "{:?}",
        e.guards()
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
    // The owner falls back with no guard; its custom group stays
    // included, so provisioning places the group by number.
    assert_eq!(fleet.chown(LOCAL_USER_FILE), Some("root:1001".to_string()));
    assert!(
        !fleet.guards().iter().any(|l| l.contains("passwd appuser")),
        "{:?}",
        fleet.guards()
    );
}

/// T38: a system user's primary group enters the accounts block ahead of
/// it; a local or directory primary group stops the user.
fn t38(m: &Matrix) {
    let e = m.main();
    let group_at = e
        .plan
        .create
        .iter()
        .position(
            |a| matches!(a, SystemAccount::Group { name, gid: Some(993) } if name.as_str() == "batchgrp"),
        )
        .expect("batchgrp is created");
    let user_at = e
        .plan
        .create
        .iter()
        .position(|a| matches!(a, SystemAccount::User { name, primary_group, .. } if name.as_str() == "batchsvc" && primary_group.as_str() == "batchgrp"))
        .expect("batchsvc is created");
    assert!(group_at < user_at);
    assert!(e.at("groupadd -r -g 993 batchgrp") < e.at("useradd -r -M -u 986 -g batchgrp"));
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
            "its primary group `localgrp` is a local group, created after the accounts block"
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
/// made by the directory block at its host mode and set again by the
/// ownership block; the link is recreated and never an operand.
fn t40(m: &Matrix) {
    let e = m.main();
    assert!(matches!(e.record("/opt/t40"), PathRecord::Directory { .. }));
    assert!(matches!(e.record("/opt/t40/current"), PathRecord::Symlink));
    e.assert_directory_block_placed();
    assert_eq!(
        e.directory_set("/opt/t40"),
        (Some("root:root".into()), Some("00700".into()))
    );
    assert_eq!(e.chmod("/opt/t40").as_deref(), Some("00700"));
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
                !e.plan.create.iter().any(|a| match a {
                    SystemAccount::Group { name, .. } | SystemAccount::User { name, .. } =>
                        names(name.as_str()),
                }),
                "{case}: {:?}",
                e.plan.create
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
        // The numeric guards name a directory group, as for any file
        // it owns; no line creates one.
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
