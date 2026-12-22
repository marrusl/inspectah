use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use crate::redaction::{repo_credential_spans, scrub_reference_userinfo, without_repo_credentials};

/// Repo section IDs considered part of the base distribution.
pub const DISTRO_REPOS: &[&str] = &[
    "baseos",
    "appstream",
    "fedora",
    "updates",
    "updates-testing",
    "extras",
    "anaconda",
];

/// Red Hat repos that are official but user-toggleable (not part of the base image).
pub const OFFICIAL_OPTIONAL_REPOS: &[&str] = &["crb", "codeready-builder", "rhel-extensions"];

/// Distro repo keywords that may appear as segments in longer RHEL repo IDs.
///
/// RHEL systems use repo IDs like `rhel-9-for-x86_64-baseos-rpms` rather
/// than the short `baseos` used by CentOS Stream. This list is checked
/// with segment-boundary matching (preceded by `-` or start-of-string)
/// to avoid false positives like a hypothetical `myappstream-extras`.
const DISTRO_REPO_KEYWORDS: &[&str] = &["baseos", "appstream"];

/// Keywords for official-optional repos that may appear as segments
/// in longer RHEL repo IDs (e.g. `codeready-builder-for-rhel-9-x86_64-rpms`).
const OFFICIAL_OPTIONAL_KEYWORDS: &[&str] = &["codeready-builder", "crb"];

/// Classification tier for a repo section ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoTier {
    Distro,
    OfficialOptional,
    ThirdParty,
    None,
}

/// Check whether `id` contains `keyword` as a delimited segment.
///
/// A segment match requires the keyword to be preceded by `-` or
/// start-of-string and followed by `-` or end-of-string.
fn contains_keyword_segment(id: &str, keyword: &str) -> bool {
    if let Some(pos) = id.find(keyword) {
        let before_ok = pos == 0 || id.as_bytes()[pos - 1] == b'-';
        let after = pos + keyword.len();
        let after_ok = after == id.len() || id.as_bytes()[after] == b'-';
        before_ok && after_ok
    } else {
        false
    }
}

/// Classify a repo section ID into its tier.
///
/// Empty, missing, or `@commandline` section IDs return `None` --
/// "no repo identity" is distinct from "known third-party repo."
///
/// Matches both short CentOS-style IDs (`baseos`) and long RHEL-style
/// IDs (`rhel-9-for-x86_64-baseos-rpms`) via segment-boundary matching.
pub fn repo_tier(section_id: &str) -> RepoTier {
    if section_id.is_empty() {
        return RepoTier::None;
    }
    let lower = section_id.to_lowercase();
    let id = lower.as_str();
    if id == "@commandline" {
        return RepoTier::None;
    }
    // Exact match first (CentOS Stream, Fedora, etc.)
    if DISTRO_REPOS.contains(&id) {
        return RepoTier::Distro;
    }
    if OFFICIAL_OPTIONAL_REPOS.contains(&id) {
        return RepoTier::OfficialOptional;
    }
    // Segment match for RHEL-style long IDs (e.g. rhel-9-for-x86_64-baseos-rpms)
    if DISTRO_REPO_KEYWORDS
        .iter()
        .any(|kw| contains_keyword_segment(id, kw))
    {
        return RepoTier::Distro;
    }
    if OFFICIAL_OPTIONAL_KEYWORDS
        .iter()
        .any(|kw| contains_keyword_segment(id, kw))
    {
        return RepoTier::OfficialOptional;
    }
    RepoTier::ThirdParty
}

/// A yum/dnf repo section id (a `.repo` file `[section]` header or an
/// install-time `%{from_repo}` value).
///
/// Equality, hashing, and ordering are ASCII case-insensitive and fold
/// nothing outside the ASCII range, so `RepoId`s that compare equal always
/// hash equal -- see Review Focus 1 in the phase 0 plan. `Display` keeps
/// the id exactly as the host wrote it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct RepoId(String);

impl RepoId {
    /// Build a `RepoId` from the host's spelling of the id.
    pub fn new(id: impl Into<String>) -> RepoId {
        RepoId(id.into())
    }

    /// The id exactly as the host wrote it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl PartialEq for RepoId {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

impl Eq for RepoId {}

impl Hash for RepoId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_ascii_lowercase().hash(state);
    }
}

impl PartialOrd for RepoId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RepoId {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .to_ascii_lowercase()
            .cmp(&other.0.to_ascii_lowercase())
    }
}

impl fmt::Display for RepoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A repo identity dnf reports that is not a real `.repo` section.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PseudoRepo {
    /// `@commandline`: a package installed by local RPM path, not a repo.
    Commandline,
    /// `anaconda`: the installer recorded this as the source at install time.
    Anaconda,
    /// `@System`: dnf's marker for a package with no repo provenance.
    System,
}

/// How a package's recorded repo value relates to the host's `.repo`
/// sections.
///
/// `source_repo` on `PackageEntry` keeps its historical meaning (the
/// resolved id for `Exact`/`Resolved`, the recorded value otherwise); this
/// enum is the structured fact `source_repo` summarizes, and every variant
/// carries or implies the originally recorded string (see [`Self::recorded`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RepoAttribution {
    /// The recorded value names a section on the host, whether or not that
    /// section is enabled: the one spelled exactly as recorded, or else the
    /// one case variant of it ([`section_spelling`]).
    Exact { id: RepoId },
    /// The recorded short name matched exactly one enabled section by
    /// substring.
    Resolved { recorded: String, id: RepoId },
    /// The recorded short name matched more than one enabled section by
    /// substring; `source_repo` is left as recorded.
    Ambiguous {
        recorded: String,
        candidates: Vec<RepoId>,
    },
    /// No section on the host matches; the repo was likely removed or
    /// renamed since install.
    Stale { recorded: String },
    /// The recorded value is a pseudo repo (`@commandline`, `anaconda`,
    /// `@System`), not a real repo identity.
    Pseudo { which: PseudoRepo, recorded: String },
    /// No repo value was recorded for this package.
    #[default]
    Unrecorded,
    /// The scan's lookup of the recorded repo failed (a dnf query that
    /// timed out or exited non-zero, or dnf could not be run), so whether
    /// dnf recorded one is unknown. `source_repo` is empty, but the
    /// package is not repo-less: a re-scan that can run dnf answers it.
    LookupFailed {
        /// Why, which decides the advice. Absent reads as
        /// [`LookupFailure::QueryFailed`].
        #[serde(default)]
        cause: LookupFailure,
    },
}

/// Why a package's source-repo lookup failed
/// ([`RepoAttribution::LookupFailed`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LookupFailure {
    /// dnf ran and failed or timed out: a re-scan with repository access
    /// answers it.
    #[default]
    QueryFailed,
    /// dnf could not be run at all (exit status 127: not installed or not
    /// executable). Repository access alone does not help: the dnf
    /// command has to be made usable first.
    DnfUnavailable,
}

impl RepoAttribution {
    /// Whether the scan's lookup of this package's repo failed.
    pub fn lookup_failed(&self) -> bool {
        matches!(self, RepoAttribution::LookupFailed { .. })
    }
}

impl RepoAttribution {
    /// The repo identity as the host originally recorded it.
    ///
    /// For `Exact`, this returns the matched section's spelling, which
    /// differs from the host's recorded value in ASCII case only when no
    /// section is spelled as recorded and exactly one case variant is; the
    /// originally recorded spelling is not retained. `Unrecorded` and `LookupFailed` have nothing to report, so this returns `""`.
    pub fn recorded(&self) -> &str {
        match self {
            RepoAttribution::Exact { id } => id.as_str(),
            RepoAttribution::Resolved { recorded, .. }
            | RepoAttribution::Ambiguous { recorded, .. }
            | RepoAttribution::Stale { recorded }
            | RepoAttribution::Pseudo { recorded, .. } => recorded,
            RepoAttribution::Unrecorded | RepoAttribution::LookupFailed { .. } => "",
        }
    }
}

