// A test snapshot compared with a base of the host's own release, as every
// scan writes one: `InspectionSnapshot::load` refuses a snapshot with no
// base, no target or no host release, and aggregation refuses such an
// input. Included by path from each crate's test binaries.
//
// The base is empty (no packages, accounts, paths or SELinux facts), so
// it adds nothing a test did not ask for. A test whose subject is the
// base builds its own.

use inspectah_core::baseline::{BaselineData, ResolutionStrategy, TargetImageIdentity};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::os::OsRelease;

/// The host release a snapshot that records none is given.
pub fn test_host_release() -> OsRelease {
    OsRelease {
        id: "rhel".into(),
        name: "Red Hat Enterprise Linux".into(),
        version_id: "9.6".into(),
        ..Default::default()
    }
}

/// The target reference a snapshot that records none is given.
pub const TEST_TARGET_IMAGE: &str = "registry.redhat.io/rhel9/rhel-bootc:latest";

/// An empty base of `release`.
pub fn empty_base(release: OsRelease) -> BaselineData {
    BaselineData {
        image_digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            .into(),
        packages: Default::default(),
        extracted_at: "2026-12-16T00:00:00Z".into(),
        release,
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        selinux: Default::default(),
        locale: Default::default(),
    }
}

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

/// Gives `snap` whatever of a host release, a target and a base it lacks:
/// [`host_release`] for a host with no `VERSION_ID`, [`TEST_TARGET_IMAGE`],
/// and an empty base of the host's own release. A base the test built
/// with no `VERSION_ID` is taken as the host's own release. What it
/// already records is kept.
pub fn give_own_base(snap: &mut InspectionSnapshot) {
    let release = host_release(
        snap.os_release.as_ref(),
        snap.baseline.as_ref().map(|b| &b.release),
    );
    if snap
        .os_release
        .as_ref()
        .is_none_or(|r| r.version_id.is_empty())
    {
        snap.os_release = Some(release.clone());
    }
    if let Some(base) = snap
        .baseline
        .as_mut()
        .filter(|b| b.release.version_id.is_empty())
    {
        base.release = release.clone();
    }
    snap.target_image
        .get_or_insert_with(|| TargetImageIdentity {
            image_ref: TEST_TARGET_IMAGE.into(),
            strategy: ResolutionStrategy::OsRelease,
        });
    snap.baseline.get_or_insert_with(|| empty_base(release));
}

/// [`give_own_base`], by value.
pub fn with_own_base(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    give_own_base(&mut snap);
    snap
}

/// `json`, a snapshot, with what [`give_own_base`] gives, written into the
/// JSON so fields the types would not round-trip stay as written. A field
/// written as `null` counts as absent.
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
    let base = release_at(fields.get("baseline").and_then(|b| b.get("release")));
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
            if base.is_some_and(|r| r.version_id.is_empty()) {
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
/// given what [`give_own_base`] gives, as aggregation refuses an input
/// with no base or target.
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
