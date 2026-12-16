//! The kernel argument rows' ops (kernel argument rows spec § 4.4 to
//! § 4.6, § 6.1, § 6.4): `SetInclude`, `SelectVariant`, `EditVariant`
//! and `DiscardVariant` on a single host and a fleet, the refusals each
//! returns, a typed value across export and reopen, and a fleet's
//! `cmdline` following the rows. Every snapshot here is decided as the
//! scan or `inspectah aggregate` writes it, and written and read back;
//! what ships is read from the kargs.d file, parsed as TOML.

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::cmdline::{kernel_args, kernel_name_eq};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::kernelboot::{ArgumentSelection, ArgumentTally, KernelBootSection};
use inspectah_core::types::os::OsRelease;
use inspectah_pipeline::defaults::{decide_fleet, decide_host};
use inspectah_pipeline::render::configtree::{Destination, kargs_plan, staged_writes};
use inspectah_refine::aggregate::variant_ops::value_option_hash;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, KernelArgumentRefusal, RefineError, RefinementOp};

/// Where the export writes the kernel arguments.
const KARGS_PATH: &str = "/usr/lib/bootc/kargs.d/inspectah-migrated.toml";

/// A private key, which no edit may carry.
const PRIVATE_KEY: &str = "-----BEGIN PRIVATE KEY-----\nMIIB\n-----END PRIVATE KEY-----\n";

/// bootc's kargs.d file as its parser reads it.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KargsFile {
    kargs: Vec<String>,
}

fn written_and_read(snapshot: &InspectionSnapshot) -> InspectionSnapshot {
    let json = crate::own_base::with_own_base(snapshot.clone())
        .to_validated_json()
        .expect("the snapshot writes");
    InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("the snapshot reads back")
}

/// A host named `name` with `cmdline`, as the scan writes it.
fn host(name: &str, cmdline: &str) -> InspectionSnapshot {
    let mut snapshot = InspectionSnapshot::new();
    snapshot
        .meta
        .insert("hostname".into(), serde_json::json!(name));
    snapshot.os_release = Some(OsRelease {
        id: "rhel".into(),
        version_id: "9.4".into(),
        ..Default::default()
    });
    snapshot.kernel_boot = Some(KernelBootSection {
        cmdline: cmdline.into(),
        ..Default::default()
    });
    decide_host(&mut snapshot);
    written_and_read(&snapshot)
}

/// The fleet of `hosts`, merged, decided, written and read back.
fn fleet(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    written_and_read(&decide_fleet(facts))
}

/// Five hosts: three hold `hugepages=1024`, two `hugepages=2048`; three
/// hold `opt=good` and two the unwritable `opt=a"b`; every one `nosmt`.
fn five_hosts() -> InspectionSnapshot {
    fleet(vec![
        host("a", "nosmt hugepages=1024 opt=good"),
        host("b", "nosmt hugepages=1024 opt=good"),
        host("c", "nosmt hugepages=1024 opt=good"),
        host("d", "nosmt hugepages=2048 opt=a\"b"),
        host("e", "nosmt hugepages=2048 opt=a\"b"),
    ])
}

/// One host whose `opt` row cannot be written.
fn single() -> InspectionSnapshot {
    host("web01", "nosmt hugepages=1024 opt=a\"b")
}

fn arg(name: &str) -> ItemId {
    ItemId::KernelArgument { name: name.into() }
}

fn value(parts: &[&str]) -> Vec<Option<String>> {
    parts.iter().map(|p| Some(p.to_string())).collect()
}

fn set_include(name: &str, include: bool) -> RefinementOp {
    RefinementOp::SetInclude {
        item_id: arg(name),
        include,
        acknowledged: false,
    }
}

fn select(name: &str, parts: &[&str]) -> RefinementOp {
    RefinementOp::SelectVariant {
        item_id: arg(name),
        target: value_option_hash(&value(parts)),
        acknowledged: false,
    }
}

/// The snapshot the session would export.
fn projected(session: &RefineSession) -> InspectionSnapshot {
    session
        .export_plan(session.generation())
        .expect("the session exports")
        .projected()
        .clone()
}

/// The kernel section the session would export.
fn kernel(session: &RefineSession) -> KernelBootSection {
    projected(session).kernel_boot.expect("a kernel section")
}

/// The session's export, opened in a new session.
fn reopened(session: &RefineSession) -> RefineSession {
    RefineSession::new(written_and_read(&projected(session)))
}

