//! Config tree materialization — writes config files from snapshot to output.
//!
//! Materializes the following config artifacts:
//! - Config files (snap.config.files where include=true)
//! - Repo files (snap.rpm.repo_files)
//! - GPG keys (snap.rpm.gpg_keys)
//! - Firewall zones (snap.network.firewall_zones)
//! - Kernel/boot: the kargs.d file, an offer of the stager's decision like
//!   the others (the kernel config files themselves, sysctl files
//!   included, are `snap.config.files` entries, written on their own
//!   decision)
//! - Systemd drop-ins (both config/ and drop-ins/)
//! - Generated timer units
//! - Quadlet units
//! - Flatpak manifests + provisioning service
//! - Non-RPM env files

use inspectah_core::baseline::BasePath;
use inspectah_core::machine_state;
use inspectah_core::redaction::holds_redaction_token;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderError;
use inspectah_core::types::config::AUTHSELECT_CONF_PATH;
use inspectah_core::types::containers::QuadletUnit;
use inspectah_core::types::kernelboot::{ArgumentTally, KernelBootSection};
use inspectah_core::types::machine_state::MachineStateMember;
use inspectah_core::types::nonrpm::{FileType, PayloadRedaction, UncheckedPayload, UnmanagedFile};
use inspectah_core::types::units::{UNIT_TYPE_SUFFIXES, UnitName};
use inspectah_core::types::verified_upload::VerifiedUploads;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::mount_rename::{MountDecision, mount_renames};
use super::ownership::{OwnershipPlan, withheld_file_mode};
use super::safety::{BareWord, canonical_spelling, has_line_break_or_control};
use super::selinux::SELINUX_CONFIG;
use super::users::toml_string;
use crate::archive::is_single_normal_component;

/// The directory systemd reads the administrator's unit files from. A
/// zero-length unit file directly in it is a mask.
pub(crate) const ETC_UNIT_DIR: &str = "/etc/systemd/system";

/// The account databases the users and groups section claims: a host's
/// copy would replace the base's accounts. The scan records none of them
/// as a config row.
const ACCOUNT_FILES: [&str; 6] = [
    "/etc/passwd",
    "/etc/shadow",
    "/etc/group",
    "/etc/gshadow",
    "/etc/subuid",
    "/etc/subgid",
];

/// The locale file the kernel and boot section claims. The scan records
/// it as the section's locale, never as a config row.
const LOCALE_CONF: &str = "/etc/locale.conf";

/// The provisioning service inspectah generates for flatpak applications.
pub(crate) const FLATPAK_SERVICE: &str = "flatpak-provision.service";

/// Where the export writes the kernel arguments it migrates from the
/// host's cmdline (bootc's kargs.d).
pub(crate) const KARGS_PATH: &str = "/usr/lib/bootc/kargs.d/inspectah-migrated.toml";

/// Where the Containerfile's `COPY quadlet/` puts every quadlet unit
/// the export carries, whatever directory the scan read it from.
pub(crate) const QUADLET_DIR: &str = "/etc/containers/systemd";

/// The export directory quadlet units are staged under, by file name.
pub(crate) const QUADLET_STAGING_DIR: &str = "quadlet";

/// The export directory that holds the files carried under a directory the
/// base image has as a symbolic link ([`WithheldWhy::UnderBaseLink`]), at
/// their destination path. No `COPY` reads it: a directory `COPY` onto the
/// link would replace it with a directory holding only the copied files.
pub const BASE_LINKS_DIR: &str = "base-links";

/// The comment the kargs file opens with. Fixed text: nothing from the
/// snapshot reaches a comment there.
const KARGS_HEADER: &str = "# Migrated from kernel cmdline by inspectah\n";

/// What an owed kernel argument shows in place of its redacted value.
const KARGS_VALUE_HOLE: &str = "<value>";

pub use inspectah_core::types::destination::{Destination, PathError};

/// Whether a zero-length file at `dest` is a mask: a file directly in
/// `/etc/systemd/system` named with a unit type suffix.
fn is_unit_file_path(dest: &Destination) -> bool {
    dest.as_str().rsplit_once('/').is_some_and(|(dir, name)| {
        dir == ETC_UNIT_DIR
            && name.rsplit_once('.').is_some_and(|(stem, suffix)| {
                !stem.is_empty() && UNIT_TYPE_SUFFIXES.contains(&suffix)
            })
    })
}

/// Why the export withholds a file it was offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WithheldWhy {
    /// A zero-length file at a unit path is a mask (§ 10.2 rule 1).
    ZeroLengthUnitFile,
    /// Another staged file has this destination, or needs it as a
    /// directory.
    Conflict { other: Destination },
    /// A unit inspectah generates has the name of a collected unit,
    /// `unit`, the file of the generated unit that collides; `reserved_by`
    /// says where the reservation of that name came from (§ 10.2 item 3). Every file of the
    /// generated unit is withheld, the paired service of a generated timer
    /// included.
    GeneratedNameCollision {
        unit: UnitName,
        reserved_by: Reservation,
    },
    /// An unmanaged file offered a path under `/etc/systemd/system`
    /// ([`unmanaged_unit_path`]). The unmanaged-files section copies its
    /// files after the unit state section, outside this decision, so it
    /// would be a second writer of a unit path.
    UnmanagedUnitPath,
    /// The destination is a machine-state class member's file: its path
    /// classifies to a withheld rule, it is a `config.withheld` path, or
    /// the offered content is a keytab or a whole-file private key. For
    /// the machine-id, the image keeps the base image's empty file, which
    /// is what makes first boot keep the rendered unit states (§ 10.1,
    /// § 10.2 "Never the machine-id").
    MachineState { member: MachineStateMember },
    /// An unmanaged text file redaction could not check: the scan's
    /// bundler left it out rather than ship it as read.
    UncheckedPayload { reason: UncheckedPayload },
    /// An unmanaged symlink whose target held a credential
    /// ([`PayloadRedaction::LinkTargetCredential`]): the export does not
    /// recreate it.
    LinkTargetCredential,
    /// A fleet's unmanaged file with a key whose bytes no input tarball
    /// held ([`UnmanagedFile::payload_not_in_inputs`]): the aggregate has
    /// no copy to ship (convergence spec § 6.2).
    PayloadNotInInputs,
    /// `link`, a directory above the destination, is a symbolic link to
    /// `target` in the base image (`baseline.paths`), so a directory
    /// `COPY` would replace the link. The file is staged under
    /// [`BASE_LINKS_DIR`] instead of the copied tree (containerfile
    /// simplification spec § 7.5). `target` is the link's text as the
    /// scan recorded it, absolute or relative.
    UnderBaseLink { link: Destination, target: String },
}

/// How the collected unit a generated unit's name collides with is known
/// (§ 10.2 "What the plan takes" item 3), which decides the advice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reservation {
    /// A row the operator can exclude: an included state change, or an
    /// included config entry or drop-in row at the unit's path. Excluding
    /// that row and the unit's file lets the generated unit back in.
    Row,
    /// The units section names the unit with no row to exclude: an
    /// inventory entry with no state change, as a package's unit at its
    /// preset is, or a mount finding.
    Inventory,
}

impl WithheldWhy {
    /// The variant's name, as refine's view names why a file is withheld
    /// (§ 11.1). The one place it is spelled.
    pub fn name(&self) -> &'static str {
        match self {
            Self::ZeroLengthUnitFile => "ZeroLengthUnitFile",
            Self::Conflict { .. } => "Conflict",
            Self::GeneratedNameCollision { .. } => "GeneratedNameCollision",
            Self::UnmanagedUnitPath => "UnmanagedUnitPath",
            Self::MachineState { .. } => "MachineState",
            Self::UncheckedPayload { .. } => "UncheckedPayload",
            Self::LinkTargetCredential => "LinkTargetCredential",
            Self::PayloadNotInInputs => "PayloadNotInInputs",
            Self::UnderBaseLink { .. } => "UnderBaseLink",
        }
    }

    /// What the Containerfile's FIXME says after the path of the file
    /// withheld at `at`, and refine's text for the row that offered it.
    pub fn describe(&self, at: &Destination) -> String {
        self.describe_with(at, &super::advisory::no_escape)
    }

    /// [`describe`](Self::describe)'s text with each path or unit name it
    /// substitutes passed through `escape`, as the Markdown audit writes
    /// host values. The one place this text is written.
    pub fn describe_with(&self, at: &Destination, escape: super::advisory::Escape<'_>) -> String {
        match self {
            Self::ZeroLengthUnitFile => "a zero-length file at a unit path is a mask; \
                 the export carries a mask only as a systemctl mask command"
                .to_owned(),
            Self::Conflict { other } if other == at => {
                "another offer at this path has different content; \
                 exclude one of the two"
                    .to_owned()
            }
            Self::Conflict { other } => format!(
                "{} is also staged, and one of the two paths is a directory \
                 of the other; exclude one of the two",
                escape(other.as_str())
            ),
            Self::GeneratedNameCollision {
                unit,
                reserved_by: Reservation::Row,
            } => format!(
                "inspectah generates this file for a unit, and {} is a unit collected \
                 from the host; the generated file is not written over it",
                escape(unit.as_str())
            ),
            Self::GeneratedNameCollision {
                unit,
                reserved_by: Reservation::Inventory,
            } => format!(
                "inspectah generates this file for a unit, and {} is a unit the host \
                 already has, with no row to exclude; the generated file is not written \
                 over it",
                escape(unit.as_str())
            ),
            Self::UnmanagedUnitPath => UNMANAGED_UNIT_PATH.to_owned(),
            Self::MachineState {
                member: MachineStateMember::MachineId,
            } => MACHINE_ID_KEPT.to_owned(),
            Self::MachineState { member } => format!(
                "a machine-state file ({}) belongs to one host; its contents are left out of \
                 the configuration",
                member.as_str()
            ),
            Self::UncheckedPayload { reason } => format!(
                "inspectah could not check this unmanaged file for credentials: {}, so the \
                 export leaves it out rather than ship it as read; check it on the host and \
                 supply it yourself",
                reason.describe()
            ),
            Self::LinkTargetCredential => LINK_TARGET_CREDENTIAL.to_owned(),
            Self::PayloadNotInInputs => PAYLOAD_NOT_IN_INPUTS.to_owned(),
            Self::UnderBaseLink { link, target } => format!(
                "{} is a symbolic link to {} in the base image, and a COPY into it \
                 would replace the link; the file is in the build context under \
                 {BASE_LINKS_DIR}/ and is not copied",
                escape(link.as_str()),
                escape(target)
            ),
        }
    }
}

/// [`WithheldWhy::LinkTargetCredential`]'s text.
const LINK_TARGET_CREDENTIAL: &str = "this unmanaged symlink's target holds a credential, so the \
     export leaves the link out rather than recreate it with the credential or with a masked \
     target that points nowhere; recreate it at deploy time with the real value";

/// [`WithheldWhy::PayloadNotInInputs`]'s text.
/// It covers a row with a recorded digest and a keyless one alike, so it
/// names no digest.
const PAYLOAD_NOT_IN_INPUTS: &str = "no input tarball of this fleet held this unmanaged file's \
     bytes (a refined host tarball holds only the files it included), so the export has no copy \
     to ship; aggregate a scan tarball of a host that has it to carry it";

/// [`WithheldWhy::UnmanagedUnitPath`]'s text.
const UNMANAGED_UNIT_PATH: &str = "an unmanaged file is not written under /etc/systemd/system, \
     where the export writes unit files only from their own rows; a unit file belongs under \
     Configuration Files";

/// The machine identity file. The export never writes it, so the image
/// keeps the base image's zero-length file (§ 10.2 "Never the
/// machine-id").
pub const MACHINE_ID_PATH: &str = "/etc/machine-id";

/// [`WithheldWhy::MachineState`]'s text for the machine-id.
const MACHINE_ID_KEPT: &str = "the image keeps the base image's empty /etc/machine-id, which is \
     what makes first boot keep the rendered unit states; the source host's machine identity is \
     not copied";

