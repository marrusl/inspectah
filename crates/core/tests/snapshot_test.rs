use inspectah_core::baseline::BaseModule;
use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION, SnapshotError};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::repo::RepoId;
use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, RpmSection};
use inspectah_core::types::scheduled::CrontabRule;
use inspectah_core::types::selinux::{
    LocalModule, ModuleInventory, ModuleName, SelinuxBoolean, SelinuxMode, SelinuxSection,
};
use inspectah_core::types::units::{
    UnitName, UnitNameError, UnitSection, UnitState, UnitStateChangeError,
};
use std::collections::BTreeSet;

/// Keys that moved off `KernelBootSection` when the config walker took
/// ownership of the files behind them.
const RETIRED_KERNEL_BOOT_KEYS: &[&str] = &[
    "modules_load_d",
    "modprobe_d",
    "dracut_conf",
    "tuned_custom_profiles",
    "non_default_modules",
];

/// Keys that moved off `SelinuxSection` for the same reason.
const RETIRED_SELINUX_KEYS: &[&str] = &["pam_configs", "audit_rules"];

#[test]
fn schema_22_is_rejected() {
    let json = r#"{"schema_version": 22, "meta": {}, "system_type": "package-mode",
        "preflight": {"status": "ok"}, "warnings": [], "redactions": []}"#;
    match InspectionSnapshot::load(&crate::own_base::own_base_json(json)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 22),
        other => panic!("expected UnsupportedVersion(22), got {other:?}"),
    }
}

/// Schema 23 is the last version collected before the cross-inspector
/// pass that marks a `services.drop_ins`-owned config entry as
/// inventory. Loading one would mean re-rendering from the two-toggle
/// state the pass exists to remove, with no field that distinguishes it,
/// so `MIN_SCHEMA` rose alongside `SCHEMA_VERSION`.
#[test]
fn schema_23_is_rejected() {
    let json = r#"{"schema_version": 23, "meta": {}, "system_type": "package-mode",
        "preflight": {"status": "ok"}, "warnings": [], "redactions": []}"#;
    match InspectionSnapshot::load(&crate::own_base::own_base_json(json)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 23),
        other => panic!("expected UnsupportedVersion(23), got {other:?}"),
    }
}

/// Schema 24 is the last version collected before `detect_var_dir_backing`
/// recorded which file declared a `/var` directory. It names a unit by
/// filename in a `unit` field schema 25 does not have, and the path it
/// stands for cannot be recovered from the rest of the snapshot, so a 24
/// payload is both unreadable and unupgradable.
#[test]
fn schema_24_is_rejected() {
    let json = r#"{"schema_version": 24, "meta": {}, "system_type": "package-mode",
        "preflight": {"status": "ok"}, "warnings": [], "redactions": []}"#;
    match InspectionSnapshot::load(&crate::own_base::own_base_json(json)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 24),
        other => panic!("expected UnsupportedVersion(24), got {other:?}"),
    }
}

/// Schema 25 is the last version collected before the config inspector
/// told a file it could not read from a file that is empty. In a 25
/// payload a failed read is an included entry with empty content, as in
/// this one, and nothing in it says the read failed; loading it would let
/// an export copy the empty file over the real one. It deserializes, so
/// only the version gate refuses it.
#[test]
fn schema_25_is_rejected() {
    let json = r#"{"schema_version": 25, "meta": {}, "system_type": "package-mode",
        "preflight": {"status": "ok"}, "warnings": [], "redactions": [],
        "config": {"files": [{"path": "/etc/httpd/conf.d/ssl.conf",
            "kind": "rpm_owned_modified", "category": "other", "content": "",
            "disposition": {"kind": "decided", "include": true, "edited": false}}]}}"#;
    match InspectionSnapshot::load(&crate::own_base::own_base_json(json)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 25),
        other => panic!("expected UnsupportedVersion(25), got {other:?}"),
    }
}

/// A schema-26 snapshot, the last with the per-key sysctl override list.
/// Read by the schema 26 refusal test in every production loader.
const SCHEMA_26_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-26-sysctl-overrides.json");

/// Schema 26 is the last version collected before the sysctl section
/// followed systemd-sysctl's precedence. Its sysctl overrides were read
/// per key with no notion of a file shadowing another, so a source it
/// names may be a file the host never applied, and nothing in the payload
/// says which. It deserializes, so only the version gate refuses it.
#[test]
fn schema_26_snapshot_is_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_26_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 26),
        other => panic!("expected UnsupportedVersion(26), got {other:?}"),
    }
}

/// A schema-29 snapshot, the last whose `selinux.boolean_overrides` holds
/// free-form objects. The other production loaders' refusal tests read the
/// same fixture file with `include_str!`.
const SCHEMA_29_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-29-selinux-runtime-booleans.json");

/// Schema 29 is the last version whose booleans were the ones with a
/// running value different from the stored one: runtime-only changes,
/// with every `setsebool -P` change missing. Its objects do not
/// deserialize as `SelinuxBoolean`, so the payload is refused by version
/// before its fields are read; the same payload at the current version
/// fails on the field instead, which shows the order.
#[test]
fn schema_29_snapshot_is_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_29_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 29),
        other => panic!("expected UnsupportedVersion(29), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_29_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    match InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string())) {
        Err(SnapshotError::Json(err)) => {
            assert!(err.to_string().contains("value"), "{err}")
        }
        other => panic!("expected a field error at the current version, got {other:?}"),
    }
}

/// A schema-30 snapshot, the last before the machine-state class: its
/// unowned `/etc/krb5.keytab` is an ordinary included config entry with
/// content, which the export copies into the image. The other production
/// loaders' refusal tests read the same fixture file with `include_str!`.
const SCHEMA_30_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-30-keytab-carried.json");

/// Schema 30 is the last version without the machine-state class: a
/// host's keytab, SSH host keys or IQN are carried as ordinary config, or
/// dropped by a silent list with nothing to say so. The payload parses,
/// so the version gate is what refuses it.
#[test]
fn schema_30_snapshot_is_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_30_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 30),
        other => panic!("expected UnsupportedVersion(30), got {other:?}"),
    }

    // At the current version the same payload is refused by the class:
    // its keytab is a config entry with content.
    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_30_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    crate::current_dispositions::current_dispositions(&mut current);
    match InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string())) {
        Err(SnapshotError::MachineState { path, .. }) => assert_eq!(path, "/etc/krb5.keytab"),
        other => panic!("expected a machine-state refusal, got {other:?}"),
    }
}

/// A schema-31 snapshot, the last with a per-user Containerfile
/// strategy: alice is set to `useradd`, and nothing at schema 32 reads
/// that. The other production loaders' refusal tests read the same
/// fixture file with `include_str!`.
const SCHEMA_31_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-31-user-strategy.json");

/// Schema 31 is the last version whose users carry
/// `containerfile_strategy`. The payload parses at the current version
/// (the users are JSON objects, and the section's delivery defaults to
/// provisioning), so an export from it would silently drop the users the
/// operator had the Containerfile create. The version gate refuses it.
#[test]
fn schema_31_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_31_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 31),
        other => panic!("expected UnsupportedVersion(31), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_31_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    crate::current_dispositions::current_dispositions(&mut current);
    // The system account lists came later and are required.
    current["users_groups"]["system_users"] = serde_json::json!([]);
    current["users_groups"]["system_groups"] = serde_json::json!([]);
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string()))
        .expect("the same payload loads at the current version");
    assert_eq!(
        loaded.users_groups.expect("users").local_user_delivery,
        inspectah_core::types::users::LocalUserDelivery::Provisioning
    );
}

/// A schema-33 snapshot written before unmanaged digests covered the
/// shipped copy: a redacted and a withheld file, each beside the SHA-256
/// of the host's file as read. The other production loaders' refusal
/// tests read the same fixture file with `include_str!`.
const SCHEMA_33_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-33-host-file-digest.json");

/// A schema-33 unmanaged digest may be of the host's file before
/// redaction, and nothing in the payload tells it from a digest of the
/// shipped copy: the payload parses at the current version with every
/// digest intact. Anyone who knows the rest of the file could test
/// guesses of the secret against it. The version gate refuses it.
#[test]
fn schema_33_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_33_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 33),
        other => panic!("expected UnsupportedVersion(33), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_33_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    crate::current_dispositions::current_dispositions(&mut current);
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string()))
        .expect("the same payload loads at the current version");
    let items = loaded.unmanaged_files.expect("unmanaged files").items;
    assert_eq!(items.len(), 2);
    assert!(
        items.iter().all(|f| f.content_hash.len() == 64),
        "the host-file digests survive a load: {items:#?}"
    );
}

