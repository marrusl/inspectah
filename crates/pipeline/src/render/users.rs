//! User and group renderers — produces kickstart, blueprint TOML, and
//! Containerfile fragments from the enriched users/groups data.

use inspectah_core::aggregate::notices::AccountNamespace;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::ownership::AccountTally;
use inspectah_core::types::users::{
    AccountChange, AccountField, LocalUserDelivery, UserPasswordChoice,
};
use inspectah_core::types::verified_upload::VerifiedUploads;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use super::comment::{hidden_characters_note_for, needs_escape};
use super::fleet_notices::AccountComment;
use super::language_packages::sanitize_for_comment;
use super::ownership::{AccountPlan, Namespace, base_holds, base_ships_package, created_elsewhere};
use super::safety::{
    AccountName, CryptHash, ExportPath, double_quoted_word_refusal, has_line_break_or_control,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Extract a string field from a serde_json::Value.
fn str_field<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

/// The user's password choice; an absent or unknown value reads as
/// [`UserPasswordChoice::None`].
fn password_choice(u: &serde_json::Value) -> UserPasswordChoice {
    u.get("password_choice")
        .and_then(|v| UserPasswordChoice::deserialize(v).ok())
        .unwrap_or_default()
}

/// The hash the export writes for the user: its `password_hash` when the
/// choice keeps one (`preserve`) or sets one (`new`), else empty. A hash
/// beside `none` is never written.
fn chosen_hash(u: &serde_json::Value) -> &str {
    match password_choice(u) {
        UserPasswordChoice::Preserve | UserPasswordChoice::New => str_field(u, "password_hash"),
        UserPasswordChoice::None => "",
    }
}

/// Extract a u32 numeric field from a serde_json::Value (JSON numbers are f64).
fn uid_field(v: &serde_json::Value, key: &str) -> u32 {
    v.get(key).and_then(|x| x.as_f64()).unwrap_or(0.0) as u32
}

/// Collect the `supplementary_groups` array as Vec<String>.
fn supp_groups(v: &serde_json::Value) -> Vec<String> {
    v.get("supplementary_groups")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|g| g.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Collect the `ssh_keys` array as Vec<String>.
fn ssh_keys(v: &serde_json::Value) -> Vec<String> {
    v.get("ssh_keys")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|k| k.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// What every path that creates a local account reads about it from the
/// snapshot's ownership (convergence spec § 6.10): the names it resolves
/// as directory accounts (decision 16), which neither provisioning nor
/// the users block creates, whatever the users section lists, and the id
/// a fleet's merge selected for each account its hosts disagree on.
/// A local user that names a directory group is still delivered, without
/// it, and every user is delivered at the selected ids
/// ([`DirectoryNames::deliverable`]).
#[derive(Default)]
pub(crate) struct DirectoryNames<'a> {
    pub(crate) users: BTreeSet<&'a str>,
    pub(crate) groups: BTreeSet<&'a str>,
    /// Each fleet account tally's selected id: `Some` the pinned id,
    /// `None` when no id was left to pin it to (§ 6.10 rule 4), and the
    /// account then gets no fixed id. An account with no tally keeps the
    /// id the users section records. The single authority for a created
    /// account's id: the users section keeps each user's first-seen id
    /// (§ 6.12), which a fleet may not have selected.
    user_pins: BTreeMap<&'a str, Option<u32>>,
    group_pins: BTreeMap<&'a str, Option<u32>>,
}

impl<'a> DirectoryNames<'a> {
    pub(crate) fn of(snap: &'a InspectionSnapshot) -> Self {
        let Some(section) = &snap.ownership else {
            return Self::default();
        };
        let pins = |tallies: &'a BTreeMap<AccountName, AccountTally>| {
            tallies
                .iter()
                .map(|(name, tally)| (name.as_str(), tally.pinned))
                .collect()
        };
        Self {
            users: section.directory_users().map(AccountName::as_str).collect(),
            groups: section
                .directory_groups()
                .map(AccountName::as_str)
                .collect(),
            user_pins: pins(&section.fleet.users),
            group_pins: pins(&section.fleet.groups),
        }
    }

    /// The gid a custom group `g` is created with: the selected id, `0`
    /// (no fixed gid) when none was left, the recorded one otherwise.
    fn group_gid(&self, g: &serde_json::Value) -> u32 {
        match self.group_pins.get(str_field(g, "name")) {
            Some(pin) => pin.unwrap_or(0),
            None => uid_field(g, "gid"),
        }
    }

    fn user(&self, u: &serde_json::Value) -> bool {
        self.users.contains(str_field(u, "name"))
    }

    fn group(&self, g: &serde_json::Value) -> bool {
        self.groups.contains(str_field(g, "name"))
    }

    /// `u` as the kickstart, blueprint and users block deliver it, with
    /// no directory group on its lines, since each line would create the
    /// group (§ 6.12 keeps the user; only the group's name is a
    /// directory account). A supplementary directory group is dropped. A
    /// primary one is replaced by [`FALLBACK_PRIMARY_GROUP`]. The plan's
    /// notice row names each dropped group.
    fn deliverable<'v>(&self, u: &'v serde_json::Value) -> Cow<'v, serde_json::Value> {
        let u = self.without_directory_groups(u);
        self.at_selected_ids(u)
    }

    /// The uid and primary gid a local user `u` is delivered at, the ids
    /// the creation lines write: a fleet's selected id, `None` where none
    /// was left to pin, the recorded one otherwise. The reports show these,
    /// so a user's row and its creation lines agree.
    pub(crate) fn delivered_ids(&self, u: &serde_json::Value) -> (Option<u64>, Option<u64>) {
        let d = self.deliverable(u);
        let uid = match self.user_pins.get(str_field(&d, "name")) {
            Some(None) => None,
            _ => Some(u64::from(uid_field(&d, "uid"))),
        };
        let gid = match self.group_pins.get(str_field(&d, "primary_group")) {
            Some(None) => None,
            _ => Some(u64::from(uid_field(&d, "gid"))),
        };
        (uid, gid)
    }

    /// `u` with each id a fleet selected for it and its groups in place
    /// of the recorded one, and `0`, no fixed id, where none was left:
    /// its `uid`, its primary `gid` and each `group_gids` entry.
    fn at_selected_ids<'v>(&self, u: Cow<'v, serde_json::Value>) -> Cow<'v, serde_json::Value> {
        let user_pin = self.user_pins.get(str_field(&u, "name")).copied();
        let primary_pin = self.group_pins.get(str_field(&u, "primary_group")).copied();
        let gid_pins: Vec<(String, u32)> = u
            .get("group_gids")
            .and_then(|v| v.as_object())
            .into_iter()
            .flatten()
            .filter_map(|(g, _)| {
                self.group_pins
                    .get(g.as_str())
                    .map(|pin| (g.clone(), pin.unwrap_or(0)))
            })
            .collect();
        if user_pin.is_none() && primary_pin.is_none() && gid_pins.is_empty() {
            return u;
        }
        let mut u = u.into_owned();
        if let Some(pin) = user_pin {
            u["uid"] = serde_json::json!(pin.unwrap_or(0));
        }
        if let Some(pin) = primary_pin {
            u["gid"] = serde_json::json!(pin.unwrap_or(0));
        }
        if let Some(gids) = u.get_mut("group_gids").and_then(|v| v.as_object_mut()) {
            for (g, gid) in gid_pins {
                gids.insert(g, serde_json::json!(gid));
            }
        }
        Cow::Owned(u)
    }

    /// `u` with no directory group on its lines.
    fn without_directory_groups<'v>(&self, u: &'v serde_json::Value) -> Cow<'v, serde_json::Value> {
        let primary = self.groups.contains(str_field(u, "primary_group"));
        let supplementary = supp_groups(u)
            .iter()
            .any(|g| self.groups.contains(g.as_str()));
        if !primary && !supplementary {
            return Cow::Borrowed(u);
        }
        let mut u = u.clone();
        if let Some(groups) = u
            .get_mut("supplementary_groups")
            .and_then(|v| v.as_array_mut())
        {
            groups.retain(|g| !g.as_str().is_some_and(|g| self.groups.contains(g)));
        }
        if let Some(gids) = u.get_mut("group_gids").and_then(|v| v.as_object_mut()) {
            gids.retain(|g, _| !self.groups.contains(g.as_str()));
            if primary {
                gids.insert(
                    FALLBACK_PRIMARY_GROUP.into(),
                    serde_json::json!(FALLBACK_PRIMARY_GID),
                );
            }
        }
        if primary {
            u["primary_group"] = serde_json::json!(FALLBACK_PRIMARY_GROUP);
            u["gid"] = serde_json::json!(FALLBACK_PRIMARY_GID);
        }
        Cow::Owned(u)
    }
}

/// How the reports show an id a fleet left with none to pin it to.
pub(crate) const NO_FIXED_ID: &str = "not fixed";

/// An id as the reports show it.
pub(crate) fn id_text(id: Option<u64>) -> String {
    id.map_or_else(|| NO_FIXED_ID.to_string(), |id| id.to_string())
}

/// The primary group a local user gets in place of a directory group:
/// `users`, which the `setup` package ships at gid 100 on RHEL, CentOS
/// and Fedora, so naming it creates no group. Neither the user's own
/// name (which could itself be the directory group's) nor no group at
/// all (provisioning then makes a group named after the user) is safe.
const FALLBACK_PRIMARY_GROUP: &str = "users";
const FALLBACK_PRIMARY_GID: u32 = 100;

/// Whether the base image holds the account the users section entry `v`
/// names: its plan is `InBase`, so nothing here creates it.
fn in_base(snap: &InspectionSnapshot, v: &serde_json::Value, ns: Namespace) -> bool {
    AccountName::parse(str_field(v, "name")).is_ok_and(|name| base_holds(snap, &name, ns))
}

/// Return only custom groups (source == "custom") that have `include`
/// true, leaving out directory accounts and those the base holds.
fn custom_groups<'a>(
    snap: &'a InspectionSnapshot,
    directory: &DirectoryNames<'_>,
) -> Vec<&'a serde_json::Value> {
    let ug = match &snap.users_groups {
        Some(u) => u,
        None => return Vec::new(),
    };
    ug.groups
        .iter()
        .filter(|g| {
            let src = str_field(g, "source");
            let include = g.get("include").and_then(|v| v.as_bool()).unwrap_or(true);
            src == "custom" && include && !directory.group(g) && !in_base(snap, g, Namespace::Group)
        })
        .collect()
}

/// The users the export delivers. On a single host that is every local
/// user: the per-user `include` is read only in a fleet aggregate, which
/// keeps it until the fleet users model is decided. A directory account
/// and an account the base holds are never delivered; each caller leaves
/// directory groups off a user with [`DirectoryNames::deliverable`].
fn included_users<'a>(
    snap: &'a InspectionSnapshot,
    directory: &DirectoryNames<'_>,
) -> Vec<&'a serde_json::Value> {
    let ug = match &snap.users_groups {
        Some(u) => u,
        None => return Vec::new(),
    };
    let fleet = snap.aggregate_meta.is_some();
    ug.users
        .iter()
        .filter(|u| !fleet || u.get("include").and_then(|v| v.as_bool()).unwrap_or(true))
        .filter(|u| !directory.user(u) && !in_base(snap, u, Namespace::User))
        .collect()
}

/// The section's delivery switch; `Provisioning` when there is no section.
fn local_user_delivery(snap: &InspectionSnapshot) -> LocalUserDelivery {
    snap.users_groups
        .as_ref()
        .map_or(LocalUserDelivery::Provisioning, |ug| ug.local_user_delivery)
}

// ---------------------------------------------------------------------------
// Subordinate ids and group administrators
// ---------------------------------------------------------------------------

/// The last id a subordinate range may reach: `uid_t`'s largest value
/// less one, since `(uid_t)-1` means no id.
const SUBORDINATE_ID_LAST: u64 = u32::MAX as u64 - 1;

/// One `name:start:count` range of `/etc/subuid` or `/etc/subgid`,
/// proved to hold at least one id and to end by [`SUBORDINATE_ID_LAST`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IdRange {
    first: u64,
    last: u64,
}

/// Every id a range may hold. Dropping it drops whatever ranges `useradd`
/// gave an account, wherever the image's `/etc/login.defs` puts its pool
/// (RHEL 9 starts it at 100000, RHEL 10 at 524288).
const EVERY_SUBORDINATE_ID: IdRange = IdRange {
    first: 0,
    last: SUBORDINATE_ID_LAST,
};

