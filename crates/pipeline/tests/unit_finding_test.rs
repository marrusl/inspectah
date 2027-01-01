//! What a refine row says for a link, install settings or a mount unit the
//! export reports and gives no decision for: every reason through the
//! catalog, with its exact sentence, warning and commands.

use inspectah_core::baseline::BasePath;
use inspectah_core::catalog;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::aggregate::AggregatePrevalence;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::finding::Disposition;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::unit_finding::FindingReason;
use inspectah_core::types::units::{
    AdvisoryUnit, InstallUnknown, LinkRelation, ManualLink, ManualLinkCause, MountUnitFinding,
    SystemdDropIn, UndeterminedInstall, UnitFragment, UnitName, UnitSection, UnitState,
    UnitSubject,
};
use inspectah_pipeline::render::configtree::staged_writes;
use inspectah_pipeline::render::unit_finding::{FindingNote, install_note, link_note, mount_note};
use inspectah_pipeline::render::unit_plan::{
    manual_link_lines, mount_advisory_lines, renamed_enable,
};

const DIR: &str = "/etc/systemd/system";
const NOT_LISTED: &str = "Note: the enable command also enables any units its Also= setting \
     names, and inspectah could not list them. Read the unit's files first.";

fn name(unit: &str) -> UnitName {
    unit.to_owned().try_into().expect("a unit name")
}

/// A scan of a host with `major` as its release, on a base that holds
/// `/srv` as a link into `/var`.
fn host(major: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.os_release = Some(OsRelease {
        id: "rhel".into(),
        version_id: format!("{major}.4"),
        ..Default::default()
    });
    snap.baseline.paths.insert(
        Destination::new("/srv").expect("a destination"),
        BasePath::DirectoryLink {
            target: "var/srv".into(),
        },
    );
    snap.config = Some(ConfigSection::default());
    snap.units = Some(UnitSection::default());
    snap
}

fn with_file(mut snap: InspectionSnapshot, path: &str, text: &str, on: bool) -> InspectionSnapshot {
    let config = snap.config.as_mut().expect("a config section");
    config.files.push(ConfigFileEntry {
        path: path.into(),
        content: text.into(),
        disposition: Disposition::from_bool(on),
        ..Default::default()
    });
    snap
}

