//! The machine-state read gate over [`MockExecutor`], and the collectors
//! that consume what it refuses.

use inspectah_collect::executor::mock::{MockExecutor, ReadKind};
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::nonrpm::scan_unmanaged_files;
use inspectah_core::machine_state::{
    KEYTAB_HEADER_LEN, ScreenBypass, Screened, ScreenedExecutor, refusal, validate,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::{
    ExecResult, Executor, FileMagic, FinalLink, READ_FILE_SIZE_CAP,
};
use inspectah_core::traits::inspector::{InspectionContext, Inspector, InspectorError, RpmState};
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::completeness::SectionData;
use inspectah_core::types::config::{ConfigFileKind, ConfigSection};
use inspectah_core::types::machine_state::{CarriableMember, MachineStateMember};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::system::SourceSystem;
use std::path::Path;

const KEY: &str =
    "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIFgatemarker\n-----END ENCRYPTED PRIVATE KEY-----\n";

fn host_with_key() -> MockExecutor {
    MockExecutor::new()
        .with_dir("/etc", vec!["pki", "machine-id"])
        .with_dir("/etc/pki", vec!["tls"])
        .with_dir("/etc/pki/tls", vec!["private"])
        .with_dir("/etc/pki/tls/private", vec!["server.key"])
        .with_file("/etc/pki/tls/private/server.key", KEY)
        .with_file("/etc/machine-id", "0123\n")
}

fn ok(stdout: &str) -> ExecResult {
    ExecResult {
        stdout: stdout.into(),
        exit_code: 0,
        ..Default::default()
    }
}

fn pkg_source() -> SourceSystem {
    SourceSystem::PackageBased {
        os_release: OsRelease {
            id: "rhel".into(),
            version_id: "9.4".into(),
            ..Default::default()
        },
    }
}

/// Collect case 25: each refusal kind, what each one reads, and what the
/// gate leaves alone.
#[test]
fn the_gate_refuses_by_path_resolved_path_inode_header_and_content() {
    let exec = host_with_key()
        .with_link("/etc/myapp/id", "/etc/machine-id")
        .with_hard_link("/opt/app/k", "/etc/pki/tls/private/server.key")
        .with_file("/opt/app/creds.pem", KEY)
        .with_file_bytes("/opt/app/kt", &[0x05, 0x02, 0xff, 0x00, 0x41])
        .with_file_bytes("/etc/myapp/client.der", DER_KEY)
        .with_file_bytes("/etc/myapp/trust.p12", TRUSTSTORE)
        .with_file_bytes("/etc/myapp/ca.der", DER_CERT)
        .with_file_bytes(
            "/etc/myapp/alias.der",
            &[&[0x3f, 0x10], &DER_KEY[1..]].concat(),
        )
        .with_file_bytes(
            "/etc/myapp/alias.p12",
            &[&[0x3f, 0x80, 0x10], &TRUSTSTORE[1..]].concat(),
        )
        .with_file_bytes("/etc/myapp/dsa.der", DSA_KEY)
        .with_file("/etc/hostname", "host1\n")
        .with_file("/etc/app.conf", "listen = 1\n");
    let gate = ScreenedExecutor::new(&exec);

    let cases = [
        (
            "/etc/pki/tls/private/server.key",
            MachineStateMember::PrivateKeyFile,
        ),
        ("/etc/myapp/id", MachineStateMember::MachineId),
        ("/opt/app/k", MachineStateMember::PrivateKeyFile),
        ("/opt/app/kt", MachineStateMember::KerberosKeytab),
        ("/opt/app/creds.pem", MachineStateMember::PrivateKeyFile),
        ("/etc/myapp/client.der", MachineStateMember::PrivateKeyFile),
        ("/etc/myapp/trust.p12", MachineStateMember::Pkcs12Archive),
        // A SEQUENCE tag in the multi-byte form OpenSSL reads, which the
        // sniff must pass to the classifier as it does `0x30`.
        ("/etc/myapp/alias.der", MachineStateMember::PrivateKeyFile),
        ("/etc/myapp/alias.p12", MachineStateMember::Pkcs12Archive),
        ("/etc/myapp/dsa.der", MachineStateMember::PrivateKeyFile),
    ];
    for (path, member) in cases {
        let err = gate.read_file(Path::new(path)).expect_err(path);
        assert_eq!(refusal(&err), Some(member), "{path}");
        assert!(!err.to_string().contains("gatemarker"), "{path}");
    }

    // By path, alias or inode: nothing opened.
    for path in [
        "/etc/pki/tls/private/server.key",
        "/etc/myapp/id",
        "/opt/app/k",
    ] {
        assert!(!exec.was_read(path), "{path} was opened");
    }
    // By header: one head read of exactly the header length.
    let kt: Vec<_> = exec
        .read_log()
        .into_iter()
        .filter(|r| r.path == "/opt/app/kt")
        .collect();
    assert_eq!(kt.len(), 1, "{kt:?}");
    assert_eq!(kt[0].kind, ReadKind::Head);
    assert_eq!(kt[0].bytes, KEYTAB_HEADER_LEN);
    // By content: read in full by the gate, then dropped.
    assert!(
        exec.read_log()
            .iter()
            .any(|r| r.path == "/opt/app/creds.pem" && r.kind == ReadKind::Full)
    );

    assert_eq!(
        gate.screen("/etc/hostname"),
        Screened::Carriable(CarriableMember::Hostname)
    );
    assert_eq!(
        gate.read_file(Path::new("/etc/hostname")).unwrap(),
        "host1\n"
    );
    // A DER certificate is no credential: the sniff passes it to the
    // read, whatever that makes of its bytes.
    if let Err(err) = gate.read_file(Path::new("/etc/myapp/ca.der")) {
        assert_eq!(refusal(&err), None, "{err}");
    }
    assert_eq!(gate.screen("/etc/app.conf"), Screened::Ordinary);
    assert_eq!(
        gate.read_file(Path::new("/etc/app.conf")).unwrap(),
        "listen = 1\n"
    );
}

/// A DER PKCS#8 key, a truststore-only PKCS#12 archive, a traditional
/// DSA key and a DER certificate, generated with OpenSSL as their
/// directory records.
const DER_KEY: &[u8] = include_bytes!("../../core/testdata/der-credentials/pkcs8-ec.der");
const DSA_KEY: &[u8] = include_bytes!("../../core/testdata/der-credentials/dsa-traditional.der");
const TRUSTSTORE: &[u8] = include_bytes!("../../core/testdata/der-credentials/truststore.p12");
const DER_CERT: &[u8] = include_bytes!("../../core/testdata/der-credentials/cert.der");

/// Another name for a carriable member, by a link at the path, a chain
/// of links or a directory link above it, screens as an alias of the
/// member, and the gate refuses its read as that member without opening
/// either name. The member's own path stays readable, and a link to an
/// ordinary file is ordinary.
#[test]
fn the_gate_refuses_another_name_for_a_carriable_member() {
    let exec = MockExecutor::new()
        .with_file("/etc/hostname", "host1\n")
        .with_file(
            "/etc/authselect/switchable-auth",
            "auth required pam_env.so\n",
        )
        .with_file("/etc/app.conf", "listen = 1\n")
        .with_link("/etc/myhost", "/etc/hostname")
        .with_link("/etc/node-name", "myhost")
        .with_link("/etc/pam.d/corp-auth", "/etc/authselect/switchable-auth")
        .with_link("/etc/auth-live", "/etc/authselect")
        .with_link("/etc/app-live.conf", "app.conf");
    let gate = ScreenedExecutor::new(&exec);

    for (path, member) in [
        ("/etc/myhost", CarriableMember::Hostname),
        ("/etc/node-name", CarriableMember::Hostname),
        (
            "/etc/pam.d/corp-auth",
            CarriableMember::AuthselectSwitchable,
        ),
        (
            "/etc/auth-live/switchable-auth",
            CarriableMember::AuthselectSwitchable,
        ),
    ] {
        assert_eq!(
            gate.screen(path),
            Screened::CarriableAlias(member),
            "{path}"
        );
        let err = gate.read_file(Path::new(path)).expect_err(path);
        assert_eq!(
            refusal(&err),
            Some(MachineStateMember::Carriable(member)),
            "{path}"
        );
        assert_eq!(
            gate.screen_payload(path).unwrap(),
            Screened::Withheld(MachineStateMember::Carriable(member)),
            "{path}"
        );
        assert!(!exec.was_read(path), "{path} was opened");
    }
    assert!(!exec.was_read("/etc/hostname"));
    assert!(!exec.was_read("/etc/authselect/switchable-auth"));

    assert_eq!(
        gate.screen("/etc/hostname"),
        Screened::Carriable(CarriableMember::Hostname)
    );
    assert_eq!(
        gate.read_file(Path::new("/etc/hostname")).unwrap(),
        "host1\n"
    );
    assert_eq!(gate.screen("/etc/app-live.conf"), Screened::Ordinary);
    assert_eq!(
        gate.read_file(Path::new("/etc/app-live.conf")).unwrap(),
        "listen = 1\n"
    );
}

/// The other ways a path names a carriable member's file: a hard link of
/// it under another name, a bind mount of it (the same inode, with one
/// link), and, where the member's own path is a link, the file it
/// resolves to (and any other name for that file). Each
/// screens as an alias of the member and is refused unopened, while the
/// member's own path still reads through its link. A member that is
/// missing, or that is a link to a device or a directory, gives nothing
/// another path can match, and an ordinary file with one link, or a hard
/// link pair of ordinary files, stays ordinary.
#[test]
fn the_gate_refuses_a_hard_link_or_the_link_target_of_a_carriable_member() {
    /// Each other name for the member's file, with the member.
    type Aliases = &'static [(&'static str, CarriableMember)];
    let cases: [(&str, MockExecutor, Aliases, &str, &str); 4] = [
        (
            "bind mount of the member",
            MockExecutor::new()
                .with_file("/etc/hostname", "host1\n")
                .with_file_bind_mount("/etc/myapp/node-name", "/etc/hostname")
                .with_link("/etc/node-link", "/etc/myapp/node-name"),
            &[
                ("/etc/myapp/node-name", CarriableMember::Hostname),
                ("/etc/node-link", CarriableMember::Hostname),
            ],
            "/etc/hostname",
            "host1\n",
        ),
        (
            "hard link of the member",
            MockExecutor::new()
                .with_file("/etc/hostname", "host1\n")
                .with_hard_link("/etc/myapp/node-name", "/etc/hostname")
                .with_link("/etc/node-link", "/etc/myapp/node-name"),
            &[
                ("/etc/myapp/node-name", CarriableMember::Hostname),
                ("/etc/node-link", CarriableMember::Hostname),
            ],
            "/etc/hostname",
            "host1\n",
        ),
        (
            "the member is a link",
            MockExecutor::new()
                .with_file("/etc/hn.real", "host1\n")
                .with_link("/etc/hostname", "/etc/hn.real")
                .with_link("/etc/hn-other", "hn.real")
                .with_hard_link("/etc/hn.copy", "/etc/hn.real"),
            &[
                ("/etc/hn.real", CarriableMember::Hostname),
                ("/etc/hn-other", CarriableMember::Hostname),
                ("/etc/hn.copy", CarriableMember::Hostname),
            ],
            "/etc/hostname",
            "host1\n",
        ),
        (
            "the member is a link through a directory link",
            MockExecutor::new()
                .with_file("/etc/auth-live/switchable-auth", "auth\n")
                .with_link("/etc/authselect", "/etc/auth-live"),
            &[(
                "/etc/auth-live/switchable-auth",
                CarriableMember::AuthselectSwitchable,
            )],
            "/etc/authselect/switchable-auth",
            "auth\n",
        ),
    ];
    // A bind mount shares the member's inode and leaves it one link, so
    // the link count cannot tell the screen another name exists.
    let (member, bound) = {
        let exec = &cases[0].1;
        (
            exec.file_metadata(Path::new("/etc/hostname")).unwrap(),
            exec.file_metadata(Path::new("/etc/myapp/node-name"))
                .unwrap(),
        )
    };
    assert_eq!((member.dev, member.ino), (bound.dev, bound.ino));
    assert_eq!((member.nlink, bound.nlink), (1, 1));
    for (case, exec, aliases, member_path, content) in cases {
        let exec = exec
            .with_file("/etc/app.conf", "listen = 1\n")
            .with_file("/etc/a.conf", "a = 1\n")
            .with_hard_link("/etc/b.conf", "/etc/a.conf");
        let gate = ScreenedExecutor::new(&exec);
        for &(path, member) in aliases {
            assert_eq!(
                gate.screen(path),
                Screened::CarriableAlias(member),
                "{case}: {path}"
            );
            let err = gate.read_file(Path::new(path)).expect_err(path);
            assert_eq!(
                refusal(&err),
                Some(MachineStateMember::Carriable(member)),
                "{case}: {path}"
            );
            assert_eq!(
                gate.screen_payload(path).unwrap(),
                Screened::Withheld(MachineStateMember::Carriable(member)),
                "{case}: {path}"
            );
            assert!(!exec.was_read(path), "{case}: {path} was opened");
        }
        assert!(
            matches!(gate.screen(member_path), Screened::Carriable(_)),
            "{case}"
        );
        assert_eq!(
            gate.read_file(Path::new(member_path)).unwrap(),
            content,
            "{case}"
        );
        for ordinary in ["/etc/app.conf", "/etc/a.conf", "/etc/b.conf"] {
            assert_eq!(gate.screen(ordinary), Screened::Ordinary, "{case}");
        }
    }

    // A missing member, and members that are links to a device or a
    // directory, leave every other path ordinary.
    let exec = MockExecutor::new()
        .with_file("/dev/null", "")
        .with_file_mode("/dev/null", 0o020_666)
        .with_link("/etc/hostname", "/dev/null")
        .with_link("/etc/systemd/system/app.service", "/dev/null")
        .with_dir("/etc/auth-dir", vec!["pam.conf"])
        .with_file("/etc/auth-dir/pam.conf", "auth\n")
        .with_link("/etc/authselect/switchable-auth", "/etc/auth-dir");
    let gate = ScreenedExecutor::new(&exec);
    for path in [
        "/dev/null",
        "/etc/systemd/system/app.service",
        "/etc/auth-dir",
        "/etc/auth-dir/pam.conf",
        "/etc/salt/minion_id",
    ] {
        assert!(
            !matches!(gate.screen(path), Screened::CarriableAlias(_)),
            "{path}"
        );
    }
}

