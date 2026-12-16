//! Machine-state validation over the disposition (§ 7.1 of the aggregate
//! contract convergence spec): every single-host rule, 1 to 10, on the
//! new types, each refusing exactly what it refused before the
//! disposition change, and the class-row recognizer checked against the
//! serializer's own output.

use inspectah_core::defaults::reasons::{DefaultReason, LockReason};
use inspectah_core::machine_state::is_class_disposition;
use inspectah_core::repo_ownership::RepoOwnershipViolation;
use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION, SnapshotError};
use inspectah_core::types::advisory::{ReportAdvisory, ReportAdvisoryType};
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::finding::Disposition;
use inspectah_core::types::machine_state::{
    CarriableMember, MachineStateMember, WithheldConfigEntry, WithheldUnmanagedEntry,
};
use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};
use inspectah_core::types::rpm::{RepoFile, RpmSection};
use inspectah_core::types::subscription::{SubscriptionFile, SubscriptionSection};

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
    let json = crate::own_base::with_own_base(snap.clone())
        .to_validated_json()
        .expect("rule 2 passes at write");
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("rule 2 passes at load");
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

const ISCSI: &str = "/etc/iscsi/initiatorname.iscsi";
const ORDINARY: &str = "/etc/myapp/app.conf";
const MACHINE_ID: &str = "/etc/machine-id";
/// inspectah's own COPR repo file, as the collector names it.
const OWN_REPO: &str = "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:owner:inspectah.repo";
/// A whole-file private key, which `credential_content` refuses.
const PRIVATE_KEY: &str = "-----BEGIN PRIVATE KEY-----\nMII=\n-----END PRIVATE KEY-----\n";

fn iscsi_class(form: usize) -> Disposition {
    let member = CarriableMember::IscsiInitiatorName;
    match form {
        0 => Disposition::decided(false, Some(DefaultReason::MachineState { member })),
        1 => Disposition::decided(false, Some(DefaultReason::MachineStateVaries { member })),
        _ => Disposition::Locked {
            reason: LockReason::MachineIdentity { member },
        },
    }
}

fn config_row(path: &str, disposition: Disposition) -> ConfigFileEntry {
    ConfigFileEntry {
        path: path.into(),
        content: "value\n".into(),
        disposition,
        ..Default::default()
    }
}

fn repo_row(path: &str, disposition: Disposition) -> RepoFile {
    RepoFile {
        path: path.into(),
        content: "[repo]\nname=r\n".into(),
        disposition,
        ..Default::default()
    }
}

fn withheld_config(path: &str) -> WithheldConfigEntry {
    WithheldConfigEntry {
        path: path.into(),
        kind: ConfigFileKind::Unowned,
        package: None,
        member: MachineStateMember::PrivateKeyFile,
        mode: None,
        size: None,
        aggregate: None,
    }
}

fn withheld_unmanaged(path: &str) -> WithheldUnmanagedEntry {
    WithheldUnmanagedEntry {
        path: path.into(),
        member: MachineStateMember::PrivateKeyFile,
        mode: None,
        size: None,
        aggregate: None,
    }
}

fn subscription_file(path: &str, content: &str) -> SubscriptionFile {
    SubscriptionFile {
        path: path.into(),
        content: content.into(),
        size_bytes: content.len() as u64,
        cert_expiry: None,
    }
}

