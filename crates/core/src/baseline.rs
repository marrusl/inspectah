//! Base image resolution and baseline snapshot types for Phase 6.
//!
//! This module defines:
//! - Resolution strategies for discovering the base image reference
//! - Baseline package data extracted from the base image
//! - Target image identity (canonical ref + strategy)
//! - The supported source releases and the same-major target rule
//!   ([`ScanRefusal`])

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::types::account_name::AccountName;
use crate::types::destination::Destination;
use crate::types::os::OsRelease;
use crate::types::ownership::Mode;
use crate::types::selinux::{CilDigest, FcontextRule, SelinuxMode};
use crate::types::units::{UnitAction, UnitState};

/// Strategy used to resolve the base image reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolutionStrategy {
    /// User provided via --base-image CLI flag
    CliOverride,
    /// Extracted from /usr/share/ublue-os/image-info.json
    UniversalBlue,
    /// Extracted from bootc status
    BootcStatus,
    /// Extracted from /usr/lib/fedora-atomic-desktop/image-info.json
    FedoraAtomicDesktop,
    /// Derived from /etc/os-release (RHEL only, last resort)
    OsRelease,
}

/// Raw base image resolution result before normalization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseImageResolution {
    pub image_ref: String,
    pub strategy: ResolutionStrategy,
}

/// Normalized, validated container image reference.
///
/// Guarantees:
/// - Not empty
/// - No invalid characters
/// - Fully qualified (registry/namespace/image:tag or @digest)
/// - Not a local-only reference (localhost:*, unix:*)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NormalizedImageRef {
    ref_string: String,
}

impl NormalizedImageRef {
    /// Construct from a pre-validated string.
    ///
    /// Caller must ensure the string passed validation.
    pub fn from_validated(s: String) -> Self {
        Self { ref_string: s }
    }

    /// Access the normalized reference as a string slice.
    pub fn as_str(&self) -> &str {
        &self.ref_string
    }
}

impl fmt::Display for NormalizedImageRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.ref_string)
    }
}

/// A single package entry in the baseline snapshot.
///
/// Represents a package NEVRA (Name-Epoch-Version-Release-Arch).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaselinePackageEntry {
    pub name: String,
    pub epoch: Option<String>,
    pub version: String,
    pub release: String,
    pub arch: String,
}

/// What the scan read from the base image's container.
///
/// Every field is read in the same container run as `packages`; a failed
/// read fails the whole extraction, and the scan with it, so a snapshot
/// has all of these. The base facts are required on the wire for the same
/// reason. Does NOT store the image ref — that lives in
/// `TargetImageIdentity`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaselineData {
    pub image_digest: String,
    pub packages: BTreeMap<String, BaselinePackageEntry>,
    pub extracted_at: String,
    /// The base's `/etc/os-release`, parsed as the host's is.
    pub release: OsRelease,
    /// Every account `getent passwd` and `getent group` list in the base.
    pub accounts: BaseAccounts,
    /// Directories and directory links under `/etc`, `/opt` and
    /// `/usr/local`, and the directory links at the top of the filesystem
    /// (`/srv`, `/root`, ...), as the container shows them: the last
    /// layer's metadata.
    pub paths: BTreeMap<Destination, BasePath>,
    /// `install_weak_deps` from the base's `/etc/dnf/dnf.conf`; `true`
    /// when the key is absent, dnf 4's default.
    pub installs_weak_deps: bool,
    /// The base's SELinux configuration and local policy store.
    pub selinux: BaseSelinux,
    /// The settings the base's `/etc/locale.conf` holds; empty when it has
    /// none.
    pub locale: crate::locale::LocaleSettings,
}

impl BaselineData {
    /// The base's release for the `FROM` comment: `"RHEL 10.2"` when `ID`
    /// is `rhel`, otherwise `"<NAME> <VERSION_ID>"`.
    pub fn release_label(&self) -> String {
        self.release.release_label()
    }

    /// The base's major release, named as [`Self::release_label`] names
    /// the release: `"RHEL 10"` for RHEL 10.2.
    pub fn release_major_label(&self) -> String {
        self.release.release_major_label()
    }

    /// The bare `%{NAME}` of every package the base ships, once each.
    pub fn package_names(&self) -> BTreeSet<&str> {
        self.packages
            .values()
            .map(|pkg| pkg.name.as_str())
            .collect()
    }

    /// The architecture the base is built for: the one most of its packages
    /// have, `noarch` aside. A base is pulled for the host it is compared
    /// with, and the snapshot records the host's architecture nowhere else.
    /// `None` when no package has one or two are equally common.
    pub fn native_arch(&self) -> Option<&str> {
        dominant_arch(self.packages.values().map(|pkg| pkg.arch.as_str()))
    }
}

/// Whether an rpm `%{ARCH}` names a machine: not `noarch`, and not the
/// `(none)` or empty value of a header that records none.
pub fn is_hardware_arch(arch: &str) -> bool {
    !matches!(arch, "" | "noarch" | "(none)")
}

/// The most common of `arches` that names a machine; `None` when none does
/// or two are equally common.
pub(crate) fn dominant_arch<'a>(arches: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for arch in arches.filter(|arch| is_hardware_arch(arch)) {
        *counts.entry(arch).or_default() += 1;
    }
    let most = counts.values().copied().max()?;
    let mut leaders = counts.into_iter().filter(|(_, count)| *count == most);
    let (arch, _) = leaders.next()?;
    leaders.next().is_none().then_some(arch)
}

/// The accounts the base image lists, each with its numeric id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseAccounts {
    /// `getent passwd`: user name to uid.
    pub users: BTreeMap<AccountName, u32>,
    /// `getent group`: group name to gid.
    pub groups: BTreeMap<AccountName, u32>,
    /// `getent passwd`: user name to the shell and home the base gives it,
    /// for every name in `users`.
    pub logins: BTreeMap<AccountName, BaseLogin>,
    /// `getent group`: group name to the members it lists, for every
    /// name in `groups`.
    pub members: BTreeMap<AccountName, Vec<String>>,
}

/// The shell and home the base gives a user, as `getent passwd` prints
/// them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseLogin {
    pub shell: String,
    pub home: String,
}

/// One path in the base. A path is a real directory or a link to one,
/// never both, so the map holds one enum rather than two sets that could
/// overlap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BasePath {
    /// A real directory, with its mode and numeric owner and group.
    Directory { mode: Mode, uid: u32, gid: u32 },
    /// A symbolic link that resolves to a directory, with the link's text
    /// as `find -printf %l` prints it (`var/srv`, not resolved).
    DirectoryLink { target: String },
}

/// What the base's packages and builders changed on top of its packaged
/// policy, read from the store `semanage.conf`'s `store-root` names.
///
/// An absent file is none of its kind, and an absent or incomplete
/// `/etc/selinux/config` is `None` in the field it would fill; a read that
/// fails fails the whole extraction, like every other base fact.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BaseSelinux {
    /// `SELINUX=` in the base's /etc/selinux/config. `None`: no file, or
    /// no line naming a mode.
    pub configured: Option<SelinuxMode>,
    /// `SELINUXTYPE=` in the same file. `None` when absent.
    pub policy_type: Option<String>,
    /// Every `selinux=` and `enforcing=` in the `kargs` of the base's
    /// /usr/lib/bootc/kargs.d/*.toml, any architecture, in file order.
    pub kernel_args: Vec<String>,
    /// `booleans.local`.
    pub booleans: BTreeMap<String, bool>,
    /// `file_contexts.local` and `file_contexts.subs`, parsed by the host's
    /// parsers (`parse_file_contexts_local_line`, `_subs_line`).
    pub fcontext_rules: Vec<FcontextRule>,
    /// `file_contexts.subs_dist`: the policy's own equivalences, subject to
    /// target.
    pub policy_equivalences: BTreeMap<String, String>,
    /// `ports.local`.
    pub port_labels: BTreeSet<PortLabelKey>,
    /// The module inventory every carried module's name is checked
    /// against (decision 19), by name: each name whose copy in effect is at
    /// a local priority, permissive domains and the generated
    /// `extra_varrun` and `extra_binsbin` included, and each name in
    /// `modules/disabled/`, at whatever priority.
    pub modules: BTreeMap<String, BaseModule>,
}

