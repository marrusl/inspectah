//! Payload groups for every kind (spec § 6.2, § 6.8): what a fleet
//! compares between hosts, how it ranks what they hold, and which host's
//! row it shows.

use crate::own_base::merge_snapshots;
use inspectah_core::aggregate::validate::{AggregateWarning, InputWarning};
use inspectah_core::aggregate::{ItemKey, RowKind};
use inspectah_core::defaults::reasons::{DefaultReason, LockReason};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::{ValueEntry, VariantSelection};
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{ContainerSection, FlatpakApp};
use inspectah_core::types::hash::{ContentHash, value_hash};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::machine_state::CarriableMember;
use inspectah_core::types::nonrpm::{
    FileType, PayloadRedaction, ProvenanceSignals, UncheckedPayload, UnmanagedFile,
    UnmanagedFileSection,
};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::types::rpm::{RepoFile, RpmSection};
use inspectah_core::types::scheduled::{CronJob, Crontab, CrontabProblem, ScheduledTaskSection};
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, FcontextValue, SelinuxContext, SelinuxSection,
};
use inspectah_core::types::units::{
    DefaultTarget, TargetUnit, UnitFragment, UnitName, UnitSection, UnitSubject,
};
use inspectah_pipeline::defaults::decide_fleet;
use inspectah_pipeline::redaction::{RedactOptions, redact};

/// A host snapshot that passes aggregate validation.
fn host(name: &str) -> InspectionSnapshot {
    let mut snapshot = InspectionSnapshot::new();
    snapshot
        .meta
        .insert("hostname".into(), serde_json::json!(name));
    snapshot.os_release = Some(OsRelease {
        version_id: "9.4".into(),
        ..Default::default()
    });
    snapshot
}

/// A snapshot written and read back, as a tarball carries it.
fn written_and_read(snapshot: &InspectionSnapshot) -> InspectionSnapshot {
    let json = crate::own_base::with_own_base(snapshot.clone())
        .to_validated_json()
        .expect("the snapshot writes");
    InspectionSnapshot::load(&json).expect("the snapshot reads back")
}

/// The aggregate of `hosts`, merged, decided, written and read back.
fn fleet(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let hosts = hosts.iter().map(written_and_read).collect();
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    written_and_read(&decide_fleet(facts))
}

/// `hosts`, each named and filled by `fill`, in the order given.
fn hosts_named<T: Clone>(
    named: &[(&str, T)],
    fill: impl Fn(&mut InspectionSnapshot, T),
) -> Vec<InspectionSnapshot> {
    named
        .iter()
        .map(|(name, value)| {
            let mut snapshot = host(name);
            fill(&mut snapshot, value.clone());
            snapshot
        })
        .collect()
}

/// The same fleet with its two hosts' names swapped: `a` and `b` hold
/// what `b` and `a` held.
fn both_orders<T: Clone>(a: T, b: T) -> [Vec<(&'static str, T)>; 2] {
    [
        vec![("host-a", a.clone()), ("host-b", b.clone())],
        vec![("host-a", b), ("host-b", a)],
    ]
}

// ---------------------------------------------------------------------------
// Kinds with one payload per item: cron jobs, flatpaks
// ---------------------------------------------------------------------------

const CRON_PATH: &str = "/etc/cron.d/backup";

fn cron(source: &str, disposition: Disposition) -> CronJob {
    CronJob {
        path: CRON_PATH.into(),
        source: source.into(),
        rpm_owned: false,
        crontab: None,
        disposition,
        aggregate: None,
    }
}

/// The fleet compares crontabs as their scans wrote them. Two that differ
/// only in a redacted password hold one placeholder and are one text, as
/// two configuration files are; in an unredacted scan they differ.
#[test]
fn crontabs_that_differ_only_in_a_password_differ_only_unredacted() {
    let job = |password: &str| {
        let text = format!("DB_PASSWORD={password} two\n@daily /usr/bin/true\n");
        CronJob::personal("alice", Crontab::Text(text))
    };
    for no_redaction in [false, true] {
        let mut hosts = hosts_named(&both_orders(job("alpha"), job("bravo"))[0], put_cron);
        if !no_redaction {
            for host in &mut hosts {
                redact(host, &RedactOptions::default());
            }
        }
        let merged = fleet(hosts);
        let crontab = merged.scheduled_tasks.as_ref().unwrap().cron_jobs[0]
            .crontab
            .clone()
            .unwrap();
        if no_redaction {
            assert_eq!(crontab, Crontab::NotCarried(CrontabProblem::HostsDiffer));
        } else {
            let Crontab::Text(text) = crontab else {
                panic!("one text for both hosts: {crontab:?}");
            };
            assert!(text.ends_with("\n@daily /usr/bin/true\n"), "{text}");
            assert!(!text.contains("alpha") && !text.contains("two"), "{text}");
        }
    }
}

fn put_cron(snapshot: &mut InspectionSnapshot, job: CronJob) {
    snapshot.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![job],
        ..Default::default()
    });
}

