//! The System Tuning fixtures the frontend's navigation test loads, held
//! to what the real handlers return (spec § 8 case 22).
//!
//! Each session is built by the collector-driven harness the scan tests
//! use, then served by the real router. Every response body is compared
//! with `crates/web/ui/src/__tests__/fixtures/system-tuning/
//! <session>.<endpoint>.json`, so a backend change that alters what the
//! frontend receives fails here until the fixtures are re-recorded:
//!
//! ```text
//! UPDATE_SYSTEM_TUNING_FIXTURES=1 cargo test -p inspectah-web --test integration system_tuning_fixtures_test::
//! ```

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_refine::session::RefineSession;
use inspectah_web::handlers::AppState;
use tower::ServiceExt;

use crate::sysctl_hosts::{SysctlHost, reload, scan, session};
use crate::unit_hosts;

/// Set to write the fixtures instead of comparing against them.
const UPDATE_VAR: &str = "UPDATE_SYSTEM_TUNING_FIXTURES";
/// Where the frontend's tests read the fixtures, under this crate.
const FIXTURE_DIR: &str = "ui/src/__tests__/fixtures/system-tuning";
/// The fleet merge stamps the wall clock into `merged_at`, which the
/// health body reports. The aggregate session is pinned to this value so
/// its fixtures are the same on every run.
const FIXED_MERGED_AT: &str = "2026-11-11T00:00:00+00:00";

/// The endpoints every session is recorded at, by fixture name.
const SINGLE_HOST_ENDPOINTS: &[(&str, &str)] = &[
    ("health", "/api/health"),
    ("groups", "/api/groups"),
    ("view", "/api/view"),
];
/// An aggregate session also serves the aggregate view.
const AGGREGATE_ENDPOINTS: &[(&str, &str)] = &[
    ("health", "/api/health"),
    ("groups", "/api/groups"),
    ("view", "/api/view"),
    ("aggregate-view", "/api/aggregate/view"),
];

fn app(state: Arc<AppState>) -> axum::Router {
    inspectah_web::router(state, "http://localhost:8642")
        .layer(axum::middleware::map_request(with_loopback_host))
}

/// A `oneshot` request carries no `Host`, which the router refuses; a
/// real client always sends one.
async fn with_loopback_host(mut req: Request<Body>) -> Request<Body> {
    req.headers_mut()
        .entry(axum::http::header::HOST)
        .or_insert(axum::http::HeaderValue::from_static("localhost:8642"));
    req
}

async fn get_json(app: &axum::Router, path: &str) -> serde_json::Value {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::OK,
        "{path}: {}",
        String::from_utf8_lossy(&body)
    );
    serde_json::from_slice(&body).unwrap_or_else(|e| panic!("{path} returns JSON: {e}"))
}

/// Compare (or, with [`UPDATE_VAR`] set, write) `body`, what `path`
/// returned, as the fixture `<file_name>`.
fn compare_or_write(file_name: &str, path: &str, body: &serde_json::Value) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_DIR);
    let actual = serde_json::to_string_pretty(body).expect("the body serializes") + "\n";
    let file = dir.join(file_name);
    if std::env::var_os(UPDATE_VAR).is_some() {
        std::fs::create_dir_all(&dir).expect("the fixture directory is created");
        std::fs::write(&file, &actual)
            .unwrap_or_else(|e| panic!("{} is written: {e}", file.display()));
        return;
    }
    let expected = std::fs::read_to_string(&file).unwrap_or_else(|e| {
        panic!(
            "fixture {} is missing ({e}); record it with {UPDATE_VAR}=1",
            file.display()
        )
    });
    assert!(
        expected == actual,
        "{} differs from what {path} returns; re-record with {UPDATE_VAR}=1 and review the diff\n\
         --- returned ---\n{actual}",
        file.display()
    );
}

/// Serve `session` and compare (or, with [`UPDATE_VAR`] set, write) the
/// body of each endpoint as `<name>.<endpoint>.json`.
async fn record(name: &str, session: RefineSession, endpoints: &[(&str, &str)]) {
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(session)),
    }));
    for (endpoint, path) in endpoints {
        let body = get_json(&app, path).await;
        compare_or_write(&format!("{name}.{endpoint}.json"), path, &body);
    }
}

/// The single-host endpoints, and the reference sections, which hold the
/// `/var` advisory rows and the reference rows' decisions.
const ROW_FAMILY_ENDPOINTS: &[(&str, &str)] = &[
    ("health", "/api/health"),
    ("groups", "/api/groups"),
    ("view", "/api/view"),
    ("sections", "/api/snapshot/sections"),
];

/// A single host's scan, served from the session its tarball opens.
async fn record_host(name: &str, host: SysctlHost) {
    let snap = reload(&scan(host));
    record(name, session(&snap), SINGLE_HOST_ENDPOINTS).await;
}

/// Case 15, host A: only a mask and the vendor file it masks.
#[tokio::test]
async fn mask_only_host() {
    record_host(
        "mask-only",
        SysctlHost::new()
            .file("/usr/lib/sysctl.d/50-x.conf", "vm.swappiness = 10\n")
            .link("/etc/sysctl.d/50-x.conf", "/dev/null")
            .sysctl_a("vm.swappiness = 60\n"),
    )
    .await;
}

/// Case 15, host B: only a glob line.
#[tokio::test]
async fn glob_only_host() {
    record_host(
        "glob-only",
        SysctlHost::new().file(
            "/etc/sysctl.d/50-rp.conf",
            "net.ipv4.conf.*.rp_filter = 2\n",
        ),
    )
    .await;
}

/// Case 16: `sysctl -a` exits non-zero, so the explanation is unavailable
/// while the `/etc` file is still carried.
#[tokio::test]
async fn sysctl_a_fails_host() {
    record_host(
        "sysctl-a-fails",
        SysctlHost::new()
            .file("/etc/sysctl.d/10-keep.conf", "vm.swappiness = 10\n")
            .sysctl_a_fails(1),
    )
    .await;
}

