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
use std::ops::Range;

use inspectah_core::baseline::BasePath;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::units::{
    StorageKind, UNIT_FILE_WHITESPACE, UnitKind, UnitName, numbered_logical_lines,
    physical_line_spans,
};

use super::configtree::{Destination, ETC_UNIT_DIR};

/// The directory a base link must resolve into for a mount under it to be
/// renamed.
const VAR_DIR: &str = "/var";

/// The unit file key that names a mount point.
const WHERE_KEY: &str = "Where";

/// The unit file key that names units `systemctl enable` enables too.
const ALSO_KEY: &str = "Also";

/// The section `systemctl enable` reads.
const INSTALL_SECTION: &str = "Install";

/// The character that starts a systemd specifier (`%%`, `%h`, ...).
const SPECIFIER_START: char = '%';

/// What the export does with the included mount or automount unit file at
/// one path directly in `/etc/systemd/system`, when its mount point passes
/// through a base link into `/var`, or the export cannot tell whether it
/// does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountDecision {
    /// The file is written at the rename's destination: each included copy
    /// with every `Where=` of its own section set to the resolved mount
    /// point and every other byte as the source host had it
    /// ([`MountRename::rewrite`]).
    Renamed(MountRename),
    /// The source host already has a unit of the new name, so neither file
    /// replaces the other: this one is staged unchanged under its own name.
    NameTaken(MountRename),
    /// The export cannot be sure the rename is right, so the file is staged
    /// unchanged under its own name, as it was before the export renamed
    /// any (Mark Russell, 2026-12-19).
    Kept(KeptWhy),
}

/// The rename a mount or automount unit file needs on the target.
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
    /// Whether the file's `[Install]` section assigns `Also=`. `systemctl
    /// enable` enables the units it names too, which the plan's checks of
    /// `Also=` members do not read under the new name, so a unit that
    /// assigns it is renamed and not enabled.
    pub assigns_also: bool,
}

/// Why a [`MountDecision::Kept`] file is not renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptWhy {
    /// Its `Where=` holds a `%` specifier. systemd expands specifiers
    /// before it reads the path, and the export does not.
    Specifier,
    /// The included copies at its path do not read as one rename: they
    /// differ in `Where=` or `Also=`.
    CopiesDiffer,
    /// The unit it pairs with by name is carried and not renamed with it:
    /// an automount's mount unit, or a mount unit's automount. systemd
    /// pairs the two by name (systemd.automount(5)).
    Companion {
        /// The unit of the pair that is not renamed.
        unit: UnitName,
    },
}

impl MountRename {
    /// `content`, one included copy of the file this rename was decided
    /// for, with every `Where=` of its own section set to the resolved
    /// mount point. `None` when the copy has no `Where=` to rewrite, which
    /// [`mount_renames`] rules out: every included copy at the path reads
    /// as this rename.
    pub(crate) fn rewrite(&self, content: &str) -> Option<String> {
        let UnitKind::Storage(kind) = self.unit.kind() else {
            return None;
        };
        let read = read_unit(kind, content)?;
        Some(rewrite_where(content, &read.wheres, &self.mount_point))
    }
}

/// The decision for every path directly in `/etc/systemd/system` that has
/// an included mount or automount config entry and needs one, keyed by
/// that path.
///
/// Each included copy is read on its own. A copy with no `Where=`, an
/// empty or relative one, a `Where=` line continued onto the next, or a
/// mount point under no base link into `/var` needs no rename. The path's
/// decision is the copies' one decision; copies that disagree are
/// [`KeptWhy::CopiesDiffer`]. Copies that agree and differ elsewhere each
/// keep their own bytes, so the stager's conflict rule withholds them as it
/// would without the rename.
///
/// An automount and its mount unit of the same name are renamed together
/// or not at all ([`pair_automounts`]).
pub(crate) fn mount_renames(snap: &InspectionSnapshot) -> BTreeMap<Destination, MountDecision> {
    let Some(config) = &snap.config else {
        return BTreeMap::new();
    };
    let taken = source_unit_names(snap);
    let mut copies: BTreeMap<Destination, Vec<Copy<'_>>> = BTreeMap::new();
    for file in config.files.iter().filter(|f| f.disposition.is_included()) {
        let Ok(dest) = Destination::new(&file.path) else {
            continue;
        };
        let Some(kind) = mount_kind(&dest) else {
            continue;
        };
        copies.entry(dest).or_default().push(Copy {
            decision: decide(&snap.baseline.paths, kind, &file.content, &taken),
            content: &file.content,
        });
    }
    let mut decisions = copies
        .iter()
        .filter_map(|(dest, copies)| Some((dest.clone(), agreed(copies)?)))
        .collect();
    pair_automounts(&mut decisions, &copies);
    decisions
}

