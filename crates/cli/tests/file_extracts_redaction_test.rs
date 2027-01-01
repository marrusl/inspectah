//! What the scan copies out of a configuration file is redacted as the file
//! is: a value the configuration section has a placeholder for is in no
//! other field of the snapshot and in no file of either export.
//!
//! Each host file goes through every collector of a scan, so a field that a
//! collector starts to fill from one of them is covered with no change here.

use crate::sysctl_hosts::{SysctlHost, export_session, pkg_source, render_export, session};
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::containers::ContainersInspector;
use inspectah_collect::inspectors::kernelboot::KernelbootInspector;
use inspectah_collect::inspectors::network::NetworkInspector;
use inspectah_collect::inspectors::nonrpm::NonRpmInspector;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::scheduled::ScheduledTasksInspector;
use inspectah_collect::inspectors::selinux::SelinuxInspector;
use inspectah_collect::inspectors::storage::StorageInspector;
use inspectah_collect::inspectors::units::UnitsInspector;
use inspectah_collect::inspectors::users::UsersGroupsInspector;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::inspector::Inspector;
use inspectah_pipeline::redaction::{RedactOptions, redact};
use serde_json::Value;
use std::collections::BTreeSet;

/// Where a line of [`FILES`] has its fake value.
const SLOT: &str = "@@";

/// A host file, and for each line its text and the field outside the
/// configuration section that a collector copies the value to, or `""`.
type HostFile = (&'static str, &'static [(&'static str, &'static str)]);

