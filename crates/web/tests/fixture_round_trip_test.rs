//! Every single-host and aggregate fixture the frontend reads is a body
//! the server's own types can produce (convergence spec § 9.4).
//!
//! Each fixture is deserialized into its response type, serialized
//! again, and compared with the file. A fixture that lacks a field the
//! server always sends fails to deserialize; one that carries a field
//! the server never sends, or spells a value another way, comes back
//! different. The comparison is on parsed JSON, so key order and
//! whitespace do not count.
//!
//! The fixtures are the ones whose response type is a single-host one:
//! the bodies recorded from the real router under
//! `ui/src/__tests__/fixtures/system-tuning/` (views, sections and `/api/op`
//! answers), and every e2e fixture `ui/e2e/fixtures/manifest.json` lists as
//! a `ViewResponse`, `OpResponse` or `ContextSections` body or wrapper. The
//! aggregate ones are the recorded `<session>.aggregate-view.json` bodies
//! and the e2e `AggregateViewResponse` and `AggregateDiffResponse` fixtures.
//! After a deliberate DTO change, a
//! hand-maintained fixture can be rewritten as the type serializes it:
//!
//! ```text
//! UPDATE_ROUND_TRIP_FIXTURES=1 cargo test -p inspectah-web --test integration fixture_round_trip_test::
//! ```
//!
//! and the diff read before it is committed.

use std::path::{Path, PathBuf};

use inspectah_web::aggregate_handlers::{AggregateDiffResponse, AggregateViewResponse};
use inspectah_web::web_types::{OpResponse, ReferenceSection, ViewResponse};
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
    round_trips(&again, &body).map_err(|e| format!("{}: {e}", file.display()))
}