/// Case 17, overlapping assignment: an `/etc` link out of the sysctl
/// directories makes the explanation unknown.
#[tokio::test]
async fn outside_link_overlap_host() {
    record_host(
        "outside-link-overlap",
        SysctlHost::new()
            .file("/usr/lib/sysctl.d/50-default.conf", "vm.swappiness = 10\n")
            .link("/etc/sysctl.d/90-site.conf", "/usr/share/site/tuning.conf")
            .file("/usr/share/site/tuning.conf", "vm.swappiness = 60\n")
            .sysctl_a("vm.swappiness = 60\n"),
    )
    .await;
}

/// A host with sysctl files, one key drifted, and no tuned selection.
#[tokio::test]
async fn files_without_tuned_host() {
    record_host(
        "files-no-tuned",
        SysctlHost::new()
            .file(
                "/etc/sysctl.d/90-tuning.conf",
                "vm.swappiness = 10\nnet.ipv4.ip_forward = 1\n",
            )
            .sysctl_a("vm.swappiness = 60\nnet.ipv4.ip_forward = 1\n"),
    )
    .await;
}

/// A fleet host named `hostname` whose one `/etc/sysctl.d` file holds
/// `content`.
fn fleet_host(hostname: &str, content: &str) -> InspectionSnapshot {
    reload(&scan(
        SysctlHost::new()
            .file("/etc/hostname", &format!("{hostname}\n"))
            .file("/etc/sysctl.d/90-x.conf", content)
            .sysctl_a("vm.swappiness = 10\n"),
    ))
}

/// Case 21: two hosts with different content at one path and no tuned
/// selection, merged.
#[tokio::test]
async fn aggregate_of_two_hosts() {
    let hosts = vec![
        fleet_host("host-a", "vm.swappiness = 10\n"),
        fleet_host("host-b", "vm.swappiness = 20\n"),
    ];
    let (merged, _warnings) = merge_snapshots(hosts, None, None).expect("the two hosts merge");
    let mut merged = inspectah_pipeline::defaults::decide_fleet(merged);
    merged
        .aggregate_meta
        .as_mut()
        .expect("a merge records aggregate meta")
        .merged_at = FIXED_MERGED_AT.into();
    let merged = reload(&merged);
    record("aggregate", session(&merged), AGGREGATE_ENDPOINTS).await;
}

/// The case-21 fleet with no selected version of its sysctl file: every
/// row at the path an alternative, excluded. A fleet item can hold no selected
/// variant (every copy unread, for one), and the aggregate view then
/// sends the path's row with an empty `variants.selected`.
#[tokio::test]
async fn aggregate_with_no_selected_variant() {
    let hosts = vec![
        fleet_host("host-a", "vm.swappiness = 10\n"),
        fleet_host("host-b", "vm.swappiness = 20\n"),
    ];
    let (merged, _warnings) = merge_snapshots(hosts, None, None).expect("the two hosts merge");
    let mut merged = inspectah_pipeline::defaults::decide_fleet(merged);
    merged
        .aggregate_meta
        .as_mut()
        .expect("a merge records aggregate meta")
        .merged_at = FIXED_MERGED_AT.into();
    for entry in merged
        .config
        .as_mut()
        .expect("a config section")
        .files
        .iter_mut()
        .filter(|e| e.path == "/etc/sysctl.d/90-x.conf")
    {
        entry.variant_selection = inspectah_core::types::aggregate::VariantSelection::Alternative;
        entry.disposition = inspectah_core::types::Disposition::excluded();
    }
    record(
        "no-selected-variant",
        RefineSession::new(reload(&merged)),
        &[("aggregate-view", "/api/aggregate/view")],
    )
    .await;
}

/// A host with one machine-state file per override level and per notice
/// kind, for the refine UI's machine-state block: the hostname (`plain`,
/// set at provisioning), the iSCSI IQN (`warn`, first boot), a keytab and
/// an SSH host key (`never`, one owed step and one first-boot), the
/// Insights machine-id (`never`, owed) and `00_tuned` (`plain`, no notice).
fn machine_state_snapshot() -> InspectionSnapshot {
    reload(&scan(
        SysctlHost::new()
            .file("/etc/hostname", "web-01.example.com\n")
            .file(
                "/etc/iscsi/initiatorname.iscsi",
                "InitiatorName=iqn.1994-05.com.redhat:web01\n",
            )
            .file_bytes("/etc/krb5.keytab", &[0x05, 0x02, 0, 0, 0, 0x40])
            .file("/etc/ssh/ssh_host_ed25519_key", "not a real key\n")
            .file("/etc/insights-client/machine-id", "0f3c\n")
            .file("/etc/grub.d/00_tuned", "#!/bin/sh\n")
            .file("/etc/sysctl.d/90-x.conf", "vm.swappiness = 10\n")
            .sysctl_a("vm.swappiness = 10\n"),
    ))
}

/// The machine-state host as scanned: every class row left out.
#[tokio::test]
async fn machine_state_host() {
    record(
        "machine-state",
        session(&machine_state_snapshot()),
        SINGLE_HOST_ENDPOINTS,
    )
    .await;
}

/// The machine-state host after the operator included the IQN (`warn`)
/// and the hostname (`plain`): the rows the UI shows as included by the
/// operator, and the `warn` notice the export adds.
#[tokio::test]
async fn machine_state_host_with_overrides() {
    use inspectah_refine::types::{ItemId, RefinementOp};
    let mut session = session(&machine_state_snapshot());
    // The IQN is at `warn`, so its include carries the acknowledgement.
    for (path, acknowledged) in [
        ("/etc/iscsi/initiatorname.iscsi", true),
        ("/etc/hostname", false),
    ] {
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config { path: path.into() },
                include: true,
                acknowledged,
            })
            .expect("a carriable machine-state row is included");
    }
    record("machine-state-included", session, &[("view", "/api/view")]).await;
}

