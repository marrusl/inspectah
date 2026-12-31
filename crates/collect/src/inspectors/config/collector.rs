//! The one way a file enters the Configuration section.
//!
//! Every branch of the config inspector (rpm -Va, `%ghost`, the unowned
//! walk, orphans, the ostree path, the authselect advisories) hands its
//! candidates to [`ConfigCollector::admit`], which reads them through the
//! machine-state read gate and records the class: a withheld member as a
//! [`WithheldConfigEntry`], with no content; a carriable member as an
//! entry at its own path, whose default the scan's `decide_host` writes,
//! and a link to one under another name as a withheld row of that member; anything else as before. A
//! branch keeps its own skips (DHCP, dev artifacts, rpm ownership, the
//! silent lists), but it cannot add a file any other way, so a new branch
//! cannot carry a member's bytes.

use super::admit;
use super::classify::classify_config_path;
use super::ghost::OWNED_ELSEWHERE;
use super::{CaptureFailure, read_config_content};
use crate::inspectors::{selinux, users};
use inspectah_core::machine_state::{
    RuleTarget, Screened, ScreenedExecutor, classify_path, normal_path,
};
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::traits::executor::Executor;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::machine_state::{MachineStateMember, WithheldConfigEntry};
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory};
use std::collections::HashSet;
use std::path::Path;

/// A file a branch found and wants in the section.
#[derive(Debug, Clone)]
pub(super) struct Candidate<'a> {
    /// The path the entry is recorded under.
    pub path: &'a str,
    /// The path the content is read from: `path`, or for the `%ghost`
    /// branch the file's physical spelling under a directory link.
    pub read: &'a str,
    pub kind: ConfigFileKind,
    pub package: Option<&'a str>,
    pub rpm_va_flags: Option<&'a str>,
}

impl<'a> Candidate<'a> {
    /// A candidate read from the path it is recorded under.
    ///
    /// `path` is the absolute `/etc/...` spelling every branch records:
    /// the section, refine, the export and the fleet merge key all assume
    /// one spelling per file.
    pub fn new(path: &'a str, kind: ConfigFileKind) -> Self {
        debug_assert!(
            path.starts_with('/'),
            "a config candidate is recorded under an absolute path, got {path:?}"
        );
        Self {
            path,
            read: path,
            kind,
            package: None,
            rpm_va_flags: None,
        }
    }
}

/// Owns the Configuration section while the inspector runs.
pub(super) struct ConfigCollector<'e> {
    exec: &'e ScreenedExecutor<'e>,
    /// Where every entry's host ownership is recorded, whatever its
    /// disposition. A withheld row is not recorded: it never ships.
    ownership: &'e OwnershipRecorder,
    section: ConfigSection,
    /// Normalized paths in `files` or `withheld`.
    seen: HashSet<String>,
    degraded: Vec<String>,
}

impl<'e> ConfigCollector<'e> {
    pub fn new(exec: &'e ScreenedExecutor<'e>, ownership: &'e OwnershipRecorder) -> Self {
        Self {
            exec,
            ownership,
            section: ConfigSection::default(),
            seen: HashSet::new(),
            degraded: Vec::new(),
        }
    }

    /// The degraded reasons so far, for branches that add their own.
    pub fn degraded(&mut self) -> &mut Vec<String> {
        &mut self.degraded
    }

    /// Whether a path is already in the section, under either list, by
    /// its real path.
    pub fn contains(&self, path: &str) -> bool {
        self.seen.contains(&key(&self.real_path(path)))
    }

    /// Where `path` is once the directories above it are resolved: an
    /// entry is recorded only there, never under a directory link above
    /// it, whichever branch found it, so the export never stages a
    /// directory where the image may hold the link. A path [`admit::locate`]
    /// refuses keeps its spelling; every branch refuses those first.
    fn real_path(&self, path: &str) -> String {
        admit::locate(self.exec, path).map_or_else(|_| path.to_string(), |l| l.physical)
    }

    /// The ordinary or class entry recorded at `path`, to change its
    /// disposition (the modernization and authselect passes).
    /// Looked up by its real path, the one the entry is recorded under.
    pub fn entry_mut(&mut self, path: &str) -> Option<&mut ConfigFileEntry> {
        let real = self.real_path(path);
        self.section.files.iter_mut().find(|f| f.path == real)
    }

    /// The ordinary entries collected so far.
    pub fn files(&self) -> &[ConfigFileEntry] {
        &self.section.files
    }

