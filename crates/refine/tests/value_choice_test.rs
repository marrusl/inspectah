//! A fleet's value choices and its file-context override (convergence
//! spec § 6.8, § 9.1, § 9.2; decisions 40, 41, 43, 53): the default target
//! and the active tuned profile offer each value the hosts hold, a
//! selection writes the complete stored value where the render reads it,
//! keeps the row's include and reason and sets `edited`; a file-context
//! rule that hosts set differently is excluded at `warn` and its include
//! carries the acknowledgement. Every fleet here is merged from serialized
//! host snapshots and decided by the fleet pass, as `inspectah aggregate`
//! writes it.

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::declined::{DeclinedAction, DeclinedReason, IncludeFile};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::InstalledGroup;
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, FcontextRuleKey, SelinuxContext, SelinuxSection,
};
use inspectah_core::types::units::{
    DefaultTarget, TargetUnit, UnitFragment, UnitName, UnitSection, UnitSubject,
};
use inspectah_refine::aggregate::variant_ops::value_option_hash;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ContentHash, ItemId, RefineError, RefinementOp};

const LOCAL_TARGET: &str = "/etc/systemd/system/custom.target";
const SHADOW_TARGET: &str = "/etc/systemd/system/graphical.target";
const SPEC: &str = "/srv/www(/.*)?";

fn name(unit: &str) -> UnitName {
    unit.to_owned().try_into().expect("a unit name")
}

fn target(unit: &str, fragment: UnitFragment) -> TargetUnit {
    TargetUnit::try_from(UnitSubject::new(name(unit), fragment).expect("a subject"))
        .expect("a target")
}

fn vendor(unit: &str) -> TargetUnit {
    target(
        unit,
        UnitFragment::Vendor {
            file: name(unit),
            owning_package: Some("systemd".into()),
        },
    )
}

fn local(unit: &str) -> TargetUnit {
    target(unit, UnitFragment::Local { file: name(unit) })
}

fn shadowed(unit: &str) -> TargetUnit {
    target(
        unit,
        UnitFragment::Shadowed {
            file: name(unit),
            owning_package: Some("systemd".into()),
        },
    )
}

fn context(type_: &str) -> SelinuxContext {
    SelinuxContext {
        user: "system_u".into(),
        role: "object_r".into(),
        type_: type_.into(),
        level: Some("s0".into()),
    }
}

