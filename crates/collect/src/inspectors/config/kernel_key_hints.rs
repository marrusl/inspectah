//! Redaction hints for `key=` settings in kernel module and initramfs
//! config.
//!
//! The generic credential pattern leaves bare `key=` alone, since in most
//! of `/etc` it is too broad, and it reads only a fixed list of `*_key=`
//! compounds (`api_key`, `secret_key` and the like). In `/etc/dracut.conf.d/`
//! and `/etc/modprobe.d/` a key setting is a LUKS or module key reference
//! as often as not (`kernel_cmdline+=" rd.luks.key=/keyfile "`), so a file
//! there that sets one gets a hint, and the snapshot is never labelled
//! fully redacted over it.
//!
//! The hint is Medium confidence, which `redact()` never clears, so a
//! file with one always leaves the snapshot partly redacted and flagged
//! for review, even when a pattern replaced the whole value. Do not raise
//! it to High or add a resolver for it (Mark Russell, 2026-12-19):
//! deciding where a value ends in these files means parsing shell quoting
//! (`export "luks_key=TOKEN rest"`), which is format-aware redaction, and
//! each narrower resolver tried still cleared a partly replaced value.

use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry};
use inspectah_core::types::redaction::{Confidence, RedactionHint};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// The `*_key` names the generic credential pattern already reads, so a
/// setting of one is redacted and needs no hint. They are the `_key`
/// entries of the pipeline's `credential_keys!` list; a test there holds
/// the two equal.
pub const GENERIC_PATTERN_KEY_NAMES: &[&str] = &[
    "api_key",
    "private_key",
    "access_key",
    "secret_key",
    "auth_key",
    "encryption_key",
    "signing_key",
    "master_key",
    "service_key",
];

/// A setting name ending in `key` before `=`: group 1 is the whole name.
/// The name is the run of name characters before `key`, so `monkey=` is
/// read whole and then refused, never taken for `key=`.
static KEY_SETTING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^A-Za-z0-9_.\-])([A-Za-z0-9_.\-]*key)[ \t]*=")
        .expect("key setting regex")
});

/// What every hint here says, before the setting's name.
const KEY_REASON: &str = "kernel module or initramfs setting may reference a key";

/// The hints for the kernel module and initramfs files among `files`: one
/// per distinct key name a file sets, and one with no name for the settings
/// whose name cannot be told from a value, in file order.
pub fn kernel_key_hints(files: &[ConfigFileEntry]) -> Vec<RedactionHint> {
    files
        .iter()
        .filter(|f| {
            matches!(
                f.category,
                ConfigCategory::KernelModule | ConfigCategory::Initramfs
            )
        })
        .flat_map(|f| {
            unpatterned_key_names(&f.content)
                .into_iter()
                .map(|name| RedactionHint {
                    path: f.path.clone(),
                    reason: match name {
                        Some(name) => format!("{KEY_REASON}, sensitive parameter: {name}"),
                        None => KEY_REASON.into(),
                    },
                    // Medium, never High: see the module docs.
                    confidence: Some(Confidence::Medium),
                })
        })
        .collect()
}

/// The key names `content` sets that the generic pattern does not read:
/// bare `key`, and any `*_key` or `*.key` that is not one of
/// [`GENERIC_PATTERN_KEY_NAMES`]. Comment lines are skipped, as the
/// redaction pass skips them.
///
/// `None` stands for a match right before `=` with nothing after it
/// (`psk=c2VjcmV0X2tleQ_key=`): it can be the end of a base64 value rather
/// than a name, so it is not repeated.
fn unpatterned_key_names(content: &str) -> BTreeSet<Option<String>> {
    content
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(|line| {
            KEY_SETTING_RE.captures_iter(line).filter_map(move |caps| {
                let name = caps.get(1)?;
                let after = &line[name.end()..];
                let ends_a_value = after.starts_with('=')
                    && !after
                        .trim_start_matches('=')
                        .starts_with(|c: char| !c.is_whitespace() && !matches!(c, '"' | '\''));
                is_unpatterned_key_name(name.as_str())
                    .then(|| (!ends_a_value).then(|| name.as_str().to_owned()))
            })
        })
        .collect()
}