/// The machine-state host after the operator excluded its one ordinary
/// config, the sysctl drop-in: Configuration's decision list is all
/// excluded while the machine-state block still has every row.
#[tokio::test]
async fn machine_state_host_with_configs_excluded() {
    use inspectah_refine::types::{ItemId, RefinementOp};
    let mut session = session(&machine_state_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: "/etc/sysctl.d/90-x.conf".into(),
            },
            include: false,
            acknowledged: false,
        })
        .expect("an ordinary config is excluded");
    record(
        "machine-state-configs-excluded",
        session,
        &[("view", "/api/view")],
    )
    .await;
}

/// A local template whose instance runs only when its private key is
/// there: `tls-proxy@web.service`, enabled by its link, names
/// `/etc/pki/tls/private/web.key` as its configuration, and that path is
/// a machine-state row (a host credential), not a config row. The units
/// section links the path to that row.
#[tokio::test]
async fn machine_state_unit_host() {
    use unit_hosts::UnitHost;
    const TEMPLATE: &str = "tls-proxy@.service";
    let host = UnitHost::new()
        .base_package("glibc")
        .unit(TEMPLATE, "indirect")
        .preset("disable *")
        .etc_unit(
            TEMPLATE,
            "[Unit]\nDescription=TLS proxy for %i\n\
             ConditionPathExists=/etc/pki/tls/private/%i.key\n\n\
             [Service]\nExecStart=/usr/local/bin/tls-proxy %i\n\n\
             [Install]\nWantedBy=multi-user.target\n",
        )
        .link(
            "/etc/systemd/system/multi-user.target.wants/tls-proxy@web.service",
            "/etc/systemd/system/tls-proxy@.service",
        )
        .file(
            "/etc/pki/tls/private/web.key",
            "-----BEGIN PRIVATE KEY-----\nnot a real key\n-----END PRIVATE KEY-----\n",
        );
    let snap = unit_hosts::scan(host);
    record(
        "machine-state-unit",
        unit_hosts::session(&snap),
        &[("view", "/api/view")],
    )
    .await;
}

/// A public key block, as the scan accepts it.
const REPO_PGP: &str =
    "-----BEGIN PGP PUBLIC KEY BLOCK-----\nmQENBFtest\n-----END PGP PUBLIC KEY BLOCK-----\n";

/// A host for the refine UI's Repositories section and repo-owned
/// Configuration rows, with one repo per control and one owned entry per
/// export state a single host can show:
///
/// - `custom`: a full switch with members `tool-a` and `tool-b`, its
///   unowned `custom.repo` and key;
/// - `epel`: a full switch over a modified `epel.repo` owned by
///   `epel-release`, with `[epel-debuginfo]` disabled beside it, and its
///   RPM-owned key;
/// - `baseos`: a carriage-only switch over an unowned `company.repo` that
///   mirrors it, serving `site-tool`;
/// - `a` and `b`: two zero-member repos naming one key, `b` with a `//`
///   in the reference, so the key's recorded paths hold two spellings;
/// - `rej`: a repo naming a key the scan refuses (not a PGP key);
/// - `vend`: a repo whose `gpgkey=` redaction rewrites, so its key has no
///   owner;
/// - `dis`: a repo file whose one section is disabled, with no package,
///   and its key: a carriage-only switch is the only control over them;
/// - an unowned `redhat.repo` with a distro section and no member: a
///   default repo file no switch decides.
fn repos_host() -> unit_hosts::UnitHost {
    let repo = |id: &str, key: &str| {
        format!(
            "[{id}]\nname={id}\nbaseurl=https://{id}.example/repo\nenabled=1\ngpgkey=file://{key}\n"
        )
    };
    unit_hosts::UnitHost::new()
        .base_package("bash")
        .file(
            "/etc/yum.repos.d/custom.repo",
            &repo("custom", "/etc/pki/rpm-gpg/RPM-GPG-KEY-custom"),
        )
        .file("/etc/pki/rpm-gpg/RPM-GPG-KEY-custom", REPO_PGP)
        .owned_file(
            "/etc/yum.repos.d/epel.repo",
            "[epel]\nname=EPEL\nmetalink=https://mirrors.example/epel\nenabled=1\n\
             gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9\n\n[epel-debuginfo]\n\
             name=EPEL debug\nmetalink=https://mirrors.example/epel-debug\nenabled=0\n\
             gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9\n",
            "epel-release",
        )
        .owned_file(
            "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9",
            REPO_PGP,
            "epel-release",
        )
        .rpm_va("S.5....T.  c /etc/yum.repos.d/epel.repo\n", 1)
        .file(
            "/etc/yum.repos.d/company.repo",
            "[baseos]\nname=BaseOS mirror\nbaseurl=https://mirror.corp.example/baseos/\n\
             enabled=1\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-company\n",
        )
        .file("/etc/pki/rpm-gpg/RPM-GPG-KEY-company", REPO_PGP)
        .file(
            "/etc/yum.repos.d/a.repo",
            &repo("a", "/etc/pki/rpm-gpg/RPM-GPG-KEY-shared"),
        )
        .file(
            "/etc/yum.repos.d/b.repo",
            &repo("b", "/etc/pki/rpm-gpg//RPM-GPG-KEY-shared"),
        )
        .file("/etc/pki/rpm-gpg/RPM-GPG-KEY-shared", REPO_PGP)
        .file(
            "/etc/yum.repos.d/reject.repo",
            &repo("rej", "/etc/pki/rpm-gpg/RPM-GPG-KEY-notpgp"),
        )
        .file(
            "/etc/pki/rpm-gpg/RPM-GPG-KEY-notpgp",
            "plain text, not a key\n",
        )
        .file(
            "/etc/yum.repos.d/vend.repo",
            &repo("vend", "/etc/pki/rpm-gpg/token=vendor"),
        )
        .file("/etc/pki/rpm-gpg/token=vendor", REPO_PGP)
        .file(
            "/etc/yum.repos.d/dis.repo",
            "[dis]\nname=dis\nbaseurl=https://dis.example/repo\nenabled=0\n\
             gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-dis\n",
        )
        .file("/etc/pki/rpm-gpg/RPM-GPG-KEY-dis", REPO_PGP)
        .file(
            "/etc/yum.repos.d/redhat.repo",
            "[rhel-9-for-x86_64-baseos-rpms]\nname=RHEL 9 BaseOS\n\
             baseurl=https://cdn.redhat.example/baseos\nenabled=1\n",
        )
        .enabled_repos(&["custom", "epel", "baseos", "a", "b", "rej", "vend"])
        .package("epel-release")
        .package_from("tool-a", "custom")
        .package_from("tool-b", "custom")
        .package_from("bat", "epel")
        .package_from("site-tool", "baseos")
}

