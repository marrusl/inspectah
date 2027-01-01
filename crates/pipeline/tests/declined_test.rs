//! What a refine row says for a command the plan declined: every reason
//! through the catalog, with its exact sentence and commands.

use UnitAction::{Disable, Enable, Mask};
use inspectah_core::catalog;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::FlatpakApp;
use inspectah_core::types::finding::{AdvisoryType, Disposition};
use inspectah_core::types::units::{
    AlsoMember, CarriedUnit, InstanceNeedsUnknown, MemberLinks, SystemdDropIn, TargetUnit,
    TargetUnitName, UnitAction, UnitFragment, UnitName, UnitSection, UnitState, UnitStateChange,
    UnitSubject,
};
use inspectah_core::types::{ReportAdvisory, finding::ShadowType};
use inspectah_pipeline::render::configtree::staged_writes;
use inspectah_pipeline::render::declined::{
    Declined, declined_default_target, declined_generated, declined_unit,
};
use inspectah_pipeline::render::unit_plan::{
    AlsoUndo, AlsoWhy, ConfigGap, EvidenceChange, GeneratedDecline, GeneratedSource,
    OmissionReason, Reservation, also_advisory_lines,
};

const UNIT: &str = "app.service";
const UNIT_FILE: &str = "/etc/systemd/system/app.service";
const DROP_IN: &str = "/etc/systemd/system/app.service.d/10-app.conf";
const RUN_DROP_IN: &str = "/run/systemd/system/app.service.d/10-app.conf";
const CONF: &str = "/etc/app/main.conf";

fn name(unit: &str) -> UnitName {
    unit.to_owned().try_into().expect("a unit name")
}

/// `unit` as a default target of the host's own.
fn target(unit: &str) -> TargetUnitName {
    let subject = UnitSubject::new(name(unit), UnitFragment::Local { file: name(unit) })
        .expect("file is the unit");
    TargetUnit::try_from(subject)
        .expect("a target")
        .name()
        .clone()
}

/// How a test snapshot holds a file.
#[derive(Clone, Copy)]
enum Row {
    Config(bool),
    DropIn(bool),
    /// A config row whose content the scan did not capture.
    NotCaptured,
}

fn snapshot(rows: &[(&str, Row)]) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    let mut config = ConfigSection::default();
    let mut units = UnitSection::default();
    for (path, row) in rows {
        let content = "[Service]\nNice=5\n".to_owned();
        match row {
            Row::Config(include) => config.files.push(ConfigFileEntry {
                path: (*path).into(),
                content,
                disposition: Disposition::from_bool(*include),
                ..Default::default()
            }),
            Row::NotCaptured => config.files.push(ConfigFileEntry {
                path: (*path).into(),
                disposition: Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(AdvisoryType::ContentNotCaptured, "")),
                },
                ..Default::default()
            }),
            Row::DropIn(include) => units.drop_ins.push(SystemdDropIn {
                unit: UNIT.into(),
                path: (*path).into(),
                content,
                disposition: Disposition::from_bool(*include),
                shadow_type: path.ends_with(".service").then_some(ShadowType::FullShadow),
                ..Default::default()
            }),
        }
    }
    snap.config = Some(config);
    snap.units = Some(units);
    snap
}

fn on_unit(
    snap: &InspectionSnapshot,
    unit: &str,
    action: UnitAction,
    reason: &OmissionReason,
) -> Declined {
    declined_unit(snap, &staged_writes(snap), &name(unit), action, reason)
}

/// Fails to compile when [`OmissionReason`] gains a variant, and then
/// [`every_reason_has_its_sentence_and_commands`] needs a case for it.
fn variant(reason: &OmissionReason) -> usize {
    match reason {
        OmissionReason::PackageExcluded { .. } => 0,
        OmissionReason::NotInTargetImage { .. } => 1,
        OmissionReason::NotCarried { .. } => 2,
        OmissionReason::UnitFileNotStaged { .. } => 3,
        OmissionReason::InstallEvidenceChanged { .. } => 4,
        OmissionReason::DefaultTargetFileNotStaged { .. } => 5,
        OmissionReason::DefaultTargetFileStaged { .. } => 6,
        OmissionReason::DefaultTargetFileVariants { .. } => 7,
        OmissionReason::InstanceNeedsEvidenceChanged { .. } => 8,
        OmissionReason::StorageFileStaged { .. } => 9,
        OmissionReason::TargetNeedsUnit => 10,
        OmissionReason::TimerTriggerEvidenceChanged { .. } => 11,
        OmissionReason::TimerTriggerUnresolved => 12,
        OmissionReason::TimerTriggerNotStaged { .. } => 13,
        OmissionReason::MaskPathOccupied { .. } => 14,
        OmissionReason::GeneratedNameCollision { .. } => 15,
        OmissionReason::InstanceConfigNotStaged { .. } => 16,
        OmissionReason::InstanceNeedsUnknown { .. } => 17,
        OmissionReason::AlsoMember { .. } => 18,
    }
}
const VARIANTS: usize = 19;

