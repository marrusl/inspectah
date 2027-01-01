//! Vendor credentials redaction knows by their own form, under any key or
//! none, checked over the whole `redact()` pass and every exported file.
//!
//! Every fake is built from parts at run time, so no format-valid token is
//! in this source for a secret scanner to report.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{ComposeFile, ContainerSection, QuadletUnit};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::network::NetworkSection;
use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
use inspectah_core::types::scheduled::{CronJob, Crontab, ScheduledTaskSection};
use inspectah_core::types::users::UserGroupSection;
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};
use inspectah_pipeline::redaction::in_place::secrets_in_place;
use inspectah_pipeline::render::render_all;
use inspectah_pipeline::render::secrets::render_secrets_review;

/// `tag` padded with `x` to `len` characters: a token body that names where
/// it was planted.
fn body(tag: &str, len: usize) -> String {
    assert!(tag.len() <= len, "{tag} is longer than {len}");
    format!("{tag:x<len$}")
}

/// A vendor credential form: the name its finding carries, and a fake
/// holding a tag, as the text written on the host and the secret in it.
struct Form {
    kind: &'static str,
    fake: fn(&str) -> (String, String),
}

fn whole(token: String) -> (String, String) {
    (token.clone(), token)
}

/// The forms found on every line of every content-bearing field.
const FORMS: &[Form] = &[
    Form {
        kind: "gitlab_token",
        fake: |tag| whole(format!("{}-{}", "glpat", body(tag, 20))),
    },
    // A routable token: a payload, a version, then a length and checksum.
    Form {
        kind: "gitlab_token",
        fake: |tag| {
            whole(format!(
                "{}-{}.01.0w{}",
                "glrt",
                body(tag, 27),
                "1".repeat(7)
            ))
        },
    },
    Form {
        kind: "gitlab_token",
        fake: |tag| whole(format!("{}-{}", "gldt", body(tag, 20))),
    },
    Form {
        kind: "gitlab_token",
        fake: |tag| whole(format!("{}-{}", "glptt", body(tag, 40))),
    },
    Form {
        kind: "openshift_token",
        fake: |tag| whole(format!("sha256~{}", body(tag, 43))),
    },
    Form {
        kind: "vault_token",
        fake: |tag| whole(format!("{}.{}", "hvs", body(tag, 24))),
    },
    Form {
        kind: "vault_token",
        fake: |tag| whole(format!("{}.{}", "hvb", body(tag, 60))),
    },
    Form {
        kind: "slack_token",
        fake: |tag| whole(format!("{}-111-222-{}", "xoxb", body(tag, 24))),
    },
    Form {
        kind: "slack_token",
        fake: |tag| whole(format!("{}.{}-1-{}", "xoxe", "xoxp", body(tag, 40))),
    },
    Form {
        kind: "slack_webhook",
        fake: |tag| {
            // The whole path is the secret.
            let secret = format!("services/T0FAKE/B0FAKE/{}", body(tag, 24));
            (format!("https://hooks.slack.com/{secret}"), secret)
        },
    },
    Form {
        kind: "artifactory_key",
        fake: |tag| whole(format!("{}{}", "AKCp", body(tag, 69))),
    },
    Form {
        kind: "artifactory_key",
        fake: |tag| whole(format!("{}{}", "cmVmd", body(tag, 59))),
    },
    Form {
        kind: "age_secret_key",
        fake: |tag| whole(format!("{}-1{}", "AGE-SECRET-KEY", body(tag, 58))),
    },
    Form {
        kind: "jwt",
        fake: |tag| {
            whole(format!(
                "{}.{}.{}",
                "eyJhbGciOiJIUzI1NiJ9",
                "eyJzdWIiOiJmYWtlIn0",
                body(tag, 43)
            ))
        },
    },
    Form {
        kind: "http_credential",
        fake: |tag| {
            let secret = body(tag, 24);
            (format!("Authorization: Bearer {secret}"), secret)
        },
    },
];

/// Every file of the export of `snapshot`, as path and text.
fn exported(snapshot: &InspectionSnapshot) -> Vec<(String, String)> {
    let dir = tempfile::TempDir::new().unwrap();
    render_all(snapshot, &RenderContext { target: None }, dir.path()).unwrap();
    let files: Vec<(String, String)> = walkdir::WalkDir::new(dir.path())
        .into_iter()
        .map(Result::unwrap)
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            (
                e.path().display().to_string(),
                String::from_utf8_lossy(&std::fs::read(e.path()).unwrap()).into_owned(),
            )
        })
        .collect();
    assert!(!files.is_empty(), "the export wrote files");
    files
}

/// Each of `secrets` still in the serialized snapshot, the secrets review
/// or a file of the export: `secret in place`.
pub(crate) fn survivors(snapshot: &InspectionSnapshot, secrets: &[String]) -> Vec<String> {
    let mut places = exported(snapshot);
    places.push((
        "the snapshot".into(),
        serde_json::to_string(snapshot).unwrap(),
    ));
    places.push(("the review".into(), render_secrets_review(snapshot)));
    let mut out = Vec::new();
    for (place, text) in &places {
        for secret in secrets.iter().filter(|s| text.contains(s.as_str())) {
            out.push(format!("{secret} in {place}"));
        }
    }
    out
}

pub(crate) fn config_snapshot(path: &str, content: &str) -> InspectionSnapshot {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: path.into(),
            content: content.into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
    });
    snapshot
}

/// The one config file of `config_snapshot(path, content)` after `redact`,
/// and the names of its findings.
pub(crate) fn redacted(path: &str, content: &str) -> (String, Vec<String>) {
    let mut snapshot = config_snapshot(path, content);
    redact(&mut snapshot, &RedactOptions::default());
    let names = snapshot
        .redactions
        .iter()
        .map(|f| f.pattern.clone())
        .collect();
    let text = snapshot.config.unwrap().files.remove(0).content;
    (text, names)
}

/// A plain systemd credential is one finding, named for what the file is,
/// also when a vendor's token or a private key is all of it or part of it.
#[test]
fn a_systemd_credential_takes_every_other_match_in_its_file() {
    let key = format!(
        "-----BEGIN {0}-----\n{1}\n-----END {0}-----",
        "PRIVATE KEY",
        "Zm9v".repeat(16)
    );
    let mut texts: Vec<String> = FORMS
        .iter()
        .map(|form| (form.fake)("CREDSTORE").0)
        .collect();
    texts.push(key);
    for text in texts {
        for content in [text.clone(), format!("a = 1\n{text}\npassword=x\n")] {
            assert_eq!(
                redacted("/etc/credstore/api", &content),
                (
                    "REDACTED_SYSTEMD_CREDENTIAL_1".to_string(),
                    vec!["systemd_credential".to_string()]
                ),
                "{content}"
            );
        }
    }
}

