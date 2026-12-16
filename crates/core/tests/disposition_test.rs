//! The disposition and its bucket (§ 3.2 and § 3.3 of the aggregate
//! contract convergence spec): serde, the helpers and the bucket function.

use inspectah_core::defaults::reasons::{
    DefaultReason, LockReason, NeedsReviewCause, OwnerHold, RepoOwnershipCause,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::{ReportAdvisory, ReportAdvisoryType};
use inspectah_core::types::finding::{Bucket, Disposition, bucket};
use inspectah_core::types::machine_state::CarriableMember;

/// The disposition fixture the Rust and TypeScript bucket functions both
/// read, so the two cannot disagree on any variant.
const BUCKETS_FIXTURE: &str =
    include_str!("../../web/ui/src/__tests__/fixtures/contract/disposition-buckets.json");

/// One value of every `DefaultReason` variant.
fn every_default_reason() -> Vec<DefaultReason> {
    vec![
        DefaultReason::MachineState {
            member: CarriableMember::Hostname,
        },
        DefaultReason::MachineStateVaries {
            member: CarriableMember::Syspurpose,
        },
        DefaultReason::RuntimeUpdater,
        DefaultReason::RemovedPackageLeftover {
            package: "httpd.x86_64".into(),
        },
        DefaultReason::LowConfidence,
        DefaultReason::InstallerDefault,
        DefaultReason::UnknownProvenance,
        DefaultReason::NeedsReview {
            cause: NeedsReviewCause::LocalInstall,
        },
        DefaultReason::NeedsReview {
            cause: NeedsReviewCause::NoRepoSource,
        },
        DefaultReason::NeedsReview {
            cause: NeedsReviewCause::VersionDowngrade,
        },
        DefaultReason::NeedsReview {
            cause: NeedsReviewCause::NoBaseline,
        },
        DefaultReason::InstalledWith {
            parents: vec!["httpd.x86_64".into(), "php.x86_64".into()],
        },
        DefaultReason::NotNeeded,
        DefaultReason::UnitOwnerHeld {
            hold: OwnerHold::DisabledRepo,
        },
        DefaultReason::UnitOwnerHeld {
            hold: OwnerHold::NoRepo,
        },
        DefaultReason::UnitOwnerHeld {
            hold: OwnerHold::Unresolved,
        },
        DefaultReason::UnitOwnerHeld {
            hold: OwnerHold::RepoExcluded,
        },
        DefaultReason::NotOnEveryHost,
        DefaultReason::PerHostContent,
        DefaultReason::NotIncludedOnEveryHost,
        DefaultReason::UnitNotInImage {
            package: Some("chrony.x86_64".into()),
        },
        DefaultReason::StockTunedProfile,
        DefaultReason::ValueDiffersAcrossHosts,
        DefaultReason::EntryKindsDiffer,
        DefaultReason::RepoOwnership {
            cause: RepoOwnershipCause::Unnamed,
        },
        DefaultReason::RepoOwnership {
            cause: RepoOwnershipCause::DefaultRepo,
        },
        DefaultReason::RepoOwnership {
            cause: RepoOwnershipCause::RejectedKey,
        },
        DefaultReason::RepoOwnership {
            cause: RepoOwnershipCause::BaseImageKey,
        },
        DefaultReason::CronJobExcluded {
            cron_job: "logrotate".into(),
        },
    ]
}

/// One value of every `LockReason` variant.
fn every_lock_reason() -> Vec<LockReason> {
    vec![
        LockReason::IncompatibleService,
        LockReason::InspectahOwnRepo,
        LockReason::InstallerPlatform,
        LockReason::MachineIdentity {
            member: CarriableMember::NvmeHostId,
        },
    ]
}

/// Every disposition form: each reason, with and without, `edited` both
/// ways, each lock reason, and each report advisory type.
fn every_disposition() -> Vec<Disposition> {
    let mut out = Vec::new();
    let reasons = std::iter::once(None).chain(every_default_reason().into_iter().map(Some));
    for reason in reasons {
        for include in [true, false] {
            for edited in [true, false] {
                out.push(Disposition::Decided {
                    include,
                    reason: reason.clone(),
                    edited,
                });
            }
        }
    }
    out.extend(
        every_lock_reason()
            .into_iter()
            .map(|reason| Disposition::Locked { reason }),
    );
    out.push(Disposition::Informational { advisory: None });
    for advisory_type in [
        ReportAdvisoryType::UnbackedVarDir,
        ReportAdvisoryType::CrossTreeSymlink,
        ReportAdvisoryType::Modernization,
        ReportAdvisoryType::ContentNotCaptured,
    ] {
        out.push(Disposition::Informational {
            advisory: Some(ReportAdvisory {
                advisory_type,
                rationale: "stored text".into(),
            }),
        });
    }
    out
}

#[test]
fn disposition_serde_round_trip() {
    for d in every_disposition() {
        let json = serde_json::to_string(&d).expect("a disposition serializes");
        let back: Disposition = serde_json::from_str(&json)
            .unwrap_or_else(|e| panic!("{json} does not load back: {e}"));
        assert_eq!(back, d, "{json}");
    }
}

#[test]
fn disposition_wire_form() {
    // (value, its exact JSON)
    let cases: Vec<(Disposition, &str)> = vec![
        (
            Disposition::included(),
            r#"{"kind":"decided","include":true,"edited":false}"#,
        ),
        (
            Disposition::decided(
                false,
                Some(DefaultReason::MachineState {
                    member: CarriableMember::Hostname,
                }),
            ),
            r#"{"kind":"decided","include":false,"reason":{"kind":"machine_state","member":"hostname"},"edited":false}"#,
        ),
        (
            Disposition::Locked {
                reason: LockReason::MachineIdentity {
                    member: CarriableMember::SaltMinionId,
                },
            },
            r#"{"kind":"locked","reason":{"kind":"machine_identity","member":"salt_minion_id"}}"#,
        ),
        (
            Disposition::Informational { advisory: None },
            r#"{"kind":"informational"}"#,
        ),
        (
            Disposition::Informational {
                advisory: Some(ReportAdvisory {
                    advisory_type: ReportAdvisoryType::CrossTreeSymlink,
                    rationale: "r".into(),
                }),
            },
            r#"{"kind":"informational","advisory":{"advisory_type":"cross_tree_symlink","rationale":"r"}}"#,
        ),
    ];
    for (d, want) in cases {
        assert_eq!(serde_json::to_string(&d).unwrap(), want);
    }
    // `edited` defaults to false when absent.
    let loaded: Disposition =
        serde_json::from_str(r#"{"kind":"decided","include":true}"#).expect("edited has a default");
    assert_eq!(loaded, Disposition::included());
}

#[test]
fn locked_with_include_is_refused_by_serde() {
    let json = r#"{"kind":"locked","include":true,"reason":{"kind":"incompatible_service"}}"#;
    assert!(serde_json::from_str::<Disposition>(json).is_err());
}

#[test]
fn decided_with_advisory_is_refused_by_serde() {
    let json = r#"{"kind":"decided","include":false,"edited":false,"advisory":{"advisory_type":"modernization","rationale":"r"}}"#;
    assert!(serde_json::from_str::<Disposition>(json).is_err());
}

#[test]
fn a_credential_cannot_be_a_reason() {
    for json in [
        r#"{"kind":"decided","include":true,"reason":{"kind":"machine_state","member":"kerberos_keytab"}}"#,
        r#"{"kind":"locked","reason":{"kind":"machine_identity","member":"ssh_host_key"}}"#,
    ] {
        assert!(serde_json::from_str::<Disposition>(json).is_err(), "{json}");
    }
}

#[test]
fn helper_table() {
    let reason = Some(DefaultReason::NotNeeded);
    let locked = Disposition::Locked {
        reason: LockReason::InstallerPlatform,
    };
    let informational = Disposition::Informational { advisory: None };
    // (case, got, want)
    let cases: Vec<(&str, Disposition, Disposition)> = vec![
        (
            "included()",
            Disposition::included(),
            Disposition::Decided {
                include: true,
                reason: None,
                edited: false,
            },
        ),
        (
            "excluded()",
            Disposition::excluded(),
            Disposition::Decided {
                include: false,
                reason: None,
                edited: false,
            },
        ),
        (
            "from_bool(true)",
            Disposition::from_bool(true),
            Disposition::included(),
        ),
        (
            "from_bool(false)",
            Disposition::from_bool(false),
            Disposition::excluded(),
        ),
        (
            "decided keeps the reason",
            Disposition::decided(false, reason.clone()),
            Disposition::Decided {
                include: false,
                reason: reason.clone(),
                edited: false,
            },
        ),
        (
            "with_edit keeps the reason and sets edited",
            Disposition::decided(false, reason.clone()).with_edit(true),
            Disposition::Decided {
                include: true,
                reason: reason.clone(),
                edited: true,
            },
        ),
        (
            "with_edit to the same include still sets edited",
            Disposition::excluded().with_edit(false),
            Disposition::Decided {
                include: false,
                reason: None,
                edited: true,
            },
        ),
        (
            "with_edit on Locked is unchanged",
            locked.with_edit(true),
            locked.clone(),
        ),
        (
            "with_edit on Informational is unchanged",
            informational.with_edit(true),
            informational.clone(),
        ),
    ];
    for (case, got, want) in cases {
        assert_eq!(got, want, "{case}");
    }

    assert!(Disposition::included().is_included());
    assert!(!Disposition::excluded().is_included());
    assert!(!locked.is_included());
    assert!(!informational.is_included());
}

#[test]
fn level_per_disposition() {
    use inspectah_core::types::machine_state::OverrideLevel;
    let ms = |member| {
        Disposition::decided(false, Some(DefaultReason::MachineState { member })).with_edit(true)
    };
    // (case, disposition, level)
    let cases: Vec<(&str, Disposition, OverrideLevel)> = vec![
        ("no reason", Disposition::excluded(), OverrideLevel::Plain),
        (
            "plain reason",
            Disposition::decided(false, Some(DefaultReason::NotNeeded)),
            OverrideLevel::Plain,
        ),
        (
            "unknown provenance",
            Disposition::decided(false, Some(DefaultReason::UnknownProvenance)),
            OverrideLevel::Warn,
        ),
        (
            "value differs across hosts",
            Disposition::decided(false, Some(DefaultReason::ValueDiffersAcrossHosts)),
            OverrideLevel::Warn,
        ),
        (
            "machine state varies",
            Disposition::decided(
                false,
                Some(DefaultReason::MachineStateVaries {
                    member: CarriableMember::Syspurpose,
                }),
            ),
            OverrideLevel::Warn,
        ),
        (
            "machine state at the member's warn level",
            ms(CarriableMember::IscsiInitiatorName),
            OverrideLevel::Warn,
        ),
        (
            "machine state at the member's plain level",
            ms(CarriableMember::Hostname),
            OverrideLevel::Plain,
        ),
        (
            "locked",
            Disposition::Locked {
                reason: LockReason::IncompatibleService,
            },
            OverrideLevel::Locked,
        ),
        (
            "informational",
            Disposition::Informational { advisory: None },
            OverrideLevel::Locked,
        ),
    ];
    for (case, d, want) in &cases {
        assert_eq!(d.level(false), *want, "{case}, single host");
    }
    // In a fleet a `machine_state` row on a member that names the machine
    // is at `warn` whatever the member's own level (decision 37); every
    // other row keeps its level.
    for member in CarriableMember::ALL.iter().copied() {
        let d = ms(member);
        let want = if member.names_machine() {
            OverrideLevel::Warn
        } else {
            member.override_level()
        };
        assert_eq!(d.level(true), want, "{member:?} in a fleet");
        assert_eq!(d.level(false), member.override_level(), "{member:?}");
    }
    for (case, d, want) in cases.into_iter().filter(|(_, d, _)| {
        !d.machine_state_member()
            .is_some_and(CarriableMember::names_machine)
    }) {
        assert_eq!(d.level(true), want, "{case}, fleet");
    }
    for d in every_disposition() {
        for fleet in [false, true] {
            assert_ne!(d.level(fleet), OverrideLevel::Never, "{d:?}");
        }
    }
}

/// Decision 49: which carriable members name the machine.
#[test]
fn names_machine_assignment() {
    use CarriableMember::*;
    let cases = [
        (Hostname, true),
        (IscsiInitiatorName, true),
        (SaltMinionId, true),
        (NvmeHostId, true),
        (IpaDefaultConf, true),
        (Syspurpose, false),
        (AuthselectSwitchable, false),
        (GrubTuned, false),
    ];
    assert_eq!(cases.len(), CarriableMember::ALL.len());
    for (member, names) in cases {
        assert_eq!(member.names_machine(), names, "{member:?}");
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BucketCase {
    disposition: Disposition,
    bucket: Bucket,
}

#[test]
fn bucket_per_variant() {
    let cases: Vec<BucketCase> =
        serde_json::from_str(BUCKETS_FIXTURE).expect("the bucket fixture loads");
    assert!(!cases.is_empty());
    for case in &cases {
        assert_eq!(
            bucket(&case.disposition),
            case.bucket,
            "{:?}",
            case.disposition
        );
    }
    // The fixture holds every form the type has, so the TypeScript reader
    // of it sees each too.
    let has = |f: &dyn Fn(&Disposition) -> bool| cases.iter().any(|c| f(&c.disposition));
    assert!(has(&|d| matches!(
        d,
        Disposition::Decided {
            include: true,
            reason: None,
            ..
        }
    )));
    assert!(has(&|d| matches!(
        d,
        Disposition::Decided {
            include: false,
            reason: None,
            ..
        }
    )));
    assert!(has(&|d| matches!(
        d,
        Disposition::Decided {
            reason: Some(_),
            edited: true,
            ..
        }
    )));
    assert!(has(&|d| matches!(
        d,
        Disposition::Decided {
            reason: Some(_),
            edited: false,
            ..
        }
    )));
    for reason in every_lock_reason() {
        let want = Disposition::Locked { reason };
        assert!(cases.iter().any(|c| c.disposition == want), "{want:?}");
    }
    assert!(has(&|d| matches!(
        d,
        Disposition::Informational { advisory: None }
    )));
    assert!(has(&|d| matches!(
        d,
        Disposition::Informational { advisory: Some(_) }
    )));
    for bucket in [Bucket::Included, Bucket::Excluded, Bucket::Informational] {
        assert!(cases.iter().any(|c| c.bucket == bucket), "{bucket:?}");
    }
}

#[test]
fn carry_advisory_wire_form() {
    use inspectah_core::types::advisory::CarryAdvisory;
    // The catalog example of § 3.5.
    let tied = CarryAdvisory::TiedWinner {
        winner_hosts_list: vec!["web1".into()],
        winner_hosts: 1,
        total: 2,
        tied_count: 1,
    };
    let want = r#"{"key":"tied_winner","winner_hosts_list":["web1"],"winner_hosts":1,"total":2,"tied_count":1}"#;
    assert_eq!(serde_json::to_string(&tied).unwrap(), want);
    assert_eq!(serde_json::from_str::<CarryAdvisory>(want).unwrap(), tied);
    assert_eq!(
        serde_json::to_string(&CarryAdvisory::FullShadow).unwrap(),
        r#"{"key":"full_shadow"}"#
    );
    let unknown_field = r#"{"key":"minority_winner","winner_hosts":1,"total":3,"extra":0}"#;
    assert!(serde_json::from_str::<CarryAdvisory>(unknown_field).is_err());
}

/// A snapshot holding `row` as its one package, at the current version.
fn snapshot_with_package(row: serde_json::Value) -> String {
    serde_json::json!({
        "schema_version": inspectah_core::snapshot::SCHEMA_VERSION,
        "rpm": {"packages_added": [row]},
    })
    .to_string()
}

/// § 3.2 rule 8 through the loader: a locked row that says `include` is
/// refused, not read as locked.
#[test]
fn locked_with_include_is_refused() {
    let json = snapshot_with_package(serde_json::json!({
        "name": "grub2-tools", "arch": "x86_64",
        "disposition": {"kind": "locked", "include": true,
                        "reason": {"kind": "installer_platform"}},
    }));
    assert!(InspectionSnapshot::load(&crate::own_base::own_base_json(&json)).is_err());
}

/// § 3.2 rule 8 through the loader: a decided row with an advisory is
/// refused.
#[test]
fn decided_with_advisory_is_refused() {
    let json = snapshot_with_package(serde_json::json!({
        "name": "httpd", "arch": "x86_64",
        "disposition": {"kind": "decided", "include": true, "edited": false,
                        "advisory": {"advisory_type": "modernization", "rationale": "r"}},
    }));
    assert!(InspectionSnapshot::load(&crate::own_base::own_base_json(&json)).is_err());
}

/// § 3.2 rule 9: a row whose `disposition` is absent takes its field's
/// named default, with no reason and no edit.
#[test]
fn absent_disposition_takes_field_default() {
    let json = absent_dispositions_snapshot();
    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("the snapshot loads");
    assert_absent_dispositions_defaulted(&snap);
}

/// The payload `absent_disposition_takes_field_default` loads; refine's copy
/// of the test holds the same one.
fn absent_dispositions_snapshot() -> String {
    serde_json::json!({
        "schema_version": inspectah_core::snapshot::SCHEMA_VERSION,
        "rpm": {"packages_added": [{"name": "httpd", "arch": "x86_64"}]},
        "config": {"files": [{"path": "/etc/app.conf", "kind": "unowned", "category": "other", "content": "x\n"}]},
        "network": {"connections": [{"path": "/etc/NetworkManager/system-connections/eth0.nmconnection",
                                     "name": "eth0"}]},
        "kernel_boot": {"tuned_active": "my-profile", "argument_tallies": [], "argument_order": []},
    })
    .to_string()
}

/// What `absent_dispositions_snapshot` must load as.
fn assert_absent_dispositions_defaulted(snap: &InspectionSnapshot) {
    let rpm = snap.rpm.as_ref().expect("rpm");
    assert_eq!(rpm.packages_added[0].disposition, Disposition::included());
    let config = snap.config.as_ref().expect("config");
    assert_eq!(config.files[0].disposition, Disposition::included());
    let network = snap.network.as_ref().expect("network");
    assert_eq!(
        network.connections[0].disposition,
        Disposition::Informational { advisory: None }
    );
    let kb = snap.kernel_boot.as_ref().expect("kernel_boot");
    assert_eq!(kb.tuned_disposition, Disposition::excluded());
    for d in [
        &rpm.packages_added[0].disposition,
        &config.files[0].disposition,
        &kb.tuned_disposition,
    ] {
        assert!(
            matches!(
                d,
                Disposition::Decided {
                    reason: None,
                    edited: false,
                    ..
                }
            ),
            "{d:?}"
        );
    }
}

/// `kernel_boot.grub_defaults` is gone: a snapshot that still holds it is
/// refused as an unknown field, not read with the text dropped.
#[test]
fn grub_defaults_is_gone() {
    let json = serde_json::json!({
        "schema_version": inspectah_core::snapshot::SCHEMA_VERSION,
        "kernel_boot": {"cmdline": "quiet", "grub_defaults": "GRUB_TIMEOUT=5"},
    })
    .to_string();
    let err = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect_err("the field is refused");
    assert!(err.to_string().contains("grub_defaults"), "{err}");
}
