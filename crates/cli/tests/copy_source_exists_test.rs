//! Every `COPY <src>` the Containerfile renderer emits has a `<src>` in
//! the export tree rendered alongside it.
//!
//! There is no legitimate case for the other outcome: `podman build` dies
//! at that step every time, naming a path rather than a cause. Two
//! build-breakers were found this way on real hosts rather than by the
//! suite, and they are mirror images of each other, because the two
//! export paths stage different trees from the same renderer:
//!
//! - the refine web download stripped `quadlet/` while still emitting
//!   `COPY quadlet/ /etc/containers/systemd/`;
//! - the CLI scan tarball emitted `COPY language-packages/...` for a
//!   directory only the refine export wrote.
//!
//! A guard over one path would have passed throughout, so both run here.
//!
//! **The fixture is the other half of the guard.** A snapshot with no
//! quadlets, no drop-ins and no language packages satisfies the invariant
//! vacuously, which is how both defects survived two green suites. This
//! one is built from collector output, through the three calls `scan.rs`
//! makes, so the optional directories are populated the way a real host
//! populates them.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::containers::ContainersInspector;
use inspectah_collect::inspectors::nonrpm::NonRpmInspector;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::rpm::repoless::scan_dnf_cache_for_repoless;
use inspectah_collect::inspectors::units::UnitsInspector;
use inspectah_collect::inspectors::users::{UserGroupOptions, UsersGroupsInspector};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_pipeline::collect::collect;
use inspectah_pipeline::redaction::{RedactOptions, redact};
use inspectah_pipeline::render;
use inspectah_pipeline::validate::validate;
use inspectah_refine::session::RefineSession;

// ── The invariant ────────────────────────────────────────────────────

/// Every `COPY` and `ADD` source the Containerfile at `root/Containerfile`
/// names, resolved against `root`. Commented-out lines are excluded: they
/// are suggestions for the operator, not instructions the build runs.
fn copy_sources(containerfile: &str) -> Vec<String> {
    let mut sources = Vec::new();
    for line in containerfile.lines() {
        let Some(rest) = line
            .strip_prefix("COPY ")
            .or_else(|| line.strip_prefix("ADD "))
        else {
            continue;
        };
        // `COPY [--flag]... <src>... <dest>`, and `ADD` alike: everything but the
        // destination is a source. The renderer quotes destinations, never
        // sources, but strip quotes from both so a future quoted source
        // does not read as a missing file with a literal quote in its name.
        let args: Vec<&str> = rest
            .split_whitespace()
            .filter(|a| !a.starts_with("--"))
            .collect();
        if args.len() < 2 {
            continue;
        }
        for src in &args[..args.len() - 1] {
            sources.push(src.trim_matches('\'').trim_matches('"').to_string());
        }
    }
    sources
}

/// Panics naming every COPY source `root` does not contain.
pub(crate) fn assert_every_copy_source_exists(path_label: &str, root: &Path) {
    let containerfile = std::fs::read_to_string(root.join("Containerfile"))
        .unwrap_or_else(|e| panic!("{path_label}: no Containerfile in the export: {e}"));
    let sources = copy_sources(&containerfile);
    assert!(
        !sources.is_empty(),
        "{path_label}: the fixture emitted no COPY lines, so this proves nothing"
    );

    let missing: Vec<&String> = sources
        .iter()
        .filter(|src| !root.join(src).exists())
        .collect();
    assert!(
        missing.is_empty(),
        "{path_label}: the Containerfile COPYs sources the export does not \
         contain, so `podman build` dies at the first of them:\n  {missing:?}\n\
         Export tree roots: {:?}",
        top_level(root)
    );
}

fn top_level(root: &Path) -> BTreeSet<String> {
    std::fs::read_dir(root)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default()
}

// ── The reverse invariant ────────────────────────────────────────────
//
// The guard above holds one direction: every `COPY` names something the
// archive carries. It cannot catch the mirror defect, because deleting a
// `COPY` leaves the archive a strict superset of what the Containerfile
// references, which satisfies it perfectly. A mutation sample on
// 2026-11-04 deleted `COPY flatpak/ /usr/share/inspectah/flatpak/` and the
// whole workspace suite stayed green: the payload stays in the tarball,
// never reaches the image, and the artifact still builds. So this half
// holds the other direction.
//
// **Granularity is per file, with directory-prefix matching, and that
// ruling is the point of this comment.** Both coarser and finer forms
// were tried against real mutations and both are wrong:
//
//   - *Per top-level directory* is too coarse. Deleting
//     `COPY flatpak/ /usr/share/inspectah/flatpak/` leaves
//     `COPY flatpak/flatpak-provision.service ...` behind, so `flatpak/`
//     still looks reachable while the manifest the service reads at boot
//     no longer ships. The build passes and the image fails on first boot.
//
//   - *Per literal COPY line* is too fine. The config tree is copied by
//     root: `write_config_tree` returns the roots it materialized and the
//     renderer emits one `COPY config/<root>/ /<root>/` for each, so
//     anything deeper is already carried. Deleting the dedicated
//     `COPY config/etc/systemd/system/ ...` or
//     `COPY config/usr/lib/bootc/kargs.d/...` line changes nothing a build
//     can observe, because `COPY config/etc/ /etc/` and
//     `COPY config/usr/ /usr/` carry those paths anyway. Measured, not
//     assumed, on 2026-11-04. Those two lines are redundant rather than
//     load-bearing, and a per-line check would fail on both and teach the
//     next person to weaken the guard.
//
// So the question asked of each staged file is "does some COPY carry
// *this file* into the image", where a `COPY` of a directory carries
// everything beneath it. That is the strongest form of the invariant that
// is actually true of this renderer.

