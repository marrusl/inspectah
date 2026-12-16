//! The kernel argument rows' ops through `/api/op` (kernel argument rows
//! spec § 6.1, § 6.4): each refusal's status and body as the client gets
//! them, on a single host and a fleet.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::os::OsRelease;
use inspectah_pipeline::defaults::{decide_fleet, decide_host};
use inspectah_refine::aggregate::variant_ops::value_option_hash;
use inspectah_refine::session::RefineSession;
use inspectah_web::handlers::AppState;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

fn written_and_read(snapshot: &InspectionSnapshot) -> InspectionSnapshot {
    let json = crate::own_base::with_own_base(snapshot.clone())
        .to_validated_json()
        .expect("the snapshot writes");
    InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("the snapshot reads back")
}

/// A host named `name` with `cmdline`, as the scan writes it.
fn host(name: &str, cmdline: &str) -> InspectionSnapshot {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.meta.insert("hostname".into(), json!(name));
    snapshot.os_release = Some(OsRelease {
        id: "rhel".into(),
        version_id: "9.4".into(),
        ..Default::default()
    });
    snapshot.kernel_boot = Some(KernelBootSection {
        cmdline: cmdline.into(),
        ..Default::default()
    });
    decide_host(&mut snapshot);
    written_and_read(&snapshot)
}

/// Which session a case runs on.
#[derive(Debug, Clone, Copy)]
enum Kind {
    /// One host: `nosmt hugepages=1024 opt=a"b`.
    Single,
    /// Two hosts holding `hugepages=1024` and `opt=good`, one
    /// `hugepages=2048` and `opt=a"b`.
    Fleet,
    /// Two hosts that both hold `opt=a"b`.
    UnwritableFleet,
    /// One host whose line holds an argument named by a redaction
    /// placeholder: `nosmt REDACTED_GITHUBTOKEN_1`.
    RedactedName,
}

/// The argument name the redaction leaves in `Kind::RedactedName`.
const REDACTED_NAME: &str = "REDACTED_GITHUBTOKEN_1";

fn session(kind: Kind) -> RefineSession {
    let snapshot = match kind {
        Kind::Single => host("web01", "nosmt hugepages=1024 opt=a\"b"),
        Kind::Fleet => {
            let hosts = vec![
                host("a", "nosmt hugepages=1024 opt=good"),
                host("b", "nosmt hugepages=1024 opt=good"),
                host("c", "nosmt hugepages=2048 opt=a\"b"),
            ];
            let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
            written_and_read(&decide_fleet(facts))
        }
        Kind::UnwritableFleet => {
            let hosts = vec![host("a", "nosmt opt=a\"b"), host("b", "nosmt opt=a\"b")];
            let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
            written_and_read(&decide_fleet(facts))
        }
        Kind::RedactedName => host("web01", &format!("nosmt {REDACTED_NAME}")),
    };
    RefineSession::new(snapshot)
}

fn app(kind: Kind) -> axum::Router {
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(session(kind))),
    });
    inspectah_web::router(state, "http://localhost:8642")
        .layer(axum::middleware::map_request(with_loopback_host))
}

/// A `oneshot` request carries no `Host`, which the router refuses.
async fn with_loopback_host(mut req: Request<Body>) -> Request<Body> {
    req.headers_mut()
        .entry(axum::http::header::HOST)
        .or_insert(axum::http::HeaderValue::from_static("localhost:8642"));
    req
}

async fn post_op(app: &axum::Router, op: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/op")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&op).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn item_id(name: &str) -> Value {
    json!({"kind": "KernelArgument", "key": {"name": name}})
}

fn set_include(name: &str, include: bool) -> Value {
    json!({"kind": "Op", "op": "SetInclude",
           "target": {"item_id": item_id(name), "include": include}})
}

fn select(name: &str, parts: &[&str]) -> Value {
    let value: Vec<Option<String>> = parts.iter().map(|p| Some(p.to_string())).collect();
    json!({"kind": "Op", "op": "SelectVariant",
           "target": {"item_id": item_id(name), "target": value_option_hash(&value)}})
}

fn edit(name: &str, content: &str) -> Value {
    json!({"kind": "Op", "op": "EditVariant",
           "target": {"item_id": item_id(name), "content": content, "based_on": null}})
}

fn discard(name: &str, parts: &[&str]) -> Value {
    let value: Vec<Option<String>> = parts.iter().map(|p| Some(p.to_string())).collect();
    json!({"kind": "Op", "op": "DiscardVariant",
           "target": {"item_id": item_id(name), "variant": value_option_hash(&value)}})
}