    /// The section as collected so far, both lists, for the rules
    /// [`ConfigSection`] owns.
    pub fn section(&self) -> &ConfigSection {
        &self.section
    }

    /// Whether `path` is a withheld row, by its real path.
    pub fn is_withheld(&self, path: &str) -> bool {
        let k = key(&self.real_path(path));
        self.section.withheld.iter().any(|w| key(&w.path) == k)
    }

    /// Read the candidate through the gate and record it: a withheld row
    /// when the gate refuses it by path, alias, inode or content; an
    /// entry at its own path for a carriable member; otherwise the entry as
    /// the inspector always recorded it, a `ContentNotCaptured` advisory
    /// when the read failed. A carriable member whose read failed is
    /// withheld, since there is nothing to ship.
    ///
    /// Returns the ordinary or class entry it pushed, so a caller can
    /// adjust its disposition, or `None` when the file was withheld or
    /// already in the section. An [`admit::Unreadable`] is returned for
    /// the caller to handle as it always has (a FIFO, a link leaving
    /// `/etc`, ...): nothing is recorded for it here.
    pub fn admit(
        &mut self,
        c: Candidate<'_>,
    ) -> Result<Option<&mut ConfigFileEntry>, admit::Unreadable> {
        let requested = c.path;
        let real = self.real_path(requested);
        let c = Candidate { path: &real, ..c };
        if self.contains(c.path) || is_section_file(&c, requested) {
            return Ok(None);
        }
        if let Some(member) = self.withheld_by_screen(&c, requested) {
            self.withhold(&c, member);
            return Ok(None);
        }
        let carriable = self.carriable_member_of(&c, requested);
        // A member only the requested spelling or a link's target names:
        // its real path is not its class rule's path, where no entry may
        // hold it (snapshot validation refuses one). It is excluded by
        // default, so it is withheld there, unread.
        if let Some(member) = carriable
            && carriable_member(c.path).is_none()
        {
            self.withhold(&c, MachineStateMember::Carriable(member));
            return Ok(None);
        }
        // A member is read at its own path, the one its entry is recorded
        // under: the gate refuses any other spelling of it, a directory
        // link's included, as another name for the member.
        let from = if carriable.is_some() { c.path } else { c.read };
        let readable = admit::readable(self.exec, from)?;
        let read = if readable == admit::Readable::DevNullMask {
            Ok(String::new())
        } else {
            read_config_content(self.exec, from, &mut self.degraded)
        };
        // A carriable member is recorded by its path, as any file is: the
        // class's default is the scan's (`decide_host`), not the
        // collector's.
        let (content, disposition) = match read {
            Ok(content) => (content, Disposition::default()),
            Err(CaptureFailure::Refused(member)) => {
                self.withhold(&c, member);
                return Ok(None);
            }
            Err(failure) => {
                if let Some(member) = carriable {
                    self.withhold(&c, MachineStateMember::Carriable(member));
                    return Ok(None);
                }
                (
                    String::new(),
                    Disposition::Informational {
                        advisory: Some(ReportAdvisory::new(
                            AdvisoryType::ContentNotCaptured,
                            failure.rationale(c.path),
                        )),
                    },
                )
            }
        };
        Ok(Some(self.push(c, content, disposition)))
    }

    /// For entries that carry no content by construction: cross-tree
    /// symlink advisories and modernization advisories for absent files.
    /// Still classifies, so a member path never becomes an advisory: a
    /// withheld member is a withheld row, and a carriable member, having
    /// no content here, is withheld as well.
    pub fn admit_advisory(&mut self, c: Candidate<'_>, disposition: Disposition) {
        let requested = c.path;
        let real = self.real_path(requested);
        let c = Candidate { path: &real, ..c };
        if self.contains(c.path) || is_section_file(&c, requested) {
            return;
        }
        if let Some(member) = self.withheld_by_screen(&c, requested) {
            self.withhold(&c, member);
            return;
        }
        if let Some(member) = self.carriable_member_of(&c, requested) {
            self.withhold(&c, MachineStateMember::Carriable(member));
            return;
        }
        self.push(c, String::new(), disposition);
    }

    /// The section and the degraded reasons, sorted by path.
    pub fn into_parts(mut self) -> (ConfigSection, Vec<String>) {
        self.section.files.sort_by(|a, b| a.path.cmp(&b.path));
        self.section.withheld.sort_by(|a, b| a.path.cmp(&b.path));
        (self.section, self.degraded)
    }

