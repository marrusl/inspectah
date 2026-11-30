//! Every single-host fixture the frontend reads is a body the server's
//! own types can produce (convergence spec § 9.4).
//!
//! Each fixture is deserialized into its response type, serialized
//! again, and compared with the file. A fixture that lacks a field the
//! server always sends fails to deserialize; one that carries a field
//! the server never sends, or spells a value another way, comes back
//! different. The comparison is on parsed JSON, so key order and
//! whitespace do not count.
//!
//! The fixtures are the ones whose response type is a single-host one:
//! the recorded `/api/view` bodies under
//! `ui/src/__tests__/fixtures/system-tuning/`, and every e2e fixture
//! `ui/e2e/fixtures/manifest.json` lists as a `ViewResponse` or
//! `ContextSections` body or wrapper. After a deliberate DTO change, a
//! hand-maintained fixture can be rewritten as the type serializes it:
//!
//! ```text
//! UPDATE_ROUND_TRIP_FIXTURES=1 cargo test -p inspectah-web --test integration fixture_round_trip_test::
//! ```
//!
//! and the diff read before it is committed.

use std::path::{Path, PathBuf};

use inspectah_web::web_types::{ReferenceSection, ViewResponse};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Set to rewrite each fixture as its type serializes it.
const UPDATE_VAR: &str = "UPDATE_ROUND_TRIP_FIXTURES";
/// The recorded single-host and fleet `/api/view` bodies.
const RECORDED_DIR: &str = "ui/src/__tests__/fixtures/system-tuning";
/// The e2e fixtures and the manifest that names each one's type.
const E2E_DIR: &str = "ui/e2e/fixtures";
/// A wrapper fixture's HTTP status, which the mock serves and the body
/// does not carry.
const STATUS_KEY: &str = "_status";

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// A conversion from a fixture's body to what its type serializes.
type Convert = fn(Value) -> Result<Value, String>;

/// Deserialize `body` as `T` and serialize it again.
fn round_trip<T: DeserializeOwned + Serialize>(body: Value) -> Result<Value, String> {
    let typed: T =
        serde_json::from_value(body).map_err(|e| format!("does not deserialize: {e}"))?;
    Ok(serde_json::to_value(&typed).expect("a response type serializes"))
}

/// Compare `file` with what its type makes of it, or rewrite it.
fn check(file: &Path, convert: Convert) -> Result<(), String> {
    let text =
        std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{} is read: {e}", file.display()));
    let mut body: Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} is JSON: {e}", file.display()));
    let status = body
        .as_object_mut()
        .and_then(|object| object.remove(STATUS_KEY));
    let mut again = convert(body.clone()).map_err(|e| format!("{}: {e}", file.display()))?;
    if std::env::var_os(UPDATE_VAR).is_some() {
        if let (Some(status), Some(object)) = (status, again.as_object_mut()) {
            object.insert(STATUS_KEY.to_string(), status);
        }
        let written = serde_json::to_string_pretty(&again).expect("JSON serializes") + "\n";
        std::fs::write(file, written)
            .unwrap_or_else(|e| panic!("{} is written: {e}", file.display()));
        return Ok(());
    }
    match first_difference(&again, &body, String::new()) {
        None => Ok(()),
        Some(at) => Err(format!(
            "{}: does not round-trip through its type: first difference at {at}",
            file.display()
        )),
    }
}

/// The JSON pointer of the first place `sent` (what the type serializes)
/// and `fixture` differ, with both values there, so a failure in a large
/// body names the field.
fn first_difference(sent: &Value, fixture: &Value, at: String) -> Option<String> {
    match (sent, fixture) {
        (Value::Object(a), Value::Object(b)) => {
            a.keys()
                .chain(b.keys())
                .find_map(|key| match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => first_difference(x, y, format!("{at}/{key}")),
                    (x, y) => Some(format!("{at}/{key}: sent {x:?}, fixture {y:?}")),
                })
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a
            .iter()
            .zip(b)
            .enumerate()
            .find_map(|(i, (x, y))| first_difference(x, y, format!("{at}/{i}"))),
        _ if sent == fixture => None,
        _ => Some(format!("{at}: sent {sent}, fixture {fixture}")),
    }
}

fn view(body: Value) -> Result<Value, String> {
    round_trip::<ViewResponse>(body)
}

fn sections(body: Value) -> Result<Value, String> {
    round_trip::<Vec<ReferenceSection>>(body)
}

/// The e2e fixtures the manifest types as a single-host body, with the
/// conversion for each.
fn e2e_fixtures() -> Vec<(PathBuf, Convert)> {
    let dir = crate_dir().join(E2E_DIR);
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("manifest.json")).expect("the manifest is read"),
    )
    .expect("the manifest is JSON");
    let entries = manifest["fixtures"]
        .as_object()
        .expect("the manifest lists fixtures");
    let mut found = Vec::new();
    for (name, entry) in entries {
        let convert: Convert = match entry["schema"].as_str() {
            Some("ViewResponse") => view,
            Some("ContextSections") => sections,
            _ => continue,
        };
        found.push((dir.join(name), convert));
    }
    found
}

/// The recorded `<session>.view.json` bodies.
fn recorded_views() -> Vec<PathBuf> {
    let dir = crate_dir().join(RECORDED_DIR);
    let mut found: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("the recorded fixtures are listed")
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".view.json"))
        })
        .collect();
    found.sort();
    found
}

#[test]
fn each_single_host_fixture_round_trips() {
    let recorded = recorded_views();
    let e2e = e2e_fixtures();
    // Both lists are read from disk; a path typo would make this vacuous.
    assert!(recorded.len() >= 10, "recorded views found: {recorded:?}");
    assert!(
        e2e.len() >= 10,
        "e2e single-host fixtures found: {}",
        e2e.len()
    );
    let failures: Vec<String> = recorded
        .iter()
        .map(|file| check(file, view))
        .chain(e2e.iter().map(|(file, convert)| check(file, *convert)))
        .filter_map(Result::err)
        .collect();
    assert!(
        failures.is_empty(),
        "{} fixtures do not round-trip; rewrite one with {UPDATE_VAR}=1 and review \
         the diff:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// A field the server never sends is refused, and so is a body that
/// lacks one the server always sends: the check is not vacuous.
#[test]
fn a_fixture_with_a_retired_or_missing_field_is_refused() {
    let file = crate_dir()
        .join(RECORDED_DIR)
        .join("files-no-tuned.view.json");
    let body: Value =
        serde_json::from_str(&std::fs::read_to_string(&file).expect("read")).expect("JSON");

    let mut retired = body.clone();
    retired["unit_states"] = serde_json::json!([]);
    retired["flatpaks"] = serde_json::json!([{
        "app_id": "org.example.App", "remote": "flathub", "branch": "stable",
        "triage": {"bucket": "site", "reason": "flatpak_app"},
        "include": true, "locked": false, "lifecycle": "first_boot"
    }]);
    let refused = serde_json::from_value::<ViewResponse>(retired.clone()).is_err()
        || serde_json::to_value(serde_json::from_value::<ViewResponse>(retired.clone()).unwrap())
            .unwrap()
            != retired;
    assert!(
        refused,
        "a flatpak row with `include` and `locked` is refused"
    );

    let mut missing = body;
    missing
        .as_object_mut()
        .expect("an object")
        .remove("machine_state");
    assert!(
        serde_json::from_value::<ViewResponse>(missing).is_err(),
        "a view without `machine_state` is refused"
    );
}