/// A schema-34 snapshot: its dispositions use the schema-34 kind names
/// (`actionable`, `machine_state`), a locked package says so beside its
/// disposition with no reason, and `kernel_boot` holds `grub_defaults`. The
/// other production loaders' refusal tests read the same fixture file
/// with `include_str!`.
const SCHEMA_34_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-34-finding-kind-dispositions.json");

/// Schema 34 is the last version before the `Disposition` format. Its
/// payload does not deserialize at the current version either (an
/// `actionable` disposition is no variant), so the version gate, read
/// first, is what names the refusal.
#[test]
fn schema_34_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_34_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 34),
        other => panic!("expected UnsupportedVersion(34), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_34_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    match InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string())) {
        Err(SnapshotError::Json(e)) => assert!(e.to_string().contains("unknown variant"), "{e}"),
        other => panic!("expected a field error at the current version, got {other:?}"),
    }
}

/// A schema-35 aggregate: its prevalence counts the hosts that have each
/// item and records nothing of what they decided on it. The other
/// production loaders' refusal tests read the same fixture file with
/// `include_str!`.
const SCHEMA_35_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-35-aggregate-without-tallies.json");

/// Schema 35 is the last version before a fleet item's prevalence records
/// what each host decided. Its payload parses at the current version,
/// with every tally zero: an item every host included reads as included
/// on none. The version gate is what refuses it.
#[test]
fn schema_35_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_35_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 35),
        other => panic!("expected UnsupportedVersion(35), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_35_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string()))
        .expect("the same payload loads at the current version");
    let entry = &loaded.config.expect("config").files[0];
    let prevalence = entry.aggregate.as_ref().expect("prevalence");
    assert_eq!((prevalence.count, prevalence.total), (2, 2));
    assert_eq!(
        prevalence.included_on, 0,
        "an item both hosts have reads as included on none"
    );
}

/// A schema-36 snapshot: its baseline holds the base image's packages and
/// nothing else the scan read in the base's container. The other
/// production loaders' refusal tests read the same fixture file with
/// `include_str!`.
const SCHEMA_36_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-36-baseline-packages-only.json");

/// Schema 36 is the last version whose baseline records packages only.
/// The version gate refuses it before any field is read; at the current
/// version the same payload is a field error, since the base facts are
/// required whenever `baseline` is present.
#[test]
fn schema_36_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_36_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 36),
        other => panic!("expected UnsupportedVersion(36), got {other:?}"),
    }
    let message = InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_36_SNAPSHOT))
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("unsupported schema version: 36"),
        "{message}"
    );
    assert!(
        message.ends_with("; scan the host again with this release"),
        "{message}"
    );

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_36_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    match InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string())) {
        Err(SnapshotError::Json(e)) => assert!(e.to_string().contains("missing field"), "{e}"),
        other => panic!("expected a field error at the current version, got {other:?}"),
    }
}

/// A schema-37 snapshot: its locale is the host's `LANG` alone, as a
/// string. The other production loaders' refusal tests read the same
/// fixture file with `include_str!`.
const SCHEMA_37_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-37-locale-lang-only.json");

/// Schema 37 is the last version whose locale holds `LANG` alone. The
/// version gate refuses it before any field is read; at the current
/// version the same payload is a field error, since the locale is now
/// every setting, by name.
#[test]
fn schema_37_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_37_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 37),
        other => panic!("expected UnsupportedVersion(37), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_37_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    match InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string())) {
        Err(SnapshotError::Json(e)) => assert!(e.to_string().contains("invalid type"), "{e}"),
        other => panic!("expected a field error at the current version, got {other:?}"),
    }

    current["kernel_boot"]["locale"] = serde_json::json!({"LANG": "en_GB.UTF-8"});
    current["kernel_boot"]["argument_tallies"] = serde_json::json!([]);
    current["kernel_boot"]["argument_order"] = serde_json::json!([]);
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string()))
        .expect("the locale as settings loads at the current version");
    let locale = loaded.kernel_boot.unwrap().locale.unwrap();
    assert_eq!(
        locale.assignments().collect::<Vec<_>>(),
        ["LANG=en_GB.UTF-8"]
    );
}

/// The schema-36 baseline with every base fact, at the current version.
fn current_baseline() -> serde_json::Value {
    let mut snap: serde_json::Value = serde_json::from_str(SCHEMA_36_SNAPSHOT).unwrap();
    snap["schema_version"] = SCHEMA_VERSION.into();
    let baseline = &mut snap["baseline"];
    baseline["release"] = serde_json::json!({
        "name": "Red Hat Enterprise Linux",
        "version_id": "10.2",
        "id": "rhel",
    });
    baseline["accounts"] = serde_json::json!({
        "users": {"root": 0, "nfsnobody": 65534},
        "groups": {"root": 0, "sssd": 993},
        "logins": {
            "root": {"shell": "/bin/bash", "home": "/root"},
            "nfsnobody": {"shell": "/sbin/nologin", "home": "/var/lib/nfs"},
        },
        "members": {"root": [], "sssd": []},
    });
    baseline["paths"] = serde_json::json!({
        "/etc/sssd": {"kind": "directory", "mode": "0750", "uid": 0, "gid": 993},
        "/root": {"kind": "directory_link", "target": "var/roothome"},
    });
    baseline["installs_weak_deps"] = true.into();
    baseline["locale"] = serde_json::json!({"LANG": "C.UTF-8"});
    baseline["selinux"] = serde_json::json!({
        "configured": "enforcing",
        "policy_type": "targeted",
        "kernel_args": [],
        "booleans": {"virt_use_nfs": true},
        "fcontext_rules": [],
        "policy_equivalences": {"/var/opt": "/opt"},
        "port_labels": [],
        "modules": {
            "extra_varrun": {"local": "0".repeat(64)},
            "myapp": "disabled",
        },
    });
    snap
}

/// A baseline without the base's SELinux facts is refused: the
/// field is required whenever `baseline` is present, with no default.
#[test]
fn baseline_without_selinux_refused() {
    let full = current_baseline();
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&full.to_string()))
        .expect("the full baseline loads");
    let selinux = &loaded.baseline.selinux;
    assert_eq!(selinux.configured, Some(SelinuxMode::Enforcing));
    assert_eq!(selinux.modules["myapp"], BaseModule::Disabled);
    assert!(matches!(
        selinux.modules["extra_varrun"],
        BaseModule::Local(_)
    ));
    let again = InspectionSnapshot::load(&serde_json::to_string(&loaded).unwrap()).unwrap();
    assert_eq!(again, loaded);

    let mut lacking = full;
    lacking["baseline"]
        .as_object_mut()
        .unwrap()
        .remove("selinux");
    match InspectionSnapshot::load(&crate::own_base::own_base_json(&lacking.to_string())) {
        Err(SnapshotError::Json(e)) => {
            assert!(e.to_string().contains("missing field `selinux`"), "{e}")
        }
        other => panic!("expected a missing-field error, got {other:?}"),
    }
}

/// A baseline with every base fact loads and round-trips; one
/// lacking any of them is refused, so a snapshot has every base fact.
#[test]
fn baseline_without_a_base_fact_refused() {
    let full = current_baseline();
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&full.to_string()))
        .expect("the full baseline loads");
    let baseline = &loaded.baseline;
    assert_eq!(baseline.release_label(), "RHEL 10.2");
    assert!(baseline.installs_weak_deps);
    let again = InspectionSnapshot::load(&serde_json::to_string(&loaded).unwrap()).unwrap();
    assert_eq!(again, loaded);

    for fact in [
        "release",
        "accounts",
        "paths",
        "installs_weak_deps",
        "locale",
    ] {
        let mut lacking = full.clone();
        lacking["baseline"].as_object_mut().unwrap().remove(fact);
        match InspectionSnapshot::load(&crate::own_base::own_base_json(&lacking.to_string())) {
            Err(SnapshotError::Json(e)) => assert!(
                e.to_string().contains(&format!("missing field `{fact}`")),
                "{fact}: {e}"
            ),
            other => panic!("{fact}: expected a missing-field error, got {other:?}"),
        }
    }
}

