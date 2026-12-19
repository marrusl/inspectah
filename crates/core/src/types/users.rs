use super::account_name::AccountName;
use super::finding::Disposition;
use crate::aggregate::notices::AccountNamespace;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Where the export creates the host's local users. The kickstart and
/// blueprint always carry every local user; this picks whether the
/// Containerfile also creates them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalUserDelivery {
    /// Kickstart and blueprint only. The production path.
    #[default]
    Provisioning,
    /// Also `useradd` in the Containerfile for every local user the base
    /// image does not already hold and no package in the image creates.
    /// For testing; not recommended for production.
    Image,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum UserPasswordChoice {
    #[default]
    None,
    Preserve,
    New,
}

/// Typed representation of a user decision as surfaced in `ViewResponse`.
///
/// Deserialised from the `serde_json::Value` objects in
/// `UserGroupSection.users`; serialises to the same JSON shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserGroupDecision {
    pub name: String,
    pub uid: u64,
    pub gid: u64,
    pub shell: String,
    pub home: String,
    #[serde(default)]
    pub disposition: Disposition,
    pub classification: String,
    pub password_choice: UserPasswordChoice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_sudo: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_subuid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_key_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_keys: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classification_rationale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplementary_groups: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_status: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UserGroupSection {
    /// Whether the Containerfile also creates the local users. The scan
    /// writes `provisioning`; only refine changes it, for the section.
    #[serde(default)]
    pub local_user_delivery: LocalUserDelivery,
    #[serde(default)]
    pub users: Vec<serde_json::Value>,
    #[serde(default)]
    pub groups: Vec<serde_json::Value>,
    #[serde(default)]
    pub sudoers_rules: Vec<String>,
    #[serde(default)]
    pub ssh_authorized_keys_refs: Vec<serde_json::Value>,
    #[serde(default)]
    pub passwd_entries: Vec<String>,
    #[serde(default)]
    pub shadow_entries: Vec<String>,
    #[serde(default)]
    pub group_entries: Vec<String>,
    #[serde(default)]
    pub gshadow_entries: Vec<String>,
    #[serde(default)]
    pub subuid_entries: Vec<String>,
    #[serde(default)]
    pub subgid_entries: Vec<String>,
    /// Every user of the host's `/etc/passwd` outside the local range
    /// (uid 1000 to 59999), `root` included, in file order. Required: a
    /// snapshot without it was taken before system accounts were read.
    pub system_users: Vec<SystemUser>,
    /// Every group of the host's `/etc/group` outside the local range
    /// (gid 1000 to 59999), in file order.
    pub system_groups: Vec<SystemGroup>,
    /// Fleet aggregate only: each local user, by name, whose hosts
    /// disagree on a [`UserField`], with the fields they disagree on. The
    /// merged entry holds that field's conservative value, and the fleet
    /// notices name each one. Empty on a single host.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fleet_fields_differ: BTreeMap<String, BTreeSet<UserField>>,
}

/// A part of a local user entry that a fleet merge compares across the
/// hosts that have the user. When the hosts disagree, the merged entry
/// takes the value that grants least (`aggregate::merge`), not the first
/// host's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserField {
    /// `password_status`, `password_hash` and `password_choice`. Merged:
    /// no hash and the choice `none`.
    Password,
    /// `shell`, and the `classification` read from it. Merged:
    /// `/usr/sbin/nologin`, `non-interactive`.
    Shell,
    /// `home`. Merged: `/home/<name>`.
    Home,
    /// `has_sudo`. Merged: `false`.
    Sudo,
    /// `ssh_key_count`, and the keys kept with `--preserve ssh-keys`.
    /// Merged: no keys, a count of 0.
    SshKeys,
}

impl UserField {
    /// Every field, in the order the merge compares them.
    pub const ALL: [UserField; 5] = [
        UserField::Password,
        UserField::Shell,
        UserField::Home,
        UserField::Sudo,
        UserField::SshKeys,
    ];

    /// The user entry's keys this field compares, as one value.
    pub fn keys(self) -> &'static [&'static str] {
        match self {
            UserField::Password => &["password_status", "password_hash", "password_choice"],
            UserField::Shell => &["shell", "classification"],
            UserField::Home => &["home"],
            UserField::Sudo => &["has_sudo"],
            UserField::SshKeys => &["ssh_key_count", "ssh_keys"],
        }
    }
}

/// A host user outside the local range, as the host's `/etc/passwd` and
/// `/etc/shadow` hold it. A name `AccountName` refuses is not recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemUser {
    pub name: AccountName,
    pub uid: u32,
    /// The primary gid.
    pub gid: u32,
    /// As the host has it; proved before any line writes it.
    pub shell: String,
    /// As the host has it; proved before any line writes it.
    pub home: String,
    /// Whether `/etc/shadow` holds a crypt hash for the user. The hash
    /// itself is never recorded for a system account.
    pub password_set: bool,
    /// The `/usr/lib/sysusers.d` file that declares the user, by file
    /// name, when one does: the account is then a package's. `None` on
    /// a snapshot scanned before this was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_by: Option<String>,
}

