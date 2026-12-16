//! The ownership resolver: one [`OwnershipPlan`] per render.
//!
//! Every ownership line, account line, tmpfiles `d` line owner, notice
//! and report row comes from the plan; nothing else reads the snapshot's
//! `ownership` section or `VarDirectory.ownership` to decide output.
//!
//! The plan's input is the render's include set: every staged write
//! whose kind stages host bytes, every staged quadlet unit, every
//! included and not withheld
//! unmanaged item outside `/srv`, every `Directory` record above one of
//! those, the accounts the included tmpfiles.d fragments name, and the
//! `/var` directories the export provisions. Each path's owner and group
//! are resolved independently ([`Subject`]); a subject that cannot be
//! carried falls back to `root` and narrows the mode, and a path whose
//! ownership the scan did not record fails closed at `0600` or `0700`
//! `root:root`. Nothing here widens a host mode.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use inspectah_collect::inspectors::rpm::parser::rpmvercmp;
use inspectah_core::baseline::BasePath;
use inspectah_core::ownership_recorder::CARRIED_ROOTS;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile};
use inspectah_core::types::os::SystemType;
use inspectah_core::types::ownership::{
    ACL_TOOL, AccountRef, AccountSource, CAPABILITY_TOOL, ClampReason, Detection, GroupLookup,
    HostUser, Mode, ModeClamp, Ownership, OwnershipSection, PathRecord, TmpfilesLine, UserLookup,
};
use inspectah_core::types::rpm::is_rpm_va_failed_warning;
use inspectah_core::types::storage::{
    ETC_TMPFILES_PREFIX, USR_LOCAL_TMPFILES_PREFIX, USR_TMPFILES_PREFIX, VarDirectory,
    is_tmpfiles_fragment_in,
};
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_core::types::verified_upload::VerifiedUploads;

use super::configtree::{
    StagedFileKind, StagedWrites, staged_quadlets, staged_writes, unmanaged_file_withheld,
};
use super::containerfile::{EarlyCopies, early_copies};
use super::safety::{AccountName, ExportPath, has_line_break_or_control};
use super::unmanaged::{UnmanagedDestination, unmanaged_base_link};
use super::users::{ContainerfileUserPlan, Delivery, DeliveryGap, ProvisioningDelivery};
use super::var_dirs::{
    EffectiveBacking, effective_var_backing, export_install_set, left_out_of_var_provisioning,
};
use crate::collect::resolve_link_target;
use crate::export_warning::ExportWarning;

/// The staged-write kinds whose bytes come from a host file, so whose
/// ownership the scan recorded. Generated content (cron units, the
/// flatpak service, the kargs file) keeps `0644 root:root` and gets no
/// plan entry.
const HOST_BYTE_KINDS: [StagedFileKind; 5] = [
    StagedFileKind::ConfigFile,
    StagedFileKind::RepoFile,
    StagedFileKind::GpgKey,
    StagedFileKind::FirewallZone,
    StagedFileKind::DropIn,
];

/// The tmpfiles.d directories a carried file can land in and systemd
/// reads at boot: the ones the config tree writes, and the one the
/// unmanaged walk carries, as the scan's account pass reads them
/// (spec § 4.4 step 2, § 5.7). Every renderer that asks whether a
/// carried file is a fragment asks this list.
pub(crate) const CARRIED_TMPFILES_DIRS: [&str; 3] = [
    ETC_TMPFILES_PREFIX,
    USR_TMPFILES_PREFIX,
    USR_LOCAL_TMPFILES_PREFIX,
];

/// Permission bits: owner, group and other.
const PERMISSION_BITS: u16 = 0o777;
/// The group's permission bits, cleared when the group falls back.
const GROUP_BITS: u16 = 0o070;
/// Group- or world-writable: setuid and setgid never carry on such a file.
const WRITABLE_BY_OTHERS: u16 = 0o022;
/// World-writable.
const WORLD_WRITABLE: u16 = 0o002;
/// The owner bit a rootless build needs to read a staged file. A file
/// without it is staged with `u+r` only when the ownership block's `chmod`
/// restores its mode ([`PlannedPath::chmod_restores`]).
const OWNER_READ: u16 = 0o400;
const SETUID: u16 = 0o4000;
const SETGID: u16 = 0o2000;
const STICKY: u16 = 0o1000;

/// The report every ownership count points at.
const AUDIT_REPORT: &str = "audit-report.md";

/// The mode a file falls back to when its ownership is not known.
const UNKNOWN_FILE_MODE: u16 = 0o600;
/// The mode a directory falls back to when its ownership is not known.
const UNKNOWN_DIR_MODE: u16 = 0o700;
/// The mode every first writer but a package gives a directory it
/// creates: a single-file `COPY`, `mkdir -p` and `install -d`'s parents.
const ROOT_DIRECTORY_MODE: u16 = 0o755;
/// The `rpm -V` flag positions that report a directory's mode, owner and
/// group differing from the package's (`SM5DLUGTP`).
const RPM_VA_MODE_FLAG: (usize, char) = (1, 'M');
const RPM_VA_USER_FLAG: (usize, char) = (5, 'U');
const RPM_VA_GROUP_FLAG: (usize, char) = (6, 'G');

/// Where a system user goes when the host's home or shell is not a path
/// the export may write.
/// The account every base holds at id 0.
const ROOT_ACCOUNT: &str = "root";

/// Where packages ship their sysusers.d files, and where the export's
/// own declarations go.
pub(crate) const PACKAGE_SYSUSERS_DIR: &str = "/usr/lib/sysusers.d";

/// How one subject of a carried path, its owner or its group, reaches
/// the image. Owner and group are resolved independently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// Id 0, by id: nothing to do.
    Root,
    /// The image holds the account by this name when the ownership block
    /// runs: the base, a package, a declaration or the users block made it.
    ByName(AccountName),
    /// Written as a number, behind a guard.
    ByNumber {
        id: u32,
        name: AccountName,
        via: NumericVia,
    },
    /// Not carried: `root` for this subject.
    Fallback(FallbackCause),
}

impl Subject {
    /// The subject falls back to `root`.
    pub fn is_fallback(&self) -> bool {
        matches!(self, Self::Fallback(_))
    }

    /// The image gets `root` for this subject: id 0, or a fallback.
    pub fn is_root(&self) -> bool {
        matches!(self, Self::Root | Self::Fallback(_))
    }

    /// This subject's field in a command that runs after every account
    /// the image gets exists: `root`, the name, or the number.
    fn command_account(&self) -> BlockAccount {
        match self {
            Self::Root | Self::Fallback(_) => BlockAccount::Root,
            Self::ByName(name) => BlockAccount::Name(name.clone()),
            Self::ByNumber { id, .. } => BlockAccount::Number(*id),
        }
    }

    /// How a numeric subject is placed; `None` for any other.
    pub fn numeric_via(&self) -> Option<NumericVia> {
        match self {
            Self::ByNumber { via, .. } => Some(*via),
            _ => None,
        }
    }

    /// The user or group field of a tmpfiles.d `d` line: a name for
    /// `Root`, `ByName` and a provisioned account, which tmpfiles resolves
    /// at boot after provisioning created it; the number for a directory
    /// account, which the directory may not serve yet when
    /// `systemd-tmpfiles-setup` runs; `root` for a fallback.
    pub fn tmpfiles_field(&self) -> String {
        match self {
            Self::Root | Self::Fallback(_) => "root".to_string(),
            Self::ByName(name)
            | Self::ByNumber {
                name,
                via: NumericVia::Provisioning,
                ..
            } => name.as_str().to_string(),
            Self::ByNumber {
                id,
                via: NumericVia::Directory,
                ..
            } => id.to_string(),
        }
    }
}

/// How a numeric subject's account comes to exist on a deployed host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NumericVia {
    /// A local user or group the export's kickstart and blueprint create.
    Provisioning,
    /// A directory service serves the account at runtime.
    Directory,
}

/// Why a subject falls back to `root`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FallbackCause {
    /// The scan's `stat` failed.
    StatFailed,
    /// The scan recorded no ownership for the path, or no entry for the
    /// account it names.
    NotRecorded,
    /// The host has no name for the id.
    OrphanId(u32),
    /// The host's name for the id is not one the export may write.
    InvalidName(String),
    /// A local user or group that neither the users block nor
    /// provisioning creates at the recorded id.
    NotDelivered { name: AccountName, why: DeliveryGap },
    /// A system user the export cannot declare.
    Uncreatable { name: AccountName, why: Uncreatable },
    /// The package that creates the account on the source host does not
    /// reach the image (decision 14): nothing declares it, and the paths
    /// it owns are copied `root:root` with a comment.
    CreatorNotInImage { name: AccountName, package: String },
    /// A carried tmpfiles.d line names it and the host had no answer.
    NotFound(AccountName),
    /// A fleet directory account with no id left to pin (convergence
    /// spec § 6.10 rule 4): no number can place it.
    NotPinned(AccountName),
}

/// Whether a plan is one host's or a fleet's. A fleet under image
/// delivery creates every account in one phase (convergence spec § 6.10,
/// decision 58), so a notice about when an account is created says so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SnapshotScope {
    #[default]
    Host,
    Fleet,
}

impl SnapshotScope {
    /// A fleet's when the snapshot has aggregate metadata.
    pub fn of(snap: &InspectionSnapshot) -> Self {
        if snap.aggregate_meta.is_some() {
            Self::Fleet
        } else {
            Self::Host
        }
    }
}

/// Why the export cannot declare a system user: its primary group cannot
/// exist when `systemd-sysusers` runs, before the packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Uncreatable {
    /// The host has no valid name for the primary gid.
    PrimaryGroupUnnamed,
    /// The primary group is a local group, which the system accounts
    /// never create. On a single host, provisioning creates it at install
    /// and the users block after the System Accounts section, both too
    /// late; a
    /// fleet creates it only with its local users (decision 58).
    PrimaryGroupLocal {
        group: AccountName,
        scope: SnapshotScope,
    },
    /// The primary group is a directory group, never created.
    PrimaryGroupDirectory(AccountName),
    /// Only `package` creates the primary group, and it runs after the
    /// declarations (decision 19): declaring the user after the packages
    /// instead would let a package take a declared id first.
    PrimaryGroupFromPackage { group: AccountName, package: String },
    /// Only `package` creates the primary group, and the image does not
    /// install it (decision 14): the group never exists in the image.
    PrimaryGroupNotInImage { group: AccountName, package: String },
}

/// What creates an account on the source host, as far as the scan can
/// tell (containerfile simplification spec § 6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountCreator {
    /// `file`, a sysusers.d file this package ships in
    /// [`PACKAGE_SYSUSERS_DIR`], declares it.
    PackageSysusers { package: String, file: String },
    /// Nothing the scan can see creates it.
    Unknown,
}

/// What the export does about one account a carried path or a carried
/// tmpfiles.d line names (containerfile simplification spec § 7.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountPlan {
    /// The base image holds it. Nothing is written; files are chowned by
    /// name.
    InBase,
    /// A package in the base or the install set creates it (decision 7),
    /// by `file`, its sysusers.d file in [`PACKAGE_SYSUSERS_DIR`].
    /// Nothing is written; files are chowned by name. Where the base's rpm
    /// does not apply sysusers.d at install (before rpm 4.19), the first
    /// `RUN` that follows the packages applies `file`
    /// ([`base_rpm_applies_sysusers`]): the install `RUN`, or with no
    /// install line the base-check `RUN` that stands in for it. A
    /// directory made before an early `COPY` runs earlier, so it names
    /// this account as `root` when the account does not exist yet (spec
    /// § 7.2 to § 7.4).
    PackageCreates { package: String, file: String },
    /// The package that creates it on the source host does not reach the
    /// image (decision 14). Nothing is declared; paths it owns are copied
    /// root:root with a one-line comment.
    CreatorNotInImage { package: String },
    /// Nothing creates it: `sysusers/00-<name>.conf` (in a fleet a
    /// same-named user's line goes in `01-<name>.conf`). `id` is the
    /// source host's, or `None` when a fleet left the account unpinned
    /// (`AccountTally::pinned`): the file then says `-` and
    /// verify-base.sh checks nothing for it. `base_holder` is the account
    /// the scanned base gives `id` to, if any; the file then carries a
    /// FIXME naming it, and verify-base.sh fails until the user picks
    /// another id.
    Declare {
        id: Option<u32>,
        base_holder: Option<AccountName>,
    },
    /// A local account the Containerfile creates
    /// (`LocalUserDelivery::Image`): on a single host in the Users
    /// section after the packages, in a fleet in the accounts phase
    /// before them (decision 58). Files are chowned by name.
    ImageDelivered,
    /// A local account provisioning creates at `id`. Files are chowned by
    /// number, and verify-base.sh checks each id a chown uses.
    Provisioned { id: u32 },
    /// A directory-service account, never created. Files are chowned by
    /// number, generated tmpfiles lines name it by number, and
    /// verify-base.sh checks the id wherever either uses it.
    DirectoryService { id: u32 },
    /// A subject that falls back to `root` ([`FallbackCause`]). Files
    /// stay root:root with the notice row.
    Fallback { cause: FallbackCause },
}

impl AccountPlan {
    /// How a path's subject naming this account reaches the image.
    fn subject(&self, name: &AccountName) -> Subject {
        let via = name.clone();
        match self {
            Self::InBase
            | Self::PackageCreates { .. }
            | Self::Declare { .. }
            | Self::ImageDelivered => Subject::ByName(via),
            Self::CreatorNotInImage { package } => {
                Subject::Fallback(FallbackCause::CreatorNotInImage {
                    name: via,
                    package: package.clone(),
                })
            }
            Self::Provisioned { id } => Subject::ByNumber {
                id: *id,
                name: via,
                via: NumericVia::Provisioning,
            },
            Self::DirectoryService { id } => Subject::ByNumber {
                id: *id,
                name: via,
                via: NumericVia::Directory,
            },
            Self::Fallback { cause } => Subject::Fallback(cause.clone()),
        }
    }
}

/// The fields of a declared user's `u` line beyond its name and id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredUser {
    /// The group the `u` line names, declared or held by the base.
    pub primary_group: AccountName,
    /// The home directory.
    pub home: DeclaredValue,
    /// The login shell.
    pub shell: DeclaredValue,
}

/// What a declared user's `u` line writes for its home or shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclaredValue {
    /// The host's value, written on the line.
    Host(ExportPath),
    /// Nothing written, and nothing lost: a nologin shell, or a shell the
    /// users section does not record. The `systemd-sysusers` default
    /// applies.
    Default,
    /// The host's value is not a plain path, so nothing is written and
    /// the `systemd-sysusers` default applies. The audit report and the
    /// Containerfile say so.
    Refused,
}

impl DeclaredValue {
    /// The host's value of `raw`: written when it is a plain path.
    fn of(raw: &str) -> Self {
        ExportPath::parse(raw).map_or(Self::Refused, Self::Host)
    }

    /// The path the line writes, if any.
    pub fn path(&self) -> Option<&ExportPath> {
        match self {
            Self::Host(path) => Some(path),
            Self::Default | Self::Refused => None,
        }
    }
}

/// The shells `systemd-sysusers` gives a declared user with no shell
/// field: writing one adds nothing.
const NOLOGIN_SHELLS: [&str; 2] = ["/sbin/nologin", "/usr/sbin/nologin"];

/// The shell a declared user's `u` line writes for `name`: the host's,
/// from the users section, unless it is a nologin shell.
fn declared_shell(snap: &InspectionSnapshot, name: &AccountName) -> DeclaredValue {
    let user = snap
        .users_groups
        .as_ref()
        .and_then(|ug| ug.system_users.iter().find(|u| u.name == *name));
    match user {
        Some(user) if !NOLOGIN_SHELLS.contains(&user.shell.as_str()) => {
            DeclaredValue::of(&user.shell)
        }
        _ => DeclaredValue::Default,
    }
}

/// What [`Resolver::hand_added_accounts`] finds among one host's system
/// accounts.
#[derive(Debug, Default)]
struct HostSystemAccounts {
    /// The accounts declared because nothing in the image creates them.
    declared: BTreeSet<(Namespace, AccountName)>,
    /// The users that could not be declared.
    undeclared: Vec<AccountName>,
    /// The accounts a package creates.
    packaged: BTreeMap<(Namespace, AccountName), PackageAccount>,
}

/// A host system account a package creates, which the plan neither
/// declares nor compares: the package sets its id and settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PackageAccount {
    /// The host's id.
    pub(crate) id: u32,
    /// The package whose sysusers.d file declares it on the host.
    pub(crate) package: String,
    /// Whether that package reaches the image, so the image has the
    /// account at all.
    pub(crate) in_image: bool,
}

/// Whether the base image holds account `name`, so its plan is
/// [`AccountPlan::InBase`] and nothing in the export creates it: `root`,
/// or a name in the scanned base's accounts.
pub fn base_holds(snap: &InspectionSnapshot, name: &AccountName, ns: Namespace) -> bool {
    name.as_str() == ROOT_ACCOUNT
        || snap.baseline.as_ref().is_some_and(|base| match ns {
            Namespace::User => base.accounts.users.contains_key(name),
            Namespace::Group => base.accounts.groups.contains_key(name),
        })
}

/// The first steps of the account decision (spec § 7.3): `InBase` when
/// the base holds `name`; then, when a package's sysusers.d file declares
/// it, `PackageCreates` if `reaches_image` says that package is in the
/// image and `CreatorNotInImage` if not. `None` when nothing the scan can
/// see creates it. The resolver and the Containerfile's users block both
/// ask this, so the users block creates no account a package creates.
///
/// Where the base's rpm does not apply sysusers.d at install, the install
/// `RUN` must name the declaring file for the account to exist at build
/// time. A file name holding a line break or control character cannot
/// stand in a Containerfile line, so nothing the build runs creates the
/// account of an installed or base package there: `None`, and it is
/// planned like one nothing creates.
pub(crate) fn created_elsewhere(
    snap: &InspectionSnapshot,
    namespace: Namespace,
    name: &AccountName,
    reaches_image: impl FnOnce(&str) -> bool,
) -> Option<AccountPlan> {
    if base_holds(snap, name, namespace) {
        return Some(AccountPlan::InBase);
    }
    match account_creator(snap, name, namespace) {
        AccountCreator::Unknown => None,
        AccountCreator::PackageSysusers { package, file } if reaches_image(&package) => {
            let created = base_rpm_applies_sysusers(snap) || !has_line_break_or_control(&file);
            created.then_some(AccountPlan::PackageCreates { package, file })
        }
        AccountCreator::PackageSysusers { package, .. } => {
            Some(AccountPlan::CreatorNotInImage { package })
        }
    }
}

/// The rpm version from which rpm applies a package's sysusers.d files
/// when it installs the package, so the accounts exist once the package
/// is in. Older rpm (RHEL 9 ships 4.16) leaves them to `systemd-sysusers`
/// at boot, after the build that names them.
const RPM_APPLIES_SYSUSERS_FROM: &str = "4.19";
/// The package whose version [`base_rpm_applies_sysusers`] reads.
const RPM_PACKAGE: &str = "rpm";

/// Whether the base's rpm creates the accounts a package's sysusers.d
/// files declare when it installs the package: rpm
/// [`RPM_APPLIES_SYSUSERS_FROM`] or later. `false` when the base facts
/// hold no version for rpm, or there are none.
pub(crate) fn base_rpm_applies_sysusers(snap: &InspectionSnapshot) -> bool {
    snap.baseline.as_ref().is_some_and(|base| {
        base.packages.values().any(|p| {
            p.name == RPM_PACKAGE
                && rpmvercmp(&p.version, RPM_APPLIES_SYSUSERS_FROM) != std::cmp::Ordering::Less
        })
    })
}

/// Whether the scanned base image holds `package`.
pub(crate) fn base_ships_package(snap: &InspectionSnapshot, package: &str) -> bool {
    snap.baseline
        .as_ref()
        .is_some_and(|base| base.packages.values().any(|p| p.name == package))
}

/// What creates account `name` on the source host: the package that ships
/// the sysusers.d file the scan says declares it, by `rpm.file_ownership`.
/// A package that only owns files under the account's name is not
/// evidence that it creates the account.
pub fn account_creator(
    snap: &InspectionSnapshot,
    name: &AccountName,
    ns: Namespace,
) -> AccountCreator {
    let declaration = snap.ownership.as_ref().and_then(|section| match ns {
        Namespace::User => match section.users.get(name)? {
            UserLookup::Found(user) => user.declared_by.as_deref(),
            UserLookup::NotFound => None,
        },
        Namespace::Group => match section.groups.get(name)? {
            GroupLookup::Found(group) => group.declared_by.as_deref(),
            GroupLookup::NotFound => None,
        },
    });
    let Some(file) = declaration else {
        return AccountCreator::Unknown;
    };
    sysusers_creator(snap, file)
}

/// What creates base user `name`, which the base holds and the scan may
/// not have recorded under ownership: [`account_creator`], or the
/// sysusers.d file the users section says declares it.
fn base_user_creator(snap: &InspectionSnapshot, name: &AccountName) -> AccountCreator {
    match account_creator(snap, name, Namespace::User) {
        AccountCreator::Unknown => snap
            .users_groups
            .iter()
            .flat_map(|ug| &ug.system_users)
            .find(|u| &u.name == name)
            .and_then(|u| u.declared_by.as_deref())
            .map_or(AccountCreator::Unknown, |file| sysusers_creator(snap, file)),
        known => known,
    }
}

/// The package that ships sysusers.d file `file`, by `rpm.file_ownership`.
fn sysusers_creator(snap: &InspectionSnapshot, file: &str) -> AccountCreator {
    let path = format!("{PACKAGE_SYSUSERS_DIR}/{file}");
    snap.rpm
        .iter()
        .flat_map(|rpm| &rpm.file_ownership)
        .find(|entry| entry.paths.contains(&path))
        .map_or(AccountCreator::Unknown, |entry| {
            AccountCreator::PackageSysusers {
                package: entry.package_name.clone(),
                file: file.to_owned(),
            }
        })
}

/// A path the ownership block may act on. There is no symlink kind: a
/// link is never an operand of `chown` or `chmod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannedKind {
    File,
    Directory,
}

/// The setuid, setgid and sticky bits of a mode, and nothing else.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpecialBits(u16);

impl SpecialBits {
    /// The special bits of `mode`.
    pub fn of(mode: Mode) -> Self {
        Self(mode.bits() & (SETUID | SETGID | STICKY))
    }

    /// The bits, within `0o7000`.
    pub fn bits(self) -> u16 {
        self.0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn setuid(self) -> bool {
        self.0 & SETUID != 0
    }

    pub fn setgid(self) -> bool {
        self.0 & SETGID != 0
    }

    pub fn sticky(self) -> bool {
        self.0 & STICKY != 0
    }

    fn without(self, bits: u16) -> Self {
        Self(self.0 & !bits)
    }
}

/// Why a special bit the host had does not reach the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialDrop {
    /// The owner or group falls back (for setgid on a directory, the
    /// group).
    SubjectFallback,
    /// The file's image mode is group- or world-writable.
    Writable,
}