/// The subscription section reads entitlement certificates on purpose,
/// through the one named bypass.
#[test]
fn the_subscription_bypass_reads_what_the_gate_refuses() {
    let cert = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
    let exec = MockExecutor::new()
        .with_dir("/etc/pki", vec!["entitlement"])
        .with_dir("/etc/pki/entitlement", vec!["1.pem"])
        .with_file("/etc/pki/entitlement/1.pem", cert);
    let gate = ScreenedExecutor::new(&exec);
    assert!(
        gate.read_file(Path::new("/etc/pki/entitlement/1.pem"))
            .is_err()
    );
    let raw = gate.bypass(ScreenBypass::SubscriptionSection);
    assert_eq!(
        raw.read_file(Path::new("/etc/pki/entitlement/1.pem"))
            .unwrap(),
        cert
    );
}

/// Collect case 8: a carriable member the scan cannot read is withheld,
/// with its stat, and the section is degraded.
#[test]
fn an_unreadable_carriable_member_is_withheld() {
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["iscsi"])
        .with_dir("/etc/iscsi", vec!["initiatorname.iscsi"])
        .with_file_error(
            "/etc/iscsi/initiatorname.iscsi",
            std::io::ErrorKind::PermissionDenied,
        )
        .with_file_mode("/etc/iscsi/initiatorname.iscsi", 0o100_600)
        .with_command("dnf history list --reverse", ExecResult::default());
    let rpm_state = RpmState::default();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let section = match ConfigInspector::new().inspect(&ctx, &NullProgress) {
        Err(InspectorError::Degraded { partial, reason }) => {
            assert!(reason.contains("initiatorname.iscsi"), "{reason}");
            let SectionData::Config(section) = partial.section else {
                panic!("expected a config section");
            };
            section
        }
        other => panic!("expected a degraded section, got {other:?}"),
    };
    assert!(section.files.is_empty());
    let row = &section.withheld[0];
    assert_eq!(row.path, "/etc/iscsi/initiatorname.iscsi");
    assert_eq!(
        row.member,
        MachineStateMember::Carriable(CarriableMember::IscsiInitiatorName)
    );
    assert_eq!(row.mode, Some(0o600));
    assert_snapshot_validates(section);
}

