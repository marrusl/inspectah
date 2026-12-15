//! Changes the host made to its system accounts, outside the local range
//! the users block creates: the Containerfile lines that apply them to
//! accounts the image already has, and the [`AccountChange`] list the
//! audit report words through the catalog.
//!
//! An account nothing in the image creates is declared by the ownership
//! plan ([`OwnershipPlan::hand_added`]) in `sysusers/`, with the host's
//! id, home, shell and subordinate ids. An account the base image holds
//! keeps the base's id; its shell, home and group memberships follow the
//! host's. An account a package in the image creates is the package's,
//! whether or not the base also holds it: it is not compared, and the
//! audit report says so. No system account's password
//! hash is recorded or written anywhere.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use inspectah_core::aggregate::notices::AccountNamespace;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::users::{AccountChange, AccountField, SystemUser, UserGroupSection};

use super::ownership::{AccountPlan, DeclaredValue, Namespace, OwnershipPlan, SnapshotScope};
use super::safety::{AccountName, ExportPath};
use super::users::{ContainerfileUserPlan, SubidFix, subid_fixes, subid_run_lines};

/// The comment above the `usermod` lines.
const EDITS_COMMENT: &str = "# The host changed these accounts, which the image already has.";
/// The comment above the declared accounts' subordinate id lines.
const SUBIDS_COMMENT: &str = "# Give these system accounts the host's subordinate ids.";

/// The one account the RHEL bases keep in `/etc/passwd`; every other
/// base account is in `/usr/lib/passwd` only, where `usermod` cannot
/// reach it until its line is copied into `/etc/passwd`.
const ETC_PASSWD_ACCOUNT: &str = "root";

/// The top-level directories a merged `/usr` makes links, each with the
/// directory it points to: a path through one names the same file as
/// the path under `/usr`, as on RHEL 9 and 10.
const USR_MERGED: [(&str, &str); 4] = [
    ("/bin", "/usr/bin"),
    ("/sbin", "/usr/sbin"),
    ("/lib", "/usr/lib"),
    ("/lib64", "/usr/lib64"),
];

/// `path` with a merged top-level directory spelled under `/usr` and no
/// trailing `/`, so `/sbin/nologin` and `/usr/sbin/nologin` compare
/// equal, as do `/run/sssd/` and `/run/sssd`.
fn usr_merged(path: &str) -> Cow<'_, str> {
    let trimmed = path.trim_end_matches('/');
    let path = if trimmed.is_empty() { path } else { trimmed };
    for (link, target) in USR_MERGED {
        if let Some(rest) = path.strip_prefix(link)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            return Cow::Owned(format!("{target}{rest}"));
        }
    }
    Cow::Borrowed(path)
}

/// A passwd field a line writes as a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginField {
    Shell,
    Home,
}

impl LoginField {
    /// The field, as the audit report names it.
    fn account_field(self) -> AccountField {
        match self {
            Self::Shell => AccountField::Shell,
            Self::Home => AccountField::Home,
        }
    }

    /// The field, as a FIXME names it.
    fn words(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::Home => "home directory",
        }
    }
}