/// A `[section]` header exactly as the host wrote it.
///
/// Equality, hashing and ordering are the string's own, case included:
/// the identity of a repo decision and of an owner. dnf keys repos
/// case-sensitively, so `[site]` and `[SITE]` in one file are two repos.
/// [`RepoId`] keeps its case-folding semantics for package attribution;
/// code that matches a section against a package's recorded value builds
/// `RepoId::new(id.as_str())` at that comparison. No `From` conversion
/// joins the two types.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct SectionId(String);

impl SectionId {
    /// The section id as the header spells it.
    pub fn new(id: impl Into<String>) -> SectionId {
        SectionId(id.into())
    }

    /// The id exactly as the host wrote it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SectionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One reference in a section's final `gpgkey=` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpgKeyRef {
    /// `file:///path`, or a value with no `://`, which the scan reads as a
    /// path. The path as written, `file://` removed, before dnf variables
    /// expand.
    Local(String),
    /// Any other scheme. dnf fetches it; the scan does not.
    Remote(String),
}

impl GpgKeyRef {
    /// Read one whitespace- or comma-separated reference. `None` for a
    /// `file://` reference with no path.
    fn parse(reference: &str) -> Option<GpgKeyRef> {
        if let Some(path) = reference.strip_prefix("file://") {
            return (!path.is_empty()).then(|| GpgKeyRef::Local(path.to_owned()));
        }
        if reference.contains("://") {
            Some(GpgKeyRef::Remote(reference.to_owned()))
        } else {
            Some(GpgKeyRef::Local(reference.to_owned()))
        }
    }

    /// The reference as written, `file://` removed from a local one.
    pub fn as_str(&self) -> &str {
        match self {
            GpgKeyRef::Local(text) | GpgKeyRef::Remote(text) => text,
        }
    }
}

/// One reference in a section's final `gpgkey=` value, with the only
/// form of it a diagnostic may print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRef {
    /// The reference, as dnf reads it.
    pub target: GpgKeyRef,
    /// The reference with every byte of a URL credential in the raw
    /// option value replaced ([`repo_credential_spans`], read before the
    /// value's comment was cut, its list split or its continuation lines
    /// joined), `file://` removed like `target`'s, then
    /// [`scrub_reference_userinfo`] over the rest. A reference dnf's split
    /// cut out of a password (`keys:orchid92` from
    /// `file://keys:orchid92;tail@host/KEY`) holds no `@`, and only the
    /// raw value says it is a credential. Collection, where diagnostics
    /// are written before redaction runs, names a reference by this and
    /// never by `target`.
    pub named: String,
}

impl KeyRef {
    /// The reference at `offset` of the content whose credential spans
    /// are `spans`. `None` for a `file://` reference with no path.
    fn parse(piece: &str, offset: usize, spans: &[Range<usize>]) -> Option<KeyRef> {
        let target = GpgKeyRef::parse(piece)?;
        let masked = without_repo_credentials(piece, offset, spans);
        let masked = masked.strip_prefix("file://").unwrap_or(&masked);
        Some(KeyRef {
            target,
            named: scrub_reference_userinfo(masked).into_owned(),
        })
    }
}

/// One parsed `[section]` of a `.repo` file.
///
/// The one reading of `.repo` content: collection, ownership, provenance
/// and the export all read it, so none can disagree on continuation,
/// replacement, bare paths or stray lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoSectionDef {
    pub id: SectionId,
    /// The section's `enabled=` value; `true` when the key is absent,
    /// matching dnf's own default.
    pub enabled: bool,
    /// Whether the section defines `baseurl`, `metalink`, or `mirrorlist`.
    pub has_source: bool,
    /// Every reference in the final `gpgkey=` value, split on whitespace
    /// and commas, in order.
    pub gpg_keys: Vec<KeyRef>,
    /// The signature options the section sets, each kept apart: dnf 4 and
    /// dnf 5 read them differently ([`SignatureOptions::checks`]).
    pub signatures: SignatureOptions,
}

/// Which dnf the image build runs, which decides how a section's signature
/// options read ([`SignatureOptions::checks`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BuildDnf {
    /// dnf 4 (libdnf): RHEL 9 and 10 (10 ships dnf 4.20), CentOS Stream 9
    /// and 10, and the EL rebuilds that follow RHEL (AlmaLinux, Rocky
    /// Linux).
    Dnf4,
    /// dnf 5 (libdnf5): Fedora 41 and later.
    Dnf5,
    /// Not known: a key counts as needed when either would check.
    #[default]
    Unknown,
}

impl BuildDnf {
    /// The dnf of the base image the export builds on, from the base's
    /// own `/etc/os-release` (`snapshot.baseline.release`). A RHEL or
    /// CentOS bootc base runs dnf 4, and so does a base whose `ID_LIKE`
    /// names either: the EL rebuilds (AlmaLinux and Rocky Linux write
    /// `ID_LIKE="rhel centos fedora"`) follow RHEL, and dnf 5 is Fedora
    /// only (Mark Russell, 2026-11-11). A Fedora base is
    /// [`crate::baseline::FEDORA_BOOTC_MIN`] (41) or later, since the scan
    /// refuses older ones, and Fedora's dnf is dnf 5 from 41 on. `ID_LIKE`
    /// naming only `fedora` says nothing about dnf (Oracle Linux writes
    /// that and runs dnf 4), so that base, like any other distro, is
    /// [`BuildDnf::Unknown`].
    pub fn for_base(base: &crate::types::os::OsRelease) -> BuildDnf {
        let el = |id: &str| matches!(id, "rhel" | "centos");
        match base.id.as_str() {
            id if el(id) => BuildDnf::Dnf4,
            "fedora" => BuildDnf::Dnf5,
            _ if base.id_like.split_whitespace().any(el) => BuildDnf::Dnf4,
            _ => BuildDnf::Unknown,
        }
    }
}

/// A section's signature options, each its final value as the host wrote
/// it: `None` when unset or empty, else whether it reads as on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SignatureOptions {
    /// `gpgcheck=`: dnf 4's package check; to dnf 5 an alias of
    /// `pkg_gpgcheck`.
    pub gpgcheck: Option<bool>,
    /// `pkg_gpgcheck=`: dnf 5's package check. dnf 4 has no such option
    /// and ignores it.
    pub pkg_gpgcheck: Option<bool>,
    /// `repo_gpgcheck=`: the repo metadata check, in both.
    pub repo_gpgcheck: Option<bool>,
    /// Whether `pkg_gpgcheck=` was assigned after the section's last
    /// `gpgcheck=`. dnf 5 binds the two names to one option, so the later
    /// assignment in the file is the one it reads.
    pub pkg_gpgcheck_last: bool,
}

impl SignatureOptions {
    /// Whether `dnf` checks signatures for the section, so the keys it
    /// names must be in the image before it installs from it
    /// ([`RepoSectionDef::required_keys`]).
    ///
    /// - dnf 4 checks packages by `gpgcheck` (libdnf's `ConfigRepo` binds
    ///   no `pkg_gpgcheck`), and metadata by `repo_gpgcheck`.
    /// - dnf 5 checks packages by whichever of `gpgcheck` and
    ///   `pkg_gpgcheck` was assigned last, and metadata by
    ///   `repo_gpgcheck`.
    /// - Not knowing which, a key is needed when either would check.
    ///
    /// An unset package check reads as on, the `[main]` value the stock
    /// `dnf.conf` of Fedora, CentOS Stream and RHEL sets, which is the one
    /// the build's dnf reads: the export copies the host's `/etc/dnf` after
    /// the packages install. An unset `repo_gpgcheck` reads as dnf's own
    /// default, off.
    pub fn checks(&self, dnf: BuildDnf) -> bool {
        let packages = match dnf {
            BuildDnf::Dnf4 => self.gpgcheck,
            BuildDnf::Dnf5 if self.pkg_gpgcheck_last => self.pkg_gpgcheck,
            BuildDnf::Dnf5 => self.gpgcheck.or(self.pkg_gpgcheck),
            BuildDnf::Unknown => {
                return self.checks(BuildDnf::Dnf4) || self.checks(BuildDnf::Dnf5);
            }
        };
        packages.unwrap_or(true) || self.repo_gpgcheck.unwrap_or(false)
    }
}

