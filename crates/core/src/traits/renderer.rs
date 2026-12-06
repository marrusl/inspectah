use std::path::Path;

/// Render-time context — carries target and triage info.
/// Phase 1: target is None, triage_actions is empty.
/// Signature is correct for later phases from the start.
pub struct RenderContext {
    pub target: Option<crate::types::preflight::RenderTarget>,
}

pub trait Renderer: Send + Sync {
    fn name(&self) -> &str;
    fn render(
        &self,
        snapshot: &crate::snapshot::InspectionSnapshot,
        context: &RenderContext,
        output_dir: &Path,
    ) -> Result<(), RenderError>;
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("render failed: {0}")]
    Failed(String),
    /// A path in the export the packer could not read or search. The
    /// export stops rather than leave it out.
    #[error(
        "cannot read {} to pack the export: give the exporting user read and \
         search access to it, or export as root",
        path.display()
    )]
    Unreadable { path: std::path::PathBuf },
}
