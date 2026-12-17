//! The ownership recorder, filled by the real collectors over a mock host:
//! which paths a scan records, with which call, and the clamp default.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::PathBuf;

use inspectah_collect::accounts::index_host_accounts;
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::network::NetworkInspector;
use inspectah_collect::inspectors::nonrpm::scan_unmanaged_files;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::units::UnitsInspector;
use inspectah_core::accounts::HostAccounts;
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::traits::inspector::{InspectionContext, Inspector, RpmState};
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{
    AccountRef, ClampReason, Mode, ModeClamp, Ownership, PathRecord,
};
use inspectah_core::types::system::SourceSystem;

const GETENT_PASSWD: &str =
    include_str!("../../../testdata/fixtures/ownership/recorder/getent-passwd.txt");
const GETENT_GROUP: &str =
    include_str!("../../../testdata/fixtures/ownership/recorder/getent-group.txt");

/// The query the config inspector lists `%ghost` files with.
const GHOST_QUERY: &str =
    "rpm -qa --queryformat [%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES:shescape}\\n]";

/// The query the unmanaged walk reads RPM ownership with; without an
/// answer the walk is skipped.
const OWNED_SET_QUERY: &str = "rpm --query --all --qf [%{FILESTATES} %{FILENAMES}\\n]";

/// The rpm inspector's package query.
const RPM_QA: &str = "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n";

const NAMED_GID: u32 = 25;
const APPSVC_ID: u32 = 1001;

/// Directory mode bits: a directory, and its permission bits.
const fn dir(perm: u32) -> u32 {
    0o040_000 | perm
}

/// Regular file mode bits.
const fn file(perm: u32) -> u32 {
    0o100_000 | perm
}

fn ok(stdout: &str) -> ExecResult {
    ExecResult {
        stdout: stdout.into(),
        exit_code: 0,
        ..Default::default()
    }
}

/// A host whose NSS lists `root`, `named` and `appsvc`, and whose RPM
/// file list owns nothing the walks reach. It is not empty: an empty
/// list reads as unknown ownership and skips the walk.
fn host() -> MockExecutor {
    MockExecutor::new()
        .with_command("getent passwd", ok(GETENT_PASSWD))
        .with_command("getent group", ok(GETENT_GROUP))
        .with_command(OWNED_SET_QUERY, ok("0 /usr/bin/bash\n"))
}

fn pkg_source() -> SourceSystem {
    SourceSystem::PackageBased {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        },
    }
}

/// Run `inspectors` over `exec` with one recorder, as a scan does, and
/// return what the recorder holds once the ancestors are walked. An
/// inspector's own result does not matter here: what it recorded does.
fn record(
    exec: &MockExecutor,
    inspectors: &[&dyn Inspector],
    rpm_state: &RpmState,
    unmanaged: bool,
) -> BTreeMap<Destination, PathRecord> {
    let source = pkg_source();
    let screened = ScreenedExecutor::new(exec);
    let accounts = index_host_accounts(exec);
    let ownership = OwnershipRecorder::new();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &screened,
        rpm_state: Some(rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &accounts,
        ownership: &ownership,
    };
    for inspector in inspectors {
        let _ = inspector.inspect(&ctx, &NullProgress);
    }
    if unmanaged {
        scan_unmanaged_files(&screened, &ownership, &[], &[], &mut Vec::new());
    }
    ownership.finish(&screened, &accounts)
}

fn dest(path: &str) -> Destination {
    Destination::new(path).expect("a valid path")
}

fn named(name: &str, id: u32) -> AccountRef {
    AccountRef::Named {
        name: AccountName::parse(name).expect("a valid account name"),
        id,
    }
}

fn recorded(owner: AccountRef, group: AccountRef, mode: u16) -> Ownership {
    Ownership::Recorded {
        owner,
        group,
        mode: Mode::new(mode).expect("in range"),
    }
}

fn root_owned(mode: u16) -> Ownership {
    recorded(named("root", 0), named("root", 0), mode)
}

fn clamp(mode: u16) -> Option<ModeClamp> {
    Some(ModeClamp {
        mode: Mode::new(mode).expect("in range"),
        reason: ClampReason::WorldWritableUnderEtc,
    })
}

fn get<'a>(paths: &'a BTreeMap<Destination, PathRecord>, path: &str) -> &'a PathRecord {
    paths
        .get(&dest(path))
        .unwrap_or_else(|| panic!("{path} is not recorded; recorded: {:?}", paths.keys()))
}