/// The repo host as scanned: every repo kept, every carriable file and key
/// shipped.
#[tokio::test]
async fn repos_host_as_scanned() {
    let snap = unit_hosts::reload(&unit_hosts::scan(repos_host()));
    record("repos", unit_hosts::session(&snap), SINGLE_HOST_ENDPOINTS).await;
}

/// The repo host after the operator excluded `custom` (its members, file
/// and key leave), `a` (the shared key ships, kept by `b`) and `baseos`
/// (a carriage-only switch: `company.repo` and its key leave, and
/// `site-tool` stays included and loses its route).
#[tokio::test]
async fn repos_host_with_repos_excluded() {
    use inspectah_refine::types::{ItemId, RefinementOp};
    let snap = unit_hosts::reload(&unit_hosts::scan(repos_host()));
    let mut session = unit_hosts::session(&snap);
    for id in ["custom", "a", "baseos"] {
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Repo { path: id.into() },
                include: false,
                acknowledged: false,
            })
            .unwrap_or_else(|e| panic!("repo {id} is excluded: {e}"));
    }
    record("repos-excluded", session, &[("view", "/api/view")]).await;
}

/// Two fleet hosts, `custom.repo` and its key on one only, merged and
/// reloaded as `inspectah aggregate` writes them.
fn repos_aggregate_session() -> RefineSession {
    let repo = "[custom]\nname=custom\nbaseurl=https://custom.example/repo\nenabled=1\n\
                gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-custom\n";
    let host = |name: &str, with_custom: bool| {
        let mut h = unit_hosts::UnitHost::new()
            .base_package("bash")
            .file("/etc/hostname", &format!("{name}\n"))
            .enabled_repos(&["custom"]);
        if with_custom {
            h = h
                .file("/etc/yum.repos.d/custom.repo", repo)
                .file("/etc/pki/rpm-gpg/RPM-GPG-KEY-custom", REPO_PGP);
        }
        unit_hosts::reload(&unit_hosts::scan(h))
    };
    let hosts = vec![host("host-a", true), host("host-b", false)];
    let (merged, _warnings) = merge_snapshots(hosts, None, None).expect("the two hosts merge");
    let mut merged = inspectah_pipeline::defaults::decide_fleet(merged);
    merged
        .aggregate_meta
        .as_mut()
        .expect("a merge records aggregate meta")
        .merged_at = FIXED_MERGED_AT.into();
    unit_hosts::session(&unit_hosts::reload(&merged))
}

/// Two fleet hosts, `custom.repo` and its key on one only: the aggregate
/// narrows both out, so `custom`'s row is kept with nothing carried.
#[tokio::test]
async fn repos_aggregate_of_two_hosts() {
    record(
        "repos-aggregate",
        repos_aggregate_session(),
        &[("aggregate-view", "/api/aggregate/view")],
    )
    .await;
}

/// The fleet view's Configuration rows for the repo file and its key say
/// the repo toggle decides them, `shadowed_by: "repositories"`, as the
/// single-host view's rows do, so the client offers no control the
/// server refuses; no other row carries a shadow.
#[tokio::test]
async fn the_fleet_view_marks_repo_owned_configuration_rows() {
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(repos_aggregate_session())),
    }));
    let view = get_json(&app, "/api/aggregate/view").await;
    let mut shadows = std::collections::BTreeMap::new();
    for section in view["sections"].as_array().expect("sections") {
        for item in section["items"].as_array().into_iter().flatten() {
            let path = item["item_id"]["key"]["path"].as_str().unwrap_or_default();
            if let Some(shadow) = item.get("shadowed_by") {
                shadows.insert(path.to_owned(), shadow.clone());
            }
        }
    }
    let expected: std::collections::BTreeMap<String, serde_json::Value> = [
        "/etc/pki/rpm-gpg/RPM-GPG-KEY-custom",
        "/etc/yum.repos.d/custom.repo",
    ]
    .into_iter()
    .map(|p| (p.to_owned(), serde_json::json!("repositories")))
    .collect();
    assert_eq!(shadows, expected, "{view}");
}

/// One row of every single-host row family (convergence spec § 9.2), with
/// a locked unit, a full-shadow drop-in, a `warn` package, a generated
/// timer and an unbacked `/var` directory: the rows the frontend's
/// decision controls, unit search and context rows are tested on.
fn row_families_session() -> RefineSession {
    RefineSession::new(crate::row_families::row_families_snapshot())
}

#[tokio::test]
async fn row_families_host() {
    record("row-families", row_families_session(), ROW_FAMILY_ENDPOINTS).await;
}

