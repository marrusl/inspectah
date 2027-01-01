//! A value under an upper-case name that ends in `_AUTH`, as services take a
//! login in a variable (`QUEUE_AUTH=user:password`), checked through the whole
//! `redact()` pass.

use crate::redaction_vendor_tokens_test::{config_snapshot, redacted, survivors};
use inspectah_core::types::Disposition;
use inspectah_core::types::config::ConfigFileEntry;
use inspectah_core::types::containers::{ComposeFile, ContainerSection};
use inspectah_core::types::nonrpm::NonRpmSoftwareSection;
use inspectah_core::types::scheduled::{CronJob, Crontab, ScheduledTaskSection};
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};
use inspectah_pipeline::render::secrets::render_secrets_review;

const PW: &str = "REDACTED_PASSWORD_1";

const ENV: &str = "/opt/app/.env";
const SYSCONFIG: &str = "/etc/sysconfig/app";
const UNIT: &str = "/etc/systemd/system/app.service";
const DROP_IN: &str = "/etc/systemd/system/app.service.d/10-env.conf";
const QUADLET: &str = "/etc/containers/systemd/app.container";
const SCRIPT: &str = "/etc/app/start.sh";
const CRONTAB: &str = "/etc/cron.d/app";
const YAML: &str = "/etc/app/app.yaml";
const COMPOSE: &str = "/etc/app/compose.yml";
const JSON: &str = "/etc/app/app.json";
const CONF: &str = "/etc/app/app.conf";

/// A path and a text in it with one credential.
const FORMS: &[(&str, &str)] = &[
    (ENV, "QUEUE_AUTH=FAKE-x\n"),
    (SYSCONFIG, "QUEUE_AUTH=FAKE-x\n"),
    (UNIT, "[Service]\nEnvironment=QUEUE_AUTH=FAKE-x\n"),
    (DROP_IN, "[Service]\nEnvironment=QUEUE_AUTH=FAKE-x\n"),
    (DROP_IN, "[Service]\nEnvironment=\"QUEUE_AUTH=FAKE-x y\"\n"),
    (SYSCONFIG, "QUEUE_AUTH=\"FAKE-x y\"\n"),
    (SCRIPT, "export QUEUE_AUTH=FAKE-x\n"),
    (CRONTAB, "QUEUE_AUTH=FAKE-x\n"),
    (CRONTAB, "0 2 * * * root QUEUE_AUTH=FAKE-x /usr/bin/sync\n"),
    (
        COMPOSE,
        "    environment:\n      - name: QUEUE_AUTH\n        value: FAKE-x\n",
    ),
    (YAML, "env:\n  - name: QUEUE_AUTH\n    value: FAKE-x\n"),
    (YAML, "env:\n  QUEUE_AUTH: FAKE-x\n"),
    (COMPOSE, "    environment:\n      QUEUE_AUTH: FAKE-x\n"),
    (COMPOSE, "    environment:\n      - QUEUE_AUTH=FAKE-x\n"),
    (COMPOSE, "    environment:\n      - \"QUEUE_AUTH=FAKE-x\"\n"),
    (JSON, "{\"QUEUE_AUTH\": \"FAKE-x\"}\n"),
];

