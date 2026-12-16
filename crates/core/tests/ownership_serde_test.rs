//! Wire format of the ownership section (spec § 3.3): what loads, what
//! is refused at load, and that every variant survives a round trip.
//! These are hand-built values; the collector-produced round trips come
//! with the scan.

use std::collections::{BTreeMap, BTreeSet};

use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION, SnapshotError};
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::advisory::{IdHosts, ModeHosts, OwnerHosts, SourceHosts};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::ownership::{
    AccountRef, AccountSource, AccountTally, ClampReason, Detection, DetectionGap, FleetOwnership,
    GroupLookup, HostGroup, HostUser, Mode, ModeClamp, Ownership, OwnershipSection, OwnershipTally,
    PathRecord, STAT_NO_NAME, TmpfilesLine, UserLookup, VariantOwnership,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// § 3.3's example section, with the schema 37 declaration and no user
/// shell (simplification spec § 6.5).
const SPEC_EXAMPLE: &str = r#"{
  "paths": {
    "/etc/named.conf": { "kind": "file", "host": { "state": "recorded",
      "owner": { "kind": "named", "name": "root", "id": 0 },
      "group": { "kind": "named", "name": "named", "id": 25 }, "mode": "0640" } },
    "/etc/foo.conf": { "kind": "file", "host": { "state": "recorded",
      "owner": { "kind": "named", "name": "root", "id": 0 },
      "group": { "kind": "named", "name": "root", "id": 0 }, "mode": "0666" },
      "clamp": { "mode": "0664", "reason": "world_writable_under_etc" } },
    "/etc/appsvc": { "kind": "directory", "host": { "state": "recorded",
      "owner": { "kind": "named", "name": "appsvc", "id": 985 },
      "group": { "kind": "named", "name": "appsvc", "id": 985 }, "mode": "0750" } },
    "/opt/tools/report.sh": { "kind": "file", "host": { "state": "unknown", "reason": "Permission denied (os error 13)" } },
    "/opt/appsvc/current": { "kind": "symlink" }
  },
  "users": {
    "appsvc": { "state": "found", "uid": 985,
      "primary_group": { "kind": "named", "name": "appsvc", "id": 985 },
      "home": "/var/lib/appsvc", "source": "local_files" },
    "ghost": { "state": "not_found" }
  },
  "groups": {
    "appsvc": { "state": "found", "gid": 985, "source": "local_files",
      "declared_by": "appsvc.conf" }
  },
  "acl": { "paths": ["/etc/appsvc/secret.conf"] },
  "capabilities": { "paths": [], "gaps": [
    { "root": "/etc", "reason": "getcap is not installed" },
    { "root": "/opt", "reason": "getcap is not installed" },
    { "root": "/usr/local", "reason": "getcap is not installed" } ] }
}"#;

/// A schema-32 snapshot: an unmanaged file with its owner and mode on
/// the provenance and no ownership section. The other production
/// loaders' refusal tests read the same fixture file with `include_str!`.
const SCHEMA_32_SNAPSHOT: &str =
    include_str!("../../../testdata/fixtures/snapshot/schema-32-no-ownership.json");

fn name(s: &str) -> AccountName {
    AccountName::parse(s).expect("valid account name")
}

fn named(s: &str, id: u32) -> AccountRef {
    AccountRef::Named { name: name(s), id }
}

fn mode(bits: u16) -> Mode {
    Mode::new(bits).expect("mode within 0o7777")
}

fn recorded(owner: AccountRef, group: AccountRef, bits: u16) -> Ownership {
    Ownership::Recorded {
        owner,
        group,
        mode: mode(bits),
    }
}

fn dest(s: &str) -> Destination {
    Destination::new(s).expect("valid destination")
}

/// Serialize, parse back, and compare; returns the JSON for spot checks.
fn round_trip<T>(value: &T) -> serde_json::Value
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let json = serde_json::to_value(value).expect("serializes");
    let back: T = serde_json::from_value(json.clone()).expect("parses back");
    assert_eq!(&back, value, "round trip changed the value: {json}");
    json
}