/// The one decision on an unmanaged file's path (§ 10.2 "No other writer
/// under `/etc/systemd/system`"): whether it is `/etc/systemd/system` or
/// any path below it, a file in a `.d` or `.wants` directory included,
/// read as a [`Destination`] so every spelling of one path is one answer.
/// Such a file is withheld: the scan does not bundle it, refine does not
/// extract it, and the Containerfile copies or links nothing for it. A
/// path that is not a `Destination` is not under the directory; the
/// unmanaged section refuses it on its own test.
pub fn unmanaged_unit_path(path: &str) -> bool {
    Destination::new(path).is_ok_and(|dest| {
        dest.as_str()
            .strip_prefix(ETC_UNIT_DIR)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// The withheld machine-state member an offer at `dest` holding `content`
/// is: by the class rule for its path, by a `config.withheld` row at it,
/// or by its content. A carriable member is not withheld here: an
/// included one is an operator's override, which ships the captured file.
fn withheld_member(
    dest: &Destination,
    content: &str,
    withheld_rows: &std::collections::BTreeMap<String, MachineStateMember>,
) -> Option<MachineStateMember> {
    if let Some(machine_state::RuleTarget::Withheld(member)) =
        machine_state::classify_path(dest.as_str())
    {
        return Some(member);
    }
    withheld_rows
        .get(dest.as_str())
        .copied()
        .or_else(|| machine_state::credential_content(content.as_bytes()))
}

/// The one decision on whether an unmanaged file is withheld, and why: a
/// path under `/etc/systemd/system` ([`unmanaged_unit_path`]), or the
/// machine-id, which no section of an imported snapshot writes (§ 10.2
/// "Never the machine-id"). The scan does not bundle such a file, refine
/// does not extract it, and the Containerfile copies or links nothing for
/// it.
pub fn unmanaged_withheld(path: &str) -> Option<WithheldWhy> {
    if let Some(machine_state::RuleTarget::Withheld(member)) = machine_state::classify_path(path) {
        Some(WithheldWhy::MachineState { member })
    } else if unmanaged_unit_path(path) {
        Some(WithheldWhy::UnmanagedUnitPath)
    } else {
        None
    }
}

/// [`unmanaged_withheld`] for an unmanaged item: its path, then what
/// redaction recorded for its payload or its link target, then, in a
/// fleet, a file whose bytes no input held: a key no input tarball
/// matched, or a regular file with no key at all, which no input's
/// bundler wrote (convergence spec § 6.2: such an observation ships
/// nothing). The one decision every consumer of an item asks, the render
/// and `stage_fleet_unmanaged` among them, so a payload the bundle left
/// out, or that no fleet input carried, has no `COPY`, no extraction, no
/// staged copy and no shipped-copy advice.
pub fn unmanaged_file_withheld(file: &UnmanagedFile) -> Option<WithheldWhy> {
    unmanaged_withheld(&file.path)
        .or(match file.payload_redaction {
            PayloadRedaction::Withheld(reason) => Some(WithheldWhy::UncheckedPayload { reason }),
            PayloadRedaction::LinkTargetCredential => Some(WithheldWhy::LinkTargetCredential),
            PayloadRedaction::Unchanged | PayloadRedaction::Redacted => None,
        })
        .or_else(|| {
            (file.payload_not_in_inputs() || fleet_file_without_key(file))
                .then_some(WithheldWhy::PayloadNotInInputs)
        })
}

/// Whether `file` is a fleet's regular file with no key. A merged fleet
/// row always carries its prevalence (`aggregate`), and a single host's
/// never does: there a keyless included row is one the bundler has yet to
/// write and key. A link has no key and is recreated, not copied.
fn fleet_file_without_key(file: &UnmanagedFile) -> bool {
    file.aggregate.is_some() && file.file_type != FileType::Symlink && file.content_hash.is_empty()
}

/// One file the export writes: what offered it, and its content, borrowed
/// from the snapshot or owned when inspectah generates it (the flatpak
/// provisioning service).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedWrite<'a> {
    pub source: StagedFileKind,
    pub content: Cow<'a, str>,
}

/// Every file the export writes, and every file it was offered and does
/// not write. The stager writes `writes` and nothing else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StagedWrites<'a> {
    /// One write per destination, keyed by where the file lands in the
    /// image: what lands there.
    pub writes: BTreeMap<Destination, StagedWrite<'a>>,
    /// Offered files with a valid destination that are not written.
    pub withheld: Vec<(Destination, StagedFileKind, WithheldWhy)>,
    /// Offered files whose path is not a [`Destination`], as offered.
    pub refused: Vec<(StagedFileKind, String, PathError)>,
    /// The writes withheld as [`WithheldWhy::UnderBaseLink`], each also
    /// in `withheld`: [`write_config_tree`] stages them under
    /// [`BASE_LINKS_DIR`], where no `COPY` reads them.
    pub under_base_links: BTreeMap<Destination, StagedWrite<'a>>,
    /// The included mount and automount unit files whose mount point
    /// passes through a base link into `/var`, or may, keyed by the config
    /// entry's destination ([`mount_renames`]). Each copy of a
    /// [`MountDecision::Renamed`] file is offered at its rename's
    /// destination instead of its own.
    pub mount_renames: BTreeMap<Destination, MountDecision>,
}

/// Validate that a filesystem path is safe: no traversal, no NUL bytes,
/// no line breaks or other control characters, no absolute paths.
///
/// The Containerfile names what this accepts (the top-level directory of
/// every staged config file reaches a `COPY` line), so a path holding a
/// line terminator is refused here, not only at the line: a file the
/// stager refuses is never referenced.
pub fn validate_path(path: &str) -> Result<(), PathError> {
    if path.contains('\0') {
        return Err(PathError::NulByte);
    }
    if has_line_break_or_control(path) {
        return Err(PathError::LineBreakOrControl);
    }
    if path.starts_with('/') {
        return Err(PathError::AbsolutePath);
    }
    for component in path.split('/') {
        if component == ".." {
            return Err(PathError::Traversal);
        }
    }
    Ok(())
}

/// Validate that a tarball entry path is safe for extraction.
pub fn validate_tarball_entry(path: &str) -> Result<(), PathError> {
    if path.contains('\0') {
        return Err(PathError::NulByte);
    }
    if path.starts_with('/') {
        return Err(PathError::AbsolutePath);
    }
    for component in path.split('/') {
        if component == ".." {
            return Err(PathError::Traversal);
        }
    }
    Ok(())
}

/// Validate that a symlink target does not escape the tarball root.
pub fn validate_symlink_target(target: &str, _root: &str) -> Result<(), PathError> {
    if target.contains('\0') {
        return Err(PathError::NulByte);
    }
    // Count how many levels up the target goes
    let mut depth: i32 = 0;
    for component in target.split('/') {
        if component == ".." {
            depth -= 1;
        } else if !component.is_empty() && component != "." {
            depth += 1;
        }
        // If depth goes negative, we've escaped the root
        if depth < 0 {
            return Err(PathError::SymlinkEscape);
        }
    }
    Ok(())
}

/// Destinations a config entry must not be staged at, because another
/// section carries the file or it is not carried at all:
///
/// - every `units.drop_ins` path: the units section stages those under
///   `drop-ins/` on the drop-in's own decision;
/// - every quadlet unit path: the containers section stages those under
///   `quadlet/`. Only the paths it records: any other file under
///   `/etc/containers/systemd/` (a drop-in, a stray `.conf`, a file in a
///   subdirectory, or every file there when the containers section was
///   not collected) is configuration, because nothing else carries it;
/// - every NetworkManager connection that uses DHCP (`method=auto`);
/// - authselect's [`AUTHSELECT_CONF_PATH`]: the Containerfile carries the
///   selection as an `authselect select` line ([`super::authselect`]);
/// - the SELinux section's [`SELINUX_CONFIG`]: the image's mode comes from
///   the mode lines alone ([`super::selinux::mode_lines`]), never from the
///   host's file, even in a snapshot that holds it as a config row;
/// - the users and groups section's [`ACCOUNT_FILES`] and the kernel and
///   boot section's [`LOCALE_CONF`], in a snapshot that holds one as a
///   config row: the scan claims them for their sections.
///
/// A path that is not a [`Destination`] matches nothing.
fn owned_elsewhere(snap: &InspectionSnapshot) -> HashSet<Destination> {
    let mut paths: Vec<&str> = vec![AUTHSELECT_CONF_PATH, SELINUX_CONFIG, LOCALE_CONF];
    paths.extend(ACCOUNT_FILES);
    if let Some(units) = &snap.units {
        paths.extend(units.drop_ins.iter().map(|d| d.path.as_str()));
    }
    if let Some(containers) = &snap.containers {
        paths.extend(containers.quadlet_units.iter().map(|q| q.path.as_str()));
    }
    if let Some(network) = &snap.network {
        paths.extend(
            network
                .connections
                .iter()
                .filter(|c| c.method == "auto")
                .map(|c| c.path.as_str()),
        );
    }
    paths
        .into_iter()
        .filter_map(|p| Destination::new(p).ok())
        .collect()
}

/// Write one staged file, creating its parent directories. A write that
/// does not land is an error naming the file, and fails the export.
fn write_staged(path: &Path, content: &str) -> Result<(), RenderError> {
    let named = |e: std::io::Error| {
        RenderError::Io(std::io::Error::new(
            e.kind(),
            format!("cannot stage {}: {e}", path.display()),
        ))
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(named)?;
    }
    std::fs::write(path, content).map_err(named)
}

/// The mode of a staged file the ownership plan has no entry for:
/// content inspectah generates (cron units, the kargs file, the flatpak
/// provisioning service), which no host mode governs.
const GENERATED_FILE_MODE: u32 = 0o644;

/// Writes the stager's decision under the export, and never over or
/// through an entry it did not create under that exact spelling.
///
/// Two destinations that differ only in a way the staging filesystem
/// ignores (letter case on a default macOS volume, or Unicode
/// normalization) are two files on Linux and one entry on disk. An
/// ordinary write would put the second offer's bytes under the first
/// offer's path with no conflict named. So below a kind's directory every
/// directory is created by this stager or reused only when it created that
/// exact path, or adopted ([`Stager::adopt`]) at the exact path another
/// writer created it at for its own files, and every file is created new.
/// A collision fails the export, naming both files.
///
/// The decision itself stays lexical: [`staged_writes`] is read by the
/// Containerfile, the unit plan and refine's view without a staging
/// directory, and a Linux path's case is part of its identity.
#[derive(Default)]
struct Stager {
    /// Every directory and file this stager created, with the staged file
    /// it was created for.
    created: Vec<(PathBuf, PathBuf)>,
    /// The paths in `created`, for lookup.
    known: HashSet<PathBuf>,
}

impl Stager {
    /// Write `content` at `root/rel` with permission bits `mode`, creating
    /// `root` and the directories below it.
    fn write(
        &mut self,
        root: &Path,
        rel: &Path,
        content: &str,
        mode: u32,
    ) -> Result<(), RenderError> {
        let path = root.join(rel);
        let named = |e: std::io::Error| {
            RenderError::Io(std::io::Error::new(
                e.kind(),
                format!("cannot stage {}: {e}", path.display()),
            ))
        };
        std::fs::create_dir_all(root).map_err(named)?;
        let mut dir = root.to_path_buf();
        for component in rel.parent().into_iter().flat_map(Path::components) {
            dir.push(component);
            if self.known.contains(&dir) {
                continue;
            }
            match std::fs::create_dir(&dir) {
                Ok(()) => self.record(dir.clone(), &path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err(self.collision(&path, &dir));
                }
                Err(e) => return Err(named(e)),
            }
        }
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(self.collision(&path, &path));
            }
            Err(e) => return Err(named(e)),
        };
        std::io::Write::write_all(&mut file, content.as_bytes()).map_err(named)?;
        // Set, not created with: the umask would narrow a create mode.
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(named)?;
        self.record(path.clone(), &path);
        Ok(())
    }

    /// Take as this stager's own each directory on the way to `payloads`
    /// (paths relative to `root`) that already exists as a directory:
    /// another writer of the export created it under that exact spelling
    /// for those files. Any other spelling a write meets on disk is still
    /// refused as an alias.
    fn adopt<'p>(&mut self, root: &Path, payloads: impl IntoIterator<Item = &'p Path>) {
        for rel in payloads {
            let file = root.join(rel);
            let mut dir = root.to_path_buf();
            for component in rel.parent().into_iter().flat_map(Path::components) {
                dir.push(component);
                if self.known.contains(&dir) {
                    continue;
                }
                match std::fs::symlink_metadata(&dir) {
                    Ok(meta) if meta.file_type().is_dir() => self.record(dir.clone(), &file),
                    _ => break,
                }
            }
        }
    }

    fn record(&mut self, entry: PathBuf, for_file: &Path) {
        self.known.insert(entry.clone());
        self.created.push((entry, for_file.to_path_buf()));
    }

    /// The error for staging `path` when `entry` (`path` or a directory on
    /// the way to it) already exists: the staged file it is an alias of,
    /// by device and inode, or an entry the stager did not create.
    fn collision(&self, path: &Path, entry: &Path) -> RenderError {
        use std::os::unix::fs::MetadataExt;
        let same =
            |a: &std::fs::Metadata, b: &std::fs::Metadata| a.dev() == b.dev() && a.ino() == b.ino();
        let alias = std::fs::metadata(entry).ok().and_then(|meta| {
            self.created
                .iter()
                .find(|(other, _)| std::fs::metadata(other).is_ok_and(|m| same(&m, &meta)))
        });
        let message = match alias {
            Some((other, for_file)) => format!(
                "cannot stage {}: the staging filesystem treats {} as {}, staged for {}; \
                 the two are different files on the target, exclude one of the two",
                path.display(),
                entry.display(),
                other.display(),
                for_file.display()
            ),
            None => format!(
                "cannot stage {}: {} already exists and the export did not create it",
                path.display(),
                entry.display()
            ),
        };
        RenderError::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            message,
        ))
    }
}

/// The quadlet units the export stages, by the image path
/// `COPY quadlet/` gives each: every included unit with content and a
/// plain file name, at `QUADLET_DIR/<name>`, unless the base holds a
/// directory above that path as a link ([`quadlets_under_base_links`]).
/// Two units with one name stage one file, the later one's, as the staged
/// copy is written over. The ownership plan, the stager, the Containerfile
/// and `verify-base.sh` all read this.
pub(crate) fn staged_quadlets(snap: &InspectionSnapshot) -> BTreeMap<Destination, &QuadletUnit> {
    included_quadlets(snap)
        .filter(|(dest, _)| base_link_above(snap, dest).is_none())
        .collect()
}

/// A quadlet unit withheld because the base holds a directory above its
/// image path as a link: staged under [`BASE_LINKS_DIR`] like a
/// configuration file there (spec § 7.5).
pub(crate) struct QuadletUnderBaseLink<'s> {
    pub unit: &'s QuadletUnit,
    /// The highest directory above the unit's path the base holds as a link.
    pub link: Destination,
    /// The link's recorded text.
    pub target: &'s str,
}

/// The included quadlet units [`staged_quadlets`] leaves out because the
/// base holds a directory above their image path as a link, by that path.
pub(crate) fn quadlets_under_base_links(
    snap: &InspectionSnapshot,
) -> BTreeMap<Destination, QuadletUnderBaseLink<'_>> {
    included_quadlets(snap)
        .filter_map(|(dest, unit)| {
            let (link, target) = base_link_above(snap, &dest)?;
            Some((dest, QuadletUnderBaseLink { unit, link, target }))
        })
        .collect()
}

