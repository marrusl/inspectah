// A test snapshot compared with a base of the host's own release, as every
// scan writes one: `InspectionSnapshot::load` refuses a snapshot with no
// host release, or a base of another major release. Included by path from
// each crate's test binaries.
//
// A test snapshot already has a base (`InspectionSnapshot`'s test-only
// `Default`, an empty base of `test_host_release`); these helpers move it
// onto the host's own release. The base is empty (no packages, accounts,
// paths or SELinux facts), so it adds nothing a test did not ask for. A
// test whose subject is the base builds its own.

pub use inspectah_core::test_support::{TEST_TARGET_IMAGE, empty_base, test_host_release};

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::os::OsRelease;

/// The release a test host runs: its own when it records one with a
/// `VERSION_ID`, else its base's, else [`test_host_release`].
fn host_release(host: Option<&OsRelease>, base: Option<&OsRelease>) -> OsRelease {
    [host, base]
        .into_iter()
        .flatten()
        .find(|r| !r.version_id.is_empty())
        .cloned()
        .unwrap_or_else(test_host_release)
}

/// Gives `snap` a host release when it records none with a `VERSION_ID`
/// ([`host_release`]), and moves a base the test left unset onto the
/// host's own release: the test default
/// ([`inspectah_core::test_support::test_base`]) or one built with no
/// `VERSION_ID`. What it already records is kept.
pub fn give_own_base(snap: &mut InspectionSnapshot) {
    let unset = snap.baseline.release.version_id.is_empty()
        || snap.baseline == inspectah_core::test_support::test_base();
    let release = host_release(
        snap.os_release.as_ref(),
        (!unset).then_some(&snap.baseline.release),
    );
    if snap
        .os_release
        .as_ref()
        .is_none_or(|r| r.version_id.is_empty())
    {
        snap.os_release = Some(release.clone());
    }
    if unset {
        snap.baseline.release = release;
    }
}

/// [`give_own_base`], by value.
pub fn with_own_base(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    give_own_base(&mut snap);
    snap
}

/// `json`, a snapshot, with what [`give_own_base`] gives and a target and
/// base where it has none, written into the JSON so fields the types would
/// not round-trip stay as written. A field written as `null` counts as
/// absent.
///
/// Text that is not a JSON object is returned as it is, so a test of a
/// payload that does not parse still sees its own error.
///
/// For hand-written input only. Bytes inspectah wrote (a validated
/// write, an export, a tarball member) load unchanged: give the fixture
/// its base before writing, so the test proves the written snapshot
/// loads on its own.
pub fn own_base_json(json: &str) -> String {
    use serde_json::Value;
    let Ok(mut value) = serde_json::from_str::<Value>(json) else {
        return json.to_string();
    };
    let Some(fields) = value.as_object_mut() else {
        return json.to_string();
    };
    let release_at = |v: Option<&Value>| {
        v.filter(|v| !v.is_null())
            .and_then(|v| serde_json::from_value::<OsRelease>(v.clone()).ok())
    };
    let host = release_at(fields.get("os_release"));
    let default_base =
        serde_json::to_value(inspectah_core::test_support::test_base()).expect("serializes");
    let base = release_at(
        fields
            .get("baseline")
            .filter(|b| **b != default_base)
            .and_then(|b| b.get("release")),
    );
    let release = host_release(host.as_ref(), base.as_ref());
    let release_value = serde_json::to_value(&release).expect("serializes");
    if host.is_none_or(|r| r.version_id.is_empty()) {
        fields.insert("os_release".into(), release_value.clone());
    }
    if fields.get("target_image").is_none_or(Value::is_null) {
        fields.insert(
            "target_image".into(),
            serde_json::json!({"image_ref": TEST_TARGET_IMAGE, "strategy": "os-release"}),
        );
    }
    match fields.get_mut("baseline").filter(|b| !b.is_null()) {
        Some(baseline) => {
            if *baseline == default_base || base.is_some_and(|r| r.version_id.is_empty()) {
                baseline["release"] = release_value;
            }
        }
        None => {
            fields.insert(
                "baseline".into(),
                serde_json::to_value(empty_base(release)).expect("serializes"),
            );
        }
    }
    value.to_string()
}

/// [`inspectah_core::aggregate::merge_snapshots`] of `snapshots`, each
/// given what [`give_own_base`] gives, as aggregation refuses inputs of
/// more than one major release.
pub fn merge_snapshots(
    snapshots: Vec<InspectionSnapshot>,
    label: Option<&str>,
    target_image_override: Option<&str>,
) -> Result<
    (
        inspectah_core::aggregate::MergedFacts,
        Vec<inspectah_core::aggregate::validate::AggregateWarning>,
    ),
    Vec<inspectah_core::aggregate::validate::AggregateValidationError>,
> {
    inspectah_core::aggregate::merge_snapshots(
        snapshots.into_iter().map(with_own_base).collect(),
        label,
        target_image_override,
    )
}