/// T13, load half: each value is refused when the snapshot is read, not
/// later by a renderer.
#[test]
fn t13_load_errors() {
    fn refused<T: DeserializeOwned + std::fmt::Debug>(json: &str) {
        let got = serde_json::from_str::<T>(json);
        assert!(got.is_err(), "{json} must not load, got {got:?}");
    }

    for json in [r#""10644""#, r#""644""#, r#""0o644""#, r#""""#, r#""0800""#] {
        refused::<Mode>(json);
    }
    for json in [r#""app user""#, r#""-oalice""#] {
        refused::<AccountName>(json);
    }
    // As a map key the same parse runs.
    refused::<BTreeMap<AccountName, UserLookup>>(r#"{"app user": {"state": "not_found"}}"#);
    refused::<PathRecord>(r#"{"kind": "socket"}"#);
}

/// `Mode` is exactly four octal digits on the wire.
#[test]
fn mode_wire_form() {
    for (bits, wire) in [
        (0o0000, "0000"),
        (0o0640, "0640"),
        (0o4755, "4755"),
        (0o7777, "7777"),
    ] {
        assert_eq!(serde_json::to_value(mode(bits)).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<Mode>(wire.into()).unwrap().bits(),
            bits
        );
    }
    assert!(Mode::new(0o10000).is_err(), "above 0o7777 is not a mode");
}

/// T35, hand-built half: every variant the section can hold.
#[test]
fn t35_round_trips() {
    let unnamed_orphan = AccountRef::Unnamed {
        id: 4242,
        host_name: None,
    };
    let unnamed_sssd = AccountRef::Unnamed {
        id: 1_850_400_001,
        host_name: Some("jdoe@ad.example.com".into()),
    };
    assert!(
        round_trip(&unnamed_orphan).get("host_name").is_none(),
        "an absent host_name is left out"
    );
    round_trip(&unnamed_sssd);

    let paths = BTreeMap::from([
        (
            dest("/etc/named.conf"),
            PathRecord::File {
                host: recorded(named("root", 0), named("named", 25), 0o0000),
                clamp: None,
            },
        ),
        (
            dest("/etc/drop"),
            PathRecord::Directory {
                host: recorded(named("root", 0), named("root", 0), 0o7777),
                clamp: Some(ModeClamp {
                    mode: mode(0o7775),
                    reason: ClampReason::WorldWritableUnderEtc,
                }),
            },
        ),
        (
            dest("/opt/orphan"),
            PathRecord::File {
                host: recorded(unnamed_orphan.clone(), unnamed_sssd.clone(), 0o0640),
                clamp: None,
            },
        ),
        (
            dest("/opt/tools/report.sh"),
            PathRecord::File {
                host: Ownership::Unknown {
                    reason: "Permission denied (os error 13)".into(),
                },
                clamp: None,
            },
        ),
        (dest("/opt/appsvc/current"), PathRecord::Symlink),
    ]);

    let users = BTreeMap::from([
        (
            name("appsvc"),
            UserLookup::Found(HostUser {
                uid: 985,
                primary_group: named("appsvc", 985),
                home: "/var/lib/appsvc".into(),
                source: AccountSource::LocalFiles,
                declared_by: Some("appsvc.conf".into()),
            }),
        ),
        (
            name("jdoe"),
            UserLookup::Found(HostUser {
                uid: 1_850_400_001,
                primary_group: unnamed_orphan.clone(),
                home: "/home/jdoe".into(),
                source: AccountSource::Directory,
                declared_by: None,
            }),
        ),
        (name("ghost"), UserLookup::NotFound),
    ]);

    let groups = BTreeMap::from([
        (
            name("appgrp"),
            GroupLookup::Found(HostGroup {
                gid: 990,
                source: AccountSource::LocalFiles,
                declared_by: Some("x;y.conf".into()),
            }),
        ),
        (name("lostgrp"), GroupLookup::NotFound),
    ]);

    let tmpfiles_accounts = BTreeMap::from([
        (
            dest("/usr/local/lib/tmpfiles.d/appsvc.conf"),
            vec![
                TmpfilesLine {
                    path: "/run/appsvc".into(),
                    user: Some(name("appsvc")),
                    group: Some(name("appgrp")),
                    refused_user: None,
                    refused_group: None,
                },
                TmpfilesLine {
                    path: "/var/log/appsvc".into(),
                    user: Some(name("appsvc")),
                    group: Some(name("appsvc")),
                    refused_user: None,
                    refused_group: None,
                },
            ],
        ),
        (
            dest("/etc/tmpfiles.d/groups-only.conf"),
            vec![TmpfilesLine {
                path: "/run/shared".into(),
                user: None,
                group: Some(name("appgrp")),
                refused_user: None,
                refused_group: None,
            }],
        ),
    ]);

    let section = OwnershipSection {
        paths,
        users,
        groups,
        tmpfiles_accounts,
        acl: Detection {
            paths: BTreeSet::from(["/etc/appsvc/secret.conf".to_string()]),
            gaps: Vec::new(),
        },
        capabilities: Detection {
            paths: BTreeSet::new(),
            gaps: vec![
                DetectionGap {
                    root: "/etc".into(),
                    reason: "getcap is not installed".into(),
                    host: None,
                },
                DetectionGap {
                    root: "/opt".into(),
                    reason: "getcap is not installed".into(),
                    host: Some("host-b.example.com".into()),
                },
            ],
        },
        fleet: FleetOwnership::default(),
    };

    let json = round_trip(&section);
    assert!(
        json.get("fleet").is_none(),
        "a single host's section has no fleet tallies"
    );
    assert!(
        json["acl"].get("gaps").is_none(),
        "a detection with no gaps leaves `gaps` out"
    );
    assert!(json["capabilities"]["gaps"][0].get("host").is_none());
    assert_eq!(
        json["capabilities"]["gaps"][1]["host"],
        "host-b.example.com"
    );
    assert_eq!(json["paths"]["/etc/drop"]["host"]["mode"], "7777");
    assert_eq!(json["paths"]["/etc/named.conf"]["host"]["mode"], "0000");
    assert!(json["paths"]["/etc/named.conf"].get("clamp").is_none());
    let fragments = &json["tmpfiles_accounts"];
    assert_eq!(
        fragments["/usr/local/lib/tmpfiles.d/appsvc.conf"][1],
        serde_json::json!({"path": "/var/log/appsvc", "user": "appsvc", "group": "appsvc"})
    );
    assert!(
        fragments["/etc/tmpfiles.d/groups-only.conf"][0]
            .get("user")
            .is_none(),
        "an absent user field is left out"
    );

    // The whole section also survives on a snapshot.
    let mut snap = InspectionSnapshot::new();
    snap.ownership = Some(section);
    let text = snap.to_validated_json().expect("serializes");
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&text)).expect("loads");
    assert_eq!(loaded.ownership, snap.ownership);
}

