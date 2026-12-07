//! The policy `RUN` (SELinux mode and policy spec § 7.2, § 7.3, § 7.5;
//! decisions 5, 6, 8, 10, 11, 19, 20; § 9.1 "Base subtraction", "Hazards",
//! "Hostile values", "Order and grouping", "Base unknown").
//!
//! Every case is checked on the output contract: the Containerfile's
//! Security & Access Control section and the audit rows the render
//! returns. The comment text is the spec's, written out here rather than
//! read from the renderer.

use inspectah_core::baseline::{BasePath, BaseSelinux, PortLabelKey};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextSource, HostSelinuxMode, LocalModule, ModuleName, SelinuxBoolean,
    SelinuxBooleanConflict, SelinuxContext, SelinuxMode, SelinuxModes,
};
use inspectah_pipeline::render::containerfile::render_containerfile;
use inspectah_pipeline::render::selinux::{SelinuxRow, policy_run};

use crate::selinux_support as sel;

const GATE_B: &str = include_str!("../../../testdata/fixtures/gate-b/rhel10-single.json");

/// The banner of the section the policy `RUN` is written in.
const SECURITY_HEADER: &str = "# === Security & Access Control ===";

/// § 7.5 "Gate B RHEL 10.2 export", after, below the banner.
const GATE_B_AFTER: &str = "\
# SELinux settings from the source host that this base does not already
# have, in one RUN: every RUN that changes the policy stores a full copy of
# it. bootc labels the image's files when it pulls the image, so nothing
# here runs restorecon. Data you restore into /var keeps the labels it
# arrived with; run restorecon -R on it.
# /srv is a link to /var/srv on this base; the equivalence makes /srv rules
# apply there.
# rhcd_t ran permissive on the source host: SELinux logged its denials
# instead of blocking them. Delete its line to enforce it.
RUN setsebool -P httpd_can_network_connect=on httpd_can_network_relay=on \\
 && semanage fcontext -a -e /srv /var/srv \\
 && semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?' \\
 && semanage port -a -t http_port_t -p tcp 8081 \\
 && semanage permissive -a rhcd_t";

/// § 7.5 "Stock no-drift RHEL 10.2 host", after, below the banner.
const STOCK_AFTER: &str = "\
# rhcd_t ran permissive on the source host: SELinux logged its denials
# instead of blocking them. Delete its line to enforce it.
RUN semanage permissive -a rhcd_t";

/// § 7.2 "Base label rules", verbatim.
const BASE_LABEL_COMMENT: &[&str] = &[
    "# This base has local file contexts of its own. Where one of them and a rule",
    "# below match the same path, which wins was not planned; check with",
    "# matchpathcon.",
];

/// § 7.2 hazard (1) for the `/srv` equivalence on a base that maps
/// `/var/srv` to `/opt`, verbatim.
const HAZARD_1_SRV: &[&str] = &[
    "# /var/srv follows /opt in this base, so the /srv equivalence is not added:",
    "# adding it would replace that mapping without an error. Decide which one",
    "# /var/srv should follow and add it with semanage fcontext -a -e.",
];

/// § 7.2 hazard (2) for a rule `spec` of type `type_` under `/var/srv`; the
/// spec's own example is `'/var/srv(/.*)?' httpd_sys_content_t`.
fn hazard_2_srv(spec: &str, type_: &str) -> Vec<String> {
    vec![
        format!("# '{spec}' {type_} is not added: this image labels"),
        "# /var/srv like /srv, so the rule would never apply. Write it for the".into(),
        "# same path under /srv instead.".into(),
    ]
}

const SRV_EQUIVALENCE: &str = "semanage fcontext -a -e /srv /var/srv";
const HTTPD: &str = "httpd_sys_content_t";

fn gate_b() -> InspectionSnapshot {
    InspectionSnapshot::load(GATE_B).expect("the gate B fixture loads")
}

/// The section's body lines, banner excluded; empty when there is no
/// section at all.
fn section(snap: &InspectionSnapshot) -> Vec<String> {
    let out = render_containerfile(snap, None, None);
    if !out.lines().any(|l| l == SECURITY_HEADER) {
        return Vec::new();
    }
    sel::selinux_block(&out)
}

fn text(snap: &InspectionSnapshot) -> String {
    section(snap).join("\n")
}