/// Top-level export members that correctly carry no `COPY`, each with the
/// reason. An entry here is a claim that the member is not image content:
/// it is a record for the operator, or an input to tooling that runs
/// outside the build. **Do not add a name here to make a failure go away.**
/// A staged directory with no reason to be exempt is the defect this guard
/// is for.
const NOT_IMAGE_CONTENT: &[(&str, &str)] = &[
    (
        "Containerfile",
        "the build instruction itself, not an input to it",
    ),
    (
        "inspection-snapshot.json",
        "the machine-readable record of the scan: re-import and audit, never installed",
    ),
    (
        "audit-report.md",
        "the human-readable report that ships beside the artifact",
    ),
    (
        "schema",
        "the snapshot JSON schema, a record alongside inspection-snapshot.json",
    ),
    (
        "inspectah-users.ks",
        "kickstart input, consumed by Anaconda at install time rather than by the build",
    ),
    (
        "inspectah-users.toml",
        "image-builder blueprint input, consumed outside the build for the same reason",
    ),
    (
        "compose",
        "reference-only by design: the containers renderer documents that compose emits no COPY or RUN",
    ),
    (
        "aggregate",
        "per-variant material for multi-host review; a single image is built from one variant, not from these",
    ),
    (
        "secrets-review.md",
        "the redaction review the operator reads before sharing the tarball; must never be installed",
    ),
    // The three below are staged by the CLI scan path only.
    (
        "README.md",
        "operator instructions for the tarball, including how to run the build",
    ),
    (
        "audit-report.html",
        "the browsable form of audit-report.md, same reason",
    ),
    (
        "kickstart-suggestion.ks",
        "a suggestion for the operator to adapt, consumed by Anaconda if used at all",
    ),
    (
        "unmanaged-links.txt",
        "the operator's listing of unmanaged-links.tar, never installed",
    ),
];

