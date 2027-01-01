use super::aggregate::AggregatePrevalence;
use super::finding::Disposition;
use super::repo::{RepoAttribution, RepoId};
use super::warnings::{WARNING_CODE_KEY, Warning};
use crate::traits::executor::ExecResult;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The snapshot warning a package-mode scan records when `rpm -Va` fails:
/// it exits with neither a clean verify (0) nor a report of modified
/// files (1 with output), is killed, or cannot run. With no verification,
/// no RPM-owned file reads as modified, so the configuration section
/// leaves every modified one out. The text is for display only: the export
/// notice that repeats it on stderr and in refine finds the warning by
/// [`RPM_VA_FAILED_CODE`] (see [`is_rpm_va_failed_warning`]).
pub const RPM_VA_FAILED_WARNING: &str = "rpm -Va did not finish, so inspectah could not tell \
     which RPM-owned files were modified: modified RPM-owned configuration files may be \
     missing from the output. Run rpm -Va on the host to see why it failed, check the \
     exported configuration against the host, fix the cause and re-scan.";

/// The stable code of the failed `rpm -Va` warning, stored in
/// [`Warning::extra`] under [`WARNING_CODE_KEY`] so rewording
/// [`RPM_VA_FAILED_WARNING`] cannot break the consumers that find it.
pub const RPM_VA_FAILED_CODE: &str = "rpm_va_failed";

/// The snapshot warning the rpm collector records when `rpm -Va` failed.
pub fn rpm_va_failed_warning() -> Warning {
    Warning {
        inspector: "rpm".into(),
        message: RPM_VA_FAILED_WARNING.into(),
        extra: [(WARNING_CODE_KEY.into(), RPM_VA_FAILED_CODE.into())].into(),
        ..Default::default()
    }
}

/// Whether `warning` is the failed `rpm -Va` warning, by its code.
pub fn is_rpm_va_failed_warning(warning: &Warning) -> bool {
    warning.code() == Some(RPM_VA_FAILED_CODE)
}

/// A dnf query the rpm collector answers from the host's repository
/// metadata, run cache-only (`-C`) after one `dnf makecache`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DnfMetadataQuery {
    /// `dnf -C group list --installed`: the host's package groups.
    GroupList,
    /// `dnf -C group info <groups>`: each listed group's members.
    GroupInfo,
    /// `dnf -C repolist --enabled -q`: the enabled repositories.
    EnabledRepos,
    /// `dnf -C repoquery --available`: what the enabled repositories serve.
    AvailablePackages,
}

/// How the rpm collector's one `dnf makecache` went, which decides
/// whether the metadata queries run: the collector's own and the
/// repo-less pass's after it. The collector records it on
/// [`RpmSection::metadata_refresh`], so the later pass reads it as a type
/// rather than from the snapshot's warnings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MetadataRefresh {
    /// `dnf makecache` finished: the cache-only queries read fresh
    /// metadata. Also what a section the collector did not build reads
    /// as (a hand-built one, or one read back from a snapshot), which
    /// never reaches the scan's repo-less pass.
    #[default]
    Finished,
    /// `dnf makecache` failed or ran out of its budget: the metadata
    /// queries are not run, and each is recorded as unknown.
    DidNotFinish,
}

/// How a command the collector ran failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandFailure {
    /// The executor killed it after its budget of `seconds`.
    TimedOut { seconds: u64 },
    /// It exited non-zero on its own, or could not be started (127).
    Exited { exit_code: i32 },
}

impl CommandFailure {
    /// How `result`, run with a budget of `budget`, failed; `None` when
    /// it succeeded.
    pub fn of(result: &ExecResult, budget: Duration) -> Option<Self> {
        if result.success() {
            None
        } else if result.timed_out() {
            Some(Self::TimedOut {
                seconds: budget.as_secs(),
            })
        } else {
            Some(Self::Exited {
                exit_code: result.exit_code,
            })
        }
    }
}

/// Why a cache-only query has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueryFailure {
    /// The executor killed it after its budget of `seconds`.
    TimedOut { seconds: u64 },
    /// It exited non-zero on its own, or could not be started (127).
    Exited { exit_code: i32 },
    /// It was not run: `dnf makecache` did not finish, and with no fresh
    /// metadata on a host that cannot reach its repositories each query
    /// would only wait out its own budget.
    RefreshDidNotFinish,
}

impl From<CommandFailure> for QueryFailure {
    fn from(failure: CommandFailure) -> Self {
        match failure {
            CommandFailure::TimedOut { seconds } => Self::TimedOut { seconds },
            CommandFailure::Exited { exit_code } => Self::Exited { exit_code },
        }
    }
}

