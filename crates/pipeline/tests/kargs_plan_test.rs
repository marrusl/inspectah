//! `kargs_plan`: the kargs.d entries, the owed notice and the unwritable
//! count, built from the kernel argument rows (kernel argument rows spec
//! § 5.2, § 5.3). Rows are set by editing the snapshot's tallies.

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::kernelboot::{ArgumentSelection, ArgumentTally, KernelBootSection};
use inspectah_core::types::os::OsRelease;
use inspectah_pipeline::defaults::{decide_fleet, decide_host};
use inspectah_pipeline::render::configtree::{
    Destination, kargs_plan, owed_kernel_arguments, staged_writes, unwritable_kernel_arguments,
};
use inspectah_pipeline::render::containerfile::render_containerfile;
use inspectah_pipeline::render::safety::{kernel_args, operator_kargs, standalone_spelling};

/// A host snapshot named `name` with `cmdline`, as the scan decides it.
fn host_named(name: &str, cmdline: &str) -> InspectionSnapshot {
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
    snapshot
}

fn host(cmdline: &str) -> InspectionSnapshot {
    host_named("web01", cmdline)
}

/// The aggregate of hosts that each hold `cmdline`, merged and decided.
fn fleet(cmdlines: &[&str]) -> InspectionSnapshot {
    let hosts = cmdlines
        .iter()
        .enumerate()
        .map(|(i, c)| host_named(&format!("host-{i}"), c))
        .collect();
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    decide_fleet(facts)
}

fn kernel(snapshot: &InspectionSnapshot) -> &KernelBootSection {
    snapshot.kernel_boot.as_ref().expect("a kernel section")
}

fn row<'a>(snapshot: &'a mut InspectionSnapshot, name: &str) -> &'a mut ArgumentTally {
    snapshot
        .kernel_boot
        .as_mut()
        .expect("a kernel section")
        .argument_tallies
        .iter_mut()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("no row {name}"))
}

fn value(parts: &[Option<&str>]) -> Vec<Option<String>> {
    parts.iter().map(|p| p.map(str::to_string)).collect()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Where the export writes the kernel arguments inspectah migrates.
const KARGS_PATH: &str = "/usr/lib/bootc/kargs.d/inspectah-migrated.toml";

/// bootc's kargs.d file as its parser reads it.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KargsFile {
    kargs: Vec<String>,
}

/// The `kargs` array of the export's kargs.d file, parsed as TOML; `None`
/// when the export writes none.
fn kargs_file(snapshot: &InspectionSnapshot) -> Option<Vec<String>> {
    let staged = staged_writes(snapshot);
    let write = staged
        .writes
        .get(&Destination::new(KARGS_PATH).expect("a valid destination"))?;
    let file: KargsFile = toml::from_str(&write.content).expect("the kargs file is bootc's TOML");
    Some(file.kargs)
}

/// Each written entry read back as the kernel reads it: `(name, value)`.
fn read_back(entries: &[String]) -> Vec<(String, Option<String>)> {
    entries
        .iter()
        .map(|entry| {
            let args = kernel_args(entry);
            assert_eq!(args.len(), 1, "{entry} is one argument");
            (
                args[0].name().to_string(),
                args[0].value().map(str::to_string),
            )
        })
        .collect()
}

fn pairs(items: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
    items
        .iter()
        .map(|(n, v)| (n.to_string(), v.map(str::to_string)))
        .collect()
}

/// Whether the Containerfile copies the kargs.d file.
fn containerfile_has_kargs(snapshot: &InspectionSnapshot) -> bool {
    render_containerfile(snapshot, None, None).contains("kargs.d/inspectah-migrated.toml")
}

