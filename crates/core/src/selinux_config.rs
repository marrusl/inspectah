//! `/etc/selinux/config`, read the way libselinux reads it.
//!
//! One parser for every copy of the file inspectah reads, the scanned
//! host's and a base image's, so the two are never compared through
//! different readings. The rules follow libselinux's `selinux_config.c`
//! (source reading):
//!
//! - **`SELINUX=`** is what the boot reads, through
//!   `selinux_getenforcemode`: the first line that begins with `SELINUX=`,
//!   case-sensitive and in the first column, whose value, after leading
//!   blanks, starts with `enforcing`, `permissive` or `disabled` in any
//!   case. The rest of the line is ignored, so `SELINUX=permissive # for
//!   now` is permissive, and a `SELINUX=` line that names no mode is
//!   skipped.
//! - **`SELINUXTYPE=`** is read by `init_selinux_config`: leading blanks
//!   and comment lines skipped, the key in any case, the value from the
//!   first non-blank after the `=` to the end of the line less trailing
//!   blanks, and every such line replacing the last.

use crate::types::selinux::{SelinuxMode, is_cil_name};

/// The `SELINUX=` key, matched case-sensitively at the start of a line.
const MODE_KEY: &str = "SELINUX=";

/// The `SELINUXTYPE=` key, matched in any case after leading blanks.
const POLICY_TYPE_KEY: &str = "SELINUXTYPE=";

/// What `/etc/selinux/config` sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelinuxConfig {
    /// The mode the first `SELINUX=` line naming one sets; `None` when no
    /// line does.
    pub mode: Option<SelinuxMode>,
    /// The policy type the last `SELINUXTYPE=` line sets; `None` when no
    /// line sets one, or when its value is not a CIL name.
    pub policy_type: Option<String>,
}

/// Something in `/etc/selinux/config` this parser could not use. Each
/// names the key, never the value: a value runs to the end of its line and
/// can hold any note an operator wrote there, and warnings are not
/// redacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConfigWarning {
    /// No `SELINUX=` line names a mode.
    #[error(
        "/etc/selinux/config has no SELINUX= line naming enforcing, permissive or disabled, \
         so the configured mode is not recorded"
    )]
    NoModeLine,
    /// The `SELINUXTYPE=` value in effect is not a policy name.
    #[error(
        "the SELINUXTYPE= value in /etc/selinux/config is not a policy name, \
         so the policy type is not recorded"
    )]
    PolicyTypeNotCilName,
}

/// Reads `text` as libselinux reads `/etc/selinux/config` (module docs),
/// with a warning for each thing it could not use.
pub fn parse_selinux_config(text: &str) -> (SelinuxConfig, Vec<ConfigWarning>) {
    let mut warnings = Vec::new();
    let mode = text.lines().find_map(mode_of_line);
    if mode.is_none() {
        warnings.push(ConfigWarning::NoModeLine);
    }
    let policy_type = match text.lines().rev().find_map(policy_type_of_line) {
        Some(value) if is_cil_name(value) => Some(value.to_string()),
        Some(_) => {
            warnings.push(ConfigWarning::PolicyTypeNotCilName);
            None
        }
        None => None,
    };
    (SelinuxConfig { mode, policy_type }, warnings)
}

/// C's `isspace` in the "C" locale.
fn is_c_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// The mode a line sets as `selinux_getenforcemode` reads it, or `None`
/// when it is no `SELINUX=` line or names no mode.
fn mode_of_line(line: &str) -> Option<SelinuxMode> {
    let value = line.strip_prefix(MODE_KEY)?.trim_start_matches(is_c_space);
    [
        SelinuxMode::Enforcing,
        SelinuxMode::Permissive,
        SelinuxMode::Disabled,
    ]
    .into_iter()
    .find(|mode| {
        value
            .get(..mode.word().len())
            .is_some_and(|head| head.eq_ignore_ascii_case(mode.word()))
    })
}