impl RepoSectionDef {
    /// The local key paths the section names, as written
    /// ([`GpgKeyRef::Local`]). Every consumer that asks which keys a
    /// section names reads this.
    pub fn local_keys(&self) -> impl Iterator<Item = &str> {
        self.local_keys_named().map(|(path, _)| path)
    }

    /// [`Self::local_keys`], each with the form a diagnostic names it by
    /// ([`KeyRef::named`]).
    pub fn local_keys_named(&self) -> impl Iterator<Item = (&str, &str)> {
        self.gpg_keys.iter().filter_map(|r| match &r.target {
            GpgKeyRef::Local(path) => Some((path.as_str(), r.named.as_str())),
            GpgKeyRef::Remote(_) => None,
        })
    }

    /// The local keys the build's `dnf` needs in the image to install from
    /// this section: every [`Self::local_keys`] when it checks signatures
    /// ([`SignatureOptions::checks`]), and none when the host turned
    /// signature checking off for it in the options that dnf reads. A key
    /// such a section names but dnf never reads is no prerequisite of its
    /// packages.
    pub fn required_keys(&self, dnf: BuildDnf) -> impl Iterator<Item = &str> {
        let checks = self.signatures.checks(dnf);
        self.local_keys().filter(move |_| checks)
    }
}

/// Trim a trailing `#` or `;` comment from an INI value.
fn strip_trailing_comment(value: &str) -> &str {
    match value.find(['#', ';']) {
        Some(idx) => &value[..idx],
        None => value,
    }
}

/// dnf's `enabled=` vocabulary: `1`, `true`, `yes`, `on` (case-insensitive)
/// are enabled; everything else, including malformed values, is disabled.
fn is_enabled_value(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// An option a [`RepoSectionDef`] is derived from.
#[derive(Clone, Copy)]
enum RepoOption {
    Enabled,
    Baseurl,
    Metalink,
    Mirrorlist,
    Gpgkey,
    Gpgcheck,
    PkgGpgcheck,
    RepoGpgcheck,
}

impl RepoOption {
    fn of(key: &str) -> Option<RepoOption> {
        Some(match key {
            "enabled" => RepoOption::Enabled,
            "baseurl" => RepoOption::Baseurl,
            "metalink" => RepoOption::Metalink,
            "mirrorlist" => RepoOption::Mirrorlist,
            "gpgkey" => RepoOption::Gpgkey,
            "gpgcheck" => RepoOption::Gpgcheck,
            "pkg_gpgcheck" => RepoOption::PkgGpgcheck,
            "repo_gpgcheck" => RepoOption::RepoGpgcheck,
            _ => return None,
        })
    }
}

/// The last value each option a [`RepoSectionDef`] is derived from was
/// assigned, across every block of one section: each value's lines, comment
/// cut and trimmed, as slices of the content parsed, so a piece of one
/// still knows where in the raw content it was written.
#[derive(Default)]
struct SectionValues<'c> {
    enabled: Option<Vec<&'c str>>,
    baseurl: Option<Vec<&'c str>>,
    metalink: Option<Vec<&'c str>>,
    mirrorlist: Option<Vec<&'c str>>,
    gpgkey: Option<Vec<&'c str>>,
    gpgcheck: Option<Vec<&'c str>>,
    pkg_gpgcheck: Option<Vec<&'c str>>,
    repo_gpgcheck: Option<Vec<&'c str>>,
    /// Whether `pkg_gpgcheck=` was assigned after the last `gpgcheck=`.
    pkg_gpgcheck_last: bool,
}

/// An option's value, its lines joined as dnf joins a continued value.
fn joined(lines: &Option<Vec<&str>>) -> Option<String> {
    lines.as_ref().map(|lines| lines.join("\n"))
}

impl<'c> SectionValues<'c> {
    fn slot(&mut self, option: RepoOption) -> &mut Option<Vec<&'c str>> {
        match option {
            RepoOption::Enabled => &mut self.enabled,
            RepoOption::Baseurl => &mut self.baseurl,
            RepoOption::Metalink => &mut self.metalink,
            RepoOption::Mirrorlist => &mut self.mirrorlist,
            RepoOption::Gpgkey => &mut self.gpgkey,
            RepoOption::Gpgcheck => &mut self.gpgcheck,
            RepoOption::PkgGpgcheck => &mut self.pkg_gpgcheck,
            RepoOption::RepoGpgcheck => &mut self.repo_gpgcheck,
        }
    }

    /// Derive the section dnf ends up with from the final option values.
    /// `content` is what the values are slices of, and `spans` its
    /// [`repo_credential_spans`].
    fn into_def(self, id: SectionId, content: &str, spans: &[Range<usize>]) -> RepoSectionDef {
        let gpg_keys = self
            .gpgkey
            .iter()
            .flatten()
            .flat_map(|line| line.split(|c: char| c == ',' || c.is_whitespace()))
            .filter(|part| !part.is_empty())
            .filter_map(|part| KeyRef::parse(part, offset_in(content, part), spans))
            .collect();
        let enabled = joined(&self.enabled);
        let baseurl = joined(&self.baseurl);
        let metalink = joined(&self.metalink);
        let mirrorlist = joined(&self.mirrorlist);
        let defined = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.trim().is_empty());
        let flag = |v: &Option<Vec<&str>>| {
            joined(v)
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(is_enabled_value)
        };
        RepoSectionDef {
            signatures: SignatureOptions {
                gpgcheck: flag(&self.gpgcheck),
                pkg_gpgcheck: flag(&self.pkg_gpgcheck),
                repo_gpgcheck: flag(&self.repo_gpgcheck),
                pkg_gpgcheck_last: self.pkg_gpgcheck_last,
            },
            id,
            enabled: enabled
                .as_deref()
                .is_none_or(|v| is_enabled_value(v.trim())),
            has_source: defined(&baseurl) || defined(&metalink) || defined(&mirrorlist),
            gpg_keys,
        }
    }
}

/// Where `part`, a slice of `content`, starts in it.
fn offset_in(content: &str, part: &str) -> usize {
    part.as_ptr() as usize - content.as_ptr() as usize
}