/// Every included quadlet unit with content and a plain file name, with
/// the image path `COPY quadlet/` would give it, in scan order.
fn included_quadlets(
    snap: &InspectionSnapshot,
) -> impl Iterator<Item = (Destination, &QuadletUnit)> {
    snap.containers
        .iter()
        .flat_map(|c| &c.quadlet_units)
        .filter(|u| u.disposition.is_included())
        .filter_map(|u| quadlet_destination(u).map(|dest| (dest, u)))
}

/// The image path `COPY quadlet/` gives `unit`, `QUADLET_DIR/<name>`, or
/// `None` for a unit with no content or a name that is not a plain file
/// name, which the export does not stage. A withheld quadlet's
/// [`StagedWrites::withheld`] entry is at this path, whatever directory
/// the row was read from.
pub fn quadlet_destination(unit: &QuadletUnit) -> Option<Destination> {
    if unit.content.is_empty() || !is_single_normal_component(&unit.name) {
        return None;
    }
    Destination::new(&format!("{QUADLET_DIR}/{}", unit.name)).ok()
}

/// The file name a scheduled-task unit is staged under in
/// `config/etc/systemd/system/`, or `None` when the name is refused: an
/// absolute name or one with `..` would leave that directory.
///
/// [`staged_writes`] and the Containerfile renderer both ask this, so the
/// renderer never enables a unit under a name the stager refused.
pub(crate) fn staged_unit_file(name: &str, suffix: &str) -> Option<String> {
    let file = format!("{name}.{suffix}");
    is_single_normal_component(&file).then_some(file)
}

/// What offered a staged file. Each kind is staged under its own
/// directory of the export: a drop-in under `drop-ins/`, the flatpak
/// provisioning service under `flatpak/`, everything else under
/// `config/`, at the file's image path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StagedFileKind {
    ConfigFile,
    RepoFile,
    GpgKey,
    FirewallZone,
    DropIn,
    /// A `.timer` or `.service` the scheduled section generates from a
    /// cron entry.
    GeneratedUnit,
    /// The flatpak provisioning service inspectah generates.
    FlatpakService,
    /// The kernel arguments file inspectah generates from the host's
    /// cmdline, at [`KARGS_PATH`].
    KargsFile,
    /// An unmanaged file. Never staged here: the unmanaged-files section
    /// copies its own. It is only ever withheld, by
    /// [`unmanaged_file_withheld`] or as [`WithheldWhy::UnderBaseLink`].
    UnmanagedFile,
    /// A quadlet unit, at the image path `COPY quadlet/` gives it
    /// ([`quadlet_destination`]). Never staged here: the containers
    /// section copies [`staged_quadlets`]. It is only ever withheld, as
    /// [`WithheldWhy::UnderBaseLink`] ([`quadlets_under_base_links`]).
    QuadletUnit,
}

impl StagedFileKind {
    /// What a FIXME calls a file of this kind.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ConfigFile => "config file",
            Self::RepoFile => "repo file",
            Self::GpgKey => "GPG key",
            Self::FirewallZone => "firewall zone",
            Self::DropIn => "unit drop-in",
            Self::GeneratedUnit => "generated unit",
            Self::FlatpakService => "flatpak provisioning service",
            Self::KargsFile => "kernel arguments file",
            Self::UnmanagedFile => "unmanaged file",
            Self::QuadletUnit => "quadlet unit",
        }
    }

    /// Whether the file is an inventory's record of a host file the config
    /// walk also records and whose config entry stays a live control: a
    /// firewall zone. A repo file or GPG key is not one: its config entry
    /// is inventory shadowed by `Repositories` (`settle_repo_ownership`),
    /// never offered, so the repo toggle is the one decision and an
    /// included config twin cannot outvote it.
    fn is_inventory_record(self) -> bool {
        matches!(self, Self::FirewallZone)
    }

    /// Whether inspectah generates the file from its own template: a
    /// unit the scheduled section converts from cron, or the flatpak
    /// provisioning service. The generated kargs file is not one: it is
    /// decided like a collected offer.
    fn is_generated_unit(self) -> bool {
        matches!(self, Self::GeneratedUnit | Self::FlatpakService)
    }

    /// Whether a file of this kind is staged under `config/` at its
    /// destination, so a `COPY` of a `config/` directory carries it.
    pub(crate) fn in_config_tree(self) -> bool {
        !matches!(self, Self::DropIn | Self::FlatpakService)
    }

    /// Where a file of this kind at `dest` is staged: the directory of the
    /// export it goes under, and its path below that directory.
    fn staged_at(self, output_dir: &Path, dest: &Destination) -> (PathBuf, PathBuf) {
        match self {
            Self::DropIn => (output_dir.join("drop-ins"), dest.relative().into()),
            Self::FlatpakService => (output_dir.join("flatpak"), FLATPAK_SERVICE.into()),
            _ => {
                debug_assert!(self.in_config_tree());
                (output_dir.join("config"), dest.relative().into())
            }
        }
    }
}

/// One file offered to the stager, before [`staged_writes`] decides.
struct Offer<'a> {
    kind: StagedFileKind,
    path: Cow<'a, str>,
    content: Cow<'a, str>,
}

impl<'a> Offer<'a> {
    fn borrowed(kind: StagedFileKind, path: &'a str, content: &'a str) -> Self {
        Self {
            kind,
            path: Cow::Borrowed(path),
            content: Cow::Borrowed(content),
        }
    }

    /// A scheduled-section unit `name.suffix` under `/etc/systemd/system`,
    /// unless its body is empty (an `@reboot` entry has no timer) or
    /// [`staged_unit_file`] refuses its name. The Containerfile names a
    /// refused name in a FIXME where it would have enabled the unit.
    fn scheduled_unit(
        kind: StagedFileKind,
        name: &str,
        suffix: &str,
        content: &'a str,
    ) -> Option<Self> {
        if content.is_empty() {
            return None;
        }
        let file = staged_unit_file(name, suffix)?;
        Some(Self {
            kind,
            path: Cow::Owned(format!("{ETC_UNIT_DIR}/{file}")),
            content: Cow::Borrowed(content),
        })
    }
}

/// Every file a section offers the export, in section order: the
/// included config files, repo files, GPG keys, firewall zones and
/// drop-ins at their own paths; the units the scheduled section generates
/// from cron entries, under `/etc/systemd/system`; the kargs file at
/// [`KARGS_PATH`]; and the flatpak provisioning service.
///
/// A local timer's files are not offered here: each is a config entry, or
/// a drop-in row when it shadows a vendor timer, and its row is its one
/// control (§ 8).
fn offers(snap: &InspectionSnapshot) -> Vec<Offer<'_>> {
    let mut out = Vec::new();
    if let Some(config) = &snap.config {
        out.extend(
            config
                .files
                .iter()
                .filter(|f| f.disposition.is_included())
                .map(|f| Offer::borrowed(StagedFileKind::ConfigFile, &f.path, &f.content)),
        );
    }
    if let Some(rpm) = &snap.rpm {
        for (kind, files) in [
            (StagedFileKind::RepoFile, &rpm.repo_files),
            (StagedFileKind::GpgKey, &rpm.gpg_keys),
        ] {
            // A key the scan refused holds a placeholder, never the key:
            // it is not offered, whatever its disposition.
            out.extend(
                files
                    .iter()
                    .filter(|f| f.disposition.is_included() && f.rejected.is_none())
                    .map(|f| Offer::borrowed(kind, &f.path, &f.content)),
            );
        }
    }
    if let Some(network) = &snap.network {
        out.extend(
            network
                .firewall_zones
                .iter()
                .filter(|z| z.disposition.is_included())
                .map(|z| Offer::borrowed(StagedFileKind::FirewallZone, &z.path, &z.content)),
        );
    }
    if let Some(units) = &snap.units {
        out.extend(
            units
                .drop_ins
                .iter()
                .filter(|d| d.disposition.is_included())
                .map(|d| Offer::borrowed(StagedFileKind::DropIn, &d.path, &d.content)),
        );
    }
    if let Some(st) = &snap.scheduled_tasks {
        use StagedFileKind::GeneratedUnit;
        for u in st
            .generated_timer_units
            .iter()
            .filter(|u| u.disposition.is_included())
        {
            out.extend(Offer::scheduled_unit(
                GeneratedUnit,
                &u.name,
                "timer",
                &u.timer_content,
            ));
            out.extend(Offer::scheduled_unit(
                GeneratedUnit,
                &u.name,
                "service",
                &u.service_content,
            ));
        }
    }
    if let Some(content) = snap.kernel_boot.as_ref().and_then(kargs_toml) {
        out.push(Offer {
            kind: StagedFileKind::KargsFile,
            path: Cow::Borrowed(KARGS_PATH),
            content: Cow::Owned(content),
        });
    }
    if let Some(containers) = &snap.containers {
        let included: Vec<_> = containers
            .flatpak_apps
            .iter()
            .filter(|app| app.disposition.is_included())
            .collect();
        if !included.is_empty() {
            out.push(Offer {
                kind: StagedFileKind::FlatpakService,
                path: Cow::Owned(format!("{ETC_UNIT_DIR}/{FLATPAK_SERVICE}")),
                content: Cow::Owned(flatpak_provision_service(&included)),
            });
        }
    }
    out
}

/// The files of each unit inspectah generates, by unit: for each included
/// cron unit its timer and paired service (or an `@reboot` service alone),
/// and the flatpak provisioning service. Two cron units of one name share
/// their destinations, and so their group. A file whose name is refused
/// is in no group: it is never offered.
fn generated_unit_groups(snap: &InspectionSnapshot) -> Vec<Vec<Destination>> {
    let mut groups: Vec<Vec<Destination>> = Vec::new();
    if let Some(st) = &snap.scheduled_tasks {
        for u in st
            .generated_timer_units
            .iter()
            .filter(|u| u.disposition.is_included())
        {
            let files: Vec<Destination> =
                [("timer", &u.timer_content), ("service", &u.service_content)]
                    .into_iter()
                    .filter_map(|(suffix, content)| {
                        Offer::scheduled_unit(
                            StagedFileKind::GeneratedUnit,
                            &u.name,
                            suffix,
                            content,
                        )
                    })
                    .filter_map(|offer| Destination::new(&offer.path).ok())
                    .collect();
            if !files.is_empty() && !groups.contains(&files) {
                groups.push(files);
            }
        }
    }
    let flatpak_included = snap.containers.as_ref().is_some_and(|c| {
        c.flatpak_apps
            .iter()
            .any(|app| app.disposition.is_included())
    });
    if flatpak_included
        && let Ok(dest) = Destination::new(&format!("{ETC_UNIT_DIR}/{FLATPAK_SERVICE}"))
    {
        groups.push(vec![dest]);
    }
    groups
}