/// A snapshot whose module name libsemanage would not accept does not
/// load: `ModuleName` deserializes only from a name that passes, so no
/// other name reaches a staged file name or a command. The same snapshot
/// with the valid name loads, so the refusal is the name's.
#[test]
fn hostile_module_name_refused_at_load() {
    let snap = InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        selinux: Some(SelinuxSection {
            custom_modules: vec![LocalModule {
                name: ModuleName::try_from("myapp".to_string()).unwrap(),
                cil: "(type myapp_t)\n".into(),
                redacted: false,
                aggregate: None,
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let valid = serde_json::to_value(&snap).unwrap();
    InspectionSnapshot::load(&crate::own_base::own_base_json(&valid.to_string()))
        .expect("the valid name loads");
    for name in ["my;app", "my app", "my/app", "my\napp", "x; touch /pwned"] {
        let mut hostile = valid.clone();
        hostile["selinux"]["custom_modules"][0]["name"] = name.into();
        match InspectionSnapshot::load(&crate::own_base::own_base_json(&hostile.to_string())) {
            Err(SnapshotError::Json(e)) => assert!(
                e.to_string().contains("not a policy module name"),
                "{name:?}: {e}"
            ),
            other => panic!("{name:?}: expected a field error, got {other:?}"),
        }
    }
}

/// A SELinux section without `module_inventory` does not load. Its
/// absence cannot say the policy store was read in full: a snapshot from
/// before the field, of a host whose store was not, holds no custom module
/// and would load as a host with none, so a fleet merge would carry
/// another host's copy of a module. The same snapshot with the field
/// loads, in every state, so the refusal is the missing field's.
#[test]
fn selinux_without_module_inventory_refused() {
    for inventory in [
        ModuleInventory::Complete,
        ModuleInventory::Incomplete,
        ModuleInventory::FleetIncomplete {
            hosts: vec!["h1".to_string()],
            withheld: vec![ModuleName::try_from("myapp".to_string()).unwrap()],
        },
    ] {
        let snap = InspectionSnapshot {
            schema_version: SCHEMA_VERSION,
            selinux: Some(SelinuxSection {
                module_inventory: inventory.clone(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let full = serde_json::to_value(&snap).unwrap();
        let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&full.to_string()))
            .expect("the full section loads");
        assert_eq!(loaded.selinux.expect("selinux").module_inventory, inventory);

        let mut lacking = full;
        lacking["selinux"]
            .as_object_mut()
            .unwrap()
            .remove("module_inventory")
            .expect("the field is always written");
        match InspectionSnapshot::load(&crate::own_base::own_base_json(&lacking.to_string())) {
            Err(SnapshotError::Json(e)) => assert!(
                e.to_string().contains("missing field `module_inventory`"),
                "{e}"
            ),
            other => panic!("expected a missing-field error, got {other:?}"),
        }
    }
}

/// A base path's mode loads only in its four-digit wire form.
#[test]
fn base_path_mode_is_four_octal_digits() {
    let mut snap = current_baseline();
    snap["baseline"]["paths"]["/etc/sssd"]["mode"] = "750".into();
    assert!(matches!(
        InspectionSnapshot::load(&crate::own_base::own_base_json(&snap.to_string())),
        Err(SnapshotError::Json(_))
    ));
}

/// `rpm.ghost_paths` round-trips as a sorted list of paths.
#[test]
fn rpm_ghost_paths_round_trip() {
    let snap = crate::own_base::with_own_base(InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        rpm: Some(RpmSection {
            ghost_paths: BTreeSet::from(["/opt/app/state".to_string(), "/etc/sssd".to_string()]),
            ..Default::default()
        }),
        ..Default::default()
    });
    let json = serde_json::to_value(&snap).unwrap();
    assert_eq!(
        json["rpm"]["ghost_paths"],
        serde_json::json!(["/etc/sssd", "/opt/app/state"])
    );
    let loaded = InspectionSnapshot::load(&json.to_string()).expect("the snapshot loads");
    assert_eq!(loaded, snap);
}

/// A persistent boolean is `{"name", "value"}` on the wire, `value` a bool.
#[test]
fn selinux_boolean_wire_form() {
    let snap = crate::own_base::with_own_base(InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        selinux: Some(SelinuxSection {
            boolean_overrides: vec![SelinuxBoolean {
                name: "virt_use_nfs".into(),
                value: false,
            }],
            ..Default::default()
        }),
        ..Default::default()
    });
    let json = serde_json::to_value(&snap).unwrap();
    assert_eq!(
        json["selinux"]["boolean_overrides"],
        serde_json::json!([{"name": "virt_use_nfs", "value": false}])
    );
    let loaded = InspectionSnapshot::load(&json.to_string()).expect("the snapshot loads");
    assert_eq!(loaded, snap);
}

/// A schema-27 snapshot, the last with the `services` section. The other
/// production loaders' refusal tests read the same fixture file with
/// `include_str!`.
const SCHEMA_27_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-27-services-section.json");

/// The schema-27 payload moved to the current version with its `services`
/// section renamed to `units` and its three unit name lists replaced by
/// the one inventory that holds the same unit, empty `mount_findings`,
/// `manual_links` and `undetermined_installs` lists added, and the state
/// change's name and owner
/// moved into a carried unit with a vendor fragment. Nothing else changes.
fn schema_27_payload_as_current() -> serde_json::Value {
    let mut value: serde_json::Value = serde_json::from_str(SCHEMA_27_SNAPSHOT).unwrap();
    let object = value.as_object_mut().unwrap();
    let mut section = object.remove("services").expect("fixture has `services`");
    let lists = section.as_object_mut().unwrap();
    for list in ["enabled_units", "disabled_units", "preset_matched_units"] {
        lists.remove(list).expect("schema 27 has the list");
    }
    lists.insert(
        "inventory".into(),
        serde_json::json!([{"unit": "httpd.service", "state": "enabled", "preset": "disable"}]),
    );
    lists.insert("mount_findings".into(), serde_json::json!([]));
    lists.insert("manual_links".into(), serde_json::json!([]));
    lists.insert("undetermined_installs".into(), serde_json::json!([]));
    let change = &mut lists.get_mut("state_changes").unwrap()[0];
    let owner = change
        .as_object_mut()
        .unwrap()
        .remove("owning_package")
        .expect("schema 27 state change has an owner");
    change["unit"] = serde_json::json!({
        "name": "httpd.service", "fragment": "vendor", "file": "httpd.service",
        "owning_package": owner
    });
    object.insert("units".into(), section);
    object.insert("schema_version".into(), SCHEMA_VERSION.into());
    crate::current_dispositions::current_dispositions(&mut value);
    value
}

/// Schema 27 is the last version whose unit section was `services` and
/// held services only. Its payload parses: serde drops the unknown key.
/// It is refused because every socket and timer state the host had is
/// absent from it with nothing to say so, and only a re-scan collects
/// them. The same section under `units` at the current version loads, so
/// the version gate is what refuses it.
#[test]
fn schema_27_snapshot_is_refused() {
    let current = InspectionSnapshot::load(&crate::own_base::own_base_json(
        &schema_27_payload_as_current().to_string(),
    ))
    .expect("the same section under `units` loads at the current version");
    let units = current.units.expect("the `units` section is present");
    assert_eq!(units.state_changes.len(), 1);
    assert_eq!(
        units.state_changes[0].unit().name().as_str(),
        "httpd.service"
    );

    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_27_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 27),
        other => panic!("expected UnsupportedVersion(27), got {other:?}"),
    }
}

/// A schema-28 snapshot, the last whose dependency tree records leaf
/// closures only. The other production loaders' refusal tests read the
/// same fixture file with `include_str!`.
const SCHEMA_28_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-28-leaf-closures-only.json");

/// Schema 28 is the last version collected without every added
/// package's dependency closure. Its payload parses, with `dep_closures` absent, and
/// an export then reads the dependencies of an auto package it carries
/// (`python3-firewall` under the enabled-unit owner `firewalld` here) as
/// not installed, with nothing in the payload to say they are. Only a
/// re-scan records the closures. The same payload with the closures and
/// the current version loads, so the version gate is what refuses it.
#[test]
fn schema_28_snapshot_is_refused() {
    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_28_SNAPSHOT).unwrap();
    current["rpm"]["dep_closures"] = serde_json::json!({
        "firewalld.noarch": ["python3-firewall.noarch"],
        "python3-firewall.noarch": []
    });
    current["schema_version"] = SCHEMA_VERSION.into();
    crate::current_dispositions::current_dispositions(&mut current);
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string()))
        .expect("the same payload with the closures loads at the current version");
    let closures = loaded
        .rpm
        .expect("the rpm section")
        .dep_closures
        .expect("the closures are recorded");
    assert_eq!(closures["firewalld.noarch"], ["python3-firewall.noarch"]);

    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_28_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 28),
        other => panic!("expected UnsupportedVersion(28), got {other:?}"),
    }
}

