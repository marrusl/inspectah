//! The kernel arguments file, from a collector-produced snapshot on both
//! export paths: one top-level `kargs` array bootc can parse, with an
//! argument whose value redaction replaced left out of it and named as an
//! install-time step on the surfaces that name provisioning steps.

use crate::sysctl_hosts::{SysctlHost, export_session, reload, render_export, scan, session};
use inspectah_pipeline::staging::StagingDir;

/// Where the export stages the kernel arguments file.
const KARGS_FILE: &str = "config/usr/lib/bootc/kargs.d/inspectah-migrated.toml";
/// The secret on the host's kernel command line.
const CANARY: &str = "canary-iscsi-pw";
/// How every surface names the owed argument.
const OWED: &str = "rd.iscsi.password=<value>";

/// A host booted with operator arguments (one quoted with a space), one
/// whose value is a secret, and the boot loader's own.
fn kargs_host() -> SysctlHost {
    SysctlHost::new().file(
        "/proc/cmdline",
        "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro quiet nosmt=force \
         dyndbg=\"file x.c +p\" rd.iscsi.password=canary-iscsi-pw\n",
    )
}

fn read(tree: &StagingDir, name: &str) -> String {
    std::fs::read_to_string(tree.path().join(name))
        .unwrap_or_else(|e| panic!("the export's {name} reads: {e}"))
}

/// The `kargs` array of a kargs.d file, checked the way bootc reads it:
/// a TOML table whose only keys are `kargs` and `match-architectures`.
fn parse_kargs(file: &str) -> Vec<String> {
    let table: toml::Table =
        toml::from_str(file).unwrap_or_else(|e| panic!("not valid TOML: {e}\n{file}"));
    for key in table.keys() {
        assert!(
            key == "kargs" || key == "match-architectures",
            "bootc refuses the key {key:?}:\n{file}"
        );
    }
    table
        .get("kargs")
        .and_then(toml::Value::as_array)
        .unwrap_or_else(|| panic!("no top-level kargs array:\n{file}"))
        .iter()
        .map(|v| {
            v.as_str()
                .unwrap_or_else(|| panic!("a non-string karg:\n{file}"))
                .to_owned()
        })
        .collect()
}

/// Every check one export tree must pass.
fn assert_export(label: &str, tree: &StagingDir) {
    let kargs = read(tree, KARGS_FILE);
    assert_eq!(
        parse_kargs(&kargs),
        vec!["nosmt=force", "dyndbg=\"file x.c +p\""],
        "{label}"
    );
    assert!(!kargs.contains("REDACTED"), "{label}: {kargs}");
    assert!(!kargs.contains("iscsi"), "{label}: {kargs}");

    let containerfile = read(tree, "Containerfile");
    assert!(
        containerfile.contains(&format!("#   bootc install to-disk --karg {OWED}")),
        "{label}:\n{containerfile}"
    );
    // The refine export writes no README.md.
    for name in ["audit-report.md", "README.md"] {
        if !tree.path().join(name).exists() && label == "refine export" {
            continue;
        }
        let md = read(tree, name);
        assert!(md.contains(&format!("- `{OWED}`")), "{label} {name}:\n{md}");
    }
    let review = read(tree, "secrets-review.md");
    assert!(
        review.contains("A kernel argument whose value was redacted is left out of the image's"),
        "{label}:\n{review}"
    );

    for entry in walk(tree.path()) {
        let Ok(text) = std::fs::read_to_string(&entry) else {
            continue;
        };
        assert!(
            !text.contains(CANARY),
            "{label}: {} holds the secret",
            entry.display()
        );
    }
}

/// Every file under `root`.
fn walk(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("the export tree reads") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
}

/// The scan tarball and the refine export write the same valid kargs
/// file, leave the redacted argument out of it, and name it as owed.
#[test]
fn both_export_paths_write_bootc_kargs_and_name_the_redacted_one() {
    let snap = reload(&scan(kargs_host()));
    let from_scan = render_export(&snap);
    assert_export("scan export", &from_scan);
    let from_refine = export_session(&session(&snap));
    assert_export("refine export", &from_refine);
    assert_eq!(read(&from_scan, KARGS_FILE), read(&from_refine, KARGS_FILE));

    let notices: Vec<String> = inspectah_pipeline::render::machine_state::export_notices(&snap)
        .iter()
        .map(|n| n.text().expect("a text entry").to_owned())
        .collect();
    assert!(
        notices.contains(
            &"1 kernel argument left out: the value was redacted. At install time: bootc \
              install to-disk --karg."
                .to_owned()
        ),
        "{notices:?}"
    );
}

/// Parameter names the kargs file must never carry, however they are
/// quoted on the source host.
const FILTERED_NAMES: &[&str] = &["root", "rd.lvm.lv", "rd.luks.uuid", "console"];

/// The words of the password on the quoted hosts' command lines, each of
/// which must be absent on its own, not only the whole value. Spelled to
/// appear nowhere else: the report's stylesheet holds `alpha`.
const PASSWORD_WORDS: &[&str] = &["alpha7k", "bravo7k"];

