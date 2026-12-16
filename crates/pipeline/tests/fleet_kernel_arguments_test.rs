//! A fleet's kernel arguments, merged one by one (spec § 6.6), and
//! `/etc/hosts` as ordinary config with no merged kickstart list (§ 6.7).

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::aggregate::ValueEntry;
use inspectah_core::types::kernelboot::{
    ArgumentSelection, ArgumentTally, KernelBootSection, merge_argument_orders,
};
use inspectah_core::types::network::NetworkSection;
use inspectah_core::types::os::OsRelease;
use inspectah_pipeline::defaults::{decide_fleet, decide_host};
use inspectah_pipeline::render::configtree::{Destination, owed_kernel_arguments, staged_writes};
use inspectah_pipeline::render::kickstart::render_kickstart;
use inspectah_pipeline::render::safety::kernel_args;

/// A host snapshot that passes aggregate validation, with `cmdline` and
/// the argument rows the scan writes for it.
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
    // The scan writes the host's argument rows, which the merge reads.
    decide_host(&mut snapshot);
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
    &kernel(fleet).argument_tallies
}

/// Whether the fleet includes the argument.
fn carried(tally: &ArgumentTally) -> bool {
    tally.disposition.is_included()
}

/// Why the fleet excludes the argument.
fn reason(tally: &ArgumentTally) -> Option<DefaultReason> {
    match &tally.disposition {
        Disposition::Decided { reason, .. } => reason.clone(),
        other => panic!("a kernel argument is decided: {other:?}"),
    }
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
         ip=10.0.0.1 rd.driver.pre=A rd.driver.pre=B",
    ),
    (
        "host-b",
        "root=/dev/sda2 ro mitigations=auto,nosmt hugepages=512 audit=1 ip=10.0.0.2 \
         rd.driver.pre=A rd.driver.pre=B console=ttyS0",
    ),
    (
        "host-c",
        "root=/dev/sda3 mitigations=auto,nosmt audit=0 ip=10.0.0.3 rd.driver.pre=A rd.driver.pre=B",
    ),
];

/// § 6.6's five examples: an argument on every host is carried; one on
/// two of three is not, `not_on_every_host`; a differing value carries the
/// most prevalent with `payload_differs`; a per-host `ip=` is not carried,
/// `per_host_content`; a repeated argument is carried as both, in order.
/// The bootloader's arguments are tallied nowhere. On the new tally each
/// row's selection is its winning value, observed, and it records no
/// fleet prevalence until the merge reads the hosts' rows.
#[test]
fn fleet_tallies_on_the_new_type() {
    let fleet = fleet(&EXAMPLE_HOSTS);
    let all = ["host-a", "host-b", "host-c"];

    let mitigations = tally(&fleet, "mitigations");
    assert!(carried(mitigations));
    assert_eq!(reason(mitigations), None);
    assert_eq!(mitigations.values, vec![entry(&[Some("auto,nosmt")], &all)]);
    assert_eq!(mitigations.advisories(3), vec![]);

    let hugepages = tally(&fleet, "hugepages");
    assert!(!carried(hugepages));
    assert_eq!(reason(hugepages), Some(DefaultReason::NotOnEveryHost));
    assert_eq!(
        hugepages.values,
        vec![entry(&[Some("512")], &["host-a", "host-b"])]
    );

    let audit = tally(&fleet, "audit");
    assert!(carried(audit));
    assert_eq!(reason(audit), None);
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
    assert!(!carried(ip));
    assert_eq!(reason(ip), Some(DefaultReason::PerHostContent));
    assert_eq!(ip.values.len(), 3);

    let pre = tally(&fleet, "rd.driver.pre");
    assert!(carried(pre));
    assert_eq!(pre.values, vec![entry(&[Some("A"), Some("B")], &all)]);

    for t in tallies(&fleet) {
        assert_eq!(
            t.selected,
            ArgumentSelection::Observed(t.values[0].value.clone()),
            "{}",
            t.name
        );
    }
    assert_eq!(
        kernel(&fleet).argument_order,
        [
            "mitigations",
            "hugepages",
            "audit",
            "ip",
            "rd.driver.pre",
            "rd.driver.pre"
        ]
    );

    let names: Vec<&str> = tallies(&fleet).iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        ["mitigations", "hugepages", "audit", "ip", "rd.driver.pre"],
        "every operator argument, in order of first appearance; no bootloader one"
    );
    assert_eq!(
        kernel(&fleet).cmdline,
        "mitigations=auto,nosmt audit=1 rd.driver.pre=A rd.driver.pre=B"
    );
    assert_eq!(
        kargs_file(&fleet),
        Some(strings(&[
            "mitigations=auto,nosmt",
            "audit=1",
            "rd.driver.pre=A",
            "rd.driver.pre=B"
        ]))
    );
}