/// The commands of the section's one `RUN`, in order; panics on a second
/// `RUN` in the section.
fn commands(snap: &InspectionSnapshot) -> Vec<String> {
    let runs = sel::run_instructions(&section(snap));
    assert!(runs.len() <= 1, "more than one RUN:\n{}", text(snap));
    runs.first()
        .map(|run| {
            run.command
                .split(" && ")
                .map(|c| c.trim().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn lines_contain(lines: &[String], expected: &[&str]) -> bool {
    lines
        .windows(expected.len())
        .any(|w| w.iter().zip(expected).all(|(a, b)| a == b))
}

fn rows(snap: &InspectionSnapshot) -> Vec<SelinuxRow> {
    policy_run(snap).audit_rows
}

/// A snapshot whose SELinux section is `host`'s, with the gate B base
/// (RHEL 10.3 store: both virt booleans, `/srv` a link to `var/srv`).
fn on_gate_b_base(edit: impl FnOnce(&mut InspectionSnapshot)) -> InspectionSnapshot {
    let mut snap = gate_b();
    let sel = snap.selinux.as_mut().expect("gate B has SELinux");
    sel.boolean_overrides.clear();
    sel.fcontext_rules.clear();
    sel.port_labels.clear();
    sel.custom_modules.clear();
    edit(&mut snap);
    snap
}

fn base(snap: &mut InspectionSnapshot) -> &mut BaseSelinux {
    &mut snap.baseline.as_mut().expect("a baseline").selinux
}

fn boolean(name: &str, value: bool) -> SelinuxBoolean {
    SelinuxBoolean {
        name: name.into(),
        value,
    }
}

fn permissive_module(name: &str, cil: &str) -> LocalModule {
    LocalModule {
        name: ModuleName::try_from(name.to_string()).expect("a module name"),
        cil: cil.into(),
        redacted: false,
        aggregate: None,
    }
}

// ---------------------------------------------------------------------------
// § 7.5
// ---------------------------------------------------------------------------

#[test]
fn gate_b_policy_run() {
    let snap = gate_b();
    assert_eq!(text(&snap), GATE_B_AFTER);
    let out = render_containerfile(&snap, None, None);
    for absent in [
        "virt_use_nfs",
        "virt_sandbox_use_all_caps",
        "apply-file-contexts",
    ] {
        assert!(!out.contains(absent), "{absent}:\n{out}");
    }
    assert_eq!(
        rows(&snap),
        vec![
            SelinuxRow::BaseHoldsBoolean {
                name: "virt_use_nfs".into(),
                value: true
            },
            SelinuxRow::BaseHoldsBoolean {
                name: "virt_sandbox_use_all_caps".into(),
                value: true
            },
        ]
    );
}

#[test]
fn stock_rhel10_policy_run() {
    let stock = |snap: &mut InspectionSnapshot| {
        let sel = snap.selinux.as_mut().expect("selinux");
        sel.boolean_overrides = vec![
            boolean("virt_use_nfs", true),
            boolean("virt_sandbox_use_all_caps", true),
        ];
        sel.custom_modules = vec![permissive_module(
            "permissive_rhcd_t",
            "(typepermissive rhcd_t)",
        )];
    };
    let snap = on_gate_b_base(stock);
    assert_eq!(text(&snap), STOCK_AFTER);
    let out = render_containerfile(&snap, None, None);
    assert!(
        !out.lines().any(|l| l == sel::SEMANAGE_NAME_LINE),
        "the 10.2 base has semanage:\n{out}"
    );

    // A 9.8 base lacks the package: the install line gains it.
    let nine = on_gate_b_base(|snap| {
        stock(snap);
        let base = snap.baseline.as_mut().expect("a baseline");
        base.packages
            .retain(|_, p| p.name != "policycoreutils-python-utils");
        base.release.version_id = "9.8".into();
    });
    assert_eq!(text(&nine), STOCK_AFTER);
    let out = render_containerfile(&nine, None, None);
    assert!(
        out.lines().any(|l| l == sel::SEMANAGE_NAME_LINE),
        "the 9.8 base lacks semanage:\n{out}"
    );
}

// ---------------------------------------------------------------------------
// Base subtraction (decision 19, the non-module kinds)
// ---------------------------------------------------------------------------

#[test]
fn base_subtraction_rows() {
    // Booleans: the base's name and value, nothing and a row; another
    // value, the line.
    let held = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().boolean_overrides = vec![boolean("virt_use_nfs", true)];
    });
    assert!(section(&held).is_empty(), "{}", text(&held));
    assert_eq!(
        rows(&held),
        vec![SelinuxRow::BaseHoldsBoolean {
            name: "virt_use_nfs".into(),
            value: true
        }]
    );
    let differs = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().boolean_overrides = vec![boolean("virt_use_nfs", false)];
    });
    assert_eq!(commands(&differs), vec!["setsebool -P virt_use_nfs=off"]);
    assert!(rows(&differs).is_empty());

    // Equivalences: the same subject and target in `subs` or `subs_dist`,
    // nothing and a row; another target is hazard (1), below.
    for (case, in_subs) in [("subs", true), ("subs_dist", false)] {
        let held = on_gate_b_base(|snap| {
            snap.selinux.as_mut().unwrap().fcontext_rules = vec![sel::equivalence("/data", "/srv")];
            let base = base(snap);
            if in_subs {
                base.fcontext_rules.push(sel::equivalence("/data", "/srv"));
            } else {
                base.policy_equivalences
                    .insert("/data".into(), "/srv".into());
            }
        });
        assert!(
            !text(&held).contains("-a -e"),
            "{case}: the base holds it:\n{}",
            text(&held)
        );
        assert!(
            rows(&held).contains(&SelinuxRow::BaseHoldsEquivalence {
                subject: "/data".into(),
                labeled_like: "/srv".into()
            }),
            "{case}: {:?}",
            rows(&held)
        );
    }
    let new = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().fcontext_rules = vec![sel::equivalence("/data", "/srv")];
    });
    assert_eq!(commands(&new), vec!["semanage fcontext -a -e /srv /data"]);

    // Ports: the same protocol, port and type in `ports.local`.
    let port_key = |label_type: &str| PortLabelKey {
        protocol: "tcp".into(),
        port: "9000-9010".into(),
        label_type: label_type.into(),
    };
    let held = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().port_labels =
            vec![sel::port_label("http_port_t", "tcp", "9000-9010")];
        base(snap).port_labels.insert(port_key("http_port_t"));
    });
    assert!(section(&held).is_empty(), "{}", text(&held));
    assert_eq!(
        rows(&held),
        vec![SelinuxRow::BaseHoldsPort {
            protocol: "tcp".into(),
            port: "9000-9010".into(),
            label_type: "http_port_t".into()
        }]
    );
    let differs = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().port_labels =
            vec![sel::port_label("http_port_t", "tcp", "9000-9010")];
        base(snap).port_labels.insert(port_key("ssh_port_t"));
    });
    assert_eq!(
        commands(&differs),
        vec!["semanage port -a -t http_port_t -p tcp 9000-9010"]
    );

    // Label rules are never subtracted (decision 10): a rule the base
    // holds is written, and a base with any local label rule adds the
    // comment and a row.
    let rule = || sel::label("/opt/app(/.*)?", FcontextFileType::All, HTTPD);
    let base_rules = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().fcontext_rules = vec![rule()];
        base(snap).fcontext_rules.push(rule());
    });
    assert_eq!(
        commands(&base_rules),
        vec!["semanage fcontext -a -t httpd_sys_content_t '/opt/app(/.*)?'"]
    );
    assert!(
        lines_contain(&section(&base_rules), BASE_LABEL_COMMENT),
        "{}",
        text(&base_rules)
    );
    assert!(rows(&base_rules).contains(&SelinuxRow::BaseLabelRules { count: 1 }));
    let plain = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().fcontext_rules = vec![rule()];
    });
    assert!(
        !lines_contain(&section(&plain), BASE_LABEL_COMMENT),
        "{}",
        text(&plain)
    );
    assert!(rows(&plain).is_empty());
}