/// Each form loses its value, and the review lists it once.
#[test]
fn a_value_under_an_auth_name_goes_in_each_form() {
    let mut failures = Vec::new();
    for (path, text) in FORMS {
        let mut snapshot = config_snapshot(path, text);
        redact(&mut snapshot, &RedactOptions::default());
        let left = survivors(&snapshot, &["FAKE-x".to_owned()]);
        let listed = render_secrets_review(&snapshot)
            .lines()
            .filter(|line| line.contains(path))
            .count();
        if !left.is_empty() || snapshot.redactions.len() != 1 || listed != 1 {
            failures.push(format!(
                "{path}: {text:?}\n  {} left, {} findings, {listed} rows",
                left.len(),
                snapshot.redactions.len()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A path, a text in it whose value starts as a setting does, and what is
/// left of it, `@` for the placeholder.
const VALUES_THAT_START_AS_A_SETTING: &[(&str, &str, &str)] = &[
    // Inside quotes, `#` and a bracket are part of the value.
    (
        UNIT,
        "[Service]\nEnvironment=\"QUEUE_AUTH=plain # x\"\n",
        "[Service]\nEnvironment=\"QUEUE_AUTH=@\"\n",
    ),
    (
        DROP_IN,
        "[Service]\nEnvironment=\"QUEUE_AUTH=login]\"\n",
        "[Service]\nEnvironment=\"QUEUE_AUTH=@\n",
    ),
    (
        QUADLET,
        "[Container]\nEnvironment='QUEUE_AUTH=plain # x'\n",
        "[Container]\nEnvironment='QUEUE_AUTH=@'\n",
    ),
    (CRONTAB, "QUEUE_AUTH=\"plain # x\"\n", "QUEUE_AUTH=@\n"),
    (
        CRONTAB,
        "0 2 * * * root QUEUE_AUTH=\"plain # x\" /usr/bin/sync\n",
        "0 2 * * * root QUEUE_AUTH=@ /usr/bin/sync\n",
    ),
    (ENV, "QUEUE_AUTH='login]'\n", "QUEUE_AUTH=@\n"),
    (ENV, "QUEUE_AUTH=\"plain # x\"\n", "QUEUE_AUTH=@\n"),
    (SYSCONFIG, "QUEUE_AUTH=\"plain # x\"\n", "QUEUE_AUTH=@\n"),
    (SYSCONFIG, "QUEUE_AUTH=\"login]\"\n", "QUEUE_AUTH=@\n"),
    (
        COMPOSE,
        "  QUEUE_AUTH: \"plain # x\"\n",
        "  QUEUE_AUTH: @\n",
    ),
    (COMPOSE, "  QUEUE_AUTH: 'login]'\n", "  QUEUE_AUTH: @\n"),
    (
        COMPOSE,
        "  - \"QUEUE_AUTH=plain # x\"\n",
        "  - \"QUEUE_AUTH=@\"\n",
    ),
    (YAML, "QUEUE_AUTH: \"plain # x\"\n", "QUEUE_AUTH: @\n"),
    (
        YAML,
        "- name: QUEUE_AUTH\n  value: \"plain # x\"\n",
        "- name: QUEUE_AUTH\n  value: \"@\"\n",
    ),
    (
        YAML,
        "- name: QUEUE_AUTH\n  value: 'login]'\n",
        "- name: QUEUE_AUTH\n  value: '@'\n",
    ),
    (
        JSON,
        "{\"QUEUE_AUTH\": \"plain # x\", \"b\": 1}\n",
        "{\"QUEUE_AUTH\": @ \"b\": 1}\n",
    ),
    (
        JSON,
        "{\"QUEUE_AUTH\": \"login]\"}\n",
        "{\"QUEUE_AUTH\": @\n",
    ),
    // A scheme and a credential, as HTTP writes them.
    (
        UNIT,
        "[Service]\nEnvironment=QUEUE_AUTH=Basic dXNlcjpwYXNz B=y\n",
        "[Service]\nEnvironment=QUEUE_AUTH=@ B=y\n",
    ),
    (
        DROP_IN,
        "[Service]\nEnvironment=A=x QUEUE_AUTH=Bearer FAKE-x\n",
        "[Service]\nEnvironment=A=x QUEUE_AUTH=@\n",
    ),
    (
        QUADLET,
        "[Container]\nEnvironment=QUEUE_AUTH=Basic dXNlcjpwYXNz\n",
        "[Container]\nEnvironment=QUEUE_AUTH=@\n",
    ),
    (
        CRONTAB,
        "0 2 * * * root curl -H \"QUEUE_AUTH: Basic dXNlcjpwYXNz\" localhost\n",
        "0 2 * * * root curl -H \"QUEUE_AUTH: @\" localhost\n",
    ),
    (CRONTAB, "QUEUE_AUTH=Basic dXNlcjpwYXNz\n", "QUEUE_AUTH=@\n"),
    (ENV, "QUEUE_AUTH=Basic dXNlcjpwYXNz\n", "QUEUE_AUTH=@\n"),
    (
        SYSCONFIG,
        "QUEUE_AUTH=Basic dXNlcjpwYXNz # a note\n",
        "QUEUE_AUTH=@ # a note\n",
    ),
    (
        SYSCONFIG,
        "export QUEUE_AUTH=Token FAKE-x\n",
        "export QUEUE_AUTH=@\n",
    ),
    (
        "/opt/app/.env.local",
        "QUEUE_AUTH=Basic dXNlcjpwYXNz\n",
        "QUEUE_AUTH=@\n",
    ),
    (
        "/opt/app/app.env",
        "export QUEUE_AUTH=Basic dXNlcjpwYXNz\n",
        "export QUEUE_AUTH=@\n",
    ),
    (
        "/etc/sysconfig/app.d/queue",
        "QUEUE_AUTH=Basic dXNlcjpwYXNz\n",
        "QUEUE_AUTH=@\n",
    ),
    (
        "/etc/sysconfig/app.rpmsave",
        "QUEUE_AUTH=Basic dXNlcjpwYXNz\n",
        "QUEUE_AUTH=@\n",
    ),
    (
        "etc/default/app",
        "QUEUE_AUTH=Basic dXNlcjpwYXNz\n",
        "QUEUE_AUTH=@\n",
    ),
    (
        "/etc/environment",
        "QUEUE_AUTH=Basic dXNlcjpwYXNz\n",
        "QUEUE_AUTH=@\n",
    ),
    (
        COMPOSE,
        "  QUEUE_AUTH: Basic dXNlcjpwYXNz\n",
        "  QUEUE_AUTH: @\n",
    ),
    (
        COMPOSE,
        "  - QUEUE_AUTH=Basic dXNlcjpwYXNz\n",
        "  - QUEUE_AUTH=@\n",
    ),
    (YAML, "QUEUE_AUTH: Basic dXNlcjpwYXNz\n", "QUEUE_AUTH: @\n"),
    (
        YAML,
        "QUEUE_AUTH: login FAKE-x # a note\n",
        "QUEUE_AUTH: @ # a note\n",
    ),
    (
        YAML,
        "- QUEUE_AUTH=Basic dXNlcjpwYXNz\n",
        "- QUEUE_AUTH=@\n",
    ),
    (
        YAML,
        "- name: QUEUE_AUTH\n  value: Basic dXNlcjpwYXNz\n",
        "- name: QUEUE_AUTH\n  value: @\n",
    ),
    (
        YAML,
        "env: {QUEUE_AUTH: ApiKey FAKE-x, B: y}\n",
        "env: {QUEUE_AUTH: @, B: y}\n",
    ),
    (
        JSON,
        "{\"QUEUE_AUTH\": \"Basic dXNlcjpwYXNz\"}\n",
        "{\"QUEUE_AUTH\": @\n",
    ),
    (
        QUADLET,
        "PodmanArgs=-e QUEUE_AUTH=Basic\\ dXNlcjpwYXNz -q\n",
        "PodmanArgs=-e QUEUE_AUTH=@ -q\n",
    ),
    // Under the other credential names, where the scheme alone went.
    (YAML, "API_TOKEN: Bearer FAKE-x\n", "API_TOKEN: @\n"),
    (SYSCONFIG, "API_TOKEN=Bearer FAKE-x\n", "API_TOKEN=@\n"),
    (
        UNIT,
        "Environment=API_TOKEN=Bearer FAKE-x\n",
        "Environment=API_TOKEN=@\n",
    ),
];

/// A value is a setting only when the whole of it is one, and the review
/// lists a credential that starts as one does once.
#[test]
fn a_value_that_starts_as_a_setting_goes_whole() {
    let mut failures = Vec::new();
    for (path, text, want) in VALUES_THAT_START_AS_A_SETTING {
        let mut snapshot = config_snapshot(path, text);
        redact(&mut snapshot, &RedactOptions::default());
        let listed = render_secrets_review(&snapshot)
            .lines()
            .filter(|line| line.contains(path))
            .count();
        let findings = snapshot.redactions.len();
        let after = &snapshot.config.as_ref().unwrap().files[0].content;
        let placeholder = if *path == COMPOSE && !after.contains(PW) {
            "<REDACTED>"
        } else {
            PW
        };
        if *after != want.replace('@', placeholder) || findings != 1 || listed != 1 {
            failures.push(format!(
                "{path}: {text:?}\n  gave {after:?}, {findings} findings, {listed} rows"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// What follows a setting after a space is a credential only where the
/// format lets a value go on: not the next assignment, member or comment,
/// not a command, and not a variable.
#[test]
fn what_follows_a_setting_stays() {
    let mut failures = Vec::new();
    for (path, text) in [
        (UNIT, "Environment=SMTP_AUTH=login B=y\n"),
        (UNIT, "Environment=SMTP_AUTH=login \"B=y z\"\n"),
        (UNIT, "ExecStart=/usr/bin/env SMTP_AUTH=login agent --run\n"),
        (UNIT, "ExecStart=/bin/sh -c \"SMTP_AUTH=login agent\"\n"),
        (JSON, "{\"SMTP_AUTH\": \"login\", \"b\": \"c\"}\n"),
        (JSON, "{\"env\": [\"SMTP_AUTH=login\", \"B=y\"]}\n"),
        (JSON, "[\"sh\", \"-c\", \"SMTP_AUTH=login agent\"]\n"),
        (YAML, "{SMTP_AUTH: login, B: y}\n"),
        (YAML, "- SMTP_AUTH=login agent --run\n"),
        (YAML, "run: |\n  SMTP_AUTH=login agent\n"),
        (SCRIPT, "SMTP_AUTH=login agent --run\n"),
        ("/etc/app/start", "#!/bin/sh\nSMTP_AUTH=login agent\n"),
        (
            "/etc/profile",
            "SMTP_AUTH=login /usr/local/bin/check-mail\n",
        ),
        ("/etc/profile.rpmsave", "SMTP_AUTH=login agent\n"),
        (
            "/etc/sysconfig/app-start",
            "#!/bin/sh\nSMTP_AUTH=login agent\n",
        ),
        (
            YAML,
            "command:\n  - sh\n  - -c\n  - SMTP_AUTH=login agent\n",
        ),
        (CRONTAB, "0 2 * * * root SMTP_AUTH=login agent --run\n"),
        (SYSCONFIG, "SMTP_AUTH=login B=y\n"),
        (SYSCONFIG, "SMTP_AUTH=login # a note\n"),
        (SYSCONFIG, "SMTP_AUTH=login && agent\n"),
        (SYSCONFIG, "SMTP_AUTH=true agent\n"),
        ("/etc/app/sources", "passwd: ldap files\n"),
        (YAML, "QUEUE_AUTH: Basic ${QUEUE_LOGIN}\n"),
        (SCRIPT, "curl -H \"QUEUE_AUTH: Basic $LOGIN\" localhost\n"),
    ] {
        let (after, names) = redacted(path, text);
        if after != text || !names.is_empty() {
            failures.push(format!("{path}: {text:?}\n  gave {after:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The sections that keep a file's text of their own.
#[test]
fn a_value_under_an_auth_name_goes_in_each_section() {
    let mut snapshot = config_snapshot(CONF, "x = 1\n");
    snapshot.non_rpm_software = Some(NonRpmSoftwareSection {
        env_files: vec![ConfigFileEntry {
            path: ENV.into(),
            content: "QUEUE_AUTH=FAKE-env\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snapshot.containers = Some(ContainerSection {
        compose_files: vec![ComposeFile {
            path: COMPOSE.into(),
            raw_content: Some("- name: QUEUE_AUTH\n  value: FAKE-compose\n".into()),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snapshot.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![CronJob::personal(
            "alice",
            Crontab::Text("QUEUE_AUTH=FAKE-cron\n0 2 * * * /usr/bin/sync\n".into()),
        )],
        ..Default::default()
    });
    redact(&mut snapshot, &RedactOptions::default());
    let left = survivors(
        &snapshot,
        &["FAKE-env", "FAKE-compose", "FAKE-cron"].map(str::to_owned),
    );
    assert!(left.is_empty(), "{}", left.join("\n"));
}

/// A switch, the name of a method and a variable are no credential.
#[test]
fn a_setting_under_an_auth_name_stays() {
    const METHODS: &[&str] = &[
        "basic", "digest", "plain", "login", "cram-md5", "ntlm", "gssapi", "kerberos", "ldap",
        "pam", "oauth2", "none",
    ];
    const SWITCHES: &[&str] = &["true", "false", "yes", "no", "on", "off", "0", "1"];
    let mut failures = Vec::new();
    let mut check = |path: &str, text: String| {
        let (after, names) = redacted(path, &text);
        if after != text || !names.is_empty() {
            failures.push(format!(
                "{path}: {text:?}\n  gave {after:?}\n  with {names:?}"
            ));
        }
    };
    for word in METHODS.iter().chain(SWITCHES) {
        for word in [(*word).to_owned(), word.to_uppercase()] {
            for (path, text) in [
                (CONF, format!("SMTP_AUTH={word}\n")),
                (CONF, format!("SMTP_AUTH = {word} # a note\n")),
                (SYSCONFIG, format!("SMTP_AUTH=\"{word}\"\n")),
                (UNIT, format!("Environment=SMTP_AUTH={word} X=1\n")),
                (UNIT, format!("Environment=\"SMTP_AUTH={word}\" \"X=1\"\n")),
                (YAML, format!("- name: SMTP_AUTH\n  value: \"{word}\"\n")),
                (YAML, format!("SMTP_AUTH: '{word}'\n")),
                (JSON, format!("{{\"SMTP_AUTH\": \"{word}\", \"x\": 1}}\n")),
                (COMPOSE, format!("      SMTP_AUTH: {word}\n")),
                (COMPOSE, format!("      - SMTP_AUTH={word}\n")),
                (COMPOSE, format!("      - \"SMTP_AUTH={word}\"\n")),
            ] {
                check(path, text);
            }
        }
    }
    for path in [SYSCONFIG, COMPOSE] {
        check(path, "QUEUE_AUTH=${QUEUE_LOGIN}\n".into());
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The words are exempt as the whole value and under these names only.
#[test]
fn a_value_that_holds_a_method_s_name_goes() {
    for (path, text, want) in [
        (CONF, "QUEUE_AUTH=login-9", "QUEUE_AUTH=@"),
        (CONF, "QUEUE_AUTH=login OAK9", "QUEUE_AUTH=@"),
        (CONF, "QUEUE_AUTH=login,OAK9", "QUEUE_AUTH=@"),
        (SYSCONFIG, "QUEUE_AUTH=\"basic OAK9\"", "QUEUE_AUTH=@"),
        (
            UNIT,
            "Environment=\"QUEUE_AUTH=basic OAK9\"",
            "Environment=\"QUEUE_AUTH=@\"",
        ),
        (CONF, "DB_PASSWORD=login", "DB_PASSWORD=@"),
    ] {
        assert_eq!(redacted(path, text).0, want.replace('@', PW), "{text}");
    }
}

/// A lower-case directive configures a service, and a name that only holds
/// the word names something else.
#[test]
fn a_directive_that_ends_in_auth_stays() {
    for (path, text) in [
        (CONF, "require_auth = true\n"),
        (CONF, "proxy_auth = REQUIRED-x\n"),
        ("/etc/squid/squid.conf", "acl users proxy_auth REQUIRED\n"),
        ("/etc/nginx/conf.d/app.conf", "auth_basic \"Staff only\";\n"),
        (YAML, "http_auth: staff-realm\n"),
        (YAML, "- name: http_auth\n  value: staff-realm\n"),
        (CONF, "Http_AUTH=staff-realm\n"),
        (SYSCONFIG, "SSH_AUTH_SOCK=/run/agent.sock\n"),
        (SYSCONFIG, "REGISTRY_AUTH_FILE=/etc/app/auth.json\n"),
        (SYSCONFIG, "OAUTH=staff-realm\n"),
        (CONF, "# QUEUE_AUTH=FAKE-x\n"),
        (SYSCONFIG, "QUEUE_AUTH=\n"),
    ] {
        assert_eq!(redacted(path, text), (text.to_owned(), vec![]));
    }
}
