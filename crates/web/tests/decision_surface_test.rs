//! Every decision surface reflects the export (spec § 3.9, § 8.15).
//!
//! The invariant: a surface that shows a decision reads the state
//! `render_refine_export` renders from. Each case below asks one
//! question of one surface and the same question of the export, over
//! `GET -> op -> GET -> undo -> GET -> redo -> GET`, rendering the
//! export at every step.
//!
//! The assertions are deliberately stronger than "the two agree". Two
//! sources agree when both are silent, and they would also agree if the
//! feature were absent, so every case states the answer it expects on
//! each side (`before`, then its negation after the op) and pins at
//! least one concrete value per state.
//!
//! Two gaps were found while writing this, both older than it and both
//! in the export rather than in any surface. Both are fixed.
//!
//! 1. **Fixed.** The Containerfile's Storage block emitted
//!    `COPY config/usr/lib/tmpfiles.d/migrated-var.conf` and the refine
//!    export never wrote that member, so a download whose snapshot has a
//!    provisioned `/var` directory failed at that line under
//!    `podman build`. Both render paths now stage it through
//!    `render::write_tmpfiles_conf`, and
//!    `export_contract_test::every_copy_source_is_in_the_archive` holds
//!    the general property: every active `COPY` names something the
//!    archive carries.
//! 2. **Fixed.** The `POST /api/tarball` handler rendered with no
//!    `RenderContext`, so the downloaded Containerfile carried no
//!    `dnf group install` and installed a renderable group's members
//!    individually while the preview showed the group install. The
//!    handler now renders with the session's context, and the group
//!    cases below compare `render_state` against the group install.
//!
//! The export is read from `POST /api/tarball` itself, not from a second
//! copy of the handler's render call: gap 2 survived because the copy
//! here and the handler disagreed in exactly that argument.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use inspectah_core::accounts::account_ref;
use inspectah_core::baseline::BaselineData;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{
    ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::ownership::{Mode, Ownership};
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::types::rpm::{
    InstalledGroup, PackageEntry, PackageState, RepoFile, RpmSection,
};
use inspectah_core::types::storage::{StorageSection, VarDirBacking, VarDirectory};
use inspectah_refine::autosave::{SessionState, compute_tarball_hash, save_session};
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, RefinementOp, TimelineEntry};
use inspectah_web::handlers::AppState;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

/// Recorded ownership, with `owner` as both owner and group.
fn stat_ownership(mode: &str, uid: u32, owner: &str) -> Ownership {
    Ownership::Recorded {
        owner: account_ref(uid, Some(owner.into())),
        group: account_ref(uid, Some(owner.into())),
        mode: Mode::try_from(mode.to_string()).expect("valid mode"),
    }
}

// -- Fixture inputs, named so each case says what reaches its surface --

/// A kernel-module config file: `ConfigCategory::KernelModule` puts it
/// in the Kernel & Boot section's pointer rows, and `config.files` is
/// where it is decided.
const DRIFTIFY_CONF: &str = "/etc/modprobe.d/driftify.conf";
/// A tmpfiles.d fragment under `/etc`: the creator `/var/lib/appone`'s
/// verdict names, and the only thing standing between `Carried` and
/// `Provision` for that directory.
const APPONE_CONF: &str = "/etc/tmpfiles.d/appone.conf";
const APPONE_VAR_DIR: &str = "/var/lib/appone";
const APPONE_VAR_MODE: &str = "0750";
/// No `/etc/tuned/<profile>/tuned.conf` entry exists for this profile,
/// so the Containerfile takes the `active_profile` branch rather than
/// the excluded-profile-file FIXME.
const TUNED_PROFILE: &str = "throughput-performance";
const VENDOR_REPO: &str = "vendor";
const CONTAINER_GROUP: &str = "Container Management";

// -- Export paths and rendered text, hand-transcribed from the renderers --

const DRIFTIFY_EXPORT_PATH: &str = "config/etc/modprobe.d/driftify.conf";
const APPONE_EXPORT_PATH: &str = "config/etc/tmpfiles.d/appone.conf";
/// The `d` line `render_tmpfiles_conf` writes for a `Provision`
/// directory, and the fragment's own line on the host.
const APPONE_D_LINE: &str = "d /var/lib/appone 0750 root root -";
/// `var_dir_section_lines`' header and staging line. The Storage case
/// reads the Containerfile rather than the staged fragment's own text:
/// the Containerfile is where the export states what it will do with the
/// directory, and it is the half that was answering while the member was
/// missing (module note, gap 1). The member's presence is held by
/// `export_contract_test::every_copy_source_is_in_the_archive`.
const VAR_PROVISIONING_HEADER: &str = "# === /var directory provisioning ===";
const VAR_PROVISIONING_COPY: &str =
    "COPY config/usr/lib/tmpfiles.d/migrated-var.conf /usr/lib/tmpfiles.d/migrated-var.conf";
/// `var_directory_rows`' advisory rationale for the same directory. The
/// view and the export say the same thing because they are the same
/// sentence.
const APPONE_RATIONALE: &str =
    "created on the host by /etc/tmpfiles.d/appone.conf, which this export does not carry";
/// `var_directory_rows`' summary subtitle, both states.
const ALL_BACKED_STATE: &str = "all backed by tmpfiles.d, unit directives, or package ownership";
const ONE_UNBACKED_STATE: &str = "1 unbacked";

// -- Harness ---------------------------------------------------------------

fn state(snap: InspectionSnapshot) -> Arc<AppState> {
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(crate::scanned(snap)))),
    })
}

fn app(state: Arc<AppState>) -> axum::Router {
    inspectah_web::router(state, "http://localhost:8642")
        .layer(axum::middleware::map_request(with_loopback_host))
}

/// A `oneshot` request carries no `Host`, which the router refuses; a
/// real client always sends one.
async fn with_loopback_host(
    mut req: axum::http::Request<axum::body::Body>,
) -> axum::http::Request<axum::body::Body> {
    req.headers_mut()
        .entry(axum::http::header::HOST)
        .or_insert(axum::http::HeaderValue::from_static("localhost:8642"));
    req
}

async fn get_json(app: &axum::Router, path: &str) -> Value {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "GET {path}");
    let body = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

async fn post_ok(app: &axum::Router, path: &str, body: Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::OK,
        "POST {path} must be accepted, got {}",
        String::from_utf8_lossy(&bytes)
    );
}

/// Every regular member of a rendered export, keyed by its logical path
/// with the archive's prefix directory stripped.
struct Export {
    files: BTreeMap<String, String>,
}

impl Export {
    fn containerfile(&self) -> &str {
        self.text("Containerfile")
    }