fn order(entries: &[&str]) -> Vec<String> {
    strings(entries)
}

/// § 5.1's fleet order: the first host's in hostname order, then each
/// later host's entries for names no earlier host holds, in that host's
/// order. A later host's spelling of a name an earlier host holds is the
/// earlier host's.
#[test]
fn fleet_order_follows_the_hosts() {
    let merged = merge_argument_orders(&[
        order(&[
            "hugepagesz",
            "hugepages",
            "hugepagesz",
            "hugepages",
            "nosmt",
        ]),
        order(&["nosmt", "hugepages", "opt_x", "zed", "opt_x"]),
        order(&["zed", "opt-x", "late"]),
    ]);
    assert_eq!(
        merged,
        order(&[
            "hugepagesz",
            "hugepages",
            "hugepagesz",
            "hugepages",
            "nosmt",
            "opt_x",
            "zed",
            "opt_x",
            "late"
        ])
    );

    let fleet = fleet(&[
        ("host-b", "nosmt hugepagesz=1G hugepages=4 zed=1"),
        (
            "host-a",
            "hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt",
        ),
        ("host-c", "late=1 hugepagesz=1G"),
    ]);
    assert_eq!(
        kernel(&fleet).argument_order,
        order(&[
            "hugepagesz",
            "hugepages",
            "hugepagesz",
            "hugepages",
            "nosmt",
            "zed",
            "late"
        ])
    );
}

/// A host that set its row to anything does not lift a per-host or
/// not-on-every-host exclusion: step 5 is final.
#[test]
fn per_host_rule_is_final() {
    // Every host's `ip` and `hugepages` row is included by an edit.
    let edited = |mut snapshot: InspectionSnapshot| {
        let kernel = snapshot.kernel_boot.as_mut().expect("a kernel section");
        for t in kernel
            .argument_tallies
            .iter_mut()
            .filter(|t| t.name == "ip" || t.name == "hugepages")
        {
            t.disposition = t.disposition.with_edit(true);
        }
        snapshot
    };
    let hosts = vec![
        edited(host("host-a", "nosmt ip=10.0.0.1 hugepages=512")),
        edited(host("host-b", "nosmt ip=10.0.0.2 hugepages=512")),
        edited(host("host-c", "nosmt ip=10.0.0.3")),
    ];
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    let fleet = decide_fleet(facts);
    assert_eq!(
        tally(&fleet, "ip").disposition,
        Disposition::decided(false, Some(DefaultReason::PerHostContent))
    );
    assert_eq!(
        tally(&fleet, "hugepages").disposition,
        Disposition::decided(false, Some(DefaultReason::NotOnEveryHost))
    );
    assert!(carried(tally(&fleet, "nosmt")));
    assert_eq!(kernel(&fleet).cmdline, "nosmt");
}

/// Where the export writes the kernel arguments inspectah migrates.
const KARGS: &str = "/usr/lib/bootc/kargs.d/inspectah-migrated.toml";

/// bootc's kargs.d file as its parser reads it: a top-level `kargs` array
/// of strings and no other key.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KargsFile {
    kargs: Vec<String>,
}