fn with_drop_in(mut snap: InspectionSnapshot, unit: &str, text: &str) -> InspectionSnapshot {
    let units = snap.units.as_mut().expect("a units section");
    units.drop_ins.push(SystemdDropIn {
        unit: unit.into(),
        path: format!("{DIR}/{unit}.d/10-local.conf"),
        content: text.into(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    snap
}

fn link(relation: LinkRelation, parent: &str, unit: &str, cause: ManualLinkCause) -> ManualLink {
    ManualLink {
        relation,
        parent: name(parent),
        unit: name(unit),
        cause,
        install_files: Vec::new(),
        aggregate: None,
    }
}

fn mount(
    unit: &str,
    state: Option<UnitState>,
    mount_point: &str,
    nofail: bool,
) -> MountUnitFinding {
    let fragment = if state == Some(UnitState::Masked) {
        UnitFragment::Absent
    } else {
        UnitFragment::Local { file: name(unit) }
    };
    let subject = UnitSubject::new(name(unit), fragment).expect("a subject");
    MountUnitFinding {
        unit: AdvisoryUnit::try_from(subject).expect("an advisory unit"),
        state_change: state.map(|s| (s, None)),
        mount_point: (!mount_point.is_empty()).then(|| mount_point.to_owned()),
        nofail: Some(nofail),
        aggregate: None,
    }
}

fn sentence(reason: &FindingReason) -> String {
    catalog::sentence(reason)
}

/// `note` as its sentence, its warning and its commands, one per line.
fn page_text(note: &FindingNote) -> Vec<String> {
    std::iter::once(sentence(&note.reason))
        .chain(note.warnings.iter().map(catalog::sentence))
        .chain(note.commands.iter().cloned())
        .collect()
}

/// The commands the Containerfile's comment lines give.
fn containerfile_commands(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .filter_map(|line| line.split_once("after the configuration COPY: "))
        .map(|(_, command)| command)
        .collect()
}

/// Fails to compile when [`FindingReason`] gains a variant, and then
/// [`every_reason_has_its_sentence_and_commands`] needs a case for it.
fn variant(reason: &FindingReason) -> usize {
    use FindingReason as R;
    match reason {
        R::LinkNotInImage { .. } => 0,
        R::AliasNotInImage { .. } => 1,
        R::UpholdsLinkNotInImage { .. } => 2,
        R::UpholdsLinkIgnored => 3,
        R::LinkUnitFileNotInExport { .. } => 4,
        R::LinkTiedToDevice => 5,
        R::LinkOnlyFromPackage => 6,
        R::LinkReplacedByFile => 7,
        R::PairedOnlyOnHost { .. } => 8,
        R::PairedOnlyByPackage { .. } => 9,
        R::LinkFileNotInExport { .. } => 10,
        R::InstallSettingsUnknown { .. } => 11,
        R::MountEnabledRenamed { .. } => 12,
        R::MountRenamedNotEnabled { .. } => 13,
        R::MountRenamedOff { .. } => 14,
        R::MountNameTaken { .. } => 15,
        R::MountNeedsRename { .. } => 16,
        R::MountFileConflict { .. } => 17,
        R::MountPointManaged { .. } => 18,
        R::MountOverImage { .. } => 19,
        R::MountNotEnabled { .. } => 20,
        R::MountFileNotInExport { .. } => 21,
        R::MountOff { .. } => 22,
        R::MountNotMasked => 23,
        R::MountMaskBlocked => 24,
        R::TmpMountNotMasked => 25,
        R::TmpMountReplaced => 26,
        R::ManagedMountNotMasked { .. } => 27,
    }
}
const VARIANTS: usize = 28;

/// What a case is about.
enum Of {
    Link(ManualLink, &'static [&'static str]),
    Install(InstallUnknown, &'static [&'static str]),
    Mount(MountUnitFinding),
}

#[test]
fn every_reason_has_its_sentence_and_commands() {
    use LinkRelation::{Alias, Also, Requires, Upholds, Wants};
    use ManualLinkCause as C;
    use UnitState::{Enabled, Masked};
    let app_link = |relation, cause| {
        let parent = if relation == Alias {
            "web.service"
        } else {
            "multi-user.target"
        };
        Of::Link(link(relation, parent, "app.service", cause), &[])
    };
    let pair = |cause| Of::Link(link(Also, "app.service", "app.socket", cause), &[]);
    let unknown = |reason| C::Undetermined { reason };
    let on = |unit, path, nofail| Of::Mount(mount(unit, Some(Enabled), path, nofail));
    let off = |unit, path| Of::Mount(mount(unit, None, path, true));
    let masked = |unit| Of::Mount(mount(unit, Some(Masked), "", true));
    let file = |unit: &str, text: &str| with_file(host("10"), &format!("{DIR}/{unit}"), text, true);
    let mount_file = |unit: &str, at: &str| file(unit, &format!("[Mount]\nWhere={at}\n"));
    let data = || mount_file("data.mount", "/data");
    let srv = || mount_file("srv.mount", "/srv");
    let srv_also = || {
        file(
            "srv.mount",
            "[Mount]\nWhere=/srv\n[Install]\nAlso=backup.timer\n",
        )
    };
    let compare = "Compare the unit's links under /etc/systemd/system on the host and in the \
         image. To add it:";
    let pair_check = "Compare its links under /etc/systemd/system and its state on the host and \
         in the image. To see its state:";
    let settle = "If the source host has it enabled, add this line. Then compare its state and \
         its links under /etc/systemd/system on the host and in the image:";
    let wants = "RUN systemctl add-wants -- multi-user.target app.service";
    let enable_data = "RUN systemctl enable -- data.mount";
    let no_rename = "This unit cannot mount in the image: /srv is a link in the bootc base \
         images, and systemd will not mount through a link.";
    let not_enabled = "Not enabled in the image: inspectah copies the mount and swap units you \
         wrote but leaves enabling them to you.";
    let needs_dir = |path: &str| {
        format!(
            "Not enabled in the image: {path} must already exist there, and the mount hides \
             anything the image has in it."
        )
    };
    let nofail = "If the host and its services can run without this mount, add nofail to \
         Options= in its file, since a missing device could stop the boot.";
    let nofail_unit = "If the host and its services can run without this unit, add nofail to \
         Options= in its file, since a missing device could stop the boot.";
    let mkdir_data = "RUN mkdir -p -- /data";
    let also_enables = |unit: &str| {
        format!(
            "Note: the enable command also enables {unit}, which the source host may have set up \
             differently. Compare each unit's state and its links under /etc/systemd/system with \
             the source host."
        )
    };
    let app_file = format!("{DIR}/app.service");
    let s = str::to_owned;

    let cases: Vec<(InspectionSnapshot, Of, Vec<String>)> = vec![
        (
            host("10"),
            app_link(Wants, C::StaticUnit),
            vec![
                s(
                    "This link is not in the image: the unit has no install settings that would \
                   make it. To add it:",
                ),
                s(wants),
            ],
        ),
        (
            host("10"),
            app_link(Requires, C::NotInInstall),
            vec![
                s(
                    "This link is not in the image: it was made by hand on the source host. To \
                   add it:",
                ),
                s("RUN systemctl add-requires -- multi-user.target app.service"),
            ],
        ),
        (
            host("10"),
            app_link(Wants, C::PartialInstall),
            vec![
                format!(
                    "This link may not be in the image: the source host has only some of the \
                     links this unit asks for, and inspectah adds none of them. {compare}"
                ),
                s(wants),
            ],
        ),
        (
            host("10"),
            app_link(Wants, unknown(InstallUnknown::Unreadable)),
            vec![
                format!(
                    "This link may not be in the image: the scan could not read all of the \
                     unit's install settings as text. {compare}"
                ),
                s(wants),
            ],
        ),
        (
            host("10"),
            app_link(Alias, C::HostInstallOnly),
            vec![
                s(
                    "This other name is not in the image: this host's own files add it, and the \
                   package does not. To add it:",
                ),
                s("RUN ln -s -- app.service /etc/systemd/system/web.service"),
            ],
        ),
        (
            host("10"),
            app_link(Alias, unknown(InstallUnknown::Specifier)),
            vec![
                format!(
                    "This other name may not be in the image: the unit's install settings use a \
                     % code inspectah does not expand. {compare}"
                ),
                s(
                    "RUN test -L /etc/systemd/system/web.service || ln -s -- app.service \
                   /etc/systemd/system/web.service",
                ),
            ],
        ),
        (
            host("10"),
            app_link(Upholds, C::NotInInstall),
            vec![s(
                "This link is not in the image: it was made by hand on the source host. To add \
                 it, put Upholds=app.service under [Unit] in a drop-in for multi-user.target.",
            )],
        ),
        (
            host("9"),
            app_link(Upholds, C::NotInInstall),
            vec![s(
                "This link is not in the image. The source host's systemd ignores .upholds \
                 links, so nothing is needed.",
            )],
        ),
        (
            with_file(host("10"), &app_file, "[Service]\n", false),
            app_link(Wants, C::NotInInstall),
            vec![s("This link is not in the image: its unit's file, \
                 /etc/systemd/system/app.service, is not in the export. Include it under \
                 Configuration Files.")],
        ),
        (
            with_file(host("10"), &app_file, "[Service]\n", false),
            app_link(Upholds, C::NotInInstall),
            vec![s("This link is not in the image: its unit's file, \
                 /etc/systemd/system/app.service, is not in the export. Include it under \
                 Configuration Files.")],
        ),
        (
            with_file(host("9"), &app_file, "[Service]\n", false),
            app_link(Upholds, C::NotInInstall),
            vec![s(
                "This link is not in the image. The source host's systemd ignores .upholds \
                 links, so nothing is needed.",
            )],
        ),
        (
            host("10"),
            app_link(Wants, C::HostDevice),
            vec![s(
                "This link is not in the image: the unit is tied to a device of the source \
                 host. Nothing is needed unless the deployed host has the same device.",
            )],
        ),
        (
            host("10"),
            app_link(Wants, C::VendorInstallOnly),
            vec![
                s(
                    "The image can have this link, and the source host does not: this host's own \
                   files drop it. To remove it:",
                ),
                s(
                    "RUN if test -L /etc/systemd/system/multi-user.target.wants/app.service; \
                   then rm -- /etc/systemd/system/multi-user.target.wants/app.service; fi",
                ),
            ],
        ),
        (
            file("web.service", "[Service]\n"),
            app_link(Alias, C::VendorInstallOnly),
            vec![s(
                "The package's link is not in the image: the export's own file replaces it. \
                 Nothing is needed.",
            )],
        ),
        (
            host("10"),
            pair(C::HostInstallOnly),
            vec![
                format!(
                    "This unit may not be enabled in the image: this host's own files pair it \
                     with app.service, and the package does not. {pair_check}"
                ),
                s("systemctl is-enabled -- app.socket"),
            ],
        ),
        (
            host("10"),
            pair(C::VendorInstallOnly),
            vec![
                format!(
                    "This unit may be enabled in the image: the package pairs it with \
                     app.service, and this host's own files do not. {pair_check}"
                ),
                s("systemctl is-enabled -- app.socket"),
            ],
        ),
        (
            with_file(host("10"), &app_file, "[Service]\n", false),
            Of::Link(
                link(
                    Wants,
                    "multi-user.target",
                    "app.service",
                    C::HostInstallOnly,
                ),
                &["/etc/systemd/system/app.service"],
            ),
            vec![s(
                "The image may have different links here than the source host: \
                 /etc/systemd/system/app.service is not in the export. Include it under \
                 Configuration Files.",
            )],
        ),
        (
            host("10"),
            Of::Install(InstallUnknown::UpheldBy, &[]),
            vec![
                format!(
                    "The image may have different links for this unit: its install settings use \
                     UpheldBy=, which inspectah does not carry. {settle}"
                ),
                s(NOT_LISTED),
                s("RUN systemctl enable -- app.service"),
            ],
        ),
        (
            host("9"),
            Of::Install(InstallUnknown::UpheldBy, &[]),
            vec![
                format!(
                    "The image may have different links for this unit: its install settings use \
                     UpheldBy=, which the source host's systemd ignores and a RHEL 10 image acts \
                     on. inspectah does not carry them. {settle}"
                ),
                s(NOT_LISTED),
                s("RUN systemctl enable -- app.service"),
            ],
        ),
        (
            srv(),
            on("srv.mount", "/srv", true),
            vec![s(
                "Enabled in the image as var-srv.mount, because /srv is a link there. Nothing \
                 is needed.",
            )],
        ),
        (
            srv(),
            on("srv.mount", "/srv", false),
            vec![format!(
                "Enabled in the image as var-srv.mount, because /srv is a link there. {nofail}"
            )],
        ),
        (
            with_drop_in(srv(), "srv.mount", "[Mount]\nOptions=ro\n"),
            on("srv.mount", "/srv", false),
            vec![s(
                "Enabled in the image as var-srv.mount, because /srv is a link there. Its \
                 drop-ins keep the old name and do not apply, so copy their settings, except \
                 Where=, into a drop-in for the new one.",
            )],
        ),
        (
            srv_also(),
            on("srv.mount", "/srv", true),
            vec![
                s(
                    "Not enabled in the image: it is copied as var-srv.mount, because /srv is a \
                   link there, and its Also= setting enables other units too. To enable it:",
                ),
                also_enables("backup.timer"),
                s("RUN systemctl enable -- var-srv.mount"),
            ],
        ),
        (
            srv(),
            off("srv.mount", "/srv"),
            vec![s(
                "Copied as var-srv.mount, because /srv is a link there, and not enabled, as on \
                 the source host. Nothing is needed.",
            )],
        ),
        (
            with_file(
                srv(),
                "/etc/systemd/system/var-srv.mount",
                "[Mount]\nWhere=/var/srv\n",
                true,
            ),
            on("srv.mount", "/srv", true),
            vec![s(
                "This unit cannot mount in the image: /srv is a link there, so it would need \
                 the name var-srv.mount, which the source host gives another unit. To use this \
                 mount, move its settings, except Where=, into that unit.",
            )],
        ),
        (
            file("srv-x.mount", "[Mount]\nWhere=/srv/%H\n"),
            on("srv-x.mount", "/srv/%H", true),
            vec![format!(
                "{no_rename} Rename the unit and its Where= to the real path, then enable it."
            )],
        ),
        (
            file("srv.automount", "[Automount]\nWhere=/srv\n"),
            off("srv.automount", "/srv"),
            vec![format!(
                "{no_rename} Rename the mount unit and its automount unit together, with the \
                 real path in each Where=."
            )],
        ),
        (
            mount_file("boot.mount", "/boot"),
            on("boot.mount", "/boot", true),
            vec![s(
                "The image manages /boot itself, and the export carries a unit file for it. \
                 Exclude that file under Configuration Files.",
            )],
        ),
        (
            host("10"),
            on("boot.mount", "/boot/", true),
            vec![s("The image manages /boot itself. Nothing is needed.")],
        ),
        (
            mount_file("opt-data.mount", "/opt/data"),
            on("opt-data.mount", "/opt/data", false),
            vec![
                format!("{} {nofail} To use it:", needs_dir("/opt/data")),
                s("RUN mkdir -p -- /opt/data"),
                s("RUN systemctl enable -- opt-data.mount"),
            ],
        ),
        (
            data(),
            on("data.mount", "/data", true),
            vec![
                format!("{} To use it:", needs_dir("/data")),
                s(mkdir_data),
                s(enable_data),
            ],
        ),
        (
            mount_file("var-lib-data.mount", "/var/lib/data"),
            on("var-lib-data.mount", "/var/lib/data", true),
            vec![
                format!("{not_enabled} To enable it:"),
                s("RUN systemctl enable -- var-lib-data.mount"),
            ],
        ),
        (
            file("dev-vdb1.swap", "[Swap]\nWhat=/dev/vdb1\n"),
            on("dev-vdb1.swap", "", false),
            vec![
                format!("{not_enabled} {nofail_unit} To enable it:"),
                s("RUN systemctl enable -- dev-vdb1.swap"),
            ],
        ),
        (
            with_drop_in(data(), "data.mount", "[Install]\nAlso=data.automount\n"),
            on("data.mount", "/data", false),
            vec![
                format!("{} To use it:", needs_dir("/data")),
                also_enables("data.automount"),
                s(mkdir_data),
                s(enable_data),
            ],
        ),
        (
            with_file(
                host("10"),
                "/etc/systemd/system/data.mount",
                "[Mount]\n",
                false,
            ),
            on("data.mount", "/data", true),
            vec![s(
                "Not enabled in the image: its unit file, /etc/systemd/system/data.mount, is \
                 not in the export. Include it under Configuration Files.",
            )],
        ),
        (
            host("10"),
            on("data.mount", "/data", true),
            vec![s(
                "Not enabled in the image: its unit file, /etc/systemd/system/data.mount, is \
                 not in the export. Copy it from the source host, then enable it.",
            )],
        ),
        (
            data(),
            off("data.mount", "/data"),
            vec![s(
                "Copied but not enabled, as on the source host. Nothing is needed.",
            )],
        ),
        (
            host("10"),
            off("data.mount", "/data"),
            vec![s(
                "Not in the export, and not enabled on the source host. Nothing is needed.",
            )],
        ),
        (
            host("10"),
            masked("data.mount"),
            vec![
                s(
                    "Not masked in the image: inspectah leaves mount and swap units to you. To \
                   mask it:",
                ),
                s("RUN systemctl mask -- data.mount"),
            ],
        ),
        (
            data(),
            masked("data.mount"),
            vec![s(
                "Not masked in the image: the export carries its file, and a mask cannot \
                 replace a file. Exclude that file under Configuration Files.",
            )],
        ),
        (
            host("10"),
            masked("var.mount"),
            vec![s(
                "Not masked in the image: the image needs its own mount at /var. Nothing is \
                 needed.",
            )],
        ),
        (
            mount_file("var.mount", "/var"),
            masked("var.mount"),
            vec![s(
                "The image manages /var itself, and the export carries a unit file for it. \
                 Exclude that file under Configuration Files.",
            )],
        ),
        (
            host("10"),
            on("tmp.mount", "/tmp", true),
            vec![s("The image manages /tmp itself. Nothing is needed.")],
        ),
        (
            host("10"),
            masked("tmp.mount"),
            vec![s(
                "Not masked in the image: /tmp would be read-only. Nothing is needed.",
            )],
        ),
        (
            mount_file("tmp.mount", "/tmp"),
            on("tmp.mount", "/tmp", true),
            vec![s(
                "The image mounts /tmp from this file instead of its own unit. Exclude the \
                 file unless you need its settings.",
            )],
        ),
    ];

    let mut seen = [false; VARIANTS];
    // Its stager states are `a_withheld_rename_names_the_other_file`'s.
    seen[17] = true;
    for (n, (snap, of, expected)) in cases.iter().enumerate() {
        let staged = staged_writes(snap);
        let (note, comment) = match of {
            Of::Link(link, left_out) => {
                let left_out: Vec<String> = left_out.iter().map(|p| s(p)).collect();
                let lines = if left_out.is_empty() {
                    manual_link_lines(snap, &staged, link)
                } else {
                    Vec::new()
                };
                (link_note(snap, &staged, link, &left_out), lines)
            }
            Of::Install(reason, left_out) => {
                let record = UndeterminedInstall {
                    unit: name("app.service"),
                    reason: *reason,
                    install_files: Vec::new(),
                    aggregate: None,
                };
                let left_out: Vec<String> = left_out.iter().map(|p| s(p)).collect();
                (install_note(snap, &record, &left_out), Vec::new())
            }
            Of::Mount(finding) => {
                let note = mount_note(snap, &staged, finding);
                assert_eq!(
                    matches!(note.reason, FindingReason::MountEnabledRenamed { .. }),
                    renamed_enable(finding, &staged).is_some(),
                    "case {n}: the row says enabled exactly when the plan enables it"
                );
                (note, mount_advisory_lines(snap, &staged, finding))
            }
        };
        seen[variant(&note.reason)] = true;
        assert_eq!(page_text(&note), *expected, "case {n}");
        assert_eq!(
            sentence(&note.reason).ends_with(':'),
            !note.commands.is_empty(),
            "case {n}: a colon introduces commands, and only then"
        );
        let printed = containerfile_commands(&comment);
        if matches!(of, Of::Mount(_)) {
            assert_eq!(
                printed, note.commands,
                "case {n}: the page and the Containerfile"
            );
        } else if let Some(printed) = printed.last() {
            let shown = note.commands.last().map(String::as_str);
            assert_eq!(
                Some(*printed),
                shown,
                "case {n}: the page and the Containerfile"
            );
        }
    }
    for (index, seen) in seen.iter().enumerate() {
        assert!(seen, "no case for variant {index}");
    }
}

/// Where a mount point is, for what the image needs before a unit there can
/// be enabled.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// The image has its own unit for it.
    Managed,
    /// systemd makes the directory at boot.
    MadeAtBoot,
    /// In the read-only image.
    InImage,
    /// In the read-only image, by a path with a specifier.
    InImageBySpecifier,
    /// Under `/srv`, a link in the image.
    ThroughLink,
}