    fn has(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    /// The member's text, or `""` when the export did not write it.
    /// Absence and emptiness answer the same for a `contains` check,
    /// which is what every caller here asks.
    fn text(&self, path: &str) -> &str {
        self.files.get(path).map(String::as_str).unwrap_or("")
    }

    /// Package names from `dnf install -y` lists only, whether one opens
    /// the install `RUN` or follows an earlier dnf command in it, never
    /// from `dnf group install`.
    fn active_install_list(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut in_block = false;
        for line in self.containerfile().lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("RUN dnf install -y") || trimmed.starts_with("&& dnf install -y")
            {
                in_block = true;
                continue;
            }
            if !in_block {
                continue;
            }
            if trimmed.starts_with("&&") || trimmed.is_empty() {
                in_block = false;
                continue;
            }
            names.push(trimmed.trim_end_matches('\\').trim().to_string());
        }
        names
    }

    fn installs(&self, name: &str) -> bool {
        self.active_install_list().iter().any(|n| n == name)
    }

    /// Group names from the `RUN dnf group install -y` block.
    fn group_install_list(&self) -> Vec<String> {
        self.containerfile()
            .lines()
            .skip_while(|l| !l.trim().starts_with("RUN dnf group install -y"))
            .skip(1)
            .take_while(|l| l.trim().starts_with('"'))
            .map(|l| {
                l.trim()
                    .trim_end_matches('\\')
                    .trim()
                    .trim_matches('"')
                    .to_string()
            })
            .collect()
    }
}

/// Download the session's export through `POST /api/tarball` at the
/// current generation, and read the archive back.
async fn export_of(app: &axum::Router) -> Export {
    let generation = get_json(app, "/api/view").await["generation"]
        .as_u64()
        .expect("the view carries a generation");
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/tarball")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "generation": generation }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::OK,
        "the download must succeed, got {}",
        String::from_utf8_lossy(&bytes)
    );
    read_export(&bytes)
}

/// Every regular member of a gzipped export, keyed by its path below the
/// archive's top-level directory.
fn read_export(tarball: &[u8]) -> Export {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    let mut files = BTreeMap::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let raw = entry.path().unwrap().to_string_lossy().to_string();
        let logical = raw
            .split_once('/')
            .map_or(raw.as_str(), |(_, rest)| rest)
            .to_string();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut buf).unwrap();
        files.insert(logical, String::from_utf8_lossy(&buf).into_owned());
    }
    Export { files }
}

// -- Surface readers -------------------------------------------------------

fn section<'a>(sections: &'a Value, id: &str) -> &'a Value {
    sections
        .as_array()
        .expect("sections is an array")
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("section {id} is present"))
}

/// A row of the Kernel & Boot section's `customizations` subsection.
fn kernel_boot_row<'a>(sections: &'a Value, item_id: &str) -> &'a Value {
    section(sections, "kernel_boot")["subsections"]
        .as_array()
        .expect("kernel_boot has subsections")
        .iter()
        .find(|s| s["id"] == "customizations")
        .expect("customizations subsection")["items"]
        .as_array()
        .expect("items array")
        .iter()
        .find(|i| i["id"] == item_id)
        .unwrap_or_else(|| panic!("kernel_boot customizations row {item_id} is present"))
}

fn kernel_boot_include(sections: &Value, item_id: &str) -> bool {
    kernel_boot_row(sections, item_id)["decision"]["disposition"]["include"]
        .as_bool()
        .unwrap_or_else(|| panic!("row {item_id} carries a decision"))
}

fn var_row<'a>(sections: &'a Value, item_id: &str) -> &'a Value {
    section(sections, "var_directories")["items"]
        .as_array()
        .expect("var_directories items")
        .iter()
        .find(|i| i["id"] == item_id)
        .unwrap_or_else(|| panic!("var_directories row {item_id} is present"))
}

/// A `/var` row's advisory, present exactly when the export cannot
/// report the directory as backed.
fn var_dir_has_advisory(sections: &Value, path: &str) -> bool {
    var_row(sections, path).get("advisory").is_some()
}

fn package_included(view: &Value, name: &str, arch: &str) -> bool {
    let entry = view["packages"]
        .as_array()
        .expect("packages array")
        .iter()
        .find(|p| p["entry"]["name"] == name && p["entry"]["arch"] == arch)
        .unwrap_or_else(|| panic!("package {name}.{arch} is in the view"));
    entry["entry"]["disposition"]["include"]
        .as_bool()
        .expect("an actionable package carries include")
}

fn repo_group<'a>(view: &'a Value, section_id: &str) -> &'a Value {
    view["repo_groups"]
        .as_array()
        .expect("repo_groups array")
        .iter()
        .find(|r| r["section_id"] == section_id)
        .unwrap_or_else(|| panic!("repo group {section_id} is in the view"))
}

fn package_group<'a>(view: &'a Value, name: &str) -> &'a Value {
    view["package_groups"]
        .as_array()
        .expect("package_groups array")
        .iter()
        .find(|g| g["name"] == name)
        .unwrap_or_else(|| panic!("package group {name} is in the view"))
}

fn group_is_renderable(view: &Value, name: &str) -> bool {
    package_group(view, name)["render_state"] == "renderable"
}

/// What a group decision means for the image: `Container Management` is
/// installed with `dnf group install`, and its members are not also
/// installed one by one.
fn group_installed(export: &Export) -> bool {
    export.group_install_list() == [CONTAINER_GROUP]
        && !export.installs("buildah")
        && !export.installs("containernetworking-plugins")
}

// -- Fixtures --------------------------------------------------------------

/// Config, tuned, and one `/var` directory whose only creator is a
/// `config.files` entry. Three of the table's cases read this one host.
fn kernel_and_storage_snapshot() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: DRIFTIFY_CONF.into(),
                kind: ConfigFileKind::Unowned,
                category: ConfigCategory::KernelModule,
                content: "options kvm_intel nested=1\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: APPONE_CONF.into(),
                kind: ConfigFileKind::Unowned,
                category: ConfigCategory::Tmpfiles,
                content: format!("{APPONE_D_LINE}\n"),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
    });
    snap.kernel_boot = Some(KernelBootSection {
        tuned_active: TUNED_PROFILE.into(),
        tuned_disposition: Disposition::included(),
        ..Default::default()
    });
    snap.storage = Some(StorageSection {
        var_directories: vec![VarDirectory {
            path: APPONE_VAR_DIR.into(),
            ownership: stat_ownership(APPONE_VAR_MODE, 0, "root"),
            backing: Some(VarDirBacking::Tmpfiles {
                conf: APPONE_CONF.into(),
                line: APPONE_D_LINE.into(),
            }),
        }],
        ..Default::default()
    });
    snap
}

