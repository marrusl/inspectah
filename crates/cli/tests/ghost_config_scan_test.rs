//! `%ghost` config files, end to end through the scan path.
//!
//! Every host is built with [`SysctlHost`], whose `ghost` rows answer the
//! config inspector's file-flags query the way `rpm -qa --queryformat
//! '[%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES:shescape}\n]'` prints them, and run
//! through the real inspectors. Each case checks the snapshot, then both
//! export paths: the scan's own export (`render_all`) and a refine
//! session's export of the scan tarball.

use std::path::Path;

use crate::sysctl_hosts::{SysctlHost, export_session, render_export, scan, session};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind};
use inspectah_pipeline::staging::StagingDir;

/// An SSSD configuration with an AD bind password, as an admin writes it.
const SSSD_CONF: &str = "\
[sssd]
domains = example.com
services = nss, pam

[domain/example.com]
id_provider = ldap
ldap_default_bind_dn = cn=binder,dc=example,dc=com
ldap_default_authtok_type = password
ldap_default_authtok = BindPass123
";

/// The bind password in [`SSSD_CONF`].
const BIND_PASSWORD: &str = "BindPass123";

/// The config entry at `path`, if the scan collected one.
fn entry<'a>(snap: &'a InspectionSnapshot, path: &str) -> Option<&'a ConfigFileEntry> {
    snap.config
        .as_ref()
        .expect("the config section is present")
        .files
        .iter()
        .find(|f| f.path == path)
}

/// The withheld machine-state row at `path`.
fn withheld<'a>(
    snap: &'a InspectionSnapshot,
    path: &str,
) -> Option<&'a inspectah_core::types::machine_state::WithheldConfigEntry> {
    snap.config
        .as_ref()
        .expect("the config section is present")
        .withheld
        .iter()
        .find(|w| w.path == path)
}

fn containerfile(tree: &Path) -> String {
    std::fs::read_to_string(tree.join("Containerfile")).expect("the export has a Containerfile")
}

/// The two export trees of `snap`: the scan's, then refine's.
fn both_exports(snap: &InspectionSnapshot) -> [(&'static str, StagingDir); 2] {
    [
        ("scan export", render_export(snap)),
        ("refine export", export_session(&session(snap))),
    ]
}

/// A host joined to a directory: SSSD's `%ghost` config, an unowned
/// `conf.d` snippet, and the `%ghost` machine-id `systemd` lists.
fn sssd_host() -> SysctlHost {
    SysctlHost::new()
        .ghost("sssd-common", "cng", "/etc/sssd/sssd.conf")
        .file("/etc/sssd/sssd.conf", SSSD_CONF)
        .file(
            "/etc/sssd/conf.d/10-site.conf",
            "[pam]\noffline_credentials_expiration = 2\n",
        )
        .ghost("systemd", "cng", "/etc/machine-id")
        .file("/etc/machine-id", "0123456789abcdef0123456789abcdef\n")
}

/// `sssd.conf` is a `%ghost` `%config` file of `sssd-common`, so rpm
/// never verified it; the scan collects it as a modified owned config,
/// redacted, and both exports copy it. Its mode is the host's, carried
/// by the staged tree like every config file's, never a fixed `chmod`.
/// The `%ghost` machine-id is never collected.
#[test]
fn a_ghost_sssd_conf_is_carried_with_its_mode_on_both_export_paths() {
    let snap = scan(sssd_host());

    let sssd = entry(&snap, "/etc/sssd/sssd.conf").expect("the ghost sssd.conf is collected");
    assert_eq!(sssd.kind, ConfigFileKind::RpmOwnedModified);
    assert_eq!(sssd.package.as_deref(), Some("sssd-common"));
    assert_eq!(sssd.rpm_va_flags, None);
    assert!(sssd.disposition.is_included());
    assert!(
        !sssd.content.contains(BIND_PASSWORD),
        "the bind password is redacted: {}",
        sssd.content
    );
    assert!(
        sssd.content
            .contains("ldap_default_authtok_type = password")
    );
    assert!(
        entry(&snap, "/etc/machine-id").is_none(),
        "the ghost machine-id is host identity and is not collected"
    );

    for (path, tree) in both_exports(&snap) {
        let staged = std::fs::read_to_string(tree.path().join("config/etc/sssd/sssd.conf"))
            .unwrap_or_else(|e| panic!("{path}: sssd.conf is staged: {e}"));
        assert!(staged.contains("id_provider = ldap"), "{path}");
        assert!(!staged.contains(BIND_PASSWORD), "{path}");
        assert!(
            !tree.path().join("config/etc/machine-id").exists(),
            "{path}: no machine-id is staged"
        );

        let cf = containerfile(tree.path());
        assert!(
            cf.contains("COPY config/etc/ /etc/"),
            "{path}: the config tree is copied:\n{cf}"
        );
        assert!(
            !cf.lines()
                .any(|l| l.contains("chmod") && l.contains("/etc/sssd")),
            "{path}: no fixed SSSD mode:\n{cf}"
        );
    }
}

/// A package listing `/etc/sssd` itself as `%ghost` does not create the
/// directory. The RPM section records it in `rpm.ghost_paths` from its own
/// run of the file-flags query, beside the `%ghost` files; the config
/// branch still carries the ghost `sssd.conf` as before.
#[test]
fn a_ghost_directory_reaches_rpm_ghost_paths_and_config_still_carries_ghost_files() {
    let snap = scan(sssd_host().ghost("sssd-common", "g", "/etc/sssd"));

    let rpm = snap.rpm.as_ref().expect("the rpm section is present");
    assert!(
        rpm.ghost_paths.contains("/etc/sssd"),
        "{:?}",
        rpm.ghost_paths
    );
    assert!(rpm.ghost_paths.contains("/etc/sssd/sssd.conf"));
    assert!(rpm.ghost_paths.contains("/etc/machine-id"));
    assert!(
        entry(&snap, "/etc/sssd/sssd.conf").is_some(),
        "the ghost sssd.conf is still collected"
    );
    assert!(
        entry(&snap, "/etc/sssd").is_none(),
        "a ghost directory is not a config file"
    );
}

/// With `sssd.conf` excluded in refine, the export neither copies it nor
/// changes its mode.
#[test]
fn an_excluded_sssd_conf_gets_no_chmod() {
    use inspectah_refine::types::{ItemId, RefinementOp};

    let snap = scan(
        SysctlHost::new()
            .ghost("sssd-common", "cng", "/etc/sssd/sssd.conf")
            .file("/etc/sssd/sssd.conf", SSSD_CONF),
    );
    let mut refine = session(&snap);
    refine
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: "/etc/sssd/sssd.conf".into(),
            },
            include: false,
            acknowledged: false,
        })
        .expect("the exclude applies");
    let tree = export_session(&refine);
    assert!(!tree.path().join("config/etc/sssd/sssd.conf").exists());
    assert!(!containerfile(tree.path()).contains("chmod 0600 /etc/sssd"));
}

/// The line both exports render the measured `authselect.conf`
/// (`sssd`, `with-faillock`, `with-mkhomedir`) as.
const SELECT_LINE: &str = "RUN authselect select sssd with-faillock with-mkhomedir --force\n";

/// A file measured in a rhel-bootc base image after `authselect select
/// sssd with-faillock with-mkhomedir --force`, from
/// `testdata/fixtures/config/authselect/<release>/`.
fn measured(release: &str, name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/fixtures/config/authselect")
        .join(release)
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The releases measured, with the exit code `authselect check` gave
/// after a line was appended to `system-auth`, mode and owner kept:
/// authselect 1.2.6 exits 3 and names the file, 1.5.2 exits 0.
const RELEASES: [(&str, i32); 2] = [("rhel-9.8", 3), ("rhel-10.2", 0)];

/// [`sssd_host`] with authselect's `%ghost` files (flag `g`, measured on
/// RHEL 9.8 and 10.2) as `release` generated them, `system-auth` with the
/// appended line when `edited`, and `authselect check` and `authselect
/// test` answering with the measured output.
fn authselect_host(release: &str, edited: bool, check: (i32, &str, &str)) -> SysctlHost {
    let system_auth = if edited {
        "system-auth.edited"
    } else {
        "system-auth"
    };
    sssd_host()
        .ghost("authselect-libs", "g", "/etc/authselect/authselect.conf")
        .file(
            "/etc/authselect/authselect.conf",
            &measured(release, "authselect.conf"),
        )
        .ghost("authselect-libs", "g", "/etc/authselect/nsswitch.conf")
        .file(
            "/etc/authselect/nsswitch.conf",
            &measured(release, "nsswitch.conf"),
        )
        .ghost("authselect-libs", "g", "/etc/authselect/system-auth")
        .file(
            "/etc/authselect/system-auth",
            &measured(release, system_auth),
        )
        .command("authselect check", check.0, check.1, check.2)
        .command(
            "authselect test --system-auth sssd with-faillock with-mkhomedir",
            0,
            &measured(release, "test-system-auth.stdout"),
            "",
        )
        .command(
            "authselect test --nsswitch sssd with-faillock with-mkhomedir",
            0,
            &measured(release, "test-nsswitch.stdout"),
            "",
        )
}

/// What `authselect check` printed for a configuration as it wrote it.
const CHECK_VALID: (i32, &str, &str) = (0, "Current configuration is valid.\n", "");

/// authselect's selection is rendered as `authselect select` on both
/// export paths and never copied; the generated `nsswitch.conf` is not
/// collected; a hand-edited generated file is an advisory that neither
/// export copies. On RHEL 9 `authselect check` names the edit; on RHEL 10
/// it calls the edited configuration valid, and the comparison with
/// `authselect test` finds it.
#[test]
fn authselect_files_render_as_authselect_select_on_both_export_paths() {
    for (release, content_edit_exit) in RELEASES {
        let check_out = measured(release, "check-content-edit.stdout");
        let check_err = measured(release, "check-content-edit.stderr");
        let snap = scan(authselect_host(
            release,
            true,
            (content_edit_exit, &check_out, &check_err),
        ));

        let conf = entry(&snap, "/etc/authselect/authselect.conf")
            .unwrap_or_else(|| panic!("{release}: the selection is collected"));
        assert!(conf.disposition.is_included(), "{release}");
        assert_eq!(conf.package.as_deref(), Some("authselect-libs"));
        assert!(
            entry(&snap, "/etc/authselect/nsswitch.conf").is_none(),
            "{release}: authselect select writes nsswitch.conf again; it is not collected"
        );
        let edited = entry(&snap, "/etc/authselect/system-auth")
            .unwrap_or_else(|| panic!("{release}: the hand-edited generated file is named"));
        assert!(
            edited.disposition.is_advisory(),
            "{release}: {:?}",
            edited.disposition
        );
        assert!(!edited.disposition.is_included());
        assert!(edited.content.contains("# hand edit"), "{release}");
        assert!(
            !snap
                .warnings
                .iter()
                .any(|w| w.message.contains("authselect")),
            "{release}: {:?}",
            snap.warnings
        );

        for (path, tree) in both_exports(&snap) {
            for staged in ["authselect.conf", "nsswitch.conf", "system-auth"] {
                assert!(
                    !tree
                        .path()
                        .join("config/etc/authselect")
                        .join(staged)
                        .exists(),
                    "{release} {path}: {staged} is not copied"
                );
            }
            let cf = containerfile(tree.path());
            let copy = cf
                .find("COPY config/etc/ /etc/")
                .unwrap_or_else(|| panic!("{release} {path}: the config tree is copied:\n{cf}"));
            let select = cf
                .find(SELECT_LINE)
                .unwrap_or_else(|| panic!("{release} {path}: the profile is selected:\n{cf}"));
            assert!(
                copy < select,
                "{release} {path}: select runs after the COPY"
            );
            assert_eq!(
                cf.matches("authselect select").count(),
                2,
                "{release} {path}: one line and its comment"
            );
            assert_eq!(
                account_lookup_commands(&cf),
                [SELECT_LINE.trim_end()],
                "{release} {path}: the base's own profile needs no edit and no check"
            );
        }
    }
}

/// Generated files as authselect wrote them add nothing on either
/// release; excluding the selection in refine removes the line.
#[test]
fn a_clean_authselect_configuration_adds_no_advisory_and_exclusion_drops_the_line() {
    use inspectah_refine::types::{ItemId, RefinementOp};

    for (release, _) in RELEASES {
        let snap = scan(authselect_host(release, false, CHECK_VALID));
        assert!(
            entry(&snap, "/etc/authselect/system-auth").is_none(),
            "{release}"
        );
        assert!(
            !snap
                .warnings
                .iter()
                .any(|w| w.message.contains("authselect")),
            "{release}: {:?}",
            snap.warnings
        );

        let mut refine = session(&snap);
        refine
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config {
                    path: "/etc/authselect/authselect.conf".into(),
                },
                include: false,
                acknowledged: false,
            })
            .expect("the exclude applies");
        let tree = export_session(&refine);
        assert!(!containerfile(tree.path()).contains("authselect select"));
    }
}

/// The snapshot copy an export carries beside its build context.
const SNAPSHOT_FILE: &str = "inspection-snapshot.json";

/// A line only the host's `switchable-auth` holds.
const SWITCHABLE_AUTH_MARKER: &str = "# host switchable-auth marker";

