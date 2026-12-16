use crate::own_base::merge_snapshots;
use inspectah_core::aggregate::merge::{
    AggregateMergeable, dedup_json_values, dedup_strings, merge_config_sections,
    merge_container_sections, merge_items, merge_kernelboot_sections, merge_network_sections,
    merge_nonrpm_sections, merge_rpm_sections, merge_scheduled_sections, merge_selinux_sections,
    merge_service_sections, merge_storage_sections, merge_usersgroups_sections,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::VariantSelection;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{ComposeFile, ContainerSection, FlatpakApp, QuadletUnit};
use inspectah_core::types::kernelboot::{AlternativeEntry, KernelBootSection, KernelModule};
use inspectah_core::types::network::{FirewallZone, NMConnection, NetworkSection, ProxyEntry};
use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::{
    EnabledModuleStream, PackageEntry, RepoFile, RpmSection, VersionChange, VersionLockEntry,
};
use inspectah_core::types::scheduled::{
    AtJob, CronJob, GeneratedTimerUnit, ScheduledTaskSection, SystemdTimer,
};
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, FcontextSource, HostSelinuxMode, SelinuxContext, SelinuxMode,
    SelinuxModes, SelinuxPortLabel, SelinuxSection,
};
use inspectah_core::types::storage::{FstabEntry, MountPoint, StorageSection};
use inspectah_core::types::units::{
    PresetDefault, SystemdDropIn, UnitInventoryEntry, UnitSection, UnitState, UnitStateChange,
    UnitStateHosts,
};
use inspectah_core::types::users::UserGroupSection;

// ---------------------------------------------------------------------------
// PackageEntry
// ---------------------------------------------------------------------------

#[test]
fn test_package_entry_identity_key_is_name_dot_arch() {
    let pkg = PackageEntry {
        name: "httpd".into(),
        arch: "x86_64".into(),
        ..Default::default()
    };
    assert_eq!(pkg.identity_key().as_ref(), "httpd.x86_64");
}

#[test]
fn test_package_entry_has_no_variant_key() {
    assert!(PackageEntry::default().content_variant_key().is_none());
}

#[test]
fn test_package_entry_aggregate_mut() {
    let mut pkg = PackageEntry::default();
    assert!(pkg.aggregate_mut().is_none());
}

/// The fleet pass writes a row's include through `disposition_mut`.
#[test]
fn test_package_entry_disposition_accessors() {
    let mut pkg = PackageEntry::default();
    assert!(pkg.disposition().unwrap().is_included());
    *pkg.disposition_mut().unwrap() = Disposition::excluded();
    assert!(!pkg.disposition.is_included());
}

// ---------------------------------------------------------------------------
// ConfigFileEntry (variant-capable)
// ---------------------------------------------------------------------------

#[test]
fn test_config_file_identity_key_is_path() {
    let entry = ConfigFileEntry {
        path: "/etc/foo.conf".into(),
        ..Default::default()
    };
    assert_eq!(entry.identity_key().as_ref(), "/etc/foo.conf");
}

#[test]
fn test_config_file_has_variant_key() {
    let entry = ConfigFileEntry {
        path: "/etc/foo.conf".into(),
        content: "val".into(),
        ..Default::default()
    };
    assert!(entry.content_variant_key().is_some());
}

#[test]
fn test_config_file_different_content_different_variant_key() {
    let a = ConfigFileEntry {
        content: "abc".into(),
        ..Default::default()
    };
    let b = ConfigFileEntry {
        content: "xyz".into(),
        ..Default::default()
    };
    assert_ne!(
        a.content_variant_key().unwrap().as_ref(),
        b.content_variant_key().unwrap().as_ref()
    );
}

#[test]
fn test_config_file_has_variant_selection_mut() {
    let mut entry = ConfigFileEntry::default();
    assert!(entry.variant_selection_mut().is_some());
}

// ---------------------------------------------------------------------------
// ComposeFile (variant-capable, uses images hash)
// ---------------------------------------------------------------------------

#[test]
fn test_compose_file_identity_key_is_path() {
    let cf = ComposeFile {
        path: "/opt/app/docker-compose.yml".into(),
        ..Default::default()
    };
    assert_eq!(cf.identity_key().as_ref(), "/opt/app/docker-compose.yml");
}

#[test]
fn test_compose_file_variant_key_uses_images() {
    let cf = ComposeFile {
        path: "/opt/app/docker-compose.yml".into(),
        images: vec![],
        ..Default::default()
    };
    assert!(cf.content_variant_key().is_some());
}

#[test]
fn test_compose_file_has_variant_selection_mut() {
    let mut cf = ComposeFile::default();
    assert!(cf.variant_selection_mut().is_some());
}

// ---------------------------------------------------------------------------
// SystemdDropIn (variant-capable)
// ---------------------------------------------------------------------------

#[test]
fn test_systemd_dropin_identity_key_is_path() {
    let d = SystemdDropIn {
        path: "/etc/systemd/system/httpd.service.d/override.conf".into(),
        ..Default::default()
    };
    assert_eq!(
        d.identity_key().as_ref(),
        "/etc/systemd/system/httpd.service.d/override.conf"
    );
}

#[test]
fn test_systemd_dropin_has_variant_key() {
    let d = SystemdDropIn {
        content: "[Service]\nLimitNOFILE=65535\n".into(),
        ..Default::default()
    };
    assert!(d.content_variant_key().is_some());
}

#[test]
fn test_systemd_dropin_has_variant_selection_mut() {
    let mut d = SystemdDropIn::default();
    assert!(d.variant_selection_mut().is_some());
}

// ---------------------------------------------------------------------------
// QuadletUnit (variant-capable)
// ---------------------------------------------------------------------------

#[test]
fn test_quadlet_unit_identity_key_is_path() {
    let q = QuadletUnit {
        path: "/etc/containers/systemd/myapp.container".into(),
        ..Default::default()
    };
    assert_eq!(
        q.identity_key().as_ref(),
        "/etc/containers/systemd/myapp.container"
    );
}

#[test]
fn test_quadlet_unit_has_variant_key() {
    let q = QuadletUnit {
        content: "[Container]\nImage=quay.io/myorg/myapp:latest\n".into(),
        ..Default::default()
    };
    assert!(q.content_variant_key().is_some());
}

#[test]
fn test_quadlet_unit_has_variant_selection_mut() {
    let mut q = QuadletUnit::default();
    assert!(q.variant_selection_mut().is_some());
}

// ---------------------------------------------------------------------------
// Types without variants
// ---------------------------------------------------------------------------

#[test]
fn test_repo_file_identity_is_path() {
    let r = RepoFile {
        path: "/etc/yum.repos.d/custom.repo".into(),
        ..Default::default()
    };
    assert_eq!(r.identity_key().as_ref(), "/etc/yum.repos.d/custom.repo");
}

#[test]
fn test_repo_file_has_a_content_variant_key() {
    // Repo files are a variant kind (spec § 6.8): keyed by their content.
    let file = RepoFile {
        content: "[app]\n".into(),
        ..Default::default()
    };
    assert_eq!(
        file.content_variant_key().as_deref(),
        Some(inspectah_core::types::hash::ContentHash::from_content(b"[app]\n").as_str())
    );
}

#[test]
fn test_enabled_module_stream_identity() {
    let m = EnabledModuleStream {
        module_name: "nodejs".into(),
        stream: "18".into(),
        ..Default::default()
    };
    assert_eq!(m.identity_key().as_ref(), "nodejs:18");
}

#[test]
fn test_version_lock_entry_identity() {
    let v = VersionLockEntry {
        name: "kernel".into(),
        arch: "x86_64".into(),
        ..Default::default()
    };
    assert_eq!(v.identity_key().as_ref(), "kernel.x86_64");
}

#[test]
fn test_selinux_port_label_identity() {
    let s = SelinuxPortLabel {
        protocol: "tcp".into(),
        port: "8080".into(),
        ..Default::default()
    };
    assert_eq!(s.identity_key().as_ref(), "tcp:8080");
}

#[test]
fn test_nm_connection_identity_is_path() {
    let n = NMConnection {
        path: "/etc/NetworkManager/system-connections/eth0.nmconnection".into(),
        ..Default::default()
    };
    assert_eq!(
        n.identity_key().as_ref(),
        "/etc/NetworkManager/system-connections/eth0.nmconnection"
    );
}

#[test]
fn test_firewall_zone_identity_is_path() {
    let f = FirewallZone {
        path: "/etc/firewalld/zones/public.xml".into(),
        ..Default::default()
    };
    assert_eq!(f.identity_key().as_ref(), "/etc/firewalld/zones/public.xml");
}

#[test]
fn test_kernel_module_identity_is_name() {
    let k = KernelModule {
        name: "vfio_pci".into(),
        ..Default::default()
    };
    assert_eq!(k.identity_key().as_ref(), "vfio_pci");
}

#[test]
fn test_nonrpm_item_identity_is_name() {
    let n = NonRpmItem {
        name: "myapp".into(),
        ..Default::default()
    };
    assert_eq!(n.identity_key().as_ref(), "myapp");
}

#[test]
fn test_cron_job_identity_is_path() {
    let c = CronJob {
        path: "/etc/cron.d/backup".into(),
        ..Default::default()
    };
    assert_eq!(c.identity_key().as_ref(), "/etc/cron.d/backup");
}

// ===========================================================================
// merge_items — basic prevalence (non-variant types)
// ===========================================================================