/// What the export's kargs.d file sets for `name`, each entry read back
/// as the kernel reads it.
fn shipped(session: &RefineSession, name: &str) -> Vec<(String, Option<String>)> {
    let snapshot = projected(session);
    let staged = staged_writes(&snapshot);
    let Some(write) = staged
        .writes
        .get(&Destination::new(KARGS_PATH).expect("a valid destination"))
    else {
        return Vec::new();
    };
    let file: KargsFile = toml::from_str(&write.content).expect("the kargs file is bootc's TOML");
    file.kargs
        .iter()
        .map(|entry| {
            let args = kernel_args(entry);
            assert_eq!(args.len(), 1, "{entry} is one argument");
            (
                args[0].name().to_string(),
                args[0].value().map(str::to_string),
            )
        })
        .filter(|(n, _)| kernel_name_eq(n, name))
        .collect()
}

fn set(name: &str, values: &[Option<&str>]) -> Vec<(String, Option<String>)> {
    values
        .iter()
        .map(|v| (name.to_string(), v.map(str::to_string)))
        .collect()
}

fn edit(name: &str, content: &str) -> RefinementOp {
    RefinementOp::EditVariant {
        item_id: arg(name),
        content: content.into(),
        based_on: None,
        acknowledged: false,
    }
}

fn discard_op(name: &str, parts: &[&str]) -> RefinementOp {
    RefinementOp::DiscardVariant {
        item_id: arg(name),
        variant: value_option_hash(&value(parts)),
        acknowledged: false,
    }
}

/// A single host and a fleet, each with `nosmt`, `hugepages` (1024 the
/// default) and an `opt` row.
fn both_kinds() -> [InspectionSnapshot; 2] {
    [single(), five_hosts()]
}

fn tally(session: &RefineSession, name: &str) -> ArgumentTally {
    kernel(session)
        .argument_tallies
        .into_iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("no row {name}"))
}

/// Whether `err` is the kernel argument refusal `want` on `name`.
fn refused(err: &RefineError, name: &str, want: &KernelArgumentRefusal) -> bool {
    matches!(
        err,
        RefineError::KernelArgumentRefused { item_id, refusal }
            if *item_id == arg(name) && refusal.as_ref() == want
    )
}

/// Excluding and including a row on both kinds; an unknown name, and an
/// include of a row whose selection cannot be written, are refused.
#[test]
fn set_include_both_kinds() {
    let mut unwritable_fleet = RefineSession::new(fleet(vec![
        host("a", "nosmt opt=a\"b"),
        host("b", "nosmt opt=a\"b"),
    ]));
    for snapshot in [single(), five_hosts()] {
        let mut session = RefineSession::new(snapshot);
        session.apply(set_include("hugepages", false)).unwrap();
        assert_eq!(
            tally(&session, "hugepages").disposition,
            Disposition::decided(false, None).with_edit(false)
        );
        session.apply(set_include("hugepages", true)).unwrap();
        assert!(tally(&session, "hugepages").disposition.is_included());

        let err = session.apply(set_include("nope", false)).unwrap_err();
        assert!(matches!(err, RefineError::UnknownTarget(_)), "{err:?}");
    }
    let mut session = RefineSession::new(single());
    let err = session.apply(set_include("opt", true)).unwrap_err();
    assert!(
        refused(&err, "opt", &KernelArgumentRefusal::ValueUnwritable),
        "{err:?}"
    );
    let err = unwritable_fleet
        .apply(set_include("opt", true))
        .unwrap_err();
    assert!(
        refused(&err, "opt", &KernelArgumentRefusal::ValueUnwritable),
        "{err:?}"
    );
}

/// Reselecting a listed value on a fleet; the refusals of § 6.1.
#[test]
fn select_variant_fleet() {
    let mut session = RefineSession::new(five_hosts());
    assert_eq!(
        tally(&session, "hugepages").selected,
        ArgumentSelection::Observed(value(&["1024"]))
    );
    session.apply(select("hugepages", &["2048"])).unwrap();
    let row = tally(&session, "hugepages");
    assert_eq!(row.selected, ArgumentSelection::Observed(value(&["2048"])));
    assert_eq!(row.disposition, Disposition::included().with_edit(true));

    let err = session.apply(select("opt", &["a\"b"])).unwrap_err();
    assert!(
        refused(&err, "opt", &KernelArgumentRefusal::ValueUnwritable),
        "{err:?}"
    );
    let err = session.apply(select("hugepages", &["4096"])).unwrap_err();
    assert!(matches!(err, RefineError::UnknownTarget(_)), "{err:?}");
    let err = session.apply(select("nope", &["1"])).unwrap_err();
    assert!(matches!(err, RefineError::UnknownTarget(_)), "{err:?}");

    let mut host = RefineSession::new(single());
    let err = host.apply(select("hugepages", &["1024"])).unwrap_err();
    assert!(matches!(err, RefineError::BadRequest(_)), "{err:?}");

    // A selection on an excluded row leaves it excluded.
    let mut session = RefineSession::new(five_hosts());
    session.apply(set_include("hugepages", false)).unwrap();
    session.apply(select("hugepages", &["2048"])).unwrap();
    let row = tally(&session, "hugepages");
    assert!(!row.disposition.is_included(), "{row:?}");
    assert_eq!(row.selected, ArgumentSelection::Observed(value(&["2048"])));
}