/// A snapshot warning about the dnf metadata the rpm collector reads,
/// with its sentence in the catalog under its wire name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DnfMetadataWarning {
    /// `dnf makecache` did not finish, so the cache-only queries were not
    /// run.
    DnfMetadataRefreshFailed { failure: CommandFailure },
    /// A cache-only query failed or was not run, so what it answers is
    /// unknown.
    DnfQueryFailed {
        query: DnfMetadataQuery,
        failure: QueryFailure,
    },
    /// `dnf repoquery --installed` failed for some added packages, so the
    /// repo each came from is unknown: each has
    /// [`RepoAttribution::LookupFailed`](crate::types::repo::RepoAttribution::LookupFailed).
    DnfSourceReposUnknown { failure: CommandFailure },
    /// `dnf repoquery --installed` could not be run (exit status 127), so
    /// the repo every added package was installed from is unknown: each
    /// has [`RepoAttribution::LookupFailed`](crate::types::repo::RepoAttribution::LookupFailed)
    /// with [`LookupFailure::DnfUnavailable`](crate::types::repo::LookupFailure::DnfUnavailable).
    DnfUnavailable,
}

impl DnfMetadataWarning {
    /// The rpm collector's snapshot warning: the catalog sentence as its
    /// message, its wire name as its code, and its typed fields beside
    /// the code.
    pub fn into_warning(self) -> Warning {
        coded_warning("rpm", &self)
    }
}

/// The snapshot warning for `message`, an internally tagged enum with a
/// catalog entry under each wire name: the catalog sentence as its
/// message, its wire name as its code, and its typed fields beside the
/// code.
pub(super) fn coded_warning<T: Serialize>(inspector: &str, message: &T) -> Warning {
    let mut extra: std::collections::BTreeMap<String, serde_json::Value> =
        serde_json::to_value(message)
            .and_then(serde_json::from_value)
            .expect("an internally tagged enum serializes to an object");
    let code = extra
        .remove("kind")
        .expect("an internally tagged enum carries its tag");
    extra.insert(WARNING_CODE_KEY.into(), code);
    Warning {
        inspector: inspector.into(),
        message: crate::catalog::sentence(message),
        extra,
        ..Default::default()
    }
}

/// Why the orphan pass stopped reading dnf's transaction history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistoryReadFailure {
    /// The executor killed `dnf history info` after its budget of
    /// `seconds`.
    TimedOut { seconds: u64 },
    /// `dnf history info` exited non-zero on its own, or could not be
    /// started (127).
    Exited { exit_code: i32 },
    /// The executor stopped reading its output at the size cap, so the
    /// last transaction it printed may be cut off.
    Truncated,
}

impl From<CommandFailure> for HistoryReadFailure {
    fn from(failure: CommandFailure) -> Self {
        match failure {
            CommandFailure::TimedOut { seconds } => Self::TimedOut { seconds },
            CommandFailure::Exited { exit_code } => Self::Exited { exit_code },
        }
    }
}

/// A snapshot warning about the dnf history the config inspector's orphan
/// pass reads, with its sentence in the catalog under its wire name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DnfHistoryWarning {
    /// A batch of `dnf history info` failed or was cut short. The pass
    /// stopped there and looked for leftovers of the packages removed in
    /// the first `read` of the history's `transactions` transactions,
    /// the batches before it, only.
    DnfHistoryIncomplete {
        read: usize,
        transactions: usize,
        failure: HistoryReadFailure,
    },
}