const FILES: &[HostFile] = &[
    (
        "/etc/hosts",
        &[
            ("192.0.2.1 app # password=@@", "network.hosts_additions"),
            (
                "  192.0.2.2\tdb # see https://wiki.example/?token=@@",
                "network.hosts_additions",
            ),
        ],
    ),
    (
        "/etc/environment",
        &[(
            "HTTPS_PROXY=https://proxy.example/?password=@@",
            "network.proxy",
        )],
    ),
    (
        "/etc/profile.d/proxy.sh",
        &[
            (
                "export http_proxy=http://proxy.example PROXY_TOKEN='@@ two'",
                "network.proxy",
            ),
            ("export DB_PASSWORD=@@", ""),
        ],
    ),
    (
        "/etc/dnf/dnf.conf",
        &[
            ("[main]", ""),
            ("proxy=https://proxy.example/?token=@@", "network.proxy"),
            ("proxy_password = @@ two", "network.proxy"),
        ],
    ),
    (
        "/etc/firewalld/zones/corp.xml",
        &[
            ("<zone>", ""),
            (
                "  <description>password=@@</description>",
                "network.firewall_zones",
            ),
            (
                "  <rule><log prefix=\"password=@@\"/><accept/></rule>",
                "network.firewall_zones",
            ),
            ("  <rule family=\"ipv4\">", ""),
            ("    <log prefix=\"token: @@\"/>", "network.firewall_zones"),
            ("  </rule>", ""),
            ("</zone>", ""),
        ],
    ),
    (
        "/etc/firewalld/direct.xml",
        &[
            ("<direct>", ""),
            (
                "  <passthrough ipv=\"ipv4\">-A INPUT -m comment --comment password=@@ -j ACCEPT</passthrough>",
                "network.firewall_direct_rules",
            ),
            (
                "  <passthrough ipv=\"ipv4\"># password=@@</passthrough>",
                "network.firewall_direct_rules",
            ),
            ("</direct>", ""),
        ],
    ),
    (
        "/etc/sudoers.d/app",
        &[
            (
                "app ALL=(root) /usr/bin/sync --password @@",
                "users_groups.sudoers_rules",
            ),
            (
                "app ALL=(root) /usr/bin/load # token=@@",
                "users_groups.sudoers_rules",
            ),
        ],
    ),
    (
        "/etc/systemd/system/report.timer",
        &[
            ("[Unit]", ""),
            (
                "Description=# password=@@",
                "scheduled_tasks.systemd_timers",
            ),
            ("[Timer]", ""),
            (
                "OnCalendar=daily # password=@@",
                "scheduled_tasks.systemd_timers",
            ),
        ],
    ),
    (
        "/etc/systemd/system/report.service",
        &[
            ("[Service]", ""),
            ("Environment=DB_PASSWORD=@@", ""),
            (
                "ExecStart=/usr/bin/report --password @@",
                "scheduled_tasks.systemd_timers",
            ),
        ],
    ),
    (
        "/etc/systemd/system/app.service.d/10-env.conf",
        &[
            ("[Service]", ""),
            ("Environment=DB_PASSWORD=@@", "units.drop_ins"),
        ],
    ),
    (
        "/etc/containers/systemd/app.container",
        &[
            ("[Container]", ""),
            (
                "Image=quay.example/app:1 # password=@@",
                "containers.quadlet_units",
            ),
            (
                "PublishPort=8080:80 # password=@@",
                "containers.quadlet_units",
            ),
            ("Volume=/srv:/srv # password=@@", "containers.quadlet_units"),
            ("Environment=DB_PASSWORD=@@", "containers.quadlet_units"),
        ],
    ),
    (
        "/etc/app/compose.yml",
        &[
            ("services:", ""),
            ("  web:", ""),
            (
                "    image: quay.example/app:1 # password=@@",
                "containers.compose_files",
            ),
            ("    environment:", ""),
            ("      WEB_AUTH: @@", "containers.compose_files"),
        ],
    ),
    (
        "/etc/app/.env",
        &[("DB_PASSWORD=@@", "non_rpm_software.env_files")],
    ),
    (
        "/etc/yum.repos.d/app.repo",
        &[
            ("[app]", ""),
            ("baseurl=https://repo.example/?token=@@", "rpm.repo_files"),
            ("password=@@", "rpm.repo_files"),
        ],
    ),
    (
        "/etc/dnf/plugins/versionlock.list",
        &[("bash-0:5.1.8-9.el9.* # password=@@", "rpm.version_locks")],
    ),
    (
        "/etc/sysctl.d/90-app.conf",
        &[(
            "kernel.core_pattern = |/usr/bin/dump --password=@@",
            "kernel_boot.sysctl",
        )],
    ),
    (
        "/etc/NetworkManager/system-connections/lan.nmconnection",
        &[
            ("[connection]", ""),
            ("type=ethernet # password=@@", "network.connections"),
            ("[ipv4]", ""),
            ("method=manual # password=@@", "network.connections"),
        ],
    ),
    (
        "/etc/cron.d/app",
        &[("@daily root /usr/bin/sync --password=@@", "")],
    ),
    (
        "/etc/default/grub",
        &[(
            "GRUB_CMDLINE_LINUX=\"app.password=@@ app.url=https://h.example/?token=@@\"",
            "kernel_boot.cmdline",
        )],
    ),
    (
        "/etc/systemd/system/mnt-share.mount",
        &[
            ("[Mount]", ""),
            (
                "What=https://files.example/share?token=@@",
                "storage.mount_points",
            ),
            ("Where=/mnt/share", ""),
            ("Type=davfs", ""),
        ],
    ),
    (
        "/etc/modprobe.d/app.conf",
        &[("options app password=@@", "")],
    ),
    (
        "/etc/tuned/app/tuned.conf",
        &[("[bootloader]", ""), ("cmdline=app.token=@@", "")],
    ),
];

/// The value planted at line `line` of `FILES[file]`.
fn planted(file: usize, line: usize) -> String {
    format!("canary{file}x{line}y")
}

/// The text of each host file, its values planted.
fn texts() -> impl Iterator<Item = (&'static str, String)> {
    FILES.iter().enumerate().map(|(file, (path, lines))| {
        let text = lines
            .iter()
            .enumerate()
            .map(|(line, (text, _))| text.replace(SLOT, &planted(file, line)) + "\n")
            .collect();
        (*path, text)
    })
}