/// The steps the crontab switch tests serve, from the `row-families`
/// recording: the carried personal crontab switched off, then that undone.
#[tokio::test]
async fn row_families_crontab_switch() {
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(row_families_session())),
    }));
    record_step(
        &app,
        "/api/op",
        serde_json::json!({"kind": "Op", "op": "SetInclude", "target": {
            "item_id": {"kind": "CronJob", "key": {"path": crate::row_families::CRONTAB_PATH}},
            "include": false}}),
        "row-families-crontab-excluded.op.json",
    )
    .await;
    record_step(
        &app,
        "/api/undo",
        serde_json::json!({}),
        "row-families-crontab-undone.view.json",
    )
    .await;
}

/// The RHEL 10 host's Scheduled Tasks, and the steps that change what its
/// rows say: `cronie` excluded, and local users created in the image, each
/// then undone.
#[tokio::test]
async fn scheduled_rhel10_host() {
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(
            crate::scheduled_hosts::rhel10(),
        ))),
    }));
    let scan = self::app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(
            crate::scheduled_hosts::rhel10_scan(),
        ))),
    }));
    for (endpoint, path) in ROW_FAMILY_ENDPOINTS {
        let body = get_json(&app, path).await;
        if *endpoint != "health" {
            assert_eq!(
                scheduled_rows(&body),
                scheduled_rows(&get_json(&scan, path).await),
                "{path}: leaving sections out changed the Scheduled Tasks rows"
            );
        }
        compare_or_write(&format!("scheduled-rhel10.{endpoint}.json"), path, &body);
    }
    let steps = [
        (
            serde_json::json!({"kind": "Op", "op": "SetInclude", "target": {
                "item_id": {"kind": "Package", "key": {"name": "cronie", "arch": "aarch64"}},
                "include": false}}),
            "cronie",
        ),
        (
            serde_json::json!({"kind": "Op", "op": "SetLocalUserDelivery",
                "target": {"delivery": "image"}}),
            "users-in-image",
        ),
    ];
    for (op, name) in steps {
        let done = format!("scheduled-rhel10-{name}.op.json");
        record_step(&app, "/api/op", op, &done).await;
        let undone = format!("scheduled-rhel10-{name}-undone.view.json");
        record_step(&app, "/api/undo", serde_json::json!({}), &undone).await;
    }
}

/// The parts of a view or a sections body the Scheduled Tasks page reads.
fn scheduled_rows(body: &serde_json::Value) -> Vec<&serde_json::Value> {
    let sections = body.as_array().into_iter().flatten();
    ["cron_files", "local_timers"]
        .iter()
        .filter_map(|field| body.get(field))
        .chain(sections.filter(|section| section["id"] == "scheduled_tasks"))
        .collect()
}

/// Every kind of row the Scheduled Tasks page shows on a single host, and
/// the same host once its export masks `crond.service`.
#[tokio::test]
async fn scheduled_kinds_host() {
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(
            crate::scheduled_hosts::every_kind(),
        ))),
    }));
    for (endpoint, path) in ROW_FAMILY_ENDPOINTS {
        let body = get_json(&app, path).await;
        compare_or_write(&format!("scheduled-kinds.{endpoint}.json"), path, &body);
    }
    record_step(
        &app,
        "/api/op",
        serde_json::json!({"kind": "Op", "op": "SetInclude", "target": {
            "item_id": {"kind": "Unit", "key": {"unit": "crond.service"}}, "include": true}}),
        "scheduled-kinds-crond-masked.op.json",
    )
    .await;
}

/// A host's mounts for the Mount points tests: fstab `/` and `/boot`, two
/// swap lines with mount point `none`, one byte-identical repeated line,
/// a `noauto` CIFS mount with `credentials=` and a long option string, and
/// a device given by a long `/dev/disk/by-id/` path; `/` and `/boot`
/// mounted at scan time; no LVM volumes, so the LVM group is sent empty.
fn mounts_session() -> RefineSession {
    use inspectah_core::types::storage::{CredentialRef, FstabEntry, MountPoint, StorageSection};

    const CIFS_OPTIONS: &str = "noauto,x-systemd.automount,x-systemd.idle-timeout=600,\
        credentials=/etc/myapp/cifs.creds,uid=appone,gid=appone,file_mode=0640,dir_mode=0750,\
        vers=3.1.1,sec=ntlmssp,cache=strict,actimeo=30,_netdev";
    const BY_ID_DEVICE: &str = "/dev/disk/by-id/\
        dm-uuid-LVM-Yc3kX9pQ2vT7mN4bR8sL1wE6hJ0aZ5dF2gK9uV3xC7qB1nM8tP4yW6rS0eH5jLd";
    let fstab = |device: &str, mount_point: &str, fstype: &str, options: &str| FstabEntry {
        device: device.into(),
        mount_point: mount_point.into(),
        fstype: fstype.into(),
        options: options.into(),
        ..Default::default()
    };
    let mounted = |target: &str, source: &str| MountPoint {
        target: target.into(),
        source: source.into(),
        fstype: "xfs".into(),
        options: "rw,relatime,seclabel,attr2,inode64,logbufs=8,logbsize=32k,noquota".into(),
    };
    let mut snap = InspectionSnapshot::new();
    snap.storage = Some(StorageSection {
        fstab_entries: vec![
            fstab("/dev/mapper/rhel-root", "/", "xfs", "defaults"),
            fstab(
                "UUID=4f2a6c1e-8d3b-4e7a-9c5f-0b1d2e3f4a5b",
                "/boot",
                "xfs",
                "defaults",
            ),
            fstab("/dev/mapper/rhel-swap", "none", "swap", "defaults"),
            fstab("/dev/vdb1", "none", "swap", "defaults"),
            fstab(BY_ID_DEVICE, "/srv/data", "xfs", "defaults,nofail"),
            fstab(BY_ID_DEVICE, "/srv/data", "xfs", "defaults,nofail"),
            fstab(
                "//nas.example.com/share",
                "/mnt/share",
                "cifs",
                CIFS_OPTIONS,
            ),
        ],
        mount_points: vec![
            mounted("/", "/dev/mapper/rhel-root"),
            mounted("/boot", "/dev/vda1"),
        ],
        credential_refs: vec![CredentialRef {
            mount_point: "/mnt/share".into(),
            credential_path: "/etc/myapp/cifs.creds".into(),
            source: "fstab".into(),
        }],
        ..Default::default()
    });
    RefineSession::new(snap)
}