/// What a case expects: a refusal body, an error message that starts
/// with a prefix, or an accepted op.
enum Want {
    Body(Value),
    Prefix(&'static str),
    Accepted,
}

/// An error body holding `message`.
fn message(message: &str) -> Want {
    Want::Body(json!({ "error": message }))
}

/// A refusal body: `key`, the row `name`, and `fields`.
fn refusal(key: &str, name: &str, fields: Value) -> Want {
    let mut body = json!({"error": key, "item_id": item_id(name)});
    for (field, value) in fields.as_object().expect("an object") {
        body[field] = value.clone();
    }
    Want::Body(body)
}

/// Each op, after its setup ops, answers with its status and body.
#[tokio::test]
async fn kernel_argument_op_responses() {
    use Kind::{Fleet, RedactedName, Single, UnwritableFleet};
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let none = || json!({});
    let mut cases: Vec<(Kind, Vec<Value>, Value, StatusCode, Want)> = vec![
        (
            Single,
            vec![],
            set_include("opt", true),
            unprocessable,
            refusal("kernel_argument_value_unwritable", "opt", none()),
        ),
        (
            UnwritableFleet,
            vec![],
            set_include("opt", true),
            unprocessable,
            refusal("kernel_argument_value_unwritable", "opt", none()),
        ),
        (
            Fleet,
            vec![],
            select("opt", &["a\"b"]),
            unprocessable,
            refusal("kernel_argument_value_unwritable", "opt", none()),
        ),
        (
            Single,
            vec![],
            set_include("nope", false),
            unprocessable,
            Want::Prefix("unknown target:"),
        ),
        (
            Fleet,
            vec![],
            set_include("nope", false),
            unprocessable,
            Want::Prefix("unknown target:"),
        ),
        (
            Fleet,
            vec![],
            select("hugepages", &["4096"]),
            unprocessable,
            Want::Prefix("unknown target:"),
        ),
        (
            Single,
            vec![],
            select("hugepages", &["1024"]),
            StatusCode::BAD_REQUEST,
            message(
                "SelectVariant on KernelArgument { name: \"hugepages\" } \
                 needs a fleet that lists its values",
            ),
        ),
        (
            Fleet,
            vec![],
            select("hugepages", &["2048"]),
            StatusCode::OK,
            Want::Accepted,
        ),
        (
            RedactedName,
            vec![],
            edit(REDACTED_NAME, &format!("{REDACTED_NAME}=replacement")),
            unprocessable,
            refusal(
                "kernel_argument_redaction_placeholder",
                REDACTED_NAME,
                none(),
            ),
        ),
    ];
    for kind in [Single, Fleet] {
        let edits: [(&str, Want); 5] = [
            (
                "hugepages=1\thugepages=2",
                refusal("kernel_argument_control_character", "hugepages", none()),
            ),
            (
                "hugepages=\"4096",
                refusal("kernel_argument_unclosed_quote", "hugepages", none()),
            ),
            (
                "nosmt",
                refusal(
                    "kernel_argument_names_differ",
                    "hugepages",
                    json!({"name": "hugepages"}),
                ),
            ),
            (
                "hugepages=REDACTED_PASSWORD_1",
                refusal("kernel_argument_redaction_placeholder", "hugepages", none()),
            ),
            (
                "hugepages=\"\"a",
                refusal("kernel_argument_not_written_as_typed", "hugepages", none()),
            ),
        ];
        for (content, want) in edits {
            cases.push((
                kind,
                vec![],
                edit("hugepages", content),
                unprocessable,
                want,
            ));
        }
        cases.push((
            kind,
            vec![],
            edit(
                "hugepages",
                "-----BEGIN PRIVATE KEY-----\nMIIB\n-----END PRIVATE KEY-----\n",
            ),
            unprocessable,
            Want::Prefix("not carried:"),
        ));
        cases.push((
            kind,
            vec![],
            discard("hugepages", &["1024"]),
            StatusCode::BAD_REQUEST,
            message("cannot discard a host's value of kernel argument hugepages"),
        ));
        cases.push((
            kind,
            vec![],
            discard("hugepages", &["9"]),
            unprocessable,
            Want::Prefix("unknown target:"),
        ));
    }
    for kind in [Single, UnwritableFleet] {
        cases.push((
            kind,
            vec![edit("opt", "opt=good"), set_include("opt", true)],
            discard("opt", &["good"]),
            unprocessable,
            refusal(
                "kernel_argument_discard_unwritable",
                "opt",
                json!({"name": "opt", "value": "opt=a\"b"}),
            ),
        ));
    }
    for (kind, setup, op, want_status, want) in cases {
        let app = app(kind);
        for step in setup {
            let (status, body) = post_op(&app, step.clone()).await;
            assert_eq!(status, StatusCode::OK, "{kind:?} setup {step}: {body}");
        }
        let (status, body) = post_op(&app, op.clone()).await;
        assert_eq!(status, want_status, "{kind:?} {op}: {body}");
        match want {
            Want::Body(want) => assert_eq!(body, want, "{kind:?} {op}"),
            Want::Prefix(prefix) => {
                let message = body["error"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{kind:?} {op}: no error in {body}"));
                assert!(message.starts_with(prefix), "{kind:?} {op}: {body}");
            }
            Want::Accepted => {}
        }
    }
}