#[test]
fn srv_equivalence_from_base_paths() {
    let srv_rule = |snap: &mut InspectionSnapshot| {
        snap.selinux.as_mut().unwrap().fcontext_rules =
            vec![sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD)];
    };
    // `/srv` a `DirectoryLink` to `var/srv`: the equivalence, first.
    let linked = on_gate_b_base(srv_rule);
    assert_eq!(
        commands(&linked),
        vec![
            SRV_EQUIVALENCE.to_string(),
            "semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?'".into()
        ]
    );

    // `subs_dist` already maps it: no line.
    let mapped = on_gate_b_base(|snap| {
        srv_rule(snap);
        base(snap)
            .policy_equivalences
            .insert("/var/srv".into(), "/srv".into());
    });
    assert!(!text(&mapped).contains("-a -e"), "{}", text(&mapped));

    // A link elsewhere, or no link at all: the base is not the layout the
    // equivalence is for, so no line. The base also has `/media` linked to
    // `run/media`, which is not `/srv`.
    for target in [Some("run/srv"), None] {
        let other = on_gate_b_base(|snap| {
            srv_rule(snap);
            let paths = &mut snap.baseline.as_mut().unwrap().paths;
            let key = Destination::new("/srv").unwrap();
            match target {
                Some(target) => {
                    paths.insert(
                        key,
                        BasePath::DirectoryLink {
                            target: target.into(),
                        },
                    );
                }
                None => {
                    paths.remove(&key);
                }
            }
        });
        assert!(
            !text(&other).contains("-a -e"),
            "{target:?}:\n{}",
            text(&other)
        );
    }

    // A host `/var/srv` equivalence the render refuses does not stand in
    // for the mapping: the synthesized one and the label rule are written,
    // the refused value in no instruction line and named in one FIXME.
    let refused_target = "/tmp/$(id)";
    let mixed = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().fcontext_rules = vec![
            sel::equivalence("/var/srv", refused_target),
            sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD),
        ];
    });
    assert_eq!(
        commands(&mixed),
        vec![
            SRV_EQUIVALENCE.to_string(),
            "semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?'".into()
        ],
        "{}",
        text(&mixed)
    );
    let fixmes = section(&mixed)
        .into_iter()
        .filter(|l| l.starts_with("# FIXME") && l.contains(&format!("{refused_target:?}")))
        .count();
    assert_eq!(fixmes, 1, "{}", text(&mixed));
    let out = render_containerfile(&mixed, None, None);
    for line in out.lines().filter(|l| !l.trim_start().starts_with('#')) {
        assert!(
            !line.contains(refused_target),
            "refused value written: {line:?}"
        );
    }

    // No `/srv` rule: no equivalence.
    let opt = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().fcontext_rules =
            vec![sel::label("/srvx(/.*)?", FcontextFileType::All, HTTPD)];
    });
    assert!(!text(&opt).contains("-a -e"), "{}", text(&opt));
}

