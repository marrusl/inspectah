//! `compose/`: each included compose file's shipped content, at its host
//! path under `compose/`, for the Containerfile's compose note to point
//! at.
//!
//! One writer for every output: the scan and the aggregate command
//! (`render_all`) and refine's export call it, so a scan or aggregate
//! tarball equals an untouched refine export of it (convergence spec
//! § 12.2). On a fleet path with more than one variant the selected one
//! is written here and each alternative under `aggregate/variants/`
//! ([`super::aggregate_variants`]), so a later selection can ship it.

use std::path::Path;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::aggregate::VariantSelection;
use inspectah_core::types::containers::ComposeFile;
use inspectah_core::types::redaction::RedactionState;

/// Where the compose files are written, under the output root.
pub const COMPOSE_DIR: &str = "compose";

/// The bytes a compose file ships with: its captured content, with the
/// compose secret scrub applied again when the snapshot was redacted (the
/// redaction pass already scrubbed it; a second pass changes nothing on
/// scrubbed text). `None` when the collector captured no content.
pub fn compose_content(snap: &InspectionSnapshot, file: &ComposeFile) -> Option<String> {
    let raw = file.raw_content.as_deref()?;
    let redacted = snap
        .redaction_state
        .as_ref()
        .is_some_and(|r| !matches!(r, RedactionState::Raw));
    Some(if redacted {
        inspectah_core::redaction::scrub_compose_secrets(raw)
    } else {
        raw.to_owned()
    })
}

/// Write `compose/<path>` for every included compose file of `snap` that
/// ships: one per path, the selected variant on a fleet path with
/// several, never an alternative. A file the collector captured no content
/// for has nothing to write. A path that could leave `out`
/// ([`is_safe_compose_path`]) is skipped with a line on stderr, so one
/// hostile path does not fail the scan or the export.
pub fn write_compose_files(snap: &InspectionSnapshot, out: &Path) -> std::io::Result<()> {
    let Some(containers) = snap.containers.as_ref() else {
        return Ok(());
    };
    let shipped = containers.compose_files.iter().filter(|c| {
        c.disposition.is_included() && c.variant_selection != VariantSelection::Alternative
    });
    for file in shipped {
        let Some(content) = compose_content(snap, file) else {
            continue;
        };
        if !is_safe_compose_path(&file.path) {
            eprintln!(
                "compose export: skipping hostile path: {}",
                sanitize_path_for_log(&file.path)
            );
            continue;
        }
        // Mirror the host's layout: compose/opt/myapp/docker-compose.yml
        let dest = out.join(COMPOSE_DIR).join(&file.path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, content)?;
    }
    Ok(())
}

/// Whether a compose file's recorded path is safe to write under the
/// output root: relative, with no `..` component and no control
/// character. The collector records it relative to the host root.
pub fn is_safe_compose_path(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    if Path::new(path)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    !path.bytes().any(|b| b < 0x20 || b == 0x7f)
}

/// A path for stderr, its control characters replaced.
fn sanitize_path_for_log(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::containers::ContainerSection;

    #[test]
    fn compose_paths_that_could_leave_the_root_are_refused() {
        let cases: &[(&str, bool)] = &[
            ("../../../etc/passwd", false),
            ("foo/../../../etc/shadow", false),
            ("/etc/shadow", false),
            ("/opt/myapp/docker-compose.yml", false),
            ("", false),
            ("foo\nbar.yml", false),
            ("foo\x00bar.yml", false),
            ("opt/myapp/docker-compose.yml", true),
            ("docker-compose.yml", true),
            ("app/compose/prod.yml", true),
        ];
        for (path, safe) in cases {
            assert_eq!(is_safe_compose_path(path), *safe, "{path:?}");
        }
    }

    /// One file per path: the included selected variant, never an
    /// alternative and never an excluded file.
    #[test]
    fn writes_the_selected_included_file_only() {
        let file = |path: &str, content: &str, selection, include: bool| ComposeFile {
            path: path.into(),
            raw_content: Some(content.into()),
            variant_selection: selection,
            disposition: if include {
                Disposition::included()
            } else {
                Disposition::excluded()
            },
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.containers = Some(ContainerSection {
            compose_files: vec![
                file(
                    "opt/a/compose.yml",
                    "selected\n",
                    VariantSelection::Selected,
                    true,
                ),
                file(
                    "opt/a/compose.yml",
                    "other\n",
                    VariantSelection::Alternative,
                    true,
                ),
                file("opt/b/compose.yml", "off\n", VariantSelection::Only, false),
            ],
            ..Default::default()
        });
        let dir = tempfile::tempdir().expect("tempdir");
        write_compose_files(&snap, dir.path()).expect("writes");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("compose/opt/a/compose.yml")).expect("a"),
            "selected\n"
        );
        assert!(!dir.path().join("compose/opt/b").exists());
    }
}