/// The value of a `SELINUXTYPE=` line as `init_selinux_config` reads it,
/// or `None` for any other line.
fn policy_type_of_line(line: &str) -> Option<&str> {
    let line = line.trim_start_matches(is_c_space);
    let key = line.get(..POLICY_TYPE_KEY.len())?;
    if !key.eq_ignore_ascii_case(POLICY_TYPE_KEY) {
        return None;
    }
    Some(
        line[POLICY_TYPE_KEY.len()..]
            .trim_start_matches(is_c_space)
            .trim_end_matches(|c: char| is_c_space(c) || c.is_control()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::selinux::HostSelinuxMode;

    use SelinuxMode::{Disabled, Enforcing, Permissive};

    /// `booted()` against every line of spec § 6.1's table, first match
    /// winning.
    #[test]
    fn booted_table() {
        type Row = (
            Option<bool>,
            Option<SelinuxMode>,
            Option<bool>,
            Option<SelinuxMode>,
            Option<SelinuxMode>,
        );
        // (kernel_selinux, configured, kernel_enforcing, running, booted)
        let rows: &[Row] = &[
            // selinux=0 disables, whatever the config and enforcing= say.
            (
                Some(false),
                Some(Enforcing),
                None,
                Some(Enforcing),
                Some(Disabled),
            ),
            (
                Some(false),
                Some(Enforcing),
                Some(true),
                None,
                Some(Disabled),
            ),
            (Some(false), None, None, Some(Enforcing), Some(Disabled)),
            // A config set to disabled stays disabled.
            (None, Some(Disabled), None, None, Some(Disabled)),
            (
                Some(true),
                Some(Disabled),
                Some(true),
                Some(Enforcing),
                Some(Disabled),
            ),
            // enforcing= overrides the configured mode.
            (
                None,
                Some(Enforcing),
                Some(false),
                Some(Enforcing),
                Some(Permissive),
            ),
            (
                None,
                Some(Permissive),
                Some(true),
                Some(Permissive),
                Some(Enforcing),
            ),
            // The configured mode, with no enforcing=.
            (
                None,
                Some(Enforcing),
                None,
                Some(Permissive),
                Some(Enforcing),
            ),
            (
                Some(true),
                Some(Permissive),
                None,
                Some(Enforcing),
                Some(Permissive),
            ),
            // No configured mode: the running one.
            (None, None, Some(false), Some(Enforcing), Some(Enforcing)),
            (Some(true), None, None, Some(Permissive), Some(Permissive)),
            (None, None, None, None, None),
        ];
        for &(kernel_selinux, configured, kernel_enforcing, running, booted) in rows {
            let host = HostSelinuxMode {
                configured,
                policy_type: None,
                kernel_selinux,
                kernel_enforcing,
                running,
            };
            assert_eq!(host.booted(), booted, "{host:?}");
        }
    }

    /// The `SELINUX=` and `SELINUXTYPE=` readings libselinux makes, and
    /// the warnings for what it cannot use.
    #[test]
    fn config_parser_matches_libselinux() {
        let permissive = [
            "SELINUX=permissive # for now\n",
            "SELINUX=Permissive\n",
            "SELINUX= permissive\n",
            "SELINUX=bogus\nSELINUX=permissive\n",
            "# SELINUX=enforcing\nSELINUX=PERMISSIVE\r\nSELINUX=enforcing\n",
        ];
        for text in permissive {
            let (config, warnings) = parse_selinux_config(text);
            assert_eq!(config.mode, Some(Permissive), "{text:?}");
            assert!(warnings.is_empty(), "{text:?}: {warnings:?}");
            let host = HostSelinuxMode {
                configured: config.mode,
                running: Some(Enforcing),
                ..Default::default()
            };
            assert_eq!(host.booted(), Some(Permissive), "{text:?}");
        }

        for text in [
            " SELINUX=permissive\n",
            "SELINUXTYPE=targeted\n",
            "selinux=permissive\n",
            "SELINUX=bogus\n",
            "",
        ] {
            let (config, warnings) = parse_selinux_config(text);
            assert_eq!(config.mode, None, "{text:?}");
            assert_eq!(warnings, [ConfigWarning::NoModeLine], "{text:?}");
        }

        let policy_types: &[(&str, Option<&str>)] = &[
            ("SELINUXTYPE=targeted", Some("targeted")),
            ("  selinuxtype=mls  \r", Some("mls")),
            // Blanks after the `=` are skipped, as libselinux skips them.
            ("SELINUXTYPE= mls", Some("mls")),
            ("SELINUXTYPE=\tmls", Some("mls")),
            ("SELINUXTYPE= \t minimum \t", Some("minimum")),
            ("SELINUXTYPE=targeted\nSELINUXTYPE=minimum", Some("minimum")),
            ("# SELINUXTYPE=mls\nSELINUXTYPE=targeted", Some("targeted")),
            ("", None),
        ];
        for (lines, want) in policy_types {
            let (config, warnings) = parse_selinux_config(&format!("SELINUX=enforcing\n{lines}"));
            assert_eq!(config.policy_type.as_deref(), *want, "{lines:?}");
            assert!(warnings.is_empty(), "{lines:?}: {warnings:?}");
        }

        const SECRET: &str = "hunter2-sentinel";
        for value in [
            format!("targeted # password={SECRET}"),
            format!("../{SECRET}"),
            format!(" ../{SECRET}"),
            String::new(),
            " \t".to_string(),
        ] {
            let (config, warnings) =
                parse_selinux_config(&format!("SELINUX=enforcing\nSELINUXTYPE={value}\n"));
            assert_eq!(config.policy_type, None, "{value:?}");
            assert_eq!(warnings, [ConfigWarning::PolicyTypeNotCilName], "{value:?}");
            let text = warnings[0].to_string();
            assert!(text.contains("SELINUXTYPE"), "{text}");
            assert!(!text.contains(SECRET), "{text}");
        }
    }
}
