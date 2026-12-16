//! A fleet merged from refined single-host exports (kernel argument rows
//! spec § 4.4, "A refined single host in a fleet"): each host's value is
//! the selection its own export ships, typed values included, and its
//! decision is counted as every other row's is.

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::cmdline::{kernel_args, kernel_name_eq};
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::{AggregatePrevalence, ValueEntry};
use inspectah_core::types::kernelboot::{ArgumentTally, KernelBootSection};
use inspectah_core::types::os::OsRelease;
use inspectah_pipeline::defaults::{decide_fleet, decide_host};
use inspectah_pipeline::render::configtree::kargs_plan;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, RefinementOp};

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

/// The snapshot `session` exports, reloaded as the next tool reads it.
fn exported(session: &RefineSession) -> InspectionSnapshot {
    let plan = session
        .export_plan(session.generation())
        .expect("the session exports");
    written_and_read(plan.projected())
}

/// `snapshot` refined by `ops` in a session, and exported.
fn refined(snapshot: InspectionSnapshot, ops: Vec<RefinementOp>) -> InspectionSnapshot {
    let mut session = RefineSession::new(snapshot);
    for op in ops {
        session.apply(op).expect("the op applies");
    }
    exported(&session)
}

fn hugepages() -> ItemId {
    ItemId::KernelArgument {
        name: "hugepages".into(),
    }
}

fn hugepages_row(snapshot: &InspectionSnapshot) -> ArgumentTally {
    snapshot
        .kernel_boot
        .as_ref()
        .expect("a kernel section")
        .argument_tallies
        .iter()
        .find(|t| t.name == "hugepages")
        .cloned()
        .expect("a hugepages row")
}

/// Host-a's exclusion vetoes the fleet row: it is excluded with no
/// host's reason, and the kargs.d entries leave `hugepages` out.
fn assert_hugepages_left_out(snapshot: &InspectionSnapshot) {
    assert_eq!(
        hugepages_row(snapshot).disposition,
        Disposition::decided(false, Some(DefaultReason::NotIncludedOnEveryHost))
    );
    let plan = kargs_plan(snapshot.kernel_boot.as_ref().expect("a kernel section"));
    let args = plan
        .written
        .iter()
        .flat_map(|entry| kernel_args(entry))
        .map(|arg| arg.name().to_string())
        .collect::<Vec<_>>();
    assert!(
        args.iter().any(|name| name == "nosmt"),
        "the other rows are written: {args:?}"
    );
    assert!(
        !args.iter().any(|name| kernel_name_eq(name, "hugepages")),
        "{args:?}"
    );
}

/// Three hosts refined in refine: one excludes `hugepages` by an edit,
/// one is untouched, one types `hugepages=4096`. The fleet lists the
/// typed value as its host's, counts each host's decision, and keeps the
/// counts across its own export and reopen.
#[test]
fn counts_from_refined_exports() {
    let line = "nosmt hugepages=1024";
    let hosts = vec![
        refined(
            host("host-a", line),
            vec![RefinementOp::SetInclude {
                item_id: hugepages(),
                include: false,
                acknowledged: false,
            }],
        ),
        refined(host("host-b", line), vec![]),
        refined(
            host("host-c", line),
            vec![RefinementOp::EditVariant {
                item_id: hugepages(),
                content: "hugepages=4096".into(),
                based_on: None,
                acknowledged: false,
            }],
        ),
    ];
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    let fleet = written_and_read(&decide_fleet(facts));
    let row = hugepages_row(&fleet);
    let value = |v: &str| vec![Some(v.to_string())];
    assert_eq!(
        row.values,
        vec![
            ValueEntry {
                value: value("1024"),
                hosts: vec!["host-a".into(), "host-b".into()],
            },
            ValueEntry {
                value: value("4096"),
                hosts: vec!["host-c".into()],
            },
        ]
    );
    let aggregate: AggregatePrevalence = row.aggregate.clone().expect("a fleet prevalence");
    assert_eq!(aggregate.count, 2);
    assert_eq!(aggregate.total, 3);
    assert_eq!(aggregate.included_on, 2, "{aggregate:?}");
    assert_eq!(aggregate.edited_on, 1, "{aggregate:?}");
    assert_eq!(aggregate.no_decision, 0, "{aggregate:?}");
    assert!(aggregate.reasons.is_empty(), "{aggregate:?}");
    assert_hugepages_left_out(&fleet);

    let reopened = exported(&RefineSession::new(fleet));
    let again = hugepages_row(&reopened);
    assert_eq!(again.values, row.values);
    assert_eq!(again.aggregate, row.aggregate);
    assert_hugepages_left_out(&reopened);
}