#[tokio::test]
async fn mounts_host() {
    record("mounts", mounts_session(), ROW_FAMILY_ENDPOINTS).await;
}

/// `POST` `body` to `path` and return the JSON answer, which must be 200.
async fn post_json(app: &axum::Router, path: &str, body: serde_json::Value) -> serde_json::Value {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&body).expect("the body serializes"),
                ))
                .expect("a request"),
        )
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::OK,
        "{path} {body}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{path} returns JSON: {e}"))
}

/// The kernel command line of the argument-rows host: the bootloader's
/// names, which have no row, the interleaved huge-page line, a bare flag
/// and an argument whose value no spelling can write.
const KERNEL_ARGUMENTS_CMDLINE: &str = "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro quiet \
     hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt opt=a\"b\n";

/// The argument-rows host, scanned and opened as `inspectah refine` opens
/// it.
fn kernel_arguments_session() -> RefineSession {
    let snap = reload(&scan(
        SysctlHost::new().file("/proc/cmdline", KERNEL_ARGUMENTS_CMDLINE),
    ));
    session(&snap)
}

fn kernel_argument_item(name: &str) -> serde_json::Value {
    serde_json::json!({"kind": "KernelArgument", "key": {"name": name}})
}

/// The `EditVariant` that types `content` on the row `name`.
fn kernel_argument_edit(name: &str, content: &str) -> serde_json::Value {
    serde_json::json!({"kind": "Op", "op": "EditVariant", "target": {
        "item_id": kernel_argument_item(name), "content": content, "based_on": null}})
}

/// `{"hash", "text"}` of `parts`, as the row DTO sends a value.
fn argument_value(name: &str, parts: &[&str]) -> serde_json::Value {
    let value: Vec<Option<String>> = parts.iter().map(|p| Some((*p).to_owned())).collect();
    let text = parts
        .iter()
        .map(|p| format!("{name}={p}"))
        .collect::<Vec<_>>()
        .join(" ");
    serde_json::json!({
        "hash": inspectah_refine::aggregate::variant_ops::value_option_hash(&value).as_str(),
        "text": text,
    })
}

/// The `hugepages` row of a view body.
fn hugepages_row(view: &serde_json::Value) -> serde_json::Value {
    view["kernel_arguments"]
        .as_array()
        .expect("kernel_arguments is a list")
        .iter()
        .find(|row| row["name"] == "hugepages")
        .unwrap_or_else(|| panic!("no hugepages row in {}", view["kernel_arguments"]))
        .clone()
}

/// The argument-rows host with `hugepages` typed as
/// `hugepages=8 hugepages=1500`, the `kernel-arguments` recording.
fn kernel_arguments_typed_session() -> RefineSession {
    use inspectah_refine::types::{ItemId, RefinementOp};
    let mut session = kernel_arguments_session();
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::KernelArgument {
                name: "hugepages".into(),
            },
            content: "hugepages=8 hugepages=1500".into(),
            based_on: None,
            acknowledged: false,
        })
        .expect("a writable value is typed");
    session
}

/// The argument-rows host after `hugepages` is typed as
/// `hugepages=8 hugepages=1500`: one row with a typed value beside the
/// host's, an unwritable row, and the interleaved pair.
#[tokio::test]
async fn kernel_arguments_host() {
    record(
        "kernel-arguments",
        kernel_arguments_typed_session(),
        SINGLE_HOST_ENDPOINTS,
    )
    .await;
}

/// `POST` `body` to `path`, record the answer as `file_name`, and check
/// that the view the session then serves is that answer, so a test may
/// serve it as `/api/view` too.
async fn record_step(app: &axum::Router, path: &str, body: serde_json::Value, file_name: &str) {
    let answer = post_json(app, path, body).await;
    compare_or_write(file_name, path, &answer);
    let mut as_view = answer;
    if let Some(object) = as_view.as_object_mut() {
        object.remove("left_unchanged");
    }
    assert_eq!(
        get_json(app, "/api/view").await,
        as_view,
        "the view after {path} is its answer"
    );
}

/// The steps the kernel argument op and history tests serve, from the
/// `kernel-arguments` recording: `nosmt` excluded; `hugepages`'s typed
/// value discarded; and, on a third session, `hugepages` typed again as
/// `hugepages=16 hugepages=1500`, that edit undone and redone, then a
/// reset.
#[tokio::test]
async fn kernel_arguments_ops_and_history() {
    let excluded = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(kernel_arguments_typed_session())),
    }));
    record_step(
        &excluded,
        "/api/op",
        serde_json::json!({"kind": "Op", "op": "SetInclude", "target": {
            "item_id": kernel_argument_item("nosmt"), "include": false}}),
        "kernel-arguments-nosmt-excluded.op.json",
    )
    .await;

    let discarded = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(kernel_arguments_typed_session())),
    }));
    let typed = hugepages_row(&get_json(&discarded, "/api/view").await)["selected"]["hash"].clone();
    record_step(
        &discarded,
        "/api/op",
        serde_json::json!({"kind": "Op", "op": "DiscardVariant", "target": {
            "item_id": kernel_argument_item("hugepages"), "variant": typed}}),
        "kernel-arguments-discarded.op.json",
    )
    .await;

    let history = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(kernel_arguments_typed_session())),
    }));
    let api = &history;
    record_step(
        api,
        "/api/op",
        kernel_argument_edit("hugepages", "hugepages=16 hugepages=1500"),
        "kernel-arguments-edited.op.json",
    )
    .await;
    let empty = serde_json::json!({});
    record_step(
        api,
        "/api/undo",
        empty.clone(),
        "kernel-arguments-undone.view.json",
    )
    .await;
    record_step(
        api,
        "/api/redo",
        empty.clone(),
        "kernel-arguments-redone.view.json",
    )
    .await;
    record_step(api, "/api/reset", empty, "kernel-arguments-reset.view.json").await;
}

