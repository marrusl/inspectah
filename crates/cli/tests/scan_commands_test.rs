//! What a scan runs, on a host with programs and every kind of non-RPM
//! software the scan looks for: no command names a file under the scan
//! roots.

use crate::sysctl_hosts::{SysctlHost, scan_exec};
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::containers::ContainersInspector;
use inspectah_collect::inspectors::kernelboot::KernelbootInspector;
use inspectah_collect::inspectors::network::NetworkInspector;
use inspectah_collect::inspectors::nonrpm::{
    NonRpmInspector, default_scan_roots, scan_unmanaged_files,
};
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::scheduled::ScheduledTasksInspector;
use inspectah_collect::inspectors::selinux::SelinuxInspector;
use inspectah_collect::inspectors::storage::StorageInspector;
use inspectah_collect::inspectors::units::UnitsInspector;
use inspectah_collect::inspectors::users::UsersGroupsInspector;
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::traits::executor::Executor;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::util::{
    METHOD_ELF_BINARY, METHOD_GEM_LOCKFILE, METHOD_NPM_GLOBAL, METHOD_NPM_LOCKFILE,
    METHOD_PIP_DIST_INFO, METHOD_PYTHON_VENV,
};
use std::collections::BTreeSet;

/// An ELF file's head and a version string for a scanner to find.
const PROGRAM: &[u8] = b"\x7fELF\x02\x01\x01\x00 server 1.2.3";
const VENDOR_PROGRAM: &str = "/opt/edr/sensor";
const LISTED_PROGRAMS: [&str; 3] = ["/opt/app/bin/server", "/srv/www/cgi", "/usr/local/bin/tool"];

/// The commands that may name a directory under a scan root, as what
/// comes before and after the directory. None is given a file's path:
///
/// - `getfacl` and `getcap` read attributes, `find` and `ls` list names;
/// - `pip list` reads the metadata of the packages in `site-packages`;
/// - `rpm -qf` and `test -d` ask about an npm package's directory.
const DIRECTORY_COMMANDS: [(&str, &str); 7] = [
    ("getfacl -R --skip-base --absolute-names ", ""),
    ("getcap -r ", ""),
    ("find ", " -name *.so -type f -print -quit"),
    ("ls -1 ", ""),
    ("pip list --path ", " --format json"),
    ("rpm -qf ", ""),
    ("test -d ", ""),
];

/// The non-RPM software [`host`] holds beside its programs, by the method
/// the scan lists it with.
const OTHER_METHODS: [&str; 6] = [
    METHOD_GEM_LOCKFILE,
    "git repo",
    METHOD_NPM_GLOBAL,
    METHOD_NPM_LOCKFILE,
    METHOD_PIP_DIST_INFO,
    METHOD_PYTHON_VENV,
];

/// Programs, a packaged agent, a venv, a system pip package, an npm app,
/// a global npm package, a gem app, a git checkout, a compose file, an
/// `.env` file and a unit that starts a program.
fn host() -> MockExecutor {
    let mut host = SysctlHost::new()
        .rpm_owned(VENDOR_PROGRAM, "edr")
        .file_bytes(VENDOR_PROGRAM, PROGRAM)
        .file(
            "/etc/systemd/system/app.service",
            "[Service]\nExecStart=/opt/app/bin/server\n",
        )
        .command("test -d /usr/local/lib/node_modules", 0, "", "")
        .command("ls -1 /usr/local/lib/node_modules", 0, "yarn\n", "");
    for path in LISTED_PROGRAMS {
        host = host.file_bytes(path, PROGRAM);
    }
    for (path, text) in [
        ("/opt/venv/pyvenv.cfg", "home = /usr/bin\n"),
        (
            "/opt/venv/lib/python3.9/site-packages/flask-3.0.0.dist-info/METADATA",
            "Name: flask\n",
        ),
        (
            "/usr/local/lib/python3.9/site-packages/requests-2.31.0.dist-info/METADATA",
            "Name: requests\n",
        ),
        ("/opt/node/package.json", "{\"name\": \"node\"}"),
        ("/opt/node/package-lock.json", "{\"packages\": {}}"),
        (
            "/usr/local/lib/node_modules/yarn/package.json",
            "{\"name\": \"yarn\", \"version\": \"1.22.0\"}",
        ),
        ("/opt/ruby/Gemfile", "gem 'rack'\n"),
        (
            "/opt/ruby/Gemfile.lock",
            "GEM\n  specs:\n    rack (3.0.0)\n",
        ),
        ("/srv/repo/.git/HEAD", "ref: refs/heads/main\n"),
        ("/srv/repo/.git/config", "[core]\n"),
        ("/srv/stack/compose.yaml", "services: {}\n"),
        ("/opt/app/.env", "MODE=prod\n"),
    ] {
        host = host.file(path, text);
    }
    host.build()
}

