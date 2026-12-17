//! The small hosts the units section's fixtures are recorded from
//! (`e2e_fixtures_test`): the kitchen-sink units scenario and the planted
//! one, each a units section plus what its plan reads.
//!
//! The kitchen-sink section is the units section of a driftify kitchen-sink
//! scan of RHEL 10.2 (inspectah e6591669, schema 28) in today's layout, on
//! that host's release and target image. The scan's defaults are left to
//! `decide_host`, and the instance whose reads are unknown carries the
//! `reads_unknown` fact that replaced its note. Its base is an empty one
//! of the same release. Only what a row's outcome reads is kept: the local
//! unit files, the service the local timer starts and the timer's
//! description, and the WireGuard configuration, whose key the scan
//! redacted.
//!
//! The planted section is the kitchen-sink one plus one record per case
//! the scan lacks (`*-demo` names), and a default target whose replacement
//! file the export does not stage in place of the scan's. A record a real
//! scan writes once (`dup-*`) is planted twice on purpose: the units
//! section must render a duplicate without merging or dropping it.

use inspectah_core::baseline::{ResolutionStrategy, TargetImageIdentity};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::config::{
    ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::redaction::RedactionFinding;
use inspectah_core::types::scheduled::ScheduledTaskSection;
use inspectah_core::types::units::UnitSection;
use serde_json::{Value, json};

/// The drop-in whose excluded `[Install]` declines its parent's enable.
pub const INSTALL_DROP_IN: &str = "/etc/systemd/system/install-dropin-demo.service.d/install.conf";

/// An administrator's file under `/etc`, as the scan records one it found
/// no package for.
fn etc_file(path: &str, content: &str) -> ConfigFileEntry {
    ConfigFileEntry {
        path: path.into(),
        kind: ConfigFileKind::Unowned,
        category: ConfigCategory::Other,
        content: content.into(),
        ..Default::default()
    }
}

/// A local oneshot service's unit file, wanted by `multi-user.target`.
fn local_service(name: &str) -> ConfigFileEntry {
    etc_file(
        &format!("/etc/systemd/system/{name}"),
        "[Service]\nType=oneshot\nExecStart=/bin/true\n\n[Install]\nWantedBy=multi-user.target\n",
    )
}

/// The kitchen-sink scan's state changes, in its order.
fn kitchen_sink_state_changes() -> Vec<Value> {
    vec![
        json!({"unit": {"name": "tmp.mount", "fragment": "vendor", "file": "tmp.mount", "owning_package": "systemd"}, "current_state": "masked", "default_state": "disable"}),
        json!({"unit": {"name": "bluetooth.service", "fragment": "vendor", "file": "bluetooth.service", "owning_package": "bluez"}, "current_state": "masked", "default_state": "enable"}),
        json!({"unit": {"name": "cups.service", "fragment": "vendor", "file": "cups.service", "owning_package": "cups"}, "current_state": "enabled", "default_state": "enable", "also": [{"unit": "cups.socket", "links": "unlinked"}, {"unit": "cups.path", "links": "installed"}], "vendor_drop_ins": ["10-foomaticrip-upgrade.conf"]}),
        json!({"unit": {"name": "driftify-also-main.service", "fragment": "local", "file": "driftify-also-main.service"}, "current_state": "enabled", "default_state": "disable", "also": [{"unit": "driftify-also-member.service", "links": "installed"}]}),
        json!({"unit": {"name": "driftify-also-member.service", "fragment": "local", "file": "driftify-also-member.service"}, "current_state": "enabled", "default_state": "disable"}),
        json!({"unit": {"name": "httpd.service", "fragment": "vendor", "file": "httpd.service", "owning_package": "httpd"}, "current_state": "enabled", "default_state": "disable"}),
        json!({"unit": {"name": "iscsid.service", "fragment": "vendor", "file": "iscsid.service", "owning_package": "iscsi-initiator-utils"}, "current_state": "enabled", "default_state": "disable", "also": [{"unit": "iscsid.socket", "links": "unlinked"}]}),
        json!({"unit": {"name": "kdump.service", "fragment": "vendor", "file": "kdump.service", "owning_package": "kdump-utils"}, "current_state": "masked", "default_state": "enable"}),
        json!({"unit": {"name": "nginx.service", "fragment": "vendor", "file": "nginx.service", "owning_package": "nginx"}, "current_state": "enabled", "default_state": "disable"}),
        json!({"unit": {"name": "virtnetworkd.service", "fragment": "vendor", "file": "virtnetworkd.service", "owning_package": "libvirt-daemon-driver-network"}, "current_state": "enabled", "default_state": "disable", "also": [{"unit": "virtnetworkd.socket", "links": "unlinked"}, {"unit": "virtnetworkd-ro.socket", "links": "unlinked"}, {"unit": "virtnetworkd-admin.socket", "links": "unlinked"}]}),
        json!({"unit": {"name": "cockpit.socket", "fragment": "vendor", "file": "cockpit.socket", "owning_package": "cockpit-ws"}, "current_state": "disabled", "default_state": "enable"}),
        json!({"unit": {"name": "cups.socket", "fragment": "vendor", "file": "cups.socket", "owning_package": "cups"}, "current_state": "disabled", "default_state": "enable"}),
        json!({"unit": {"name": "iscsid.socket", "fragment": "vendor", "file": "iscsid.socket", "owning_package": "iscsi-initiator-utils"}, "current_state": "disabled", "default_state": "enable"}),
        json!({"unit": {"name": "virtnetworkd-admin.socket", "fragment": "vendor", "file": "virtnetworkd-admin.socket", "owning_package": "libvirt-daemon-driver-network"}, "current_state": "disabled", "default_state": "enable", "also": [{"unit": "virtnetworkd.socket", "links": "unlinked"}, {"unit": "virtnetworkd-ro.socket", "links": "unlinked"}]}),
        json!({"unit": {"name": "virtnetworkd-ro.socket", "fragment": "vendor", "file": "virtnetworkd-ro.socket", "owning_package": "libvirt-daemon-driver-network"}, "current_state": "disabled", "default_state": "enable", "also": [{"unit": "virtnetworkd.socket", "links": "unlinked"}, {"unit": "virtnetworkd-admin.socket", "links": "unlinked"}]}),
        json!({"unit": {"name": "virtnetworkd.socket", "fragment": "vendor", "file": "virtnetworkd.socket", "owning_package": "libvirt-daemon-driver-network"}, "current_state": "disabled", "default_state": "enable", "also": [{"unit": "virtnetworkd-ro.socket", "links": "unlinked"}, {"unit": "virtnetworkd-admin.socket", "links": "unlinked"}]}),
        json!({"unit": {"name": "myapp-report.timer", "fragment": "local", "file": "myapp-report.timer"}, "current_state": "enabled", "default_state": "disable"}),
        json!({"unit": {"name": "getty@tty2.service", "fragment": "vendor", "file": "getty@.service", "owning_package": "systemd"}, "current_state": "enabled", "default_state": "disable", "reads_unknown": true}),
        json!({"unit": {"name": "wg-quick@wg0.service", "fragment": "vendor", "file": "wg-quick@.service", "owning_package": "wireguard-tools"}, "current_state": "enabled", "default_state": "disable", "required_config": ["/etc/wireguard/wg0.conf"]}),
    ]
}

/// The kitchen-sink scan's drop-ins: two ordinary ones on httpd, one on
/// nginx, and sshd's full shadow.
fn kitchen_sink_drop_ins() -> Vec<Value> {
    vec![
        json!({"unit": "nginx.service", "path": "/etc/systemd/system/nginx.service.d/override.conf", "content": "[Service]\nLimitNOFILE=131072\n", "shadow_type": "drop_in"}),
        json!({"unit": "httpd.service", "path": "/etc/systemd/system/httpd.service.d/override.conf", "content": "[Service]\nTimeoutStartSec=600\nLimitNOFILE=65535\n", "shadow_type": "drop_in"}),
        json!({"unit": "httpd.service", "path": "/etc/systemd/system/httpd.service.d/limits.conf", "content": "[Service]\nLimitNOFILE=65535\nLimitNPROC=4096\n", "shadow_type": "drop_in"}),
        json!({"unit": "sshd.service", "path": "/etc/systemd/system/sshd.service", "content": "[Unit]\nDescription=OpenSSH server daemon\n\n[Service]\nType=notify\nExecStart=/usr/sbin/sshd -D $OPTIONS\n\n[Install]\nWantedBy=multi-user.target\n", "shadow_type": "full_shadow"}),
    ]
}

/// The kitchen-sink scan's hand-made links: a static unit's and an
/// `UpheldBy=` unit's.
fn kitchen_sink_manual_links() -> Vec<Value> {
    vec![
        json!({"relation": "wants", "parent": "multi-user.target", "unit": "driftify-static.service", "cause": "static_unit"}),
        json!({"relation": "upholds", "parent": "multi-user.target", "unit": "driftify-upheld.service", "cause": {"undetermined": {"reason": "upheld_by"}}}),
    ]
}

fn kitchen_sink_undetermined_installs() -> Vec<Value> {
    vec![
        json!({"unit": "driftify-upheld.service", "reason": "upheld_by", "install_files": ["/etc/systemd/system/driftify-upheld.service"]}),
    ]
}

/// The kitchen-sink scan's `/etc` files a units row reads: the local unit
/// files, the service the local timer starts, and the WireGuard
/// configuration.
fn kitchen_sink_files() -> Vec<ConfigFileEntry> {
    vec![
        etc_file(
            "/etc/systemd/system/driftify-also-main.service",
            "[Service]\nType=oneshot\nExecStart=/bin/true\n\n[Install]\nWantedBy=multi-user.target\n\
             Also=driftify-also-member.service\n",
        ),
        local_service("driftify-also-member.service"),
        etc_file(
            "/etc/systemd/system/driftify-static.service",
            "[Service]\nType=oneshot\nExecStart=/bin/true\n",
        ),
        etc_file(
            "/etc/systemd/system/driftify-upheld.service",
            "[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/bin/true\n\n[Install]\n\
             UpheldBy=multi-user.target\n",
        ),
        etc_file(
            "/etc/systemd/system/myapp-report.service",
            "[Service]\nType=oneshot\nExecStart=/usr/local/bin/generate-report.sh\n",
        ),
        etc_file(
            "/etc/systemd/system/myapp-report.timer",
            "[Timer]\nOnCalendar=daily\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n",
        ),
        etc_file(
            "/etc/wireguard/wg0.conf",
            "[Interface]\nREDACTED_WIREGUARDKEY_1\nAddress = 10.200.200.1/24\n",
        ),
    ]
}

/// The redaction pass's finding on the WireGuard key.
fn wireguard_key_redacted() -> RedactionFinding {
    serde_json::from_value(json!({
        "path": "/etc/wireguard/wg0.conf", "source": "pattern", "kind": "inline",
        "pattern": "wireguardkey", "line": 2, "replacement": null,
        "detection_method": "pattern", "confidence": "high", "finding_kind": "wireguard_key"
    }))
    .expect("a redaction finding")
}

/// The kitchen-sink scan's description of its local timer, which the plan
/// reads for the unit the timer starts.
fn myapp_report_timer() -> ScheduledTaskSection {
    serde_json::from_value(json!({
        "cron_jobs": [], "at_jobs": [], "generated_timer_units": [],
        "systemd_timers": [{
            "name": "myapp-report", "on_calendar": "daily",
            "exec_start": "/usr/local/bin/generate-report.sh",
            "description": "MyApp Daily Report Timer", "source": "local",
            "path": "etc/systemd/system/myapp-report.timer",
            "trigger": {"unit": "myapp-report.service"}
        }]
    }))
    .expect("a scheduled tasks section")
}

fn snapshot(units: Value, files: Vec<ConfigFileEntry>) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    let release = OsRelease {
        name: "Red Hat Enterprise Linux".into(),
        version: "10.2 (Coughlan)".into(),
        version_id: "10.2".into(),
        id: "rhel".into(),
        pretty_name: "Red Hat Enterprise Linux 10.2 (Coughlan)".into(),
        ..Default::default()
    };
    snap.baseline = inspectah_core::test_support::empty_base(release.clone());
    snap.os_release = Some(release);
    snap.target_image = TargetImageIdentity {
        image_ref: "registry.redhat.io/rhel10/rhel-bootc:10.2".into(),
        strategy: ResolutionStrategy::OsRelease,
    };
    snap.scheduled_tasks = Some(myapp_report_timer());
    snap.units = Some(serde_json::from_value::<UnitSection>(units).expect("a units section"));
    snap.config = Some(ConfigSection {
        files,
        withheld: Vec::new(),
    });
    snap.redactions = vec![wireguard_key_redacted()];
    crate::scanned(snap)
}

