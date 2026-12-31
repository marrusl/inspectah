use super::aggregate::{AggregatePrevalence, VariantSelection};
use super::finding::Disposition;
use super::hash::{ContentHash, value_hash};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContainerMount {
    #[serde(default, rename = "type")]
    pub mount_type: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub destination: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub rw: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuadletUnit {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(default)]
    pub variant_selection: VariantSelection,
    pub aggregate: Option<AggregatePrevalence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<String>,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub generated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeService {
    #[serde(default)]
    pub service: String,
    #[serde(default)]
    pub image: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ComposeFile {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub images: Vec<ComposeService>,
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(default)]
    pub variant_selection: VariantSelection,
    pub aggregate: Option<AggregatePrevalence>,
    /// Raw compose YAML content, retained for verbatim export.
    /// Subject to redaction rules when snapshot is in redacted state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_content: Option<String>,
}

impl ComposeFile {
    /// What tells a fleet's versions of this file apart, and the key refine
    /// selects one by: the hash of its text, or of its images when the
    /// record holds no text. The merge, refine and the page all read it
    /// here, so an option the page offers is one a selection finds.
    pub fn version_key(&self) -> ContentHash {
        match &self.raw_content {
            Some(text) => ContentHash::from_content(text.as_bytes()),
            None => value_hash(&self.images).expect("a list of strings serializes"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RunningContainer {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub image_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub restart_policy: String,
    #[serde(default)]
    pub mounts: Vec<ContainerMount>,
    #[serde(default)]
    pub networks: serde_json::Value,
    #[serde(default)]
    pub ports: serde_json::Value,
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub inspect_data: bool,
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub acknowledged: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<AggregatePrevalence>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakApp {
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<AggregatePrevalence>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub remote: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub remote_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContainerSection {
    #[serde(default)]
    pub quadlet_units: Vec<QuadletUnit>,
    #[serde(default)]
    pub compose_files: Vec<ComposeFile>,
    #[serde(default)]
    pub running_containers: Vec<RunningContainer>,
    #[serde(default)]
    pub flatpak_apps: Vec<FlatpakApp>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Disposition;

    #[test]
    fn test_container_section_roundtrip() {
        let section = ContainerSection {
            quadlet_units: vec![QuadletUnit {
                name: "myapp.container".into(),
                image: "quay.io/myorg/myapp:latest".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            compose_files: vec![ComposeFile {
                path: "opt/myapp/docker-compose.yml".to_string(),
                images: vec![],
                disposition: Disposition::included(),
                raw_content: Some(
                    "version: '3'\nservices:\n  web:\n    image: nginx\n".to_string(),
                ),
                ..Default::default()
            }],
            ..Default::default()
        };
        let json = serde_json::to_string(&section).unwrap();
        let parsed: ContainerSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    #[test]
    fn compose_raw_content_roundtrip() {
        let cf = ComposeFile {
            path: "opt/app/docker-compose.yml".to_string(),
            raw_content: Some("services:\n  db:\n    image: postgres:16\n".to_string()),
            ..Default::default()
        };
        let json = serde_json::to_string(&cf).unwrap();
        assert!(json.contains("raw_content"));
        let parsed: ComposeFile = serde_json::from_str(&json).unwrap();
        assert_eq!(cf.raw_content, parsed.raw_content);
    }

    #[test]
    fn compose_raw_content_none_omitted() {
        let cf = ComposeFile {
            path: "opt/app/compose.yml".to_string(),
            ..Default::default()
        };
        let json = serde_json::to_string(&cf).unwrap();
        assert!(!json.contains("raw_content"));
    }

    #[test]
    fn quadlet_without_include_deserializes_as_true() {
        let json = r#"{"path":"/etc/containers/systemd/myapp.container","name":"myapp.container","content":"","image":"quay.io/myorg/myapp:latest"}"#;
        let q: QuadletUnit = serde_json::from_str(json).unwrap();
        assert!(
            q.disposition.is_included(),
            "missing include field should deserialize as true"
        );
    }
}