    /// The carriable member a candidate is by its real path, by the
    /// spelling the branch asked for, or, by the gate's answer, as another
    /// name for one ([`Screened::CarriableAlias`]). Recording an entry at
    /// its real path must not drop the class a link's spelling names
    /// (`/etc/iscsi/initiatorname.iscsi` under `/etc/iscsi ->
    /// /etc/iscsi-live`), and a link under another name (`/etc/myhost ->
    /// hostname`, or a chain of links ending there) must not carry the
    /// member's content as an ordinary file. Unless the real path is the
    /// member's own, the caller withholds it.
    fn carriable_member_of(
        &self,
        c: &Candidate<'_>,
        requested: &str,
    ) -> Option<inspectah_core::types::machine_state::CarriableMember> {
        carriable_member(c.path)
            .or_else(|| carriable_member(requested))
            .or_else(|| {
                [c.read, requested]
                    .into_iter()
                    .find_map(|p| match self.exec.screen(p) {
                        Screened::CarriableAlias(member) => Some(member),
                        _ => None,
                    })
            })
    }

    /// The withheld member any spelling of the candidate is, by path,
    /// resolved path or inode: its real path, the path it is read from,
    /// and the spelling the branch asked for.
    fn withheld_by_screen(&self, c: &Candidate<'_>, requested: &str) -> Option<MachineStateMember> {
        [c.path, c.read, requested]
            .into_iter()
            .find_map(|p| match self.exec.screen(p) {
                Screened::Withheld(member) => Some(member),
                _ => None,
            })
    }

    fn withhold(&mut self, c: &Candidate<'_>, member: MachineStateMember) {
        let meta = self.exec.file_metadata(Path::new(c.read)).ok();
        let path = normal_path(c.path).unwrap_or_else(|| c.path.to_string());
        self.seen.insert(path.clone());
        self.section.withheld.push(WithheldConfigEntry {
            path,
            kind: c.kind.clone(),
            package: c.package.map(str::to_string),
            member,
            mode: meta.map(|m| m.permissions()),
            size: meta.map(|m| m.size),
            aggregate: None,
        });
    }

    fn push(
        &mut self,
        c: Candidate<'_>,
        content: String,
        disposition: Disposition,
    ) -> &mut ConfigFileEntry {
        self.seen.insert(key(c.path));
        self.ownership.record_content(self.exec, c.path, c.read);
        self.section.files.push(ConfigFileEntry {
            path: c.path.to_string(),
            kind: c.kind,
            category: classify_config_path(c.read),
            content,
            rpm_va_flags: c.rpm_va_flags.map(str::to_string),
            package: c.package.map(str::to_string),
            diff_against_rpm: None,
            disposition,
            ..Default::default()
        });
        self.section
            .files
            .last_mut()
            .expect("an entry was just pushed")
    }
}

/// The carriable member a path is by its own spelling.
fn carriable_member(path: &str) -> Option<inspectah_core::types::machine_state::CarriableMember> {
    match classify_path(path) {
        Some(RuleTarget::Carriable(member)) => Some(member),
        _ => None,
    }
}

/// The key `seen` holds a path under.
fn key(path: &str) -> String {
    normal_path(path).unwrap_or_else(|| path.to_string())
}

/// Whether the candidate is a file another section decides, under any
/// spelling the branch gave: never a configuration row on any branch.
/// The claims are the ghost branch's [`OWNED_ELSEWHERE`], each section's
/// own: storage's `/etc/fstab` and `/etc/crypttab`, host mount state
/// (spec § 5.3); the users and groups section's account databases; the
/// SELinux section's `/etc/selinux/config`, whose mode the image's mode
/// lines set (SELinux mode and policy spec decisions 15 and 24); and the
/// kernel and boot section's `/etc/locale.conf`. The SELinux section
/// also claims its policy store under `/etc/selinux/<type>/` by rule
/// ([`selinux::is_policy_store_path`]), and the users and groups section
/// every copy of an account database ([`users::holds_account_database`]):
/// `/etc/shadow-`, `/etc/shadow.rpmsave`. Checked here, at the one
/// admission point, so no branch can add one. A link to one is refused
/// by [`admit::readable`].
fn is_section_file(c: &Candidate<'_>, requested: &str) -> bool {
    [c.path, c.read, requested].iter().any(|p| {
        let k = key(p);
        selinux::is_policy_store_path(&k)
            || users::holds_account_database(&k)
            || OWNED_ELSEWHERE
                .iter()
                .any(|(files, _)| files.contains(&k.as_str()))
    })
}