/// Every state, kind and class of mount point, with the unit's file in the
/// export and without it: the page and the Containerfile's comment offer
/// the same commands, and these.
#[test]
fn the_page_and_the_containerfile_offer_the_same_commands() {
    use Place::{InImage, InImageBySpecifier, MadeAtBoot, Managed, ThroughLink};
    let places = [
        ("-", "/", Managed),
        ("boot", "/boot", Managed),
        ("boot-efi", "/boot/efi", Managed),
        ("sysroot", "/sysroot", Managed),
        ("var", "/var", Managed),
        ("var", "/var/", Managed),
        ("boot-data", "/boot/data", MadeAtBoot),
        ("tmp", "/tmp", MadeAtBoot),
        ("var-lib-data", "/var/lib/data", MadeAtBoot),
        ("etc-app", "/etc/app", MadeAtBoot),
        ("run-app", "/run/app", MadeAtBoot),
        ("tmp-app", "/tmp/app", MadeAtBoot),
        ("dev-app", "/dev/app", MadeAtBoot),
        ("proc-app", "/proc/app", MadeAtBoot),
        ("sys-app", "/sys/app", MadeAtBoot),
        ("data", "/data", InImage),
        ("variable", "/variable", InImage),
        ("usr-share-data", "/usr/share/data", InImage),
        ("opt-data", "/opt/data", InImage),
        ("data-host", "/data/%H", InImageBySpecifier),
        ("srv", "/srv", ThroughLink),
    ];
    let states = [None, Some(UnitState::Enabled), Some(UnitState::Masked)];
    let yes_no = [true, false];
    let mut offered = 0;
    for (stem, path, place) in places {
        for kind in ["mount", "automount"] {
            for state in states {
                for (in_export, also) in yes_no
                    .into_iter()
                    .flat_map(|in_export| yes_no.map(|also| (in_export, also)))
                {
                    let unit = format!("{stem}.{kind}");
                    let section = if kind == "mount" {
                        "Mount"
                    } else {
                        "Automount"
                    };
                    let install = if also {
                        "[Install]\nAlso=b.timer\n"
                    } else {
                        ""
                    };
                    let text = format!("[{section}]\nWhere={path}\n{install}");
                    let snap = with_file(host("10"), &format!("{DIR}/{unit}"), &text, in_export);
                    let masked = state == Some(UnitState::Masked);
                    // A mask with no unit file has no mount point.
                    let finding = mount(&unit, state, if masked { "" } else { path }, false);

                    let enable = format!("RUN systemctl enable -- {unit}");
                    let mkdir = format!("RUN mkdir -p -- {path}");
                    let expected = match (state, place, in_export) {
                        (_, Managed, _) | (None, _, _) => vec![],
                        _ if unit == "tmp.mount" => vec![],
                        (Some(UnitState::Masked), _, false) => {
                            vec![format!("RUN systemctl mask -- {unit}")]
                        }
                        (Some(UnitState::Masked), _, true) | (_, _, false) => vec![],
                        (_, MadeAtBoot | InImageBySpecifier, true) => vec![enable],
                        (_, InImage, true) => vec![mkdir, enable],
                        (_, ThroughLink, true) if also && kind == "mount" => {
                            vec!["RUN systemctl enable -- var-srv.mount".to_owned()]
                        }
                        (_, ThroughLink, true) => vec![],
                    };
                    let case = format!("{unit} at {path}, {state:?}, in export {in_export}");
                    let staged = staged_writes(&snap);
                    let note = mount_note(&snap, &staged, &finding);
                    let comment = mount_advisory_lines(&snap, &staged, &finding);
                    assert_eq!(note.commands, expected, "{case}: the page");
                    assert_eq!(
                        containerfile_commands(&comment),
                        expected,
                        "{case}: the Containerfile"
                    );
                    assert_eq!(
                        sentence(&note.reason).ends_with(':'),
                        !expected.is_empty(),
                        "{case}"
                    );
                    offered += expected.len();
                }
            }
        }
    }
    assert!(offered > 0);
}