/// Every written entry reads back, through `kernel_args`, as the row's name
/// and selection, in `argument_order`: bare, empty, quoted and repeated
/// selections, and an observed `audit="1`, written `audit=1`.
#[test]
fn kargs_plan_reads_back() {
    let snapshot = host(
        r#"nosmt printk.time= dyndbg="file x.c +p" hugepages=4 isolcpus=1 hugepages=1500 audit="1"#,
    );
    let plan = kargs_plan(kernel(&snapshot));
    assert_eq!(
        plan.written,
        strings(&[
            "nosmt",
            "printk.time=",
            r#"dyndbg="file x.c +p""#,
            "hugepages=4",
            "isolcpus=1",
            "hugepages=1500",
            "audit=1",
        ])
    );
    assert_eq!(
        read_back(&plan.written),
        pairs(&[
            ("nosmt", None),
            ("printk.time", Some("")),
            ("dyndbg", Some("file x.c +p")),
            ("hugepages", Some("4")),
            ("isolcpus", Some("1")),
            ("hugepages", Some("1500")),
            ("audit", Some("1")),
        ])
    );
    assert!(plan.owed.is_empty());
    assert_eq!(plan.unwritable, 0);
    assert_eq!(kargs_file(&snapshot), Some(plan.written));
}

/// The interleaved huge-page line keeps its order on a single host and in
/// a five-host fleet, and a scan's default export writes the entries it
/// wrote before, in the same order, up to canonical spelling.
#[test]
fn untouched_order() {
    const LINE: &str = "hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500";
    let expected = strings(&[
        "hugepagesz=1G",
        "hugepages=4",
        "hugepagesz=2M",
        "hugepages=1500",
    ]);
    assert_eq!(kargs_file(&host(LINE)), Some(expected.clone()));
    let five = fleet(&[LINE; 5]);
    assert_eq!(kargs_file(&five), Some(expected.clone()));
    assert_eq!(kernel(&five).cmdline, expected.join(" "));

    let scanned = concat!(
        "BOOT_IMAGE=/vmlinuz root=/dev/sda1 ro quiet nosmt=force ",
        r#""foo=a b" opt_x=1 hugepagesz=1G hugepages=4 opt-x=2 dyndbg="file x.c +p" audit="1"#
    );
    let before: Vec<String> = operator_kargs(scanned)
        .iter()
        .filter_map(standalone_spelling)
        .collect();
    let now = kargs_file(&host(scanned)).expect("a kargs file");
    let normalized = |entries: &[String]| -> Vec<(String, Option<String>)> {
        read_back(entries)
            .into_iter()
            .map(|(n, v)| (n.replace('-', "_"), v))
            .collect()
    };
    assert_eq!(normalized(&now), normalized(&before), "{now:?} {before:?}");
}

/// A redacted argument is owed while included and leaves the notice when
/// excluded; a repeated argument with one redacted occurrence is owed
/// whole; with every argument redacted there is no file, no Containerfile
/// block, and every one is named.
#[test]
fn redaction_owed() {
    let mut snapshot = host("rd.iscsi.password=REDACTED_PASSWORD_1 nosmt");
    let plan = kargs_plan(kernel(&snapshot));
    assert_eq!(plan.owed, strings(&["rd.iscsi.password=<value>"]));
    assert_eq!(plan.written, strings(&["nosmt"]));
    row(&mut snapshot, "rd.iscsi.password").disposition = Disposition::excluded();
    let plan = kargs_plan(kernel(&snapshot));
    assert!(plan.owed.is_empty());
    assert_eq!(plan.written, strings(&["nosmt"]));
    assert!(owed_kernel_arguments(&snapshot).is_empty());

    let snapshot = host("opt=1 opt=REDACTED_PASSWORD_1 nosmt opt=2");
    let plan = kargs_plan(kernel(&snapshot));
    assert_eq!(plan.owed, strings(&["opt=<value>"]));
    assert_eq!(plan.written, strings(&["nosmt"]));

    let snapshot = host("rd.iscsi.password=REDACTED_PASSWORD_1 opt=REDACTED_PASSWORD_2");
    let plan = kargs_plan(kernel(&snapshot));
    assert!(plan.written.is_empty());
    assert_eq!(
        plan.owed,
        strings(&["rd.iscsi.password=<value>", "opt=<value>"])
    );
    assert_eq!(kargs_file(&snapshot), None);
    assert!(!containerfile_has_kargs(&snapshot));
    assert_eq!(owed_kernel_arguments(&snapshot), plan.owed);
}

