//! Machine-state validation over the disposition (§ 7.1 rules 2, 3, 8 and
//! 10 of the aggregate contract convergence spec): the class-row
//! recognizer, checked against the serializer's own output.

use inspectah_core::defaults::reasons::{DefaultReason, LockReason};
use inspectah_core::machine_state::is_class_disposition;
use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION};
use inspectah_core::types::advisory::{ReportAdvisory, ReportAdvisoryType};
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::finding::Disposition;
use inspectah_core::types::machine_state::CarriableMember;

/// Rule 10: rule 2's three forms, serialized by serde, are class rows;
/// every other disposition is not. A renamed key fails here instead of
/// passing every snapshot.
#[test]
fn class_recognizer_matches_serializer_output() {
    let member = CarriableMember::IscsiInitiatorName;
    let class = [
        Disposition::decided(false, Some(DefaultReason::MachineState { member })),
        Disposition::decided(true, Some(DefaultReason::MachineState { member })).with_edit(true),
        Disposition::decided(false, Some(DefaultReason::MachineStateVaries { member })),
        Disposition::Locked {
            reason: LockReason::MachineIdentity { member },
        },
    ];
    for d in &class {
        let value = serde_json::to_value(d).unwrap();
        assert!(is_class_disposition(&value), "{value}");
    }
    let other = [
        Disposition::included(),
        Disposition::excluded(),
        Disposition::decided(false, Some(DefaultReason::NotOnEveryHost)),
        Disposition::Locked {
            reason: LockReason::InspectahOwnRepo,
        },
        Disposition::Locked {
            reason: LockReason::IncompatibleService,
        },
        Disposition::Locked {
            reason: LockReason::InstallerPlatform,
        },
        Disposition::Informational { advisory: None },
        Disposition::Informational {
            advisory: Some(ReportAdvisory {
                advisory_type: ReportAdvisoryType::Modernization,
                rationale: "r".into(),
            }),
        },
    ];
    for d in &other {
        let value = serde_json::to_value(d).unwrap();
        assert!(!is_class_disposition(&value), "{value}");
    }
    // The old wire name is no longer a class row.
    assert!(!is_class_disposition(&serde_json::json!({
        "kind": "machine_state", "member": "iscsi_initiator_name", "include": true
    })));
}

/// An included machine-state row as an operator edit leaves it: written
/// through the validated writer and loaded again, it keeps its member and
/// passes rule 2. refine's loader has the same check in
/// `serde_test::included_machine_state_row_round_trips_with_member`.
#[test]
fn included_machine_state_row_round_trips_with_member() {
    let snap = included_machine_state_snapshot();
    let json = snap.to_validated_json().expect("rule 2 passes at write");
    let loaded = InspectionSnapshot::load(&json).expect("rule 2 passes at load");
    let row = &loaded.config.as_ref().unwrap().files[0];
    assert_eq!(
        row.disposition,
        snap.config.as_ref().unwrap().files[0].disposition
    );
    assert_eq!(
        row.disposition.machine_state_member(),
        Some(CarriableMember::IscsiInitiatorName)
    );
    assert!(row.disposition.is_included());
}

fn included_machine_state_snapshot() -> InspectionSnapshot {
    InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        config: Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/iscsi/initiatorname.iscsi".into(),
                content: "InitiatorName=iqn.1994-05.com.redhat:host\n".into(),
                disposition: Disposition::decided(
                    false,
                    Some(DefaultReason::MachineState {
                        member: CarriableMember::IscsiInitiatorName,
                    }),
                )
                .with_edit(true),
                ..Default::default()
            }],
        }),
        ..Default::default()
    }
}