/// The `kargs` array of the fleet's kargs file, parsed as TOML; `None`
/// when the export writes no kargs file.
fn kargs_file(fleet: &InspectionSnapshot) -> Option<Vec<String>> {
    let staged = staged_writes(fleet);
    let write = staged
        .writes
        .get(&Destination::new(KARGS).expect("a valid destination"))?;
    let file: KargsFile = toml::from_str(&write.content).expect("the kargs file is bootc's TOML");
    Some(file.kargs)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Each argument of `line` as the kernel reads it: `(name, value)`.
fn reparsed(line: &str) -> Vec<(String, Option<String>)> {
    kernel_args(line)
        .iter()
        .map(|a| (a.name().to_string(), a.value().map(str::to_string)))
        .collect()
}

/// Every carried tally's winning value, occurrence by occurrence, in the
/// order the fleet writes them: what reparsing the fleet's line must give.
fn carried_occurrences(fleet: &InspectionSnapshot) -> Vec<(String, Option<String>)> {
    tallies(fleet)
        .iter()
        .filter(|t| carried(t))
        .flat_map(|t| {
            t.values[0]
                .value
                .iter()
                .map(|v| (t.name.clone(), v.clone()))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// A carried spelling that would not survive beside other arguments (an
/// unclosed quote reads to the end of the line) is written in a canonical
/// spelling instead, so reparsing the fleet's line, and the kargs file's
/// arguments joined as bootc joins them, gives every carried name and its
/// winning value and nothing else.
#[test]
fn carried_spellings_survive_reparsing() {
    let fleet = fleet(&[
        ("host-a", "audit=0 nosmt"),
        ("host-b", r#"nosmt audit="1"#),
        ("host-c", r#"nosmt audit="1"#),
    ]);
    assert_eq!(tally(&fleet, "audit").values[0].value, value(&[Some("1")]));
    let expected = carried_occurrences(&fleet);
    assert_eq!(
        expected,
        vec![
            ("audit".to_string(), Some("1".to_string())),
            ("nosmt".to_string(), None)
        ]
    );
    assert_eq!(reparsed(&kernel(&fleet).cmdline), expected);
    let file = kargs_file(&fleet).expect("the fleet writes its kargs file");
    assert_eq!(reparsed(&file.join(" ")), expected, "{file:?}");
    for arg in &file {
        assert_eq!(kernel_args(arg).len(), 1, "{arg} is one argument");
    }
}

/// Every occurrence a host's line holds is an observed fact and is
/// tallied, even one no spelling can close: three hosts that each end
/// `opt=` differently hold three values, so the argument is per-host and
/// `opt=x` alone is never carried.
#[test]
fn unspellable_occurrences_are_tallied() {
    let fleet = fleet(&[
        ("host-a", r#"nosmt opt=x opt=a"b"#),
        ("host-b", r#"nosmt opt=x opt=c"d"#),
        ("host-c", r#"nosmt opt=x opt=e"f"#),
    ]);
    let opt = tally(&fleet, "opt");
    assert_eq!(opt.values.len(), 3, "{:?}", opt.values);
    assert!(
        opt.values
            .iter()
            .any(|v| v.value == value(&[Some("x"), Some(r#"a"b"#)]))
    );
    assert!(!carried(opt));
    assert_eq!(reason(opt), Some(DefaultReason::PerHostContent));
    assert_eq!(kernel(&fleet).cmdline, "nosmt");
}

/// A winning value holding an odd number of double quotes reads to the
/// end of any line it stands in, so no spelling carries it beside another
/// argument: the argument is tallied with its value and hosts, and not
/// carried, with `unwritable_kernel_argument`.
#[test]
fn an_unspellable_winner_is_not_carried() {
    let fleet = fleet(&[
        ("host-a", r#"nosmt opt=a"b"#),
        ("host-b", r#"nosmt opt=a"b"#),
        ("host-c", r#"nosmt opt=a"b"#),
    ]);
    let opt = tally(&fleet, "opt");
    assert_eq!(
        opt.values,
        vec![entry(&[Some(r#"a"b"#)], &["host-a", "host-b", "host-c"])]
    );
    assert!(!carried(opt));
    assert_eq!(reason(opt), Some(DefaultReason::UnwritableKernelArgument));
    assert_eq!(kernel(&fleet).cmdline, "nosmt");
    assert_eq!(
        reparsed(&kernel(&fleet).cmdline),
        carried_occurrences(&fleet)
    );
}

/// A repeated argument is one value of several parts, and each host votes
/// once per name, so a host with one occurrence holds a different value
/// from a host with two.
#[test]
fn repeated_argument_is_one_value() {
    let fleet = fleet(&[
        ("host-a", "rd.driver.pre=A rd.driver.pre=B"),
        ("host-b", "rd.driver.pre=A"),
        ("host-c", "rd.driver.pre=A rd.driver.pre=B"),
    ]);
    assert_eq!(tallies(&fleet).len(), 1);
    let pre = tally(&fleet, "rd.driver.pre");
    assert_eq!(
        pre.values,
        vec![
            entry(&[Some("A"), Some("B")], &["host-a", "host-c"]),
            entry(&[Some("A")], &["host-b"]),
        ]
    );
    assert!(carried(pre));
    assert_eq!(kernel(&fleet).cmdline, "rd.driver.pre=A rd.driver.pre=B");
}

/// Carried arguments are written in the order of their first appearance,
/// reading each host's line in hostname order; names that differ only in
/// `-` and `_` are one argument; and each carried occurrence is spelled
/// canonically under the row's name, which the first host in hostname
/// order spells.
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
    // host-a spells the name `opt-x`; its `opt-x=0` lost to `1`.
    assert_eq!(kernel(&fleet).cmdline, "b-opt=1 nosmt opt-x=1 x=1");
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
        assert!(carried(printk), "on every host of two: a tie, carried");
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
/// value, and are written in a canonical spelling of that value.
#[test]
fn quoted_and_nested_equals_kargs_carry_their_canonical_spelling() {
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
    assert!(carried(foo) && carried(opt));
    assert_eq!(kernel(&fleet).cmdline, r#"foo="a b" opt=x=y"#);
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
    assert!(carried(password));
    assert_eq!(
        password.values,
        vec![entry(&[Some("REDACTED_PASSWORD_1")], &["host-a", "host-b"])]
    );
    assert_eq!(
        owed_kernel_arguments(&fleet),
        vec!["rd.iscsi.password=<value>".to_string()]
    );
    assert_eq!(kargs_file(&fleet), Some(strings(&["nosmt"])));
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
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("the fleet reads back");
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
    assert!(!carried(tie), "on two of three hosts");
    assert!(
        tie.advisories(total)
            .iter()
            .any(|a| matches!(a, CarryAdvisory::TiedWinner { tied_count: 1, .. })),
        "{:?}",
        tie.advisories(total)
    );
}

/// § 7: the merged snapshot holds no `network.hosts_additions`: the key is
/// absent from a serialized fleet, not an empty list.
#[test]
fn fleet_json_has_no_hosts_additions_key() {
    let with_hosts = |name: &str, line: &str| {
        let mut s = host(name, "");
        s.network = Some(NetworkSection {
            hosts_additions: vec![line.into()],
            ..Default::default()
        });
        s
    };
    let (facts, _) = merge_snapshots(
        vec![
            with_hosts("host-a", "10.0.0.5 db.internal"),
            with_hosts("host-b", "10.0.0.6 cache.internal"),
        ],
        None,
        None,
    )
    .expect("the hosts merge");
    let json = decide_fleet(facts)
        .to_validated_json()
        .expect("the fleet writes");
    let raw: serde_json::Value = serde_json::from_str(&json).expect("the fleet is JSON");
    let network = raw["network"].as_object().expect("a network section");
    assert!(!network.contains_key("hosts_additions"), "{network:?}");
}

/// The kickstart writes `/etc/hosts` lines for a single host only: a fleet
/// snapshot that holds a list anyway (written by hand, or by an older
/// build) gets no `%post` block, and a single host's output is unchanged.
#[test]
fn kickstart_writes_hosts_lines_for_a_single_host_only() {
    let mut single = host("host-a", "");
    single.network = Some(NetworkSection {
        hosts_additions: vec!["10.0.0.5 db.internal".into()],
        ..Default::default()
    });
    let kickstart = render_kickstart(&single);
    assert!(
        kickstart.contains(
            "# --- /etc/hosts additions ---\n%post\nprintf '%s\\n' '10.0.0.5 db.internal' >> /etc/hosts\n%end\n"
        ),
        "{kickstart}"
    );

    let (facts, _) = merge_snapshots(vec![single.clone(), host("host-b", "")], None, None)
        .expect("the hosts merge");
    let mut fleet = decide_fleet(facts);
    fleet
        .network
        .as_mut()
        .expect("a network section")
        .hosts_additions = vec!["10.0.0.5 db.internal".into()];
    let kickstart = render_kickstart(&fleet);
    assert!(!kickstart.contains("/etc/hosts"), "{kickstart}");
    assert!(!kickstart.contains("db.internal"), "{kickstart}");
}

/// § 6.7: `/etc/hosts` drift is an ordinary config row's (§ 6.2): each
/// content is a variant with its hosts, the most prevalent wins and is
/// included, a tie is shown as a tie, and content that differs on every
/// host of three or more is per-host.
#[test]
fn etc_hosts_drift_follows_config_variants() {
    use inspectah_core::aggregate::advisories::item_advisories;
    use inspectah_core::aggregate::{ItemKey, RowKind};
    use inspectah_core::types::Disposition;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};

    let hosts_file = |name: &str, content: &str| {
        let mut s = host(name, "");
        s.config = Some(ConfigSection {
            files: vec![ConfigFileEntry {
                path: "/etc/hosts".into(),
                kind: ConfigFileKind::RpmOwnedModified,
                package: Some("setup".into()),
                content: content.into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            withheld: Vec::new(),
        });
        s
    };
    let item = ItemKey {
        kind: RowKind::ConfigFile,
        key: "/etc/hosts".into(),
    };
    let decide = |hosts: Vec<InspectionSnapshot>| {
        let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
        decide_fleet(facts)
    };
    let common = "127.0.0.1 localhost\n10.0.0.5 db.internal\n";
    let other = "127.0.0.1 localhost\n10.0.0.9 db.internal\n";

    // Two of three hold one content: it wins, is included, and is a
    // variant beside the other.
    let fleet = decide(vec![
        hosts_file("host-a", common),
        hosts_file("host-b", other),
        hosts_file("host-c", common),
    ]);
    let files = &fleet.config.as_ref().unwrap().files;
    assert_eq!(files.len(), 2, "{files:#?}");
    let winner = files
        .iter()
        .find(|f| f.disposition.is_included())
        .expect("the winner is included");
    assert_eq!(winner.content, common);
    assert_eq!(
        winner.aggregate.as_ref().unwrap().hosts,
        vec!["host-a", "host-c"]
    );
    assert_eq!(
        files.iter().filter(|f| f.disposition.is_included()).count(),
        1
    );
    assert_eq!(item_advisories(&fleet, &item), vec![]);
    assert!(fleet.network.is_none() || fleet.network.as_ref().unwrap().hosts_additions.is_empty());

    // One each on two hosts: a tie, carried, shown as a tie.
    let fleet = decide(vec![
        hosts_file("host-a", common),
        hosts_file("host-b", other),
    ]);
    assert!(
        item_advisories(&fleet, &item)
            .iter()
            .any(|a| matches!(a, CarryAdvisory::TiedWinner { .. })),
        "{:?}",
        item_advisories(&fleet, &item)
    );
    assert_eq!(
        fleet
            .config
            .as_ref()
            .unwrap()
            .files
            .iter()
            .filter(|f| f.disposition.is_included())
            .count(),
        1
    );

    // Different on each of three hosts: per-host, excluded.
    let fleet = decide(vec![
        hosts_file("host-a", common),
        hosts_file("host-b", other),
        hosts_file("host-c", "127.0.0.1 localhost\n"),
    ]);
    let files = &fleet.config.as_ref().unwrap().files;
    assert!(
        files.iter().all(|f| !f.disposition.is_included()),
        "{files:#?}"
    );
    assert!(
        files
            .iter()
            .any(|f| f.disposition
                == Disposition::decided(false, Some(DefaultReason::PerHostContent)))
    );
}