/// Collect cases 4 and 5: the unowned walk reaches a removed package's
/// Insights facts first, and the orphan pass does not admit it again. A
/// keytab the silent `/etc/alternatives/*` glob keeps from the walk is
/// kept from the orphan pass too, which applies the walk's exclusions: no
/// row, unopened. rpm's copy of a keytab, which only the orphan pass
/// admits, is withheld by the `.keytab` suffix rule on the name it is a
/// copy of, unopened: as text it has no keytab header to refuse it by.
#[test]
fn the_walk_and_orphan_branches_withhold_members_once() {
    let exec = MockExecutor::new()
        .with_dir(
            "/etc",
            vec!["rhsm", "alternatives", "example.keytab.rpmsave"],
        )
        .with_file("/etc/example.keytab.rpmsave", "text keytab copymarker\n")
        .with_dir("/etc/rhsm", vec!["facts"])
        .with_dir("/etc/rhsm/facts", vec!["insights-client.facts"])
        .with_file("/etc/rhsm/facts/insights-client.facts", "{\"id\": 1}\n")
        .with_dir("/etc/alternatives", vec!["example.keytab"])
        .with_file(
            "/etc/alternatives/example.keytab",
            "text keytab gatemarker\n",
        )
        // dnf 4's layout: the list names no package, `history info` does.
        .with_command(
            "dnf history list --reverse",
            ok(
                "ID     | Command line | Date and time    | Action(s) | Altered\n\
                \x20    2 | remove       | 2024-02-01 10:00 | Removed   |    1\n\
                \x20    3 | remove       | 2024-02-02 10:00 | Removed   |    1\n",
            ),
        )
        .with_command(
            "dnf history info 2 3",
            ok("Transaction ID : 3\n\
                Packages Altered:\n\
                \x20   Removed example-1.0-1.el9.noarch @@System\n\
                -------------------------------------------------------------------------------\n\
                Transaction ID : 2\n\
                Packages Altered:\n\
                \x20   Removed insights-client-3.2.8-1.el9.noarch @@System\n"),
        );
    let rpm_state = RpmState::default();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("the inspector succeeds");
    let SectionData::Config(section) = output.section else {
        panic!("expected a config section");
    };
    let rows: Vec<(&str, &ConfigFileKind, Option<&str>)> = section
        .withheld
        .iter()
        .map(|w| (w.path.as_str(), &w.kind, w.package.as_deref()))
        .collect();
    assert_eq!(
        rows,
        vec![
            (
                "/etc/example.keytab.rpmsave",
                &ConfigFileKind::Orphaned,
                Some("example")
            ),
            (
                "/etc/rhsm/facts/insights-client.facts",
                &ConfigFileKind::Unowned,
                None
            ),
        ]
    );
    assert_eq!(
        section.withheld[0].member,
        MachineStateMember::KerberosKeytab
    );
    assert!(section.files.iter().all(|f| {
        f.path != "/etc/alternatives/example.keytab" && f.path != "/etc/example.keytab.rpmsave"
    }));
    assert!(!exec.was_read("/etc/alternatives/example.keytab"));
    assert!(!exec.was_read("/etc/example.keytab.rpmsave"));
    assert!(!exec.was_read("/etc/rhsm/facts/insights-client.facts"));
    assert_snapshot_validates(section);
}

/// rpm's copy of a member is screened as the member, by its own path or
/// the path a link resolves to, through any number of backup suffixes: a
/// withheld member's copy is withheld, a carriable member's is another
/// name for it. A copy of an ordinary file, and a name that is only a
/// suffix, are ordinary.
#[test]
fn the_gate_screens_rpm_copies_as_the_file_they_copy() {
    let exec = MockExecutor::new()
        .with_file("/etc/chrony.keys.rpmnew.rpmsave", "1 SHA1 HEX:00\n")
        .with_file("/etc/rndc.key.rpmorig", "key \"rndc\" {};\n")
        .with_link("/etc/myapp/rndc", "/etc/rndc.key.rpmorig")
        .with_file("/etc/hostname.rpmsave", "host1\n")
        .with_file("/etc/app.conf.rpmsave", "listen = 1\n")
        .with_file("/etc/.rpmsave", "x\n");
    let gate = ScreenedExecutor::new(&exec);
    let cases = [
        (
            "/etc/chrony.keys.rpmnew.rpmsave",
            Screened::Withheld(MachineStateMember::ServiceKey),
        ),
        (
            "/etc/myapp/rndc",
            Screened::Withheld(MachineStateMember::ServiceKey),
        ),
        (
            "/etc/hostname.rpmsave",
            Screened::CarriableAlias(CarriableMember::Hostname),
        ),
        ("/etc/app.conf.rpmsave", Screened::Ordinary),
        ("/etc/.rpmsave", Screened::Ordinary),
    ];
    for (path, expected) in cases {
        assert_eq!(gate.screen(path), expected, "{path}");
    }
}

/// Eight bytes, a whole DER EC private key (`SEQUENCE { INTEGER 1,
/// OCTET STRING 01 }`): any prefix long enough for a magic number can
/// hold one, which is why the magic-number read returns no bytes.
const SEC1_MINIMAL: &[u8] = &[0x30, 0x06, 0x02, 0x01, 0x01, 0x04, 0x01, 0x01];

/// The magic-number read refuses a withheld path and its hard link
/// unopened, refuses a FIFO without reading it, and answers for an
/// ordinary file with a [`FileMagic`] alone: an eight-byte key at an
/// ordinary path is `Other`, and no byte of it reaches the caller.
#[test]
fn the_magic_read_screens_the_path_and_returns_no_bytes() {
    let exec = host_with_key()
        .with_dir("/opt", vec!["app"])
        .with_dir("/opt/app", vec!["k", "fifo", "blob", "tool", "libv.a"])
        .with_hard_link("/opt/app/k", "/etc/pki/tls/private/server.key")
        .with_special_file("/opt/app/fifo")
        .with_file_bytes("/opt/app/blob", SEC1_MINIMAL)
        .with_file_bytes("/opt/app/tool", b"\x7fELF\x02\x01\x01\x00")
        .with_file_bytes("/opt/app/libv.a", b"!<arch>\n/   ");
    let gate = ScreenedExecutor::new(&exec);

    for path in ["/etc/pki/tls/private/server.key", "/opt/app/k"] {
        let err = gate
            .file_magic(Path::new(path), FinalLink::Follow)
            .expect_err("withheld");
        assert_eq!(
            refusal(&err),
            Some(MachineStateMember::PrivateKeyFile),
            "{path}"
        );
        assert!(!exec.was_read(path), "{path}");
    }
    let err = gate
        .file_magic(Path::new("/opt/app/fifo"), FinalLink::Follow)
        .expect_err("a FIFO");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!exec.was_read("/opt/app/fifo"));
    for (path, magic) in [
        ("/opt/app/blob", FileMagic::Other),
        ("/opt/app/tool", FileMagic::Elf),
        ("/opt/app/libv.a", FileMagic::ArArchive),
    ] {
        assert_eq!(
            gate.file_magic(Path::new(path), FinalLink::Follow).unwrap(),
            magic,
            "{path}"
        );
    }
}