fn also(
    why: AlsoWhy,
    verb: UnitAction,
    named: &[&str],
    further: Option<(AlsoWhy, &[&str])>,
    add: &[&str],
) -> OmissionReason {
    let names = |units: &[&str]| units.iter().map(|u| name(u)).collect::<Vec<_>>();
    OmissionReason::AlsoMember {
        member: name(named[0]),
        why,
        verb,
        named: names(named),
        further: further.map(|(why, units)| Box::new((why, names(units)))),
        add: names(add),
        undo: Box::new(AlsoUndo::Settles),
    }
}

/// `reason`, with `undo` as what its lines of the opposite verb would do.
fn undoing(mut reason: OmissionReason, set: AlsoUndo) -> OmissionReason {
    let OmissionReason::AlsoMember { undo, .. } = &mut reason else {
        panic!("{reason:?}");
    };
    **undo = set;
    reason
}

/// `snap` with a row that `action` stands for, for a unit of the package
/// `app` whose `Also=` reaches each of `members`.
fn with_members(
    mut snap: InspectionSnapshot,
    unit: &str,
    action: UnitAction,
    members: &[(&str, MemberLinks)],
) -> InspectionSnapshot {
    let subject = UnitSubject::new(
        name(unit),
        UnitFragment::Vendor {
            file: name(unit),
            owning_package: Some("app".into()),
        },
    )
    .expect("file is the unit");
    let state = match action {
        Enable => UnitState::Enabled,
        Disable => UnitState::Disabled,
        Mask => UnitState::Masked,
    };
    let carried = CarriedUnit::try_from(subject).expect("a carried unit");
    let mut change = UnitStateChange::new(carried, state, None).expect("a legal state");
    change.also = members
        .iter()
        .map(|(unit, links)| AlsoMember {
            unit: name(unit),
            links: *links,
            vendor_drop_ins: Vec::new(),
        })
        .collect();
    snap.units
        .get_or_insert_default()
        .state_changes
        .push(change);
    snap
}

/// Whatever `reason` is, its `enable` or `disable` comes with a warning that
/// names each `Also=` member the scan does not show to be in the state the
/// command leaves it in, and with none when they all agree. A rule 7 reason
/// names its members in the sentence, and a row with no command needs none.
fn assert_warned_by_its_members(
    snap: &InspectionSnapshot,
    action: UnitAction,
    reason: &OmissionReason,
    commands: &[&str],
) {
    use MemberLinks::{Inert, Installed, Other, Unlinked};
    let (agrees, differs) = match action {
        Enable => (Installed, Unlinked),
        Disable | Mask => (Unlinked, Installed),
    };
    let warning = |members| {
        let snap = with_members(snap.clone(), UNIT, action, members);
        let declined = on_unit(&snap, UNIT, action, reason);
        assert_eq!(declined.commands, commands, "{reason:?}");
        declined.warning.map(|w| catalog::sentence(&w))
    };
    let agree = [("a.path", agrees), ("b.path", Inert)];
    assert_eq!(warning(&agree), None, "{reason:?}");
    let offers = !commands.is_empty() && !matches!(reason, OmissionReason::AlsoMember { .. });
    let expected = offers.then(|| {
        format!(
            "Note: the {action} command also {action}s c.socket and d.socket, which the source \
             host may have set up differently. Compare each unit's state and its \
             links under /etc/systemd/system with the source host."
        )
    });
    let some_differ = [
        ("a.path", agrees),
        ("c.socket", differs),
        ("b.path", Inert),
        ("d.socket", Other),
    ];
    assert_eq!(warning(&some_differ), expected, "{reason:?}");
}

/// A host with `cups.service` on and `cups.socket` off, and no `cups` in the
/// image: the plan declines the row for its package, and the row says that
/// its command turns the socket on. With the socket on, it does not. On a
/// fleet the hosts' agreement is not known, so the member is always named.
#[test]
fn a_row_declined_for_its_package_names_the_units_its_command_also_enables() {
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;
    use inspectah_pipeline::render::unit_plan::plan_units;
    let warned = |links, fleet: bool| {
        let mut snap = with_members(
            InspectionSnapshot::new(),
            "cups.service",
            Enable,
            &[("cups.socket", links)],
        );
        snap.rpm = Some(Default::default());
        let staged = staged_writes(&snap);
        let plan = plan_units(&snap, &staged, &Default::default());
        let [(unit, action, reason)] = plan.declined.as_slice() else {
            panic!("{:?}", plan.declined);
        };
        assert!(
            matches!(reason, OmissionReason::NotInTargetImage { .. }),
            "{reason:?}"
        );
        let mut snap = snap.clone();
        if fleet {
            snap.aggregate_meta = Some(AggregateSnapshotMeta {
                label: "fleet".into(),
                host_count: 2,
                hostnames: vec!["a".into(), "b".into()],
                merged_at: String::new(),
                baseline_provisional: false,
                section_host_counts: Default::default(),
                hosts: Vec::new(),
            });
        }
        let declined = declined_unit(&snap, &staged_writes(&snap), unit, *action, reason);
        assert_eq!(
            declined.commands,
            [
                "RUN dnf install -y app",
                "RUN systemctl enable -- cups.service"
            ]
        );
        declined.warning.map(|w| catalog::sentence(&w))
    };
    let named = "Note: the enable command also enables cups.socket, which the source host may \
                 have set up differently. Compare each unit's state and its \
             links under /etc/systemd/system with the source host.";
    assert_eq!(warned(MemberLinks::Unlinked, false).as_deref(), Some(named));
    assert_eq!(warned(MemberLinks::Other, false).as_deref(), Some(named));
    assert_eq!(warned(MemberLinks::Installed, false), None);
    assert_eq!(warned(MemberLinks::Installed, true).as_deref(), Some(named));
}