/// One entry of the base's module inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseModule {
    /// In effect at a local priority: the SHA-256 of that copy's
    /// decompressed CIL.
    Local(CilDigest),
    /// Turned off with `semodule -d`; installing the name keeps it off.
    Disabled,
}

/// A port label the base's `ports.local` sets: what decides whether a
/// host's port label is one the base already holds.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PortLabelKey {
    pub protocol: String,
    /// One port or a `low-high` range, as `ports.local` writes it.
    pub port: String,
    /// The type the label gives the port, written `type` as a host port
    /// label's is.
    #[serde(rename = "type")]
    pub label_type: String,
}

/// Canonical target image identity for the entire system.
///
/// Stores the normalized image reference and the strategy used to resolve it.
/// This is the single authoritative source for "what base image are we scanning?"
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetImageIdentity {
    pub image_ref: String,
    pub strategy: ResolutionStrategy,
}

/// Universal Blue metadata from /usr/share/ublue-os/image-info.json.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UblueMetadata {
    #[serde(rename = "image-ref")]
    pub image_ref: Option<String>,
    #[serde(rename = "image-tag")]
    pub image_tag: Option<String>,
    #[serde(rename = "image-name")]
    pub image_name: Option<String>,
    #[serde(rename = "image-vendor")]
    pub image_vendor: Option<String>,
}

/// A unit a stock install leaves away from its preset with no administrator
/// involved, and the state it is left in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StockStateEntry {
    pub unit: &'static str,
    pub state: UnitState,
}

/// Units a stock install leaves away from their preset, each in the state
/// it is left in (§ 7.4 of the units spec). A unit on the list, in the
/// listed state, gets an inventory entry and no state change, so the scan
/// does not carry a `disable` nobody chose.
pub const STOCK_STATE: &[StockStateEntry] = &[
    // Disabled against an `enable` preset on a stock RHEL 9 host (measured).
    StockStateEntry {
        unit: "remote-cryptsetup.target",
        state: UnitState::Disabled,
    },
];

/// Units the target needs to boot or update, so inspectah never carries a
/// `disable` or `mask` of one (§ 10.3 of the units spec). A trailing `*`
/// matches any rest of the name; any other entry is a whole name.
pub const TARGET_NEEDED_UNITS: &[&str] = &["bootc-*", "ostree-*", "systemd-remount-fs.service"];

/// The unit the bootc base images mount `/tmp` from, through a
/// `local-fs.target.wants` link they ship. A mask of it is never carried
/// (§ 10.3); its `enable` and `disable` are.
pub const TMP_MOUNT: &str = "tmp.mount";

/// Why § 10.3 refuses a command, as the FIXME says it after the unit's
/// state on the source host.
pub const TARGET_NEEDS_UNIT: &str = "the image needs this unit";

/// Whether `unit` is on [`TARGET_NEEDED_UNITS`].
pub fn is_target_needed_unit(unit: &str) -> bool {
    TARGET_NEEDED_UNITS
        .iter()
        .any(|entry| match entry.strip_suffix('*') {
            Some(prefix) => unit.starts_with(prefix),
            None => unit == *entry,
        })
}

/// Whether the image cannot take `action` on `unit` (§ 10.3, rule 3 of
/// § 10.2): a `disable` or `mask` of a unit on [`TARGET_NEEDED_UNITS`], or
/// a `mask` of [`TMP_MOUNT`]. An `enable` is always carried.
pub fn target_needs_unit(unit: &str, action: UnitAction) -> bool {
    match action {
        UnitAction::Enable => false,
        UnitAction::Disable => is_target_needed_unit(unit),
        UnitAction::Mask => is_target_needed_unit(unit) || unit == TMP_MOUNT,
    }
}

/// The tag a RHEL host's default base image uses (spec decision 5).
pub const RHEL_BOOTC_TAG: &str = "latest";

/// The first Fedora release inspectah takes as a source: Fedora 41 and
/// later have a bootc base.
pub const FEDORA_BOOTC_MIN: u32 = 41;

/// Errors during base image resolution.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolutionError {
    MalformedUblueMetadata { path: String, reason: String },
    UnknownDistro { id: String },
    NoResolution(String),
}

impl fmt::Display for ResolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedUblueMetadata { path, reason } => {
                write!(f, "malformed ublue metadata at {}: {}", path, reason)
            }
            Self::UnknownDistro { id } => write!(f, "unknown distro: {}", id),
            Self::NoResolution(msg) => write!(f, "no resolution: {}", msg),
        }
    }
}

impl std::error::Error for ResolutionError {}

// ---------------------------------------------------------------------------
// Supported source releases and same-major targets
// ---------------------------------------------------------------------------

/// The distro of a source release the scan refuses, which picks the
/// advice in the refusal's sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceDistro {
    /// RHEL before 9: the way forward is a Leapp upgrade.
    Rhel,
    /// CentOS Stream before 9.
    Centos,
    /// Fedora before [`FEDORA_BOOTC_MIN`].
    Fedora,
}

/// Why the scan stops before collecting anything: tagged `kind` with its
/// wire name, its fields typed, its sentence in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScanRefusal {
    /// The host runs a release inspectah does not take as a source: RHEL
    /// or CentOS Stream before 9, or Fedora before [`FEDORA_BOOTC_MIN`].
    SourceReleaseUnsupported {
        /// The host's release, for example `"RHEL 8.10"`.
        source_release: String,
        distro: SourceDistro,
    },
    /// The target base image is not the host's major release. inspectah
    /// compares a host only with a base of its own major release.
    TargetMajorMismatch {
        /// The normalized target image reference.
        target_image: String,
        /// The target's release, for example `"RHEL 10.2"`; absent when
        /// the base's `VERSION_ID` names no major release.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_release: Option<String>,
        /// The host's release, for example `"RHEL 9.8"`.
        source_release: String,
        /// The host's major release, for example `"RHEL 9"`.
        source_major: String,
    },
}

impl fmt::Display for ScanRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::catalog::sentence(self))
    }
}

impl std::error::Error for ScanRefusal {}

/// Refuse a host whose release inspectah does not take as a source. Runs
/// before the target is resolved, so nothing is pulled, and a
/// `--base-image` does not bypass it.
pub fn check_source_release(source: &OsRelease) -> Result<(), ScanRefusal> {
    let (distro, floor) = match source.id.as_str() {
        "rhel" => (SourceDistro::Rhel, EL_SOURCE_MIN),
        "centos" => (SourceDistro::Centos, EL_SOURCE_MIN),
        "fedora" => (SourceDistro::Fedora, FEDORA_BOOTC_MIN),
        _ => return Ok(()),
    };
    if source.major().is_some_and(|major| major >= floor) {
        return Ok(());
    }
    Err(ScanRefusal::SourceReleaseUnsupported {
        source_release: source.release_label(),
        distro,
    })
}

/// Refuse a target whose reference names a major release other than the
/// host's, before it is pulled. Only the bootc base images' own naming is
/// read (`rhel<N>/rhel-bootc`, `centos-bootc:stream<N>`,
/// `fedora-bootc:<N>`); any other reference passes here and is checked by
/// [`check_target_release`] once the base is read.
pub fn check_target_ref(source: &OsRelease, image_ref: &str) -> Result<(), ScanRefusal> {
    let Some((target_major, target_release)) = major_named_by_ref(image_ref) else {
        return Ok(());
    };
    match source.major() {
        Some(major) if major != target_major => {
            Err(mismatch(source, image_ref, Some(target_release)))
        }
        _ => Ok(()),
    }
}