fn empty_baseline() -> BaselineData {
    BaselineData {
        image_digest: "sha256:test".into(),
        packages: std::collections::HashMap::new(),
        extracted_at: "2026-05-17T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

fn vendor_package(name: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: VENDOR_REPO.into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// A `Verified` repo with two actionable unlocked members and no repo op
/// applied. The baseline puts both in the Site bucket so they normalize
/// to included; without it every op below would already be a no-op.
fn vendor_repo_snapshot() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = Some(empty_baseline());
    snap.rpm = Some(RpmSection {
        packages_added: vec![vendor_package("alpha"), vendor_package("beta")],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap
}

/// The § 3.7 host example: "Container Management" has two present
/// non-leaf members, both excluded at normalization, and one declared
/// member absent from `packages_added`. `vim` is a leaf non-member, so
/// the individual install block is never empty and the member-absence
/// checks cannot hold against an unparsed list.
fn container_group_snapshot() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = Some(empty_baseline());
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "buildah".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "containernetworking-plugins".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "vim".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["vim.x86_64".into()]),
        auto_packages: Some(vec![
            "buildah.x86_64".into(),
            "containernetworking-plugins.x86_64".into(),
        ]),
        baseline_suppressed: Some(vec!["podman.x86_64".into()]),
        installed_groups: Some(vec![InstalledGroup {
            name: CONTAINER_GROUP.into(),
            members: vec![
                "buildah".into(),
                "containernetworking-plugins".into(),
                "podman".into(),
            ],
            membership: inspectah_core::types::rpm::GroupMembership::Verified { missing: vec![] },
            ..Default::default()
        }]),
        ..Default::default()
    });
    snap
}

// -- Op bodies -------------------------------------------------------------

fn op_body(op: RefinementOp) -> Value {
    serde_json::to_value(TimelineEntry::Op(op)).expect("a timeline entry serializes")
}

fn set_include(item_id: ItemId, include: bool) -> Value {
    op_body(RefinementOp::SetInclude {
        item_id,
        include,
        acknowledged: false,
    })
}

fn exclude_config(path: &str) -> Value {
    set_include(
        ItemId::Config {
            path: path.to_string(),
        },
        false,
    )
}

// -- The table -------------------------------------------------------------

type Pin = fn(&Value, &Export);