fn merged_cron(fleet: &InspectionSnapshot) -> &CronJob {
    &fleet.scheduled_tasks.as_ref().expect("a section").cron_jobs[0]
}

/// The payload a cron job ships, as § 6.8 compares it: the row without
/// its disposition and prevalence.
fn cron_payload(source: &str) -> ContentHash {
    value_hash(&cron(source, Disposition::default())).expect("a cron row serializes")
}

/// § 6.8: a tie between two payloads breaks by the payload's hash, not
/// by which host sorts first, so swapping the hosts' names keeps the
/// winner.
#[test]
fn payload_tie_by_hash() {
    let (x, y) = ("0 1 * * * root /bin/x", "0 2 * * * root /bin/y");
    let expected = if cron_payload(x) < cron_payload(y) {
        x
    } else {
        y
    };
    for order in both_orders(x, y) {
        let fleet = fleet(hosts_named(&order, |s, source| {
            put_cron(s, cron(source, Disposition::included()))
        }));
        let job = merged_cron(&fleet);
        assert_eq!(job.source, expected, "{order:?}");
        let winner_host = order.iter().find(|(_, s)| *s == expected).unwrap().0;
        let prevalence = job.aggregate.as_ref().expect("prevalence");
        assert_eq!(prevalence.count, 2);
        assert_eq!(
            prevalence.payload_hosts,
            Some(vec![winner_host.to_string()])
        );
    }
}