/// The comparison every fixture is held to: what its type serialized,
/// `again`, against the fixture's own `body`.
fn round_trips(again: &Value, body: &Value) -> Result<(), String> {
    match first_difference(again, body, String::new()) {
        None => Ok(()),
        Some(at) => Err(format!(
            "does not round-trip through its type: first difference at {at}"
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

fn op(body: Value) -> Result<Value, String> {
    round_trip::<OpResponse>(body)
}

fn sections(body: Value) -> Result<Value, String> {
    round_trip::<Vec<ReferenceSection>>(body)
}

fn aggregate_view(body: Value) -> Result<Value, String> {
    round_trip::<AggregateViewResponse>(body)
}

fn aggregate_diff(body: Value) -> Result<Value, String> {
    round_trip::<AggregateDiffResponse>(body)
}

/// The e2e fixtures the manifest types as `schema`, each with `convert`.
fn e2e_fixtures_of(schemas: &[(&str, Convert)]) -> Vec<(PathBuf, Convert)> {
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
        if let Some((_, convert)) = schemas
            .iter()
            .find(|(schema, _)| entry["schema"].as_str() == Some(schema))
        {
            found.push((dir.join(name), *convert));
        }
    }
    found
}

/// The e2e fixtures the manifest types as a single-host body, with the
/// conversion for each.
fn e2e_fixtures() -> Vec<(PathBuf, Convert)> {
    e2e_fixtures_of(&[
        ("ViewResponse", view),
        ("OpResponse", op),
        ("ContextSections", sections),
    ])
}

/// The recorded single-host bodies with their conversion: every
/// `<session>.view.json`, `<session>.op.json` (an `/api/op` answer) and
/// `<session>.sections.json`.
fn recorded_bodies() -> Vec<(PathBuf, Convert)> {
    let dir = crate_dir().join(RECORDED_DIR);
    let mut found: Vec<(PathBuf, Convert)> = std::fs::read_dir(&dir)
        .expect("the recorded fixtures are listed")
        .map(|entry| entry.expect("a directory entry").path())
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?.to_owned();
            let convert: Convert = if name.ends_with(".view.json") {
                view
            } else if name.ends_with(".op.json") {
                op
            } else if name.ends_with(".sections.json") {
                sections
            } else {
                return None;
            };
            Some((path, convert))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

#[test]
fn each_single_host_fixture_round_trips() {
    let recorded = recorded_bodies();
    let e2e = e2e_fixtures();
    // Both lists are read from disk; a path typo would make this vacuous.
    assert!(
        recorded.len() >= 10,
        "recorded bodies found: {}",
        recorded.len()
    );
    assert!(
        e2e.len() >= 10,
        "e2e single-host fixtures found: {}",
        e2e.len()
    );
    let failures: Vec<String> = recorded
        .iter()
        .map(|(file, convert)| check(file, *convert))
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

/// The recorded aggregate views, every `<session>.aggregate-view.json`.
fn recorded_aggregate_views() -> Vec<(PathBuf, Convert)> {
    let dir = crate_dir().join(RECORDED_DIR);
    let mut found: Vec<(PathBuf, Convert)> = std::fs::read_dir(&dir)
        .expect("the recorded fixtures are listed")
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".aggregate-view.json"))
        })
        .map(|path| (path, aggregate_view as Convert))
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Every aggregate body the frontend reads round-trips through the
/// aggregate DTOs, which refuse unknown fields (spec § 9.4).
#[test]
fn each_aggregate_fixture_round_trips() {
    let recorded = recorded_aggregate_views();
    let e2e = e2e_fixtures_of(&[
        ("AggregateViewResponse", aggregate_view),
        ("AggregateDiffResponse", aggregate_diff),
    ]);
    // Both lists are read from disk; a path typo would make this vacuous.
    assert!(
        recorded.len() >= 2,
        "recorded aggregate views: {}",
        recorded.len()
    );
    assert!(e2e.len() >= 2, "e2e aggregate fixtures: {}", e2e.len());
    let failures: Vec<String> = recorded
        .iter()
        .chain(&e2e)
        .map(|(file, convert)| check(file, *convert))
        .filter_map(Result::err)
        .collect();
    assert!(
        failures.is_empty(),
        "{} aggregate fixtures do not round-trip; rewrite one with {UPDATE_VAR}=1 and \
         review the diff:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// An aggregate row that still carries a retired field is refused.
#[test]
fn an_aggregate_row_with_a_retired_field_is_refused() {
    let file = crate_dir()
        .join(RECORDED_DIR)
        .join("aggregate.aggregate-view.json");
    let body: Value =
        serde_json::from_str(&std::fs::read_to_string(&file).expect("the recording is read"))
            .expect("the recording is JSON");
    let row_path = |body: &Value| -> Option<String> {
        body["sections"]
            .as_array()?
            .iter()
            .enumerate()
            .find_map(|(i, s)| {
                s["items"]
                    .as_array()
                    .filter(|items| !items.is_empty())
                    .map(|_| format!("/sections/{i}/items/0"))
            })
    };
    let at = row_path(&body).expect("the recording has a flat row");
    for retired in ["include", "locked", "attention_reason"] {
        let mut fixture = body.clone();
        fixture
            .pointer_mut(&at)
            .and_then(Value::as_object_mut)
            .expect("a row")
            .insert(retired.to_string(), Value::Bool(false));
        assert!(
            aggregate_view(fixture).is_err(),
            "a row with `{retired}` is refused"
        );
    }
    let mut fixture = body;
    fixture
        .pointer_mut(&format!("{at}/triage"))
        .and_then(Value::as_object_mut)
        .expect("a triage")
        .insert("prevalence".into(), Value::from(1));
    assert!(
        aggregate_view(fixture).is_err(),
        "a triage with `prevalence` is refused"
    );
}

/// The recorded `row-families` view, which holds one row of every family.
fn row_families_view() -> Value {
    let file = crate_dir()
        .join(RECORDED_DIR)
        .join("row-families.view.json");
    serde_json::from_str(&std::fs::read_to_string(&file).expect("the recording is read"))
        .expect("the recording is JSON")
}

/// A valid recorded row with a retired field added beside its current
/// ones still deserializes, so only the comparison every fixture goes
/// through can refuse it, and it does, at that field.
#[test]
fn a_fixture_with_a_retired_field_is_refused() {
    let body = row_families_view();
    // Control: the recording as written round-trips.
    let again = view(body.clone()).expect("the recording deserializes");
    assert_eq!(round_trips(&again, &body), Ok(()));

    for (list, retired) in [
        ("flatpaks", "locked"),
        ("unit_states", "attention_reason"),
        ("unit_dropins", "shadow_rationale"),
        ("generated_timers", "include"),
    ] {
        let mut fixture = body.clone();
        let row = fixture[list][0]
            .as_object_mut()
            .unwrap_or_else(|| panic!("row-families has a {list} row"));
        assert!(row.contains_key("disposition"), "{list}: a current row");
        row.insert(retired.to_string(), Value::Bool(false));
        let again = view(fixture.clone())
            .unwrap_or_else(|e| panic!("{list} with `{retired}` still deserializes: {e}"));
        let refused = round_trips(&again, &fixture).expect_err("a retired field is refused");
        assert!(
            refused.contains(&format!("/{list}/0/{retired}")),
            "{list}: refused at the retired field: {refused}"
        );
    }
}

/// A body that lacks a field the server always sends does not deserialize.
#[test]
fn a_fixture_missing_an_always_sent_field_is_refused() {
    let body = row_families_view();
    let mut missing = body.clone();
    missing
        .as_object_mut()
        .expect("an object")
        .remove("machine_state");
    assert!(view(missing).is_err(), "a view without `machine_state`");

    let mut row_missing = body;
    row_missing["flatpaks"][0]
        .as_object_mut()
        .expect("a flatpak row")
        .remove("level");
    assert!(view(row_missing).is_err(), "a flatpak row without `level`");
}
