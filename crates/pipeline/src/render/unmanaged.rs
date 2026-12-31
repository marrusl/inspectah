use inspectah_core::machine_state::{Screened, ScreenedExecutor, payload_credential};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::machine_state::MachineStateMember;
use inspectah_core::types::nonrpm::{
    FileType, PayloadRedaction, UncheckedPayload, UnmanagedFile, UnmanagedFileSection,
};
use inspectah_core::types::redaction::{
    Confidence, DetectionMethod, RedactionFinding, RedactionKind, RedactionState, SecretInPlace,
};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_core::types::warnings::Warning;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};

use crate::export_warning::ExportWarning;
use crate::redaction::engine::{
    SnapshotText, is_redacted_copy_of, record_late_findings, redact_payload, screen_link_target,
};
use crate::redaction::in_place::{
    add_in_place, link_in_place, payload_in_place, unchecked_in_place,
};

use super::configtree::{
    BASE_LINKS_DIR, DirectoryModes, base_link_above, unmanaged_file_withheld, validate_path,
};
use super::language_packages::sanitize_for_comment;
use super::ownership::OwnershipPlan;
use super::safety::{CopyToken, has_line_break_or_control};

/// The export directory unmanaged payloads ship under, which every
/// unmanaged `COPY` reads from.
pub const UNMANAGED_DIR: &str = "unmanaged";

/// The mode bits an unmanaged payload keeps from the host: its permission
/// bits. `COPY` gives the image file the mode of its build-context copy,
/// so the bundle, both export tarballs and `inspectah build`'s extraction
/// all carry them. Setuid, setgid and sticky are dropped: a file no
/// package installs does not gain privilege in the image unreviewed.
pub const PAYLOAD_MODE_BITS: u32 = 0o777;

/// The mode each unmanaged payload is staged with, by image path: the
/// ownership plan's (spec § 5.2), which already holds § 5.4's fallback
/// narrowing, with `u+r` so a rootless build can read it. Both export
/// paths ask this: the bundler when it copies a payload from the host,
/// and refine when it re-extracts one from the scan tarball, so a mode
/// the plan narrows is never staged wider.
pub struct PayloadModes(BTreeMap<String, u32>);

impl PayloadModes {
    /// The plan's staged modes for `snap`, with the uploads the export
    /// proved: a package that installs from one can create the account a
    /// payload's mode depends on (§ 5.4).
    pub fn of(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Self {
        let plan = OwnershipPlan::from_snapshot(snap, uploads);
        Self(
            plan.staged_file_modes()
                .into_iter()
                .map(|(path, mode)| (path.to_owned(), u32::from(mode.bits())))
                .collect(),
        )
    }

    /// The mode to stage the payload at image path `path` (the leading
    /// `/` optional) with. A payload the plan does not cover, a `/srv`
    /// finding that no `COPY` carries, keeps `unplanned`, the mode its
    /// copy would otherwise get, masked with [`PAYLOAD_MODE_BITS`].
    pub fn mode(&self, path: &str, unplanned: u32) -> u32 {
        Destination::new(&format!("/{}", path.trim_start_matches('/')))
            .ok()
            .and_then(|dest| self.0.get(dest.as_str()).copied())
            .unwrap_or(unplanned & PAYLOAD_MODE_BITS)
    }
}

/// Whether `rel`, a path relative to an export root, is an unmanaged
/// payload: [`UNMANAGED_DIR`] followed by at least one more component,
/// every one an ordinary name. A path with a root, a leading `.` or any
/// `..` is never one, so the answer does not rest on the caller having
/// refused traversal first.
pub fn is_unmanaged_payload(rel: &Path) -> bool {
    let mut components = rel.components();
    if components.next() != Some(Component::Normal(OsStr::new(UNMANAGED_DIR))) {
        return false;
    }
    let mut below = false;
    for component in components {
        if !matches!(component, Component::Normal(_)) {
            return false;
        }
        below = true;
    }
    below
}

/// Single-quote a path for safe shell interpolation in RUN directives.
fn shell_escape(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// `path` proved for a bare `COPY` argument. `validate_path` is asked
/// first, as the config tree stager asks it, so the two refuse alike.
fn copy_path(path: &str) -> Result<CopyToken, String> {
    validate_path(path.trim_start_matches('/')).map_err(|e| e.to_string())?;
    CopyToken::parse(path).map_err(|e| e.to_string())
}

/// Why `ln -sfn` cannot be emitted for a symlink, if it cannot. Both
/// operands are single-quoted, which keeps every byte but a line break
/// inert to the shell, and a line break inside the quotes still ends the
/// Containerfile instruction. The link path must also pass
/// `validate_path`; the target may be relative and may climb with `..`.
fn symlink_refusal(file: &UnmanagedFile) -> Option<String> {
    if let Err(e) = validate_path(file.path.trim_start_matches('/')) {
        return Some(format!("the link path is refused: {e}"));
    }
    if has_line_break_or_control(&file.link_target) {
        return Some("the target holds a line break or control character".into());
    }
    None
}

/// The scan root that the bootc target family links into `/var`.
///
/// On fedora-bootc, centos-bootc and rhel-bootc `/srv` is a symlink to
/// `/var/srv`, so a `COPY` into it writes into `/var/srv`, which is unpacked
/// once on first boot and never touched by a later image update.
const VAR_BACKED_SCAN_ROOT: &str = "srv";

/// Where an included unmanaged finding lands on a bootc target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnmanagedDestination {
    /// A plain image directory (`/opt`, `/usr/local`): the Containerfile
    /// carries it with `COPY`.
    Image,
    /// Under `/srv`, which resolves into `/var/srv`: machine-local data
    /// for the `/var` strategy, never a `COPY`.
    VarSrv,
}

impl UnmanagedDestination {
    /// Classify a finding by its path, matching whole path components so
    /// that `/srvdata` is not mistaken for `/srv`.
    pub fn of(path: &str) -> Self {
        if std::path::Path::new(path.trim_start_matches('/')).starts_with(VAR_BACKED_SCAN_ROOT) {
            Self::VarSrv
        } else {
            Self::Image
        }
    }
}

/// The highest directory above an image-bound unmanaged finding that the
/// base image holds as a link, and the link's recorded text (spec § 7.5):
/// a `COPY` or `mkdir -p` into the finding's directory would write through
/// or replace that link, so the finding is withheld like a configuration
/// file there. Its payload is staged under [`BASE_LINKS_DIR`], where no
/// `COPY` reads it ([`payload_dir`]), and the configuration section's
/// FIXME names the link. A `/srv` finding is left to the `/var` strategy
/// and never asks. The render, the ownership plan, `verify-base.sh`'s
/// list and every stager read this one decision.
pub fn unmanaged_base_link<'s>(
    snap: &'s InspectionSnapshot,
    file: &UnmanagedFile,
) -> Option<(Destination, &'s str)> {
    if UnmanagedDestination::of(&file.path) != UnmanagedDestination::Image {
        return None;
    }
    base_link_above(snap, &Destination::new(&file.path).ok()?)
}

/// The export directory an included unmanaged payload is staged under:
/// [`BASE_LINKS_DIR`] under a directory the base holds as a link
/// ([`unmanaged_base_link`]), [`UNMANAGED_DIR`] otherwise.
pub fn payload_dir(snap: &InspectionSnapshot, file: &UnmanagedFile) -> &'static str {
    if unmanaged_base_link(snap, file).is_some() {
        BASE_LINKS_DIR
    } else {
        UNMANAGED_DIR
    }
}

/// Each payload the bundler stages under [`BASE_LINKS_DIR`], as its path
/// relative to that directory: the included findings it copies or
/// recreates whose [`payload_dir`] is that directory. The config tree's
/// stager writes there after the bundler, and reuses the directories on
/// the way to these paths as its own.
pub(crate) fn base_link_payloads(snap: &InspectionSnapshot) -> Vec<&Path> {
    snap.unmanaged_files
        .iter()
        .flat_map(|s| &s.items)
        .filter(|f| f.disposition.is_included() && unmanaged_file_withheld(f).is_none())
        .filter(|f| payload_dir(snap, f) == BASE_LINKS_DIR)
        .map(|f| Path::new(f.path.trim_start_matches('/')))
        .collect()
}

/// Paths of included unmanaged findings that live under `/srv`, in
/// snapshot order. The Containerfile and the audit report both name them.
pub fn included_var_srv_paths(snap: &InspectionSnapshot) -> Vec<&str> {
    snap.unmanaged_files
        .iter()
        .flat_map(|s| &s.items)
        .filter(|f| {
            f.disposition.is_included()
                && unmanaged_file_withheld(f).is_none()
                && UnmanagedDestination::of(&f.path) == UnmanagedDestination::VarSrv
        })
        .map(|f| f.path.as_str())
        .collect()
}

/// One clause per kind of included unmanaged payload redaction changed
/// or the export leaves out, each with its count: the copies holding
/// placeholders, the files redaction could not check, and the symlinks
/// whose target held a credential. Empty when every included payload
/// ships as read.
///
/// The bundler records redaction only on the files it bundles, which are
/// the included ones, and a refine export carries only included files,
/// so both the scan and the export count those. The refine route's
/// sensitivity summary lists these clauses, and
/// [`unmanaged_redaction_notice`] joins them, so the 428 reason, the
/// scan's line and the export header say the same thing.
pub fn unmanaged_redaction_reasons(snap: &InspectionSnapshot) -> Vec<String> {
    let included: Vec<&UnmanagedFile> = snap
        .unmanaged_files
        .iter()
        .flat_map(|s| &s.items)
        .filter(|f| f.disposition.is_included())
        .collect();
    let count = |pred: fn(PayloadRedaction) -> bool| {
        included
            .iter()
            .filter(|f| pred(f.payload_redaction))
            .count()
    };
    let files = |n: usize| if n == 1 { "file" } else { "files" };
    let redacted = count(|r| r == PayloadRedaction::Redacted);
    let withheld = count(|r| r.withheld().is_some());
    let links = count(|r| r == PayloadRedaction::LinkTargetCredential);
    let mut reasons = Vec::new();
    if redacted > 0 {
        reasons.push(format!(
            "{redacted} unmanaged {} redacted before bundling",
            files(redacted)
        ));
    }
    if withheld > 0 {
        reasons.push(format!(
            "{withheld} unmanaged {} left out, not checkable for credentials",
            files(withheld)
        ));
    }
    if links > 0 {
        let noun = if links == 1 { "symlink" } else { "symlinks" };
        reasons.push(format!(
            "{links} unmanaged {noun} left out, the target holding a credential"
        ));
    }
    reasons
}

/// The notice that the unmanaged payloads ship redacted copies, or leave
/// out files, by count, pointing at `secrets-review.md`; `None` when every
/// included payload ships as read. `inspectah scan` prints it after the
/// tarball is written and a refine export carries it in its warnings.
pub fn unmanaged_redaction_notice(snap: &InspectionSnapshot) -> Option<ExportWarning> {
    let reasons = unmanaged_redaction_reasons(snap);
    (!reasons.is_empty())
        .then(|| ExportWarning::notice(format!("{}; see secrets-review.md.", reasons.join("; "))))
}

/// Comment block that replaces `COPY` for `/srv` findings. A link is
/// named with its target: none is staged, so the note is where it is
/// recorded.
fn var_srv_comment_lines(files: &[&UnmanagedFile]) -> Vec<String> {
    let mut lines = vec![
        "#".into(),
        "# Not copied: /srv is a symlink to /var/srv on bootc images, so content".into(),
        "# there is machine-local data that belongs to the /var lifecycle, not".into(),
        "# image content. A COPY would land in /var/srv once, on first boot, and".into(),
        "# no later image update would change it. Carry it with your /var".into(),
        "# strategy: restore it into /var/srv after deployment, or give it its".into(),
        "# own mount. The files are in this export under unmanaged/srv/.".into(),
    ];
    lines.extend(files.iter().map(|f| {
        if f.file_type == FileType::Symlink && !f.link_target.is_empty() {
            format!(
                "#   {} -> {}",
                sanitize_for_comment(&f.path),
                sanitize_for_comment(&f.link_target)
            )
        } else {
            format!("#   {}", f.path)
        }
    }));
    lines
}

/// The included unmanaged files the Containerfile renders: a file under
/// `/etc/systemd/system`, at the machine-id, one the bundle could not
/// check or one under a directory the base holds as a link is withheld,
/// and the configuration section names it in a FIXME (`staged_writes`).
fn rendered_files<'s>(
    snap: &'s InspectionSnapshot,
    section: &'s UnmanagedFileSection,
) -> Vec<&'s UnmanagedFile> {
    section
        .items
        .iter()
        .filter(|f| {
            f.disposition.is_included()
                && unmanaged_file_withheld(f).is_none()
                && unmanaged_base_link(snap, f).is_none()
        })
        .collect()
}

/// How the Containerfile carries one directory's regular files. Every
/// path on a `COPY` line is a proved `CopyToken`: `COPY` has no quoting,
/// and a line terminator in a path would end the instruction and start
/// one the snapshot chose. A refused path gets a FIXME instead.
enum RegularCopy<'a> {
    /// Two or more files: one `COPY` of the directory, which carries them
    /// all, or the reason its path is refused.
    Directory(Result<CopyToken, String>, Vec<&'a UnmanagedFile>),
    /// One file or none: a `COPY` of each, or the reason its path is
    /// refused.
    Files(Vec<(&'a UnmanagedFile, Result<CopyToken, String>)>),
}

impl<'a> RegularCopy<'a> {
    /// Whether an emitted `COPY` line carries `file`, a regular file or a
    /// symlink. A directory `COPY` is recursive, so it carries everything
    /// the bundler stages under the directory, by path component:
    /// `/opt/app2/x` is not under `/opt/app`, and neither is a path that
    /// climbs out of it with `..`.
    fn carries(&self, file: &UnmanagedFile) -> bool {
        match self {
            Self::Directory(Ok(dir), _) => {
                let path = std::path::Path::new(&file.path);
                path.starts_with(dir.as_str())
                    && !path
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
            }
            Self::Directory(Err(_), _) => false,
            Self::Files(files) => files
                .iter()
                .any(|(f, copy)| copy.is_ok() && f.path == file.path),
        }
    }
}

/// Whether any `COPY` line among `copies` carries `file`: its own
/// `COPY`, or a directory `COPY` of its directory or of an ancestor,
/// whichever order the lines come in. The "not copied" FIXMEs and the
/// symlink `ln` lines both read this, so a symlink gets an `ln` line only
/// when no `COPY` recreates it.
fn is_copied(copies: &[DirectoryCopy<'_>], file: &UnmanagedFile) -> bool {
    copies.iter().any(|d| d.regular.carries(file))
}

/// One parent directory's image-bound files, as the Containerfile
/// carries them.
struct DirectoryCopy<'a> {
    dir: String,
    regular: RegularCopy<'a>,
    symlinks: Vec<&'a UnmanagedFile>,
}

/// The `COPY` and `ln -sfn` decisions for `included`, one per parent
/// directory in path order. Files under `/srv` are left out: the `/var`
/// strategy carries them, never a `COPY`.
fn directory_copies<'a>(included: &[&'a UnmanagedFile]) -> Vec<DirectoryCopy<'a>> {
    let mut groups: BTreeMap<String, Vec<&UnmanagedFile>> = BTreeMap::new();
    for file in included
        .iter()
        .filter(|f| UnmanagedDestination::of(&f.path) == UnmanagedDestination::Image)
    {
        let parent = std::path::Path::new(&file.path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "/".to_string());
        groups.entry(parent).or_default().push(file);
    }
    groups
        .into_iter()
        .map(|(dir, files)| {
            // Separate symlinks from regular files for distinct rendering.
            let (symlinks, regular): (Vec<_>, Vec<_>) = files
                .into_iter()
                .partition(|f| f.file_type == FileType::Symlink);
            let regular = if regular.len() > 1 {
                RegularCopy::Directory(copy_path(&dir), regular)
            } else {
                RegularCopy::Files(
                    regular
                        .into_iter()
                        .map(|f| (f, copy_path(&f.path)))
                        .collect(),
                )
            };
            DirectoryCopy {
                dir,
                regular,
                symlinks,
            }
        })
        .collect()
}

