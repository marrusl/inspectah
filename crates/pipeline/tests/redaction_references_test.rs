//! The value after a credential key when it is a variable or a command,
//! checked through the whole `redact()` pass: a variable and a command that
//! only reads a file stay, and any other command goes whole.

use crate::redaction_vendor_tokens_test::{config_snapshot, redacted, survivors};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::containers::{ComposeFile, ContainerSection};
use inspectah_pipeline::redaction::engine::{RedactOptions, redact, redact_string};

const PW: &str = "REDACTED_PASSWORD_1";
const SCRIPT: &str = "/etc/myapp/start.sh";
/// A file whose name says nothing of its format.
const PLAIN: &str = "/etc/sysconfig/myapp";
const CONF: &str = "/etc/myapp/app.conf";
const YAML: &str = "/etc/myapp/app.yaml";
const JSON: &str = "/etc/myapp/app.json";
const UNIT: &str = "/etc/systemd/system/myapp.service";
const CRONTAB: &str = "/etc/cron.d/myapp";

/// A key for each pattern that takes an assignment.
const KEYS: &[&str] = &[
    "PASSWORD",
    "DB_PASSWORD",
    "SMTP_PASS",
    "dbPassword",
    "API_KEY",
    "PSK",
    "proxy_password",
];

/// Lines of a script that hold an assignment, `KEY=@`.
const LINES: &[&str] = &[
    "KEY=@\n",
    "export KEY=@\n",
    "KEY=@ agent -v\n",
    "agent --KEY=@ -v\n",
    "if true; then KEY=@; fi\n",
    "(KEY=@)\n",
    "KEY=@ # from the store\n",
];

/// The rows that `redact()` does not turn into the text wanted.
fn failures<'a>(rows: impl IntoIterator<Item = (&'a str, String, String)>) -> Vec<String> {
    rows.into_iter()
        .filter_map(|(path, input, want)| {
            let (text, names) = redacted(path, &input);
            let is_reported = (input != want) == !names.is_empty();
            (text != want || !is_reported)
                .then(|| format!("{path}: {input}\n  gave {text}\n  with {names:?}"))
        })
        .collect()
}

