//! `unmanaged-links.tar` and `unmanaged-links.txt`: the symlinks a
//! directory `COPY unmanaged/...` would carry, written beside the
//! Containerfile that `ADD`s the archive.
//!
//! podman on a Mac reads the build context over a file share that drops
//! a link whose target does not exist on the Mac, without an error. `ADD`
//! unpacks the archive inside the build, so every build path gets the
//! same links, and no tarball holds a link under `unmanaged/`.

use std::path::Path;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderError;
use inspectah_core::types::nonrpm::UnmanagedFile;

use super::tarball::append_symlink;
use super::unmanaged::carried_unmanaged_links;

/// The archive's name beside the Containerfile.
pub const UNMANAGED_LINKS_TAR: &str = "unmanaged-links.tar";

/// The listing's name beside the Containerfile.
pub const UNMANAGED_LINKS_LIST: &str = "unmanaged-links.txt";

/// The mode Linux reports for every symlink, and so the one the scanned
/// host had: the snapshot records no other.
const LINK_MODE: u32 = 0o777;

/// Write `out/unmanaged-links.tar` and `out/unmanaged-links.txt` for the
/// links [`carried_unmanaged_links`] holds, and neither file when it
/// holds none. Returns the number of links written.
///
/// **Every path that renders a Containerfile must call this beside it,
/// from the same snapshot**: the Containerfile's unmanaged section `ADD`s
/// the archive under exactly the condition this writes it, so an output
/// set holding the one without the other fails at that line under
/// `podman build`, or builds an image without the links.
///
/// The archive is uncompressed and holds symlink entries only, so
/// unpacking it changes no directory a `COPY` or the base image made.
/// Each entry is the image path without its leading `/`, sorted by path
/// bytes, with GNU headers (long names and long targets get GNU
/// long-name and long-link records), each target exactly as the snapshot
/// holds it, never normalized (`file/.` stays `file/.`), uid and gid 0
/// with no user or group name (the owner `COPY` gives every unmanaged
/// path; `ADD` keeps the header owner and the ownership section's
/// `chown -h` runs after it), mode 0777, and the link's own mtime as the
/// walk recorded it. Every
/// field comes from the snapshot, so one snapshot gives the same bytes
/// on any machine at any time.
///
/// The listing has one `/<path> -> <target>` line per entry, in the
/// archive's order, with control characters escaped so a line break in a
/// target cannot split a line.
pub fn write_unmanaged_links(snap: &InspectionSnapshot, out: &Path) -> Result<usize, RenderError> {
    let mut links = carried_unmanaged_links(snap);
    if links.is_empty() {
        return Ok(0);
    }
    links.sort_by(|a, b| image_rel(a).as_bytes().cmp(image_rel(b).as_bytes()));

    let mut builder = tar::Builder::new(Vec::new());
    let mut list = String::new();
    for link in &links {
        let rel = image_rel(link);
        let mut header = tar::Header::new_gnu();
        header.set_uid(0);
        header.set_gid(0);
        header.set_mode(LINK_MODE);
        header.set_mtime(link.provenance.last_modified);
        append_symlink(&mut builder, &mut header, rel, link.link_target.as_bytes()).map_err(
            |e| {
                RenderError::Failed(format!(
                    "cannot add the unmanaged link {} to {UNMANAGED_LINKS_TAR}: {e}",
                    escaped(&link.path)
                ))
            },
        )?;
        list.push_str(&format!(
            "/{} -> {}\n",
            escaped(rel),
            escaped(&link.link_target)
        ));
    }
    let archive = builder.into_inner()?;
    std::fs::write(out.join(UNMANAGED_LINKS_TAR), archive)?;
    std::fs::write(out.join(UNMANAGED_LINKS_LIST), list)?;
    Ok(links.len())
}

/// A link's image path without its leading `/`: its entry in the archive.
fn image_rel(link: &UnmanagedFile) -> &str {
    link.path.trim_start_matches('/')
}

/// `text` with control characters escaped, as the reader names a member.
fn escaped(text: &str) -> String {
    text.escape_debug().to_string()
}
