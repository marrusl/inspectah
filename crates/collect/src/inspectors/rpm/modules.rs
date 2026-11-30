use inspectah_core::traits::executor::Executor;
use inspectah_core::types::FindingKind;
use inspectah_core::types::rpm::{
    EnabledModuleStream, FileOwnershipEntry, RpmVaEntry, VersionLockEntry,
};
use std::collections::HashSet;
use std::path::Path;

/// Parse enabled module streams from /etc/dnf/modules.d/*.module
pub fn parse_module_streams(exec: &dyn Executor) -> Vec<EnabledModuleStream> {
    let mut streams = Vec::new();
    let modules_dir = Path::new("/etc/dnf/modules.d");

    let entries = match exec.read_dir(modules_dir) {
        Ok(entries) => entries,
        Err(_) => return streams,
    };

    for entry in entries {
        if !entry.ends_with(".module") {
            continue;
        }

        let path = modules_dir.join(&entry);
        let content = match exec.read_file(&path) {
            Ok(content) => content,
            Err(_) => continue,
        };

        if let Some(stream) = parse_module_file_content(&content) {
            streams.push(stream);
        }
    }

    streams
}

fn parse_module_file_content(content: &str) -> Option<EnabledModuleStream> {
    let mut module_name = String::new();
    let mut stream = String::new();
    let mut profiles = Vec::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            let value = value.trim();

            match key {
                "name" => module_name = value.to_string(),
                "stream" => stream = value.to_string(),
                "profiles" => {
                    profiles = value
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
                _ => {}
            }
        }
    }

    if !module_name.is_empty() && !stream.is_empty() {
        Some(EnabledModuleStream {
            module_name,
            stream,
            profiles,
            disposition: FindingKind::included(),
            locked: false,
            baseline_match: false,
            aggregate: None,
        })
    } else {
        None
    }
}

/// Parse version lock entries from versionlock configuration.
///
/// On RHEL 9 and 10 the yum path is a link to the dnf one, so the same
/// lines are read twice: a line already seen is skipped, or the
/// Containerfile would lock each package twice.
pub fn parse_version_locks(exec: &dyn Executor) -> Vec<VersionLockEntry> {
    let mut locks: Vec<VersionLockEntry> = Vec::new();

    // Try common versionlock plugin config locations
    let config_paths = [
        "/etc/yum/pluginconf.d/versionlock.list",
        "/etc/dnf/plugins/versionlock.list",
    ];

    for config_path in &config_paths {
        let path = Path::new(config_path);
        let content = match exec.read_file(path) {
            Ok(content) => content,
            Err(_) => continue,
        };

        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if locks.iter().any(|l| l.raw_pattern == line) {
                continue;
            }
            locks.push(parse_versionlock_line(line));
        }
    }

    locks
}

/// One versionlock line. dnf writes `name-epoch:version-release.arch`
/// (`curl-0:7.76.1-44.el9_9.1.*`); the yum plugin wrote
/// `epoch:name-version-release.arch`. A line in neither form keeps only
/// its raw pattern, which is what the Containerfile locks.
fn parse_versionlock_line(line: &str) -> VersionLockEntry {
    let fields = line.split_once(':').and_then(|(before, after)| {
        let (vr_or_nvr, arch) = after.rsplit_once('.')?;
        if let Ok(epoch) = before.parse::<i32>() {
            let (nv, release) = vr_or_nvr.rsplit_once('-')?;
            let (name, version) = nv.rsplit_once('-')?;
            Some((name, epoch, version, release, arch))
        } else {
            let (name, epoch) = before.rsplit_once('-')?;
            let epoch = epoch.parse::<i32>().ok()?;
            let (version, release) = vr_or_nvr.rsplit_once('-')?;
            Some((name, epoch, version, release, arch))
        }
    });
    let mut entry = VersionLockEntry {
        raw_pattern: line.to_owned(),
        disposition: FindingKind::included(),
        ..Default::default()
    };
    if let Some((name, epoch, version, release, arch)) = fields {
        entry.name = name.to_owned();
        entry.epoch = epoch;
        entry.version = version.to_owned();
        entry.release = release.to_owned();
        entry.arch = arch.to_owned();
    }
    entry
}