#[test]
fn a_variable_and_a_file_read_stay() {
    let mut rows = Vec::new();
    for value in [
        "${DB_PW}",
        "\"${DB_PW}\"",
        "${DB_PW:-}",
        "\"${DB_PW:?no password given}\"",
        // A name that is a key itself.
        "${PASSWORD}",
        "${PASSWORD:-}",
        "\"${API_KEY:?not set}\"",
        "$(cat /run/secrets/db)",
        "\"$(cat /run/secrets/db)\"",
        "\"$(cat \"$CREDENTIALS_DIRECTORY/db\")\"",
        "$(cat ${DIR}/db-1.txt )",
        "$(cat '/run/db')",
        "$(</run/db)",
        "\"$(< /run/db)\"",
    ] {
        for key in KEYS {
            for line in LINES {
                let text = line.replace("KEY", key).replace('@', value);
                rows.push((SCRIPT, text.clone(), text));
            }
        }
    }
    for (path, text) in [
        (SCRIPT, ": \"${DB_PASSWORD:?must be set}\"\n"),
        (SCRIPT, "agent -p \"${PASSWORD:-}\" -v\n"),
        (SCRIPT, "read -s -p \"Password: \" PASS\n"),
        (SCRIPT, "read -rsp 'Password: ' PASS </dev/tty\n"),
        (SCRIPT, "printf \"Password: \"; read -r PASS\n"),
        (SCRIPT, "x=$(systemd-ask-password \"Password:\")\n"),
        (SCRIPT, "agent --password \"$(cat /run/db)\" --queue mail\n"),
        (PLAIN, "DB_PASSWORD=${DB_PW}\n"),
        (YAML, "password: \"${DB_PW}\" # from the environment\n"),
        (YAML, "env: [\"DB_PASSWORD=${DB_PW}\", \"X=1\"]\n"),
        (JSON, "{\"password\": \"${DB_PW}\"}\n"),
        (UNIT, "ExecStart=/usr/bin/agent --password=${DB_PW} -v\n"),
        (CRONTAB, "1 * * * * root PASSWORD=$(cat /run/db) agent\n"),
        (CONF, "run = env PASSWORD=$(cat /run/db) agent\n"),
    ] {
        rows.push((path, text.into(), text.into()));
    }
    let failures = failures(rows);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The placeholder takes the command and nothing around it, so the script
/// still parses.
#[test]
fn any_other_command_is_replaced_whole() {
    let mut rows = Vec::new();
    for command in [
        "$(pass show db)",
        "$(echo CEDAR9)",
        "$(echo $(cat f) CEDAR9)",
        "$(mysql -pCEDAR9)",
        "$(getent passwd \"$user\" | cut -d: -f2)",
        "$(awk -F: '{print $2 \")\"}' /run/db)",
        "$(curl -H 'Authorization: Basic CEDAR9' https://example.com/)",
        "$(agent \"a \\\") b\" (c) \\))",
        "$(systemd-ask-password \"Passphrase:\")",
        // More than one file, an option, or more than a file name.
        "$(cat f CEDAR9)",
        "$(cat -n f)",
        "$(cat f | CEDAR9)",
        "$(cat <<<CEDAR9)",
        // Another key in it.
        "$(agent --token=CEDAR9)",
        "$(DB_PASSWORD=CEDAR9 agent dbPassword=CEDAR9 PSK=CEDAR9 x)",
        "`cat /run/token`",
        "`agent \\`cat f\\` CEDAR9`",
    ] {
        for quote in ["", "\""] {
            for key in KEYS.iter().filter(|key| **key != "PSK") {
                for line in LINES {
                    let line = line.replace("KEY", key);
                    let text = |value: &str| line.replace('@', &format!("{quote}{value}{quote}"));
                    rows.push((SCRIPT, text(command), text("@")));
                }
            }
        }
    }
    for (path, text, want) in [
        (YAML, "password: `CEDAR9 x` # y\n", "password: @ # y\n"),
        (
            JSON,
            "{\"password\": \"$(mysql -pCEDAR9)\"}\n",
            "{\"password\": \"@\"}\n",
        ),
        (
            UNIT,
            "Environment=\"PASSWORD=$(mysql -pCEDAR9)\" X=1\n",
            "Environment=\"PASSWORD=@\" X=1\n",
        ),
        (CONF, "password = $(mysql -pCEDAR9)\n", "password = @\n"),
    ] {
        rows.push((path, text.into(), want.into()));
    }
    let rows = rows
        .into_iter()
        .map(|(path, input, want)| (path, input, want.replace('@', PW)));
    let failures = failures(rows);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Text joined to a command in one string goes with it, and so do both
/// quotes, also where the command has quotes of its own.
#[test]
fn a_string_with_a_command_in_it_goes_with_both_quotes() {
    let mut rows = Vec::new();
    for value in [
        "$(get a)CEDAR9",
        "$(get a)$(get b)",
        "$(get \"a b\") CEDAR9",
        "$(get \"a b\")CEDAR9 x",
        "$(get \"a b\") $(get \"c d\") CEDAR9",
        "$(get \"a b\") \\\"CEDAR9\\\" (x) it's",
        "`get a` CEDAR9",
        "$(get a)(CEDAR9)",
        "$(get \"a b\")(CEDAR9) \u{e9}",
    ] {
        for key in KEYS {
            for (line, want) in [
                ("KEY=\"@\"\n", "KEY=@\n"),
                ("export KEY=\"@\" # x\n", "export KEY=@ # x\n"),
                ("KEY=\"@\" agent \"x y\"\n", "KEY=@ agent \"x y\"\n"),
            ] {
                let input = line.replace("KEY", key).replace('@', value);
                let name = if *key == "PSK" {
                    "REDACTED_WIFIPSK_1"
                } else {
                    PW
                };
                rows.push((SCRIPT, input, want.replace("KEY", key).replace('@', name)));
            }
        }
    }
    let failures = failures(rows);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The literals a command was given leave the snapshot, the review and
/// every exported file.
#[test]
fn no_literal_in_a_command_is_exported() {
    let secrets = ["CEDAR9", "c3ZjOkNFREFSOQ=="].map(str::to_owned);
    for path in [SCRIPT, "/etc/profile.d/myapp.sh"] {
        for command in [
            "$(mysql -pCEDAR9)",
            "$(openssl passwd CEDAR9)",
            "$(curl -H 'Authorization: Basic c3ZjOkNFREFSOQ==' https://example.com/)",
            "$(echo $(cat f) CEDAR9)",
            "$(echo CEDAR9)",
            "`echo CEDAR9`",
        ] {
            for key in KEYS {
                let text = format!("export {key}=\"{command}\"\n{key}={command}\n");
                let mut snapshot = config_snapshot(path, &text);
                redact(&mut snapshot, &RedactOptions::default());
                let survivors = survivors(&snapshot, &secrets);
                assert!(survivors.is_empty(), "{text}{}", survivors.join("\n"));
            }
        }
    }
}

/// `CEDAR9` is part of a password, or could be one, in each.
#[test]
fn a_value_that_can_hold_a_password_is_redacted() {
    let mut rows: Vec<(&str, String)> = Vec::new();
    for value in [
        // Text before or after.
        "$(cat f)CEDAR9",
        "\"$(cat f)CEDAR9\"",
        "\"$(cat f) CEDAR9\"",
        "$(agent get)/CEDAR9",
        "$(agent get);CEDAR9",
        "\"$(agent get)\"CEDAR9",
        "CEDAR9$(cat</f)",
        "${DB_PW}CEDAR9",
        "\"${DB_PW} CEDAR9\"",
        "\"${CEDAR9};\"",
        "${PASSWORD:-}CEDAR9",
        "\"${PASSWORD:?not set} CEDAR9\"",
        // A default.
        "${DB_PW:-CEDAR9}",
        "${PASSWORD:-CEDAR9}",
        "\"${DB_PW:-CEDAR9 x}\"",
        "${DB_PW-CEDAR9}",
        "${DB_PW:=CEDAR9}",
        "${DB_PW:+CEDAR9}",
        "\"${DB_PW:-$(echo CEDAR9)}\"",
        "${DB_PW#CEDAR9}",
        // One that does not close.
        "${CEDAR9",
        "$(CEDAR9",
        "`CEDAR9",
        // Single quotes expand nothing.
        "'${CEDAR9}'",
        "'$(cat CEDAR9)'",
        // Nothing says that this is no password.
        "$CEDAR9",
        "\"$CEDAR9\"",
        "$1$CEDAR9",
    ] {
        for key in KEYS {
            rows.push((SCRIPT, format!("{key}={value}\n")));
        }
    }
    // A string that opens before the key.
    for value in ["$(cat f)", "$(agent get)", "${DB_PW}"] {
        rows.push((SCRIPT, format!("export \"PASSWORD={value} CEDAR9\"\n")));
    }
    // Where the format takes a value as written.
    for value in ["${CEDAR9}", "\"${CEDAR9}\"", "$(<CEDAR9)"] {
        rows.push((CONF, format!("[db]\npassword = {value}\n")));
        rows.push(("/etc/myapp/app.env", format!("PASSWORD={value}\n")));
        rows.push((CRONTAB, format!("PASSWORD={value}\n")));
        rows.push(("/proc/cmdline", format!("ro app.password={value} quiet\n")));
        rows.push((UNIT, format!("Environment=X=1 PASSWORD={value}\n")));
        rows.push((UNIT, format!("Environment=X=1 \\\n  PASSWORD={value}\n")));
    }
    // A word after a prompt.
    for text in [
        "login \"password: \" CEDAR9\n",
        "login 'password=' CEDAR9\n",
        "[\"password: \", \"CEDAR9\"]\n",
    ] {
        rows.push((SCRIPT, text.into()));
    }
    let survivors: Vec<String> = rows
        .iter()
        .filter_map(|(path, text)| {
            let (after, _) = redacted(path, text);
            after
                .contains("CEDAR9")
                .then(|| format!("{path}: {text}\n  gave {after}"))
        })
        .collect();
    assert!(survivors.is_empty(), "{}", survivors.join("\n"));
}

/// A vendor token is found by its own form in a value that stays.
#[test]
fn a_vendor_token_in_a_value_that_stays_is_redacted() {
    let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
    for value in [
        format!("$(cat {token})"),
        format!("${{{token}}}"),
        format!("\"${{PW:?{token}}}\""),
    ] {
        let (text, names) = redacted(SCRIPT, &format!("PASSWORD={value}\n"));
        assert!(!text.contains(&token), "{value} gave {text} with {names:?}");
    }
}

/// The search for a command's end stops at a byte limit, which can fall
/// inside a character. Past it the value ends where it does without one.
#[test]
fn a_command_is_read_to_a_byte_limit() {
    const LIMIT: usize = 4096;
    for (len, is_read) in [(LIMIT - 1, true), (LIMIT, true), (LIMIT + 1, false)] {
        for filler in ["x", "é"] {
            let around = "$(a -pCEDAR9 )".len();
            let fill = filler.repeat((len - around) / filler.len());
            let pad = "x".repeat(len - around - fill.len());
            let command = format!("$(a -pCEDAR9 {pad}{fill})");
            assert_eq!(command.len(), len);
            let (text, _) = redacted(SCRIPT, &format!("PASSWORD=\"{command}\"\n"));
            // Without its end, the string goes with its quotes.
            let want = if is_read { "\"@\"" } else { "@" };
            assert_eq!(
                text,
                format!("PASSWORD={want}\n").replace('@', PW),
                "{len} {filler}"
            );
        }
    }
    // The character that the limit cuts is after the command.
    let command = format!("$(a {})", "x".repeat(LIMIT - 6));
    let (text, _) = redacted(SCRIPT, &format!("PASSWORD={command} é\n"));
    assert_eq!(text, format!("PASSWORD={PW} é\n"));
    let (text, _) = redacted(SCRIPT, &format!("PASSWORD={command}é x\n"));
    assert_eq!(text, format!("PASSWORD={PW} x\n"));
}

/// Text with no file of its own follows the same rule.
#[test]
fn a_string_follows_the_rule_of_a_file() {
    for (text, want) in [
        ("agent PASSWORD=${DB_PW} -v", "agent PASSWORD=${DB_PW} -v"),
        ("PASSWORD=\"$(cat /run/db)\"", "PASSWORD=\"$(cat /run/db)\""),
        ("agent PASSWORD=$(get CEDAR9) -v", "agent PASSWORD=@ -v"),
    ] {
        assert_eq!(redact_string(text), want.replace('@', PW));
    }
}

/// Compose fills `${NAME}` in when it starts the project. The compose pass
/// runs after the patterns, on its own list of key names, and agrees.
#[test]
fn a_compose_file_keeps_its_variables() {
    let redacted = |content: &str| {
        let mut snapshot = InspectionSnapshot::new();
        snapshot.containers = Some(ContainerSection {
            compose_files: vec![ComposeFile {
                path: "/opt/app/compose.yaml".into(),
                raw_content: Some(content.into()),
                ..Default::default()
            }],
            ..Default::default()
        });
        redact(&mut snapshot, &RedactOptions::default());
        let mut files = snapshot.containers.unwrap().compose_files;
        files.remove(0).raw_content.unwrap()
    };
    let file = |value: &str| {
        format!(
            "services:\n  db:\n    environment:\n      DB_PASSWORD: {value}\n  web:\n    environment:\n      - DB_PASSWORD={value}\n"
        )
    };
    for value in [
        "${DB_PASSWORD}",
        "\"${DB_PASSWORD}\"",
        "${DB_PASSWORD:?set it}",
        "${DB_PASSWORD:-}",
    ] {
        assert_eq!(redacted(&file(value)), file(value));
    }
    for value in [
        "${DB_PASSWORD:-CEDAR9}",
        "${X}CEDAR9",
        "$CEDAR9",
        "$(cat CEDAR9)",
        "\"$(mysql -pCEDAR9)\"",
    ] {
        let content = redacted(&file(value));
        assert!(!content.contains("CEDAR9"), "{value} gave {content}");
    }
}
