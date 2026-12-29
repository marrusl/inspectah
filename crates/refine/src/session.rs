use inspectah_core::types::Disposition;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use inspectah_core::aggregate::classify_zone;
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::repo_ownership::OwnedKind;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::aggregate::PrevalenceZone;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::types::repo::{RepoId, RepoParses, SectionId};
use inspectah_pipeline::archive::{
    ArchiveLimits, Member, confined_rel, create_confined_dir, is_single_normal_component,
    read_archive,
};
use inspectah_pipeline::export_warning::{ExportWarning, sanitize_bounded};
use inspectah_pipeline::fleet_payloads::{FLEET_PAYLOAD_STORE_DIR, STORE_FILE_MODE};
use inspectah_pipeline::render::configtree::BASE_LINKS_DIR;
use inspectah_pipeline::render::configtree::{unmanaged_file_withheld, unmanaged_withheld};
use inspectah_pipeline::render::containerfile::{
    render_containerfile, render_containerfile_with_names, render_containerfile_with_originals,
};
use inspectah_pipeline::render::not_carried::{named_unit_owners_with_parses, not_carried_notice};
use inspectah_pipeline::render::repoless::{InstallRepos, PackageRoute, route_for};
use inspectah_pipeline::render::tarball::PackError;
use inspectah_pipeline::render::unmanaged::{PayloadModes, payload_dir};

use crate::aggregate::variant_ops::{
    self, VariantProjectionState, is_language_env_at, is_language_package,
};
use crate::baseline_summary::{BaselineSummary, derive_baseline_summary};
use crate::classify::{classify_configs, classify_packages};
use crate::group_state::{self, GroupEvalContext, derive_group_state};
use crate::repo_index::RepoIndex;
use crate::types::{
    AggregateContext, AnnotatedOp, AnnotatedTimelineEntry, ChangesSummary, ContentHash, ItemId,
    KernelArgumentRefusal, RefineError, RefineMode, RefineStats, RefinedView, RefinementOp,
    RepoControl, RepoEffective, RepoState, SectionChangeSummary, SectionKind, SectionStats,
    TimelineEntry, UserPasswordOp, ViewDirective,
};
use inspectah_core::rpm_header::{RpmIdentity, epoch_number, read_identity, scanned_evr};
use inspectah_core::types::group_render::{OperatorIncludes, RenderContext};
use inspectah_core::types::machine_state::OverrideLevel;
use inspectah_core::types::nonrpm::{NonRpmIdentity, NonRpmItem};
use inspectah_core::types::rpm::{EnabledModuleStream, PackageEntry, RpmSection, VersionLockEntry};
use inspectah_core::types::selinux::{FcontextRule, FcontextRuleKey, SelinuxPortLabel};
use inspectah_core::types::verified_upload::{VerifiedUpload, VerifiedUploads};
use inspectah_pipeline::classify::{TriageBucket, TriageReason};
use inspectah_pipeline::defaults::check_locks;

pub struct RefineSession {
    original: InspectionSnapshot,
    /// The repo index of the current projection: the original snapshot's
    /// repo files with the repo-file selections up to the cursor applied
    /// ([`Self::refresh_repo_index`]).
    repo_index: RepoIndex,
    /// The repo-file selections `repo_index` was built with, by path.
    repo_index_selections: BTreeMap<String, ContentHash>,
    /// The repo index of the original snapshot, with no selection: where
    /// a replay starts before it applies the timeline's selections.
    base_repo_index: RepoIndex,
    refine_mode: RefineMode,
    timeline: Vec<TimelineEntry>,
    cursor: usize,
    cached_view: Option<RefinedView>,
    cached_render_context: Option<RenderContext>,
    cached_decisions: Option<crate::projection::DecisionProjection>,
    generation: u64,
    /// Tracks which context items the user has viewed in the UI.
    /// Format: "section:item_id" (e.g., "packages:httpd.x86_64").
    /// Non-serialized — excluded from tarball export.
    viewed: HashSet<String>,
    /// Path to the source tarball. When set, auto-save writes a session
    /// sidecar file after every cursor-changing mutation.
    tarball_path: Option<PathBuf>,
    /// Staging directory for user-uploaded RPMs (from the refine UI upload
    /// endpoint). Export reads from both the source tarball AND this dir,
    /// merging uploads into `repoless-packages/`.
    upload_dir: Option<PathBuf>,
    /// `upload_dir` canonicalized, computed once by `ensure_upload_dir`
    /// after it has proved the directory is ours. `Some` means the
    /// directory has been prepared and swept this process; the staging
    /// paths and the export's confinement checks compare against this.
    upload_dir_canon: Option<PathBuf>,
    /// For a package whose upload replaced a dnf-cache RPM: the cache state
    /// the upload displaced, keyed by name and arch as separate fields:
    /// two packages can join to one `name.arch`. Removal restores it.
    prior_cache: HashMap<(String, String), PriorCache>,
    /// What the upload-directory rescan skipped, in filename order, from
    /// the one pass `ensure_upload_dir` runs when it first prepares the
    /// directory. Kept on the session so every later caller is told the
    /// same thing as the one that triggered the rescan.
    rescan_warnings: Vec<String>,
    /// The name and arch of each package whose upload settles its
    /// `unknown_provenance` warning ([`settled_uploads`]), as of the last
    /// [`Self::recompute_view`]. Every projection reads this one set, so
    /// the view, the op checks and the export agree within a generation;
    /// [`Self::revalidate_uploads`] reads the upload directory again. The
    /// projection keeps the scan's reason; see [`Self::upload_settles`].
    settled_uploads: BTreeSet<(String, String)>,
    /// Set to true when auto-save encounters a permanent I/O failure
    /// (EROFS, EACCES). Suppresses further save attempts for this session.
    durability_degraded: bool,
    /// The outcome of the last save attempt, or of the launch probe while
    /// no write has run (autosave spec § 2.3).
    autosave_state: crate::autosave::AutosaveState,
    /// Set while a change is missing from the session file: a change whose
    /// write failed or was skipped. A successful write clears it; the
    /// probe and the resume write never set it.
    unsaved_change: bool,
    /// The repo file parses the projections, the view and the preview
    /// share: they all hold the same repo files, so each distinct content
    /// is parsed once. A hit is right in any state because the memo is
    /// keyed by the whole content ([`RepoParses`]), so its lifetime
    /// decides memory only: [`Self::recompute_view`], which every change
    /// ends with, starts it empty, and it then holds what one state's
    /// projections, view and preview read, plus what the next
    /// operation's checks read before its own recompute.
    pub(crate) repo_parses: RepoParses,
}

fn canonical_package_id(name: &str, arch: &str) -> String {
    format!("{name}.{arch}")
}

/// The cache state an upload displaced on a package that was
/// `repoless_cached` from the host's dnf cache. Removing the upload
/// restores these three fields rather than clearing them, so a package the
/// host could already supply does not lose that RPM to an upload and a
/// removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorCache {
    pub repoless_cached: bool,
    pub cache_path: Option<String>,
    pub uploaded_version: Option<String>,
}

/// What a removal request for one `name.arch` found.
///
/// The three cases carry different HTTP statuses, and the enum is what
/// keeps them apart: the `bool` this replaces collapsed "there is no such
/// upload" and "that RPM is the host's, not yours" into one `false` that
/// the handler could only report as 404.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalOutcome {
    /// The staged file was deleted and the entry's prior cache state
    /// restored or cleared.
    Removed,
    /// The package's RPM came from the host's dnf cache, not from an
    /// upload here. Nothing changed.
    CachedOnly,
    /// No package of that `name.arch`, or one with no RPM at all.
    NotFound,
}

/// Whether an upload's header names the host's epoch, version and
/// release.
///
/// inspectah does not compare RPM versions: `VersionDiffers` says the
/// uploaded version is not the one the host had, and nothing about which
/// is newer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadMatchKind {
    Exact,
    VersionDiffers,
}

/// The package an upload matched, and how.
///
/// Produced by [`RefineSession::match_uploaded_rpm`], which mutates
/// nothing: the caller decides whether to record it with
/// [`RefineSession::set_uploaded`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UploadMatch {
    /// Name of the matched package.
    pub name: String,
    /// Arch of the matched package. Kept apart from `name`, as every
    /// recording step keys by the two: their join is not one-to-one.
    pub arch: String,
    pub match_kind: UploadMatchKind,
    /// `[E:]V-R` of the entry on the host, the epoch only when not 0.
    pub host_version: String,
    /// `[E:]V-R` from the upload's RPM header, when it differs from the
    /// host's.
    pub uploaded_version: Option<String>,
}

impl UploadMatch {
    /// `name.arch` of the matched package, for display only.
    pub fn canonical(&self) -> String {
        canonical_package_id(&self.name, &self.arch)
    }
}

/// An upload whose filename names one package the session takes an
/// upload for, and whose header says it is something else.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the filename names {named}, but the file is {found}")]
pub struct HeaderContradiction {
    /// `name.arch` of the package the filename names.
    pub named: String,
    /// The header's `name-[E:]V-R.arch`: file content, but at most
    /// [`inspectah_core::rpm_header::MAX_IDENTITY_DISPLAY_LEN`] bytes,
    /// since the reader refuses longer fields, so the 422 and the rescan
    /// warning that echo it stay short.
    pub found: String,
}

/// The header's `[E:]V-R` when it is not the host's. A different epoch
/// is a different version.
fn uploaded_version_of(pkg: &PackageEntry, identity: &RpmIdentity) -> Option<String> {
    let same = epoch_number(&pkg.epoch) == Some(identity.epoch())
        && pkg.version == identity.version()
        && pkg.release == identity.release();
    (!same).then(|| identity.evr())
}

/// The package among `targets` an upload's filename names, if any. It
/// chooses which package the header is checked against, nothing more.
///
/// Matching strategy:
/// 1. Try exact NEVRA filename (`name-version-release.arch.rpm`)
/// 2. Fall back to the name and arch [`RpmFilename::parse_untrusted`]
///    reads: for a standard filename the complete name before the
///    second-to-last `-`, so a newer `foo-2-2-1.x86_64.rpm` names `foo-2`
///    and not `foo`; otherwise everything before the first `-\d`.
/// 3. Only for a filename not in standard form ([`NameForm::NonStandard`]),
///    progressively shorter `-` prefixes of that name. A standard
///    filename's name is complete: when it is not a target, the filename
///    names none and the header decides, so `foo-2-2-1.x86_64.rpm` holding
///    a valid `foo-2` is staged unmatched rather than refused as `foo`.
///
/// [`NameForm::NonStandard`]: inspectah_core::rpm_filename::NameForm::NonStandard
/// [`RpmFilename::parse_untrusted`]: inspectah_core::rpm_filename::RpmFilename::parse_untrusted
fn filename_target<'a>(targets: &[&'a PackageEntry], filename: &str) -> Option<&'a PackageEntry> {
    if let Some(pkg) = targets.iter().copied().find(|pkg| {
        filename
            == inspectah_core::rpm_filename::nevra_filename(
                &pkg.name,
                &pkg.version,
                &pkg.release,
                &pkg.arch,
            )
    }) {
        return Some(pkg);
    }

    // Relaxed match: extract arch and candidate names from filename.
    // Try progressively shorter name prefixes to handle non-NEVRA
    // filenames like "epel-release-latest-10.noarch.rpm" where the
    // heuristic name ("epel-release-latest") doesn't match the real
    // package name ("epel-release").
    let parsed = inspectah_core::rpm_filename::RpmFilename::parse_untrusted(filename)?;
    let mut candidate = parsed.name.as_str();
    loop {
        if let Some(pkg) = targets
            .iter()
            .copied()
            .find(|pkg| pkg.name == candidate && pkg.arch == parsed.arch)
        {
            return Some(pkg);
        }
        if parsed.form == inspectah_core::rpm_filename::NameForm::Nevra {
            return None;
        }
        match candidate.rfind('-') {
            Some(pos) if pos > 0 => candidate = &candidate[..pos],
            _ => return None,
        }
    }
}

/// The identity in a staged file's RPM header, for the rescan: opened
/// only once it is proved the regular file `symlink_metadata` saw, so a
/// replacement between the two is refused rather than read.
fn read_staged_identity(path: &Path) -> Result<RpmIdentity, String> {
    let before = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !before.file_type().is_file() {
        return Err("not a regular file".into());
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let opened = file.metadata().map_err(|e| e.to_string())?;
    if !is_same_regular_file(&before, &opened) {
        return Err("replaced while it was read".into());
    }
    read_identity(&file).map_err(|e| format!("not a readable binary RPM: {e}"))
}

/// Filename prefix of an in-flight upload's part file. The staging
/// tempfile, the startup sweep, and the rescan's skip rule all key on this
/// pair, and the staged-name allowlist bans a leading dot, so a part file
/// can never collide with a staged RPM.
pub const UPLOAD_PART_PREFIX: &str = ".upload-";
/// Filename suffix of an in-flight upload's part file.
pub const UPLOAD_PART_SUFFIX: &str = ".part";
/// Random bytes in a part file's name, enough that two concurrent uploads
/// of one filename cannot collide.
pub const UPLOAD_PART_RAND_BYTES: usize = 16;
/// Mode the upload directory is created with: nothing for group or other.
const UPLOAD_DIR_MODE: u32 = 0o700;
/// Group-write and other-write bits. An existing upload directory carrying
/// either lets another local user replace a staged file, and is refused.
/// A merely readable one (0755) is accepted: staged files are created 0600
/// and `rename` keeps the mode, so what an onlooker gets is the filenames,
/// not the contents.
const SHARED_WRITE_BITS: u32 = 0o022;

/// Create the upload directory with mode 0700, or prove an existing one is
/// a directory (not a symlink) owned by us that no one else can write to,
/// and return its canonical path.
///
/// `create_dir_all` accepted whatever was there, including a symlink to a
/// directory another local user pre-created; refusing is what makes
/// "staged under this path" mean anything later.
fn prepare_upload_dir(dir: &Path) -> Result<PathBuf, RefineError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    match std::fs::symlink_metadata(dir) {
        Ok(md) => {
            if md.file_type().is_symlink() {
                return Err(RefineError::TarballError(format!(
                    "upload directory {} is a symlink, not a directory",
                    dir.display()
                )));
            }
            if !md.file_type().is_dir() {
                return Err(RefineError::TarballError(format!(
                    "upload directory {} is not a directory",
                    dir.display()
                )));
            }
            let euid = rustix::process::geteuid().as_raw();
            if md.uid() != euid {
                return Err(RefineError::TarballError(format!(
                    "upload directory {} is owned by uid {}, not {euid}",
                    dir.display(),
                    md.uid()
                )));
            }
            if md.mode() & SHARED_WRITE_BITS != 0 {
                return Err(RefineError::TarballError(format!(
                    "upload directory {} is writable by group or other (mode {:04o})",
                    dir.display(),
                    md.mode() & 0o7777
                )));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(UPLOAD_DIR_MODE)
                .create(dir)
                .map_err(|e| {
                    RefineError::TarballError(format!("create upload dir {}: {e}", dir.display()))
                })?;
        }
        Err(e) => {
            return Err(RefineError::TarballError(format!(
                "stat upload dir {}: {e}",
                dir.display()
            )));
        }
    }

    dir.canonicalize().map_err(|e| {
        RefineError::TarballError(format!("resolve upload dir {}: {e}", dir.display()))
    })
}

/// Remove the part files a process that died mid-transfer left behind.
///
/// Runs once, when this process first prepares the directory. A running
/// server never removes a part file by name pattern: every in-flight
/// upload removes only its own, through `Drop`.
fn sweep_part_files(dir: &Path) -> Result<(), RefineError> {
    let entries = std::fs::read_dir(dir).map_err(|e| {
        RefineError::TarballError(format!("read upload dir {}: {e}", dir.display()))
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            RefineError::TarballError(format!("read upload dir {}: {e}", dir.display()))
        })?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with(UPLOAD_PART_PREFIX) || !name.ends_with(UPLOAD_PART_SUFFIX) {
            continue;
        }
        let path = entry.path();
        // Regular files only, by symlink_metadata: a symlink wearing a part
        // file's name is not one of ours and is left where it is.
        match std::fs::symlink_metadata(&path) {
            Ok(md) if md.file_type().is_file() => std::fs::remove_file(&path).map_err(|e| {
                RefineError::TarballError(format!("remove part file {}: {e}", path.display()))
            })?,
            _ => continue,
        }
    }
    Ok(())
}

/// Whether a package's `source_repo` names `repo`, an identity from
/// [`RepoIndex::repo_identity`] (§ 3.2). The package's spelling resolves
/// the same way a toggle target does: the section spelled exactly as
/// recorded, or the one case variant of it. `normalize_source_repos`
/// already rewrites `source_repo` to the section's own spelling for
/// `Exact`/`Resolved`, so this is usually an exact match; the lone-variant
/// fallback covers a snapshot that was not normalized. A folded compare
/// would put a package from `[SITE]` under `[site]` as well, and a toggle of
/// one would reach both.
fn package_attributed_to_repo(pkg: &PackageEntry, index: &RepoIndex, repo: &str) -> bool {
    index.repo_identity(&pkg.source_repo) == repo
}

/// `snap` as JSON with the `edited` flag of every decided disposition
/// removed: the decisions it holds, without which rows an operator touched.
fn decisions_of(snap: &InspectionSnapshot) -> serde_json::Result<serde_json::Value> {
    fn strip_edited(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                if map.get("kind").and_then(serde_json::Value::as_str) == Some("decided") {
                    map.remove("edited");
                }
                map.values_mut().for_each(strip_edited);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(strip_edited),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(snap)?;
    strip_edited(&mut value);
    Ok(value)
}

/// What an operator op writes on one row it reaches, directly or through
/// a cascade, a group switch or a batch: a decided row whose include
/// differs takes `include` through [`Disposition::with_edit`], keeping its
/// reason and recording the edit. A row already at `include` is left as it
/// is, so an op sets `edited` only on rows it changes, and a locked or
/// informational row, which offers no decision, is never changed.
fn edit_include(disposition: &mut Disposition, include: bool) {
    if disposition.is_decided() && disposition.is_included() != include {
        *disposition = disposition.with_edit(include);
    }
}

/// Whether a group switch that sets `include` leaves `disposition`
/// unchanged because the row is at `warn` and not included:
/// a cascade never acknowledges (spec § 9.1, decision 33), so it includes
/// no `warn` row, and it excludes one like any other row.
fn cascade_leaves_warn(disposition: &Disposition, include: bool, fleet: bool) -> bool {
    include
        && disposition.is_decided()
        && !disposition.is_included()
        && disposition.level(fleet) == OverrideLevel::Warn
}

/// The name and arch of each package whose upload settles its
/// `unknown_provenance` warning: `uploaded`, and its staged file, read
/// now, is a regular file in the prepared upload directory whose header
/// names the package's name and arch ([`verify_staged_upload`], the
/// export's own check). Included or not: an excluded package's row drops
/// the warning before the operator includes it. `uploaded` alone proves
/// nothing, since it deserializes with the scan, and nothing settles
/// before `ensure_upload_dir` has prepared the directory. A settled row
/// is at `plain` in the view, and its include needs no acknowledgement.
///
/// Keyed by name and arch as separate fields, never the joined `name.arch`:
/// a snapshot chooses both, and `custom-tool.x86` for `noarch` spells the
/// same as `custom-tool` for `x86.noarch`, so a joined key would let one
/// package's upload settle the other.
fn settled_uploads(
    original: &InspectionSnapshot,
    upload_dir_canon: Option<&Path>,
) -> BTreeSet<(String, String)> {
    let (Some(canon), Some(rpm)) = (upload_dir_canon, original.rpm.as_ref()) else {
        return BTreeSet::new();
    };
    rpm.packages_added
        .iter()
        .filter(|pkg| pkg.uploaded && has_unknown_provenance(&pkg.disposition))
        .filter(|pkg| verify_staged_upload(canon, pkg).is_ok())
        .map(|pkg| (pkg.name.clone(), pkg.arch.clone()))
        .collect()
}

fn has_unknown_provenance(disposition: &Disposition) -> bool {
    matches!(
        disposition,
        Disposition::Decided {
            reason: Some(DefaultReason::UnknownProvenance),
            ..
        }
    )
}

/// What a group switch writes on one package it reaches: [`edit_include`],
/// except that a `warn` row it would include is left unchanged and its id
/// pushed to `left`.
fn cascade_include(pkg: &mut PackageEntry, include: bool, fleet: bool, left: &mut Vec<ItemId>) {
    if cascade_leaves_warn(&pkg.disposition, include, fleet) {
        left.push(package_item(pkg));
    } else {
        edit_include(&mut pkg.disposition, include);
    }
}

fn package_item(pkg: &PackageEntry) -> ItemId {
    ItemId::Package {
        name: pkg.name.clone(),
        arch: pkg.arch.clone(),
    }
}

/// One package an exclude of a repo reached, as the replay remembers it
/// until the repo's next include (spec § 9.1, decision 56).
#[derive(Debug)]
struct RememberedPackage {
    /// Its position in `rpm.packages_added`, which no op reorders.
    index: usize,
    /// Its disposition just before the exclude: what the include restores.
    before: Disposition,
    /// Its disposition as the exclude left it. A package whose disposition
    /// is no longer this was changed while the repo was off, and keeps the
    /// change.
    left: Disposition,
}

/// The packages each excluded repo remembers, by
/// [`RepoIndex::repo_identity`]. A local of one replay, never stored: the
/// active timeline is the memory, so undo, redo, reset and resume need no
/// rule of their own.
type RepoMemory = HashMap<String, Vec<RememberedPackage>>;

/// The package half of an exclude of `repo` (§ 3.2), with its memory:
/// remember each decided package attributed to it
/// ([`package_attributed_to_repo`]), unless an earlier exclude of the same
/// repo is still in effect, whose memory is kept; then exclude them. A
/// locked or informational package offers no decision and is outside both
/// the effective-member counts (`group_state::is_effective_member`) and
/// this cascade, so its disposition, an advisory included, is kept.
fn exclude_repo_packages(
    rpm: &mut RpmSection,
    index: &RepoIndex,
    repo: &str,
    memory: &mut RepoMemory,
) {
    let mut reached = Vec::new();
    for (i, pkg) in rpm.packages_added.iter_mut().enumerate() {
        if !package_attributed_to_repo(pkg, index, repo) || !pkg.disposition.is_decided() {
            continue;
        }
        let before = pkg.disposition.clone();
        edit_include(&mut pkg.disposition, false);
        reached.push(RememberedPackage {
            index: i,
            before,
            left: pkg.disposition.clone(),
        });
    }
    memory.entry(repo.to_owned()).or_insert(reached);
}

/// The package half of an include of `repo`: with a memory, set each
/// remembered package back to its disposition before the exclude, unless
/// it changed while the repo was off; a `warn` package remembered as
/// included is left unchanged and pushed to `left`, as every cascade
/// leaves one. The memory is spent.
///
/// With none, the repo was off when `opened` was: a fleet's merge left its
/// files out, or an earlier session excluded it. Each package goes back to
/// the scan's default, unless this session changed it. Only a package an
/// operator excluded differs from that default downward
/// ([`operator_excluded`]), so no dependency the scan left out is ever
/// included here.
fn include_repo_packages(
    rpm: &mut RpmSection,
    opened: &RpmSection,
    index: &RepoIndex,
    repo: &str,
    fleet: bool,
    memory: &mut RepoMemory,
    left: &mut Vec<ItemId>,
) {
    let Some(remembered) = memory.remove(repo) else {
        for (pkg, opened) in rpm.packages_added.iter_mut().zip(&opened.packages_added) {
            if package_attributed_to_repo(pkg, index, repo)
                && pkg.disposition == opened.disposition
                && operator_excluded(&pkg.disposition)
            {
                pkg.disposition = Disposition::included();
            }
        }
        return;
    };
    for r in remembered {
        let pkg = &mut rpm.packages_added[r.index];
        if pkg.disposition != r.left {
            continue;
        }
        if r.before.is_included() && r.before.level(fleet) == OverrideLevel::Warn {
            left.push(package_item(pkg));
            continue;
        }
        pkg.disposition = r.before;
    }
}

/// Whether an operator excluded a row the defaults include: every default
/// that excludes a row gives its reason, and an edit keeps it.
fn operator_excluded(disposition: &Disposition) -> bool {
    matches!(
        disposition,
        Disposition::Decided {
            include: false,
            reason: None,
            edited: true,
        }
    )
}

/// Whether a package the view does not list is a dependency that dnf
/// installs with what needs it. One the scan holds back for another
/// reason, such as nothing included needing it, does not come along.
fn is_unlisted_dependency(pkg: &PackageEntry) -> bool {
    let Disposition::Decided {
        include, reason, ..
    } = &pkg.disposition
    else {
        return false;
    };
    match reason {
        // Included, and left off the list as no leaf.
        None => *include,
        Some(DefaultReason::InstalledWith { .. }) => true,
        // The hosts give different reasons, and none installed it by name.
        Some(DefaultReason::NotIncludedOnEveryHost) => {
            pkg.aggregate.as_ref().and_then(|a| a.explicit_on) == Some(0)
        }
        Some(_) => false,
    }
}

/// The include a package of the opened snapshot is compared with. The view
/// lists and a render names a dependency whose include differs from it, as
/// one the operator chose. One an earlier session excluded counts as
/// included, as the scan left it, so a repo turned back on over a refined
/// export names no dependency the scan left to dnf; unless the operator
/// included it in this session (`explicit`), when it is named.
fn opened_include(pkg: &PackageEntry, explicit: &OperatorIncludes) -> bool {
    pkg.disposition.is_included()
        || (operator_excluded(&pkg.disposition)
            && !explicit.contains(&canonical_package_id(&pkg.name, &pkg.arch)))
}

/// Every disposition a repo op can move: the packages, repo files and
/// keys of the RPM section, in order. Two projections with equal values
/// differ in nothing a repo op decides.
fn rpm_dispositions(snapshot: &InspectionSnapshot) -> Vec<Disposition> {
    snapshot
        .rpm
        .iter()
        .flat_map(|rpm| {
            rpm.packages_added
                .iter()
                .map(|p| &p.disposition)
                .chain(rpm.repo_files.iter().map(|f| &f.disposition))
                .chain(rpm.gpg_keys.iter().map(|k| &k.disposition))
        })
        .cloned()
        .collect()
}

/// Whether the config path is included: any entry at it, since on a fleet
/// aggregate the include sits on the selected variant, which need not be
/// the first entry (`variant_ops::carry_path_include`). `None` when no
/// entry has the path.
fn config_path_included(snapshot: &InspectionSnapshot, path: &str) -> Option<bool> {
    let mut entries = snapshot
        .config
        .as_ref()?
        .files
        .iter()
        .filter(|e| e.path == path)
        .peekable();
    entries.peek()?;
    Some(entries.any(|e| e.disposition.is_included()))
}

/// Why `item_id` names a withheld machine-state file, when it does: a
/// `config.withheld` or `unmanaged_files.withheld` path. Such a row has no
/// content to carry, so including it is refused.
fn withheld_target(snapshot: &InspectionSnapshot, item_id: &ItemId) -> Option<String> {
    let key = |p: &str| inspectah_core::machine_state::normal_path(p).unwrap_or_default();
    let member = match item_id {
        ItemId::Config { path } => snapshot
            .config
            .as_ref()?
            .withheld
            .iter()
            .find(|w| key(&w.path) == key(path))
            .map(|w| (path, w.member)),
        ItemId::UnmanagedFile { path } => snapshot
            .unmanaged_files
            .as_ref()?
            .withheld
            .iter()
            .find(|w| key(&w.path) == key(path))
            .map(|w| (path, w.member)),
        _ => None,
    };
    member.map(|(path, member)| {
        format!(
            "{path} is a machine-state file ({}) whose contents are not captured",
            member.as_str()
        )
    })
}

/// What an included `warn` row ships: the content of its included
/// variant for a config path, which an edit, a discard or another
/// selection changes, and nothing more for a package or a file-context
/// rule, whose value no op changes.
#[derive(Debug, PartialEq, Eq)]
enum WarnShipment {
    Package,
    Config(ContentHash),
    FcontextRule,
}

/// What the row `item_id` names ships, when it is included at `warn` in
/// `snap`. `None` when it is excluded, at `plain`, or of a kind no `warn`
/// reason is written on. A `warn` reason is written on a package
/// (`unknown_provenance`), a config path (`machine_state`,
/// `machine_state_varies`) and a fleet file-context rule
/// (`value_differs_across_hosts`, decision 43).
fn warn_shipment(snap: &InspectionSnapshot, item_id: &ItemId, fleet: bool) -> Option<WarnShipment> {
    let at_warn = |d: &Disposition| d.is_included() && d.level(fleet) == OverrideLevel::Warn;
    match item_id {
        ItemId::Package { name, arch } => snap
            .rpm
            .as_ref()?
            .packages_added
            .iter()
            .find(|p| p.name == *name && p.arch == *arch)
            .filter(|p| at_warn(&p.disposition))
            .map(|_| WarnShipment::Package),
        ItemId::Config { path } => snap
            .config
            .as_ref()?
            .files
            .iter()
            .find(|e| e.path == *path && at_warn(&e.disposition))
            .map(|e| WarnShipment::Config(ContentHash::from_content(e.content.as_bytes()))),
        ItemId::FcontextRule { key } => fcontext_rule(snap, key)
            .and_then(FcontextRule::disposition)
            .filter(|d| at_warn(d))
            .map(|_| WarnShipment::FcontextRule),
        _ => None,
    }
}

/// Whether the row `item_id` names can be at `warn` in any projection of
/// `original`: some row at it carries a `warn` reason. No op writes a
/// reason (an edit keeps it, a user variant copies its template's), so
/// the opened snapshot answers for every point of the timeline.
fn may_be_warn(original: &InspectionSnapshot, item_id: &ItemId, fleet: bool) -> bool {
    let warn = |d: &Disposition| d.is_decided() && d.level(fleet) == OverrideLevel::Warn;
    match item_id {
        ItemId::Package { name, arch } => original.rpm.as_ref().is_some_and(|r| {
            r.packages_added
                .iter()
                .any(|p| p.name == *name && p.arch == *arch && warn(&p.disposition))
        }),
        ItemId::Config { path } => original.config.as_ref().is_some_and(|c| {
            c.files
                .iter()
                .any(|e| e.path == *path && warn(&e.disposition))
        }),
        ItemId::FcontextRule { key } => fcontext_rule(original, key)
            .and_then(FcontextRule::disposition)
            .is_some_and(warn),
        _ => false,
    }
}

/// The row an op decides on, when it names one: the target of
/// `SetInclude` and of the three variant ops. An op on a locked row is
/// refused (spec § 9.1).
fn decision_target(op: &RefinementOp) -> Option<&ItemId> {
    match op {
        RefinementOp::SetInclude { item_id, .. }
        | RefinementOp::SelectVariant { item_id, .. }
        | RefinementOp::EditVariant { item_id, .. }
        | RefinementOp::DiscardVariant { item_id, .. } => Some(item_id),
        _ => None,
    }
}

/// The row `op` names, when that row is locked in `snapshot`.
fn locked_target<'a>(snapshot: &InspectionSnapshot, op: &'a RefinementOp) -> Option<&'a ItemId> {
    decision_target(op).filter(|item_id| is_item_locked(snapshot, item_id))
}

/// Check whether an item is locked in the original snapshot. No op may
/// name a locked row: ops can never change a lock, so the original's
/// answer holds at every point of the timeline. A config path is locked
/// when any variant at it is.
fn is_item_locked(snapshot: &InspectionSnapshot, item_id: &ItemId) -> bool {
    match item_id {
        ItemId::Package { name, arch } => snapshot
            .rpm
            .as_ref()
            .and_then(|r| {
                r.packages_added
                    .iter()
                    .find(|e| e.name == *name && e.arch == *arch)
            })
            .map(|e| e.disposition.is_locked())
            .unwrap_or(false),
        ItemId::Config { path } => snapshot.config.as_ref().is_some_and(|c| {
            c.files
                .iter()
                .any(|e| e.path == *path && e.disposition.is_locked())
        }),
        ItemId::Unit { unit } => snapshot
            .units
            .as_ref()
            .and_then(|s| s.state_changes.iter().find(|sc| sc.unit().name() == unit))
            .map(|sc| sc.disposition.is_locked())
            .unwrap_or(false),
        ItemId::DropIn { path } => snapshot
            .units
            .as_ref()
            .and_then(|s| s.drop_ins.iter().find(|d| d.path == *path))
            .map(|d| d.disposition.is_locked())
            .unwrap_or(false),
        ItemId::DefaultTarget => snapshot
            .units
            .as_ref()
            .and_then(|s| s.default_target.as_ref())
            .is_some_and(|t| t.disposition.is_locked()),
        ItemId::Quadlet { path } => snapshot
            .containers
            .as_ref()
            .and_then(|c| c.quadlet_units.iter().find(|q| q.path == *path))
            .map(|q| q.disposition.is_locked())
            .unwrap_or(false),
        ItemId::Flatpak {
            app_id,
            remote,
            branch,
        } => snapshot
            .containers
            .as_ref()
            .and_then(|c| {
                c.flatpak_apps
                    .iter()
                    .find(|f| f.app_id == *app_id && f.remote == *remote && f.branch == *branch)
            })
            .map(|f| f.disposition.is_locked())
            .unwrap_or(false),
        ItemId::Fstab { mount_point } => snapshot
            .storage
            .as_ref()
            .and_then(|s| {
                s.fstab_entries
                    .iter()
                    .find(|e| e.mount_point == *mount_point)
            })
            .map(|e| e.disposition.is_locked())
            .unwrap_or(false),
        ItemId::CronJob { path } => snapshot
            .scheduled_tasks
            .as_ref()
            .and_then(|st| st.cron_jobs.iter().find(|c| c.path == *path))
            .map(|c| c.disposition.is_locked())
            .unwrap_or(false),
        ItemId::GeneratedTimer { name } => snapshot.scheduled_tasks.as_ref().is_some_and(|st| {
            st.generated_timer_units
                .iter()
                .any(|u| u.name == *name && u.disposition.is_locked())
        }),
        ItemId::LanguageEnv { ecosystem, path } => {
            snapshot.non_rpm_software.as_ref().is_some_and(|nrs| {
                nrs.items
                    .iter()
                    .any(|i| is_language_env_at(i, ecosystem, path) && i.disposition.is_locked())
            })
        }
        ItemId::NonRpm(identity) => {
            nonrpm_items(snapshot, identity).any(|i| i.disposition.is_locked())
        }
        ItemId::TunedSelection => snapshot
            .kernel_boot
            .as_ref()
            .is_some_and(|kb| kb.tuned_disposition.is_locked()),
        ItemId::FcontextRule { key } => fcontext_rule(snapshot, key)
            .and_then(FcontextRule::disposition)
            .is_some_and(Disposition::is_locked),
        ItemId::Compose { path } => snapshot.containers.as_ref().is_some_and(|c| {
            c.compose_files
                .iter()
                .any(|f| f.path == *path && f.disposition.is_locked())
        }),
        ItemId::SelinuxPort { protocol_port } => {
            port_labels(snapshot, protocol_port).any(|l| l.disposition.is_locked())
        }
        ItemId::ModuleStream { module_stream } => {
            module_streams(snapshot, module_stream).any(|m| m.disposition.is_locked())
        }
        ItemId::VersionLock { name_arch } => {
            version_locks(snapshot, name_arch).any(|l| l.disposition.is_locked())
        }
        // Item kinds not yet handled: not lockable
        _ => false,
    }
}

/// The non-RPM items `identity` names: every entry with that identity,
/// so on a fleet aggregate every variant of the merged item.
fn nonrpm_items<'a>(
    snapshot: &'a InspectionSnapshot,
    identity: &'a NonRpmIdentity,
) -> impl Iterator<Item = &'a NonRpmItem> {
    snapshot
        .non_rpm_software
        .iter()
        .flat_map(|nrs| &nrs.items)
        .filter(move |i| i.identity() == *identity)
}

/// The file-context rule `key` names: the one rule with that key, since
/// the merge keeps one row per key and a single host records each key
/// once. An unparsed line has no key, so none is ever found.
fn fcontext_rule<'a>(
    snapshot: &'a InspectionSnapshot,
    key: &FcontextRuleKey,
) -> Option<&'a FcontextRule> {
    snapshot
        .selinux
        .as_ref()?
        .fcontext_rules
        .iter()
        .find(|r| r.key().as_ref() == Some(key))
}

/// The SELinux port labels `protocol_port` names: `<protocol>:<port>`,
/// the key the fleet merge groups a label by, which every request that
/// names one sends. A fleet keeps one row per key; a single host records
/// each once.
fn port_labels<'a>(
    snapshot: &'a InspectionSnapshot,
    protocol_port: &'a str,
) -> impl Iterator<Item = &'a SelinuxPortLabel> {
    snapshot
        .selinux
        .iter()
        .flat_map(|s| &s.port_labels)
        .filter(move |l| port_label_key(l) == protocol_port)
}

/// The key a port label's item id names it by ([`port_labels`]).
pub fn port_label_key(label: &SelinuxPortLabel) -> String {
    format!("{}:{}", label.protocol, label.port)
}

/// The enabled module streams `module_stream` (`<module>:<stream>`, the
/// fleet merge's key) names.
fn module_streams<'a>(
    snapshot: &'a InspectionSnapshot,
    module_stream: &'a str,
) -> impl Iterator<Item = &'a EnabledModuleStream> {
    snapshot
        .rpm
        .iter()
        .flat_map(|r| &r.module_streams)
        .filter(move |m| format!("{}:{}", m.module_name, m.stream) == module_stream)
}

/// The version locks `name_arch` (`<name>.<arch>`, the fleet merge's key)
/// names.
fn version_locks<'a>(
    snapshot: &'a InspectionSnapshot,
    name_arch: &'a str,
) -> impl Iterator<Item = &'a VersionLockEntry> {
    snapshot
        .rpm
        .iter()
        .flat_map(|r| &r.version_locks)
        .filter(move |l| format!("{}.{}", l.name, l.arch) == name_arch)
}

/// The repo index in force at each point of a replay of the timeline: the
/// original snapshot's until a repo-file selection, then one rebuilt from
/// the versions selected so far. The projection, the repo exclusions the
/// controls read and the operator's explicit package includes all walk the
/// timeline through it, so each repo op is read under the index it was made
/// under and the three cannot disagree.
struct ReplayRepoIndex<'a> {
    base: &'a RepoIndex,
    original: &'a InspectionSnapshot,
    /// The RPM section with the repo file selections so far applied, and
    /// the index built from it, once there is a selection.
    selected: Option<(Option<inspectah_core::types::rpm::RpmSection>, RepoIndex)>,
}

impl<'a> ReplayRepoIndex<'a> {
    fn new(session: &'a RefineSession) -> Self {
        Self {
            base: &session.base_repo_index,
            original: &session.original,
            selected: None,
        }
    }

    /// The index after the ops observed so far.
    fn current(&self) -> &RepoIndex {
        self.selected.as_ref().map_or(self.base, |(_, index)| index)
    }

    /// Advance past `op`: a repo-file selection rebuilds the index from the
    /// selected versions; every other op leaves it as it is.
    fn observe(&mut self, op: &RefinementOp) {
        let RefinementOp::SelectVariant {
            item_id: ItemId::RepoFile { path },
            target,
            ..
        } = op
        else {
            return;
        };
        let mut rpm = match self.selected.take() {
            Some((rpm, _)) => rpm,
            None => self.original.rpm.clone(),
        };
        if let Some(rpm) = rpm.as_mut() {
            variant_ops::select_repo_file(rpm, path, target);
        }
        let index = RepoIndex::of_rpm(rpm.as_ref());
        self.selected = Some((rpm, index));
    }
}

/// What an op the session applied reports besides the new view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpOutcome {
    /// The `warn` rows a repo cascade or a group switch would have
    /// included and left unchanged, because a cascade never acknowledges
    /// (spec § 9.1, decision 33). Empty for every other op.
    pub left_unchanged: Vec<ItemId>,
}

impl RefineSession {
    pub fn new(snapshot: InspectionSnapshot) -> Self {
        let repo_index = RepoIndex::build(&snapshot);
        let base_repo_index = RepoIndex::build(&snapshot);

        // Refine decides no default on any snapshot (spec § 4.2): the
        // scan's and the aggregate command's default passes wrote every
        // one, so a session opens on what the snapshot says.

        // Detect aggregate mode from snapshot metadata.
        let refine_mode = if let Some(ref aggregate_meta) = snapshot.aggregate_meta {
            let zones_active = aggregate_meta.host_count >= 3;
            let mut zones = HashMap::new();

            // Classify multi-variant config paths by most-divergent variant.
            // When a path has 2+ variants (e.g., 3 hosts have version A, 2 have
            // version B), the path-level zone should reflect the divergence, not
            // hide it. We classify each variant individually and take the min
            // (Divergent < NearConsensus < Consensus).
            if let Some(ref cfg) = snapshot.config {
                let mut path_zones: HashMap<&str, PrevalenceZone> = HashMap::new();
                for entry in &cfg.files {
                    if let Some(ref prevalence) = entry.aggregate {
                        let variant_zone = classify_zone(prevalence);
                        path_zones
                            .entry(entry.path.as_str())
                            .and_modify(|current| {
                                *current = (*current).min(variant_zone);
                            })
                            .or_insert(variant_zone);
                    }
                }
                for (path, zone) in &path_zones {
                    zones.insert(
                        ItemId::Config {
                            path: path.to_string(),
                        },
                        *zone,
                    );
                }
            }

            // Populate zone map from packages.
            if let Some(ref rpm) = snapshot.rpm {
                for entry in &rpm.packages_added {
                    if let Some(ref prevalence) = entry.aggregate {
                        let zone = classify_zone(prevalence);
                        let item_id = ItemId::Package {
                            name: entry.name.clone(),
                            arch: entry.arch.clone(),
                        };
                        zones.insert(item_id, zone);
                    }
                }
            }

            // Zone classification for drop-ins (services section).
            if let Some(ref svc) = snapshot.units {
                let mut dropin_sum: HashMap<&str, (i32, i32)> = HashMap::new();
                for entry in &svc.drop_ins {
                    if let Some(ref prevalence) = entry.aggregate {
                        dropin_sum
                            .entry(entry.path.as_str())
                            .and_modify(|(sum, _)| {
                                *sum += prevalence.count;
                            })
                            .or_insert((prevalence.count, prevalence.total));
                    }
                }
                for (path, (count, total)) in &dropin_sum {
                    let item_prev = inspectah_core::types::aggregate::AggregatePrevalence {
                        count: *count,
                        total: *total,
                        hosts: vec![],
                        ..Default::default()
                    };
                    zones.insert(
                        ItemId::DropIn {
                            path: path.to_string(),
                        },
                        classify_zone(&item_prev),
                    );
                }
            }

            // Zone classification for quadlets (containers section).
            if let Some(ref containers) = snapshot.containers {
                let mut quadlet_sum: HashMap<&str, (i32, i32)> = HashMap::new();
                for entry in &containers.quadlet_units {
                    if let Some(ref prevalence) = entry.aggregate {
                        quadlet_sum
                            .entry(entry.path.as_str())
                            .and_modify(|(sum, _)| {
                                *sum += prevalence.count;
                            })
                            .or_insert((prevalence.count, prevalence.total));
                    }
                }
                for (path, (count, total)) in &quadlet_sum {
                    let item_prev = inspectah_core::types::aggregate::AggregatePrevalence {
                        count: *count,
                        total: *total,
                        hosts: vec![],
                        ..Default::default()
                    };
                    zones.insert(
                        ItemId::Quadlet {
                            path: path.to_string(),
                        },
                        classify_zone(&item_prev),
                    );
                }
            }

            RefineMode::Aggregate(AggregateContext {
                aggregate_meta: aggregate_meta.clone(),
                zones,
                total_hosts: aggregate_meta.host_count,
                zones_active,
                repo_conflicts: snapshot.rpm_repo_conflicts.clone(),
            })
        } else {
            RefineMode::SingleHost
        };

        // Aggregate prevalence narrowing is handled in the aggregate merge layer
        // (merge.rs). Items below full prevalence arrive with include=false
        // already set before the session sees them.

        let mut session = Self {
            original: snapshot,
            repo_index,
            repo_index_selections: BTreeMap::new(),
            base_repo_index,
            refine_mode,
            timeline: Vec::new(),
            cursor: 0,
            cached_view: None,
            cached_render_context: None,
            cached_decisions: None,
            generation: 0,
            viewed: HashSet::new(),
            tarball_path: None,
            upload_dir: None,
            upload_dir_canon: None,
            prior_cache: HashMap::new(),
            rescan_warnings: Vec::new(),
            settled_uploads: BTreeSet::new(),
            durability_degraded: false,
            autosave_state: crate::autosave::AutosaveState::None,
            unsaved_change: false,
            repo_parses: RepoParses::new(),
        };
        session.recompute_view();
        session
    }

    /// Create a session from a snapshot with a known tarball path.
    /// Enables auto-save: a session sidecar file is written after every
    /// cursor-changing mutation (apply, undo, redo).
    pub fn new_with_tarball(snapshot: InspectionSnapshot, tarball: PathBuf) -> Self {
        let mut session = Self::new(snapshot);
        session.tarball_path = Some(tarball);
        session
    }

    /// Persist current session state to the sidecar file, and record the
    /// outcome in the save state (autosave spec § 2.3).
    ///
    /// No-op when `tarball_path` is `None`. Once a permanent I/O error has
    /// degraded durability, the save is skipped: the recorded failure
    /// stands and the change is marked unsaved. A transient failure is
    /// recorded as retrying, and the next change tries again.
    fn try_autosave(&mut self) {
        let Some(tarball) = self.tarball_path.clone() else {
            return;
        };
        if self.durability_degraded {
            self.unsaved_change = true;
            return;
        }

        let tarball_hash = match crate::autosave::compute_tarball_hash(&tarball) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("autosave: failed to hash tarball: {e}");
                self.record_save_failure(
                    &tarball,
                    format!("could not read the tarball {}: {e}", tarball.display()),
                    true,
                );
                return;
            }
        };

        let state = crate::autosave::SessionState {
            schema_version: 3,
            tarball_path: tarball.clone(),
            tarball_hash,
            timeline: self.timeline.clone(),
            cursor: self.cursor,
            saved_at: {
                let dur = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                format!("{}s", dur.as_secs())
            },
        };

        match crate::autosave::save_session(&state, &tarball) {
            Ok(()) => {
                self.autosave_state = crate::autosave::AutosaveState::Saved;
                self.unsaved_change = false;
            }
            Err(e) => {
                let is_permanent = crate::autosave::is_permanent(&e);
                if is_permanent {
                    eprintln!("autosave: permanently degraded ({e})");
                    self.durability_degraded = true;
                } else {
                    eprintln!("autosave: transient failure ({e})");
                }
                self.record_save_failure(&tarball, e.to_string(), !is_permanent);
            }
        }
    }

    /// Record a failed write: the save state names the sidecar and the
    /// error, and the change it was saving is unsaved.
    fn record_save_failure(&mut self, tarball: &Path, error: String, retrying: bool) {
        self.autosave_state = crate::autosave::AutosaveState::Failed {
            path: crate::autosave::session_file_path(tarball)
                .display()
                .to_string(),
            error,
            retrying,
        };
        self.unsaved_change = true;
    }

    /// The outcome of the last save attempt, or of the launch probe while
    /// no write has run (autosave spec § 2.3).
    pub fn autosave_state(&self) -> &crate::autosave::AutosaveState {
        &self.autosave_state
    }

    /// Whether a change is missing from the session file: its write failed
    /// or was skipped, and no write has succeeded since.
    pub fn has_unsaved_change(&self) -> bool {
        self.unsaved_change
    }

    /// Record a failed launch probe (autosave spec § 2.2). Applies only
    /// while no write has run (`None`), so a probe never overwrites a real
    /// write's outcome. It does not degrade durability: the first change
    /// still attempts a real write, and its outcome replaces this one.
    pub fn record_probe_failure(&mut self, error: &std::io::Error) {
        if self.autosave_state != crate::autosave::AutosaveState::None {
            return;
        }
        let Some(tarball) = self.tarball_path.as_deref() else {
            return;
        };
        self.autosave_state = crate::autosave::AutosaveState::Failed {
            path: crate::autosave::session_file_path(tarball)
                .display()
                .to_string(),
            error: error.to_string(),
            retrying: !crate::autosave::is_permanent(error),
        };
    }

    /// Attempt to resume a previous refine session from the sidecar file
    /// next to the given tarball.
    ///
    /// Returns `Ok(None)` if no session file exists. Returns an error if
    /// the session file is corrupt, the tarball has been modified since the
    /// session was saved (stale), or the tarball cannot be loaded.
    ///
    /// On success, the returned session has all saved ops restored with the
    /// full redo tail preserved, and auto-save enabled.
    pub fn resume_from(tarball: &Path) -> Result<Option<Self>, RefineError> {
        let saved = match crate::autosave::load_session(tarball) {
            Ok(Some(s)) => s,
            Ok(None) => return Ok(None),
            Err(e) => {
                return Err(RefineError::SnapshotLoad(format!(
                    "failed to load session file: {e}"
                )));
            }
        };

        // Stale tarball detection: reject resume if the tarball has changed
        // since the session was saved.
        let current_hash = crate::autosave::compute_tarball_hash(tarball)
            .map_err(|e| RefineError::SnapshotLoad(format!("hash computation failed: {e}")))?;
        if current_hash != saved.tarball_hash {
            return Err(RefineError::StaleTarball {
                saved_hash: saved.tarball_hash.as_str().to_string(),
                current_hash: current_hash.as_str().to_string(),
            });
        }

        // Load a fresh session from the tarball (extract, validate, normalize).
        let fresh = crate::tarball::from_tarball(tarball)?;
        let snapshot = fresh.snapshot().clone();

        // Reconstruct with tarball path for auto-save
        let mut session = Self::new_with_tarball(snapshot, tarball.to_path_buf());

        // Direct restore: set timeline and cursor atomically, skip per-op validation.
        // Safe because: (a) ops were validated on original apply, (b) tarball
        // hash match guarantees identical snapshot baseline. This preserves
        // the full redo tail because we bypass apply() which truncates.
        // v3 autosave stores Vec<TimelineEntry> directly; v2 files are
        // migrated to v3 on load (see autosave::load_session).
        session.timeline = saved.timeline;
        session.cursor = saved.cursor.min(session.timeline.len()); // clamp to valid range
        // Replay stops at the first entry now refused, and names it
        // (spec § 9.1), the redo tail's included.
        session.refuse_replay()?;
        // Re-mark what an earlier run staged before the view is built: an
        // include an upload settled holds only while that upload verifies
        // (`settled_uploads`), and an unscanned directory verifies
        // nothing. A directory that was never created is left uncreated.
        let upload_dir = session.upload_dir_path()?;
        if std::fs::symlink_metadata(&upload_dir).is_ok() {
            session.ensure_upload_dir()?;
        }
        session.cached_view = None;
        session.cached_render_context = None;
        session.cached_decisions = None;
        session.recompute_view();

        // Restore skipped per-op validation, so an edited session file can
        // carry an op the op check would refuse. The projection it gives
        // must pass machine-state validation, or the session file is
        // refused as a stale tarball hash is.
        let projected = session.snapshot_projected();
        inspectah_core::machine_state::validate(&projected)
            .map_err(|e| RefineError::SnapshotLoad(e.to_string()))?;
        // The lock check after the replay (spec § 9.1).
        check_locks(&projected).map_err(RefineError::LocksContradicted)?;

        // Single autosave to confirm restored state. Its outcome is the
        // save state; a failure here leaves nothing unsaved, because the
        // file still holds the session just resumed.
        session.try_autosave();
        session.unsaved_change = false;

        Ok(Some(session))
    }

    /// Replays the restored timeline, the redo tail's included, and stops
    /// at the first entry the session now refuses (spec § 9.1), counted
    /// from one: an op on a locked row, an op that needed the `warn`
    /// acknowledgement it does not carry, or a batch whose op
    /// [`Self::check_batch_op`] refuses. Each entry is judged against the
    /// projection of the entries before it.
    fn refuse_replay(&mut self) -> Result<(), RefineError> {
        let cursor = self.cursor;
        let mut refused = Ok(());
        for i in 0..self.timeline.len() {
            self.cursor = i;
            self.refresh_repo_index();
            let checked = match &self.timeline[i] {
                TimelineEntry::Op(op) => match locked_target(&self.original, op) {
                    Some(item_id) => Err(RefineError::RowLocked(item_id.clone())),
                    None => self.check_acknowledgement(op),
                },
                TimelineEntry::Batch { ops } => {
                    ops.iter().try_for_each(|op| self.check_batch_op(op))
                }
                TimelineEntry::View(_) => Ok(()),
            };
            if let Err(cause) = checked {
                refused = Err(RefineError::ReplayRefused {
                    entry: i + 1,
                    cause: Box::new(cause),
                });
                break;
            }
        }
        self.cursor = cursor;
        self.refresh_repo_index();
        refused
    }

    /// Enable auto-save for an existing session by setting the tarball path.
    /// Called by the CLI after `from_tarball()` to wire up persistence.
    pub fn set_tarball_path(&mut self, path: PathBuf) {
        self.tarball_path = Some(path);
    }

    /// Set the upload directory for user-uploaded RPMs.
    pub fn set_upload_dir(&mut self, path: PathBuf) {
        self.upload_dir = Some(path);
    }

    /// Return the upload directory, preparing it on first use.
    /// Derives the path from `tarball_path` when `upload_dir` is not
    /// explicitly set: `<tarball_stem>-uploads/`.
    ///
    /// The first call creates the directory with mode 0700 or, when it
    /// already exists, proves it is ours (see [`prepare_upload_dir`]),
    /// sweeps the part files a previous process died holding, re-marks the
    /// staged files an earlier session left there (see
    /// [`RefineSession::rescan_upload_dir`]), and keeps the canonical path
    /// on the session. Later calls return the path without touching the
    /// filesystem, so a running server never sweeps while a request holds
    /// a part file.
    ///
    /// The second return value is what the rescan skipped, which is the
    /// same list on every call: a caller that did not trigger the rescan
    /// is told what it found rather than an empty list.
    pub fn ensure_upload_dir(&mut self) -> Result<(&Path, &[String]), RefineError> {
        if self.upload_dir_canon.is_none() {
            let dir = self.upload_dir_path()?;
            let canon = prepare_upload_dir(&dir)?;
            sweep_part_files(&canon)?;
            // Before the rescan, which records staged paths and needs the
            // session to already know where staged files live.
            self.upload_dir = Some(dir.clone());
            self.upload_dir_canon = Some(canon.clone());
            self.rescan_warnings = self.rescan_upload_dir(&canon, &dir)?;
        }
        Ok((self.upload_dir.as_ref().unwrap(), &self.rescan_warnings))
    }

    /// The upload directory's path, prepared or not: `upload_dir` when it
    /// was set, else `<tarball_stem>-uploads/` beside the tarball.
    fn upload_dir_path(&self) -> Result<PathBuf, RefineError> {
        if let Some(dir) = &self.upload_dir {
            return Ok(dir.clone());
        }
        let mut dir = self.tarball_path.clone().ok_or_else(|| {
            RefineError::TarballError("cannot derive upload dir: no tarball path set".into())
        })?;
        dir.set_extension(""); // strip .gz
        dir.set_extension(""); // strip .tar
        Ok(PathBuf::from(format!("{}-uploads", dir.display())))
    }

    /// Re-mark the staged files an earlier session left in the upload
    /// directory, and report what was skipped.
    ///
    /// A session is in-memory: `uploaded` and `cache_path` live on the
    /// snapshot, but the files outlive the process that staged them, so a
    /// resumed session over the same tarball starts with a directory full
    /// of uploads no package points at. This runs steps 2 and 4 of the
    /// upload lifecycle on each of them -- the match, then the record --
    /// and never step 3: the files are already in place and nothing here
    /// renames, copies, or deletes one.
    ///
    /// A file some package's `cache_path` already names is left as it is,
    /// matcher untouched: `uploaded` and `cache_path` deserialize with the
    /// snapshot, so a resumed session can arrive already knowing who a
    /// staged file belongs to, and that is a better answer than a guess
    /// from the filename.
    ///
    /// Entries are taken in filename order, so two files matching one
    /// package resolve the same way on every resume: the later one is
    /// marked and the earlier stays staged with a warning. An entry that
    /// is not a regular file, or whose name the staged-name allowlist
    /// rejects, is skipped with a warning naming it; a regular file whose
    /// name no package matches is left staged and warned about by nothing,
    /// because the operator may be about to upload the package it belongs
    /// to.
    ///
    /// The part files of a process that died mid-transfer are gone by the
    /// time this runs -- `ensure_upload_dir` sweeps before it rescans --
    /// so they are removed rather than reported. One that survives the
    /// sweep is a directory or a symlink, and the allowlist is what
    /// rejects it -- the leading dot and the `.part` suffix both fail
    /// before the regular-file check is reached, so the warning names the
    /// suffix.
    ///
    /// Entries are listed and proved through `canon`, and recorded as
    /// `staged_dir.join(name)`, which is the spelling the upload handler
    /// records: one session holding two spellings of one directory is
    /// what [`RefineSession::packages_staged_in`] exists to survive, and
    /// not creating the condition is cheaper than surviving it.
    ///
    /// One cache invalidation for the whole pass, not one per file: each
    /// is a full `recompute_view`, which re-proves every staged upload by
    /// opening it, so N matched files cost N passes over N files under
    /// the session lock. A resume is also one state change from the
    /// client's side, so one generation bump is the honest count.
    fn rescan_upload_dir(
        &mut self,
        canon: &Path,
        staged_dir: &Path,
    ) -> Result<Vec<String>, RefineError> {
        let read_err = |e: std::io::Error| {
            RefineError::TarballError(format!("read upload dir {}: {e}", canon.display()))
        };
        // A `BTreeSet` rather than a sorted `Vec`: filename order is a
        // correctness property here -- which of two files matching one
        // package ends up marked -- and `read_dir` order is the
        // filesystem's business. A `names.sort()` call can be deleted
        // and, on a filesystem whose listing is hashed rather than
        // ordered by creation, no test can tell. Iteration order that
        // comes from the container's type cannot be deleted.
        let mut names: BTreeSet<String> = BTreeSet::new();
        for entry in std::fs::read_dir(canon).map_err(read_err)? {
            let entry = entry.map_err(read_err)?;
            match entry.file_name().into_string() {
                Ok(name) => {
                    names.insert(name);
                }
                // A non-UTF-8 name cannot pass the allowlist, and naming
                // it in a warning means lossy-converting it, which would
                // print a name no `rm` would take.
                Err(_) => continue,
            }
        }

        // The snapshot's own claims come first: they are about what
        // arrived, not about what the listing below found, and the
        // per-entry warnings after them stay in filename order.
        let (spoken_for, mut warnings) = self.packages_staged_in(canon);
        let mut marked = 0usize;
        let mut claimed: HashMap<(String, String), String> = HashMap::new();
        for name in names {
            let mut skip = |why: String| {
                warnings.push(format!("skipped {name} in the upload directory: {why}"))
            };
            if let Err(e) = inspectah_core::rpm_filename::validate_staged_name(&name) {
                skip(e.to_string());
                continue;
            }
            match std::fs::symlink_metadata(canon.join(&name)) {
                Ok(md) if md.file_type().is_file() => {}
                Ok(_) => {
                    skip("not a regular file".into());
                    continue;
                }
                Err(e) => {
                    skip(e.to_string());
                    continue;
                }
            }
            // A file a package already points at is already decided, and a
            // resume re-derives nothing the snapshot carries: the matcher
            // would hand it to whichever package its name parses to, which
            // need not be the one the operator staged it for.
            let owner = match spoken_for.get(&name) {
                Some(owner) => owner.clone(),
                None => {
                    let identity = match read_staged_identity(&canon.join(&name)) {
                        Ok(identity) => identity,
                        Err(why) => {
                            skip(why);
                            continue;
                        }
                    };
                    let matched = match self.match_uploaded_rpm(&name, &identity) {
                        Ok(Some(matched)) => matched,
                        Ok(None) => continue,
                        Err(contradiction) => {
                            skip(contradiction.to_string());
                            continue;
                        }
                    };
                    self.record_uploaded(
                        &matched.name,
                        &matched.arch,
                        staged_dir.join(&name),
                        matched.uploaded_version,
                    );
                    marked += 1;
                    (matched.name, matched.arch)
                }
            };
            if let Some(earlier) = claimed.insert(owner.clone(), name.clone()) {
                let owner = canonical_package_id(&owner.0, &owner.1);
                warnings.push(format!(
                    "{earlier} in the upload directory also matches {owner}, \
                     which {name} now holds; it stays staged and unmarked"
                ));
            }
        }
        if marked > 0 {
            self.invalidate_caches();
        }
        Ok(warnings)
    }

    /// The packages that already claim a file directly in `canon`, by
    /// that file's basename, and a warning for every basename two of
    /// them claim.
    ///
    /// The parent is resolved rather than compared as text: `cache_path`
    /// is recorded with whatever spelling of the upload directory the
    /// session was given, which on a path through a symlinked parent is
    /// not the canonical one. Comparing the two as strings loses the
    /// claim, and the rescan then re-assigns the file by filename.
    ///
    /// `uploaded` is required, not just `cache_path`. The pair
    /// deserializes from the scan, so a snapshot can name a path in this
    /// directory without claiming to have staged it; honouring that would
    /// let a crafted entry take a basename out of the rescan's reach, and
    /// the rescan's skip is silent -- no row, no warning, the real owner
    /// simply showing no upload.
    ///
    /// Two packages claiming one basename is not resolvable here: moving
    /// a staged file is not the rescan's job. Left alone it surfaces at
    /// the export, where both verify against the same file and the second
    /// `create_new` fails the whole export by path rather than by cause,
    /// which is the lateness the staging-time 409 exists to avoid. So it
    /// is named here instead.
    fn packages_staged_in(&self, canon: &Path) -> (HashMap<String, (String, String)>, Vec<String>) {
        let mut out: HashMap<String, (String, String)> = HashMap::new();
        let mut warnings = Vec::new();
        let Some(rpm) = self.original.rpm.as_ref() else {
            return (out, warnings);
        };
        for pkg in &rpm.packages_added {
            if !pkg.uploaded {
                continue;
            }
            let Some(cache_path) = pkg.cache_path.as_deref().map(Path::new) else {
                continue;
            };
            let Some(basename) = cache_path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let parent = cache_path.parent().and_then(|p| p.canonicalize().ok());
            if parent.as_deref() != Some(canon) {
                continue;
            }
            let owner = (pkg.name.clone(), pkg.arch.clone());
            if let Some(first) = out.insert(basename.to_string(), owner) {
                let first = canonical_package_id(&first.0, &first.1);
                let canonical = canonical_package_id(&pkg.name, &pkg.arch);
                warnings.push(format!(
                    "{basename} in the upload directory is claimed by both {first} \
                     and {canonical}; the export cannot write it for both"
                ));
            }
        }
        (out, warnings)
    }

    /// The canonicalized upload directory, once `ensure_upload_dir` has
    /// prepared it. Export and removal confine themselves to this path.
    pub fn upload_dir_canon(&self) -> Option<&Path> {
        self.upload_dir_canon.as_deref()
    }

    /// Returns the source tarball path, if set.
    pub fn source_tarball_path(&self) -> Option<&Path> {
        self.tarball_path.as_deref()
    }

    /// Find the package that takes an upload whose header is `identity`.
    ///
    /// The header decides (Mark Russell, 2026-12-20). The filename only
    /// chooses which package to check: when it names one that takes an
    /// upload, the header's name and arch must be that package's, or the
    /// upload is a [`HeaderContradiction`]. When it names none, the
    /// package with the header's `name.arch` is the match, and with no
    /// such package the upload matches nothing. A noarch build never
    /// matches an arch-specific package. The version is the header's.
    ///
    /// Mutates nothing: the caller places the file and then records the
    /// result with [`RefineSession::set_uploaded`], so a match that is never
    /// placed leaves the session exactly as it was.
    pub fn match_uploaded_rpm(
        &self,
        filename: &str,
        identity: &RpmIdentity,
    ) -> Result<Option<UploadMatch>, HeaderContradiction> {
        // Match against the projection, not the scan: a repo-enabling
        // package whose serving repo this export no longer carries is
        // demoted there, and its FIXME asks for exactly this upload. A
        // package takes an upload when its route is not an install by name.
        let projected = self.snapshot_projected();
        let Some(rpm) = projected.rpm.as_ref() else {
            return Ok(None);
        };
        // The route before this upload: none is proved yet.
        let repos = InstallRepos::of(&projected, &VerifiedUploads::new());
        let targets: Vec<&PackageEntry> = rpm
            .packages_added
            .iter()
            .filter(|pkg| route_for(rpm, &repos, pkg) != PackageRoute::ByName)
            .collect();

        let header_names =
            |pkg: &PackageEntry| pkg.name == identity.name() && pkg.arch == identity.arch();
        let pkg = match filename_target(&targets, filename) {
            Some(pkg) if header_names(pkg) => pkg,
            Some(pkg) => {
                return Err(HeaderContradiction {
                    named: canonical_package_id(&pkg.name, &pkg.arch),
                    found: identity.to_string(),
                });
            }
            None => match targets.iter().copied().find(|pkg| header_names(pkg)) {
                Some(pkg) => pkg,
                None => return Ok(None),
            },
        };

        let uploaded_version = uploaded_version_of(pkg, identity);
        Ok(Some(UploadMatch {
            name: pkg.name.clone(),
            arch: pkg.arch.clone(),
            match_kind: if uploaded_version.is_some() {
                UploadMatchKind::VersionDiffers
            } else {
                UploadMatchKind::Exact
            },
            host_version: scanned_evr(&pkg.epoch, &pkg.version, &pkg.release),
            uploaded_version,
        }))
    }

    /// Record a staged upload against the package `match_uploaded_rpm`
    /// named.
    ///
    /// In-memory only, and called after the rename has already put the file
    /// in place, so the session never reports `uploaded` for a file that is
    /// not there. When the entry was `repoless_cached` from the host's dnf
    /// cache and not yet `uploaded`, the cache state the upload displaces is
    /// kept in `prior_cache` for removal to restore.
    pub fn set_uploaded(
        &mut self,
        name: &str,
        arch: &str,
        staged_path: PathBuf,
        uploaded_version: Option<String>,
    ) {
        self.record_uploaded(name, arch, staged_path, uploaded_version);
        self.invalidate_caches();
    }

    /// The mutation half of [`RefineSession::set_uploaded`], without the
    /// invalidation.
    ///
    /// Split out for the rescan, which records a whole directory in one
    /// pass and pays for a `recompute_view` once at the end rather than
    /// once per file. Every other caller wants `set_uploaded`: leaving
    /// the caches stale is only safe while nothing between the calls can
    /// read the view, which inside one pass of `rescan_upload_dir` is a
    /// property of a function short enough to read whole.
    fn record_uploaded(
        &mut self,
        name: &str,
        arch: &str,
        staged_path: PathBuf,
        uploaded_version: Option<String>,
    ) {
        let prior_cache = &mut self.prior_cache;
        if let Some(rpm) = self.original.rpm.as_mut() {
            for pkg in &mut rpm.packages_added {
                if pkg.name != name || pkg.arch != arch {
                    continue;
                }
                if pkg.repoless_cached && !pkg.uploaded {
                    prior_cache.insert(
                        (name.to_string(), arch.to_string()),
                        PriorCache {
                            repoless_cached: pkg.repoless_cached,
                            cache_path: pkg.cache_path.clone(),
                            uploaded_version: pkg.uploaded_version.clone(),
                        },
                    );
                }
                pkg.uploaded = true;
                pkg.repoless_cached = true;
                pkg.cache_path = Some(staged_path.to_string_lossy().into_owned());
                pkg.uploaded_version = uploaded_version;
                break;
            }
        }
    }

    /// The dnf-cache state an upload for the package `name` for `arch`
    /// displaced, if any.
    pub fn prior_cache(&self, name: &str, arch: &str) -> Option<&PriorCache> {
        self.prior_cache.get(&(name.to_string(), arch.to_string()))
    }

    /// Invalidate cached views after a mutation.
    fn invalidate_caches(&mut self) {
        self.cached_view = None;
        self.cached_render_context = None;
        self.cached_decisions = None;
        self.generation += 1;
        self.recompute_view();
    }

    /// Resolve a `cache_path` to the staged file it names inside this
    /// session's upload directory, or refuse it.
    ///
    /// `cache_path` is a snapshot field: it is `#[serde(default)]` and
    /// arrives from the scanned host, so it can name any file the
    /// operator can unlink. Nothing may be deleted on its say-so. A path
    /// resolves only when its basename passes the staged-name allowlist
    /// and its parent resolves to the prepared upload directory, and the
    /// path returned is `<upload_dir_canon>/<basename>` rather than
    /// `cache_path` itself, so the caller unlinks the proved path and not
    /// the given one.
    ///
    /// `Ok(None)` means there is nothing there to remove, which is not an
    /// error. `Err` means a confinement check failed, which the caller
    /// must not treat as nothing to do.
    pub fn resolve_staged_file(&self, cache_path: &Path) -> Result<Option<PathBuf>, RefineError> {
        use crate::types::{StagedFileRefusal, StagedFileRefusalReason as Reason};
        use inspectah_core::rpm_filename::StagedName;

        let refuse = |reason, basename: Option<&StagedName>, detail: String| {
            Err(RefineError::StagedFileRefused(StagedFileRefusal::new(
                reason,
                basename.cloned(),
                detail,
            )))
        };
        let raw_name = cache_path.file_name().and_then(|n| n.to_str());
        let named = raw_name.and_then(|n| StagedName::parse(n).ok());
        let Some(canon) = self.upload_dir_canon.as_deref() else {
            return refuse(
                Reason::NoUploadDir,
                named.as_ref(),
                "no upload directory has been prepared".into(),
            );
        };
        let Some(raw_name) = raw_name else {
            return refuse(Reason::NoFileName, None, "its path names no file".into());
        };
        let basename = match StagedName::parse(raw_name) {
            Ok(name) => name,
            Err(e) => return refuse(Reason::InvalidName, None, format!("{e}")),
        };
        let resolved_parent = cache_path
            .parent()
            .and_then(|parent| parent.canonicalize().ok());
        if resolved_parent.as_deref() != Some(canon) {
            return refuse(
                Reason::OutsideUploadDir,
                Some(&basename),
                format!("{} is not in {}", basename.as_str(), canon.display()),
            );
        }

        let target = canon.join(basename.as_str());
        match std::fs::symlink_metadata(&target) {
            Ok(md) if md.file_type().is_file() => Ok(Some(target)),
            Ok(_) => refuse(
                Reason::NotRegularFile,
                Some(&basename),
                format!("{} is not a regular file", basename.as_str()),
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            // The check could not complete, which is a server fault rather
            // than a verdict on the snapshot: it stays a flat 500.
            Err(e) => Err(RefineError::TarballError(format!(
                "refusing to remove a staged file: {}: {e}",
                basename.as_str()
            ))),
        }
    }

    /// Reverse the effect of `set_uploaded` for a given `name.arch`.
    ///
    /// Deletes the staged RPM file, hands `(repoless_cached, cache_path,
    /// uploaded_version)` back to whatever the upload displaced, and
    /// invalidates cached views so subsequent renders and exports reflect
    /// the removal. The precondition is `uploaded`, not `repoless_cached`:
    /// a package the collector found in the host's dnf cache was never
    /// staged here, and its `cache_path` is a host path this has no
    /// business unlinking, so that case is
    /// [`RemovalOutcome::CachedOnly`] and nothing changes.
    ///
    /// `Err` means the recorded path failed
    /// [`RefineSession::resolve_staged_file`], and the session is exactly
    /// as it was.
    pub fn unmark_uploaded_rpm(
        &mut self,
        name: &str,
        arch: &str,
    ) -> Result<RemovalOutcome, RefineError> {
        let staged = {
            let Some(rpm) = self.original.rpm.as_ref() else {
                return Ok(RemovalOutcome::NotFound);
            };
            let Some(pkg) = rpm
                .packages_added
                .iter()
                .find(|pkg| pkg.name == name && pkg.arch == arch)
            else {
                return Ok(RemovalOutcome::NotFound);
            };
            if !pkg.uploaded {
                return Ok(if pkg.repoless_cached {
                    RemovalOutcome::CachedOnly
                } else {
                    RemovalOutcome::NotFound
                });
            }
            pkg.cache_path.clone()
        };

        // Confine before unlinking, and before the entry is cleared: a
        // refusal leaves the session exactly as it was.
        if let Some(cache_path) = staged
            && let Some(target) = self.resolve_staged_file(Path::new(&cache_path))?
        {
            std::fs::remove_file(&target).map_err(|e| {
                RefineError::TarballError(format!("remove staged file {}: {e}", target.display()))
            })?;
        }

        // Taken, not read: the displacement is over, and a second removal
        // must not restore a cache path this one already handed back.
        let prior = self
            .prior_cache
            .remove(&(name.to_string(), arch.to_string()));
        if let Some(rpm) = self.original.rpm.as_mut() {
            for pkg in &mut rpm.packages_added {
                if pkg.name == name && pkg.arch == arch && pkg.uploaded {
                    // `set_uploaded` records `prior` only for an entry the
                    // host's dnf cache already supplied, so `None` here is
                    // a package that had no RPM before the upload and has
                    // none after it. Clearing `uploaded_version` is part
                    // of that: the row renders it, and the version of an
                    // upload that is gone is not a fact about anything.
                    let (repoless_cached, cache_path, uploaded_version) = match prior {
                        Some(prior) => (
                            prior.repoless_cached,
                            prior.cache_path,
                            prior.uploaded_version,
                        ),
                        None => (false, None, None),
                    };
                    pkg.repoless_cached = repoless_cached;
                    pkg.cache_path = cache_path;
                    pkg.uploaded_version = uploaded_version;
                    pkg.uploaded = false;
                    break;
                }
            }
        }
        self.invalidate_caches();

        Ok(RemovalOutcome::Removed)
    }

    pub fn repo_index(&self) -> &RepoIndex {
        &self.repo_index
    }

    /// Whether the session is a fleet's, which can put a row at `warn`
    /// (`Disposition::level`).
    fn is_fleet(&self) -> bool {
        matches!(self.refine_mode, RefineMode::Aggregate(_))
    }

    /// Returns the aggregate context if this session was created from an aggregate snapshot.
    /// Returns `None` for single-host snapshots.
    pub fn aggregate_context(&self) -> Option<&AggregateContext> {
        match &self.refine_mode {
            RefineMode::Aggregate(ctx) => Some(ctx),
            RefineMode::SingleHost => None,
        }
    }

    pub fn view(&self) -> &RefinedView {
        self.cached_view
            .as_ref()
            .expect("view is always computed after new() or mutation")
    }

    /// The effective-member counts for one repo section (§ 3.2), computed
    /// once per `recompute_view` pass. A section absent from the map has no
    /// effective member -- the zero `RepoEffective` default is exactly that
    /// case, whether because no package is attributed to it or because
    /// every attributed package is locked. `RepoGroupInfo`'s counts on both
    /// surfaces read this one accessor, so they never differ.
    pub fn repo_effective(&self, id: &RepoId) -> RepoEffective {
        self.view()
            .repo_effective
            .get(self.repo_index.repo_identity(id.as_str()))
            .copied()
            .unwrap_or_default()
    }

    /// Returns the render context computed alongside the view.
    /// Contains per-group rendering state derived from the session timeline.
    pub fn render_context(&self) -> &RenderContext {
        self.cached_render_context
            .as_ref()
            .expect("render context is always computed after new() or mutation")
    }

    /// Apply one op, as [`Self::apply_with_outcome`] does, without its
    /// report.
    pub fn apply(&mut self, op: RefinementOp) -> Result<(), RefineError> {
        self.apply_with_outcome(op).map(|_| ())
    }

    /// Apply one op and record it, or refuse it and record nothing. The
    /// outcome lists the `warn` rows a repo cascade or a group switch left
    /// unchanged.
    pub fn apply_with_outcome(&mut self, op: RefinementOp) -> Result<OpOutcome, RefineError> {
        // The checks read the settlement, so read it from disk now. When
        // it changed, the view is recomputed once, not twice: by the op's
        // own recompute when the op is recorded, or below when it is
        // refused or changes nothing. Until then the checks read the
        // projection, which reads `settled_uploads` itself. The one check
        // that reads the view is the repo no-op check (`repo_state`), so a
        // repo op gets the view recomputed first.
        let settled = settled_uploads(&self.original, self.upload_dir_canon.as_deref());
        let mut view_stale = settled != self.settled_uploads;
        self.settled_uploads = settled;
        if view_stale
            && matches!(
                op,
                RefinementOp::SetInclude {
                    item_id: ItemId::Repo { .. },
                    ..
                }
            )
        {
            self.invalidate_caches();
            view_stale = false;
        }
        match self.apply_checked(op) {
            Ok(Some(outcome)) => Ok(outcome),
            other => {
                if view_stale {
                    self.invalidate_caches();
                }
                other.map(Option::unwrap_or_default)
            }
        }
    }

    /// The body of [`Self::apply_with_outcome`], after the settlement is
    /// read: `Some` when the op was recorded and the view recomputed,
    /// `None` when it changes nothing.
    fn apply_checked(&mut self, op: RefinementOp) -> Result<Option<OpOutcome>, RefineError> {
        // A locked row offers no decision: every op on one is refused and
        // nothing is recorded (spec § 9.1). A locked row exists, so this
        // runs before the target checks, which may refuse a variant op
        // for another reason.
        if let Some(item_id) = locked_target(&self.original, &op) {
            return Err(RefineError::RowLocked(item_id.clone()));
        }

        // Validate target exists
        self.validate_target(&op)?;

        // Groups are refused, not silently no-opped, when the op would
        // change nothing: a 200 that records nothing reads as "the button
        // does nothing" to the client (item 1.9). This runs before the
        // generic idempotency shortcut below, which still silently no-ops
        // single items (§ 3.7).
        if let RefinementOp::SetInclude {
            item_id: ItemId::Group { name },
            include,
            ..
        } = &op
        {
            self.check_group_noop(name, *include)?;
        }

        // Repos are refused on the same § 3.7 rule, applied to the repo's
        // effective member set (§ 3.2, position 29): a history-reading
        // no-op check cannot tell whether an op changes a member, and a
        // control that derives its direction from the counts must never
        // have that direction refused.
        if let RefinementOp::SetInclude {
            item_id: ItemId::Repo { path: section_id },
            include,
            ..
        } = &op
        {
            self.check_repo_noop(section_id, *include)?;
        }

        // A machine-state row's decision is refused when it already holds
        // (§ 8 of the machine-state spec), before the shortcut below
        // silently accepts it: its control is a button whose direction
        // the client derives from `include`, so a 200 that records
        // nothing hides a stale view.
        if let RefinementOp::SetInclude {
            item_id: ItemId::Config { path },
            include,
            ..
        } = &op
        {
            self.check_machine_state_noop(path, *include)?;
        }

        // An op that starts a `warn` row shipping, or changes what an
        // included one ships, carries the acknowledgement (§ 9.1).
        self.check_settled_include(&op)?;
        self.check_acknowledgement(&op)?;

        // Check idempotency
        if self.is_op_noop(&op) {
            return Ok(None);
        }

        // A cascade that includes lists the `warn` rows it left, read
        // from the replay of the op against the state before it.
        let mut left_unchanged = Vec::new();
        if let RefinementOp::SetInclude {
            item_id: ItemId::Repo { .. } | ItemId::Group { .. },
            include: true,
            ..
        } = &op
        {
            self.project_ops_reporting(std::slice::from_ref(&op), &mut left_unchanged);
        }

        // Truncate redo history at cursor
        self.timeline.truncate(self.cursor);
        self.timeline.push(TimelineEntry::Op(op));
        self.cursor += 1;
        self.generation += 1;
        self.cached_view = None;
        self.cached_render_context = None;
        self.cached_decisions = None;
        self.recompute_view();
        self.try_autosave();
        Ok(Some(OpOutcome { left_unchanged }))
    }

    /// Apply a view-plane directive (e.g., ungroup a package group).
    /// View directives do not mutate the projected snapshot — they control
    /// how data is displayed. They share the timeline with refinement ops
    /// so undo/redo works uniformly.
    pub fn apply_directive(&mut self, directive: ViewDirective) -> Result<(), RefineError> {
        // Validate: group must exist in installed_groups
        match &directive {
            ViewDirective::UngroupGroup { group_name } => {
                let groups = self.installed_groups();
                if !groups.iter().any(|g| g.name == *group_name) {
                    return Err(RefineError::BadRequest(format!(
                        "unknown group: {group_name}"
                    )));
                }
            }
        }

        // Check idempotency — skip if an identical directive is already active
        if self.is_directive_noop(&directive) {
            return Ok(());
        }

        // Truncate redo history at cursor
        self.timeline.truncate(self.cursor);
        self.timeline.push(TimelineEntry::View(directive));
        self.cursor += 1;
        self.generation += 1;
        self.cached_view = None;
        self.cached_render_context = None;
        self.cached_decisions = None;
        self.recompute_view();
        self.try_autosave();
        Ok(())
    }

    /// Apply multiple refinement ops as a single undo/redo step. Only the
    /// server builds a batch, for "Exclude all", and it holds only
    /// `SetInclude { include: false }` on rows that are not locked (spec
    /// § 9.1). Each op goes through [`Self::check_batch_op`] first; one
    /// refused op refuses the batch whole, and nothing is recorded.
    ///
    /// A batch that leaves the projection unchanged is refused with
    /// `NoopTarget`, as a repo or group switch that changes nothing is: a
    /// 200 that records a step nothing moved would make the next Undo
    /// appear to do nothing. The batch is replayed, as `check_repo_noop`
    /// replays a repo op, so a batch that moves any row applies whole.
    pub fn apply_batch(&mut self, ops: Vec<RefinementOp>) -> Result<(), RefineError> {
        for op in &ops {
            self.check_batch_op(op)?;
        }

        if ops.is_empty() {
            return Ok(());
        }

        if self.project_snapshot() == self.project_ops(&ops) {
            return Err(RefineError::NoopTarget(format!(
                "all {} rows in the batch are already excluded",
                ops.len()
            )));
        }

        self.timeline.truncate(self.cursor);
        self.timeline.push(TimelineEntry::Batch { ops });
        self.cursor += 1;
        self.generation += 1;
        self.cached_view = None;
        self.cached_render_context = None;
        self.cached_decisions = None;
        self.recompute_view();
        self.try_autosave();
        Ok(())
    }

    /// The checks a batch puts each of its ops through, live and on
    /// replay: an exclusion, of a row that is not locked, that passes the
    /// target and acknowledgement checks a single op passes.
    fn check_batch_op(&self, op: &RefinementOp) -> Result<(), RefineError> {
        if !matches!(op, RefinementOp::SetInclude { include: false, .. }) {
            return Err(RefineError::BatchNotAccepted);
        }
        if let Some(item_id) = locked_target(&self.original, op) {
            return Err(RefineError::RowLocked(item_id.clone()));
        }
        self.validate_target(op)?;
        self.check_acknowledgement(op)
    }

    /// Refuses an op after which a `warn` row is included and ships
    /// something it did not before (its include, its selected variant or
    /// that variant's content changed), unless the op carries
    /// `acknowledged: true` (spec § 9.1, decision 33). An exclusion never
    /// needs it. A repo cascade or a group switch names no `warn` row
    /// itself, and includes none ([`cascade_leaves_warn`]).
    fn check_acknowledgement(&self, op: &RefinementOp) -> Result<(), RefineError> {
        let (item_id, acknowledged) = match op {
            RefinementOp::SetInclude { include: false, .. } => return Ok(()),
            RefinementOp::SetInclude {
                item_id,
                acknowledged,
                ..
            }
            | RefinementOp::SelectVariant {
                item_id,
                acknowledged,
                ..
            }
            | RefinementOp::EditVariant {
                item_id,
                acknowledged,
                ..
            }
            | RefinementOp::DiscardVariant {
                item_id,
                acknowledged,
                ..
            } => (item_id, *acknowledged),
            _ => return Ok(()),
        };
        let fleet = self.is_fleet();
        if acknowledged
            || !may_be_warn(&self.original, item_id, fleet)
            || self.upload_settles(item_id)
        {
            return Ok(());
        }
        let after = warn_shipment(&self.project_ops(std::slice::from_ref(op)), item_id, fleet);
        if after.is_some() && after != warn_shipment(&self.project_snapshot(), item_id, fleet) {
            return Err(RefineError::WarnUnacknowledged(item_id.clone()));
        }
        Ok(())
    }

    /// Refuses an unacknowledged include of an excluded package at `warn`
    /// whose upload does not settle the warning. The projection gives such
    /// an include no effect, so [`Self::check_acknowledgement`] passes it,
    /// and a replay must: it is how an upload-settled include reads once
    /// the upload is gone, and it ships nothing. A live op is still
    /// refused, or it would answer 200 and do nothing. With a settled
    /// upload the include is accepted and recorded unacknowledged, which
    /// is what tells it apart from an operator's confirmation.
    fn check_settled_include(&self, op: &RefinementOp) -> Result<(), RefineError> {
        let RefinementOp::SetInclude {
            item_id: item_id @ ItemId::Package { name, arch },
            include: true,
            acknowledged: false,
        } = op
        else {
            return Ok(());
        };
        let fleet = self.is_fleet();
        let projected = self.project_snapshot();
        let left = projected.rpm.as_ref().is_some_and(|rpm| {
            rpm.packages_added.iter().any(|p| {
                p.name == *name
                    && p.arch == *arch
                    && cascade_leaves_warn(&p.disposition, true, fleet)
            })
        });
        if left && !self.upload_settles(item_id) {
            return Err(RefineError::WarnUnacknowledged(item_id.clone()));
        }
        Ok(())
    }

    /// Whether `item_id` is a package whose matched upload settles its
    /// `unknown_provenance` warning ([`settled_uploads`]), as of the last
    /// recompute. The projection keeps the reason, which is the scan's;
    /// the settlement is session state laid over it. The op checks, the
    /// projection and the web view's rows all read this one answer.
    pub fn upload_settles(&self, item_id: &ItemId) -> bool {
        match item_id {
            ItemId::Package { name, arch } => {
                self.settled_uploads.contains(&(name.clone(), arch.clone()))
            }
            _ => false,
        }
    }

    /// Read the uploads' settlement from disk again ([`settled_uploads`]),
    /// and recompute the view when it changed: a staged file deleted or
    /// replaced outside the API brings its package's warning back, and
    /// drops an include that relied on it. Call it before reading the
    /// view or exporting; every op runs it first.
    pub fn revalidate_uploads(&mut self) {
        if settled_uploads(&self.original, self.upload_dir_canon.as_deref()) != self.settled_uploads
        {
            self.invalidate_caches();
        }
    }

    pub fn undo(&mut self) -> Result<(), RefineError> {
        if self.cursor == 0 {
            return Err(RefineError::NothingToUndo);
        }
        self.cursor -= 1;
        self.generation += 1;
        self.cached_view = None;
        self.cached_render_context = None;
        self.cached_decisions = None;
        self.recompute_view();
        self.try_autosave();
        Ok(())
    }

    pub fn redo(&mut self) -> Result<(), RefineError> {
        if self.cursor >= self.timeline.len() {
            return Err(RefineError::NothingToRedo);
        }
        self.cursor += 1;
        self.generation += 1;
        self.cached_view = None;
        self.cached_render_context = None;
        self.cached_decisions = None;
        self.recompute_view();
        self.try_autosave();
        Ok(())
    }

    /// Reset the session to its initial analysis defaults — clears the
    /// entire timeline so the projected snapshot matches the original.
    pub fn reset(&mut self) -> Result<(), RefineError> {
        if self.timeline.is_empty() {
            return Err(RefineError::NothingToUndo);
        }
        self.timeline.clear();
        self.cursor = 0;
        self.generation += 1;
        self.cached_view = None;
        self.cached_render_context = None;
        self.cached_decisions = None;
        self.recompute_view();
        self.try_autosave();
        Ok(())
    }

    pub fn ops_history(&self) -> Vec<AnnotatedOp> {
        let mut result = Vec::new();
        for (i, entry) in self.timeline.iter().enumerate() {
            let active = i < self.cursor;
            match entry {
                TimelineEntry::Op(op) => {
                    result.push(AnnotatedOp {
                        op: op.clone(),
                        active,
                    });
                }
                TimelineEntry::Batch { ops } => {
                    for op in ops {
                        result.push(AnnotatedOp {
                            op: op.clone(),
                            active,
                        });
                    }
                }
                TimelineEntry::View(_) => {}
            }
        }
        result
    }

    /// Returns all timeline entries (both Op and View) with active flags.
    /// Batch entries are flattened into individual Op entries so the frontend
    /// does not need to understand the Batch variant.
    pub fn timeline_history(&self) -> Vec<AnnotatedTimelineEntry> {
        let mut result = Vec::new();
        for (i, entry) in self.timeline.iter().enumerate() {
            let active = i < self.cursor;
            match entry {
                TimelineEntry::Batch { ops } => {
                    for op in ops {
                        result.push(AnnotatedTimelineEntry {
                            entry: TimelineEntry::Op(op.clone()),
                            active,
                        });
                    }
                }
                other => {
                    result.push(AnnotatedTimelineEntry {
                        entry: other.clone(),
                        active,
                    });
                }
            }
        }
        result
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns the number of entries in the timeline (including redo tail).
    pub fn timeline_len(&self) -> usize {
        self.timeline.len()
    }

    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_redo(&self) -> bool {
        self.cursor < self.timeline.len()
    }

    pub fn pending_changes(&self) -> ChangesSummary {
        let projected = self.project_snapshot();

        // --- Package changes ---
        let mut pkg_included = Vec::new();
        let mut pkg_excluded = Vec::new();
        if let (Some(orig_rpm), Some(proj_rpm)) = (&self.original.rpm, &projected.rpm) {
            for (orig, proj) in orig_rpm.packages_added.iter().zip(&proj_rpm.packages_added) {
                if orig.disposition.is_included() != proj.disposition.is_included() {
                    let id = ItemId::Package {
                        name: orig.name.clone(),
                        arch: orig.arch.clone(),
                    };
                    if proj.disposition.is_included() {
                        pkg_included.push(id);
                    } else {
                        pkg_excluded.push(id);
                    }
                }
            }
        }

        // --- Config changes ---
        let mut cfg_included = Vec::new();
        let mut cfg_excluded = Vec::new();
        if let (Some(orig_cfg), Some(proj_cfg)) = (&self.original.config, &projected.config) {
            for (orig, proj) in orig_cfg.files.iter().zip(&proj_cfg.files) {
                if orig.disposition.is_included() != proj.disposition.is_included() {
                    let id = ItemId::Config {
                        path: orig.path.clone(),
                    };
                    if proj.disposition.is_included() {
                        cfg_included.push(id);
                    } else {
                        cfg_excluded.push(id);
                    }
                }
            }
        }

        // --- Unit changes ---
        let mut unit_included = Vec::new();
        let mut unit_excluded = Vec::new();
        if let (Some(orig_units), Some(proj_units)) = (&self.original.units, &projected.units) {
            for (orig, proj) in orig_units
                .state_changes
                .iter()
                .zip(&proj_units.state_changes)
            {
                if orig.disposition.is_included() != proj.disposition.is_included() {
                    let id = ItemId::Unit {
                        unit: orig.unit().name().clone(),
                    };
                    if proj.disposition.is_included() {
                        unit_included.push(id);
                    } else {
                        unit_excluded.push(id);
                    }
                }
            }
        }

        // --- Repo changes ---
        let repos_excluded_set = self.excluded_sections_at(&projected);
        let repo_excluded: Vec<ItemId> = repos_excluded_set
            .into_iter()
            .map(|id| ItemId::Repo {
                path: id.to_string(),
            })
            .collect();

        // --- Build sections vec (only non-empty sections) ---
        let mut sections = Vec::new();
        if !pkg_included.is_empty() || !pkg_excluded.is_empty() {
            sections.push(SectionChangeSummary {
                kind: SectionKind::Package,
                included: pkg_included,
                excluded: pkg_excluded,
            });
        }
        if !cfg_included.is_empty() || !cfg_excluded.is_empty() {
            sections.push(SectionChangeSummary {
                kind: SectionKind::Config,
                included: cfg_included,
                excluded: cfg_excluded,
            });
        }
        if !unit_included.is_empty() || !unit_excluded.is_empty() {
            sections.push(SectionChangeSummary {
                kind: SectionKind::Service,
                included: unit_included,
                excluded: unit_excluded,
            });
        }
        if !repo_excluded.is_empty() {
            sections.push(SectionChangeSummary {
                kind: SectionKind::Repo,
                included: Vec::new(),
                excluded: repo_excluded,
            });
        }

        // Projection-based variant dirty check: compare projected variant_selection
        // values against originals. A variant op followed by its reverse
        // (e.g., select A->B then B->A) correctly reports variants_changed == 0.
        let variants_changed = {
            use inspectah_core::types::aggregate::VariantSelection;
            let mut count = 0usize;

            // Config variants
            if let (Some(orig_cfg), Some(proj_cfg)) = (&self.original.config, &projected.config) {
                for orig_entry in &orig_cfg.files {
                    if let Some(proj_entry) = proj_cfg.files.iter().find(|e| {
                        e.path == orig_entry.path
                            && ContentHash::from_content(e.content.as_bytes())
                                == ContentHash::from_content(orig_entry.content.as_bytes())
                    }) {
                        if proj_entry.variant_selection != orig_entry.variant_selection {
                            count += 1;
                        }
                    } else {
                        count += 1;
                    }
                }
                for proj_entry in &proj_cfg.files {
                    let in_original = orig_cfg.files.iter().any(|e| {
                        e.path == proj_entry.path
                            && ContentHash::from_content(e.content.as_bytes())
                                == ContentHash::from_content(proj_entry.content.as_bytes())
                    });
                    if !in_original && proj_entry.variant_selection != VariantSelection::Only {
                        count += 1;
                    }
                }
            }

            // Drop-in variants
            if let (Some(orig_svc), Some(proj_svc)) = (&self.original.units, &projected.units) {
                for orig_entry in &orig_svc.drop_ins {
                    if let Some(proj_entry) = proj_svc.drop_ins.iter().find(|e| {
                        e.path == orig_entry.path
                            && ContentHash::from_content(e.content.as_bytes())
                                == ContentHash::from_content(orig_entry.content.as_bytes())
                    }) {
                        if proj_entry.variant_selection != orig_entry.variant_selection {
                            count += 1;
                        }
                    } else {
                        count += 1;
                    }
                }
                for proj_entry in &proj_svc.drop_ins {
                    let in_original = orig_svc.drop_ins.iter().any(|e| {
                        e.path == proj_entry.path
                            && ContentHash::from_content(e.content.as_bytes())
                                == ContentHash::from_content(proj_entry.content.as_bytes())
                    });
                    if !in_original && proj_entry.variant_selection != VariantSelection::Only {
                        count += 1;
                    }
                }
            }

            // Quadlet variants
            if let (Some(orig_ctr), Some(proj_ctr)) =
                (&self.original.containers, &projected.containers)
            {
                for orig_entry in &orig_ctr.quadlet_units {
                    if let Some(proj_entry) = proj_ctr.quadlet_units.iter().find(|e| {
                        e.path == orig_entry.path
                            && ContentHash::from_content(e.content.as_bytes())
                                == ContentHash::from_content(orig_entry.content.as_bytes())
                    }) {
                        if proj_entry.variant_selection != orig_entry.variant_selection {
                            count += 1;
                        }
                    } else {
                        count += 1;
                    }
                }
                for proj_entry in &proj_ctr.quadlet_units {
                    let in_original = orig_ctr.quadlet_units.iter().any(|e| {
                        e.path == proj_entry.path
                            && ContentHash::from_content(e.content.as_bytes())
                                == ContentHash::from_content(proj_entry.content.as_bytes())
                    });
                    if !in_original && proj_entry.variant_selection != VariantSelection::Only {
                        count += 1;
                    }
                }
            }

            // Compose variant selection changes
            if let (Some(orig_cont), Some(proj_cont)) =
                (&self.original.containers, &projected.containers)
            {
                for orig_entry in &orig_cont.compose_files {
                    let orig_hash = ContentHash::from_content(
                        serde_json::to_string(&orig_entry.images)
                            .unwrap_or_default()
                            .as_bytes(),
                    );
                    if let Some(proj_entry) = proj_cont.compose_files.iter().find(|e| {
                        e.path == orig_entry.path
                            && ContentHash::from_content(
                                serde_json::to_string(&e.images)
                                    .unwrap_or_default()
                                    .as_bytes(),
                            ) == orig_hash
                    }) {
                        if proj_entry.variant_selection != orig_entry.variant_selection {
                            count += 1;
                        }
                    } else {
                        count += 1;
                    }
                }
            }

            count
        };

        // The sections and the variant count list what the summary shows;
        // whether anything differs is asked of the whole projection, which
        // also counts the decisions no section lists.
        let is_dirty = self.differs_from_defaults(&projected);

        ChangesSummary {
            sections,
            variants_changed,
            is_dirty,
        }
    }

    /// Whether the decisions differ from the defaults, the question the
    /// stop line asks (autosave spec § 2.7). See
    /// [`Self::differs_from_defaults`].
    pub fn is_dirty(&self) -> bool {
        self.differs_from_defaults(&self.project_snapshot())
    }

    /// Whether `projected`, the projection at the cursor, holds a decision
    /// the defaults do not: it differs from the projection of an empty
    /// timeline, or a view directive is active, which changes no row.
    ///
    /// Whole projections are compared, as the no-op rules compare them, so
    /// every decision an op can make counts, with no list of kinds to keep
    /// complete. The `edited` flag an op sets on each row it changes is
    /// left out of the comparison: it records that the operator touched
    /// the row, not a decision, so a change followed by its inverse
    /// compares as the defaults, as an Undo or a Reset does, and the
    /// cursor alone could not tell those apart.
    fn differs_from_defaults(&self, projected: &InspectionSnapshot) -> bool {
        let has_active_directives = self.timeline[..self.cursor]
            .iter()
            .any(|e| matches!(e, TimelineEntry::View(_)));
        if has_active_directives {
            return true;
        }
        let defaults = self.project_defaults();
        if *projected == defaults {
            return false;
        }
        match (decisions_of(projected), decisions_of(&defaults)) {
            (Ok(now), Ok(defaults)) => now != defaults,
            // A projection that does not serialize cannot be compared
            // without `edited`. It differs as typed values, so it is
            // reported as differing: the stop line then names the session
            // file, which is never the wrong advice.
            (Err(_), _) | (_, Err(_)) => true,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns a reference to the original (unmodified) snapshot.
    pub fn snapshot(&self) -> &InspectionSnapshot {
        &self.original
    }

    /// Snapshot the current projected state. Returns an owned clone.
    /// Used by the HTTP layer to snapshot under the lock and then
    /// release the lock before doing expensive export work.
    pub fn snapshot_projected(&self) -> InspectionSnapshot {
        self.project_snapshot()
    }

    /// Derive baseline summary from the current view's classified packages.
    ///
    /// Counts reflect classification state, not triage state — they are
    /// stable across user include/exclude operations.
    pub fn baseline_summary(&self) -> BaselineSummary {
        derive_baseline_summary(&self.original, &self.view().packages)
    }

    /// Return the leaf dependency tree from the snapshot's RPM section.
    /// Returns an empty JSON object when RPM data is unavailable.
    pub fn leaf_dep_tree(&self) -> serde_json::Value {
        self.snapshot()
            .rpm
            .as_ref()
            .map(|rpm| rpm.leaf_dep_tree.clone())
            .unwrap_or(serde_json::json!({}))
    }

    /// Valid section prefixes for viewed IDs.
    const VALID_SECTIONS: &'static [&'static str] = &[
        "packages",
        "configs",
        "units",
        "containers",
        "users_groups",
        "network",
        "storage",
        "scheduled_tasks",
        "non_rpm_software",
        "kernel_boot",
        "selinux",
    ];

    /// Validate that a viewed ID matches the `section:item_id` format.
    fn validate_viewed_id(id: &str) -> Result<(), RefineError> {
        let Some((section, item_id)) = id.split_once(':') else {
            return Err(RefineError::BadRequest(format!(
                "invalid viewed ID format: expected 'section:item_id', got '{id}'"
            )));
        };
        if item_id.is_empty() {
            return Err(RefineError::BadRequest(format!(
                "invalid viewed ID: item_id is empty in '{id}'"
            )));
        }
        if !Self::VALID_SECTIONS.contains(&section) {
            return Err(RefineError::BadRequest(format!(
                "invalid viewed ID section '{section}': must be one of {:?}",
                Self::VALID_SECTIONS
            )));
        }
        Ok(())
    }

    /// Mark a context item as viewed by the user.
    /// `id` format: "section:item_id" (e.g., "packages:httpd.x86_64").
    /// Returns an error if the ID format is invalid.
    pub fn mark_viewed(&mut self, id: &str) -> Result<(), RefineError> {
        Self::validate_viewed_id(id)?;
        self.viewed.insert(id.to_string());
        Ok(())
    }

    /// Check whether a context item has been viewed.
    pub fn is_viewed(&self, id: &str) -> bool {
        self.viewed.contains(id)
    }

    /// Returns the full set of viewed item IDs.
    pub fn viewed_ids(&self) -> &HashSet<String> {
        &self.viewed
    }

    /// Returns true if the PROJECTED state contains sensitive material.
    ///
    /// Sensitive when `sensitive_snapshot` is true, when an included
    /// unmanaged file ships a copy redaction changed or is left out
    /// because redaction could not check it
    /// (`PayloadRedaction::is_sensitive`), OR any user has
    /// `password_choice == "new"` with a non-empty `password_hash`.
    /// Based on projected state, not op history.
    pub fn is_sensitive(&self) -> bool {
        let projected = self.project_snapshot();
        if projected.sensitive_snapshot {
            return true;
        }
        if projected.unmanaged_files.as_ref().is_some_and(|section| {
            section
                .items
                .iter()
                .any(|f| f.disposition.is_included() && f.payload_redaction.is_sensitive())
        }) {
            return true;
        }
        if let Some(ug) = &projected.users_groups {
            for user in &ug.users {
                let choice = user
                    .get("password_choice")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let has_hash = user
                    .get("password_hash")
                    .and_then(|v| v.as_str())
                    .map(|s| !s.is_empty())
                    .unwrap_or(false);
                if choice == "new" && has_hash {
                    return true;
                }
            }
        }
        false
    }

    /// Everything `render_refine_export` needs, assembled from this
    /// session in one place.
    ///
    /// **This exists because there used to be two assemblies.** The
    /// session had an `export_tarball` method and `POST /api/tarball`
    /// built the same argument list again by hand. They agreed because
    /// someone typed them the same way, not because anything checked
    /// them, and a mutation that made the route drop `original_includes`
    /// passed the whole workspace suite on 2026-11-04. The route and the
    /// tests now call this, so there is one list to get wrong.
    pub fn export_plan(&self, expected_generation: u64) -> Result<ExportPlan, RefineError> {
        if expected_generation != self.generation {
            // `expected` is what the session holds; `actual` is what the
            // caller sent.
            return Err(RefineError::StaleGeneration {
                expected: self.generation,
                actual: expected_generation,
            });
        }

        // The lock check before an export is written (spec § 9.1).
        let projected = self.project_snapshot();
        check_locks(&projected).map_err(RefineError::LocksContradicted)?;
        let explicit = self.packages_included_explicitly();

        Ok(ExportPlan {
            projected,
            original_includes: self
                .original
                .rpm
                .as_ref()
                .map(|r| {
                    r.packages_added
                        .iter()
                        .map(|p| {
                            (
                                canonical_package_id(&p.name, &p.arch),
                                opened_include(p, &explicit),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
            render_ctx: self.cached_render_context.clone(),
            source_tarball: self.tarball_path.clone(),
            // The canonical path: what the export proves against must be
            // the directory `ensure_upload_dir` prepared, not one that can
            // still resolve somewhere else.
            upload_dir_canon: self.upload_dir_canon.clone(),
        })
    }

    // --- Private helpers ---

    /// `SetInclude` on a generated-timer row (§ 8): the name must be a
    /// generated unit's, and an inclusion is refused while a cron job the
    /// unit was generated from is excluded, since that row excludes it.
    fn validate_generated_timer(&self, name: &str, include: bool) -> Result<(), RefineError> {
        let found = self
            .original
            .scheduled_tasks
            .as_ref()
            .is_some_and(|st| st.generated_timer_units.iter().any(|u| u.name == name));
        if !found {
            return Err(RefineError::UnknownTarget(name.to_owned()));
        }
        if !include {
            return Ok(());
        }
        let projected = self.project_snapshot();
        let Some(sched) = projected.scheduled_tasks.as_ref() else {
            return Ok(());
        };
        let excluded_source = sched
            .generated_timer_units
            .iter()
            .filter(|u| u.name == name)
            .find_map(|u| {
                sched
                    .cron_jobs
                    .iter()
                    .find(|c| !c.disposition.is_included() && u.generated_from(&c.path))
            });
        match excluded_source {
            Some(cron) => Err(RefineError::BadRequest(format!(
                "cannot include generated timer '{name}': the cron job '{}' it is generated \
                 from is excluded; include the cron job",
                cron.path
            ))),
            None => Ok(()),
        }
    }

    /// `SetInclude` on a cron-job row (§ 8): the path must be a cron job's,
    /// and the cron job must generate a unit, which is what its operation
    /// carries or drops. One that generates none is refused by name.
    fn validate_cron_job(&self, path: &str) -> Result<(), RefineError> {
        let Some(sched) = self.original.scheduled_tasks.as_ref() else {
            return Err(RefineError::UnknownTarget(path.to_owned()));
        };
        if !sched.cron_jobs.iter().any(|c| c.path == path) {
            return Err(RefineError::UnknownTarget(path.to_owned()));
        }
        if !sched
            .generated_timer_units
            .iter()
            .any(|u| u.generated_from(path))
        {
            return Err(RefineError::NoopTarget(format!(
                "cron job '{path}' generates no unit, so the export carries nothing from it \
                 to include or exclude"
            )));
        }
        Ok(())
    }

    /// Refuses a variant op on a config row any of whose entries the repo
    /// section owns (`ConfigShadow::Repositories`): the repo toggle decides
    /// the file, and the stager writes the repo inventory's payload, so a
    /// variant op there would be accepted and change nothing (§ 3.7).
    fn refuse_repositories_shadow(&self, item_id: &ItemId) -> Result<(), RefineError> {
        let ItemId::Config { path } = item_id else {
            return Ok(());
        };
        let shadowed = self.original.config.as_ref().is_some_and(|c| {
            c.files.iter().any(|e| {
                e.path == *path
                    && e.shadowed_by
                        == Some(inspectah_core::types::config::ConfigShadow::Repositories)
            })
        });
        if shadowed {
            return Err(RefineError::InventoryNotToggleable(path.clone()));
        }
        Ok(())
    }

    fn validate_target(&self, op: &RefinementOp) -> Result<(), RefineError> {
        match op {
            RefinementOp::SetInclude {
                item_id, include, ..
            } => {
                if let Some(reason) = withheld_target(&self.original, item_id) {
                    return Err(RefineError::NotCarriable(reason));
                }
                match item_id {
                    ItemId::Package { name, arch } => {
                        let found = self
                            .original
                            .rpm
                            .as_ref()
                            .map(|r| {
                                r.packages_added
                                    .iter()
                                    .any(|e| e.name == *name && e.arch == *arch)
                            })
                            .unwrap_or(false);
                        if !found {
                            return Err(RefineError::UnknownTarget(format!("{name}.{arch}")));
                        }
                    }
                    ItemId::Config { path } => {
                        let entry = self
                            .original
                            .config
                            .as_ref()
                            .and_then(|c| c.files.iter().find(|e| e.path == *path));
                        let Some(entry) = entry else {
                            return Err(RefineError::UnknownTarget(path.clone()));
                        };
                        // Advisory findings are display-only: `with_edit()`
                        // leaves them unchanged, so accepting the op would report
                        // success and change nothing. Config entries are the
                        // only toggleable item kind that carries advisories
                        // (cross-tree symlink, modernization).
                        if entry.disposition.is_advisory() {
                            return Err(RefineError::AdvisoryNotToggleable(path.clone()));
                        }
                        // A shadowed entry's content travels under another
                        // section's decision (a service drop-in reaches the
                        // image through its Service Drop-ins row). `with_edit()`
                        // leaves an informational row unchanged, so accepting the
                        // op would report success and change nothing.
                        if entry.disposition.is_inventory() {
                            return Err(RefineError::InventoryNotToggleable(path.clone()));
                        }
                    }
                    // Whether a repo op can move anything is the no-op
                    // rule's to say (`check_repo_noop`), from the repo's
                    // control: a distro or host-disabled repo that owns a
                    // carriable file or key has a carriage-only switch.
                    ItemId::Repo { .. } => {}
                    // A repo file's include is its repo's switch (`Repo`);
                    // its own id names it for the variant picker and diff.
                    ItemId::RepoFile { path } => {
                        return Err(RefineError::BadRequest(format!(
                            "SetInclude not supported for repo file {path}: \
                             turn its repo on or off instead"
                        )));
                    }
                    ItemId::Unit { unit } => {
                        let found = self
                            .original
                            .units
                            .as_ref()
                            .map(|s| s.state_changes.iter().any(|sc| sc.unit().name() == unit))
                            .unwrap_or(false);
                        if !found {
                            return Err(RefineError::UnknownTarget(unit.as_str().to_owned()));
                        }
                    }
                    // The snapshot records at most one default target, so
                    // the item names none: the check is that there is one.
                    ItemId::DefaultTarget => {
                        let found = self
                            .original
                            .units
                            .as_ref()
                            .is_some_and(|s| s.default_target.is_some());
                        if !found {
                            return Err(RefineError::UnknownTarget(
                                "default target (the snapshot records none)".into(),
                            ));
                        }
                    }
                    ItemId::DropIn { path } => {
                        let found = self
                            .original
                            .units
                            .as_ref()
                            .map(|s| s.drop_ins.iter().any(|d| d.path == *path))
                            .unwrap_or(false);
                        if !found {
                            return Err(RefineError::UnknownTarget(path.clone()));
                        }
                        // A drop-in may not contradict an *explicit* exclusion
                        // of its parent service. Excluding a service cascades
                        // exclusion onto every drop-in for that unit, so
                        // re-including one of them alone would silently undo
                        // that decision for a single file.
                        //
                        // The test is an excluded `state_changes` row, not
                        // absence from `state_changes`. The services inspector
                        // records a row only for a unit whose enable state
                        // diverges from its preset; a unit at its preset state
                        // is a preset-matched `inventory` entry and has no row at
                        // all. Absence means "the operator took no decision
                        // here", not "excluded" -- reading it as exclusion made
                        // the common case (a drop-in over a preset-state unit)
                        // a switch that only moved one way. Measured on RHEL
                        // 9.8, 2026-11-01: a drop-in whose parent carries no
                        // `systemctl enable` line is correct, not broken --
                        // the image's own preset enables the unit exactly as
                        // the host had it.
                        if *include {
                            let projected = self.project_snapshot();
                            if let Some(ref svc_section) = projected.units
                                && let Some(dropin) =
                                    svc_section.drop_ins.iter().find(|d| d.path == *path)
                            {
                                let parent_excluded = svc_section.state_changes.iter().any(|s| {
                                    s.unit().name().as_str() == dropin.unit
                                        && matches!(
                                            s.disposition,
                                            Disposition::Decided { include: false, .. }
                                                | Disposition::Locked { .. }
                                        )
                                });
                                if parent_excluded {
                                    return Err(RefineError::BadRequest(
                                        "cannot include drop-in when parent service is excluded"
                                            .into(),
                                    ));
                                }
                            }
                        }
                    }
                    ItemId::Quadlet { path } => {
                        let found = self
                            .original
                            .containers
                            .as_ref()
                            .map(|c| c.quadlet_units.iter().any(|q| q.path == *path))
                            .unwrap_or(false);
                        if !found {
                            return Err(RefineError::UnknownTarget(path.clone()));
                        }
                    }
                    ItemId::Flatpak {
                        app_id,
                        remote,
                        branch,
                    } => {
                        let found = self
                            .original
                            .containers
                            .as_ref()
                            .map(|c| {
                                c.flatpak_apps.iter().any(|f| {
                                    f.app_id == *app_id
                                        && f.remote == *remote
                                        && f.branch == *branch
                                })
                            })
                            .unwrap_or(false);
                        if !found {
                            return Err(RefineError::UnknownTarget(format!(
                                "{app_id} ({remote}/{branch})"
                            )));
                        }
                    }
                    // The snapshot records at most one active profile, so
                    // the item names none: the check is that there is one.
                    ItemId::TunedSelection => {
                        let found = self
                            .original
                            .kernel_boot
                            .as_ref()
                            .is_some_and(|kb| !kb.tuned_active.is_empty());
                        if !found {
                            return Err(RefineError::UnknownTarget(
                                "tuned profile (the snapshot records no active profile)".into(),
                            ));
                        }
                    }
                    // An operator argument row (kernel argument rows spec
                    // § 6.1): an include is refused when the value the row
                    // would ship has no canonical spelling.
                    ItemId::KernelArgument { name } => {
                        if variant_ops::kernel_argument(&self.original, name).is_none() {
                            return Err(RefineError::UnknownTarget(format!(
                                "kernel argument {name}"
                            )));
                        }
                        if *include {
                            let projected = self.project_snapshot();
                            if variant_ops::kernel_argument(&projected, name)
                                .is_some_and(|row| !row.selection_writable())
                            {
                                return Err(RefineError::KernelArgumentRefused {
                                    item_id: item_id.clone(),
                                    refusal: Box::new(KernelArgumentRefusal::ValueUnwritable),
                                });
                            }
                        }
                    }
                    // A keyed rule's override (spec § 6.8); an unparsed
                    // line has no key, so no op reaches here naming one.
                    ItemId::FcontextRule { key } => {
                        if fcontext_rule(&self.original, key).is_none() {
                            return Err(RefineError::UnknownTarget(format!(
                                "file-context rule {key:?}"
                            )));
                        }
                    }
                    // Inventory items: not toggleable
                    ItemId::NMConnection { .. } | ItemId::FirewallZone { .. } => {
                        return Err(RefineError::InventoryNotToggleable(format!(
                            "{:?}",
                            item_id
                        )));
                    }
                    ItemId::GeneratedTimer { name } => {
                        self.validate_generated_timer(name, *include)?
                    }
                    ItemId::CronJob { path } => self.validate_cron_job(path)?,
                    ItemId::AtJob { file } => {
                        let found = self
                            .original
                            .scheduled_tasks
                            .as_ref()
                            .is_some_and(|st| st.at_jobs.iter().any(|a| a.file == *file));
                        if !found {
                            return Err(RefineError::UnknownTarget(file.clone()));
                        }
                        // § 8: an at job is never carried, so an operation on
                        // it could change nothing. Refused rather than
                        // accepted and dropped.
                        return Err(RefineError::BadRequest(format!(
                            "at job '{file}' is not carried into the image: the Containerfile \
                             lists it in a FIXME to convert by hand, so it has nothing to \
                             include or exclude"
                        )));
                    }
                    ItemId::NonRpm(identity) => {
                        if nonrpm_items(&self.original, identity).next().is_none() {
                            return Err(RefineError::UnknownTarget(identity.to_string()));
                        }
                    }
                    ItemId::Compose { path } => {
                        let found = self
                            .original
                            .containers
                            .as_ref()
                            .is_some_and(|c| c.compose_files.iter().any(|f| f.path == *path));
                        if !found {
                            return Err(RefineError::UnknownTarget(path.clone()));
                        }
                    }
                    ItemId::SelinuxPort { protocol_port } => {
                        if port_labels(&self.original, protocol_port).next().is_none() {
                            return Err(RefineError::UnknownTarget(format!(
                                "SELinux port label {protocol_port} (named <protocol>:<port>)"
                            )));
                        }
                    }
                    ItemId::ModuleStream { module_stream } => {
                        if module_streams(&self.original, module_stream)
                            .next()
                            .is_none()
                        {
                            return Err(RefineError::UnknownTarget(module_stream.clone()));
                        }
                    }
                    ItemId::VersionLock { name_arch } => {
                        if version_locks(&self.original, name_arch).next().is_none() {
                            return Err(RefineError::UnknownTarget(name_arch.clone()));
                        }
                    }
                    // A path the scan recorded, as a file or as a withheld
                    // machine-state row; anything else changes nothing.
                    ItemId::UnmanagedFile { path } => {
                        let found = self.original.unmanaged_files.as_ref().is_some_and(|u| {
                            u.items.iter().any(|f| f.path == *path)
                                || u.withheld.iter().any(|w| w.path == *path)
                        });
                        if !found {
                            return Err(RefineError::UnknownTarget(path.clone()));
                        }
                    }
                    // Phase 2-3 item kinds: not yet handled, accept without validation
                    ItemId::Fstab { .. }
                    | ItemId::LanguageEnv { .. }
                    | ItemId::LanguagePackage { .. }
                    | ItemId::Group { .. } => {
                        if let ItemId::Group { name } = item_id {
                            let found = self.installed_groups().iter().any(|g| g.name == *name);
                            if !found {
                                return Err(RefineError::UnknownTarget(name.clone()));
                            }
                        }
                    }
                }
            }
            RefinementOp::SetLocalUserDelivery { .. } => {
                if self.original.users_groups.is_none() {
                    return Err(RefineError::UnknownTarget(
                        "the snapshot has no users section".into(),
                    ));
                }
            }
            RefinementOp::UserPassword(pw_op) => {
                let uname = match pw_op {
                    UserPasswordOp::New { username, .. } => username,
                    UserPasswordOp::None { username } => username,
                    UserPasswordOp::Preserve { username } => username,
                };
                if !self.user_exists(uname) {
                    return Err(RefineError::UnknownTarget(uname.clone()));
                }
            }
            // Aggregate variant ops: validate using projection state
            RefinementOp::SelectVariant {
                item_id, target, ..
            } => {
                self.refuse_repositories_shadow(item_id)?;
                let state = self.build_variant_state();
                variant_ops::validate_select(&self.original, &state, item_id, target)?;
            }
            RefinementOp::EditVariant {
                item_id,
                content,
                based_on,
                ..
            } => {
                self.refuse_repositories_shadow(item_id)?;
                // Checked before the op is recorded, so the timeline, the
                // autosave and every later projection never hold it.
                if let Some(member) =
                    inspectah_core::machine_state::credential_content(content.as_bytes())
                {
                    return Err(RefineError::NotCarriable(format!(
                        "the content is a {} file; deliver it at deploy time instead of \
                         carrying it in the image",
                        member.as_str()
                    )));
                }
                match item_id {
                    ItemId::Config { path } => {
                        let found = self
                            .original
                            .config
                            .as_ref()
                            .map(|c| c.files.iter().any(|e| e.path == *path))
                            .unwrap_or(false);
                        if !found {
                            return Err(RefineError::UnknownTarget(path.clone()));
                        }
                    }
                    ItemId::DropIn { path } => {
                        let found = self
                            .original
                            .units
                            .as_ref()
                            .map(|s| s.drop_ins.iter().any(|e| e.path == *path))
                            .unwrap_or(false);
                        if !found {
                            return Err(RefineError::UnknownTarget(path.clone()));
                        }
                    }
                    ItemId::Quadlet { path } => {
                        let found = self
                            .original
                            .containers
                            .as_ref()
                            .map(|c| c.quadlet_units.iter().any(|e| e.path == *path))
                            .unwrap_or(false);
                        if !found {
                            return Err(RefineError::UnknownTarget(path.clone()));
                        }
                    }
                    ItemId::Compose { .. } => {
                        return Err(RefineError::BadRequest(
                            "EditVariant not supported for Compose items (structured carrier)"
                                .into(),
                        ));
                    }
                    // § 4.6's checks; `based_on` is not read.
                    ItemId::KernelArgument { name } => {
                        return variant_ops::validate_kernel_argument_edit(
                            &self.original,
                            item_id,
                            name,
                            content,
                        );
                    }
                    _ => {
                        return Err(RefineError::BadRequest(format!(
                            "EditVariant not supported for {:?}",
                            item_id
                        )));
                    }
                }
                // Validate based_on if provided — scoped to the target item's path.
                if let Some(hash) = based_on {
                    let state = self.build_variant_state();
                    let path = variant_ops::item_path(item_id);
                    let in_user = path
                        .and_then(|p| state.user_variants.get(p).map(|m| m.contains_key(hash)))
                        .unwrap_or(false);
                    let in_host = self.hash_in_variant_section_for_item(item_id, hash);
                    if !in_user && !in_host {
                        return Err(RefineError::BadRequest(format!(
                            "based_on hash {} not found in variant pool",
                            hash.as_str()
                        )));
                    }
                }
            }
            RefinementOp::DiscardVariant {
                item_id, variant, ..
            } => {
                self.refuse_repositories_shadow(item_id)?;
                let state = self.build_variant_state();
                if let ItemId::KernelArgument { name } = item_id {
                    return variant_ops::validate_kernel_argument_discard(
                        &self.original,
                        &self.project_snapshot(),
                        &state,
                        item_id,
                        name,
                        variant,
                    );
                }
                variant_ops::validate_discard(&self.original, &state, item_id, variant)?;
            }
            RefinementOp::SetPackagePin { item_id, pinned: _ } => {
                if let ItemId::LanguagePackage {
                    ecosystem,
                    env_path,
                    package,
                    version,
                } = item_id
                {
                    let found = self
                        .original
                        .non_rpm_software
                        .as_ref()
                        .and_then(|nrs| {
                            nrs.items
                                .iter()
                                .find(|i| is_language_env_at(i, ecosystem, env_path))
                        })
                        .is_some_and(|item| {
                            item.packages
                                .iter()
                                .any(|p| is_language_package(p, package, version))
                        });
                    if !found {
                        return Err(RefineError::UnknownTarget(format!(
                            "{ecosystem}:{env_path}:{package}:{version}"
                        )));
                    }
                } else {
                    return Err(RefineError::BadRequest(format!(
                        "SetPackagePin requires LanguagePackage item_id, got {:?}",
                        item_id
                    )));
                }
            }
            RefinementOp::SetBulkPackagePin {
                ecosystem,
                env_path,
                pinned: _,
            } => {
                let found = self
                    .original
                    .non_rpm_software
                    .as_ref()
                    .and_then(|nrs| {
                        nrs.items
                            .iter()
                            .find(|i| is_language_env_at(i, ecosystem, env_path))
                    })
                    .is_some();
                if !found {
                    return Err(RefineError::UnknownTarget(format!(
                        "{ecosystem}:{env_path}"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Check whether a username exists in the snapshot's users_groups.users.
    fn user_exists(&self, username: &str) -> bool {
        self.original
            .users_groups
            .as_ref()
            .map(|ug| {
                ug.users.iter().any(|u| {
                    u.get("name")
                        .and_then(|v| v.as_str())
                        .map(|n| n == username)
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false)
    }

    /// Check whether a content hash exists in the host-sourced variant entries
    /// for the target item's path in the appropriate snapshot section.
    /// Scoped to entries matching the target path — prevents cross-item leakage.
    fn hash_in_variant_section_for_item(
        &self,
        item_id: &ItemId,
        hash: &crate::types::ContentHash,
    ) -> bool {
        match item_id {
            ItemId::Config { path } => self
                .original
                .config
                .as_ref()
                .map(|c| {
                    c.files.iter().any(|e| {
                        e.path == *path
                            && crate::types::ContentHash::from_content(e.content.as_bytes())
                                == *hash
                    })
                })
                .unwrap_or(false),
            ItemId::DropIn { path } => self
                .original
                .units
                .as_ref()
                .map(|s| {
                    s.drop_ins.iter().any(|e| {
                        e.path == *path
                            && crate::types::ContentHash::from_content(e.content.as_bytes())
                                == *hash
                    })
                })
                .unwrap_or(false),
            ItemId::Quadlet { path } => self
                .original
                .containers
                .as_ref()
                .map(|c| {
                    c.quadlet_units.iter().any(|e| {
                        e.path == *path
                            && crate::types::ContentHash::from_content(e.content.as_bytes())
                                == *hash
                    })
                })
                .unwrap_or(false),
            _ => false,
        }
    }

    /// Rebuild [`Self::repo_index`] when the repo-file selections up to the
    /// cursor differ from the ones it was built with, so every repo view
    /// and check reads the sections and keys of the selected versions.
    fn refresh_repo_index(&mut self) {
        let selections = self.build_variant_state().selected_repo_file;
        if selections == self.repo_index_selections {
            return;
        }
        self.repo_index = if selections.is_empty() {
            RepoIndex::build(&self.original)
        } else {
            let mut rpm = self.original.rpm.clone();
            if let Some(rpm) = rpm.as_mut() {
                for (path, target) in &selections {
                    variant_ops::select_repo_file(rpm, path, target);
                }
            }
            RepoIndex::of_rpm(rpm.as_ref())
        };
        self.repo_index_selections = selections;
    }

    /// Build the variant projection state by replaying ops up to the current cursor.
    /// Used by validate_target to check variant state at the point of validation.
    fn build_variant_state(&self) -> VariantProjectionState {
        let mut state = variant_ops::seeded_state(&self.original);
        for entry in &self.timeline[..self.cursor] {
            let ops: &[RefinementOp] = match entry {
                TimelineEntry::Op(op) => std::slice::from_ref(op),
                TimelineEntry::Batch { ops } => ops.as_slice(),
                _ => continue,
            };
            for op in ops {
                match op {
                    RefinementOp::SelectVariant {
                        item_id, target, ..
                    } => {
                        variant_ops::apply_select(&mut state, item_id, target);
                    }
                    RefinementOp::EditVariant {
                        item_id,
                        content,
                        based_on,
                        ..
                    } => {
                        variant_ops::apply_edit(
                            &mut state,
                            item_id,
                            content,
                            based_on.as_ref(),
                            &self.original,
                        );
                    }
                    RefinementOp::DiscardVariant {
                        item_id, variant, ..
                    } => {
                        variant_ops::apply_discard(&mut state, item_id, variant, &self.original);
                    }
                    _ => {}
                }
            }
        }
        state
    }

    /// `NoopTarget` when `path` is a carriable machine-state entry whose
    /// `include` already equals `include`; nothing to say otherwise.
    fn check_machine_state_noop(&self, path: &str, include: bool) -> Result<(), RefineError> {
        let projected = self.project_snapshot();
        let is_machine_state = projected
            .config
            .as_ref()
            .and_then(|c| c.files.iter().find(|e| e.path == path))
            .is_some_and(|e| e.disposition.is_machine_state());
        let held = is_machine_state && config_path_included(&projected, path) == Some(include);
        if held {
            let state = if include { "included" } else { "left out" };
            return Err(RefineError::NoopTarget(format!(
                "machine-state file {path} is already {state}"
            )));
        }
        Ok(())
    }

    fn is_op_noop(&self, op: &RefinementOp) -> bool {
        let projected = self.project_snapshot();
        match op {
            RefinementOp::SetInclude {
                item_id, include, ..
            } => match item_id {
                ItemId::Package { name, arch } => projected
                    .rpm
                    .as_ref()
                    .and_then(|r| {
                        r.packages_added
                            .iter()
                            .find(|e| e.name == *name && e.arch == *arch)
                    })
                    .map(|e| e.disposition.is_included() == *include)
                    .unwrap_or(false),
                ItemId::Config { path } => config_path_included(&projected, path) == Some(*include),
                // ItemId::Group and ItemId::Repo are handled by
                // `check_group_noop`/`check_repo_noop`, called from `apply`
                // before this idempotency shortcut: a no-op on either is
                // refused (NoopTarget), never silently swallowed here (§ 3.2,
                // § 3.7). A history-reading check here (the former
                // `excluded_sections_at` lookup) cannot tell whether an op
                // changes a repo's members, which is exactly position 29's
                // bug (include-all-on-partial reads as already satisfied).
                //
                // Every other kind an op writes, with its cascade (a unit's
                // drop-ins, a cron job's generated units, a language
                // environment's variants): the op is replayed, as
                // `check_repo_noop` replays a repo op, and is a no-op when
                // the projection it leaves equals the current one. So an
                // op that changes no row, a cascaded child included,
                // records no timeline entry.
                ItemId::Unit { .. }
                | ItemId::DropIn { .. }
                | ItemId::DefaultTarget
                | ItemId::Quadlet { .. }
                | ItemId::Flatpak { .. }
                | ItemId::TunedSelection
                | ItemId::KernelArgument { .. }
                | ItemId::FcontextRule { .. }
                | ItemId::CronJob { .. }
                | ItemId::GeneratedTimer { .. }
                | ItemId::LanguageEnv { .. }
                | ItemId::NonRpm(_)
                | ItemId::Compose { .. }
                | ItemId::SelinuxPort { .. }
                | ItemId::ModuleStream { .. }
                | ItemId::VersionLock { .. }
                | ItemId::UnmanagedFile { .. } => {
                    projected == self.project_ops(std::slice::from_ref(op))
                }
                // Other item kinds: never noop for now
                _ => false,
            },
            // User ops are never noop — always replay to ensure correctness
            RefinementOp::SetLocalUserDelivery { .. } | RefinementOp::UserPassword(_) => false,
            // Aggregate ops are never noop — projection-derived state makes idempotency detection fragile
            RefinementOp::SelectVariant { .. }
            | RefinementOp::EditVariant { .. }
            | RefinementOp::DiscardVariant { .. } => false,
            RefinementOp::SetPackagePin { item_id, pinned } => {
                if let ItemId::LanguagePackage {
                    ecosystem,
                    env_path,
                    package,
                    version,
                } = item_id
                {
                    projected
                        .non_rpm_software
                        .as_ref()
                        .and_then(|nrs| {
                            nrs.items
                                .iter()
                                .find(|i| is_language_env_at(i, ecosystem, env_path))
                        })
                        .is_some_and(|item| {
                            // An unknown package is never a no-op.
                            let mut held = item
                                .packages
                                .iter()
                                .filter(|p| is_language_package(p, package, version))
                                .peekable();
                            held.peek().is_some() && held.all(|p| p.pinned == *pinned)
                        })
                } else {
                    false
                }
            }
            RefinementOp::SetBulkPackagePin {
                ecosystem,
                env_path,
                pinned,
            } => projected
                .non_rpm_software
                .as_ref()
                .and_then(|nrs| {
                    nrs.items
                        .iter()
                        .find(|i| is_language_env_at(i, ecosystem, env_path))
                })
                .map(|item| item.packages.iter().all(|p| p.pinned == *pinned))
                .unwrap_or(false),
        }
    }

    /// Refuses a group `SetInclude` that would change nothing (§ 3.7). The
    /// effective set is `packages_added` members that are actionable and not
    /// locked — the same definition `GroupInfo`'s effective counts and group
    /// render-state evaluation use (`group_state::effective_members`). An
    /// empty effective set and a set already at the requested state are both
    /// refused rather than silently accepted: `is_op_noop`'s old behavior of
    /// treating a missing rpm section (no members at all) as a no-op success
    /// is folded into this refusal too, via the empty-set branch below.
    fn check_group_noop(&self, name: &str, include: bool) -> Result<(), RefineError> {
        let Some(group) = self
            .installed_groups()
            .iter()
            .find(|g| g.name == name)
            .cloned()
        else {
            // Unknown group — validate_target already rejects this op.
            return Ok(());
        };

        let projected = self.project_snapshot();
        let packages_added: &[PackageEntry] = projected
            .rpm
            .as_ref()
            .map(|r| r.packages_added.as_slice())
            .unwrap_or(&[]);

        let effective = group_state::effective_members(packages_added, &group.members);

        if effective.is_empty() {
            let present_count = packages_added
                .iter()
                .filter(|p| group.members.contains(&p.name))
                .filter(|p| group_state::is_actionable(p))
                .count();
            let reason = if present_count > 0 {
                format!("all {present_count} members are locked")
            } else {
                "no package is attributed to it".to_string()
            };
            return Err(RefineError::NoopTarget(format!(
                "nothing to decide in '{name}': {reason}"
            )));
        }

        if effective
            .iter()
            .all(|p| p.disposition.is_included() == include)
        {
            let state = if include { "included" } else { "excluded" };
            return Err(RefineError::NoopTarget(format!(
                "all {} effective members of '{name}' are already {state}",
                effective.len()
            )));
        }

        // A `warn` member the switch would include is left unchanged
        // (`cascade_leaves_warn`). When only such members are left, the
        // switch moves nothing: refused, with the rows it would leave, so
        // the client can name them (spec § 9.1).
        let fleet = self.is_fleet();
        if effective.iter().all(|p| {
            p.disposition.is_included() == include
                || cascade_leaves_warn(&p.disposition, include, fleet)
        }) {
            return Err(RefineError::WarnRowsLeftUnchanged(
                effective
                    .iter()
                    .filter(|p| cascade_leaves_warn(&p.disposition, include, fleet))
                    .map(|p| package_item(p))
                    .collect(),
            ));
        }

        Ok(())
    }

    /// Refuses a repo `SetInclude` that changes nothing (§ 5.3 of the
    /// repo ownership spec). A repo is on when it is carried
    /// ([`RepoState::carried`]), as the UI's switch reads it, whatever its
    /// packages' state: an include of one that is on is refused, and any
    /// other include moves the decision, a file or a key. An exclude of a
    /// kept repo moves the decision. An exclude of one already excluded is
    /// replayed: the timeline up to the cursor with the op appended is
    /// projected, as `project_snapshot` projects the timeline, and the op
    /// is accepted when it moves an effective member or the disposition of
    /// any `rpm.repo_files` or `rpm.gpg_keys` entry. Members are read from
    /// the projection, never from history (position 29).
    fn check_repo_noop(&self, section_id: &str, include: bool) -> Result<(), RefineError> {
        let repo = self.repo_index.repo_identity(section_id);
        let state = self.repo_state(repo);
        if state.control == RepoControl::None {
            return Err(RefineError::NoopTarget(format!(
                "nothing to decide in '{section_id}': no effective member and no file or key \
                 the export can carry"
            )));
        }
        if include {
            // Off either way: the include moves the decision, or a file or
            // key the snapshot left out.
            if !state.carried() {
                return Ok(());
            }
            return Err(RefineError::NoopTarget(format!(
                "repo '{section_id}' is already kept, with its files and keys carried"
            )));
        }
        if state.kept {
            return Ok(());
        }
        let op = RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: section_id.to_owned(),
            },
            include,
            acknowledged: false,
        };
        if rpm_dispositions(&self.project_snapshot())
            != rpm_dispositions(&self.project_ops(std::slice::from_ref(&op)))
        {
            return Ok(());
        }
        Err(RefineError::NoopTarget(format!(
            "repo '{section_id}' is already excluded, with no effective member included and \
             nothing more to drop"
        )))
    }

    /// Apply one repo op to `snap` (§ 6.1): a repo whose switch cascades
    /// ([`RepoIndex::is_toggleable`]) sets its members; then, on exclude,
    /// every carriable entry the repo owns that no other section keeps
    /// ([`RepoIndex::kept_by`], read against `snap` before the op) is
    /// excluded, and on include every carriable entry it owns is included.
    /// A default repo file, a rejected key, a base-shipped key, a locked
    /// entry and one with no owner are never moved. The members' exclude
    /// is remembered in `memory` and restored by the next include
    /// (decision 56); a `warn` member the include leaves goes to `left`.
    #[allow(clippy::too_many_arguments)]
    fn apply_repo_op(
        &self,
        index: &RepoIndex,
        snap: &mut InspectionSnapshot,
        repo: &str,
        include: bool,
        excluded: &HashSet<String>,
        memory: &mut RepoMemory,
        left: &mut Vec<ItemId>,
    ) {
        let ownership = index.ownership();
        let owned = ownership.owned_by(&SectionId::new(repo));
        let moving: Vec<Destination> = owned
            .into_iter()
            .filter(|dest| include || index.kept_by(dest, excluded, snap).is_empty())
            .cloned()
            .collect();
        let Some(rpm) = snap.rpm.as_mut() else {
            return;
        };
        if index.is_toggleable(repo) {
            if !include {
                exclude_repo_packages(rpm, index, repo, memory);
            } else if let Some(opened) = self.original.rpm.as_ref() {
                include_repo_packages(rpm, opened, index, repo, self.is_fleet(), memory, left);
            }
        }
        for (kind, list) in [
            (OwnedKind::RepoFile, &mut rpm.repo_files),
            (OwnedKind::GpgKey, &mut rpm.gpg_keys),
        ] {
            for entry in list.iter_mut() {
                if Destination::new(&entry.path).is_ok_and(|d| moving.contains(&d))
                    && ownership.carriable(kind, entry)
                {
                    edit_include(&mut entry.disposition, include);
                }
            }
        }
    }

    /// The destination of every entry `repo` owns, carriable or not,
    /// sorted (§ 7.1).
    pub fn repo_owns(&self, repo: &str) -> Vec<String> {
        let repo = self.repo_index.repo_identity(repo);
        self.repo_index
            .ownership()
            .owned_by(&SectionId::new(repo))
            .into_iter()
            .map(|d| d.as_str().to_owned())
            .collect()
    }

    /// Every repo-owned destination, with its owners and what this export
    /// does with it (§ 7.1).
    pub fn repo_owned(&self) -> &[crate::types::RepoOwnedEntry] {
        &self.view().repo_owned
    }

    /// A repo's decision, carriage and control (§ 5.1), by
    /// `RepoIndex::repo_identity`. A repo the view has no state for has no
    /// control.
    pub fn repo_state(&self, repo: &str) -> RepoState {
        self.view()
            .repo_states
            .get(self.repo_index.repo_identity(repo))
            .copied()
            .unwrap_or_default()
    }

    /// Check whether a view directive is already active in the timeline
    /// (up to cursor). If so, applying it again is a no-op.
    fn is_directive_noop(&self, directive: &ViewDirective) -> bool {
        match directive {
            ViewDirective::UngroupGroup { group_name } => {
                self.timeline[..self.cursor].iter().any(|entry| {
                    matches!(
                        entry,
                        TimelineEntry::View(ViewDirective::UngroupGroup { group_name: name })
                            if name == group_name
                    )
                })
            }
        }
    }

    /// Returns the installed groups from the snapshot's RPM section,
    /// or an empty slice if none are present.
    fn installed_groups(&self) -> &[inspectah_core::types::rpm::InstalledGroup] {
        self.original
            .rpm
            .as_ref()
            .and_then(|r| r.installed_groups.as_deref())
            .unwrap_or(&[])
    }

    fn project_snapshot(&self) -> InspectionSnapshot {
        self.project_ops(&[])
    }

    /// The timeline up to the cursor projected onto the original snapshot,
    /// with `extra` appended: the projection an op or a batch would leave,
    /// which the no-op rules compare with the current one (§ 5.3).
    fn project_ops(&self, extra: &[RefinementOp]) -> InspectionSnapshot {
        self.project_ops_reporting(extra, &mut Vec::new())
    }

    /// [`Self::project_ops`], pushing to `left_unchanged` each `warn` row
    /// that `extra`, a repo cascade or a group switch, would have included
    /// and left unchanged (spec § 9.1, decision 33).
    fn project_ops_reporting(
        &self,
        extra: &[RefinementOp],
        left_unchanged: &mut Vec<ItemId>,
    ) -> InspectionSnapshot {
        self.project_history(&self.timeline[..self.cursor], extra, left_unchanged)
    }

    /// The projection of the defaults: an empty timeline replayed onto the
    /// original snapshot, as every projection is replayed.
    fn project_defaults(&self) -> InspectionSnapshot {
        self.project_history(&[], &[], &mut Vec::new())
    }

    /// `history` projected onto the original snapshot, with `extra`
    /// appended, as [`Self::project_ops_reporting`] describes.
    fn project_history(
        &self,
        history: &[TimelineEntry],
        extra: &[RefinementOp],
        left_unchanged: &mut Vec<ItemId>,
    ) -> InspectionSnapshot {
        let fleet = self.is_fleet();
        let mut snap = self.original.clone();
        // What each repo's exclude remembered, until its next include
        // (decision 56).
        let mut repo_memory = RepoMemory::new();
        let mut variant_state = variant_ops::seeded_state(&self.original);
        // The repos excluded so far in the replay, by
        // `RepoIndex::repo_identity`: a repo op reads keepers against the
        // decisions made before it, as every cascade rule reads the
        // projection at that point (§ 6.1).
        let mut excluded_repos: HashSet<String> = HashSet::new();
        // The repo index at this point of the replay, so a repo op reads
        // the sections and keys the selection at that point ships.
        let mut replay_index = ReplayRepoIndex::new(self);
        let timeline_ops = history.iter().flat_map(|entry| match entry {
            TimelineEntry::Op(op) => std::slice::from_ref(op),
            TimelineEntry::Batch { ops } => ops.as_slice(),
            TimelineEntry::View(_) => &[],
        });

        {
            let timeline_ops = timeline_ops.map(|op| (op, false));
            for (op, is_extra) in timeline_ops.chain(extra.iter().map(|op| (op, true))) {
                replay_index.observe(op);
                // Only the op being tried reports what it left.
                let mut discarded = Vec::new();
                let left: &mut Vec<ItemId> = if is_extra {
                    &mut *left_unchanged
                } else {
                    &mut discarded
                };
                match op {
                    RefinementOp::SetInclude {
                        item_id,
                        include,
                        acknowledged,
                    } => {
                        match item_id {
                            ItemId::Package { name, arch } => {
                                if let Some(ref mut rpm) = snap.rpm
                                    && let Some(pkg) = rpm
                                        .packages_added
                                        .iter_mut()
                                        .find(|e| e.name == *name && e.arch == *arch)
                                {
                                    // An unacknowledged include of a `warn`
                                    // package is recorded only while its
                                    // upload settles the warning
                                    // (`check_settled_include`). With the
                                    // upload gone or no longer matching,
                                    // the include leaves the row as a
                                    // cascade does: it never outlives the
                                    // upload.
                                    if !*acknowledged
                                        && cascade_leaves_warn(&pkg.disposition, *include, fleet)
                                        && !self.upload_settles(item_id)
                                    {
                                        continue;
                                    }
                                    edit_include(&mut pkg.disposition, *include);
                                }
                            }
                            // Every variant at the path: the include is the
                            // path's, and `carry_path_include` hands it to
                            // the selected variant after replay.
                            ItemId::Config { path } => {
                                if let Some(ref mut config) = snap.config {
                                    for entry in config.files.iter_mut().filter(|e| e.path == *path)
                                    {
                                        // An informational row is left as it is:
                                        // the op may be a stale `SetInclude`
                                        // replayed by `resume_from` from a session
                                        // autosaved before advisory toggles were
                                        // refused, and `resume_from` does not
                                        // re-validate per op. Rewriting a
                                        // modernization or cross-tree-symlink
                                        // finding as decided would copy the
                                        // flagged file into the image, since the
                                        // export reads this projection.
                                        edit_include(&mut entry.disposition, *include);
                                    }
                                }
                            }
                            ItemId::Repo { path: section_id } => {
                                // The one repo the target names, by its
                                // exact spelling: `[site]` and `[SITE]` are
                                // two repos, and a toggle reaches only the
                                // packages, files and keys of its own.
                                let repo_index = replay_index.current();
                                let repo = repo_index.repo_identity(section_id).to_owned();
                                if *include {
                                    excluded_repos.remove(&repo);
                                } else {
                                    excluded_repos.insert(repo.clone());
                                }
                                self.apply_repo_op(
                                    repo_index,
                                    &mut snap,
                                    &repo,
                                    *include,
                                    &excluded_repos,
                                    &mut repo_memory,
                                    left,
                                );
                            }
                            ItemId::Unit { unit } => {
                                if let Some(ref mut services) = snap.units {
                                    if let Some(svc) = services
                                        .state_changes
                                        .iter_mut()
                                        .find(|s| s.unit().name() == unit)
                                    {
                                        edit_include(&mut svc.disposition, *include);
                                    }
                                    // Symmetric cascade: toggling a unit cascades
                                    // to all drop-ins for that unit.
                                    for dropin in services
                                        .drop_ins
                                        .iter_mut()
                                        .filter(|d| d.unit == unit.as_str())
                                    {
                                        edit_include(&mut dropin.disposition, *include);
                                    }
                                }
                            }
                            ItemId::DefaultTarget => {
                                if let Some(target) = snap
                                    .units
                                    .as_mut()
                                    .and_then(|units| units.default_target.as_mut())
                                {
                                    edit_include(&mut target.disposition, *include);
                                }
                            }
                            ItemId::DropIn { path } => {
                                if let Some(ref mut services) = snap.units {
                                    for dropin in
                                        services.drop_ins.iter_mut().filter(|d| d.path == *path)
                                    {
                                        edit_include(&mut dropin.disposition, *include);
                                    }
                                }
                            }
                            ItemId::Quadlet { path } => {
                                if let Some(ref mut containers) = snap.containers {
                                    for quadlet in containers
                                        .quadlet_units
                                        .iter_mut()
                                        .filter(|q| q.path == *path)
                                    {
                                        edit_include(&mut quadlet.disposition, *include);
                                    }
                                }
                            }
                            ItemId::Flatpak {
                                app_id,
                                remote,
                                branch,
                            } => {
                                if let Some(ref mut containers) = snap.containers
                                    && let Some(flatpak) =
                                        containers.flatpak_apps.iter_mut().find(|f| {
                                            f.app_id == *app_id
                                                && f.remote == *remote
                                                && f.branch == *branch
                                        })
                                {
                                    edit_include(&mut flatpak.disposition, *include);
                                }
                            }
                            ItemId::TunedSelection => {
                                if let Some(ref mut kb) = snap.kernel_boot {
                                    edit_include(&mut kb.tuned_disposition, *include);
                                }
                            }
                            ItemId::KernelArgument { name } => {
                                if let Some(row) = variant_ops::kernel_argument_mut(&mut snap, name)
                                {
                                    edit_include(&mut row.disposition, *include);
                                }
                            }
                            // The merged rule is the most prevalent value's
                            // (spec § 6.8), so an include ships that value.
                            ItemId::FcontextRule { key } => {
                                if let Some(disposition) = snap
                                    .selinux
                                    .as_mut()
                                    .and_then(|se| {
                                        se.fcontext_rules
                                            .iter_mut()
                                            .find(|r| r.key().as_ref() == Some(key))
                                    })
                                    .and_then(FcontextRule::disposition_mut)
                                {
                                    edit_include(disposition, *include);
                                }
                            }
                            ItemId::Group { name } => {
                                // Fan out: apply include/exclude to ALL package
                                // members of the named group (all arches).
                                let member_names: Vec<String> = self
                                    .installed_groups()
                                    .iter()
                                    .find(|g| g.name == *name)
                                    .map(|g| g.members.clone())
                                    .unwrap_or_default();
                                if let Some(ref mut rpm) = snap.rpm {
                                    for pkg in &mut rpm.packages_added {
                                        if member_names.contains(&pkg.name) {
                                            // Locked members stay excluded,
                                            // and a `warn` member is never
                                            // included by the switch.
                                            cascade_include(pkg, *include, fleet, left);
                                        }
                                    }
                                }
                            }
                            // § 8: the cron job's units go and come back with
                            // it. A locked unit stays excluded.
                            ItemId::CronJob { path } => {
                                if let Some(ref mut sched) = snap.scheduled_tasks {
                                    if let Some(cron) =
                                        sched.cron_jobs.iter_mut().find(|c| c.path == *path)
                                    {
                                        edit_include(&mut cron.disposition, *include);
                                    }
                                    for unit in sched
                                        .generated_timer_units
                                        .iter_mut()
                                        .filter(|u| u.generated_from(path))
                                    {
                                        edit_include(&mut unit.disposition, *include);
                                    }
                                }
                            }
                            ItemId::GeneratedTimer { name } => {
                                if let Some(ref mut sched) = snap.scheduled_tasks {
                                    for unit in sched
                                        .generated_timer_units
                                        .iter_mut()
                                        .filter(|u| u.name == *name)
                                    {
                                        edit_include(&mut unit.disposition, *include);
                                    }
                                }
                            }
                            // Every variant here; on a fleet aggregate
                            // `materialize_language_env_variants` then
                            // hands the include to one variant, after any
                            // selection replayed before or after this op.
                            ItemId::LanguageEnv { ecosystem, path } => {
                                if let Some(ref mut nrs) = snap.non_rpm_software {
                                    for item in nrs
                                        .items
                                        .iter_mut()
                                        .filter(|i| is_language_env_at(i, ecosystem, path))
                                    {
                                        edit_include(&mut item.disposition, *include);
                                    }
                                }
                                variant_ops::apply_language_env_include(
                                    &mut variant_state,
                                    ecosystem,
                                    path,
                                    *include,
                                );
                            }
                            // Every entry at the path, as for a config
                            // path: on a fleet `carry_path_include` then
                            // leaves the include on the selected entry
                            // alone. No cascade: the per-directory switch
                            // sends one op per file (§ 9.1).
                            ItemId::UnmanagedFile { path } => {
                                if let Some(ref mut unmanaged) = snap.unmanaged_files {
                                    for file in
                                        unmanaged.items.iter_mut().filter(|f| f.path == *path)
                                    {
                                        edit_include(&mut file.disposition, *include);
                                    }
                                }
                            }
                            // Every entry with the identity, so on a fleet
                            // every variant of the merged item; an entry
                            // that shares only the name is another item.
                            ItemId::NonRpm(identity) => {
                                if let Some(ref mut nrs) = snap.non_rpm_software {
                                    for item in
                                        nrs.items.iter_mut().filter(|i| i.identity() == *identity)
                                    {
                                        edit_include(&mut item.disposition, *include);
                                    }
                                }
                            }
                            // Every variant at the path; on a fleet
                            // `carry_path_include` then leaves the include
                            // on the selected one alone.
                            ItemId::Compose { path } => {
                                if let Some(ref mut containers) = snap.containers {
                                    for compose in containers
                                        .compose_files
                                        .iter_mut()
                                        .filter(|c| c.path == *path)
                                    {
                                        edit_include(&mut compose.disposition, *include);
                                    }
                                }
                            }
                            ItemId::SelinuxPort { protocol_port } => {
                                if let Some(ref mut selinux) = snap.selinux {
                                    for label in selinux
                                        .port_labels
                                        .iter_mut()
                                        .filter(|l| port_label_key(l) == *protocol_port)
                                    {
                                        edit_include(&mut label.disposition, *include);
                                    }
                                }
                            }
                            ItemId::ModuleStream { module_stream } => {
                                if let Some(ref mut rpm) = snap.rpm {
                                    for stream in rpm.module_streams.iter_mut().filter(|m| {
                                        format!("{}:{}", m.module_name, m.stream) == *module_stream
                                    }) {
                                        edit_include(&mut stream.disposition, *include);
                                    }
                                }
                            }
                            ItemId::VersionLock { name_arch } => {
                                if let Some(ref mut rpm) = snap.rpm {
                                    for lock in rpm
                                        .version_locks
                                        .iter_mut()
                                        .filter(|l| format!("{}.{}", l.name, l.arch) == *name_arch)
                                    {
                                        edit_include(&mut lock.disposition, *include);
                                    }
                                }
                            }
                            // Phase 2-3 item kinds: not yet handled
                            _ => {}
                        }
                    }
                    RefinementOp::SetLocalUserDelivery { delivery } => {
                        if let Some(ref mut ug) = snap.users_groups {
                            ug.local_user_delivery = *delivery;
                        }
                    }
                    RefinementOp::UserPassword(pw_op) => {
                        match pw_op {
                            UserPasswordOp::New { username, hash } => {
                                if let Some(ref mut ug) = snap.users_groups
                                    && let Some(user) = ug.users.iter_mut().find(|u| {
                                        u.get("name").and_then(|v| v.as_str()) == Some(username)
                                    })
                                    && let Some(m) = user.as_object_mut()
                                {
                                    m.insert(
                                        "password_choice".to_string(),
                                        serde_json::json!("new"),
                                    );
                                    if let Some(h) = hash {
                                        m.insert("password_hash".to_string(), serde_json::json!(h));
                                    }
                                }
                            }
                            UserPasswordOp::None { username } => {
                                if let Some(ref mut ug) = snap.users_groups
                                    && let Some(user) = ug.users.iter_mut().find(|u| {
                                        u.get("name").and_then(|v| v.as_str()) == Some(username)
                                    })
                                    && let Some(m) = user.as_object_mut()
                                {
                                    m.insert(
                                        "password_choice".to_string(),
                                        serde_json::json!("none"),
                                    );
                                    // CLEAR password_hash
                                    m.remove("password_hash");
                                }
                            }
                            UserPasswordOp::Preserve { username } => {
                                // CRITICAL: Restore the ORIGINAL hash from self.original,
                                // not the projected state. This handles New -> Preserve correctly.
                                let original_hash = self
                                    .original
                                    .users_groups
                                    .as_ref()
                                    .and_then(|ug| {
                                        ug.users.iter().find(|u| {
                                            u.get("name").and_then(|v| v.as_str()) == Some(username)
                                        })
                                    })
                                    .and_then(|u| u.get("password_hash"))
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());

                                if let Some(ref mut ug) = snap.users_groups
                                    && let Some(user) = ug.users.iter_mut().find(|u| {
                                        u.get("name").and_then(|v| v.as_str()) == Some(username)
                                    })
                                    && let Some(m) = user.as_object_mut()
                                {
                                    m.insert(
                                        "password_choice".to_string(),
                                        serde_json::json!("preserve"),
                                    );
                                    match original_hash {
                                        Some(h) => {
                                            m.insert(
                                                "password_hash".to_string(),
                                                serde_json::json!(h),
                                            );
                                        }
                                        None => {
                                            m.remove("password_hash");
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Aggregate variant ops: accumulate into projection state
                    RefinementOp::SelectVariant {
                        item_id, target, ..
                    } => {
                        variant_ops::apply_select(&mut variant_state, item_id, target);
                        if let ItemId::RepoFile { path } = item_id
                            && let Some(rpm) = snap.rpm.as_mut()
                        {
                            variant_ops::select_repo_file(rpm, path, target);
                        }
                    }
                    RefinementOp::EditVariant {
                        item_id,
                        content,
                        based_on,
                        ..
                    } => {
                        variant_ops::apply_edit(
                            &mut variant_state,
                            item_id,
                            content,
                            based_on.as_ref(),
                            &self.original,
                        );
                    }
                    RefinementOp::DiscardVariant {
                        item_id, variant, ..
                    } => {
                        variant_ops::apply_discard(
                            &mut variant_state,
                            item_id,
                            variant,
                            &self.original,
                        );
                    }
                    RefinementOp::SetPackagePin { item_id, pinned } => {
                        if let ItemId::LanguagePackage {
                            ecosystem,
                            env_path,
                            package,
                            version,
                        } = item_id
                            && let Some(ref mut nrs) = snap.non_rpm_software
                            && let Some(item) = nrs
                                .items
                                .iter_mut()
                                .find(|i| is_language_env_at(i, ecosystem, env_path))
                        {
                            for pkg in item
                                .packages
                                .iter_mut()
                                .filter(|p| is_language_package(p, package, version))
                            {
                                pkg.pinned = *pinned;
                            }
                        }
                    }
                    RefinementOp::SetBulkPackagePin {
                        ecosystem,
                        env_path,
                        pinned,
                    } => {
                        if let Some(ref mut nrs) = snap.non_rpm_software
                            && let Some(item) = nrs
                                .items
                                .iter_mut()
                                .find(|i| is_language_env_at(i, ecosystem, env_path))
                        {
                            for pkg in &mut item.packages {
                                pkg.pinned = *pinned;
                            }
                        }
                    }
                }
            } // for op in ops
        }

        // Materialize variant projection state into the snapshot
        variant_ops::materialize_variants(&mut snap, &variant_state);
        // One included variant per path, the selected one: the renderer
        // reads dispositions, not `variant_selection`.
        variant_ops::carry_path_include(&mut snap);
        // The selected variant's ownership and mode are what ship.
        variant_ops::ship_variant_ownership(&mut snap, &variant_state);

        // If refine-time ops introduced sensitivity (e.g. NewPassword),
        // upgrade the snapshot's redaction_state and sensitive_snapshot flag.
        if !self.original.sensitive_snapshot {
            let has_new_password = snap
                .users_groups
                .as_ref()
                .map(|ug| {
                    ug.users.iter().any(|u| {
                        let choice = u
                            .get("password_choice")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let has_hash = u
                            .get("password_hash")
                            .and_then(|v| v.as_str())
                            .map(|s| !s.is_empty())
                            .unwrap_or(false);
                        choice == "new" && has_hash
                    })
                })
                .unwrap_or(false);

            if has_new_password {
                snap.sensitive_snapshot = true;

                match &snap.redaction_state {
                    Some(RedactionState::FullyRedacted {
                        redacted_by,
                        config_hash,
                    }) => {
                        snap.redaction_state = Some(RedactionState::SensitiveRetained {
                            redacted_by: redacted_by.clone(),
                            config_hash: config_hash.clone(),
                            unresolved_count: 0,
                            unresolved_hints: Vec::new(),
                        });
                    }
                    Some(RedactionState::PartiallyRedacted {
                        redacted_by,
                        config_hash,
                        unresolved_count,
                        unresolved_hints,
                    }) => {
                        snap.redaction_state = Some(RedactionState::SensitiveRetained {
                            redacted_by: redacted_by.clone(),
                            config_hash: config_hash.clone(),
                            unresolved_count: *unresolved_count,
                            unresolved_hints: unresolved_hints.clone(),
                        });
                    }
                    _ => {} // Already SensitiveRetained or other state
                }
            }
        }

        inspectah_pipeline::defaults::exclude_timers_of_excluded_cron_jobs(&mut snap);

        // § 3.3: a repo-enabling package whose serving repo definition
        // this export no longer carries is demoted to the repo-less
        // rendering. It runs here because the include decisions it reads
        // are the projection's, and because the view keys the upload
        // control off the annotation it sets.
        //
        // One `InstallRepos` serves both passes, built with no proved
        // upload as each decides before proof: it reads every repo file,
        // from the session's memo, and this runs on every projection.
        // Sharing it is safe because
        // the set reads include decisions, repo files and staging, and the
        // demotion writes only the repo-less annotation, while the hold
        // reads the set before it changes any include decision.
        let repos = InstallRepos::with_parses(&snap, &VerifiedUploads::new(), &self.repo_parses);
        inspectah_pipeline::render::repo_enabling::demote_lost_routes(&mut snap, &repos);

        // A unit owner carried by default that may pull in a package from
        // a repo this projection excludes is held on it, and carried again
        // once the repo is back. The include decisions it reads are the
        // projection's, as above; one the operator made, through the
        // package, its repo or a group, stands.
        inspectah_pipeline::render::not_carried::hold_owners_losing_a_repo(
            &mut snap,
            &repos,
            &self.packages_included_explicitly_with(history, extra),
        );

        snap
    }

    /// The `name.arch` ids of the packages the operator included
    /// explicitly: those whose last `SetInclude` in the active op stack
    /// that reaches them includes them, whether it names the package or a
    /// group it is a member of. Turning a repo off clears its packages and
    /// turning it on again brings back the ones it cleared, so it adds no
    /// package the operator did not choose. Each op reaches the packages
    /// the projection applies it to.
    fn packages_included_explicitly(&self) -> OperatorIncludes {
        self.packages_included_explicitly_with(&self.timeline[..self.cursor], &[])
    }

    /// [`Self::packages_included_explicitly`] over `history` in place of
    /// the active op stack, with `extra` appended, as
    /// [`Self::project_history`] replays them.
    fn packages_included_explicitly_with(
        &self,
        history: &[TimelineEntry],
        extra: &[RefinementOp],
    ) -> OperatorIncludes {
        let mut included = HashSet::new();
        let Some(rpm) = self.original.rpm.as_ref() else {
            return OperatorIncludes::default();
        };
        let id_of = |pkg: &PackageEntry| canonical_package_id(&pkg.name, &pkg.arch);
        let timeline_ops = history.iter().flat_map(|entry| match entry {
            TimelineEntry::Op(op) => std::slice::from_ref(op),
            TimelineEntry::Batch { ops } => ops.as_slice(),
            TimelineEntry::View(_) => &[],
        });
        // Each repo op reaches the packages it reached in the projection's
        // replay: read under the repo index in force when it was made.
        let mut replay_index = ReplayRepoIndex::new(self);
        // What each repo's exclude cleared, until its next include.
        let mut cleared: HashMap<String, Vec<String>> = HashMap::new();
        {
            for op in timeline_ops.chain(extra) {
                replay_index.observe(op);
                let RefinementOp::SetInclude {
                    item_id, include, ..
                } = op
                else {
                    continue;
                };
                let reached: Vec<String> = match item_id {
                    ItemId::Package { name, arch } => vec![canonical_package_id(name, arch)],
                    ItemId::Repo { path: section_id } => {
                        let index = replay_index.current();
                        let repo = index.repo_identity(section_id);
                        if !index.is_toggleable(repo) {
                            continue;
                        }
                        if *include {
                            cleared.remove(repo).unwrap_or_default()
                        } else {
                            let reached: Vec<String> = rpm
                                .packages_added
                                .iter()
                                .filter(|p| package_attributed_to_repo(p, index, repo))
                                .map(id_of)
                                .collect();
                            cleared.entry(repo.to_owned()).or_insert_with(|| {
                                reached
                                    .iter()
                                    .filter(|id| included.contains(*id))
                                    .cloned()
                                    .collect()
                            });
                            reached
                        }
                    }
                    ItemId::Group { name } => {
                        let members: Vec<String> = self
                            .installed_groups()
                            .iter()
                            .find(|g| g.name == *name)
                            .map(|g| g.members.clone())
                            .unwrap_or_default();
                        rpm.packages_added
                            .iter()
                            .filter(|p| members.contains(&p.name))
                            .filter(|p| p.disposition.is_decided())
                            .map(id_of)
                            .collect()
                    }
                    _ => continue,
                };
                for id in reached {
                    if *include {
                        included.insert(id);
                    } else {
                        included.remove(&id);
                    }
                }
            }
        }
        OperatorIncludes::new(included)
    }

    /// Each repo's decision, carriage and control (§ 5.1, § 5.2), for every
    /// section a repo file defines and every identity a package is
    /// attributed to, keyed by `RepoIndex::repo_identity`.
    ///
    /// - `Full` for a toggleable repo with an effective member or a
    ///   carriable entry.
    /// - `CarriageOnly` for a repo that is not toggleable and owns a
    ///   carriable entry, when it can keep one (it is enabled in a file
    ///   that defines it, or host-disabled with an attributed package), or
    ///   when it owns a carriable entry no `Full` repo or repo of that
    ///   first kind owns: every carriable entry has a control that can drop
    ///   it.
    /// - `None` otherwise.
    fn compute_repo_states(
        &self,
        projected: &InspectionSnapshot,
        effective: &BTreeMap<String, RepoEffective>,
    ) -> BTreeMap<String, RepoState> {
        let index = &self.repo_index;
        let ownership = index.ownership();
        let excluded = self.excluded_sections_at(projected);
        let empty = RpmSection::default();
        let original = self.original.rpm.as_ref().unwrap_or(&empty);
        let now = projected.rpm.as_ref().unwrap_or(&empty);

        // Carriable destinations, judged on the original snapshot (owned,
        // not locked, not default, rejected or base-shipped), with whether
        // the projection includes every carriable entry there.
        let mut carriable: BTreeMap<Destination, bool> = BTreeMap::new();
        for (kind, before, after) in [
            (OwnedKind::RepoFile, &original.repo_files, &now.repo_files),
            (OwnedKind::GpgKey, &original.gpg_keys, &now.gpg_keys),
        ] {
            for (entry, projected_entry) in before.iter().zip(after) {
                if !ownership.carriable(kind, entry) {
                    continue;
                }
                let Ok(dest) = Destination::new(&entry.path) else {
                    continue;
                };
                *carriable.entry(dest).or_insert(true) &= projected_entry.disposition.is_included();
            }
        }

        let mut ids: BTreeSet<String> = index.sections().map(|s| s.as_str().to_owned()).collect();
        ids.extend(effective.keys().cloned());
        let attributed: HashSet<&str> = original
            .packages_added
            .iter()
            .map(|p| index.repo_identity(&p.source_repo))
            .collect();
        let enabled_somewhere: HashSet<&str> = ownership
            .entries()
            .flat_map(|(_, e)| e.owners.iter())
            .filter(|o| o.enabled)
            .map(|o| o.section.as_str())
            .collect();

        let carriable_owned = |id: &str| -> Vec<&Destination> {
            ownership
                .owned_by(&SectionId::new(id))
                .into_iter()
                .filter(|d| carriable.contains_key(*d))
                .collect()
        };
        let mut controls: BTreeMap<String, RepoControl> = BTreeMap::new();
        for id in &ids {
            let owns_carriable = !carriable_owned(id).is_empty();
            let members = effective.get(id).map_or(0, |e| e.member_count);
            let control = if index.is_toggleable(id) {
                if members > 0 || owns_carriable {
                    RepoControl::Full
                } else {
                    RepoControl::None
                }
            } else if owns_carriable
                && (enabled_somewhere.contains(id.as_str()) || attributed.contains(id.as_str()))
            {
                RepoControl::CarriageOnly
            } else {
                RepoControl::None
            };
            controls.insert(id.clone(), control);
        }
        // Second clause: an owner of a carriable entry no controlled repo
        // owns gets a carriage-only switch for it.
        let first_pass = controls.clone();
        for id in &ids {
            if controls[id] != RepoControl::None {
                continue;
            }
            let orphaned = carriable_owned(id).into_iter().any(|dest| {
                ownership.get(dest).is_some_and(|e| {
                    e.owners.iter().all(|o| {
                        first_pass
                            .get(o.section.as_str())
                            .is_none_or(|c| *c == RepoControl::None)
                    })
                })
            });
            if orphaned {
                controls.insert(id.clone(), RepoControl::CarriageOnly);
            }
        }

        ids.into_iter()
            .map(|id| {
                let owned = carriable_owned(&id);
                let state = RepoState {
                    control: controls[&id],
                    kept: !excluded.contains(&id),
                    carriage_count: owned.len(),
                    carriage_included: owned.iter().filter(|d| carriable[**d]).count(),
                };
                (id, state)
            })
            .collect()
    }

    /// One entry per destination of `rpm.repo_files` and `rpm.gpg_keys`
    /// (§ 7.1): who owns it, every path spelling the snapshot records at
    /// it, and what this export does with it, read from the projected
    /// dispositions and the stager's plan for that snapshot.
    fn compute_repo_owned(
        &self,
        projected: &InspectionSnapshot,
        states: &BTreeMap<String, RepoState>,
    ) -> Vec<crate::types::RepoOwnedEntry> {
        use crate::types::{
            NoOwnerCause, RepoKeeper, RepoOwnedEntry, RepoOwnedExport, RepoOwnedKind, RepoOwner,
        };
        use inspectah_pipeline::render::configtree::{StagedFileKind, staged_writes};
        let Some(rpm) = projected.rpm.as_ref() else {
            return Vec::new();
        };
        let index = &self.repo_index;
        let excluded = self.excluded_sections_at(projected);
        let staged = staged_writes(projected);
        let redacted = inspectah_pipeline::render::repo_owned::redacted_repo_files(projected);
        let mut out = Vec::new();
        for (dest, owned) in index.ownership().entries() {
            let (kind, list) = match owned.kind {
                OwnedKind::RepoFile => (RepoOwnedKind::RepoFile, &rpm.repo_files),
                OwnedKind::GpgKey => (RepoOwnedKind::GpgKey, &rpm.gpg_keys),
            };
            let entries: Vec<&inspectah_core::types::rpm::RepoFile> = list
                .iter()
                .filter(|e| Destination::new(&e.path).is_ok_and(|d| d == *dest))
                .collect();
            let Some(first) = entries.first() else {
                continue;
            };
            let mut recorded_paths: BTreeSet<String> =
                entries.iter().map(|e| e.path.clone()).collect();
            recorded_paths.extend(
                projected
                    .config
                    .iter()
                    .flat_map(|c| &c.files)
                    .filter(|f| {
                        f.shadowed_by
                            == Some(inspectah_core::types::config::ConfigShadow::Repositories)
                            && Destination::new(&f.path).is_ok_and(|d| d == *dest)
                    })
                    .map(|f| f.path.clone()),
            );
            let owners: Vec<RepoOwner> = owned
                .sections()
                .into_iter()
                .map(|section| {
                    let state = states.get(section.as_str()).copied().unwrap_or_default();
                    RepoOwner {
                        section_id: section.as_str().to_owned(),
                        control: state.control,
                        kept: !excluded.contains(section.as_str()),
                    }
                })
                .collect();
            let export = if let Some(reason) = first.rejected {
                RepoOwnedExport::Rejected { reason }
            } else if first.is_default_repo {
                RepoOwnedExport::DefaultRepoFile
            } else if let Some(package) = &first.shipped_by_base {
                RepoOwnedExport::BaseImage {
                    package: package.clone(),
                }
            } else if owners.is_empty() {
                RepoOwnedExport::NoOwner {
                    cause: match &first.aggregate {
                        Some(prevalence) => NoOwnerCause::Fleet {
                            hosts: prevalence.hosts.clone(),
                            redacted_repo_files: redacted.clone(),
                        },
                        None => NoOwnerCause::Redacted {
                            repo_files: redacted.clone(),
                        },
                    },
                }
            } else if !entries.iter().any(|e| e.disposition.is_included()) {
                RepoOwnedExport::NotShipped
            } else if let Some(write) = staged.writes.get(dest)
                && matches!(
                    write.source,
                    StagedFileKind::RepoFile | StagedFileKind::GpgKey
                )
            {
                let any_owner_excluded = owners.iter().any(|o| !o.kept);
                let kept_by = if any_owner_excluded {
                    index
                        .kept_by(dest, &excluded, projected)
                        .into_iter()
                        .map(|k| RepoKeeper {
                            section_id: k.section.as_str().to_owned(),
                            enablerepo_package: k.enablerepo_package,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                RepoOwnedExport::Ships { kept_by }
            } else {
                let reason = staged
                    .withheld
                    .iter()
                    .find(|(d, ..)| d == dest)
                    .map(|(d, _, why)| why.describe(d))
                    .unwrap_or_else(|| "the stager does not write it".to_owned());
                RepoOwnedExport::Withheld { reason }
            };
            out.push(RepoOwnedEntry {
                destination: dest.as_str().to_owned(),
                recorded_paths: recorded_paths.into_iter().collect(),
                kind,
                owners,
                export,
                ownership: crate::projection::row_ownership(projected, dest.as_str()),
            });
        }
        out
    }

    /// Compute the set of section IDs that are currently excluded based on the
    /// active op stack. A SetInclude(Repo, false) adds to the set, SetInclude(Repo, true) removes.
    ///
    /// Keyed by [`RepoIndex::repo_identity`], so a target spelled as the
    /// lone case variant of a section still matches that section, while
    /// `[site]` and `[SITE]` stay two entries. Each op is read under the
    /// repo index in force when it was made ([`ReplayRepoIndex`]), as the
    /// projection replays it, so the controls and the export agree on which
    /// repos are excluded.
    fn excluded_sections_at(&self, _snap: &InspectionSnapshot) -> HashSet<String> {
        let mut excluded = HashSet::new();
        let mut replay_index = ReplayRepoIndex::new(self);
        for entry in &self.timeline[..self.cursor] {
            let ops: &[RefinementOp] = match entry {
                TimelineEntry::Op(op) => std::slice::from_ref(op),
                TimelineEntry::Batch { ops } => ops.as_slice(),
                _ => continue,
            };
            for op in ops {
                replay_index.observe(op);
                if let RefinementOp::SetInclude {
                    item_id: ItemId::Repo { path: section_id },
                    include,
                    ..
                } = op
                {
                    let repo = replay_index.current().repo_identity(section_id);
                    if *include {
                        excluded.remove(repo);
                    } else {
                        excluded.insert(repo.to_owned());
                    }
                }
            }
        }
        excluded
    }

    fn recompute_view(&mut self) {
        self.repo_parses.clear();
        self.settled_uploads = settled_uploads(&self.original, self.upload_dir_canon.as_deref());
        self.refresh_repo_index();
        let projected = self.project_snapshot();
        // Every part of the view that asks what the image installs reads
        // the uploads the export would prove, so the view, the preview
        // and the export cannot disagree about an upload. The verification
        // is the export's, minus the copy; its handles are dropped with
        // `proved` on the next line.
        let (proved, _warnings) =
            prove_staged_uploads(self.upload_dir_canon.as_deref(), &projected);
        let verified = verified_uploads(&proved);
        drop(proved);
        let mut all_packages = classify_packages(&projected);
        let mut config_files = classify_configs(&projected);
        // Machine-state rows are decided in the view's own list, never as
        // configuration rows, so the section's stats and its bulk
        // controls never count or reach them.
        config_files.retain(|c| !c.entry.disposition.is_machine_state());

        // The classifier re-derives include/locked from package metadata,
        // which overwrites user ops (e.g., anaconda Tier 4 always sets
        // include=true). Restore the projected snapshot's include/locked
        // values so user SetInclude ops are respected.
        if let Some(ref rpm) = projected.rpm {
            for pkg in &mut all_packages {
                if let Some(entry) = rpm
                    .packages_added
                    .iter()
                    .find(|e| e.name == pkg.entry.name && e.arch == pkg.entry.arch)
                {
                    pkg.entry.disposition = entry.disposition.clone();
                }
            }
        }

        // Aggregate triage scoring (when in aggregate mode).
        if let RefineMode::Aggregate(ref ctx) = self.refine_mode {
            for pkg in &mut all_packages {
                let item_id = ItemId::Package {
                    name: pkg.entry.name.clone(),
                    arch: pkg.entry.arch.clone(),
                };
                let prevalence_count = pkg
                    .entry
                    .aggregate
                    .as_ref()
                    .map(|f| f.count.max(0) as u32)
                    .unwrap_or(0);
                let prevalence_total = pkg
                    .entry
                    .aggregate
                    .as_ref()
                    .map(|f| f.total.max(0) as u32)
                    .unwrap_or(ctx.total_hosts as u32);
                let aggregate_tag = crate::aggregate::classify::classify_aggregate_bucket(
                    ctx,
                    &item_id,
                    pkg.triage.bucket(),
                    pkg.triage.primary_reason.clone(),
                    prevalence_count,
                    prevalence_total,
                );
                pkg.triage.triage = aggregate_tag.triage;
            }
            for cfg in &mut config_files {
                let item_id = ItemId::Config {
                    path: cfg.entry.path.clone(),
                };
                let prevalence_count = cfg
                    .entry
                    .aggregate
                    .as_ref()
                    .map(|f| f.count.max(0) as u32)
                    .unwrap_or(0);
                let prevalence_total = cfg
                    .entry
                    .aggregate
                    .as_ref()
                    .map(|f| f.total.max(0) as u32)
                    .unwrap_or(ctx.total_hosts as u32);
                let aggregate_tag = crate::aggregate::classify::classify_aggregate_bucket(
                    ctx,
                    &item_id,
                    cfg.triage.bucket(),
                    cfg.triage.primary_reason.clone(),
                    prevalence_count,
                    prevalence_total,
                );
                cfg.triage.triage = aggregate_tag.triage;
            }
        }

        // Build a set of packages that were normalized to include=false at
        // construction time (non-leaf Tier 2 dependencies). These are hidden
        // from the triage view because dnf resolves them automatically.
        // Packages the user explicitly excluded via ops remain visible so
        // the user can undo the exclusion.
        //
        // In aggregate mode, non-universal items arrive with include=false from
        // the aggregate merge layer — those are NOT hidden here because they
        // should remain visible but unchecked. The merge layer tags them with
        // aggregate prevalence data, so we can distinguish them from normalized deps.
        let is_aggregate = matches!(self.refine_mode, RefineMode::Aggregate(_));
        // A repo-less package whose RPM the build needs from the operator,
        // or already has from them, keeps its row through both filters
        // below, whatever its default and leaf status: the row carries the
        // upload button, and without one an upload the server accepts has
        // nowhere to be sent from. `@commandline` packages are listed
        // anyway, as Investigate; this covers the ones the classifier
        // files by their repo name, a repo the host keeps disabled whose
        // `.repo` file the export cannot install from, or a lost repo,
        // such as one whose source redaction removed. The annotation is
        // the condition: a package on a lost repo that nothing annotated
        // installed by name on the host, and an excluded one stays a
        // dependency like any other. A disabled repo the export installs
        // from takes no upload. Building the routes parses every repo
        // file, so a host with no annotated package skips it.
        let takes_upload: HashSet<String> = projected
            .rpm
            .as_ref()
            .filter(|rpm| {
                rpm.packages_added
                    .iter()
                    .any(|pkg| !pkg.repoless_annotation.is_empty())
            })
            .map(|rpm| {
                let repos = InstallRepos::with_parses(&projected, &verified, &self.repo_parses);
                rpm.packages_added
                    .iter()
                    .filter(|pkg| {
                        !pkg.repoless_annotation.is_empty()
                            && matches!(
                                route_for(rpm, &repos, pkg),
                                PackageRoute::Repoless
                                    | PackageRoute::Upload(_)
                                    | PackageRoute::LostRepo(_)
                            )
                    })
                    .map(|pkg| canonical_package_id(&pkg.name, &pkg.arch))
                    .collect()
            })
            .unwrap_or_default();
        let hidden_deps: HashSet<(&str, &str)> = self
            .original
            .rpm
            .as_ref()
            .map(|r| {
                r.packages_added
                    .iter()
                    .filter(|p| {
                        if p.disposition.is_included() {
                            return false;
                        }
                        // An exclusion an operator made, read back from a
                        // refined export, is a user exclusion: it stays
                        // visible, as one made in this session does.
                        if matches!(p.disposition, Disposition::Decided { edited: true, .. }) {
                            return false;
                        }
                        // In aggregate mode, skip packages excluded by the merge
                        // layer's prevalence narrowing — those should remain
                        // visible but unchecked.
                        if is_aggregate
                            && let Some(ref fp) = p.aggregate
                            && fp.count < fp.total
                        {
                            return false;
                        }
                        // Nor a fleet package some host installed
                        // explicitly: its row shows how many hosts did, and
                        // why the others did not (spec § 6.3, § 9.2).
                        !(is_aggregate
                            && p.aggregate
                                .as_ref()
                                .and_then(|fp| fp.explicit_on)
                                .is_some_and(|n| n > 0))
                    })
                    .map(|p| (p.name.as_str(), p.arch.as_str()))
                    .collect()
            })
            .unwrap_or_default();

        let explicit = self.packages_included_explicitly();
        let original_package_includes: HashMap<(&str, &str), bool> = self
            .original
            .rpm
            .as_ref()
            .map(|r| {
                r.packages_added
                    .iter()
                    .map(|pkg| {
                        (
                            (pkg.name.as_str(), pkg.arch.as_str()),
                            opened_include(pkg, &explicit),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Snapshot classified include/locked state before all_packages is
        // consumed by into_iter(). Used below to sync the projected snapshot
        // for Containerfile preview rendering.
        let classified_state: Vec<(String, Disposition)> = all_packages
            .iter()
            .map(|p| {
                (
                    canonical_package_id(&p.entry.name, &p.entry.arch),
                    p.entry.disposition.clone(),
                )
            })
            .collect();

        let packages: Vec<_> = all_packages
            .into_iter()
            .filter(|p| {
                // Platform plumbing packages (grub2-*, shim-*, etc.) are
                // unconditionally excluded, locked, and provide no user
                // signal. Hide them from the refine view entirely.
                if p.triage.primary_reason == TriageReason::PackagePlatformPlumbing {
                    return false;
                }

                // Only filter out packages that were normalized to include=false
                // at construction AND are still false after ops AND are not
                // NeedsReview. These are non-leaf Tier 2 dependencies the
                // operator never needs to see. User-excluded packages (include
                // was true originally) stay visible. Tier 3 (NeedsReview)
                // items stay visible even though they default to include=false.
                if !p.entry.disposition.is_included()
                    && hidden_deps.contains(&(p.entry.name.as_str(), p.entry.arch.as_str()))
                    && p.triage.bucket() != TriageBucket::Investigate
                    && !takes_upload.contains(&canonical_package_id(&p.entry.name, &p.entry.arch))
                {
                    return false;
                }
                true
            })
            .collect();

        // Filter to leaf packages when authoritative leaf data is available for
        // a single-host snapshot. Preserve NeedsReview packages and any package
        // whose include state the operator explicitly changed so the view/stats
        // stay honest.
        let packages = if let Some(rpm) = projected.rpm.as_ref() {
            // Step 1: ALWAYS filter baseline-suppressed (independent of leaf data)
            let baseline_suppressed_set: HashSet<&str> = rpm
                .baseline_suppressed
                .as_ref()
                .map(|v| v.iter().map(|s| s.as_str()).collect())
                .unwrap_or_default();

            let packages: Vec<_> = if !baseline_suppressed_set.is_empty() {
                packages
                    .into_iter()
                    .filter(|pkg| {
                        let package_id =
                            canonical_package_id(pkg.entry.name.as_str(), pkg.entry.arch.as_str());
                        !baseline_suppressed_set.contains(package_id.as_str())
                    })
                    .collect()
            } else {
                packages
            };

            // Step 2: THEN apply leaf filter if available (single-host only —
            // aggregate mode uses prevalence-based intersection instead).
            if !is_aggregate && let Some(leaf_names) = rpm.leaf_packages.as_ref() {
                let leaf_set: HashSet<&str> = leaf_names.iter().map(|s| s.as_str()).collect();
                // Auto packages that own an enabled unit are carried by
                // default, so the operator sees them beside the leaves, as
                // one held on a lost repo that the operator included is:
                // the export names it then.
                let unit_owners = named_unit_owners_with_parses(
                    &projected,
                    &verified,
                    &explicit,
                    &self.repo_parses,
                );

                // Ungrouped group members must bypass the leaf filter so they
                // appear as individual packages after ungrouping. Without this,
                // non-leaf group members vanish when their group is dissolved.
                let ungrouped_member_names: HashSet<&str> = self
                    .installed_groups()
                    .iter()
                    .filter(|g| {
                        self.timeline[..self.cursor].iter().any(|entry| {
                            matches!(
                                entry,
                                TimelineEntry::View(ViewDirective::UngroupGroup { group_name })
                                    if *group_name == g.name
                            )
                        })
                    })
                    .flat_map(|g| g.members.iter().map(|m| m.as_str()))
                    .collect();

                packages
                    .into_iter()
                    .filter(|pkg| {
                        let package_id =
                            canonical_package_id(pkg.entry.name.as_str(), pkg.entry.arch.as_str());

                        let original_include = original_package_includes
                            .get(&(pkg.entry.name.as_str(), pkg.entry.arch.as_str()))
                            .copied()
                            .unwrap_or(pkg.entry.disposition.is_included());

                        leaf_set.contains(package_id.as_str())
                            || unit_owners.contains(&package_id)
                            || takes_upload.contains(&package_id)
                            || pkg.triage.bucket() == TriageBucket::Investigate
                            || pkg.entry.disposition.is_included() != original_include
                            || ungrouped_member_names.contains(pkg.entry.name.as_str())
                    })
                    .collect()
            } else {
                packages
            }
        } else {
            packages
        };

        // Apply the classified include/locked state to the projected snapshot
        // so the Containerfile preview matches the view.
        let mut projected = projected;
        if let Some(rpm) = &mut projected.rpm {
            let state_map: std::collections::HashMap<&str, &Disposition> = classified_state
                .iter()
                .map(|(key, disposition)| (key.as_str(), disposition))
                .collect();
            for pkg in &mut rpm.packages_added {
                let key = canonical_package_id(&pkg.name, &pkg.arch);
                if let Some(disposition) = state_map.get(key.as_str()) {
                    pkg.disposition = (*disposition).clone();
                }
            }
        }

        // The effective members: present in `packages_added` and effective
        // (`group_state::is_effective_member` — actionable and not locked),
        // evaluated BEFORE any display filter (baseline-suppressed, leaf).
        // This is the same predicate `check_group_noop` and `GroupInfo`'s
        // effective counts use via `group_state::effective_members`. The
        // group states below read every added row instead, before any
        // display filter too, so a member hidden from the view still counts
        // (item 1.9) and a locked member keeps its group from rendering.
        let effective_packages: Vec<PackageEntry> = projected
            .rpm
            .as_ref()
            .map(|r| {
                r.packages_added
                    .iter()
                    .filter(|p| group_state::is_effective_member(p))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        // Repo effective-member counts (§ 3.2), for each repo's control and
        // `RepoGroupInfo`'s counts, computed from the same
        // `effective_packages` pool groups use above -- present, actionable,
        // not locked, before any display filter. `listed` compares against
        // `packages`, the filtered list the view actually shows.
        let visible_ids: HashSet<String> = packages
            .iter()
            .map(|p| canonical_package_id(&p.entry.name, &p.entry.arch))
            .collect();
        // Keyed by `RepoIndex::repo_identity`, the identity a repo toggle
        // reaches its packages by, so the counts and the cascade agree.
        let mut repo_effective: BTreeMap<String, RepoEffective> = BTreeMap::new();
        let suppressed: HashSet<&String> = projected
            .rpm
            .iter()
            .flat_map(|rpm| rpm.baseline_suppressed.iter().flatten())
            .collect();
        for pkg in &effective_packages {
            if pkg.source_repo.is_empty() {
                continue;
            }
            let entry = repo_effective
                .entry(self.repo_index.repo_identity(&pkg.source_repo).to_owned())
                .or_default();
            entry.member_count += 1;
            let id = canonical_package_id(&pkg.name, &pkg.arch);
            if visible_ids.contains(&id) {
                entry.listed += 1;
                if pkg.disposition.is_included() {
                    entry.listed_included += 1;
                }
            } else if !suppressed.contains(&id) && is_unlisted_dependency(pkg) {
                entry.dependencies += 1;
            }
        }

        let repo_states = self.compute_repo_states(&projected, &repo_effective);
        let repo_owned = self.compute_repo_owned(&projected, &repo_states);

        let mut group_states = HashMap::new();

        for group in self.installed_groups() {
            // 1. Check if this group was ungrouped via a ViewDirective.
            let ungrouped = self.timeline[..self.cursor].iter().any(|entry| {
                matches!(
                    entry,
                    TimelineEntry::View(ViewDirective::UngroupGroup { group_name })
                        if *group_name == group.name
                )
            });

            // 2. Find the most recent group-level SetInclude op for this group.
            //    Scan backwards from cursor for efficiency.
            let mut group_excluded = false;
            let mut last_group_op_index: Option<usize> = None;
            let mut last_group_op_include = true;

            'group_scan: for (i, entry) in self.timeline[..self.cursor].iter().enumerate().rev() {
                let ops: &[RefinementOp] = match entry {
                    TimelineEntry::Op(op) => std::slice::from_ref(op),
                    TimelineEntry::Batch { ops } => ops.as_slice(),
                    _ => continue,
                };
                for op in ops {
                    if let RefinementOp::SetInclude {
                        item_id: ItemId::Group { name },
                        include,
                        ..
                    } = op
                        && *name == group.name
                    {
                        last_group_op_index = Some(i);
                        last_group_op_include = *include;
                        group_excluded = !*include;
                        break 'group_scan;
                    }
                }
            }

            // 3. Build divergent overrides: individual package ops AFTER the
            //    most recent group op whose include value DIVERGES from
            //    the group op's direction. Per-group, not global.
            let mut divergent_overrides: HashSet<String> = HashSet::new();

            if let Some(group_op_idx) = last_group_op_index {
                for entry in &self.timeline[group_op_idx + 1..self.cursor] {
                    let ops: &[RefinementOp] = match entry {
                        TimelineEntry::Op(op) => std::slice::from_ref(op),
                        TimelineEntry::Batch { ops } => ops.as_slice(),
                        _ => continue,
                    };
                    for op in ops {
                        if let RefinementOp::SetInclude {
                            item_id: ItemId::Package { name, .. },
                            include,
                            ..
                        } = op
                            && group.members.contains(name)
                            && *include != last_group_op_include
                        {
                            divergent_overrides.insert(name.clone());
                        }
                    }
                }
            }

            let ctx = GroupEvalContext {
                group,
                packages: projected
                    .rpm
                    .as_ref()
                    .map_or(&[][..], |r| &r.packages_added[..]),
                ungrouped,
                group_excluded,
                divergent_overrides: &divergent_overrides,
            };

            group_states.insert(group.name.clone(), derive_group_state(&ctx));
        }

        // The preview renders from the uploads proved above, so it and
        // the export cannot disagree about which packages get a `COPY`.
        self.cached_render_context = Some(RenderContext {
            group_states,
            verified_uploads: verified,
            operator_includes: explicit,
            excluded_repos: self.excluded_sections_at(&projected).into_iter().collect(),
        });

        // Preview must use the SAME root derivation as export, so both
        // render from the same roots and `COPY` inputs. The Containerfiles
        // match byte for byte only when the export also renders with this
        // render context (`render_refine_export`). The config tree
        // materializer computes the actual directory structure (which
        // includes repo files, GPG keys, firewall zones, etc. beyond
        // config.files). We materialize to a tempdir, read the roots, render
        // the Containerfile, then drop the tempdir.
        let preview_dir = tempfile::tempdir().expect("tempdir for preview");
        let materialized_roots = inspectah_pipeline::render::configtree::write_config_tree(
            &projected,
            preview_dir.path(),
            &self.render_context().verified_uploads,
        )
        .unwrap_or_default();
        let original_includes: std::collections::HashMap<String, bool> = original_package_includes
            .iter()
            .map(|((n, a), &inc)| (canonical_package_id(n, a), inc))
            .collect();
        // The packages the preview names come from the same render, so a
        // count read from them agrees with the Containerfile the operator
        // sees and exports.
        let (containerfile_preview, packages_named) = render_containerfile_with_names(
            &projected,
            Some(&materialized_roots),
            &original_includes,
            self.cached_render_context.as_ref(),
            &self.repo_parses,
        );
        drop(preview_dir);

        let stats = RefineStats {
            sections: vec![
                SectionStats::from_dispositions(
                    SectionKind::Package,
                    packages.iter().map(|p| &p.entry.disposition),
                ),
                SectionStats::from_dispositions(
                    SectionKind::Config,
                    config_files.iter().map(|c| &c.entry.disposition),
                ),
            ],
            needs_review_count: packages
                .iter()
                .filter(|p| p.triage.bucket() == TriageBucket::Investigate)
                .count()
                + config_files
                    .iter()
                    .filter(|c| c.triage.bucket() == TriageBucket::Investigate)
                    .count(),
            ops_applied: self.cursor,
            can_undo: self.can_undo(),
            can_redo: self.can_redo(),
        };

        self.cached_view = Some(RefinedView {
            packages,
            config_files,
            containerfile_preview,
            stats,
            repo_effective,
            repo_states,
            repo_owned,
            packages_named,
            generation: self.generation,
        });

        self.cached_decisions = Some(crate::projection::project_decisions(self));
    }

    /// Returns the decision projection for the current session state.
    /// Panics if called before `recompute_view()` has run.
    pub fn decisions(&self) -> &crate::projection::DecisionProjection {
        self.cached_decisions
            .as_ref()
            .expect("decisions projection is always computed after new() or mutation")
    }

    /// Projects the reference sections from the current session state,
    /// computed on every call.
    ///
    /// The source is `snapshot_projected()`, the same state
    /// `render_refine_export` renders from, so a row that shows a
    /// decision shows the one the export acts on (§ 3.9). It is not
    /// cached: the value changes with every mutation, and a cache here
    /// is what let a Kernel & Boot row keep reporting an include state
    /// the export had already dropped.
    ///
    /// What installs from an upload is read from the uploads the view
    /// proved ([`RefineSession::render_context`]), as the export reads its
    /// own.
    pub fn reference(&self) -> crate::projection::ReferenceProjection {
        crate::projection::project_reference(
            &self.snapshot_projected(),
            &self.render_context().verified_uploads,
        )
    }
}

/// Write a fleet's alternative variants under `aggregate/variants/`, as
/// the aggregate command writes them. A path that would leave `out` is an
/// untrusted snapshot.
fn write_aggregate_variants(snap: &InspectionSnapshot, out: &Path) -> Result<(), RefineError> {
    inspectah_pipeline::render::aggregate_variants::write_aggregate_variants(snap, out).map_err(
        |e| {
            // The error names a path from the snapshot.
            if e.kind() == std::io::ErrorKind::InvalidData {
                RefineError::UntrustedSnapshot(sanitize_path_for_log(&e.to_string()))
            } else {
                std::io::Error::new(e.kind(), sanitize_path_for_log(&e.to_string())).into()
            }
        },
    )
}

/// The one directory in the export that carries RPM payload, named once
/// because step 2e, step 2f and the top-level allowlist must agree on it.
const REPOLESS_DIR: &str = "repoless-packages";

/// The source tarball prefix that routes an entry into [`REPOLESS_DIR`].
const REPOLESS_PREFIX: &str = "repoless-packages/";

/// The export directory that carries unmanaged-file payload.
const UNMANAGED_DIR: &str = "unmanaged";

/// The source tarball prefix that routes an entry into [`UNMANAGED_DIR`].
const UNMANAGED_PREFIX: &str = "unmanaged/";

/// The source tarball prefix of a fleet's payload store, which a fleet's
/// export carries unchanged.
const STORE_PREFIX: &str = "aggregate/unmanaged/";

/// Extract `unmanaged/` and `repoless-packages/` from the source scan
/// tarball into the export directory, filtering by include flags from the
/// projected snapshot. Only files whose corresponding snapshot entry has
/// `include == true` are extracted. An unmanaged payload the scan staged
/// under `base-links/` (below a directory the base holds as a link) is
/// extracted there.
///
/// For a fleet (a snapshot with `aggregate_meta`) `unmanaged/` is not
/// extracted; the payload store under `aggregate/unmanaged/` is carried
/// instead, every entry, for `stage_fleet_unmanaged` to stage from.
/// Held to `limits`, and a [`read_archive`] visitor: the reader checks every member, whatever
/// this routes, so a source tarball the reader refuses fails the export
/// even where the export takes nothing from the refused member. A refusal
/// of the source, by the reader or by the routing here, is
/// [`RefineError::ArchiveSafety`]; a write below `out` that fails is
/// [`RefineError::TarballError`].
pub(crate) fn extract_payload_dirs_with_limits(
    source_tarball: &Path,
    snap: &InspectionSnapshot,
    verified: &VerifiedUploads,
    out: &Path,
    limits: &ArchiveLimits,
) -> Result<(), RefineError> {
    // The mode each extracted payload is staged with.
    let modes = PayloadModes::of(snap, verified);
    let fleet = snap.aggregate_meta.is_some();

    // Each included unmanaged path to extract, with the export directory
    // the scan staged its payload under ([`payload_dir`]): `unmanaged/`,
    // or `base-links/` below a directory the base holds as a link.
    // Tarball stores paths relative to the root (no leading slash).
    let included_unmanaged: HashMap<String, &'static str> = snap
        .unmanaged_files
        .as_ref()
        .map(|s| {
            s.items
                .iter()
                .filter(|f| f.disposition.is_included() && unmanaged_file_withheld(f).is_none())
                .map(|f| {
                    (
                        f.path.trim_start_matches('/').to_string(),
                        payload_dir(snap, f),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    // Build set of carried repo-less RPM filenames: every cached RPM the
    // scan staged, included or not, as the scan's `write_cached_rpms`
    // stages it. An excluded one has no `COPY`; it is carried so the
    // export can be refined again and include it, and so an untouched
    // export equals the scan tarball (convergence spec § 12.2).
    //
    // `uploaded` is excluded, and that is the ownership rule (position 31):
    // an uploaded package's `repoless-packages/` entry is written by step
    // 2f from the staged file, so nothing here may write that path first,
    // whatever entry type the source tarball holds at it. `set_uploaded`
    // leaves `repoless_cached` true as well, so the filter has to name
    // `uploaded` to say this.
    //
    // A NEVRA built from four snapshot fields is only a filename when the
    // allowlist says so; one that is not never reaches the allowlist, and
    // the renderer refuses it on the same test.
    //
    // Only the repo-less route copies a cached RPM. A package that installs
    // from its host-disabled repo has no `COPY` naming the file, so it is
    // not extracted, whatever the source tarball holds.
    // The aggregate command writes a fleet's tarball from the same set.
    let carried_repoless =
        inspectah_pipeline::render::repoless::carried_cached_rpms(snap, verified);

    // Every write below goes through the confinement primitives: the
    // reader's ordinary-components-only path, one member per path and no
    // member below a non-directory, real directories as every ancestor on
    // disk, and `create_new` on the leaf. Symlink targets are not
    // restricted -- the collector records unmanaged link targets as the
    // host holds them, absolute or relative -- because nothing here writes
    // through a link; the packer preserves one rather than following it.
    read_archive(
        source_tarball,
        limits,
        |member| -> Result<(), RefineError> {
            // Below the top directory, as the reader gives it.
            let dest_rel = member.rel();
            let rel_owned = dest_rel.as_path().to_string_lossy().into_owned();
            let rel = rel_owned.as_str();
            let shown = || sanitize_path_for_log(rel);

            // An unmanaged payload is under `unmanaged/`, or under `base-links/`
            // beside the configuration files the config tree writes there.
            let payload = rel
                .strip_prefix(UNMANAGED_PREFIX)
                .map(|file_rel| (UNMANAGED_DIR, file_rel))
                .or_else(|| {
                    rel.strip_prefix(BASE_LINKS_DIR)
                        .and_then(|r| r.strip_prefix('/'))
                        .map(|file_rel| (BASE_LINKS_DIR, file_rel))
                });
            if let Some((dir, file_rel)) = payload {
                // A fleet stages `unmanaged/` from its store, not from here.
                if file_rel.is_empty() || fleet {
                    return Ok(());
                }
                // The render's decision, asked of the entry's own path too, so
                // no spelling of a withheld path is extracted. Under
                // `base-links/` only the payloads the scan staged there are
                // extracted: the config tree writes the rest.
                if included_unmanaged.get(file_rel) != Some(&dir)
                    || unmanaged_withheld(file_rel).is_some()
                {
                    return Ok(());
                }
                // An unmanaged file legitimately can be a symlink.
            } else if let Some(filename) = rel.strip_prefix(REPOLESS_PREFIX) {
                if filename.is_empty() {
                    return Ok(());
                }
                // Allowlisted or not: an entry that names more than one
                // ordinary component fails the export rather than being
                // skipped, because a source tarball holding one is not a
                // tarball this wrote.
                if !is_single_normal_component(filename) {
                    return Err(RefineError::ArchiveSafety(format!(
                        "source tarball entry escapes {REPOLESS_DIR}: {}",
                        shown()
                    )));
                }
                if !carried_repoless.contains(filename) {
                    return Ok(());
                }
                // A cached RPM is a regular file. A link at an allowlisted name
                // would make the export's member a pointer at something the
                // scan chose, so it fails the export rather than being
                // followed or silently dropped.
                if !matches!(member, Member::Regular { .. }) {
                    return Err(RefineError::ArchiveSafety(format!(
                        "source tarball entry in {REPOLESS_DIR} is not a regular file: {}",
                        shown()
                    )));
                }
            } else if let Some(key) = rel.strip_prefix(STORE_PREFIX)
                && fleet
            {
                if key.is_empty() {
                    return Ok(());
                }
                // Every store file the aggregate command writes is a regular
                // file named by a digest. Anything else fails the export: a
                // source tarball holding one is not a tarball it wrote.
                let not_ours = |what: &str| {
                    RefineError::ArchiveSafety(format!(
                        "source tarball entry in {FLEET_PAYLOAD_STORE_DIR} {what}: {}",
                        shown()
                    ))
                };
                if !inspectah_pipeline::render::unmanaged::is_store_key(key) {
                    return Err(not_ours("is not named by a digest"));
                }
                if !matches!(member, Member::Regular { .. }) {
                    return Err(not_ours("is not a regular file"));
                }
            } else {
                return Ok(());
            }

            let confined_io = |e: std::io::Error| {
                RefineError::TarballError(format!(
                    "extract {}: {}",
                    shown(),
                    sanitize_path_for_log(&e.to_string())
                ))
            };
            create_confined_dir(out, dest_rel.parent()).map_err(confined_io)?;
            let dest = out.join(dest_rel.as_path());
            match member {
                Member::Directory { .. } => {
                    create_confined_dir(out, dest_rel).map_err(confined_io)?;
                }
                Member::Symlink { target, .. } => {
                    // Preserve the link rather than dereferencing it. `symlink`
                    // fails on an existing leaf rather than replacing it.
                    std::os::unix::fs::symlink(target, &dest).map_err(confined_io)?;
                }
                Member::Regular { mode, data, .. } => {
                    // `create_new` refuses an existing leaf, including a
                    // symlink, dangling or not, rather than following it.
                    let mut options = std::fs::OpenOptions::new();
                    options.write(true).create_new(true);
                    // A carried store file is created as the aggregate command
                    // creates it; staging reads its mode where the ownership
                    // plan has none for the path.
                    if dest_rel.as_path().starts_with(FLEET_PAYLOAD_STORE_DIR) {
                        use std::os::unix::fs::OpenOptionsExt;
                        options.mode(STORE_FILE_MODE);
                    }
                    let mut outfile = options.open(&dest).map_err(confined_io)?;
                    // A read failure here is reported by the reader as its own.
                    std::io::copy(data, &mut outfile).map_err(confined_io)?;
                    // The packer ships an unmanaged payload with this copy's
                    // permission bits: the plan's for this export, which may
                    // narrow the member's, never widen it.
                    if let Some(image_path) = [UNMANAGED_DIR, BASE_LINKS_DIR]
                        .iter()
                        .find_map(|dir| dest_rel.as_path().strip_prefix(dir).ok())
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let mode = modes.mode(&image_path.to_string_lossy(), mode);
                        outfile
                            .set_permissions(std::fs::Permissions::from_mode(mode))
                            .map_err(confined_io)?;
                    }
                }
            }
            Ok(())
        },
    )?;
    // Each directory made under `unmanaged/` gets the plan's mode once
    // every payload is written, as the scan's bundler sets it. A fleet's
    // `unmanaged/` is staged, and its modes set, by `stage_fleet_unmanaged`.
    if !fleet {
        // No tarball holds a link under `unmanaged/`, so each included
        // link's parent directory is made here, as the bundler stages it:
        // an untouched export holds the scan's directories, and a link
        // the scan excluded gets the directory a scan that included it
        // stages.
        for link in snap
            .unmanaged_files
            .iter()
            .flat_map(|s| &s.items)
            .filter(|f| {
                f.file_type == inspectah_core::types::nonrpm::FileType::Symlink
                    && f.disposition.is_included()
                    && unmanaged_file_withheld(f).is_none()
                    && payload_dir(snap, f) == UNMANAGED_DIR
            })
        {
            let rel = format!("{UNMANAGED_DIR}/{}", link.path.trim_start_matches('/'));
            let shown = sanitize_path_for_log(&link.path);
            let rel = confined_rel(&rel).map_err(|v| {
                RefineError::UntrustedSnapshot(format!(
                    "the unmanaged link {shown} cannot be staged: {}",
                    sanitize_path_for_log(&v.to_string())
                ))
            })?;
            create_confined_dir(out, rel.parent()).map_err(|e| {
                RefineError::TarballError(format!(
                    "stage the directory of {shown}: {}",
                    sanitize_path_for_log(&e.to_string())
                ))
            })?;
        }
        let directory_modes =
            inspectah_pipeline::render::configtree::DirectoryModes::of(snap, verified);
        for tree in [UNMANAGED_DIR, BASE_LINKS_DIR] {
            directory_modes.apply(&out.join(tree)).map_err(|e| {
                RefineError::TarballError(format!(
                    "stage {tree}: {}",
                    sanitize_path_for_log(&e.to_string())
                ))
            })?;
        }
    }
    Ok(())
}

/// Why a staged upload could not be proved fit to export.
///
/// Every variant is a refusal to export, never a reason to fall back on
/// something else: the package demotes, and the export response says so.
/// None of them carries any part of `cache_path` -- the snapshot supplied
/// that string and the export does not echo it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the entry records no staged path")]
    NoCachePath,
    #[error("the staged path names no file, or its name is not UTF-8")]
    NoBasename,
    #[error("the staged filename is not one the allowlist admits: {0}")]
    Name(#[from] inspectah_core::rpm_filename::NameError),
    #[error("the staged path's parent is not the prepared upload directory")]
    OutsideUploadDir,
    #[error("nothing is staged under that name")]
    Missing,
    #[error("what is staged under that name is not a regular file")]
    NotRegularFile,
    #[error("the staged file was replaced between the check and the open")]
    Replaced,
    #[error("the staged file could not be read")]
    Unreadable,
    #[error("the staged file is not a readable binary RPM")]
    NotBinaryRpm,
    #[error("the staged file's RPM header names another package")]
    OtherPackage,
}

/// A staged upload proved fit to export, with the handle the copy reads.
///
/// The handle, not the path, is what makes step 5 of the verification
/// worth anything: re-opening by name at copy time would reopen whatever
/// arrived in the gap.
struct ProvedUpload {
    /// The package's name and arch, its key in [`VerifiedUploads`].
    key: (String, String),
    upload: VerifiedUpload,
    file: std::fs::File,
}

/// Whether `opened` is a regular file and the same one `before`
/// described, by `(dev, ino)`.
///
/// Step 5 of [`verify_staged_upload`] is the only caller, and the input
/// that makes it say `false` -- a rename landing between the
/// `symlink_metadata` and the `open` -- cannot be staged by a test. The
/// predicate is extracted so that the comparison itself can be: a branch
/// no test reaches is a branch nobody can tell is working, and deleting
/// this check used to leave the whole suite green.
fn is_same_regular_file(before: &std::fs::Metadata, opened: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    opened.file_type().is_file() && (opened.dev(), opened.ino()) == (before.dev(), before.ino())
}

/// Prove that `pkg`'s recorded staged upload is a regular file inside the
/// prepared upload directory, under a name the allowlist admits.
///
/// The order matters and § 3.3 fixes it:
///
/// 1. the entry records a staged path at all;
/// 2. its basename passes the staged-name allowlist, yielding the
///    [`StagedName`] the renderer and the copy both name;
/// 3. the *parent* canonicalizes to the prepared upload directory --
///    the parent only, since canonicalizing the whole path would follow a
///    final symlink and prove a claim about the wrong file;
/// 4. the path is rebuilt as `upload_dir_canon/basename`, from two
///    independently proved pieces rather than from the snapshot's string,
///    and `symlink_metadata` must report a regular file there;
/// 5. the file is opened and the *handle* is `fstat`ed: same `(dev, ino)`
///    as step 4 and still a regular file, which is what closes the
///    check-to-copy race on the final component;
/// 6. the RPM header is read through that handle and must name the
///    package's `name.arch`, and the handle is rewound for the copy. The
///    upload handler checked the same at staging; this catches a file
///    changed between staging and this read, and its header gives the
///    version the Containerfile names.
///
/// What the handle does and does not do: it stops a rename or a new file
/// at the staged name from redirecting the header read or the copy to
/// other content. It does not stop a process with write access to the
/// staged file from rewriting that same file in place after step 6, so
/// the bytes copied can differ from the header read. Who can do that is
/// set by the staged file's own permissions, not by anything here.
///
/// **Step 3's `canonicalize` result is never used as a path.** It is a
/// predicate and nothing else: the path steps 4 and 5 act on is rebuilt
/// from `upload_dir_canon`, which the session proved, and `basename`,
/// which the allowlist proved. That is what makes the 3-to-4 window a
/// non-issue -- whatever the recorded parent resolves to between the two,
/// no part of it reaches the rebuilt path, so the only thing a race there
/// can change is whether the entry is refused, never which file is
/// copied. The 4-to-5 window is the one that needed closing, and step 5
/// is what closes it.
///
/// Steps 4 and 5 overlap, and it is worth saying where they do not: a
/// symlink at the staged name is caught twice, since step 5's `(dev, ino)`
/// comparison sees the target's pair rather than the link's (verified by
/// removing step 4's check and watching the symlink case still refuse).
/// What step 4 catches alone is a *non-symlink* that is not a regular
/// file -- a fifo planted under a staged name would make step 5's
/// `File::open` block, so the refusal has to happen before the open, not
/// after it. Step 5's own unique input is a replacement inside the
/// 4-to-5 window, which no test can stage; [`is_same_regular_file`] is
/// extracted so that the logic is testable even though the race is not.
fn verify_staged_upload(
    upload_dir_canon: &Path,
    pkg: &PackageEntry,
) -> Result<ProvedUpload, Refusal> {
    let recorded = Path::new(pkg.cache_path.as_deref().ok_or(Refusal::NoCachePath)?);

    let basename = recorded
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(Refusal::NoBasename)?;
    let basename = inspectah_core::rpm_filename::StagedName::parse(basename)?;

    // FIXME: this `canonicalize` runs on the path the *snapshot* chose,
    // so a `cache_path` under a hung network mount blocks here and step
    // 4 never runs -- the same class of defect as a fifo at the staged
    // name, reachable without needing anywhere writable. The small fix
    // (compare the recorded parent lexically against the two spellings
    // the session itself writes) changes what § 3.3 fixed as a
    // "resolves to" test into an "is spelled as" one and makes the
    // refusal depend on `upload_dir` never being reassigned, so it is
    // filed rather than taken here. See the Task 14 fix round.
    let parent = recorded
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .ok_or(Refusal::OutsideUploadDir)?;
    if parent != upload_dir_canon {
        return Err(Refusal::OutsideUploadDir);
    }

    let proved = upload_dir_canon.join(basename.as_str());
    let before = match std::fs::symlink_metadata(&proved) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Refusal::Missing),
        Err(_) => return Err(Refusal::Unreadable),
    };
    if !before.file_type().is_file() {
        return Err(Refusal::NotRegularFile);
    }

    let file = std::fs::File::open(&proved).map_err(|_| Refusal::Unreadable)?;
    let opened = file.metadata().map_err(|_| Refusal::Unreadable)?;
    if !is_same_regular_file(&before, &opened) {
        return Err(Refusal::Replaced);
    }

    // Read from the staged file's header, never from the snapshot's
    // `uploaded_version`, which arrives from the scanned host and is not
    // evidence of what the staged file actually is.
    let identity = read_identity(&file).map_err(|_| Refusal::NotBinaryRpm)?;
    if identity.name() != pkg.name || identity.arch() != pkg.arch {
        return Err(Refusal::OtherPackage);
    }
    std::io::Seek::rewind(&mut &file).map_err(|_| Refusal::Unreadable)?;
    let uploaded_version = uploaded_version_of(pkg, &identity);

    Ok(ProvedUpload {
        key: (pkg.name.clone(), pkg.arch.clone()),
        upload: VerifiedUpload {
            canonical: canonical_package_id(&pkg.name, &pkg.arch),
            basename,
            uploaded_version,
        },
        file,
    })
}

/// The most bytes the package id in a not-verified failure may take,
/// after sanitizing. The id is `name.arch` from the snapshot, whose
/// length an imported snapshot chooses; twenty unbounded ones would pass
/// the 8 KB a proxy may drop a header at, which is what the header's cap
/// exists to prevent. Real ids are well under this.
const NOT_VERIFIED_ID_MAX: usize = 128;

/// The warning an export response carries for a package that claimed a
/// staged upload the export could not prove.
fn not_verified_warning(pkg: &PackageEntry) -> ExportWarning {
    ExportWarning::failure(format!(
        "{}: staged RPM not verified, not exported",
        sanitize_bounded(
            &canonical_package_id(&pkg.name, &pkg.arch),
            NOT_VERIFIED_ID_MAX
        )
    ))
}

/// Prove the staged upload of every included package that claims one.
///
/// Returns the proved uploads and one warning per package that claimed an
/// upload this could not prove. The Containerfile preview runs this too
/// and keeps only the map, which is what stops the preview promising a
/// `COPY` the export will not write.
///
/// `upload_dir_canon` is `None` when no upload directory has been
/// prepared, and then nothing verifies: a snapshot that arrives with
/// `uploaded: true` already set gets no `COPY` on that say-so.
fn prove_staged_uploads(
    upload_dir_canon: Option<&Path>,
    snap: &InspectionSnapshot,
) -> (Vec<ProvedUpload>, Vec<ExportWarning>) {
    let mut proved = Vec::new();
    let mut warnings = Vec::new();
    let Some(rpm) = snap.rpm.as_ref() else {
        return (proved, warnings);
    };
    for pkg in &rpm.packages_added {
        // An upload is only ever matched to a repo-less package, and the
        // annotation is what puts a verified upload on the upload route
        // (`route_for`), so every upload proved here is one the
        // Containerfile copies.
        if !pkg.uploaded || !pkg.disposition.is_included() || pkg.repoless_annotation.is_empty() {
            continue;
        }
        match upload_dir_canon.ok_or(Refusal::OutsideUploadDir) {
            Ok(canon) => match verify_staged_upload(canon, pkg) {
                Ok(p) => proved.push(p),
                Err(_) => warnings.push(not_verified_warning(pkg)),
            },
            Err(_) => warnings.push(not_verified_warning(pkg)),
        }
    }
    (proved, warnings)
}

/// The map the renderer reads, keyed by name and arch.
fn verified_uploads(proved: &[ProvedUpload]) -> VerifiedUploads {
    proved
        .iter()
        .map(|p| (p.key.clone(), p.upload.clone()))
        .collect()
}

/// Copy the proved uploads into `repoless-packages/` in the export
/// directory, as the only writer of each of those paths (§ 3.3,
/// position 31).
///
/// Each destination is created with `create_new`, so a path something else
/// already wrote fails the export rather than being overwritten or
/// silently demoted. The reaching input is real: step 2e extracts a cached
/// RPM at its NEVRA for a package that is not uploaded, and nothing stops
/// a *different* package's staged upload from having been given that same
/// basename.
///
/// The source is the handle [`verify_staged_upload`] proved, not a path,
/// so there is no second resolution for a rename to win -- which is also
/// why this does not use `fs::copy`, whose source open follows symlinks
/// where step 4 refused them. The handle does not freeze the file's
/// content: a writer with access to the staged file can still change it
/// in place before or during this copy.
fn copy_proved_uploads(proved: Vec<ProvedUpload>, out: &Path) -> Result<(), RefineError> {
    if proved.is_empty() {
        return Ok(());
    }
    let dest_dir = out.join(REPOLESS_DIR);
    std::fs::create_dir_all(&dest_dir).map_err(|e| RefineError::TarballError(e.to_string()))?;
    // `create_dir_all` succeeds on a symlink that resolves to a directory,
    // so it is not the check. No export step is known to leave a link at
    // this path: step 2e writes only through the confinement primitives,
    // which create real directories and refuse a symlinked ancestor, and
    // step 2c confines its paths the same way. The check stays anyway.
    // Every earlier step writes snapshot-derived paths under the same
    // `out`, this step runs with or without a source tarball, and the next
    // step that can leave a link here will not announce itself.
    let dir_meta = std::fs::symlink_metadata(&dest_dir)
        .map_err(|e| RefineError::TarballError(format!("{REPOLESS_DIR}: {e}")))?;
    if !dir_meta.file_type().is_dir() {
        return Err(RefineError::TarballError(format!(
            "{REPOLESS_DIR} in the export directory is not a directory"
        )));
    }

    for mut p in proved {
        let dest = dest_dir.join(p.upload.basename.as_str());
        let mut outfile = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .map_err(|e| {
                RefineError::TarballError(format!(
                    "{REPOLESS_DIR}/{} already has a writer: {e}",
                    p.upload.basename.as_str()
                ))
            })?;
        std::io::copy(&mut p.file, &mut outfile).map_err(|e| {
            RefineError::TarballError(format!(
                "copy staged upload to {REPOLESS_DIR}/{}: {e}",
                p.upload.basename.as_str()
            ))
        })?;
    }
    Ok(())
}

/// Check whether a finding should be included in the generated Containerfile.
///
/// **Contract:** Only an included decided row that is not a machine-state
/// row produces Containerfile lines. Informational and locked rows are
/// display-only and never appear in generated output. This is the single
/// source of truth for the Containerfile inclusion gate.
pub fn should_include_in_containerfile(disposition: &Disposition) -> bool {
    matches!(disposition, Disposition::Decided { include: true, .. })
        && !disposition.is_machine_state()
}

/// Render exactly the approved refine export file set to a tarball at
/// `tarball_path`.
///
/// This is NOT `render_all()`. The pipeline's `render_all()` writes 8
/// artifacts (including report.html, README.md, kickstart-suggestion.ks)
/// that are outside the approved refine export contract. This function
/// materializes only the contracted set:
///
/// Required: inspection-snapshot.json, Containerfile, audit-report.md,
///           secrets-review.md, schema/snapshot.schema.json
/// Conditional: config/ (when snapshot has included config files),
///              env-files/ (when snapshot has env-file data),
///              compose/ (when snapshot has included compose files with
///              captured content, `render::compose`),
///              subscription/ (when the scan preserved subscription
///              material, as the scan tarball has it)
/// Excluded: report.html, README.md, kickstart-suggestion.ks,
///           original-inspection-snapshot.json
///
/// Preview/export fidelity is conditional on `render_ctx`. Both paths
/// call `render_containerfile` with the same materialized root set, so
/// the Containerfile matches the preview byte for byte **only when the
/// caller passes the `RenderContext` the preview was rendered with**.
/// An `ExportPlan` from [`RefineSession::export_plan`] carries that
/// context and does match; `POST /api/tarball` renders through one.
/// Without it, the Containerfile names no `dnf group install` and
/// installs a renderable group's members individually.
///
/// `upload_dir_canon` must be the *canonical* upload directory the session
/// prepared, not a path that can still resolve somewhere else; `None`
/// means no directory has been prepared and so nothing can be proved.
///
/// Returns the export's warnings. First, at most one
/// [`ExportWarning::notice`] when the export leaves out not-carried
/// packages that own a unit enabled on the source host. Then one
/// [`ExportWarning::failure`] per package that claimed a staged upload
/// the export could not prove. Those packages are demoted, not fatal: the
/// export succeeds, the Containerfile carries a FIXME instead of a
/// `COPY`, and nothing is written for them under `repoless-packages/`.
/// The arguments `render_refine_export` needs, captured from a session by
/// [`RefineSession::export_plan`] so that every caller renders from the
/// same assembly. Owned throughout, so the HTTP route can build it under
/// the session lock and render after releasing it.
#[derive(Debug, Clone)]
pub struct ExportPlan {
    projected: InspectionSnapshot,
    original_includes: std::collections::HashMap<String, bool>,
    render_ctx: Option<RenderContext>,
    source_tarball: Option<std::path::PathBuf>,
    upload_dir_canon: Option<std::path::PathBuf>,
}

impl ExportPlan {
    /// The projected snapshot this plan exports.
    pub fn projected(&self) -> &InspectionSnapshot {
        &self.projected
    }

    /// Render and write the export tarball. Returns the export's
    /// warnings, each with its kind (see [`render_refine_export`]).
    pub fn render(&self, tarball_path: &Path) -> Result<Vec<ExportWarning>, RefineError> {
        render_refine_export(
            &self.projected,
            tarball_path,
            Some(&self.original_includes),
            self.render_ctx.as_ref(),
            self.source_tarball.as_deref(),
            self.upload_dir_canon.as_deref(),
        )
    }
}

pub fn render_refine_export(
    snap: &InspectionSnapshot,
    tarball_path: &Path,
    original_includes: Option<&std::collections::HashMap<String, bool>>,
    render_ctx: Option<&RenderContext>,
    source_tarball: Option<&Path>,
    upload_dir_canon: Option<&Path>,
) -> Result<Vec<ExportWarning>, RefineError> {
    render_refine_export_with_limits(
        snap,
        tarball_path,
        original_includes,
        render_ctx,
        source_tarball,
        upload_dir_canon,
        &ArchiveLimits::SCAN,
    )
}

/// [`render_refine_export`] with the source tarball's read and the
/// export's pack step held to `limits`.
pub(crate) fn render_refine_export_with_limits(
    snap: &InspectionSnapshot,
    tarball_path: &Path,
    original_includes: Option<&std::collections::HashMap<String, bool>>,
    render_ctx: Option<&RenderContext>,
    source_tarball: Option<&Path>,
    upload_dir_canon: Option<&Path>,
    limits: &ArchiveLimits,
) -> Result<Vec<ExportWarning>, RefineError> {
    // Machine-state validation before anything is written, the aggregate
    // variant files and the Compose tree included: a projection holding a
    // credential or a file row at a class path is never exported.
    let snap_json = snap
        .to_validated_json()
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;
    // Removed even when it stages directories without the owner write bit.
    let tempdir = inspectah_pipeline::staging::StagingDir::new()
        .map_err(|e| RefineError::TarballError(e.to_string()))?;
    let out = tempdir.path();

    // Prove the staged uploads before anything is written, so every
    // writer below that asks what the image installs (the payload
    // extraction, the upload copy, the reports and the
    // Containerfile) reads the same verified set. A package whose upload
    // cannot be proved is demoted to a FIXME and a warning rather than
    // exported, and counts as not installed everywhere.
    let (proved, mut warnings) = prove_staged_uploads(upload_dir_canon, snap);
    let verified = verified_uploads(&proved);

    // 1. Materialize config tree FIRST -- gives us materialized_roots,
    //    the renderer's single source of truth for COPY lines.
    let materialized_roots =
        inspectah_pipeline::render::configtree::write_config_tree(snap, out, &verified)
            .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // 2. Materialize env-files (conditional)
    inspectah_pipeline::render::configtree::write_env_files(snap, out)
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // 2b. User artifacts (conditional — only when users_groups has data)
    let users_ks = inspectah_pipeline::render::users::render_kickstart(snap);
    if !users_ks.is_empty() {
        std::fs::write(out.join("inspectah-users.ks"), users_ks)?;
    }
    let users_toml = inspectah_pipeline::render::users::render_blueprint_toml(snap);
    if !users_toml.is_empty() {
        std::fs::write(out.join("inspectah-users.toml"), users_toml)?;
    }

    // 2c. Materialize aggregate variant files (conditional — only for aggregate snapshots
    //     with Alternative config entries, drop-ins, or quadlet units).
    if snap.aggregate_meta.is_some() {
        write_aggregate_variants(snap, out)?;
    }

    // 2d. Materialize language-package manifests (conditional — only when
    //     non-RPM items with include=true have collected manifest files).
    inspectah_pipeline::render::language_packages::write_language_package_manifests(snap, out)
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // 2f. Stage the base check the install `RUN` copies in and runs.
    inspectah_pipeline::render::verify_base::write_verify_base(snap, &verified, out)
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // 2g. Stage the declarations the System Accounts section copies in.
    inspectah_pipeline::render::sysusers::write_sysusers_files(snap, &verified, out)
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // 2g'. Stage the module files the policy RUN copies in and loads.
    inspectah_pipeline::render::selinux::write_selinux_modules(snap, out)
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // 2g''. Stage the home lines the users block copies in.
    inspectah_pipeline::render::users::write_users_tmpfiles(snap, &verified, out)
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // 2g'''. Stage the personal crontabs and their tmpfiles.d file.
    inspectah_pipeline::render::crontabs::write_crontabs(snap, out)
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // 2h. Each directory staged under config/, drop-ins/ and base-links/
    //     gets its final mode, once nothing more is written below it, as
    //     the scan's render sets it.
    inspectah_pipeline::render::configtree::set_staged_directory_modes(snap, out, &verified)
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // The not-carried notice reads the same list the Containerfile's
    // `# Not carried` block and the audit table render, so all three name
    // the same packages. It leads the warnings: there is at most one, and
    // the header's cap then never drops it behind a run of failures.
    let not_carried = not_carried_notice(snap, &verified);
    let leading = usize::from(not_carried.is_some());
    if let Some(notice) = not_carried {
        warnings.insert(0, notice);
    }
    // The machine-state notices follow it, ahead of the upload failures:
    // the left-out count and owed steps, then one per `warn` override.
    let first_failure = warnings
        .iter()
        .position(|w| w.kind() != inspectah_pipeline::export_warning::ExportWarningKind::Notice)
        .unwrap_or(warnings.len());
    // The repo notices follow those: a shared file kept for another repo,
    // and an entry no copied repo file names.
    let no_exclusions = BTreeSet::new();
    let excluded = render_ctx.map_or(&no_exclusions, |c| &c.excluded_repos);
    let staged = inspectah_pipeline::render::configtree::staged_writes(snap);
    for (i, notice) in inspectah_pipeline::render::machine_state::export_notices(snap)
        .into_iter()
        .chain(inspectah_pipeline::render::repo_owned::export_notices(
            snap, &staged, excluded,
        ))
        .enumerate()
    {
        warnings.insert(first_failure + i, notice);
    }
    // A failed `rpm -Va` follows the not-carried notice, ahead of the
    // machine-state and repo notices: those have no bound, and the
    // header's cap would drop it behind them, though it names a
    // consequence no other entry does. Both lead entries are at most one.
    let rpm_va = inspectah_pipeline::render::rpm_verify::rpm_va_failed_notice(snap);
    let after_rpm_va = leading + usize::from(rpm_va.is_some());
    if let Some(failure) = rpm_va {
        warnings.insert(leading, failure);
    }
    // The unmanaged redaction notice, the line the scan prints, follows
    // for the same reason: there is at most one, so the cap never drops it.
    let redaction = inspectah_pipeline::render::unmanaged::unmanaged_redaction_notice(snap);
    let after_redaction = after_rpm_va + usize::from(redaction.is_some());
    if let Some(notice) = redaction {
        warnings.insert(after_rpm_va, notice);
    }
    // The ownership notice (§ 5.8), from the plan the Containerfile's
    // ownership lines and the staged modes come from, follows it: its
    // counts, the after-deployment text and the kept SSH keys entry,
    // three entries at most.
    let plan = inspectah_pipeline::render::ownership::OwnershipPlan::from_snapshot(snap, &verified);
    let ownership = inspectah_pipeline::render::ownership_notice::export_warnings(&plan);
    let after_ownership = after_redaction + ownership.len();
    for (i, notice) in ownership.into_iter().enumerate() {
        warnings.insert(after_redaction + i, notice);
    }
    // A fleet's host changes notice (convergence spec § 10), the line the
    // aggregate command prints, follows: there is at most one, so it goes
    // ahead of the unbounded machine-state and repo notices.
    if let Some(notice) = inspectah_pipeline::render::fleet_notices::host_changes_warning(snap) {
        warnings.insert(after_ownership, notice);
    }
    // Then, last, one line per account whose ids differ, every one, as
    // the aggregate command prints them. Each states its consequence in
    // full, so a large fleet's run of them is what the header's size limit
    // drops first, never an entry ahead of them; the audit report lists
    // every account.
    warnings.extend(inspectah_pipeline::render::fleet_notices::account_warnings(
        snap,
    ));

    // 2e. Extract payload files from source tarball for unmanaged files
    //     and repo-less RPMs. These were bundled at scan time and must be
    //     re-extracted into the export tempdir, filtered by include flags.
    //     A fleet's `unmanaged/` is not re-extracted: the export carries
    //     the payload store under `aggregate/unmanaged/` and stages
    //     `unmanaged/` from it, with the function the aggregate command
    //     calls, so a refined fleet can select another offered variant and
    //     an untouched export equals the aggregate tarball (convergence
    //     spec § 6.2, § 12.2).
    if let Some(source) = source_tarball {
        extract_payload_dirs_with_limits(source, snap, &verified, out, limits)?;
        if snap.aggregate_meta.is_some() {
            inspectah_pipeline::render::unmanaged::stage_fleet_unmanaged(
                snap,
                &out.join(FLEET_PAYLOAD_STORE_DIR),
                out,
                &verified,
            )
            .map_err(|e| {
                RefineError::TarballError(format!("stage the fleet's unmanaged payloads: {e}"))
            })?;
        }
    }

    // 2f. Copy staged uploads (from the refine UI upload endpoint)
    //     alongside cached RPMs from the source tarball.
    copy_proved_uploads(proved, out)?;

    // 2g. compose/: each included compose file's shipped content, with the
    //     writer the scan and the aggregate command call, so an untouched
    //     export equals their tarball (convergence spec § 12.2).
    inspectah_pipeline::render::compose::write_compose_files(snap, out)
        .map_err(|e| RefineError::TarballError(format!("write compose files: {e}")))?;

    // 2h. Remove any top-level artifacts outside the approved export contract.
    //     Every name here is one the Containerfile renderer can emit a COPY
    //     for, so dropping one produces a download that cannot build. That
    //     is what "quadlet" absent from this list did: `write_config_tree`
    //     writes `quadlet/`, the containers section emits
    //     `COPY quadlet/ /etc/containers/systemd/`, and this step deleted
    //     the directory between them. `copy_source_exists_test.rs` holds
    //     the invariant.
    //
    //     `subscription/` is the one name no `COPY` reads: the build
    //     mounts it. `write_config_tree` stages it only for a
    //     `--preserve subscription` snapshot, so the export carries it
    //     exactly when the scan tarball has it (Mark Russell, 2026-12-19).
    let allowed_top_level: std::collections::HashSet<&str> = [
        "config",
        "subscription",
        "drop-ins",
        "quadlet",
        "flatpak",
        "tuned",
        "env-files",
        "aggregate",
        "schema",
        "compose",
        "inspection-snapshot.json",
        "Containerfile",
        "audit-report.md",
        "secrets-review.md",
        "inspectah-users.ks",
        "inspectah-users.toml",
        "language-packages",
        "unmanaged",
        "repoless-packages",
        "selinux",
        inspectah_pipeline::render::verify_base::VERIFY_BASE,
        inspectah_pipeline::render::sysusers::SYSUSERS_DIR,
        inspectah_pipeline::render::configtree::BASE_LINKS_DIR,
        inspectah_pipeline::render::links_tar::UNMANAGED_LINKS_TAR,
        inspectah_pipeline::render::links_tar::UNMANAGED_LINKS_LIST,
    ]
    .iter()
    .copied()
    .collect();

    for entry in std::fs::read_dir(out)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !allowed_top_level.contains(name_str.as_ref()) {
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(entry.path())?;
            } else {
                std::fs::remove_file(entry.path())?;
            }
        }
    }

    // 3. Containerfile -- uses materialized_roots from the SAME config
    //    tree write that populated the tarball's config/ directory.
    //    Preview also materializes to a tempdir for the same roots; the
    //    output matches the preview byte for byte only when
    //    `render_ctx` is the context the preview rendered with.
    //
    //    The render context the renderer sees is the caller's with the
    //    uploads 2f proved folded in, so the only names a `COPY` can carry
    //    are the ones 2f actually wrote.
    let ctx = RenderContext {
        group_states: render_ctx
            .map(|c| c.group_states.clone())
            .unwrap_or_default(),
        verified_uploads: verified,
        operator_includes: render_ctx
            .map(|c| c.operator_includes.clone())
            .unwrap_or_default(),
        excluded_repos: render_ctx
            .map(|c| c.excluded_repos.clone())
            .unwrap_or_default(),
    };
    let containerfile = if let Some(orig) = original_includes {
        render_containerfile_with_originals(snap, Some(&materialized_roots), orig, Some(&ctx))
    } else {
        render_containerfile(snap, Some(&materialized_roots), Some(&ctx))
    };
    std::fs::write(out.join("Containerfile"), containerfile)?;

    // 3b. unmanaged-links.tar and its listing, which the Containerfile's
    //     unmanaged section ADDs, from the projected snapshot it renders
    //     from, so an include or exclude in refine changes all three.
    inspectah_pipeline::render::links_tar::write_unmanaged_links(snap, out)
        .map_err(|e| RefineError::RenderFailed(e.to_string()))?;

    // 4. audit-report.md
    let audit = inspectah_pipeline::render::audit::render_audit(snap, &ctx.verified_uploads);
    std::fs::write(out.join("audit-report.md"), audit)?;

    // 4b. secrets-review.md: the same renderer as the scan's export, so
    //     both paths tell the operator the same thing about each redacted
    //     file.
    let secrets = inspectah_pipeline::render::secrets::render_secrets_review(snap);
    std::fs::write(out.join("secrets-review.md"), secrets)?;

    // 5. inspection-snapshot.json
    //    Serialized as-is. `redact()` owns manifest_files and compose
    //    raw_content on the snapshot object itself, so this path and
    //    `render::render_all` write the same bytes from the same state.
    //    This used to carry a local projection that scrubbed both fields
    //    here and nowhere else, which is exactly how the scan path came
    //    to ship them raw. A second scrubber on one of two export paths
    //    is the structure that produces that defect, so there is now
    //    none rather than one with a comment on it. Validated at the top.
    std::fs::write(out.join("inspection-snapshot.json"), snap_json)?;

    // 6. schema/snapshot.schema.json, the scan's own writer
    inspectah_pipeline::render::write_schema_placeholder(out)?;

    // 7. Create tarball with a top-level directory matching the output stem.
    //    e.g. "foo-refined.tar.gz" → prefix "foo-refined", so extraction
    //    produces foo-refined/Containerfile, foo-refined/config/, etc.
    let stem = tarball_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let prefix = stem
        .strip_suffix(".tar.gz")
        .or_else(|| stem.strip_suffix(".tgz"))
        .unwrap_or(&stem);
    inspectah_pipeline::render::tarball::create_tarball(out, tarball_path, prefix, limits)
        .map_err(|e| match e {
            // An export over a limit would be refused by every reader.
            PackError::Limit { .. } => RefineError::ArchiveSafety(e.to_string()),
            PackError::Render(_) => RefineError::TarballError(e.to_string()),
        })?;

    Ok(warnings)
}

/// Sanitize a path for safe logging by replacing control characters.
fn sanitize_path_for_log(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use inspectah_core::types::Disposition;
    /// A carried unit from the vendor directory, owned as given.
    fn test_carried_unit(
        name: inspectah_core::types::units::UnitName,
        owning_package: Option<String>,
    ) -> inspectah_core::types::units::CarriedUnit {
        use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
        let fragment = UnitFragment::Vendor {
            file: name.clone(),
            owning_package,
        };
        CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
            .expect("a test unit is carried")
    }

    use super::*;
    use crate::types::UserPasswordOp;
    use inspectah_core::test_support::rpm::TestRpm;
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
    use inspectah_core::types::users::LocalUserDelivery;
    use inspectah_core::types::users::UserGroupSection;

    fn unit_name(unit: &str) -> inspectah_core::types::units::UnitName {
        inspectah_core::types::units::UnitName::try_from(unit.to_string())
            .expect("test unit names are valid")
    }

    /// Build a minimal snapshot suitable for RefineSession tests.
    fn test_snapshot() -> InspectionSnapshot {
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection::default()),
            ..Default::default()
        }
    }

    #[test]
    fn session_timeline_migration_preserves_existing_ops() {
        let mut snap = test_snapshot();
        // Need baseline so the package gets Site bucket and stays include=true
        // after normalization, making SetInclude(false) a real change.
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![PackageEntry {
            name: "httpd".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            source_repo: "appstream".into(),
            ..Default::default()
        }];

        let mut session = RefineSession::new(snap);
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        assert_eq!(session.timeline_len(), 1);
        assert!(session.can_undo());

        // Undo should work and reduce cursor, timeline_len stays the same
        session.undo().unwrap();
        assert_eq!(session.timeline_len(), 1);
        assert!(!session.can_undo());
        assert!(session.can_redo());

        // Redo should work
        session.redo().unwrap();
        assert_eq!(session.timeline_len(), 1);
        assert!(session.can_undo());
        assert!(!session.can_redo());

        // ops_history should extract the op correctly
        let history = session.ops_history();
        assert_eq!(history.len(), 1);
        assert!(history[0].active);
    }

    #[test]
    fn view_filters_to_canonical_leaf_packages_when_available() {
        let mut snap = test_snapshot();
        // Need baseline so packages get Site bucket (user-added), not Investigate.
        // Leaf filtering only applies to Site, not Investigate.
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            PackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                arch: "i686".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                ..Default::default()
            },
        ];
        rpm.leaf_packages = Some(vec!["glibc.x86_64".into()]);
        rpm.auto_packages = Some(vec!["glibc.i686".into()]);

        let session = RefineSession::new(snap);
        let view = session.view();

        // View should only contain the canonical leaf package.
        assert_eq!(view.packages.len(), 1);
        assert_eq!(view.packages[0].entry.name, "glibc");
        assert_eq!(view.packages[0].entry.arch, "x86_64");
    }

    #[test]
    fn view_shows_all_packages_when_leaf_data_unavailable() {
        let mut snap = test_snapshot();
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            PackageEntry {
                name: "vim".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                ..Default::default()
            },
        ];
        rpm.leaf_packages = None; // No leaf data

        let session = RefineSession::new(snap);
        let view = session.view();

        // All packages visible (degraded mode)
        assert_eq!(view.packages.len(), 2);
        assert_eq!(view.stats.total_packages(), 2);
    }

    #[test]
    fn containerfile_preview_only_includes_leaf_packages() {
        let mut snap = test_snapshot();
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            PackageEntry {
                name: "vim".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                ..Default::default()
            },
        ];
        rpm.leaf_packages = Some(vec!["vim.x86_64".into()]);
        rpm.auto_packages = Some(vec!["glibc.x86_64".into()]);

        let session = RefineSession::new(snap);
        let view = session.view();

        // Containerfile should contain vim but not glibc
        assert!(
            view.containerfile_preview.contains("vim"),
            "containerfile should contain leaf package 'vim'"
        );
        assert!(
            !view.containerfile_preview.contains("glibc"),
            "containerfile should NOT contain auto package 'glibc'"
        );
    }

    #[test]
    fn view_stats_respect_canonical_leaf_identity() {
        let mut snap = test_snapshot();
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            PackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                arch: "i686".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                ..Default::default()
            },
        ];
        rpm.leaf_packages = Some(vec!["glibc.x86_64".into()]);
        rpm.auto_packages = Some(vec!["glibc.i686".into()]);

        let session = RefineSession::new(snap);
        let view = session.view();

        // Stats should reflect only the matching canonical package identity.
        assert_eq!(
            view.stats.total_packages(),
            1,
            "total_packages should be leaf count"
        );
        assert_eq!(
            view.stats.included_packages(),
            1,
            "included_packages should be leaf count"
        );
    }

    #[test]
    fn baseline_suppressed_excluded_from_view_even_if_needs_review() {
        let mut snap = test_snapshot();
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "kernel".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                state: PackageState::Modified,
                ..Default::default()
            },
        ];
        rpm.leaf_packages = Some(vec!["httpd.x86_64".into()]);
        rpm.auto_packages = Some(Vec::new());
        rpm.baseline_suppressed = Some(vec!["kernel.x86_64".into()]);

        let session = RefineSession::new(snap);
        let view = session.view();

        assert_eq!(view.packages.len(), 1);
        assert_eq!(view.packages[0].entry.name, "httpd");
        assert!(
            !view.packages.iter().any(|p| p.entry.name == "kernel"),
            "baseline-suppressed package must not appear in view"
        );
    }

    #[test]
    fn needs_review_count_stable_with_baseline_suppression() {
        let mut snap = test_snapshot();
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            PackageEntry {
                name: "vim".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                state: PackageState::LocalInstall,
                ..Default::default()
            },
            PackageEntry {
                name: "kernel".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                state: PackageState::Modified,
                ..Default::default()
            },
        ];
        rpm.leaf_packages = Some(vec!["vim.x86_64".into()]);
        rpm.auto_packages = Some(Vec::new());
        rpm.baseline_suppressed = Some(vec!["kernel.x86_64".into()]);

        let session = RefineSession::new(snap);
        let view = session.view();

        // Only vim (LocalInstall) should be counted, not kernel (Modified but suppressed)
        assert_eq!(
            view.stats.needs_review_count, 1,
            "needs_review_count should exclude baseline-suppressed packages"
        );
    }

    #[test]
    fn containerfile_excludes_baseline_suppressed_packages() {
        let mut snap = test_snapshot();
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "kernel".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                state: PackageState::Modified,
                ..Default::default()
            },
        ];
        rpm.leaf_packages = Some(vec!["httpd.x86_64".into()]);
        rpm.auto_packages = Some(Vec::new());
        rpm.baseline_suppressed = Some(vec!["kernel.x86_64".into()]);

        let session = RefineSession::new(snap);
        let view = session.view();

        assert!(
            view.containerfile_preview.contains("httpd"),
            "containerfile should contain leaf package 'httpd'"
        );
        assert!(
            !view.containerfile_preview.contains("kernel"),
            "containerfile should NOT contain baseline-suppressed package 'kernel'"
        );
    }

    #[test]
    fn test_baseline_suppressed_excluded_even_when_leaf_packages_unavailable() {
        let mut snap = test_snapshot();
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "kernel".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                ..Default::default()
            },
        ];
        // Degraded mode: no leaf data
        rpm.leaf_packages = None;
        rpm.auto_packages = None;
        // But baseline suppression IS available
        rpm.baseline_suppressed = Some(vec!["kernel.x86_64".into()]);

        let session = RefineSession::new(snap);
        let view = session.view();

        // kernel should be excluded even though leaf filter is disabled
        assert!(
            !view.packages.iter().any(|p| p.entry.name == "kernel"),
            "baseline-suppressed package must not appear even in degraded mode"
        );
        assert!(view.packages.iter().any(|p| p.entry.name == "httpd"));
    }

    /// Build a snapshot with a users_groups section containing one user.
    fn test_snapshot_with_user() -> InspectionSnapshot {
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection::default()),
            users_groups: Some(UserGroupSection {
                users: vec![serde_json::json!({
                    "name": "alice",
                    "uid": 1001,
                    "gid": 1001,
                    "include": true,
                    "password_choice": "none",
                    "password_hash": "$6$original_hash",
                    "home": "/home/alice",
                    "shell": "/bin/bash"
                })],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn set_local_user_delivery_op_projects_the_section_switch() {
        let mut snap = test_snapshot_with_user();
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        let mut session = RefineSession::new(snap);
        let delivery = |session: &RefineSession| {
            session
                .snapshot_projected()
                .users_groups
                .expect("users")
                .local_user_delivery
        };
        assert_eq!(delivery(&session), LocalUserDelivery::Provisioning);

        session
            .apply(RefinementOp::SetLocalUserDelivery {
                delivery: LocalUserDelivery::Image,
            })
            .unwrap();
        assert_eq!(delivery(&session), LocalUserDelivery::Image);
        assert_eq!(
            session.decisions().local_user_delivery,
            LocalUserDelivery::Image
        );

        session.undo().unwrap();
        assert_eq!(delivery(&session), LocalUserDelivery::Provisioning);
    }

    #[test]
    fn set_local_user_delivery_without_a_users_section_is_refused() {
        let mut snap = test_snapshot_with_user();
        snap.users_groups = None;
        let mut session = RefineSession::new(snap);
        let err = session
            .apply(RefinementOp::SetLocalUserDelivery {
                delivery: LocalUserDelivery::Image,
            })
            .unwrap_err();
        assert!(matches!(err, RefineError::UnknownTarget(_)), "{err:?}");
    }

    #[test]
    fn user_password_none_clears_hash() {
        let snap = test_snapshot_with_user();
        let mut session = RefineSession::new(snap);

        session
            .apply(RefinementOp::UserPassword(UserPasswordOp::None {
                username: "alice".into(),
            }))
            .unwrap();

        let projected = session.snapshot_projected();
        let user = projected
            .users_groups
            .as_ref()
            .unwrap()
            .users
            .iter()
            .find(|u| u.get("name").and_then(|v| v.as_str()) == Some("alice"))
            .unwrap();

        assert_eq!(
            user.get("password_choice").and_then(|v| v.as_str()),
            Some("none"),
            "password_choice must be 'none'"
        );
        assert!(
            user.get("password_hash").is_none(),
            "password_hash must be cleared when password_choice is 'none'"
        );
    }

    #[test]
    fn preserve_after_new_restores_original_hash() {
        let snap = test_snapshot_with_user();
        let mut session = RefineSession::new(snap);

        // Step 1: Set a NEW password hash
        session
            .apply(RefinementOp::UserPassword(UserPasswordOp::New {
                username: "alice".into(),
                hash: Some("$6$new_hash_value".into()),
            }))
            .unwrap();

        // Verify new hash is in place
        let projected = session.snapshot_projected();
        let user = projected
            .users_groups
            .as_ref()
            .unwrap()
            .users
            .iter()
            .find(|u| u.get("name").and_then(|v| v.as_str()) == Some("alice"))
            .unwrap();
        assert_eq!(
            user.get("password_hash").and_then(|v| v.as_str()),
            Some("$6$new_hash_value"),
            "after New op, hash must be the new value"
        );

        // Step 2: Preserve — must restore the ORIGINAL hash, not the new one
        session
            .apply(RefinementOp::UserPassword(UserPasswordOp::Preserve {
                username: "alice".into(),
            }))
            .unwrap();

        let projected = session.snapshot_projected();
        let user = projected
            .users_groups
            .as_ref()
            .unwrap()
            .users
            .iter()
            .find(|u| u.get("name").and_then(|v| v.as_str()) == Some("alice"))
            .unwrap();

        assert_eq!(
            user.get("password_choice").and_then(|v| v.as_str()),
            Some("preserve"),
            "password_choice must be 'preserve'"
        );
        assert_eq!(
            user.get("password_hash").and_then(|v| v.as_str()),
            Some("$6$original_hash"),
            "Preserve must restore the ORIGINAL scan-time hash, not the projected (new) hash"
        );
    }

    #[test]
    fn new_password_triggers_sensitive_on_projected_state() {
        let snap = test_snapshot_with_user();
        let mut session = RefineSession::new(snap);

        // Before any password ops, not sensitive
        assert!(
            !session.is_sensitive(),
            "session must not be sensitive before any password ops"
        );

        // Set a new password hash
        session
            .apply(RefinementOp::UserPassword(UserPasswordOp::New {
                username: "alice".into(),
                hash: Some("$6$new_secret".into()),
            }))
            .unwrap();

        assert!(
            session.is_sensitive(),
            "session must be sensitive after setting a new password hash"
        );

        // Switch to None — clears hash, no longer sensitive
        session
            .apply(RefinementOp::UserPassword(UserPasswordOp::None {
                username: "alice".into(),
            }))
            .unwrap();

        assert!(
            !session.is_sensitive(),
            "session must not be sensitive after clearing password"
        );
    }

    #[test]
    fn partially_redacted_upgrades_to_sensitive_retained() {
        use inspectah_core::types::redaction::{Confidence, RedactionHint};

        let mut snap = test_snapshot_with_user();
        snap.redaction_state = Some(RedactionState::PartiallyRedacted {
            redacted_by: "inspectah 0.8.0".into(),
            config_hash: "abc".into(),
            unresolved_count: 1,
            unresolved_hints: vec![RedactionHint {
                path: "/etc/foo".into(),
                reason: "test hint".into(),
                confidence: Some(Confidence::High),
            }],
        });

        let mut session = RefineSession::new(snap);

        session
            .apply(RefinementOp::UserPassword(UserPasswordOp::New {
                username: "alice".into(),
                hash: Some("$6$salt$hash".into()),
            }))
            .unwrap();

        let projected = session.snapshot_projected();
        assert!(
            projected.sensitive_snapshot,
            "snapshot must be sensitive after new password"
        );
        match &projected.redaction_state {
            Some(RedactionState::SensitiveRetained {
                unresolved_count,
                unresolved_hints,
                ..
            }) => {
                assert_eq!(
                    *unresolved_count, 1,
                    "must carry forward unresolved count from PartiallyRedacted"
                );
                assert_eq!(
                    unresolved_hints.len(),
                    1,
                    "must carry forward unresolved hints from PartiallyRedacted"
                );
                assert_eq!(unresolved_hints[0].path, "/etc/foo");
            }
            other => panic!("expected SensitiveRetained, got {other:?}"),
        }
    }

    // --- Service refinement tests ---

    use inspectah_core::types::units::{
        PresetDefault, SystemdDropIn, UnitInventoryEntry, UnitSection, UnitState, UnitStateChange,
    };

    /// Build a snapshot with services and drop-ins for SetInclude tests.
    fn test_snapshot_with_services() -> InspectionSnapshot {
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection::default()),
            units: Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "httpd.service".to_owned().try_into().unwrap(),
                            Some("httpd".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap(),
                    UnitStateChange::new(
                        test_carried_unit(
                            "sshd.service".to_owned().try_into().unwrap(),
                            Some("openssh-server".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Enable),
                    )
                    .unwrap(),
                ],
                inventory: vec![
                    UnitInventoryEntry {
                        unit: "httpd.service"
                            .to_owned()
                            .try_into()
                            .expect("valid unit name"),
                        state: UnitState::Enabled,
                        preset: None,
                    },
                    UnitInventoryEntry {
                        unit: "sshd.service"
                            .to_owned()
                            .try_into()
                            .expect("valid unit name"),
                        state: UnitState::Enabled,
                        preset: None,
                    },
                ],
                drop_ins: vec![
                    SystemdDropIn {
                        unit: "httpd.service".into(),
                        path: "/etc/systemd/system/httpd.service.d/limits.conf".into(),
                        content: "[Service]\nLimitNOFILE=65536".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    SystemdDropIn {
                        unit: "httpd.service".into(),
                        path: "/etc/systemd/system/httpd.service.d/timeout.conf".into(),
                        content: "[Service]\nTimeoutStartSec=120".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn exclude_service_cascades_to_drop_ins() {
        let snap = test_snapshot_with_services();
        let mut session = RefineSession::new(snap);

        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Unit {
                    unit: unit_name("httpd.service"),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        let projected = session.snapshot_projected();
        let svc = projected.units.as_ref().unwrap();

        // Service itself must be excluded.
        let httpd = svc
            .state_changes
            .iter()
            .find(|s| s.unit().name().as_str() == "httpd.service")
            .unwrap();
        assert!(
            !httpd.disposition.is_included(),
            "httpd.service must be excluded"
        );

        // Both drop-ins for httpd must also be excluded.
        for dropin in svc.drop_ins.iter().filter(|d| d.unit == "httpd.service") {
            assert!(
                !dropin.disposition.is_included(),
                "drop-in {} must be excluded when parent service is excluded",
                dropin.path
            );
        }

        // sshd.service must remain unaffected.
        let sshd = svc
            .state_changes
            .iter()
            .find(|s| s.unit().name().as_str() == "sshd.service")
            .unwrap();
        assert!(
            sshd.disposition.is_included(),
            "sshd.service must remain included"
        );
    }

    #[test]
    fn re_include_service_re_includes_drop_ins() {
        let snap = test_snapshot_with_services();
        let mut session = RefineSession::new(snap);

        // Exclude first.
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Unit {
                    unit: unit_name("httpd.service"),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        // Re-include.
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Unit {
                    unit: unit_name("httpd.service"),
                },
                include: true,
                acknowledged: false,
            })
            .unwrap();

        let projected = session.snapshot_projected();
        let svc = projected.units.as_ref().unwrap();

        let httpd = svc
            .state_changes
            .iter()
            .find(|s| s.unit().name().as_str() == "httpd.service")
            .unwrap();
        assert!(
            httpd.disposition.is_included(),
            "httpd.service must be re-included"
        );

        for dropin in svc.drop_ins.iter().filter(|d| d.unit == "httpd.service") {
            assert!(
                dropin.disposition.is_included(),
                "drop-in {} must be re-included when parent service is re-included",
                dropin.path
            );
        }
    }

    #[test]
    fn exclude_individual_drop_in_while_parent_included() {
        let snap = test_snapshot_with_services();
        let mut session = RefineSession::new(snap);

        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::DropIn {
                    path: "/etc/systemd/system/httpd.service.d/limits.conf".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        let projected = session.snapshot_projected();
        let svc = projected.units.as_ref().unwrap();

        // Parent service stays included.
        let httpd = svc
            .state_changes
            .iter()
            .find(|s| s.unit().name().as_str() == "httpd.service")
            .unwrap();
        assert!(
            httpd.disposition.is_included(),
            "parent service must remain included"
        );

        // Only the targeted drop-in is excluded.
        let limits = svc
            .drop_ins
            .iter()
            .find(|d| d.path.contains("limits.conf"))
            .unwrap();
        assert!(
            !limits.disposition.is_included(),
            "limits.conf drop-in must be excluded"
        );

        let timeout = svc
            .drop_ins
            .iter()
            .find(|d| d.path.contains("timeout.conf"))
            .unwrap();
        assert!(
            timeout.disposition.is_included(),
            "timeout.conf drop-in must remain included"
        );
    }

    #[test]
    fn include_drop_in_when_parent_excluded_is_error() {
        let snap = test_snapshot_with_services();
        let mut session = RefineSession::new(snap);

        // Exclude the parent service (cascades to drop-ins).
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Unit {
                    unit: unit_name("httpd.service"),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        // Attempt to include a drop-in while parent is excluded.
        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::DropIn {
                path: "/etc/systemd/system/httpd.service.d/limits.conf".into(),
            },
            include: true,
            acknowledged: false,
        });

        assert!(
            result.is_err(),
            "including drop-in with excluded parent must fail"
        );
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("parent service is excluded"),
            "error must mention parent service, got: {err}"
        );
    }

    #[test]
    fn unknown_service_unit_is_error() {
        let snap = test_snapshot_with_services();
        let mut session = RefineSession::new(snap);

        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Unit {
                unit: unit_name("nonexistent.service"),
            },
            include: false,
            acknowledged: false,
        });

        assert!(result.is_err(), "unknown service unit must be rejected");
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("nonexistent.service"),
            "error must name the unknown target, got: {err}"
        );
    }

    #[test]
    fn unknown_drop_in_path_is_error() {
        let snap = test_snapshot_with_services();
        let mut session = RefineSession::new(snap);

        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::DropIn {
                path: "/etc/systemd/system/ghost.service.d/nope.conf".into(),
            },
            include: false,
            acknowledged: false,
        });

        assert!(result.is_err(), "unknown drop-in path must be rejected");
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("nope.conf"),
            "error must name the unknown target, got: {err}"
        );
    }

    // ── Container (Quadlet / Flatpak) SetInclude tests ──────────────

    use inspectah_core::types::containers::{ContainerSection, FlatpakApp, QuadletUnit};

    /// Build a snapshot with quadlets and flatpaks for SetInclude tests.
    fn test_snapshot_with_containers() -> InspectionSnapshot {
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection::default()),
            containers: Some(ContainerSection {
                quadlet_units: vec![
                    QuadletUnit {
                        path: "/etc/containers/systemd/myapp.container".into(),
                        name: "myapp.container".into(),
                        image: "quay.io/myorg/myapp:latest".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    QuadletUnit {
                        path: "/etc/containers/systemd/db.container".into(),
                        name: "db.container".into(),
                        image: "docker.io/library/postgres:16".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
                flatpak_apps: vec![
                    FlatpakApp {
                        app_id: "org.mozilla.firefox".into(),
                        remote: "flathub".into(),
                        branch: "stable".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    FlatpakApp {
                        app_id: "org.gimp.GIMP".into(),
                        remote: "flathub".into(),
                        branch: "stable".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn exclude_quadlet_sets_include_false() {
        let snap = test_snapshot_with_containers();
        let mut session = RefineSession::new(snap);

        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Quadlet {
                    path: "/etc/containers/systemd/myapp.container".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        let projected = session.snapshot_projected();
        let containers = projected.containers.as_ref().unwrap();

        let myapp = containers
            .quadlet_units
            .iter()
            .find(|q| q.path.contains("myapp"))
            .unwrap();
        assert!(
            !myapp.disposition.is_included(),
            "myapp quadlet must be excluded"
        );

        // Other quadlet must be unaffected.
        let db = containers
            .quadlet_units
            .iter()
            .find(|q| q.path.contains("db"))
            .unwrap();
        assert!(
            db.disposition.is_included(),
            "db quadlet must remain included"
        );
    }

    #[test]
    fn exclude_flatpak_sets_include_false() {
        let snap = test_snapshot_with_containers();
        let mut session = RefineSession::new(snap);

        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Flatpak {
                    app_id: "org.mozilla.firefox".into(),
                    remote: "flathub".into(),
                    branch: "stable".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        let projected = session.snapshot_projected();
        let containers = projected.containers.as_ref().unwrap();

        let firefox = containers
            .flatpak_apps
            .iter()
            .find(|f| f.app_id == "org.mozilla.firefox")
            .unwrap();
        assert!(
            !firefox.disposition.is_included(),
            "firefox flatpak must be excluded"
        );

        // Other flatpak must be unaffected.
        let gimp = containers
            .flatpak_apps
            .iter()
            .find(|f| f.app_id == "org.gimp.GIMP")
            .unwrap();
        assert!(
            gimp.disposition.is_included(),
            "GIMP flatpak must remain included"
        );
    }

    #[test]
    fn unknown_quadlet_path_is_error() {
        let snap = test_snapshot_with_containers();
        let mut session = RefineSession::new(snap);

        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Quadlet {
                path: "/etc/containers/systemd/ghost.container".into(),
            },
            include: false,
            acknowledged: false,
        });

        assert!(result.is_err(), "unknown quadlet path must be rejected");
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("ghost.container"),
            "error must name the unknown target, got: {err}"
        );
    }

    #[test]
    fn unknown_flatpak_is_error() {
        let snap = test_snapshot_with_containers();
        let mut session = RefineSession::new(snap);

        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Flatpak {
                app_id: "org.ghost.App".into(),
                remote: "flathub".into(),
                branch: "stable".into(),
            },
            include: false,
            acknowledged: false,
        });

        assert!(result.is_err(), "unknown flatpak must be rejected");
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("org.ghost.App"),
            "error must name the unknown target, got: {err}"
        );
    }

    // ── Tuned SetInclude tests ────────────────────────────────────────

    use inspectah_core::types::kernelboot::KernelBootSection;

    /// Build a snapshot with a tuned profile for SetInclude tests.
    fn test_snapshot_with_kernel_boot() -> InspectionSnapshot {
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection::default()),
            kernel_boot: Some(KernelBootSection {
                tuned_active: "throughput-performance".into(),
                tuned_disposition: Disposition::included(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn exclude_tuned_sets_include_false() {
        let snap = test_snapshot_with_kernel_boot();
        let mut session = RefineSession::new(snap);

        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::TunedSelection,
                include: false,
                acknowledged: false,
            })
            .unwrap();

        let projected = session.snapshot_projected();
        let kb = projected.kernel_boot.as_ref().unwrap();

        assert!(
            !kb.tuned_disposition.is_included(),
            "tuned_include must be false after excluding tuned profile"
        );
        assert_eq!(
            kb.tuned_active, "throughput-performance",
            "tuned_active profile name must be preserved"
        );
    }

    #[test]
    fn a_tuned_op_with_no_active_profile_is_error() {
        let mut snap = test_snapshot_with_kernel_boot();
        snap.kernel_boot.as_mut().unwrap().tuned_active.clear();
        let mut session = RefineSession::new(snap);

        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::TunedSelection,
            include: false,
            acknowledged: false,
        });

        let err = result.expect_err("no active profile: nothing to decide");
        assert!(
            err.to_string().contains("no active profile"),
            "error must say why, got: {err}"
        );
    }

    #[test]
    fn a_failed_rpm_va_reaches_the_export_warnings_once() {
        use inspectah_core::types::rpm::{RPM_VA_FAILED_WARNING, rpm_va_failed_warning};
        let mut snap = test_snapshot();
        snap.warnings.push(rpm_va_failed_warning());
        let tmpdir = tempfile::tempdir().unwrap();
        let warnings = render_refine_export(
            &snap,
            &tmpdir.path().join("export.tar.gz"),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let failed: Vec<&ExportWarning> = warnings
            .iter()
            .filter(|w| w.text().expect("a text entry") == RPM_VA_FAILED_WARNING)
            .collect();
        assert_eq!(failed.len(), 1, "{warnings:?}");
        assert_eq!(
            failed[0].kind(),
            inspectah_pipeline::export_warning::ExportWarningKind::Failure
        );

        // A clean verify adds nothing.
        let clean = render_refine_export(
            &test_snapshot(),
            &tmpdir.path().join("clean.tar.gz"),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(
            clean
                .iter()
                .all(|w| w.text().expect("a text entry") != RPM_VA_FAILED_WARNING),
            "{clean:?}"
        );
    }

    #[test]
    fn export_includes_promoted_roots() {
        use inspectah_core::types::containers::{ContainerSection, FlatpakApp, QuadletUnit};
        use inspectah_core::types::kernelboot::KernelBootSection;
        use inspectah_core::types::units::{SystemdDropIn, UnitSection};

        let mut snap = test_snapshot();

        // Service drop-in → drop-ins/ root
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "httpd.service".into(),
                path: "etc/systemd/system/httpd.service.d/limits.conf".into(),
                content: "[Service]\nLimitNOFILE=65535".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });

        // Quadlet → quadlet/ root
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: "/etc/containers/systemd/myapp.container".into(),
                name: "myapp.container".into(),
                content: "[Container]\nImage=quay.io/test:latest".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.example.App".into(),
                remote: "flathub".into(),
                branch: "stable".into(),
                disposition: Disposition::included(),
                remote_url: "https://flathub.org/repo/".into(),
                ..Default::default()
            }],
            ..Default::default()
        });

        // Tuned activation
        snap.kernel_boot = Some(KernelBootSection {
            tuned_disposition: Disposition::included(),
            tuned_active: "my-profile".into(),
            ..Default::default()
        });

        // The custom tuned profile is plain config now (§ 3.5), so it
        // travels under config/etc/ rather than a tuned/ promoted root.
        snap.config = Some(inspectah_core::types::config::ConfigSection {
            withheld: Vec::new(),
            files: vec![inspectah_core::types::config::ConfigFileEntry {
                path: "/etc/tuned/my-profile/tuned.conf".into(),
                category: inspectah_core::types::config::ConfigCategory::Tuned,
                content: "[main]\nsummary=Custom".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });

        let tmpdir = tempfile::tempdir().unwrap();
        let tarball_path = tmpdir.path().join("export.tar.gz");
        render_refine_export(&snap, &tarball_path, None, None, None, None).unwrap();

        // Read tarball entries
        let f = std::fs::File::open(&tarball_path).unwrap();
        let gz = flate2::read::GzDecoder::new(f);
        let mut ar = tar::Archive::new(gz);
        let entries: Vec<String> = ar
            .entries()
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| e.path().ok().map(|p| p.to_string_lossy().to_string()))
            .collect();

        // Tarball uses "export" as the top-level prefix (from "export.tar.gz").
        // Promoted roots must appear in the tarball under that prefix.
        assert!(
            entries.iter().any(|e| e.starts_with("export/drop-ins/")),
            "tarball must contain drop-ins/ root. entries: {entries:?}"
        );
        assert!(
            entries.iter().any(|e| e.starts_with("export/quadlet/")),
            "tarball must contain quadlet/ root. entries: {entries:?}"
        );
        assert!(
            entries.iter().any(|e| e.starts_with("export/flatpak/")),
            "tarball must contain flatpak/ root. entries: {entries:?}"
        );
        // The tuned/ promoted root is gone (§ 3.5). The earlier form of
        // this test asserted both its presence and the absence of
        // config/etc/tuned/, which was item 1.7's defect: a file the
        // export carried on a path rule instead of on a decision.
        assert!(
            !entries.iter().any(|e| e.starts_with("export/tuned/")),
            "the tuned/ promoted root is gone. entries: {entries:?}"
        );

        // Verify specific files within promoted roots
        assert!(
            entries
                .iter()
                .any(|e| e.contains("httpd.service.d/limits.conf")),
            "drop-in content must be present. entries: {entries:?}"
        );
        assert!(
            entries.iter().any(|e| e.contains("flatpak-install.json")),
            "flatpak manifest must be present. entries: {entries:?}"
        );
        assert!(
            entries
                .iter()
                .any(|e| e.contains("flatpak-provision.service")),
            "flatpak provisioning service must be present. entries: {entries:?}"
        );
        assert!(
            entries
                .iter()
                .any(|e| e == "export/config/etc/tuned/my-profile/tuned.conf"),
            "the tuned profile travels as plain config. entries: {entries:?}"
        );

        // Promoted artifacts must NOT appear under config/
        assert!(
            !entries
                .iter()
                .any(|e| e.starts_with("export/config/etc/systemd/system/httpd.service.d/")),
            "drop-ins must NOT be under config/. entries: {entries:?}"
        );
        assert!(
            !entries
                .iter()
                .any(|e| e.starts_with("export/config/etc/containers/systemd/")),
            "quadlets must NOT be under config/. entries: {entries:?}"
        );
    }

    // ── Projection cache tests ──────────────────────────────────────

    #[test]
    fn session_exposes_decisions_and_reference() {
        use inspectah_core::types::units::{
            PresetDefault, UnitInventoryEntry, UnitSection, UnitState, UnitStateChange,
        };

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection::default()),
            units: Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "httpd.service".to_owned().try_into().unwrap(),
                            Some("httpd".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap(),
                ],
                inventory: vec![UnitInventoryEntry {
                    unit: "httpd.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                }],
                drop_ins: vec![],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };
        let session = RefineSession::new(snap);

        // decisions() should return without panic and contain the service
        let dec = session.decisions();
        assert_eq!(dec.unit_states.len(), 1);
        assert_eq!(dec.unit_states[0].unit.as_str(), "httpd.service");

        // reference() should return without panic
        let _ref_proj = session.reference();
    }

    #[test]
    fn decisions_invalidated_on_mutation() {
        use inspectah_core::types::rpm::VersionChange;
        use inspectah_core::types::rpm::VersionChangeDirection;
        use inspectah_core::types::units::{
            PresetDefault, UnitInventoryEntry, UnitSection, UnitState, UnitStateChange,
        };

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "nginx".into(),
                    arch: "x86_64".into(),
                    version: "1.24.0".into(),
                    release: "1.el9".into(),
                    disposition: Disposition::included(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    ..Default::default()
                }],
                version_changes: vec![
                    VersionChange {
                        name: "openssl".into(),
                        arch: "x86_64".into(),
                        host_version: "3.0.7".into(),
                        base_version: "3.0.8".into(),
                        host_epoch: "1".into(),
                        base_epoch: "1".into(),
                        direction: VersionChangeDirection::Downgrade,
                    },
                    VersionChange {
                        name: "curl".into(),
                        arch: "x86_64".into(),
                        host_version: "8.1.0".into(),
                        base_version: "8.0.0".into(),
                        host_epoch: "0".into(),
                        base_epoch: "0".into(),
                        direction: VersionChangeDirection::Upgrade,
                    },
                ],
                ..Default::default()
            }),
            units: Some(UnitSection {
                state_changes: vec![{
                    let mut change = UnitStateChange::new(
                        test_carried_unit(
                            "httpd.service".to_owned().try_into().unwrap(),
                            Some("httpd".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap();
                    change.disposition = Disposition::excluded();
                    change
                }],
                inventory: vec![UnitInventoryEntry {
                    unit: "httpd.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                }],
                drop_ins: vec![],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };

        let mut session = RefineSession::new(snap);

        // Capture pre-mutation decisions
        let dec_before = session.decisions().clone();
        // httpd.service starts with include=false
        assert!(
            dec_before
                .unit_states
                .iter()
                .any(|s| s.unit.as_str() == "httpd.service" && !s.disposition.is_included()),
            "httpd.service should start excluded"
        );

        // Mutate: flip httpd.service include false -> true
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Unit {
                    unit: unit_name("httpd.service"),
                },
                include: true,
                acknowledged: false,
            })
            .unwrap();

        // Decisions should have changed
        let dec_after = session.decisions();
        assert!(
            dec_after
                .unit_states
                .iter()
                .any(|s| s.unit.as_str() == "httpd.service" && s.disposition.is_included()),
            "httpd.service should now be included"
        );

        // Also mutate a package to change projected RPM state
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: "nginx".into(),
                    arch: "x86_64".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        // `reference()` is recomputed on every call, so the fields that
        // are genuinely reference-only have to come out of the projected
        // snapshot unchanged rather than out of a frozen copy: these
        // version_changes counts hold across both mutations above.
        let ref_proj = session.reference();
        assert_eq!(ref_proj.version_changes.downgrades.len(), 1);
        assert_eq!(ref_proj.version_changes.upgrades.len(), 1);
        assert_eq!(ref_proj.version_changes.downgrades[0].name, "openssl");
        assert_eq!(ref_proj.version_changes.upgrades[0].name, "curl");
    }

    // ── Locked field enforcement tests ────────────────────────────────

    #[test]
    fn set_include_on_locked_item_is_rejected() {
        let mut snap = test_snapshot_with_services();
        // Lock httpd.service to simulate a semantic exclusion
        let services = snap.units.as_mut().unwrap();
        services.state_changes[0].disposition = Disposition::Locked {
            reason: inspectah_core::defaults::reasons::LockReason::IncompatibleService,
        };

        let mut session = RefineSession::new(snap);

        // Re-including a locked service is refused, naming the row.
        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Unit {
                unit: unit_name("httpd.service"),
            },
            include: true,
            acknowledged: false,
        });
        assert!(
            matches!(
                &result,
                Err(RefineError::RowLocked(ItemId::Unit { unit })) if unit.as_str() == "httpd.service"
            ),
            "locked set-include must be refused: {result:?}"
        );

        // The service must remain excluded
        let projected = session.snapshot_projected();
        let svc = projected.units.as_ref().unwrap();
        let httpd = svc
            .state_changes
            .iter()
            .find(|s| s.unit().name().as_str() == "httpd.service")
            .unwrap();
        assert!(
            !httpd.disposition.is_included(),
            "locked service must stay excluded after set-include attempt"
        );

        // The op must NOT be recorded in history
        assert!(
            session.ops_history().is_empty(),
            "locked set-include must not record an op"
        );
    }

    #[test]
    fn recompute_view_skips_locked_set_include_ops() {
        let mut snap = test_snapshot_with_services();
        let services = snap.units.as_mut().unwrap();
        // Start unlocked and excluded
        services.state_changes[0].disposition = Disposition::excluded();

        let mut session = RefineSession::new(snap);

        // Apply a valid include op while unlocked
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Unit {
                    unit: unit_name("httpd.service"),
                },
                include: true,
                acknowledged: false,
            })
            .unwrap();

        // Verify the op was recorded and the service is included
        assert_eq!(session.ops_history().len(), 1);
        let projected = session.snapshot_projected();
        assert!(
            projected
                .units
                .as_ref()
                .unwrap()
                .state_changes
                .iter()
                .find(|s| s.unit().name().as_str() == "httpd.service")
                .unwrap()
                .disposition
                .is_included(),
            "service must be included after unlocked set-include"
        );

        // Now simulate what happens when the item becomes locked in a
        // newer snapshot but stale ops exist from the autosaved session.
        // We do this by directly locking the original snapshot's item and
        // forcing a recompute. This models resume_from() with a snapshot
        // where the normalize layer now locks this item.
        session.original.units.as_mut().unwrap().state_changes[0].disposition =
            Disposition::Locked {
                reason: inspectah_core::defaults::reasons::LockReason::IncompatibleService,
            };
        session.cached_view = None;
        session.cached_decisions = None;
        session.recompute_view();

        // The stale SetInclude(true) op must be skipped during replay
        let projected = session.snapshot_projected();
        let httpd = projected
            .units
            .as_ref()
            .unwrap()
            .state_changes
            .iter()
            .find(|s| s.unit().name().as_str() == "httpd.service")
            .unwrap();
        assert!(
            !httpd.disposition.is_included(),
            "locked service must stay excluded even with stale include op in history"
        );
    }

    /// The `ItemId::Repo` cascade never moves a locked member, in either
    /// direction: a locked row offers no decision. Tested on
    /// `exclude_repo_packages` and `include_repo_packages` directly.
    #[test]
    fn repo_package_cascade_skips_locked_members_in_both_directions() {
        fn pkg(name: &str, locked: bool, included: bool) -> PackageEntry {
            PackageEntry {
                name: name.into(),
                arch: "x86_64".into(),
                source_repo: "vendor".into(),
                disposition: if locked {
                    Disposition::Locked {
                        reason: inspectah_core::defaults::reasons::LockReason::InstallerPlatform,
                    }
                } else {
                    Disposition::from_bool(included)
                },
                ..Default::default()
            }
        }

        // Exclude-all: both members start included. Against code without
        // the `!pkg.locked` guard, the locked member's disposition flips to
        // excluded right alongside the unlocked one -- this is a fresh
        // scenario per direction specifically so each block independently
        // catches a guard missing from only that one branch.
        let mut rpm = RpmSection {
            packages_added: vec![pkg("locked", true, true), pkg("free", false, true)],
            ..Default::default()
        };
        let index = RepoIndex::build(&InspectionSnapshot::default());
        let mut memory = RepoMemory::new();
        exclude_repo_packages(&mut rpm, &index, "vendor", &mut memory);
        assert!(
            rpm.packages_added[0].disposition.is_locked(),
            "exclude-all must not touch the locked member"
        );
        assert!(
            !rpm.packages_added[1].disposition.is_included(),
            "exclude-all must still exclude the unlocked member"
        );

        // The include restores what the exclude found, here and with no
        // memory of one.
        for mut memory in [memory, RepoMemory::new()] {
            let mut rpm = rpm.clone();
            let opened = rpm.clone();
            include_repo_packages(
                &mut rpm,
                &opened,
                &index,
                "vendor",
                false,
                &mut memory,
                &mut Vec::new(),
            );
            assert!(
                rpm.packages_added[0].disposition.is_locked(),
                "the include must not touch the locked member"
            );
            assert!(
                rpm.packages_added[1].disposition.is_included(),
                "the include must include the unlocked member"
            );
        }
    }

    // ── Aggregate pre-filtered packages regression tests ──────────────────

    #[test]
    fn aggregate_pre_filtered_packages_drive_refine_view() {
        // A hand-built aggregate whose packages_added holds only leaf
        // packages. The refine view must show only those packages, not
        // re-expand to include transitive deps.
        let mut snap = test_snapshot();
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "web-tier".into(),
            host_count: 3,
            hostnames: vec!["web-01".into(), "web-02".into(), "web-03".into()],
            merged_at: "2026-06-09T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        // Baseline so packages land in Site bucket (leaf filtering applies)
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![PackageEntry {
            name: "git".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            source_repo: "appstream".into(),
            aggregate: Some(Default::default()),
            ..Default::default()
        }];
        rpm.leaf_packages = Some(vec!["git.x86_64".into()]);
        rpm.auto_packages = Some(Vec::new());

        let session = RefineSession::new(snap);
        let view = session.view();

        // Only the pre-filtered leaf package should appear
        assert_eq!(
            view.packages.len(),
            1,
            "view must show only the pre-filtered leaf package"
        );
        assert_eq!(
            view.packages[0].entry.name, "git",
            "the single visible package must be 'git'"
        );
    }

    #[test]
    fn aggregate_leaf_authority_metadata_on_snapshot() {
        // Partial authority metadata set during merge must be accessible
        // on the snapshot through the refine session.
        let mut snap = test_snapshot();
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "web-tier".into(),
            host_count: 3,
            hostnames: vec!["web-01".into(), "web-02".into(), "web-03".into()],
            merged_at: "2026-06-09T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.leaf_authority_hosts = Some(2);
        rpm.leaf_total_hosts = Some(3);

        let session = RefineSession::new(snap);
        let snap_ref = session.snapshot();
        let rpm_ref = snap_ref.rpm.as_ref().unwrap();

        assert_eq!(
            rpm_ref.leaf_authority_hosts,
            Some(2),
            "leaf_authority_hosts must be preserved through RefineSession"
        );
        assert_eq!(
            rpm_ref.leaf_total_hosts,
            Some(3),
            "leaf_total_hosts must be preserved through RefineSession"
        );
    }

    // ── Locked-item contract tests ────────────────────────────────────

    #[test]
    fn locked_platform_plumbing_package_rejects_set_include() {
        // The package enters as the scan's defaults leave an anaconda
        // platform package: locked as `installer_platform`. Refine keeps
        // the lock, and SetInclude(true) is refused.
        use inspectah_core::types::config::ConfigSection;
        use inspectah_core::types::units::UnitSection;
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "grub2-efi-aa64-cdboot".into(),
                    arch: "aarch64".into(),
                    state: PackageState::Added,
                    source_repo: "anaconda".into(),
                    disposition: Disposition::Locked {
                        reason: inspectah_core::defaults::reasons::LockReason::InstallerPlatform,
                    },
                    ..Default::default()
                }],
                ..Default::default()
            }),
            units: Some(UnitSection {
                state_changes: vec![],
                inventory: vec![],
                drop_ins: vec![],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            ..Default::default()
        };

        let mut session = RefineSession::new(snap);

        // Including a locked package is refused and records nothing.
        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "grub2-efi-aa64-cdboot".into(),
                arch: "aarch64".into(),
            },
            include: true,
            acknowledged: false,
        });
        assert!(
            matches!(result, Err(RefineError::RowLocked(_))),
            "apply on locked item must be refused: {result:?}"
        );

        // View: the package must still be excluded
        let view = session.view();
        let view_pkg = view
            .packages
            .iter()
            .find(|p| p.entry.name == "grub2-efi-aa64-cdboot");
        if let Some(pkg) = view_pkg {
            assert!(
                !pkg.entry.disposition.is_included(),
                "view: locked package must stay excluded"
            );
            assert!(
                pkg.entry.disposition.is_locked(),
                "view: locked flag must be preserved"
            );
        }

        // Projected snapshot: the package must still be excluded
        let projected = session.snapshot_projected();
        let proj_pkg = projected
            .rpm
            .as_ref()
            .unwrap()
            .packages_added
            .iter()
            .find(|p| p.name == "grub2-efi-aa64-cdboot")
            .unwrap();
        assert!(
            !proj_pkg.disposition.is_included(),
            "projected: locked package must stay excluded"
        );
        assert!(
            proj_pkg.disposition.is_locked(),
            "projected: locked flag must be preserved"
        );
    }

    // ── UngroupGroup / apply_directive tests ──────────────────────────

    use crate::types::ViewDirective;
    use inspectah_core::types::rpm::InstalledGroup;

    /// Build a snapshot with installed groups for apply_directive tests.
    fn test_snapshot_with_groups() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![
                    PackageEntry {
                        name: "podman".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "buildah".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "skopeo".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                ],
                installed_groups: Some(vec![InstalledGroup {
                    name: "Container Management".into(),
                    members: vec!["podman".into(), "buildah".into(), "skopeo".into()],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        };
        // Baseline needed so packages get Site bucket and include=true survives normalization.
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap
    }

    #[test]
    fn ungroup_adds_view_directive_to_timeline() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        session
            .apply_directive(ViewDirective::UngroupGroup {
                group_name: "Container Management".into(),
            })
            .unwrap();
        assert_eq!(session.timeline_len(), 1);
        assert!(session.can_undo());
    }

    #[test]
    fn ungroup_idempotent_on_already_ungrouped() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        session
            .apply_directive(ViewDirective::UngroupGroup {
                group_name: "Container Management".into(),
            })
            .unwrap();
        let len_after_first = session.timeline_len();
        session
            .apply_directive(ViewDirective::UngroupGroup {
                group_name: "Container Management".into(),
            })
            .unwrap();
        assert_eq!(session.timeline_len(), len_after_first, "idempotent");
    }

    #[test]
    fn ungroup_unknown_group_returns_error() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        let result = session.apply_directive(ViewDirective::UngroupGroup {
            group_name: "Nonexistent Group".into(),
        });
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("Nonexistent Group"),
            "error must name the unknown group, got: {err}"
        );
    }

    #[test]
    fn undo_ungroup_regroups() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        session
            .apply_directive(ViewDirective::UngroupGroup {
                group_name: "Container Management".into(),
            })
            .unwrap();
        session.undo().unwrap();
        assert_eq!(session.timeline_len(), 1);
        assert_eq!(session.cursor(), 0);
    }

    #[test]
    fn ungroup_sets_dirty_state() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        assert!(!session.pending_changes().is_dirty);
        session
            .apply_directive(ViewDirective::UngroupGroup {
                group_name: "Container Management".into(),
            })
            .unwrap();
        assert!(session.pending_changes().is_dirty);
    }

    // ── Group-level SetInclude fan-out tests ──────────────────────────

    /// Build a snapshot with installed groups that includes a locked member.
    fn test_snapshot_with_groups_and_locked() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![
                    PackageEntry {
                        name: "podman".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "buildah".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::Locked {
                            reason:
                                inspectah_core::defaults::reasons::LockReason::InstallerPlatform,
                        },
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "skopeo".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                ],
                installed_groups: Some(vec![InstalledGroup {
                    name: "Container Management".into(),
                    members: vec!["podman".into(), "buildah".into(), "skopeo".into()],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        };
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap
    }

    /// Build a snapshot with a group containing multi-arch members.
    fn test_snapshot_with_groups_multiarch() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![
                    PackageEntry {
                        name: "podman".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "podman".into(),
                        arch: "i686".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "buildah".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                ],
                installed_groups: Some(vec![InstalledGroup {
                    name: "Container Management".into(),
                    members: vec!["podman".into(), "buildah".into()],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        };
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap
    }

    #[test]
    fn set_include_group_false_excludes_all_members() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Group {
                    name: "Container Management".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        let view = session.view();
        for pkg in &view.packages {
            if ["podman", "buildah", "skopeo"].contains(&pkg.entry.name.as_str()) {
                assert!(
                    !pkg.entry.disposition.is_included(),
                    "{} should be excluded",
                    pkg.entry.name
                );
            }
        }
    }

    #[test]
    fn set_include_group_true_includes_non_locked_members() {
        let snap = test_snapshot_with_groups_and_locked();
        let mut session = RefineSession::new(snap);
        // First exclude the group
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Group {
                    name: "Container Management".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        // Then re-include
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Group {
                    name: "Container Management".into(),
                },
                include: true,
                acknowledged: false,
            })
            .unwrap();
        let view = session.view();
        for pkg in &view.packages {
            match pkg.entry.name.as_str() {
                // buildah is locked — should stay excluded
                "buildah" => assert!(
                    !pkg.entry.disposition.is_included(),
                    "locked buildah should stay excluded"
                ),
                // podman and skopeo are not locked — should be re-included
                "podman" | "skopeo" => assert!(
                    pkg.entry.disposition.is_included(),
                    "{} should be re-included",
                    pkg.entry.name
                ),
                _ => {}
            }
        }
    }

    #[test]
    fn undo_group_exclude_restores_all_members() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Group {
                    name: "Container Management".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        session.undo().unwrap();
        let view = session.view();
        for pkg in &view.packages {
            if ["podman", "buildah", "skopeo"].contains(&pkg.entry.name.as_str()) {
                assert!(
                    pkg.entry.disposition.is_included(),
                    "{} should be restored",
                    pkg.entry.name
                );
            }
        }
    }

    #[test]
    fn set_include_group_multi_arch_toggles_all_arches() {
        let snap = test_snapshot_with_groups_multiarch();
        let mut session = RefineSession::new(snap);
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Group {
                    name: "Container Management".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        let view = session.view();
        for pkg in &view.packages {
            if ["podman", "buildah"].contains(&pkg.entry.name.as_str()) {
                assert!(
                    !pkg.entry.disposition.is_included(),
                    "{}.{} should be excluded",
                    pkg.entry.name,
                    pkg.entry.arch
                );
            }
        }
    }

    #[test]
    fn set_include_group_unknown_is_error() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Group {
                name: "Nonexistent Group".into(),
            },
            include: false,
            acknowledged: false,
        });
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("Nonexistent Group"),
            "error must name the unknown group, got: {err}"
        );
    }

    #[test]
    fn set_include_group_noop_when_all_members_already_match() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        // All members start included — setting include=true changes nothing,
        // so it's refused (§ 3.7) rather than silently accepted.
        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Group {
                name: "Container Management".into(),
            },
            include: true,
            acknowledged: false,
        });
        assert!(matches!(result, Err(RefineError::NoopTarget(_))));
        assert_eq!(
            session.timeline_len(),
            0,
            "refused op must not add to timeline"
        );
    }

    #[test]
    fn individual_op_after_group_op_takes_precedence() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        // Exclude group (which contains podman)
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Group {
                    name: "Container Management".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        // Re-include podman individually
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: "podman".into(),
                    arch: "x86_64".into(),
                },
                include: true,
                acknowledged: false,
            })
            .unwrap();
        let view = session.view();
        let podman = view
            .packages
            .iter()
            .find(|p| p.entry.name == "podman")
            .unwrap();
        assert!(podman.entry.disposition.is_included(), "individual op wins");
    }

    // ── Optional-installed independence tests ─────────────────────────

    /// Build a snapshot with a group that has optional_installed members.
    fn test_snapshot_with_optional_members() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![
                    PackageEntry {
                        name: "podman".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "buildah".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "skopeo".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "python3-podman".into(),
                        arch: "noarch".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                ],
                installed_groups: Some(vec![InstalledGroup {
                    name: "Container Management".into(),
                    members: vec!["podman".into(), "buildah".into(), "skopeo".into()],
                    optional_installed: vec!["python3-podman".into()],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                }]),
                ..Default::default()
            }),
            ..Default::default()
        };
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap
    }

    #[test]
    fn optional_installed_not_affected_by_group_exclude() {
        let snap = test_snapshot_with_optional_members();
        let mut session = RefineSession::new(snap);
        // Record the optional package's include state
        let opt_before = session
            .view()
            .packages
            .iter()
            .find(|p| p.entry.name == "python3-podman")
            .unwrap()
            .entry
            .disposition
            .is_included();
        // Exclude the group
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Group {
                    name: "Container Management".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        let opt_after = session
            .view()
            .packages
            .iter()
            .find(|p| p.entry.name == "python3-podman")
            .unwrap()
            .entry
            .disposition
            .is_included();
        assert_eq!(opt_before, opt_after, "optional member unchanged");
        // Verify regular members were excluded
        for pkg in &session.view().packages {
            if ["podman", "buildah", "skopeo"].contains(&pkg.entry.name.as_str()) {
                assert!(
                    !pkg.entry.disposition.is_included(),
                    "{} should be excluded",
                    pkg.entry.name
                );
            }
        }
    }

    // ── RenderContext integration tests ──────────────────────────────

    #[test]
    fn render_context_built_during_view_computation() {
        let snap = test_snapshot_with_groups();
        let session = RefineSession::new(snap);
        let ctx = session.render_context();
        assert!(
            ctx.is_renderable("Container Management"),
            "fresh session: all members included => Renderable"
        );
    }

    #[test]
    fn render_context_reflects_ungroup() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        session
            .apply_directive(ViewDirective::UngroupGroup {
                group_name: "Container Management".into(),
            })
            .unwrap();
        let ctx = session.render_context();
        assert!(
            ctx.is_ungrouped("Container Management"),
            "after UngroupGroup => Ungrouped"
        );
    }

    #[test]
    fn render_context_reflects_degradation() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: "podman".into(),
                    arch: "x86_64".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        let ctx = session.render_context();
        assert!(
            ctx.is_degraded("Container Management"),
            "excluding one member without group op => Degraded"
        );
    }

    #[test]
    fn render_context_auto_upgrades_after_undo() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: "podman".into(),
                    arch: "x86_64".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        assert!(
            session.render_context().is_degraded("Container Management"),
            "after member exclude => Degraded"
        );
        session.undo().unwrap();
        assert!(
            session
                .render_context()
                .is_renderable("Container Management"),
            "after undo => back to Renderable"
        );
    }

    #[test]
    fn render_context_group_exclude_then_member_override_is_degraded() {
        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);
        // Exclude the whole group
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Group {
                    name: "Container Management".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        assert!(
            session.render_context().is_excluded("Container Management"),
            "group exclude => Excluded"
        );
        // Re-include one member individually — diverges from group op
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: "podman".into(),
                    arch: "x86_64".into(),
                },
                include: true,
                acknowledged: false,
            })
            .unwrap();
        assert!(
            session.render_context().is_degraded("Container Management"),
            "member override after group exclude => Degraded (MemberOverridden)"
        );
    }

    #[test]
    fn render_context_no_groups_produces_empty() {
        let snap = test_snapshot();
        let session = RefineSession::new(snap);
        let ctx = session.render_context();
        assert!(
            ctx.group_states.is_empty(),
            "snapshot without groups => empty RenderContext"
        );
    }

    #[test]
    fn export_snapshot_does_not_contain_render_context() {
        use crate::types::ViewDirective;

        let snap = test_snapshot_with_groups();
        let mut session = RefineSession::new(snap);

        // Apply a view directive that creates RenderContext state
        session
            .apply_directive(ViewDirective::UngroupGroup {
                group_name: "Container Management".into(),
            })
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let export_path = dir.path().join("export.tar.gz");
        session
            .export_plan(session.view().generation)
            .expect("the generation matches")
            .render(&export_path)
            .unwrap();

        // Read the exported snapshot JSON from the tarball
        let file = std::fs::File::open(&export_path).unwrap();
        let gz = flate2::read::GzDecoder::new(file);
        let mut archive = tar::Archive::new(gz);

        let mut snapshot_json = None;
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap();
            if path.to_string_lossy().ends_with("inspection-snapshot.json") {
                let mut content = String::new();
                std::io::Read::read_to_string(&mut entry, &mut content).unwrap();
                snapshot_json = Some(content);
                break;
            }
        }

        let snapshot_json = snapshot_json.expect("inspection-snapshot.json must exist in tarball");

        // Verify RenderContext fields are NOT present in the exported JSON
        assert!(
            !snapshot_json.contains("ungrouped"),
            "exported snapshot must not contain 'ungrouped' field from RenderContext"
        );
        assert!(
            !snapshot_json.contains("group_states"),
            "exported snapshot must not contain 'group_states' field from RenderContext"
        );
        assert!(
            !snapshot_json.contains("render_context"),
            "exported snapshot must not contain 'render_context' field"
        );
    }

    // ── Truth-boundary proof tests ──────────────────────────────────
    //
    // § 3.7 (Task 6): group state derivation uses the effective set built
    // from the raw `packages_added` (present, actionable, not locked),
    // evaluated BEFORE the leaf/baseline-suppressed display filter. A member
    // absent from `packages_added` entirely is in the base and is not
    // evaluated; a member that's merely hidden from the individual view by
    // the leaf filter is still present and still counts. The leaf filter
    // governs the individual install list, not group evaluation.

    #[test]
    fn baseline_suppressed_member_excluded_from_group_eval() {
        // Setup: group "Web Server" has members httpd and mod_ssl. httpd is
        // present in `packages_added` (included, unlocked) AND flagged
        // `baseline_suppressed`, which hides it from the individual
        // Packages view but does NOT remove it from `packages_added` — so
        // under § 3.7's rule, httpd IS in the effective set. mod_ssl is
        // present and include=false (user excluded it).
        //
        // The effective set is {httpd, mod_ssl}: this fixture does not
        // exercise the "absent from packages_added entirely" baseline
        // exemption (see the host-example comment above) — it shows that
        // `baseline_suppressed` alone does not exempt a present member.
        // mod_ssl's exclusion degrades the group regardless of httpd's
        // inclusion.
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![
                    PackageEntry {
                        name: "httpd".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "mod_ssl".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                ],
                baseline_suppressed: Some(vec!["httpd.x86_64".into()]),
                installed_groups: Some(vec![InstalledGroup {
                    name: "Web Server".into(),
                    members: vec!["httpd".into(), "mod_ssl".into()],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        };
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        let mut session = RefineSession::new(snap);

        // Exclude mod_ssl so we have a visible excluded member.
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: "mod_ssl".into(),
                    arch: "x86_64".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        let view = session.view();

        // httpd should be baseline-suppressed and absent from view.
        assert!(
            !view.packages.iter().any(|p| p.entry.name == "httpd"),
            "httpd must be baseline-suppressed from view"
        );

        // mod_ssl should be the only visible package.
        assert_eq!(
            view.packages
                .iter()
                .filter(|p| p.entry.name == "mod_ssl")
                .count(),
            1,
            "mod_ssl must be visible in view"
        );

        // httpd is in the effective set (present, actionable, unlocked) but
        // included, so it doesn't itself trigger Degraded; mod_ssl's
        // exclusion does: Degraded(MemberExcluded).
        let ctx = session.render_context();
        assert!(
            ctx.is_degraded("Web Server"),
            "an excluded effective member must degrade the group even when a \
             baseline-suppressed, included member is also in the effective set"
        );
    }

    #[test]
    fn leaf_filtered_member_still_counted_in_group_eval() {
        // Setup: group "Core Libs" has members vim and glibc.
        // glibc is a transitive dep (not a leaf), so leaf filtering hides it
        // from the individual Packages view and the scan's defaults exclude
        // it (`installed_with`). vim is a leaf and remains visible with
        // include=true.
        //
        // § 3.7: group evaluation uses the effective set built from the raw
        // `packages_added` (present, actionable, not locked), BEFORE the
        // leaf/display filter — the leaf filter governs the individual
        // install list, not group evaluation. glibc is present (not absent
        // from `packages_added`, merely hidden from the individual view), so
        // its excluded state degrades the group even though the view only
        // shows vim. The two filters answer different questions: the display
        // filter says what the user sees per-package; group evaluation says
        // whether the group's members, in full, are safe to install as one
        // `dnf group install`.
        let mut snap =
            InspectionSnapshot {
                schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
                rpm: Some(RpmSection {
                    packages_added: vec![
                    PackageEntry {
                        name: "vim".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::included(),
                        source_repo: "appstream".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "glibc".into(),
                        arch: "x86_64".into(),
                        disposition: Disposition::decided(
                            false,
                            Some(inspectah_core::defaults::reasons::DefaultReason::InstalledWith {
                                parents: Vec::new(),
                            }),
                        ),
                        source_repo: "baseos".into(),
                        ..Default::default()
                    },
                ],
                    leaf_packages: Some(vec!["vim.x86_64".into()]),
                    auto_packages: Some(vec!["glibc.x86_64".into()]),
                    installed_groups: Some(vec![InstalledGroup {
                        name: "Core Libs".into(),
                        members: vec!["vim".into(), "glibc".into()],
                        membership: inspectah_core::types::rpm::GroupMembership::Verified {
                            missing: vec![],
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                }),
                ..Default::default()
            };
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        let session = RefineSession::new(snap);
        let view = session.view();

        // glibc should be leaf-filtered and absent from view.
        assert!(
            !view.packages.iter().any(|p| p.entry.name == "glibc"),
            "glibc must be leaf-filtered from view"
        );

        // vim should be the only visible package.
        assert_eq!(
            view.packages
                .iter()
                .filter(|p| p.entry.name == "vim")
                .count(),
            1,
            "vim must be visible in view"
        );

        // glibc is present, actionable, not locked, and excluded (normalized
        // non-leaf) — it's in the effective set despite being leaf-filtered
        // out of the individual view, so the group is Degraded, not
        // Renderable, even though vim (the only visible member) is included.
        let ctx = session.render_context();
        assert!(
            ctx.is_degraded("Core Libs"),
            "a present-but-leaf-filtered excluded member must still degrade the group"
        );

        // Excluding vim too leaves both effective members excluded: still
        // Degraded (MemberExcluded), now for both reasons at once.
        let mut session2 = RefineSession::new({
            let mut s = InspectionSnapshot {
                schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
                rpm: Some(RpmSection {
                    packages_added: vec![
                        PackageEntry {
                            name: "vim".into(),
                            arch: "x86_64".into(),
                            disposition: Disposition::included(),
                            source_repo: "appstream".into(),
                            ..Default::default()
                        },
                        PackageEntry {
                            name: "glibc".into(),
                            arch: "x86_64".into(),
                            disposition: Disposition::included(),
                            source_repo: "baseos".into(),
                            ..Default::default()
                        },
                    ],
                    leaf_packages: Some(vec!["vim.x86_64".into()]),
                    auto_packages: Some(vec!["glibc.x86_64".into()]),
                    installed_groups: Some(vec![InstalledGroup {
                        name: "Core Libs".into(),
                        members: vec!["vim".into(), "glibc".into()],
                        membership: inspectah_core::types::rpm::GroupMembership::Verified {
                            missing: vec![],
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                }),
                ..Default::default()
            };
            s.baseline = inspectah_core::baseline::BaselineData {
                image_digest: "sha256:test".into(),
                packages: std::collections::BTreeMap::new(),
                extracted_at: "2026-01-01T00:00:00Z".into(),
                release: Default::default(),
                accounts: Default::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            };
            s
        });

        session2
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: "vim".into(),
                    arch: "x86_64".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        let ctx2 = session2.render_context();
        assert!(
            ctx2.is_degraded("Core Libs"),
            "excluding the only visible member must degrade the group"
        );
    }

    #[test]
    fn view_hides_platform_plumbing_packages() {
        use inspectah_core::types::config::ConfigSection;
        use inspectah_core::types::rpm::FileOwnershipEntry;
        use inspectah_core::types::units::{
            PresetDefault, UnitSection, UnitState, UnitStateChange,
        };

        let mut snap = test_snapshot();
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            // Platform plumbing — should be hidden
            PackageEntry {
                name: "grub2-tools".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "anaconda".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "shim-x64".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "anaconda".into(),
                ..Default::default()
            },
            // Normal anaconda package — should be visible
            PackageEntry {
                name: "harfbuzz".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "anaconda".into(),
                ..Default::default()
            },
            // Non-anaconda package — should be visible
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
        ];
        rpm.file_ownership = vec![FileOwnershipEntry {
            package_name: "dummy".into(),
            paths: vec!["/etc/dummy".into()],
        }];

        // Provide services + config evidence so anaconda classifier runs
        snap.units = Some(UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit(
                        "sshd.service".to_owned().try_into().unwrap(),
                        Some("openssh-server".into()),
                    ),
                    UnitState::Enabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![],
        });

        let session = RefineSession::new(snap);
        let view = session.view();

        let view_names: Vec<&str> = view
            .packages
            .iter()
            .map(|p| p.entry.name.as_str())
            .collect();

        // Platform plumbing packages must not appear in the view
        assert!(
            !view_names.contains(&"grub2-tools"),
            "grub2-tools (platform plumbing) should be hidden from view"
        );
        assert!(
            !view_names.contains(&"shim-x64"),
            "shim-x64 (platform plumbing) should be hidden from view"
        );

        // Non-plumbing packages must remain visible
        assert!(
            view_names.contains(&"harfbuzz"),
            "harfbuzz should be visible in view"
        );
        assert!(
            view_names.contains(&"httpd"),
            "httpd should be visible in view"
        );
    }

    #[test]
    fn view_plumbing_filter_updates_package_count() {
        use inspectah_core::types::config::ConfigSection;
        use inspectah_core::types::rpm::FileOwnershipEntry;
        use inspectah_core::types::units::{
            PresetDefault, UnitSection, UnitState, UnitStateChange,
        };

        let mut snap = test_snapshot();
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            PackageEntry {
                name: "grub2-tools".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "anaconda".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "cronie".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "anaconda".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
        ];
        rpm.file_ownership = vec![FileOwnershipEntry {
            package_name: "dummy".into(),
            paths: vec!["/etc/dummy".into()],
        }];

        snap.units = Some(UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit(
                        "sshd.service".to_owned().try_into().unwrap(),
                        Some("openssh-server".into()),
                    ),
                    UnitState::Enabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![],
        });

        let session = RefineSession::new(snap);
        let view = session.view();

        // Only 2 packages should be visible (grub2-tools hidden)
        assert_eq!(
            view.packages.len(),
            2,
            "view should contain 2 packages (grub2-tools filtered)"
        );
        assert_eq!(
            view.stats.total_packages(),
            2,
            "stats.total_packages should reflect filtered count"
        );
    }

    #[test]
    fn user_can_exclude_anaconda_tier4_package() {
        use inspectah_core::types::config::ConfigSection;
        use inspectah_core::types::rpm::FileOwnershipEntry;
        use inspectah_core::types::units::{
            PresetDefault, UnitSection, UnitState, UnitStateChange,
        };

        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "harfbuzz".into(),
                    arch: "aarch64".into(),
                    disposition: Disposition::included(),
                    source_repo: "anaconda".into(),
                    ..Default::default()
                }],
                file_ownership: vec![FileOwnershipEntry {
                    package_name: "dummy".into(),
                    paths: vec!["/etc/dummy".into()],
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        snap.units = Some(UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit(
                        "sshd.service".to_owned().try_into().unwrap(),
                        Some("openssh-server".into()),
                    ),
                    UnitState::Enabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![],
        });

        let mut session = RefineSession::new(snap);

        // harfbuzz starts as Tier 4 ambiguous: include=true, locked=false
        let view = session.view();
        let pkg = view
            .packages
            .iter()
            .find(|p| p.entry.name == "harfbuzz")
            .unwrap();
        assert!(
            pkg.entry.disposition.is_included(),
            "harfbuzz should start included"
        );
        assert!(
            !pkg.entry.disposition.is_locked(),
            "harfbuzz should not be locked"
        );

        // User toggles harfbuzz to exclude
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: "harfbuzz".into(),
                    arch: "aarch64".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();

        // After toggle, harfbuzz must be excluded — classifier must not
        // override the user's op
        let view = session.view();
        let pkg = view
            .packages
            .iter()
            .find(|p| p.entry.name == "harfbuzz")
            .unwrap();
        assert!(
            !pkg.entry.disposition.is_included(),
            "harfbuzz must be excluded after user toggle"
        );
    }

    // -- Compose path validation tests ----------------------------------------

    // -- upload matching, recording, and staging directory tests ----------------

    /// Helper: build a snapshot with a single repo-less package.
    fn snapshot_with_repoless(name: &str, ver: &str, rel: &str, arch: &str) -> InspectionSnapshot {
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: name.into(),
                    version: ver.into(),
                    release: rel.into(),
                    arch: arch.into(),
                    disposition: Disposition::included(),
                    repoless_annotation: "No repo source".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// The single package of a `snapshot_with_repoless` session.
    fn only_package(session: &RefineSession) -> &PackageEntry {
        &session.original.rpm.as_ref().unwrap().packages_added[0]
    }

    /// Step 5's predicate, against real files.
    ///
    /// The window it guards -- a rename between the `symlink_metadata`
    /// and the `open` -- cannot be staged by a test, so before this the
    /// whole check could be deleted with all 39 tests still passing:
    /// every input the suite had was refused by step 4 first. The race
    /// stays untestable; the comparison does not have to.
    #[test]
    fn is_same_regular_file_table() {
        let dir = tempfile::tempdir().unwrap();
        let one = dir.path().join("one");
        let two = dir.path().join("two");
        std::fs::write(&one, b"same bytes").unwrap();
        // Identical contents, so a comparison that read the file instead
        // of its identity would call these the same.
        std::fs::write(&two, b"same bytes").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&one, &link).unwrap();

        let one_md = std::fs::metadata(&one).unwrap();
        let one_again = std::fs::File::open(&one).unwrap().metadata().unwrap();
        let two_md = std::fs::metadata(&two).unwrap();
        let dir_md = std::fs::metadata(dir.path()).unwrap();
        // What step 4 saw for a symlink, against what the open returns:
        // the link's own identity versus its target's. This is the pair
        // step 5 compares when a symlink is planted at the staged name.
        let link_md = std::fs::symlink_metadata(&link).unwrap();
        let link_opened = std::fs::File::open(&link).unwrap().metadata().unwrap();

        let cases: &[(&str, &std::fs::Metadata, &std::fs::Metadata, bool)] = &[
            ("one file, stat then fstat", &one_md, &one_again, true),
            ("two files with equal bytes", &one_md, &two_md, false),
            ("a file replaced by another", &two_md, &one_md, false),
            ("a directory at the open", &one_md, &dir_md, false),
            ("a symlink and its target", &link_md, &link_opened, false),
        ];
        for (label, before, opened, want) in cases {
            assert_eq!(is_same_regular_file(before, opened), *want, "{label}");
        }
    }

    /// A not-verified failure bounds a snapshot-chosen package id, and the
    /// worst a header can then carry, the notice plus nineteen such
    /// failures and the tail at the cap of twenty, stays under the 8 KB a
    /// proxy may drop a header at.
    #[test]
    fn not_verified_warning_bounds_a_hostile_package_id() {
        let hostile = format!("evil\r\n\u{7f}\u{20ac}{}", "a".repeat(100_000));
        let pkg = PackageEntry {
            name: hostile.clone(),
            arch: "x86_64".into(),
            ..Default::default()
        };
        let failure = not_verified_warning(&pkg);
        let suffix = ": staged RPM not verified, not exported";
        let id = failure
            .text()
            .expect("a text entry")
            .strip_suffix(suffix)
            .expect("the fixed suffix");
        assert_eq!(id.len(), NOT_VERIFIED_ID_MAX, "{id}");
        assert!(id.starts_with("evil____aaa") && id.ends_with("..."), "{id}");
        assert!(failure.text().expect("a text entry").is_ascii());

        // An ordinary id is untouched.
        let pkg = PackageEntry {
            name: "epel-release".into(),
            arch: "noarch".into(),
            ..Default::default()
        };
        assert_eq!(
            not_verified_warning(&pkg).text().expect("a text entry"),
            "epel-release.noarch: staged RPM not verified, not exported"
        );

        // The header at its worst, serialized as the route serializes it.
        // The notice stands in at 512 bytes, the bound the pipeline's
        // `not_carried_notice_names_owners_and_bounds_its_text` holds the
        // real notice under for hostile names, so this is no smaller than
        // any notice an export can send.
        const NOTICE_TEXT_MAX: usize = 512;
        let mut worst = vec![ExportWarning::notice("n".repeat(NOTICE_TEXT_MAX))];
        worst.extend(std::iter::repeat_n(failure.clone(), 19));
        worst.push(ExportWarning::failure(format!(
            "...and {} more",
            usize::MAX
        )));
        let header = serde_json::to_string(&worst).unwrap();
        assert!(header.len() < 8192, "{} bytes", header.len());
    }

    /// Each refusal [`verify_staged_upload`] can make, paired with an
    /// input that produces it.
    ///
    /// The export tests assert the demotion end to end, which a function
    /// that refused everything for one reason would also satisfy. This is
    /// the table that tells those cases apart, and it is what names the
    /// reaching input for every branch of the verification order.
    #[test]
    fn verify_staged_upload_refusal_table() {
        let dir = tempfile::tempdir().unwrap();
        let canon = dir.path().canonicalize().unwrap();
        let outside = canon.join("outside");
        std::fs::create_dir(&outside).unwrap();
        let sub = canon.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let good = TestRpm::new("good", "1", "1", "noarch").payload(b"ok");
        std::fs::write(canon.join("good-1-1.noarch.rpm"), good.bytes()).unwrap();
        std::fs::write(outside.join("good-1-1.noarch.rpm"), b"elsewhere").unwrap();
        std::fs::write(sub.join("good-1-1.noarch.rpm"), b"nested").unwrap();
        std::fs::write(canon.join("junk-1-1.noarch.rpm"), b"not an rpm").unwrap();
        std::fs::write(canon.join("other-1-1.noarch.rpm"), good.bytes()).unwrap();
        std::fs::write(
            canon.join("marked-1-1.noarch.rpm"),
            TestRpm::new("marked", "1", "1", "noarch")
                .source_package_marker()
                .bytes(),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            outside.join("good-1-1.noarch.rpm"),
            canon.join("link-1-1.noarch.rpm"),
        )
        .unwrap();
        std::fs::create_dir(canon.join("adir-1-1.noarch.rpm")).unwrap();

        let entry = |cache_path: Option<PathBuf>| PackageEntry {
            name: "good".into(),
            version: "1".into(),
            release: "1".into(),
            arch: "noarch".into(),
            disposition: Disposition::included(),
            uploaded: true,
            cache_path: cache_path.map(|p| p.to_string_lossy().into_owned()),
            ..Default::default()
        };

        let cases: Vec<(&str, Option<PathBuf>, Refusal)> = vec![
            ("no recorded path", None, Refusal::NoCachePath),
            (
                "a path that names no file",
                Some(PathBuf::from("/")),
                Refusal::NoBasename,
            ),
            (
                "a basename that would be a hidden file",
                Some(canon.join(".good-1-1.noarch.rpm")),
                Refusal::Name(inspectah_core::rpm_filename::NameError::BadFirstByte),
            ),
            (
                "a basename carrying a shell metacharacter",
                Some(canon.join("good-1$(id)-1.noarch.rpm")),
                Refusal::Name(inspectah_core::rpm_filename::NameError::BadByte { at: 6 }),
            ),
            // Not `Refusal::Name`: `Path::file_name` of
            // `<canon>/../x.rpm` is already `x.rpm`, which the allowlist
            // admits, so a traversal inside `cache_path` is caught by
            // the parent check rather than the name check.
            (
                "a traversal inside the recorded path",
                Some(canon.join("../x.rpm")),
                Refusal::OutsideUploadDir,
            ),
            (
                "a parent that is not the upload directory",
                Some(outside.join("good-1-1.noarch.rpm")),
                Refusal::OutsideUploadDir,
            ),
            (
                "a subdirectory of the upload directory",
                Some(sub.join("good-1-1.noarch.rpm")),
                Refusal::OutsideUploadDir,
            ),
            (
                "a parent that does not resolve at all",
                Some(canon.join("gone").join("good-1-1.noarch.rpm")),
                Refusal::OutsideUploadDir,
            ),
            (
                "nothing staged under that name",
                Some(canon.join("absent-1-1.noarch.rpm")),
                Refusal::Missing,
            ),
            (
                "a symlink at the staged name",
                Some(canon.join("link-1-1.noarch.rpm")),
                Refusal::NotRegularFile,
            ),
            (
                "a directory at the staged name",
                Some(canon.join("adir-1-1.noarch.rpm")),
                Refusal::NotRegularFile,
            ),
            (
                "a file that is not an RPM",
                Some(canon.join("junk-1-1.noarch.rpm")),
                Refusal::NotBinaryRpm,
            ),
            (
                "a binary RPM carrying rpm's source package marker",
                Some(canon.join("marked-1-1.noarch.rpm")),
                Refusal::NotBinaryRpm,
            ),
            (
                "another package's RPM under this package's name",
                Some(canon.join("other-1-1.noarch.rpm")),
                Refusal::OtherPackage,
            ),
        ];

        for (label, cache_path, want) in cases {
            let mut pkg = entry(cache_path);
            // The basename drives the lookup, so the refusals that are
            // about the name need their own package name to match it.
            if let Some(ref cp) = pkg.cache_path {
                if cp.ends_with("link-1-1.noarch.rpm") {
                    pkg.name = "link".into();
                } else if cp.ends_with("adir-1-1.noarch.rpm") {
                    pkg.name = "adir".into();
                } else if cp.ends_with("absent-1-1.noarch.rpm") {
                    pkg.name = "absent".into();
                } else if cp.ends_with("junk-1-1.noarch.rpm") {
                    pkg.name = "junk".into();
                } else if cp.ends_with("other-1-1.noarch.rpm") {
                    pkg.name = "other".into();
                } else if cp.ends_with("marked-1-1.noarch.rpm") {
                    pkg.name = "marked".into();
                }
            }
            let got = verify_staged_upload(&canon, &pkg).err();
            assert_eq!(got, Some(want), "{label}");
        }

        // And the one input that is not a refusal, so the table above
        // cannot be satisfied by a function that refuses everything.
        let mut ok = verify_staged_upload(&canon, &entry(Some(canon.join("good-1-1.noarch.rpm"))))
            .expect("a regular file in the upload directory under a valid name");
        assert_eq!(ok.upload.basename.as_str(), "good-1-1.noarch.rpm");
        assert_eq!(ok.upload.canonical, "good.noarch");
        // The header's version-release equals the host's, so there is
        // no difference to report.
        assert_eq!(ok.upload.uploaded_version, None);
        // The header was read through the handle the copy uses, and the
        // handle is back at the first byte.
        let mut copied = Vec::new();
        std::io::Read::read_to_end(&mut ok.file, &mut copied).unwrap();
        assert_eq!(copied, good.bytes());

        // A different build of the package verifies, and names its own
        // version.
        let newer = TestRpm::new("good", "1", "2", "noarch").epoch(3);
        std::fs::write(canon.join("good-1-1.noarch.rpm"), newer.bytes()).unwrap();
        let ok = verify_staged_upload(&canon, &entry(Some(canon.join("good-1-1.noarch.rpm"))))
            .expect("another build of the same package");
        assert_eq!(ok.upload.uploaded_version.as_deref(), Some("3:1-2"));
    }

    #[test]
    fn match_uploaded_rpm_table() {
        // (the host's package as name, epoch, version, release, arch; the
        // uploaded filename; its header) against the match as (canonical,
        // kind, host_version, uploaded_version), or the header's identity
        // when the filename names a package the header contradicts.
        type Matched<'a> = (&'a str, UploadMatchKind, &'a str, Option<&'a str>);
        type Expected<'a> = Result<Option<Matched<'a>>, &'a str>;
        type HostPackage<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str);
        let httpd = ("httpd", "", "2.4.57", "5.el9", "x86_64");
        let epel = ("epel-release", "", "9", "11.el9", "noarch");
        let tool = ("custom-tool", "", "1.0.0", "1.el9", "x86_64");
        let cases: Vec<(HostPackage, &str, TestRpm, Expected)> = vec![
            // Exact NEVRA, the first branch of the filename lookup.
            (
                httpd,
                "httpd-2.4.57-5.el9.x86_64.rpm",
                TestRpm::new("httpd", "2.4.57", "5.el9", "x86_64"),
                Ok(Some((
                    "httpd.x86_64",
                    UploadMatchKind::Exact,
                    "2.4.57-5.el9",
                    None,
                ))),
            ),
            (
                ("google-chrome-stable", "", "126.0", "1", "x86_64"),
                "google-chrome-stable-126.0-1.x86_64.rpm",
                TestRpm::new("google-chrome-stable", "126.0", "1", "x86_64"),
                Ok(Some((
                    "google-chrome-stable.x86_64",
                    UploadMatchKind::Exact,
                    "126.0-1",
                    None,
                ))),
            ),
            // The Fedora permalink filename: the heuristic name
            // "epel-release-latest" is not the package name, and a
            // progressively shorter prefix finds it. The version is the
            // header's.
            (
                epel,
                "epel-release-latest-9.noarch.rpm",
                TestRpm::new("epel-release", "9", "12.el9", "noarch"),
                Ok(Some((
                    "epel-release.noarch",
                    UploadMatchKind::VersionDiffers,
                    "9-11.el9",
                    Some("9-12.el9"),
                ))),
            ),
            (
                epel,
                "epel-release.noarch.rpm",
                TestRpm::new("epel-release", "9", "11.el9", "noarch"),
                Ok(Some((
                    "epel-release.noarch",
                    UploadMatchKind::Exact,
                    "9-11.el9",
                    None,
                ))),
            ),
            // The filename's version is not evidence: the header's is
            // the one compared, either way round.
            (
                tool,
                "custom-tool-2.0.0-1.el9.x86_64.rpm",
                TestRpm::new("custom-tool", "1.0.0", "1.el9", "x86_64"),
                Ok(Some((
                    "custom-tool.x86_64",
                    UploadMatchKind::Exact,
                    "1.0.0-1.el9",
                    None,
                ))),
            ),
            (
                tool,
                "custom-tool-1.0.0-1.el9.x86_64.rpm",
                TestRpm::new("custom-tool", "2.0.0", "1.el9", "x86_64"),
                Ok(Some((
                    "custom-tool.x86_64",
                    UploadMatchKind::VersionDiffers,
                    "1.0.0-1.el9",
                    Some("2.0.0-1.el9"),
                ))),
            ),
            // A different epoch is a different version, and each side
            // names its epoch only when it is not 0.
            (
                tool,
                "custom-tool-1.0.0-1.el9.x86_64.rpm",
                TestRpm::new("custom-tool", "1.0.0", "1.el9", "x86_64").epoch(1),
                Ok(Some((
                    "custom-tool.x86_64",
                    UploadMatchKind::VersionDiffers,
                    "1.0.0-1.el9",
                    Some("1:1.0.0-1.el9"),
                ))),
            ),
            (
                ("custom-tool", "2", "1.0.0", "1.el9", "x86_64"),
                "custom-tool-1.0.0-1.el9.x86_64.rpm",
                TestRpm::new("custom-tool", "1.0.0", "1.el9", "x86_64").epoch(2),
                Ok(Some((
                    "custom-tool.x86_64",
                    UploadMatchKind::Exact,
                    "2:1.0.0-1.el9",
                    None,
                ))),
            ),
            (
                ("custom-tool", "0", "1.0.0", "1.el9", "x86_64"),
                "custom-tool-1.0.0-1.el9.x86_64.rpm",
                TestRpm::new("custom-tool", "1.0.0", "1.el9", "x86_64"),
                Ok(Some((
                    "custom-tool.x86_64",
                    UploadMatchKind::Exact,
                    "1.0.0-1.el9",
                    None,
                ))),
            ),
            // A filename naming no package: the header names it.
            (
                httpd,
                "(1).rpm",
                TestRpm::new("httpd", "2.4.57", "5.el9", "x86_64"),
                Ok(Some((
                    "httpd.x86_64",
                    UploadMatchKind::Exact,
                    "2.4.57-5.el9",
                    None,
                ))),
            ),
            // Another package's RPM under its own name matches nothing.
            (
                httpd,
                "nginx-1.0-1.el9.x86_64.rpm",
                TestRpm::new("nginx", "1.0", "1.el9", "x86_64"),
                Ok(None),
            ),
            (
                httpd,
                "(1).rpm",
                TestRpm::new("nginx", "1.0", "1.el9", "x86_64"),
                Ok(None),
            ),
            // A filename naming a package the header contradicts, by name
            // or by arch: a noarch build is not an x86_64 package.
            (
                httpd,
                "httpd-2.4.57-5.el9.x86_64.rpm",
                TestRpm::new("nginx", "1.0", "1.el9", "x86_64"),
                Err("nginx-1.0-1.el9.x86_64"),
            ),
            (
                httpd,
                "httpd-2.4.57-5.el9.x86_64.rpm",
                TestRpm::new("httpd", "2.4.57", "5.el9", "noarch"),
                Err("httpd-2.4.57-5.el9.noarch"),
            ),
        ];

        for ((name, epoch, ver, rel, arch), filename, header, want) in cases {
            let mut snap = snapshot_with_repoless(name, ver, rel, arch);
            snap.rpm.as_mut().unwrap().packages_added[0].epoch = epoch.into();
            let session = RefineSession::new(snap);
            let got = session.match_uploaded_rpm(filename, &header.identity());
            let canonical = got
                .as_ref()
                .ok()
                .and_then(Option::as_ref)
                .map(UploadMatch::canonical);
            let got = match &got {
                Ok(m) => Ok(m.as_ref().map(|m| {
                    (
                        canonical.as_deref().unwrap_or_default(),
                        m.match_kind,
                        m.host_version.as_str(),
                        m.uploaded_version.as_deref(),
                    )
                })),
                Err(contradiction) => {
                    assert_eq!(contradiction.named, format!("{name}.{arch}"), "{filename}");
                    Err(contradiction.found.as_str())
                }
            };
            assert_eq!(got, want, "{filename} carrying {header:?}");
        }
    }

    #[test]
    fn match_uploaded_rpm_keeps_a_name_holding_dash_digit() {
        // A standard filename's name ends at its second-to-last `-`. Cut
        // at the first `-<digit>` instead, `foo-2-2-1.x86_64.rpm` names
        // `foo`, and a valid newer `foo-2` reads as a contradiction.
        // (eligible packages as (name, version, release, arch); the
        // uploaded filename; its header) against the canonical match, or
        // (named, found) for a contradiction.
        type Expected<'a> = Result<Option<&'a str>, (&'a str, &'a str)>;
        type Package<'a> = (&'a str, &'a str, &'a str, &'a str);
        let foo = ("foo", "1", "1", "x86_64");
        let foo2 = ("foo-2", "1", "1", "x86_64");
        let java = ("java-17-openjdk", "17.0.1", "1.el9", "x86_64");
        let cases: Vec<(Vec<Package>, &str, TestRpm, Expected)> = vec![
            (
                vec![foo, foo2],
                "foo-2-2-1.x86_64.rpm",
                TestRpm::new("foo-2", "2", "1", "x86_64"),
                Ok(Some("foo-2.x86_64")),
            ),
            (
                vec![foo2, foo],
                "foo-2-2-1.x86_64.rpm",
                TestRpm::new("foo-2", "2", "1", "x86_64"),
                Ok(Some("foo-2.x86_64")),
            ),
            // The shorter name still matches its own newer build.
            (
                vec![foo, foo2],
                "foo-2-1.x86_64.rpm",
                TestRpm::new("foo", "2", "1", "x86_64"),
                Ok(Some("foo.x86_64")),
            ),
            (
                vec![java],
                "java-17-openjdk-17.0.2-1.el9.x86_64.rpm",
                TestRpm::new("java-17-openjdk", "17.0.2", "1.el9", "x86_64"),
                Ok(Some("java-17-openjdk.x86_64")),
            ),
            // A standard filename's full name is the only package it
            // names. With `foo-2` not taking an upload it names none, and
            // the header decides: a valid `foo-2` is staged unmatched, not
            // refused as a contradiction of `foo`.
            (
                vec![foo],
                "foo-2-2-1.x86_64.rpm",
                TestRpm::new("foo-2", "2", "1", "x86_64"),
                Ok(None),
            ),
            (
                vec![foo],
                "foo-2-2-1.x86_64.rpm",
                TestRpm::new("foo", "2", "1", "x86_64"),
                Ok(Some("foo.x86_64")),
            ),
            // A genuine contradiction keeps its refusal.
            (
                vec![foo],
                "foo-2-1.x86_64.rpm",
                TestRpm::new("bar", "2", "1", "x86_64"),
                Err(("foo.x86_64", "bar-2-1.x86_64")),
            ),
            (
                vec![foo, foo2],
                "foo-2-1.x86_64.rpm",
                TestRpm::new("bar", "2", "1", "x86_64"),
                Err(("foo.x86_64", "bar-2-1.x86_64")),
            ),
            (
                vec![foo, foo2],
                "foo-2-2-1.x86_64.rpm",
                TestRpm::new("foo", "2", "1", "x86_64"),
                Err(("foo-2.x86_64", "foo-2-1.x86_64")),
            ),
        ];

        for (packages, filename, header, want) in cases {
            let mut snap = snapshot_with_repoless("unused", "1", "1", "x86_64");
            let template = snap.rpm.as_ref().unwrap().packages_added[0].clone();
            snap.rpm.as_mut().unwrap().packages_added = packages
                .iter()
                .map(|(name, version, release, arch)| PackageEntry {
                    name: (*name).into(),
                    version: (*version).into(),
                    release: (*release).into(),
                    arch: (*arch).into(),
                    ..template.clone()
                })
                .collect();
            let session = RefineSession::new(snap);
            let got = session.match_uploaded_rpm(filename, &header.identity());
            let canonical = got
                .as_ref()
                .ok()
                .and_then(Option::as_ref)
                .map(UploadMatch::canonical);
            let got = match &got {
                Ok(m) => Ok(m.as_ref().and(canonical.as_deref())),
                Err(c) => Err((c.named.as_str(), c.found.as_str())),
            };
            assert_eq!(
                got, want,
                "{filename} carrying {header:?} among {packages:?}"
            );
        }
    }

    #[test]
    fn match_uploaded_rpm_mutates_nothing() {
        // The matcher is the step the handler runs before it has decided to
        // place anything; a match that is never committed has to leave the
        // package exactly as it was.
        let session = RefineSession::new(snapshot_with_repoless(
            "epel-release",
            "9",
            "11.el9",
            "noarch",
        ));
        let generation_before = session.generation();
        let header = TestRpm::new("epel-release", "9", "12.el9", "noarch").identity();
        let matched = session
            .match_uploaded_rpm("epel-release-latest-9.noarch.rpm", &header)
            .expect("the header agrees with the filename")
            .expect("the permalink filename matches epel-release");
        assert_eq!(
            (matched.name.as_str(), matched.arch.as_str()),
            ("epel-release", "noarch")
        );

        let pkg = only_package(&session);
        assert!(!pkg.repoless_cached);
        assert!(!pkg.uploaded);
        assert_eq!(pkg.cache_path, None);
        assert_eq!(pkg.uploaded_version, None);
        assert_eq!(session.generation(), generation_before);
    }

    #[test]
    fn match_uploaded_rpm_skips_non_repoless_packages() {
        // Package has a source_repo (not repo-less), should not match
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "httpd".into(),
                    version: "2.4.57".into(),
                    release: "5.el9".into(),
                    arch: "x86_64".into(),
                    disposition: Disposition::included(),
                    source_repo: "appstream".into(),
                    repoless_annotation: String::new(), // not repo-less
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let session = RefineSession::new(snap);
        let header = TestRpm::new("httpd", "2.4.57", "5.el9", "x86_64").identity();
        assert_eq!(
            session.match_uploaded_rpm("httpd-2.4.57-5.el9.x86_64.rpm", &header),
            Ok(None)
        );
    }

    /// A session whose only package is already `repoless_cached` from the
    /// host's dnf cache.
    fn session_with_dnf_cached_epel() -> RefineSession {
        let mut snap = snapshot_with_repoless("epel-release", "9", "11.el9", "noarch");
        let pkg = &mut snap.rpm.as_mut().unwrap().packages_added[0];
        pkg.repoless_cached = true;
        pkg.cache_path = Some(DNF_CACHE_PATH.into());
        RefineSession::new(snap)
    }

    const DNF_CACHE_PATH: &str =
        "/var/cache/dnf/epel-1234/packages/epel-release-9-11.el9.noarch.rpm";
    const FIRST_UPLOAD_PATH: &str = "/tmp/uploads/epel-release-9-12.el9.noarch.rpm";
    const SECOND_UPLOAD_PATH: &str = "/tmp/uploads/epel-release-9-13.el9.noarch.rpm";

    #[test]
    fn set_uploaded_records_the_dnf_cache_it_displaced() {
        let mut session = session_with_dnf_cached_epel();
        session.set_uploaded(
            "epel-release",
            "noarch",
            PathBuf::from(FIRST_UPLOAD_PATH),
            Some("9-12.el9".into()),
        );

        assert_eq!(
            session.prior_cache("epel-release", "noarch"),
            Some(&PriorCache {
                repoless_cached: true,
                cache_path: Some(DNF_CACHE_PATH.into()),
                uploaded_version: None,
            })
        );
        let pkg = only_package(&session);
        assert!(pkg.uploaded);
        assert!(pkg.repoless_cached);
        assert_eq!(pkg.cache_path.as_deref(), Some(FIRST_UPLOAD_PATH));
        assert_eq!(pkg.uploaded_version.as_deref(), Some("9-12.el9"));
    }

    #[test]
    fn set_uploaded_records_nothing_for_a_package_with_no_cache() {
        // The first half of the condition: an entry that was never
        // `repoless_cached` has no cache state to restore, so removal
        // clears rather than restores.
        let mut session = RefineSession::new(snapshot_with_repoless(
            "epel-release",
            "9",
            "11.el9",
            "noarch",
        ));
        session.set_uploaded(
            "epel-release",
            "noarch",
            PathBuf::from(FIRST_UPLOAD_PATH),
            Some("9-12.el9".into()),
        );

        assert_eq!(session.prior_cache("epel-release", "noarch"), None);
        let pkg = only_package(&session);
        assert!(pkg.uploaded);
        assert!(pkg.repoless_cached);
        assert_eq!(pkg.cache_path.as_deref(), Some(FIRST_UPLOAD_PATH));
    }

    #[test]
    fn set_uploaded_twice_keeps_the_dnf_cache_it_first_displaced() {
        // The second half of the condition: a replacing upload must not
        // overwrite the saved dnf-cache state with the first upload's own
        // staged path, or removal would restore a file it had deleted.
        let mut session = session_with_dnf_cached_epel();
        session.set_uploaded(
            "epel-release",
            "noarch",
            PathBuf::from(FIRST_UPLOAD_PATH),
            Some("9-12.el9".into()),
        );
        session.set_uploaded(
            "epel-release",
            "noarch",
            PathBuf::from(SECOND_UPLOAD_PATH),
            Some("9-13.el9".into()),
        );

        assert_eq!(
            session.prior_cache("epel-release", "noarch"),
            Some(&PriorCache {
                repoless_cached: true,
                cache_path: Some(DNF_CACHE_PATH.into()),
                uploaded_version: None,
            })
        );
        let pkg = only_package(&session);
        assert_eq!(pkg.cache_path.as_deref(), Some(SECOND_UPLOAD_PATH));
        assert_eq!(pkg.uploaded_version.as_deref(), Some("9-13.el9"));
    }

    /// Two dnf-cached packages spelled alike, `custom-tool.x86` for
    /// `noarch` and `custom-tool` for `x86.noarch`: each upload is
    /// recorded against its own package and keeps that package's
    /// displaced cache, whichever the snapshot lists first.
    #[test]
    fn set_uploaded_keeps_each_cache_with_its_own_package_when_two_are_spelled_alike() {
        const FIRST_CACHE: &str = "/var/cache/dnf/a/custom-tool-1-1.el9.x86.noarch.rpm";
        const SECOND_CACHE: &str = "/var/cache/dnf/b/custom-tool.x86-1-1.el9.noarch.rpm";
        let cached = |name: &str, arch: &str, cache: &str| PackageEntry {
            name: name.into(),
            version: "1".into(),
            release: "1.el9".into(),
            arch: arch.into(),
            repoless_cached: true,
            cache_path: Some(cache.into()),
            ..Default::default()
        };
        let mut snap = snapshot_with_repoless("unused", "1", "1", "noarch");
        snap.rpm.as_mut().unwrap().packages_added = vec![
            cached("custom-tool", "x86.noarch", FIRST_CACHE),
            cached("custom-tool.x86", "noarch", SECOND_CACHE),
        ];
        let mut session = RefineSession::new(snap);

        session.set_uploaded(
            "custom-tool.x86",
            "noarch",
            PathBuf::from(FIRST_UPLOAD_PATH),
            None,
        );
        let packages = &session.snapshot().rpm.as_ref().unwrap().packages_added;
        assert!(!packages[0].uploaded, "{packages:#?}");
        assert!(packages[1].uploaded, "{packages:#?}");
        assert_eq!(session.prior_cache("custom-tool", "x86.noarch"), None);

        session.set_uploaded(
            "custom-tool",
            "x86.noarch",
            PathBuf::from(SECOND_UPLOAD_PATH),
            None,
        );
        let cache_of = |name, arch| {
            session
                .prior_cache(name, arch)
                .and_then(|p| p.cache_path.clone())
        };
        assert_eq!(
            cache_of("custom-tool.x86", "noarch").as_deref(),
            Some(SECOND_CACHE)
        );
        assert_eq!(
            cache_of("custom-tool", "x86.noarch").as_deref(),
            Some(FIRST_CACHE)
        );
    }

    #[test]
    fn set_uploaded_bumps_the_generation() {
        let mut session = session_with_dnf_cached_epel();
        let generation_before = session.generation();
        session.set_uploaded(
            "epel-release",
            "noarch",
            PathBuf::from(FIRST_UPLOAD_PATH),
            None,
        );
        assert_eq!(session.generation(), generation_before + 1);
    }

    /// A session over `dir`, with an epel-release entry to match against.
    fn session_over_upload_dir(dir: &Path) -> RefineSession {
        let mut session = RefineSession::new(snapshot_with_repoless(
            "epel-release",
            "9",
            "11.el9",
            "noarch",
        ));
        session.set_upload_dir(dir.to_path_buf());
        session
    }

    #[test]
    fn ensure_upload_dir_creates_a_private_directory() {
        use std::os::unix::fs::MetadataExt;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("snap-uploads");
        let mut session = session_over_upload_dir(&dir);

        session.ensure_upload_dir().expect("fresh directory");

        let md = std::fs::symlink_metadata(&dir).unwrap();
        assert!(md.file_type().is_dir());
        assert_eq!(
            md.mode() & 0o777,
            0o700,
            "upload directory must not be readable or writable by anyone else"
        );
        assert_eq!(
            session.upload_dir_canon(),
            Some(dir.canonicalize().unwrap().as_path())
        );
    }

    #[test]
    fn ensure_upload_dir_sweeps_part_files_once_per_process() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("snap-uploads");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(".upload-dead.part"), b"half an rpm").unwrap();
        std::fs::write(
            dir.join("epel-release-9-11.el9.noarch.rpm"),
            TestRpm::new("epel-release", "9", "11.el9", "noarch").bytes(),
        )
        .unwrap();
        let mut session = session_over_upload_dir(&dir);

        session.ensure_upload_dir().expect("existing directory");

        assert!(
            !dir.join(".upload-dead.part").exists(),
            "a part file from a process that died mid-transfer must not survive"
        );
        assert!(
            dir.join("epel-release-9-11.el9.noarch.rpm").exists(),
            "the sweep removes part files only"
        );
        assert!(
            only_package(&session).uploaded,
            "and the rescan behind it takes the file the sweep left as an upload"
        );

        // A running server never removes a part file by name pattern: the
        // sweep belongs to opening the directory, not to serving a request.
        std::fs::write(dir.join(".upload-live.part"), b"in flight").unwrap();
        session.ensure_upload_dir().expect("already prepared");
        assert!(dir.join(".upload-live.part").exists());
    }

    #[test]
    fn ensure_upload_dir_sweeps_only_regular_part_files() {
        // The `is_file()` guard, with an input for each half: a
        // directory wearing a part file's name turns `remove_file` into
        // an error that would 500 every upload for the life of the
        // process, and a symlink wearing one belongs to whoever made it.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("snap-uploads");
        std::fs::create_dir(&dir).unwrap();
        let link_target = tmp.path().join("target.rpm");
        std::fs::write(&link_target, b"not ours to remove").unwrap();
        std::fs::write(dir.join(".upload-dead.part"), b"half an rpm").unwrap();
        std::fs::create_dir(dir.join(".upload-busy.part")).unwrap();
        std::os::unix::fs::symlink(&link_target, dir.join(".upload-link.part")).unwrap();

        let mut session = session_over_upload_dir(&dir);
        let (_, warnings) = session
            .ensure_upload_dir()
            .expect("the sweep does not fail on entries it will not remove");

        // The two the sweep leaves behind are the two the rescan then
        // refuses to treat as staged RPMs, which is what it reports. The
        // suffix is what they fail on, not the leading dot: the allowlist
        // checks `.rpm` first, and a part file is outside the rule twice
        // over.
        assert_eq!(
            warnings,
            [
                "skipped .upload-busy.part in the upload directory: \
                 staged filename does not end in .rpm",
                "skipped .upload-link.part in the upload directory: \
                 staged filename does not end in .rpm",
            ]
        );
        assert!(!dir.join(".upload-dead.part").exists());
        assert!(
            dir.join(".upload-busy.part").is_dir(),
            "a directory is not a part file"
        );
        assert!(
            std::fs::symlink_metadata(dir.join(".upload-link.part")).is_ok(),
            "a symlink is not a part file"
        );
        assert!(link_target.exists(), "and its target is untouched");
    }

    #[test]
    fn ensure_upload_dir_refuses_a_directory_that_is_not_ours() {
        let tmp = tempfile::tempdir().unwrap();

        // A symlink to a directory another local user pre-created.
        let target = tmp.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        let linked = tmp.path().join("linked-uploads");
        std::os::unix::fs::symlink(&target, &linked).unwrap();
        let err = session_over_upload_dir(&linked)
            .ensure_upload_dir()
            .expect_err("a symlinked upload directory is refused");
        let RefineError::TarballError(message) = err else {
            panic!("expected TarballError, got {err:?}");
        };
        assert_eq!(
            message,
            format!(
                "upload directory {} is a symlink, not a directory",
                linked.display()
            )
        );

        // A directory anyone in the group can write to.
        use std::os::unix::fs::PermissionsExt;
        let shared = tmp.path().join("shared-uploads");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o770)).unwrap();
        let err = session_over_upload_dir(&shared)
            .ensure_upload_dir()
            .expect_err("a group-writable upload directory is refused");
        let RefineError::TarballError(message) = err else {
            panic!("expected TarballError, got {err:?}");
        };
        assert_eq!(
            message,
            format!(
                "upload directory {} is writable by group or other (mode 0770)",
                shared.display()
            )
        );
    }

    #[test]
    fn unmark_uploaded_rpm_clears_uploaded() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("snap-uploads");
        let mut session = session_over_upload_dir(&dir);
        session.ensure_upload_dir().unwrap();
        let staged = dir.join("epel-release-9-12.el9.noarch.rpm");
        std::fs::write(&staged, b"an rpm").unwrap();
        session.set_uploaded(
            "epel-release",
            "noarch",
            staged.clone(),
            Some("9-12.el9".into()),
        );

        assert_eq!(
            session
                .unmark_uploaded_rpm("epel-release", "noarch")
                .unwrap(),
            RemovalOutcome::Removed
        );

        let pkg = only_package(&session);
        assert!(!pkg.uploaded, "a removed upload is no longer an upload");
        assert!(!pkg.repoless_cached);
        assert_eq!(pkg.cache_path, None);
        assert!(!staged.exists());
    }

    #[test]
    fn unmark_uploaded_rpm_leaves_a_dnf_cached_package_alone() {
        // The precondition is `uploaded`, not `repoless_cached`: a
        // package the collector found in the host's dnf cache was never
        // staged here, and `DELETE /api/upload-rpm/<name>/<arch>` must not
        // unlink a file under /var/cache/dnf on the strength of it.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("snap-uploads");
        let host_cached = tmp.path().join("epel-release-9-11.el9.noarch.rpm");
        std::fs::write(&host_cached, b"the host's cached rpm").unwrap();
        let mut snap = snapshot_with_repoless("epel-release", "9", "11.el9", "noarch");
        let pkg = &mut snap.rpm.as_mut().unwrap().packages_added[0];
        pkg.repoless_cached = true;
        pkg.cache_path = Some(host_cached.to_string_lossy().into_owned());
        let mut session = RefineSession::new(snap);
        session.set_upload_dir(dir);

        assert_eq!(
            session
                .unmark_uploaded_rpm("epel-release", "noarch")
                .unwrap(),
            RemovalOutcome::CachedOnly,
            "a package that was never uploaded has no upload to remove"
        );

        assert!(host_cached.exists(), "the host's cached RPM survives");
        let pkg = only_package(&session);
        assert!(pkg.repoless_cached, "and its cache state is untouched");
        assert_eq!(
            pkg.cache_path.as_deref(),
            Some(host_cached.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn unmark_uploaded_rpm_refuses_a_path_outside_the_upload_directory() {
        // `uploaded` and `cache_path` both deserialize from the scan, so
        // the pair proves nothing about where the file is.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("snap-uploads");
        let outside = tmp.path().join("id_ed25519.rpm");
        std::fs::write(&outside, b"not a staged rpm").unwrap();
        let mut snap = snapshot_with_repoless("epel-release", "9", "11.el9", "noarch");
        let pkg = &mut snap.rpm.as_mut().unwrap().packages_added[0];
        pkg.uploaded = true;
        pkg.repoless_cached = true;
        pkg.cache_path = Some(outside.to_string_lossy().into_owned());
        let mut session = RefineSession::new(snap);
        session.set_upload_dir(dir.clone());
        session.ensure_upload_dir().unwrap();

        let err = session
            .unmark_uploaded_rpm("epel-release", "noarch")
            .expect_err("a cache_path outside the upload directory is refused");

        let RefineError::StagedFileRefused(refusal) = &err else {
            panic!("expected StagedFileRefused, got {err:?}");
        };
        // The log keeps the directory; the public message never has it.
        assert_eq!(
            err.to_string(),
            format!(
                "refusing to remove a staged file: id_ed25519.rpm is not in {}",
                dir.canonicalize().unwrap().display()
            )
        );
        assert_eq!(
            refusal.reason(),
            crate::types::StagedFileRefusalReason::OutsideUploadDir
        );
        assert_eq!(
            refusal.public_message(),
            "refusing to remove id_ed25519.rpm: \
             the snapshot records it outside this session's upload directory"
        );
        assert!(outside.exists(), "and nothing is deleted");
        assert!(
            only_package(&session).uploaded,
            "a refusal leaves the entry as it was"
        );
    }

    #[test]
    fn validate_target_rejects_inventory_nm_connection() {
        let snap = test_snapshot();
        let session = RefineSession::new(snap);
        let op = RefinementOp::SetInclude {
            item_id: ItemId::NMConnection {
                path: "/etc/NetworkManager/system-connections/eth0.nmconnection".into(),
            },
            include: true,
            acknowledged: false,
        };
        let result = session.validate_target(&op);
        assert!(
            matches!(result, Err(RefineError::InventoryNotToggleable(_))),
            "NMConnection should be rejected as inventory"
        );
    }

    #[test]
    fn validate_target_rejects_inventory_firewall_zone() {
        let snap = test_snapshot();
        let session = RefineSession::new(snap);
        let op = RefinementOp::SetInclude {
            item_id: ItemId::FirewallZone {
                path: "/etc/firewalld/zones/public.xml".into(),
            },
            include: false,
            acknowledged: false,
        };
        let result = session.validate_target(&op);
        assert!(
            matches!(result, Err(RefineError::InventoryNotToggleable(_))),
            "FirewallZone should be rejected as inventory"
        );
    }

    /// Build a snapshot with one advisory and one actionable config entry.
    fn test_snapshot_with_config_advisory() -> InspectionSnapshot {
        use inspectah_core::types::config::{
            ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
        };
        use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory};

        let entry = |path: &str, disposition: Disposition| ConfigFileEntry {
            path: path.into(),
            kind: ConfigFileKind::Unowned,
            category: ConfigCategory::Other,
            disposition,
            ..Default::default()
        };

        let mut snap = test_snapshot();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                entry(
                    ADVISORY_CONFIG_PATH,
                    Disposition::Informational {
                        advisory: Some(ReportAdvisory::new(
                            AdvisoryType::Modernization,
                            "sysvinit script — port to a systemd unit",
                        )),
                    },
                ),
                entry(ACTIONABLE_CONFIG_PATH, Disposition::included()),
            ],
        });
        snap
    }

    const ADVISORY_CONFIG_PATH: &str = "/etc/init.d/legacy-app";
    const ACTIONABLE_CONFIG_PATH: &str = "/etc/myapp.conf";

    #[test]
    fn validate_target_rejects_advisory_config() {
        let session = RefineSession::new(test_snapshot_with_config_advisory());
        let op = RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: ADVISORY_CONFIG_PATH.into(),
            },
            include: false,
            acknowledged: false,
        };
        let result = session.validate_target(&op);
        assert!(
            matches!(result, Err(RefineError::AdvisoryNotToggleable(_))),
            "advisory config entry should be rejected, got {result:?}"
        );
    }

    #[test]
    fn apply_set_include_on_advisory_config_is_refused_not_silently_dropped() {
        let mut session = RefineSession::new(test_snapshot_with_config_advisory());
        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: ADVISORY_CONFIG_PATH.into(),
            },
            include: false,
            acknowledged: false,
        });
        assert!(
            matches!(result, Err(RefineError::AdvisoryNotToggleable(_))),
            "apply must surface the refusal to the caller, got {result:?}"
        );
        assert_eq!(
            session.timeline_len(),
            0,
            "a refused op must not land on the timeline"
        );
    }

    #[test]
    fn apply_set_include_on_actionable_config_still_succeeds() {
        let mut session = RefineSession::new(test_snapshot_with_config_advisory());
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config {
                    path: ACTIONABLE_CONFIG_PATH.into(),
                },
                include: false,
                acknowledged: false,
            })
            .expect("actionable config entries stay toggleable");
        let projected = session.project_snapshot();
        let files = &projected.config.expect("config section present").files;
        let toggled = files
            .iter()
            .find(|f| f.path == ACTIONABLE_CONFIG_PATH)
            .expect("actionable entry present");
        assert!(!toggled.disposition.is_included());
    }

    /// Advisories are display-only facts, not decisions. Counting them as
    /// excluded made the stats bar contradict the rows beside it, and
    /// zeroed any advisory count derived as the remainder
    /// `total - (included + excluded)`.
    #[test]
    fn config_advisories_are_not_counted_as_excluded_decisions() {
        let session = RefineSession::new(test_snapshot_with_config_advisory());
        let stats = session.view().stats.section(SectionKind::Config);

        assert_eq!(stats.total, 2, "advisories stay visible in the total");
        assert_eq!(stats.included, 1);
        assert_eq!(
            stats.excluded, 0,
            "the advisory was never a candidate, so it was never excluded"
        );
        assert_eq!(stats.informational, 1);
        assert_eq!(
            stats.included + stats.excluded + stats.informational,
            stats.total,
            "the three buckets must partition the section"
        );
    }

    /// Every finding lands in exactly one bucket, in every section, not
    /// just the one that happens to carry an advisory.
    ///
    /// That is all this proves. It counts, it does not assign: the sum
    /// holds whichever bucket receives an item, so a swapped arm passes
    /// here. `section_stats_from_bucket` in
    /// `types.rs` is the guard for the assignment. What this catches is
    /// an arm that increments no bucket or two -- the failure mode a new
    /// `Disposition` variant introduces.
    #[test]
    fn every_section_stat_partitions_its_section() {
        let mut session = RefineSession::new(test_snapshot_with_config_advisory());
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config {
                    path: ACTIONABLE_CONFIG_PATH.into(),
                },
                include: false,
                acknowledged: false,
            })
            .expect("actionable config entries stay toggleable");

        for section in &session.view().stats.sections {
            assert_eq!(
                section.included + section.excluded + section.informational,
                section.total,
                "{:?} buckets must partition the section: {section:?}",
                section.kind
            );
        }
    }

    /// Build a snapshot with non-RPM software for language package pin tests.
    fn test_snapshot_with_lang_packages() -> InspectionSnapshot {
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};

        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection::default()),
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    path: "/opt/venv".into(),
                    name: "venv".into(),
                    method: inspectah_core::util::METHOD_PYTHON_VENV.into(),
                    confidence: "high".into(),
                    disposition: Disposition::included(),
                    packages: vec![
                        LanguagePackage {
                            name: "requests".into(),
                            version: "2.31.0".into(),
                            pinned: false,
                        },
                        LanguagePackage {
                            name: "flask".into(),
                            version: "3.0.0".into(),
                            pinned: false,
                        },
                    ],
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn set_package_pin_applies_and_projects() {
        let snap = test_snapshot_with_lang_packages();
        let mut session = RefineSession::new(snap);

        session
            .apply(RefinementOp::SetPackagePin {
                item_id: ItemId::LanguagePackage {
                    ecosystem: "pip".into(),
                    env_path: "/opt/venv".into(),
                    package: "requests".into(),
                    version: "2.31.0".into(),
                },
                pinned: true,
            })
            .unwrap();

        let projected = session.project_snapshot();
        let nrs = projected.non_rpm_software.as_ref().unwrap();
        let item = nrs.items.iter().find(|i| i.path == "/opt/venv").unwrap();
        let pkg = item.packages.iter().find(|p| p.name == "requests").unwrap();
        assert!(pkg.pinned, "requests should be pinned after SetPackagePin");

        // Other package should remain unpinned
        let flask = item.packages.iter().find(|p| p.name == "flask").unwrap();
        assert!(!flask.pinned, "flask should remain unpinned");
    }

    /// RubyGems installs versions side by side, so one environment can hold
    /// `rake 13.1.0` and `rake 12.3.3`. A pin names its package by name and
    /// version, so pinning one version leaves the other alone, and pinning
    /// the second after the first is a change, not a no-op.
    #[test]
    fn set_package_pin_on_one_version_leaves_the_other_alone() {
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};

        let rake = |version: &str| LanguagePackage {
            name: "rake".into(),
            version: version.into(),
            pinned: false,
        };
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection::default()),
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    path: "/usr/share/gems".into(),
                    name: "system gems".into(),
                    method: inspectah_core::util::METHOD_GEM_SYSTEM.into(),
                    confidence: "medium".into(),
                    disposition: Disposition::included(),
                    packages: vec![rake("13.1.0"), rake("12.3.3")],
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        };
        let mut session = RefineSession::new(snap);
        let pin = |version: &str| RefinementOp::SetPackagePin {
            item_id: ItemId::LanguagePackage {
                ecosystem: "gem".into(),
                env_path: "/usr/share/gems".into(),
                package: "rake".into(),
                version: version.into(),
            },
            pinned: true,
        };
        let pins = |session: &RefineSession| -> Vec<(String, bool)> {
            session.project_snapshot().non_rpm_software.unwrap().items[0]
                .packages
                .iter()
                .map(|p| (p.version.clone(), p.pinned))
                .collect()
        };

        session.apply(pin("12.3.3")).unwrap();
        assert_eq!(
            pins(&session),
            [("13.1.0".to_string(), false), ("12.3.3".to_string(), true)]
        );

        let generation = session.generation;
        session.apply(pin("13.1.0")).unwrap();
        assert_ne!(
            session.generation, generation,
            "a pin on the other version is a change"
        );
        assert_eq!(
            pins(&session),
            [("13.1.0".to_string(), true), ("12.3.3".to_string(), true)]
        );

        let unknown = session.validate_target(&pin("1.0.0"));
        assert!(
            matches!(unknown, Err(RefineError::UnknownTarget(_))),
            "a version the environment does not hold is refused: {unknown:?}"
        );
    }

    #[test]
    fn set_package_pin_is_idempotent() {
        let snap = test_snapshot_with_lang_packages();
        let mut session = RefineSession::new(snap);

        let op = RefinementOp::SetPackagePin {
            item_id: ItemId::LanguagePackage {
                ecosystem: "pip".into(),
                env_path: "/opt/venv".into(),
                package: "requests".into(),
                version: "2.31.0".into(),
            },
            pinned: true,
        };

        session.apply(op.clone()).unwrap();
        let gen_after_first = session.generation;

        // Second apply should be a noop
        session.apply(op).unwrap();
        assert_eq!(
            session.generation, gen_after_first,
            "duplicate SetPackagePin should be a noop"
        );
    }

    #[test]
    fn set_bulk_package_pin_pins_all() {
        let snap = test_snapshot_with_lang_packages();
        let mut session = RefineSession::new(snap);

        session
            .apply(RefinementOp::SetBulkPackagePin {
                ecosystem: "pip".into(),
                env_path: "/opt/venv".into(),
                pinned: true,
            })
            .unwrap();

        let projected = session.project_snapshot();
        let nrs = projected.non_rpm_software.as_ref().unwrap();
        let item = nrs.items.iter().find(|i| i.path == "/opt/venv").unwrap();
        assert!(
            item.packages.iter().all(|p| p.pinned),
            "all packages should be pinned after SetBulkPackagePin"
        );
    }

    #[test]
    fn set_bulk_package_pin_is_idempotent() {
        let snap = test_snapshot_with_lang_packages();
        let mut session = RefineSession::new(snap);

        let op = RefinementOp::SetBulkPackagePin {
            ecosystem: "pip".into(),
            env_path: "/opt/venv".into(),
            pinned: true,
        };

        session.apply(op.clone()).unwrap();
        let gen_after_first = session.generation;

        session.apply(op).unwrap();
        assert_eq!(
            session.generation, gen_after_first,
            "duplicate SetBulkPackagePin should be a noop"
        );
    }

    #[test]
    fn set_package_pin_rejects_unknown_package() {
        let snap = test_snapshot_with_lang_packages();
        let session = RefineSession::new(snap);

        let result = session.validate_target(&RefinementOp::SetPackagePin {
            item_id: ItemId::LanguagePackage {
                ecosystem: "pip".into(),
                env_path: "/opt/venv".into(),
                package: "nonexistent".into(),
                version: "1.0".into(),
            },
            pinned: true,
        });
        assert!(
            matches!(result, Err(RefineError::UnknownTarget(_))),
            "unknown package should be rejected"
        );
    }

    #[test]
    fn set_package_pin_rejects_unknown_env() {
        let snap = test_snapshot_with_lang_packages();
        let session = RefineSession::new(snap);

        let result = session.validate_target(&RefinementOp::SetBulkPackagePin {
            ecosystem: "npm".into(),
            env_path: "/nonexistent".into(),
            pinned: true,
        });
        assert!(
            matches!(result, Err(RefineError::UnknownTarget(_))),
            "unknown environment should be rejected"
        );
    }

    #[test]
    fn set_package_pin_rejects_wrong_item_id() {
        let snap = test_snapshot_with_lang_packages();
        let session = RefineSession::new(snap);

        let result = session.validate_target(&RefinementOp::SetPackagePin {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            pinned: true,
        });
        assert!(
            matches!(result, Err(RefineError::BadRequest(_))),
            "non-LanguagePackage item_id should be rejected"
        );
    }

    #[test]
    fn set_package_pin_survives_timeline_roundtrip() {
        let snap = test_snapshot_with_lang_packages();
        let mut session = RefineSession::new(snap.clone());

        session
            .apply(RefinementOp::SetPackagePin {
                item_id: ItemId::LanguagePackage {
                    ecosystem: "pip".into(),
                    env_path: "/opt/venv".into(),
                    package: "requests".into(),
                    version: "2.31.0".into(),
                },
                pinned: true,
            })
            .unwrap();

        // Serialize the timeline and reconstruct
        let timeline_json = serde_json::to_string(&session.ops_history()).unwrap();
        let deserialized: Vec<AnnotatedOp> = serde_json::from_str(&timeline_json).unwrap();
        assert_eq!(deserialized.len(), 1);
        assert!(deserialized[0].active);

        // Rebuild session from original snapshot and replay
        let mut session2 = RefineSession::new(snap);
        if let RefinementOp::SetPackagePin {
            ref item_id,
            pinned,
        } = deserialized[0].op
        {
            session2
                .apply(RefinementOp::SetPackagePin {
                    item_id: item_id.clone(),
                    pinned,
                })
                .unwrap();
        } else {
            panic!("expected SetPackagePin op");
        }

        let projected = session2.project_snapshot();
        let nrs = projected.non_rpm_software.as_ref().unwrap();
        let item = nrs.items.iter().find(|i| i.path == "/opt/venv").unwrap();
        let pkg = item.packages.iter().find(|p| p.name == "requests").unwrap();
        assert!(
            pkg.pinned,
            "pin state should survive timeline serialization roundtrip"
        );
    }

    /// Confinement of the export's writes from the source tarball and the
    /// aggregate snapshot. Both inputs are supplied by whoever made the
    /// tarball, so every refusal case asserts three things: the call errs,
    /// the victim outside the export root still holds its original bytes,
    /// and nothing at all appeared outside the export root.
    mod export_write_confinement {
        use super::*;
        use inspectah_core::types::Disposition;
        use inspectah_core::types::aggregate::VariantSelection;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        const ORIGINAL: &[u8] = b"ORIGINAL";
        const PWNED: &str = "PWNED";

        /// `sandbox/export` is the export root; `sandbox/victim/authorized_keys`
        /// is what an escape would hit.
        struct Sandbox {
            dir: tempfile::TempDir,
        }

        impl Sandbox {
            fn new() -> Self {
                let dir = tempfile::tempdir().unwrap();
                std::fs::create_dir(dir.path().join("export")).unwrap();
                std::fs::create_dir(dir.path().join("victim")).unwrap();
                std::fs::write(dir.path().join("victim/authorized_keys"), ORIGINAL).unwrap();
                Self { dir }
            }

            fn root(&self) -> &Path {
                self.dir.path()
            }

            fn out(&self) -> PathBuf {
                self.root().join("export")
            }

            fn victim_dir(&self) -> PathBuf {
                self.root().join("victim")
            }

            /// Every path under the sandbox outside `export/` and the
            /// source tarball, without following links.
            fn outside(&self) -> BTreeSet<PathBuf> {
                walkdir::WalkDir::new(self.root())
                    .follow_links(false)
                    .into_iter()
                    .filter_entry(|e| e.path() != self.out())
                    .map(|e| {
                        e.unwrap()
                            .path()
                            .strip_prefix(self.root())
                            .unwrap()
                            .to_path_buf()
                    })
                    .filter(|p| p != Path::new("source.tar.gz"))
                    .collect()
            }

            fn assert_contained(&self, before: &BTreeSet<PathBuf>, what: &str) {
                assert_eq!(
                    std::fs::read(self.victim_dir().join("authorized_keys")).unwrap(),
                    ORIGINAL,
                    "{what}: the victim was written"
                );
                assert_eq!(
                    &self.outside(),
                    before,
                    "{what}: something appeared outside the export root"
                );
            }

            /// Build `source.tar.gz` from `(path, type, payload-or-target)`
            /// rows under a `top/` prefix, after a `top/inspection-snapshot.json`,
            /// writing each name into the header verbatim: `set_path`
            /// refuses `..`, a hostile tarball does not.
            fn tarball(&self, entries: &[(&str, tar::EntryType, &str)]) -> PathBuf {
                let mut rows: Vec<(String, tar::EntryType, &str)> = vec![(
                    "top/inspection-snapshot.json".into(),
                    tar::EntryType::Regular,
                    "{}",
                )];
                rows.extend(
                    entries
                        .iter()
                        .map(|(name, kind, payload)| (format!("top/{name}"), *kind, *payload)),
                );
                self.raw_tarball(&rows)
            }

            /// [`Sandbox::tarball`] with each name as given, no prefix and
            /// no snapshot added.
            fn raw_tarball(&self, entries: &[(String, tar::EntryType, &str)]) -> PathBuf {
                let path = self.root().join("source.tar.gz");
                let file = std::fs::File::create(&path).unwrap();
                let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
                let mut builder = tar::Builder::new(encoder);
                for (full, entry_type, payload) in entries {
                    let mut header = tar::Header::new_gnu();
                    header.set_mode(0o644);
                    header.set_entry_type(*entry_type);
                    assert!(full.len() < 100, "{full} needs a long-name entry");
                    let field = &mut header.as_old_mut().name;
                    field.fill(0);
                    field[..full.len()].copy_from_slice(full.as_bytes());
                    if *entry_type == tar::EntryType::Regular {
                        header.set_size(payload.len() as u64);
                        header.set_cksum();
                        builder.append(&header, payload.as_bytes()).unwrap();
                    } else {
                        header.set_size(0);
                        if !payload.is_empty() {
                            header.set_link_name(payload).unwrap();
                        }
                        header.set_cksum();
                        builder.append(&header, std::io::empty()).unwrap();
                    }
                }
                builder.into_inner().unwrap().finish().unwrap();
                path
            }

            fn extract(
                &self,
                unmanaged: &[&str],
                entries: &[(&str, tar::EntryType, &str)],
            ) -> Result<(), RefineError> {
                let snap = unmanaged_snapshot(unmanaged);
                let source = self.tarball(entries);
                extract_payload_dirs_with_limits(
                    &source,
                    &snap,
                    &VerifiedUploads::new(),
                    &self.out(),
                    &ArchiveLimits::SCAN,
                )
            }
        }

        fn unmanaged_snapshot(paths: &[&str]) -> InspectionSnapshot {
            InspectionSnapshot {
                unmanaged_files: Some(UnmanagedFileSection {
                    items: paths
                        .iter()
                        .map(|p| UnmanagedFile {
                            path: (*p).into(),
                            disposition: Disposition::included(),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            }
        }

        /// Run one refusal case: seed, snapshot what is outside, extract,
        /// then assert all three.
        fn assert_refused(
            sandbox: &Sandbox,
            unmanaged: &[&str],
            entries: &[(&str, tar::EntryType, &str)],
            what: &str,
        ) {
            let before = sandbox.outside();
            let result = sandbox.extract(unmanaged, entries);
            // Containment first: when it fails, the damage is the finding.
            sandbox.assert_contained(&before, what);
            assert!(result.is_err(), "{what}: extraction succeeded");
        }

        /// A digest-named store file, as the aggregate command names one.
        const STORE_KEY: &str = "4ba5a2c0d529ff3d0181ef41e5995308a6aee401478a16941410d7de46d062cb";

        /// [`Sandbox::extract`] for a fleet: the same snapshot with
        /// `aggregate_meta` set.
        fn extract_fleet(
            sandbox: &Sandbox,
            unmanaged: &[&str],
            entries: &[(&str, tar::EntryType, &str)],
        ) -> Result<(), RefineError> {
            let mut snap = unmanaged_snapshot(unmanaged);
            snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
                label: "fleet".into(),
                host_count: 2,
                hostnames: vec!["a".into(), "b".into()],
                merged_at: "2026-12-01T00:00:00Z".into(),
                baseline_provisional: false,
                section_host_counts: Default::default(),
                hosts: Vec::new(),
            });
            let source = sandbox.tarball(entries);
            extract_payload_dirs_with_limits(
                &source,
                &snap,
                &VerifiedUploads::new(),
                &sandbox.out(),
                &ArchiveLimits::SCAN,
            )
        }

        /// A fleet carries its payload store and extracts no `unmanaged/`
        /// entry, which it stages from the store instead; a single host
        /// ignores a store entry and extracts `unmanaged/` as before.
        #[test]
        fn a_fleet_carries_its_store_and_extracts_no_unmanaged_entry() {
            let store_entry = format!("aggregate/unmanaged/{STORE_KEY}");
            let entries = [
                ("unmanaged/opt/x", tar::EntryType::Regular, "payload"),
                ("aggregate/unmanaged/", tar::EntryType::Directory, ""),
                (store_entry.as_str(), tar::EntryType::Regular, "stored"),
            ];
            let fleet = Sandbox::new();
            extract_fleet(&fleet, &["/opt/x"], &entries).expect("a fleet extracts");
            assert_eq!(
                std::fs::read(fleet.out().join(&store_entry)).unwrap(),
                b"stored"
            );
            assert!(!fleet.out().join("unmanaged").exists());

            let host = Sandbox::new();
            host.extract(&["/opt/x"], &entries)
                .expect("a host extracts");
            assert_eq!(
                std::fs::read(host.out().join("unmanaged/opt/x")).unwrap(),
                b"payload"
            );
            assert!(!host.out().join("aggregate").exists());
        }

        /// A store entry that is not a regular file named by a digest, or
        /// that names a path out of the store, fails a fleet's export and
        /// writes nothing outside the root.
        #[test]
        fn a_fleet_store_entry_the_aggregate_did_not_write_is_refused() {
            let link_at_key = format!("aggregate/unmanaged/{STORE_KEY}");
            let cases: [(&str, tar::EntryType, &str, &str); 4] = [
                (
                    "aggregate/unmanaged/../../victim/authorized_keys",
                    tar::EntryType::Regular,
                    PWNED,
                    "traversal",
                ),
                (
                    "aggregate/unmanaged/not-a-digest",
                    tar::EntryType::Regular,
                    PWNED,
                    "a name that is not a digest",
                ),
                (
                    "aggregate/unmanaged/sub/x",
                    tar::EntryType::Regular,
                    PWNED,
                    "a nested name",
                ),
                (link_at_key.as_str(), tar::EntryType::Symlink, "", "a link"),
            ];
            for (name, entry_type, payload, what) in cases {
                let s = Sandbox::new();
                let target = s.victim_dir().join("authorized_keys");
                let payload = if entry_type == tar::EntryType::Symlink {
                    target.to_str().unwrap().to_owned()
                } else {
                    payload.to_owned()
                };
                let before = s.outside();
                let result = extract_fleet(&s, &[], &[(name, entry_type, payload.as_str())]);
                s.assert_contained(&before, what);
                assert!(result.is_err(), "{what}: extraction succeeded");
            }
        }

        #[test]
        fn route_one_traversal_onto_an_existing_file_is_refused() {
            let s = Sandbox::new();
            assert_refused(
                &s,
                &["/../../victim/authorized_keys"],
                &[(
                    "unmanaged/../../victim/authorized_keys",
                    tar::EntryType::Regular,
                    PWNED,
                )],
                "route one, existing target",
            );
        }

        #[test]
        fn route_one_traversal_into_a_missing_directory_is_refused() {
            let s = Sandbox::new();
            assert_refused(
                &s,
                &["/../../newdir/f"],
                &[("unmanaged/../../newdir/f", tar::EntryType::Regular, PWNED)],
                "route one, missing directory",
            );
            assert!(
                !s.root().join("newdir").exists(),
                "a directory was created outside the root"
            );
        }

        #[test]
        fn route_two_symlink_then_file_at_one_path_is_refused() {
            let s = Sandbox::new();
            let target = s.victim_dir().join("authorized_keys");
            assert_refused(
                &s,
                &["/opt/x"],
                &[
                    (
                        "unmanaged/opt/x",
                        tar::EntryType::Symlink,
                        target.to_str().unwrap(),
                    ),
                    ("unmanaged/opt/x", tar::EntryType::Regular, PWNED),
                ],
                "route two",
            );
        }

        /// Not a regression test for the fix: before it, `symlink()`
        /// already failed with `EEXIST` on the file written first, so the
        /// victim was never reached. It pins that the order stays refused.
        #[test]
        fn route_two_file_then_symlink_at_one_path_is_refused() {
            let s = Sandbox::new();
            let target = s.victim_dir().join("authorized_keys");
            assert_refused(
                &s,
                &["/opt/x"],
                &[
                    ("unmanaged/opt/x", tar::EntryType::Regular, PWNED),
                    (
                        "unmanaged/opt/x",
                        tar::EntryType::Symlink,
                        target.to_str().unwrap(),
                    ),
                ],
                "route two, reversed",
            );
        }

        #[test]
        fn route_2b_file_beneath_a_symlinked_ancestor_is_refused() {
            let s = Sandbox::new();
            let target = s.victim_dir();
            assert_refused(
                &s,
                &["/opt/d", "/opt/d/authorized_keys"],
                &[
                    (
                        "unmanaged/opt/d",
                        tar::EntryType::Symlink,
                        target.to_str().unwrap(),
                    ),
                    (
                        "unmanaged/opt/d/authorized_keys",
                        tar::EntryType::Regular,
                        PWNED,
                    ),
                ],
                "route 2b",
            );
        }

        /// The source tarball is read through the same decompressed-stream
        /// budget as the loader, so a PAX record the `tar` crate would
        /// buffer whole is refused while it is read.
        #[test]
        fn a_pax_record_past_the_stream_budget_is_refused() {
            const TEST_BUDGET: u64 = 64 * 1024;
            let s = Sandbox::new();
            let body = format!(" comment={}\n", "c".repeat(2 * TEST_BUDGET as usize));
            let mut len = body.len() + 1;
            while format!("{len}{body}").len() != len {
                len += 1;
            }
            let record = format!("{len}{body}");
            let source = s.root().join("source.tar.gz");
            let encoder = flate2::write::GzEncoder::new(
                std::fs::File::create(&source).unwrap(),
                flate2::Compression::fast(),
            );
            let mut builder = tar::Builder::new(encoder);
            for (name, entry_type, data) in [
                (
                    "top/PaxHeaders/x",
                    tar::EntryType::XHeader,
                    record.as_bytes(),
                ),
                (
                    "top/unmanaged/opt/x",
                    tar::EntryType::Regular,
                    PWNED.as_bytes(),
                ),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_path(name).unwrap();
                header.set_entry_type(entry_type);
                header.set_mode(0o644);
                header.set_size(data.len() as u64);
                header.set_cksum();
                builder.append(&header, data).unwrap();
            }
            builder.into_inner().unwrap().finish().unwrap();

            let result = extract_payload_dirs_with_limits(
                &source,
                &unmanaged_snapshot(&["/opt/x"]),
                &VerifiedUploads::new(),
                &s.out(),
                &ArchiveLimits {
                    stream_bytes: TEST_BUDGET,
                    ..ArchiveLimits::SCAN
                },
            );
            match result {
                Err(RefineError::ArchiveSafety(msg)) => {
                    assert!(msg.contains("decompressed"), "{msg}");
                }
                other => panic!("expected ArchiveSafety, got: {other:?}"),
            }
            assert!(!s.out().join("unmanaged/opt/x").exists());
        }

        #[test]
        fn a_symlink_already_under_the_export_root_is_not_written_through() {
            // The ancestor check reads the disk, not only the entries this
            // extraction has seen: an earlier export step could leave one.
            let s = Sandbox::new();
            std::fs::create_dir(s.out().join("unmanaged")).unwrap();
            std::os::unix::fs::symlink(s.victim_dir(), s.out().join("unmanaged/opt")).unwrap();
            assert_refused(
                &s,
                &["/opt/authorized_keys"],
                &[(
                    "unmanaged/opt/authorized_keys",
                    tar::EntryType::Regular,
                    PWNED,
                )],
                "pre-existing symlink under the export root",
            );
        }

        #[test]
        fn a_symlinked_ancestor_with_a_fresh_leaf_creates_nothing_outside() {
            // The leaf does not exist in the victim directory, so `create_new`
            // cannot be what refuses it: only the ancestor check stands between
            // the entry and a new file outside the root.
            let s = Sandbox::new();
            let target = s.victim_dir();
            assert_refused(
                &s,
                &["/opt/d", "/opt/d/planted"],
                &[
                    (
                        "unmanaged/opt/d",
                        tar::EntryType::Symlink,
                        target.to_str().unwrap(),
                    ),
                    ("unmanaged/opt/d/planted", tar::EntryType::Regular, PWNED),
                ],
                "route 2b, fresh leaf",
            );
            let s = Sandbox::new();
            std::fs::create_dir(s.out().join("unmanaged")).unwrap();
            std::os::unix::fs::symlink(s.victim_dir(), s.out().join("unmanaged/opt")).unwrap();
            assert_refused(
                &s,
                &["/opt/planted"],
                &[("unmanaged/opt/planted", tar::EntryType::Regular, PWNED)],
                "pre-existing symlinked ancestor, fresh leaf",
            );
        }

        #[test]
        fn a_symlink_already_at_the_leaf_is_not_written_through() {
            // No entry in this tarball names the link, so the seen set cannot
            // refuse it; only `create_new` on the leaf does.
            let s = Sandbox::new();
            std::fs::create_dir_all(s.out().join("unmanaged/opt")).unwrap();
            std::os::unix::fs::symlink(
                s.victim_dir().join("authorized_keys"),
                s.out().join("unmanaged/opt/x"),
            )
            .unwrap();
            assert_refused(
                &s,
                &["/opt/x"],
                &[("unmanaged/opt/x", tar::EntryType::Regular, PWNED)],
                "pre-existing leaf symlink",
            );
        }

        #[test]
        fn a_hardlink_entry_is_refused() {
            let s = Sandbox::new();
            assert_refused(
                &s,
                &["/opt/h"],
                &[(
                    "unmanaged/opt/h",
                    tar::EntryType::Link,
                    "top/unmanaged/opt/other",
                )],
                "hardlink",
            );
            assert!(
                std::fs::symlink_metadata(s.out().join("unmanaged/opt/h")).is_err(),
                "something was created at the hardlink's path"
            );
        }

        #[test]
        fn a_special_file_entry_is_refused() {
            for (entry_type, what) in [
                (tar::EntryType::Fifo, "fifo"),
                (tar::EntryType::Char, "char device"),
                (tar::EntryType::Block, "block device"),
            ] {
                let s = Sandbox::new();
                assert_refused(
                    &s,
                    &["/opt/dev"],
                    &[("unmanaged/opt/dev", entry_type, "")],
                    what,
                );
                assert!(
                    std::fs::symlink_metadata(s.out().join("unmanaged/opt/dev")).is_err(),
                    "{what}"
                );
            }
        }

        /// No tarball holds a link under `unmanaged/`: the links archive
        /// beside the Containerfile carries them. A source tarball that
        /// holds one, as a scan written before that change does, is
        /// refused, naming the member and the link rule. A link under
        /// `base-links/` is accepted (the agreement table's accepted row).
        #[test]
        fn an_unmanaged_link_member_is_refused() {
            let s = Sandbox::new();
            let before = s.outside();
            let result = s.extract(
                &["/opt/app/bin/run", "/opt/app/current"],
                &[
                    (
                        "unmanaged/opt/app/bin/run",
                        tar::EntryType::Regular,
                        "#!/bin/sh\n",
                    ),
                    (
                        "unmanaged/opt/app/current",
                        tar::EntryType::Symlink,
                        "/opt/app/lib/tool-1.2",
                    ),
                ],
            );
            s.assert_contained(&before, "an unmanaged link");
            match result {
                Err(RefineError::ArchiveSafety(msg)) => {
                    assert!(msg.contains("unmanaged/opt/app/current"), "{msg}");
                    assert!(
                        msg.contains("links are only accepted under base-links/"),
                        "{msg}"
                    );
                }
                other => panic!("expected ArchiveSafety, got: {other:?}"),
            }
            assert!(std::fs::symlink_metadata(s.out().join("unmanaged/opt/app/current")).is_err());
        }

        #[test]
        fn a_name_containing_two_dots_extracts() {
            let s = Sandbox::new();
            s.extract(
                &["/opt/app/foo..bar"],
                &[(
                    "unmanaged/opt/app/foo..bar",
                    tar::EntryType::Regular,
                    "data",
                )],
            )
            .expect("`..` inside a name is not traversal");
            assert_eq!(
                std::fs::read(s.out().join("unmanaged/opt/app/foo..bar")).unwrap(),
                b"data"
            );
        }

        /// Small limits for the export's source read and pack step.
        fn small_limits(stream_bytes: u64) -> ArchiveLimits {
            ArchiveLimits {
                stream_bytes,
                ..ArchiveLimits::SCAN
            }
        }

        /// The uncompressed tar of `source`, and `bytes` gzipped.
        fn tar_of(source: &Path) -> Vec<u8> {
            let mut out = Vec::new();
            std::io::Read::read_to_end(
                &mut flate2::read::GzDecoder::new(std::fs::File::open(source).unwrap()),
                &mut out,
            )
            .unwrap();
            out
        }

        fn gzip(bytes: &[u8]) -> Vec<u8> {
            use std::io::Write;
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(bytes).unwrap();
            e.finish().unwrap()
        }

        /// Every refusal of the source tarball, by the reader or by the
        /// export's own routing, is a refused archive, never a server
        /// fault.
        #[test]
        fn export_source_refusals_are_archive_safety() {
            let refused = |what: &str, result: Result<(), RefineError>| {
                assert!(
                    matches!(result, Err(RefineError::ArchiveSafety(_))),
                    "{what}: {result:?}"
                );
            };
            let s = Sandbox::new();
            refused(
                "a repo-less member that is a link",
                s.extract(
                    &[],
                    &[("repoless-packages/a.rpm", tar::EntryType::Symlink, "/etc/x")],
                ),
            );
            let s = Sandbox::new();
            refused(
                "a store key that is not a digest",
                extract_fleet(
                    &s,
                    &[],
                    &[(
                        "aggregate/unmanaged/not-a-digest",
                        tar::EntryType::Regular,
                        "x",
                    )],
                ),
            );
            let s = Sandbox::new();
            refused(
                "a duplicate unmanaged member",
                s.extract(
                    &["/opt/x"],
                    &[
                        ("unmanaged/opt/x", tar::EntryType::Regular, "a"),
                        ("unmanaged/opt/x", tar::EntryType::Regular, "b"),
                    ],
                ),
            );

            let s = Sandbox::new();
            let content: String = (0..20_000u32)
                .map(|i| char::from(b'a' + (i * 7 % 26) as u8))
                .collect();
            let source = s.tarball(&[("unmanaged/opt/x", tar::EntryType::Regular, &content)]);
            let len = tar_of(&source).len() as u64;
            refused(
                "one byte over the stream limit",
                extract_payload_dirs_with_limits(
                    &source,
                    &unmanaged_snapshot(&["/opt/x"]),
                    &VerifiedUploads::new(),
                    &s.out(),
                    &small_limits(len - 1),
                ),
            );

            let good = std::fs::read(&source).unwrap();
            let tar_bytes = tar_of(&source);
            let mut corrupt = good.clone();
            let middle = corrupt.len() / 2;
            corrupt[middle] ^= 0xff;
            let truncated = gzip(&tar_bytes[..2048 + 4000]);
            let mut bad_sum = tar_bytes.clone();
            bad_sum[1024 + 10] ^= 0x01;
            for (what, bytes) in [
                ("corrupt gzip", corrupt),
                ("a truncated tar", truncated),
                ("a header with a bad checksum", gzip(&bad_sum)),
            ] {
                let s = Sandbox::new();
                let path = s.root().join("bad.tar.gz");
                std::fs::write(&path, bytes).unwrap();
                refused(
                    what,
                    extract_payload_dirs_with_limits(
                        &path,
                        &unmanaged_snapshot(&["/opt/x"]),
                        &VerifiedUploads::new(),
                        &s.out(),
                        &ArchiveLimits::SCAN,
                    ),
                );
            }
        }

        /// A member below the top directory only by a cut at the first
        /// `/` is refused: `../unmanaged/x` is not `unmanaged/x`.
        #[test]
        fn export_refuses_unchecked_prefix() {
            let s = Sandbox::new();
            let source = s.raw_tarball(&[
                (
                    "top/inspection-snapshot.json".into(),
                    tar::EntryType::Regular,
                    "{}",
                ),
                ("../unmanaged/x".into(), tar::EntryType::Regular, PWNED),
            ]);
            let before = s.outside();
            let result = extract_payload_dirs_with_limits(
                &source,
                &unmanaged_snapshot(&["/x"]),
                &VerifiedUploads::new(),
                &s.out(),
                &ArchiveLimits::SCAN,
            );
            s.assert_contained(&before, "../unmanaged/x");
            assert!(
                matches!(result, Err(RefineError::ArchiveSafety(_))),
                "{result:?}"
            );
            assert!(!s.out().join("unmanaged/x").exists());
        }

        /// A variant write that fails below a link names the path with its
        /// control characters replaced.
        #[test]
        fn variant_write_error_is_sanitized() {
            let s = Sandbox::new();
            let variants = s.out().join("aggregate/variants");
            std::fs::create_dir_all(&variants).unwrap();
            std::os::unix::fs::symlink(s.victim_dir(), variants.join("e\x1btc")).unwrap();
            let snap = InspectionSnapshot {
                config: Some(ConfigSection {
                    withheld: Vec::new(),
                    files: vec![ConfigFileEntry {
                        path: "/e\x1btc/app.conf".into(),
                        content: PWNED.into(),
                        variant_selection: VariantSelection::Alternative,
                        ..Default::default()
                    }],
                }),
                ..Default::default()
            };
            let text = write_aggregate_variants(&snap, &s.out())
                .expect_err("a link is not a directory")
                .to_string();
            assert!(!text.contains('\x1b'), "{text:?}");
            assert!(text.contains("e?tc"), "{text}");
        }

        #[test]
        fn aggregate_variant_paths_cannot_leave_the_export_root() {
            // `aggregate/variants/` plus three `..` reaches the sandbox; a
            // `//` path is still absolute after one `strip_prefix('/')`, and
            // `Path::join` lets an absolute path replace the base.
            let cases: [fn(&Sandbox) -> String; 2] = [
                |_| "/../../../victim".to_string(),
                |s| format!("/{}", s.victim_dir().display()),
            ];
            for case in cases {
                let s = Sandbox::new();
                let path = case(&s);
                let snap = InspectionSnapshot {
                    config: Some(ConfigSection {
                        withheld: Vec::new(),
                        files: vec![ConfigFileEntry {
                            path: path.clone(),
                            content: PWNED.into(),
                            variant_selection: VariantSelection::Alternative,
                            ..Default::default()
                        }],
                    }),
                    ..Default::default()
                };
                let before = s.outside();
                let result = write_aggregate_variants(&snap, &s.out());
                s.assert_contained(&before, &path);
                assert!(result.is_err(), "{path}: aggregate variant write succeeded");
            }
        }
    }
}

/// The export's pack step holds the tarball to the limits the reader
/// holds it to.
#[cfg(test)]
mod export_pack_limits {
    use super::*;

    #[test]
    fn export_writer_limit_is_archive_safety() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("refined.tar.gz");
        let limits = ArchiveLimits {
            member_bytes: 64,
            ..ArchiveLimits::SCAN
        };
        let result = render_refine_export_with_limits(
            &InspectionSnapshot::new(),
            &tarball,
            None,
            None,
            None,
            None,
            &limits,
        );
        match result {
            Err(RefineError::ArchiveSafety(msg)) => {
                assert!(msg.contains("member size limit"), "{msg}");
                assert!(msg.contains(" at "), "names the member: {msg}");
            }
            other => panic!("expected ArchiveSafety, got {other:?}"),
        }
        assert!(!tarball.exists(), "no tarball is left behind");

        let unwritable = dir.path().join("missing-dir/refined.tar.gz");
        let result = render_refine_export_with_limits(
            &InspectionSnapshot::new(),
            &unwritable,
            None,
            None,
            None,
            None,
            &ArchiveLimits::SCAN,
        );
        assert!(
            matches!(result, Err(RefineError::TarballError(_))),
            "{result:?}"
        );
    }
}

/// Refine's export writes the links archive and its listing from its
/// projected snapshot, as it renders the Containerfile from it.
#[cfg(test)]
mod export_links {
    use super::*;
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
    use inspectah_core::types::ownership::{
        AccountRef, Mode, Ownership, OwnershipSection, PathRecord,
    };
    use inspectah_pipeline::render::links_tar::{UNMANAGED_LINKS_LIST, UNMANAGED_LINKS_TAR};
    use std::os::unix::fs::PermissionsExt;

    const FILES: [(&str, &[u8]); 2] = [("/opt/app/a", b"a = 1\n"), ("/opt/app/b", b"b = 2\n")];
    const CURRENT: &str = "/opt/app/current";
    const RUN: &str = "/opt/app/bin/run";
    /// Excluded at scan, alone in its directory.
    const OLD: &str = "/opt/app/legacy/old";
    const APP_MODE: u16 = 0o750;
    const LEGACY_MODE: u16 = 0o710;

    fn root_owned(bits: u16) -> Ownership {
        let root = AccountRef::Named {
            name: AccountName::parse("root").unwrap(),
            id: 0,
        };
        Ownership::Recorded {
            owner: root.clone(),
            group: root,
            mode: Mode::new(bits).unwrap(),
        }
    }

    fn link(path: &str, target: &str, mtime: u64, included: bool) -> UnmanagedFile {
        let mut item = UnmanagedFile {
            path: path.into(),
            file_type: FileType::Symlink,
            link_target: target.into(),
            disposition: if included {
                Disposition::included()
            } else {
                Disposition::excluded()
            },
            ..Default::default()
        };
        item.provenance.last_modified = mtime;
        item
    }

    /// `/opt/app`'s two files and two links a directory `COPY` carries,
    /// and a link the scan excluded, scanned, bundled and packed as
    /// `inspectah scan` writes it.
    fn scan_tarball(dir: &Path) -> PathBuf {
        use inspectah_collect::executor::mock::MockExecutor;
        let mut items: Vec<UnmanagedFile> = FILES
            .iter()
            .map(|(path, _)| UnmanagedFile {
                path: (*path).into(),
                file_type: FileType::DataFile,
                disposition: Disposition::included(),
                ..Default::default()
            })
            .collect();
        items.push(link(CURRENT, "v2", 1_700_000_101, true));
        items.push(link(RUN, "../run", 1_700_000_102, true));
        items.push(link(OLD, "/usr/lib64/old", 1_700_000_103, false));
        let mut ownership = OwnershipSection::default();
        for (path, record) in [
            (
                "/opt/app",
                PathRecord::Directory {
                    host: root_owned(APP_MODE),
                    clamp: None,
                },
            ),
            (
                "/opt/app/legacy",
                PathRecord::Directory {
                    host: root_owned(LEGACY_MODE),
                    clamp: None,
                },
            ),
        ]
        .into_iter()
        .chain(FILES.iter().map(|(path, _)| {
            (
                *path,
                PathRecord::File {
                    host: root_owned(0o644),
                    clamp: None,
                },
            )
        })) {
            ownership
                .paths
                .insert(Destination::new(path).unwrap(), record);
        }
        let mut snap = InspectionSnapshot {
            unmanaged_files: Some(UnmanagedFileSection {
                items,
                ..Default::default()
            }),
            ownership: Some(ownership),
            ..crate::own_base::with_own_base(InspectionSnapshot::new())
        };
        let host_root = dir.join("host");
        let mut host = MockExecutor::new();
        for (path, bytes) in FILES {
            let on_disk = host_root.join(&path[1..]);
            std::fs::create_dir_all(on_disk.parent().unwrap()).unwrap();
            std::fs::write(&on_disk, bytes).unwrap();
            host = host.with_file_bytes(path, bytes);
        }
        let tree = dir.join("scan");
        inspectah_pipeline::render::unmanaged::bundle_unmanaged_files(
            &mut snap,
            &tree,
            &host_root,
            &inspectah_core::machine_state::ScreenedExecutor::new(&host),
        )
        .unwrap();
        inspectah_pipeline::render::render_all(
            &snap,
            &inspectah_core::traits::renderer::RenderContext { target: None },
            &tree,
        )
        .unwrap();
        let tarball = dir.join("scan.tar.gz");
        inspectah_pipeline::render::tarball::create_tarball(
            &tree,
            &tarball,
            "scan",
            &ArchiveLimits::SCAN,
        )
        .unwrap();
        tarball
    }

    /// The export of the scan at `scan` after `ops`, unpacked under `dir`.
    fn export_after(scan: &Path, dir: &Path, name: &str, ops: &[(&str, bool)]) -> PathBuf {
        let mut session = crate::tarball::from_tarball(scan).unwrap();
        session.set_tarball_path(scan.to_path_buf());
        for (path, include) in ops {
            session
                .apply(crate::types::RefinementOp::SetInclude {
                    item_id: crate::types::ItemId::UnmanagedFile {
                        path: (*path).into(),
                    },
                    include: *include,
                    acknowledged: true,
                })
                .unwrap_or_else(|e| panic!("{name}: {path}: {e:?}"));
        }
        let tarball = dir.join(format!("{name}.tar.gz"));
        session
            .export_plan(session.generation())
            .unwrap()
            .render(&tarball)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let unpacked = dir.join(name);
        tar::Archive::new(flate2::read::GzDecoder::new(
            std::fs::File::open(&tarball).unwrap(),
        ))
        .unpack(&unpacked)
        .unwrap();
        unpacked.join(name)
    }

    /// The links archive's paths, or `None` when there is none.
    fn archived(root: &Path) -> Option<Vec<String>> {
        let file = std::fs::File::open(root.join(UNMANAGED_LINKS_TAR)).ok()?;
        Some(
            tar::Archive::new(file)
                .entries()
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    assert_eq!(e.header().entry_type(), tar::EntryType::Symlink);
                    format!("/{}", e.path().unwrap().display())
                })
                .collect(),
        )
    }

    /// The paths `unmanaged-links.txt` lists, or `None` when there is none.
    fn listed(root: &Path) -> Option<Vec<String>> {
        let list = std::fs::read_to_string(root.join(UNMANAGED_LINKS_LIST)).ok()?;
        Some(
            list.lines()
                .map(|l| l.split(" -> ").next().unwrap().to_owned())
                .collect(),
        )
    }

    #[test]
    fn refine_export_reflects_link_edits() {
        let dir = tempfile::tempdir().unwrap();
        let scan = scan_tarball(dir.path());
        let both = Some(vec![RUN.to_owned(), CURRENT.to_owned()]);
        // (case, ops, the archived and listed paths)
        type Case<'a> = (&'a str, Vec<(&'a str, bool)>, Option<Vec<String>>);
        let cases: Vec<Case<'_>> = vec![
            ("untouched", vec![], both.clone()),
            (
                "one excluded",
                vec![(CURRENT, false)],
                Some(vec![RUN.to_owned()]),
            ),
            ("both excluded", vec![(CURRENT, false), (RUN, false)], None),
            (
                "the scan's exclusion included",
                vec![(OLD, true)],
                Some(vec![RUN.to_owned(), CURRENT.to_owned(), OLD.to_owned()]),
            ),
            ("a sibling file excluded", vec![(FILES[1].0, false)], None),
        ];
        for (name, ops, want) in cases {
            let root = export_after(&scan, dir.path(), name, &ops);
            assert_eq!(archived(&root), want, "{name}: the archive");
            assert_eq!(listed(&root), want, "{name}: the listing");
            let containerfile = std::fs::read_to_string(root.join("Containerfile")).unwrap();
            assert_eq!(
                containerfile.contains("ADD unmanaged-links.tar /"),
                want.is_some(),
                "{name}:\n{containerfile}"
            );
            if name == "a sibling file excluded" {
                for (path, target) in [(CURRENT, "v2"), (RUN, "../run")] {
                    let dir = Path::new(path).parent().unwrap().display().to_string();
                    let line = format!("RUN mkdir -p -- '{dir}' && ln -sfn -- '{target}' '{path}'");
                    assert!(
                        containerfile.contains(&line),
                        "{name}: {line}\n{containerfile}"
                    );
                }
            }
            if name == "the scan's exclusion included" {
                let legacy = root.join("unmanaged/opt/app/legacy");
                let meta = std::fs::symlink_metadata(&legacy)
                    .unwrap_or_else(|e| panic!("{name}: {}: {e}", legacy.display()));
                assert!(meta.is_dir(), "{name}");
                assert_eq!(
                    meta.permissions().mode() & 0o7777,
                    u32::from(LEGACY_MODE),
                    "{name}"
                );
            }
        }
    }
}

/// The package, group, repo and repo-key write sites on rows that hold a
/// reason. Single-host normalization still rewrites every decided package
/// at session load, so these set the reason on the opened snapshot after
/// the session is built, and the op's own write is what is tested.
#[cfg(test)]
mod operator_writes_with_reasons {
    use super::*;
    use inspectah_core::defaults::reasons::{DefaultReason, RepoOwnershipCause};
    use inspectah_core::types::rpm::{InstalledGroup, PackageState};

    const KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-vendor";

    fn reason() -> Option<DefaultReason> {
        Some(DefaultReason::InstalledWith {
            parents: vec!["vendor-app.x86_64".into()],
        })
    }

    fn file_reason() -> Option<DefaultReason> {
        Some(DefaultReason::RepoOwnership {
            cause: RepoOwnershipCause::Unnamed,
        })
    }

    /// A vendor repo with one package, its `.repo` file and its key, the
    /// package in a group, each included with a reason on the opened
    /// snapshot.
    fn session() -> RefineSession {
        let mut snap = InspectionSnapshot::new();
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: "2026-11-30T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "vendor-lib".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "vendor".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            repo_files: vec![inspectah_core::types::rpm::RepoFile {
                path: "/etc/yum.repos.d/vendor.repo".into(),
                content: format!(
                    "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n\
                     gpgkey=file://{KEY}\n"
                ),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            gpg_keys: vec![inspectah_core::types::rpm::RepoFile {
                path: KEY.into(),
                content: "key-data".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            installed_groups: Some(vec![InstalledGroup {
                name: "Vendor".into(),
                members: vec!["vendor-lib".into()],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
                ..Default::default()
            }]),
            ..Default::default()
        });
        let mut session = RefineSession::new(snap);
        let rpm = session.original.rpm.as_mut().unwrap();
        rpm.packages_added[0].disposition = Disposition::decided(true, reason());
        rpm.repo_files[0].disposition = Disposition::decided(true, file_reason());
        rpm.gpg_keys[0].disposition = Disposition::decided(true, file_reason());
        session.cached_view = None;
        session.cached_render_context = None;
        session.cached_decisions = None;
        session.recompute_view();
        session
    }

    fn rpm(session: &RefineSession) -> RpmSection {
        session.snapshot_projected().rpm.unwrap()
    }

    fn excluded_and_edited(reason: Option<DefaultReason>) -> Disposition {
        Disposition::decided(true, reason).with_edit(false)
    }

    #[test]
    fn package_group_repo_and_key_writes_keep_a_populated_reason() {
        let package = ItemId::Package {
            name: "vendor-lib".into(),
            arch: "x86_64".into(),
        };
        let group = ItemId::Group {
            name: "Vendor".into(),
        };
        for item_id in [package, group] {
            let mut session = session();
            session
                .apply(RefinementOp::SetInclude {
                    item_id: item_id.clone(),
                    include: false,
                    acknowledged: false,
                })
                .unwrap_or_else(|e| panic!("{item_id:?}: {e:?}"));
            assert_eq!(
                rpm(&session).packages_added[0].disposition,
                excluded_and_edited(reason()),
                "{item_id:?}"
            );
        }

        let mut session = session();
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Repo {
                    path: "vendor".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        let rpm = rpm(&session);
        assert_eq!(
            rpm.packages_added[0].disposition,
            excluded_and_edited(reason())
        );
        assert_eq!(
            rpm.repo_files[0].disposition,
            excluded_and_edited(file_reason())
        );
        assert_eq!(
            rpm.gpg_keys[0].disposition,
            excluded_and_edited(file_reason())
        );
    }
}

/// Turning a repo back on restores the selection it had when it was
/// turned off (spec § 9.1, decision 56).
#[cfg(test)]
mod repo_restore_tests {
    use super::*;
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::aggregate::AggregatePrevalence;
    use inspectah_core::types::rpm::{InstalledGroup, PackageState, RepoFile};

    const REPO: &str = "vendor";

    fn decided(include: bool, reason: Option<DefaultReason>, edited: bool) -> Disposition {
        Disposition::Decided {
            include,
            reason,
            edited,
        }
    }

    fn installed_with() -> Option<DefaultReason> {
        Some(DefaultReason::InstalledWith {
            parents: vec!["leaf".into()],
        })
    }

    fn pkg(name: &str, repo: &str, disposition: Disposition) -> PackageEntry {
        PackageEntry {
            name: name.into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: repo.into(),
            disposition,
            ..Default::default()
        }
    }

    /// A `Verified` repo holding an included leaf, an excluded
    /// dependency, a package the operator will exclude, an informational
    /// member, two packages changed while the repo is off, and a `warn`
    /// package the operator included; plus a group reaching one of them.
    fn restore_snapshot() -> InspectionSnapshot {
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            baseline: inspectah_core::baseline::BaselineData {
                image_digest: "sha256:test".into(),
                packages: std::collections::BTreeMap::new(),
                extracted_at: "2026-01-01T00:00:00Z".into(),
                release: Default::default(),
                accounts: Default::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            },
            rpm: Some(RpmSection {
                packages_added: vec![
                    pkg("leaf", REPO, Disposition::included()),
                    pkg("dep", REPO, decided(false, installed_with(), false)),
                    pkg("opx", REPO, Disposition::included()),
                    pkg("info", REPO, Disposition::informational()),
                    pkg(
                        "ownon",
                        REPO,
                        decided(false, Some(DefaultReason::NotNeeded), false),
                    ),
                    pkg(
                        "grpx",
                        REPO,
                        decided(false, Some(DefaultReason::NotNeeded), false),
                    ),
                    pkg(
                        "warnpkg",
                        REPO,
                        decided(true, Some(DefaultReason::UnknownProvenance), true),
                    ),
                    pkg("other", "appstream", Disposition::included()),
                ],
                repo_files: vec![RepoFile {
                    path: "/etc/yum.repos.d/vendor.repo".into(),
                    content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n"
                        .into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                installed_groups: Some(vec![InstalledGroup {
                    name: "tools".into(),
                    members: vec!["grpx".into(), "other".into()],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn set_repo(include: bool) -> RefinementOp {
        RefinementOp::SetInclude {
            item_id: ItemId::Repo { path: REPO.into() },
            include,
            acknowledged: false,
        }
    }

    fn set_pkg(name: &str, include: bool) -> RefinementOp {
        RefinementOp::SetInclude {
            item_id: package_id(name),
            include,
            acknowledged: false,
        }
    }

    fn set_group(include: bool) -> RefinementOp {
        RefinementOp::SetInclude {
            item_id: ItemId::Group {
                name: "tools".into(),
            },
            include,
            acknowledged: false,
        }
    }

    fn package_id(name: &str) -> ItemId {
        ItemId::Package {
            name: name.into(),
            arch: "x86_64".into(),
        }
    }

    fn disposition(snap: &InspectionSnapshot, name: &str) -> Disposition {
        snap.rpm
            .as_ref()
            .unwrap()
            .packages_added
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("no package {name}"))
            .disposition
            .clone()
    }

    fn package_dispositions(snap: &InspectionSnapshot) -> Vec<(String, Disposition)> {
        snap.rpm
            .as_ref()
            .unwrap()
            .packages_added
            .iter()
            .map(|p| (p.name.clone(), p.disposition.clone()))
            .collect()
    }

    /// Each case: the ops applied in order, the left-unchanged list the
    /// last op reports, and the exact disposition expected of each named
    /// package afterwards. Packages a case does not name keep the value
    /// the opened snapshot gives them.
    #[test]
    fn repo_reenable_restores_remembered_selection() {
        type Case = (
            &'static str,
            fn(&mut InspectionSnapshot),
            Vec<RefinementOp>,
            Vec<&'static str>,
            Vec<(&'static str, Disposition)>,
        );
        let unchanged: fn(&mut InspectionSnapshot) = |_| {};
        let warn_left = decided(false, Some(DefaultReason::UnknownProvenance), true);
        let cases: Vec<Case> = vec![
            (
                "untouched members come back as the scan left them",
                unchanged,
                vec![set_repo(false), set_repo(true)],
                vec!["warnpkg"],
                vec![
                    ("leaf", Disposition::included()),
                    ("dep", decided(false, installed_with(), false)),
                    ("opx", Disposition::included()),
                    ("info", Disposition::informational()),
                    ("warnpkg", warn_left.clone()),
                ],
            ),
            (
                "the operator's exclusion before the exclude comes back",
                unchanged,
                vec![set_pkg("opx", false), set_repo(false), set_repo(true)],
                vec!["warnpkg"],
                vec![
                    ("opx", decided(false, None, true)),
                    ("leaf", Disposition::included()),
                ],
            ),
            (
                "a package included by its own op while off stays included",
                unchanged,
                vec![set_repo(false), set_pkg("ownon", true), set_repo(true)],
                vec!["warnpkg"],
                vec![
                    ("ownon", decided(true, Some(DefaultReason::NotNeeded), true)),
                    ("dep", decided(false, installed_with(), false)),
                ],
            ),
            (
                "a package excluded by a group switch while off stays excluded",
                unchanged,
                vec![
                    set_repo(false),
                    set_pkg("grpx", true),
                    set_group(false),
                    set_repo(true),
                ],
                vec!["warnpkg"],
                vec![
                    ("grpx", decided(false, Some(DefaultReason::NotNeeded), true)),
                    ("leaf", Disposition::included()),
                ],
            ),
            (
                "a second exclude while off keeps the first memory",
                unchanged,
                vec![
                    set_repo(false),
                    set_pkg("leaf", true),
                    set_repo(false),
                    set_repo(true),
                ],
                vec!["warnpkg"],
                vec![
                    ("leaf", Disposition::included()),
                    ("dep", decided(false, installed_with(), false)),
                ],
            ),
            (
                "a second off and on cycle restores the same selection",
                unchanged,
                vec![
                    set_pkg("opx", false),
                    set_repo(false),
                    set_repo(true),
                    set_repo(false),
                    set_repo(true),
                ],
                vec![],
                vec![
                    ("leaf", Disposition::included()),
                    ("dep", decided(false, installed_with(), false)),
                    ("opx", decided(false, None, true)),
                    ("info", Disposition::informational()),
                    ("warnpkg", warn_left.clone()),
                ],
            ),
            (
                "a repo off with no exclude in the active timeline returns to the scan's defaults",
                |snap| {
                    let rpm = snap.rpm.as_mut().unwrap();
                    rpm.repo_files[0].disposition = Disposition::excluded();
                    for p in rpm
                        .packages_added
                        .iter_mut()
                        .filter(|p| p.source_repo == REPO)
                    {
                        if p.disposition.is_decided() {
                            p.disposition = p.disposition.with_edit(false);
                        }
                    }
                    let warn = rpm
                        .packages_added
                        .iter_mut()
                        .find(|p| p.name == "warnpkg")
                        .unwrap();
                    warn.disposition =
                        decided(false, Some(DefaultReason::UnknownProvenance), false);
                },
                vec![set_repo(true)],
                vec![],
                vec![
                    ("leaf", Disposition::included()),
                    ("dep", decided(false, installed_with(), true)),
                    ("opx", Disposition::included()),
                    ("info", Disposition::informational()),
                    (
                        "warnpkg",
                        decided(false, Some(DefaultReason::UnknownProvenance), false),
                    ),
                ],
            ),
        ];

        for (name, mutate, ops, left, expected) in cases {
            let mut snap = restore_snapshot();
            mutate(&mut snap);
            let opened = snap.clone();
            let mut session = RefineSession::new(snap);
            let mut outcome = OpOutcome::default();
            for op in ops {
                outcome = session
                    .apply_with_outcome(op.clone())
                    .unwrap_or_else(|e| panic!("{name}: {op:?}: {e}"));
            }
            let want: Vec<ItemId> = left.iter().map(|n| package_id(n)).collect();
            assert_eq!(outcome.left_unchanged, want, "{name}: left unchanged");
            let projected = session.snapshot_projected();
            for (pkg, want) in &expected {
                assert_eq!(&disposition(&projected, pkg), want, "{name}: {pkg}");
            }
            // The informational member never changes, in any case.
            assert_eq!(
                disposition(&projected, "info"),
                disposition(&opened, "info"),
                "{name}: info"
            );
        }
    }

    fn write_tarball(path: &Path, snap: &InspectionSnapshot) {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        let json = serde_json::to_string(&crate::own_base::with_own_base(snap.clone())).unwrap();
        let gz = GzEncoder::new(std::fs::File::create(path).unwrap(), Compression::default());
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_path("host/inspection-snapshot.json").unwrap();
        header.set_size(json.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append(&header, json.as_bytes()).unwrap();
        tar.finish().unwrap();
    }

    /// The projection a fresh session gives for `ops`, applied in order.
    fn projection_of(
        snap: &InspectionSnapshot,
        ops: &[RefinementOp],
    ) -> Vec<(String, Disposition)> {
        let mut fresh = RefineSession::new(snap.clone());
        for op in ops {
            fresh.apply(op.clone()).unwrap();
        }
        package_dispositions(&fresh.snapshot_projected())
    }

    /// The memory is read from the active timeline, so undo, redo, reset
    /// and resume each give the projection the timeline names.
    #[test]
    fn repo_reenable_restore_through_undo_redo_reset_and_resume() {
        let snap = restore_snapshot();
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("restore.tar.gz");
        write_tarball(&tarball, &snap);
        let opened = crate::tarball::from_tarball(&tarball)
            .unwrap()
            .snapshot()
            .clone();
        let ops = [set_pkg("opx", false), set_repo(false), set_repo(true)];

        let mut session = RefineSession::new_with_tarball(opened.clone(), tarball.clone());
        for op in &ops {
            session.apply(op.clone()).unwrap();
        }
        let at = |s: &RefineSession| package_dispositions(&s.snapshot_projected());
        assert_eq!(
            at(&session),
            projection_of(&opened, &ops),
            "after the include"
        );

        session.undo().unwrap();
        assert_eq!(
            at(&session),
            projection_of(&opened, &ops[..2]),
            "undo the include"
        );
        session.redo().unwrap();
        assert_eq!(
            at(&session),
            projection_of(&opened, &ops),
            "redo the include"
        );
        session.undo().unwrap();
        session.undo().unwrap();
        assert_eq!(
            at(&session),
            projection_of(&opened, &ops[..1]),
            "undo the exclude too"
        );

        // Resume mid-timeline: the redo tail is kept and the projection
        // is the live one's.
        let resumed = RefineSession::resume_from(&tarball).unwrap().unwrap();
        assert_eq!(at(&resumed), at(&session), "resume after two undos");
        let mut resumed = resumed;
        resumed.redo().unwrap();
        resumed.redo().unwrap();
        session.redo().unwrap();
        session.redo().unwrap();
        assert_eq!(at(&resumed), at(&session), "redo after resume");
        assert_eq!(at(&session), projection_of(&opened, &ops), "redo both");

        // Resume at the end.
        let resumed = RefineSession::resume_from(&tarball).unwrap().unwrap();
        assert_eq!(at(&resumed), at(&session), "resume at the end");

        session.reset().unwrap();
        assert_eq!(at(&session), projection_of(&opened, &[]), "reset");
    }

    /// The label's dependency count holds only packages that come along.
    #[test]
    fn unlisted_dependencies_leave_out_what_stays_behind() {
        let on_no_host = AggregatePrevalence {
            explicit_on: Some(0),
            ..Default::default()
        };
        let on_one_host = AggregatePrevalence {
            explicit_on: Some(1),
            ..Default::default()
        };
        let excluded = |reason| decided(false, reason, false);
        for (disposition, aggregate, want) in [
            (Disposition::included(), None, true),
            (excluded(None), None, false),
            (excluded(installed_with()), None, true),
            (decided(false, installed_with(), true), None, true),
            (excluded(Some(DefaultReason::NotNeeded)), None, false),
            (
                excluded(Some(DefaultReason::NotIncludedOnEveryHost)),
                Some(on_no_host),
                true,
            ),
            (
                excluded(Some(DefaultReason::NotIncludedOnEveryHost)),
                Some(on_one_host),
                false,
            ),
        ] {
            let case = format!("{disposition:?}, {aggregate:?}");
            let entry = PackageEntry {
                aggregate,
                ..pkg("p", REPO, disposition)
            };
            assert_eq!(is_unlisted_dependency(&entry), want, "{case}");
        }
    }

    /// A repo whose files the image has is on, whatever its packages'
    /// state, so including it is refused and no dependency is included.
    #[test]
    fn including_a_carried_repo_is_refused() {
        let mut session = RefineSession::new(restore_snapshot());
        for ops in [vec![], vec![set_pkg("leaf", false), set_pkg("opx", false)]] {
            for op in ops {
                session.apply(op).unwrap();
            }
            let before = package_dispositions(&session.snapshot_projected());
            match session.apply(set_repo(true)) {
                Err(RefineError::NoopTarget(m)) => assert_eq!(
                    m,
                    "repo 'vendor' is already kept, with its files and keys carried"
                ),
                other => panic!("{other:?}"),
            }
            assert_eq!(package_dispositions(&session.snapshot_projected()), before);
        }
    }

    /// The repo's file left out by the snapshot, as a fleet's merge leaves
    /// out one that not every host has: turning the repo on carries the
    /// file and keeps the choice the operator made while it was off.
    #[test]
    fn a_first_include_keeps_the_operators_choices() {
        let mut snap = restore_snapshot();
        snap.rpm.as_mut().unwrap().repo_files[0].disposition =
            decided(false, Some(DefaultReason::NotOnEveryHost), false);
        let mut session = RefineSession::new(snap);
        for op in [
            set_pkg("opx", false),
            set_pkg("ownon", true),
            set_repo(true),
        ] {
            session.apply(op).unwrap();
        }
        let projected = session.snapshot_projected();
        assert!(
            projected.rpm.as_ref().unwrap().repo_files[0]
                .disposition
                .is_included()
        );
        for (name, want) in [
            ("leaf", Disposition::included()),
            ("dep", decided(false, installed_with(), false)),
            ("opx", decided(false, None, true)),
            ("ownon", decided(true, Some(DefaultReason::NotNeeded), true)),
        ] {
            assert_eq!(disposition(&projected, name), want, "{name}");
        }
    }

    /// A refined export with the repo off, opened again: nothing in the
    /// session remembers the exclude. One include gives the packages the
    /// scan's defaults and the install list the first session opened with,
    /// through undo and redo too.
    #[test]
    fn a_first_include_on_a_reopened_export_restores_the_install_list() {
        let mut snap = restore_snapshot();
        {
            let rpm = snap.rpm.as_mut().unwrap();
            rpm.installed_groups = None;
            // `pulled` is a dependency the scan leaves included: the
            // install list leaves it to dnf.
            rpm.packages_added
                .push(pkg("pulled", REPO, Disposition::included()));
            rpm.leaf_packages = Some(
                ["leaf", "opx", "other", "warnpkg"]
                    .map(|n| format!("{n}.x86_64"))
                    .into(),
            );
            rpm.packages_added.retain(|p| p.name != "warnpkg");
        }
        let mut first = RefineSession::new(snap);
        let opened = first.view().containerfile_preview.clone();
        assert!(!opened.contains("pulled"), "{opened}");
        first.apply(set_repo(false)).unwrap();

        let mut second = RefineSession::new(first.snapshot_projected());
        let off = second.view().containerfile_preview.clone();
        assert!(!off.contains("    leaf"), "{off}");
        second.apply(set_repo(true)).unwrap();
        assert_eq!(second.view().containerfile_preview, opened);
        second.undo().unwrap();
        assert_eq!(second.view().containerfile_preview, off);
        second.redo().unwrap();
        assert_eq!(second.view().containerfile_preview, opened);
        second.apply(set_repo(false)).unwrap();
        second.apply(set_repo(true)).unwrap();
        assert_eq!(second.view().containerfile_preview, opened);
    }
    /// The Containerfile of the export `session` writes.
    fn exported_containerfile(session: &RefineSession) -> String {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.tar.gz");
        session
            .export_plan(session.generation())
            .unwrap()
            .render(&path)
            .unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            if entry.path().unwrap().ends_with("Containerfile") {
                let mut text = String::new();
                entry.read_to_string(&mut text).unwrap();
                return text;
            }
        }
        panic!("the export holds a Containerfile");
    }

    /// `pulled` is a dependency the scan leaves included and to dnf. One
    /// session excludes it, by its own switch, its group's or its repo's,
    /// and exports. Over that export, an include the operator makes of the
    /// package or its group lists it and names it, in the preview and the
    /// export, and the repo's switch alone never names it.
    #[test]
    fn an_operators_include_on_a_reopened_export_is_named() {
        let mut snap = restore_snapshot();
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added = vec![
            pkg("leaf", REPO, Disposition::included()),
            pkg("pulled", REPO, Disposition::included()),
        ];
        rpm.leaf_packages = Some(vec!["leaf.x86_64".into()]);
        rpm.installed_groups = Some(vec![InstalledGroup {
            name: "tools".into(),
            members: vec!["pulled".into()],
            // Not proved complete, so its members are named one by one.
            ..Default::default()
        }]);

        let own = |include| set_pkg("pulled", include);
        let cases: Vec<(&str, Vec<RefinementOp>, Vec<RefinementOp>, bool)> = vec![
            ("its own switch", vec![own(false)], vec![own(true)], true),
            (
                "its group's switch",
                vec![set_group(false)],
                vec![set_group(true)],
                true,
            ),
            (
                "its own switch, the repo off",
                vec![set_repo(false)],
                vec![own(true), set_repo(true)],
                true,
            ),
            (
                "its own switch, then the repo off and on",
                vec![own(false)],
                vec![own(true), set_repo(false), set_repo(true)],
                true,
            ),
            (
                "the repo's switch alone",
                vec![set_repo(false)],
                vec![set_repo(true)],
                false,
            ),
        ];
        for (name, before, after, named) in cases {
            let mut first = RefineSession::new(snap.clone());
            for op in before {
                first.apply(op).unwrap();
            }
            let mut session = RefineSession::new(first.snapshot_projected());
            for op in after {
                session.apply(op).unwrap();
            }
            let view = session.view();
            let listed = view.packages.iter().any(|p| p.entry.name == "pulled");
            assert_eq!(listed, named, "{name}: listed");
            let line = "    pulled \\";
            assert_eq!(
                view.containerfile_preview.contains(line),
                named,
                "{name}: preview:\n{}",
                view.containerfile_preview
            );
            let exported = exported_containerfile(&session);
            assert_eq!(
                exported.contains(line),
                named,
                "{name}: export:\n{exported}"
            );
        }
    }
}