fn label(type_: &str) -> FcontextRule {
    FcontextRule::Label {
        spec: SPEC.into(),
        file_type: FcontextFileType::All,
        context: context(type_),
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

fn unit_file(path: &str) -> ConfigFileEntry {
    ConfigFileEntry {
        path: path.into(),
        kind: ConfigFileKind::Unowned,
        content: "[Unit]\nDescription=Site target\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// One host: its default target, its tuned profile (none when empty), its
/// file-context label (none when `None`) and its config rows.
fn host(
    hostname: &str,
    default_target: TargetUnit,
    tuned: &str,
    fcontext: Option<&str>,
    files: Vec<ConfigFileEntry>,
) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.meta
        .insert("hostname".into(), serde_json::json!(hostname));
    snap.os_release = Some(OsRelease {
        version_id: "9.4".into(),
        ..Default::default()
    });
    snap.units = Some(UnitSection {
        default_target: Some(DefaultTarget {
            target: default_target,
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }),
        ..Default::default()
    });
    snap.kernel_boot = Some(KernelBootSection {
        tuned_active: tuned.into(),
        tuned_disposition: Disposition::from_bool(!tuned.is_empty()),
        ..Default::default()
    });
    snap.selinux = Some(SelinuxSection {
        fcontext_rules: fcontext.into_iter().map(label).collect(),
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        files,
        ..Default::default()
    });
    snap
}

fn written_and_read(snapshot: &InspectionSnapshot) -> InspectionSnapshot {
    let json = crate::own_base::with_own_base(snapshot.clone())
        .to_validated_json()
        .expect("the snapshot writes");
    InspectionSnapshot::load(&json).expect("the snapshot reads back")
}

/// The fleet of `hosts`, merged, decided, written and read back.
fn fleet(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let hosts = hosts.iter().map(written_and_read).collect();
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    written_and_read(&inspectah_pipeline::defaults::decide_fleet(facts))
}

/// Three hosts: two set `multi-user.target` and the site profile
/// `site-throughput`, one sets `graphical.target` and `site-latency`.
fn value_fleet() -> InspectionSnapshot {
    fleet(vec![
        host(
            "a",
            vendor("multi-user.target"),
            "site-throughput",
            None,
            vec![],
        ),
        host(
            "b",
            vendor("multi-user.target"),
            "site-throughput",
            None,
            vec![],
        ),
        host(
            "c",
            vendor("graphical.target"),
            "site-latency",
            None,
            vec![],
        ),
    ])
}

fn select(item_id: ItemId, target: ContentHash) -> RefinementOp {
    RefinementOp::SelectVariant {
        item_id,
        target,
        acknowledged: false,
    }
}

fn set_include(item_id: ItemId, include: bool, acknowledged: bool) -> RefinementOp {
    RefinementOp::SetInclude {
        item_id,
        include,
        acknowledged,
    }
}

fn preview(session: &RefineSession) -> String {
    session.view().containerfile_preview.clone()
}

fn default_target(snap: &InspectionSnapshot) -> &DefaultTarget {
    snap.units
        .as_ref()
        .and_then(|u| u.default_target.as_ref())
        .expect("a default target")
}

fn tuned(snap: &InspectionSnapshot) -> (String, Disposition) {
    let kb = snap.kernel_boot.as_ref().expect("kernel_boot");
    (kb.tuned_active.clone(), kb.tuned_disposition.clone())
}

fn active_profile_line(profile: &str) -> String {
    format!("RUN echo \"{profile}\" > /etc/tuned/active_profile")
}

/// Each row takes the most prevalent value and lists every value; a
/// selection of the other value ships it once the row is included, keeps
/// the row's include and reason and sets `edited`; undo returns to the
/// most prevalent value.
#[test]
fn a_selected_value_ships_once_the_row_is_included() {
    let snap = value_fleet();
    let mut session = RefineSession::new(snap.clone());
    let opened = default_target(&snap).clone();
    assert_eq!(opened.target, vendor("multi-user.target"));
    let values = opened.values.clone().expect("a fleet lists its values");
    assert_eq!(
        values
            .iter()
            .map(|v| (v.value.clone(), v.hosts.clone()))
            .collect::<Vec<_>>(),
        [
            (vendor("multi-user.target"), vec!["a".into(), "b".into()]),
            (vendor("graphical.target"), vec!["c".to_string()]),
        ]
    );
    assert!(opened.disposition.is_included(), "{:?}", opened.disposition);
    assert!(preview(&session).contains("set-default -- multi-user.target"));
    let (profile, disposition) = tuned(&snap);
    assert_eq!(profile, "site-throughput");
    assert!(disposition.is_included(), "{disposition:?}");

    session
        .apply(select(
            ItemId::DefaultTarget,
            value_option_hash(&vendor("graphical.target")),
        ))
        .expect("a listed value is selected");
    session
        .apply(select(
            ItemId::TunedSelection,
            value_option_hash(&"site-latency".to_string()),
        ))
        .expect("a listed profile is selected");

    let projected = session.snapshot_projected();
    let selected = default_target(&projected);
    assert_eq!(selected.target, vendor("graphical.target"));
    assert_eq!(
        selected.disposition,
        Disposition::Decided {
            include: true,
            reason: None,
            edited: true
        },
        "the include is kept and the selection is an edit"
    );
    assert_eq!(selected.values, opened.values, "the values are unchanged");
    let (profile, disposition) = tuned(&projected);
    assert_eq!(profile, "site-latency");
    assert!(
        matches!(
            disposition,
            Disposition::Decided {
                include: true,
                edited: true,
                ..
            }
        ),
        "{disposition:?}"
    );
    let text = preview(&session);
    assert!(text.contains("set-default -- graphical.target"), "{text}");
    assert!(!text.contains("multi-user.target"), "{text}");
    assert!(
        text.contains(&active_profile_line("site-latency")),
        "{text}"
    );

    session.undo().expect("undo the profile");
    session.undo().expect("undo the target");
    let text = preview(&session);
    assert!(text.contains("set-default -- multi-user.target"), "{text}");
    assert!(
        text.contains(&active_profile_line("site-throughput")),
        "{text}"
    );
}

/// A selection while the row is excluded leaves it excluded, keeps its
/// reason and sets `edited`, in either order of the two ops; including the
/// row afterwards ships the selected value. A stock profile selected by
/// rule stays excluded with `stock_tuned_profile`.
#[test]
fn a_selection_on_an_excluded_row_keeps_it_excluded() {
    let snap = fleet(vec![
        host(
            "a",
            vendor("multi-user.target"),
            "virtual-guest",
            None,
            vec![],
        ),
        host(
            "b",
            vendor("multi-user.target"),
            "virtual-guest",
            None,
            vec![],
        ),
        host(
            "c",
            vendor("multi-user.target"),
            "site-latency",
            None,
            vec![],
        ),
    ]);
    let (profile, disposition) = tuned(&snap);
    assert_eq!(profile, "virtual-guest", "the most prevalent value");
    assert_eq!(
        disposition,
        Disposition::decided(false, Some(DefaultReason::StockTunedProfile)),
        "a stock profile keeps its default exclusion"
    );
    let site = value_option_hash(&"site-latency".to_string());

    for exclude_first in [false, true] {
        let mut session = RefineSession::new(snap.clone());
        if exclude_first {
            // An exclusion of an excluded row changes nothing and is not
            // recorded; the selection still keeps the row excluded.
            session
                .apply(set_include(ItemId::TunedSelection, false, false))
                .expect("the exclusion applies");
        }
        session
            .apply(select(ItemId::TunedSelection, site.clone()))
            .expect("the selection applies");
        let (profile, disposition) = tuned(&session.snapshot_projected());
        assert_eq!(profile, "site-latency");
        assert_eq!(
            disposition,
            Disposition::Decided {
                include: false,
                reason: Some(DefaultReason::StockTunedProfile),
                edited: true,
            },
            "exclude first: {exclude_first}"
        );
        assert!(!preview(&session).contains("/etc/tuned/active_profile"));

        session
            .apply(set_include(ItemId::TunedSelection, true, false))
            .expect("the include applies with no acknowledgement");
        assert!(
            preview(&session).contains(&active_profile_line("site-latency")),
            "{}",
            preview(&session)
        );
    }
}

/// A value no host has is an unknown target (422), and on a single host,
/// whose row lists no values, a selection is a request the row does not
/// accept (400). `EditVariant` and `DiscardVariant` name neither row
/// (400): a value row has no content.
#[test]
fn value_rows_refuse_unknown_values_edits_and_discards() {
    let mut session = RefineSession::new(value_fleet());
    for item_id in [ItemId::DefaultTarget, ItemId::TunedSelection] {
        let err = session
            .apply(select(
                item_id.clone(),
                value_option_hash(&"rescue.target".to_string()),
            ))
            .expect_err("no host holds it");
        assert!(matches!(err, RefineError::UnknownTarget(_)), "{err:?}");

        let err = session
            .apply(RefinementOp::EditVariant {
                item_id: item_id.clone(),
                content: "graphical.target".into(),
                based_on: None,
                acknowledged: false,
            })
            .expect_err("no content to edit");
        assert!(matches!(err, RefineError::BadRequest(_)), "{err:?}");

        let err = session
            .apply(RefinementOp::DiscardVariant {
                item_id: item_id.clone(),
                variant: value_option_hash(&vendor("graphical.target")),
                acknowledged: false,
            })
            .expect_err("no variant to discard");
        assert!(matches!(err, RefineError::BadRequest(_)), "{err:?}");
    }
    assert!(session.ops_history().is_empty(), "nothing is recorded");

    let single = host(
        "solo",
        vendor("graphical.target"),
        "site-latency",
        None,
        vec![],
    );
    let mut session = RefineSession::new(single);
    for (item_id, hash) in [
        (
            ItemId::DefaultTarget,
            value_option_hash(&vendor("graphical.target")),
        ),
        (
            ItemId::TunedSelection,
            value_option_hash(&"site-latency".to_string()),
        ),
    ] {
        let err = session
            .apply(select(item_id, hash))
            .expect_err("a single host lists no values");
        assert!(matches!(err, RefineError::BadRequest(_)), "{err:?}");
    }
}

/// The value-row `edited` rule, the same as every variant kind's:
/// selecting the value the row already ships, and nothing else, leaves it
/// unedited; once a selection changed the value, the row stays edited
/// when a later one selects the first value back; and undo replays the
/// selections that remain, down to none.
fn assert_value_row_edited_rule(
    item_id: ItemId,
    shipped: ContentHash,
    other: ContentHash,
    edited: fn(&InspectionSnapshot) -> bool,
) {
    let mut session = RefineSession::new(value_fleet());
    session
        .apply(select(item_id.clone(), shipped.clone()))
        .expect("the shipped value is selected");
    assert!(
        !edited(&session.snapshot_projected()),
        "{item_id:?}: the shipped value selected"
    );

    let mut session = RefineSession::new(value_fleet());
    session
        .apply(select(item_id.clone(), other))
        .expect("the other value is selected");
    assert!(
        edited(&session.snapshot_projected()),
        "{item_id:?}: the other value selected"
    );
    session
        .apply(select(item_id.clone(), shipped))
        .expect("the first value is selected back");
    assert!(
        edited(&session.snapshot_projected()),
        "{item_id:?}: the first value selected back"
    );
    session.undo().expect("undo the selection back");
    assert!(
        edited(&session.snapshot_projected()),
        "{item_id:?}: the selection back undone"
    );
    session.undo().expect("undo the first selection");
    assert!(
        !edited(&session.snapshot_projected()),
        "{item_id:?}: both selections undone"
    );
}

fn is_edited(disposition: &Disposition) -> bool {
    matches!(disposition, Disposition::Decided { edited: true, .. })
}

#[test]
fn the_default_target_row_stays_edited_once_its_value_changed() {
    assert_value_row_edited_rule(
        ItemId::DefaultTarget,
        value_option_hash(&vendor("multi-user.target")),
        value_option_hash(&vendor("graphical.target")),
        |s| is_edited(&default_target(s).disposition),
    );
}

#[test]
fn the_tuned_row_stays_edited_once_its_value_changed() {
    assert_value_row_edited_rule(
        ItemId::TunedSelection,
        value_option_hash(&"site-throughput".to_string()),
        value_option_hash(&"site-latency".to_string()),
        |s| is_edited(&tuned(s).1),
    );
}

/// "Exclude all" turns the switch off and leaves the selection alone.
#[test]
fn excluding_a_value_row_keeps_its_selection() {
    let mut session = RefineSession::new(value_fleet());
    session
        .apply(select(
            ItemId::TunedSelection,
            value_option_hash(&"site-latency".to_string()),
        ))
        .expect("the selection applies");
    session
        .apply_batch(vec![set_include(ItemId::TunedSelection, false, false)])
        .expect("the exclusion applies");
    let (profile, disposition) = tuned(&session.snapshot_projected());
    assert_eq!(profile, "site-latency", "the selection is kept");
    assert!(!disposition.is_included());
    assert!(!preview(&session).contains("/etc/tuned/active_profile"));
}

/// An alternate default target is selected whole, its fragment included:
/// a local target and a shadowed one keep their `TargetUnit` through
/// serialization and load, and reach the planner, which declines a target
/// whose unit file the export does not stage and sets it once the file is
/// included.
#[test]
fn an_alternate_target_reaches_the_planner_with_its_fragment() {
    let snap = fleet(vec![
        host("a", vendor("multi-user.target"), "", None, vec![]),
        host("b", vendor("multi-user.target"), "", None, vec![]),
        host(
            "c",
            local("custom.target"),
            "",
            None,
            vec![unit_file(LOCAL_TARGET)],
        ),
        host(
            "d",
            shadowed("graphical.target"),
            "",
            None,
            vec![unit_file(SHADOW_TARGET)],
        ),
    ]);
    // Each unit file is on one host of four, so the fleet excludes it.
    let file_included = |snap: &InspectionSnapshot, path: &str| {
        snap.config
            .as_ref()
            .expect("config")
            .files
            .iter()
            .any(|f| f.path == path && f.disposition.is_included())
    };
    assert!(!file_included(&snap, LOCAL_TARGET));
    assert!(!file_included(&snap, SHADOW_TARGET));

    for (selected, file) in [
        (local("custom.target"), LOCAL_TARGET),
        (shadowed("graphical.target"), SHADOW_TARGET),
    ] {
        let mut session = RefineSession::new(snap.clone());
        session
            .apply(select(ItemId::DefaultTarget, value_option_hash(&selected)))
            .expect("the alternate target is selected");
        let reloaded = written_and_read(&session.snapshot_projected());
        assert_eq!(
            default_target(&reloaded).target,
            selected,
            "the whole TargetUnit survives serialization and load"
        );

        let view = session
            .decisions()
            .default_target
            .clone()
            .expect("a default target row");
        assert_eq!(view.target, *selected.name().as_unit_name());
        let declined = view.declined.expect("the unit file is not staged");
        assert_eq!(
            declined.reason,
            DeclinedReason::UnitFileNotInExport {
                action: DeclinedAction::SetDefault,
                path: file.into(),
                include: IncludeFile::UnderConfigurationFiles,
            },
            "{selected:?}"
        );
        let name = selected.name().as_unit_name().as_str().to_owned();
        assert!(
            !preview(&session).contains(&format!("set-default -- {name}")),
            "{}",
            preview(&session)
        );

        session
            .apply(set_include(
                ItemId::Config { path: file.into() },
                true,
                false,
            ))
            .expect("the unit file is included");
        let view = session.decisions().default_target.clone().expect("a row");
        assert_eq!(view.declined, None, "{selected:?}");
        assert!(
            preview(&session).contains(&format!("set-default -- {name}")),
            "{}",
            preview(&session)
        );
    }
}

/// Precedence row 8 (spec § 12.1): four hosts hold one file-context key,
/// two with context X, one with Y and one without the rule. The rule is
/// excluded with `value_differs_across_hosts` at `warn`, shows 3/4 and each
/// value with its hosts; an unacknowledged include is refused, an
/// acknowledged one includes X, and a repo cascade or a group switch that
/// includes leaves it unchanged.
#[test]
fn a_differing_file_context_rule_is_included_only_with_the_acknowledgement() {
    const X: &str = "httpd_sys_content_t";
    const Y: &str = "httpd_sys_rw_content_t";
    let mut snap = fleet(vec![
        host("h1", vendor("multi-user.target"), "", Some(X), vec![]),
        host("h2", vendor("multi-user.target"), "", Some(X), vec![]),
        host("h3", vendor("multi-user.target"), "", Some(Y), vec![]),
        host("h4", vendor("multi-user.target"), "", None, vec![]),
    ]);
    let rule = snap.selinux.as_ref().expect("selinux").fcontext_rules[0].clone();
    let FcontextRule::Label {
        context: kept,
        disposition,
        aggregate,
        values,
        ..
    } = &rule
    else {
        panic!("a label rule: {rule:?}")
    };
    assert_eq!(kept, &context(X), "the most prevalent value is kept");
    assert_eq!(
        disposition,
        &Disposition::Decided {
            include: false,
            reason: Some(DefaultReason::ValueDiffersAcrossHosts),
            edited: false,
        }
    );
    let aggregate = aggregate.as_ref().expect("prevalence");
    assert_eq!(
        (aggregate.aggregate_count, aggregate.total),
        (Some(3), 4),
        "3/4"
    );
    let values = values.as_ref().expect("values");
    assert_eq!(
        values.iter().map(|v| v.hosts.clone()).collect::<Vec<_>>(),
        [vec!["h1".to_string(), "h2".into()], vec!["h3".into()]]
    );
    let key = FcontextRuleKey::Path {
        spec: SPEC.into(),
        file_type: FcontextFileType::All,
    };
    assert_eq!(rule.key(), Some(key.clone()));
    let id = ItemId::FcontextRule { key };

    // A repo turned off and a group whose packages are excluded, so both
    // switches change something.
    let mut rpm = inspectah_refine_test_rpm();
    rpm.installed_groups = Some(vec![InstalledGroup {
        name: "Web Server".into(),
        members: vec!["httpd".into()],
        ..Default::default()
    }]);
    snap.rpm = Some(rpm);
    let rule_disposition = |session: &RefineSession| {
        session
            .snapshot_projected()
            .selinux
            .expect("selinux")
            .fcontext_rules[0]
            .disposition()
            .cloned()
    };

    // The Containerfile preview's SELinux `RUN` holds the rule's command.
    let mut session = RefineSession::new(snap);
    let semanage = format!("semanage fcontext -a -t {X} '{SPEC}'");
    let repo = ItemId::Repo {
        path: "epel".into(),
    };
    session
        .apply(set_include(repo.clone(), false, false))
        .expect("the repo is turned off");
    for cascade in [
        repo,
        ItemId::Group {
            name: "Web Server".into(),
        },
    ] {
        session
            .apply(set_include(cascade.clone(), true, true))
            .unwrap_or_else(|e| panic!("{cascade:?}: {e}"));
        assert_eq!(
            rule_disposition(&session),
            Some(disposition.clone()),
            "{cascade:?} leaves the rule unchanged"
        );
    }
    let steps = session.ops_history().len();

    let err = session
        .apply(set_include(id.clone(), true, false))
        .expect_err("the include needs the acknowledgement");
    assert!(
        matches!(&err, RefineError::WarnUnacknowledged(item) if *item == id),
        "{err:?}"
    );
    assert_eq!(session.ops_history().len(), steps, "nothing recorded");
    assert!(!preview(&session).contains(&semanage));

    session
        .apply(set_include(id.clone(), true, true))
        .expect("the acknowledged include applies");
    assert_eq!(
        rule_disposition(&session),
        Some(Disposition::Decided {
            include: true,
            reason: Some(DefaultReason::ValueDiffersAcrossHosts),
            edited: true,
        })
    );
    assert!(
        preview(&session).contains(&semanage),
        "{}",
        preview(&session)
    );
    assert!(!preview(&session).contains(Y), "{}", preview(&session));

    // An exclusion needs no acknowledgement.
    session
        .apply(set_include(id, false, false))
        .expect("the exclusion applies");
    assert!(!preview(&session).contains(&semanage));
}

/// An unparsed file-context line keeps the hosts that hold it through the
/// merge, has no key, and so no op can name it.
#[test]
fn an_unparsed_line_keeps_its_hosts_and_has_no_id() {
    let unparsed = |snap: &mut InspectionSnapshot| {
        snap.selinux
            .as_mut()
            .expect("selinux")
            .fcontext_rules
            .push(FcontextRule::Unparsed {
                raw: "/srv/legacy -z bogus_t".into(),
                hosts: None,
            });
    };
    let mut a = host("a", vendor("multi-user.target"), "", None, vec![]);
    let b = host("b", vendor("multi-user.target"), "", None, vec![]);
    let mut c = host("c", vendor("multi-user.target"), "", None, vec![]);
    unparsed(&mut a);
    unparsed(&mut c);
    let snap = fleet(vec![a, b, c]);
    let rules = &snap.selinux.as_ref().expect("selinux").fcontext_rules;
    assert_eq!(
        rules.as_slice(),
        [FcontextRule::Unparsed {
            raw: "/srv/legacy -z bogus_t".into(),
            hosts: Some(vec!["a".into(), "c".into()]),
        }]
    );
    assert_eq!(rules[0].key(), None, "no id names it");
    assert_eq!(rules[0].disposition(), None, "it has no disposition");
}

/// The packages of `make_snap_with_repos`, every one excluded, so a repo
/// cascade or a group switch that includes has something to include.
fn inspectah_refine_test_rpm() -> inspectah_core::types::rpm::RpmSection {
    let mut rpm = crate::helpers::make_snap_with_repos()
        .rpm
        .expect("the helper has an rpm section");
    for pkg in &mut rpm.packages_added {
        pkg.disposition = Disposition::excluded();
    }
    rpm
}