struct Case {
    /// What this case asks, and of which surface.
    name: &'static str,
    endpoint: &'static str,
    snapshot: fn() -> InspectionSnapshot,
    /// Ops applied before the first GET, to reach the state the case
    /// starts from. Never the op under test.
    setup: fn() -> Vec<Value>,
    /// The one op the undo and redo legs move.
    op: fn() -> Value,
    /// What the surface answers about the entity under test.
    surface: fn(&Value) -> bool,
    /// What the export renders for the same entity.
    export: fn(&Export) -> bool,
    /// The answer before the op. The op must move it: every post-op
    /// assertion expects `!before` on both sides, so a case whose op
    /// does not apply fails rather than comparing two unchanged values.
    before: bool,
    /// Concrete values the before-state must show. Equality between two
    /// sources is satisfied by two silences; these are not.
    pin_before: Pin,
    /// The same for the after-state, and different values.
    pin_after: Pin,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "Kernel & Boot mirror of a Config exclusion \
                   (SetInclude(Config(/etc/modprobe.d/driftify.conf), false))",
            endpoint: "/api/snapshot/sections",
            snapshot: kernel_and_storage_snapshot,
            setup: Vec::new,
            op: || exclude_config(DRIFTIFY_CONF),
            surface: |s| kernel_boot_include(s, DRIFTIFY_CONF),
            export: |e| e.has(DRIFTIFY_EXPORT_PATH),
            before: true,
            pin_before: |s, e| {
                assert_eq!(
                    kernel_boot_row(s, DRIFTIFY_CONF)["decision"]["item_id"],
                    json!({"kind": "Config", "key": {"path": DRIFTIFY_CONF}}),
                    "the row names the entity an /api/op payload would name"
                );
                assert_eq!(
                    e.text(DRIFTIFY_EXPORT_PATH),
                    "options kvm_intel nested=1\n",
                    "the included file reaches the image with its content"
                );
            },
            pin_after: |s, e| {
                assert_eq!(
                    kernel_boot_row(s, DRIFTIFY_CONF)["decision"]["disposition"]["include"],
                    json!(false),
                    "the mirror row reports the exclusion"
                );
                assert_eq!(
                    e.text(DRIFTIFY_EXPORT_PATH),
                    "",
                    "the excluded file is absent from the tarball"
                );
            },
        },
        Case {
            name: "tuned row and the active_profile line \
                   (SetInclude(TunedSelection, false))",
            endpoint: "/api/snapshot/sections",
            snapshot: kernel_and_storage_snapshot,
            setup: Vec::new,
            op: || set_include(ItemId::TunedSelection, false),
            surface: |s| kernel_boot_include(s, "tuned_active"),
            export: |e| {
                e.containerfile()
                    .contains("RUN echo \"throughput-performance\" > /etc/tuned/active_profile")
            },
            before: true,
            pin_before: |s, e| {
                assert_eq!(
                    kernel_boot_row(s, "tuned_active")["subtitle"],
                    json!(TUNED_PROFILE),
                    "the row names the profile the Containerfile activates"
                );
                assert!(
                    e.containerfile()
                        .contains("    && echo \"manual\" > /etc/tuned/profile_mode"),
                    "the whole tuned block renders, not only the echo line"
                );
            },
            pin_after: |s, e| {
                assert_eq!(
                    kernel_boot_row(s, "tuned_active")["decision"]["disposition"]["include"],
                    json!(false)
                );
                assert!(
                    !e.containerfile().contains("active_profile"),
                    "an excluded profile leaves no activation behind"
                );
            },
        },
        Case {
            name: "Storage /var advisory and the export's provisioning block \
                   (SetInclude(Config(/etc/tmpfiles.d/appone.conf), false))",
            endpoint: "/api/snapshot/sections",
            snapshot: kernel_and_storage_snapshot,
            setup: Vec::new,
            op: || exclude_config(APPONE_CONF),
            surface: |s| var_dir_has_advisory(s, APPONE_VAR_DIR),
            export: |e| e.containerfile().contains(VAR_PROVISIONING_COPY),
            before: false,
            pin_before: |s, e| {
                assert_eq!(
                    var_row(s, "var_directories")["subtitle"],
                    json!(ALL_BACKED_STATE),
                    "the carried directory is summarized as backed"
                );
                assert_eq!(
                    var_row(s, APPONE_VAR_DIR)["detail"],
                    json!("0750 root:root"),
                    "a carried directory departing from the default mode \
                     still earns an inventory row, so the advisory check \
                     above is about the advisory and not about the row"
                );
                assert!(
                    e.has(APPONE_EXPORT_PATH),
                    "the creator the view calls carried is in the tarball"
                );
                assert!(
                    !e.containerfile().contains(VAR_PROVISIONING_HEADER),
                    "and the export provisions nothing itself"
                );
            },
            pin_after: |s, e| {
                let row = var_row(s, APPONE_VAR_DIR);
                assert_eq!(row["advisory"]["advisory_type"], json!("unbacked_var_dir"));
                assert_eq!(
                    row["advisory"]["rationale"],
                    json!(APPONE_RATIONALE),
                    "the rationale names the fragment the export dropped"
                );
                assert_eq!(
                    var_row(s, "var_directories")["subtitle"],
                    json!(ONE_UNBACKED_STATE),
                    "the summary counts it"
                );
                assert!(
                    !e.has(APPONE_EXPORT_PATH),
                    "the fragment the rationale names is gone from the tarball"
                );
                assert!(
                    e.containerfile().contains(VAR_PROVISIONING_HEADER),
                    "so the export takes the directory on itself: {}",
                    e.containerfile()
                );
            },
        },
        Case {
            name: "repo exclusion in /api/view (SetInclude(Repo(vendor), false))",
            endpoint: "/api/view",
            snapshot: vendor_repo_snapshot,
            setup: Vec::new,
            op: || {
                set_include(
                    ItemId::Repo {
                        path: VENDOR_REPO.to_string(),
                    },
                    false,
                )
            },
            surface: |v| package_included(v, "alpha", "x86_64"),
            export: |e| e.installs("alpha"),
            before: true,
            pin_before: |v, e| {
                let repo = repo_group(v, VENDOR_REPO);
                assert_eq!(repo["effective_member_count"], json!(2));
                assert_eq!(repo["effective_included"], json!(2));
                assert_eq!(repo["kept"], json!(true));
                assert_eq!(
                    e.active_install_list(),
                    vec!["alpha".to_string(), "beta".to_string()],
                    "both members are installed individually"
                );
            },
            pin_after: |v, e| {
                let repo = repo_group(v, VENDOR_REPO);
                assert_eq!(repo["effective_member_count"], json!(2));
                assert_eq!(
                    repo["effective_included"],
                    json!(0),
                    "the exclusion cascades to both members"
                );
                assert_eq!(repo["kept"], json!(false));
                assert!(
                    !package_included(v, "beta", "x86_64"),
                    "the view reports the cascade on the other member too"
                );
                assert!(
                    e.active_install_list().is_empty(),
                    "and the export installs neither: {:?}",
                    e.active_install_list()
                );
            },
        },
        Case {
            name: "repo re-include after an exclusion \
                   (SetInclude(Repo(vendor), true) over an excluded repo)",
            endpoint: "/api/view",
            snapshot: vendor_repo_snapshot,
            setup: || {
                vec![set_include(
                    ItemId::Repo {
                        path: VENDOR_REPO.to_string(),
                    },
                    false,
                )]
            },
            op: || {
                set_include(
                    ItemId::Repo {
                        path: VENDOR_REPO.to_string(),
                    },
                    true,
                )
            },
            surface: |v| package_included(v, "alpha", "x86_64"),
            export: |e| e.installs("alpha"),
            before: false,
            pin_before: |v, e| {
                assert_eq!(repo_group(v, VENDOR_REPO)["kept"], json!(false));
                assert!(e.active_install_list().is_empty());
            },
            pin_after: |v, e| {
                let repo = repo_group(v, VENDOR_REPO);
                assert_eq!(repo["effective_included"], json!(2));
                assert_eq!(repo["kept"], json!(true));
                assert_eq!(
                    e.active_install_list(),
                    vec!["alpha".to_string(), "beta".to_string()]
                );
            },
        },
        Case {
            name: "group include in /api/view \
                   (SetInclude(Group(Container Management), true))",
            endpoint: "/api/view",
            snapshot: container_group_snapshot,
            setup: Vec::new,
            op: || {
                set_include(
                    ItemId::Group {
                        name: CONTAINER_GROUP.to_string(),
                    },
                    true,
                )
            },
            surface: |v| group_is_renderable(v, CONTAINER_GROUP),
            export: group_installed,
            before: false,
            pin_before: |v, e| {
                let group = package_group(v, CONTAINER_GROUP);
                // Both present members normalize to excluded and no
                // group op has run, so this is § 3.7's "member excluded
                // without a group op", not an excluded group.
                assert_eq!(group["render_state"], json!("degraded"));
                assert_eq!(group["degradation_reason"], json!("member_excluded"));
                assert_eq!(
                    group["effective_member_count"],
                    json!(2),
                    "podman is declared but absent, so it is not effective"
                );
                assert_eq!(group["effective_included"], json!(0));
                assert_eq!(
                    e.active_install_list(),
                    vec!["vim".to_string()],
                    "the leaf non-member keeps the install block non-empty, \
                     so the member checks are not read off an unparsed list"
                );
            },
            pin_after: |v, e| {
                let group = package_group(v, CONTAINER_GROUP);
                assert_eq!(group["render_state"], json!("renderable"));
                assert_eq!(group["effective_included"], json!(2));
                assert_eq!(e.group_install_list(), vec![CONTAINER_GROUP.to_string()]);
                assert_eq!(
                    e.active_install_list(),
                    vec!["vim".to_string()],
                    "the group install carries its members, so they leave \
                     the individual install list"
                );
            },
        },
        Case {
            name: "group exclusion in /api/view \
                   (SetInclude(Group(Container Management), false) over an included group)",
            endpoint: "/api/view",
            snapshot: container_group_snapshot,
            setup: || {
                vec![set_include(
                    ItemId::Group {
                        name: CONTAINER_GROUP.to_string(),
                    },
                    true,
                )]
            },
            op: || {
                set_include(
                    ItemId::Group {
                        name: CONTAINER_GROUP.to_string(),
                    },
                    false,
                )
            },
            surface: |v| group_is_renderable(v, CONTAINER_GROUP),
            export: group_installed,
            before: true,
            pin_before: |v, e| {
                assert_eq!(
                    package_group(v, CONTAINER_GROUP)["render_state"],
                    json!("renderable")
                );
                assert_eq!(e.group_install_list(), vec![CONTAINER_GROUP.to_string()]);
                assert_eq!(e.active_install_list(), vec!["vim".to_string()]);
            },
            pin_after: |v, e| {
                assert_eq!(
                    package_group(v, CONTAINER_GROUP)["render_state"],
                    json!("excluded")
                );
                assert!(e.group_install_list().is_empty());
                assert_eq!(
                    e.active_install_list(),
                    vec!["vim".to_string()],
                    "an excluded group installs neither as a group nor \
                     member by member"
                );
            },
        },
    ]
}