/// Another file takes an ordinary path between the gate's screen of it
/// and the open: a FIFO, the withheld key, the hostname. The gate checks
/// the file it opened, not the path it screened, so the FIFO is refused
/// without a read or a wait, and the key and hostname are refused as
/// their members, unread.
#[test]
fn the_magic_read_screens_the_file_it_opens() {
    const ELF: &[u8] = b"\x7fELF\x02\x01\x01\x00";
    let exec = host_with_key()
        .with_file("/etc/hostname", "host1\n")
        .with_dir("/srv", vec!["pipe"])
        .with_special_file("/srv/pipe")
        .with_dir("/opt", vec!["app"])
        .with_dir("/opt/app", vec!["fifo", "key", "name"])
        .with_file_bytes("/opt/app/fifo", ELF)
        .with_file_bytes("/opt/app/key", ELF)
        .with_file_bytes("/opt/app/name", ELF)
        .with_swap_at_open("/opt/app/fifo", "/srv/pipe")
        .with_swap_at_open("/opt/app/key", "/etc/pki/tls/private/server.key")
        .with_swap_at_open("/opt/app/name", "/etc/hostname");
    let gate = ScreenedExecutor::new(&exec);

    let cases = [
        ("/opt/app/fifo", None),
        ("/opt/app/key", Some(MachineStateMember::PrivateKeyFile)),
        (
            "/opt/app/name",
            Some(MachineStateMember::Carriable(CarriableMember::Hostname)),
        ),
    ];
    for (path, member) in cases {
        assert_eq!(gate.screen(path), Screened::Ordinary, "{path}");
        let err = gate
            .file_magic(Path::new(path), FinalLink::Follow)
            .expect_err("swapped");
        assert_eq!(refusal(&err), member, "{path}");
        if member.is_none() {
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{path}");
        }
        assert!(!exec.was_read(path), "{path}: {:?}", exec.read_log());
    }
    assert!(!exec.was_read("/etc/pki/tls/private/server.key"));
    assert!(!exec.was_read("/etc/hostname"));
}

/// The byte read refuses what `read_file` refuses, by path, alias, inode
/// and content, and reads nothing it refuses by path or inode; a file over
/// `max` is an error, never a truncated read; a FIFO is not opened; and a
/// file that is not UTF-8, which `read_file` cannot return, comes back
/// byte for byte.
#[test]
fn read_file_bytes_gated() {
    const NOT_UTF8: &[u8] = b"BZh91AY&SY\xff\x00\x80";
    let exec = host_with_key()
        .with_link("/etc/myapp/id", "/etc/machine-id")
        .with_hard_link("/opt/app/k", "/etc/pki/tls/private/server.key")
        .with_file("/opt/app/creds.pem", KEY)
        .with_file_bytes("/opt/app/kt", &[0x05, 0x02, 0xff, 0x00, 0x41])
        .with_file_bytes("/etc/myapp/client.der", DER_KEY)
        .with_file_bytes("/etc/myapp/trust.p12", TRUSTSTORE)
        .with_file_bytes("/opt/app/blob.cil", NOT_UTF8)
        .with_special_file("/opt/app/fifo");
    let gate = ScreenedExecutor::new(&exec);
    const MAX: usize = 4096;

    for path in [
        "/etc/pki/tls/private/server.key",
        "/etc/myapp/id",
        "/opt/app/k",
        "/opt/app/creds.pem",
        "/opt/app/kt",
        "/etc/myapp/client.der",
        "/etc/myapp/trust.p12",
    ] {
        let by_text = gate.read_file(Path::new(path)).expect_err(path);
        let by_bytes = gate.read_file_bytes(Path::new(path), MAX).expect_err(path);
        assert!(refusal(&by_bytes).is_some(), "{path}: {by_bytes}");
        assert_eq!(refusal(&by_bytes), refusal(&by_text), "{path}");
        assert!(!by_bytes.to_string().contains("gatemarker"), "{path}");
    }
    for path in [
        "/etc/pki/tls/private/server.key",
        "/etc/myapp/id",
        "/opt/app/k",
    ] {
        assert!(!exec.was_read(path), "{path} was opened");
    }

    let err = gate
        .read_file_bytes(Path::new("/opt/app/fifo"), MAX)
        .expect_err("a FIFO");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!exec.was_read("/opt/app/fifo"));

    let blob = Path::new("/opt/app/blob.cil");
    assert!(gate.read_file(blob).is_err(), "read_file returns text only");
    assert_eq!(gate.read_file_bytes(blob, MAX).unwrap(), NOT_UTF8);
    assert_eq!(
        gate.read_file_bytes(blob, NOT_UTF8.len()).unwrap(),
        NOT_UTF8
    );
    let err = gate
        .read_file_bytes(blob, NOT_UTF8.len() - 1)
        .expect_err("one byte over");
    assert_eq!(err.kind(), std::io::ErrorKind::FileTooLarge);
    assert_eq!(refusal(&err), None);
}

/// The gate's whole-file NSS read is bounded by the read's own size cap:
/// an SQLite file under `/etc` over the cap is not read to its end (not
/// streamed at all) for the credential check, and gets the read's size
/// error, as it did before the gate read NSS files whole. Its marker sits
/// at its end, where only a read to EOF would find it, and the file is
/// text, so no other check names it first.
#[test]
fn an_sqlite_file_over_the_read_cap_is_not_streamed() {
    const PATH: &str = "/etc/myapp/big.db";
    let mut big = b"SQLite format 3\0".to_vec();
    big.resize(100, 0);
    big[16..18].copy_from_slice(&4096u16.to_be_bytes());
    big[59] = 1;
    big.resize(READ_FILE_SIZE_CAP as usize + 1, b'x');
    big.extend_from_slice(b"tablenssPrivate");
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["myapp"])
        .with_dir("/etc/myapp", vec!["big.db"])
        .with_file_bytes(PATH, &big);
    let gate = ScreenedExecutor::new(&exec);

    let err = gate.read_file(Path::new(PATH)).expect_err("over the cap");
    assert_eq!(refusal(&err), None, "{err}");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("size cap"), "{err}");
    let streamed: usize = exec
        .read_log()
        .iter()
        .filter(|r| r.path == PATH && r.kind == ReadKind::Opened)
        .map(|r| r.bytes)
        .sum();
    assert_eq!(streamed, 0, "the credential check read the file");
}

