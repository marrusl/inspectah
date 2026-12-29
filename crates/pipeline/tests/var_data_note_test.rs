//! The `/var` data note: inspectah plans nothing under `/var` but
//! personal crontabs, and the generated README, the audit report and the HTML report's Storage
//! section each say so in the same words.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::storage::StorageSection;
use inspectah_pipeline::render::{audit, readme, report};

/// The note in Markdown, as the README and the audit report write it.
const NOTE_MARKDOWN: &str = "inspectah does not plan or carry data under `/var`, \
     except personal crontabs. A new deployment starts with a `/var` that holds nothing else \
     from this host, and image updates do not change `/var` after that, except to add a crontab \
     for a user who has none. Move application data under `/var`, such as databases and service \
     state, separately.";

/// The note as the HTML report writes it: code spans as `<code>`, and
/// `/` as the autoescape writes it.
const NOTE_HTML: &str = "inspectah does not plan or carry data under <code>&#x2f;var</code>, \
     except personal crontabs. A new deployment starts with a <code>&#x2f;var</code> that \
     holds nothing else from this host, \
     and image updates do not change <code>&#x2f;var</code> after that, except to add a crontab \
     for a user who has none. Move application data \
     under <code>&#x2f;var</code>, such as databases and service state, separately.";

/// A scan with a storage section, which is what opens the reports'
/// Storage sections.
fn scan() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.storage = Some(StorageSection::default());
    snap
}

#[test]
fn each_output_carries_the_note_once() {
    let snap = scan();
    let readme = readme::render_readme(&snap);
    let audit = audit::render_audit(&snap, &Default::default());
    let html = report::render_report(&snap, &RenderContext { target: None });
    for (output, text, note) in [
        ("README", &readme, NOTE_MARKDOWN),
        ("audit report", &audit, NOTE_MARKDOWN),
        ("HTML report", &html, NOTE_HTML),
    ] {
        assert_eq!(text.matches(note).count(), 1, "{output}:\n{text}");
    }
}

/// The README note sits under "Build and deploy", and the audit note
/// in the Storage section.
#[test]
fn the_note_sits_in_its_section() {
    let snap = scan();
    let readme = readme::render_readme(&snap);
    let build = readme
        .split_once("## Build and deploy")
        .map(|(_, rest)| rest.split("\n## ").next().unwrap_or(rest))
        .unwrap_or_else(|| panic!("the README has a build section:\n{readme}"));
    assert!(build.contains(NOTE_MARKDOWN), "{readme}");

    let audit = audit::render_audit(&snap, &Default::default());
    let storage = audit
        .split_once("### Storage")
        .map(|(_, rest)| rest.split("\n## ").next().unwrap_or(rest))
        .unwrap_or_else(|| panic!("the audit report has a Storage section:\n{audit}"));
    assert!(storage.contains(NOTE_MARKDOWN), "{audit}");
}
