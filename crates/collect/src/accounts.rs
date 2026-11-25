//! Builds the scan's [`HostAccounts`] index: the NSS enumerations, the
//! names in the host's own account files, and the accounts
//! `/usr/lib/sysusers.d` declares. Run once per scan, before any
//! inspector; the index answers what enumeration leaves out on demand.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use inspectah_core::accounts::{
    AccountFacts, GroupEntry, HostAccounts, NssEntry, NssFailure, PasswdEntry, run_getent,
};
use inspectah_core::traits::executor::Executor;
use inspectah_core::types::ownership::{
    SysusersDeclaration, SysusersFile, SysusersFileName, SysusersId,
};

/// Files whose user names are local accounts.
const LOCAL_PASSWD_FILES: [&str; 2] = ["/etc/passwd", "/usr/lib/passwd"];
/// Files whose group names are local groups.
const LOCAL_GROUP_FILES: [&str; 2] = ["/etc/group", "/usr/lib/group"];
/// Where packages declare their system accounts.
const SYSUSERS_DIR: &str = "/usr/lib/sysusers.d";
/// The suffix `systemd-sysusers` reads a file for.
const SYSUSERS_SUFFIX: &str = ".conf";
/// The id field of a line that has none: `systemd-sysusers` picks the id.
const SYSUSERS_AUTO_ID: &str = "-";

/// The index for the host `exec` reads, asking it later for the ids and
/// names enumeration did not list.
pub fn index_host_accounts(exec: &dyn Executor) -> HostAccounts<'_> {
    let (user_declarations, group_declarations) = sysusers_declarations(exec);
    let mut failures = Vec::new();
    let facts = AccountFacts {
        users: enumerate::<PasswdEntry>(exec, &mut failures),
        groups: enumerate::<GroupEntry>(exec, &mut failures),
        local_users: local_names(exec, &LOCAL_PASSWD_FILES),
        local_groups: local_names(exec, &LOCAL_GROUP_FILES),
        user_declarations,
        group_declarations,
        failures,
    };
    HostAccounts::new(exec, facts)
}

/// `getent <database>`: every entry NSS lists. Empty when it fails, with
/// the failure kept; the index then asks for each id and name by key.
fn enumerate<E: NssEntry>(exec: &dyn Executor, failures: &mut Vec<NssFailure>) -> Vec<E> {
    match run_getent(exec, &[E::DATABASE]) {
        Ok(stdout) => stdout.map_or_else(Vec::new, |text| E::parse_all(&text)),
        Err(failure) => {
            failures.push(failure);
            Vec::new()
        }
    }
}

