//! Changes the host made to its system accounts, outside the local range
//! the users block creates: the Containerfile lines that apply them to
//! accounts the image already has, and the [`AccountChange`] list the
//! audit report words through the catalog.
//!
//! An account nothing in the image creates is declared by the ownership
//! plan ([`OwnershipPlan::hand_added`]) in `sysusers/`, with the host's
//! id, home and shell. An account the base image holds keeps the base's
//! id; its shell, home and group memberships follow the host's. An
//! account a package creates is the package's, and is not compared. No
//! system account's password hash is recorded or written anywhere.

use std::collections::{BTreeMap, BTreeSet};

use inspectah_core::aggregate::notices::AccountNamespace;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::users::{AccountChange, AccountField, SystemUser, UserGroupSection};

use super::ownership::{AccountPlan, Namespace, OwnershipPlan, SnapshotScope};
use super::safety::{AccountName, ExportPath};
use super::users::ContainerfileUserPlan;

/// The comment above the lines.
const EDITS_COMMENT: &str = "# The host changed these accounts, which the image already has.";

/// One account the image has, and what its `usermod` line sets.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UserEdit {
    name: AccountName,
    shell: Option<ExportPath>,
    home: Option<ExportPath>,
    groups: Vec<AccountName>,
}

/// The Containerfile lines and the audit list for one render.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SystemAccountEdits {
    edits: Vec<UserEdit>,
    /// Base groups an edit adds a member to: each is copied into
    /// `/etc/group` first, since the base may keep it in `/usr/lib/group`
    /// only, where `usermod -G` cannot reach it.
    copied_groups: BTreeSet<AccountName>,
    pub(crate) changes: Vec<AccountChange>,
}

fn namespace_of(ns: Namespace) -> AccountNamespace {
    match ns {
        Namespace::User => AccountNamespace::User,
        Namespace::Group => AccountNamespace::Group,
    }
}

/// Every group of the host that lists a member, by group name: the system
/// groups and the users section's local groups.
fn host_members(ug: &UserGroupSection) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for g in &ug.system_groups {
        out.insert(
            g.name.as_str().to_string(),
            g.members.iter().cloned().collect(),
        );
    }
    for g in &ug.groups {
        let Some(name) = g.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let members = g
            .get("members")
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|m| m.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.insert(name.to_string(), members);
    }
    out
}

/// The gid of each host group, by name, to leave out a user's primary
/// group: it is no supplementary membership.
fn host_gids(ug: &UserGroupSection) -> BTreeMap<String, u32> {
    let mut out: BTreeMap<String, u32> = ug
        .system_groups
        .iter()
        .map(|g| (g.name.as_str().to_string(), g.gid))
        .collect();
    for g in &ug.groups {
        if let (Some(name), Some(gid)) = (
            g.get("name").and_then(|v| v.as_str()),
            g.get("gid").and_then(|v| v.as_u64()),
        ) && let Ok(gid) = u32::try_from(gid)
        {
            out.insert(name.to_string(), gid);
        }
    }
    out
}

