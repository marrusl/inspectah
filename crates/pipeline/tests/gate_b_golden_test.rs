//! The gate B golden (containerfile simplification spec § 11.1, § 7.10):
//! the gate B RHEL 10.2 single-host snapshot, at the current schema with
//! base facts from the recorded 10.2 reads, renders a Containerfile and a
//! `verify-base.sh` that are compared whole.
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

#[test]
fn gate_b_containerfile() {
    insta::assert_snapshot!(read(&export(), "Containerfile"));
}

#[test]
fn gate_b_verify_base() {
    insta::assert_snapshot!(read(&export(), VERIFY_BASE));
}