/// One account the image has, and what its `usermod` line sets.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UserEdit {
    name: AccountName,
    /// Whether the line first copies the account's entry into
    /// `/etc/passwd`: a base account other than [`ETC_PASSWD_ACCOUNT`].
    copy_passwd: bool,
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
    /// The shells and homes no line may write, each a FIXME.
    refused: Vec<(AccountName, LoginField)>,
    /// The declared accounts' subordinate ids.
    subids: Vec<SubidFix>,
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
    /// The edits for `snap`: one host with base facts. A fleet gets one
    /// [`AccountChange::FleetAccountsNotCompared`] and carries no system
    /// account change; a host with no base facts gets one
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
            out.changes.push(AccountChange::FleetAccountsNotCompared);
            return out;
        }
        out.not_carried(ug);
        let declared = |ns: Namespace, name: &AccountName| {
            matches!(
                plan.accounts().get(&(ns, name.clone())),
                Some(AccountPlan::Declare { .. })
            )
        };
        // A carried file's owner is declared whether or not the base
        // facts were read.
        let declared_users: Vec<&SystemUser> = ug
            .system_users
            .iter()
            .filter(|u| declared(Namespace::User, &u.name))
            .collect();
        out.declared_users(snap, plan, &declared_users);
        let Some(base) = &snap.baseline else {
            if !ug.system_users.is_empty() || !ug.system_groups.is_empty() {
                out.changes.push(AccountChange::SystemAccountsNotCompared);
            }
            return out;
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
        // The accounts a package creates: the image takes the package's
        // values, which the scan does not know.
        for ((ns, name), account) in plan.package_accounts() {
            out.changes.push(if account.in_image {
                AccountChange::PackageAccountNotCompared {
                    namespace: namespace_of(*ns),
                    name: name.clone(),
                    id: account.id,
                    package: account.package.clone(),
                }
            } else {
                AccountChange::AccountCreatorNotInImage {
                    namespace: namespace_of(*ns),
                    name: name.clone(),
                    package: account.package.clone(),
                }
            });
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
            let packaged = plan
                .package_accounts()
                .contains_key(&(Namespace::User, user.name.clone()));
            if packaged || (!is_declared && base_login.is_none()) {
                // A package's account, the base's included, or one the
                // image does not get: each is listed above.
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
            let mut edit = UserEdit {
                name: user.name.clone(),
                copy_passwd: base_login.is_some() && user.name.as_str() != ETC_PASSWD_ACCOUNT,
                shell: None,
                home: None,
                groups: Vec::new(),
            };
            // A declared account's `u` line already has its shell and
            // home; one the plan refused is reported above.
            if let Some(login) = base_login {
                edit.shell = out.field(user, LoginField::Shell, &login.shell, &user.shell);
                edit.home = out.field(user, LoginField::Home, &login.home, &user.home);
            }
            out.memberships(user, &mut edit, &members, &gids, base, &in_image);
            if edit.shell.is_some() || edit.home.is_some() || !edit.groups.is_empty() {
                out.edits.push(edit);
            }
        }

        for group in &ug.system_groups {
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
        }
        out
    }

    /// What the declared users need no base facts for: a FIXME and an
    /// audit entry for each shell or home their `u` lines could not
    /// take, and the host's subordinate ids, given the way a local user
    /// the Containerfile creates gets them. An account the base also
    /// holds is compared with the base's instead.
    fn declared_users(
        &mut self,
        snap: &InspectionSnapshot,
        plan: &OwnershipPlan,
        users: &[&SystemUser],
    ) {
        let in_base = |name: &AccountName| {
            snap.baseline
                .as_ref()
                .is_some_and(|base| base.accounts.logins.contains_key(name))
        };
        for user in users {
            let Some(declared) = plan.declared_user(&user.name) else {
                continue;
            };
            if in_base(&user.name) {
                continue;
            }
            for (field, value) in [
                (LoginField::Shell, &declared.shell),
                (LoginField::Home, &declared.home),
            ] {
                if *value == DeclaredValue::Refused {
                    self.refuse(&user.name, field);
                }
            }
        }
        let names: Vec<AccountName> = users.iter().map(|u| u.name.clone()).collect();
        let (subids, refused) = subid_fixes(snap, &names);
        for fix in &subids {
            self.changes.push(AccountChange::SubidsInImage {
                name: fix.name.clone(),
            });
        }
        for name in refused {
            self.changes.push(AccountChange::ValueRefused {
                name,
                field: AccountField::SubordinateIds,
            });
        }
        self.subids = subids;
    }

    /// What no route carries for any system account, base or not: a
    /// password, a group password, a system group's administrators, and
    /// a group member list `/etc/gshadow` holds apart from `/etc/group`.
    fn not_carried(&mut self, ug: &UserGroupSection) {
        for user in ug.system_users.iter().filter(|u| u.password_set) {
            self.changes.push(AccountChange::PasswordNotCarried {
                name: user.name.clone(),
            });
        }
        let listed = |list: &[String]| list.iter().cloned().collect::<BTreeSet<String>>();
        for group in &ug.system_groups {
            if group.password_set {
                self.changes.push(AccountChange::GroupPasswordNotCarried {
                    group: group.name.clone(),
                });
            }
            if !group.administrators.is_empty() {
                self.changes.push(AccountChange::AdministratorsNotCarried {
                    group: group.name.clone(),
                });
            }
            if let Some(gshadow) = &group.gshadow_members
                && listed(gshadow) != listed(&group.members)
            {
                self.changes.push(AccountChange::GshadowMembersNotCarried {
                    group: group.name.clone(),
                });
            }
        }
    }

    /// A shell or home no line may write: its audit entry and its FIXME.
    fn refuse(&mut self, name: &AccountName, field: LoginField) {
        self.changes.push(AccountChange::ValueRefused {
            name: name.clone(),
            field: field.account_field(),
        });
        self.refused.push((name.clone(), field));
    }

    /// The host's value of one field when it differs from the base's,
    /// once a merged `/usr` is allowed for, and a line may write it, with
    /// its audit entry.
    fn field(
        &mut self,
        user: &SystemUser,
        field: LoginField,
        base: &str,
        host: &str,
    ) -> Option<ExportPath> {
        if usr_merged(base) == usr_merged(host) {
            return None;
        }
        let Ok(path) = ExportPath::parse(host) else {
            self.refuse(&user.name, field);
            return None;
        };
        self.changes.push(match field {
            LoginField::Home => AccountChange::HomeCarried {
                name: user.name.clone(),
                home: host.to_string(),
            },
            LoginField::Shell => AccountChange::ShellCarried {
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

    /// The Containerfile lines: a FIXME for each value no line may write;
    /// each base group an edit names copied into `/etc/group`, then one
    /// `usermod` per account, after copying a base account's entry into
    /// `/etc/passwd`; then the declared accounts' subordinate ids. Empty
    /// when the host changed nothing the image can take.
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .refused
            .iter()
            .map(|(name, field)| refused_fixme(name, *field))
            .collect();
        if !self.edits.is_empty() {
            lines.push(EDITS_COMMENT.to_string());
        }
        for group in &self.copied_groups {
            lines.push(copy_line("group", group));
        }
        for edit in &self.edits {
            if edit.copy_passwd {
                lines.push(copy_line("passwd", &edit.name));
            }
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
        if !self.subids.is_empty() {
            lines.push(SUBIDS_COMMENT.to_string());
            lines.extend(subid_run_lines(&self.subids));
        }
        lines
    }
}

/// The line that copies `name`'s entry of the `database` (`passwd` or
/// `group`) into its `/etc` file when only `/usr/lib` holds it.
fn copy_line(database: &str, name: &AccountName) -> String {
    let name = name.as_str();
    // `.` is the only regular-expression character `AccountName` admits.
    let pattern = format!("'^{}:'", name.replace('.', "\\."));
    format!("RUN grep -q {pattern} /etc/{database} || getent {database} {name} >> /etc/{database}")
}

/// The FIXME for a shell or home no line may write.
fn refused_fixme(name: &AccountName, field: LoginField) -> String {
    format!(
        "# FIXME: {} of {} not carried: the host's value is not a plain path",
        field.words(),
        name.as_str()
    )
}

/// Every account change of `snap` the audit report lists, carried or
/// not: the system accounts' first, then the local users' subordinate
/// ids and the local groups' administrators and passwords, then each
/// account with subordinate ids the export does not create. `uploads`
/// are the uploads the export proved.
pub fn account_changes(
    snap: &InspectionSnapshot,
    uploads: &inspectah_core::types::verified_upload::VerifiedUploads,
) -> Vec<AccountChange> {
    let users_block = ContainerfileUserPlan::from_snapshot(snap, uploads);
    let plan = OwnershipPlan::from_snapshot(snap, uploads);
    let mut changes = SystemAccountEdits::from_snapshot(snap, &plan, &users_block).changes;
    changes.extend(super::users::local_account_changes(snap, &users_block));
    let not_carried = subids_not_carried(snap, &changes);
    changes.extend(not_carried);
    changes
}

/// A [`AccountChange::SubidsNotCarried`] for each name the host's
/// `/etc/subuid` or `/etc/subgid` lists that `changes` neither carries
/// nor refuses: an account the base or a package creates, one the export
/// does not create, or a name no account has. A fleet's are not
/// compared.
fn subids_not_carried(snap: &InspectionSnapshot, changes: &[AccountChange]) -> Vec<AccountChange> {
    let Some(ug) = &snap.users_groups else {
        return Vec::new();
    };
    if SnapshotScope::of(snap) == SnapshotScope::Fleet {
        return Vec::new();
    }
    let handled: BTreeSet<&str> = changes
        .iter()
        .filter_map(|change| match change {
            AccountChange::SubidsInImage { name }
            | AccountChange::SubidsAtProvisioning { name }
            | AccountChange::ValueRefused {
                name,
                field: AccountField::SubordinateIds,
            } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    let mut listed = BTreeSet::new();
    ug.subuid_entries
        .iter()
        .chain(&ug.subgid_entries)
        .filter_map(|line| line.split(':').next())
        .filter(|name| !name.is_empty() && !handled.contains(name) && listed.insert(*name))
        .map(|name| AccountChange::SubidsNotCarried {
            name: name.to_string(),
        })
        .collect()
}