/// RHEL 10.2's layout, measured 2026-11-27: `/etc/pam.d/switchable-auth`
/// is an unowned link to `/etc/authselect/switchable-auth`, which no
/// package owns either. `authselect select` writes the link again, and
/// the target is the `authselect_switchable` machine-state member, so
/// the link is not collected and its target's content is staged under
/// no path. An admin's own PAM file, and an admin's link into a custom
/// profile, which `select` does not recreate, are still carried.
#[test]
fn the_switchable_auth_link_is_not_collected_and_admin_pam_files_are() {
    let snap = scan(
        authselect_host("rhel-10.2", false, CHECK_VALID)
            .file(
                "/etc/authselect/switchable-auth",
                &format!("{SWITCHABLE_AUTH_MARKER}\nauth required pam_env.so\n"),
            )
            .link(
                "/etc/pam.d/switchable-auth",
                "/etc/authselect/switchable-auth",
            )
            .file("/etc/pam.d/corp-app", "auth required pam_unix.so\n")
            .file(
                "/etc/authselect/custom/corp/corp-vpn",
                "auth required pam_sss.so\n",
            )
            .link(
                "/etc/pam.d/corp-vpn",
                "/etc/authselect/custom/corp/corp-vpn",
            ),
    );

    assert_not_carried(&snap, "/etc/pam.d/switchable-auth");
    let member = entry(&snap, "/etc/authselect/switchable-auth")
        .expect("the target is recorded as its machine-state member");
    assert!(member.disposition.is_machine_state());
    assert!(!member.disposition.is_included());
    for path in ["/etc/pam.d/corp-app", "/etc/pam.d/corp-vpn"] {
        let admin = entry(&snap, path).unwrap_or_else(|| panic!("{path} is collected"));
        assert!(admin.disposition.is_included(), "{path}");
    }

    for (export, tree) in both_exports(&snap) {
        for staged in ["corp-app", "corp-vpn"] {
            assert!(
                tree.path().join("config/etc/pam.d").join(staged).exists(),
                "{export}: {staged} is staged"
            );
        }
    }
    // The snapshot, and the copy each export carries, hold the member's
    // content, excluded by default; no other export file does.
    for (where_, text) in everywhere(&snap)
        .into_iter()
        .skip(1)
        .filter(|(where_, _)| !where_.ends_with(SNAPSHOT_FILE))
    {
        assert!(!text.contains(SWITCHABLE_AUTH_MARKER), "{where_}");
    }
}

/// With no `authselect` command to answer, nothing is known about the
/// generated files. That is a scan warning naming why, never a clean
/// result, and no file is made an advisory on a guess.
#[test]
fn an_authselect_that_cannot_answer_is_a_warning_not_a_clean_result() {
    let host = sssd_host()
        .ghost("authselect-libs", "g", "/etc/authselect/authselect.conf")
        .file(
            "/etc/authselect/authselect.conf",
            &measured("rhel-9.8", "authselect.conf"),
        )
        .ghost("authselect-libs", "g", "/etc/authselect/system-auth")
        .file(
            "/etc/authselect/system-auth",
            &measured("rhel-9.8", "system-auth.edited"),
        );
    let snap = scan(host);

    assert!(entry(&snap, "/etc/authselect/system-auth").is_none());
    let warning = snap
        .warnings
        .iter()
        .find(|w| w.message.contains("could not all be checked"))
        .unwrap_or_else(|| {
            panic!(
                "a warning says the files were not checked: {:?}",
                snap.warnings
            )
        });
    assert!(
        warning.message.contains("authselect check exited 127"),
        "{}",
        warning.message
    );
    assert!(
        warning
            .message
            .contains("authselect test --system-auth exited 127"),
        "{}",
        warning.message
    );
}

/// An admin's `/etc/default/grub`, edited as driftify edits it.
const DEFAULT_GRUB: &str = "GRUB_TIMEOUT=5\n\
     GRUB_CMDLINE_LINUX=\"rd.lvm.lv=rhel/root rhgb quiet transparent_hugepage=never audit=1\"\n";

/// `/etc/default/grub` is a `%ghost` `%config` file of grub2-tools
/// (`cng`, measured on Fedora 44, RHEL 9.8 and 10.2). Its
/// `GRUB_CMDLINE_LINUX` sets two arguments the running kernel
/// ([`SysctlHost`]'s `/proc/cmdline`) lacks, so the scan collects it with
/// its content as an advisory that points to kargs.d in fixed text,
/// naming nothing from the file; neither export copies it.
#[test]
fn a_ghost_default_grub_with_arguments_not_running_is_an_advisory_and_never_copied() {
    let snap = scan(
        sssd_host()
            .ghost("grub2-tools", "cng", "/etc/default/grub")
            .file("/etc/default/grub", DEFAULT_GRUB),
    );

    let grub = entry(&snap, "/etc/default/grub").expect("the ghost grub defaults are collected");
    assert!(
        grub.content.contains("audit=1"),
        "the content stays visible"
    );
    match &grub.disposition {
        inspectah_core::types::Disposition::Informational {
            advisory: Some(inspectah_core::types::ReportAdvisory { rationale, .. }),
        } => {
            assert!(
                rationale.contains("kargs.d/*.toml file by hand"),
                "{rationale}"
            );
            for parsed in ["transparent_hugepage", "never", "audit"] {
                assert!(!rationale.contains(parsed), "fixed text: {rationale}");
            }
        }
        other => panic!("expected an advisory, got {other:?}"),
    }

    for (path, tree) in both_exports(&snap) {
        assert!(
            !tree.path().join("config/etc/default/grub").exists(),
            "{path}: /etc/default/grub is never copied"
        );
        assert!(
            tree.path().join("config/etc/sssd/sssd.conf").exists(),
            "{path}"
        );
    }
}

/// A `/etc/default/grub` whose kernel arguments all run now tells the
/// user nothing: the running ones are carried in kargs.d. The scan keeps
/// no row for it, and neither export copies it.
#[test]
fn a_ghost_default_grub_matching_the_running_kernel_is_not_reported_or_copied() {
    let snap = scan(
        sssd_host()
            .file(
                "/proc/cmdline",
                "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro rd.lvm.lv=rhel/root rhgb \
                 quiet transparent_hugepage=never audit=1\n",
            )
            .ghost("grub2-tools", "cng", "/etc/default/grub")
            .file("/etc/default/grub", DEFAULT_GRUB),
    );

    assert!(
        entry(&snap, "/etc/default/grub").is_none(),
        "no advisory and no row for a file that matches the running kernel"
    );
    for (path, tree) in both_exports(&snap) {
        assert!(
            !tree.path().join("config/etc/default/grub").exists(),
            "{path}: /etc/default/grub is never copied"
        );
        assert!(
            tree.path().join("config/etc/sssd/sssd.conf").exists(),
            "{path}"
        );
    }
}

/// The secret in [`grub_secret_hosts`]' files.
const GRUB_SECRET: &str = "Sup3rS3cret";