/// After every op the fleet's `cmdline` is the kargs.d entries joined.
#[test]
fn fleet_cmdline_follows_ops() {
    let mut session = RefineSession::new(five_hosts());
    let check = |session: &RefineSession, want: &str| {
        let kernel = kernel(session);
        assert_eq!(kernel.cmdline, kargs_plan(&kernel).written.join(" "));
        assert_eq!(kernel.cmdline, want);
    };
    check(&session, "nosmt hugepages=1024 opt=good");
    session.apply(select("hugepages", &["2048"])).unwrap();
    check(&session, "nosmt hugepages=2048 opt=good");
    session.apply(set_include("nosmt", false)).unwrap();
    check(&session, "hugepages=2048 opt=good");
    session.undo().unwrap();
    check(&session, "nosmt hugepages=2048 opt=good");
}

/// Accepted edits ship exactly what was typed; typing a host's value
/// selects it; an edit on an excluded row is recorded and the row stays
/// excluded.
#[test]
fn edit_accepts() {
    for snapshot in both_kinds() {
        let mut session = RefineSession::new(snapshot);
        session.apply(edit("nosmt", "nosmt=")).unwrap();
        assert_eq!(
            tally(&session, "nosmt").selected,
            ArgumentSelection::Typed(vec![Some(String::new())])
        );
        assert_eq!(shipped(&session, "nosmt"), set("nosmt", &[Some("")]));
        session.apply(edit("nosmt", "nosmt")).unwrap();
        assert_eq!(
            tally(&session, "nosmt").selected,
            ArgumentSelection::Observed(vec![None])
        );
        assert_eq!(shipped(&session, "nosmt"), set("nosmt", &[None]));

        for (content, want) in [
            ("hugepages=\"4 096\"", vec![Some("4 096")]),
            ("hugepages=8 hugepages=1500", vec![Some("8"), Some("1500")]),
        ] {
            session.apply(edit("hugepages", content)).unwrap();
            let row = tally(&session, "hugepages");
            assert_eq!(
                row.selected,
                ArgumentSelection::Typed(want.iter().map(|v| v.map(str::to_string)).collect()),
                "{content}"
            );
            assert_eq!(row.disposition, Disposition::included().with_edit(true));
            assert_eq!(shipped(&session, "hugepages"), set("hugepages", &want));
        }
        session.apply(edit("hugepages", "hugepages=1024")).unwrap();
        assert_eq!(
            tally(&session, "hugepages").selected,
            ArgumentSelection::Observed(value(&["1024"]))
        );

        session.apply(set_include("hugepages", false)).unwrap();
        session.apply(edit("hugepages", "hugepages=32")).unwrap();
        let row = tally(&session, "hugepages");
        assert_eq!(row.selected, ArgumentSelection::Typed(value(&["32"])));
        assert!(!row.disposition.is_included(), "{row:?}");
        assert!(shipped(&session, "hugepages").is_empty());
    }
    // A name that differs only in `-` and `_` is the row's.
    let mut session = RefineSession::new(host("web01", "transparent_hugepage=never"));
    session
        .apply(edit("transparent_hugepage", "transparent-hugepage=always"))
        .unwrap();
    assert_eq!(
        tally(&session, "transparent_hugepage").selected,
        ArgumentSelection::Typed(value(&["always"]))
    );
    assert_eq!(
        shipped(&session, "transparent_hugepage"),
        set("transparent_hugepage", &[Some("always")])
    );

    let mut session = RefineSession::new(five_hosts());
    session.apply(edit("hugepages", "hugepages=2048")).unwrap();
    assert_eq!(
        tally(&session, "hugepages").selected,
        ArgumentSelection::Observed(value(&["2048"]))
    );
}