/// `stat` failing on a config file and on a directory above one records
/// `Unknown` with the error for each, never a root-owned guess.
#[test]
fn t4_stat_failure_is_unknown() {
    let exec = host()
        .with_dir("/etc", vec!["app", "broken"])
        .with_dir("/etc/app", vec!["app.conf"])
        .with_file("/etc/app/app.conf", "port=1\n")
        .with_metadata_error("/etc/app/app.conf", io::ErrorKind::PermissionDenied)
        .with_dir("/etc/broken", vec!["b.conf"])
        .with_file("/etc/broken/b.conf", "b=1\n")
        .with_metadata_error("/etc/broken", io::ErrorKind::PermissionDenied);

    let paths = record(
        &exec,
        &[&ConfigInspector::new()],
        &RpmState::default(),
        false,
    );

    let PathRecord::File {
        host: Ownership::Unknown { reason },
        clamp: None,
    } = get(&paths, "/etc/app/app.conf")
    else {
        panic!("the file is not Unknown: {paths:?}");
    };
    assert!(reason.contains("/etc/app/app.conf"), "{reason}");
    let PathRecord::Directory {
        host: Ownership::Unknown { reason },
        clamp: None,
    } = get(&paths, "/etc/broken")
    else {
        panic!("the directory is not Unknown: {paths:?}");
    };
    assert!(reason.contains("/etc/broken"), "{reason}");
    assert_eq!(
        get(&paths, "/etc/broken/b.conf"),
        &PathRecord::File {
            host: root_owned(0o644),
            clamp: None
        }
    );
    assert!(!paths.contains_key(&dest("/etc/app")), "0755 root:root");
}

/// `o+w` under `/etc` is clamped for files and directories, sticky or not,
/// with the host mode kept; the same mode under `/opt` carries as it is.
#[test]
fn t8_world_writable_clamp() {
    let exec = host()
        .with_dir("/etc", vec!["foo.conf", "drop", "spool"])
        .with_file("/etc/foo.conf", "foo=1\n")
        .with_file_mode("/etc/foo.conf", file(0o666))
        .with_dir("/etc/drop", vec!["a.conf"])
        .with_file_mode("/etc/drop", dir(0o777))
        .with_file("/etc/drop/a.conf", "a=1\n")
        .with_dir("/etc/spool", vec!["b.conf"])
        .with_file_mode("/etc/spool", dir(0o1777))
        .with_file("/etc/spool/b.conf", "b=1\n")
        .with_dir("/opt", vec!["foo"])
        .with_file("/opt/foo", "opt\n")
        .with_file_mode("/opt/foo", file(0o666));

    let paths = record(
        &exec,
        &[&ConfigInspector::new()],
        &RpmState::default(),
        true,
    );

    assert_eq!(
        get(&paths, "/etc/foo.conf"),
        &PathRecord::File {
            host: root_owned(0o666),
            clamp: clamp(0o664)
        }
    );
    assert_eq!(
        get(&paths, "/etc/drop"),
        &PathRecord::Directory {
            host: root_owned(0o777),
            clamp: clamp(0o775)
        }
    );
    assert_eq!(
        get(&paths, "/etc/spool"),
        &PathRecord::Directory {
            host: root_owned(0o1777),
            clamp: clamp(0o1775)
        }
    );
    assert_eq!(
        get(&paths, "/opt/foo"),
        &PathRecord::File {
            host: root_owned(0o666),
            clamp: None
        }
    );
}

/// Unmanaged symlinks, whatever they point at, record only the link
/// itself, and nothing for their targets.
#[test]
fn t20_unmanaged_symlinks() {
    let links = ["/opt/app/cron", "/opt/app/lib", "/opt/app/gone"];
    let mut exec = host()
        .with_dir("/opt", vec!["app"])
        .with_dir("/opt/app", vec!["cron", "lib", "gone"])
        .with_link("/opt/app/cron", "/etc/crontab")
        .with_link("/opt/app/lib", "../lib/x")
        .with_dangling_link("/opt/app/gone", "/opt/app/missing")
        .with_dir("/etc", vec!["crontab"])
        .with_file("/etc/crontab", "# crontab\n");
    for link in links {
        exec = exec
            .with_command(&format!("test -L {link}"), ok(""))
            .with_owner(link, APPSVC_ID, APPSVC_ID);
    }

    let paths = record(&exec, &[], &RpmState::default(), true);

    let expected: BTreeMap<Destination, PathRecord> = links
        .iter()
        .map(|link| (dest(link), PathRecord::Symlink))
        .collect();
    assert_eq!(paths, expected);
}

