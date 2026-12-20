//! Redaction hints for `key=` settings in kernel module and initramfs
//! config.
//!
//! The generic credential pattern leaves bare `key=` alone, since in most
//! of `/etc` it is too broad, and it reads only a fixed list of `*_key=`
//! compounds (`api_key`, `secret_key` and the like). In `/etc/dracut.conf.d/`
//! and `/etc/modprobe.d/` a key setting is a LUKS or module key reference
//! as often as not (`kernel_cmdline+=" rd.luks.key=/keyfile "`), so a file
//! there that sets one gets a hint, and the snapshot is not labelled
//! fully redacted over it unless a pattern replaced the value.
//!
//! The hint is High confidence: `redact()` clears it when every value of
//! its key ([`key_setting_values`]) is a token the run issued, and reports
//! it unresolved otherwise. A Medium hint could never clear.

use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry};
use inspectah_core::types::redaction::{Confidence, RedactionHint};
use regex::Regex;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::LazyLock;

/// What every reason [`kernel_key_hints`] writes starts with; the key name
/// follows it. `redact()` reads a hint whose reason starts with this as
/// one of these, and resolves it against [`key_setting_values`].
pub const KERNEL_KEY_HINT_REASON: &str =
    "kernel module or initramfs setting may reference a key, sensitive parameter: ";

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

/// The hints for the kernel module and initramfs files among `files`: one
/// per distinct key name a file sets, in file order.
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
                    reason: format!("{KERNEL_KEY_HINT_REASON}{name}"),
                    confidence: Some(Confidence::High),
                })
        })
        .collect()
}

/// The key names `content` sets that the generic pattern does not read:
/// bare `key`, and any `*_key` or `*.key` that is not one of
/// [`GENERIC_PATTERN_KEY_NAMES`]. Comment lines are skipped, as the
/// redaction pass skips them.
fn unpatterned_key_names(content: &str) -> BTreeSet<String> {
    content
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(|line| KEY_SETTING_RE.captures_iter(line))
        .filter_map(|caps| caps.get(1).map(|m| m.as_str().to_owned()))
        .filter(|name| is_unpatterned_key_name(name))
        .collect()
}

/// Where each value of the setting `name` is in `content`: at every place
/// [`kernel_key_hints`] reads a key name from (a line that is not a comment,
/// the whole run of name characters, then `=`) whose name is `name`
/// exactly. A value starts past the `=` and any spaces or tabs and runs to
/// the next whitespace, so it holds any quotes written around or after it;
/// an empty value is an empty range.
pub fn key_setting_values(content: &str, name: &str) -> Vec<Range<usize>> {
    let mut values = Vec::new();
    let mut offset = 0;
    for line in content.split_inclusive('\n') {
        if !line.trim_start().starts_with('#') {
            for caps in KEY_SETTING_RE.captures_iter(line) {
                let (Some(whole), Some(found)) = (caps.get(0), caps.get(1)) else {
                    continue;
                };
                if found.as_str() != name {
                    continue;
                }
                let rest = &line[whole.end()..];
                let start = whole.end() + (rest.len() - rest.trim_start_matches([' ', '\t']).len());
                let end = line[start..]
                    .find(char::is_whitespace)
                    .map_or(line.len(), |i| start + i);
                values.push(offset + start..offset + end);
            }
        }
        offset += line.len();
    }
    values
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
            let got: Vec<String> = unpatterned_key_names(content).into_iter().collect();
            let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
            want.sort();
            assert_eq!(got, want, "{content:?}");
        }
    }

    /// Each non-comment setting of the name, and only that name, gives its
    /// value up to the next whitespace, quotes included.
    #[test]
    fn key_setting_values_find_each_setting_of_the_name() {
        let cases: &[(&str, &str, &[&str])] = &[
            ("options m key=abc debug=1\n", "key", &["abc"]),
            (
                "kernel_cmdline+=\" rd.luks.key=abc \"\n",
                "rd.luks.key",
                &["abc"],
            ),
            (
                "kernel_cmdline+=\"rd.luks.key=abc\"\n",
                "rd.luks.key",
                &["abc\""],
            ),
            ("# key for m\noptions m key=abc\n", "key", &["abc"]),
            ("options m hotkey=1 key = abc\n", "key", &["abc"]),
            ("options m key=\noptions n key=b\n", "key", &["", "b"]),
            ("options m key=\"a b\"\n", "key", &["\"a"]),
            ("options m KEY=abc\n", "key", &[]),
        ];
        for &(content, name, want) in cases {
            let got: Vec<&str> = key_setting_values(content, name)
                .into_iter()
                .map(|r| &content[r])
                .collect();
            assert_eq!(got, want, "{content:?}");
        }
    }

    /// Only kernel module and initramfs files are read, one High hint per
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
        assert!(hints.iter().all(|h| h.confidence == Some(Confidence::High)));
        assert!(hints.iter().all(|h| !h.reason.contains("deadbeef")));
    }
}