/// The single host's argument rows (kernel argument rows spec § 6.3):
/// one per operator argument in tally order, each value with the hash
/// `DiscardVariant` names, the unwritable row's values marked
/// `unavailable`, and the rows following every op, undo, redo and reset.
#[tokio::test]
async fn kernel_arguments_view() {
    let router = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(kernel_arguments_session())),
    }));
    let api = &router;
    let scanned = get_json(api, "/api/view").await;
    let names: Vec<&str> = scanned["kernel_arguments"]
        .as_array()
        .expect("kernel_arguments is a list")
        .iter()
        .map(|row| row["name"].as_str().expect("a name"))
        .collect();
    assert_eq!(names, ["hugepagesz", "hugepages", "nosmt", "opt"]);

    let observed = argument_value("hugepages", &["4", "1500"]);
    let untouched = serde_json::json!({
        "name": "hugepages",
        "disposition": {"kind": "decided", "include": true, "edited": false},
        "level": "plain",
        "observed": observed,
        "selected": observed,
    });
    assert_eq!(hugepages_row(&scanned), untouched);

    let opt = scanned["kernel_arguments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "opt")
        .expect("an opt row")
        .clone();
    let unavailable = serde_json::json!({"kind": "unwritable_kernel_argument"});
    assert_eq!(opt["observed"]["unavailable"], unavailable, "{opt}");
    assert_eq!(opt["selected"]["unavailable"], unavailable, "{opt}");
    assert_eq!(opt["observed"]["text"], "opt=a\"b", "{opt}");
    assert_eq!(
        opt["disposition"],
        serde_json::json!({"kind": "decided", "include": false, "edited": false,
                           "reason": {"kind": "unwritable_kernel_argument"}}),
        "{opt}"
    );

    let mut typed = argument_value("hugepages", &["8", "1500"]);
    typed["typed"] = serde_json::json!({"kind": "typed_value"});
    let edited = serde_json::json!({
        "name": "hugepages",
        "disposition": {"kind": "decided", "include": true, "edited": true},
        "level": "plain",
        "observed": observed,
        "selected": typed,
    });
    let edit = kernel_argument_edit("hugepages", "hugepages=8 hugepages=1500");
    let after_edit = post_json(api, "/api/op", edit.clone()).await;
    assert_eq!(hugepages_row(&after_edit), edited);
    assert_eq!(hugepages_row(&get_json(api, "/api/view").await), edited);

    let after_undo = post_json(api, "/api/undo", serde_json::json!({})).await;
    assert_eq!(hugepages_row(&after_undo), untouched);
    let after_redo = post_json(api, "/api/redo", serde_json::json!({})).await;
    assert_eq!(hugepages_row(&after_redo), edited);

    // The typed value's hash is what `DiscardVariant` accepts.
    let discard = serde_json::json!({"kind": "Op", "op": "DiscardVariant", "target": {
        "item_id": kernel_argument_item("hugepages"),
        "variant": typed["hash"]}});
    let after_discard = post_json(api, "/api/op", discard).await;
    assert_eq!(hugepages_row(&after_discard)["selected"], observed);

    post_json(api, "/api/op", edit).await;
    let after_reset = post_json(api, "/api/reset", serde_json::json!({})).await;
    assert_eq!(hugepages_row(&after_reset), untouched);

    // A host whose line holds only the bootloader's names has no row.
    let plain = Arc::new(AppState {
        session: Arc::new(Mutex::new(session(&reload(&scan(SysctlHost::new()))))),
    });
    let view = get_json(&app(plain), "/api/view").await;
    assert_eq!(view["kernel_arguments"], serde_json::json!([]));
}

/// A fleet host named `hostname` whose kernel command line is `cmdline`.
fn kernel_fleet_host(hostname: &str, cmdline: &str) -> InspectionSnapshot {
    reload(&scan(
        SysctlHost::new()
            .file("/etc/hostname", &format!("{hostname}\n"))
            .file("/proc/cmdline", cmdline),
    ))
}

/// Two fleet hosts holding operator kernel arguments, merged and
/// decided as `inspectah aggregate` writes them: the interleaved huge-page
/// line with a different repeated `hugepages` value on each host, a bare
/// flag both hold, a bare flag on one and an empty assignment on the
/// other, and an argument one host holds in a value no spelling can write.
fn kernel_arguments_aggregate_session() -> RefineSession {
    let hosts = vec![
        kernel_fleet_host(
            "host-a",
            "ro quiet hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt \
             printk.time opt=a\"b\n",
        ),
        kernel_fleet_host(
            "host-b",
            "ro quiet hugepagesz=1G hugepages=8 hugepagesz=2M hugepages=1500 nosmt \
             printk.time= opt=good\n",
        ),
    ];
    let (merged, _warnings) = merge_snapshots(hosts, None, None).expect("the two hosts merge");
    let mut merged = inspectah_pipeline::defaults::decide_fleet(merged);
    merged
        .aggregate_meta
        .as_mut()
        .expect("a merge records aggregate meta")
        .merged_at = FIXED_MERGED_AT.into();
    session(&reload(&merged))
}

/// The two-host fleet with `hugepages` typed as
/// `hugepages=16 hugepages=1500`, a value neither host holds.
#[tokio::test]
async fn kernel_arguments_aggregate_of_two_hosts() {
    use inspectah_refine::types::{ItemId, RefinementOp};
    let mut session = kernel_arguments_aggregate_session();
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::KernelArgument {
                name: "hugepages".into(),
            },
            content: "hugepages=16 hugepages=1500".into(),
            based_on: None,
            acknowledged: false,
        })
        .expect("a writable value is typed");
    record("kernel-arguments-aggregate", session, AGGREGATE_ENDPOINTS).await;
}