/// The directory `COPY` lines [`unmanaged_file_lines`] writes: each
/// destination directory and the files it carries there, for
/// `verify-base.sh`'s list.
pub(crate) fn directory_copy_destinations(snap: &InspectionSnapshot) -> Vec<(String, Vec<&str>)> {
    let Some(section) = &snap.unmanaged_files else {
        return Vec::new();
    };
    let included = rendered_files(snap, section);
    directory_copies(&included)
        .into_iter()
        .filter_map(|copy| match copy.regular {
            RegularCopy::Directory(Ok(dir), files) => Some((
                dir.as_str().to_owned(),
                files.iter().map(|f| f.path.as_str()).collect(),
            )),
            _ => None,
        })
        .collect()
}

/// The directory each `RUN mkdir -p` of [`unmanaged_file_lines`] makes for
/// a link no `COPY` carries, for `verify-base.sh`'s list: `mkdir -p`
/// follows a link above its operand as `COPY` does.
pub(crate) fn link_directory_destinations(snap: &InspectionSnapshot) -> Vec<String> {
    let Some(section) = &snap.unmanaged_files else {
        return Vec::new();
    };
    let included = rendered_files(snap, section);
    let copies = directory_copies(&included);
    let mut dirs: Vec<String> = Vec::new();
    for copy in &copies {
        let made = copy.symlinks.iter().any(|file| {
            !file.link_target.is_empty()
                && !is_copied(&copies, file)
                && symlink_refusal(file).is_none()
        });
        if made && !dirs.contains(&copy.dir) {
            dirs.push(copy.dir.clone());
        }
    }
    dirs
}

/// The included links a directory `COPY unmanaged/<dir>/` line carries,
/// its own directory's or an ancestor's ([`is_copied`]), each with a
/// target. These travel in `unmanaged-links.tar`
/// ([`super::links_tar::write_unmanaged_links`]), never as staged links:
/// podman on a Mac reads the build context over a file share that drops
/// a link whose target does not exist there. A link no `COPY` carries
/// keeps its `ln -sfn` line, FIXME or comment. The section
/// [`unmanaged_file_lines`] renders and the archive both read this, so
/// they agree.
pub fn carried_unmanaged_links(snap: &InspectionSnapshot) -> Vec<&UnmanagedFile> {
    let Some(section) = &snap.unmanaged_files else {
        return Vec::new();
    };
    let included = rendered_files(snap, section);
    let copies = directory_copies(&included);
    copies
        .iter()
        .flat_map(|copy| copy.symlinks.iter().copied())
        .filter(|file| !file.link_target.is_empty() && is_copied(&copies, file))
        .collect()
}

/// The Containerfile section that adds `unmanaged-links.tar`, rendered
/// after every unmanaged `COPY` and `ln -sfn` line when a link is
/// carried.
const LINKS_SECTION: [&str; 4] = [
    "# Symlinks below the directories copied above, kept with their",
    "# original targets. ADD unpacks the archive inside the build; a COPY",
    "# loses links whose targets do not exist on the build machine.",
    "# Listed in unmanaged-links.txt.",
];

/// Render Containerfile lines for unmanaged files.
///
/// Groups files by parent directory for readability.
/// Includes warning block per spec.
pub fn unmanaged_file_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let section = match &snap.unmanaged_files {
        Some(s) if !s.items.is_empty() => s,
        _ => return Vec::new(),
    };

    let included = rendered_files(snap, section);

    if included.is_empty() {
        return Vec::new();
    }

    let mut lines = vec![
        String::new(),
        "# === Unmanaged files (no package manager provenance) ===".into(),
        "# These files were copied directly from the source host. They have".into(),
        "# no upstream update path and must be manually maintained.".into(),
    ];
    if included
        .iter()
        .any(|f| f.payload_redaction == PayloadRedaction::Redacted)
    {
        lines
            .push("# Credentials in some were replaced with REDACTED_* placeholders before".into());
        lines.push("# bundling: secrets-review.md says how to supply the real values.".into());
    }

    // A refused path gets a FIXME only when no other `COPY` carries it:
    // a directory `COPY` of an ancestor carries a nested file whose own
    // path it could not name.
    let copies = directory_copies(&included);
    for DirectoryCopy {
        dir,
        regular,
        symlinks,
    } in &copies
    {
        match regular {
            RegularCopy::Directory(Ok(path), _) => {
                let rel = path.as_str().trim_start_matches('/');
                lines.push(format!("COPY unmanaged/{rel}/ /{rel}/"));
            }
            RegularCopy::Directory(Err(_), files)
                if files.iter().all(|f| is_copied(&copies, f)) => {}
            RegularCopy::Directory(Err(why), _) => lines.push(format!(
                "# FIXME: unmanaged files under {} not copied: the directory path {why}",
                sanitize_for_comment(dir)
            )),
            RegularCopy::Files(files) => {
                for (file, copy) in files {
                    match copy {
                        Ok(path) => {
                            let rel = path.as_str().trim_start_matches('/');
                            lines.push(format!("COPY unmanaged/{rel} {path}"));
                        }
                        Err(_) if is_copied(&copies, file) => {}
                        Err(why) => lines.push(format!(
                            "# FIXME: unmanaged file {} not copied: the path {why}",
                            sanitize_for_comment(&file.path)
                        )),
                    }
                }
            }
        }

        // Symlinks no COPY carries are recreated with `ln -sfn` so the
        // image preserves the original link topology. Unknown targets get
        // advisory comments. `mkdir -p` first: no COPY creates a directory
        // that holds only links, and `ln` does not create its link's
        // parent. `--` ends option parsing, so a target such as `--x`
        // stays an operand. `-n` replaces a destination that is already a
        // symlink to a directory, such as one the base image ships, where
        // plain `-f` follows it and creates the link inside that
        // directory. A real directory at the destination still gets the
        // link inside it; the base images ship `/opt` and `/usr/local`
        // empty, so only an earlier step of the build could put one there.
        for file in symlinks {
            if file.link_target.is_empty() {
                lines.push(format!(
                    "# SYMLINK: {} -> unknown (recreate manually)",
                    file.path
                ));
            } else if is_copied(&copies, file) {
                // The `COPY` that carries it recreates the link with its
                // recorded target. An `ln` after it would follow the link
                // if it points at a directory.
            } else if let Some(why) = symlink_refusal(file) {
                lines.push(format!(
                    "# FIXME: unmanaged symlink {} -> {} not recreated: {why}",
                    sanitize_for_comment(&file.path),
                    sanitize_for_comment(&file.link_target)
                ));
            } else {
                lines.push(format!(
                    "RUN mkdir -p -- {} && ln -sfn -- {} {}",
                    shell_escape(dir),
                    shell_escape(&file.link_target),
                    shell_escape(&file.path)
                ));
            }
        }
    }

    if !carried_unmanaged_links(snap).is_empty() {
        lines.extend(LINKS_SECTION.iter().map(|l| l.to_string()));
        lines.push(format!("ADD {} /", super::links_tar::UNMANAGED_LINKS_TAR));
    }

    let var_srv: Vec<&UnmanagedFile> = included
        .iter()
        .copied()
        .filter(|f| UnmanagedDestination::of(&f.path) == UnmanagedDestination::VarSrv)
        .collect();
    if !var_srv.is_empty() {
        lines.extend(var_srv_comment_lines(&var_srv));
    }

    lines
}

/// Largest text payload the bundler reads whole to redact. Larger text is
/// withheld ([`UncheckedPayload::TooLarge`]).
const PAYLOAD_REDACTION_LIMIT: u64 = 8 * 1024 * 1024;

/// Byte-order marks of UTF-16 and UTF-32 text, whose ASCII characters
/// carry NUL bytes.
const WIDE_TEXT_BOMS: &[&[u8]] = &[b"\xff\xfe", b"\xfe\xff", b"\x00\x00\xfe\xff"];

/// Whether a payload opening with `head` is binary, which ships byte for
/// byte: it is not UTF-8 (`is_utf8`), holds a NUL byte (`has_nul`), and
/// does not open with a UTF-16 or UTF-32 byte-order mark. UTF-8 is text
/// whatever bytes it holds, NUL included, and goes through redaction; a
/// payload that is neither is withheld, never shipped as read. ELF, gzip
/// and image files are not UTF-8 within their first bytes.
fn is_binary(head: &[u8], is_utf8: bool, has_nul: bool) -> bool {
    !is_utf8 && has_nul && !WIDE_TEXT_BOMS.iter().any(|bom| head.starts_with(bom))
}

/// What the bundler did with one regular payload.
enum PayloadCopy {
    /// Written as read: binary, or text redaction left alone.
    Written,
    /// Written as read under `--no-redaction`, with what a redacted scan
    /// would have reported about it.
    Raw(Vec<SecretInPlace>),
    /// Written redacted, with the findings to record for it: none for a
    /// file the snapshot holds, whose copy's findings stand.
    Redacted(Vec<RedactionFinding>),
    /// Not written: text redaction could not check.
    Unchecked(UncheckedPayload),
    /// Not written: the bytes read hold what the key screening withholds,
    /// so the file changed after the screening passed it.
    KeyFound(MachineStateMember),
}

/// Whether a stream of bytes is UTF-8, fed a chunk at a time: a character
/// split between two chunks is carried over to the next.
#[derive(Default)]
struct Utf8Stream {
    carry: Vec<u8>,
    invalid: bool,
}

impl Utf8Stream {
    fn feed(&mut self, bytes: &[u8]) {
        if self.invalid {
            return;
        }
        let joined;
        let bytes = if self.carry.is_empty() {
            bytes
        } else {
            joined = [std::mem::take(&mut self.carry).as_slice(), bytes].concat();
            &joined
        };
        if let Err(e) = std::str::from_utf8(bytes) {
            match e.error_len() {
                Some(_) => self.invalid = true,
                None => self.carry = bytes[e.valid_up_to()..].to_vec(),
            }
        }
    }

    /// Whether every byte fed was UTF-8, the last character whole.
    fn is_utf8(&self) -> bool {
        !self.invalid && self.carry.is_empty()
    }
}

/// Reads `inner` and writes each byte it hands out to `out`, noting any
/// NUL and whether the bytes are UTF-8, so what the key screening reads
/// is exactly what lands in the bundle.
struct TeeReader<R, W> {
    inner: R,
    out: W,
    has_nul: bool,
    utf8: Utf8Stream,
}

impl<R: Read, W: Write> Read for TeeReader<R, W> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.out.write_all(&buf[..n])?;
        self.has_nul |= buf[..n].contains(&0);
        self.utf8.feed(&buf[..n]);
        Ok(n)
    }
}

/// What [`copy_screened`] found in the bytes it wrote.
struct Streamed {
    /// The machine-state member the key screening found, if any.
    member: Option<MachineStateMember>,
    has_nul: bool,
    is_utf8: bool,
}

/// Create `dest` and the directories above it.
fn create_at(dest: &Path) -> io::Result<std::fs::File> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::File::create(dest)
}

/// Write `bytes` to `dest`, the directories above it created.
fn write_at(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    create_at(dest)?.write_all(bytes)
}

/// Stream what `reader` yields into `dest`, screening exactly those bytes
/// for keys as they pass ([`payload_credential`]), and say what they held.
/// `dest` is removed when the screening finds a key.
fn copy_screened(reader: impl Read, dest: &Path) -> io::Result<Streamed> {
    let mut tee = TeeReader {
        inner: reader,
        out: io::BufWriter::new(create_at(dest)?),
        has_nul: false,
        utf8: Utf8Stream::default(),
    };
    let member = payload_credential(&mut tee)?;
    tee.out.flush()?;
    if member.is_some() {
        std::fs::remove_file(dest)?;
    }
    Ok(Streamed {
        member,
        has_nul: tee.has_nul,
        is_utf8: tee.utf8.is_utf8(),
    })
}

/// A snapshot field holding a redacted copy of a payload's text.
struct Twin {
    kind: SnapshotText,
    /// The path the copy was redacted under.
    path: String,
    /// The copy, as `redact` left it.
    text: String,
}

/// Write the regular payload `file`, host path `path`, to `dest`, from
/// one open of the file, and say what was written. Every byte
/// written is screened for keys as written, so nothing the screening did
/// not read ships, even if the file changes meanwhile.
///
/// Under `--no-redaction` (`redacting` false) the file streams through as
/// read, and the copy is read back for what to list ([`raw_copy_in_place`]).
/// Otherwise a payload is classified by encoding: UTF-8 is text,
/// whatever bytes it holds; binary ([`is_binary`]) ships as read; anything
/// else, and text larger than [`PAYLOAD_REDACTION_LIMIT`], is not written.
/// Text the snapshot also holds (`twins`) ships the snapshot's own
/// redacted copy, when that copy was read from this text
/// ([`is_redacted_copy_of`]), and is not written otherwise; such a file
/// is never binary. Other text is redacted ([`redact_payload`]).
fn payload_copy(
    mut file: impl Read,
    dest: &Path,
    path: &str,
    redacting: bool,
    twins: &[Twin],
) -> io::Result<PayloadCopy> {
    if !redacting {
        let streamed = copy_screened(file, dest)?;
        return Ok(match streamed.member {
            Some(member) => PayloadCopy::KeyFound(member),
            None => PayloadCopy::Raw(raw_copy_in_place(dest, path, &streamed, twins)?),
        });
    }
    let mut head = Vec::new();
    (&mut file)
        .take(PAYLOAD_REDACTION_LIMIT + 1)
        .read_to_end(&mut head)?;
    if head.len() as u64 > PAYLOAD_REDACTION_LIMIT {
        let streamed = copy_screened(io::Cursor::new(&head).chain(file), dest)?;
        if let Some(member) = streamed.member {
            return Ok(PayloadCopy::KeyFound(member));
        }
        if twins.is_empty() && is_binary(&head, streamed.is_utf8, streamed.has_nul) {
            return Ok(PayloadCopy::Written);
        }
        std::fs::remove_file(dest)?;
        return Ok(PayloadCopy::Unchecked(UncheckedPayload::TooLarge));
    }
    if let Some(member) = payload_credential(&mut head.as_slice())? {
        return Ok(PayloadCopy::KeyFound(member));
    }
    let Ok(text) = std::str::from_utf8(&head) else {
        if twins.is_empty() && is_binary(&head, false, head.contains(&0)) {
            write_at(dest, &head)?;
            return Ok(PayloadCopy::Written);
        }
        return Ok(PayloadCopy::Unchecked(UncheckedPayload::NotUtf8));
    };
    let (shipped, findings) = match twins {
        [] => match redact_payload(text, path) {
            Some((redacted, findings)) => (redacted, findings),
            None => {
                write_at(dest, &head)?;
                return Ok(PayloadCopy::Written);
            }
        },
        [first, ..] => {
            if !twins
                .iter()
                .all(|t| is_redacted_copy_of(t.kind, &t.path, &t.text, text))
            {
                return Ok(PayloadCopy::Unchecked(UncheckedPayload::ChangedSinceScan));
            }
            if first.text == text {
                write_at(dest, &head)?;
                return Ok(PayloadCopy::Written);
            }
            (first.text.clone(), Vec::new())
        }
    };
    // The screening again, over the text that ships.
    if let Some(member) = payload_credential(&mut shipped.as_bytes())? {
        return Ok(PayloadCopy::KeyFound(member));
    }
    write_at(dest, shipped.as_bytes())?;
    Ok(PayloadCopy::Redacted(findings))
}

