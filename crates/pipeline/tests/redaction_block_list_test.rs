//! A credential flag and its value as neighboring items of a list, on two
//! lines, checked through the whole `redact()` pass: a YAML block list, or a
//! list of quoted strings as JSON and TOML have it.

use crate::redaction_vendor_tokens_test::{config_snapshot, redacted, survivors};
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};

const YAML: &str = "/etc/myapp/app.yaml";
const PW: &str = "REDACTED_PASSWORD_1";

/// The value goes and all around it stays: quotes, comments, line endings
/// and the items on either side. `@` stands for the placeholder, `CEDAR9`
/// and `MAPLE9` for parts of a password.
#[test]
fn a_flag_s_value_in_the_next_item_is_redacted() {
    let mut failures = Vec::new();
    for (input, want) in [
        (
            "command:\n  - agent\n  - --password\n  - CEDAR9\n  - -v\n",
            "command:\n  - agent\n  - --password\n  - @\n  - -v\n",
        ),
        // No indentation, and the end of the file with no line break.
        ("- --password\n- CEDAR9", "- --password\n- @"),
        // The flag and the value in each quoting.
        ("- '--password'\n- 'CEDAR9'\n", "- '--password'\n- '@'\n"),
        (
            "- \"--token\"\n- \"CEDAR9 MAPLE9\"\n",
            "- \"--token\"\n- \"@\"\n",
        ),
        ("- --token\n- \"CEDAR9\"\n", "- --token\n- \"@\"\n"),
        ("- \"--token\"\n- CEDAR9\n", "- \"--token\"\n- @\n"),
        // Escapes, and the other kind of quote.
        (
            "- --token\n- \"CEDAR9\\\" MAPLE9\"\n",
            "- --token\n- \"@\"\n",
        ),
        ("- --token\n- 'CEDAR9'' MAPLE9'\n", "- --token\n- '@'\n"),
        ("- --token\n- CEDAR9\"'MAPLE9\n", "- --token\n- @\n"),
        // A plain value holds spaces, and `#` with no space before it.
        (
            "- --password\n- CEDAR9 MAPLE9#x  \n- -v\n",
            "- --password\n- @  \n- -v\n",
        ),
        // A comment after either.
        (
            "- --password # the login\n- CEDAR9 MAPLE9 # see the wiki\n",
            "- --password # the login\n- @ # see the wiki\n",
        ),
        (
            "- '--password' # the login\n- \"CEDAR9 # MAPLE9\" # x\n",
            "- '--password' # the login\n- \"@\" # x\n",
        ),
        // CRLF, and tabs or more spaces after the `-`.
        (
            "  - --password\r\n  - CEDAR9 MAPLE9\r\n  - -v\r\n",
            "  - --password\r\n  - @\r\n  - -v\r\n",
        ),
        (
            "-\t--password \t\n-   \"CEDAR9\"\n",
            "-\t--password \t\n-   \"@\"\n",
        ),
        // Two flags in a row, in any quoting: the second one's value goes.
        (
            "- --password\n- --token\n- CEDAR9\n",
            "- --password\n- --token\n- @\n",
        ),
        (
            "- \"--password\"\n- \"--token\"\n- \"CEDAR9\"\n",
            "- \"--password\"\n- \"--token\"\n- \"@\"\n",
        ),
        (
            "- '--password'\n- '--token'\n- 'CEDAR9'\n",
            "- '--password'\n- '--token'\n- '@'\n",
        ),
        // YAML's quotes are not the shell's, but a bare `$` in single ones
        // stays a character, as in a list on one line.
        ("- --password\n- '$CEDAR9'\n", "- --password\n- '@'\n"),
        // A quoted value that goes on to the next line loses its first.
        (
            "- --password\n- \"CEDAR9 MAPLE9\n  x\"\n",
            "- --password\n- \"@\n  x\"\n",
        ),
        (
            "- --password\n- 'CEDAR9 MAPLE9\n  x'\n",
            "- --password\n- '@\n  x'\n",
        ),
        // Characters that a plain value can start with.
        ("- --password\n- {CEDAR9!}\n", "- --password\n- @\n"),
        ("- --password\n- !CEDAR9\n", "- --password\n- @\n"),
        ("- --password\n- &x CEDAR9\n", "- --password\n- @\n"),
        ("- --password\n- 12345\n", "- --password\n- @\n"),
    ] {
        let (text, names) = redacted(YAML, input);
        if text != want.replace('@', PW) || names != ["password"] {
            failures.push(format!("{input:?}\n  gave {text:?}\n  with {names:?}"));
        }
    }
    // Each pair in a list of them.
    let (text, names) = redacted(
        YAML,
        "- --password\n- CEDAR9\n- --token\n- CEDAR9\n- --secret\n- CEDAR9\n",
    );
    if text != format!("- --password\n- {PW}\n- --token\n- {PW}\n- --secret\n- {PW}\n") {
        failures.push(format!("three pairs gave {text:?} with {names:?}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The value leaves the snapshot, the review and every exported file.
#[test]
fn no_value_in_the_next_item_is_exported() {
    let content = "args:\n  - --password\n  - CEDAR9 MAPLE9\n  - --token\n  - \"OAK9\"\n";
    for path in [YAML, "/etc/containers/systemd/web.yaml"] {
        let mut snapshot = config_snapshot(path, content);
        redact(&mut snapshot, &RedactOptions::default());
        let secrets = ["CEDAR9", "MAPLE9", "OAK9"].map(str::to_owned);
        let survivors = survivors(&snapshot, &secrets);
        assert!(survivors.is_empty(), "{path}: {}", survivors.join("\n"));
    }
}

/// What a flag leaves as its argument elsewhere, it leaves here, and what
/// is not the next item of the same list is no argument of it.
#[test]
fn a_next_item_that_is_no_value_is_left_alone() {
    let mut failures = Vec::new();
    for text in [
        // Another flag.
        "- --password\n- -v\n",
        "- --password\n- \"--verbose\"\n",
        "- --password-file\n- /etc/agent/pw\n",
        "- --no-password\n- appdb\n",
        // An expansion, in any quoting.
        "- --password\n- $TOKEN\n",
        "- --password\n- ${TOKEN}\n",
        "- --password\n- $(TOKEN)\n",
        "- --password\n- \"$(TOKEN)\"\n",
        "- --password\n- '$(TOKEN)'\n",
        "- --password\n- '${TOKEN}'\n",
        // A slot, the flag's own name, an empty string, an alias.
        "- --password\n- {{ .Values.pw }}\n",
        "- --password\n- \"{{ pw }}\"\n",
        "- --password\n- <password>\n",
        "- --db-password\n- DB_PASSWORD\n",
        "- --password\n- \"\"\n- web\n",
        "- --password\n- ''\n- web\n",
        "- --password\n- *login\n",
        // A comment.
        "# - --password\n# - example\n",
        "- --password\n# - example\n",
        "- --password\n- # none\n",
        // Another list, or no list.
        "- --password\n  - web\n",
        "  - --password\n- web\n",
        "- --password\nname: web\n",
        "- --password\n\n- web\n",
        "- agent --password\n- web\n",
    ] {
        let (after, names) = redacted(YAML, text);
        if after != text || !names.is_empty() {
            failures.push(format!("{text:?}\n  gave {after:?}\n  with {names:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const JSON: &str = "/etc/myapp/app.json";
const TOML: &str = "/etc/myapp/app.toml";

/// A line break around the comma changes nothing: the value goes and its
/// quotes, the comma and the layout stay.
#[test]
fn a_flag_s_value_on_the_next_line_of_a_list_is_redacted() {
    let mut failures = Vec::new();
    for (path, input, want) in [
        (
            JSON,
            "{\n  \"args\": [\n    \"--password\",\n    \"CEDAR9 MAPLE9\",\n    \"-v\"\n  ]\n}\n",
            "{\n  \"args\": [\n    \"--password\",\n    \"@\",\n    \"-v\"\n  ]\n}\n",
        ),
        // CRLF, tabs, a blank line, and the comma on the value's line.
        (
            JSON,
            "[\r\n\t\"--password\",\r\n\t\"CEDAR9\"\r\n]\r\n",
            "[\r\n\t\"--password\",\r\n\t\"@\"\r\n]\r\n",
        ),
        (
            JSON,
            "[\"--password\" ,\n\n\"CEDAR9\"]",
            "[\"--password\" ,\n\n\"@\"]",
        ),
        (
            JSON,
            "[\n  \"--password\"\n  , \"CEDAR9\"\n]",
            "[\n  \"--password\"\n  , \"@\"\n]",
        ),
        // Another item, or a comment, before the flag on its line.
        (
            JSON,
            "[\"-c\", \"--password\",\n \"CEDAR9\\\" MAPLE9\"]",
            "[\"-c\", \"--password\",\n \"@\"]",
        ),
        (
            TOML,
            "# the login\nargs = [\n  '--password',\n  'CEDAR9 MAPLE9', # x\n]\n",
            "# the login\nargs = [\n  '--password',\n  '@', # x\n]\n",
        ),
        (
            TOML,
            "args = [\n\t'--token',\r\n\t\"CEDAR9\",\n]\n",
            "args = [\n\t'--token',\r\n\t\"@\",\n]\n",
        ),
        // Two flags in a row: the second one's value goes, on one line too.
        (
            JSON,
            "[\n  \"--password\",\n  \"--token\",\n  \"CEDAR9\"\n]\n",
            "[\n  \"--password\",\n  \"--token\",\n  \"@\"\n]\n",
        ),
        (
            JSON,
            "[\"--password\", \"--token\", \"CEDAR9\"]",
            "[\"--password\", \"--token\", \"@\"]",
        ),
        (
            TOML,
            "a = [\n  '--password',\n  '--token',\n  'CEDAR9',\n]\n",
            "a = [\n  '--password',\n  '--token',\n  '@',\n]\n",
        ),
        (
            JSON,
            r#"{"cmd": "[\"--password\", \"--token\", \"CEDAR9\"]"}"#,
            r#"{"cmd": "[\"--password\", \"--token\", \"@\"]"}"#,
        ),
        // An item that is no value does not hide the pair after it.
        (
            JSON,
            "[\n\"--password\",\n\"$PW\",\n\"--token\",\n\"CEDAR9\"\n]",
            "[\n\"--password\",\n\"$PW\",\n\"--token\",\n\"@\"\n]",
        ),
    ] {
        let (text, names) = redacted(path, input);
        if text != want.replace('@', PW) || names != ["password"] {
            failures.push(format!("{input:?}\n  gave {text:?}\n  with {names:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The same JSON on one line and on many loses the same values and still
/// loads, and no copy of it keeps one.
#[test]
fn a_formatted_list_is_redacted_as_a_minified_one() {
    let value = serde_json::json!({
        "args": [
            "agent", "--password", "CEDAR9 \"MAPLE9\"", "--user", "bob",
            "--token", "--secret", "OAK9", "--api-key", "$KEY", "--passphrase", "",
        ],
        "flag": "--password",
        "name": "web",
    });
    let mut want = value.clone();
    want["args"][2] = "REDACTED_PASSWORD_2".into();
    want["args"][7] = PW.into();
    let secrets = ["CEDAR9", "MAPLE9", "OAK9"].map(str::to_owned);
    for content in [
        value.to_string(),
        serde_json::to_string_pretty(&value).unwrap(),
        serde_json::to_string_pretty(&value)
            .unwrap()
            .replace('\n', "\r\n"),
    ] {
        let (text, names) = redacted(JSON, &content);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("still JSON");
        assert_eq!(parsed, want, "{content}");
        assert_eq!(names, ["password", "password"], "{content}");
        let mut snapshot = config_snapshot(JSON, &content);
        redact(&mut snapshot, &RedactOptions::default());
        let survivors = survivors(&snapshot, &secrets);
        assert!(survivors.is_empty(), "{}", survivors.join("\n"));
    }
}

/// What is no value on one line is none on the next.
#[test]
fn a_string_on_the_next_line_that_is_no_value_is_left_alone() {
    let mut failures = Vec::new();
    for text in [
        // Another flag, and a flag that takes no credential.
        "[\n  \"--token\",\n  \"--verbose\"\n]\n",
        "[\n  \"--password\",\n  \"-v\",\n  \"web\"\n]\n",
        "[\n  \"--no-password\",\n  \"appdb\"\n]\n",
        "[\n  \"--password-file\",\n  \"/etc/agent/pw\"\n]\n",
        // An expansion, a slot, the flag's own name, an empty string.
        "[\n  \"--password\",\n  \"$PW\"\n]\n",
        "[\n  \"--password\",\n  \"$(cat /run/pw)\"\n]\n",
        "[\n  \"--password\",\n  \"{{ pw }}\"\n]\n",
        "[\n  '--password',\n  '<password>'\n]\n",
        "[\n  \"--db-password\",\n  \"DB_PASSWORD\"\n]\n",
        "[\n  \"--password\",\n  \"\",\n  \"web\"\n]\n",
        // podman's options.
        "[\n  \"--secret\",\n  \"db,type=env\"\n]\n",
        // The next member's name, the end of the list, no comma or two.
        "{\n  \"flag\": \"--password\",\n  \"name\": \"web\"\n}\n",
        "[\n  [\"--password\"],\n  \"web\"\n]\n",
        "a = \"--password\"\n\"web\"\n",
        "[\n  \"--password\",,\n  \"web\"\n]\n",
        // A comment line between the two, or a flag that is in a comment.
        "[\n  \"--password\",\n  # the login\n  \"web\"\n]\n",
        "[\n  # \"--password\",\n  \"web\"\n]\n",
        "[\n  # \"--password\",\n  # \"example\",\n  \"web\"\n]\n",
    ] {
        let (after, names) = redacted(TOML, text);
        if after != text || !names.is_empty() {
            failures.push(format!("{text:?}\n  gave {after:?}\n  with {names:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