/// The per-fragment tmpfiles lines are optional on the wire: a section
/// without them loads empty and writes none back, and a name the token
/// set refuses is a load error. The scan's parse records only the lines
/// that name an account.
#[test]
fn tmpfiles_accounts_wire_form() {
    let section: OwnershipSection =
        serde_json::from_str(r#"{"acl": {}, "capabilities": {}}"#).expect("loads");
    assert!(section.tmpfiles_accounts.is_empty());
    assert!(round_trip(&section).get("tmpfiles_accounts").is_none());
    assert!(
        serde_json::from_str::<TmpfilesLine>(r#"{"path": "/run/x", "user": "app user"}"#).is_err(),
        "an account name with a space is a load error"
    );
    let lines = TmpfilesLine::from_content(
        "# comment\nd /run/a 0750 appsvc - -\nd /run/b 0750 1234 5678 -\nd /run/c 0750 - appgrp -\n",
    );
    let lines: Vec<_> = lines
        .iter()
        .map(|l| {
            (
                l.path.as_str(),
                l.user.as_ref().map(AccountName::as_str),
                l.group.as_ref().map(AccountName::as_str),
            )
        })
        .collect();
    assert_eq!(
        lines,
        vec![
            ("/run/a", Some("appsvc"), None),
            ("/run/c", None, Some("appgrp"))
        ]
    );
}

/// A `Destination` key loads in normal form: absolute, no trailing `/`.
#[test]
fn destination_key_is_normal_form() {
    let paths: BTreeMap<Destination, PathRecord> =
        serde_json::from_str(r#"{"/etc/appsvc/": {"kind": "symlink"}}"#).unwrap();
    let key = paths.keys().next().unwrap();
    assert_eq!(key.as_str(), "/etc/appsvc");
    assert!(
        serde_json::from_str::<Destination>(r#""/etc/../shadow""#).is_err(),
        "a traversal is a load error"
    );
}

/// A current snapshot names a declaration by its file name alone, and a
/// user carries no shell: it loads and writes back unchanged (spec
/// § 6.5, § 11.1 Schema row).
#[test]
fn declared_by_round_trips_as_file_name() {
    let mut json: serde_json::Value = serde_json::from_str(
        &InspectionSnapshot::new()
            .to_validated_json()
            .expect("writes"),
    )
    .expect("parses");
    json["ownership"] = serde_json::json!({
        "users": {
            "sssd": { "state": "found", "uid": 985,
                "primary_group": { "kind": "named", "name": "sssd", "id": 985 },
                "home": "/run/sssd", "source": "local_files",
                "declared_by": "sssd.conf" }
        },
        "groups": {
            "sssd": { "state": "found", "gid": 985, "source": "local_files",
                "declared_by": "sssd.conf" }
        },
        "acl": {},
        "capabilities": {}
    });
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&json.to_string()))
        .expect("a 37 snapshot loads");
    let written: serde_json::Value =
        serde_json::from_str(&loaded.to_validated_json().expect("writes")).expect("parses");
    assert_eq!(
        written["ownership"]["users"]["sssd"],
        json["ownership"]["users"]["sssd"]
    );
    assert_eq!(
        written["ownership"]["groups"]["sssd"],
        json["ownership"]["groups"]["sssd"]
    );
    assert_eq!(
        InspectionSnapshot::load(&crate::own_base::own_base_json(&written.to_string()))
            .expect("reloads"),
        loaded
    );
}

/// § 3.3's JSON example parses, and re-serializes to the pinned form.
#[test]
fn spec_example_round_trips() {
    let section: OwnershipSection = serde_json::from_str(SPEC_EXAMPLE).expect("spec example");
    round_trip(&section);
    insta::assert_json_snapshot!(section);
}

/// Schema 32 is the last version without the ownership section. Its
/// payload parses at the current version, the section defaulting to
/// absent, and an export from it would render every host-byte write as
/// `Unknown`. The version gate refuses it.
#[test]
fn schema_32_refused() {
    match InspectionSnapshot::load(&crate::own_base::own_base_json(SCHEMA_32_SNAPSHOT)) {
        Err(SnapshotError::UnsupportedVersion(v)) => assert_eq!(v, 32),
        other => panic!("expected UnsupportedVersion(32), got {other:?}"),
    }

    let mut current: serde_json::Value = serde_json::from_str(SCHEMA_32_SNAPSHOT).unwrap();
    current["schema_version"] = SCHEMA_VERSION.into();
    crate::current_dispositions::current_dispositions(&mut current);
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&current.to_string()))
        .expect("the same payload loads at the current version");
    assert_eq!(loaded.ownership, None);
}