/// Each vendor form in each kind of content-bearing field: a config file
/// under a key no pattern knows and on a comment line, a unit's
/// `ExecStart=`, a cron command and the service generated from it, a
/// quadlet, a compose file, an `.env` file, a package manifest, an
/// `/etc/hosts` comment, a sudoers rule and the kernel command line. None
/// reaches the snapshot, the review or any exported file, and the finding
/// at each names the form.
#[test]
fn no_vendor_token_survives_in_any_field() {
    let mut failures = Vec::new();
    for (n, form) in FORMS.iter().enumerate() {
        let mut secrets = Vec::new();
        let mut plant = |field: &str| {
            let (text, secret) = (form.fake)(&format!("{field}{n:02}"));
            secrets.push(secret);
            text
        };
        let mut snapshot = InspectionSnapshot::new();
        let file = |path: &str, content: String| ConfigFileEntry {
            path: path.into(),
            content,
            disposition: Disposition::included(),
            ..Default::default()
        };
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                file(
                    "/etc/myapp/app.conf",
                    format!("[app]\nci_pat = {}\n", plant("DATA")),
                ),
                file(
                    "/etc/myapp/old.conf",
                    format!("[app]\n# ci_pat = {}\n", plant("COMMENT")),
                ),
                file(
                    "/etc/systemd/system/agent.service",
                    format!(
                        "[Service]\nExecStart=/usr/bin/agent --auth \"{}\"\n",
                        plant("UNIT")
                    ),
                ),
            ],
        });
        let cron = format!("@daily /usr/bin/fetch -H \"{}\"\n", plant("CRON"));
        snapshot.scheduled_tasks = Some(ScheduledTaskSection {
            cron_jobs: vec![CronJob::personal("alice", Crontab::Text(cron))],
            ..Default::default()
        });
        snapshot.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: "/etc/containers/systemd/web.container".into(),
                name: "web.container".into(),
                content: format!("[Container]\nExec=run --auth \"{}\"\n", plant("QUADLET")),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            compose_files: vec![ComposeFile {
                path: "/opt/stack/compose.yaml".into(),
                raw_content: Some(format!(
                    "services:\n  web:\n    command:\n      - \"{}\"\n",
                    plant("COMPOSE")
                )),
                ..Default::default()
            }],
            ..Default::default()
        });
        snapshot.non_rpm_software = Some(NonRpmSoftwareSection {
            env_files: vec![file("/opt/app/.env", format!("CI_PAT={}\n", plant("ENV")))],
            items: vec![NonRpmItem {
                path: "opt/webapp".into(),
                name: "webapp".into(),
                method: inspectah_core::util::METHOD_NPM_LOCKFILE.into(),
                manifest_files: [(
                    "package.json".to_string(),
                    format!(
                        "{{\n  \"scripts\": {{\n    \"get\": \"fetch '{}' --all\"\n  }}\n}}\n",
                        plant("MANIFEST")
                    ),
                )]
                .into(),
                ..Default::default()
            }],
        });
        snapshot.network = Some(NetworkSection {
            hosts_additions: vec![format!("10.0.0.5 db.internal # {}", plant("HOSTS"))],
            ..Default::default()
        });
        snapshot.users_groups = Some(UserGroupSection {
            sudoers_rules: vec![format!(
                "deploy ALL=(ALL) NOPASSWD: /usr/bin/fetch \"{}\"",
                plant("SUDOERS")
            )],
            ..Default::default()
        });
        snapshot.kernel_boot = Some(KernelBootSection {
            cmdline: format!("ro quiet \"app.auth={}\"", plant("CMDLINE")),
            ..Default::default()
        });

        let before = serde_json::to_string(&snapshot).unwrap();
        for secret in &secrets {
            assert!(before.contains(secret.as_str()), "never planted {secret}");
        }
        redact(&mut snapshot, &RedactOptions::default());

        for left in survivors(&snapshot, &secrets) {
            failures.push(format!("{} ({n}): {left}", form.kind));
        }
        for path in [
            "/etc/myapp/app.conf",
            "/etc/myapp/old.conf",
            "/etc/systemd/system/agent.service",
            "/var/spool/cron/alice",
            "/etc/containers/systemd/web.container",
            "/opt/stack/compose.yaml",
            "/opt/app/.env",
            "opt/webapp/package.json",
            "/etc/hosts",
            "sudo rules: /etc/sudoers and /etc/sudoers.d",
            "/proc/cmdline",
        ] {
            if !snapshot
                .redactions
                .iter()
                .any(|f| f.path == path && f.pattern == form.kind)
            {
                failures.push(format!("{} ({n}): no finding at {path}", form.kind));
            }
        }
        let manifest =
            &snapshot.non_rpm_software.as_ref().unwrap().items[0].manifest_files["package.json"];
        assert!(
            serde_json::from_str::<serde_json::Value>(manifest).is_ok(),
            "the manifest is still JSON: {manifest}"
        );
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Credentials with no vendor form, under the key names and flags the
/// generic pattern lacked.
#[test]
fn no_credential_survives_under_the_added_keys_and_flags() {
    let secret = body("NOVENDORFORM", 24);
    let mut failures = Vec::new();
    for line in [
        format!("apikey={secret}"),
        format!("ApiKey: {secret}"),
        format!("api-key = {secret}"),
        format!("x-api-key: {secret}"),
        format!("\"apiKey\": \"{secret}\""),
        format!("\"X-Api-Key\": \"two words {secret}\""),
        format!("//npm.example.com/:_authToken={secret}"),
        format!("authToken: '{secret}'"),
        format!("ExecStart=/usr/bin/agent --api-key={secret}"),
        format!("ExecStart=/usr/bin/agent --api-key {secret}"),
        format!("ExecStart=/usr/bin/agent --token {secret} --verbose"),
        format!("ExecStart=/usr/bin/agent --token \"two words {secret}\""),
        format!("ExecStart=/usr/bin/agent -token {secret}"),
        format!("ExecStart=/usr/bin/agent --registry-token {secret}"),
        format!("Authorization: Bearer {secret}"),
        format!("proxy_set_header Authorization \"Bearer {secret}\";"),
    ] {
        let mut snapshot = config_snapshot("/etc/myapp/agent.conf", &format!("{line}\n"));
        redact(&mut snapshot, &RedactOptions::default());
        for left in survivors(&snapshot, std::slice::from_ref(&secret)) {
            failures.push(format!("{line}: {left}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Two credentials of a form with one byte between them are both masked,
/// each with a finding that names the form.
#[test]
fn neighboring_vendor_tokens_are_each_masked() {
    for form in FORMS {
        for separator in [" ", "\n", "\t"] {
            let (first, first_secret) = (form.fake)("FIRST");
            let (second, second_secret) = (form.fake)("SECOND");
            let input = format!("{first}{separator}{second}\n");
            let (text, names) = redacted("/etc/myapp/app.conf", &input);
            let token = format!("REDACTED_{}", form.kind.to_uppercase());
            let want = input
                .replace(&first_secret, &format!("{token}_2"))
                .replace(&second_secret, &format!("{token}_1"));
            assert_eq!(text, want, "{input:?}");
            assert_eq!(names, vec![form.kind; 2], "{input:?}");
        }
    }
}

/// The text left around each replaced secret, and the name its finding
/// has: a vendor credential that is the whole value of a known key is
/// named for its vendor, and the replaced span is the keyed pattern's.
#[test]
fn a_replaced_credential_keeps_its_context_and_gets_its_own_name() {
    let gitlab = format!("{}-{}", "glpat", body("CTX", 20));
    let hook = format!("T0FAKE/B0FAKE/{}", body("CTX", 24));
    let jwt = format!(
        "{}.{}.{}",
        "eyJhbGciOiJIUzI1NiJ9",
        "eyJzdWIiOiJmYWtlIn0",
        body("CTX", 43)
    );
    let temporary = format!("{}{}", "ASIA", "CTX0".repeat(4));
    let cases = [
        (
            format!("token={gitlab}"),
            "token=REDACTED_GITLAB_TOKEN_1",
            "gitlab_token",
        ),
        (
            format!("token = \"{gitlab}\""),
            "token = REDACTED_GITLAB_TOKEN_1",
            "gitlab_token",
        ),
        (
            format!("run --token {gitlab} --verbose"),
            "run --token REDACTED_GITLAB_TOKEN_1 --verbose",
            "gitlab_token",
        ),
        // The instance's own prefix stays: it is no secret.
        (
            format!("ci = example-{gitlab}"),
            "ci = example-REDACTED_GITLAB_TOKEN_1",
            "gitlab_token",
        ),
        // A value that holds more than the credential is a password.
        (
            format!("password={gitlab},and-more"),
            "password=REDACTED_PASSWORD_1",
            "password",
        ),
        (
            format!("url: https://hooks.slack.com/services/{hook}"),
            "url: https://hooks.slack.com/REDACTED_SLACK_WEBHOOK_1",
            "slack_webhook",
        ),
        (
            format!(
                "{{\"url\":\"https:\\/\\/hooks.slack.com\\/services\\/{}\"}}",
                hook.replace('/', "\\/")
            ),
            "{\"url\":\"https:\\/\\/hooks.slack.com\\/REDACTED_SLACK_WEBHOOK_1\"}",
            "slack_webhook",
        ),
        // A JWT in a header is named as one; any other value as an
        // HTTP credential, however short.
        (
            format!("Authorization: Bearer {jwt}"),
            "Authorization: Bearer REDACTED_JWT_1",
            "jwt",
        ),
        (
            "Authorization: Bearer hunter".to_string(),
            "Authorization: Bearer REDACTED_HTTP_CREDENTIAL_1",
            "http_credential",
        ),
        (
            "add_header Authorization \"Bearer hunter\";".to_string(),
            "add_header Authorization \"Bearer REDACTED_HTTP_CREDENTIAL_1\";",
            "http_credential",
        ),
        (
            format!("aws_id = {temporary}"),
            "aws_id = REDACTED_AWSKEY_1",
            "awskey",
        ),
        (
            "x-api-key: hunter".to_string(),
            "x-api-key: REDACTED_PASSWORD_1",
            "password",
        ),
        (
            "run --api-key hunter --token 'two words' end".to_string(),
            "run --api-key REDACTED_PASSWORD_2 --token REDACTED_PASSWORD_1 end",
            "password",
        ),
    ];
    for (input, want, name) in &cases {
        let (text, names) = redacted("/etc/myapp/app.conf", input);
        assert_eq!(&text, want, "{input:?}");
        assert!(
            !names.is_empty() && names.iter().all(|n| n == name),
            "{input:?}: {names:?}"
        );
    }
}

/// Text near a vendor form, or near a credential key, that is no
/// credential: it is exported byte for byte with no finding.
#[test]
fn text_that_only_resembles_a_credential_is_left_alone() {
    let digest = "0123456789abcdef".repeat(4);
    let run = body("RUN", 80);
    for line in [
        // An image digest, a checksum and an identifier.
        format!("Image=registry.example.com/app@sha256:{digest}"),
        format!("checksum = {digest}"),
        "machine = 6f1c2d3e-4a5b-4c6d-8e7f-0123456789ab".to_string(),
        // Dotted base64 whose first part is no JSON, or is JSON that names
        // no algorithm, and a JWT's header alone.
        format!("blob = {run}.{run}.{run}"),
        format!("blob = ey{run}.{run}.{run}"),
        format!(
            "blob = {}.{run}.{run}",
            URL_SAFE_NO_PAD.encode("{\"user\":\"deploy\"}")
        ),
        "blob = eyJhbGciOiJIUzI1NiJ9".to_string(),
        // A prefix inside a longer word, and with too little after it.
        format!("name = my{}-{run}", "glpat"),
        "name = glpat-expiry-check".to_string(),
        "name = xoxb-rotation".to_string(),
        "name = hvs.conf".to_string(),
        "unit = sha256~short".to_string(),
        format!("name = {}{}_{run}", "AKCp", "x".repeat(69)),
        "doc = https://hooks.slack.com/services".to_string(),
        "recipient = age1examplepublicrecipient".to_string(),
        "note = AGE-SECRET-KEY-1 goes in keys.txt".to_string(),
        "name = ASIAPACIFIC1234567890".to_string(),
        // "bearer" as a word, and a value filled in elsewhere.
        "# the bearer of this certificate is trusted".to_string(),
        "# bearer authentication-is-not-configured here".to_string(),
        format!("note = bearer {}", "longalphabeticword".repeat(4)),
        format!("note = bearer {}1", body("SHORT", 18)),
        "Authorization: Bearer $TOKEN".to_string(),
        "Authorization: Bearer <token>".to_string(),
        "proxy_set_header Authorization \"Bearer ${TOKEN}\";".to_string(),
        // "basic" as a word, a setting, and a value filled in elsewhere.
        "# basic authentication-is-off-for-hosts-in-group 12 here".to_string(),
        "# authorization is basic here".to_string(),
        format!("note = Basic {}", STANDARD.encode("user:a-long-password-1")),
        "AuthType Basic".to_string(),
        "auth_basic \"Restricted\";".to_string(),
        "WWW-Authenticate: Basic realm=\"x\"".to_string(),
        "Authorization: Basic $TOKEN".to_string(),
        "Authorization: Basic <token>".to_string(),
        "proxy_set_header Authorization \"Basic ${LOGIN}\";".to_string(),
        // A flag with no value written in place.
        "ExecStart=/usr/bin/agent --token --verbose".to_string(),
        "ExecStart=/usr/bin/agent --token $TOKEN".to_string(),
        "ExecStart=/usr/bin/agent --token \"${TOKEN}\"".to_string(),
        "ExecStart=/usr/bin/agent --token $(cat /etc/agent/id)".to_string(),
        "ExecStart=/usr/bin/agent --token \"$(cat /etc/agent/id)\"".to_string(),
        "ExecStart=/usr/bin/sh -c \"agent --token \\\"$TOKEN\\\"\"".to_string(),
        "ExecStart=/usr/bin/agent --token \"\"".to_string(),
        "ExecStart=/usr/bin/agent --token ''".to_string(),
        "ExecStart=/usr/bin/agent --api-key \\".to_string(),
        "ExecStart=/usr/bin/agent --token-file /etc/agent/token".to_string(),
        // A credential word that is no key.
        "# --token VALUE is read once".to_string(),
        "SomethingApiKeyish yes".to_string(),
    ] {
        let (text, names) = redacted("/etc/myapp/app.conf", &format!("{line}\n"));
        assert_eq!(text, format!("{line}\n"));
        assert!(names.is_empty(), "{line}: {names:?}");
    }
}

/// A backslash before `$` or a backtick makes it a character of the value
/// after a credential flag, so that value is a credential and is masked in
/// the whole export. Without one it opens an expansion, and the line is
/// exported byte for byte with no finding.
#[test]
fn an_escaped_expansion_after_a_flag_is_a_value() {
    let secret = body("ESCAPEDSIGIL", 24);
    let mut failures = Vec::new();
    for value in [
        format!("\"\\${secret}\""),
        format!("\\${secret}"),
        format!("\"\\`{secret}\""),
        format!("\\`{secret}"),
        // Quoted inside a quoted command.
        format!("\\\"\\${secret}\\\""),
    ] {
        let line = format!("agent --token {value}\n");
        let mut snapshot = config_snapshot("/etc/myapp/start.sh", &line);
        redact(&mut snapshot, &RedactOptions::default());
        for left in survivors(&snapshot, std::slice::from_ref(&secret)) {
            failures.push(format!("{value}: {left}"));
        }
    }
    for value in [
        "$TOKEN",
        "\"$TOKEN\"",
        "\"${TOKEN}\"",
        "$(cat /etc/agent/id)",
        "\"$(cat /etc/agent/id)\"",
        "`cat /etc/agent/id`",
        "\"`cat /etc/agent/id`\"",
        "\\\"$TOKEN\\\"",
    ] {
        let line = format!("agent --token {value}\n");
        let (text, names) = redacted("/etc/myapp/start.sh", &line);
        if text != line || !names.is_empty() {
            failures.push(format!("{value}: became {text:?}, {names:?}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A field that is run refuses the new placeholders as it does the old:
/// the kernel argument that held a token is left out of the kargs file,
/// and the flatpak remote whose URL held one is not added.
#[test]
fn a_run_field_refuses_a_vendor_placeholder() {
    let gitlab = format!("{}-{}", "glpat", body("KARG", 20));
    let vault = format!("{}.{}", "hvs", body("FLATPAK", 24));
    let mut snapshot = InspectionSnapshot::new();
    snapshot.kernel_boot = Some(KernelBootSection {
        cmdline: format!("ro quiet hugepages=16 app.auth={gitlab}"),
        ..Default::default()
    });
    snapshot.containers = Some(ContainerSection {
        flatpak_apps: vec![inspectah_core::types::containers::FlatpakApp {
            app_id: "org.example.App".into(),
            origin: "corp".into(),
            branch: "stable".into(),
            remote: "corp".into(),
            remote_url: format!("https://flatpak.example/repo/{vault}/"),
            ..Default::default()
        }],
        ..Default::default()
    });
    redact(&mut snapshot, &RedactOptions::default());
    // The scan writes the kernel argument rows from the redacted line.
    inspectah_pipeline::defaults::decide_host(&mut snapshot);

    let left = survivors(&snapshot, &[gitlab, vault]);
    assert!(left.is_empty(), "{left:#?}");
    let files = exported(&snapshot);
    let kargs: Vec<&String> = files
        .iter()
        .filter(|(path, _)| path.contains("kargs.d"))
        .map(|(_, text)| text)
        .collect();
    assert_eq!(kargs.len(), 1, "one kargs file");
    assert!(kargs[0].contains("hugepages=16"), "{}", kargs[0]);
    assert!(!kargs[0].contains("REDACTED"), "{}", kargs[0]);
    let service = files
        .iter()
        .find(|(path, _)| path.ends_with("flatpak-provision.service"))
        .map(|(_, text)| text)
        .expect("the provisioning service");
    assert!(
        service.contains("# FIXME: flatpak remote corp not added"),
        "{service}"
    );
    assert!(
        !service.contains("remote-add --if-not-exists corp "),
        "{service}"
    );
}

/// The review names the credential, the placeholder as written in the
/// file, and what to do about it.
#[test]
fn the_review_names_the_credential() {
    let (text, _) = (FORMS[0].fake)("REVIEW");
    let mut snapshot = config_snapshot("/etc/myapp/app.conf", &format!("ci_pat = {text}\n"));
    redact(&mut snapshot, &RedactOptions::default());
    let review = render_secrets_review(&snapshot);
    for want in [
        "/etc/myapp/app.conf",
        "gitlab_token",
        "REDACTED_GITLAB_TOKEN_<N>",
    ] {
        assert!(review.contains(want), "{want}: {review}");
    }
}

/// No part of a credential is left behind, whichever way its text is
/// written: each input holds its credential's fragments, and none reaches
/// the snapshot, the review or any exported file. A check for the whole
/// credential would pass over one that was cut short.
#[test]
fn no_fragment_of_a_credential_survives() {
    let (head, tail) = (body("HEADFRAG7", 24), body("TAILFRAG7", 24));
    let part = |json: &str| URL_SAFE_NO_PAD.encode(json);
    let compact_header = part(r#"{"alg":"HS256"}"#);
    let compact_claims = part(r#"{"sub":"deploy"}"#);
    let claims = part(&format!(
        "{{\n  \"sub\": \"{head}\",\n  \"exp\": 2000000000\n}}"
    ));
    let hook = format!("services/T0FAKE/{head}/{tail}");
    let escaped_hook = hook.replace('/', "\\/");
    let xoxd = "xoxd";
    let mut cases: Vec<(String, Vec<String>)> = Vec::new();
    // JSON objects as a JWT may carry them: spaced, indented, and claims
    // with nothing in them.
    for header in [
        "{ \"alg\": \"HS256\" }",
        "{\n  \"alg\": \"HS256\",\n  \"typ\": \"JWT\"\n}",
        "{\r\n\t\"alg\": \"HS256\"\r\n}",
    ] {
        cases.push((
            format!("SESSION={}.{compact_claims}.{tail}", part(header)),
            vec![part(header), compact_claims.clone(), tail.clone()],
        ));
    }
    cases.push((
        format!("SESSION={compact_header}.{claims}.{tail}"),
        vec![claims.clone(), tail.clone()],
    ));
    cases.push((
        format!("SESSION={compact_header}.{}.{tail}", part("{}")),
        vec![tail.clone()],
    ));
    // An encrypted token has five parts, the second empty for a direct key.
    cases.push((
        format!("SESSION={compact_header}..{head}.{tail}.TAGFRAG7"),
        vec![head.clone(), tail.clone(), "TAGFRAG7".into()],
    ));
    for flag in ["--api-key", "--token"] {
        for value in [
            format!("\"-7{head}\""),
            format!("'-7{head}'"),
            format!("\"-7{head} {tail}\""),
            // Quoted inside a quoted command.
            format!("\\\"-7{head}\\\""),
            format!("\\\"{head} {tail}\\\""),
        ] {
            cases.push((
                format!("ExecStart=/usr/bin/agent {flag} {value}"),
                [&head, &tail]
                    .into_iter()
                    .filter(|f| value.contains(f.as_str()))
                    .cloned()
                    .collect(),
            ));
        }
    }
    for host in ["hooks.slack.com", "hooks.slack-gov.com"] {
        for port in ["", ":443"] {
            for path in [format!("/{hook}"), format!("\\/{escaped_hook}")] {
                cases.push((
                    format!("CHAT_HOOK=https://{host}{port}{path}"),
                    vec![head.clone(), tail.clone()],
                ));
            }
        }
    }
    for value in [
        format!("{head}\\/{tail}"),
        format!("\\/{head}\\/{tail}"),
        // JSON inside a JSON string.
        format!("{head}\\\\\\/{tail}"),
    ] {
        cases.push((
            format!("{{\"header\":\"Authorization: Bearer {value}\"}}"),
            vec![head.clone(), tail.clone()],
        ));
        cases.push((
            format!("{{\"header\":\"Bearer {value}\"}}"),
            vec![head.clone(), tail.clone()],
        ));
    }
    for quote in ['"', '\''] {
        cases.push((
            format!("Authorization: Bearer {quote}{head}{quote}"),
            vec![head.clone()],
        ));
    }
    cases.push((
        format!("{{\"cookie\":\"d={xoxd}-{head}\\/{tail}\"}}"),
        vec![head.clone(), tail.clone()],
    ));

    let mut failures = Vec::new();
    for (line, fragments) in &cases {
        assert!(!fragments.is_empty(), "{line}");
        for fragment in fragments {
            assert!(line.contains(fragment.as_str()), "{fragment} not in {line}");
        }
        let mut snapshot = config_snapshot("/etc/myapp/agent.conf", &format!("{line}\n"));
        redact(&mut snapshot, &RedactOptions::default());
        for left in survivors(&snapshot, fragments) {
            failures.push(format!("{line}: {left}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A path, a line in it with a `Basic` header, `%` for its
/// credential, and what is left of it, `@` for the placeholder.
const BASIC_HEADERS: &[(&str, &str, &str)] = &[
    (
        "/etc/app/headers.txt",
        "Authorization: Basic %",
        "Authorization: Basic @",
    ),
    (
        "/etc/app/headers.txt",
        "authorization: bAsIc %",
        "authorization: bAsIc @",
    ),
    (
        "/etc/app/headers.txt",
        "# Authorization: Basic %",
        "# Authorization: Basic @",
    ),
    (
        "/etc/nginx/conf.d/app.conf",
        "proxy_set_header Authorization \"Basic %\";",
        "proxy_set_header Authorization \"Basic @\";",
    ),
    (
        "/etc/httpd/conf.d/app.conf",
        "RequestHeader set Authorization \"Basic %\"",
        "RequestHeader set Authorization \"Basic @\"",
    ),
    (
        "/usr/local/bin/report",
        "curl -H \"Authorization: Basic %\" localhost",
        "curl -H \"Authorization: Basic @\" localhost",
    ),
    (
        "/etc/systemd/system/app.service",
        "ExecStart=/usr/bin/curl -H 'Authorization: Basic %' localhost",
        "ExecStart=/usr/bin/curl -H 'Authorization: Basic @' localhost",
    ),
    (
        "/etc/cron.d/app",
        "0 2 * * * root curl -H \"Authorization: Basic %\" localhost",
        "0 2 * * * root curl -H \"Authorization: Basic @\" localhost",
    ),
    (
        "/etc/app/app.json",
        "{\"Authorization\": \"Basic %\", \"b\": 1}",
        "{\"Authorization\": \"Basic @\", \"b\": 1}",
    ),
];

/// A `Basic` header loses its credential as a `Bearer` one does: one
/// placeholder and one row, and one finding where nothing is replaced.
#[test]
fn a_basic_header_loses_its_credential() {
    let login = STANDARD.encode("user:pa");
    assert!(login.ends_with("=="), "{login}");
    let mut failures = Vec::new();
    for (path, text, want) in BASIC_HEADERS {
        let mut snapshot = config_snapshot(path, &text.replace('%', &login));
        let raw = secrets_in_place(&snapshot).len();
        redact(&mut snapshot, &RedactOptions::default());
        let rows = render_secrets_review(&snapshot)
            .lines()
            .filter(|line| line.contains(path))
            .count();
        let after = &snapshot.config.as_ref().unwrap().files[0].content;
        let found = snapshot.redactions.len();
        if *after != want.replace('@', "REDACTED_HTTP_CREDENTIAL_1") || [raw, found, rows] != [1; 3]
        {
            failures.push(format!(
                "{path}: {text}\n  gave {after}, {raw} raw, {found} findings, {rows} rows"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// What ends a `Bearer` value: a quote, or a backslash that escapes no
/// slash. A lone `Bearer` needs 20 characters and a digit.
#[test]
fn a_bearer_value_ends_where_it_should() {
    let sized = |len: usize| format!("7{}", body("LONE", len - 1));
    let cases = [
        (
            r#"{"h":"Authorization: Bearer ab\/cd","n":1}"#.to_string(),
            r#"{"h":"Authorization: Bearer REDACTED_HTTP_CREDENTIAL_1","n":1}"#,
        ),
        (
            r#"h="Authorization: Bearer abc\nX-Other: 1""#.to_string(),
            r#"h="Authorization: Bearer REDACTED_HTTP_CREDENTIAL_1\nX-Other: 1""#,
        ),
        (
            format!("note = Bearer {} end", sized(20)),
            "note = Bearer REDACTED_HTTP_CREDENTIAL_1 end",
        ),
        (
            format!("note = Bearer {} end", sized(21)),
            "note = Bearer REDACTED_HTTP_CREDENTIAL_1 end",
        ),
        (
            format!("# note = Bearer {} end", sized(20)),
            "# note = Bearer REDACTED_HTTP_CREDENTIAL_1 end",
        ),
    ];
    for (input, want) in &cases {
        let (text, names) = redacted("/etc/myapp/app.conf", input);
        assert_eq!(&text, want, "{input:?}");
        assert_eq!(names, ["http_credential"], "{input:?}");
    }
    let short = format!("note = Bearer {} end", sized(19));
    assert_eq!(
        redacted("/etc/myapp/app.conf", &short),
        (short.clone(), Vec::new())
    );
}

/// Every prefix a vendor pattern lists, each as the whole value of a key
/// no pattern knows.
#[test]
fn every_listed_prefix_is_redacted() {
    let run = body("7PREFIX", 80);
    let upper = "PREFIX77".repeat(8);
    let mut cases: Vec<(String, &str, &str)> = Vec::new();
    for prefix in [
        "glpat", "gloas", "gldt", "glrt", "glrtr", "glcbt", "gljsrt", "glptt", "glft", "glimt",
        "glagent", "glwt", "glsoat", "glffct", "glhcat",
    ] {
        cases.push((
            format!("{prefix}-{}", &run[..20]),
            "GITLAB_TOKEN",
            "gitlab_token",
        ));
    }
    for prefix in ["hvs", "hvb", "hvr"] {
        cases.push((
            format!("{prefix}.{}", &run[..24]),
            "VAULT_TOKEN",
            "vault_token",
        ));
    }
    for prefix in [
        "xoxb",
        "xoxp",
        "xoxa",
        "xoxr",
        "xoxs",
        "xoxe",
        "xoxd",
        "xapp",
        "xwfp",
        "xoxe.xoxb",
        "xoxe.xoxp",
        "xoxe.xapp",
    ] {
        cases.push((
            format!("{prefix}-{}", &run[..18]),
            "SLACK_TOKEN",
            "slack_token",
        ));
    }
    for prefix in ["AKIA", "ASIA", "ABIA", "ACCA", "A3TX"] {
        cases.push((format!("{prefix}{}", &upper[..16]), "AWSKEY", "awskey"));
    }
    for (prefix, len) in [("AKCp", 69), ("cmVmd", 59)] {
        cases.push((
            format!("{prefix}{}", &run[..len]),
            "ARTIFACTORY_KEY",
            "artifactory_key",
        ));
    }
    for prefix in ["AGE-SECRET-KEY-1", "AGE-SECRET-KEY-PQ-1"] {
        let key = format!("{prefix}{}", &upper[..58]);
        cases.push((key.to_lowercase(), "AGE_SECRET_KEY", "age_secret_key"));
        cases.push((key, "AGE_SECRET_KEY", "age_secret_key"));
    }
    cases.push((
        format!("sha256~{}", &run[..43]),
        "OPENSHIFT_TOKEN",
        "openshift_token",
    ));
    for (credential, label, name) in &cases {
        let (text, names) = redacted("/etc/myapp/app.conf", &format!("ci = {credential}\n"));
        assert_eq!(text, format!("ci = REDACTED_{label}_1\n"), "{credential}");
        assert_eq!(names, [*name], "{credential}");
    }
}

/// A key that is one part of a URL's path is redacted: only base64's other
/// characters say that a run is not a key.
#[test]
fn an_artifactory_key_before_a_slash_is_redacted() {
    let key = format!("{}{}", "cmVmd", body("SLASH", 59));
    let (text, names) = redacted(
        "/etc/myapp/app.conf",
        &format!("url = https://repo.example.com/{key}/libs\n"),
    );
    assert_eq!(
        text,
        "url = https://repo.example.com/REDACTED_ARTIFACTORY_KEY_1/libs\n"
    );
    assert_eq!(names, ["artifactory_key"]);
    for more in ["_", "+", "="] {
        let line = format!("blob = {key}{more}AAA\n");
        assert_eq!(
            redacted("/etc/myapp/app.conf", &line),
            (line.clone(), Vec::new())
        );
    }
}

/// A keyed value is named for the vendor only when what surrounds the
/// credential is syntax. The bytes replaced are the same either way.
#[test]
fn a_larger_password_is_not_named_for_the_token_in_it() {
    let gitlab = format!("{}-{}", "glpat", body("NAME", 20));
    for (before, after, vendor) in [
        ("~", "", false),
        ("", "~", false),
        ("", "!x", false),
        ("\"~", "\"", false),
        ("\"", "\"", true),
        ("'", "'", true),
        ("", ",", true),
        ("\"", "\"}", true),
        ("\"", "\"}},", true),
        ("\\\"", "\\\"", true),
    ] {
        let input = format!("password={before}{gitlab}{after}");
        let (kind, name) = if vendor {
            ("GITLAB_TOKEN", "gitlab_token")
        } else {
            ("PASSWORD", "password")
        };
        let (text, names) = redacted("/etc/myapp/settings", &input);
        assert_eq!(text, format!("password=REDACTED_{kind}_1"), "{input}");
        assert_eq!(names, [name], "{input}");
    }
}

/// Each keyed value is named for its own credential, whatever order the
/// kinds come in: the lookup is by position, not by pattern.
#[test]
fn keyed_credentials_of_mixed_kinds_each_get_their_own_name() {
    let kinds = [FORMS[13].kind, FORMS[0].kind, FORMS[7].kind, FORMS[4].kind];
    let mut input = String::new();
    let mut want = Vec::new();
    for round in 0..3 {
        for (form, kind) in [13, 0, 7, 4].map(|n| &FORMS[n]).iter().zip(kinds) {
            let (token, _) = (form.fake)(&format!("ROUND{round}"));
            input.push_str(&format!("token = \"{token}\"\n"));
            want.push(kind);
        }
    }
    let (text, names) = redacted("/etc/myapp/settings", &input);
    assert_eq!(names, want);
    for (line, kind) in text.lines().zip(want) {
        let token = format!("token = REDACTED_{}_", kind.to_uppercase());
        assert!(line.starts_with(&token), "{line}");
    }
}

/// The value after a flag named for a credential, in each kind of field
/// that holds a command: none of it reaches the snapshot, the review or an
/// exported file.
#[test]
fn no_value_after_a_credential_flag_survives() {
    let mut failures = Vec::new();
    for flag in [
        "--password",
        "--db-password",
        "--db_password",
        "-password",
        "--passwd",
        "--secret",
        "--app-secret",
        "--client-secret",
        "--api-secret",
        "--secret-key",
        "--secret_key",
        "--access-key",
        "--auth-key",
        "--passphrase",
        "--key-passphrase",
    ] {
        let mut fragments = Vec::new();
        let mut plant = |field: &str| {
            let (head, tail) = (format!("{field}HEAD7"), format!("{field}TAIL7"));
            let value = format!("'{head} {tail}'");
            fragments.extend([head, tail]);
            format!("{flag} {value} --verbose")
        };
        let file = |path: &str, content: String| ConfigFileEntry {
            path: path.into(),
            content,
            disposition: Disposition::included(),
            ..Default::default()
        };
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                file(
                    "/etc/systemd/system/agent.service",
                    format!("[Service]\nExecStart=/usr/bin/agent {}\n", plant("UNIT")),
                ),
                file(
                    "/etc/cron.d/agent",
                    format!("0 3 * * * root /usr/bin/agent {}\n", plant("CRONFILE")),
                ),
                file(
                    "/etc/profile.d/agent.sh",
                    format!("#!/bin/sh\n/usr/bin/agent {}\n", plant("SCRIPT")),
                ),
            ],
        });
        let cron = format!("@daily /usr/bin/agent {}\n", plant("CRON"));
        snapshot.scheduled_tasks = Some(ScheduledTaskSection {
            cron_jobs: vec![CronJob::personal("alice", Crontab::Text(cron))],
            ..Default::default()
        });
        snapshot.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: "/etc/containers/systemd/web.container".into(),
                name: "web.container".into(),
                content: format!("[Container]\nExec=run {}\n", plant("QUADLET")),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            compose_files: vec![ComposeFile {
                path: "/opt/stack/compose.yaml".into(),
                raw_content: Some(format!(
                    "services:\n  web:\n    command: agent {}\n",
                    plant("COMPOSE")
                )),
                ..Default::default()
            }],
            ..Default::default()
        });
        snapshot.users_groups = Some(UserGroupSection {
            sudoers_rules: vec![format!(
                "deploy ALL=(ALL) NOPASSWD: /usr/bin/agent {}",
                plant("SUDOERS")
            )],
            ..Default::default()
        });
        let before = serde_json::to_string(&snapshot).unwrap();
        for fragment in &fragments {
            assert!(
                before.contains(fragment.as_str()),
                "never planted {fragment}"
            );
        }
        redact(&mut snapshot, &RedactOptions::default());
        for left in survivors(&snapshot, &fragments) {
            failures.push(format!("{flag}: {left}"));
        }
        let unit = &snapshot.config.as_ref().unwrap().files[0].content;
        let want =
            format!("[Service]\nExecStart=/usr/bin/agent {flag} REDACTED_PASSWORD_1 --verbose\n");
        if *unit != want {
            failures.push(format!("{flag}: the unit reads {unit:?}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The registry credentials a login writes, in every spelling a host file
/// has them in: no fragment of the encoded or decoded credential reaches
/// the snapshot, the review or an exported file, and a JSON file still
/// parses with its registry named.
#[test]
fn no_registry_login_survives() {
    let password = body("REGPASS7", 24);
    let auth = STANDARD.encode(format!("deploy:{password}xx???x"));
    assert!(auth.contains('/') && auth.ends_with('='), "{auth}");
    let unpadded = STANDARD_NO_PAD.encode(format!("deploy:{password}"));
    let identity = body("IDENTITY7", 40);
    let registry = body("REGISTRY7", 40);
    let login = serde_json::json!({
        "auths": {
            "registry.example.com": { "auth": auth },
            "quay.io/team": { "auth": unpadded, "identitytoken": identity },
            "other.example.com": { "registrytoken": registry },
        },
        "credHelpers": { "ecr.example.com": "ecr-login" },
    });
    let compact = login.to_string();
    let pretty = serde_json::to_string_pretty(&login).unwrap();
    let config_map = serde_json::json!({ "config.json": pretty }).to_string();
    let secrets = [
        password.clone(),
        auth.trim_end_matches('=').to_string(),
        auth[..16].to_string(),
        unpadded.clone(),
        identity.clone(),
        registry.clone(),
    ];
    let mut failures = Vec::new();
    for (path, content, json) in [
        ("/etc/containers/auth.json", compact.clone(), true),
        ("/etc/ostree/auth.json", pretty.clone(), true),
        ("/etc/docker/config.json", compact.replace('/', "\\/"), true),
        ("/etc/app/config-map.json", config_map.clone(), true),
        // Escaped once more, as JSON in a JSON string in a JSON string.
        (
            "/etc/app/nested.json",
            serde_json::json!({ "map": config_map }).to_string(),
            true,
        ),
        (
            "/etc/app/login.sh",
            format!("echo '{compact}' > a.json\n"),
            false,
        ),
        // On a comment line the login still works.
        ("/etc/app/old.conf", format!("# {compact}\n"), false),
    ] {
        let mut snapshot = config_snapshot(path, &content);
        redact(&mut snapshot, &RedactOptions::default());
        for left in survivors(&snapshot, &secrets) {
            failures.push(format!("{path}: {left}"));
        }
        let text = &snapshot.config.as_ref().unwrap().files[0].content;
        if json && serde_json::from_str::<serde_json::Value>(text).is_err() {
            failures.push(format!("{path}: no longer JSON: {text}"));
        }
        for kept in ["registry.example.com", "ecr-login"] {
            if !text.contains(kept) {
                failures.push(format!("{path}: lost {kept}: {text}"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Text after a flag that ends in a credential word and is no credential:
/// a file, a podman secret's name, a slot in a template or usage text, a
/// sentence, shell and PAM syntax. It is exported byte for byte with no
/// finding.
#[test]
fn what_is_no_credential_after_a_flag_is_left_alone() {
    let mut failures = Vec::new();
    for text in [
        "ExecStart=/usr/bin/agent --password-file /etc/agent/pw",
        "ExecStart=/usr/bin/agent --password-stdin",
        "ExecStart=/usr/bin/chromium --password-store basic",
        // podman's `--secret` names a secret it holds.
        "ExecStart=/usr/bin/podman run --rm --secret mysecret quay.io/team/app",
        "ExecStart=/usr/bin/podman run \\\n  --name web \\\n  --secret mysecret \\\n  quay.io/team/app",
        "podman run -d --secret mysecret,type=env,target=DB_PW quay.io/team/app",
        "podman build --secret id=token,src=/run/token .",
        "podman run --secret=mysecret quay.io/team/app",
        "podman run --secret=\"mysecret,type=env\" quay.io/team/app",
        "sh -c \"podman run --secret mysecret quay.io/team/app\"",
        "docker service create --name web --secret mysecret web",
        // Known limit: this one is the program's own.
        "podman run quay.io/team/app --secret appsecret",
        "PodmanArgs=--secret mysecret",
        "PodmanArgs=--env 'A=1;2' --secret=mysecret",
        "$PODMAN run --secret id=token,src=/run/token web",
        // A switch, and a flag that takes a key's id.
        "systemctl --no-ask-password restart web",
        "cryptsetup open --test-passphrase /dev/sdb1",
        "cryptsetup luksFormat --verify-passphrase /dev/sdb1",
        "mysql --skip-password inventory -e 'SELECT 1'",
        "gpg --batch --export-secret-key 0123ABCD",
        // The value is filled in elsewhere.
        "agent --password \"$PW\"",
        "agent --password {{ agent_pw }}",
        "agent --password {agent_pw}",
        "agent --password {agent.pw-2} --token <api-token> --secret {}",
        "usage: agent [--password <password>] [--db-password DB_PASSWORD]",
        "  --password PASSWORD  the password",
        // A sentence.
        "echo \"error: --password is required\"",
        "echo \"use the --password option.\"",
        // Shell syntax, and a PAM rule whose module may be missing.
        "  --user | --password | --port)",
        "agent --password > /var/log/agent.log",
        "-password   optional   pam_gnome_keyring.so use_authtok",
        "-password   [success=1 default=ignore]   pam_x.so",
        "  -password optional pam_gnome_keyring.so use_authtok",
        "auth required pam_x.so\n \t-password\t[success=1 default=ignore] pam_x.so",
        // The next flag in a list, and list items as in a command.
        "args: [\"--password\", \"--verbose\"]",
        "command: [\"psql\", \"--no-password\", \"appdb\"]",
        "subprocess.run([\"systemctl\", \"--no-ask-password\", \"restart\", \"sshd\"])",
        "command: ['podman', 'run', '--secret', 'db', 'web']",
        "{\"cmd\": \"[\\\"podman\\\", \\\"run\\\", \\\"--secret\\\", \\\"db\\\"]\"}",
        "args: [\"--password\", \"$PW\", \"--token\", \"{{ token }}\"]",
        "args: [\"--password\", \"\", \"web\"]",
        // Neighbors that are no list of arguments.
        "{\"ask\":\"read --password\",\"test\":\"jest\"}",
        "{\"flag\":\"--password\",\"name\":\"web\"}",
        // The credential word is no flag's end, or no flag.
        "${prompt:-Password for the disk}",
    ] {
        let text = format!("{text}\n");
        let (after, names) = redacted("/etc/myapp/start.sh", &text);
        if after != text || !names.is_empty() {
            failures.push(format!("{text}  gave {after}  with {names:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A string that ends right after a flag, in a script and in a manifest:
/// the flag has no argument there, so both stay byte for byte. On a line
/// too long to read back, the quote opens an argument.
#[test]
fn a_string_that_ends_at_a_flag_has_no_argument() {
    let mut failures = Vec::new();
    for line in [
        r#"cmd = "agent --password " + pw + " -v""#,
        r#"cmd="agent --password "+pw+" -v""#,
        r#"cmd = "agent --password " + pw"#,
        r#"$cmd = "agent --password " . $pw"#,
        r#"$cmd = "agent --password ".$pw." -v";"#,
        r#"cmd = "agent --user '%s' --password " % user + pw"#,
        "cmd = 'agent --password ' + pw + ' -v'",
        r#"cmd = "it's agent --password " + pw + " -v""#,
        // A Python string prefix before the quote.
        "cmd = f'agent --user {user} --password ' + pw + ' -v'",
        "cmd=r'agent --password '+pw+' -v'",
        "run(b'agent --password ' + pw)",
        "run(user,u'agent --password ' + pw)",
        "cmd = Rb'agent --password ' + pw + b' -v'",
        "cmd = F'agent --password ' + pw + ' -v'",
        r#"args = ["agent --password ", pw, " -v"]"#,
        r#"p "agent --password "; p "x""#,
        r#"{"ask":"read --password ","test":"jest"}"#,
        r#"{"ask": "read --password ", "test": "jest"}"#,
        // A string in a string: its own kind of quote, or its own escaping.
        r#"python -c "cmd = 'agent --password ' + pw + ' -v'""#,
        r#"{"a":"cmd = \"agent --password \" + pw + \" -v\"","b":"c"}"#,
        r#"{"a":"cmd = 'agent --password ' + pw + ' -v'","b":"c"}"#,
    ] {
        let text = format!("{line}\n");
        let (after, names) = redacted("/etc/myapp/start.sh", &text);
        if after != text || !names.is_empty() {
            failures.push(format!("{text}  gave {after}  with {names:?}"));
        }
        let mut snapshot = InspectionSnapshot::new();
        snapshot.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "opt/ruby".into(),
                name: "ruby".into(),
                method: "gem lockfile".into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                manifest_files: [("Gemfile".to_string(), text.clone())].into(),
                ..Default::default()
            }],
            env_files: Vec::new(),
        });
        redact(&mut snapshot, &RedactOptions::default());
        let after = &snapshot.non_rpm_software.unwrap().items[0].manifest_files["Gemfile"];
        if *after != text {
            failures.push(format!("{text}  in a Gemfile gave {after}"));
        }
    }
    let long = format!("\"{}agent --password \" CEDAR9\"", "x ".repeat(3000));
    let (after, _) = redacted("/etc/myapp/start.sh", &long);
    if after.contains("CEDAR9") {
        failures.push("a long line kept its password".into());
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The text left around a flag's credential, and the name of its finding.
/// A password hash keeps the name and the quotes its own pattern gives it.
#[test]
fn a_flag_keeps_its_command_when_its_credential_goes() {
    let des = ["Xy7GAadn", "WeZqE"].concat();
    let sha512 = ["$6", "saltsalt", "HASHHASHHASH"].join("$");
    for (input, want, name) in [
        (
            "agent --password hunter2 --port 80".to_string(),
            "agent --password REDACTED_PASSWORD_1 --port 80",
            "password",
        ),
        (
            "agent --passphrase=hunter2 --port 80".to_string(),
            "agent --passphrase=REDACTED_PASSWORD_1 --port 80",
            "password",
        ),
        (
            "command: [\"agent\", \"--password\", \"hunter2\", \"-v\"]".to_string(),
            "command: [\"agent\", \"--password\", \"REDACTED_PASSWORD_1\", \"-v\"]",
            "password",
        ),
        (
            "exec:--token hunter2 -v".to_string(),
            "exec:--token REDACTED_PASSWORD_1 -v",
            "password",
        ),
        // `--secret` is podman's only in a podman command.
        (
            "agent --secret hunter2 -v".to_string(),
            "agent --secret REDACTED_PASSWORD_1 -v",
            "password",
        ),
        (
            "agent --secret hunter2,x=y -v".to_string(),
            "agent --secret REDACTED_PASSWORD_1 -v",
            "password",
        ),
        (
            "podman run x; agent --secret hunter2".to_string(),
            "podman run x; agent --secret REDACTED_PASSWORD_1",
            "password",
        ),
        (
            "podman pull x && agent --secret hunter2".to_string(),
            "podman pull x && agent --secret REDACTED_PASSWORD_1",
            "password",
        ),
        (
            "podman ps | agent --secret hunter2".to_string(),
            "podman ps | agent --secret REDACTED_PASSWORD_1",
            "password",
        ),
        (
            "podman pull x\nagent --secret hunter2".to_string(),
            "podman pull x\nagent --secret REDACTED_PASSWORD_1",
            "password",
        ),
        (
            "/opt/docker/agent --user=docker --secret hunter2".to_string(),
            "/opt/docker/agent --user=docker --secret REDACTED_PASSWORD_1",
            "password",
        ),
        (
            "podman login --app-secret=hunter2".to_string(),
            "podman login --app-secret=REDACTED_PASSWORD_1",
            "password",
        ),
        (
            "user --name=alice --password hunter2 --plaintext".to_string(),
            "user --name=alice --password REDACTED_PASSWORD_1 --plaintext",
            "password",
        ),
        (
            format!("user --name=alice --iscrypted --password '{des}' --lock"),
            "user --name=alice --iscrypted --password 'REDACTED_PASSWORDHASH_1' --lock",
            "passwordhash",
        ),
        (
            format!("useradd --password '{sha512}' alice"),
            "useradd --password 'REDACTED_PASSWORDHASH_1' alice",
            "passwordhash",
        ),
        // Outside kickstart nothing says a word is a hash.
        (
            format!("agent --password {des} -v"),
            "agent --password REDACTED_PASSWORD_1 -v",
            "password",
        ),
    ] {
        let (text, names) = redacted("/etc/myapp/start.sh", &input);
        assert_eq!(text, want, "{input}");
        assert_eq!(names, [name], "{input}");
    }
}

/// The placeholder covers a flag's argument, all of it, and nothing around
/// it: the quotes of a list item or of the command the flag is in stay, and
/// so does what follows the argument. `CEDAR` and `MAPLE` mark the parts of
/// each credential.
#[test]
fn a_flag_placeholder_covers_the_argument_alone() {
    const PW: &str = "REDACTED_PASSWORD_1";
    let mut failures = Vec::new();
    for (input, want) in [
        // List items, in each quoting.
        (
            r#"["agent", "--password", "CEDAR9 MAPLE9", "-v"]"#,
            r#"["agent", "--password", "@", "-v"]"#,
        ),
        (
            r#"["agent","--password","CEDAR\"MAPLE, x"]"#,
            r#"["agent","--password","@"]"#,
        ),
        (
            "['agent', '--password', 'CEDAR''MAPLE', '-v']",
            "['agent', '--password', '@', '-v']",
        ),
        ("['--password', '$CEDAR']", "['--password', '@']"),
        (r#"['--password', "', CEDAR9"]"#, r#"['--password', "@"]"#),
        (
            r#"{"cmd": "[\"--password\", \"CEDAR9 MAPLE\", \"-v\"]"}"#,
            r#"{"cmd": "[\"--password\", \"@\", \"-v\"]"}"#,
        ),
        // The last word of a quoted command.
        (
            r#"sh -c "agent --password CEDAR""#,
            r#"sh -c "agent --password @""#,
        ),
        (
            r#"["sh", "-c", "agent --password CEDAR", "-v"]"#,
            r#"["sh", "-c", "agent --password @", "-v"]"#,
        ),
        (
            r#"{"a":"agent --password CEDAR","b":"c"}"#,
            r#"{"a":"agent --password @","b":"c"}"#,
        ),
        (
            r#"{"a":"agent --password \"CEDAR MAPLE\"","b":"c"}"#,
            r#"{"a":"agent --password @","b":"c"}"#,
        ),
        (
            r#"{"a":"sh -c \"agent --password CEDAR\"","b":"c"}"#,
            r#"{"a":"sh -c \"agent --password @\"","b":"c"}"#,
        ),
        (
            "bash -c 'agent --password \"CEDAR MAPLE\"' x",
            "bash -c 'agent --password @' x",
        ),
        // What a shell ends a word at.
        ("agent --password CEDAR; ls", "agent --password @; ls"),
        ("x=$(agent --password CEDAR)", "x=$(agent --password @)"),
        ("x=`agent --password CEDAR`", "x=`agent --password @`"),
        (
            "agent --password CEDAR\\\n  -v",
            "agent --password @\\\n  -v",
        ),
        (
            "{run: agent --password CEDAR, n: 1}",
            "{run: agent --password @, n: 1}",
        ),
        // Escaped whitespace, and quotes inside a word.
        (r"agent --password CEDAR\ MAPLE -v", "agent --password @ -v"),
        (
            "agent --password CEDAR\\ \\\tMAPLE -v",
            "agent --password @ -v",
        ),
        (
            r#"{"a":"agent --password CEDAR\\ MAPLE","b":"c"}"#,
            r#"{"a":"agent --password @","b":"c"}"#,
        ),
        ("agent --passphrase=CEDAR\\ MAPLE", "agent --passphrase=@"),
        (
            r#"agent --password CEDAR"MAPLE 9" -v"#,
            "agent --password @ -v",
        ),
        (
            r"agent --password 'CEDAR'\''MAPLE 9' -v",
            "agent --password @ -v",
        ),
        (
            "agent --password CEDAR;&|MAPLE'9 -v",
            "agent --password @ -v",
        ),
        (
            r#"agent --password "CEDAR 9",MAPLE:'MAPLE 9' -v"#,
            "agent --password @ -v",
        ),
        (
            r#"{"a":"agent --password \"CEDAR\\\"9\"MAPLE","b":"c"}"#,
            r#"{"a":"agent --password @","b":"c"}"#,
        ),
        // An operator after a quoted argument, and `&&` and `||` after any.
        (
            r#"agent --password "CEDAR9"&&logger registered"#,
            "agent --password @&&logger registered",
        ),
        (
            "agent --password 'CEDAR9';logger x",
            "agent --password @;logger x",
        ),
        (
            r#"agent --password "CEDAR9"|cat -n"#,
            "agent --password @|cat -n",
        ),
        ("(agent --password 'CEDAR 9')x", "(agent --password @)x"),
        (
            r#"{"a":"agent --password \"CEDAR 9\"&&logger x","b":"c"}"#,
            r#"{"a":"agent --password @&&logger x","b":"c"}"#,
        ),
        (
            "agent --password CEDAR9&&logger x",
            "agent --password @&&logger x",
        ),
        (
            "agent --password CEDAR9||logger x",
            "agent --password @||logger x",
        ),
        // One alone is a character of the password in a unit.
        (
            "ExecStart=/usr/bin/agent --password CEDAR&|;MAPLE|&9 -v",
            "ExecStart=/usr/bin/agent --password @ -v",
        ),
        // A quoted argument that starts as the text after a string does.
        (
            r#"ipa-client-install --password ',"CEDAR9'"#,
            "ipa-client-install --password @",
        ),
        (
            r#"ipa-client-install --password ",'CEDAR9""#,
            "ipa-client-install --password @",
        ),
        (
            r#"echo "a" && agent --password "+CEDAR9""#,
            r#"echo "a" && agent --password @"#,
        ),
        (
            "echo don't; agent --password 'CEDAR MAPLE'",
            "echo don't; agent --password @",
        ),
        (
            "echo don't; agent --password ' CEDAR'",
            "echo don't; agent --password @",
        ),
        (
            "echo don't; agent --password ',CEDAR'",
            "echo don't; agent --password @",
        ),
        // Words that end as a Python string prefix does.
        (
            "echo user's; agent --password ' CEDAR'",
            "echo user's; agent --password @",
        ),
        (
            "echo surf's; agent --password '+CEDAR'",
            "echo surf's; agent --password @",
        ),
        (
            r#"sh -c "agent --password ' CEDAR' -v""#,
            r#"sh -c "agent --password @ -v""#,
        ),
        (
            r#"{"a":"agent --user \"x\" --password \" CEDAR\" -v","b":"c"}"#,
            r#"{"a":"agent --user \"x\" --password @ -v","b":"c"}"#,
        ),
        // Braces and angles around what is no plain name.
        ("agent --password {CEDAR9!Oak} -v", "agent --password @ -v"),
        ("agent --password <CEDAR9!Oak> -v", "agent --password @ -v"),
        (
            r#"["--password", "{CEDAR9!Oak}"]"#,
            r#"["--password", "@"]"#,
        ),
    ] {
        let (text, names) = redacted("/etc/myapp/start.sh", input);
        if text != want.replace('@', PW) || names != ["password"] {
            failures.push(format!("{input}\n  gave {text}\n  with {names:?}"));
        }
        for part in ["CEDAR", "MAPLE"] {
            if text.contains(part) {
                failures.push(format!("{input}\n  kept {part}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// With `=`, a flag's argument ends where it does after a space, so the
/// text around it stays. What the flag rule leaves as written (`$PW`) is
/// still a value after `--password=`, and never was after `--passphrase=`.
#[test]
fn a_flag_with_an_equals_sign_keeps_the_text_around_its_argument() {
    const PW: &str = "REDACTED_PASSWORD_1";
    let mut failures = Vec::new();
    for (input, want) in [
        (
            r#"sh -c "agent --password=CEDAR9""#,
            r#"sh -c "agent --password=@""#,
        ),
        (
            r#"sh -c "agent --password='CEDAR9 MAPLE9' -v""#,
            r#"sh -c "agent --password=@ -v""#,
        ),
        (r#"["--token=CEDAR9","-v"]"#, r#"["--token=@","-v"]"#),
        (
            r#"{"a":"agent --password=CEDAR9","b":"c"}"#,
            r#"{"a":"agent --password=@","b":"c"}"#,
        ),
        (
            r#"agent --password="CEDAR9";logger x"#,
            "agent --password=@;logger x",
        ),
        ("x=$(agent --api-key=CEDAR9)", "x=$(agent --api-key=@)"),
        (
            "ExecStart=/usr/bin/agent --password=&&CEDAR9 -v",
            "ExecStart=/usr/bin/agent --password=@ -v",
        ),
        ("agent --password=$PW -v", "agent --password=@ -v"),
        ("agent --password=-CEDAR9 -v", "agent --password=@ -v"),
        ("agent --passphrase=CEDAR9 -v", "agent --passphrase=@ -v"),
        ("agent --passphrase=$PW -v", "agent --passphrase=$PW -v"),
    ] {
        let (text, _) = redacted("/etc/myapp/start.sh", input);
        if text != want.replace('@', PW) {
            failures.push(format!("{input}\n  gave {text}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A registry login outside a JSON file, and a login file held in base64
/// as a Kubernetes Secret holds one. Only the value is replaced.
#[test]
fn a_registry_login_is_found_by_what_it_decodes_to() {
    let auth = STANDARD.encode(format!("deploy:{}", body("LOGIN", 20)));
    let file = |indent: &str| {
        STANDARD.encode(format!(
            "{{{indent}\"auths\": {{\"quay.io\": {{\"auth\": \"{auth}\"}}}}}}"
        ))
    };
    let mut failures = Vec::new();
    for (input, want) in [
        (
            format!("auth = \"{auth}\""),
            "auth = \"REDACTED_REGISTRY_LOGIN_1\"",
        ),
        (
            format!("//npm.example.com/:_auth={auth}"),
            "//npm.example.com/:_auth=REDACTED_REGISTRY_LOGIN_1",
        ),
        (
            format!("  .dockerconfigjson: {}", file("")),
            "  .dockerconfigjson: REDACTED_REGISTRY_LOGIN_1",
        ),
        (
            format!("  .dockerconfigjson: \"{}\"", file("\n  ")),
            "  .dockerconfigjson: \"REDACTED_REGISTRY_LOGIN_1\"",
        ),
        (
            "{\"identitytoken\":\"hunter2\",\"n\":1}".to_string(),
            "{\"identitytoken\":\"REDACTED_REGISTRY_LOGIN_1\",\"n\":1}",
        ),
        // JSON allows a line break around the colon.
        (
            format!("{{\"auth\"\n\t:\r\n\"{auth}\"}}"),
            "{\"auth\"\n\t:\r\n\"REDACTED_REGISTRY_LOGIN_1\"}",
        ),
        (
            "{\"identitytoken\"\n:\n\"hunter2\"}".to_string(),
            "{\"identitytoken\"\n:\n\"REDACTED_REGISTRY_LOGIN_1\"}",
        ),
        (
            "{\"registrytoken\"\n:\n\"hunter2\"}".to_string(),
            "{\"registrytoken\"\n:\n\"REDACTED_REGISTRY_LOGIN_1\"}",
        ),
        (
            format!("{{\"a\": \"{{\\\"auth\\\":\\n \\\"{auth}\\\"}}\"}}"),
            "{\"a\": \"{\\\"auth\\\":\\n \\\"REDACTED_REGISTRY_LOGIN_1\\\"}\"}",
        ),
        // A login with no user name.
        (
            format!("{{\"auth\": \"{}\"}}", STANDARD.encode(":hunter2")),
            "{\"auth\": \"REDACTED_REGISTRY_LOGIN_1\"}",
        ),
        (
            format!("//npm.example.com/:_auth={}", STANDARD.encode(":hunter2")),
            "//npm.example.com/:_auth=REDACTED_REGISTRY_LOGIN_1",
        ),
    ] {
        let (text, names) = redacted("/etc/myapp/registry.txt", &input);
        if text != want || names != ["registry_login"] {
            failures.push(format!("{input}\n  gave {text}\n  with {names:?}"));
        }
    }
    let no_login = STANDARD.encode("{\"kind\": \"settings\", \"n\": 1}");
    let no_colon = STANDARD.encode("a value with no separator");
    for text in [
        "auth        required      pam_unix.so".to_string(),
        "auth = required".to_string(),
        "auth: perm_denied".to_string(),
        "http_auth: basic".to_string(),
        "{\"auths\":{\"quay.io\":{}},\"credsStore\":\"secretservice\"}".to_string(),
        "{\"auth\":\"\",\"auth\":\"none\"}".to_string(),
        format!("auth = \"{no_colon}\""),
        format!("settings: {no_login}"),
        // A key with no value, before a line that decodes to a login.
        format!("[server]\nauth =\n{auth} = x"),
        format!("auth:\n  {auth}: x"),
        format!("auth\n{auth}"),
        // Words whose first byte in base64 is a colon.
        "auth = OpenID".to_string(),
        "auth: Optional".to_string(),
        format!("{{\"auth\": \"{}\"}}", STANDARD.encode(":")),
    ] {
        let (after, names) = redacted("/etc/myapp/registry.txt", &text);
        if after != text || !names.is_empty() {
            failures.push(format!("{text}\n  gave {after}\n  with {names:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A quadlet's `Secret=` names a secret podman holds
/// (podman-systemd.unit(5)), so the unit is exported as written with
/// nothing in the review: in a `.container`, a `.build` and a drop-in, and
/// for the options spelling beside it.
#[test]
fn a_quadlet_secret_is_a_name() {
    let quadlet = |name: &str, content: &str| QuadletUnit {
        path: format!("etc/containers/systemd/{name}"),
        name: name.into(),
        content: content.into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let container = "[Container]\nImage=quay.io/team/web\n\
        Secret=db-password,type=env,target=DB_PW\nSecret=db-password\n\
        Secret = db-token\nPodmanArgs=--secret=db-password --secret db-token\n";
    let build = "[Build]\nImageTag=localhost/web\nSecret=id=token,src=/run/token\n";
    let drop_in = "[Container]\nSecret=db-password\n";
    let mut snapshot = config_snapshot(
        "/etc/containers/systemd/web.container.d/10-secret.conf",
        drop_in,
    );
    snapshot.containers = Some(ContainerSection {
        quadlet_units: vec![
            quadlet("web.container", container),
            quadlet("web.build", build),
        ],
        ..Default::default()
    });
    redact(&mut snapshot, &RedactOptions::default());
    let files = exported(&snapshot);
    for (name, want) in [
        ("quadlet/web.container", container),
        ("quadlet/web.build", build),
        ("web.container.d/10-secret.conf", drop_in),
    ] {
        let (_, text) = files.iter().find(|(path, _)| path.ends_with(name)).unwrap();
        assert_eq!(text, want, "{name}");
    }
    assert!(snapshot.redactions.is_empty(), "{:?}", snapshot.redactions);
}

/// `Secret=` is a credential in any other file, and in a quadlet wherever
/// it is not the unit's own key.
#[test]
fn a_secret_key_elsewhere_is_redacted() {
    for (path, before, after) in [
        ("/etc/agent/agent.conf", "Secret=", ""),
        ("/etc/systemd/system/agent.service", "Secret=", ""),
        ("/etc/containers/systemd/web.volume", "Secret=", ""),
        ("/opt/agent/web.container", "Secret=", ""),
        (
            "/etc/containers/systemd/web.container",
            "Environment=Secret=",
            "",
        ),
        (
            "/etc/containers/systemd/web.container",
            "Environment=A=1 \\\n  Secret=",
            " B=2",
        ),
        (
            "/etc/containers/systemd/web.container",
            "client_secret=",
            "",
        ),
        ("/etc/containers/systemd/web.container", "Label=secret=", ""),
        ("/etc/agent/start.sh", "agent --secret=", " -v"),
        (
            "/etc/agent/start.sh",
            "podman pull x; agent --secret=",
            " -v",
        ),
    ] {
        let (text, names) = redacted(path, &format!("{before}hunter2{after}\n"));
        assert_eq!(
            text,
            format!("{before}REDACTED_PASSWORD_1{after}\n"),
            "{path}"
        );
        assert_eq!(names, ["password"], "{path}: {before}");
    }
}

/// A credential after a flag in a project's manifest, which no key pattern
/// reads: it reaches neither the snapshot nor an exported file, the rest of
/// the manifest is as written, and a JSON one still parses. A script with
/// no credential, and a key the generic pattern would take, are left alone.
#[test]
fn a_manifest_flag_loses_its_credential_alone() {
    let package = r#"{
  "name": "web",
  "scripts": {
    "login": "az login --username APP --password CEDAR9 --tenant T",
    "last": "agent --password CEDAR9",
    "quoted": "agent --password \"CEDAR9 MAPLE9\" && agent --token 'CEDAR9 MAPLE9'",
    "escaped": "agent --password CEDAR9\\ MAPLE9",
    "asks": "agent --password $PW && agent --no-password db",
    "test": "jest"
  },
  "config": { "password": "from-the-vault", "token": "x" }
}
"#;
    let package_after = r#"{
  "name": "web",
  "scripts": {
    "login": "az login --username APP --password REDACTED_PASSWORD_4 --tenant T",
    "last": "agent --password REDACTED_PASSWORD_4",
    "quoted": "agent --password REDACTED_PASSWORD_3 && agent --token REDACTED_PASSWORD_2",
    "escaped": "agent --password REDACTED_PASSWORD_1",
    "asks": "agent --password $PW && agent --no-password db",
    "test": "jest"
  },
  "config": { "password": "from-the-vault", "token": "x" }
}
"#;
    let compact = |text: &str| {
        text.lines()
            .map(str::trim_start)
            .collect::<Vec<_>>()
            .concat()
    };
    let lock = r#"{"lockfileVersion":3,"packages":{"":{"x":"agent --password CEDAR9"}}}"#;
    let project = |path: &str, method: &str, files: &[(&str, String)]| NonRpmItem {
        path: path.into(),
        name: "web".into(),
        method: method.into(),
        confidence: "high".into(),
        disposition: Disposition::included(),
        manifest_files: files
            .iter()
            .map(|(name, text)| (name.to_string(), text.clone()))
            .collect(),
        ..Default::default()
    };
    let mut snapshot = InspectionSnapshot::new();
    snapshot.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![
            project(
                "opt/web",
                "npm lockfile",
                &[
                    ("package.json", package.into()),
                    ("package-lock.json", lock.into()),
                ],
            ),
            project(
                "opt/compact",
                "npm lockfile",
                &[
                    ("package.json", compact(package)),
                    ("package-lock.json", lock.into()),
                ],
            ),
            project(
                "opt/no-lock",
                "npm manifest",
                &[("package.json", package.into())],
            ),
            project(
                "opt/ruby",
                "gem lockfile",
                &[
                    ("Gemfile", "system 'agent --password CEDAR9'\n".into()),
                    ("Gemfile.lock", "GEM\n  agent --password CEDAR9\n".into()),
                ],
            ),
            project(
                "opt/venv",
                "python venv",
                &[(
                    "requirements.txt",
                    "x==1 --global-option=\"--password CEDAR9\"\n".into(),
                )],
            ),
        ],
        env_files: Vec::new(),
    });
    redact(&mut snapshot, &RedactOptions::default());
    let left = survivors(&snapshot, &["CEDAR9".to_string(), "MAPLE9".to_string()]);
    assert!(left.is_empty(), "{left:#?}");
    let items = &snapshot.non_rpm_software.as_ref().unwrap().items;
    let text = |item: usize, name: &str| items[item].manifest_files[name].as_str();
    assert_eq!(text(0, "package.json"), package_after);
    assert_eq!(text(1, "package.json"), compact(package_after));
    assert_eq!(text(2, "package.json"), package_after);
    assert_eq!(
        text(0, "package-lock.json"),
        lock.replace("CEDAR9", "REDACTED_PASSWORD_1")
    );
    assert_eq!(
        text(3, "Gemfile"),
        "system 'agent --password REDACTED_PASSWORD_1'\n"
    );
    assert_eq!(
        text(3, "Gemfile.lock"),
        "GEM\n  agent --password REDACTED_PASSWORD_1\n"
    );
    assert_eq!(
        text(4, "requirements.txt"),
        "x==1 --global-option=\"--password REDACTED_PASSWORD_1\"\n"
    );
    for item in &items[..3] {
        for (name, text) in &item.manifest_files {
            serde_json::from_str::<serde_json::Value>(text)
                .unwrap_or_else(|e| panic!("{}/{name}: {e}: {text}", item.path));
        }
    }
    let staged = exported(&snapshot)
        .into_iter()
        .filter(|(path, text)| path.ends_with("package.json") && text == package_after)
        .count();
    assert_eq!(staged, 1, "the staged package.json is the redacted one");
}