/// A packaged config file listed beneath an `/etc` directory link is
/// recorded at its real path, with the real directory above it, and
/// nothing is recorded at the link's path.
#[test]
fn t21_directory_link_above_content() {
    let exec = host()
        .with_command(GHOST_QUERY, ok("bind cng '/etc/named/zone.conf'\n"))
        .with_dir("/etc", vec!["named"])
        .with_link("/etc/named", "named.d")
        .with_dir("/etc/named.d", vec!["zone.conf"])
        .with_file_mode("/etc/named.d", dir(0o750))
        .with_owner("/etc/named.d", 0, NAMED_GID)
        .with_file("/etc/named.d/zone.conf", "zone\n")
        .with_file_mode("/etc/named.d/zone.conf", file(0o640))
        .with_owner("/etc/named.d/zone.conf", 0, NAMED_GID);
    let rpm_state = RpmState {
        owned_paths: HashSet::from([PathBuf::from("/etc/named/zone.conf")]),
        ..Default::default()
    };

    let paths = record(&exec, &[&ConfigInspector::new()], &rpm_state, false);

    let root_named = |mode| recorded(named("root", 0), named("named", NAMED_GID), mode);
    assert_eq!(
        get(&paths, "/etc/named.d"),
        &PathRecord::Directory {
            host: root_named(0o750),
            clamp: None
        }
    );
    assert_eq!(
        get(&paths, "/etc/named.d/zone.conf"),
        &PathRecord::File {
            host: root_named(0o640),
            clamp: None
        }
    );
    assert!(
        !paths
            .keys()
            .any(|p| p.as_str() == "/etc/named" || p.as_str().starts_with("/etc/named/")),
        "{:?}",
        paths.keys()
    );
}

/// An rpm host with `repo` as its one repository file, and its key.
fn repo_host(exec: MockExecutor, repo: &str) -> MockExecutor {
    exec.with_command(RPM_QA, ok("0:bash-5.2.26-3.el9.x86_64\n"))
        .with_dir_entry("/etc", "yum.repos.d")
        .with_dir_entry("/etc", "pki")
        .with_dir("/etc/yum.repos.d", vec![repo])
        .with_file(
            &format!("/etc/yum.repos.d/{repo}"),
            "[custom]\nname=Custom\nbaseurl=https://repo.example.com/\n\
             gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-custom\n",
        )
        .with_file_mode(&format!("/etc/yum.repos.d/{repo}"), file(0o640))
        .with_dir("/etc/pki", vec!["rpm-gpg"])
        .with_dir("/etc/pki/rpm-gpg", vec!["RPM-GPG-KEY-custom"])
        .with_file(
            "/etc/pki/rpm-gpg/RPM-GPG-KEY-custom",
            "-----BEGIN PGP PUBLIC KEY BLOCK-----\nkey\n",
        )
}

/// A repository file and the key it names are recorded under their own
/// paths when no config entry is their twin.
#[test]
fn t22_repo_file_without_twin() {
    let exec = repo_host(host(), "custom.repo");

    let paths = record(&exec, &[&RpmInspector::new()], &RpmState::default(), false);

    assert_eq!(
        get(&paths, "/etc/yum.repos.d/custom.repo"),
        &PathRecord::File {
            host: root_owned(0o640),
            clamp: None
        }
    );
    assert_eq!(
        get(&paths, "/etc/pki/rpm-gpg/RPM-GPG-KEY-custom"),
        &PathRecord::File {
            host: root_owned(0o644),
            clamp: None
        }
    );
}

/// A firewalld zone is recorded under its path.
#[test]
fn firewall_zones_are_recorded() {
    let exec = host()
        .with_dir("/etc/firewalld/zones", vec!["public.xml"])
        .with_file(
            "/etc/firewalld/zones/public.xml",
            "<?xml version=\"1.0\"?>\n<zone><short>Public</short></zone>\n",
        )
        .with_file_mode("/etc/firewalld/zones/public.xml", file(0o640));

    let paths = record(&exec, &[&NetworkInspector], &RpmState::default(), false);

    assert_eq!(
        get(&paths, "/etc/firewalld/zones/public.xml"),
        &PathRecord::File {
            host: root_owned(0o640),
            clamp: None
        }
    );
}

