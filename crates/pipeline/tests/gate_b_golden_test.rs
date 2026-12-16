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
    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(GATE_B))
        .expect("the gate B fixture loads");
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

/// The fixture's baseline is a true RHEL 10.2 record: the 10.2 base holds
/// `permissive_rhcd_t` beside `extra_varrun`, so the Containerfile leaves
/// that permissive domain to the base.
#[test]
fn gate_b_baseline_is_the_10_2_base() {
    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(GATE_B))
        .expect("the gate B fixture loads");
    let base = snap.baseline.as_ref().expect("gate B has a baseline");
    assert_eq!(base.release.version_id, "10.2");
    let modules: Vec<&str> = base.selinux.modules.keys().map(|m| m.as_str()).collect();
    assert_eq!(modules, ["extra_varrun", "permissive_rhcd_t"]);
    let dir = TempDir::new().expect("tempdir");
    render_all(&snap, &RenderContext { target: None }, dir.path()).expect("render");
    let containerfile = read(&dir, "Containerfile");
    assert!(
        !containerfile.contains("semanage permissive -a rhcd_t"),
        "the base already holds permissive_rhcd_t"
    );
}

#[test]
fn gate_b_containerfile() {
    insta::assert_snapshot!(read(&export(), "Containerfile"));
}

#[test]
fn gate_b_verify_base() {
    insta::assert_snapshot!(read(&export(), VERIFY_BASE));
}

/// The em dash (U+2014), which the project's voice rule keeps out of
/// generated text.
const EM_DASH: char = '\u{2014}';

/// HTML character references that a browser displays as an em dash, so
/// the HTML report would show one even though the raw text has none.
const EM_DASH_ENTITIES: [&str; 3] = ["&mdash;", "&#8212;", "&#x2014;"];

/// Generated text carries no em dash: the Containerfile and the audit
/// report, Markdown and HTML, rendered from the gate B export. Text the
/// host itself wrote is not generated, so the check reads lines the
/// renderers produce, not this fixture.
#[test]
fn gate_b_generated_text_has_no_em_dash() {
    let dir = export();
    for name in ["Containerfile", "audit-report.md", "audit-report.html"] {
        let text = read(&dir, name);
        let hits: Vec<&str> = text
            .lines()
            .filter(|l| {
                let lower = l.to_ascii_lowercase();
                l.contains(EM_DASH) || EM_DASH_ENTITIES.iter().any(|e| lower.contains(e))
            })
            .collect();
        assert!(
            hits.is_empty(),
            "{name} has an em dash:\n{}",
            hits.join("\n")
        );
    }
}