/// What the notice says about one planned path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathNote {
    /// This subject falls back to `root`.
    Fallback {
        namespace: Namespace,
        cause: FallbackCause,
    },
    /// The scan's clamp narrowed the host mode.
    Clamped { host: Mode, reason: ClampReason },
    /// A world-writable mode outside `/etc`, carried.
    WorldWritable,
    /// Special bits the host had that the image does not get.
    SpecialDropped { bits: SpecialBits, why: SpecialDrop },
    /// A setuid or setgid file kept under a numeric owner or group: the
    /// stern warning row, and an audit listing.
    NumericSpecial { via: NumericVia },
}

/// A path the ownership block may act on, with what the image gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPath {
    pub path: ExportPath,
    pub kind: PlannedKind,
    pub owner: Subject,
    pub group: Subject,
    /// Permission bits for the image. Never wider than the host's.
    pub mode: Mode,
    /// Special bits restored after `chown`.
    pub special: SpecialBits,
    /// The clamp, a carried world-writable mode, a dropped special bit, a
    /// fallback: what the notice says about this path.
    pub notes: Vec<PathNote>,
    /// The scan's record the notice quotes: `Recorded`, `Unknown`, or
    /// `None` when the scan recorded nothing for the path.
    pub host: Option<Ownership>,
}

impl PlannedPath {
    /// The full mode the image ends with: permission and special bits.
    pub fn image_mode(&self) -> Mode {
        mode_of(self.mode.bits() | self.special.bits())
    }

    /// Whether the ownership block writes this path's [`image_mode`]
    /// with `chmod`: a file whose mode the staged tree cannot carry, a
    /// special bit (restored after `chown`, which clears setuid and
    /// setgid) or no owner read bit (staged with `u+r` so a rootless
    /// build can read it). Never a directory: the staged tree carries its
    /// mode, setgid and sticky included, and a directory command sets it
    /// where an earlier layer holds the directory first (§ 7.4). The
    /// block renders a `chmod` for exactly these paths, and
    /// [`OwnershipPlan::staged_file_modes`] widens a staged mode only for
    /// them, so the two cannot disagree.
    ///
    /// [`image_mode`]: Self::image_mode
    pub fn chmod_restores(&self) -> bool {
        match self.kind {
            PlannedKind::Directory => false,
            PlannedKind::File => !self.special.is_empty() || self.mode.bits() & OWNER_READ == 0,
        }
    }

    /// A regular file the image gets setuid or setgid on.
    pub fn is_special_file(&self) -> bool {
        self.kind == PlannedKind::File && (self.special.setuid() || self.special.setgid())
    }

    /// The mode the file is staged with: its permission bits, with `u+r`
    /// only when [`chmod_restores`](Self::chmod_restores) holds. A special
    /// bit is never staged.
    fn staged_mode(&self) -> Mode {
        let bits = self.mode.bits() & PERMISSION_BITS;
        if self.chmod_restores() {
            mode_of(bits | OWNER_READ)
        } else {
            mode_of(bits)
        }
    }
}

/// One account namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Namespace {
    User,
    Group,
}

/// Whether a `/var` line provisions its directory or only proposes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarLineKind {
    /// The export provisions the directory: an active `d` line. Its
    /// accounts are planned, checked and reported like any subject's.
    Provision,
    /// The export cannot tell whether the base creates the directory
    /// (`Unresolved`): a commented `#d` line the operator may uncomment.
    /// Its subjects resolve by the same rules, but it plans no account,
    /// no check and no row, because nothing in the build acts on it.
    Advisory,
}

/// The owner, group and mode of one `migrated-var.conf` line, for a
/// `/var` directory the export provisions or proposes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarLine {
    /// The directory as the scan recorded it; the renderer proves it.
    pub path: String,
    pub kind: VarLineKind,
    /// The line's mode, special bits included.
    pub mode: Mode,
    pub owner: Subject,
    pub group: Subject,
    /// The scan could not read the directory: the line's mode, user and
    /// group apply only when it creates the directory.
    pub create_only: bool,
    /// The scan's record the notice quotes.
    pub host: Ownership,
}

/// A notice row that is not one planned path's note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeRow {
    /// A provisioned local user a carried path or line names by number:
    /// the required-accounts list, with the primary group the user's
    /// kickstart and blueprint lines give it, whatever group the carried
    /// file names.
    ProvisioningUser {
        name: AccountName,
        uid: u32,
        /// The user's primary group as the host recorded it; `None` when
        /// the users section has no valid name for it.
        primary_group: Option<AccountName>,
        /// The gid both lines write; `None` when they write none.
        gid: Option<u32>,
    },
    /// A provisioned local group a carried path or line names by number.
    ProvisioningGroup { name: AccountName, gid: u32 },
    /// A directory account placed by number, served by the directory.
    DirectoryAccount {
        namespace: Namespace,
        name: AccountName,
        id: u32,
    },
    /// An account the users section would create, which the ownership
    /// records as a directory account (convergence spec § 6.10, decision
    /// 16): a fleet host had it locally, or the section lists it. Neither
    /// provisioning nor the users block creates it.
    DirectoryNotCreated {
        namespace: Namespace,
        name: AccountName,
    },
    /// A local account neither provisioning nor the users block delivers.
    NotDelivered {
        namespace: Namespace,
        name: AccountName,
        why: DeliveryGap,
    },
    /// A system user the export cannot declare.
    Uncreatable { name: AccountName, why: Uncreatable },
    /// A carried tmpfiles.d line names an account that falls back.
    TmpfilesFallback {
        file: Destination,
        /// The line's place among the fragment's lines that name an
        /// account, in [`TmpfilesLine::from_content`] order, which the
        /// scan's recorded `tmpfiles_accounts` lines keep: with `file`,
        /// the line's identity, since two lines can act on one path.
        line: usize,
        /// The path the line acts on.
        path: String,
        namespace: Namespace,
        name: AccountName,
        cause: FallbackCause,
    },
    /// A carried tmpfiles.d line names, in its user or group field, a
    /// name the export may not write: the image cannot be given it.
    TmpfilesRefusedName {
        file: Destination,
        /// The line's place, as in [`NoticeRow::TmpfilesFallback`].
        line: usize,
        /// The path the line acts on.
        path: String,
        namespace: Namespace,
        /// The field as the fragment wrote it.
        host_name: String,
    },
    /// A carried tmpfiles.d line names a directory account: carried as
    /// written, and skipped at boot if the directory is not reachable.
    TmpfilesDirectoryAccount {
        file: Destination,
        /// The path the line acts on.
        path: String,
        namespace: Namespace,
        name: AccountName,
    },
    /// A `/var` line subject that falls back.
    VarFallback {
        path: String,
        namespace: Namespace,
        cause: FallbackCause,
    },
    /// A planned directory a deployed host does not get at the plan's
    /// owner and mode: bootc keeps a directory's metadata from the first
    /// image layer that holds it (§ 5.3), and here the directory command
    /// in that layer cannot name an account yet, or the plan cannot tell
    /// whether that layer already matches. The image is still right: the
    /// ownership block sets it.
    FirstLayerDirectory {
        path: ExportPath,
        cause: FirstLayerCause,
    },
    /// A carried directory the scan recorded, or one the base holds at
    /// other metadata than the source host: the instruction that writes it
    /// first (§ 7.4). The audit lists each, with what the Containerfile
    /// does for it in that layer.
    DirectoryFirstWriter {
        path: ExportPath,
        writer: FirstWriter,
    },
    /// A carried path the export may not write into a build instruction:
    /// no `chown` or `chmod` names it, and it is staged at `mode`.
    RefusedPath {
        path: Destination,
        kind: PlannedKind,
        mode: Mode,
        /// The scan's record the notice quotes, as [`PlannedPath::host`].
        host: Option<Ownership>,
    },
}

/// Why a deployed host may not get a planned directory's owner and mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirstLayerCause {
    /// A directory command that first holds the directory runs before the
    /// account exists, so it writes `root` for the subject: the users block
    /// creates this local account after the packages with no fixed id
    /// (`package` is `None`; never in a fleet's accounts phase, which
    /// creates it first), or the command runs before an early `COPY` and
    /// `package` creates it later: the build installs that package, or
    /// the base's rpm does not apply sysusers.d and the build applies the
    /// package's file after the packages (§ 7.11).
    LateAccount {
        namespace: Namespace,
        name: AccountName,
        package: Option<String>,
    },
    /// A package the build installs ships the directory, and the scan has
    /// no `rpm -Va` to compare the host's owner and mode with the
    /// package's, so they are taken to match and nothing corrects it.
    NotCompared { package: String },
    /// As [`NotCompared`](Self::NotCompared), for a directory a `COPY`
    /// before the packages, or the `RUN` that makes it for one, holds
    /// first: a deployed host keeps that layer's owner and mode, and the
    /// image may show the package's.
    EarlyCopyNotCompared { package: String },
}

impl FirstLayerCause {
    /// Whether the cause settles that a deployed host differs from the
    /// image, rather than depending on what was not compared.
    pub fn is_certain(&self) -> bool {
        !matches!(
            self,
            Self::NotCompared { .. } | Self::EarlyCopyNotCompared { .. }
        )
    }
}

/// An owner or group field of a directory command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockAccount {
    /// Id 0: written as `root`, so a directory made under a setgid parent
    /// does not keep the parent's group.
    Root,
    /// The account exists when the command runs: the base, a sysusers
    /// declaration, a package or a fleet's accounts phase made it.
    Name(AccountName),
    /// A provisioned or directory account, or a local account the users
    /// block creates later at this id.
    Number(u32),
}

impl std::fmt::Display for BlockAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Root => f.write_str("root"),
            Self::Name(name) => f.write_str(name.as_str()),
            Self::Number(id) => write!(f, "{id}"),
        }
    }
}

/// A directory's owner, group and mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata {
    pub owner: AccountRef,
    pub group: AccountRef,
    /// The full mode, special bits included.
    pub mode: Mode,
}

impl Metadata {
    /// Whether this is `root:root 0755`, what every first writer but a
    /// package gives a directory it creates.
    fn is_root_default(&self) -> bool {
        self.owner.id() == 0 && self.group.id() == 0 && self.mode.bits() == ROOT_DIRECTORY_MODE
    }

    /// Whether `other`, the base's metadata as the container shows it,
    /// has the same owner, group and mode as this, the source host's.
    /// Owner and group compare by name, as § 7.4 resolves an `InBase`
    /// directory's subjects ([`same_account`]).
    fn same_as(&self, other: &Metadata) -> bool {
        same_account(&self.owner, &other.owner)
            && same_account(&self.group, &other.group)
            && self.mode == other.mode
    }
}

/// Whether a source host's account and a base's are the same account: by
/// name when both sides have one, so the same `sssd` group at another gid
/// matches, and by number when either side has no name.
pub(crate) fn same_account(host: &AccountRef, base: &AccountRef) -> bool {
    match (host.host_name(), base.host_name()) {
        (Some(host), Some(base)) => host == base,
        _ => host.id() == base.id(),
    }
}

/// What the Containerfile writes for one carried directory (§ 7.4). Every
/// layer that holds the directory carries `final_metadata`: the first
/// through `first_layer`, an installed package's through its correction,
/// a directory `COPY` through the staged mode, and the last through the
/// Ownership section after the `COPY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryPlan {
    pub final_metadata: Metadata,
    pub first_layer: FirstLayer,
}

/// The instruction that first holds a carried directory, and what the
/// Containerfile writes for it there. "Needs making": `final_metadata` is
/// not `root:root 0755`, or an ancestor's `final_metadata` has setgid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirstLayer {
    /// A package the build installs creates it with `final_metadata`, or
    /// nothing in the image creates it and it does not need making: every
    /// other first writer gives it `root:root 0755`.
    AlreadyRight,
    /// A `COPY` before the packages creates it, and it needs making:
    /// `install -d` at `final_metadata` in a `RUN` before that `COPY`,
    /// parents first. `package_differs` names a package the build installs
    /// that ships it with other metadata (`rpm -V` flags `U`, `G` or `M`);
    /// the install `RUN` then also gets the correction `FixAfterInstall`
    /// writes.
    MakeBeforeEarlyCopy { package_differs: Option<String> },
    /// A package the build installs creates it with other metadata:
    /// `chown` to both subjects, then a five-digit `chmod`, in the install
    /// `RUN`.
    FixAfterInstall { package: String },
    /// Nothing in the base or the install set certainly creates it, and it
    /// needs making, or only some hosts' version of an installed package
    /// ships it and `rpm -V` flags its metadata: `install -d` at
    /// `final_metadata` in the install `RUN`, after any parent that needs
    /// the same.
    MakeAfterInstall,
    /// The base holds it, and no line can change its first layer on an
    /// ostree host. `final_metadata` is the base's as the container shows
    /// it; `host_differs` is the source host's when that differs.
    InBase { host_differs: Option<Metadata> },
}

/// The instruction that writes a carried directory first, in build order
/// (§ 7.4): what the audit names for each directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirstWriter {
    /// The base image holds it.
    Base,
    /// A `COPY` before the packages writes it: the repository or key
    /// `COPY`, or the `RUN` that makes the directory for it.
    EarlyCopy,
    /// A package the build installs ships it.
    Package { package: String },
    /// Nothing in the base or the install set creates it: the install
    /// `RUN`'s `install -d`, or the `COPY` that carries it.
    Build,
}

/// What the Containerfile writes for one carried file, after the `COPY`
/// (§ 7.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLine {
    /// `chown -h` when the owner or group is not root. A
    /// `CreatorNotInImage` owner stays root, with one comment line.
    pub chown: Option<(Subject, Subject)>,
    /// `chmod` to the image mode when [`PlannedPath::chmod_restores`]
    /// holds, as before: a special bit (never staged, and `chown` clears
    /// it) or no owner read bit (staged with `u+r` so a rootless build can
    /// read it). After the `chown`.
    pub chmod: Option<Mode>,
}

/// The owner and group a directory command writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSubjects {
    pub owner: BlockAccount,
    pub group: BlockAccount,
}

/// What the install `RUN` does for a directory, after `verify-base.sh`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallStep {
    /// `install -d` at the subjects and mode.
    Make(CommandSubjects),
    /// `chown` to the subjects, then `chmod` to the mode.
    Fix(CommandSubjects),
}

/// The directory commands for one carried directory, from its
/// [`DirectoryPlan`]: the subjects each command writes, which follow
/// [`BlockAccount`]'s rules for the point the command runs at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryCommands {
    pub path: ExportPath,
    /// `final_metadata`'s mode, special bits included.
    pub mode: Mode,
    /// `install -d` in the `RUN` before the first early `COPY`.
    pub before_early_copy: Option<CommandSubjects>,
    /// The install `RUN`'s command, after `verify-base.sh`.
    pub in_install: Option<InstallStep>,
}

/// The one ownership plan of a render.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnershipPlan {
    /// Every file and directory the ownership block may act on, by path.
    pub paths: Vec<PlannedPath>,
    /// One entry per account a carried path or a carried tmpfiles.d line
    /// names, `root` aside ([`OwnershipPlan::accounts`]).
    pub(crate) accounts: BTreeMap<(Namespace, AccountName), AccountPlan>,
    /// The `u` line fields of each user planned [`AccountPlan::Declare`].
    pub(crate) declared_users: BTreeMap<AccountName, DeclaredUser>,
    /// The declared accounts no carried path or tmpfiles.d line names: a
    /// single host's system accounts nothing in the image creates
    /// ([`OwnershipPlan::hand_added`]).
    pub(crate) hand_added: BTreeSet<(Namespace, AccountName)>,
    /// The host's system users nothing creates that cannot be declared,
    /// because their primary group cannot exist first.
    pub(crate) undeclared: Vec<AccountName>,
    /// A single host's system accounts a package creates
    /// ([`OwnershipPlan::package_accounts`]).
    pub(crate) package_accounts: BTreeMap<(Namespace, AccountName), PackageAccount>,
    /// One host's plan or a fleet's.
    pub(crate) scope: SnapshotScope,
    /// Mode, owner and group for each `migrated-var.conf` line, active
    /// and advisory.
    pub var_lines: Vec<VarLine>,
    /// Every carried directory's plan, by image path.
    pub(crate) directories: BTreeMap<Destination, DirectoryPlan>,
    /// The directory commands each planned directory needs, by image path,
    /// in path order so a parent comes before its children.
    pub(crate) directory_commands: BTreeMap<Destination, DirectoryCommands>,
    /// What the ownership block writes for each planned file, by image
    /// path.
    pub(crate) files: BTreeMap<Destination, FileLine>,
    /// Rows not tied to one planned path; a planned path's own rows are
    /// its `notes`.
    pub rows: Vec<NoticeRow>,
    /// Paths with a POSIX ACL, which no export carries, and where the
    /// check could not run: the scan's whole finding, not only carried
    /// paths (spec § 4.6).
    pub acl: Detection,
    /// Paths with a file capability, as [`acl`](Self::acl).
    pub capabilities: Detection,
    /// Set when local user delivery is `Image` and the section lists
    /// local users: the users block puts them in the image.
    pub image_users: Option<ImageUsers>,
}

/// How the notice and its counts name one detection.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DetectionKind {
    /// What a path found is called, and the check's name.
    pub found: &'static str,
    /// The tool the scan ran.
    pub tool: &'static str,
    /// What was not checked where the tool is not installed.
    pub unchecked: &'static str,
}

impl DetectionKind {
    pub const ACL: Self = Self {
        found: "ACL",
        tool: ACL_TOOL,
        unchecked: "ACLs",
    };
    pub const CAPABILITY: Self = Self {
        found: "file capability",
        tool: CAPABILITY_TOOL,
        unchecked: "capabilities",
    };
}

/// The hosts where `tool` is not installed, each once in gap order:
/// `None` stands for the one host of a single-host scan.
pub(crate) fn missing_tool_hosts<'a>(detection: &'a Detection, tool: &str) -> Vec<Option<&'a str>> {
    let mut hosts = Vec::new();
    for gap in detection.gaps.iter().filter(|g| g.is_not_installed(tool)) {
        let host = gap.host.as_deref();
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

/// Local users the users block writes into the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageUsers {
    /// A password hash kept with `preserve` is in an image layer.
    pub preserved_hash: bool,
}

/// The mode a file withheld under a base link is staged with under
/// `base-links/`: the permission bits the scan recorded for `source`,
/// narrowed by its clamp, or [`UNKNOWN_FILE_MODE`] when nothing usable
/// was recorded. No special bit is staged. The file is not in the image,
/// so it is not in the include set and
/// [`OwnershipPlan::staged_file_modes`] has no entry for it; this keeps
/// its mode for the `COPY` a user writes (containerfile simplification
/// spec § 7.5).
pub(crate) fn withheld_file_mode(snap: &InspectionSnapshot, source: &str) -> Mode {
    let record = Destination::new(source)
        .ok()
        .and_then(|source| snap.ownership.as_ref()?.paths.get(&source));
    let bits = match record {
        Some(PathRecord::File {
            host: Ownership::Recorded { mode, .. },
            clamp,
        }) => clamp.map_or(*mode, |c| c.mode).bits(),
        _ => UNKNOWN_FILE_MODE,
    };
    mode_of(bits & PERMISSION_BITS)
}

/// `bits` as a [`Mode`]. Every caller passes bits already masked to
/// `0o7777`.
fn mode_of(bits: u16) -> Mode {
    Mode::new(bits).expect("mode bits are masked to 0o7777")
}

