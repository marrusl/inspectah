//! The account databases and `/etc/locale.conf` are claimed by their own
//! sections on the config inspector's `rpm -Va` path too, not only as
//! `%ghost` placeholders, and on both export paths: the scan's
//! `render_all` and a refine session's export of the scan tarball.
//!
//! A host whose package-owned account files and locale file were edited,
//! as `rpm -Va` reports them, is scanned through the RPM, config, users
//! and groups, and kernel and boot inspectors. The scan records none of
//! the files as a config row, the owning sections record what the admin
//! changed, and no export stages any of them, even from a snapshot that
//! already holds them as config rows.

use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::kernelboot::KernelbootInspector;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::users::UsersGroupsInspector;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};

use crate::sysctl_hosts::{SysctlHost, export_session, reload, render_export, scan_with, session};

/// `rpm -Va` flags for a config file whose content was edited.
const EDITED: &str = "S.5....T.";

/// The package the fixture says owns every claimed file.
const OWNING_PACKAGE: &str = "setup";

/// The account an admin added.
const ADMIN: &str = "admin";

/// The locale an admin set.
const LOCALE: &str = "en_GB.UTF-8";

/// Each claimed file and the admin-edited content the host holds.
const CLAIMED: [(&str, &str); 7] = [
    (
        "/etc/passwd",
        "root:x:0:0:root:/root:/bin/bash\nadmin:x:1000:1000::/home/admin:/bin/bash\n",
    ),
    (
        "/etc/shadow",
        "root:!!:19000:0:99999:7:::\nadmin:!!:19000:0:99999:7:::\n",
    ),
    ("/etc/group", "root:x:0:\nwheel:x:10:admin\nadmin:x:1000:\n"),
    ("/etc/gshadow", "root:::\nwheel:::admin\nadmin:!::\n"),
    ("/etc/subuid", "admin:100000:65536\n"),
    ("/etc/subgid", "admin:100000:65536\n"),
    ("/etc/locale.conf", "LANG=en_GB.UTF-8\n"),
];

/// The host: every claimed file package-owned and edited.
fn host() -> SysctlHost {
    CLAIMED
        .iter()
        .fold(SysctlHost::new(), |host, (path, content)| {
            host.file(path, content)
                .rpm_owned(path, OWNING_PACKAGE)
                .rpm_va(EDITED, path)
        })
}

/// The scan path with the inspectors that read the claimed files.
fn scanned() -> InspectionSnapshot {
    scan_with(
        host(),
        vec![
            Box::new(RpmInspector::new()),
            Box::new(ConfigInspector::new()),
            Box::new(UsersGroupsInspector::new()),
            Box::new(KernelbootInspector::new()),
        ],
    )
}

/// `snap` with every claimed file among its config rows, included, as a
/// scan that did not leave them to their sections recorded them.
fn holding_rows(snap: &InspectionSnapshot) -> InspectionSnapshot {
    let mut held = snap.clone();
    let files = &mut held.config.get_or_insert_with(ConfigSection::default).files;
    files.extend(CLAIMED.iter().map(|(path, content)| ConfigFileEntry {
        path: (*path).into(),
        kind: ConfigFileKind::RpmOwnedModified,
        content: (*content).into(),
        rpm_va_flags: Some(EDITED.into()),
        package: Some(OWNING_PACKAGE.into()),
        disposition: Disposition::included(),
        ..Default::default()
    }));
    held
}

#[test]
fn edited_account_and_locale_files_are_claimed_and_never_staged() {
    let scanned = scanned();
    let mut failures = Vec::new();

    let config = scanned
        .config
        .as_ref()
        .expect("the config section is present");
    for (path, _) in CLAIMED {
        if let Some(row) = config.files.iter().find(|f| f.path == path) {
            failures.push(format!("the scan records {path} as a config row: {row:?}"));
        }
        if config.withheld.iter().any(|w| w.path == path) {
            failures.push(format!("the scan withholds {path} as a config row"));
        }
    }

    let users = scanned
        .users_groups
        .as_ref()
        .expect("the users section is present");
    if !users
        .users
        .iter()
        .any(|u| u.get("name").and_then(|n| n.as_str()) == Some(ADMIN))
    {
        failures.push(format!("the users section does not record {ADMIN}"));
    }
    let locale = scanned
        .kernel_boot
        .as_ref()
        .and_then(|k| k.locale.as_deref());
    if locale != Some(LOCALE) {
        failures.push(format!(
            "the kernel and boot section records locale {locale:?}"
        ));
    }

    for (held, snap) in [
        ("as scanned", scanned.clone()),
        ("snapshot holds the rows", holding_rows(&scanned)),
    ] {
        let snap = reload(&snap);
        for (export, tree) in [
            ("scan export", render_export(&snap)),
            ("refine export", export_session(&session(&snap))),
        ] {
            for (path, _) in CLAIMED {
                if tree.path().join("config").join(&path[1..]).exists() {
                    failures.push(format!("{held}, {export}: stages the host's {path}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
