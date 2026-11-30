use inspectah_refine::types::{ItemId, RefinementOp, RepoProvenance, TriageReason};

#[test]
fn triage_reason_custom_serialization() {
    let reason = TriageReason::Custom("detail".to_string());
    let json = serde_json::to_string(&reason).unwrap();
    println!("Custom variant JSON: {}", json);
    assert!(json.contains("custom"));
}

#[test]
fn test_set_include_repo_op_roundtrip() {
    let op = RefinementOp::SetInclude {
        item_id: ItemId::Repo {
            path: "epel".into(),
        },
        include: false,
    };
    let json = serde_json::to_string(&op).unwrap();
    let parsed: RefinementOp = serde_json::from_str(&json).unwrap();
    assert_eq!(op, parsed);
}

#[test]
fn test_triage_reasons_roundtrip() {
    let reasons = vec![
        TriageReason::PackageBaselineMatch,
        TriageReason::PackageUserAdded,
        TriageReason::PackageVersionChanged,
        TriageReason::PackageProvenanceUnavailable,
        TriageReason::PackageNoRepoSource,
        TriageReason::ConfigDefault,
        TriageReason::ConfigBaselineMatch,
    ];
    for reason in &reasons {
        let json = serde_json::to_string(reason).unwrap();
        let parsed: TriageReason = serde_json::from_str(&json).unwrap();
        assert_eq!(*reason, parsed);
    }
}

#[test]
fn test_repo_provenance_roundtrip() {
    for prov in &[
        RepoProvenance::Verified,
        RepoProvenance::Incomplete,
        RepoProvenance::Unknown,
    ] {
        let json = serde_json::to_string(prov).unwrap();
        let parsed: RepoProvenance = serde_json::from_str(&json).unwrap();
        assert_eq!(*prov, parsed);
    }
}

/// A unit row's id is `{"kind":"Unit","key":{"unit":...}}` and survives a
/// round trip unchanged.
#[test]
fn item_id_unit_round_trips() {
    let wire = serde_json::json!({"kind": "Unit", "key": {"unit": "sshd.service"}});
    let id: ItemId = serde_json::from_value(wire.clone()).expect("a `Unit` id must deserialize");
    assert_eq!(serde_json::to_value(&id).unwrap(), wire);

    let op = RefinementOp::SetInclude {
        item_id: id,
        include: false,
    };
    let back: RefinementOp = serde_json::from_str(&serde_json::to_string(&op).unwrap()).unwrap();
    assert_eq!(op, back);
}

/// The old `Service` kind is refused with no alias, and the refusal names
/// it. The same key under the `Unit` kind is the positive control.
#[test]
fn item_id_service_kind_is_refused() {
    let err = serde_json::from_value::<ItemId>(
        serde_json::json!({"kind": "Service", "key": {"unit": "sshd.service"}}),
    )
    .expect_err("the `Service` kind must be refused");
    assert!(
        err.to_string().contains("`Service`"),
        "the refusal must name the refused kind, got: {err}"
    );

    serde_json::from_value::<ItemId>(
        serde_json::json!({"kind": "Unit", "key": {"unit": "sshd.service"}}),
    )
    .expect("the same key under the `Unit` kind must be accepted");
}

/// A unit name the unit type refuses is refused in an op too.
#[test]
fn item_id_unit_refuses_an_invalid_unit_name() {
    serde_json::from_value::<ItemId>(
        serde_json::json!({"kind": "Unit", "key": {"unit": "sshd.service"}}),
    )
    .expect("positive control: a valid unit name is accepted");
    let err = serde_json::from_value::<ItemId>(
        serde_json::json!({"kind": "Unit", "key": {"unit": "sshd.device"}}),
    )
    .expect_err("a unit name with no known type suffix must be refused");
    assert!(
        err.to_string().contains("sshd.device"),
        "the refusal must name the refused unit, got: {err}"
    );
}

/// § 11.1: `ItemId::SystemdTimer` is removed. A timer's description row
/// controls nothing, so a request or a saved op naming that kind is
/// refused when it is read, and the refusal names the kind. The same key
/// under the `GeneratedTimer` kind, a timer row that still has a control,
/// is the positive control.
#[test]
fn item_id_systemd_timer_kind_is_refused() {
    let err = serde_json::from_value::<RefinementOp>(serde_json::json!({
        "op": "SetInclude",
        "target": {
            "item_id": {"kind": "SystemdTimer", "key": {"name": "backup"}},
            "include": false
        }
    }))
    .expect_err("an op naming the `SystemdTimer` kind must be refused");
    assert!(
        err.to_string().contains("`SystemdTimer`"),
        "the refusal must name the refused kind, got: {err}"
    );

    serde_json::from_value::<RefinementOp>(serde_json::json!({
        "op": "SetInclude",
        "target": {
            "item_id": {"kind": "GeneratedTimer", "key": {"name": "backup"}},
            "include": false
        }
    }))
    .expect("the same key under the `GeneratedTimer` kind must be accepted");
}