/// Hosts whose kernel command line quotes its arguments both ways the
/// kernel reads quotes: around the whole argument and around the value.
/// Each carries only `nosmt=force` and owes `rd.iscsi.password=<value>`.
const QUOTED_CMDLINES: &[(&str, &str)] = &[
    (
        "whole-argument quotes",
        "BOOT_IMAGE=/vmlinuz ro \"root=UUID=old-host\" \"rd.lvm.lv=rhel/root\" \
         \"rd.luks.uuid=luks-old\" \"console=ttyS0,115200\" nosmt=force \
         \"rd.iscsi.password=alpha7k bravo7k\"\n",
    ),
    (
        "value quotes",
        "BOOT_IMAGE=/vmlinuz ro root=\"UUID=old-host\" rd.lvm.lv=\"rhel/root\" \
         rd.luks.uuid=\"luks-old\" console=\"ttyS0,115200\" nosmt=force \
         rd.iscsi.password=\"alpha7k bravo7k\"\n",
    ),
];

/// One quoted host's export tree: the kargs file carries no filtered
/// name, and no word of the password reaches any file in it.
fn assert_quoted_export(label: &str, tree: &StagingDir) {
    let kargs = read(tree, KARGS_FILE);
    assert_eq!(
        parse_kargs(&kargs),
        vec!["nosmt=force"],
        "{label}:\n{kargs}"
    );
    for name in FILTERED_NAMES {
        assert!(!kargs.contains(name), "{label}: {name} in\n{kargs}");
    }
    let containerfile = read(tree, "Containerfile");
    assert!(
        containerfile.contains(&format!("#   bootc install to-disk --karg {OWED}\n")),
        "{label}:\n{containerfile}"
    );
    let audit = read(tree, "audit-report.md");
    assert!(
        [
            "rd.iscsi.password=REDACTED_PASSWORD_1\"",
            "rd.iscsi.password=\"REDACTED_PASSWORD_1\""
        ]
        .iter()
        .any(|whole| audit.contains(whole)),
        "{label}: the audit's command line shows the whole value redacted:\n{audit}"
    );
    for entry in walk(tree.path()) {
        let Ok(text) = std::fs::read_to_string(&entry) else {
            continue;
        };
        for word in PASSWORD_WORDS {
            assert!(
                !text.contains(word),
                "{label}: {} holds {word:?}",
                entry.display()
            );
        }
    }
}

/// A quoted boot loader argument stays out of the kargs file, and a
/// quoted password with a space is redacted whole: neither word of it
/// reaches the snapshot, the notices or any file of either export.
#[test]
fn quoted_kernel_arguments_are_read_as_the_kernel_reads_them() {
    for (label, cmdline) in QUOTED_CMDLINES {
        let snap = reload(&scan(SysctlHost::new().file("/proc/cmdline", cmdline)));
        let json = serde_json::to_string(&snap).expect("the snapshot serializes");
        let notices: Vec<String> = inspectah_pipeline::render::machine_state::export_notices(&snap)
            .iter()
            .map(|n| n.text().expect("a text entry").to_owned())
            .collect();
        for word in PASSWORD_WORDS {
            assert!(!json.contains(word), "{label}: the snapshot holds {word:?}");
            assert!(
                notices.iter().all(|n| !n.contains(word)),
                "{label}: {notices:?}"
            );
        }
        assert_eq!(notices.len(), 1, "{label}: {notices:?}");

        let from_scan = render_export(&snap);
        assert_quoted_export(&format!("{label}, scan export"), &from_scan);
        let from_refine = export_session(&session(&snap));
        assert_quoted_export(&format!("{label}, refine export"), &from_refine);
    }
}

/// The password word on the exempt-word hosts' command lines.
const EXEMPT_WORD_SECRET: &str = "bravo7k";

/// The NSS keyword each exempt-word password's value starts with, as the
/// value of the password argument in every spelling a file can hold it:
/// raw, quoted, and quoted inside JSON.
const EXEMPT_WORD_VALUES: &[&str] = &["password=files", "password=\"files", "password=\\\"files"];

/// One host whose password value starts with a word the NSS and PAM
/// exemptions skip, or whose command line starts with the `#` a config
/// file comments with. Neither means anything to the kernel.
struct ExemptWordHost {
    label: &'static str,
    cmdline: &'static str,
    /// The kernel arguments file's whole array.
    kargs: &'static [&'static str],
    /// How the audit report's command line shows the redacted argument.
    audit_shows: &'static str,
}

const EXEMPT_WORD_HOSTS: &[ExemptWordHost] = &[
    ExemptWordHost {
        label: "whole-argument quotes, NSS first word",
        cmdline: "ro \"rd.iscsi.password=files bravo7k\" nosmt=force\n",
        kargs: &["nosmt=force"],
        audit_shows: "\"rd.iscsi.password=REDACTED_PASSWORD_1\"",
    },
    ExemptWordHost {
        label: "value quotes, NSS first word",
        cmdline: "ro rd.iscsi.password=\"files bravo7k\" nosmt=force\n",
        kargs: &["nosmt=force"],
        audit_shows: "rd.iscsi.password=\"REDACTED_PASSWORD_1\"",
    },
    ExemptWordHost {
        label: "NSS word as the whole value",
        cmdline: "ro rd.iscsi.password=files nosmt=force\n",
        kargs: &["nosmt=force"],
        audit_shows: "rd.iscsi.password=REDACTED_PASSWORD_1 ",
    },
    ExemptWordHost {
        label: "leading #",
        cmdline: "# ro rd.iscsi.password=bravo7k nosmt=force\n",
        kargs: &["#", "nosmt=force"],
        audit_shows: "rd.iscsi.password=REDACTED_PASSWORD_1 ",
    },
];

