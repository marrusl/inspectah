//! A credential in a YAML list entry of a `name:` and a `value:` line, as
//! Kubernetes writes a container's environment, checked through the whole
//! `redact()` pass.

use crate::redaction_vendor_tokens_test::{config_snapshot, redacted, survivors};
use inspectah_core::types::Disposition;
use inspectah_core::types::containers::{ComposeFile, ContainerSection, QuadletUnit};
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};
use inspectah_pipeline::render::secrets::render_secrets_review;

const YAML: &str = "/etc/app/x.yaml";
const POD_FILE: &str = "/etc/containers/systemd/app.yaml";
const PW: &str = "REDACTED_PASSWORD_1";

const POD: &str = "apiVersion: v1
kind: Pod
metadata:
  name: app
spec:
  containers:
    - name: web
      image: quay.io/example/web:1
      env:
        - name: LOG_LEVEL
          value: debug MAPLE9
        - name: DB_PASSWORD
          value: \"CEDAR9 OAK9\" # rotate in May
        - name: API_TOKEN
          valueFrom:
            secretKeyRef:
              name: app
              key: token
";

/// `@` stands for the placeholder, `CEDAR9` for a password.
fn failures(path: &str, rows: &[(&str, &str)]) -> String {
    let mut failures = Vec::new();
    for (input, want) in rows {
        let (text, names) = redacted(path, input);
        if text != want.replace('@', PW) || want.contains('@') == names.is_empty() {
            failures.push(format!("{input:?}\n  gave {text:?}\n  with {names:?}"));
        }
    }
    failures.join("\n")
}

/// The value goes, and the quotes, the comment and the lines around it
/// stay, so the pod still loads.
#[test]
fn a_pod_loses_its_password_and_nothing_else() {
    let want = POD.replace("CEDAR9 OAK9", PW);
    for path in [YAML, POD_FILE] {
        assert_eq!(
            redacted(path, POD),
            (want.clone(), vec!["password".into()]),
            "{path}"
        );
    }
}