/// An SQLite write-ahead log or shared-memory file is withheld as its
/// database is. The fixtures are real (`testdata/keystores/README`): the
/// `key4.db-wal` holds the one private-key row its `key4.db` does not,
/// and by its own bytes it is no credential, so only its database names
/// it. A certificate database's and an ordinary database's companions
/// ship. A `key4.db` companion beside no database is withheld by its
/// name; any other companion beside no database, a renamed key log
/// included, is judged by its own bytes and ships. A database that
/// cannot be checked leaves its companion unchecked.
#[test]
fn an_sqlite_companion_file_is_withheld_as_its_database() {
    const KEY4: &[u8] = include_bytes!("../../core/testdata/keystores/wal/key4.db");
    const KEY4_WAL: &[u8] = include_bytes!("../../core/testdata/keystores/wal/key4.db-wal");
    const KEY4_SHM: &[u8] = include_bytes!("../../core/testdata/keystores/wal/key4.db-shm");
    const CERT9: &[u8] = include_bytes!("../../core/testdata/keystores/wal/cert9.db");
    const CERT9_WAL: &[u8] = include_bytes!("../../core/testdata/keystores/wal/cert9.db-wal");
    const APP: &[u8] = include_bytes!("../../core/testdata/keystores/wal/app.db");
    const APP_WAL: &[u8] = include_bytes!("../../core/testdata/keystores/wal/app.db-wal");
    assert_eq!(
        inspectah_core::machine_state::payload_credential(&mut &KEY4_WAL[..]).unwrap(),
        None,
        "the log alone is not recognized"
    );
    let exec = MockExecutor::new()
        .with_file_bytes("/opt/nssdb/key4.db", KEY4)
        .with_file_bytes("/opt/nssdb/key4.db-wal", KEY4_WAL)
        .with_file_bytes("/opt/nssdb/key4.db-shm", KEY4_SHM)
        .with_file_bytes("/opt/nssdb/cert9.db", CERT9)
        .with_file_bytes("/opt/nssdb/cert9.db-wal", CERT9_WAL)
        .with_file_bytes("/opt/app/app.db", APP)
        .with_file_bytes("/opt/app/app.db-wal", APP_WAL)
        .with_file_bytes("/opt/orphan/key4.db-wal", KEY4_WAL)
        .with_file_bytes("/opt/orphan/key4.db-shm", KEY4_SHM)
        .with_file_bytes("/opt/orphan/cert9.db-wal", CERT9_WAL)
        .with_file_bytes("/opt/orphan/renamed.db-wal", KEY4_WAL)
        .with_file_bytes("/opt/orphan/key4.db-wal.bak", KEY4_WAL)
        .with_file_bytes("/opt/locked/key4.db-wal", KEY4_WAL)
        .with_file_error("/opt/locked/key4.db", std::io::ErrorKind::PermissionDenied);
    let gate = ScreenedExecutor::new(&exec);
    let key = Screened::Withheld(MachineStateMember::PrivateKeyFile);
    let cases: &[(&str, Screened)] = &[
        ("/opt/nssdb/key4.db", key),
        ("/opt/nssdb/key4.db-wal", key),
        ("/opt/nssdb/key4.db-shm", key),
        ("/opt/nssdb/cert9.db", Screened::Ordinary),
        ("/opt/nssdb/cert9.db-wal", Screened::Ordinary),
        ("/opt/app/app.db", Screened::Ordinary),
        ("/opt/app/app.db-wal", Screened::Ordinary),
        ("/opt/orphan/key4.db-wal", key),
        ("/opt/orphan/key4.db-shm", key),
        ("/opt/orphan/cert9.db-wal", Screened::Ordinary),
        ("/opt/orphan/renamed.db-wal", Screened::Ordinary),
        ("/opt/orphan/key4.db-wal.bak", Screened::Ordinary),
    ];
    for (path, want) in cases {
        assert_eq!(gate.screen_payload(path).unwrap(), *want, "{path}");
    }
    let err = gate
        .screen_payload("/opt/locked/key4.db-wal")
        .expect_err("its database cannot be checked");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
}

/// The magic that opens an SQLite rollback journal's header.
const JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
/// The sector size the constructed journals declare, which is where the
/// first page record starts.
const JOURNAL_SECTOR: usize = 512;
/// The page size of `testdata/keystores/key4.db`.
const KEY4_PAGE: usize = 4096;
/// The page of `testdata/keystores/key4.db` that is the root of its
/// `nssPrivate` table, holding the one private-key row.
const KEY4_PRIVATE_PAGE: u32 = 2;

/// A rollback journal of `database` holding one page record, the
/// `page`th page's original content, laid out as SQLite's file format
/// gives it: a header (magic, record count, checksum nonce, the
/// database's size in pages, sector size, page size) padded to a sector,
/// then the page number, the page and its checksum. `zeroed` zeroes the
/// header, as `journal_mode=PERSIST` leaves a journal after a commit,
/// with the records still in it.
fn rollback_journal(database: &[u8], page: u32, zeroed: bool) -> Vec<u8> {
    let nonce: u32 = 0x5eed_1e55;
    let pages = u32::try_from(database.len() / KEY4_PAGE).expect("the fixture is small");
    let mut journal = Vec::new();
    if zeroed {
        journal.resize(JOURNAL_SECTOR, 0);
    } else {
        journal.extend_from_slice(&JOURNAL_MAGIC);
        for field in [1, nonce, pages, JOURNAL_SECTOR as u32, KEY4_PAGE as u32] {
            journal.extend_from_slice(&field.to_be_bytes());
        }
        journal.resize(JOURNAL_SECTOR, 0);
    }
    let start = (page as usize - 1) * KEY4_PAGE;
    let content = &database[start..start + KEY4_PAGE];
    let checksum = (1..=KEY4_PAGE / 200).fold(nonce, |sum, i| {
        sum.wrapping_add(u32::from(content[KEY4_PAGE - 200 * i]))
    });
    journal.extend_from_slice(&page.to_be_bytes());
    journal.extend_from_slice(content);
    journal.extend_from_slice(&checksum.to_be_bytes());
    journal
}

/// An SQLite rollback journal is withheld as its database is. Each
/// journal here is constructed, not captured from a host: it holds the
/// page of a real `key4.db` (`testdata/keystores/README`) that carries
/// the private-key row, as a journal holds it while that page is being
/// replaced, after an interrupted transaction, or under a persistent
/// journal mode with its header zeroed. By its own bytes it is no
/// credential, so only its database names it. A certificate database's
/// journal ships, a `key4.db-journal` beside no database is withheld by
/// its name, and a database that cannot be checked leaves its journal
/// unchecked.
#[test]
fn an_sqlite_rollback_journal_is_withheld_as_its_database() {
    const KEY4: &[u8] = include_bytes!("../../core/testdata/keystores/key4.db");
    const CERT9: &[u8] = include_bytes!("../../core/testdata/keystores/cert9.db");
    let hot = rollback_journal(KEY4, KEY4_PRIVATE_PAGE, false);
    let persisted = rollback_journal(KEY4, KEY4_PRIVATE_PAGE, true);
    for journal in [&hot, &persisted] {
        assert_eq!(
            inspectah_core::machine_state::payload_credential(&mut &journal[..]).unwrap(),
            None,
            "the journal alone is not recognized"
        );
    }
    let exec = MockExecutor::new()
        .with_file_bytes("/opt/nssdb/key4.db", KEY4)
        .with_file_bytes("/opt/nssdb/key4.db-journal", &hot)
        .with_file_bytes("/opt/persist/key4.db", KEY4)
        .with_file_bytes("/opt/persist/key4.db-journal", &persisted)
        .with_file_bytes("/opt/nssdb/cert9.db", CERT9)
        .with_file_bytes("/opt/nssdb/cert9.db-journal", &hot)
        .with_file_bytes("/opt/orphan/key4.db-journal", &hot)
        .with_file_bytes("/opt/locked/key4.db-journal", &hot)
        .with_file_error("/opt/locked/key4.db", std::io::ErrorKind::PermissionDenied);
    let gate = ScreenedExecutor::new(&exec);
    let key = Screened::Withheld(MachineStateMember::PrivateKeyFile);
    let cases: &[(&str, Screened)] = &[
        ("/opt/nssdb/key4.db-journal", key),
        ("/opt/persist/key4.db-journal", key),
        ("/opt/nssdb/cert9.db-journal", Screened::Ordinary),
        ("/opt/orphan/key4.db-journal", key),
    ];
    for (path, want) in cases {
        assert_eq!(gate.screen_payload(path).unwrap(), *want, "{path}");
    }
    let err = gate
        .screen_payload("/opt/locked/key4.db-journal")
        .expect_err("its database cannot be checked");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
}

