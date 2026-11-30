//! A fleet's kernel arguments, merged one by one (spec § 6.6), and
//! `/etc/hosts` as ordinary config with no merged kickstart list (§ 6.7).

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::aggregate::ValueEntry;
use inspectah_core::types::kernelboot::{ArgumentTally, KernelBootSection};
use inspectah_core::types::network::NetworkSection;
use inspectah_core::types::os::OsRelease;
use inspectah_pipeline::defaults::decide_fleet;
use inspectah_pipeline::render::configtree::{Destination, owed_kernel_arguments, staged_writes};
use inspectah_pipeline::render::kickstart::render_kickstart;

/// A host snapshot that passes aggregate validation, with `cmdline`.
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
    snapshot
}

/// The aggregate of `(hostname, cmdline)` hosts: merged, then decided.
fn fleet(hosts: &[(&str, &str)]) -> InspectionSnapshot {
    let snapshots = hosts.iter().map(|(n, c)| host(n, c)).collect();
    let (facts, _) = merge_snapshots(snapshots, None, None).expect("the hosts merge");
    decide_fleet(facts)
}

fn kernel(fleet: &InspectionSnapshot) -> &KernelBootSection {
    fleet
        .kernel_boot
        .as_ref()
        .expect("the fleet has a kernel section")
}

fn tallies(fleet: &InspectionSnapshot) -> &[ArgumentTally] {
    kernel(fleet)
        .argument_tallies
        .as_deref()
        .expect("a fleet tallies its arguments")
}

fn tally<'a>(fleet: &'a InspectionSnapshot, name: &str) -> &'a ArgumentTally {
    tallies(fleet)
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("no tally for {name}: {:?}", tallies(fleet)))
}

/// One value: each occurrence `None` for a bare flag, the text after the
/// `=` otherwise.
fn value(parts: &[Option<&str>]) -> Vec<Option<String>> {
    parts.iter().map(|p| p.map(str::to_string)).collect()
}

fn entry(parts: &[Option<&str>], hosts: &[&str]) -> ValueEntry<Vec<Option<String>>> {
    ValueEntry {
        value: value(parts),
        hosts: hosts.iter().map(|h| h.to_string()).collect(),
    }
}

/// § 6.6's examples on three hosts, none removed by the bootloader filter,
/// beside bootloader arguments that the filter removes before any merge.
const EXAMPLE_HOSTS: [(&str, &str); 3] = [
    (
        "host-a",
        "BOOT_IMAGE=/vmlinuz root=/dev/sda1 ro mitigations=auto,nosmt hugepages=512 audit=1 \
         ip=10.0.0.1 rd.md.uuid=A rd.md.uuid=B",
    ),
    (
        "host-b",
        "root=/dev/sda2 ro mitigations=auto,nosmt hugepages=512 audit=1 ip=10.0.0.2 \
         rd.md.uuid=A rd.md.uuid=B console=ttyS0",
    ),
    (
        "host-c",
        "root=/dev/sda3 mitigations=auto,nosmt audit=0 ip=10.0.0.3 rd.md.uuid=A rd.md.uuid=B",
    ),
];

/// § 6.6's five examples: an argument on every host is carried; one on
/// two of three is not, `not_on_every_host`; a differing value carries the
/// most prevalent with `payload_differs`; a per-host `ip=` is not carried,
/// `per_host_content`; a repeated argument is carried as both, in order.
/// The bootloader's arguments are tallied nowhere.
#[test]
fn section_6_6_examples() {
    let fleet = fleet(&EXAMPLE_HOSTS);
    let all = ["host-a", "host-b", "host-c"];

    let mitigations = tally(&fleet, "mitigations");
    assert!(mitigations.carried);
    assert_eq!(mitigations.reason, None);
    assert_eq!(mitigations.values, vec![entry(&[Some("auto,nosmt")], &all)]);
    assert_eq!(mitigations.advisories(3), vec![]);

    let hugepages = tally(&fleet, "hugepages");
    assert!(!hugepages.carried);
    assert_eq!(hugepages.reason, Some(DefaultReason::NotOnEveryHost));
    assert_eq!(
        hugepages.values,
        vec![entry(&[Some("512")], &["host-a", "host-b"])]
    );

    let audit = tally(&fleet, "audit");
    assert!(audit.carried);
    assert_eq!(audit.reason, None);
    assert_eq!(
        audit.values,
        vec![
            entry(&[Some("1")], &["host-a", "host-b"]),
            entry(&[Some("0")], &["host-c"]),
        ]
    );
    assert_eq!(
        audit.advisories(3),
        vec![CarryAdvisory::PayloadDiffers {
            winner_hosts: 2,
            total: 3
        }]
    );

    let ip = tally(&fleet, "ip");
    assert!(!ip.carried);
    assert_eq!(ip.reason, Some(DefaultReason::PerHostContent));
    assert_eq!(ip.values.len(), 3);

    let uuid = tally(&fleet, "rd.md.uuid");
    assert!(uuid.carried);
    assert_eq!(uuid.values, vec![entry(&[Some("A"), Some("B")], &all)]);

    let names: Vec<&str> = tallies(&fleet).iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        ["mitigations", "hugepages", "audit", "ip", "rd.md.uuid"],
        "every operator argument, in order of first appearance; no bootloader one"
    );
    assert_eq!(
        kernel(&fleet).cmdline,
        "mitigations=auto,nosmt audit=1 rd.md.uuid=A rd.md.uuid=B"
    );
    let kargs = staged_writes(&fleet)
        .writes
        .get(&Destination::new(KARGS).expect("a valid destination"))
        .expect("the fleet writes its kargs file")
        .content
        .to_string();
    assert!(
        kargs.contains(
            r#"kargs = ["mitigations=auto,nosmt", "audit=1", "rd.md.uuid=A", "rd.md.uuid=B"]"#
        ),
        "{kargs}"
    );
}