/// Each § 4.6 check refuses with its key, in order: a case that trips
/// two checks gets the earlier one. Nothing is recorded.
#[test]
fn edit_refusals_in_order() {
    use KernelArgumentRefusal as R;
    let names_differ = || R::NamesDiffer {
        name: "hugepages".into(),
    };
    let cases: Vec<(&str, Option<R>)> = vec![
        (PRIVATE_KEY, None),
        ("hugepages=1\thugepages=2", Some(R::ControlCharacter)),
        ("hugepages=1\nhugepages=2", Some(R::ControlCharacter)),
        ("hugepages=1\u{a0}", Some(R::ControlCharacter)),
        ("hugepages=\"1\t", Some(R::ControlCharacter)),
        ("audit=\"1", Some(R::UnclosedQuote)),
        ("hugepages=\"4096", Some(R::UnclosedQuote)),
        ("nosmt", Some(names_differ())),
        ("hugepages=1 nosmt", Some(names_differ())),
        ("", Some(names_differ())),
        (
            "hugepages=REDACTED_PASSWORD_1",
            Some(R::RedactionPlaceholder),
        ),
        ("hugepages=\"\"a", Some(R::NotWrittenAsTyped)),
    ];
    for snapshot in both_kinds() {
        let mut session = RefineSession::new(snapshot);
        for (content, want) in &cases {
            let err = session.apply(edit("hugepages", content)).unwrap_err();
            match want {
                Some(want) => assert!(refused(&err, "hugepages", want), "{content:?}: {err:?}"),
                None => assert!(
                    matches!(err, RefineError::NotCarriable(_)),
                    "{content:?}: {err:?}"
                ),
            }
        }
        assert!(session.undo().is_err(), "nothing was recorded");
        assert_eq!(
            tally(&session, "hugepages").selected,
            ArgumentSelection::Observed(value(&["1024"]))
        );
    }
}

/// A row whose name holds a redaction placeholder is owed whole by the
/// kargs.d plan, so no edit may type a value for it: check 5 reads the
/// name as well as the value, after check 4.
#[test]
fn edit_refuses_a_placeholder_in_the_name() {
    use KernelArgumentRefusal as R;
    const NAME: &str = "REDACTED_GITHUBTOKEN_1";
    let line = format!("nosmt {NAME}");
    for snapshot in [
        host("web01", &line),
        fleet(vec![host("a", &line), host("b", &line)]),
    ] {
        let mut session = RefineSession::new(snapshot);
        let cases = [
            ("nosmt".to_string(), R::NamesDiffer { name: NAME.into() }),
            (format!("{NAME}=replacement"), R::RedactionPlaceholder),
            (NAME.to_string(), R::RedactionPlaceholder),
        ];
        for (content, want) in &cases {
            let err = session.apply(edit(NAME, content)).unwrap_err();
            assert!(refused(&err, NAME, want), "{content:?}: {err:?}");
        }
        assert!(session.undo().is_err(), "nothing was recorded");
    }
}

/// Discarding a typed value returns the row to its default; a host's
/// value cannot be discarded, and any other hash is unknown.
#[test]
fn discard() {
    for snapshot in both_kinds() {
        let mut session = RefineSession::new(snapshot);
        session.apply(edit("hugepages", "hugepages=4096")).unwrap();
        session.apply(discard_op("hugepages", &["4096"])).unwrap();
        let row = tally(&session, "hugepages");
        assert_eq!(row.selected, ArgumentSelection::Observed(value(&["1024"])));
        assert!(row.disposition.is_included(), "{row:?}");
        assert_eq!(
            shipped(&session, "hugepages"),
            set("hugepages", &[Some("1024")])
        );

        let err = session
            .apply(discard_op("hugepages", &["1024"]))
            .unwrap_err();
        assert!(matches!(err, RefineError::BadRequest(_)), "{err:?}");
        let err = session.apply(discard_op("hugepages", &["9"])).unwrap_err();
        assert!(matches!(err, RefineError::UnknownTarget(_)), "{err:?}");
    }
}