/// The image paths of the units collected from the host, as § 10.2's
/// generated-name collision reads them, and how each is collected.
///
/// [`Reservation::Row`]: the unit file path of every included state
/// change, and every path an included config entry or drop-in row offers,
/// whatever its content (a zero-length file there is the host's mask). An
/// excluded row is not counted, so excluding the collected row and its
/// file lets the generated unit back in.
///
/// [`Reservation::Inventory`]: every other unit the units section names,
/// an inventory entry or a mount finding, unless the unit has a state
/// change, whose row decides it as above. A package's unit at its preset
/// has no row and is in the image all the same.
fn collected_unit_paths(
    snap: &InspectionSnapshot,
    resolved: &[(Destination, StagedFileKind, Cow<'_, str>)],
) -> BTreeMap<Destination, Reservation> {
    let mut paths: BTreeMap<Destination, Reservation> = resolved
        .iter()
        .filter(|(_, kind, _)| matches!(kind, StagedFileKind::ConfigFile | StagedFileKind::DropIn))
        .map(|(dest, _, _)| (dest.clone(), Reservation::Row))
        .collect();
    let Some(units) = &snap.units else {
        return paths;
    };
    let unit_path =
        |name: &UnitName| Destination::new(&format!("{ETC_UNIT_DIR}/{}", name.as_str()));
    paths.extend(
        units
            .state_changes
            .iter()
            .filter(|sc| sc.disposition.is_included())
            .filter_map(|sc| unit_path(sc.unit().name()).ok())
            .map(|dest| (dest, Reservation::Row)),
    );
    let changed: BTreeSet<&UnitName> = units
        .state_changes
        .iter()
        .map(|sc| sc.unit().name())
        .collect();
    let named = units
        .inventory
        .iter()
        .map(|entry| &entry.unit)
        .chain(
            units
                .mount_findings
                .iter()
                .map(|finding| finding.unit.name().as_unit_name()),
        )
        .filter(|name| !changed.contains(name));
    for name in named {
        if let Ok(dest) = unit_path(name) {
            paths.entry(dest).or_insert(Reservation::Inventory);
        }
    }
    paths
}

/// Every file of a generated unit whose name a collected unit shares, and
/// why it is withheld (§ 10.2): [`WithheldWhy::GeneratedNameCollision`]
/// naming the collected unit, or a [`WithheldWhy::Conflict`] with the
/// collected path when its file name is not a unit name.
fn generated_name_collisions(
    groups: &[Vec<Destination>],
    collected: &BTreeMap<Destination, Reservation>,
) -> BTreeMap<Destination, WithheldWhy> {
    let mut out = BTreeMap::new();
    for files in groups {
        let Some((hit, reserved_by)) = files
            .iter()
            .find_map(|dest| collected.get(dest).map(|by| (dest, *by)))
        else {
            continue;
        };
        let file_name = hit.as_str().rsplit('/').next().unwrap_or_default();
        let why = match UnitName::try_from(file_name.to_owned()) {
            Ok(unit) => WithheldWhy::GeneratedNameCollision { unit, reserved_by },
            Err(_) => WithheldWhy::Conflict { other: hit.clone() },
        };
        for dest in files {
            out.entry(dest.clone()).or_insert_with(|| why.clone());
        }
    }
    out
}

/// The stager's decision: every file the export writes, keyed by where it
/// lands in the image, and every offered file it withholds or refuses.
///
/// In order:
///
/// 1. A path that is not a [`Destination`] is refused.
/// 2. A config entry at a destination another section carries
///    ([`owned_elsewhere`]) is left to that section. Where a file lives is
///    never proof that another section carries it.
/// 3. A unit inspectah generates whose name is also a collected unit's
///    (an included state change, an included config entry or drop-in row
///    at its path, or an inventory entry or mount finding with no state
///    change, [`collected_unit_paths`]) has every file withheld as
///    `GeneratedNameCollision`, the paired service of a generated timer
///    included (§ 10.2). So a generated file never replaces the host's
///    own, and none lands beside it. The plan declines the generated
///    unit's request for the same reason.
/// 4. A file two sections record: the config walk and the repo, GPG key
///    or firewall inventory record one host file twice. Where a config
///    entry is offered at the destination, the repo file, GPG key or
///    firewall zone offer yields to it: the included config entry's
///    content is the write. On a fleet aggregate that is the variant whose
///    entry is included, which refine keeps to the selected one.
/// 5. Two cron units of one name (one cron file with two entries) offer
///    one destination twice: the last one is the write, as the stager has
///    always written them.
/// 6. Offers at one destination with the same content are one write.
///    Offers with different contents at one destination, and a
///    destination another offer needs as a directory, are a `Conflict`:
///    every file there is withheld, so neither silently replaces or
///    blocks the other.
/// 7. A zero-length file directly in `/etc/systemd/system` named as a
///    unit is a mask, and is withheld as `ZeroLengthUnitFile` whichever
///    section offered it (§ 10.2 rule 1).
///
/// After 2, a config entry that is a mount unit whose mount point passes
/// through a base link into `/var` is offered at the name the resolved
/// mount point needs, each offer with its own `Where=` rewritten, unless
/// the source host already has a unit of that name, the unit is one of an
/// automount pair, or the export cannot be sure the rename is right
/// ([`mount_renames`]). Every
/// rule after that one reads the renamed offer, so copies that differ
/// meet the conflict rule at the new name.
///
/// Between 1 and 2, an offer at a machine-state file is withheld as
/// `MachineState`, whichever section offered it and before any offer of
/// one destination yields to another or is deduplicated, so every offering
/// row keeps its reason: a destination a withheld class rule names (the
/// machine-id among them, § 10.2 "Never the machine-id"), one a
/// `config.withheld` row names, or content that is a keytab or a
/// whole-file private key. This serves renders that write no snapshot,
/// such as refine's Containerfile preview; both export paths also refuse
/// such a snapshot before writing anything.
///
/// An included unmanaged file whose path is under `/etc/systemd/system`
/// ([`unmanaged_unit_path`]) is listed in `withheld` as
/// `UnmanagedUnitPath`, one at a withheld class path as `MachineState`,
/// and one the bundler could not check as `UncheckedPayload`
/// ([`unmanaged_file_withheld`]). It is not one of this decision's offers: the
/// unmanaged-files section writes its own files, and leaves that one out.
///
/// Everything else is written. [`write_config_tree`] writes `writes` and
/// nothing else, and [`unstaged_files`] names `withheld` and `refused` in
/// the Containerfile, so the export and the Containerfile read one
/// decision.
pub fn staged_writes(snap: &InspectionSnapshot) -> StagedWrites<'_> {
    let owned = owned_elsewhere(snap);
    let withheld_rows: std::collections::BTreeMap<String, MachineStateMember> = snap
        .config
        .iter()
        .flat_map(|config| &config.withheld)
        .filter_map(|row| {
            Some((
                Destination::new(&row.path).ok()?.as_str().to_owned(),
                row.member,
            ))
        })
        .collect();
    let mut out = StagedWrites {
        mount_renames: mount_renames(snap),
        ..StagedWrites::default()
    };
    let mut resolved = Vec::new();
    for offer in offers(snap) {
        let dest = match Destination::new(&offer.path) {
            Ok(dest) => dest,
            Err(e) => {
                out.refused.push((offer.kind, offer.path.into_owned(), e));
                continue;
            }
        };
        // Before any offer of one destination yields to another, so every
        // offer of a machine-state file keeps its own reason.
        if let Some(member) = withheld_member(&dest, &offer.content, &withheld_rows) {
            out.withheld
                .push((dest, offer.kind, WithheldWhy::MachineState { member }));
            continue;
        }
        if offer.kind == StagedFileKind::ConfigFile && owned.contains(&dest) {
            continue;
        }
        // A mount unit under a base link into `/var` lands under the name
        // its resolved mount point needs, this offer's own `Where=`
        // rewritten.
        if offer.kind == StagedFileKind::ConfigFile
            && let Some(MountDecision::Renamed(rename)) = out.mount_renames.get(&dest)
            && let Some(content) = rename.rewrite(&offer.content)
        {
            resolved.push((rename.destination.clone(), offer.kind, Cow::Owned(content)));
            continue;
        }
        resolved.push((dest, offer.kind, offer.content));
    }

    let collected = collected_unit_paths(snap, &resolved);
    let collisions = generated_name_collisions(&generated_unit_groups(snap), &collected);

    // An unmanaged file under the unit directory, or at the machine-id, is
    // withheld by name, and one the bundler could not check by its record;
    // the unmanaged-files section skips it on the same decision. One under
    // a directory the base holds as a link is staged under
    // [`BASE_LINKS_DIR`] instead, and named like a file of this decision
    // there ([`super::unmanaged::unmanaged_base_link`]).
    out.withheld.extend(
        snap.unmanaged_files
            .iter()
            .flat_map(|section| &section.items)
            .filter(|file| file.disposition.is_included())
            .filter_map(|file| {
                let why = unmanaged_file_withheld(file).or_else(|| {
                    super::unmanaged::unmanaged_base_link(snap, file).map(|(link, target)| {
                        WithheldWhy::UnderBaseLink {
                            link,
                            target: target.to_owned(),
                        }
                    })
                })?;
                let dest = Destination::new(&file.path).ok()?;
                Some((dest, StagedFileKind::UnmanagedFile, why))
            }),
    );

    let mut by_dest: BTreeMap<Destination, Vec<(StagedFileKind, Cow<'_, str>)>> = BTreeMap::new();
    for (dest, kind, content) in resolved {
        if kind.is_generated_unit()
            && let Some(why) = collisions.get(&dest)
        {
            out.withheld.push((dest, kind, why.clone()));
            continue;
        }
        by_dest.entry(dest).or_default().push((kind, content));
    }

    for offered in by_dest.values_mut() {
        // The rule for a file two sections record: the firewall inventory
        // keeps one representative payload per path in a fleet aggregate,
        // while the config entry keeps the content variants. The zone copy
        // yields to an included config entry, so that entry's content is
        // the write and the zone stays in the export. A repo file or key
        // never meets this rule from a loaded snapshot (its config twin is
        // inventory); one built in memory with both included falls to the
        // one-content rule below, or a conflict that withholds both.
        if offered
            .iter()
            .any(|(kind, _)| *kind == StagedFileKind::ConfigFile)
        {
            offered.retain(|(kind, _)| !kind.is_inventory_record());
        }
        // Two cron units of one name: the last one is the write.
        if offered.len() > 1
            && offered
                .iter()
                .all(|(kind, _)| *kind == StagedFileKind::GeneratedUnit)
            && let Some(last) = offered.pop()
        {
            *offered = vec![last];
        }
        // Offers with one content are one write.
        if let Some((_, first)) = offered.first().cloned()
            && offered.iter().all(|(_, content)| *content == first)
        {
            offered.truncate(1);
        }
    }

    let mut conflicts: BTreeMap<Destination, Destination> = BTreeMap::new();
    for (dest, offered) in &by_dest {
        if offered.len() > 1 {
            conflicts
                .entry(dest.clone())
                .or_insert_with(|| dest.clone());
        }
        let mut ancestor = dest.parent();
        while let Some(dir) = ancestor {
            if by_dest.contains_key(&dir) {
                conflicts.entry(dest.clone()).or_insert_with(|| dir.clone());
                conflicts.entry(dir.clone()).or_insert_with(|| dest.clone());
            }
            ancestor = dir.parent();
        }
    }

    for (dest, offered) in by_dest {
        if let Some(other) = conflicts.get(&dest) {
            out.withheld.extend(offered.into_iter().map(|(kind, _)| {
                (
                    dest.clone(),
                    kind,
                    WithheldWhy::Conflict {
                        other: other.clone(),
                    },
                )
            }));
            continue;
        }
        // At most one offer is left: more is a conflict, above.
        let Some((source, content)) = offered.into_iter().next() else {
            continue;
        };
        if content.is_empty() && is_unit_file_path(&dest) {
            out.withheld
                .push((dest, source, WithheldWhy::ZeroLengthUnitFile));
            continue;
        }
        if let Some((link, target)) = base_link_above(snap, &dest) {
            out.withheld.push((
                dest.clone(),
                source,
                WithheldWhy::UnderBaseLink {
                    link,
                    target: target.to_owned(),
                },
            ));
            out.under_base_links
                .insert(dest, StagedWrite { source, content });
            continue;
        }
        out.writes.insert(dest, StagedWrite { source, content });
    }

    // A quadlet unit under a directory the base holds as a link is kept
    // under [`BASE_LINKS_DIR`] by [`write_config_tree`], not copied, and
    // named here with every other withheld file, so the Containerfile,
    // refine and the audit read one list. It is not an offer of this
    // decision: `COPY quadlet/` writes the staged units after the
    // configuration tree.
    out.withheld.extend(
        quadlets_under_base_links(snap)
            .into_iter()
            .map(|(dest, held)| {
                (
                    dest,
                    StagedFileKind::QuadletUnit,
                    WithheldWhy::UnderBaseLink {
                        link: held.link,
                        target: held.target.to_owned(),
                    },
                )
            }),
    );
    out
}

/// The highest directory above `dest` that the base image holds as a
/// symbolic link, and the link's recorded text. `None` without a
/// baseline.
pub(crate) fn base_link_above<'s>(
    snap: &'s InspectionSnapshot,
    dest: &Destination,
) -> Option<(Destination, &'s str)> {
    let paths = &snap.baseline.paths;
    let ancestors: Vec<Destination> =
        std::iter::successors(dest.parent(), Destination::parent).collect();
    ancestors
        .into_iter()
        .rev()
        .find_map(|dir| match paths.get(&dir) {
            Some(BasePath::DirectoryLink { target }) => Some((dir, target.as_str())),
            _ => None,
        })
}

/// Why an offered file is not in the export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UnstagedWhy {
    /// The path is not a [`Destination`].
    Refused(PathError),
    /// [`staged_writes`] withholds the file at this destination.
    Withheld(Destination, WithheldWhy),
}

impl std::fmt::Display for UnstagedWhy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(e) => e.fmt(f),
            Self::Withheld(at, why) => f.write_str(&why.describe(at)),
        }
    }
}

/// An offered file the export does not write: its kind, its path (as
/// offered when refused, its destination when withheld) and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unstaged {
    pub(crate) kind: StagedFileKind,
    pub(crate) path: String,
    pub(crate) why: UnstagedWhy,
}

/// Every offered file [`write_config_tree`] does not write, read from
/// [`staged_writes`], for the Containerfile's FIXME lines.
pub(crate) fn unstaged_files(snap: &InspectionSnapshot) -> Vec<Unstaged> {
    let staged = staged_writes(snap);
    let refused = staged.refused.into_iter().map(|(kind, path, e)| Unstaged {
        kind,
        path,
        why: UnstagedWhy::Refused(e),
    });
    let withheld = staged
        .withheld
        .into_iter()
        .map(|(dest, kind, why)| Unstaged {
            kind,
            path: dest.as_str().to_owned(),
            why: UnstagedWhy::Withheld(dest, why),
        });
    refused.chain(withheld).collect()
}

/// How many files of `kind` the export writes, by [`staged_writes`].
pub(crate) fn staged_count(staged: &StagedWrites<'_>, kind: StagedFileKind) -> usize {
    staged.writes.values().filter(|w| w.source == kind).count()
}

/// Whether the export writes a file at `path`, by [`staged_writes`].
pub(crate) fn is_staged(staged: &StagedWrites<'_>, path: &str) -> bool {
    Destination::new(path).is_ok_and(|dest| staged.writes.contains_key(&dest))
}

/// The remote, application id and branch of a flatpak `install` line,
/// each proved a [`BareWord`], or why one is refused. An empty branch is
/// kept empty, as the line has always rendered it.
fn flatpak_install_words(
    app: &inspectah_core::types::containers::FlatpakApp,
) -> Result<(BareWord, BareWord, String), String> {
    let remote =
        BareWord::parse_name(&app.remote).map_err(|e| format!("the remote is refused ({e})"))?;
    let app_id =
        BareWord::parse_name(&app.app_id).map_err(|e| format!("the app id is refused ({e})"))?;
    let branch = if app.branch.is_empty() {
        String::new()
    } else {
        BareWord::parse_name(&app.branch)
            .map_err(|e| format!("the branch {} is refused ({e})", app.branch))?
            .to_string()
    };
    Ok((remote, app_id, branch))
}