/// Hosts whose `/etc/default/grub` holds [`GRUB_SECRET`] where a reader
/// could take it for part of an argument's name: in ANSI-C quoting, which
/// the shell decodes (`\x3d` is `=`) and the reader does not model, and
/// as `token:<secret>`, a value the credential redaction reads. Each says
/// whether the row's retained content may still hold the secret: the
/// content redaction does not decode ANSI-C quoting, a gap left to the
/// format-aware redaction work.
fn grub_secret_hosts() -> [(&'static str, bool, SysctlHost); 2] {
    let host = |grub: &str| {
        sssd_host()
            .ghost("grub2-tools", "cng", "/etc/default/grub")
            .file("/etc/default/grub", grub)
    };
    [
        (
            "ANSI-C quoting",
            true,
            host("GRUB_CMDLINE_LINUX=$'rd.iscsi.password\\x3dSup3rS3cret'\n"),
        ),
        (
            "a redacted value",
            false,
            host("GRUB_CMDLINE_LINUX=\"quiet token:Sup3rS3cret\"\n"),
        ),
    ]
}

/// Nothing read from `/etc/default/grub` reaches its advisory, so neither
/// file in [`grub_secret_hosts`] puts its secret, or `token:` and the
/// secret, in the finding, the audit report, the snapshot, refine's view
/// or either export, beyond the row's own retained content where that
/// host allows it.
#[test]
fn a_default_grub_secret_never_reaches_the_advisory_or_any_output() {
    use inspectah_web::adapter::build_web_view;

    for (label, content_keeps_secret, host) in grub_secret_hosts() {
        let snap = scan(host);
        let grub = entry(&snap, "/etc/default/grub").expect("the grub defaults are collected");
        let inspectah_core::types::Disposition::Informational {
            advisory: Some(inspectah_core::types::ReportAdvisory { rationale, .. }),
        } = &grub.disposition
        else {
            panic!("{label}: expected an advisory, got {:?}", grub.disposition);
        };
        let mut texts = everywhere(&snap);
        texts.push(("finding".into(), rationale.clone()));
        texts.push((
            "audit".into(),
            inspectah_pipeline::render::audit::render_audit(&snap, &Default::default()),
        ));
        texts.push((
            "refine view".into(),
            serde_json::to_string(&build_web_view(&session(&snap))).expect("the view serializes"),
        ));
        // The content as the snapshot and refine's view serialize it.
        let content = serde_json::to_string(&grub.content).expect("the content serializes");
        let content = &content[1..content.len() - 1];
        for secret in [GRUB_SECRET.to_string(), format!("token:{GRUB_SECRET}")] {
            for (place, text) in &texts {
                let text = if content_keeps_secret {
                    text.replace(content, "")
                } else {
                    text.clone()
                };
                assert!(!text.contains(&secret), "{label}: {secret} in {place}");
            }
        }
    }
}

/// Acceptance case `kernel_boot.grub_defaults` (spec § 6.6, § 12.3): the
/// field is gone, so two scanned hosts whose `/etc/default/grub` differ
/// merge it as a config row like any other path, through
/// `merge_snapshots` and `decide_fleet`: one row per variant at the path,
/// each holding its host's content and the scan's kargs.d advisory, and
/// the fleet's kernel section holds no copy of the file.
#[test]
fn a_fleet_merges_default_grub_as_a_config_row() {
    use inspectah_core::aggregate::merge_snapshots;
    const PATH: &str = "/etc/default/grub";
    let other = DEFAULT_GRUB.replace("audit=1", "audit=0");
    let hosts = [("grub-a", DEFAULT_GRUB), ("grub-b", other.as_str())]
        .into_iter()
        .map(|(label, grub)| {
            let mut snap = scan(
                sssd_host()
                    .ghost("grub2-tools", "cng", PATH)
                    .file(PATH, grub),
            );
            snap.meta
                .insert("hostname".into(), serde_json::json!(label));
            snap
        })
        .collect();
    let (merged, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    let fleet = inspectah_pipeline::defaults::decide_fleet(merged);
    let fleet = InspectionSnapshot::load(&fleet.to_validated_json().expect("the writer"))
        .expect("the loader");

    let rows: Vec<&ConfigFileEntry> = fleet
        .config
        .iter()
        .flat_map(|c| &c.files)
        .filter(|f| f.path == PATH)
        .collect();
    assert_eq!(rows.len(), 2, "one config row per variant: {rows:#?}");
    let mut contents: Vec<&str> = rows.iter().map(|r| r.content.as_str()).collect();
    contents.sort_unstable();
    let mut expected = [DEFAULT_GRUB, other.as_str()];
    expected.sort_unstable();
    assert_eq!(contents, expected);
    for row in &rows {
        assert!(
            matches!(
                &row.disposition,
                inspectah_core::types::Disposition::Informational {
                    advisory: Some(inspectah_core::types::ReportAdvisory { rationale, .. }),
                } if rationale.contains("kargs.d/*.toml file by hand")
            ),
            "{:?}",
            row.disposition
        );
        let hosts = &row.aggregate.as_ref().expect("a fleet row").hosts;
        assert_eq!(hosts.len(), 1, "{hosts:?}");
    }
    let kernel = serde_json::to_value(&fleet.kernel_boot).expect("the kernel section serializes");
    assert!(
        !kernel.to_string().contains("GRUB_TIMEOUT"),
        "no copy of the file outside its config row: {kernel}"
    );
}

/// The config inspector as it runs on an OSTree or bootc host: the same
/// collector, given a bootc source system, so it takes its OSTree branch
/// and records rows by relative path (`etc/default/grub`). `collect()`
/// runs the config inspector on package-based hosts only, so this is how
/// a scan reaches that branch.
struct OstreeConfig;

impl inspectah_core::traits::inspector::Inspector for OstreeConfig {
    fn id(&self) -> inspectah_core::types::completeness::InspectorId {
        inspectah_core::types::completeness::InspectorId::Config
    }

    fn applicable_to(&self) -> &[inspectah_core::types::completeness::SourceSystemKind] {
        &[inspectah_core::types::completeness::SourceSystemKind::PackageBased]
    }

    fn inspect(
        &self,
        ctx: &inspectah_core::traits::inspector::InspectionContext<'_>,
        progress: &dyn inspectah_core::traits::progress::ProgressSink,
    ) -> Result<
        inspectah_core::traits::inspector::InspectorOutput,
        inspectah_core::traits::inspector::InspectorError,
    > {
        let source = inspectah_core::types::system::SourceSystem::Bootc {
            os_release: Default::default(),
            booted_image: "quay.io/example/rhel-bootc:9".into(),
            staged_image: None,
        };
        inspectah_collect::inspectors::config::ConfigInspector::new().inspect(
            &inspectah_core::traits::inspector::InspectionContext {
                source_system: &source,
                executor: ctx.executor,
                rpm_state: ctx.rpm_state,
                baseline_data: ctx.baseline_data,
                accounts: ctx.accounts,
                ownership: ctx.ownership,
            },
            progress,
        )
    }
}

/// A scan whose config rows come from the OSTree branch: `/usr/etc` holds
/// the image's `default/grub`, and `/etc` the host's edit of it.
fn ostree_scan(hostname: &str, grub: &str) -> InspectionSnapshot {
    use inspectah_collect::inspectors::kernelboot::KernelbootInspector;
    use inspectah_collect::inspectors::rpm::RpmInspector;

    crate::sysctl_hosts::reload(&crate::sysctl_hosts::scan_with(
        SysctlHost::new()
            .file("/etc/hostname", &format!("{hostname}\n"))
            .file("/usr/etc/default/grub", "GRUB_TIMEOUT=5\n")
            .file("/etc/default/grub", grub),
        vec![
            Box::new(RpmInspector::new()),
            Box::new(OstreeConfig),
            Box::new(KernelbootInspector::new()),
        ],
    ))
}

/// The OSTree branch's `/etc/default/grub` row is settled like the RPM
/// branch's: no row when kargs.d carries what it sets, the advisory when it
/// does not, and neither export nor a fleet merge of two such hosts copies
/// the file.
#[test]
fn an_ostree_default_grub_is_settled_and_never_copied() {
    let grub_rows = |snap: &InspectionSnapshot| -> Vec<ConfigFileEntry> {
        snap.config
            .as_ref()
            .expect("the config section is present")
            .files
            .iter()
            .filter(|f| f.path == "/etc/default/grub")
            .cloned()
            .collect()
    };
    let not_copied = |label: &str, tree: &StagingDir| {
        assert!(
            !tree.path().join("config/etc/default/grub").exists(),
            "{label}: /etc/default/grub is never copied"
        );
    };

    let matching = ostree_scan("ostree-a", "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"quiet\"\n");
    assert!(
        grub_rows(&matching).is_empty(),
        "no row for a file kargs.d carries: {:?}",
        grub_rows(&matching)
    );

    let edited = |hostname| {
        ostree_scan(
            hostname,
            "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"quiet audit=1\"\n",
        )
    };
    let hosts = [edited("ostree-a"), edited("ostree-b")];
    for snap in &hosts {
        let rows = grub_rows(snap);
        let [row] = rows.as_slice() else {
            panic!("one grub row, got {rows:?}");
        };
        assert_eq!(
            row.path, "/etc/default/grub",
            "the OSTree branch's spelling"
        );
        assert!(
            matches!(
                row.disposition,
                inspectah_core::types::Disposition::Informational { advisory: Some(_) }
            ),
            "{:?}",
            row.disposition
        );
        for (path, tree) in both_exports(snap) {
            not_copied(path, &tree);
        }
    }

    let (merged, _) = inspectah_core::aggregate::merge_snapshots(hosts.to_vec(), None, None)
        .expect("the two hosts merge");
    let merged = inspectah_pipeline::defaults::decide_fleet(merged);
    let merged = crate::sysctl_hosts::reload(&merged);
    let rows = grub_rows(&merged);
    assert!(!rows.is_empty(), "the merge keeps the advisory row");
    for row in &rows {
        assert!(
            !row.disposition.is_included(),
            "the merged row is not carried: {:?}",
            row.disposition
        );
    }
    not_copied("fleet export", &export_session(&session(&merged)));
}

/// `rpm -Va` reports a ghost file's mode change (`.M.......`, as rpm
/// printed it for a `chmod`ed ghost file on RHEL 9.8 and 10.2) and never
/// its content. The `rpm -Va` branch drops that row as metadata-only, and
/// the ghost branch still carries the file on both export paths.
#[test]
fn a_ghost_sssd_conf_with_a_mode_change_is_still_carried() {
    let snap = scan(sssd_host().rpm_va(".M.......", "/etc/sssd/sssd.conf"));

    let sssd = entry(&snap, "/etc/sssd/sssd.conf").expect("the ghost sssd.conf is collected");
    assert_eq!(sssd.kind, ConfigFileKind::RpmOwnedModified);
    assert_eq!(sssd.rpm_va_flags, None);
    assert!(sssd.disposition.is_included());
    for (path, tree) in both_exports(&snap) {
        let staged = std::fs::read_to_string(tree.path().join("config/etc/sssd/sssd.conf"))
            .unwrap_or_else(|e| panic!("{path}: sssd.conf is staged: {e}"));
        assert!(staged.contains("id_provider = ldap"), "{path}");
    }
}

/// An encrypted private key, the whole of a file, as `openssl pkcs8
/// -topk8` writes it. The body is not a real key.
const ENCRYPTED_KEY_FILE: &str = "\
-----BEGIN ENCRYPTED PRIVATE KEY-----
MIIFHDBOBgkqhkiG9w0BBQ0wQTApBgkqhkiG9w0BBQwwHAQIl2ghostkeymaterial
-----END ENCRYPTED PRIVATE KEY-----
";

/// A keytab's opening bytes: format version 2, then the start of an
/// entry. Valid UTF-8, so a text read succeeds and only the content
/// says what the file is.
const KEYTAB_CONTENT: &str = "\u{5}\u{2}\0\0\0\u{3c}\0\u{1}\0\u{b}EXAMPLE.COM";

/// A ghost file whose content is a private key and nothing else, or a
/// keytab, is a machine-state credential at any path. Neither path is on
/// the class's path list, so only the content can say so: neither reaches
/// the snapshot or either export.
///
/// The unowned walk does not enter a directory link
/// (`/etc/myapp/live -> .`), so the alias spelling is neither collected
/// nor a row of its own and carries no byte of either credential.
#[test]
fn ghost_files_holding_a_credential_by_content_are_never_collected() {
    let snap = scan(
        SysctlHost::new()
            .ghost("myapp", "g", "/etc/myapp/server.pem")
            .file("/etc/myapp/server.pem", ENCRYPTED_KEY_FILE)
            .ghost("myapp", "g", "/etc/myapp/service.kt")
            .file("/etc/myapp/service.kt", KEYTAB_CONTENT)
            .ghost("myapp", "cng", "/etc/myapp/app.conf")
            .file("/etc/myapp/app.conf", "listen = 8443\n")
            .link("/etc/myapp/live", "."),
    );

    assert!(entry(&snap, "/etc/myapp/app.conf").is_some(), "the control");
    for (path, member) in [
        ("/etc/myapp/server.pem", "private_key_file"),
        ("/etc/myapp/service.kt", "kerberos_keytab"),
    ] {
        assert!(entry(&snap, path).is_none(), "{path} is not collected");
        let row = withheld(&snap, path).unwrap_or_else(|| panic!("{path} is withheld"));
        assert_eq!(row.member.as_str(), member, "{path}");
    }
    for path in ["/etc/myapp/live/server.pem", "/etc/myapp/live/service.kt"] {
        assert!(entry(&snap, path).is_none(), "{path} is not collected");
        assert!(withheld(&snap, path).is_none(), "{path} is no row");
    }
    for (where_, text) in everywhere(&snap) {
        assert!(!text.contains("ghostkeymaterial"), "{where_}");
        assert!(!text.contains("EXAMPLE.COM"), "{where_}");
    }
    let json = serde_json::to_string(&snap).expect("the snapshot serializes");
    assert!(!json.contains("ghostkeymaterial"));
    assert!(!json.contains("EXAMPLE.COM"));

    for (path, tree) in both_exports(&snap) {
        assert!(
            tree.path().join("config/etc/myapp/app.conf").exists(),
            "{path}"
        );
        for staged in ["config/etc/myapp/server.pem", "config/etc/myapp/service.kt"] {
            assert!(!tree.path().join(staged).exists(), "{path}: {staged}");
        }
    }
}

/// A ghost configuration file with an encrypted private key inside it is
/// configuration, not a key file, so it is collected; the key block is
/// redacted in the snapshot and in both exports, and the settings around
/// it survive.
#[test]
fn an_encrypted_key_inside_a_ghost_config_is_redacted_on_both_export_paths() {
    let conf = format!("listen = 8443\n{ENCRYPTED_KEY_FILE}workers = 4\n");
    let snap = scan(
        SysctlHost::new()
            .ghost("myapp", "cng", "/etc/myapp/tls.conf")
            .file("/etc/myapp/tls.conf", &conf),
    );

    let tls = entry(&snap, "/etc/myapp/tls.conf").expect("the ghost config is collected");
    assert!(!tls.content.contains("ghostkeymaterial"), "{}", tls.content);
    assert!(
        tls.content.contains("REDACTED_PRIVATEKEY_"),
        "{}",
        tls.content
    );
    for (path, tree) in both_exports(&snap) {
        let staged = std::fs::read_to_string(tree.path().join("config/etc/myapp/tls.conf"))
            .unwrap_or_else(|e| panic!("{path}: tls.conf is staged: {e}"));
        assert!(!staged.contains("ghostkeymaterial"), "{path}: {staged}");
        assert!(staged.contains("listen = 8443\n"), "{path}");
        assert!(staged.contains("workers = 4\n"), "{path}");
    }
}

/// Four LDAP domains whose bind passwords hold what the generic
/// `password=` pattern mishandles: spaces, a tab, quotes, and a password
/// spelled like an NSS source.
const SSSD_AWKWARD_PASSWORDS: &str = "\
[sssd]
domains = a, b, c, d
services = nss, pam

[domain/a]
id_provider = ldap
ldap_default_authtok_type = password
ldap_default_authtok = Bind Secret Tail

[domain/b]
id_provider = ldap
ldap_default_authtok =\tTabbed\tWord

[domain/c]
id_provider = ldap
ldap_default_authtok = \"Quoted Phrase\"

[domain/d]
id_provider = ldap
ldap_default_authtok = files
";

/// Each SSSD bind password is redacted whole, from the collected ghost
/// file to both exports: no word of any of them survives, every line
/// keeps its key, and the file keeps its line count.
#[test]
fn sssd_bind_passwords_are_redacted_whole_on_both_export_paths() {
    let snap = scan(
        SysctlHost::new()
            .ghost("sssd-common", "cng", "/etc/sssd/sssd.conf")
            .file("/etc/sssd/sssd.conf", SSSD_AWKWARD_PASSWORDS),
    );
    let sssd = entry(&snap, "/etc/sssd/sssd.conf").expect("the ghost sssd.conf is collected");

    let mut texts = vec![("snapshot".to_string(), sssd.content.clone())];
    for (path, tree) in both_exports(&snap) {
        let staged = std::fs::read_to_string(tree.path().join("config/etc/sssd/sssd.conf"))
            .unwrap_or_else(|e| panic!("{path}: sssd.conf is staged: {e}"));
        texts.push((path.to_string(), staged));
    }
    for (where_, text) in texts {
        for word in [
            "Bind", "Secret", "Tail", "Tabbed", "Word", "Quoted", "Phrase",
        ] {
            assert!(!text.contains(word), "{where_}: {word} survived:\n{text}");
        }
        assert!(
            !text.contains("ldap_default_authtok = files"),
            "{where_}: the NSS-word password survived:\n{text}"
        );
        assert_eq!(
            text.lines()
                .filter(|l| l.starts_with("ldap_default_authtok ="))
                .count(),
            4,
            "{where_}:\n{text}"
        );
        assert!(
            text.contains("ldap_default_authtok_type = password\n"),
            "{where_}"
        );
        assert_eq!(
            text.lines().count(),
            SSSD_AWKWARD_PASSWORDS.lines().count(),
            "{where_}"
        );
    }
}

/// The files `authselect create-profile corp -b sssd --symlink-meta
/// --symlink-pam` links into the shipped profile, as listed on RHEL 9.8
/// (RHEL 10.2 adds `switchable-auth`).
const LINKED_PROFILE_FILES: [&str; 7] = [
    "README",
    "REQUIREMENTS",
    "fingerprint-auth",
    "password-auth",
    "postlogin",
    "smartcard-auth",
    "system-auth",
];

/// The files the same command copies into the custom profile.
const COPIED_PROFILE_FILES: [&str; 3] = ["dconf-db", "dconf-locks", "nsswitch.conf"];

/// A host that selected `custom/corp` with `with-faillock`, made as
/// above: links into `/usr/share/authselect/vendor/sssd/` and copied
/// files, each holding a line that names it.
fn custom_profile_host() -> SysctlHost {
    let mut host = sssd_host()
        .ghost("authselect-libs", "g", "/etc/authselect/authselect.conf")
        .file(
            "/etc/authselect/authselect.conf",
            "custom/corp\nwith-faillock\n",
        )
        .command(
            "authselect check",
            CHECK_VALID.0,
            CHECK_VALID.1,
            CHECK_VALID.2,
        );
    for name in LINKED_PROFILE_FILES {
        let shipped = format!("/usr/share/authselect/vendor/sssd/{name}");
        host = host
            .file(&shipped, &format!("# shipped {name}\n"))
            .link(&format!("/etc/authselect/custom/corp/{name}"), &shipped);
    }
    for name in COPIED_PROFILE_FILES {
        host = host.file(
            &format!("/etc/authselect/custom/corp/{name}"),
            &format!("# copied {name}\n"),
        );
    }
    host
}

/// A custom profile made with `--symlink-meta --symlink-pam` is carried
/// whole: each link into the shipped profiles is collected as a file
/// with what it resolves to, both exports stage every file of the
/// profile, and `authselect select custom/corp` runs after the COPY. A
/// build from such a context selected the profile and passed `authselect
/// check` in rhel-bootc 9.8 and 10.2.
#[test]
fn a_custom_profile_with_shipped_links_is_carried_whole_on_both_export_paths() {
    let snap = scan(custom_profile_host());

    for name in LINKED_PROFILE_FILES {
        let path = format!("/etc/authselect/custom/corp/{name}");
        let file = entry(&snap, &path).unwrap_or_else(|| panic!("{path} is collected"));
        assert!(
            file.disposition.is_included(),
            "{path}: {:?}",
            file.disposition
        );
        assert_eq!(file.content, format!("# shipped {name}\n"), "{path}");
    }
    for (path, tree) in both_exports(&snap) {
        for name in LINKED_PROFILE_FILES.iter().chain(&COPIED_PROFILE_FILES) {
            let staged = tree
                .path()
                .join("config/etc/authselect/custom/corp")
                .join(name);
            assert!(
                std::fs::symlink_metadata(&staged).is_ok_and(|m| m.is_file()),
                "{path}: {name} is staged as a file"
            );
        }
        let cf = containerfile(tree.path());
        let copy = cf
            .find("COPY config/etc/ /etc/")
            .unwrap_or_else(|| panic!("{path}: the config tree is copied:\n{cf}"));
        let select = cf
            .find("RUN authselect select custom/corp with-faillock --force\n")
            .unwrap_or_else(|| panic!("{path}: the custom profile is selected:\n{cf}"));
        assert!(copy < select, "{path}");
        assert!(!cf.contains("FIXME: authselect"), "{path}:\n{cf}");
    }
}

/// With a file of the custom profile left out of the export, here the
/// `README` excluded in refine, `authselect select` would fail the build
/// (README) or write an empty PAM stack (a template). The export names
/// the missing file in a FIXME and renders no select line.
#[test]
fn a_custom_profile_missing_a_file_is_a_fixme_not_a_select_line() {
    use inspectah_refine::types::{ItemId, RefinementOp};

    let snap = scan(custom_profile_host());
    let mut refine = session(&snap);
    refine
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: "/etc/authselect/custom/corp/README".into(),
            },
            include: false,
            acknowledged: false,
        })
        .expect("the exclude applies");
    let cf = containerfile(export_session(&refine).path());
    assert!(account_lookup_commands(&cf).is_empty(), "{cf}");
    let fixme = cf
        .lines()
        .find(|l| l.starts_with("# FIXME: authselect profile custom/corp not selected"))
        .unwrap_or_else(|| panic!("a FIXME names the profile:\n{cf}"));
    assert!(
        fixme.contains("/etc/authselect/custom/corp/README"),
        "{fixme}"
    );
    assert!(
        fixme.contains("authselect select custom/corp with-faillock --force"),
        "{fixme}"
    );
}

