use crate::redaction::engine::is_false_positive_value;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use inspectah_collect::password_hash::{Detection, hash_alternation, is_password_hash};
use inspectah_core::machine_state::rpm_backup_base;
use inspectah_core::redaction::{
    AUTH_METHODS, AUTH_SUFFIX, CredentialStore, SCHEME_SEPARATORS, is_auth_setting,
    names_auth_setting,
};
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::redaction::{
    Confidence, DetectionMethod, FindingKind, RedactionFinding, RedactionKind,
};
use regex::{Captures, Match, Regex};
use std::ops::Range;
use std::sync::LazyLock;

/// A URL's scheme separator as a regex fragment: any spelling core's
/// [`SCHEME_SEPARATORS`] lists, `://` or JSON's escaped `:\/\/` with a
/// backslash before either slash, as one non-capturing group. Built from
/// that list, so the pipeline's matchers and core's scrubbers cannot read
/// different spellings. Every URL credential matcher keys on this, so the
/// escaped form is masked as the plain one is; the escapes themselves are
/// kept.
pub(crate) static SCHEME_SEPARATOR: LazyLock<String> = LazyLock::new(|| {
    let spellings: Vec<String> = SCHEME_SEPARATORS.iter().map(|s| regex::escape(s)).collect();
    format!("(?:{})", spellings.join("|"))
});

/// [`SCHEME_SEPARATOR`], compiled, for code that finds a separator
/// without a larger pattern around it.
pub(crate) static SCHEME_SEPARATOR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&SCHEME_SEPARATOR).expect("scheme separator regex"));

/// A compiled pattern with its metadata for secret detection.
pub(crate) struct SecretPattern {
    pub regex: Regex,
    pub finding_kind: FindingKind,
    pub detection_method: DetectionMethod,
    pub confidence: Confidence,
    /// Human-readable remediation advice.
    pub remediation: &'static str,
    /// A condition on a match that the regex cannot state, checked against
    /// the content the match came from. A match it refuses is not a
    /// finding. `None` accepts every match.
    pub accept: Option<fn(&str, &Captures<'_>) -> bool>,
    /// Whether a match whose secret is a known NSS or PAM word (`files`,
    /// `sss`, `required`) is dropped as a false positive. True for the
    /// generic `password:` patterns, which `nsswitch.conf` and PAM
    /// stacks match by accident; false for a key that only ever holds a
    /// secret, where `files` is as good a password as any.
    pub filter_nss_pam_tokens: bool,
    /// Whether a match on a `.repo` file's `[section]` header whose id is
    /// one dnf accepts is dropped. True only for the generic `key: value`
    /// pattern: a repo id may spell a credential key (a COPR id's
    /// `token:`), and its characters (letters, digits, `-_.:`) can hold no
    /// match of any other pattern but the AWS key id and the vendor tokens,
    /// which stay live.
    pub spares_repo_id_headers: bool,
    /// The paths whose file format this pattern describes, when it
    /// describes only some: a match elsewhere, or in content with no
    /// path, is not a finding. `None` applies the pattern everywhere.
    pub paths: Option<fn(&str) -> bool>,
    /// Which lines of a field the pattern searches ([`Reach`]).
    pub reach: Reach,
}

/// Which lines of a field a pattern searches.
///
/// A pattern that knows a credential by its key (`password=`, a URI's
/// user information) skips a comment line, where such a match is usually
/// an example or a disabled default. A bearer token known by its vendor
/// prefix is a whole credential that works wherever it was written, and
/// commenting it out does not revoke it: the file still carries it into
/// the snapshot, the config tree and the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// Every line but a comment line, as the file's parser defines one
    /// (`comment_markers` in the engine).
    DataLines,
    /// Every line, comment lines included: a bearer token found by its
    /// own prefix, with nothing around it to tell an example from a live
    /// value, or a file that is one credential.
    AnyHostText {
        /// The wire name of the credential, such as `gitlab_token`: what a
        /// finding's `pattern` and the placeholder say was found, where the
        /// finding kind says only that it is a credential.
        credential: &'static str,
    },
}

impl SecretPattern {
    /// The wire name of what this pattern finds, which its findings carry
    /// as `pattern` and its placeholders as their kind.
    pub(crate) fn name(&self) -> String {
        match self.reach {
            Reach::AnyHostText { credential } => credential.to_owned(),
            Reach::DataLines => format!("{:?}", self.finding_kind).to_lowercase(),
        }
    }

    /// Whether the pattern knows a credential by its own form, so it
    /// reads any host text ([`Reach::AnyHostText`]).
    pub(crate) fn reads_any_host_text(&self) -> bool {
        matches!(self.reach, Reach::AnyHostText { .. })
    }

    /// Whether the pattern finds a flag's argument ([`credential_flag`]).
    pub(crate) fn reads_a_flag(&self) -> bool {
        self.regex
            .capture_names()
            .any(|name| name == Some(FLAG_GROUP))
    }
}

/// Name of the capture group holding the secret itself.
///
/// A pattern that matches context around the secret (a key and its
/// delimiter, a URI's scheme and user, the byte before an AWS key
/// id) puts the secret in `(?P<secret>...)`. The engine replaces only that
/// group, filters on that group's text, and leaves the rest of the match as
/// written. A pattern without the group is replaced whole, which is right
/// only when the whole match is the secret (a PEM block, a hash).
pub(crate) const SECRET_GROUP: &str = "secret";

/// Returns true if `b` can be part of an AWS access key id, so a key id
/// next to it is part of a longer run and not a key id.
fn is_aws_key_byte(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit()
}

/// The credential key names that are also command-line flags taking the
/// credential itself as their argument, for the flag pattern
/// ([`CREDENTIAL_FLAG`]). The names [`credential_keys`] adds to them are
/// left out there: `--private-key`, `--signing-key` and the like take a
/// file or a key's id.
macro_rules! flag_credential_keys {
    () => {
        "password|passwd|db_password|secret|api_key|api_secret|token|access_key|secret_key|auth_key|apikey|api-key|authtoken"
    };
}

/// The key names the generic credential pattern ([`GENERIC_CREDENTIAL`])
/// and the credential name test ([`is_credential_name`]) share, as a regex
/// alternation, so what is detected in a file and what is detected by name
/// on the kernel command line cannot drift apart.
macro_rules! credential_keys {
    () => {
        concat!(
            flag_credential_keys!(),
            "|credential|private_key|encryption_key|signing_key|master_key|service_key|authtok",
            "|passphrase|pgpassword|mysql_pwd|bindpw|rootpw|requirepass"
        )
    };
}

/// A key named for a credential, to its end, as a regex for a pattern that
/// ignores case. What comes after it says that the key ends there, so
/// `passwordFile`, `secretName` and `accessKeyId` are none. It is one of:
/// - a [`credential_keys`] name, whole or after `_` or a non-word character;
/// - a name ending in `_pass`. `pass` with no `_` before it also ends
///   `bypass` and `compass`;
/// - the same words at the end of a camelCase name (`dbPassword`,
///   `ClientSecret`, `accessKey`), read by their capitals, so the `passwd`
///   of `chpasswd` is none. `Credential` is not one of them: systemd's
///   `LoadCredential=` and `ImportCredential=` name a file or a credential
///   held elsewhere. A match of this kind is in [`CAMEL_CASE_GROUP`];
/// - a variable's name in upper case that ends in [`AUTH_SUFFIX`]
///   (`QUEUE_AUTH`). A lower-case `require_auth` or `proxy_auth` is a
///   service's directive, and a placeholder there breaks the service. What
///   such a name holds can be a setting too ([`is_auth_setting`]).
macro_rules! credential_key {
    () => {
        concat!(
            r"(?:(?-i:\b[A-Z0-9_]*_AUTH)|(?:^|\b|_)(?:",
            credential_keys!(),
            r"|(?-i:(?:api|access|secret|auth|private|encryption|signing|master|service)Key)",
            r")|_pass",
            r"|(?P<camel>(?-i:Password|Passwd|Passphrase|Secret|Token",
            r"|(?:Api|Access|Secret|Auth|Private|Encryption|Signing|Master|Service)Key)))"
        )
    };
}

/// Name of the capture group holding the word of a [`credential_key`] that
/// ends a camelCase name.
const CAMEL_CASE_GROUP: &str = "camel";

/// The generic `key=value` credential pattern's source; see its entry in
/// [`PATTERNS`].
const GENERIC_CREDENTIAL: &str = concat!(
    r"(?i)",
    credential_key!(),
    r"[ \t]*[=:][ \t]*(?P<secret>\S+)"
);

/// A value that is one word of its line, quoted whole or not at all, as a
/// regex: a quoted one with its quotes and on to the next whitespace.
const WORD_VALUE: &str = r#""(?:[^"\\\r\n]|\\[^\r\n]?)+"?\S*|'(?:[^'\r\n]|'')+'?\S*|\S+"#;

/// A flag named for a credential, as a regex: it ends in one of
/// [`flag_credential_keys`], each `_` of which a flag may write as `-`, or
/// in `passphrase`.
static FLAG_NAME: LazyLock<String> = LazyLock::new(|| {
    let keys = flag_credential_keys!().replace('_', r"[_\-]");
    format!(r"(?P<{FLAG_GROUP}>--?(?:[a-z0-9_\-]*[_\-])?(?:{keys}|passphrase))")
});

/// Name of the capture group holding the flag of a [`credential_flag`]
/// pattern, its dashes included.
const FLAG_GROUP: &str = "flag";

/// A character that goes on a word after a quote inside it. Any other
/// character there says that the quote closed a string the word is in:
/// `"agent --password x", "-v"`.
const AFTER_QUOTE: &str = r#"(?:[^\s"'\\;)&|`,:\]}>]|\\+(?:[ \t]|[^\s"'\\]))"#;

/// The argument after a flag and a space or `=`, as a regex: one word of a
/// command, quoted whole, in part or not at all, its escaped spaces
/// included. The quotes that open it are part of it. A quote that closes a
/// string the whole command is in is not, nor is what ends a word in a
/// shell or a list (`;`, `)`, `&`, `|`, a backtick, `,`) at the word's end.
/// `;`, `)`, `&` and `|` right after a quoted argument end it, and `&&` and
/// `||` end any.
///
/// Known limits:
/// - One `;`, `&` or `|` inside an unquoted word is part of it, as it is in
///   a unit's `ExecStart=`, so in a script `--password x;ls` loses `;ls`.
/// - Punctuation that ends an unquoted password (`--password RIVER9,`)
///   stays: it cannot be told from the list or the sentence around it.
/// - A quote inside a word with a space or a separator right after it
///   (`MAPLE" RIVER"`, `MAPLE":RIVER"`) reads as the end of a string the
///   command is in, so ` RIVER"` stays.
/// - A line break escaped in a JSON string reads as part of the word, so
///   the next line's first word goes with it.
static WORD_ARGUMENT: LazyLock<String> = LazyLock::new(|| {
    // The argument opened by a quote, to the next of the same kind.
    let quoted = [
        r#"\\+"(?:[^"\\\r\n]|\\+[^"\\\r\n])+(?:\\+")?"#,
        r#""(?:[^"\\\r\n]|\\[^\r\n]?)+"?"#,
        r"'(?:[^'\r\n]|'')+'?",
    ]
    .join("|");
    // A quote inside a word, and what it opens if the line closes it.
    let inner = r#"(?:[^"'\\\r\n]|\\+[^"'\\\r\n])*"#;
    let quoted_part = format!(
        r#"(?:\\*["'])*(?:"{AFTER_QUOTE}{inner}"|\\+"{AFTER_QUOTE}{inner}\\+"|\\*'{AFTER_QUOTE}{inner}'|\\*["']{AFTER_QUOTE})"#
    );
    let part = format!(r#"(?:[^\s"'\\;)&|`,]|\\+(?:[ \t]|[^\s"'\\])|{quoted_part})"#);
    // What can be between two parts of an unquoted word: any run of
    // separators with no `&&` or `||` in it.
    let no_pair = r"&?(?:\|&)*\|?";
    let separators = format!("(?:{no_pair}[;)`,])*{no_pair}");
    format!("(?:{quoted})(?:[`,]*{part})*|(?:{separators}{part})+")
});

/// A name that ends in a credential key ([`credential_key`]).
static CREDENTIAL_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(r"(?i)", credential_key!(), "$"))
        .expect("the credential name pattern compiles")
});

/// Returns true if `name` is one the generic credential pattern treats as
/// a credential key when it comes before an `=`: `password`,
/// `rd.iscsi.password`, `db_password`, `api_key`.
pub(crate) fn is_credential_name(name: &str) -> bool {
    CREDENTIAL_NAME.is_match(name)
}

/// The index in [`PATTERNS`] of the generic credential pattern, whose
/// finding kind, remediation and token a credential found by name take.
pub(crate) static GENERIC_CREDENTIAL_PATTERN: LazyLock<usize> = LazyLock::new(|| {
    PATTERNS
        .iter()
        .position(|pat| pat.regex.as_str() == GENERIC_CREDENTIAL)
        .expect("PATTERNS holds the generic credential pattern")
});

/// A WireGuard key setting; see its entry in [`PATTERNS`].
static WIREGUARD_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:PrivateKey|PreSharedKey)[ \t]*=[ \t]*(?P<secret>[A-Za-z0-9+/]{43}=)")
        .expect("the WireGuard key pattern compiles")
});