/// § 6.8: the payload is what ships. Two hosts holding one cron job and
/// one flatpak, one untouched and one excluded by an edit with a reason,
/// hold one payload each.
#[test]
fn cron_and_flatpak_differing_only_in_decision_fields_are_one_payload() {
    let edited = Disposition::decided(false, Some(DefaultReason::LowConfidence)).with_edit(false);
    let source = "0 1 * * * root /bin/x";
    let flatpak = |disposition: Disposition| FlatpakApp {
        app_id: "org.example.App".into(),
        origin: "flathub".into(),
        branch: "stable".into(),
        disposition,
        aggregate: None,
        remote: "flathub".into(),
        remote_url: "https://dl.flathub.org/repo/".into(),
    };
    for order in both_orders(Disposition::included(), edited) {
        let fleet = fleet(hosts_named(&order, |s, disposition: Disposition| {
            put_cron(s, cron(source, disposition.clone()));
            s.containers = Some(ContainerSection {
                flatpak_apps: vec![flatpak(disposition)],
                ..Default::default()
            });
        }));
        let job = merged_cron(&fleet);
        let prevalence = job.aggregate.as_ref().expect("prevalence");
        assert_eq!(
            (prevalence.count, &prevalence.payload_hosts),
            (2, &None),
            "{order:?}"
        );
        let app = &fleet.containers.as_ref().unwrap().flatpak_apps[0];
        let prevalence = app.aggregate.as_ref().expect("prevalence");
        assert_eq!(
            (prevalence.count, &prevalence.payload_hosts),
            (2, &None),
            "{order:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Repo files
// ---------------------------------------------------------------------------

const REPO_PATH: &str = "/etc/yum.repos.d/app.repo";

fn put_repo(snapshot: &mut InspectionSnapshot, content: &str) {
    snapshot.rpm = Some(RpmSection {
        repo_files: vec![RepoFile {
            path: REPO_PATH.into(),
            content: content.into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
}

/// (content, variant selection, hosts) of each merged repo file at
/// [`REPO_PATH`], in the merge's order.
fn repo_rows(fleet: &InspectionSnapshot) -> Vec<(String, VariantSelection, Vec<String>)> {
    fleet
        .rpm
        .as_ref()
        .expect("a section")
        .repo_files
        .iter()
        .filter(|f| f.path == REPO_PATH)
        .map(|f| {
            (
                f.content.clone(),
                f.variant_selection,
                f.aggregate.as_ref().expect("prevalence").hosts.clone(),
            )
        })
        .collect()
}

/// § 6.8: repo files are a variant kind. Each content is a variant with
/// its own hosts, the most prevalent selected; a tie goes to the lower
/// content hash, in both hostname orders.
#[test]
fn repo_file_variants() {
    let (x, y) = ("[app]\nbaseurl=https://x/\n", "[app]\nbaseurl=https://y/\n");
    let fleet3 = fleet(hosts_named(
        &[("host-a", x), ("host-b", y), ("host-c", x)],
        put_repo,
    ));
    assert_eq!(
        repo_rows(&fleet3),
        vec![
            (
                x.to_string(),
                VariantSelection::Selected,
                vec!["host-a".to_string(), "host-c".to_string()]
            ),
            (
                y.to_string(),
                VariantSelection::Alternative,
                vec!["host-b".to_string()]
            ),
        ]
    );
    let every = &fleet3.rpm.as_ref().unwrap().repo_files[0]
        .aggregate
        .as_ref()
        .unwrap()
        .aggregate_count;
    assert_eq!(*every, Some(3));

    let first = if ContentHash::from_content(x.as_bytes()) < ContentHash::from_content(y.as_bytes())
    {
        x
    } else {
        y
    };
    for order in both_orders(x, y) {
        let rows = repo_rows(&fleet(hosts_named(&order, put_repo)));
        assert_eq!(rows.len(), 2, "{order:?}");
        assert_eq!(
            (rows[0].0.as_str(), rows[0].1),
            (first, VariantSelection::Selected),
            "{order:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Unmanaged files: what is compared
// ---------------------------------------------------------------------------

const LINK_PATH: &str = "/opt/app/current";

/// A recreated link at [`LINK_PATH`] to `target`, deployed at `mtime`.
fn link(target: &str, mtime: u64) -> UnmanagedFile {
    UnmanagedFile {
        path: LINK_PATH.into(),
        file_type: FileType::Symlink,
        link_target: target.into(),
        provenance: ProvenanceSignals {
            file_type: FileType::Symlink,
            last_modified: mtime,
            ..Default::default()
        },
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// A payload at [`LINK_PATH`] redaction could not check.
fn withheld(mtime: u64) -> UnmanagedFile {
    UnmanagedFile {
        path: LINK_PATH.into(),
        size: 40,
        file_type: FileType::DataFile,
        provenance: ProvenanceSignals {
            last_modified: mtime,
            ..Default::default()
        },
        disposition: Disposition::included(),
        payload_redaction: PayloadRedaction::Withheld(UncheckedPayload::NotUtf8),
        ..Default::default()
    }
}

fn put_unmanaged(snapshot: &mut InspectionSnapshot, row: UnmanagedFile) {
    snapshot.unmanaged_files = Some(UnmanagedFileSection {
        items: vec![row],
        ..Default::default()
    });
}

/// Each merged entry at [`LINK_PATH`] as (its row, its hosts), in the
/// merge's rank order.
fn unmanaged_entries(fleet: &InspectionSnapshot) -> Vec<(UnmanagedFile, Vec<String>)> {
    fleet
        .unmanaged_files
        .as_ref()
        .expect("a section")
        .items
        .iter()
        .filter(|f| f.path == LINK_PATH)
        .map(|f| (f.clone(), f.aggregate.as_ref().unwrap().hosts.clone()))
        .collect()
}

/// What § 6.2 compares for an entry with no key, serialized as the
/// merge hashes it to break a tie.
fn observation_hash(row: &UnmanagedFile) -> ContentHash {
    let compared = if row.file_type == FileType::Symlink && row.payload_redaction.is_unchanged() {
        serde_json::json!({"kind": "link", "link_target": row.link_target})
    } else {
        serde_json::json!({"kind": "not_shipped", "payload_redaction": row.payload_redaction})
    };
    value_hash(&compared).expect("a JSON value serializes")
}

/// § 6.2, "What is compared": with no host keyed, each distinct link
/// target and each withheld payload is one entry with its hosts, the
/// winner the most prevalent with a tie broken by the hash of the
/// compared value, the same in both hostname orders. Timestamps are not
/// compared.
#[test]
fn unkeyed_entries_group_by_the_compared_field() {
    let cases = [
        (link("releases/v1", 100), link("releases/v2", 200)),
        (link("releases/v1", 100), withheld(200)),
    ];
    for (a, b) in cases {
        let winner = if observation_hash(&a) < observation_hash(&b) {
            &a
        } else {
            &b
        };
        for order in both_orders(a.clone(), b.clone()) {
            let entries = unmanaged_entries(&fleet(hosts_named(&order, put_unmanaged)));
            assert_eq!(entries.len(), 2, "{order:?}");
            assert_eq!(
                (&entries[0].0.link_target, entries[0].0.payload_redaction),
                (&winner.link_target, winner.payload_redaction),
                "{order:?}"
            );
            for (row, hosts) in &entries {
                let held_by: Vec<String> = order
                    .iter()
                    .filter(|(_, r)| {
                        r.link_target == row.link_target
                            && r.payload_redaction == row.payload_redaction
                    })
                    .map(|(name, _)| name.to_string())
                    .collect();
                assert_eq!(hosts, &held_by, "{order:?}");
                // The entry shows its own host's row, never another's.
                let own = &order.iter().find(|(n, _)| *n == hosts[0]).unwrap().1;
                assert_eq!(
                    row.provenance.last_modified, own.provenance.last_modified,
                    "{order:?}"
                );
            }
        }
    }
}

/// § 12.1: three hosts holding one link target deployed at different
/// times are one entry, 3/3; three targets are three entries.
#[test]
fn one_link_target_at_different_times_is_one_entry() {
    let same = hosts_named(
        &[
            ("host-a", link("releases/v2", 100)),
            ("host-b", link("releases/v2", 200)),
            ("host-c", link("releases/v2", 300)),
        ],
        put_unmanaged,
    );
    let entries = unmanaged_entries(&fleet(same));
    assert_eq!(entries.len(), 1, "{entries:#?}");
    let prevalence = entries[0].0.aggregate.as_ref().unwrap();
    assert_eq!((prevalence.count, prevalence.total), (3, 3));
    assert_eq!(entries[0].0.variant_selection, VariantSelection::Only);
    assert_eq!(entries[0].0.provenance.last_modified, 100);

    let three = [
        link("releases/v1", 100),
        link("releases/v2", 200),
        link("releases/v3", 300),
    ];
    let mut by_hash: Vec<&UnmanagedFile> = three.iter().collect();
    by_hash.sort_by_key(|r| observation_hash(r));
    let entries = unmanaged_entries(&fleet(hosts_named(
        &[
            ("host-a", three[0].clone()),
            ("host-b", three[1].clone()),
            ("host-c", three[2].clone()),
        ],
        put_unmanaged,
    )));
    let targets: Vec<&str> = entries
        .iter()
        .map(|(r, _)| r.link_target.as_str())
        .collect();
    let expected: Vec<&str> = by_hash.iter().map(|r| r.link_target.as_str()).collect();
    assert_eq!(targets, expected);
    assert_eq!(entries[0].0.variant_selection, VariantSelection::Selected);
}

// ---------------------------------------------------------------------------
// Rows with no payload
// ---------------------------------------------------------------------------

const CONF_PATH: &str = "/etc/app/app.conf";

/// A cross-tree symlink placeholder at [`CONF_PATH`].
fn placeholder() -> ConfigFileEntry {
    cross_tree_placeholder()
}

fn cross_tree_placeholder() -> ConfigFileEntry {
    let json = serde_json::json!({
        "path": CONF_PATH,
        "kind": "unowned",
        "category": "other",
        "content": "",
        "disposition": {
            "kind": "informational",
            "advisory": {"advisory_type": "cross_tree_symlink", "rationale": "links outside /etc"}
        },
    });
    serde_json::from_value(json).expect("a placeholder row")
}

/// A row at [`CONF_PATH`] whose content could not be read.
fn unread() -> ConfigFileEntry {
    let json = serde_json::json!({
        "path": CONF_PATH,
        "kind": "unowned",
        "category": "other",
        "content": "",
        "disposition": {
            "kind": "informational",
            "advisory": {"advisory_type": "content_not_captured", "rationale": "unreadable"}
        },
    });
    serde_json::from_value(json).expect("an unread row")
}

fn put_conf(snapshot: &mut InspectionSnapshot, row: ConfigFileEntry) {
    snapshot.config = Some(ConfigSection {
        files: vec![row],
        ..Default::default()
    });
}

/// Task 16's carried concern: a path whose hosts hold only a placeholder
/// and an unread copy has no content, so neither entry is selected.
#[test]
fn only_a_group_with_content_is_selected() {
    assert!(placeholder().is_cross_tree_placeholder());
    assert!(!unread().content_captured());
    for order in both_orders(placeholder(), unread()) {
        let fleet = fleet(hosts_named(&order, put_conf));
        let rows = &fleet.config.as_ref().unwrap().files;
        assert_eq!(rows.len(), 2, "{order:?}");
        assert!(
            rows.iter()
                .all(|r| r.variant_selection != VariantSelection::Selected),
            "{rows:#?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Value lists: default target, tuned profile, file-context rules
// ---------------------------------------------------------------------------

fn unit_name(name: &str) -> UnitName {
    name.to_owned().try_into().expect("a unit name")
}

fn target(name: &str, fragment: UnitFragment) -> TargetUnit {
    TargetUnit::try_from(UnitSubject::new(unit_name(name), fragment).expect("a subject"))
        .expect("a target")
}

fn vendor(name: &str) -> TargetUnit {
    target(
        name,
        UnitFragment::Vendor {
            file: unit_name(name),
            owning_package: Some("systemd".into()),
        },
    )
}

fn local(name: &str) -> TargetUnit {
    target(
        name,
        UnitFragment::Local {
            file: unit_name(name),
        },
    )
}

fn put_target(snapshot: &mut InspectionSnapshot, target: TargetUnit) {
    snapshot.units = Some(UnitSection {
        default_target: Some(DefaultTarget {
            target,
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }),
        ..Default::default()
    });
}

fn put_tuned(snapshot: &mut InspectionSnapshot, profile: &str) {
    snapshot.kernel_boot = Some(KernelBootSection {
        tuned_active: profile.into(),
        ..Default::default()
    });
}

fn entry<T>(value: T, hosts: &[&str]) -> ValueEntry<T> {
    ValueEntry {
        value,
        hosts: hosts.iter().map(|h| h.to_string()).collect(),
    }
}

/// § 7: a fleet keeps each default target, the complete host-sourced
/// `TargetUnit`, and each tuned profile name, with their hosts, in rank
/// order, through serialization and load. The selected value is the
/// first. A single host lists none.
#[test]
fn value_lists_in_rank_order() {
    let graphical = vendor("graphical.target");
    let shadowed = local("graphical.target");
    let multi = vendor("multi-user.target");
    let fleet = fleet(hosts_named(
        &[
            ("host-a", (graphical.clone(), "web-tuned")),
            ("host-b", (multi.clone(), "")),
            ("host-c", (graphical.clone(), "web-tuned")),
            ("host-d", (shadowed.clone(), "db-tuned")),
        ],
        |s, (target, tuned)| {
            put_target(s, target);
            put_tuned(s, tuned);
        },
    ));
    let default_target = fleet
        .units
        .as_ref()
        .unwrap()
        .default_target
        .as_ref()
        .unwrap();
    // The two one-host values tie; the lower hash ranks first.
    let (first, second) = if value_hash(&multi).unwrap() < value_hash(&shadowed).unwrap() {
        (entry(multi, &["host-b"]), entry(shadowed, &["host-d"]))
    } else {
        (entry(shadowed, &["host-d"]), entry(multi, &["host-b"]))
    };
    assert_eq!(
        default_target.values,
        Some(vec![
            entry(graphical.clone(), &["host-a", "host-c"]),
            first,
            second
        ])
    );
    assert_eq!(default_target.target, graphical);
    let prevalence = default_target.aggregate.as_ref().unwrap();
    assert_eq!((prevalence.count, prevalence.total), (2, 4));

    let kernel_boot = fleet.kernel_boot.as_ref().unwrap();
    assert_eq!(
        kernel_boot.tuned_values,
        Some(vec![
            entry("web-tuned".to_string(), &["host-a", "host-c"]),
            entry("db-tuned".to_string(), &["host-d"]),
        ])
    );
    assert_eq!(kernel_boot.tuned_active, "web-tuned");

    let single = written_and_read(&{
        let mut s = host("host-a");
        put_target(&mut s, vendor("graphical.target"));
        put_tuned(&mut s, "web-tuned");
        s
    });
    assert_eq!(single.units.unwrap().default_target.unwrap().values, None);
    assert_eq!(single.kernel_boot.unwrap().tuned_values, None);
}

/// Every host contributes to the one default-target item, whichever
/// target it sets.
#[test]
fn every_host_contributes_to_the_default_target_item() {
    let hosts = hosts_named(
        &[
            ("host-a", vendor("graphical.target")),
            ("host-b", vendor("multi-user.target")),
        ],
        put_target,
    );
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    let item = ItemKey {
        kind: RowKind::DefaultTarget,
        key: String::new(),
    };
    assert_eq!(facts.contributions(&item).len(), 2);
    let fleet = decide_fleet(facts);
    let prevalence = fleet
        .units
        .unwrap()
        .default_target
        .unwrap()
        .aggregate
        .unwrap();
    assert_eq!(prevalence.included_on, 2);
}

fn context(type_: &str) -> SelinuxContext {
    SelinuxContext {
        user: "system_u".into(),
        role: "object_r".into(),
        type_: type_.into(),
        level: Some("s0".into()),
    }
}

fn label(type_: &str, disposition: Disposition) -> FcontextRule {
    FcontextRule::Label {
        spec: "/srv/www(/.*)?".into(),
        file_type: FcontextFileType::All,
        context: context(type_),
        disposition,
        aggregate: None,
        values: None,
    }
}

fn put_rules(snapshot: &mut InspectionSnapshot, rules: Vec<FcontextRule>) {
    snapshot.selinux = Some(SelinuxSection {
        fcontext_rules: rules,
        ..Default::default()
    });
}

/// The carried file-context finding: one rule on two hosts that differ
/// only in their disposition is one value, 2/2, not two.
#[test]
fn fcontext_rule_differing_only_in_disposition_is_one_value() {
    let edited = Disposition::excluded().with_edit(false);
    for order in both_orders(Disposition::included(), edited) {
        let fleet = fleet(hosts_named(&order, |s, d: Disposition| {
            put_rules(s, vec![label("httpd_sys_content_t", d)])
        }));
        let rules = &fleet.selinux.as_ref().unwrap().fcontext_rules;
        assert_eq!(rules.len(), 1);
        let FcontextRule::Label {
            aggregate, values, ..
        } = &rules[0]
        else {
            panic!("a label");
        };
        let prevalence = aggregate.as_ref().unwrap();
        assert_eq!(
            (prevalence.count, prevalence.aggregate_count),
            (2, None),
            "{order:?}"
        );
        assert_eq!(
            values.as_ref().map(Vec::len),
            Some(1),
            "{order:?}: {values:?}"
        );
    }
}

/// § 6.8: a rule hosts set differently keeps each value with its hosts,
/// in rank order, and the row carries the most prevalent value; one host
/// without the rule is in no entry.
#[test]
fn fcontext_values_with_their_hosts() {
    let x = || label("httpd_sys_content_t", Disposition::included());
    let y = || label("public_content_t", Disposition::included());
    let fleet = fleet(hosts_named(
        &[
            ("host-a", vec![y()]),
            ("host-b", vec![x()]),
            ("host-c", vec![x()]),
            ("host-d", vec![]),
        ],
        put_rules,
    ));
    let rules = &fleet.selinux.as_ref().unwrap().fcontext_rules;
    assert_eq!(rules.len(), 1);
    let FcontextRule::Label {
        context: ctx,
        aggregate,
        values,
        ..
    } = &rules[0]
    else {
        panic!("a label");
    };
    assert_eq!(ctx.type_, "httpd_sys_content_t");
    let prevalence = aggregate.as_ref().unwrap();
    assert_eq!((prevalence.count, prevalence.aggregate_count), (2, Some(3)));
    assert_eq!(
        values.clone(),
        Some(vec![
            entry(
                FcontextValue::Label {
                    context: context("httpd_sys_content_t")
                },
                &["host-b", "host-c"]
            ),
            entry(
                FcontextValue::Label {
                    context: context("public_content_t")
                },
                &["host-a"]
            ),
        ])
    );
}

// ---------------------------------------------------------------------------
// Host order (Review focus 5)
// ---------------------------------------------------------------------------

/// Host names that sort differently by case and by a non-ASCII byte. The
/// merge orders them by their bytes: `Web2`, `web1`, `wéb3`.
const ODD_NAMES: [&str; 3] = ["wéb3", "web1", "Web2"];

/// Every rule that takes "the first host in hostname order" takes the
/// merge's host order: a variant's carried row, an unmanaged entry's
/// displayed row, a payload's representative, a first-host scalar and a
/// carried kernel argument's spelling.
#[test]
fn every_first_host_rule_uses_the_merge_host_order() {
    let hosts: Vec<InspectionSnapshot> = ODD_NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let mut s = host(name);
            put_conf(
                &mut s,
                ConfigFileEntry {
                    path: CONF_PATH.into(),
                    content: "same\n".into(),
                    rpm_va_flags: Some(format!("flags-of-{name}")),
                    disposition: Disposition::included(),
                    ..cross_tree_placeholder()
                },
            );
            put_unmanaged(&mut s, link("releases/v2", 100 + i as u64));
            put_cron(
                &mut s,
                cron(
                    "0 1 * * * root /bin/x",
                    if *name == "Web2" {
                        Disposition::excluded().with_edit(false)
                    } else {
                        Disposition::included()
                    },
                ),
            );
            // One argument, one value, spelled three ways, with the rows
            // the scan writes for it.
            let mut kernel = crate::kernel_rows_support::kernel_with_rows(
                name,
                match *name {
                    "Web2" => "karg-x=1",
                    "web1" => "karg_x=1",
                    _ => "\"karg_x=1\"",
                },
            );
            kernel.locale = Some(inspectah_core::locale::LocaleSettings::parse(&format!(
                "LANG=locale-of-{name}\n"
            )));
            s.kernel_boot = Some(kernel);
            s
        })
        .collect();
    // The cron job's payload is one; its representative row, disposition
    // and all, is the first host's: Web2's edit.
    let (facts, _) = merge_snapshots(hosts.iter().map(written_and_read).collect(), None, None)
        .expect("the hosts merge");
    let rows = facts.rows();
    let job = &rows.scheduled_tasks.as_ref().unwrap().cron_jobs[0];
    assert_eq!(job.disposition, Disposition::excluded().with_edit(false));
    assert_eq!(job.aggregate.as_ref().unwrap().payload_hosts, None);
    let fleet = fleet(hosts);
    assert_eq!(
        fleet.aggregate_meta.as_ref().unwrap().hostnames,
        vec!["Web2", "web1", "wéb3"]
    );
    let conf = &fleet.config.as_ref().unwrap().files[0];
    assert_eq!(conf.rpm_va_flags.as_deref(), Some("flags-of-Web2"));
    let entries = unmanaged_entries(&fleet);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0.provenance.last_modified, 102);
    assert_eq!(
        fleet
            .kernel_boot
            .as_ref()
            .unwrap()
            .locale
            .as_ref()
            .and_then(|l| l.get(inspectah_core::locale::LocaleVariable::Lang)),
        Some("locale-of-Web2")
    );
    // A carried kernel argument is named as the first host spells it.
    assert_eq!(fleet.kernel_boot.as_ref().unwrap().cmdline, "karg-x=1");
}

// ---------------------------------------------------------------------------
// Redaction numbering and state
// ---------------------------------------------------------------------------

const SHARED_PATH: &str = "/etc/app/shared.conf";

/// A host whose other files hold `others` secrets of their own, then the
/// shared file with `secret`, redacted as a scan redacts it.
fn redacted_host(name: &str, others: &[&str], secret: &str) -> InspectionSnapshot {
    let mut s = host(name);
    let mut files: Vec<ConfigFileEntry> = others
        .iter()
        .enumerate()
        .map(|(i, other)| ConfigFileEntry {
            path: format!("/etc/app/a{i}.conf"),
            content: format!("password={other}\n"),
            disposition: Disposition::included(),
            ..cross_tree_placeholder()
        })
        .collect();
    files.push(ConfigFileEntry {
        path: SHARED_PATH.into(),
        content: format!("password={secret}\n"),
        disposition: Disposition::included(),
        ..cross_tree_placeholder()
    });
    s.config = Some(ConfigSection {
        files,
        ..Default::default()
    });
    redact(&mut s, &RedactOptions::default());
    s
}

/// § 6.2 (decision 39): placeholders are numbered within each stored
/// text, so one file redacted on two hosts whose other files hold
/// different secrets is one variant.
#[test]
fn placeholders_numbered_per_text() {
    let a = redacted_host("host-a", &["alpha-one-1", "alpha-two-2"], "shared-x-9");
    let b = redacted_host("host-b", &["bravo-one-1"], "shared-y-8");
    let shared = |s: &InspectionSnapshot| {
        s.config
            .as_ref()
            .unwrap()
            .files
            .iter()
            .find(|f| f.path == SHARED_PATH)
            .unwrap()
            .content
            .clone()
    };
    assert!(shared(&a).contains("REDACTED_"), "{}", shared(&a));
    assert_eq!(shared(&a), shared(&b));
    let fleet = fleet(vec![a, b]);
    let rows: Vec<&ConfigFileEntry> = fleet
        .config
        .as_ref()
        .unwrap()
        .files
        .iter()
        .filter(|f| f.path == SHARED_PATH)
        .collect();
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0].aggregate.as_ref().unwrap().count, 2);
}

/// The salt minion id: a carriable member that names the machine, which
/// § 6.9's carve-out merges with its content and variants.
const NODE_ID_PATH: &str = "/etc/salt/minion_id";

/// § 6.2, § 12.1: literal text spelled like a placeholder is compared as
/// written, with redaction on and off: two hosts' literal minion ids are
/// two variants, and the path is locked as the machine's identity.
#[test]
fn literal_redacted_tokens_are_two_variants() {
    for redaction_on in [true, false] {
        let hosts = [
            ("host-a", "REDACTED_NODE_1\n"),
            ("host-b", "REDACTED_NODE_2\n"),
        ]
        .iter()
        .map(|(name, id)| {
            let mut s = host(name);
            put_conf(
                &mut s,
                ConfigFileEntry {
                    path: NODE_ID_PATH.into(),
                    content: id.to_string(),
                    disposition: Disposition::decided(
                        false,
                        Some(DefaultReason::MachineState {
                            member: CarriableMember::SaltMinionId,
                        }),
                    ),
                    ..cross_tree_placeholder()
                },
            );
            if redaction_on {
                redact(&mut s, &RedactOptions::default());
            } else {
                s.redaction_state = Some(RedactionState::Raw);
            }
            s
        })
        .collect();
        let fleet = fleet(hosts);
        let contents: Vec<&str> = fleet
            .config
            .as_ref()
            .unwrap()
            .files
            .iter()
            .filter(|f| f.path == NODE_ID_PATH)
            .map(|f| f.content.as_str())
            .collect();
        assert_eq!(contents.len(), 2, "redaction on: {redaction_on}");
        assert!(contents.contains(&"REDACTED_NODE_1\n"));
        assert!(contents.contains(&"REDACTED_NODE_2\n"));
        for row in fleet
            .config
            .as_ref()
            .unwrap()
            .files
            .iter()
            .filter(|f| f.path == NODE_ID_PATH)
        {
            assert_eq!(
                row.disposition,
                Disposition::Locked {
                    reason: LockReason::MachineIdentity {
                        member: CarriableMember::SaltMinionId
                    }
                },
                "redaction on: {redaction_on}"
            );
        }
    }
}

/// § 6.2: one host scanned raw and one redacted give one warning naming
/// the hosts in each state; hosts in one state give none.
#[test]
fn inputs_differing_in_redaction_state_warn() {
    let with_state = |name: &str, state: RedactionState| {
        let mut s = host(name);
        s.redaction_state = Some(state);
        s
    };
    let (_, warnings) = merge_snapshots(
        vec![
            with_state("host-b", RedactionState::Raw),
            with_state(
                "host-a",
                RedactionState::FullyRedacted {
                    redacted_by: "inspectah".into(),
                    config_hash: String::new(),
                },
            ),
            with_state("host-c", RedactionState::Raw),
        ],
        None,
        None,
    )
    .expect("the hosts merge");
    let differs: Vec<&AggregateWarning> = warnings
        .iter()
        .filter(|w| matches!(w, AggregateWarning::Inputs(_)))
        .collect();
    let expected = InputWarning::RedactionStateDiffers {
        raw_hosts: vec!["host-b".into(), "host-c".into()],
        redacted_hosts: vec!["host-a".into()],
    };
    assert_eq!(differs, vec![&AggregateWarning::Inputs(expected.clone())]);
    assert_eq!(
        inspectah_core::catalog::sentence(&expected),
        "Scanned with redaction off: host-b and host-c. Scanned with it on: host-a. \
         A file can differ between these hosts only because one copy has its secrets replaced."
    );

    let (_, warnings) = merge_snapshots(
        vec![
            with_state("host-a", RedactionState::Raw),
            with_state("host-b", RedactionState::Raw),
        ],
        None,
        None,
    )
    .expect("the hosts merge");
    assert!(
        !warnings
            .iter()
            .any(|w| matches!(w, AggregateWarning::Inputs(_)))
    );
}

/// § 6.7: `/etc/hosts` is ordinary config: hosts that changed it
/// differently hold variants of it, ranked and selected like any file.
#[test]
fn etc_hosts_is_ordinary_config() {
    let hosts_file = |extra: &str| ConfigFileEntry {
        path: "/etc/hosts".into(),
        content: format!("127.0.0.1 localhost\n{extra}\n"),
        disposition: Disposition::included(),
        ..cross_tree_placeholder()
    };
    let fleet = fleet(hosts_named(
        &[
            ("host-a", hosts_file("10.0.0.5 db")),
            ("host-b", hosts_file("10.0.0.5 db")),
            ("host-c", hosts_file("10.0.0.9 cache")),
        ],
        put_conf,
    ));
    let rows: Vec<(VariantSelection, i32)> = fleet
        .config
        .as_ref()
        .unwrap()
        .files
        .iter()
        .filter(|f| f.path == "/etc/hosts")
        .map(|f| (f.variant_selection, f.aggregate.as_ref().unwrap().count))
        .collect();
    assert_eq!(
        rows,
        vec![
            (VariantSelection::Selected, 2),
            (VariantSelection::Alternative, 1)
        ]
    );
}