// ---------------------------------------------------------------------------
// Hazards (decision 6)
// ---------------------------------------------------------------------------

#[test]
fn hazard_1_base_maps_the_subject_elsewhere() {
    // Base `subs` maps `/var/srv` to `/opt`: the comment, no `-a -e`, and
    // the `/srv` rule still written.
    let snap = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().fcontext_rules =
            vec![sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD)];
        base(snap)
            .fcontext_rules
            .push(sel::equivalence("/var/srv", "/opt"));
    });
    assert!(
        lines_contain(&section(&snap), HAZARD_1_SRV),
        "{}",
        text(&snap)
    );
    assert_eq!(
        commands(&snap),
        vec!["semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?'"]
    );
    assert!(rows(&snap).contains(&SelinuxRow::EquivalenceHazard {
        subject: "/var/srv".into(),
        labeled_like: "/srv".into(),
        base_target: "/opt".into(),
    }));

    // A host equivalence whose subject `subs_dist` maps elsewhere.
    let snap = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().fcontext_rules = vec![sel::equivalence("/data2", "/data")];
        base(snap)
            .policy_equivalences
            .insert("/data2".into(), "/elsewhere".into());
    });
    assert!(
        lines_contain(
            &section(&snap),
            &[
                "# /data2 follows /elsewhere in this base, so the /data equivalence is not added:",
                "# adding it would replace that mapping without an error. Decide which one",
                "# /data2 should follow and add it with semanage fcontext -a -e.",
            ]
        ),
        "{}",
        text(&snap)
    );
    assert!(commands(&snap).is_empty(), "{}", text(&snap));
}