/// Refuse a base whose `/etc/os-release` is not the host's major release,
/// or names none.
pub fn check_target_release(
    source: &OsRelease,
    image_ref: &str,
    base: &OsRelease,
) -> Result<(), ScanRefusal> {
    match (source.major(), base.major()) {
        (Some(host), Some(target)) if host == target => Ok(()),
        (_, Some(_)) => Err(mismatch(source, image_ref, Some(base.release_label()))),
        (_, None) => Err(mismatch(source, image_ref, None)),
    }
}

/// The first major release of RHEL and CentOS Stream with a bootc base.
const EL_SOURCE_MIN: u32 = 9;

fn mismatch(source: &OsRelease, image_ref: &str, target_release: Option<String>) -> ScanRefusal {
    ScanRefusal::TargetMajorMismatch {
        target_image: image_ref.to_string(),
        target_release,
        source_release: source.release_label(),
        source_major: source.release_major_label(),
    }
}

/// The major release a bootc base image's own reference names, with its
/// label: `rhel10/rhel-bootc` is RHEL 10, `centos-bootc:stream10` CentOS
/// Stream 10, `fedora-bootc:42` Fedora 42. `None` for any other name, or
/// a tag that is not a release (`fedora-bootc:latest`).
fn major_named_by_ref(image_ref: &str) -> Option<(u32, String)> {
    let without_digest = image_ref.split('@').next().unwrap_or(image_ref);
    let (repo, tag) = match without_digest.rfind(':') {
        Some(colon) if !without_digest[colon..].contains('/') => {
            (&without_digest[..colon], Some(&without_digest[colon + 1..]))
        }
        _ => (without_digest, None),
    };
    let mut segments = repo.rsplit('/');
    let image = segments.next()?;
    let namespace = segments.next().unwrap_or_default();
    let major = |digits: &str| digits.parse::<u32>().ok();
    match image {
        "rhel-bootc" => {
            let n = major(namespace.strip_prefix("rhel")?)?;
            Some((n, format!("RHEL {n}")))
        }
        "centos-bootc" => {
            let n = major(tag?.strip_prefix("stream")?)?;
            Some((n, format!("CentOS Stream {n}")))
        }
        "fedora-bootc" => {
            let n = major(tag?)?;
            Some((n, format!("Fedora {n}")))
        }
        _ => None,
    }
}

/// Errors during image reference normalization.
#[derive(Debug, Clone, PartialEq)]
pub enum NormalizationError {
    Empty,
    InvalidCharacters(String),
    NotFullyQualified(String),
    LocalOnly(String),
}

impl fmt::Display for NormalizationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "image reference is empty"),
            Self::InvalidCharacters(s) => write!(f, "invalid characters in reference: {}", s),
            Self::NotFullyQualified(s) => write!(f, "reference not fully qualified: {}", s),
            Self::LocalOnly(s) => write!(f, "local-only reference not allowed: {}", s),
        }
    }
}

impl std::error::Error for NormalizationError {}

// ---------------------------------------------------------------------------
// Transport prefixes stripped from UBlue image-ref values
// ---------------------------------------------------------------------------

const TRANSPORT_PREFIXES: &[&str] = &[
    "ostree-image-signed:docker://",
    "docker://",
    "containers-storage:",
];

/// Known Fedora Atomic desktop variant IDs.
const FEDORA_ATOMIC_DESKTOP_VARIANTS: &[&str] = &[
    "silverblue",
    "kinoite",
    "sway-atomic",
    "budgie-atomic",
    "cosmic-atomic",
    "lxqt-atomic",
    "xfce-atomic",
];

/// UBlue metadata path.
pub const UBLUE_METADATA_PATH: &str = "/usr/share/ublue-os/image-info.json";

// ---------------------------------------------------------------------------
// Base image resolution
// ---------------------------------------------------------------------------

/// Strip known container transport prefixes from a reference string.
fn strip_transport_prefix(s: &str) -> &str {
    for prefix in TRANSPORT_PREFIXES {
        if let Some(rest) = s.strip_prefix(prefix) {
            return rest;
        }
    }
    s
}

/// Check whether a reference has a tag (`:` after the last `/`).
fn ref_has_tag(r: &str) -> bool {
    match r.rfind('/') {
        Some(slash_pos) => r[slash_pos..].contains(':'),
        None => r.contains(':'),
    }
}

/// Resolve the base image reference from available sources.
///
/// Resolution chain (first match wins):
/// 1. CLI override → `CliOverride`
/// 2. UBlue metadata → `UniversalBlue`
/// 3. bootc status ref → `BootcStatus`
/// 4. Fedora Atomic desktop (variant in known set) → `FedoraAtomicDesktop`
/// 5. os-release mapping → `OsRelease`
pub fn resolve_base_image(
    os_release: &OsRelease,
    ublue: Option<&UblueMetadata>,
    bootc_status_ref: Option<&str>,
    cli_override: Option<&str>,
) -> Result<BaseImageResolution, ResolutionError> {
    // 1. CLI override
    if let Some(override_ref) = cli_override
        && !override_ref.is_empty()
    {
        return Ok(BaseImageResolution {
            image_ref: override_ref.to_string(),
            strategy: ResolutionStrategy::CliOverride,
        });
    }

    // 2. UBlue metadata
    if let Some(ub) = ublue {
        return resolve_ublue(ub);
    }

    // 3. bootc status
    if let Some(bref) = bootc_status_ref
        && !bref.is_empty()
    {
        return Ok(BaseImageResolution {
            image_ref: bref.to_string(),
            strategy: ResolutionStrategy::BootcStatus,
        });
    }

    // 4. Fedora Atomic desktop
    if os_release.id == "fedora"
        && !os_release.variant_id.is_empty()
        && FEDORA_ATOMIC_DESKTOP_VARIANTS.contains(&os_release.variant_id.as_str())
    {
        let image_ref = format!(
            "quay.io/fedora-ostree-desktops/{}:{}",
            os_release.variant_id, os_release.version_id
        );
        return Ok(BaseImageResolution {
            image_ref,
            strategy: ResolutionStrategy::FedoraAtomicDesktop,
        });
    }

    // 5. os-release mapping
    resolve_from_os_release(os_release)
}

/// Resolve a UBlue metadata struct to a base image reference.
fn resolve_ublue(ub: &UblueMetadata) -> Result<BaseImageResolution, ResolutionError> {
    // Path A: image-ref present
    if let Some(ref raw_ref) = ub.image_ref
        && !raw_ref.is_empty()
    {
        let stripped = strip_transport_prefix(raw_ref);
        if ref_has_tag(stripped) {
            // Already tagged — use as-is
            return Ok(BaseImageResolution {
                image_ref: stripped.to_string(),
                strategy: ResolutionStrategy::UniversalBlue,
            });
        }
        // Tagless — need image-tag to combine
        if let Some(ref tag) = ub.image_tag
            && !tag.is_empty()
        {
            return Ok(BaseImageResolution {
                image_ref: format!("{}:{}", stripped, tag),
                strategy: ResolutionStrategy::UniversalBlue,
            });
        }
        // Tagless ref without image-tag → fail closed
        return Err(ResolutionError::MalformedUblueMetadata {
            path: UBLUE_METADATA_PATH.to_string(),
            reason: "image-ref has no tag and no image-tag field".to_string(),
        });
    }

    // Path B: no image-ref — synthesize from vendor/name/tag
    let vendor = ub.image_vendor.as_deref().unwrap_or("");
    let name = ub.image_name.as_deref().unwrap_or("");
    let tag = ub.image_tag.as_deref().unwrap_or("");

    if !vendor.is_empty() && !name.is_empty() && !tag.is_empty() {
        return Ok(BaseImageResolution {
            image_ref: format!("ghcr.io/{}/{}:{}", vendor, name, tag),
            strategy: ResolutionStrategy::UniversalBlue,
        });
    }

    // Missing fields → fail closed
    Err(ResolutionError::MalformedUblueMetadata {
        path: UBLUE_METADATA_PATH.to_string(),
        reason: "missing required fields for synthesis (need vendor, name, tag)".to_string(),
    })
}

