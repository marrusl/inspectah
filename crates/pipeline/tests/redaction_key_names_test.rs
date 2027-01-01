//! The names a credential's key can have: camelCase, abbreviated and
//! run-together ones, and directives with a space in place of `=`. Checked
//! through the whole `redact()` pass, with the names that only resemble
//! them.

use crate::redaction_vendor_tokens_test::{config_snapshot, redacted, survivors};
use inspectah_core::redaction::scrub_compose_secrets;
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};
use inspectah_pipeline::redaction::in_place::secrets_in_place;
use inspectah_pipeline::render::secrets::render_secrets_review;

/// What an `@` in an expected text stands for.
const PW: &str = "REDACTED_PASSWORD_1";

const CONF: &str = "/etc/myapp/app.conf";
const SCRIPT: &str = "/etc/myapp/start.sh";
const JSON: &str = "/etc/myapp/app.json";
const YAML: &str = "/etc/myapp/app.yaml";
const UNIT: &str = "/etc/systemd/system/myapp.service";

/// Key names that end in a credential word.
const KEYS: &[&str] = &[
    "dbPassword",
    "adminPassword",
    "keyStorePassword",
    "bindPassword",
    "DBPassword",
    "userPasswd",
    "keyPassphrase",
    "clientSecret",
    "ClientSecret",
    "apiToken",
    "accessKey",
    "AccessKey",
    "secretKey",
    "awsSecretKey",
    "privateKey",
    "signingKey",
    "PGPASSWORD",
    "MYSQL_PWD",
    "bindpw",
    "rootpw",
    "requirepass",
    "smtp_pass",
    "DB_PASS",
    "passphrase",
    "wpa_passphrase",
    "QUEUE_AUTH",
];

/// A path and the text of a line in it, `KEY` for the key's name, with an
/// `@` for the placeholder in the text expected.
const FORMS: &[(&str, &str, &str)] = &[
    (CONF, "KEY=CEDAR9", "KEY=@"),
    (
        CONF,
        "[db]\nKEY = CEDAR9 MAPLE9\nx = 1",
        "[db]\nKEY = @\nx = 1",
    ),
    (SCRIPT, "export KEY=CEDAR9 X=1", "export KEY=@ X=1"),
    (SCRIPT, "export KEY='CEDAR9 MAPLE9' X=1", "export KEY=@ X=1"),
    (SCRIPT, "KEY=\"CEDAR9 MAPLE9\" agent -v", "KEY=@ agent -v"),
    (YAML, "db:\n  KEY: CEDAR9\n  x: 1", "db:\n  KEY: @\n  x: 1"),
    (YAML, "  KEY: \"CEDAR9 MAPLE9\"", "  KEY: @"),
    (UNIT, "Environment=KEY=CEDAR9 X=1", "Environment=KEY=@ X=1"),
    // The value goes with its quotes and what touches them, as it does
    // under `password`.
    (
        JSON,
        r#"{"KEY": "CEDAR9 MAPLE9", "x": 1}"#,
        r#"{"KEY": @ "x": 1}"#,
    ),
    (JSON, "{\n  \"KEY\": \"CEDAR9\"\n}", "{\n  \"KEY\": @\n}"),
    (
        UNIT,
        r#"Environment="KEY=CEDAR9" "X=1""#,
        r#"Environment="KEY=@ "X=1""#,
    ),
];

/// The rows `redact` does not turn into the text expected, or without one
/// `password` finding when a placeholder is.
fn failures<'a>(rows: impl IntoIterator<Item = (&'a str, String, String)>) -> Vec<String> {
    let mut failures = Vec::new();
    for (path, input, want) in rows {
        let (text, names) = redacted(path, &input);
        let found: &[&str] = if want.contains('@') {
            &["password"]
        } else {
            &[]
        };
        if text != want.replace('@', PW) || names != found {
            failures.push(format!("{path}: {input}\n  gave {text}\n  with {names:?}"));
        }
    }
    failures
}

/// Rows of a path, an input and the text expected.
fn table<'a>(rows: &[(&'a str, &str, &str)]) -> Vec<(&'a str, String, String)> {
    rows.iter()
        .map(|&(path, input, want)| (path, input.to_owned(), want.to_owned()))
        .collect()
}