/// Panics if `text` holds the exempt-word password or its value.
fn assert_no_exempt_word_secret(label: &str, what: &str, text: &str) {
    assert!(
        !text.contains(EXEMPT_WORD_SECRET),
        "{label}: {what} holds {EXEMPT_WORD_SECRET:?}"
    );
    for value in EXEMPT_WORD_VALUES {
        assert!(!text.contains(value), "{label}: {what} holds {value:?}");
    }
}

/// One exempt-word host's export tree.
fn assert_exempt_word_export(host: &ExemptWordHost, label: &str, tree: &StagingDir) {
    let kargs = read(tree, KARGS_FILE);
    assert_eq!(parse_kargs(&kargs), host.kargs, "{label}:\n{kargs}");
    assert!(!kargs.contains("iscsi"), "{label}: {kargs}");
    let containerfile = read(tree, "Containerfile");
    assert!(
        containerfile.contains(&format!("#   bootc install to-disk --karg {OWED}\n")),
        "{label}:\n{containerfile}"
    );
    let audit = read(tree, "audit-report.md");
    assert!(
        audit.contains(host.audit_shows),
        "{label}: the audit's command line shows the whole value redacted:\n{audit}"
    );
    for entry in walk(tree.path()) {
        let Ok(text) = std::fs::read_to_string(&entry) else {
            continue;
        };
        assert_no_exempt_word_secret(label, &entry.display().to_string(), &text);
    }
}

/// The exemptions the redaction patterns make for nsswitch and PAM files
/// (a value that is an NSS or PAM keyword, a line starting with `#`) do
/// not apply to the kernel command line: each password here is redacted
/// whole, left out of the kernel arguments file and owed, and neither it
/// nor its first word as the value reaches the snapshot, the notices or
/// any file of either export.
#[test]
fn nss_pam_and_comment_exemptions_do_not_apply_to_kernel_arguments() {
    for host in EXEMPT_WORD_HOSTS {
        let label = host.label;
        let snap = reload(&scan(SysctlHost::new().file("/proc/cmdline", host.cmdline)));
        let json = serde_json::to_string(&snap).expect("the snapshot serializes");
        assert_no_exempt_word_secret(label, "the snapshot", &json);
        let notices: Vec<String> = inspectah_pipeline::render::machine_state::export_notices(&snap)
            .iter()
            .map(|n| n.text().expect("a text entry").to_owned())
            .collect();
        for notice in &notices {
            assert_no_exempt_word_secret(label, "a notice", notice);
        }
        assert!(
            notices.contains(
                &"1 kernel argument left out: the value was redacted. At install time: bootc \
                  install to-disk --karg."
                    .to_owned()
            ),
            "{label}: {notices:?}"
        );

        let from_scan = render_export(&snap);
        assert_exempt_word_export(host, &format!("{label}, scan export"), &from_scan);
        let from_refine = export_session(&session(&snap));
        assert_exempt_word_export(host, &format!("{label}, refine export"), &from_refine);
    }
}

/// A password made only of Unicode spaces, which no pattern needing a
/// non-space character after the `=` can find.
const ALL_SPACE_PASSWORD: &str = "\u{2003}\u{2002}\u{3000}";

/// One host whose password value starts with a space character, or is
/// made only of them. The parameter name marks it as a credential.
struct SpaceFirstHost {
    label: &'static str,
    cmdline: &'static str,
    /// The text of the password that must reach no file.
    secret: &'static str,
    /// How the audit report's command line shows the redacted argument.
    audit_shows: &'static str,
}

const SPACE_FIRST_HOSTS: &[SpaceFirstHost] = &[
    SpaceFirstHost {
        label: "em space first, whole-argument quotes",
        cmdline: "ro \"rd.iscsi.password=\u{2003}bravo7k\" nosmt=force\n",
        secret: "bravo7k",
        audit_shows: "\"rd.iscsi.password=REDACTED_PASSWORD_1\"",
    },
    SpaceFirstHost {
        label: "only Unicode spaces, value quotes",
        cmdline: "ro rd.iscsi.password=\"\u{2003}\u{2002}\u{3000}\" nosmt=force\n",
        secret: ALL_SPACE_PASSWORD,
        audit_shows: "rd.iscsi.password=\"REDACTED_PASSWORD_1\"",
    },
    SpaceFirstHost {
        label: "no-break space first",
        cmdline: "ro rd.iscsi.password=\u{a0}bravo7k nosmt=force\n",
        secret: "bravo7k",
        audit_shows: "rd.iscsi.password=REDACTED_PASSWORD_1 ",
    },
    SpaceFirstHost {
        label: "tab first, whole-argument quotes",
        cmdline: "ro \"rd.iscsi.password=\tbravo7k\" nosmt=force\n",
        secret: "bravo7k",
        audit_shows: "\"rd.iscsi.password=REDACTED_PASSWORD_1\"",
    },
];