/// A unit name in a state change is parsed on load: a name with a byte
/// outside the systemd unit name set fails the load, and the error names
/// the rule. The same payload with a valid name loads.
#[test]
fn state_change_unit_name_is_parsed_on_load() {
    let mut payload = schema_27_payload_as_current();
    InspectionSnapshot::load(&crate::own_base::own_base_json(&payload.to_string()))
        .expect("a valid unit name loads");

    payload["units"]["state_changes"][0]["unit"]["name"] = "httpd daemon.service".into();
    let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&payload.to_string()))
        .expect_err("a unit name with a space must fail the load")
        .to_string();
    let rule = UnitNameError::InvalidCharacter { ch: ' ' }.to_string();
    assert!(err.contains(&rule), "error must carry `{rule}`: {err}");
}

/// A mount finding is an administrator's storage unit: for each storage
/// kind, a local unit loads in `mount_findings`, and the same unit as a
/// vendor file with an owning package fails the load, with the error
/// naming `classify`.
#[test]
fn mount_finding_unit_is_classified_on_load() {
    for name in [
        "tmp.mount",
        "proc-sys-fs-binfmt_misc.automount",
        "dev-zram0.swap",
    ] {
        let mut payload = schema_27_payload_as_current();
        payload["units"]["mount_findings"] = serde_json::json!([{
            "unit": {"name": name, "fragment": "local", "file": name},
            "state_change": ["enabled", null],
            "mount_point": null,
            "nofail": false,
            "aggregate": null
        }]);
        let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&payload.to_string()))
            .unwrap_or_else(|err| panic!("a local {name} loads: {err}"));
        let findings = &snap.units.expect("units present").mount_findings;
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].unit.name().as_unit_name().as_str(), name);

        payload["units"]["mount_findings"][0]["unit"] = serde_json::json!({
            "name": name, "fragment": "vendor", "file": name,
            "owning_package": "systemd"
        });
        let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&payload.to_string()))
            .expect_err("a package-owned storage unit is not a mount finding")
            .to_string();
        assert!(
            err.contains(&format!("classify places {name} as carried")),
            "{name}: error must name classify: {err}"
        );
    }
}

/// The schema-28 payload with its one state change replaced by `unit`
/// in `state`, as JSON text.
fn payload_with_state_change(unit: serde_json::Value, state: &str) -> String {
    let mut payload = schema_27_payload_as_current();
    let change = &mut payload["units"]["state_changes"][0];
    change["unit"] = unit;
    change["current_state"] = state.into();
    payload.to_string()
}

/// The wire form of a unit subject.
fn subject(name: &str, fragment: &str, owner: Option<&str>) -> serde_json::Value {
    let mut value = serde_json::json!({"name": name, "fragment": fragment});
    if fragment != "absent" {
        value["file"] = name.into();
    }
    if matches!(fragment, "vendor" | "shadowed") {
        value["owning_package"] = owner.into();
    }
    value
}

/// T2, `state_changes`: for each storage kind, only a vendor file with a
/// known owner can be a state change. Every other fragment fails the load
/// naming `classify`, in the `masked` state so that no state rule refuses
/// it first.
#[test]
fn state_change_storage_unit_is_classified_on_load() {
    for name in [
        "tmp.mount",
        "proc-sys-fs-binfmt_misc.automount",
        "dev-zram0.swap",
    ] {
        let owned = payload_with_state_change(subject(name, "vendor", Some("systemd")), "masked");
        let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&owned))
            .unwrap_or_else(|err| panic!("{name} vendor with an owner loads: {err}"));
        let units = snap.units.expect("units present");
        assert_eq!(units.state_changes[0].unit().name().as_str(), name);
        assert_eq!(
            units.state_changes[0].unit().owning_package(),
            Some("systemd")
        );

        for (fragment, owner) in [
            ("local", None),
            ("shadowed", Some("systemd")),
            ("absent", None),
            ("vendor", None),
        ] {
            let json = payload_with_state_change(subject(name, fragment, owner), "masked");
            let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
                .expect_err("an administrator's storage unit is not a state change")
                .to_string();
            assert!(
                err.contains(&format!("classify places {name}")),
                "{name} {fragment}: error must name classify: {err}"
            );
        }
    }
}

/// § 6.7: `vendor_drop_ins` holds file names only, each one path
/// component ending in `.conf`. A value with `/`, or without `.conf`,
/// fails the load naming the field; a list of plain names loads, and so do
/// `install_drop_ins` paths, which are read as destinations at render.
#[test]
fn state_change_vendor_drop_ins_are_file_names_on_load() {
    let with_lists = |vendor: serde_json::Value| {
        let mut payload: serde_json::Value = serde_json::from_str(&payload_with_state_change(
            subject("app.service", "vendor", Some("apppkg")),
            "enabled",
        ))
        .expect("the payload is JSON");
        let change = &mut payload["units"]["state_changes"][0];
        change["vendor_drop_ins"] = vendor;
        change["install_drop_ins"] =
            serde_json::json!(["/etc/systemd/system/app.service.d/10-a.conf"]);
        payload.to_string()
    };

    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_lists(
        serde_json::json!(["10-a.conf"]),
    )))
    .expect("plain file names load");
    let change = &snap.units.expect("units present").state_changes[0];
    assert_eq!(change.vendor_drop_ins, ["10-a.conf"]);
    assert_eq!(
        change.install_drop_ins,
        ["/etc/systemd/system/app.service.d/10-a.conf"]
    );

    for refused in [
        "app.service.d/10-a.conf",
        "10-a.txt",
        ".conf",
        "../10-a.conf",
    ] {
        let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_lists(
            serde_json::json!([refused]),
        )))
        .expect_err("not a drop-in file name")
        .to_string();
        assert!(
            err.contains("vendor_drop_ins") && err.contains(refused),
            "{refused}: {err}"
        );
    }
}

/// § 6.7, § 7.5: `required_config` holds absolute paths under `/etc` and
/// `data_paths` absolute paths under `/var` outside `/var/run` and
/// `/var/lock`. A value of another form fails the load naming the field
/// and the value; the forms the collector records load.
#[test]
fn state_change_instance_paths_are_checked_on_load() {
    let with_lists = |config: serde_json::Value, data: serde_json::Value| {
        let mut payload: serde_json::Value = serde_json::from_str(&payload_with_state_change(
            subject("app.service", "vendor", Some("apppkg")),
            "enabled",
        ))
        .expect("the payload is JSON");
        let change = &mut payload["units"]["state_changes"][0];
        change["required_config"] = config;
        change["data_paths"] = data;
        payload.to_string()
    };

    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_lists(
        serde_json::json!(["/etc/wireguard/wg0.conf", "/etc/x/../y/a.conf"]),
        serde_json::json!(["/var/lib/dirsrv/slapd-example"]),
    )))
    .expect("the collector's forms load");
    let change = &snap.units.expect("units present").state_changes[0];
    assert_eq!(
        change.required_config,
        ["/etc/wireguard/wg0.conf", "/etc/x/../y/a.conf"]
    );
    assert_eq!(change.data_paths, ["/var/lib/dirsrv/slapd-example"]);

    for refused in [
        "etc/x.conf",
        "/usr/etc/x.conf",
        "/etc",
        "/etcetera/x",
        "/etc/./x",
        "/etc//x",
        "/etc/x\n# injected",
        "/var/lib/x",
    ] {
        let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_lists(
            serde_json::json!([refused]),
            serde_json::json!([]),
        )))
        .expect_err("not an instance configuration path")
        .to_string();
        // The error quotes the value, so a control character prints escaped.
        assert!(
            err.contains("required_config") && err.contains(&format!("{refused:?}")),
            "{refused:?}: {err}"
        );
    }
    for refused in [
        "var/lib/x",
        "/var",
        "/var/run/x.pid",
        "/var/lock/x",
        "/var/lib/../../etc",
        "/etc/x",
    ] {
        let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_lists(
            serde_json::json!([]),
            serde_json::json!([refused]),
        )))
        .expect_err("not an instance data path")
        .to_string();
        assert!(
            err.contains("data_paths") && err.contains(refused),
            "{refused}: {err}"
        );
    }
}

/// § 6.7: an `Also=` member's `vendor_drop_ins` holds file names only, as
/// the row's own list does. A member holding `../x.conf` fails the load
/// naming the field; the same member holding `10-a.conf` loads.
#[test]
fn also_member_vendor_drop_ins_are_file_names_on_load() {
    let with_member = |vendor: &str| {
        let mut payload: serde_json::Value = serde_json::from_str(&payload_with_state_change(
            subject("app.service", "vendor", Some("apppkg")),
            "enabled",
        ))
        .expect("the payload is JSON");
        payload["units"]["state_changes"][0]["also"] = serde_json::json!([{
            "unit": "helper.service",
            "links": "installed",
            "vendor_drop_ins": [vendor],
        }]);
        payload.to_string()
    };

    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_member("10-a.conf")))
        .expect("a plain file name loads");
    let change = &snap.units.expect("units present").state_changes[0];
    assert_eq!(change.also[0].vendor_drop_ins, ["10-a.conf"]);

    let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_member("../x.conf")))
        .expect_err("a member's drop-in name with a path component does not load")
        .to_string();
    assert!(
        err.contains("vendor_drop_ins") && err.contains("../x.conf"),
        "{err}"
    );
}