/// The `flags` of an entry for a file `rpm -Va` reports missing.
pub const RPM_VA_MISSING: &str = "missing";

/// How a line for a missing file starts: `missing` and 3 spaces, then the
/// attribute marker.
const RPM_VA_MISSING_PREFIX: &str = "missing   ";

/// The width of the verify flags (`S.5....T.`) that start any other line.
const RPM_VA_FLAGS_WIDTH: usize = 9;

/// What separates the verify flags from the attribute marker.
const RPM_VA_FLAGS_SEPARATOR: &str = "  ";

/// The states rpm prints after the path of a file whose state is not
/// normal (`stateStr` in rpm's `lib/verify.c`), as ` (<state>)`.
const RPM_VA_STATE_SUFFIXES: &[&str] = &[
    " (replaced)",
    " (net shared)",
    " (not installed)",
    " (no state)",
    " (wrong color)",
];

/// Parse `rpm -Va` output into one entry per file it reports.
///
/// A line is a fixed-width prefix, the path, and an optional state suffix
/// (`process-docs/skills/rpm-output-field-parsing.md`):
///
/// ```text
/// S.5....T.  c /etc/acme.conf      9 flags, 2 spaces, marker, space, path
/// missing   d /etc/acme/doc        "missing", 3 spaces, marker, space, path
/// .........    /etc/acme/old (replaced)
/// ```
///
/// The marker column (`c`, `d`, `g`, `l`, `r`, or a space) is one
/// character, skipped whatever it holds, so no marker reaches the path.
/// The text after it is the rest of the line, spaces included: rpm quotes
/// nothing, so nothing is trimmed. A line in neither layout is skipped.
///
/// The bytes cannot say whether a ` (<state>)` ending is a state or part
/// of the file's name: a missing file named `/etc/x (replaced)` prints the
/// same line as a missing, replaced `/etc/x`. `file_ownership`, every
/// path the rpmdb records, decides it, since rpm verifies only paths it
/// records: text the rpmdb records is the path as printed, and otherwise a
/// state suffix is removed when the rpmdb records what is left. When the
/// rpmdb records both, the text is kept whole; when it records neither,
/// or the ownership query failed, the text is kept whole too.
pub fn parse_rpm_va(output: &str, file_ownership: &[FileOwnershipEntry]) -> Vec<RpmVaEntry> {
    let lines: Vec<(&str, &str)> = output.split('\n').filter_map(parse_rpm_va_line).collect();
    // Only text ending in a state suffix needs the rpmdb, and most
    // reports have none, so the ownership list is walked only for those.
    let candidates: HashSet<&str> = lines
        .iter()
        .filter_map(|&(_, text)| strip_state_suffix(text).map(|stem| [text, stem]))
        .flatten()
        .collect();
    let recorded: HashSet<&str> = if candidates.is_empty() {
        HashSet::new()
    } else {
        file_ownership
            .iter()
            .flat_map(|entry| &entry.paths)
            .map(String::as_str)
            .filter(|path| candidates.contains(path))
            .collect()
    };
    lines
        .into_iter()
        .map(|(flags, text)| {
            let path = match strip_state_suffix(text) {
                Some(stem) if !recorded.contains(text) && recorded.contains(stem) => stem,
                _ => text,
            };
            RpmVaEntry {
                path: path.to_string(),
                flags: flags.to_string(),
                package: None,
            }
        })
        .collect()
}

/// One `rpm -Va` line, without its newline, as its flags and the text
/// after the marker; see [`parse_rpm_va`].
fn parse_rpm_va_line(line: &str) -> Option<(&str, &str)> {
    let (flags, rest) = match line.strip_prefix(RPM_VA_MISSING_PREFIX) {
        Some(rest) => (RPM_VA_MISSING, rest),
        None => {
            let flags = line.get(..RPM_VA_FLAGS_WIDTH)?;
            let rest = line[RPM_VA_FLAGS_WIDTH..].strip_prefix(RPM_VA_FLAGS_SEPARATOR)?;
            (flags, rest)
        }
    };
    let mut after_marker = rest.chars();
    after_marker.next()?;
    let text = after_marker.as_str().strip_prefix(' ')?;
    text.starts_with('/').then_some((flags, text))
}