/// Where the export writes the kernel arguments inspectah migrates.
const KARGS: &str = "/usr/lib/bootc/kargs.d/inspectah-migrated.toml";

/// A repeated argument is one value of several parts, and each host votes
/// once per name, so a host with one occurrence holds a different value
/// from a host with two.
#[test]
fn repeated_argument_is_one_value() {
    let fleet = fleet(&[
        ("host-a", "rd.md.uuid=A rd.md.uuid=B"),
        ("host-b", "rd.md.uuid=A"),
        ("host-c", "rd.md.uuid=A rd.md.uuid=B"),
    ]);
    assert_eq!(tallies(&fleet).len(), 1);
    let uuid = tally(&fleet, "rd.md.uuid");
    assert_eq!(
        uuid.values,
        vec![
            entry(&[Some("A"), Some("B")], &["host-a", "host-c"]),
            entry(&[Some("A")], &["host-b"]),
        ]
    );
    assert!(uuid.carried);
    assert_eq!(kernel(&fleet).cmdline, "rd.md.uuid=A rd.md.uuid=B");
}

/// Carried arguments are written in the order of their first appearance,
/// reading each host's line in hostname order; names that differ only in
/// `-` and `_` are one argument; and each carried occurrence is spelled as
/// the first host in hostname order that holds the winning value wrote it.
#[test]
fn carried_order_and_spelling() {
    let fleet = fleet(&[
        ("host-c", "opt_x=1 x=1 nosmt b_opt=1"),
        ("host-a", "b-opt=1 nosmt opt-x=0 x=1"),
        ("host-b", "x=1 opt_x=1 zed=3 b_opt=1 nosmt"),
    ]);
    let names: Vec<&str> = tallies(&fleet).iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["b-opt", "nosmt", "opt-x", "x", "zed"]);
    let opt = tally(&fleet, "opt-x");
    assert_eq!(
        opt.values,
        vec![
            entry(&[Some("1")], &["host-b", "host-c"]),
            entry(&[Some("0")], &["host-a"]),
        ]
    );
    // `opt-x`'s winning value is first held by host-b, which spells it
    // `opt_x=1`; host-a's `opt-x=0` lost.
    assert_eq!(kernel(&fleet).cmdline, "b-opt=1 nosmt opt_x=1 x=1");
}

/// A bare flag and an empty assignment are two values, as they are to the
/// kernel, and the carried one keeps its spelling: a bare flag stays bare
/// and an empty assignment keeps its `=`. The winner is the same in both
/// hostname orders.
#[test]
fn bare_flag_and_empty_assignment_stay_apart() {
    let mut cmdlines = Vec::new();
    for (bare, empty) in [("host-a", "host-b"), ("host-b", "host-a")] {
        let fleet = fleet(&[(bare, "printk.time"), (empty, "printk.time=")]);
        let printk = tally(&fleet, "printk.time");
        assert_eq!(printk.values.len(), 2, "{:?}", printk.values);
        let winner = &printk.values[0];
        let (expected, holder) = if winner.value == value(&[None]) {
            ("printk.time", bare)
        } else {
            assert_eq!(winner.value, value(&[Some("")]));
            ("printk.time=", empty)
        };
        assert_eq!(winner.hosts, vec![holder.to_string()]);
        assert!(printk.carried, "on every host of two: a tie, carried");
        assert!(
            printk
                .advisories(2)
                .iter()
                .any(|a| matches!(a, CarryAdvisory::TiedWinner { .. }))
        );
        assert_eq!(kernel(&fleet).cmdline, expected);
        cmdlines.push((winner.value.clone(), kernel(&fleet).cmdline.clone()));
    }
    assert_eq!(cmdlines[0], cmdlines[1], "hostname order changes nothing");
}