impl SystemAccountEdits {
    /// The edits for `snap`: one host with base facts. A fleet carries no
    /// system account change; a host with no base facts gets one
    /// [`AccountChange::SystemAccountsNotCompared`].
    pub(crate) fn from_snapshot(
        snap: &InspectionSnapshot,
        plan: &OwnershipPlan,
        users_block: &ContainerfileUserPlan,
    ) -> Self {
        let mut out = Self::default();
        let Some(ug) = &snap.users_groups else {
            return out;
        };
        if SnapshotScope::of(snap) == SnapshotScope::Fleet {
            return out;
        }
        let Some(base) = &snap.baseline else {
            if !ug.system_users.is_empty() || !ug.system_groups.is_empty() {
                out.changes.push(AccountChange::SystemAccountsNotCompared);
            }
            return out;
        };
        let declared = |ns: Namespace, name: &AccountName| {
            matches!(
                plan.accounts().get(&(ns, name.clone())),
                Some(AccountPlan::Declare { .. })
            )
        };

        // The accounts `sysusers/` declares only because the host has them.
        for ((ns, name), account) in plan.accounts() {
            if let AccountPlan::Declare { id: Some(id), .. } = account
                && plan.hand_added(*ns, name)
            {
                out.changes.push(AccountChange::AccountDeclared {
                    namespace: namespace_of(*ns),
                    name: name.clone(),
                    id: *id,
                });
            }
        }
        for name in plan.undeclared() {
            out.changes
                .push(AccountChange::UserNotDeclared { name: name.clone() });
        }

        // A group the image has when the Containerfile's users section
        // runs, and whether it must be copied into `/etc/group` first.
        let in_image = |group: &AccountName| -> Option<bool> {
            if base.accounts.groups.contains_key(group) {
                return Some(true);
            }
            let planned = matches!(
                plan.accounts().get(&(Namespace::Group, group.clone())),
                Some(
                    AccountPlan::Declare { .. }
                        | AccountPlan::PackageCreates { .. }
                        | AccountPlan::InBase
                )
            );
            (planned || users_block.creates_group(group.as_str())).then_some(false)
        };
        let members = host_members(ug);
        let gids = host_gids(ug);

        for user in &ug.system_users {
            let is_declared = declared(Namespace::User, &user.name);
            let base_login = base.accounts.logins.get(&user.name);
            if !is_declared && base_login.is_none() {
                // A package's account, or one the image does not get.
                continue;
            }
            if let Some(base_uid) = base.accounts.users.get(&user.name)
                && *base_uid != user.uid
            {
                out.changes.push(AccountChange::IdNotCarried {
                    namespace: AccountNamespace::User,
                    name: user.name.clone(),
                    host_id: user.uid,
                    image_id: *base_uid,
                });
            }
            if user.password_set {
                out.changes.push(AccountChange::PasswordNotCarried {
                    name: user.name.clone(),
                });
            }
            let mut edit = UserEdit {
                name: user.name.clone(),
                shell: None,
                home: None,
                groups: Vec::new(),
            };
            // A declared account's `u` line already has its shell and home.
            if let Some(login) = base_login {
                edit.shell = out.field(user, AccountField::Shell, &login.shell, &user.shell);
                edit.home = out.field(user, AccountField::Home, &login.home, &user.home);
            }
            out.memberships(user, &mut edit, &members, &gids, base, &in_image);
            if edit.shell.is_some() || edit.home.is_some() || !edit.groups.is_empty() {
                out.edits.push(edit);
            }
        }

        for group in &ug.system_groups {
            if !declared(Namespace::Group, &group.name)
                && !base.accounts.groups.contains_key(&group.name)
            {
                continue;
            }
            if let Some(base_gid) = base.accounts.groups.get(&group.name)
                && *base_gid != group.gid
            {
                out.changes.push(AccountChange::IdNotCarried {
                    namespace: AccountNamespace::Group,
                    name: group.name.clone(),
                    host_id: group.gid,
                    image_id: *base_gid,
                });
            }
            if group.password_set {
                out.changes.push(AccountChange::GroupPasswordNotCarried {
                    group: group.name.clone(),
                });
            }
            if !group.administrators.is_empty() {
                out.changes.push(AccountChange::AdministratorsNotCarried {
                    group: group.name.clone(),
                });
            }
        }
        out
    }

    /// The host's value of one field when it differs from the base's and
    /// a line may write it, with its audit entry.
    fn field(
        &mut self,
        user: &SystemUser,
        field: AccountField,
        base: &str,
        host: &str,
    ) -> Option<ExportPath> {
        if base == host {
            return None;
        }
        let Ok(path) = ExportPath::parse(host) else {
            self.changes.push(AccountChange::ValueRefused {
                name: user.name.clone(),
                field,
            });
            return None;
        };
        self.changes.push(match field {
            AccountField::Home => AccountChange::HomeCarried {
                name: user.name.clone(),
                home: host.to_string(),
            },
            _ => AccountChange::ShellCarried {
                name: user.name.clone(),
                shell: host.to_string(),
            },
        });
        Some(path)
    }