impl IdRange {
    /// The range `start` and `count` name, or `None` when either is not a
    /// number, the count is 0, or the range passes the last id.
    fn parse(start: &str, count: &str) -> Option<Self> {
        let first: u64 = start.parse().ok()?;
        let count: u64 = count.parse().ok()?;
        let last = first.checked_add(count.checked_sub(1)?)?;
        (last <= SUBORDINATE_ID_LAST).then_some(Self { first, last })
    }

    /// `first-last`, as `usermod --add-subuids` reads it.
    fn text(self) -> String {
        format!("{}-{}", self.first, self.last)
    }
}

/// An account whose subordinate ids the export sets to the host's. For
/// each file where the host gives it ranges, every range it has is
/// dropped and the host's are added; a file where the host gives it none
/// is left as `useradd` made it. At least one list is not empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubidFix {
    pub(crate) name: AccountName,
    uids: Vec<IdRange>,
    gids: Vec<IdRange>,
}

impl SubidFix {
    /// The two commands: drop the account's ranges, then add the host's.
    fn commands(&self) -> [String; 2] {
        let name = self.name.as_str();
        let every = EVERY_SUBORDINATE_ID.text();
        let mut drops = Vec::new();
        let mut adds = Vec::new();
        for (flag, ranges) in [("subuids", &self.uids), ("subgids", &self.gids)] {
            if ranges.is_empty() {
                continue;
            }
            drops.push(format!("--del-{flag} {every}"));
            adds.extend(ranges.iter().map(|r| format!("--add-{flag} {}", r.text())));
        }
        [
            format!("usermod {} {name}", drops.join(" ")),
            format!("usermod {} {name}", adds.join(" ")),
        ]
    }
}

/// The Containerfile lines for `fixes`: one `RUN` per account.
pub(crate) fn subid_run_lines(fixes: &[SubidFix]) -> Vec<String> {
    fixes
        .iter()
        .flat_map(|fix| {
            let [drop, add] = fix.commands();
            [format!("RUN {drop} && \\"), format!("    {add}")]
        })
        .collect()
}

/// The host's ranges for `user` in `entries`, in file order: empty when
/// it has none, `None` when any of its lines is malformed, empty or
/// passes the last id. A refused line leaves the account's ranges as the
/// image gives them, never dropped without the host's added.
fn ranges_of(entries: &[String], user: &str) -> Option<Vec<IdRange>> {
    let mut out = Vec::new();
    for line in entries {
        let mut fields = line.split(':');
        if fields.next() != Some(user) {
            continue;
        }
        let range = match (fields.next(), fields.next(), fields.next()) {
            (Some(start), Some(count), None) => IdRange::parse(start, count),
            _ => None,
        };
        out.push(range?);
    }
    Some(out)
}

/// The subordinate id fixes for `accounts`, the system accounts the
/// export declares, and the accounts whose host ranges no line may
/// write. `systemd-sysusers` gives a declared account no range, so every
/// account with a range on the host gets its ranges back. Local users
/// are left to `useradd`. A fleet carries none.
pub(crate) fn subid_fixes(
    snap: &InspectionSnapshot,
    accounts: &[AccountName],
) -> (Vec<SubidFix>, Vec<AccountName>) {
    let mut fixes = Vec::new();
    let mut refused = Vec::new();
    let Some(ug) = &snap.users_groups else {
        return (fixes, refused);
    };
    if snap.aggregate_meta.is_some() {
        return (fixes, refused);
    }
    for name in accounts {
        match (
            ranges_of(&ug.subuid_entries, name.as_str()),
            ranges_of(&ug.subgid_entries, name.as_str()),
        ) {
            (Some(uids), Some(gids)) => {
                if !uids.is_empty() || !gids.is_empty() {
                    fixes.push(SubidFix {
                        name: name.clone(),
                        uids,
                        gids,
                    });
                }
            }
            _ => refused.push(name.clone()),
        }
    }
    (fixes, refused)
}

/// A local group whose administrators the export sets to the host's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AdminFix {
    group: AccountName,
    administrators: Vec<AccountName>,
}

impl AdminFix {
    fn command(&self) -> String {
        let admins: Vec<&str> = self
            .administrators
            .iter()
            .map(AccountName::as_str)
            .collect();
        format!("gpasswd -A {} {}", admins.join(","), self.group.as_str())
    }
}

/// The administrators `/etc/gshadow` gives each group of `created`, and
/// the groups whose list holds a name no line may write. A fleet
/// carries none.
fn admin_fixes(
    snap: &InspectionSnapshot,
    created: &[AccountName],
) -> (Vec<AdminFix>, Vec<AccountName>) {
    let mut fixes = Vec::new();
    let mut refused = Vec::new();
    let Some(ug) = &snap.users_groups else {
        return (fixes, refused);
    };
    if snap.aggregate_meta.is_some() {
        return (fixes, refused);
    }
    for group in created {
        // `name:!:admins:members`, as the collector stores it.
        let admins = ug.gshadow_entries.iter().find_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            (fields.first() == Some(&group.as_str()))
                .then(|| fields.get(2).copied().unwrap_or_default())
        });
        let names: Vec<&str> = admins
            .unwrap_or_default()
            .split(',')
            .filter(|a| !a.is_empty())
            .collect();
        if names.is_empty() {
            continue;
        }
        match names
            .iter()
            .map(|a| AccountName::parse(a))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(administrators) => fixes.push(AdminFix {
                group: group.clone(),
                administrators,
            }),
            Err(_) => refused.push(group.clone()),
        }
    }
    (fixes, refused)
}

/// The administrator changes for the local groups the export creates,
/// and the groups whose administrators it refuses. Subordinate ids are
/// left to `useradd`, which assigns them as on any new host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LocalFixes {
    admins: Vec<AdminFix>,
    refused_admins: Vec<AccountName>,
}

impl LocalFixes {
    /// The changes for `groups`, the groups the export creates.
    fn of(snap: &InspectionSnapshot, groups: &[AccountName]) -> Self {
        let (admins, refused_admins) = admin_fixes(snap, groups);
        Self {
            admins,
            refused_admins,
        }
    }
}

/// The administrator changes provisioning applies: the kickstart's
/// `%post` runs them after the installer creates the groups. Empty under
/// `Image`, where the Containerfile applies them.
fn provisioning_fixes(
    snap: &InspectionSnapshot,
    delivery: &ProvisioningDelivery<'_>,
) -> LocalFixes {
    if local_user_delivery(snap) != LocalUserDelivery::Provisioning {
        return LocalFixes::default();
    }
    let groups: Vec<AccountName> = delivery
        .walk
        .iter()
        .filter_map(|item| match item {
            Provisioned::Group { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    LocalFixes::of(snap, &groups)
}

/// The members `/etc/gshadow` lists for `group` in `gshadow_entries`
/// (`name:!:admins:members`, as the collector stores them), or `None`
/// when it has no line for the group.
fn gshadow_members<'a>(gshadow_entries: &'a [String], group: &str) -> Option<BTreeSet<&'a str>> {
    gshadow_entries.iter().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        (fields.first() == Some(&group)).then(|| {
            fields
                .get(3)
                .copied()
                .unwrap_or_default()
                .split(',')
                .filter(|m| !m.is_empty())
                .collect()
        })
    })
}

/// What the export does with the local groups' administrators,
/// passwords and `/etc/gshadow` member lists, for the audit report. The
/// local users' subordinate ids are not carried
/// ([`super::system_accounts::account_changes`] lists them).
pub(crate) fn local_account_changes(
    snap: &InspectionSnapshot,
    users_block: &ContainerfileUserPlan,
) -> Vec<AccountChange> {
    let mut changes = Vec::new();
    let image = local_user_delivery(snap) == LocalUserDelivery::Image;
    let fixes = if image {
        users_block.fixes.clone()
    } else {
        provisioning_fixes(snap, &ProvisioningDelivery::from_snapshot(snap))
    };
    for fix in fixes.admins {
        let administrators = fix
            .administrators
            .iter()
            .map(|a| a.as_str().to_string())
            .collect();
        changes.push(if image {
            AccountChange::AdministratorsInImage {
                group: fix.group,
                administrators,
            }
        } else {
            AccountChange::AdministratorsAtProvisioning {
                group: fix.group,
                administrators,
            }
        });
    }
    for group in fixes.refused_admins {
        changes.push(AccountChange::ValueRefused {
            name: group,
            field: AccountField::Administrators,
        });
    }
    if let Some(ug) = &snap.users_groups {
        let fleet = snap.aggregate_meta.is_some();
        for g in &ug.groups {
            let Ok(group) = AccountName::parse(str_field(g, "name")) else {
                continue;
            };
            if g.get("password_set").and_then(|v| v.as_bool()) == Some(true) {
                changes.push(AccountChange::GroupPasswordNotCarried {
                    group: group.clone(),
                });
            }
            let members: BTreeSet<&str> = g
                .get("members")
                .and_then(|v| v.as_array())
                .map(|list| list.iter().filter_map(|m| m.as_str()).collect())
                .unwrap_or_default();
            let differs = gshadow_members(&ug.gshadow_entries, group.as_str())
                .is_some_and(|listed| listed != members);
            if !fleet && differs {
                changes.push(AccountChange::GshadowMembersNotCarried { group });
            }
        }
    }
    changes
}

/// Why `useradd` cannot be emitted for `u`, or `None` when every field
/// on its line is proved: the name and each supplementary group are
/// [`AccountName`]s, and a home or shell, when present, is an
/// [`ExportPath`]. Dropping one field instead would create a user unlike
/// the host's, so a refusal costs the whole user.
fn useradd_refusal(u: &serde_json::Value) -> Option<&'static str> {
    if AccountName::parse(str_field(u, "name")).is_err() {
        return Some("the name is not a valid account name");
    }
    if supp_groups(u)
        .iter()
        .any(|g| AccountName::parse(g).is_err())
    {
        return Some("a supplementary group is not a valid group name");
    }
    let home = str_field(u, "home");
    if !home.is_empty() && ExportPath::parse(home).is_err() {
        return Some("the home directory is not a plain absolute path");
    }
    let shell = str_field(u, "shell");
    if !shell.is_empty() && ExportPath::parse(shell).is_err() {
        return Some("the login shell is not a plain absolute path");
    }
    None
}