/// A link whose unit's own file the export leaves out: the Containerfile's
/// comment names the file and gives no command, whatever the relation. A
/// packaged unit's file is never in the export, and its link keeps the
/// command.
#[test]
fn the_comment_on_a_link_without_its_units_file_gives_no_command() {
    use LinkRelation::{Alias, Requires, Upholds, Wants};
    let path = format!("{DIR}/app.service");
    let left_out = with_file(host("10"), &path, "[Service]\n", false);
    let in_export = with_file(host("10"), &path, "[Service]\n", true);
    let packaged = host("10");
    let missing = format!(
        "#   The unit's file, {path}, is not in the export, and this link does not work without \
         it."
    );
    for (relation, parent) in [
        (Wants, "multi-user.target"),
        (Requires, "multi-user.target"),
        (Upholds, "multi-user.target"),
        (Alias, "web.service"),
    ] {
        let link = link(
            relation,
            parent,
            "app.service",
            ManualLinkCause::NotInInstall,
        );
        let lines = |snap| manual_link_lines(snap, &staged_writes(snap), &link);
        assert_eq!(
            lines(&left_out)[1..],
            *std::slice::from_ref(&missing),
            "{relation:?}"
        );
        assert_eq!(
            lines(&left_out)[0],
            lines(&packaged)[0],
            "{relation:?}: the fact stays"
        );
        assert_eq!(lines(&in_export), lines(&packaged), "{relation:?}");
        assert!(!lines(&packaged).contains(&missing), "{relation:?}");
    }
}