/// One space-first host's export tree.
fn assert_space_first_export(host: &SpaceFirstHost, label: &str, tree: &StagingDir) {
    let kargs = read(tree, KARGS_FILE);
    assert_eq!(
        parse_kargs(&kargs),
        vec!["nosmt=force"],
        "{label}:\n{kargs}"
    );
    assert!(!kargs.contains("iscsi"), "{label}: {kargs}");
    let containerfile = read(tree, "Containerfile");
    assert!(
        containerfile.contains(&format!("#   bootc install to-disk --karg {OWED}\n")),
        "{label}:\n{containerfile}"
    );
    // The refine export writes no README.md.
    for name in ["audit-report.md", "README.md"] {
        if !tree.path().join(name).exists() && label.ends_with("refine export") {
            continue;
        }
        let md = read(tree, name);
        assert!(md.contains(&format!("- `{OWED}`")), "{label} {name}:\n{md}");
    }
    let review = read(tree, "secrets-review.md");
    assert!(
        review.contains("A kernel argument whose value was redacted is left out of the image's"),
        "{label}:\n{review}"
    );
    let audit = read(tree, "audit-report.md");
    assert!(
        audit.contains(host.audit_shows),
        "{label}: the audit's command line shows the whole value redacted:\n{audit}"
    );
    for entry in walk(tree.path()) {
        let Ok(text) = std::fs::read_to_string(&entry) else {
            continue;
        };
        assert!(
            !text.contains(host.secret),
            "{label}: {} holds the password",
            entry.display()
        );
    }
}

/// A credential argument is found by its name, so a password that starts
/// with a space character or is made only of them is redacted whole, left
/// out of the kernel arguments file and owed, and reaches neither the
/// snapshot, the notices nor any file of either export.
#[test]
fn credential_kernel_arguments_are_redacted_by_name() {
    for host in SPACE_FIRST_HOSTS {
        let label = host.label;
        let snap = reload(&scan(SysctlHost::new().file("/proc/cmdline", host.cmdline)));
        let json = serde_json::to_string(&snap).expect("the snapshot serializes");
        assert!(
            !json.contains(host.secret),
            "{label}: the snapshot holds the password"
        );
        let notices: Vec<String> = inspectah_pipeline::render::machine_state::export_notices(&snap)
            .iter()
            .map(|n| n.text().expect("a text entry").to_owned())
            .collect();
        assert!(
            notices.iter().all(|n| !n.contains(host.secret)),
            "{label}: {notices:?}"
        );
        assert!(
            notices.contains(
                &"1 kernel argument left out: the value was redacted. At install time: bootc \
                  install to-disk --karg."
                    .to_owned()
            ),
            "{label}: {notices:?}"
        );

        let from_scan = render_export(&snap);
        assert_space_first_export(host, &format!("{label}, scan export"), &from_scan);
        let from_refine = export_session(&session(&snap));
        assert_space_first_export(host, &format!("{label}, refine export"), &from_refine);
    }
}

/// An argument whose name is not a credential's keeps a value that starts
/// with a space character: it is carried into the kernel arguments file
/// as written, and nothing is owed.
#[test]
fn other_kernel_arguments_keep_a_space_first_value() {
    let kept = "foo.bar=\u{2003}keep7k";
    let snap = reload(&scan(
        SysctlHost::new().file("/proc/cmdline", &format!("ro {kept} nosmt=force\n")),
    ));
    let json = serde_json::to_string(&snap).expect("the snapshot serializes");
    assert!(json.contains(kept), "the snapshot keeps the argument");
    for (label, tree) in [
        ("scan export", render_export(&snap)),
        ("refine export", export_session(&session(&snap))),
    ] {
        let kargs = read(&tree, KARGS_FILE);
        assert_eq!(
            parse_kargs(&kargs),
            vec![kept, "nosmt=force"],
            "{label}:\n{kargs}"
        );
        let containerfile = read(&tree, "Containerfile");
        assert!(
            !containerfile.contains("--karg"),
            "{label}:\n{containerfile}"
        );
    }
}

/// One host whose empty credential argument sits before an argument that
/// holds a secret.
struct CrossArgumentHost {
    label: &'static str,
    cmdline: &'static str,
    /// The text of the secret that must reach no file.
    secret: &'static str,
    /// The kargs file's arguments, in order.
    kargs: &'static [&'static str],
    /// How every surface names the owed argument.
    owed: &'static str,
    /// How the audit report's command line shows the redacted argument.
    audit_shows: &'static str,
}

const CROSS_ARGUMENT_HOSTS: &[CrossArgumentHost] = &[
    CrossArgumentHost {
        label: "secret in the next argument",
        cmdline: "ro rd.iscsi.password= systemd.setenv=DB_PASSWORD=bravo7k nosmt=force\n",
        secret: "bravo7k",
        kargs: &["rd.iscsi.password=", "nosmt=force"],
        owed: "systemd.setenv=<value>",
        audit_shows: "systemd.setenv=REDACTED_PASSWORD_1 ",
    },
    CrossArgumentHost {
        label: "secret two arguments on",
        cmdline: "ro rd.iscsi.password= foo=bar api_token=zz9secret nosmt=force\n",
        secret: "zz9secret",
        kargs: &["rd.iscsi.password=", "foo=bar", "nosmt=force"],
        owed: "api_token=<value>",
        audit_shows: "api_token=REDACTED_PASSWORD_1 ",
    },
    CrossArgumentHost {
        label: "both arguments quoted",
        cmdline: "ro \"rd.iscsi.password=\" \"systemd.setenv=DB_PASSWORD=bravo7k\"\n",
        secret: "bravo7k",
        // Each entry is written in its canonical spelling.
        kargs: &["rd.iscsi.password="],
        owed: "systemd.setenv=<value>",
        audit_shows: "\"systemd.setenv=REDACTED_PASSWORD_1\"",
    },
];