/// The flatpak provisioning service for the included flatpak `apps`: a
/// oneshot that adds each remote and installs each app on first boot.
fn flatpak_provision_service(apps: &[&inspectah_core::types::containers::FlatpakApp]) -> String {
    let mut seen = HashSet::new();
    let mut remotes = Vec::new();
    let mut unreconstructable = Vec::new();
    for app in apps {
        if app.remote.is_empty() || seen.contains(&app.remote) {
            continue;
        }
        seen.insert(&app.remote);
        if app.remote_url.is_empty() {
            unreconstructable.push(&app.remote);
        } else {
            remotes.push((&app.remote, &app.remote_url));
        }
    }

    let mut svc = String::new();
    svc.push_str("[Unit]\n");
    svc.push_str("Description=Provision Flatpak applications from inspectah manifest\n");
    svc.push_str("After=network-online.target\n");
    svc.push_str("Wants=network-online.target\n");
    svc.push_str("ConditionPathExists=!/var/lib/inspectah/.flatpak-provisioned\n");
    svc.push_str("\n[Service]\n");
    svc.push_str("Type=oneshot\n");
    svc.push_str("RemainAfterExit=yes\n");
    svc.push_str("Restart=on-failure\n");
    svc.push_str("RestartSec=30s\n\n");

    if !unreconstructable.is_empty() {
        svc.push_str("# WARNING: The following remote(s) could not be fully reconstructed\n");
        svc.push_str("# because no URL was captured. You must configure them manually.\n");
        svc.push_str("# See: flatpak remote-modify --help\n");
        for name in &unreconstructable {
            // A string-built file the join guard does not cover.
            svc.push_str(&super::comment::escape_comment_text(&format!(
                "# Remote '{name}': URL unknown"
            )));
            svc.push('\n');
        }
        svc.push('\n');
    }

    // Every value on an `Exec*=` line is a proved `BareWord`: the
    // unit runs as root at boot, and a line break in a value would
    // add a directive. A refused remote or app gets a FIXME, which
    // this string-built file escapes at the site. A URL holding a
    // redaction placeholder is refused too: it is a bare word, but
    // `remote-add` would register the placeholder as the credential.
    let mut fixmes = Vec::new();
    let mut pre = Vec::new();
    for (name, url) in &remotes {
        let url_word = if holds_redaction_token(url.bytes()) {
            Err("it holds a redacted credential".to_string())
        } else {
            BareWord::parse_url(url).map_err(|e| e.to_string())
        };
        match (BareWord::parse_name(name), url_word) {
            (Ok(name), Ok(url)) => pre.push(format!(
                "ExecStartPre=/usr/bin/flatpak remote-add --if-not-exists {name} {url}\n"
            )),
            (Err(e), _) => fixmes.push(format!(
                "# FIXME: flatpak remote {name} not added: the name is refused ({e})"
            )),
            (_, Err(e)) => fixmes.push(format!(
                "# FIXME: flatpak remote {name} not added: the URL {url} is refused ({e})"
            )),
        }
    }
    let mut installs = Vec::new();
    for app in apps {
        match flatpak_install_words(app) {
            Ok((remote, app_id, branch)) => installs.push(format!(
                "ExecStart=/usr/bin/flatpak install -y --noninteractive {remote} {app_id}//{branch}\n"
            )),
            Err(why) => fixmes.push(format!(
                "# FIXME: flatpak app {} from remote {} not installed: {why}",
                app.app_id, app.remote
            )),
        }
    }
    for fixme in &fixmes {
        svc.push_str(&super::comment::escape_comment_text(fixme));
        svc.push('\n');
    }
    if !fixmes.is_empty() {
        svc.push('\n');
    }
    for line in pre.iter().chain(&installs) {
        svc.push_str(line);
    }
    svc.push_str("ExecStartPost=/usr/bin/mkdir -p /var/lib/inspectah\n");
    svc.push_str("ExecStartPost=/usr/bin/touch /var/lib/inspectah/.flatpak-provisioned\n");
    svc.push_str("\n[Install]\n");
    svc.push_str("WantedBy=multi-user.target\n");
    svc.push_str("\n[Unit]\n");
    svc.push_str("StartLimitBurst=3\n");
    svc.push_str("StartLimitIntervalSec=300s\n");
    svc
}

/// What the export does with each kernel argument row (kernel argument
/// rows spec § 5.2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KargsPlan {
    /// The kargs.d entries, in `argument_order`: each occurrence of an
    /// included row's selection, canonically spelled. Never holds a
    /// redaction placeholder.
    pub written: Vec<String>,
    /// The owed notice's entries, one per included row whose selection
    /// holds a placeholder: `name=<value>`, or `<value>` when the name
    /// holds one or the value is a bare flag.
    pub owed: Vec<String>,
    /// How many rows have a selection no spelling can write. Each is
    /// excluded, so none is in `written` or `owed`.
    pub unwritable: usize,
}

/// The kargs.d entries, the owed arguments and the unwritable count for
/// `kernel`'s argument rows. Nothing here parses `cmdline`.
pub fn kargs_plan(kernel: &KernelBootSection) -> KargsPlan {
    plan_kargs(&kernel.argument_tallies, &kernel.argument_order)
}

/// [`kargs_plan`] over a row list and an order, which the
/// `/etc/default/grub` comparison also calls on rows it builds itself.
///
/// A row whose selection holds a placeholder in its name or any
/// occurrence is owed whole: its value is one ordered list, and writing
/// part of a repeated argument would ship a list no host had. `written`
/// walks `order`: at each entry, when that name's row is included, not
/// owed and writable, it writes the next occurrence of the selection not
/// yet written, and at the name's last entry every occurrence still left.
pub(crate) fn plan_kargs(rows: &[ArgumentTally], order: &[String]) -> KargsPlan {
    let owes = |row: &ArgumentTally| {
        holds_redaction_token(row.name.bytes())
            || row
                .selected
                .value()
                .iter()
                .flatten()
                .any(|occurrence| holds_redaction_token(occurrence.bytes()))
    };
    let mut plan = KargsPlan::default();
    for row in rows {
        if !row.selection_writable() {
            plan.unwritable += 1;
        } else if row.disposition.is_included() && owes(row) {
            let bare = row.selected.value().iter().all(Option::is_none);
            plan.owed
                .push(if holds_redaction_token(row.name.bytes()) || bare {
                    KARGS_VALUE_HOLE.to_string()
                } else {
                    format!("{}={KARGS_VALUE_HOLE}", row.name)
                });
        }
    }
    let written_rows: Vec<&ArgumentTally> = rows
        .iter()
        .filter(|row| row.disposition.is_included() && row.selection_writable() && !owes(row))
        .collect();
    let mut next = vec![0usize; written_rows.len()];
    for (i, entry) in order.iter().enumerate() {
        let Some(index) = written_rows.iter().position(|row| &row.name == entry) else {
            continue;
        };
        let row = written_rows[index];
        let occurrences = row.selected.value();
        let last_entry = !order[i + 1..].contains(entry);
        let end = if last_entry {
            occurrences.len()
        } else {
            (next[index] + 1).min(occurrences.len())
        };
        for occurrence in &occurrences[next[index]..end] {
            plan.written.push(
                canonical_spelling(&row.name, occurrence.as_deref())
                    .expect("a written row's selection is writable"),
            );
        }
        next[index] = end;
    }
    plan
}

/// How many of `snap`'s kernel argument rows have a selection no spelling
/// can write ([`KargsPlan::unwritable`]): bootc puts other arguments after
/// each entry, and an unclosed quote would take them into its value
/// (`unwritable_kernel_argument`). Each such row is excluded.
pub fn unwritable_kernel_arguments(snap: &InspectionSnapshot) -> usize {
    snap.kernel_boot
        .as_ref()
        .map_or(0, |kb| kargs_plan(kb).unwritable)
}

/// The kernel arguments a deployed machine owes at install time: each
/// included row whose selection redaction replaced part of, which the
/// kargs file therefore leaves out whole ([`KargsPlan::owed`]). Each is
/// named by its parameter name with the whole value shown as `<value>`
/// (`rd.iscsi.password=<value>`), so no part of the argument's text
/// beyond its name is repeated; one whose name redaction touched, or that
/// has no value, is `<value>` alone. Empty when there are none.
pub fn owed_kernel_arguments(snap: &InspectionSnapshot) -> Vec<String> {
    snap.kernel_boot
        .as_ref()
        .map_or_else(Vec::new, |kb| kargs_plan(kb).owed)
}

/// The kargs.d file for `kb`'s kernel argument rows ([`KargsPlan::written`]),
/// or `None` when there is nothing to write.
///
/// bootc reads a top-level `kargs` string array. A row redaction
/// replaced part of is left out: its placeholder is not a usable value,
/// and on a kernel argument such as `rd.iscsi.password=` it can stop the
/// machine booting. [`owed_kernel_arguments`] names it instead.
fn kargs_toml(kb: &KernelBootSection) -> Option<String> {
    let written = kargs_plan(kb).written;
    if written.is_empty() {
        return None;
    }
    let items: Vec<String> = written.iter().map(|text| toml_string(text)).collect();
    Some(format!("{KARGS_HEADER}kargs = [{}]\n", items.join(", ")))
}

/// Write all config files from snapshot to output_dir/config/ preserving
/// paths. Writes all artifact categories listed in the module doc.
///
/// Returns the sorted list of top-level directory names materialized under
/// `config/` so the Containerfile renderer can emit matching COPY lines.
/// This is the single source of truth — the Containerfile must not
/// compute its own directory list independently.
///
/// The directories it makes keep their creation mode: an export gives
/// them their final modes with [`set_staged_directory_modes`] once every
/// writer into these trees has run.
///
/// `uploads` are the uploads the export proved, as the Containerfile's:
/// a package that installs from one can create an account a carried
/// file's mode depends on (§ 5.4).
pub fn write_config_tree(
    snap: &InspectionSnapshot,
    output_dir: &Path,
    uploads: &VerifiedUploads,
) -> Result<Vec<String>, RenderError> {
    let config_dir = output_dir.join("config");
    std::fs::create_dir_all(&config_dir)?;

    // Every file `staged_writes` lists, and nothing else: config files,
    // repo files, GPG keys, firewall zones, the scheduled section's units,
    // the kargs file and the flatpak provisioning service under their
    // kind's directory, drop-ins under `drop-ins/`. A file it withholds or
    // refuses is not written, and the Containerfile names it from
    // `unstaged_files`. A write that fails fails the export, and so does
    // a write the staging filesystem would put over another ([`Stager`]).
    // Each file carries its planned mode, since `COPY` gives the image
    // file the staged copy's mode (spec § 5.2); generated content, which
    // the plan has no entry for, is 0644.
    let staged = staged_writes(snap);
    let plan = OwnershipPlan::from_snapshot(snap, uploads);
    let modes = plan.staged_file_modes();
    let mut stager = Stager::default();
    // The scan's bundler has already staged the unmanaged payloads under
    // base links in the same tree, so the directories it created for them
    // are reused, not refused.
    stager.adopt(
        &output_dir.join(BASE_LINKS_DIR),
        super::unmanaged::base_link_payloads(snap),
    );
    for (dest, write) in &staged.writes {
        let (root, rel) = write.source.staged_at(output_dir, dest);
        let mode = modes
            .get(dest.as_str())
            .map_or(GENERATED_FILE_MODE, |m| u32::from(m.bits()));
        stager.write(&root, &rel, &write.content, mode)?;
    }
    // A file under a base link is staged where no COPY reads it, so the
    // Containerfile's FIXME can say where it is (spec § 7.5). The
    // ownership plan does not carry it, so it keeps its recorded mode. A
    // quadlet unit there is kept the same way, at the mode recorded for
    // the host file it came from; where it lands on a configuration
    // file's path it is the one kept, as its `COPY` would run later.
    let quadlets_held = quadlets_under_base_links(snap);
    for (dest, held) in &quadlets_held {
        let mode = u32::from(withheld_file_mode(snap, &held.unit.path).bits());
        stager.write(
            &output_dir.join(BASE_LINKS_DIR),
            Path::new(dest.relative()),
            &held.unit.content,
            mode,
        )?;
    }
    for (dest, write) in staged
        .under_base_links
        .iter()
        .filter(|(dest, _)| !quadlets_held.contains_key(*dest))
    {
        let mode = u32::from(withheld_file_mode(snap, dest.as_str()).bits());
        stager.write(
            &output_dir.join(BASE_LINKS_DIR),
            Path::new(dest.relative()),
            &write.content,
            mode,
        )?;
    }

    // The kernel boot files: the kargs file is an offer of the decision
    // above. The modules-load.d, modprobe.d and dracut.conf.d files are
    // `config.files` entries, copied through `config/etc/` on their own
    // decision. Writing them here too would materialize an excluded file
    // on a path rule.

    if let Some(ref containers) = snap.containers {
        // Each quadlet unit carries host bytes, so it is staged at its
        // planned mode like a config file (spec § 5.2).
        for u in &containers.quadlet_units {
            if u.disposition.is_included()
                && !u.name.is_empty()
                && !u.content.is_empty()
                && !is_single_normal_component(&u.name)
            {
                eprintln!(
                    "inspectah: warning: skipping {} -- not a plain file name",
                    u.name.escape_debug()
                );
            }
        }
        for (dest, u) in staged_quadlets(snap) {
            let mode = modes
                .get(dest.as_str())
                .map_or(GENERATED_FILE_MODE, |m| u32::from(m.bits()));
            let path = output_dir.join(QUADLET_STAGING_DIR).join(&u.name);
            write_staged(&path, &u.content)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).map_err(
                |e| {
                    RenderError::Io(std::io::Error::new(
                        e.kind(),
                        format!("cannot stage {}: {e}", path.display()),
                    ))
                },
            )?;
        }

        let included_flatpaks: Vec<_> = containers
            .flatpak_apps
            .iter()
            .filter(|app| app.disposition.is_included())
            .collect();
        if !included_flatpaks.is_empty() {
            let flatpak_dir = output_dir.join("flatpak");

            // Write JSON manifest
            #[derive(serde::Serialize)]
            struct FlatpakManifestEntry {
                app_id: String,
                remote: String,
                branch: String,
                #[serde(skip_serializing_if = "String::is_empty")]
                remote_url: String,
            }
            let manifest: Vec<FlatpakManifestEntry> = included_flatpaks
                .iter()
                .map(|app| FlatpakManifestEntry {
                    app_id: app.app_id.clone(),
                    remote: app.remote.clone(),
                    branch: app.branch.clone(),
                    remote_url: app.remote_url.clone(),
                })
                .collect();
            let data = serde_json::to_string_pretty(&manifest)
                .map_err(|e| RenderError::Failed(format!("flatpak manifest: {e}")))?;
            write_staged(&flatpak_dir.join("flatpak-install.json"), &data)?;
        }
    }

    // Non-RPM env files are NOT written under config/ — they go to a separate
    // env-files/ directory via write_env_files(). See design decision: .env files
    // are high-probability secret carriers requiring operator review.

    // Stage subscription material (decoded from base64)
    if snap.preserved_subscription
        && let Some(ref sub) = snap.subscription
    {
        stage_subscription_files(output_dir, sub)?;
    }

    // Return the actual top-level directories materialized under config/
    Ok(config_copy_roots(&config_dir))
}

