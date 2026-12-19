use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::completeness::{Completeness, InspectorId};
use inspectah_core::types::users::UserGroupDecision;
use serde::Serialize;

use super::comment::needs_escape;

// ---------------------------------------------------------------------------
// SectionState (from T1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionState {
    Normal,
    Degraded,
    Failed,
}

pub fn section_state(id: InspectorId, completeness: &Completeness) -> SectionState {
    match completeness {
        Completeness::Complete => SectionState::Normal,
        Completeness::Partial {
            degraded_sections, ..
        } => {
            if degraded_sections.contains(&id) {
                SectionState::Degraded
            } else {
                SectionState::Normal
            }
        }
        Completeness::Incomplete {
            failed_sections,
            degraded_sections,
            ..
        } => {
            if failed_sections.contains(&id) {
                SectionState::Failed
            } else if degraded_sections.contains(&id) {
                SectionState::Degraded
            } else {
                SectionState::Normal
            }
        }
    }
}

// ---------------------------------------------------------------------------
// script_safe_json — escape characters dangerous in HTML <script> blocks
// ---------------------------------------------------------------------------

/// Escape characters that are dangerous inside HTML `<script>` blocks.
///
/// Uses JSON-valid unicode escape sequences so the result is still valid JSON
/// but cannot break out of a `<script>` context.
///
/// Every character `comment::needs_escape` lists is escaped the same way:
/// U+2028 and U+2029, the C1 controls and DEL, and the bidi and invisible
/// format characters, which would otherwise sit raw in the page source
/// and reorder or hide it in a viewer. The decoded data is unchanged. A
/// character below U+0020 is left alone: serde_json already escapes it
/// inside a string, and outside one it can only be JSON whitespace, which
/// a `\\u` escape would make invalid.
pub fn script_safe_json(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            c if c >= ' ' && needs_escape(c) => {
                let mut units = [0; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// ReportFilterData — minimized DTO for JS filter enhancement
// ---------------------------------------------------------------------------

/// Minimized DTO carrying only display-safe filterable fields for JS
/// enhancement. No secrets, no redaction data.
#[derive(Debug, Clone, Serialize)]
pub struct ReportFilterData {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<FilterablePackage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_files: Vec<FilterableConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<FilterableService>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scheduled: Vec<FilterableScheduled>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<FilterableUser>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilterablePackage {
    pub name: String,
    pub version: String,
    pub release: String,
    pub arch: String,
    pub repo: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilterableConfig {
    pub path: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilterableService {
    pub unit: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilterableScheduled {
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilterableUser {
    pub name: String,
    pub uid: u64,
}

/// Helper: serialize an enum value to its serde string representation.
fn enum_to_string<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value)
        .expect("enum serialization is infallible for derived Serialize")
        .trim_matches('"')
        .to_string()
}

/// Build the filter data DTO from a snapshot.
pub fn build_filter_data(snap: &InspectionSnapshot) -> ReportFilterData {
    let packages = snap
        .rpm
        .as_ref()
        .map(|rpm| {
            rpm.packages_added
                .iter()
                .map(|p| FilterablePackage {
                    name: p.name.clone(),
                    version: p.version.clone(),
                    release: p.release.clone(),
                    arch: p.arch.clone(),
                    repo: p.source_repo.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let config_files = snap
        .config
        .as_ref()
        .map(|cfg| {
            cfg.files
                .iter()
                .map(|f| FilterableConfig {
                    path: f.path.clone(),
                    kind: enum_to_string(&f.kind),
                })
                .collect()
        })
        .unwrap_or_default();

    let units = snap
        .units
        .as_ref()
        .map(|svc| {
            svc.state_changes
                .iter()
                .map(|s| FilterableService {
                    unit: s.unit().name().as_str().to_owned(),
                    state: enum_to_string(&s.current_state()),
                })
                .collect()
        })
        .unwrap_or_default();

    let scheduled = snap
        .scheduled_tasks
        .as_ref()
        .map(|sched| {
            let mut items: Vec<FilterableScheduled> = Vec::new();

            for cj in &sched.cron_jobs {
                items.push(FilterableScheduled {
                    name: cj.path.clone(),
                    kind: "cron".to_string(),
                });
            }
            for t in &sched.systemd_timers {
                items.push(FilterableScheduled {
                    name: t.name.clone(),
                    kind: "systemd_timer".to_string(),
                });
            }
            for t in &sched.generated_timer_units {
                items.push(FilterableScheduled {
                    name: t.name.clone(),
                    kind: "generated_timer".to_string(),
                });
            }
            for a in &sched.at_jobs {
                items.push(FilterableScheduled {
                    name: a.command.clone(),
                    kind: "at".to_string(),
                });
            }

            items
        })
        .unwrap_or_default();

    let users = snap
        .users_groups
        .as_ref()
        .map(|ug| {
            ug.users
                .iter()
                .filter_map(|v| serde_json::from_value::<UserGroupDecision>(v.clone()).ok())
                .filter(|u| u.disposition.is_included())
                .map(|u| FilterableUser {
                    name: u.name.clone(),
                    uid: u.uid,
                })
                .collect()
        })
        .unwrap_or_default();

    ReportFilterData {
        packages,
        config_files,
        units,
        scheduled,
        users,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::completeness::{Completeness, InspectorId};

    // -----------------------------------------------------------------------
    // SectionState tests (from T1)
    // -----------------------------------------------------------------------

    #[test]
    fn section_state_normal_when_complete() {
        let c = Completeness::Complete;
        assert_eq!(section_state(InspectorId::Rpm, &c), SectionState::Normal);
    }

    #[test]
    fn section_state_degraded_when_in_degraded_list() {
        let c = Completeness::Partial {
            degraded_sections: vec![InspectorId::Config],
            reason: "test".into(),
        };
        assert_eq!(
            section_state(InspectorId::Config, &c),
            SectionState::Degraded
        );
        assert_eq!(section_state(InspectorId::Rpm, &c), SectionState::Normal);
    }

    #[test]
    fn section_state_failed_when_in_failed_list() {
        let c = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Storage],
            degraded_sections: vec![],
            reason: "timeout".into(),
        };
        assert_eq!(
            section_state(InspectorId::Storage, &c),
            SectionState::Failed
        );
        assert_eq!(section_state(InspectorId::Rpm, &c), SectionState::Normal);
    }

    #[test]
    fn section_state_prioritizes_failed_over_degraded() {
        let c = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Storage],
            degraded_sections: vec![InspectorId::Storage],
            reason: "partial failure".into(),
        };
        assert_eq!(
            section_state(InspectorId::Storage, &c),
            SectionState::Failed
        );
    }

    // -----------------------------------------------------------------------
    // script_safe_json tests
    // -----------------------------------------------------------------------

    #[test]
    fn script_safe_escapes_less_than() {
        let input = r#"{"msg":"</script>"}"#;
        let output = script_safe_json(input);
        assert!(
            !output.contains("</script>"),
            "output must not contain literal </script>"
        );
        assert!(
            output.contains("\\u003c"),
            "output must contain escaped less-than"
        );
        // Round-trip: the escaped JSON must deserialize to the original value
        let original: serde_json::Value = serde_json::from_str(input).unwrap();
        let roundtrip: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(original, roundtrip);
    }

    #[test]
    fn script_safe_escapes_greater_than() {
        let input = r#"{"v":"a>b"}"#;
        let output = script_safe_json(input);
        assert!(!output.contains('>'), "output must not contain literal >");
        assert!(
            output.contains("\\u003e"),
            "output must contain escaped greater-than"
        );
    }

    #[test]
    fn script_safe_escapes_html_comment() {
        let input = r#"{"v":"<!-- comment -->"}"#;
        let output = script_safe_json(input);
        assert!(
            !output.contains("<!--"),
            "output must not contain literal HTML comment open"
        );
    }

    /// Every hidden character the comment escaper lists, and the line
    /// terminators JSON allows raw, are written `\\uXXXX` in the page
    /// source, and the JSON still decodes to the original value. The
    /// joiners and their neighbours stay raw.
    #[test]
    fn script_safe_escapes_hidden_characters() {
        let cases = [
            ("a\u{202e}b", "a\\u202eb"),
            ("a\u{2066}b\u{2069}", "a\\u2066b\\u2069"),
            ("a\u{200b}b", "a\\u200bb"),
            ("a\u{200e}b", "a\\u200eb"),
            ("\u{feff}a", "\\ufeffa"),
            ("a\u{ad}b", "a\\u00adb"),
            ("a\u{61c}b", "a\\u061cb"),
            ("a\u{2060}b", "a\\u2060b"),
            ("a\u{85}b", "a\\u0085b"),
            ("a\u{7f}b", "a\\u007fb"),
            ("a\u{9b}b", "a\\u009bb"),
            ("a\u{2028}b", "a\\u2028b"),
            ("a\u{200c}b", "a\u{200c}b"),
            ("\u{1f469}\u{200d}\u{1f4bb}", "\u{1f469}\u{200d}\u{1f4bb}"),
            ("a\u{2065}b", "a\u{2065}b"),
            ("caf\u{e9}", "caf\u{e9}"),
        ];
        for (value, escaped) in cases {
            let json = serde_json::to_string(&serde_json::json!({ "v": value })).unwrap();
            let output = script_safe_json(&json);
            assert_eq!(output, format!(r#"{{"v":"{escaped}"}}"#), "{value:?}");
            let back: serde_json::Value = serde_json::from_str(&output).unwrap();
            assert_eq!(back["v"], value, "{value:?}: the data changed");
        }
    }

    #[test]
    fn script_safe_preserves_non_special_content() {
        let input = r#"{"name":"hello","count":42}"#;
        let output = script_safe_json(input);
        assert_eq!(
            input, output,
            "non-special content must pass through unchanged"
        );
    }

    // -----------------------------------------------------------------------
    // ReportFilterData / build_filter_data tests
    // -----------------------------------------------------------------------

    #[test]
    fn filter_data_excludes_secrets() {
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(inspectah_core::types::users::UserGroupSection {
            users: vec![serde_json::json!({
                "name": "admin",
                "uid": 1000,
                "gid": 1000,
                "shell": "/bin/bash",
                "home": "/home/admin",
                "include": true,
                "classification": "interactive",
                "password_choice": "none",
                "password_hash": "$6$secret$hash",
                "ssh_keys": ["ssh-rsa AAAA..."],
                "ssh_key_count": 1
            })],
            local_user_delivery: Default::default(),
            groups: vec![],
            sudoers_rules: vec![],
            ssh_authorized_keys_refs: vec![],
            passwd_entries: vec![],
            shadow_entries: vec![],
            group_entries: vec![],
            gshadow_entries: vec![],
            subuid_entries: vec![],
            subgid_entries: vec![],
            system_users: vec![],
            system_groups: vec![],
            fleet_fields_differ: Default::default(),
        });

        let filter = build_filter_data(&snap);
        let json = serde_json::to_string(&filter).expect("serialize filter data");

        assert!(
            !json.contains("password_hash"),
            "DTO must not contain password_hash"
        );
        assert!(!json.contains("ssh_keys"), "DTO must not contain ssh_keys");
        assert!(
            !json.contains("$6$secret$hash"),
            "DTO must not contain actual hash value"
        );
        assert!(
            !json.contains("ssh-rsa"),
            "DTO must not contain actual SSH key"
        );

        // But the user name and uid should be present
        assert_eq!(filter.users.len(), 1);
        assert_eq!(filter.users[0].name, "admin");
        assert_eq!(filter.users[0].uid, 1000);
    }
}
