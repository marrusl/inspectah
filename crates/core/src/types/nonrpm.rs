use super::aggregate::{AggregatePrevalence, VariantSelection};
use super::config::ConfigFileEntry;
use super::finding::Disposition;
use crate::util::{
    METHOD_GEM_LOCKFILE, METHOD_GEM_SYSTEM, METHOD_NPM_GLOBAL, METHOD_NPM_LOCKFILE,
    METHOD_NPM_MANIFEST, METHOD_PIP_DIST_INFO, METHOD_PYTHON_VENV,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguagePackage {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub pinned: bool,
}

/// Type alias for backward compatibility.
pub type PipPackage = LanguagePackage;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NonRpmItem {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub confidence: String,
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub acknowledged: bool,
    #[serde(default)]
    pub system_site_packages: bool,
    #[serde(default)]
    pub packages: Vec<LanguagePackage>,
    #[serde(default)]
    pub has_c_extensions: bool,
    #[serde(default)]
    pub git_remote: String,
    #[serde(default)]
    pub git_commit: String,
    #[serde(default)]
    pub git_branch: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub manifest_files: BTreeMap<String, String>,
    #[serde(default)]
    pub rpm_filtered: bool,
    pub files: Option<serde_json::Value>,
    /// Omitted when empty: `machine_state::validate` takes a row with a
    /// path and a `content` for one that holds the file's text, and a
    /// program found by its path is none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    pub aggregate: Option<AggregatePrevalence>,
}

impl NonRpmItem {
    /// The item's identity: what a fleet merge groups the hosts' entries
    /// by (`AggregateMergeable::identity_key` is its text) and what refine
    /// names the item by (`ItemId::NonRpm`).
    pub fn identity(&self) -> NonRpmIdentity {
        if self.path.is_empty() {
            NonRpmIdentity::Name {
                name: self.name.clone(),
            }
        } else {
            NonRpmIdentity::Path {
                ecosystem: NonRpmEcosystem::of_method(&self.method),
                path: self.path.clone(),
            }
        }
    }

    /// How the scan found this language environment, or `None` for any
    /// other item (a bare binary, a git checkout).
    pub fn language_method(&self) -> Option<LanguageMethod> {
        LanguageMethod::parse(&self.method)
    }

    /// The ecosystem of this language environment as refine keys its row
    /// by it, or `None` for any other item.
    pub fn language_ecosystem(&self) -> Option<&'static str> {
        self.language_method().map(|m| m.ecosystem().as_str())
    }
}

/// How the scan found a language environment: each value of
/// [`NonRpmItem::method`] that names one.
///
/// This is the only mapping from a method to its ecosystem. The scan's
/// deduplication, the fleet merge, refine's rows and operations and the
/// renderer all read it, so a row, its decision and its install step name
/// the same item. `method` stays text in the snapshot, which may hold a
/// value this build does not know: such an item loads, and is no language
/// environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageMethod {
    PythonVenv,
    PipDistInfo,
    NpmLockfile,
    NpmManifest,
    NpmGlobal,
    GemLockfile,
    GemSystem,
}

impl LanguageMethod {
    /// The method a snapshot spells `method`.
    pub fn parse(method: &str) -> Option<Self> {
        Some(match method {
            METHOD_PYTHON_VENV => Self::PythonVenv,
            METHOD_PIP_DIST_INFO => Self::PipDistInfo,
            METHOD_NPM_LOCKFILE => Self::NpmLockfile,
            METHOD_NPM_MANIFEST => Self::NpmManifest,
            METHOD_NPM_GLOBAL => Self::NpmGlobal,
            METHOD_GEM_LOCKFILE => Self::GemLockfile,
            METHOD_GEM_SYSTEM => Self::GemSystem,
            _ => return None,
        })
    }

    /// The ecosystem whose packages the environment holds.
    pub fn ecosystem(self) -> NonRpmEcosystem {
        match self {
            Self::PythonVenv | Self::PipDistInfo => NonRpmEcosystem::Pip,
            Self::NpmLockfile | Self::NpmManifest | Self::NpmGlobal => NonRpmEcosystem::Npm,
            Self::GemLockfile | Self::GemSystem => NonRpmEcosystem::Gem,
        }
    }
}

/// The ecosystem part of a pathful non-RPM item's identity, read from its
/// detection method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NonRpmEcosystem {
    Pip,
    Npm,
    Gem,
    /// Every other method: a binary, a script, a git checkout.
    Other,
}