#[test]
fn hazard_2_rule_under_a_known_subject() {
    let refused = [
        "/var/srv",
        "/var/srv(/.*)?",
        "/var/srv(/.*)?$",
        "/var/srv/www(/.*)?",
        "/var/srv.d",
    ];
    let mut rules = vec![sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD)];
    rules.extend(
        refused
            .iter()
            .map(|spec| sel::label(spec, FcontextFileType::All, HTTPD)),
    );
    rules.push(sel::label("/var/srvx", FcontextFileType::All, HTTPD));
    let snap = on_gate_b_base(|snap| snap.selinux.as_mut().unwrap().fcontext_rules = rules);
    let lines = section(&snap);
    for spec in refused {
        let comment = hazard_2_srv(spec, HTTPD);
        let comment: Vec<&str> = comment.iter().map(String::as_str).collect();
        assert!(lines_contain(&lines, &comment), "{spec}:\n{}", text(&snap));
        assert!(
            rows(&snap).contains(&SelinuxRow::LabelRuleHazard {
                spec: spec.into(),
                subject: "/var/srv".into(),
                labeled_like: "/srv".into(),
            }),
            "{spec}"
        );
    }
    assert_eq!(
        commands(&snap),
        vec![
            SRV_EQUIVALENCE.to_string(),
            "semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?'".into(),
            "semanage fcontext -a -t httpd_sys_content_t /var/srvx".into(),
        ]
    );

    // No baseline: the host's own equivalence is the known subject.
    let mut unknown = sel::snapshot_rules(vec![
        sel::equivalence("/data2", "/data"),
        sel::label("/data2(/.*)?", FcontextFileType::All, HTTPD),
    ]);
    unknown.baseline = None;
    assert!(
        lines_contain(
            &section(&unknown),
            &[
                "# '/data2(/.*)?' httpd_sys_content_t is not added: this image labels",
                "# /data2 like /data, so the rule would never apply. Write it for the",
                "# same path under /data instead.",
            ]
        ),
        "{}",
        text(&unknown)
    );
    assert_eq!(
        commands(&unknown),
        vec!["semanage fcontext -a -e /data /data2"]
    );
}

// ---------------------------------------------------------------------------
// Hostile values (decision 11)
// ---------------------------------------------------------------------------

#[test]
fn hostile_values_never_reach_instructions() {
    const HOSTILE: &[&str] = &["; touch /pwned", "$(id)", "'", "a\nRUN touch /pwned"];
    let ctx = |type_: &str| SelinuxContext {
        user: "system_u".into(),
        role: "object_r".into(),
        type_: type_.into(),
        level: Some("s0".into()),
    };
    for value in HOSTILE {
        let cases: Vec<(&str, InspectionSnapshot)> = vec![
            (
                "boolean name",
                on_gate_b_base(|snap| {
                    snap.selinux.as_mut().unwrap().boolean_overrides = vec![boolean(value, true)];
                }),
            ),
            (
                "port type",
                on_gate_b_base(|snap| {
                    snap.selinux.as_mut().unwrap().port_labels =
                        vec![sel::port_label(value, "tcp", "8081")];
                }),
            ),
            (
                "context type",
                on_gate_b_base(|snap| {
                    snap.selinux.as_mut().unwrap().fcontext_rules = vec![sel::label_with(
                        "/opt/app",
                        FcontextFileType::All,
                        ctx(value),
                    )];
                }),
            ),
            (
                "label spec",
                on_gate_b_base(|snap| {
                    snap.selinux.as_mut().unwrap().fcontext_rules =
                        vec![sel::label(value, FcontextFileType::All, HTTPD)];
                }),
            ),
            (
                "equivalence subject",
                on_gate_b_base(|snap| {
                    snap.selinux.as_mut().unwrap().fcontext_rules =
                        vec![sel::equivalence(value, "/data")];
                }),
            ),
            (
                "equivalence target",
                on_gate_b_base(|snap| {
                    snap.selinux.as_mut().unwrap().fcontext_rules =
                        vec![sel::equivalence("/data2", value)];
                }),
            ),
        ];
        for (kind, snap) in cases {
            let lines = section(&snap);
            let literal = format!("{value:?}");
            let fixmes: Vec<&String> = lines
                .iter()
                .filter(|l| l.starts_with("# FIXME") && l.contains(&literal))
                .collect();
            assert_eq!(fixmes.len(), 1, "{kind} {value:?}:\n{}", text(&snap));
            assert!(
                commands(&snap).is_empty(),
                "{kind} {value:?}:\n{}",
                text(&snap)
            );
            let out = render_containerfile(&snap, None, None);
            for line in out.lines().filter(|l| !l.trim_start().starts_with('#')) {
                assert!(
                    !line.contains("pwned") && !line.contains("$(id)"),
                    "{kind} {value:?} reached an instruction: {line:?}"
                );
            }
        }
    }

    // A fleet host name with a newline stays one comment line.
    let fleet = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().boolean_conflicts = vec![SelinuxBooleanConflict {
            name: "httpd_can_network_connect".into(),
            on_hosts: vec!["web1\nRUN touch /pwned".into()],
            off_hosts: vec!["web2".into()],
        }];
    });
    let out = render_containerfile(&fleet, None, None);
    assert!(
        out.lines().any(
            |l| l.starts_with("# FIXME: boolean httpd_can_network_connect")
                && l.contains("web1")
                && l.contains("RUN touch /pwned")
        ),
        "{out}"
    );
    assert!(!out.lines().any(|l| l.starts_with("RUN touch")), "{out}");

    // A valid module name over an invalid CIL name is no permissive
    // domain: no `semanage permissive` line, and no FIXME names the module
    // or its type. Task 9 loads it as a module.
    for (name, cil) in [
        ("permissive_-x", "(typepermissive -x)"),
        ("permissive_9x", "(typepermissive 9x)"),
    ] {
        let snap = on_gate_b_base(|snap| {
            snap.selinux.as_mut().unwrap().custom_modules = vec![permissive_module(name, cil)];
        });
        let out = render_containerfile(&snap, None, None);
        assert!(!out.contains("semanage permissive"), "{name}:\n{out}");
        let domain = name.trim_start_matches("permissive_");
        assert!(
            !out.lines().any(|l| l.contains(&format!("{domain:?}"))),
            "{name}:\n{out}"
        );
        assert!(
            !out.lines()
                .any(|l| l.trim_start().starts_with("# FIXME") && l.contains(name)),
            "{name}:\n{out}"
        );
    }
}