/// One included copy of a mount or automount unit file, and what it needs
/// read on its own.
struct Copy<'c> {
    decision: Option<MountDecision>,
    content: &'c str,
}

/// The one decision `copies` agree on. `None` when none needs one, and
/// [`KeptWhy::CopiesDiffer`] when they disagree.
fn agreed(copies: &[Copy<'_>]) -> Option<MountDecision> {
    let first = copies.first()?.decision.clone();
    if copies.iter().all(|copy| copy.decision == first) {
        first
    } else {
        Some(MountDecision::Kept(KeptWhy::CopiesDiffer))
    }
}

/// An automount is renamed only when its mount unit (same directory, same
/// stem) is renamed to the same mount point and its included copies are
/// one content, so the stager writes it. A mount unit is renamed only when
/// its automount, if one is included, is renamed. Otherwise the unit is
/// [`KeptWhy::Companion`]: a renamed automount activates the mount unit of
/// its new name, and an automount left under its old name activates the
/// mount unit of the old one.
fn pair_automounts(
    decisions: &mut BTreeMap<Destination, MountDecision>,
    copies: &BTreeMap<Destination, Vec<Copy<'_>>>,
) {
    let renamed = |decisions: &BTreeMap<Destination, MountDecision>, kind: StorageKind| {
        decisions
            .iter()
            .filter_map(|(dest, decision)| match decision {
                MountDecision::Renamed(r) if mount_kind(dest) == Some(kind) => {
                    Some((dest.clone(), r.mount_point.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for (dest, mount_point) in renamed(decisions, StorageKind::Automount) {
        let Some((path, unit)) = companion(&dest, StorageKind::Mount) else {
            continue;
        };
        let one_content = copies
            .get(&path)
            .is_some_and(|c| c.iter().all(|copy| copy.content == c[0].content));
        let paired = one_content
            && matches!(decisions.get(&path),
                Some(MountDecision::Renamed(r)) if r.mount_point == mount_point);
        if !paired {
            decisions.insert(dest, MountDecision::Kept(KeptWhy::Companion { unit }));
        }
    }
    for (dest, _) in renamed(decisions, StorageKind::Mount) {
        let Some((path, unit)) = companion(&dest, StorageKind::Automount) else {
            continue;
        };
        let carried = copies.contains_key(&path);
        if carried && !matches!(decisions.get(&path), Some(MountDecision::Renamed(_))) {
            decisions.insert(dest, MountDecision::Kept(KeptWhy::Companion { unit }));
        }
    }
}

/// The path and name of the unit of `kind` with `dest`'s stem in its
/// directory: `srv.automount`'s mount unit is `srv.mount`.
fn companion(dest: &Destination, kind: StorageKind) -> Option<(Destination, UnitName)> {
    let (dir, file) = dest.as_str().rsplit_once('/')?;
    let (stem, _) = file.rsplit_once('.')?;
    let unit = UnitName::try_from(format!("{stem}.{}", UnitKind::Storage(kind).suffix())).ok()?;
    let path = Destination::new(&format!("{dir}/{}", unit.as_str())).ok()?;
    Some((path, unit))
}

/// The kind of a unit file directly in `/etc/systemd/system` named as a
/// mount or automount unit.
fn mount_kind(dest: &Destination) -> Option<StorageKind> {
    let (dir, file) = dest.as_str().rsplit_once('/')?;
    if dir != ETC_UNIT_DIR {
        return None;
    }
    match UnitName::try_from(file.to_owned()).ok()?.kind() {
        UnitKind::Storage(kind @ (StorageKind::Mount | StorageKind::Automount)) => Some(kind),
        _ => None,
    }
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

/// The decision one copy of a unit file of `kind` holding `content` needs
/// on its own, if any.
fn decide(
    base: &BTreeMap<Destination, BasePath>,
    kind: StorageKind,
    content: &str,
    taken: &BTreeSet<String>,
) -> Option<MountDecision> {
    let read = read_unit(kind, content)?;
    if read.value.contains(SPECIFIER_START) {
        return Some(MountDecision::Kept(KeptWhy::Specifier));
    }
    if !read.value.starts_with('/') {
        return None;
    }
    let written = Destination::new(read.value).ok()?;
    let (link, link_target, mount_point) = through_var_link(base, &written)?;
    let unit = path_unit_name(&mount_point, kind)?;
    let destination = Destination::new(&format!("{ETC_UNIT_DIR}/{}", unit.as_str())).ok()?;
    let rename = MountRename {
        unit,
        destination,
        mount_point,
        link,
        link_target: link_target.to_owned(),
        assigns_also: read.assigns_also,
    };
    Some(if taken.contains(rename.unit.as_str()) {
        MountDecision::NameTaken(rename)
    } else {
        MountDecision::Renamed(rename)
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

/// What the rename reads from a mount or automount unit file.
#[derive(Debug, PartialEq, Eq)]
struct UnitRead<'c> {
    /// The byte range of every physical line that assigns `Where=` in the
    /// section of the unit's own settings, without its line end.
    wheres: Vec<Range<usize>>,
    /// The value the last of them sets.
    value: &'c str,
    /// Whether the `[Install]` section assigns `Also=`.
    assigns_also: bool,
}

/// The `Where=` assignments of a unit file of `kind`, read as the
/// collector reads them, over the logical lines of the shared unit-file
/// reader ([`numbered_logical_lines`]: comment lines skipped, continued
/// lines joined, so a section header continued onto the next line is the
/// header systemd reads), the key and value stripped of the whitespace
/// systemd strips, the last assignment winning. Each `Where=` is kept as
/// the byte range of its physical line ([`physical_line_spans`]), which
/// the rewrite replaces. `None` when there is no assignment, or when one
/// continues onto the next line, which the rewrite does not take apart.
fn read_unit(kind: StorageKind, content: &str) -> Option<UnitRead<'_>> {
    let own = own_section(kind);
    let spans = physical_line_spans(content);
    let mut section = None;
    let mut wheres = Vec::new();
    let mut value = None;
    let mut assigns_also = false;
    for (number, line) in numbered_logical_lines(content) {
        let trimmed = line.trim_matches(UNIT_FILE_WHITESPACE);
        if let Some(name) = trimmed.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = Some(name.to_owned());
            continue;
        }
        let Some((key, _)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim_matches(UNIT_FILE_WHITESPACE);
        if section.as_deref() == Some(INSTALL_SECTION) && key == ALSO_KEY {
            assigns_also = true;
        }
        if section.as_deref() != Some(own) || key != WHERE_KEY {
            continue;
        }
        // A logical line that is its physical line unchanged was not
        // joined: anything else continued onto the next line.
        let span = spans.get(number.checked_sub(1)?)?.clone();
        let physical = &content[span.clone()];
        if physical != line {
            return None;
        }
        let (_, rest) = physical.split_once('=')?;
        wheres.push(span);
        value = Some(rest.trim_matches(UNIT_FILE_WHITESPACE));
    }
    Some(UnitRead {
        wheres,
        value: value?,
        assigns_also,
    })
}

/// `content` with each line at a range in `wheres` replaced by
/// `Where=<mount_point>`; every other byte, line ends included, as it was.
fn rewrite_where(content: &str, wheres: &[Range<usize>], mount_point: &Destination) -> String {
    let mut out = String::with_capacity(content.len());
    let mut from = 0;
    for span in wheres {
        out.push_str(&content[from..span.start]);
        out.push_str(WHERE_KEY);
        out.push('=');
        out.push_str(mount_point.as_str());
        from = span.end;
    }
    out.push_str(&content[from..]);
    out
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
    /// a continued `Where=` line refuses the rewrite, `Also=` is read from
    /// `[Install]` only, and a section header continued onto the next line
    /// opens its section.
    #[test]
    fn read_unit_reads_the_own_section_only() {
        /// The assignments' physical lines, the value the last one sets,
        /// and whether `[Install]` assigns `Also=`.
        type Read<'c> = Option<(Vec<&'c str>, &'c str, bool)>;
        let cases: [(&str, Read<'_>); 9] = [
            (
                "[Mount]\nWhere=/srv\n",
                Some((vec!["Where=/srv"], "/srv", false)),
            ),
            (
                "[Unit]\nWhere=/x\n[Mount]\n# Where=/y\nWhere = /srv\nWhere=/srv/a\n",
                Some((vec!["Where = /srv", "Where=/srv/a"], "/srv/a", false)),
            ),
            ("[Mount]\nWhat=/dev/vdb\n", None),
            ("[Mount]\nWhere=/srv\\\n/data\n", None),
            (
                "[Mount]\nOptions=a\\\nWhere=/x\nWhere=/srv\n",
                Some((vec!["Where=/srv"], "/srv", false)),
            ),
            (
                "[Mount]\rWhere=/srv\r[Install]\rAlso=helper.service\r",
                Some((vec!["Where=/srv"], "/srv", true)),
            ),
            (
                "[Unit]\nAlso=x.service\n[Mount]\nWhere=/srv\0[Install]\0WantedBy=a.target\n",
                Some((vec!["Where=/srv"], "/srv", false)),
            ),
            (
                "[Mount]\nWhere=/srv\n[Install]\\\n\nAlso=helper.service\n",
                Some((vec!["Where=/srv"], "/srv", true)),
            ),
            (
                "[Mount]\\\n\n# note\nWhere=/srv\n",
                Some((vec!["Where=/srv"], "/srv", false)),
            ),
        ];
        for (content, expected) in cases {
            let read = read_unit(StorageKind::Mount, content).map(|r| {
                let lines = r.wheres.iter().map(|span| &content[span.clone()]).collect();
                (lines, r.value, r.assigns_also)
            });
            assert_eq!(read, expected, "{content:?}");
        }
    }

    /// The rewrite touches only the `Where=` lines and keeps every other
    /// byte, whichever line ends the file uses.
    #[test]
    fn rewrite_where_keeps_every_other_byte() {
        for (content, expected) in [
            (
                "[Unit]\r\nDescription=Data\r\n\r\n[Mount]\r\nWhat=/dev/vdb\r\nWhere = /srv\r\nOptions=nofail\r\n",
                "[Unit]\r\nDescription=Data\r\n\r\n[Mount]\r\nWhat=/dev/vdb\r\nWhere=/var/srv\r\nOptions=nofail\r\n",
            ),
            (
                "[Mount]\rWhat=/dev/vdb\rWhere=/srv\rOptions=nofail\r",
                "[Mount]\rWhat=/dev/vdb\rWhere=/var/srv\rOptions=nofail\r",
            ),
            (
                "[Mount]\nWhat=/dev/vdb\rWhere=/srv\0Options=nofail",
                "[Mount]\nWhat=/dev/vdb\rWhere=/var/srv\0Options=nofail",
            ),
        ] {
            let read = read_unit(StorageKind::Mount, content).expect("a Where=");
            assert_eq!(
                rewrite_where(content, &read.wheres, &dest("/var/srv")),
                expected,
                "{content:?}"
            );
        }
    }
}