/// All compiled patterns. `LazyLock` ensures they compile exactly once.
pub(crate) static PATTERNS: LazyLock<Vec<SecretPattern>> = LazyLock::new(|| {
    let sep = SCHEME_SEPARATOR.as_str();
    vec![
        // A plain systemd credential ([`is_plain_credential`]): the whole
        // file is the secret, and it has no comments, so a first `#` is
        // part of it. No match in the file is longer, so this one takes
        // every other pattern's, and the file has one finding. First, so it
        // keeps its name when the file is one vendor token or private key.
        SecretPattern {
            regex: Regex::new(r"(?s)\A(?P<secret>.+)\z").unwrap(),
            detection_method: DetectionMethod::PathBased,
            paths: Some(is_plain_credential),
            ..vendor_credential("systemd_credential", "")
        },
        // PEM private key blocks (full BEGIN...END matching with dotall).
        // Any label ending in PRIVATE KEY, as the machine-state class's
        // whole-file key rule reads it: `PRIVATE KEY` (PKCS#8),
        // `ENCRYPTED PRIVATE KEY`, `RSA`, `EC`, `DSA`, `OPENSSH`; and
        // OpenPGP secret key armor, `PGP PRIVATE KEY BLOCK` and PGP 2's
        // `PGP SECRET KEY BLOCK`, which that rule reads too. A certificate
        // is public and has no pattern: with a placeholder in it, whatever
        // trusts it stops working.
        SecretPattern {
            regex: Regex::new(
                r"(?s)-----BEGIN\s+(?:(?:[A-Z0-9]+ )*PRIVATE KEY|PGP (?:PRIVATE|SECRET) KEY BLOCK)-----.*?-----END\s+(?:(?:[A-Z0-9]+ )*PRIVATE KEY|PGP (?:PRIVATE|SECRET) KEY BLOCK)-----",
            )
            .unwrap(),
            finding_kind: FindingKind::PrivateKey,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: None,
            remediation: "Remove private key or exclude file from snapshot",
        },
        // Password hashes with a `$id$` prefix ([`Detection::Anywhere`])
        // anywhere in content. Shadow files are handled separately by
        // scan_shadow, but hashes appear in htpasswd, kickstart, ansible,
        // and other configs. The unprefixed hashes, BSDI's included, are
        // found by the hash patterns appended at the end.
        SecretPattern {
            regex: Regex::new(&PREFIXED_HASH).unwrap(),
            finding_kind: FindingKind::PasswordHash,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: None,
            remediation: "Remove password hash or use a secrets manager",
        },
        // Generic password/credential in key=value config.
        // The keys are [`credential_key`]'s: password=, passwd=, db_password=,
        // dbPassword=, smtp_pass=, passphrase=, secret=, api_key= (also
        // apikey= and api-key=, so an `x-api-key:` header), token=, authToken=
        // (npm's `_authToken=`), credential=, private_key=, access_key=, secret_key=, *_key= (compound
        // forms only, since bare "key=" is too broad for config files), and
        // SSSD's *_authtok= bind passwords (whose full value the SSSD
        // pattern below takes).
        // Uses (?:^|\b|_) instead of bare \b so compound forms like
        // iscsi_password= or db_password= are caught (underscore is a word
        // character, so \b alone misses mid-identifier boundaries).
        // Whitespace around the delimiter is `[ \t]*`, never `\s*`: `\s`
        // matches a newline, so after an empty value (`proxy_password =` in
        // the stock rhsm.conf) the match ran on into the next line and the
        // token replaced it. `\S+` then requires a value on the same line.
        // Only the value is the secret: the key, delimiter and spacing stay,
        // so `proxy_password = x` still parses as INI and
        // `Environment=API_TOKEN=x` is still a valid assignment.
        SecretPattern {
            regex: Regex::new(GENERIC_CREDENTIAL).unwrap(),
            finding_kind: FindingKind::Password,
            filter_nss_pam_tokens: true,
            spares_repo_id_headers: true,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: Some(is_assigned_credential),
            paths: None,
            remediation:
                "Use environment variables or a secrets manager instead of inline passwords",
        },
        // AWS access key ID. Prefixes from AWS's unique ID prefix table
        // (docs.aws.amazon.com/IAM/latest/UserGuide/reference_identifiers.html):
        // `AKIA` (access key), `ASIA` (temporary STS key), `ABIA` (STS
        // service bearer token) and `ACCA` (context-specific credential).
        // `A3T` and one more character is an older prefix no AWS page
        // lists; AWS says prefixes vary with when an id was created. The
        // 16 characters after the prefix are from observed ids: AWS
        // publishes no length. The boundary character before the
        // key is context, not secret: replacing it ate the `=` before the
        // key. The boundary after it is checked by `accept`, not matched:
        // matching it consumed the separator the next key's match starts
        // on, so of `AKIA...\nAKIA...` only the first was found.
        SecretPattern {
            regex: Regex::new(r"(?:^|[^A-Z0-9])(?P<secret>(?:AKIA|ASIA|ABIA|ACCA|A3T[0-9A-Z])[0-9A-Z]{16})").unwrap(),
            accept: Some(|content, caps| {
                caps.name(SECRET_GROUP).is_some_and(|key| {
                    !content.as_bytes().get(key.end()).is_some_and(|&b| is_aws_key_byte(b))
                })
            }),
            paths: None,
            finding_kind: FindingKind::AwsKey,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
                        remediation: "Rotate the AWS access key and use IAM roles",
        },
        // JDBC URL carrying a credential: an `@` (a user and password in
        // the authority) or a non-empty `password=` anywhere after the
        // scheme. The secret is everything after `scheme://` through the
        // last such marker on the line and on to the next whitespace, so the
        // authority, host, database and query string go together. Naming
        // only part of it left the rest to parsing a URL whose password can
        // hold `?`, `@` or nothing before the `:` (`jdbc:mysql://:pw@db`,
        // `jdbc:mysql://u:pa?ss@db`), and each part it got wrong shipped.
        // Only the scheme stays. No class here admits a line break, so a URL
        // with no credential cannot pair with an `@` on a later line; spaces
        // and tabs are allowed, as a host's malformed URL can hold them.
        SecretPattern {
            regex: Regex::new(&format!(r"jdbc:[a-z]+{sep}(?P<secret>[^\r\n]*(?:@|password=[^&\s])\S*)")).unwrap(),
            finding_kind: FindingKind::JdbcPassword,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: None,
            remediation: "Use connection pooling with externalized credentials",
        },
        // PostgreSQL connection URI with password. Only the password is
        // replaced; the scheme, user and `@host` stay. The password runs
        // to the last `@` of the authority, which ends at the first `/`,
        // `?`, `#` or whitespace, so a password holding an `@`
        // (`u:p@s3cret@db`) is replaced whole; stopping at the first `@`
        // shipped its tail. When the authority holds no `@`, the second
        // branch takes the first `@` on the line, as this pattern always
        // did. The user and that branch's password exclude CR and LF:
        // with `[^:]+` / `[^@]+` a password-less URI paired with a
        // `contact: ops@host` line below it. They exclude nothing else, so
        // a password with a space or tab in it (`postgres://u:two
        // words@db`) is still redacted, and so is one with a literal `/`,
        // at the cost of a password-less URI whose query holds an `@`: in
        // `postgres://host:5432/db?u=a@b` the port, path and query up to
        // the `@` are taken as the password. The two read the same.
        SecretPattern {
            regex: Regex::new(&format!(r"postgres(?:ql)?{sep}[^:\r\n]+:(?P<secret>[^/?#\s]+|[^@\r\n]+)@")).unwrap(),
            finding_kind: FindingKind::PostgresPassword,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: None,
            remediation: "Use .pgpass or environment variables for PostgreSQL credentials",
        },
        // MongoDB connection URI with password; one line, and to the
        // authority's last `@`, as Postgres.
        SecretPattern {
            regex: Regex::new(&format!(r"mongodb(?:\+srv)?{sep}[^:\r\n]+:(?P<secret>[^/?#\s]+|[^@\r\n]+)@")).unwrap(),
            finding_kind: FindingKind::MongodbPassword,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: None,
            remediation: "Use environment variables for MongoDB credentials",
        },
        // Redis connection URI with password; one line, and to the
        // authority's last `@`, as Postgres.
        SecretPattern {
            regex: Regex::new(&format!(r"redis{sep}:(?P<secret>[^/?#\s]+|[^@\r\n]+)@")).unwrap(),
            finding_kind: FindingKind::RedisPassword,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: None,
            remediation: "Use environment variables for Redis credentials",
        },
        // WireGuard private key (base64, 44 chars including trailing =)
        SecretPattern {
            regex: WIREGUARD_KEY.clone(),
            finding_kind: FindingKind::WireguardKey,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: None,
            remediation: "Regenerate WireGuard keys and use wg-quick with externalized key files",
        },
        // WiFi PSK in wpa_supplicant or NetworkManager config. A quoted
        // value (`psk="correct horse battery staple"`) is taken whole,
        // quotes included, as the quoted credential patterns below take
        // one: `\S+` stopped at the first space and shipped the rest.
        SecretPattern {
            regex: Regex::new(
                r#"(?i)(?:psk|wpa-psk|wifi\.psk)[ \t]*=[ \t]*(?P<secret>"(?:[^"\\\r\n]|\\[^\r\n]?)+"?\S*|'(?:[^'\r\n]|'')+'?\S*|\S+)"#,
            )
            .unwrap(),
            finding_kind: FindingKind::WifiPsk,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: None,
            remediation: "Use 802.1X or externalize WiFi credentials",
        },
        // A double-quoted value under a double-quoted credential key, as in
        // JSON's `"password": "x"`, which the generic pattern above does
        // not reach: a quote sits between its key and the `:`. The secret is
        // the whole value, quotes included, through the next whitespace
        // after its closing quote, so it never takes less than `\S+` would
        // from the opening quote, and more when the quoted text holds a
        // space. A backslash keeps the next character inside the quotes; an
        // unterminated value runs to the end of the line. Taking the quotes
        // breaks the JSON, which costs syntax, not a secret: where a value
        // ends is not read off its punctuation until redaction parses the
        // file's format. An empty `""` is left alone, as an empty value is
        // above. This pattern is last, so it changes no other pattern's index
        // or its tie order.
        SecretPattern {
            regex: Regex::new(concat!(
                r"(?i)",
                credential_key!(),
                r#""[ \t]*:[ \t]*(?P<secret>"(?:[^"\\\r\n]|\\[^\r\n]?)+"?\S*)"#
            ))
            .unwrap(),
            finding_kind: FindingKind::Password,
            filter_nss_pam_tokens: true,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: Some(is_no_other_value),
            paths: None,
            remediation:
                "Use environment variables or a secrets manager instead of inline passwords",
        },
        // A double- or single-quoted value under an unquoted credential key,
        // as in YAML's `password: "two words"` or a shell's
        // `DB_PASSWORD='x y'`. The generic pattern's `\S+` stops at the
        // first space inside the quotes and shipped the rest. Same keys and
        // delimiter as the generic pattern; the secret is the whole value,
        // quotes included, through the next whitespace after its closing
        // quote, so it never takes less than `\S+` from the opening quote
        // and overlapping secrets absorb one another. A backslash keeps the
        // next character inside double quotes, and `''` stays inside single
        // quotes, as YAML writes a quote there. An unterminated value runs
        // to the end of the line; an empty `""` or `''` is left alone, and
        // `""hunter2` is left to the generic pattern. Keeping the quotes in
        // the secret means a quoted `files` is not read as the NSS keyword.
        // This pattern is last, so it changes no other pattern's index or
        // its tie order.
        SecretPattern {
            regex: Regex::new(concat!(
                r"(?i)",
                credential_key!(),
                r#"[ \t]*[=:][ \t]*(?P<secret>"(?:[^"\\\r\n]|\\[^\r\n]?)+"?\S*|'(?:[^'\r\n]|'')+'?\S*)"#
            ))
            .unwrap(),
            finding_kind: FindingKind::Password,
            filter_nss_pam_tokens: true,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: Some(is_assigned_credential),
            paths: None,
            remediation:
                "Use environment variables or a secrets manager instead of inline passwords",
        },
        // SSSD credential settings (`ldap_default_authtok` and any other
        // `*_authtok`). SSSD's INI value is the rest of the line after
        // `=`, spaces, tabs and quotes included, so the secret runs to the
        // last non-blank character, where the generic pattern above stops
        // at the first blank. Anchored at the start of the line, so a
        // commented-out line is not matched, and the key must end in
        // `authtok`, so `ldap_default_authtok_type` is not. Any value is a
        // password here, so the NSS and PAM word filter does not apply.
        SecretPattern {
            regex: Regex::new(
                r"(?im)^[ \t]*[a-z0-9_]*authtok[ \t]*=[ \t]*(?P<secret>[^\r\n]*[^ \t\r\n])",
            )
            .unwrap(),
            finding_kind: FindingKind::Password,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: None,
            remediation: "Provision the SSSD bind password on the deployed host instead of carrying it",
        },
        // A credential key that opens its line in an INI-style file or a
        // crontab ([`value_runs_to_line_end`]): the value is the rest of the line,
        // as those files' readers read it, so `password=alpha bravo`
        // loses `bravo` too, where the generic pattern's `\S+` stopped at
        // the space. Only where the format says so: in a command, a shell
        // file or a kernel argument list, whitespace ends a value and
        // what follows is another field. Anchored at the start of the
        // line, as the SSSD pattern is, so a key inside another value
        // (`opts = password=x retries=3`) keeps what follows it. Last, so
        // it changes no other pattern's index or its tie order.
        SecretPattern {
            regex: Regex::new(concat!(
                r"(?im)^[ \t]*(?:[a-z0-9_.\-]*",
                credential_key!(),
                r"|(?:[a-z0-9_.\-]*[_.\-])?psk)[ \t]*[=:][ \t]*(?P<secret>[^\r\n]*[^ \t\r\n])"
            ))
            .unwrap(),
            finding_kind: FindingKind::Password,
            filter_nss_pam_tokens: true,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: Some(is_no_other_value),
            remediation:
                "Use environment variables or a secrets manager instead of inline passwords",
            paths: Some(value_runs_to_line_end),
        },
        // A GitHub token by its prefix, under any key or none: a flag
        // argument, a URL, a key the generic pattern does not know
        // (`github_pat = ghp_...`). Prefixes from GitHub's token formats
        // table (docs.github.com, "About authentication to GitHub"):
        // `ghp_`, `gho_`, `ghu_`, `ghr_` and `ghs_`, then `github_pat_`.
        // GitHub says not to assume a token length, so each takes the
        // whole run with a floor and no ceiling. The floor is 36, the
        // random-plus-checksum length of the original `gh?_` format.
        // `ghs_` takes GitHub's own pattern, `[A-Za-z0-9._-]{36,}`, which
        // covers the stateless `ghs_APPID_JWT` form (about 520 characters,
        // two dots) as well as the 40-character one. The others are
        // alphanumeric after the prefix; a fine-grained token's body holds
        // an `_` as well. The checksum in the last six characters is not
        // checked: a token-like fake costs a placeholder, a real token
        // missed ships, and the stateless form has no such checksum.
        // The boundary before the prefix is matched, as the AWS one is;
        // the one after is checked by `accept`, so two tokens one byte
        // apart are each found. It searches comment lines too
        // (`Reach::AnyHostText`): `# github_pat = ghp_...` is a live token.
        // Appended, so it changes no other pattern's index or its tie
        // order.
        SecretPattern {
            regex: Regex::new(
                r"(?:^|[^A-Za-z0-9_])(?P<secret>gh[pour]_[A-Za-z0-9]{36,}|ghs_[A-Za-z0-9._\-]{36,}|github_pat_[A-Za-z0-9_]{36,})",
            )
            .unwrap(),
            accept: Some(|content, caps| {
                caps.name(SECRET_GROUP).is_some_and(|token| {
                    !content
                        .as_bytes()
                        .get(token.end())
                        .is_some_and(|&b| is_token_word_byte(b))
                })
            }),
            paths: None,
            finding_kind: FindingKind::GenericCredential,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::AnyHostText {
                credential: "github_token",
            },
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            remediation: "Revoke the GitHub token and supply a new one on the deployed host from a secrets manager",
        },
        // An unprefixed password hash (DES, bigcrypt, BSDI) in the second
        // field of an account-file line, `name:HASH:...`, after a
        // lock-marker run or not ([`ACCOUNT_FIELD_HASH`]). These hashes
        // are ordinary-looking words and identifiers, so only a credential
        // context ([`Detection::CredentialContext`]) marks one. Appended, so it changes no
        // other pattern's index or its tie order.
        SecretPattern {
            regex: Regex::new(&ACCOUNT_FIELD_HASH).unwrap(),
            finding_kind: FindingKind::PasswordHash,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: Some(is_account_row_match),
            paths: None,
            remediation: "Remove password hash or use a secrets manager",
        },
        // The same field as the last field of its line, in a file named for
        // passwords ([`is_password_file`]): htpasswd's `name:HASH`. Elsewhere
        // `name:word` is too common a line to read as an account.
        SecretPattern {
            regex: Regex::new(&LAST_FIELD_HASH).unwrap(),
            finding_kind: FindingKind::PasswordHash,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: None,
            paths: Some(is_password_file),
            remediation: "Remove password hash or use a secrets manager",
        },
        // An unprefixed hash as the value of a key named for a password
        // hash ([`HASH_KEY_VALUE`]): `password_hash`, `hashed_password`.
        SecretPattern {
            regex: Regex::new(&HASH_KEY_VALUE).unwrap(),
            finding_kind: FindingKind::PasswordHash,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: Some(is_whole_key_value),
            paths: None,
            remediation: "Remove password hash or use a secrets manager",
        },
        // An unprefixed hash as kickstart's `rootpw --iscrypted` password
        // ([`KICKSTART_ROOTPW_HASH`]).
        SecretPattern {
            regex: Regex::new(&KICKSTART_ROOTPW_HASH).unwrap(),
            finding_kind: FindingKind::PasswordHash,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: Some(is_crypted_kickstart_password),
            paths: None,
            remediation: "Remove password hash or use a secrets manager",
        },
        // An unprefixed hash as kickstart's `user --iscrypted --password`
        // value ([`KICKSTART_USER_HASH`]).
        SecretPattern {
            regex: Regex::new(&KICKSTART_USER_HASH).unwrap(),
            finding_kind: FindingKind::PasswordHash,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: Some(is_crypted_kickstart_password),
            paths: None,
            remediation: "Remove password hash or use a secrets manager",
        },
        // A credential as the argument after a flag named for one:
        // `--password x`, `--api-key x`, `--registry-token x`, Go's
        // single-dash `-token x`, or `=` in place of the space.
        // [`is_flag_value`] leaves out what is no value.
        credential_flag(&format!(
            r"(?:^|[^A-Za-z0-9_\-]){}(?:[ \t]+|=)(?P<{SECRET_GROUP}>{})",
            *FLAG_NAME, *WORD_ARGUMENT
        )),
        // The two as neighbors in a list (`["--token", "x"]`), for each way
        // to quote the argument: `"`, `'`, and `\"` for a list inside a JSON
        // string. The quotes stay, so the list keeps its syntax.
        flag_in_list("\"", r#"[^"\\\r\n]|\\[^\r\n]"#),
        flag_in_list("'", r"[^'\\\r\n]|\\[^\r\n]|''"),
        flag_in_list(
            r#"\\+""#,
            &format!(r#"[^"\\\r\n]|\\+[^"\\\r\n]|\\+"{AFTER_QUOTE}"#),
        ),
        // The two as neighbors in a YAML block list, the flag on one line and
        // the argument on the next, double-quoted, single-quoted or plain.
        // None starts with a `-`: that is the next flag, and the search must
        // find it as the flag of its own pair.
        block_list_flag(&yaml_scalar("\"", r"\-")),
        block_list_flag(&yaml_scalar("'", r"\-")),
        block_list_flag(&yaml_scalar("", r"\-")),
        // GitLab tokens. Prefixes from GitLab's token prefix table
        // (docs.gitlab.com/security/tokens), every row but the session
        // cookie. The page gives no length. A classic body is 20
        // characters or more; a routable one is
        // `<payload>.<version>.<length><checksum>`
        // (handbook.gitlab.com, "Cells: Routable Tokens"), so `.` is in
        // the class. An instance's own prefix comes before `glpat-` with
        // a `-` between (`example-glpat-...`), which is a boundary here;
        // a personal access token prefix an administrator changed
        // outright is not recognizable.
        vendor_credential(
            "gitlab_token",
            r"gl(?:pat|oas|dt|rtr?|cbt|jsrt|ptt|ft|imt|agent|wt|soat|ffct|hcat)-[A-Za-z0-9_.\-]{20,}",
        ),
        // OpenShift OAuth tokens: `sha256~`, then the token as unpadded
        // URL-safe base64. OpenShift's API reference (OAuthAccessToken)
        // states the prefix and a 32-character minimum for a token's
        // object name; its oauth-server mints 256 random bits, 43
        // characters. An object name, the hash of a token, reads the same
        // and is replaced too. An image digest is `sha256:`, never `~`.
        vendor_credential("openshift_token", r"sha256~[A-Za-z0-9_\-]{32,}"),
        // Vault service, batch and recovery tokens: `hvs.`, `hvb.` and
        // `hvr.`, then "24 or more" characters
        // (developer.hashicorp.com/vault/docs/concepts/tokens). The page
        // does not state the alphabet; tokens are URL-safe base64, and one
        // from a namespace ends in `.` and the namespace's id. The `s.`,
        // `b.` and `r.` prefixes of Vault 1.9 and earlier are too common a
        // text to match.
        vendor_credential("vault_token", r"hv[sbr]\.[A-Za-z0-9_.\-]{24,}"),
        // Slack tokens: `xoxb-`, `xoxp-`, `xapp-`, `xwfp-`, a rotating
        // `xoxe.` before one (docs.slack.dev/authentication/tokens) and
        // the refresh token `xoxe-` (docs.slack.dev, "Using token
        // rotation"). Any `xox?-` is taken, as Slack has issued other
        // letters. The floor is the shortest body the page shows, three
        // short numbers and six characters. `%`, `+`, `/` and `=` are in the
        // class for the `xoxd-` session cookie, no page of Slack's gives
        // its format, and its `/` may be escaped, as JSON allows.
        vendor_credential(
            "slack_token",
            r"(?:xoxe\.)?(?:xox[a-z]|xapp|xwfp)-(?:[A-Za-z0-9%+/=_\-]|\\+/){18,}",
        ),
        // A Slack webhook URL, whose path is the credential: Slack says
        // the URL "contains a secret" (docs.slack.dev, "Sending messages
        // using incoming webhooks"). The page shows
        // `hooks.slack.com/services/T.../B.../...` and the same with no
        // `services/`, so any path of three parts or more is taken whole
        // and the host stays. GovSlack's domain is `slack-gov.com`. The
        // host may have a port, and a slash may be escaped, as JSON
        // allows, more than once in JSON inside a string.
        SecretPattern {
            regex: Regex::new(
                r"(?i)hooks\.slack(?:-gov)?\.com(?::[0-9]*)?\\*/(?P<secret>[a-z0-9_\-]+(?:\\*/[a-z0-9_\-]+){2,})",
            )
            .unwrap(),
            ..vendor_credential("slack_webhook", "")
        },
        // Artifactory API keys, `AKCp` and 69 alphanumeric characters, and
        // the reference tokens that replace them, `cmVmd` and 59
        // (docs.jfrog.com/user-management/docs/identity-tokens). JFrog's
        // access tokens are JWTs. Both prefixes are base64 text, so a run
        // that goes on in `_`, `+` or `=` is a longer value and not a key.
        // `/` is base64 too, but it is allowed after a key: it also ends a
        // key that is one part of a URL's path, and missing that key ships
        // it, while a false match on base64 costs a placeholder.
        SecretPattern {
            accept: Some(|content, caps| {
                caps.name(SECRET_GROUP).is_some_and(|key| {
                    !content
                        .as_bytes()
                        .get(key.end())
                        .is_some_and(|&b| matches!(b, b'_' | b'+' | b'='))
                })
            }),
            ..vendor_credential(
                "artifactory_key",
                r"(?:AKCp[A-Za-z0-9]{69,}|cmVmd[A-Za-z0-9]{59,})",
            )
        },
        // age identities (C2SP's age specification, c2sp.org/age): Bech32
        // of 32 bytes, 58 characters after `AGE-SECRET-KEY-1`, or after
        // `AGE-SECRET-KEY-PQ-1` for a post-quantum one, all upper case or
        // all lower case.
        vendor_credential(
            "age_secret_key",
            r"(?i:AGE-SECRET-KEY-(?:PQ-)?1[A-Z0-9]{58,})",
        ),
        // JSON Web Tokens: base64url parts joined by `.` (RFC 7519), three
        // when signed and five when encrypted (RFC 7516), whose key part
        // can be empty. [`names_an_algorithm`] reads the first part, which
        // is what keeps other dotted base64 out. Nothing is asked of the
        // second: claims can be indented, encrypted or compressed. `ey` is
        // `{` and a quote or a space, `ew` is `{` and a line break or a
        // tab. The parts are capped so that a long dotted run is not read
        // again from each of its dots. An unsigned token, whose last part
        // is empty, proves nothing and is left.
        SecretPattern {
            accept: Some(names_an_algorithm),
            ..vendor_credential(
                "jwt",
                r"e[wy][A-Za-z0-9_\-]{12,}(?:\.[A-Za-z0-9_\-]*){1,3}\.[A-Za-z0-9_\-]+",
            )
        },
        // The value of a `Bearer` or `Basic` header, the scheme and a
        // token68 value (RFC 6750 section 2.1, RFC 7617 section 2). After
        // `Authorization` and a delimiter or quote (`Authorization: Bearer
        // x`, nginx's and httpd's `Authorization "Bearer x"`) it is a
        // credential whatever it looks like. Without that, `Basic` is no
        // scheme, and [`is_header_value`] asks for more after `Bearer`,
        // since both are also words in prose. The first character is one the
        // RFC allows, so `Bearer $TOKEN` and `Bearer <token>` are left; the
        // rest runs to whitespace, a quote or a backslash. A backslash
        // before a `/` is part of the value, which JSON may escape so. A
        // quote may open the value too, as where a shell string is
        // stopped and started again (`"Authorization: Bearer "x`). Last,
        // so a token of a vendor's form in a header is named for the
        // vendor.
        SecretPattern {
            regex: Regex::new(
                r#"(?i)(?:(?P<header>authorization[ \t\\]*["':=][^a-z0-9_\r\n]{0,8})(?:bearer|basic)|(?:^|[^a-z0-9_])bearer)(?:\\?[ \t])+(?:\\*["'])?(?P<secret>(?:[a-z0-9\-._~+/]|\\+/)(?:[^\s"'\\]|\\+/)*)"#,
            )
            .unwrap(),
            accept: Some(is_header_value),
            ..vendor_credential("http_credential", "")
        },
        // A registry login: the `auth` of an `auths` entry in a containers
        // `auth.json` (containers-auth.json(5)) or Docker `config.json`,
        // base64 of `user:password`. The word is a setting in many other
        // files, so [`decodes_to_a_login`] asks that the value decode to
        // one. Read under any quoting and after `=` too, which covers
        // containerd's `auth = "..."` and npm's `_auth=...`. The quotes are
        // no part of the secret, so the file stays JSON. Only a quoted name
        // and value may have a line break between them, as JSON allows: a
        // bare `auth:` or `auth =` ends with its line.
        SecretPattern {
            regex: Regex::new(&format!(
                r#"(?i:(?:^|[^a-z0-9])auth(?:\\*["']?[ \t]*[:=][ \t]*\\*["']?|{JSON_COLON}))(?P<{SECRET_GROUP}>{BASE64_BYTE}{{4,}}={{0,2}})"#
            ))
            .unwrap(),
            accept: Some(decodes_to_a_login),
            ..vendor_credential(REGISTRY_LOGIN, "")
        },
        // The tokens Docker keeps beside or in place of `auth`
        // (docker/cli's `AuthConfig`). No other file has these names.
        SecretPattern {
            regex: Regex::new(&format!(
                r#"(?i)["'](?:identity|registry)token{JSON_COLON}(?P<{SECRET_GROUP}>(?:[^"'\\\r\n]|\\+[^"'\\\r\n])+)"#
            ))
            .unwrap(),
            ..vendor_credential(REGISTRY_LOGIN, "")
        },
        // A whole login file in base64, as a Kubernetes Secret holds one
        // under `.dockerconfigjson`. Like a JSON Web Token's, its first
        // byte is `{`.
        SecretPattern {
            accept: Some(decodes_to_a_login_file),
            ..vendor_credential(
                REGISTRY_LOGIN,
                &format!("e[wy]{BASE64_BYTE}{{18,}}={{0,2}}"),
            )
        },
        // A credential after a directive's name and whitespace. `bindpw`
        // (nslcd.conf, ldap.conf) takes the rest of its line.
        credential_directive("bindpw[ \\t]+", r"[^\r\n]*[^ \t\r\n]"),
        // `rootpw` (slapd.conf) and `requirepass` (redis.conf) take one
        // word. kickstart's `rootpw` has options, before it or after.
        credential_directive(
            r"(?:requirepass|rootpw(?:[ \t]+--[a-z\-]+)*)[ \t]+",
            WORD_VALUE,
        ),
        // An assignment quoted whole, as in `Environment="DB_PASSWORD=two
        // words"`. The generic pattern's `\S+` stops at the first space
        // there and shipped the rest. The secret ends before the closing
        // quote, or with the line if there is none. A one-word value still
        // loses that quote to the generic pattern.
        quoted_assignment("\"", r#"[^"\\\r\n]|\\[^\r\n]?"#),
        quoted_assignment("'", r"[^'\\\r\n]|\\[^\r\n]?|''"),
        // A YAML list entry that has its key and its value under `name:` and
        // `value:`, as in a container's environment.
        name_value_entry(&yaml_scalar("\"", "")),
        name_value_entry(&yaml_scalar("'", "")),
        name_value_entry(&yaml_scalar("", "")),
        name_value_entry(&format!("(?P<{SECRET_GROUP}>[|>][^\\s#]*)")),
        // A credential after the scheme it is for, both the value of one
        // key and with no quotes around the two: `QUEUE_AUTH: Basic x`. The
        // generic pattern takes the scheme alone.
        scheme_and_credential(is_scheme_and_credential, None),
        scheme_and_credential(
            is_environment_scheme_and_credential,
            Some(is_environment_file),
        ),
        // A credential in a list of mount options, in the files that hold
        // one ([`holds_mount_options`]): after a comma or a blank, or first
        // in its line or its `Options=`. The value ends at the next comma,
        // as mount.cifs reads it.
        SecretPattern {
            regex: Regex::new(&format!(
                r"(?m)(?:[, \t]|^(?:[ \t]*Options[ \t]*=[ \t]*)?)(?P<option>{}|credentials)=(?P<{SECRET_GROUP}>[^,\s]+)",
                MOUNT_PASSWORD_OPTIONS.join("|")
            ))
            .unwrap(),
            finding_kind: FindingKind::Password,
            filter_nss_pam_tokens: false,
            spares_repo_id_headers: false,
            reach: Reach::DataLines,
            detection_method: DetectionMethod::Pattern,
            confidence: Confidence::High,
            accept: Some(|_, caps| is_inline_mount_credential(&caps["option"], &caps[SECRET_GROUP])),
            paths: Some(holds_mount_options),
            remediation: "Keep the credential in a file that the credentials= mount option names",
        },
    ]
});

/// A pattern for a credential known by its vendor's published form, `form`,
/// under any key or none. The boundary before it is matched and is no part
/// of the secret, as in the GitHub pattern. Each form is a prefix and a
/// run with a length floor and no ceiling; a run whose class holds every
/// character a token may go on in needs no check after it, since it takes
/// them all.
///
/// The remediation is the wire key `provision`, never a sentence: the
/// snapshot carries keys, and `secrets-review.md` says how to supply the
/// value.
fn vendor_credential(credential: &'static str, form: &str) -> SecretPattern {
    SecretPattern {
        regex: Regex::new(&format!(r"(?:^|[^A-Za-z0-9_])(?P<{SECRET_GROUP}>{form})"))
            .expect("a vendor credential pattern compiles"),
        finding_kind: FindingKind::GenericCredential,
        filter_nss_pam_tokens: false,
        spares_repo_id_headers: false,
        reach: Reach::AnyHostText { credential },
        detection_method: DetectionMethod::Pattern,
        confidence: Confidence::High,
        accept: None,
        paths: None,
        remediation: "provision",
    }
}

/// A pattern for a credential that a line gives after a directive's name
/// and whitespace. `directive` is all that comes before `value`.
fn credential_directive(directive: &str, value: &str) -> SecretPattern {
    SecretPattern {
        regex: Regex::new(&format!(
            r"(?im)^[ \t]*{directive}(?P<{SECRET_GROUP}>{value})"
        ))
        .expect("a credential directive pattern compiles"),
        finding_kind: FindingKind::Password,
        filter_nss_pam_tokens: false,
        spares_repo_id_headers: false,
        reach: Reach::DataLines,
        detection_method: DetectionMethod::Pattern,
        confidence: Confidence::High,
        accept: Some(is_directive_value),
        paths: None,
        remediation: "Use environment variables or a secrets manager instead of inline passwords",
    }
}

/// A pattern for the value of a credential assignment that is quoted whole
/// with `quote`, its value made of `character`s.
fn quoted_assignment(quote: &str, character: &str) -> SecretPattern {
    SecretPattern {
        regex: Regex::new(&format!(
            "(?i){quote}[a-z0-9_]*{}=(?P<{SECRET_GROUP}>(?:{character})+)",
            credential_key!()
        ))
        .expect("a quoted assignment pattern compiles"),
        accept: Some(is_quoted_assignment),
        ..credential_directive("", "")
    }
}

/// The words before a quoted assignment that say it is one: shell commands
/// and the options of `declare` and podman.
const ASSIGNMENT_OPENERS: &[&str] = &["export", "declare", "-x", "env", "-e", "--env"];

/// Whether a quoted text that starts with a credential assignment is that
/// assignment alone and not a command (`sh -c "DB_PASSWORD=x agent --run"`),
/// where what follows the first word is no password. It is after a unit's
/// `Environment=`, after one of [`ASSIGNMENT_OPENERS`] with nothing but
/// other assignments between, and as a list item, unless the item before is
/// a shell's `-c`.
fn is_quoted_assignment(content: &str, caps: &Captures<'_>) -> bool {
    let Some(whole) = caps.get(0) else {
        return false;
    };
    let line = joined_line_before(content, whole.start());
    let opens = |word: &str| {
        let name = word.rsplit(['/', '=']).next().unwrap_or(word);
        ASSIGNMENT_OPENERS.contains(&name)
    };
    let sets_environment = if line.trim() == "-" {
        !follows_a_command_flag(content, whole.start())
    } else if let Some((key, items)) = line.split_once('=')
        && key.trim().ends_with("Environment")
    {
        items.is_empty() || items.ends_with(char::is_whitespace)
    } else if let Some(option) = line.strip_suffix('=') {
        option.ends_with("--env")
    } else {
        line.ends_with(char::is_whitespace)
            && line
                .split_whitespace()
                .rev()
                .find(|word| opens(word) || !word.contains('='))
                .is_some_and(opens)
    };
    sets_environment && is_no_other_value(content, caps)
}

/// Whether the item before the one at `item` in a YAML block list is the
/// flag that makes a shell run the next (`-c`, `-lc`).
fn follows_a_command_flag(content: &str, item: usize) -> bool {
    let before = content[..item].trim_end_matches([' ', '\t', '-']);
    let item = before.trim_end().trim_end_matches(['"', '\'']);
    let flag = item.rsplit([' ', '\t', '\n', '"', '\'']).next();
    flag.is_some_and(|flag| flag.starts_with('-') && flag.ends_with('c'))
}

/// Whether the word after a credential directive is a credential. An empty
/// string is none: redis writes `requirepass ""` for no password. Nor is
/// `= x`, an assignment the key patterns read. After kickstart's `rootpw`,
/// neither is an option, a comment, nor anything on a line with
/// `--iscrypted`, which holds a hash the hash patterns replace or a word
/// such as `locked`.
fn is_directive_value(content: &str, caps: &Captures<'_>) -> bool {
    let (Some(whole), Some(value)) = (caps.get(0), caps.name(SECRET_GROUP)) else {
        return false;
    };
    let word = value.as_str().trim_matches(['"', '\'']);
    if word.is_empty() || value.as_str().starts_with(['=', ':']) {
        return false;
    }
    let directive = content[whole.start()..value.start()].trim_start();
    if !directive.to_ascii_lowercase().starts_with("rootpw") {
        return true;
    }
    let line = &content[whole.start()..];
    let line = line.split('\n').next().unwrap_or(line);
    let end = kickstart_line(line).comment_start.unwrap_or(line.len());
    let is_crypted = kickstart_line(&line[..end])
        .args
        .iter()
        .any(|arg| arg == "--iscrypted");
    !is_crypted
        && !word.starts_with("--")
        && !(directive.contains("--") && word.starts_with('#'))
        && !WHOLE_PREFIXED_HASH.is_match(word)
}

/// A pattern for a credential that is a flag's argument. `form` has the
/// flag in it ([`FLAG_NAME`]).
fn credential_flag(form: &str) -> SecretPattern {
    SecretPattern {
        regex: Regex::new(&format!("(?i){form}")).expect("a credential flag pattern compiles"),
        finding_kind: FindingKind::Password,
        filter_nss_pam_tokens: false,
        spares_repo_id_headers: false,
        reach: Reach::DataLines,
        detection_method: DetectionMethod::Pattern,
        confidence: Confidence::High,
        accept: Some(is_flag_value),
        paths: None,
        remediation: "Use environment variables or a secrets manager instead of inline passwords",
    }
}

/// A pattern for a flag and its argument as neighbors in a list of quoted
/// words, on one line or on two, the argument opened by `quote` and made of
/// `character`s, which start with a `[^` class. An argument that starts with
/// a `-` is the next flag, and the search must find it as the flag of its
/// own pair.
///
/// Known limits: an argument after a comment stays, and one in a list inside
/// a JSON string that has its line breaks written as `\n`.
fn flag_in_list(quote: &str, character: &str) -> SecretPattern {
    let first = character.replacen("[^", r"[^\-", 1);
    let form = format!(
        r#"["']{}\\*["'][ \t\r\n]*,[ \t\r\n]*{quote}(?P<{SECRET_GROUP}>(?:{first})(?:{character})*)"#,
        *FLAG_NAME
    );
    SecretPattern {
        accept: Some(is_next_string_value),
        ..credential_flag(&form)
    }
}

/// Whether the string after a flag's in a list is its value
/// ([`is_flag_value`]). A flag on a comment line has none on a later line.
fn is_next_string_value(content: &str, caps: &Captures<'_>) -> bool {
    let is_commented_out = caps.get(0).is_some_and(|pair| {
        // Read back only where the pair has two lines, so once a line.
        pair.as_str().contains('\n')
            && content[..pair.start()]
                .rsplit('\n')
                .next()
                .is_some_and(|line| line.trim_start().starts_with('#'))
    });
    !is_commented_out && is_flag_value(content, caps)
}

/// A YAML scalar in `quote`, or a plain one when that is empty, that starts
/// with none of the characters in `barred`. The quotes are not in the
/// secret, and one that goes on to the next line is taken to the end of its
/// first. YAML ends a plain one at ` #` or the end of its line, and starts
/// none with a `*`, an alias, or with a `|` or `>`, whose text is on the
/// lines after.
fn yaml_scalar(quote: &str, barred: &str) -> String {
    match quote {
        "\"" => format!(
            r#""(?P<{SECRET_GROUP}>(?:[^"\\\r\n{barred}]|\\[^\r\n])(?:[^"\\\r\n]|\\[^\r\n])*)"#
        ),
        "'" => format!(r"'(?P<{SECRET_GROUP}>(?:[^'\r\n{barred}]|'')(?:[^'\r\n]|'')*)"),
        _ => format!(r#"(?P<{SECRET_GROUP}>[^\s"'*|>#{barred}]\S*(?:[ \t]+[^\s#]\S*)*)"#),
    }
}

/// Names of the capture groups holding the indentation of a flag's item in
/// a YAML block list and of the item after it.
const FLAG_INDENT_GROUP: &str = "flag_indent";
const VALUE_INDENT_GROUP: &str = "value_indent";

/// A pattern for a flag that is an item of a YAML block list and its
/// argument in the item on the next line, written as `argument`.
///
/// Known limits: an argument after a blank or a comment line stays, and so
/// does a block scalar (`|`), whose text is on lines of its own.
fn block_list_flag(argument: &str) -> SecretPattern {
    let form = format!(
        r#"(?m)^(?P<{FLAG_INDENT_GROUP}>[ \t]*)-[ \t]+["']?{}["']?(?:[ \t]+#[^\r\n]*)?[ \t]*\r?\n(?P<{VALUE_INDENT_GROUP}>[ \t]*)-[ \t]+{argument}"#,
        *FLAG_NAME
    );
    SecretPattern {
        accept: Some(is_next_item_value),
        ..credential_flag(&form)
    }
}

/// Whether the item after a flag's in a block list is in the same list, so
/// at the same indentation, and a value ([`is_flag_value`]). YAML's single
/// quotes are not the shell's: Kubernetes expands `'$(TOKEN)'` and compose
/// `'${TOKEN}'`.
fn is_next_item_value(content: &str, caps: &Captures<'_>) -> bool {
    let text = |group: &str| caps.name(group).map(|found| found.as_str());
    text(FLAG_INDENT_GROUP) == text(VALUE_INDENT_GROUP)
        && !text(SECRET_GROUP)
            .is_some_and(|value| value.starts_with("$(") || value.starts_with("${"))
        && is_flag_value(content, caps)
}

/// Names of the capture groups holding what is before `name:` and `value:`
/// in a YAML list entry, and the text of its `name:`.
const ENTRY_OPENING_GROUP: &str = "entry_opening";
const ENTRY_INDENT_GROUP: &str = "entry_indent";
const ENTRY_NAME_GROUP: &str = "entry_name";

/// A reference to one variable of a container, as Kubernetes writes it.
static POD_VARIABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\$\([A-Za-z_][A-Za-z0-9_.\-]*\)$").expect("the pod variable pattern compiles")
});

/// A pattern for a list entry whose `name:` is a credential key and whose
/// next line is its `value:`, written as `value`.
///
/// A value that is `$(NAME)` and nothing else stays: Kubernetes puts another
/// variable of the container there.
///
/// Known limits: `value:` before `name:`, another line between them, an
/// entry on one line (`{name: X, value: y}`) stay.
fn name_value_entry(value: &str) -> SecretPattern {
    let key = concat!(
        r"(?:[a-z0-9_.\-]*",
        credential_key!(),
        r"|(?:[a-z0-9_.\-]*[_.\-])?psk)"
    );
    let form = format!(
        r#"(?im)^(?P<{ENTRY_OPENING_GROUP}>[ \t]*-[ \t]+)name:[ \t]+["']?(?P<{ENTRY_NAME_GROUP}>{key})["']?(?:[ \t]+#[^\r\n]*)?[ \t]*\r?\n(?P<{ENTRY_INDENT_GROUP}>[ \t]*)value:[ \t]+{value}"#
    );
    SecretPattern {
        regex: Regex::new(&form).expect("a name and value pattern compiles"),
        accept: Some(|content, caps| {
            let column = |group: &str| caps.name(group).map(|before| before.len());
            // `''` is an empty value.
            let is_empty = |value: Match<'_>| value.as_str().trim_matches('\'').is_empty();
            let is_variable = |value: Match<'_>| POD_VARIABLE.is_match(value.as_str());
            column(ENTRY_OPENING_GROUP) == column(ENTRY_INDENT_GROUP)
                && !caps.name(SECRET_GROUP).is_some_and(is_empty)
                && !caps.name(SECRET_GROUP).is_some_and(is_variable)
                && is_no_other_value(content, caps)
        }),
        ..credential_directive("", "")
    }
}

/// The schemes of an HTTP `Authorization` header that [`AUTH_METHODS`] has
/// not.
const HTTP_SCHEMES: &[&str] = &["bearer", "token", "apikey", "negotiate"];

/// Name of the capture group holding the credential after its scheme. The
/// secret is the two, so that the value has one placeholder.
const SCHEME_CREDENTIAL_GROUP: &str = "scheme_credential";

/// A pattern for an unquoted value that is a scheme, which is one of
/// [`AUTH_METHODS`] or [`HTTP_SCHEMES`], and the credential for it.
///
/// Known limits: of a credential of more than one word, only the first goes,
/// and one that starts with a `$` stays.
fn scheme_and_credential(
    accept: fn(&str, &Captures<'_>) -> bool,
    paths: Option<fn(&str) -> bool>,
) -> SecretPattern {
    let schemes = [AUTH_METHODS, HTTP_SCHEMES].concat().join("|");
    let form = format!(
        r"(?i){}[ \t]*[=:][ \t]*(?P<{SECRET_GROUP}>(?:{schemes})\\*[ \t]+(?P<{SCHEME_CREDENTIAL_GROUP}>{}))",
        credential_key!(),
        *WORD_ARGUMENT
    );
    SecretPattern {
        regex: Regex::new(&form).expect("a scheme and credential pattern compiles"),
        filter_nss_pam_tokens: true,
        accept: Some(accept),
        paths,
        ..credential_directive("", "")
    }
}

/// An assignment of a variable. Base64 can end in `=`, so a value must
/// follow.
static NEXT_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^["']?[A-Za-z_][A-Za-z0-9_]*=[^=]"#).expect("the assignment pattern compiles")
});

/// Where the key starts of a [`scheme_and_credential`] match, and whether
/// the line says that the value goes on after the scheme: a `:` is before
/// it, or the space after it is escaped. `None` when what follows the scheme
/// is a comment, a variable or other text that is no credential, or when the
/// scheme is an NSS word (`passwd: ldap files`) under a name other than an
/// [`AUTH_SUFFIX`] one.
fn key_of_a_scheme(content: &str, caps: &Captures<'_>) -> Option<(usize, bool)> {
    let value = caps.name(SECRET_GROUP)?;
    let credential = caps.name(SCHEME_CREDENTIAL_GROUP)?;
    let before = content[..value.start()].trim_end_matches([' ', '\t']);
    let key = before.trim_end_matches([' ', '\t', '=', ':']);
    let start = key
        .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .len();
    let text = credential.as_str();
    let is_other_text = text
        .trim_start_matches(['\\', '"', '\''])
        .starts_with(['$', '`', '#'])
        || stands_for_a_value(&key[start..], text)
        || closes_a_string(content, start, credential.start());
    let scheme = content[value.start()..credential.start()].trim_end_matches([' ', '\t']);
    let is_nss_word = !key.ends_with(AUTH_SUFFIX) && is_false_positive_value(scheme);
    let goes_on = before.ends_with(':') || scheme.ends_with('\\');
    (!is_other_text && !is_nss_word && is_no_other_value(content, caps)).then_some((start, goes_on))
}

/// Whether the word after a scheme is a credential in any file. It is where
/// the value goes on ([`key_of_a_scheme`]). Else a space can end the value,
/// and the next word is another assignment or a command. So there it is one
/// only in a unit's `Environment=`, and where it ends an item of a YAML
/// block list that the assignment opens, unless the item before is a shell's
/// `-c`.
fn is_scheme_and_credential(content: &str, caps: &Captures<'_>) -> bool {
    let (Some((key, goes_on)), Some(credential)) = (
        key_of_a_scheme(content, caps),
        caps.name(SCHEME_CREDENTIAL_GROUP),
    ) else {
        return false;
    };
    if goes_on {
        return true;
    }
    if NEXT_ASSIGNMENT.is_match(credential.as_str()) {
        return false;
    }
    let line = joined_line_before(content, key);
    if let Some((setting, items)) = line.split_once('=')
        && setting.trim().ends_with("Environment")
    {
        return items.is_empty() || items.ends_with(char::is_whitespace);
    }
    let after = content[credential.end()..].lines().next().unwrap_or("");
    let after = after.trim_start();
    line.trim() == "-"
        && (after.is_empty() || after.starts_with('#'))
        && !follows_a_command_flag(content, key)
}

/// Whether the word after a scheme is a credential in an environment file
/// ([`is_environment_file`]): there the assignment opens its line, and no
/// shell runs the next word.
fn is_environment_scheme_and_credential(content: &str, caps: &Captures<'_>) -> bool {
    key_of_a_scheme(content, caps).is_some_and(|(key, _)| {
        matches!(joined_line_before(content, key).trim(), "" | "export")
            && !content.starts_with("#!")
            && !NEXT_ASSIGNMENT.is_match(&caps[SCHEME_CREDENTIAL_GROUP])
    })
}

/// The file that PAM reads variables from, and the directories of those that
/// units and scripts read.
const ENVIRONMENT_FILE: &str = "etc/environment";
const ENVIRONMENT_DIRS: &[&str] = &["etc/sysconfig/", "etc/default/"];

/// Whether the file at `path`, with or without its leading `/`, or the one it
/// is rpm's copy of, is an environment file by its name or its directory.
fn is_environment_file(path: &str) -> bool {
    let path = rpm_backup_base(path).unwrap_or(path);
    let path = path.strip_prefix('/').unwrap_or(path);
    let name = path.rsplit('/').next().unwrap_or(path);
    name.ends_with(".env")
        || name.starts_with(".env.")
        || path == ENVIRONMENT_FILE
        || ENVIRONMENT_DIRS.iter().any(|dir| path.starts_with(dir))
}

/// Whether the argument after a credential flag is a value written in
/// place. The next flag (`--token --verbose`), an expansion the shell or
/// systemd makes there (`--token "$TOKEN"`, `--token $(cat f)`), which
/// names where the value is, an empty string and a line continuation's
/// `\` are not: a placeholder over one breaks a command that held no
/// credential. Only a bare word is the next flag: a quoted one is a value
/// whatever it starts with, and base64url credentials can start with `-`.
/// In a list every word is quoted, and its quotes are not in the match, so
/// there a `-` does start a flag.
/// A `$` or backtick right after a backslash is a character of the value,
/// not an expansion. That also masks a reference deferred to an inner
/// shell (`\"\$TOKEN\"`), which is accepted: a missed credential ships,
/// while a false match costs a placeholder.
///
/// Nor is what follows a quote that closed the string the flag ends
/// ([`closes_a_string`]), or a string before a `:`, which is the next
/// member's name and no list item. Nor is what follows a flag that takes no
/// credential ([`takes_no_credential`]), text that stands for a value
/// ([`stands_for_a_value`]), the name of a podman secret
/// ([`is_podman_secret`]) or a hash that a hash pattern replaces ([`is_left_to_a_hash_pattern`]).
fn is_flag_value(content: &str, caps: &Captures<'_>) -> bool {
    match (caps.name(FLAG_GROUP), caps.name(SECRET_GROUP)) {
        (Some(flag), Some(value)) => is_argument_of(content, flag.range(), value.range()),
        _ => false,
    }
}

/// [`is_flag_value`] for the argument at `value` after the flag at `flag`.
fn is_argument_of(content: &str, flag: Range<usize>, value: Range<usize>) -> bool {
    let name = &content[flag.clone()];
    let text = &content[value.clone()];
    let before = &content[..value.start];
    // The shell expands nothing in single quotes.
    let unquoted = text.trim_start_matches(['\\', '"']);
    let opening = &text[..text.len() - unquoted.len()];
    let expands =
        unquoted.starts_with(['$', '`']) && !opening.ends_with('\\') && !before.ends_with('\'');
    // The quote before a list's item is not in the match.
    let listed = before.ends_with(['"', '\'']);
    let names_a_member = listed
        && content[value.end..]
            .trim_start_matches(['\\', '"', '\''])
            .trim_start()
            .starts_with(':');
    let is_blank = text.trim_matches(['\\', '"', '\'']).trim().is_empty();
    !expands
        && (listed || !(is_blank || closes_a_string(content, flag.start, value.start)))
        && !names_a_member
        && !text.starts_with('-')
        && !takes_no_credential(content, flag.clone(), text)
        && !stands_for_a_value(name, text)
        && !(name == SECRET_FLAG && is_podman_secret(content, flag.start, text))
        && !is_left_to_a_hash_pattern(content, value)
}

/// Whether the argument at `argument`, after the flag at `flag`, is a quote
/// that closes the string the flag is in (`"agent --password " + pw`), so
/// the flag has no argument there: that kind of quote, at that level of
/// escaping, is open at the flag, and what follows it starts no word.
///
/// Known limits:
/// - A quote without its pair earlier on the line reads as an open one, so
///   a quoted password after it that starts with a space or one of the
///   characters below stays. An apostrophe between two letters (`don't`)
///   is not counted, unless a Python string prefix is the whole word before
///   it (`f'agent`).
/// - With more than [`COMMAND_MAX`] bytes of the line before the flag, the
///   quote reads as one that opens an argument.
/// - A password in the next string (`"--password " + "RIVER9"`) stays.
fn closes_a_string(content: &str, flag: usize, argument: usize) -> bool {
    const AFTER_CLOSING: &str = " \t\r\n,:;)]}+.%&|";
    let text = &content[argument..];
    let bare = text.trim_start_matches('\\');
    let escapes = text.len() - bare.len();
    let mut chars = bare.chars();
    let Some(quote @ ('"' | '\'')) = chars.next() else {
        return false;
    };
    if chars.next().is_some_and(|c| !AFTER_CLOSING.contains(c)) {
        return false;
    }
    let from = content.ceil_char_boundary(flag.saturating_sub(COMMAND_MAX));
    let before = &content[from..flag];
    let line = match before.rfind('\n') {
        Some(newline) => &before[newline + 1..],
        None if from == 0 => before,
        None => return false,
    };
    let quotes = line.match_indices(quote).filter(|(at, _)| {
        let (head, tail) = (&line[..*at], &line[at + 1..]);
        let is_apostrophe = quote == '\''
            && head.ends_with(char::is_alphabetic)
            && tail.starts_with(char::is_alphabetic)
            && !ends_with_a_string_prefix(head);
        !is_apostrophe && head.len() - head.trim_end_matches('\\').len() == escapes
    });
    quotes.count() % 2 == 1
}

/// The letters Python takes before a string's opening quote, in either case.
const PYTHON_STRING_PREFIXES: &[&str] = &["f", "r", "b", "u", "rb", "br", "fr", "rf"];

/// Whether the last word of `head` is a Python string prefix, so a quote
/// after it opens a string. The prefix is the whole word: the `r` of
/// `user's` is none.
fn ends_with_a_string_prefix(head: &str) -> bool {
    let word = head
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()
        .unwrap_or(head);
    PYTHON_STRING_PREFIXES
        .iter()
        .any(|prefix| word.eq_ignore_ascii_case(prefix))
}

/// The flag that names a stored secret in a podman command, and takes the
/// secret itself in most others.
const SECRET_FLAG: &str = "--secret";

/// The options podman and buildah read in a `--secret` argument
/// (podman-run(1), podman-build(1)).
const PODMAN_SECRET_OPTIONS: &[&str] = &[
    "id", "src", "source", "env", "type", "target", "uid", "gid", "mode",
];

/// The programs that read `--secret` as podman does.
const PODMAN_PROGRAMS: &[&str] = &["podman", "docker", "buildah"];

/// The quadlet key whose value is options for podman.
const QUADLET_PODMAN_ARGS: &str = "PodmanArgs=";

/// How far back from a flag its command or line is read, so a long line of
/// flags is read in bounded time.
pub(crate) const COMMAND_MAX: usize = 4096;

/// Whether `value`, the argument of a [`SECRET_FLAG`] at `flag` in
/// `content`, names a secret podman holds or reads, and so is no
/// credential: it has podman's options in it (`id=token,src=/run/token`,
/// `db,type=env`), or it is a bare name in a podman command or a quadlet's
/// `PodmanArgs=`.
///
/// A podman command is one with the program's name as a word before the
/// flag. Known limit: podman's options are not told from the arguments of
/// the program in the container, so that program's own secret ships from
/// `podman run IMAGE --secret x`, and from `podman exec` alike.
fn is_podman_secret(content: &str, flag: usize, value: &str) -> bool {
    let is_option = |part: &str| {
        part.split_once('=')
            .is_some_and(|(key, _)| PODMAN_SECRET_OPTIONS.contains(&key))
    };
    let value = value.trim_matches(['\\', '"', '\'']);
    if let Some((name, options)) = value.split_once(',') {
        return (!name.contains('=') || is_option(name)) && options.split(',').all(is_option);
    }
    let line = joined_line_before(content, flag);
    // A `;`, `&` or `|` ends a command, in quotes too: too short a command
    // costs a placeholder.
    let command = line.rsplit([';', '&', '|']).next().unwrap_or(line);
    is_option(value)
        || line.trim_start().starts_with(QUADLET_PODMAN_ARGS)
        || command
            .split(|c: char| c.is_whitespace() || "\\\"'`(".contains(c))
            .filter(|word| !word.starts_with('-'))
            .filter_map(|word| word.rsplit(['/', '=']).next())
            .any(|name| PODMAN_PROGRAMS.contains(&name))
}

/// The text before `at` on its line and the lines that `\` joins to it, no
/// more than [`COMMAND_MAX`] bytes.
pub(crate) fn joined_line_before(content: &str, at: usize) -> &str {
    let from = content.ceil_char_boundary(at.saturating_sub(COMMAND_MAX));
    let text = &content[from..at];
    let start = text
        .match_indices('\n')
        .rev()
        .find(|(newline, _)| {
            let line = &text[..*newline];
            !line.strip_suffix('\r').unwrap_or(line).ends_with('\\')
        })
        .map_or(0, |(newline, _)| newline + 1);
    &text[start..]
}

/// Whether a `key=value` match is not podman's `--secret=name`, which the
/// flag pattern leaves with a space ([`is_podman_secret`]).
fn is_no_podman_secret_flag(content: &str, caps: &Captures<'_>) -> bool {
    let (Some(whole), Some(value)) = (caps.get(0), caps.name(SECRET_GROUP)) else {
        return true;
    };
    let key_and_equals = &content[..value.start()];
    let Some(before) = key_and_equals
        .strip_suffix('=')
        .and_then(|text| text.strip_suffix(SECRET_FLAG))
    else {
        return true;
    };
    before.len() + 2 != whole.start()
        || before.ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        || !is_podman_secret(content, before.len(), value.as_str())
}

/// Whether a `key=value` match is a credential, and this pattern's to
/// replace: no secret podman holds ([`is_no_podman_secret_flag`]), no
/// argument the flag pattern replaces ([`is_left_to_the_flag_pattern`]) and
/// no other value ([`is_no_other_value`]).
fn is_assigned_credential(content: &str, caps: &Captures<'_>) -> bool {
    is_no_podman_secret_flag(content, caps)
        && !is_left_to_the_flag_pattern(content, caps)
        && is_no_other_value(content, caps)
}

/// A flag named for a credential and nothing else.
static WHOLE_FLAG_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("(?i)^{}$", *FLAG_NAME)).expect("the whole flag pattern compiles")
});