/// The snapshot of a host with [`FILES`], as every collector of a scan
/// leaves it, not redacted.
fn collected() -> InspectionSnapshot {
    let mut host = SysctlHost::new()
        .file("/etc/passwd", "root:x:0:0:root:/root:/bin/bash\n")
        .file("/etc/group", "root:x:0:\n")
        .file("/etc/fstab", "/dev/vda1 / xfs defaults 0 0\n")
        .packaged(
            "systemd",
            "/usr/lib/systemd/system-preset/90-default.preset",
            "disable *\n",
        )
        .packaged(
            "app",
            "/usr/lib/systemd/system/app.service",
            "[Service]\nExecStart=/usr/bin/app\n",
        )
        .command(
            "systemctl list-unit-files --no-pager",
            0,
            "UNIT FILE     STATE  PRESET\napp.service static -\n\n1 unit files listed.\n",
            "",
        );
    for (path, text) in texts() {
        host = host.file(path, &text);
        // The running kernel has what these files set.
        if path.starts_with("/etc/sysctl.d/") {
            host = host.sysctl_a(&text);
        }
        if let Some(source) = text.lines().find_map(|line| line.strip_prefix("What=")) {
            let mount = serde_json::json!({
                "target": "/mnt/share", "source": source, "fstype": "fuse", "options": "rw",
            });
            let table = serde_json::json!({ "filesystems": [mount] });
            host = host.command("findmnt --json", 0, &table.to_string(), "");
        }
        if let Some(arguments) = text.strip_prefix("GRUB_CMDLINE_LINUX=") {
            host = host.file("/proc/cmdline", &arguments.replace('"', ""));
        }
    }
    // The configuration walk leaves these out unless a package owns them
    // and they are changed.
    for path in ["/etc/dnf/dnf.conf", "/etc/dnf/plugins/versionlock.list"] {
        host = host.rpm_owned(path, "dnf").rpm_va("S.5....T.", path);
    }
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
        Box::new(NonRpmInspector::with_roots(vec!["/etc".into()])),
    ];
    let exec = host.build();
    let collected = inspectah_pipeline::collect::collect(
        &pkg_source(),
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectors,
        &inspectah_core::test_support::test_target(),
        &inspectah_core::test_support::test_base(),
        &inspectah_core::traits::progress::NullProgress,
        &std::sync::atomic::AtomicBool::new(false),
    );
    let mut snap = inspectah_pipeline::validate::validate(collected)
        .expect("the snapshot validates")
        .state
        .snapshot;
    crate::own_base::give_own_base(&mut snap);
    snap
}

/// `section.field` of every string in `snap` that holds `value`.
fn fields_holding(snap: &InspectionSnapshot, value: &str) -> BTreeSet<String> {
    let Value::Object(sections) = serde_json::to_value(snap).expect("the snapshot serializes")
    else {
        panic!("a snapshot is an object");
    };
    let mut holding = BTreeSet::new();
    for (section, fields) in sections {
        let Value::Object(fields) = fields else {
            assert!(!fields.to_string().contains(value), "{section}");
            continue;
        };
        for (field, content) in fields {
            if content.to_string().contains(value) {
                holding.insert(format!("{section}.{field}"));
            }
        }
    }
    holding
}

#[test]
fn what_is_copied_out_of_a_file_is_redacted_as_the_file_is() {
    let mut snap = collected();
    let places = || {
        FILES.iter().enumerate().flat_map(|(file, (path, lines))| {
            let lines = lines.iter().enumerate();
            lines
                .filter(|(_, (text, _))| text.contains(SLOT))
                .map(move |(line, (text, copied_to))| (path, text, planted(file, line), copied_to))
        })
    };
    // The configuration section and the named field hold each value, so the
    // sweep below reads both.
    let mut elsewhere = Vec::new();
    for (path, text, value, copied_to) in places() {
        let want = ["config.files", copied_to];
        let want: BTreeSet<String> = want
            .iter()
            .filter(|field| !field.is_empty())
            .map(|field| field.to_string())
            .collect();
        let holding = fields_holding(&snap, &value);
        if holding != want {
            elsewhere.push(format!("{path}: {text}\n    in {holding:?}"));
        }
    }
    assert!(elsewhere.is_empty(), "collected:\n{}", elsewhere.join("\n"));

    redact(&mut snap, &RedactOptions::default());
    inspectah_pipeline::defaults::decide_host(&mut snap);
    let scan_tree = render_export(&snap);
    let refine_tree = export_session(&session(&snap));
    let mut exported = Vec::new();
    for tree in [scan_tree.path(), refine_tree.path()] {
        crate::unmanaged_redaction_test::files(tree)
            .into_iter()
            .for_each(|(path, bytes)| {
                exported.push((path, String::from_utf8_lossy(&bytes).into_owned()))
            });
    }
    let mut kept = Vec::new();
    for (path, text, value, _) in places() {
        let holding = fields_holding(&snap, &value);
        let files = exported.iter().filter(|(_, text)| text.contains(&value));
        let files: Vec<&str> = files.map(|(path, _)| path.as_str()).collect();
        if !holding.is_empty() || !files.is_empty() {
            kept.push(format!("{path}: {text}\n    in {holding:?} {files:?}"));
        }
    }
    assert!(
        kept.is_empty(),
        "kept after redaction:\n{}",
        kept.join("\n")
    );
}