/// A finding more than one host recorded warns once, before any `Also=`
/// warning, that the file in the export may be another host's. One host's
/// finding, and one with no file in the export, have no other copy.
#[test]
fn a_merged_mount_finding_warns_about_the_copy_in_the_export() {
    const MERGED: &str = "Note: this describes one host's copy of the unit. The copy in the \
         export may be another host's.";
    let warnings = |unit: &str, at: &str, install: &str, in_export, hosts| {
        let text = format!("[Mount]\nWhere={at}\n{install}");
        let snap = with_file(host("10"), &format!("{DIR}/{unit}"), &text, in_export);
        let mut finding = mount(unit, Some(UnitState::Enabled), at, false);
        finding.aggregate = Some(AggregatePrevalence {
            count: hosts,
            total: 2,
            ..Default::default()
        });
        mount_note(&snap, &staged_writes(&snap), &finding)
            .warnings
            .iter()
            .map(catalog::sentence)
            .collect::<Vec<_>>()
    };
    assert_eq!(warnings("data.mount", "/data", "", true, 2), [MERGED]);
    assert_eq!(warnings("srv.mount", "/srv", "", true, 2), [MERGED]);
    assert_eq!(warnings("boot.mount", "/boot", "", true, 2), [MERGED]);
    let both = warnings("data.mount", "/data", "[Install]\nAlso=b.timer\n", true, 2);
    assert_eq!(both.len(), 2, "{both:?}");
    assert_eq!(both[0], MERGED);
    assert!(both[1].contains("b.timer"), "{both:?}");
    assert!(warnings("data.mount", "/data", "", true, 1).is_empty());
    assert!(warnings("data.mount", "/data", "", false, 2).is_empty());
}