/// Parse `.repo`-style INI content into one [`RepoSectionDef`] per
/// `[section]` header.
///
/// Read the way dnf's ini reader reads it:
///
/// - **Continuation.** An indented line that follows a `key=value` line
///   continues that value. A comment line (`#` or `;` in column 0) or an
///   empty line ends the value; a line of only spaces or tabs stays inside
///   it. An indented line that follows no `key=value` line is read as a
///   line of its own.
/// - **Replacement.** A header repeated in the same content reopens its
///   section rather than starting another, as libdnf's `ConfigParser`
///   does, and the section keeps its first position. Each option keeps the
///   last value assigned to it in any block, and the section is derived
///   from those final values: `baseurl`, `metalink` and `mirrorlist` are
///   separate options, so clearing one leaves the others, and an empty
///   final value is no source; `gpg_keys` comes from the final `gpgkey=`
///   alone.
/// - **Stray lines.** Lines before the first section header, and lines
///   without a `key=value` form, are dropped rather than rejected:
///   malformed INI should degrade, not fail the scan.
/// - **Trailing comments.** A `#` or `;` and what follows it is cut from
///   each line of a value.
///
/// The header match is on the exact spelling, since dnf keys repos
/// case-sensitively; [`RepoId`]'s folded equality is not used here.
pub fn parse_repo_sections(content: &str) -> Vec<RepoSectionDef> {
    #[cfg(any(test, feature = "test-support"))]
    parse_count::record();
    let spans = repo_credential_spans(content);
    let mut sections: Vec<(SectionId, SectionValues)> = Vec::new();
    let mut current: Option<usize> = None;
    // The option the previous line assigned, when it is one this parser
    // keeps, so an indented line continues it. `Some(None)` is a
    // `key=value` line for an option it does not keep.
    let mut in_item: Option<Option<RepoOption>> = None;

    for line in content.lines() {
        let trimmed = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            in_item = None;
            continue;
        }
        if trimmed.is_empty() {
            // A blank but not empty line stays inside the value.
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        if indented
            && !trimmed.starts_with('[')
            && let Some(item) = in_item
        {
            if let (Some(option), Some(idx)) = (item, current) {
                let piece = strip_trailing_comment(trimmed).trim();
                sections[idx]
                    .1
                    .slot(option)
                    .get_or_insert_with(Vec::new)
                    .push(piece);
            }
            continue;
        }
        in_item = None;

        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = &trimmed[1..trimmed.len() - 1];
            current = Some(
                match sections.iter().position(|(id, _)| id.as_str() == header) {
                    Some(idx) => idx,
                    None => {
                        sections.push((SectionId::new(header), SectionValues::default()));
                        sections.len() - 1
                    }
                },
            );
            continue;
        }

        let Some(idx) = current else {
            continue; // line outside any section
        };
        let Some((key, value)) = trimmed.split_once('=') else {
            continue; // malformed: no key=value
        };
        let option = RepoOption::of(key.trim());
        in_item = Some(option);
        if let Some(option) = option {
            let value = strip_trailing_comment(value).trim();
            let values = &mut sections[idx].1;
            match option {
                RepoOption::Gpgcheck => values.pkg_gpgcheck_last = false,
                RepoOption::PkgGpgcheck => values.pkg_gpgcheck_last = true,
                _ => {}
            }
            *values.slot(option) = Some(vec![value]);
        }
    }

    sections
        .into_iter()
        .map(|(id, values)| values.into_def(id, content, &spans))
        .collect()
}

/// [`parse_repo_sections`] results by repo file content, each distinct
/// content parsed once however many times it is asked for.
///
/// A parse is a pure function of the content, so the memo is keyed by the
/// content itself and never by a path: the map hashes the key and then
/// compares it whole on a hit, so two contents that differ in any byte
/// are two entries, and a hit is always the parse of exactly the text
/// asked about. That is what makes it safe to share between projections
/// of one refine operation, which hold the same files with different
/// dispositions and stage different subsets of them. Its lifetime only
/// bounds memory: a holder clears it ([`Self::clear`]) once the contents
/// it saw may no longer recur.
///
/// The cache sits behind a [`RefCell`](std::cell::RefCell), so it fills
/// through a shared reference and is not `Sync`: one operation on one
/// thread uses it, as refine runs each operation under its session lock.
#[derive(Debug, Default)]
pub struct RepoParses {
    by_content:
        std::cell::RefCell<std::collections::HashMap<Box<str>, std::sync::Arc<[RepoSectionDef]>>>,
}

impl RepoParses {
    /// An empty memo.
    pub fn new() -> Self {
        Self::default()
    }

    /// The sections of `content`, as [`parse_repo_sections`] returns them,
    /// parsing it only when this memo has not seen that exact content.
    pub fn sections(&self, content: &str) -> std::sync::Arc<[RepoSectionDef]> {
        if let Some(hit) = self.by_content.borrow().get(content) {
            return std::sync::Arc::clone(hit);
        }
        let parsed: std::sync::Arc<[RepoSectionDef]> = parse_repo_sections(content).into();
        self.by_content
            .borrow_mut()
            .insert(content.into(), std::sync::Arc::clone(&parsed));
        parsed
    }

    /// Forgets every parse.
    pub fn clear(&mut self) {
        self.by_content.get_mut().clear();
    }
}

/// The characters a repo id may hold besides ASCII letters and digits:
/// libdnf's `REPOID_CHARS` (`Repo::verifyId`), which dnf 4 and dnf 5 both
/// check before they read a section. A section whose id holds anything
/// else is not a repo to dnf.
const REPO_ID_PUNCTUATION: &[char] = &['-', '_', '.', ':'];

/// Whether `id` is a repo id dnf accepts: not empty, and only ASCII
/// letters, digits and [`REPO_ID_PUNCTUATION`].
pub fn is_repo_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || REPO_ID_PUNCTUATION.contains(&c))
}

/// The key dnf 4 sorts `.repo` files by: the path without its `.repo`
/// suffix, split into components (`dnf.util.split_path`). Without the cut,
/// `x-y.repo` would sort before `x.repo`; dnf reads `x` first.
pub fn dnf_read_order(path: &str) -> Vec<&str> {
    path.strip_suffix(".repo")
        .unwrap_or(path)
        .split('/')
        .collect()
}

/// Which of the section ids `defined` a recorded or requested `wanted`
/// names: the one spelled exactly as `wanted`, or, when none is, the one
/// case variant of it there is. Two or more case variants and no exact
/// spelling is ambiguous, and names none.
///
/// dnf keys repos by their exact spelling, so `[r]` and `[R]` are two
/// repos and `--enablerepo` takes the one spelled as given. [`RepoId`]'s
/// folded equality is right for attribution, where a recorded short name
/// is matched loosely, and wrong for choosing which section that is; this
/// is the choice. Every place that turns a wanted id into one section asks
/// it, so they cannot pick different case variants.
pub fn section_spelling<'a>(
    defined: impl IntoIterator<Item = &'a str>,
    wanted: &str,
) -> Option<&'a str> {
    let mut folded: Option<&'a str> = None;
    let mut ambiguous = false;
    for spelling in defined {
        if spelling == wanted {
            return Some(spelling);
        }
        if spelling.eq_ignore_ascii_case(wanted) {
            match folded {
                Some(seen) if seen != spelling => ambiguous = true,
                _ => folded = Some(spelling),
            }
        }
    }
    folded.filter(|_| !ambiguous)
}

/// The definition of `id` dnf uses, given every `.repo` file it reads as
/// `(path, content)`.
///
/// dnf 4 merges the file lists of every `reposdir`, sorts them by
/// [`dnf_read_order`] (`dnf/conf/read.py`, `RepoReader`), and the first
/// file to define an id wins: `RepoDict.add` refuses a later one with
/// "Repository ... is listed more than once in the configuration" and dnf
/// goes on without it. Repeated headers inside one file are merged by
/// [`parse_repo_sections`]. The order of `files` does not enter into it;
/// two files with the same path, which a host cannot have, fall back to
/// their content so the answer is still the same in any order.
///
/// Ids are case-sensitive to dnf, so the section is the one spelled as
/// `id` is, in any file, and a case variant only when it is the one case
/// variant any file defines ([`section_spelling`]). The returned section's
/// id is that spelling.
///
/// Which files to pass is the caller's question, and the whole of it: the
/// files the host's dnf reads, or the ones an image build will have. The
/// answer is only as right as that set.
pub fn effective_definition<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    id: &RepoId,
) -> Option<RepoSectionDef> {
    effective_definition_in(files, id).map(|(_, sec)| sec)
}