/// Collect case 31, the collect half: a hard link in `/opt` to a private
/// key is a withheld unmanaged row, in no `items` entry; its neighbour is
/// an item.
#[test]
fn the_unmanaged_walk_withholds_a_hard_link_to_a_key() {
    let stat = ExecResult {
        stdout: "12 1700000000\n".into(),
        exit_code: 0,
        ..Default::default()
    };
    let exec = host_with_key()
        .with_dir("/opt", vec!["app"])
        .with_dir("/opt/app", vec!["k", "app.conf"])
        .with_hard_link("/opt/app/k", "/etc/pki/tls/private/server.key")
        .with_file("/opt/app/app.conf", "a = 1\n")
        .with_dir("/srv", vec![])
        .with_dir("/usr/local", vec![])
        .with_command("stat -c %s %Y /opt/app/app.conf", stat.clone())
        .with_command("stat -c %s %Y /opt/app/k", stat)
        .with_command(
            "rpm --query --all --qf [%{FILESTATES} %{FILENAMES}\\n]",
            ok("0 /usr/bin/bash\n"),
        )
        .with_command("file -b /opt/app/app.conf", ok("ASCII text\n"));
    let gate = ScreenedExecutor::new(&exec);
    let section = scan_unmanaged_files(
        &gate,
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    let items: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
    assert_eq!(items, vec!["/opt/app/app.conf"]);
    assert_eq!(section.total_count, 1);
    assert_eq!(section.withheld.len(), 1);
    assert_eq!(section.withheld[0].path, "/opt/app/k");
    assert_eq!(
        section.withheld[0].member,
        MachineStateMember::PrivateKeyFile
    );
    assert!(!exec.was_read("/opt/app/k"));
    assert!(
        !exec
            .command_log()
            .iter()
            .any(|c| c.contains("/opt/app/k")
                && (c.starts_with("sha256sum") || c.starts_with("stat"))),
        "{:?}",
        exec.command_log()
    );

    let snap = InspectionSnapshot {
        unmanaged_files: Some(section),
        ..InspectionSnapshot::new()
    };
    validate(&snap).expect("the snapshot validates");
}

fn assert_snapshot_validates(config: ConfigSection) {
    let snap = InspectionSnapshot {
        config: Some(config),
        ..InspectionSnapshot::new()
    };
    validate(&snap).expect("a collector-produced snapshot validates");
}

const CERT: &str = "-----BEGIN CERTIFICATE-----\nMIIBcertmarker\n-----END CERTIFICATE-----\n";

/// The inventory follows directory links below a rule's directory and
/// keeps the rule's spelling: a certificate-only file in a directory that
/// `/etc/pki/consumer/linked` links to is a consumer member by inode, and
/// registration JSON reached through `/etc/insights-client/.state` is
/// Insights state. A link back up the tree ends the walk there. A tree
/// deeper than eight directories is listed to its bottom, so a hard link
/// to its deepest file is withheld. Neither physical file is opened.
#[test]
fn the_inventory_follows_directory_links_and_deep_trees() {
    let deep = "/etc/pki/entitlement/a/b/c/d/e/f/g/h/i/j";
    let mut exec = MockExecutor::new()
        .with_dir("/etc", vec!["pki", "insights-client", "myapp"])
        .with_dir("/etc/pki", vec!["consumer", "entitlement"])
        .with_dir("/etc/pki/consumer", vec!["linked"])
        .with_link("/etc/pki/consumer/linked", "/etc/myapp/consumer")
        .with_dir("/etc/myapp", vec!["consumer", "state", "ent.json"])
        .with_dir("/etc/myapp/consumer", vec!["cert.pem", "up"])
        .with_file("/etc/myapp/consumer/cert.pem", CERT)
        .with_link("/etc/myapp/consumer/up", "/etc/pki/consumer")
        .with_dir("/etc/insights-client", vec![".state"])
        .with_link("/etc/insights-client/.state", "/etc/myapp/state")
        .with_dir("/etc/myapp/state", vec!["registration.json"])
        .with_file(
            "/etc/myapp/state/registration.json",
            "{\"machine_id\": \"abc\"}\n",
        )
        .with_hard_link("/etc/myapp/ent.json", &format!("{deep}/ent.json"));
    let mut parent = "/etc/pki/entitlement".to_string();
    for name in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"] {
        exec = exec.with_dir(&parent, vec![name]);
        parent = format!("{parent}/{name}");
    }
    let exec = exec
        .with_dir(deep, vec!["ent.json"])
        .with_file(&format!("{deep}/ent.json"), "{\"entitlement\": 1}\n");
    let gate = ScreenedExecutor::new(&exec);
    assert_eq!(gate.gap(), None);
    for (path, member) in [
        (
            "/etc/myapp/consumer/cert.pem",
            MachineStateMember::RhsmConsumer,
        ),
        (
            "/etc/myapp/state/registration.json",
            MachineStateMember::InsightsState,
        ),
        ("/etc/myapp/ent.json", MachineStateMember::RhsmEntitlement),
    ] {
        assert_eq!(gate.screen(path), Screened::Withheld(member), "{path}");
        let err = gate.read_file(Path::new(path)).expect_err("refused");
        assert_eq!(refusal(&err), Some(member), "{path}");
        assert!(!exec.was_read(path), "{path} was opened");
    }
}

/// The layout of two private bind mounts of one directory under
/// `/etc/insights-client`, `.a` first and `.b` second, with a file bind
/// mount over `registration.json` that only `.b` shows. Both views have
/// `/srv/view`'s inode; making real mounts takes root, so the mock models
/// them: each view lists its own entries and has its own mount id, and
/// the file mount is a second name for `/etc/myapp/registration.json`.
fn bind_views() -> MockExecutor {
    MockExecutor::new()
        .with_dir("/etc", vec!["insights-client", "myapp"])
        .with_dir("/etc/insights-client", vec![".a", ".b"])
        .with_dir("/srv/view", vec!["registration.json"])
        .with_file("/srv/view/registration.json", "{}\n")
        .with_bind_mount("/etc/insights-client/.a", "/srv/view", 2)
        .with_dir("/etc/insights-client/.a", vec!["registration.json"])
        .with_hard_link(
            "/etc/insights-client/.a/registration.json",
            "/srv/view/registration.json",
        )
        .with_bind_mount("/etc/insights-client/.b", "/srv/view", 3)
        .with_dir("/etc/insights-client/.b", vec!["registration.json"])
        .with_hard_link(
            "/etc/insights-client/.b/registration.json",
            "/etc/myapp/registration.json",
        )
        .with_dir("/etc/myapp", vec!["registration.json"])
        .with_file(
            "/etc/myapp/registration.json",
            "{\"machine_id\": \"abc\"}\n",
        )
}

/// One directory on two mounts is two listings: the inventory reuses a
/// listing only for the same directory on the same mount, so the
/// registration file only the later bind view shows is withheld under
/// its own path, and never opened. Where mount ids cannot be read, no
/// listing is reused: the views are both listed, and a link cycle ends
/// at the depth limit, as a gap that stops the scan.
#[test]
fn bind_views_of_one_directory_are_listed_by_mount() {
    for host in [bind_views(), bind_views().with_mount_ids_unknown()] {
        let gate = ScreenedExecutor::new(&host);
        assert_eq!(gate.gap(), None);
        assert_eq!(
            gate.screen("/etc/myapp/registration.json"),
            Screened::Withheld(MachineStateMember::InsightsState)
        );
        let err = gate
            .read_file(Path::new("/etc/myapp/registration.json"))
            .expect_err("refused");
        assert_eq!(refusal(&err), Some(MachineStateMember::InsightsState));
        assert!(!host.was_read("/etc/myapp/registration.json"));
    }

    let cycle = MockExecutor::new()
        .with_dir("/etc/insights-client", vec![".state", "registration.json"])
        .with_link("/etc/insights-client/.state", "/etc/insights-client")
        .with_file("/etc/insights-client/registration.json", "{}\n");
    assert_eq!(ScreenedExecutor::new(&cycle).gap(), None);
    let unknown = cycle.with_mount_ids_unknown();
    let gate = ScreenedExecutor::new(&unknown);
    let gap = gate
        .gap()
        .expect("a cycle with no mount ids ends at the depth limit");
    assert!(
        gap.dir.starts_with("/etc/insights-client/.state/.state"),
        "{gap}"
    );
}