/// The units inspector alone records each drop-in, so no other
/// collector's recording of the same path can mask a units regression.
/// That shadowed entries keep their records through cross-inspector
/// finalization is pinned in the pipeline's collect tests.
#[test]
fn t23_units_drop_ins_are_recorded() {
    const DROP_IN: &str = "/etc/systemd/system/httpd.service.d/override.conf";
    let exec = host()
        .with_command(
            "systemctl list-unit-files --no-pager",
            ok("UNIT FILE STATE PRESET\nhttpd.service disabled disabled\n\n1 unit files listed.\n"),
        )
        .with_file(
            "/usr/lib/systemd/system/httpd.service",
            "[Unit]\nDescription=httpd\n",
        )
        .with_dir("/usr/lib/systemd/system-preset", vec!["90-default.preset"])
        .with_file(
            "/usr/lib/systemd/system-preset/90-default.preset",
            "disable *\n",
        )
        .with_dir("/etc/systemd/system", vec!["httpd.service.d"])
        .with_dir("/etc/systemd/system/httpd.service.d", vec!["override.conf"])
        .with_file(DROP_IN, "[Service]\nLimitNOFILE=65535\n")
        .with_file_mode(DROP_IN, file(0o640));

    let paths = record(
        &exec,
        &[&UnitsInspector::new()],
        &RpmState::default(),
        false,
    );

    assert_eq!(
        get(&paths, DROP_IN),
        &PathRecord::File {
            host: root_owned(0o640),
            clamp: None
        }
    );
}

/// A directory the unmanaged walk enters as a scan root, here `/srv`,
/// is recorded when it departs from `0755 root:root`; `/opt`, a carried
/// root, is not.
#[test]
fn entered_srv_root_is_recorded() {
    let exec = host()
        .with_dir("/srv", vec!["data"])
        .with_file_mode("/srv", dir(0o700))
        .with_owner("/srv", APPSVC_ID, APPSVC_ID)
        .with_file("/srv/data", "d\n")
        .with_dir("/opt", vec!["tool"])
        .with_file_mode("/opt", dir(0o700))
        .with_file("/opt/tool", "t\n");

    let paths = record(&exec, &[], &RpmState::default(), true);

    let keys: Vec<&str> = paths.keys().map(Destination::as_str).collect();
    assert_eq!(keys, vec!["/opt/tool", "/srv", "/srv/data"]);
    let appsvc = named("appsvc", APPSVC_ID);
    assert_eq!(
        get(&paths, "/srv"),
        &PathRecord::Directory {
            host: recorded(appsvc.clone(), appsvc, 0o700),
            clamp: None
        }
    );
}

/// A content file read through a directory link that resolves to a
/// `0755 root:root` directory leaves no record at the link's path, and
/// an unmanaged recording of the link itself does not bring one back:
/// the stager writes a plain directory there. In either recording order.
#[test]
fn content_visit_without_a_record_outranks_an_unmanaged_link() {
    let exec = host()
        .with_dir("/opt", vec!["keys"])
        .with_link("/opt/keys", "/srv/keys")
        .with_dir("/srv/keys", vec!["k.gpg"])
        .with_file("/srv/keys/k.gpg", "key\n");
    let accounts = index_host_accounts(&exec);

    for content_first in [true, false] {
        let ownership = OwnershipRecorder::new();
        if content_first {
            ownership.record_content(&exec, "/opt/keys/k.gpg", "/opt/keys/k.gpg");
            ownership.record_unmanaged(&exec, "/opt/keys");
        } else {
            ownership.record_unmanaged(&exec, "/opt/keys");
            ownership.record_content(&exec, "/opt/keys/k.gpg", "/opt/keys/k.gpg");
        }
        let paths = ownership.finish(&exec, &accounts);
        let keys: Vec<&str> = paths.keys().map(Destination::as_str).collect();
        assert_eq!(
            keys,
            vec!["/opt/keys/k.gpg"],
            "content first: {content_first}"
        );
    }
}