/// Every reason, through the catalog, for each way its sentence can read.
/// A sentence that ends in a colon has commands, and no other has.
#[test]
fn every_reason_has_its_sentence_and_commands() {
    use MemberLinks::{Installed, Other, Unlinked};
    let package = |p: &str| p.to_owned();
    let path = |p: &str| p.to_owned();
    let missing = |p: &str| OmissionReason::InstallEvidenceChanged {
        path: p.to_owned(),
        how: EvidenceChange::Missing,
    };
    let config = |gap| OmissionReason::InstanceConfigNotStaged {
        path: CONF.into(),
        gap,
    };
    const ADD: &str = "RUN systemctl enable -- app.service";
    const ON_HOST: &str = "systemctl enable --now -- app.service";

    type Case<'a> = (
        UnitAction,
        OmissionReason,
        Vec<(&'a str, Row)>,
        &'a str,
        Vec<&'a str>,
    );
    let cases: Vec<Case> = vec![
        (
            Enable,
            OmissionReason::PackageExcluded {
                package: package("httpd"),
            },
            vec![],
            "Not enabled in the image: its package, httpd, is excluded. Include it under \
             Packages, or clear this box.",
            vec![],
        ),
        (
            Disable,
            OmissionReason::PackageExcluded {
                package: package("httpd"),
            },
            vec![],
            "Not disabled in the image: its package, httpd, is not there. Nothing is needed.",
            vec![],
        ),
        (
            Enable,
            OmissionReason::NotCarried {
                package: package("httpd"),
            },
            vec![],
            "Not enabled in the image: its package, httpd, is left out because nothing included \
             needs it. Include it under Packages, or clear this box.",
            vec![],
        ),
        (
            Mask,
            OmissionReason::NotCarried {
                package: package("httpd"),
            },
            vec![],
            "Not masked in the image: its package, httpd, is not there. Nothing is needed.",
            vec![],
        ),
        (
            Enable,
            OmissionReason::NotInTargetImage {
                package: package("httpd"),
            },
            vec![],
            "Not enabled in the image: its package, httpd, is not there. The install line needs a \
             repository that provides it, enabled in the image. Add:",
            vec!["RUN dnf install -y httpd", ADD],
        ),
        (
            Enable,
            OmissionReason::NotInTargetImage {
                package: package("a; reboot"),
            },
            vec![],
            "Not enabled in the image: its package, a; reboot, is not there. Install it, then \
             add:",
            vec![ADD],
        ),
        (
            Enable,
            OmissionReason::NotInTargetImage {
                package: package("--nogpgcheck"),
            },
            vec![],
            "Not enabled in the image: its package, --nogpgcheck, is not there. Install it, \
             then add:",
            vec![ADD],
        ),
        (
            Disable,
            OmissionReason::NotInTargetImage {
                package: package("httpd"),
            },
            vec![],
            "Not disabled in the image: its package, httpd, is not there. Nothing is needed.",
            vec![],
        ),
        (
            Enable,
            OmissionReason::UnitFileNotStaged {
                path: Some(path(UNIT_FILE)),
            },
            vec![(UNIT_FILE, Row::Config(false))],
            "Not enabled in the image: its unit file, /etc/systemd/system/app.service, is not in \
             the export. Include it under Configuration Files.",
            vec![],
        ),
        (
            Enable,
            OmissionReason::UnitFileNotStaged {
                path: Some(path(UNIT_FILE)),
            },
            vec![(UNIT_FILE, Row::NotCaptured)],
            "Not enabled in the image: its unit file, /etc/systemd/system/app.service, is not in \
             the export. Its row under Configuration Files says why.",
            vec![],
        ),
        (
            Enable,
            OmissionReason::UnitFileNotStaged {
                path: Some(path(UNIT_FILE)),
            },
            vec![],
            "Not enabled in the image: its unit file, /etc/systemd/system/app.service, is not in \
             the export. Copy it from the source host, then add:",
            vec![ADD],
        ),
        (
            Enable,
            OmissionReason::UnitFileNotStaged { path: None },
            vec![],
            "Not enabled in the image: no host's scan recorded its unit file. Check that the \
             image has the unit, then add:",
            vec![ADD],
        ),
        (
            Enable,
            missing(DROP_IN),
            vec![(DROP_IN, Row::DropIn(false))],
            "Not enabled in the image: /etc/systemd/system/app.service.d/10-app.conf changes \
             what starts it and is not in the export. Include that file.",
            vec![],
        ),
        (
            Enable,
            missing(DROP_IN),
            vec![(DROP_IN, Row::DropIn(true))],
            "Not enabled in the image: /etc/systemd/system/app.service.d/10-app.conf changes \
             what starts it and is not in the export. Its row on this page says why.",
            vec![],
        ),
        (
            Enable,
            missing(DROP_IN),
            vec![(DROP_IN, Row::Config(false))],
            "Not enabled in the image: /etc/systemd/system/app.service.d/10-app.conf changes \
             what starts it and is not in the export. Include it under Configuration Files.",
            vec![],
        ),
        (
            Disable,
            missing(RUN_DROP_IN),
            vec![],
            "Not disabled in the image: /run/systemd/system/app.service.d/10-app.conf changes \
             what starts it and is not in the export. Copy its settings into a drop-in under \
             /etc. Then add:",
            vec!["RUN systemctl disable -- app.service"],
        ),
        (
            Enable,
            OmissionReason::InstallEvidenceChanged {
                path: path(DROP_IN),
                how: EvidenceChange::Extra,
            },
            vec![(DROP_IN, Row::DropIn(true))],
            "Not enabled in the image: the export carries \
             /etc/systemd/system/app.service.d/10-app.conf, which this unit did not use where it \
             was scanned. Exclude that file.",
            vec![],
        ),
        (
            Enable,
            OmissionReason::InstallEvidenceChanged {
                path: path(DROP_IN),
                how: EvidenceChange::Extra,
            },
            vec![(DROP_IN, Row::Config(true))],
            "Not enabled in the image: the export carries \
             /etc/systemd/system/app.service.d/10-app.conf, which this unit did not use where it \
             was scanned. Exclude that file under Configuration Files.",
            vec![],
        ),
        (
            Enable,
            OmissionReason::InstallEvidenceChanged {
                path: path(UNIT_FILE),
                how: EvidenceChange::Variants,
            },
            vec![],
            "Not enabled in the image: the source hosts have different versions of \
             /etc/systemd/system/app.service, and the export carries one. Check that it suits \
             every host, then add:",
            vec![ADD],
        ),
        (
            Enable,
            OmissionReason::InstanceNeedsEvidenceChanged {
                path: path(RUN_DROP_IN),
                how: EvidenceChange::Missing,
            },
            vec![],
            "Not enabled in the image: /run/systemd/system/app.service.d/10-app.conf changes \
             which files it reads and is not in the export. Copy its settings into a drop-in \
             under /etc. Then add:",
            vec![ADD],
        ),
        (
            Enable,
            OmissionReason::InstanceNeedsEvidenceChanged {
                path: path(DROP_IN),
                how: EvidenceChange::Variants,
            },
            vec![],
            "Not enabled in the image: the source hosts have different versions of \
             /etc/systemd/system/app.service.d/10-app.conf, and the export carries one. Check \
             that it suits every host, then add:",
            vec![ADD],
        ),
        (
            Enable,
            OmissionReason::StorageFileStaged {
                path: path(UNIT_FILE),
            },
            vec![(UNIT_FILE, Row::Config(true))],
            "Not enabled in the image: the export carries another file for it, \
             /etc/systemd/system/app.service. Exclude that file under Configuration Files.",
            vec![],
        ),
        (
            Disable,
            OmissionReason::TargetNeedsUnit,
            vec![],
            "Not disabled in the image: the image needs it to boot or update. Nothing is needed.",
            vec![],
        ),
        (
            Enable,
            OmissionReason::TimerTriggerEvidenceChanged {
                path: path(DROP_IN),
            },
            vec![(DROP_IN, Row::DropIn(false))],
            "Not enabled in the image: /etc/systemd/system/app.service.d/10-app.conf sets which \
             unit this timer starts and is not in the export. Include that file.",
            vec![],
        ),
        (
            Enable,
            OmissionReason::TimerTriggerUnresolved,
            vec![],
            "Not enabled in the image: inspectah could not tell which unit this timer starts. \
             Check that the image has it, then add:",
            vec![ADD],
        ),
        (
            Enable,
            OmissionReason::TimerTriggerNotStaged {
                trigger: name(UNIT),
            },
            vec![(UNIT_FILE, Row::Config(false))],
            "Not enabled in the image: it starts app.service, and that unit's file, \
             /etc/systemd/system/app.service, is not in the export. Include it under \
             Configuration Files.",
            vec![],
        ),
        (
            Mask,
            OmissionReason::MaskPathOccupied {
                path: path(UNIT_FILE),
            },
            vec![(UNIT_FILE, Row::Config(true))],
            "Not masked in the image: the export carries /etc/systemd/system/app.service, and a \
             mask cannot replace a file. Exclude that file under Configuration Files.",
            vec![],
        ),
        (
            Mask,
            OmissionReason::MaskPathOccupied {
                path: path(UNIT_FILE),
            },
            vec![(UNIT_FILE, Row::DropIn(true))],
            "Not masked in the image: the export carries /etc/systemd/system/app.service, and a \
             mask cannot replace a file. Exclude that file.",
            vec![],
        ),
        (
            Enable,
            config(ConfigGap::Excluded),
            vec![(CONF, Row::Config(false))],
            "Not enabled in the image: its configuration, /etc/app/main.conf, is not in the \
             export. Include it under Configuration Files.",
            vec![],
        ),
        (
            Enable,
            config(ConfigGap::Redacted),
            vec![],
            "Not enabled in the image: redaction removed a secret from /etc/app/main.conf. Put \
             the real file on the deployed host, then run there:",
            vec![ON_HOST],
        ),
        (
            Enable,
            config(ConfigGap::NotCaptured),
            vec![],
            "Not enabled in the image: the scan has no copy of /etc/app/main.conf. Make sure the \
             deployed host has it, then run there:",
            vec![ON_HOST],
        ),
        (
            Enable,
            config(ConfigGap::NotInSnapshot),
            vec![],
            "Not enabled in the image: the scan has no copy of /etc/app/main.conf. Make sure the \
             deployed host has it, then run there:",
            vec![ON_HOST],
        ),
        (
            Enable,
            config(ConfigGap::FleetVariants),
            vec![],
            "Not enabled in the image: the source hosts have different versions of \
             /etc/app/main.conf, and the export carries one. Check that it suits every host, \
             then add:",
            vec![ADD],
        ),
        (
            Enable,
            OmissionReason::InstanceConfigNotStaged {
                path: path("/etc/app/../x.conf"),
                gap: ConfigGap::Unverifiable,
            },
            vec![],
            "Not enabled in the image: inspectah does not follow the .. in /etc/app/../x.conf. \
             Check that the image has that file, then add:",
            vec![ADD],
        ),
        (
            Enable,
            OmissionReason::InstanceNeedsUnknown {
                cause: InstanceNeedsUnknown::Uninterpretable {
                    key: "EnvironmentFile".into(),
                    path: path("/usr/lib/systemd/system/app@.service"),
                    line: 7,
                },
            },
            vec![],
            "Not enabled in the image: inspectah could not work out the file that \
             EnvironmentFile= names in /usr/lib/systemd/system/app@.service, line 7. Check that \
             the image has it, then add:",
            vec![ADD],
        ),
        (
            Enable,
            OmissionReason::InstanceNeedsUnknown {
                cause: InstanceNeedsUnknown::Unreadable {
                    path: path(RUN_DROP_IN),
                },
            },
            vec![],
            "Not enabled in the image: the scan could not read \
             /run/systemd/system/app.service.d/10-app.conf, which may name files this unit \
             needs. Check those files are in the image, then add:",
            vec![ADD],
        ),
        (
            Enable,
            also(
                AlsoWhy::LinksDiffer(Unlinked),
                Enable,
                &["a.socket", "b.path"],
                None,
                &["a.socket", "b.path"],
            ),
            vec![],
            "Not enabled in the image: that would also enable a.socket and b.path, which the \
             source host has off. Add these lines, then check each unit with systemctl \
             is-enabled:",
            vec![
                ADD,
                "RUN systemctl disable -- a.socket",
                "RUN systemctl disable -- b.path",
            ],
        ),
        (
            Disable,
            also(
                AlsoWhy::LinksDiffer(Installed),
                Disable,
                &["a.socket"],
                None,
                &["a.socket"],
            ),
            vec![],
            "Not disabled in the image: that would also disable a.socket, which the source host \
             has on. Add these lines, then check each unit with systemctl is-enabled:",
            vec![
                "RUN systemctl disable -- app.service",
                "RUN systemctl enable -- a.socket",
            ],
        ),
        (
            Enable,
            also(
                AlsoWhy::LinksDiffer(Other),
                Enable,
                &["a.socket"],
                Some((AlsoWhy::LinksDiffer(Unlinked), &["b.path"])),
                &["b.path"],
            ),
            vec![],
            "Not enabled in the image: that would also enable a.socket and b.path, which the \
             source host has set up differently. These lines do not match it exactly. Add them, \
             then compare each unit's state and its links under /etc/systemd/system on the \
             host and in the image:",
            vec![ADD, "RUN systemctl disable -- b.path"],
        ),
        // The scan cannot show what the second line also switches: the same
        // lines and check, and the sentence never claims more.
        (
            Enable,
            undoing(
                also(
                    AlsoWhy::LinksDiffer(Unlinked),
                    Enable,
                    &["a.socket"],
                    None,
                    &["a.socket"],
                ),
                AlsoUndo::NotRecorded(vec![name("a.socket")]),
            ),
            vec![],
            "Not enabled in the image: that would also enable a.socket, which the source host \
             has off. Add these lines, then check each unit with systemctl is-enabled:",
            vec![ADD, "RUN systemctl disable -- a.socket"],
        ),
        (
            Enable,
            undoing(
                also(
                    AlsoWhy::LinksDiffer(Unlinked),
                    Enable,
                    &["a.socket"],
                    None,
                    &["a.socket"],
                ),
                AlsoUndo::Disturbs,
            ),
            vec![],
            "Not enabled in the image: that would also enable a.socket, which the source host \
             has set up differently. These lines do not match it exactly. Add \
             them, then compare each unit's state and its links under /etc/systemd/system on \
             the host and in the image:",
            vec![ADD, "RUN systemctl disable -- a.socket"],
        ),
        // Only the members that lead back are named as switching together.
        (
            Enable,
            undoing(
                also(
                    AlsoWhy::LinksDiffer(Unlinked),
                    Enable,
                    &["a.socket", "b.path"],
                    None,
                    &["a.socket", "b.path"],
                ),
                AlsoUndo::LeadsBack(vec![name("a.socket")]),
            ),
            vec![],
            "Not enabled in the image: this unit switches together with a.socket, but the source \
             host has them in different states. Compare the links to each unit under \
             /etc/systemd/system on the host and in the image, then add or remove what differs.",
            vec![],
        ),
        (
            Disable,
            undoing(
                also(
                    AlsoWhy::LinksDiffer(Installed),
                    Disable,
                    &["a.socket"],
                    None,
                    &["a.socket"],
                ),
                AlsoUndo::LeadsBack(vec![name("a.socket")]),
            ),
            vec![],
            "Not disabled in the image: this unit switches together with a.socket, but the \
             source host has them in different states. Compare the links to each unit under \
             /etc/systemd/system on the host and in the image, then add or remove what differs.",
            vec![],
        ),
        // A member the image needs gets no line, so the lines fall short.
        (
            Enable,
            also(
                AlsoWhy::LinksDiffer(Unlinked),
                Enable,
                &["bootc-x.timer"],
                None,
                &["bootc-x.timer"],
            ),
            vec![],
            "Not enabled in the image: that would also enable bootc-x.timer, which the source \
             host has set up differently. These lines do not match it exactly. Add \
             them, then compare each unit's state and its links under /etc/systemd/system on \
             the host and in the image:",
            vec![ADD],
        ),
        (
            Enable,
            also(
                AlsoWhy::LinksDiffer(Other),
                Enable,
                &["a.socket"],
                None,
                &[],
            ),
            vec![],
            "Not enabled in the image: that would also enable a.socket, which the source host \
             has set up another way. Compare each unit's state and its links under \
             /etc/systemd/system on the host and in the image, then add what is missing.",
            vec![],
        ),
        (
            Enable,
            also(
                AlsoWhy::NeedsOwnRow,
                Enable,
                &["t@one.service"],
                Some((AlsoWhy::RowNotCarried, &["a.socket"])),
                &[],
            ),
            vec![],
            "Not enabled in the image: that would also enable a.socket, and this page does not. \
             Change that first, or clear this box.",
            vec![],
        ),
        (
            Disable,
            also(AlsoWhy::RowNotCarried, Disable, &["a.socket"], None, &[]),
            vec![],
            "Not disabled in the image: that would also disable a.socket, and this page does \
             not. Change that first, or clear this box.",
            vec![],
        ),
        (
            Enable,
            also(AlsoWhy::NeedsOwnRow, Enable, &["t@one.service"], None, &[]),
            vec![],
            "Not enabled in the image: that would also enable t@one.service, whose \
             configuration inspectah did not check. Check it, then add:",
            vec![ADD],
        ),
        (
            Disable,
            also(AlsoWhy::NeedsOwnRow, Disable, &["bootc-x.timer"], None, &[]),
            vec![],
            "Not disabled in the image: that would also disable bootc-x.timer, which the image \
             needs. If this unit must stay off, add:",
            vec!["RUN systemctl mask -- app.service"],
        ),
        // A mask fails on a file the export carries, so it is not offered.
        (
            Disable,
            also(AlsoWhy::NeedsOwnRow, Disable, &["bootc-x.timer"], None, &[]),
            vec![(UNIT_FILE, Row::Config(true))],
            "Not disabled in the image: that would also disable bootc-x.timer, which the image \
             needs. If this unit must stay off, remove the links that start it instead.",
            vec![],
        ),
        (
            Enable,
            also(
                AlsoWhy::InstallFile {
                    path: path(UNIT_FILE),
                },
                Enable,
                &[UNIT],
                None,
                &[],
            ),
            vec![],
            "Not enabled in the image: /etc/systemd/system/app.service affects which other units \
             switch with this one, and inspectah cannot confirm the list. Read that file, then \
             add:",
            vec![ADD],
        ),
        (
            Enable,
            also(AlsoWhy::FleetAggregate, Enable, &["a.socket"], None, &[]),
            vec![],
            "Not enabled in the image: that would also enable a.socket, and the source hosts may \
             not agree on those units. Check what the image should have, then add:",
            vec![ADD],
        ),
    ];

    let mut seen = [false; VARIANTS];
    for (action, reason, rows, sentence, commands) in cases {
        seen[variant(&reason)] = true;
        let declined = on_unit(&snapshot(&rows), UNIT, action, &reason);
        assert_eq!(catalog::sentence(&declined.reason), sentence, "{reason:?}");
        assert_eq!(declined.commands, commands, "{reason:?}");
        assert_eq!(
            sentence.ends_with(':'),
            !commands.is_empty(),
            "a colon introduces commands: {sentence}"
        );
        assert_warned_by_its_members(&snapshot(&rows), action, &reason, &commands);
    }

    // `tmp.mount` has a sentence of its own for its mask.
    let tmp = on_unit(
        &snapshot(&[]),
        "tmp.mount",
        Mask,
        &OmissionReason::TargetNeedsUnit,
    );
    assert_eq!(
        catalog::sentence(&tmp.reason),
        "Not masked in the image: /tmp would be read-only. Nothing is needed."
    );
    assert!(tmp.commands.is_empty());

    let default = target("lab.target");
    const TARGET_FILE: &str = "/etc/systemd/system/lab.target";
    const SET: &str = "RUN systemctl set-default -- lab.target";
    for (reason, rows, sentence, commands) in [
        (
            OmissionReason::DefaultTargetFileNotStaged {
                path: path(TARGET_FILE),
            },
            vec![(TARGET_FILE, Row::DropIn(false))],
            "Not set as the default target: its unit file, /etc/systemd/system/lab.target, is \
             not in the export. Include that file.",
            vec![],
        ),
        (
            OmissionReason::DefaultTargetFileStaged {
                path: path(TARGET_FILE),
            },
            vec![(TARGET_FILE, Row::Config(true))],
            "Not set as the default target: the export carries another file for it, \
             /etc/systemd/system/lab.target. Exclude that file under Configuration Files.",
            vec![],
        ),
        (
            OmissionReason::DefaultTargetFileVariants {
                path: path(TARGET_FILE),
            },
            vec![],
            "Not set as the default target: the source hosts have different versions of \
             /etc/systemd/system/lab.target, and the export carries one. Check that it suits \
             every host, then add:",
            vec![SET],
        ),
        (
            OmissionReason::NotInTargetImage {
                package: package("gdm"),
            },
            vec![],
            "Not set as the default target: its package, gdm, is not there. The install line needs \
             a repository that provides it, enabled in the image. Add:",
            vec!["RUN dnf install -y gdm", SET],
        ),
    ] {
        seen[variant(&reason)] = true;
        let snap = snapshot(&rows);
        let declined = declined_default_target(&snap, &staged_writes(&snap), &default, &reason);
        assert_eq!(catalog::sentence(&declined.reason), sentence, "{reason:?}");
        assert_eq!(declined.commands, commands, "{reason:?}");
    }

    const PROVISION: &str = "flatpak-provision.service";
    let collision = |reserved_by| OmissionReason::GeneratedNameCollision {
        name: name(PROVISION),
        reserved_by,
    };
    for (reason, sentence) in [
        (
            collision(Reservation::Row),
            "Flatpak applications are not installed on first boot: the scan found a unit named \
             flatpak-provision.service, and the export does not replace it. Exclude that unit \
             and its file to use the generated one.",
        ),
        (
            collision(Reservation::Inventory),
            "Flatpak applications are not installed on first boot: the scan found a unit named \
             flatpak-provision.service, and the export does not replace it. That unit has no row \
             to exclude. To install them, write a unit under another name.",
        ),
        (
            OmissionReason::UnitFileNotStaged {
                path: Some(path("/etc/systemd/system/flatpak-provision.service")),
            },
            "Flatpak applications are not installed on first boot: another file in the export \
             takes the place of /etc/systemd/system/flatpak-provision.service. Exclude that file \
             under Configuration Files.",
        ),
    ] {
        seen[variant(&reason)] = true;
        let snap = snapshot(&[]);
        let decline = GeneratedDecline {
            source: GeneratedSource::FlatpakProvisioning,
            unit: name(PROVISION),
            reason,
        };
        let declined = declined_generated(&snap, &staged_writes(&snap), &decline);
        assert_eq!(catalog::sentence(&declined.reason), sentence);
        assert!(declined.commands.is_empty());
    }
    assert_eq!(seen, [true; VARIANTS], "a reason has no case");
}