/// Where the inventory cannot be completed, the gate fails closed: a tree
/// deeper than the screen follows, a name that is not UTF-8 where a rule
/// could match it, and a directory that cannot be listed in full each
/// leave a gap naming the directory, and the gate then withholds every
/// path. A name that is not UTF-8 where no rule can match leaves none,
/// and a literal U+FFFD is an ordinary name.
#[test]
fn an_incomplete_inventory_leaves_a_gap_and_withholds_everything() {
    let too_deep = || {
        let mut exec = MockExecutor::new().with_dir("/etc/pki/tls/private", vec!["d0"]);
        let mut parent = "/etc/pki/tls/private".to_string();
        for depth in 0..40 {
            let dir = format!("{parent}/d{depth}");
            let next = format!("d{}", depth + 1);
            exec = exec.with_dir(&dir, vec![next.as_str()]);
            parent = dir;
        }
        exec
    };
    let not_utf8 = || {
        MockExecutor::new()
            .with_dir("/etc/pki/tls/private", vec![])
            .with_raw_dir_entry("/etc/pki/tls/private", b"key\xff.pem")
    };
    let unlistable = || {
        MockExecutor::new()
            .with_dir("/etc/pki/entitlement", vec!["1.pem"])
            .with_dir_iteration_error("/etc/pki/entitlement", std::io::ErrorKind::PermissionDenied)
    };
    let cases: [(&str, &dyn Fn() -> MockExecutor, &str); 3] = [
        ("too deep", &too_deep, "/etc/pki/tls/private/d0/d1"),
        ("not UTF-8", &not_utf8, "/etc/pki/tls/private"),
        ("unlistable", &unlistable, "/etc/pki/entitlement"),
    ];
    for (name, host, dir) in cases {
        let exec = host().with_file("/etc/myapp/app.conf", "a = 1\n");
        let gate = ScreenedExecutor::new(&exec);
        let gap = gate.gap().unwrap_or_else(|| panic!("{name}: a gap"));
        assert!(gap.dir.starts_with(dir), "{name}: {gap}");
        assert!(gap.to_string().contains("re-run the scan"), "{name}: {gap}");
        assert!(
            matches!(gate.screen("/etc/myapp/app.conf"), Screened::Withheld(_)),
            "{name}"
        );
        assert!(
            gate.read_file(Path::new("/etc/myapp/app.conf")).is_err(),
            "{name}"
        );
        assert!(!exec.was_read("/etc/myapp/app.conf"), "{name}");
    }

    // A name that is not UTF-8 is judged by its bytes: under
    // `krb5.keytab.d` the glob takes any name; directly under `/etc` a
    // Latin-1 name cannot spell the `krb5.keytab.` stem; a literal U+FFFD
    // is an ordinary UTF-8 name, statted and recorded like any other.
    let matching = MockExecutor::new()
        .with_dir("/etc", vec!["krb5.keytab.d"])
        .with_raw_dir_entry("/etc", b"\xe9quipe.conf")
        .with_dir("/etc/krb5.keytab.d", vec![])
        .with_raw_dir_entry("/etc/krb5.keytab.d", b"k\xff");
    let gate = ScreenedExecutor::new(&matching);
    let gap = gate.gap().expect("the name under krb5.keytab.d can match");
    assert_eq!(gap.dir, "/etc/krb5.keytab.d");
    let unrelated = MockExecutor::new()
        .with_dir("/etc", vec!["app.conf"])
        .with_raw_dir_entry("/etc", b"\xe9quipe.conf")
        .with_file("/etc/app.conf", "a = 1\n");
    let gate = ScreenedExecutor::new(&unrelated);
    assert_eq!(gate.gap(), None);
    assert_eq!(gate.screen("/etc/app.conf"), Screened::Ordinary);
    let literal = MockExecutor::new()
        .with_dir("/etc/pki/tls/private", vec!["key\u{FFFD}.pem"])
        .with_file("/etc/pki/tls/private/key\u{FFFD}.pem", KEY)
        .with_hard_link("/opt/app/k", "/etc/pki/tls/private/key\u{FFFD}.pem");
    let gate = ScreenedExecutor::new(&literal);
    assert_eq!(gate.gap(), None);
    assert_eq!(
        gate.screen("/opt/app/k"),
        Screened::Withheld(MachineStateMember::PrivateKeyFile)
    );
}

/// A name that is not UTF-8 leaves a gap only where the rule could match
/// that entry: a regular file only when its whole path matches, a
/// directory when a path below it could. Under `/etc/cockpit/ws-certs.d`,
/// whose rule is `*.key`, a certificate and a readme with Latin-1 names
/// leave none; a file whose name ends `.key` and any directory there do.
/// Directly under `/etc`, a directory cannot spell the `krb5.keytab.`
/// stem, so it leaves none.
#[test]
fn a_raw_name_leaves_a_gap_only_where_the_entry_could_match() {
    let certs = "/etc/cockpit/ws-certs.d";
    let cases: [(&str, MockExecutor, Option<&str>); 6] = [
        (
            "Latin-1 certificate",
            MockExecutor::new()
                .with_dir(certs, vec![])
                .with_raw_dir_entry(certs, b"caf\xe9.crt"),
            None,
        ),
        (
            "readme",
            MockExecutor::new()
                .with_dir(certs, vec![])
                .with_raw_dir_entry(certs, b"README\xff.txt"),
            None,
        ),
        (
            "key",
            MockExecutor::new()
                .with_dir(certs, vec![])
                .with_raw_dir_entry(certs, b"caf\xe9.key"),
            Some(certs),
        ),
        (
            "directory below a wildcard",
            MockExecutor::new()
                .with_dir(certs, vec![])
                .with_raw_subdir(certs, b"old\xe9"),
            Some(certs),
        ),
        (
            "directory under /etc",
            MockExecutor::new()
                .with_dir("/etc", vec![])
                .with_raw_subdir("/etc", b"\xe9quipe.d"),
            None,
        ),
        (
            "file under a keytab directory",
            MockExecutor::new()
                .with_dir("/etc", vec!["krb5.keytab.d"])
                .with_dir("/etc/krb5.keytab.d", vec![])
                .with_raw_dir_entry("/etc/krb5.keytab.d", b"k\xff"),
            Some("/etc/krb5.keytab.d"),
        ),
    ];
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(name, host, want)| {
            let gate = ScreenedExecutor::new(host);
            let got = gate.gap().map(|g| g.dir.clone());
            (got.as_deref() != *want).then(|| format!("{name}: gap {got:?}, want {want:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A host whose `/` is a directory on disk: host paths map below `root`,
/// and links resolve on disk, so the inventory lists real directory
/// entries with their raw names. Runs no commands.
struct RootedHost {
    root: std::path::PathBuf,
}

impl RootedHost {
    fn new(root: &Path) -> Self {
        Self {
            root: root.canonicalize().expect("the temp root resolves"),
        }
    }

    fn on_disk(&self, path: &Path) -> std::path::PathBuf {
        self.root.join(path.strip_prefix("/").unwrap_or(path))
    }
}

// A test host over a temp directory: it opens files on disk on purpose.
#[allow(clippy::disallowed_methods)]
impl Executor for RootedHost {
    fn run(&self, _cmd: &str, _args: &[&str]) -> ExecResult {
        ExecResult {
            exit_code: 127,
            ..Default::default()
        }
    }

    fn run_with_timeout(
        &self,
        cmd: &str,
        args: &[&str],
        _timeout: std::time::Duration,
    ) -> ExecResult {
        self.run(cmd, args)
    }

    fn run_with_line_callback(
        &self,
        cmd: &str,
        args: &[&str],
        _on_stderr_line: &mut dyn FnMut(&str),
    ) -> ExecResult {
        self.run(cmd, args)
    }

    fn read_file(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(self.on_disk(path))
    }

    fn read_file_bytes(&self, path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
        inspectah_core::traits::executor::read_capped(std::fs::File::open(self.on_disk(path))?, max)
    }

    fn file_magic(
        &self,
        _path: &Path,
        _links: FinalLink,
    ) -> std::io::Result<inspectah_core::traits::executor::FileMagic> {
        unimplemented!("the inventory does not read a magic number")
    }

    fn file_exists(&self, path: &Path) -> bool {
        self.on_disk(path).exists()
    }

    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<String>> {
        self.read_dir_strict(path)
    }

    fn read_dir_strict(&self, path: &Path) -> std::io::Result<Vec<String>> {
        std::fs::read_dir(self.on_disk(path))?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect()
    }

    fn read_link(&self, path: &Path) -> std::io::Result<String> {
        Ok(std::fs::read_link(self.on_disk(path))?
            .to_string_lossy()
            .into_owned())
    }

    fn file_kind(
        &self,
        _path: &Path,
    ) -> std::io::Result<inspectah_core::traits::executor::FileKind> {
        unimplemented!("the inventory does not ask a file's kind")
    }

    fn host_root(&self) -> &Path {
        Path::new("/")
    }

    fn resolve_final_target(&self, path: &Path) -> std::io::Result<std::path::PathBuf> {
        let resolved = self.on_disk(path).canonicalize()?;
        let inside = resolved.strip_prefix(&self.root).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "a link out of the root")
        })?;
        Ok(Path::new("/").join(inside))
    }

    fn file_metadata(
        &self,
        path: &Path,
    ) -> std::io::Result<inspectah_core::traits::executor::FileMetadata> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(self.on_disk(path))?;
        Ok(inspectah_core::traits::executor::FileMetadata {
            mode: meta.mode(),
            size: meta.size(),
            dev: meta.dev(),
            ino: meta.ino(),
            nlink: meta.nlink(),
            uid: meta.uid(),
            gid: meta.gid(),
        })
    }

    fn symlink_metadata(
        &self,
        _path: &Path,
    ) -> std::io::Result<inspectah_core::traits::executor::FileMetadata> {
        unimplemented!("the inventory does not lstat a path")
    }
}