/// [`WORD_ARGUMENT`] at the start of a text.
static LEADING_ARGUMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("(?i)^(?:{})", *WORD_ARGUMENT)).expect("the argument pattern compiles")
});

/// Whether a `key=value` match is a flag's (`--password=x`) whose argument
/// the flag pattern replaces. That pattern finds the argument's end, where
/// `\S+` takes the quote that closes the string the command is in. What the
/// flag pattern leaves as written (`--password=$PW`) is still a value here,
/// but for a `--passphrase=`, which is all the flag pattern's.
fn is_left_to_the_flag_pattern(content: &str, caps: &Captures<'_>) -> bool {
    let Some(value) = caps.name(SECRET_GROUP) else {
        return false;
    };
    let Some(before) = content[..value.start()].strip_suffix('=') else {
        return false;
    };
    let name = before
        .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .len();
    let flag = &before[name..];
    if !WHOLE_FLAG_NAME.is_match(flag) {
        return false;
    }
    flag.to_ascii_lowercase().ends_with("passphrase")
        || LEADING_ARGUMENT
            .find(&content[value.start()..])
            .is_some_and(|argument| {
                let argument = value.start()..value.start() + argument.end();
                is_argument_of(content, name..before.len(), argument)
            })
}

/// The key that the stock `openssl.cnf` gives a prompt, and the prompt.
const OPENSSL_CHALLENGE: (&str, &str) = ("challengePassword", "A challenge password");