/// Two copies of a unit file that differ, or a file under the path the
/// renamed one needs: the note names what is in the way, and gives no
/// command.
#[test]
fn a_withheld_rename_names_the_other_file() {
    let srv = "/etc/systemd/system/srv.mount";
    let snap = with_file(
        with_file(host("10"), srv, "[Mount]\nWhere=/srv\n", true),
        srv,
        "[Mount]\nWhere=/srv\nOptions=ro\n",
        true,
    );
    let note = mount_note(
        &snap,
        &staged_writes(&snap),
        &mount("srv.mount", Some(UnitState::Enabled), "/srv", true),
    );
    assert_eq!(
        page_text(&note),
        [
            "Not in the image: this unit needs the name var-srv.mount there, and the included \
             copies of its file differ. Keep one of them under Configuration Files."
        ]
    );

    let inside = "/etc/systemd/system/var-srv.mount/keep.conf";
    let snap = with_file(
        with_file(host("10"), srv, "[Mount]\nWhere=/srv\n", true),
        inside,
        "keep\n",
        true,
    );
    let note = mount_note(
        &snap,
        &staged_writes(&snap),
        &mount("srv.mount", Some(UnitState::Enabled), "/srv", true),
    );
    assert_eq!(
        page_text(&note),
        [format!(
            "Not in the image: this unit needs the name var-srv.mount there, and {inside} is in \
             the way of that file. Exclude one of the two under Configuration Files."
        )]
    );
}