// ---------------------------------------------------------------------------
// Order and grouping
// ---------------------------------------------------------------------------

#[test]
fn policy_run_order() {
    let snap = on_gate_b_base(|snap| {
        let sel = snap.selinux.as_mut().unwrap();
        sel.mode = SelinuxModes::Host(HostSelinuxMode {
            configured: Some(SelinuxMode::Permissive),
            policy_type: Some("targeted".into()),
            ..Default::default()
        });
        sel.boolean_overrides = vec![
            boolean("httpd_can_network_connect", true),
            boolean("httpd_use_nfs", false),
        ];
        // Labels before equivalences in the store: the RUN still writes
        // every equivalence first, then the labels in store order.
        sel.fcontext_rules = vec![
            sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD),
            sel::label("/opt/data(/.*)?", FcontextFileType::Directory, HTTPD),
            sel::equivalence("/data2", "/data"),
            sel::unlabel("/opt/cache", FcontextFileType::All),
        ];
        sel.port_labels = vec![
            sel::port_label("http_port_t", "tcp", "8081"),
            sel::port_label("dns_port_t", "udp", "5353"),
        ];
        sel.custom_modules = vec![
            permissive_module("permissive_rhcd_t", "(typepermissive rhcd_t)"),
            permissive_module("permissive_httpd_t", "(typepermissive httpd_t)\n"),
        ];
    });
    assert_eq!(
        commands(&snap),
        vec![
            "sed -i 's/^SELINUX=.*/SELINUX=permissive/' /etc/selinux/config",
            "setsebool -P httpd_can_network_connect=on httpd_use_nfs=off",
            SRV_EQUIVALENCE,
            "semanage fcontext -a -e /data /data2",
            "semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?'",
            "semanage fcontext -a -f d -t httpd_sys_content_t '/opt/data(/.*)?'",
            "semanage fcontext -a -t '<<none>>' /opt/cache",
            "semanage port -a -t http_port_t -p tcp 8081",
            "semanage port -a -t dns_port_t -p udp 5353",
            "semanage permissive -a rhcd_t",
            "semanage permissive -a httpd_t",
        ],
        "{}",
        text(&snap)
    );
    let lines = section(&snap);
    let run_at = lines
        .iter()
        .position(|l| l.starts_with("RUN "))
        .expect("a RUN");
    assert!(
        lines[..run_at].iter().all(|l| l.starts_with('#')),
        "one comment block, then the RUN:\n{}",
        text(&snap)
    );
    // The teaching comments in § 7.3's order: mode, local policy, `/srv`,
    // permissive domains.
    let at = |needle: &str| {
        lines
            .iter()
            .position(|l| l.starts_with(needle))
            .unwrap_or_else(|| panic!("{needle}:\n{}", text(&snap)))
    };
    let order = [
        at("# SELinux mode: the source host booted permissive"),
        at("# SELinux settings from the source host"),
        at("# /srv is a link to /var/srv on this base"),
        at("# rhcd_t ran permissive on the source host"),
        at("# httpd_t ran permissive on the source host"),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{}", text(&snap));
}