/// A switch in dracut's scripts (`ask_passphrase=1`), not a passphrase.
const ASK_PASSPHRASE: &str = "ask_passphrase";

/// The length of a WireGuard key in base64, its padding included.
const WIREGUARD_KEY_LEN: usize = 44;

/// The camelCase names in Helm charts and Kubernetes manifests that hold
/// the name of a Secret, or of a key in one, and end in a credential word.
/// `clientSecret`, `pullSecret` and `secretKey` are not here: they hold the
/// credential itself as often.
const SECRET_NAME_KEYS: &[&str] = &[
    "existingSecret",
    "existingSecretKey",
    "imagePullSecret",
    "certificatesSecret",
    "tlsSecret",
    "envFromSecret",
];

/// The value of a switch, quoted or not, and what a list, a string or a
/// comment puts after it. A quoted one ends at its quote and a bare one at a
/// separator, so the next member of an object or a list may follow.
static SWITCH_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^(?:(?:"(?:true|false)"|'(?:true|false)')(?:[,;)\]}].*)?|(?:true|false)[,;)\]}"']*(?:[,;].*)?)(?:[ \t]+[#;].*)?$"#,
    )
    .expect("the switch value pattern compiles")
});

/// Whether the value under a credential key is neither another pattern's
/// (a WireGuard key, which keeps its own name, and the comment after it)
/// nor text known to be no credential: a `:` alone, which is markup
/// (`with-custom-passwd::`), the quote that closes a prompt
/// ([`closes_a_prompt`]), [`OPENSSL_CHALLENGE`], the value of
/// [`ASK_PASSPHRASE`], a setting under a name that ends in [`AUTH_SUFFIX`]
/// (`SMTP_AUTH=login`), or under a camelCase name a switch's
/// (`usePassword: true`) or a Secret's name ([`SECRET_NAME_KEYS`]). It reads
/// no further than the key, the match and the prompt, so a line of many keys
/// is not read again for each.
fn is_no_other_value(content: &str, caps: &Captures<'_>) -> bool {
    let (Some(whole), Some(value)) = (caps.get(0), caps.name(SECRET_GROUP)) else {
        return false;
    };
    let is_wireguard_key = value
        .as_str()
        .split_at_checked(WIREGUARD_KEY_LEN)
        .is_some_and(|(key, rest)| {
            let rest = rest.trim_start_matches([' ', '\t']);
            (rest.is_empty() || rest.starts_with('#'))
                && WIREGUARD_KEY
                    .captures(whole.as_str())
                    .is_some_and(|found| &found[SECRET_GROUP] == key)
        });
    let before = content[..value.start()].trim_end_matches([' ', '\t', '=', ':', '"']);
    let name = before
        .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_')
        .len();
    let name = caps
        .name(ENTRY_NAME_GROUP)
        .map_or(&before[name..], |entry| entry.as_str());
    let (challenge, prompt) = OPENSSL_CHALLENGE;
    let is_prompt = name == challenge
        && content[value.start()..]
            .strip_prefix(prompt)
            .is_some_and(|rest| {
                let rest = rest.trim_start_matches([' ', '\t']);
                rest.is_empty() || rest.starts_with(['\r', '\n'])
            });
    let is_setting = caps.name(CAMEL_CASE_GROUP).is_some()
        && (SECRET_NAME_KEYS.contains(&name) || SWITCH_VALUE.is_match(value.as_str()))
        || name.ends_with(AUTH_SUFFIX) && {
            // Some patterns leave the quotes around the value, or around
            // the assignment, out of it: then all of it is the value.
            let in_quotes = whole.as_str().starts_with(['"', '\''])
                || content[..value.start()].ends_with(['"', '\'']);
            if in_quotes {
                names_auth_setting(value.as_str())
            } else {
                is_auth_setting(value.as_str())
            }
        };
    let is_markup = value.as_str() == ":" || closes_a_prompt(content, whole.start(), value.start());
    !is_wireguard_key && !is_prompt && !is_setting && !is_markup && name != ASK_PASSPHRASE
}

