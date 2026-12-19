//! An administrator's mount unit whose mount point passes through a
//! directory the base image holds as a link into `/var` is written under
//! the name the resolved path needs, with `Where=` rewritten, and enabled
//! under that name when the source host has it enabled (Mark Russell,
//! 2026-12-19). Checked through the export: the staged config tree and the
//! Containerfile.

use std::os::unix::fs::PermissionsExt;

use inspectah_core::baseline::BasePath;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::ownership::{AccountRef, Mode, Ownership, OwnershipSection, PathRecord};
use inspectah_core::types::units::{
    AdvisoryUnit, MountUnitFinding, SystemdDropIn, UnitFragment, UnitName, UnitSection, UnitState,
    UnitSubject,
};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::render::configtree::write_config_tree;
use inspectah_pipeline::render::containerfile::render_containerfile;
use tempfile::TempDir;

const UNIT_DIR: &str = "/etc/systemd/system";
const UNIT_STATE_HEADER: &str = "# === Systemd Unit State ===";

/// One unit file on the source host: its name, `Where=`, and the state
/// its mount finding records.
struct HostUnit {
    name: &'static str,
    mount_point: &'static str,
    state: Option<UnitState>,
}

/// The unit file named `name` with `Where={mount_point}`: a mount unit,
/// or an automount unit for a name with that suffix.
fn unit_file(name: &str, mount_point: &str) -> String {
    if name.ends_with(".automount") {
        format!("[Automount]\nWhere={mount_point}\n\n[Install]\nWantedBy=local-fs.target\n")
    } else {
        format!(
            "[Unit]\nDescription=Data volume\n\n[Mount]\nWhat=/dev/vdb1\nWhere={mount_point}\n\
             Type=xfs\nOptions=defaults,nofail\n\n[Install]\nWantedBy=local-fs.target\n"
        )
    }
}

/// A snapshot whose base holds `/srv` as a link to `var/srv` and `/root`
/// as one to `var/roothome`, as both RHEL bootc bases do, with each unit
/// a local mount unit file (an included config entry) and its finding.
fn snapshot(units: &[HostUnit]) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    for (link, target) in [("/srv", "var/srv"), ("/root", "var/roothome")] {
        snap.baseline.paths.insert(
            Destination::new(link).expect("a destination"),
            BasePath::DirectoryLink {
                target: target.into(),
            },
        );
    }
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: units
            .iter()
            .map(|u| ConfigFileEntry {
                path: format!("{UNIT_DIR}/{}", u.name),
                category: ConfigCategory::Other,
                content: unit_file(u.name, u.mount_point),
                disposition: Disposition::included(),
                ..Default::default()
            })
            .collect(),
    });
    snap.units = Some(UnitSection {
        mount_findings: units.iter().map(finding).collect(),
        ..Default::default()
    });
    snap
}

fn finding(u: &HostUnit) -> MountUnitFinding {
    let name: UnitName = u.name.to_owned().try_into().expect("a unit name");
    let subject =
        UnitSubject::new(name.clone(), UnitFragment::Local { file: name }).expect("a subject");
    MountUnitFinding {
        unit: AdvisoryUnit::try_from(subject).expect("an advisory unit"),
        state_change: u.state.map(|s| (s, None)),
        mount_point: Some(u.mount_point.to_owned()),
        nofail: Some(true),
        aggregate: None,
    }
}

/// The export of `snap`: the unit files staged under
/// `config/etc/systemd/system`, by name with their content, and the
/// Containerfile's unit state section.
struct Export {
    units: Vec<(String, String)>,
    unit_state: Vec<String>,
    dir: TempDir,
}