/// [`effective_definition`], with the path of the file that holds it.
pub fn effective_definition_in<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    id: &RepoId,
) -> Option<(&'a str, RepoSectionDef)> {
    let defs: Vec<(Vec<&str>, &str, &str, RepoSectionDef)> = files
        .into_iter()
        .flat_map(|(path, content)| {
            parse_repo_sections(content)
                .into_iter()
                .filter(|sec| RepoId::new(sec.id.as_str()) == *id)
                .map(move |sec| (dnf_read_order(path), content, path, sec))
        })
        .collect();
    let spelling = section_spelling(
        defs.iter().map(|(_, _, _, sec)| sec.id.as_str()),
        id.as_str(),
    )?
    .to_owned();
    first_in_read_order(
        defs.into_iter()
            .filter(|(_, _, _, sec)| sec.id.as_str() == spelling),
    )
}

/// The definition dnf uses for the section spelled exactly `id`, with the
/// path of the file that holds it: [`effective_definition_in`] with no
/// case variant standing in. A caller that already holds a section's
/// exact identity asks this, so `[site]` is never answered with
/// `[SITE]`'s definition when only the second is among `files`.
pub fn effective_section_in<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    id: &SectionId,
) -> Option<(&'a str, RepoSectionDef)> {
    first_in_read_order(files.into_iter().flat_map(|(path, content)| {
        parse_repo_sections(content)
            .into_iter()
            .filter(|sec| sec.id == *id)
            .map(move |sec| (dnf_read_order(path), content, path, sec))
    }))
}

/// [`effective_section_in`] for every section at once: each exact
/// spelling `defs` defines, with the definition dnf uses for it and the
/// path of the file that holds it.
///
/// `defs` is `(path, content, section)` for each section of each file, as
/// [`parse_repo_sections`] returns them for that file's `content`. The
/// caller parses each file once and looks every section up here; asking
/// [`effective_section_in`] per section re-parses every file each time,
/// which is quadratic in a large file such as a subscribed host's
/// `redhat.repo`.
pub fn effective_sections<'a>(
    defs: impl IntoIterator<Item = (&'a str, &'a str, RepoSectionDef)>,
) -> std::collections::BTreeMap<SectionId, (&'a str, RepoSectionDef)> {
    type Candidates<'a> = Vec<(Vec<&'a str>, &'a str, &'a str, RepoSectionDef)>;
    let mut by_id: std::collections::BTreeMap<SectionId, Candidates<'a>> =
        std::collections::BTreeMap::new();
    for (path, content, sec) in defs {
        by_id
            .entry(sec.id.clone())
            .or_default()
            .push((dnf_read_order(path), content, path, sec));
    }
    by_id
        .into_iter()
        .filter_map(|(id, defs)| first_in_read_order(defs.into_iter()).map(|def| (id, def)))
        .collect()
}

/// Calls to [`parse_repo_sections`] on the current thread, so a test can
/// pin how many times a caller parses repo files. Built for this crate's
/// tests and for the `test-support` feature, which other crates enable
/// only as a dev-dependency, so release builds carry none of it.
#[cfg(any(test, feature = "test-support"))]
pub mod parse_count {
    use std::cell::Cell;

    thread_local! {
        static CALLS: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn record() {
        CALLS.with(|n| n.set(n.get() + 1));
    }

    /// Sets this thread's count back to zero.
    pub fn reset() {
        CALLS.with(|n| n.set(0));
    }

    /// Calls to [`super::parse_repo_sections`] on this thread since the
    /// last [`reset`].
    pub fn get() -> usize {
        CALLS.with(Cell::get)
    }
}

/// The first of `defs` in dnf's read order, ties broken by content.
fn first_in_read_order<'a>(
    defs: impl Iterator<Item = (Vec<&'a str>, &'a str, &'a str, RepoSectionDef)>,
) -> Option<(&'a str, RepoSectionDef)> {
    defs.min_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)))
        .map(|(_, _, path, sec)| (path, sec))
}

/// Whether refine's repo toggle cascades to `repo`'s members: not a
/// distro repo, and the definition the source host's dnf uses for it
/// among `files` (`(path, content)`, every `.repo` file the snapshot
/// holds) is enabled. A repo that is not toggleable can still have a
/// carriage-only switch for the files and keys it owns.
///
/// A distro repo is answered from its id alone, before any file is
/// parsed: callers ask this of every candidate repo, distro ids among
/// them, and resolving a definition parses every file.
pub fn toggleable<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>, repo: &str) -> bool {
    !is_distro(repo)
        && effective_definition(files, &RepoId::new(repo))
            .is_some_and(|def| toggleable_definition(repo, &def))
}

/// [`toggleable`] for a caller that already holds `repo`'s effective
/// definition `def`, such as one entry of [`effective_sections`]: not a
/// distro repo, and `def` is enabled.
pub fn toggleable_definition(repo: &str, def: &RepoSectionDef) -> bool {
    !is_distro(repo) && def.enabled
}