/// Whether the value at `value`, under the key at `key`, is the quote that
/// closes a prompt the key ends (`read -sp "Password: " PW`,
/// `$(systemd-ask-password "Password:")`): that quote is open at the key
/// ([`closes_a_string`]), and after it comes the end of the line or of the
/// command, or the names that `read -p` fills. Any other word there may be
/// a password (`"password=" hunter2`).
fn closes_a_prompt(content: &str, key: usize, value: usize) -> bool {
    const ENDS_A_COMMAND: &[char] = &['\r', '\n', ')', ';', '&', '|', '>'];
    // A quote that closes the key itself opens the value after it.
    if content[key..value].contains(['"', '\'']) || !closes_a_string(content, key, value) {
        return false;
    }
    let after = content[value..]
        .trim_start_matches('\\')
        .trim_start_matches(['"', '\''])
        .trim_start_matches([' ', '\t']);
    let command = joined_line_before(content, key);
    let has = |test: fn(&str) -> bool| command.split_whitespace().any(test);
    after.is_empty()
        || after.starts_with(ENDS_A_COMMAND)
        || (has(|word| word == "read") && has(|word| word.starts_with('-') && word.ends_with('p')))
}

/// The quadlet types with a `Secret=` key (podman-systemd.unit(5)).
const SECRET_QUADLET_SUFFIXES: &[&str] = &[".container", ".build"];

/// The end of every directory podman reads quadlets from.
const QUADLET_DIR: &str = "containers/systemd/";

/// Whether the match `whole` in the file at `path` is the `Secret=` key of
/// a quadlet or its drop-in. It takes the name of a secret podman holds,
/// never the secret. A line that `\` joins to the one before is part of
/// that key's value.
pub(crate) fn is_quadlet_secret_name(content: &str, whole: Range<usize>, path: &str) -> bool {
    let is_key = content[whole.clone()]
        .strip_prefix("Secret")
        .is_some_and(|rest| rest.trim_start().starts_with('='));
    if !is_key {
        return false;
    }
    let Some((_, unit)) = path.split_once(QUADLET_DIR) else {
        return false;
    };
    let unit = match unit.rsplit_once(".d/") {
        Some((unit, drop_in)) if drop_in.ends_with(".conf") => unit,
        _ => unit,
    };
    SECRET_QUADLET_SUFFIXES.iter().any(|s| unit.ends_with(s))
        && joined_line_before(content, whole.start).trim().is_empty()
}

/// Flags that end in a credential word and take something else:
/// cryptsetup's `--test-passphrase` and `--verify-passphrase`, which are
/// switches, and the gpg commands that take a key's id.
const OTHER_FLAGS: &[&str] = &[
    "--test-passphrase",
    "--verify-passphrase",
    "--delete-secret-key",
    "--export-secret-key",
    "--list-secret-key",
];

/// The words that open a switch turning a credential off
/// (`systemctl --no-ask-password`, `createuser --no-password`,
/// `mysql --skip-password`).
const OFF_PREFIXES: &[&str] = &["--no-", "--without-", "--skip-"];

/// PAM's control words (pam.conf(5)); a control can be a `[...]` list too.
const PAM_CONTROLS: &[&str] = &[
    "required",
    "requisite",
    "sufficient",
    "optional",
    "include",
    "substack",
];

/// Whether the word `flag` covers in `content` is no flag that takes a
/// credential: one of [`OTHER_FLAGS`], one that starts with an
/// [`OFF_PREFIXES`] word, or no flag at all but the default of a shell
/// variable (`${prompt:-Password for x}`) or the type of a PAM rule whose
/// module may be missing (`-password optional pam_x.so`).
fn takes_no_credential(content: &str, flag: Range<usize>, value: &str) -> bool {
    let name = &content[flag.clone()];
    let before = &content[..flag.start];
    let opens_line = || {
        let before = before.trim_end_matches([' ', '\t']);
        before.is_empty() || before.ends_with('\n')
    };
    let is_shell_default = before.ends_with(':') && !name.starts_with("--");
    is_shell_default
        || OTHER_FLAGS.contains(&name)
        || OFF_PREFIXES.iter().any(|off| name.starts_with(off))
        || (name == "-password"
            && opens_line()
            && (value.starts_with('[') || PAM_CONTROLS.contains(&value)))
}

/// Words that follow an option's name in a sentence (`the --password
/// option`, `--password is required`), as a script's messages have them.
const PROSE_WORDS: &[&str] = &[
    "and", "are", "as", "can", "does", "for", "if", "in", "is", "may", "must", "of", "on",
    "option", "or", "to", "was", "when", "will", "with",
];

/// Whether `value`, a bare word or a list item after `flag`, stands for a
/// value or is other text: punctuation alone, which is shell syntax or a
/// mask (`--password ***`); a template's or a usage text's slot (`{{ pw }}`,
/// `{pw}`, `<password>`), whose braces or angles hold a plain name (known
/// limit: a password that is a plain name in them ships, where
/// `{Cedar9!Oak}` does not); the flag's own name in
/// upper case, as usage text spells its argument (`--db-password
/// PASSWORD`); or one of [`PROSE_WORDS`].
fn stands_for_a_value(flag: &str, value: &str) -> bool {
    let word = value.trim_end_matches([']', ')', ',', '.', ';', ':', '"', '\'']);
    let is_own_name = || {
        let word = word.replace('_', "-");
        let name = flag.to_ascii_uppercase().replace('_', "-");
        word == "PASS"
            || name
                .strip_suffix(&word)
                .is_some_and(|rest| rest.ends_with('-'))
    };
    let is_slot = |open: char, close: char| {
        word.strip_prefix(open)
            .and_then(|word| word.strip_suffix(close))
            .is_some_and(|name| {
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            })
    };
    value.bytes().all(|b| b"|&;<>()#:=*".contains(&b))
        || value.starts_with("{{")
        || is_slot('<', '>')
        || is_slot('{', '}')
        || is_own_name()
        || PROSE_WORDS.contains(&word)
}

