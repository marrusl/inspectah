//! The one registration rewrite of `/etc/rhsm/rhsm.conf` that is not an
//! operator change.
//!
//! Registering a RHEL host rewrites the packaged `proxy_port =` line in
//! `rhsm.conf` to `proxy_port =-1`, which subscription-manager reads as
//! "no proxy port", the same as the empty value. `rpm -Va` then reports
//! the file's content changed (`S.5....T.`) on every registered host,
//! although no one configured anything. An empty `proxy_port` and
//! `proxy_port = -1` count as the same value (Mark Russell, 2026-12-19).
//!
//! The scan does not hold the packaged file, but the rpm database holds
//! its digest. [`is_registration_rewrite_only`] puts the packaged line
//! back in place of every `proxy_port = -1` line and compares the
//! result's digest with the packaged one. Only an exact match counts, so
//! a file with any other change (a real proxy, a Satellite hostname, a
//! changed `baseurl`) stays modified, `-1` line and all.
//!
//! The rpm inspector applies this to its `rpm -Va` rows
//! ([`drop_registration_rewrite`]), so the row is gone before anything
//! reads it: the config section never collects the file, and no package
//! is reported as having changed files for it, on one host or in a
//! fleet.

use super::admit;
use inspectah_core::traits::executor::Executor;
use inspectah_core::types::rpm::{FileOwnershipEntry, RpmVaEntry, rpm_va_content_changed};
use sha2::{Digest, Sha256};
use std::path::Path;

/// The only file the exception applies to.
const RHSM_CONF: &str = "/etc/rhsm/rhsm.conf";

/// The only key the exception applies to.
const PROXY_PORT_KEY: &str = "proxy_port";

/// The value registration writes for "no proxy port".
const NO_PROXY_PORT: &str = "-1";

/// Spellings of the packaged line to try in place of the registration
/// line. The packaged file ships `proxy_port =`; the others cover a
/// package build that spaces it differently. A spelling that is not the
/// packaged one cannot match its digest, so trying more is safe.
const PACKAGED_LINE_SPELLINGS: &[&str] = &["proxy_port =", "proxy_port=", "proxy_port = "];

/// `rpm --queryformat` template: each file of the owning package as its
/// path, a tab and its hex digest. The argv is passed unshelled, so the
/// `\t` and `\n` are escapes `rpm` expands.
const FILE_DIGESTS_QUERY_FORMAT: &str = "[%{FILENAMES}\\t%{FILEDIGESTS}\\n]";

/// Hex length of a SHA-256 digest, the algorithm RHEL packages use. A
/// package with another digest algorithm never matches, and its file
/// stays modified.
const SHA256_HEX_LEN: usize = 64;

/// Largest `rhsm.conf` read; the packaged file is a few KiB.
const MAX_READ: usize = 1024 * 1024;

/// The `rpm -Va` flags the rewrite can set, by position: size (`S`),
/// digest (`5`) and mtime (`T`). Any other flag (mode, owner, group,
/// link, device, capabilities, or `?` for a test rpm could not run) is a
/// change the rewrite does not explain.
const REWRITE_FLAGS: &[(usize, u8)] = &[(0, b'S'), (2, b'5'), (7, b'T')];

/// What `rpm -Va` prints for a flag whose test passed.
const FLAG_UNCHANGED: u8 = b'.';

/// Removes the `rhsm.conf` row from `entries` when the file's only
/// difference from the package is registration's `proxy_port` rewrite.
/// The row is kept when rpm reports any flag but size, digest and mtime,
/// or when [`is_registration_rewrite_only`] does not prove the rewrite.
///
/// It is also kept when `file_ownership` does not list the file, as when
/// the ownership query failed. The config section's /etc walk skips only
/// listed files and those with a row, so a dropped row for an unlisted
/// file would be collected as unowned and carried, rewrite and all.
pub(crate) fn drop_registration_rewrite(
    exec: &dyn Executor,
    file_ownership: &[FileOwnershipEntry],
    entries: &mut Vec<RpmVaEntry>,
) {
    entries.retain(|entry| {
        !(entry.path == RHSM_CONF
            && changes_only_content_and_mtime(&entry.flags)
            && is_listed(file_ownership, &entry.path)
            && is_registration_rewrite_only(exec, &entry.path))
    });
}