#[test]
fn test_merge_items_two_hosts_same_package() {
    let items: Vec<(usize, PackageEntry)> = vec![
        (
            0,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
        (
            1,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec!["host-a".to_string(), "host-b".to_string()];
    let merged = merge_items(
        items,
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 1);
    let agg = merged[0].aggregate.as_ref().unwrap();
    assert_eq!(agg.count, 2);
    assert_eq!(agg.total, 2);
    assert_eq!(agg.hosts, vec!["host-a", "host-b"]);
    assert!(merged[0].disposition.is_included());
}

#[test]
fn test_merge_items_different_packages_stay_separate() {
    let items: Vec<(usize, PackageEntry)> = vec![
        (
            0,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
        (
            1,
            PackageEntry {
                name: "nginx".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec!["host-a".to_string(), "host-b".to_string()];
    let merged = merge_items(
        items,
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 2);
    // Sorted by identity key
    assert_eq!(merged[0].name, "httpd");
    assert_eq!(merged[1].name, "nginx");
    assert_eq!(merged[0].aggregate.as_ref().unwrap().count, 1);
    assert_eq!(merged[1].aggregate.as_ref().unwrap().count, 1);
}

#[test]
fn test_merge_items_empty_input() {
    let items: Vec<(usize, PackageEntry)> = vec![];
    let hostnames: Vec<String> = vec!["host-a".into()];
    let merged = merge_items(
        items,
        1,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(merged.is_empty());
}

#[test]
fn test_merge_items_single_host() {
    let items: Vec<(usize, PackageEntry)> = vec![(
        0,
        PackageEntry {
            name: "curl".into(),
            arch: "x86_64".into(),
            ..Default::default()
        },
    )];
    let hostnames = vec!["solo-host".to_string()];
    let merged = merge_items(
        items,
        1,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 1);
    let agg = merged[0].aggregate.as_ref().unwrap();
    assert_eq!(agg.count, 1);
    assert_eq!(agg.total, 1);
    assert_eq!(agg.hosts, vec!["solo-host"]);
}

#[test]
fn test_merge_items_deduplicates_same_host_index() {
    // Same host index appearing twice (duplicate item in a single snapshot)
    let items: Vec<(usize, PackageEntry)> = vec![
        (
            0,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
        (
            0,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec!["host-a".to_string()];
    let merged = merge_items(
        items,
        1,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 1);
    let agg = merged[0].aggregate.as_ref().unwrap();
    // Count should be 1 (one unique host), not 2
    assert_eq!(agg.count, 1);
    assert_eq!(agg.hosts, vec!["host-a"]);
}

#[test]
fn test_merge_items_output_sorted_by_identity_key() {
    let items: Vec<(usize, PackageEntry)> = vec![
        (
            0,
            PackageEntry {
                name: "zlib".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
        (
            0,
            PackageEntry {
                name: "curl".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
        (
            0,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec!["host-a".to_string()];
    let merged = merge_items(
        items,
        1,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].name, "curl");
    assert_eq!(merged[1].name, "httpd");
    assert_eq!(merged[2].name, "zlib");
}

#[test]
fn test_merge_items_hosts_list_sorted() {
    let items: Vec<(usize, PackageEntry)> = vec![
        (
            2,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
        (
            0,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
        (
            1,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec![
        "charlie".to_string(),
        "bravo".to_string(),
        "alpha".to_string(),
    ];
    let merged = merge_items(
        items,
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 1);
    let agg = merged[0].aggregate.as_ref().unwrap();
    // Hosts sorted alphabetically
    assert_eq!(agg.hosts, vec!["alpha", "bravo", "charlie"]);
}

// ===========================================================================
// merge_items — variant handling (ConfigFileEntry)
// ===========================================================================

#[test]
fn test_merge_items_variant_selection() {
    let items: Vec<(usize, ConfigFileEntry)> = vec![
        (
            0,
            ConfigFileEntry {
                path: "/etc/foo.conf".into(),
                content: "version_a".into(),
                ..Default::default()
            },
        ),
        (
            1,
            ConfigFileEntry {
                path: "/etc/foo.conf".into(),
                content: "version_a".into(),
                ..Default::default()
            },
        ),
        (
            2,
            ConfigFileEntry {
                path: "/etc/foo.conf".into(),
                content: "version_b".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec!["h1".into(), "h2".into(), "h3".into()];
    let merged = merge_items(
        items,
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 2);
    let selected = merged
        .iter()
        .find(|e| e.variant_selection == VariantSelection::Selected)
        .unwrap();
    let alt = merged
        .iter()
        .find(|e| e.variant_selection == VariantSelection::Alternative)
        .unwrap();
    assert_eq!(selected.content, "version_a");
    assert_eq!(selected.aggregate.as_ref().unwrap().count, 2);
    assert_eq!(alt.content, "version_b");
    assert_eq!(alt.aggregate.as_ref().unwrap().count, 1);
}

#[test]
fn test_merge_items_single_variant_is_only() {
    let items: Vec<(usize, ConfigFileEntry)> = vec![
        (
            0,
            ConfigFileEntry {
                path: "/etc/foo.conf".into(),
                content: "same".into(),
                ..Default::default()
            },
        ),
        (
            1,
            ConfigFileEntry {
                path: "/etc/foo.conf".into(),
                content: "same".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec!["h1".into(), "h2".into()];
    let merged = merge_items(
        items,
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].variant_selection, VariantSelection::Only);
}

#[test]
fn test_merge_items_variant_tie_break_deterministic() {
    // Two variants with equal prevalence — tie broken by content hash.
    // Verify that reversing input order produces the same Selected winner.
    let items_forward: Vec<(usize, ConfigFileEntry)> = vec![
        (
            0,
            ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "alpha_content".into(),
                ..Default::default()
            },
        ),
        (
            1,
            ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "beta_content".into(),
                ..Default::default()
            },
        ),
    ];
    let items_reverse: Vec<(usize, ConfigFileEntry)> = vec![
        (
            0,
            ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "beta_content".into(),
                ..Default::default()
            },
        ),
        (
            1,
            ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "alpha_content".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec!["h1".into(), "h2".into()];

    let merged_fwd = merge_items(
        items_forward,
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    let merged_rev = merge_items(
        items_reverse,
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );

    assert_eq!(merged_fwd.len(), 2);
    assert_eq!(merged_rev.len(), 2);

    let selected_fwd = merged_fwd
        .iter()
        .find(|e| e.variant_selection == VariantSelection::Selected)
        .unwrap();
    let selected_rev = merged_rev
        .iter()
        .find(|e| e.variant_selection == VariantSelection::Selected)
        .unwrap();

    // Same content wins regardless of input order
    assert_eq!(selected_fwd.content, selected_rev.content);
}

#[test]
fn test_merge_items_three_variants() {
    let items: Vec<(usize, ConfigFileEntry)> = vec![
        (
            0,
            ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "v1".into(),
                ..Default::default()
            },
        ),
        (
            1,
            ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "v1".into(),
                ..Default::default()
            },
        ),
        (
            2,
            ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "v1".into(),
                ..Default::default()
            },
        ),
        (
            3,
            ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "v2".into(),
                ..Default::default()
            },
        ),
        (
            4,
            ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "v3".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames: Vec<String> = (0..5).map(|i| format!("host-{}", i)).collect();
    let merged = merge_items(
        items,
        5,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 3);

    let selected = merged
        .iter()
        .find(|e| e.variant_selection == VariantSelection::Selected)
        .unwrap();
    assert_eq!(selected.content, "v1");
    assert_eq!(selected.aggregate.as_ref().unwrap().count, 3);

    let alternatives: Vec<&ConfigFileEntry> = merged
        .iter()
        .filter(|e| e.variant_selection == VariantSelection::Alternative)
        .collect();
    assert_eq!(alternatives.len(), 2);
    for alt in &alternatives {
        assert_eq!(alt.aggregate.as_ref().unwrap().count, 1);
    }
}

#[test]
fn test_merge_items_mixed_paths_with_variants() {
    // Two different config paths, each with its own variants
    let items: Vec<(usize, ConfigFileEntry)> = vec![
        (
            0,
            ConfigFileEntry {
                path: "/etc/a.conf".into(),
                content: "content_a".into(),
                ..Default::default()
            },
        ),
        (
            1,
            ConfigFileEntry {
                path: "/etc/a.conf".into(),
                content: "content_a".into(),
                ..Default::default()
            },
        ),
        (
            0,
            ConfigFileEntry {
                path: "/etc/b.conf".into(),
                content: "content_b1".into(),
                ..Default::default()
            },
        ),
        (
            1,
            ConfigFileEntry {
                path: "/etc/b.conf".into(),
                content: "content_b2".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec!["h1".into(), "h2".into()];
    let merged = merge_items(
        items,
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );

    // /etc/a.conf: 1 item (Only), /etc/b.conf: 2 items (Selected + Alternative)
    assert_eq!(merged.len(), 3);

    let a_items: Vec<&ConfigFileEntry> =
        merged.iter().filter(|e| e.path == "/etc/a.conf").collect();
    assert_eq!(a_items.len(), 1);
    assert_eq!(a_items[0].variant_selection, VariantSelection::Only);

    let b_items: Vec<&ConfigFileEntry> =
        merged.iter().filter(|e| e.path == "/etc/b.conf").collect();
    assert_eq!(b_items.len(), 2);
    assert!(
        b_items
            .iter()
            .any(|e| e.variant_selection == VariantSelection::Selected)
    );
    assert!(
        b_items
            .iter()
            .any(|e| e.variant_selection == VariantSelection::Alternative)
    );
}

#[test]
fn test_merge_items_variant_total_reflects_aggregate_size() {
    let items: Vec<(usize, ConfigFileEntry)> = vec![
        (
            0,
            ConfigFileEntry {
                path: "/etc/foo.conf".into(),
                content: "v1".into(),
                ..Default::default()
            },
        ),
        (
            1,
            ConfigFileEntry {
                path: "/etc/foo.conf".into(),
                content: "v2".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames = vec!["h1".into(), "h2".into()];
    let merged = merge_items(
        items,
        5,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    // total should reflect the aggregate size (5), not just the hosts that have this item
    for item in &merged {
        assert_eq!(item.aggregate.as_ref().unwrap().total, 5);
    }
}

// ===========================================================================
// New AggregateMergeable impls (Task 9)
// ===========================================================================

#[test]
fn test_systemd_timer_identity_is_name() {
    let t = SystemdTimer {
        name: "backup.timer".into(),
        ..Default::default()
    };
    assert_eq!(t.identity_key().as_ref(), "backup.timer");
}

#[test]
fn test_at_job_identity_is_file() {
    let a = AtJob {
        file: "/var/spool/at/a00001".into(),
        ..Default::default()
    };
    assert_eq!(a.identity_key().as_ref(), "/var/spool/at/a00001");
}

#[test]
fn test_generated_timer_unit_identity_is_name() {
    let g = GeneratedTimerUnit {
        name: "cron-daily-backup.timer".into(),
        ..Default::default()
    };
    assert_eq!(g.identity_key().as_ref(), "cron-daily-backup.timer");
}

#[test]
fn test_fstab_entry_identity_is_mount_point() {
    let f = FstabEntry {
        mount_point: "/data".into(),
        ..Default::default()
    };
    assert_eq!(f.identity_key().as_ref(), "/data");
}

/// A timer is a description with no include flag: the merge's include
/// step leaves it as it was.
#[test]
fn test_systemd_timer_has_no_disposition() {
    let mut t = SystemdTimer {
        name: "backup.timer".into(),
        on_calendar: "daily".into(),
        ..Default::default()
    };
    assert!(t.disposition().is_none());
    assert!(t.disposition_mut().is_none());
}

#[test]
fn test_fstab_entry_disposition_accessors() {
    let mut f = FstabEntry::default();
    *f.disposition_mut().unwrap() = Disposition::excluded();
    assert!(!f.disposition().unwrap().is_included());
}

// ===========================================================================
// dedup_strings
// ===========================================================================

#[test]
fn test_dedup_strings_merges_and_sorts() {
    let lists = vec![vec!["c".into(), "a".into()], vec!["b".into(), "a".into()]];
    let result = dedup_strings(lists);
    assert_eq!(result, vec!["a", "b", "c"]);
}

#[test]
fn test_dedup_strings_empty_input() {
    let result = dedup_strings(vec![]);
    assert!(result.is_empty());
}

#[test]
fn test_dedup_strings_single_list() {
    let lists = vec![vec!["x".into(), "y".into(), "x".into()]];
    let result = dedup_strings(lists);
    assert_eq!(result, vec!["x", "y"]);
}

// ===========================================================================
// dedup_json_values
// ===========================================================================

#[test]
fn test_dedup_json_values_removes_duplicates() {
    let lists = vec![
        vec![serde_json::json!({"a": 1}), serde_json::json!({"b": 2})],
        vec![serde_json::json!({"a": 1}), serde_json::json!({"c": 3})],
    ];
    let result = dedup_json_values(lists);
    assert_eq!(result.len(), 3);
}

// ===========================================================================
// Section adapter: RPM
// ===========================================================================

#[test]
fn test_merge_rpm_sections_all_none() {
    let result = merge_rpm_sections(
        vec![None, None],
        2,
        &["h1".into(), "h2".into()],
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(result.is_none());
}

#[test]
fn test_merge_rpm_sections_packages_merged() {
    let s1 = RpmSection {
        packages_added: vec![PackageEntry {
            name: "httpd".into(),
            arch: "x86_64".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let s2 = RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "nginx".into(),
                arch: "x86_64".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let (result, _) = merge_rpm_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        Some(0),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(result.packages_added.len(), 2);
    let httpd = result
        .packages_added
        .iter()
        .find(|p| p.name == "httpd")
        .unwrap();
    assert_eq!(httpd.aggregate.as_ref().unwrap().count, 2);
    let nginx = result
        .packages_added
        .iter()
        .find(|p| p.name == "nginx")
        .unwrap();
    assert_eq!(nginx.aggregate.as_ref().unwrap().count, 1);
}

/// A key named with a dnf variable keeps that reference through the
/// merge: an EL9 and an EL10 host expand one literal to two keys, and both
/// answer it; a third host naming the EL10 key literally does not drop it.
#[test]
fn test_merge_rpm_sections_keeps_gpgkey_references() {
    const REFERENCE: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major";
    let key = |path: &str, references: &[&str]| RepoFile {
        path: path.into(),
        content: format!("-----BEGIN PGP PUBLIC KEY BLOCK-----\n{path}\n"),
        gpgkey_references: references.iter().map(|r| (*r).to_string()).collect(),
        ..Default::default()
    };
    let host = |k: RepoFile| RpmSection {
        gpg_keys: vec![k],
        ..Default::default()
    };
    let el9 = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9";
    let el10 = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10";
    let hostnames: Vec<String> = vec!["el10-literal".into(), "el10".into(), "el9".into()];
    let (result, _) = merge_rpm_sections(
        vec![
            Some(host(key(el10, &[]))),
            Some(host(key(el10, &[REFERENCE]))),
            Some(host(key(el9, &[REFERENCE]))),
        ],
        3,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    let named: Vec<&str> = result
        .gpg_keys
        .iter()
        .filter(|k| k.is_key_named_by(REFERENCE))
        .map(|k| k.path.as_str())
        .collect();
    assert_eq!(named, [el10, el9]);
    let el10_key = result.gpg_keys.iter().find(|k| k.path == el10).unwrap();
    assert_eq!(
        el10_key.aggregate.as_ref().map(|a| a.count),
        Some(2),
        "the reference does not split the key's prevalence"
    );
}

#[test]
fn test_merge_rpm_sections_dedup_strings() {
    let s1 = RpmSection {
        dnf_history_removed: vec!["pkg-a".into(), "pkg-b".into()],
        multiarch_packages: vec!["glibc".into()],
        ..Default::default()
    };
    let s2 = RpmSection {
        dnf_history_removed: vec!["pkg-b".into(), "pkg-c".into()],
        multiarch_packages: vec!["glibc".into(), "openssl".into()],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let (result, _) = merge_rpm_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        Some(0),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(result.dnf_history_removed, vec!["pkg-a", "pkg-b", "pkg-c"]);
    assert_eq!(result.multiarch_packages, vec!["glibc", "openssl"]);
}

#[test]
fn test_merge_rpm_sections_version_changes_dedup() {
    let s1 = RpmSection {
        version_changes: vec![VersionChange {
            name: "kernel".into(),
            arch: "x86_64".into(),
            host_version: "5.14.0-200".into(),
            base_version: "5.14.0-100".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let s2 = RpmSection {
        version_changes: vec![VersionChange {
            name: "kernel".into(),
            arch: "x86_64".into(),
            host_version: "5.14.0-200".into(),
            base_version: "5.14.0-100".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let (result, _) = merge_rpm_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        Some(0),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Should be deduped to 1 entry
    assert_eq!(result.version_changes.len(), 1);
    assert_eq!(result.version_changes[0].name, "kernel");
}

#[test]
fn test_merge_rpm_sections_passthrough_scalars() {
    let s1 = RpmSection {
        base_image: Some("registry.example.com/image:latest".into()),
        packages_added: vec![PackageEntry {
            name: "httpd".into(),
            arch: "x86_64".into(),
            ..Default::default()
        }],
        leaf_packages: Some(vec!["httpd.x86_64".into()]),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into()];
    let (result, _) = merge_rpm_sections(
        vec![Some(s1)],
        1,
        &hostnames,
        Some(0),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(
        result.base_image,
        Some("registry.example.com/image:latest".into())
    );
    assert_eq!(result.leaf_packages, Some(vec!["httpd.x86_64".into()]));
}

// ===========================================================================
// Section adapter: Config
// ===========================================================================

#[test]
fn test_merge_config_sections_all_none() {
    let result = merge_config_sections(
        vec![None, None],
        2,
        &["h1".into(), "h2".into()],
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(result.is_none());
}

#[test]
fn test_merge_config_sections_files_with_variants() {
    let s1 = ConfigSection {
        files: vec![ConfigFileEntry {
            path: "/etc/httpd/conf/httpd.conf".into(),
            content: "ServerName h1".into(),
            ..Default::default()
        }],
        withheld: Vec::new(),
    };
    let s2 = ConfigSection {
        files: vec![ConfigFileEntry {
            path: "/etc/httpd/conf/httpd.conf".into(),
            content: "ServerName h2".into(),
            ..Default::default()
        }],
        withheld: Vec::new(),
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_config_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Two variants of the same path
    assert_eq!(result.files.len(), 2);
    assert!(
        result
            .files
            .iter()
            .any(|f| f.variant_selection == VariantSelection::Selected)
    );
    assert!(
        result
            .files
            .iter()
            .any(|f| f.variant_selection == VariantSelection::Alternative)
    );
}

// ===========================================================================
// Section adapter: Services
// ===========================================================================

#[test]
fn test_merge_service_sections_all_none() {
    let result = merge_service_sections(
        vec![None],
        &[],
        1,
        &["h1".into()],
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(result.is_none());
}

#[test]
fn test_merge_service_sections_dedup_units() {
    let make_sc = |unit: &str| {
        let mut change = UnitStateChange::new(
            test_carried_unit(unit.to_owned().try_into().unwrap(), None),
            UnitState::Enabled,
            None,
        )
        .unwrap();
        change.disposition = Disposition::excluded();
        change
    };
    let s1 = UnitSection {
        state_changes: vec![make_sc("httpd.service")],
        inventory: vec![
            inv("sshd.service", UnitState::Enabled, None),
            inv("httpd.service", UnitState::Enabled, None),
            inv("firewalld.service", UnitState::Disabled, None),
        ],
        drop_ins: vec![],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    };
    let s2 = UnitSection {
        state_changes: vec![make_sc("httpd.service")],
        inventory: vec![
            inv("httpd.service", UnitState::Enabled, None),
            inv("crond.service", UnitState::Enabled, None),
        ],
        drop_ins: vec![],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_service_sections(
        vec![Some(s1), Some(s2)],
        &[],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // state_changes merged: httpd present on both hosts
    assert_eq!(result.state_changes.len(), 1);
    assert_eq!(result.state_changes[0].aggregate.as_ref().unwrap().count, 2);

    // Inventory: one entry per unit, sorted by name
    assert_eq!(
        inventory_summary(&result),
        vec![
            ("crond.service", UnitState::Enabled, None),
            ("firewalld.service", UnitState::Disabled, None),
            ("httpd.service", UnitState::Enabled, None),
            ("sshd.service", UnitState::Enabled, None),
        ]
    );
}

/// Three hosts hold one unit enabled, disabled and masked: the merged row
/// keeps the winner (enabled, by the tie rank) with its host, and names
/// each losing state with its own host, in rank order (spec § 6.4, § 9.2).
#[test]
fn fleet_unit_losing_states_keep_hosts() {
    let row = |state: UnitState| {
        let name: inspectah_core::types::units::UnitName =
            "chronyd.service".to_owned().try_into().unwrap();
        UnitStateChange::new(test_carried_unit(name, None), state, None).unwrap()
    };
    let section = |state: UnitState| {
        Some(UnitSection {
            state_changes: vec![row(state)],
            ..Default::default()
        })
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let result = merge_service_sections(
        vec![
            section(UnitState::Masked),
            section(UnitState::Disabled),
            section(UnitState::Enabled),
        ],
        &[],
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(result.state_changes.len(), 1);
    let merged = &result.state_changes[0];
    assert_eq!(merged.current_state(), UnitState::Enabled);
    let agg = merged.aggregate.as_ref().expect("a fleet row's prevalence");
    assert_eq!(agg.payload_hosts.as_deref(), Some(&["h3".to_string()][..]));
    assert_eq!(agg.other_payload_counts, vec![1, 1]);
    assert_eq!(
        merged.other_states(),
        [
            UnitStateHosts {
                state: UnitState::Disabled,
                hosts: vec!["h2".into()],
            },
            UnitStateHosts {
                state: UnitState::Masked,
                hosts: vec!["h1".into()],
            },
        ]
    );
}

fn inv(unit: &str, state: UnitState, preset: Option<PresetDefault>) -> UnitInventoryEntry {
    UnitInventoryEntry {
        unit: unit.to_owned().try_into().unwrap(),
        state,
        preset,
    }
}

fn inventory_section(inventory: Vec<UnitInventoryEntry>) -> Option<UnitSection> {
    Some(UnitSection {
        inventory,
        ..Default::default()
    })
}

fn inventory_summary(section: &UnitSection) -> Vec<(&str, UnitState, Option<PresetDefault>)> {
    section
        .inventory
        .iter()
        .map(|e| (e.unit.as_str(), e.state, e.preset))
        .collect()
}

/// The inventory keeps the state most hosts have, and a unit that only
/// one host has is kept.
#[test]
fn test_merge_inventory_keeps_most_prevalent_state() {
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let sections = vec![
        inventory_section(vec![
            inv(
                "sshd.service",
                UnitState::Enabled,
                Some(PresetDefault::Enable),
            ),
            inv("cups.service", UnitState::Disabled, None),
        ]),
        inventory_section(vec![inv(
            "sshd.service",
            UnitState::Enabled,
            Some(PresetDefault::Enable),
        )]),
        inventory_section(vec![inv(
            "sshd.service",
            UnitState::Disabled,
            Some(PresetDefault::Enable),
        )]),
    ];
    let result = merge_service_sections(
        sections,
        &[],
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(
        inventory_summary(&result),
        vec![
            ("cups.service", UnitState::Disabled, None),
            (
                "sshd.service",
                UnitState::Enabled,
                Some(PresetDefault::Enable)
            ),
        ]
    );
}

/// A tie between states is broken as the state rows break it (spec
/// § 6.4): enabled beats disabled, though a disabled host comes first.
/// The preset comes from the first host that has the winning state.
#[test]
fn test_merge_inventory_tie_follows_the_state_rank() {
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into(), "h4".into()];
    let sections = vec![
        inventory_section(vec![inv("a.service", UnitState::Disabled, None)]),
        inventory_section(vec![inv(
            "a.service",
            UnitState::Enabled,
            Some(PresetDefault::Disable),
        )]),
        inventory_section(vec![inv(
            "a.service",
            UnitState::Disabled,
            Some(PresetDefault::Enable),
        )]),
        inventory_section(vec![inv("a.service", UnitState::Enabled, None)]),
    ];
    let result = merge_service_sections(
        sections,
        &[],
        4,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(
        inventory_summary(&result),
        vec![(
            "a.service",
            UnitState::Enabled,
            Some(PresetDefault::Disable)
        )]
    );
}

/// The preset comes from the first host with the winning state, not from
/// the first host overall: h1's state loses, so its missing preset is not
/// used, and of the two hosts with the winning state h2 comes first. The
/// winning state is not the first entry's, so keeping the first entry
/// would fail here.
#[test]
fn test_merge_inventory_preset_from_first_host_with_winning_state() {
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let sections = vec![
        inventory_section(vec![inv("a.service", UnitState::Disabled, None)]),
        inventory_section(vec![inv(
            "a.service",
            UnitState::Enabled,
            Some(PresetDefault::Disable),
        )]),
        inventory_section(vec![inv(
            "a.service",
            UnitState::Enabled,
            Some(PresetDefault::Enable),
        )]),
    ];
    let result = merge_service_sections(
        sections,
        &[],
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(
        inventory_summary(&result),
        vec![(
            "a.service",
            UnitState::Enabled,
            Some(PresetDefault::Disable)
        )]
    );
}

/// A host snapshot whose only unit is `a.service` in `state`.
fn inventory_host(
    hostname: &str,
    state: UnitState,
    preset: Option<PresetDefault>,
) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.meta.insert(
        "hostname".to_string(),
        serde_json::Value::String(hostname.into()),
    );
    snap.os_release = Some(OsRelease {
        version_id: "9.4".into(),
        ..Default::default()
    });
    snap.rpm = Some(RpmSection::default());
    snap.units = inventory_section(vec![inv("a.service", state, preset)]);
    snap
}

/// Through `merge_snapshots()`, a tie goes to the enabled host whichever
/// host it is and whatever order the snapshots are given in.
#[test]
fn test_merge_inventory_tie_follows_state_not_host_order() {
    let pairs = [
        (
            (UnitState::Disabled, Some(PresetDefault::Enable)),
            (UnitState::Enabled, Some(PresetDefault::Disable)),
        ),
        (
            (UnitState::Enabled, Some(PresetDefault::Disable)),
            (UnitState::Disabled, Some(PresetDefault::Enable)),
        ),
    ];
    let enabled = (UnitState::Enabled, Some(PresetDefault::Disable));
    for ((alpha_state, alpha_preset), (bravo_state, bravo_preset)) in pairs {
        for alpha_first in [false, true] {
            let alpha = inventory_host("alpha", alpha_state, alpha_preset);
            let bravo = inventory_host("bravo", bravo_state, bravo_preset);
            let snapshots = if alpha_first {
                vec![alpha, bravo]
            } else {
                vec![bravo, alpha]
            };
            let (merged, _) = merge_snapshots(snapshots, None, None).unwrap();
            let merged = merged.rows().clone();
            let units = merged.units.expect("the merge keeps the units section");
            assert_eq!(
                inventory_summary(&units),
                vec![("a.service", enabled.0, enabled.1)],
                "alpha {alpha_state:?}, passed first: {alpha_first}"
            );
        }
    }
}

// ===========================================================================
// Section adapter: Containers
// ===========================================================================

#[test]
fn test_merge_container_sections_all_none() {
    let result = merge_container_sections(
        vec![None],
        1,
        &["h1".into()],
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(result.is_none());
}

#[test]
fn test_merge_container_sections_flatpak_dedup() {
    let s1 = ContainerSection {
        flatpak_apps: vec![FlatpakApp {
            app_id: "org.gnome.Calculator".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let s2 = ContainerSection {
        flatpak_apps: vec![
            FlatpakApp {
                app_id: "org.gnome.Calculator".into(),
                ..Default::default()
            },
            FlatpakApp {
                app_id: "org.mozilla.Firefox".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_container_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(result.flatpak_apps.len(), 2);
    assert!(result.running_containers.is_empty()); // runtime state skipped

    // Calculator present on both hosts, Firefox on one
    let calc = result
        .flatpak_apps
        .iter()
        .find(|a| a.app_id == "org.gnome.Calculator")
        .expect("Calculator should be in merged output");
    let calc_agg = calc.aggregate.as_ref().expect("should have aggregate data");
    assert_eq!(calc_agg.count, 2);
    assert_eq!(calc_agg.total, 2);

    let firefox = result
        .flatpak_apps
        .iter()
        .find(|a| a.app_id == "org.mozilla.Firefox")
        .expect("Firefox should be in merged output");
    let ff_agg = firefox
        .aggregate
        .as_ref()
        .expect("should have aggregate data");
    assert_eq!(ff_agg.count, 1);
    assert_eq!(ff_agg.total, 2);
}

#[test]
fn test_merge_container_sections_quadlets_with_variants() {
    let s1 = ContainerSection {
        quadlet_units: vec![QuadletUnit {
            path: "/etc/containers/systemd/app.container".into(),
            content: "Image=quay.io/app:v1".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let s2 = ContainerSection {
        quadlet_units: vec![QuadletUnit {
            path: "/etc/containers/systemd/app.container".into(),
            content: "Image=quay.io/app:v2".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_container_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Two variants
    assert_eq!(result.quadlet_units.len(), 2);
    assert!(
        result
            .quadlet_units
            .iter()
            .any(|q| q.variant_selection == VariantSelection::Selected)
    );
}

// ===========================================================================
// Section adapter: Network
// ===========================================================================

#[test]
fn test_merge_network_sections_all_none() {
    let result = merge_network_sections(
        vec![None],
        1,
        &["h1".into()],
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(result.is_none());
}

#[test]
fn test_merge_network_sections_dedup_proxy_by_source() {
    let s1 = NetworkSection {
        proxy: vec![ProxyEntry {
            source: "/etc/profile.d/proxy.sh".into(),
            line: "HTTP_PROXY=http://proxy:8080".into(),
        }],
        ip_routes: vec!["10.0.0.0/8 via 192.168.1.1".into()],
        ..Default::default()
    };
    let s2 = NetworkSection {
        proxy: vec![ProxyEntry {
            source: "/etc/profile.d/proxy.sh".into(),
            line: "HTTP_PROXY=http://proxy:8080".into(),
        }],
        ip_routes: vec![
            "10.0.0.0/8 via 192.168.1.1".into(),
            "172.16.0.0/12 via 192.168.1.1".into(),
        ],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_network_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(result.proxy.len(), 1);
    assert_eq!(result.ip_routes.len(), 2);
}

#[test]
fn test_merge_network_resolv_provenance_most_prevalent() {
    // 3 hosts: 2 have "systemd-resolved", 1 has "NetworkManager".
    // Most-prevalent should win even though "NetworkManager" sorts first.
    let s1 = NetworkSection {
        resolv_provenance: "NetworkManager".into(),
        ..Default::default()
    };
    let s2 = NetworkSection {
        resolv_provenance: "systemd-resolved".into(),
        ..Default::default()
    };
    let s3 = NetworkSection {
        resolv_provenance: "systemd-resolved".into(),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let result = merge_network_sections(
        vec![Some(s1), Some(s2), Some(s3)],
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(result.resolv_provenance, "systemd-resolved");
}

#[test]
fn test_merge_network_resolv_provenance_tie_break() {
    // 2 hosts with different values — tie broken by first-seen
    let s1 = NetworkSection {
        resolv_provenance: "NetworkManager".into(),
        ..Default::default()
    };
    let s2 = NetworkSection {
        resolv_provenance: "systemd-resolved".into(),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_network_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Tie: first-seen wins (h1's value)
    assert_eq!(result.resolv_provenance, "NetworkManager");
}

// ===========================================================================
// Section adapter: Storage
// ===========================================================================

#[test]
fn test_merge_storage_sections_all_none() {
    let result = merge_storage_sections(
        vec![None],
        1,
        &["h1".into()],
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(result.is_none());
}

#[test]
fn test_merge_storage_sections_fstab_merged() {
    let s1 = StorageSection {
        fstab_entries: vec![FstabEntry {
            mount_point: "/data".into(),
            device: "/dev/sda1".into(),
            ..Default::default()
        }],
        mount_points: vec![MountPoint {
            target: "/".into(),
            source: "/dev/sda2".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let s2 = StorageSection {
        fstab_entries: vec![FstabEntry {
            mount_point: "/data".into(),
            device: "/dev/sdb1".into(),
            ..Default::default()
        }],
        mount_points: vec![
            MountPoint {
                target: "/".into(),
                source: "/dev/sda2".into(),
                ..Default::default()
            },
            MountPoint {
                target: "/home".into(),
                source: "/dev/sda3".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_storage_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // fstab merged by mount_point identity
    assert_eq!(result.fstab_entries.len(), 1);
    assert_eq!(result.fstab_entries[0].aggregate.as_ref().unwrap().count, 2);

    // mount_points deduped by target
    assert_eq!(result.mount_points.len(), 2);
}

// ===========================================================================
// Section adapter: Scheduled Tasks
// ===========================================================================

#[test]
fn test_merge_scheduled_sections_all_none() {
    let result = merge_scheduled_sections(
        vec![None],
        1,
        &["h1".into()],
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(result.is_none());
}

#[test]
fn test_merge_scheduled_sections_cron_and_timers() {
    let s1 = ScheduledTaskSection {
        cron_jobs: vec![CronJob {
            path: "/etc/cron.d/backup".into(),
            ..Default::default()
        }],
        systemd_timers: vec![SystemdTimer {
            name: "logrotate.timer".into(),
            ..Default::default()
        }],
        at_jobs: vec![],
        generated_timer_units: vec![],
    };
    let s2 = ScheduledTaskSection {
        cron_jobs: vec![CronJob {
            path: "/etc/cron.d/backup".into(),
            ..Default::default()
        }],
        systemd_timers: vec![
            SystemdTimer {
                name: "logrotate.timer".into(),
                ..Default::default()
            },
            SystemdTimer {
                name: "fstrim.timer".into(),
                ..Default::default()
            },
        ],
        at_jobs: vec![AtJob {
            file: "/var/spool/at/a00001".into(),
            ..Default::default()
        }],
        generated_timer_units: vec![GeneratedTimerUnit {
            name: "cron-daily-backup.timer".into(),
            ..Default::default()
        }],
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_scheduled_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(result.cron_jobs.len(), 1);
    assert_eq!(result.cron_jobs[0].aggregate.as_ref().unwrap().count, 2);
    assert_eq!(result.systemd_timers.len(), 2);
    assert_eq!(result.at_jobs.len(), 1);
    assert_eq!(result.generated_timer_units.len(), 1);
}

// ===========================================================================
// Section adapter: SELinux
// ===========================================================================

/// An included `Label` rule for a spec, with a fixed context -- content
/// doesn't matter for the dedup-by-key tests below.
fn fcontext_label(spec: &str) -> FcontextRule {
    FcontextRule::Label {
        spec: spec.into(),
        file_type: FcontextFileType::All,
        context: SelinuxContext {
            user: "system_u".into(),
            role: "object_r".into(),
            type_: "httpd_sys_content_t".into(),
            level: Some("s0".into()),
        },
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

/// Hosts with no SELinux section merge into a section that lists each
/// with nothing read and holds nothing else; no input at all is no
/// section.
#[test]
fn test_merge_selinux_sections_all_none() {
    let class = inspectah_core::aggregate::merge::ClassPaths::default();
    let result = merge_selinux_sections(vec![None, None], 2, &["h1".into(), "h2".into()], &class)
        .expect("a section naming the hosts");
    assert_eq!(
        fleet_modes(&result.mode),
        [("h1".to_string(), None), ("h2".to_string(), None)]
    );
    assert_eq!(
        result,
        SelinuxSection {
            mode: result.mode.clone(),
            // No input read file contexts any other way.
            fcontext_source: FcontextSource::PolicyStore,
            ..Default::default()
        }
    );
    // FIPS not read, never off, and nothing in the section read.
    assert_eq!(result.fips_mode, None);
    assert!(!result.any_read());
    assert!(merge_selinux_sections(vec![], 0, &[], &class).is_none());
}

/// A local module named `name` with a one-line CIL.
fn local_module(name: &str) -> inspectah_core::types::selinux::LocalModule {
    inspectah_core::types::selinux::LocalModule {
        name: inspectah_core::types::selinux::ModuleName::try_from(name.to_string())
            .expect("a module name"),
        cil: format!("(type {name}_t)\n"),
        redacted: false,
        aggregate: None,
    }
}

#[test]
fn test_merge_selinux_sections_dedup_and_merge() {
    let s1 = SelinuxSection {
        mode: booted_as(SelinuxMode::Enforcing),
        port_labels: vec![SelinuxPortLabel {
            protocol: "tcp".into(),
            port: "8080".into(),
            ..Default::default()
        }],
        custom_modules: vec![local_module("mymodule")],
        fcontext_rules: vec![fcontext_label("/opt/app(/.*)?")],
        fcontext_source: FcontextSource::PolicyStore,
        boolean_overrides: vec![inspectah_core::types::selinux::SelinuxBoolean {
            name: "httpd_can_network_connect".into(),
            value: true,
        }],
        fips_mode: Some(false),
        ..Default::default()
    };
    let s2 = SelinuxSection {
        mode: booted_as(SelinuxMode::Enforcing),
        port_labels: vec![SelinuxPortLabel {
            protocol: "tcp".into(),
            port: "8080".into(),
            ..Default::default()
        }],
        custom_modules: vec![local_module("mymodule"), local_module("othermodule")],
        fcontext_rules: vec![fcontext_label("/opt/app(/.*)?")],
        fcontext_source: FcontextSource::PolicyStore,
        boolean_overrides: vec![inspectah_core::types::selinux::SelinuxBoolean {
            name: "httpd_can_network_connect".into(),
            value: true,
        }],
        fips_mode: Some(false),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_selinux_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Port labels merged via merge_items
    assert_eq!(result.port_labels.len(), 1);
    assert_eq!(result.port_labels[0].aggregate.as_ref().unwrap().count, 2);

    // String lists deduped
    let names: Vec<&str> = result
        .custom_modules
        .iter()
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(names, ["mymodule", "othermodule"]);
    // Fcontext rules deduped by semantic key (same spec + file_type); both
    // hosts agree on content, so one rule survives, included (count ==
    // total), naming both hosts.
    assert_eq!(result.fcontext_rules.len(), 1);
    match &result.fcontext_rules[0] {
        FcontextRule::Label {
            spec,
            disposition,
            aggregate,
            ..
        } => {
            assert_eq!(spec, "/opt/app(/.*)?");
            assert!(disposition.is_included());
            let agg = aggregate.as_ref().unwrap();
            assert_eq!(agg.count, 2);
            assert_eq!(agg.hosts, vec!["h1".to_string(), "h2".to_string()]);
            // No disagreement -- aggregate_count/aggregate_hosts stay
            // unset, per their own doc comment.
            assert_eq!(agg.aggregate_count, None);
            assert_eq!(agg.aggregate_hosts, None);
        }
        other => panic!("expected Label, got {other:?}"),
    }
    assert_eq!(result.fcontext_source, FcontextSource::PolicyStore);

    // Equal booleans deduped
    assert_eq!(result.boolean_overrides.len(), 1);

    // Each host's mode facts, by name
    let modes: Vec<(Option<&str>, Option<SelinuxMode>)> = result
        .mode
        .hosts()
        .into_iter()
        .map(|(name, host)| (name, host.booted()))
        .collect();
    assert_eq!(
        modes,
        [
            (Some("h1"), Some(SelinuxMode::Enforcing)),
            (Some("h2"), Some(SelinuxMode::Enforcing)),
        ]
    );
}

/// A boolean the hosts set to different values is a conflict naming the
/// hosts on each side, not two agreed entries; one they agree on stays
/// agreed, and one only some hosts set is still carried. A host that
/// names a boolean twice holds the value it names last.
#[test]
fn test_merge_selinux_boolean_conflicts() {
    use inspectah_core::types::selinux::{SelinuxBoolean, SelinuxBooleanConflict};
    let section = |booleans: &[(&str, bool)]| SelinuxSection {
        boolean_overrides: booleans
            .iter()
            .map(|(name, value)| SelinuxBoolean {
                name: (*name).into(),
                value: *value,
            })
            .collect(),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let result = merge_selinux_sections(
        vec![
            Some(section(&[
                ("httpd_can_network_connect", true),
                ("virt_use_nfs", true),
            ])),
            Some(section(&[
                ("virt_use_nfs", true),
                ("httpd_can_network_connect", true),
                ("httpd_can_network_connect", false),
            ])),
            Some(section(&[
                ("ftpd_full_access", false),
                ("httpd_can_network_connect", false),
            ])),
        ],
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();
    assert_eq!(
        result.boolean_overrides,
        [
            SelinuxBoolean {
                name: "virt_use_nfs".into(),
                value: true,
            },
            SelinuxBoolean {
                name: "ftpd_full_access".into(),
                value: false,
            },
        ]
    );
    assert_eq!(
        result.boolean_conflicts,
        [SelinuxBooleanConflict {
            name: "httpd_can_network_connect".into(),
            on_hosts: vec!["h1".into()],
            off_hosts: vec!["h2".into(), "h3".into()],
        }]
    );
}

/// Disabled modules are unioned by name; a name local on any host is local.
#[test]
fn test_merge_selinux_disabled_modules() {
    use inspectah_core::types::selinux::{DisabledModule, ModuleOrigin};
    let disabled = |modules: &[(&str, ModuleOrigin)]| SelinuxSection {
        disabled_modules: modules
            .iter()
            .map(|(name, origin)| DisabledModule {
                name: (*name).into(),
                origin: *origin,
            })
            .collect(),
        ..Default::default()
    };
    let result = merge_selinux_sections(
        vec![
            Some(disabled(&[
                ("myapp", ModuleOrigin::Packaged),
                ("zebra", ModuleOrigin::Packaged),
            ])),
            Some(disabled(&[
                ("apache", ModuleOrigin::Packaged),
                ("myapp", ModuleOrigin::Local),
            ])),
        ],
        2,
        &["h1".into(), "h2".into()],
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();
    assert_eq!(
        result.disabled_modules,
        [
            DisabledModule {
                name: "apache".into(),
                origin: ModuleOrigin::Packaged,
            },
            DisabledModule {
                name: "myapp".into(),
                origin: ModuleOrigin::Local,
            },
            DisabledModule {
                name: "zebra".into(),
                origin: ModuleOrigin::Packaged,
            },
        ]
    );
}

#[test]
fn test_merge_selinux_fcontext_order_and_disposition() {
    // h1: an h1-only rule, then a rule sharing a key with h2 but
    // disagreeing on content (context "y1_t" vs h2's "y2_t" below).
    let h1_shared = FcontextRule::Label {
        spec: "/opt/shared".into(),
        file_type: FcontextFileType::All,
        context: SelinuxContext {
            user: "system_u".into(),
            role: "object_r".into(),
            type_: "y1_t".into(),
            level: Some("s0".into()),
        },
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    };
    let s1 = SelinuxSection {
        fcontext_rules: vec![fcontext_label("/opt/a"), h1_shared],
        ..Default::default()
    };

    // h2: the same key, different content, then an h2-only rule.
    let h2_shared = FcontextRule::Label {
        spec: "/opt/shared".into(),
        file_type: FcontextFileType::All,
        context: SelinuxContext {
            user: "system_u".into(),
            role: "object_r".into(),
            type_: "y2_t".into(),
            level: Some("s0".into()),
        },
        disposition: Disposition::excluded(),
        aggregate: None,
        values: None,
    };
    let s2 = SelinuxSection {
        fcontext_rules: vec![h2_shared, fcontext_label("/opt/c")],
        ..Default::default()
    };

    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_selinux_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Order: hostname order, then each host's collected order -- not
    // sorted by spec and not grouped by host. Round 3's ruling: one row
    // survives per key (spec § 3.1), so "shared" is one row, not two --
    // 3 rows total, not 4.
    let specs_and_types: Vec<(&str, &str)> = result
        .fcontext_rules
        .iter()
        .map(|r| match r {
            FcontextRule::Label { spec, context, .. } => (spec.as_str(), context.type_.as_str()),
            other => panic!("expected Label, got {:?}", other),
        })
        .collect();
    assert_eq!(
        specs_and_types,
        vec![
            ("/opt/a", "httpd_sys_content_t"),
            ("/opt/shared", "y1_t"),
            ("/opt/c", "httpd_sys_content_t"),
        ],
        "one row per key, the first content seen in hostname order"
    );

    // Every row's include is the fleet pass's (`decide_fleet`).

    // The surviving row is h1's (first in hostname order); its count/hosts
    // describe only h1, who shares that exact content. The disagreement
    // itself is not lost: aggregate_count/aggregate_hosts (set only
    // because this key has more than one variant) name every host
    // carrying the key under any content, which is what a future audit
    // report needs to name both sides by host.
    match &result.fcontext_rules[1] {
        FcontextRule::Label {
            context, aggregate, ..
        } => {
            assert_eq!(context.type_, "y1_t", "h1's content survives, not h2's");
            let agg = aggregate.as_ref().expect("aggregate must be populated");
            assert_eq!(agg.count, 1);
            assert_eq!(agg.total, 2);
            assert_eq!(agg.hosts, vec!["h1".to_string()]);
            assert_eq!(agg.aggregate_count, Some(2));
            assert_eq!(
                agg.aggregate_hosts,
                Some(vec!["h1".to_string(), "h2".to_string()])
            );
        }
        other => panic!("expected Label, got {:?}", other),
    }

    // "/opt/a" and "/opt/c" have no disagreement -- aggregate_count/
    // aggregate_hosts stay None, per their own doc comment ("only set for
    // items with content variants").
    for idx in [0, 2] {
        match &result.fcontext_rules[idx] {
            FcontextRule::Label { aggregate, .. } => {
                let agg = aggregate.as_ref().expect("aggregate must be populated");
                assert_eq!(agg.aggregate_count, None);
                assert_eq!(agg.aggregate_hosts, None);
            }
            other => panic!("expected Label, got {:?}", other),
        }
    }
}

#[test]
fn test_merge_selinux_fcontext_label_and_unlabel_share_a_key() {
    // h1 labels a spec; h2 unlabels the *same* spec/file_type. These are
    // the same local-database entry (round 1 review, item 3) -- a replay
    // that ran both in sequence would have the second silently overwrite
    // the first, so the merge must treat them as one key, not two rows
    // that happen to share a spec.
    let s1 = SelinuxSection {
        fcontext_rules: vec![fcontext_label("/opt/x")],
        ..Default::default()
    };
    let s2 = SelinuxSection {
        fcontext_rules: vec![FcontextRule::Unlabel {
            spec: "/opt/x".into(),
            file_type: FcontextFileType::All,
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_selinux_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // One key, one surviving row (round 3 ruling, spec § 3.1). Round 2 had
    // this produce 2 rows; that would let both render and, under § 3.1
    // rule 1's replay, the second silently overwrites the first in the
    // built image -- the exact failure the shared-key merge exists to
    // prevent, recreated through row count instead of key count. The two
    // values tie, so the survivor is the value with the lower hash (spec
    // § 6.8): the Unlabel.
    assert_eq!(result.fcontext_rules.len(), 1);
    let unlabel = inspectah_core::types::selinux::FcontextValue::Unlabel;
    let label = fcontext_label("/opt/x").value().expect("a value");
    assert!(
        inspectah_core::types::hash::value_hash(&unlabel).unwrap()
            < inspectah_core::types::hash::value_hash(&label).unwrap()
    );

    match &result.fcontext_rules[0] {
        FcontextRule::Unlabel {
            spec, aggregate, ..
        } => {
            assert_eq!(spec, "/opt/x");
            let agg = aggregate.as_ref().expect("aggregate must be populated");
            // count/hosts describe only the hosts holding the surviving
            // value: h2 alone.
            assert_eq!(agg.count, 1);
            assert_eq!(agg.hosts, vec!["h2".to_string()]);
            // aggregate_count/aggregate_hosts carry the disagreement: both
            // hosts carry the key, across its two variants (Label,
            // Unlabel) -- this is the record a future audit report needs
            // to name both sides by host without adding a row.
            assert_eq!(agg.aggregate_count, Some(2));
            assert_eq!(
                agg.aggregate_hosts,
                Some(vec!["h1".to_string(), "h2".to_string()])
            );
        }
        other => panic!("expected h2's Unlabel to survive, got {other:?}"),
    }
}

/// A single host whose config sets `mode`.
fn booted_as(mode: SelinuxMode) -> SelinuxModes {
    SelinuxModes::Host(HostSelinuxMode {
        configured: Some(mode),
        ..Default::default()
    })
}

/// Each host of a fleet's mode facts, by name, with the mode it boots in.
fn fleet_modes(modes: &SelinuxModes) -> Vec<(String, Option<SelinuxMode>)> {
    match modes {
        SelinuxModes::Fleet { hosts } => hosts
            .iter()
            .map(|(name, host)| (name.clone(), host.booted()))
            .collect(),
        other => panic!("expected a fleet's mode facts, got {other:?}"),
    }
}

/// A fleet keeps each host's mode facts, by name, whatever most hosts do:
/// one permissive host among enforcing ones is not outvoted. A host with
/// no SELinux section is listed with nothing read.
#[test]
fn test_merge_selinux_keeps_every_host_mode() {
    let make = |mode: SelinuxMode, fips: bool| SelinuxSection {
        mode: booted_as(mode),
        fips_mode: Some(fips),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let result = merge_selinux_sections(
        vec![
            Some(make(SelinuxMode::Permissive, true)),
            Some(make(SelinuxMode::Enforcing, false)),
            None,
        ],
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(
        fleet_modes(&result.mode),
        [
            ("h1".to_string(), Some(SelinuxMode::Permissive)),
            ("h2".to_string(), Some(SelinuxMode::Enforcing)),
            ("h3".to_string(), None),
        ]
    );
}

/// An aggregate merged again keeps every host's mode facts: three hosts
/// merged as `merge(merge(a, b), c)` give what merging them directly
/// gives.
#[test]
fn fleet_mode_survives_remerge() {
    let class = inspectah_core::aggregate::merge::ClassPaths::default();
    let section = |mode| SelinuxSection {
        mode: booted_as(mode),
        ..Default::default()
    };
    let (a, b, c) = (
        section(SelinuxMode::Enforcing),
        section(SelinuxMode::Permissive),
        section(SelinuxMode::Disabled),
    );
    let ab = merge_selinux_sections(
        vec![Some(a.clone()), Some(b.clone())],
        2,
        &["a".into(), "b".into()],
        &class,
    )
    .unwrap();
    let remerged = merge_selinux_sections(
        vec![Some(ab), Some(c.clone())],
        2,
        &["fleet-ab".into(), "c".into()],
        &class,
    )
    .unwrap();
    let direct = merge_selinux_sections(
        vec![Some(a), Some(b), Some(c)],
        3,
        &["a".into(), "b".into(), "c".into()],
        &class,
    )
    .unwrap();

    let expected = [
        ("a".to_string(), Some(SelinuxMode::Enforcing)),
        ("b".to_string(), Some(SelinuxMode::Permissive)),
        ("c".to_string(), Some(SelinuxMode::Disabled)),
    ];
    assert_eq!(fleet_modes(&remerged.mode), expected);
    assert_eq!(remerged.mode, direct.mode);
}

#[test]
fn test_merge_selinux_fips_mode_most_prevalent_true() {
    // 3 hosts: 2 true, 1 false — true wins
    let make = |fips: bool| SelinuxSection {
        mode: booted_as(SelinuxMode::Enforcing),
        fips_mode: Some(fips),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let result = merge_selinux_sections(
        vec![Some(make(false)), Some(make(true)), Some(make(true))],
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(result.fips_mode, Some(true));
}

/// The fleet merge of SELinux modules by name and CIL digest (spec § 6.3,
/// decision 27).
mod module_merge {
    use super::booted_as;
    use inspectah_core::aggregate::merge::{
        ClassPaths, merge_selinux_modules, merge_selinux_sections,
    };
    use inspectah_core::types::aggregate::AggregatePrevalence;
    use inspectah_core::types::selinux::{
        CilDigest, HostSelinuxMode, LocalModule, ModuleInventory, ModuleName, ModuleVariant,
        SelinuxMode, SelinuxModes, SelinuxSection,
    };
    use std::collections::BTreeMap;

    /// One host's local module `name` with `cil`.
    fn module(name: &str, cil: &str) -> LocalModule {
        LocalModule {
            name: ModuleName::try_from(name.to_string()).expect("a module name"),
            cil: cil.to_string(),
            redacted: false,
            aggregate: None,
        }
    }

    /// One enforcing host holding `modules`.
    fn host(modules: Vec<LocalModule>) -> SelinuxSection {
        SelinuxSection {
            mode: booted_as(SelinuxMode::Enforcing),
            custom_modules: modules,
            ..Default::default()
        }
    }

    fn merge(sections: Vec<SelinuxSection>, hostnames: &[&str]) -> SelinuxSection {
        merge_partial(sections.into_iter().map(Some).collect(), hostnames)
    }

    /// [`merge`] for a fleet where some hosts have no SELinux section.
    fn merge_partial(sections: Vec<Option<SelinuxSection>>, hostnames: &[&str]) -> SelinuxSection {
        let hostnames: Vec<String> = hostnames.iter().map(|h| h.to_string()).collect();
        merge_selinux_sections(
            sections,
            hostnames.len(),
            &hostnames,
            &ClassPaths::default(),
        )
        .expect("a merged section")
    }

    fn hosts(names: &[&str]) -> Vec<String> {
        names.iter().map(|h| h.to_string()).collect()
    }

    const V1: &str = "(type myapp_t)\n";
    const V2: &str = "(type myapp_t)\n(type myapp_exec_t)\n";
    const V3: &str = "(type myapp_t)\n(type myapp_log_t)\n";
    /// A module every host holds alike, so each case also checks a carried
    /// module's prevalence through the re-merge.
    const SHARED: &str = "(type shared_t)\n";

    /// `merge(merge(a, b), c)` equals the direct merge of the three, for
    /// `myapp` held as `a`, `b` and `c` give it: A and B differ and C holds
    /// A's variant; A and B differ and C holds a third; A and B agree and C
    /// differs. The first two re-merge an aggregate that already holds a
    /// conflict.
    #[test]
    fn module_merge_associative() {
        let cases: [(&str, &str, &str, usize); 3] =
            [(V1, V2, V1, 2), (V1, V2, V3, 3), (V1, V1, V2, 2)];
        for (a, b, c, variants) in cases {
            let section = |cil: &str| host(vec![module("myapp", cil), module("shared", SHARED)]);
            let ab = merge(vec![section(a), section(b)], &["a", "b"]);
            let remerged = merge(vec![ab, section(c)], &["fleet-ab", "c"]);
            let direct = merge(vec![section(a), section(b), section(c)], &["a", "b", "c"]);

            assert_eq!(
                remerged.custom_modules, direct.custom_modules,
                "{a:?} {b:?} {c:?}"
            );
            assert_eq!(
                remerged.module_conflicts, direct.module_conflicts,
                "{a:?} {b:?} {c:?}"
            );

            // `myapp` is a conflict, never a module, and `shared` is carried
            // once on all three hosts.
            assert_eq!(direct.module_conflicts.len(), 1);
            assert_eq!(direct.module_conflicts[0].name.as_str(), "myapp");
            assert_eq!(direct.module_conflicts[0].variants.len(), variants);
            let names: Vec<&str> = direct
                .custom_modules
                .iter()
                .map(|m| m.name.as_str())
                .collect();
            assert_eq!(names, ["shared"]);
            let prevalence = direct.custom_modules[0]
                .aggregate
                .as_ref()
                .expect("prevalence");
            assert_eq!(prevalence.count, 3);
            assert_eq!(prevalence.total, 3);
            assert_eq!(prevalence.hosts, hosts(&["a", "b", "c"]));
        }
    }

    /// A host with no SELinux section still counts in a module's total, so
    /// a module on part of the fleet does not read as fleet-wide, and the
    /// total stays the whole fleet's when the aggregate is merged again.
    #[test]
    fn module_merge_counts_hosts_without_selinux() {
        let with_module = || host(vec![module("myapp", V1)]);

        let ab = merge_partial(vec![Some(with_module()), None], &["a", "b"]);
        let prevalence = ab.custom_modules[0].aggregate.as_ref().expect("prevalence");
        assert_eq!(
            (prevalence.count, prevalence.total, prevalence.hosts.clone()),
            (1, 2, hosts(&["a"]))
        );

        let remerged = merge(vec![ab, with_module()], &["fleet-ab", "c"]);
        let direct = merge_partial(
            vec![Some(with_module()), None, Some(with_module())],
            &["a", "b", "c"],
        );
        assert_eq!(remerged.custom_modules, direct.custom_modules);
        assert_eq!(remerged.module_conflicts, direct.module_conflicts);
        assert_eq!(remerged.mode, direct.mode);
        let prevalence = direct.custom_modules[0]
            .aggregate
            .as_ref()
            .expect("prevalence");
        assert_eq!(
            (prevalence.count, prevalence.total, prevalence.hosts.clone()),
            (2, 3, hosts(&["a", "c"]))
        );
    }

    /// Hosts with no SELinux section, merged on their own, still name
    /// themselves, so the aggregate merged again counts each of them:
    /// `merge(merge(a, b), c)` with only C holding a module gives `1/3`,
    /// as the direct merge of the three does, and A and B stay listed
    /// with nothing read.
    #[test]
    fn an_aggregate_with_no_selinux_keeps_its_hosts() {
        let ab = merge_selinux_sections(
            vec![None, None],
            2,
            &hosts(&["a", "b"]),
            &ClassPaths::default(),
        );
        let c = host(vec![module("myapp", V1)]);
        let remerged = merge_partial(vec![ab, Some(c.clone())], &["fleet-ab", "c"]);
        let direct = merge_partial(vec![None, None, Some(c)], &["a", "b", "c"]);

        assert_eq!(remerged, direct);
        let prevalence = remerged.custom_modules[0]
            .aggregate
            .as_ref()
            .expect("prevalence");
        assert_eq!(
            (prevalence.count, prevalence.total, prevalence.hosts.clone()),
            (1, 3, hosts(&["c"]))
        );
        let read: Vec<(Option<&str>, bool)> = remerged
            .mode
            .hosts()
            .into_iter()
            .map(|(name, host)| (name, host.booted().is_some()))
            .collect();
        assert_eq!(
            read,
            [(Some("a"), false), (Some("b"), false), (Some("c"), true)]
        );
    }

    /// An aggregate of hosts with no SELinux section read no FIPS state,
    /// so it casts no FIPS vote: `merge(merge(a, b), c)` with only C read,
    /// FIPS on, gives FIPS on, as the direct merge of the three does.
    #[test]
    fn an_aggregate_with_no_selinux_casts_no_fips_vote() {
        let ab = merge_selinux_sections(
            vec![None, None],
            2,
            &hosts(&["a", "b"]),
            &ClassPaths::default(),
        );
        let c = SelinuxSection {
            fips_mode: Some(true),
            ..host(vec![])
        };
        let remerged = merge_partial(vec![ab, Some(c.clone())], &["fleet-ab", "c"]);
        let direct = merge_partial(vec![None, None, Some(c)], &["a", "b", "c"]);

        assert_eq!(remerged, direct);
        assert_eq!(remerged.fips_mode, Some(true));
    }

    /// Two hosts with the same CIL under one name: one module, carried
    /// once, naming both hosts. `redacted` holds when it held on any host.
    #[test]
    fn same_module_carried_once() {
        let mut redacted = module("scrubbed", "(type REDACTED_PASSWORD_1)\n");
        redacted.redacted = true;
        let merged = merge(
            vec![
                host(vec![module("myapp", V1), redacted.clone()]),
                host(vec![module("myapp", V1), module("scrubbed", &redacted.cil)]),
            ],
            &["h1", "h2"],
        );

        assert!(merged.module_conflicts.is_empty());
        let expected_prevalence = AggregatePrevalence {
            count: 2,
            total: 2,
            hosts: hosts(&["h1", "h2"]),
            ..Default::default()
        };
        assert_eq!(
            merged.custom_modules,
            [
                LocalModule {
                    aggregate: Some(expected_prevalence.clone()),
                    ..module("myapp", V1)
                },
                LocalModule {
                    redacted: true,
                    aggregate: Some(expected_prevalence),
                    ..module("scrubbed", &redacted.cil)
                },
            ]
        );
    }

    /// Two digests under one name: a conflict that keeps each variant's
    /// digest with its hosts, sorted, and no module of that name.
    #[test]
    fn conflict_keeps_variants() {
        let h3 = host(vec![module("myapp", V1)]);
        let h1 = host(vec![module("myapp", V2)]);
        let h2 = host(vec![module("myapp", V1)]);
        let (modules, conflicts) = merge_selinux_modules(
            &[(Some("h3"), &h3), (Some("h1"), &h1), (Some("h2"), &h2)],
            3,
        );

        assert!(modules.is_empty());
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].name.as_str(), "myapp");
        let mut expected = vec![
            ModuleVariant {
                digest: CilDigest::of(V1),
                hosts: hosts(&["h2", "h3"]),
                redacted: false,
            },
            ModuleVariant {
                digest: CilDigest::of(V2),
                hosts: hosts(&["h1"]),
                redacted: false,
            },
        ];
        expected.sort_by(|a, b| a.digest.cmp(&b.digest));
        assert_eq!(conflicts[0].variants, expected);
    }

    /// A conflict keeps whether a variant was redacted, so the render can
    /// report it as a redaction, and an aggregate merged again keeps it.
    #[test]
    fn module_conflict_variant_keeps_redacted() {
        let redacted = |cil: &str| LocalModule {
            redacted: true,
            ..module("myapp", cil)
        };
        let a = host(vec![redacted("(type a_t)\n; REDACTED_PASSWORD_1\n")]);
        let b = host(vec![module("myapp", "(type a_t)\n")]);
        let c = host(vec![module("myapp", "(type c_t)\n")]);
        let flags = |section: &SelinuxSection| -> Vec<(Vec<String>, bool)> {
            let mut flags: Vec<(Vec<String>, bool)> = section.module_conflicts[0]
                .variants
                .iter()
                .map(|v| (v.hosts.clone(), v.redacted))
                .collect();
            flags.sort();
            flags
        };

        let ab = merge(vec![a.clone(), b.clone()], &["a", "b"]);
        assert_eq!(
            flags(&ab),
            vec![(hosts(&["a"]), true), (hosts(&["b"]), false)]
        );
        let remerged = merge_selinux_modules(&[(None, &ab), (Some("c"), &c)], 3).1;
        let direct = merge(vec![a, b, c], &["a", "b", "c"]);
        assert_eq!(remerged, direct.module_conflicts);
        assert_eq!(
            flags(&direct),
            vec![
                (hosts(&["a"]), true),
                (hosts(&["b"]), false),
                (hosts(&["c"]), false)
            ]
        );
    }

    /// A host whose store inventory was not read in full records no module,
    /// and that must not read as a host with none: merged with B's `myapp`,
    /// A's own copy of it is not known, so B's copy is not carried for the
    /// fleet, and neither is anything else. The aggregate names A and the
    /// modules it withheld, and keeps doing so merged again: `merge(merge(a,
    /// b), c)` equals the direct merge of the three, a conflict between the
    /// complete hosts included. A complete fleet carries its modules.
    #[test]
    fn an_incomplete_host_withholds_the_fleet_modules() {
        let names = |list: &[&str]| -> Vec<ModuleName> {
            list.iter()
                .map(|n| ModuleName::try_from(n.to_string()).expect("a module name"))
                .collect()
        };
        let a = SelinuxSection {
            module_inventory: ModuleInventory::Incomplete,
            ..host(vec![])
        };
        let b = host(vec![module("myapp", V1), module("shared", SHARED)]);
        let c = host(vec![module("myapp", V2), module("other", V3)]);

        let ab = merge(vec![a.clone(), b.clone()], &["a", "b"]);
        assert!(ab.custom_modules.is_empty(), "{:?}", ab.custom_modules);
        assert!(ab.module_conflicts.is_empty());
        assert_eq!(
            ab.module_inventory,
            ModuleInventory::FleetIncomplete {
                hosts: hosts(&["a"]),
                withheld: names(&["myapp", "shared"]),
            }
        );

        let remerged = merge(vec![ab.clone(), c.clone()], &["fleet-ab", "c"]);
        let direct = merge(vec![a.clone(), b.clone(), c.clone()], &["a", "b", "c"]);
        assert_eq!(remerged, direct);
        assert!(direct.custom_modules.is_empty());
        assert!(direct.module_conflicts.is_empty());
        assert_eq!(
            direct.module_inventory,
            ModuleInventory::FleetIncomplete {
                hosts: hosts(&["a"]),
                withheld: names(&["myapp", "other", "shared"]),
            }
        );

        // The incomplete host merged last, after a conflict formed.
        let bc = merge(vec![b.clone(), c.clone()], &["b", "c"]);
        assert_eq!(bc.module_conflicts.len(), 1);
        let late = merge(vec![bc, a.clone()], &["fleet-bc", "a"]);
        assert_eq!(late.custom_modules, direct.custom_modules);
        assert_eq!(late.module_conflicts, direct.module_conflicts);
        assert_eq!(late.module_inventory, direct.module_inventory);

        // Two aggregates, each with an incomplete host: both are named.
        let d = SelinuxSection {
            module_inventory: ModuleInventory::Incomplete,
            ..host(vec![])
        };
        let cd = merge(vec![c.clone(), d], &["c", "d"]);
        let both = merge(vec![ab, cd], &["fleet-ab", "fleet-cd"]);
        assert_eq!(
            both.module_inventory,
            ModuleInventory::FleetIncomplete {
                hosts: hosts(&["a", "d"]),
                withheld: names(&["myapp", "other", "shared"]),
            }
        );

        let complete = merge(vec![b, c], &["b", "c"]);
        assert_eq!(complete.module_inventory, ModuleInventory::Complete);
        assert_eq!(complete.custom_modules.len(), 2);
    }

    /// The fleet warning names the hosts and the withheld modules and
    /// carries its code; a complete inventory, or one host's, has none.
    #[test]
    fn the_fleet_withholding_warning_names_hosts_and_modules() {
        use inspectah_core::types::selinux::FLEET_MODULES_WITHHELD_CODE;
        let inventory = ModuleInventory::FleetIncomplete {
            hosts: hosts(&["a", "d"]),
            withheld: vec![ModuleName::try_from("myapp".to_string()).expect("a name")],
        };
        let warning = inventory.fleet_warning().expect("a warning");
        assert_eq!(warning.code(), Some(FLEET_MODULES_WITHHELD_CODE));
        assert_eq!(
            warning.message,
            "SELinux custom policy modules withheld for the fleet: the module inventory of 2 \
             hosts (a, d) was not read in full, so which modules are in effect there is not \
             known; not carried: myapp"
        );
        assert!(ModuleInventory::Complete.fleet_warning().is_none());
        assert!(ModuleInventory::Incomplete.fleet_warning().is_none());
    }

    /// Schema 37's SELinux types serialize and load back equal: the mode
    /// facts as a host and as a fleet, a module, and a conflict's variant.
    #[test]
    fn selinux_37_round_trip() {
        fn round_trip<T>(value: &T)
        where
            T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
        {
            let json = serde_json::to_string(value).expect("serializes");
            let back: T = serde_json::from_str(&json).expect("loads back");
            assert_eq!(&back, value, "{json}");
        }

        let facts = HostSelinuxMode {
            configured: Some(SelinuxMode::Permissive),
            policy_type: Some("targeted".to_string()),
            kernel_selinux: Some(true),
            kernel_enforcing: Some(false),
            running: Some(SelinuxMode::Enforcing),
        };
        round_trip(&SelinuxModes::Host(facts.clone()));
        round_trip(&SelinuxModes::Fleet {
            hosts: BTreeMap::from([
                ("h1".to_string(), facts),
                ("h2".to_string(), Default::default()),
            ]),
        });
        round_trip(&LocalModule {
            redacted: true,
            aggregate: Some(AggregatePrevalence {
                count: 1,
                total: 2,
                hosts: hosts(&["h1"]),
                ..Default::default()
            }),
            ..module("myapp", V1)
        });
        round_trip(&ModuleVariant {
            digest: CilDigest::of(V1),
            hosts: hosts(&["h1", "h2"]),
            redacted: true,
        });
        round_trip(&ModuleInventory::Incomplete);
        round_trip(&ModuleInventory::FleetIncomplete {
            hosts: hosts(&["h1"]),
            withheld: vec![ModuleName::try_from("myapp".to_string()).expect("a name")],
        });
    }
}

// ===========================================================================
// Section adapter: KernelBoot
// ===========================================================================

#[test]
fn test_merge_kernelboot_sections_all_none() {
    let result = merge_kernelboot_sections(
        vec![None],
        1,
        &["h1".into()],
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(result.is_none());
}

#[test]
fn test_merge_kernelboot_sections_modules_and_snippets() {
    let s1 = KernelBootSection {
        cmdline: "root=/dev/sda1 console=ttyS0".into(),
        loaded_modules: vec![KernelModule {
            name: "vfio_pci".into(),
            ..Default::default()
        }],
        alternatives: vec![AlternativeEntry {
            name: "python3".into(),
            path: "/usr/bin/python3.11".into(),
            status: "auto".into(),
        }],
        ..Default::default()
    };
    let s2 = KernelBootSection {
        cmdline: "root=/dev/sda1 console=ttyS0".into(),
        loaded_modules: vec![
            KernelModule {
                name: "vfio_pci".into(),
                ..Default::default()
            },
            KernelModule {
                name: "br_netfilter".into(),
                ..Default::default()
            },
        ],
        alternatives: vec![AlternativeEntry {
            name: "python3".into(),
            path: "/usr/bin/python3.11".into(),
            status: "auto".into(),
        }],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_kernelboot_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // loaded_modules merged
    assert_eq!(result.loaded_modules.len(), 2);

    // alternatives deduped by name
    assert_eq!(result.alternatives.len(), 1);

    // The fleet pass merges the arguments (spec § 6.6); the merge picks no
    // whole command line.
    assert_eq!(result.cmdline, "");
}

/// A host's locale settings that set `LANG` alone.
fn lang(value: &str) -> inspectah_core::locale::LocaleSettings {
    inspectah_core::locale::LocaleSettings::parse(&format!("LANG={value}\n"))
}

#[test]
fn test_merge_kernelboot_most_prevalent_scalars() {
    // 3 hosts: 2 share tuned_active, 1 differs.
    // Most-prevalent value should win even though the differing host sorts first.
    let s_minority = KernelBootSection {
        cmdline: "root=/dev/sda1 quiet".into(),
        tuned_active: "balanced".into(),
        locale: Some(lang("en_US.UTF-8")),
        ..Default::default()
    };
    let s_majority1 = KernelBootSection {
        cmdline: "root=/dev/sda1 console=ttyS0".into(),
        tuned_active: "throughput-performance".into(),
        locale: Some(lang("de_DE.UTF-8")),
        ..Default::default()
    };
    let s_majority2 = KernelBootSection {
        cmdline: "root=/dev/sda1 console=ttyS0".into(),
        tuned_active: "throughput-performance".into(),
        locale: Some(lang("fr_FR.UTF-8")),
        ..Default::default()
    };
    // h1 sorts first but is minority; h2 and h3 are majority
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let result = merge_kernelboot_sections(
        vec![Some(s_minority), Some(s_majority1), Some(s_majority2)],
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Most-prevalent wins (2 of 3); the command line is the fleet pass's
    assert_eq!(result.cmdline, "");
    assert_eq!(result.tuned_active, "throughput-performance");

    // locale uses first-host (h1), NOT most-prevalent
    assert_eq!(result.locale, Some(lang("en_US.UTF-8")));
}

// ===========================================================================
// Section adapter: NonRpm
// ===========================================================================

#[test]
fn test_merge_nonrpm_sections_all_none() {
    let result = merge_nonrpm_sections(
        vec![None],
        1,
        &["h1".into()],
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert!(result.is_none());
}

#[test]
fn test_merge_nonrpm_sections_items_and_env_files() {
    let s1 = NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            name: "myapp".into(),
            path: "/opt/myapp".into(),
            ..Default::default()
        }],
        env_files: vec![ConfigFileEntry {
            path: "/etc/sysconfig/myapp".into(),
            content: "FOO=bar".into(),
            ..Default::default()
        }],
    };
    let s2 = NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            name: "myapp".into(),
            path: "/opt/myapp".into(),
            ..Default::default()
        }],
        env_files: vec![ConfigFileEntry {
            path: "/etc/sysconfig/myapp".into(),
            content: "FOO=baz".into(), // different content = different variant
            ..Default::default()
        }],
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_nonrpm_sections(
        vec![Some(s1), Some(s2)],
        2,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Items merged by name
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].aggregate.as_ref().unwrap().count, 2);

    // env_files: same path, different content = 2 variants
    assert_eq!(result.env_files.len(), 2);
}

// ===========================================================================
// Section adapter: UsersGroups
// ===========================================================================

#[test]
fn test_merge_usersgroups_sections_all_none() {
    let result = merge_usersgroups_sections(vec![None], 1, &["h1".into()], None);
    assert!(result.is_none());
}

#[test]
fn test_merge_usersgroups_sections_dedup_by_name() {
    let s1 = UserGroupSection {
        users: vec![serde_json::json!({
            "name": "alice",
            "uid": 1000,
            "gid": 1000,
            "supplementary_groups": ["wheel"],
            "primary_group": "alice",
            "group_gids": {"alice": 1000, "wheel": 10}
        })],
        groups: vec![serde_json::json!({
            "name": "devops",
            "gid": 2000,
            "members": ["alice"]
        })],
        sudoers_rules: vec!["alice ALL=(ALL) NOPASSWD:ALL".into()],
        passwd_entries: vec!["alice:x:1000:1000::/home/alice:/bin/bash".into()],
        ..Default::default()
    };
    let s2 = UserGroupSection {
        users: vec![
            serde_json::json!({
                "name": "alice",
                "uid": 1000,
                "gid": 1000,
                "supplementary_groups": ["docker"],
                "primary_group": "alice",
                "group_gids": {"alice": 1000, "docker": 975}
            }),
            serde_json::json!({
                "name": "bob",
                "uid": 1001,
                "gid": 1001,
                "supplementary_groups": ["wheel"],
                "primary_group": "bob",
                "group_gids": {"bob": 1001, "wheel": 10}
            }),
        ],
        groups: vec![serde_json::json!({
            "name": "devops",
            "gid": 2000,
            "members": ["alice", "bob"]
        })],
        sudoers_rules: vec![
            "alice ALL=(ALL) NOPASSWD:ALL".into(),
            "bob ALL=(ALL) NOPASSWD:ALL".into(),
        ],
        passwd_entries: vec![
            "alice:x:1000:1000::/home/alice:/bin/bash".into(),
            "bob:x:1001:1001::/home/bob:/bin/bash".into(),
        ],
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into()];
    let result = merge_usersgroups_sections(vec![Some(s1), Some(s2)], 2, &hostnames, None).unwrap();

    // Users deduped by name: alice (merged groups), bob
    assert_eq!(result.users.len(), 2);

    // alice's supplementary groups are the union, and every one of them
    // keeps a recorded gid. The fields are the ones the collector writes:
    // an older form of this test passed on a `groups` field it never does.
    let alice = result.users.iter().find(|u| u["name"] == "alice").unwrap();
    assert_eq!(
        alice["supplementary_groups"],
        serde_json::json!(["docker", "wheel"])
    );
    assert_eq!(
        alice["group_gids"],
        serde_json::json!({"alice": 1000, "docker": 975, "wheel": 10})
    );

    // Groups deduped: devops with merged members
    assert_eq!(result.groups.len(), 1);
    let devops = &result.groups[0];
    let members = devops["members"].as_array().unwrap();
    assert!(members.contains(&serde_json::json!("alice")));
    assert!(members.contains(&serde_json::json!("bob")));

    // String lists deduped
    assert_eq!(result.sudoers_rules.len(), 2);
    assert_eq!(result.passwd_entries.len(), 2);
}

// ===========================================================================
// Regression: baseline fields sourced from winning baseline host, not first
// ===========================================================================

#[test]
fn test_merge_rpm_sections_baseline_from_winning_host_not_first() {
    // host-a (index 0) has a DIFFERENT target_image than host-b/host-c.
    // The winning baseline should come from host-b (index 1), not host-a.
    let s_a = RpmSection {
        base_image: Some("quay.io/rhel:9.3".into()),
        baseline_package_names: Some(vec!["old-pkg".into()]),

        baseline_suppressed: Some(vec!["not-suppressed-a".into()]),
        ..Default::default()
    };
    let s_b = RpmSection {
        base_image: Some("quay.io/rhel:9.4".into()),
        baseline_package_names: Some(vec!["correct-pkg".into()]),

        baseline_suppressed: Some(vec!["suppressed-b".into()]),
        ..Default::default()
    };
    let s_c = RpmSection {
        base_image: Some("quay.io/rhel:9.4".into()),
        baseline_package_names: Some(vec!["correct-pkg".into()]),

        baseline_suppressed: Some(vec!["suppressed-b".into()]),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["host-a".into(), "host-b".into(), "host-c".into()];

    // Baseline host is index 1 (host-b), NOT index 0 (host-a)
    let (result, _) = merge_rpm_sections(
        vec![Some(s_a), Some(s_b), Some(s_c)],
        3,
        &hostnames,
        Some(1),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // RPM section must use host-b's baseline data, not host-a's
    assert_eq!(result.base_image, Some("quay.io/rhel:9.4".into()));
    assert_eq!(
        result.baseline_package_names,
        Some(vec!["correct-pkg".into()])
    );
    assert_eq!(
        result.baseline_suppressed,
        Some(vec!["suppressed-b".into()])
    );
}

#[test]
fn test_merge_rpm_sections_no_baseline_gives_defaults() {
    // When no baseline is selected, baseline-bearing fields should be defaults
    let s1 = RpmSection {
        base_image: Some("quay.io/rhel:9.4".into()),
        baseline_package_names: Some(vec!["some-pkg".into()]),

        baseline_suppressed: Some(vec!["suppressed".into()]),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["host-a".into()];

    // baseline_host_idx = None means no baseline was selected
    let (result, _) = merge_rpm_sections(
        vec![Some(s1)],
        1,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(result.base_image, None);
    assert_eq!(result.baseline_package_names, None);
    assert_eq!(result.baseline_suppressed, None);
}

// ===========================================================================
// Regression: non-variant merge_items picks most-prevalent payload, not first
// ===========================================================================

#[test]
fn test_merge_items_representative_is_most_prevalent_payload() {
    // httpd.x86_64 on 3 hosts: host-a has version "1.0", host-b and host-c
    // have version "2.0". The merged representative must carry "2.0" (majority),
    // not "1.0" (first by hostname sort order).
    let items: Vec<(usize, PackageEntry)> = vec![
        (
            0,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                version: "1.0".into(),
                ..Default::default()
            },
        ),
        (
            1,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                version: "2.0".into(),
                ..Default::default()
            },
        ),
        (
            2,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                version: "2.0".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames: Vec<String> = vec!["host-a".into(), "host-b".into(), "host-c".into()];
    let merged = merge_items(
        items,
        3,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 1);
    // Majority version wins — NOT first host
    assert_eq!(merged[0].version, "2.0");
    // All 3 hosts contributed this identity key
    let agg = merged[0].aggregate.as_ref().unwrap();
    assert_eq!(agg.count, 3);
    assert_eq!(agg.total, 3);
    assert_eq!(agg.hosts, vec!["host-a", "host-b", "host-c"]);
    assert!(merged[0].disposition.is_included());
}

#[test]
fn test_merge_items_representative_tie_break_by_payload_hash() {
    // httpd.x86_64 on 4 hosts: 2 have version "1.0", 2 have version "2.0".
    // Tie-break: the lower payload hash wins (spec § 6.8), whichever host
    // sorts first.
    let items: Vec<(usize, PackageEntry)> = vec![
        (
            0,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                version: "1.0".into(),
                ..Default::default()
            },
        ),
        (
            1,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                version: "2.0".into(),
                ..Default::default()
            },
        ),
        (
            2,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                version: "1.0".into(),
                ..Default::default()
            },
        ),
        (
            3,
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                version: "2.0".into(),
                ..Default::default()
            },
        ),
    ];
    let hostnames: Vec<String> = vec![
        "host-a".into(),
        "host-b".into(),
        "host-c".into(),
        "host-d".into(),
    ];
    let merged = merge_items(
        items,
        4,
        &hostnames,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    );
    assert_eq!(merged.len(), 1);
    let payload = |version: &str| {
        inspectah_core::types::hash::value_hash(&PackageEntry {
            name: "httpd".into(),
            arch: "x86_64".into(),
            version: version.into(),
            ..Default::default()
        })
        .expect("a package row serializes")
    };
    let expected = if payload("1.0") < payload("2.0") {
        "1.0"
    } else {
        "2.0"
    };
    assert_eq!(merged[0].version, expected);
    let agg = merged[0].aggregate.as_ref().unwrap();
    assert_eq!(agg.count, 4);
    assert_eq!(agg.total, 4);
}

// ---------------------------------------------------------------------------
// Explicit facts in merge_rpm_sections (spec § 4.4, § 6.3)
// ---------------------------------------------------------------------------

/// Every package keeps its row. A package explicit on every host with leaf
/// data is a fleet leaf, any other an auto package, and each row records
/// on how many hosts it is explicit.
#[test]
fn test_aggregate_explicit_facts_keep_every_package() {
    let host_a = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "perl-libs".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into()]),
        auto_packages: Some(vec!["perl-libs.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": ["perl-libs.x86_64"]}),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "perl-libs".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into()]),
        auto_packages: Some(vec!["perl-libs.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": ["perl-libs.x86_64"]}),
        ..Default::default()
    });

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, _conflicts) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    let explicit_on: Vec<(&str, Option<u32>)> = merged
        .packages_added
        .iter()
        .map(|p| (p.name.as_str(), p.aggregate.as_ref().unwrap().explicit_on))
        .collect();
    assert_eq!(explicit_on, [("git", Some(2)), ("perl-libs", Some(0))]);

    assert_eq!(merged.leaf_packages, Some(vec!["git.x86_64".into()]));
    assert_eq!(merged.auto_packages, Some(vec!["perl-libs.x86_64".into()]));

    // leaf_dep_tree holds the fleet leaves only
    let tree = merged.leaf_dep_tree.as_object().unwrap();
    assert_eq!(tree.len(), 1);
    assert!(tree.contains_key("git.x86_64"));

    // coverage metadata — uses total_hosts param (2), not sections.len()
    assert_eq!(merged.leaf_authority_hosts, Some(2));
    assert_eq!(merged.leaf_total_hosts, Some(2));
}

/// Every package gets its closures from every host with leaf data that
/// has it: `git`, a leaf on both, `app`, which only `host-a` has, and the
/// auto packages. `app`'s closure keeps `helper`, user-installed on
/// `host-a` and a dependency on `host-b`.
///
/// What a package certainly installs is what it certainly installs on
/// every such host: `git` requires `helper` on `host-b` only, so the fleet
/// image may install it with `git` but need not, and it moves to the
/// alternatives. Those join everything either map records on any host:
/// `host-a`'s `git` may also install `ruby`, one of several providers
/// there.
#[test]
fn test_aggregate_dep_closures_cover_every_package() {
    let pkg = |name: &str| PackageEntry {
        name: name.into(),
        arch: "x86_64".into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let closures =
        |entries: &[(&str, &[&str])]| -> std::collections::BTreeMap<String, Vec<String>> {
            entries
                .iter()
                .map(|(id, deps)| (id.to_string(), deps.iter().map(|d| d.to_string()).collect()))
                .collect()
        };
    let host_a = Some(RpmSection {
        packages_added: vec![pkg("git"), pkg("app"), pkg("helper"), pkg("perl-libs")],
        leaf_packages: Some(vec![
            "app.x86_64".into(),
            "git.x86_64".into(),
            "helper.x86_64".into(),
        ]),
        auto_packages: Some(vec!["perl-libs.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({
            "app.x86_64": [],
            "git.x86_64": ["perl-libs.x86_64"],
            "helper.x86_64": [],
        }),
        dep_closures: Some(closures(&[
            ("app.x86_64", &["helper.x86_64"]),
            ("git.x86_64", &["perl-libs.x86_64"]),
            ("helper.x86_64", &[]),
            ("perl-libs.x86_64", &[]),
        ])),
        dep_alternatives: Some(closures(&[
            ("app.x86_64", &[]),
            ("git.x86_64", &["ruby.x86_64"]),
            ("helper.x86_64", &[]),
            ("perl-libs.x86_64", &[]),
        ])),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![pkg("git"), pkg("helper"), pkg("perl-libs")],
        leaf_packages: Some(vec!["git.x86_64".into()]),
        auto_packages: Some(vec!["helper.x86_64".into(), "perl-libs.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": ["helper.x86_64", "perl-libs.x86_64"]}),
        dep_closures: Some(closures(&[
            ("git.x86_64", &["helper.x86_64", "perl-libs.x86_64"]),
            ("helper.x86_64", &[]),
            ("perl-libs.x86_64", &[]),
        ])),
        ..Default::default()
    });

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    let kept: Vec<&str> = merged
        .packages_added
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(kept, ["app", "git", "helper", "perl-libs"]);
    assert_eq!(
        merged.dep_closures,
        Some(closures(&[
            ("app.x86_64", &["helper.x86_64"]),
            ("git.x86_64", &["perl-libs.x86_64"]),
            ("helper.x86_64", &[]),
            ("perl-libs.x86_64", &[]),
        ]))
    );
    assert_eq!(
        merged.dep_alternatives,
        Some(closures(&[
            ("app.x86_64", &[]),
            ("git.x86_64", &["helper.x86_64", "ruby.x86_64"]),
            ("helper.x86_64", &[]),
            ("perl-libs.x86_64", &[]),
        ]))
    );
}

// ---------------------------------------------------------------------------
// Explicit-fact edge cases
// ---------------------------------------------------------------------------

#[test]
fn test_aggregate_leaf_on_some_hosts_is_auto() {
    // host_a: git + htop both leaf
    // host_b: git leaf, htop auto (not in leaf_packages)
    // Result: git is a fleet leaf; htop keeps its row as an auto package,
    // explicit on one host
    let host_a = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "htop".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into(), "htop.x86_64".into()]),
        auto_packages: Some(vec![]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": [], "htop.x86_64": []}),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "htop".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into()]),
        auto_packages: Some(vec!["htop.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": ["htop.x86_64"]}),
        ..Default::default()
    });

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(merged.leaf_packages, Some(vec!["git.x86_64".into()]));
    assert_eq!(merged.auto_packages, Some(vec!["htop.x86_64".into()]));
    assert_eq!(merged.packages_added.len(), 2);
    let htop = merged
        .packages_added
        .iter()
        .find(|p| p.name == "htop")
        .unwrap();
    assert_eq!(htop.aggregate.as_ref().unwrap().explicit_on, Some(1));
}

#[test]
fn test_aggregate_leaf_intersection_skips_degraded_hosts() {
    // host_a: vim leaf (authoritative)
    // host_b: vim present but leaf_packages: None (degraded)
    // Result: vim is a fleet leaf, leaf_authority_hosts=1, leaf_total_hosts=2
    let host_a = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "vim".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: Some(vec!["vim.x86_64".into()]),
        auto_packages: Some(vec![]),
        leaf_dep_tree: serde_json::json!({"vim.x86_64": []}),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "vim".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: None,
        auto_packages: None,
        leaf_dep_tree: serde_json::json!({}),
        ..Default::default()
    });

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Only one host has leaf data, so its facts decide
    assert_eq!(merged.leaf_packages, Some(vec!["vim.x86_64".into()]));
    assert_eq!(merged.packages_added.len(), 1);
    assert_eq!(merged.packages_added[0].name, "vim");

    // Coverage metadata
    assert_eq!(merged.leaf_authority_hosts, Some(1));
    assert_eq!(merged.leaf_total_hosts, Some(2));
}

#[test]
fn test_aggregate_leaf_intersection_all_degraded() {
    // Both hosts: leaf_packages: None
    // Result: leaf_packages=None, auto_packages=None, leaf_dep_tree={},
    //         packages_added kept (no filtering), authority=0, total=2
    let host_a = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "git".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: None,
        auto_packages: None,
        leaf_dep_tree: serde_json::json!({}),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "git".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: None,
        auto_packages: None,
        leaf_dep_tree: serde_json::json!({}),
        ..Default::default()
    });

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Full degraded triplet
    assert_eq!(merged.leaf_packages, None);
    assert_eq!(merged.auto_packages, None);
    assert_eq!(merged.leaf_dep_tree, serde_json::json!({}));

    // packages_added NOT filtered (no authoritative data)
    assert_eq!(merged.packages_added.len(), 1);
    assert_eq!(merged.packages_added[0].name, "git");

    // Coverage metadata
    assert_eq!(merged.leaf_authority_hosts, Some(0));
    assert_eq!(merged.leaf_total_hosts, Some(2));
}

#[test]
fn test_aggregate_leaf_intersection_authoritative_empty() {
    // host_a: git leaf
    // host_b: leaf_packages = Some(vec![]) — authoritative but empty
    // Result: git is explicit on one host of two, so auto; it keeps its row
    let host_a = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "git".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: Some(vec!["git.x86_64".into()]),
        auto_packages: Some(vec![]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": []}),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "git".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: Some(vec![]),
        auto_packages: Some(vec![]),
        leaf_dep_tree: serde_json::json!({}),
        ..Default::default()
    });

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(merged.leaf_packages, Some(vec![]));
    assert_eq!(merged.auto_packages, Some(vec!["git.x86_64".into()]));
    assert_eq!(merged.packages_added.len(), 1);
    assert_eq!(
        merged.packages_added[0]
            .aggregate
            .as_ref()
            .unwrap()
            .explicit_on,
        Some(1)
    );

    // Both hosts are authoritative
    assert_eq!(merged.leaf_authority_hosts, Some(2));
    assert_eq!(merged.leaf_total_hosts, Some(2));
}

#[test]
fn test_aggregate_leaf_dep_tree_donor_from_authoritative_host() {
    // "alpha" sorts first but is degraded (leaf_packages: None, leaf_dep_tree: {})
    // "beta" sorts second but is authoritative (leaf_packages: Some, leaf_dep_tree: real data)
    // Result: dep tree comes from beta, not alpha
    let host_alpha = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "curl".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: None,
        auto_packages: None,
        leaf_dep_tree: serde_json::json!({}),
        ..Default::default()
    });
    let host_beta = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "curl".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into(), "curl.x86_64".into()]),
        auto_packages: Some(vec![]),
        leaf_dep_tree: serde_json::json!({
            "git.x86_64": ["perl-libs.x86_64"],
            "curl.x86_64": ["libcurl.x86_64"]
        }),
        ..Default::default()
    });

    // "alpha" sorts before "beta" — degraded host is first alphabetically
    let hostnames = vec!["alpha".into(), "beta".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_alpha, host_beta],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Dep tree must come from beta (authoritative), NOT alpha (degraded)
    let tree = merged.leaf_dep_tree.as_object().unwrap();
    assert_eq!(
        tree.len(),
        2,
        "dep tree must have entries from authoritative host"
    );
    assert!(tree.contains_key("git.x86_64"));
    assert!(tree.contains_key("curl.x86_64"));

    // Verify actual dep content
    assert_eq!(tree["git.x86_64"], serde_json::json!(["perl-libs.x86_64"]));
    assert_eq!(tree["curl.x86_64"], serde_json::json!(["libcurl.x86_64"]));

    // Coverage metadata
    assert_eq!(merged.leaf_authority_hosts, Some(1));
    assert_eq!(merged.leaf_total_hosts, Some(2));
}

#[test]
fn test_aggregate_leaf_intersection_order_independent() {
    // Same data, different hostname ordering
    // Result: identical leaf_packages in both cases, sorted by canonical identity
    let make_section = || RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "vim".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into(), "vim.x86_64".into()]),
        auto_packages: Some(vec![]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": [], "vim.x86_64": []}),
        ..Default::default()
    };

    // Order 1: host-a first, host-b second
    let hostnames_1 = vec!["host-a".into(), "host-b".into()];
    let (merged_1, _) = merge_rpm_sections(
        vec![Some(make_section()), Some(make_section())],
        2,
        &hostnames_1,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // Order 2: host-b first, host-a second
    let hostnames_2 = vec!["host-b".into(), "host-a".into()];
    let (merged_2, _) = merge_rpm_sections(
        vec![Some(make_section()), Some(make_section())],
        2,
        &hostnames_2,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // leaf_packages must be identical regardless of input order
    assert_eq!(merged_1.leaf_packages, merged_2.leaf_packages);

    // packages_added names must be in the same order
    let names_1: Vec<&str> = merged_1
        .packages_added
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    let names_2: Vec<&str> = merged_2
        .packages_added
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names_1, names_2);
}

#[test]
fn test_aggregate_leaf_intersection_multiarch_identity() {
    // glibc.x86_64 is leaf, glibc.i686 is auto (on both hosts)
    // Result: each arch is its own row and its own fact
    let make_host = || RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                arch: "i686".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["glibc.x86_64".into()]),
        auto_packages: Some(vec!["glibc.i686".into()]),
        leaf_dep_tree: serde_json::json!({"glibc.x86_64": ["glibc.i686"]}),
        ..Default::default()
    };

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, _) = merge_rpm_sections(
        vec![Some(make_host()), Some(make_host())],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    let rows: Vec<(String, Option<u32>)> = merged
        .packages_added
        .iter()
        .map(|p| {
            (
                format!("{}.{}", p.name, p.arch),
                p.aggregate.as_ref().unwrap().explicit_on,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("glibc.i686".to_string(), Some(0)),
            ("glibc.x86_64".to_string(), Some(2))
        ]
    );
    assert_eq!(merged.leaf_packages, Some(vec!["glibc.x86_64".into()]));
    assert_eq!(merged.auto_packages, Some(vec!["glibc.i686".into()]));
}

#[test]
fn test_aggregate_leaf_intersection_host_absent_package() {
    // host_a: git + vim both leaf
    // host_b: only vim leaf (git not present at all)
    // Result: both are fleet leaves: explicit on every host with leaf data
    // that has them
    let host_a = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "vim".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into(), "vim.x86_64".into()]),
        auto_packages: Some(vec![]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": [], "vim.x86_64": []}),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "vim".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: Some(vec!["vim.x86_64".into()]),
        auto_packages: Some(vec![]),
        leaf_dep_tree: serde_json::json!({"vim.x86_64": []}),
        ..Default::default()
    });

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(
        merged.leaf_packages,
        Some(vec!["git.x86_64".into(), "vim.x86_64".into()])
    );
    assert_eq!(merged.packages_added.len(), 2);
    // Their includes are the fleet pass's (`decide_fleet`).
}

#[test]
fn test_aggregate_repo_conflicts_cover_auto_packages() {
    // git: baseos on both hosts (no conflict, leaf)
    // perl-libs: epel on host_a, appstream on host_b (conflict, auto)
    // Result: perl-libs keeps its row, so its conflict is recorded
    let host_a = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "perl-libs".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "epel".into(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into()]),
        auto_packages: Some(vec!["perl-libs.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": ["perl-libs.x86_64"]}),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "baseos".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "perl-libs".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into()]),
        auto_packages: Some(vec!["perl-libs.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({"git.x86_64": ["perl-libs.x86_64"]}),
        ..Default::default()
    });

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, repo_conflicts) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert!(
        repo_conflicts.contains_key("perl-libs.x86_64"),
        "{repo_conflicts:?}"
    );
    assert!(!repo_conflicts.contains_key("git.x86_64"));
    assert_eq!(merged.packages_added.len(), 2);
}

#[test]
fn test_aggregate_leaf_triplet_coherence() {
    // 3 packages, 2 hosts with different leaf sets
    // host_a: git + vim leaf, curl auto
    // host_b: git + curl leaf, vim auto
    // Only git is a leaf on both
    // Result: leaf_packages, auto_packages, leaf_dep_tree and packages_added
    //         agree. Every package in packages_added is in exactly one of
    //         leaf_packages and auto_packages.
    let host_a = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "vim".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "curl".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into(), "vim.x86_64".into()]),
        auto_packages: Some(vec!["curl.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({
            "git.x86_64": ["perl-libs.x86_64"],
            "vim.x86_64": ["ncurses.x86_64"]
        }),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "git".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "vim".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "curl".into(),
                arch: "x86_64".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["git.x86_64".into(), "curl.x86_64".into()]),
        auto_packages: Some(vec!["vim.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({
            "git.x86_64": ["perl-libs.x86_64"],
            "curl.x86_64": ["libcurl.x86_64"]
        }),
        ..Default::default()
    });

    let hostnames = vec!["host-a".into(), "host-b".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(merged.leaf_packages, Some(vec!["git.x86_64".into()]));
    assert_eq!(
        merged.auto_packages,
        Some(vec!["curl.x86_64".into(), "vim.x86_64".into()])
    );

    // leaf_dep_tree: only contains entries for fleet leaves
    let tree = merged.leaf_dep_tree.as_object().unwrap();
    assert_eq!(tree.len(), 1);
    assert!(tree.contains_key("git.x86_64"));
    assert!(!tree.contains_key("vim.x86_64"), "vim is auto on host_b");
    assert!(!tree.contains_key("curl.x86_64"), "curl is auto on host_a");

    assert_eq!(merged.packages_added.len(), 3);

    // Coherence: every package in packages_added is in exactly one list
    let leaf_set: std::collections::HashSet<String> = merged
        .leaf_packages
        .iter()
        .chain(merged.auto_packages.iter())
        .flatten()
        .cloned()
        .collect();
    assert_eq!(leaf_set.len(), 3);
    for pkg in &merged.packages_added {
        let id = format!("{}.{}", pkg.name, pkg.arch);
        assert!(leaf_set.contains(&id), "{id} is in one list");
    }

    // Coverage metadata
    assert_eq!(merged.leaf_authority_hosts, Some(2));
    assert_eq!(merged.leaf_total_hosts, Some(2));
}

#[test]
fn test_aggregate_leaf_survivor_kept_beside_a_degraded_host() {
    // host_a (authoritative): vim is leaf, present
    // host_b (degraded): vim absent, leaf_packages: None
    // vim keeps its row; its include is the fleet pass's.
    let host_a = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "vim".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: Some(vec!["vim.x86_64".into()]),
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![],
        leaf_packages: None, // degraded
        ..Default::default()
    });

    let hostnames = vec!["alpha".into(), "beta".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    // vim must be in packages_added AND include=true
    assert_eq!(merged.packages_added.len(), 1);
    assert_eq!(merged.packages_added[0].name, "vim");
}

#[test]
fn test_aggregate_degraded_state_json_contract() {
    // All degraded aggregate merge
    let host_a = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "vim".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: None,
        ..Default::default()
    });
    let host_b = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "vim".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        leaf_packages: None,
        ..Default::default()
    });

    let hostnames = vec!["a".into(), "b".into()];
    let (merged, _) = merge_rpm_sections(
        vec![host_a, host_b],
        2,
        &hostnames,
        None,
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    let json = serde_json::to_value(&merged).unwrap();
    assert!(
        json["leaf_packages"].is_null(),
        "degraded leaf_packages must be null"
    );
    assert!(
        json["auto_packages"].is_null(),
        "degraded auto_packages must be null"
    );
    assert_eq!(
        json["leaf_dep_tree"],
        serde_json::json!({}),
        "degraded leaf_dep_tree must be empty object"
    );
    assert_eq!(
        json["leaf_authority_hosts"], 0,
        "all-degraded authority must be 0"
    );
    assert_eq!(
        json["leaf_total_hosts"], 2,
        "total hosts must reflect aggregate size"
    );
}

/// A carried unit from the vendor directory, owned as given.
fn test_carried_unit(
    name: inspectah_core::types::units::UnitName,
    owning_package: Option<String>,
) -> inspectah_core::types::units::CarriedUnit {
    use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
    let fragment = UnitFragment::Vendor {
        file: name.clone(),
        owning_package,
    };
    CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
        .expect("a test unit is carried")
}

/// An administrator's mount finding for `unit`, written in `/etc`.
fn admin_mount_finding(
    unit: &str,
    state: Option<UnitState>,
    mount_point: &str,
    nofail: bool,
) -> inspectah_core::types::units::MountUnitFinding {
    use inspectah_core::types::units::{AdvisoryUnit, MountUnitFinding, UnitFragment, UnitSubject};
    let name: inspectah_core::types::units::UnitName = unit.to_owned().try_into().unwrap();
    let fragment = UnitFragment::Local { file: name.clone() };
    MountUnitFinding {
        unit: AdvisoryUnit::try_from(UnitSubject::new(name, fragment).expect("a subject"))
            .expect("an administrator's storage unit"),
        state_change: state.map(|s| (s, None)),
        mount_point: Some(mount_point.into()),
        nofail: Some(nofail),
        aggregate: None,
    }
}

/// § 12: `mount_findings` merge by unit name, one row per name, its
/// `aggregate` naming every host that recorded it. Hosts that disagree
/// about a field keep one host's whole finding: the value the most hosts
/// recorded, a tie broken by the finding's hash (spec § 6.8; § 6.4 gives a
/// mount finding no tie rule of its own), so the same finding wins in
/// either hostname order. A finding on some hosts only is still a row (it
/// has no include flag to narrow), with its count.
#[test]
fn mount_findings_merge_to_one_row_per_unit_name() {
    use UnitState::{Enabled, Masked};
    let section = |findings| UnitSection {
        mount_findings: findings,
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let masked_opt = || admin_mount_finding("opt.mount", Some(Masked), "/opt", true);
    let other_opt = || admin_mount_finding("opt.mount", None, "/opt/x", false);
    let merge = |h1_opt, h2_opt| {
        merge_service_sections(
            vec![
                Some(section(vec![
                    admin_mount_finding("srv.mount", Some(Enabled), "/srv", false),
                    admin_mount_finding("data.mount", Some(Enabled), "/data", true),
                    h1_opt,
                ])),
                Some(section(vec![
                    admin_mount_finding("srv.mount", Some(Enabled), "/srv", true),
                    h2_opt,
                ])),
                Some(section(vec![admin_mount_finding(
                    "srv.mount",
                    Some(Enabled),
                    "/srv",
                    true,
                )])),
            ],
            &[],
            3,
            &hostnames,
            &inspectah_core::aggregate::merge::ClassPaths::default(),
        )
        .unwrap()
    };
    let result = merge(masked_opt(), other_opt());
    let swapped = merge(other_opt(), masked_opt());
    // The tied opt.mount finding wins by its hash, whichever host has it.
    let opt = result.mount_findings[1].clone();
    let mut opt_swapped = swapped.mount_findings[1].clone();
    assert_eq!(opt.unit.name().as_unit_name().as_str(), "opt.mount");
    opt_swapped.aggregate = opt.aggregate.clone();
    assert_eq!(opt, opt_swapped, "the tie does not follow host order");
    let opt_point = opt.mount_point.clone();
    let opt_nofail = opt.nofail;
    // Unit name, mount point, nofail, count and hosts of each merged row.
    type Row<'a> = (&'a str, Option<&'a str>, Option<bool>, i32, Vec<String>);
    let rows: Vec<Row<'_>> = result
        .mount_findings
        .iter()
        .map(|f| {
            let aggregate = f.aggregate.as_ref().expect("an aggregate row");
            (
                f.unit.name().as_unit_name().as_str(),
                f.mount_point.as_deref(),
                f.nofail,
                aggregate.count,
                aggregate.hosts.clone(),
            )
        })
        .collect();
    let hosts = |names: &[&str]| names.iter().map(|h| (*h).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            ("data.mount", Some("/data"), Some(true), 1, hosts(&["h1"])),
            // A tie between h1 and h2: the finding the hash picks, both
            // hosts counted.
            (
                "opt.mount",
                opt_point.as_deref(),
                opt_nofail,
                2,
                hosts(&["h1", "h2"])
            ),
            // h2 and h3 agree: their finding, every host counted.
            (
                "srv.mount",
                Some("/srv"),
                Some(true),
                3,
                hosts(&["h1", "h2", "h3"])
            ),
        ]
    );
    assert!(
        [masked_opt(), other_opt()]
            .iter()
            .any(|f| (&f.mount_point, f.nofail, f.state_change)
                == (&opt.mount_point, opt.nofail, opt.state_change)),
        "one host's whole finding: {opt:?}"
    );
    assert!(
        result
            .mount_findings
            .iter()
            .all(|f| f.aggregate.as_ref().is_some_and(|a| a.total == 3))
    );
}

// ---------------------------------------------------------------------------
// § 12: the phase 4 fields of a state change, and the link findings
// ---------------------------------------------------------------------------

/// A unit name for a test.
fn unit_name(unit: &str) -> inspectah_core::types::units::UnitName {
    unit.to_owned().try_into().expect("a test unit name")
}

/// An `Also=` member recorded with `links` and the vendor drop-ins named.
fn member(
    unit: &str,
    links: inspectah_core::types::units::MemberLinks,
    vendor_drop_ins: &[&str],
) -> inspectah_core::types::units::AlsoMember {
    inspectah_core::types::units::AlsoMember {
        unit: unit_name(unit),
        links,
        vendor_drop_ins: vendor_drop_ins.iter().map(|n| (*n).to_owned()).collect(),
    }
}

/// `bundle.service` enabled, recorded with `also`, `install_drop_ins` and
/// `vendor_drop_ins`.
fn bundle_change(
    also: Vec<inspectah_core::types::units::AlsoMember>,
    install_drop_ins: &[&str],
    vendor_drop_ins: &[&str],
) -> UnitStateChange {
    let mut change = UnitStateChange::new(
        test_carried_unit(unit_name("bundle.service"), Some("bundle".into())),
        UnitState::Enabled,
        Some(PresetDefault::Disable),
    )
    .expect("a vendor unit can be enabled");
    change.also = also;
    change.install_drop_ins = install_drop_ins.iter().map(|p| (*p).to_owned()).collect();
    change.vendor_drop_ins = vendor_drop_ins.iter().map(|n| (*n).to_owned()).collect();
    change
}

/// A section holding `state_changes` alone.
fn changes_section(state_changes: Vec<UnitStateChange>) -> Option<UnitSection> {
    Some(UnitSection {
        state_changes,
        ..Default::default()
    })
}

/// Host names `h1`, `h2`, ... for `n` hosts, in hostname order.
fn host_names(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("h{i}")).collect()
}

/// § 12: the list fields of a state change are the union across every
/// host that has the unit. Within `also`, a member two hosts record with
/// different `links` becomes `Other`, a member both record alike keeps its
/// value, a member one host records is kept as recorded, and a member's
/// `vendor_drop_ins` is the union of the names. Members keep the order the
/// first host recorded, then each later host's new ones. The lists are the
/// same whichever host's row the merge keeps.
#[test]
fn a_state_change_merges_the_union_of_its_phase_4_lists() {
    use inspectah_core::types::units::MemberLinks::{Inert, Installed, Other, Unlinked};
    let h1 = bundle_change(
        vec![
            member("a.service", Installed, &["10-a.conf"]),
            member("b.service", Inert, &[]),
        ],
        &["/etc/systemd/system/bundle.service.d/10-x.conf"],
        &["10-x.conf"],
    );
    let h2 = bundle_change(
        vec![
            member("c.service", Installed, &[]),
            member("a.service", Unlinked, &["20-a.conf"]),
            member("b.service", Inert, &[]),
        ],
        &["/etc/systemd/system/bundle.service.d/20-y.conf"],
        &["20-y.conf", "10-x.conf"],
    );
    let result = merge_service_sections(
        vec![changes_section(vec![h1]), changes_section(vec![h2])],
        &[],
        2,
        &host_names(2),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .expect("a merged section");
    assert_eq!(result.state_changes.len(), 1, "one row per unit name");
    let merged = &result.state_changes[0];
    assert_eq!(
        merged.also,
        vec![
            member("a.service", Other, &["10-a.conf", "20-a.conf"]),
            member("b.service", Inert, &[]),
            member("c.service", Installed, &[]),
        ]
    );
    assert_eq!(
        merged.install_drop_ins,
        [
            "/etc/systemd/system/bundle.service.d/10-x.conf",
            "/etc/systemd/system/bundle.service.d/20-y.conf",
        ]
    );
    assert_eq!(merged.vendor_drop_ins, ["10-x.conf", "20-y.conf"]);
    assert_eq!(merged.aggregate.as_ref().map(|a| a.count), Some(2));

    // Control: one host alone keeps its lists as recorded.
    let alone = merge_service_sections(
        vec![changes_section(vec![bundle_change(
            vec![member("a.service", Unlinked, &["20-a.conf"])],
            &[],
            &[],
        )])],
        &[],
        1,
        &host_names(1),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .expect("a merged section");
    assert_eq!(
        alone.state_changes[0].also,
        vec![member("a.service", Unlinked, &["20-a.conf"])]
    );
}

/// `dirsrv@example.service` enabled, recorded with the configuration and
/// data paths given.
fn instance_change(required_config: &[&str], data_paths: &[&str]) -> UnitStateChange {
    let name = unit_name("dirsrv@example.service");
    let mut change = UnitStateChange::new(
        test_carried_unit(name, Some("389-ds-base".into())),
        UnitState::Enabled,
        Some(PresetDefault::Disable),
    )
    .expect("an instance can be enabled");
    change.required_config = required_config.iter().map(|p| (*p).to_owned()).collect();
    change.data_paths = data_paths.iter().map(|p| (*p).to_owned()).collect();
    change
}

/// T44: two hosts' `needs_unknown` merge, in either host order.
/// § 12: an instance whose needs one host could not read keeps that
/// host's `needs_unknown` on the merged row, whichever host's row the
/// merge keeps, so the plan omits the fleet's enable. Control: with no
/// host recording one, the merged row has none.
#[test]
fn an_instance_merges_the_needs_unknown_of_any_host() {
    use inspectah_core::types::units::InstanceNeedsUnknown;
    let known = instance_change(&["/etc/dirsrv/slapd-example"], &[]);
    let mut unknown = instance_change(&[], &[]);
    let cause = InstanceNeedsUnknown::Unreadable {
        path: "/etc/systemd/system/service.d".to_owned(),
    };
    unknown.needs_unknown = Some(cause.clone());
    for sections in [
        vec![
            changes_section(vec![known.clone()]),
            changes_section(vec![unknown.clone()]),
        ],
        vec![
            changes_section(vec![unknown.clone()]),
            changes_section(vec![known.clone()]),
        ],
    ] {
        let result = merge_service_sections(
            sections,
            &[],
            2,
            &host_names(2),
            &inspectah_core::aggregate::merge::ClassPaths::default(),
        )
        .expect("a merged section");
        assert_eq!(result.state_changes.len(), 1, "one row per unit name");
        assert_eq!(result.state_changes[0].needs_unknown, Some(cause.clone()));
    }
    let control = merge_service_sections(
        vec![
            changes_section(vec![known.clone()]),
            changes_section(vec![known]),
        ],
        &[],
        2,
        &host_names(2),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .expect("a merged section");
    assert_eq!(control.state_changes[0].needs_unknown, None);
}

/// § 12: an instance's `required_config` and `data_paths` are each the
/// union across every host that has it, sorted, whichever host's row the
/// merge keeps. Control: one host alone keeps its lists.
#[test]
fn an_instance_merges_the_union_of_what_it_needs() {
    let h1 = instance_change(
        &["/etc/dirsrv/slapd-example"],
        &["/var/lib/dirsrv/slapd-example"],
    );
    let h2 = instance_change(
        &["/etc/sysconfig/dirsrv-example", "/etc/dirsrv/slapd-example"],
        &[],
    );
    for sections in [
        vec![
            changes_section(vec![h1.clone()]),
            changes_section(vec![h2.clone()]),
        ],
        vec![
            changes_section(vec![h2.clone()]),
            changes_section(vec![h1.clone()]),
        ],
    ] {
        let result = merge_service_sections(
            sections,
            &[],
            2,
            &host_names(2),
            &inspectah_core::aggregate::merge::ClassPaths::default(),
        )
        .expect("a merged section");
        assert_eq!(result.state_changes.len(), 1, "one row per unit name");
        let merged = &result.state_changes[0];
        assert_eq!(
            merged.required_config,
            ["/etc/dirsrv/slapd-example", "/etc/sysconfig/dirsrv-example"]
        );
        assert_eq!(merged.data_paths, ["/var/lib/dirsrv/slapd-example"]);
    }

    let alone = merge_service_sections(
        vec![changes_section(vec![h2])],
        &[],
        1,
        &host_names(1),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .expect("a merged section");
    assert_eq!(
        alone.state_changes[0].required_config,
        ["/etc/dirsrv/slapd-example", "/etc/sysconfig/dirsrv-example"]
    );
    assert!(alone.state_changes[0].data_paths.is_empty());
}

/// A link finding for a test.
fn manual_link(
    relation: inspectah_core::types::units::LinkRelation,
    parent: &str,
    unit: &str,
    cause: inspectah_core::types::units::ManualLinkCause,
    install_files: &[&str],
) -> inspectah_core::types::units::ManualLink {
    inspectah_core::types::units::ManualLink {
        relation,
        parent: unit_name(parent),
        unit: unit_name(unit),
        cause,
        install_files: install_files.iter().map(|p| (*p).to_owned()).collect(),
        aggregate: None,
    }
}

/// A section holding `manual_links` alone.
fn links_section(
    manual_links: Vec<inspectah_core::types::units::ManualLink>,
) -> Option<UnitSection> {
    Some(UnitSection {
        manual_links,
        ..Default::default()
    })
}

/// The count and hosts of a merged finding's prevalence.
fn prevalence(
    aggregate: &Option<inspectah_core::types::aggregate::AggregatePrevalence>,
) -> (i32, i32, Vec<String>) {
    let aggregate = aggregate.as_ref().expect("an aggregate row");
    (aggregate.count, aggregate.total, aggregate.hosts.clone())
}

/// § 12: `manual_links` merge by relation, parent and unit. Two hosts with
/// the same `VendorInstallOnly` link and different `install_files` give one
/// row with the union of the files and the prevalence of both. Two hosts
/// with opposing install-difference causes for one triple give the first
/// host's cause in hostname order, with the prevalence of both. A link
/// that differs in relation, parent or unit is a row of its own.
#[test]
fn manual_links_merge_by_relation_parent_and_unit() {
    use inspectah_core::types::units::LinkRelation::{Also, Requires, Wants};
    use inspectah_core::types::units::ManualLinkCause::{
        HostInstallOnly, StaticUnit, VendorInstallOnly,
    };
    const X_DROP_IN: &str = "/etc/systemd/system/x.service.d/10-a.conf";
    const X_OTHER_DROP_IN: &str = "/etc/systemd/system/x.service.d/20-b.conf";
    let result = merge_service_sections(
        vec![
            links_section(vec![
                manual_link(
                    Wants,
                    "multi-user.target",
                    "x.service",
                    VendorInstallOnly,
                    &[X_DROP_IN],
                ),
                manual_link(
                    Also,
                    "y.service",
                    "z.service",
                    HostInstallOnly,
                    &["/etc/systemd/system/y.service"],
                ),
                manual_link(Requires, "multi-user.target", "x.service", StaticUnit, &[]),
            ]),
            links_section(vec![
                manual_link(
                    Wants,
                    "multi-user.target",
                    "x.service",
                    VendorInstallOnly,
                    &[X_OTHER_DROP_IN, X_DROP_IN],
                ),
                manual_link(
                    Also,
                    "y.service",
                    "z.service",
                    VendorInstallOnly,
                    &["/etc/systemd/system/y.service.d/10-c.conf"],
                ),
            ]),
        ],
        &[],
        2,
        &host_names(2),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .expect("a merged section");
    let both = (2, 2, host_names(2));
    let rows: Vec<_> = result
        .manual_links
        .iter()
        .map(|link| {
            (
                link.relation,
                link.parent.as_str(),
                link.unit.as_str(),
                link.cause,
                link.install_files.clone(),
                prevalence(&link.aggregate),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                Wants,
                "multi-user.target",
                "x.service",
                VendorInstallOnly,
                vec![X_DROP_IN.to_owned(), X_OTHER_DROP_IN.to_owned()],
                both.clone(),
            ),
            (
                Also,
                "y.service",
                "z.service",
                HostInstallOnly,
                vec![
                    "/etc/systemd/system/y.service".to_owned(),
                    "/etc/systemd/system/y.service.d/10-c.conf".to_owned(),
                ],
                both,
            ),
            (
                Requires,
                "multi-user.target",
                "x.service",
                StaticUnit,
                vec![],
                (1, 2, vec!["h1".to_owned()]),
            ),
        ]
    );

    // The first host in hostname order decides the cause, so the other
    // order gives the other cause.
    let swapped = merge_service_sections(
        vec![
            links_section(vec![manual_link(
                Also,
                "y.service",
                "z.service",
                VendorInstallOnly,
                &[],
            )]),
            links_section(vec![manual_link(
                Also,
                "y.service",
                "z.service",
                HostInstallOnly,
                &[],
            )]),
        ],
        &[],
        2,
        &host_names(2),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .expect("a merged section");
    assert_eq!(swapped.manual_links.len(), 1);
    assert_eq!(swapped.manual_links[0].cause, VendorInstallOnly);
}

/// § 12: `undetermined_installs` merge by unit, with `install_files` the
/// union and the reason of the first host in hostname order; the
/// prevalence counts every host that recorded one. A record for another
/// unit is a row of its own.
#[test]
fn undetermined_installs_merge_by_unit() {
    use inspectah_core::types::units::InstallUnknown::{ForeignName, Specifier, UpheldBy};
    use inspectah_core::types::units::UndeterminedInstall;
    let record = |unit: &str, reason, files: &[&str]| UndeterminedInstall {
        unit: unit_name(unit),
        reason,
        install_files: files.iter().map(|p| (*p).to_owned()).collect(),
        aggregate: None,
    };
    let section = |records| {
        Some(UnitSection {
            undetermined_installs: records,
            ..Default::default()
        })
    };
    const A: &str = "/etc/systemd/system/u.service.d/10-a.conf";
    const B: &str = "/etc/systemd/system/u.service.d/20-b.conf";
    let result = merge_service_sections(
        vec![
            section(vec![record("u.service", Specifier, &[A])]),
            section(vec![
                record("u.service", ForeignName, &[B, A]),
                record("v.service", UpheldBy, &[]),
            ]),
        ],
        &[],
        2,
        &host_names(2),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .expect("a merged section");
    let rows: Vec<_> = result
        .undetermined_installs
        .iter()
        .map(|r| {
            (
                r.unit.as_str(),
                r.reason,
                r.install_files.clone(),
                prevalence(&r.aggregate),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "u.service",
                Specifier,
                vec![A.to_owned(), B.to_owned()],
                (2, 2, host_names(2)),
            ),
            ("v.service", UpheldBy, vec![], (1, 2, vec!["h2".to_owned()])),
        ]
    );
}

/// The default target `name`, recorded included, from a vendor file.
fn default_target(name: &str) -> inspectah_core::types::units::DefaultTarget {
    use inspectah_core::types::units::{TargetUnit, UnitFragment, UnitSubject};
    let fragment = UnitFragment::Vendor {
        file: unit_name(name),
        owning_package: Some("systemd".into()),
    };
    inspectah_core::types::units::DefaultTarget {
        target: TargetUnit::try_from(
            UnitSubject::new(unit_name(name), fragment).expect("file is the unit"),
        )
        .expect("a target"),
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

/// A section holding a default target alone, or none.
fn target_section(name: Option<&str>) -> Option<UnitSection> {
    Some(UnitSection {
        default_target: name.map(default_target),
        ..Default::default()
    })
}

/// § 12: `default_target` takes the most prevalent target. Three hosts,
/// two agreeing: their target, prevalence two of three. Every host
/// agreeing: two of two. A tie goes to the lower hash of the complete
/// target (spec § 6.8), whichever host sorts first. A
/// host with no default target disagrees too. No host with one: none. The
/// fleet pass decides its include from the prevalence.
#[test]
fn the_default_target_merges_to_the_most_prevalent_one() {
    let merged = |names: &[Option<&str>]| {
        merge_service_sections(
            names.iter().map(|n| target_section(*n)).collect(),
            &[],
            names.len(),
            &host_names(names.len()),
            &inspectah_core::aggregate::merge::ClassPaths::default(),
        )
        .expect("a merged section")
        .default_target
    };
    let summary = |target: Option<inspectah_core::types::units::DefaultTarget>| {
        target.map(|t| {
            (
                t.target.name().as_unit_name().as_str().to_owned(),
                prevalence(&t.aggregate),
            )
        })
    };
    let hosts = |names: &[&str]| names.iter().map(|h| (*h).to_owned()).collect::<Vec<_>>();

    assert_eq!(
        summary(merged(&[
            Some("multi-user.target"),
            Some("graphical.target"),
            Some("graphical.target"),
        ])),
        Some(("graphical.target".to_owned(), (2, 3, hosts(&["h2", "h3"]))))
    );
    assert_eq!(
        summary(merged(&[
            Some("graphical.target"),
            Some("graphical.target")
        ])),
        Some(("graphical.target".to_owned(), (2, 2, host_names(2))))
    );
    for names in [
        [Some("multi-user.target"), Some("graphical.target")],
        [Some("graphical.target"), Some("multi-user.target")],
    ] {
        let winner =
            if inspectah_core::types::hash::value_hash(&default_target("graphical.target").target)
                .unwrap()
                < inspectah_core::types::hash::value_hash(
                    &default_target("multi-user.target").target,
                )
                .unwrap()
            {
                "graphical.target"
            } else {
                "multi-user.target"
            };
        let host = if names[0] == Some(winner) { "h1" } else { "h2" };
        assert_eq!(
            summary(merged(&names)),
            Some((winner.to_owned(), (1, 2, hosts(&[host]))))
        );
    }
    assert_eq!(
        summary(merged(&[Some("graphical.target"), None])),
        Some(("graphical.target".to_owned(), (1, 2, hosts(&["h1"]))))
    );
    assert_eq!(summary(merged(&[None, None])), None);
}

// ===========================================================================
// § 6.1 presence
// ===========================================================================

mod presence {
    use super::*;
    use inspectah_core::aggregate::MergedRows;
    use inspectah_core::types::config::ConfigFileKind;
    use inspectah_core::types::machine_state::{MachineStateMember, WithheldConfigEntry};
    use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
    use inspectah_core::types::rpm::{FileOwnershipEntry, PackageState, RpmVaEntry};
    use inspectah_core::types::{AdvisoryType, ReportAdvisory};

    const PATH: &str = "/etc/app/app.conf";

    /// A host's row at [`PATH`], as its scan recorded it.
    #[derive(Clone, Copy, Debug)]
    enum Row {
        /// Content captured, with this disposition.
        Content(&'static str, Seen),
        /// A cross-tree symlink placeholder: no payload.
        Placeholder,
        /// The file exists, but its content could not be read.
        Unread,
        /// A machine-state withheld row at the path.
        Withheld,
    }

    /// The disposition a captured row carries.
    #[derive(Clone, Copy, Debug)]
    enum Seen {
        Included,
        EditedOut,
        Inventory,
    }

    fn placeholder() -> ConfigFileEntry {
        ConfigFileEntry {
            path: PATH.into(),
            disposition: Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::CrossTreeSymlink,
                    "Symlink crosses from /etc into /var",
                )),
            },
            ..Default::default()
        }
    }

    fn unread() -> ConfigFileEntry {
        ConfigFileEntry {
            path: PATH.into(),
            disposition: Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::ContentNotCaptured,
                    "Content not captured: permission denied reading the file.",
                )),
            },
            ..Default::default()
        }
    }

    fn captured(content: &str, seen: Seen) -> ConfigFileEntry {
        ConfigFileEntry {
            path: PATH.into(),
            content: content.into(),
            disposition: match seen {
                Seen::Included => Disposition::included(),
                Seen::EditedOut => Disposition::included().with_edit(false),
                Seen::Inventory => Disposition::informational(),
            },
            ..Default::default()
        }
    }

    /// An empty host named `name`, with an rpm section.
    fn host(name: &str) -> InspectionSnapshot {
        let mut snapshot = InspectionSnapshot::new();
        snapshot
            .meta
            .insert("hostname".into(), serde_json::json!(name));
        snapshot.os_release = Some(OsRelease {
            version_id: "9.4".into(),
            ..Default::default()
        });
        snapshot.rpm = Some(RpmSection::default());
        snapshot
    }

    /// `snapshot` as the aggregate command reads it: written and loaded.
    fn written_and_read(snapshot: &InspectionSnapshot) -> InspectionSnapshot {
        let json = crate::own_base::with_own_base(snapshot.clone())
            .to_validated_json()
            .expect("the host writes");
        InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
            .expect("the host reads back")
    }

    /// A host whose config section holds `row` at [`PATH`] (or nothing).
    fn config_host(name: &str, row: Option<Row>) -> InspectionSnapshot {
        let mut snapshot = host(name);
        let mut section = ConfigSection::default();
        match row {
            Some(Row::Content(content, seen)) => section.files.push(captured(content, seen)),
            Some(Row::Placeholder) => section.files.push(placeholder()),
            Some(Row::Unread) => section.files.push(unread()),
            Some(Row::Withheld) => section.withheld.push(WithheldConfigEntry {
                path: PATH.into(),
                kind: ConfigFileKind::Unowned,
                package: None,
                member: MachineStateMember::PrivateKeyFile,
                mode: None,
                size: None,
                aggregate: None,
            }),
            None => {}
        }
        snapshot.config = Some(section);
        written_and_read(&snapshot)
    }

    fn merge(hosts: Vec<InspectionSnapshot>) -> MergedRows {
        let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
        facts.rows().clone()
    }

    /// What a merged row at [`PATH`] is: a content variant, or a row with
    /// no payload named by its advisory.
    fn row_label(entry: &ConfigFileEntry) -> String {
        match entry.disposition.advisory() {
            Some(a) if !entry.content_captured() => format!("{:?}", a.advisory_type),
            _ => format!("content {:?}", entry.content),
        }
    }

    /// Each merged `config.files` row at [`PATH`] as (label, its hosts),
    /// each withheld row as ("withheld", its hosts), and the hosts present
    /// at the path: the union over every row.
    fn summary(merged: &MergedRows) -> (Vec<(String, Vec<String>)>, Vec<String>) {
        let config = merged.config.as_ref().expect("a config section");
        let mut rows: Vec<(String, Vec<String>)> = config
            .files
            .iter()
            .filter(|e| e.path == PATH)
            .map(|e| {
                let p = e.aggregate.as_ref().expect("prevalence");
                (row_label(e), p.hosts.clone())
            })
            .collect();
        rows.extend(config.withheld.iter().filter(|w| w.path == PATH).map(|w| {
            let p = w.aggregate.as_ref().expect("prevalence");
            ("withheld".to_owned(), p.hosts.clone())
        }));
        rows.sort();
        let mut present: Vec<String> = rows.iter().flat_map(|(_, h)| h.clone()).collect();
        present.sort();
        present.dedup();
        (rows, present)
    }

    fn names(hosts: &[&str]) -> Vec<String> {
        hosts.iter().map(|h| (*h).to_owned()).collect()
    }

    /// One case per line of § 6.1's `config.files` table. Host `a` holds
    /// captured content in every case, so each line is read beside a host
    /// that holds a variant.
    #[test]
    fn presence_table() {
        use Row::*;
        let content = |hosts: &[&str]| ("content \"x=1\\n\"".to_owned(), names(hosts));
        type Case = (
            &'static str,
            Option<Row>,
            Vec<(String, Vec<String>)>,
            &'static [&'static str],
        );
        let cases: Vec<Case> = vec![
            (
                "a cross-tree symlink placeholder: present, no variant",
                Some(Placeholder),
                vec![content(&["a"]), ("CrossTreeSymlink".into(), names(&["b"]))],
                &["a", "b"],
            ),
            (
                "a row whose content could not be read: present, copy not read",
                Some(Unread),
                vec![
                    content(&["a"]),
                    ("ContentNotCaptured".into(), names(&["b"])),
                ],
                &["a", "b"],
            ),
            (
                "a withheld row: the path stays one withheld row",
                Some(Withheld),
                vec![("withheld".into(), names(&["a", "b"]))],
                &["a", "b"],
            ),
            (
                "any other row, of any disposition: holds its content's variant",
                Some(Content("x=1\n", Seen::EditedOut)),
                vec![content(&["a", "b"])],
                &["a", "b"],
            ),
            (
                "an informational row with content holds its variant too",
                Some(Content("x=1\n", Seen::Inventory)),
                vec![content(&["a", "b"])],
                &["a", "b"],
            ),
            ("no row: absent", None, vec![content(&["a"])], &["a"]),
        ];
        for (label, b_row, mut rows, present) in cases {
            rows.sort();
            let merged = merge(vec![
                config_host("a", Some(Content("x=1\n", Seen::Included))),
                config_host("b", b_row),
            ]);
            let (got_rows, got_present) = summary(&merged);
            assert_eq!(got_rows, rows, "{label}");
            assert_eq!(got_present, names(present), "{label}");
            for entry in merged.config.as_ref().unwrap().files.iter() {
                let p = entry.aggregate.as_ref().unwrap();
                assert_eq!(p.total, 2, "{label}");
                let path_count = p.aggregate_count.unwrap_or(p.count);
                assert_eq!(path_count as usize, present.len(), "{label}: presence");
            }
        }
    }

    /// A row with no payload never votes for content: beside a host whose
    /// copy is really empty, a placeholder or an unread copy does not join
    /// the empty variant, and keeps its own row. Both hostname orders,
    /// since a variant's row is cloned from its first host.
    #[test]
    fn no_payload_row_never_votes() {
        for (no_payload, advisory) in [
            (Row::Placeholder, "CrossTreeSymlink"),
            (Row::Unread, "ContentNotCaptured"),
        ] {
            for (empty_host, other_host) in [("alpha", "bravo"), ("bravo", "alpha")] {
                let label = format!("{advisory} on {other_host}, empty file on {empty_host}");
                let merged = merge(vec![
                    config_host(empty_host, Some(Row::Content("", Seen::Included))),
                    config_host(other_host, Some(no_payload)),
                ]);
                let files = &merged.config.as_ref().unwrap().files;
                assert_eq!(files.len(), 2, "{label}: {files:?}");

                let variant = files
                    .iter()
                    .find(|e| e.content_captured())
                    .unwrap_or_else(|| panic!("{label}: the empty file's variant"));
                assert_eq!(variant.disposition, Disposition::included(), "{label}");
                let p = variant.aggregate.as_ref().unwrap();
                assert_eq!(p.hosts, names(&[empty_host]), "{label}: votes");
                assert_eq!(p.count, 1, "{label}");
                assert_eq!(p.aggregate_count, Some(2), "{label}: both present");
                assert_eq!(variant.variant_selection, VariantSelection::Selected);

                let row = files
                    .iter()
                    .find(|e| !e.content_captured())
                    .unwrap_or_else(|| panic!("{label}: the no-payload row"));
                assert_eq!(row_label(row), advisory, "{label}: keeps its own row");
                assert!(!row.disposition.is_included(), "{label}");
                assert_eq!(
                    row.aggregate.as_ref().unwrap().hosts,
                    names(&[other_host]),
                    "{label}"
                );
            }
        }
    }

    /// The count cases of § 12.1's § 6.1 row: presence is exactly where a
    /// scan recorded a row (decision 36).
    #[test]
    fn presence_counts() {
        let modified = || Some(Row::Content("workers=8\n", Seen::Included));
        let path_count = |merged: &MergedRows| -> (i32, i32, Vec<String>) {
            let rows: Vec<&ConfigFileEntry> = merged
                .config
                .as_ref()
                .unwrap()
                .files
                .iter()
                .filter(|e| e.path == PATH)
                .collect();
            assert_eq!(rows.len(), 1, "{rows:?}");
            let p = rows[0].aggregate.as_ref().unwrap();
            (p.count, p.total, p.hosts.clone())
        };

        // Modified on one host of three, left as packaged on the others.
        let merged = merge(vec![
            config_host("a", modified()),
            config_host("b", None),
            config_host("c", None),
        ]);
        assert_eq!(path_count(&merged), (1, 3, names(&["a"])), "1/3");

        // Modified the same way on two hosts of three.
        let merged = merge(vec![
            config_host("a", modified()),
            config_host("b", modified()),
            config_host("c", None),
        ]);
        assert_eq!(path_count(&merged), (2, 3, names(&["a", "b"])), "2/3");

        // Deleted on the third host: rpm owns the path there and reports
        // it missing, and the scan recorded no row, so the host is absent.
        let mut deleted = host("c");
        let rpm = deleted.rpm.as_mut().unwrap();
        rpm.rpm_va = vec![RpmVaEntry {
            path: PATH.into(),
            flags: "missing".into(),
            package: Some("app".into()),
        }];
        rpm.file_ownership = vec![FileOwnershipEntry {
            package_name: "app".into(),
            paths: vec![PATH.into()],
        }];
        deleted.config = Some(ConfigSection::default());
        let merged = merge(vec![
            config_host("a", modified()),
            config_host("b", modified()),
            written_and_read(&deleted),
        ]);
        assert_eq!(path_count(&merged), (2, 3, names(&["a", "b"])), "deleted");

        // A package on two hosts of three, and an unowned file on two.
        let with = |name: &str, on: bool| {
            let mut snapshot = host(name);
            if on {
                snapshot.rpm.as_mut().unwrap().packages_added = vec![PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    ..Default::default()
                }];
                snapshot.unmanaged_files = Some(UnmanagedFileSection {
                    items: vec![UnmanagedFile {
                        path: "/opt/app/run.sh".into(),
                        file_type: FileType::Script,
                        content_hash: "ab".repeat(32),
                        ..Default::default()
                    }],
                    ..Default::default()
                });
            } else {
                snapshot.unmanaged_files = Some(UnmanagedFileSection::default());
            }
            written_and_read(&snapshot)
        };
        let merged = merge(vec![with("a", true), with("b", true), with("c", false)]);
        let pkg = &merged.rpm.as_ref().unwrap().packages_added;
        assert_eq!(pkg.len(), 1);
        let p = pkg[0].aggregate.as_ref().unwrap();
        assert_eq!((p.count, p.total), (2, 3), "package");
        assert_eq!(p.hosts, names(&["a", "b"]));
        let files = &merged.unmanaged_files.as_ref().unwrap().items;
        assert_eq!(files.len(), 1);
        let p = files[0].aggregate.as_ref().unwrap();
        assert_eq!((p.count, p.total), (2, 3), "unowned file");
        assert_eq!(p.hosts, names(&["a", "b"]));
    }

    /// A host whose scan has no config section at all (the inspector
    /// failed there) is absent from every config row; nothing panics, and
    /// the sections it does have merge as they would with the config
    /// section present.
    #[test]
    fn host_missing_a_section_is_absent_from_its_rows() {
        let full = |name: &str, with_config: bool| {
            let mut snapshot = host(name);
            snapshot.rpm.as_mut().unwrap().packages_added = vec![PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                ..Default::default()
            }];
            snapshot.config = with_config.then(|| ConfigSection {
                files: vec![
                    captured("x=1\n", Seen::Included),
                    ConfigFileEntry {
                        path: "/etc/app/other.conf".into(),
                        content: "y=2\n".into(),
                        ..Default::default()
                    },
                ],
                withheld: Vec::new(),
            });
            written_and_read(&snapshot)
        };
        let merged = merge(vec![full("a", true), full("b", true), full("c", false)]);
        let files = &merged.config.as_ref().expect("config merges").files;
        assert_eq!(files.len(), 2);
        for entry in files {
            let p = entry.aggregate.as_ref().unwrap();
            assert_eq!((p.count, p.total), (2, 3), "{}", entry.path);
            assert_eq!(p.hosts, names(&["a", "b"]), "{}", entry.path);
        }

        let all = merge(vec![full("a", true), full("b", true), full("c", true)]);
        assert_eq!(
            merged.rpm, all.rpm,
            "the rpm section does not change when one host lacks config"
        );
        let p = merged.rpm.as_ref().unwrap().packages_added[0]
            .aggregate
            .as_ref()
            .unwrap();
        assert_eq!((p.count, p.total), (3, 3));
    }
}

// ---------------------------------------------------------------------------
// Ownership across a fleet (spec § 6.10)
// ---------------------------------------------------------------------------

mod fleet_ownership {
    use inspectah_core::aggregate::{MergedRows, merge_snapshots};
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::advisory::{
        CarryAdvisory, IdHosts, ModeHosts, OwnerHosts, SourceHosts,
    };
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::ownership::{
        AccountRef, AccountSource, ClampReason, GroupLookup, HostGroup, HostUser, Mode, ModeClamp,
        Ownership, OwnershipSection, OwnershipTally, PathRecord, TmpfilesLine, UserLookup,
    };
    use inspectah_core::types::storage::{StorageSection, VarDirectory};

    const APP: &str = "/etc/app.conf";

    fn name(n: &str) -> AccountName {
        AccountName::parse(n).expect("a valid account name")
    }

    fn named(n: &str, id: u32) -> AccountRef {
        AccountRef::Named { name: name(n), id }
    }

    fn dest(path: &str) -> Destination {
        Destination::new(path).expect("a destination")
    }

    fn mode(bits: u16) -> Mode {
        Mode::new(bits).expect("a mode")
    }

    /// `owner:group` at `bits`, both named, at the ids [`id_of`] gives.
    fn rec(owner: &str, group: &str, bits: u16) -> Ownership {
        Ownership::Recorded {
            owner: named(owner, id_of(owner)),
            group: named(group, id_of(group)),
            mode: mode(bits),
        }
    }

    /// The id every host gives a name in the path cases.
    fn id_of(n: &str) -> u32 {
        match n {
            "root" => 0,
            "app" => 1000,
            "bin" => 1,
            _ => 2000,
        }
    }

    fn unknown() -> Ownership {
        Ownership::Unknown {
            reason: "permission denied".into(),
        }
    }

    fn hosts(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    /// One host's snapshot, built up section by section.
    struct Host(InspectionSnapshot);

    impl Host {
        fn new(hostname: &str) -> Self {
            let mut snapshot = InspectionSnapshot::new();
            snapshot
                .meta
                .insert("hostname".into(), serde_json::json!(hostname));
            snapshot.os_release = Some(OsRelease {
                version_id: "9.4".into(),
                ..Default::default()
            });
            snapshot.config = Some(ConfigSection::default());
            snapshot.ownership = Some(OwnershipSection::default());
            Self(snapshot)
        }

        fn section(&mut self) -> &mut OwnershipSection {
            self.0
                .ownership
                .as_mut()
                .expect("the host records ownership")
        }

        /// A config file at `path` holding `content`.
        fn config(mut self, path: &str, content: &str) -> Self {
            let files = &mut self.0.config.as_mut().expect("config").files;
            files.push(ConfigFileEntry {
                path: path.into(),
                content: content.into(),
                ..Default::default()
            });
            self
        }

        /// The file record at `path`, its mode clamped to `clamp`.
        fn file(mut self, path: &str, host: Ownership, clamp: Option<u16>) -> Self {
            let clamp = clamp.map(|bits| ModeClamp {
                mode: mode(bits),
                reason: ClampReason::WorldWritableUnderEtc,
            });
            self.section()
                .paths
                .insert(dest(path), PathRecord::File { host, clamp });
            self
        }

        fn dir(mut self, path: &str, host: Ownership) -> Self {
            self.section()
                .paths
                .insert(dest(path), PathRecord::Directory { host, clamp: None });
            self
        }

        /// A user whose primary group is its own same-named group.
        fn user(
            mut self,
            n: &str,
            uid: u32,
            source: AccountSource,
            declared_by: Option<&str>,
        ) -> Self {
            self.section().users.insert(
                name(n),
                UserLookup::Found(HostUser {
                    uid,
                    primary_group: named(n, uid),
                    home: format!("/var/lib/{n}"),
                    source,
                    declared_by: declared_by.map(str::to_owned),
                }),
            );
            self
        }

        fn group(mut self, n: &str, gid: u32) -> Self {
            self.section().groups.insert(
                name(n),
                GroupLookup::Found(HostGroup {
                    gid,
                    source: AccountSource::LocalFiles,
                    declared_by: None,
                }),
            );
            self
        }

        /// A tmpfiles.d fragment carried as config, its account lines
        /// recorded as the scan records them.
        fn tmpfiles(mut self, fragment: &str, content: &str) -> Self {
            self.section()
                .tmpfiles_accounts
                .insert(dest(fragment), TmpfilesLine::from_content(content));
            self.config(fragment, content)
        }

        fn var_dir(mut self, path: &str, ownership: Ownership) -> Self {
            self.0
                .storage
                .get_or_insert_with(StorageSection::default)
                .var_directories
                .push(VarDirectory {
                    path: path.into(),
                    backing: None,
                    ownership,
                });
            self
        }
    }

    /// The hosts written and read back, as the aggregate command reads
    /// them, then merged.
    fn merge(hosts: Vec<Host>) -> MergedRows {
        let hosts = hosts
            .into_iter()
            .map(|Host(snapshot)| {
                let json = crate::own_base::with_own_base(snapshot.clone())
                    .to_validated_json()
                    .expect("the host writes");
                InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
                    .expect("the host reads back")
            })
            .collect();
        let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
        facts.rows().clone()
    }

    fn ownership(merged: &MergedRows) -> &OwnershipSection {
        merged
            .ownership
            .as_ref()
            .expect("the fleet records ownership")
    }

    fn user(section: &OwnershipSection, n: &str) -> HostUser {
        match section.users.get(&name(n)) {
            Some(UserLookup::Found(user)) => user.clone(),
            other => panic!("{n}: {other:?}"),
        }
    }

    fn group(section: &OwnershipSection, n: &str) -> HostGroup {
        match section.groups.get(&name(n)) {
            Some(GroupLookup::Found(group)) => group.clone(),
            other => panic!("{n}: {other:?}"),
        }
    }

    fn ids(list: &[(u32, &[&str])]) -> Vec<IdHosts> {
        list.iter()
            .map(|(id, on)| IdHosts {
                id: *id,
                hosts: hosts(on),
            })
            .collect()
    }

    /// One case per row of § 6.10's table.
    #[test]
    fn ownership_table_rows() {
        // `ownership.paths`, its disagreement row and its unknown row: the
        // hosts with the selected variant, by default the winner, decide
        // (a, b, c, e and f; d's other variant does not). The most prevalent pair is app:app (a
        // and b); the mode is the AND of every recorded deciding host's
        // image mode, each clamp applied first, so it is never wider than
        // c's 0600 although c's pair lost; c's mode is narrower than the
        // winning pair's; e's `stat` failed and f recorded nothing.
        let merged = merge(vec![
            Host::new("a")
                .config(APP, "x\n")
                .file(APP, rec("app", "app", 0o666), Some(0o664)),
            Host::new("b")
                .config(APP, "x\n")
                .file(APP, rec("app", "app", 0o646), Some(0o644)),
            Host::new("c")
                .config(APP, "x\n")
                .file(APP, rec("root", "app", 0o600), None),
            Host::new("d")
                .config(APP, "y\n")
                .file(APP, rec("other", "other", 0o400), None),
            Host::new("e").config(APP, "x\n").file(APP, unknown(), None),
            Host::new("f").config(APP, "x\n"),
        ]);
        let section = ownership(&merged);
        assert_eq!(
            section.paths.get(&dest(APP)),
            Some(&PathRecord::File {
                host: rec("app", "app", 0o600),
                clamp: None,
            }),
            "paths: the winning pair, the AND of every holder's image mode"
        );
        assert_eq!(
            section.path_advisories(&dest(APP)),
            vec![
                CarryAdvisory::OwnershipDiffers {
                    values: vec![
                        OwnerHosts {
                            owner: named("app", 1000),
                            group: named("app", 1000),
                            hosts: hosts(&["a", "b"]),
                        },
                        OwnerHosts {
                            owner: named("root", 0),
                            group: named("app", 1000),
                            hosts: hosts(&["c"]),
                        },
                    ],
                },
                CarryAdvisory::NarrowerModeElsewhere {
                    values: vec![ModeHosts {
                        mode: mode(0o600),
                        hosts: hosts(&["c"]),
                    }],
                },
                CarryAdvisory::OwnershipUnknownOnHosts {
                    hosts: hosts(&["e", "f"]),
                },
            ],
            "disagreement and unknown rows"
        );
        // d's variant is settled over d alone, with nothing to disagree on.
        let y = inspectah_core::types::hash::ContentHash::from_content(b"y\n");
        let d_variant = &section.fleet.variants[&dest(APP)][y.as_str()];
        assert_eq!(
            d_variant.record,
            PathRecord::File {
                host: rec("other", "other", 0o400),
                clamp: None,
            }
        );
        assert_eq!(d_variant.tally, None);

        // The clamp: the record keeps the AND of the raw modes, the clamp
        // the AND of the image modes when that is narrower.
        let merged = merge(vec![
            Host::new("a")
                .config(APP, "x\n")
                .file(APP, rec("app", "app", 0o666), Some(0o664)),
            Host::new("b")
                .config(APP, "x\n")
                .file(APP, rec("app", "app", 0o646), Some(0o644)),
        ]);
        assert_eq!(
            ownership(&merged).paths.get(&dest(APP)),
            Some(&PathRecord::File {
                host: rec("app", "app", 0o646),
                clamp: Some(ModeClamp {
                    mode: mode(0o644),
                    reason: ClampReason::WorldWritableUnderEtc,
                }),
            }),
            "paths: the raw AND, clamped to the image AND"
        );

        // `Unknown` on every host: the path takes the fallback, and no
        // advisory names the hosts.
        let merged = merge(vec![
            Host::new("a").config(APP, "x\n").file(APP, unknown(), None),
            Host::new("b").config(APP, "x\n").file(APP, unknown(), None),
        ]);
        let section = ownership(&merged);
        assert_eq!(
            section.paths.get(&dest(APP)),
            Some(&PathRecord::File {
                host: unknown(),
                clamp: None
            }),
            "unknown on every host"
        );
        assert_eq!(section.path_advisories(&dest(APP)), vec![]);

        // A directory no row carries: every host that has it decides.
        let merged = merge(vec![
            Host::new("a").dir("/etc/app", rec("app", "app", 0o750)),
            Host::new("b").dir("/etc/app", rec("app", "app", 0o710)),
        ]);
        let section = ownership(&merged);
        assert_eq!(
            section.paths.get(&dest("/etc/app")),
            Some(&PathRecord::Directory {
                host: rec("app", "app", 0o710),
                clamp: None
            }),
            "a directory with no variant"
        );
        assert_eq!(section.path_advisories(&dest("/etc/app")), vec![]);

        // `ownership.users` and `ownership.groups`: the most prevalent id,
        // a tie to the lowest, the others listed with their hosts.
        let merged = merge(vec![
            Host::new("a")
                .user("svc", 990, AccountSource::LocalFiles, None)
                .user("tie", 993, AccountSource::LocalFiles, None)
                .group("svc", 990),
            Host::new("b")
                .user("svc", 990, AccountSource::LocalFiles, None)
                .user("tie", 992, AccountSource::LocalFiles, None)
                .group("svc", 990),
            Host::new("c")
                .user("svc", 991, AccountSource::LocalFiles, None)
                .group("svc", 991),
        ]);
        let section = ownership(&merged);
        assert_eq!(user(section, "svc").uid, 990, "the most prevalent uid");
        assert_eq!(group(section, "svc").gid, 990, "the most prevalent gid");
        assert_eq!(user(section, "tie").uid, 992, "a tie takes the lowest");
        assert_eq!(
            section.user_advisories(&name("svc")),
            vec![CarryAdvisory::AccountIdVaries {
                name: name("svc"),
                pinned: 990,
                ids: ids(&[(990, &["a", "b"]), (991, &["c"])]),
            }]
        );
        assert_eq!(
            section.group_advisories(&name("svc")),
            vec![CarryAdvisory::AccountIdVaries {
                name: name("svc"),
                pinned: 990,
                ids: ids(&[(990, &["a", "b"]), (991, &["c"])]),
            }]
        );
        assert_eq!(
            section.user_advisories(&name("tie")),
            vec![CarryAdvisory::AccountIdVaries {
                name: name("tie"),
                pinned: 992,
                ids: ids(&[(992, &["b"]), (993, &["a"])]),
            }]
        );

        // An account's `source`: a directory on any host means directory.
        let merged = merge(vec![
            Host::new("a").user("jdoe", 5000, AccountSource::LocalFiles, None),
            Host::new("b").user("jdoe", 5000, AccountSource::Directory, None),
        ]);
        let section = ownership(&merged);
        assert_eq!(user(section, "jdoe").source, AccountSource::Directory);
        assert_eq!(
            section.user_advisories(&name("jdoe")),
            vec![CarryAdvisory::AccountSourceDiffers {
                name: name("jdoe"),
                sources: vec![
                    SourceHosts {
                        source: AccountSource::LocalFiles,
                        hosts: hosts(&["a"]),
                    },
                    SourceHosts {
                        source: AccountSource::Directory,
                        hosts: hosts(&["b"]),
                    },
                ],
            }]
        );

        // `ownership.tmpfiles_accounts` follows its fragment's winning
        // variant (b and c), not the first host.
        const FRAGMENT: &str = "/etc/tmpfiles.d/app.conf";
        const WINNER: &str = "d /run/app 0755 app app -\n";
        let merged = merge(vec![
            Host::new("a").tmpfiles(FRAGMENT, "d /run/app 0755 other other -\n"),
            Host::new("b").tmpfiles(FRAGMENT, WINNER),
            Host::new("c").tmpfiles(FRAGMENT, WINNER),
        ]);
        assert_eq!(
            ownership(&merged).tmpfiles_accounts.get(&dest(FRAGMENT)),
            Some(&TmpfilesLine::from_content(WINNER))
        );
        // Each variant keeps its own lines, and a selection ships the
        // selected fragment's lines, as it ships that variant's record
        // (decision 59).
        const OTHER: &str = "d /run/app 0755 other other -\n";
        let key = |content: &str| {
            inspectah_core::types::hash::ContentHash::from_content(content.as_bytes())
                .as_str()
                .to_string()
        };
        assert_eq!(
            ownership(&merged).fleet.tmpfiles_variants[&dest(FRAGMENT)][&key(OTHER)],
            TmpfilesLine::from_content(OTHER)
        );
        let mut snap = InspectionSnapshot {
            config: merged.config.clone(),
            ownership: merged.ownership.clone(),
            ..InspectionSnapshot::new()
        };
        for file in &mut snap.config.as_mut().expect("config").files {
            file.variant_selection = if file.content == OTHER {
                inspectah_core::types::aggregate::VariantSelection::Selected
            } else {
                inspectah_core::types::aggregate::VariantSelection::Alternative
            };
        }
        inspectah_core::aggregate::ownership::ship_selected_variants(&mut snap);
        assert_eq!(
            snap.ownership
                .as_ref()
                .expect("ownership")
                .tmpfiles_accounts
                .get(&dest(FRAGMENT)),
            Some(&TmpfilesLine::from_content(OTHER)),
            "the selected fragment's lines ship"
        );

        // `storage.var_directories[].ownership`: the same rule, across the
        // hosts that have the directory. Today's first host (a) loses.
        const VAR: &str = "/var/lib/app";
        let merged = merge(vec![
            Host::new("a").var_dir(VAR, rec("root", "root", 0o755)),
            Host::new("b").var_dir(VAR, rec("app", "app", 0o750)),
            Host::new("c").var_dir(VAR, rec("app", "app", 0o700)),
        ]);
        let dir = &merged.storage.as_ref().expect("storage").var_directories[0];
        assert_eq!(dir.ownership, rec("app", "app", 0o700));
        assert_eq!(
            ownership(&merged).var_directory_advisories(dir),
            vec![CarryAdvisory::OwnershipDiffers {
                values: vec![
                    OwnerHosts {
                        owner: named("app", 1000),
                        group: named("app", 1000),
                        hosts: hosts(&["b", "c"]),
                    },
                    OwnerHosts {
                        owner: named("root", 0),
                        group: named("root", 0),
                        hosts: hosts(&["a"]),
                    },
                ],
            }]
        );

        // A fleet whose hosts agree keeps no tally.
        let merged = merge(vec![
            Host::new("a")
                .config(APP, "x\n")
                .file(APP, rec("app", "app", 0o640), None)
                .user("app", 1000, AccountSource::LocalFiles, None),
            Host::new("b")
                .config(APP, "x\n")
                .file(APP, rec("app", "app", 0o640), None)
                .user("app", 1000, AccountSource::LocalFiles, None),
        ]);
        let section = ownership(&merged);
        assert!(section.fleet.is_empty(), "{:#?}", section.fleet);
        assert_eq!(
            section.paths.get(&dest(APP)),
            Some(&PathRecord::File {
                host: rec("app", "app", 0o640),
                clamp: None
            })
        );
    }

    /// An account's `declared_by` (decision 51, simplification spec
    /// § 6.5): the most prevalent declaring file name among the hosts
    /// that hold the pinned id, a tie to the first file name, and no
    /// declaration loses every tie.
    #[test]
    fn declared_by_votes() {
        type Vote<'a> = (&'a str, u32, Option<&'a str>);
        let cases: &[(&str, &[Vote], Option<&str>)] = &[
            (
                "the more prevalent file name wins",
                &[
                    ("a", 980, Some("b.conf")),
                    ("b", 980, Some("b.conf")),
                    ("c", 980, Some("a.conf")),
                ],
                Some("b.conf"),
            ),
            (
                "a tie goes to the first file name",
                &[("a", 980, Some("b.conf")), ("b", 980, Some("a.conf"))],
                Some("a.conf"),
            ),
            (
                "a declaration beats none on a tie",
                &[("a", 980, None), ("b", 980, Some("z.conf"))],
                Some("z.conf"),
            ),
            (
                "none wins when more hosts have none",
                &[
                    ("a", 980, None),
                    ("b", 980, None),
                    ("c", 980, Some("z.conf")),
                ],
                None,
            ),
            (
                // 980 and 981 tie on hosts, so the lower id is pinned; c
                // and d would make it a tie that a.conf wins.
                "a host outside the pinned id's holders casts no vote",
                &[
                    ("a", 980, Some("b.conf")),
                    ("b", 980, Some("b.conf")),
                    ("c", 981, Some("a.conf")),
                    ("d", 981, Some("a.conf")),
                ],
                Some("b.conf"),
            ),
        ];
        for (case, votes, want) in cases {
            let merged = merge(
                votes
                    .iter()
                    .map(|(host, uid, file)| {
                        Host::new(host).user("pkgsvc", *uid, AccountSource::LocalFiles, *file)
                    })
                    .collect(),
            );
            assert_eq!(
                user(ownership(&merged), "pkgsvc").declared_by.as_deref(),
                *want,
                "{case}"
            );
        }
    }

    /// Two pairs on one host each: the first pair in byte order of owner
    /// wins, whichever host sorts first; the mode is the AND of both
    /// hosts' modes, and the losing pair's narrower mode is named.
    #[test]
    fn tied_owner_pair_both_orders() {
        for (app_host, bin_host) in [("a", "b"), ("b", "a")] {
            let merged = merge(vec![
                Host::new(app_host)
                    .config(APP, "x\n")
                    .file(APP, rec("app", "app", 0o640), None),
                Host::new(bin_host)
                    .config(APP, "x\n")
                    .file(APP, rec("bin", "bin", 0o600), None),
            ]);
            let section = ownership(&merged);
            assert_eq!(
                section.paths.get(&dest(APP)),
                Some(&PathRecord::File {
                    host: rec("app", "app", 0o600),
                    clamp: None
                }),
                "app on {app_host}"
            );
            assert_eq!(
                section.path_advisories(&dest(APP)),
                vec![
                    CarryAdvisory::OwnershipDiffers {
                        values: vec![
                            OwnerHosts {
                                owner: named("app", 1000),
                                group: named("app", 1000),
                                hosts: hosts(&[app_host]),
                            },
                            OwnerHosts {
                                owner: named("bin", 1),
                                group: named("bin", 1),
                                hosts: hosts(&[bin_host]),
                            },
                        ],
                    },
                    CarryAdvisory::NarrowerModeElsewhere {
                        values: vec![ModeHosts {
                            mode: mode(0o600),
                            hosts: hosts(&[bin_host]),
                        }],
                    },
                ],
                "app on {app_host}"
            );
        }
    }

    /// Decision 59: each variant of a path is settled over its own
    /// holders only, by the most prevalent pair and the AND of the
    /// clamped modes, and its tally and advisories are its holders'. The
    /// winner's record is the one the path ships until another variant
    /// is selected; then that variant's record and advisories ship.
    #[test]
    fn ownership_settled_per_variant() {
        use inspectah_core::types::aggregate::VariantSelection;
        use inspectah_core::types::hash::ContentHash;

        let key = |content: &str| {
            ContentHash::from_content(content.as_bytes())
                .as_str()
                .to_string()
        };
        let (x, y) = (key("x\n"), key("y\n"));
        let merged = merge(vec![
            Host::new("a")
                .config(APP, "x\n")
                .file(APP, rec("app", "app", 0o640), None),
            Host::new("b")
                .config(APP, "x\n")
                .file(APP, rec("app", "app", 0o644), None),
            Host::new("c")
                .config(APP, "x\n")
                .file(APP, rec("root", "app", 0o600), None),
            Host::new("d")
                .config(APP, "y\n")
                .file(APP, rec("other", "other", 0o400), None),
            Host::new("e")
                .config(APP, "y\n")
                .file(APP, rec("bin", "bin", 0o440), Some(0o400)),
        ]);
        let section = ownership(&merged);
        let variants = &section.fleet.variants[&dest(APP)];
        assert_eq!(variants.len(), 2, "{variants:#?}");

        // x: a, b and c only; d and e take no part.
        let winner = PathRecord::File {
            host: rec("app", "app", 0o600),
            clamp: None,
        };
        assert_eq!(variants[&x].record, winner);
        assert_eq!(
            section.paths.get(&dest(APP)),
            Some(&winner),
            "the winner ships"
        );
        let x_advisories = vec![
            CarryAdvisory::OwnershipDiffers {
                values: vec![
                    OwnerHosts {
                        owner: named("app", 1000),
                        group: named("app", 1000),
                        hosts: hosts(&["a", "b"]),
                    },
                    OwnerHosts {
                        owner: named("root", 0),
                        group: named("app", 1000),
                        hosts: hosts(&["c"]),
                    },
                ],
            },
            CarryAdvisory::NarrowerModeElsewhere {
                values: vec![ModeHosts {
                    mode: mode(0o600),
                    hosts: hosts(&["c"]),
                }],
            },
        ];
        assert_eq!(
            variants[&x].tally.as_ref().map(OwnershipTally::advisories),
            Some(x_advisories.clone())
        );
        assert_eq!(section.path_advisories(&dest(APP)), x_advisories);

        // y: d and e only. The pairs tie, so bin:bin wins by byte order;
        // the mode is the AND of d's 0400 and e's clamped 0400, and the
        // raw AND is 0400 too, so no clamp is kept.
        let other = PathRecord::File {
            host: rec("bin", "bin", 0o400),
            clamp: None,
        };
        assert_eq!(variants[&y].record, other);
        let y_advisories = vec![CarryAdvisory::OwnershipDiffers {
            values: vec![
                OwnerHosts {
                    owner: named("bin", 1),
                    group: named("bin", 1),
                    hosts: hosts(&["e"]),
                },
                OwnerHosts {
                    owner: named("other", 2000),
                    group: named("other", 2000),
                    hosts: hosts(&["d"]),
                },
            ],
        }];
        assert_eq!(
            variants[&y].tally.as_ref().map(OwnershipTally::advisories),
            Some(y_advisories.clone())
        );

        // Selecting y ships y's record and advisories; selecting x again
        // restores the winner's.
        let mut snap = InspectionSnapshot {
            config: merged.config.clone(),
            ownership: merged.ownership.clone(),
            ..InspectionSnapshot::new()
        };
        let select = |snap: &mut InspectionSnapshot, content: &str| {
            for file in &mut snap.config.as_mut().expect("config").files {
                file.variant_selection = if file.content == content {
                    VariantSelection::Selected
                } else {
                    VariantSelection::Alternative
                };
            }
            inspectah_core::aggregate::ownership::ship_selected_variants(snap);
        };
        select(&mut snap, "y\n");
        let section = snap.ownership.as_ref().expect("ownership");
        assert_eq!(section.paths.get(&dest(APP)), Some(&other));
        assert_eq!(section.path_advisories(&dest(APP)), y_advisories);
        select(&mut snap, "x\n");
        assert_eq!(snap.ownership, merged.ownership, "back to the winner");

        // A path with one variant has no per-variant record.
        let merged = merge(vec![
            Host::new("a")
                .config(APP, "x\n")
                .file(APP, rec("app", "app", 0o640), None),
            Host::new("b")
                .config(APP, "x\n")
                .file(APP, rec("root", "root", 0o600), None),
        ]);
        assert!(ownership(&merged).fleet.variants.is_empty());
    }

    /// A drop-in's ownership is decided by the drop-in rows that carry it,
    /// not by a config row the units section shadows at the same path,
    /// although `visit_rows` walks config first (decision 59).
    #[test]
    fn shadowed_config_row_does_not_decide_a_drop_in() {
        use inspectah_core::types::config::ConfigShadow;
        use inspectah_core::types::units::{SystemdDropIn, UnitSection};

        const DROP_IN: &str = "/etc/systemd/system/app.service.d/override.conf";
        let drop_in = |mut host: Host, content: &str, shadowed_config: bool| {
            host.0
                .units
                .get_or_insert_with(UnitSection::default)
                .drop_ins
                .push(SystemdDropIn {
                    unit: "app.service".into(),
                    path: DROP_IN.into(),
                    content: content.into(),
                    ..Default::default()
                });
            if shadowed_config {
                host = host.config(DROP_IN, content);
                let files = &mut host.0.config.as_mut().expect("config").files;
                files.last_mut().expect("the row").shadowed_by = Some(ConfigShadow::Units);
            }
            host
        };
        // a and b hold the winning drop-in; c holds the other one, and its
        // config inventory also captured the path.
        let merged = merge(vec![
            drop_in(Host::new("a"), "x\n", false).file(DROP_IN, rec("app", "app", 0o640), None),
            drop_in(Host::new("b"), "x\n", false).file(DROP_IN, rec("app", "app", 0o640), None),
            drop_in(Host::new("c"), "y\n", true).file(DROP_IN, rec("bin", "bin", 0o666), None),
        ]);
        let section = ownership(&merged);
        assert_eq!(
            section.paths.get(&dest(DROP_IN)),
            Some(&PathRecord::File {
                host: rec("app", "app", 0o640),
                clamp: None,
            }),
            "the drop-in winner's hosts decide"
        );
        assert_eq!(
            section.fleet.variants.get(&dest(DROP_IN)).map(|v| v.len()),
            Some(2),
            "each drop-in variant keeps its own record"
        );
        // The selected drop-in, not the shadowed config row, names the
        // record a refine selection pass ships.
        let mut snap = InspectionSnapshot {
            config: merged.config.clone(),
            units: merged.units.clone(),
            ownership: merged.ownership.clone(),
            ..InspectionSnapshot::new()
        };
        inspectah_core::aggregate::ownership::ship_selected_variants(&mut snap);
        assert_eq!(snap.ownership, merged.ownership, "the winner still ships");
    }

    /// § 6.10's collision rule, per namespace.
    #[test]
    fn id_collision_rule() {
        // The two-host example: both names tie, postgres pins 995 first by
        // name, and redis takes its next id.
        for order in [["a", "b"], ["b", "a"]] {
            let merged = merge(vec![
                Host::new(order[0])
                    .user("postgres", 996, AccountSource::LocalFiles, None)
                    .user("redis", 995, AccountSource::LocalFiles, None)
                    .group("postgres", 996)
                    .group("redis", 995),
                Host::new(order[1])
                    .user("postgres", 995, AccountSource::LocalFiles, None)
                    .user("redis", 996, AccountSource::LocalFiles, None)
                    .group("postgres", 995)
                    .group("redis", 996),
            ]);
            let section = ownership(&merged);
            let (on_995, on_996) = (order[1], order[0]);
            assert_eq!(user(section, "postgres").uid, 995, "{order:?}");
            assert_eq!(user(section, "redis").uid, 996, "{order:?}");
            assert_eq!(group(section, "postgres").gid, 995, "{order:?}");
            assert_eq!(group(section, "redis").gid, 996, "{order:?}");
            assert_eq!(
                section.user_advisories(&name("redis")),
                vec![CarryAdvisory::AccountIdVaries {
                    name: name("redis"),
                    pinned: 996,
                    ids: ids(&[(995, &[on_996]), (996, &[on_995])]),
                }],
                "{order:?}"
            );
            assert!(!section.user_unpinned(&name("redis")));
        }

        // Id 0 is a candidate for `root` alone: `svc` skips its most
        // prevalent id 0, and `toor`, with no other id, is not pinned.
        let merged = merge(vec![
            Host::new("a")
                .user("root", 0, AccountSource::LocalFiles, None)
                .user("svc", 0, AccountSource::LocalFiles, None)
                .user("toor", 0, AccountSource::LocalFiles, None),
            Host::new("b")
                .user("root", 0, AccountSource::LocalFiles, None)
                .user("svc", 0, AccountSource::LocalFiles, None)
                .user("toor", 0, AccountSource::LocalFiles, None),
            Host::new("c")
                .user("root", 0, AccountSource::LocalFiles, None)
                .user("svc", 501, AccountSource::LocalFiles, None)
                .user("toor", 0, AccountSource::LocalFiles, None),
        ]);
        let section = ownership(&merged);
        assert_eq!(user(section, "root").uid, 0);
        assert_eq!(section.user_advisories(&name("root")), vec![]);
        assert_eq!(user(section, "svc").uid, 501);
        assert!(section.user_unpinned(&name("toor")));
        assert_eq!(
            section.user_advisories(&name("toor")),
            vec![CarryAdvisory::AccountNotPinned {
                name: name("toor"),
                ids: ids(&[(0, &["a", "b", "c"])]),
            }]
        );

        // An account whose every id another name pinned first is listed,
        // with its ids and hosts, and not pinned.
        let merged = merge(vec![
            Host::new("a")
                .user("app", 900, AccountSource::LocalFiles, None)
                .user("dup", 900, AccountSource::LocalFiles, None),
            Host::new("b").user("app", 900, AccountSource::LocalFiles, None),
            Host::new("c").user("app", 900, AccountSource::LocalFiles, None),
        ]);
        let section = ownership(&merged);
        assert_eq!(user(section, "app").uid, 900);
        assert!(section.user_unpinned(&name("dup")), "{:#?}", section.fleet);
        assert_eq!(
            section.user_advisories(&name("dup")),
            vec![CarryAdvisory::AccountNotPinned {
                name: name("dup"),
                ids: ids(&[(900, &["a"])]),
            }]
        );
    }
}

// ===========================================================================
// § 6.9 the class-path carve-out
// ===========================================================================

mod machine_state_carve_out {
    use super::*;
    use inspectah_core::aggregate::MergedRows;
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::config::ConfigFileKind;
    use inspectah_core::types::machine_state::{
        CarriableMember, MachineStateMember, WithheldConfigEntry, WithheldUnmanagedEntry,
    };
    use inspectah_core::types::nonrpm::UnmanagedFileSection;

    const HOSTNAME: &str = "/etc/hostname";
    /// Another name for `/etc/hostname`: a link or a hard link.
    const ALIAS: &str = "/etc/app/name";

    /// What one host holds at a path.
    #[derive(Clone, Copy, Debug)]
    enum Held {
        /// The carriable member's own entry, with this content.
        Member(&'static str),
        /// A withheld config row naming this member: at the member's own
        /// path, a failed read.
        Withheld(MachineStateMember),
        /// An ordinary config row.
        Ordinary(&'static str),
        /// An `unmanaged_files.withheld` row naming this member.
        WithheldUnmanaged(MachineStateMember),
    }

    const HOST: MachineStateMember = MachineStateMember::Carriable(CarriableMember::Hostname);

    fn host(name: &str, held: &[(&str, Held)]) -> InspectionSnapshot {
        let mut snapshot = InspectionSnapshot::new();
        snapshot
            .meta
            .insert("hostname".into(), serde_json::json!(name));
        snapshot.os_release = Some(OsRelease {
            version_id: "9.4".into(),
            ..Default::default()
        });
        let mut config = ConfigSection::default();
        let mut unmanaged = UnmanagedFileSection::default();
        for (path, held) in held {
            let withheld = |member| WithheldConfigEntry {
                path: (*path).into(),
                kind: ConfigFileKind::Unowned,
                package: None,
                member,
                mode: Some(0o644),
                size: Some(7),
                aggregate: None,
            };
            match *held {
                Held::Member(content) => config.files.push(ConfigFileEntry {
                    path: (*path).into(),
                    kind: ConfigFileKind::Unowned,
                    content: content.into(),
                    disposition: Disposition::decided(
                        false,
                        Some(DefaultReason::MachineState {
                            member: CarriableMember::Hostname,
                        }),
                    ),
                    ..Default::default()
                }),
                Held::Withheld(member) => config.withheld.push(withheld(member)),
                Held::Ordinary(content) => config.files.push(ConfigFileEntry {
                    path: (*path).into(),
                    kind: ConfigFileKind::Unowned,
                    content: content.into(),
                    ..Default::default()
                }),
                Held::WithheldUnmanaged(member) => {
                    unmanaged.withheld.push(WithheldUnmanagedEntry {
                        path: (*path).into(),
                        member,
                        mode: None,
                        size: None,
                        aggregate: None,
                    })
                }
            }
        }
        snapshot.config = Some(config);
        snapshot.unmanaged_files = Some(unmanaged);
        let json = crate::own_base::with_own_base(snapshot.clone())
            .to_validated_json()
            .expect("the host writes");
        InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
            .expect("the host reads back")
    }

    fn merge(hosts: Vec<InspectionSnapshot>) -> MergedRows {
        let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
        facts.rows().clone()
    }

    fn names(hosts: &[&str]) -> Vec<String> {
        hosts.iter().map(|h| (*h).to_owned()).collect()
    }

    /// Both hostname orders: the first host's role goes to `alpha`, then
    /// to `bravo`.
    const ORDERS: [(&str, &str); 2] = [("alpha", "bravo"), ("bravo", "alpha")];

    /// § 6.9's carve-out: a carriable rule path whose every observation is
    /// the member's own entry, or the member's withheld row after a failed
    /// read, is merged with its content. The failed read is an unread copy
    /// (§ 6.1): its host is present, holds no variant and keeps no row of
    /// its own, and the path has no withheld row. Both hostname orders.
    #[test]
    fn class_path_carve_out_and_each_withheld_case() {
        for (first, second) in ORDERS {
            let merged = merge(vec![
                host(first, &[(HOSTNAME, Held::Member("node-1\n"))]),
                host(second, &[(HOSTNAME, Held::Withheld(HOST))]),
            ]);
            let config = merged.config.as_ref().unwrap();
            let label = format!("carve-out, captured on {first}");
            assert!(
                config.withheld.iter().all(|w| w.path != HOSTNAME),
                "{label}: {:?}",
                config.withheld
            );
            let rows: Vec<&ConfigFileEntry> =
                config.files.iter().filter(|f| f.path == HOSTNAME).collect();
            assert_eq!(rows.len(), 1, "{label}: {rows:#?}");
            assert_eq!(rows[0].content, "node-1\n", "{label}");
            assert_eq!(rows[0].variant_selection, VariantSelection::Only, "{label}");
            let p = rows[0].aggregate.as_ref().unwrap();
            assert_eq!(p.hosts, names(&[first]), "{label}: the variant's hosts");
            assert_eq!(p.aggregate_count, Some(2), "{label}: present on both");
            assert_eq!(
                p.aggregate_hosts.as_deref(),
                Some(names(&["alpha", "bravo"]).as_slice()),
                "{label}"
            );
            assert_eq!(p.unread_hosts, names(&[second]), "{label}: the unread copy");
            assert_eq!(p.no_decision, 1, "{label}: the unread host decided nothing");

            // Two values and an unread copy: each variant with its own
            // hosts, the unread host present on both.
            let third = "charlie";
            let merged = merge(vec![
                host(first, &[(HOSTNAME, Held::Member("node-1\n"))]),
                host(second, &[(HOSTNAME, Held::Member("node-2\n"))]),
                host(third, &[(HOSTNAME, Held::Withheld(HOST))]),
            ]);
            let rows: Vec<&ConfigFileEntry> = merged
                .config
                .as_ref()
                .unwrap()
                .files
                .iter()
                .filter(|f| f.path == HOSTNAME)
                .collect();
            assert_eq!(rows.len(), 2, "two variants, captured on {first}");
            for row in rows {
                let p = row.aggregate.as_ref().unwrap();
                assert_eq!(p.count, 1);
                assert_eq!(p.aggregate_count, Some(3));
                assert_eq!(p.unread_hosts, names(&[third]));
                assert_eq!(p.no_decision, 1, "the unread host decided nothing");
            }
        }

        // Every other class path stays one withheld row with no content
        // and no variant, as today.
        type Case = (&'static str, &'static str, Held, Held, MachineStateMember);
        let cases: Vec<Case> = vec![
            (
                "an alias ordinary on one host and withheld on the other",
                ALIAS,
                Held::Withheld(HOST),
                Held::Ordinary("ROLE=worker\n"),
                HOST,
            ),
            (
                "an inode twin on both hosts",
                ALIAS,
                Held::Withheld(HOST),
                Held::Withheld(HOST),
                HOST,
            ),
            (
                "the member's path withheld under another member on one host",
                HOSTNAME,
                Held::Member("node-1\n"),
                Held::Withheld(MachineStateMember::PrivateKeyFile),
                MachineStateMember::PrivateKeyFile,
            ),
            (
                "the member's path withheld as an unmanaged file on one host",
                HOSTNAME,
                Held::Member("node-1\n"),
                Held::WithheldUnmanaged(HOST),
                HOST,
            ),
        ];
        for (case, path, held_first, held_second, member) in cases {
            for (first, second) in ORDERS {
                let label = format!("{case}, {first} first");
                let merged = merge(vec![
                    host(first, &[(path, held_first)]),
                    host(second, &[(path, held_second)]),
                ]);
                let config = merged.config.as_ref().unwrap();
                assert!(
                    config.files.iter().all(|f| f.path != path),
                    "{label}: {:#?}",
                    config.files
                );
                let rows: Vec<&WithheldConfigEntry> =
                    config.withheld.iter().filter(|w| w.path == path).collect();
                assert_eq!(rows.len(), 1, "{label}");
                assert_eq!(rows[0].member, member, "{label}");
                // A config withheld row counts the hosts that hold the
                // path in `config`; an unmanaged withheld row is its own.
                let config_hosts = if matches!(held_second, Held::WithheldUnmanaged(_)) {
                    names(&[first])
                } else {
                    names(&["alpha", "bravo"])
                };
                assert_eq!(
                    rows[0].aggregate.as_ref().unwrap().hosts,
                    config_hosts,
                    "{label}"
                );
                let json = serde_json::to_string(&merged.config).unwrap();
                assert!(!json.contains("ROLE=worker"), "{label}");
                assert!(!json.contains("node-1"), "{label}");
            }
        }
    }

    /// § 7.1: a carriable path where every host's read failed stays one
    /// withheld row with both hosts.
    #[test]
    fn every_read_failed_stays_one_withheld_row() {
        let merged = merge(vec![
            host("alpha", &[(HOSTNAME, Held::Withheld(HOST))]),
            host("bravo", &[(HOSTNAME, Held::Withheld(HOST))]),
        ]);
        let config = merged.config.as_ref().unwrap();
        assert!(config.files.iter().all(|f| f.path != HOSTNAME));
        let rows: Vec<&WithheldConfigEntry> = config
            .withheld
            .iter()
            .filter(|w| w.path == HOSTNAME)
            .collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].member, HOST);
        assert_eq!(
            rows[0].aggregate.as_ref().unwrap().hosts,
            names(&["alpha", "bravo"])
        );
    }

    /// Each host's own decision on a carried path is counted on the fleet
    /// row (spec § 9.2): an untouched exclusion with its machine-state
    /// reason and hosts, an edited include as included and edited, an
    /// edited exclusion as neither, and an unread copy as present with no
    /// decision (§ 4.4).
    #[test]
    fn carried_path_counts_each_hosts_decision() {
        let mut edited_include = host("bravo", &[(HOSTNAME, Held::Member("node\n"))]);
        let mut edited_exclude = host("delta", &[(HOSTNAME, Held::Member("node\n"))]);
        let reason = DefaultReason::MachineState {
            member: CarriableMember::Hostname,
        };
        for (snapshot, include) in [(&mut edited_include, true), (&mut edited_exclude, false)] {
            snapshot.config.as_mut().unwrap().files[0].disposition = Disposition::Decided {
                include,
                reason: Some(reason.clone()),
                edited: true,
            };
        }
        let merged = merge(vec![
            host("alpha", &[(HOSTNAME, Held::Member("node\n"))]),
            edited_include,
            host("charlie", &[(HOSTNAME, Held::Withheld(HOST))]),
            edited_exclude,
        ]);
        let config = merged.config.as_ref().unwrap();
        let row = config.files.iter().find(|f| f.path == HOSTNAME).unwrap();
        let p = row.aggregate.as_ref().unwrap();
        assert_eq!(p.included_on, 1, "{p:?}");
        assert_eq!(p.edited_on, 1, "{p:?}");
        assert_eq!(p.no_decision, 1, "charlie's unread copy: {p:?}");
        assert_eq!(
            p.reasons,
            vec![inspectah_core::types::aggregate::ReasonHosts {
                reason,
                hosts: names(&["alpha"]),
            }],
            "only the untouched exclusion gives a reason"
        );
        assert_eq!(p.unread_hosts, names(&["charlie"]));
    }
}

/// A fleet's `ghost_paths` is the union of its hosts': a package on any
/// host that lists a directory only as `%ghost` does not create it.
#[test]
fn merge_rpm_ghost_paths_union() {
    let host = |paths: &[&str]| RpmSection {
        ghost_paths: paths.iter().map(|p| p.to_string()).collect(),
        ..Default::default()
    };
    let hostnames: Vec<String> = vec!["h1".into(), "h2".into(), "h3".into()];
    let (result, _) = merge_rpm_sections(
        vec![
            Some(host(&["/etc/sssd", "/opt/app/state"])),
            Some(host(&["/etc/sssd", "/usr/local/share/app"])),
            None,
        ],
        3,
        &hostnames,
        Some(0),
        &inspectah_core::aggregate::merge::ClassPaths::default(),
    )
    .unwrap();

    assert_eq!(
        result.ghost_paths.into_iter().collect::<Vec<_>>(),
        ["/etc/sssd", "/opt/app/state", "/usr/local/share/app"]
    );
}

// ===========================================================================
// One baseline input for a fleet: the newest extraction aimed at the target
// ===========================================================================

mod one_baseline_input {
    use inspectah_core::aggregate::merge_snapshots;
    use inspectah_core::baseline::{BaselineData, ResolutionStrategy, TargetImageIdentity};
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::aggregate::HostBaseline;
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::rpm::RpmSection;

    const TARGET: &str = "registry.redhat.io/rhel10/rhel-bootc:latest";
    const OTHER_TARGET: &str = "registry.redhat.io/rhel9/rhel-bootc:latest";

    /// A host aimed at `target`, whose base was extracted at `extracted_at`
    /// with `digest` and release `version`, or a host with no base at all.
    fn host(name: &str, target: &str, base: Option<(&str, &str, &str)>) -> InspectionSnapshot {
        let mut snapshot = InspectionSnapshot::new();
        snapshot
            .meta
            .insert("hostname".into(), serde_json::json!(name));
        snapshot.os_release = Some(OsRelease {
            version_id: "10.2".into(),
            ..Default::default()
        });
        snapshot.target_image = Some(TargetImageIdentity {
            image_ref: target.into(),
            strategy: ResolutionStrategy::OsRelease,
        });
        snapshot.rpm = Some(RpmSection {
            base_image: Some(target.into()),
            baseline_package_names: base.map(|(_, digest, _)| vec![format!("pkg-{digest}")]),
            ..Default::default()
        });
        snapshot.baseline = base.map(|(extracted_at, digest, version)| BaselineData {
            image_digest: digest.into(),
            packages: Default::default(),
            extracted_at: extracted_at.into(),
            release: OsRelease {
                version_id: version.into(),
                ..Default::default()
            },
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        });
        let json = crate::own_base::with_own_base(snapshot.clone())
            .to_validated_json()
            .expect("the host writes");
        InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
            .expect("the host reads back")
    }

    /// `a`, first by name, holds the older extraction.
    fn older_first() -> Vec<InspectionSnapshot> {
        vec![
            host(
                "a",
                TARGET,
                Some(("2026-12-01T10:00:00Z", "sha256:old", "10.2")),
            ),
            host(
                "b",
                TARGET,
                Some(("2026-12-05T10:00:00Z", "sha256:new", "10.3")),
            ),
        ]
    }

    #[test]
    fn baseline_from_newest_extraction() {
        let (facts, _) = merge_snapshots(older_first(), None, None).expect("the hosts merge");
        let rows = facts.rows();
        assert_eq!(
            rows.baseline.as_ref().map(|b| b.image_digest.as_str()),
            Some("sha256:new")
        );
        assert_eq!(
            rows.rpm
                .as_ref()
                .and_then(|r| r.baseline_package_names.clone()),
            Some(vec!["pkg-sha256:new".to_string()])
        );
    }

    #[test]
    fn other_target_never_chosen() {
        let hosts = vec![
            host(
                "a",
                TARGET,
                Some(("2026-12-01T10:00:00Z", "sha256:old", "10.2")),
            ),
            host(
                "b",
                TARGET,
                Some(("2026-12-02T10:00:00Z", "sha256:mid", "10.2")),
            ),
            host(
                "c",
                OTHER_TARGET,
                Some(("2026-12-05T10:00:00Z", "sha256:other", "10.4")),
            ),
        ];
        let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
        let rows = facts.rows();
        assert_eq!(
            rows.target_image.as_ref().map(|t| t.image_ref.as_str()),
            Some(TARGET)
        );
        assert_eq!(
            rows.baseline.as_ref().map(|b| b.image_digest.as_str()),
            Some("sha256:mid")
        );
        assert_eq!(
            rows.rpm
                .as_ref()
                .and_then(|r| r.baseline_package_names.clone()),
            Some(vec!["pkg-sha256:mid".to_string()])
        );
    }

    /// `--target-image` names the fleet's target only when at least one
    /// input was scanned against it, compared after the reference is
    /// normalized as the scan normalizes `--base-image`. Otherwise the
    /// fleet has no base facts for it, and the merge refuses, naming the
    /// references the inputs were scanned against.
    #[test]
    fn target_override_must_be_one_the_hosts_were_scanned_against() {
        use inspectah_core::aggregate::validate::{AggregateValidationError, InputRefusal};
        const UNSCANNED: &str = "quay.io/centos-bootc/centos-bootc:stream10";
        let hosts = || {
            vec![
                host(
                    "a",
                    TARGET,
                    Some(("2026-12-01T10:00:00Z", "sha256:old", "10.2")),
                ),
                host(
                    "b",
                    OTHER_TARGET,
                    Some(("2026-12-05T10:00:00Z", "sha256:other", "10.4")),
                ),
            ]
        };
        let scanned = vec![TARGET.to_string(), OTHER_TARGET.to_string()];
        /// The target and base digest the fleet takes, or the refused
        /// reference.
        type Expected = Result<(&'static str, &'static str), String>;
        let cases: [(&str, Expected); 4] = [
            (TARGET, Ok((TARGET, "sha256:old"))),
            (
                "registry.redhat.io/rhel9/rhel-bootc",
                Ok((OTHER_TARGET, "sha256:other")),
            ),
            (
                "docker://registry.redhat.io/rhel10/rhel-bootc:latest",
                Ok((TARGET, "sha256:old")),
            ),
            (UNSCANNED, Err(UNSCANNED.to_string())),
        ];
        for (given, expected) in cases {
            let merged = merge_snapshots(hosts(), None, Some(given));
            match (merged, expected) {
                (Ok((facts, _)), Ok((target, digest))) => {
                    let rows = facts.rows();
                    let chosen = rows.target_image.as_ref().expect("a target");
                    assert_eq!(chosen.image_ref, target, "{given}");
                    assert_eq!(chosen.strategy, ResolutionStrategy::CliOverride, "{given}");
                    assert_eq!(
                        rows.baseline.as_ref().map(|b| b.image_digest.as_str()),
                        Some(digest),
                        "{given}"
                    );
                }
                (Err(errors), Err(target_image)) => assert_eq!(
                    errors,
                    vec![AggregateValidationError::Inputs(
                        InputRefusal::TargetImageNotScanned {
                            target_image,
                            scanned: scanned.clone(),
                        }
                    )],
                    "{given}"
                ),
                (Ok(_), Err(_)) => panic!("{given}: an unscanned target merged"),
                (Err(errors), Ok(_)) => panic!("{given}: refused with {errors:?}"),
            }
        }
    }

    /// When the hosts were scanned against different targets, the
    /// conflict warning names the target the fleet takes: the override
    /// when one is given, not the most common reference.
    #[test]
    fn the_conflict_warning_names_the_override() {
        use inspectah_core::aggregate::validate::AggregateWarning;
        let hosts = vec![
            host(
                "a",
                TARGET,
                Some(("2026-12-01T10:00:00Z", "sha256:a", "10.2")),
            ),
            host(
                "b",
                TARGET,
                Some(("2026-12-01T10:00:00Z", "sha256:b", "10.2")),
            ),
            host(
                "c",
                OTHER_TARGET,
                Some(("2026-12-05T10:00:00Z", "sha256:c", "10.2")),
            ),
        ];
        for (given, selected) in [(None, TARGET), (Some(OTHER_TARGET), OTHER_TARGET)] {
            let (_, warnings) =
                merge_snapshots(hosts.clone(), None, given).expect("the hosts merge");
            let named: Vec<&str> = warnings
                .iter()
                .filter_map(|w| match w {
                    AggregateWarning::BaselineConflict { selected, .. } => Some(selected.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(named, vec![selected], "{given:?}");
        }
    }

    #[test]
    fn host_records_keep_each_base() {
        let (facts, _) = merge_snapshots(older_first(), None, None).expect("the hosts merge");
        let meta = facts
            .rows()
            .aggregate_meta
            .as_ref()
            .expect("aggregate meta");
        let bases: Vec<(&str, Option<HostBaseline>)> = meta
            .hosts
            .iter()
            .map(|h| (h.name.as_str(), h.baseline.clone()))
            .collect();
        assert_eq!(
            bases,
            vec![
                (
                    "a",
                    Some(HostBaseline {
                        version_id: Some("10.2".into()),
                        image_digest: "sha256:old".into(),
                    })
                ),
                (
                    "b",
                    Some(HostBaseline {
                        version_id: Some("10.3".into()),
                        image_digest: "sha256:new".into(),
                    })
                ),
            ]
        );
    }
}

// ===========================================================================
// Kernel argument rows: the fleet's tallies, counts and order from the
// hosts' rows (kernel argument rows spec § 4.4, § 5.1)
// ===========================================================================

mod kernel_argument_rows {
    use inspectah_core::aggregate::merge_snapshots;
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::aggregate::{ReasonHosts, ValueEntry};
    use inspectah_core::types::kernelboot::{ArgumentSelection, ArgumentTally, KernelBootSection};
    use inspectah_core::types::os::OsRelease;

    fn value(parts: &[&str]) -> Vec<Option<String>> {
        parts.iter().map(|p| Some(p.to_string())).collect()
    }

    /// One host row: `observed` on the host, shipping `selected` (typed
    /// when it differs), with `disposition`.
    fn row(
        host: &str,
        name: &str,
        observed: &[&str],
        selected: &[&str],
        disposition: Disposition,
    ) -> ArgumentTally {
        let selected = if observed == selected {
            ArgumentSelection::Observed(value(selected))
        } else {
            ArgumentSelection::Typed(value(selected))
        };
        ArgumentTally {
            name: name.into(),
            disposition,
            selected,
            values: vec![ValueEntry {
                value: value(observed),
                hosts: vec![host.into()],
            }],
            aggregate: None,
        }
    }

    /// A host named `name` with `rows` in `order`, serialized and reloaded
    /// as an export would be.
    fn host(name: &str, rows: Vec<ArgumentTally>, order: &[&str]) -> InspectionSnapshot {
        let mut snapshot = InspectionSnapshot::new();
        snapshot
            .meta
            .insert("hostname".into(), serde_json::json!(name));
        snapshot.os_release = Some(OsRelease {
            id: "rhel".into(),
            version_id: "9.4".into(),
            ..Default::default()
        });
        snapshot.kernel_boot = Some(KernelBootSection {
            argument_tallies: rows,
            argument_order: order.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        });
        let json = crate::own_base::with_own_base(snapshot.clone())
            .to_validated_json()
            .expect("the host writes");
        InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
            .expect("the host reads back")
    }

    fn merged(hosts: Vec<InspectionSnapshot>) -> KernelBootSection {
        let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
        facts
            .rows()
            .kernel_boot
            .clone()
            .expect("the fleet has a kernel section")
    }

    fn tally<'a>(kernel: &'a KernelBootSection, name: &str) -> &'a ArgumentTally {
        kernel
            .argument_tallies
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("no tally {name}: {:?}", kernel.argument_tallies))
    }

    /// An edited exclusion, an untouched host and a host with a typed
    /// value: each host's value is its selection, the typed one a fleet
    /// value held by its host, and the decision counts are each host's.
    #[test]
    fn host_decisions_counted() {
        let included = Disposition::included();
        let kernel = merged(vec![
            host(
                "host-a",
                vec![row(
                    "host-a",
                    "hugepages",
                    &["1024"],
                    &["1024"],
                    Disposition::decided(false, None).with_edit(false),
                )],
                &["hugepages"],
            ),
            host(
                "host-b",
                vec![row(
                    "host-b",
                    "hugepages",
                    &["1024"],
                    &["1024"],
                    included.clone(),
                )],
                &["hugepages"],
            ),
            host(
                "host-c",
                vec![row(
                    "host-c",
                    "hugepages",
                    &["2048"],
                    &["4096"],
                    included.with_edit(true),
                )],
                &["hugepages"],
            ),
        ]);
        let hugepages = tally(&kernel, "hugepages");
        assert_eq!(
            hugepages.values,
            vec![
                ValueEntry {
                    value: value(&["1024"]),
                    hosts: vec!["host-a".into(), "host-b".into()],
                },
                ValueEntry {
                    value: value(&["4096"]),
                    hosts: vec!["host-c".into()],
                },
            ]
        );
        assert_eq!(
            hugepages.selected,
            ArgumentSelection::Observed(value(&["1024"]))
        );
        let aggregate = hugepages.aggregate.as_ref().expect("a fleet prevalence");
        assert_eq!(aggregate.count, 2);
        assert_eq!(aggregate.total, 3);
        assert_eq!(aggregate.included_on, 2, "{aggregate:?}");
        assert_eq!(aggregate.edited_on, 1, "{aggregate:?}");
        assert_eq!(aggregate.no_decision, 0, "{aggregate:?}");
        assert_eq!(aggregate.reasons, Vec::<ReasonHosts>::new());
    }

    /// A host row excluded with `unwritable_kernel_argument` and untouched
    /// contributes no decision: the fleet judges writability on its own
    /// selection.
    #[test]
    fn unwritable_host_row_contributes_nothing() {
        let unwritable = Disposition::decided(false, Some(DefaultReason::UnwritableKernelArgument));
        let kernel = merged(vec![
            host(
                "host-a",
                vec![row("host-a", "opt", &["a\"b"], &["a\"b"], unwritable)],
                &["opt"],
            ),
            host(
                "host-b",
                vec![row(
                    "host-b",
                    "opt",
                    &["good"],
                    &["good"],
                    Disposition::included(),
                )],
                &["opt"],
            ),
        ]);
        let aggregate = tally(&kernel, "opt")
            .aggregate
            .as_ref()
            .expect("a fleet prevalence");
        assert_eq!(aggregate.no_decision, 1, "{aggregate:?}");
        assert_eq!(aggregate.included_on, 1, "{aggregate:?}");
        assert!(aggregate.reasons.is_empty(), "{aggregate:?}");
    }

    /// Five hosts with the interleaved huge-page line keep the
    /// interleaving, and a later host's spelling of a name, `-` for `_`,
    /// is the first host's.
    #[test]
    fn fleet_order_from_host_orders() {
        let hosts = (0..5)
            .map(|i| {
                let name = format!("host-{i}");
                let thp = if i == 0 {
                    "transparent_hugepage"
                } else {
                    "transparent-hugepage"
                };
                host(
                    &name,
                    vec![
                        row(
                            &name,
                            "hugepagesz",
                            &["1G", "2M"],
                            &["1G", "2M"],
                            Disposition::included(),
                        ),
                        row(
                            &name,
                            "hugepages",
                            &["4", "1500"],
                            &["4", "1500"],
                            Disposition::included(),
                        ),
                        row(&name, thp, &["never"], &["never"], Disposition::included()),
                    ],
                    &["hugepagesz", "hugepages", "hugepagesz", "hugepages", thp],
                )
            })
            .collect();
        let kernel = merged(hosts);
        assert_eq!(
            kernel.argument_order,
            [
                "hugepagesz",
                "hugepages",
                "hugepagesz",
                "hugepages",
                "transparent_hugepage"
            ]
        );
        let names: Vec<&str> = kernel
            .argument_tallies
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(names, ["hugepagesz", "hugepages", "transparent_hugepage"]);
        assert_eq!(
            tally(&kernel, "transparent_hugepage").values[0].hosts.len(),
            5
        );
    }
}