/// Give each directory staged under `config/`, `drop-ins/` and
/// `base-links/` its final mode (spec § 7.4); a directory `COPY` gives
/// the image directory this mode. Both export paths call this once,
/// after the last writer into those trees ([`write_config_tree`]): a
/// restrictive mode set before a later writer runs stops that writer
/// for a non-root exporter. `uploads` are the uploads the export proved.
pub fn set_staged_directory_modes(
    snap: &InspectionSnapshot,
    output_dir: &Path,
    uploads: &VerifiedUploads,
) -> std::io::Result<()> {
    let directory_modes = DirectoryModes::of(snap, uploads);
    for tree in [
        output_dir.join("config"),
        output_dir.join("drop-ins"),
        output_dir.join(BASE_LINKS_DIR),
    ] {
        directory_modes.apply(&tree)?;
    }
    Ok(())
}

/// The permission and special bits a staged directory keeps through the
/// export: setgid decides the group of what is made below it and sticky
/// narrows, so both carry (spec § 7.4).
pub const DIRECTORY_MODE_BITS: u32 = 0o7777;

/// The mode of a staged directory the ownership plan has no entry for:
/// what the host had for a carried directory the scan did not record.
pub const UNRECORDED_DIRECTORY_MODE: u32 = 0o755;

/// The mode each staged directory gets, by image path: the ownership
/// plan's ([`OwnershipPlan::staged_directory_modes`]), or
/// [`UNRECORDED_DIRECTORY_MODE`]. Every writer of a tree whose paths are
/// image paths (`config/`, `drop-ins/`, `base-links/`, `unmanaged/`) asks
/// this once its files are written, in both export paths, so the two stage
/// every directory alike.
pub struct DirectoryModes(BTreeMap<String, u32>);

impl DirectoryModes {
    /// The plan's staged directory modes for `snap`, with the uploads
    /// the export proved: a package that installs from one can create the
    /// account a directory's mode depends on (§ 5.4).
    pub fn of(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Self {
        let plan = OwnershipPlan::from_snapshot(snap, uploads);
        Self(
            plan.staged_directory_modes()
                .into_iter()
                .map(|(path, mode)| (path.to_owned(), u32::from(mode.bits())))
                .collect(),
        )
    }

    /// Set every directory below `tree` to its mode, deepest first, so a
    /// directory is changed only once nothing more is read below it.
    /// `tree` itself is left as it is, and a missing `tree` is nothing to
    /// do. Links are not followed: the walk reports a link as a link.
    ///
    /// `tree` must be a directory this export alone writes, as every
    /// staging directory is.
    pub fn apply(&self, tree: &Path) -> std::io::Result<()> {
        if !tree.is_dir() {
            return Ok(());
        }
        let walk = walkdir::WalkDir::new(tree)
            .min_depth(1)
            .follow_links(false)
            .contents_first(true);
        for entry in walk {
            let entry = entry.map_err(|e| {
                let at = e.path().unwrap_or(tree).display().to_string();
                std::io::Error::other(format!("cannot read {at} to set its mode: {e}"))
            })?;
            if !entry.file_type().is_dir() {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(tree)
                .expect("the walk stays below its root");
            let image_path = format!("/{}", rel.to_string_lossy());
            let mode = self
                .0
                .get(&image_path)
                .copied()
                .unwrap_or(UNRECORDED_DIRECTORY_MODE);
            std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(mode)).map_err(
                |e| {
                    std::io::Error::new(
                        e.kind(),
                        format!("cannot set the mode of {}: {e}", entry.path().display()),
                    )
                },
            )?;
        }
        Ok(())
    }
}

/// Stage subscription files into subscription/ directory, decoding from base64.
fn stage_subscription_files(
    output_dir: &Path,
    section: &inspectah_core::types::subscription::SubscriptionSection,
) -> Result<(), RenderError> {
    use base64::Engine;

    let sub_dir = output_dir.join("subscription");

    // Entitlement certs -> subscription/entitlement/
    let ent_dir = sub_dir.join("entitlement");
    for f in &section.entitlement_certs {
        let filename = Path::new(&f.path).file_name().unwrap_or_default();
        let dest = ent_dir.join(filename);
        std::fs::create_dir_all(dest.parent().unwrap())?;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&f.content)
            .map_err(|e| {
                RenderError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })?;
        std::fs::write(&dest, decoded)?;
    }

    // CA certs -> subscription/rhsm/ca/
    let ca_dir = sub_dir.join("rhsm/ca");
    for f in &section.ca_certs {
        let filename = Path::new(&f.path).file_name().unwrap_or_default();
        let dest = ca_dir.join(filename);
        std::fs::create_dir_all(dest.parent().unwrap())?;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&f.content)
            .map_err(|e| {
                RenderError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })?;
        std::fs::write(&dest, decoded)?;
    }

    // Config files (rhsm.conf -> subscription/rhsm/, redhat.repo -> subscription/)
    for f in &section.config_files {
        let dest = if f.path.contains("rhsm.conf") {
            sub_dir.join("rhsm/rhsm.conf")
        } else if f.path.contains("redhat.repo") {
            sub_dir.join("redhat.repo")
        } else {
            continue;
        };
        std::fs::create_dir_all(dest.parent().unwrap())?;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&f.content)
            .map_err(|e| {
                RenderError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })?;
        std::fs::write(&dest, decoded)?;
    }

    Ok(())
}

/// Returns the sorted list of top-level directory names under config_dir
/// that contain files (excluding tmp/).
pub fn config_copy_roots(config_dir: &Path) -> Vec<String> {
    let entries = match std::fs::read_dir(config_dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };

    let mut roots = Vec::new();
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "tmp" {
            continue;
        }
        // Check if directory has any files
        let has_files = walkdir::WalkDir::new(entry.path())
            .into_iter()
            .flatten()
            .any(|e| e.file_type().is_file());
        if has_files {
            roots.push(name);
        }
    }
    roots.sort();
    roots
}

/// Write .env files to a separate `env-files/` directory under output_dir.
///
/// These are NOT written under `config/` because .env files are
/// high-probability secret carriers requiring operator review before
/// inclusion in a container image.
pub fn write_env_files(snap: &InspectionSnapshot, output_dir: &Path) -> Result<(), RenderError> {
    let nrs = match &snap.non_rpm_software {
        Some(n) => n,
        None => return Ok(()),
    };

    let included: Vec<_> = nrs
        .env_files
        .iter()
        .filter(|e| {
            e.disposition.is_included() && !e.path.is_empty() && !e.content.trim().is_empty()
        })
        .collect();

    if included.is_empty() {
        return Ok(());
    }

    let env_dir = output_dir.join("env-files");
    std::fs::create_dir_all(&env_dir)?;

    for entry in &included {
        let rel = entry.path.trim_start_matches('/');
        if rel.is_empty() {
            continue;
        }
        if validate_path(rel).is_err() {
            continue;
        }
        write_staged(&env_dir.join(rel), &entry.content)?;
    }

    Ok(())
}

#[cfg(test)]
mod machine_state_tests {
    use super::Destination;
    use inspectah_core::machine_state::normal_path;

    /// Collect case 15: the class's lexical pass and the export's agree,
    /// so a path is one path to the classifier and to the stager.
    #[test]
    fn normal_path_agrees_with_destination() {
        for path in [
            "/etc/ssh/ssh_host_ed25519_key",
            "etc/ssh/ssh_host_ed25519_key",
            "/etc/ssh/./ssh_host_ed25519_key",
            "/etc//ssh/ssh_host_ed25519_key",
            "/etc/machine-id/",
            "/etc/../etc/machine-id",
            "/etc/x\ny",
            "/etc/x\0",
            "//",
            "",
        ] {
            assert_eq!(
                Destination::new(path).ok().map(|d| d.as_str().to_string()),
                normal_path(path),
                "{path:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
    use inspectah_core::types::containers::{ContainerSection, FlatpakApp, QuadletUnit};
    use inspectah_core::types::kernelboot::KernelBootSection;
    use inspectah_core::types::network::{FirewallZone, NetworkSection};
    use inspectah_core::types::nonrpm::NonRpmSoftwareSection;
    use inspectah_core::types::rpm::{RepoFile, RpmSection};
    use inspectah_core::types::scheduled::{
        GeneratedTimerUnit, ScheduledTaskSection, SystemdTimer,
    };
    use inspectah_core::types::units::{SystemdDropIn, UnitSection};
    use tempfile::TempDir;

    /// A directory another writer created on the way to one of its own
    /// payloads is reused; one no adopted payload passes through is still
    /// refused as an entry the export did not create.
    #[test]
    fn stager_adopts_only_directories_on_the_way_to_named_payloads() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join(BASE_LINKS_DIR);
        std::fs::create_dir_all(root.join("opt/shared/conf")).unwrap();
        std::fs::write(root.join("opt/shared/conf/a.bin"), "payload\n").unwrap();
        std::fs::create_dir_all(root.join("opt/other")).unwrap();
        let mut stager = Stager::default();
        stager.adopt(&root, [Path::new("opt/shared/conf/a.bin")]);

        stager
            .write(
                &root,
                Path::new("opt/shared/conf/app.conf"),
                "k = v\n",
                0o644,
            )
            .expect("a directory the payload's writer made is reused");
        let err = stager
            .write(&root, Path::new("opt/other/b.conf"), "k = v\n", 0o644)
            .expect_err("a directory no adopted payload names is refused");
        assert!(
            err.to_string().contains("did not create it"),
            "refused as foreign: {err}"
        );
    }

    fn snapshot_with_config(path: &str, content: &str) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: path.to_string(),
                content: content.to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        snap
    }

    fn snapshot_with_repo(path: &str, content: &str) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: path.to_string(),
                content: content.to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap
    }

    #[test]
    fn test_config_tree_materializes_etc() {
        let snap = snapshot_with_config("/etc/httpd/conf/httpd.conf", "ServerRoot /etc/httpd");
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(dir.path().join("config/etc/httpd/conf/httpd.conf").exists());
        let content =
            std::fs::read_to_string(dir.path().join("config/etc/httpd/conf/httpd.conf")).unwrap();
        assert_eq!(content, "ServerRoot /etc/httpd");
    }

    #[test]
    fn test_config_tree_includes_repo_files() {
        let snap = snapshot_with_repo(
            "etc/yum.repos.d/epel.repo",
            "[epel]\nbaseurl=https://example.com",
        );
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(dir.path().join("config/etc/yum.repos.d/epel.repo").exists());
    }