/// Whether `file_ownership` lists `path` under any package.
fn is_listed(file_ownership: &[FileOwnershipEntry], path: &str) -> bool {
    file_ownership
        .iter()
        .any(|entry| entry.paths.iter().any(|p| p == path))
}

/// Whether `flags` report a content change and nothing but size, digest
/// and mtime. False for a `missing` row.
fn changes_only_content_and_mtime(flags: &str) -> bool {
    rpm_va_content_changed(flags)
        && flags
            .bytes()
            .enumerate()
            .all(|(i, flag)| flag == FLAG_UNCHANGED || REWRITE_FLAGS.contains(&(i, flag)))
}

/// Whether `path` is `rhsm.conf` and its only difference from the
/// packaged file is `proxy_port` going from empty to `-1`.
///
/// False for any other path, a file config collection would not open, an
/// unreadable file, a failed rpm query, or any other difference from the
/// packaged content.
fn is_registration_rewrite_only(exec: &dyn Executor, path: &str) -> bool {
    if path != RHSM_CONF {
        return false;
    }
    // The same admission config collection applies before any read: a
    // link to a file outside /etc, or to one another section keeps, is
    // never opened, and the config section then warns about it as usual.
    if !admit::may_read_to_decide(exec, path) {
        return false;
    }
    let Ok(content) = exec.read_file_bytes(Path::new(path), MAX_READ) else {
        return false;
    };
    let Ok(content) = std::str::from_utf8(&content) else {
        return false;
    };
    let result = exec.run(
        "rpm",
        &["-qf", "--queryformat", FILE_DIGESTS_QUERY_FORMAT, path],
    );
    if !result.success() {
        return false;
    }
    let digests = packaged_digests(&result.stdout, path);
    matches_packaged_digest(content, &digests)
}

/// The digests the query output records for `path`, one per owning
/// package.
fn packaged_digests<'a>(stdout: &'a str, path: &str) -> Vec<&'a str> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(file, _)| *file == path)
        .map(|(_, digest)| digest)
        .collect()
}

/// Whether `content` with its registration lines put back as the
/// packaged line hashes to one of `digests`. False when the content has
/// no registration line, since rpm then reported some other change.
fn matches_packaged_digest(content: &str, digests: &[&str]) -> bool {
    if !content.lines().any(is_registration_line) {
        return false;
    }
    PACKAGED_LINE_SPELLINGS.iter().any(|spelling| {
        let restored = restore_packaged_line(content, spelling);
        let actual = hex_sha256(restored.as_bytes());
        digests
            .iter()
            .any(|d| d.len() == SHA256_HEX_LEN && d.eq_ignore_ascii_case(&actual))
    })
}

/// A `proxy_port = -1` line, any spacing around `=` and after the value.
/// A line with leading whitespace is a continuation of the previous
/// value in the INI syntax subscription-manager reads, so it never
/// matches.
fn is_registration_line(line: &str) -> bool {
    line.strip_prefix(PROXY_PORT_KEY)
        .and_then(|rest| rest.trim_start().strip_prefix('='))
        .is_some_and(|value| value.trim() == NO_PROXY_PORT)
}

/// `content` with every registration line replaced by `packaged`,
/// keeping each line's own ending.
fn restore_packaged_line(content: &str, packaged: &str) -> String {
    let mut restored = String::with_capacity(content.len());
    for line in content.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        if is_registration_line(body) {
            restored.push_str(packaged);
            restored.push_str(&line[body.len()..]);
        } else {
            restored.push_str(line);
        }
    }
    restored
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::traits::executor::ExecResult;

    /// A made-up packaged file; the real one is longer but the same kind.
    const PACKAGED: &str = "\
# Red Hat Subscription Manager Configuration File:

[server]
hostname = subscription.example.test
prefix = /subscription
port = 443
proxy_hostname =
proxy_port =

[rhsm]
baseurl = https://cdn.example.test
";

    fn query_key(path: &str) -> String {
        format!("rpm -qf --queryformat {FILE_DIGESTS_QUERY_FORMAT} {path}")
    }

    fn query_output(path: &str) -> String {
        format!(
            "/etc/rhsm\t\n{path}\t{}\n/etc/rhsm/logging.conf\t{}\n",
            hex_sha256(PACKAGED.as_bytes()),
            hex_sha256(b"other\n"),
        )
    }

    /// File ownership listing `path` under its owner.
    fn owning(path: &str) -> Vec<FileOwnershipEntry> {
        vec![FileOwnershipEntry {
            package_name: "subscription-manager".into(),
            paths: vec![path.into()],
        }]
    }

    fn exec_with(path: &str, content: &str) -> MockExecutor {
        MockExecutor::new().with_file(path, content).with_command(
            &query_key(path),
            ExecResult {
                stdout: query_output(path),
                exit_code: 0,
                ..Default::default()
            },
        )
    }

    #[test]
    fn only_the_proxy_port_rewrite_reads_as_packaged() {
        let cases: &[(&str, &str, &str, bool)] = &[
            (
                "registration rewrite, no space",
                RHSM_CONF,
                "proxy_port =-1",
                true,
            ),
            ("spaces both sides", RHSM_CONF, "proxy_port = -1", true),
            ("no spaces", RHSM_CONF, "proxy_port=-1", true),
            ("trailing space", RHSM_CONF, "proxy_port = -1 ", true),
            ("real port", RHSM_CONF, "proxy_port = 3128", false),
            ("leading whitespace", RHSM_CONF, "  proxy_port = -1", false),
            ("other key", RHSM_CONF, "proxy_portal = -1", false),
            (
                "same change in another file",
                "/etc/rhsm/other.conf",
                "proxy_port =-1",
                false,
            ),
        ];
        for (name, path, line, expected) in cases {
            let content = PACKAGED.replace("proxy_port =\n", &format!("{line}\n"));
            let exec = exec_with(path, &content);
            assert_eq!(
                is_registration_rewrite_only(&exec, path),
                *expected,
                "{name}"
            );
        }
    }

    #[test]
    fn another_change_keeps_the_file_modified() {
        let cases: &[(&str, &str)] = &[
            ("proxy host", "proxy_hostname =\n"),
            ("baseurl", "baseurl = https://cdn.example.test\n"),
            ("hostname", "hostname = subscription.example.test\n"),
        ];
        let replacements = [
            "proxy_hostname = proxy.example.test\n",
            "baseurl = https://mirror.example.test\n",
            "hostname = satellite.example.test\n",
        ];
        for ((name, from), to) in cases.iter().zip(replacements) {
            let content = PACKAGED
                .replace("proxy_port =\n", "proxy_port =-1\n")
                .replace(from, to);
            let exec = exec_with(RHSM_CONF, &content);
            assert!(!is_registration_rewrite_only(&exec, RHSM_CONF), "{name}");
        }
    }

    #[test]
    fn packaged_content_without_the_rewrite_is_not_matched() {
        // rpm flagged the file for a reason this check cannot see, such
        // as a stale digest; with no registration line it is left alone.
        let exec = exec_with(RHSM_CONF, PACKAGED);
        assert!(!is_registration_rewrite_only(&exec, RHSM_CONF));
    }

    #[test]
    fn failed_query_keeps_the_file_modified() {
        let content = PACKAGED.replace("proxy_port =\n", "proxy_port =-1\n");
        let exec = MockExecutor::new().with_file(RHSM_CONF, &content);
        assert!(!is_registration_rewrite_only(&exec, RHSM_CONF));
    }

    /// The rewrite's row is dropped only when rpm reports nothing but
    /// size, digest and mtime; any other flag keeps it, and so does a
    /// row for another file.
    #[test]
    fn only_a_content_and_mtime_row_is_dropped() {
        let content = PACKAGED.replace("proxy_port =\n", "proxy_port =-1\n");
        let cases: &[(&str, &str, &str, bool)] = &[
            ("size, digest, mtime", RHSM_CONF, "S.5....T.", true),
            ("digest only", RHSM_CONF, "..5......", true),
            ("owner changed too", RHSM_CONF, "S.5..U.T.", false),
            ("mode changed too", RHSM_CONF, "SM5....T.", false),
            ("group changed too", RHSM_CONF, "S.5...GT.", false),
            ("a test rpm could not run", RHSM_CONF, "S.?....T.", false),
            ("mtime only", RHSM_CONF, ".......T.", false),
            ("missing", RHSM_CONF, "missing", false),
            ("another file", "/etc/rhsm/other.conf", "S.5....T.", false),
        ];
        for (name, path, flags, dropped) in cases {
            let exec = exec_with(path, &content);
            let mut entries = vec![RpmVaEntry {
                path: (*path).into(),
                flags: (*flags).into(),
                package: Some("subscription-manager".into()),
            }];
            drop_registration_rewrite(&exec, &owning(path), &mut entries);
            assert_eq!(entries.is_empty(), *dropped, "{name}");
        }
    }

    /// A proven rewrite keeps its row when file ownership does not list
    /// the file: the /etc walk would otherwise collect it as unowned.
    #[test]
    fn an_unlisted_file_keeps_its_row() {
        let content = PACKAGED.replace("proxy_port =\n", "proxy_port =-1\n");
        let cases: &[(&str, Vec<FileOwnershipEntry>)] = &[
            ("ownership query failed", Vec::new()),
            ("listed without rhsm.conf", owning("/etc/rhsm/logging.conf")),
        ];
        for (name, ownership) in cases {
            let exec = exec_with(RHSM_CONF, &content);
            let mut entries = vec![RpmVaEntry {
                path: RHSM_CONF.into(),
                flags: "S.5....T.".into(),
                package: Some("subscription-manager".into()),
            }];
            drop_registration_rewrite(&exec, ownership, &mut entries);
            assert_eq!(entries.len(), 1, "{name}");
        }
    }

    /// An rhsm.conf that is a link config collection refuses to open is
    /// never read, so its row stays and the config section warns about
    /// the link as it does for any other.
    #[test]
    fn a_refused_link_is_never_read() {
        const OUTSIDE: &str = "/opt/rhsm/rhsm.conf";
        let content = PACKAGED.replace("proxy_port =\n", "proxy_port =-1\n");
        let exec = MockExecutor::new()
            .with_link(RHSM_CONF, OUTSIDE)
            .with_file(OUTSIDE, &content)
            .with_command(
                &query_key(RHSM_CONF),
                ExecResult {
                    stdout: query_output(RHSM_CONF),
                    exit_code: 0,
                    ..Default::default()
                },
            );
        let mut entries = vec![RpmVaEntry {
            path: RHSM_CONF.into(),
            flags: "S.5....T.".into(),
            package: Some("subscription-manager".into()),
        }];
        drop_registration_rewrite(&exec, &owning(RHSM_CONF), &mut entries);
        assert_eq!(entries.len(), 1, "the row stays");
        assert!(!exec.was_read(RHSM_CONF), "the link is not read");
        assert!(!exec.was_read(OUTSIDE), "its target is not read");
    }

    #[test]
    fn crlf_line_endings_are_kept() {
        let packaged = "[server]\r\nproxy_port =\r\n";
        let scanned = "[server]\r\nproxy_port =-1\r\n";
        let digest = hex_sha256(packaged.as_bytes());
        assert!(matches_packaged_digest(scanned, &[digest.as_str()]));
    }
}