/// The message a caught panic carried, for the failure table.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_string())
}

/// Every case, every step, reported together.
///
/// The runner collects rather than asserting in place. Eight cases times
/// four steps is a table, and a runner that panics on the first cell
/// answers one question per run: two reviewers independently rebuilt the
/// same `skip(N).take(1)` harness to get the rest of it. A change that
/// moves several cases at once is also the normal case here, since all
/// four legs of one op share a surface reader.
///
/// `pin` is a plain `fn` and asserts internally, so it runs under
/// `catch_unwind`. The default hook still prints each panic's own
/// file and line as it happens; the table at the end is the index.
#[tokio::test]
async fn every_decision_surface_reflects_the_export() {
    let mut failures: Vec<String> = Vec::new();

    for case in cases() {
        let state = state((case.snapshot)());
        let app = app(state);

        for op in (case.setup)() {
            post_ok(&app, "/api/op", op).await;
        }

        let steps: [(&str, bool, Pin); 4] = [
            ("before the op", case.before, case.pin_before),
            ("after the op", !case.before, case.pin_after),
            ("after undo", case.before, case.pin_before),
            ("after redo", !case.before, case.pin_after),
        ];

        for (i, (step, expected, pin)) in steps.into_iter().enumerate() {
            match i {
                0 => {}
                1 => post_ok(&app, "/api/op", (case.op)()).await,
                2 => post_ok(&app, "/api/undo", json!({})).await,
                _ => post_ok(&app, "/api/redo", json!({})).await,
            }

            let surface = get_json(&app, case.endpoint).await;
            let export = export_of(&app).await;

            let got = (case.surface)(&surface);
            if got != expected {
                failures.push(format!(
                    "{}\n    {step}: the surface must report {expected}, reported {got}",
                    case.name
                ));
            }
            let got = (case.export)(&export);
            if got != expected {
                failures.push(format!(
                    "{}\n    {step}: the export must render {expected}, rendered {got}",
                    case.name
                ));
            }
            if let Err(payload) =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pin(&surface, &export)))
            {
                failures.push(format!(
                    "{}\n    {step}: pinned value: {}",
                    case.name,
                    panic_text(payload.as_ref())
                ));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "{} decision-surface check(s) failed:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

// -- Reset and resume ------------------------------------------------------
//
// These two do not fit the table: neither moves a single op, and both
// compare a whole surface against a separately built one rather than
// asking one question of it.

/// Everything a surface comparison needs: the sections document, the
/// view's decision-bearing arrays, and the rendered export.
async fn surfaces(app: &axum::Router) -> (Value, Value, BTreeMap<String, String>) {
    let sections = get_json(app, "/api/snapshot/sections").await;
    let view = get_json(app, "/api/view").await;
    (sections, view, export_of(app).await.files)
}

#[tokio::test]
async fn reset_returns_the_surfaces_of_a_fresh_session() {
    let live = state(kernel_and_storage_snapshot());
    let live_app = app(live);

    // The baseline is read from a second server on the same snapshot, so
    // "equal after reset" is not satisfied by a surface that never moved.
    let fresh = state(kernel_and_storage_snapshot());
    let fresh_app = app(fresh);
    let (base_sections, base_view, base_files) = surfaces(&fresh_app).await;

    post_ok(&live_app, "/api/op", exclude_config(DRIFTIFY_CONF)).await;
    post_ok(&live_app, "/api/op", exclude_config(APPONE_CONF)).await;

    // Read the surfaces while the ops stand: this is what fills any
    // projection cache, and what reset has to displace.
    let (dirty_sections, _, dirty_files) = surfaces(&live_app).await;
    assert_ne!(
        dirty_sections, base_sections,
        "the ops must move the sections, or the comparison after reset \
         is between two states that were never different"
    );
    assert_ne!(dirty_files, base_files, "and must move the export");

    post_ok(&live_app, "/api/reset", json!({})).await;

    let (sections, view, files) = surfaces(&live_app).await;
    assert_eq!(
        sections, base_sections,
        "reset returns the sections of a fresh session"
    );
    assert_eq!(view["config_files"], base_view["config_files"]);
    assert_eq!(files, base_files, "and a fresh export");
}

const AUTOSAVE_SCHEMA_VERSION: u32 = 3;

fn write_scan_tarball(path: &std::path::Path, snap: &InspectionSnapshot) {
    use flate2::Compression;
    use flate2::write::GzEncoder;

    let json = serde_json::to_string_pretty(snap).unwrap();
    let gz = GzEncoder::new(std::fs::File::create(path).unwrap(), Compression::default());
    let mut tar = tar::Builder::new(gz);
    let bytes = json.as_bytes();
    let mut header = tar::Header::new_gnu();
    header.set_path("host/inspection-snapshot.json").unwrap();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append(&header, bytes).unwrap();
    tar.finish().unwrap();
}

#[tokio::test]
async fn a_resumed_session_serves_the_surfaces_of_its_replayed_timeline() {
    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("scan.tar.gz");
    let mut snap = crate::own_base::with_own_base(kernel_and_storage_snapshot());
    // `from_tarball` rejects a snapshot with no provenance.
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah-test".into(),
        config_hash: "abc".into(),
    });
    write_scan_tarball(&tarball, &snap);

    let autosaved = TimelineEntry::Op(RefinementOp::SetInclude {
        item_id: ItemId::Config {
            path: APPONE_CONF.to_string(),
        },
        include: false,
        acknowledged: false,
    });
    save_session(
        &SessionState {
            schema_version: AUTOSAVE_SCHEMA_VERSION,
            tarball_path: tarball.clone(),
            tarball_hash: compute_tarball_hash(&tarball).unwrap(),
            timeline: vec![autosaved],
            cursor: 1,
            saved_at: "2026-10-30T00:00:00Z".into(),
        },
        &tarball,
    )
    .unwrap();

    let resumed = Arc::new(AppState {
        session: Arc::new(Mutex::new(
            RefineSession::resume_from(&tarball)
                .expect("resume succeeds")
                .expect("a session file exists"),
        )),
    });
    let resumed_app = app(resumed);

    // Read the resumed surfaces first, then move the session: the second
    // comparison is the one a stale projection fails.
    let (resumed_sections, _, _) = surfaces(&resumed_app).await;
    post_ok(&resumed_app, "/api/op", exclude_config(DRIFTIFY_CONF)).await;
    let (sections, view, files) = surfaces(&resumed_app).await;
    assert_ne!(
        sections, resumed_sections,
        "the second op must move the sections"
    );

    // A fresh session driven through the same two ops over the API.
    let fresh = state(snap);
    let fresh_app = app(fresh);
    post_ok(&fresh_app, "/api/op", exclude_config(APPONE_CONF)).await;
    post_ok(&fresh_app, "/api/op", exclude_config(DRIFTIFY_CONF)).await;
    let (fresh_sections, fresh_view, fresh_files) = surfaces(&fresh_app).await;

    assert_eq!(
        sections, fresh_sections,
        "a resumed timeline serves the sections its ops produce"
    );
    assert_eq!(view["config_files"], fresh_view["config_files"]);
    assert_eq!(files, fresh_files, "and renders the same export");
    assert!(
        var_dir_has_advisory(&sections, APPONE_VAR_DIR),
        "the replayed exclusion reaches the /var advisory, so the equality \
         above is between two surfaces that both moved"
    );
}