/// An excluded `opt=a"b` row is counted, and is neither written nor owed.
#[test]
fn unwritable_counted() {
    let snapshot = host(r#"nosmt opt=a"b"#);
    let plan = kargs_plan(kernel(&snapshot));
    assert_eq!(plan.written, strings(&["nosmt"]));
    assert!(plan.owed.is_empty());
    assert_eq!(plan.unwritable, 1);
    assert_eq!(unwritable_kernel_arguments(&snapshot), 1);
}

/// A typed selection with fewer occurrences than the order holds leaves
/// the later entries empty; one with more writes the extras after the
/// name's last entry (§ 5.2 Order).
#[test]
fn typed_occurrence_counts() {
    let line = "hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt";
    let mut fewer = host(line);
    row(&mut fewer, "hugepages").selected = ArgumentSelection::Typed(value(&[Some("8")]));
    assert_eq!(
        kargs_plan(kernel(&fewer)).written,
        strings(&["hugepagesz=1G", "hugepages=8", "hugepagesz=2M", "nosmt"])
    );

    let mut more = host(line);
    row(&mut more, "hugepages").selected =
        ArgumentSelection::Typed(value(&[Some("8"), Some("1500"), Some("16")]));
    assert_eq!(
        kargs_plan(kernel(&more)).written,
        strings(&[
            "hugepagesz=1G",
            "hugepages=8",
            "hugepagesz=2M",
            "hugepages=1500",
            "hugepages=16",
            "nosmt"
        ])
    );
}

/// § 5.3: exclusion and reselection change the file; excluding every
/// argument removes the file and the Containerfile block; a selection on
/// an excluded row ships nothing.
#[test]
fn exclusion_and_reselection_change_the_file() {
    let mut five = fleet(&[
        "mitigations=auto,nosmt hugepages=1024 audit=1",
        "mitigations=auto,nosmt hugepages=1024 audit=1",
        "mitigations=auto,nosmt hugepages=1024 audit=1",
        "mitigations=auto,nosmt hugepages=2048 audit=1",
        "mitigations=auto,nosmt hugepages=2048 audit=1",
    ]);
    assert_eq!(
        kargs_file(&five),
        Some(strings(&[
            "mitigations=auto,nosmt",
            "hugepages=1024",
            "audit=1"
        ]))
    );
    row(&mut five, "audit").disposition = Disposition::excluded();
    row(&mut five, "hugepages").selected = ArgumentSelection::Observed(value(&[Some("2048")]));
    assert_eq!(
        kargs_file(&five),
        Some(strings(&["mitigations=auto,nosmt", "hugepages=2048"]))
    );

    let line = "hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt";
    let mut single = host(line);
    assert_eq!(
        kargs_file(&single),
        Some(strings(&[
            "hugepagesz=1G",
            "hugepages=4",
            "hugepagesz=2M",
            "hugepages=1500",
            "nosmt"
        ]))
    );
    row(&mut single, "hugepages").selected =
        ArgumentSelection::Typed(value(&[Some("8"), Some("1500")]));
    assert_eq!(
        kargs_file(&single),
        Some(strings(&[
            "hugepagesz=1G",
            "hugepages=8",
            "hugepagesz=2M",
            "hugepages=1500",
            "nosmt"
        ]))
    );
    row(&mut single, "nosmt").disposition = Disposition::excluded();
    assert_eq!(
        kargs_file(&single),
        Some(strings(&[
            "hugepagesz=1G",
            "hugepages=8",
            "hugepagesz=2M",
            "hugepages=1500"
        ]))
    );
    assert!(containerfile_has_kargs(&single));

    for name in ["hugepagesz", "hugepages"] {
        row(&mut single, name).disposition = Disposition::excluded();
    }
    row(&mut single, "hugepages").selected = ArgumentSelection::Typed(value(&[Some("16")]));
    assert_eq!(kargs_file(&single), None);
    assert!(!containerfile_has_kargs(&single));
    assert!(kargs_plan(kernel(&single)).written.is_empty());

    let excluded_reason = Disposition::decided(false, Some(DefaultReason::NotOnEveryHost));
    row(&mut five, "mitigations").disposition = excluded_reason;
    row(&mut five, "hugepages").disposition = Disposition::excluded();
    assert_eq!(kargs_file(&five), None);
    assert!(!containerfile_has_kargs(&five));
}
