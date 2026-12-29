//! Vendor credentials redaction knows by their own form, under any key or
//! none, checked over the whole `redact()` pass and every exported file.
//!
//! Every fake is built from parts at run time, so no format-valid token is
//! in this source for a secret scanner to report.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{ComposeFile, ContainerSection, QuadletUnit};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::network::NetworkSection;
use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
use inspectah_core::types::scheduled::{GeneratedTimerUnit, ScheduledTaskSection};
use inspectah_core::types::users::UserGroupSection;
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};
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
        kind: "bearer_token",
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
fn survivors(snapshot: &InspectionSnapshot, secrets: &[String]) -> Vec<String> {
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

fn config_snapshot(path: &str, content: &str) -> InspectionSnapshot {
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
fn redacted(path: &str, content: &str) -> (String, Vec<String>) {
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
        let cron = format!("/usr/bin/fetch -H \"{}\"", plant("CRON"));
        snapshot.scheduled_tasks = Some(ScheduledTaskSection {
            generated_timer_units: vec![GeneratedTimerUnit {
                name: "cron-fetch".into(),
                service_content: format!("[Service]\nExecStart={cron}\n"),
                command: cron,
                source_path: "etc/cron.d/fetch".into(),
                ..Default::default()
            }],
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
            "etc/cron.d/fetch",
            "generated:cron-fetch.service",
            "/etc/containers/systemd/web.container",
            "/opt/stack/compose.yaml",
            "/opt/app/.env",
            "opt/webapp/package.json",
            "/etc/hosts",
            "/etc/sudoers",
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
        // A JWT in a header is named as one; any other value as a bearer
        // token, however short.
        (
            format!("Authorization: Bearer {jwt}"),
            "Authorization: Bearer REDACTED_JWT_1",
            "jwt",
        ),
        (
            "Authorization: Bearer hunter".to_string(),
            "Authorization: Bearer REDACTED_BEARER_TOKEN_1",
            "bearer_token",
        ),
        (
            "add_header Authorization \"Bearer hunter\";".to_string(),
            "add_header Authorization \"Bearer REDACTED_BEARER_TOKEN_1\";",
            "bearer_token",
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
        // Dotted base64 that is no JWT, and a JWT's header alone.
        format!("blob = {run}.{run}.{run}"),
        format!("blob = eyJhbGciOiJIUzI1NiJ9.{run}.{run}"),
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
        "Authorization: Bearer $TOKEN".to_string(),
        "Authorization: Bearer <token>".to_string(),
        "proxy_set_header Authorization \"Bearer ${TOKEN}\";".to_string(),
        // A flag with no value written in place.
        "ExecStart=/usr/bin/agent --token --verbose".to_string(),
        "ExecStart=/usr/bin/agent --token $TOKEN".to_string(),
        "ExecStart=/usr/bin/agent --token \"${TOKEN}\"".to_string(),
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