// -- What each single-host row family sends (convergence spec § 9.2) -------

/// The fields every single-host row DTO sends in place of `include`,
/// `locked` and `attention_reason` (spec § 9.2).
const DECISION_FIELDS: [&str; 3] = ["disposition", "level", "advisories"];
/// The fields no single-host row DTO sends any more.
const RETIRED_FIELDS: [&str; 4] = ["include", "locked", "attention_reason", "shadow_rationale"];
use crate::row_families::{CRON_PATH, GENERATED_TIMER, row_families_snapshot};

fn families_app() -> axum::Router {
    app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(row_families_snapshot()))),
    }))
}

/// `row` sends the three decision fields, with `disposition` and `level`
/// as given, and none of the retired ones.
#[track_caller]
fn assert_decision(family: &str, row: &Value, disposition: Value, level: &str) {
    for field in DECISION_FIELDS {
        assert!(row.get(field).is_some(), "{family} sends `{field}`: {row}");
    }
    for field in RETIRED_FIELDS {
        assert!(
            row.get(field).is_none(),
            "{family} sends no `{field}`: {row}"
        );
    }
    assert_eq!(row["disposition"], disposition, "{family}: {row}");
    assert_eq!(row["level"], level, "{family}: {row}");
}

fn only<'a>(view: &'a Value, list: &str) -> &'a Value {
    let rows = view[list]
        .as_array()
        .unwrap_or_else(|| panic!("{list}: {view}"));
    assert_eq!(rows.len(), 1, "{list}: {rows:?}");
    &rows[0]
}

/// One case per row of § 9.2's single-host table: each DTO sends
/// `disposition`, `level` and `advisories`, and no `include`, `locked`,
/// `attention_reason` or `shadow_rationale`.
#[tokio::test]
async fn every_row_family_sends_disposition_level_advisories() {
    let app = families_app();
    let view = get_json(&app, "/api/view").await;
    let included = json!({"kind": "decided", "include": true, "edited": false});

    // Packages: the disposition stays on the core row, beside the level.
    let packages = view["packages"].as_array().expect("packages");
    let package = |name: &str| {
        packages
            .iter()
            .find(|p| p["entry"]["name"] == name)
            .unwrap_or_else(|| panic!("{name}: {packages:?}"))
    };
    for name in ["httpd", "localtool"] {
        let row = package(name);
        assert!(
            row.get("level").is_some() && row.get("advisories").is_some(),
            "{row}"
        );
        assert!(row["entry"].get("locked").is_none(), "{row}");
    }
    assert_eq!(package("httpd")["level"], "plain");
    assert_eq!(
        package("localtool")["entry"]["disposition"]["reason"]["kind"],
        "unknown_provenance"
    );
    assert_eq!(
        package("localtool")["level"],
        "warn",
        "an unknown provenance is `warn`"
    );

    let config = view["config_files"]
        .as_array()
        .expect("config_files")
        .iter()
        .find(|c| c["entry"]["path"] == DRIFTIFY_CONF)
        .expect("the decided config row");
    assert_eq!(config["entry"]["disposition"], included);
    assert_eq!(config["level"], "plain");
    assert_eq!(config["advisories"], json!([]));
    for field in RETIRED_FIELDS {
        assert!(config.get(field).is_none() && config["entry"].get(field).is_none());
    }

    let units = view["unit_states"].as_array().expect("unit_states");
    let unit = |name: &str| {
        units
            .iter()
            .find(|u| u["unit"] == name)
            .unwrap_or_else(|| panic!("{name}: {units:?}"))
    };
    assert_decision(
        "unit state",
        unit("httpd.service"),
        included.clone(),
        "plain",
    );
    assert_decision(
        "locked unit state",
        unit("kdump.service"),
        json!({"kind": "locked", "reason": {"kind": "incompatible_service"}}),
        "locked",
    );

    let dropins = view["unit_dropins"].as_array().expect("unit_dropins");
    let dropin = |path: &str| {
        dropins
            .iter()
            .find(|d| d["path"] == path)
            .unwrap_or_else(|| panic!("{path}: {dropins:?}"))
    };
    let shadow = dropin("/etc/systemd/system/sshd.service");
    assert_decision("drop-in", shadow, included.clone(), "plain");
    assert_eq!(
        shadow["advisories"],
        json!([{"key": "full_shadow"}]),
        "a full shadow carries its advisory"
    );
    let plain = dropin("/etc/systemd/system/httpd.service.d/override.conf");
    assert_decision("drop-in", plain, included.clone(), "plain");
    assert_eq!(plain["advisories"], json!([]), "a drop-in carries none");

    assert_decision(
        "default target",
        &view["default_target"],
        included.clone(),
        "plain",
    );
    assert_eq!(view["default_target"]["target"], "multi-user.target");
    assert_decision(
        "quadlet",
        only(&view, "quadlets"),
        included.clone(),
        "plain",
    );
    assert_decision(
        "flatpak",
        only(&view, "flatpaks"),
        json!({"kind": "decided", "include": false, "edited": false}),
        "plain",
    );
    assert_decision("tuned", only(&view, "tuned"), included.clone(), "plain");
    assert_decision(
        "language environment",
        only(&view, "language_packages"),
        json!({"kind": "decided", "include": false, "reason": {"kind": "low_confidence"}, "edited": false}),
        "plain",
    );
    let unmanaged = &only(&view, "unmanaged_files")["items"][0];
    assert_decision("unmanaged file", unmanaged, included.clone(), "plain");
    let timer = only(&view, "generated_timers");
    assert_decision("generated timer", timer, included.clone(), "plain");
    assert!(timer.get("cron_job_excluded").is_none(), "{timer}");
    assert_decision(
        "account",
        only(&view, "users_groups_decisions"),
        included.clone(),
        "plain",
    );

    // A reference row's decision: the kernel-module pointer row.
    let sections = get_json(&app, "/api/snapshot/sections").await;
    let decision = &kernel_boot_row(&sections, DRIFTIFY_CONF)["decision"];
    assert_eq!(decision["disposition"], included, "{decision}");
    assert_eq!(decision["level"], "plain", "{decision}");
    assert!(
        decision.get("include").is_none() && decision.get("locked").is_none(),
        "{decision}"
    );
}