impl NonRpmEcosystem {
    /// The ecosystem of an item detected by `method`.
    pub fn of_method(method: &str) -> Self {
        LanguageMethod::parse(method).map_or(Self::Other, LanguageMethod::ecosystem)
    }

    /// The ecosystem as the identity key spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pip => "pip",
            Self::Npm => "npm",
            Self::Gem => "gem",
            Self::Other => "other",
        }
    }
}

/// Which non-RPM item a row is. An item with a path is its ecosystem and
/// path, and its name is no part of it: two binaries named `tool` at two
/// paths are two items. Only an item with no path is named by its name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum NonRpmIdentity {
    Path {
        ecosystem: NonRpmEcosystem,
        path: String,
    },
    Name {
        name: String,
    },
}

impl std::fmt::Display for NonRpmIdentity {
    /// The fleet merge's identity key: `<ecosystem>:<path>`, or the name.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path { ecosystem, path } => write!(f, "{}:{path}", ecosystem.as_str()),
            Self::Name { name } => f.write_str(name),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NonRpmSoftwareSection {
    #[serde(default)]
    pub items: Vec<NonRpmItem>,
    #[serde(default)]
    pub env_files: Vec<ConfigFileEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileType {
    #[default]
    Other,
    ElfBinary,
    Jar,
    Script,
    DataFile,
    Config,
    Symlink,
}

/// What the scan observed about an unmanaged file, for review. Its
/// owner, group and mode are in the snapshot's `ownership.paths`, keyed by
/// the file's path.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProvenanceSignals {
    #[serde(default)]
    pub file_type: FileType,
    /// Last-modified timestamp (seconds since epoch)
    #[serde(default)]
    pub last_modified: u64,

    // --- Derived signals (spec-required) ---
    /// True when the file's mtime is newer than the system install date.
    /// System install date is derived from `/etc/machine-id` ctime or
    /// the install time of a baseos RPM (e.g., `filesystem` package).
    /// Newer files are likely runtime-generated data, not deployed payload.
    #[serde(default)]
    pub mutable: bool,
    /// True when the file lives on a read-write mount point.
    /// Determined by parsing `/proc/mounts` and matching the file's
    /// path to the longest-prefix mount that has the `rw` option.
    #[serde(default)]
    pub writable_mount: bool,
    /// True when the file path is under any systemd service's
    /// `WorkingDirectory=` (parsed from `/etc/systemd/system/*.service`
    /// and `/usr/lib/systemd/system/*.service` unit files).
    #[serde(default)]
    pub service_working_dir: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UnmanagedFile {
    /// Absolute path on the source host
    #[serde(default)]
    pub path: String,
    /// File size in bytes
    #[serde(default)]
    pub size: u64,
    /// Detected file type
    #[serde(default)]
    pub file_type: FileType,
    /// Provenance signals for review (raw metadata + derived signals)
    #[serde(default)]
    pub provenance: ProvenanceSignals,
    /// Include in export (default true — user toggles in refine)
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub acknowledged: bool,
    /// True if path is under /var (needs bootc persistence warning).
    /// Note: /var is NOT a scan root — this flag is only set when an
    /// unmanaged file under /opt, /srv, or /usr/local has a symlink
    /// target or runtime-generated path that resolves under /var.
    /// The /var WARNING in the spec is advisory guidance for the refine
    /// UI, not a scan-scope directive.
    #[serde(default)]
    pub under_var: bool,
    /// The symlink's own target, as `readlink` gives it: absolute or
    /// relative, never resolved (only set when file_type == Symlink).
    /// Bundling recreates the link rather than following it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub link_target: String,
    /// Aggregate prevalence (populated in aggregate mode)
    pub aggregate: Option<AggregatePrevalence>,
    /// SHA-256 of the bytes the export ships for this file, the fleet
    /// merge's variant identity: hosts that ship the same bytes are one
    /// variant. Set only by the scan's bundler, from the copy it wrote
    /// ([`Self::record_shipped_payload`]), so a redacted payload's digest
    /// is that of its redacted copy. Empty when nothing ships: a symlink,
    /// a payload withheld, a snapshot written without bundling
    /// (`--inspect-only`). Never a digest of the host's file as read: next
    /// to a redacted copy, that would let anyone who knows the rest of the
    /// file test guesses of the secret against it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
    /// In a fleet, whether an input tarball held bytes whose SHA-256 is
    /// `content_hash` (convergence spec § 6.2, "Where a fleet's bytes
    /// come from"). The aggregate command sets it on every keyed row
    /// before the merge, from the payloads it read and checked, and clears
    /// it on every other row. `None` outside a fleet, and on a row with no
    /// key: a scan's own tarball holds every key its bundler wrote.
    /// `Some(false)` makes the row an observation, never offered, and the
    /// export withholds it ([`Self::payload_not_in_inputs`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_held: Option<bool>,
    /// Variant selection state for aggregate mode.
    /// Only meaningful when multiple hosts have the same file path but
    /// different content hashes.
    #[serde(default)]
    pub variant_selection: VariantSelection,
    /// What redaction did to the copy the export ships, recorded by the
    /// scan's bundler when it writes the file into `unmanaged/`.
    #[serde(default, skip_serializing_if = "PayloadRedaction::is_unchanged")]
    pub payload_redaction: PayloadRedaction,
}

impl UnmanagedFile {
    /// Record the digest of the payload the export ships, read from
    /// `shipped`, the copy as written: the only way `content_hash` is set.
    pub fn record_shipped_payload(
        &mut self,
        mut shipped: impl std::io::Read,
    ) -> std::io::Result<()> {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        std::io::copy(&mut shipped, &mut hasher)?;
        self.content_hash = format!("{:x}", hasher.finalize());
        Ok(())
    }

    /// Whether the row is offered (spec § 6.2): it has a key, and no fleet
    /// found its bytes missing from every input. The one test of "offered"
    /// the merge, the fleet defaults and the aggregate view ask.
    pub fn is_offered(&self) -> bool {
        !self.content_hash.is_empty() && self.bytes_held != Some(false)
    }

    /// Whether the row has a key whose bytes no input tarball of its fleet
    /// held: nothing can ship it.
    pub fn payload_not_in_inputs(&self) -> bool {
        !self.content_hash.is_empty() && self.bytes_held == Some(false)
    }
}

/// What redaction did to an unmanaged payload before it entered the
/// scan tarball's `unmanaged/` directory, the copy the image's `COPY`
/// reads and a refine export carries on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayloadRedaction {
    /// Shipped byte for byte: binary, text redaction found nothing in, or
    /// a scan run with `--no-redaction`.
    #[default]
    Unchanged,
    /// Text redaction changed: the shipped copy holds `REDACTED_*`
    /// placeholders where the host's file held credentials.
    Redacted,
    /// Text redaction could not check it, so the export leaves it out:
    /// the bundle has no copy, and no export or image carries it.
    Withheld(UncheckedPayload),
    /// A symlink whose target held a credential. `link_target` holds the
    /// target with the credential masked, and the export leaves the link
    /// out: recreating it with the credential ships it, and with the mask
    /// makes a link that points nowhere.
    LinkTargetCredential,
}

/// Why redaction could not check a text payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UncheckedPayload {
    /// Text that is not UTF-8, which redaction cannot read without
    /// changing bytes it did not match.
    NotUtf8,
    /// Text larger than the bundler reads whole to redact.
    TooLarge,
    /// A file that changed after the scan read it: one the snapshot also
    /// holds whose text is no longer that of the snapshot's redacted copy,
    /// or one that is gone or no longer a regular file.
    ChangedSinceScan,
}