/// One cross-argument host's export tree.
fn assert_cross_argument_export(host: &CrossArgumentHost, label: &str, tree: &StagingDir) {
    let kargs = read(tree, KARGS_FILE);
    assert_eq!(parse_kargs(&kargs), host.kargs, "{label}:\n{kargs}");
    assert!(!kargs.contains("REDACTED"), "{label}: {kargs}");
    let containerfile = read(tree, "Containerfile");
    assert!(
        containerfile.contains(&format!("#   bootc install to-disk --karg {}\n", host.owed)),
        "{label}:\n{containerfile}"
    );
    // The refine export writes no README.md.
    for name in ["audit-report.md", "README.md"] {
        if !tree.path().join(name).exists() && label.ends_with("refine export") {
            continue;
        }
        let md = read(tree, name);
        assert!(
            md.contains(&format!("- `{}`", host.owed)),
            "{label} {name}:\n{md}"
        );
    }
    let audit = read(tree, "audit-report.md");
    assert!(
        audit.contains(host.audit_shows),
        "{label}: the audit's command line shows the value redacted:\n{audit}"
    );
    for entry in walk(tree.path()) {
        let Ok(text) = std::fs::read_to_string(&entry) else {
            continue;
        };
        assert!(
            !text.contains(host.secret),
            "{label}: {} holds the secret",
            entry.display()
        );
    }
}

/// An empty credential value does not take the next argument as its
/// value: the secret further on is found in its own argument, redacted,
/// left out of the kernel arguments file and owed, while the empty
/// argument and the others are carried.
#[test]
fn an_empty_credential_value_does_not_hide_the_next_argument() {
    for host in CROSS_ARGUMENT_HOSTS {
        let label = host.label;
        let snap = reload(&scan(SysctlHost::new().file("/proc/cmdline", host.cmdline)));
        let json = serde_json::to_string(&snap).expect("the snapshot serializes");
        assert!(
            !json.contains(host.secret),
            "{label}: the snapshot holds the secret"
        );
        let notices: Vec<String> = inspectah_pipeline::render::machine_state::export_notices(&snap)
            .iter()
            .map(|n| n.text().expect("a text entry").to_owned())
            .collect();
        assert!(
            notices.iter().all(|n| !n.contains(host.secret)),
            "{label}: {notices:?}"
        );
        assert!(
            notices.contains(
                &"1 kernel argument left out: the value was redacted. At install time: bootc \
                  install to-disk --karg."
                    .to_owned()
            ),
            "{label}: {notices:?}"
        );

        let from_scan = render_export(&snap);
        assert_cross_argument_export(host, &format!("{label}, scan export"), &from_scan);
        let from_refine = export_session(&session(&snap));
        assert_cross_argument_export(host, &format!("{label}, refine export"), &from_refine);
    }
}

/// The SELinux kernel arguments, which the kargs.d file never carries
/// (SELinux mode and policy spec decision 16): the mode is the image's
/// config line, and `autorelabel` would relabel on every boot.
const SELINUX_KARGS: [&str; 3] = ["selinux=", "enforcing=", "autorelabel"];

/// A host booted with `selinux=0 enforcing=0 autorelabel=1` exports, on
/// both paths, a kargs.d file holding only its other argument, owes and
/// withholds nothing, and writes `SELINUX=disabled` into no file.
#[test]
fn selinux_kernel_arguments_are_never_carried() {
    let host = SysctlHost::new().file(
        "/proc/cmdline",
        "quiet foo=1 selinux=0 enforcing=0 autorelabel=1\n",
    );
    let snap = reload(&scan(host));
    let notices: Vec<String> = inspectah_pipeline::render::machine_state::export_notices(&snap)
        .iter()
        .map(|n| n.text().expect("a text entry").to_owned())
        .collect();
    assert!(
        notices.iter().all(|n| !n.contains("kernel argument")),
        "{notices:?}"
    );
    for (label, tree) in [
        ("scan export", render_export(&snap)),
        ("refine export", export_session(&session(&snap))),
    ] {
        let kargs = read(&tree, KARGS_FILE);
        assert_eq!(parse_kargs(&kargs), vec!["foo=1"], "{label}:\n{kargs}");
        for name in SELINUX_KARGS {
            assert!(!kargs.contains(name), "{label}: {name} in\n{kargs}");
        }
        let containerfile = read(&tree, "Containerfile");
        assert!(
            !containerfile.contains("bootc install to-disk --karg"),
            "{label}: an SELinux argument is owed:\n{containerfile}"
        );
        for entry in walk(tree.path()) {
            let Ok(text) = std::fs::read_to_string(&entry) else {
                continue;
            };
            assert!(
                !text.contains("SELINUX=disabled"),
                "{label}: {} holds SELINUX=disabled",
                entry.display()
            );
        }
    }
}

/// One host whose kernel command line holds a credential in one of
/// dracut's own forms, which holds no credential key and no `://` URL.
struct DracutCredentialHost {
    label: &'static str,
    cmdline: &'static str,
    /// The passwords that must reach no file.
    secrets: &'static [&'static str],
    /// The kargs file's arguments, in order.
    kargs: &'static [&'static str],
    /// How every surface names the owed argument; `None` for one the
    /// boot loader filter drops before anything is owed.
    owed: Option<&'static str>,
    /// How the audit report's command line shows the argument.
    audit_shows: &'static str,
}