/// A generated timer whose cron job is excluded sends its
/// `cron_job_excluded` reason and the field read from it, and an include
/// is still refused.
#[tokio::test]
async fn generated_timer_keeps_cron_job_excluded_and_refuses_include() {
    let app = families_app();
    post_ok(
        &app,
        "/api/op",
        set_include(
            ItemId::CronJob {
                path: CRON_PATH.into(),
            },
            false,
        ),
    )
    .await;
    let view = get_json(&app, "/api/view").await;
    let timer = only(&view, "generated_timers");
    assert_eq!(timer["name"], GENERATED_TIMER);
    assert_eq!(timer["disposition"]["kind"], "decided", "{timer}");
    assert_eq!(timer["disposition"]["include"], false, "{timer}");
    assert_eq!(
        timer["disposition"]["reason"],
        json!({"kind": "cron_job_excluded", "cron_job": CRON_PATH}),
        "{timer}"
    );
    assert_eq!(timer["cron_job_excluded"], CRON_PATH, "{timer}");
    assert_eq!(timer["level"], "plain");
    assert!(timer.get("include").is_none() && timer.get("locked").is_none());

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/op")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&set_include(
                        ItemId::GeneratedTimer {
                            name: GENERATED_TIMER.into(),
                        },
                        true,
                    ))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "including a timer whose cron job is excluded is refused"
    );
}

/// A machine-state row that holds content sends its decided disposition,
/// with its `machine_state` reason, its carry advisories and `override`
/// from its level; a withheld row sends neither field and `never`.
#[test]
fn machine_state_rows_send_disposition_and_advisories() {
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::machine_state::{
        CarriableMember, MachineStateMember, WithheldConfigEntry,
    };
    let mut snap = InspectionSnapshot::new();
    snap.config = Some(ConfigSection {
        withheld: vec![WithheldConfigEntry {
            path: "/etc/krb5.keytab".into(),
            kind: ConfigFileKind::Unowned,
            package: None,
            member: MachineStateMember::KerberosKeytab,
            mode: Some(0o600),
            size: Some(82),
            aggregate: None,
        }],
        files: vec![
            ConfigFileEntry {
                path: "/etc/iscsi/initiatorname.iscsi".into(),
                kind: ConfigFileKind::Unowned,
                content: "InitiatorName=iqn.1994-05.com.redhat:test\n".into(),
                disposition: Disposition::decided(
                    false,
                    Some(DefaultReason::MachineState {
                        member: CarriableMember::IscsiInitiatorName,
                    }),
                ),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/hostname".into(),
                kind: ConfigFileKind::Unowned,
                content: "web-01\n".into(),
                disposition: Disposition::Decided {
                    include: true,
                    reason: Some(DefaultReason::MachineState {
                        member: CarriableMember::Hostname,
                    }),
                    edited: true,
                },
                ..Default::default()
            },
        ],
    });
    let rows = serde_json::to_value(inspectah_web::adapter::machine_state_rows(&snap))
        .expect("the rows serialize");
    let row = |path: &str| {
        rows.as_array()
            .expect("rows")
            .iter()
            .find(|r| r["path"] == path)
            .unwrap_or_else(|| panic!("{path}: {rows}"))
            .clone()
    };

    let iqn = row("/etc/iscsi/initiatorname.iscsi");
    assert_eq!(
        iqn["disposition"],
        json!({"kind": "decided", "include": false,
               "reason": {"kind": "machine_state", "member": "iscsi_initiator_name"},
               "edited": false})
    );
    assert_eq!(iqn["advisories"], json!([]));
    assert_eq!(iqn["override"], "warn", "the IQN's level");
    assert_eq!(iqn["item_id"]["kind"], "Config");

    let hostname = row("/etc/hostname");
    assert_eq!(hostname["disposition"]["include"], true);
    assert_eq!(hostname["disposition"]["edited"], true);
    assert_eq!(hostname["override"], "plain", "the hostname's level");

    let keytab = row("/etc/krb5.keytab");
    assert_eq!(keytab["override"], "never");
    for field in ["disposition", "advisories", "include", "item_id"] {
        assert!(
            keytab.get(field).is_none(),
            "a withheld row sends no `{field}`: {keytab}"
        );
    }
    for r in [&iqn, &hostname] {
        assert!(r.get("include").is_none(), "{r}");
    }
}

// ── § 3.4: each unit advisory, from its typed fact, on the view's row ──

mod unit_advisories {
    use super::*;
    use inspectah_core::types::advisory::CarryAdvisory;
    use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
    use inspectah_core::types::scheduled::{ScheduledTaskSection, SystemdTimer, TimerTrigger};
    use inspectah_core::types::units::{
        AlsoMember, CarriedUnit, MemberLinks, PresetDefault, UnitAction, UnitFragment, UnitName,
        UnitSection, UnitState, UnitStateChange, UnitSubject,
    };

    /// A configuration file an instance reads.
    const CONF: &str = "/etc/w/a.conf";
    /// The instance the instance cases enable.
    const INSTANCE: &str = "w@a.service";
    /// Its data directory under `/var`.
    const DATA: &str = "/var/lib/w/a";

    fn name(unit: &str) -> UnitName {
        unit.to_owned().try_into().expect("a unit name")
    }

    fn change(unit: &str, fragment: UnitFragment, state: UnitState) -> UnitStateChange {
        let carried =
            CarriedUnit::try_from(UnitSubject::new(name(unit), fragment).expect("a subject"))
                .expect("a carried unit");
        UnitStateChange::new(carried, state, None).expect("a state change")
    }

    fn vendor(unit: &str, owner: Option<&str>) -> UnitFragment {
        UnitFragment::Vendor {
            file: name(unit),
            owning_package: owner.map(str::to_owned),
        }
    }

    /// An enabled instance of a vendor template reading `required` and
    /// holding `data` under `/var`.
    fn instance(required: &[&str], data: &[&str]) -> UnitStateChange {
        let mut c = change(INSTANCE, vendor("w@.service", None), UnitState::Enabled);
        c.required_config = required.iter().map(|p| (*p).to_owned()).collect();
        c.data_paths = data.iter().map(|p| (*p).to_owned()).collect();
        c
    }