/// `text` without a recognised state suffix, or `None` when it ends in
/// none.
fn strip_state_suffix(text: &str) -> Option<&str> {
    RPM_VA_STATE_SUFFIXES
        .iter()
        .find_map(|suffix| text.strip_suffix(suffix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;

    #[test]
    fn test_parse_module_streams() {
        let module_content = "name=nodejs\nstream=18\nprofiles=default,development\n";
        let mock = MockExecutor::new()
            .with_dir("/etc/dnf/modules.d", vec!["nodejs.module"])
            .with_file("/etc/dnf/modules.d/nodejs.module", module_content);

        let streams = parse_module_streams(&mock);
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].module_name, "nodejs");
        assert_eq!(streams[0].stream, "18");
        assert_eq!(streams[0].profiles.len(), 2);
        assert!(streams[0].profiles.contains(&"default".to_string()));
    }

    #[test]
    fn test_parse_module_streams_empty_dir() {
        let mock = MockExecutor::new();
        let streams = parse_module_streams(&mock);
        assert_eq!(streams.len(), 0);
    }

    #[test]
    fn test_parse_version_locks() {
        let lock_content = "0:vim-enhanced-9.0.1592-1.el9.x86_64\n0:kernel-5.14.0-362.el9.x86_64\n";
        let mock =
            MockExecutor::new().with_file("/etc/yum/pluginconf.d/versionlock.list", lock_content);

        let locks = parse_version_locks(&mock);
        assert_eq!(locks.len(), 2);

        let vim_lock = locks.iter().find(|l| l.name == "vim-enhanced");
        assert!(vim_lock.is_some());
        let vim = vim_lock.unwrap();
        assert_eq!(vim.version, "9.0.1592");
        assert_eq!(vim.release, "1.el9");
        assert_eq!(vim.arch, "x86_64");
        assert_eq!(vim.epoch, 0);
    }

    /// RHEL 9 and 10 write the dnf form, and the yum path links to the
    /// dnf file, so the mock serves the same content at both paths (mock
    /// reads do not follow links): each lock is parsed once, with its name.
    #[test]
    fn a_dnf_versionlock_list_read_through_its_link_is_parsed_once() {
        const LIST: &str = "# Added lock on Thu Nov 20\ncurl-0:7.76.1-44.el9_9.1.*\n";
        let mock = MockExecutor::new()
            .with_file("/etc/dnf/plugins/versionlock.list", LIST)
            .with_file("/etc/yum/pluginconf.d/versionlock.list", LIST);

        let locks = parse_version_locks(&mock);
        let parsed: Vec<_> = locks
            .iter()
            .map(|l| {
                (
                    l.raw_pattern.as_str(),
                    l.name.as_str(),
                    l.epoch,
                    l.version.as_str(),
                    l.release.as_str(),
                    l.arch.as_str(),
                )
            })
            .collect();
        assert_eq!(
            parsed,
            [(
                "curl-0:7.76.1-44.el9_9.1.*",
                "curl",
                0,
                "7.76.1",
                "44.el9_9.1",
                "*"
            )]
        );
    }

    #[test]
    fn test_parse_rpm_va() {
        let output = "S.5....T.  c /etc/httpd/conf/httpd.conf\n..5....T.  c /etc/sysconfig/httpd\n";
        let entries = parse_rpm_va(output, &[]);

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "/etc/httpd/conf/httpd.conf");
        assert_eq!(entries[0].flags, "S.5....T.");
        assert_eq!(entries[1].path, "/etc/sysconfig/httpd");
        assert_eq!(entries[1].flags, "..5....T.");
    }

    /// `rpm -V` of a probe package with every file modified, then with
    /// every file removed, then with one file taken over by a second
    /// package (`--replacefiles`), and `rpm -Vv` of a package with
    /// `_netsharedpath` and `--excludedocs` paths. Byte-exact captures from
    /// RHEL 9.8 (rpm 4.16.1.3) and RHEL 10.2 (rpm 4.19.1.1), identical on
    /// both.
    const MODIFIED: &str = include_str!("../../../../../testdata/fixtures/rpm-va/modified-V.out");
    const MISSING: &str = include_str!("../../../../../testdata/fixtures/rpm-va/missing-V.out");
    const REPLACED: &str = include_str!("../../../../../testdata/fixtures/rpm-va/replaced-V.out");
    const STATES: &str = include_str!("../../../../../testdata/fixtures/rpm-va/states-Vv.out");

    /// The rpmdb as `parse_rpm_va` reads it: one package owning `paths`.
    fn owning(paths: &[&str]) -> Vec<FileOwnershipEntry> {
        vec![FileOwnershipEntry {
            package_name: "probe".into(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
        }]
    }

    /// Every line of the captures parses to its path, whatever its
    /// attribute marker, with spaces in the path kept and a state suffix
    /// removed from a path the rpmdb records.
    #[test]
    fn every_measured_line_parses_to_its_path() {
        /// One parsed entry, as `(flags, path)`.
        type Entry = (String, String);
        let modified = |flags: &str, path: &str| (flags.to_string(), path.to_string());
        let cases: Vec<(&str, &str, Vec<Entry>)> = vec![
            (
                "every marker and the no-marker space",
                MODIFIED,
                vec![
                    modified("S.5....T.", "/etc/rpmva-probe/ lead-space"),
                    modified("S.5....T.", "/etc/rpmva-probe/config"),
                    modified("S.5....T.", "/etc/rpmva-probe/config-doc"),
                    modified("S.5....T.", "/etc/rpmva-probe/config-missingok"),
                    modified("S.5....T.", "/etc/rpmva-probe/config-noreplace"),
                    modified("S.5....T.", "/etc/rpmva-probe/config-noreplace-missingok"),
                    modified("S.5....T.", "/etc/rpmva-probe/doc"),
                    modified("S.5....T.", "/etc/rpmva-probe/embedded space"),
                    modified(".M.......", "/etc/rpmva-probe/ghost"),
                    modified(".M.......", "/etc/rpmva-probe/ghost-config"),
                    modified("S.5....T.", "/etc/rpmva-probe/license"),
                    modified("SM5....T.", "/etc/rpmva-probe/plain"),
                    modified("S.5....T.", "/etc/rpmva-probe/readme"),
                    modified("S.5....T.", "/etc/rpmva-probe/trail-space "),
                    modified("S.5....T.", "/usr/share/rpmva-probe/usrdoc"),
                ],
            ),
            (
                "missing lines",
                MISSING,
                [
                    "/etc/rpmva-probe/ lead-space",
                    "/etc/rpmva-probe/config",
                    "/etc/rpmva-probe/config-doc",
                    "/etc/rpmva-probe/config-noreplace",
                    "/etc/rpmva-probe/doc",
                    "/etc/rpmva-probe/embedded space",
                    "/etc/rpmva-probe/license",
                    "/etc/rpmva-probe/plain",
                    "/etc/rpmva-probe/readme",
                    "/etc/rpmva-probe/trail-space ",
                ]
                .into_iter()
                .map(|path| modified(RPM_VA_MISSING, path))
                .collect(),
            ),
            (
                "net shared and not installed, printed with -v",
                STATES,
                vec![
                    modified(".........", "/etc/rpmva-netshared/shared"),
                    modified(".........", "/etc/rpmva-netshared/shared-config"),
                    modified("S.5....T.", "/etc/rpmva-states/config"),
                    modified(".........", "/etc/rpmva-states/config-doc"),
                    modified(".........", "/etc/rpmva-states/doc"),
                    modified("S.5....T.", "/etc/rpmva-states/plain"),
                ],
            ),
        ];
        for (name, output, expected) in cases {
            // The probe packages own every path they report.
            let paths: Vec<&str> = expected.iter().map(|(_, path)| path.as_str()).collect();
            let parsed: Vec<Entry> = parse_rpm_va(output, &owning(&paths))
                .into_iter()
                .map(|e| (e.flags, e.path))
                .collect();
            assert_eq!(parsed, expected, "{name}");
        }

        let replaced = parse_rpm_va(REPLACED, &owning(&["/etc/rpmva-probe/plain"]));
        assert_eq!(replaced.len(), 15);
        let plain: Vec<_> = replaced
            .iter()
            .filter(|e| e.path.starts_with("/etc/rpmva-probe/plain"))
            .map(|e| (e.flags.as_str(), e.path.as_str()))
            .collect();
        assert_eq!(
            plain,
            [(".........", "/etc/rpmva-probe/plain")],
            "(replaced)"
        );
    }

    /// The marker column is read as one character, whatever it holds, so
    /// a marker rpm has not been seen to print cannot shift the path, and
    /// a line in neither layout is skipped.
    #[test]
    fn the_marker_column_never_reaches_the_path() {
        let cases: &[(&str, Option<(&str, &str)>)] = &[
            ("S.5....T.  x /etc/x", Some(("S.5....T.", "/etc/x"))),
            ("S.5....T.  \u{e9} /etc/x", Some(("S.5....T.", "/etc/x"))),
            ("missing   x /etc/x", Some((RPM_VA_MISSING, "/etc/x"))),
            ("S.5....T.  c /etc/x\r", Some(("S.5....T.", "/etc/x\r"))),
            ("S.5....T.  /etc/x", None),
            ("S.5....T.  c etc/x", None),
            ("error: something", None),
            ("", None),
        ];
        for (line, expected) in cases {
            let entries = parse_rpm_va(&format!("{line}\n"), &owning(&["/etc/x"]));
            let got = entries.first().map(|e| (e.flags.as_str(), e.path.as_str()));
            assert_eq!(got, *expected, "{line:?}");
            assert!(entries.len() <= 1, "{line:?}");
        }
    }

    /// A ` (<state>)` ending is a state only when the rpmdb records the
    /// path without it and not the text with it, so the same raw line
    /// reads differently by what the rpmdb records.
    #[test]
    fn a_state_suffix_is_removed_only_from_a_path_the_rpmdb_records() {
        let mut cases: Vec<(String, String, Vec<String>, String)> = Vec::new();
        for suffix in RPM_VA_STATE_SUFFIXES {
            let named = format!("/etc/x{suffix}");
            cases.push((
                format!("a missing file named with{suffix}"),
                format!("missing     {named}"),
                vec![named.clone()],
                named.clone(),
            ));
            cases.push((
                format!("a missing file named with{suffix}, and /etc/x owned too"),
                format!("missing     {named}"),
                vec![named.clone(), "/etc/x".into()],
                named.clone(),
            ));
            cases.push((
                format!("a missing /etc/x in state{suffix}"),
                format!("missing     {named}"),
                vec!["/etc/x".into()],
                "/etc/x".into(),
            ));
        }
        let case = |name: &str, line: &str, owned: &[&str], path: &str| {
            (
                name.to_string(),
                line.to_string(),
                owned.iter().map(|p| p.to_string()).collect(),
                path.to_string(),
            )
        };
        cases.extend([
            case(
                "a replaced ordinary path",
                ".........    /etc/x (replaced)",
                &["/etc/x"],
                "/etc/x",
            ),
            case(
                "a replaced file whose own name ends in (replaced)",
                ".........    /etc/x (replaced) (replaced)",
                &["/etc/x (replaced)"],
                "/etc/x (replaced)",
            ),
            case(
                "a modified file named with (replaced)",
                "S.5....T.    /etc/x (replaced)",
                &["/etc/x (replaced)"],
                "/etc/x (replaced)",
            ),
            case(
                "both readings recorded: the text is kept whole",
                ".........    /etc/x (replaced)",
                &["/etc/x", "/etc/x (replaced)"],
                "/etc/x (replaced)",
            ),
            case(
                "no ownership known",
                ".........    /etc/x (replaced)",
                &[],
                "/etc/x (replaced)",
            ),
            case(
                "an ending that is no state",
                ".........    /etc/x (other)",
                &["/etc/x"],
                "/etc/x (other)",
            ),
        ]);
        for (name, line, owned, expected) in &cases {
            let owned: Vec<&str> = owned.iter().map(String::as_str).collect();
            let entries = parse_rpm_va(&format!("{line}\n"), &owning(&owned));
            let got: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
            assert_eq!(got, [expected.as_str()], "{name}");
        }
    }

    #[test]
    fn test_parse_rpm_va_empty() {
        let entries = parse_rpm_va("", &[]);
        assert_eq!(entries.len(), 0);
    }
}