/// A password hash with a `$id$` prefix and nothing else.
static WHOLE_PREFIXED_HASH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("^{}$", *PREFIXED_HASH)).expect("the whole hash pattern compiles")
});

/// The kickstart `user` pattern ([`KICKSTART_USER_HASH`]), compiled.
static KICKSTART_USER_HASH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&KICKSTART_USER_HASH).expect("the kickstart user pattern compiles")
});

/// Whether the flag argument at `value` is a password hash that is its own
/// pattern's to judge, so the finding names a hash and the quotes around it
/// stay: one with a `$id$` prefix, or the one that the kickstart `user`
/// pattern finds on a line with `--iscrypted`, which it replaces or, in a
/// comment, leaves.
fn is_left_to_a_hash_pattern(content: &str, value: Range<usize>) -> bool {
    let unquoted = content[value.clone()].trim_start_matches(['"', '\'']);
    // Kickstart's hash ends at a quote or a comment.
    let hash = unquoted.split(['"', '\'', '#']).next().unwrap_or(unquoted);
    if !is_password_hash(hash) {
        return false;
    }
    if hash.starts_with('$') {
        return hash.len() == unquoted.trim_end_matches(['"', '\'']).len()
            && WHOLE_PREFIXED_HASH.is_match(hash);
    }
    let start = content[..value.start].rfind('\n').map_or(0, |at| at + 1);
    let line = &content[start..];
    let line = line.split('\n').next().unwrap_or(line);
    KICKSTART_USER_HASH_RE.captures(line).is_some_and(|caps| {
        caps.name(SECRET_GROUP)
            .is_some_and(|secret| value.contains(&(start + secret.start())))
            && kickstart_line(line)
                .args
                .iter()
                .any(|arg| arg == "--iscrypted")
    })
}

/// The name a registry login's findings and placeholders carry.
const REGISTRY_LOGIN: &str = "registry_login";

/// What is between a member's name and its string value in JSON, the quotes
/// around it included. In JSON inside a JSON string a line break or tab is
/// escaped.
const JSON_COLON: &str = r#"\\*["'](?:\s|\\+[nrt])*:(?:\s|\\+[nrt])*\\*["']"#;

/// One character of a base64 value in either alphabet, a `/` escaped or
/// not, as JSON allows.
const BASE64_BYTE: &str = r"(?:[A-Za-z0-9+/_\-]|\\+/)";

/// What the [`BASE64_BYTE`] run `text` decodes to, its padding and escapes
/// aside. A last character that no encoder leaves over is dropped, so a
/// damaged value is still read.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut digits: String = text
        .chars()
        .filter(|c| !matches!(c, '\\' | '='))
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    if digits.len() % 4 == 1 {
        digits.pop();
    }
    URL_SAFE_NO_PAD.decode(digits).ok()
}

/// Whether an `auth` value is a login: base64 of `user:password`, the user
/// name text without control characters. A word that is no base64 decodes to
/// bytes that are not. The user name can be empty; then nothing but the
/// password tells a login from a word such as `OpenID`, so that must be such
/// text too, and not empty.
fn decodes_to_a_login(_content: &str, caps: &Captures<'_>) -> bool {
    let is_text = |bytes: &[u8]| {
        std::str::from_utf8(bytes).is_ok_and(|text| !text.contains(char::is_control))
    };
    let login = caps
        .name(SECRET_GROUP)
        .and_then(|value| decode_base64(value.as_str()));
    login.is_some_and(|login| match login.iter().position(|&b| b == b':') {
        Some(0) => login.len() > 1 && is_text(&login[1..]),
        Some(colon) => is_text(&login[..colon]),
        None => false,
    })
}

/// Whether a base64 value is a registry login file: it decodes to text with
/// an `auths` member, or an `auth` one as the older `.dockercfg` has.
fn decodes_to_a_login_file(_content: &str, caps: &Captures<'_>) -> bool {
    caps.name(SECRET_GROUP)
        .and_then(|value| decode_base64(value.as_str()))
        .is_some_and(|file| {
            [&b"\"auths\""[..], b"\"auth\""]
                .iter()
                .any(|member| file.windows(member.len()).any(|w| w == *member))
        })
}

/// Whether the first part of a JSON Web Token's form is the token's
/// header: base64url of a JSON object with an `alg` member, which RFC 7515
/// and RFC 7516 require. The pattern's `e[wy]` already says that it opens
/// with `{`; JSON allows whitespace and other members before `alg`, so
/// this decodes the part rather than ask for a longer prefix. A trailing
/// group too short to decode is dropped, not a reason to pass over the
/// token.
fn names_an_algorithm(_content: &str, caps: &Captures<'_>) -> bool {
    const ALG_MEMBER: &[u8] = b"\"alg\"";
    /// Base64 characters that decode on their own.
    const BASE64_GROUP: usize = 4;
    let Some(token) = caps.name(SECRET_GROUP) else {
        return false;
    };
    let header = token.as_str().split('.').next().unwrap_or_default();
    let whole_groups = header.len() - header.len() % BASE64_GROUP;
    URL_SAFE_NO_PAD
        .decode(&header[..whole_groups])
        .is_ok_and(|json| json.windows(ALG_MEMBER.len()).any(|w| w == ALG_MEMBER))
}

/// The shortest run after the word `Bearer`, with no `Authorization`
/// before it, that reads as a token.
const LONE_BEARER_MIN: usize = 20;

/// Whether what follows `Bearer` or `Basic` is a credential: anything in an
/// `Authorization` header, else, after `Bearer`, a run of
/// [`LONE_BEARER_MIN`] characters or more with a digit in it, which prose
/// after the word is not.
fn is_header_value(_content: &str, caps: &Captures<'_>) -> bool {
    caps.name("header").is_some()
        || caps.name(SECRET_GROUP).is_some_and(|token| {
            token.len() >= LONE_BEARER_MIN && token.as_str().bytes().any(|b| b.is_ascii_digit())
        })
}

/// Every `$id$` hash format, matched anywhere.
static PREFIXED_HASH: LazyLock<String> = LazyLock::new(|| hash_alternation(&[Detection::Anywhere]));

/// The bytes a key name in [`HASH_KEY_VALUE`] is made of.
macro_rules! key_name_byte {
    () => {
        r"[A-Za-z0-9_.\-]"
    };
}

/// Name of the capture group holding the quote, if any, that opens a
/// [`HASH_KEY_VALUE`] value.
const OPEN_QUOTE_GROUP: &str = "open";

/// Name of the capture group holding what ends a [`HASH_KEY_VALUE`]
/// hash: a quote, whitespace, a [`BARE_VALUE_DELIMITER`], or nothing at
/// the end of a line.
const VALUE_END_GROUP: &str = "end";

/// The characters that end a bare value in the syntaxes a hash key is
/// written in, besides whitespace: shell's `;` (`password_hash=HASH;`),
/// and the `,`, `}` and `]` of a YAML or JSON flow collection
/// (`{password_hash: HASH, enabled: true}`). A character that goes on a
/// token, such as `(`, `-`, `/` or `.`, is not one.
const BARE_VALUE_DELIMITER: &str = r"[;,}\]]";

/// An unprefixed hash as the value of a key whose name holds `password`
/// or `passwd` and `hash` or `crypt`, in either order and any case
/// (`password_hash`, `hashed_password`, `PasswdCrypt`), after `=`, `:` or
/// whitespace, the key and the value each quoted or not. The hash must be
/// the whole value ([`is_whole_key_value`]), so
/// `password_hash_file = "/etc/pwhashes-current"` is no hash, while
/// `password_hash=HASH;` is. Only the key spells a credential here; the
/// hash's own classes stay case-sensitive, as its last character's must.
static HASH_KEY_VALUE: LazyLock<String> = LazyLock::new(|| {
    let byte = key_name_byte!();
    let pass = "(?i:password|passwd)";
    let hash = "(?i:hash|crypt)";
    format!(
        r#"(?m)(?:^|[^A-Za-z0-9_.\-])["']?{byte}*(?:{pass}{byte}*{hash}|{hash}{byte}*{pass}){byte}*["']?(?:[ \t]*[=:][ \t]*|[ \t]+)(?P<{OPEN_QUOTE_GROUP}>["']?)(?P<{SECRET_GROUP}>{})(?P<{VALUE_END_GROUP}>["']|[ \t\r]|{BARE_VALUE_DELIMITER}|$)"#,
        hash_alternation(&[Detection::CredentialContext])
    )
});

/// Whether a [`HASH_KEY_VALUE`] hash is the key's whole value: a quoted
/// value's closing quote, the one that opened it, follows the hash; a
/// bare value runs to whitespace, the end of its line, or a delimiter
/// that ends a value in its syntax ([`BARE_VALUE_DELIMITER`]).
fn is_whole_key_value(_content: &str, caps: &Captures<'_>) -> bool {
    let (Some(open), Some(end)) = (caps.name(OPEN_QUOTE_GROUP), caps.name(VALUE_END_GROUP)) else {
        return false;
    };
    match open.as_str() {
        "" => !matches!(end.as_str(), "\"" | "'"),
        quote => end.as_str() == quote,
    }
}

/// kickstart's `rootpw` line with a whitespace-separated argument, quoted
/// or not, that is an unprefixed hash: the password, wherever it stands
/// among the options, a `#` comment right after it or not. The first such
/// argument is taken, so a hash-like word in a comment after the password
/// cannot take its place. Read only before the comment and with
/// `--iscrypted` on the line ([`is_crypted_kickstart_password`]);
/// otherwise the password is plain text.
static KICKSTART_ROOTPW_HASH: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"(?m)^[ \t]*rootpw[ \t](?:[^\r\n]*?[ \t])??["']?(?P<{SECRET_GROUP}>{})["']?(?:[ \t\r#]|$)"#,
        hash_alternation(&[Detection::CredentialContext])
    )
});

/// kickstart's `user` line whose `--password=` or `--password` argument
/// is an unprefixed hash, the option and the hash each quoted or not, a
/// `#` comment right after it or not. Read only before the comment and
/// with `--iscrypted` on the line ([`is_crypted_kickstart_password`]).
static KICKSTART_USER_HASH: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"(?m)^[ \t]*user[ \t][^\r\n]*?--password["']?(?:=|[ \t]+)["']?(?P<{SECRET_GROUP}>{})["']?(?:[ \t\r#]|$)"#,
        hash_alternation(&[Detection::CredentialContext])
    )
});

/// Whether a kickstart match is the crypted password of the line it
/// starts on, read as kickstart reads the line ([`kickstart_line`]). Its
/// hash ends before the line's comment, which kickstart drops before it
/// reads the options, so the password always comes before it and a
/// hash-like word in it (`# _loadUserPreferences`) is none. And the line
/// has the `--iscrypted` option, so `'--iscrypted'` counts: its password
/// is a hash.
fn is_crypted_kickstart_password(content: &str, caps: &Captures<'_>) -> bool {
    let (Some(whole), Some(secret)) = (caps.get(0), caps.name(SECRET_GROUP)) else {
        return false;
    };
    let line = &content[whole.start()..];
    let line = kickstart_line(line.split('\n').next().unwrap_or(line));
    line.comment_start
        .is_none_or(|comment| secret.end() - whole.start() <= comment)
        && line.args.iter().any(|arg| arg == "--iscrypted")
}

/// One kickstart line as [`kickstart_line`] reads it.
struct KickstartLine {
    /// The line's arguments, the words of its comment included.
    args: Vec<String>,
    /// The byte offset of the line's first unquoted, unescaped `#`, where
    /// its comment starts, if it has one.
    comment_start: Option<usize>,
}

/// The arguments of one kickstart line as pykickstart splits them, with
/// Python's `shlex` in POSIX mode: space, tab and carriage return separate
/// them; `'...'` is literal; in `"..."` a backslash escapes only `"` and
/// itself; elsewhere a backslash escapes any character; and quoted and
/// bare parts next to each other are one argument (`--"iscrypted"`). An
/// unclosed quote runs to the end of the line, where `shlex` would fail,
/// so a malformed line still has its options read. An unquoted,
/// unescaped `#` starts a comment, as `shlex` with `comments=True` reads
/// one at the start of an argument or inside it, so it ends the argument
/// before it (`'--iscrypted'#note` is `--iscrypted`). Unlike `shlex`, the
/// words after it are still read, so an `--iscrypted` in a comment counts:
/// masking a plain-text password costs nothing. Where the comment starts
/// is kept too.
fn kickstart_line(line: &str) -> KickstartLine {
    let mut args = Vec::new();
    let mut comment_start = None;
    let mut arg: Option<String> = None;
    let mut chars = line.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '#' => {
                comment_start.get_or_insert(at);
                args.extend(arg.take());
            }
            ' ' | '\t' | '\r' => args.extend(arg.take()),
            '\'' => {
                let arg = arg.get_or_insert_with(String::new);
                arg.extend(chars.by_ref().map(|(_, q)| q).take_while(|&q| q != '\''));
            }
            '"' => {
                let arg = arg.get_or_insert_with(String::new);
                while let Some((_, q)) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' => match chars.next().map(|(_, e)| e) {
                            Some(e @ ('"' | '\\')) => arg.push(e),
                            Some(e) => arg.extend(['\\', e]),
                            None => arg.push('\\'),
                        },
                        q => arg.push(q),
                    }
                }
            }
            '\\' => arg
                .get_or_insert_with(String::new)
                .extend(chars.next().map(|(_, e)| e)),
            c => arg.get_or_insert_with(String::new).push(c),
        }
    }
    args.extend(arg);
    KickstartLine {
        args,
        comment_start,
    }
}

/// A lock-marker run: `!` locks a password field and `*` disables it, and
/// `usermod -L` adds a `!` before whatever is there, so any run of them
/// can stand before a hash. The run is kept.
const LOCK_MARKER_RUN: &str = r"[!*]*";

/// Name of the capture group holding an account line's name.
const NAME_GROUP: &str = "name";

/// An unprefixed hash as the second field of an account-file line that
/// has a third: `/etc/shadow-`, `/etc/gshadow`, a pre-shadow `/etc/passwd`.
/// The name takes the bytes an account name may have, and a machine
/// account's trailing `$`; [`is_account_row_match`] holds it to
/// [`is_account_file_name`] and keeps URLs out.
static ACCOUNT_FIELD_HASH: LazyLock<String> = LazyLock::new(|| {
    format!(
        r"(?m)^(?P<{NAME_GROUP}>[A-Za-z0-9._-]+\$?):{LOCK_MARKER_RUN}(?P<{SECRET_GROUP}>{}):",
        hash_alternation(&[Detection::CredentialContext])
    )
});

/// Whether `name` is one an account file can hold, under shadow-utils'
/// rules (`chkname.c`): [`AccountName`]'s, or, with a machine account's
/// trailing `$`, any name of its bytes not starting `-`. The `$` is no
/// digit, so `123$` is not all digits, and `.$` is not `.`.
fn is_account_file_name(name: &str) -> bool {
    match name.strip_suffix('$') {
        Some(base) => !base.is_empty() && !base.starts_with('-'),
        None => AccountName::parse(name).is_ok(),
    }
}

/// The bytes the third field of an account row can hold when its password
/// field starts `//`: shadow's and passwd's numbers, gshadow's names, a
/// machine account's trailing `$` included.
fn is_account_field_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b',' | b'$')
}

/// Whether an [`ACCOUNT_FIELD_HASH`] match is an account row: its name is
/// one [`is_account_file_name`] accepts, and a password field starting
/// `//`, as a URL's authority does after `scheme:`, goes on as an account
/// row does, with a third field of digits or names and a fourth after it.
/// So `https://example.org:8443/` is a URL, while
/// `alice://Xy7GAadnWe.:19000:` is a hash whose salt is `//`.
fn is_account_row_match(content: &str, caps: &Captures<'_>) -> bool {
    let (Some(name), Some(hash), Some(whole)) =
        (caps.name(NAME_GROUP), caps.name(SECRET_GROUP), caps.get(0))
    else {
        return false;
    };
    if !is_account_file_name(name.as_str()) {
        return false;
    }
    if !hash.as_str().starts_with("//") {
        return true;
    }
    let rest = &content[whole.end()..];
    let rest = rest.split('\n').next().unwrap_or(rest);
    rest.split_once(':')
        .is_some_and(|(third, _)| third.bytes().all(is_account_field_byte))
}

/// The whitespace Apache trims from both ends of an htpasswd line
/// (`apr_isspace` in `ap_cfg_getline`), but the line break: space, tab,
/// vertical tab, form feed and carriage return.
const HTPASSWD_TRIMMED: &str = r"[ \t\x0B\x0C\r]";

