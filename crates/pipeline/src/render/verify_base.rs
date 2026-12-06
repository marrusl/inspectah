//! `verify-base.sh`: the one check the Containerfile runs against the base
//! image it is built on (containerfile simplification spec § 7.2).
//!
//! The render decides from the base facts the scan read (`baseline`). This
//! script re-checks, once, the facts a different base would break without
//! an error: that each directory a later `COPY` writes into is not a
//! symbolic link, and that each account an id depends on has that id in
//! the image, and the id belongs to it. A different release prints a note
//! and the build goes on.
//! Both export paths stage the script next to the `Containerfile`
//! ([`write_verify_base`]) whenever the snapshot has a `baseline`, and the
//! Containerfile copies it in and runs it at the end of the package install
//! `RUN`.

use std::collections::BTreeSet;
use std::path::Path;

use inspectah_core::types::account_name::AccountName;

use inspectah_core::ownership_recorder::CARRIED_ROOTS;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::verified_upload::VerifiedUploads;

use super::comment::escape_comment_text;
use super::configtree::{QUADLET_DIR, StagedFileKind, staged_quadlets, staged_writes};
use super::ownership::{
    Namespace, NumericVia, OwnershipPlan, PACKAGE_SYSUSERS_DIR, SnapshotScope, Subject, VarLineKind,
};
use super::safety::shell_word;
use super::sysusers::sysusers_files;

/// The script's name in the build context, next to the `Containerfile`.
pub const VERIFY_BASE: &str = "verify-base.sh";

/// The `COPY` that puts the script where the install `RUN` runs it.
pub(crate) const VERIFY_BASE_COPY: &str = "COPY verify-base.sh /tmp/verify-base.sh";

/// The commands that run the script and remove it, ending the install
/// `RUN` or forming a `RUN` of their own.
pub(crate) const VERIFY_BASE_CALL: &str = "bash /tmp/verify-base.sh && rm /tmp/verify-base.sh";

/// Where the drop-in `COPY` writes: systemd's administrator unit directory.
pub(crate) const DROP_IN_DIR: &str = "/etc/systemd/system";

/// The materialized config root no `COPY` reads (`config_copy_roots`).
const UNCOPIED_CONFIG_ROOT: &str = "tmp";

/// What the header names as the image when the snapshot recorded no
/// target image, and the Containerfile has no `FROM` line.
const IMAGE_NOT_RECORDED: &str = "not recorded";

/// Width of the script's wrapped comment lines, `#` included.
const COMMENT_WIDTH: usize = 76;

/// Where to change a provisioned account's id, as a check's message says.
const PROVISIONING_WHERE: &str =
    "the kickstart or blueprint, and the chown lines in the Containerfile";

/// Where to change a directory-service account's id.
const DIRECTORY_WHERE: &str =
    "the directory service's id, the chown lines in the Containerfile and migrated-var.conf";

/// The ids `verify-base.sh` checks (§ 7.2, proposal H): every declared
/// account, read from the sysusers files, and every id a numeric `chown`
/// or an active `migrated-var.conf` line depends on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountChecks {
    /// The image paths of the `sysusers/` files that fix an id, in name
    /// order.
    pub sysusers_files: Vec<String>,
    /// One per account and id a numeric `chown` or an active
    /// `migrated-var.conf` line uses, in the order the script checks them.
    pub numeric: Vec<NumericCheck>,
}

/// One account the build places by number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumericCheck {
    /// `passwd` or `group`.
    pub database: &'static str,
    pub name: AccountName,
    pub id: u32,
    /// What the user changes when the check fails.
    pub where_to_change: &'static str,
}

