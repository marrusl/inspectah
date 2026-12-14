//! The kernel argument rows' ops (kernel argument rows spec § 4.4 to
//! § 4.6, § 6.1, § 6.4): `SetInclude` and `SelectVariant` on a single
//! host and a fleet, the refusals each returns, and a fleet's `cmdline`
//! following the rows. Every snapshot here is decided as the scan or
//! `inspectah aggregate` writes it, and written and read back.

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::kernelboot::{ArgumentSelection, ArgumentTally, KernelBootSection};
use inspectah_core::types::os::OsRelease;
use inspectah_pipeline::defaults::{decide_fleet, decide_host};
use inspectah_pipeline::render::configtree::kargs_plan;
use inspectah_refine::aggregate::variant_ops::value_option_hash;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, KernelArgumentRefusal, RefineError, RefinementOp};

fn written_and_read(snapshot: &InspectionSnapshot) -> InspectionSnapshot {
    let json = snapshot.to_validated_json().expect("the snapshot writes");
    InspectionSnapshot::load(&json).expect("the snapshot reads back")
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

/// The kernel section the session would export.
fn kernel(session: &RefineSession) -> KernelBootSection {
    session
        .export_plan(session.generation())
        .expect("the session exports")
        .projected()
        .kernel_boot
        .clone()
        .expect("a kernel section")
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
            if *item_id == arg(name) && refusal == want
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