/// `s` as a TOML basic string, quotes included.
///
/// Every value in the blueprint fragment goes through this, so none can
/// close its string and start a key. Escaping keeps the TOML whole; it
/// says nothing about what the blueprint's consumer does with the value.
/// So the account names, home, shell and hash are proved first, as the
/// kickstart and Containerfile prove them, and only the SSH key relies on
/// this escaping alone: a key holds spaces and is carried as it is.
///
/// `"` and `\` get a backslash, and every control character, tab
/// included, and every other character `comment::needs_escape` lists is
/// written as a `\uXXXX` escape. U+0085, U+2028 and U+2029 are legal raw
/// in a TOML string, but an editor may break the line there, so they are
/// escaped too, and so are the bidi and invisible format characters,
/// which would make the value read differently from what it holds. The
/// escape is lossless: the parsed string is the value. The zero-width
/// joiner and non-joiner are kept, as in comments.
pub(super) fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() || needs_escape(c) => {
                // Every such character is in the Basic Multilingual
                // Plane, so four digits hold it.
                out.push_str(&format!("\\u{:04X}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// What provisioning delivers
// ---------------------------------------------------------------------------

/// Whether the kickstart and blueprint write one local account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Both renderers write the account at this id.
    AtId(u32),
    NotDelivered(DeliveryGap),
}

/// Why a listed local account is not written at a fixed id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryGap {
    /// `useradd_refusal` refused the name, home, shell or a
    /// supplementary group, and a refusal costs the whole user.
    Refused(&'static str),
    /// A fleet aggregate excludes the user, or the custom group is
    /// excluded.
    Excluded,
    /// No id is recorded, so the line has no `--uid` or `--gid` and
    /// provisioning picks one; or the line's id is not the one the
    /// carried file records.
    NoFixedId,
}

/// One entry of the provisioning walk, in the order both renderers
/// write it: custom groups first, then users.
pub(crate) enum Provisioned<'a> {
    /// A custom group; `gid` is `0` when none is recorded.
    Group { name: AccountName, gid: u32 },
    /// A custom group whose name is not a valid group name.
    RefusedGroup { name: &'a str },
    /// A user `useradd_refusal` passes.
    /// A user `useradd_refusal` passes, as [`DirectoryNames::deliverable`]
    /// gives it.
    User(Cow<'a, serde_json::Value>),
    /// A user `useradd_refusal` refuses.
    RefusedUser { name: &'a str, reason: &'static str },
}

impl Provisioned<'_> {
    /// Where the entry is written: groups with a fixed gid, then groups
    /// without, then users with a fixed uid, then users without; the sort
    /// is stable, so the section's order holds within each rank. This is
    /// the order the fragment is written in, not one any account is
    /// created in: the installer decides that (a blueprint builder may
    /// create users in name order), so provisioning promises no order and
    /// the account listing says so (convergence spec § 6.10, decision 58).
    fn order(&self) -> u8 {
        match self {
            Self::Group { gid, .. } => u8::from(*gid == 0),
            Self::RefusedGroup { .. } => 0,
            Self::User(u) => 2 + u8::from(uid_field(u, "uid") == 0),
            Self::RefusedUser { .. } => 2,
        }
    }
}

/// The local accounts the kickstart and blueprint write, and why any
/// listed account is not written. `render_kickstart` and
/// `render_blueprint_toml` render from this, so what they write and
/// what the ownership resolver assumes cannot diverge.
pub(crate) struct ProvisioningDelivery<'a> {
    users: BTreeMap<AccountName, Delivery>,
    groups: BTreeMap<AccountName, Delivery>,
    /// Each listed user's primary group name and the gid both lines
    /// write for it.
    primary: BTreeMap<AccountName, (Option<AccountName>, Option<u32>)>,
    /// What both renderers write, in order.
    walk: Vec<Provisioned<'a>>,
    /// The section lists a delivered user or a custom group. Both
    /// renderers write nothing at all otherwise.
    listed: bool,
}

impl<'a> ProvisioningDelivery<'a> {
    /// Walk the users section once, as both renderers write it.
    pub(crate) fn from_snapshot(snap: &'a InspectionSnapshot) -> Self {
        let directory = DirectoryNames::of(snap);
        let groups_listed = custom_groups(snap, &directory);
        let users_listed = included_users(snap, &directory);
        let mut walk = Vec::new();
        for g in &groups_listed {
            let name = str_field(g, "name");
            if name.is_empty() {
                continue;
            }
            walk.push(match AccountName::parse(name) {
                Ok(name) => Provisioned::Group {
                    name,
                    gid: directory.group_gid(g),
                },
                Err(_) => Provisioned::RefusedGroup { name },
            });
        }
        let listed = !groups_listed.is_empty() || !users_listed.is_empty();
        for u in users_listed {
            let name = str_field(u, "name");
            if name.is_empty() {
                continue;
            }
            let u = directory.deliverable(u);
            walk.push(match useradd_refusal(&u) {
                Some(reason) => Provisioned::RefusedUser { name, reason },
                None => Provisioned::User(u),
            });
        }
        walk.sort_by_key(Provisioned::order);

        let mut users = BTreeMap::new();
        let mut groups = BTreeMap::new();
        let mut primary = BTreeMap::new();
        if let Some(ug) = &snap.users_groups {
            for g in &ug.groups {
                if str_field(g, "source") != "custom"
                    || directory.group(g)
                    || in_base(snap, g, Namespace::Group)
                {
                    continue;
                }
                let Ok(name) = AccountName::parse(str_field(g, "name")) else {
                    continue;
                };
                let include = g.get("include").and_then(|v| v.as_bool()).unwrap_or(true);
                let delivery = match (include, directory.group_gid(g)) {
                    (false, _) => Delivery::NotDelivered(DeliveryGap::Excluded),
                    (true, 0) => Delivery::NotDelivered(DeliveryGap::NoFixedId),
                    (true, gid) => Delivery::AtId(gid),
                };
                groups.insert(name, delivery);
            }
            // The blueprint leaves out the gid of a user the image already
            // has, from the users block or a package (the osbuild
            // workaround in `render_blueprint_toml`), so that user's own
            // group is not written at a fixed id by both renderers.
            // With no uploads: under `Image`, a user a package installed
            // from an upload creates reads here as one the users block
            // creates, so the blueprint leaves out its gid too.
            let in_image = ContainerfileUserPlan::from_snapshot(snap, &VerifiedUploads::new());
            let fleet = snap.aggregate_meta.is_some();
            for u in ug
                .users
                .iter()
                .filter(|u| !directory.user(u) && !in_base(snap, u, Namespace::User))
            {
                let u = directory.deliverable(u);
                let u = u.as_ref();
                let Ok(name) = AccountName::parse(str_field(u, "name")) else {
                    continue;
                };
                let include = u.get("include").and_then(|v| v.as_bool()).unwrap_or(true);
                let delivery = if fleet && !include {
                    Delivery::NotDelivered(DeliveryGap::Excluded)
                } else if let Some(reason) = useradd_refusal(u) {
                    Delivery::NotDelivered(DeliveryGap::Refused(reason))
                } else {
                    match uid_field(u, "uid") {
                        0 => Delivery::NotDelivered(DeliveryGap::NoFixedId),
                        uid => Delivery::AtId(uid),
                    }
                };
                // The gid both lines write: the kickstart whenever one is
                // recorded, the blueprint unless the image already has the
                // user.
                let gid = uid_field(u, "gid");
                let written_gid =
                    (gid > 0 && in_image.image_user(name.as_str()).is_none()).then_some(gid);
                let primary_name = AccountName::parse(str_field(u, "primary_group")).ok();
                // The user's own same-named primary group, which the
                // user line's `--gid` creates with it.
                if primary_name.as_ref() == Some(&name) && !directory.groups.contains(name.as_str())
                {
                    let own = match delivery {
                        Delivery::AtId(_) if written_gid.is_some() => Delivery::AtId(gid),
                        Delivery::AtId(_) => Delivery::NotDelivered(DeliveryGap::NoFixedId),
                        gap => gap,
                    };
                    // Written at a fixed id by either line, it is delivered.
                    let entry = groups.entry(name.clone()).or_insert(own);
                    if matches!(own, Delivery::AtId(_)) {
                        *entry = own;
                    }
                }
                primary.insert(name.clone(), (primary_name, written_gid));
                users.insert(name, delivery);
            }
        }
        Self {
            users,
            groups,
            primary,
            walk,
            listed,
        }
    }

    /// What provisioning makes of the listed local user `name`; `None`
    /// when the users section does not list it.
    pub(crate) fn user(&self, name: &AccountName) -> Option<Delivery> {
        self.users.get(name).copied()
    }

    /// The listed user `name`'s primary group, and the gid both lines
    /// write for it: `None` for a name the host has no valid name for,
    /// and for a gid neither line writes.
    pub(crate) fn primary_group(&self, name: &AccountName) -> (Option<AccountName>, Option<u32>) {
        self.primary.get(name).cloned().unwrap_or((None, None))
    }

    /// What provisioning makes of the local group `name`, a custom group
    /// or a listed user's own same-named primary group; `None` for any
    /// other group.
    pub(crate) fn group(&self, name: &AccountName) -> Option<Delivery> {
        self.groups.get(name).copied()
    }

    /// Every listed local user with what provisioning makes of it.
    #[cfg(test)]
    pub(crate) fn users(&self) -> impl Iterator<Item = (&AccountName, Delivery)> {
        self.users.iter().map(|(name, d)| (name, *d))
    }

    /// Every local group with what provisioning makes of it.
    #[cfg(test)]
    pub(crate) fn groups(&self) -> impl Iterator<Item = (&AccountName, Delivery)> {
        self.groups.iter().map(|(name, d)| (name, *d))
    }
}

// ---------------------------------------------------------------------------
// 1. Kickstart renderer
// ---------------------------------------------------------------------------

/// Render a kickstart fragment for user/group provisioning.
///
/// Emits custom groups first, then user directives with `--uid`, `--gid`,
/// `--groups`, and conditional `--iscrypted --password=` and `sshkey` lines.
/// A user whose keys the image writes gets a comment instead of `sshkey`
/// lines.
pub fn render_kickstart(snap: &InspectionSnapshot) -> String {
    let mut lines: Vec<String> = Vec::new();

    let delivery = ProvisioningDelivery::from_snapshot(snap);
    if !delivery.listed {
        return String::new();
    }

    // With no uploads, as the blueprint plans the image's users.
    let in_image = ContainerfileUserPlan::from_snapshot(snap, &VerifiedUploads::new());

    // Groups first, then users, in the walk's order. Every value on a
    // kickstart directive line is proved, as on the Containerfile's
    // `groupadd` and `useradd` lines: a space adds an option and a line
    // break adds a directive.
    for item in &delivery.walk {
        let u = match item {
            Provisioned::RefusedGroup { name } => {
                lines.push(format!(
                    "# FIXME: group {} not created: the name is not a valid group name",
                    sanitize_for_comment(name)
                ));
                continue;
            }
            Provisioned::Group { name, gid } => {
                let name = name.as_str();
                if *gid > 0 {
                    lines.push(format!("group --name={name} --gid={gid}"));
                } else {
                    lines.push(format!("group --name={name}"));
                }
                continue;
            }
            // A refusal costs the whole user, and its keys, as in the
            // Containerfile: dropping one field would create a different user.
            Provisioned::RefusedUser { name, reason } => {
                lines.push(format!(
                    "# FIXME: user {} not created: {reason}",
                    sanitize_for_comment(name)
                ));
                continue;
            }
            Provisioned::User(u) => u.as_ref(),
        };
        let name = str_field(u, "name");
        let uid = uid_field(u, "uid");
        let gid = uid_field(u, "gid");
        let groups_list = supp_groups(u);

        let shell = str_field(u, "shell");
        let home = str_field(u, "home");

        let mut opts = format!("user --name={name}");
        if uid > 0 {
            opts.push_str(&format!(" --uid={uid}"));
        }
        if gid > 0 {
            opts.push_str(&format!(" --gid={gid}"));
        }
        if !shell.is_empty() {
            opts.push_str(&format!(" --shell={shell}"));
        }
        if !home.is_empty() {
            opts.push_str(&format!(" --homedir={home}"));
        }
        if !groups_list.is_empty() {
            opts.push_str(&format!(" --groups={}", groups_list.join(",")));
        }

        // Password (conditional). A refused hash costs only the password.
        let pw = chosen_hash(u);
        let mut pw_fixme = None;
        if !pw.is_empty() {
            match CryptHash::parse(pw) {
                Ok(hash) => opts.push_str(&format!(" --iscrypted --password={}", hash.as_str())),
                Err(_) => {
                    pw_fixme = Some(format!(
                        "# FIXME: password for user {name} not set: the hash is not a crypt(3) string"
                    ))
                }
            }
        }

        lines.push(opts);
        lines.extend(pw_fixme);

        // SSH keys. When the image writes the user's `authorized_keys`,
        // it is the only writer: tmpfiles creates the file only when it
        // is missing, so a file the installer wrote first would keep the
        // image's keys out.
        if in_image.keys_in_image(name) {
            lines.push(format!("# SSH keys for user {name} are in the image."));
        } else {
            // Inside double quotes, so only what ends or acts there is
            // refused; a key's spaces are legitimate.
            for key in &ssh_keys(u) {
                match double_quoted_word_refusal(key) {
                    None => {
                        lines.extend(hidden_characters_note_for(key));
                        lines.push(format!("sshkey --username={name} \"{key}\""));
                    }
                    Some(why) => lines.push(format!(
                        "# FIXME: SSH key for user {name} not written: the key {why}: {}",
                        sanitize_for_comment(key)
                    )),
                }
            }
        }
    }

    // Group administrators the installer's own `groupadd` does not
    // set, after it creates the groups.
    let fixes = provisioning_fixes(snap, &delivery);
    if !fixes.admins.is_empty() {
        lines.push("# Give these groups the host's administrators.".into());
        lines.push("%post".into());
        lines.extend(fixes.admins.iter().map(AdminFix::command));
        lines.push("%end".into());
    }

    // End on a newline, so a file appended after this one keeps its
    // first line.
    let mut out = super::comment::join_lines(&lines);
    out.push('\n');
    out
}

// ---------------------------------------------------------------------------
// 2. Blueprint TOML renderer
// ---------------------------------------------------------------------------

/// Render a blueprint TOML fragment for user/group provisioning.
///
/// Emits `[[customizations.group]]` blocks, then `[[customizations.user]]` blocks.
/// A group, user or password the kickstart refuses gets the same `# FIXME`
/// here and is left out, so the two fragments carry the same accounts.
/// Single `key` field for the first SSH key; emits a comment when > 1 key.
/// A user whose keys the image writes gets a comment instead of `key`.
pub fn render_blueprint_toml(snap: &InspectionSnapshot) -> String {
    let mut lines: Vec<String> = Vec::new();

    let delivery = ProvisioningDelivery::from_snapshot(snap);
    if !delivery.listed {
        return String::new();
    }

    // The image already has a user the users block creates under
    // `Image`, and one a package the image gets creates under either
    // delivery. Workaround for an osbuild bug: its `org.osbuild.users`
    // stage calls `usermod` for a user the image has and passes the gid as
    // an int, which `subprocess` rejects, so bootc-image-builder aborts.
    // Seen on osbuild 191; `useradd` in the same stage converts it with
    // `str()`. With no uploads: under `Image`, a user a package installed
    // from an upload creates reads here as one the users block creates,
    // which only leaves out its gid.
    let in_image = ContainerfileUserPlan::from_snapshot(snap, &VerifiedUploads::new());

    // Groups first, then users, in the walk's order: the same accounts
    // as the kickstart.
    for item in &delivery.walk {
        let u = match item {
            // TOML escaping keeps the name in its string, but the
            // blueprint's consumer still creates the account, so the name
            // gets the proof the kickstart and the Containerfile give it.
            Provisioned::RefusedGroup { name } => {
                lines.push(format!(
                    "# FIXME: group {} not created: the name is not a valid group name",
                    sanitize_for_comment(name)
                ));
                continue;
            }
            Provisioned::Group { name, gid } => {
                lines.push("[[customizations.group]]".into());
                lines.push(format!("name = {}", toml_string(name.as_str())));
                if *gid > 0 {
                    lines.push(format!("gid = {gid}"));
                }
                lines.push(String::new());
                continue;
            }
            // A refusal costs the whole user.
            Provisioned::RefusedUser { name, reason } => {
                lines.push(format!(
                    "# FIXME: user {} not created: {reason}",
                    sanitize_for_comment(name)
                ));
                continue;
            }
            Provisioned::User(u) => u.as_ref(),
        };
        let name = str_field(u, "name");
        let uid = uid_field(u, "uid");
        let gid = uid_field(u, "gid");
        let groups_list = supp_groups(u);
        let home = str_field(u, "home");
        let shell = str_field(u, "shell");

        lines.push("[[customizations.user]]".into());
        lines.push(format!("name = {}", toml_string(name)));
        if uid > 0 {
            lines.push(format!("uid = {uid}"));
        }
        if gid > 0 {
            lines.push(match in_image.image_user(name) {
                Some(ImageUser::UsersBlock) => format!(
                    "# No gid: the image already has {name} with gid {}, \
                     and bootc-image-builder cannot set a gid on a user that exists.",
                    in_image.base_primary_gid(snap, name).unwrap_or(gid)
                ),
                Some(ImageUser::Package) => format!(
                    "# No gid: a package in the image creates {name}, \
                     and bootc-image-builder cannot set a gid on a user that exists."
                ),
                None => format!("gid = {gid}"),
            });
        }
        if !home.is_empty() {
            lines.push(format!("home = {}", toml_string(home)));
        }
        if !shell.is_empty() {
            lines.push(format!("shell = {}", toml_string(shell)));
        }
        if !groups_list.is_empty() {
            lines.push(format!(
                "groups = [{}]",
                groups_list
                    .iter()
                    .map(|g| toml_string(g))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        // Password. A refused hash costs only the password, as in the
        // kickstart.
        let pw = chosen_hash(u);
        if !pw.is_empty() {
            match CryptHash::parse(pw) {
                Ok(hash) => lines.push(format!("password = {}", toml_string(hash.as_str()))),
                Err(_) => lines.push(format!(
                    "# FIXME: password for user {name} not set: the hash is not a crypt(3) string"
                )),
            }
        }

        // SSH key: the image is the only writer when it writes the
        // user's keys, as in the kickstart. Otherwise the blueprint
        // supports a single `key` field.
        let keys = ssh_keys(u);
        if in_image.keys_in_image(name) {
            lines.push(format!("# SSH keys for {name} are in the image."));
        } else if let Some(first_key) = keys.first() {
            lines.push(format!("key = {}", toml_string(first_key)));
            if keys.len() > 1 {
                lines.push(format!(
                    "# NOTE: {} additional SSH key(s) cannot be expressed in blueprint TOML (single key only)",
                    keys.len() - 1
                ));
            }
        }

        lines.push(String::new());
    }

    let fixes = provisioning_fixes(snap, &delivery);
    for fix in &fixes.admins {
        lines.push(format!(
            "# NOTE: a blueprint cannot set the administrators of group {}; inspectah-users.ks does.",
            fix.group.as_str()
        ));
    }

    super::comment::join_lines(&lines)
}

// ---------------------------------------------------------------------------
// 3. Containerfile users renderer
// ---------------------------------------------------------------------------

/// Where the users block writes the tmpfiles.d lines that create homes.
/// `/usr` is image content, replaced on every update; a file in
/// `/etc/tmpfiles.d/` would go through the 3-way merge instead.
const USERS_TMPFILES_CONF: &str = "/usr/lib/tmpfiles.d/inspectah-users.conf";

/// Where the export stages that file, relative to the build context;
/// the users block copies it to [`USERS_TMPFILES_CONF`].
const USERS_TMPFILES_STAGED: &str = "config/usr/lib/tmpfiles.d/inspectah-users.conf";

/// The mode of a created home: the RHEL bootc bases' `HOME_MODE`.
const HOME_MODE: &str = "0700";

/// The mode of a user's `.ssh` directory and of its `authorized_keys`,
/// as sshd's `StrictModes` accepts them.
const SSH_DIR_MODE: &str = "0700";
const AUTHORIZED_KEYS_MODE: &str = "0600";

/// The line above the `groupadd` lines, emitted once when there is one.
const GROUP_COMMENT: &str =
    "# New groups use the host's gid when one is fixed, so files owned by number still match.";

/// The line above the copy lines, emitted once when there is one.
const COPY_COMMENT: &str =
    "# useradd -G writes only /etc/group, so a base group is copied there first.";

/// The block's first lines: why the image creates these users at all. A
/// local user the base image already holds is left to the base.
const DELIVERY_COMMENT: [&str; 3] = [
    "# Local user delivery is set to Image, which is for testing,",
    "# not recommended for production. Local users the base and packages lack are",
    "# created here, and the kickstart and blueprint create them at provisioning.",
];

/// The audit report's notice when a preserved password hash goes into the
/// image: said once, whichever users it is for.
pub(crate) const PRESERVED_HASH_NOTICE: &str = "Local user delivery is set to Image, so each \
     password hash kept with Preserve is written into an image layer, where anyone \
     who can pull the image can read it. Deliver users at provisioning to keep \
     hashes out of the image.";

/// The audit report's notice when kept SSH keys go into the image: said
/// once, whichever users they are for.
pub const KEPT_KEYS_NOTICE: &str = "Local user delivery is set to Image, so the image \
     contains SSH keys kept by this scan: their holders can log in to every machine \
     built from it. Build only test machines from this image.";

/// What the Image-delivery users block writes into the image that a scan
/// kept with Preserve. Derived from emitted plan entries; the one source
/// for the audit, HTML report, ownership and refine notices.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialsInImage {
    /// A preserved crypt hash goes on the `chpasswd` line. A password set
    /// in refine does not set this.
    pub hashes: bool,
    /// Some user's `keys_in_image` holds: a kept key goes on an `f` line.
    pub keys: bool,
}

/// What the export writes into an image layer that the scan kept with
/// Preserve: delivery is `Image` and the users plan accepts a user with a
/// preserved crypt hash, or writes some user's kept keys. The one source
/// for the notices in both audit reports and in refine, so a refused
/// user, a user with no crypt hash, or a user whose every key is refused
/// never draws them.
pub fn credentials_in_image(snap: &InspectionSnapshot) -> CredentialsInImage {
    // With no uploads: a user a package installed from an upload creates,
    // which the users block then does not create, still counts here.
    ContainerfileUserPlan::from_snapshot(snap, &VerifiedUploads::new()).credentials_in_image()
}

/// The users the Image-delivery block creates that get neither a
/// password on the `chpasswd` line nor an `authorized_keys` line, in plan
/// order: they cannot log in to a machine built from the image. Empty
/// under Provisioning, where the plan creates no user.
pub fn image_users_without_login(snap: &InspectionSnapshot) -> Vec<String> {
    // With no uploads, as `credentials_in_image` reads the plan.
    ContainerfileUserPlan::from_snapshot(snap, &VerifiedUploads::new()).users_without_login()
}

/// The local users that exist only once the machine is provisioned: each
/// one the kickstart and blueprint create, less those a package in the
/// image already creates. Empty under `Image`, which creates them all in
/// the image. `uploads` are the uploads the export proved.
pub fn users_created_at_provisioning(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> BTreeSet<String> {
    if local_user_delivery(snap) != LocalUserDelivery::Provisioning {
        return BTreeSet::new();
    }
    let in_image = ContainerfileUserPlan::from_snapshot(snap, uploads);
    ProvisioningDelivery::from_snapshot(snap)
        .walk
        .iter()
        .filter_map(|entry| match entry {
            Provisioned::User(user) => Some(str_field(user, "name")),
            _ => None,
        })
        .filter(|name| in_image.image_user(name).is_none())
        .map(str::to_owned)
        .collect()
}

/// The next lines of the block: what happens to these accounts on a host
/// that changed `/etc/passwd` or `/etc/group` locally.
const UPDATE_COMMENT: [&str; 2] = [
    "# /etc/passwd and /etc/group are machine-local: a host that changed either",
    "# keeps its own copy on update, so a later image cannot change these users.",
];

/// The lines above the home file's `COPY`.
const HOME_COMMENT: [&str; 3] = [
    "# Home directories are created at boot by systemd-tmpfiles, not in the image.",
    "# tmpfiles resets their owner and mode on every boot; to change that on one",
    "# host, put a file named inspectah-users.conf in /etc/tmpfiles.d/.",
];

/// The home comment's last lines, when the file writes some user's
/// `authorized_keys`.
const KEYS_IN_IMAGE_COMMENT: [&str; 2] = [
    "# The first boot also writes each user's authorized_keys with the SSH keys",
    "# this scan kept.",
];

/// The first lines of the keys comment, above the users with keys on the
/// host whose keys the image does not write.
const KEYS_COMMENT: [&str; 2] = [
    "# These users' SSH keys are not in this image. Provision them at install time",
    "# with kickstart (sshkey --username=<user>), cloud-init, or a systemd credential.",
];

/// The keys comment's next line, when the scan kept no keys.
const PRESERVE_KEYS_COMMENT: &str = "# Scan with --preserve ssh-keys to put them in the image.";

/// Why the image refuses a kept key: it is empty.
const KEY_IS_EMPTY: &str = "is empty";

/// Why the image refuses a kept key: a line break would end the
/// tmpfiles line and start a directive the snapshot chose.
const KEY_HAS_LINE_BREAK: &str = "holds a line break or control character";

/// One kept key, proved to fit a tmpfiles argument: not empty, no line
/// break or control character, `\` and `%` escaped.
#[derive(Debug)]
struct TmpfilesKey(String);

impl TmpfilesKey {
    /// Prove `key` fits on the `f` line, or say why it does not.
    /// tmpfiles unescapes C escapes and expands `%` specifiers in the
    /// argument, so `\` and `%` are doubled; quotes and spaces pass
    /// through as written.
    fn new(key: &str) -> Result<Self, &'static str> {
        if key.is_empty() {
            return Err(KEY_IS_EMPTY);
        }
        if has_line_break_or_control(key) {
            return Err(KEY_HAS_LINE_BREAK);
        }
        Ok(Self(key.replace('\\', "\\\\").replace('%', "%%")))
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// What the image does with one kept key.
enum PlannedKey {
    Line(TmpfilesKey),
    /// No line: a FIXME naming why and the key, sanitized for a comment
    /// while planning, tab included: the FIXME shows every character that
    /// refused the key.
    Refused {
        reason: &'static str,
        shown_key: String,
    },
}

impl PlannedKey {
    fn of(key: &str) -> Self {
        match TmpfilesKey::new(key) {
            Ok(key) => Self::Line(key),
            Err(reason) => Self::Refused {
                reason,
                // The comment escaper keeps a tab, which cannot end a
                // comment line; here it is one reason for the refusal, so
                // it is shown in the escaper's `\u{..}` form too.
                shown_key: sanitize_for_comment(key).replace('\t', "\\u{9}"),
            },
        }
    }
}

/// The users the Containerfile creates, each proved once. Every line the
/// users block writes comes from `accepted`.
pub(crate) struct ContainerfileUserPlan {
    accepted: Vec<PlannedUser>,
    /// In user order, each rendered where its `useradd` line would be.
    refused: Vec<RefusedUser>,
    /// Deduplicated, first appearance wins, accepted users only.
    groups: Vec<PlannedGroup>,
    /// A fleet's image delivery: the group and `useradd` lines go in the
    /// accounts phase before the packages, with every other account the
    /// build creates ([`CreationStep`]); the block after the packages
    /// keeps the passwords, homes and keys.
    before_packages: bool,
    /// The scan kept SSH keys (`--preserve ssh-keys`).
    preserved_ssh_keys: bool,
    /// Included local users a package the image gets creates, under
    /// either delivery: the users block skips them, and the image has
    /// them all the same.
    package_users: HashSet<String>,
    /// The administrators the block sets on the groups it creates,
    /// after creating every user.
    fixes: LocalFixes,
}

/// How the image comes to have a local user the blueprint also lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageUser {
    /// The Containerfile's users block creates it.
    UsersBlock,
    /// A package the image gets creates it (spec § 7.3).
    Package,
}

/// One step of the order a fleet's Containerfile creates its accounts in
/// under image delivery, system accounts and local users alike, all
/// before the packages (convergence spec § 6.10, decision 58). Every
/// fixed id in a namespace exists before any id there is allocated, so
/// no account created without a fixed id can take one, and every group
/// exists before any user names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreationStep {
    FixedGroups,
    OtherGroups,
    FixedUsers,
    OtherUsers,
}

impl CreationStep {
    /// The steps in the order the phase runs them.
    pub(crate) const ORDER: [Self; 4] = [
        Self::FixedGroups,
        Self::OtherGroups,
        Self::FixedUsers,
        Self::OtherUsers,
    ];

    /// The step creating a group, `fixed` when it has a fixed gid.
    pub(crate) fn group(fixed: bool) -> Self {
        if fixed {
            Self::FixedGroups
        } else {
            Self::OtherGroups
        }
    }

    /// The step creating a user, `fixed` when it has a fixed uid.
    pub(crate) fn user(fixed: bool) -> Self {
        if fixed {
            Self::FixedUsers
        } else {
            Self::OtherUsers
        }
    }
}

/// A group an accepted user names, with its selected gid.
struct PlannedGroup {
    name: AccountName,
    /// `0` when a fleet left no gid to pin it to: the line creates it
    /// with no fixed gid.
    gid: u32,
    line: GroupLine,
}

/// What the block writes for one group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupLine {
    /// The base lacks it: `groupadd`, with the host's gid when there is
    /// one. A name or gid the image already uses fails the build there.
    Create,
    /// The base holds it and an accepted user's `-G` names it: copied
    /// from `/usr/lib/group` into `/etc/group`, the one file `useradd -G`
    /// writes, unless it is there already.
    CopyFromBase,
    /// The base holds it and only a `-g` names it, which reads
    /// `/usr/lib/group` too: no line.
    InBase,
}

/// How an accepted user's home comes to exist on a deployed host.
#[derive(Debug, PartialEq, Eq)]
enum HomeRule {
    /// `d <path> 0700 <user> <primary_group> -` in inspectah-users.conf.
    Tmpfiles(ExportPath),
    /// The home is `/`.
    Exists,
    /// The "not created by this image" comment.
    NotCreated,
}

/// A user's password as the `chpasswd` line can carry it.
enum PlannedPassword {
    None,
    Hash(CryptHash),
    /// The snapshot's hash is not a crypt(3) string: a FIXME, no entry.
    NotCrypt,
}

/// The proved fields of one `useradd` line and what follows from it.
struct PlannedUser {
    name: AccountName,
    /// `0` when the snapshot has none, and then no `-u`.
    uid: u32,
    primary_group: AccountName,
    supplementary: Vec<AccountName>,
    /// The primary group and each supplementary group, with its gid.
    named_groups: Vec<(AccountName, u32)>,
    shell: Option<ExportPath>,
    home: Option<ExportPath>,
    home_rule: HomeRule,
    password: PlannedPassword,
    ssh_key_count: u64,
    /// One per key the scan kept (`ssh_keys`), in snapshot order.
    keys: Vec<PlannedKey>,
    /// The password choice is `preserve`: the host's own hash.
    preserved: bool,
}

/// A user the block cannot create, and why.
struct RefusedUser {
    name: String,
    reason: String,
    /// How many accepted users come before it, which places its FIXME.
    position: usize,
}

impl ContainerfileUserPlan {
    /// Build the plan from every delivered user, in snapshot order, when
    /// the section's delivery is `Image`; under `Provisioning` the plan
    /// is empty and the Containerfile creates no user. `uploads` are the
    /// uploads the export proved, which decide whether a package that
    /// creates an account installs.
    pub(crate) fn from_snapshot(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Self {
        let mut accepted: Vec<PlannedUser> = Vec::new();
        let mut refused: Vec<RefusedUser> = Vec::new();
        // The gid each accepted user's groups have, to refuse a later user
        // that disagrees (possible only in a fleet aggregate).
        let mut accepted_gids: HashMap<String, u32> = HashMap::new();

        let directory = DirectoryNames::of(snap);
        // An account a package the image gets creates is planned
        // `PackageCreates` (spec § 7.3), so the block creates no user or
        // group of that name: on a single host dnf has created it by now,
        // and a `useradd` or group line for it would fail the build.
        let install = std::cell::OnceCell::new();
        let package_creates = |namespace, name: &str| {
            AccountName::parse(name).is_ok_and(|name| {
                matches!(
                    created_elsewhere(snap, namespace, &name, |package| {
                        install
                            .get_or_init(|| {
                                snap.rpm
                                    .as_ref()
                                    .map(|rpm| {
                                        super::ownership::export_install_set(snap, rpm, uploads)
                                    })
                                    .unwrap_or_default()
                            })
                            .contains(package)
                            || base_ships_package(snap, package)
                    }),
                    Some(AccountPlan::PackageCreates { .. })
                )
            })
        };
        let (package_users, block_users): (Vec<_>, Vec<_>) = included_users(snap, &directory)
            .into_iter()
            .partition(|u| package_creates(Namespace::User, str_field(u, "name")));
        let package_users: HashSet<String> = package_users
            .into_iter()
            .map(|u| str_field(u, "name").to_string())
            .collect();
        let users = match local_user_delivery(snap) {
            LocalUserDelivery::Image => block_users,
            LocalUserDelivery::Provisioning => Vec::new(),
        };
        // At the selected ids, a user with a fixed uid first, so no
        // `useradd` without `-u` is given a uid a later line fixes
        // (§ 6.10). The sort is stable: snapshot order otherwise.
        let mut users: Vec<Cow<'_, serde_json::Value>> = users
            .into_iter()
            .map(|u| directory.deliverable(u))
            .collect();
        users.sort_by_key(|u| uid_field(u, "uid") == 0);
        for u in &users {
            let u = u.as_ref();
            let name = str_field(u, "name");
            if name.is_empty() {
                continue;
            }
            match plan_user(u, &accepted_gids) {
                Ok(mut user) => {
                    user.home_rule = home_rule(user.home.as_ref());
                    for (group, gid) in &user.named_groups {
                        accepted_gids
                            .entry(group.as_str().to_string())
                            .or_insert(*gid);
                    }
                    accepted.push(user);
                }
                Err(reason) => refused.push(RefusedUser {
                    name: name.to_string(),
                    reason,
                    position: accepted.len(),
                }),
            }
        }

        let named_in_supplementary: HashSet<&str> = accepted
            .iter()
            .flat_map(|u| u.supplementary.iter().map(AccountName::as_str))
            .collect();
        let before_packages = snap.aggregate_meta.is_some();
        let mut groups: Vec<PlannedGroup> = Vec::new();
        for user in &accepted {
            for (group, gid) in &user.named_groups {
                if groups.iter().any(|g| g.name == *group) {
                    continue;
                }
                // A fleet's accounts phase runs before the packages, so a
                // group a package creates is still made here for the user
                // that names it; on a single host the package has made it.
                if !before_packages && package_creates(Namespace::Group, group.as_str()) {
                    continue;
                }
                let line = if !base_holds(snap, group, Namespace::Group) {
                    GroupLine::Create
                } else if named_in_supplementary.contains(group.as_str()) {
                    GroupLine::CopyFromBase
                } else {
                    GroupLine::InBase
                };
                groups.push(PlannedGroup {
                    name: group.clone(),
                    gid: *gid,
                    line,
                });
            }
        }
        // A group with a fixed gid first, for the same reason.
        groups.sort_by_key(|g| g.gid == 0);

        let group_names: Vec<AccountName> = groups.iter().map(|g| g.name.clone()).collect();
        let fixes = LocalFixes::of(snap, &group_names);

        Self {
            accepted,
            refused,
            groups,
            before_packages,
            preserved_ssh_keys: snap.preserved_ssh_keys,
            package_users,
            fixes,
        }
    }

    /// Whether the group and `useradd` lines go in the accounts phase
    /// before the packages: a fleet's image delivery with a user to
    /// create or refuse.
    pub(crate) fn creates_before_packages(&self) -> bool {
        self.before_packages && !(self.accepted.is_empty() && self.refused.is_empty())
    }

    /// Whether the Containerfile creates the account `name`, so a
    /// tmpfiles.d line may name it as an owner.
    pub(crate) fn creates_user(&self, name: &str) -> bool {
        self.accepted.iter().any(|u| u.name.as_str() == name)
    }

    /// How the image has local user `name` before the blueprint applies:
    /// created by the users block or by a package, or `None` when it
    /// does not. A user the base holds never reaches the blueprint.
    pub(crate) fn image_user(&self, name: &str) -> Option<ImageUser> {
        if self.creates_user(name) {
            Some(ImageUser::UsersBlock)
        } else if self.package_users.contains(name) {
            Some(ImageUser::Package)
        } else {
            None
        }
    }

    /// The uid the users block's `useradd -u` gives user `name`; `None`
    /// when the block does not create the user or writes no `-u` for it.
    pub(crate) fn fixed_uid(&self, name: &str) -> Option<u32> {
        self.accepted
            .iter()
            .find(|u| u.name.as_str() == name && u.uid > 0)
            .map(|u| u.uid)
    }

    /// The gid user `name` has in the image when the block creates it
    /// and the base holds its primary group: the base's gid, whatever the
    /// host's was, since the block leaves that group to the base. `None`
    /// for any other user.
    pub(crate) fn base_primary_gid(&self, snap: &InspectionSnapshot, name: &str) -> Option<u32> {
        let user = self.accepted.iter().find(|u| u.name.as_str() == name)?;
        let group = self.groups.iter().find(|g| g.name == user.primary_group)?;
        if group.line == GroupLine::Create {
            return None;
        }
        snap.baseline.accounts.groups.get(&group.name).copied()
    }

    /// The gid group `name` is guaranteed to have in the image: its
    /// `groupadd -g` gives the image that name with that gid or fails the
    /// build. `None` for any other group, which the image may lack or
    /// hold at the base's gid, so a tmpfiles.d line must not name it.
    pub(crate) fn guaranteed_gid(&self, name: &str) -> Option<u32> {
        self.groups
            .iter()
            .find(|g| g.name.as_str() == name && g.gid > 0 && g.line == GroupLine::Create)
            .map(|g| g.gid)
    }

    /// Whether the block creates group `name` or keeps the base's, with
    /// a fixed gid or without one.
    pub(crate) fn creates_group(&self, name: &str) -> bool {
        self.groups.iter().any(|g| g.name.as_str() == name)
    }

    /// Whether the image writes `name`'s `authorized_keys`: an accepted
    /// user with a `Tmpfiles` home rule and at least one
    /// `PlannedKey::Line`. The one source for the `f` line, the
    /// kickstart and blueprint, the notices and the no-login view field.
    pub(crate) fn keys_in_image(&self, name: &str) -> bool {
        self.accepted.iter().any(|u| {
            u.name.as_str() == name
                && matches!(u.home_rule, HomeRule::Tmpfiles(_))
                && u.keys.iter().any(|k| matches!(k, PlannedKey::Line(_)))
        })
    }

    /// How many accepted users [`Self::keys_in_image`] holds for.
    pub(crate) fn users_with_keys_in_image(&self) -> usize {
        self.accepted
            .iter()
            .filter(|u| self.keys_in_image(u.name.as_str()))
            .count()
    }

    /// Whether the Containerfile writes a hash the password choice
    /// `preserve` kept: the audit report's notice.
    pub(crate) fn writes_preserved_hash(&self) -> bool {
        self.accepted
            .iter()
            .any(|u| u.preserved && matches!(u.password, PlannedPassword::Hash(_)))
    }

    /// The accepted users, in plan order, that get neither a password on
    /// the `chpasswd` line nor an `authorized_keys` line: no crypt hash,
    /// kept or set in refine, and [`Self::keys_in_image`] does not hold.
    pub(crate) fn users_without_login(&self) -> Vec<String> {
        self.accepted
            .iter()
            .filter(|u| {
                matches!(
                    u.password,
                    PlannedPassword::None | PlannedPassword::NotCrypt
                ) && !self.keys_in_image(u.name.as_str())
            })
            .map(|u| u.name.as_str().to_owned())
            .collect()
    }

    /// What this plan writes into the image that the scan kept with
    /// Preserve.
    pub(crate) fn credentials_in_image(&self) -> CredentialsInImage {
        CredentialsInImage {
            hashes: self.writes_preserved_hash(),
            keys: self.users_with_keys_in_image() > 0,
        }
    }

    /// The section's body, without its header. `listed` holds a fleet's
    /// account listing comments ([`super::fleet_notices::account_comments`]):
    /// each group's is printed ahead of its group line and each user's
    /// ahead of its `useradd`, the lines that pin their ids. When the
    /// accounts phase creates them ([`Self::creates_before_packages`]),
    /// the body holds only what follows their creation.
    fn body(&self, listed: &[AccountComment]) -> Vec<String> {
        let mut body: Vec<String> = Vec::new();
        if self.accepted.is_empty() && self.refused.is_empty() {
            return body;
        }
        if !self.before_packages {
            body.extend(self.intro_lines());
            for step in CreationStep::ORDER {
                body.extend(self.step_lines(step, listed));
            }
        }
        body.extend(self.admin_lines());
        body.extend(self.chpasswd_lines());
        body.extend(self.home_lines());
        body.extend(self.keys_lines());
        body
    }

    /// The comments ahead of the first group or `useradd` line: why the
    /// image creates these users, what an update does to them, and one
    /// line for each kind of group line there is. Empty when the plan
    /// creates and refuses no user.
    pub(crate) fn intro_lines(&self) -> Vec<String> {
        if self.accepted.is_empty() && self.refused.is_empty() {
            return Vec::new();
        }
        let has = |line| self.groups.iter().any(|g| g.line == line);
        let groups = has(GroupLine::Create).then_some(GROUP_COMMENT);
        let copies = has(GroupLine::CopyFromBase).then_some(COPY_COMMENT);
        DELIVERY_COMMENT
            .iter()
            .chain(&UPDATE_COMMENT)
            .copied()
            .chain(groups)
            .chain(copies)
            .map(str::to_string)
            .collect()
    }

    /// The group or `useradd` lines of one creation step, each with its
    /// listing comment ahead of it, and each refused user's FIXME in its
    /// place among the users. Groups and users are sorted fixed id first,
    /// so the steps in [`CreationStep::ORDER`] give the plan's own order.
    pub(crate) fn step_lines(&self, step: CreationStep, listed: &[AccountComment]) -> Vec<String> {
        let comments = |namespace: AccountNamespace, name: &AccountName| -> Vec<String> {
            listed
                .iter()
                .filter(|c| c.namespace == namespace && c.name == name.as_str())
                .map(|c| c.line.clone())
                .collect()
        };
        let mut body: Vec<String> = Vec::new();
        match step {
            CreationStep::FixedGroups | CreationStep::OtherGroups => {
                for group in self
                    .groups
                    .iter()
                    .filter(|g| CreationStep::group(g.gid > 0) == step)
                {
                    body.extend(comments(AccountNamespace::Group, &group.name));
                    body.extend(group_lines(group));
                }
            }
            CreationStep::FixedUsers | CreationStep::OtherUsers => {
                for (i, user) in self.accepted.iter().enumerate() {
                    if CreationStep::user(user.uid > 0) != step {
                        continue;
                    }
                    body.extend(self.refusals_at(i));
                    body.extend(comments(AccountNamespace::User, &user.name));
                    body.push(useradd_line(user));
                }
                if step == CreationStep::OtherUsers {
                    body.extend(self.refusals_at(self.accepted.len()));
                }
            }
        }
        body
    }

    /// The FIXME of each refused user that comes after `position`
    /// accepted users.
    fn refusals_at(&self, position: usize) -> impl Iterator<Item = String> + '_ {
        self.refused
            .iter()
            .filter(move |r| r.position == position)
            .map(|r| {
                format!(
                    "# FIXME: user {} not created: {}",
                    sanitize_for_comment(&r.name),
                    // Fixed text, and only proved names and numbers in it.
                    r.reason
                )
            })
    }

    /// Each group's administrators, as the host has them, once every
    /// user exists.
    fn admin_lines(&self) -> Vec<String> {
        let mut body = Vec::new();
        if self.fixes.admins.is_empty() {
            return body;
        }
        body.push("# Give these groups the host's administrators.".into());
        body.extend(
            self.fixes
                .admins
                .iter()
                .map(|fix| format!("RUN {}", fix.command())),
        );
        body
    }

    fn chpasswd_lines(&self) -> Vec<String> {
        let mut body = Vec::new();
        let with_password: Vec<&PlannedUser> = self
            .accepted
            .iter()
            .filter(|u| !matches!(u.password, PlannedPassword::None))
            .collect();
        if with_password.is_empty() {
            return body;
        }
        body.push(
            "# WARNING: Embedding password hashes in a Containerfile is a security risk.".into(),
        );
        body.push("# Consider using a secrets manager or deploy-time provisioning instead.".into());
        let mut entries: Vec<String> = Vec::new();
        for user in with_password {
            let name = user.name.as_str();
            match &user.password {
                // Both halves are proved free of quotes, `:` and line
                // ends, so each record is one single-quoted word.
                PlannedPassword::Hash(hash) => entries.push(format!("'{name}:{}'", hash.as_str())),
                PlannedPassword::NotCrypt => body.push(format!(
                    "# FIXME: password for user {name} not set: the hash is not a crypt(3) string"
                )),
                PlannedPassword::None => {}
            }
        }
        // One record per `printf` argument: `echo` does not expand `\n`
        // under bash, which would have joined every record into one.
        if !entries.is_empty() {
            body.push(format!(
                "RUN printf '%s\\n' {} | chpasswd -e",
                entries.join(" ")
            ));
        }
        body
    }

    /// The text of the staged `inspectah-users.conf`: one `d` line per
    /// accepted user whose home tmpfiles creates and, when the image
    /// writes the user's keys ([`Self::keys_in_image`]), the `.ssh` `d`
    /// line and the `authorized_keys` `f` line after it, whose argument
    /// is each accepted key followed by `\n`. Every line ends in a
    /// newline. `None` when there is no home to create, and then nothing
    /// is staged or copied.
    pub(crate) fn tmpfiles_conf(&self) -> Option<String> {
        let mut lines = String::new();
        for u in &self.accepted {
            let HomeRule::Tmpfiles(path) = &u.home_rule else {
                continue;
            };
            let (home, user, group) = (path.as_str(), u.name.as_str(), u.primary_group.as_str());
            lines.push_str(&format!("d {home} {HOME_MODE} {user} {group} -\n"));
            if self.keys_in_image(user) {
                lines.push_str(&format!("d {home}/.ssh {SSH_DIR_MODE} {user} {group} -\n"));
                let argument: String = u
                    .keys
                    .iter()
                    .filter_map(|k| match k {
                        PlannedKey::Line(key) => Some(format!("{}\\n", key.as_str())),
                        PlannedKey::Refused { .. } => None,
                    })
                    .collect();
                lines.push_str(&format!(
                    "f {home}/.ssh/authorized_keys {AUTHORIZED_KEYS_MODE} {user} {group} - {argument}\n"
                ));
            }
        }
        (!lines.is_empty()).then_some(lines)
    }

    fn home_lines(&self) -> Vec<String> {
        let mut body = Vec::new();
        if self.tmpfiles_conf().is_some() {
            body.extend(HOME_COMMENT.iter().map(|l| l.to_string()));
            if self.users_with_keys_in_image() > 0 {
                body.extend(KEYS_IN_IMAGE_COMMENT.iter().map(|l| l.to_string()));
            }
            let (dir, _) = USERS_TMPFILES_CONF
                .rsplit_once('/')
                .expect("USERS_TMPFILES_CONF is an absolute file path");
            body.push(format!("COPY {USERS_TMPFILES_STAGED} {dir}/"));
        }
        for user in &self.accepted {
            if user.home_rule != HomeRule::NotCreated {
                continue;
            }
            body.push(match &user.home {
                Some(home) => format!(
                    "# {}'s home, {}, is not created by this image.",
                    user.name.as_str(),
                    home.as_str()
                ),
                None => format!(
                    "# {} has no home directory recorded; none is created by this image.",
                    user.name.as_str()
                ),
            });
        }
        body
    }

    /// The keys comment, listing the users with keys on the host whose
    /// keys the image does not write, then a FIXME for each key the
    /// image refuses, whoever's it is.
    fn keys_lines(&self) -> Vec<String> {
        let mut body = Vec::new();
        let not_in_image: Vec<&PlannedUser> = self
            .accepted
            .iter()
            .filter(|u| u.ssh_key_count > 0 && !self.keys_in_image(u.name.as_str()))
            .collect();
        if !not_in_image.is_empty() {
            body.extend(KEYS_COMMENT.iter().map(|l| l.to_string()));
            if !self.preserved_ssh_keys {
                body.push(PRESERVE_KEYS_COMMENT.into());
            }
        }
        for user in not_in_image {
            let count = match user.ssh_key_count {
                1 => "1 key".to_string(),
                n => format!("{n} keys"),
            };
            let home = user.home.as_ref().map_or("~", ExportPath::as_str);
            body.push(format!(
                "# {} had {count} in {home}/.ssh/authorized_keys on the host.",
                user.name.as_str()
            ));
        }
        for user in &self.accepted {
            for key in &user.keys {
                if let PlannedKey::Refused { reason, shown_key } = key {
                    body.push(format!(
                        "# FIXME: SSH key for user {} not written: the key {reason}: {shown_key}",
                        user.name.as_str()
                    ));
                }
            }
        }
        body
    }
}

/// Stage `inspectah-users.conf` under `out` for the users block's
/// `COPY`, when the block has home rules to emit. The plan is built from
/// the same snapshot and `uploads` the Containerfile renders with, so the
/// file holds exactly the homes the block creates.
pub fn write_users_tmpfiles(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    out: &Path,
) -> std::io::Result<()> {
    let Some(conf) = ContainerfileUserPlan::from_snapshot(snap, uploads).tmpfiles_conf() else {
        return Ok(());
    };
    let path = out.join(USERS_TMPFILES_STAGED);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, conf)
}

/// Prove one user's `useradd` line, or say why it cannot be written.
/// The user's home rule is left for the caller to decide.
fn plan_user(
    u: &serde_json::Value,
    accepted_gids: &HashMap<String, u32>,
) -> Result<PlannedUser, String> {
    if let Some(reason) = useradd_refusal(u) {
        return Err(reason.to_string());
    }
    // `useradd_refusal` proved the name and every supplementary group.
    let name = AccountName::parse(str_field(u, "name"))
        .map_err(|_| "the name is not a valid account name".to_string())?;
    let supplementary: Vec<AccountName> = supp_groups(u)
        .iter()
        .filter_map(|g| AccountName::parse(g).ok())
        .collect();

    let Some(primary) = u.get("primary_group").and_then(|v| v.as_str()) else {
        let gid = u
            .get("gid")
            .and_then(|v| v.as_u64())
            .map_or_else(|| "unknown".to_string(), |g| g.to_string());
        return Err(format!(
            "its primary group (gid {gid}) has no entry in the host's /etc/group"
        ));
    };
    let primary_group = AccountName::parse(primary).map_err(|_| INVALID_GROUP.to_string())?;
    let recorded = u.get("group_gids").and_then(|v| v.as_object());
    if recorded.is_some_and(|m| m.keys().any(|k| AccountName::parse(k).is_err())) {
        return Err(INVALID_GROUP.to_string());
    }

    let mut named_groups: Vec<(AccountName, u32)> = Vec::new();
    for group in std::iter::once(&primary_group).chain(&supplementary) {
        let gid = recorded
            .and_then(|m| m.get(group.as_str()))
            .and_then(|v| v.as_u64())
            .and_then(|g| u32::try_from(g).ok())
            .ok_or_else(|| "a group it names has no recorded gid".to_string())?;
        if let Some(earlier) = accepted_gids.get(group.as_str())
            && *earlier != gid
        {
            return Err(format!(
                "group {} has gid {gid} here and {earlier} for an earlier user",
                group.as_str()
            ));
        }
        named_groups.push((group.clone(), gid));
    }

    let path = |key| {
        let value = str_field(u, key);
        (!value.is_empty())
            .then(|| ExportPath::parse(value).ok())
            .flatten()
    };
    let password = match chosen_hash(u) {
        "" => PlannedPassword::None,
        hash => match CryptHash::parse(hash) {
            Ok(hash) => PlannedPassword::Hash(hash),
            Err(_) => PlannedPassword::NotCrypt,
        },
    };
    let user = PlannedUser {
        name,
        uid: uid_field(u, "uid"),
        primary_group,
        supplementary,
        named_groups,
        shell: path("shell"),
        home: path("home"),
        home_rule: HomeRule::NotCreated,
        password,
        ssh_key_count: u.get("ssh_key_count").and_then(|v| v.as_u64()).unwrap_or(0),
        keys: ssh_keys(u).iter().map(|k| PlannedKey::of(k)).collect(),
        preserved: password_choice(u) == UserPasswordChoice::Preserve,
    };
    Ok(user)
}

/// The refusal for a group name `AccountName` does not accept.
const INVALID_GROUP: &str = "a group name is not valid";

/// Which rule creates `home` on a deployed host. A home elsewhere under
/// `/var` than `/var/home` gets the "not created" comment: the export
/// plans nothing under `/var`.
fn home_rule(home: Option<&ExportPath>) -> HomeRule {
    let Some(home) = home else {
        return HomeRule::NotCreated;
    };
    let path = home.as_str().trim_end_matches('/');
    if path.is_empty() {
        return HomeRule::Exists;
    }
    // `/home` is a symlink to `var/home` on the base, so the real path is
    // written, as the passwd entry's home resolves.
    let under_var_home = path
        .strip_prefix("/home/")
        .or_else(|| path.strip_prefix("/var/home/"))
        .filter(|rest| !rest.is_empty());
    if let Some(rest) = under_var_home {
        return match ExportPath::parse(&format!("/var/home/{rest}")) {
            Ok(path) => HomeRule::Tmpfiles(path),
            Err(_) => HomeRule::NotCreated,
        };
    }
    HomeRule::NotCreated
}

/// One group's line, if it needs one ([`GroupLine`]).
fn group_lines(group: &PlannedGroup) -> Vec<String> {
    let name = group.name.as_str();
    match group.line {
        GroupLine::Create if group.gid > 0 => vec![format!("RUN groupadd -g {} {name}", group.gid)],
        GroupLine::Create => vec![format!("RUN groupadd {name}")],
        GroupLine::CopyFromBase => {
            // `.` is the only regular-expression character `AccountName`
            // admits.
            let pattern = format!("'^{}:'", name.replace('.', "\\."));
            vec![format!(
                "RUN grep -q {pattern} /etc/group || grep {pattern} /usr/lib/group >> /etc/group"
            )]
        }
        GroupLine::InBase => Vec::new(),
    }
}

fn useradd_line(user: &PlannedUser) -> String {
    // `-M`: the bases set `CREATE_HOME yes`, and `/home` there is a
    // symlink to a `/var/home` that does not exist at build time.
    let mut cmd = "RUN useradd -M".to_string();
    if user.uid > 0 {
        cmd.push_str(&format!(" -u {}", user.uid));
    }
    cmd.push_str(&format!(" -g {}", user.primary_group.as_str()));
    if !user.supplementary.is_empty() {
        let groups: Vec<&str> = user.supplementary.iter().map(AccountName::as_str).collect();
        cmd.push_str(&format!(" -G {}", groups.join(",")));
    }
    // Proved by `useradd_refusal`, and quoted as well.
    if let Some(shell) = &user.shell {
        cmd.push_str(&format!(" -s '{}'", shell.as_str()));
    }
    if let Some(home) = &user.home {
        cmd.push_str(&format!(" -d '{}'", home.as_str()));
    }
    cmd.push_str(&format!(" {}", user.name.as_str()));
    cmd
}

/// Render the Containerfile users block: empty unless the section's
/// delivery is `Image`.
///
/// Order: the delivery and update comments, group lines, `useradd` lines (each refused
/// user's FIXME in its place), `chpasswd`, the home file, the keys
/// comment. Nothing is written under `/home` or `/var` at build time.
/// `uploads` are the uploads the export proved.
pub fn render_containerfile_users(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> Vec<String> {
    let users_block = ContainerfileUserPlan::from_snapshot(snap, uploads);
    let mut body = users_block.body(&super::fleet_notices::account_comments(snap));
    let plan = super::ownership::OwnershipPlan::from_snapshot(snap, uploads);
    body.extend(
        super::system_accounts::SystemAccountEdits::from_snapshot(snap, &plan, &users_block)
            .lines(),
    );
    super::containerfile::section("Users and Groups", body)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::users::UserGroupSection;

    /// Build a test snapshot with the given users and groups, delivered
    /// to the image too.
    fn snap_with(
        users: Vec<serde_json::Value>,
        groups: Vec<serde_json::Value>,
    ) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            local_user_delivery: LocalUserDelivery::Image,
            users,
            groups,
            ..Default::default()
        });
        snap
    }

    fn test_user() -> serde_json::Value {
        serde_json::json!({
            "name": "alice",
            "uid": 1001,
            "gid": 1001,
            "home": "/home/alice",
            "shell": "/bin/bash",
            "include": true,
            "supplementary_groups": ["wheel", "docker"],
            "primary_group": "alice",
            "group_gids": {"alice": 1001, "wheel": 10, "docker": 1010},
            "password_choice": "preserve",
            "password_hash": "$6$rounds=65536$salt$hash",
            "ssh_key_count": 1,
            "ssh_keys": ["ssh-rsa AAAA... alice@host"]
        })
    }

    fn test_group() -> serde_json::Value {
        serde_json::json!({
            "name": "docker",
            "gid": 1010,
            "source": "custom",
            "include": true
        })
    }

    // ----- Kickstart tests -----

    #[test]
    fn kickstart_renders_group_before_user() {
        let snap = snap_with(vec![test_user()], vec![test_group()]);
        let ks = render_kickstart(&snap);

        let group_pos = ks.find("group --name=docker").expect("group line missing");
        let user_pos = ks.find("user --name=alice").expect("user line missing");
        assert!(
            group_pos < user_pos,
            "group must come before user in kickstart"
        );

        // Verify flags
        assert!(ks.contains("--gid=1010"), "group gid missing");
        assert!(ks.contains("--uid=1001"), "user uid missing");
        assert!(ks.contains("--gid=1001"), "user gid missing");
        assert!(
            ks.contains("--groups=wheel,docker"),
            "supplementary groups missing"
        );
        assert!(
            ks.contains("--iscrypted --password="),
            "password flag missing"
        );
        // Delivered to the image, which writes alice's key.
        assert!(
            ks.contains("# SSH keys for user alice are in the image."),
            "keys comment missing"
        );
        assert!(!ks.contains("sshkey"), "the kickstart writes a key: {ks}");
    }

    #[test]
    fn kickstart_includes_shell_and_homedir() {
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            users: vec![serde_json::json!({
                "name": "alice", "uid": 1000, "gid": 1000,
                "shell": "/bin/bash", "home": "/home/alice",
                "supplementary_groups": []
            })],
            ..Default::default()
        });
        let ks = render_kickstart(&snap);
        assert!(ks.contains("--shell=/bin/bash"), "missing --shell: {ks}");
        assert!(
            ks.contains("--homedir=/home/alice"),
            "missing --homedir: {ks}"
        );
    }

    #[test]
    fn kickstart_empty_when_no_users() {
        let snap = InspectionSnapshot::new();
        assert!(render_kickstart(&snap).is_empty());
    }

    // ----- TOML tests -----

    #[test]
    fn toml_renders_group_and_user_blocks() {
        let snap = snap_with(vec![test_user()], vec![test_group()]);
        let toml = render_blueprint_toml(&snap);

        assert!(
            toml.contains("[[customizations.group]]"),
            "group block missing"
        );
        assert!(
            toml.contains("[[customizations.user]]"),
            "user block missing"
        );
        assert!(toml.contains("name = \"docker\""), "group name missing");
        assert!(toml.contains("gid = 1010"), "group gid missing");
        assert!(toml.contains("name = \"alice\""), "user name missing");
        assert!(toml.contains("uid = 1001"), "user uid missing");

        // Group block before user block
        let g_pos = toml.find("[[customizations.group]]").unwrap();
        let u_pos = toml.find("[[customizations.user]]").unwrap();
        assert!(g_pos < u_pos, "group block must precede user block");
    }

    #[test]
    fn toml_multi_key_uses_first_with_comment() {
        let user = serde_json::json!({
            "name": "bob",
            "uid": 1002,
            "gid": 1002,
            "include": true,
            "ssh_keys": ["ssh-rsa KEY1 bob@a", "ssh-rsa KEY2 bob@b", "ssh-ed25519 KEY3 bob@c"]
        });
        let snap = snap_with(vec![user], vec![]);
        let toml = render_blueprint_toml(&snap);

        assert!(
            toml.contains("key = \"ssh-rsa KEY1 bob@a\""),
            "first key missing"
        );
        assert!(
            toml.contains("# NOTE: 2 additional SSH key(s)"),
            "multi-key comment missing"
        );
    }

    #[test]
    fn toml_empty_when_no_users() {
        let snap = InspectionSnapshot::new();
        assert!(render_blueprint_toml(&snap).is_empty());
    }

    // ----- Containerfile tests -----

    #[test]
    fn containerfile_useradd_with_groups_and_password() {
        let snap = snap_with(vec![test_user()], vec![test_group()]);
        let lines = render_containerfile_users(&snap, &Default::default());
        let output = lines.join("\n");

        // The empty base holds none of the groups the user
        // names, so each gets a `groupadd` with the host's gid.
        for (group, gid) in [("alice", 1001), ("wheel", 10), ("docker", 1010)] {
            let line = format!("RUN groupadd -g {gid} {group}");
            assert!(
                output.lines().any(|l| l == line),
                "{group}: no group line: {output}"
            );
        }
        assert!(
            output.contains("RUN useradd -M -u 1001 -g alice -G wheel,docker"),
            "useradd missing: {output}"
        );
        assert!(
            output.contains("WARNING: Embedding password hashes"),
            "password warning missing"
        );
        assert!(output.contains("chpasswd -e"), "chpasswd missing");
        // The kept key goes in the staged tmpfiles file: the one COPY.
        let copies: Vec<&str> = output.lines().filter(|l| l.contains("COPY")).collect();
        assert_eq!(
            copies,
            ["COPY config/usr/lib/tmpfiles.d/inspectah-users.conf /usr/lib/tmpfiles.d/"],
            "{output}"
        );
        assert!(!output.contains("install -d"), "{output}");
        for line in KEYS_IN_IMAGE_COMMENT {
            assert!(output.lines().any(|l| l == line), "{line}: {output}");
        }
        assert!(!output.contains("# alice had"), "{output}");
        assert!(!output.contains(KEYS_COMMENT[0]), "{output}");

        let groupadd_pos = output.find("groupadd").unwrap();
        let useradd_pos = output.find("RUN useradd").unwrap();
        assert!(groupadd_pos < useradd_pos, "groupadd must precede useradd");
    }

    #[test]
    fn containerfile_useradd_creates_no_home_in_the_image() {
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            local_user_delivery: LocalUserDelivery::Image,
            users: vec![serde_json::json!({
                "name": "bob", "uid": 1001, "gid": 1001,
                "shell": "/bin/bash", "home": "/home/bob",
                "supplementary_groups": [],
                "primary_group": "bob",
                "group_gids": {"bob": 1001}
            })],
            groups: vec![serde_json::json!({"name": "bob", "gid": 1001, "source": "custom"})],
            ..Default::default()
        });
        let output = render_containerfile_users(&snap, &Default::default()).join("\n");
        assert!(
            output.contains("RUN useradd -M -u 1001 -g bob -s '/bin/bash' -d '/home/bob' bob"),
            "{output}"
        );
        assert!(
            output.contains(
                "COPY config/usr/lib/tmpfiles.d/inspectah-users.conf /usr/lib/tmpfiles.d/"
            ),
            "{output}"
        );
        assert!(!output.contains("printf"), "{output}");
        assert!(!output.contains("useradd -m"), "{output}");
    }

    #[test]
    fn tmpfiles_conf_holds_the_home_lines() {
        let bob = serde_json::json!({
            "name": "bob", "uid": 1002, "gid": 1002,
            "shell": "/bin/bash", "home": "/home/bob",
            "supplementary_groups": [],
            "primary_group": "bob",
            "group_gids": {"bob": 1002}
        });
        let groups = vec![
            test_group(),
            serde_json::json!({"name": "bob", "gid": 1002, "source": "custom"}),
        ];
        let mut snap = snap_with(vec![test_user(), bob], groups);
        let plan = ContainerfileUserPlan::from_snapshot(&snap, &Default::default());
        assert_eq!(
            plan.tmpfiles_conf().as_deref(),
            Some(
                "d /var/home/alice 0700 alice alice -\n\
                 d /var/home/alice/.ssh 0700 alice alice -\n\
                 f /var/home/alice/.ssh/authorized_keys 0600 alice alice - \
                 ssh-rsa AAAA... alice@host\\n\n\
                 d /var/home/bob 0700 bob bob -\n"
            )
        );

        // A home of `/` and no home at all have no rule to emit.
        let mut rooted = test_user();
        rooted["home"] = serde_json::json!("/");
        let mut homeless = test_user();
        homeless["name"] = serde_json::json!("carl");
        homeless["uid"] = serde_json::json!(1003);
        homeless.as_object_mut().expect("object").remove("home");
        let no_rules = snap_with(vec![rooted, homeless], vec![test_group()]);
        let plan = ContainerfileUserPlan::from_snapshot(&no_rules, &Default::default());
        assert!(plan.creates_user("alice") && plan.creates_user("carl"));
        assert_eq!(plan.tmpfiles_conf(), None);

        snap.users_groups
            .as_mut()
            .expect("users")
            .local_user_delivery = LocalUserDelivery::Provisioning;
        let plan = ContainerfileUserPlan::from_snapshot(&snap, &Default::default());
        assert_eq!(plan.tmpfiles_conf(), None);
    }

    #[test]
    fn containerfile_provisioning_produces_empty() {
        let mut snap = snap_with(vec![test_user()], vec![test_group()]);
        snap.users_groups
            .as_mut()
            .expect("users")
            .local_user_delivery = LocalUserDelivery::Provisioning;
        let lines = render_containerfile_users(&snap, &Default::default());
        assert!(lines.is_empty(), "provisioning should produce no output");
        let plan = ContainerfileUserPlan::from_snapshot(&snap, &Default::default());
        assert!(!plan.creates_user("alice"));
        assert_eq!(plan.guaranteed_gid("alice"), None);
    }

    #[test]
    fn containerfile_no_users_groups_produces_empty() {
        let snap = InspectionSnapshot::new();
        let lines = render_containerfile_users(&snap, &Default::default());
        assert!(lines.is_empty());
    }

    /// Under `Image` every local user the base lacks and no package
    /// creates is created, `include: false` or not, so each one's group
    /// is emitted.
    #[test]
    fn containerfile_image_emits_groups_for_every_user() {
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            local_user_delivery: LocalUserDelivery::Image,
            users: vec![
                serde_json::json!({
                    "name": "alice", "uid": 1000, "gid": 1000,
                    "shell": "/bin/bash", "home": "/home/alice",
                    "supplementary_groups": ["wheel"],
                    "primary_group": "alice",
                    "group_gids": {"alice": 1000, "wheel": 10}
                }),
                serde_json::json!({
                    "name": "bob", "uid": 1001, "gid": 1001,
                    "shell": "/bin/bash", "home": "/home/bob",
                    "include": false,
                    "supplementary_groups": [],
                    "primary_group": "bob",
                    "group_gids": {"bob": 1001}
                }),
            ],
            groups: vec![
                serde_json::json!({"name": "alice", "gid": 1000, "source": "custom"}),
                serde_json::json!({"name": "bob", "gid": 1001, "source": "custom"}),
            ],
            ..Default::default()
        });

        let output = render_containerfile_users(&snap, &Default::default()).join("\n");
        assert!(
            output.contains("groupadd -g 1000 alice"),
            "alice's group needed for useradd: {output}"
        );
        assert!(
            output.contains("groupadd -g 1001 bob"),
            "bob's group needed for useradd: {output}"
        );
        assert!(output.contains("RUN useradd -M -u 1001 -g bob"), "{output}");
    }

    /// Rows: (host home, whether the `/var` fragment has a rule for it,
    /// expected rule).
    /// One line per kind: `groupadd` with the host's gid, or without one
    /// where a fleet left none; the base's entry copied into `/etc/group`
    /// for a `-G`; nothing for a base group only a `-g` names.
    #[test]
    fn group_line_per_kind() {
        let group = |gid, line| PlannedGroup {
            name: AccountName::parse("app.svc").expect("a name"),
            gid,
            line,
        };
        let cases = [
            (
                1050,
                GroupLine::Create,
                vec!["RUN groupadd -g 1050 app.svc"],
            ),
            (0, GroupLine::Create, vec!["RUN groupadd app.svc"]),
            (
                1050,
                GroupLine::CopyFromBase,
                vec![
                    "RUN grep -q '^app\\.svc:' /etc/group \
                     || grep '^app\\.svc:' /usr/lib/group >> /etc/group",
                ],
            ),
            (1050, GroupLine::InBase, vec![]),
        ];
        for (gid, line, expected) in cases {
            assert_eq!(group_lines(&group(gid, line)), expected, "{gid} {line:?}");
        }
    }

    #[test]
    fn home_rules_by_path() {
        let tmpfiles = |p: &str| HomeRule::Tmpfiles(ExportPath::parse(p).unwrap());
        let cases = [
            ("/home/alice", tmpfiles("/var/home/alice")),
            ("/home/staff/bob", tmpfiles("/var/home/staff/bob")),
            ("/home/alice/", tmpfiles("/var/home/alice")),
            ("/var/home/vic", tmpfiles("/var/home/vic")),
            ("/var/lib/svc", HomeRule::NotCreated),
            ("/var/opt/app", HomeRule::NotCreated),
            ("/opt/app", HomeRule::NotCreated),
            ("/home", HomeRule::NotCreated),
            ("/", HomeRule::Exists),
        ];
        for (home, expected) in cases {
            let path = ExportPath::parse(home).unwrap();
            assert_eq!(home_rule(Some(&path)), expected, "{home}");
        }
        assert_eq!(home_rule(None), HomeRule::NotCreated);
    }

    /// The active (non-comment, non-blank) lines: what a build runs.
    fn active_lines(output: &str) -> Vec<&str> {
        output
            .lines()
            .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
            .collect()
    }

    /// Every field on the group, `useradd` and `chpasswd` lines comes
    /// from the snapshot. One hostile field per case: it may cost that
    /// user or password a FIXME, but it never adds a command, and the
    /// ordinary user beside it is still created.
    #[test]
    fn hostile_user_fields_add_no_command() {
        use serde_json::json;
        let cases = [
            (
                "home",
                json!("/home/mallory; id > /tmp/inspectah-user-injection #"),
            ),
            ("shell", json!("/bin/sh; id #")),
            ("shell", json!("/bin/sh\nRUN id")),
            ("supplementary_groups", json!(["wheel;id"])),
            ("supplementary_groups", json!(["-g0"])),
            ("password_hash", json!("$6$salt$hash'; id; echo '")),
            ("password_hash", json!("$6$salt$hash\nRUN id")),
            ("password_hash", json!("$6$salt$ha:sh")),
            ("name", json!("-omallory")),
            ("name", json!("mall*ry")),
            ("primary_group", json!("mal'; id; '")),
            ("primary_group", json!("-g0")),
            ("group_gids", json!({"mallory": 1002, "x; id": 7})),
        ];
        for (field, value) in cases {
            let mut user = test_user();
            user["name"] = json!("mallory");
            user["uid"] = json!(1002);
            user["gid"] = json!(1002);
            user["primary_group"] = json!("mallory");
            user["group_gids"] = json!({"mallory": 1002, "wheel": 10, "docker": 1010});
            user[field] = value.clone();
            let snap = snap_with(vec![user, test_user()], vec![test_group()]);
            let cf = render_containerfile_users(&snap, &Default::default()).join("\n");
            let active = active_lines(&cf);
            let what = format!("{field} = {value}");

            assert!(
                !active.iter().any(|l| l.contains("id >")
                    || l.contains("; id")
                    || l.contains("RUN id")
                    || l.contains("-g0")
                    || l.contains("-omallory")
                    || l.contains('*')),
                "{what}: a hostile field reached a command: {active:#?}"
            );
            assert!(
                active
                    .iter()
                    .any(|l| l.starts_with("RUN useradd -M -u 1001 -g alice -G wheel,docker")),
                "{what}: the ordinary user was not created: {active:#?}"
            );
            assert!(cf.contains("# FIXME:"), "{what}: no FIXME: {cf}");
        }
    }

    /// A key the tmpfiles argument cannot carry as one line: empty, or
    /// holding a control character or any line terminator, C1, U+2028
    /// and U+2029 included.
    #[test]
    fn tmpfiles_key_refusals() {
        let cases = [
            ("", KEY_IS_EMPTY),
            ("ssh-ed25519 AAAA\0test", KEY_HAS_LINE_BREAK),
            ("ssh-ed25519 AAAA\ttest", KEY_HAS_LINE_BREAK),
            ("ssh-ed25519 AAAA\rtest", KEY_HAS_LINE_BREAK),
            ("ssh-ed25519 AAAA\ntest", KEY_HAS_LINE_BREAK),
            ("ssh-ed25519 AAAA\u{85}test", KEY_HAS_LINE_BREAK),
            ("ssh-ed25519 AAAA\u{9b}test", KEY_HAS_LINE_BREAK),
            ("ssh-ed25519 AAAA\u{2028}test", KEY_HAS_LINE_BREAK),
            ("ssh-ed25519 AAAA\u{2029}test", KEY_HAS_LINE_BREAK),
        ];
        for (key, reason) in cases {
            assert_eq!(
                TmpfilesKey::new(key).map(|k| k.as_str().to_string()),
                Err(reason),
                "{key:?}"
            );
        }
    }

    /// tmpfiles unescapes C escapes and expands `%` specifiers in the
    /// argument, so `\` and `%` are doubled; quotes and spaces are not.
    #[test]
    fn tmpfiles_key_escapes_backslash_and_percent() {
        let cases = [
            ("ssh-ed25519 AAAA a%b", "ssh-ed25519 AAAA a%%b"),
            (
                r#"command="echo a\nb" ssh-ed25519 AAAA c"#,
                r#"command="echo a\\nb" ssh-ed25519 AAAA c"#,
            ),
            (
                r#"from="10.0.0.1",no-pty ssh-ed25519 AAAA two words"#,
                r#"from="10.0.0.1",no-pty ssh-ed25519 AAAA two words"#,
            ),
        ];
        for (key, argument) in cases {
            let planned = TmpfilesKey::new(key).expect("an accepted key");
            assert_eq!(planned.as_str(), argument, "{key:?}");
        }
    }

    /// The refine UI's catalog sentences for what the image holds are the
    /// audit report's notices, word for word.
    #[test]
    fn ui_credential_sentences_are_the_audit_notices() {
        for (key, notice) in [
            ("preserved_hashes_in_image", PRESERVED_HASH_NOTICE),
            ("kept_ssh_keys_in_image", KEPT_KEYS_NOTICE),
        ] {
            assert_eq!(
                inspectah_core::catalog::sentence(&serde_json::json!({ "kind": key })),
                notice,
                "{key}"
            );
        }
    }

    /// alice's home is created by tmpfiles and one of her two keys is
    /// accepted; bob's keys were kept, but the image does not create his
    /// home. Only alice's keys are in the image.
    #[test]
    fn keys_in_image_mixed_users() {
        use serde_json::json;
        let mut alice = test_user();
        alice["ssh_key_count"] = json!(2);
        alice["ssh_keys"] = json!([
            "ssh-ed25519 AAAA...test alice@laptop",
            "ssh-ed25519 AAAA...test\u{2028}x"
        ]);
        let bob = json!({
            "name": "bob", "uid": 1002, "gid": 1002,
            "shell": "/bin/bash", "home": "/opt/bob",
            "supplementary_groups": [],
            "primary_group": "bob",
            "group_gids": {"bob": 1002},
            "ssh_key_count": 1,
            "ssh_keys": ["ssh-ed25519 AAAA...test bob@host"]
        });
        let snap = snap_with(vec![alice, bob], vec![test_group()]);
        let plan = ContainerfileUserPlan::from_snapshot(&snap, &Default::default());
        assert!(plan.keys_in_image("alice"));
        assert!(!plan.keys_in_image("bob"));
        assert!(!plan.keys_in_image("carol"));
        assert_eq!(plan.users_with_keys_in_image(), 1);
    }
}