const CORP_NSSWITCH: &str = "/etc/authselect/custom/corp/nsswitch.conf";
const SELECT_CORP: &str = "RUN authselect select custom/corp with-faillock --force";
const SED_SYSTEMD: &str = "RUN sed -i -E '/^(passwd|group):/s/systemd/systemd altfiles/'";
const GETENT: &str = "RUN getent passwd bin && getent group bin \\";

/// A profile template as a package-mode host has it, and one that reads
/// `altfiles` when its feature is selected.
const TEMPLATE: &str = "passwd: files sss systemd   {exclude if \"with-custom-passwd\"}\n\
     group: files sss systemd   {exclude if \"with-custom-group\"}\n";
const TEMPLATE_WITH_FEATURE: &str = "passwd: files {if \"with-altfiles\":altfiles }sss systemd\n\
     group: files {if \"with-altfiles\":altfiles }sss systemd\n";

/// The Containerfile's commands that decide how accounts are found, in
/// order.
fn account_lookup_commands(containerfile: &str) -> Vec<&str> {
    containerfile
        .lines()
        .filter(|l| {
            ["RUN sed", "RUN authselect", "RUN getent"]
                .iter()
                .any(|start| l.starts_with(start))
        })
        .collect()
}

/// A custom profile whose `nsswitch.conf` lacks `altfiles` for the
/// selected features gets it before the select line, and the check follows
/// whether or not it did. The profile in the config tree is the host's.
#[test]
fn a_custom_profile_finds_the_accounts_of_the_base() {
    let sed = format!("{SED_SYSTEMD} {CORP_NSSWITCH}");
    let with_feature = "RUN authselect select custom/corp with-altfiles --force";
    for (template, features, want) in [
        (
            TEMPLATE,
            "with-faillock",
            vec![sed.as_str(), SELECT_CORP, GETENT],
        ),
        (
            TEMPLATE_WITH_FEATURE,
            "with-faillock",
            vec![sed.as_str(), SELECT_CORP, GETENT],
        ),
        (
            TEMPLATE_WITH_FEATURE,
            "with-altfiles",
            vec![with_feature, GETENT],
        ),
        (
            "passwd: files altfiles\ngroup: files altfiles\n",
            "with-faillock",
            vec![SELECT_CORP, GETENT],
        ),
    ] {
        let snap = scan(
            custom_profile_host()
                .file(
                    "/etc/authselect/authselect.conf",
                    &format!("custom/corp\n{features}\n"),
                )
                .file(CORP_NSSWITCH, template),
        );
        for (path, tree) in both_exports(&snap) {
            let cf = containerfile(tree.path());
            assert_eq!(account_lookup_commands(&cf), want, "{path}:\n{cf}");
            assert!(
                cf.contains(&format!("In config{CORP_NSSWITCH} (or, on RHEL 9, ")),
                "{path}: the message names the file:\n{cf}"
            );
            let staged = tree.path().join(format!("config{CORP_NSSWITCH}"));
            assert_eq!(std::fs::read_to_string(staged).unwrap(), template, "{path}");
        }
    }
}

/// `authselect create-profile --symlink-nsswitch` links the template into
/// the shipped profiles. The export carries the link as a file with what
/// the host's template holds, which the base's `altfiles` is not in, so it
/// is edited as a copied one is.
#[test]
fn a_linked_profile_template_is_a_file_in_the_export_and_is_edited() {
    let shipped = "/usr/share/authselect/vendor/sssd/nsswitch.conf";
    let mut host = sssd_host()
        .ghost("authselect-libs", "g", "/etc/authselect/authselect.conf")
        .file(
            "/etc/authselect/authselect.conf",
            "custom/corp\nwith-faillock\n",
        )
        .command(
            "authselect check",
            CHECK_VALID.0,
            CHECK_VALID.1,
            CHECK_VALID.2,
        )
        .file("/etc/authselect/custom/corp/README", "corp\n");
    host = host.file(shipped, TEMPLATE).link(CORP_NSSWITCH, shipped);
    for (path, tree) in both_exports(&scan(host)) {
        let staged = tree.path().join(format!("config{CORP_NSSWITCH}"));
        assert!(
            std::fs::symlink_metadata(&staged).is_ok_and(|m| m.is_file()),
            "{path}"
        );
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), TEMPLATE);
        let cf = containerfile(tree.path());
        assert_eq!(
            account_lookup_commands(&cf),
            [
                format!("{SED_SYSTEMD} {CORP_NSSWITCH}").as_str(),
                SELECT_CORP,
                GETENT
            ],
            "{path}:\n{cf}"
        );
    }
}

const NSSWITCH: &str = "/etc/nsswitch.conf";

/// A host that left authselect, with `content` as its `nsswitch.conf`.
fn plain_nsswitch_host(content: &str) -> SysctlHost {
    sssd_host()
        .ghost("authselect-libs", "g", NSSWITCH)
        .file(NSSWITCH, content)
}

/// A plain `nsswitch.conf` is edited after the `COPY` when it lacks the
/// source, and the check follows, edited or not. A missing line is not
/// added: the check stops the build. Nothing comes with an excluded row.
#[test]
fn a_plain_nsswitch_conf_finds_the_accounts_of_the_base() {
    use inspectah_refine::types::{ItemId, RefinementOp};

    let sed = format!("{SED_SYSTEMD} {NSSWITCH}");
    for (content, want) in [
        (
            "passwd: files systemd\ngroup: files systemd\n",
            vec![sed.as_str(), GETENT],
        ),
        (
            "passwd: files altfiles\ngroup: files altfiles\n",
            vec![GETENT],
        ),
        ("hosts: files dns\n", vec![GETENT]),
    ] {
        let snap = scan(plain_nsswitch_host(content));
        for (path, tree) in both_exports(&snap) {
            let cf = containerfile(tree.path());
            assert_eq!(account_lookup_commands(&cf), want, "{path}:\n{cf}");
            let copy = cf.find("COPY config/etc/ /etc/").expect("the COPY");
            let lookup = cf.find(want[0]).expect("the first command");
            assert!(copy < lookup, "{path}");
            let chown = cf.find("RUN chown").unwrap_or(cf.len());
            assert!(lookup < chown, "{path}");
            assert!(
                cf.contains("In config/etc/nsswitch.conf, give"),
                "{path}:\n{cf}"
            );
            let staged = tree.path().join("config/etc/nsswitch.conf");
            assert_eq!(std::fs::read_to_string(staged).unwrap(), content, "{path}");
        }

        let mut refine = session(&snap);
        refine
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config {
                    path: NSSWITCH.into(),
                },
                include: false,
                acknowledged: false,
            })
            .expect("the exclude applies");
        let cf = containerfile(export_session(&refine).path());
        assert!(account_lookup_commands(&cf).is_empty(), "{cf}");
    }
}

/// In a fleet, the version the operator chose decides the edit.
#[test]
fn a_fleet_edits_the_chosen_nsswitch_conf() {
    use inspectah_refine::types::{ContentHash, ItemId, RefinementOp};

    const LACKS: &str = "passwd: sss files\ngroup: sss files\n";
    const HAS: &str = "passwd: files altfiles\ngroup: files altfiles\n";
    let hosts = [("web-01", LACKS), ("web-02", LACKS), ("web-03", HAS)]
        .map(|(name, content)| {
            scan(plain_nsswitch_host(content).file("/etc/hostname", &format!("{name}\n")))
        })
        .to_vec();
    let (merged, _) =
        inspectah_core::aggregate::merge_snapshots(hosts, None, None).expect("the hosts merge");
    let fleet = crate::sysctl_hosts::reload(&inspectah_pipeline::defaults::decide_fleet(merged));
    let sed = "RUN sed -i -E '/^(passwd|group):/s/$/ altfiles/' /etc/nsswitch.conf";
    for (chosen, want) in [(LACKS, vec![sed, GETENT]), (HAS, vec![GETENT])] {
        let mut refine = session(&fleet);
        let item_id = ItemId::Config {
            path: NSSWITCH.into(),
        };
        for op in [
            RefinementOp::SelectVariant {
                item_id: item_id.clone(),
                target: ContentHash::from_content(chosen.as_bytes()),
                acknowledged: false,
            },
            RefinementOp::SetInclude {
                item_id,
                include: true,
                acknowledged: false,
            },
        ] {
            refine.apply(op).expect("the choice applies");
        }
        let cf = containerfile(export_session(&refine).path());
        assert_eq!(account_lookup_commands(&cf), want, "{chosen}:\n{cf}");
    }
}

/// `/etc/fstab` is a `%ghost` file of `setup` on RHEL 9.8 and 10.2, and
/// `redhat.repo` one of `subscription-manager`. Storage and the repos
/// section own them, so the ghost branch never copies either into the
/// image. `/etc/chrony.keys` (a ghost of `chrony` on RHEL 10.2) is key
/// material: a withheld machine-state row, its content nowhere.
#[test]
fn ghost_fstab_repo_and_key_files_are_never_copied_on_either_export_path() {
    const CHRONY_KEY: &str = "HEX:4D6F6E6B65795365637265744B6579";
    let snap = scan(
        sssd_host()
            .ghost("setup", "cmng", "/etc/fstab")
            .file(
                "/etc/fstab",
                "UUID=0a1b2c3d-0000-4000-8000-000000000001 / xfs defaults 0 0\n",
            )
            .ghost("subscription-manager", "g", "/etc/yum.repos.d/redhat.repo")
            .file(
                "/etc/yum.repos.d/redhat.repo",
                "[rhel-sub]\nname=Subscribed\nbaseurl=https://cdn.example.com/rhel\nenabled=0\n",
            )
            .ghost("chrony", "cg", "/etc/chrony.keys")
            .file("/etc/chrony.keys", &format!("1 SHA1 {CHRONY_KEY}\n")),
    );

    for path in [
        "/etc/fstab",
        "/etc/yum.repos.d/redhat.repo",
        "/etc/chrony.keys",
    ] {
        assert!(entry(&snap, path).is_none(), "{path} is not a config entry");
    }
    let json = serde_json::to_string(&snap).expect("the snapshot serializes");
    assert!(
        !json.contains(CHRONY_KEY),
        "the key is nowhere in the snapshot"
    );
    assert!(
        withheld(&snap, "/etc/chrony.keys").is_some(),
        "the key file is a withheld machine-state row"
    );

    for (path, tree) in both_exports(&snap) {
        for staged in [
            "config/etc/fstab",
            "config/etc/chrony.keys",
            "config/etc/yum.repos.d/redhat.repo",
        ] {
            assert!(!tree.path().join(staged).exists(), "{path}: {staged}");
        }
        assert!(
            tree.path().join("config/etc/sssd/sssd.conf").exists(),
            "{path}: the control"
        );
        let containerfile = containerfile(tree.path());
        assert!(!containerfile.contains("chrony.keys"), "{path}");
        assert!(!containerfile.contains(CHRONY_KEY), "{path}");
    }
}

/// `/etc/chrony.keys` content: an NTP authentication key that no
/// redaction pattern recognizes, so only admission keeps it out.
const CHRONY_KEY: &str = "HEX:4D6F6E6B65795365637265744B6579";
/// A shadow hash, an outside-`/etc` token and an Insights machine ID,
/// each unique to the case that plants it.
const SHADOW_HASH: &str = "$6$saltsalt$AncestorAliasHash";
const VAR_TOKEN: &str = "token-behind-an-ancestor-link";
const INSIGHTS_ID: &str = "insights-id-through-a-final-link";
const ROOT_SECRET: &str = "root-secret-through-a-final-link";

/// The snapshot as JSON, and every file of both export trees, so a test
/// can say a value is nowhere.
fn everywhere(snap: &InspectionSnapshot) -> Vec<(String, String)> {
    let mut texts = vec![(
        "snapshot".to_string(),
        serde_json::to_string(snap).expect("the snapshot serializes"),
    )];
    for (path, tree) in both_exports(snap) {
        let mut dirs = vec![tree.path().to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).expect("an export directory lists") {
                let entry = entry.expect("an export entry reads");
                let file = entry.path();
                if file.is_dir() {
                    dirs.push(file);
                } else if let Ok(text) = std::fs::read_to_string(&file) {
                    texts.push((format!("{path}: {}", file.display()), text));
                }
            }
        }
    }
    texts
}