/// The kitchen-sink units scenario: 19 state changes, 4 drop-ins, the
/// default target `graphical.target`, 2 hand-made links and 1
/// undetermined install.
pub fn kitchen_sink() -> InspectionSnapshot {
    snapshot(
        json!({
            "state_changes": kitchen_sink_state_changes(),
            "inventory": [],
            "drop_ins": kitchen_sink_drop_ins(),
            "mount_findings": [],
            "manual_links": kitchen_sink_manual_links(),
            "undetermined_installs": kitchen_sink_undetermined_installs(),
            "default_target": {"target": {"name": "graphical.target", "fragment": "vendor", "file": "graphical.target", "owning_package": "systemd"}},
        }),
        kitchen_sink_files(),
    )
}

/// A static unit's hand-made link from `parent` by `relation`.
fn static_link(relation: &str, parent: &str, unit: &str) -> Value {
    json!({"relation": relation, "parent": parent, "unit": unit, "cause": "static_unit"})
}

/// The planted units scenario: the kitchen-sink records, then one record
/// per case the scan lacks, and a declined default target in place of the
/// scan's. The `dup-*` records, the orphan drop-in and the file at
/// `limits-demo.slice`'s drop-in directory are inputs no single scan
/// writes.
pub fn planted() -> InspectionSnapshot {
    let local = |name: &str| json!({"unit": {"name": name, "fragment": "local", "file": name}, "current_state": "enabled", "default_state": "disable"});
    let dup_state = local("dup-state-demo.service");
    let mut state_changes = kitchen_sink_state_changes();
    state_changes.extend([
        // Locked by the scan's incompatible-service rule.
        json!({"unit": {"name": "packagekit.service", "fragment": "vendor", "file": "packagekit.service", "owning_package": "PackageKit"}, "current_state": "enabled", "default_state": "disable"}),
        // Excluded by the scan's runtime-updater rule.
        json!({"unit": {"name": "dnf-automatic.timer", "fragment": "vendor", "file": "dnf-automatic.timer", "owning_package": "dnf-automatic"}, "current_state": "enabled", "default_state": "disable"}),
        local("watch-demo.path"),
        local("limits-demo.slice"),
        json!({"unit": {"name": "getty@.service", "fragment": "vendor", "file": "getty@.service", "owning_package": "systemd"}, "current_state": "masked", "default_state": "enable"}),
        json!({"unit": {"name": "wg-quick@demo-a.service", "fragment": "vendor", "file": "wg-quick@.service", "owning_package": "wireguard-tools"}, "current_state": "enabled", "default_state": "disable", "required_config": ["/etc/wireguard/demo-a.conf"]}),
        json!({"unit": {"name": "wg-quick@demo-b.service", "fragment": "vendor", "file": "wg-quick@.service", "owning_package": "wireguard-tools"}, "current_state": "enabled", "default_state": "disable", "required_config": ["/etc/wireguard/demo-b.conf"]}),
        json!({"unit": {"name": "install-dropin-demo.service", "fragment": "local", "file": "install-dropin-demo.service"}, "current_state": "enabled", "default_state": "disable", "install_drop_ins": [INSTALL_DROP_IN]}),
        local("undetermined-install-demo.service"),
        dup_state.clone(),
        dup_state,
    ]);

    let dup_drop_in = json!({"unit": "dup-state-demo.service", "path": "/etc/systemd/system/dup-state-demo.service.d/override.conf", "content": "[Service]\nNice=5\n", "shadow_type": "drop_in"});
    let mut drop_ins = kitchen_sink_drop_ins();
    drop_ins.extend([
        // A configuration file is offered at this drop-in's directory, so
        // the export writes neither.
        json!({"unit": "limits-demo.slice", "path": "/etc/systemd/system/limits-demo.slice.d/override.conf", "content": "[Slice]\nMemoryMax=1G\n", "shadow_type": "drop_in"}),
        json!({"unit": "orphan-demo", "path": "/etc/systemd/system/orphan-demo.d/override.conf", "content": "[Unit]\nDescription=orphan\n", "shadow_type": "drop_in"}),
        json!({"unit": "install-dropin-demo.service", "path": INSTALL_DROP_IN, "content": "[Install]\nWantedBy=graphical.target\n", "shadow_type": "drop_in", "disposition": {"kind": "decided", "include": false, "edited": false}}),
        dup_drop_in.clone(),
        dup_drop_in,
    ]);

    let dup_link = static_link("wants", "multi-user.target", "dup-link-demo.service");
    let mut manual_links = kitchen_sink_manual_links();
    manual_links.extend([
        json!({"relation": "wants", "parent": "multi-user.target", "unit": "data-demo.mount", "cause": {"undetermined": {"reason": "specifier"}}}),
        json!({"relation": "alias", "parent": "alias-demo.service", "unit": "aliased-demo.service", "cause": "host_install_only", "install_files": ["/etc/systemd/system/aliased-demo.service"]}),
        json!({"relation": "wants", "parent": "multi-user.target", "unit": "vendor-link-demo.service", "cause": "vendor_install_only", "install_files": ["/etc/systemd/system/vendor-link-demo.service"]}),
        static_link("wants", "multi-user.target", "multi-link-demo.service"),
        static_link("wants", "graphical.target", "multi-link-demo.service"),
        static_link("requires", "multi-user.target", "multi-link-demo.service"),
        dup_link.clone(),
        dup_link,
        static_link("wants", "multi-user.target", "dup-link-demo-other.service"),
    ]);

    let mut undetermined = kitchen_sink_undetermined_installs();
    undetermined.extend([
        json!({"unit": "data-demo.mount", "reason": "specifier", "install_files": ["/etc/systemd/system/data-demo.mount"]}),
        json!({"unit": "demo.service", "reason": "foreign_name", "install_files": ["/etc/systemd/system/demo.service"]}),
    ]);

    let mut files = kitchen_sink_files();
    files.extend([
        etc_file(
            "/etc/systemd/system/watch-demo.path",
            "[Path]\nPathChanged=/srv/watch\n\n[Install]\nWantedBy=multi-user.target\n",
        ),
        etc_file(
            "/etc/systemd/system/limits-demo.slice",
            "[Slice]\nCPUQuota=50%\n\n[Install]\nWantedBy=multi-user.target\n",
        ),
        // No host records a file where its drop-in directory is: planted so
        // the drop-in has a path conflict to be withheld for.
        etc_file(
            "/etc/systemd/system/limits-demo.slice.d",
            "[Slice]\nMemoryMax=2G\n",
        ),
        etc_file(
            "/etc/wireguard/demo-a.conf",
            "[Interface]\nAddress = 10.0.0.1/24\n",
        ),
        etc_file(
            "/etc/wireguard/demo-b.conf",
            "[Interface]\nAddress = 10.0.1.1/24\n",
        ),
        local_service("install-dropin-demo.service"),
        local_service("undetermined-install-demo.service"),
        local_service("dup-state-demo.service"),
        local_service("aliased-demo.service"),
        local_service("vendor-link-demo.service"),
        local_service("demo.service"),
        etc_file(
            "/etc/systemd/system/data-demo.mount",
            "[Mount]\nWhat=/dev/vdb1\nWhere=/data/demo\n\n[Install]\nWantedBy=%N.target\n",
        ),
    ]);

    snapshot(
        json!({
            "state_changes": state_changes,
            "inventory": [],
            "drop_ins": drop_ins,
            "mount_findings": [
                {"unit": {"name": "data-demo.mount", "fragment": "local", "file": "data-demo.mount"}, "state_change": ["enabled", "disable"], "mount_point": "/data/demo"},
            ],
            "manual_links": manual_links,
            "undetermined_installs": undetermined,
            // An `/etc` copy replaces the target's file, and the export
            // does not stage it.
            "default_target": {"target": {"name": "graphical.target", "fragment": "shadowed", "file": "graphical.target", "owning_package": "systemd"}},
        }),
        files,
    )
}