/// Every file under `root`, as a path relative to it.
fn staged_files(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if let Ok(rel) = path.strip_prefix(base) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// The cached RPMs the scan bundles for repo-less packages its defaults
/// exclude (`unknown_provenance`), by staged path. Each is refine's input,
/// not this export's image content: every export carries it as the scan
/// staged it, and a `COPY` names it only once the operator includes the
/// package.
fn refine_input_rpms(root: &Path) -> BTreeSet<String> {
    let Ok(json) = std::fs::read_to_string(root.join("inspection-snapshot.json")) else {
        return BTreeSet::new();
    };
    let snap: serde_json::Value = serde_json::from_str(&json).expect("the snapshot parses");
    snap["rpm"]["packages_added"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["cache_path"].is_string() && p["disposition"]["include"] == false)
        .map(|p| {
            format!(
                "repoless-packages/{}-{}-{}.{}.rpm",
                p["name"].as_str().unwrap_or_default(),
                p["version"].as_str().unwrap_or_default(),
                p["release"].as_str().unwrap_or_default(),
                p["arch"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

/// Panics naming every staged file that no `COPY` carries into the image
/// and that does not live under a declared non-content member or is not a
/// cached RPM bundled for refine ([`refine_input_rpms`]).
fn assert_every_staged_file_is_copied(path_label: &str, root: &Path) {
    let containerfile = std::fs::read_to_string(root.join("Containerfile"))
        .unwrap_or_else(|e| panic!("{path_label}: no Containerfile in the export: {e}"));
    let sources = copy_sources(&containerfile);

    let files = staged_files(root);
    assert!(
        !files.is_empty(),
        "{path_label}: the export staged no files, so this proves nothing"
    );

    let exempt: BTreeSet<&str> = NOT_IMAGE_CONTENT.iter().map(|(name, _)| *name).collect();
    // The top-level member a relative path belongs to.
    let top_of = |rel: &str| rel.split('/').next().unwrap_or(rel).to_string();

    // A `COPY <src>` carries `rel` when `src` is the file itself or a
    // directory above it. Sources arrive with or without a trailing slash.
    let carried = |rel: &str| {
        sources.iter().any(|src| {
            let s = src.trim_end_matches('/');
            rel == s || rel.starts_with(&format!("{s}/"))
        })
    };

    let refine_inputs = refine_input_rpms(root);
    let orphaned: Vec<&String> = files
        .iter()
        .filter(|rel| !exempt.contains(top_of(rel).as_str()) && !carried(rel))
        .filter(|rel| !refine_inputs.contains(rel.as_str()))
        .collect();

    assert!(
        orphaned.is_empty(),
        "{path_label}: the export stages files that no COPY carries into the \
         image, so `podman build` succeeds while the content is silently \
         dropped:\n  {orphaned:?}\n\
         If one of these is genuinely not image content, add its top-level \
         directory to NOT_IMAGE_CONTENT with the reason. If it is content, \
         the renderer has stopped emitting the COPY that carried it.\n\
         COPY sources: {sources:?}"
    );
}

/// The users block creates its user without a `users/` tree: the kept
/// key travels in the staged tmpfiles file, which the first boot writes
/// to `authorized_keys`, so neither export writes a `users/` tree and no
/// `COPY` names one.
fn assert_users_block_stages_nothing(path_label: &str, root: &Path) {
    assert!(
        !root.join("users").exists(),
        "{path_label}: the export staged a users/ tree"
    );
    let containerfile = std::fs::read_to_string(root.join("Containerfile")).expect("read");
    assert!(
        containerfile.contains("# The first boot also writes each user's authorized_keys"),
        "{path_label}: the users block must render the user with keys:\n{containerfile}"
    );
    let staged =
        std::fs::read_to_string(root.join("config/usr/lib/tmpfiles.d/inspectah-users.conf"))
            .expect("the staged users tmpfiles file");
    let key_line = format!(
        "f /var/home/{KEY_USER}/.ssh/authorized_keys 0600 {KEY_USER} appgrp - {}\\n",
        KEY_USER_KEYS.trim_end()
    );
    assert!(
        staged.lines().any(|l| l == key_line),
        "{path_label}: the staged file must write the user's key:\n{staged}"
    );
    assert!(
        !containerfile.contains("COPY users/"),
        "{path_label}: a COPY of the users/ tree:\n{containerfile}"
    );
}

/// The `0600` config file is staged at `0600` under `root`.
fn assert_private_config_keeps_its_mode(path_label: &str, root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let staged = root
        .join("config")
        .join(PRIVATE_CONFIG.trim_start_matches('/'));
    let mode = std::fs::metadata(&staged)
        .unwrap_or_else(|e| panic!("{path_label}: {} is not staged: {e}", staged.display()))
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(
        mode, PRIVATE_CONFIG_MODE,
        "{path_label}: {PRIVATE_CONFIG} staged at {mode:04o}"
    );
}

// ── The fixture ──────────────────────────────────────────────────────

const QUADLET_DIR: &str = "/etc/containers/systemd";
const QUADLET_UNIT: &str = "/etc/containers/systemd/webapp.container";
const QUADLET_CONTENT: &str =
    "[Container]\nImage=registry.example.com/webapp:1.0\nPublishPort=8080:8080\n";

const DROP_IN: &str = "/etc/systemd/system/httpd.service.d/limits.conf";
const DROP_IN_CONTENT: &str = "[Service]\nLimitNOFILE=65535\n";

const PLAIN_CONFIG: &str = "/etc/httpd/conf/httpd.conf";
const PLAIN_CONFIG_CONTENT: &str = "ServerRoot \"/etc/httpd\"\n";

/// A config file the host keeps at `0600`. `COPY` gives the image file
/// its staged copy's mode, so each export path must stage it at `0600`
/// for the image to keep it, and `inspectah build`'s extraction must
/// keep the member's mode.
const PRIVATE_CONFIG: &str = "/etc/httpd/conf/private.conf";
const PRIVATE_CONFIG_CONTENT: &str = "Listen 8443\n";
const PRIVATE_CONFIG_MODE: u32 = 0o600;

/// An npm project under `/opt`: a lockfile plus its manifest is the
/// high-confidence case, and the only one that renders an active
/// `COPY language-packages/...` rather than a commented-out suggestion.
const NPM_PROJECT: &str = "/opt/webapp";
const NPM_PACKAGE_JSON: &str = r#"{"name": "webapp", "version": "1.0.0"}"#;
/// A second npm project with a lockfile and no `package.json`. `npm ci`
/// needs both files, so the collector keeps this below high confidence
/// and it renders commented: no active `COPY` may name a manifest the
/// project does not have.
const NPM_LOCK_ONLY_PROJECT: &str = "/opt/lockonly";
const NPM_LOCK_JSON: &str = r#"{
  "name": "webapp",
  "lockfileVersion": 3,
  "packages": {
    "node_modules/express": { "version": "4.18.2" }
  }
}"#;

/// Two repo-less packages with an RPM in the host's dnf cache. The
/// `@commandline` one installs from its cached RPM, so `repoless-packages/`
/// is staged and copied, which is what keeps the reverse guard live over
/// that directory. The other comes from a repo the host keeps disabled
/// and whose `.repo` file the export carries: it installs from that repo
/// with `--enablerepo`, so no export may stage its cached RPM.
const CACHED_TOOL_RPM: &str = "custom-tool-1.0-1.el9.x86_64.rpm";
const DISABLED_REPO_RPM: &str = "openh264-2.4.1-1.el9.x86_64.rpm";
const DISABLED_REPO_FILE: &str = "/etc/yum.repos.d/fedora-cisco-openh264.repo";
const DISABLED_REPO_CONTENT: &str = "[epel-cisco-openh264]\n\
     name=openh264\n\
     metalink=https://example.invalid/metalink\n\
     enabled=0\n";

/// A user with keys the scan keeps. The users block once staged them
/// under `users/` and copied them into the image; they now travel in the
/// staged tmpfiles file, so this user is what keeps the guard from
/// holding vacuously over it.
const KEY_USER: &str = "appuser";
const KEY_USER_PASSWD: &str = "appuser:x:1001:1001::/home/appuser:/bin/bash\n";
const KEY_USER_GROUP: &str = "wheel:x:10:appuser\nappgrp:x:1001:\n";
const KEY_USER_KEYS: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExample appuser@host\n";

const SYSTEMCTL: &str = "UNIT FILE                 STATE     PRESET\n\
                         httpd.service             enabled   enabled\n\
                         \n\
                         1 unit files listed.\n";
const PRESET: &str = "enable httpd.service\n";

fn pkg_source() -> SourceSystem {
    SourceSystem::PackageBased {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        },
    }
}

fn ok(stdout: &str) -> ExecResult {
    ExecResult {
        stdout: stdout.into(),
        exit_code: 0,
        ..Default::default()
    }
}

/// A host that populates the optional export directories: a quadlet, a
/// service drop-in, an ordinary config file, an npm project, and two
/// cached repo-less RPMs. The RPMs are real files under `cache_dir`,
/// because the scan tarball's writer copies them from the host.
fn populated_host_mock(cache_dir: &Path) -> MockExecutor {
    let cached: Vec<String> = [CACHED_TOOL_RPM, DISABLED_REPO_RPM]
        .iter()
        .map(|name| {
            let path = cache_dir.join(name);
            std::fs::write(&path, b"rpm payload").expect("write cached RPM");
            path.to_string_lossy().into_owned()
        })
        .collect();
    MockExecutor::new()
        // -- RPM prerequisite for the config walker --------------------
        .with_command(
            "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
            ok(
                "0:bash-5.2.26-3.el9.x86_64\n0:nodejs-20.11.0-1.el9.x86_64\n\
                0:custom-tool-1.0-1.el9.x86_64\n0:openh264-2.4.1-1.el9.x86_64\n",
            ),
        )
        // -- source repos and the repo-less scan -----------------------
        .with_command(
            "dnf repoquery --installed --queryformat %{name} %{arch} %{from_repo}\n bash",
            ok("bash x86_64 baseos\n"),
        )
        .with_command(
            "dnf repoquery --installed --queryformat %{name} %{arch} %{from_repo}\n \
             custom-tool nodejs openh264",
            ok("custom-tool x86_64 @commandline\nnodejs x86_64 appstream\nopenh264 x86_64 epel-cisco-openh264\n"),
        )
        .with_command(
            "dnf -C repolist --enabled -q",
            ok("repo id    repo name\nbaseos     BaseOS\nappstream  AppStream\n"),
        )
        .with_command(
            "find /var/cache/dnf -name *.rpm -type f",
            ok(&format!("{}\n", cached.join("\n"))),
        )
        .with_command("rpm -Va", ok(""))
        .with_command(
            "rpm -qa --queryformat [%{NAME}\\t%{FILENAMES}\\n]",
            ok("bash\t/usr/bin/bash\n"),
        )
        // -- /etc walk -------------------------------------------------
        .with_dir(
            "/etc",
            vec!["systemd", "httpd", "containers", "yum.repos.d"],
        )
        .with_dir("/etc/yum.repos.d", vec!["fedora-cisco-openh264.repo"])
        .with_file(DISABLED_REPO_FILE, DISABLED_REPO_CONTENT)
        .with_dir("/etc/systemd", vec!["system"])
        .with_dir("/etc/systemd/system", vec!["httpd.service.d"])
        .with_dir("/etc/systemd/system/httpd.service.d", vec!["limits.conf"])
        .with_file(DROP_IN, DROP_IN_CONTENT)
        .with_dir("/etc/httpd", vec!["conf"])
        .with_dir("/etc/httpd/conf", vec!["httpd.conf", "private.conf"])
        .with_file(PLAIN_CONFIG, PLAIN_CONFIG_CONTENT)
        .with_file(PRIVATE_CONFIG, PRIVATE_CONFIG_CONTENT)
        .with_file_mode(PRIVATE_CONFIG, PRIVATE_CONFIG_MODE)
        // -- quadlets --------------------------------------------------
        .with_dir("/etc/containers", vec!["systemd"])
        .with_dir(QUADLET_DIR, vec!["webapp.container"])
        .with_file(QUADLET_UNIT, QUADLET_CONTENT)
        // -- flatpaks ---------------------------------------------------
        // `flatpak/` is the only top-level export directory that is image
        // content and has no parent `COPY` above it, so it is the one case
        // that proves the reverse invariant is live. Without an app here
        // the directory is never staged and that half holds vacuously:
        // measured on 2026-11-04 by deleting
        // `COPY flatpak/ /usr/share/inspectah/flatpak/` and watching this
        // file stay green.
        .with_command("which flatpak", ok("/usr/bin/flatpak"))
        .with_command(
            "flatpak list --app --system --columns=application,origin,branch",
            ok("org.mozilla.firefox\tflathub\tstable\n"),
        )
        .with_command(
            "flatpak remote-list --system --columns=name,url",
            ok("flathub\thttps://dl.flathub.org/repo/\n"),
        )
        // -- services --------------------------------------------------
        .with_command("systemctl list-unit-files --no-pager", ok(SYSTEMCTL))
        .with_dir("/usr/lib/systemd/system-preset", vec!["90-default.preset"])
        .with_file("/usr/lib/systemd/system-preset/90-default.preset", PRESET)
        .with_command("test -d /etc/systemd/system/httpd.service.d", ok(""))
        // -- npm project -----------------------------------------------
        .with_dir("/opt", vec!["webapp", "lockonly"])
        .with_dir("/opt/webapp", vec!["package.json", "package-lock.json"])
        .with_file("/opt/webapp/package.json", NPM_PACKAGE_JSON)
        .with_file("/opt/webapp/package-lock.json", NPM_LOCK_JSON)
        .with_dir("/opt/lockonly", vec!["package-lock.json"])
        .with_file("/opt/lockonly/package-lock.json", NPM_LOCK_JSON)
        // -- a user with kept SSH keys ---------------------------------
        .with_file("/etc/passwd", KEY_USER_PASSWD)
        .with_file("/etc/group", KEY_USER_GROUP)
        .with_file("/home/appuser/.ssh/authorized_keys", KEY_USER_KEYS)
}

/// `collect()` then `validate`, `redact`, the dnf cache scan and the
/// scan's defaults (`decide_host`): the calls the scan command makes, in
/// its order. The scan has a baseline, so the classifier sorts the host's
/// packages into its Site bucket and the defaults keep them; the
/// `@commandline` one is repo-less and excluded (`unknown_provenance`).
fn scan_like(exec: &MockExecutor) -> InspectionSnapshot {
    let inspectors: Vec<Box<dyn Inspector>> = vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
        Box::new(UnitsInspector::new()),
        Box::new(ContainersInspector),
        Box::new(NonRpmInspector::new()),
        Box::new(UsersGroupsInspector::with_options(UserGroupOptions {
            preserve_ssh_keys: true,
            ..Default::default()
        })),
    ];
    let baseline = inspectah_core::baseline::BaselineData {
        image_digest: "sha256:0".into(),
        packages: Default::default(),
        extracted_at: "2026-11-30T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };
    let collected = collect(
        &pkg_source(),
        &inspectah_core::machine_state::ScreenedExecutor::new(exec),
        &inspectors,
        &inspectah_core::test_support::test_target(),
        &baseline,
        &NullProgress,
        &AtomicBool::new(false),
    );
    let validated = validate(collected).expect("the snapshot validates");
    let mut snapshot = validated.state.snapshot;
    snapshot.baseline = baseline;
    // `--preserve ssh-keys`, so redaction keeps the user's key.
    snapshot.preserved_ssh_keys = true;
    redact(&mut snapshot, &RedactOptions::default());
    if let Some(rpm) = snapshot.rpm.as_mut() {
        scan_dnf_cache_for_repoless(
            exec,
            rpm,
            inspectah_collect::inspectors::rpm::dnf_metadata::Refresh::Finished,
        );
    }
    inspectah_pipeline::defaults::decide_host(&mut snapshot);
    // The operator's refine decision for the user with keys, the host's
    // one local user: create it in the image. The scan delivers users at
    // provisioning.
    snapshot
        .users_groups
        .as_mut()
        .expect("the users section")
        .local_user_delivery = LocalUserDelivery::Image;
    snapshot
}

/// What the scan command stages for its tarball: the render, then the
/// cached repo-less RPMs.
fn scan_export(snapshot: &InspectionSnapshot, out: &Path) {
    render::render_all(snapshot, &RenderContext { target: None }, out).expect("render");
    let warnings =
        render::repoless::write_cached_rpms(snapshot, out).expect("the cached RPMs are staged");
    // A refused NEVRA is dropped with a warning, which would leave this
    // test running on a different tree than the one it means to build.
    assert!(warnings.is_empty(), "cached RPMs not staged: {warnings:?}");
}

/// Pack a staged scan export the way the scan command does, under one
/// top-level directory, so refine can extract payloads from it.
fn pack(root: &Path, tarball: &Path) {
    let file = std::fs::File::create(tarball).expect("create tarball");
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
    let mut builder = tar::Builder::new(gz);
    builder
        .append_dir_all("host-inspectah", root)
        .expect("pack the export");
    builder
        .into_inner()
        .expect("finish the tarball")
        .finish()
        .expect("flush the tarball");
}

/// Unpack a `.tar.gz` and return the single top-level directory inside
/// it — the export root the Containerfile's COPY paths are relative to.
fn unpack(tarball: &Path, into: &Path) -> std::path::PathBuf {
    let file = std::fs::File::open(tarball).expect("the tarball opens");
    let gz = flate2::read::GzDecoder::new(file);
    tar::Archive::new(gz)
        .unpack(into)
        .expect("the tarball unpacks");

    let mut roots: Vec<std::path::PathBuf> = std::fs::read_dir(into)
        .expect("the unpack directory reads")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    assert_eq!(roots.len(), 1, "a tarball has one top-level member");
    roots.pop().expect("one root")
}

// ── The fixture is not vacuous ───────────────────────────────────────

/// Without this, both tests below would pass on a snapshot that emits no
/// optional COPY at all — which is exactly the state in which the two
/// real defects went unnoticed.
#[test]
fn the_fixture_populates_the_optional_export_directories() {
    let cache = tempfile::tempdir().expect("tempdir");
    let snapshot = scan_like(&populated_host_mock(cache.path()));

    let rpm = snapshot.rpm.as_ref().expect("the rpm section");
    for name in ["custom-tool", "openh264"] {
        let pkg = rpm
            .packages_added
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("the collector must record {name}"));
        assert!(
            pkg.repoless_cached && pkg.cache_path.is_some(),
            "{name} must be repo-less with a cached RPM, got {pkg:?}"
        );
    }
    assert_eq!(
        rpm.packages_added
            .iter()
            .find(|p| p.name == "openh264")
            .map(|p| p.source_repo.as_str()),
        Some("epel-cisco-openh264"),
        "openh264 is recorded from its disabled repo"
    );

    let quadlets: Vec<&str> = snapshot
        .containers
        .as_ref()
        .expect("the containers section")
        .quadlet_units
        .iter()
        .map(|q| q.path.as_str())
        .collect();
    // The collector stores the path without its leading slash.
    assert_eq!(
        quadlets,
        vec![QUADLET_UNIT.trim_start_matches('/')],
        "the collector must find the quadlet"
    );

    let drop_ins: Vec<&str> = snapshot
        .units
        .as_ref()
        .expect("the services section")
        .drop_ins
        .iter()
        .map(|d| d.path.as_str())
        .collect();
    assert!(
        drop_ins.contains(&DROP_IN),
        "the collector must find the drop-in, got {drop_ins:?}"
    );

    let private = snapshot
        .config
        .as_ref()
        .and_then(|c| c.files.iter().find(|f| f.path == PRIVATE_CONFIG))
        .expect("the collector must find the 0600 config file");
    assert!(private.disposition.is_included(), "{private:?}");
    let recorded = snapshot
        .ownership
        .as_ref()
        .and_then(|o| o.host_ownership(PRIVATE_CONFIG));
    assert!(
        matches!(
            recorded,
            Some(inspectah_core::types::ownership::Ownership::Recorded { mode, .. })
                if u32::from(mode.bits()) == PRIVATE_CONFIG_MODE
        ),
        "the scan records the file's 0600, or the mode guards hold vacuously: {recorded:?}"
    );

    let manifests: Vec<&str> = snapshot
        .non_rpm_software
        .as_ref()
        .expect("the non-RPM section")
        .items
        .iter()
        .filter(|i| !i.manifest_files.is_empty())
        .map(|i| i.path.as_str())
        .collect();
    assert!(
        manifests
            .iter()
            .any(|p| p.trim_start_matches('/') == NPM_PROJECT.trim_start_matches('/')),
        "the collector must capture the npm manifests, got {manifests:?}"
    );

    let lock_only = snapshot
        .non_rpm_software
        .as_ref()
        .expect("the non-RPM section")
        .items
        .iter()
        .find(|i| i.path == NPM_LOCK_ONLY_PROJECT.trim_start_matches('/'))
        .expect("the collector must find the lockfile-only npm project");
    assert_eq!(
        lock_only.manifest_files.keys().collect::<Vec<_>>(),
        vec!["package-lock.json"],
        "the lockfile-only project holds one manifest"
    );
    assert_ne!(
        lock_only.confidence, "high",
        "one manifest is never high confidence"
    );

    let key_user = snapshot
        .users_groups
        .as_ref()
        .and_then(|ug| ug.users.iter().find(|u| u["name"] == KEY_USER))
        .expect("the collector must record the user with keys");
    assert_eq!(
        key_user["ssh_keys"].as_array().map(Vec::len),
        Some(1),
        "the scan keeps the user's key, so the users block has keys to stage or not"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    scan_export(&snapshot, dir.path());
    let containerfile =
        std::fs::read_to_string(dir.path().join("Containerfile")).expect("Containerfile");
    assert!(
        containerfile.contains("RUN useradd -M -u 1001 -g appgrp -G wheel"),
        "the user with keys is created in the image:\n{containerfile}"
    );
    assert!(
        containerfile.contains("--enablerepo=epel-cisco-openh264"),
        "openh264 installs from its disabled repo:\n{containerfile}"
    );
    assert!(
        containerfile.contains(&format!("# RUN cd {NPM_LOCK_ONLY_PROJECT} && npm ci")),
        "the lockfile-only project renders commented"
    );
    assert!(
        containerfile
            .lines()
            .filter(|l| l.contains(NPM_LOCK_ONLY_PROJECT))
            .all(|l| l.starts_with('#')),
        "nothing about the lockfile-only project is active"
    );
    for expected in [
        "COPY quadlet/",
        "COPY drop-ins/",
        "COPY language-packages/npm/",
        "COPY flatpak/",
    ] {
        assert!(
            containerfile.contains(expected),
            "the fixture must make the renderer emit `{expected}`, or the \
             invariant holds vacuously over it"
        );
    }
}

// ── Both export paths ────────────────────────────────────────────────

/// The CLI scan tarball. This is the path that emitted
/// `COPY language-packages/...` for a directory only the refine export
/// wrote: the manifest writer lived in the refine crate.
#[test]
fn the_cli_scan_export_satisfies_every_copy_it_emits() {
    let cache = tempfile::tempdir().expect("tempdir");
    let snapshot = scan_like(&populated_host_mock(cache.path()));
    let dir = tempfile::tempdir().expect("tempdir");
    scan_export(&snapshot, dir.path());

    assert_every_copy_source_exists("CLI scan export", dir.path());
    assert_every_staged_file_is_copied("CLI scan export", dir.path());
    assert_users_block_stages_nothing("CLI scan export", dir.path());
    assert_private_config_keeps_its_mode("CLI scan export", dir.path());

    // The scan command packs the tree, and `inspectah build` extracts it
    // into the build context.
    let packed = tempfile::tempdir().expect("tempdir");
    let tarball = packed.path().join("scan.tar.gz");
    render::tarball::create_tarball(
        dir.path(),
        &tarball,
        "host",
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the tarball packs");
    let staging = inspectah_pipeline::staging::StagingDir::new().expect("staging");
    inspectah_pipeline::build::extract_context(
        &tarball,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        &staging,
    )
    .expect("the tarball extracts");
    let context = staging.path().to_path_buf();
    assert_private_config_keeps_its_mode("CLI scan export, build context", &context);
}

/// The refine web download. This is the path that stripped `quadlet/`
/// while still emitting `COPY quadlet/ /etc/containers/systemd/`: a
/// top-level allowlist deleted the directory after the config tree wrote
/// it and before the Containerfile referenced it.
#[test]
fn the_refine_web_export_satisfies_every_copy_it_emits() {
    let cache = tempfile::tempdir().expect("tempdir");
    let snapshot = scan_like(&populated_host_mock(cache.path()));

    // Refine extracts the cached RPMs from the scan tarball it was opened
    // on, so the export is made from one.
    let dir = tempfile::tempdir().expect("tempdir");
    let staged = dir.path().join("scan");
    scan_export(&snapshot, &staged);
    // A scan tarball written before the route was shared also carries the
    // disabled-repo package's cached RPM. Refine must not extract it.
    std::fs::copy(
        cache.path().join(DISABLED_REPO_RPM),
        staged.join("repoless-packages").join(DISABLED_REPO_RPM),
    )
    .expect("stage the stale cached RPM");
    let source = dir.path().join("scan.tar.gz");
    pack(&staged, &source);

    let mut session = RefineSession::new(snapshot);
    // The scan excludes the `@commandline` one as repo-less and keeps the
    // disabled-repo one. Include the first, so the export has an active
    // COPY to satisfy beside a disabled-repo install whose stale RPM it
    // must leave behind. A repo-less package is at `warn`, so the include
    // carries the acknowledgement.
    session
        .apply(inspectah_refine::types::RefinementOp::SetInclude {
            item_id: inspectah_refine::types::ItemId::Package {
                name: "custom-tool".into(),
                arch: "x86_64".into(),
            },
            include: true,
            acknowledged: true,
        })
        .unwrap_or_else(|e| panic!("custom-tool can be included: {e:?}"));
    session.set_tarball_path(source);

    let tarball = dir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");

    let unpacked = dir.path().join("unpacked");
    std::fs::create_dir_all(&unpacked).expect("mkdir");
    let root = unpack(&tarball, &unpacked);

    assert_every_copy_source_exists("refine web export", &root);
    assert_every_staged_file_is_copied("refine web export", &root);
    assert_users_block_stages_nothing("refine web export", &root);
    assert_private_config_keeps_its_mode("refine web export", &root);
    let containerfile = std::fs::read_to_string(root.join("Containerfile")).expect("read");
    assert!(
        containerfile.contains("--enablerepo=epel-cisco-openh264"),
        "openh264 installs from its disabled repo, so its stale RPM is the case under test:\n{containerfile}"
    );
    assert!(
        root.join("repoless-packages")
            .join(CACHED_TOOL_RPM)
            .exists(),
        "the included cached RPM is extracted, or the reverse guard is vacuous over it"
    );
}

// ── Refused paths keep their exact mode ──────────────────────────────

/// Config files whose paths the ownership block cannot name: the
/// apostrophe is a valid image path but no `chown` or `chmod` operand.
/// Their modes have no owner read bit, which no `chmod` will restore, so
/// each export must stage them exactly, never with a `u+r` (rule 1).
const REFUSED_CONFIGS: [(&str, u32); 2] = [
    ("/etc/app/key's.conf", 0o040),
    ("/etc/app/zero's.conf", 0o000),
];

/// The refused configs' staged modes under `root`.
fn assert_refused_configs_keep_their_mode(path_label: &str, root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    for (path, expected) in REFUSED_CONFIGS {
        let staged = root.join("config").join(path.trim_start_matches('/'));
        let mode = std::fs::metadata(&staged)
            .unwrap_or_else(|e| panic!("{path_label}: {} is not staged: {e}", staged.display()))
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode, expected, "{path_label}: {path} staged at {mode:04o}");
    }
    let containerfile = std::fs::read_to_string(root.join("Containerfile")).expect("read");
    for (path, _) in REFUSED_CONFIGS {
        // The comment sanitizer doubles the apostrophe, so match the
        // path up to it.
        let name = path.split('\'').next().expect("a path");
        assert!(
            containerfile
                .lines()
                .any(|l| l.starts_with("# FIXME: file") && l.contains(name)),
            "{path_label}: no FIXME names {path}:\n{containerfile}"
        );
        assert!(
            !containerfile
                .lines()
                .any(|l| !l.starts_with('#') && l.contains(name)),
            "{path_label}: a command names {path}:\n{containerfile}"
        );
    }
}

/// T30's refused counterpart, on both export paths and through
/// `inspectah build`'s extraction.
#[test]
fn refused_paths_keep_their_exact_mode_on_both_export_paths() {
    let cache = tempfile::tempdir().expect("tempdir");
    let exec = REFUSED_CONFIGS.iter().fold(
        populated_host_mock(cache.path())
            .with_dir_entry("/etc", "app")
            .with_dir("/etc/app", vec!["key's.conf", "zero's.conf"]),
        |exec, (path, mode)| {
            exec.with_file(path, "Listen 8443\n")
                .with_file_mode(path, *mode)
        },
    );
    let snapshot = scan_like(&exec);

    let dir = tempfile::tempdir().expect("tempdir");
    let staged = dir.path().join("scan");
    scan_export(&snapshot, &staged);
    assert_refused_configs_keep_their_mode("CLI scan export", &staged);
    let tarball = dir.path().join("scan.tar.gz");
    render::tarball::create_tarball(
        &staged,
        &tarball,
        "host",
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the tarball packs");
    let staging = inspectah_pipeline::staging::StagingDir::new().expect("staging");
    inspectah_pipeline::build::extract_context(
        &tarball,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        &staging,
    )
    .expect("the tarball extracts");
    let context = staging.path().to_path_buf();
    assert_refused_configs_keep_their_mode("CLI scan export, build context", &context);

    let mut session = RefineSession::new(snapshot);
    session.set_tarball_path(tarball);
    let export = dir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&export)
        .expect("the export writes");
    let unpacked = dir.path().join("unpacked");
    std::fs::create_dir_all(&unpacked).expect("mkdir");
    let root = unpack(&export, &unpacked);
    assert_refused_configs_keep_their_mode("refine web export", &root);
}

// ── A generated unit the stager withholds ────────────────────────────

/// The populated host with a config entry under the flatpak provisioning
/// service's path as a directory, as an imported or hand-edited snapshot
/// can hold. The stager withholds both files, so no `COPY` may name the
/// service, on either export path. Without the entry the service is
/// copied (the fixture test above asserts `COPY flatpak/`).
#[test]
fn a_withheld_flatpak_service_is_no_copy_source_on_either_path() {
    use inspectah_core::types::Disposition;
    use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry};

    let cache = tempfile::tempdir().expect("tempdir");
    let mut snapshot = scan_like(&populated_host_mock(cache.path()));
    snapshot
        .config
        .as_mut()
        .expect("the config section")
        .files
        .push(ConfigFileEntry {
            path: "/etc/systemd/system/flatpak-provision.service/extra.conf".into(),
            category: ConfigCategory::Other,
            content: "[Service]\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });

    let dir = tempfile::tempdir().expect("tempdir");
    scan_export(&snapshot, dir.path());
    assert_every_copy_source_exists("CLI scan export, service withheld", dir.path());
    assert_every_staged_file_is_copied("CLI scan export, service withheld", dir.path());

    // The repo-less packages start excluded in refine, so the export
    // extracts nothing from a scan tarball and needs none.
    let session = RefineSession::new(snapshot);
    let tarball = dir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    let unpacked = dir.path().join("unpacked");
    std::fs::create_dir_all(&unpacked).expect("mkdir");
    let root = unpack(&tarball, &unpacked);
    assert_every_copy_source_exists("refine web export, service withheld", &root);
    assert_every_staged_file_is_copied("refine web export, service withheld", &root);
}

// ── Files under the quadlet directory that are not quadlets ──────────

/// A file under `/etc/containers/systemd/` the containers inspector does
/// not record as a quadlet unit: a stray `.conf`, read by nothing.
const QUADLET_DIR_STRAY: &str = "/etc/containers/systemd/notes.conf";
const QUADLET_DIR_STRAY_CONTENT: &str = "# local notes for webapp\n";
/// A quadlet drop-in. Quadlet reads `<unit>.d/*.conf`, the inspector
/// scans only the directory's top level, so the config walk carries it.
const QUADLET_DROP_IN: &str = "/etc/containers/systemd/webapp.container.d/limits.conf";
const QUADLET_DROP_IN_CONTENT: &str = "[Container]\nMemory=512m\n";
/// A whole-file private key under the prefix: a machine-state member,
/// withheld whatever directory it sits in.
const QUADLET_DIR_KEY: &str = "/etc/containers/systemd/certs/registry.key";
const QUADLET_DIR_KEY_CONTENT: &str = "-----BEGIN PRIVATE KEY-----\n\
     MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj\n\
     MzEfYyjiWA4R4/M2bS1GB4t7NXp98C3SC6dVMvDuictGeurT8jNbvJZHtCSuYEvu\n\
     -----END PRIVATE KEY-----\n";
/// Container configuration outside the quadlet directory, which no
/// section other than Configuration ever claimed: the control case.
const REGISTRIES_DROP_IN: &str = "/etc/containers/registries.conf.d/50-local.conf";
const REGISTRIES_DROP_IN_CONTENT: &str =
    "[[registry]]\nlocation = \"registry.example.com\"\ninsecure = false\n";

/// The populated host with non-quadlet files beside its quadlet.
fn quadlet_dir_host_mock(cache_dir: &Path) -> MockExecutor {
    populated_host_mock(cache_dir)
        .with_dir("/etc/containers", vec!["systemd", "registries.conf.d"])
        .with_dir("/etc/containers/registries.conf.d", vec!["50-local.conf"])
        .with_file(REGISTRIES_DROP_IN, REGISTRIES_DROP_IN_CONTENT)
        .with_dir(
            QUADLET_DIR,
            vec![
                "webapp.container",
                "webapp.container.d",
                "notes.conf",
                "certs",
            ],
        )
        .with_dir(
            "/etc/containers/systemd/webapp.container.d",
            vec!["limits.conf"],
        )
        .with_file(QUADLET_DROP_IN, QUADLET_DROP_IN_CONTENT)
        .with_file(QUADLET_DIR_STRAY, QUADLET_DIR_STRAY_CONTENT)
        .with_dir("/etc/containers/systemd/certs", vec!["registry.key"])
        .with_file(QUADLET_DIR_KEY, QUADLET_DIR_KEY_CONTENT)
}

/// Every file `/etc/containers/systemd/` and `/etc/containers/` hold on
/// the host is carried by exactly one section of `root`, and the key
/// is carried by none.
fn assert_quadlet_dir_carried_once(path_label: &str, root: &Path) {
    let files = staged_files(root);
    // A quadlet is staged by name under `quadlet/`; configuration at its
    // own path under `config/`. Every place one host file can land.
    let staged_at = |host_path: &str| -> Vec<&String> {
        let as_config = format!("config/{}", host_path.trim_start_matches('/'));
        let as_quadlet = format!("quadlet/{}", file_name(host_path));
        files
            .iter()
            .filter(|f| **f == as_config || **f == as_quadlet)
            .collect()
    };
    for (host_path, content) in [
        (QUADLET_DIR_STRAY, QUADLET_DIR_STRAY_CONTENT),
        (QUADLET_DROP_IN, QUADLET_DROP_IN_CONTENT),
        (REGISTRIES_DROP_IN, REGISTRIES_DROP_IN_CONTENT),
    ] {
        let rel = format!("config/{}", host_path.trim_start_matches('/'));
        assert_eq!(
            staged_at(host_path),
            vec![&rel],
            "{path_label}: {host_path} is carried once, as configuration"
        );
        assert_eq!(
            std::fs::read_to_string(root.join(&rel)).expect("the staged file reads"),
            content,
            "{path_label}: {host_path} keeps its content"
        );
    }
    assert_eq!(
        staged_at(QUADLET_UNIT),
        vec!["quadlet/webapp.container"],
        "{path_label}: the quadlet is carried once, by the containers section"
    );
    let key_name = file_name(QUADLET_DIR_KEY);
    assert!(
        !files.iter().any(|f| f.ends_with(key_name)),
        "{path_label}: the private key is withheld, got {files:?}"
    );
    assert_every_copy_source_exists(path_label, root);
    assert_every_staged_file_is_copied(path_label, root);
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The containers section claims only the quadlet units it records. A
/// file under the quadlet directory it does not record is configuration,
/// carried through `config/` on both export paths, and a machine-state
/// member there stays withheld. The stager used to drop every
/// configuration entry under the prefix, so these files reached the image
/// in no form, with no COPY naming them and no line saying so.
#[test]
fn non_quadlet_files_under_the_quadlet_directory_are_carried_on_both_paths() {
    let cache = tempfile::tempdir().expect("tempdir");
    let snapshot = scan_like(&quadlet_dir_host_mock(cache.path()));

    let config = snapshot.config.as_ref().expect("the config section");
    for host_path in [QUADLET_DIR_STRAY, QUADLET_DROP_IN, REGISTRIES_DROP_IN] {
        assert!(
            config
                .files
                .iter()
                .any(|f| f.path == host_path && f.disposition.is_included()),
            "the config walk admits {host_path}: {:?}",
            config.files.iter().map(|f| &f.path).collect::<Vec<_>>()
        );
    }
    assert!(
        config.withheld.iter().any(|w| w.path == QUADLET_DIR_KEY),
        "the key is a withheld row: {:?}",
        config.withheld
    );
    let quadlets: Vec<&str> = snapshot
        .containers
        .as_ref()
        .expect("the containers section")
        .quadlet_units
        .iter()
        .map(|q| q.path.as_str())
        .collect();
    assert_eq!(quadlets, vec![QUADLET_UNIT.trim_start_matches('/')]);

    let dir = tempfile::tempdir().expect("tempdir");
    let staged = dir.path().join("scan");
    scan_export(&snapshot, &staged);
    assert_quadlet_dir_carried_once("CLI scan export", &staged);

    let source = dir.path().join("scan.tar.gz");
    pack(&staged, &source);
    let mut session = RefineSession::new(snapshot);
    session.set_tarball_path(source);
    let tarball = dir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    let unpacked = dir.path().join("unpacked");
    std::fs::create_dir_all(&unpacked).expect("mkdir");
    let root = unpack(&tarball, &unpacked);
    assert_quadlet_dir_carried_once("refine web export", &root);
}

/// The quadlet sits in both inventories: the containers section records
/// it, and the config walk admits it as a file under `/etc`. Excluding
/// its quadlet row in refine leaves the config row included, so the only
/// thing keeping the unit out of `config/` is that the containers section
/// owns every quadlet it records, whatever its disposition. Ownership
/// filtered to included quadlets would hand the excluded unit back to
/// configuration and carry it into the image.
#[test]
fn an_excluded_quadlet_is_not_carried_back_as_configuration() {
    use inspectah_refine::types::{ItemId, RefinementOp};

    let cache = tempfile::tempdir().expect("tempdir");
    let snapshot = scan_like(&quadlet_dir_host_mock(cache.path()));
    let recorded = QUADLET_UNIT.trim_start_matches('/');
    assert!(
        snapshot
            .containers
            .as_ref()
            .expect("the containers section")
            .quadlet_units
            .iter()
            .any(|q| q.path == recorded && q.disposition.is_included()),
        "the containers section records the quadlet as included"
    );
    assert!(
        snapshot
            .config
            .as_ref()
            .expect("the config section")
            .files
            .iter()
            .any(|f| f.path == QUADLET_UNIT && f.disposition.is_included()),
        "the config walk admits the quadlet too, or the exclusion has nothing to leak through"
    );

    let mut session = RefineSession::new(snapshot);
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Quadlet {
                path: recorded.into(),
            },
            include: false,
            acknowledged: false,
        })
        .expect("the quadlet can be excluded");
    let dir = tempfile::tempdir().expect("tempdir");
    let tarball = dir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    let unpacked = dir.path().join("unpacked");
    std::fs::create_dir_all(&unpacked).expect("mkdir");
    let root = unpack(&tarball, &unpacked);

    let label = "refine web export, quadlet excluded";
    let files = staged_files(&root);
    let unit_name = file_name(QUADLET_UNIT);
    assert!(
        !files.iter().any(|f| f.ends_with(unit_name)),
        "{label}: the excluded quadlet is in neither quadlet/ nor config/, got {files:?}"
    );
    for (host_path, content) in [
        (QUADLET_DIR_STRAY, QUADLET_DIR_STRAY_CONTENT),
        (QUADLET_DROP_IN, QUADLET_DROP_IN_CONTENT),
        (REGISTRIES_DROP_IN, REGISTRIES_DROP_IN_CONTENT),
    ] {
        let rel = format!("config/{}", host_path.trim_start_matches('/'));
        assert_eq!(
            std::fs::read_to_string(root.join(&rel)).ok().as_deref(),
            Some(content),
            "{label}: {host_path} is still carried as configuration"
        );
    }
    assert_every_copy_source_exists(label, &root);
    assert_every_staged_file_is_copied(label, &root);
}

// ── Carried links ────────────────────────────────────────────────────

/// A host whose directory `COPY` carries links: every `COPY` and `ADD`
/// source exists in the scan, aggregate and refine export trees, and the
/// links archive is carried by its `ADD`, so nothing is left orphaned.
#[test]
fn copy_and_add_sources_exist_where_links_are_carried() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (host, _root) = crate::unmanaged_links_test::scanned(true);
    let export = crate::unmanaged_links_test::refine_export(&host, dir.path());
    let refine_root = unpack(&export, &dir.path().join("refine"));

    let fleet = [
        crate::fleet_payload_store_test::carrying_host("host-a"),
        crate::fleet_payload_store_test::carrying_host("host-b"),
    ];
    let tarballs: Vec<std::path::PathBuf> = fleet
        .iter()
        .map(crate::fleet_payload_store_test::scan_tarball)
        .collect();
    let fleet_dir = dir.path().join("fleet");
    std::fs::create_dir_all(&fleet_dir).expect("mkdir");
    let (_, aggregate_root) = crate::fleet_payload_store_test::aggregate(&fleet_dir, &tarballs);

    for (via, root) in [
        ("scan", host.scan_tree.path()),
        ("refine", refine_root.as_path()),
        ("aggregate", aggregate_root.as_path()),
    ] {
        let containerfile = std::fs::read_to_string(root.join("Containerfile")).unwrap();
        assert!(
            containerfile
                .lines()
                .any(|l| l == "ADD unmanaged-links.tar /"),
            "{via}: the fixture carries links:\n{containerfile}"
        );
        assert_every_copy_source_exists(via, root);
        assert_every_staged_file_is_copied(via, root);
    }
}