#[allow(clippy::disallowed_methods)]
impl inspectah_core::traits::executor::HostRead for RootedHost {
    fn read_head(&self, path: &Path, n: usize) -> std::io::Result<Vec<u8>> {
        use std::io::Read;
        let mut head = Vec::new();
        std::fs::File::open(self.on_disk(path))?
            .take(n as u64)
            .read_to_end(&mut head)?;
        Ok(head)
    }

    fn open_regular(
        &self,
        _path: &Path,
        _links: FinalLink,
    ) -> std::io::Result<(
        inspectah_core::traits::executor::FileMetadata,
        Box<dyn std::io::Read + '_>,
    )> {
        unimplemented!("the inventory does not open a file to read its magic number")
    }

    fn read_dir_raw(&self, path: &Path) -> std::io::Result<Vec<std::ffi::OsString>> {
        std::fs::read_dir(self.on_disk(path))?
            .map(|e| e.map(|e| e.file_name()))
            .collect()
    }

    fn open_read(&self, path: &Path) -> std::io::Result<Box<dyn std::io::Read + '_>> {
        Ok(Box::new(std::fs::File::open(self.on_disk(path))?))
    }

    /// A temp directory holds no mounts: one id for every path in it.
    fn mount_id(&self, _path: &Path) -> Option<u64> {
        Some(TEMP_ROOT_MOUNT)
    }
}

/// The one mount a [`RootedHost`]'s temp directory is on.
const TEMP_ROOT_MOUNT: u64 = 1;

/// Writes `content` at the host path `path` below `root`.
fn put(root: &Path, path: &str, content: &[u8]) {
    let on_disk = root.join(path.trim_start_matches('/'));
    std::fs::create_dir_all(on_disk.parent().expect("a parent")).expect("the parent is made");
    std::fs::write(on_disk, content).expect("the file is written");
}

/// On disk, a literal U+FFFD in a name is an ordinary UTF-8 name: the
/// key file holding one is listed, statted and recorded, so a hard link
/// to it elsewhere is withheld, and no gap is left. And the self-link
/// case: `/etc/insights-client/.state -> .` makes `registration.json`
/// there a member, so its hard link in `/etc/myapp` is withheld.
#[test]
fn the_inventory_lists_real_directories_by_their_entries() {
    let tmp = tempfile::tempdir().expect("a host root");
    let root = tmp.path();
    put(root, "/etc/pki/tls/private/key\u{FFFD}.pem", KEY.as_bytes());
    put(
        root,
        "/etc/insights-client/registration.json",
        b"{\"machine_id\": 1}\n",
    );
    put(root, "/etc/app.conf", b"a = 1\n");
    std::fs::create_dir_all(root.join("opt/app")).unwrap();
    std::fs::hard_link(
        root.join("etc/pki/tls/private/key\u{FFFD}.pem"),
        root.join("opt/app/k"),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("etc/myapp")).unwrap();
    std::fs::hard_link(
        root.join("etc/insights-client/registration.json"),
        root.join("etc/myapp/registration.json"),
    )
    .unwrap();
    std::os::unix::fs::symlink(".", root.join("etc/insights-client/.state")).unwrap();

    let host = RootedHost::new(root);
    let gate = ScreenedExecutor::new(&host);
    assert_eq!(gate.gap(), None);
    assert_eq!(
        gate.screen("/opt/app/k"),
        Screened::Withheld(MachineStateMember::PrivateKeyFile)
    );
    assert_eq!(
        gate.screen("/etc/myapp/registration.json"),
        Screened::Withheld(MachineStateMember::InsightsState)
    );
    assert_eq!(gate.screen("/etc/app.conf"), Screened::Ordinary);
}

/// On disk, with names that are not UTF-8 (Linux only: macOS file
/// systems refuse such names with `EILSEQ`): a Latin-1 name directly
/// under `/etc`, which cannot spell the `krb5.keytab.` stem, leaves no
/// gap and the scan's gate reads on; a name that is not UTF-8 below a
/// rule that takes any name leaves a gap at its directory, and the gate
/// then withholds everything.
#[cfg(target_os = "linux")]
#[test]
fn raw_names_on_disk_leave_a_gap_only_where_a_rule_could_match() {
    use std::os::unix::ffi::OsStrExt;
    let unrelated = tempfile::tempdir().expect("a host root");
    let etc = unrelated.path().join("etc");
    std::fs::create_dir_all(&etc).unwrap();
    std::fs::write(
        etc.join(std::ffi::OsStr::from_bytes(b"\xe9quipe.conf")),
        "x = 1\n",
    )
    .unwrap();
    put(unrelated.path(), "/etc/app.conf", b"a = 1\n");
    let host = RootedHost::new(unrelated.path());
    let gate = ScreenedExecutor::new(&host);
    assert_eq!(gate.gap(), None);
    assert_eq!(gate.screen("/etc/app.conf"), Screened::Ordinary);
    assert_eq!(
        gate.read_file(Path::new("/etc/app.conf")).unwrap(),
        "a = 1\n"
    );

    let matching = tempfile::tempdir().expect("a host root");
    let private = matching.path().join("etc/pki/tls/private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(
        private.join(std::ffi::OsStr::from_bytes(b"key\xff.pem")),
        KEY,
    )
    .unwrap();
    put(matching.path(), "/etc/app.conf", b"a = 1\n");
    let host = RootedHost::new(matching.path());
    let gate = ScreenedExecutor::new(&host);
    let gap = gate.gap().expect("a name the private-key rule takes");
    assert_eq!(gap.dir, "/etc/pki/tls/private");
    assert!(matches!(
        gate.screen("/etc/app.conf"),
        Screened::Withheld(_)
    ));

    // Under `ws-certs.d`, whose rule is `*.key`: regular files whose names
    // cannot end `.key` leave no gap; one ending `.key`, and a directory a
    // longer path could match below, do.
    let certs = |names: &[&[u8]], dir: Option<&[u8]>| {
        let tmp = tempfile::tempdir().expect("a host root");
        let on_disk = tmp.path().join("etc/cockpit/ws-certs.d");
        std::fs::create_dir_all(&on_disk).unwrap();
        for name in names {
            std::fs::write(on_disk.join(std::ffi::OsStr::from_bytes(name)), CERT).unwrap();
        }
        if let Some(dir) = dir {
            std::fs::create_dir(on_disk.join(std::ffi::OsStr::from_bytes(dir))).unwrap();
        }
        let host = RootedHost::new(tmp.path());
        ScreenedExecutor::new(&host).gap().map(|g| g.dir.clone())
    };
    assert_eq!(certs(&[b"caf\xe9.crt", b"README\xff.txt"], None), None);
    let certs_dir = Some("/etc/cockpit/ws-certs.d".to_string());
    assert_eq!(certs(&[b"caf\xe9.crt", b"caf\xe9.key"], None), certs_dir);
    assert_eq!(certs(&[b"caf\xe9.crt"], Some(b"old\xe9")), certs_dir);
}