/// Map os-release fields to a base image. RHEL gets the `:latest` tag of
/// the host's major release, so the image follows each new minor release;
/// the `FROM` comment records the minor and digest the scan checked
/// against. CentOS Stream and Fedora keep their release. A release with no
/// bootc base never gets here: [`check_source_release`] refuses it first.
fn resolve_from_os_release(os_release: &OsRelease) -> Result<BaseImageResolution, ResolutionError> {
    let id = os_release.id.as_str();
    let version_id = os_release.version_id.as_str();
    let major = version_id.split('.').next().unwrap_or("");

    match id {
        "rhel" => Ok(BaseImageResolution {
            image_ref: format!(
                "registry.redhat.io/rhel{}/rhel-bootc:{}",
                major, RHEL_BOOTC_TAG
            ),
            strategy: ResolutionStrategy::OsRelease,
        }),
        "centos" => Ok(BaseImageResolution {
            image_ref: format!("quay.io/centos-bootc/centos-bootc:stream{}", major),
            strategy: ResolutionStrategy::OsRelease,
        }),
        "fedora" => Ok(BaseImageResolution {
            image_ref: format!("quay.io/fedora/fedora-bootc:{}", major),
            strategy: ResolutionStrategy::OsRelease,
        }),
        _ => Err(ResolutionError::UnknownDistro { id: id.to_string() }),
    }
}

// ---------------------------------------------------------------------------
// Image reference normalization
// ---------------------------------------------------------------------------

/// Shell metacharacters that are forbidden in container image references.
const SHELL_METACHARACTERS: &[char] = &[
    '$', '`', '|', ';', '&', '(', ')', '{', '}', '<', '>', '\n', '\r', '!', '#',
];

