use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsRelease {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version_id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub id_like: String,
    #[serde(default)]
    pub pretty_name: String,
    #[serde(default)]
    pub variant_id: String,
}

impl OsRelease {
    /// Parse an os-release file's `KEY=value` lines. Unknown keys are
    /// ignored, and one matching pair of single or double quotes around a
    /// value is stripped, as os-release(5) allows either. The host's
    /// `/etc/os-release` and the base image's are read with this one
    /// parser.
    pub fn parse(content: &str) -> Self {
        let mut os = Self::default();
        for line in content.lines() {
            let line = line.trim();
            if let Some((key, val)) = line.split_once('=') {
                let val = unquote(val);
                match key {
                    "NAME" => os.name = val.to_string(),
                    "VERSION_ID" => os.version_id = val.to_string(),
                    "VERSION" => os.version = val.to_string(),
                    "ID" => os.id = val.to_string(),
                    "ID_LIKE" => os.id_like = val.to_string(),
                    "PRETTY_NAME" => os.pretty_name = val.to_string(),
                    "VARIANT_ID" => os.variant_id = val.to_string(),
                    _ => {}
                }
            }
        }
        os
    }

    /// The release as inspectah names it: `"RHEL 10.2"` when `ID` is
    /// `rhel`, otherwise `"<NAME> <VERSION_ID>"`.
    pub fn release_label(&self) -> String {
        self.label_with(&self.version_id)
    }

    /// The major release, named as [`Self::release_label`] names the
    /// release: `"RHEL 10"` for RHEL 10.2.
    pub fn release_major_label(&self) -> String {
        self.label_with(self.version_id.split('.').next().unwrap_or_default())
    }

    /// The major release `VERSION_ID` starts with, or `None` when it
    /// names none.
    pub fn major(&self) -> Option<u32> {
        self.version_id.split('.').next()?.parse().ok()
    }

    fn label_with(&self, version: &str) -> String {
        let name = if self.id == "rhel" {
            "RHEL"
        } else {
            &self.name
        };
        format!("{name} {version}").trim().to_string()
    }
}

/// `val` without one matching pair of surrounding single or double
/// quotes. An unmatched quote is left in place.
fn unquote(val: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = val
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    val
}

/// System type as stored in the snapshot JSON.
/// Uses explicit renames because JSON values contain hyphens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SystemType {
    #[default]
    #[serde(rename = "unknown", alias = "")]
    Unknown,
    #[serde(rename = "package-mode")]
    PackageMode,
    #[serde(rename = "rpm-ostree")]
    RpmOstree,
    #[serde(rename = "bootc")]
    Bootc,
}

/// rpm-ostree desktop/immutable variants.
/// Pipeline-internal — not stored directly in snapshot JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "variant", content = "value")]
pub enum OstreeVariant {
    #[serde(rename = "silverblue")]
    Silverblue,
    #[serde(rename = "kinoite")]
    Kinoite,
    #[serde(rename = "sericea")]
    Sericea,
    #[serde(rename = "onyx")]
    Onyx,
    #[serde(rename = "universal_blue")]
    UniversalBlue { image_ref: String },
    #[serde(rename = "centos_stream")]
    CentOSStream { major: u8 },
    #[serde(rename = "rhel")]
    Rhel { major: u8, minor: u8 },
    #[serde(rename = "unknown")]
    Unknown(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_os_release_roundtrip() {
        let os = OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            version: "9.4 (Plow)".into(),
            id: "rhel".into(),
            id_like: "fedora".into(),
            pretty_name: "Red Hat Enterprise Linux 9.4 (Plow)".into(),
            variant_id: String::new(),
        };
        let json = serde_json::to_string(&os).unwrap();
        let parsed: OsRelease = serde_json::from_str(&json).unwrap();
        assert_eq!(os, parsed);
    }

    #[test]
    fn test_os_release_missing_fields() {
        let json = r#"{"name":"Fedora","id":"fedora"}"#;
        let os: OsRelease = serde_json::from_str(json).unwrap();
        assert_eq!(os.name, "Fedora");
        assert_eq!(os.version_id, ""); // missing → default empty string
    }

    #[test]
    fn parse_strips_one_matching_quote_pair() {
        let cases = [
            ("VERSION_ID=\"9.6\"", "9.6"),
            ("VERSION_ID='9.6'", "9.6"),
            ("VERSION_ID=9.6", "9.6"),
            // Only a matching pair is quoting; anything else is kept.
            ("VERSION_ID='9.6\"", "'9.6\""),
            ("VERSION_ID='9.6", "'9.6"),
            ("VERSION_ID=\"", "\""),
            ("VERSION_ID=''", ""),
            ("VERSION_ID=\"'9.6'\"", "'9.6'"),
        ];
        for (line, expected) in cases {
            assert_eq!(OsRelease::parse(line).version_id, expected, "{line}");
        }
    }

    #[test]
    fn test_empty_system_type_normalizes_to_unknown() {
        let parsed: SystemType = serde_json::from_str(r#""""#).unwrap();
        assert_eq!(parsed, SystemType::Unknown);
    }

    #[test]
    fn test_bogus_system_type_rejected() {
        let result = serde_json::from_str::<SystemType>(r#""not-a-real-type""#);
        assert!(
            result.is_err(),
            "unrecognized system_type must fail deserialization"
        );
    }

    #[test]
    fn test_system_type_serde() {
        assert_eq!(
            serde_json::to_string(&SystemType::PackageMode).unwrap(),
            r#""package-mode""#
        );
        assert_eq!(
            serde_json::to_string(&SystemType::RpmOstree).unwrap(),
            r#""rpm-ostree""#
        );
        let parsed: SystemType = serde_json::from_str(r#""bootc""#).unwrap();
        assert_eq!(parsed, SystemType::Bootc);
    }

    #[test]
    fn test_ostree_variant_serde() {
        let json = serde_json::to_string(&OstreeVariant::Silverblue).unwrap();
        assert_eq!(json, r#"{"variant":"silverblue"}"#);

        let ub = OstreeVariant::UniversalBlue {
            image_ref: "ghcr.io/ublue-os/bazzite:latest".into(),
        };
        let json = serde_json::to_string(&ub).unwrap();
        let parsed: OstreeVariant = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, ub);
    }
}