/// A host's own unit name or path is one operand in each command.
#[test]
fn a_hostile_name_is_one_operand_in_each_command() {
    use LinkRelation::{Alias, Wants};
    let snap = host("10");
    let staged = staged_writes(&snap);
    let commands = |relation, parent, unit, cause| {
        link_note(&snap, &staged, &link(relation, parent, unit, cause), &[]).commands
    };
    for (unit, word) in [
        ("app@one.service", "app@one.service"),
        (r"lab\x2dapp.service", r"'lab\x2dapp.service'"),
        ("-app.service", "-app.service"),
    ] {
        assert_eq!(
            commands(Wants, "a.target", unit, ManualLinkCause::NotInInstall),
            [format!("RUN systemctl add-wants -- a.target {word}")]
        );
        assert_eq!(
            commands(Alias, "web.service", unit, ManualLinkCause::NotInInstall),
            [format!(
                "RUN ln -s -- {word} /etc/systemd/system/web.service"
            )]
        );
    }
    let path = r"'/etc/systemd/system/a.target.wants/lab\x2dapp.service'";
    assert_eq!(
        commands(
            Wants,
            "a.target",
            r"lab\x2dapp.service",
            ManualLinkCause::VendorInstallOnly
        ),
        [format!("RUN if test -L {path}; then rm -- {path}; fi")]
    );
    let unit = r"opt-my\x20data.mount";
    let snap = with_file(
        host("10"),
        &format!("{DIR}/{unit}"),
        "[Mount]\nWhere=/opt/my data\n",
        true,
    );
    let note = mount_note(
        &snap,
        &staged_writes(&snap),
        &mount(unit, Some(UnitState::Enabled), "/opt/my data", true),
    );
    assert_eq!(
        note.commands,
        [
            "RUN mkdir -p -- '/opt/my data'".to_owned(),
            format!("RUN systemctl enable -- '{unit}'"),
        ]
    );
}