/// The one way the generated service's file is withheld with no name
/// collision: another file's path has it as a directory. The plan declines
/// the request as its file not staged, and the row's sentence says so.
#[test]
fn a_file_under_the_generated_units_path_blocks_it() {
    use inspectah_pipeline::render::unit_plan::plan_units;
    let mut snap = snapshot(&[(
        "/etc/systemd/system/flatpak-provision.service/x.conf",
        Row::Config(true),
    )]);
    snap.containers
        .get_or_insert_default()
        .flatpak_apps
        .push(FlatpakApp {
            app_id: "org.example.App".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
    let staged = staged_writes(&snap);
    let plan = plan_units(&snap, &staged, &Default::default());
    let [decline] = plan.generated_declined.as_slice() else {
        panic!("{:?}", plan.generated_declined);
    };
    assert_eq!(
        catalog::sentence(&declined_generated(&snap, &staged, decline).reason),
        "Flatpak applications are not installed on first boot: another file in the export takes \
         the place of /etc/systemd/system/flatpak-provision.service. Exclude that file under \
         Configuration Files."
    );
}

/// The commands a row shows for an `Also=` reason are the lines the
/// Containerfile's comment gives, in order.
#[test]
fn the_row_and_the_containerfile_give_the_same_commands() {
    use MemberLinks::{Installed, Other, Unlinked};
    let cases = [
        (
            Enable,
            also(
                AlsoWhy::LinksDiffer(Unlinked),
                Enable,
                &["a.socket"],
                None,
                &["a.socket"],
            ),
        ),
        (
            Disable,
            also(
                AlsoWhy::LinksDiffer(Installed),
                Disable,
                &["a.socket"],
                None,
                &["a.socket"],
            ),
        ),
        (
            Enable,
            also(
                AlsoWhy::LinksDiffer(Unlinked),
                Enable,
                &["bootc-x.timer", "b.path"],
                None,
                &["bootc-x.timer", "b.path"],
            ),
        ),
        (
            Enable,
            also(
                AlsoWhy::LinksDiffer(Other),
                Enable,
                &["a.socket"],
                None,
                &[],
            ),
        ),
        (
            Enable,
            undoing(
                also(
                    AlsoWhy::LinksDiffer(Unlinked),
                    Enable,
                    &["a.socket"],
                    None,
                    &["a.socket"],
                ),
                AlsoUndo::NotRecorded(vec![name("a.socket")]),
            ),
        ),
        (
            Disable,
            undoing(
                also(
                    AlsoWhy::LinksDiffer(Installed),
                    Disable,
                    &["a.socket"],
                    None,
                    &["a.socket"],
                ),
                AlsoUndo::LeadsBack(vec![name("a.socket")]),
            ),
        ),
        (
            Enable,
            also(
                AlsoWhy::InstallFile {
                    path: UNIT_FILE.into(),
                },
                Enable,
                &[UNIT],
                None,
                &[],
            ),
        ),
        (
            Disable,
            also(AlsoWhy::FleetAggregate, Disable, &["a.socket"], None, &[]),
        ),
    ];
    for (action, reason) in cases {
        for unit in [
            UNIT,
            r"dev-disk\x2dlab.service",
            "app@one.service",
            "-.slice",
        ] {
            let comment: Vec<String> = also_advisory_lines(&name(unit), action, &reason)
                .iter()
                .filter_map(|line| line.strip_prefix("#     "))
                .map(str::to_owned)
                .collect();
            let shown = on_unit(&snapshot(&[]), unit, action, &reason).commands;
            assert_eq!(shown, comment, "{unit}: {reason:?}");
        }
    }
}

/// A name the shell would read is quoted, and one that starts with a dash
/// stays an operand, in every kind of command.
#[test]
fn a_hostile_name_is_one_operand_in_each_command() {
    let snap = snapshot(&[]);
    let redacted = OmissionReason::InstanceConfigNotStaged {
        path: CONF.into(),
        gap: ConfigGap::Redacted,
    };
    for (unit, word) in [
        ("app@one.service", "app@one.service"),
        (r"lab\x2dapp.service", r"'lab\x2dapp.service'"),
        ("-app.service", "-app.service"),
    ] {
        assert_eq!(
            on_unit(&snap, unit, Enable, &OmissionReason::TimerTriggerUnresolved).commands,
            [format!("RUN systemctl enable -- {word}")]
        );
        assert_eq!(
            on_unit(&snap, unit, Enable, &redacted).commands,
            [format!("systemctl enable --now -- {word}")]
        );
    }
    let default = target(r"lab\x2dapp.target");
    let reason = OmissionReason::DefaultTargetFileVariants {
        path: UNIT_FILE.into(),
    };
    assert_eq!(
        declined_default_target(&snap, &staged_writes(&snap), &default, &reason).commands,
        [r"RUN systemctl set-default -- 'lab\x2dapp.target'"]
    );
}