/// The disposition wire format through refine's loader (§ 3.2 rules 8 and
/// 9 of the aggregate contract convergence spec). `InspectionSnapshot::load`
/// has the same tests in core's `disposition_test`.
mod disposition_through_load_for_refine {
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION};
    use inspectah_core::types::Disposition;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::machine_state::CarriableMember;
    use inspectah_refine::normalize::load_for_refine;

    fn snapshot_with_package(row: serde_json::Value) -> String {
        serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "rpm": {"packages_added": [row]},
        })
        .to_string()
    }

    #[test]
    fn locked_with_include_is_refused() {
        let json = snapshot_with_package(serde_json::json!({
            "name": "grub2-tools", "arch": "x86_64",
            "disposition": {"kind": "locked", "include": true,
                            "reason": {"kind": "installer_platform"}},
        }));
        assert!(load_for_refine(&json).is_err());
    }

    #[test]
    fn decided_with_advisory_is_refused() {
        let json = snapshot_with_package(serde_json::json!({
            "name": "httpd", "arch": "x86_64",
            "disposition": {"kind": "decided", "include": true, "edited": false,
                            "advisory": {"advisory_type": "modernization", "rationale": "r"}},
        }));
        assert!(load_for_refine(&json).is_err());
    }

    /// No patch: an absent disposition takes its field's named default.
    #[test]
    fn absent_disposition_takes_field_default() {
        let json = serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "rpm": {"packages_added": [{"name": "httpd", "arch": "x86_64"}]},
            "config": {"files": [{"path": "/etc/app.conf", "kind": "unowned", "category": "other", "content": "x\n"}]},
            "network": {"connections": [{"path": "/etc/NetworkManager/system-connections/eth0.nmconnection",
                                         "name": "eth0"}]},
            "kernel_boot": {"tuned_active": "my-profile"},
        })
        .to_string();
        let snap = load_for_refine(&json).expect("the snapshot loads");
        assert_eq!(
            snap.rpm.as_ref().unwrap().packages_added[0].disposition,
            Disposition::included()
        );
        assert_eq!(
            snap.config.as_ref().unwrap().files[0].disposition,
            Disposition::included()
        );
        assert_eq!(
            snap.network.as_ref().unwrap().connections[0].disposition,
            Disposition::Informational { advisory: None }
        );
        assert_eq!(
            snap.kernel_boot.as_ref().unwrap().tuned_disposition,
            Disposition::excluded()
        );
    }

    /// An included machine-state row keeps its member and passes rule 2
    /// when refine loads it.
    #[test]
    fn included_machine_state_row_round_trips_with_member() {
        let disposition = Disposition::decided(
            false,
            Some(DefaultReason::MachineState {
                member: CarriableMember::IscsiInitiatorName,
            }),
        )
        .with_edit(true);
        let snap = InspectionSnapshot {
            schema_version: SCHEMA_VERSION,
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: "/etc/iscsi/initiatorname.iscsi".into(),
                    content: "InitiatorName=iqn.1994-05.com.redhat:host\n".into(),
                    disposition: disposition.clone(),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };
        let json = snap.to_validated_json().expect("rule 2 passes at write");
        let loaded = load_for_refine(&json).expect("rule 2 passes at load");
        assert_eq!(loaded.config.unwrap().files[0].disposition, disposition);
    }

    /// inspectah's own COPR repo file, locked, as a config row and as a
    /// repo file row, each in a snapshot of its own (repo ownership never
    /// lets a config row at a path a repo file records be locked): refine
    /// loads each and the lock survives. Core's loader has the same check
    /// in `machine_state_validate_test::inspectah_own_repo_survives_validated_write_and_load`.
    #[test]
    fn inspectah_own_repo_survives_load_for_refine() {
        use inspectah_core::defaults::reasons::LockReason;
        use inspectah_core::types::rpm::{RepoFile, RpmSection};
        let path = "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:owner:inspectah.repo";
        let content = "[copr:copr.fedorainfracloud.org:owner:inspectah]\nname=inspectah\n";
        let lock = Disposition::Locked {
            reason: LockReason::InspectahOwnRepo,
        };
        let config = InspectionSnapshot {
            schema_version: SCHEMA_VERSION,
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: path.into(),
                    content: content.into(),
                    disposition: lock.clone(),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };
        let json = config.to_validated_json().expect("the writer accepts it");
        let loaded = load_for_refine(&json).expect("refine loads it");
        assert_eq!(loaded.config.unwrap().files[0].disposition, lock);

        let repo = InspectionSnapshot {
            schema_version: SCHEMA_VERSION,
            rpm: Some(RpmSection {
                repo_files: vec![RepoFile {
                    path: path.into(),
                    content: content.into(),
                    disposition: lock.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let json = repo.to_validated_json().expect("the writer accepts it");
        let loaded = load_for_refine(&json).expect("refine loads it");
        assert_eq!(loaded.rpm.unwrap().repo_files[0].disposition, lock);
    }
}