/// Paths under `/etc` that name a file elsewhere through a directory
/// link are never read, whatever rule the file they lead to falls under:
/// a credential (`chrony.keys`), host identity (`machine-id`), another
/// section's file (`shadow`), and a file outside `/etc`. A credential or
/// identity file is a machine-state member under either name: the read
/// gate withholds it by its resolved path, and it is a withheld row under
/// the alias. Another section's file and one outside `/etc` are packaged
/// `%ghost` paths named by a scan warning. A final link to a member, a
/// modified packaged file re-pointed at the key file or an unowned link
/// to the Insights id, is a withheld row too, and a link leaving `/etc`
/// is a content-free advisory.
#[test]
fn a_path_through_a_linked_directory_or_to_a_withheld_file_is_never_read() {
    let snap = scan(
        sssd_host()
            .ghost("chrony", "cg", "/etc/chrony.keys")
            .file("/etc/chrony.keys", &format!("1 SHA1 {CHRONY_KEY}\n"))
            .rpm_owned("/etc/shadow", "setup")
            .file(
                "/etc/shadow",
                &format!("root:{SHADOW_HASH}:19000:0:99999:7:::\n"),
            )
            .file("/var/lib/app/token", &format!("{VAR_TOKEN}\n"))
            .link("/etc/app/state", "/etc")
            .link("/etc/app/data", "/var/lib/app")
            .ghost("app", "g", "/etc/app/state/chrony.keys")
            .ghost("app", "g", "/etc/app/state/machine-id")
            .ghost("app", "g", "/etc/app/state/shadow")
            .ghost("app", "g", "/etc/app/data/token")
            .rpm_owned("/etc/app/app.conf", "app")
            .rpm_va("S.5....T.", "/etc/app/app.conf")
            .link("/etc/app/app.conf", "/etc/chrony.keys")
            .file(
                "/etc/insights-client/machine-id",
                &format!("{INSIGHTS_ID}\n"),
            )
            .link("/etc/app/insights-id", "/etc/insights-client/machine-id")
            .file("/root/token", &format!("{ROOT_SECRET}\n"))
            .link("/etc/app/root-token", "/root/token"),
    );

    for (where_, text) in everywhere(&snap) {
        for secret in [CHRONY_KEY, SHADOW_HASH, VAR_TOKEN, INSIGHTS_ID, ROOT_SECRET] {
            assert!(!text.contains(secret), "{where_}: {secret}");
        }
    }
    for (path, member) in [
        ("/etc/chrony.keys", "service_key"),
        ("/etc/machine-id", "machine_id"),
        ("/etc/app/app.conf", "service_key"),
        ("/etc/app/insights-id", "insights_state"),
    ] {
        assert!(entry(&snap, path).is_none(), "{path} is not a config entry");
        let row = withheld(&snap, path).unwrap_or_else(|| panic!("{path} is withheld"));
        assert_eq!(row.member.as_str(), member, "{path}");
    }
    // A packaged path beneath the directory link is recorded at its real
    // path, above, and never under the link.
    for path in ["/etc/app/state/chrony.keys", "/etc/app/state/machine-id"] {
        assert!(entry(&snap, path).is_none(), "{path} is not a config entry");
        assert!(withheld(&snap, path).is_none(), "{path} is no row");
    }
    for path in ["/etc/app/state/shadow", "/etc/app/data/token"] {
        assert!(entry(&snap, path).is_none(), "{path} is not a config entry");
        assert!(
            snap.warnings.iter().any(|w| w.message.starts_with(&format!(
                "{path} was not read and is not carried: a directory above it is a symbolic link"
            ))),
            "{path} is named: {:?}",
            snap.warnings
        );
    }
    let root_link = entry(&snap, "/etc/app/root-token").expect("the link is an advisory");
    assert!(root_link.content.is_empty());
    assert!(!root_link.disposition.is_included(), "{root_link:?}");

    for (path, tree) in both_exports(&snap) {
        assert!(!tree.path().join("config/etc/app").exists(), "{path}");
        assert!(
            tree.path().join("config/etc/sssd/sssd.conf").exists(),
            "{path}: the control"
        );
    }
}

/// An alias of the repo directory: the walk reaches `redhat.repo` under
/// `/etc/repo-alias/`, a spelling no ownership or section claim matches.
/// The repos section reads the file under its own name and leaves it out
/// of both exports as the subscription's default repo; the alias is never
/// collected, so it cannot carry the file in by another name.
#[test]
fn a_repo_directory_alias_does_not_carry_an_excluded_repo() {
    const REPO_URL: &str = "https://cdn.example.com/rhel-through-alias";
    let snap = scan(
        sssd_host()
            .ghost("subscription-manager", "g", "/etc/yum.repos.d/redhat.repo")
            .file(
                "/etc/yum.repos.d/redhat.repo",
                &format!("[rhel-sub]\nname=Subscribed\nbaseurl={REPO_URL}\nenabled=1\n"),
            )
            .link("/etc/repo-alias", "yum.repos.d"),
    );
    let config = &snap.config.as_ref().expect("a config section").files;
    assert!(
        !config
            .iter()
            .any(|f| f.path.starts_with("/etc/repo-alias/")),
        "{:?}",
        config.iter().map(|f| &f.path).collect::<Vec<_>>()
    );
    let repo = snap
        .rpm
        .as_ref()
        .expect("an rpm section")
        .repo_files
        .iter()
        .find(|r| r.path == "/etc/yum.repos.d/redhat.repo")
        .expect("the repos section reads redhat.repo");
    assert!(
        !repo.disposition.is_included(),
        "the default repo is left out"
    );

    for (path, tree) in both_exports(&snap) {
        assert!(
            !tree.path().join("config/etc/repo-alias").exists(),
            "{path}"
        );
        assert!(
            !tree
                .path()
                .join("config/etc/yum.repos.d/redhat.repo")
                .exists(),
            "{path}"
        );
        assert!(!containerfile(tree.path()).contains("repo-alias"), "{path}");
    }
}

/// No read path opens a FIFO, socket or device: DHCP detection over a
/// NetworkManager connection, a ghost file rpm reported only for its
/// metadata (`.M.......`), and orphan detection for a removed package,
/// each on a host of its own. `special_file` paths panic when read.
#[test]
fn no_read_path_opens_a_special_file() {
    let control = || SysctlHost::new().file("/etc/app.conf", "setting=value\n");
    let hosts = [
        (
            "DHCP detection",
            control().special_file("/etc/NetworkManager/system-connections/control.nmconnection"),
        ),
        (
            "metadata-only rpm -Va row",
            control()
                .ghost("sssd-common", "cng", "/etc/sssd/sssd.conf")
                .special_file("/etc/sssd/sssd.conf")
                .rpm_va(".M.......", "/etc/sssd/sssd.conf"),
        ),
        (
            "orphan detection",
            control()
                .special_file("/etc/oldapp.fifo")
                .command(
                    "dnf history list --reverse",
                    0,
                    "ID     | Command line  | Date and time    | Action(s) | Altered\n\
                    \x20    2 | remove oldapp | 2026-01-01 10:00 | Removed   |    1\n",
                    "",
                )
                .command("dnf history info 2", 0, "Transaction ID : 2\nPackages Altered:\n    Removed oldapp-1.0-1.el9.noarch @@System\n", ""),
        ),
    ];
    for (case, host) in hosts {
        let snap = scan(host);
        let paths: Vec<&str> = snap
            .config
            .as_ref()
            .unwrap_or_else(|| panic!("{case}: a config section"))
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        assert_eq!(paths, ["/etc/app.conf"], "{case}");
        for (path, tree) in both_exports(&snap) {
            assert!(
                tree.path().join("config/etc/app.conf").exists(),
                "{case}: {path}"
            );
        }
    }
}