/// The accessors readers use: an account's id and host name whichever
/// variant holds them, and the ownership recorded at a path, looked up by
/// its normal form, with none for a symlink or a path not recorded.
#[test]
fn account_and_path_accessors() {
    let accounts = [
        (named("appsvc", 1001), 1001, Some("appsvc")),
        (
            AccountRef::Unnamed {
                id: 5000,
                host_name: None,
            },
            5000,
            None,
        ),
        (
            AccountRef::Unnamed {
                id: 985,
                host_name: Some("Bad Name".into()),
            },
            985,
            Some("Bad Name"),
        ),
    ];
    for (account, id, host_name) in accounts {
        assert_eq!(account.id(), id, "{account:?}");
        assert_eq!(account.host_name(), host_name, "{account:?}");
        assert_eq!(
            account.stat_name(),
            host_name.unwrap_or(STAT_NO_NAME),
            "{account:?}"
        );
    }

    let file = recorded(named("appsvc", 1001), named("root", 0), 0o750);
    let unknown = Ownership::Unknown {
        reason: "permission denied".into(),
    };
    let section = OwnershipSection {
        paths: BTreeMap::from([
            (
                dest("/opt/app/run"),
                PathRecord::File {
                    host: file.clone(),
                    clamp: None,
                },
            ),
            (
                dest("/opt/app"),
                PathRecord::Directory {
                    host: unknown.clone(),
                    clamp: None,
                },
            ),
            (dest("/opt/app/link"), PathRecord::Symlink),
        ]),
        ..Default::default()
    };
    let cases = [
        ("/opt/app/run", Some(&file)),
        ("/opt/app//./run", Some(&file)),
        ("/opt/app", Some(&unknown)),
        ("/opt/app/link", None),
        ("/opt/app/missing", None),
        ("/opt/../etc", None),
    ];
    for (path, want) in cases {
        assert_eq!(section.host_ownership(path), want, "{path}");
    }
}