fn snapshot(
    files: Vec<ConfigFileEntry>,
    withheld: Vec<WithheldConfigEntry>,
    repo_files: Vec<RepoFile>,
) -> InspectionSnapshot {
    InspectionSnapshot {
        schema_version: SCHEMA_VERSION,
        config: Some(ConfigSection { files, withheld }),
        rpm: Some(RpmSection {
            repo_files,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn config_only(files: Vec<ConfigFileEntry>) -> InspectionSnapshot {
    snapshot(files, Vec::new(), Vec::new())
}

fn with_unmanaged(
    mut snap: InspectionSnapshot,
    items: &[&str],
    withheld: &[&str],
) -> InspectionSnapshot {
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items: items
            .iter()
            .map(|p| UnmanagedFile {
                path: (*p).into(),
                ..Default::default()
            })
            .collect(),
        withheld: withheld.iter().map(|p| withheld_unmanaged(p)).collect(),
        ..Default::default()
    });
    snap
}

fn with_subscription(
    mut snap: InspectionSnapshot,
    files: Vec<SubscriptionFile>,
) -> InspectionSnapshot {
    snap.subscription = Some(SubscriptionSection {
        entitlement_certs: files,
        ..Default::default()
    });
    snap.preserved_subscription = true;
    snap
}

/// What a case expects: accepted, or refused at `(path, section)` with a
/// reason containing the text.
enum Want {
    Accepted,
    Refused(&'static str, &'static str, &'static str),
}

/// Runs one case through the validated writer and through the loader,
/// which must agree.
fn check(rule: u8, name: &str, snap: &InspectionSnapshot, want: &Want) {
    let unchecked = serde_json::to_string(snap).unwrap();
    let results = [
        ("write", snap.to_validated_json().map(|_| ())),
        (
            "load",
            InspectionSnapshot::load(&crate::own_base::own_base_json(&unchecked)).map(|_| ()),
        ),
    ];
    for (through, result) in results {
        let label = format!("rule {rule}, {name}, through {through}");
        match (want, result) {
            (Want::Accepted, Ok(())) => {}
            (Want::Accepted, Err(e)) => panic!("{label}: refused: {e:?}"),
            (Want::Refused(..), Ok(())) => panic!("{label}: accepted"),
            (
                Want::Refused(path, section, why),
                Err(SnapshotError::MachineState {
                    path: got_path,
                    section: got_section,
                    why: got_why,
                }),
            ) => {
                assert_eq!(
                    (got_path.as_str(), got_section.as_str()),
                    (*path, *section),
                    "{label}: {got_why}"
                );
                assert!(got_why.contains(why), "{label}: {got_why}");
            }
            (Want::Refused(..), Err(e)) => panic!("{label}: refused by another check: {e:?}"),
        }
    }
}

/// § 7.1 rules 1 to 9 on a single host. Each rule has the cases it
/// refuses and the nearest cases it accepts, so a restatement that
/// widened or narrowed a rule fails here. Rule 10 is
/// `class_recognizer_matches_serializer_output`.
#[test]
fn validate_rules_single_host() {
    use Want::{Accepted, Refused};
    let mut cases: Vec<(u8, &str, InspectionSnapshot, Want)> = Vec::new();

    // Rule 1: a config row at a withheld rule's path, whatever its
    // disposition, compared after normalizing the path.
    for (name, path, disposition) in [
        ("excluded", MACHINE_ID, Disposition::excluded()),
        ("informational", MACHINE_ID, Disposition::informational()),
        (
            "unnormalized path",
            "/etc//machine-id",
            Disposition::excluded(),
        ),
    ] {
        cases.push((
            1,
            name,
            config_only(vec![config_row(path, disposition)]),
            Refused(
                path,
                "config.files",
                "machine_id file is never held with content",
            ),
        ));
    }
    cases.push((
        1,
        "ordinary path",
        config_only(vec![config_row(ORDINARY, Disposition::included())]),
        Accepted,
    ));

    // Rule 2: a config row at a carriable path is one of the three class
    // forms naming that path's member; anything else is refused, another
    // lock included.
    for form in 0..3 {
        cases.push((
            2,
            "class form",
            config_only(vec![config_row(ISCSI, iscsi_class(form))]),
            Accepted,
        ));
    }
    cases.push((
        2,
        "included class row, edited",
        config_only(vec![config_row(
            ISCSI,
            Disposition::decided(
                true,
                Some(DefaultReason::MachineState {
                    member: CarriableMember::IscsiInitiatorName,
                }),
            )
            .with_edit(true),
        )]),
        Accepted,
    ));
    let not_class = [
        ("included", Disposition::included()),
        ("excluded", Disposition::excluded()),
        (
            "another reason",
            Disposition::decided(false, Some(DefaultReason::NotOnEveryHost)),
        ),
        (
            "another member",
            Disposition::decided(
                false,
                Some(DefaultReason::MachineState {
                    member: CarriableMember::Hostname,
                }),
            ),
        ),
        (
            "another member's lock",
            Disposition::Locked {
                reason: LockReason::MachineIdentity {
                    member: CarriableMember::Hostname,
                },
            },
        ),
        (
            "inspectah_own_repo lock",
            Disposition::Locked {
                reason: LockReason::InspectahOwnRepo,
            },
        ),
        (
            "incompatible_service lock",
            Disposition::Locked {
                reason: LockReason::IncompatibleService,
            },
        ),
        ("informational", Disposition::informational()),
    ];
    for (name, disposition) in not_class {
        cases.push((
            2,
            name,
            config_only(vec![config_row(ISCSI, disposition)]),
            Refused(
                ISCSI,
                "config.files",
                "iscsi_initiator_name file must be a machine_state entry",
            ),
        ));
    }

    // Rule 3: a class row at a path no carriable rule names.
    for form in 0..3 {
        cases.push((
            3,
            "class form at an ordinary path",
            config_only(vec![config_row(ORDINARY, iscsi_class(form))]),
            Refused(
                ORDINARY,
                "config.files",
                "machine_state iscsi_initiator_name entry at another path",
            ),
        ));
    }
    cases.push((
        3,
        "a lock that is not rule 2's at an ordinary path",
        config_only(vec![config_row(
            ORDINARY,
            Disposition::Locked {
                reason: LockReason::InspectahOwnRepo,
            },
        )]),
        Accepted,
    ));

    // Rule 4: no path is both a config row and withheld, nor withheld twice.
    cases.push((
        4,
        "config row and withheld",
        snapshot(
            vec![config_row(ORDINARY, Disposition::included())],
            vec![withheld_config(ORDINARY)],
            Vec::new(),
        ),
        Refused(ORDINARY, "config", "both withheld and a config entry"),
    ));
    cases.push((
        4,
        "withheld twice",
        snapshot(
            Vec::new(),
            vec![
                withheld_config(ORDINARY),
                withheld_config("/etc//myapp/app.conf"),
            ],
            Vec::new(),
        ),
        Refused("/etc//myapp/app.conf", "config.withheld", "listed twice"),
    ));
    cases.push((
        4,
        "withheld once",
        snapshot(Vec::new(), vec![withheld_config(ORDINARY)], Vec::new()),
        Accepted,
    ));

    // Rule 5: an unmanaged withheld path is in no item and listed once.
    cases.push((
        5,
        "item and withheld",
        with_unmanaged(
            config_only(Vec::new()),
            &["/opt/app/key"],
            &["/opt/app/key"],
        ),
        Refused(
            "/opt/app/key",
            "unmanaged_files",
            "both withheld and an item",
        ),
    ));
    cases.push((
        5,
        "withheld twice",
        with_unmanaged(
            config_only(Vec::new()),
            &[],
            &["/opt/app/key", "/opt/app/./key"],
        ),
        Refused("/opt/app/./key", "unmanaged_files.withheld", "listed twice"),
    ));
    cases.push((
        5,
        "withheld once beside another item",
        with_unmanaged(
            config_only(Vec::new()),
            &["/opt/app/bin"],
            &["/opt/app/key"],
        ),
        Accepted,
    ));

    // Rule 6: no string anywhere is a credential, whatever the row's
    // disposition.
    let mut key_config = config_row(ORDINARY, Disposition::excluded());
    key_config.content = PRIVATE_KEY.into();
    cases.push((
        6,
        "excluded config row",
        config_only(vec![key_config]),
        Refused(ORDINARY, "config", "holds a credential (private_key_file)"),
    ));
    let mut key_repo = repo_row("/etc/yum.repos.d/r.repo", Disposition::informational());
    key_repo.content = PRIVATE_KEY.into();
    cases.push((
        6,
        "informational repo file",
        snapshot(Vec::new(), Vec::new(), vec![key_repo]),
        Refused(
            "/etc/yum.repos.d/r.repo",
            "rpm",
            "holds a credential (private_key_file)",
        ),
    ));
    let mut embedded = config_row(ORDINARY, Disposition::included());
    embedded.content = format!("listen = 443\n{PRIVATE_KEY}");
    cases.push((
        6,
        "a key inside a larger file",
        config_only(vec![embedded]),
        Accepted,
    ));

    // Rule 7: no file row in any section at a withheld path.
    cases.push((
        7,
        "withheld rule's path",
        snapshot(
            Vec::new(),
            Vec::new(),
            vec![repo_row(MACHINE_ID, Disposition::excluded())],
        ),
        Refused(
            MACHINE_ID,
            "rpm",
            "a file row at a withheld machine-state path",
        ),
    ));
    cases.push((
        7,
        "config.withheld path",
        snapshot(
            Vec::new(),
            vec![withheld_config(ORDINARY)],
            vec![repo_row(ORDINARY, Disposition::excluded())],
        ),
        Refused(
            ORDINARY,
            "rpm",
            "a file row at a withheld machine-state path",
        ),
    ));
    cases.push((
        7,
        "unmanaged_files.withheld path",
        with_unmanaged(
            snapshot(
                Vec::new(),
                Vec::new(),
                vec![repo_row("/opt/app/key", Disposition::excluded())],
            ),
            &[],
            &["/opt/app/key"],
        ),
        Refused(
            "/opt/app/key",
            "rpm",
            "a file row at a withheld machine-state path",
        ),
    ));

    // Rule 8: a path holding a class row has exactly one file row, that
    // class row.
    cases.push((
        8,
        "class row and a repo file row",
        snapshot(
            vec![config_row(ISCSI, iscsi_class(0))],
            Vec::new(),
            vec![repo_row(ISCSI, Disposition::excluded())],
        ),
        Refused(
            ISCSI,
            "config",
            "a machine-state path held by a row other than its own entry",
        ),
    ));
    cases.push((
        8,
        "two class rows",
        config_only(vec![
            config_row(ISCSI, iscsi_class(0)),
            config_row(ISCSI, iscsi_class(2)),
        ]),
        Refused(
            ISCSI,
            "config",
            "a machine-state path held by a row other than its own entry",
        ),
    ));
    cases.push((
        8,
        "class row and an unnormalized copy",
        config_only(vec![
            config_row(ISCSI, iscsi_class(1)),
            config_row("/etc/./iscsi/initiatorname.iscsi", iscsi_class(1)),
        ]),
        Refused(
            ISCSI,
            "config",
            "a machine-state path held by a row other than its own entry",
        ),
    ));

    // Rule 9: rules 6, 7 and 8 skip the subscription section.
    let subscription = with_subscription(
        config_only(vec![config_row(ISCSI, iscsi_class(0))]),
        vec![
            subscription_file("/etc/pki/entitlement/1-key.pem", PRIVATE_KEY),
            subscription_file(MACHINE_ID, "0123\n"),
            subscription_file(ISCSI, "InitiatorName=x\n"),
        ],
    );
    cases.push((
        9,
        "key, withheld path and class path",
        subscription,
        Accepted,
    ));

    for (rule, name, snap, want) in &cases {
        check(*rule, name, snap, want);
    }
}

/// inspectah's own COPR repo file, locked, as a config row and as a repo
/// file row at one path: written by the validated writer and loaded
/// again, both rows keep the lock. Rules 2, 3 and 8 never reach the lock,
/// and the repo ownership check allows exactly this pair. refine's loader
/// has the same check in
/// `serde_test::inspectah_own_repo_survives_load_for_refine`.
#[test]
fn inspectah_own_repo_survives_validated_write_and_load() {
    let lock = Disposition::Locked {
        reason: LockReason::InspectahOwnRepo,
    };
    let snap = snapshot(
        vec![config_row(OWN_REPO, lock.clone())],
        Vec::new(),
        vec![repo_row(OWN_REPO, lock.clone())],
    );
    let json = crate::own_base::with_own_base(snap.clone())
        .to_validated_json()
        .expect("the writer accepts it");
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("the loader accepts it");
    assert_eq!(loaded.config.as_ref().unwrap().files[0].disposition, lock);
    assert_eq!(loaded.rpm.as_ref().unwrap().repo_files[0].disposition, lock);
}

/// The same two-row layout is still refused for any other pair: another
/// repo file with the same lock, inspectah's own file with only one row
/// locked, or another repo file with ordinary dispositions.
#[test]
fn other_repo_file_as_config_and_repo_rows_is_refused() {
    let lock = Disposition::Locked {
        reason: LockReason::InspectahOwnRepo,
    };
    let other = "/etc/yum.repos.d/epel.repo";
    let cases = [
        (
            "another file, both locked",
            other,
            lock.clone(),
            lock.clone(),
        ),
        (
            "another file, ordinary rows",
            other,
            Disposition::included(),
            Disposition::included(),
        ),
        (
            "own file, repo row not locked",
            OWN_REPO,
            lock.clone(),
            Disposition::excluded(),
        ),
        (
            "own file, config row not locked",
            OWN_REPO,
            Disposition::included(),
            lock.clone(),
        ),
    ];
    for (name, path, config, repo) in cases {
        let snap = snapshot(
            vec![config_row(path, config)],
            Vec::new(),
            vec![repo_row(path, repo)],
        );
        let json = serde_json::to_string(&snap).unwrap();
        match InspectionSnapshot::load(&crate::own_base::own_base_json(&json)) {
            Err(SnapshotError::RepoOwnership(RepoOwnershipViolation::UnshadowedConfig {
                path: got,
            })) => assert_eq!(got, path, "{name}"),
            other => panic!("{name}: {other:?}"),
        }
    }
}

/// A preserved subscription holding an entitlement certificate and its
/// key passes the writer and the loader, and loads unchanged.
#[test]
fn preserved_subscription_survives_validation() {
    let snap = with_subscription(
        config_only(Vec::new()),
        vec![
            subscription_file(
                "/etc/pki/entitlement/1.pem",
                "-----BEGIN CERTIFICATE-----\nMII=\n-----END CERTIFICATE-----\n",
            ),
            subscription_file("/etc/pki/entitlement/1-key.pem", PRIVATE_KEY),
        ],
    );
    let json = crate::own_base::with_own_base(snap.clone())
        .to_validated_json()
        .expect("the writer accepts it");
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("the loader accepts it");
    assert!(loaded.preserved_subscription);
    assert_eq!(loaded.subscription, snap.subscription);
}

/// `snap` as a two-host fleet's aggregate.
fn as_fleet(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
        label: "fleet".into(),
        host_count: 2,
        hostnames: vec!["a".into(), "b".into()],
        merged_at: String::new(),
        baseline_provisional: false,
        section_host_counts: Default::default(),
        hosts: Vec::new(),
    });
    snap
}

/// One fleet variant row at [`ISCSI`].
fn variant(
    content: &str,
    disposition: Disposition,
    selection: inspectah_core::types::aggregate::VariantSelection,
) -> ConfigFileEntry {
    ConfigFileEntry {
        content: content.into(),
        variant_selection: selection,
        ..config_row(ISCSI, disposition)
    }
}

/// § 7.1 rules 8, 11, 12 and 13 on a fleet: a carriable path holds one
/// class row per variant, every row with one disposition kind, reason or
/// lock, and member; at most one is included, the selected one; and a
/// lock on one row is a lock on all, refused under its own name. A single
/// host still refuses a second row at the path.
#[test]
fn validate_rules_fleet() {
    use Want::{Accepted, Refused};
    use inspectah_core::types::aggregate::VariantSelection::{Alternative, Only, Selected};
    let member = CarriableMember::IscsiInitiatorName;
    let varies = |include: bool| {
        Disposition::decided(false, Some(DefaultReason::MachineStateVaries { member }))
            .with_edit(include)
    };
    let lock = || Disposition::Locked {
        reason: LockReason::MachineIdentity { member },
    };
    let fleet = |rows: Vec<ConfigFileEntry>| as_fleet(config_only(rows));
    let cases: Vec<(u8, &str, InspectionSnapshot, Want)> = vec![
        (
            8,
            "two variant rows in a fleet",
            fleet(vec![
                variant("a\n", varies(false), Selected),
                variant("b\n", varies(false), Alternative),
            ]),
            Accepted,
        ),
        (
            8,
            "two locked variant rows in a fleet",
            fleet(vec![
                variant("a\n", lock(), Selected),
                variant("b\n", lock(), Alternative),
            ]),
            Accepted,
        ),
        (
            8,
            "two rows on a single host",
            config_only(vec![
                variant("a\n", varies(false), Selected),
                variant("b\n", varies(false), Alternative),
            ]),
            Refused(ISCSI, "config", "held by a row other than its own entry"),
        ),
        (
            8,
            "a fleet variant row beside an ordinary row",
            fleet(vec![
                variant("a\n", varies(false), Selected),
                variant("b\n", Disposition::excluded(), Alternative),
            ]),
            Refused(ISCSI, "config.files", "must be a machine_state entry"),
        ),
        (
            11,
            "two reasons at one path",
            fleet(vec![
                variant("a\n", varies(false), Selected),
                variant(
                    "b\n",
                    Disposition::decided(false, Some(DefaultReason::MachineState { member })),
                    Alternative,
                ),
            ]),
            Refused(ISCSI, "config.files", "one disposition"),
        ),
        (
            12,
            "the selected variant included",
            fleet(vec![
                variant("a\n", varies(true), Selected),
                variant("b\n", varies(false), Alternative),
            ]),
            Accepted,
        ),
        (
            12,
            "an only variant included",
            fleet(vec![variant("a\n", varies(true), Only)]),
            Accepted,
        ),
        (
            12,
            "two variants included",
            fleet(vec![
                variant("a\n", varies(true), Selected),
                variant("b\n", varies(true), Alternative),
            ]),
            Refused(ISCSI, "config.files", "more than one row included"),
        ),
        (
            12,
            "an alternative included",
            fleet(vec![
                variant("a\n", varies(false), Selected),
                variant("b\n", varies(true), Alternative),
            ]),
            Refused(ISCSI, "config.files", "not the selected variant"),
        ),
        (
            13,
            "one row locked and one not",
            fleet(vec![
                variant("a\n", lock(), Selected),
                variant("b\n", varies(false), Alternative),
            ]),
            Refused(ISCSI, "config.files", "locked at some variants"),
        ),
    ];
    for (rule, name, snap, want) in cases {
        check(rule, name, &snap, &want);
    }
}