/// Whether an argument of `command` is a scan root or a path below one.
fn names_a_root(command: &str) -> bool {
    command.split(' ').any(|argument| {
        default_scan_roots()
            .iter()
            .any(|root| argument.ends_with(root) || argument.contains(&format!("{root}/")))
    })
}

/// `--include-unmanaged` reads the files no package owns itself: the walk
/// names no path under the scan roots to any command.
#[test]
fn the_unmanaged_walk_gives_no_command_a_path_under_the_scan_roots() {
    let exec = host();

    let section = scan_unmanaged_files(
        &ScreenedExecutor::new(&exec),
        &OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    assert!(section.items.iter().any(|i| i.path == LISTED_PROGRAMS[0]));
    let mut commands = exec.command_log();
    commands.retain(|command| names_a_root(command));
    assert_eq!(commands, [""; 0]);
    assert!(!exec.was_read(VENDOR_PROGRAM));
}

/// Whether a scan may run `command`, which names a path under a scan
/// root: one of [`DIRECTORY_COMMANDS`], on a directory the host has.
fn is_allowed(exec: &MockExecutor, command: &str) -> bool {
    DIRECTORY_COMMANDS
        .iter()
        .find_map(|(before, after)| command.strip_prefix(before)?.strip_suffix(after))
        .is_some_and(|directory| exec.read_dir(directory.as_ref()).is_ok())
}

/// The check below refuses every tool on a program, the allowed ones too,
/// and an allowed tool on a path that is no directory.
#[test]
fn a_command_that_names_a_program_is_refused() {
    let exec = host();
    for program in LISTED_PROGRAMS {
        for (before, after) in DIRECTORY_COMMANDS {
            let command = format!("{before}{program}{after}");
            assert!(names_a_root(&command), "{command}");
            assert!(!is_allowed(&exec, &command), "{command}");
        }
        for tool in ["readelf -S", "strings", "file -b", "stat -c %s"] {
            assert!(!is_allowed(&exec, &format!("{tool} {program}")), "{tool}");
        }
    }
    assert!(!is_allowed(&exec, "test -d /opt/absent"));
    assert!(!is_allowed(&exec, "find /opt/app -type f -exec file {} +"));
    assert!(is_allowed(&exec, "test -d /opt/app"));
}

/// Every inspector a default scan runs, over the default scan roots, and
/// the ownership pass after them.
///
/// The test sees each command line inspectah starts in those. It does not
/// cover a branch that [`host`] does not reach, an inspector or a scan
/// root that is not listed here, a command the scan runs before
/// collection (the target and base image checks), or what a tool such as
/// `rpm -Va` or `getfacl -R` opens and starts on its own.
#[test]
fn a_default_scan_gives_no_command_a_file_under_the_scan_roots() {
    let exec = host();
    let inspectors: Vec<Box<dyn Inspector>> = vec![
        Box::new(RpmInspector::new()),
        Box::new(UnitsInspector::new()),
        Box::new(StorageInspector::new()),
        Box::new(KernelbootInspector::new()),
        Box::new(NetworkInspector::new()),
        Box::new(ContainersInspector::new()),
        Box::new(UsersGroupsInspector::new()),
        Box::new(ScheduledTasksInspector::new()),
        Box::new(ConfigInspector::new()),
        Box::new(SelinuxInspector::new()),
        Box::new(NonRpmInspector::with_roots(default_scan_roots())),
    ];

    let snap = scan_exec(&exec, inspectors);

    // The host is what the test means it to be: each probe found its own.
    let items = snap.non_rpm_software.expect("non-RPM software").items;
    let (programs, others): (Vec<_>, Vec<_>) =
        items.iter().partition(|i| i.method == METHOD_ELF_BINARY);
    let programs: BTreeSet<_> = programs.iter().map(|i| format!("/{}", i.path)).collect();
    assert_eq!(programs, LISTED_PROGRAMS.map(String::from).into());
    let others: BTreeSet<_> = others.iter().map(|i| i.method.as_str()).collect();
    assert_eq!(others, OTHER_METHODS.into());

    let commands = exec.command_log();
    assert!(
        commands
            .iter()
            .any(|c| c == "getfacl -R --skip-base --absolute-names /opt")
    );
    for command in commands.iter().filter(|c| names_a_root(c)) {
        assert!(
            is_allowed(&exec, command),
            "names a path under a scan root: {command}"
        );
    }
    assert!(!exec.was_read(VENDOR_PROGRAM));
}