    #[test]
    fn test_config_tree_includes_gpg_keys() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            gpg_keys: vec![RepoFile {
                path: "etc/pki/rpm-gpg/RPM-GPG-KEY-test".to_string(),
                content: "-----BEGIN PGP PUBLIC KEY BLOCK-----".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(
            dir.path()
                .join("config/etc/pki/rpm-gpg/RPM-GPG-KEY-test")
                .exists()
        );
    }

    /// The kernel/boot section's own contribution to the config tree is
    /// the kargs drop-in and nothing else.
    ///
    /// The earlier form of this test asserted that the section also wrote
    /// `modules-load.d`, `modprobe.d` and `dracut.conf.d` files straight
    /// into `config/etc/`, on no decision at all. Those are `config.files`
    /// entries now, each copied on its own: a file the export writes on a
    /// path rule cannot be excluded.
    #[test]
    fn test_config_tree_kernel_boot_writes_only_kargs() {
        let mut snap = InspectionSnapshot::new();
        snap.kernel_boot = Some(kernel_with_rows("quiet crashkernel=auto nosmt=force"));
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        assert!(
            dir.path()
                .join("config/usr/lib/bootc/kargs.d/inspectah-migrated.toml")
                .exists()
        );

        let kargs = std::fs::read_to_string(
            dir.path()
                .join("config/usr/lib/bootc/kargs.d/inspectah-migrated.toml"),
        )
        .unwrap();
        assert_eq!(parse_kargs(&kargs), vec!["nosmt=force"]);
        assert!(!kargs.contains("quiet"));
        assert!(!kargs.contains("crashkernel"));
    }

    /// A kernel section holding `cmdline` and the argument rows the scan
    /// writes for it, which the kargs.d file is built from.
    fn kernel_with_rows(cmdline: &str) -> KernelBootSection {
        let (argument_tallies, argument_order) =
            crate::defaults::host_argument_rows(cmdline, "web01");
        KernelBootSection {
            cmdline: cmdline.to_string(),
            argument_tallies,
            argument_order,
            ..Default::default()
        }
    }

    /// bootc's kargs.d file as its parser reads it: a top-level `kargs`
    /// array, an optional `match-architectures` array, nothing else.
    #[derive(Debug, serde::Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "kebab-case")]
    struct BootcKargs {
        kargs: Vec<String>,
        #[allow(dead_code)]
        match_architectures: Option<Vec<String>>,
    }

    /// The `kargs` array of a kargs.d file, parsed the way bootc does.
    fn parse_kargs(file: &str) -> Vec<String> {
        toml::from_str::<BootcKargs>(file)
            .unwrap_or_else(|e| panic!("bootc cannot parse the kargs file: {e}\n{file}"))
            .kargs
    }

    /// The kargs file is one valid top-level `kargs` array for any number
    /// of arguments, with quotes, spaces and backslashes escaped, and an
    /// argument redaction replaced part of is left out of it and named as
    /// owed instead. Before, each argument was its own `append = [...]`
    /// line under `[kargs]`: not bootc's format, and with two arguments
    /// not valid TOML.
    /// bootc puts other arguments after each kargs.d entry, so each is
    /// spelled to stand beside them, as the fleet's line spells it: an
    /// unclosed quote a host wrote last (`audit="1`) is closed in a
    /// canonical spelling, and a value holding an odd number of `"`, which
    /// no spelling closes, is left out with the export notice naming
    /// `unwritable_kernel_argument`.
    /// The withheld-payload sentence also covers a fleet row with no
    /// key, so it does not say a digest was recorded.
    #[test]
    fn payload_not_in_inputs_names_no_digest() {
        let at = Destination::new("/opt/app/bin").expect("a destination");
        let text = WithheldWhy::PayloadNotInInputs.describe(&at);
        assert!(!text.contains("digest"), "{text}");
        assert!(
            text.starts_with("no input tarball of this fleet held this unmanaged file's bytes")
        );
    }

    #[test]
    fn test_kargs_file_entries_stand_beside_other_arguments() {
        /// The cmdline, the file's `kargs` array and how many are left out.
        type Case<'a> = (&'a str, &'a [&'a str], usize);
        let cases: &[Case] = &[
            ("nosmt=force audit=\"1", &["nosmt=force", "audit=1"], 0),
            ("nosmt=force opt=a\"b", &["nosmt=force"], 1),
            (
                "nosmt=force quote=a\"b\"",
                &["nosmt=force", "quote=a\"b\""],
                0,
            ),
        ];
        for (cmdline, want, left_out) in cases {
            let mut snap = InspectionSnapshot::new();
            snap.kernel_boot = Some(kernel_with_rows(cmdline));
            let file = kargs_toml(snap.kernel_boot.as_ref().unwrap()).expect("a kargs file");
            let kargs = parse_kargs(&file);
            assert_eq!(kargs, *want, "{cmdline}");
            let line = format!("{} next", kargs.join(" "));
            let read = super::super::safety::kernel_args(&line);
            assert_eq!(read.len(), want.len() + 1, "{cmdline}: {line}");
            assert_eq!(read.last().map(|a| a.raw()), Some("next"), "{cmdline}");
            assert_eq!(unwritable_kernel_arguments(&snap), *left_out, "{cmdline}");
            let notice = crate::render::machine_state::unwritable_kernel_arguments_notice(&snap);
            assert_eq!(notice.is_some(), *left_out > 0, "{cmdline}");
            if let Some(notice) = notice {
                assert_eq!(
                    notice.text().expect("a text entry"),
                    format!(
                        "1 kernel argument left out: {}",
                        inspectah_core::catalog::sentence(
                            &inspectah_core::defaults::reasons::DefaultReason::UnwritableKernelArgument
                        )
                    )
                );
            }
        }
    }

    #[test]
    fn test_kargs_file_is_one_bootc_kargs_array() {
        /// The cmdline, the file's `kargs` array (`None`: no file), and
        /// the arguments owed at install time.
        type Case<'a> = (&'a str, Option<&'a [&'a str]>, &'a [&'a str]);
        let cases: &[Case] = &[
            ("ro quiet rhgb", None, &[]),
            ("ro nosmt=force", Some(&["nosmt=force"]), &[]),
            (
                "quiet nosmt=force hugepages=16 mitigations=auto,nosmt",
                Some(&["nosmt=force", "hugepages=16", "mitigations=auto,nosmt"]),
                &[],
            ),
            (
                "dyndbg=\"file x.c +p\" path=C:\\dir quote=a\"b\"",
                Some(&["dyndbg=\"file x.c +p\"", "path=C:\\dir", "quote=a\"b\""]),
                &[],
            ),
            (
                "nosmt=force rd.iscsi.password=REDACTED_PASSWORD_1 \
                 app.key=REDACTED_GENERICCREDENTIAL_2",
                Some(&["nosmt=force"]),
                &["rd.iscsi.password=<value>", "app.key=<value>"],
            ),
            (
                "quiet rd.iscsi.password=REDACTED_PASSWORD_1",
                None,
                &["rd.iscsi.password=<value>"],
            ),
            // Quoting does not hide a boot loader name or a redacted value,
            // and an owed argument repeats only its parsed name.
            (
                "ro \"root=UUID=old-host\" root=\"UUID=x\" nosmt=force",
                Some(&["nosmt=force"]),
                &[],
            ),
            (
                "\"rd.lvm.lv=rhel/root\" rd.lvm.lv=\"rhel/swap\" \"rd.luks.uuid=luks-1\" nosmt",
                Some(&["nosmt"]),
                &[],
            ),
            (
                "\"rd.iscsi.password=REDACTED_PASSWORD_1\" \
                 rd.iscsi.password=\"REDACTED_PASSWORD_2\" \"a=b\"",
                Some(&["a=b"]),
                &["rd.iscsi.password=<value>"],
            ),
            (
                "\"rd.iscsi.password=REDACTED_PASSWORD_1 bravo\"",
                None,
                &["rd.iscsi.password=<value>"],
            ),
            ("REDACTED_GITHUBTOKEN_1", None, &["<value>"]),
        ];
        for (cmdline, carried, owed) in cases {
            let mut snap = InspectionSnapshot::new();
            snap.kernel_boot = Some(kernel_with_rows(cmdline));
            let file = kargs_toml(snap.kernel_boot.as_ref().unwrap());
            match carried {
                None => assert_eq!(file, None, "{cmdline}"),
                Some(want) => {
                    let file = file.unwrap_or_else(|| panic!("{cmdline}: no kargs file"));
                    assert!(file.starts_with(KARGS_HEADER), "{file}");
                    assert_eq!(parse_kargs(&file), *want, "{cmdline}\n{file}");
                    assert!(!file.contains("REDACTED"), "{file}");
                }
            }
            assert_eq!(owed_kernel_arguments(&snap), *owed, "{cmdline}");
        }
    }

    /// Where the kernel directories went: the config loop copies them,
    /// and its `is_included()` gate refuses the excluded one.
    ///
    /// This is a guard on that gate, not a demonstration that the second
    /// writer is gone. The fixture leaves `kernel_boot` unset, and the
    /// deleted block read fields on that section, so it never ran here
    /// even before the deletion — this test passes unchanged against the
    /// parent commit. The contradiction case, an excluded config entry
    /// against a populated kernel section, is Task 22's
    /// `a_config_exclusion_is_not_overridden_by_a_kernel_list`.
    #[test]
    fn test_kernel_directories_copied_as_plain_config() {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                ConfigFileEntry {
                    path: "/etc/modprobe.d/blacklist.conf".to_string(),
                    category: ConfigCategory::KernelModule,
                    content: "blacklist nouveau".to_string(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                ConfigFileEntry {
                    path: "/etc/dracut.conf.d/custom.conf".to_string(),
                    category: ConfigCategory::Initramfs,
                    content: "add_drivers+=\" vfio \"".to_string(),
                    disposition: Disposition::excluded(),
                    ..Default::default()
                },
            ],
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        assert_eq!(
            std::fs::read_to_string(dir.path().join("config/etc/modprobe.d/blacklist.conf"))
                .expect("an included modprobe.d file is materialized under config/"),
            "blacklist nouveau"
        );
        assert!(
            !dir.path()
                .join("config/etc/dracut.conf.d/custom.conf")
                .exists(),
            "an excluded dracut.conf.d file stays out of the export"
        );
    }

    #[test]
    fn test_config_tree_dropin_only_in_dropins_dir() {
        // Service drop-ins are written to drop-ins/ only — NOT config/.
        // The services renderer owns these paths.
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "httpd.service".to_string(),
                path: "etc/systemd/system/httpd.service.d/override.conf".to_string(),
                content: "[Service]\nLimitNOFILE=65535".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        // Must NOT exist in config/ (service-owned)
        assert!(
            !dir.path()
                .join("config/etc/systemd/system/httpd.service.d/override.conf")
                .exists(),
            "service drop-in must NOT be materialized under config/"
        );

        // Must exist in drop-ins/
        assert!(
            dir.path()
                .join("drop-ins/etc/systemd/system/httpd.service.d/override.conf")
                .exists(),
            "service drop-in must be written to drop-ins/"
        );
        let content = std::fs::read_to_string(
            dir.path()
                .join("drop-ins/etc/systemd/system/httpd.service.d/override.conf"),
        )
        .unwrap();
        assert_eq!(content, "[Service]\nLimitNOFILE=65535");
    }

    /// Timer and quadlet unit names are joined onto a fixed directory: an
    /// absolute name replaces it and `..` leaves it. Each must be one
    /// ordinary component, and a unit beside a refused one still writes.
    #[test]
    fn unit_names_cannot_write_outside_the_export() {
        use crate::render::victim_sandbox::VictimSandbox;

        let s = VictimSandbox::new();
        let victim = s.victim().to_string_lossy().into_owned();
        // `config/etc/systemd/system/` is four levels below the export
        // root, so five `..` reach the sandbox.
        let up_from_systemd = "../../../../../victim/planted";
        let mut snap = InspectionSnapshot::new();
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            generated_timer_units: vec![
                GeneratedTimerUnit {
                    name: up_from_systemd.into(),
                    timer_content: "PWNED".into(),
                    service_content: "PWNED".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                GeneratedTimerUnit {
                    name: "backup".into(),
                    timer_content: "[Timer]".into(),
                    service_content: "[Service]".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![
                QuadletUnit {
                    name: victim.clone(),
                    content: "PWNED".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                QuadletUnit {
                    name: "../../victim/planted.container".into(),
                    content: "PWNED".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                QuadletUnit {
                    name: "app.container".into(),
                    content: "[Container]".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });

        let before = s.outside();
        let result = write_config_tree(&snap, &s.out(), &VerifiedUploads::new());
        s.assert_contained(&before, "unit names");
        result.expect("a refused name is skipped, not an error");
        for kept in [
            "config/etc/systemd/system/backup.timer",
            "config/etc/systemd/system/backup.service",
            "quadlet/app.container",
        ] {
            assert!(s.out().join(kept).exists(), "{kept} was not written");
        }
    }

    #[test]
    fn test_config_tree_generated_timer_units() {
        let mut snap = InspectionSnapshot::new();
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            generated_timer_units: vec![GeneratedTimerUnit {
                name: "backup".to_string(),
                timer_content: "[Timer]\nOnCalendar=*-*-* 02:00:00".to_string(),
                service_content: "[Service]\nExecStart=/usr/bin/backup".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(
            dir.path()
                .join("config/etc/systemd/system/backup.timer")
                .exists()
        );
        assert!(
            dir.path()
                .join("config/etc/systemd/system/backup.service")
                .exists()
        );
    }

    /// A timer's description writes nothing, local or vendor: a local
    /// timer's files are config entries, written on their own rows (§ 8),
    /// and a vendor timer's are the package's. Control: the local files as
    /// included config entries are written.
    #[test]
    fn a_local_timer_description_writes_no_file() {
        let timer = SystemdTimer {
            name: "myjob".to_string(),
            source: "local".to_string(),
            path: "etc/systemd/system/myjob.timer".to_string(),
            on_calendar: "daily".to_string(),
            exec_start: "/usr/local/bin/myjob".to_string(),
            ..Default::default()
        };
        let vendor = SystemdTimer {
            name: "fstrim".to_string(),
            source: "vendor".to_string(),
            path: "usr/lib/systemd/system/fstrim.timer".to_string(),
            on_calendar: "weekly".to_string(),
            exec_start: "/usr/sbin/fstrim -a".to_string(),
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            systemd_timers: vec![timer, vendor],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(!dir.path().join("config/etc/systemd/system").exists());
        assert!(!dir.path().join("config/usr/lib/systemd/system").exists());

        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: ["myjob.timer", "myjob.service"]
                .into_iter()
                .map(|file| ConfigFileEntry {
                    path: format!("/etc/systemd/system/{file}"),
                    content: "[Unit]\n".to_string(),
                    disposition: Disposition::included(),
                    ..Default::default()
                })
                .collect(),
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        for file in ["myjob.timer", "myjob.service"] {
            assert!(
                dir.path()
                    .join("config/etc/systemd/system")
                    .join(file)
                    .is_file(),
                "{file}"
            );
        }
    }

    #[test]
    fn test_config_tree_nonrpm_env_files_not_in_config() {
        // .env files are no longer written under config/ — they go to env-files/
        // via write_env_files(). Verify write_config_tree does NOT produce them.
        let mut snap = InspectionSnapshot::new();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            env_files: vec![ConfigFileEntry {
                path: "/etc/environment.d/99-custom.conf".to_string(),
                content: "MY_VAR=value".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(
            !dir.path()
                .join("config/etc/environment.d/99-custom.conf")
                .exists(),
            ".env files must NOT be written under config/"
        );
    }

    #[test]
    fn test_write_env_files_to_separate_dir() {
        // .env files now go to env-files/ via write_env_files()
        let mut snap = InspectionSnapshot::new();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            env_files: vec![ConfigFileEntry {
                path: "/etc/environment.d/99-custom.conf".to_string(),
                content: "MY_VAR=value".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_env_files(&snap, dir.path()).unwrap();
        assert!(
            dir.path()
                .join("env-files/etc/environment.d/99-custom.conf")
                .exists()
        );
        let content = std::fs::read_to_string(
            dir.path()
                .join("env-files/etc/environment.d/99-custom.conf"),
        )
        .unwrap();
        assert_eq!(content, "MY_VAR=value");
    }

    #[test]
    fn test_config_tree_firewall_zones() {
        let mut snap = InspectionSnapshot::new();
        snap.network = Some(NetworkSection {
            firewall_zones: vec![FirewallZone {
                path: "etc/firewalld/zones/public.xml".to_string(),
                name: "public".to_string(),
                content: "<zone>...</zone>".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(
            dir.path()
                .join("config/etc/firewalld/zones/public.xml")
                .exists()
        );
    }

    #[test]
    fn test_excluded_files_not_materialized() {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/excluded.conf".to_string(),
                content: "secret".to_string(),
                disposition: Disposition::excluded(), // not included
                ..Default::default()
            }],
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(!dir.path().join("config/etc/excluded.conf").exists());
    }

    #[test]
    fn test_dhcp_connections_excluded() {
        let mut snap = InspectionSnapshot::new();
        snap.network = Some(NetworkSection {
            connections: vec![inspectah_core::types::network::NMConnection {
                path: "/etc/NetworkManager/system-connections/eth0.nmconnection".to_string(),
                method: "auto".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/NetworkManager/system-connections/eth0.nmconnection".to_string(),
                content: "[connection]".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(
            !dir.path()
                .join("config/etc/NetworkManager/system-connections/eth0.nmconnection")
                .exists()
        );
    }

    /// With no containers section, nothing records a quadlet, so a file
    /// under the quadlet directory is carried as configuration rather
    /// than left to a section that is not there.
    #[test]
    fn test_quadlet_dir_file_with_no_containers_section_is_config() {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/containers/systemd/myapp.container".to_string(),
                content: "[Container]".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(
            dir.path()
                .join("config/etc/containers/systemd/myapp.container")
                .exists()
        );
    }

    // Path safety tests

    #[test]
    fn test_reject_path_traversal() {
        assert!(validate_path("../../etc/passwd").is_err());
    }

    #[test]
    fn test_reject_nul_bytes() {
        assert!(validate_path("etc/config\0.txt").is_err());
    }

    #[test]
    fn test_reject_absolute_paths_in_tarball() {
        assert!(validate_tarball_entry("/etc/passwd").is_err());
    }

    #[test]
    fn test_reject_symlink_escape() {
        assert!(validate_symlink_target("../../../etc/shadow", "config/").is_err());
    }

    #[test]
    fn test_valid_paths_accepted() {
        assert!(validate_path("etc/httpd/conf/httpd.conf").is_ok());
        assert!(validate_tarball_entry("prefix/etc/httpd.conf").is_ok());
        // A symlink that goes up then back down within root is valid
        assert!(validate_symlink_target("sibling/file", "config/sub/").is_ok());
        // Relative within same level
        assert!(validate_symlink_target("./other", "config/").is_ok());
    }

    #[test]
    fn test_config_copy_roots() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("config");
        std::fs::create_dir_all(config.join("etc/httpd")).unwrap();
        std::fs::write(config.join("etc/httpd/conf"), "test").unwrap();
        std::fs::create_dir_all(config.join("usr/lib")).unwrap();
        std::fs::write(config.join("usr/lib/test"), "test").unwrap();
        // tmp/ should be excluded
        std::fs::create_dir_all(config.join("tmp")).unwrap();
        std::fs::write(config.join("tmp/junk"), "test").unwrap();

        let roots = config_copy_roots(&config);
        assert!(roots.contains(&"etc".to_string()));
        assert!(roots.contains(&"usr".to_string()));
        assert!(!roots.contains(&"tmp".to_string()));
        // Verify sorted
        assert_eq!(roots, vec!["etc", "usr"]);
    }

    #[test]
    fn test_service_dropin_not_in_config_tree() {
        // Service-owned drop-in paths must NOT be materialized under config/
        // — the services renderer owns these paths.
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "sshd.service".to_string(),
                path: "etc/systemd/system/sshd.service.d/override.conf".to_string(),
                content: "[Service]\nPermitRootLogin=no".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        // Also add the same path as a config file entry to verify the
        // svc_paths exclusion catches it in the config files loop too.
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/systemd/system/sshd.service.d/override.conf".to_string(),
                content: "[Service]\nPermitRootLogin=no".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        // Must NOT exist in config/
        assert!(
            !dir.path()
                .join("config/etc/systemd/system/sshd.service.d/override.conf")
                .exists(),
            "service-owned drop-in must NOT be materialized under config/"
        );
        // Must still exist in drop-ins/
        assert!(
            dir.path()
                .join("drop-ins/etc/systemd/system/sshd.service.d/override.conf")
                .exists(),
            "service-owned drop-in must still be written to drop-ins/"
        );
    }

    #[test]
    fn test_container_owned_quadlet_excluded_from_config_tree() {
        // Quadlet paths listed in snap.containers.quadlet_units must NOT be
        // materialized under config/ — the containers renderer owns them.
        let mut snap = InspectionSnapshot::new();
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: "/etc/containers/systemd/myapp.container".to_string(),
                name: "myapp.container".to_string(),
                content: "[Container]\nImage=quay.io/test:latest".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        // Also add the same path as a config file to verify exclusion
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                ConfigFileEntry {
                    path: "/etc/containers/systemd/myapp.container".to_string(),
                    content: "[Container]\nImage=quay.io/test:latest".to_string(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                // A non-quadlet config file should still be materialized
                ConfigFileEntry {
                    path: "/etc/httpd/conf/httpd.conf".to_string(),
                    content: "ServerRoot /etc/httpd".to_string(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        // Quadlet path must NOT exist in config/
        assert!(
            !dir.path()
                .join("config/etc/containers/systemd/myapp.container")
                .exists(),
            "container-owned quadlet path must NOT be materialized under config/"
        );
        // Non-quadlet config file must still exist
        assert!(
            dir.path().join("config/etc/httpd/conf/httpd.conf").exists(),
            "non-quadlet config file must still be materialized"
        );
        // Quadlet must be written to quadlet/ directory instead
        assert!(
            dir.path().join("quadlet/myapp.container").exists(),
            "quadlet must be written to quadlet/ directory"
        );
    }

    #[test]
    fn test_excluded_quadlet_not_in_quadlet_dir() {
        // Quadlet with include=false must not be materialized in aggregate mode.
        // Single-host snapshots override include=false for quadlets.
        let mut snap = InspectionSnapshot::new();
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "test".into(),
            host_count: 3,
            hostnames: vec![],
            merged_at: String::new(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: "/etc/containers/systemd/excluded.container".to_string(),
                name: "excluded.container".to_string(),
                content: "[Container]\nImage=quay.io/test:latest".to_string(),
                disposition: Disposition::excluded(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        assert!(
            !dir.path().join("quadlet/excluded.container").exists(),
            "excluded quadlet must NOT be written to quadlet/"
        );
    }

    #[test]
    fn test_included_quadlet_materialized() {
        // Quadlets with include=true (set by collectors) are materialized.
        let mut snap = InspectionSnapshot::new();
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: "/etc/containers/systemd/app.container".to_string(),
                name: "app.container".to_string(),
                content: "[Container]\nImage=quay.io/test:latest".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        assert!(
            dir.path().join("quadlet/app.container").exists(),
            "included quadlet must be written to quadlet/"
        );
    }

    #[test]
    fn test_excluded_flatpak_not_materialized() {
        // Flatpaks with include=false are not materialized.
        let mut snap = InspectionSnapshot::new();
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "test".into(),
            host_count: 3,
            hostnames: vec![],
            merged_at: String::new(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.containers = Some(ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.example.Excluded".to_string(),
                origin: "flathub".to_string(),
                branch: "stable".to_string(),
                disposition: Disposition::excluded(),
                aggregate: None,
                remote: "flathub".to_string(),
                remote_url: "https://flathub.org/repo/".to_string(),
            }],
            ..Default::default()
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        assert!(
            !dir.path().join("flatpak").exists(),
            "excluded flatpak must NOT produce flatpak/ directory"
        );
    }

    /// A Flatpak remote whose URL held a credential reaches the
    /// provisioning service masked, and a masked URL is no bare word the
    /// service runs: it becomes a FIXME, never a `remote-add` that fails
    /// at every boot, and the credential is in neither.
    #[test]
    fn a_flatpak_remote_url_credential_never_reaches_the_service() {
        let mut snap = InspectionSnapshot::new();
        snap.containers = Some(ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.example.App".to_string(),
                origin: "corp".to_string(),
                branch: "stable".to_string(),
                disposition: Disposition::included(),
                aggregate: None,
                remote: "corp".to_string(),
                remote_url: "https://u:flatpakpw8812@flatpak.example/repo/".to_string(),
            }],
            ..Default::default()
        });
        crate::redaction::engine::redact(&mut snap, &Default::default());
        let apps: Vec<&FlatpakApp> = snap
            .containers
            .as_ref()
            .unwrap()
            .flatpak_apps
            .iter()
            .collect();
        let svc = flatpak_provision_service(&apps);
        assert!(!svc.contains("flatpakpw8812"), "{svc}");
        assert!(!svc.contains("remote-add"), "{svc}");
        assert!(
            svc.contains("# FIXME: flatpak remote corp not added"),
            "{svc}"
        );
    }

    /// A sysctl file is materialized on its own disposition and on nothing
    /// else: it is an ordinary config entry, copied verbatim.
    #[test]
    fn test_sysctl_source_file_follows_its_own_disposition() {
        let snapshot_with = |disposition: Disposition| {
            let mut snap = InspectionSnapshot::new();
            snap.config = Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: "/etc/sysctl.d/99-custom.conf".to_string(),
                    category: ConfigCategory::Sysctl,
                    content: "net.ipv4.ip_forward = 1".to_string(),
                    disposition,
                    ..Default::default()
                }],
            });
            snap
        };

        let dir = TempDir::new().unwrap();
        write_config_tree(
            &snapshot_with(Disposition::excluded()),
            dir.path(),
            &VerifiedUploads::new(),
        )
        .unwrap();
        assert!(
            !dir.path()
                .join("config/etc/sysctl.d/99-custom.conf")
                .exists(),
            "an excluded sysctl file stays out of config/"
        );

        let dir = TempDir::new().unwrap();
        write_config_tree(
            &snapshot_with(Disposition::included()),
            dir.path(),
            &VerifiedUploads::new(),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config/etc/sysctl.d/99-custom.conf"))
                .expect("an included entry is materialized under config/"),
            "net.ipv4.ip_forward = 1"
        );
    }

    /// § 3.5: a custom tuned profile is a `ConfigCategory::Tuned` entry
    /// copied through `config/etc/` like any other file.
    ///
    /// The four tests this replaces asserted the opposite and are the
    /// defect, not a requirement: `test_tuned_profile_excluded_from_config_tree`
    /// asserted that a decided `config.files` entry under `/etc/tuned/`
    /// must NOT be materialized, and the other three asserted the
    /// `tuned/` promoted root that `TUNED_PREFIX` skip existed to feed.
    /// A file the export drops on a path rule has no decision.
    #[test]
    fn test_tuned_profile_copied_as_plain_config() {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                ConfigFileEntry {
                    path: "/etc/tuned/my-profile/tuned.conf".to_string(),
                    category: ConfigCategory::Tuned,
                    content: "[main]\nsummary=test".to_string(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                ConfigFileEntry {
                    path: "/etc/tuned/other-profile/tuned.conf".to_string(),
                    category: ConfigCategory::Tuned,
                    content: "[main]\nsummary=other".to_string(),
                    disposition: Disposition::excluded(),
                    ..Default::default()
                },
            ],
        });
        let dir = TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        assert_eq!(
            std::fs::read_to_string(dir.path().join("config/etc/tuned/my-profile/tuned.conf"))
                .expect("an included tuned profile is materialized under config/"),
            "[main]\nsummary=test"
        );
        assert!(
            !dir.path()
                .join("config/etc/tuned/other-profile/tuned.conf")
                .exists(),
            "an excluded tuned profile stays out of the export"
        );
        assert!(
            !dir.path().join("tuned").exists(),
            "the tuned/ promoted root is gone"
        );
    }

    #[test]
    fn test_subscription_dir_staged() {
        use base64::Engine;
        use inspectah_core::types::subscription::{SubscriptionFile, SubscriptionSection};

        let mut snap = InspectionSnapshot::new();
        snap.subscription = Some(SubscriptionSection {
            entitlement_certs: vec![
                SubscriptionFile {
                    path: "/etc/pki/entitlement/123.pem".into(),
                    content: base64::engine::general_purpose::STANDARD.encode("cert-data"),
                    size_bytes: 9,
                    cert_expiry: None,
                },
                SubscriptionFile {
                    path: "/etc/pki/entitlement/123-key.pem".into(),
                    content: base64::engine::general_purpose::STANDARD.encode("key-data"),
                    size_bytes: 8,
                    cert_expiry: None,
                },
            ],
            ca_certs: vec![SubscriptionFile {
                path: "/etc/rhsm/ca/redhat-uep.pem".into(),
                content: base64::engine::general_purpose::STANDARD.encode("ca-data"),
                size_bytes: 7,
                cert_expiry: None,
            }],
            config_files: vec![
                SubscriptionFile {
                    path: "/etc/rhsm/rhsm.conf".into(),
                    content: base64::engine::general_purpose::STANDARD.encode("[rhsm]"),
                    size_bytes: 6,
                    cert_expiry: None,
                },
                SubscriptionFile {
                    path: "/etc/yum.repos.d/redhat.repo".into(),
                    content: base64::engine::general_purpose::STANDARD.encode("[rhel]"),
                    size_bytes: 6,
                    cert_expiry: None,
                },
            ],
            ..Default::default()
        });
        snap.preserved_subscription = true;

        let dir = tempfile::TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();

        assert!(dir.path().join("subscription/entitlement/123.pem").exists());
        assert!(
            dir.path()
                .join("subscription/entitlement/123-key.pem")
                .exists()
        );
        assert!(
            dir.path()
                .join("subscription/rhsm/ca/redhat-uep.pem")
                .exists()
        );
        assert!(dir.path().join("subscription/rhsm/rhsm.conf").exists());
        assert!(dir.path().join("subscription/redhat.repo").exists());
    }

    #[test]
    fn test_no_subscription_no_dir() {
        let snap = InspectionSnapshot::new();
        let dir = tempfile::TempDir::new().unwrap();
        write_config_tree(&snap, dir.path(), &VerifiedUploads::new()).unwrap();
        assert!(!dir.path().join("subscription").exists());
    }
}
