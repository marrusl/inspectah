//! A single host's kernel argument rows: `decide_host` writes one tally
//! per operator argument name and the line's argument order (kernel
//! argument rows spec § 4.4, § 5.1).

use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::ValueEntry;
use inspectah_core::types::kernelboot::{ArgumentSelection, ArgumentTally, KernelBootSection};
use inspectah_pipeline::defaults::decide_host;

const HOST: &str = "web01";

/// A host snapshot named [`HOST`] with `cmdline`, decided.
fn decided(cmdline: &str) -> KernelBootSection {
    let mut snapshot = InspectionSnapshot::new();
    snapshot
        .meta
        .insert("hostname".into(), serde_json::json!(HOST));
    snapshot.kernel_boot = Some(KernelBootSection {
        cmdline: cmdline.into(),
        ..Default::default()
    });
    decide_host(&mut snapshot);
    snapshot.kernel_boot.expect("the kernel section stays")
}

fn value(parts: &[Option<&str>]) -> Vec<Option<String>> {
    parts.iter().map(|p| p.map(str::to_string)).collect()
}

/// The one-host tally `decide_host` writes for a value.
fn tally(name: &str, parts: &[Option<&str>], disposition: Disposition) -> ArgumentTally {
    ArgumentTally {
        name: name.into(),
        disposition,
        selected: ArgumentSelection::Observed(value(parts)),
        values: vec![ValueEntry {
            value: value(parts),
            hosts: vec![HOST.into()],
        }],
        aggregate: None,
    }
}

/// One tally per name in first-occurrence order, each with its one value
/// on this host, selected and included; the order names every
/// occurrence. An unclosed quote the parser closes is an ordinary
/// writable value; one no spelling can write is excluded. Filtered names
/// have no tally, and a redacted value is tallied redacted.
#[test]
fn host_tallies_match_operator_arguments() {
    let kernel =
        decided(r#"hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt audit="1"#);
    assert_eq!(
        kernel.argument_tallies,
        vec![
            tally(
                "hugepagesz",
                &[Some("1G"), Some("2M")],
                Disposition::included()
            ),
            tally(
                "hugepages",
                &[Some("4"), Some("1500")],
                Disposition::included()
            ),
            tally("nosmt", &[None], Disposition::included()),
            tally("audit", &[Some("1")], Disposition::included()),
        ]
    );
    assert_eq!(
        kernel.argument_order,
        [
            "hugepagesz",
            "hugepages",
            "hugepagesz",
            "hugepages",
            "nosmt",
            "audit"
        ]
    );

    let kernel = decided(r#"nosmt opt=a"b"#);
    assert_eq!(
        kernel.argument_tallies,
        vec![
            tally("nosmt", &[None], Disposition::included()),
            tally(
                "opt",
                &[Some(r#"a"b"#)],
                Disposition::decided(false, Some(DefaultReason::UnwritableKernelArgument))
            ),
        ]
    );
    assert_eq!(kernel.argument_order, ["nosmt", "opt"]);

    let kernel = decided(
        "BOOT_IMAGE=/vmlinuz root=/dev/sda1 ro selinux=1 rd.iscsi.password=REDACTED_PASSWORD_1 \
         opt-x=1 opt_x=2",
    );
    assert_eq!(
        kernel.argument_tallies,
        vec![
            tally(
                "rd.iscsi.password",
                &[Some("REDACTED_PASSWORD_1")],
                Disposition::included()
            ),
            tally("opt-x", &[Some("1"), Some("2")], Disposition::included()),
        ]
    );
    assert_eq!(
        kernel.argument_order,
        ["rd.iscsi.password", "opt-x", "opt-x"]
    );

    let kernel = decided("ro quiet");
    assert!(kernel.argument_tallies.is_empty());
    assert!(kernel.argument_order.is_empty());
}

/// The tallies `decide_host` writes pass the load checks: the decided
/// snapshot writes and reads back.
#[test]
fn host_tallies_load() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot
        .meta
        .insert("hostname".into(), serde_json::json!(HOST));
    snapshot.kernel_boot = Some(KernelBootSection {
        cmdline: r#"hugepagesz=1G hugepages=4 nosmt opt=a"b"#.into(),
        ..Default::default()
    });
    decide_host(&mut snapshot);
    let json = crate::own_base::with_own_base(snapshot.clone())
        .to_validated_json()
        .expect("the host writes");
    let loaded = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("the host reads back");
    assert_eq!(loaded.kernel_boot, snapshot.kernel_boot);
}