/// A host group outside the local range, as the host's `/etc/group` and
/// `/etc/gshadow` hold it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemGroup {
    pub name: AccountName,
    pub gid: u32,
    /// The member list of `/etc/group`, as the host has it.
    pub members: Vec<String>,
    /// The administrator list of `/etc/gshadow`, as the host has it.
    pub administrators: Vec<String>,
    /// The member list of `/etc/gshadow`, as the host has it, or `None`
    /// when `/etc/gshadow` has no line for the group or was not read.
    pub gshadow_members: Option<Vec<String>>,
    /// Whether `/etc/gshadow` holds a crypt hash for the group. The hash
    /// itself is never recorded.
    pub password_set: bool,
}

/// What the export does with one host change to an account outside what
/// the users block creates: a system account, or a local user's
/// subordinate ids and a local group's administrators. Computed at
/// render, never stored; the audit report words each through the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccountChange {
    /// No base image or package creates the account, so `sysusers/`
    /// declares it at the host's id.
    AccountDeclared {
        namespace: AccountNamespace,
        name: AccountName,
        id: u32,
    },
    /// The Containerfile sets the shell of an account the image has.
    ShellCarried { name: AccountName, shell: String },
    /// The Containerfile sets the home of an account the image has.
    HomeCarried { name: AccountName, home: String },
    /// The Containerfile adds an account the image has to groups.
    GroupsCarried {
        name: AccountName,
        groups: Vec<String>,
    },
    /// The Containerfile gives an account it declares the host's
    /// subordinate ids.
    SubidsInImage { name: AccountName },
    /// The kickstart fragment sets a local group's administrators; the
    /// blueprint cannot.
    AdministratorsAtProvisioning {
        group: AccountName,
        administrators: Vec<String>,
    },
    /// The Containerfile sets a local group's administrators.
    AdministratorsInImage {
        group: AccountName,
        administrators: Vec<String>,
    },
    /// The host gives an account the base image has another id.
    IdNotCarried {
        namespace: AccountNamespace,
        name: AccountName,
        host_id: u32,
        image_id: u32,
    },
    /// A system account has a password on the host.
    PasswordNotCarried { name: AccountName },
    /// A group has a password in `/etc/gshadow` on the host.
    GroupPasswordNotCarried { group: AccountName },
    /// A system group has administrators in `/etc/gshadow` on the host.
    AdministratorsNotCarried { group: AccountName },
    /// The base image lists the account in a group the host does not.
    MembershipRemovalNotCarried { name: AccountName, group: String },
    /// The host lists the account in a group the image does not have
    /// when the Containerfile runs.
    MembershipNotCarried { name: AccountName, group: String },
    /// A value no build line may hold: a shell or home that is not a
    /// plain path, an administrator that is not an account name, or a
    /// subordinate id range that is malformed, empty or past the last id.
    ValueRefused {
        name: AccountName,
        field: AccountField,
    },
    /// A system user nothing in the image creates whose primary group
    /// cannot be created before it, so the image does not have it.
    UserNotDeclared { name: AccountName },
    /// A package in the image creates the account, so the image takes the
    /// package's id and settings: the host's (`id` and the rest) are not
    /// compared or carried.
    PackageAccountNotCompared {
        namespace: AccountNamespace,
        name: AccountName,
        id: u32,
        package: String,
    },
    /// The package that creates the account on the host does not reach
    /// the image, so the image does not have the account.
    AccountCreatorNotInImage {
        namespace: AccountNamespace,
        name: AccountName,
        package: String,
    },
    /// The group's member list in `/etc/gshadow` differs from the one in
    /// `/etc/group`: only the `/etc/group` list is carried.
    GshadowMembersNotCarried { group: AccountName },
    /// The host gives the account subordinate id ranges, and the export
    /// does not carry them: a local user it creates gets the ranges
    /// `useradd` assigns.
    SubidsNotCarried { name: String },
    /// A fleet: system accounts, subordinate ids and group administrators
    /// are not compared across hosts, so no change to them is carried.
    FleetAccountsNotCompared,
}