/// The packaged audit units, as measured on the test hosts.
fn audit_unit(release: &str, name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/fixtures/config/audit")
        .join(release)
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The rules `augenrules` wrote, or the admin keeps, in `audit.rules`.
const AUDIT_RULES: &str = "## This file is automatically generated from /etc/audit/rules.d\n-D\n-b 8192\n-w /etc/passwd -p wa -k identity\n";

/// Where the packaged audit units live.
const UNIT_DIR: &str = "/usr/lib/systemd/system";

/// A RHEL 9.8 host as packaged: the `%ghost` `audit.rules`, a `rules.d`
/// input, and `auditd.service` listed by `audit`, which runs `augenrules
/// --load`.
fn audit_host_el9() -> SysctlHost {
    sssd_host()
        .ghost("audit", "cng", "/etc/audit/audit.rules")
        .file("/etc/audit/audit.rules", AUDIT_RULES)
        .ghost("audit", "cng", "/etc/audit/rules.d/audit.rules")
        .file(
            "/etc/audit/rules.d/audit.rules",
            "-w /etc/passwd -p wa -k identity\n",
        )
        .packaged(
            "audit",
            &format!("{UNIT_DIR}/auditd.service"),
            &audit_unit("rhel-9.8", "auditd.service"),
        )
}

/// A RHEL 10.2 host as packaged: `audit-rules.service`, listed by
/// `audit-rules`, runs `augenrules --load`, and `auditd.service` loads
/// nothing.
fn audit_host_el10() -> SysctlHost {
    sssd_host()
        .ghost("audit-rules", "cng", "/etc/audit/audit.rules")
        .file("/etc/audit/audit.rules", AUDIT_RULES)
        .ghost("audit-rules", "cng", "/etc/audit/rules.d/audit.rules")
        .file(
            "/etc/audit/rules.d/audit.rules",
            "-w /etc/passwd -p wa -k identity\n",
        )
        .packaged(
            "audit",
            &format!("{UNIT_DIR}/auditd.service"),
            &audit_unit("rhel-10.2", "auditd.service"),
        )
        .packaged(
            "audit-rules",
            &format!("{UNIT_DIR}/audit-rules.service"),
            &audit_unit("rhel-10.2", "audit-rules.service"),
        )
}

/// Whether both exports stage `audit.rules` with the host's rules.
fn audit_rules_staged(snap: &InspectionSnapshot) -> [(&'static str, bool); 2] {
    both_exports(snap).map(|(path, tree)| {
        let staged = std::fs::read_to_string(tree.path().join("config/etc/audit/audit.rules"));
        (path, staged.is_ok_and(|text| text == AUDIT_RULES))
    })
}

/// With the loader units exactly as packaged, `augenrules` writes
/// `audit.rules` from `rules.d` at every start, so it is not carried on
/// RHEL 9 or 10, and no warning names it.
#[test]
fn audit_rules_with_the_packaged_units_are_not_carried() {
    for (release, host) in [
        ("rhel-9.8", audit_host_el9()),
        ("rhel-10.2", audit_host_el10()),
    ] {
        let snap = scan(host);
        assert!(
            entry(&snap, "/etc/audit/audit.rules").is_none(),
            "{release}"
        );
        assert!(
            !snap
                .warnings
                .iter()
                .any(|w| w.message.contains("audit.rules")),
            "{release}: {:?}",
            snap.warnings
        );
        for (path, staged) in audit_rules_staged(&snap) {
            assert!(!staged, "{release} {path}");
        }
    }
}

/// Anything that makes the loader units differ from the packages, found
/// by its presence and never read, carries `audit.rules` with a warning
/// that names the file and what was found: the documented `/etc` copy,
/// drop-ins (named, dash-prefix, type-wide, hidden, in `/run`), masks of
/// both kinds, a changed packaged unit, an unpackaged one, and a host
/// with no `rules.d`. Several of these load the file directly through
/// syntax a reader could misparse (a quoted `"--check"`, a continued
/// line); none is parsed.
#[test]
fn audit_rules_with_any_unit_change_are_carried_with_a_warning() {
    const DIRECT_EL10: &str =
        "[Service]\nExecStart=\nExecStart=/usr/sbin/auditctl -R /etc/audit/audit.rules\n";
    const QUOTED_CHECK_EL9: &str = "[Service]\nExecStartPre=-/sbin/augenrules \"--check\"\n\
         ExecStartPost=\nExecStartPost=-/sbin/auditctl -R /etc/audit/audit.rules\n";
    const CONTINUED_CHECK_EL9: &str = "[Service]\nExecStartPost=\n\
         ExecStartPost=-/sbin/augenrules \\\n    --check\n\
         ExecStartPost=-/sbin/auditctl -R /etc/audit/audit.rules\n";
    let documented_el9 = audit_unit("rhel-9.8", "auditd.service")
        .replace(
            "ExecStartPost=-/sbin/augenrules --load",
            "#ExecStartPost=-/sbin/augenrules --load",
        )
        .replace(
            "#ExecStartPost=-/sbin/auditctl -R /etc/audit/audit.rules",
            "ExecStartPost=-/sbin/auditctl -R /etc/audit/audit.rules",
        );
    let cases: Vec<(&str, SysctlHost, &str)> = vec![
        (
            "documented /etc copy",
            audit_host_el9().file("/etc/systemd/system/auditd.service", &documented_el9),
            "/etc/systemd/system/auditd.service",
        ),
        (
            "named drop-in",
            audit_host_el10().file(
                "/etc/systemd/system/audit-rules.service.d/50-direct.conf",
                DIRECT_EL10,
            ),
            "/etc/systemd/system/audit-rules.service.d",
        ),
        (
            "dash-prefix drop-in",
            audit_host_el10().file(
                "/etc/systemd/system/audit-.service.d/50-direct.conf",
                DIRECT_EL10,
            ),
            "/etc/systemd/system/audit-.service.d",
        ),
        (
            "quoted --check",
            audit_host_el9().file(
                "/etc/systemd/system/auditd.service.d/50-check.conf",
                QUOTED_CHECK_EL9,
            ),
            "/etc/systemd/system/auditd.service.d",
        ),
        (
            "continued --check line",
            audit_host_el9().file(
                "/etc/systemd/system/auditd.service.d/50-check.conf",
                CONTINUED_CHECK_EL9,
            ),
            "/etc/systemd/system/auditd.service.d",
        ),
        (
            "type-wide drop-in",
            audit_host_el9().file("/etc/systemd/system/service.d/50-env.conf", "[Service]\n"),
            "/etc/systemd/system/service.d",
        ),
        (
            "hidden drop-in",
            audit_host_el9().file(
                "/etc/systemd/system/auditd.service.d/.50-direct.conf",
                "[Service]\n",
            ),
            "/etc/systemd/system/auditd.service.d",
        ),
        (
            "/run override",
            audit_host_el10().file(
                "/run/systemd/system/audit-rules.service.d/50-direct.conf",
                DIRECT_EL10,
            ),
            "/run/systemd/system/audit-rules.service.d",
        ),
        (
            "zero-length mask",
            audit_host_el10().file("/etc/systemd/system/audit-rules.service", ""),
            "/etc/systemd/system/audit-rules.service",
        ),
        (
            "/dev/null mask",
            audit_host_el9().link("/etc/systemd/system/auditd.service", "/dev/null"),
            "/etc/systemd/system/auditd.service",
        ),
        (
            "changed packaged unit",
            audit_host_el9().rpm_va("S.5....T.", "/usr/lib/systemd/system/auditd.service"),
            "/usr/lib/systemd/system/auditd.service",
        ),
        (
            "unpackaged unit under /usr/lib",
            audit_host_el9().file(
                "/usr/lib/systemd/system/audit-rules.service",
                "[Service]\nExecStart=/usr/sbin/auditctl -R /etc/audit/audit.rules\n",
            ),
            "/usr/lib/systemd/system/audit-rules.service",
        ),
        (
            "no rules.d",
            sssd_host()
                .ghost("audit", "cng", "/etc/audit/audit.rules")
                .file("/etc/audit/audit.rules", AUDIT_RULES)
                .packaged(
                    "audit",
                    &format!("{UNIT_DIR}/auditd.service"),
                    &audit_unit("rhel-9.8", "auditd.service"),
                ),
            "/etc/audit/rules.d",
        ),
    ];
    for (case, host, found) in cases {
        let snap = scan(host);
        let rules = entry(&snap, "/etc/audit/audit.rules")
            .unwrap_or_else(|| panic!("{case}: audit.rules is collected"));
        assert_eq!(rules.kind, ConfigFileKind::RpmOwnedModified, "{case}");
        assert!(rules.disposition.is_included(), "{case}");
        let warning = snap
            .warnings
            .iter()
            .find(|w| {
                w.message
                    .starts_with("/etc/audit/audit.rules is carried as it is")
            })
            .unwrap_or_else(|| panic!("{case}: a warning names the file: {:?}", snap.warnings));
        assert!(
            warning.message.contains(found),
            "{case}: {}",
            warning.message
        );
        for (path, staged) in audit_rules_staged(&snap) {
            assert!(staged, "{case} {path}");
        }
    }
}

/// The repos section reads only `*.repo` files directly in
/// `/etc/yum.repos.d`, and claims only those: a nested ghost file and one
/// with another suffix are carried as configuration, never dropped by
/// both.
#[test]
fn ghost_files_in_the_repo_directory_are_read_by_the_repos_section_or_carried() {
    let snap = scan(
        sssd_host()
            .ghost("subscription-manager", "g", "/etc/yum.repos.d/redhat.repo")
            .file(
                "/etc/yum.repos.d/redhat.repo",
                "[rhel-sub]\nname=Subscribed\nbaseurl=https://cdn.example.com/rhel\nenabled=0\n",
            )
            .ghost("app", "g", "/etc/yum.repos.d/sub/nested.repo")
            .file("/etc/yum.repos.d/sub/nested.repo", "[nested]\nname=N\n")
            .ghost("app", "g", "/etc/yum.repos.d/repos.conf")
            .file("/etc/yum.repos.d/repos.conf", "[conf]\nname=C\n")
            .ghost("app", "g", "/etc/yum.repos.d/redhat.repo.bak")
            .file("/etc/yum.repos.d/redhat.repo.bak", "[old]\nname=Old\n"),
    );
    let repos: Vec<&str> = snap
        .rpm
        .as_ref()
        .expect("an rpm section")
        .repo_files
        .iter()
        .map(|r| r.path.as_str())
        .collect();
    assert_eq!(repos, ["/etc/yum.repos.d/redhat.repo"]);
    assert!(entry(&snap, "/etc/yum.repos.d/redhat.repo").is_none());
    for path in [
        "/etc/yum.repos.d/sub/nested.repo",
        "/etc/yum.repos.d/repos.conf",
        "/etc/yum.repos.d/redhat.repo.bak",
    ] {
        let file = entry(&snap, path).unwrap_or_else(|| panic!("{path} is carried"));
        assert!(file.disposition.is_included(), "{path}");
        for (export, tree) in both_exports(&snap) {
            let staged = tree.path().join("config").join(&path[1..]);
            assert!(staged.exists(), "{export}: {path}");
        }
    }
}

/// What `/etc/crypto-policies/config` names when it is the policy file.
const CRYPTO_POLICY_PATH: &str = "/etc/crypto-policies/config";
/// A file outside `/etc` whose first line passes as a policy name.
const POLICY_LIKE_SECRET: &str = "ROOTONLYPOLICYLIKESECRET";

/// The crypto-policy check reads the policy file before any config is
/// collected, and its warning used to quote the first line. Through a
/// final link or a linked directory to key material or a file outside
/// `/etc`, it reads nothing: neither the key nor the outside secret is
/// in the snapshot JSON or any file of either export. A policy file with
/// an unexpected value is named with a fixed reason, never quoted.
#[test]
fn the_crypto_policy_check_never_reads_or_quotes_a_withheld_file() {
    let keys = || {
        sssd_host()
            .ghost("chrony", "cg", "/etc/chrony.keys")
            .file("/etc/chrony.keys", &format!("1 SHA1 {CHRONY_KEY}\n"))
            .file("/root/policy", &format!("{POLICY_LIKE_SECRET}\n"))
            .file("/root/cp/config", &format!("{POLICY_LIKE_SECRET}\n"))
    };
    let cases = [
        (
            "final link to key material",
            keys().link(CRYPTO_POLICY_PATH, "/etc/chrony.keys"),
        ),
        (
            "final link out of /etc",
            keys().link(CRYPTO_POLICY_PATH, "/root/policy"),
        ),
        (
            "linked directory out of /etc",
            keys().link("/etc/crypto-policies", "/root/cp"),
        ),
        (
            "linked directory to a link to key material",
            keys()
                .link("/etc/crypto-policies", "/etc/cp-live")
                .link("/etc/cp-live/config", "/etc/chrony.keys"),
        ),
    ];
    for (case, host) in cases {
        let snap = scan(host);
        for (where_, text) in everywhere(&snap) {
            for secret in [CHRONY_KEY, POLICY_LIKE_SECRET] {
                assert!(!text.contains(secret), "{case}: {where_}: {secret}");
            }
        }
        assert!(
            !snap
                .warnings
                .iter()
                .any(|w| w.message.contains("crypto policy")),
            "{case}: {:?}",
            snap.warnings
        );
    }

    const ODD_VALUE: &str = "DEFAULT; echo odd-policy-value";
    let snap = scan(sssd_host().file(CRYPTO_POLICY_PATH, &format!("{ODD_VALUE}\n")));
    let warning = snap
        .warnings
        .iter()
        .find(|w| w.message.starts_with(CRYPTO_POLICY_PATH))
        .unwrap_or_else(|| panic!("a warning names the policy file: {:?}", snap.warnings));
    assert!(
        !warning.message.contains("odd-policy-value"),
        "{}",
        warning.message
    );
}

/// An administrator's layout: `/etc/httpd/conf.d` links to
/// `../httpd-live`, which holds an unowned site configuration. A file is
/// carried only at its real path, never again under a directory link
/// above it: copying the link's spelling would replace a link the image
/// holds with a directory. The link is not carried, so the scan says so.
#[test]
fn config_under_a_linked_directory_is_carried_at_its_real_path_only() {
    const SITE: &str = "<VirtualHost *:443>\n    ServerName site.example.com\n</VirtualHost>\n";
    let snap = scan(
        sssd_host()
            .file(
                "/etc/httpd/conf/httpd.conf",
                "IncludeOptional conf.d/*.conf\n",
            )
            .file("/etc/httpd-live/site.conf", SITE)
            .link("/etc/httpd/conf.d", "../httpd-live"),
    );
    assert_staged_everywhere(&snap, "/etc/httpd-live/site.conf", SITE);
    assert_not_carried(&snap, "/etc/httpd/conf.d/site.conf");
    assert_link_notice(
        &snap,
        "/etc/httpd/conf.d is a link to /etc/httpd-live: 1 file under it is carried at \
         /etc/httpd-live, and the link is not. Recreate it in the image if it is needed.",
    );
}

/// `/etc/ssl/certs`, ca-certificates' link to `/etc/pki/tls/certs`, with
/// an admin's CA file written through it. The file is carried once, at
/// `/etc/pki/tls/certs`, so the export never stages `/etc/ssl/certs` and
/// the image keeps its link and the system trust bundle behind it. A
/// link a package ships gets no notice.
#[test]
fn a_ca_file_written_through_etc_ssl_certs_is_carried_once() {
    // Not PEM, so redaction leaves the staged content comparable.
    const CA: &str = "site trust anchor\n";
    let snap = scan(
        sssd_host()
            .file("/etc/pki/tls/certs/site-ca.pem", CA)
            .link("/etc/ssl/certs", "/etc/pki/tls/certs")
            .rpm_owned("/etc/ssl/certs", "ca-certificates"),
    );
    assert_staged_everywhere(&snap, "/etc/pki/tls/certs/site-ca.pem", CA);
    assert_not_carried(&snap, "/etc/ssl/certs/site-ca.pem");
    let ownership = snap.ownership.as_ref().expect("ownership");
    assert!(
        !ownership
            .paths
            .keys()
            .any(|p| p.as_str().starts_with("/etc/ssl")),
        "{:?}",
        ownership.paths.keys().collect::<Vec<_>>()
    );
    for (export, tree) in both_exports(&snap) {
        assert!(!tree.path().join("config/etc/ssl").exists(), "{export}");
    }
    assert!(
        !snap
            .warnings
            .iter()
            .any(|w| w.message.contains("/etc/ssl/certs")),
        "{:?}",
        snap.warnings
    );
}

/// `/etc/app-data -> /srv/app-data`: an admin's link to a directory
/// outside `/etc`. The files behind it are not carried, and the scan
/// says so.
#[test]
fn files_behind_a_link_out_of_etc_are_not_carried_and_named() {
    let snap = scan(
        sssd_host()
            .file("/srv/app-data/app.conf", "data = 1\n")
            .link("/etc/app-data", "/srv/app-data"),
    );
    assert_not_carried(&snap, "/etc/app-data/app.conf");
    assert_link_notice(
        &snap,
        "/etc/app-data is a link to /srv/app-data, outside /etc: the files behind it are \
         not carried.",
    );
}

/// Packaged files rpm lists beneath a directory link: a modified one
/// `rpm -Va` reports and a `%ghost` one, each listed only under the link's
/// spelling. Each is carried once, at its real path, as the walk carries
/// an unowned file, and never under the link.
#[test]
fn packaged_files_listed_beneath_a_link_are_carried_at_their_real_path() {
    const MODIFIED: &str = "listen = 8443\n";
    const GHOST: &str = "mode = live\n";
    let snap = scan(
        sssd_host()
            .rpm_owned("/etc/app/live/app.conf", "app")
            .rpm_va("S.5....T.", "/etc/app/live/app.conf")
            .file("/etc/app-real/app.conf", MODIFIED)
            .ghost("app", "g", "/etc/app/live/state.conf")
            .file("/etc/app-real/state.conf", GHOST)
            .link("/etc/app/live", "/etc/app-real")
            .rpm_owned("/etc/app/live", "app"),
    );
    assert_staged_everywhere(&snap, "/etc/app-real/app.conf", MODIFIED);
    assert_staged_everywhere(&snap, "/etc/app-real/state.conf", GHOST);
    // The packaged branches found them first: one row each, theirs.
    for path in ["/etc/app-real/app.conf", "/etc/app-real/state.conf"] {
        let row = entry(&snap, path).expect("collected");
        assert_eq!(row.kind, ConfigFileKind::RpmOwnedModified, "{path}");
        assert_eq!(row.package.as_deref(), Some("app"), "{path}");
    }
    assert_not_carried(&snap, "/etc/app/live/app.conf");
    assert_not_carried(&snap, "/etc/app/live/state.conf");
    let ownership = snap.ownership.as_ref().expect("ownership");
    assert!(
        !ownership
            .paths
            .keys()
            .any(|p| p.as_str().starts_with("/etc/app/live")),
        "{:?}",
        ownership.paths.keys().collect::<Vec<_>>()
    );
}

/// `/etc/httpd/logs -> ../../var/log/httpd`: a link out of `/etc` that
/// a package ships. The package puts the link in the image and its target
/// is runtime or package data, so the scan carries nothing behind it and
/// names nothing.
#[test]
fn a_package_link_out_of_etc_is_not_named() {
    let snap = scan(
        sssd_host()
            .file("/var/log/httpd/access_log", "GET /\n")
            .link("/etc/httpd/logs", "../../var/log/httpd")
            .rpm_owned("/etc/httpd/logs", "httpd"),
    );
    assert_not_carried(&snap, "/etc/httpd/logs/access_log");
    assert!(
        !snap
            .warnings
            .iter()
            .any(|w| w.message.contains("/etc/httpd/logs")),
        "{:?}",
        snap.warnings
    );
}

/// Package links an administrator repointed, which `rpm -Va` reports
/// with the `L` flag: a file link and a directory link under `/etc`, and
/// a link outside it. The image gets the package's link target, so the
/// scan names each one, with the host's target when it can be read.
#[test]
fn a_package_link_with_a_changed_target_is_named() {
    let snap = scan(
        sssd_host()
            .file("/etc/alternatives-site/java", "")
            .link("/etc/app/java", "/etc/alternatives-site/java")
            .rpm_owned("/etc/app/java", "app")
            .rpm_va("....L....", "/etc/app/java")
            .file("/srv/httpd-logs/access_log", "GET /\n")
            .link("/etc/httpd/logs", "/srv/httpd-logs")
            .rpm_owned("/etc/httpd/logs", "httpd")
            .rpm_va("....L....", "/etc/httpd/logs")
            .file("/opt/tool/bin/tool", "")
            .link("/usr/bin/tool", "/opt/tool/bin/tool")
            .rpm_owned("/usr/bin/tool", "tool")
            .rpm_va("....L....", "/usr/bin/tool")
            .link("/etc/app/hidden", "/etc/app/elsewhere")
            .link_error("/etc/app/hidden", std::io::ErrorKind::PermissionDenied)
            .rpm_owned("/etc/app/hidden", "app")
            .rpm_va("....L....", "/etc/app/hidden")
            .file("/etc/alternatives-site/editor", "")
            .link("/etc/app/editor", "/etc/alternatives-site/editor")
            .rpm_owned("/etc/app/editor", "app")
            .rpm_va(".M..L..T.", "/etc/app/editor")
            .file(
                "/etc/authselect/custom/corp/vendor-service",
                "auth required pam_deny.so\n",
            )
            .link(
                "/etc/pam.d/vendor-service",
                "/etc/authselect/custom/corp/vendor-service",
            )
            .rpm_owned("/etc/pam.d/vendor-service", "vendor")
            .rpm_va("....L....", "/etc/pam.d/vendor-service"),
    );
    for (path, target) in [
        ("/etc/app/java", "/etc/alternatives-site/java"),
        ("/etc/httpd/logs", "/srv/httpd-logs"),
        ("/usr/bin/tool", "/opt/tool/bin/tool"),
        ("/etc/app/editor", "/etc/alternatives-site/editor"),
        (
            "/etc/pam.d/vendor-service",
            "/etc/authselect/custom/corp/vendor-service",
        ),
    ] {
        assert_link_notice(
            &snap,
            &format!(
                "{path} is a link a package ships, and its target was changed on the host, to \
                 {target}. The image gets the package's link target: recreate the host's link \
                 in the image if it is needed."
            ),
        );
    }
    assert_link_notice(
        &snap,
        "/etc/app/hidden is a link a package ships, and its target was changed on the host. \
         The image gets the package's link target: recreate the host's link in the image if \
         it is needed.",
    );
    for path in [
        "/etc/app/java",
        "/etc/app/editor",
        "/etc/httpd/logs",
        "/etc/httpd/logs/access_log",
        "/usr/bin/tool",
    ] {
        assert_not_carried(&snap, path);
    }
}

/// A package link rpm verifies unchanged gets no notice, and neither
/// does one under `/etc` repointed to `/dev/null`, which is carried as
/// the mask it is, a PAM link to the file `authselect select` writes
/// for it, or a modified regular file rpm reports without `L`.
#[test]
fn an_unmodified_or_masked_package_link_is_not_named() {
    let snap = scan(
        sssd_host()
            .file("/etc/authselect/system-auth", "auth required pam_env.so\n")
            .link("/etc/pam.d/system-auth", "/etc/authselect/system-auth")
            .rpm_owned("/etc/pam.d/system-auth", "pam")
            .rpm_va("....L....", "/etc/pam.d/system-auth")
            .file("/etc/app/app.conf", "listen = 8443\n")
            .rpm_owned("/etc/app/app.conf", "app")
            .rpm_va("S.5....T.", "/etc/app/app.conf")
            .file("/etc/alternatives-site/java", "")
            .link("/etc/app/java", "/etc/alternatives-site/java")
            .rpm_owned("/etc/app/java", "app")
            .link("/etc/app/masked.conf", "/dev/null")
            .rpm_owned("/etc/app/masked.conf", "app")
            .rpm_va("....L....", "/etc/app/masked.conf"),
    );
    assert!(entry(&snap, "/etc/app/masked.conf").is_some());
    assert!(entry(&snap, "/etc/app/app.conf").is_some());
    assert!(
        !snap.warnings.iter().any(
            |w| w.message.contains("/etc/app/") || w.message.contains("/etc/pam.d/system-auth")
        ),
        "{:?}",
        snap.warnings
    );
}

/// `/etc/app-live -> /etc/rpm/app`: the target is inside `/etc` but on
/// the walk's exclusion list, so nothing behind the link is carried, and
/// the notice says so instead of promising the files are carried at the
/// target.
#[test]
fn a_link_to_an_excluded_directory_says_nothing_is_carried() {
    let snap = scan(
        sssd_host()
            .file("/etc/rpm/app/macros.app", "%app_dir /opt/app\n")
            .link("/etc/app-live", "/etc/rpm/app"),
    );
    assert_not_carried(&snap, "/etc/rpm/app/macros.app");
    assert_not_carried(&snap, "/etc/app-live/macros.app");
    assert_link_notice(
        &snap,
        "/etc/app-live is a link to /etc/rpm/app: no file under it is carried, and \
         neither is the link.",
    );
}

/// `/etc/app-other -> /etc-other/app`: a target whose name only starts
/// with `/etc` is outside it, so the outside notice applies.
#[test]
fn a_link_to_a_sibling_of_etc_is_outside_it() {
    let snap = scan(
        sssd_host()
            .file("/etc-other/app/app.conf", "data = 1\n")
            .link("/etc/app-other", "/etc-other/app"),
    );
    assert_not_carried(&snap, "/etc/app-other/app.conf");
    assert_link_notice(
        &snap,
        "/etc/app-other is a link to /etc-other/app, outside /etc: the files behind it are \
         not carried.",
    );
}

/// `/etc/init.d -> rc.d/init.d` with a modified packaged script rpm lists
/// at `/etc/init.d/custom` and no systemd unit for it. The entry is
/// recorded at its real path, and the SysVinit advisory, found under the
/// link's spelling, still lands on that entry.
#[test]
fn a_modernization_advisory_finds_the_entry_at_its_real_path() {
    let snap = scan(
        sssd_host()
            .rpm_owned("/etc/init.d/custom", "custom-svc")
            .rpm_va("S.5....T.", "/etc/init.d/custom")
            .file("/etc/rc.d/init.d/custom", "#!/bin/sh\necho custom\n")
            .link("/etc/init.d", "rc.d/init.d")
            .rpm_owned("/etc/init.d", "chkconfig"),
    );
    assert_not_carried(&snap, "/etc/init.d/custom");
    let row = entry(&snap, "/etc/rc.d/init.d/custom").expect("collected at its real path");
    assert!(
        matches!(
            &row.disposition,
            inspectah_core::types::Disposition::Informational { advisory: Some(inspectah_core::types::ReportAdvisory { rationale, .. }) }
                if rationale.contains("SysVinit script")
        ),
        "{:?}",
        row.disposition
    );
}

/// No config row and no staged file at `path`, in either export.
fn assert_not_carried(snap: &InspectionSnapshot, path: &str) {
    assert!(entry(snap, path).is_none(), "{path} is a config row");
    for (export, tree) in both_exports(snap) {
        assert!(
            !tree.path().join("config").join(&path[1..]).exists(),
            "{export}: {path}"
        );
    }
}

/// One scan warning with exactly `message`.
fn assert_link_notice(snap: &InspectionSnapshot, message: &str) {
    assert_eq!(
        snap.warnings
            .iter()
            .filter(|w| w.message == message)
            .count(),
        1,
        "{message:?}: {:?}",
        snap.warnings
    );
}

/// A credential whose first line passes the policy-name check.
const POLICY_SHAPED_PASSWORD: &str = "ROOTONLYSECRET2026";

/// `/etc/crypto-policies/config` linked to an admin's credentials file
/// under `/etc`: both admission checks pass it as configuration, and its
/// first line, `PASSWORD:<secret>`, passes the policy-name check. The
/// non-default warning used to quote it, and redaction never scans
/// warnings. No warning quotes the policy file, so the secret is in no
/// part of the snapshot JSON or of either export.
#[test]
fn no_warning_quotes_the_crypto_policy_value() {
    let snap = scan(
        sssd_host()
            .file(
                "/etc/app/credentials",
                &format!("PASSWORD:{POLICY_SHAPED_PASSWORD}\n"),
            )
            .link(CRYPTO_POLICY_PATH, "/etc/app/credentials"),
    );
    for (where_, text) in everywhere(&snap) {
        assert!(!text.contains(POLICY_SHAPED_PASSWORD), "{where_}");
    }
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.message.starts_with(CRYPTO_POLICY_PATH)),
        "the non-default policy is still named by path: {:?}",
        snap.warnings
    );

    let snap = scan(sssd_host().file(CRYPTO_POLICY_PATH, "FUTURE\n"));
    let warning = snap
        .warnings
        .iter()
        .find(|w| w.message.starts_with(CRYPTO_POLICY_PATH))
        .unwrap_or_else(|| panic!("a warning names the policy file: {:?}", snap.warnings));
    assert!(!warning.message.contains("FUTURE"), "{}", warning.message);
}