/// The account names in `files`, skipping any the host does not have.
/// A `+` or `-` line is an NSS compat entry, not a local account.
fn local_names(exec: &dyn Executor, files: &[&str]) -> BTreeSet<String> {
    files
        .iter()
        .filter_map(|file| exec.read_file(Path::new(file)).ok())
        .flat_map(|text| {
            text.lines()
                .filter_map(|line| line.split(':').next())
                .filter(|name| !name.is_empty() && !name.starts_with(['+', '-', '#']))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Declarations by account name, users then groups.
type Declarations = BTreeMap<String, SysusersDeclaration>;

/// The `u` and `g` lines of every `/usr/lib/sysusers.d/*.conf`, in file
/// name order. The first line that names a user declares it, as
/// `systemd-sysusers` creates an account from the first line it reads.
/// A group's first `g` line declares it wherever it is; the group a `u`
/// line implies counts only when no `g` line names the group, since
/// `systemd-sysusers` keeps explicit groups apart and creates them first.
fn sysusers_declarations(exec: &dyn Executor) -> (Declarations, Declarations) {
    let mut users = Declarations::new();
    let mut groups = Declarations::new();
    let mut implied_groups = Declarations::new();
    let mut names = exec.read_dir(Path::new(SYSUSERS_DIR)).unwrap_or_default();
    names.sort();
    // `systemd-sysusers` skips hidden files.
    for file_name in names
        .iter()
        .filter(|n| n.ends_with(SYSUSERS_SUFFIX) && !n.starts_with('.'))
    {
        let path = Path::new(SYSUSERS_DIR).join(file_name);
        let Ok(text) = exec.read_file(&path) else {
            continue;
        };
        let file = match SysusersFileName::parse(file_name) {
            Ok(name) => SysusersFile::Named { name },
            Err(_) => SysusersFile::Refused {
                host_name: file_name.clone(),
            },
        };
        for line in text.lines() {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            // `systemd-sysusers` refuses a line it cannot split.
            let Some(fields) = sysusers_fields(trimmed) else {
                continue;
            };
            let [kind, name, rest @ ..] = fields.as_slice() else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let id_field = rest.first().map_or(SYSUSERS_AUTO_ID, String::as_str);
            let declare = |id| SysusersDeclaration {
                file: file.clone(),
                id,
            };
            match kind.as_str() {
                "u" | "u!" => {
                    users
                        .entry(name.clone())
                        .or_insert_with(|| declare(user_line_id(id_field)));
                    // `systemd-sysusers` gives the same-named group the uid
                    // only if that gid is free, so the group is unpinned.
                    if !id_field.contains(':') {
                        implied_groups
                            .entry(name.clone())
                            .or_insert_with(|| declare(SysusersId::Unpinned));
                    }
                }
                "g" => {
                    groups
                        .entry(name.clone())
                        .or_insert_with(|| declare(plain_id(id_field)));
                }
                _ => {}
            }
        }
    }
    for (name, declaration) in implied_groups {
        groups.entry(name).or_insert(declaration);
    }
    (users, groups)
}

/// A sysusers.d line's fields, split on whitespace with the quoting
/// `systemd-sysusers` reads (`extract_first_word` with `EXTRACT_UNQUOTE`):
/// a `"..."` or `'...'` run is one piece of a field with its quotes
/// removed, and a backslash takes the next character as it is, inside
/// quotes or out.
/// `None` for an unterminated quote or a trailing backslash, a line
/// `systemd-sysusers` refuses. Only the type, name and id fields are
/// read, but the whole line must split.
fn sysusers_fields(line: &str) -> Option<Vec<String>> {
    let mut fields = Vec::new();
    let mut chars = line.chars();
    let mut field: Option<String> = None;
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if let Some(done) = field.take() {
                    fields.push(done);
                }
            }
            '\\' => field.get_or_insert_with(String::new).push(chars.next()?),
            quote @ ('"' | '\'') => {
                let piece = field.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        c if c == quote => break,
                        '\\' => piece.push(chars.next()?),
                        other => piece.push(other),
                    }
                }
            }
            other => field.get_or_insert_with(String::new).push(other),
        }
    }
    fields.extend(field);
    Some(fields)
}

/// A `u` line's id: pinned by a plain number before any `:`.
fn user_line_id(field: &str) -> SysusersId {
    plain_id(field.split(':').next().unwrap_or(field))
}