impl AccountChecks {
    /// The checks `plan` needs. A provisioned account named only in a
    /// tmpfiles.d line is written by name and needs none; an advisory
    /// `#d` line acts on nothing.
    pub fn of(plan: &OwnershipPlan, scope: SnapshotScope) -> Self {
        let sysusers_files = sysusers_files(plan, scope)
            .into_iter()
            .filter(|file| file.pins_an_id())
            .map(|file| format!("{PACKAGE_SYSUSERS_DIR}/{}", file.name))
            .collect();
        let mut numeric: BTreeSet<(NumericVia, Namespace, AccountName, u32)> = BTreeSet::new();
        let mut add = |namespace: Namespace, subject: &Subject, only_directory: bool| {
            if let Subject::ByNumber { id, name, via } = subject
                && (!only_directory || *via == NumericVia::Directory)
            {
                numeric.insert((*via, namespace, name.clone(), *id));
            }
        };
        for path in &plan.paths {
            add(Namespace::User, &path.owner, false);
            add(Namespace::Group, &path.group, false);
        }
        for line in plan
            .var_lines
            .iter()
            .filter(|l| l.kind == VarLineKind::Provision)
        {
            add(Namespace::User, &line.owner, true);
            add(Namespace::Group, &line.group, true);
        }
        Self {
            sysusers_files,
            numeric: numeric
                .into_iter()
                .map(|(via, namespace, name, id)| NumericCheck {
                    database: match namespace {
                        Namespace::User => "passwd",
                        Namespace::Group => "group",
                    },
                    name,
                    id,
                    where_to_change: match via {
                        NumericVia::Provisioning => PROVISIONING_WHERE,
                        NumericVia::Directory => DIRECTORY_WHERE,
                    },
                })
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.sysusers_files.is_empty() && self.numeric.is_empty()
    }

    /// The script's id section, before the summary.
    fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = ID_SECTION_HEAD.iter().map(|l| l.to_string()).collect();
        if !self.sysusers_files.is_empty() {
            let files: Vec<String> = self.sysusers_files.iter().map(|f| shell_word(f)).collect();
            lines.push(format!("for sysusers_file in {}; do", files.join(" ")));
            lines.extend(SYSUSERS_LOOP.iter().map(|l| l.to_string()));
            lines.push(String::new());
        }
        for where_to_change in [PROVISIONING_WHERE, DIRECTORY_WHERE] {
            let checks: Vec<&NumericCheck> = self
                .numeric
                .iter()
                .filter(|c| c.where_to_change == where_to_change)
                .collect();
            if checks.is_empty() {
                continue;
            }
            lines.extend(comment_paragraph(&numeric_reason(&checks)));
            lines.extend(checks.iter().map(|c| {
                format!(
                    "check_account {} {} {} \"{}\"",
                    c.database,
                    c.name.as_str(),
                    c.id,
                    c.where_to_change
                )
            }));
            lines.push(String::new());
        }
        lines
    }
}

/// Why `checks`, which share one `where_to_change`, place their accounts
/// by number: naming the users, or the groups when no user is among them.
fn numeric_reason(checks: &[&NumericCheck]) -> String {
    let named = |database: &str| -> Vec<&str> {
        let mut names: Vec<&str> = checks
            .iter()
            .filter(|c| c.database == database)
            .map(|c| c.name.as_str())
            .collect();
        names.dedup();
        names
    };
    let mut names = named("passwd");
    if names.is_empty() {
        names = named("group");
    }
    let provisioned = checks
        .first()
        .is_some_and(|c| c.where_to_change == PROVISIONING_WHERE);
    match (names.as_slice(), provisioned) {
        ([one], true) => format!(
            "{one}'s files are copied with numeric ids, because provisioning creates {one} \
             after the image is built."
        ),
        (_, true) => format!(
            "Files of {} are copied with numeric ids, because provisioning creates those \
             accounts after the image is built.",
            names.join(", ")
        ),
        ([one], false) => format!(
            "{one} is written by number, in chown lines or migrated-var.conf, because a \
             directory service serves {one} at runtime."
        ),
        (_, false) => format!(
            "{} are written by number, in chown lines or migrated-var.conf, because a \
             directory service serves those accounts at runtime.",
            names.join(", ")
        ),
    }
}