/// `authselect check` failing with a diagnostic that quotes what it read
/// from `authselect.conf`, as its unknown-profile error does. The scan
/// warning gives the exit code only, so the quoted text is in no part of
/// the snapshot JSON or of either export.
#[test]
fn no_warning_quotes_an_authselect_diagnostic() {
    let snap = scan(
        sssd_host()
            .ghost("authselect-libs", "g", "/etc/authselect/authselect.conf")
            .file(
                "/etc/authselect/authselect.conf",
                &measured("rhel-9.8", "authselect.conf"),
            )
            .command(
                "authselect check",
                1,
                "",
                &format!("[error] Unable to find profile [PASSWORD:{POLICY_SHAPED_PASSWORD}]\n"),
            ),
    );
    for (where_, text) in everywhere(&snap) {
        assert!(!text.contains(POLICY_SHAPED_PASSWORD), "{where_}");
    }
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.message.contains("authselect check exited 1")),
        "{:?}",
        snap.warnings
    );
}

/// A rule kept only in `audit.rules`, where `rules.d` does not have it.
const ADMIN_ONLY_RULE: &str = "-w /etc/sudoers -p wa -k admin-only-rule\n";

/// The packaged RHEL 9 `auditd.service` edited in place to load
/// `audit.rules` directly, and `rpm -Va` failing, so nothing says the
/// unit changed. Failed verification is not "unmodified":
/// `audit.rules` is carried with a warning, and the rule only it holds
/// is in the snapshot and staged by both exports.
#[test]
fn audit_rules_are_carried_when_verification_failed() {
    let direct = audit_unit("rhel-9.8", "auditd.service")
        .replace(
            "ExecStartPost=-/sbin/augenrules --load",
            "#ExecStartPost=-/sbin/augenrules --load",
        )
        .replace(
            "#ExecStartPost=-/sbin/auditctl -R /etc/audit/audit.rules",
            "ExecStartPost=-/sbin/auditctl -R /etc/audit/audit.rules",
        );
    let rules = format!("{AUDIT_RULES}{ADMIN_ONLY_RULE}");
    for (case, exit_code) in [("rpm -Va exited 2", 2), ("rpm -Va killed", -1)] {
        let snap = scan(
            audit_host_el9()
                .file(&format!("{UNIT_DIR}/auditd.service"), &direct)
                .file("/etc/audit/audit.rules", &rules)
                .command("rpm -Va", exit_code, "", ""),
        );
        let carried = entry(&snap, "/etc/audit/audit.rules")
            .unwrap_or_else(|| panic!("{case}: audit.rules is collected"));
        assert!(carried.content.contains(ADMIN_ONLY_RULE), "{case}");
        assert!(carried.disposition.is_included(), "{case}");
        assert!(
            snap.warnings.iter().any(|w| w
                .message
                .starts_with("/etc/audit/audit.rules is carried as it is")),
            "{case}: {:?}",
            snap.warnings
        );
        for (export, tree) in both_exports(&snap) {
            let staged = std::fs::read_to_string(tree.path().join("config/etc/audit/audit.rules"))
                .unwrap_or_default();
            assert!(staged.contains(ADMIN_ONLY_RULE), "{case} {export}");
        }
    }
}

/// Whether both exports stage `path` holding `content`.
fn assert_staged_everywhere(snap: &InspectionSnapshot, path: &str, content: &str) {
    let file = entry(snap, path).unwrap_or_else(|| panic!("{path} is collected"));
    assert_eq!(file.content, content, "{path}");
    assert!(file.disposition.is_included(), "{path}");
    for (export, tree) in both_exports(snap) {
        let staged = std::fs::read_to_string(tree.path().join("config").join(&path[1..]));
        assert_eq!(staged.ok().as_deref(), Some(content), "{export}: {path}");
    }
}