/// § 10.2: "holds an `[Install]` section" is one lexical test. True for
/// the header with surrounding whitespace, with a trailing CR, before a
/// backslash-continued assignment, after a comment ending in a backslash
/// (a comment continues nothing), and with a lone CR or a NUL as the line
/// end, as systemd's `read_line` splits lines. False for a `[Service]`-only
/// drop-in, a commented-out header, and a header text that is the
/// continuation of another line.
#[test]
fn holds_install_section_is_one_lexical_test() {
    use inspectah_core::types::units::holds_install_section;
    for (text, expected) in [
        ("[Install]\nWantedBy=a.target\n", true),
        ("  [Install]  \nWantedBy=a.target\n", true),
        ("[Install]\r\nWantedBy=a.target\r\n", true),
        ("[Install]\r", true),
        ("[Install]\nWantedBy=a.target \\\n  b.target\n", true),
        ("[Install]\nWantedBy=\n", true),
        ("# note \\\n[Install]\n", true),
        ("[Service]\nNice=5\n", false),
        ("# [Install]\n", false),
        ("[Service]\nExecStart=/bin/echo \\\n[Install]\n", false),
        ("[Service]\rNice=5\r[Install]\rWantedBy=a.target\r", true),
        ("[Service]\0[Install]\0WantedBy=a.target\0", true),
        ("[Service]\rNice=5\r", false),
    ] {
        assert_eq!(holds_install_section(text), expected, "{text:?}");
    }
}

/// `install_also_names` reads `Also=` in `[Install]` only, over every line
/// that sets it and through a continuation, and leaves out a word that is
/// no unit name.
#[test]
fn install_also_names_reads_also_in_the_install_section_only() {
    use inspectah_core::types::units::install_also_names;
    let text = "[Unit]\nAlso=unit.socket\n[Install]\n# Also=comment.socket\n\
                Also = a.socket \\\n  b.socket\nAlso=\nAlso=%p.socket plain c.timer\n\
                WantedBy=multi-user.target\n[Service]\nAlso=service.socket\n";
    let names = install_also_names(text);
    let names: Vec<&str> = names.iter().map(|name| name.as_str()).collect();
    assert_eq!(names, ["a.socket", "b.socket", "c.timer"]);
    assert!(install_also_names("Also=a.socket\n").is_empty());
}

/// Each logical line carries the physical line it starts on, counting
/// comments, blank lines and each line end `read_line` reads (`\r\n` is
/// one), so a continuation reports its first line.
#[test]
fn a_logical_line_knows_the_line_it_starts_on() {
    use inspectah_core::types::units::numbered_logical_lines;
    let numbered = |text: &str| -> Vec<(usize, String)> { numbered_logical_lines(text) };
    assert_eq!(
        numbered("[Service]\n# note\n\nExecStart=/bin/a \\\n  b\nNice=5\n"),
        [
            (1, "[Service]".to_owned()),
            (3, String::new()),
            (4, "ExecStart=/bin/a    b".to_owned()),
            (6, "Nice=5".to_owned()),
        ]
    );
    assert_eq!(
        numbered("[Service]\r\nNice=5\rUser=a\0Group=b\n"),
        [
            (1, "[Service]".to_owned()),
            (2, "Nice=5".to_owned()),
            (3, "User=a".to_owned()),
            (4, "Group=b".to_owned()),
        ]
    );
}

/// A fleet row's `other_states` loads when each entry is a state the row
/// does not keep, listed once, with a host; any other list fails the load.
#[test]
fn state_change_other_states_are_checked_on_load() {
    let with_other = |other: serde_json::Value| {
        let mut payload: serde_json::Value = serde_json::from_str(&payload_with_state_change(
            subject("chronyd.service", "vendor", Some("chrony")),
            "enabled",
        ))
        .unwrap();
        payload["units"]["state_changes"][0]["other_states"] = other;
        payload.to_string()
    };
    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_other(
        serde_json::json!([
            {"state": "disabled", "hosts": ["h2"]},
            {"state": "masked", "hosts": ["h1"]}
        ]),
    )))
    .expect("two losing states load");
    let row = &snap.units.expect("units present").state_changes[0];
    assert_eq!(row.other_states().len(), 2);
    for (bad, state) in [
        (
            serde_json::json!([{"state": "enabled", "hosts": ["h2"]}]),
            UnitState::Enabled,
        ),
        (
            serde_json::json!([{"state": "masked", "hosts": ["h1"]}, {"state": "masked", "hosts": ["h2"]}]),
            UnitState::Masked,
        ),
        (
            serde_json::json!([{"state": "disabled", "hosts": []}]),
            UnitState::Disabled,
        ),
    ] {
        let err =
            InspectionSnapshot::load(&crate::own_base::own_base_json(&with_other(bad.clone())))
                .expect_err("a bad other state is refused")
                .to_string();
        let refusal = UnitStateChangeError::OtherState { state }.to_string();
        assert!(err.contains(&refusal), "{bad}: {err}");
    }
}

/// A fleet row's `other_payload_counts` must be its other states' host
/// counts, in order; a row whose counts disagree fails the load.
#[test]
fn state_change_other_state_counts_agree_on_load() {
    let with = |counts: serde_json::Value| {
        let mut payload: serde_json::Value = serde_json::from_str(&payload_with_state_change(
            subject("chronyd.service", "vendor", Some("chrony")),
            "enabled",
        ))
        .unwrap();
        let row = &mut payload["units"]["state_changes"][0];
        row["other_states"] = serde_json::json!([
            {"state": "disabled", "hosts": ["h2", "h3"]},
            {"state": "masked", "hosts": ["h1"]}
        ]);
        row["aggregate"] = serde_json::json!({
            "count": 4, "total": 4, "hosts": ["h1", "h2", "h3", "h4"],
            "payload_hosts": ["h4"], "other_payload_counts": counts
        });
        payload.to_string()
    };
    InspectionSnapshot::load(&crate::own_base::own_base_json(&with(serde_json::json!([
        2, 1
    ]))))
    .expect("agreeing counts load");
    let err =
        InspectionSnapshot::load(&crate::own_base::own_base_json(&with(serde_json::json!([
            1, 2
        ]))))
        .expect_err("disagreeing counts are refused")
        .to_string();
    let refusal = UnitStateChangeError::OtherStateCounts {
        counts: vec![1, 2],
        hosts: vec![2, 1],
    }
    .to_string();
    assert!(err.contains(&refusal), "{err}");
}

/// T2, `state_changes`: a template and a unit with no file load masked
/// and fail in any other state, naming the rule.
#[test]
fn state_change_template_and_absent_unit_are_masked_only() {
    let unit_name = |n: &str| UnitName::try_from(n.to_owned()).unwrap();
    let cases = [
        (
            subject("getty@.service", "vendor", Some("systemd")),
            UnitStateChangeError::TemplateNotMasked {
                unit: unit_name("getty@.service"),
                state: UnitState::Enabled,
            },
        ),
        (
            subject("gone.service", "absent", None),
            UnitStateChangeError::AbsentNotMasked {
                unit: unit_name("gone.service"),
                state: UnitState::Enabled,
            },
        ),
    ];
    for (unit, refusal) in cases {
        let name = unit["name"].as_str().unwrap().to_owned();
        InspectionSnapshot::load(&crate::own_base::own_base_json(&payload_with_state_change(
            unit.clone(),
            "masked",
        )))
        .unwrap_or_else(|err| panic!("{name} masked loads: {err}"));
        let err = InspectionSnapshot::load(&crate::own_base::own_base_json(
            &payload_with_state_change(unit, "enabled"),
        ))
        .expect_err("only a mask is allowed")
        .to_string();
        assert!(
            err.contains(&refusal.to_string()),
            "{name}: error must carry `{refusal}`: {err}"
        );
    }
}