/// Whether `name`, which ends in `key`, is bare `key` or a `_key` or
/// `.key` compound the generic pattern does not read. That pattern reads a
/// listed name at the start of `name` or after an `_` or a non-word
/// character.
fn is_unpatterned_key_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let prefix = &lower[..lower.len() - "key".len()];
    if !(prefix.is_empty() || prefix.ends_with(['_', '.'])) {
        return false;
    }
    !GENERIC_PATTERN_KEY_NAMES.iter().any(|listed| {
        lower.strip_suffix(listed).is_some_and(|before| {
            before.is_empty() || before.ends_with(|c: char| !c.is_ascii_alphanumeric())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, category: ConfigCategory, content: &str) -> ConfigFileEntry {
        ConfigFileEntry {
            path: path.into(),
            category,
            content: content.into(),
            ..Default::default()
        }
    }

    /// Bare `key=` and the `*_key=` / `*.key=` forms the generic pattern
    /// omits are hinted; a listed compound, a longer word ending in `key`,
    /// a comment line and an appended `+=` are not.
    #[test]
    fn names_the_generic_pattern_omits_are_hinted() {
        let cases: &[(&str, &[&str])] = &[
            (
                "kernel_cmdline+=\" rd.luks.key=/keyfile \"\n",
                &["rd.luks.key"],
            ),
            ("options mymod key=0xdeadbeef\n", &["key"]),
            ("options mymod KEY = abc\n", &["KEY"]),
            (
                "options mymod luks_key=x vendor.key=y\n",
                &["luks_key", "vendor.key"],
            ),
            ("options mymod xapi_key=x\n", &["xapi_key"]),
            ("options mymod api_key=x mod.secret_key=y\n", &[]),
            ("options mymod monkey=1 hotkey=2\n", &[]),
            ("# kernel_cmdline+=\" rd.luks.key=/keyfile \"\n", &[]),
            ("  # key=x\n", &[]),
            ("install_items+=\" /etc/keys/disk.key \"\n", &[]),
            ("add_dracutmodules+=\" crypt \"\nhostonly=\"yes\"\n", &[]),
        ];
        for &(content, want) in cases {
            let got: Vec<String> = unpatterned_key_names(content)
                .into_iter()
                .flatten()
                .collect();
            let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
            want.sort();
            assert_eq!(got, want, "{content:?}");
        }
    }

    /// The end of a base64 value reads like a name: the hint stays and
    /// repeats none of it.
    #[test]
    fn the_end_of_a_value_is_not_repeated() {
        for content in [
            "options mymod psk=FakeSecret1_key=\n",
            "options mymod psk=FakeSecret1_key== other=1\n",
            "options mymod psk=\"FakeSecret1_key=\"\n",
        ] {
            let hints = kernel_key_hints(&[entry(
                "/etc/modprobe.d/mymod.conf",
                ConfigCategory::KernelModule,
                content,
            )]);
            let reasons: Vec<&str> = hints.iter().map(|h| h.reason.as_str()).collect();
            assert_eq!(reasons, [KEY_REASON], "{content:?}");
        }
    }

    /// Only kernel module and initramfs files are read, one Medium hint per
    /// distinct name, and the reason names the key, never its value.
    #[test]
    fn only_kernel_module_and_initramfs_files_get_hints() {
        let files = [
            entry(
                "/etc/dracut.conf.d/90-luks.conf",
                ConfigCategory::Initramfs,
                "kernel_cmdline+=\" rd.luks.key=/keyfile \"\nkernel_cmdline+=\" rd.luks.key=/k2 \"\n",
            ),
            entry(
                "/etc/modprobe.d/mymod.conf",
                ConfigCategory::KernelModule,
                "options mymod key=0xdeadbeef\n",
            ),
            entry(
                "/etc/myapp/app.conf",
                ConfigCategory::Other,
                "key=0xdeadbeef\n",
            ),
        ];
        let hints = kernel_key_hints(&files);
        let got: Vec<(&str, &str)> = hints
            .iter()
            .map(|h| (h.path.as_str(), h.reason.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "/etc/dracut.conf.d/90-luks.conf",
                    "kernel module or initramfs setting may reference a key, \
                     sensitive parameter: rd.luks.key"
                ),
                (
                    "/etc/modprobe.d/mymod.conf",
                    "kernel module or initramfs setting may reference a key, \
                     sensitive parameter: key"
                ),
            ]
        );
        assert!(
            hints
                .iter()
                .all(|h| h.confidence == Some(Confidence::Medium))
        );
        assert!(hints.iter().all(|h| !h.reason.contains("deadbeef")));
    }
}