impl DnfHistoryWarning {
    /// The config inspector's snapshot warning: the catalog sentence as
    /// its message, its wire name as its code, and its typed fields
    /// beside the code.
    pub fn into_warning(self) -> Warning {
        coded_warning("config", &self)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageState {
    #[default]
    Added,
    BaseImageOnly,
    Modified,
    LocalInstall,
    NoRepo,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionChangeDirection {
    #[default]
    Upgrade,
    Downgrade,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PackageEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub epoch: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub release: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub state: PackageState,
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub acknowledged: bool,
    #[serde(default)]
    pub source_repo: String,
    /// How `source_repo` relates to the host's `.repo` sections. See
    /// [`RepoAttribution`]; `source_repo` keeps its historical meaning
    /// (the resolved id for `Exact`/`Resolved`, the recorded value
    /// otherwise).
    #[serde(default)]
    pub repo_attribution: RepoAttribution,
    /// The repo sections that serve this package by name, when it also
    /// provides the repository configuration those sections come from.
    /// Non-empty means repo-enabling: the host's enabled repos proved
    /// they serve it, so the scan leaves it out of the repo-less set.
    ///
    /// It does *not* on its own mean the export will install it by name.
    /// Includes are decided after the scan, and an export that drops the
    /// serving definition demotes the package back to the repo-less
    /// rendering -- keeping this field, which stays true, and gaining a
    /// `repoless_annotation` beside it. `render::repo_enabling` is the
    /// one place that decides between the two.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_enabling_from: Vec<RepoId>,
    /// Triage annotation for repo-less packages.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repoless_annotation: String,
    /// True if a cached RPM was found in /var/cache/dnf/.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub repoless_cached: bool,
    /// Set when the refine session staged an upload for this package;
    /// distinct from `repoless_cached`, which also covers RPMs found in the
    /// dnf cache.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub uploaded: bool,
    /// Path to the cached RPM file in /var/cache/dnf/.
    /// Survives serialization into the snapshot so the CLI bundler
    /// can read it when creating the tarball.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_path: Option<String>,
    /// `[E:]V-R` of the uploaded RPM, from its header, if different from
    /// installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploaded_version: Option<String>,
    pub aggregate: Option<AggregatePrevalence>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VersionChange {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub host_version: String,
    #[serde(default)]
    pub base_version: String,
    #[serde(default)]
    pub host_epoch: String,
    #[serde(default)]
    pub base_epoch: String,
    pub direction: VersionChangeDirection,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EnabledModuleStream {
    #[serde(default)]
    pub module_name: String,
    #[serde(default)]
    pub stream: String,
    #[serde(default)]
    pub profiles: Vec<String>,
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(default)]
    pub baseline_match: bool,
    pub aggregate: Option<AggregatePrevalence>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VersionLockEntry {
    #[serde(default)]
    pub raw_pattern: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub epoch: i32,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub release: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub disposition: Disposition,
    pub aggregate: Option<AggregatePrevalence>,
}

impl VersionLockEntry {
    /// What names the lock in a fleet merge and in refine: `<name>.<arch>`,
    /// or the line itself when no package name was read from it or
    /// redaction changed it.
    pub fn key(&self) -> Cow<'_, str> {
        if self.name.is_empty() {
            Cow::Borrowed(&self.raw_pattern)
        } else {
            Cow::Owned(format!("{}.{}", self.name, self.arch))
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpmVaEntry {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub flags: String,
    pub package: Option<String>,
}

impl RpmVaEntry {
    /// Whether this row reports a content change ([`rpm_va_content_changed`]).
    pub fn content_changed(&self) -> bool {
        rpm_va_content_changed(&self.flags)
    }
}

/// Whether `rpm -Va` flags report the file's content changed: its size
/// (`S`, the first flag) or its digest (`5`, the third) differs from what
/// the package shipped. A row with only metadata changes (mtime, mode,
/// owner) is usually a scriptlet's doing and says nothing an administrator
/// wrote; a `missing` row has no such flags.
pub fn rpm_va_content_changed(flags: &str) -> bool {
    let flags = flags.as_bytes();
    flags.first() == Some(&b'S') || flags.get(2) == Some(&b'5')
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnverifiablePackage {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoStatus {
    #[serde(default)]
    pub repo_id: String,
    #[serde(default)]
    pub repo_name: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub affected_packages: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OstreePackageOverride {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub from_nevra: String,
    #[serde(default)]
    pub to_nevra: String,
}

/// A captured `.repo` file (in `RpmSection::repo_files`) or GPG key file
/// (in `RpmSection::gpg_keys`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RepoFile {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub is_default_repo: bool,
    #[serde(default)]
    pub disposition: Disposition,
    pub aggregate: Option<AggregatePrevalence>,
    /// For a GPG key: the `gpgkey=` paths that named it, as the repo file
    /// writes them (dnf variables unexpanded, `file://` removed), where
    /// they differ from `path`. EL10's `epel.repo` names
    /// `RPM-GPG-KEY-EPEL-$releasever_major`; the key is recorded at
    /// `RPM-GPG-KEY-EPEL-10` with that literal here. Empty for a repo file,
    /// for a key named literally, and in snapshots collected before the
    /// field existed. Match a section's key paths with
    /// [`RepoFile::is_key_named_by`], never by `path` alone.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub gpgkey_references: BTreeSet<String>,
    /// For a GPG key the base image already ships: the package whose name
    /// is in the baseline and which owns the path on the source host, where
    /// `rpm -V` found the file unmodified. The scan records such a key
    /// excluded, because the image has the base image's own copy; copying
    /// the host's over it would replace a newer major's key with an older
    /// one. `None` for a key the export carries by default, for a repo
    /// file, and in snapshots collected before the field existed.
    ///
    /// The match is by package name only, so it assumes the base's package
    /// of that name ships the same path, at whatever version the base has.
    /// A base version that renamed or dropped the file would leave the
    /// image without the key. Checking that needs the base image's file
    /// lists, which the baseline does not carry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipped_by_base: Option<String>,
    /// For a repo file the base image has its own copy of: the package
    /// whose name is in the baseline and which owns the path on the source
    /// host, set at collection only when `rpm -Va` ran to the end and did
    /// not report the file, as Fedora's `fedora-repos` owns `fedora.repo`.
    /// The positive evidence the route-loss decision needs before it calls
    /// a section the base image's to supply: an empty `rpm_va` alone also
    /// follows a failed `rpm -Va`, which verified nothing. The file is
    /// still carried as collected. `None` when `rpm -Va` failed or did not
    /// run, for a modified or unowned file, for a key, and in snapshots
    /// collected before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_base_owner: Option<String>,
    /// For a repo file: the sections, by exact spelling, whose definition
    /// redaction changed, so that what the stored content says of them
    /// (enabled, with a source) is not what the host's dnf read. A secret
    /// spanning lines took a section's options with it, and the stored
    /// text then read as a sourceless repo the host never had. The
    /// route-loss decision reads such a section's host definition as
    /// unknown rather than parse the scrubbed text. Only sections the
    /// stored content still defines are named, so the set holds no id
    /// redaction rewrote. Empty for a key, for a file redaction left
    /// alone, and in snapshots collected before the field existed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub redaction_changed: BTreeSet<crate::types::repo::SectionId>,
    /// Set on a key the scan refused to store. Its `content` is a
    /// placeholder, and nothing stages it or counts it as a key in the
    /// image. `None` for a usable key and for a repo file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected: Option<KeyRejection>,
    /// For a repo file in a fleet, which content variant at its path this
    /// row is (spec § 6.8: repo files are a variant kind). `Only` for a
    /// key and on a single host.
    #[serde(default)]
    pub variant_selection: super::aggregate::VariantSelection,
}

/// Why the scan refused to store a key file a `gpgkey=` named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyRejection {
    /// No line begins with a PGP public key header.
    NotPgp,
    /// PGP private or secret key armor appears in it.
    PrivateKeyMaterial,
}

/// The PGP public key block header. A key file with a line that begins
/// with it, after optional spaces or tabs, is taken as a GPG key.
const PGP_PUBLIC_HEADER: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----";

/// Armor lines of PGP private key material. A key file holding any of them
/// is refused even when it also holds a public key block, since storing it
/// would carry the private key into the snapshot and the image.
const PGP_PRIVATE_ARMOR: [&str; 4] = [
    "-----BEGIN PGP PRIVATE KEY BLOCK-----",
    "-----END PGP PRIVATE KEY BLOCK-----",
    "-----BEGIN PGP SECRET KEY BLOCK-----",
    "-----END PGP SECRET KEY BLOCK-----",
];

impl KeyRejection {
    /// What the file is, completing "the scan did not store this file
    /// because it ...".
    pub fn because(self) -> &'static str {
        match self {
            Self::NotPgp => "is not a PGP public key",
            Self::PrivateKeyMaterial => "holds private key material",
        }
    }

    /// Why the scan refuses to store `content`, a key file a `gpgkey=`
    /// named, or `None` for a usable public key. The one classification
    /// the collector stores a key by and the load check holds a snapshot
    /// to.
    ///
    /// PGP private or secret key armor anywhere makes it
    /// [`PrivateKeyMaterial`](Self::PrivateKeyMaterial), even beside a
    /// valid public block. Otherwise it is usable when some line begins
    /// with the public key header after optional spaces or tabs: text
    /// before the header is allowed, since the stock
    /// `RPM-GPG-KEY-redhat-release` opens with prose, but a header inside
    /// a line is not. Anything else is [`NotPgp`](Self::NotPgp), which keeps
    /// an arbitrary host file out of the snapshot.
    pub fn of_content(content: &str) -> Option<Self> {
        if PGP_PRIVATE_ARMOR
            .iter()
            .any(|armor| content.contains(armor))
        {
            Some(Self::PrivateKeyMaterial)
        } else if content.lines().any(|line| {
            line.trim_start_matches([' ', '\t'])
                .starts_with(PGP_PUBLIC_HEADER)
        }) {
            None
        } else {
            Some(Self::NotPgp)
        }
    }

    /// The content a refused key is stored with, in its own entry and in
    /// every configuration row at its path: fixed text and the path, never
    /// the file's bytes.
    pub fn placeholder(self, path: &str) -> String {
        let what = match self {
            Self::NotPgp => "did not contain a PGP public key block",
            Self::PrivateKeyMaterial => "held PGP private key material",
        };
        format!("# REDACTED: file {what} (source: {path})")
    }
}

impl RepoFile {
    /// Whether this captured GPG key is the file a `gpgkey=` path names,
    /// written the way `RepoSectionDef::local_keys` gives it: its expanded
    /// path, or a literal path recorded in `gpgkey_references`, compared
    /// as written or as one [`Destination`](super::destination::Destination).
    ///
    /// The one place a section's key reference is matched to a captured
    /// key. In an aggregate one literal can name several keys (an EL9 and
    /// an EL10 host expand `$releasever_major` differently), and each of
    /// them matches.
    pub fn is_key_named_by(&self, gpgkey_path: &str) -> bool {
        use super::destination::Destination;
        if self.path == gpgkey_path || self.gpgkey_references.contains(gpgkey_path) {
            return true;
        }
        let Ok(wanted) = Destination::new(gpgkey_path) else {
            return false;
        };
        Destination::new(&self.path).is_ok_and(|d| d == wanted)
            || self
                .gpgkey_references
                .iter()
                .any(|r| Destination::new(r).is_ok_and(|d| d == wanted))
    }

    /// Why the scan leaves this key out of the export, when the reason is
    /// that the base image ships it. The one wording every surface uses.
    pub fn base_image_ships_reason(&self) -> Option<String> {
        self.shipped_by_base.as_ref().map(|package| {
            format!("the base image ships it ({package}, unmodified on the source host)")
        })
    }

    /// Whether the built image has this file at its path: the export
    /// copies it, or the base image already ships it.
    pub fn is_in_image(&self) -> bool {
        self.rejected.is_none()
            && (self.disposition.is_included() || self.shipped_by_base.is_some())
    }
}

/// A single package's file ownership entry: package name and owned paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOwnershipEntry {
    #[serde(default)]
    pub package_name: String,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InstalledGroup {
    #[serde(default)]
    pub name: String,
    /// The mandatory and default members of the group's definition that
    /// the host has installed.
    #[serde(default, alias = "packages")]
    pub members: Vec<String>,
    /// The optional members of the group's definition that the host has
    /// installed. `dnf group install` does not install them.
    #[serde(default)]
    pub optional_installed: Vec<String>,
    /// Whether the collector read the group's definition completely, and
    /// so whether these lists can be trusted to say what `dnf group
    /// install` installs. A snapshot written before it was recorded has
    /// none, which reads as [`GroupMembership::Unverified`].
    #[serde(default)]
    pub membership: GroupMembership,
}

/// The proof that an installed group's member lists are complete. Only a
/// verified group may render as one `dnf group install`: without the
/// proof, the group's selected members install by name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GroupMembership {
    /// Nothing proves the lists complete: `dnf group info` failed, did not
    /// describe the group, or printed a line the collector does not read,
    /// or the snapshot predates the proof, when `members` could also hold
    /// optional packages and leave out mandatory ones the host lacked.
    #[default]
    Unverified,
    /// `dnf group info` described the group and every line of its package
    /// lists parsed: `members` holds the mandatory and default packages
    /// the host has, `optional_installed` the optional ones, and
    /// `missing` the mandatory and default packages the host lacks, which
    /// `dnf group install` would add.
    Verified {
        #[serde(default)]
        missing: Vec<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RpmSection {
    #[serde(default)]
    pub packages_added: Vec<PackageEntry>,
    #[serde(default)]
    pub base_image_only: Vec<PackageEntry>,
    #[serde(default)]
    pub rpm_va: Vec<RpmVaEntry>,
    /// Whether `rpm -Va` ran to the end on this scan, so `rpm_va` is every
    /// file that does not verify. `false` when it failed, was killed, or
    /// did not run (an image-based host), and then an empty `rpm_va`
    /// proves nothing unmodified. Not in the snapshot: only the scan's
    /// later inspectors read it, through `RpmState::verification_results`.
    #[serde(skip)]
    pub rpm_va_complete: bool,
    /// How the collector's `dnf makecache` went, for the repo-less pass
    /// that runs after collection and asks the same metadata. Not in the
    /// snapshot: only that pass, in the same scan, reads it.
    #[serde(skip)]
    pub metadata_refresh: MetadataRefresh,
    #[serde(default)]
    pub repo_files: Vec<RepoFile>,
    #[serde(default)]
    pub gpg_keys: Vec<RepoFile>,
    #[serde(default)]
    pub version_changes: Vec<VersionChange>,
    /// Canonical `name.arch` identities for authoritative leaf packages.
    /// `None` means leaf classification was unavailable or degraded and
    /// downstream consumers must treat the snapshot as "leaf truth unavailable."
    pub leaf_packages: Option<Vec<String>>,
    /// Canonical `name.arch` identities for authoritative auto/transitive
    /// packages. This must be `None` whenever `leaf_packages` is `None`.
    pub auto_packages: Option<Vec<String>>,
    /// Maps authoritative leaf `name.arch` identities to their auto dependency
    /// `name.arch` identities: what the leaf pulled in on the source host,
    /// each conditional evaluated there and each `or` by its first operand
    /// present. When classification is unavailable or degraded, this must
    /// serialize as an empty object.
    #[serde(default)]
    pub leaf_dep_tree: serde_json::Value,
    /// Maps every authoritative leaf and auto `name.arch` identity to the
    /// added identities installing it certainly installs, leaves and auto
    /// packages alike, the package itself left out. Whatever the export
    /// installs brings these with it: a leaf, an auto package carried
    /// because it owns an enabled unit, or one an operator included.
    ///
    /// Only real requirements count: a capability exactly one installed
    /// package provides. A capability the base image or the package itself
    /// also provides needs no added package, and one several added
    /// packages provide is a choice dnf makes; those providers, and what
    /// they bring, are in `dep_alternatives` instead. The collector's dnf
    /// fallback cannot tell the two apart and records every entry empty.
    ///
    /// `None` whenever `auto_packages` is `None`. For an aggregate it maps
    /// each package the merge kept to what it certainly installs on every
    /// host with leaf data that has it, and is `None` when no host had
    /// leaf data.
    #[serde(default)]
    pub dep_closures: Option<BTreeMap<String, Vec<String>>>,
    /// Maps the same identities as `dep_closures` to the added identities
    /// installing it may install beyond its `dep_closures` entry: a
    /// provider dnf picks among several, and what that provider brings.
    /// A package in neither entry is never installed by it, which is what
    /// lets an absence claim rest on the two together.
    ///
    /// A leaf's `leaf_dep_tree` entry is within the auto part of its two
    /// entries joined, which also count what the image may install beyond
    /// what held on the host. Unlike it, these keep a dependency the
    /// operator also installed.
    ///
    /// `None` whenever `dep_closures` is. For an aggregate, each kept
    /// package's two entries joined across hosts, less its merged
    /// `dep_closures` entry.
    #[serde(default)]
    pub dep_alternatives: Option<BTreeMap<String, Vec<String>>>,
    /// The added `name.arch` identities, leaf and auto, with a requirement
    /// that may need a package the host did not have, sorted: a Requires
    /// that no installed package can satisfy in some branch the image may
    /// take (`(vendor-runtime unless local-switch)` with only
    /// `local-switch` installed), or a dependency line the collector could
    /// not read. The recorded closures name installed packages only, so
    /// they cannot show what such a package may need. The collector's dnf
    /// fallback reads no requirement and lists every identity.
    ///
    /// `None` whenever `dep_closures` is, and for an aggregate.
    #[serde(default)]
    pub unresolved_requirements: Option<Vec<String>>,
    #[serde(default)]
    pub module_streams: Vec<EnabledModuleStream>,
    #[serde(default)]
    pub version_locks: Vec<VersionLockEntry>,
    #[serde(default)]
    pub module_stream_conflicts: Vec<String>,
    pub baseline_module_streams: Option<std::collections::BTreeMap<String, String>>,
    pub versionlock_command_output: Option<String>,
    #[serde(default)]
    pub multiarch_packages: Vec<String>,
    #[serde(default)]
    pub duplicate_packages: Vec<String>,
    #[serde(default)]
    pub ostree_overrides: Vec<OstreePackageOverride>,
    #[serde(default)]
    pub ostree_removals: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_suppressed: Option<Vec<String>>,
    /// Number of hosts with authoritative leaf classification data.
    /// Only meaningful for aggregated snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaf_authority_hosts: Option<u32>,
    /// Total number of hosts in the aggregate.
    /// Only meaningful for aggregated snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaf_total_hosts: Option<u32>,
    /// File ownership data from `rpm -qa --queryformat '%{NAME}\t[%{FILENAMES}\n]'`.
    /// Each entry maps a package name to the filesystem paths it owns.
    #[serde(default)]
    pub file_ownership: Vec<FileOwnershipEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_groups: Option<Vec<InstalledGroup>>,
    /// The paths under `/etc`, `/opt` and `/usr/local` some package lists
    /// as `%ghost`, from the file-flags query. A package that lists a
    /// directory only as `%ghost` does not create it. Empty when the query
    /// failed, which the section's degraded reason says; a fleet holds the
    /// union of its hosts' sets.
    #[serde(default)]
    pub ghost_paths: BTreeSet<String>,
}

impl RpmSection {
    /// The repo files that stand for their path: on a single host every
    /// one, and in a fleet each path's selected variant, never an
    /// `Alternative` (spec § 6.8). What a repo file defines is read from
    /// these, so another host's version of a file does not add sections
    /// the shipped file lacks.
    pub fn selected_repo_files(&self) -> impl Iterator<Item = &RepoFile> {
        self.repo_files
            .iter()
            .filter(|f| f.variant_selection != super::aggregate::VariantSelection::Alternative)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Disposition;

    /// A key answers its own path and each recorded literal path; a
    /// snapshot without the field still loads, and an empty set is not
    /// written, so a key named literally serializes as it always did.
    #[test]
    fn a_key_is_named_by_its_path_or_a_recorded_reference() {
        const REFERENCE: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major";
        let key = RepoFile {
            path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10".into(),
            gpgkey_references: [REFERENCE.to_string()].into(),
            ..Default::default()
        };
        for (gpgkey_path, expected) in [
            ("/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10", true),
            (REFERENCE, true),
            ("/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9", false),
        ] {
            assert_eq!(key.is_key_named_by(gpgkey_path), expected, "{gpgkey_path}");
        }

        let json = serde_json::to_value(&key).unwrap();
        assert_eq!(json["gpgkey_references"], serde_json::json!([REFERENCE]));
        assert_eq!(serde_json::from_value::<RepoFile>(json).unwrap(), key);

        let literal = RepoFile {
            path: "/etc/pki/rpm-gpg/KEY".into(),
            ..Default::default()
        };
        let json = serde_json::to_value(&literal).unwrap();
        assert!(json.get("gpgkey_references").is_none(), "{json}");
        let old: RepoFile = serde_json::from_str(
            r#"{"path": "/etc/pki/rpm-gpg/KEY", "content": "", "is_default_repo": false}"#,
        )
        .unwrap();
        assert!(old.gpgkey_references.is_empty());
    }

    #[test]
    fn test_package_entry_roundtrip() {
        let entry = PackageEntry {
            name: "httpd".into(),
            epoch: "0".into(),
            version: "2.4.57".into(),
            release: "5.el9".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            disposition: Disposition::included(),
            source_repo: "appstream".into(),
            ..Default::default()
        };
        let json = serde_json::to_string(&entry).unwrap();
        let parsed: PackageEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(entry, parsed);
    }

    #[test]
    fn test_package_state_json_values() {
        assert_eq!(
            serde_json::to_string(&PackageState::Added).unwrap(),
            r#""added""#
        );
        assert_eq!(
            serde_json::to_string(&PackageState::BaseImageOnly).unwrap(),
            r#""base_image_only""#
        );
        assert_eq!(
            serde_json::to_string(&PackageState::LocalInstall).unwrap(),
            r#""local_install""#
        );
        assert_eq!(
            serde_json::to_string(&PackageState::NoRepo).unwrap(),
            r#""no_repo""#
        );
    }

    #[test]
    fn test_rpm_section_default_roundtrip() {
        let section = RpmSection::default();
        let json = serde_json::to_string(&section).unwrap();
        let parsed: RpmSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    #[test]
    fn test_rpm_section_with_data() {
        let section = RpmSection {
            packages_added: vec![PackageEntry {
                name: "vim-enhanced".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            version_changes: vec![VersionChange {
                name: "bash".into(),
                arch: "x86_64".into(),
                host_version: "5.2.26".into(),
                base_version: "5.2.15".into(),
                direction: VersionChangeDirection::Upgrade,
                ..Default::default()
            }],
            ..Default::default()
        };
        let json = serde_json::to_string_pretty(&section).unwrap();
        let parsed: RpmSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    #[test]
    fn test_rpm_section_leaf_metadata_preserves_canonical_package_ids() {
        let section = RpmSection {
            leaf_packages: Some(vec!["vim.x86_64".into()]),
            auto_packages: Some(vec!["glibc.x86_64".into(), "ncurses.x86_64".into()]),
            leaf_dep_tree: serde_json::json!({
                "vim.x86_64": ["glibc.x86_64", "ncurses.x86_64"]
            }),
            ..Default::default()
        };

        let json = serde_json::to_value(&section).unwrap();
        assert_eq!(json["leaf_packages"], serde_json::json!(["vim.x86_64"]));
        assert_eq!(
            json["auto_packages"],
            serde_json::json!(["glibc.x86_64", "ncurses.x86_64"])
        );
        assert_eq!(
            json["leaf_dep_tree"],
            serde_json::json!({"vim.x86_64": ["glibc.x86_64", "ncurses.x86_64"]})
        );
    }

    #[test]
    fn test_baseline_suppressed_roundtrip() {
        let rpm = RpmSection {
            baseline_suppressed: Some(vec!["kernel.x86_64".into(), "dosfstools.x86_64".into()]),
            ..Default::default()
        };
        let json = serde_json::to_value(&rpm).unwrap();
        assert_eq!(
            json["baseline_suppressed"],
            serde_json::json!(["kernel.x86_64", "dosfstools.x86_64"])
        );
    }

    #[test]
    fn test_baseline_suppressed_none_when_absent() {
        let json = r#"{"packages_added":[],"version_changes":[],"leaf_dep_tree":{}}"#;
        let parsed: RpmSection = serde_json::from_str(json).unwrap();
        assert!(parsed.baseline_suppressed.is_none());
    }

    #[test]
    fn test_baseline_suppressed_some_empty_when_baseline_exists_but_nothing_suppressed() {
        let rpm = RpmSection {
            baseline_suppressed: Some(Vec::new()),
            ..Default::default()
        };
        let json = serde_json::to_value(&rpm).unwrap();
        assert_eq!(json["baseline_suppressed"], serde_json::json!([]));
    }

    #[test]
    fn test_rpm_section_leaf_metadata_serializes_unavailable_classification() {
        let section = RpmSection {
            leaf_packages: None,
            auto_packages: None,
            leaf_dep_tree: serde_json::json!({}),
            ..Default::default()
        };

        let json = serde_json::to_value(&section).unwrap();
        assert_eq!(json["leaf_packages"], serde_json::Value::Null);
        assert_eq!(json["auto_packages"], serde_json::Value::Null);
        assert_eq!(json["leaf_dep_tree"], serde_json::json!({}));
    }

    #[test]
    fn test_installed_group_roundtrip() {
        let group = InstalledGroup {
            name: "Container Management".into(),
            members: vec!["podman".into(), "buildah".into(), "skopeo".into()],
            ..Default::default()
        };
        let json = serde_json::to_string(&group).unwrap();
        let parsed: InstalledGroup = serde_json::from_str(&json).unwrap();
        assert_eq!(group, parsed);
    }

    #[test]
    fn installed_group_new_fields_round_trip() {
        let group = InstalledGroup {
            name: "Container Management".into(),
            members: vec!["podman".into(), "buildah".into()],
            optional_installed: vec!["python3-podman".into()],
            membership: crate::types::rpm::GroupMembership::Verified { missing: vec![] },
        };
        let json = serde_json::to_string(&group).unwrap();
        let back: InstalledGroup = serde_json::from_str(&json).unwrap();
        assert_eq!(back.name, "Container Management");
        assert_eq!(back.members, vec!["podman", "buildah"]);
        assert_eq!(back.optional_installed, vec!["python3-podman"]);
    }

    #[test]
    fn installed_group_old_format_loads_via_alias() {
        // Old snapshots use "packages" instead of "members"
        let json = r#"{"name":"Dev Tools","packages":["gcc","make"]}"#;
        let group: InstalledGroup = serde_json::from_str(json).unwrap();
        assert_eq!(group.members, vec!["gcc", "make"]);
        assert!(group.optional_installed.is_empty());
    }

    #[test]
    fn test_rpm_section_installed_groups_none_vs_empty() {
        let section_none = RpmSection {
            ..Default::default()
        };
        let json_none = serde_json::to_string(&section_none).unwrap();
        let parsed_none: RpmSection = serde_json::from_str(&json_none).unwrap();
        assert!(parsed_none.installed_groups.is_none());

        let section_empty = RpmSection {
            installed_groups: Some(vec![]),
            ..Default::default()
        };
        let json_empty = serde_json::to_string(&section_empty).unwrap();
        let parsed_empty: RpmSection = serde_json::from_str(&json_empty).unwrap();
        assert_eq!(parsed_empty.installed_groups, Some(vec![]));
    }
}