/// The iSCSI target every iSCSI host boots from.
const ISCSI_TARGET: &str = "iqn.2026-12.com.example:disk";

const DRACUT_CREDENTIAL_HOSTS: &[DracutCredentialHost] = &[
    DracutCredentialHost {
        label: "netroot, initiator credentials",
        cmdline: "ro netroot=iscsi:alice:Canary7k@192.0.2.10::::iqn.2026-12.com.example:disk \
                  nosmt=force\n",
        secrets: &["Canary7k"],
        kargs: &["nosmt=force"],
        owed: Some("netroot=<value>"),
        audit_shows: "netroot=REDACTED_PASSWORD_1 ",
    },
    DracutCredentialHost {
        label: "netroot, initiator and reverse credentials",
        cmdline: "ro netroot=iscsi:alice:Canary7k:bob:Canary8k@192.0.2.10::3260::\
                  iqn.2026-12.com.example:disk nosmt=force\n",
        secrets: &["Canary7k", "Canary8k"],
        kargs: &["nosmt=force"],
        owed: Some("netroot=<value>"),
        audit_shows: "netroot=REDACTED_PASSWORD_1 ",
    },
    DracutCredentialHost {
        label: "netroot, whole-argument quotes",
        cmdline: "ro \"netroot=iscsi:alice:Canary7k:bob:Canary8k@192.0.2.10::::\
                  iqn.2026-12.com.example:disk\" nosmt=force\n",
        secrets: &["Canary7k", "Canary8k"],
        kargs: &["nosmt=force"],
        owed: Some("netroot=<value>"),
        audit_shows: "\"netroot=REDACTED_PASSWORD_1\"",
    },
    DracutCredentialHost {
        label: "root, reverse credentials",
        cmdline: "ro root=iscsi:alice:Canary7k:bob:Canary8k@192.0.2.10::::\
                  iqn.2026-12.com.example:disk nosmt=force\n",
        secrets: &["Canary7k", "Canary8k"],
        kargs: &["nosmt=force"],
        owed: None,
        audit_shows: "root=REDACTED_PASSWORD_1 ",
    },
    DracutCredentialHost {
        label: "cifspass",
        cmdline: "ro cifsuser=alice cifspass=Canary7k nosmt=force\n",
        secrets: &["Canary7k"],
        kargs: &["cifsuser=alice", "nosmt=force"],
        owed: Some("cifspass=<value>"),
        audit_shows: "cifspass=REDACTED_PASSWORD_1 ",
    },
    DracutCredentialHost {
        label: "netroot, CIFS URL",
        cmdline: "ro netroot=cifs://alice:Canary7k@192.0.2.10/root nosmt=force\n",
        secrets: &["Canary7k"],
        kargs: &["nosmt=force"],
        owed: Some("netroot=<value>"),
        audit_shows: "netroot=REDACTED_PASSWORD_1 ",
    },
    DracutCredentialHost {
        label: "netroot, no credentials",
        cmdline: "ro netroot=iscsi:192.0.2.10::::iqn.2026-12.com.example:disk nosmt=force\n",
        secrets: &[],
        kargs: &[
            "netroot=iscsi:192.0.2.10::::iqn.2026-12.com.example:disk",
            "nosmt=force",
        ],
        owed: None,
        audit_shows: "netroot=iscsi:192.0.2.10::::iqn.2026-12.com.example:disk ",
    },
];

/// One dracut credential host's export tree.
fn assert_dracut_credential_export(host: &DracutCredentialHost, label: &str, tree: &StagingDir) {
    let kargs = read(tree, KARGS_FILE);
    assert_eq!(parse_kargs(&kargs), host.kargs, "{label}:\n{kargs}");
    assert!(!kargs.contains("REDACTED"), "{label}: {kargs}");
    let containerfile = read(tree, "Containerfile");
    match host.owed {
        Some(owed) => assert!(
            containerfile.contains(&format!("#   bootc install to-disk --karg {owed}\n")),
            "{label}:\n{containerfile}"
        ),
        None => assert!(
            !containerfile.contains("bootc install to-disk --karg"),
            "{label}:\n{containerfile}"
        ),
    }
    let audit = read(tree, "audit-report.md");
    assert!(
        audit.contains(host.audit_shows),
        "{label}: the audit's command line:\n{audit}"
    );
    for entry in walk(tree.path()) {
        let Ok(text) = std::fs::read_to_string(&entry) else {
            continue;
        };
        for secret in host.secrets {
            assert!(
                !text.contains(secret),
                "{label}: {} holds {secret:?}",
                entry.display()
            );
        }
    }
}

