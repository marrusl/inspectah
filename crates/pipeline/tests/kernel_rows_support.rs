//! Kernel argument rows for a hand-built single-host snapshot.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_pipeline::defaults::decide_host;

/// A kernel section holding `cmdline` and the argument rows the scan's
/// `decide_host` writes for it on the host `hostname`, since the kargs.d
/// file is built from the rows. Only the kernel section is decided, so
/// the rest of a test's snapshot keeps the dispositions it was given.
pub fn kernel_with_rows(hostname: &str, cmdline: &str) -> KernelBootSection {
    let mut probe = InspectionSnapshot::new();
    probe
        .meta
        .insert("hostname".into(), serde_json::json!(hostname));
    probe.kernel_boot = Some(KernelBootSection {
        cmdline: cmdline.into(),
        ..Default::default()
    });
    decide_host(&mut probe);
    probe.kernel_boot.expect("the kernel section stays")
}