impl UncheckedPayload {
    /// Why, in words that follow "inspectah could not check it for
    /// credentials:".
    pub const fn describe(self) -> &'static str {
        match self {
            Self::NotUtf8 => "it is text that is not UTF-8",
            Self::TooLarge => "it is text too large to check",
            Self::ChangedSinceScan => "it changed after the scan read it",
        }
    }
}

impl PayloadRedaction {
    /// Whether the shipped copy is the host's file as read.
    pub fn is_unchanged(&self) -> bool {
        *self == Self::Unchanged
    }

    /// Whether the payload holds, or may hold, a credential's place: a
    /// session carrying it asks for the sensitive-data acknowledgment.
    pub fn is_sensitive(self) -> bool {
        self != Self::Unchanged
    }

    /// Why the export leaves out a payload redaction could not check, if
    /// it does. A link left out for its target's credential is
    /// [`Self::LinkTargetCredential`], which was checked.
    pub fn withheld(self) -> Option<UncheckedPayload> {
        match self {
            Self::Withheld(why) => Some(why),
            Self::Unchanged | Self::Redacted | Self::LinkTargetCredential => None,
        }
    }
}

/// A collapsed directory (or single file) under /usr that is not owned
/// by any installed RPM package. Produced by the /usr walk with ancestor
/// collapse: the shallowest unowned directory is reported rather than
/// individual files, reducing noise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnmanagedUsrEntry {
    /// Absolute path of the collapsed directory or individual file.
    pub path: String,
    /// Number of unmanaged files rolled up under this entry.
    pub file_count: u32,
    /// Total size in bytes of all rolled-up files.
    pub total_size_bytes: u64,
    /// Detected file type (meaningful for single-file entries; `Other`
    /// for collapsed directories).
    pub file_type: FileType,
    /// Always `Disposition::included()` — /usr findings are actionable
    /// (they need COPY into the container image).
    pub disposition: Disposition,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UnmanagedFileSection {
    #[serde(default)]
    pub items: Vec<UnmanagedFile>,
    /// Collapsed /usr entries from the RPM-dump diff walk.
    #[serde(default)]
    pub usr_entries: Vec<UnmanagedUsrEntry>,
    /// Total size of all cataloged files in bytes
    #[serde(default)]
    pub total_size: u64,
    /// Total number of cataloged files
    #[serde(default)]
    pub total_count: usize,
    /// Files the read gate withheld: aliases or hard links of a withheld
    /// machine-state member, keytabs, files holding a PEM private key
    /// anywhere in their bytes, DER private keys and PKCS#12 archives.
    /// Never in `items`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withheld: Vec<super::machine_state::WithheldUnmanagedEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Disposition;
    use crate::util::METHOD_ELF_BINARY;

    /// Every method a scan writes for a language environment has its
    /// ecosystem, in its identity as in its row. Any other text, a method
    /// this build does not know among them, is no language environment.
    #[test]
    fn a_method_gives_its_ecosystem() {
        for (method, ecosystem) in [
            (METHOD_PYTHON_VENV, Some(NonRpmEcosystem::Pip)),
            (METHOD_PIP_DIST_INFO, Some(NonRpmEcosystem::Pip)),
            (METHOD_NPM_LOCKFILE, Some(NonRpmEcosystem::Npm)),
            (METHOD_NPM_MANIFEST, Some(NonRpmEcosystem::Npm)),
            (METHOD_NPM_GLOBAL, Some(NonRpmEcosystem::Npm)),
            (METHOD_GEM_LOCKFILE, Some(NonRpmEcosystem::Gem)),
            (METHOD_GEM_SYSTEM, Some(NonRpmEcosystem::Gem)),
            (METHOD_ELF_BINARY, None),
            ("git repo", None),
            ("cargo lockfile", None),
            ("", None),
        ] {
            let json = serde_json::json!({"path": "opt/app", "method": method});
            let item: NonRpmItem = serde_json::from_value(json).expect("any method loads");
            assert_eq!(
                item.language_ecosystem(),
                ecosystem.map(NonRpmEcosystem::as_str),
                "{method}"
            );
            assert_eq!(
                item.identity(),
                NonRpmIdentity::Path {
                    ecosystem: ecosystem.unwrap_or(NonRpmEcosystem::Other),
                    path: "opt/app".into(),
                },
                "{method}"
            );
        }
    }

    #[test]
    fn test_nonrpm_section_roundtrip() {
        let mut manifest_files = BTreeMap::new();
        manifest_files.insert("package.json".to_string(), "{}".to_string());

        let section = NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/opt/app/bin".to_string(),
                name: "custom-app".to_string(),
                method: "binary".to_string(),
                confidence: "high".to_string(),
                disposition: Disposition::included(),
                acknowledged: false,
                system_site_packages: false,
                packages: vec![LanguagePackage {
                    name: "example-pkg".to_string(),
                    version: "1.2.3".to_string(),
                    pinned: false,
                }],
                has_c_extensions: false,
                git_remote: String::new(),
                git_commit: String::new(),
                git_branch: String::new(),
                manifest_files: manifest_files.clone(),
                rpm_filtered: true,
                files: None,
                content: String::new(),
                aggregate: None,
            }],
            env_files: vec![],
        };

        let json = serde_json::to_string(&section).unwrap();
        let parsed: NonRpmSoftwareSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    #[test]
    fn test_unmanaged_file_roundtrip() {
        let file = UnmanagedFile {
            path: "/opt/splunk/bin/splunkd".into(),
            size: 52428800,
            file_type: FileType::ElfBinary,
            provenance: ProvenanceSignals {
                file_type: FileType::ElfBinary,
                last_modified: 1700000000,
                mutable: false,
                writable_mount: false,
                service_working_dir: false,
            },
            disposition: Disposition::included(),
            under_var: false,
            ..Default::default()
        };
        let json = serde_json::to_string(&file).unwrap();
        let deser: UnmanagedFile = serde_json::from_str(&json).unwrap();
        assert_eq!(file, deser);
    }

    #[test]
    fn test_provenance_signals_derived_fields_roundtrip() {
        let signals = ProvenanceSignals {
            file_type: FileType::DataFile,
            last_modified: 1700000000,
            mutable: true,
            writable_mount: true,
            service_working_dir: true,
        };
        let json = serde_json::to_string(&signals).unwrap();
        let deser: ProvenanceSignals = serde_json::from_str(&json).unwrap();
        assert_eq!(signals, deser);
    }

    #[test]
    fn test_unmanaged_file_section_roundtrip() {
        let section = UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: "/opt/app/server".into(),
                size: 1024,
                file_type: FileType::ElfBinary,
                ..Default::default()
            }],
            usr_entries: Vec::new(),
            total_size: 1024,
            total_count: 1,
            withheld: Vec::new(),
        };
        let json = serde_json::to_string(&section).unwrap();
        let deser: UnmanagedFileSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, deser);
    }

    #[test]
    fn test_unmanaged_file_defaults_from_empty_json() {
        let deser: UnmanagedFile = serde_json::from_str("{}").unwrap();
        assert_eq!(deser.path, "");
        assert_eq!(deser.size, 0);
        assert_eq!(deser.file_type, FileType::Other);
        assert!(deser.disposition.is_included()); // default_true
        assert!(!deser.under_var);
        assert!(!deser.provenance.mutable);
        assert!(!deser.provenance.writable_mount);
        assert!(!deser.provenance.service_working_dir);
        assert!(deser.content_hash.is_empty());
        assert_eq!(deser.variant_selection, VariantSelection::default());
    }

    #[test]
    fn unmanaged_file_aggregate_fields_roundtrip() {
        let uf = UnmanagedFile {
            path: "/opt/splunk/bin/splunkd".to_string(),
            size: 52_000_000,
            content_hash: "abc123def456".to_string(),
            variant_selection: VariantSelection::Selected,
            ..Default::default()
        };
        let json = serde_json::to_string(&uf).unwrap();
        assert!(json.contains("content_hash"));
        assert!(json.contains("variant_selection"));
        let parsed: UnmanagedFile = serde_json::from_str(&json).unwrap();
        assert_eq!(uf.content_hash, parsed.content_hash);
        assert_eq!(uf.variant_selection, parsed.variant_selection);
    }

    #[test]
    fn unmanaged_file_aggregate_fields_default_from_plan2_json() {
        // Simulates deserializing a Plan 2 snapshot that lacks
        // content_hash and variant_selection.
        let json = r#"{"path":"/opt/app/bin","size":1000,"file_type":"elf_binary","include":true}"#;
        let parsed: UnmanagedFile = serde_json::from_str(json).unwrap();
        assert!(parsed.content_hash.is_empty());
        assert_eq!(parsed.variant_selection, VariantSelection::default());
    }

    #[test]
    fn unmanaged_file_empty_content_hash_omitted_in_json() {
        let uf = UnmanagedFile {
            path: "/opt/app/bin".to_string(),
            content_hash: String::new(),
            ..Default::default()
        };
        let json = serde_json::to_string(&uf).unwrap();
        assert!(
            !json.contains("content_hash"),
            "empty content_hash should be omitted"
        );
    }

    #[test]
    fn same_content_produces_same_hash() {
        // content_hash is a SHA-256 of the actual file bytes.
        // Two hosts with identical file content at the same path
        // must produce the same variant key.
        use sha2::{Digest, Sha256};
        let content = b"#!/bin/bash\necho hello\n";
        let hash1 = format!("{:x}", Sha256::digest(content));
        let hash2 = format!("{:x}", Sha256::digest(content));
        assert_eq!(
            hash1, hash2,
            "identical content must produce identical hash"
        );
    }

    #[test]
    fn different_content_produces_different_hash() {
        use sha2::{Digest, Sha256};
        let hash1 = format!("{:x}", Sha256::digest(b"version 1.0"));
        let hash2 = format!("{:x}", Sha256::digest(b"version 2.0"));
        assert_ne!(
            hash1, hash2,
            "different content must produce different hash"
        );
    }

    #[test]
    fn language_package_without_pinned_deserializes() {
        let json = r#"{"name":"pm2","version":"5.3.0"}"#;
        let pkg: LanguagePackage = serde_json::from_str(json).unwrap();
        assert_eq!(pkg.name, "pm2");
        assert_eq!(pkg.version, "5.3.0");
        assert!(!pkg.pinned, "pinned defaults to false");
    }
}
