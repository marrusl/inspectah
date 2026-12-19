//! The rename of an administrator's mount or automount unit whose mount
//! point passes through a directory the base image holds as a link into
//! `/var`.
//!
//! systemd refuses a mount point that passes through a link: on both RHEL
//! bootc bases `srv.mount` with `Where=/srv` fails, because `/srv` is a
//! link to `var/srv`, and `var-srv.mount` with `Where=/var/srv` mounts
//! (measured). So the export writes such a unit file under the name
//! systemd gives the resolved path, with `Where=` rewritten to it, and
//! enables it under that name when the source host has it enabled. (Mark
//! Russell, 2026-12-19)
//!
//! Which directories are links, and where they point, is read from the
//! base image's own record in the snapshot ([`BaselineData::paths`]), the
//! same record the stager reads for files under a base link: no list of
//! paths is kept here. [`mount_renames`] decides each rename once; the
//! stager writes what it decided and the unit plan reads it back from
//! [`StagedWrites::mount_renames`].
//!
//! [`BaselineData::paths`]: inspectah_core::baseline::BaselineData::paths
//! [`StagedWrites::mount_renames`]: super::configtree::StagedWrites::mount_renames

use std::collections::{BTreeMap, BTreeSet};

use inspectah_core::baseline::BasePath;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::units::{StorageKind, UNIT_FILE_WHITESPACE, UnitKind, UnitName};

use super::configtree::{Destination, ETC_UNIT_DIR};

/// The directory a base link must resolve into for a mount under it to be
/// renamed.
const VAR_DIR: &str = "/var";

/// The characters that start a comment line in a unit file.
const COMMENT_STARTS: &[char] = &['#', ';'];

/// The unit file key that names a mount point.
const WHERE_KEY: &str = "Where";

/// What the export does with one included unit file whose mount point
/// passes through a base link into `/var`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountRename {
    /// The name systemd requires on the target: the resolved mount point,
    /// escaped as `systemd-escape --path` escapes it, with the source
    /// unit's suffix.
    pub unit: UnitName,
    /// Where the renamed file lands: `/etc/systemd/system/<unit>`.
    pub destination: Destination,
    /// The mount point with the base link resolved.
    pub mount_point: Destination,
    /// The directory the base image holds as a link.
    pub link: Destination,
    /// The link's text as the base records it (`var/srv`).
    pub link_target: String,
    /// Whether the rename is made.
    pub outcome: RenameOutcome,
}

/// Whether a [`MountRename`] is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameOutcome {
    /// The file is written at the rename's destination, holding
    /// `content`: the source file with every `Where=` of its own section
    /// set to the resolved mount point and every other line as the source
    /// host had it.
    Renamed { content: String },
    /// The source host already has a unit of the new name, so neither file
    /// replaces the other: this one is staged unchanged under its own name.
    NameTaken,
}

/// The rename of every included config entry that is a mount or
/// automount unit file directly in `/etc/systemd/system` and whose
/// effective `Where=` passes through a base link into `/var`, keyed by the
/// entry's destination. An entry with no `Where=`, an empty or relative
/// one, or a `Where=` line continued onto the next is not renamed.
pub(crate) fn mount_renames(snap: &InspectionSnapshot) -> BTreeMap<Destination, MountRename> {
    let Some(config) = &snap.config else {
        return BTreeMap::new();
    };
    let taken = source_unit_names(snap);
    config
        .files
        .iter()
        .filter(|file| file.disposition.is_included())
        .filter_map(|file| {
            let dest = Destination::new(&file.path).ok()?;
            let rename = rename_for(&snap.baseline.paths, &dest, &file.content, &taken)?;
            Some((dest, rename))
        })
        .collect()
}

/// Every unit name the source host has: a state change, an inventory
/// entry, a mount finding, or a config entry directly in
/// `/etc/systemd/system`, of any disposition.
fn source_unit_names(snap: &InspectionSnapshot) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Some(units) = &snap.units {
        names.extend(
            units
                .state_changes
                .iter()
                .map(|sc| sc.unit().name().as_str().to_owned()),
        );
        names.extend(units.inventory.iter().map(|e| e.unit.as_str().to_owned()));
        names.extend(
            units
                .mount_findings
                .iter()
                .map(|f| f.unit.name().as_unit_name().as_str().to_owned()),
        );
    }
    names.extend(
        snap.config
            .iter()
            .flat_map(|config| &config.files)
            .filter_map(|file| Destination::new(&file.path).ok())
            .filter_map(|dest| {
                let (dir, name) = dest.as_str().rsplit_once('/')?;
                (dir == ETC_UNIT_DIR).then(|| name.to_owned())
            }),
    );
    names
}