/// `POST` `body` to `/api/op`, which must refuse it with 422, and record
/// the refusal body as `file_name` with its status under `_status`. A
/// refusal is named `<session>.refusal.json`, not `.op.json`, which the
/// round-trip gate reads as an `OpResponse`.
async fn record_refusal(app: &axum::Router, body: serde_json::Value, file_name: &str) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/op")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&body).expect("the body serializes"),
                ))
                .expect("a request"),
        )
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{body}: {}",
        String::from_utf8_lossy(&bytes)
    );
    let mut answer: serde_json::Value = serde_json::from_slice(&bytes).expect("a JSON refusal");
    answer["_status"] = serde_json::json!(status.as_u16());
    compare_or_write(file_name, "/api/op", &answer);
}

/// The fleet editor's flows on the two-host fleet, each answer recorded
/// through the router: on the typed fleet, an edit naming another
/// argument refused, then `hugepages` typed again and the view after it;
/// on a fleet where `opt` holds the typed `opt=fine`, its view while the
/// row is still excluded and once it is included, and the discard
/// refused, since the winner `opt=a"b` cannot be written while included;
/// and on the untouched fleet, including `opt` refused.
#[tokio::test]
async fn kernel_arguments_aggregate_ops() {
    use inspectah_refine::types::{ItemId, RefinementOp};
    let typed = {
        let mut session = kernel_arguments_aggregate_session();
        session
            .apply(RefinementOp::EditVariant {
                item_id: ItemId::KernelArgument {
                    name: "hugepages".into(),
                },
                content: "hugepages=16 hugepages=1500".into(),
                based_on: None,
                acknowledged: false,
            })
            .expect("a writable value is typed");
        app(Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        }))
    };
    record_refusal(
        &typed,
        kernel_argument_edit("hugepages", "nosmt"),
        "kernel-arguments-aggregate-names-differ.refusal.json",
    )
    .await;
    let answer = post_json(
        &typed,
        "/api/op",
        kernel_argument_edit("hugepages", "hugepages=32 hugepages=1500"),
    )
    .await;
    compare_or_write(
        "kernel-arguments-aggregate-edited.op.json",
        "/api/op",
        &answer,
    );
    compare_or_write(
        "kernel-arguments-aggregate-edited.aggregate-view.json",
        "/api/aggregate/view",
        &get_json(&typed, "/api/aggregate/view").await,
    );

    let opt_typed = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(kernel_arguments_aggregate_session())),
    }));
    post_json(
        &opt_typed,
        "/api/op",
        kernel_argument_edit("opt", "opt=fine"),
    )
    .await;
    compare_or_write(
        "kernel-arguments-aggregate-opt-typed-excluded.aggregate-view.json",
        "/api/aggregate/view",
        &get_json(&opt_typed, "/api/aggregate/view").await,
    );
    post_json(
        &opt_typed,
        "/api/op",
        serde_json::json!({"kind": "Op", "op": "SetInclude", "target": {
            "item_id": kernel_argument_item("opt"), "include": true}}),
    )
    .await;
    let view = get_json(&opt_typed, "/api/aggregate/view").await;
    compare_or_write(
        "kernel-arguments-aggregate-opt-typed.aggregate-view.json",
        "/api/aggregate/view",
        &view,
    );
    let fine = view["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .find(|s| s["id"] == "system_tuning")
        .and_then(|s| s["items"].as_array())
        .expect("the flat System Tuning rows")
        .iter()
        .find(|row| row["item_id"]["key"]["name"] == "opt")
        .expect("an opt row")["variants"]["selected"]
        .clone();
    record_refusal(
        &opt_typed,
        serde_json::json!({"kind": "Op", "op": "DiscardVariant", "target": {
            "item_id": kernel_argument_item("opt"), "variant": fine}}),
        "kernel-arguments-aggregate-discard.refusal.json",
    )
    .await;

    let untouched = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(kernel_arguments_aggregate_session())),
    }));
    record_refusal(
        &untouched,
        serde_json::json!({"kind": "Op", "op": "SetInclude", "target": {
            "item_id": kernel_argument_item("opt"), "include": true}}),
        "kernel-arguments-aggregate-include.refusal.json",
    )
    .await;
}

/// An aggregate session sends no single-host argument rows on `/api/view`
/// or an `/api/op` answer (plan, implementation choice 4); the fleet's
/// arguments are the System Tuning rows of `/api/aggregate/view`.
#[tokio::test]
async fn aggregate_view_has_no_single_host_kernel_arguments() {
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(kernel_arguments_aggregate_session())),
    }));
    let view = get_json(&app, "/api/view").await;
    assert_eq!(view["kernel_arguments"], serde_json::json!([]), "{view}");
    let op = serde_json::json!({"kind": "Op", "op": "SetInclude", "target": {
        "item_id": kernel_argument_item("nosmt"), "include": false}});
    let answer = post_json(&app, "/api/op", op).await;
    assert_eq!(
        answer["kernel_arguments"],
        serde_json::json!([]),
        "{answer}"
    );
    let aggregate = get_json(&app, "/api/aggregate/view").await;
    let names: Vec<&str> = aggregate["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .find(|s| s["id"] == "system_tuning")
        .and_then(|s| s["items"].as_array())
        .expect("the System Tuning rows")
        .iter()
        .filter(|row| row["item_id"]["kind"] == "KernelArgument")
        .map(|row| row["item_id"]["key"]["name"].as_str().expect("a name"))
        .collect();
    assert_eq!(
        names,
        ["hugepagesz", "hugepages", "nosmt", "printk.time", "opt"],
        "{aggregate}"
    );
}