/// `/etc/httpd/live.d -> conf.d`, and httpd told to read `live.d`. The
/// physical files are carried by another branch: a modified `mod_ssl`
/// file by `rpm -Va`, an admin's `%ghost` file by the ghost branch. Each
/// is carried at its real path only, never again under the link.
#[test]
fn an_alias_of_config_another_branch_carries_is_not_carried_again() {
    const SSL: &str = "Listen 8443 https\nSSLProtocol -all +TLSv1.3\n";
    const GHOST: &str = "Header always set X-Site live\n";
    let snap = scan(
        sssd_host()
            .rpm_owned("/etc/httpd/conf/httpd.conf", "httpd")
            .rpm_va("S.5....T.", "/etc/httpd/conf/httpd.conf")
            .file(
                "/etc/httpd/conf/httpd.conf",
                "IncludeOptional live.d/*.conf\n",
            )
            .rpm_owned("/etc/httpd/conf.d/ssl.conf", "mod_ssl")
            .rpm_va("S.5....T.", "/etc/httpd/conf.d/ssl.conf")
            .file("/etc/httpd/conf.d/ssl.conf", SSL)
            .ghost("httpd", "g", "/etc/httpd/conf.d/headers.conf")
            .file("/etc/httpd/conf.d/headers.conf", GHOST)
            .link("/etc/httpd/live.d", "conf.d"),
    );
    assert_staged_everywhere(&snap, "/etc/httpd/conf.d/ssl.conf", SSL);
    assert_staged_everywhere(&snap, "/etc/httpd/conf.d/headers.conf", GHOST);
    assert_not_carried(&snap, "/etc/httpd/live.d/ssl.conf");
    assert_not_carried(&snap, "/etc/httpd/live.d/headers.conf");
}

/// `/etc/httpd/conf.d -> .`: a link to the directory holding it. The
/// walk does not enter it, so the site file is carried once, at its
/// real path.
#[test]
fn a_link_to_its_own_directory_is_not_walked() {
    const SITE: &str = "<VirtualHost *:80>\n    ServerName self.example.com\n</VirtualHost>\n";
    let snap = scan(
        sssd_host()
            .file(
                "/etc/httpd/conf/httpd.conf",
                "IncludeOptional conf.d/site.conf\n",
            )
            .file("/etc/httpd/site.conf", SITE)
            .link("/etc/httpd/conf.d", "."),
    );
    assert_staged_everywhere(&snap, "/etc/httpd/site.conf", SITE);
    assert_not_carried(&snap, "/etc/httpd/conf.d/site.conf");
}

/// `/etc/app/live.conf -> active.conf.<suffix>`: an admin who activated
/// rpm's copy by linking the live name to it. The application reads the
/// live name, so it is carried with the copy's content; the copy's own
/// row stays out, as every rpm leftover does.
#[test]
fn a_live_link_to_an_rpm_backup_copy_is_carried() {
    const ACTIVE: &str = "listen = 0.0.0.0:8080\n";
    for suffix in ["rpmsave", "rpmnew", "rpmorig"] {
        let copy = format!("/etc/app/active.conf.{suffix}");
        let snap = scan(
            sssd_host()
                .file(&copy, ACTIVE)
                .link("/etc/app/live.conf", &format!("active.conf.{suffix}")),
        );
        assert_staged_everywhere(&snap, "/etc/app/live.conf", ACTIVE);
        assert!(entry(&snap, &copy).is_none(), "{copy} is not a config row");
        for (export, tree) in both_exports(&snap) {
            assert!(
                !tree.path().join("config").join(&copy[1..]).exists(),
                "{export}: {copy}"
            );
        }
    }
}

/// A line only the host's `/etc/hostname` holds.
const HOSTNAME_MARKER: &str = "alias-leak-host.example.com";

/// Other names for a carriable machine-state member, and for an ordinary
/// file. A link that resolves to a member, directly or through another
/// link, a hard link or a bind mount of the member's file, and, where the
/// member's own path is a link, the file it resolves to, are withheld as
/// that member: no config row holds
/// the member's content under the link's name, refine cannot include it,
/// and neither export stages it, even with the member itself included.
/// Another name for an ordinary file is still carried with its content.
#[test]
fn a_link_to_a_carriable_member_under_another_name_is_withheld_as_the_member() {
    use inspectah_core::types::machine_state::{CarriableMember, MachineStateMember};
    use inspectah_refine::types::{ItemId, RefinementOp};

    const APP: &str = "listen = 0.0.0.0:8080\n";
    let hostname = || SysctlHost::new().file("/etc/hostname", &format!("{HOSTNAME_MARKER}\n"));
    let switchable = || {
        authselect_host("rhel-10.2", false, CHECK_VALID).file(
            "/etc/authselect/switchable-auth",
            &format!("{SWITCHABLE_AUTH_MARKER}\nauth required pam_env.so\n"),
        )
    };
    struct Case {
        name: &'static str,
        host: SysctlHost,
        member_path: &'static str,
        member: CarriableMember,
        marker: &'static str,
        aliases: &'static [&'static str],
    }
    let cases = [
        Case {
            name: "alias to hostname",
            host: hostname().link("/etc/myhost", "/etc/hostname"),
            member_path: "/etc/hostname",
            member: CarriableMember::Hostname,
            marker: HOSTNAME_MARKER,
            aliases: &["/etc/myhost"],
        },
        Case {
            name: "alias to switchable-auth",
            host: switchable().link("/etc/corp-auth", "/etc/authselect/switchable-auth"),
            member_path: "/etc/authselect/switchable-auth",
            member: CarriableMember::AuthselectSwitchable,
            marker: SWITCHABLE_AUTH_MARKER,
            aliases: &["/etc/corp-auth"],
        },
        Case {
            name: "alias chain to hostname",
            host: hostname()
                .link("/etc/app/node-name", "../node-name")
                .link("/etc/node-name", "hostname"),
            member_path: "/etc/hostname",
            member: CarriableMember::Hostname,
            marker: HOSTNAME_MARKER,
            aliases: &["/etc/app/node-name", "/etc/node-name"],
        },
        Case {
            name: "hard link of hostname",
            host: hostname().hard_link("/etc/myapp/node-name", "/etc/hostname"),
            member_path: "/etc/hostname",
            member: CarriableMember::Hostname,
            marker: HOSTNAME_MARKER,
            aliases: &["/etc/myapp/node-name"],
        },
        Case {
            name: "bind mount of hostname",
            host: hostname().bind_mount_file("/etc/myapp/node-name", "/etc/hostname"),
            member_path: "/etc/hostname",
            member: CarriableMember::Hostname,
            marker: HOSTNAME_MARKER,
            aliases: &["/etc/myapp/node-name"],
        },
        Case {
            name: "hostname is a link",
            host: SysctlHost::new()
                .file("/etc/hn.real", &format!("{HOSTNAME_MARKER}\n"))
                .link("/etc/hostname", "/etc/hn.real"),
            member_path: "/etc/hostname",
            member: CarriableMember::Hostname,
            marker: HOSTNAME_MARKER,
            aliases: &["/etc/hn.real"],
        },
    ];
    for Case {
        name: case,
        host,
        member_path,
        member,
        marker,
        aliases,
    } in cases
    {
        let snap = scan(host.file("/etc/app.conf", APP));
        let row = entry(&snap, member_path)
            .unwrap_or_else(|| panic!("{case}: the member keeps its own row"));
        assert!(row.disposition.is_machine_state(), "{case}");
        assert!(!row.disposition.is_included(), "{case}");
        for alias in aliases {
            assert_not_carried(&snap, alias);
            let held = withheld(&snap, alias)
                .unwrap_or_else(|| panic!("{case}: {alias} is a withheld row"));
            assert_eq!(held.member, MachineStateMember::Carriable(member), "{case}");
        }
        for (where_, text) in everywhere(&snap)
            .into_iter()
            .skip(1)
            .filter(|(where_, _)| !where_.ends_with(SNAPSHOT_FILE))
        {
            // The hostname is the system's name, which the reports show.
            let report = where_.ends_with(".html") || where_.ends_with(".md");
            assert!(
                !text.contains(marker) || (member == CarriableMember::Hostname && report),
                "{case}: {where_}"
            );
        }

        let mut refine = session(&snap);
        for alias in aliases {
            assert!(
                refine
                    .apply(RefinementOp::SetInclude {
                        item_id: ItemId::Config {
                            path: (*alias).into(),
                        },
                        include: true,
                        acknowledged: false,
                    })
                    .is_err(),
                "{case}: {alias} cannot be included"
            );
        }
        refine
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config {
                    path: member_path.into(),
                },
                include: true,
                acknowledged: false,
            })
            .unwrap_or_else(|e| panic!("{case}: the member can be included: {e:?}"));
        let tree = export_session(&refine);
        let staged = std::fs::read_to_string(tree.path().join("config").join(&member_path[1..]))
            .unwrap_or_else(|e| panic!("{case}: the included member is staged: {e}"));
        assert!(staged.contains(marker), "{case}");
        for alias in aliases {
            assert!(
                !tree.path().join("config").join(&alias[1..]).exists(),
                "{case}: {alias} is not staged with the member included"
            );
        }
    }

    // A link or a hard link to an ordinary file under another name is
    // carried, as before, and so is a file with one link beside a hard
    // linked member: only the member's own inode marks another name.
    const OTHER: &str = "workers = 4\n";
    let snap = scan(
        hostname()
            .hard_link("/etc/myapp/node-name", "/etc/hostname")
            .file("/etc/app.conf", APP)
            .link("/etc/app-live.conf", "app.conf")
            .file("/etc/other.conf", OTHER)
            .hard_link("/etc/other-copy.conf", "/etc/other.conf"),
    );
    assert_staged_everywhere(&snap, "/etc/app-live.conf", APP);
    assert_staged_everywhere(&snap, "/etc/app.conf", APP);
    assert_staged_everywhere(&snap, "/etc/other.conf", OTHER);
    assert_staged_everywhere(&snap, "/etc/other-copy.conf", OTHER);
}

/// `rpm -V` of a probe package with every file under `/etc` modified, as
/// RHEL 9.8 (rpm 4.16.1.3) and RHEL 10.2 (rpm 4.19.1.1) print it,
/// byte-identical on both: each attribute marker rpm prints (`c`, `d`,
/// `g`, `l`, `r`, and a space for none), and paths with a leading,
/// embedded and trailing space.
const PROBE_RPM_VA: &str = include_str!("../../../testdata/fixtures/rpm-va/modified-V.out");

/// The probe package's files, with the `fflags` rpm lists for each.
const PROBE_FILES: &[(&str, &str)] = &[
    ("/etc/rpmva-probe/ lead-space", ""),
    ("/etc/rpmva-probe/config", "c"),
    ("/etc/rpmva-probe/config-doc", "dc"),
    ("/etc/rpmva-probe/config-missingok", "cm"),
    ("/etc/rpmva-probe/config-noreplace", "cn"),
    ("/etc/rpmva-probe/config-noreplace-missingok", "cmn"),
    ("/etc/rpmva-probe/doc", "d"),
    ("/etc/rpmva-probe/embedded space", ""),
    ("/etc/rpmva-probe/ghost", "g"),
    ("/etc/rpmva-probe/ghost-config", "cg"),
    ("/etc/rpmva-probe/license", "l"),
    ("/etc/rpmva-probe/plain", ""),
    ("/etc/rpmva-probe/readme", "r"),
    ("/etc/rpmva-probe/trail-space ", ""),
];

/// A modified packaged file under `/etc` is a config row whatever
/// attribute marker `rpm -Va` prints beside it, at its own path, spaces
/// included, with the verify flags. A `%ghost` file rpm reports for its
/// mode is one row, from the ghost branch, with no verify flags: rpm does
/// not verify a ghost's content.
#[test]
fn a_modified_package_file_is_carried_whatever_its_marker() {
    let mut host = SysctlHost::new().command("rpm -Va", 1, PROBE_RPM_VA, "");
    for (path, fflags) in PROBE_FILES {
        host = host
            .ghost("rpmva-probe", fflags, path)
            .file(path, "edited on the host\n");
    }
    let snap = scan(host);

    let ghosts = ["/etc/rpmva-probe/ghost", "/etc/rpmva-probe/ghost-config"];
    for (path, _) in PROBE_FILES {
        let rows = snap
            .config
            .as_ref()
            .expect("the config section is present")
            .files
            .iter()
            .filter(|f| f.path == *path)
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 1, "{path:?}: {rows:?}");
        let row = rows[0];
        assert_eq!(row.kind, ConfigFileKind::RpmOwnedModified, "{path:?}");
        assert_eq!(row.package.as_deref(), Some("rpmva-probe"), "{path:?}");
        assert_eq!(row.content, "edited on the host\n", "{path:?}");
        let flags = if ghosts.contains(path) {
            None
        } else if *path == "/etc/rpmva-probe/plain" {
            Some("SM5....T.")
        } else {
            Some("S.5....T.")
        };
        assert_eq!(row.rpm_va_flags.as_deref(), flags, "{path:?}");
    }
    let config = snap.config.as_ref().expect("the config section is present");
    assert!(
        !config
            .files
            .iter()
            .any(|f| !f.path.starts_with('/') || f.path.contains("(")),
        "{:?}",
        config.files.iter().map(|f| &f.path).collect::<Vec<_>>()
    );
}

/// A repointed package link `rpm -Va` prints with a marker other than `c`
/// (here a `%ghost` link) is named at its own path, with the host's
/// target.
#[test]
fn a_repointed_package_link_with_a_marker_is_named_at_its_path() {
    let snap = scan(
        sssd_host()
            .file("/etc/alternatives-site/backend", "")
            .link("/etc/app/backend.config", "/etc/alternatives-site/backend")
            .rpm_owned("/etc/app/backend.config", "app")
            .command("rpm -Va", 1, "....L....  g /etc/app/backend.config\n", ""),
    );
    assert_link_notice(
        &snap,
        "/etc/app/backend.config is a link a package ships, and its target was changed on the \
         host, to /etc/alternatives-site/backend. The image gets the package's link target: \
         recreate the host's link in the image if it is needed.",
    );
}