/// What `verify-base.sh` checks, and the facts its header names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyBase {
    /// The `FROM` reference the render was checked against.
    pub image: String,
    /// The base's os-release `NAME` and `VERSION_ID`:
    /// `"Red Hat Enterprise Linux 10.2"`.
    pub release_name: String,
    /// The base's os-release `ID`.
    pub checked_distribution: String,
    /// The base's os-release `VERSION_ID`.
    pub checked_release: String,
    /// The base image digest the scan read.
    pub digest: String,
    /// The host, or the fleet, the Containerfile was written from.
    pub scanned_host: String,
    /// Every directory a `COPY` after the install writes into, a link-only
    /// directory's `mkdir -p` makes, or an install `RUN` or Ownership `RUN`
    /// directory command names, and every directory an Ownership `RUN`
    /// file operand sits under, each with the directories above it up to
    /// its carried root ([`link_checked`]).
    pub written_directories: BTreeSet<String>,
    /// The ids the script checks; no id section when empty.
    pub account_checks: AccountChecks,
}

impl VerifyBase {
    /// The script's facts for `snap`, or `None` with no `baseline`: the
    /// render then writes no script and copies none. `uploads` are the
    /// account plan's input.
    pub fn from_snapshot(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Option<Self> {
        let baseline = snap.baseline.as_ref()?;
        let plan = OwnershipPlan::from_snapshot(snap, uploads);
        let release = &baseline.release;
        Some(Self {
            image: snap
                .target_image
                .as_ref()
                .map(|target| target.image_ref.clone())
                .unwrap_or_default(),
            release_name: format!("{} {}", release.name, release.version_id),
            checked_distribution: release.id.clone(),
            checked_release: release.version_id.clone(),
            digest: baseline.image_digest.clone(),
            scanned_host: scanned_host(snap),
            written_directories: written_directories(snap)
                .into_iter()
                .chain(install_operands(&plan))
                .chain(ownership_operands(&plan))
                .collect(),
            account_checks: AccountChecks::of(&plan, SnapshotScope::of(snap)),
        })
    }

    /// The script text.
    pub fn script(&self) -> String {
        let mut lines: Vec<String> = vec![
            "#!/bin/bash".into(),
            "# verify-base.sh: checks that the base image in FROM still has what this".into(),
            "# Containerfile relies on. inspectah wrote the Containerfile from a scan of".into(),
            format!(
                "# {} and checked it against this base:",
                escape_comment_text(&self.scanned_host)
            ),
            "#".into(),
            format!(
                "#   image    {}",
                if self.image.is_empty() {
                    IMAGE_NOT_RECORDED.to_string()
                } else {
                    escape_comment_text(&self.image)
                }
            ),
            format!("#   release  {}", escape_comment_text(&self.release_name)),
            format!("#   digest   {}", escape_comment_text(&self.digest)),
            "#".into(),
        ];
        lines.extend(HEADER_TAIL.iter().map(|l| l.to_string()));
        lines.extend([
            "set -euo pipefail".into(),
            String::new(),
            format!(
                "checked_distribution={}",
                shell_word(&self.checked_distribution)
            ),
            format!("checked_release={}", shell_word(&self.checked_release)),
            String::new(),
            "problems_found=0".into(),
            String::new(),
            "report_problem() {".into(),
            "    echo \"verify-base.sh: $*\" >&2".into(),
            "    problems_found=$((problems_found + 1))".into(),
            "}".into(),
            String::new(),
            "# Release".into(),
            "#".into(),
        ]);
        lines.extend(comment_paragraph(&format!(
            "Package names, accounts and paths in the Containerfile come from a {} base. \
             Another release can differ in any of them.",
            self.release_label()
        )));
        lines.extend([
            "source /etc/os-release".into(),
            "if [ \"$ID\" != \"$checked_distribution\" ] || [ \"$VERSION_ID\" != \"$checked_release\" ]; then".into(),
            format!(
                "    echo \"verify-base.sh: note: this base is $PRETTY_NAME; the Containerfile was checked against {} $checked_release. Package names, accounts and paths can differ between releases.\"",
                double_quoted_text(&self.distribution_label())
            ),
            "fi".into(),
            String::new(),
        ]);
        if !self.written_directories.is_empty() {
            lines.extend(DIRECTORIES_COMMENT.iter().map(|l| l.to_string()));
            lines.push("written_directories=(".into());
            lines.extend(
                self.written_directories
                    .iter()
                    .map(|dir| format!("    {}", shell_word(dir))),
            );
            lines.extend(DIRECTORIES_LOOP.iter().map(|l| l.to_string()));
            lines.push(String::new());
        }
        if !self.account_checks.is_empty() {
            lines.extend(self.account_checks.lines());
        }
        lines.extend(SUMMARY.iter().map(|l| l.to_string()));
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    /// The release as the script's prose names it: `"RHEL 10.2"` when the
    /// distribution is `rhel`, otherwise `release_name`.
    fn release_label(&self) -> String {
        format!("{} {}", self.distribution_label(), self.checked_release)
    }

    /// The distribution as the script's prose names it: `"RHEL"` for
    /// `rhel`, otherwise the os-release `NAME`.
    fn distribution_label(&self) -> String {
        if self.checked_distribution == "rhel" {
            return "RHEL".into();
        }
        self.release_name
            .strip_suffix(&format!(" {}", self.checked_release))
            .unwrap_or(&self.release_name)
            .to_owned()
    }
}

/// The header's paragraph after the base's facts (§ 7.2).
const HEADER_TAIL: &[&str] = &[
    "# It runs after the packages are installed, so it sees what they added. It",
    "# checks only facts that would go wrong without an error if the base",
    "# changed; a package dnf cannot find or a unit systemctl cannot enable fails",
    "# on its own line. A different release prints a note and the build goes on:",
    "# once you change FROM, the result is yours to judge. A wrong fact stops the",
    "# build and says what to do. Edit or delete any check: this script is a head",
    "# start, not a guarantee.",
];

/// The comment above the directory list (§ 7.2).
const DIRECTORIES_COMMENT: &[&str] = &[
    "# Directories the build writes into or changes",
    "#",
    "# Each of these is a real directory in the checked base. If a base or a",
    "# package makes one of them a symbolic link, a COPY replaces the link with a",
    "# plain directory that holds only the copied files, and a chown, chmod or",
    "# mkdir changes whatever the link points to. Neither gives an error.",
];

/// The end of the list and the loop over it (§ 7.2).
const DIRECTORIES_LOOP: &[&str] = &[
    ")",
    "for directory in \"${written_directories[@]}\"; do",
    "    if [ -L \"$directory\" ]; then",
    "        report_problem \"$directory is a symbolic link in this image, to $(readlink \"$directory\"). Move the export's files under it to the place the link points to, or remove them, then build again.\"",
    "    fi",
    "done",
];

/// The id section's comment and its two functions (§ 7.2), verbatim.
const ID_SECTION_HEAD: &[&str] = &[
    "# Accounts this image declares or uses by number",
    "#",
    "# If the image already gives one of these ids to another account, or already",
    "# has the account at another id, systemd-sysusers keeps what is there without",
    "# an error, and files at the expected id no longer belong to the account.",
    "# Declared accounts' ids are read from the sysusers files the Containerfile",
    "# copied in, so you change an id in one place: sysusers/00-<name>.conf.",
    "",
    "# Prints one field of an account's entry, or nothing when it is absent.",
    "# getent exits 2 for an absent key; any other failure stops the build",
    "# rather than reading as \"absent\".",
    "account_field() {",
    "    local database=\"$1\"",
    "    local key=\"$2\"",
    "    local field=\"$3\"",
    "    local entry status=0",
    "    entry=\"$(getent \"$database\" \"$key\")\" || status=$?",
    "    case \"$status\" in",
    "        0) echo \"$entry\" | cut -d: -f\"$field\" ;;",
    "        2) ;;",
    "        *) echo \"verify-base.sh: getent $database $key failed with status $status.\" >&2",
    "           exit 1 ;;",
    "    esac",
    "}",
    "",
    "check_account() {",
    "    local database=\"$1\"",
    "    local account=\"$2\"",
    "    local expected_id=\"$3\"",
    "    local where_to_change=\"$4\"",
    "    # Declared apart from the assignment: \"local x=$(...)\" hides a failure.",
    "    local id_holder account_id",
    "    id_holder=\"$(account_field \"$database\" \"$expected_id\" 1)\"",
    "    account_id=\"$(account_field \"$database\" \"$account\" 3)\"",
    "    if [ -n \"$id_holder\" ] && [ \"$id_holder\" != \"$account\" ]; then",
    "        report_problem \"$database id $expected_id belongs to $id_holder in this image, but $account needs it. Pick a free id in $where_to_change, then build again.\"",
    "    fi",
    "    if [ -n \"$account_id\" ] && [ \"$account_id\" != \"$expected_id\" ]; then",
    "        report_problem \"$account has $database id $account_id in this image, not $expected_id. Change $where_to_change to match, or find what created $account, then build again.\"",
    "    fi",
    "}",
    "",
];

/// The body of the loop over the declared accounts' sysusers files, after
/// its `for` line (§ 7.2), verbatim.
const SYSUSERS_LOOP: &[&str] = &[
    "    while read -r line_type account id _; do",
    "        id=\"${id%%:*}\"                  # a u line's id is uid:group",
    "        [ \"$id\" != \"-\" ] || continue    # \"-\": systemd-sysusers picks the id",
    "        case \"$line_type\" in",
    "            u) check_account passwd \"$account\" \"$id\" \"sysusers/${sysusers_file##*/}\" ;;",
    "            g) check_account group \"$account\" \"$id\" \"sysusers/${sysusers_file##*/}\" ;;",
    "        esac",
    "    done < \"$sysusers_file\"",
    "done",
];

/// The summary that stops the build on any problem (§ 7.2).
const SUMMARY: &[&str] = &[
    "if [ \"$problems_found\" -gt 0 ]; then",
    "    echo \"verify-base.sh: $problems_found problem(s); see above.\" >&2",
    "    exit 1",
    "fi",
    "echo \"verify-base.sh: this base has what the Containerfile relies on.\"",
];

/// Stage [`VERIFY_BASE`] under `out` when `snap` has a `baseline`, the
/// condition the Containerfile copies it under. Both export paths call
/// this, so the `COPY` always has a source.
pub fn write_verify_base(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    out: &Path,
) -> std::io::Result<()> {
    let Some(verify) = VerifyBase::from_snapshot(snap, uploads) else {
        return Ok(());
    };
    std::fs::write(out.join(VERIFY_BASE), verify.script())
}

/// Whether the render writes and runs `verify-base.sh` for `snap`.
pub(crate) fn renders_verify_base(snap: &InspectionSnapshot) -> bool {
    snap.baseline.is_some()
}

/// The host the scan read, or for a fleet its label and size.
fn scanned_host(snap: &InspectionSnapshot) -> String {
    if let Some(fleet) = &snap.aggregate_meta {
        return format!("the fleet {} ({} hosts)", fleet.label, fleet.host_count);
    }
    snap.meta
        .get("hostname")
        .and_then(|value| value.as_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("an unnamed host")
        .to_owned()
}

/// Every directory a `COPY` after the install writes into, with the
/// directories above it ([`link_checked`]): the configuration tree's
/// `COPY` per materialized root, the drop-in and quadlet `COPY` lines, and
/// the unmanaged section's directory `COPY` lines. The repository and key
/// `COPY` lines before the install add nothing of their own: the
/// configuration `COPY` writes into the same directories again.
fn written_directories(snap: &InspectionSnapshot) -> BTreeSet<String> {
    let staged = staged_writes(snap);
    let mut dirs = BTreeSet::new();

    // One `COPY config/<root>/ /<root>/` per top-level directory of the
    // materialized tree, as `config_copy_roots` lists it.
    let config_files: Vec<&str> = staged
        .writes
        .iter()
        .filter(|(_, write)| write.source.in_config_tree())
        .map(|(dest, _)| dest.as_str())
        .collect();
    let roots: BTreeSet<&str> = config_files
        .iter()
        .filter_map(|path| path[1..].split_once('/').map(|(root, _)| root))
        .filter(|root| *root != UNCOPIED_CONFIG_ROOT)
        .collect();
    for root in roots {
        let dest = format!("/{root}");
        let prefix = format!("{dest}/");
        let files: Vec<&str> = config_files
            .iter()
            .copied()
            .filter(|path| path.starts_with(&prefix))
            .collect();
        dirs.extend(link_checked(&[&dest], &files));
    }

    let drop_ins: Vec<&str> = staged
        .writes
        .iter()
        .filter(|(_, write)| write.source == StagedFileKind::DropIn)
        .map(|(dest, _)| dest.as_str())
        .collect();
    if !drop_ins.is_empty() {
        dirs.extend(link_checked(&[DROP_IN_DIR], &drop_ins));
    }

    let quadlets = staged_quadlets(snap);
    if !quadlets.is_empty() {
        let files: Vec<&str> = quadlets.keys().map(|dest| dest.as_str()).collect();
        dirs.extend(link_checked(&[QUADLET_DIR], &files));
    }

    for (dir, files) in super::unmanaged::directory_copy_destinations(snap) {
        dirs.extend(link_checked(&[&dir], &files));
    }
    // A link-only directory's `mkdir -p` makes it and follows a link above
    // it, whether or not a `COPY` writes there.
    for dir in super::unmanaged::link_directory_destinations(snap) {
        dirs.extend(link_checked(&[&dir], &[&dir]));
    }
    dirs
}

/// Every operand of a directory command in the install `RUN`, which runs
/// after the script, with each directory above it ([`link_checked`]): an
/// `install -d`, `chown` or `chmod` acts through a link a package made at
/// or above its operand. The commands before an early `COPY` run before
/// the install and get no check of their own (spec § 7.2 check 1).
fn install_operands(plan: &OwnershipPlan) -> BTreeSet<String> {
    plan.directory_commands()
        .values()
        .filter(|dir| dir.in_install.is_some())
        .flat_map(|dir| {
            let path = dir.path.as_str();
            link_checked(&[path], &[path])
        })
        .collect()
}

/// The operands of the Ownership `RUN` after the last `COPY` (spec § 7.2
/// check 1), with each directory above them ([`link_checked`]): each
/// directory its `chown` names, and each directory above a file its
/// `chown -h` or `chmod` names. `chown` and `chmod` act through a link at
/// or above a directory operand, and through one above a file's.
fn ownership_operands(plan: &OwnershipPlan) -> BTreeSet<String> {
    let directories = plan.directory_chowns().into_iter().flat_map(|(path, _)| {
        let path = path.as_str();
        link_checked(&[path], &[path])
    });
    let files = plan
        .files()
        .iter()
        .filter(|(_, line)| line.chown.is_some() || line.chmod.is_some())
        .flat_map(|(dest, _)| link_checked(&[], &[dest.as_str()]));
    directories.chain(files).collect()
}

/// The directories a command or `COPY` acts through when it writes
/// `operands`: each of `finals`, and every directory above any operand,
/// since `COPY`, `chown -h`, `chmod` and `mkdir` all follow a link in a
/// directory above theirs. A carried root (`/etc`, `/opt`, `/usr/local`)
/// and anything above it is the base's and is not listed; a path under
/// none is listed up to `/`. Sorted, each once.
pub(crate) fn link_checked(finals: &[&str], operands: &[&str]) -> Vec<String> {
    let root_of = |path: &str| {
        CARRIED_ROOTS
            .iter()
            .filter(|root| {
                path.strip_prefix(**root)
                    .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|root| root.len())
            .copied()
            .unwrap_or("")
    };
    let mut checked: BTreeSet<String> = BTreeSet::new();
    for path in operands {
        let root = root_of(path);
        let mut dir = *path;
        while let Some((parent, _)) = dir.rsplit_once('/') {
            if parent.len() <= root.len() {
                break;
            }
            checked.insert(parent.to_string());
            dir = parent;
        }
    }
    checked.extend(
        finals
            .iter()
            .filter(|p| !CARRIED_ROOTS.contains(p))
            .map(|p| p.to_string()),
    );
    checked.into_iter().collect()
}

/// `text` wrapped into `#` comment lines of at most [`COMMENT_WIDTH`].
fn comment_paragraph(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::from("#");
    for word in text.split_whitespace() {
        let word = escape_comment_text(word);
        if current.len() > 1 && current.len() + 1 + word.len() > COMMENT_WIDTH {
            lines.push(std::mem::replace(&mut current, String::from("#")));
        }
        current.push(' ');
        current.push_str(&word);
    }
    if current.len() > 1 {
        lines.push(current);
    }
    lines
}

/// `text` as data inside a double-quoted shell string: each `\`, `"`, `$`
/// and backquote escaped, and line breaks and controls written as escapes.
fn double_quoted_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in escape_comment_text(text).chars() {
        if matches!(c, '\\' | '"' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::units::{SystemdDropIn, UnitSection};

    /// The drop-in `COPY` writes into `/etc/systemd/system` and each
    /// unit's `.d` directory there, so all of them are listed.
    #[test]
    fn drop_in_directories_listed() {
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "httpd.service".into(),
                path: "etc/systemd/system/httpd.service.d/limits.conf".into(),
                content: "[Service]\nLimitNOFILE=65535".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        assert_eq!(
            written_directories(&snap).into_iter().collect::<Vec<_>>(),
            [
                "/etc/systemd",
                "/etc/systemd/system",
                "/etc/systemd/system/httpd.service.d"
            ]
        );
    }

    /// The quadlet `COPY` writes into `/etc/containers/systemd`, whatever
    /// directory the scan read each unit from.
    #[test]
    fn quadlet_directories_listed() {
        use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
        let mut snap = InspectionSnapshot::new();
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                name: "app.container".into(),
                path: "/usr/share/containers/systemd/app.container".into(),
                content: "[Container]\nImage=quay.io/test:latest".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        assert_eq!(
            written_directories(&snap).into_iter().collect::<Vec<_>>(),
            ["/etc/containers", "/etc/containers/systemd"]
        );
    }

    /// An unmanaged directory `COPY` lists its destination and the
    /// directories above it below the carried root; a single file's `COPY`
    /// adds nothing.
    #[test]
    fn unmanaged_directory_copies_listed() {
        use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
        let file = |path: &str| UnmanagedFile {
            path: path.into(),
            file_type: FileType::ElfBinary,
            disposition: Disposition::included(),
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![
                file("/opt/app/bin/server"),
                file("/opt/app/bin/worker"),
                file("/opt/tool/run"),
            ],
            ..Default::default()
        });
        assert_eq!(
            written_directories(&snap).into_iter().collect::<Vec<_>>(),
            ["/opt/app", "/opt/app/bin"]
        );
    }

    /// Each walk stops below the deepest carried root, and a path under
    /// none walks up to `/`.
    #[test]
    fn link_checked_walks_to_the_carried_root() {
        assert_eq!(
            link_checked(&["/etc"], &["/etc/a/b/c.conf"]),
            ["/etc/a", "/etc/a/b"]
        );
        assert_eq!(
            link_checked(&["/usr/local/bin"], &["/usr/local/bin/tool"]),
            ["/usr/local/bin"]
        );
        assert_eq!(
            link_checked(&["/usr"], &["/usr/lib/bootc/kargs.d/x.toml"]),
            [
                "/usr",
                "/usr/lib",
                "/usr/lib/bootc",
                "/usr/lib/bootc/kargs.d"
            ]
        );
    }

    #[test]
    fn double_quoted_text_escapes_what_acts() {
        assert_eq!(double_quoted_text("RHEL"), "RHEL");
        assert_eq!(double_quoted_text("a\"b$c`d\\e"), "a\\\"b\\$c\\`d\\\\e");
        assert_eq!(double_quoted_text("a\nb"), "a\\\\nb");
    }
}