/// Review focus 4: an argument quoted as a whole or in its value, and one
/// whose value holds a second `=`, keep their parsed name, compare by
/// value, and are written with the first winning host's raw spelling.
#[test]
fn quoted_and_nested_equals_kargs_carry_their_raw_spelling() {
    let fleet = fleet(&[
        ("host-a", r#""foo=a b" opt=x=y"#),
        ("host-b", r#"foo="a b" opt=x=y"#),
        ("host-c", r#"foo="a b" opt=x=y"#),
    ]);
    let foo = tally(&fleet, "foo");
    assert_eq!(
        foo.values,
        vec![entry(&[Some("a b")], &["host-a", "host-b", "host-c"])],
        "the quotes are spelling, not value"
    );
    let opt = tally(&fleet, "opt");
    assert_eq!(
        opt.values,
        vec![entry(&[Some("x=y")], &["host-a", "host-b", "host-c"])]
    );
    assert!(foo.carried && opt.carried);
    assert_eq!(kernel(&fleet).cmdline, r#""foo=a b" opt=x=y"#);
}

/// A redacted argument is tallied like any other; carried, the kargs file
/// leaves it out and the owed-argument notice names it, as on a single
/// host.
#[test]
fn redacted_argument_left_out_and_owed() {
    let fleet = fleet(&[
        ("host-a", "rd.iscsi.password=REDACTED_PASSWORD_1 nosmt"),
        ("host-b", "rd.iscsi.password=REDACTED_PASSWORD_1 nosmt"),
    ]);
    let password = tally(&fleet, "rd.iscsi.password");
    assert!(password.carried);
    assert_eq!(
        password.values,
        vec![entry(&[Some("REDACTED_PASSWORD_1")], &["host-a", "host-b"])]
    );
    assert_eq!(
        owed_kernel_arguments(&fleet),
        vec!["rd.iscsi.password=<value>".to_string()]
    );
    let kargs = staged_writes(&fleet)
        .writes
        .get(&Destination::new(KARGS).expect("a valid destination"))
        .expect("nosmt is carried")
        .content
        .to_string();
    assert!(kargs.contains(r#"kargs = ["nosmt"]"#), "{kargs}");
    assert!(!kargs.contains("REDACTED"), "{kargs}");
}

/// § 6.7: `/etc/hosts` is ordinary config, so the merged snapshot holds no
/// list of every host's added lines and the kickstart writes none.
#[test]
fn kickstart_has_no_merged_hosts_list() {
    let with_hosts = |name: &str, line: &str| {
        let mut s = host(name, "");
        s.network = Some(NetworkSection {
            hosts_additions: vec![line.into()],
            ..Default::default()
        });
        s
    };
    let single = with_hosts("host-a", "10.0.0.5 db.internal");
    assert!(
        render_kickstart(&single).contains("10.0.0.5 db.internal"),
        "a single host keeps its own lines"
    );
    let (facts, _) = merge_snapshots(
        vec![single, with_hosts("host-b", "10.0.0.6 cache.internal")],
        None,
        None,
    )
    .expect("the hosts merge");
    let fleet = decide_fleet(facts);
    assert_eq!(
        fleet
            .network
            .as_ref()
            .expect("a network section")
            .hosts_additions,
        Vec::<String>::new()
    );
    let kickstart = render_kickstart(&fleet);
    assert!(!kickstart.contains("/etc/hosts"), "{kickstart}");
    assert!(!kickstart.contains("db.internal"), "{kickstart}");
    assert!(!kickstart.contains("cache.internal"), "{kickstart}");
}

/// The tallies store facts, never advisories: a serialized fleet snapshot
/// has no `advisories` key in any tally, and the loaded tallies compute
/// them: `payload_differs` for § 6.6's `audit=1` and `tied_winner` for a
/// tie.
#[test]
fn argument_tallies_store_facts_not_advisories() {
    let mut hosts = EXAMPLE_HOSTS.to_vec();
    let tie_a = format!("{} tie=1", hosts[0].1);
    let tie_b = format!("{} tie=2", hosts[1].1);
    let tie_c = hosts[2].1.to_string();
    hosts[0].1 = &tie_a;
    hosts[1].1 = &tie_b;
    hosts[2].1 = &tie_c;
    let fleet = fleet(&hosts);
    let json = fleet.to_validated_json().expect("the fleet writes");
    let raw: serde_json::Value = serde_json::from_str(&json).expect("the fleet is JSON");
    let raw_tallies = raw["kernel_boot"]["argument_tallies"]
        .as_array()
        .expect("the tallies are written");
    assert!(!raw_tallies.is_empty());
    for t in raw_tallies {
        let keys: Vec<&String> = t
            .as_object()
            .expect("a tally is an object")
            .keys()
            .collect();
        assert!(
            !keys.iter().any(|k| k.as_str() == "advisories"),
            "a tally stores facts only: {t}"
        );
    }
    let loaded = InspectionSnapshot::load(&json).expect("the fleet reads back");
    let total = loaded.aggregate_meta.as_ref().unwrap().host_count;
    assert!(
        tally(&loaded, "audit")
            .advisories(total)
            .contains(&CarryAdvisory::PayloadDiffers {
                winner_hosts: 2,
                total: 3
            })
    );
    let tie = tally(&loaded, "tie");
    assert!(!tie.carried, "on two of three hosts");
    assert!(
        tie.advisories(total)
            .iter()
            .any(|a| matches!(a, CarryAdvisory::TiedWinner { tied_count: 1, .. })),
        "{:?}",
        tie.advisories(total)
    );
}