    /// The groups the host adds `user` to beyond the base's, each carried
    /// when the image has the group, and each base membership the host
    /// dropped, reported.
    fn memberships(
        &mut self,
        user: &SystemUser,
        edit: &mut UserEdit,
        members: &BTreeMap<String, BTreeSet<String>>,
        gids: &BTreeMap<String, u32>,
        base: &inspectah_core::baseline::BaselineData,
        in_image: &impl Fn(&AccountName) -> Option<bool>,
    ) {
        let name = user.name.as_str();
        let primary = |group: &str| gids.get(group) == Some(&user.gid);
        let base_groups: BTreeSet<&str> = base
            .accounts
            .members
            .iter()
            .filter(|(_, list)| list.iter().any(|m| m == name))
            .map(|(g, _)| g.as_str())
            .collect();
        for (group, list) in members {
            if !list.contains(name) || primary(group) || base_groups.contains(group.as_str()) {
                continue;
            }
            match AccountName::parse(group).ok().and_then(|g| {
                let copy = in_image(&g)?;
                Some((g, copy))
            }) {
                Some((g, copy)) => {
                    if copy {
                        self.copied_groups.insert(g.clone());
                    }
                    edit.groups.push(g);
                }
                None => self.changes.push(AccountChange::MembershipNotCarried {
                    name: user.name.clone(),
                    group: group.clone(),
                }),
            }
        }
        if !edit.groups.is_empty() {
            self.changes.push(AccountChange::GroupsCarried {
                name: user.name.clone(),
                groups: edit.groups.iter().map(|g| g.as_str().to_string()).collect(),
            });
        }
        for group in base_groups {
            let dropped = members.get(group).is_some_and(|list| !list.contains(name));
            if dropped {
                self.changes
                    .push(AccountChange::MembershipRemovalNotCarried {
                        name: user.name.clone(),
                        group: group.to_string(),
                    });
            }
        }
    }

    /// The Containerfile lines: each base group an edit names copied into
    /// `/etc/group`, then one `usermod` per account. Empty when the host
    /// changed nothing the image can take.
    pub(crate) fn lines(&self) -> Vec<String> {
        if self.edits.is_empty() {
            return Vec::new();
        }
        let mut lines = vec![EDITS_COMMENT.to_string()];
        for group in &self.copied_groups {
            let name = group.as_str();
            // `.` is the only regular-expression character `AccountName`
            // admits.
            let pattern = format!("'^{}:'", name.replace('.', "\\."));
            lines.push(format!(
                "RUN grep -q {pattern} /etc/group || getent group {name} >> /etc/group"
            ));
        }
        for edit in &self.edits {
            let mut cmd = "RUN usermod".to_string();
            if let Some(shell) = &edit.shell {
                cmd.push_str(&format!(" -s '{}'", shell.as_str()));
            }
            if let Some(home) = &edit.home {
                cmd.push_str(&format!(" -d '{}'", home.as_str()));
            }
            if !edit.groups.is_empty() {
                let groups: Vec<&str> = edit.groups.iter().map(AccountName::as_str).collect();
                cmd.push_str(&format!(" -a -G {}", groups.join(",")));
            }
            cmd.push_str(&format!(" {}", edit.name.as_str()));
            lines.push(cmd);
        }
        lines
    }
}

/// Every account change of `snap` the audit report lists, carried or
/// not: the system accounts' first, then the local users' subordinate
/// ids and the local groups' administrators and passwords. `uploads` are
/// the uploads the export proved.
pub fn account_changes(
    snap: &InspectionSnapshot,
    uploads: &inspectah_core::types::verified_upload::VerifiedUploads,
) -> Vec<AccountChange> {
    let users_block = ContainerfileUserPlan::from_snapshot(snap, uploads);
    let plan = OwnershipPlan::from_snapshot(snap, uploads);
    let mut changes = SystemAccountEdits::from_snapshot(snap, &plan, &users_block).changes;
    changes.extend(super::users::local_account_changes(snap, &users_block));
    changes
}