/// No copy keeps the value: a config file, a pod beside the `.kube` quadlet
/// that runs it, or a compose file. The review lists each.
#[test]
fn no_value_of_an_entry_is_exported() {
    let secrets = ["CEDAR9", "OAK9"].map(str::to_owned);
    let mut snapshot = config_snapshot(YAML, POD);
    let mut pod = snapshot.config.as_ref().unwrap().files[0].clone();
    pod.path = POD_FILE.into();
    snapshot.config.as_mut().unwrap().files.push(pod);
    let unit = |name: &str, content: &str| QuadletUnit {
        path: format!("/etc/containers/systemd/{name}"),
        name: name.into(),
        content: content.into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let compose = "/opt/app/compose.yaml";
    snapshot.containers = Some(ContainerSection {
        quadlet_units: vec![
            unit("app.kube", "[Kube]\nYaml=app.yaml\n"),
            unit("copy.yaml", POD),
        ],
        compose_files: vec![ComposeFile {
            path: compose.into(),
            raw_content: Some(POD.into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    redact(&mut snapshot, &RedactOptions::default());
    let survivors = survivors(&snapshot, &secrets);
    assert!(survivors.is_empty(), "{}", survivors.join("\n"));
    let review = render_secrets_review(&snapshot);
    for path in [YAML, POD_FILE, "/etc/containers/systemd/copy.yaml", compose] {
        assert!(review.contains(path), "{path} is not in {review}");
    }
    let quadlets = &snapshot.containers.as_ref().unwrap().quadlet_units;
    assert_eq!(quadlets[0].content, "[Kube]\nYaml=app.yaml\n");
}

#[test]
fn a_value_goes_in_each_form() {
    let mut rows = vec![
        (
            "- name: PASSWORD\n  value: CEDAR9",
            "- name: PASSWORD\n  value: @",
        ),
        (
            "  - name: \"DB_PASSWORD\"\n    value: 'CEDAR9 it''s'\n",
            "  - name: \"DB_PASSWORD\"\n    value: '@'\n",
        ),
        (
            "- name: 'DB_PASSWORD' # login\n  value: \"CEDAR9 \\\" # x\"  # y\n",
            "- name: 'DB_PASSWORD' # login\n  value: \"@\"  # y\n",
        ),
        (
            "- name: DB_PASSWORD\r\n  value: CEDAR9 x#y  # z\r\n  a: b\r\n",
            "- name: DB_PASSWORD\r\n  value: @  # z\r\n  a: b\r\n",
        ),
        (
            "-   name: DB_PASSWORD\n    value: -CEDAR9\n",
            "-   name: DB_PASSWORD\n    value: @\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: \"-CEDAR9\"\n",
            "- name: DB_PASSWORD\n  value: \"@\"\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: '12345'\n",
            "- name: DB_PASSWORD\n  value: '@'\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: files\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
        // A quoted value that goes on to the next line loses its first.
        (
            "- name: DB_PASSWORD\n  value: \"CEDAR9 x\n    y\"\n",
            "- name: DB_PASSWORD\n  value: \"@\n    y\"\n",
        ),
        // Two in a row, and only the second is a credential.
        (
            "- name: USER\n  value: MAPLE9\n- name: DB_PASSWORD\n  value: CEDAR9\n",
            "- name: USER\n  value: MAPLE9\n- name: DB_PASSWORD\n  value: @\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: CEDAR9\n- name: API_TOKEN\n  value: CEDAR9\n",
            "- name: DB_PASSWORD\n  value: @\n- name: API_TOKEN\n  value: @\n",
        ),
        // As in a one-line assignment.
        (
            "- name: DB_PASSWORD\n  value: $CEDAR9\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: ${X:-CEDAR9}\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: ${X} CEDAR9\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: \"${X} CEDAR9\"\n",
            "- name: DB_PASSWORD\n  value: \"@\"\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: \"$(get CEDAR9)\"\n",
            "- name: DB_PASSWORD\n  value: \"@\"\n",
        ),
        // More or less than one variable reference.
        (
            "- name: DB_PASSWORD\n  value: $(getpw)CEDAR9\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: CEDAR9$(OTHER)\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: '$(OTHER) CEDAR9'\n",
            "- name: DB_PASSWORD\n  value: '@'\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: $(A)$(B)\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
        // `$$(NAME)` is Kubernetes's escape: the text itself.
        (
            "- name: DB_PASSWORD\n  value: $$(CEDAR9)\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: $(9CEDAR9)\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
        (
            "- name: DB_PASSWORD\n  value: $()\n",
            "- name: DB_PASSWORD\n  value: @\n",
        ),
    ];
    // A name of each family.
    let keys = [
        "PGPASSWORD",
        "SMTP_PASS",
        "app.db-password",
        "dbPassword",
        "clientSecret",
        "API_KEY",
        "secret_key",
        "WIFI_PSK",
    ];
    let texts = keys.map(|key| {
        (
            format!("- name: {key}\n  value: CEDAR9\n"),
            format!("- name: {key}\n  value: @\n"),
        )
    });
    rows.extend(texts.iter().map(|(a, b)| (a.as_str(), b.as_str())));
    let failures = failures(YAML, &rows);
    assert!(failures.is_empty(), "{failures}");
}

#[test]
fn an_entry_with_no_credential_stays() {
    let rows = [
        // An ordinary name, and names that only hold a credential word.
        "- name: LOG_LEVEL\n  value: debug\n",
        "- name: PASSWORD_FILE\n  value: /run/secrets/db\n",
        "- name: secretName\n  value: db\n",
        "- name: token.expiry\n  value: 10\n",
        // `name:` and `value:` that are not an environment's.
        "- name: Set the password\n  value: x\n",
        "- name: Set the password\n  ansible.builtin.user:\n    name: bob\n",
        "- name: \"Rotate DB_PASSWORD\"\n  value: weekly\n",
        "name: password\nvalue: x\n",
        "- name: password\n  description: the login\n",
        "- name: token\nvalue: x\n",
        "- name: token\n    value: x\n",
        // Held elsewhere, empty, a switch or a Secret's name.
        "- name: DB_PASSWORD\n  valueFrom:\n    secretKeyRef: {name: a, key: b}\n",
        "- name: DB_PASSWORD\n  value: ${DB_PASSWORD}\n",
        "- name: DB_PASSWORD\n  value: \"${DB_PW}\" # x\n",
        // Another variable of the pod.
        "- name: DB_PASSWORD\n  value: $(OTHER)\n",
        "- name: DB_PASSWORD\n  value: \"$(OTHER)\" # x\n",
        "- name: DB_PASSWORD\r\n  value: '$(_db.other-pw2)'\r\n",
        "- name: DB_PASSWORD\n  value: \"\"\n",
        "- name: DB_PASSWORD\n  value: ''\n",
        "- name: DB_PASSWORD\n  value:\n- name: X\n",
        "- name: usePassword\n  value: true\n",
        "- name: usePassword\n  value: \"false\" # x\n",
        "- name: existingSecret\n  value: db-login\n",
        // Comments.
        "# - name: DB_PASSWORD\n#   value: example\n",
        "- name: DB_PASSWORD\n  # value: example\n",
    ]
    .map(|text| (text, text));
    let failures = failures(YAML, &rows);
    assert!(failures.is_empty(), "{failures}");
}

/// Only an entry reads `$(NAME)` as Kubernetes does. Under a key of its own
/// it is a command.
#[test]
fn a_command_of_one_word_is_still_replaced_under_a_key() {
    let failures = failures(
        "/etc/app/run.sh",
        &[
            ("PASSWORD=$(getpw)\n", "PASSWORD=@\n"),
            ("export PASSWORD=\"$(getpw)\"\n", "export PASSWORD=\"@\"\n"),
            ("DB_PASSWORD: $(getpw)\n", "DB_PASSWORD: @\n"),
        ],
    );
    assert!(failures.is_empty(), "{failures}");
}

/// Text joined to a command in a quoted value goes with it, and a quote
/// that opened the value is closed after it: both stay in an entry, both go
/// under a key. In a block list an expansion stays as it is.
#[test]
fn a_value_with_a_command_in_it_keeps_both_quotes_or_neither() {
    let mut rows = Vec::new();
    for value in [
        "$(A)$(B)",
        "$(USER):$(PW)",
        "$(A) x",
        "x$(A)",
        "$(get a)$(get b)",
        "$(A) $(B) # x",
        "$(A)-`b`",
        "`a b`x",
    ] {
        let is_expansion = value.starts_with(['$', '`']);
        for quote in ["\"", "'"] {
            let quoted = format!("{quote}{value}{quote}");
            for end in ["\n", " # y\n", "\r\n", ""] {
                let entry = format!("- name: DB_PASSWORD\n  value: {quoted}{end}");
                let want = entry.replace(value, "@");
                rows.push((entry, want));
                for key in ["PASSWORD=", "DB_PASSWORD: "] {
                    let want = format!("{key}@{end}");
                    rows.push((format!("{key}{quoted}{end}"), want));
                }
                let item = format!("- --password\n- {quoted}{end}");
                let stays = is_expansion && (quote == "\"" || value.starts_with("$("));
                let want = if stays {
                    item.clone()
                } else {
                    item.replace(value, "@")
                };
                rows.push((item, want));
            }
        }
    }
    let rows: Vec<_> = rows.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let failures = failures(YAML, &rows);
    assert!(failures.is_empty(), "{failures}");
}
