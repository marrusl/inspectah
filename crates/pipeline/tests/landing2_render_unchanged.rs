//! The scan landing changes where unmanaged-file and `/var` ownership is
//! recorded, not what the export says about it.
//!
//! A collector-produced snapshot, built through the calls `scan.rs` makes,
//! with unmanaged files owned by non-root accounts or carrying a special
//! bit and `/var` directories with non-default ownership, renders the same
//! `/var` tmpfiles.d fragment, tarball members and modes, audit report and
//! HTML report as it did while the snapshot still recorded that ownership
//! on `UnmanagedFile.provenance` and `VarDirectory` itself. The insta
//! snapshots were recorded from the tree before those fields were removed.
//! The Containerfile snapshots have since moved on purpose: the render
//! landing's accounts and sysusers blocks create the fixture's system
//! account `svcsys`, and everything else in them is unchanged. The `/var`
//! fragment snapshots and the Containerfiles' `/var` block have moved on
//! purpose too: the fragment is sorted by path, takes its owner and group
//! from the ownership plan (names, `root` for a fallback), and gives the
//! directory the scan could not read a create-only line where the
//! Containerfile had a `RUN mkdir`.
//!
//! The unmanaged payloads are bundled from a host root holding them with
//! their host modes, as the scan's export path does, so the tarball's
//! `unmanaged/` members and modes are compared too. One `/var` directory
//! is owned by an id the host has no name for, which `stat` prints as
//! `UNKNOWN`.
//!
//! The host's one `/var` parent is `0755 root:root`, which both the old
//! and the new dedup drop. Its `/opt/app` is `0750 svcsys:svcsys`, so the
//! Containerfiles, audit report and HTML report have since moved on
//! purpose once more: the render makes that directory in the directory
//! block, sets it in the ownership block, and lists it in the notice.
//! The sysusers block's mirror prune has moved on purpose too: it keeps
//! a mirror line whose package declaration fixes another id.
//! The audit report's advisory lines and the HTML report's `/var` advisory
//! have moved on purpose too: each leads with its advisory's catalog label,
//! and the HTML one shows the stored rationale.
//! The Containerfiles have moved once more on purpose: the link checks that
//! opened the directory and ownership blocks are gone, since
//! `verify-base.sh` checks those directories once.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use inspectah_collect::accounts::index_host_accounts;
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::nonrpm::scan_unmanaged_files;
use inspectah_collect::inspectors::storage::StorageInspector;
use inspectah_collect::inspectors::users::UsersGroupsInspector;
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_pipeline::collect::{collect_shared, finish_ownership};
use inspectah_pipeline::render::render_all;
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::render::unmanaged::bundle_unmanaged_files;

/// One unmanaged file: path, uid, gid and mode as the host has them.
struct HostFile {
    path: &'static str,
    uid: u32,
    gid: u32,
    mode: u32,
}

/// The unmanaged files under `/opt/app`: a service account's script, a
/// root file in a non-root group, a setuid root helper, a file a system
/// account with no local-user row owns, and one plain root file.
const UNMANAGED: &[HostFile] = &[
    HostFile {
        path: "/opt/app/run.sh",
        uid: 1001,
        gid: 1001,
        mode: 0o750,
    },
    HostFile {
        path: "/opt/app/app.conf",
        uid: 0,
        gid: 1002,
        mode: 0o640,
    },
    HostFile {
        path: "/opt/app/helper",
        uid: 0,
        gid: 0,
        mode: 0o4755,
    },
    HostFile {
        path: "/opt/app/spool.db",
        uid: 985,
        gid: 985,
        mode: 0o600,
    },
    HostFile {
        path: "/opt/app/README",
        uid: 0,
        gid: 0,
        mode: 0o644,
    },
];

/// The directory the unmanaged files are in: `0750 svcsys:svcsys`, the
/// one directory above them that departs from `0755 root:root`.
const APP_DIR: &str = "/opt/app";
const APP_DIR_MODE: u32 = 0o750;