/// Where one included path's ownership comes from.
enum Carried<'a> {
    /// A content write: the image holds a regular file there.
    Content(Option<&'a PathRecord>),
    /// An unmanaged item that is not a link.
    Unmanaged(Option<&'a PathRecord>),
    /// A `Directory` record above an included path.
    Ancestor(&'a Ownership, Option<ModeClamp>),
}

/// The resolver's inputs and what it has decided so far.
struct Resolver<'a> {
    snap: &'a InspectionSnapshot,
    section: Option<&'a OwnershipSection>,
    delivery: ProvisioningDelivery<'a>,
    users_block: ContainerfileUserPlan,
    image: bool,
    scope: SnapshotScope,
    /// Every user the users section lists.
    local_users: BTreeSet<&'a str>,
    /// Every custom group the section lists, and every listed user's own
    /// same-named primary group.
    local_groups: BTreeSet<&'a str>,
    uploads: &'a VerifiedUploads,
    /// The packages the export installs, by name, read only when an
    /// account's creator is a package: reading it parses the repo files.
    install: OnceCell<HashSet<&'a str>>,
    accounts: BTreeMap<(Namespace, AccountName), AccountPlan>,
    declared_users: BTreeMap<AccountName, DeclaredUser>,
    rows: Vec<NoticeRow>,
}

/// Everything resolving a subject may add to the plan, saved so an
/// advisory line can resolve its subjects and leave no trace.
struct Decisions {
    accounts: BTreeMap<(Namespace, AccountName), AccountPlan>,
    declared_users: BTreeMap<AccountName, DeclaredUser>,
    rows: Vec<NoticeRow>,
}

impl OwnershipPlan {
    /// Resolve the render's include set into the plan. `uploads` are the
    /// uploads the export proved, which decide what installs from one
    /// ([`effective_var_backing`]); the scan and the fleet merge pass an
    /// empty map.
    pub fn from_snapshot(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Self {
        let mut resolver = Resolver::new(snap, uploads);
        let mut plan = Self::default();

        let set = include_set(snap, resolver.section);
        let carried: BTreeSet<Destination> = set.keys().cloned().collect();
        for (dest, carried) in set {
            if let Some(path) = resolver.plan_path(&dest, carried) {
                plan.paths.push(path);
            }
        }
        resolver.tmpfiles_accounts(snap, &carried);
        let host_accounts = resolver.hand_added_accounts(snap);
        plan.hand_added = host_accounts.declared;
        plan.undeclared = host_accounts.undeclared;
        plan.package_accounts = host_accounts.packaged;
        plan.var_lines = resolver.var_lines(snap, uploads);
        (plan.directories, plan.directory_commands) = resolver.directory_plans(snap, &plan.paths);
        plan.files = file_lines(&plan.paths);

        plan.accounts = resolver.accounts;
        plan.declared_users = resolver.declared_users;
        plan.scope = resolver.scope;
        plan.rows = resolver.rows;
        if let Some(section) = resolver.section {
            plan.acl = section.acl.clone();
            plan.capabilities = section.capabilities.clone();
        }
        let has_local_users = snap
            .users_groups
            .as_ref()
            .is_some_and(|ug| !ug.users.is_empty());
        plan.image_users = (resolver.image && has_local_users).then(|| ImageUsers {
            preserved_hash: resolver.users_block.writes_preserved_hash(),
        });
        plan
    }

    /// What the export does about each account a carried path or a
    /// carried tmpfiles.d line names, `root` aside, by namespace and name.
    pub fn accounts(&self) -> &BTreeMap<(Namespace, AccountName), AccountPlan> {
        &self.accounts
    }

    /// The sysusers.d files, in [`PACKAGE_SYSUSERS_DIR`], that declare an
    /// account [`AccountPlan::PackageCreates`] plans, sorted, each once.
    pub fn package_sysusers_files(&self) -> BTreeSet<&str> {
        self.accounts
            .values()
            .filter_map(|account| match account {
                AccountPlan::PackageCreates { file, .. } => Some(file.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Every carried directory's plan, by image path.
    pub fn directories(&self) -> &BTreeMap<Destination, DirectoryPlan> {
        &self.directories
    }

    /// The directory commands, by image path, parents first.
    pub fn directory_commands(&self) -> &BTreeMap<Destination, DirectoryCommands> {
        &self.directory_commands
    }

    /// What the ownership block writes for each planned file, by image
    /// path.
    pub fn files(&self) -> &BTreeMap<Destination, FileLine> {
        &self.files
    }

    /// The directories the ownership block gives their owner back after
    /// the last `COPY` (§ 7.4), parents first, each with the owner and
    /// group it writes: every carried directory whose final owner or group
    /// is not root. A `COPY` writes each directory it carries `root:root`,
    /// one a directory command set earlier included, so a directory the
    /// install `RUN` already set still gets its `chown` here; the staged
    /// tree carries the mode. A base-held directory gets the base's owner
    /// and group, never the source host's, which no later layer can give
    /// it on a deployed host.
    pub fn directory_chowns(&self) -> Vec<(ExportPath, CommandSubjects)> {
        let planned: BTreeMap<&str, &PlannedPath> = self
            .paths
            .iter()
            .filter(|p| p.kind == PlannedKind::Directory)
            .map(|p| (p.path.as_str(), p))
            .collect();
        self.directories
            .iter()
            .filter_map(|(dest, plan)| {
                let planned = planned.get(dest.as_str());
                let subjects = match (&plan.first_layer, planned) {
                    (FirstLayer::InBase { .. }, _) => CommandSubjects {
                        owner: base_account(&plan.final_metadata.owner),
                        group: base_account(&plan.final_metadata.group),
                    },
                    (_, Some(p)) => CommandSubjects {
                        owner: p.owner.command_account(),
                        group: p.group.command_account(),
                    },
                    // Unrecorded and not in the base: `root:root 0755`.
                    (_, None) => return None,
                };
                if subjects.owner == BlockAccount::Root && subjects.group == BlockAccount::Root {
                    return None;
                }
                let path = match planned {
                    Some(p) => p.path.clone(),
                    None => ExportPath::parse(dest.as_str()).ok()?,
                };
                Some((path, subjects))
            })
            .collect()
    }

    /// Whether this is one host's plan or a fleet's.
    pub fn scope(&self) -> SnapshotScope {
        self.scope
    }

    /// The `u` line fields of a user planned [`AccountPlan::Declare`].
    pub fn declared_user(&self, name: &AccountName) -> Option<&DeclaredUser> {
        self.declared_users.get(name)
    }

    /// Whether the account is declared only because the host has it and
    /// nothing in the image creates it: no carried path names it.
    pub fn hand_added(&self, namespace: Namespace, name: &AccountName) -> bool {
        self.hand_added.contains(&(namespace, name.clone()))
    }

    /// The host's system users nothing creates and the plan cannot
    /// declare, since their primary group cannot exist before them.
    pub fn undeclared(&self) -> &[AccountName] {
        &self.undeclared
    }

    /// The host's system accounts a package creates, whose host values
    /// the export does not compare: the image takes the package's.
    pub(crate) fn package_accounts(&self) -> &BTreeMap<(Namespace, AccountName), PackageAccount> {
        &self.package_accounts
    }

    /// The mode each carried file is staged with, by image path: every
    /// planned file ([`PlannedPath::staged_mode`]), and every refused one
    /// at its exact mode, since no `chmod` can name it to restore one a
    /// staged `u+r` widened (rule 1). A staged file with no entry is
    /// generated content.
    pub fn staged_file_modes(&self) -> BTreeMap<&str, Mode> {
        let planned = self
            .paths
            .iter()
            .filter(|p| p.kind == PlannedKind::File)
            .map(|p| (p.path.as_str(), p.staged_mode()));
        let refused = self.rows.iter().filter_map(|row| match row {
            NoticeRow::RefusedPath {
                path,
                kind: PlannedKind::File,
                mode,
                ..
            } => Some((path.as_str(), mode_of(mode.bits() & PERMISSION_BITS))),
            _ => None,
        });
        planned.chain(refused).collect()
    }

    /// The mode each carried directory is staged with, by image path:
    /// a directory with a [`DirectoryPlan`] at its final mode, setgid and
    /// sticky included, with no widening, which for a directory the base
    /// holds is the base's (§ 11.1), whether or not the scan recorded it;
    /// another planned one at its image mode; and a refused one at its
    /// resolved mode, which the staged copy is the only carrier of since
    /// no `chmod` can name it. A staged directory with no entry is `0755`,
    /// which is what the host had for a carried directory the scan did not
    /// record.
    pub fn staged_directory_modes(&self) -> BTreeMap<&str, Mode> {
        let planned = self
            .paths
            .iter()
            .filter(|p| p.kind == PlannedKind::Directory)
            .map(|p| (p.path.as_str(), p.image_mode()));
        let plans = self
            .directories
            .iter()
            .map(|(dest, plan)| (dest.as_str(), plan.final_metadata.mode));
        let refused = self.rows.iter().filter_map(|row| match row {
            NoticeRow::RefusedPath {
                path,
                kind: PlannedKind::Directory,
                mode,
                ..
            } => Some((path.as_str(), *mode)),
            _ => None,
        });
        planned.chain(plans).chain(refused).collect()
    }

    /// The export's ownership notice, built from this plan: one
    /// [`ExportWarning::notice`] counting each kind of fact the notice
    /// reports (§ 5.8), in that section's order, pointing at the audit
    /// report that lists them, or `None` when the plan reports nothing.
    /// Counts only, so no host text reaches it. The refine download sends
    /// it in `x-export-warnings` and `inspectah scan` prints it on stderr.
    pub fn export_notice(&self) -> Option<ExportWarning> {
        let clauses = self.notice_clauses();
        (!clauses.is_empty()).then(|| {
            ExportWarning::notice(format!(
                "Carried file ownership: {}. See {AUDIT_REPORT}.",
                clauses.join("; ")
            ))
        })
    }

    /// The Containerfile's one comment line with the notice's counts,
    /// pointing at the audit report; `None` when the plan reports
    /// nothing. Counts only, so no host text reaches the Containerfile.
    pub fn containerfile_counts_line(&self) -> Option<String> {
        let clauses = self.notice_clauses();
        (!clauses.is_empty()).then(|| {
            format!(
                "# Carried file ownership: {}; {AUDIT_REPORT} lists each.",
                clauses.join("; ")
            )
        })
    }

    /// One count per kind of fact the notice reports, in § 5.8's order,
    /// leaving out the kinds with none.
    fn notice_clauses(&self) -> Vec<String> {
        let notes = |pick: fn(&PathNote) -> bool| {
            self.paths
                .iter()
                .filter(|p| p.notes.iter().any(pick))
                .count()
        };
        let rows = |pick: fn(&NoticeRow) -> bool| self.rows.iter().filter(|r| pick(r)).count();
        let var_fallbacks: BTreeSet<&str> = self
            .rows
            .iter()
            .filter_map(|r| match r {
                NoticeRow::VarFallback { path, .. } => Some(path.as_str()),
                _ => None,
            })
            .collect();
        // A tmpfiles.d line naming a missing user and a missing group is
        // two rows and one line, by its fragment and its place there.
        let tmpfiles_fallbacks: BTreeSet<(&str, usize)> = self
            .rows
            .iter()
            .filter_map(|r| match r {
                NoticeRow::TmpfilesFallback { file, line, .. } => Some((file.as_str(), *line)),
                _ => None,
            })
            .collect();
        // A directory account a carried path and a tmpfiles.d line both
        // name is one account, whichever rows name it.
        let directory_accounts: BTreeSet<(Namespace, &str)> = self
            .rows
            .iter()
            .filter_map(|r| match r {
                NoticeRow::DirectoryAccount {
                    namespace, name, ..
                }
                | NoticeRow::TmpfilesDirectoryAccount {
                    namespace, name, ..
                } => Some((*namespace, name.as_str())),
                _ => None,
            })
            .collect();
        let first_layer = |certain: bool| {
            self.rows
                .iter()
                .filter_map(|r| match r {
                    NoticeRow::FirstLayerDirectory { path, cause }
                        if cause.is_certain() == certain =>
                    {
                        Some(path.as_str())
                    }
                    _ => None,
                })
                .collect::<BTreeSet<&str>>()
                .len()
        };
        let special_carried = self.paths.iter().filter(|p| p.is_special_file()).count();
        let detection_gaps = [
            (&self.acl, DetectionKind::ACL),
            (&self.capabilities, DetectionKind::CAPABILITY),
        ]
        .into_iter()
        .map(|(d, kind)| {
            d.gaps
                .iter()
                .filter(|g| !g.is_not_installed(kind.tool))
                .count()
        })
        .sum::<usize>();

        let counts = [
            (
                notes(|n| matches!(n, PathNote::Fallback { .. })) + var_fallbacks.len(),
                "path falling back to root for an owner or group",
                "paths falling back to root for an owner or group",
            ),
            (
                tmpfiles_fallbacks.len(),
                "tmpfiles.d line naming an account that falls back to root",
                "tmpfiles.d lines naming an account that falls back to root",
            ),
            (
                // Only those a carried path names: an account declared
                // because the host has it owns nothing carried.
                self.accounts
                    .iter()
                    .filter(|(key, p)| {
                        matches!(p, AccountPlan::Declare { .. }) && !self.hand_added.contains(key)
                    })
                    .count(),
                "account declared in sysusers/ because nothing creates it",
                "accounts declared in sysusers/ because nothing creates them",
            ),
            (
                self.count_accounts(|p| matches!(p, AccountPlan::CreatorNotInImage { .. })),
                "account whose package this image does not install",
                "accounts whose packages this image does not install",
            ),
            (
                rows(|r| {
                    matches!(
                        r,
                        NoticeRow::ProvisioningUser { .. } | NoticeRow::ProvisioningGroup { .. }
                    )
                }),
                "account provisioning must create at the source host's id",
                "accounts provisioning must create at the source host's ids",
            ),
            (
                directory_accounts.len(),
                "directory account placed by number",
                "directory accounts placed by number",
            ),
            (
                rows(|r| matches!(r, NoticeRow::DirectoryNotCreated { .. })),
                "directory account never created as a local account",
                "directory accounts never created as local accounts",
            ),
            (
                rows(|r| matches!(r, NoticeRow::NotDelivered { .. })),
                "local account neither provisioning nor the image delivers",
                "local accounts neither provisioning nor the image delivers",
            ),
            (
                rows(|r| matches!(r, NoticeRow::Uncreatable { .. })),
                "system user the build cannot declare",
                "system users the build cannot declare",
            ),
            (
                special_carried,
                "setuid or setgid file carried",
                "setuid or setgid files carried",
            ),
            (
                notes(|n| matches!(n, PathNote::NumericSpecial { .. })),
                "setuid or setgid file owned by number",
                "setuid or setgid files owned by number",
            ),
            (
                notes(|n| matches!(n, PathNote::SpecialDropped { .. })),
                "path losing setuid, setgid or sticky bits",
                "paths losing setuid, setgid or sticky bits",
            ),
            (
                notes(|n| matches!(n, PathNote::Clamped { .. })),
                "world-writable path narrowed under /etc",
                "world-writable paths narrowed under /etc",
            ),
            (
                notes(|n| matches!(n, PathNote::WorldWritable)),
                "world-writable path carried",
                "world-writable paths carried",
            ),
            (
                first_layer(true),
                "directory a deployed host does not get at the image's owner and mode",
                "directories a deployed host does not get at the image's owner and mode",
            ),
            (
                first_layer(false),
                "directory whose owner and mode were not compared with the package that ships it",
                "directories whose owner and mode were not compared with the packages that ship them",
            ),
            (
                rows(|r| matches!(r, NoticeRow::RefusedPath { .. })),
                "path kept root:root because no chown or chmod can name it",
                "paths kept root:root because no chown or chmod can name them",
            ),
            (
                rows(|r| matches!(r, NoticeRow::TmpfilesRefusedName { .. })),
                "tmpfiles.d account name the export cannot write",
                "tmpfiles.d account names the export cannot write",
            ),
            (
                self.acl.paths.len(),
                "path with an ACL not carried",
                "paths with an ACL not carried",
            ),
            (
                self.capabilities.paths.len(),
                "path with a file capability not carried",
                "paths with a file capability not carried",
            ),
            (
                detection_gaps,
                "root where the ACL or capability check could not run",
                "roots where the ACL or capability check could not run",
            ),
        ];
        let mut clauses: Vec<String> = counts
            .into_iter()
            .filter(|(n, ..)| *n > 0)
            .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
            .collect();
        for (detection, kind) in [
            (&self.acl, DetectionKind::ACL),
            (&self.capabilities, DetectionKind::CAPABILITY),
        ] {
            let hosts = missing_tool_hosts(detection, kind.tool);
            match hosts.as_slice() {
                [] => {}
                [None] => clauses.push(format!(
                    "{} is not installed, so {} were not checked",
                    kind.tool, kind.unchecked
                )),
                _ => clauses.push(format!(
                    "{} is not installed on {} {}, so {} were not checked there",
                    kind.tool,
                    hosts.len(),
                    if hosts.len() == 1 { "host" } else { "hosts" },
                    kind.unchecked
                )),
            }
        }
        if let Some(users) = self.image_users {
            clauses.push("local users in the image, not recommended for production".into());
            if users.preserved_hash {
                clauses.push("password hashes in an image layer".into());
            }
        }
        clauses
    }

    /// How many accounts `pick` holds for.
    fn count_accounts(&self, pick: fn(&AccountPlan) -> bool) -> usize {
        self.accounts.values().filter(|p| pick(p)).count()
    }
}

/// The directory accounts some path would have created (convergence spec
/// § 6.10, decision 16), in namespace and name order: each one a fleet
/// host resolved from its local files, and each one the users section
/// lists as a user, a group, or a listed user's primary or supplementary
/// group. Neither provisioning nor the users block creates any of them.
fn directory_not_created(snap: &InspectionSnapshot) -> BTreeSet<(Namespace, AccountName)> {
    let mut out = BTreeSet::new();
    let Some(section) = &snap.ownership else {
        return out;
    };
    let users: BTreeSet<&AccountName> = section.directory_users().collect();
    let groups: BTreeSet<&AccountName> = section.directory_groups().collect();
    for (namespace, names, tallies) in [
        (Namespace::User, &users, &section.fleet.users),
        (Namespace::Group, &groups, &section.fleet.groups),
    ] {
        for (name, tally) in tallies {
            if tally.local_on_some_host() && names.contains(name) {
                out.insert((namespace, name.clone()));
            }
        }
    }
    let Some(ug) = &snap.users_groups else {
        return out;
    };
    let mut listed = |namespace: Namespace, value: Option<&str>| {
        let names = match namespace {
            Namespace::User => &users,
            Namespace::Group => &groups,
        };
        if let Some(name) = value.and_then(|v| names.iter().find(|n| n.as_str() == v)) {
            out.insert((namespace, (*name).clone()));
        }
    };
    for u in &ug.users {
        listed(Namespace::User, u.get("name").and_then(|v| v.as_str()));
        listed(
            Namespace::Group,
            u.get("primary_group").and_then(|v| v.as_str()),
        );
        for g in u
            .get("supplementary_groups")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            listed(Namespace::Group, g.as_str());
        }
    }
    for g in &ug.groups {
        if g.get("source").and_then(|v| v.as_str()) == Some("custom") {
            listed(Namespace::Group, g.get("name").and_then(|v| v.as_str()));
        }
    }
    out
}

/// The render's include set, keyed and ordered by image path.
fn include_set<'a>(
    snap: &'a InspectionSnapshot,
    section: Option<&'a OwnershipSection>,
) -> BTreeMap<Destination, Carried<'a>> {
    let record = |dest: &Destination| section.and_then(|s| s.paths.get(dest));
    let mut set = BTreeMap::new();
    for (dest, write) in staged_writes(snap).writes {
        if HOST_BYTE_KINDS.contains(&write.source) {
            let carried = Carried::Content(record(&dest));
            set.insert(dest, carried);
        }
    }
    // A quadlet unit lands at `/etc/containers/systemd/<name>` whatever
    // directory the scan read it from, and its `COPY` runs after the
    // config tree's, so it is the image's file there. Its ownership is
    // the record of the host file its bytes came from.
    for (dest, unit) in staged_quadlets(snap) {
        let found = Destination::new(&unit.path)
            .ok()
            .and_then(|source| record(&source));
        set.insert(dest, Carried::Content(found));
    }
    let unmanaged = included_unmanaged(snap);
    // Included links the export recreates: never planned, but the
    // directories above one are carried like those above a file.
    let mut links = Vec::new();
    for file in unmanaged {
        let Ok(dest) = Destination::new(&file.path) else {
            continue;
        };
        let found = record(&dest);
        // A link is recreated, never acted through.
        if file.file_type == FileType::Symlink || matches!(found, Some(PathRecord::Symlink)) {
            links.push(dest);
            continue;
        }
        set.entry(dest).or_insert(Carried::Unmanaged(found));
    }

    let Some(section) = section else {
        return set;
    };
    let mut ancestors = BTreeMap::new();
    for dest in set.keys().chain(&links) {
        let mut parent = dest.parent();
        while let Some(dir) = parent {
            if let Some(PathRecord::Directory { host, clamp }) = section.paths.get(&dir)
                && !set.contains_key(&dir)
            {
                ancestors
                    .entry(dir.clone())
                    .or_insert(Carried::Ancestor(host, *clamp));
            }
            parent = dir.parent();
        }
    }
    set.extend(ancestors);
    set
}

/// Every included, not withheld unmanaged item the image gets, links
/// included: none under `/srv`, and none under a directory the base holds
/// as a link, which no `COPY` writes ([`unmanaged_base_link`]).
fn included_unmanaged(snap: &InspectionSnapshot) -> impl Iterator<Item = &UnmanagedFile> {
    snap.unmanaged_files
        .iter()
        .flat_map(|s| &s.items)
        .filter(|f| {
            f.disposition.is_included()
                && unmanaged_file_withheld(f).is_none()
                && UnmanagedDestination::of(&f.path) == UnmanagedDestination::Image
                && unmanaged_base_link(snap, f).is_none()
        })
}

impl<'a> Resolver<'a> {
    fn new(snap: &'a InspectionSnapshot, uploads: &'a VerifiedUploads) -> Self {
        let mut local_users = BTreeSet::new();
        let mut local_groups = BTreeSet::new();
        let mut image = false;
        if let Some(ug) = &snap.users_groups {
            image = ug.local_user_delivery == LocalUserDelivery::Image;
            for u in &ug.users {
                let Some(name) = u.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                local_users.insert(name);
                if u.get("primary_group").and_then(|v| v.as_str()) == Some(name) {
                    local_groups.insert(name);
                }
            }
            for g in &ug.groups {
                if g.get("source").and_then(|v| v.as_str()) == Some("custom")
                    && let Some(name) = g.get("name").and_then(|v| v.as_str())
                {
                    local_groups.insert(name);
                }
            }
        }
        let rows = directory_not_created(snap)
            .into_iter()
            .map(|(namespace, name)| NoticeRow::DirectoryNotCreated { namespace, name })
            .collect();
        Self {
            snap,
            section: snap.ownership.as_ref(),
            delivery: ProvisioningDelivery::from_snapshot(snap),
            users_block: ContainerfileUserPlan::from_snapshot(snap, uploads),
            image,
            scope: SnapshotScope::of(snap),
            local_users,
            local_groups,
            uploads,
            install: OnceCell::new(),
            accounts: BTreeMap::new(),
            declared_users: BTreeMap::new(),
            rows,
        }
    }

    fn checkpoint(&self) -> Decisions {
        Decisions {
            accounts: self.accounts.clone(),
            declared_users: self.declared_users.clone(),
            rows: self.rows.clone(),
        }
    }

    fn rollback(&mut self, saved: Decisions) {
        self.accounts = saved.accounts;
        self.declared_users = saved.declared_users;
        self.rows = saved.rows;
    }

    /// Record `plan` for an account that has none yet, and give the
    /// subject it places.
    fn note(&mut self, namespace: Namespace, name: &AccountName, plan: AccountPlan) -> Subject {
        let subject = plan.subject(name);
        self.accounts
            .entry((namespace, name.clone()))
            .or_insert(plan);
        subject
    }

    fn row(&mut self, row: NoticeRow) {
        if !self.rows.contains(&row) {
            self.rows.push(row);
        }
    }

    /// Whether the users section lists `name` and the ownership does not
    /// record it as a directory account, which is never local.
    fn is_local(&self, namespace: Namespace, name: &AccountName) -> bool {
        let listed = match namespace {
            Namespace::User => self.local_users.contains(name.as_str()),
            Namespace::Group => self.local_groups.contains(name.as_str()),
        };
        listed && !self.is_directory(namespace, name)
    }

    /// Plan one included path, or record it as refused.
    fn plan_path(&mut self, dest: &Destination, carried: Carried<'_>) -> Option<PlannedPath> {
        let (kind, host, clamp) = match carried {
            Carried::Content(Some(PathRecord::File { host, clamp }))
            | Carried::Unmanaged(Some(PathRecord::File { host, clamp })) => {
                (PlannedKind::File, Some(host), *clamp)
            }
            // No record, or one of a kind the image does not hold here:
            // the path fails closed.
            Carried::Content(_) | Carried::Unmanaged(_) => (PlannedKind::File, None, None),
            Carried::Ancestor(host, clamp) => (PlannedKind::Directory, Some(host), clamp),
        };

        let Ok(path) = ExportPath::parse(dest.as_str()) else {
            // No `chown` or `chmod` can name it, so both subjects are
            // `root`: the group's bits go unless the group already was. A
            // non-root group a fleet left unpinned can keep 0 as its
            // record's id; it is not root ([`Self::resolve`]).
            let mode = match host {
                Some(Ownership::Recorded { group, mode, .. }) => {
                    let base = clamp.map_or(*mode, |c| c.mode).bits() & PERMISSION_BITS;
                    let unpinned = match group {
                        AccountRef::Named { name, .. } => self.unpinned(Namespace::Group, name),
                        AccountRef::Unnamed { .. } => false,
                    };
                    if group.id() == 0 && !unpinned {
                        base
                    } else {
                        base & !GROUP_BITS
                    }
                }
                _ => unknown_mode(kind),
            };
            self.row(NoticeRow::RefusedPath {
                path: dest.clone(),
                kind,
                mode: mode_of(mode),
                host: host.cloned(),
            });
            return None;
        };

        let (owner, group, host_mode, mut notes) = match host {
            Some(Ownership::Recorded { owner, group, mode }) => {
                let mut notes = Vec::new();
                if let Some(c) = clamp {
                    notes.push(PathNote::Clamped {
                        host: *mode,
                        reason: c.reason,
                    });
                }
                let base = clamp.map_or(*mode, |c| c.mode);
                (
                    self.resolve(Namespace::User, owner),
                    self.resolve(Namespace::Group, group),
                    Some(base),
                    notes,
                )
            }
            Some(Ownership::Unknown { .. }) => (
                Subject::Fallback(FallbackCause::StatFailed),
                Subject::Fallback(FallbackCause::StatFailed),
                None,
                Vec::new(),
            ),
            None => (
                Subject::Fallback(FallbackCause::NotRecorded),
                Subject::Fallback(FallbackCause::NotRecorded),
                None,
                Vec::new(),
            ),
        };
        for (namespace, subject) in [(Namespace::User, &owner), (Namespace::Group, &group)] {
            if let Subject::Fallback(cause) = subject {
                notes.push(PathNote::Fallback {
                    namespace,
                    cause: cause.clone(),
                });
            }
        }

        let (mode, special) = match host_mode {
            Some(base) => {
                let (mode, special, mode_notes) = image_bits(kind, base, &owner, &group);
                notes.extend(mode_notes);
                if mode & WORLD_WRITABLE != 0 {
                    notes.push(PathNote::WorldWritable);
                }
                (mode, special)
            }
            None => (unknown_mode(kind), SpecialBits::default()),
        };

        Some(PlannedPath {
            path,
            kind,
            owner,
            group,
            mode: mode_of(mode),
            special,
            notes,
            host: host.cloned(),
        })
    }

    /// Resolve one recorded subject (§ 5.1 steps 1 to 3, then by name).
    fn resolve(&mut self, namespace: Namespace, account: &AccountRef) -> Subject {
        // A non-root name a fleet left unpinned can keep 0 as its record's
        // id; it is resolved by name, never as root.
        let unpinned = match account {
            AccountRef::Named { name, .. } => self.unpinned(namespace, name),
            AccountRef::Unnamed { .. } => false,
        };
        if account.id() == 0 && !unpinned {
            return Subject::Root;
        }
        match account {
            AccountRef::Unnamed {
                id,
                host_name: None,
            } => Subject::Fallback(FallbackCause::OrphanId(*id)),
            AccountRef::Unnamed {
                host_name: Some(host_name),
                ..
            } => Subject::Fallback(FallbackCause::InvalidName(host_name.clone())),
            AccountRef::Named { name, id } => self.resolve_name(namespace, name, Some(*id)),
        }
    }

    /// Resolve an account by name, in § 7.3's decision order: what the
    /// base or a package creates comes first, for every account; then a
    /// local account (step 4), a system account (step 5), a directory
    /// account (step 6), or a name the host did not know (step 7). `id`
    /// is the recorded id, when a path records one. A recorded
    /// `Directory` source is read before the local arm, so a directory
    /// account is never resolved as local (convergence spec § 6.10,
    /// decision 16).
    fn resolve_name(
        &mut self,
        namespace: Namespace,
        name: &AccountName,
        id: Option<u32>,
    ) -> Subject {
        // A non-root name a fleet left unpinned can keep 0 as its id; it
        // is resolved by name, never as root.
        let recorded = id.or_else(|| self.host_id(namespace, name));
        if recorded == Some(0) && !self.unpinned(namespace, name) {
            return Subject::Root;
        }
        if let Some(plan) = self.created_elsewhere(namespace, name) {
            return self.note(namespace, name, plan);
        }
        if self.is_local(namespace, name) {
            return self.resolve_local(namespace, name, id);
        }
        let fallback = |cause| AccountPlan::Fallback { cause };
        let Some(section) = self.section else {
            return self.note(namespace, name, fallback(FallbackCause::NotRecorded));
        };
        match namespace {
            Namespace::User => match section.users.get(name) {
                None => self.note(namespace, name, fallback(FallbackCause::NotRecorded)),
                Some(UserLookup::NotFound) => self.note(
                    namespace,
                    name,
                    fallback(FallbackCause::NotFound(name.clone())),
                ),
                Some(UserLookup::Found(user)) => {
                    let id = id.unwrap_or(user.uid);
                    let unpinned = section.user_unpinned(name);
                    match (id, user.source) {
                        (_, AccountSource::Directory) if unpinned => self.note(
                            namespace,
                            name,
                            fallback(FallbackCause::NotPinned(name.clone())),
                        ),
                        (id, AccountSource::Directory) => {
                            self.directory_account(namespace, name, id)
                        }
                        (_, AccountSource::LocalFiles) => self.system_user(name, user),
                    }
                }
            },
            Namespace::Group => match section.groups.get(name) {
                None => self.note(namespace, name, fallback(FallbackCause::NotRecorded)),
                Some(GroupLookup::NotFound) => self.note(
                    namespace,
                    name,
                    fallback(FallbackCause::NotFound(name.clone())),
                ),
                Some(GroupLookup::Found(group)) => {
                    let id = id.unwrap_or(group.gid);
                    let unpinned = section.group_unpinned(name);
                    match (id, group.source) {
                        (_, AccountSource::Directory) if unpinned => self.note(
                            namespace,
                            name,
                            fallback(FallbackCause::NotPinned(name.clone())),
                        ),
                        (id, AccountSource::Directory) => {
                            self.directory_account(namespace, name, id)
                        }
                        (_, AccountSource::LocalFiles) => {
                            let gid = (!unpinned).then_some(group.gid);
                            self.system_group(name, gid).subject(name)
                        }
                    }
                }
            },
        }
    }

    /// Whether the ownership section records `name` as a directory
    /// account.
    fn is_directory(&self, namespace: Namespace, name: &AccountName) -> bool {
        let Some(section) = self.section else {
            return false;
        };
        match namespace {
            Namespace::User => matches!(
                section.users.get(name),
                Some(UserLookup::Found(u)) if u.source == AccountSource::Directory
            ),
            Namespace::Group => matches!(
                section.groups.get(name),
                Some(GroupLookup::Found(g)) if g.source == AccountSource::Directory
            ),
        }
    }

    /// Whether a fleet left the account `name` with no id to pin it to.
    fn unpinned(&self, namespace: Namespace, name: &AccountName) -> bool {
        self.section.is_some_and(|s| match namespace {
            Namespace::User => s.user_unpinned(name),
            Namespace::Group => s.group_unpinned(name),
        })
    }

    /// Step 6: a directory account, placed by number and never created.
    fn directory_account(&mut self, namespace: Namespace, name: &AccountName, id: u32) -> Subject {
        self.row(NoticeRow::DirectoryAccount {
            namespace,
            name: name.clone(),
            id,
        });
        self.note(namespace, name, AccountPlan::DirectoryService { id })
    }

    /// Step 4: a local user or group.
    fn resolve_local(
        &mut self,
        namespace: Namespace,
        name: &AccountName,
        id: Option<u32>,
    ) -> Subject {
        if self.image {
            let created = match namespace {
                Namespace::User => self.users_block.creates_user(name.as_str()),
                Namespace::Group => self.users_block.creates_group(name.as_str()),
            };
            if created {
                return self.note(namespace, name, AccountPlan::ImageDelivered);
            }
        }
        // A tmpfiles.d line records no id: the host's entry gives it.
        let id = id.or_else(|| self.host_id(namespace, name));
        let delivery = match namespace {
            Namespace::User => self.delivery.user(name),
            Namespace::Group => self.delivery.group(name),
        };
        let why = match delivery {
            Some(Delivery::AtId(at)) if id.is_none_or(|id| id == at) => {
                let row = match namespace {
                    Namespace::User => {
                        let (primary_group, gid) = self.delivery.primary_group(name);
                        NoticeRow::ProvisioningUser {
                            name: name.clone(),
                            uid: at,
                            primary_group,
                            gid,
                        }
                    }
                    Namespace::Group => NoticeRow::ProvisioningGroup {
                        name: name.clone(),
                        gid: at,
                    },
                };
                self.row(row);
                return self.note(namespace, name, AccountPlan::Provisioned { id: at });
            }
            Some(Delivery::NotDelivered(why)) => why,
            // Written at an id other than the recorded one, or by no line.
            Some(Delivery::AtId(_)) | None => DeliveryGap::NoFixedId,
        };
        self.row(NoticeRow::NotDelivered {
            namespace,
            name: name.clone(),
            why,
        });
        self.note(
            namespace,
            name,
            AccountPlan::Fallback {
                cause: FallbackCause::NotDelivered {
                    name: name.clone(),
                    why,
                },
            },
        )
    }

    /// The host's id for `name`, from the ownership section.
    fn host_id(&self, namespace: Namespace, name: &AccountName) -> Option<u32> {
        let section = self.section?;
        match namespace {
            Namespace::User => match section.users.get(name)? {
                UserLookup::Found(user) => Some(user.uid),
                UserLookup::NotFound => None,
            },
            Namespace::Group => match section.groups.get(name)? {
                GroupLookup::Found(group) => Some(group.gid),
                GroupLookup::NotFound => None,
            },
        }
    }

    /// A system account something other than the export creates: the
    /// base holds it, or a package's sysusers.d file declares it. `None`
    /// when nothing the scan can see creates it.
    fn created_elsewhere(&self, namespace: Namespace, name: &AccountName) -> Option<AccountPlan> {
        created_elsewhere(self.snap, namespace, name, |package| {
            self.reaches_image(package)
        })
    }

    /// Whether `package` is in the base or the install set.
    fn reaches_image(&self, package: &str) -> bool {
        self.installs(package) || self.in_base(package)
    }

    /// Whether the build installs `package`.
    fn installs(&self, package: &str) -> bool {
        self.install
            .get_or_init(|| {
                self.snap
                    .rpm
                    .as_ref()
                    .map(|rpm| export_install_set(self.snap, rpm, self.uploads))
                    .unwrap_or_default()
            })
            .contains(package)
    }

    /// Whether the scanned base image holds `package`.
    fn in_base(&self, package: &str) -> bool {
        base_ships_package(self.snap, package)
    }

    /// The account the scanned base gives `id` to, when that is not
    /// `name`.
    fn base_holder(
        &self,
        namespace: Namespace,
        name: &AccountName,
        id: Option<u32>,
    ) -> Option<AccountName> {
        let id = id?;
        let base = self.snap.baseline.as_ref()?;
        let accounts = match namespace {
            Namespace::User => &base.accounts.users,
            Namespace::Group => &base.accounts.groups,
        };
        accounts
            .iter()
            .find(|(holder, held)| **held == id && *holder != name)
            .map(|(holder, _)| holder.clone())
    }

    /// Plan a system group (§ 7.3's decision order): the base, then its
    /// creating package, then a declaration at `gid`, or with no fixed
    /// gid when a fleet left none to pin it to.
    fn system_group(&mut self, name: &AccountName, gid: Option<u32>) -> AccountPlan {
        let key = (Namespace::Group, name.clone());
        if let Some(plan) = self.accounts.get(&key) {
            return plan.clone();
        }
        let plan = self
            .created_elsewhere(Namespace::Group, name)
            .unwrap_or_else(|| AccountPlan::Declare {
                id: gid,
                base_holder: self.base_holder(Namespace::Group, name, gid),
            });
        self.accounts.insert(key, plan.clone());
        plan
    }

    /// Plan a system user nothing else creates ([`Self::resolve_name`]
    /// has ruled out the base and a package) and the subject it places:
    /// a declaration, which needs its primary group to exist when
    /// `systemd-sysusers` runs.
    fn system_user(&mut self, name: &AccountName, user: &'a HostUser) -> Subject {
        if let Some(plan) = self.accounts.get(&(Namespace::User, name.clone())) {
            return plan.subject(name);
        }
        let plan = match self.declare_user(name, user) {
            Ok(plan) => plan,
            Err(why) => {
                self.row(NoticeRow::Uncreatable {
                    name: name.clone(),
                    why: why.clone(),
                });
                AccountPlan::Fallback {
                    cause: FallbackCause::Uncreatable {
                        name: name.clone(),
                        why,
                    },
                }
            }
        };
        self.note(Namespace::User, name, plan)
    }

    /// Declare a system user nothing creates, with its primary group, or
    /// say why that group cannot exist when `systemd-sysusers` runs.
    fn declare_user(
        &mut self,
        name: &AccountName,
        user: &'a HostUser,
    ) -> Result<AccountPlan, Uncreatable> {
        let AccountRef::Named {
            name: primary,
            id: primary_gid,
        } = &user.primary_group
        else {
            return Err(Uncreatable::PrimaryGroupUnnamed);
        };
        // The group is planned in § 7.3's order too: the base or a
        // package before the local and directory arms.
        let group_plan = match self.created_elsewhere(Namespace::Group, primary) {
            Some(plan) => self
                .accounts
                .entry((Namespace::Group, primary.clone()))
                .or_insert(plan)
                .clone(),
            None => {
                if self.is_local(Namespace::Group, primary) {
                    return Err(Uncreatable::PrimaryGroupLocal {
                        group: primary.clone(),
                        scope: self.scope,
                    });
                }
                let group = self.section.and_then(|s| s.groups.get(primary));
                let group_unpinned = self.unpinned(Namespace::Group, primary);
                let gid = match group {
                    Some(GroupLookup::Found(g)) if g.source == AccountSource::Directory => {
                        return Err(Uncreatable::PrimaryGroupDirectory(primary.clone()));
                    }
                    Some(GroupLookup::Found(g)) => (!group_unpinned).then_some(g.gid),
                    Some(GroupLookup::NotFound) | None => Some(*primary_gid),
                };
                self.system_group(primary, gid)
            }
        };
        match group_plan {
            AccountPlan::PackageCreates { package, .. } => {
                return Err(Uncreatable::PrimaryGroupFromPackage {
                    group: primary.clone(),
                    package,
                });
            }
            AccountPlan::CreatorNotInImage { package } => {
                return Err(Uncreatable::PrimaryGroupNotInImage {
                    group: primary.clone(),
                    package,
                });
            }
            _ => {}
        }
        let id = (!self.unpinned(Namespace::User, name)).then_some(user.uid);
        self.declared_users.insert(
            name.clone(),
            DeclaredUser {
                primary_group: primary.clone(),
                home: DeclaredValue::of(&user.home),
                shell: declared_shell(self.snap, name),
            },
        );
        Ok(AccountPlan::Declare {
            id,
            base_holder: self.base_holder(Namespace::User, name, id),
        })
    }

    /// Declare each system account of one host that nothing in the image
    /// creates and no carried path names: the base lacks it, no package
    /// declares it, and the users section does not deliver it. Groups
    /// first, so a user's primary group is planned before it. Returns the
    /// accounts declared, the users that could not be, and the accounts
    /// a package creates: an account that resolves to anything but a
    /// declaration leaves no trace in the plan. Needs the base's
    /// accounts; a fleet carries no system account change.
    fn hand_added_accounts(&mut self, snap: &'a InspectionSnapshot) -> HostSystemAccounts {
        let mut declared = BTreeSet::new();
        let mut undeclared = Vec::new();
        let mut packaged = BTreeMap::new();
        let (Some(ug), Some(_), SnapshotScope::Host) =
            (&snap.users_groups, &snap.baseline, self.scope)
        else {
            return HostSystemAccounts::default();
        };
        let candidates = ug
            .system_groups
            .iter()
            .filter(|g| g.gid != 0)
            .map(|g| (Namespace::Group, &g.name, g.gid))
            .chain(
                ug.system_users
                    .iter()
                    .filter(|u| u.uid != 0)
                    .map(|u| (Namespace::User, &u.name, u.uid)),
            );
        for (namespace, name, id) in candidates {
            let key = (namespace, name.clone());
            let creator = match self.accounts.get(&key) {
                Some(plan) => Some(plan.clone()),
                None => self.created_elsewhere(namespace, name),
            };
            let package = match creator {
                Some(AccountPlan::PackageCreates { package, .. }) => Some((package, true)),
                Some(AccountPlan::CreatorNotInImage { package }) => Some((package, false)),
                // A base user a package in the image declares is that
                // package's too: a value it differs in is the package
                // version's, not an administrator's.
                Some(AccountPlan::InBase) if namespace == Namespace::User => {
                    match base_user_creator(snap, name) {
                        AccountCreator::PackageSysusers { package, .. }
                            if self.reaches_image(&package) =>
                        {
                            Some((package, true))
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some((package, in_image)) = package {
                packaged.insert(
                    key.clone(),
                    PackageAccount {
                        id,
                        package,
                        in_image,
                    },
                );
            }
            if self.accounts.contains_key(&key)
                || base_holds(snap, name, namespace)
                || self.created_elsewhere(namespace, name).is_some()
                || self.is_local(namespace, name)
                || self.is_directory(namespace, name)
            {
                continue;
            }
            let saved = self.checkpoint();
            self.resolve_name(namespace, name, Some(id));
            if let Some(AccountPlan::Declare { .. }) = self.accounts.get(&key) {
                // A user's primary group declared with it is hand-added
                // too, unless a path already named it.
                for (k, plan) in &self.accounts {
                    if matches!(plan, AccountPlan::Declare { .. })
                        && !saved.accounts.contains_key(k)
                    {
                        declared.insert(k.clone());
                    }
                }
            } else {
                self.rollback(saved);
                if namespace == Namespace::User {
                    undeclared.push(name.clone());
                }
            }
        }
        HostSystemAccounts {
            declared,
            undeclared,
            packaged,
        }
    }

    /// The accounts each carried tmpfiles.d fragment's lines name, each
    /// placed like any subject (§ 5.7). The fragments come from the
    /// include set ([`carried_fragments`]); a fragment whose content the
    /// render writes is read from that content, edits included, and the
    /// scan's recorded lines stand in only for one whose content the
    /// snapshot lacks, an unmanaged one. A fragment the render does not
    /// carry adds nothing, whatever the scan recorded for it.
    fn tmpfiles_accounts(&mut self, snap: &InspectionSnapshot, carried: &BTreeSet<Destination>) {
        let staged = staged_writes(snap);
        let recorded = self.section.map(|s| &s.tmpfiles_accounts);
        let fragments: Vec<(Destination, Vec<TmpfilesLine>)> =
            carried_fragments(snap, &staged, carried)
                .into_iter()
                .map(|(fragment, source)| {
                    let lines = match staged.writes.get(&source) {
                        Some(write) => TmpfilesLine::from_content(&write.content),
                        None => recorded
                            .and_then(|r| r.get(&fragment))
                            .cloned()
                            .unwrap_or_default(),
                    };
                    (fragment, lines)
                })
                .collect();

        for (fragment, lines) in fragments {
            for (index, line) in lines.into_iter().enumerate() {
                let refused = line
                    .refused_user
                    .iter()
                    .map(|n| (Namespace::User, n))
                    .chain(line.refused_group.iter().map(|n| (Namespace::Group, n)));
                for (namespace, host_name) in refused {
                    self.row(NoticeRow::TmpfilesRefusedName {
                        file: fragment.clone(),
                        line: index,
                        path: line.path.clone(),
                        namespace,
                        host_name: host_name.clone(),
                    });
                }
                let names = line
                    .user
                    .iter()
                    .map(|n| (Namespace::User, n))
                    .chain(line.group.iter().map(|n| (Namespace::Group, n)));
                for (namespace, name) in names {
                    match self.resolve_name(namespace, name, None) {
                        Subject::Fallback(cause) => self.row(NoticeRow::TmpfilesFallback {
                            file: fragment.clone(),
                            line: index,
                            path: line.path.clone(),
                            namespace,
                            name: name.clone(),
                            cause,
                        }),
                        Subject::ByNumber {
                            via: NumericVia::Directory,
                            ..
                        } => self.row(NoticeRow::TmpfilesDirectoryAccount {
                            file: fragment.clone(),
                            path: line.path.clone(),
                            namespace,
                            name: name.clone(),
                        }),
                        _ => {}
                    }
                }
            }
        }
    }

    /// One [`DirectoryPlan`] per carried directory, planned or above a
    /// carried path with no record, and the commands each needs (§ 7.4). The first writer, in build order: the base, when
    /// `baseline.paths` holds the directory; a `COPY` before the packages
    /// that creates it ([`early_copy_makes`]); a package the build
    /// installs that ships it other than as `%ghost`; otherwise an
    /// instruction inspectah writes. A directory at or below a link the
    /// base holds gets no plan: its files are withheld (§ 7.5), and no
    /// command may act through the link.
    fn directory_plans(
        &mut self,
        snap: &InspectionSnapshot,
        paths: &[PlannedPath],
    ) -> (
        BTreeMap<Destination, DirectoryPlan>,
        BTreeMap<Destination, DirectoryCommands>,
    ) {
        let base_paths = snap.baseline.as_ref().map(|b| &b.paths);
        let base_at = |dest: &Destination| base_paths.and_then(|paths| paths.get(dest));
        let under_base_link = |dest: &Destination| {
            std::iter::successors(Some(dest.clone()), Destination::parent)
                .any(|dir| matches!(base_at(&dir), Some(BasePath::DirectoryLink { .. })))
        };
        let planned: Vec<(Destination, &PlannedPath)> = paths
            .iter()
            .filter(|p| p.kind == PlannedKind::Directory)
            .filter_map(|p| Some((Destination::new(p.path.as_str()).ok()?, p)))
            .filter(|(dest, _)| !under_base_link(dest))
            .collect();
        let mut plans = BTreeMap::new();
        let mut commands = BTreeMap::new();

        // Every planned directory's final metadata first: whether one
        // needs making reads its ancestors'.
        let mut finals: BTreeMap<Destination, Metadata> = planned
            .iter()
            .map(|(dest, p)| {
                let metadata = match base_at(dest) {
                    Some(BasePath::Directory { mode, uid, gid }) => {
                        base_metadata(snap, *mode, *uid, *gid)
                    }
                    _ => planned_metadata(p),
                };
                (dest.clone(), metadata)
            })
            .collect();
        let setgid_above = |finals: &BTreeMap<Destination, Metadata>, dest: &Destination| {
            std::iter::successors(dest.parent(), Destination::parent).any(|dir| {
                let mode = match (finals.get(&dir), base_at(&dir)) {
                    (Some(metadata), _) => Some(metadata.mode),
                    (None, Some(BasePath::Directory { mode, .. })) => Some(*mode),
                    _ => None,
                };
                mode.is_some_and(|m| m.bits() & SETGID != 0)
            })
        };
        // A carried directory the scan did not record was `root:root 0755`
        // on the host: the scan leaves those out. Each still gets a plan
        // from that metadata, so a package or the base that holds it at
        // other metadata is found as for a recorded one, and one below a
        // setgid ancestor is made.
        let recorded = |dest: &Destination| {
            snap.ownership
                .as_ref()
                .is_some_and(|section| section.paths.contains_key(dest))
        };
        let carried = paths
            .iter()
            .filter_map(|p| Destination::new(p.path.as_str()).ok())
            .chain(included_unmanaged(snap).filter_map(|f| Destination::new(&f.path).ok()));
        let mut unrecorded: BTreeSet<Destination> = BTreeSet::new();
        for path in carried {
            for dir in std::iter::successors(path.parent(), Destination::parent) {
                if CARRIED_ROOTS.contains(&dir.as_str()) || dir.parent().is_none() {
                    break;
                }
                if !finals.contains_key(&dir) && !under_base_link(&dir) && !recorded(&dir) {
                    unrecorded.insert(dir);
                }
            }
        }
        let unrecorded: Vec<(Destination, ExportPath)> = unrecorded
            .into_iter()
            .filter_map(|dir| {
                let path = ExportPath::parse(dir.as_str()).ok()?;
                Some((dir, path))
            })
            .collect();
        for (dir, _) in &unrecorded {
            let metadata = match base_at(dir) {
                Some(BasePath::Directory { mode, uid, gid }) => {
                    base_metadata(snap, *mode, *uid, *gid)
                }
                _ => root_default_metadata(),
            };
            finals.insert(dir.clone(), metadata);
        }
        let dirs: Vec<(Destination, ExportPath, Option<&PlannedPath>)> = planned
            .into_iter()
            .map(|(dest, p)| (dest, p.path.clone(), Some(p)))
            .chain(
                unrecorded
                    .into_iter()
                    .map(|(dest, path)| (dest, path, None)),
            )
            .collect();
        if dirs.is_empty() {
            return (plans, commands);
        }
        let needs_making =
            |dest: &Destination| !finals[dest].is_root_default() || setgid_above(&finals, dest);

        let asked: BTreeSet<&str> = dirs.iter().map(|(d, _, _)| d.as_str()).collect();
        let shippers = package_shippers(snap, &asked);
        let rpm = snap.rpm.as_ref();
        let metadata_differs = |dest: &Destination| {
            rpm.is_some_and(|rpm| {
                rpm.rpm_va
                    .iter()
                    .any(|e| e.path == dest.as_str() && rpm_va_metadata_flagged(&e.flags))
            })
        };
        let compared = rpm_va_compared(snap);
        // Read on first need only: building it parses the repo files, and
        // most directories never ask.
        let mut early: Option<EarlyCopies> = None;

        for (dest, path, planned) in &dirs {
            let shipper = |certain: bool| {
                shippers
                    .get(dest.as_str())
                    .and_then(|packages| {
                        packages.iter().find(|pkg| {
                            self.installs(pkg) && (!certain || one_copy_on_every_host(snap, pkg))
                        })
                    })
                    .map(|pkg| pkg.to_string())
            };
            // A package the build installs whose copy on every host ships
            // it, and one whose copy on some host does. Only `install -d`
            // is safe for the second: the version the build installs may
            // not create the directory, and `chown` on a missing one fails
            // the build.
            let installed = shipper(true);
            let package_differs = shipper(false).filter(|_| metadata_differs(dest));
            // Whether an early `COPY` makes it changes the outcome only for
            // a directory that needs making, or one an installed package
            // ships that the scan could not compare.
            let early_made = (needs_making(dest) || (installed.is_some() && !compared))
                && early_copy_makes(early.get_or_insert_with(|| early_copies(snap)), dest);
            let in_base = matches!(base_at(dest), Some(BasePath::Directory { .. }));
            // With no `rpm -Va`, an installed package's directory is taken
            // to match whichever layer holds it first, and the audit says
            // so; the base's directory is the base's.
            if let Some(package) = installed.clone().filter(|_| !compared && !in_base) {
                let cause = if early_made {
                    FirstLayerCause::EarlyCopyNotCompared { package }
                } else {
                    FirstLayerCause::NotCompared { package }
                };
                self.row(NoticeRow::FirstLayerDirectory {
                    path: path.clone(),
                    cause,
                });
            }
            let first_layer = if in_base {
                let host = planned.map_or_else(|| Some(root_default_metadata()), host_metadata);
                FirstLayer::InBase {
                    host_differs: host.filter(|h| !h.same_as(&finals[dest])),
                }
            } else if early_made {
                match (needs_making(dest), package_differs) {
                    (true, package_differs) => FirstLayer::MakeBeforeEarlyCopy { package_differs },
                    (false, Some(package)) => FirstLayer::FixAfterInstall { package },
                    (false, None) => FirstLayer::AlreadyRight,
                }
            } else if let Some(package) = package_differs.clone().filter(|_| installed.is_some()) {
                FirstLayer::FixAfterInstall { package }
            } else if installed.is_some() {
                FirstLayer::AlreadyRight
            } else if needs_making(dest) || package_differs.is_some() {
                FirstLayer::MakeAfterInstall
            } else {
                FirstLayer::AlreadyRight
            };

            // The audit names the first writer of every directory the scan
            // recorded, and of one the base holds at other metadata.
            if planned.is_some()
                || matches!(
                    first_layer,
                    FirstLayer::InBase {
                        host_differs: Some(_)
                    }
                )
            {
                let writer = if in_base {
                    FirstWriter::Base
                } else if early_made
                    || early_copy_makes(early.get_or_insert_with(|| early_copies(snap)), dest)
                {
                    FirstWriter::EarlyCopy
                } else if let Some(package) = installed.clone() {
                    FirstWriter::Package { package }
                } else {
                    FirstWriter::Build
                };
                self.row(NoticeRow::DirectoryFirstWriter {
                    path: path.clone(),
                    writer,
                });
            }

            let mut subjects = |stage: CommandStage| match planned {
                Some(p) => CommandSubjects {
                    owner: self.block_account(Namespace::User, &p.owner, path, stage),
                    group: self.block_account(Namespace::Group, &p.group, path, stage),
                },
                None => CommandSubjects {
                    owner: BlockAccount::Root,
                    group: BlockAccount::Root,
                },
            };
            let (before_early_copy, in_install) = match &first_layer {
                FirstLayer::MakeBeforeEarlyCopy { package_differs } => (
                    Some(subjects(CommandStage::BeforeEarlyCopy)),
                    package_differs
                        .as_ref()
                        .map(|_| InstallStep::Fix(subjects(CommandStage::InInstall))),
                ),
                FirstLayer::FixAfterInstall { .. } => (
                    None,
                    Some(InstallStep::Fix(subjects(CommandStage::InInstall))),
                ),
                FirstLayer::MakeAfterInstall => (
                    None,
                    Some(InstallStep::Make(subjects(CommandStage::InInstall))),
                ),
                FirstLayer::AlreadyRight | FirstLayer::InBase { .. } => (None, None),
            };
            if before_early_copy.is_some() || in_install.is_some() {
                commands.insert(
                    dest.clone(),
                    DirectoryCommands {
                        path: path.clone(),
                        mode: finals[dest].mode,
                        before_early_copy,
                        in_install,
                    },
                );
            }
            plans.insert(
                dest.clone(),
                DirectoryPlan {
                    final_metadata: finals[dest].clone(),
                    first_layer,
                },
            );
        }
        (plans, commands)
    }

    /// A subject's field in a directory command run at `stage`. A local
    /// account the users block creates does not exist yet, so it is
    /// written by the id that block gives it; one it gives no fixed id
    /// stays `root` there, with a row. A fleet's accounts phase
    /// ([`ContainerfileUserPlan::creates_before_packages`]) creates it
    /// before any directory command, so there it is written by name. Before
    /// an early `COPY`, an account a package creates does not exist yet
    /// either when the build installs that package, or when the base's rpm
    /// does not apply sysusers.d and the `systemd-sysusers` line after the
    /// packages creates it ([`base_rpm_applies_sysusers`]): `root`, with a
    /// row (§ 7.11).
    fn block_account(
        &mut self,
        namespace: Namespace,
        subject: &Subject,
        path: &ExportPath,
        stage: CommandStage,
    ) -> BlockAccount {
        let late = |name: &AccountName, package: Option<String>| NoticeRow::FirstLayerDirectory {
            path: path.clone(),
            cause: FirstLayerCause::LateAccount {
                namespace,
                name: name.clone(),
                package,
            },
        };
        match subject {
            Subject::Root | Subject::Fallback(_) => BlockAccount::Root,
            Subject::ByNumber { id, .. } => BlockAccount::Number(*id),
            Subject::ByName(name) => match self.accounts.get(&(namespace, name.clone())) {
                // Only an account the users block creates: a local name the
                // base or a package already creates is in the image by name.
                Some(AccountPlan::ImageDelivered) => {
                    let (id, created) = match namespace {
                        Namespace::User => (
                            self.users_block.fixed_uid(name.as_str()),
                            self.users_block.creates_user(name.as_str()),
                        ),
                        Namespace::Group => (
                            self.users_block.guaranteed_gid(name.as_str()),
                            self.users_block.creates_group(name.as_str()),
                        ),
                    };
                    match id {
                        _ if created && self.users_block.creates_before_packages() => {
                            BlockAccount::Name(name.clone())
                        }
                        Some(id) => BlockAccount::Number(id),
                        None => {
                            self.row(late(name, None));
                            BlockAccount::Root
                        }
                    }
                }
                Some(AccountPlan::PackageCreates { package, .. })
                    if stage == CommandStage::BeforeEarlyCopy
                        && (!self.in_base(package) || !base_rpm_applies_sysusers(self.snap)) =>
                {
                    let package = package.clone();
                    self.row(late(name, Some(package)));
                    BlockAccount::Root
                }
                _ => BlockAccount::Name(name.clone()),
            },
        }
    }

    /// One line per `/var` directory the export provisions or proposes,
    /// in `storage.var_directories` order (§ 5.6); the renderer sorts.
    fn var_lines(&mut self, snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Vec<VarLine> {
        let Some(storage) = &snap.storage else {
            return Vec::new();
        };
        let mut lines = Vec::new();
        for (dir, outcome) in storage
            .var_directories
            .iter()
            .zip(effective_var_backing(snap, uploads))
        {
            if left_out_of_var_provisioning(&dir.path) {
                continue;
            }
            let kind = match outcome.outcome {
                EffectiveBacking::Provision { .. } => VarLineKind::Provision,
                EffectiveBacking::Unresolved { .. } => VarLineKind::Advisory,
                EffectiveBacking::Carried => continue,
            };
            let saved = (kind == VarLineKind::Advisory).then(|| self.checkpoint());
            let line = self.var_line(dir, kind);
            match saved {
                Some(saved) => self.rollback(saved),
                None => self.var_fallback_rows(&line),
            }
            lines.push(line);
        }
        lines
    }

    /// The line's mode and subjects: recorded ownership through the
    /// resolver and § 5.4's bits, or the create-only fallback.
    fn var_line(&mut self, dir: &VarDirectory, kind: VarLineKind) -> VarLine {
        match &dir.ownership {
            Ownership::Recorded { owner, group, mode } => {
                let owner = self.resolve(Namespace::User, owner);
                let group = self.resolve(Namespace::Group, group);
                let (bits, special, _) = image_bits(PlannedKind::Directory, *mode, &owner, &group);
                VarLine {
                    path: dir.path.clone(),
                    kind,
                    mode: mode_of(bits | special.bits()),
                    owner,
                    group,
                    create_only: false,
                    host: dir.ownership.clone(),
                }
            }
            Ownership::Unknown { .. } => VarLine {
                path: dir.path.clone(),
                kind,
                mode: mode_of(UNKNOWN_DIR_MODE),
                owner: Subject::Fallback(FallbackCause::StatFailed),
                group: Subject::Fallback(FallbackCause::StatFailed),
                create_only: true,
                host: dir.ownership.clone(),
            },
        }
    }

    /// A `VarFallback` row for each subject of `line` that falls back.
    fn var_fallback_rows(&mut self, line: &VarLine) {
        for (namespace, subject) in [
            (Namespace::User, &line.owner),
            (Namespace::Group, &line.group),
        ] {
            if let Subject::Fallback(cause) = subject {
                self.row(NoticeRow::VarFallback {
                    path: line.path.clone(),
                    namespace,
                    cause: cause.clone(),
                });
            }
        }
    }
}

/// Where a directory command runs, which decides whether an account it
/// names exists yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandStage {
    /// The `RUN` before the first early `COPY`, after the System Accounts
    /// section and before the packages.
    BeforeEarlyCopy,
    /// The install `RUN`, after the packages.
    InInstall,
}

/// Whether every host that has `package` recorded the same copy of it,
/// so its `rpm.file_ownership` entry is that one copy's file list. On an
/// aggregate the entry holds every path any host's copy owns, and hosts
/// at different versions can each own paths the others do not: such a
/// path proves only that some version ships it, not the one the build
/// installs. The entry is keyed by bare name, so a package recorded for
/// more than one architecture is not one copy either, on a single host
/// as on a fleet: a path only one architecture ships proves nothing about
/// the one the build installs.
fn one_copy_on_every_host(snap: &InspectionSnapshot, package: &str) -> bool {
    snap.rpm.as_ref().is_none_or(|rpm| {
        let mut rows = rpm.packages_added.iter().filter(|p| p.name == package);
        match (rows.next(), rows.next()) {
            (None, _) => true,
            (Some(row), None) => row
                .aggregate
                .as_ref()
                .is_none_or(|a| a.other_payload_counts.is_empty()),
            (Some(_), Some(_)) => false,
        }
    })
}

/// The packages `rpm.file_ownership` lists for each of `asked`, leaving
/// out every path some package lists as `%ghost` (`rpm.ghost_paths`): a
/// package that only lists a directory that way does not create it. The
/// flags do not say which package, so a `%ghost` path ships from none.
fn package_shippers<'a>(
    snap: &'a InspectionSnapshot,
    asked: &BTreeSet<&str>,
) -> BTreeMap<&'a str, Vec<&'a str>> {
    let mut shippers: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
    let Some(rpm) = &snap.rpm else {
        return shippers;
    };
    for entry in &rpm.file_ownership {
        for path in &entry.paths {
            if asked.contains(path.as_str()) && !rpm.ghost_paths.contains(path) {
                shippers
                    .entry(path.as_str())
                    .or_default()
                    .push(entry.package_name.as_str());
            }
        }
    }
    shippers
}

/// Whether `rpm -V` flags `flags` say the owner, group or mode differs
/// from the package's.
fn rpm_va_metadata_flagged(flags: &str) -> bool {
    let chars: Vec<char> = flags.chars().collect();
    [RPM_VA_MODE_FLAG, RPM_VA_USER_FLAG, RPM_VA_GROUP_FLAG]
        .iter()
        .any(|&(at, flag)| chars.get(at) == Some(&flag))
}

/// Whether the scan's `rpm -Va` can say a package directory matches: it
/// reported something, or it ran to the end on a package-mode host. On
/// an image-based host it does not run, and a failed run leaves its
/// warning; there an empty `rpm_va` proves nothing.
fn rpm_va_compared(snap: &InspectionSnapshot) -> bool {
    let reported = snap.rpm.as_ref().is_some_and(|rpm| !rpm.rpm_va.is_empty());
    let failed = snap.warnings.iter().any(is_rpm_va_failed_warning);
    reported || (snap.system_type == SystemType::PackageMode && !failed)
}

/// The image's owner, group and mode for a planned directory: each
/// subject as the plan resolved it, `root` for a fallback, and the image
/// mode.
fn planned_metadata(path: &PlannedPath) -> Metadata {
    let host =
        |pick: fn(&Ownership) -> Option<&AccountRef>| path.host.as_ref().and_then(pick).cloned();
    let account = |subject: &Subject, recorded: Option<AccountRef>| match subject {
        Subject::Root | Subject::Fallback(_) => root_ref(),
        Subject::ByNumber { id, name, .. } => AccountRef::Named {
            name: name.clone(),
            id: *id,
        },
        Subject::ByName(name) => recorded
            .filter(|r| r.host_name() == Some(name.as_str()))
            .unwrap_or_else(|| AccountRef::Named {
                name: name.clone(),
                id: 0,
            }),
    };
    Metadata {
        owner: account(&path.owner, host(recorded_owner)),
        group: account(&path.group, host(recorded_group)),
        mode: path.image_mode(),
    }
}

fn recorded_owner(o: &Ownership) -> Option<&AccountRef> {
    match o {
        Ownership::Recorded { owner, .. } => Some(owner),
        Ownership::Unknown { .. } => None,
    }
}

fn recorded_group(o: &Ownership) -> Option<&AccountRef> {
    match o {
        Ownership::Recorded { group, .. } => Some(group),
        Ownership::Unknown { .. } => None,
    }
}

/// The source host's owner, group and mode for a planned path, when the
/// scan recorded them.
fn host_metadata(path: &PlannedPath) -> Option<Metadata> {
    match path.host.as_ref()? {
        Ownership::Recorded { owner, group, mode } => Some(Metadata {
            owner: owner.clone(),
            group: group.clone(),
            mode: *mode,
        }),
        Ownership::Unknown { .. } => None,
    }
}

/// A base directory's metadata, each id named as the base names it
/// (`baseline.accounts`), `Unnamed` when the base lists no name for it.
fn base_metadata(snap: &InspectionSnapshot, mode: Mode, uid: u32, gid: u32) -> Metadata {
    let accounts = snap.baseline.as_ref().map(|b| &b.accounts);
    let named = |id: u32, ns: Namespace| {
        if id == 0 {
            return root_ref();
        }
        let names = accounts.map(|a| match ns {
            Namespace::User => &a.users,
            Namespace::Group => &a.groups,
        });
        names
            .and_then(|names| names.iter().find(|(_, held)| **held == id))
            .map_or(
                AccountRef::Unnamed {
                    id,
                    host_name: None,
                },
                |(name, _)| AccountRef::Named {
                    name: name.clone(),
                    id,
                },
            )
    };
    Metadata {
        owner: named(uid, Namespace::User),
        group: named(gid, Namespace::Group),
        mode,
    }
}

/// `root:root 0755`, what an unrecorded carried directory had on the host.
pub(crate) fn root_default_metadata() -> Metadata {
    Metadata {
        owner: root_ref(),
        group: root_ref(),
        mode: mode_of(ROOT_DIRECTORY_MODE),
    }
}

/// A base account's field in a command: `root` for id 0, the name the
/// base gives it, or the number when the base lists no name for it.
fn base_account(account: &AccountRef) -> BlockAccount {
    match account {
        _ if account.id() == 0 => BlockAccount::Root,
        AccountRef::Named { name, .. } => BlockAccount::Name(name.clone()),
        AccountRef::Unnamed { id, .. } => BlockAccount::Number(*id),
    }
}

/// Each planned file's ownership line (§ 7.4): `chown -h` when either
/// subject is not root, and `chmod` when the staged tree cannot carry its
/// mode.
fn file_lines(paths: &[PlannedPath]) -> BTreeMap<Destination, FileLine> {
    paths
        .iter()
        .filter(|p| p.kind == PlannedKind::File)
        .filter_map(|p| {
            let dest = Destination::new(p.path.as_str()).ok()?;
            let chown = (!p.owner.is_root() || !p.group.is_root())
                .then(|| (p.owner.clone(), p.group.clone()));
            let chmod = p.chmod_restores().then(|| p.image_mode());
            Some((dest, FileLine { chown, chmod }))
        })
        .collect()
}

/// `root`, id 0.
fn root_ref() -> AccountRef {
    AccountRef::Named {
        name: AccountName::parse(ROOT_ACCOUNT).expect("root is a valid account name"),
        id: 0,
    }
}

/// Whether a `COPY` before the packages makes `dir`: it is a tree that
/// `COPY` writes, a directory the tree's staged source holds, or a parent
/// the `COPY` makes for its destination. A directory below a tree that
/// the source does not hold (one only a later `COPY` writes into) is not
/// made by it.
fn early_copy_makes(early: &EarlyCopies, dir: &Destination) -> bool {
    let below = |path: &str, parent: &str| {
        path.strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    early.trees.iter().any(|tree| {
        tree.root == *dir || below(tree.root.as_str(), dir.as_str()) || tree.dirs.contains(dir)
    }) || early
        .files
        .iter()
        .any(|file| below(file.as_str(), dir.as_str()))
}

/// Every tmpfiles.d fragment the render carries, keyed by the path
/// systemd reads it at, with the path its content is at: the same path,
/// or a link's carried target. Discovery is the include set alone, so a
/// fragment counts whether or not the scan recorded lines for it:
///
/// - a staged write in a tmpfiles.d directory the render writes to;
/// - an included unmanaged fragment under `/usr/local/lib/tmpfiles.d/`
///   that the include set holds;
/// - an included, not withheld unmanaged link there whose target,
///   resolved one hop as the scan resolves it, the include set holds.
///   A link whose target the render does not carry reads nothing at boot.
fn carried_fragments(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    carried: &BTreeSet<Destination>,
) -> BTreeMap<Destination, Destination> {
    let mut fragments: BTreeMap<Destination, Destination> = staged
        .writes
        .keys()
        .filter(|dest| {
            CARRIED_TMPFILES_DIRS
                .iter()
                .any(|dir| is_tmpfiles_fragment_in(dest.as_str(), dir))
        })
        .map(|dest| (dest.clone(), dest.clone()))
        .collect();
    let unmanaged = snap
        .unmanaged_files
        .iter()
        .flat_map(|s| &s.items)
        .filter(|f| is_tmpfiles_fragment_in(&f.path, USR_LOCAL_TMPFILES_PREFIX));
    for file in unmanaged {
        let Ok(fragment) = Destination::new(&file.path) else {
            continue;
        };
        let source = if file.file_type == FileType::Symlink {
            if !file.disposition.is_included() || unmanaged_file_withheld(file).is_some() {
                continue;
            }
            resolve_link_target(&file.path, &file.link_target)
                .and_then(|target| Destination::new(&target).ok())
        } else {
            Some(fragment.clone())
        };
        if let Some(source) = source.filter(|s| carried.contains(s)) {
            fragments.entry(fragment).or_insert(source);
        }
    }
    fragments
}

/// The fail-closed mode of a path whose ownership is not known.
fn unknown_mode(kind: PlannedKind) -> u16 {
    match kind {
        PlannedKind::File => UNKNOWN_FILE_MODE,
        PlannedKind::Directory => UNKNOWN_DIR_MODE,
    }
}

/// The image's permission bits and special bits for a recorded `mode`
/// (already clamped), and the notes for each special bit dropped (§ 5.4,
/// § 5.5).
fn image_bits(
    kind: PlannedKind,
    mode: Mode,
    owner: &Subject,
    group: &Subject,
) -> (u16, SpecialBits, Vec<PathNote>) {
    let mut bits = mode.bits() & PERMISSION_BITS;
    // Group bits granted to a group that is not in the image are cleared;
    // owner bits handed to root grant nothing root does not have.
    if group.is_fallback() {
        bits &= !GROUP_BITS;
    }
    let host = SpecialBits::of(mode);
    let mut notes = Vec::new();
    let either_falls_back = owner.is_fallback() || group.is_fallback();
    let special = match kind {
        PlannedKind::File => {
            // Sticky on a regular file has no effect on Linux.
            let privileged = host.without(STICKY);
            if privileged.is_empty() {
                privileged
            } else if either_falls_back {
                notes.push(PathNote::SpecialDropped {
                    bits: privileged,
                    why: SpecialDrop::SubjectFallback,
                });
                SpecialBits::default()
            } else if bits & WRITABLE_BY_OTHERS != 0 {
                notes.push(PathNote::SpecialDropped {
                    bits: privileged,
                    why: SpecialDrop::Writable,
                });
                SpecialBits::default()
            } else {
                // One warning per distinct placement: a provisioned owner
                // and a directory group each depend on something else.
                let mut vias: Vec<NumericVia> = [owner.numeric_via(), group.numeric_via()]
                    .into_iter()
                    .flatten()
                    .collect();
                vias.dedup();
                notes.extend(vias.into_iter().map(|via| PathNote::NumericSpecial { via }));
                privileged
            }
        }
        PlannedKind::Directory => {
            // Sticky always carries: it narrows. setgid governs group
            // inheritance and goes only with its group; setuid follows
            // rule 5.
            let mut dropped = 0;
            if host.setgid() && group.is_fallback() {
                dropped |= SETGID;
            }
            if host.setuid() && either_falls_back {
                dropped |= SETUID;
            }
            if dropped != 0 {
                notes.push(PathNote::SpecialDropped {
                    bits: SpecialBits(dropped),
                    why: SpecialDrop::SubjectFallback,
                });
            }
            host.without(dropped)
        }
    };
    (bits, special, notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::users::{Delivery, DeliveryGap, ProvisioningDelivery};
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::finding::Disposition;
    use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
    use inspectah_core::types::ownership::{
        AccountSource, ClampReason, GroupLookup, HostGroup, HostUser, ModeClamp, PathRecord,
        TmpfilesLine, UserLookup,
    };
    use inspectah_core::types::storage::{StorageSection, VarDirBacking, VarDirectory};
    use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
    use serde_json::json;

    fn name(s: &str) -> AccountName {
        AccountName::parse(s).expect("valid account name")
    }

    fn named(s: &str, id: u32) -> AccountRef {
        AccountRef::Named { name: name(s), id }
    }

    fn root() -> AccountRef {
        named("root", 0)
    }

    fn orphan(id: u32) -> AccountRef {
        AccountRef::Unnamed {
            id,
            host_name: None,
        }
    }

    fn mode(bits: u16) -> Mode {
        Mode::new(bits).expect("valid mode")
    }

    fn recorded(owner: AccountRef, group: AccountRef, bits: u16) -> Ownership {
        Ownership::Recorded {
            owner,
            group,
            mode: mode(bits),
        }
    }

    fn unknown() -> Ownership {
        Ownership::Unknown {
            reason: "Permission denied (os error 13)".into(),
        }
    }

    fn dest(p: &str) -> Destination {
        Destination::new(p).expect("valid destination")
    }

    /// A local user as the users inspector records one.
    fn local(user: &str, uid: u32, gid: u32) -> serde_json::Value {
        json!({
            "name": user, "uid": uid, "gid": gid,
            "home": format!("/home/{user}"), "shell": "/bin/bash",
            "primary_group": user, "group_gids": {user: gid},
            "supplementary_groups": []
        })
    }

    /// A hand-built host snapshot: every builder call adds what the scan
    /// would have recorded for it.
    struct Host {
        snap: InspectionSnapshot,
    }

    impl Host {
        fn new() -> Self {
            let snap = InspectionSnapshot {
                config: Some(ConfigSection::default()),
                unmanaged_files: Some(UnmanagedFileSection::default()),
                ownership: Some(OwnershipSection::default()),
                users_groups: Some(UserGroupSection::default()),
                ..Default::default()
            };
            Self { snap }
        }

        fn section(&mut self) -> &mut OwnershipSection {
            self.snap.ownership.as_mut().expect("ownership section")
        }

        fn users(&mut self) -> &mut UserGroupSection {
            self.snap.users_groups.as_mut().expect("users section")
        }

        fn record(mut self, path: &str, record: PathRecord) -> Self {
            self.section().paths.insert(dest(path), record);
            self
        }

        /// An included config entry at `path` with no ownership record.
        fn config_unrecorded(mut self, path: &str, content: &str) -> Self {
            self.snap
                .config
                .as_mut()
                .expect("config")
                .files
                .push(ConfigFileEntry {
                    path: path.into(),
                    content: content.into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                });
            self
        }

        fn config(self, path: &str, host: Ownership) -> Self {
            self.config_unrecorded(path, "x = 1\n")
                .record(path, PathRecord::File { host, clamp: None })
        }

        fn config_clamped(self, path: &str, host: Ownership, clamp: u16) -> Self {
            let clamp = Some(ModeClamp {
                mode: mode(clamp),
                reason: ClampReason::WorldWritableUnderEtc,
            });
            self.config_unrecorded(path, "x = 1\n")
                .record(path, PathRecord::File { host, clamp })
        }

        fn config_excluded(mut self, path: &str, host: Ownership) -> Self {
            self.snap
                .config
                .as_mut()
                .expect("config")
                .files
                .push(ConfigFileEntry {
                    path: path.into(),
                    content: "x\n".into(),
                    disposition: Disposition::excluded(),
                    ..Default::default()
                });
            self.record(path, PathRecord::File { host, clamp: None })
        }

        fn unmanaged_item(mut self, path: &str, file_type: FileType) -> Self {
            self.snap
                .unmanaged_files
                .as_mut()
                .expect("unmanaged")
                .items
                .push(UnmanagedFile {
                    path: path.into(),
                    file_type,
                    disposition: Disposition::included(),
                    ..Default::default()
                });
            self
        }

        fn unmanaged(self, path: &str, host: Ownership) -> Self {
            self.unmanaged_item(path, FileType::DataFile)
                .record(path, PathRecord::File { host, clamp: None })
        }

        fn dir(self, path: &str, host: Ownership) -> Self {
            self.record(path, PathRecord::Directory { host, clamp: None })
        }

        fn dir_clamped(self, path: &str, host: Ownership, clamp: u16) -> Self {
            let clamp = Some(ModeClamp {
                mode: mode(clamp),
                reason: ClampReason::WorldWritableUnderEtc,
            });
            self.record(path, PathRecord::Directory { host, clamp })
        }

        fn host_user(
            mut self,
            user: &str,
            uid: u32,
            primary: AccountRef,
            source: AccountSource,
        ) -> Self {
            self.section().users.insert(
                name(user),
                UserLookup::Found(HostUser {
                    uid,
                    primary_group: primary,
                    home: format!("/var/lib/{user}"),
                    source,
                    declared_by: None,
                }),
            );
            self
        }

        fn host_group(mut self, group: &str, gid: u32, source: AccountSource) -> Self {
            self.section().groups.insert(
                name(group),
                GroupLookup::Found(HostGroup {
                    gid,
                    source,
                    declared_by: None,
                }),
            );
            self
        }

        fn system_user(self, user: &str, uid: u32, primary: AccountRef) -> Self {
            self.host_user(user, uid, primary, AccountSource::LocalFiles)
        }

        fn system_group(self, group: &str, gid: u32) -> Self {
            self.host_group(group, gid, AccountSource::LocalFiles)
        }

        /// A local user in the users section, and its host entries.
        fn local_user(mut self, user: serde_json::Value) -> Self {
            let n = user["name"].as_str().expect("name").to_string();
            let uid = user["uid"].as_u64().unwrap_or(0) as u32;
            let gid = user["gid"].as_u64().unwrap_or(0) as u32;
            self.users().users.push(user);
            if let Ok(account) = AccountName::parse(&n) {
                self.section().users.insert(
                    account.clone(),
                    UserLookup::Found(HostUser {
                        uid,
                        primary_group: AccountRef::Named {
                            name: account.clone(),
                            id: gid,
                        },
                        home: format!("/home/{n}"),
                        source: AccountSource::LocalFiles,
                        declared_by: None,
                    }),
                );
                self = self.system_group(&n, gid);
            }
            self
        }

        /// The accounts the scan read from the fragment at `fragment`.
        /// The lines the scan recorded for the fragment at `fragment`, as
        /// `(path, user, group)`.
        fn tmpfiles(
            mut self,
            fragment: &str,
            lines: &[(&str, Option<&str>, Option<&str>)],
        ) -> Self {
            let lines = lines
                .iter()
                .map(|(path, user, group)| TmpfilesLine {
                    path: (*path).into(),
                    user: user.map(name),
                    group: group.map(name),
                    refused_user: None,
                    refused_group: None,
                })
                .collect();
            self.section()
                .tmpfiles_accounts
                .insert(dest(fragment), lines);
            self
        }

        fn custom_group(mut self, group: &str, gid: u32) -> Self {
            self.users()
                .groups
                .push(json!({"name": group, "gid": gid, "source": "custom"}));
            self.system_group(group, gid)
        }

        fn delivery(mut self, delivery: LocalUserDelivery) -> Self {
            self.users().local_user_delivery = delivery;
            self
        }

        fn aggregate(mut self) -> Self {
            self.snap.aggregate_meta = Some(AggregateSnapshotMeta {
                label: "fleet".into(),
                host_count: 2,
                hostnames: vec!["a".into(), "b".into()],
                merged_at: "2026-11-25T00:00:00Z".into(),
                baseline_provisional: false,
                section_host_counts: Default::default(),
                hosts: Vec::new(),
            });
            self
        }

        fn plan(&self) -> OwnershipPlan {
            OwnershipPlan::from_snapshot(&self.snap, &Default::default())
        }
    }

    fn planned<'p>(plan: &'p OwnershipPlan, p: &str) -> &'p PlannedPath {
        plan.paths
            .iter()
            .find(|planned| planned.path.as_str() == p)
            .unwrap_or_else(|| panic!("{p} is not planned: {:#?}", plan.paths))
    }

    fn is_planned(plan: &OwnershipPlan, p: &str) -> bool {
        plan.paths.iter().any(|planned| planned.path.as_str() == p)
    }

    fn fallback(cause: FallbackCause) -> Subject {
        Subject::Fallback(cause)
    }

    fn by_number(id: u32, n: &str, via: NumericVia) -> Subject {
        Subject::ByNumber {
            id,
            name: name(n),
            via,
        }
    }

    /// The accounts `plan` declares in `sysusers/`, with their ids, users
    /// first, each namespace by name.
    fn declared(plan: &OwnershipPlan) -> Vec<(Namespace, &str, Option<u32>)> {
        plan.accounts()
            .iter()
            .filter_map(|((namespace, n), account)| match account {
                AccountPlan::Declare { id, .. } => Some((*namespace, n.as_str(), *id)),
                _ => None,
            })
            .collect()
    }

    /// The ids `verify-base.sh` checks for `plan`'s numeric subjects:
    /// database, name, id.
    fn checked(plan: &OwnershipPlan) -> Vec<(&'static str, String, u32)> {
        crate::render::verify_base::AccountChecks::of(plan, plan.scope())
            .numeric
            .into_iter()
            .map(|check| (check.database, check.name.as_str().to_string(), check.id))
            .collect()
    }

    fn has_note(path: &PlannedPath, note: &PathNote) -> bool {
        path.notes.contains(note)
    }

    fn dropped(bits: u16, why: SpecialDrop) -> PathNote {
        PathNote::SpecialDropped {
            bits: SpecialBits::of(mode(bits)),
            why,
        }
    }

    fn subject_note(namespace: Namespace, cause: FallbackCause) -> PathNote {
        PathNote::Fallback { namespace, cause }
    }

    /// T4 (fallback half): `Unknown` and not-recorded writes fail closed.
    #[test]
    fn t4_unknown_falls_back() {
        let plan = Host::new()
            .config("/etc/app/stat-failed.conf", unknown())
            .config_unrecorded("/etc/not-recorded.conf", "x\n")
            .dir("/etc/app", unknown())
            .unmanaged_item("/opt/tool/run", FileType::Script)
            .plan();
        let cases = [
            (
                "/etc/app/stat-failed.conf",
                0o600,
                FallbackCause::StatFailed,
            ),
            ("/etc/not-recorded.conf", 0o600, FallbackCause::NotRecorded),
            ("/etc/app", 0o700, FallbackCause::StatFailed),
            ("/opt/tool/run", 0o600, FallbackCause::NotRecorded),
        ];
        for (p, bits, cause) in cases {
            let path = planned(&plan, p);
            assert_eq!(path.mode, mode(bits), "{p}");
            assert_ne!(path.mode, mode(0o644), "{p}");
            assert_eq!(path.owner, fallback(cause.clone()), "{p}");
            assert_eq!(path.group, fallback(cause.clone()), "{p}");
            assert!(path.special.is_empty(), "{p}");
            for namespace in [Namespace::User, Namespace::Group] {
                assert!(
                    has_note(path, &subject_note(namespace, cause.clone())),
                    "{p}: no fallback row: {:?}",
                    path.notes
                );
            }
        }
        assert_eq!(planned(&plan, "/etc/app").kind, PlannedKind::Directory);
        assert_eq!(
            planned(&plan, "/etc/not-recorded.conf").kind,
            PlannedKind::File
        );
    }

    /// T5: an orphan owner falls back alone; the group carries by name.
    #[test]
    fn t5_orphan_owner() {
        let plan = Host::new()
            .unmanaged(
                "/opt/app/bin/tool",
                recorded(orphan(4242), named("appgrp", 990), 0o2750),
            )
            .system_group("appgrp", 990)
            .plan();
        let path = planned(&plan, "/opt/app/bin/tool");
        assert_eq!(path.owner, fallback(FallbackCause::OrphanId(4242)));
        assert_eq!(path.group, Subject::ByName(name("appgrp")));
        assert_eq!(path.mode, mode(0o750));
        assert!(path.special.is_empty());
        assert!(has_note(
            path,
            &subject_note(Namespace::User, FallbackCause::OrphanId(4242))
        ));
        assert!(has_note(
            path,
            &dropped(0o2000, SpecialDrop::SubjectFallback)
        ));
        assert_eq!(declared(&plan), [(Namespace::Group, "appgrp", Some(990))]);
    }

    /// T6 (plan half): setuid with both subjects system accounts by name.
    #[test]
    fn t6_setuid_system_owner() {
        let plan = Host::new()
            .unmanaged(
                "/opt/app/bin/helper",
                recorded(named("appsvc", 985), named("appgrp", 990), 0o4750),
            )
            .system_user("appsvc", 985, named("appgrp", 990))
            .system_group("appgrp", 990)
            .plan();
        let path = planned(&plan, "/opt/app/bin/helper");
        assert_eq!(path.owner, Subject::ByName(name("appsvc")));
        assert_eq!(path.group, Subject::ByName(name("appgrp")));
        assert_eq!(path.mode, mode(0o750));
        assert_eq!(path.special, SpecialBits::of(mode(0o4000)));
        assert_eq!(path.image_mode(), mode(0o4750));
        assert!(path.notes.is_empty(), "{:?}", path.notes);
        assert!(checked(&plan).is_empty());
    }

    /// T7: the six setuid cases.
    #[test]
    fn t7_special_bits() {
        let appuser = || named("appuser", 1001);
        let refused = || named("appweird", 1005);
        let jdoe = || named("jdoe", 1_234_567);
        let mut weird = local("appweird", 1005, 1005);
        weird["home"] = json!("/home/app weird");
        let plan = Host::new()
            .local_user(local("appuser", 1001, 1001))
            .local_user(weird)
            .host_user(
                "jdoe",
                1_234_567,
                named("jdoe", 1_234_567),
                AccountSource::Directory,
            )
            .host_group("jdoe", 1_234_567, AccountSource::Directory)
            .unmanaged("/opt/a", recorded(root(), root(), 0o4777))
            .unmanaged("/opt/b", recorded(orphan(4242), root(), 0o4755))
            .unmanaged("/opt/c", recorded(appuser(), appuser(), 0o4755))
            .unmanaged("/opt/d", recorded(appuser(), appuser(), 0o4775))
            .unmanaged("/opt/e", recorded(jdoe(), jdoe(), 0o4755))
            .unmanaged("/opt/f", recorded(refused(), refused(), 0o4755))
            .plan();
        let setuid = SpecialBits::of(mode(0o4000));
        let none = SpecialBits::default();
        let cases = [
            (
                "/opt/a",
                0o777,
                none,
                Some(dropped(0o4000, SpecialDrop::Writable)),
            ),
            (
                "/opt/b",
                0o755,
                none,
                Some(dropped(0o4000, SpecialDrop::SubjectFallback)),
            ),
            (
                "/opt/c",
                0o755,
                setuid,
                Some(PathNote::NumericSpecial {
                    via: NumericVia::Provisioning,
                }),
            ),
            (
                "/opt/d",
                0o775,
                none,
                Some(dropped(0o4000, SpecialDrop::Writable)),
            ),
            (
                "/opt/e",
                0o755,
                setuid,
                Some(PathNote::NumericSpecial {
                    via: NumericVia::Directory,
                }),
            ),
            (
                "/opt/f",
                0o705,
                none,
                Some(dropped(0o4000, SpecialDrop::SubjectFallback)),
            ),
        ];
        for (p, bits, special, note) in cases {
            let path = planned(&plan, p);
            assert_eq!(path.mode, mode(bits), "{p}");
            assert_eq!(path.special, special, "{p}");
            if let Some(note) = note {
                assert!(has_note(path, &note), "{p}: {:?}", path.notes);
            }
        }
        // The sixth's row names the gap.
        let gap = FallbackCause::NotDelivered {
            name: name("appweird"),
            why: DeliveryGap::Refused("the home directory is not a plain absolute path"),
        };
        assert!(has_note(
            planned(&plan, "/opt/f"),
            &subject_note(Namespace::User, gap)
        ));
    }

    /// T32 (plan half): directory special bits.
    #[test]
    fn t32_directory_bits() {
        let plan = Host::new()
            .system_group("appgrp", 990)
            .dir("/opt/share", recorded(root(), named("appgrp", 990), 0o2775))
            .unmanaged("/opt/share/a", recorded(root(), root(), 0o644))
            .dir("/opt/tmp", recorded(root(), root(), 0o1777))
            .unmanaged("/opt/tmp/a", recorded(root(), root(), 0o644))
            .dir("/opt/team", recorded(root(), orphan(7000), 0o2770))
            .unmanaged("/opt/team/a", recorded(root(), root(), 0o644))
            .plan();
        let share = planned(&plan, "/opt/share");
        assert_eq!(share.image_mode(), mode(0o2775));
        assert_eq!(share.group, Subject::ByName(name("appgrp")));
        let tmp = planned(&plan, "/opt/tmp");
        assert_eq!(tmp.image_mode(), mode(0o1777));
        assert!(has_note(tmp, &PathNote::WorldWritable));
        let team = planned(&plan, "/opt/team");
        assert_eq!(team.image_mode(), mode(0o0700));
        assert!(has_note(
            team,
            &dropped(0o2000, SpecialDrop::SubjectFallback)
        ));
    }

    /// T8 (image half): clamped modes reach the plan; elsewhere a
    /// world-writable mode carries with a row.
    #[test]
    fn t8_image_modes() {
        let plan = Host::new()
            .config_clamped("/etc/foo.conf", recorded(root(), root(), 0o666), 0o664)
            .dir_clamped("/etc/drop", recorded(root(), root(), 0o777), 0o775)
            .config("/etc/drop/a.conf", recorded(root(), root(), 0o644))
            .dir_clamped("/etc/spool", recorded(root(), root(), 0o1777), 0o1775)
            .config("/etc/spool/a.conf", recorded(root(), root(), 0o644))
            .unmanaged("/opt/foo", recorded(root(), root(), 0o666))
            .plan();
        let clamped = |host: u16| PathNote::Clamped {
            host: mode(host),
            reason: ClampReason::WorldWritableUnderEtc,
        };
        for (p, image, host) in [
            ("/etc/foo.conf", 0o664, 0o666),
            ("/etc/drop", 0o775, 0o777),
            ("/etc/spool", 0o1775, 0o1777),
        ] {
            let path = planned(&plan, p);
            assert_eq!(path.image_mode(), mode(image), "{p}");
            assert!(has_note(path, &clamped(host)), "{p}: {:?}", path.notes);
        }
        let foo = planned(&plan, "/opt/foo");
        assert_eq!(foo.image_mode(), mode(0o666));
        assert!(has_note(foo, &PathNote::WorldWritable));
    }

    /// A staged file gets `u+r` only where the ownership block's `chmod`
    /// takes it back: a planned file with no owner read bit is staged
    /// `0440` and restored; a refused path, which no `chmod` can name,
    /// stages at its exact mode, `0040` and `0000` included (rule 1).
    #[test]
    fn staged_mode_widens_only_where_chmod_restores() {
        let plan = Host::new()
            .config("/etc/app/plain.conf", recorded(root(), root(), 0o040))
            .config("/etc/app/key's.conf", recorded(root(), root(), 0o040))
            .config("/etc/app/zero's.conf", recorded(root(), root(), 0o000))
            .config("/etc/app/open.conf", recorded(root(), root(), 0o640))
            .plan();
        for p in ["/etc/app/key's.conf", "/etc/app/zero's.conf"] {
            assert!(!is_planned(&plan, p), "{p} is refused");
            assert!(
                plan.rows.iter().any(
                    |r| matches!(r, NoticeRow::RefusedPath { path, .. } if path.as_str() == p)
                ),
                "{p}: {:?}",
                plan.rows
            );
        }
        assert!(planned(&plan, "/etc/app/plain.conf").chmod_restores());
        assert!(!planned(&plan, "/etc/app/open.conf").chmod_restores());
        let modes = plan.staged_file_modes();
        for (p, staged) in [
            ("/etc/app/plain.conf", 0o440),
            ("/etc/app/key's.conf", 0o040),
            ("/etc/app/zero's.conf", 0o000),
            ("/etc/app/open.conf", 0o640),
        ] {
            assert_eq!(modes.get(p), Some(&mode(staged)), "{p}");
        }
    }

    const TMPFILES_LINE: &str = "d /var/lib/app 0750 appuser appuser -\n";

    /// T11 (plan half): a tmpfiles line naming a local user.
    #[test]
    fn t11_tmpfiles_local_user() {
        let host = || {
            Host::new()
                .local_user(local("appuser", 1001, 1001))
                .config_unrecorded("/etc/tmpfiles.d/app.conf", TMPFILES_LINE)
                .record(
                    "/etc/tmpfiles.d/app.conf",
                    PathRecord::File {
                        host: recorded(root(), root(), 0o644),
                        clamp: None,
                    },
                )
        };
        let provisioning = host().plan();
        assert!(declared(&provisioning).is_empty());
        assert!(
            !provisioning
                .rows
                .iter()
                .any(|r| matches!(r, NoticeRow::TmpfilesFallback { .. })),
            "{:?}",
            provisioning.rows
        );
        assert!(provisioning.rows.contains(&NoticeRow::ProvisioningUser {
            name: name("appuser"),
            uid: 1001,
            primary_group: Some(name("appuser")),
            gid: Some(1001),
        }));
        assert!(provisioning.rows.contains(&NoticeRow::ProvisioningGroup {
            name: name("appuser"),
            gid: 1001,
        }));

        let image = host().delivery(LocalUserDelivery::Image).plan();
        assert!(declared(&image).is_empty());
        assert!(checked(&image).is_empty());
        assert!(image.rows.is_empty(), "{:?}", image.rows);
    }

    /// T15 (plan half): a local owner by number under `Provisioning`, by
    /// name under `Image`.
    #[test]
    fn t15_local_owner() {
        let host = || {
            Host::new()
                .local_user(local("appuser", 1001, 1001))
                .unmanaged(
                    "/opt/tools/report.sh",
                    recorded(named("appuser", 1001), named("appuser", 1001), 0o755),
                )
        };
        let plan = host().plan();
        let path = planned(&plan, "/opt/tools/report.sh");
        assert_eq!(
            path.owner,
            by_number(1001, "appuser", NumericVia::Provisioning)
        );
        assert_eq!(
            path.group,
            by_number(1001, "appuser", NumericVia::Provisioning)
        );
        assert_eq!(
            checked(&plan),
            [
                ("passwd", "appuser".to_string(), 1001),
                ("group", "appuser".to_string(), 1001),
            ]
        );

        let plan = host().delivery(LocalUserDelivery::Image).plan();
        let path = planned(&plan, "/opt/tools/report.sh");
        assert_eq!(path.owner, Subject::ByName(name("appuser")));
        assert_eq!(path.group, Subject::ByName(name("appuser")));
        assert!(checked(&plan).is_empty());
    }

    /// § 8: a provisioned user's required-account row carries its uid,
    /// primary group and gid whatever group the carried file names, and
    /// id checks stay with the path's numeric subjects.
    #[test]
    fn required_account_keeps_primary_gid() {
        let mut appuser = local("appuser", 1001, 2000);
        appuser["primary_group"] = json!("appstaff");
        appuser["group_gids"] = json!({"appstaff": 2000});
        let host = |group: AccountRef| {
            Host::new()
                .local_user(appuser.clone())
                .system_group("named", 25)
                .unmanaged(
                    "/opt/tools/report.sh",
                    recorded(named("appuser", 1001), group, 0o750),
                )
        };
        for (what, group, subject) in [
            ("root group", root(), Subject::Root),
            (
                "system group",
                named("named", 25),
                Subject::ByName(name("named")),
            ),
        ] {
            let plan = host(group).plan();
            let path = planned(&plan, "/opt/tools/report.sh");
            assert_eq!(
                path.owner,
                by_number(1001, "appuser", NumericVia::Provisioning),
                "{what}"
            );
            assert_eq!(path.group, subject, "{what}");
            assert!(
                plan.rows.contains(&NoticeRow::ProvisioningUser {
                    name: name("appuser"),
                    uid: 1001,
                    primary_group: Some(name("appstaff")),
                    gid: Some(2000),
                }),
                "{what}: {:?}",
                plan.rows
            );
            assert!(
                !plan
                    .rows
                    .iter()
                    .any(|r| matches!(r, NoticeRow::ProvisioningGroup { .. })),
                "{what}: {:?}",
                plan.rows
            );
            assert_eq!(
                checked(&plan),
                [("passwd", "appuser".to_string(), 1001)],
                "{what}"
            );
        }
    }

    /// § 5.5: a kept setuid and setgid file with a provisioned owner and a
    /// directory group carries both warnings.
    #[test]
    fn mixed_numeric_special_notes() {
        let plan = Host::new()
            .local_user(local("appuser", 1001, 1001))
            .host_group("dirgrp", 1_234_000, AccountSource::Directory)
            .unmanaged(
                "/opt/tools/helper",
                recorded(named("appuser", 1001), named("dirgrp", 1_234_000), 0o6750),
            )
            .plan();
        let path = planned(&plan, "/opt/tools/helper");
        assert_eq!(
            path.owner,
            by_number(1001, "appuser", NumericVia::Provisioning)
        );
        assert_eq!(
            path.group,
            by_number(1_234_000, "dirgrp", NumericVia::Directory)
        );
        assert_eq!(path.image_mode(), mode(0o6750));
        for via in [NumericVia::Provisioning, NumericVia::Directory] {
            assert!(
                has_note(path, &PathNote::NumericSpecial { via }),
                "{via:?}: {:?}",
                path.notes
            );
        }
    }

    /// T26 (plan half): a directory account is placed by number, never
    /// created.
    #[test]
    fn t26_directory_account() {
        let plan = Host::new()
            .host_user(
                "jdoe",
                1_234_567,
                named("staff", 50),
                AccountSource::Directory,
            )
            .unmanaged("/opt/x", recorded(named("jdoe", 1_234_567), root(), 0o640))
            .plan();
        let path = planned(&plan, "/opt/x");
        assert_eq!(
            path.owner,
            by_number(1_234_567, "jdoe", NumericVia::Directory)
        );
        assert_eq!(path.group, Subject::Root);
        assert!(declared(&plan).is_empty());
        assert_eq!(checked(&plan), [("passwd", "jdoe".to_string(), 1_234_567)]);
        assert!(plan.rows.contains(&NoticeRow::DirectoryAccount {
            namespace: Namespace::User,
            name: name("jdoe"),
            id: 1_234_567,
        }));
    }

    /// T28: owner and group resolve independently.
    #[test]
    fn t28_mixed_subjects() {
        let plan = Host::new()
            .local_user(local("appuser", 1001, 1001))
            .system_group("named", 25)
            .unmanaged(
                "/opt/a",
                recorded(named("appuser", 1001), named("named", 25), 0o640),
            )
            .unmanaged(
                "/opt/b",
                recorded(orphan(4242), named("appuser", 1001), 0o640),
            )
            .plan();
        let a = planned(&plan, "/opt/a");
        assert_eq!(
            a.owner,
            by_number(1001, "appuser", NumericVia::Provisioning)
        );
        assert_eq!(a.group, Subject::ByName(name("named")));
        let b = planned(&plan, "/opt/b");
        assert_eq!(b.owner, fallback(FallbackCause::OrphanId(4242)));
        assert_eq!(
            b.group,
            by_number(1001, "appuser", NumericVia::Provisioning)
        );
        assert_eq!(
            checked(&plan),
            [
                ("passwd", "appuser".to_string(), 1001),
                ("group", "appuser".to_string(), 1001),
            ]
        );
    }

    /// T29: what is not in the include set gets no plan entry.
    #[test]
    fn t29_not_in_include_set() {
        let plan = Host::new()
            .config_excluded("/etc/hostname", recorded(root(), root(), 0o644))
            .dir("/etc/lonely", recorded(root(), root(), 0o750))
            .config_excluded("/etc/lonely/a.conf", recorded(root(), root(), 0o640))
            .plan();
        assert!(plan.paths.is_empty(), "{:#?}", plan.paths);
    }

    /// T37: local owners the kickstart and blueprint do not write fall
    /// back with their gap, and `ProvisioningDelivery` says what the
    /// renderers write.
    #[test]
    fn t37_not_delivered() {
        let mut weird = local("appweird", 1005, 1005);
        weird["home"] = json!("/home/app weird");
        let mut excluded = local("gone", 1006, 1006);
        excluded["include"] = json!(false);
        let mut nouid = local("nouid", 0, 0);
        nouid.as_object_mut().expect("object").remove("uid");
        let plan = Host::new()
            .aggregate()
            .local_user(weird)
            .local_user(excluded)
            .local_user(nouid)
            .unmanaged("/opt/a", recorded(named("appweird", 1005), root(), 0o640))
            .unmanaged("/opt/b", recorded(named("gone", 1006), root(), 0o640))
            .unmanaged("/opt/c", recorded(named("nouid", 1007), root(), 0o640))
            .plan();
        let cases = [
            (
                "/opt/a",
                "appweird",
                DeliveryGap::Refused("the home directory is not a plain absolute path"),
            ),
            ("/opt/b", "gone", DeliveryGap::Excluded),
            ("/opt/c", "nouid", DeliveryGap::NoFixedId),
        ];
        for (p, user, why) in cases {
            let cause = FallbackCause::NotDelivered {
                name: name(user),
                why,
            };
            let path = planned(&plan, p);
            assert_eq!(path.owner, fallback(cause.clone()), "{p}");
            assert!(has_note(path, &subject_note(Namespace::User, cause)), "{p}");
            assert!(plan.rows.contains(&NoticeRow::NotDelivered {
                namespace: Namespace::User,
                name: name(user),
                why,
            }));
        }
        assert!(checked(&plan).is_empty());
    }

    /// T37: `ProvisioningDelivery` matches the `# FIXME:` and directive
    /// lines both renderers write, on a single host and in an aggregate.
    #[test]
    fn t37_delivery_matches_rendered_lines() {
        let mut weird = local("appweird", 1005, 1005);
        weird["home"] = json!("/home/app weird");
        let mut excluded = local("gone", 1006, 1006);
        excluded["include"] = json!(false);
        let mut nouid = local("nouid", 0, 0);
        nouid.as_object_mut().expect("object").remove("uid");
        let host = || {
            let mut host = Host::new()
                .local_user(local("appuser", 1001, 1001))
                .local_user(weird.clone())
                .local_user(excluded.clone())
                .local_user(nouid.clone())
                .custom_group("appgrp", 1050)
                .custom_group("nogid", 0);
            host.users().groups.push(
                json!({"name": "skipped", "gid": 1060, "source": "custom", "include": false}),
            );
            host
        };
        for host in [host(), host().aggregate()] {
            let snap = &host.snap;
            let delivery = ProvisioningDelivery::from_snapshot(snap);
            let ks = crate::render::users::render_kickstart(snap);
            let toml = crate::render::users::render_blueprint_toml(snap);
            let ks_lines: Vec<&str> = ks.lines().collect();
            let fleet = snap.aggregate_meta.is_some();
            for (user, delivered) in delivery.users() {
                let user = user.as_str();
                let directive = ks_lines
                    .iter()
                    .find(|l| l.starts_with(&format!("user --name={user} ")));
                let fixme = format!("# FIXME: user {user} not created");
                match delivered {
                    Delivery::AtId(uid) => {
                        let line = directive.unwrap_or_else(|| panic!("{user}: {ks}"));
                        assert!(line.contains(&format!(" --uid={uid}")), "{line}");
                        assert!(
                            toml.contains(&format!("name = \"{user}\"\nuid = {uid}")),
                            "{toml}"
                        );
                    }
                    Delivery::NotDelivered(DeliveryGap::Refused(why)) => {
                        assert!(ks.contains(&format!("{fixme}: {why}")), "{ks}");
                        assert!(toml.contains(&format!("{fixme}: {why}")), "{toml}");
                    }
                    Delivery::NotDelivered(DeliveryGap::NoFixedId) => {
                        let line = directive.unwrap_or_else(|| panic!("{user}: {ks}"));
                        assert!(!line.contains("--uid"), "{line}");
                    }
                    Delivery::NotDelivered(DeliveryGap::Excluded) => {
                        assert!(fleet, "{user}: excluded on a single host");
                        assert!(directive.is_none() && !ks.contains(&fixme), "{ks}");
                        assert!(!toml.contains(&format!("name = \"{user}\"")), "{toml}");
                    }
                }
            }
            assert_eq!(
                delivery.user(&name("gone")),
                Some(if fleet {
                    Delivery::NotDelivered(DeliveryGap::Excluded)
                } else {
                    Delivery::AtId(1006)
                })
            );
            assert_eq!(
                delivery.user(&name("appweird")),
                Some(Delivery::NotDelivered(DeliveryGap::Refused(
                    "the home directory is not a plain absolute path"
                )))
            );
            assert_eq!(
                delivery.user(&name("nouid")),
                Some(Delivery::NotDelivered(DeliveryGap::NoFixedId))
            );
            for (group, delivered) in delivery.groups() {
                let group = group.as_str();
                match delivered {
                    Delivery::AtId(gid) => {
                        let custom = ks_lines
                            .contains(&format!("group --name={group} --gid={gid}").as_str());
                        let own = ks_lines.iter().any(|l| {
                            l.starts_with(&format!("user --name={group} "))
                                && l.contains(&format!(" --gid={gid}"))
                        });
                        assert!(custom || own, "{group}: {ks}");
                    }
                    Delivery::NotDelivered(DeliveryGap::NoFixedId) => {
                        assert!(
                            ks_lines.contains(&format!("group --name={group}").as_str())
                                || !ks.contains(&format!("--name={group} --gid")),
                            "{group}: {ks}"
                        );
                    }
                    Delivery::NotDelivered(DeliveryGap::Excluded) => {
                        assert!(!ks.contains(&format!("group --name={group}")), "{ks}");
                        assert!(!toml.contains(&format!("name = \"{group}\"")), "{toml}");
                    }
                    Delivery::NotDelivered(DeliveryGap::Refused(_)) => {
                        assert!(
                            ks.contains(&format!("# FIXME: user {group} not created")),
                            "{ks}"
                        );
                    }
                }
            }
            assert_eq!(delivery.group(&name("appgrp")), Some(Delivery::AtId(1050)));
            assert_eq!(
                delivery.group(&name("nogid")),
                Some(Delivery::NotDelivered(DeliveryGap::NoFixedId))
            );
            assert_eq!(
                delivery.group(&name("skipped")),
                Some(Delivery::NotDelivered(DeliveryGap::Excluded))
            );
            assert_eq!(delivery.group(&name("appuser")), Some(Delivery::AtId(1001)));
        }
    }

    /// T38 (plan half): a system user's primary group enters `create`
    /// ahead of it; a local or directory primary group makes it
    /// uncreatable.
    #[test]
    fn t38_primary_group_closure() {
        let plan = Host::new()
            .system_user("appsvc", 985, named("appgrp", 990))
            .system_group("appgrp", 990)
            .unmanaged("/opt/a", recorded(named("appsvc", 985), root(), 0o640))
            .custom_group("localgrp", 1050)
            .system_user("svc2", 986, named("localgrp", 1050))
            .unmanaged("/opt/b", recorded(named("svc2", 986), root(), 0o640))
            .host_group("dirgrp", 1_234_000, AccountSource::Directory)
            .system_user("svc3", 987, named("dirgrp", 1_234_000))
            .unmanaged("/opt/c", recorded(named("svc3", 987), root(), 0o640))
            .plan();
        assert_eq!(declared(&plan), appsvc_accounts());
        assert_eq!(
            plan.declared_user(&name("appsvc")),
            Some(&DeclaredUser {
                primary_group: name("appgrp"),
                home: DeclaredValue::Host(ExportPath::parse("/var/lib/appsvc").expect("path")),
                shell: DeclaredValue::Default,
            })
        );
        for (p, user, why) in [
            (
                "/opt/b",
                "svc2",
                Uncreatable::PrimaryGroupLocal {
                    group: name("localgrp"),
                    scope: SnapshotScope::Host,
                },
            ),
            (
                "/opt/c",
                "svc3",
                Uncreatable::PrimaryGroupDirectory(name("dirgrp")),
            ),
        ] {
            let cause = FallbackCause::Uncreatable {
                name: name(user),
                why: why.clone(),
            };
            assert_eq!(planned(&plan, p).owner, fallback(cause), "{p}");
            assert!(plan.rows.contains(&NoticeRow::Uncreatable {
                name: name(user),
                why
            }));
        }
    }

    /// T25 (plan half): an unnamed primary gid, and a tmpfiles line naming
    /// an account NSS does not know.
    #[test]
    fn t25_uncreatable_and_not_found() {
        let mut host = Host::new()
            .system_user("svc4", 988, orphan(777))
            .unmanaged("/opt/x", recorded(named("svc4", 988), root(), 0o640))
            .config(
                "/etc/tmpfiles.d/ghost.conf",
                recorded(root(), root(), 0o644),
            );
        host.snap.config.as_mut().expect("config").files[0].content =
            "d /var/lib/ghost 0750 ghost - -\n".into();
        host.section()
            .users
            .insert(name("ghost"), UserLookup::NotFound);
        let plan = host.plan();
        let cause = FallbackCause::Uncreatable {
            name: name("svc4"),
            why: Uncreatable::PrimaryGroupUnnamed,
        };
        assert_eq!(planned(&plan, "/opt/x").owner, fallback(cause));
        assert!(plan.rows.contains(&NoticeRow::Uncreatable {
            name: name("svc4"),
            why: Uncreatable::PrimaryGroupUnnamed,
        }));
        assert!(plan.rows.contains(&NoticeRow::TmpfilesFallback {
            file: dest("/etc/tmpfiles.d/ghost.conf"),
            line: 0,
            path: "/var/lib/ghost".into(),
            namespace: Namespace::User,
            name: name("ghost"),
            cause: FallbackCause::NotFound(name("ghost")),
        }));
        assert!(declared(&plan).is_empty(), "{:?}", plan.accounts());
    }

    const UNMANAGED_FRAGMENT: &str = "/usr/local/lib/tmpfiles.d/appsvc.conf";

    /// A host whose only reference to `appsvc:appgrp` is an unmanaged
    /// tmpfiles.d fragment's content, which the scan recorded.
    fn fragment_host() -> Host {
        Host::new()
            .system_user("appsvc", 985, named("appgrp", 990))
            .system_group("appgrp", 990)
            .tmpfiles(
                UNMANAGED_FRAGMENT,
                &[("/run/appsvc", Some("appsvc"), Some("appgrp"))],
            )
    }

    /// `appsvc` and its primary group, declared at their host ids.
    fn appsvc_accounts() -> Vec<(Namespace, &'static str, Option<u32>)> {
        vec![
            (Namespace::User, "appsvc", Some(985)),
            (Namespace::Group, "appgrp", Some(990)),
        ]
    }

    /// § 5.7 and T24's resolver half: an included unmanaged fragment's
    /// accounts are declared; an excluded one adds nothing.
    #[test]
    fn unmanaged_fragment_accounts() {
        let included = fragment_host()
            .unmanaged(UNMANAGED_FRAGMENT, recorded(root(), root(), 0o644))
            .plan();
        assert_eq!(declared(&included), appsvc_accounts());

        let mut excluded =
            fragment_host().unmanaged(UNMANAGED_FRAGMENT, recorded(root(), root(), 0o644));
        excluded
            .snap
            .unmanaged_files
            .as_mut()
            .expect("unmanaged")
            .items[0]
            .disposition = Disposition::excluded();
        let excluded = excluded.plan();
        assert!(declared(&excluded).is_empty(), "{:?}", excluded.accounts());
        assert!(excluded.rows.is_empty(), "{:?}", excluded.rows);

        // An excluded config fragment adds nothing either.
        let config = Host::new()
            .system_user("appsvc", 985, named("appgrp", 990))
            .system_group("appgrp", 990)
            .config_excluded(
                "/etc/tmpfiles.d/appsvc.conf",
                recorded(root(), root(), 0o644),
            )
            .tmpfiles(
                "/etc/tmpfiles.d/appsvc.conf",
                &[("/run/appsvc", Some("appsvc"), Some("appgrp"))],
            )
            .plan();
        assert!(declared(&config).is_empty(), "{:?}", config.accounts());
    }

    /// A fragment that is an included unmanaged link names its target's
    /// accounts only while the render carries the target.
    #[test]
    fn linked_unmanaged_fragment_accounts() {
        const TARGET: &str = "/usr/local/share/app/tmpfiles.conf";
        let host = |target_included: bool| {
            let mut host = fragment_host()
                .unmanaged_item(UNMANAGED_FRAGMENT, FileType::Symlink)
                .record(UNMANAGED_FRAGMENT, PathRecord::Symlink)
                .unmanaged(TARGET, recorded(root(), root(), 0o644));
            let items = &mut host.snap.unmanaged_files.as_mut().expect("unmanaged").items;
            items[0].link_target = "../../share/app/tmpfiles.conf".into();
            if !target_included {
                items[1].disposition = Disposition::excluded();
            }
            host.plan()
        };
        assert_eq!(declared(&host(true)), appsvc_accounts());
        assert!(declared(&host(false)).is_empty());
    }

    /// A fragment link to a staged target is found from the include set,
    /// not from the scan's recorded lines, and planned from the content
    /// the render writes at the target. An edit that adds an account
    /// plans it even though the scan recorded nothing for the link; an
    /// edit that removes the only account plans nothing even though the
    /// scan recorded one.
    #[test]
    fn linked_staged_fragment_plans_from_edited_target() {
        const LINK: &str = "/usr/local/lib/tmpfiles.d/app.conf";
        const TARGET: &str = "/etc/app-tmpfiles.conf";
        let host = |recorded_lines: &[(&str, Option<&str>, Option<&str>)], content: &str| {
            let mut host = Host::new()
                .system_user("appsvc", 985, named("appgrp", 990))
                .system_group("appgrp", 990)
                .unmanaged_item(LINK, FileType::Symlink)
                .record(LINK, PathRecord::Symlink)
                .config(TARGET, recorded(root(), root(), 0o644));
            if !recorded_lines.is_empty() {
                host = host.tmpfiles(LINK, recorded_lines);
            }
            host.snap.unmanaged_files.as_mut().expect("unmanaged").items[0].link_target =
                TARGET.into();
            host.snap.config.as_mut().expect("config").files[0].content = content.into();
            host.plan()
        };

        // Scanned with numeric fields only, so nothing was recorded; the
        // edit names `appsvc:appgrp`.
        let added = host(&[], "d /run/appsvc 0750 appsvc appgrp -\n");
        assert_eq!(declared(&added), appsvc_accounts());

        // Scanned naming `appsvc:appgrp`; the edit leaves numbers only.
        let removed = host(
            &[("/run/appsvc", Some("appsvc"), Some("appgrp"))],
            "d /run/appsvc 0750 985 990 -\n",
        );
        assert!(declared(&removed).is_empty(), "{:?}", removed.accounts());
        assert!(removed.rows.is_empty(), "{:?}", removed.rows);
    }

    /// § 5.7's notice names each line: two lines naming one missing
    /// account give a row each, with the line's path.
    #[test]
    fn tmpfiles_rows_keep_line_paths() {
        let mut host = Host::new().config(
            "/etc/tmpfiles.d/ghost.conf",
            recorded(root(), root(), 0o644),
        );
        host.snap.config.as_mut().expect("config").files[0].content =
            "d /var/lib/ghost 0750 ghost - -\nd /var/log/ghost 0750 ghost - -\n".into();
        host.section()
            .users
            .insert(name("ghost"), UserLookup::NotFound);
        let plan = host.plan();
        let paths: Vec<&str> = plan
            .rows
            .iter()
            .filter_map(|r| match r {
                NoticeRow::TmpfilesFallback { path, name: n, .. } if *n == name("ghost") => {
                    Some(path.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(paths, vec!["/var/lib/ghost", "/var/log/ghost"]);
    }

    /// The notice counts tmpfiles.d lines, not rows and not paths: two
    /// lines on one path naming two missing users are two lines, and one
    /// line naming a missing user and a missing group is one.
    #[test]
    fn notice_counts_tmpfiles_lines_by_identity() {
        let mut host = Host::new().config(
            "/etc/tmpfiles.d/ghost.conf",
            recorded(root(), root(), 0o644),
        );
        host.snap.config.as_mut().expect("config").files[0].content = "\
            d /run/app 0750 ghost1 - -\n\
            z /run/app 0750 ghost2 - -\n\
            d /run/both 0750 ghost3 ghostgrp -\n"
            .into();
        for user in ["ghost1", "ghost2", "ghost3"] {
            host.section()
                .users
                .insert(name(user), UserLookup::NotFound);
        }
        host.section()
            .groups
            .insert(name("ghostgrp"), GroupLookup::NotFound);
        let plan = host.plan();
        let rows = plan
            .rows
            .iter()
            .filter(|r| matches!(r, NoticeRow::TmpfilesFallback { .. }))
            .count();
        assert_eq!(rows, 4, "{:?}", plan.rows);
        let notice = plan.export_notice().expect("a notice");
        assert!(
            notice
                .text()
                .contains("3 tmpfiles.d lines naming an account that falls back to root"),
            "{}",
            notice.text()
        );
    }

    /// A staged fragment is planned from the content the render writes,
    /// edits included, never from the scan's recorded lines.
    #[test]
    fn edited_staged_fragment_plans_from_content() {
        const FRAGMENT: &str = "/etc/tmpfiles.d/appsvc.conf";
        let host = |content: &str| {
            let mut host = Host::new()
                .system_user("appsvc", 985, named("appgrp", 990))
                .system_group("appgrp", 990)
                .system_user("svc5", 989, named("svc5", 989))
                .system_group("svc5", 989)
                .config(FRAGMENT, recorded(root(), root(), 0o644))
                .tmpfiles(FRAGMENT, &[("/run/appsvc", Some("appsvc"), Some("appgrp"))]);
            host.snap.config.as_mut().expect("config").files[0].content = content.into();
            host.plan()
        };
        let created = |plan: &OwnershipPlan| -> Vec<String> {
            declared(plan)
                .into_iter()
                .map(|(namespace, n, _)| match namespace {
                    Namespace::Group => format!("g {n}"),
                    Namespace::User => format!("u {n}"),
                })
                .collect()
        };
        // As scanned.
        assert_eq!(
            created(&host("d /run/appsvc 0750 appsvc appgrp -\n")),
            vec!["u appsvc", "g appgrp"]
        );
        // The account reference removed.
        assert!(created(&host("d /run/appsvc 0750 root root -\n")).is_empty());
        // Replaced by another account.
        assert_eq!(
            created(&host("d /run/appsvc 0750 svc5 svc5 -\n")),
            vec!["u svc5", "g svc5"]
        );
    }

    /// T14 (fallback half): a host name the token set refuses.
    #[test]
    fn t14_invalid_name_fallback() {
        let sssd = AccountRef::Unnamed {
            id: 5000,
            host_name: Some("jdoe@ad.example.com".into()),
        };
        let plan = Host::new()
            .unmanaged("/opt/x", recorded(sssd, root(), 0o640))
            .plan();
        assert_eq!(
            planned(&plan, "/opt/x").owner,
            fallback(FallbackCause::InvalidName("jdoe@ad.example.com".into()))
        );
    }

    /// § 5.1: an unmanaged item under `/srv` stays with the `/var`
    /// strategy, and a symlink is never planned.
    #[test]
    fn srv_excluded() {
        let plan = Host::new()
            .unmanaged("/srv/data/x", recorded(named("appsvc", 985), root(), 0o640))
            .unmanaged_item("/opt/app/current", FileType::Symlink)
            .record("/opt/app/current", PathRecord::Symlink)
            .plan();
        assert!(!is_planned(&plan, "/srv/data/x"));
        assert!(!is_planned(&plan, "/srv/data"));
        assert!(!is_planned(&plan, "/opt/app/current"));
    }

    /// A recorded directory holding only an included link is planned, so
    /// it is made at its host mode; the link itself is never planned. An
    /// excluded link is no reason to plan the directory above it.
    #[test]
    fn link_only_directory_planned() {
        let plan = Host::new()
            .dir("/opt/private", recorded(root(), root(), 0o700))
            .unmanaged_item("/opt/private/current", FileType::Symlink)
            .record("/opt/private/current", PathRecord::Symlink)
            .dir("/opt/skipped", recorded(root(), root(), 0o700))
            .record("/opt/skipped/link", PathRecord::Symlink)
            .plan();
        let dir = planned(&plan, "/opt/private");
        assert_eq!(dir.kind, PlannedKind::Directory);
        assert_eq!(dir.image_mode(), mode(0o700));
        assert!(!is_planned(&plan, "/opt/private/current"));
        assert!(!is_planned(&plan, "/opt/skipped"));
        assert!(
            plan.directories()
                .keys()
                .any(|d| d.as_str() == "/opt/private"),
            "{:#?}",
            plan.directories()
        );
    }

    /// A quadlet unit carries host bytes: it is planned at the path its
    /// `COPY` puts it, `/etc/containers/systemd/<name>`, with the record
    /// of the host file it was read from, and its recorded directory
    /// above it. One read from a directory the scan records nothing for
    /// fails closed, with its rows.
    #[test]
    fn quadlets_planned_at_their_image_path() {
        use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
        let unit = |path: &str, name: &str| QuadletUnit {
            path: path.into(),
            name: name.into(),
            content: "[Container]\nImage=registry.example.com/app:1\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        };
        let mut host = Host::new()
            .system_user("appsvc", 985, named("appsvc", 985))
            .system_group("appsvc", 985)
            .dir(
                "/etc/containers/systemd",
                recorded(root(), named("appsvc", 985), 0o750),
            )
            .record(
                "/etc/containers/systemd/app.container",
                PathRecord::File {
                    host: recorded(named("appsvc", 985), named("appsvc", 985), 0o600),
                    clamp: None,
                },
            );
        host.snap.containers = Some(ContainerSection {
            quadlet_units: vec![
                unit("etc/containers/systemd/app.container", "app.container"),
                unit(
                    "home/alice/.config/containers/systemd/web.container",
                    "web.container",
                ),
            ],
            ..Default::default()
        });
        let plan = host.plan();

        let app = planned(&plan, "/etc/containers/systemd/app.container");
        assert_eq!(app.kind, PlannedKind::File);
        assert_eq!(app.owner, Subject::ByName(name("appsvc")));
        assert_eq!(app.group, Subject::ByName(name("appsvc")));
        assert_eq!(app.image_mode(), mode(0o600));
        let dir = planned(&plan, "/etc/containers/systemd");
        assert_eq!(dir.kind, PlannedKind::Directory);
        assert_eq!(dir.image_mode(), mode(0o750));

        let web = planned(&plan, "/etc/containers/systemd/web.container");
        assert_eq!(web.image_mode(), mode(0o600));
        assert!(
            has_note(
                web,
                &subject_note(Namespace::User, FallbackCause::NotRecorded)
            ),
            "{:#?}",
            web.notes
        );
        assert_eq!(
            plan.staged_file_modes()
                .get("/etc/containers/systemd/app.container"),
            Some(&mode(0o600))
        );
    }

    /// § 5.5: sticky on a regular file is dropped; on a directory it
    /// carries.
    #[test]
    fn sticky_dropped_on_regular_file() {
        let plan = Host::new()
            .dir("/opt/d", recorded(root(), root(), 0o1777))
            .unmanaged("/opt/d/x", recorded(root(), root(), 0o1644))
            .plan();
        let file = planned(&plan, "/opt/d/x");
        assert_eq!(file.image_mode(), mode(0o644));
        assert!(file.special.is_empty());
        assert_eq!(planned(&plan, "/opt/d").image_mode(), mode(0o1777));
    }

    /// A fleet account with no id left to pin (convergence spec § 6.10
    /// rule 4): the system account and its group are declared without a
    /// fixed id, and a file a directory account in that
    /// state owns takes the fallback for its owner.
    #[test]
    fn aggregate_unpinned_accounts() {
        use inspectah_core::types::advisory::{IdHosts, SourceHosts};
        use inspectah_core::types::ownership::AccountTally;
        let unpinned = |id: u32, source: AccountSource| AccountTally {
            ids: vec![IdHosts {
                id,
                hosts: vec!["a".into()],
            }],
            pinned: None,
            sources: vec![SourceHosts {
                source,
                hosts: vec!["a".into()],
            }],
        };
        let mut host = Host::new()
            .aggregate()
            .system_group("dup", 900)
            .system_user("dup", 900, named("dup", 900))
            .host_user("dirdup", 901, root(), AccountSource::Directory)
            .config(
                "/etc/dup.conf",
                recorded(named("dup", 900), named("dup", 900), 0o640),
            )
            .config(
                "/etc/dirdup.conf",
                recorded(named("dirdup", 901), root(), 0o640),
            );
        let fleet = &mut host.section().fleet;
        fleet
            .users
            .insert(name("dup"), unpinned(900, AccountSource::LocalFiles));
        fleet
            .groups
            .insert(name("dup"), unpinned(900, AccountSource::LocalFiles));
        fleet
            .users
            .insert(name("dirdup"), unpinned(901, AccountSource::Directory));
        let plan = host.plan();

        assert_eq!(
            declared(&plan),
            [
                (Namespace::User, "dup", None),
                (Namespace::Group, "dup", None),
            ]
        );
        assert_eq!(
            planned(&plan, "/etc/dup.conf").owner,
            Subject::ByName(name("dup"))
        );
        let dirdup = planned(&plan, "/etc/dirdup.conf");
        assert_eq!(
            dirdup.owner,
            Subject::Fallback(FallbackCause::NotPinned(name("dirdup")))
        );
        assert_eq!(dirdup.group, Subject::Root);
        assert!(checked(&plan).is_empty(), "{:#?}", checked(&plan));
    }

    /// A non-root account a fleet left unpinned keeps id 0 in its record
    /// when 0 was its top id. The id-zero shortcut must not read it as
    /// root, in either namespace: an unpinned system account is created
    /// without a fixed id, and an unpinned directory account falls back.
    #[test]
    fn aggregate_unpinned_account_at_id_zero() {
        use inspectah_core::types::advisory::{IdHosts, SourceHosts};
        use inspectah_core::types::ownership::AccountTally;
        let unpinned = |source: AccountSource| AccountTally {
            ids: vec![IdHosts {
                id: 0,
                hosts: vec!["a".into()],
            }],
            pinned: None,
            sources: vec![SourceHosts {
                source,
                hosts: vec!["a".into()],
            }],
        };
        let mut host = Host::new()
            .aggregate()
            .system_group("wheelz", 0)
            .system_user("toor", 0, named("wheelz", 0))
            .host_group("dgz", 0, AccountSource::Directory)
            .host_user("dirzero", 0, named("dgz", 0), AccountSource::Directory)
            .config(
                "/etc/toor.conf",
                recorded(named("toor", 0), named("wheelz", 0), 0o640),
            )
            .config(
                "/etc/dirzero.conf",
                recorded(named("dirzero", 0), named("dgz", 0), 0o640),
            )
            .config(
                "/etc/toor's.conf",
                recorded(named("toor", 0), named("wheelz", 0), 0o640),
            );
        let fleet = &mut host.section().fleet;
        fleet
            .users
            .insert(name("toor"), unpinned(AccountSource::LocalFiles));
        fleet
            .groups
            .insert(name("wheelz"), unpinned(AccountSource::LocalFiles));
        fleet
            .users
            .insert(name("dirzero"), unpinned(AccountSource::Directory));
        fleet
            .groups
            .insert(name("dgz"), unpinned(AccountSource::Directory));
        let plan = host.plan();

        assert_eq!(
            declared(&plan),
            [
                (Namespace::User, "toor", None),
                (Namespace::Group, "wheelz", None),
            ]
        );
        let toor = planned(&plan, "/etc/toor.conf");
        assert_eq!(toor.owner, Subject::ByName(name("toor")));
        assert_eq!(toor.group, Subject::ByName(name("wheelz")));
        assert_eq!(toor.image_mode(), mode(0o640));

        let dirzero = planned(&plan, "/etc/dirzero.conf");
        assert_eq!(
            dirzero.owner,
            Subject::Fallback(FallbackCause::NotPinned(name("dirzero")))
        );
        assert_eq!(
            dirzero.group,
            Subject::Fallback(FallbackCause::NotPinned(name("dgz")))
        );
        assert_eq!(dirzero.image_mode(), mode(0o600), "group bits cleared");
        assert!(checked(&plan).is_empty(), "{:#?}", checked(&plan));

        // A refused path is owned by root:root, so the unpinned group's
        // bits go there too.
        let refused = plan.rows.iter().find_map(|r| match r {
            NoticeRow::RefusedPath { path, mode, .. } if path.as_str() == "/etc/toor's.conf" => {
                Some(*mode)
            }
            _ => None,
        });
        assert_eq!(refused, Some(mode_of(0o600)), "{:#?}", plan.rows);
    }

    /// Within each namespace, fixed-id accounts are created before the
    /// ones the image numbers itself, so an unpinned `app` cannot take
    /// the 999 pinned to `zzz`, which sorts after it: each declaration's
    /// file falls in its creation step. Groups still come before users.
    #[test]
    fn aggregate_fixed_ids_created_before_unpinned() {
        use inspectah_core::types::advisory::{IdHosts, SourceHosts};
        use inspectah_core::types::ownership::AccountTally;
        let unpinned = || AccountTally {
            ids: vec![IdHosts {
                id: 999,
                hosts: vec!["a".into()],
            }],
            pinned: None,
            sources: vec![SourceHosts {
                source: AccountSource::LocalFiles,
                hosts: vec!["a".into()],
            }],
        };
        let mut host = Host::new()
            .aggregate()
            .system_group("app", 999)
            .system_user("app", 999, named("app", 999))
            .system_group("zzz", 999)
            .system_user("zzz", 999, named("zzz", 999))
            .config(
                "/etc/app.conf",
                recorded(named("app", 999), named("app", 999), 0o640),
            )
            .config(
                "/etc/zzz.conf",
                recorded(named("zzz", 999), named("zzz", 999), 0o640),
            );
        let fleet = &mut host.section().fleet;
        fleet.users.insert(name("app"), unpinned());
        fleet.groups.insert(name("app"), unpinned());
        let plan = host.plan();

        use crate::render::sysusers::sysusers_files;
        use crate::render::users::CreationStep;
        let files = sysusers_files(&plan, plan.scope());
        let mut steps: Vec<(CreationStep, &str)> = files
            .iter()
            .map(|file| (file.step, file.name.as_str()))
            .collect();
        steps.sort_by_key(|(step, _)| CreationStep::ORDER.iter().position(|s| s == step));
        assert_eq!(
            steps,
            [
                (CreationStep::FixedGroups, "00-zzz.conf"),
                (CreationStep::OtherGroups, "00-app.conf"),
                (CreationStep::FixedUsers, "01-zzz.conf"),
                (CreationStep::OtherUsers, "01-app.conf"),
            ]
        );
    }

    /// § 5.6 (plan half): `/var` line fields come from the subjects, and
    /// an `Unknown` directory gets a create-only fallback line.
    #[test]
    fn var_lines_from_subjects() {
        let mut host = Host::new()
            .system_user("appsvc", 985, named("appsvc", 985))
            .system_group("appsvc", 985)
            .host_user(
                "jdoe",
                1_234_567,
                named("jdoe", 1_234_567),
                AccountSource::Directory,
            )
            .host_group("jdoe", 1_234_567, AccountSource::Directory);
        host.snap.storage = Some(StorageSection {
            var_directories: vec![
                VarDirectory {
                    path: "/var/lib/app".into(),
                    backing: None,
                    ownership: recorded(named("appsvc", 985), named("appsvc", 985), 0o750),
                },
                VarDirectory {
                    path: "/var/lib/dirsvc".into(),
                    backing: None,
                    ownership: recorded(named("jdoe", 1_234_567), named("jdoe", 1_234_567), 0o750),
                },
                VarDirectory {
                    path: "/var/lib/unread".into(),
                    backing: None,
                    ownership: unknown(),
                },
            ],
            ..Default::default()
        });
        let plan = host.plan();
        let fields: Vec<(&str, String, String, String, bool)> = plan
            .var_lines
            .iter()
            .map(|l| {
                (
                    l.path.as_str(),
                    l.mode.to_string(),
                    l.owner.tmpfiles_field(),
                    l.group.tmpfiles_field(),
                    l.create_only,
                )
            })
            .collect();
        assert_eq!(
            fields,
            vec![
                (
                    "/var/lib/app",
                    "0750".into(),
                    "appsvc".into(),
                    "appsvc".into(),
                    false
                ),
                (
                    "/var/lib/dirsvc",
                    "0750".into(),
                    "1234567".into(),
                    "1234567".into(),
                    false
                ),
                (
                    "/var/lib/unread",
                    "0700".into(),
                    "root".into(),
                    "root".into(),
                    true
                ),
            ]
        );
        assert!(declared(&plan).contains(&(Namespace::Group, "appsvc", Some(985))));
        assert!(plan.rows.contains(&NoticeRow::VarFallback {
            path: "/var/lib/unread".into(),
            namespace: Namespace::User,
            cause: FallbackCause::StatFailed,
        }));
    }

    /// § 5.6: an `Unresolved` directory gets an advisory line whose
    /// subjects resolve by the same rules, but it declares no account and
    /// plans no id check and no row.
    #[test]
    fn advisory_var_lines_plan_nothing() {
        let mut host = Host::new()
            .system_user("appsvc", 985, named("appsvc", 985))
            .system_group("appsvc", 985)
            .host_user(
                "jdoe",
                1_234_567,
                named("jdoe", 1_234_567),
                AccountSource::Directory,
            )
            .host_group("jdoe", 1_234_567, AccountSource::Directory);
        let unresolved = |path: &str, ownership: Ownership| VarDirectory {
            path: path.into(),
            backing: Some(VarDirBacking::RpmOwned {
                package: "vendor-dirs".into(),
            }),
            ownership,
        };
        host.snap.storage = Some(StorageSection {
            var_directories: vec![
                unresolved(
                    "/var/lib/app",
                    recorded(named("appsvc", 985), named("appsvc", 985), 0o750),
                ),
                unresolved(
                    "/var/lib/dirsvc",
                    recorded(named("jdoe", 1_234_567), named("jdoe", 1_234_567), 0o750),
                ),
                unresolved("/var/lib/unread", unknown()),
            ],
            ..Default::default()
        });
        let plan = host.plan();
        let fields: Vec<(&str, VarLineKind, String, String, String, bool)> = plan
            .var_lines
            .iter()
            .map(|l| {
                (
                    l.path.as_str(),
                    l.kind,
                    l.mode.to_string(),
                    l.owner.tmpfiles_field(),
                    l.group.tmpfiles_field(),
                    l.create_only,
                )
            })
            .collect();
        let advisory = VarLineKind::Advisory;
        assert_eq!(
            fields,
            vec![
                (
                    "/var/lib/app",
                    advisory,
                    "0750".into(),
                    "appsvc".into(),
                    "appsvc".into(),
                    false
                ),
                (
                    "/var/lib/dirsvc",
                    advisory,
                    "0750".into(),
                    "1234567".into(),
                    "1234567".into(),
                    false
                ),
                (
                    "/var/lib/unread",
                    advisory,
                    "0700".into(),
                    "root".into(),
                    "root".into(),
                    true
                ),
            ]
        );
        assert!(declared(&plan).is_empty(), "{:?}", plan.accounts());
        assert!(checked(&plan).is_empty(), "{:?}", checked(&plan));
        assert!(plan.rows.is_empty(), "{:?}", plan.rows);
    }

    /// The export notice counts each kind of fact once per path or row,
    /// in § 5.8's order, says nothing for a plan with nothing to report,
    /// and counts each entity once: a `/var` directory with two fallback
    /// subjects, a tmpfiles.d line naming a missing user and group, and a
    /// directory account a path and a line both name.
    #[test]
    fn export_notice_counts_the_plan() {
        assert_eq!(OwnershipPlan::default().export_notice(), None);

        let fallback = PathNote::Fallback {
            namespace: Namespace::Group,
            cause: FallbackCause::OrphanId(4242),
        };
        let path = |p: &str, notes: Vec<PathNote>| PlannedPath {
            path: ExportPath::parse(p).expect("path"),
            kind: PlannedKind::File,
            owner: Subject::Root,
            group: Subject::Root,
            mode: Mode::new(0o640).expect("mode"),
            special: SpecialBits::of(Mode::new(0).expect("mode")),
            notes,
            host: None,
        };
        const FRAGMENT: &str = "/etc/tmpfiles.d/app.conf";
        let tmpfiles_fallback = |line, namespace, n: &str| NoticeRow::TmpfilesFallback {
            file: Destination::new(FRAGMENT).expect("path"),
            line,
            path: "/run/app".into(),
            namespace,
            name: name(n),
            cause: FallbackCause::NotRecorded,
        };
        let var_fallback = |namespace| NoticeRow::VarFallback {
            path: "/var/lib/app".into(),
            namespace,
            cause: FallbackCause::StatFailed,
        };
        let plan = OwnershipPlan {
            paths: vec![
                path("/etc/a.conf", vec![fallback.clone(), fallback]),
                path("/etc/b.conf", vec![PathNote::WorldWritable]),
            ],
            accounts: [("g1", 990), ("g2", 991)]
                .into_iter()
                .map(|(n, gid)| {
                    (
                        (Namespace::Group, name(n)),
                        AccountPlan::Declare {
                            id: Some(gid),
                            base_holder: None,
                        },
                    )
                })
                .collect(),
            rows: vec![
                var_fallback(Namespace::User),
                var_fallback(Namespace::Group),
                NoticeRow::Uncreatable {
                    name: name("svc"),
                    why: Uncreatable::PrimaryGroupUnnamed,
                },
                // One line naming a missing user and a missing group.
                tmpfiles_fallback(0, Namespace::User, "ghost"),
                tmpfiles_fallback(0, Namespace::Group, "ghostgrp"),
                // One directory account a path and a line both name.
                NoticeRow::DirectoryAccount {
                    namespace: Namespace::User,
                    name: name("ldapsvc"),
                    id: 50001,
                },
                NoticeRow::TmpfilesDirectoryAccount {
                    file: Destination::new(FRAGMENT).expect("path"),
                    path: "/run/ldapsvc".into(),
                    namespace: Namespace::User,
                    name: name("ldapsvc"),
                },
            ],
            ..OwnershipPlan::default()
        };
        let notice = plan.export_notice().expect("a notice");
        assert_eq!(
            notice.kind(),
            crate::export_warning::ExportWarningKind::Notice
        );
        assert_eq!(
            notice.text(),
            "Carried file ownership: 2 paths falling back to root for an owner or group; \
             1 tmpfiles.d line naming an account that falls back to root; \
             2 accounts declared in sysusers/ because nothing creates them; \
             1 directory account placed by number; \
             1 system user the build cannot declare; 1 world-writable path carried. \
             See audit-report.md."
        );
    }

    /// A refused name keeps its line's identity, as a missing account
    /// does: two lines refusing a user on one path are two entries, and
    /// one line refusing its user and naming a missing group is one.
    #[test]
    fn refused_names_keep_line_identity() {
        let mut host =
            Host::new().config("/etc/tmpfiles.d/app.conf", recorded(root(), root(), 0o644));
        host.snap.config.as_mut().expect("config").files[0].content = "\
            d /run/app 0750 -bad1 - -\n\
            z /run/app 0750 -bad2 - -\n\
            d /run/both 0750 -bad3 ghostgrp -\n"
            .into();
        host.section()
            .groups
            .insert(name("ghostgrp"), GroupLookup::NotFound);
        let owners = crate::render::tmpfiles_accounts::missing_owners_in(&host.plan());
        let got: Vec<_> = owners
            .iter()
            .map(|o| (o.path.as_str(), o.user.as_deref(), o.group.as_deref()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("/run/app", Some("-bad1"), None),
                ("/run/app", Some("-bad2"), None),
                ("/run/both", Some("-bad3"), Some("ghostgrp")),
            ]
        );
    }

    /// An unmanaged fragment's content is not in the snapshot; its
    /// recorded lines keep a refused name, so the plan rows it as a
    /// staged fragment's would be.
    #[test]
    fn refused_names_in_an_unmanaged_fragment() {
        const FRAGMENT: &str = "/usr/local/lib/tmpfiles.d/app.conf";
        let mut host = Host::new().unmanaged(FRAGMENT, recorded(root(), root(), 0o644));
        host.section().tmpfiles_accounts.insert(
            dest(FRAGMENT),
            TmpfilesLine::from_content("d /var/lib/app 0750 -bad - -\n"),
        );
        let plan = host.plan();
        assert!(
            plan.rows.contains(&NoticeRow::TmpfilesRefusedName {
                file: dest(FRAGMENT),
                line: 0,
                path: "/var/lib/app".into(),
                namespace: Namespace::User,
                host_name: "-bad".into(),
            }),
            "{:#?}",
            plan.rows
        );
    }
}