/// An unprefixed hash as the second and last field of its line, read only
/// in a password file ([`is_password_file`]). The name is what Apache's
/// htpasswd reader takes, the line up to its first `:` once the
/// whitespace around the line is trimmed ([`HTPASSWD_TRIMMED`]), spaces
/// inside it included, not starting a `#` comment. The trimmed whitespace
/// is allowed and kept, and no part of the match crosses a line break.
static LAST_FIELD_HASH: LazyLock<String> = LazyLock::new(|| {
    format!(
        r"(?m)^{HTPASSWD_TRIMMED}*[^:\s#][^:\r\n]*:{LOCK_MARKER_RUN}(?P<{SECRET_GROUP}>{}){HTPASSWD_TRIMMED}*$",
        hash_alternation(&[Detection::CredentialContext])
    )
});

/// Whether the file at `path` is named for passwords (`.htpasswd`,
/// `htpasswd.users`, squid's `passwd`), so a `name:HASH` line in it is an
/// account even with no third field.
pub(crate) fn is_password_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.to_ascii_lowercase().contains("passwd")
}

/// A password field split into its lock-marker run ([`LOCK_MARKER_RUN`],
/// empty when there is none) and what follows it.
pub(crate) fn split_lock_marker(field: &str) -> (&str, &str) {
    let end = field.find(|c| c != '!' && c != '*').unwrap_or(field.len());
    field.split_at(end)
}

/// Where the password hash is in an account row, `name:FIELD:...` with a
/// third field, as `/etc/shadow`, `/etc/passwd`, `/etc/group` and
/// `/etc/gshadow` lay one out: the password field without its lock-marker
/// run, when what is left is a hash ([`is_password_hash`]). The run is
/// outside the range, so replacing the range keeps a locked account
/// locked.
pub(crate) fn account_row_hash(row: &str) -> Option<Range<usize>> {
    let mut fields = row.splitn(3, ':');
    let name = fields.next()?;
    let field = fields.next()?;
    fields.next()?;
    let (marker, hash) = split_lock_marker(field);
    let start = name.len() + 1 + marker.len();
    is_password_hash(hash).then_some(start..start + hash.len())
}

/// Returns true if `b` can continue a GitHub token's identifier, so a
/// token-shaped run followed by it is part of a longer name, not a token.
fn is_token_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// File name endings of INI-style formats, whose readers take a value to
/// the end of its line: INI and its dialects (`.cnf`, `.cfg`, `.conf`,
/// `.repo`, NetworkManager keyfiles), Java properties and `.env` files.
const LINE_VALUE_SUFFIXES: &[&str] = &[
    ".ini",
    ".cnf",
    ".cfg",
    ".conf",
    ".repo",
    ".properties",
    ".nmconnection",
    ".env",
];

/// Files of the NSS format, each line of which names a database and lists
/// its sources. `user-nsswitch.conf` is the
/// copy that authselect 1.2 (RHEL 9) keeps in `/etc/authselect` for the
/// admin to edit.
const NSS_FILE_NAMES: &[&str] = &["nsswitch.conf", "user-nsswitch.conf"];
/// The key of the user database in an NSS file.
const NSS_PASSWD_KEY: &str = "passwd:";

/// Whether the match `whole` in the file at `path`, or in rpm's copy of
/// one, is the [`NSS_PASSWD_KEY`] that opens a line of an NSS file, its
/// indentation in the match or not. Sources follow it, never a credential,
/// and no list of them is complete: a vendor module has any name, and an
/// authselect template has `{if ...}` there.
pub(crate) fn is_nss_passwd_key(content: &str, whole: Range<usize>, path: &str) -> bool {
    let path = rpm_backup_base(path).unwrap_or(path);
    NSS_FILE_NAMES.contains(&path.rsplit('/').next().unwrap_or(path))
        && content[whole.clone()]
            .trim_start()
            .starts_with(NSS_PASSWD_KEY)
        && content[..whole.start]
            .rsplit('\n')
            .next()
            .is_some_and(|before| before.trim().is_empty())
}

/// The main sudoers file, and the directory of its drop-ins.
pub(crate) const SUDOERS_PATH: &str = "/etc/sudoers";
const SUDOERS_DIR: &str = "/etc/sudoers.d/";
/// sudo's tag for a rule that asks for a password (sudoers(5)), and its
/// setting that says the password is root's.
const SUDO_PASSWD_TAG: &str = "PASSWD";
const SUDO_ROOTPW: &str = "rootpw";

/// Whether `path`, a host path with its leading `/`, is a sudoers file.
pub(crate) fn is_sudoers_file(path: &str) -> bool {
    path == SUDOERS_PATH || path.starts_with(SUDOERS_DIR)
}

/// Whether the match `whole` in the sudoers file at `path`, or in rpm's
/// copy of one, is sudo's own word and no credential key: the
/// [`SUDO_PASSWD_TAG`] of a rule, which a command follows, or
/// [`SUDO_ROOTPW`] at the start of a joined line, which takes no value.
/// `PASSWD=`, `DB_PASSWD:` and a lower-case `passwd:` are no tag.
pub(crate) fn is_sudoers_word(content: &str, whole: Range<usize>, path: &str) -> bool {
    let path = rpm_backup_base(path).unwrap_or(path);
    if !is_sudoers_file(path) {
        return false;
    }
    let blanks = [' ', '\t'];
    let text = content[whole.clone()].trim_start();
    if let Some(rest) = text.strip_prefix(SUDO_PASSWD_TAG) {
        let opens_a_word = content[..whole.start]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '=' | ')' | ',' | ':'));
        return opens_a_word && rest.trim_start_matches(blanks).starts_with(':');
    }
    text.strip_prefix(SUDO_ROOTPW).is_some_and(|rest| {
        rest.starts_with(blanks) && !rest.trim_start_matches(blanks).starts_with(['=', ':'])
    })
}

/// The system crontab.
const SYSTEM_CRONTAB: &str = "/etc/crontab";
/// The directories whose files cron reads as crontabs: the system's, and
/// the personal ones, each named for its user.
const CRONTAB_DIRS: &[&str] = &["/etc/cron.d/", "/var/spool/cron/"];

/// Whether cron reads the file at `path`, a host path with its leading
/// `/`, as a crontab. Cron takes a variable's value to the end of its line.
/// A job line opens with its schedule, so no key opens it.
pub(crate) fn is_crontab(path: &str) -> bool {
    path == SYSTEM_CRONTAB || CRONTAB_DIRS.iter().any(|dir| path.starts_with(dir))
}

/// The mount options whose value is a password: mount.cifs(8)'s
/// `password=` and `password2=`, and the short form the kernel's cifs
/// client takes for each. Whole names only: `pass` is too short a word to
/// look for in other text.
const MOUNT_PASSWORD_OPTIONS: &[&str] = &["password", "pass", "password2", "pass2"];

/// Whether `value` of the mount option `name` is a credential itself. After
/// `credentials=`, an absolute path names the file that holds it, and
/// anything else is the credential, written where the path belongs.
pub(crate) fn is_inline_mount_credential(name: &str, value: &str) -> bool {
    !value.is_empty()
        && (MOUNT_PASSWORD_OPTIONS.contains(&name)
            || (name == "credentials" && !value.starts_with('/')))
}

/// Whether the file at `path` holds mount options as text: a `.mount` unit,
/// a drop-in of one, or a copy of `/etc/fstab` (`fstab.rpmsave`,
/// `fstab.bak`). The storage section holds `/etc/fstab` itself, by field.
fn holds_mount_options(path: &str) -> bool {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    name.starts_with("fstab")
        || rpm_backup_base(name).unwrap_or(name).ends_with(".mount")
        || dir.ends_with(".mount.d")
}

/// Whether the file at `path` is a plain systemd credential: one directly in
/// [`CredentialStore::Plain`], since a credential's name has no `/`.
fn is_plain_credential(path: &str) -> bool {
    CredentialStore::holding(path)
        .is_some_and(|(store, name)| store == CredentialStore::Plain && !name.contains('/'))
}

/// Whether an assignment that opens a line in the file at `path` takes the
/// rest of the line as its value: a crontab ([`is_crontab`]), or an
/// INI-style file by its name. rpm's
/// copy of a file (`app.ini.rpmsave`, [`rpm_backup_base`]) is in the
/// file's format, so it is read by the file's name: by its own, it got
/// only the generic pattern, which stops a value at whitespace and
/// drops NSS and PAM words, and kept the rest of a password.
pub(crate) fn value_runs_to_line_end(path: &str) -> bool {
    let path = rpm_backup_base(path).unwrap_or(path);
    let name = path.rsplit('/').next().unwrap_or(path);
    is_crontab(path) || LINE_VALUE_SUFFIXES.iter().any(|s| name.ends_with(s))
}

/// Shadow line classification result.
pub(crate) enum ShadowClassification {
    /// Locked account (a lock-marker run starting `!` with no hash behind
    /// it) — not a secret.
    Locked,
    /// Disabled account (* only) — not a secret.
    Disabled,
    /// Empty password field — security finding, low confidence.
    EmptyPassword { username: String },
    /// Real password hash, any [`HashFormat`](inspectah_collect::password_hash::HashFormat), behind a lock marker or
    /// not — secret.
    HasHash { username: String },
    /// Not a shadow line (too few fields, etc.).
    NotShadow,
}

/// Classify a single line from /etc/shadow.
pub(crate) fn classify_shadow_line(line: &str) -> ShadowClassification {
    let fields: Vec<&str> = line.split(':').collect();
    if fields.len() < 3 {
        return ShadowClassification::NotShadow;
    }

    let username = fields[0];
    let hash_field = fields[1];

    let (marker, _) = split_lock_marker(hash_field);

    if account_row_hash(line).is_some() {
        // A lock marker does not make the hash behind it any less a
        // secret: `!$6$...` is the old password, one `usermod -U` away.
        ShadowClassification::HasHash {
            username: username.to_string(),
        }
    } else if marker.starts_with('!') {
        ShadowClassification::Locked
    } else if hash_field == "*" {
        ShadowClassification::Disabled
    } else if hash_field.is_empty() {
        ShadowClassification::EmptyPassword {
            username: username.to_string(),
        }
    } else {
        // Unknown format — treat as not-shadow to avoid false positives.
        ShadowClassification::NotShadow
    }
}

/// The finding for a password hash in the account row of `name`, a user
/// or a group as `kind` says, in the account database at `path`, which
/// the users section's shadow pass replaces in place.
pub(crate) fn account_hash_finding(path: &str, kind: &str, name: &str) -> RedactionFinding {
    RedactionFinding {
        path: path.to_string(),
        source: "shadow".into(),
        kind: RedactionKind::Inline,
        pattern: "shadow_hash".into(),
        remediation: format!("{kind} '{name}': remove password hash or lock account"),
        line: None,
        replacement: None,
        detection_method: DetectionMethod::Pattern,
        confidence: Some(Confidence::High),
        finding_kind: Some(FindingKind::ShadowHash),
    }
}