/// The `/var/lib` directories the walk finds, each with the output of
/// `stat -c '%04a %u %g %U %G'`, or `None` where `stat` fails.
const VAR_LIB: &[(&str, Option<&str>)] = &[
    ("/var/lib/appsvc", Some("0750 1001 1001 appsvc appsvc")),
    ("/var/lib/shared", Some("0755 0 0 root root")),
    (
        "/var/lib/shared/cache",
        Some("0770 1001 1002 appsvc appgrp"),
    ),
    ("/var/lib/svcsys", Some("0700 985 985 svcsys svcsys")),
    ("/var/lib/plain", Some("0755 0 0 root root")),
    ("/var/lib/orphan", Some("0700 5000 5000 UNKNOWN UNKNOWN")),
    ("/var/lib/unread", None),
];

const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n\
                      svcsys:x:985:985::/var/lib/svcsys:/sbin/nologin\n\
                      appsvc:x:1001:1001::/opt/app:/bin/bash\n";

const GROUP: &str = "root:x:0:\nsvcsys:x:985:\nappsvc:x:1001:\nappgrp:x:1002:appsvc\n";

/// Mtime of every unmanaged file, after the install date.
const MTIME: u64 = 1_700_000_000;

/// Size of every unmanaged file's content.
const CONTENT: &str = "content\n";

fn ok(stdout: &str) -> ExecResult {
    ExecResult {
        stdout: stdout.into(),
        exit_code: 0,
        ..Default::default()
    }
}

fn failed(stderr: &str) -> ExecResult {
    ExecResult {
        stderr: stderr.into(),
        exit_code: 1,
        ..Default::default()
    }
}