/// The rename of the unit file at `dest` holding `content`, if it is one.
fn rename_for(
    base: &BTreeMap<Destination, BasePath>,
    dest: &Destination,
    content: &str,
    taken: &BTreeSet<String>,
) -> Option<MountRename> {
    let (dir, file) = dest.as_str().rsplit_once('/')?;
    if dir != ETC_UNIT_DIR {
        return None;
    }
    let kind = match UnitName::try_from(file.to_owned()).ok()?.kind() {
        UnitKind::Storage(kind @ (StorageKind::Mount | StorageKind::Automount)) => kind,
        _ => return None,
    };
    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    let (at, value) = where_assignments(kind, &lines)?;
    if !value.starts_with('/') {
        return None;
    }
    let written = Destination::new(value).ok()?;
    let (link, link_target, mount_point) = through_var_link(base, &written)?;
    let unit = path_unit_name(&mount_point, kind)?;
    let destination = Destination::new(&format!("{ETC_UNIT_DIR}/{}", unit.as_str())).ok()?;
    let outcome = if taken.contains(unit.as_str()) {
        RenameOutcome::NameTaken
    } else {
        RenameOutcome::Renamed {
            content: rewrite_where(&lines, &at, &mount_point),
        }
    };
    Some(MountRename {
        unit,
        destination,
        mount_point,
        link,
        link_target: link_target.to_owned(),
        outcome,
    })
}

/// The section a storage unit's own settings are in.
fn own_section(kind: StorageKind) -> &'static str {
    match kind {
        StorageKind::Mount => "Mount",
        StorageKind::Automount => "Automount",
        StorageKind::Swap => "Swap",
    }
}

/// The text of a physical line without its line end.
fn line_body(line: &str) -> &str {
    line.trim_end_matches(['\n', '\r'])
}

/// Whether a physical line continues onto the next: it ends in a
/// backslash that is not itself escaped.
fn continues(body: &str) -> bool {
    (body.len() - body.trim_end_matches('\\').len()) % 2 == 1
}

/// The indexes into `lines` of every `Where=` assignment in the section of
/// `kind`'s own settings, and the value the last one sets, read as the
/// collector reads it: comment lines skipped, the key and value stripped
/// of the whitespace systemd strips. `None` when there is no assignment,
/// or when one continues onto the next line, which the rewrite does not
/// take apart.
fn where_assignments<'c>(kind: StorageKind, lines: &[&'c str]) -> Option<(Vec<usize>, &'c str)> {
    let own = own_section(kind);
    let mut section = None;
    let mut continuing = false;
    let mut at = Vec::new();
    let mut value = None;
    for (index, line) in lines.iter().enumerate() {
        let body = line_body(line);
        let trimmed = body.trim_matches(UNIT_FILE_WHITESPACE);
        if trimmed.starts_with(COMMENT_STARTS) {
            continue;
        }
        let continued = continuing;
        continuing = continues(body);
        if continued || trimmed.is_empty() {
            continue;
        }
        if let Some(name) = trimmed.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = Some(name);
            continue;
        }
        if section != Some(own) {
            continue;
        }
        let Some((key, rest)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim_matches(UNIT_FILE_WHITESPACE) != WHERE_KEY {
            continue;
        }
        if continuing {
            return None;
        }
        at.push(index);
        value = Some(rest.trim_matches(UNIT_FILE_WHITESPACE));
    }
    Some((at, value?))
}

/// `lines` joined back, each line at an index in `at` replaced by
/// `Where=<mount_point>` before its own line end.
fn rewrite_where(lines: &[&str], at: &[usize], mount_point: &Destination) -> String {
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            if at.contains(&index) {
                let end = &line[line_body(line).len()..];
                format!("{WHERE_KEY}={}{end}", mount_point.as_str())
            } else {
                (*line).to_owned()
            }
        })
        .collect()
}

/// The highest directory at or above `mount_point` that the base holds as
/// a link, its recorded text, and `mount_point` with that link resolved,
/// when the link resolves to `/var` or a path under it. `None` when no
/// such directory is a link, or the highest one points elsewhere.
fn through_var_link<'b>(
    base: &'b BTreeMap<Destination, BasePath>,
    mount_point: &Destination,
) -> Option<(Destination, &'b str, Destination)> {
    let chain: Vec<Destination> =
        std::iter::successors(Some(mount_point.clone()), Destination::parent).collect();
    let (link, target) = chain
        .into_iter()
        .rev()
        .find_map(|dir| match base.get(&dir) {
            Some(BasePath::DirectoryLink { target }) => Some((dir, target.as_str())),
            _ => None,
        })?;
    let resolved = resolve_link(&link, target)?;
    let under_var = resolved
        .as_str()
        .strip_prefix(VAR_DIR)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    if !under_var {
        return None;
    }
    let rest = &mount_point.as_str()[link.as_str().len()..];
    let mount_point = Destination::new(&format!("{}{rest}", resolved.as_str())).ok()?;
    Some((link, target, mount_point))
}