/// T2, `state_changes`: a fragment file that is neither the unit nor its
/// template fails the load. The instance's template file loads.
#[test]
fn state_change_file_must_be_the_unit_or_its_template() {
    let unit = |file: &str| {
        serde_json::json!({
            "name": "getty@tty1.service", "fragment": "vendor", "file": file,
            "owning_package": "systemd"
        })
    };
    InspectionSnapshot::load(&crate::own_base::own_base_json(&payload_with_state_change(
        unit("getty@.service"),
        "enabled",
    )))
    .expect("an instance loads from its template's file");
    let err = InspectionSnapshot::load(&crate::own_base::own_base_json(
        &payload_with_state_change(unit("serial-getty@.service"), "enabled"),
    ))
    .expect_err("another unit's file fails")
    .to_string();
    assert!(
        err.contains(
            "unit file serial-getty@.service is neither getty@tty1.service nor its template"
        ),
        "{err}"
    );
}

/// A snapshot JSON whose sysctl section holds `runtime` and
/// `redacted_runtime` as given, at the current schema version.
fn snapshot_with_sysctl_runtime(runtime: &str, redacted_runtime: &str) -> String {
    format!(
        r#"{{"schema_version": {SCHEMA_VERSION}, "meta": {{}}, "system_type": "package-mode",
        "preflight": {{"status": "ok"}}, "warnings": [], "redactions": [],
        "kernel_boot": {{"sysctl": {{"files": [], "runtime": {runtime},
            "redacted_runtime": {redacted_runtime}}},
            "argument_tallies": [], "argument_order": []}}}}"#
    )
}

/// `SysctlKey` is deserialized only in canonical (dotted, `sysctl -a`)
/// form: another spelling of a key, or one key in both runtime fields,
/// fails the load and the error names the key.
#[test]
fn sysctl_key_on_the_wire() {
    let canonical = "net.ipv4.conf.enp3s0/200.forwarding";
    let json = snapshot_with_sysctl_runtime(&format!(r#"{{"{canonical}": "1"}}"#), "[]");
    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("canonical key loads");
    let out: serde_json::Value = serde_json::to_value(&snap).unwrap();
    let runtime = out["kernel_boot"]["sysctl"]["runtime"]
        .as_object()
        .expect("runtime serializes as an object");
    assert_eq!(runtime.keys().collect::<Vec<_>>(), vec![canonical]);
    assert_eq!(runtime[canonical], "1");

    for spelling in [
        "net/ipv4/ip_forward",
        "net/ipv4/conf/enp3s0.200/forwarding",
        ".vm.swappiness",
        "vm.swappiness.",
        "vm..swappiness",
    ] {
        let json = snapshot_with_sysctl_runtime(&format!(r#"{{"{spelling}": "1"}}"#), "[]");
        let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
            .expect_err("a non-canonical key must fail the load")
            .to_string();
        assert!(
            err.contains(spelling),
            "error must name `{spelling}`: {err}"
        );
    }

    let json = snapshot_with_sysctl_runtime(r#"{"vm.swappiness": "10"}"#, r#"["vm.swappiness"]"#);
    let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect_err("a key in both runtime fields must fail the load")
        .to_string();
    assert!(
        err.contains("vm.swappiness"),
        "error must name the key: {err}"
    );
}

#[test]
fn schema_27_round_trips() {
    let snap = crate::own_base::with_own_base(InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        ..Default::default()
    });
    let json = serde_json::to_string(&snap).unwrap();
    assert_eq!(
        InspectionSnapshot::load(&json).unwrap().schema_version,
        SCHEMA_VERSION
    );
}

/// A schema 27 snapshot does not serialize the lists the config walker
/// now owns. Serde ignores unknown fields, so a 23 payload that still
/// carries one of these keys loads and drops it; that is accepted and is
/// not what this asserts. What it asserts is that nothing we write puts
/// the duplicate back on the wire.
#[test]
fn schema_27_does_not_serialize_the_relocated_section_lists() {
    let snap = crate::own_base::with_own_base(InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        kernel_boot: Some(KernelBootSection::default()),
        selinux: Some(SelinuxSection::default()),
        ..Default::default()
    });
    let json = serde_json::to_string(&snap).unwrap();
    assert_eq!(
        InspectionSnapshot::load(&json).unwrap().schema_version,
        SCHEMA_VERSION
    );

    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let kernel_boot = value["kernel_boot"]
        .as_object()
        .expect("kernel_boot serializes as an object");
    for key in RETIRED_KERNEL_BOOT_KEYS {
        assert!(
            !kernel_boot.contains_key(*key),
            "kernel_boot must not serialize `{key}`: the config walker owns those files"
        );
    }
    let selinux = value["selinux"]
        .as_object()
        .expect("selinux serializes as an object");
    for key in RETIRED_SELINUX_KEYS {
        assert!(
            !selinux.contains_key(*key),
            "selinux must not serialize `{key}`: the config walker owns those files"
        );
    }
}

/// The serialized keys of a fully populated `PackageEntry`.
const PACKAGE_ENTRY_KEYS: &[&str] = &[
    "acknowledged",
    "aggregate",
    "arch",
    "cache_path",
    "disposition",
    "epoch",
    "name",
    "release",
    "repo_attribution",
    "repo_enabling_from",
    "repoless_annotation",
    "repoless_cached",
    "source_repo",
    "state",
    "uploaded",
    "uploaded_version",
    "version",
];

/// The serialized keys of a fully populated `RpmSection`.
const RPM_SECTION_KEYS: &[&str] = &[
    "auto_packages",
    "base_image_only",
    "baseline_module_streams",
    "baseline_suppressed",
    "dep_alternatives",
    "dep_closures",
    "duplicate_packages",
    "file_ownership",
    "ghost_paths",
    "gpg_keys",
    "installed_groups",
    "leaf_authority_hosts",
    "leaf_dep_tree",
    "leaf_packages",
    "leaf_total_hosts",
    "module_stream_conflicts",
    "module_streams",
    "multiarch_packages",
    "ostree_overrides",
    "ostree_removals",
    "packages_added",
    "repo_files",
    "rpm_va",
    "unresolved_requirements",
    "version_changes",
    "version_locks",
    "versionlock_command_output",
];

/// The serialized keys of a `UnitSection`.
const UNIT_SECTION_KEYS: &[&str] = &[
    "drop_ins",
    "enabled_on_any_host",
    "inventory",
    "manual_links",
    "mount_findings",
    "state_changes",
    "undetermined_installs",
];

fn serialized_keys<T: serde::Serialize>(value: &T) -> BTreeSet<String> {
    serde_json::to_value(value)
        .expect("snapshot types serialize")
        .as_object()
        .expect("snapshot struct serializes as an object")
        .keys()
        .cloned()
        .collect()
}

fn expected_keys(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|k| (*k).to_string()).collect()
}

/// The snapshot format guard: schema 45 and the key sets of the package
/// and unit structs are pinned. Serde ignores unknown fields and
/// defaults missing ones, so a field added, renamed or removed with
/// `#[serde(default)]` passes every round-trip test; this one fails
/// instead. Every `skip_serializing_if` field is set to a non-default
/// value so it appears.
#[test]
fn schema_45_format_guard_pins_package_and_unit_keys() {
    assert_eq!(SCHEMA_VERSION, 45);

    let package = PackageEntry {
        acknowledged: true,
        repo_enabling_from: vec![RepoId::new("appstream")],
        repoless_annotation: "annotated".into(),
        repoless_cached: true,
        uploaded: true,
        cache_path: Some("/var/cache/dnf/x.rpm".into()),
        uploaded_version: Some("1.0-1".into()),
        ..Default::default()
    };
    assert_eq!(serialized_keys(&package), expected_keys(PACKAGE_ENTRY_KEYS));

    let rpm = RpmSection {
        packages_added: vec![package],
        baseline_suppressed: Some(vec!["bash".into()]),
        leaf_authority_hosts: Some(1),
        leaf_total_hosts: Some(1),
        installed_groups: Some(vec![InstalledGroup::default()]),
        ..Default::default()
    };
    assert_eq!(serialized_keys(&rpm), expected_keys(RPM_SECTION_KEYS));

    let units = UnitSection {
        enabled_on_any_host: vec![
            UnitName::try_from("httpd.service".to_string()).expect("a valid unit name"),
        ],
        ..Default::default()
    };
    assert_eq!(serialized_keys(&units), expected_keys(UNIT_SECTION_KEYS));
}

/// T26: `default_target` holds a `TargetUnit`, so a snapshot whose default
/// target names anything but a `.target` fails to load, naming the unit.
/// Control: the same record naming `graphical.target` loads, included.
#[test]
fn a_default_target_naming_a_socket_fails_to_load() {
    let with_target = |name: &str| {
        let mut payload: serde_json::Value = serde_json::from_str(&payload_with_state_change(
            subject("app.service", "vendor", Some("apppkg")),
            "enabled",
        ))
        .expect("the payload is JSON");
        payload["units"]["default_target"] = serde_json::json!({
            "target": subject(name, "vendor", Some("systemd")),
            "disposition": {"kind": "decided", "include": true, "edited": false},
            "aggregate": null,
        });
        payload.to_string()
    };

    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_target(
        "graphical.target",
    )))
    .expect("a target loads as the default target");
    let target = snap
        .units
        .expect("units present")
        .default_target
        .expect("a default target");
    assert_eq!(
        target.target.name().as_unit_name().as_str(),
        "graphical.target"
    );
    assert!(target.disposition.is_included());

    let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&with_target(
        "cockpit.socket",
    )))
    .expect_err("a socket is not a default target")
    .to_string();
    assert!(err.contains("cockpit.socket"), "{err}");
}