/// A user or group field that names an account `AccountName` refuses is
/// kept as host text, so a refused name in a fragment whose content the
/// snapshot lacks still reaches the notice. `-`, a number and a `%`
/// specifier name no account and are not kept. A line holding only a
/// refused name is recorded, and the field is left out of the wire form
/// when absent.
#[test]
fn tmpfiles_line_keeps_refused_names() {
    let lines = TmpfilesLine::from_content(
        "d /run/a 0750 -bad - -\nd /run/b 0750 appsvc bad;grp -\nd /run/c 0750 %U 1234 -\n",
    );
    let got: Vec<_> = lines
        .iter()
        .map(|l| {
            (
                l.path.as_str(),
                l.user.as_ref().map(AccountName::as_str),
                l.refused_user.as_deref(),
                l.group.as_ref().map(AccountName::as_str),
                l.refused_group.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("/run/a", None, Some("-bad"), None, None),
            ("/run/b", Some("appsvc"), None, None, Some("bad;grp")),
        ]
    );
    let json = serde_json::to_value(&lines[0]).expect("serializes");
    assert_eq!(
        json,
        serde_json::json!({"path": "/run/a", "refused_user": "-bad"})
    );
    let loaded: TmpfilesLine =
        serde_json::from_str(r#"{"path": "/run/x", "user": "appsvc"}"#).expect("loads");
    assert_eq!(loaded.refused_user, None);
    assert_eq!(loaded.refused_group, None);
}

/// A fleet's tallies and per-variant records survive a round trip on a
/// snapshot: the facts its carry advisories are computed from
/// (convergence spec § 6.13) and the record each variant ships (§ 6.10).
#[test]
fn fleet_tallies_round_trip() {
    let app = AccountName::parse("app").expect("a name");
    let owner = AccountRef::Named {
        name: app.clone(),
        id: 1000,
    };
    let tally = OwnershipTally {
        owners: vec![
            OwnerHosts {
                owner: owner.clone(),
                group: owner.clone(),
                hosts: vec!["a".into()],
            },
            OwnerHosts {
                owner: AccountRef::Unnamed {
                    id: 7,
                    host_name: None,
                },
                group: owner,
                hosts: vec!["b".into()],
            },
        ],
        other_modes: vec![ModeHosts {
            mode: Mode::new(0o600).expect("a mode"),
            hosts: vec!["b".into()],
        }],
        unknown_hosts: vec!["c".into()],
    };
    let account = AccountTally {
        ids: vec![
            IdHosts {
                id: 995,
                hosts: vec!["a".into()],
            },
            IdHosts {
                id: 996,
                hosts: vec!["b".into()],
            },
        ],
        pinned: None,
        sources: vec![SourceHosts {
            source: AccountSource::LocalFiles,
            hosts: vec!["a".into(), "b".into()],
        }],
    };
    let section = OwnershipSection {
        fleet: FleetOwnership {
            paths: BTreeMap::from([(
                Destination::new("/etc/app.conf").expect("a destination"),
                tally.clone(),
            )]),
            variants: BTreeMap::from([(
                Destination::new("/etc/app.conf").expect("a destination"),
                BTreeMap::from([
                    (
                        "a".repeat(64),
                        VariantOwnership {
                            record: PathRecord::File {
                                host: Ownership::Unknown {
                                    reason: "permission denied".into(),
                                },
                                clamp: None,
                            },
                            tally: None,
                        },
                    ),
                    (
                        "b".repeat(64),
                        VariantOwnership {
                            record: PathRecord::Symlink,
                            tally: Some(tally.clone()),
                        },
                    ),
                ]),
            )]),
            var_directories: BTreeMap::from([("/var/lib/app".to_string(), tally)]),
            users: BTreeMap::from([(app.clone(), account.clone())]),
            groups: BTreeMap::from([(app, account)]),
            tmpfiles_variants: BTreeMap::from([(
                Destination::new("/etc/tmpfiles.d/app.conf").expect("a destination"),
                BTreeMap::from([(
                    "c".repeat(64),
                    inspectah_core::types::ownership::TmpfilesLine::from_content(
                        "d /run/app 0755 app app -\n",
                    ),
                )]),
            )]),
        },
        ..Default::default()
    };
    let json = round_trip(&section);
    assert!(
        json["fleet"]["users"]["app"].get("pinned").is_none(),
        "an unpinned account leaves `pinned` out"
    );
    let mut snap = InspectionSnapshot::new();
    snap.ownership = Some(section);
    let text = snap.to_validated_json().expect("serializes");
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&text)).expect("loads");
    assert_eq!(loaded.ownership, snap.ownership);
}