/// No fixture's Containerfile carries the script or its listing and
/// delete steps, and no SELinux section carries `||`.
#[test]
fn policy_run_fixtures_carry_no_script() {
    for (name, snap) in sel::renderable_fixtures() {
        let out = render_containerfile(&snap, None, None);
        for absent in [
            "apply-file-contexts",
            "semanage fcontext -l",
            "semanage fcontext -d",
        ] {
            assert!(!out.contains(absent), "{name}: {absent}");
        }
        if out.lines().any(|l| l == SECURITY_HEADER) {
            let block = sel::selinux_block(&out).join("\n");
            assert!(!block.contains("||"), "{name}:\n{block}");
        }
    }
}

#[test]
fn booleans_only_no_copy() {
    let snap = on_gate_b_base(|snap| {
        snap.selinux.as_mut().unwrap().boolean_overrides = vec![
            boolean("httpd_can_network_connect", true),
            boolean("httpd_use_nfs", false),
        ];
    });
    let lines = section(&snap);
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("RUN ")).count(),
        1,
        "{}",
        text(&snap)
    );
    assert!(
        lines
            .iter()
            .any(|l| l == "RUN setsebool -P httpd_can_network_connect=on httpd_use_nfs=off"),
        "{}",
        text(&snap)
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("COPY ")),
        "{}",
        text(&snap)
    );
    let out = render_containerfile(&snap, None, None);
    assert!(
        !out.contains("semanage"),
        "setsebool needs no semanage:\n{out}"
    );
}

#[test]
fn empty_settings_no_section() {
    // Every setting the base already holds, or none at all: no section.
    for snap in [
        on_gate_b_base(|_| {}),
        on_gate_b_base(|snap| {
            snap.selinux.as_mut().unwrap().boolean_overrides = vec![boolean("virt_use_nfs", true)];
        }),
    ] {
        let out = render_containerfile(&snap, None, None);
        assert!(
            !out.lines().any(|l| l == SECURITY_HEADER),
            "an empty SELinux section:\n{out}"
        );
        assert!(policy_run(&snap).commands.is_empty());
    }
}

#[test]
fn base_unknown_policy_run() {
    let mut snap = sel::snapshot(
        vec![
            sel::label("/srv/www(/.*)?", FcontextFileType::All, HTTPD),
            sel::equivalence("/var/srv", "/opt"),
            sel::label("/var/srv/data(/.*)?", FcontextFileType::All, HTTPD),
        ],
        FcontextSource::PolicyStore,
        vec![sel::port_label("http_port_t", "tcp", "8081")],
    );
    let sel = snap.selinux.as_mut().unwrap();
    sel.boolean_overrides = vec![boolean("virt_use_nfs", true)];
    assert!(snap.baseline.is_none());
    // No subtraction: the base's usual boolean is written. No `/srv`
    // equivalence of the render's own, since no base layout was read, and
    // no hazard (1): the host's `/var/srv = /opt` is written. Hazard (2)
    // runs against the host's equivalences.
    assert_eq!(
        commands(&snap),
        vec![
            "setsebool -P virt_use_nfs=on",
            "semanage fcontext -a -e /opt /var/srv",
            "semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?'",
            "semanage port -a -t http_port_t -p tcp 8081",
        ],
        "{}",
        text(&snap)
    );
    assert!(
        lines_contain(
            &section(&snap),
            &[
                "# '/var/srv/data(/.*)?' httpd_sys_content_t is not added: this image labels",
                "# /var/srv like /opt, so the rule would never apply. Write it for the",
                "# same path under /opt instead.",
            ]
        ),
        "{}",
        text(&snap)
    );
    // The base is taken as enforcing: an enforcing host gets no `sed`.
    assert!(!text(&snap).contains("sed -i"), "{}", text(&snap));
    assert!(
        !rows(&snap)
            .iter()
            .any(|r| matches!(r, SelinuxRow::EquivalenceHazard { .. })),
        "{:?}",
        rows(&snap)
    );
}