/// Default redaction reads dracut's own credential forms: an iSCSI root's
/// CHAP credentials in either direction (`netroot=iscsi:` or
/// `root=iscsi:`, `<user>:<password>[:<reverse user>:<reverse
/// password>]@`) and `cifspass=`. Each value is redacted whole, so no
/// password reaches the snapshot, the notices, the audit report's command
/// line or any file of either export, and the argument is left out of the
/// kernel arguments file and owed. An iSCSI root with no credentials is
/// carried as written.
#[test]
fn dracut_credential_forms_are_redacted_and_owed() {
    for host in DRACUT_CREDENTIAL_HOSTS {
        let label = host.label;
        let snap = reload(&scan(SysctlHost::new().file("/proc/cmdline", host.cmdline)));
        let json = serde_json::to_string(&snap).expect("the snapshot serializes");
        let notices: Vec<String> = inspectah_pipeline::render::machine_state::export_notices(&snap)
            .iter()
            .map(|n| n.text().expect("a text entry").to_owned())
            .collect();
        for secret in host.secrets {
            assert!(
                !json.contains(secret),
                "{label}: the snapshot holds {secret:?}"
            );
            assert!(
                notices.iter().all(|n| !n.contains(secret)),
                "{label}: {notices:?}"
            );
        }
        if host.secrets.is_empty() {
            assert!(
                json.contains(ISCSI_TARGET),
                "{label}: the snapshot keeps it"
            );
        }
        let owed_notice = "1 kernel argument left out: the value was redacted. At install \
                           time: bootc install to-disk --karg.";
        assert_eq!(
            notices.iter().any(|n| n == owed_notice),
            host.owed.is_some(),
            "{label}: {notices:?}"
        );

        let from_scan = render_export(&snap);
        assert_dracut_credential_export(host, &format!("{label}, scan export"), &from_scan);
        let from_refine = export_session(&session(&snap));
        assert_dracut_credential_export(host, &format!("{label}, refine export"), &from_refine);
    }
}

/// A host whose `/etc/default/grub` configures the same dracut credential
/// arguments its kernel was booted with.
struct GrubCredentialHost {
    label: &'static str,
    cmdline: &'static str,
    grub: &'static str,
    /// The passwords that must reach no file, each fragment a reader
    /// could recover on its own listed separately.
    secrets: &'static [&'static str],
    /// The arguments owed at install time.
    owed: &'static [&'static str],
    /// What the redacted `/etc/default/grub` row starts and ends with:
    /// its assignment stays, and the rest of the quoted string after the
    /// first credential goes with the credential, as does the rest of
    /// the line when anything but whitespace follows the closing quote.
    grub_starts: &'static str,
    grub_ends: &'static str,
}

const GRUB_CREDENTIAL_HOSTS: &[GrubCredentialHost] = &[
    GrubCredentialHost {
        label: "double quotes, netroot both directions and cifspass",
        cmdline: "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro \
                  netroot=iscsi:alice:Canary7k:bob:Canary8k@192.0.2.10::::\
                  iqn.2026-12.com.example:disk cifspass=Canary9k nosmt=force\n",
        grub: "GRUB_TIMEOUT=5\n\
               GRUB_CMDLINE_LINUX=\"netroot=iscsi:alice:Canary7k:bob:Canary8k@192.0.2.10::::\
               iqn.2026-12.com.example:disk cifspass=Canary9k nosmt=force\"\n",
        secrets: &["Canary7k", "Canary8k", "Canary9k"],
        owed: &["netroot=<value>", "cifspass=<value>"],
        grub_starts: "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"netroot=REDACTED_PASSWORD_",
        grub_ends: "\"\n",
    },
    GrubCredentialHost {
        label: "single quotes, root reverse direction and netroot",
        cmdline: "BOOT_IMAGE=/vmlinuz root=iscsi:alice:Canary7k:bob:Canary8k@192.0.2.10::::\
                  iqn.2026-12.com.example:disk ro \
                  netroot=iscsi:carol:Canary9k@192.0.2.11::::iqn.2026-12.com.example:data \
                  nosmt=force\n",
        grub: "GRUB_CMDLINE_LINUX='root=iscsi:alice:Canary7k:bob:Canary8k@192.0.2.10::::\
               iqn.2026-12.com.example:disk \
               netroot=iscsi:carol:Canary9k@192.0.2.11::::iqn.2026-12.com.example:data \
               nosmt=force'\n",
        secrets: &["Canary7k", "Canary8k", "Canary9k"],
        owed: &["netroot=<value>"],
        grub_starts: "GRUB_CMDLINE_LINUX='root=REDACTED_PASSWORD_",
        grub_ends: "'\n",
    },
    GrubCredentialHost {
        label: "double quotes, an apostrophe in two netroot passwords",
        cmdline: "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro \
                  netroot=iscsi:u:Canary'7k@192.0.2.10::::iqn.example:a \
                  netroot=iscsi:u:Canary'7k@192.0.2.11::::iqn.example:b nosmt=force\n",
        grub: "GRUB_CMDLINE_LINUX=\"netroot=iscsi:u:Canary'7k@192.0.2.10::::iqn.example:a \
               netroot=iscsi:u:Canary'7k@192.0.2.11::::iqn.example:b nosmt=force\"\n",
        secrets: &["Canary", "7k"],
        owed: &["netroot=<value>"],
        grub_starts: "GRUB_CMDLINE_LINUX=\"netroot=REDACTED_PASSWORD_",
        grub_ends: "\"\n",
    },
    GrubCredentialHost {
        label: "double quotes, an escaped-quote netroot value",
        cmdline: "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro \
                  netroot=\"iscsi:u:Canary7k@192.0.2.10::::iqn.example:a\" nosmt=force\n",
        grub: "GRUB_CMDLINE_LINUX=\"quiet netroot=\\\"iscsi:u:Canary7k@192.0.2.10::::\
               iqn.example:a\\\" ro nosmt=force\"\n",
        secrets: &["Canary7k", "Canary", "7k"],
        owed: &["netroot=<value>"],
        grub_starts: "GRUB_CMDLINE_LINUX=\"quiet netroot=REDACTED_PASSWORD_",
        grub_ends: "\"\n",
    },
    GrubCredentialHost {
        label: "double quotes, an escaped-quote cifspass value with a space",
        cmdline: "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro \
                  cifspass=\"Canary 7k\" nosmt=force\n",
        grub: "GRUB_CMDLINE_LINUX=\"quiet cifspass=\\\"Canary 7k\\\" ro nosmt=force\"\n",
        secrets: &["Canary 7k", "Canary", "7k"],
        owed: &["cifspass=<value>"],
        grub_starts: "GRUB_CMDLINE_LINUX=\"quiet cifspass=REDACTED_PASSWORD_",
        grub_ends: "\"\n",
    },
    GrubCredentialHost {
        label: "double quotes, a cifspass suffix the shell joins after the quote",
        cmdline: "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro \
                  cifspass=Canary,7k nosmt=force\n",
        grub: "GRUB_CMDLINE_LINUX=\"quiet nosmt=force cifspass=Canary\",7k\n",
        secrets: &["Canary,7k", ",7k", "7k", "Canary"],
        owed: &["cifspass=<value>"],
        grub_starts: "GRUB_CMDLINE_LINUX=\"quiet nosmt=force cifspass=REDACTED_PASSWORD_",
        grub_ends: "\n",
    },
    GrubCredentialHost {
        label: "double quotes, a CHAP password the shell joins after the quote",
        cmdline: "BOOT_IMAGE=/vmlinuz root=/dev/mapper/rhel-root ro \
                  netroot=iscsi:u,name:Canary7k@192.0.2.10::::iqn.example:a nosmt=force\n",
        grub: "GRUB_CMDLINE_LINUX=\"quiet nosmt=force netroot=iscsi:u\",name:Canary7k@192.0.2.10::::\
               iqn.example:a\n",
        secrets: &["name:Canary7k", "Canary7k", "Canary", "7k"],
        owed: &["netroot=<value>"],
        grub_starts: "GRUB_CMDLINE_LINUX=\"quiet nosmt=force netroot=REDACTED_PASSWORD_",
        grub_ends: "\n",
    },
];