/// Rows of a path and a text that stays as written.
fn unchanged<'a>(rows: &[(&'a str, &str)]) -> Vec<(&'a str, String, String)> {
    rows.iter()
        .map(|&(path, text)| (path, text.to_owned(), text.to_owned()))
        .collect()
}

#[test]
fn a_value_under_each_key_name_is_redacted_in_each_form() {
    // `password` is the reference: each name does what it does.
    let keys = ["password"].iter().chain(KEYS);
    let rows = keys.flat_map(|key| {
        FORMS
            .iter()
            .map(|&(path, input, want)| (path, input.replace("KEY", key), want.replace("KEY", key)))
    });
    let failures = failures(rows);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// No value reaches the snapshot or an exported file.
#[test]
fn no_value_under_a_key_name_is_exported() {
    let mut secrets = Vec::new();
    let mut content = String::new();
    for (i, key) in KEYS.iter().enumerate() {
        let secret = format!("CEDAR{i}MAPLE");
        content.push_str(&format!("{key} = {secret}\n"));
        secrets.push(secret);
    }
    for (directive, i) in [("bindpw", 90), ("rootpw", 91), ("requirepass", 92)] {
        let secret = format!("CEDAR{i}MAPLE");
        content.push_str(&format!("{directive} {secret}\n"));
        secrets.push(secret);
    }
    let mut snapshot = config_snapshot(CONF, &content);
    redact(&mut snapshot, &RedactOptions::default());
    let survivors = survivors(&snapshot, &secrets);
    assert!(survivors.is_empty(), "{}", survivors.join("\n"));
}

#[test]
fn a_name_that_does_not_end_in_a_credential_word_is_left_alone() {
    let failures = failures(unchanged(&[
        // The word is not the end of the name.
        (CONF, "passwordFile = /run/secrets/db"),
        (CONF, "dbPasswordFile = /run/secrets/db"),
        (YAML, "secretName: db-login"),
        (YAML, "tokenUrl: https://login.example.com/token"),
        (JSON, r#"{"accessKeyId": "example-id", "tokenUrl": "x"}"#),
        (CONF, "passwordPolicy = strict"),
        (CONF, "passwordAuthentication = no"),
        ("/etc/ssh/sshd_config", "PasswordAuthentication no"),
        ("/etc/ssh/sshd_config", "PermitEmptyPasswords no"),
        (YAML, "passphrases: 2"),
        (CONF, "bindpw_file = /run/secrets/ldap"),
        // An abbreviation inside another word.
        (SCRIPT, "PWD=/home/x"),
        (SCRIPT, "OLDPWD=/home/x"),
        (SCRIPT, "export PWD=/home/x OLDPWD=/tmp"),
        (CONF, "bypass=1"),
        (CONF, "compass=north"),
        (CONF, "passthrough=yes"),
        (CONF, "pass_through = yes"),
        (YAML, "bypass: true"),
        // The camelCase words are read by their capitals.
        ("/etc/sudoers.d/ops", "%ops ALL=(ALL) NOPASSWD: ALL"),
        (YAML, "chpasswd: {expire: false}"),
        // `_pass` with no delimiter after it.
        (
            "/etc/nginx/conf.d/app.conf",
            "proxy_pass http://127.0.0.1:8080;",
        ),
        (
            "/etc/pam.d/system-auth",
            "auth sufficient pam_unix.so try_first_pass",
        ),
        // systemd's credential settings name a file or a stored credential.
        (UNIT, "LoadCredential=db:/etc/myapp/db.cred"),
        (UNIT, "ImportCredential=myapp.*"),
        // openssl.cnf's stock prompt, and a switch in dracut's scripts.
        (
            "/etc/pki/tls/openssl.cnf",
            "challengePassword\t\t= A challenge password\nchallengePassword_min\t\t= 4\n",
        ),
        (SCRIPT, "ask_passphrase=1"),
        // A comment, an empty value, and NSS and PAM words, as under
        // `password`.
        (CONF, "# dbPassword = CEDAR9"),
        ("/etc/redis/redis.conf", "# requirepass foobared"),
        (CONF, "dbPassword ="),
        (CONF, "passphrase =\nx = 1"),
        (CONF, "dbPassword = files"),
        (YAML, "passphrase: sss"),
        // A directive's name in another place or another name.
        (CONF, "pam_password_prohibit_message Use the bindpw tool"),
        ("/etc/nslcd.conf", "rootpwmoddn cn=admin,dc=example"),
        ("/etc/sudoers", "Defaults rootpw"),
    ]));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A camelCase name can end in a credential word and be a switch, or hold
/// the name of a Kubernetes Secret. Neither is a credential.
#[test]
fn a_switch_or_a_secret_s_name_under_a_camel_case_name_is_left_alone() {
    let mut failures = failures(unchanged(&[
        (YAML, "spec:\n  automountServiceAccountToken: false\n  x: 1"),
        (
            YAML,
            "auth:\n  usePassword: true\n  existingSecret: redis-auth",
        ),
        (YAML, "usePassword: true # a switch"),
        (YAML, "usePassword: \"true\""),
        (YAML, "usePassword: 'false'"),
        (YAML, "redis: {usePassword: false, usePassword: true}"),
        (CONF, "usePassword = true"),
        (CONF, "usePassword = false # a switch"),
        (CONF, "existingSecret = redis-auth # a name"),
        (SCRIPT, "helm install x --set auth.usePassword=true"),
        (SCRIPT, "helm install x --set \"auth.usePassword=true\""),
        // What follows it on the line can touch it.
        (
            SCRIPT,
            "helm install x --set auth.usePassword=true,replicaCount=2",
        ),
        (YAML, "redis: {usePassword: false,replicas: 2}"),
        (YAML, "x: {redis: {usePassword: false},replicas: 2}"),
        (SCRIPT, "usePassword=true;replicas=2"),
        (
            SCRIPT,
            "helm install x --set auth.existingSecret=redis-auth",
        ),
        (YAML, "existingSecret: \"redis-auth\""),
        (YAML, "existingSecret: \"\""),
        (YAML, "existingSecret: 'redis-auth'"),
        (YAML, "existingSecretKey: redis-password"),
        (YAML, "imagePullSecret: registry-login"),
        (YAML, "certificatesSecret: postgresql-tls"),
        (YAML, "tlsSecret: example.com-tls"),
        (YAML, "envFromSecret: grafana-env"),
        (
            JSON,
            r#"{"automountServiceAccountToken": false, "usePassword": "true", "x": 1}"#,
        ),
        (
            JSON,
            r#"{"usePassword":"true","existingSecret":"redis-auth"}"#,
        ),
        (JSON, "{\n  \"existingSecret\": \"redis-auth\"\n}"),
    ]));
    failures.extend(self::failures(table(&[
        // A credential after one is still found.
        (
            JSON,
            r#"{"usePassword":"true","existingSecret":"x","dbPassword":"CEDAR9"}"#,
            r#"{"usePassword":"true","existingSecret":"x","dbPassword":@"#,
        ),
        (
            SCRIPT,
            "helm install x --set existingSecret=x,dbPassword=CEDAR9",
            "helm install x --set existingSecret=x,dbPassword=@",
        ),
        (
            SCRIPT,
            "helm install x --set existingSecret=redis-auth,auth.password=FAKE_CEDAR9",
            "helm install x --set existingSecret=redis-auth,auth.password=@",
        ),
        (
            SCRIPT,
            "helm install x --set auth.usePassword=true,auth.password=FAKE_CEDAR9",
            "helm install x --set auth.usePassword=true,auth.password=@",
        ),
        (
            SCRIPT,
            "helm install x --set auth.password=FAKE_CEDAR9,auth.usePassword=true",
            "helm install x --set auth.password=@",
        ),
        (
            YAML,
            "{usePassword: true,password: FAKE_CEDAR9}",
            "{usePassword: true,password: @",
        ),
        (
            SCRIPT,
            "usePassword=true;dbPassword=FAKE_CEDAR9",
            "usePassword=true;dbPassword=@",
        ),
        // Any other value or name is one.
        (YAML, "dbPassword: trueCEDAR9", "dbPassword: @"),
        (CONF, "dbPassword = trueword", "dbPassword = @"),
        (CONF, "dbPassword = true-x", "dbPassword = @"),
        (CONF, "dbPassword = true.x", "dbPassword = @"),
        (YAML, "dbPassword: \"true CEDAR9\"", "dbPassword: @"),
        (CONF, "dbPassword = true CEDAR9", "dbPassword = @"),
        (YAML, "clientSecret: redis-auth", "clientSecret: @"),
        (YAML, "sharedSecret: redis-auth", "sharedSecret: @"),
        (YAML, "jwtSecret: redis-auth", "jwtSecret: @"),
        // The snake_case names take any value, as before.
        (YAML, "db_password: true", "db_password: @"),
        (YAML, "password: false", "password: @"),
    ])));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The text that two exceptions leave is a credential under any other name.
#[test]
fn an_exception_for_one_name_does_not_cover_another() {
    let failures = failures(table(&[
        (CONF, "password = A challenge password", "password = @"),
        (SCRIPT, "task_passphrase=CEDAR9", "task_passphrase=@"),
    ]));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A second `:` right after a key is markup, as in the lists of an
/// authselect profile's README, and no value. With anything after it, it is
/// part of one.
#[test]
fn a_value_that_is_only_a_colon_is_left_alone() {
    const README: &str = "/etc/authselect/custom/site/README";
    let mut failures = failures(unchanged(&[
        (
            README,
            "with-custom-passwd::\n    Use a custom passwd map.\n",
        ),
        (README, "with-custom-passwd::"),
        (README, "password: :\r\n"),
        (CONF, "dbPassword::"),
    ]));
    failures.extend(self::failures(table(&[
        (README, "password::CEDAR9", "password:@"),
        (README, "password:::", "password:@"),
        (README, "password: :;", "password: @"),
        (CONF, "password: : CEDAR9", "password: @"),
    ])));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A text with a YAML block scalar, and what is left of it, `@` for the
/// placeholder. The header and the indentation stay, so the YAML parses.
const BLOCKS: &[(&str, &str)] = &[
    ("db_password: |\n  CEDAR9\n", "db_password: |\n  @\n"),
    (
        "a:\n  dbPassword: >-\n    CEDAR9 x\n\n      OAK9\n    # y\n  b: z\n",
        "a:\n  dbPassword: >-\n    @\n  b: z\n",
    ),
    (
        "API_TOKEN: |2+ # a note\n\n    CEDAR9\n  OAK9\n\nb: z\n",
        "API_TOKEN: |2+ # a note\n\n    @\n\nb: z\n",
    ),
    (
        "QUEUE_AUTH: |-\r\n  user:CEDAR9\r\n  OAK9\r\nb: z\r\n",
        "QUEUE_AUTH: |-\r\n  @\r\nb: z\r\n",
    ),
    ("QUEUE_AUTH: >\n  Basic CEDAR9", "QUEUE_AUTH: >\n  @"),
    // A key in the block is part of it.
    (
        "app_secret: |\n  password=CEDAR9\n  token: OAK9\n",
        "app_secret: |\n  @\n",
    ),
    (
        "- db_password: |\n    CEDAR9\n  b: z\n",
        "- db_password: |\n    @\n  b: z\n",
    ),
    (
        "- name: DB_PASSWORD\n  value: |\n    CEDAR9\n    OAK9\n- name: B\n",
        "- name: DB_PASSWORD\n  value: |\n    @\n- name: B\n",
    ),
];

/// A block scalar under a credential key goes whole, as one secret: one
/// placeholder and one row, and one finding where nothing is replaced. A
/// compose file's own rule leaves the same text.
#[test]
fn a_block_scalar_under_a_key_goes_whole() {
    let mut failures = Vec::new();
    for path in [YAML, "/etc/myapp/compose.yml", CONF] {
        for (text, want) in BLOCKS {
            let mut snapshot = config_snapshot(path, text);
            let raw = secrets_in_place(&snapshot).len();
            redact(&mut snapshot, &RedactOptions::default());
            let rows = render_secrets_review(&snapshot)
                .lines()
                .filter(|line| line.contains(path))
                .count();
            let after = &snapshot.config.as_ref().unwrap().files[0].content;
            let found = snapshot.redactions.len();
            if *after != want.replace('@', PW)
                || scrub_compose_secrets(after) != after.replace("\r\n", "\n")
                || [raw, found, rows] != [1; 3]
            {
                failures.push(format!(
                    "{path}: {text:?}\n  gave {after:?}, {raw} raw, {found} findings, {rows} rows"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A header with no block after it holds nothing, and a block of another key
/// is not the credential's.
#[test]
fn a_block_scalar_that_holds_no_credential_stays() {
    let certificate = "-----BEGIN CERTIFICATE-----\n  Zm9vYmFy\n  -----END CERTIFICATE-----\n";
    let certificate = format!("tls_cert: |\n  {certificate}");
    let rows = unchanged(&[
        (YAML, "db_password: |\nb: z\n"),
        (YAML, "db_password: |\n\n"),
        (YAML, "a:\n  db_password: |\n  b: z\n"),
        (YAML, "- db_password: >\n  b: z\n"),
        (YAML, "- name: DB_PASSWORD\n  value: |\n  b: z\n"),
        (YAML, "- name: USER\n  value: |\n    MAPLE9\n"),
        (YAML, "# db_password: |\n#   CEDAR9\n"),
        (YAML, "motd: |\n  MAPLE9\n"),
        (YAML, &certificate),
        ("/etc/myapp/notes", "password: |\nnext line\n"),
        ("/etc/myapp/README.md", "| user | password: |\n|---|---|\n"),
    ]);
    let failures = failures(rows);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A `|` or `>` with anything else after it is no header: only what was read
/// as the value goes, and never a later line.
#[test]
fn a_pipe_that_opens_no_block_takes_no_later_line() {
    let rows = table(&[
        (
            SCRIPT,
            "PASSWORD=| agent\n  next\n",
            "PASSWORD=@ agent\n  next\n",
        ),
        (SCRIPT, "PASSWORD=|\n  next\n", "PASSWORD=@\n  next\n"),
        (
            "/etc/myapp/notes",
            "password: > file\n  next\n",
            "password: @ file\n  next\n",
        ),
    ]);
    let failures = failures(rows);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A private key or a hash that is all of a block keeps its own name.
#[test]
fn a_block_that_another_pattern_knows_keeps_its_name() {
    let key = format!(
        "-----BEGIN {0}-----\n  {1}\n  -----END {0}-----",
        "PRIVATE KEY",
        "Zm9v".repeat(16)
    );
    let hash = format!("$6$salt${}", "x".repeat(86));
    for (name, secret, kind) in [
        ("private_key", &key, "privatekey"),
        ("tls_key", &key, "privatekey"),
        ("password", &hash, "passwordhash"),
    ] {
        let text = |block: &str| format!("{name}: |\n  {block}\nb: z\n");
        let want = text(&format!("REDACTED_{}_1", kind.to_uppercase()));
        assert_eq!(redacted(YAML, &text(secret)), (want, vec![kind.to_owned()]));
    }
}

/// The value of an assignment that is quoted whole goes to its closing
/// quote, which stays, where the line sets an environment.
#[test]
fn the_whole_value_of_a_quoted_assignment_is_redacted() {
    const COMPOSE: &str = "/srv/app/compose.yaml";
    let mut failures = Vec::new();
    for (path, input, want) in [
        (
            UNIT,
            r#"Environment="DB_PASSWORD=CEDAR9 MAPLE9""#,
            r#"Environment="DB_PASSWORD=@""#,
        ),
        (
            UNIT,
            r#"Environment="DB_PASSWORD=CEDAR9 MAPLE9" "OTHER=x y""#,
            r#"Environment="DB_PASSWORD=@" "OTHER=x y""#,
        ),
        (
            UNIT,
            r#"Environment="OTHER=x y" 'dbPassword=CEDAR9 MAPLE9' X=1"#,
            r#"Environment="OTHER=x y" 'dbPassword=@' X=1"#,
        ),
        (
            UNIT,
            "Environment = \"A=b\" \\\n  \"DB_PASSWORD=CEDAR9 MAPLE9\"\nUser=x",
            "Environment = \"A=b\" \\\n  \"DB_PASSWORD=@\"\nUser=x",
        ),
        (
            UNIT,
            r#"Environment="DB_PASSWORD=CEDAR9 \"MAPLE9 OAK9\" RIVER9" "X=1""#,
            r#"Environment="DB_PASSWORD=@" "X=1""#,
        ),
        (
            UNIT,
            r"Environment='DB_PASSWORD=CEDAR9 it\'s MAPLE9' 'X=1'",
            "Environment='DB_PASSWORD=@' 'X=1'",
        ),
        (
            "/etc/systemd/system.conf.d/env.conf",
            r#"DefaultEnvironment="DB_PASSWORD=CEDAR9 MAPLE9""#,
            r#"DefaultEnvironment="DB_PASSWORD=@""#,
        ),
        (
            UNIT,
            r#"ExecStart=/usr/bin/env "DB_PASSWORD=CEDAR9 MAPLE9" /usr/bin/agent -v"#,
            r#"ExecStart=/usr/bin/env "DB_PASSWORD=@" /usr/bin/agent -v"#,
        ),
        (
            UNIT,
            r#"ExecStart=podman run -e "DB_PASSWORD=CEDAR9 MAPLE9" --env='API_TOKEN=x' img"#,
            r#"ExecStart=podman run -e "DB_PASSWORD=REDACTED_PASSWORD_2" --env='API_TOKEN=@ img"#,
        ),
        (
            SCRIPT,
            r#"podman run --env="DB_PASSWORD=CEDAR9 MAPLE9" img"#,
            r#"podman run --env="DB_PASSWORD=@" img"#,
        ),
        (
            SCRIPT,
            r#"export "DB_PASSWORD=CEDAR9 MAPLE9" && agent "x y""#,
            r#"export "DB_PASSWORD=@" && agent "x y""#,
        ),
        (
            SCRIPT,
            "  export X=1 'DB_PASSWORD=CEDAR9 MAPLE9'",
            "  export X=1 'DB_PASSWORD=@'",
        ),
        (
            SCRIPT,
            r#"declare -x "DB_PASSWORD=CEDAR9 MAPLE9""#,
            r#"declare -x "DB_PASSWORD=@""#,
        ),
        (
            COMPOSE,
            "environment:\n  - \"DB_PASSWORD=CEDAR9 MAPLE9\"\n  - 'X=1'",
            "environment:\n  - \"DB_PASSWORD=@\"\n  - 'X=1'",
        ),
        // One word loses its closing quote, as it did.
        (
            UNIT,
            r#"Environment="DB_PASSWORD=CEDAR9""#,
            r#"Environment="DB_PASSWORD=@"#,
        ),
        // A command is no assignment: what follows its first word is no
        // password.
        (
            UNIT,
            r#"ExecStart=/bin/sh -c "DB_PASSWORD=CEDAR9 agent --run""#,
            r#"ExecStart=/bin/sh -c "DB_PASSWORD=@ agent --run""#,
        ),
        (
            SCRIPT,
            r#"export X=1; sh -c "DB_PASSWORD=CEDAR9 agent --run""#,
            r#"export X=1; sh -c "DB_PASSWORD=@ agent --run""#,
        ),
        (
            SCRIPT,
            r#"env X=1 sh -ec 'DB_PASSWORD=CEDAR9 agent --run'"#,
            r#"env X=1 sh -ec 'DB_PASSWORD=@ agent --run'"#,
        ),
        (
            SCRIPT,
            r#"export CMD="DB_PASSWORD=CEDAR9 agent --run""#,
            r#"export CMD="DB_PASSWORD=@ agent --run""#,
        ),
        (
            YAML,
            "command:\n  - sh\n  - -c\n  - \"DB_PASSWORD=CEDAR9 agent --run\"",
            "command:\n  - sh\n  - -c\n  - \"DB_PASSWORD=@ agent --run\"",
        ),
        (
            YAML,
            "args:\n- \"-ec\"\n- 'DB_PASSWORD=CEDAR9 agent --run'",
            "args:\n- \"-ec\"\n- 'DB_PASSWORD=@ agent --run'",
        ),
    ] {
        let (text, _) = redacted(path, input);
        if text != want.replace('@', PW) {
            failures.push(format!("{path}: {input}\n  gave {text}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    let secrets = ["CEDAR9", "MAPLE9"].map(str::to_owned);
    for (path, input) in [
        (UNIT, r#"Environment="DB_PASSWORD=CEDAR9 MAPLE9""#),
        (SCRIPT, r#"export "DB_PASSWORD=CEDAR9 MAPLE9""#),
    ] {
        let mut snapshot = config_snapshot(path, input);
        redact(&mut snapshot, &RedactOptions::default());
        let survivors = survivors(&snapshot, &secrets);
        assert!(survivors.is_empty(), "{}", survivors.join("\n"));
    }
}

/// A reference and a placeholder under the new names do what they do under
/// `password`: a key's value is replaced whatever it is.
#[test]
fn a_reference_under_a_new_name_is_read_as_under_password() {
    let mut failures = Vec::new();
    for value in [
        "$DB_PASSWORD",
        "${DB_PASSWORD}",
        "\"$DB_PASSWORD\"",
        "{{ pw }}",
        "\"{{ pw }}\"",
        "\"\"",
        PW,
    ] {
        for (path, sep) in [(CONF, " = "), (SCRIPT, "="), (YAML, ": ")] {
            let after = |key: &str| {
                let (text, names) = redacted(path, &format!("{key}{sep}{value}"));
                (text.strip_prefix(key).map(str::to_owned), names)
            };
            let want = after("password");
            for key in KEYS {
                if after(key) != want {
                    failures.push(format!("{path}: {key}{sep}{value}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_directive_with_a_space_loses_its_credential_alone() {
    const NSLCD: &str = "/etc/nslcd.conf";
    const SLAPD: &str = "/etc/openldap/slapd.conf";
    const REDIS: &str = "/etc/redis/redis.conf";
    const KICKSTART: &str = "/root/anaconda-ks.cfg";
    let mut failures = failures(table(&[
        (
            NSLCD,
            "uid nslcd\nbindpw CEDAR9\nssl no",
            "uid nslcd\nbindpw @\nssl no",
        ),
        // The rest of the line is the password.
        (NSLCD, "bindpw\tCEDAR9 MAPLE9 \n", "bindpw\t@ \n"),
        ("/etc/openldap/ldap.conf", "BINDPW CEDAR9", "BINDPW @"),
        (
            SLAPD,
            "rootdn \"cn=x\"\nrootpw\t\tCEDAR9\n",
            "rootdn \"cn=x\"\nrootpw\t\t@\n",
        ),
        (SLAPD, "rootpw \"CEDAR9 MAPLE9\"", "rootpw @"),
        (SLAPD, "rootpw {SSHA}CEDAR9MAPLE", "rootpw @"),
        (
            REDIS,
            "port 1\r\nrequirepass CEDAR9\r\nport 2",
            "port 1\r\nrequirepass @\r\nport 2",
        ),
        (REDIS, "requirepass 'CEDAR9 MAPLE9'", "requirepass @"),
        // kickstart's options stay, on either side of the password.
        (KICKSTART, "rootpw CEDAR9", "rootpw @"),
        (
            KICKSTART,
            "rootpw --plaintext CEDAR9",
            "rootpw --plaintext @",
        ),
        (KICKSTART, "rootpw CEDAR9 --lock", "rootpw @ --lock"),
        (
            KICKSTART,
            "rootpw --lock --plaintext CEDAR9 # not --iscrypted",
            "rootpw --lock --plaintext @ # not --iscrypted",
        ),
        (
            KICKSTART,
            "rootpw --plaintext --allow-ssh CEDAR9",
            "rootpw --plaintext --allow-ssh @",
        ),
        (
            KICKSTART,
            "rootpw --allow-ssh --lock CEDAR9",
            "rootpw --allow-ssh --lock @",
        ),
        (
            KICKSTART,
            "rootpw --plaintext CEDAR9 --allow-ssh",
            "rootpw --plaintext @ --allow-ssh",
        ),
        (
            KICKSTART,
            "rootpw CEDAR9 --lock --allow-ssh",
            "rootpw @ --lock --allow-ssh",
        ),
        // A quoted password can start as a delimiter does.
        (REDIS, "requirepass \":CEDAR9\"", "requirepass @"),
        (SLAPD, "rootpw '=CEDAR9 MAPLE9'", "rootpw @"),
    ]));
    failures.extend(self::failures(unchanged(&[
        (REDIS, "requirepass \"\""),
        (REDIS, "requirepass"),
        (NSLCD, "bindpw\nssl no"),
        (KICKSTART, "rootpw --lock"),
        (KICKSTART, "rootpw --lock # no root login"),
        (KICKSTART, "rootpw --lock --allow-ssh"),
        (KICKSTART, "rootpw --iscrypted --lock"),
        (KICKSTART, "rootpw --iscrypted locked"),
        (KICKSTART, "rootpw --lock --iscrypted locked"),
        (KICKSTART, "rootpw '--iscrypted' locked"),
    ])));
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    // A hash is still found by the hash patterns, under its own name.
    let prefixed = format!("$6${}${}", "abcdefgh", "x".repeat(86));
    let unprefixed = "Xy7GAadnWeabc";
    for (input, hash) in [
        (format!("rootpw --iscrypted {prefixed}"), prefixed.as_str()),
        (format!("rootpw {prefixed} --iscrypted"), &prefixed),
        (format!("rootpw {prefixed}"), &prefixed),
        (format!("rootpw --iscrypted {unprefixed}#x"), unprefixed),
    ] {
        let (text, names) = redacted(KICKSTART, &input);
        assert_eq!(text, input.replace(hash, "REDACTED_PASSWORDHASH_1"));
        assert_eq!(names, ["passwordhash"], "{input}");
    }
}

/// A WireGuard key keeps its own finding name, `PrivateKey` being a
/// camelCase name too.
#[test]
fn a_wireguard_key_is_named_for_what_it_is() {
    let key = format!("{}=", "A".repeat(43));
    for line in ["PrivateKey = ", "  PrivateKey=", "privateKey = "] {
        let (text, names) = redacted("/etc/wireguard/wg0.conf", &format!("{line}{key}"));
        assert_eq!(text, format!("{line}REDACTED_WIREGUARDKEY_1"));
        assert_eq!(names, ["wireguardkey"], "{line}");
        for comment in [" # a note", "\t#", "# a note"] {
            let (text, names) = redacted(
                "/etc/wireguard/wg0.conf",
                &format!("{line}{key}{comment}\nx = 1"),
            );
            assert_eq!(
                text,
                format!("{line}REDACTED_WIREGUARDKEY_1{comment}\nx = 1")
            );
            assert_eq!(names, ["wireguardkey"], "{line}{comment}");
        }
    }
    // What is no comment goes with the key.
    let (text, _) = redacted(
        "/etc/wireguard/wg0.conf",
        &format!("PrivateKey = {key} CEDAR9"),
    );
    assert_eq!(text, format!("PrivateKey = {PW}"));
}

/// The stock files and saved command outputs among the fixtures hold no
/// credential, and none of their bytes change.
#[test]
fn a_fixture_with_no_credential_stays_as_it_is() {
    /// The fixtures that hold one.
    const WITH_CREDENTIALS: &[&str] = &[
        "network/proxy-environment",
        "network/dnf-proxy.conf",
        "containers/podman-inspect.json",
        "containers/compose.yaml",
        "nonrpm/env-file.txt",
    ];
    let root = std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/fixtures"
    ));
    let mut read = 0;
    for dir in [
        "config",
        "containers",
        "kernelboot",
        "network",
        "nonrpm",
        "scheduled",
        "selinux",
        "services",
        "storage",
        "users",
    ] {
        for entry in walkdir::WalkDir::new(root.join(dir)) {
            let entry = entry.unwrap();
            let name = entry.path().strip_prefix(root).unwrap().to_str().unwrap();
            if !entry.file_type().is_file() || WITH_CREDENTIALS.contains(&name) {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let (text, names) = redacted(&format!("/etc/{name}"), &content);
            assert!(text == content && names.is_empty(), "{name}: {names:?}");
            read += 1;
        }
    }
    assert!(read > 50, "only {read} fixtures were read");
}