/// The possible secrets in the copy at `dest` of the unmanaged file at
/// `path`, written as read under `--no-redaction`: read back, never
/// changed, and classified as [`payload_copy`] classifies one it redacts.
/// Text that equals the snapshot's own copy is listed with that copy.
fn raw_copy_in_place(
    dest: &Path,
    path: &str,
    streamed: &Streamed,
    twins: &[Twin],
) -> io::Result<Vec<SecretInPlace>> {
    let mut bytes = Vec::new();
    std::fs::File::open(dest)?
        .take(PAYLOAD_REDACTION_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    let why = if bytes.len() as u64 > PAYLOAD_REDACTION_LIMIT {
        UncheckedPayload::TooLarge
    } else if let Ok(text) = std::str::from_utf8(&bytes) {
        return Ok(if twins.iter().any(|t| t.text == text) {
            Vec::new()
        } else {
            payload_in_place(path, text)
        });
    } else {
        UncheckedPayload::NotUtf8
    };
    if twins.is_empty() && is_binary(&bytes, streamed.is_utf8, streamed.has_nul) {
        return Ok(Vec::new());
    }
    Ok(vec![unchecked_in_place(path, why)])
}

/// The snapshot's redacted copies of whole files, by destination: an
/// `.env` file's content (written to `env-files/`) and a compose file's
/// `raw_content`. `redact` redacted each from an earlier read.
fn twins_by_key(snap: &InspectionSnapshot) -> BTreeMap<String, Vec<Twin>> {
    let env = snap
        .non_rpm_software
        .iter()
        .flat_map(|nrs| &nrs.env_files)
        .filter(|e| !e.content.trim().is_empty())
        .map(|e| (SnapshotText::EnvFile, &e.path, &e.content));
    let compose = snap
        .containers
        .iter()
        .flat_map(|c| &c.compose_files)
        .filter_map(|c| Some((SnapshotText::ComposeFile, &c.path, c.raw_content.as_ref()?)));
    let mut twins: BTreeMap<String, Vec<Twin>> = BTreeMap::new();
    for (kind, path, text) in env.chain(compose) {
        if let Ok(key) = Destination::new(path) {
            twins
                .entry(key.as_str().to_owned())
                .or_default()
                .push(Twin {
                    kind,
                    path: path.clone(),
                    text: text.clone(),
                });
        }
    }
    twins
}

/// Whether `err`, from checking or opening a payload, says that the file
/// is gone or is no longer a regular file.
fn is_no_longer_a_file(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
    )
}

/// The error that ends a scan over a payload root could not read, with the
/// way to scan without it: running the same scan again would fail again.
fn unreadable_payload(path: &str, failed: &str, err: &io::Error) -> anyhow::Error {
    anyhow::anyhow!(
        "{path} could not be {failed} ({err}); leave the file out with --exclude-path {path}"
    )
}

/// The warning that records a payload a `--no-redaction` bundle left out.
/// A redacted one records [`unchecked_finding`]; a raw snapshot holds no
/// finding, since recording one would say that it was redacted.
fn left_out_warning(path: &str, reason: UncheckedPayload) -> Warning {
    Warning {
        inspector: "unmanaged_files".into(),
        message: format!("{path} was left out of the export: {}", reason.describe()),
        ..Default::default()
    }
}

/// The finding that records a payload the bundle left out unchecked.
fn unchecked_finding(path: &str, reason: UncheckedPayload) -> RedactionFinding {
    RedactionFinding {
        path: path.to_owned(),
        source: "unmanaged_payload".into(),
        kind: RedactionKind::Excluded,
        pattern: "unchecked_payload".into(),
        remediation: format!(
            "Not checked for credentials: {}. Left out of the export",
            reason.describe()
        ),
        line: None,
        replacement: None,
        detection_method: DetectionMethod::PathBased,
        confidence: Some(Confidence::High),
        finding_kind: None,
    }
}

/// Copy each included unmanaged file into `render_dir/unmanaged/`, for
/// the scan tarball, and record in `snap` what redaction did to each.
/// `host_root` is where the host's filesystem is (`/` on a real scan);
/// item paths are host paths below it. Runs before the export renders,
/// so the snapshot, the audit report and `secrets-review.md` describe
/// the copies this wrote.
///
/// Symlinks are never followed, so nothing outside the scan roots is
/// copied through one. Only a link below a directory the base holds as a
/// link is staged, as a link under `base-links/`; for any other link the
/// bundler stages its parent directory and the links archive or an
/// `ln -sfn` line makes the link itself. Unless the snapshot is raw, one
/// whose target holds a credential is withheld instead
/// ([`screen_link_target`]). A link the walk recorded no target for is
/// read again here, and a target that read finds is screened the same way
/// and then recorded in `snap`, so the Containerfile carries the link
/// instead of asking for it to be recreated by hand.
///
/// Every included regular file is first asked of the scan's read gate
/// again, through the walk's own check
/// ([`ScreenedExecutor::screen_payload`]). The walk already moved every
/// withheld file out of `items`, so a withheld answer here means the file
/// changed after the walk, and a read error means it can no longer be
/// checked: either fails the bundle with an error naming the path, before
/// anything is copied. A file that is gone, or that is no longer a regular
/// file by then or when it is opened, is left out as one that changed
/// ([`UncheckedPayload::ChangedSinceScan`]) and the bundle goes on.
///
/// Then each file is opened once, through the gate
/// ([`ScreenedExecutor::open_payload`]), and written from that read
/// ([`payload_copy`]), and the key screening runs over the bytes written,
/// so a key that appeared after the first check fails the bundle too.
/// Unless the snapshot is raw (`--no-redaction`), UTF-8 text is redacted
/// as a config file is ([`redact_payload`]) and the redacted text ships:
/// the image gets the `REDACTED_*` placeholders a carried config file
/// gets. A file the snapshot also holds (an `.env` file, a compose file)
/// ships the snapshot's redacted copy itself, so the export holds one
/// text for it, and that copy's findings stand. Text redaction cannot
/// check (not UTF-8 and not binary, over [`PAYLOAD_REDACTION_LIMIT`], or
/// changed since the snapshot's copy was read) is not written at all: the
/// item records why ([`PayloadRedaction::Withheld`]), every export
/// surface reads that ([`unmanaged_file_withheld`]), and an excluded
/// finding names it in `secrets-review.md`. Binary files ship byte for
/// byte.
///
/// Each regular file written gets the digest of the copy written, read
/// back from it ([`UnmanagedFile::record_shipped_payload`]); every other
/// item has none, so no digest of a host's file before redaction stays
/// in the snapshot.
pub fn bundle_unmanaged_files(
    snap: &mut InspectionSnapshot,
    render_dir: &std::path::Path,
    host_root: &std::path::Path,
    gate: &ScreenedExecutor<'_>,
) -> anyhow::Result<()> {
    use anyhow::Context;

    let redacting = !matches!(snap.redaction_state, Some(RedactionState::Raw));
    let twins = twins_by_key(snap);
    // A scan stages no upload, so it proves none.
    let no_uploads = VerifiedUploads::new();
    let modes = PayloadModes::of(snap, &no_uploads);
    let directory_modes = DirectoryModes::of(snap, &no_uploads);
    // Where each item's payload goes, read before the items are changed.
    let payload_dirs: Vec<&'static str> = snap
        .unmanaged_files
        .iter()
        .flat_map(|s| &s.items)
        .map(|item| payload_dir(snap, item))
        .collect();
    let Some(section) = snap.unmanaged_files.as_mut() else {
        return Ok(());
    };
    // A digest is recorded below for each copy written, from that copy,
    // and for nothing else, whatever the snapshot came in holding.
    for item in &mut section.items {
        item.content_hash.clear();
    }
    let payloads: Vec<usize> = section
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item.disposition.is_included() && unmanaged_file_withheld(item).is_none()
        })
        .map(|(i, _)| i)
        .collect();
    let mut no_longer_files = BTreeSet::new();
    for &i in &payloads {
        let item = &section.items[i];
        if item.file_type == FileType::Symlink {
            continue;
        }
        match gate.screen_payload(&item.path) {
            Ok(Screened::Withheld(member)) => anyhow::bail!(
                "{} became a machine-state file ({}) after the scan walked it; re-run the scan",
                item.path,
                member.as_str()
            ),
            Ok(_) => {}
            Err(e) if is_no_longer_a_file(&e) => {
                no_longer_files.insert(i);
            }
            Err(e) => {
                return Err(unreadable_payload(
                    &item.path,
                    "checked for credentials before copying it",
                    &e,
                ));
            }
        }
    }
    let mut findings = Vec::new();
    let mut in_place = Vec::new();
    let mut warnings = Vec::new();
    for i in payloads {
        let item = &mut section.items[i];
        let rel_path = item.path.trim_start_matches('/');
        let dest = render_dir.join(payload_dirs[i]).join(rel_path);
        let source = host_root.join(rel_path);
        if item.file_type == FileType::Symlink {
            // Never followed: the recorded target, when there is one.
            let target = if !item.link_target.is_empty() {
                item.link_target.clone()
            } else {
                std::fs::read_link(&source)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default()
            };
            // Whichever read it came from, a target holding a credential
            // is withheld, never recreated: the scan's own pass
            // (`redact_unmanaged_link_targets`) never saw a target only
            // the fallback read.
            if redacting && let Some((masked, finding)) = screen_link_target(&item.path, &target) {
                item.link_target = masked;
                item.payload_redaction = PayloadRedaction::LinkTargetCredential;
                findings.push(finding);
                continue;
            }
            if !redacting {
                in_place.extend(link_in_place(&item.path, &target));
            }
            // A target only the fallback read is recorded as a scanned one
            // is, so the snapshot, and the Containerfile rendered from it
            // after this, describe the link the export carries. The renderer's
            // `ln` refusals then apply to it as to any recorded target.
            item.link_target.clone_from(&target);
            // The parent is staged either way, so a directory `COPY`
            // makes it with its planned mode. Only a link below a base
            // link is staged as a link, under `base-links/`, where no
            // `COPY` reads; under `unmanaged/` the links archive or an
            // `ln -sfn` line makes it.
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create dir for {}", dest.display()))?;
            }
            if !target.is_empty() && payload_dirs[i] != UNMANAGED_DIR {
                std::os::unix::fs::symlink(&target, &dest)
                    .with_context(|| format!("failed to recreate symlink {}", item.path))?;
            }
            continue;
        }
        let item_twins = Destination::new(&item.path)
            .ok()
            .and_then(|d| twins.get(d.as_str()))
            .map_or(&[][..], Vec::as_slice);
        let opened = if no_longer_files.contains(&i) {
            None
        } else {
            match gate.open_payload(Path::new(&item.path)) {
                Ok(opened) => Some(opened),
                Err(e) if is_no_longer_a_file(&e) => None,
                Err(e) => {
                    return Err(unreadable_payload(&item.path, "opened to copy it", &e));
                }
            }
        };
        let (host_mode, copy) = match opened {
            Some((meta, file)) => (
                meta.permissions(),
                payload_copy(file, &dest, &item.path, redacting, item_twins)
                    .with_context(|| format!("failed to copy {} to tarball", item.path))?,
            ),
            None => (
                0,
                PayloadCopy::Unchecked(UncheckedPayload::ChangedSinceScan),
            ),
        };
        match copy {
            PayloadCopy::Written => {}
            PayloadCopy::Raw(found) => in_place.extend(found),
            PayloadCopy::Redacted(found) => {
                item.payload_redaction = PayloadRedaction::Redacted;
                findings.extend(found);
            }
            PayloadCopy::Unchecked(reason) => {
                item.payload_redaction = PayloadRedaction::Withheld(reason);
                if redacting {
                    findings.push(unchecked_finding(&item.path, reason));
                } else {
                    warnings.push(left_out_warning(&item.path, reason));
                }
                continue;
            }
            PayloadCopy::KeyFound(member) => anyhow::bail!(
                "{} became a machine-state file ({}) after the scan walked it; re-run the scan",
                item.path,
                member.as_str()
            ),
        }
        // The mode `COPY` gives the image file: the plan's, an executable
        // bit included and § 5.4's narrowing applied.
        std::fs::set_permissions(
            &dest,
            std::fs::Permissions::from_mode(modes.mode(&item.path, host_mode)),
        )
        .with_context(|| format!("failed to set the mode of {}", item.path))?;
        std::fs::File::open(&dest)
            .and_then(|copy| item.record_shipped_payload(copy))
            .with_context(|| format!("failed to read back the copy of {}", item.path))?;
    }
    // Each directory gets its final mode once every payload is written.
    for tree in [UNMANAGED_DIR, BASE_LINKS_DIR] {
        directory_modes.apply(&render_dir.join(tree))?;
    }
    snap.warnings.extend(warnings);
    record_late_findings(snap, findings);
    add_in_place(&mut snap.secrets_in_place, in_place);
    Ok(())
}

/// Why [`stage_fleet_unmanaged`] refused to stage a fleet's `unmanaged/`.
/// Each names the unmanaged path, with control characters replaced.
#[derive(Debug, thiserror::Error)]
pub enum StageError {
    /// The snapshot path is not all ordinary components, or a directory on
    /// the way to it is not a real directory.
    #[error("the unmanaged path {path} cannot be staged: {why}")]
    Path { path: String, why: String },
    /// The store holds no file for the path's key, or the row has no key.
    #[error("the fleet payload store holds no bytes for {path} (key {key:?})")]
    Missing { path: String, key: String },
    /// The store's file for the path's key does not hash to the key.
    #[error("the fleet payload store's bytes for {path} do not match its key {key}")]
    Mismatch { path: String, key: String },
    /// Reading the store or writing the export failed.
    #[error("failed to stage {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },
}