/// Normalize and validate a container image reference.
///
/// Validation rules (in order):
/// 1. Non-empty, no whitespace, no shell metacharacters
/// 2. Strip known transport prefixes
/// 3. Reject localhost/ and post-strip containers-storage (local-only)
/// 4. Must be fully qualified (registry hostname contains . or :)
/// 5. If @ present → digest ref, preserve as-is
/// 6. If tag present → preserve
/// 7. No tag, no digest → append :latest
///
/// Returns a `NormalizedImageRef` guaranteed to be:
/// - Non-empty
/// - Free of invalid characters
/// - Fully qualified (registry/namespace/image:tag or @digest)
/// - Not a local-only reference
pub fn normalize_image_ref(raw: &str) -> Result<NormalizedImageRef, NormalizationError> {
    // 1. Non-empty
    if raw.is_empty() {
        return Err(NormalizationError::Empty);
    }

    // 1. No whitespace
    if raw.chars().any(|c| c.is_whitespace()) {
        return Err(NormalizationError::InvalidCharacters(raw.to_string()));
    }

    // 1. No shell metacharacters
    if raw.chars().any(|c| SHELL_METACHARACTERS.contains(&c)) {
        return Err(NormalizationError::InvalidCharacters(raw.to_string()));
    }

    // 2. Strip known transport prefixes
    let working = strip_transport_prefix(raw);

    // 3. Reject localhost/ without port (local-only)
    if working.starts_with("localhost/") {
        return Err(NormalizationError::LocalOnly(working.to_string()));
    }

    // 3. Reject post-strip containers-storage (local-only)
    // containers-storage: prefix was stripped, but the ref itself is local
    if raw.starts_with("containers-storage:") {
        return Err(NormalizationError::LocalOnly(working.to_string()));
    }

    // 4. Must be fully qualified: first component (before first /) must contain . or :
    // This validates it as a registry hostname, not a short name like "foo/bar:tag"
    // If there's no '/', the ref is definitely not fully qualified
    if !working.contains('/') {
        return Err(NormalizationError::NotFullyQualified(working.to_string()));
    }
    let first_component = working.split('/').next().unwrap_or("");
    if !first_component.contains('.') && !first_component.contains(':') {
        return Err(NormalizationError::NotFullyQualified(working.to_string()));
    }

    // 5. If @ present → digest ref, preserve as-is
    if working.contains('@') {
        return Ok(NormalizedImageRef::from_validated(working.to_string()));
    }

    // 6. If tag present → preserve
    if ref_has_tag(working) {
        return Ok(NormalizedImageRef::from_validated(working.to_string()));
    }

    // 7. No tag, no digest → append :latest
    let normalized = format!("{}:latest", working);
    Ok(NormalizedImageRef::from_validated(normalized))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names_are_plain_names_once_each() {
        let mut base = crate::test_support::test_base();
        base.packages = crate::test_support::base_packages(["firewalld", "systemd"]);
        let mut i686 = base.packages["systemd.x86_64"].clone();
        i686.arch = "i686".into();
        base.packages.insert("systemd.i686".into(), i686);
        assert_eq!(
            base.package_names(),
            BTreeSet::from(["firewalld", "systemd"])
        );
    }

    #[test]
    fn native_arch_is_the_most_common_hardware_architecture() {
        let base_of = |arches: &[&str]| {
            let mut base = crate::test_support::test_base();
            let entry = crate::test_support::base_packages(["pkg"])["pkg.x86_64"].clone();
            base.packages = arches
                .iter()
                .enumerate()
                .map(|(i, arch)| {
                    let mut pkg = entry.clone();
                    pkg.name = format!("pkg{i}");
                    pkg.arch = arch.to_string();
                    (format!("{}.{arch}", pkg.name), pkg)
                })
                .collect();
            base
        };
        for (arches, want) in [
            (&["x86_64", "i686", "x86_64"][..], Some("x86_64")),
            (&["noarch", "noarch", "aarch64"], Some("aarch64")),
            (&["noarch", "(none)", ""], None),
            (&["x86_64", "i686"], None),
            (&[], None),
        ] {
            assert_eq!(base_of(arches).native_arch(), want, "{arches:?}");
        }
    }

    #[test]
    fn release_label_names_rhel_short_and_others_by_name() {
        let label = |id: &str, name: &str, version_id: &str| {
            BaselineData {
                image_digest: String::new(),
                packages: BTreeMap::new(),
                extracted_at: String::new(),
                release: OsRelease {
                    id: id.into(),
                    name: name.into(),
                    version_id: version_id.into(),
                    ..Default::default()
                },
                accounts: BaseAccounts::default(),
                paths: BTreeMap::new(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            }
            .release_label()
        };
        assert_eq!(
            label("rhel", "Red Hat Enterprise Linux", "10.2"),
            "RHEL 10.2"
        );
        assert_eq!(label("centos", "CentOS Stream", "10"), "CentOS Stream 10");
        assert_eq!(label("fedora", "Fedora Linux", "43"), "Fedora Linux 43");
    }

    #[test]
    fn base_path_wire_form() {
        let directory = BasePath::Directory {
            mode: Mode::new(0o2775).unwrap(),
            uid: 0,
            gid: 993,
        };
        assert_eq!(
            serde_json::to_value(&directory).unwrap(),
            serde_json::json!({"kind": "directory", "mode": "2775", "uid": 0, "gid": 993})
        );
        let link = BasePath::DirectoryLink {
            target: "var/roothome".into(),
        };
        assert_eq!(
            serde_json::to_value(&link).unwrap(),
            serde_json::json!({"kind": "directory_link", "target": "var/roothome"})
        );
    }

    #[test]
    fn baseline_data_serde_roundtrip() {
        let mut packages = BTreeMap::new();
        packages.insert(
            "glibc".to_string(),
            BaselinePackageEntry {
                name: "glibc".to_string(),
                epoch: Some("0".to_string()),
                version: "2.34".to_string(),
                release: "100.el9".to_string(),
                arch: "x86_64".to_string(),
            },
        );
        packages.insert(
            "kernel".to_string(),
            BaselinePackageEntry {
                name: "kernel".to_string(),
                epoch: None,
                version: "5.14.0".to_string(),
                release: "503.el9".to_string(),
                arch: "x86_64".to_string(),
            },
        );

        let baseline = BaselineData {
            image_digest: "sha256:abc123".to_string(),
            packages,
            extracted_at: "2026-05-16T12:00:00Z".to_string(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        let json = serde_json::to_string(&baseline).unwrap();
        let roundtrip: BaselineData = serde_json::from_str(&json).unwrap();

        assert_eq!(baseline, roundtrip);
        assert_eq!(roundtrip.packages.len(), 2);
        assert_eq!(
            roundtrip.packages.get("glibc").unwrap().epoch,
            Some("0".to_string())
        );
        assert_eq!(roundtrip.packages.get("kernel").unwrap().epoch, None);
    }

    #[test]
    fn resolution_strategy_serde_kebab_case() {
        let strategies = vec![
            (ResolutionStrategy::CliOverride, "\"cli-override\""),
            (ResolutionStrategy::UniversalBlue, "\"universal-blue\""),
            (ResolutionStrategy::BootcStatus, "\"bootc-status\""),
            (
                ResolutionStrategy::FedoraAtomicDesktop,
                "\"fedora-atomic-desktop\"",
            ),
            (ResolutionStrategy::OsRelease, "\"os-release\""),
        ];

        for (strategy, expected_json) in strategies {
            let json = serde_json::to_string(&strategy).unwrap();
            assert_eq!(json, expected_json);

            let roundtrip: ResolutionStrategy = serde_json::from_str(&json).unwrap();
            assert_eq!(roundtrip, strategy);
        }
    }

    #[test]
    fn target_image_identity_roundtrip() {
        let identity = TargetImageIdentity {
            image_ref: "registry.redhat.io/rhel9/rhel-bootc:9.6".to_string(),
            strategy: ResolutionStrategy::BootcStatus,
        };

        let json = serde_json::to_string(&identity).unwrap();
        let roundtrip: TargetImageIdentity = serde_json::from_str(&json).unwrap();

        assert_eq!(identity, roundtrip);
    }

    #[test]
    fn version_floor_constants() {
        assert_eq!(FEDORA_BOOTC_MIN, 41);
    }

    #[test]
    fn normalized_image_ref_display() {
        let normalized = NormalizedImageRef::from_validated(
            "registry.redhat.io/rhel9/rhel-bootc:9.6".to_string(),
        );

        assert_eq!(
            normalized.as_str(),
            "registry.redhat.io/rhel9/rhel-bootc:9.6"
        );
        assert_eq!(
            format!("{}", normalized),
            "registry.redhat.io/rhel9/rhel-bootc:9.6"
        );
    }

    #[test]
    fn ublue_metadata_serde() {
        let json = r#"{
            "image-ref": "ghcr.io/ublue-os/base-main:41",
            "image-tag": "41",
            "image-name": "base-main",
            "image-vendor": "ublue-os"
        }"#;

        let metadata: UblueMetadata = serde_json::from_str(json).unwrap();
        assert_eq!(
            metadata.image_ref,
            Some("ghcr.io/ublue-os/base-main:41".to_string())
        );
        assert_eq!(metadata.image_tag, Some("41".to_string()));
        assert_eq!(metadata.image_name, Some("base-main".to_string()));
        assert_eq!(metadata.image_vendor, Some("ublue-os".to_string()));
    }

    // -----------------------------------------------------------------------
    // resolve_base_image tests
    // -----------------------------------------------------------------------

    fn make_os_release(id: &str, version_id: &str, variant_id: &str) -> OsRelease {
        OsRelease {
            id: id.to_string(),
            version_id: version_id.to_string(),
            variant_id: variant_id.to_string(),
            ..Default::default()
        }
    }

    /// An os-release as the host or a base reads it, with its `NAME`.
    fn release(id: &str, name: &str, version_id: &str) -> OsRelease {
        OsRelease {
            id: id.to_string(),
            name: name.to_string(),
            version_id: version_id.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn unsupported_source_releases_are_refused() {
        let cases = [
            (
                "rhel",
                "Red Hat Enterprise Linux",
                "8.10",
                "RHEL 8.10",
                SourceDistro::Rhel,
            ),
            (
                "rhel",
                "Red Hat Enterprise Linux",
                "7.9",
                "RHEL 7.9",
                SourceDistro::Rhel,
            ),
            (
                "centos",
                "CentOS Stream",
                "8",
                "CentOS Stream 8",
                SourceDistro::Centos,
            ),
            (
                "fedora",
                "Fedora Linux",
                "40",
                "Fedora Linux 40",
                SourceDistro::Fedora,
            ),
            (
                "fedora",
                "Fedora Linux",
                "",
                "Fedora Linux",
                SourceDistro::Fedora,
            ),
        ];
        for (id, name, version, label, distro) in cases {
            assert_eq!(
                check_source_release(&release(id, name, version)),
                Err(ScanRefusal::SourceReleaseUnsupported {
                    source_release: label.to_string(),
                    distro,
                }),
                "{id} {version}"
            );
        }
    }

    #[test]
    fn supported_source_releases_pass() {
        let cases = [
            ("rhel", "Red Hat Enterprise Linux", "9.0"),
            ("rhel", "Red Hat Enterprise Linux", "9.8"),
            ("rhel", "Red Hat Enterprise Linux", "10.2"),
            ("centos", "CentOS Stream", "9"),
            ("centos", "CentOS Stream", "10"),
            ("fedora", "Fedora Linux", "41"),
            ("fedora", "Fedora Linux", "44"),
            // Other distros are left to resolution and the same-major check.
            ("almalinux", "AlmaLinux", "9.6"),
        ];
        for (id, name, version) in cases {
            assert_eq!(
                check_source_release(&release(id, name, version)),
                Ok(()),
                "{id} {version}"
            );
        }
    }

    /// A RHEL 9 host and a RHEL 10 base, named by the reference: refused
    /// before the pull, whatever the registry.
    #[test]
    fn a_cross_major_reference_is_refused_before_the_pull() {
        let rhel9 = release("rhel", "Red Hat Enterprise Linux", "9.8");
        let cases = [
            ("registry.redhat.io/rhel10/rhel-bootc:latest", "RHEL 10"),
            ("registry.redhat.io/rhel10/rhel-bootc:10.2", "RHEL 10"),
            ("mirror.example.com:5000/rhel10/rhel-bootc", "RHEL 10"),
            (
                "quay.io/centos-bootc/centos-bootc:stream10",
                "CentOS Stream 10",
            ),
            ("quay.io/fedora/fedora-bootc:42", "Fedora 42"),
        ];
        for (image, target) in cases {
            assert_eq!(
                check_target_ref(&rhel9, image),
                Err(ScanRefusal::TargetMajorMismatch {
                    target_image: image.to_string(),
                    target_release: Some(target.to_string()),
                    source_release: "RHEL 9.8".to_string(),
                    source_major: "RHEL 9".to_string(),
                }),
                "{image}"
            );
        }
    }

    /// Same major (any minor, either distro), or a reference that does not
    /// name its release: nothing to refuse before the pull.
    #[test]
    fn a_same_major_or_unnamed_reference_passes_before_the_pull() {
        let rhel9 = release("rhel", "Red Hat Enterprise Linux", "9.8");
        let centos9 = release("centos", "CentOS Stream", "9");
        let rhel10 = release("rhel", "Red Hat Enterprise Linux", "10.2");
        let cases = [
            (&rhel9, "registry.redhat.io/rhel9/rhel-bootc:latest"),
            (&rhel9, "registry.redhat.io/rhel9/rhel-bootc:9.6"),
            (&rhel9, "quay.io/centos-bootc/centos-bootc:stream9"),
            (&rhel9, "quay.io/example/custom-bootc:latest"),
            (&rhel9, "quay.io/example/rhel10-bootc:latest"),
            (&centos9, "registry.redhat.io/rhel9/rhel-bootc:latest"),
            (&rhel10, "registry.redhat.io/rhel10/rhel-bootc:latest"),
            (&rhel10, "quay.io/centos-bootc/centos-bootc:stream10"),
        ];
        for (host, image) in cases {
            assert_eq!(check_target_ref(host, image), Ok(()), "{image}");
        }
    }

    #[test]
    fn a_same_major_base_passes_after_the_read() {
        let rhel9 = release("rhel", "Red Hat Enterprise Linux", "9.8");
        let centos9 = release("centos", "CentOS Stream", "9");
        let rhel10 = release("rhel", "Red Hat Enterprise Linux", "10.2");
        let cases = [
            // A base whose minor is below the host's stays allowed.
            (&rhel9, release("rhel", "Red Hat Enterprise Linux", "9.6")),
            (&rhel9, release("rhel", "Red Hat Enterprise Linux", "9.8")),
            // Cross-distro within a major stays allowed.
            (&rhel9, release("centos", "CentOS Stream", "9")),
            (&centos9, release("rhel", "Red Hat Enterprise Linux", "9.8")),
            (&rhel10, release("rhel", "Red Hat Enterprise Linux", "10.0")),
        ];
        for (host, base) in cases {
            assert_eq!(
                check_target_release(host, "quay.io/example/base:latest", &base),
                Ok(()),
                "{host:?} on {base:?}"
            );
        }
    }

    #[test]
    fn a_cross_major_base_is_refused_after_the_read() {
        let rhel9 = release("rhel", "Red Hat Enterprise Linux", "9.8");
        let image = "quay.io/example/base:latest";
        assert_eq!(
            check_target_release(
                &rhel9,
                image,
                &release("rhel", "Red Hat Enterprise Linux", "10.2")
            ),
            Err(ScanRefusal::TargetMajorMismatch {
                target_image: image.to_string(),
                target_release: Some("RHEL 10.2".to_string()),
                source_release: "RHEL 9.8".to_string(),
                source_major: "RHEL 9".to_string(),
            })
        );
        // A base with no readable VERSION_ID cannot be confirmed.
        assert_eq!(
            check_target_release(
                &rhel9,
                image,
                &release("rhel", "Red Hat Enterprise Linux", "")
            ),
            Err(ScanRefusal::TargetMajorMismatch {
                target_image: image.to_string(),
                target_release: None,
                source_release: "RHEL 9.8".to_string(),
                source_major: "RHEL 9".to_string(),
            })
        );
    }

    /// os-release(5) allows single quotes, double quotes or none. Every
    /// form of a supported release passes both gates once parsed.
    #[test]
    fn os_release_quoting_does_not_change_the_gates() {
        let cases = [
            "ID=rhel\nNAME=\"Red Hat Enterprise Linux\"\nVERSION_ID=\"9.6\"\n",
            "ID='rhel'\nNAME='Red Hat Enterprise Linux'\nVERSION_ID='9.6'\n",
            "ID=rhel\nNAME=\"Red Hat Enterprise Linux\"\nVERSION_ID=9.6\n",
        ];
        let host = release("rhel", "Red Hat Enterprise Linux", "9.8");
        for text in cases {
            let parsed = OsRelease::parse(text);
            assert_eq!(check_source_release(&parsed), Ok(()), "{text}");
            assert_eq!(
                check_target_release(&host, "quay.io/example/base:latest", &parsed),
                Ok(()),
                "{text}"
            );
            assert_eq!(
                check_target_release(&parsed, "quay.io/example/base:latest", &host),
                Ok(()),
                "{text}"
            );
        }
    }

    #[test]
    fn a_scan_refusal_prints_its_catalog_sentence() {
        let refusal = ScanRefusal::SourceReleaseUnsupported {
            source_release: "RHEL 8.10".to_string(),
            distro: SourceDistro::Rhel,
        };
        assert_eq!(refusal.to_string(), crate::catalog::sentence(&refusal));
        assert!(refusal.to_string().contains("Leapp"));
    }

    #[test]
    fn resolution_cli_override_wins() {
        let os = make_os_release("rhel", "9.4", "");
        let result = resolve_base_image(&os, None, None, Some("my-custom:latest")).unwrap();
        assert_eq!(result.image_ref, "my-custom:latest");
        assert_eq!(result.strategy, ResolutionStrategy::CliOverride);
    }

    #[test]
    fn resolution_ublue_transport_prefixed_tagless_ref_with_tag() {
        let os = make_os_release("fedora", "41", "");
        let ub = UblueMetadata {
            image_ref: Some("ostree-image-signed:docker://ghcr.io/ublue-os/bazzite".to_string()),
            image_tag: Some("stable".to_string()),
            image_name: Some("bazzite".to_string()),
            image_vendor: Some("ublue-os".to_string()),
        };
        let result = resolve_base_image(&os, Some(&ub), None, None).unwrap();
        assert_eq!(result.image_ref, "ghcr.io/ublue-os/bazzite:stable");
        assert_eq!(result.strategy, ResolutionStrategy::UniversalBlue);
    }

    #[test]
    fn resolution_ublue_already_tagged_ref() {
        let os = make_os_release("fedora", "41", "silverblue");
        let ub = UblueMetadata {
            image_ref: Some("ghcr.io/ublue-os/bazzite:stable".to_string()),
            image_tag: None,
            image_name: Some("bazzite".to_string()),
            image_vendor: Some("ublue-os".to_string()),
        };
        let result = resolve_base_image(&os, Some(&ub), None, None).unwrap();
        assert_eq!(result.image_ref, "ghcr.io/ublue-os/bazzite:stable");
        assert_eq!(result.strategy, ResolutionStrategy::UniversalBlue);
    }

    #[test]
    fn resolution_ublue_synthesis_fallback() {
        let os = make_os_release("fedora", "40", "");
        let ub = UblueMetadata {
            image_ref: None,
            image_tag: Some("40".to_string()),
            image_name: Some("bazzite".to_string()),
            image_vendor: Some("ublue-os".to_string()),
        };
        let result = resolve_base_image(&os, Some(&ub), None, None).unwrap();
        assert_eq!(result.image_ref, "ghcr.io/ublue-os/bazzite:40");
        assert_eq!(result.strategy, ResolutionStrategy::UniversalBlue);
    }

    #[test]
    fn resolution_ublue_tagless_ref_no_image_tag_fails_closed() {
        let os = make_os_release("fedora", "41", "");
        let ub = UblueMetadata {
            image_ref: Some("ghcr.io/ublue-os/bazzite".to_string()),
            image_tag: None,
            image_name: Some("bazzite".to_string()),
            image_vendor: Some("ublue-os".to_string()),
        };
        let result = resolve_base_image(&os, Some(&ub), None, None);
        assert!(result.is_err());
        match result.unwrap_err() {
            ResolutionError::MalformedUblueMetadata { path, reason } => {
                assert_eq!(path, UBLUE_METADATA_PATH);
                assert!(reason.contains("no tag"));
            }
            other => panic!("expected MalformedUblueMetadata, got {:?}", other),
        }
    }

    #[test]
    fn resolution_ublue_malformed_metadata() {
        let os = make_os_release("fedora", "41", "");
        // No image-ref, no image-tag, missing vendor
        let ub = UblueMetadata {
            image_ref: None,
            image_tag: None,
            image_name: Some("bazzite".to_string()),
            image_vendor: None,
        };
        let result = resolve_base_image(&os, Some(&ub), None, None);
        assert!(result.is_err());
        match result.unwrap_err() {
            ResolutionError::MalformedUblueMetadata { .. } => {}
            other => panic!("expected MalformedUblueMetadata, got {:?}", other),
        }
    }

    #[test]
    fn resolution_bootc_status_ref() {
        let os = make_os_release("fedora", "41", "");
        let result =
            resolve_base_image(&os, None, Some("quay.io/fedora/fedora-bootc:41"), None).unwrap();
        assert_eq!(result.image_ref, "quay.io/fedora/fedora-bootc:41");
        assert_eq!(result.strategy, ResolutionStrategy::BootcStatus);
    }

    #[test]
    fn resolution_fedora_atomic_desktop_before_generic_fedora() {
        let os = make_os_release("fedora", "41", "silverblue");
        let result = resolve_base_image(&os, None, None, None).unwrap();
        assert_eq!(
            result.image_ref,
            "quay.io/fedora-ostree-desktops/silverblue:41"
        );
        assert_eq!(result.strategy, ResolutionStrategy::FedoraAtomicDesktop);
    }

    #[test]
    fn resolution_generic_fedora_no_variant() {
        let os = make_os_release("fedora", "42", "");
        let result = resolve_base_image(&os, None, None, None).unwrap();
        assert_eq!(result.image_ref, "quay.io/fedora/fedora-bootc:42");
        assert_eq!(result.strategy, ResolutionStrategy::OsRelease);
    }

    #[test]
    fn resolution_centos_stream() {
        let os = make_os_release("centos", "9", "");
        let result = resolve_base_image(&os, None, None, None).unwrap();
        assert_eq!(
            result.image_ref,
            "quay.io/centos-bootc/centos-bootc:stream9"
        );
        assert_eq!(result.strategy, ResolutionStrategy::OsRelease);
    }

    /// § 7.1: RHEL resolves to `:latest` for the host's major release;
    /// CentOS Stream and Fedora keep their tags.
    #[test]
    fn resolve_from_os_release_tags() {
        let rhel9 = "registry.redhat.io/rhel9/rhel-bootc:latest";
        let rhel10 = "registry.redhat.io/rhel10/rhel-bootc:latest";
        let cases = [
            ("rhel", "9.4", rhel9),
            ("rhel", "9.8", rhel9),
            ("rhel", "10.0", rhel10),
            ("rhel", "10.2", rhel10),
            ("centos", "9", "quay.io/centos-bootc/centos-bootc:stream9"),
            ("centos", "10", "quay.io/centos-bootc/centos-bootc:stream10"),
            ("fedora", "44", "quay.io/fedora/fedora-bootc:44"),
        ];
        for (id, version, expected) in cases {
            let result = resolve_base_image(&make_os_release(id, version, ""), None, None, None)
                .expect("a known distro resolves");
            assert_eq!(result.image_ref, expected, "{id} {version}");
            assert_eq!(result.strategy, ResolutionStrategy::OsRelease);
        }
    }

    #[test]
    fn resolution_unknown_distro() {
        let os = make_os_release("suse", "15.5", "");
        let result = resolve_base_image(&os, None, None, None);
        assert!(result.is_err());
        match result.unwrap_err() {
            ResolutionError::UnknownDistro { id } => assert_eq!(id, "suse"),
            other => panic!("expected UnknownDistro, got {:?}", other),
        }
    }

    #[test]
    fn resolution_all_seven_desktop_variants() {
        let variants = [
            "silverblue",
            "kinoite",
            "sway-atomic",
            "budgie-atomic",
            "cosmic-atomic",
            "lxqt-atomic",
            "xfce-atomic",
        ];
        for variant in &variants {
            let os = make_os_release("fedora", "41", variant);
            let result = resolve_base_image(&os, None, None, None).unwrap();
            assert_eq!(
                result.image_ref,
                format!("quay.io/fedora-ostree-desktops/{}:41", variant),
                "variant {} did not resolve correctly",
                variant
            );
            assert_eq!(result.strategy, ResolutionStrategy::FedoraAtomicDesktop);
        }
    }

    // -----------------------------------------------------------------------
    // Transport prefix stripping
    // -----------------------------------------------------------------------

    #[test]
    fn strip_transport_ostree_image_signed() {
        assert_eq!(
            strip_transport_prefix("ostree-image-signed:docker://ghcr.io/ublue-os/bazzite:stable"),
            "ghcr.io/ublue-os/bazzite:stable"
        );
    }

    #[test]
    fn strip_transport_docker() {
        assert_eq!(
            strip_transport_prefix("docker://ghcr.io/ublue-os/bazzite:stable"),
            "ghcr.io/ublue-os/bazzite:stable"
        );
    }

    #[test]
    fn strip_transport_containers_storage() {
        assert_eq!(
            strip_transport_prefix("containers-storage:localhost/myimage:latest"),
            "localhost/myimage:latest"
        );
    }

    #[test]
    fn strip_transport_none() {
        assert_eq!(
            strip_transport_prefix("ghcr.io/ublue-os/bazzite:stable"),
            "ghcr.io/ublue-os/bazzite:stable"
        );
    }

    // -----------------------------------------------------------------------
    // ref_has_tag
    // -----------------------------------------------------------------------

    #[test]
    fn ref_has_tag_with_tag() {
        assert!(ref_has_tag("ghcr.io/ublue-os/bazzite:stable"));
    }

    #[test]
    fn ref_has_tag_without_tag() {
        assert!(!ref_has_tag("ghcr.io/ublue-os/bazzite"));
    }

    // -----------------------------------------------------------------------
    // normalize_image_ref tests
    // -----------------------------------------------------------------------

    #[test]
    fn normalize_empty_ref() {
        let result = normalize_image_ref("");
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), NormalizationError::Empty);
    }

    #[test]
    fn normalize_whitespace_rejected() {
        let cases = vec![
            " registry.redhat.io/rhel9/rhel-bootc:9.6",
            "registry.redhat.io/rhel9/rhel-bootc:9.6 ",
            "registry.redhat.io/rhel9/rhel-bootc :9.6",
            "registry.redhat.io/rhel9 /rhel-bootc:9.6",
        ];
        for case in cases {
            let result = normalize_image_ref(case);
            assert!(result.is_err(), "should reject whitespace in: {}", case);
            match result.unwrap_err() {
                NormalizationError::InvalidCharacters(_) => {}
                other => panic!("expected InvalidCharacters, got {:?}", other),
            }
        }
    }

    #[test]
    fn normalize_shell_metacharacters_rejected() {
        let metacharacters = vec![
            "$", "`", "|", ";", "&", "(", ")", "{", "}", "<", ">", "\n", "!", "#",
        ];
        for mc in metacharacters {
            let bad_ref = format!("registry.redhat.io/rhel9/rhel-bootc{}:9.6", mc);
            let result = normalize_image_ref(&bad_ref);
            assert!(
                result.is_err(),
                "should reject shell metacharacter '{}' in: {}",
                mc,
                bad_ref
            );
            match result.unwrap_err() {
                NormalizationError::InvalidCharacters(_) => {}
                other => panic!("expected InvalidCharacters for '{}', got {:?}", mc, other),
            }
        }
    }

    #[test]
    fn normalize_shell_metacharacters_in_tag() {
        let result = normalize_image_ref("registry.redhat.io/rhel9/rhel-bootc:9.6;echo");
        assert!(result.is_err());
        match result.unwrap_err() {
            NormalizationError::InvalidCharacters(_) => {}
            other => panic!("expected InvalidCharacters, got {:?}", other),
        }
    }

    #[test]
    fn normalize_strips_ostree_image_signed_prefix() {
        let result = normalize_image_ref(
            "ostree-image-signed:docker://registry.redhat.io/rhel9/rhel-bootc:9.6",
        )
        .unwrap();
        assert_eq!(result.as_str(), "registry.redhat.io/rhel9/rhel-bootc:9.6");
    }

    #[test]
    fn normalize_strips_docker_prefix() {
        let result =
            normalize_image_ref("docker://quay.io/centos-bootc/centos-bootc:stream9").unwrap();
        assert_eq!(result.as_str(), "quay.io/centos-bootc/centos-bootc:stream9");
    }

    #[test]
    fn normalize_strips_containers_storage_prefix() {
        // containers-storage is local-only → should be rejected AFTER stripping
        let result = normalize_image_ref("containers-storage:localhost/myimage:latest");
        assert!(result.is_err());
        match result.unwrap_err() {
            NormalizationError::LocalOnly(_) => {}
            other => panic!("expected LocalOnly, got {:?}", other),
        }
    }

    #[test]
    fn normalize_bare_ref_without_registry() {
        // rhel-bootc:9.6 has no registry → not fully qualified
        let result = normalize_image_ref("rhel-bootc:9.6");
        assert!(result.is_err());
        match result.unwrap_err() {
            NormalizationError::NotFullyQualified(_) => {}
            other => panic!("expected NotFullyQualified, got {:?}", other),
        }
    }

    #[test]
    fn normalize_namespace_only_ref() {
        // foo/bar:tag has no dot or port in first component → not a registry
        let result = normalize_image_ref("foo/bar:tag");
        assert!(result.is_err());
        match result.unwrap_err() {
            NormalizationError::NotFullyQualified(_) => {}
            other => panic!("expected NotFullyQualified, got {:?}", other),
        }
    }

    #[test]
    fn normalize_registry_with_dot_accepted() {
        let result = normalize_image_ref("registry.redhat.io/rhel9/rhel-bootc:9.6").unwrap();
        assert_eq!(result.as_str(), "registry.redhat.io/rhel9/rhel-bootc:9.6");
    }

    #[test]
    fn normalize_registry_with_port_accepted() {
        let result = normalize_image_ref("localhost:5000/myimage:latest").unwrap();
        assert_eq!(result.as_str(), "localhost:5000/myimage:latest");
    }

    #[test]
    fn normalize_localhost_without_port_rejected() {
        let result = normalize_image_ref("localhost/foo:tag");
        assert!(result.is_err());
        match result.unwrap_err() {
            NormalizationError::LocalOnly(_) => {}
            other => panic!("expected LocalOnly, got {:?}", other),
        }
    }

    #[test]
    fn normalize_no_tag_no_digest_appends_latest() {
        let result = normalize_image_ref("registry.redhat.io/rhel9/rhel-bootc").unwrap();
        assert_eq!(
            result.as_str(),
            "registry.redhat.io/rhel9/rhel-bootc:latest"
        );
    }

    #[test]
    fn normalize_digest_preserved() {
        let result =
            normalize_image_ref("registry.redhat.io/rhel9/rhel-bootc@sha256:abc123def456").unwrap();
        assert_eq!(
            result.as_str(),
            "registry.redhat.io/rhel9/rhel-bootc@sha256:abc123def456"
        );
    }

    #[test]
    fn normalize_tag_preserved() {
        let result = normalize_image_ref("registry.redhat.io/rhel9/rhel-bootc:9.6").unwrap();
        assert_eq!(result.as_str(), "registry.redhat.io/rhel9/rhel-bootc:9.6");
    }

    #[test]
    fn normalize_digest_with_tag_preserves_both() {
        let result =
            normalize_image_ref("registry.redhat.io/rhel9/rhel-bootc:9.6@sha256:abc123").unwrap();
        assert_eq!(
            result.as_str(),
            "registry.redhat.io/rhel9/rhel-bootc:9.6@sha256:abc123"
        );
    }

    #[test]
    fn normalize_quay_io() {
        let result = normalize_image_ref("quay.io/fedora/fedora-bootc:41").unwrap();
        assert_eq!(result.as_str(), "quay.io/fedora/fedora-bootc:41");
    }

    #[test]
    fn normalize_ghcr_io() {
        let result = normalize_image_ref("ghcr.io/ublue-os/bazzite:stable").unwrap();
        assert_eq!(result.as_str(), "ghcr.io/ublue-os/bazzite:stable");
    }

    // -----------------------------------------------------------------------
    // Step 8: UBlue fail-closed helper tests
    // -----------------------------------------------------------------------

    #[test]
    fn malformed_ublue_json_deserializes_to_none_fields() {
        // Malformed JSON at the UBlue metadata path: valid JSON but wrong shape
        let malformed_json = r#"{"not-a-field": 42, "garbage": true}"#;
        let metadata: UblueMetadata = serde_json::from_str(malformed_json).unwrap();
        // All fields should be None since none of the expected keys are present
        assert!(
            metadata.image_ref.is_none(),
            "image_ref must be None for malformed JSON"
        );
        assert!(
            metadata.image_tag.is_none(),
            "image_tag must be None for malformed JSON"
        );
        assert!(
            metadata.image_name.is_none(),
            "image_name must be None for malformed JSON"
        );
        assert!(
            metadata.image_vendor.is_none(),
            "image_vendor must be None for malformed JSON"
        );
    }

    #[test]
    fn invalid_ublue_json_produces_none() {
        // Completely invalid JSON (not parseable)
        let invalid_json = r#"not json at all {{{{"#;
        let result: Result<UblueMetadata, _> = serde_json::from_str(invalid_json);
        assert!(result.is_err(), "invalid JSON must produce a parse error");
    }

    #[test]
    fn resolve_with_malformed_ublue_metadata_returns_error() {
        let os = make_os_release("fedora", "41", "");
        // UblueMetadata with all None fields — cannot synthesize a ref
        let ub = UblueMetadata {
            image_ref: None,
            image_tag: None,
            image_name: None,
            image_vendor: None,
        };
        let result = resolve_base_image(&os, Some(&ub), None, None);
        assert!(
            result.is_err(),
            "malformed UblueMetadata must produce an error"
        );
        match result.unwrap_err() {
            ResolutionError::MalformedUblueMetadata { .. } => {}
            other => panic!("expected MalformedUblueMetadata, got {:?}", other),
        }
    }

    /// § 10.3's two lists, exactly as the spec gives them.
    #[test]
    fn the_target_needed_lists_are_the_spec_lists() {
        assert_eq!(
            TARGET_NEEDED_UNITS,
            ["bootc-*", "ostree-*", "systemd-remount-fs.service"]
        );
        assert_eq!(TMP_MOUNT, "tmp.mount");
    }

    /// A trailing `*` is a prefix; any other entry is a whole name. Each
    /// refusal has a near miss beside it.
    #[test]
    fn target_needed_names_match_by_prefix_or_whole_name() {
        for (unit, needed) in [
            ("bootc-fetch-apply-updates.timer", true),
            ("bootc-status-updated.path", true),
            ("ostree-remount.service", true),
            ("ostree-finalize-staged.path", true),
            ("systemd-remount-fs.service", true),
            ("xbootc-fetch.service", false),
            ("bootc.service", false),
            ("ostreeremount.service", false),
            ("systemd-remount-fs.socket", false),
            ("tmp.mount", false),
        ] {
            assert_eq!(is_target_needed_unit(unit), needed, "{unit}");
        }
    }

    /// Which commands § 10.3 refuses: `disable` and `mask` of a protected
    /// unit, a `mask` of `tmp.mount`, never an `enable`.
    #[test]
    fn target_needs_unit_refuses_by_name_and_verb() {
        use UnitAction::{Disable, Enable, Mask};
        for (unit, action, refused) in [
            ("bootc-fetch-apply-updates.timer", Enable, false),
            ("bootc-fetch-apply-updates.timer", Disable, true),
            ("bootc-fetch-apply-updates.timer", Mask, true),
            ("tmp.mount", Enable, false),
            ("tmp.mount", Disable, false),
            ("tmp.mount", Mask, true),
            ("dev-hugepages.mount", Mask, false),
            ("kdump.service", Disable, false),
        ] {
            assert_eq!(
                target_needs_unit(unit, action),
                refused,
                "{unit} {action:?}"
            );
        }
    }
}