/// The absolute path a link at `link` with text `target` names, read
/// lexically: a relative target from the link's directory, `..` taking a
/// component off and stopping at `/`.
fn resolve_link(link: &Destination, target: &str) -> Option<Destination> {
    let start = if target.starts_with('/') {
        String::new()
    } else {
        link.parent()
            .map(|dir| dir.as_str().to_owned())
            .unwrap_or_default()
    };
    let mut parts: Vec<&str> = Vec::new();
    for component in start.split('/').chain(target.split('/')) {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    Destination::new(&format!("/{}", parts.join("/"))).ok()
}

/// The unit name systemd gives the mount point `path` for a unit of
/// `kind`, as `systemd-escape --path --suffix=<kind>` writes it
/// (`unit_name_path_escape` in systemd's `src/basic/unit-name.c`): the
/// leading `/` dropped, each `/` written `-`, and each byte that is not
/// an ASCII letter, digit, `:`, `_` or `.`, and a leading `.`, written
/// `\xNN`. A [`Destination`] is already in the normal form that function
/// starts from.
fn path_unit_name(path: &Destination, kind: StorageKind) -> Option<UnitName> {
    let mut name = String::new();
    for (index, byte) in path.relative().bytes().enumerate() {
        match byte {
            b'/' => name.push('-'),
            b'.' if index == 0 => name.push_str("\\x2e"),
            b if b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'.') => {
                name.push(char::from(b));
            }
            b => name.push_str(&format!("\\x{b:02x}")),
        }
    }
    name.push('.');
    name.push_str(UnitKind::Storage(kind).suffix());
    UnitName::try_from(name).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dest(path: &str) -> Destination {
        Destination::new(path).expect("a destination")
    }

    /// Escaping matches `systemd-escape --path --suffix=mount`.
    #[test]
    fn path_unit_name_escapes_as_systemd_escape_does() {
        for (path, expected) in [
            ("/var/srv", "var-srv.mount"),
            ("/var/srv/data", "var-srv-data.mount"),
            ("/var/srv/my-data", "var-srv-my\\x2ddata.mount"),
            ("/var/srv/.hidden", "var-srv-.hidden.mount"),
            ("/var/srv/a b", "var-srv-a\\x20b.mount"),
            ("/var/srv/caf\u{e9}", "var-srv-caf\\xc3\\xa9.mount"),
            ("/var/srv/x:y_z.1", "var-srv-x:y_z.1.mount"),
        ] {
            assert_eq!(
                path_unit_name(&dest(path), StorageKind::Mount).map(String::from),
                Some(expected.to_owned()),
                "{path}"
            );
        }
        assert_eq!(
            path_unit_name(&dest("/var/srv"), StorageKind::Automount).map(String::from),
            Some("var-srv.automount".to_owned())
        );
    }

    /// A relative link reads from the link's directory, `..` included; an
    /// absolute one as written.
    #[test]
    fn resolve_link_reads_relative_and_absolute_targets() {
        for (link, target, expected) in [
            ("/srv", "var/srv", "/var/srv"),
            ("/root", "var/roothome", "/var/roothome"),
            ("/srv", "/var/srv", "/var/srv"),
            ("/etc/app", "../var/lib/app", "/var/lib/app"),
            ("/srv", "../../var/srv", "/var/srv"),
        ] {
            assert_eq!(
                resolve_link(&dest(link), target).map(|d| d.as_str().to_owned()),
                Some(expected.to_owned()),
                "{link} -> {target}"
            );
        }
    }

    /// The last assignment wins, comments and other sections are skipped,
    /// and a continued `Where=` line refuses the rewrite.
    #[test]
    fn where_assignments_read_the_own_section_only() {
        /// The assignments' line indexes and the value the last one sets.
        type Read<'c> = Option<(Vec<usize>, &'c str)>;
        let cases: [(&str, Read<'_>); 5] = [
            ("[Mount]\nWhere=/srv\n", Some((vec![1], "/srv"))),
            (
                "[Unit]\nWhere=/x\n[Mount]\n# Where=/y\nWhere = /srv\nWhere=/srv/a\n",
                Some((vec![4, 5], "/srv/a")),
            ),
            ("[Mount]\nWhat=/dev/vdb\n", None),
            ("[Mount]\nWhere=/srv\\\n/data\n", None),
            (
                "[Mount]\nOptions=a\\\nWhere=/x\nWhere=/srv\n",
                Some((vec![3], "/srv")),
            ),
        ];
        for (content, expected) in cases {
            let lines: Vec<&str> = content.split_inclusive('\n').collect();
            assert_eq!(
                where_assignments(StorageKind::Mount, &lines),
                expected,
                "{content:?}"
            );
        }
    }

    /// The rewrite touches only the `Where=` lines and keeps each line end.
    #[test]
    fn rewrite_where_keeps_every_other_line() {
        let content = "[Unit]\r\nDescription=Data\r\n\r\n[Mount]\r\nWhat=/dev/vdb\r\nWhere = /srv\r\nOptions=nofail\r\n";
        let lines: Vec<&str> = content.split_inclusive('\n').collect();
        let (at, _) = where_assignments(StorageKind::Mount, &lines).expect("a Where=");
        assert_eq!(
            rewrite_where(&lines, &at, &dest("/var/srv")),
            "[Unit]\r\nDescription=Data\r\n\r\n[Mount]\r\nWhat=/dev/vdb\r\nWhere=/var/srv\r\nOptions=nofail\r\n"
        );
    }
}