/// The `opt=a"b` row (spec § 10): `opt=good` typed and included cannot
/// be discarded, which would leave an included row it cannot write; after
/// the switch is turned off the discard succeeds and the row is excluded
/// with `opt=a"b` selected and counted. The same holds on a reopened
/// export.
#[test]
fn discard_unwritable() {
    let unwritable_fleet = || {
        fleet(vec![
            host("a", "nosmt opt=a\"b"),
            host("b", "nosmt opt=a\"b"),
        ])
    };
    let refusal = KernelArgumentRefusal::DiscardUnwritable {
        name: "opt".into(),
        value: "opt=a\"b".into(),
    };
    for reopen in [false, true] {
        for snapshot in [single(), unwritable_fleet()] {
            let mut session = RefineSession::new(snapshot);
            session.apply(edit("opt", "opt=good")).unwrap();
            session.apply(set_include("opt", true)).unwrap();
            if reopen {
                session = reopened(&session);
            }
            let before = kernel(&session);
            let err = session.apply(discard_op("opt", &["good"])).unwrap_err();
            assert!(refused(&err, "opt", &refusal), "{err:?}");
            assert_eq!(kernel(&session), before);
            assert_eq!(shipped(&session, "opt"), set("opt", &[Some("good")]));
            if !reopen {
                // The refused discard left no step: undo takes back the
                // include, and redo restores it.
                session.undo().unwrap();
                assert!(!tally(&session, "opt").disposition.is_included());
                session.redo().unwrap();
                assert_eq!(kernel(&session), before);
            }

            session.apply(set_include("opt", false)).unwrap();
            session.apply(discard_op("opt", &["good"])).unwrap();
            let kernel = kernel(&session);
            let row = kernel
                .argument_tallies
                .iter()
                .find(|t| t.name == "opt")
                .unwrap();
            assert_eq!(row.selected, ArgumentSelection::Observed(value(&["a\"b"])));
            assert!(!row.disposition.is_included(), "{row:?}");
            assert_eq!(kargs_plan(&kernel).unwritable, 1);
        }
    }
}

/// Typing a writable value on an unwritable row lets it be included.
#[test]
fn typed_unwritable_repair() {
    let unwritable_fleet = fleet(vec![
        host("a", "nosmt opt=a\"b"),
        host("b", "nosmt opt=a\"b"),
    ]);
    for snapshot in [single(), unwritable_fleet] {
        let mut session = RefineSession::new(snapshot);
        assert_eq!(kargs_plan(&kernel(&session)).unwritable, 1);
        session.apply(edit("opt", "opt=good")).unwrap();
        session.apply(set_include("opt", true)).unwrap();
        assert_eq!(kargs_plan(&kernel(&session)).unwritable, 0);
        assert_eq!(shipped(&session, "opt"), set("opt", &[Some("good")]));
    }
}

/// A typed value in a reopened export is the row's typed value: it can
/// be discarded, replaced, and undone and redone, keeping the include
/// and the reason.
#[test]
fn seeded_typed_value() {
    for snapshot in both_kinds() {
        let mut session = RefineSession::new(snapshot);
        session.apply(edit("hugepages", "hugepages=4096")).unwrap();

        let mut again = reopened(&session);
        assert_eq!(
            tally(&again, "hugepages").selected,
            ArgumentSelection::Typed(value(&["4096"]))
        );
        again.apply(edit("hugepages", "hugepages=8192")).unwrap();
        assert_eq!(
            tally(&again, "hugepages").selected,
            ArgumentSelection::Typed(value(&["8192"]))
        );
        assert_eq!(
            shipped(&again, "hugepages"),
            set("hugepages", &[Some("8192")])
        );

        let mut reopened = reopened(&session);
        let disposition = tally(&reopened, "hugepages").disposition;
        reopened.apply(discard_op("hugepages", &["4096"])).unwrap();
        assert_eq!(
            shipped(&reopened, "hugepages"),
            set("hugepages", &[Some("1024")])
        );
        reopened.undo().unwrap();
        let row = tally(&reopened, "hugepages");
        assert_eq!(row.selected, ArgumentSelection::Typed(value(&["4096"])));
        assert_eq!(row.disposition, disposition);
        reopened.redo().unwrap();
        let row = tally(&reopened, "hugepages");
        assert_eq!(row.selected, ArgumentSelection::Observed(value(&["1024"])));
        assert_eq!(row.disposition, disposition);
    }
}

/// A typed selection gives `minority_winner` at no host and no tie, and
/// leaves every host's count as it was (kernel argument rows spec § 6.5).
#[test]
fn typed_selection_advisory() {
    let mut session = RefineSession::new(five_hosts());
    let before = tally(&session, "hugepages");
    session.apply(edit("hugepages", "hugepages=4096")).unwrap();
    let row = tally(&session, "hugepages");
    assert_eq!(row.values, before.values);
    assert_eq!(row.aggregate, before.aggregate);
    let advisories = row.advisories(5);
    assert!(
        advisories.contains(&CarryAdvisory::MinorityWinner {
            winner_hosts: 0,
            total: 5
        }),
        "{advisories:?}"
    );
    assert!(
        !advisories
            .iter()
            .any(|a| matches!(a, CarryAdvisory::TiedWinner { .. })),
        "{advisories:?}"
    );
}