/// Scan content for shadow entries. Returns findings for hashes and empty passwords.
pub(crate) fn scan_shadow(content: &str, path: &str) -> Vec<RedactionFinding> {
    let mut findings = Vec::new();

    for (line_num, line) in content.lines().enumerate() {
        match classify_shadow_line(line) {
            ShadowClassification::HasHash { username } => {
                findings.push(RedactionFinding {
                    line: Some((line_num + 1) as i32),
                    ..account_hash_finding(path, "User", &username)
                });
            }
            ShadowClassification::EmptyPassword { username } => {
                findings.push(RedactionFinding {
                    path: path.to_string(),
                    source: "shadow".into(),
                    kind: RedactionKind::Flagged,
                    pattern: "empty_password".into(),
                    remediation: format!(
                        "User '{}': empty password field. Set a password or lock account",
                        username
                    ),
                    line: Some((line_num + 1) as i32),
                    replacement: None,
                    detection_method: DetectionMethod::Pattern,
                    confidence: Some(Confidence::Low),
                    finding_kind: Some(FindingKind::NoPassword),
                });
            }
            // Locked, Disabled, NotShadow — no finding
            _ => {}
        }
    }

    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shadow_locked_classification() {
        assert!(matches!(
            classify_shadow_line("root:!!:19000:0:99999:7:::"),
            ShadowClassification::Locked
        ));
        assert!(matches!(
            classify_shadow_line("root:!:19000:0:99999:7:::"),
            ShadowClassification::Locked
        ));
    }

    #[test]
    fn test_shadow_disabled_classification() {
        assert!(matches!(
            classify_shadow_line("nobody:*:19000:0:99999:7:::"),
            ShadowClassification::Disabled
        ));
    }

    #[test]
    fn test_shadow_empty_classification() {
        match classify_shadow_line("nobody::19000:0:99999:7:::") {
            ShadowClassification::EmptyPassword { username } => {
                assert_eq!(username, "nobody");
            }
            other => panic!(
                "expected EmptyPassword, got {:?}",
                std::mem::discriminant(&other)
            ),
        }
    }

    #[test]
    fn test_shadow_hash_classification() {
        match classify_shadow_line("admin:$6$rounds=65536$salt$hash...:19000:0:99999:7:::") {
            ShadowClassification::HasHash { username } => {
                assert_eq!(username, "admin");
            }
            other => panic!("expected HasHash, got {:?}", std::mem::discriminant(&other)),
        }
    }

    /// Every hash format is a hash to the shadow pass, behind a lock
    /// marker or not; a marker with nothing behind it is a locked or
    /// disabled account, and a word that is not a hash is not a shadow
    /// line.
    #[test]
    fn shadow_lines_classify_every_hash_format_behind_any_lock_marker() {
        let hashes = [
            "Xy7G.Aadn.We.",
            "Xy7G.Aadn.We.Qp3rStUvWxk",
            "_J9..abcdwjMvxhwJUuk",
            "$2x$10$Irf/WJ8.i4QkYIemfXTXLjOpr8rwXccyx7wLruyrRtk7wwS4vDZdU",
            "$3$$c36327906f328db9759cee0efb1f3634",
            "$6$c2FsdA$Zq9mkTW1yZ0abcdefghijklmnop",
        ];
        for hash in hashes {
            for marker in ["", "!", "!!", "*", "!!!", "!*", "*!", "!!*"] {
                let line = format!("alice:{marker}{hash}:19000:0:99999:7:::");
                assert!(
                    matches!(
                        classify_shadow_line(&line),
                        ShadowClassification::HasHash { .. }
                    ),
                    "{line}"
                );
            }
        }
        for (line, locked) in [
            ("alice:!:19000:0:99999:7:::", true),
            ("alice:!!:19000:0:99999:7:::", true),
            ("alice:!!notahash:19000:0:99999:7:::", true),
            ("alice:!!!:19000:0:99999:7:::", true),
            ("alice:!*:19000:0:99999:7:::", true),
            ("alice:*:19000:0:99999:7:::", false),
        ] {
            let got = classify_shadow_line(line);
            assert!(
                if locked {
                    matches!(got, ShadowClassification::Locked)
                } else {
                    matches!(got, ShadowClassification::Disabled)
                },
                "{line}"
            );
        }
        for line in [
            "alice:administrator:19000:0:99999:7:::",
            "alice:Kq3mNpLxRtVwB:19000:0:99999:7:::",
            "alice:*LK*:19000:0:99999:7:::",
        ] {
            assert!(
                matches!(classify_shadow_line(line), ShadowClassification::NotShadow),
                "{line}"
            );
        }
    }

    /// A kickstart line splits into the arguments Python's `shlex.split`
    /// gives for it with `comments=True`, followed by the words of any
    /// `#` comment.
    #[test]
    fn kickstart_args_split_as_shlex_does() {
        for (line, args) in [
            ("rootpw --iscrypted X", &["rootpw", "--iscrypted", "X"][..]),
            ("rootpw '--iscrypted'\tX\r", &["rootpw", "--iscrypted", "X"]),
            (
                "user \"--iscrypted\" --name=a",
                &["user", "--iscrypted", "--name=a"],
            ),
            ("user --\"is\"'crypted'", &["user", "--iscrypted"]),
            ("user \\--iscrypted", &["user", "--iscrypted"]),
            ("user \"a\\\"b\\\\c\\d\"", &["user", "a\"b\\c\\d"]),
            ("user 'a\\b' ''", &["user", "a\\b", ""]),
            ("user \"--iscrypted", &["user", "--iscrypted"]),
            ("user '--iscrypted x'", &["user", "--iscrypted x"]),
            // An unquoted `#` ends the argument before it, at its start or
            // inside it, as `shlex` with `comments=True` does; the words
            // after it are still read.
            (
                "rootpw X '--iscrypted'#note",
                &["rootpw", "X", "--iscrypted", "note"],
            ),
            (
                "user \"--iscrypted\"#a b",
                &["user", "--iscrypted", "a", "b"],
            ),
            (
                "rootpw --iscrypted#x X",
                &["rootpw", "--iscrypted", "x", "X"],
            ),
            ("rootpw X #--iscrypted", &["rootpw", "X", "--iscrypted"]),
            ("user ''#x", &["user", "", "x"]),
            // A quoted or escaped `#` is literal.
            ("user '#' \"a#b\"", &["user", "#", "a#b"]),
            ("user \\#b --iscrypted", &["user", "#b", "--iscrypted"]),
        ] {
            assert_eq!(kickstart_line(line).args, args, "{line:?}");
        }
    }

    /// A kickstart line's comment starts at its first `#` that is neither
    /// quoted nor escaped.
    #[test]
    fn kickstart_comment_starts_at_the_first_unquoted_hash() {
        for (line, comment_start) in [
            ("rootpw --iscrypted X", None),
            ("rootpw --iscrypted X # a#b", Some(21)),
            ("rootpw --iscrypted X#a", Some(20)),
            ("user --gecos=\"a#b\" 'c#d' \\#e #f", Some(29)),
            ("user \"--iscrypted#", None),
        ] {
            assert_eq!(
                kickstart_line(line).comment_start,
                comment_start,
                "{line:?}"
            );
        }
    }

    #[test]
    fn test_pattern_count() {
        // Ensure all patterns compile and we have the expected count.
        assert!(PATTERNS.len() >= 10, "expected at least 10 secret patterns");
    }

    // --- Expanded pattern coverage for KEY/CREDENTIAL surfaces ---

    #[test]
    fn test_credential_pattern_matches() {
        let pat = &PATTERNS[*GENERIC_CREDENTIAL_PATTERN];
        assert!(
            pat.regex.is_match("credential = s3cretValue"),
            "bare 'credential' must match"
        );
        assert!(
            pat.regex.is_match("CREDENTIAL=foobar"),
            "uppercase CREDENTIAL must match"
        );
    }

    #[test]
    fn test_compound_key_patterns_match() {
        let pat = &PATTERNS[*GENERIC_CREDENTIAL_PATTERN];
        assert!(
            pat.regex.is_match("private_key = abc123"),
            "private_key must match"
        );
        assert!(
            pat.regex.is_match("access_key=AKIA1234567890"),
            "access_key must match"
        );
        assert!(
            pat.regex.is_match("secret_key = wJalrXUtnFEMI"),
            "secret_key must match"
        );
        assert!(
            pat.regex.is_match("auth_key=myauthkey"),
            "auth_key must match"
        );
        assert!(
            pat.regex.is_match("encryption_key = aes256key"),
            "encryption_key must match"
        );
        assert!(
            pat.regex.is_match("signing_key = rsasigningkey"),
            "signing_key must match"
        );
        assert!(
            pat.regex.is_match("master_key=masterpass"),
            "master_key must match"
        );
        assert!(
            pat.regex.is_match("service_key = svckey123"),
            "service_key must match"
        );
        assert!(
            pat.regex.is_match("api_secret = secretval"),
            "api_secret must match"
        );
        // SSSD's LDAP bind password; its `_type` setting names no secret.
        let caps = pat
            .regex
            .captures("ldap_default_authtok = BindPass123")
            .expect("ldap_default_authtok must match");
        assert_eq!(&caps[SECRET_GROUP], "BindPass123");
        assert!(
            !pat.regex.is_match("ldap_default_authtok_type = password"),
            "the authtok type is not a secret"
        );
    }

    #[test]
    fn test_bare_key_does_not_match() {
        let pat = &PATTERNS[*GENERIC_CREDENTIAL_PATTERN];
        // Bare "key=value" must NOT match — too broad for config files
        assert!(
            !pat.regex.is_match("key = value"),
            "bare 'key' must NOT match (too broad)"
        );
        assert!(
            !pat.regex.is_match("cache_key = abc"),
            "cache_key should not match (not security-related)"
        );
    }

    /// The index in `PATTERNS` of the first pattern of `kind` that reads
    /// `secret` out of `text`: found by what it does, so a pattern added or
    /// removed before it changes nothing here.
    fn index_of(kind: FindingKind, text: &str, secret: &str) -> usize {
        PATTERNS
            .iter()
            .position(|pat| {
                pat.finding_kind == kind
                    && pat
                        .regex
                        .captures(text)
                        .is_some_and(|caps| &caps[SECRET_GROUP] == secret)
            })
            .unwrap_or_else(|| panic!("a {kind:?} pattern reads {text:?}"))
    }

    // Each line-oriented `key = value` pattern.
    static GENERIC_PASSWORD: LazyLock<usize> =
        LazyLock::new(|| index_of(FindingKind::Password, "password = a b", "a"));
    static JDBC: LazyLock<usize> =
        LazyLock::new(|| index_of(FindingKind::JdbcPassword, "jdbc:x://u:p@h", "u:p@h"));
    static POSTGRES: LazyLock<usize> =
        LazyLock::new(|| index_of(FindingKind::PostgresPassword, "postgres://u:p@h", "p"));
    static MONGODB: LazyLock<usize> =
        LazyLock::new(|| index_of(FindingKind::MongodbPassword, "mongodb://u:p@h", "p"));
    static REDIS: LazyLock<usize> =
        LazyLock::new(|| index_of(FindingKind::RedisPassword, "redis://:p@h", "p"));
    static WIREGUARD_KEY: LazyLock<usize> = LazyLock::new(|| {
        let key = "A".repeat(43) + "=";
        index_of(
            FindingKind::WireguardKey,
            &format!("PrivateKey = {key}"),
            &key,
        )
    });
    static WIFI_PSK: LazyLock<usize> =
        LazyLock::new(|| index_of(FindingKind::WifiPsk, "psk=x", "x"));
    static JSON_PASSWORD: LazyLock<usize> =
        LazyLock::new(|| index_of(FindingKind::Password, r#""password": "a b""#, r#""a b""#));
    static QUOTED_PASSWORD: LazyLock<usize> =
        LazyLock::new(|| index_of(FindingKind::Password, r#"password: "a b""#, r#""a b""#));
    static SSSD_AUTHTOK: LazyLock<usize> =
        LazyLock::new(|| index_of(FindingKind::Password, "x_authtok = a b", "a b"));

    #[test]
    fn test_key_value_patterns_never_cross_a_newline() {
        let wg_key = "A".repeat(43) + "=";
        let cases: Vec<(usize, String)> = vec![
            // Empty value followed by a comment: the rhsm.conf case.
            (
                *GENERIC_PASSWORD,
                "proxy_password =\n\n# host/domain suffix".into(),
            ),
            (*GENERIC_PASSWORD, "proxy_password =   \nno_proxy =".into()),
            (*GENERIC_PASSWORD, "token:\n  - item".into()),
            // Newline between key and delimiter.
            (*GENERIC_PASSWORD, "password\n= hunter2".into()),
            (*WIFI_PSK, "psk=\n[ipv4]".into()),
            (*WIFI_PSK, "psk\n=secret".into()),
            (*JSON_PASSWORD, "\"password\": \"\nnext\"".into()),
            (*JSON_PASSWORD, "\"password\":\n\"hunter2\"".into()),
            (*QUOTED_PASSWORD, "password: \"\nnext\"".into()),
            (*QUOTED_PASSWORD, "password:\n'hunter2'".into()),
            (*WIREGUARD_KEY, format!("PrivateKey =\n{wg_key}")),
            (*WIREGUARD_KEY, format!("PrivateKey\n= {wg_key}")),
            (*SSSD_AUTHTOK, "ldap_default_authtok =\n[domain/b]".into()),
            (
                *SSSD_AUTHTOK,
                "ldap_default_authtok = \t \nid_provider = ldap".into(),
            ),
            (*SSSD_AUTHTOK, "ldap_default_authtok\n= secret".into()),
        ];
        for (idx, text) in &cases {
            assert!(
                !PATTERNS[*idx].regex.is_match(text),
                "pattern {idx} must not match across a newline or on an empty value: {text:?}"
            );
        }
        // The same keys with a value on the same line still match.
        let same_line: Vec<(usize, String)> = vec![
            (*GENERIC_PASSWORD, "proxy_password = hunter2".into()),
            (*GENERIC_PASSWORD, "proxy_password =\thunter2".into()),
            (*WIFI_PSK, "psk=secret".into()),
            (*JSON_PASSWORD, "\"password\": \"hunter2".into()),
            (*QUOTED_PASSWORD, "password: \"hunter2".into()),
            (*WIREGUARD_KEY, format!("PrivateKey = {wg_key}")),
            (*SSSD_AUTHTOK, "ldap_default_authtok = secret".into()),
        ];
        for (idx, text) in &same_line {
            assert!(
                PATTERNS[*idx].regex.is_match(text),
                "pattern {idx} must match a value on the same line: {text:?}"
            );
        }
    }

    #[test]
    fn test_uri_patterns_never_cross_a_line_break() {
        for nl in ["\n", "\r\n"] {
            let cases = [
                // A URI with no password, then an `x: y@z` line later.
                (
                    *POSTGRES,
                    format!("url = postgres://db.example.com/app{nl}contact: ops@example.com"),
                ),
                (*POSTGRES, format!("postgres://app:{nl}pw@db")),
                (
                    *MONGODB,
                    format!("mongodb://db.example.com{nl}user: x@example.com"),
                ),
                (*MONGODB, format!("mongodb+srv://u:{nl}pw@h")),
                (*REDIS, format!("redis://:secretpw{nl}mail = a@b")),
                (*JDBC, format!("jdbc:mysql://app:{nl}pw@db")),
                (
                    *JDBC,
                    format!("url=jdbc:mysql://db/app{nl}contact: ops@example.com"),
                ),
                (
                    *JDBC,
                    format!(
                        "primary=jdbc:mysql://db/one{nl}secondary=jdbc:mysql://db/two?password=hunter2"
                    ),
                ),
            ];
            for (idx, text) in &cases {
                for m in PATTERNS[*idx].regex.find_iter(text) {
                    assert!(
                        !m.as_str().contains(['\n', '\r']),
                        "pattern {idx} matched across a line break: {:?} in {text:?}",
                        m.as_str()
                    );
                }
            }
        }
        // Single-line URIs are still detected.
        let same_line = [
            (*POSTGRES, "postgres://app:pw@db.example.com/app", "pw"),
            (*POSTGRES, "postgresql://app:pw@db:5432/app", "pw"),
            (*MONGODB, "mongodb://app:pw@db.example.com/app", "pw"),
            (*MONGODB, "mongodb+srv://app:pw@cluster.example.com", "pw"),
            (*REDIS, "redis://:pw@cache:6379/0", "pw"),
            (
                *JDBC,
                "jdbc:mysql://db:3306/app?user=u&password=pw",
                "db:3306/app?user=u&password=pw",
            ),
            (
                *JDBC,
                "jdbc:postgresql://db/app?ssl=true&password=pw\r",
                "db/app?ssl=true&password=pw",
            ),
            (
                *JDBC,
                "jdbc:mysql://app:pw@db:3306/app",
                "app:pw@db:3306/app",
            ),
            // A space or tab is not a line break.
            (*POSTGRES, "postgres://app:two words@db", "two words"),
            (*POSTGRES, "postgresql://app:tab\tbed@db", "tab\tbed"),
            (*MONGODB, "mongodb://app:two words@db", "two words"),
            (*MONGODB, "mongodb+srv://app:tab\tbed@db", "tab\tbed"),
            (*REDIS, "redis://:two words@cache", "two words"),
            (*REDIS, "redis://:tab\tbed@cache", "tab\tbed"),
            (*JDBC, "jdbc:mysql://app:two words@db", "app:two words@db"),
            (
                *JDBC,
                "jdbc:mysql://db/my app?password=pw",
                "db/my app?password=pw",
            ),
        ];
        for (idx, text, secret) in same_line {
            let caps = PATTERNS[idx]
                .regex
                .captures(text)
                .unwrap_or_else(|| panic!("pattern {idx} must match {text:?}"));
            assert_eq!(&caps[SECRET_GROUP], secret, "pattern {idx} on {text:?}");
        }
    }

    /// The JSON pattern's secret is the whole quoted value and on to the
    /// next whitespace, so it never takes less than `\S+` from the opening
    /// quote. An empty value and an unquoted one are not taken.
    #[test]
    fn test_a_json_credential_value_takes_its_quotes() {
        let cases: &[(&str, Option<&str>)] = &[
            (r#"{"password": "x"}"#, Some(r#""x"}"#)),
            (r#""password": "two words", "#, Some(r#""two words","#)),
            (r#""db_password":"a\"b c""#, Some(r#""a\"b c""#)),
            (r#""token": "\/x"}"#, Some(r#""\/x"}"#)),
            (r#""token": "ab"cd ef"#, Some(r#""ab"cd"#)),
            // Unterminated: to the end of the line.
            ("\"secret\": \"a b\nnext", Some("\"a b")),
            (r#"{"password": ""}"#, None),
            (r#""password": hunter2"#, None),
            (r#""password": 4"#, None),
            (r#""password_hint": "x""#, None),
        ];
        for (input, want) in cases {
            let got = PATTERNS[*JSON_PASSWORD]
                .regex
                .captures(input)
                .map(|c| c.name(SECRET_GROUP).unwrap().as_str());
            assert_eq!(got, *want, "{input:?}");
        }
    }

    /// The quoted pattern's secret is the whole quoted value and on to the
    /// next whitespace, so it never takes less than `\S+` from the opening
    /// quote. An empty value, an unquoted one and a quoted key are not
    /// taken.
    #[test]
    fn test_a_quoted_credential_value_takes_its_quotes() {
        let cases: &[(&str, Option<&str>)] = &[
            (r#"password: "two words""#, Some(r#""two words""#)),
            ("password='two words'", Some("'two words'")),
            (r#"secret = "a b c""#, Some(r#""a b c""#)),
            (r#"DB_PASSWORD="x y" tail=1"#, Some(r#""x y""#)),
            (r#"token: "a\" b""#, Some(r#""a\" b""#)),
            ("password: 'it''s a b'", Some("'it''s a b'")),
            (r#"password="ab"cd ef"#, Some(r#""ab"cd"#)),
            ("password: \"a\tb\"", Some("\"a\tb\"")),
            // Unterminated: to the end of the line.
            ("password: \"a b\nnext", Some("\"a b")),
            (r#"password: """#, None),
            ("password: ''", None),
            (r#"DB_PASSWORD=""hunter2"#, None),
            ("password: hunter2", None),
            (r#""password": "x""#, None),
            (r#"password_hint: "x""#, None),
        ];
        for (input, want) in cases {
            let got = PATTERNS[*QUOTED_PASSWORD]
                .regex
                .captures(input)
                .map(|c| c.name(SECRET_GROUP).unwrap().as_str());
            assert_eq!(got, *want, "{input:?}");
        }
    }

    #[test]
    fn test_every_pattern_with_context_declares_its_secret_group() {
        // A pattern whose match is the secret alone is replaced whole; every
        // other pattern must name the secret, or the key, delimiter or URI
        // around it is replaced too. Only a `$id$` hash is found with
        // nothing around it; the other hash patterns name theirs.
        let whole_match_is_secret = [FindingKind::PrivateKey, FindingKind::PasswordHash];
        for (idx, pat) in PATTERNS.iter().enumerate() {
            let has_group = pat
                .regex
                .capture_names()
                .flatten()
                .any(|n| n == SECRET_GROUP);
            let hash_in_context = pat.finding_kind == FindingKind::PasswordHash
                && pat.regex.as_str() != PREFIXED_HASH.as_str();
            assert_eq!(
                has_group,
                hash_in_context || !whole_match_is_secret.contains(&pat.finding_kind),
                "pattern {idx} ({:?})",
                pat.finding_kind
            );
        }
    }

    #[test]
    fn test_environment_credential_patterns() {
        // Simulates systemd drop-in: Environment=DB_KEY=value
        let content = "Environment=CREDENTIAL_FILE=/etc/secrets/db.key";
        let findings = scan_shadow(content, "/dev/null"); // scan_shadow won't match
        assert!(findings.is_empty(), "not a shadow file");

        // But the generic pattern should match credential references
        let pat = &PATTERNS[*GENERIC_CREDENTIAL_PATTERN];
        // The full line won't match directly because Environment= prefix
        // pushes the credential= out. But the pattern WILL catch:
        let env_content = "credential = /etc/secrets/db.key";
        assert!(
            pat.regex.is_match(env_content),
            "credential=... must match the expanded pattern"
        );
    }

    /// The config inspector hints kernel module and initramfs `*_key=`
    /// settings the generic pattern does not read, from its own copy of
    /// the `*_key` names: the copy is the `_key` entries of
    /// `credential_keys!`, so a name added here is not hinted as well.
    #[test]
    fn the_config_hint_list_holds_the_generic_key_names() {
        let mut ours: Vec<&str> = credential_keys!()
            .split('|')
            .filter(|name| name.ends_with("_key"))
            .collect();
        let mut theirs: Vec<&str> =
            inspectah_collect::inspectors::config::kernel_key_hints::GENERIC_PATTERN_KEY_NAMES
                .to_vec();
        ours.sort_unstable();
        theirs.sort_unstable();
        assert_eq!(ours, theirs);
    }
}