/// Whether `repo` is a distro repo, whose switch never cascades.
fn is_distro(repo: &str) -> bool {
    matches!(repo_tier(repo), RepoTier::Distro)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_repo_tier_distro() {
        assert_eq!(repo_tier("baseos"), RepoTier::Distro);
        assert_eq!(repo_tier("appstream"), RepoTier::Distro);
        assert_eq!(repo_tier("AppStream"), RepoTier::Distro);
        assert_eq!(repo_tier("anaconda"), RepoTier::Distro);
        assert_eq!(repo_tier("updates-testing"), RepoTier::Distro);
        assert_eq!(repo_tier("extras"), RepoTier::Distro);
    }

    #[test]
    fn test_repo_tier_distro_rhel_long_ids() {
        // RHEL systems use long repo IDs like rhel-9-for-x86_64-baseos-rpms
        assert_eq!(repo_tier("rhel-9-for-x86_64-baseos-rpms"), RepoTier::Distro);
        assert_eq!(
            repo_tier("rhel-9-for-x86_64-appstream-rpms"),
            RepoTier::Distro
        );
        assert_eq!(
            repo_tier("rhel-9-for-aarch64-baseos-rpms"),
            RepoTier::Distro
        );
        // Case-insensitive
        assert_eq!(repo_tier("RHEL-9-for-x86_64-BaseOS-rpms"), RepoTier::Distro);
    }

    /// The memo answers each content as a fresh parse does, parses each
    /// distinct content once, and tells contents apart however alike they
    /// are.
    #[test]
    fn repo_parses_parses_each_distinct_content_once() {
        let one = "[a]\nenabled=1\nbaseurl=https://example.invalid/a\n";
        let other = "[a]\nenabled=0\nbaseurl=https://example.invalid/a\n";
        let parses = RepoParses::new();
        parse_count::reset();
        for content in [one, other, one, other, one] {
            assert_eq!(*parses.sections(content), *parse_repo_sections(content));
        }
        // Two distinct contents, each parsed once by the memo and five
        // times by the comparison.
        assert_eq!(parse_count::get(), 2 + 5);
        assert!(parses.sections(one)[0].enabled);
        assert!(!parses.sections(other)[0].enabled);
    }

    /// A distro id is answered without parsing a repo file, in its short
    /// and long forms, even when an enabled section defines it; a
    /// non-distro id still parses each file once.
    #[test]
    fn toggleable_answers_a_distro_id_without_parsing() {
        let files = [
            (
                "/etc/yum.repos.d/redhat.repo",
                "[rhel-9-for-x86_64-baseos-rpms]\nenabled=1\nbaseurl=https://example.invalid/b\n\
                 [rhel-9-for-x86_64-appstream-rpms]\nenabled=1\nbaseurl=https://example.invalid/a\n",
            ),
            (
                "/etc/yum.repos.d/site.repo",
                "[baseos]\nenabled=1\nbaseurl=https://example.invalid/s\n\
                 [appstream]\nenabled=1\nbaseurl=https://example.invalid/t\n\
                 [epel]\nenabled=1\nbaseurl=https://example.invalid/e\n",
            ),
        ];
        for id in [
            "baseos",
            "appstream",
            "AppStream",
            "rhel-9-for-x86_64-baseos-rpms",
            "rhel-9-for-x86_64-appstream-rpms",
        ] {
            parse_count::reset();
            assert!(!toggleable(files, id), "{id}");
            assert_eq!(parse_count::get(), 0, "{id} parsed a repo file");
        }
        parse_count::reset();
        assert!(toggleable(files, "epel"));
        assert_eq!(parse_count::get(), files.len());
    }

    #[test]
    fn test_repo_tier_official_optional() {
        assert_eq!(repo_tier("crb"), RepoTier::OfficialOptional);
        assert_eq!(repo_tier("CRB"), RepoTier::OfficialOptional);
        assert_eq!(repo_tier("rhel-extensions"), RepoTier::OfficialOptional);
    }

    #[test]
    fn test_repo_tier_official_optional_rhel_long_ids() {
        assert_eq!(
            repo_tier("codeready-builder-for-rhel-9-x86_64-rpms"),
            RepoTier::OfficialOptional
        );
    }

    #[test]
    fn test_repo_tier_third_party() {
        assert_eq!(repo_tier("epel"), RepoTier::ThirdParty);
        assert_eq!(repo_tier("copr:mytools"), RepoTier::ThirdParty);
    }

    #[test]
    fn test_repo_tier_no_false_segment_match() {
        // "myappstream-extras" should NOT match "appstream" because
        // the keyword is not at a segment boundary (preceded by 'y', not '-')
        assert_eq!(repo_tier("myappstream-extras"), RepoTier::ThirdParty);
    }

    #[test]
    fn test_repo_tier_none() {
        assert_eq!(repo_tier(""), RepoTier::None);
        assert_eq!(repo_tier("@commandline"), RepoTier::None);
        assert_eq!(repo_tier("@CommandLine"), RepoTier::None);
    }

    #[test]
    fn repo_id_folds_ascii_case_only() {
        assert_eq!(
            RepoId::new("EPEL_10_Everything_x86_64"),
            RepoId::new("epel_10_everything_x86_64")
        );
        // Review Focus 1: Eq, Hash and Ord must agree, and must not fold non-ASCII.
        assert_ne!(RepoId::new("repo-Ü"), RepoId::new("repo-ü"));
        let mut set = std::collections::HashSet::new();
        set.insert(RepoId::new("EPEL"));
        assert!(set.contains(&RepoId::new("epel")));
        assert!(!set.contains(&RepoId::new("repo-Ü")) || set.len() == 1);
        assert_eq!(RepoId::new("EPEL").to_string(), "EPEL"); // Display keeps the host's spelling
    }

    #[test]
    fn parse_repo_sections_reads_dnf_enabled_vocabulary() {
        // Review Focus 2.
        let content = "\
stray = line outside any section
[a]
baseurl=https://example.invalid/a
[b]
enabled=0
metalink=https://example.invalid/b
[c]
enabled = True   # trailing comment
mirrorlist=https://example.invalid/c
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-C
[d]
enabled=yes
";
        let got = parse_repo_sections(content);
        let by = |n: &str| got.iter().find(|s| s.id.as_str() == n).unwrap();
        assert_eq!(got.len(), 4);
        assert!(by("a").enabled && by("a").has_source); // absent enabled= is true
        assert!(!by("b").enabled && by("b").has_source);
        assert!(by("c").enabled);
        assert_eq!(
            by("c").local_keys().collect::<Vec<_>>(),
            vec!["/etc/pki/rpm-gpg/RPM-GPG-KEY-C"]
        );
        assert!(by("d").enabled);
    }

    #[test]
    fn parse_repo_sections_merges_a_repeated_header_as_dnf_does() {
        // libdnf's ConfigParser keeps one section per exact header: a
        // repeated `[r]` reopens it, and a later key overwrites an earlier
        // one. A header differing only in case is a different repo to dnf.
        let content = "\
[r]
baseurl=https://example.invalid/r
gpgkey=file:///etc/pki/rpm-gpg/KEY-1
[other]
enabled=0
[r]
enabled=0
gpgkey=file:///etc/pki/rpm-gpg/KEY-2
[R]
enabled=1
";
        let got = parse_repo_sections(content);
        let spellings: Vec<&str> = got.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(spellings, vec!["r", "other", "R"]);
        let r = &got[0];
        assert!(!r.enabled, "the second block's enabled=0 applies");
        assert!(r.has_source, "the first block's baseurl still applies");
        assert_eq!(
            r.local_keys().collect::<Vec<_>>(),
            vec!["/etc/pki/rpm-gpg/KEY-2"],
            "the last gpgkey= replaces the first, as dnf keeps the last value"
        );
    }

    #[test]
    fn parse_repo_sections_keeps_the_last_value_of_each_key() {
        // libdnf's ConfigParser assigns each option once per key: a key
        // repeated across reopened blocks keeps its last value, and the
        // three source keys are separate options.
        struct Case {
            name: &'static str,
            content: &'static str,
            enabled: bool,
            has_source: bool,
            keys: &'static [&'static str],
        }
        let cases = [
            Case {
                name: "source cleared and repo disabled",
                content: "[r]\nbaseurl=https://example.invalid/r\nenabled=1\n[r]\nbaseurl=\nenabled=0\n",
                enabled: false,
                has_source: false,
                keys: &[],
            },
            Case {
                name: "metalink survives a cleared baseurl",
                content: "[r]\nbaseurl=https://example.invalid/r\nmetalink=https://example.invalid/m\n[r]\nbaseurl=\n",
                enabled: true,
                has_source: true,
                keys: &[],
            },
            Case {
                name: "a cleared mirrorlist leaves no source",
                content: "[r]\nmirrorlist=https://example.invalid/m\nmirrorlist=   # gone\n",
                enabled: true,
                has_source: false,
                keys: &[],
            },
            Case {
                name: "an old key replaced by a new one",
                content: "[r]\nbaseurl=https://example.invalid/r\ngpgkey=file:///etc/pki/rpm-gpg/OLD\n[r]\ngpgkey=file:///etc/pki/rpm-gpg/NEW\n",
                enabled: true,
                has_source: true,
                keys: &["/etc/pki/rpm-gpg/NEW"],
            },
            Case {
                name: "a cleared gpgkey names no key",
                content: "[r]\nbaseurl=https://example.invalid/r\ngpgkey=file:///etc/pki/rpm-gpg/OLD\ngpgkey=\n",
                enabled: true,
                has_source: true,
                keys: &[],
            },
        ];
        for case in cases {
            let got = parse_repo_sections(case.content);
            assert_eq!(got.len(), 1, "{}", case.name);
            let r = &got[0];
            assert_eq!(r.enabled, case.enabled, "{}: enabled", case.name);
            assert_eq!(r.has_source, case.has_source, "{}: has_source", case.name);
            assert_eq!(
                r.local_keys().collect::<Vec<_>>(),
                case.keys,
                "{}: gpg_keys",
                case.name
            );
        }
    }

    #[test]
    fn effective_definition_prefers_the_exact_spelling_of_a_case_variant_id() {
        // dnf keys repos by exact spelling: `[ab]` and `[AB]` are two repos,
        // in one file or in two. The wanted spelling picks its own section;
        // a case variant stands in only when it is the only one, and two
        // case variants with no exact spelling name none. Every case runs
        // with the files in both orders.
        const LOWER: &str = "[ab]\nbaseurl=https://example.invalid/lower\nenabled=0\n";
        const UPPER: &str = "[AB]\nbaseurl=https://example.invalid/upper\nenabled=1\n";
        const MIXED: &str = "[AB]\nenabled=0\n";
        // `(what, files as (path, content), wanted, expected id and enabled)`.
        type Case<'a> = (
            &'a str,
            &'a [(&'a str, &'a str)],
            &'a str,
            Option<(&'a str, bool)>,
        );
        const BOTH: &str = "[ab]\nbaseurl=https://example.invalid/lower\nenabled=0\n\
                            [AB]\nbaseurl=https://example.invalid/upper\nenabled=1\n";
        let same_file: &[(&str, &str)] = &[("/etc/yum.repos.d/a.repo", BOTH)];
        let cases: &[Case] = &[
            ("same file, wanted ab", same_file, "ab", Some(("ab", false))),
            ("same file, wanted AB", same_file, "AB", Some(("AB", true))),
            ("same file, wanted Ab: two variants", same_file, "Ab", None),
            (
                // `A.repo` sorts before `b.repo`, so a folded match that
                // ignored the spelling would take `[AB]` for `ab`.
                "cross file, wanted ab",
                &[
                    ("/etc/yum.repos.d/A.repo", UPPER),
                    ("/etc/yum.repos.d/b.repo", LOWER),
                ],
                "ab",
                Some(("ab", false)),
            ),
            (
                "cross file, wanted AB",
                &[
                    ("/etc/yum.repos.d/A.repo", UPPER),
                    ("/etc/yum.repos.d/b.repo", LOWER),
                ],
                "AB",
                Some(("AB", true)),
            ),
            (
                "cross file, wanted Ab: two variants",
                &[
                    ("/etc/yum.repos.d/A.repo", UPPER),
                    ("/etc/yum.repos.d/b.repo", LOWER),
                ],
                "Ab",
                None,
            ),
            (
                "one case variant stands in",
                &[("/etc/yum.repos.d/b.repo", UPPER)],
                "ab",
                Some(("AB", true)),
            ),
            (
                "the one variant, in two files: dnf's first file",
                &[
                    ("/etc/yum.repos.d/b.repo", MIXED),
                    ("/etc/yum.repos.d/a.repo", UPPER),
                ],
                "ab",
                Some(("AB", true)),
            ),
        ];
        for (what, files, wanted, expected) in cases {
            let mut reversed = files.to_vec();
            reversed.reverse();
            for (order, set) in [("in order", files.to_vec()), ("reversed", reversed)] {
                let got = effective_definition(set, &RepoId::new(*wanted));
                assert_eq!(
                    got.as_ref().map(|sec| (sec.id.as_str(), sec.enabled)),
                    *expected,
                    "{what}, {order}"
                );
            }
        }
    }

    #[test]
    fn parse_repo_sections_reads_gpgkey_values_as_dnf_does() {
        // One parser for collection and ownership (§ 3.1 of the repo
        // ownership spec): continuation, replacement, bare paths, remote
        // references and stray lines, each as dnf's ini reader reads them.
        struct Case {
            name: &'static str,
            content: &'static str,
            keys: &'static [&'static str],
            remote: &'static [&'static str],
        }
        let cases = [
            Case {
                name: "an indented line continues the value",
                content: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/A\n  file:///etc/pki/rpm-gpg/B\n",
                keys: &["/etc/pki/rpm-gpg/A", "/etc/pki/rpm-gpg/B"],
                remote: &[],
            },
            Case {
                name: "a line of only spaces stays inside the value",
                content: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/A\n   \n\tfile:///etc/pki/rpm-gpg/B\n",
                keys: &["/etc/pki/rpm-gpg/A", "/etc/pki/rpm-gpg/B"],
                remote: &[],
            },
            Case {
                name: "an empty line ends the value",
                content: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/A\n\n  file:///etc/pki/rpm-gpg/B\n",
                keys: &["/etc/pki/rpm-gpg/A"],
                remote: &[],
            },
            Case {
                name: "a comment line ends the value",
                content: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/A\n# note\n  file:///etc/pki/rpm-gpg/B\n",
                keys: &["/etc/pki/rpm-gpg/A"],
                remote: &[],
            },
            Case {
                name: "a later assignment replaces the earlier one",
                content: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/OLD\ngpgkey=file:///etc/pki/rpm-gpg/NEW\n",
                keys: &["/etc/pki/rpm-gpg/NEW"],
                remote: &[],
            },
            Case {
                name: "a bare path is a local key",
                content: "[r]\ngpgkey=/etc/pki/rpm-gpg/BARE\n",
                keys: &["/etc/pki/rpm-gpg/BARE"],
                remote: &[],
            },
            Case {
                name: "a remote key is kept apart",
                content: "[r]\ngpgkey=https://example.invalid/KEY, file:///etc/pki/rpm-gpg/L\n",
                keys: &["/etc/pki/rpm-gpg/L"],
                remote: &["https://example.invalid/KEY"],
            },
            Case {
                name: "a gpgkey= before the first header names nothing",
                content: "gpgkey=file:///etc/pki/rpm-gpg/PRE\n[r]\nbaseurl=https://example.invalid/r\n",
                keys: &[],
                remote: &[],
            },
        ];
        for case in cases {
            let got = parse_repo_sections(case.content);
            assert_eq!(got.len(), 1, "{}", case.name);
            assert_eq!(
                got[0].local_keys().collect::<Vec<_>>(),
                case.keys,
                "{}",
                case.name
            );
            let remote: Vec<&str> = got[0]
                .gpg_keys
                .iter()
                .filter_map(|r| match &r.target {
                    GpgKeyRef::Remote(url) => Some(url.as_str()),
                    GpgKeyRef::Local(_) => None,
                })
                .collect();
            assert_eq!(remote, case.remote, "{}", case.name);
        }
        assert!(parse_repo_sections("# comments only\n; and more\n").is_empty());
    }

    /// A key reference's diagnostic name holds no byte of a credential in
    /// the raw value, however the parser cut the value: at a trailing
    /// comment, at a comma or whitespace, or at a continuation line.
    #[test]
    fn a_key_reference_is_named_without_any_piece_of_a_credential() {
        let cases: &[(&str, &[(&str, &str)])] = &[
            (
                "gpgkey=file://keys:orchid92;tulip17@h.example/K",
                &[("keys:orchid92", "REDACTED")],
            ),
            (
                "gpgkey=file://keys:orchid92#tulip17@h.example/K",
                &[("keys:orchid92", "REDACTED")],
            ),
            (
                "gpgkey=file://keys:orchid92,tulip17@h.example/K",
                &[
                    ("keys:orchid92", "REDACTED"),
                    ("tulip17@h.example/K", "REDACTED@h.example/K"),
                ],
            ),
            (
                "gpgkey=file://keys:orchid92 tulip17@h.example/K",
                &[
                    ("keys:orchid92", "REDACTED"),
                    ("tulip17@h.example/K", "REDACTED@h.example/K"),
                ],
            ),
            (
                "gpgkey=file://keys:orchid92\n  tulip17@h.example/K",
                &[
                    ("keys:orchid92", "REDACTED"),
                    ("tulip17@h.example/K", "REDACTED@h.example/K"),
                ],
            ),
            (
                "gpgkey=file://keys:orchid92@h.example/K;tail",
                &[("keys:orchid92@h.example/K", "REDACTED@h.example/K")],
            ),
            (
                "gpgkey=file:///etc/pki/rpm-gpg/a@b",
                &[("/etc/pki/rpm-gpg/a@b", "/etc/pki/rpm-gpg/a@b")],
            ),
        ];
        for (value, want) in cases {
            let content = format!("[r]\nbaseurl=https://r.example/\n{value}\n");
            let got = parse_repo_sections(&content);
            let named: Vec<(&str, &str)> = got[0].local_keys_named().collect();
            assert_eq!(named, *want, "{value:?}");
        }
    }

    /// A repo id is what libdnf's `verifyId` accepts: ASCII letters,
    /// digits and `-_.:`, at least one of them.
    #[test]
    fn a_repo_id_is_what_dnf_accepts() {
        for (id, ok) in [
            ("copr:copr.fedorainfracloud.org:token:vendor", true),
            ("rhel-9-for-x86_64-baseos-rpms", true),
            ("epel_10.x", true),
            ("", false),
            ("{\"token\":\"x\"}", false),
            ("password=x", false),
            ("a b", false),
            ("repo-\u{fc}", false),
            ("$releasever", false),
        ] {
            assert_eq!(is_repo_id(id), ok, "{id:?}");
        }
    }

    /// Every combination of `gpgcheck`, `pkg_gpgcheck` and
    /// `repo_gpgcheck` (unset, off, on), with the first two in both
    /// orders, read for the build's dnf on RHEL 9, RHEL 10 and Fedora, and
    /// with the distro unknown. dnf 4 reads `gpgcheck` and ignores
    /// `pkg_gpgcheck`; dnf 5 reads whichever of the two the file assigns
    /// last; both read `repo_gpgcheck`; an unset package check is on.
    #[test]
    fn signature_checks_follow_the_build_dnfs_options() {
        use crate::types::os::OsRelease;
        let base = |id: &str, version: &str| OsRelease {
            id: id.into(),
            version_id: version.into(),
            ..Default::default()
        };
        let distros = [
            ("RHEL 9", base("rhel", "9.6"), BuildDnf::Dnf4),
            ("RHEL 10", base("rhel", "10.0"), BuildDnf::Dnf4),
            ("CentOS Stream 10", base("centos", "10"), BuildDnf::Dnf4),
            ("Fedora", base("fedora", "43"), BuildDnf::Dnf5),
            ("unknown distro", base("arch", ""), BuildDnf::Unknown),
        ];
        let values = [None, Some(false), Some(true)];
        let line = |key: &str, v: Option<bool>| match v {
            None => String::new(),
            Some(on) => format!("{key}={}\n", if on { "1" } else { "0" }),
        };
        for (what, os, dnf) in &distros {
            assert_eq!(BuildDnf::for_base(os), *dnf, "{what}");
            for gpg in values {
                for pkg in values {
                    for repo in values {
                        for pkg_first in [true, false] {
                            let (first, second) = if pkg_first {
                                (line("pkg_gpgcheck", pkg), line("gpgcheck", gpg))
                            } else {
                                (line("gpgcheck", gpg), line("pkg_gpgcheck", pkg))
                            };
                            let content = format!(
                                "[r]\nbaseurl=https://r.example/\ngpgkey=file:///k\n\
                                 {first}{second}{}",
                                line("repo_gpgcheck", repo)
                            );
                            let dnf4 = gpg != Some(false) || repo == Some(true);
                            // The later of the two names that is set.
                            let dnf5_pkg = match (gpg, pkg) {
                                (Some(g), Some(p)) => Some(if pkg_first { g } else { p }),
                                (g, p) => g.or(p),
                            };
                            let dnf5 = dnf5_pkg != Some(false) || repo == Some(true);
                            let want = match dnf {
                                BuildDnf::Dnf4 => dnf4,
                                BuildDnf::Dnf5 => dnf5,
                                BuildDnf::Unknown => dnf4 || dnf5,
                            };
                            let sec = &parse_repo_sections(&content)[0];
                            assert_eq!(
                                sec.required_keys(*dnf).count(),
                                usize::from(want),
                                "{what}: {content:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// The build's dnf from the base's `/etc/os-release`, as the scan
    /// parses it. RHEL, CentOS Stream and the EL rebuilds that name RHEL
    /// or CentOS in `ID_LIKE` (AlmaLinux, Rocky Linux) run dnf 4 at 9 and
    /// 10; Fedora runs dnf 5. A distro that names neither, or only
    /// Fedora (Oracle Linux does, and runs dnf 4), stays unknown.
    #[test]
    fn build_dnf_follows_the_bases_os_release() {
        use crate::types::os::OsRelease;
        let cases = [
            (
                "RHEL 9",
                "ID=\"rhel\"\nID_LIKE=\"fedora\"\nVERSION_ID=\"9.6\"\n",
                BuildDnf::Dnf4,
            ),
            (
                "RHEL 10",
                "ID=\"rhel\"\nID_LIKE=\"centos fedora\"\nVERSION_ID=\"10.0\"\n",
                BuildDnf::Dnf4,
            ),
            (
                "AlmaLinux 9",
                "ID=\"almalinux\"\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=\"9.6\"\n",
                BuildDnf::Dnf4,
            ),
            (
                "AlmaLinux 10",
                "ID=\"almalinux\"\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=\"10.0\"\n",
                BuildDnf::Dnf4,
            ),
            (
                "Rocky Linux 9",
                "ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=\"9.6\"\n",
                BuildDnf::Dnf4,
            ),
            (
                "Rocky Linux 10",
                "ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=\"10.0\"\n",
                BuildDnf::Dnf4,
            ),
            (
                "CentOS Stream 9",
                "ID=\"centos\"\nID_LIKE=\"rhel fedora\"\nVERSION_ID=\"9\"\n",
                BuildDnf::Dnf4,
            ),
            (
                "CentOS Stream 10",
                "ID=\"centos\"\nID_LIKE=\"rhel fedora\"\nVERSION_ID=\"10\"\n",
                BuildDnf::Dnf4,
            ),
            ("Fedora", "ID=fedora\nVERSION_ID=43\n", BuildDnf::Dnf5),
            (
                "Fedora-like only",
                "ID=\"ol\"\nID_LIKE=\"fedora\"\nVERSION_ID=\"9.6\"\n",
                BuildDnf::Unknown,
            ),
            ("unknown distro", "ID=arch\n", BuildDnf::Unknown),
            ("no os-release", "", BuildDnf::Unknown),
        ];
        for (what, content, dnf) in cases {
            assert_eq!(
                BuildDnf::for_base(&OsRelease::parse(content)),
                dnf,
                "{what}"
            );
        }
    }

    #[test]
    fn two_definitions_at_one_path_resolve_by_content_in_either_order() {
        // A host cannot hold two files at one path, but the resolver still
        // answers the same in any order: the lesser content wins, here the
        // disabled one, since `enabled=0` sorts before `enabled=1`.
        const PATH: &str = "/etc/yum.repos.d/site.repo";
        let enabled = "[site]\nbaseurl=https://s.example/\nenabled=1\n";
        let disabled = "[site]\nbaseurl=https://s.example/\nenabled=0\n";
        let id = SectionId::new("site");
        for files in [
            [(PATH, enabled), (PATH, disabled)],
            [(PATH, disabled), (PATH, enabled)],
        ] {
            let (path, sec) = effective_section_in(files, &id).expect("site is defined");
            assert_eq!((path, sec.enabled), (PATH, false), "{files:?}");

            let all = effective_sections(files.into_iter().flat_map(|(path, content)| {
                parse_repo_sections(content)
                    .into_iter()
                    .map(move |sec| (path, content, sec))
            }));
            let (path, sec) = &all[&id];
            assert_eq!((*path, sec.enabled), (PATH, false), "{files:?}");
        }
    }

    #[test]
    fn section_ids_keep_their_case() {
        let got = parse_repo_sections("[site]\n[SITE]\n");
        let ids: std::collections::BTreeSet<&SectionId> = got.iter().map(|s| &s.id).collect();
        assert_eq!(ids.len(), 2, "[site] and [SITE] are two repos");
    }
}