/// `Pinned` for a plain decimal number, `Unpinned` for `-`, a path, or
/// anything else.
fn plain_id(field: &str) -> SysusersId {
    if field.is_empty() || !field.bytes().all(|b| b.is_ascii_digit()) {
        return SysusersId::Unpinned;
    }
    field
        .parse()
        .map_or(SysusersId::Unpinned, |id| SysusersId::Pinned { id })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::accounts::HostAccounts;
    use inspectah_core::traits::executor::ExecResult;
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::ownership::{
        AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, SysusersDeclaration,
        SysusersFile, SysusersFileName, SysusersId, UserLookup,
    };

    const GETENT_PASSWD: &str =
        include_str!("../../../testdata/fixtures/ownership/accounts/getent-passwd");
    const GETENT_GROUP: &str =
        include_str!("../../../testdata/fixtures/ownership/accounts/getent-group");
    const ETC_PASSWD: &str =
        include_str!("../../../testdata/fixtures/ownership/accounts/etc-passwd");
    const ETC_GROUP: &str = include_str!("../../../testdata/fixtures/ownership/accounts/etc-group");
    const USR_LIB_PASSWD: &str =
        include_str!("../../../testdata/fixtures/ownership/accounts/usr-lib-passwd");
    const USR_LIB_GROUP: &str =
        include_str!("../../../testdata/fixtures/ownership/accounts/usr-lib-group");
    const SYSUSERS_APPSVC: &str =
        include_str!("../../../testdata/fixtures/ownership/accounts/sysusers-appsvc.conf");
    const SYSUSERS_APPWORK: &str =
        include_str!("../../../testdata/fixtures/ownership/accounts/sysusers-appwork.conf");
    const SYSUSERS_NAMED: &str =
        include_str!("../../../testdata/fixtures/ownership/accounts/sysusers-named.conf");
    const SYSUSERS_REFUSED_NAME: &str =
        include_str!("../../../testdata/fixtures/ownership/accounts/sysusers-refused-name.conf");

    /// The host file name the refused-name fixture is registered under.
    const REFUSED_FILE: &str = "x;y.conf";

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }

    /// `getent`'s exit status for a key the database does not hold.
    fn not_found() -> ExecResult {
        ExecResult {
            exit_code: 2,
            ..Default::default()
        }
    }

    /// A host whose NSS enumerates the fixture accounts and answers the
    /// per-key lookups enumeration leaves out.
    fn host() -> MockExecutor {
        MockExecutor::new()
            .with_command("getent passwd", ok(GETENT_PASSWD))
            .with_command("getent group", ok(GETENT_GROUP))
            // SSSD with enumeration off: listed only when asked by key.
            .with_command(
                "getent passwd 3000",
                ok("svc3000:*:3000:3000::/:/sbin/nologin\n"),
            )
            .with_command("getent group 3000", ok("svcgrp:*:3000:\n"))
            .with_command(
                "getent passwd carol",
                ok("carol:*:4100:4100::/home/carol:/bin/bash\n"),
            )
            .with_command("getent passwd 4000", not_found())
            .with_command("getent group 4000", not_found())
            .with_command("getent passwd nobody9", not_found())
            .with_command("getent group nogroup9", not_found())
            .with_command("getent group 4100", not_found())
            // Two names on uid 2000: the by-id answer stands.
            .with_command(
                "getent passwd 2000",
                ok("backup2:x:2000:2000::/srv/backup:/bin/bash\n"),
            )
            .with_file("/etc/passwd", ETC_PASSWD)
            .with_file("/etc/group", ETC_GROUP)
            .with_file("/usr/lib/passwd", USR_LIB_PASSWD)
            .with_file("/usr/lib/group", USR_LIB_GROUP)
            .with_dir(
                "/usr/lib/sysusers.d",
                vec![
                    "appsvc.conf",
                    "appwork.conf",
                    "named.conf",
                    REFUSED_FILE,
                    "README",
                ],
            )
            .with_file("/usr/lib/sysusers.d/appsvc.conf", SYSUSERS_APPSVC)
            .with_file("/usr/lib/sysusers.d/appwork.conf", SYSUSERS_APPWORK)
            .with_file("/usr/lib/sysusers.d/named.conf", SYSUSERS_NAMED)
            .with_file(
                &format!("/usr/lib/sysusers.d/{REFUSED_FILE}"),
                SYSUSERS_REFUSED_NAME,
            )
            .with_file("/usr/lib/sysusers.d/README", "u readme -\n")
    }

    fn name(value: &str) -> AccountName {
        AccountName::parse(value).expect("test name is valid")
    }

    fn named(value: &str, id: u32) -> AccountRef {
        AccountRef::Named {
            name: name(value),
            id,
        }
    }

    fn declared(file: &str, id: SysusersId) -> Option<SysusersDeclaration> {
        Some(SysusersDeclaration {
            file: SysusersFile::Named {
                name: SysusersFileName::parse(file).expect("test file name is valid"),
            },
            id,
        })
    }

    fn found_user(accounts: &HostAccounts<'_>, user: &str) -> HostUser {
        match accounts.user(&name(user)) {
            UserLookup::Found(found) => found,
            UserLookup::NotFound => panic!("{user}: not found"),
        }
    }

    fn found_group(accounts: &HostAccounts<'_>, group: &str) -> HostGroup {
        match accounts.group(&name(group)) {
            GroupLookup::Found(found) => found,
            GroupLookup::NotFound => panic!("{group}: not found"),
        }
    }

    fn calls(exec: &MockExecutor, command: &str) -> usize {
        exec.command_log().iter().filter(|c| *c == command).count()
    }

    #[test]
    fn owner_ids_resolve_through_nss() {
        let exec = host();
        let accounts = index_host_accounts(&exec);
        let users: &[(u32, AccountRef)] = &[
            (0, named("root", 0)),
            (1000, named("alice", 1000)),
            // Not enumerated; `getent passwd 3000` answers.
            (3000, named("svc3000", 3000)),
            // No answer at all: an orphan id.
            (
                4000,
                AccountRef::Unnamed {
                    id: 4000,
                    host_name: None,
                },
            ),
            // A directory name the token set refuses (T14).
            (
                1_500_000,
                AccountRef::Unnamed {
                    id: 1_500_000,
                    host_name: Some("jdoe@ad.example.com".into()),
                },
            ),
            // backup1 and backup2 share the id; `getent passwd 2000` says backup2.
            (2000, named("backup2", 2000)),
        ];
        for (uid, expected) in users {
            assert_eq!(&accounts.user_ref(*uid), expected, "uid {uid}");
        }
        let groups: &[(u32, AccountRef)] = &[
            (25, named("named", 25)),
            (990, named("appgrp", 990)),
            (3000, named("svcgrp", 3000)),
            (
                4000,
                AccountRef::Unnamed {
                    id: 4000,
                    host_name: None,
                },
            ),
            (
                1_500_000,
                AccountRef::Unnamed {
                    id: 1_500_000,
                    host_name: Some("domain users@ad.example.com".into()),
                },
            ),
        ];
        for (gid, expected) in groups {
            assert_eq!(&accounts.group_ref(*gid), expected, "gid {gid}");
        }
    }

    #[test]
    fn enumeration_runs_once_and_by_key_lookups_are_cached() {
        let exec = host();
        let accounts = index_host_accounts(&exec);
        for _ in 0..3 {
            accounts.user_ref(3000);
            accounts.user_ref(4000);
            accounts.user_ref(1000);
            accounts.group_ref(3000);
            accounts.user(&name("carol"));
            accounts.user(&name("nobody9"));
        }
        let expected = [
            ("getent passwd", 1),
            ("getent group", 1),
            ("getent passwd 3000", 1),
            ("getent passwd 4000", 1),
            // Enumerated with a single name: no by-id call.
            ("getent passwd 1000", 0),
            ("getent group 3000", 1),
            ("getent passwd carol", 1),
            ("getent passwd nobody9", 1),
        ];
        for (command, count) in expected {
            assert_eq!(calls(&exec, command), count, "{command}");
        }
    }

    #[test]
    fn name_lookups_record_entry_and_source() {
        let exec = host();
        let accounts = index_host_accounts(&exec);
        assert_eq!(
            found_user(&accounts, "alice"),
            HostUser {
                uid: 1000,
                primary_group: named("alice", 1000),
                home: "/home/alice".into(),
                shell: "/bin/bash".into(),
                source: AccountSource::LocalFiles,
                declared_by: None,
            }
        );
        // Answered by NSS only, and only by key.
        assert_eq!(
            found_user(&accounts, "carol"),
            HostUser {
                uid: 4100,
                primary_group: AccountRef::Unnamed {
                    id: 4100,
                    host_name: None,
                },
                home: "/home/carol".into(),
                shell: "/bin/bash".into(),
                source: AccountSource::Directory,
                declared_by: None,
            }
        );
        assert_eq!(accounts.user(&name("nobody9")), UserLookup::NotFound);
        assert_eq!(accounts.group(&name("nogroup9")), GroupLookup::NotFound);
        // Every miss above was getent's "not found", not a failure.
        assert_eq!(accounts.failures(), vec![]);

        let sources: &[(&str, AccountSource)] = &[
            ("root", AccountSource::LocalFiles),    // /etc/passwd
            ("bin", AccountSource::LocalFiles),     // /usr/lib/passwd only
            ("backup1", AccountSource::LocalFiles), // shares its id, still found by name
        ];
        for (user, source) in sources {
            assert_eq!(found_user(&accounts, user).source, *source, "user {user}");
        }
        let group_sources: &[(&str, AccountSource)] = &[
            ("appgrp", AccountSource::LocalFiles), // /etc/group
            ("root", AccountSource::LocalFiles),   // /usr/lib/group only
            ("named", AccountSource::LocalFiles),  // /usr/lib/group only
        ];
        for (group, source) in group_sources {
            assert_eq!(
                found_group(&accounts, group).source,
                *source,
                "group {group}"
            );
        }
    }

    #[test]
    fn sysusers_lines_declare_local_accounts() {
        let exec = host();
        let accounts = index_host_accounts(&exec);
        let users: &[(&str, Option<SysusersDeclaration>)] = &[
            // `u appsvc -`
            ("appsvc", declared("appsvc.conf", SysusersId::Unpinned)),
            // `u appwork -:appgrp`
            ("appwork", declared("appwork.conf", SysusersId::Unpinned)),
            // `u x 987:appgrp` in a file whose name the override may not write (T13).
            (
                "x",
                Some(SysusersDeclaration {
                    file: SysusersFile::Refused {
                        host_name: REFUSED_FILE.into(),
                    },
                    id: SysusersId::Pinned { id: 987 },
                }),
            ),
            ("alice", None),
        ];
        for (user, expected) in users {
            assert_eq!(
                &found_user(&accounts, user).declared_by,
                expected,
                "user {user}"
            );
        }
        let groups: &[(&str, Option<SysusersDeclaration>)] = &[
            // Implied by `u appsvc -`, always unpinned.
            ("appsvc", declared("appsvc.conf", SysusersId::Unpinned)),
            // `g named 25`
            (
                "named",
                declared("named.conf", SysusersId::Pinned { id: 25 }),
            ),
            // Named after a `:` only: not declared.
            ("appgrp", None),
            ("alice", None),
        ];
        for (group, expected) in groups {
            assert_eq!(
                &found_group(&accounts, group).declared_by,
                expected,
                "group {group}"
            );
        }
        // A `u` line with a `:` implies no group of its own name, and a
        // file not ending in `.conf` is not read.
        assert_eq!(accounts.group(&name("appwork")), GroupLookup::NotFound);
        assert!(!exec.was_read("/usr/lib/sysusers.d/README"));
    }

    #[test]
    fn a_directory_account_is_never_declared() {
        let exec = host().with_file("/usr/lib/sysusers.d/named.conf", "g named 25\nu carol -\n");
        let accounts = index_host_accounts(&exec);
        assert_eq!(found_user(&accounts, "carol").declared_by, None);
    }

    #[test]
    fn sysusers_id_field_forms() {
        let cases: &[(&str, SysusersId)] = &[
            ("-", SysusersId::Unpinned),
            ("985", SysusersId::Pinned { id: 985 }),
            ("985:appgrp", SysusersId::Pinned { id: 985 }),
            ("985:990", SysusersId::Pinned { id: 985 }),
            ("-:appgrp", SysusersId::Unpinned),
            ("/var/lib/appsvc", SysusersId::Unpinned),
            ("99999999999", SysusersId::Unpinned),
        ];
        for (field, expected) in cases {
            assert_eq!(user_line_id(field), *expected, "{field}");
        }
    }

    fn failed(code: i32, stderr: &str) -> ExecResult {
        ExecResult {
            stderr: stderr.into(),
            exit_code: code,
            ..Default::default()
        }
    }

    #[test]
    fn a_failed_getent_is_recorded_apart_from_a_miss() {
        let exec = MockExecutor::new()
            // `getent` is not installed: the mock's unregistered-command 127.
            .with_command("getent group", failed(127, "getent: not found"))
            .with_command(
                "getent passwd",
                ok("alice:x:1000:1000::/home/alice:/bin/bash\n"),
            )
            .with_command("getent passwd 4000", not_found())
            .with_command("getent passwd 5000", failed(1, "sss_nss: backend offline"))
            .with_timeout_simulation("getent passwd 6000", std::time::Duration::from_secs(30))
            // An answer for a different uid is not an answer.
            .with_command(
                "getent passwd 7000",
                ok("alice:x:1000:1000::/home/alice:/bin/bash\n"),
            )
            .with_command("getent passwd svc", failed(3, ""));
        let accounts = index_host_accounts(&exec);
        for _ in 0..2 {
            for uid in [4000, 5000, 6000, 7000] {
                assert_eq!(
                    accounts.user_ref(uid),
                    AccountRef::Unnamed {
                        id: uid,
                        host_name: None,
                    },
                    "uid {uid}"
                );
            }
            assert_eq!(accounts.user(&name("svc")), UserLookup::NotFound);
        }
        let failures: Vec<(String, String)> = accounts
            .failures()
            .into_iter()
            .map(|f| (f.command, f.reason))
            .collect();
        assert_eq!(
            failures,
            vec![
                (
                    "getent group".into(),
                    "exit status 127: getent: not found".into()
                ),
                (
                    "getent passwd 5000".into(),
                    "exit status 1: sss_nss: backend offline".into()
                ),
                (
                    "getent passwd 6000".into(),
                    "exit status -1: command timed out after 30s: getent passwd 6000".into()
                ),
                (
                    "getent passwd 7000".into(),
                    "its answer is not the entry asked for".into()
                ),
                ("getent passwd svc".into(), "exit status 3".into()),
            ],
            "the miss on 4000 is not a failure, and each failure is kept once"
        );
        // A failed key is cached like a miss: a hanging `getent` runs once.
        for command in [
            "getent passwd 5000",
            "getent passwd 6000",
            "getent passwd svc",
        ] {
            assert_eq!(calls(&exec, command), 1, "{command}");
        }
    }

    /// Sysusers files as (name, content).
    type SysusersFiles<'a> = &'a [(&'a str, &'a str)];

    /// The declaration `index_host_accounts` gives group `appsvc` from
    /// sysusers files `files`, with local user and group `appsvc`.
    fn appsvc_group_declaration(files: &[(&str, &str)]) -> Option<SysusersDeclaration> {
        let mut exec = MockExecutor::new()
            .with_command("getent passwd", ok("appsvc:x:985:985::/:/sbin/nologin\n"))
            .with_command("getent group", ok("appsvc:x:985:\n"))
            .with_file("/etc/passwd", "appsvc:x:985:985::/:/sbin/nologin\n")
            .with_file("/etc/group", "appsvc:x:985:\n")
            .with_dir(
                "/usr/lib/sysusers.d",
                files.iter().map(|(file, _)| *file).collect(),
            );
        for (file, text) in files {
            exec = exec.with_file(&format!("/usr/lib/sysusers.d/{file}"), text);
        }
        found_group(&index_host_accounts(&exec), "appsvc").declared_by
    }

    #[test]
    fn an_explicit_group_line_outranks_an_implied_group() {
        let explicit = |file| declared(file, SysusersId::Pinned { id: 985 });
        let cases: &[(SysusersFiles, Option<SysusersDeclaration>)] = &[
            (
                &[("a.conf", "u appsvc -\ng appsvc 985\n")],
                explicit("a.conf"),
            ),
            (
                &[("a.conf", "g appsvc 985\nu appsvc -\n")],
                explicit("a.conf"),
            ),
            (
                &[("a.conf", "u appsvc -\n"), ("z.conf", "g appsvc 985\n")],
                explicit("z.conf"),
            ),
            (
                &[("a.conf", "g appsvc 985\n"), ("z.conf", "u appsvc -\n")],
                explicit("a.conf"),
            ),
            // No `g` line: the implied group stands, unpinned.
            (
                &[("a.conf", "u appsvc 985\n")],
                declared("a.conf", SysusersId::Unpinned),
            ),
        ];
        for (files, expected) in cases {
            assert_eq!(&appsvc_group_declaration(files), expected, "{files:?}");
        }
    }

    #[test]
    fn quoted_sysusers_fields_are_unquoted() {
        let exec = host()
            .with_file(
                "/usr/lib/sysusers.d/appsvc.conf",
                "u \"appsvc\" - \"App service\" /var/lib/appsvc\n",
            )
            .with_file("/usr/lib/sysusers.d/named.conf", "g named \"25\"\n")
            // Malformed quoting: `systemd-sysusers` refuses the line.
            .with_file(
                "/usr/lib/sysusers.d/appwork.conf",
                "u appwork - \"unterminated\n",
            );
        let accounts = index_host_accounts(&exec);
        assert_eq!(
            found_user(&accounts, "appsvc").declared_by,
            declared("appsvc.conf", SysusersId::Unpinned)
        );
        assert_eq!(
            found_group(&accounts, "named").declared_by,
            declared("named.conf", SysusersId::Pinned { id: 25 })
        );
        assert_eq!(found_user(&accounts, "appwork").declared_by, None);
    }

    #[test]
    fn sysusers_line_splitting() {
        let cases: &[(&str, Option<&[&str]>)] = &[
            ("u appsvc -", Some(&["u", "appsvc", "-"])),
            ("u  appsvc\t- ", Some(&["u", "appsvc", "-"])),
            (
                r#"u "appsvc" "-" "App service""#,
                Some(&["u", "appsvc", "-", "App service"]),
            ),
            ("g 'named' '25'", Some(&["g", "named", "25"])),
            (r#"u ap"p"'svc' -"#, Some(&["u", "appsvc", "-"])),
            (r#"u app\ svc -"#, Some(&["u", "app svc", "-"])),
            (r#"u "a\"b" -"#, Some(&["u", "a\"b", "-"])),
            (r#"u "" -"#, Some(&["u", "", "-"])),
            (r#"u "appsvc -"#, None),
            ("u 'appsvc -", None),
            ("u appsvc -\\", None),
        ];
        for (line, expected) in cases {
            let expected = expected.map(|fields| fields.iter().map(|f| f.to_string()).collect());
            assert_eq!(sysusers_fields(line), expected, "{line:?}");
        }
    }

    #[test]
    fn an_empty_index_answers_nothing() {
        let accounts = HostAccounts::empty();
        assert_eq!(
            accounts.user_ref(0),
            AccountRef::Unnamed {
                id: 0,
                host_name: None,
            }
        );
        assert_eq!(accounts.user(&name("root")), UserLookup::NotFound);
        assert_eq!(accounts.group(&name("root")), GroupLookup::NotFound);
    }
}