/// The host. Each unmanaged file's owner and mode is planted twice, with
/// the same values: as the executor metadata the ownership recorder reads
/// (`with_owner`, `with_file_mode`) and as the `stat` output the scan
/// read for `UnmanagedFile.provenance` before the field removal. The
/// recorded baseline came from the second; the test passes on the first.
/// The scan now asks `stat` for size and mtime only, so each file answers
/// both `stat` forms with the same size and mtime.
fn host() -> MockExecutor {
    let names: Vec<&str> = UNMANAGED
        .iter()
        .map(|f| Path::new(f.path).file_name().unwrap().to_str().unwrap())
        .collect();
    let mut exec = MockExecutor::new()
        .with_file("/etc/passwd", PASSWD)
        .with_file("/etc/group", GROUP)
        .with_command("getent passwd", ok(PASSWD))
        .with_command("getent group", ok(GROUP))
        .with_command_prefix("getent passwd ", failed(""))
        .with_command_prefix("getent group ", failed(""))
        .with_file("/etc/fstab", "")
        .with_command("findmnt --json", ok(r#"{"filesystems": []}"#))
        .with_dir("/opt", vec!["app"])
        .with_dir("/opt/app", names)
        // The one directory that departs, so the directory block renders.
        .with_owner(APP_DIR, 985, 985)
        .with_file_mode(APP_DIR, 0o040_000 | APP_DIR_MODE);
    let size = CONTENT.len();
    for f in UNMANAGED {
        exec = exec
            .with_file(f.path, CONTENT)
            .with_owner(f.path, f.uid, f.gid)
            .with_file_mode(f.path, 0o100_000 | f.mode)
            .with_command(
                &format!("stat -c %s %Y %u %g %a {}", f.path),
                ok(&format!(
                    "{size} {MTIME} {} {} {:o}\n",
                    f.uid, f.gid, f.mode
                )),
            )
            .with_command(
                &format!("stat -c %s %Y {}", f.path),
                ok(&format!("{size} {MTIME}\n")),
            );
    }
    let found: String = VAR_LIB.iter().map(|(p, _)| format!("{p}\n")).collect();
    exec = exec.with_command(
        "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
        ok(&found),
    );
    for (path, stat) in VAR_LIB {
        let result = match stat {
            Some(out) => ok(&format!("{out}\n")),
            None => failed("stat: cannot statx: Permission denied"),
        };
        exec = exec.with_command(&format!("stat -c %04a %u %g %U %G {path}"), result);
    }
    exec
}

/// The snapshot `scan.rs` would produce: the inspectors through the
/// shared collector, the unmanaged walk into the same recorder, then the
/// ownership section finished once.
fn collected(exec: &MockExecutor) -> InspectionSnapshot {
    let screened = ScreenedExecutor::new(exec);
    let source = SourceSystem::PackageBased {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.6".into(),
            id: "rhel".into(),
            ..Default::default()
        },
    };
    let inspectors: Vec<Box<dyn Inspector>> = vec![
        Box::new(UsersGroupsInspector::new()),
        Box::new(StorageInspector::new()),
    ];
    let accounts = index_host_accounts(&screened);
    let ownership = OwnershipRecorder::new();
    let mut snapshot = collect_shared(
        &source,
        &screened,
        &inspectors,
        None,
        &NullProgress,
        &AtomicBool::new(false),
        &accounts,
        &ownership,
    )
    .state
    .snapshot;
    snapshot.unmanaged_files = Some(scan_unmanaged_files(&screened, &ownership, &[], &[]));
    finish_ownership(&mut snapshot, &screened, &accounts, ownership);
    snapshot
}

/// Every tarball member with its mode, `0644 Containerfile`.
fn members_and_modes(tarball: &Path) -> String {
    let f = std::fs::File::open(tarball).expect("open tarball");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(f));
    archive
        .entries()
        .expect("entries")
        .map(|e| {
            let e = e.expect("entry");
            let mode = e.header().mode().expect("mode");
            format!("{mode:04o} {}", e.path().expect("path").display())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The `id` of the report's `<script>` element that holds snapshot data
/// as JSON rather than bundled code.
const REPORT_DATA_ID: &str = "id=\"report-filter-data\"";

/// The HTML report without the bodies of its `<script>` and `<style>`
/// elements, which hold the bundled assets, except the report data
/// element, which holds snapshot-derived JSON and is kept.
fn html_without_assets(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(open) = ["<script", "<style"]
        .iter()
        .filter_map(|tag| rest.find(tag).map(|i| (i, *tag)))
        .min()
    {
        let (start, tag) = open;
        let close = format!("</{}>", &tag[1..]);
        let body = rest[start..].find('>').expect("tag closes") + start + 1;
        let end = rest[body..].find(&close).expect("element closes") + body;
        let keep = rest[start..body].contains(REPORT_DATA_ID);
        out.push_str(&rest[..if keep { end } else { body }]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// A host root holding each unmanaged file's content with its host mode,
/// for the bundler to copy from as the scan does from `/`.
fn host_root() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().expect("host root");
    for f in UNMANAGED {
        let path = root.path().join(f.path.trim_start_matches('/'));
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, CONTENT).expect("write payload");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(f.mode)).expect("set mode");
    }
    root
}

/// Bundles the unmanaged payloads and renders the export, in the order
/// the scan's export path runs them, and returns the files the comparison
/// reads, by snapshot name.
fn rendered(snap: &InspectionSnapshot, exec: &MockExecutor) -> Vec<(&'static str, String)> {
    let mut snap = snap.clone();
    let root = host_root();
    let work = tempfile::tempdir().expect("tempdir");
    let out = work.path().join("export");
    bundle_unmanaged_files(&mut snap, &out, root.path(), &ScreenedExecutor::new(exec))
        .expect("bundle");
    render_all(&snap, &RenderContext { target: None }, &out).expect("render");
    let read = |name: &str| std::fs::read_to_string(out.join(name)).expect(name);
    let tarball = work.path().join("export.tar.gz");
    create_tarball(&out, &tarball, "export").expect("tarball");
    let members = members_and_modes(&tarball);
    for f in UNMANAGED {
        let member = format!("export/unmanaged{}", f.path);
        assert!(
            members.lines().any(|l| l.ends_with(&format!(" {member}"))),
            "{member} is bundled: {members}"
        );
    }
    vec![
        ("containerfile", read("Containerfile")),
        ("var_conf", read(VAR_CONF)),
        ("tarball_members", members),
        ("audit_report", read("audit-report.md")),
        (
            "html_report",
            html_without_assets(&read("audit-report.html")),
        ),
    ]
}

/// The `/var` fragment the export stages.
const VAR_CONF: &str = "config/usr/lib/tmpfiles.d/migrated-var.conf";

#[test]
fn landing2_render_unchanged() {
    let exec = host();
    let mut snap = collected(&exec);
    for (name, text) in rendered(&snap, &exec) {
        insta::assert_snapshot!(name, text);
    }

    // The image creates `appsvc`, so its directories name it.
    snap.users_groups
        .as_mut()
        .expect("users section")
        .local_user_delivery = LocalUserDelivery::Image;
    for (name, text) in rendered(&snap, &exec) {
        if matches!(name, "containerfile" | "var_conf") {
            insta::assert_snapshot!(format!("image_delivery_{name}"), text);
        }
    }
}
