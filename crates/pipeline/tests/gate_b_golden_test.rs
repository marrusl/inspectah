//! The gate B golden (containerfile simplification spec § 11.1, § 7.10):
//! the gate B RHEL 10.2 single-host snapshot, at the current schema with
//! base facts from the recorded reads, renders a Containerfile and a
//! `verify-base.sh` that are compared whole. Its baseline is labeled as the
//! RHEL 10.3 base, whose SELinux module inventory it holds.
//!
//! The fixture is trimmed to the sections the Containerfile and
//! `verify-base.sh` read, and its subscription data and host identity are
//! replaced with placeholders.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_pipeline::render::render_all;
use inspectah_pipeline::render::verify_base::VERIFY_BASE;
use tempfile::TempDir;

const GATE_B: &str = include_str!("../../../testdata/fixtures/gate-b/rhel10-single.json");

/// The gate B export, rendered as `inspectah scan` writes it.
fn export() -> TempDir {
    let snap = InspectionSnapshot::load(GATE_B).expect("the gate B fixture loads");
    let dir = TempDir::new().expect("tempdir");
    render_all(&snap, &RenderContext { target: None }, dir.path()).expect("render");
    dir
}

/// `name` from the export.
// Reads the export this test just rendered.
#[allow(clippy::disallowed_methods)]
fn read(dir: &TempDir, name: &str) -> String {
    std::fs::read_to_string(dir.path().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The 10.3 base's digest, as the real-host run of 2026-12-06 read it.
const RHEL_10_3_BASE_DIGEST: &str =
    "sha256:cfd3b010eab11182c653e106970ca641564e34f0d482031101c4e9ea5eec0304";

/// The fixture's baseline is the 10.3 base its module inventory was read
/// from: `extra_varrun` alone. A 10.2 base also holds
/// `permissive_rhcd_t`, which would drop the golden's
/// `semanage permissive -a rhcd_t`.
#[test]
fn gate_b_baseline_is_the_10_3_base() {
    let snap = InspectionSnapshot::load(GATE_B).expect("the gate B fixture loads");
    let base = snap.baseline.expect("gate B has a baseline");
    assert_eq!(base.image_digest, RHEL_10_3_BASE_DIGEST);
    assert_eq!(base.release.version_id, "10.3");
    let modules: Vec<&str> = base.selinux.modules.keys().map(|m| m.as_str()).collect();
    assert_eq!(modules, ["extra_varrun"]);
}

#[test]
fn gate_b_containerfile() {
    insta::assert_snapshot!(read(&export(), "Containerfile"));
}

#[test]
fn gate_b_verify_base() {
    insta::assert_snapshot!(read(&export(), VERIFY_BASE));
}