fn export(snap: &InspectionSnapshot) -> Export {
    let dir = TempDir::new().expect("a temp dir");
    let roots = write_config_tree(snap, dir.path(), &VerifiedUploads::new()).expect("staged");
    let unit_dir = dir.path().join("config").join(&UNIT_DIR[1..]);
    let mut units: Vec<(String, String)> = std::fs::read_dir(&unit_dir)
        .map(|entries| {
            entries
                .map(|e| {
                    let e = e.expect("an entry");
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        std::fs::read_to_string(e.path()).expect("a unit file"),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    units.sort();
    let containerfile = render_containerfile(snap, Some(&roots), None);
    let unit_state = containerfile
        .lines()
        .skip_while(|l| *l != UNIT_STATE_HEADER)
        .skip(1)
        .take_while(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    Export {
        units,
        unit_state,
        dir,
    }
}

fn renamed_fact(unit: &str, state: &str, second: &str) -> String {
    format!("# Advisory: {unit} is {state} on the source host. {second}")
}

fn renamed_line(link: &str, target: &str, unit: &str, mount_point: &str) -> String {
    format!(
        "#   {link} is a link to {target} in the base image, and systemd refuses a mount point \
         that passes through a link, so the unit file is copied into the image as {unit} with \
         Where={mount_point}."
    )
}

const UNCHANGED_FACT: &str = "inspectah does not enable, disable or mask a mount, automount or \
     swap unit the administrator wrote.";

const FILE_STAGED_LINE: &str = "#   Its unit file is copied into the image. No enable line is \
     written, but the unit still starts if another unit requires it or names its mount point \
     in RequiresMountsFor=, and it replaces a unit of the same name that the image ships.";

/// Each case: the source host's units, then the unit files the export
/// stages (name and `Where=`), then the unit state section.
#[test]
fn a_mount_under_a_base_link_into_var_is_renamed_and_enabled() {
    use UnitState::Enabled;
    type Case = (
        &'static str,
        Vec<HostUnit>,
        Vec<(&'static str, &'static str)>,
        Vec<String>,
    );
    let cases: Vec<Case> = vec![
        (
            "/srv itself, enabled: renamed and enabled",
            vec![HostUnit {
                name: "srv.mount",
                mount_point: "/srv",
                state: Some(Enabled),
            }],
            vec![("var-srv.mount", "/var/srv")],
            vec![
                "RUN systemctl enable -- var-srv.mount".into(),
                renamed_fact(
                    "srv.mount",
                    "enabled",
                    "The image enables it as var-srv.mount.",
                ),
                renamed_line("/srv", "var/srv", "var-srv.mount", "/var/srv"),
            ],
        ),
        (
            "a path under /srv, escaped as systemd-escape --path escapes it",
            vec![HostUnit {
                name: "srv-my\\x2ddata.mount",
                mount_point: "/srv/my-data",
                state: Some(Enabled),
            }],
            vec![("var-srv-my\\x2ddata.mount", "/var/srv/my-data")],
            vec![
                "RUN systemctl enable -- 'var-srv-my\\x2ddata.mount'".into(),
                renamed_fact(
                    "srv-my\\x2ddata.mount",
                    "enabled",
                    "The image enables it as var-srv-my\\x2ddata.mount.",
                ),
                renamed_line(
                    "/srv",
                    "var/srv",
                    "var-srv-my\\x2ddata.mount",
                    "/var/srv/my-data",
                ),
            ],
        ),
        (
            "a link whose target is not its own name: /root is var/roothome",
            vec![HostUnit {
                name: "root-backup.mount",
                mount_point: "/root/backup",
                state: Some(Enabled),
            }],
            vec![("var-roothome-backup.mount", "/var/roothome/backup")],
            vec![
                "RUN systemctl enable -- var-roothome-backup.mount".into(),
                renamed_fact(
                    "root-backup.mount",
                    "enabled",
                    "The image enables it as var-roothome-backup.mount.",
                ),
                renamed_line(
                    "/root",
                    "var/roothome",
                    "var-roothome-backup.mount",
                    "/var/roothome/backup",
                ),
            ],
        ),
        (
            "an enabled automount and its mount unit: both renamed, the automount enabled",
            vec![
                HostUnit {
                    name: "srv.automount",
                    mount_point: "/srv",
                    state: Some(Enabled),
                },
                HostUnit {
                    name: "srv.mount",
                    mount_point: "/srv",
                    state: None,
                },
            ],
            vec![
                ("var-srv.automount", "/var/srv"),
                ("var-srv.mount", "/var/srv"),
            ],
            vec![
                "RUN systemctl enable -- var-srv.automount".into(),
                renamed_fact(
                    "srv.automount",
                    "enabled",
                    "The image enables it as var-srv.automount.",
                ),
                renamed_line("/srv", "var/srv", "var-srv.automount", "/var/srv"),
                renamed_fact(
                    "srv.mount",
                    "not enabled",
                    "No enable line is written for it.",
                ),
                renamed_line("/srv", "var/srv", "var-srv.mount", "/var/srv"),
            ],
        ),
        (
            "not enabled on the source host: renamed, not enabled",
            vec![HostUnit {
                name: "srv.mount",
                mount_point: "/srv",
                state: None,
            }],
            vec![("var-srv.mount", "/var/srv")],
            vec![
                renamed_fact(
                    "srv.mount",
                    "not enabled",
                    "No enable line is written for it.",
                ),
                renamed_line("/srv", "var/srv", "var-srv.mount", "/var/srv"),
            ],
        ),
        (
            "a path the base does not hold under a link: unchanged",
            vec![HostUnit {
                name: "data.mount",
                mount_point: "/data",
                state: Some(Enabled),
            }],
            vec![("data.mount", "/data")],
            vec![
                renamed_fact("data.mount", "enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
                "#   To carry it, add after the configuration COPY: RUN systemctl enable -- \
                 data.mount"
                    .into(),
            ],
        ),
        (
            "the new name is the source host's own unit: neither is renamed",
            vec![
                HostUnit {
                    name: "srv.mount",
                    mount_point: "/srv",
                    state: Some(Enabled),
                },
                HostUnit {
                    name: "var-srv.mount",
                    mount_point: "/var/srv",
                    state: Some(Enabled),
                },
            ],
            vec![("srv.mount", "/srv"), ("var-srv.mount", "/var/srv")],
            vec![
                renamed_fact("srv.mount", "enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
                "#   /srv is a link to var/srv in the base image, and systemd refuses a mount \
                 point that passes through a link. The unit needs the name var-srv.mount with \
                 Where=/var/srv, which the source host already gives another unit, so it is not \
                 renamed."
                    .into(),
                renamed_fact("var-srv.mount", "enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
                "#   To carry it, add after the configuration COPY: RUN systemctl enable -- \
                 var-srv.mount"
                    .into(),
            ],
        ),
    ];
    for (case, units, staged, unit_state) in cases {
        let export = export(&snapshot(&units));
        let expected: Vec<(String, String)> = staged
            .iter()
            .map(|(name, mount_point)| ((*name).to_owned(), unit_file(name, mount_point)))
            .collect();
        assert_eq!(export.units, expected, "{case}: staged unit files");
        assert_eq!(export.unit_state, unit_state, "{case}: unit state section");
    }
}

/// A renamed unit's drop-ins stay under the old name, and the advisory
/// says they do not follow it.
#[test]
fn a_renamed_units_drop_ins_are_named_as_left_behind() {
    let mut snap = snapshot(&[HostUnit {
        name: "srv.mount",
        mount_point: "/srv",
        state: Some(UnitState::Enabled),
    }]);
    snap.units
        .as_mut()
        .expect("a units section")
        .drop_ins
        .push(SystemdDropIn {
            unit: "srv.mount".into(),
            path: "/etc/systemd/system/srv.mount.d/timeout.conf".into(),
            content: "[Mount]\nTimeoutSec=30\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
    let export = export(&snap);
    assert!(
        export.unit_state.contains(
            &"#   Drop-ins for srv.mount keep that name and do not apply to var-srv.mount."
                .to_owned()
        ),
        "{:#?}",
        export.unit_state
    );
}

/// A renamed unit file is staged with the mode recorded for the host file
/// its bytes came from, not as generated content.
#[test]
fn a_renamed_unit_keeps_its_host_files_mode() {
    let mut snap = snapshot(&[HostUnit {
        name: "srv.mount",
        mount_point: "/srv",
        state: Some(UnitState::Enabled),
    }]);
    let root = AccountRef::Named {
        name: AccountName::parse("root").expect("a name"),
        id: 0,
    };
    let mut section = OwnershipSection::default();
    section.paths.insert(
        Destination::new("/etc/systemd/system/srv.mount").expect("a destination"),
        PathRecord::File {
            host: Ownership::Recorded {
                owner: root.clone(),
                group: root,
                mode: Mode::new(0o640).expect("a mode"),
            },
            clamp: None,
        },
    );
    snap.ownership = Some(section);
    let export = export(&snap);
    let staged = export
        .dir
        .path()
        .join("config/etc/systemd/system/var-srv.mount");
    let mode = std::fs::metadata(&staged)
        .expect("staged")
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(mode, 0o640, "{}", staged.display());
}

/// The line the export gives a unit under `/srv` that must be renamed and
/// is not, as it did before it renamed any.
const MUST_BE_RENAMED: &str = "#   /srv is a symlink into /var in the RHEL bootc base image. The \
     unit must be renamed for the resolved path (for /srv: var-srv.mount with Where=/var/srv).";

/// [`MUST_BE_RENAMED`] for an automount.
const AUTOMOUNT_MUST_BE_RENAMED: &str = "#   /srv is a symlink into /var in the RHEL bootc base \
     image. The unit must be renamed for the resolved path (for /srv: var-srv.automount with \
     Where=/var/srv), and so must its matching mount unit (var-srv.mount).";

fn kept_line(reason: &str) -> String {
    format!("#   The export does not rename it: {reason}.")
}

fn companion_reason(unit: &str) -> String {
    format!(
        "{unit} is not renamed with it, and systemd pairs an automount with the mount unit of \
         the same name"
    )
}

/// The staged unit file names of `export`.
fn staged_names(export: &Export) -> Vec<&str> {
    export.units.iter().map(|(name, _)| name.as_str()).collect()
}

/// Whether `export`'s unit state section enables anything.
fn enables_any(export: &Export) -> bool {
    export
        .unit_state
        .iter()
        .any(|l| l.starts_with("RUN systemctl enable"))
}

/// Two included copies of `srv.mount` that differ only in `What=` each
/// keep their own rewritten bytes, so the stager's conflict rule withholds
/// both at the new name, whichever copy comes first, nothing is enabled,
/// and the advisory says why.
#[test]
fn differing_copies_of_a_renamed_unit_are_withheld_in_either_order() {
    let host = HostUnit {
        name: "srv.mount",
        mount_point: "/srv",
        state: Some(UnitState::Enabled),
    };
    let first = unit_file("srv.mount", "/srv");
    let second = first.replace("What=/dev/vdb1", "What=/dev/vdc1");
    for contents in [[&first, &second], [&second, &first]] {
        let mut snap = snapshot(&[]);
        snap.config.as_mut().expect("a config section").files = contents
            .iter()
            .map(|content| ConfigFileEntry {
                path: format!("{UNIT_DIR}/srv.mount"),
                category: ConfigCategory::Other,
                content: (*content).clone(),
                disposition: Disposition::included(),
                ..Default::default()
            })
            .collect();
        snap.units.as_mut().expect("a units section").mount_findings = vec![finding(&host)];
        let export = export(&snap);
        assert_eq!(
            staged_names(&export),
            Vec::<&str>::new(),
            "staged unit files"
        );
        assert!(!enables_any(&export), "{:#?}", export.unit_state);
        assert!(
            export.unit_state.contains(
                &"#   The export does not carry it: the included copies of its renamed file, \
                  var-srv.mount, differ."
                    .to_owned()
            ),
            "{:#?}",
            export.unit_state
        );
    }
}

/// An automount and its mount unit are renamed together or not at all.
/// Each case: the source host's units, the config entries excluded, then
/// the unit files staged (name and `Where=`) and the unit state section.
#[test]
fn an_automount_and_its_mount_unit_are_renamed_together_or_not_at_all() {
    use UnitState::Enabled;
    type Case = (
        &'static str,
        Vec<HostUnit>,
        Vec<&'static str>,
        Vec<(&'static str, &'static str)>,
        Vec<String>,
    );
    let automount = || HostUnit {
        name: "srv.automount",
        mount_point: "/srv",
        state: Some(Enabled),
    };
    let mount = || HostUnit {
        name: "srv.mount",
        mount_point: "/srv",
        state: None,
    };
    let cases: Vec<Case> = vec![
        (
            "the mount unit's new name is the source host's own unit: neither is renamed",
            vec![
                automount(),
                mount(),
                HostUnit {
                    name: "var-srv.mount",
                    mount_point: "/var/srv",
                    state: None,
                },
            ],
            vec![],
            vec![
                ("srv.automount", "/srv"),
                ("srv.mount", "/srv"),
                ("var-srv.mount", "/var/srv"),
            ],
            vec![
                renamed_fact("srv.automount", "enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
                AUTOMOUNT_MUST_BE_RENAMED.into(),
                kept_line(&companion_reason("srv.mount")),
                renamed_fact("srv.mount", "not enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
                "#   /srv is a link to var/srv in the base image, and systemd refuses a mount \
                 point that passes through a link. The unit needs the name var-srv.mount with \
                 Where=/var/srv, which the source host already gives another unit, so it is not \
                 renamed."
                    .into(),
                renamed_fact("var-srv.mount", "not enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
            ],
        ),
        (
            "the mount unit is excluded: the automount is not renamed",
            vec![automount(), mount()],
            vec!["srv.mount"],
            vec![("srv.automount", "/srv")],
            vec![
                renamed_fact("srv.automount", "enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
                AUTOMOUNT_MUST_BE_RENAMED.into(),
                kept_line(&companion_reason("srv.mount")),
                renamed_fact("srv.mount", "not enabled", UNCHANGED_FACT),
                MUST_BE_RENAMED.into(),
            ],
        ),
        (
            "the automount's new name is the source host's own unit: the mount unit is not renamed",
            vec![
                automount(),
                mount(),
                HostUnit {
                    name: "var-srv.automount",
                    mount_point: "/var/srv",
                    state: None,
                },
            ],
            vec![],
            vec![
                ("srv.automount", "/srv"),
                ("srv.mount", "/srv"),
                ("var-srv.automount", "/var/srv"),
            ],
            vec![
                renamed_fact("srv.automount", "enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
                "#   /srv is a link to var/srv in the base image, and systemd refuses a mount \
                 point that passes through a link. The unit needs the name var-srv.automount \
                 with Where=/var/srv, which the source host already gives another unit, so it \
                 is not renamed."
                    .into(),
                renamed_fact("srv.mount", "not enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
                MUST_BE_RENAMED.into(),
                kept_line(&companion_reason("srv.automount")),
                renamed_fact("var-srv.automount", "not enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
            ],
        ),
    ];
    for (case, units, excluded, staged, unit_state) in cases {
        let mut snap = snapshot(&units);
        for file in &mut snap.config.as_mut().expect("a config section").files {
            if excluded
                .iter()
                .any(|name| file.path == format!("{UNIT_DIR}/{name}"))
            {
                file.disposition = Disposition::excluded();
            }
        }
        let export = export(&snap);
        let expected: Vec<(String, String)> = staged
            .iter()
            .map(|(name, mount_point)| ((*name).to_owned(), unit_file(name, mount_point)))
            .collect();
        assert_eq!(export.units, expected, "{case}: staged unit files");
        assert_eq!(export.unit_state, unit_state, "{case}: unit state section");
    }
}

/// A renamed file the stager withholds is not enabled: an included file
/// under `/etc/systemd/system/var-srv.mount/` needs the new name as a
/// directory, so the ancestor-conflict rule withholds both. The advisory
/// falls back to the advice to rename and says why.
#[test]
fn a_renamed_unit_the_stager_withholds_is_not_enabled() {
    let mut snap = snapshot(&[HostUnit {
        name: "srv.mount",
        mount_point: "/srv",
        state: Some(UnitState::Enabled),
    }]);
    snap.config
        .as_mut()
        .expect("a config section")
        .files
        .push(ConfigFileEntry {
            path: format!("{UNIT_DIR}/var-srv.mount/keep.conf"),
            category: ConfigCategory::Other,
            content: "keep\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
    let export = export(&snap);
    assert_eq!(
        staged_names(&export),
        Vec::<&str>::new(),
        "staged unit files"
    );
    assert_eq!(
        export.unit_state,
        vec![
            renamed_fact("srv.mount", "enabled", UNCHANGED_FACT),
            MUST_BE_RENAMED.into(),
            "#   The export does not carry it: its renamed file, var-srv.mount, conflicts with \
             /etc/systemd/system/var-srv.mount/keep.conf."
                .to_owned(),
        ]
    );
}

/// A renamed unit whose `[Install]` assigns `Also=` is renamed and not
/// enabled, whether the member's file is excluded or missing: `systemctl
/// enable` would enable the member too. A section header continued onto
/// a blank line is the header systemd reads.
#[test]
fn a_renamed_unit_that_assigns_also_is_not_enabled() {
    let host = HostUnit {
        name: "srv.mount",
        mount_point: "/srv",
        state: Some(UnitState::Enabled),
    };
    let content = unit_file("srv.mount", "/srv").replace(
        "WantedBy=local-fs.target\n",
        "WantedBy=local-fs.target\nAlso=helper.service\n",
    );
    let continued_header = unit_file("srv.mount", "/srv").replace(
        "[Install]\nWantedBy=local-fs.target\n",
        "[Install]\\\n\nAlso=helper.service\nWantedBy=local-fs.target\n",
    );
    for (case, content, member_entry) in [
        ("excluded member", &content, true),
        ("missing member", &content, false),
        ("continued header, excluded member", &continued_header, true),
        ("continued header, missing member", &continued_header, false),
    ] {
        let mut snap = snapshot(&[host_copy(&host)]);
        let files = &mut snap.config.as_mut().expect("a config section").files;
        files[0].content = content.clone();
        if member_entry {
            files.push(ConfigFileEntry {
                path: format!("{UNIT_DIR}/helper.service"),
                category: ConfigCategory::Other,
                content: "[Service]\nExecStart=/usr/bin/true\n".into(),
                disposition: Disposition::excluded(),
                ..Default::default()
            });
        }
        let export = export(&snap);
        assert_eq!(
            export.units,
            vec![(
                "var-srv.mount".to_owned(),
                content.replace("Where=/srv", "Where=/var/srv")
            )],
            "{case}: staged unit files"
        );
        assert_eq!(
            export.unit_state,
            vec![
                renamed_fact(
                    "srv.mount",
                    "enabled",
                    "No enable line is written for it, because its [Install] section assigns \
                     Also= and systemctl enable would enable the units it names too.",
                ),
                renamed_line("/srv", "var/srv", "var-srv.mount", "/var/srv"),
            ],
            "{case}: unit state section"
        );
    }
}

fn host_copy(u: &HostUnit) -> HostUnit {
    HostUnit {
        name: u.name,
        mount_point: u.mount_point,
        state: u.state,
    }
}

/// A `Where=` with a `%` specifier, escaped (`%%`) or not, is not renamed:
/// the file is staged as it was and advised as before the export renamed
/// any.
#[test]
fn a_where_with_a_specifier_is_not_renamed() {
    for (name, mount_point) in [
        ("srv-100\\x25.mount", "/srv/100%%"),
        ("srv-host.mount", "/srv/%H"),
    ] {
        let host = HostUnit {
            name,
            mount_point,
            state: Some(UnitState::Enabled),
        };
        let export = export(&snapshot(&[host]));
        assert_eq!(
            export.units,
            vec![(name.to_owned(), unit_file(name, mount_point))],
            "{mount_point}: staged unit files"
        );
        assert_eq!(
            export.unit_state,
            vec![
                renamed_fact(name, "enabled", UNCHANGED_FACT),
                FILE_STAGED_LINE.into(),
                MUST_BE_RENAMED.into(),
                kept_line("its Where= holds a % specifier, which the export does not expand"),
            ],
            "{mount_point}: unit state section"
        );
    }
}

/// A unit file whose lines end in a bare CR, as systemd and the
/// collector's reader allow, is renamed with only `Where=` rewritten and
/// every other byte kept.
#[test]
fn a_unit_with_cr_line_ends_is_renamed_with_other_lines_intact() {
    let content = "[Unit]\rDescription=Data volume\r\r[Mount]\rWhat=/dev/vdb1\rWhere=/srv\r\
                   Options=defaults,nofail\r\r[Install]\rWantedBy=local-fs.target\r";
    let mut snap = snapshot(&[HostUnit {
        name: "srv.mount",
        mount_point: "/srv",
        state: Some(UnitState::Enabled),
    }]);
    snap.config.as_mut().expect("a config section").files[0].content = content.into();
    let export = export(&snap);
    assert_eq!(
        export.units,
        vec![(
            "var-srv.mount".to_owned(),
            content.replace("Where=/srv", "Where=/var/srv")
        )]
    );
    assert_eq!(
        export.unit_state.first().map(String::as_str),
        Some("RUN systemctl enable -- var-srv.mount")
    );
}