/// Whether `key` names a store file: a SHA-256 digest in lowercase hex,
/// the form the store writes.
pub fn is_store_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Stage a fleet's `unmanaged/` under `out` from the snapshot and the
/// payload store at `store` (convergence spec § 6.2): the one function the
/// aggregate command calls for its tarball and refine's export of a fleet
/// calls in place of extracting `unmanaged/`.
///
/// Every included row the export does not withhold
/// ([`unmanaged_file_withheld`], a key whose bytes no input held among
/// them) is staged as the scan's bundler stages it: an offered row's bytes
/// from `store/<key>`, their SHA-256 checked against the key before they
/// are written, with the mode the ownership plan gives the path; a link's
/// parent directory, and the link itself with its recorded target only
/// below a base link, never followed. In a fleet only a
/// path's selected variant carries the include, so this is each included
/// path's selected offered variant and each included winning link. A
/// store file that is missing, is not a regular file or does not match
/// refuses the staging and names the path.
///
/// Snapshot paths are untrusted: each is confined to `out` by component
/// and on disk ([`create_confined_dir`]), and the leaf is created with
/// `create_new`, so nothing outside `out/unmanaged/` is written or
/// followed. `out` must be a directory this process alone writes.
///
/// `uploads` are the uploads the export proved, which the modes are
/// planned with; the aggregate command proves none.
pub fn stage_fleet_unmanaged(
    snapshot: &InspectionSnapshot,
    store: &Path,
    out: &Path,
    uploads: &VerifiedUploads,
) -> Result<(), StageError> {
    use crate::archive::{confined_rel, create_confined_dir};
    use crate::fleet_payloads::printable;

    let Some(section) = snapshot.unmanaged_files.as_ref() else {
        return Ok(());
    };
    let modes = PayloadModes::of(snapshot, uploads);
    let directory_modes = DirectoryModes::of(snapshot, uploads);
    for item in section
        .items
        .iter()
        .filter(|f| f.disposition.is_included() && unmanaged_file_withheld(f).is_none())
    {
        let path = printable(&item.path);
        let is_link = item.file_type == FileType::Symlink;
        if is_link && item.link_target.is_empty() {
            // The bundler stages nothing for a link it read no target for;
            // the Containerfile asks for it to be recreated by hand.
            continue;
        }
        let io_error = |source: io::Error| StageError::Io {
            path: path.clone(),
            source,
        };
        let rel = format!(
            "{}/{}",
            payload_dir(snapshot, item),
            item.path.trim_start_matches('/')
        );
        let rel = confined_rel(&rel).map_err(|v| StageError::Path {
            path: path.clone(),
            why: printable(&v.to_string()),
        })?;
        let name = rel
            .as_path()
            .file_name()
            .expect("a confined path ends in an ordinary component");
        let parent = create_confined_dir(out, rel.parent()).map_err(|e| StageError::Path {
            path: path.clone(),
            why: printable(&e.to_string()),
        })?;
        let dest = parent.join(name);

        if is_link {
            // As the bundler: the parent is staged, and only a link below
            // a base link is staged as a link.
            if payload_dir(snapshot, item) != UNMANAGED_DIR {
                std::os::unix::fs::symlink(&item.link_target, &dest).map_err(io_error)?;
            }
            continue;
        }

        let key = item.content_hash.as_str();
        let missing = || StageError::Missing {
            path: path.clone(),
            key: printable(key),
        };
        if !is_store_key(key) || !item.is_offered() {
            return Err(missing());
        }
        let source = store.join(key);
        let meta = match std::fs::symlink_metadata(&source) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return Err(missing()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(missing()),
            Err(e) => return Err(io_error(e)),
        };
        let digest = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            io::copy(
                &mut std::fs::File::open(&source).map_err(io_error)?,
                &mut hasher,
            )
            .map_err(io_error)?;
            format!("{:x}", hasher.finalize())
        };
        if digest != key {
            return Err(StageError::Mismatch {
                path: path.clone(),
                key: key.to_owned(),
            });
        }
        let mut to = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .map_err(io_error)?;
        io::copy(
            &mut std::fs::File::open(&source).map_err(io_error)?,
            &mut to,
        )
        .map_err(io_error)?;
        // The mode `COPY` gives the image file: the plan's, as the bundler
        // sets it, or the store file's where the plan has none.
        std::fs::set_permissions(
            &dest,
            std::fs::Permissions::from_mode(modes.mode(&item.path, meta.permissions().mode())),
        )
        .map_err(io_error)?;
    }
    // Each directory gets its final mode once every payload is written,
    // as the bundler sets it.
    for tree in [UNMANAGED_DIR, BASE_LINKS_DIR] {
        directory_modes
            .apply(&out.join(tree))
            .map_err(|source| StageError::Io {
                path: tree.to_owned(),
                source,
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
    use inspectah_core::types::ownership::{
        AccountRef, Mode, Ownership, OwnershipSection, PathRecord,
    };

    fn test_snapshot_with_unmanaged(items: Vec<UnmanagedFile>) -> InspectionSnapshot {
        let total_size = items.iter().map(|f| f.size).sum();
        let total_count = items.len();
        InspectionSnapshot {
            unmanaged_files: Some(UnmanagedFileSection {
                withheld: Vec::new(),
                items,
                usr_entries: Vec::new(),
                total_size,
                total_count,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn the_redaction_notice_counts_included_payloads_only() {
        let file = |path: &str, redaction, included: bool| UnmanagedFile {
            path: path.into(),
            disposition: if included {
                Disposition::included()
            } else {
                Disposition::excluded()
            },
            payload_redaction: redaction,
            ..Default::default()
        };
        let cases: Vec<(Vec<UnmanagedFile>, Option<&str>)> = vec![
            (
                vec![file("/opt/a", PayloadRedaction::Unchanged, true)],
                None,
            ),
            (
                vec![file("/opt/a", PayloadRedaction::Redacted, false)],
                None,
            ),
            (
                vec![
                    file("/opt/a", PayloadRedaction::Redacted, true),
                    file("/opt/b", PayloadRedaction::Redacted, true),
                    file(
                        "/opt/c",
                        PayloadRedaction::Withheld(UncheckedPayload::TooLarge),
                        true,
                    ),
                    file("/opt/d", PayloadRedaction::Redacted, false),
                ],
                Some(
                    "2 unmanaged files redacted before bundling; 1 unmanaged file left out, \
                     not checkable for credentials; see secrets-review.md.",
                ),
            ),
            (
                vec![file("/opt/l", PayloadRedaction::LinkTargetCredential, true)],
                Some(
                    "1 unmanaged symlink left out, the target holding a credential; \
                     see secrets-review.md.",
                ),
            ),
        ];
        for (items, want) in cases {
            let snap = test_snapshot_with_unmanaged(items);
            let notice = unmanaged_redaction_notice(&snap);
            assert_eq!(notice.as_ref().and_then(ExportWarning::text), want);
            if let Some(n) = notice {
                assert_eq!(n.kind(), crate::export_warning::ExportWarningKind::Notice);
            }
        }
    }

    #[test]
    fn is_unmanaged_payload_needs_ordinary_components_below_the_dir() {
        let cases: &[(&str, bool)] = &[
            ("unmanaged/opt/app/run", true),
            ("unmanaged/opt", true),
            ("unmanaged//opt/./run", true),
            ("unmanaged/../config/etc/app.conf", false),
            ("unmanaged/opt/../../config/etc/app.conf", false),
            ("unmanaged/..", false),
            ("unmanaged", false),
            ("unmanaged/", false),
            ("./unmanaged/opt", false),
            ("unmanaged-notes.txt", false),
            ("unmanaged-notes/opt", false),
            ("config/unmanaged/opt", false),
            ("/unmanaged/opt", false),
            ("/", false),
            ("", false),
            // A backslash is an ordinary byte on Linux, never a separator.
            ("unmanaged\\opt\\run", false),
            ("unmanaged\\..\\config", false),
            ("unmanaged/opt\\run", true),
        ];
        for (rel, want) in cases {
            assert_eq!(is_unmanaged_payload(Path::new(rel)), *want, "{rel:?}");
        }
    }

    #[test]
    fn renders_copy_with_warning_block() {
        let snap = test_snapshot_with_unmanaged(vec![UnmanagedFile {
            path: "/opt/splunk/bin/splunkd".into(),
            size: 1024,
            file_type: FileType::ElfBinary,
            disposition: Disposition::included(),
            ..Default::default()
        }]);
        let lines = unmanaged_file_lines(&snap);
        assert!(lines.iter().any(|l| l.contains("=== Unmanaged files")));
        assert!(lines.iter().any(|l| l.contains("COPY unmanaged/")));
        assert!(lines.iter().any(|l| l.contains("manually maintained")));
    }

    #[test]
    fn excluded_files_not_rendered() {
        let snap = test_snapshot_with_unmanaged(vec![UnmanagedFile {
            path: "/opt/app/server".into(),
            disposition: Disposition::excluded(),
            ..Default::default()
        }]);
        let lines = unmanaged_file_lines(&snap);
        assert!(lines.is_empty());
    }

    #[test]
    fn groups_by_directory() {
        let snap = test_snapshot_with_unmanaged(vec![
            UnmanagedFile {
                path: "/opt/splunk/bin/splunkd".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/opt/splunk/bin/btool".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ]);
        let lines = unmanaged_file_lines(&snap);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("COPY unmanaged/opt/splunk/bin/ /opt/splunk/bin/"))
        );
    }

    #[test]
    fn symlinks_render_as_ln_sfn() {
        let snap = test_snapshot_with_unmanaged(vec![UnmanagedFile {
            path: "/opt/app/bin/tool".into(),
            file_type: FileType::Symlink,
            link_target: "/opt/app/lib/tool-1.2".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }]);
        let lines = unmanaged_file_lines(&snap);
        assert!(
            lines.contains(
                &"RUN mkdir -p -- '/opt/app/bin' && ln -sfn -- '/opt/app/lib/tool-1.2' '/opt/app/bin/tool'"
                    .to_string()
            ),
            "symlink must produce mkdir -p of its directory, then ln -sfn, got: {lines:?}"
        );
    }

    #[test]
    fn symlink_only_dir_produces_output() {
        let snap = test_snapshot_with_unmanaged(vec![
            UnmanagedFile {
                path: "/opt/myapp/bin/run".into(),
                file_type: FileType::Symlink,
                link_target: "/opt/myapp/lib/run-2.0".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/opt/myapp/bin/debug".into(),
                file_type: FileType::Symlink,
                link_target: "/opt/myapp/lib/debug-2.0".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ]);
        let lines = unmanaged_file_lines(&snap);
        let ln_lines: Vec<_> = lines
            .iter()
            .filter(|l| l.contains(" && ln -sfn -- "))
            .collect();
        assert_eq!(ln_lines.len(), 2, "each symlink must produce a RUN ln -sfn");
    }

    /// `/srv` resolves into `/var/srv` on the bootc target family, so a
    /// finding there gets the `/var` strategy note instead of `COPY` or
    /// `ln -sfn`, while `/opt` beside it still copies.
    #[test]
    fn srv_findings_route_to_var_strategy_not_copy() {
        let snap = test_snapshot_with_unmanaged(vec![
            UnmanagedFile {
                path: "/srv/www/index.html".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/srv/www/app.css".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/srv/www/current".into(),
                file_type: FileType::Symlink,
                link_target: "/srv/www/index.html".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/opt/app/server".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ]);
        let lines = unmanaged_file_lines(&snap);
        assert!(
            !lines
                .iter()
                .any(|l| !l.starts_with('#') && l.contains("srv")),
            "no directive may name /srv, got: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("symlink to /var/srv")),
            "the /var strategy note must be present, got: {lines:?}"
        );
        for path in [
            "/srv/www/index.html",
            "/srv/www/app.css",
            "/srv/www/current -> /srv/www/index.html",
        ] {
            assert!(
                lines.iter().any(|l| l == &format!("#   {path}")),
                "{path} must be listed, got: {lines:?}"
            );
        }
        assert!(
            lines.contains(&"COPY unmanaged/opt/app/server /opt/app/server".to_string()),
            "/opt finding must still COPY, got: {lines:?}"
        );
    }

    #[test]
    fn destination_matches_whole_components() {
        let cases = [
            ("/srv", UnmanagedDestination::VarSrv),
            ("/srv/data/file", UnmanagedDestination::VarSrv),
            ("srv/data/file", UnmanagedDestination::VarSrv),
            ("/srvdata/file", UnmanagedDestination::Image),
            ("/opt/srv/file", UnmanagedDestination::Image),
            ("/usr/local/bin/tool", UnmanagedDestination::Image),
        ];
        for (path, expected) in cases {
            assert_eq!(UnmanagedDestination::of(path), expected, "{path}");
        }
    }

    #[test]
    fn excluded_srv_finding_renders_nothing() {
        let snap = test_snapshot_with_unmanaged(vec![UnmanagedFile {
            path: "/srv/www/index.html".into(),
            disposition: Disposition::excluded(),
            ..Default::default()
        }]);
        assert!(unmanaged_file_lines(&snap).is_empty());
    }

    /// With an included sibling the section renders, so the early return
    /// no longer hides an excluded `/srv` finding: the toggle itself must
    /// keep it out of the `/var` strategy list.
    #[test]
    fn excluded_srv_finding_is_not_listed_beside_included_ones() {
        let snap = test_snapshot_with_unmanaged(vec![
            UnmanagedFile {
                path: "/srv/www/index.html".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/srv/www/excluded.html".into(),
                disposition: Disposition::excluded(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/opt/app/server".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ]);
        let lines = unmanaged_file_lines(&snap);
        assert!(
            lines.iter().any(|l| l == "#   /srv/www/index.html"),
            "included /srv finding must be listed, got: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("excluded.html")),
            "excluded /srv finding must not appear, got: {lines:?}"
        );
    }

    /// An `/opt` symlink may point into `/srv`; it is still an image path
    /// and keeps its `ln -sfn`, and no `/var` strategy note is emitted.
    #[test]
    fn opt_symlink_targeting_srv_is_still_recreated() {
        let snap = test_snapshot_with_unmanaged(vec![UnmanagedFile {
            path: "/opt/app/data".into(),
            file_type: FileType::Symlink,
            link_target: "/srv/app/data".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }]);
        let lines = unmanaged_file_lines(&snap);
        assert!(
            lines.contains(
                &"RUN mkdir -p -- '/opt/app' && ln -sfn -- '/srv/app/data' '/opt/app/data'"
                    .to_string()
            ),
            "got: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("symlink to /var/srv")),
            "an /opt finding must not get the /srv note, got: {lines:?}"
        );
    }

    #[test]
    fn mixed_regular_and_symlink_dir() {
        let snap = test_snapshot_with_unmanaged(vec![
            UnmanagedFile {
                path: "/opt/app/server".into(),
                file_type: FileType::ElfBinary,
                disposition: Disposition::included(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/opt/app/current".into(),
                file_type: FileType::Symlink,
                link_target: "/opt/app/server".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ]);
        let lines = unmanaged_file_lines(&snap);
        assert!(
            lines.iter().any(|l| l.starts_with("COPY unmanaged/")),
            "regular file must produce COPY"
        );
        assert!(
            lines.iter().any(|l| l.contains(" && ln -sfn -- ")),
            "symlink must produce ln -sfn"
        );
    }

    /// A symlink a `COPY` line carries gets no `ln` line: the `COPY`
    /// already recreates it with its recorded target, by the same decision
    /// the ownership count and the FIXMEs read. Any other link gets
    /// `ln -sfn`, and a link with no recorded target keeps its comment.
    #[test]
    fn a_symlink_gets_an_ln_line_only_when_no_copy_carries_it() {
        let file = |path: &str| payload(path, FileType::DataFile);
        // (case, items, the symlink lines expected, in order)
        let cases: Vec<(&str, Vec<UnmanagedFile>, &[&str])> = vec![
            (
                "a link in a directory a COPY carries",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    link("/opt/app/current", "v2"),
                ],
                &[],
            ),
            (
                "a link under an ancestor a COPY carries",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    link("/opt/app/sub/current", "v2"),
                ],
                &[],
            ),
            (
                "a link no COPY carries",
                vec![file("/opt/app/a"), link("/opt/app/current", "v2")],
                &["RUN mkdir -p -- '/opt/app' && ln -sfn -- 'v2' '/opt/app/current'"],
            ),
            (
                "a link under a refused ancestor",
                vec![
                    file("/opt/my app/a"),
                    file("/opt/my app/b"),
                    link("/opt/my app/sub/current", "v2"),
                ],
                &["RUN mkdir -p -- '/opt/my app/sub' && ln -sfn -- 'v2' '/opt/my app/sub/current'"],
            ),
            (
                "a link beside a carried directory sharing its name prefix",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    link("/opt/app2/current", "v2"),
                ],
                &["RUN mkdir -p -- '/opt/app2' && ln -sfn -- 'v2' '/opt/app2/current'"],
            ),
            (
                "a link no read found a target for, under a carried directory",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    link("/opt/app/current", ""),
                ],
                &["# SYMLINK: /opt/app/current -> unknown (recreate manually)"],
            ),
        ];
        let mut wrong = Vec::new();
        for (name, items, want) in cases {
            let lines = unmanaged_file_lines(&test_snapshot_with_unmanaged(items));
            let got: Vec<&str> = lines
                .iter()
                .map(String::as_str)
                .filter(|l| {
                    l.contains(" ln ") || l.starts_with("# SYMLINK:") || l.contains("symlink")
                })
                .collect();
            if got != want {
                wrong.push(format!("{name}: {got:#?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// The rendered `ln` line, run against a tree where `current -> v2`
    /// already sits beside a populated `v2/`, leaves `current` pointing at
    /// `v2` and puts nothing inside `v2/`. Without `-n`, `ln` follows a
    /// destination symlink to a directory and creates `v2/v2`. The link
    /// is there first either because a directory `COPY` carried it or
    /// because the base image ships it. Runs the line's own command under
    /// `sh`, with its absolute paths moved under a temporary root.
    #[cfg(unix)]
    #[test]
    fn a_rendered_ln_replaces_a_link_to_a_directory_instead_of_following_it() {
        let file = |path: &str| payload(path, FileType::DataFile);
        // (case, items, `ln` lines expected)
        let cases: Vec<(&str, Vec<UnmanagedFile>, usize)> = vec![
            (
                "a directory COPY carries the link",
                vec![
                    file("/opt/app/README"),
                    file("/opt/app/VERSION"),
                    file("/opt/app/v2/run"),
                    link("/opt/app/current", "v2"),
                ],
                0,
            ),
            (
                "no COPY carries the link and the base image ships it",
                vec![file("/opt/app/v2/run"), link("/opt/app/current", "v2")],
                1,
            ),
        ];
        for (name, items, want_ln) in cases {
            let root = tempfile::tempdir().expect("a root");
            let root_str = root.path().to_str().expect("a UTF-8 root");
            assert!(!root_str.contains('\''), "{root_str}");
            let app = root.path().join("opt/app");
            std::fs::create_dir_all(app.join("v2")).unwrap();
            std::fs::write(app.join("v2/run"), "run").unwrap();
            std::os::unix::fs::symlink("v2", app.join("current")).unwrap();

            let lines = unmanaged_file_lines(&test_snapshot_with_unmanaged(items));
            let commands: Vec<String> = lines
                .iter()
                .filter_map(|l| l.strip_prefix("RUN "))
                .filter(|c| c.contains(" ln "))
                .map(|c| c.replace("'/", &format!("'{root_str}/")))
                .collect();
            for command in &commands {
                let out = std::process::Command::new("sh")
                    .arg("-c")
                    .arg(command)
                    .output()
                    .expect("sh runs");
                assert!(out.status.success(), "{name}: {command}: {out:?}");
            }
            assert!(
                std::fs::symlink_metadata(app.join("v2/v2")).is_err(),
                "{name}: {commands:?} created v2/v2"
            );
            assert_eq!(
                std::fs::read_link(app.join("current")).expect("current is a link"),
                std::path::Path::new("v2"),
                "{name}"
            );
            assert_eq!(commands.len(), want_ln, "{name}: {commands:?}");
        }
    }

    /// A FIXME says a file, directory or symlink is not copied only when
    /// no successful `COPY` carries it. A directory `COPY` carries what
    /// lies under it by path component; a refused one carries nothing.
    #[test]
    fn a_fixme_names_only_what_no_copy_carries() {
        let file = |path: &str| UnmanagedFile {
            path: path.into(),
            disposition: Disposition::included(),
            ..Default::default()
        };
        let link = |path: &str, target: &str| UnmanagedFile {
            file_type: FileType::Symlink,
            link_target: target.into(),
            ..file(path)
        };
        // (case, items, a substring of each FIXME expected)
        let cases: Vec<(&str, Vec<UnmanagedFile>, &[&str])> = vec![
            (
                "a nested file an ancestor directory COPY carries",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    file("/opt/app/sub/config file"),
                ],
                &[],
            ),
            (
                "a nested directory an ancestor directory COPY carries",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    file("/opt/app/my dir/x"),
                    file("/opt/app/my dir/y"),
                ],
                &[],
            ),
            (
                "a refused ancestor carries nothing nested",
                vec![
                    file("/opt/my app/a"),
                    file("/opt/my app/b"),
                    file("/opt/my app/sub/config file"),
                ],
                &[
                    "files under /opt/my app not copied",
                    "file /opt/my app/sub/config file not copied",
                ],
            ),
            (
                "a sibling sharing the directory's name prefix",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    file("/opt/app2/config file"),
                ],
                &["file /opt/app2/config file not copied"],
            ),
            (
                "a path that climbs out of the directory",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    file("/opt/app/../x"),
                ],
                &["file /opt/app/../x not copied"],
            ),
            (
                "a refused symlink an ancestor directory COPY carries",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    link("/opt/app/sub/current", "v1\nv2"),
                ],
                &[],
            ),
            (
                "a refused symlink no COPY carries",
                vec![file("/opt/app/a"), link("/opt/app/current", "v1\nv2")],
                &["symlink /opt/app/current -> "],
            ),
        ];
        let mut wrong = Vec::new();
        for (name, items, fixmes) in cases {
            let lines = unmanaged_file_lines(&test_snapshot_with_unmanaged(items));
            let got: Vec<&String> = lines.iter().filter(|l| l.starts_with("# FIXME:")).collect();
            if got.len() != fixmes.len()
                || !fixmes
                    .iter()
                    .all(|want| got.iter().any(|l| l.contains(want)))
            {
                wrong.push(format!("{name}: FIXMEs {got:#?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    fn payload(path: &str, file_type: FileType) -> UnmanagedFile {
        UnmanagedFile {
            path: path.into(),
            file_type,
            disposition: Disposition::included(),
            ..Default::default()
        }
    }

    /// Record `path`'s host ownership in `snap`, as the scan's walk does.
    fn record_host(snap: &mut InspectionSnapshot, path: &str, host: Ownership) {
        snap.ownership
            .get_or_insert_with(OwnershipSection::default)
            .paths
            .insert(
                Destination::new(path).expect("a destination"),
                PathRecord::File { host, clamp: None },
            );
    }

    /// `root:root` at `bits`, recorded.
    fn root_owned(bits: u16) -> Ownership {
        let root = AccountRef::Named {
            name: AccountName::parse("root").expect("a name"),
            id: 0,
        };
        Ownership::Recorded {
            owner: root.clone(),
            group: root,
            mode: Mode::new(bits).expect("a mode"),
        }
    }

    fn link(path: &str, target: &str) -> UnmanagedFile {
        UnmanagedFile {
            link_target: target.into(),
            ..payload(path, FileType::Symlink)
        }
    }

    /// The bundler fails, naming the path and writing nothing, for an item
    /// the gate now withholds: by inode (a hard link to a key), by content
    /// (a keytab header, a whole-file key) and one it cannot read to check.
    #[test]
    fn bundling_fails_on_a_payload_the_gate_withholds_or_cannot_check() {
        use inspectah_collect::executor::mock::MockExecutor;
        use inspectah_core::machine_state::ScreenedExecutor;
        // One base64 line, as long as the smallest real key's body.
        const KEY: &str = "-----BEGIN PRIVATE KEY-----\n\
            MC4CAQAwBQYDK2VwBCIEIBQh0WfR6aXEBHdgfX4ix5qDYmYRBZGZEmNFdzJ1Owlp\n\
            -----END PRIVATE KEY-----\n";
        let host = MockExecutor::new()
            .with_dir("/etc/pki/tls/private", vec!["server.key"])
            .with_file("/etc/pki/tls/private/server.key", KEY)
            .with_hard_link("/opt/app/k", "/etc/pki/tls/private/server.key")
            .with_file_bytes("/opt/app/client.kt", &[0x05, 0x02, 0xff, 0x00])
            .with_file("/opt/app/client.pem", KEY)
            .with_file("/opt/app/locked", "a = 1\n")
            .with_file_error("/opt/app/locked", std::io::ErrorKind::PermissionDenied);
        let gate = ScreenedExecutor::new(&host);
        let host_root = tempfile::tempdir().expect("a host root");
        for path in [
            "/opt/app/k",
            "/opt/app/client.kt",
            "/opt/app/client.pem",
            "/opt/app/locked",
        ] {
            let render = tempfile::tempdir().expect("a render directory");
            let mut snap = test_snapshot_with_unmanaged(vec![payload(path, FileType::DataFile)]);
            let err = bundle_unmanaged_files(&mut snap, render.path(), host_root.path(), &gate)
                .expect_err("the bundle fails");
            assert!(err.to_string().contains(path), "{err}");
            assert!(!render.path().join("unmanaged").exists(), "{path}");
        }
    }

    /// D4 on the scan route: the bundler writes no payload for an included
    /// unmanaged file or symlink under `/etc/systemd/system`, however the
    /// path is spelled. Controls: an ordinary file, binary and not UTF-8,
    /// is copied byte for byte from the host root, and an ordinary symlink
    /// is recreated.
    #[test]
    fn bundling_writes_no_payload_under_the_unit_directory() {
        use inspectah_collect::executor::mock::MockExecutor;
        use inspectah_core::machine_state::ScreenedExecutor;
        const CONTROL_BYTES: &[u8] = b"\x7fELF\x02\x01\x01\x00\xff\xfe binary";
        const CONTROL: &str = "/opt/app/run";
        let host_root = tempfile::tempdir().expect("a host root");
        std::fs::create_dir_all(host_root.path().join("opt/app")).unwrap();
        std::fs::write(host_root.path().join("opt/app/run"), CONTROL_BYTES).unwrap();
        let host = MockExecutor::new().with_file_bytes(CONTROL, CONTROL_BYTES);
        let gate = ScreenedExecutor::new(&host);
        let render = tempfile::tempdir().expect("a render directory");

        let mut snap = test_snapshot_with_unmanaged(vec![
            payload("/etc/systemd/system/backup.service", FileType::Script),
            payload("/etc/systemd/./system/dotted.service", FileType::Script),
            payload("/etc//systemd/system/doubled.service", FileType::Script),
            payload("/etc/systemd/system/./here.service", FileType::Script),
            link(
                "/etc/systemd/system/multi-user.target.wants/backup.service",
                "/usr/lib/systemd/system/backup.service",
            ),
            link(
                "/etc/systemd//system/linked.service",
                "/usr/lib/systemd/system/linked.service",
            ),
            payload(CONTROL, FileType::ElfBinary),
            link("/opt/app/current", "/opt/app/releases/1"),
        ]);
        bundle_unmanaged_files(&mut snap, render.path(), host_root.path(), &gate)
            .expect("bundling succeeds");

        let unmanaged = render.path().join("unmanaged");
        assert!(!unmanaged.join("etc").exists(), "no payload under etc/");
        assert_eq!(
            std::fs::read(unmanaged.join("opt/app/run")).expect("the control file is bundled"),
            CONTROL_BYTES
        );
        // The control link is no staged link: its directory is staged, and
        // the Containerfile makes it.
        assert!(
            std::fs::symlink_metadata(unmanaged.join("opt/app/current")).is_err(),
            "no link is staged under unmanaged/"
        );
        let item = snap
            .unmanaged_files
            .as_ref()
            .unwrap()
            .items
            .iter()
            .find(|f| f.path == "/opt/app/current")
            .unwrap();
        assert_eq!(item.link_target, "/opt/app/releases/1");
        assert_eq!(unmanaged_file_withheld(item), None);
    }

    /// A symlink whose target holds a URL credential is withheld, from
    /// the recorded target and from the fallback read of the link on disk
    /// when none was recorded: no link is written, the snapshot keeps the
    /// target masked, an excluded finding names it, and the Containerfile
    /// has a FIXME for it and no `ln`. An ordinary link is still
    /// recreated, and a raw snapshot keeps every target as read.
    #[test]
    fn bundling_withholds_a_link_whose_target_holds_a_credential() {
        use inspectah_collect::executor::mock::MockExecutor;
        use inspectah_core::machine_state::ScreenedExecutor;
        const SECRET: &str = "linkpw8812";
        const RECORDED: &str = "/opt/tool/bin/source";
        const FALLBACK: &str = "/opt/tool/bin/mirror";
        const CONTROL: &str = "/opt/tool/bin/run";
        const TARGET: &str = "https://u:linkpw8812@host.example/repo";
        let host_root = tempfile::tempdir().expect("a host root");
        std::fs::create_dir_all(host_root.path().join("opt/tool/bin")).unwrap();
        std::os::unix::fs::symlink(TARGET, host_root.path().join(&FALLBACK[1..])).unwrap();
        let host = MockExecutor::new();
        let gate = ScreenedExecutor::new(&host);
        let items = || {
            vec![
                link(RECORDED, TARGET),
                // No recorded target: the bundler reads the link itself.
                link(FALLBACK, ""),
                link(CONTROL, "/usr/local/bin/run-tool"),
            ]
        };

        let mut snap = test_snapshot_with_unmanaged(items());
        let render = tempfile::tempdir().expect("a render directory");
        bundle_unmanaged_files(&mut snap, render.path(), host_root.path(), &gate)
            .expect("bundling succeeds");
        let unmanaged = render.path().join("unmanaged");
        for path in [RECORDED, FALLBACK] {
            assert!(
                std::fs::symlink_metadata(unmanaged.join(&path[1..])).is_err(),
                "{path} is not written"
            );
            assert_eq!(
                redaction_of(&snap, path),
                PayloadRedaction::LinkTargetCredential
            );
            assert!(
                snap.redactions
                    .iter()
                    .any(|f| f.path == path && f.kind == RedactionKind::Excluded),
                "{path}: {:?}",
                snap.redactions
            );
        }
        // No link is staged under `unmanaged/`: the control is made by its
        // `ln -sfn` line, asserted below.
        assert!(std::fs::symlink_metadata(unmanaged.join(&CONTROL[1..])).is_err());
        let json = serde_json::to_string(&snap).unwrap();
        assert!(!json.contains(SECRET), "{json}");
        assert!(
            json.contains("host.example/repo"),
            "the masked target stays"
        );
        let containerfile = super::super::containerfile::render_containerfile(&snap, None, None);
        assert!(!containerfile.contains(SECRET), "{containerfile}");
        for path in [RECORDED, FALLBACK] {
            assert!(
                containerfile
                    .lines()
                    .any(|l| l.starts_with("# FIXME:") && l.contains(path)),
                "{path}: no FIXME in:\n{containerfile}"
            );
            assert!(
                !containerfile
                    .lines()
                    .any(|l| l.contains("ln -sf") && l.contains(path)),
                "{path}: recreated in:\n{containerfile}"
            );
        }
        assert!(containerfile.contains("ln -sfn -- '/usr/local/bin/run-tool' '/opt/tool/bin/run'"));

        // `--no-redaction` keeps the targets, as it keeps every payload.
        let mut raw = test_snapshot_with_unmanaged(items());
        raw.redaction_state = Some(RedactionState::Raw);
        let render = tempfile::tempdir().expect("a render directory");
        bundle_unmanaged_files(&mut raw, render.path(), host_root.path(), &gate)
            .expect("bundling succeeds");
        let item_target = |snap: &InspectionSnapshot, path: &str| {
            snap.unmanaged_files
                .as_ref()
                .unwrap()
                .items
                .iter()
                .find(|f| f.path == path)
                .unwrap()
                .link_target
                .clone()
        };
        for path in [RECORDED, FALLBACK] {
            assert_eq!(
                item_target(&raw, path),
                TARGET,
                "a raw scan keeps the target"
            );
            assert_eq!(redaction_of(&raw, path), PayloadRedaction::Unchanged);
        }
    }

    /// A link the walk recorded no target for, whose target the bundler
    /// reads from disk, is recorded with that target, so the snapshot and
    /// the Containerfile describe the link the export carries: no "recreate
    /// manually" advice for a link a directory `COPY` carries, and an `ln`
    /// line with the recovered target for one no `COPY` carries. The
    /// advice stays when nothing can be read, and a recovered target that
    /// holds a credential is withheld as a recorded one is.
    #[test]
    fn bundling_records_the_link_target_it_recovers() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const LINK: &str = "/opt/app/current";
        const SECRET: &str = "linkpw4471";
        const CREDENTIAL: &str = "https://u:linkpw4471@host.example/repo";
        const PEERS: &[(&str, &[u8])] = &[("/opt/app/a", b"a\n"), ("/opt/app/b", b"b\n")];
        // (case, the link's target on disk, whether two regular peers sit
        // beside it, the Containerfile lines naming the link, by prefix).
        // The bundler records the target on disk unless it
        // holds the credential.
        let cases: Vec<(&str, Option<&str>, bool, &[&str])> = vec![
            (
                "recovered, a directory COPY carries it",
                Some("v2"),
                true,
                &[],
            ),
            (
                "recovered, no COPY carries it",
                Some("v2"),
                false,
                &["RUN mkdir -p -- '/opt/app' && ln -sfn -- 'v2' '/opt/app/current'"],
            ),
            (
                "nothing to recover",
                None,
                true,
                &["# SYMLINK: /opt/app/current -> unknown (recreate manually)"],
            ),
            (
                "recovered, withheld for a credential",
                Some(CREDENTIAL),
                true,
                &["# FIXME:"],
            ),
        ];
        let mut wrong = Vec::new();
        for (name, on_disk, with_peers, want_lines) in cases {
            let peers = if with_peers { PEERS } else { &[] };
            let want_target = on_disk.filter(|t| *t != CREDENTIAL).unwrap_or_default();
            let (root, host) = bundle_host(peers);
            if let Some(target) = on_disk {
                std::fs::create_dir_all(root.path().join("opt/app")).unwrap();
                std::os::unix::fs::symlink(target, root.path().join(&LINK[1..])).unwrap();
            }
            let gate = ScreenedExecutor::new(&host);
            let mut items: Vec<UnmanagedFile> = peers
                .iter()
                .map(|(path, _)| payload(path, FileType::DataFile))
                .collect();
            items.push(link(LINK, ""));
            let mut snap = test_snapshot_with_unmanaged(items);
            let render = tempfile::tempdir().expect("a render directory");
            bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate)
                .expect("bundling succeeds");

            // No link is staged under `unmanaged/`; its directory is.
            if std::fs::symlink_metadata(render.path().join("unmanaged").join(&LINK[1..])).is_ok() {
                wrong.push(format!("{name}: a link is staged"));
            }
            let recorded = snap.unmanaged_files.as_ref().unwrap().items.last().unwrap();
            let withheld = on_disk == Some(CREDENTIAL);
            if withheld {
                if recorded.payload_redaction != PayloadRedaction::LinkTargetCredential {
                    wrong.push(format!("{name}: {:?}", recorded.payload_redaction));
                }
            } else if recorded.link_target != want_target {
                wrong.push(format!("{name}: recorded {:?}", recorded.link_target));
            }
            let json = serde_json::to_string(&snap).unwrap();
            let containerfile =
                super::super::containerfile::render_containerfile(&snap, None, None);
            if json.contains(SECRET) || containerfile.contains(SECRET) {
                wrong.push(format!("{name}: the credential ships"));
            }
            let got: Vec<&str> = containerfile.lines().filter(|l| l.contains(LINK)).collect();
            if got.len() != want_lines.len()
                || got.iter().zip(want_lines).any(|(g, w)| !g.starts_with(w))
            {
                wrong.push(format!("{name}: {got:#?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// The start of an x86-64 ELF executable: its 64-byte header, the first
    /// instructions (`endbr64`, `xor ebp,ebp`, `mov r9,rdx`), then text
    /// that reads as a credential, which a binary still ships with.
    const ELF: &[u8] = b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x02\x00\x3e\x00\x01\x00\x00\x00\x40\x10\x40\x00\x00\x00\x00\x00\
        \x40\x00\x00\x00\x00\x00\x00\x00\x98\x3a\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x40\x00\x38\x00\x0d\x00\x40\x00\x1f\x00\x1e\x00\
        \xf3\x0f\x1e\xfa\x31\xed\x49\x89\xd1password=binarysecret\x00";

    /// `hello` compressed by gzip.
    const GZIP: &[u8] = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03\xcb\x48\xcd\xc9\xc9\x07\x00\
        \x86\xa6\x10\x36\x05\x00\x00\x00";

    /// A host root on disk and a mock host holding the same files, for the
    /// bundler: files are read from the mock and links from the disk.
    fn bundle_host(
        files: &[(&str, &[u8])],
    ) -> (
        tempfile::TempDir,
        inspectah_collect::executor::mock::MockExecutor,
    ) {
        let root = tempfile::tempdir().expect("a host root");
        let mut host = inspectah_collect::executor::mock::MockExecutor::new();
        for (path, bytes) in files {
            let on_disk = root.path().join(path.trim_start_matches('/'));
            std::fs::create_dir_all(on_disk.parent().unwrap()).unwrap();
            std::fs::write(&on_disk, bytes).unwrap();
            host = host.with_file_bytes(path, bytes);
        }
        (root, host)
    }

    fn shipped(render: &std::path::Path, path: &str) -> Vec<u8> {
        std::fs::read(render.join("unmanaged").join(path.trim_start_matches('/')))
            .unwrap_or_else(|e| panic!("{path} ships: {e}"))
    }

    fn redaction_of(snap: &InspectionSnapshot, path: &str) -> PayloadRedaction {
        snap.unmanaged_files
            .as_ref()
            .unwrap()
            .items
            .iter()
            .find(|f| f.path == path)
            .unwrap()
            .payload_redaction
    }

    /// Text payloads ship redacted and are recorded so; text redaction
    /// leaves nothing to do, binary (a real ELF and gzip header),
    /// private-key delimiters in code and a certificate ship byte for
    /// byte; the file mode is kept.
    #[test]
    fn bundling_redacts_text_payloads_and_ships_the_rest_as_read() {
        use inspectah_core::machine_state::ScreenedExecutor;
        use std::os::unix::fs::PermissionsExt;
        const ENV: &[u8] = b"API_TOKEN=supersecretvalue123\nMODE=prod\n";
        const SCRIPT: &[u8] =
            b"#!/bin/sh\nexport DB_URL=postgres://app:pgsecret99@db/app\nexec /opt/app/run\n";
        const PLAIN: &[u8] = b"[server]\nport = 8080\n";
        const DELIMITERS: &[u8] =
            br#"{"begin":"-----BEGIN PRIVATE KEY-----","end":"-----END PRIVATE KEY-----"}"#;
        const CERT: &[u8] =
            b"-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUQ\n-----END CERTIFICATE-----\n";
        let files: &[(&str, &[u8])] = &[
            ("/opt/app/.env", ENV),
            ("/opt/app/start.sh", SCRIPT),
            ("/opt/app/app.ini", PLAIN),
            ("/opt/app/run", ELF),
            ("/opt/app/data.gz", GZIP),
            ("/opt/app/tmpl.json", DELIMITERS),
            ("/opt/app/ca.pem", CERT),
        ];
        let (root, host) = bundle_host(files);
        std::fs::set_permissions(
            root.path().join("opt/app/start.sh"),
            std::fs::Permissions::from_mode(0o750),
        )
        .unwrap();
        let gate = ScreenedExecutor::new(&host);
        let mut snap = test_snapshot_with_unmanaged(
            files
                .iter()
                .map(|(p, _)| payload(p, FileType::DataFile))
                .collect(),
        );
        record_host(&mut snap, "/opt/app/start.sh", root_owned(0o750));
        let render = tempfile::tempdir().unwrap();
        bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate).expect("bundles");

        let env = String::from_utf8(shipped(render.path(), "/opt/app/.env")).unwrap();
        assert!(!env.contains("supersecretvalue123"), "{env}");
        assert!(
            env.contains("REDACTED_") && env.contains("MODE=prod"),
            "{env}"
        );
        let script = String::from_utf8(shipped(render.path(), "/opt/app/start.sh")).unwrap();
        assert!(!script.contains("pgsecret99"), "{script}");
        assert_eq!(
            std::fs::metadata(render.path().join("unmanaged/opt/app/start.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750
        );
        for (path, bytes) in [
            ("/opt/app/app.ini", PLAIN),
            ("/opt/app/run", ELF),
            ("/opt/app/data.gz", GZIP),
            ("/opt/app/tmpl.json", DELIMITERS),
            ("/opt/app/ca.pem", CERT),
        ] {
            assert_eq!(shipped(render.path(), path), bytes, "{path}");
            assert_eq!(
                redaction_of(&snap, path),
                PayloadRedaction::Unchanged,
                "{path}"
            );
        }
        for path in ["/opt/app/.env", "/opt/app/start.sh"] {
            assert_eq!(
                redaction_of(&snap, path),
                PayloadRedaction::Redacted,
                "{path}"
            );
            assert!(
                snap.redactions
                    .iter()
                    .any(|f| f.path == path && f.kind == RedactionKind::Inline),
                "a finding for {path}: {:?}",
                snap.redactions
            );
        }
        assert!(matches!(
            snap.redaction_state,
            Some(RedactionState::FullyRedacted { .. })
        ));
        let lines = unmanaged_file_lines(&snap);
        assert!(
            lines.iter().any(|l| l.contains("REDACTED_* placeholders")),
            "{lines:?}"
        );
    }

    /// Path, content, host mode, recorded ownership (`None`: not
    /// recorded), staged mode.
    type PlannedCase<'a> = (&'a str, &'a [u8], u32, Option<Ownership>, u32);

    /// The bundle stages each payload at the ownership plan's mode (spec
    /// § 5.2): a recorded mode keeps its permission bits with special
    /// bits dropped, a group that falls back clears the group bits, a
    /// file whose ownership is `Unknown` or not recorded fails closed at
    /// 0600.
    #[test]
    fn bundling_stages_the_planned_mode() {
        use inspectah_core::machine_state::ScreenedExecutor;
        use std::os::unix::fs::PermissionsExt;
        let orphan_group = |bits: u16| match root_owned(bits) {
            Ownership::Recorded { owner, mode, .. } => Ownership::Recorded {
                owner,
                group: AccountRef::Unnamed {
                    id: 4242,
                    host_name: None,
                },
                mode,
            },
            other => other,
        };
        let unknown = Ownership::Unknown {
            reason: "Permission denied (os error 13)".into(),
        };
        let files: Vec<PlannedCase<'_>> = vec![
            (
                "/opt/app/.env",
                b"API_TOKEN=supersecretvalue123\n",
                0o600,
                Some(root_owned(0o600)),
                0o600,
            ),
            (
                "/opt/app/run.sh",
                b"#!/bin/sh\nexec /opt/app/run\n",
                0o755,
                Some(root_owned(0o755)),
                0o755,
            ),
            (
                "/opt/app/tool",
                ELF,
                0o4755,
                Some(root_owned(0o4755)),
                0o755,
            ),
            (
                "/opt/app/shared.ini",
                b"[a]\nb = 1\n",
                0o3664,
                Some(root_owned(0o3664)),
                0o664,
            ),
            (
                "/opt/app/group.ini",
                b"[a]\nb = 2\n",
                0o660,
                Some(orphan_group(0o660)),
                0o600,
            ),
            (
                "/opt/app/unknown.ini",
                b"[a]\nb = 3\n",
                0o644,
                Some(unknown),
                0o600,
            ),
            (
                "/opt/app/unrecorded.ini",
                b"[a]\nb = 4\n",
                0o755,
                None,
                0o600,
            ),
        ];
        let contents: Vec<(&str, &[u8])> = files.iter().map(|(p, b, ..)| (*p, *b)).collect();
        let (root, host) = bundle_host(&contents);
        for (path, _, mode, ..) in &files {
            std::fs::set_permissions(
                root.path().join(&path[1..]),
                std::fs::Permissions::from_mode(*mode),
            )
            .unwrap();
        }
        let gate = ScreenedExecutor::new(&host);
        let mut snap = test_snapshot_with_unmanaged(
            files
                .iter()
                .map(|(p, ..)| payload(p, FileType::DataFile))
                .collect(),
        );
        for (path, _, _, record, _) in &files {
            if let Some(host) = record {
                record_host(&mut snap, path, host.clone());
            }
        }
        let render = tempfile::tempdir().unwrap();
        bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate).expect("bundles");
        assert_eq!(
            redaction_of(&snap, "/opt/app/.env"),
            PayloadRedaction::Redacted
        );
        for (path, _, _, _, expected) in &files {
            let mode = std::fs::metadata(render.path().join(UNMANAGED_DIR).join(&path[1..]))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777;
            assert_eq!(mode, *expected, "{path}");
        }
    }

    /// `--no-redaction`: every payload ships as the host had it.
    #[test]
    fn bundling_a_raw_snapshot_ships_payloads_as_read() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const ENV: &[u8] = b"API_TOKEN=supersecretvalue123\n";
        let (root, host) = bundle_host(&[("/opt/app/.env", ENV)]);
        let gate = ScreenedExecutor::new(&host);
        let mut snap =
            test_snapshot_with_unmanaged(vec![payload("/opt/app/.env", FileType::DataFile)]);
        snap.redaction_state = Some(RedactionState::Raw);
        let render = tempfile::tempdir().unwrap();
        bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate).expect("bundles");
        assert_eq!(shipped(render.path(), "/opt/app/.env"), ENV);
        assert_eq!(
            redaction_of(&snap, "/opt/app/.env"),
            PayloadRedaction::Unchanged
        );
        assert!(snap.redactions.is_empty());
    }

    /// A snapshot holding the `.env` file at `ENV_TWIN` as `content`,
    /// redacted by `redact` itself, with another `.env` before it so the
    /// snapshot numbers placeholders differently from a file alone.
    fn snapshot_with_env_twin(content: &str) -> InspectionSnapshot {
        use crate::redaction::engine::{RedactOptions, redact};
        use inspectah_core::types::config::ConfigFileEntry;
        use inspectah_core::types::nonrpm::NonRpmSoftwareSection;
        let mut snap = test_snapshot_with_unmanaged(vec![payload(ENV_TWIN, FileType::DataFile)]);
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: Vec::new(),
            env_files: vec![
                ConfigFileEntry {
                    path: "opt/other/.env".into(),
                    content: "API_TOKEN=anothersecret456\n".into(),
                    ..Default::default()
                },
                ConfigFileEntry {
                    path: ENV_TWIN[1..].into(),
                    content: content.into(),
                    ..Default::default()
                },
            ],
        });
        redact(&mut snap, &RedactOptions::default());
        snap
    }

    const ENV_TWIN: &str = "/opt/app/.env";

    fn env_twin(snap: &InspectionSnapshot) -> &str {
        &snap.non_rpm_software.as_ref().unwrap().env_files[1].content
    }

    /// A file the snapshot also holds ships the snapshot's own redacted
    /// copy, byte for byte, and that copy and its findings are left as
    /// `redact` made them. The finding's reproducers: a NUL byte in a
    /// valid UTF-8 `.env` does not make it binary, and a proxy password
    /// opening a private key whose body is split by spaces leaves no key
    /// material.
    #[test]
    fn bundling_ships_the_twin_redact_made() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const BODY: &str =
            "MC4C AQAw BQYD K2Vw BCIE IBQh 0WfR 6aXE BHdg fX4i x5qD YmYR BZGZ EmNF dzJ1 Owlp";
        let cases = [
            "#\x00\nAPI_TOKEN=supersecretvalue123\n".to_string(),
            format!(
                "proxy_password=-----BEGIN PRIVATE KEY-----\n{BODY}\n-----END PRIVATE KEY-----\n\
                 API_TOKEN=supersecretvalue123\n"
            ),
        ];
        for env in cases {
            let (root, host) = bundle_host(&[(ENV_TWIN, env.as_bytes())]);
            let gate = ScreenedExecutor::new(&host);
            let mut snap = snapshot_with_env_twin(&env);
            let twin = env_twin(&snap).to_owned();
            let recorded = snap.redactions.clone();
            assert!(!twin.contains("supersecretvalue123") && !twin.contains("0WfR"));
            let render = tempfile::tempdir().unwrap();
            bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate).expect("bundles");
            assert_eq!(shipped(render.path(), ENV_TWIN), twin.as_bytes(), "{env:?}");
            assert_eq!(env_twin(&snap), twin);
            assert_eq!(snap.redactions, recorded);
            assert_eq!(
                redaction_of(&snap, ENV_TWIN),
                PayloadRedaction::Redacted,
                "{env:?}"
            );
        }
    }

    /// A file the snapshot also holds is withheld when it changed after
    /// the snapshot read it, or when it is not UTF-8, binary-looking bytes
    /// included: its text never ships unless it is the snapshot's own
    /// redacted copy. The copy itself is left alone.
    #[test]
    fn bundling_withholds_a_twin_it_cannot_match() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const ENV: &str = "API_TOKEN=supersecretvalue123\n";
        for (on_disk, reason) in [
            (
                b"API_TOKEN=supersecretvalue123\nDB_PASSWORD=hunter2hunter2\n".as_slice(),
                UncheckedPayload::ChangedSinceScan,
            ),
            (
                b"API_TOKEN=supersecretvalue123\n\xff\x00".as_slice(),
                UncheckedPayload::NotUtf8,
            ),
        ] {
            let (root, host) = bundle_host(&[(ENV_TWIN, on_disk)]);
            let gate = ScreenedExecutor::new(&host);
            let mut snap = snapshot_with_env_twin(ENV);
            let twin = env_twin(&snap).to_owned();
            let render = tempfile::tempdir().unwrap();
            bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate).expect("bundles");
            assert!(!render.path().join("unmanaged/opt/app/.env").exists());
            assert_eq!(
                redaction_of(&snap, ENV_TWIN),
                PayloadRedaction::Withheld(reason)
            );
            assert_eq!(env_twin(&snap), twin);
            assert!(
                snap.redactions
                    .iter()
                    .any(|f| f.path == ENV_TWIN && f.kind == RedactionKind::Excluded),
                "{:?}",
                snap.redactions
            );
        }
    }

    /// Text redaction cannot check is withheld: not UTF-8 (Latin-1, or
    /// UTF-16 with its byte-order mark), or over the read limit, a NUL in
    /// it or not. Nothing is written for it, the item records why, an
    /// excluded finding names it, the snapshot stays fully redacted, and
    /// the Containerfile copies nothing for it. A NUL does not make UTF-8
    /// binary: a small file holding one is redacted. Binary that is not
    /// UTF-8, small or over the limit, ships byte for byte.
    #[test]
    fn bundling_withholds_text_redaction_cannot_check() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const LATIN1: &str = "/opt/app/.env";
        const UTF16: &str = "/opt/app/settings.ini";
        const HUGE: &str = "/opt/app/huge.log";
        const HUGE_NUL: &str = "/opt/app/nul.log";
        const SMALL_NUL: &str = "/opt/app/app.conf";
        const BINARY: &str = "/opt/app/run";
        const HUGE_BINARY: &str = "/opt/app/data.bin";
        let latin1: &[u8] = b"# caf\xe9\nAPI_TOKEN=supersecretvalue123\n";
        let utf16: &[u8] = b"\xff\xfep\x00a\x00s\x00s\x00w\x00o\x00r\x00d\x00=\x00x\x00";
        let mut huge = b"password=hunter2hunter2\n".to_vec();
        huge.resize(PAYLOAD_REDACTION_LIMIT as usize + 1, b'x');
        let mut huge_nul = b"password=hunter2hunter2\n\x00".to_vec();
        huge_nul.resize(PAYLOAD_REDACTION_LIMIT as usize + 1, b'x');
        let small_nul: &[u8] = b"#\x00\nAPI_TOKEN=supersecretvalue123\n";
        let binary: &[u8] = b"\x7fELF\x00\xff\xfepassword=binarysecret\x00";
        let mut huge_binary = b"\x7fELF\x00".to_vec();
        huge_binary.resize(PAYLOAD_REDACTION_LIMIT as usize + 1, b'\xfe');
        let files: &[(&str, &[u8])] = &[
            (LATIN1, latin1),
            (UTF16, utf16),
            (HUGE, &huge),
            (HUGE_NUL, &huge_nul),
            (SMALL_NUL, small_nul),
            (BINARY, binary),
            (HUGE_BINARY, &huge_binary),
        ];
        let (root, host) = bundle_host(files);
        let gate = ScreenedExecutor::new(&host);
        let mut snap = test_snapshot_with_unmanaged(
            files
                .iter()
                .map(|(p, _)| payload(p, FileType::DataFile))
                .collect(),
        );
        let render = tempfile::tempdir().unwrap();
        bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate).expect("bundles");

        let lines = unmanaged_file_lines(&snap);
        for (path, reason) in [
            (LATIN1, UncheckedPayload::NotUtf8),
            (UTF16, UncheckedPayload::NotUtf8),
            (HUGE, UncheckedPayload::TooLarge),
            (HUGE_NUL, UncheckedPayload::TooLarge),
        ] {
            assert!(
                !render
                    .path()
                    .join("unmanaged")
                    .join(path.trim_start_matches('/'))
                    .exists(),
                "{path} is not written"
            );
            assert_eq!(
                redaction_of(&snap, path),
                PayloadRedaction::Withheld(reason),
                "{path}"
            );
            assert!(
                snap.redactions
                    .iter()
                    .any(|f| f.path == path && f.kind == RedactionKind::Excluded),
                "{path}: {:?}",
                snap.redactions
            );
            assert!(!lines.iter().any(|l| l.contains(path)), "{path}: {lines:?}");
        }
        let small = shipped(render.path(), SMALL_NUL);
        assert!(!contains(&small, b"supersecretvalue123") && contains(&small, b"REDACTED_"));
        assert!(small.starts_with(b"#\x00\n"));
        assert_eq!(redaction_of(&snap, SMALL_NUL), PayloadRedaction::Redacted);
        assert_eq!(shipped(render.path(), BINARY), binary);
        assert_eq!(shipped(render.path(), HUGE_BINARY), huge_binary);
        assert!(
            lines.contains(&"COPY unmanaged/opt/app/ /opt/app/".to_string()),
            "{lines:?}"
        );
        assert!(matches!(
            snap.redaction_state,
            Some(RedactionState::FullyRedacted { .. })
        ));
        let staged = super::super::configtree::staged_writes(&snap);
        assert_eq!(
            staged
                .withheld
                .iter()
                .filter(|(_, _, why)| why.name() == "UncheckedPayload")
                .count(),
            4,
            "{:?}",
            staged.withheld
        );
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    /// The streamed UTF-8 check carries a character split between chunks,
    /// and fails on an invalid byte or a last character cut off.
    #[test]
    fn utf8_stream_reads_across_chunks() {
        let check = |chunks: &[&[u8]]| {
            let mut stream = Utf8Stream::default();
            for chunk in chunks {
                stream.feed(chunk);
            }
            stream.is_utf8()
        };
        assert!(check(&[b"caf\xc3", b"\xa9 \x00", b"\xe2\x82", b"\xac"]));
        assert!(check(&[b"", b"plain"]));
        assert!(!check(&[b"caf\xe9", b" latin-1"]));
        assert!(!check(&[b"ok", b"\xe2\x82"]));
        assert!(!check(&[b"\x1f\x8b\x08\x00"]));
    }

    /// `--no-redaction` streams every payload through as read, over the
    /// read limit included, and still screens the bytes it writes: a key
    /// in them, after the gate passed the file, fails the bundle.
    #[test]
    fn raw_bundling_screens_the_bytes_it_writes() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const PATH: &str = "/opt/app/huge.log";
        let mut big = b"password=hunter2hunter2\n".to_vec();
        big.resize(PAYLOAD_REDACTION_LIMIT as usize + 1, b'x');
        let (root, host) = bundle_host(&[(PATH, &big)]);
        let gate = ScreenedExecutor::new(&host);
        let mut snap = test_snapshot_with_unmanaged(vec![payload(PATH, FileType::DataFile)]);
        snap.redaction_state = Some(RedactionState::Raw);
        let render = tempfile::tempdir().unwrap();
        bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate).expect("bundles");
        assert_eq!(shipped(render.path(), PATH), big);
        assert_eq!(redaction_of(&snap, PATH), PayloadRedaction::Unchanged);

        const KEY: &str = "-----BEGIN PRIVATE KEY-----\n\
            MC4CAQAwBQYDK2VwBCIEIBQh0WfR6aXEBHdgfX4ix5qDYmYRBZGZEmNFdzJ1Owlp\n\
            -----END PRIVATE KEY-----\n";
        let mut keyed = big.clone();
        keyed.extend_from_slice(KEY.as_bytes());
        let host = host.with_file_rewritten_after_read(PATH, str::from_utf8(&keyed).unwrap());
        let gate = ScreenedExecutor::new(&host);
        let render = tempfile::tempdir().unwrap();
        let err = bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate)
            .expect_err("the bundle fails");
        assert!(err.to_string().contains(PATH), "{err}");
        assert!(!render.path().join("unmanaged/opt/app/huge.log").exists());
    }

    /// A key in the bytes the bundler reads, after the gate passed the
    /// file, fails the bundle as the gate's own refusal does.
    #[test]
    fn bundling_fails_on_a_key_in_the_bytes_it_would_ship() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const PATH: &str = "/opt/app/app.conf";
        const KEY: &str = "-----BEGIN PRIVATE KEY-----\n\
            MC4CAQAwBQYDK2VwBCIEIBQh0WfR6aXEBHdgfX4ix5qDYmYRBZGZEmNFdzJ1Owlp\n\
            -----END PRIVATE KEY-----\n";
        let (root, host) = bundle_host(&[(PATH, b"a = 1\n")]);
        let host = host.with_file_rewritten_after_read(PATH, KEY);
        let gate = ScreenedExecutor::new(&host);
        let mut snap = test_snapshot_with_unmanaged(vec![payload(PATH, FileType::Config)]);
        let render = tempfile::tempdir().unwrap();
        let err = bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate)
            .expect_err("the bundle fails");
        assert!(err.to_string().contains(PATH), "{err}");
        assert!(!render.path().join("unmanaged/opt/app/app.conf").exists());
    }

    /// A file that is gone, or that a FIFO, socket, device or link replaced,
    /// before the bundler's check or between it and the open, is left out as
    /// changed, and the files beside it ship. The mock panics if a special
    /// file is read. A redacted scan records a finding; a raw one a warning,
    /// and stays raw.
    #[test]
    fn bundling_leaves_out_what_is_no_longer_a_file() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const KEPT: &str = "/opt/app/app.conf";
        const GONE: &str = "/opt/app/gone";
        const PIPE: &str = "/opt/app/pipe";
        const SWAPPED: &str = "/opt/app/swapped";
        const RELINKED: &str = "/opt/app/relinked";
        let left_out = [GONE, PIPE, SWAPPED, RELINKED];
        let (root, host) = bundle_host(&[
            (KEPT, b"a = 1\n"),
            (SWAPPED, b"b = 2\n"),
            (RELINKED, b"c = 3\n"),
        ]);
        let host = host
            .with_special_file(PIPE)
            .with_special_file("/run/pipe")
            .with_swap_at_open(SWAPPED, "/run/pipe")
            .with_link("/run/link", KEPT)
            .with_swap_at_open(RELINKED, "/run/link");
        let gate = ScreenedExecutor::new(&host);
        for raw in [false, true] {
            let mut snap = test_snapshot_with_unmanaged(
                left_out
                    .iter()
                    .chain([&KEPT])
                    .map(|path| payload(path, FileType::Config))
                    .collect(),
            );
            if raw {
                snap.redaction_state = Some(RedactionState::Raw);
            }
            let render = tempfile::tempdir().unwrap();
            bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate).expect("bundles");

            assert_eq!(shipped(render.path(), KEPT), b"a = 1\n");
            for path in left_out {
                assert_eq!(
                    redaction_of(&snap, path),
                    PayloadRedaction::Withheld(UncheckedPayload::ChangedSinceScan),
                    "{path}"
                );
                assert_eq!(digest_at(&snap, path), "", "{path}");
                let copy = render.path().join("unmanaged").join(&path[1..]);
                assert!(!copy.exists(), "{path}");
                let found = snap.redactions.iter().any(|f| f.path == path);
                let warned = snap.warnings.iter().any(|w| w.message.contains(path));
                assert_eq!((found, warned), (!raw, raw), "{path}");
            }
            let containerfile = unmanaged_file_lines(&snap).join("\n");
            assert!(containerfile.contains(KEPT), "{containerfile}");
            assert!(
                left_out.iter().all(|path| !containerfile.contains(path)),
                "{containerfile}"
            );
            if raw {
                assert_eq!(snap.redaction_state, Some(RedactionState::Raw));
            }
        }
    }

    /// A payload root cannot read, at the check or at the open after it,
    /// ends the bundle with the way to scan without it.
    #[test]
    fn an_unreadable_payload_says_how_to_leave_it_out() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const LOCKED: &str = "/opt/app/locked";
        const TARGET: &str = "/run/locked";
        let bundle = |host: inspectah_collect::executor::mock::MockExecutor| {
            let mut snap = test_snapshot_with_unmanaged(vec![payload(LOCKED, FileType::Config)]);
            let (render, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let gate = ScreenedExecutor::new(&host);
            bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate)
                .expect_err("the bundle fails")
                .to_string()
        };
        let denied = std::io::ErrorKind::PermissionDenied;
        let at_check = bundle_host(&[(LOCKED, b"a = 1\n")])
            .1
            .with_file_error(LOCKED, denied);
        // The same file under a name only the open reads, so the check passes.
        let at_open = bundle_host(&[(LOCKED, b"a = 1\n")])
            .1
            .with_hard_link(TARGET, LOCKED)
            .with_file_error(TARGET, denied)
            .with_swap_at_open(LOCKED, TARGET);
        for (host, failed) in [
            (at_check, "checked for credentials before copying it"),
            (at_open, "opened to copy it"),
        ] {
            let message = bundle(host);
            assert!(
                message.starts_with(&format!("{LOCKED} could not be {failed} (")),
                "{message}"
            );
            let advice = format!("; leave the file out with --exclude-path {LOCKED}");
            assert!(message.ends_with(&advice), "{message}");
        }
    }

    /// A digest a row came in holding, as a snapshot from before the
    /// bundler recorded them would: of the host's file as read.
    const SEEDED_DIGEST: &str = "6b2058d2d6507763424f4da20e2107a1d8811e1d1edc0027c3f2adec4b946ee8";

    fn digest_of(bytes: &[u8]) -> String {
        let mut item = UnmanagedFile::default();
        item.record_shipped_payload(bytes).expect("hashes");
        item.content_hash
    }

    fn digest_at<'a>(snap: &'a InspectionSnapshot, path: &str) -> &'a str {
        let items = &snap.unmanaged_files.as_ref().unwrap().items;
        &items.iter().find(|f| f.path == path).unwrap().content_hash
    }

    /// Whatever digest a row comes in holding, the bundle leaves only the
    /// digest of the copy it wrote, read from that copy: an excluded row,
    /// a payload withheld, a recreated link and a link withheld for its
    /// target's credential come out with none, and a redacted payload
    /// with the digest of its redacted copy.
    #[test]
    fn bundling_keeps_no_digest_but_of_a_copy_it_wrote() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const WRITTEN: &str = "/opt/app/app.env";
        const EXCLUDED: &str = "/opt/app/old.conf";
        const WITHHELD: &str = "/opt/app/legacy.env";
        const LINK: &str = "/opt/app/current";
        const CREDENTIAL_LINK: &str = "/opt/app/mirror";
        const SECRET_TEXT: &[u8] = b"API_TOKEN=supersecretvalue123\n";
        let (root, host) = bundle_host(&[
            (WRITTEN, SECRET_TEXT),
            (EXCLUDED, b"a = 1\n"),
            (WITHHELD, b"# caf\xe9\nAPI_TOKEN=supersecretvalue123\n"),
        ]);
        let gate = ScreenedExecutor::new(&host);
        let mut snap = test_snapshot_with_unmanaged(
            [
                payload(WRITTEN, FileType::Config),
                UnmanagedFile {
                    disposition: Disposition::excluded(),
                    ..payload(EXCLUDED, FileType::Config)
                },
                payload(WITHHELD, FileType::Config),
                link(LINK, "release-1"),
                link(CREDENTIAL_LINK, "https://u:linkpw8812@host.example/repo"),
            ]
            .into_iter()
            .map(|item| UnmanagedFile {
                content_hash: SEEDED_DIGEST.into(),
                ..item
            })
            .collect(),
        );
        let render = tempfile::tempdir().unwrap();
        bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate).expect("bundles");

        assert_eq!(
            redaction_of(&snap, WITHHELD),
            PayloadRedaction::Withheld(UncheckedPayload::NotUtf8)
        );
        assert_eq!(
            redaction_of(&snap, CREDENTIAL_LINK),
            PayloadRedaction::LinkTargetCredential
        );
        for path in [EXCLUDED, WITHHELD, LINK, CREDENTIAL_LINK] {
            assert_eq!(digest_at(&snap, path), "", "{path} ships no bytes");
        }
        assert_eq!(redaction_of(&snap, WRITTEN), PayloadRedaction::Redacted);
        let copy = shipped(render.path(), WRITTEN);
        assert_ne!(copy, SECRET_TEXT, "the copy is redacted");
        assert_eq!(digest_at(&snap, WRITTEN), digest_of(&copy));
    }

    /// The digests are cleared before the bundle reads or writes anything,
    /// so a bundle that fails its first check (here a payload the gate
    /// cannot read) leaves none of the digests the rows came in holding.
    #[test]
    fn a_bundle_that_fails_before_copying_leaves_no_digest() {
        use inspectah_core::machine_state::ScreenedExecutor;
        const PRESENT: &str = "/opt/app/app.conf";
        const LOCKED: &str = "/opt/app/locked";
        let (root, host) = bundle_host(&[(PRESENT, b"a = 1\n"), (LOCKED, b"b = 2\n")]);
        let host = host.with_file_error(LOCKED, std::io::ErrorKind::PermissionDenied);
        let gate = ScreenedExecutor::new(&host);
        let mut snap = test_snapshot_with_unmanaged(
            [
                payload(PRESENT, FileType::Config),
                payload(LOCKED, FileType::Config),
                link("/opt/app/current", "release-1"),
            ]
            .into_iter()
            .map(|item| UnmanagedFile {
                content_hash: SEEDED_DIGEST.into(),
                ..item
            })
            .collect(),
        );
        let render = tempfile::tempdir().unwrap();
        let err = bundle_unmanaged_files(&mut snap, render.path(), root.path(), &gate)
            .expect_err("the bundle fails");
        assert!(err.to_string().contains(LOCKED), "{err}");
        assert!(!render.path().join("unmanaged").exists(), "nothing written");
        for item in &snap.unmanaged_files.as_ref().unwrap().items {
            assert_eq!(item.content_hash, "", "{}", item.path);
        }
    }

    /// The section [`unmanaged_file_lines`] renders when a directory
    /// `COPY` carries a link.
    const LINKS_SECTION: [&str; 5] = [
        "# Symlinks below the directories copied above, kept with their",
        "# original targets. ADD unpacks the archive inside the build; a COPY",
        "# loses links whose targets do not exist on the build machine.",
        "# Listed in unmanaged-links.txt.",
        "ADD unmanaged-links.tar /",
    ];

    /// `/opt/myapp`'s planned mode: neither 0755 nor a umask default.
    const MYAPP_DIR_MODE: u16 = 0o750;
    /// The planned mode of `/opt/myapp/bin`, which holds only a link.
    const MYAPP_BIN_MODE: u16 = 0o710;

    /// A link recorded with its own mtime.
    fn link_at(path: &str, target: &str, mtime: u64) -> UnmanagedFile {
        let mut file = link(path, target);
        file.provenance.last_modified = mtime;
        file
    }

    /// Record `path` as a directory at `bits`.
    fn record_dir(snap: &mut InspectionSnapshot, path: &str, bits: u16) {
        snap.ownership
            .get_or_insert_with(OwnershipSection::default)
            .paths
            .insert(
                Destination::new(path).expect("a destination"),
                PathRecord::Directory {
                    host: root_owned(bits),
                    clamp: None,
                },
            );
    }

    /// Mark each of `dirs` as a directory the base image holds as a link.
    fn base_links(snap: &mut InspectionSnapshot, dirs: &[&str]) {
        use inspectah_core::baseline::{BasePath, BaselineData};
        snap.baseline = BaselineData {
            image_digest: "sha256:test".into(),
            packages: Default::default(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: dirs
                .iter()
                .map(|dir| {
                    (
                        Destination::new(dir).unwrap(),
                        BasePath::DirectoryLink {
                            target: format!("/usr/share{dir}"),
                        },
                    )
                })
                .collect(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
    }

    /// A host's `/opt/myapp`: two regular files, a dangling `lib` and a
    /// link in the link-only `bin/`, which the directory `COPY` carries,
    /// beside `/opt/other/current`, which no `COPY` carries, and a link
    /// below `/opt/linked`, a directory the base holds as a link. Each
    /// directory has a planned mode and each link its own mtime.
    fn myapp_snapshot() -> InspectionSnapshot {
        let mut snap = test_snapshot_with_unmanaged(vec![
            payload("/opt/myapp/a.conf", FileType::DataFile),
            payload("/opt/myapp/b.conf", FileType::DataFile),
            link_at("/opt/myapp/lib", "/usr/lib64/myapp", 1_700_000_101),
            link_at("/opt/myapp/bin/run", "../lib/run", 1_700_000_102),
            payload("/opt/other/data", FileType::DataFile),
            link_at("/opt/other/current", "v2", 1_700_000_103),
            link_at("/opt/linked/l", "/etc/l", 1_700_000_104),
        ]);
        for path in ["/opt/myapp/a.conf", "/opt/myapp/b.conf", "/opt/other/data"] {
            record_host(&mut snap, path, root_owned(0o644));
        }
        record_dir(&mut snap, "/opt/myapp", MYAPP_DIR_MODE);
        record_dir(&mut snap, "/opt/myapp/bin", MYAPP_BIN_MODE);
        base_links(&mut snap, &["/opt/linked"]);
        snap
    }

    /// The section renders only when a directory `COPY` carries a link,
    /// after every unmanaged `COPY` and `ln -sfn` line and before the
    /// ownership section; a link no `COPY` carries keeps its `ln -sfn`
    /// line; no unmanaged line takes `--chown`.
    #[test]
    fn links_section_renders_only_when_links_are_carried() {
        let none = test_snapshot_with_unmanaged(vec![
            payload("/opt/other/data", FileType::DataFile),
            link("/opt/other/current", "v2"),
        ]);
        let containerfile = super::super::containerfile::render_containerfile(&none, None, None);
        assert!(
            !containerfile.contains("unmanaged-links"),
            "no link is carried:\n{containerfile}"
        );

        let snap = myapp_snapshot();
        let containerfile = super::super::containerfile::render_containerfile(&snap, None, None);
        let lines: Vec<&str> = containerfile.lines().collect();
        let starts: Vec<usize> = (0..lines.len())
            .filter(|&i| lines[i..].starts_with(&LINKS_SECTION))
            .collect();
        assert_eq!(starts.len(), 1, "one links section in:\n{containerfile}");
        let start = starts[0];
        let last_unmanaged = lines
            .iter()
            .rposition(|l| l.starts_with("COPY unmanaged/") || l.contains(" ln -sfn "))
            .expect("unmanaged lines");
        assert!(last_unmanaged < start, "{containerfile}");
        if let Some(ownership) = lines.iter().position(|l| *l == "# === Ownership ===") {
            assert!(start < ownership, "{containerfile}");
        }
        assert!(
            lines.contains(&"RUN mkdir -p -- '/opt/other' && ln -sfn -- 'v2' '/opt/other/current'"),
            "{containerfile}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("unmanaged") && l.contains("--chown")),
            "{containerfile}"
        );
        let carried: Vec<&str> = carried_unmanaged_links(&snap)
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        assert!(!carried.contains(&"/opt/other/current"), "{carried:?}");
    }

    /// Which links [`carried_unmanaged_links`] holds: the ones a directory
    /// `COPY` carries. Each case left out renders what it rendered before
    /// the archive existed.
    #[test]
    fn carried_links_are_directory_copy_links() {
        let file = |path: &str| payload(path, FileType::DataFile);
        let withheld = UnmanagedFile {
            payload_redaction: PayloadRedaction::LinkTargetCredential,
            ..link("/opt/app/secret", "https://host.example/repo")
        };
        let excluded = UnmanagedFile {
            disposition: Disposition::excluded(),
            ..link("/opt/app/old", "v1")
        };
        // (case, items, base-link directories, carried paths, the lines
        // naming a link no `COPY` carries)
        type Case<'a> = (
            &'a str,
            Vec<UnmanagedFile>,
            &'a [&'a str],
            &'a [&'a str],
            &'a [&'a str],
        );
        let cases: Vec<Case<'_>> = vec![
            (
                "a link in a directory COPY's directory",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    link("/opt/app/current", "v2"),
                ],
                &[],
                &["/opt/app/current"],
                &[],
            ),
            (
                "a link in a link-only subdirectory",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    link("/opt/app/bin/run", "../run"),
                ],
                &[],
                &["/opt/app/bin/run"],
                &[],
            ),
            (
                "a target holding a control character",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    link("/opt/app/cur", "v1\nv2"),
                ],
                &[],
                &["/opt/app/cur"],
                &[],
            ),
            (
                "a link no COPY carries",
                vec![file("/opt/app/a"), link("/opt/app/current", "v2")],
                &[],
                &[],
                &["RUN mkdir -p -- '/opt/app' && ln -sfn -- 'v2' '/opt/app/current'"],
            ),
            (
                "a link with no target",
                vec![
                    file("/opt/app/a"),
                    file("/opt/app/b"),
                    link("/opt/app/current", ""),
                ],
                &[],
                &[],
                &["# SYMLINK: /opt/app/current -> unknown (recreate manually)"],
            ),
            (
                "a refused link no COPY carries",
                vec![file("/opt/app/a"), link("/opt/app/current", "v1\nv2")],
                &[],
                &[],
                &[
                    "# FIXME: unmanaged symlink /opt/app/current -> v1\\nv2 not recreated: \
                   the target holds a line break or control character",
                ],
            ),
            (
                "an excluded link",
                vec![file("/opt/app/a"), file("/opt/app/b"), excluded],
                &[],
                &[],
                &[],
            ),
            (
                "a withheld link",
                vec![file("/opt/app/a"), file("/opt/app/b"), withheld],
                &[],
                &[],
                &[],
            ),
            (
                "a link staged under base-links/",
                vec![
                    file("/opt/linked/a"),
                    file("/opt/linked/b"),
                    link("/opt/linked/l", "/etc/l"),
                    file("/opt/app/a"),
                ],
                &["/opt/linked"],
                &[],
                &[],
            ),
            (
                "a link under /srv",
                vec![
                    file("/srv/www/a"),
                    file("/srv/www/b"),
                    link("/srv/www/current", "a"),
                ],
                &[],
                &[],
                &[],
            ),
        ];
        let mut wrong = Vec::new();
        for (name, items, dirs, want_carried, want_lines) in cases {
            let link_paths: Vec<String> = items
                .iter()
                .filter(|f| f.file_type == FileType::Symlink)
                .map(|f| f.path.clone())
                .collect();
            let mut snap = test_snapshot_with_unmanaged(items);
            if !dirs.is_empty() {
                base_links(&mut snap, dirs);
            }
            let carried: Vec<&str> = carried_unmanaged_links(&snap)
                .iter()
                .map(|f| f.path.as_str())
                .collect();
            if carried != want_carried {
                wrong.push(format!("{name}: carried {carried:?}"));
            }
            let lines = unmanaged_file_lines(&snap);
            let naming: Vec<&str> = lines
                .iter()
                .map(String::as_str)
                .filter(|l| !l.starts_with("#   "))
                .filter(|l| link_paths.iter().any(|p| l.contains(p.as_str())))
                .collect();
            if naming != want_lines {
                wrong.push(format!("{name}: {naming:#?}"));
            }
            let section = lines.iter().any(|l| l.contains("unmanaged-links"));
            if section != !want_carried.is_empty() {
                wrong.push(format!("{name}: links section {section}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// An included `/srv` link is named in the `/var` note with its
    /// target, both escaped.
    #[test]
    fn srv_link_is_named_with_its_target() {
        const PATH: &str = "/srv/www/cur\u{1b}rent";
        const TARGET: &str = "index\n.html";
        let snap = test_snapshot_with_unmanaged(vec![
            payload("/srv/www/index.html", FileType::DataFile),
            link(PATH, TARGET),
            payload("/opt/app/server", FileType::DataFile),
        ]);
        let lines = unmanaged_file_lines(&snap);
        let want = format!(
            "#   {} -> {}",
            sanitize_for_comment(PATH),
            sanitize_for_comment(TARGET)
        );
        assert!(want.contains("\\n") && want.contains("\\u{1b}"), "{want}");
        assert!(lines.contains(&want), "{lines:#?}");
        assert!(
            lines.contains(&"#   /srv/www/index.html".to_string()),
            "{lines:#?}"
        );
    }

    /// Every symlink below `tree`, without following links.
    fn symlinks_below(tree: &std::path::Path) -> Vec<std::path::PathBuf> {
        if !tree.exists() {
            return Vec::new();
        }
        walkdir::WalkDir::new(tree)
            .follow_links(false)
            .into_iter()
            .map(|e| e.expect("walk"))
            .filter(|e| e.path_is_symlink())
            .map(|e| e.path().to_path_buf())
            .collect()
    }

    /// The mode of the directory at `path`.
    fn dir_mode(path: &std::path::Path) -> u32 {
        let meta =
            std::fs::symlink_metadata(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(meta.is_dir(), "{} is a directory", path.display());
        meta.permissions().mode() & 0o7777
    }

    /// Neither the bundler nor the fleet stager stages a link under
    /// `unmanaged/`; both still stage each link's parent directory at its
    /// planned mode, and a link below a base link under `base-links/`.
    #[test]
    fn no_writer_stages_an_unmanaged_link() {
        use inspectah_core::machine_state::ScreenedExecutor;
        let snap = myapp_snapshot();
        let files: Vec<(&str, &[u8])> = vec![
            ("/opt/myapp/a.conf", b"a = 1\n"),
            ("/opt/myapp/b.conf", b"b = 2\n"),
            ("/opt/other/data", b"data\n"),
        ];
        let (root, host) = bundle_host(&files);
        let render = tempfile::tempdir().unwrap();
        let mut bundled = snap.clone();
        bundle_unmanaged_files(
            &mut bundled,
            render.path(),
            root.path(),
            &ScreenedExecutor::new(&host),
        )
        .expect("bundles");

        // The fleet stager, over the links alone: no store is needed.
        let mut links_only = snap.clone();
        links_only
            .unmanaged_files
            .as_mut()
            .unwrap()
            .items
            .retain(|f| f.file_type == FileType::Symlink);
        let staged = tempfile::tempdir().unwrap();
        stage_fleet_unmanaged(
            &links_only,
            &staged.path().join("no-store"),
            staged.path(),
            &VerifiedUploads::new(),
        )
        .expect("stages");

        for (writer, out) in [("bundler", render.path()), ("fleet", staged.path())] {
            let unmanaged = out.join(UNMANAGED_DIR);
            assert_eq!(
                symlinks_below(&unmanaged),
                Vec::<std::path::PathBuf>::new(),
                "{writer}"
            );
            assert_eq!(
                dir_mode(&unmanaged.join("opt/myapp")),
                u32::from(MYAPP_DIR_MODE),
                "{writer}"
            );
            assert_eq!(
                dir_mode(&unmanaged.join("opt/myapp/bin")),
                u32::from(MYAPP_BIN_MODE),
                "{writer}"
            );
            assert!(unmanaged.join("opt/other").is_dir(), "{writer}");
            assert_eq!(
                std::fs::read_link(out.join(BASE_LINKS_DIR).join("opt/linked/l"))
                    .unwrap_or_else(|e| panic!("{writer}: the base-links link: {e}")),
                std::path::Path::new("/etc/l"),
                "{writer}"
            );
        }
    }
}