/// Two recordings of one destination: the first stands.
#[test]
fn t23_first_recording_stands() {
    let exec = host()
        .with_dir("/etc", vec!["a.conf", "b.conf"])
        .with_file("/etc/a.conf", "a\n")
        .with_file_mode("/etc/a.conf", file(0o640))
        .with_file("/etc/b.conf", "b\n")
        .with_file_mode("/etc/b.conf", file(0o600));
    let accounts = HostAccounts::empty();
    let ownership = OwnershipRecorder::new();
    ownership.record_content(&exec, "/etc/twin.conf", "/etc/a.conf");
    ownership.record_content(&exec, "/etc/twin.conf", "/etc/b.conf");

    let paths = ownership.finish(&exec, &accounts);

    let root = AccountRef::Unnamed {
        id: 0,
        host_name: None,
    };
    assert_eq!(
        paths,
        BTreeMap::from([(
            dest("/etc/twin.conf"),
            PathRecord::File {
                host: recorded(root.clone(), root, 0o640),
                clamp: None
            }
        )])
    );
}

/// Ancestors are recorded only where they depart from `0755 root:root`;
/// a carried root and a withheld file's directory are never recorded.
#[test]
fn ancestors_record_departures_only() {
    let exec = host()
        .with_dir("/etc", vec!["a", "ssh"])
        .with_file_mode("/etc", dir(0o750))
        .with_dir("/etc/a", vec!["b"])
        .with_dir("/etc/a/b", vec!["c.conf"])
        .with_file_mode("/etc/a/b", dir(0o750))
        .with_file("/etc/a/b/c.conf", "c=1\n")
        .with_dir("/etc/ssh", vec!["ssh_host_ed25519_key"])
        .with_file_mode("/etc/ssh", dir(0o700))
        .with_file("/etc/ssh/ssh_host_ed25519_key", "host key\n")
        .with_dir("/opt", vec!["tool"])
        .with_file_mode("/opt", dir(0o700))
        .with_dir("/opt/tool", vec!["bin"])
        .with_owner("/opt/tool", APPSVC_ID, APPSVC_ID)
        .with_dir("/opt/tool/bin", vec!["run"])
        .with_file("/opt/tool/bin/run", "#!/bin/sh\n");

    let paths = record(
        &exec,
        &[&ConfigInspector::new()],
        &RpmState::default(),
        true,
    );

    let keys: Vec<&str> = paths.keys().map(Destination::as_str).collect();
    assert_eq!(
        keys,
        vec![
            "/etc/a/b",
            "/etc/a/b/c.conf",
            "/opt/tool",
            "/opt/tool/bin/run"
        ]
    );
    assert_eq!(
        get(&paths, "/etc/a/b"),
        &PathRecord::Directory {
            host: root_owned(0o750),
            clamp: None
        }
    );
    assert_eq!(
        get(&paths, "/opt/tool"),
        &PathRecord::Directory {
            host: recorded(
                named("appsvc", APPSVC_ID),
                named("appsvc", APPSVC_ID),
                0o755
            ),
            clamp: None
        }
    );
}

/// A directory link above both a content write and an unmanaged item is
/// recorded once, as the directory the content rule reads through it,
/// whichever was recorded first.
#[test]
fn shared_ancestor_first_rule_wins() {
    let exec = host()
        .with_link("/etc/app", "/srv/app")
        .with_owner("/etc/app", APPSVC_ID, APPSVC_ID)
        .with_dir("/srv/app", vec!["a.conf", "b"])
        .with_file_mode("/srv/app", dir(0o750))
        .with_owner("/srv/app", 0, NAMED_GID)
        .with_file("/srv/app/a.conf", "a\n")
        .with_file("/srv/app/b", "b\n");
    let accounts = index_host_accounts(&exec);
    let expected = PathRecord::Directory {
        host: recorded(named("root", 0), named("named", NAMED_GID), 0o750),
        clamp: None,
    };

    for content_first in [true, false] {
        let ownership = OwnershipRecorder::new();
        if content_first {
            ownership.record_content(&exec, "/etc/app/a.conf", "/etc/app/a.conf");
            ownership.record_unmanaged(&exec, "/etc/app/b");
        } else {
            ownership.record_unmanaged(&exec, "/etc/app/b");
            ownership.record_content(&exec, "/etc/app/a.conf", "/etc/app/a.conf");
        }
        let paths = ownership.finish(&exec, &accounts);
        assert_eq!(
            get(&paths, "/etc/app"),
            &expected,
            "content first: {content_first}"
        );
    }
}
