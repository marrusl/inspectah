//! `sysusers/`: one sysusers.d file per account name the export declares
//! because nothing else creates it (containerfile simplification spec
//! § 7.3).
//!
//! The Containerfile copies the tree to `/usr/lib/sysusers.d/` and runs
//! `systemd-sysusers` on these files before the repositories, so no
//! package can take a declared id first. The files stay in the image, so
//! `systemd-sysusers` at boot recreates an account a host's `/etc/passwd`
//! lacks. Every line comes from the [`OwnershipPlan`]'s
//! [`AccountPlan::Declare`] entries; both export paths stage the tree
//! ([`write_sysusers_files`]).

use std::collections::BTreeMap;
use std::path::Path;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::verified_upload::VerifiedUploads;

use super::containerfile::comment_paragraph_to;
use super::ownership::{AccountPlan, Namespace, OwnershipPlan, SnapshotScope};
use super::safety::AccountName;
use super::users::CreationStep;

/// The directory the files are staged in, next to the `Containerfile`.
pub const SYSUSERS_DIR: &str = "sysusers";

/// Width of a file's wrapped comment lines, `#` included.
const COMMENT_WIDTH: usize = 76;

/// The prefix of a file that holds an account's first line; a fleet's
/// same-named user goes in a second file ([`SECOND_PREFIX`]).
const FIRST_PREFIX: &str = "00-";

/// The prefix of a fleet's same-named user's file, which still sorts
/// before every package file.
const SECOND_PREFIX: &str = "01-";

/// The id field `systemd-sysusers` reads as "pick one".
const UNPINNED_ID: &str = "-";

/// One file of `sysusers/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedSysusersFile {
    /// The file name, `00-<name>.conf` or `01-<name>.conf`.
    pub name: String,
    /// The creation step its lines belong to; a fleet runs one
    /// `systemd-sysusers` call per step.
    pub step: CreationStep,
    pub text: String,
}

impl StagedSysusersFile {
    /// Whether the file holds the declaration of `name` in `namespace`.
    pub fn declares(&self, namespace: Namespace, name: &AccountName) -> bool {
        let kind = match namespace {
            Namespace::User => "u",
            Namespace::Group => "g",
        };
        self.text.lines().any(|line| {
            let mut fields = line.split_whitespace();
            fields.next() == Some(kind) && fields.next() == Some(name.as_str())
        })
    }

    /// Whether any line of the file fixes an id, so `verify-base.sh` has
    /// something to check in it.
    pub fn pins_an_id(&self) -> bool {
        self.text
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_whitespace().nth(2))
            .any(|id| !id.starts_with(UNPINNED_ID))
    }
}

/// One declared line before it is placed in a file.
struct Declared<'p> {
    namespace: Namespace,
    name: &'p AccountName,
    id: Option<u32>,
    base_holder: Option<&'p AccountName>,
}

impl Declared<'_> {
    fn step(&self) -> CreationStep {
        match self.namespace {
            Namespace::Group => CreationStep::group(self.id.is_some()),
            Namespace::User => CreationStep::user(self.id.is_some()),
        }
    }
}