/// A schema-38 snapshot: its kernel section holds the host's command line
/// and no argument rows. The other production loaders' refusal tests read
/// the same fixture file with `include_str!`.
const SCHEMA_38_SNAPSHOT: &str = include_str!(
    "../../../testdata/fixtures/snapshot/schema-38-kernel-arguments-without-decisions.json"
);

/// Schema 38 is the last version whose kernel section records no argument
/// rows and no argument order. The version gate refuses it; at the
/// current version the same payload is a missing-field error, and with
/// the rows a scan now writes it loads.
#[test]
fn schema_38_is_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_38_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 38),
        other => panic!("expected UnsupportedVersion(38), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_38_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    match InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string())) {
        Err(SnapshotError::Json(e)) => assert!(e.to_string().contains("missing field"), "{e}"),
        other => panic!("expected a field error at the current version, got {other:?}"),
    }

    current["kernel_boot"]["argument_tallies"] = serde_json::json!([
        host_tally("hugepagesz", serde_json::json!(["1G", "2M"]), true),
        host_tally("hugepages", serde_json::json!(["4", "1500"]), true),
        host_tally("nosmt", serde_json::json!([null]), true),
    ]);
    current["kernel_boot"]["argument_order"] = serde_json::json!([
        "hugepagesz",
        "hugepages",
        "hugepagesz",
        "hugepages",
        "nosmt"
    ]);
    InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string()))
        .expect("the rows load at the current version");
}

/// A schema-41 aggregate: its local user holds the first host's password
/// hash and kept SSH key whole, as the users merge of that version wrote
/// it, with no record of the fields the hosts disagreed on. The other
/// production loaders' refusal tests read the same fixture file with
/// `include_str!`.
const SCHEMA_41_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-41-aggregate-users-first-host.json");

/// Schema 41 is the last version whose users merge took a fleet user's
/// password, shell, home, sudo flag and keys from the first host. Its
/// payload parses at the current version with the hash and key intact
/// and no disagreement recorded, so it would export one host's
/// credentials for every host without a notice; loading never reruns the
/// merge. The version gate is what refuses it.
#[test]
fn schema_41_is_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_41_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 41),
        other => panic!("expected UnsupportedVersion(41), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_41_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string()))
        .expect("the same payload loads at the current version");
    let users = loaded.users_groups.as_ref().expect("users");
    assert!(
        users.users[0]["password_hash"].is_string() && users.users[0]["ssh_keys"].is_array(),
        "the first host's credentials load intact"
    );
    assert!(
        inspectah_core::aggregate::notices::user_fields_differ(&loaded).is_empty(),
        "and no notice says the hosts disagreed"
    );
}

/// A schema-42 single host: the row of `alice`'s crontab records its path
/// alone. The other production loaders' refusal tests read the same
/// fixture file with `include_str!`.
const SCHEMA_42_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-42-crontab-path-only.json");

/// Schema 42 is the last version whose scan did not read a personal
/// crontab's text into the snapshot, so nothing in it can be carried.
/// Rewritten at the current version the row is refused too, and with the
/// text recorded it loads.
#[test]
fn schema_42_is_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_42_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 42),
        other => panic!("expected UnsupportedVersion(42), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_42_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    let load = |json: &serde_json::Value| {
        InspectionSnapshot::load(&crate::own_base::own_base_json(&json.to_string()))
    };
    match load(&current) {
        Err(SnapshotError::Crontab { path, rule }) => {
            assert_eq!(path, "var/spool/cron/alice");
            assert_eq!(rule, CrontabRule::Unrecorded);
        }
        other => panic!("expected the crontab check, got {other:?}"),
    }
    let row = &mut current["scheduled_tasks"]["cron_jobs"][0];
    row["crontab"] = serde_json::json!({"text": "@daily /usr/bin/true\n"});
    load(&current).expect("a row with its text loads");
}

/// A schema-43 single host with a certificate finding. The other
/// production loaders' refusal tests read the same fixture file with
/// `include_str!`.
const SCHEMA_43_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-43-certificate-finding.json");

/// Schema 43 is the last version with certificate findings, whose text the
/// scan had replaced. It is refused by version, with the message that says
/// what to do: at the current version the kind does not parse.
#[test]
fn schema_43_is_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_43_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 43),
        other => panic!("expected UnsupportedVersion(43), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_43_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    match InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string())) {
        Err(SnapshotError::Json(e)) => {
            assert!(
                e.to_string().contains("unknown variant `certificate`"),
                "{e}"
            );
        }
        other => panic!("expected a field error, got {other:?}"),
    }
}

/// A schema-44 single host whose one program is listed by a guess at its
/// language. The other production loaders' refusal tests read the same
/// fixture file with `include_str!`.
const SCHEMA_44_SNAPSHOT: &str = include_str!(
    "../../../testdata/fixtures/snapshot/schema-44-program-with-guessed-language.json"
);

/// Schema 44 is the last version that names a program by a guessed
/// language. It is refused by version: at the current version it loads,
/// under a method that no scan writes.
#[test]
fn schema_44_is_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_44_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 44),
        other => panic!("expected UnsupportedVersion(44), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_44_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string()))
        .expect("the same payload loads at the current version");
    let programs = loaded.non_rpm_software.expect("non-RPM software").items;
    assert_ne!(programs[0].method, inspectah_core::util::METHOD_ELF_BINARY);
}

/// A cron file under `/etc` that holds a personal crontab does not load,
/// and is not written.
#[test]
fn an_etc_cron_file_holds_no_personal_crontab() {
    let mut json: serde_json::Value = serde_json::from_str(SCHEMA_42_SNAPSHOT).unwrap();
    json["schema_version"] = SCHEMA_VERSION.into();
    json["scheduled_tasks"]["cron_jobs"] = serde_json::json!([
        {"path": "etc/cron.d/backup", "crontab": {"text": "x"}},
    ]);
    let json = crate::own_base::own_base_json(&json.to_string());
    assert!(matches!(
        InspectionSnapshot::load(&json),
        Err(SnapshotError::Crontab {
            rule: CrontabRule::NotPersonal,
            ..
        })
    ));
    let snap: InspectionSnapshot = serde_json::from_str(&json).unwrap();
    assert!(matches!(
        snap.to_validated_json(),
        Err(SnapshotError::Crontab { .. })
    ));
}

/// One host's tally of `value` on `web01`, observed and selected.
fn host_tally(name: &str, value: serde_json::Value, include: bool) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "disposition": {"kind": "decided", "include": include, "edited": false},
        "selected": {"kind": "observed", "value": value},
        "values": [{"value": value, "hosts": ["web01"]}],
    })
}

/// A current-version single host whose kernel section holds `tallies` and
/// `order`; `fleet` adds an aggregate's metadata.
fn kernel_payload(
    tallies: serde_json::Value,
    order: serde_json::Value,
    fleet: bool,
) -> serde_json::Value {
    let mut snap: serde_json::Value = serde_json::from_str(SCHEMA_38_SNAPSHOT).unwrap();
    snap["schema_version"] = SCHEMA_VERSION.into();
    snap["kernel_boot"]["argument_tallies"] = tallies;
    snap["kernel_boot"]["argument_order"] = order;
    if fleet {
        snap["aggregate_meta"] = serde_json::json!({
            "label": "fleet",
            "host_count": 2,
            "hostnames": ["web01", "web02"],
            "merged_at": "2026-12-14T00:00:00Z",
        });
    }
    snap
}