/// When `/etc/default/grub` configures the same credential-bearing dracut
/// arguments as the running kernel, the comparison with kargs.d is still
/// made on the collected file: the row stays an advisory in fixed text,
/// since kargs.d leaves the redacted arguments out and owes them. The
/// row's retained content is redacted from each credential's value to the
/// end of its quoted string, or of the line when the shell would join
/// more to the string, the assignment kept, so no
/// password, nor any fragment of one, reaches the serialized
/// snapshot or any file of either export, and kargs.d holds neither a
/// password nor a placeholder.
#[test]
fn dracut_credentials_in_default_grub_are_redacted_and_owed() {
    for host in GRUB_CREDENTIAL_HOSTS {
        let label = host.label;
        let snap = reload(&scan(
            SysctlHost::new()
                .file("/proc/cmdline", host.cmdline)
                .ghost("grub2-tools", "cng", "/etc/default/grub")
                .file("/etc/default/grub", host.grub),
        ));

        let grub = snap
            .config
            .as_ref()
            .expect("the config section is present")
            .files
            .iter()
            .find(|f| f.path == "/etc/default/grub")
            .unwrap_or_else(|| panic!("{label}: the /etc/default/grub advisory stays"));
        match &grub.disposition {
            inspectah_core::types::Disposition::Informational {
                advisory: Some(inspectah_core::types::ReportAdvisory { rationale, .. }),
            } => assert!(
                rationale.contains("or ones the scan cannot carry"),
                "{label}: the not-carried advisory: {rationale}"
            ),
            other => panic!("{label}: expected an advisory, got {other:?}"),
        }
        assert!(
            grub.content.starts_with(host.grub_starts) && grub.content.ends_with(host.grub_ends),
            "{label}: the file's syntax stays:\n{}",
            grub.content
        );

        let json = serde_json::to_string(&snap).expect("the snapshot serializes");
        for secret in host.secrets {
            assert!(
                !json.contains(secret),
                "{label}: the snapshot holds {secret:?}"
            );
        }

        for (path, tree) in [
            ("scan export", render_export(&snap)),
            ("refine export", export_session(&session(&snap))),
        ] {
            let kargs = read(&tree, KARGS_FILE);
            assert_eq!(parse_kargs(&kargs), ["nosmt=force"], "{label}, {path}");
            assert!(!kargs.contains("REDACTED"), "{label}, {path}: {kargs}");
            assert!(!kargs.contains("iscsi"), "{label}, {path}: {kargs}");
            let containerfile = read(&tree, "Containerfile");
            for owed in host.owed {
                assert!(
                    containerfile.contains(&format!("#   bootc install to-disk --karg {owed}\n")),
                    "{label}, {path}:\n{containerfile}"
                );
            }
            assert!(
                !tree.path().join("config/etc/default/grub").exists(),
                "{label}, {path}: /etc/default/grub is never copied"
            );
            for entry in walk(tree.path()) {
                let Ok(text) = std::fs::read_to_string(&entry) else {
                    continue;
                };
                for secret in host.secrets {
                    assert!(
                        !text.contains(secret),
                        "{label}, {path}: {} holds {secret:?}",
                        entry.display()
                    );
                }
            }
        }
    }
}