/// The files `plan` declares, sorted by name. On a single host a user and
/// a group of one name share `00-<name>.conf`, the `g` line first. In a
/// fleet they fall in two creation steps, so the group stays in
/// `00-<name>.conf` and the user goes in `01-<name>.conf`.
pub fn sysusers_files(plan: &OwnershipPlan, scope: SnapshotScope) -> Vec<StagedSysusersFile> {
    let mut by_name: BTreeMap<&AccountName, Vec<Declared<'_>>> = BTreeMap::new();
    for ((namespace, name), account) in plan.accounts() {
        if let AccountPlan::Declare { id, base_holder } = account {
            by_name.entry(name).or_default().push(Declared {
                namespace: *namespace,
                name,
                id: *id,
                base_holder: base_holder.as_ref(),
            });
        }
    }
    let mut files = Vec::new();
    for (name, mut lines) in by_name {
        // Groups first: a user line names its group.
        lines.sort_by_key(|d| d.namespace != Namespace::Group);
        let split = scope == SnapshotScope::Fleet && lines.len() > 1;
        if split {
            for (prefix, line) in [FIRST_PREFIX, SECOND_PREFIX].into_iter().zip(&lines) {
                files.push(file(plan, name, prefix, std::slice::from_ref(line)));
            }
        } else {
            files.push(file(plan, name, FIRST_PREFIX, &lines));
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

/// One file holding `lines` for the account name `name`.
fn file(
    plan: &OwnershipPlan,
    name: &AccountName,
    prefix: &str,
    lines: &[Declared<'_>],
) -> StagedSysusersFile {
    let hand_added = lines.iter().all(|l| plan.hand_added(l.namespace, l.name));
    let why = if hand_added {
        "is on the source host, and nothing in the image creates it."
    } else {
        "owns files this image carries, and nothing creates it."
    };
    let mut text: Vec<String> =
        comment_paragraph_to(&format!("{} {why}", name.as_str()), COMMENT_WIDTH);
    let pinned = lines.iter().filter(|l| l.id.is_some()).count();
    text.push(
        match (pinned, lines.len()) {
            (0, _) => "# No id is fixed: systemd-sysusers picks one. Set one here if you need to.",
            (1, 1) => "# The id is the source host's. Change it here if your data uses another.",
            _ => "# The ids are the source host's. Change them here if your data uses others.",
        }
        .to_string(),
    );
    for line in lines {
        if let (Some(holder), Some(id)) = (line.base_holder, line.id) {
            let kind = match line.namespace {
                Namespace::User => "uid",
                Namespace::Group => "gid",
            };
            text.extend(comment_paragraph_to(
                &format!(
                    "FIXME: the base image gives {kind} {id} to {}. Pick a free id here; \
                     verify-base.sh stops the build until you do.",
                    holder.as_str()
                ),
                COMMENT_WIDTH,
            ));
        }
        text.push(line_text(plan, line));
    }
    let step = lines
        .iter()
        .map(Declared::step)
        .next_back()
        .expect("a file holds at least one line");
    let mut text = text.join("\n");
    text.push('\n');
    StagedSysusersFile {
        name: format!("{prefix}{}.conf", name.as_str()),
        step,
        text,
    }
}

/// A `g` or `u` line. A `u` line carries the host's shell when it is
/// not a nologin shell; otherwise it sets none and the declared user gets
/// the `systemd-sysusers` default. Its GECOS is its name.
fn line_text(plan: &OwnershipPlan, line: &Declared<'_>) -> String {
    let name = line.name.as_str();
    let id = line
        .id
        .map_or_else(|| UNPINNED_ID.to_string(), |id| id.to_string());
    match line.namespace {
        Namespace::Group => format!("g {name} {id}"),
        Namespace::User => {
            let user = plan
                .declared_user(line.name)
                .expect("every declared user has its line fields");
            let home = user.home.path().map_or(UNPINNED_ID, |home| home.as_str());
            let mut line = format!(
                "u {name} {id}:{} \"{name}\" {home}",
                user.primary_group.as_str()
            );
            if let Some(shell) = user.shell.path() {
                line.push(' ');
                line.push_str(shell.as_str());
            }
            line
        }
    }
}

/// Stage `sysusers/` under `out` when `snap`'s plan declares any account,
/// the condition the Containerfile copies it under. Both export paths call
/// this, so the `COPY` always has a source.
pub fn write_sysusers_files(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    out: &Path,
) -> std::io::Result<()> {
    let plan = OwnershipPlan::from_snapshot(snap, uploads);
    let files = sysusers_files(&plan, SnapshotScope::of(snap));
    if files.is_empty() {
        return Ok(());
    }
    let dir = out.join(SYSUSERS_DIR);
    std::fs::create_dir_all(&dir)?;
    for file in files {
        std::fs::write(dir.join(&file.name), file.text)?;
    }
    Ok(())
}