/// Each § 5.1 load check refuses a kernel section that breaks it, through
/// `load` and through `to_validated_json`, naming the argument and the
/// rule.
#[test]
fn kernel_argument_load_checks() {
    use inspectah_core::types::kernelboot::KernelArgumentRule as Rule;
    use serde_json::json;

    let good = host_tally("nosmt", json!([null]), true);
    let typed = |selected: serde_json::Value| {
        let mut t = host_tally("hugepages", json!(["4"]), true);
        t["selected"] = json!({"kind": "typed", "value": selected});
        t
    };
    let observed_other = {
        let mut t = host_tally("hugepages", json!(["4"]), true);
        t["selected"] = json!({"kind": "observed", "value": ["8"]});
        t
    };
    let two_values = {
        let mut t = host_tally("hugepages", json!(["4"]), true);
        t["values"] = json!([
            {"value": ["4"], "hosts": ["web01"]},
            {"value": ["8"], "hosts": ["web02"]},
        ]);
        t
    };
    let no_values = {
        let mut t = host_tally("hugepages", json!(["4"]), true);
        t["values"] = json!([]);
        t
    };
    let cases: Vec<(&str, serde_json::Value, serde_json::Value, bool, &str, Rule)> = vec![
        (
            "two names the kernel reads as one",
            json!([
                host_tally("opt-x", json!(["1"]), true),
                host_tally("opt_x", json!(["2"]), true)
            ]),
            json!(["opt-x", "opt_x"]),
            false,
            "opt_x",
            Rule::DuplicateName,
        ),
        (
            "no value",
            json!([no_values]),
            json!(["hugepages"]),
            false,
            "hugepages",
            Rule::NoValue,
        ),
        (
            "a value with no occurrence",
            json!([host_tally("hugepages", json!([]), true)]),
            json!(["hugepages"]),
            false,
            "hugepages",
            Rule::EmptyValue,
        ),
        (
            "two values on a single host",
            json!([two_values.clone()]),
            json!(["hugepages"]),
            false,
            "hugepages",
            Rule::SingleHostValues,
        ),
        (
            "an observed selection that is no value",
            json!([observed_other]),
            json!(["hugepages"]),
            false,
            "hugepages",
            Rule::ObservedNotListed,
        ),
        (
            "a typed selection that is a value",
            json!([typed(json!(["4"]))]),
            json!(["hugepages"]),
            false,
            "hugepages",
            Rule::TypedListed,
        ),
        (
            "a typed selection with no occurrence",
            json!([typed(json!([]))]),
            json!(["hugepages"]),
            false,
            "hugepages",
            Rule::EmptyValue,
        ),
        (
            "an included selection no spelling writes",
            json!([host_tally("opt", json!(["a\"b"]), true)]),
            json!(["opt"]),
            false,
            "opt",
            Rule::IncludedUnwritable,
        ),
        (
            "an order entry naming no argument",
            json!([good.clone()]),
            json!(["nosmt", "zed"]),
            false,
            "zed",
            Rule::OrderUnknown,
        ),
        (
            "an argument the order never names",
            json!([good.clone(), host_tally("zed", json!(["1"]), true)]),
            json!(["nosmt"]),
            false,
            "zed",
            Rule::OrderMissing,
        ),
    ];
    for (what, tallies, order, fleet, name, rule) in cases {
        let payload = kernel_payload(tallies, order, fleet).to_string();
        let check = |err: SnapshotError, via: &str| match err {
            SnapshotError::KernelArgument {
                name: got_name,
                rule: got_rule,
            } => {
                assert_eq!(got_name, name, "{what} via {via}");
                assert_eq!(got_rule, rule, "{what} via {via}");
            }
            other => panic!("{what} via {via}: expected a kernel argument refusal, got {other:?}"),
        };
        check(
            InspectionSnapshot::load(&crate::own_base::own_base_json(&payload)).expect_err(what),
            "load",
        );
        let parsed: InspectionSnapshot =
            serde_json::from_str(&crate::own_base::own_base_json(&payload)).expect(what);
        check(
            parsed.to_validated_json().expect_err(what),
            "to_validated_json",
        );
        let message = InspectionSnapshot::load(&crate::own_base::own_base_json(&payload))
            .unwrap_err()
            .to_string();
        assert!(message.contains(name), "{what}: {message}");
        assert!(message.contains(&rule.to_string()), "{what}: {message}");
    }

    // The same rows hold where they should: two values in a fleet, an
    // excluded unwritable selection, and a typed selection held by no host.
    let mut unwritable_excluded = host_tally("opt", json!(["a\"b"]), false);
    unwritable_excluded["disposition"]["reason"] = json!({"kind": "unwritable_kernel_argument"});
    for (tallies, order, fleet) in [
        (json!([two_values]), json!(["hugepages"]), true),
        (json!([unwritable_excluded]), json!(["opt"]), false),
        (
            json!([typed(json!(["8", "1500"]))]),
            json!(["hugepages"]),
            false,
        ),
    ] {
        let payload = kernel_payload(tallies, order, fleet).to_string();
        InspectionSnapshot::load(&crate::own_base::own_base_json(&payload))
            .unwrap_or_else(|e| panic!("{payload}: {e}"));
    }
}

/// A valid snapshot's wire form does not change now that the base and
/// target are required fields: the gate B fixture, written with both,
/// loads with its `baseline` and `target_image` exactly as written, and
/// what it serializes to loads and serializes to the same JSON again.
/// The fixture predates some defaulted fields elsewhere, so the whole
/// document is compared after one load, not against the file.
#[test]
fn a_valid_snapshot_round_trips_unchanged() {
    const GATE_B: &str = include_str!("../../../testdata/fixtures/gate-b/rhel10-single.json");
    let written: serde_json::Value = serde_json::from_str(GATE_B).unwrap();
    let loaded = InspectionSnapshot::load(GATE_B).expect("the fixture loads");
    let once = serde_json::to_value(&loaded).unwrap();
    for field in ["baseline", "target_image"] {
        assert_eq!(once[field], written[field], "{field}");
    }
    let reloaded = InspectionSnapshot::load(&once.to_string()).expect("the output loads");
    assert_eq!(serde_json::to_value(&reloaded).unwrap(), once);
}

/// Every map in a snapshot serializes its keys in sorted order, so the
/// same scan writes the same bytes in every process. A hash-ordered map
/// writes them in a per-instance random order; with eight keys, a sorted
/// order by chance is one in 40,320 per map. Each map's keys carry their
/// own prefix, so one serialization of the whole snapshot shows each
/// map's order.
#[test]
fn snapshot_maps_serialize_in_sorted_key_order() {
    use inspectah_core::baseline::BaselinePackageEntry;
    use inspectah_core::test_support::{test_base, test_target};
    use inspectah_core::types::aggregate::RepoSourceEntry;
    use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
    use inspectah_core::types::warnings::Warning;

    // Written in reverse, so insertion order is not sorted order either.
    const SUFFIXES: [&str; 8] = ["h", "g", "f", "e", "d", "c", "b", "a"];
    let keys = |prefix: &str| -> Vec<String> {
        SUFFIXES.iter().map(|s| format!("{prefix}_{s}")).collect()
    };

    let mut snap = InspectionSnapshot::compared_with(test_target(), test_base());
    snap.meta = keys("meta")
        .into_iter()
        .map(|k| (k, serde_json::json!(1)))
        .collect();
    snap.warnings = vec![Warning {
        inspector: "test".into(),
        message: "test".into(),
        severity: None,
        extra: keys("extra")
            .into_iter()
            .map(|k| (k, serde_json::json!(1)))
            .collect(),
    }];
    snap.rpm = Some(RpmSection {
        baseline_module_streams: Some(
            keys("stream")
                .into_iter()
                .map(|k| (k, "1".to_string()))
                .collect(),
        ),
        ..Default::default()
    });
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            manifest_files: keys("manifest")
                .into_iter()
                .map(|k| (k, String::new()))
                .collect(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.rpm_repo_conflicts = keys("conflict")
        .into_iter()
        .map(|k| {
            let entry = RepoSourceEntry {
                repo: "repo".into(),
                host_count: 1,
            };
            (k, vec![entry])
        })
        .collect();
    snap.baseline.packages = keys("package")
        .into_iter()
        .map(|k| {
            let entry = BaselinePackageEntry {
                name: k.clone(),
                epoch: None,
                version: "1".into(),
                release: "1".into(),
                arch: "x86_64".into(),
            };
            (k, entry)
        })
        .collect();

    // A string, not a `serde_json::Value`, whose own map sorts its keys
    // whatever the field's type.
    let text = serde_json::to_string(&snap).unwrap();
    for prefix in ["meta", "extra", "stream", "manifest", "conflict", "package"] {
        let mut sorted = keys(prefix);
        sorted.reverse();
        let positions: Vec<usize> = sorted
            .iter()
            .map(|k| {
                text.find(&format!("\"{k}\":"))
                    .unwrap_or_else(|| panic!("no key {k} in the snapshot"))
            })
            .collect();
        assert!(positions.is_sorted(), "{prefix} keys are not sorted");
    }
}