    /// A snapshot holding `changes` and the config `files`, with a
    /// description of each timer, as the scan records one beside it.
    fn snapshot(changes: Vec<UnitStateChange>, files: &[&str]) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: files
                .iter()
                .map(|path| ConfigFileEntry {
                    path: (*path).into(),
                    category: ConfigCategory::Other,
                    content: "x".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                })
                .collect(),
        });
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            systemd_timers: changes
                .iter()
                .filter_map(|c| c.unit().name().as_str().strip_suffix(".timer"))
                .map(|stem| SystemdTimer {
                    name: stem.to_owned(),
                    source: "local".into(),
                    trigger: TimerTrigger::Unit(name(&format!("{stem}.service"))),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        snap.units = Some(UnitSection {
            state_changes: changes,
            ..Default::default()
        });
        snap
    }

    /// One case per advisory of § 3.4's unit table, each from the fact it is
    /// computed from, plus a row with no fact: the snapshot, the row, and the
    /// complete `advisories` list the view's row carries, payloads included.
    fn cases() -> Vec<(
        &'static str,
        InspectionSnapshot,
        &'static str,
        Vec<CarryAdvisory>,
    )> {
        let mut adds = change("a.service", vendor("a.service", None), UnitState::Enabled);
        adds.adds_links = true;

        let mut unknown = instance(&[], &[]);
        unknown.reads_unknown = true;

        let mut member_off = change("o.service", vendor("o.service", None), UnitState::Enabled);
        member_off.also = vec![AlsoMember {
            unit: name("m.service"),
            links: MemberLinks::Unlinked,
            vendor_drop_ins: Vec::new(),
        }];
        member_off.default_state = Some(PresetDefault::Enable);

        let mut raw = snapshot(vec![instance(&[CONF], &[])], &[CONF]);
        raw.redaction_state = Some(RedactionState::Raw);

        vec![
            (
                "no fact",
                snapshot(
                    vec![change(
                        "a.service",
                        vendor("a.service", None),
                        UnitState::Enabled,
                    )],
                    &[],
                ),
                "a.service",
                vec![],
            ),
            (
                "adds_links",
                snapshot(vec![adds], &[]),
                "a.service",
                vec![CarryAdvisory::AddsLinks],
            ),
            (
                "instance_reads_unknown, then instance_carried_alone",
                snapshot(vec![unknown], &[]),
                INSTANCE,
                vec![
                    CarryAdvisory::InstanceReadsUnknown,
                    CarryAdvisory::InstanceCarriedAlone,
                ],
            ),
            (
                "also_member_off",
                snapshot(vec![member_off], &[]),
                "o.service",
                vec![CarryAdvisory::AlsoMemberOff],
            ),
            (
                "target_needs_unit mask",
                snapshot(
                    vec![change(
                        "tmp.mount",
                        vendor("tmp.mount", Some("systemd")),
                        UnitState::Masked,
                    )],
                    &[],
                ),
                "tmp.mount",
                vec![CarryAdvisory::TargetNeedsUnit {
                    action: UnitAction::Mask,
                }],
            ),
            (
                "target_needs_unit disable",
                snapshot(
                    vec![change(
                        "bootc-fetch-apply-updates.timer",
                        vendor("bootc-fetch-apply-updates.timer", Some("systemd")),
                        UnitState::Disabled,
                    )],
                    &[],
                ),
                "bootc-fetch-apply-updates.timer",
                vec![CarryAdvisory::TargetNeedsUnit {
                    action: UnitAction::Disable,
                }],
            ),
            (
                "instance_config_unchecked",
                raw,
                INSTANCE,
                vec![CarryAdvisory::InstanceConfigUnchecked { path: CONF.into() }],
            ),
            (
                "instance_data_under_var",
                snapshot(vec![instance(&[CONF], &[DATA])], &[CONF]),
                INSTANCE,
                vec![CarryAdvisory::InstanceDataUnderVar {
                    unit: name(INSTANCE),
                    paths: vec![DATA.into()],
                }],
            ),
        ]
    }

    /// § 3.4 rule 4 and § 9.2, the aggregate half: the fleet view's unit
    /// row carries the same list, read through `unit_row_advisories`, for
    /// each case of the single-host half below. No row of these carries a
    /// prevalence, so no fleet winner advisory joins it.
    #[tokio::test]
    async fn aggregate_unit_rows_carry_unit_advisories() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        for (case, snap, unit, want) in cases() {
            let mut snap = crate::scanned(snap);
            snap.aggregate_meta = Some(AggregateSnapshotMeta {
                label: "fleet".into(),
                host_count: 1,
                hostnames: vec!["host-a".into()],
                merged_at: "2026-11-11T00:00:00+00:00".into(),
                baseline_provisional: false,
                section_host_counts: Default::default(),
                hosts: Vec::new(),
            });
            let app = app(Arc::new(AppState {
                session: Arc::new(Mutex::new(RefineSession::new(snap))),
            }));
            let view = get_json(&app, "/api/aggregate/view").await;
            let units = view["sections"]
                .as_array()
                .expect("sections")
                .iter()
                .find(|s| s["id"] == "units")
                .unwrap_or_else(|| panic!("{case}: no units section"));
            let rows: Vec<&Value> = units["items"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(
                    ["consensus", "near_consensus", "divergent"]
                        .into_iter()
                        .flat_map(|z| units["zones"][z]["items"].as_array().into_iter().flatten()),
                )
                .filter(|r| r["item_id"]["kind"] == "Unit" && r["item_id"]["key"]["unit"] == unit)
                .collect();
            assert_eq!(rows.len(), 1, "{case}: one row for {unit}: {units}");
            assert_eq!(
                rows[0]["advisories"],
                serde_json::to_value(&want).expect("advisories serialize"),
                "{case}"
            );
        }
    }

    /// § 3.4 rule 4 and § 9.2: the single-host projection puts each unit
    /// advisory, computed from its typed fact, in the row's `advisories`
    /// that `/api/view` serves, with its payload.
    #[tokio::test]
    async fn each_unit_advisory_reaches_the_view_from_its_fact() {
        for (case, snap, unit, want) in cases() {
            let app = app(state(snap));
            let view = get_json(&app, "/api/view").await;
            let row = view["unit_states"]
                .as_array()
                .expect("unit_states")
                .iter()
                .find(|u| u["unit"] == unit)
                .unwrap_or_else(|| panic!("{case}: no row for {unit}: {}", view["unit_states"]));
            assert_eq!(
                row["advisories"],
                serde_json::to_value(&want).expect("advisories serialize"),
                "{case}"
            );
        }
    }
}