/// The account field an [`AccountChange::ValueRefused`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountField {
    Shell,
    Home,
    Administrators,
    /// The `/etc/subuid` and `/etc/subgid` ranges.
    SubordinateIds,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Disposition;

    #[test]
    fn local_user_delivery_wire_form() {
        for (delivery, wire) in [
            (LocalUserDelivery::Provisioning, "\"provisioning\""),
            (LocalUserDelivery::Image, "\"image\""),
        ] {
            assert_eq!(serde_json::to_string(&delivery).unwrap(), wire);
            assert_eq!(
                serde_json::from_str::<LocalUserDelivery>(wire).unwrap(),
                delivery
            );
        }
    }

    #[test]
    fn local_user_delivery_defaults_to_provisioning_when_absent() {
        let section: UserGroupSection =
            serde_json::from_str(r#"{"system_users": [], "system_groups": []}"#).unwrap();
        assert_eq!(section.local_user_delivery, LocalUserDelivery::Provisioning);
    }

    #[test]
    fn system_accounts_are_required() {
        let missing = serde_json::from_str::<UserGroupSection>("{}").unwrap_err();
        assert!(missing.to_string().contains("system_users"), "{missing}");
    }

    #[test]
    fn user_password_choice_roundtrip() {
        let none: UserPasswordChoice = serde_json::from_str("\"none\"").unwrap();
        assert_eq!(none, UserPasswordChoice::None);
        let preserve: UserPasswordChoice = serde_json::from_str("\"preserve\"").unwrap();
        assert_eq!(preserve, UserPasswordChoice::Preserve);
        let new: UserPasswordChoice = serde_json::from_str("\"new\"").unwrap();
        assert_eq!(new, UserPasswordChoice::New);
    }

    #[test]
    fn user_decision_enum_defaults() {
        assert_eq!(UserPasswordChoice::default(), UserPasswordChoice::None);
    }

    #[test]
    fn test_usergroup_section_roundtrip() {
        let section = UserGroupSection {
            local_user_delivery: LocalUserDelivery::Image,
            users: vec![serde_json::json!({
                "name": "testuser",
                "uid": 1000,
                "gid": 1000
            })],
            groups: vec![serde_json::json!({
                "name": "testgroup",
                "gid": 1000
            })],
            sudoers_rules: vec!["testuser ALL=(ALL) NOPASSWD:ALL".to_string()],
            ssh_authorized_keys_refs: vec![],
            passwd_entries: vec!["testuser:x:1000:1000::/home/testuser:/bin/bash".to_string()],
            shadow_entries: vec![],
            group_entries: vec!["testgroup:x:1000:".to_string()],
            gshadow_entries: vec![],
            subuid_entries: vec![],
            subgid_entries: vec![],
            system_users: vec![SystemUser {
                name: AccountName::parse("root").unwrap(),
                uid: 0,
                gid: 0,
                shell: "/bin/zsh".to_string(),
                home: "/root".to_string(),
                password_set: true,
                declared_by: None,
            }],
            system_groups: vec![SystemGroup {
                name: AccountName::parse("wheel").unwrap(),
                gid: 10,
                members: vec!["testuser".to_string()],
                administrators: vec![],
                gshadow_members: Some(vec!["testuser".to_string()]),
                password_set: false,
            }],
            fleet_fields_differ: BTreeMap::from([(
                "testuser".to_string(),
                BTreeSet::from([UserField::Password, UserField::SshKeys]),
            )]),
        };

        let json = serde_json::to_string(&section).unwrap();
        assert!(
            json.contains(r#""fleet_fields_differ":{"testuser":["password","ssh_keys"]}"#),
            "{json}"
        );
        let parsed: UserGroupSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    #[test]
    fn user_group_decision_roundtrip_full() {
        let decision = UserGroupDecision {
            name: "alice".to_string(),
            uid: 1000,
            gid: 1000,
            shell: "/bin/bash".to_string(),
            home: "/home/alice".to_string(),
            disposition: Disposition::included(),
            classification: "interactive".to_string(),
            password_choice: UserPasswordChoice::Preserve,
            password_hash: Some("$6$rounds=...".to_string()),
            has_sudo: Some(true),
            has_subuid: Some(false),
            ssh_key_count: Some(2),
            ssh_keys: Some(vec!["ssh-ed25519 AAAA...".to_string()]),
            classification_rationale: Some("interactive shell".to_string()),
            supplementary_groups: Some(vec!["wheel".to_string(), "docker".to_string()]),
            password_status: Some("password_set".to_string()),
        };

        let json = serde_json::to_string(&decision).unwrap();
        let parsed: UserGroupDecision = serde_json::from_str(&json).unwrap();
        assert_eq!(decision, parsed);
    }

    #[test]
    fn user_group_decision_from_collector_json() {
        // Simulates the JSON shape produced by the collector.
        let val = serde_json::json!({
            "name": "bob",
            "uid": 1001,
            "gid": 1001,
            "shell": "/sbin/nologin",
            "home": "/home/bob",
            "disposition": {"kind": "decided", "include": true, "edited": false},
            "classification": "non-interactive",
            "password_choice": "none"
        });

        let decision: UserGroupDecision = serde_json::from_value(val).unwrap();
        assert_eq!(decision.name, "bob");
        assert_eq!(decision.password_choice, UserPasswordChoice::None);
        assert!(decision.has_sudo.is_none());
        assert!(decision.supplementary_groups.is_none());
    }

    #[test]
    fn user_group_decision_include_defaults_true() {
        // When `include` is missing from JSON, it should default to true.
        let val = serde_json::json!({
            "name": "charlie",
            "uid": 1002,
            "gid": 1002,
            "shell": "/bin/bash",
            "home": "/home/charlie",
            "classification": "interactive",
            "password_choice": "none"
        });

        let decision: UserGroupDecision = serde_json::from_value(val).unwrap();
        assert!(decision.disposition.is_included());
    }
}
