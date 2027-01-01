use inspectah_core::aggregate::facts::{RowKind, RowVisitorMut, visit_rows_mut};
use inspectah_core::aggregate::merge::AggregateMergeable;
use inspectah_core::machine_state::{CLOSED_KEY_MATERIAL_MIN, normal_path, rpm_backup_base};
use inspectah_core::redaction::{
    URL_CREDENTIAL_MASK, URL_USERINFO_PLACEHOLDER, is_compose_file_name, redaction_token,
    redaction_tokens, repo_credential_spans, scrub_compose_secrets, scrub_repo_credentials,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::redaction::{
    Confidence, DetectionMethod, FindingKind, RedactionFinding, RedactionHint, RedactionKind,
    RedactionState,
};
use inspectah_core::types::rpm::VersionLockEntry;
use inspectah_core::types::scheduled::{Crontab, SystemdTimer};
use inspectah_core::types::selinux::FcontextRule;
use inspectah_core::types::storage::StorageSection;
use inspectah_core::types::sysctl::{SysctlFileBody, SysctlSection};
use regex::{Captures, Regex};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use crate::redaction::copies::Copies;
use crate::redaction::in_place::row_path;
use crate::redaction::patterns::{
    GENERIC_CREDENTIAL_PATTERN, PATTERNS, Reach, SCHEME_SEPARATOR, SCHEME_SEPARATOR_RE,
    SECRET_GROUP, SUDOERS_PATH, SecretPattern, account_hash_finding, account_row_hash,
    is_credential_name, is_crontab, is_inline_mount_credential, is_nss_passwd_key,
    is_quadlet_secret_name, is_sudoers_file, is_sudoers_word, scan_shadow, value_runs_to_line_end,
};
use crate::redaction::references::credential_part;
use crate::render::language_packages::scrub_manifest_auth;
use crate::render::safety::{KernelArg, kernel_args, kernel_name_eq};
use crate::render::secrets::group_key;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::repo::{SectionId, is_repo_id, parse_repo_sections};

/// Paths that are known false-positive sources for credential scanning.
/// Files under these prefixes use keywords like "password", "auth", and
/// "credential" as PAM module type tokens — not actual secrets.
/// Listed WITHOUT a leading slash — the check handles both absolute
/// (`/etc/pam.d/...`) and relative (`etc/pam.d/...`) forms.
const REDACTION_ALLOWLIST: &[&str] = &["etc/pam.d/"];

/// What `render::language_packages::scrub_url_auth` leaves in place of an
/// authority-embedded credential. Used to tell a real scrub apart from the
/// incidental reformatting the manifest scrubbers also do. Built from
/// core's placeholder so the two cannot drift apart. The separator is
/// any spelling [`SCHEME_SEPARATOR`] reads, so a JSON-escaped registry URL
/// the scrubber masked is counted too.
static URL_AUTH_REDACTED_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    let sep = SCHEME_SEPARATOR.as_str();
    Regex::new(&format!(
        "{sep}{}@",
        regex::escape(URL_USERINFO_PLACEHOLDER)
    ))
    .expect("URL auth redacted marker regex")
});

/// What `inspectah_core::redaction::scrub_compose_secrets` leaves in place
/// of a secret value. Same job as `URL_AUTH_REDACTED_MARKER`: that scrubber
/// also rewrites content it did not scrub, so the marker is the signal.
const COMPOSE_REDACTED_MARKER: &str = "<REDACTED>";

/// Where dnf reads `.repo` files from.
const YUM_REPOS_DIR: &str = "/etc/yum.repos.d/";

/// Whether `path` is a `.repo` file dnf reads: a `*.repo` directly in
/// `/etc/yum.repos.d/`, in any spelling [`Destination`] reads as that, so
/// a repo inventory entry and its Configuration row (`etc/yum.repos.d/x.repo`
/// on an ostree host) are both one.
fn is_repo_file_path(path: &str) -> bool {
    Destination::new(path).is_ok_and(|d| {
        d.as_str()
            .strip_prefix(YUM_REPOS_DIR)
            .is_some_and(|name| !name.contains('/') && name.ends_with(".repo"))
    })
}

/// `text`, a `.repo` file or its Configuration row, with the userinfo of
/// every URL in it replaced by `REDACTED` ([`scrub_repo_credentials`]):
/// `https://user:pass@host/` and `https://token@host/` both become
/// `https://REDACTED@host/`, a placeholder the operator fills in with the
/// credential at build time. A userinfo runs to the last `@` before the
/// first `/` or `?` of its option value, through commas, `#`, `;`,
/// whitespace and continuation lines, whichever option holds the URL: the
/// same rule the collector names key references by, so no piece of a
/// password a list split or comment cut is left in either. `None` when no
/// URL held a credential.
///
/// `PATTERNS` has no rule for a password in an arbitrary URL's authority,
/// so without this an ordinary redacted scan kept a repo's password in
/// both snapshot copies and in the staged `.repo` file.
///
/// Also returns where in the result each placeholder was written,
/// including one written over a user information that already read
/// `REDACTED`, for the URL pass after it to skip
/// ([`url_credential_edits`]).
fn scrub_repo_urls(
    text: &str,
    path: &str,
) -> Option<(String, Vec<Range<usize>>, RedactionFinding)> {
    let spans = repo_credential_spans(text);
    let Cow::Owned(scrubbed) = scrub_repo_credentials(text) else {
        return None;
    };
    // `scrub_repo_credentials` replaces exactly these spans, in order.
    let mut written = Vec::with_capacity(spans.len());
    let (mut copied, mut at) = (0, 0);
    for span in &spans {
        at += span.start - copied;
        written.push(at..at + URL_USERINFO_PLACEHOLDER.len());
        at += URL_USERINFO_PLACEHOLDER.len();
        copied = span.end;
    }
    let finding = RedactionFinding {
        path: path.to_string(),
        source: "repo_url_credential".into(),
        kind: RedactionKind::Inline,
        pattern: "url_credential".into(),
        remediation: "Remove the credential from the repo URL; supply it to the build \
                      as a secret instead of baking it into the image"
            .to_string(),
        line: None,
        replacement: None,
        detection_method: DetectionMethod::Pattern,
        confidence: Some(Confidence::High),
        finding_kind: Some(FindingKind::Password),
    };
    Some((scrubbed, written, finding))
}

/// The sections `after`, a `.repo` file as redaction left it, still
/// defines whose enabled state or source differs from what `before`, the
/// file as collected, defined, or that `before` did not define: the ones
/// whose stored definition is not the host's
/// ([`RepoFile::redaction_changed`]). A section `after` no longer defines
/// is not named: its id may be what a pattern replaced.
///
/// [`RepoFile::redaction_changed`]: inspectah_core::types::rpm::RepoFile::redaction_changed
fn sections_redaction_changed(before: &str, after: &str) -> BTreeSet<SectionId> {
    if before == after {
        return BTreeSet::new();
    }
    let host: HashMap<SectionId, (bool, bool)> = parse_repo_sections(before)
        .into_iter()
        .map(|sec| (sec.id, (sec.enabled, sec.has_source)))
        .collect();
    parse_repo_sections(after)
        .into_iter()
        .filter(|sec| host.get(&sec.id) != Some(&(sec.enabled, sec.has_source)))
        .map(|sec| sec.id)
        .collect()
}

/// Returns true if `path` matches a known false-positive prefix.
/// Handles both absolute and relative path forms.
fn is_allowlisted_path(path: &str) -> bool {
    let normalized = path.strip_prefix('/').unwrap_or(path);
    REDACTION_ALLOWLIST
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
}

/// Compiled regex for proxy credential masking.
/// Matches `://user:password@` in proxy URLs, capturing three groups:
///   1. `://user:` (scheme + username + colon)
///   2. the password segment
///   3. `@`
///
/// The password runs to the last `@` of the authority, which ends at the
/// first `/`, `?`, `#` or whitespace, as `scrub_url_auth` reads it: a
/// password may hold an `@` (`deploy:p@s3cret@host`), and stopping at the
/// first one shipped the tail. Bounding it by the authority keeps an `@`
/// in the path or query from taking the host. Only when the authority
/// holds no `@` does the second branch take the first `@` on the line, as
/// this pattern always did, so a raw `/`, `?` or `#` in a password
/// (`u:pa/ss@host`) stays masked.
///
/// The user name may be empty (`https://:pw@host`) and may hold a raw `?`
/// or `#` (`https://u?name:pw@host`): such a URL is malformed, but its
/// password is still a password, and excluding those characters from the
/// user name once left it unmasked.
static PROXY_CRED_RE: LazyLock<Regex> = LazyLock::new(|| {
    let sep = SCHEME_SEPARATOR.as_str();
    Regex::new(&format!(r"({sep}[^:/@\s]*:)([^/?#\s]+|[^@\s]+)(@)")).expect("proxy regex")
});

/// Compiled regex for bare `proxy_password=VALUE` lines in DNF/Yum configs.
/// Spacing around `=` is `[ \t]*`, not `\s*`, so an empty value never takes
/// the next line as the password (see the generic credential patterns).
/// A quoted value is taken whole, quotes included; any other runs to the
/// next whitespace, which is all this masker can know of a key inside
/// another line ([`PROXY_PASSWORD_LINE_RE`] reads one that opens its
/// line). Captures two groups:
///   1. `proxy_password=` (the key prefix)
///   2. the password value
static PROXY_PASSWORD_KV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(proxy_password[ \t]*=[ \t]*)("(?:[^"\\\r\n]|\\[^\r\n]?)+"?\S*|'[^'\r\n]+'?\S*|\S+)"#,
    )
    .expect("proxy_password key-value regex")
});

/// Compiled regex for a `proxy_password=` that opens its line, as dnf's
/// ini reader reads one: the value is the rest of the line, spaces
/// included, to its last non-blank character. `\S+` alone shipped
/// `bravo` from `proxy_password=alpha bravo`. Applied only in a file
/// [`value_runs_to_line_end`] names. Captures the same two groups as
/// [`PROXY_PASSWORD_KV_RE`].
static PROXY_PASSWORD_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^[ \t]*(proxy_password[ \t]*=[ \t]*)([^\r\n]*[^ \t\r\n])")
        .expect("proxy_password line regex")
});

/// The bytes that end a URL user name with no password after it, as the
/// inside of a regex character class. Redaction may over-redact the
/// syntax around a credential but never under-redacts (Mark Russell,
/// 2026-11-19), so only what cannot be part of a user name stops one:
/// the authority's end (`/`, `?`, `#`), `@`, whitespace, and the
/// characters RFC 3986 never allows in userinfo (`"`, `<`, `>`, `[`,
/// `]`, `{`, `}`, `|`, `\`, `^` and a backquote). Every character it
/// does allow is part of the name, `'`, `,` and `;` included, so
/// `https://abc,123@host` is masked whole. The cost is a URL followed by
/// a value after one of those three, which reads as one user name that
/// runs to the next value's `@`:
/// `URL=https://host;CONTACT=alice@example.com` is over-masked to
/// `URL=https://[REDACTED]@example.com`.
const USER_NAME_STOP: &str = r#"/?#@\s"<>\[\]{}|\\^`"#;

/// Where a network-path reference (`//user@host/path`, RFC 3986 § 4.2)
/// is a value, as a regex group: the start of the text, after `=` and
/// any spaces, after `:` and at least one space (YAML), or after a
/// quote. A `//` anywhere else is a path (`/srv//data`) or a comment.
/// The start of the text matches empty, which only the first line of a
/// content may use ([`url_user_name_edits`]).
const NETWORK_PATH_CONTEXT: &str = r#"(^|=[ \t]*|:[ \t]+|["'])"#;

/// Compiled regex for a URL user name with no password: `://user@host`.
/// Every user name is masked, whatever it looks like (Mark Russell,
/// 2026-11-25): a test for "looks like a token" let short, dotted,
/// percent-encoded and base64 tokens through. Captures three groups:
///   1. `://` (scheme separator)
///   2. the user name, running on through any later `@` of the
///      authority, as [`PROXY_CRED_RE`]'s password does
///   3. `@` (delimiter before host)
///
/// The user name holds none of [`USER_NAME_STOP`], so an `@` in a path
/// or query (`https://host/a@b`), or in a value after a double quote, a
/// bracket or whitespace, is never taken for userinfo.
static URL_USER_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    let sep = SCHEME_SEPARATOR.as_str();
    Regex::new(&format!(
        r"({sep})([^:{USER_NAME_STOP}]+(?:@[^{USER_NAME_STOP}]*)*)(@)"
    ))
    .expect("URL user name regex")
});

/// Compiled regex for the user name of a network-path reference that is
/// a value ([`NETWORK_PATH_CONTEXT`]) with no password after it:
/// `url=//user@host/r`. Group 2 is the user name, read as
/// [`URL_USER_NAME_RE`] reads one.
static NETWORK_PATH_USER_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"{NETWORK_PATH_CONTEXT}//([^:{USER_NAME_STOP}]+(?:@[^{USER_NAME_STOP}]*)*)@"
    ))
    .expect("network-path user name regex")
});

/// Compiled regex for a network-path reference that is a value, with a
/// password: `url=//user:password@host/r`. Group 2 is the user name and
/// group 3 the password, each bounded by [`USER_NAME_STOP`]: with no
/// scheme to say the text is a URL, the value boundaries decide where
/// its user information ends.
static NETWORK_PATH_USER_INFO_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"{NETWORK_PATH_CONTEXT}//([^:{USER_NAME_STOP}]*):([^{USER_NAME_STOP}]*(?:@[^{USER_NAME_STOP}]*)*)@"
    ))
    .expect("network-path user information regex")
});

/// Compiled regex for a URL user name with a password after it:
/// `://user:password@host`, or an empty one, `://user:@host`.
/// [`PROXY_CRED_RE`] masks the password; this masks the user name, as
/// capture group 2. Both read userinfo alike: the user name is
/// [`PROXY_CRED_RE`]'s, and the password part reads to the authority's
/// last `@`, or to the line's first, so a host name before a port
/// (`://host:8081/`) with no `@` after it is not taken for a user name.
static URL_USER_NAME_WITH_PASSWORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    let sep = SCHEME_SEPARATOR.as_str();
    Regex::new(&format!(r"({sep})([^:/@\s]+)(:(?:[^/?#\s]*|[^@\s]*)@)"))
        .expect("URL user name with password regex")
});

/// A value that is one URL and nothing else: a scheme, `://` and no
/// whitespace.
static URL_VALUE_RE: LazyLock<Regex> = LazyLock::new(|| {
    let sep = SCHEME_SEPARATOR.as_str();
    Regex::new(&format!(r"^[A-Za-z][A-Za-z0-9+.\-]*{sep}\S*$")).expect("URL value regex")
});

/// Options controlling redaction sensitivity.
#[derive(Debug, Clone)]
pub struct RedactOptions {
    pub sensitivity: Sensitivity,
}

impl Default for RedactOptions {
    fn default() -> Self {
        Self {
            sensitivity: Sensitivity::Default,
        }
    }
}

/// Sensitivity presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sensitivity {
    /// Standard sensitivity — all patterns active.
    Default,
    /// Strict — future: lower confidence thresholds, more aggressive matching.
    Strict,
}

/// Counter registry for deterministic redaction tokens.
///
/// Within one stored text, the same secret value always maps to the same
/// `REDACTED_TYPE_N` token. Each stored text numbers its placeholders
/// afresh ([`Self::begin_text`], spec § 6.2, decision 39), so a token
/// depends only on its own text: one file redacted on two hosts reads the
/// same whatever secrets the hosts' other files hold. `issued` stays
/// snapshot-wide for the hint check.
#[derive(Debug, Default)]
struct CounterRegistry {
    /// Maps (finding_kind_label, secret_value) -> counter
    seen: HashMap<(String, String), u32>,
    /// Per-type counters
    type_counters: HashMap<String, u32>,
    /// Every token this registry has handed out. A value equal to one of
    /// these was put there by this run; a value merely spelled like one
    /// may be the host's own.
    issued: HashSet<String>,
}

impl CounterRegistry {
    /// Start a new stored text: its placeholders number from 1. The tokens
    /// issued so far stay in `issued`.
    fn begin_text(&mut self) -> &mut Self {
        self.seen.clear();
        self.type_counters.clear();
        self
    }

    /// Get or assign a deterministic token for a secret value.
    fn token_for(&mut self, kind_label: &str, secret_value: &str) -> String {
        let key = (kind_label.to_string(), secret_value.to_string());
        if let Some(&n) = self.seen.get(&key) {
            redaction_token(kind_label, n)
        } else {
            let counter = self
                .type_counters
                .entry(kind_label.to_string())
                .or_insert(0);
            *counter += 1;
            let n = *counter;
            self.seen.insert(key, n);
            let token = redaction_token(kind_label, n);
            self.issued.insert(token.clone());
            token
        }
    }
}

/// A match that survived all eligibility filters, as positions only.
///
/// `start..end` is the secret only: the pattern's [`SECRET_GROUP`] when it
/// has one, otherwise the whole match. Every caller replaces exactly that
/// span, so a key, delimiter or URI around the secret stays as written.
/// `claim` is the whole match; it decides which of two matches with
/// overlapping secrets wins (see [`dedup_overlapping_matches`]). The
/// secret's text is not copied: [`EligibleMatch::secret`] reads it from the
/// content the match was found in, so only what a caller keeps is copied.
struct EligibleMatch {
    claim: Range<usize>,
    start: usize,
    end: usize,
    line_num: usize,
}

impl EligibleMatch {
    /// The secret's text in `content`, which must be the content the match
    /// was found in, or a copy edited only after `end`.
    fn secret<'c>(&self, content: &'c str) -> &'c str {
        &content[self.start..self.end]
    }
}

/// Known non-secret values that appear after `password:` or `passwd:`
/// in NSS, PAM, and similar config files. Checked case-insensitively.
static FALSE_POSITIVE_VALUES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        "files",
        "compat",
        "sss",
        "ldap",
        "nis",
        "hesiod",
        "systemd",
        "nisplus",
        "winbind",
        "required",
        "sufficient",
        "optional",
        "include",
        "substack",
        "pam_unix.so",
        "pam_sss.so",
        "pam_deny.so",
        "pam_permit.so",
        "pam_env.so",
        "requisite",
    ]
    .into_iter()
    .collect()
});

/// The most characters any of [`FALSE_POSITIVE_VALUES`] has.
static LONGEST_FALSE_POSITIVE_VALUE: LazyLock<usize> = LazyLock::new(|| {
    FALSE_POSITIVE_VALUES
        .iter()
        .map(|v| v.chars().count())
        .max()
        .unwrap_or(0)
});

/// Returns true if `value` is a known NSS/PAM token, not a real secret.
///
/// Lowercasing never maps one character to none, so a value with more
/// characters than the longest token cannot be one, and is not copied to
/// find out.
pub(crate) fn is_false_positive_value(value: &str) -> bool {
    let value = value.trim();
    value.chars().nth(*LONGEST_FALSE_POSITIVE_VALUE).is_none()
        && FALSE_POSITIVE_VALUES.contains(value.to_lowercase().as_str())
}

/// Line-comment marker common to nearly every `/etc` file format.
const HASH_COMMENT: &str = "#";
/// Line-comment marker for INI-style files.
const SEMICOLON_COMMENT: &str = ";";
/// Line-comment marker for C-style configs such as BIND's `named.conf`.
const DOUBLE_SLASH_COMMENT: &str = "//";

/// INI-style extensions whose parsers treat a leading `;` as a comment
/// (php.ini, MySQL/MariaDB `.cnf`, dnf/yum `.repo`).
const SEMICOLON_COMMENT_EXTENSIONS: &[&str] = &[".ini", ".cnf", ".repo"];
/// File names whose parsers treat a leading `;` as a comment.
const SEMICOLON_COMMENT_FILE_NAMES: &[&str] = &["smb.conf"];
/// File names whose parsers treat a leading `//` as a comment.
const DOUBLE_SLASH_COMMENT_FILE_NAMES: &[&str] = &["named.conf"];

/// Directory name that marks a systemd configuration tree:
/// `/etc/systemd/`, `/usr/lib/systemd/`, `/run/systemd/`,
/// `/etc/containers/systemd/` (quadlets) and the per-user trees.
const SYSTEMD_DIR: &str = "systemd";
/// Unit file suffixes read with systemd's unit-file parser: the unit
/// types, networkd's `.network`/`.netdev`/`.link`, `systemd-nspawn`'s
/// `.nspawn`, and the quadlet types.
const SYSTEMD_UNIT_SUFFIXES: &[&str] = &[
    ".service",
    ".socket",
    ".device",
    ".mount",
    ".automount",
    ".swap",
    ".target",
    ".path",
    ".timer",
    ".slice",
    ".scope",
    ".network",
    ".netdev",
    ".link",
    ".nspawn",
    ".container",
    ".volume",
    ".kube",
    ".pod",
    ".image",
    ".build",
];
/// Suffix of a drop-in directory (`foo.service.d/`, `journald.conf.d/`).
const DROP_IN_DIR_SUFFIX: &str = ".d";
/// Suffix of a drop-in file and of a systemd daemon's own configuration.
const CONF_SUFFIX: &str = ".conf";
/// Returns true if systemd reads the file at `path` with the syntax of
/// `systemd.syntax(7)`, where a line starting with `#` or `;` is a
/// comment: a unit under a systemd tree, a `.conf` drop-in in a `*.d/`
/// directory under one, or a daemon configuration such as
/// `/etc/systemd/journald.conf`. A `.conf` anywhere else is not assumed to share that syntax.
fn is_systemd_syntax(path: &str) -> bool {
    let components: Vec<&str> = path.split('/').filter(|c| !c.is_empty()).collect();
    let Some((file_name, dirs)) = components.split_last() else {
        return false;
    };
    if !dirs.contains(&SYSTEMD_DIR) {
        return false;
    }
    if SYSTEMD_UNIT_SUFFIXES.iter().any(|s| file_name.ends_with(s)) {
        return true;
    }
    file_name.ends_with(CONF_SUFFIX)
        && dirs
            .last()
            .is_some_and(|parent| parent.ends_with(DROP_IN_DIR_SUFFIX) || *parent == SYSTEMD_DIR)
}

/// Returns the line-comment markers that are real comment syntax for
/// the file at `path`. `#` applies everywhere but the kernel command
/// line, which has no comments: a `#` there is an argument, and treating
/// a line that starts with one as a comment left every secret on it.
/// `;` and `//` apply only to file types that use them, because
/// elsewhere a line starting with them (`//srv/share/...`) is data and
/// must still be scanned.
fn comment_markers(path: Option<&str>) -> Vec<&'static str> {
    if is_kernel_cmdline(path) {
        return Vec::new();
    }
    let mut markers = vec![HASH_COMMENT];
    let Some(path) = path else {
        return markers;
    };
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if SEMICOLON_COMMENT_FILE_NAMES.contains(&file_name)
        || SEMICOLON_COMMENT_EXTENSIONS
            .iter()
            .any(|ext| file_name.ends_with(ext))
        || is_systemd_syntax(path)
    {
        markers.push(SEMICOLON_COMMENT);
    }
    if DOUBLE_SLASH_COMMENT_FILE_NAMES.contains(&file_name) {
        markers.push(DOUBLE_SLASH_COMMENT);
    }
    markers
}

/// Line facts for byte positions visited in increasing order.
///
/// A scan can find thousands of matches on one long line. Reading back to
/// the line start, or counting newlines from the start of the content, for
/// each of them made the scan quadratic in the line's length; the cursor
/// reads each byte once while positions only increase.
struct LineCursor<'c> {
    content: &'c str,
    /// The position the fields below describe.
    pos: usize,
    /// Byte offset of the start of the line holding `pos`.
    start: usize,
    /// The 1-based number of that line: one more than the newlines before
    /// `pos`.
    number: usize,
    /// Offset of the first non-whitespace character at or after `start`,
    /// once something has asked for it.
    first_text: Option<usize>,
}

impl<'c> LineCursor<'c> {
    fn new(content: &'c str) -> Self {
        Self {
            content,
            pos: 0,
            start: 0,
            number: 1,
            first_text: None,
        }
    }

    /// Move to `pos`. A position before the current one starts over from
    /// the beginning of the content, so a caller that goes back gets a
    /// slow answer, never a wrong one.
    fn advance(&mut self, pos: usize) {
        if pos < self.pos {
            *self = Self::new(self.content);
        }
        let skipped = &self.content[self.pos..pos];
        if let Some(last) = skipped.rfind('\n') {
            self.number += skipped.matches('\n').count();
            self.start = self.pos + last + 1;
            self.first_text = None;
        }
        self.pos = pos;
    }

    /// Whether the line holding the current position is a `[section]`
    /// header whose id dnf accepts ([`is_repo_id_header`]).
    fn is_repo_id_header(&self) -> bool {
        let rest = &self.content[self.start..];
        is_repo_id_header(&rest[..rest.find(['\r', '\n']).unwrap_or(rest.len())])
    }

    /// Returns true if the match whose whole match starts at `claim_start`
    /// falls on a comment line: the text of the current line before the
    /// match, trimmed, starts with one of `markers` (see
    /// [`comment_markers`]).
    ///
    /// Call it with the cursor on the secret's start. The line is the
    /// secret's, never the line the match starts on. A pattern can consume
    /// a boundary byte before its secret, and when that byte is the newline
    /// ending a comment, reading the match's line took the comment above
    /// for the secret's own line and exempted it. Context the match
    /// consumed on the secret's own line is not part of the prefix, so a
    /// marker the pattern took as its boundary (`#AKIA...`) does not make
    /// the line a comment.
    fn is_comment(&mut self, claim_start: usize, markers: &[&str]) -> bool {
        let (content, start) = (self.content, self.start);
        let first_text = *self.first_text.get_or_insert_with(|| {
            let rest = &content[start..];
            start + rest.len() - rest.trim_start().len()
        });
        // The prefix is `content[start..claim_start]` trimmed, which is
        // empty when the match starts before the line's first text.
        markers
            .iter()
            .any(|m| first_text + m.len() <= claim_start && content[first_text..].starts_with(m))
    }
}

/// Whether `line`, trimmed, is `[`, an id dnf accepts ([`is_repo_id`]),
/// then `]`: a header that names a repo. A bracketed line holding anything
/// else (`[{"token":"x"}]`) names no repo dnf reads, whatever the scan's
/// permissive parser makes of it.
fn is_repo_id_header(line: &str) -> bool {
    line.trim()
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(is_repo_id)
}

/// `em`, a match in a `.repo` file, as the pieces of its secret that hold
/// no repo-id header line ([`is_repo_id_header`]), each a match of its own
/// with `em`'s claim.
///
/// A multi-line secret (a PEM block between `name=-----BEGIN ...` and a
/// later `name=-----END ...`) replaced whole took every header between
/// its ends, and with them sections the collector had attributed packages
/// to. A header line is no part of a secret: its characters (letters,
/// digits, `-_.:`) hold no PEM or key material, so keeping it leaves no
/// secret byte. The line breaks on either side of a kept header stay too,
/// and a `\r` before one, so the header stays a line of its own. The
/// options between headers are still replaced, which `redact()` records
/// in `redaction_changed`.
fn around_repo_id_headers(em: EligibleMatch, content: &str) -> Vec<EligibleMatch> {
    let secret = &content[em.start..em.end];
    if !secret.contains('\n') {
        return vec![em];
    }
    // Each line the secret touches, as the part of it inside the secret,
    // with whether the whole line is a repo-id header.
    let mut lines: Vec<(Range<usize>, bool)> = Vec::new();
    let mut pos = em.start;
    loop {
        let line_start = content[..pos].rfind('\n').map_or(0, |i| i + 1);
        let line_end = content[pos..].find('\n').map_or(content.len(), |i| pos + i);
        let header = is_repo_id_header(&content[line_start..line_end]);
        lines.push((pos..line_end.min(em.end), header));
        if line_end >= em.end {
            break;
        }
        pos = line_end + 1;
    }
    if !lines.iter().any(|(_, header)| *header) {
        return vec![em];
    }
    let mut pieces = Vec::new();
    let mut run: Option<Range<usize>> = None;
    let mut flush = |run: &mut Option<Range<usize>>, before_header: bool| {
        if let Some(mut piece) = run.take() {
            if before_header && content[..piece.end].ends_with('\r') {
                piece.end -= 1;
            }
            if piece.start < piece.end {
                pieces.push(EligibleMatch {
                    claim: em.claim.clone(),
                    start: piece.start,
                    end: piece.end,
                    line_num: em.line_num + content[em.start..piece.start].matches('\n').count(),
                });
            }
        }
    };
    for (span, header) in lines {
        if header {
            flush(&mut run, true);
        } else {
            run = Some(match run {
                Some(r) => r.start..span.end,
                None => span,
            });
        }
    }
    flush(&mut run, false);
    pieces
}

/// Offset of the first line break (`\r` or `\n`) at or after `pos`, or the
/// end of `content`.
fn line_break_at_or_after(content: &str, pos: usize) -> usize {
    content[pos..]
        .find(['\r', '\n'])
        .map_or(content.len(), |i| pos + i)
}

/// How many matches on one line may be found inside text an earlier match
/// on that line already read, without adding anything to what is replaced,
/// before the rest of the line is replaced instead of searched.
///
/// Each such search can re-read the rest of the line, so this bounds the
/// work on a line at a small multiple of its length. Reaching it takes
/// more credential keys than this inside one value on one line, as in
/// `password=password=...`, with the value ending before the line does.
/// Past it the rest of the line is replaced, which can take text no
/// pattern would have, but never leaves a byte one would have taken.
const MAX_REDUNDANT_RESCANS_PER_LINE: usize = 4;

#[cfg(test)]
thread_local! {
    /// The search budget [`collect_eligible_matches`] has used, so a test
    /// can hold its search to linear work without timing it.
    static SEARCHED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Charge `bytes` to the search budget of [`collect_eligible_matches`] in
/// a test build. Each search is charged the whole suffix it may read, from
/// where it starts to the end of the content, hit or miss: a regex can
/// inspect past the match it returns, so this is a conservative budget,
/// not a count of bytes actually read.
pub(crate) fn note_searched_bytes(bytes: usize) {
    #[cfg(test)]
    SEARCHED_BYTES.with(|n| n.set(n.get() + bytes));
    #[cfg(not(test))]
    let _ = bytes;
}

/// Collect regex matches from `content` for a single `pat`, filtering out:
/// - Matches on comment lines (`#`, plus `;` / `//` where `path` uses them;
///   none on the kernel command line)
/// - Matches whose value is a known NSS/PAM token, for a pattern with
///   `filter_nss_pam_tokens` set, except on the kernel command line and
///   in a crontab
/// - An NSS file's `passwd:` key ([`is_nss_passwd_key`])
/// - sudo's own words in a sudoers file ([`is_sudoers_word`])
/// - A value that is only a variable or reads a file, or the header of an
///   empty block scalar ([`credential_part`])
/// - PasswordHash matches in the shadow pass's text ([`is_shadow_path`])
///
/// Every pattern goes through this one path, with or without a
/// [`SECRET_GROUP`], so every filter applies to every pattern; the filters
/// read the secret's text, never the key's.
///
/// This is the ONLY function that should run a pattern's regex over content.
/// Callers must invoke this for EVERY pattern, merge the results into a
/// single `Vec<(usize, EligibleMatch)>` (tagged with the pattern index),
/// then run `dedup_overlapping_matches` on the merged list before
/// processing matches.
///
/// # Where each search starts
///
/// Each match is searched for from where the previous match's secret
/// starts, not from where the whole match ends. A secret can run on past
/// its own value: the JSON pattern's `\S*` after a closing quote takes
/// `"alpha","token":"beta` from `{"password":"alpha","token":"beta gamma"}`.
/// `captures_iter` resumes after that, inside the next key's value, so
/// `token` was never matched and `gamma` shipped. Resuming at the secret
/// looks for every key from the end of the key before it. A match whose
/// secret is the whole match (no key before it) resumes after its end, as
/// `captures_iter` does.
///
/// # Keeping that linear
///
/// Resuming inside a secret re-reads it, and with keys packed into one
/// value (`password=password=...x`) every key's secret is the rest of the
/// line: thousands of searches, each reading to the end of the line.
/// Three rules bound that, and none of them replaces less than resuming at
/// every secret does:
///
/// - **Only positions are kept.** A match is its ranges and line number;
///   no secret text is copied here or in the merge (see
///   [`EligibleMatch::secret`]).
/// - **A secret inside what this pattern already covers is not kept.**
///   Secret starts only increase, so the eligible secrets found so far
///   that overlap form one range. A secret inside it adds no byte, and its
///   whole match is shorter than that of the secret it sits in, so it
///   would lose the merge and change neither the span nor the token.
/// - **A covered line is not searched again.** No keyed pattern's secret
///   crosses a line break but a YAML block scalar, which goes whole, and a match that does (a flag and its value in a
///   YAML block list, or an entry's `name:` and `value:`) opens its line
///   with the flag or the name, which no value is. In a list of quoted
///   strings the flag can be anywhere on its line, but a value reaches the
///   break there only as a string that is still open, and no list item is
///   inside one. So once that range reaches the break ending the line,
///   nothing found later on the line can add to it, and the search moves to
///   the break.
///
/// Those leave a value that stops before the end of the line, as in
/// `password=password=...x tail`, where the keys inside it still each read
/// to `x`. After [`MAX_REDUNDANT_RESCANS_PER_LINE`] such matches the rest
/// of the line, from where the next search would start, becomes one
/// eligible secret of this pattern, without filters. Every match that
/// search could still find on the line lies inside it, so this replaces
/// more than an unbounded search would, never less.
fn collect_eligible_matches(
    pat: &SecretPattern,
    content: &str,
    path: Option<&str>,
) -> Vec<EligibleMatch> {
    let markers = comment_markers(path);
    let repo_file = path.is_some_and(is_repo_file_path);
    // Repo-id headers this pattern leaves alone: only the generic one's,
    // and only in a `.repo` file dnf reads.
    let headers_kept = pat.spares_repo_id_headers && repo_file;
    let mut lines = LineCursor::new(content);
    let mut found = Vec::new();
    // The union of the eligible secrets kept last, which overlap one
    // another; empty until one is kept.
    let mut covered = 0..0;
    // How far the whole matches found so far reach.
    let mut read_to = 0;
    let mut line_end = line_break_at_or_after(content, 0);
    let mut redundant = 0;
    let mut pos = 0;
    while pos <= content.len() {
        if pos > line_end {
            line_end = line_break_at_or_after(content, pos);
            redundant = 0;
        }
        if pos < line_end && pos < covered.end && covered.end >= line_end {
            pos = line_end;
            continue;
        }
        if pos < line_end && redundant >= MAX_REDUNDANT_RESCANS_PER_LINE {
            lines.advance(pos);
            if headers_kept && lines.is_repo_id_header() {
                pos = line_end;
                continue;
            }
            found.push(EligibleMatch {
                claim: pos..line_end,
                start: pos,
                end: line_end,
                line_num: lines.number,
            });
            covered = if pos < covered.end {
                covered.start..line_end
            } else {
                pos..line_end
            };
            pos = line_end;
            continue;
        }
        note_searched_bytes(content.len() - pos);
        let Some(caps) = pat.regex.captures_at(content, pos) else {
            break;
        };
        let Some(whole) = caps.get(0) else {
            break;
        };
        let secret = caps.name(SECRET_GROUP).unwrap_or(whole);
        let mut command_end = None;
        let nested = whole.start() < read_to && whole.start() < line_end;
        read_to = read_to.max(whole.end());

        let added = match eligible_match(
            pat,
            content,
            &caps,
            path,
            &markers,
            headers_kept,
            &mut lines,
        ) {
            Some(em) if em.start < covered.end && em.end <= covered.end => false,
            Some(em) => {
                command_end = (secret.range() != (em.start..em.end)).then_some(em.end);
                covered = if em.start < covered.end {
                    covered.start..em.end
                } else {
                    em.start..em.end
                };
                if repo_file {
                    // No pattern's secret takes a repo-id header line.
                    found.extend(around_repo_id_headers(em, content));
                } else {
                    found.push(em);
                }
                true
            }
            None => false,
        };
        if nested && !added {
            redundant += 1;
        }

        pos = if let Some(end) = command_end {
            // All of a command goes, so nothing in it is searched for.
            end
        } else if secret.start() > whole.start() {
            secret.start()
        } else if whole.end() > whole.start() {
            whole.end()
        } else {
            // An empty match: step past one character so the search moves.
            whole.end()
                + content[whole.end()..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8)
        };
    }
    found
}

/// The match `caps` as an [`EligibleMatch`], or `None` when a filter of
/// [`collect_eligible_matches`] drops it. `lines` must not be past the
/// secret's start.
fn eligible_match(
    pat: &SecretPattern,
    content: &str,
    caps: &Captures<'_>,
    path: Option<&str>,
    markers: &[&str],
    headers_kept: bool,
    lines: &mut LineCursor<'_>,
) -> Option<EligibleMatch> {
    let whole = caps.get(0)?;
    let secret = caps.name(SECRET_GROUP).unwrap_or(whole);
    let text = secret.as_str();

    // Filter 0: the pattern's own condition on the match
    if let Some(accept) = pat.accept
        && !accept(content, caps)
    {
        return None;
    }

    // Filter 0b: a pattern that describes one file format applies only to
    // a path in that format (`SecretPattern::paths`).
    if let Some(applies) = pat.paths
        && !path.is_some_and(applies)
    {
        return None;
    }

    // Filter 1: skip matches on comment lines, for a pattern that reads
    // data lines only (`Reach::DataLines`). A vendor token is live on a
    // comment line too, so its pattern reads them (`Reach::AnyHostText`).
    lines.advance(secret.start());
    if pat.reach == Reach::DataLines && lines.is_comment(whole.start(), markers) {
        return None;
    }

    // Filter 1b: for the generic pattern in a `.repo` file
    // (`headers_kept`), skip matches on a header whose id dnf accepts. A
    // repo id can spell a credential key: in
    // `[copr:copr.fedorainfracloud.org:token:vendor]` the generic pattern
    // took `vendor]`, the file then defined no section, and every
    // decision read from the stored file lost the repo. Any other
    // bracketed line, and every other pattern, is searched as usual: an
    // exemption for every `[...]` line kept `[{"token":"x"}]` whole.
    if headers_kept && lines.is_repo_id_header() {
        return None;
    }

    // Filter 1c: skip a quadlet's `Secret=`, which takes the name of a
    // podman secret. A placeholder there breaks the unit and reports a
    // credential that is not there.
    if path.is_some_and(|path| is_quadlet_secret_name(content, whole.range(), path)) {
        return None;
    }

    // Filter 1d: skip an NSS file's `passwd:`, for the patterns that work
    // from a credential key, which are those that ask for filter 2. A
    // vendor token or a hash on the line is found by its own pattern.
    if pat.filter_nss_pam_tokens
        && path.is_some_and(|path| is_nss_passwd_key(content, whole.range(), path))
    {
        return None;
    }

    // Filter 1e: skip sudo's own words in a sudoers file, its `PASSWD:`
    // tag and `rootpw`. A placeholder there takes the command a rule is for.
    if path.is_some_and(|path| is_sudoers_word(content, whole.range(), path)) {
        return None;
    }

    // No filter skips a value spelled like a redaction token. The
    // spelling is not provenance: `password=REDACTED_COMPANY_2026`
    // can be the host's real password. `redact()` runs once per
    // snapshot; a second pass over its output reports most tokens
    // again and replaces each with a token, usually itself, and can
    // change the text around one (see
    // `test_a_second_pass_is_not_guaranteed_to_return_the_same_text`).

    // Filter 2: skip matches whose value is a known NSS/PAM
    // false-positive token, for the patterns that ask for it
    // (`SecretPattern::filter_nss_pam_tokens`). Not on the kernel command
    // line: the words are nsswitch and PAM syntax, and there a pattern's
    // secret can be only the first word of a quoted value
    // (`"rd.iscsi.password=files bravo"`), so skipping it left the whole
    // value unredacted. `files` alone is a password there too. Nor in a
    // crontab: cron gives the words no meaning, so `PASSWORD=files` is a
    // password.
    if pat.filter_nss_pam_tokens
        && !is_kernel_cmdline(path)
        && !path.is_some_and(is_crontab)
        && is_false_positive_value(text)
    {
        return None;
    }

    // Filter 3: skip PasswordHash matches in the shadow pass's own text,
    // whose hashes that pass reports and replaces by field
    // ([`is_shadow_path`]). Any other path takes the pattern, an account
    // backup such as `/etc/shadow-` included: nothing else replaces its
    // hashes.
    if pat.finding_kind == FindingKind::PasswordHash && path.is_some_and(is_shadow_path) {
        return None;
    }

    // Filter 4: skip a value that only says where the value is
    // (`PASSWORD=${PW}`), and take the whole of one that is a command.
    let part = if pat.reach == Reach::DataLines {
        credential_part(content, path, secret.range())?
    } else {
        secret.range()
    };

    // A block scalar after the match is its own claim: when it is all one
    // private key or hash, that pattern comes first and keeps its name.
    let claim = if part.start >= whole.end() {
        lines.advance(part.start);
        part.clone()
    } else {
        whole.start()..whole.end().max(part.end)
    };

    Some(EligibleMatch {
        claim,
        start: part.start,
        end: part.end,
        line_num: lines.number,
    })
}

/// Resolve overlapping matches from different patterns so no two replaced
/// spans overlap, without losing any secret byte. Input must be the combined
/// matches from ALL patterns for a single content blob. Only positions are
/// merged; a caller reads a kept span's text with [`EligibleMatch::secret`].
///
/// Two matches conflict when their secret spans (what gets replaced; see
/// [`EligibleMatch`]) overlap. The conflict goes to the larger whole match,
/// then the longer secret, then the earlier pattern in `PATTERNS`: so a JDBC
/// URL beats the generic `password=` inside it. The winner keeps its pattern
/// (and so its token kind), but its span grows to the union of both secrets:
/// a loser whose secret runs past the winner's still has those bytes
/// replaced. Dropping the loser instead left them in place, so
/// `jdbc:...?token=a&password=b` shipped `a` when only `b` was the JDBC
/// secret. A match whose secret overlaps nothing is kept as it is, even when
/// it sits inside another pattern's whole match. Output is ordered by secret
/// start.
///
/// A candidate can overlap several kept spans that do not overlap each
/// other: it bridges them. All of them become one span, from the smallest
/// start to the largest end. Its text, read from the content under that
/// span, is never stitched from the pieces: stitching assumed each pair
/// overlapped, and a bridge merged after the spans it joined broke that and
/// panicked.
///
/// A kept span that is one vendor credential takes that credential's name
/// ([`name_vendor_credentials`]); its bytes stay as merged.
fn dedup_overlapping_matches(matches: &mut Vec<(usize, EligibleMatch)>, content: &str) {
    let mut vendor: Vec<(usize, Range<usize>)> = matches
        .iter()
        .filter(|(pat_idx, _)| PATTERNS[*pat_idx].reads_any_host_text())
        .map(|(pat_idx, em)| (*pat_idx, em.start..em.end))
        .collect();
    vendor.sort_by_key(|(pat_idx, credential)| (credential.start, *pat_idx));
    let mut by_priority: Vec<(usize, EligibleMatch)> = std::mem::take(matches);
    // Stable sort: equal keys keep input (pattern) order.
    by_priority.sort_by(|a, b| {
        b.1.claim
            .len()
            .cmp(&a.1.claim.len())
            .then_with(|| (b.1.end - b.1.start).cmp(&(a.1.end - a.1.start)))
    });
    for (pat_idx, candidate) in by_priority {
        // Kept spans are pushed in priority order and only ever merged
        // into, so the first one the candidate overlaps outranks the rest.
        let overlapping: Vec<usize> = matches
            .iter()
            .enumerate()
            .filter(|(_, (_, kept))| candidate.start < kept.end && kept.start < candidate.end)
            .map(|(i, _)| i)
            .collect();
        let Some((&winner, others)) = overlapping.split_first() else {
            matches.push((pat_idx, candidate));
            continue;
        };
        // Every span here overlaps the candidate, so together they cover
        // one contiguous range.
        let mut start = candidate.start;
        let mut end = candidate.end;
        let mut claim = candidate.claim;
        for &i in &overlapping {
            let kept = &matches[i].1;
            start = start.min(kept.start);
            end = end.max(kept.end);
            claim = claim.start.min(kept.claim.start)..claim.end.max(kept.claim.end);
        }
        // Highest index first, so each removal leaves `winner` in place.
        for &i in others.iter().rev() {
            matches.remove(i);
        }
        // The winner keeps its line number and pattern.
        let kept = &mut matches[winner].1;
        kept.start = start;
        kept.end = end;
        kept.claim = claim;
    }
    name_vendor_credentials(matches, &vendor, content);
    matches.sort_by_key(|(_, em)| em.start);
}

/// The bytes that can stand between a value and the credential that is all
/// of it: quotes, escaped or not, before it, and those, separators and
/// closing brackets after it (`\"glpat-...\"},`).
const VALUE_OPENING: &[u8] = b"\"'\\";
const VALUE_CLOSING: &[u8] = b"\"'\\,;)]}";

/// Gives each kept span that is one vendor credential, but for the syntax
/// around a value, the pattern that knows the credential. A keyed pattern
/// claims more text, so it wins the span: `token = "glpat-..."` read as a
/// password, and the review could not say which kind of credential to
/// revoke. A span that holds more than the credential (`~glpat-...`) keeps
/// its winner's name. `vendor` holds every vendor match before the merge,
/// in order of start and then of pattern, so each span's are found by
/// binary search and a file of many tokens costs no pass per token.
fn name_vendor_credentials(
    kept: &mut [(usize, EligibleMatch)],
    vendor: &[(usize, Range<usize>)],
    content: &str,
) {
    let all_in =
        |span: Range<usize>, set: &[u8]| content.as_bytes()[span].iter().all(|b| set.contains(b));
    for (pat_idx, em) in kept {
        let first = vendor.partition_point(|(_, credential)| credential.start < em.start);
        let whole_value = vendor[first..]
            .iter()
            .take_while(|(_, credential)| {
                credential.start < em.end && all_in(em.start..credential.start, VALUE_OPENING)
            })
            .find(|(_, credential)| {
                credential.end <= em.end && all_in(credential.end..em.end, VALUE_CLOSING)
            });
        if let Some((vendor_idx, _)) = whole_value {
            *pat_idx = *vendor_idx;
        }
    }
}

/// Build the replacement for a matched secret: the token for its text in
/// `content`. It replaces `em.start..em.end`, which is the secret alone (see
/// [`EligibleMatch`]), so the key or URI around it stays as written.
fn build_replacement(
    em: &EligibleMatch,
    content: &str,
    registry: &mut CounterRegistry,
    kind_label: &str,
) -> String {
    registry.token_for(kind_label, em.secret(content))
}

/// Every match the patterns `select` keeps have in `content`, with overlaps
/// resolved: the one set that both the findings and the replacements of a
/// pattern pass come from. The generic credential pattern brings dracut's
/// credential arguments with it, and the private key pattern the keys no
/// `END` marker closes.
fn content_matches(
    content: &str,
    path: Option<&str>,
    select: fn(&SecretPattern) -> bool,
) -> Vec<(usize, EligibleMatch)> {
    let mut all: Vec<(usize, EligibleMatch)> = Vec::new();
    for (idx, pat) in PATTERNS.iter().enumerate().filter(|(_, pat)| select(pat)) {
        for em in collect_eligible_matches(pat, content, path) {
            all.push((idx, em));
        }
    }
    if select(&PATTERNS[*GENERIC_CREDENTIAL_PATTERN]) {
        all.extend(dracut_credential_matches(content));
    }
    if select(&PATTERNS[*PRIVATE_KEY_PATTERN]) {
        all.extend(unclosed_config_keys(content, path));
    }
    dedup_overlapping_matches(&mut all, content);
    all
}

/// Apply pattern-based redaction to a string.
/// Returns `Cow::Borrowed` if no findings — zero-copy for clean content.
pub fn redact_string(content: &str) -> Cow<'_, str> {
    redact_text(content, None)
}

/// [`redact_string`] for text of the file at `path`, whose format's rules
/// apply to it.
fn redact_text<'c>(content: &'c str, path: Option<&str>) -> Cow<'c, str> {
    let mut all_matches = content_matches(content, path, |_| true);
    if all_matches.is_empty() {
        return Cow::Borrowed(content);
    }
    let mut result = content.to_string();
    let mut registry = CounterRegistry::default();
    // Sort descending by offset so replacements don't invalidate earlier offsets
    all_matches.sort_by_key(|item| std::cmp::Reverse(item.1.start));
    for (pat_idx, em) in all_matches {
        let kind_label = PATTERNS[pat_idx].name();
        let replacement = build_replacement(&em, &result, &mut registry, &kind_label);
        result.replace_range(em.start..em.end, &replacement);
    }

    Cow::Owned(result)
}

/// The path of the kernel command line, where a high-confidence hint is
/// raised for each sensitive parameter.
const KERNEL_CMDLINE_PATH: &str = "/proc/cmdline";

/// Whether `path` is the kernel command line, which the filters for
/// config-file syntax (comments, NSS/PAM words) do not apply to.
pub(crate) fn is_kernel_cmdline(path: Option<&str>) -> bool {
    path == Some(KERNEL_CMDLINE_PATH)
}

/// Redacts a kernel command line one kernel argument at a time.
///
/// [`kernel_cmdline_matches`] finds where a secret is, but a pattern's
/// secret can stop short of what the kernel reads as the value: in
/// `"rd.iscsi.password=alpha bravo"` the whole argument is quoted, so the
/// value is `alpha bravo` while the pattern stops at `alpha`. So each
/// argument ([`kernel_args`]) a secret falls in has its whole parsed value
/// replaced by one token, or, when the secret reaches into the name or
/// the argument has no value, the whole argument. Quoting around a value
/// stays. No part of a secret argument's value survives, whatever the
/// quoting.
fn redact_kernel_cmdline(cmdline: &str, registry: &mut CounterRegistry) -> String {
    let registry = registry.begin_text();
    let matches = kernel_cmdline_matches(cmdline);
    let args = kernel_args(cmdline);
    let overlaps = |a: &Range<usize>, b: &Range<usize>| a.start < b.end && b.start < a.end;
    // Each span to replace, with the pattern that found its secret.
    let mut spans: Vec<(Range<usize>, usize)> = Vec::new();
    for (pat_idx, em) in &matches {
        let secret = em.start..em.end;
        let mut in_an_arg = false;
        for arg in args.iter().filter(|arg| overlaps(&arg.raw_span(), &secret)) {
            in_an_arg = true;
            // A secret that reaches past the name (into the `=` or the
            // value's quotes) still takes only the value.
            let span = match arg.value_span() {
                Some(v) if !overlaps(&arg.name_span(), &secret) => v,
                _ => arg.raw_span(),
            };
            spans.push((span, *pat_idx));
        }
        // Only whitespace lies between arguments; a secret there is
        // still replaced as found.
        if !in_an_arg {
            spans.push((secret, *pat_idx));
        }
    }

    // A value span lies inside its argument's span, and two arguments
    // never overlap, so merging overlaps leaves one span per argument.
    spans.sort_by_key(|(span, _)| (span.start, std::cmp::Reverse(span.end)));
    let mut merged: Vec<(Range<usize>, usize)> = Vec::new();
    for (span, pat_idx) in spans {
        match merged.last_mut() {
            Some((last, _)) if span.start < last.end => last.end = last.end.max(span.end),
            _ => merged.push((span, pat_idx)),
        }
    }

    let mut content = cmdline.to_string();
    for (span, pat_idx) in merged.into_iter().rev() {
        let kind_label = PATTERNS[pat_idx].name();
        let token = registry.token_for(&kind_label, &cmdline[span.clone()]);
        content.replace_range(span, &token);
    }
    content
}

/// The kernel command line as [`redact`] writes it back to the snapshot,
/// for a pass that runs before redaction and must know which arguments
/// the kargs.d writer will find redacted. The tokens come from a registry
/// of their own, so they may be numbered differently from the ones
/// [`redact`] writes; only where they fall matters.
pub(crate) fn redacted_kernel_cmdline(cmdline: &str) -> Cow<'_, str> {
    if scan_content(cmdline, KERNEL_CMDLINE_PATH).is_empty() {
        return Cow::Borrowed(cmdline);
    }
    Cow::Owned(redact_kernel_cmdline(
        cmdline,
        &mut CounterRegistry::default(),
    ))
}

/// Dracut parameters whose whole value is a password, from
/// `dracut.cmdline(7)`: `cifspass=` is the CIFS root's password.
const DRACUT_PASSWORD_NAMES: &[&str] = &["cifspass"];

/// The parameters dracut reads an iSCSI root from (`netroot=iscsi:...`,
/// `root=iscsi:...`).
const ISCSI_ROOT_NAMES: &[&str] = &["netroot", "root"];

/// The scheme that opens an iSCSI root's value.
const ISCSI_SCHEME: &str = "iscsi:";

/// Returns true if `name` with `value` is an iSCSI root that names CHAP
/// credentials. `dracut.cmdline(7)` spells it
/// `iscsi:[<user>:<password>[:<reverse user>:<reverse password>]@]<server>:...`,
/// so a password, in either direction, sits before an `@`; an iSCSI name,
/// address or port never holds one. Any `@` makes the whole value secret,
/// so a password that itself holds `:` or `@` is never cut in two.
fn is_iscsi_root_with_credentials(name: &str, value: Option<&str>) -> bool {
    ISCSI_ROOT_NAMES
        .iter()
        .any(|root| kernel_name_eq(name, root))
        && value.is_some_and(|value| {
            value
                .get(..ISCSI_SCHEME.len())
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case(ISCSI_SCHEME))
                && value.contains('@')
        })
}

/// Returns true if dracut reads `name` with `value` as a credential: a
/// dracut password parameter ([`DRACUT_PASSWORD_NAMES`]), or an iSCSI
/// root that names credentials ([`is_iscsi_root_with_credentials`]).
fn is_dracut_credential(name: &str, value: Option<&str>) -> bool {
    DRACUT_PASSWORD_NAMES
        .iter()
        .any(|password| kernel_name_eq(name, password))
        || is_iscsi_root_with_credentials(name, value)
}

/// Returns true if the kernel reads `arg` as a credential: its name is one
/// the generic credential pattern treats as a credential key, a dracut
/// password parameter ([`DRACUT_PASSWORD_NAMES`]), or it is an iSCSI root
/// that names credentials ([`is_iscsi_root_with_credentials`]). None of
/// the dracut forms holds a credential key or a `://` URL, so neither the
/// generic pattern nor the URL maskers find them. The kernel compares
/// parameter names with `-` and `_` as one character (`parameq`), so
/// `api-key` is `api_key`.
fn is_credential_kernel_arg(arg: &KernelArg<'_>) -> bool {
    is_credential_name(&arg.name().replace('-', "_"))
        || is_dracut_credential(arg.name(), arg.value())
}

/// Returns true if `b` can be part of a kernel parameter name as dracut's
/// are spelled: letters, digits, `_`, `-` and `.`.
fn is_parameter_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

/// The quote characters a config file can wrap a kernel command line in.
const CONFIG_QUOTES: [u8; 2] = *b"\"'";

/// Text every line holding one of dracut's credential arguments holds, so
/// a line without any is not read: `cifspass`, and the end of both
/// `netroot` and `root`.
const DRACUT_CREDENTIAL_NAME_TEXT: [&str; 2] = ["cifspass", "root"];

/// The values of dracut's credential arguments in config text, where a
/// kernel command line is written inside another file's syntax:
/// `GRUB_CMDLINE_LINUX="..."` in `/etc/default/grub`, a kickstart's
/// `--append="..."`, a grubenv's `kernelopts=...`, a BLS entry's
/// `options` line. The generic pattern reads none of them, since they
/// hold no credential key, and the URL maskers none, since they hold no
/// `://`.
///
/// The file's quoting is not parsed beyond finding the string a
/// credential sits in. Each attempt to read it precisely closed one
/// quoting form and left the next (an apostrophe in `"..."`, then an
/// escaped `\"`) holding a password, so the extent is conservative
/// instead. A credential is `cifspass=`, or `root=` or `netroot=` whose
/// value, past any leading quotes and backslashes, starts `iscsi:` with
/// an `@` later on the line ([`dracut_credential_name`]). From its
/// value's first byte, the replacement runs to just before the quote
/// that closes the outermost quoted string the name sits in
/// ([`quoted_value_end`]), or to the end of the line when the name sits
/// in no quote, the string is not closed on the line, or anything but
/// whitespace follows the closing quote. Other arguments in the same
/// string go with the credential, a deliberate trade: their bytes are
/// safe to lose and a password's are not. When the value ends at the
/// closing quote, the string's own quotes stay, so the line still parses;
/// a value run to the end of the line takes the closing quote and any
/// list syntax after it with it. An empty value ([`is_empty_config_value`])
/// is no match.
///
/// Comment lines are read too: a commented-out command line still holds
/// a password that works.
fn dracut_credential_matches(content: &str) -> Vec<(usize, EligibleMatch)> {
    let generic = *GENERIC_CREDENTIAL_PATTERN;
    let mut matches = Vec::new();
    let mut offset = 0;
    for (number, line) in content.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += line.len();
        if !DRACUT_CREDENTIAL_NAME_TEXT
            .iter()
            .any(|text| line.contains(text))
        {
            continue;
        }
        let line = line.trim_end_matches(['\n', '\r']);
        matches.extend(
            dracut_credential_spans(line)
                .into_iter()
                .map(|(claim, value)| {
                    (
                        generic,
                        EligibleMatch {
                            claim: line_start + claim.start..line_start + claim.end,
                            start: line_start + value.start,
                            end: line_start + value.end,
                            line_num: number + 1,
                        },
                    )
                }),
        );
    }
    matches
}

/// Each dracut credential on `line` (no line break): the span from its
/// name to the end of its replacement, and the replacement's span, as
/// [`dracut_credential_matches`] describes. Each `=` is looked at once,
/// and the search resumes past each replacement, so the reading is
/// linear in the line.
fn dracut_credential_spans(line: &str) -> Vec<(Range<usize>, Range<usize>)> {
    let bytes = line.as_bytes();
    let open_quote = shell_quote_states(bytes);
    let last_at = line.rfind('@');
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(eq) = line[from..].find('=').map(|i| from + i) {
        from = eq + 1;
        let Some(name_start) = dracut_credential_name(line, eq, last_at) else {
            continue;
        };
        let start = eq + 1;
        if is_empty_config_value(&bytes[start..]) {
            continue;
        }
        let end = match open_quote[name_start] {
            Some(quote) => quoted_value_end(bytes, quote, start),
            None => bytes.len(),
        };
        found.push((name_start..end, start..end));
        from = end;
    }
    found
}

/// Where the name of a dracut credential argument whose `=` is at `eq`
/// starts, or `None` when the text before `eq` is no such name. The name
/// is `cifspass` ([`DRACUT_PASSWORD_NAMES`]), or `netroot` or `root`
/// ([`ISCSI_ROOT_NAMES`]) when the value, past any leading quotes and
/// backslashes, starts with [`ISCSI_SCHEME`] and `last_at`, the line's
/// last `@`, lies after it. The name must start the line or follow a
/// byte no parameter name holds ([`is_parameter_name_byte`]), so
/// `chroot=` is not `root=`.
fn dracut_credential_name(line: &str, eq: usize, last_at: Option<usize>) -> Option<usize> {
    let before = &line[..eq];
    let name_at = |name: &str| {
        let start = before.strip_suffix(name)?.len();
        (start == 0 || !is_parameter_name_byte(line.as_bytes()[start - 1])).then_some(start)
    };
    if let Some(start) = DRACUT_PASSWORD_NAMES.iter().find_map(|name| name_at(name)) {
        return Some(start);
    }
    let start = ISCSI_ROOT_NAMES.iter().find_map(|name| name_at(name))?;
    let value = line[eq + 1..].trim_start_matches(['"', '\'', '\\']);
    let scheme_end = line.len() - value.len() + ISCSI_SCHEME.len();
    let is_iscsi = value
        .get(..ISCSI_SCHEME.len())
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case(ISCSI_SCHEME));
    (is_iscsi && last_at.is_some_and(|at| at >= scheme_end)).then_some(start)
}

/// Whether the config value `value` (from just past the `=` to the end of
/// the line) is empty: it ends the word at once, or after an empty quoted
/// string (`""`, `''`, `\"\"`), as `cifspass= quiet` and
/// `cifspass="" quiet` do.
fn is_empty_config_value(value: &[u8]) -> bool {
    let rest = [b"\\\"\\\"".as_slice(), b"\"\"", b"''"]
        .iter()
        .find_map(|empty| value.strip_prefix(*empty))
        .unwrap_or(value);
    rest.first().is_none_or(u8::is_ascii_whitespace)
}

/// For each byte offset of `line` and its end, the quote of
/// [`CONFIG_QUOTES`] the line has open there, read by shell rules: inside
/// `"..."` only an unescaped `"` closes, so an apostrophe and `\"` are
/// literal; inside `'...'` only `'` closes, and a backslash escapes
/// nothing. A quote opened inside another is literal, so the quote open
/// at a byte is that of the outermost string holding it.
fn shell_quote_states(line: &[u8]) -> Vec<Option<u8>> {
    let mut states = Vec::with_capacity(line.len() + 1);
    let mut open = None;
    // Whether the byte before is a backslash that escapes this one.
    let mut escaping = false;
    states.push(open);
    for &b in line {
        if escaping {
            escaping = false;
        } else if open == Some(b'\'') {
            if b == b'\'' {
                open = None;
            }
        } else if b == b'\\' {
            escaping = true;
        } else if open == Some(b) {
            open = None;
        } else if open.is_none() && CONFIG_QUOTES.contains(&b) {
            open = Some(b);
        }
        states.push(open);
    }
    states
}

/// Where a credential's replacement ends when its name sits inside a
/// string the line opened with `quote`, given where its value `start`s:
/// at the first `quote` after the value's first byte that no backslash
/// escapes, when ASCII whitespace or the end of the line follows it. The
/// value's first byte is part of the value even when it is a quote, as in
/// `cifspass="pass "`. When no such quote is found, or anything else
/// follows it, the replacement runs to the end of the line: a shell
/// joins whatever follows the quote to the word (`'pass'"'"'word'`, and
/// `"cifspass=pass",word` is the password `pass,word`), and a list's
/// separators and brackets (`kargs = ["cifspass=x", "quiet"]`) cannot be
/// told apart from such a suffix, so they go with the credential.
fn quoted_value_end(line: &[u8], quote: u8, start: usize) -> usize {
    let mut escaped = false;
    for (i, &b) in line.iter().enumerate().skip(start) {
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == quote && i > start {
            let ends_word = line.get(i + 1).is_none_or(u8::is_ascii_whitespace);
            return if ends_word { i } else { line.len() };
        }
    }
    line.len()
}

/// The secrets on a kernel command line, for detection and replacement
/// alike.
///
/// Every pattern searches each kernel argument ([`kernel_args`]) on its
/// own, as it searches a file, and never reads across the whitespace
/// between two arguments. Searching the whole line let a match run from
/// one argument into the next: in `rd.iscsi.password=
/// systemd.setenv=DB_PASSWORD=bravo7k` the generic pattern read past the
/// space and took the next argument as the empty password's value.
///
/// A credential argument ([`is_credential_kernel_arg`]: a credential
/// name, or one of dracut's credential forms) is found by its name
/// instead of by the generic pattern, and its whole
/// non-empty value is the secret, whatever the value holds. The generic
/// pattern needs `\S` right after the `=`, so a value starting with a
/// Unicode space (`"password=\u{2003}x"`) was found by no pattern and kept
/// whole, while it takes the quotes of an empty `password=""` for a value.
/// Leaving the generic pattern off such an argument cannot lose a secret:
/// its search stays inside the argument, and past the name the argument
/// holds only its `=`, quotes and value, which the name match covers
/// whole. An empty value (`password=`, `password=""`) holds nothing to
/// redact and is not a finding; neither is a credential name with no `=`.
/// The other patterns still search a credential argument.
fn kernel_cmdline_matches(cmdline: &str) -> Vec<(usize, EligibleMatch)> {
    let generic = *GENERIC_CREDENTIAL_PATTERN;
    let line_num = |pos: usize| cmdline[..pos].matches('\n').count() + 1;
    let mut matches: Vec<(usize, EligibleMatch)> = Vec::new();
    for arg in kernel_args(cmdline) {
        let raw = arg.raw_span();
        let by_name = is_credential_kernel_arg(&arg);
        for (idx, pat) in PATTERNS.iter().enumerate() {
            if by_name && idx == generic {
                continue;
            }
            for em in collect_eligible_matches(pat, arg.raw(), Some(KERNEL_CMDLINE_PATH)) {
                let start = raw.start + em.start;
                matches.push((
                    idx,
                    EligibleMatch {
                        claim: raw.start + em.claim.start..raw.start + em.claim.end,
                        start,
                        end: raw.start + em.end,
                        line_num: line_num(start),
                    },
                ));
            }
        }
        // A credential in a URL (`inst.repo=https://u:pw@host/os/`): no
        // pattern reads a password in an arbitrary URL's authority, so
        // the URL maskers find it, and it is the argument's secret as a
        // pattern match is, which [`redact_kernel_cmdline`] widens to
        // the whole value and the kargs writer then leaves out.
        for edit in url_credentials_in_line(arg.raw(), KERNEL_CMDLINE_PATH, false) {
            let span = raw.start + edit.range.start..raw.start + edit.range.end;
            matches.push((
                generic,
                EligibleMatch {
                    claim: span.clone(),
                    start: span.start,
                    end: span.end,
                    line_num: line_num(span.start),
                },
            ));
        }
        if !by_name {
            continue;
        }
        let Some(value) = arg.value_span().filter(|v| !v.is_empty()) else {
            continue;
        };
        matches.push((
            generic,
            EligibleMatch {
                claim: raw,
                start: value.start,
                end: value.end,
                line_num: line_num(value.start),
            },
        ));
    }
    dedup_overlapping_matches(&mut matches, cmdline);
    matches
}

/// Where a hinted value ends, which is what must have been replaced for the
/// hint to count as handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HintValueEnd {
    /// At the end of the kernel argument, less the double quotes around
    /// it: the kernel command line, whose arguments are separated by
    /// whitespace outside quotes ([`kernel_args`]).
    KernelArgument,
    /// At the end of the line, or at a `#` comment after whitespace: a
    /// `.env` file, where the value runs to the end of the line.
    EndOfLine,
}

impl HintValueEnd {
    /// The end that applies to content collected at `path`. Only the
    /// kernel command line is known to end a value at the end of its
    /// argument; anywhere else the conservative end is the end of the
    /// line.
    fn for_path(path: &str) -> Self {
        if path == KERNEL_CMDLINE_PATH {
            Self::KernelArgument
        } else {
            Self::EndOfLine
        }
    }
}

/// Returns true if `keyword` appears in `content` anywhere its value was
/// not replaced by this run.
///
/// Redaction keeps the key and replaces only the value, so a hint's keyword
/// (`password`, `DB_PASSWORD`, `key=`) survives a successful pass. An
/// occurrence counts as handled only when its value, past optional spacing
/// and one `=` or `:`, is a token in `issued` (one this run's registry
/// handed out) up to the next whitespace (under
/// [`HintValueEnd::KernelArgument`], to the end of the kernel argument,
/// quotes aside), and, under [`HintValueEnd::EndOfLine`], nothing but whitespace
/// or a `#` comment follows it on the line. A value that only starts with
/// a token (`REDACTED_PASSWORD_1/hunter2`, `REDACTED_PASSWORD_1
/// still-secret` in a `.env` file or inside a quoted kernel argument) or
/// is only spelled like one is the host's, and so is
/// anything else (a value left in place, a longer identifier such as
/// `tokenizer`, a comment mentioning the word); any of these leaves the
/// hint unresolved.
fn keyword_survives_with_its_value(
    content: &str,
    keyword: &str,
    issued: &HashSet<String>,
    value_end: HintValueEnd,
) -> bool {
    content.match_indices(keyword).any(|(i, _)| {
        let rest = content[i + keyword.len()..].trim_start_matches([' ', '\t']);
        let rest = rest
            .strip_prefix(['=', ':'])
            .unwrap_or(rest)
            .trim_start_matches([' ', '\t']);
        let token_end = match value_end {
            // The value runs to the end of the kernel argument it starts
            // in, which whitespace inside quotes does not end.
            HintValueEnd::KernelArgument => {
                let at = content.len() - rest.len();
                kernel_args(content)
                    .iter()
                    .find(|arg| arg.raw_span().contains(&at))
                    .map_or(0, |arg| arg.raw_span().end - at)
            }
            HintValueEnd::EndOfLine => rest.find(char::is_whitespace).unwrap_or(rest.len()),
        };
        let value = &rest[..token_end];
        let value = match value_end {
            // The double quotes around a kernel argument or its value are
            // quoting, not value: `"password=TOKEN"`, `password="TOKEN"`.
            HintValueEnd::KernelArgument => {
                let value = value.strip_prefix('"').unwrap_or(value);
                value.strip_suffix('"').unwrap_or(value)
            }
            HintValueEnd::EndOfLine => value,
        };
        if !issued.contains(value) {
            return true;
        }
        match value_end {
            HintValueEnd::KernelArgument => false,
            HintValueEnd::EndOfLine => {
                let after = &rest[token_end..];
                let line_rest = after[..after.find('\n').unwrap_or(after.len())].trim_start();
                !(line_rest.is_empty() || line_rest.starts_with('#'))
            }
        }
    })
}

/// One credential a URL credential masker found in a line: the bytes of
/// the credential alone, which [`URL_CREDENTIAL_MASK`] replaces, and its
/// finding.
struct CredentialEdit {
    range: Range<usize>,
    finding: RedactionFinding,
}

/// One edit per match of `re` in `line`, each replacing capture group 2,
/// the credential. Every match is taken, not only the first: a line can
/// hold several credentials.
fn credential_edits(re: &Regex, line: &str, finding: &RedactionFinding) -> Vec<CredentialEdit> {
    re.captures_iter(line)
        .filter_map(|caps| caps.get(2))
        .map(|m| CredentialEdit {
            range: m.range(),
            finding: finding.clone(),
        })
        .collect()
}

#[cfg(test)]
thread_local! {
    /// How many candidates [`merge_credential_edits`] has examined, so a
    /// test can hold the merge to linear work without timing it.
    static MERGE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count one step of [`merge_credential_edits`] in a test build.
fn note_merge_step() {
    #[cfg(test)]
    MERGE_STEPS.with(|n| n.set(n.get() + 1));
}

/// The credential edits of one line as one ordered, disjoint list.
///
/// `url` holds the URL maskers' edits, `key_values` the `proxy_password=`
/// values. A value that is itself one URL (`proxy_password=http://u:p@h`)
/// and holds a URL edit is that URL's credential, so it is dropped and the
/// URL keeps its user and host. Any other overlap becomes one edit over
/// the union of both ranges, never a drop: an edit is dropped only when
/// another covers all of its bytes, since dropping a partly covered one
/// shipped the bytes only it covered. The merged edit keeps the finding of
/// the edit that starts first, a URL edit before a value on a tie.
///
/// Every list is walked once in order, so the work is linear in the
/// number of edits after the sort, however densely they sit on the line.
fn merge_credential_edits(
    line: &str,
    mut url: Vec<CredentialEdit>,
    mut key_values: Vec<CredentialEdit>,
) -> Vec<CredentialEdit> {
    url.sort_by_key(|e| e.range.start);
    key_values.sort_by_key(|e| e.range.start);
    // The first URL edit that can still overlap a value: one ending at or
    // before a value's start ends before every later value's start too.
    let mut next_url = 0;
    key_values.retain(|kv| {
        note_merge_step();
        while url
            .get(next_url)
            .is_some_and(|u| u.range.end <= kv.range.start)
        {
            note_merge_step();
            next_url += 1;
        }
        let holds_url_edit = url
            .get(next_url)
            .is_some_and(|u| u.range.start < kv.range.end);
        !(holds_url_edit && URL_VALUE_RE.is_match(&line[kv.range.clone()]))
    });
    let mut edits = url;
    edits.append(&mut key_values);
    // Stable: a URL edit stays ahead of a value with the same range.
    edits.sort_by_key(|e| (e.range.start, std::cmp::Reverse(e.range.end)));
    let mut merged: Vec<CredentialEdit> = Vec::with_capacity(edits.len());
    for edit in edits {
        note_merge_step();
        match merged.last_mut() {
            Some(last) if edit.range.start < last.range.end => {
                last.range.end = last.range.end.max(edit.range.end);
            }
            _ => merged.push(edit),
        }
    }
    merged
}

/// `line` with every edit's range replaced by [`URL_CREDENTIAL_MASK`].
/// The edits are in order and do not overlap.
fn apply_credential_edits<'a>(line: &'a str, edits: &[CredentialEdit]) -> Cow<'a, str> {
    if edits.is_empty() {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut at = 0;
    for edit in edits {
        out.push_str(&line[at..edit.range.start]);
        out.push_str(URL_CREDENTIAL_MASK);
        at = edit.range.end;
    }
    out.push_str(&line[at..]);
    Cow::Owned(out)
}

/// The proxy credentials in `line`, in order: every password in a
/// `://user:password@` URL, and every `proxy_password=VALUE` value
/// ([`merge_credential_edits`] decides their overlaps).
fn proxy_credential_edits(line: &str, source_path: &str) -> Vec<CredentialEdit> {
    let (passwords, key_values) = proxy_credential_parts(line, source_path, true);
    merge_credential_edits(line, passwords, key_values)
}

/// One edit per match of `re`, a network-path regex whose group 1 is
/// [`NETWORK_PATH_CONTEXT`], replacing capture group `group` when it
/// holds anything. The empty context, the start of `line`, counts only
/// when `line` starts its content (`content_start`): an `//` comment
/// line inside a file (`//alice@example.com wrote this`) is no value.
fn network_path_edits(
    re: &Regex,
    line: &str,
    content_start: bool,
    group: usize,
    finding: &RedactionFinding,
) -> Vec<CredentialEdit> {
    re.captures_iter(line)
        .filter(|caps| content_start || caps.get(1).is_some_and(|c| !c.is_empty()))
        .filter_map(|caps| caps.get(group))
        .filter(|m| !m.is_empty())
        .map(|m| CredentialEdit {
            range: m.range(),
            finding: finding.clone(),
        })
        .collect()
}

/// The URL passwords and the `proxy_password=` values in `line`, apart,
/// each in order. A network-path reference's password counts as a URL
/// password ([`NETWORK_PATH_USER_INFO_RE`]); `content_start` is as for
/// [`network_path_edits`]. A value that is a variable or a command is taken
/// as in the pattern pass ([`credential_part`]).
fn proxy_credential_parts(
    line: &str,
    source_path: &str,
    content_start: bool,
) -> (Vec<CredentialEdit>, Vec<CredentialEdit>) {
    let finding = |remediation: &str| RedactionFinding {
        path: source_path.to_string(),
        source: "proxy_credential".into(),
        kind: RedactionKind::Inline,
        pattern: "proxy_password".into(),
        remediation: remediation.to_string(),
        line: None,
        replacement: None,
        detection_method: DetectionMethod::Pattern,
        confidence: Some(Confidence::High),
        finding_kind: Some(FindingKind::Password),
    };
    let password_finding = finding(
        "Remove embedded credentials from proxy URL; use environment-specific auth configuration",
    );
    let mut passwords = credential_edits(&PROXY_CRED_RE, line, &password_finding);
    passwords.extend(network_path_edits(
        &NETWORK_PATH_USER_INFO_RE,
        line,
        content_start,
        3,
        &password_finding,
    ));
    passwords.sort_by_key(|e| e.range.start);
    let key_value_finding = finding(
        "Remove plaintext proxy_password from DNF/Yum configuration; use repository-level auth instead",
    );
    let mut key_values = credential_edits(&PROXY_PASSWORD_KV_RE, line, &key_value_finding);
    // Only where the file's format reads a value to the end of its line,
    // as the INI end-of-line pattern is scoped: in a shell file or a
    // command, whitespace ends the value and what follows is the command,
    // which taking the rest of the line deleted.
    if value_runs_to_line_end(source_path) {
        key_values.extend(credential_edits(
            &PROXY_PASSWORD_LINE_RE,
            line,
            &key_value_finding,
        ));
    }
    key_values.retain_mut(|edit| {
        credential_part(line, Some(source_path), edit.range.clone())
            .map(|part| edit.range = part)
            .is_some()
    });
    (passwords, key_values)
}

/// The URL user names in `line`, in order and apart: every `://user@`
/// URL, every user name before a password (`://user:password@`), the
/// user name before every password a URL pattern reads
/// ([`user_name_before_password`]), and the user name of every
/// network-path reference that is a value (`url=//user@host`), where
/// `content_start` is as for [`network_path_edits`].
fn url_user_name_edits(line: &str, source_path: &str, content_start: bool) -> Vec<CredentialEdit> {
    let finding = RedactionFinding {
        path: source_path.to_string(),
        source: URL_USER_NAME_SOURCE.into(),
        kind: RedactionKind::Inline,
        pattern: "url_user_name".into(),
        remediation: "User name in a URL masked; supply it at deploy time with the URL's \
                      other credentials"
            .to_string(),
        line: None,
        replacement: None,
        detection_method: DetectionMethod::Pattern,
        confidence: Some(Confidence::High),
        finding_kind: Some(FindingKind::GenericCredential),
    };
    let mut edits = credential_edits(&URL_USER_NAME_RE, line, &finding);
    edits.extend(credential_edits(
        &URL_USER_NAME_WITH_PASSWORD_RE,
        line,
        &finding,
    ));
    for re in [&*NETWORK_PATH_USER_NAME_RE, &*NETWORK_PATH_USER_INFO_RE] {
        edits.extend(network_path_edits(re, line, content_start, 2, &finding));
    }
    // A password the URL patterns read with a space or tab in it
    // (`postgres://abc123:two words@db`), which the regexes above stop
    // short of: its user name is masked all the same.
    if SCHEME_SEPARATOR_RE.is_match(line) {
        for pat in PATTERNS.iter().filter(|p| is_url_password_pattern(p)) {
            for caps in pat.regex.captures_iter(line) {
                let (Some(whole), Some(secret)) = (caps.get(0), caps.name(SECRET_GROUP)) else {
                    continue;
                };
                if let Some(range) = user_name_before_password(line, whole.start(), secret.start())
                {
                    edits.push(CredentialEdit {
                        range,
                        finding: finding.clone(),
                    });
                }
            }
        }
    }
    // Two readers can find one user name: keep it once, as one edit
    // over every byte either found.
    edits.sort_by_key(|e| (e.range.start, std::cmp::Reverse(e.range.end)));
    let mut kept: Vec<CredentialEdit> = Vec::with_capacity(edits.len());
    for edit in edits {
        match kept.last_mut() {
            Some(last) if edit.range.start < last.range.end => {
                last.range.end = last.range.end.max(edit.range.end);
            }
            _ => kept.push(edit),
        }
    }
    kept
}

/// What a URL user name's finding names as its source.
const URL_USER_NAME_SOURCE: &str = "url_user_name";

/// Whether `pat` reads the password in a URL's user information.
fn is_url_password_pattern(pat: &SecretPattern) -> bool {
    matches!(
        pat.finding_kind,
        FindingKind::PostgresPassword
            | FindingKind::MongodbPassword
            | FindingKind::RedisPassword
            | FindingKind::JdbcPassword
    )
}

/// The user name before the password a URL pattern matched in `line`
/// from `from`, whose password starts at `password`: all of the text
/// between the match's last `://` before it and the `:` just before the
/// password, any `@` in it included, since the pattern read everything
/// up to that `:` as the user name (`postgres://abc@123:two words@db`).
/// `None` when no `:` opens the password (a JDBC match takes the whole
/// authority already), the user name is empty (`redis://:pw@`) or it
/// holds whitespace, `/`, `?` or `#`, which a pattern that read a path
/// or query as user information (`postgres://host/db?u=a:b@c`) would
/// otherwise mask as a name.
fn user_name_before_password(line: &str, from: usize, password: usize) -> Option<Range<usize>> {
    let colon = password.checked_sub(1)?;
    if line.as_bytes().get(colon) != Some(&b':') {
        return None;
    }
    let start = from
        + SCHEME_SEPARATOR_RE
            .find_iter(line.get(from..colon)?)
            .last()?
            .end();
    let name = &line[start..colon];
    let is_name = !name.is_empty()
        && !name.contains(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#'));
    is_name.then_some(start..colon)
}

/// Mask embedded credentials in a proxy URL line.
///
/// Replaces only the password segment in `://user:password@` patterns,
/// preserving the rest of the URL structure, and the value of a bare
/// `proxy_password=VALUE`. Every credential on the line is masked, each
/// with its own finding. This is a dedicated function because `PATTERNS`
/// has no rule for a password in an arbitrary URL's authority, only for
/// PostgreSQL, MongoDB, Redis and JDBC URLs, so `redact_string()`, which
/// also replaces only the secret, would not find this one.
///
/// Returns the line, borrowed when nothing matched, and one finding per
/// credential masked.
pub fn mask_proxy_credentials<'a>(
    line: &'a str,
    source_path: &str,
) -> (Cow<'a, str>, Vec<RedactionFinding>) {
    let edits = proxy_credential_edits(line, source_path);
    let masked = apply_credential_edits(line, &edits);
    (masked, edits.into_iter().map(|e| e.finding).collect())
}

/// Mask every user name in a URL's user information, whatever it looks
/// like, with no password or before one (`://user:password@`,
/// `://user:@`), whose password `mask_proxy_credentials()` masks apart.
/// Every user name on the line is masked, each with its own finding.
///
/// Returns the line, borrowed when nothing matched, and one finding per
/// user name masked.
pub fn mask_url_user_names<'a>(
    line: &'a str,
    source_path: &str,
) -> (Cow<'a, str>, Vec<RedactionFinding>) {
    let edits = url_user_name_edits(line, source_path, true);
    let masked = apply_credential_edits(line, &edits);
    (masked, edits.into_iter().map(|e| e.finding).collect())
}

/// The path the shadow pass scans the users section's shadow entries
/// under.
pub(super) const SHADOW_PATH: &str = "/etc/shadow";

/// The account databases whose rows the users section keeps beside the
/// shadow entries, and the paths their hash findings carry.
const PASSWD_PATH: &str = "/etc/passwd";
const GROUP_PATH: &str = "/etc/group";
const GSHADOW_PATH: &str = "/etc/gshadow";

/// The token kind an account row's replaced hash takes,
/// `REDACTED_SHADOWHASH_<N>`.
const SHADOW_HASH_TOKEN: &str = "shadowhash";

/// Whether `path` is the shadow pass's text, whose hashes
/// [`scan_shadow`] reports and the shadow pass in [`redact`] replaces
/// field by field. Only that pass replaces by field, so no other path is
/// one: a file whose hashes the generic pattern was kept from would ship
/// them.
fn is_shadow_path(path: &str) -> bool {
    path == SHADOW_PATH
}

/// Where a text that redaction reads comes from. It decides which line its
/// findings name: `secrets-review.md` sends a person to that line, so a
/// line counted in anything but the whole file must not be one.
#[derive(Debug, Clone, Copy)]
enum Source<'a> {
    /// The whole text of the file at this path, line for line.
    File(&'a str),
    /// The part of the file at this path that starts in the line with this
    /// number, line for line.
    From(&'a str, usize),
    /// Any other part of the file at this path, or text that is in no file,
    /// under a label.
    Extract(&'a str),
}

impl<'a> Source<'a> {
    /// The file at `path` as a scrubber rewrote it from `before` to `after`:
    /// still whole while no line break went.
    fn rewritten(path: &'a str, before: &str, after: &str) -> Self {
        if before.matches('\n').count() == after.matches('\n').count() {
            Self::File(path)
        } else {
            Self::Extract(path)
        }
    }

    fn path(self) -> &'a str {
        match self {
            Self::File(path) | Self::From(path, _) | Self::Extract(path) => path,
        }
    }

    /// The line of the file that line `number` of this text is, when known.
    fn line(self, number: usize) -> Option<i32> {
        match self {
            Self::File(_) => i32::try_from(number).ok(),
            Self::From(_, first) => i32::try_from(first + number - 1).ok(),
            Self::Extract(_) => None,
        }
    }

    /// [`scan_shadow`]'s findings when this is the shadow pass's text.
    fn shadow_findings(self, content: &str) -> Vec<RedactionFinding> {
        if !is_shadow_path(self.path()) {
            return Vec::new();
        }
        let mut findings = scan_shadow(content, self.path());
        for finding in &mut findings {
            let number = finding.line.and_then(|n| usize::try_from(n).ok());
            finding.line = number.and_then(|n| self.line(n));
        }
        findings
    }
}

/// Where a text the snapshot keeps apart from its file was read from.
struct Origin {
    /// The file, or a label when the snapshot does not say which.
    path: String,
    /// The line it starts in, when the snapshot holds the file.
    line: Option<usize>,
}

impl Origin {
    fn source(&self) -> Source<'_> {
        match self.line {
            Some(line) => Source::From(&self.path, line),
            None => Source::Extract(&self.path),
        }
    }
}

/// The lines `is_line` accepts in the configuration files whose path, with
/// its leading `/`, `is_file` accepts, in order. Ask before the config pass
/// changes their text.
fn config_lines(
    snapshot: &InspectionSnapshot,
    is_file: impl Fn(&str) -> bool,
    is_line: impl Fn(&str) -> bool,
) -> impl Iterator<Item = Origin> {
    let files = snapshot.config.iter().flat_map(|config| &config.files);
    files
        .filter(move |file| is_file(&format!("/{}", file.path.trim_start_matches('/'))))
        .flat_map(|file| file.content.lines().zip(1..).map(move |line| (file, line)))
        .filter(move |(_, (text, _))| is_line(text))
        .map(|(file, (_, number))| Origin {
            path: file.path.clone(),
            line: Some(number),
        })
}

/// Where a finding in a sudo rule says to look when no configuration file
/// holds the rule: the users section keeps rules without their file.
const SUDO_RULES: &str = "sudo rules: /etc/sudoers and /etc/sudoers.d";

/// Where each of the users section's sudo rules is from, in their order.
/// A rule is one line of its file, trimmed. Two files can hold the same
/// rule and only one be a configuration file here, so a line answers for
/// one rule: a repeat with no line of its own is reported under the label
/// and not lost as already recorded.
fn sudo_rule_origins(snapshot: &InspectionSnapshot) -> Vec<Origin> {
    let rules = snapshot.users_groups.iter().flat_map(|u| &u.sudoers_rules);
    let mut taken = HashSet::new();
    rules
        .map(|rule| {
            config_lines(snapshot, is_sudoers_file, |line| line.trim() == rule)
                .find(|at| taken.insert((at.path.clone(), at.line)))
                .unwrap_or(Origin {
                    path: SUDO_RULES.into(),
                    line: None,
                })
        })
        .collect()
}

/// Where each of the network section's proxy lines is from, in their order.
/// Each is one line of its file, trimmed; as for a sudo rule, a line of the
/// file answers for one of them.
fn proxy_origins(snapshot: &InspectionSnapshot) -> Vec<Origin> {
    let mut taken = HashSet::new();
    let entries = snapshot.network.iter().flat_map(|n| &n.proxy);
    entries
        .map(|entry| {
            let source = group_key(&entry.source);
            config_lines(
                snapshot,
                |file| file == source,
                |line| line.trim() == entry.line,
            )
            .find(|at| taken.insert((at.path.clone(), at.line)))
            .unwrap_or(Origin {
                path: entry.source.clone(),
                line: None,
            })
        })
        .collect()
}

/// Where each of `extracts` is from: the lines or elements of the file at
/// `path` that a collector copied, in the file's order. `pieces` is every
/// line or element of that kind in the file, with the number of the line it
/// starts in. An extract that none of them matches gets no line.
fn origins_in_order<'t>(
    path: &str,
    mut pieces: impl Iterator<Item = (&'t str, usize)>,
    extracts: impl Iterator<Item = &'t str>,
) -> Vec<Origin> {
    extracts
        .map(|extract| Origin {
            path: path.to_owned(),
            line: pieces
                .find(|(piece, _)| *piece == extract)
                .map(|(_, line)| line),
        })
        .collect()
}

/// A rich rule in a firewalld zone file, as the network collector copies it.
static RICH_RULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)(<rule.*?</rule>)").expect("the rich rule regex compiles"));

/// What is before a passthrough rule's arguments in firewalld's
/// `direct.xml`, for [`scan_and_redact_setting`].
const PASSTHROUGH_TAG: &str = "<passthrough>";

/// The arguments of a passthrough rule in firewalld's `direct.xml`.
static PASSTHROUGH_ARGS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<passthrough[^>]*>(.*?)</passthrough>")
        .expect("the passthrough regex compiles")
});

/// Each match of `element`'s one group in `text`, trimmed, with the number
/// of the line it starts in.
fn elements<'t>(text: &'t str, element: &'t Regex) -> impl Iterator<Item = (&'t str, usize)> {
    let (mut at, mut line) = (0, 1);
    element.captures_iter(text).map(move |found| {
        let group = found.get(1).expect("the regex has a group");
        let piece = group.as_str().trim_start();
        let start = group.end() - piece.len();
        line += text[at..start].matches('\n').count();
        at = start;
        (piece.trim_end(), line)
    })
}

/// The text of the file at `path` in the configuration section, with the
/// path as that section spells it.
fn config_text<'s>(snapshot: &'s InspectionSnapshot, path: &str) -> Option<(&'s str, &'s str)> {
    let files = snapshot.config.iter().flat_map(|config| &config.files);
    let mut files = files.map(|file| (file.path.as_str(), file.content.as_str()));
    files.find(|(held, _)| group_key(held) == path)
}

/// Where each of the network section's `/etc/hosts` lines is from.
fn hosts_origins(snapshot: &InspectionSnapshot) -> Vec<Origin> {
    let (path, text) = config_text(snapshot, HOSTS_PATH).unwrap_or((HOSTS_PATH, ""));
    let additions = snapshot.network.iter().flat_map(|n| &n.hosts_additions);
    origins_in_order(
        path,
        text.lines().map(str::trim).zip(1..),
        additions.map(String::as_str),
    )
}

/// Where the arguments of each of the network section's direct rules are
/// from.
fn direct_rule_origins(snapshot: &InspectionSnapshot) -> Vec<Origin> {
    let held = config_text(snapshot, FIREWALL_DIRECT_PATH);
    let (path, text) = held.unwrap_or((FIREWALL_DIRECT_PATH, ""));
    let rules = snapshot
        .network
        .iter()
        .flat_map(|n| &n.firewall_direct_rules);
    origins_in_order(
        path,
        elements(text, &PASSTHROUGH_ARGS),
        rules.map(|rule| rule.args.as_str()),
    )
}

/// The path findings in the timer's own file carry.
fn timer_file(timer: &SystemdTimer) -> String {
    if timer.path.is_empty() {
        format!("timer:{}", timer.name)
    } else {
        timer.path.clone()
    }
}

/// Where the value of `key` in the file at `path` is from.
fn setting_origin(
    snapshot: &InspectionSnapshot,
    path: &str,
    key: &str,
    value: &str,
) -> Option<Origin> {
    let path = format!("/{}", path.trim_start_matches('/'));
    config_lines(
        snapshot,
        move |file| file == path,
        |line| {
            line.trim()
                .strip_prefix(key)
                .and_then(|rest| rest.strip_prefix('='))
                .is_some_and(|read| read.trim() == value)
        },
    )
    .next()
}

/// Where the value of a setting in `text`, the file at `path` as read, is
/// from: its first line that opens with `key` and holds `value`.
fn setting_in(path: &str, text: &str, key: &str, value: &str) -> Origin {
    let is_setting = |line: &str| {
        let read = line.trim().strip_prefix(key);
        read.is_some_and(|read| {
            read.trim().trim_matches(['"', '\'']) == value.trim_matches(['"', '\''])
        })
    };
    Origin {
        path: path.to_owned(),
        line: text.lines().position(is_setting).map(|index| index + 1),
    }
}

/// The versionlock lists the RPM collector reads, in its order. An entry
/// does not say which one it is from.
const VERSIONLOCK_LISTS: [&str; 2] = [
    "/etc/yum/pluginconf.d/versionlock.list",
    "/etc/dnf/plugins/versionlock.list",
];

/// Where each of the RPM section's version locks is from.
fn version_lock_origins(snapshot: &InspectionSnapshot) -> Vec<Origin> {
    let locks = snapshot.rpm.iter().flat_map(|rpm| &rpm.version_locks);
    locks
        .map(|lock| {
            config_lines(
                snapshot,
                |file| VERSIONLOCK_LISTS.contains(&file),
                |line| line.trim() == lock.raw_pattern,
            )
            .next()
            .unwrap_or(Origin {
                path: VERSIONLOCK_LISTS[1].to_owned(),
                line: None,
            })
        })
        .collect()
}

/// Where the method and the type of each of the network section's
/// NetworkManager connections are from.
fn connection_origins(snapshot: &InspectionSnapshot) -> Vec<[Origin; 2]> {
    let connections = snapshot.network.iter().flat_map(|n| &n.connections);
    connections
        .map(|connection| {
            [
                ("method", &connection.method),
                ("type", &connection.conn_type),
            ]
            .map(|(key, value)| {
                setting_origin(snapshot, &connection.path, key, value).unwrap_or(Origin {
                    path: connection.path.clone(),
                    line: None,
                })
            })
        })
        .collect()
}

/// Where each source in the mount table is from: a `What=` in a `.mount`
/// unit or a drop-in of one, or the table itself.
fn mount_origins(snapshot: &InspectionSnapshot) -> Vec<Origin> {
    let mounts = snapshot.storage.iter().flat_map(|s| &s.mount_points);
    mounts
        .map(|mount| {
            config_lines(
                snapshot,
                |file| file.ends_with(".mount") || file.contains(".mount.d/"),
                |line| {
                    let source = line.trim().strip_prefix("What=");
                    source.is_some_and(|source| source.trim() == mount.source)
                },
            )
            .next()
            .unwrap_or(Origin {
                path: MOUNT_TABLE_PATH.to_owned(),
                line: None,
            })
        })
        .collect()
}

/// Where the text a timer's row copies is from.
struct TimerOrigins {
    description: Origin,
    on_calendar: Origin,
    exec_start: Origin,
}

/// Where a timer's description, schedule and command are from. The first two
/// are from the timer's own file.
fn timer_origins(snapshot: &InspectionSnapshot, timer: &SystemdTimer) -> TimerOrigins {
    let in_timer = |key, value| {
        let file = timer_file(timer);
        setting_origin(snapshot, &file, key, value).unwrap_or(Origin {
            path: file,
            line: None,
        })
    };
    TimerOrigins {
        description: in_timer("Description", &timer.description),
        on_calendar: in_timer("OnCalendar", &timer.on_calendar),
        exec_start: timer_command_origin(snapshot, timer),
    }
}

/// Where a timer's command is from: a service file beside the timer's, the
/// one of the timer's name or, for an instance, perhaps its template's. When
/// the snapshot does not say which, the origin is a label.
fn timer_command_origin(snapshot: &InspectionSnapshot, timer: &SystemdTimer) -> Origin {
    let label = || Origin {
        path: format!("timer:{}", timer.name),
        line: None,
    };
    let Some((dir, stem)) = timer
        .path
        .strip_suffix(".timer")
        .and_then(|path| path.rsplit_once('/'))
    else {
        return label();
    };
    let service = |name: &str| format!("{dir}/{name}.service");
    [service(&timer.name), service(stem)]
        .iter()
        .find_map(|path| setting_origin(snapshot, path, "ExecStart", &timer.exec_start))
        .unwrap_or_else(|| {
            if stem == timer.name {
                Origin {
                    path: service(stem),
                    line: None,
                }
            } else {
                label()
            }
        })
}

/// The findings of a text from `origin`, without those `recorded` has
/// from the file the text is a part of.
fn not_yet_recorded(
    found: Vec<RedactionFinding>,
    origin: &Origin,
    recorded: &[RedactionFinding],
) -> Vec<RedactionFinding> {
    if found.is_empty() || origin.line.is_none() {
        return found;
    }
    let key = group_key(&origin.path);
    let is_recorded = |finding: &RedactionFinding| {
        recorded.iter().any(|earlier| {
            // The sections spell a path with or without its leading `/`.
            earlier.line == finding.line
                && group_key(&earlier.path) == key
                && *earlier
                    == RedactionFinding {
                        path: earlier.path.clone(),
                        ..finding.clone()
                    }
        })
    };
    found
        .into_iter()
        .filter(|finding| !is_recorded(finding))
        .collect()
}

/// Scan the whole text of the file at `path` for secrets. Returns findings
/// for all detected patterns.
pub fn scan_content(content: &str, path: &str) -> Vec<RedactionFinding> {
    scan_text(content, Source::File(path))
}

/// [`scan_content`] for a text from `source`.
fn scan_text(content: &str, source: Source<'_>) -> Vec<RedactionFinding> {
    let path = source.path();
    let mut findings = source.shadow_findings(content);

    // Generic pattern matching: collect from all patterns, then dedup
    // overlaps. The kernel command line also finds credentials by name,
    // and other text finds dracut's credential arguments.
    let all_matches = if is_kernel_cmdline(Some(path)) {
        kernel_cmdline_matches(content)
    } else {
        content_matches(content, Some(path), |_| true)
    };
    for (pat_idx, em) in all_matches {
        findings.push(pattern_finding(&PATTERNS[pat_idx], em.line_num, source));
    }

    findings
}

/// Replace the credentials in `options`, the option list of the mount at
/// `mount_point` read from `path` ([`is_inline_mount_credential`]), and
/// return the finding for them. Every other option stays as written, and a
/// list with nothing to replace has no finding.
fn redact_mount_option_secrets(
    options: &mut String,
    path: &str,
    mount_point: &str,
    registry: &mut CounterRegistry,
) -> Option<RedactionFinding> {
    let registry = registry.begin_text();
    let mut replaced = false;
    let redacted: Vec<String> = options
        .split(',')
        .map(|option| match option.split_once('=') {
            Some((name, value)) if is_inline_mount_credential(name, value) => {
                replaced = true;
                format!("{name}={}", registry.token_for("mount_password", value))
            }
            _ => option.to_owned(),
        })
        .collect();
    if !replaced {
        return None;
    }
    *options = redacted.join(",");
    Some(RedactionFinding {
        path: path.to_string(),
        source: "mount_options".into(),
        kind: RedactionKind::Inline,
        pattern: "credential_mount_option".into(),
        remediation: format!(
            "Mount point '{mount_point}': credential in mount options. Use systemd credentials or a mount helper"
        ),
        line: None,
        replacement: None,
        detection_method: DetectionMethod::Heuristic,
        confidence: Some(Confidence::High),
        finding_kind: Some(FindingKind::GenericCredential),
    })
}

/// The credentials files the storage section names, each once per mount
/// point: `(where it is named, mount point, file)`. The mount table repeats
/// what `/etc/fstab` says, so it adds only what is not there.
fn mount_credential_files(storage: &StorageSection) -> Vec<(&'static str, String, String)> {
    let in_options = |path, mount_point: &str, options: &str| -> Vec<_> {
        options
            .split(',')
            .filter_map(|option| option.strip_prefix("credentials="))
            .filter(|file| file.starts_with('/'))
            .map(|file| (path, mount_point.to_owned(), file.to_owned()))
            .collect()
    };
    let fstab = storage.fstab_entries.iter();
    let refs = storage.credential_refs.iter();
    let table = storage.mount_points.iter();
    let mut seen = HashSet::new();
    fstab
        .flat_map(|entry| in_options(FSTAB_PATH, &entry.mount_point, &entry.options))
        .chain(refs.map(|r| (FSTAB_PATH, r.mount_point.clone(), r.credential_path.clone())))
        .chain(table.flat_map(|m| in_options(MOUNT_TABLE_PATH, &m.target, &m.options)))
        .filter(|(_, mount_point, file)| seen.insert((mount_point.clone(), file.clone())))
        .collect()
}

/// Extract a searchable keyword from a hint's reason string.
///
/// Hint reasons follow common patterns:
/// - "kernel cmdline contains sensitive parameter: rd.luks.key"
///   → extracts "rd.luks.key"
/// - "environment variable 'DB_PASSWORD' may contain a secret"
///   → extracts "DB_PASSWORD"
/// - "kernel cmdline contains key=" → extracts "key="
/// - "password detected" → extracts "password"
///
/// Returns `None` if no keyword can be extracted.
fn extract_hint_keyword(reason: &str) -> Option<String> {
    // Pattern 1: "sensitive parameter: <keyword>"
    if let Some(rest) = reason.strip_suffix('"').or(Some(reason))
        && let Some(idx) = rest.find("parameter: ")
    {
        let kw = rest[idx + "parameter: ".len()..].trim().trim_matches('"');
        if !kw.is_empty() {
            return Some(kw.to_string());
        }
    }

    // Pattern 2: "contains key=" or "contains <word>="
    if let Some(idx) = reason.find("contains ") {
        let rest = reason[idx + "contains ".len()..].trim();
        // Take the first token (up to whitespace or end)
        let token = rest.split_whitespace().next().unwrap_or(rest);
        let token = token.trim_matches('"').trim_matches('\'');
        if !token.is_empty() {
            return Some(token.to_string());
        }
    }

    // Pattern 3: "variable 'NAME'" or "variable NAME"
    if let Some(idx) = reason.find("variable ") {
        let rest = reason[idx + "variable ".len()..].trim();
        let token = rest.split_whitespace().next().unwrap_or(rest);
        let token = token.trim_matches('\'').trim_matches('"');
        if !token.is_empty() {
            return Some(token.to_string());
        }
    }

    // Pattern 4: first recognized sensitive keyword in the reason
    for kw in ["password", "secret", "token", "credential", "key="] {
        if reason.to_lowercase().contains(kw) {
            return Some(kw.to_string());
        }
    }

    None
}

/// Redact one content-bearing field in place: the pass every field of
/// host text takes. Returns the findings, and leaves `content` untouched
/// when there are none.
///
/// Every edit is found in the original text before any is applied, as
/// [`redact_snapshot_text`] finds them: the pattern pass
/// ([`pattern_edits`]) and the URL credential maskers
/// ([`url_credential_edits`]). The patterns cover a password in a URL of
/// a few schemes only, so a field without the URL pass shipped
/// `HTTPS_PROXY=https://u:secret@host` whole. Overlapping edits become
/// one, under the pattern token ([`apply_payload_edits`]). The shadow
/// pass's text ([`is_shadow_path`]) also gets its hash findings, as
/// [`scan_content`] reports them; its hashes are replaced by that pass.
fn scan_and_redact_field(
    content: &mut String,
    source: Source<'_>,
    registry: &mut CounterRegistry,
) -> Vec<RedactionFinding> {
    scan_and_redact_scrubbed_field(content, source, registry, &[])
}

/// [`scan_and_redact_field`] over the value a collector read from the
/// setting `key` (`Description=`). It is read with its key before it, as in
/// its file, where a value that opens with `#` is no comment. `key` names no
/// credential, so what is replaced is in the value.
fn scan_and_redact_setting(
    value: &mut String,
    key: &str,
    source: Source<'_>,
    registry: &mut CounterRegistry,
) -> Vec<RedactionFinding> {
    let mut line = format!("{key}{value}");
    let findings = scan_and_redact_field(&mut line, source, registry);
    *value = line.strip_prefix(key).unwrap_or(&line).to_owned();
    findings
}

/// Redact a mount source as its `What=` line in a `.mount` unit is, when it
/// is a URL or has a `=` in it (`https://h/share?token=...`). In any other
/// source a `:` ends a host name, so the keyed patterns would take the path
/// of `token:/export` for a token: those take the URL and token pass.
fn redact_mount_source(
    mount_source: &mut String,
    source: Source<'_>,
    registry: &mut CounterRegistry,
) -> Vec<RedactionFinding> {
    if mount_source.contains("://") || mount_source.contains('=') {
        scan_and_redact_setting(mount_source, "What=", source, registry)
    } else {
        redact_urls_and_tokens(mount_source, source.path(), registry)
    }
}

/// [`scan_and_redact_field`] over a field a dedicated scrubber has
/// already rewritten earlier in the same pass, writing its user
/// information placeholder at each of `written`, which the URL pass
/// skips ([`url_credential_edits`]).
fn scan_and_redact_scrubbed_field(
    content: &mut String,
    source: Source<'_>,
    registry: &mut CounterRegistry,
    written: &[Range<usize>],
) -> Vec<RedactionFinding> {
    let mut findings = source.shadow_findings(content);
    let (url_edits, unedited) = url_credential_edits(content, source, written);
    let mut edits = pattern_edits(content, source, registry, &user_name_ranges(&url_edits));
    findings.extend(unedited);
    edits.extend(url_edits);
    if !edits.is_empty() {
        let (text, kept) = apply_payload_edits(content, edits);
        *content = text;
        findings.extend(kept);
    }
    findings
}

/// The pattern pass's replacements in `content`, as edits of that text,
/// each carrying its match's finding: what [`scan_and_redact_field`]
/// replaces, its tokens minted in the same order. A match all inside one
/// of `user_names` is left to that user name's mask
/// ([`within_user_name`]).
fn pattern_edits(
    content: &str,
    source: Source<'_>,
    registry: &mut CounterRegistry,
    user_names: &[Range<usize>],
) -> Vec<PayloadEdit> {
    pattern_edits_of(content, source, registry, user_names, |_| true)
}

/// [`pattern_edits`] over the patterns `select` keeps, each keeping its
/// index in `PATTERNS` so overlaps resolve as they do over all of them.
fn pattern_edits_of(
    content: &str,
    source: Source<'_>,
    registry: &mut CounterRegistry,
    user_names: &[Range<usize>],
    select: fn(&SecretPattern) -> bool,
) -> Vec<PayloadEdit> {
    // Each call is one stored text, numbered afresh.
    let registry = registry.begin_text();
    let mut all_matches = content_matches(content, Some(source.path()), select);
    all_matches.retain(|(_, em)| !within_user_name(em, user_names));
    all_matches.sort_by_key(|item| std::cmp::Reverse(item.1.start));
    all_matches
        .into_iter()
        .map(|(pat_idx, em)| {
            let pat = &PATTERNS[pat_idx];
            let kind_label = pat.name();
            PayloadEdit {
                range: em.start..em.end,
                text: build_replacement(&em, content, registry, &kind_label),
                token: true,
                findings: vec![pattern_finding(pat, em.line_num, source)],
            }
        })
        .collect()
}

/// The ranges of the URL edits that mask a user name.
fn user_name_ranges(url_edits: &[PayloadEdit]) -> Vec<Range<usize>> {
    url_edits
        .iter()
        .filter(|e| e.findings.iter().any(|f| f.source == URL_USER_NAME_SOURCE))
        .map(|e| e.range.clone())
        .collect()
}

/// Whether the pattern match `em` replaces nothing outside one of
/// `user_names`: a token used as a URL user name
/// (`https://AKIA...@host`). The user name's mask covers it, so no token
/// is minted for it and every URL user name reads `[REDACTED]`. A token
/// there would read, to a second `redact`, as any other user name, and be
/// masked then: one pass would not be the last.
fn within_user_name(em: &EligibleMatch, user_names: &[Range<usize>]) -> bool {
    user_names
        .iter()
        .any(|u| u.start <= em.start && em.end <= u.end)
}

/// The edits the compose pass (`scrub_compose_secrets`) makes in
/// `content`, each read off its line of the original text. That pass
/// keys on its own name list and rewrites credentials in a URL of any
/// scheme. It rewrites line by line, so each line is scrubbed alone; a
/// line it only trims, or whose value is already its marker, is not an
/// edit, which keeps a secret-free compose file byte-identical. Line
/// endings are left as they are. Each edit carries a finding, which goes
/// when another pass's token stands for the value.
fn compose_scrub_edits(content: &str, source: Source<'_>) -> Vec<PayloadEdit> {
    let mut edits = Vec::new();
    let mut offset = 0;
    for (number, line) in content.split_inclusive('\n').enumerate() {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        let scrubbed = scrub_compose_secrets(body);
        if scrubbed != body && scrubbed != body.trim_end() {
            let (range, text) = line_edit(body, &scrubbed);
            edits.push(PayloadEdit {
                range: offset + range.start..offset + range.end,
                text,
                token: false,
                findings: vec![compose_secret_finding(source, number + 1)],
            });
        }
        offset += line.len();
    }
    edits
}

/// The finding for a credential on line `number` of a compose file that
/// the compose pass (`scrub_compose_secrets`) replaced.
fn compose_secret_finding(source: Source<'_>, number: usize) -> RedactionFinding {
    RedactionFinding {
        path: source.path().to_owned(),
        source: "compose_env".into(),
        kind: RedactionKind::Inline,
        pattern: "compose_secret_value".into(),
        remediation: "Move the secret out of the compose file: use a compose secret, an \
             env_file outside the image, or a systemd credential"
            .to_string(),
        line: source.line(number),
        replacement: None,
        detection_method: DetectionMethod::Pattern,
        confidence: Some(Confidence::High),
        finding_kind: Some(FindingKind::Password),
    }
}

/// Whether the file at `path` is a compose file, by its name.
fn is_compose_path(path: &str) -> bool {
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_compose_file_name)
}

/// A snapshot field that holds a whole file's text, which `redact`
/// redacts by that field's pass ([`redact_snapshot_text`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotText {
    /// An `.env` file's `content` in `non_rpm_software.env_files`.
    EnvFile,
    /// A compose file's `raw_content` in `containers.compose_files`, or its
    /// `content` in `config.files`.
    ComposeFile,
}

/// The pass `redact` runs on a `kind` field holding the text of the file
/// at `path`: the one function both `redact` and
/// [`is_redacted_copy_of`] call, so the two cannot drift apart.
///
/// Every edit is found in the original text before any is applied, so no
/// pass can hide a match from another: the pattern pass
/// ([`pattern_edits`]), the URL credential maskers
/// ([`url_credential_edits`]), which cover a password in a URL of any
/// scheme where the patterns cover a few, and for a compose file the
/// compose pass ([`compose_scrub_edits`]). Overlapping edits become one,
/// under the pattern token ([`apply_payload_edits`]). A compose pass that
/// rewrote a line before the patterns read it removed a private key's
/// `BEGIN` marker and left its body.
///
/// Every finding rides on its edit and is kept only when that edit's text
/// is what the file holds: a masker's rewrite merged into a pattern edit
/// is reported by the pattern's finding, under the token the file shows,
/// and a pattern token merged under another token is not reported, since
/// the file shows only the other.
fn redact_snapshot_text(
    kind: SnapshotText,
    content: &mut String,
    path: &str,
    registry: &mut CounterRegistry,
) -> Vec<RedactionFinding> {
    let source = Source::File(path);
    let (url_edits, mut findings) = url_credential_edits(content, source, &[]);
    let mut edits = pattern_edits(content, source, registry, &user_name_ranges(&url_edits));
    edits.extend(url_edits);
    if kind == SnapshotText::ComposeFile {
        edits.extend(compose_scrub_edits(content, source));
    }
    if !edits.is_empty() {
        let (text, kept) = apply_payload_edits(content, edits);
        *content = text;
        findings.extend(kept);
    }
    findings
}

/// `text` with each placeholder token's number taken off,
/// `REDACTED_<KIND>`: a number depends on what else the snapshot holds.
fn without_token_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for token in redaction_tokens(text.bytes()) {
        // The byte before the number is the `_` that ends the kind.
        out.push_str(&text[cursor..token.number.start - 1]);
        cursor = token.range.end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Whether `copy`, a `kind` field `redact` redacted for the file at
/// `path`, is `original` as that pass redacts it: the snapshot read the
/// same text the caller holds. Placeholder numbers are not compared,
/// since `redact` numbers them across the whole snapshot.
pub fn is_redacted_copy_of(kind: SnapshotText, path: &str, copy: &str, original: &str) -> bool {
    let mut redacted = original.to_owned();
    redact_snapshot_text(kind, &mut redacted, path, &mut CounterRegistry::default());
    without_token_numbers(&redacted) == without_token_numbers(copy)
}

/// The index in [`PATTERNS`] of the PEM private-key block pattern.
static PRIVATE_KEY_PATTERN: LazyLock<usize> = LazyLock::new(|| {
    PATTERNS
        .iter()
        .position(|pat| pat.finding_kind == FindingKind::PrivateKey)
        .expect("PATTERNS holds the private key pattern")
});

/// A private-key `BEGIN` marker, with the labels the private key pattern
/// reads.
static PRIVATE_KEY_BEGIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN\s+(?:(?:[A-Z0-9]+ )*PRIVATE KEY|PGP (?:PRIVATE|SECRET) KEY BLOCK)-----")
        .expect("the private key marker pattern compiles")
});

/// An RFC 1421 or OpenPGP armor header line in a key body:
/// `Proc-Type: 4,ENCRYPTED`, `DEK-Info: ...`, `Version: ...`.
static KEY_HEADER_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[ \t]*[A-Za-z][A-Za-z0-9-]*:[ \t]").expect("the key header pattern compiles")
});

const PEM_BEGIN: &str = "-----BEGIN";
const PEM_END: &str = "-----END";
const PEM_DASHES: &str = "-----";

/// Whether `b` is in the base64 alphabet, padding included.
fn is_base64_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
}

/// How many base64 characters `text` holds, wherever they are: key
/// material is counted in any spacing and with any separators.
fn base64_count(text: &str) -> usize {
    text.bytes().filter(|&b| is_base64_byte(b)).count()
}

/// Whether `b` may sit in a key body after a marker that nothing closes:
/// base64, a space or tab, or a backslash (a `\n` escape in a quoted
/// string).
fn is_body_byte(b: u8) -> bool {
    is_base64_byte(b) || matches!(b, b' ' | b'\t' | b'\r' | b'\\')
}

/// The 1-based line `offset` is on in `content`.
fn line_at(content: &str, offset: usize) -> usize {
    content[..offset].matches('\n').count() + 1
}

/// `range` in `content` without the whitespace at either end.
fn trimmed(content: &str, range: Range<usize>) -> Range<usize> {
    let text = &content[range.clone()];
    let start = range.start + (text.len() - text.trim_start().len());
    start..start + text.trim().len()
}

/// A private-key pattern match `em` narrowed to the text between its
/// markers, trimmed, or `None` when that text holds fewer than
/// [`CLOSED_KEY_MATERIAL_MIN`] base64 characters: no key is that small, so
/// the markers are delimiters (`{"begin":"-----BEGIN PRIVATE
/// KEY-----","end":"-----END PRIVATE KEY-----"}`). Anything else between
/// them is replaced, a key whose body is split by spaces or by other text
/// included. The match keeps its whole block as its claim, so it wins
/// over a credential inside it and takes that span too.
fn private_key_body(content: &str, em: EligibleMatch) -> Option<EligibleMatch> {
    let block = &content[em.claim.clone()];
    let after_begin =
        PEM_BEGIN.len() + block.get(PEM_BEGIN.len()..)?.find(PEM_DASHES)? + PEM_DASHES.len();
    let before_end = block.rfind(PEM_END)?;
    if before_end < after_begin
        || base64_count(&block[after_begin..before_end]) < CLOSED_KEY_MATERIAL_MIN
    {
        return None;
    }
    let body = trimmed(
        content,
        em.claim.start + after_begin..em.claim.start + before_end,
    );
    Some(EligibleMatch {
        start: body.start,
        end: body.end,
        ..em
    })
}

/// Key material after each private-key `BEGIN` marker that no block of
/// the private key pattern closes: a cut-off key, or one whose `END`
/// marker is missing. The body is the rest of the marker's line while it
/// holds only base64, spaces and backslashes, and, when that reaches the
/// line's end, each following line that holds only those or is a key
/// header. One holding [`CLOSED_KEY_MATERIAL_MIN`] base64 characters is
/// replaced; a marker standing alone, or followed by a quote or other
/// text, is not. Comment lines are read too.
fn unclosed_private_key_bodies(content: &str) -> Vec<EligibleMatch> {
    let pattern = &PATTERNS[*PRIVATE_KEY_PATTERN].regex;
    let closed: Vec<Range<usize>> = pattern.find_iter(content).map(|m| m.range()).collect();
    let mut found = Vec::new();
    for marker in PRIVATE_KEY_BEGIN.find_iter(content) {
        if closed
            .iter()
            .any(|block| block.start <= marker.start() && marker.end() <= block.end)
        {
            continue;
        }
        let mut end = marker.end();
        let first_line_end = line_break_at_or_after(content, end);
        end += content[end..first_line_end]
            .bytes()
            .position(|b| !is_body_byte(b))
            .unwrap_or(first_line_end - end);
        if end == first_line_end {
            while end < content.len() {
                let next_start = end + 1;
                let next_end = line_break_at_or_after(content, next_start).max(next_start);
                let line = &content[next_start.min(content.len())..next_end.min(content.len())];
                if line.bytes().all(is_body_byte) || KEY_HEADER_LINE.is_match(line) {
                    end = next_end.min(content.len());
                } else {
                    break;
                }
            }
        }
        let body = trimmed(content, marker.end()..end);
        if base64_count(&content[body.clone()]) >= CLOSED_KEY_MATERIAL_MIN {
            found.push(EligibleMatch {
                claim: marker.start()..body.end,
                start: body.start,
                end: body.end,
                line_num: line_at(content, marker.start()),
            });
        }
    }
    found
}

/// How many base64 characters in a row tell a cut-off key in a config file
/// from text about keys (`some data but no end marker`). A key's lines are
/// 64 characters or more. It says nothing about what a shorter run is
/// worth: key material cut off before that, or broken into shorter pieces,
/// is not found, which `docs/reference/inspector-coverage.md` states as a
/// known limit.
const UNCLOSED_KEY_RUN_MIN: usize = 24;

/// [`unclosed_private_key_bodies`] in the text of a config file, as matches
/// of the private key pattern. Comment lines are left out, as they are for
/// a closed key there.
fn unclosed_config_keys<'c>(
    content: &'c str,
    path: Option<&str>,
) -> impl Iterator<Item = (usize, EligibleMatch)> + use<'c> {
    let markers = comment_markers(path);
    let mut lines = LineCursor::new(content);
    unclosed_private_key_bodies(content)
        .into_iter()
        .filter(move |em| {
            lines.advance(em.claim.start);
            !lines.is_comment(em.claim.start, &markers)
                && em
                    .secret(content)
                    .split(|c: char| !c.is_ascii() || !is_base64_byte(c as u8))
                    .any(|run| run.len() >= UNCLOSED_KEY_RUN_MIN)
        })
        .map(|em| (*PRIVATE_KEY_PATTERN, em))
}

/// Every match a payload pass replaces in `content`, with overlaps
/// resolved: the one set both its findings and its replacements come
/// from. A private-key block keeps its markers and has the text between
/// them replaced, unless that text holds fewer base64 characters than the
/// smallest whole key ([`CLOSED_KEY_MATERIAL_MIN`]): then the markers are
/// delimiters in code or data, and the match is left out. It is left out
/// before overlaps are resolved, so a delimiter pair around a credential
/// never takes that credential's place and hides it.
fn payload_matches(content: &str, path: &str) -> Vec<(usize, EligibleMatch)> {
    let mut all: Vec<(usize, EligibleMatch)> = Vec::new();
    for (idx, pat) in PATTERNS.iter().enumerate() {
        for em in collect_eligible_matches(pat, content, Some(path)) {
            if idx == *PRIVATE_KEY_PATTERN {
                all.extend(private_key_body(content, em).map(|em| (idx, em)));
            } else {
                all.push((idx, em));
            }
        }
    }
    all.extend(
        unclosed_private_key_bodies(content)
            .into_iter()
            .map(|em| (*PRIVATE_KEY_PATTERN, em)),
    );
    all.extend(dracut_credential_matches(content));
    dedup_overlapping_matches(&mut all, content);
    all
}

/// The finding for a pattern match on line `line_num` of a text from
/// `source`, as [`scan_content`] records one.
fn pattern_finding(pat: &SecretPattern, line_num: usize, source: Source<'_>) -> RedactionFinding {
    RedactionFinding {
        path: source.path().to_string(),
        source: "pattern".into(),
        kind: RedactionKind::Inline,
        pattern: pat.name(),
        remediation: pat.remediation.to_string(),
        line: source.line(line_num),
        replacement: None,
        detection_method: pat.detection_method.clone(),
        confidence: Some(pat.confidence),
        finding_kind: Some(pat.finding_kind.clone()),
    }
}

/// One replacement in a payload's original text.
struct PayloadEdit {
    /// The bytes replaced, in the original text.
    range: Range<usize>,
    /// What replaces them.
    text: String,
    /// Whether `text` is a placeholder token from the pattern pass, rather
    /// than a masker's rewrite of the span, which keeps the bytes around
    /// the credential it masked.
    token: bool,
    /// The findings that name `text`'s placeholder: a pattern match's
    /// own, or a masker's. They are reported only when `text` is what the
    /// file ends up holding.
    findings: Vec<RedactionFinding>,
}

/// `content` with every edit applied once, and the findings of the edits
/// whose text it holds: the findings reported are exactly those whose
/// replacement is in the output. Edits that overlap become one edit over
/// all their bytes, replaced by a pattern token: a masker's rewrite keeps
/// text the pattern edit removes, so it never stands for the merged span.
/// Every byte any edit replaces is replaced. An edit whose text is not
/// written, a masker's or a second pattern token's, drops its findings,
/// which would name a placeholder the file does not hold.
fn apply_payload_edits(
    content: &str,
    mut edits: Vec<PayloadEdit>,
) -> (String, Vec<RedactionFinding>) {
    edits.sort_by_key(|e| (e.range.start, std::cmp::Reverse(e.range.end)));
    let mut merged: Vec<PayloadEdit> = Vec::new();
    for edit in edits {
        match merged.last_mut() {
            Some(last) if edit.range.start < last.range.end => {
                last.range.end = last.range.end.max(edit.range.end);
                if edit.token && !last.token {
                    last.text = edit.text;
                    last.token = true;
                    last.findings = edit.findings;
                }
            }
            _ => merged.push(edit),
        }
    }
    let mut out = String::with_capacity(content.len());
    let mut findings = Vec::new();
    let mut at = 0;
    for edit in merged {
        out.push_str(&content[at..edit.range.start]);
        out.push_str(&edit.text);
        findings.extend(edit.findings);
        at = edit.range.end;
    }
    out.push_str(&content[at..]);
    (out, findings)
}

/// The one edit that turns `line` into `masked`: the bytes between their
/// common prefix and their common suffix, on character boundaries in
/// both.
fn line_edit(line: &str, masked: &str) -> (Range<usize>, String) {
    let mut prefix = line
        .bytes()
        .zip(masked.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !(line.is_char_boundary(prefix) && masked.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let mut suffix = line
        .bytes()
        .rev()
        .zip(masked.bytes().rev())
        .take(line.len().min(masked.len()) - prefix)
        .take_while(|(a, b)| a == b)
        .count();
    while !(line.is_char_boundary(line.len() - suffix)
        && masked.is_char_boundary(masked.len() - suffix))
    {
        suffix -= 1;
    }
    (
        prefix..line.len() - suffix,
        masked[prefix..masked.len() - suffix].to_owned(),
    )
}

/// The edits that mask a credential in a URL's user information on each
/// line of `content`, as the git remote pass masks a remote: every
/// password ([`mask_proxy_credentials`]) and every user name
/// ([`mask_url_user_names`]). The generic patterns cover such a
/// password for a few schemes only. Each edit is read off the original
/// line, so it never decides what the pattern pass sees.
///
/// Each credential is its own edit, carrying its own finding
/// ([`apply_payload_edits`] keeps it only if the rewrite is written), so
/// a masker edit spans only the credential it masked and never joins two
/// pattern matches on one line. Overlapping credentials are one edit over
/// both ([`merge_credential_edits`]): a token match inside a password is
/// that password's credential and is not a second edit. A credential the
/// line already holds masked is not rewritten; its finding is returned
/// apart.
///
/// `written` holds the ranges of `content` where a scrubber earlier in
/// the same pass wrote its own placeholder for a whole user information
/// (`scrub_repo_urls`, `scrub_manifest_auth`). A credential all inside
/// one is that scrubber's, already replaced and reported, and is
/// skipped. Nothing else is: text that only reads like a placeholder
/// (`https://REDACTED_X_1@host`) is the host's, and is masked.
fn url_credential_edits(
    content: &str,
    source: Source<'_>,
    written: &[Range<usize>],
) -> (Vec<PayloadEdit>, Vec<RedactionFinding>) {
    let mut edits = Vec::new();
    let mut unedited = Vec::new();
    let mut offset = 0;
    for (number, line) in content.split_inclusive('\n').enumerate() {
        let line_number = source.line(number + 1);
        for CredentialEdit { range, finding } in
            url_credentials_in_line(line, source.path(), number == 0)
        {
            let range = offset + range.start..offset + range.end;
            if written
                .iter()
                .any(|w| w.start <= range.start && range.end <= w.end)
            {
                continue;
            }
            let finding = RedactionFinding {
                line: line_number,
                ..finding
            };
            if content[range.clone()] == *URL_CREDENTIAL_MASK {
                unedited.push(finding);
                continue;
            }
            edits.push(PayloadEdit {
                range,
                text: URL_CREDENTIAL_MASK.to_owned(),
                token: false,
                findings: vec![finding],
            });
        }
        offset += line.len();
    }
    (edits, unedited)
}

/// Every URL credential in `line`, in order and apart: each password
/// ([`mask_proxy_credentials`]) and each user name
/// ([`mask_url_user_names`]), overlaps merged
/// ([`merge_credential_edits`]). `content_start` says whether `line`
/// starts its content ([`network_path_edits`]).
fn url_credentials_in_line(line: &str, path: &str, content_start: bool) -> Vec<CredentialEdit> {
    let (mut url, key_values) = proxy_credential_parts(line, path, content_start);
    url.extend(url_user_name_edits(line, path, content_start));
    merge_credential_edits(line, url, key_values)
}

/// Mask the URL credentials in one field of host text in place
/// ([`url_credential_edits`]), and return their findings: the URL
/// maskers alone, with no pattern, for a sudoers rule, which takes it
/// after the whole pattern pass.
fn redact_url_credentials(content: &mut String, source: Source<'_>) -> Vec<RedactionFinding> {
    let (edits, mut findings) = url_credential_edits(content, source, &[]);
    if !edits.is_empty() {
        let (text, kept) = apply_payload_edits(content, edits);
        *content = text;
        findings.extend(kept);
    }
    findings
}

/// The URL pass over one field of host text that is part of `source_path`
/// and not the whole of it, in place: mask its URL
/// credentials ([`url_credential_edits`]) and replace its bearer tokens,
/// what the patterns that read any host text find
/// ([`Reach::AnyHostText`]), and return their findings. For a field
/// whose format the keyed patterns would misread (a manifest, where
/// `"token"` can be a dependency, or a mount option list, where a value ends
/// at a comma), or which a dedicated pass has already scrubbed for them.
/// Never for a field whose file the configuration section holds: that copy
/// takes every pattern, and the field would keep what it lost. A bearer
/// token is a whole credential wherever it sits, and its pattern replaces
/// the token's own bytes only, so the field keeps its syntax. Both kinds of
/// edit are read off the original text and merged as
/// [`scan_and_redact_field`] merges them.
fn redact_urls_and_tokens(
    content: &mut String,
    source_path: &str,
    registry: &mut CounterRegistry,
) -> Vec<RedactionFinding> {
    let source = Source::Extract(source_path);
    redact_urls_and(content, source, registry, &[], |pat| {
        pat.reads_any_host_text()
    })
}

/// [`redact_urls_and_tokens`] over a manifest that [`scrub_manifest_auth`]
/// has already rewritten, writing its user information placeholder at each
/// of `written`, which the URL maskers skip ([`url_credential_edits`]). A
/// credential after a flag is replaced too, since a `package.json` script
/// is a command. The key patterns are not used: `"token"` or `password`
/// there can be a dependency's name.
fn redact_scrubbed_manifest(
    content: &mut String,
    source: Source<'_>,
    registry: &mut CounterRegistry,
    written: &[Range<usize>],
) -> Vec<RedactionFinding> {
    redact_urls_and(content, source, registry, written, |pat| {
        pat.reads_any_host_text() || pat.reads_a_flag()
    })
}

/// Mask the URL credentials in `content`, but for the placeholders at
/// `written`, and replace what the patterns `select` keeps find.
fn redact_urls_and(
    content: &mut String,
    source: Source<'_>,
    registry: &mut CounterRegistry,
    written: &[Range<usize>],
    select: fn(&SecretPattern) -> bool,
) -> Vec<RedactionFinding> {
    let (url_edits, mut findings) = url_credential_edits(content, source, written);
    let mut edits = pattern_edits_of(
        content,
        source,
        registry,
        &user_name_ranges(&url_edits),
        select,
    );
    edits.extend(url_edits);
    if !edits.is_empty() {
        let (text, kept) = apply_payload_edits(content, edits);
        *content = text;
        findings.extend(kept);
    }
    findings
}

/// Redact the text of a file only the bundle holds, at `path`. Every
/// match is found in the original text, before anything is replaced, so
/// no pass can hide a match from another: the pattern matches
/// ([`payload_matches`]) and the URL credential maskers
/// ([`url_credential_edits`]), all applied once. A
/// compose file by name then takes the compose pass
/// (`scrub_compose_secrets`) over that result, which can only replace
/// more. Path-scoped format rules apply as they do to a config file.
/// Returns the redacted text and its findings, or `None` when nothing in
/// it changed.
///
/// For an unmanaged payload the snapshot holds no copy of: one it does
/// hold ships that copy instead ([`is_redacted_copy_of`]). Its tokens are
/// numbered from 1 for this file alone, so the same secret elsewhere in
/// the snapshot can carry another number.
pub fn redact_payload(content: &str, path: &str) -> Option<(String, Vec<RedactionFinding>)> {
    let mut registry = CounterRegistry::default();
    let is_compose = is_compose_path(path);
    let source = Source::File(path);
    let (url_edits, mut findings) = url_credential_edits(content, source, &[]);
    let user_names = user_name_ranges(&url_edits);
    let mut matches = payload_matches(content, path);
    matches.retain(|(_, em)| !within_user_name(em, &user_names));
    // Tokens are minted last match first, as every pattern pass mints
    // them.
    matches.sort_by_key(|item| std::cmp::Reverse(item.1.start));
    let mut edits: Vec<PayloadEdit> = matches
        .iter()
        .map(|(idx, em)| {
            let pat = &PATTERNS[*idx];
            let kind_label = pat.name();
            PayloadEdit {
                range: em.start..em.end,
                text: build_replacement(em, content, &mut registry, &kind_label),
                token: true,
                findings: vec![pattern_finding(pat, em.line_num, source)],
            }
        })
        .collect();
    edits.extend(url_edits);
    let (mut text, kept) = apply_payload_edits(content, edits);
    findings.extend(kept);
    if is_compose {
        let scrubbed = scrub_compose_secrets(&text);
        if scrubbed.matches(COMPOSE_REDACTED_MARKER).count()
            > text.matches(COMPOSE_REDACTED_MARKER).count()
        {
            // A line with a finding has its credential reported already.
            for edit in compose_scrub_edits(&text, Source::rewritten(path, content, &text)) {
                for finding in edit.findings {
                    if !findings.iter().any(|f| f.line == finding.line) {
                        findings.push(finding);
                    }
                }
            }
            text = scrubbed;
        }
    }
    (text != content).then_some((text, findings))
}

/// The target of the unmanaged symlink at `path` with its credentials
/// masked, and the finding that records leaving the link out, or `None`
/// when the content pass changes nothing in it.
///
/// `readlink` returns arbitrary bytes, so a target can be
/// `https://u:pw@host/repo`. A masked target points nowhere, so the link
/// is withheld rather than recreated with it
/// ([`PayloadRedaction::LinkTargetCredential`]); the masked text is what
/// the snapshot keeps, so the operator can see where it pointed.
///
/// [`PayloadRedaction::LinkTargetCredential`]: inspectah_core::types::nonrpm::PayloadRedaction::LinkTargetCredential
pub fn screen_link_target(path: &str, target: &str) -> Option<(String, RedactionFinding)> {
    let mut masked = target.to_owned();
    let source = Source::Extract(path);
    let findings = scan_and_redact_field(&mut masked, source, &mut CounterRegistry::default());
    if masked == target {
        return None;
    }
    let finding = RedactionFinding {
        path: path.to_owned(),
        source: "unmanaged_link_target".into(),
        kind: RedactionKind::Excluded,
        pattern: "credential_link_target".into(),
        remediation: "The symlink's target holds a credential, masked in the snapshot. \
                      Left out of the export; recreate the link at deploy time"
            .into(),
        line: None,
        replacement: None,
        detection_method: DetectionMethod::Pattern,
        confidence: Some(Confidence::High),
        finding_kind: findings.iter().find_map(|f| f.finding_kind.clone()),
    };
    Some((masked, finding))
}

/// Screen every unmanaged symlink's recorded target
/// ([`screen_link_target`]) and withhold each that holds a credential,
/// recording its finding. A no-op on a raw (`--no-redaction`) snapshot,
/// which keeps every target by design.
///
/// The unmanaged walk runs after [`redact`], so its section needs this
/// pass of its own; the scan calls it as soon as the walk returns, so
/// `--inspect-only` JSON is screened too. The bundler screens again what
/// it would recreate, its fallback `read_link` included.
pub fn redact_unmanaged_link_targets(snapshot: &mut InspectionSnapshot) {
    use inspectah_core::types::nonrpm::{FileType, PayloadRedaction};
    if matches!(snapshot.redaction_state, Some(RedactionState::Raw)) {
        return;
    }
    let Some(section) = snapshot.unmanaged_files.as_mut() else {
        return;
    };
    let mut findings = Vec::new();
    for item in &mut section.items {
        if item.file_type != FileType::Symlink || item.link_target.is_empty() {
            continue;
        }
        if let Some((masked, finding)) = screen_link_target(&item.path, &item.link_target) {
            item.link_target = masked;
            item.payload_redaction = PayloadRedaction::LinkTargetCredential;
            findings.push(finding);
        }
    }
    record_late_findings(snapshot, findings);
}

/// Leave each file the unmanaged walk withheld out of every other section.
///
/// A `.env` file, a compose file or a quadlet below `/opt` has a row of its
/// own, with its text redacted unless the scan is raw. When the file has a
/// private key in it, the walk withholds the whole file, and a withheld path
/// has no other row ([`machine_state::validate`]), as the fleet merge also
/// has it. Findings and hints about the file go with the row: the export has
/// no copy of it.
///
/// The scan calls this after the prompt that can drop the unmanaged files:
/// without them the row is all the export has of the file, and it stays.
///
/// [`machine_state::validate`]: inspectah_core::machine_state::validate
pub fn drop_rows_of_withheld_files(snapshot: &mut InspectionSnapshot) {
    let key = |path: &str| normal_path(path).unwrap_or_else(|| path.to_owned());
    let unmanaged = snapshot.unmanaged_files.iter();
    let withheld: BTreeSet<String> = unmanaged
        .flat_map(|s| &s.withheld)
        .map(|w| key(&w.path))
        .collect();
    if withheld.is_empty() {
        return;
    }

    struct RowsAt<F>(F);
    impl<F: Fn(&str) -> bool> RowVisitorMut for RowsAt<F> {
        fn rows<T: AggregateMergeable>(&mut self, _: RowKind, rows: &mut Vec<T>) {
            rows.retain(|row| !row.destination().is_some_and(&self.0));
        }
    }
    visit_rows_mut(
        snapshot,
        &mut RowsAt(|path: &str| withheld.contains(&key(path))),
    );

    snapshot
        .redaction_hints
        .retain(|hint| !withheld.contains(&key(&hint.path)));
    let listed: BTreeSet<String> = withheld.iter().cloned().map(row_path).collect();
    snapshot
        .secrets_in_place
        .retain(|row| !listed.contains(&row.path));
    let found = snapshot.redactions.len();
    let mut findings = std::mem::take(&mut snapshot.redactions);
    findings.retain(|finding| !withheld.contains(&key(&finding.path)));
    if findings.len() < found {
        settle_redaction_state(snapshot, findings);
    } else {
        snapshot.redactions = findings;
    }
}

/// Append findings recorded after `redact` ran, such as an unmanaged
/// payload's, and settle `redaction_state` again over the whole list, as
/// `redact` settles it.
pub fn record_late_findings(snapshot: &mut InspectionSnapshot, findings: Vec<RedactionFinding>) {
    if findings.is_empty() {
        return;
    }
    let mut all_findings = std::mem::take(&mut snapshot.redactions);
    all_findings.extend(findings);
    settle_redaction_state(snapshot, all_findings);
}

/// The path a sysctl runtime value is scanned under: it came from the
/// kernel's `/proc/sys` tree, not from a file.
const SYSCTL_RUNTIME_PATH: &str = "/proc/sys";

// Where a finding in a snapshot field with no file of its own says the
// field was read from.
/// `storage.fstab_entries`.
const FSTAB_PATH: &str = "/etc/fstab";
/// `storage.mount_points`, which `findmnt` reads from the mount table.
const MOUNT_TABLE_PATH: &str = "/proc/self/mountinfo";
/// `network.firewall_direct_rules`.
const FIREWALL_DIRECT_PATH: &str = "/etc/firewalld/direct.xml";
/// `network.hosts_additions`.
const HOSTS_PATH: &str = "/etc/hosts";
/// `rpm.versionlock_command_output`.
pub(crate) const VERSIONLOCK_OUTPUT_PATH: &str = "dnf versionlock list";
/// `selinux.fcontext_rules`, read from the policy store's
/// `file_contexts.local` and `file_contexts.subs`, or from `semanage
/// fcontext -l -C`.
const SELINUX_FCONTEXT_PATH: &str = "selinux:local file contexts";
/// The export directory a module's CIL is staged in, as
/// `<name>.cil`: the key its findings carry.
const SELINUX_MODULE_DIR: &str = "selinux/modules";

/// Scrub every host-text field of the sysctl section in place and return
/// the findings.
///
/// - A read file's `content` is scanned and replaced under the file's own
///   path; `redacted` records whether anything in it changed, which is
///   what makes `SysctlSection::effective()` report the file as unknown.
///   A match the config pass recorded for the same text at that path is
///   not returned again ([`Copies`]). The content is scrubbed either way.
/// - `link_target` and `OutsideLink.target` are scanned as one line under
///   the entry's path. A path is not a line systemd-sysctl parses, so a
///   change there does not set `redacted`.
/// - Each runtime value is scanned as the line `<key> = <value>` under
///   [`SYSCTL_RUNTIME_PATH`]. On any finding the value is removed from
///   `runtime` and its key recorded in `redacted_runtime`: nothing reads a
///   scrubbed remainder, so none is stored, and no token is minted for it.
///
/// File names, directories and kernel key names are not scanned, for the
/// reason `ConfigFileEntry.path` is not.
fn redact_sysctl_section(
    section: &mut SysctlSection,
    registry: &mut CounterRegistry,
    copies: &mut Copies,
) -> Vec<RedactionFinding> {
    let mut findings = Vec::new();
    for file in &mut section.files {
        let path = file.path();
        match &mut file.body {
            SysctlFileBody::Mask | SysctlFileBody::Withheld { .. } => {}
            SysctlFileBody::OutsideLink { target } => {
                findings.extend(scan_and_redact_field(
                    target,
                    Source::Extract(&path),
                    registry,
                ));
            }
            SysctlFileBody::Read {
                link_target,
                content,
                redacted,
            } => {
                if let Some(target) = link_target {
                    findings.extend(scan_and_redact_field(
                        target,
                        Source::Extract(&path),
                        registry,
                    ));
                }
                let before = content.clone();
                let content_findings =
                    scan_and_redact_field(content, Source::File(&path), registry);
                // Sticky: a later pass that changes nothing does not
                // make the file as read again.
                *redacted |= *content != before;
                findings.extend(copies.not_yet_found(&path, &before, content_findings));
            }
        }
    }

    let mut removed = Vec::new();
    section.runtime.retain(|key, value| {
        let line = format!("{} = {value}", key.as_str());
        let source = Source::Extract(SYSCTL_RUNTIME_PATH);
        let mut line_findings = scan_text(&line, source);
        // A URL credential removes the value too.
        let (url_edits, already_masked) = url_credential_edits(&line, source, &[]);
        line_findings.extend(already_masked);
        line_findings.extend(url_edits.into_iter().flat_map(|edit| edit.findings));
        if line_findings.is_empty() {
            return true;
        }
        findings.extend(line_findings.into_iter().map(|finding| RedactionFinding {
            kind: RedactionKind::Removed,
            ..finding
        }));
        removed.push(key.clone());
        false
    });
    section.redacted_runtime.extend(removed);
    section.redacted_runtime.sort();
    section.redacted_runtime.dedup();
    findings
}

/// Redact a snapshot in place, setting its `redaction_state` and populating `redactions`.
///
/// - Scans config file contents and shadow entries for secrets.
/// - High-confidence findings are auto-resolved (content redacted inline).
/// - Low-confidence findings remain unresolved → PartiallyRedacted state.
/// - If all findings are high-confidence and resolved → FullyRedacted state.
pub fn redact(snapshot: &mut InspectionSnapshot, _opts: &RedactOptions) {
    let mut all_findings: Vec<RedactionFinding> = Vec::new();
    let mut registry = CounterRegistry::default();
    let mut copies = Copies::default();
    // From the text as read: the files these extracts are lines of.
    let sudo_rule_origins = sudo_rule_origins(snapshot);
    let proxy_origins = proxy_origins(snapshot);
    let hosts_origins = hosts_origins(snapshot);
    let direct_rule_origins = direct_rule_origins(snapshot);
    let version_lock_origins = version_lock_origins(snapshot);
    let connection_origins = connection_origins(snapshot);
    let mount_origins = mount_origins(snapshot);
    let timer_origins: Vec<TimerOrigins> = snapshot
        .scheduled_tasks
        .iter()
        .flat_map(|sched| &sched.systemd_timers)
        .map(|timer| timer_origins(snapshot, timer))
        .collect();
    // Scan config file contents
    if let Some(ref mut config) = snapshot.config {
        for file in &mut config.files {
            let read = file.content.clone();
            let format_path = rpm_backup_base(&file.path).unwrap_or(&file.path);
            // The containers section holds a compose file too, and its pass
            // finds values the patterns do not. This copy ships in the image,
            // so it takes the same pass.
            if is_compose_path(format_path) {
                let found = redact_snapshot_text(
                    SnapshotText::ComposeFile,
                    &mut file.content,
                    &file.path,
                    &mut registry,
                );
                all_findings.extend(copies.not_yet_found(&file.path, &read, found));
                continue;
            }
            let mut found = Vec::new();
            let mut written = Vec::new();
            let mut source = Source::File(&file.path);
            // A `.repo` file's Configuration row holds the same URLs as
            // its repo inventory entry, and rpm's copy of one
            // (`vendor.repo.rpmsave`) is in its format but in no
            // inventory, so the file's path and not the inventory picks
            // the scrub.
            if is_repo_file_path(format_path)
                && let Some((scrubbed, at, finding)) = scrub_repo_urls(&file.content, &file.path)
            {
                source = Source::rewritten(&file.path, &file.content, &scrubbed);
                file.content = scrubbed;
                written = at;
                found.push(finding);
            }
            found.extend(scan_and_redact_scrubbed_field(
                &mut file.content,
                source,
                &mut registry,
                &written,
            ));
            all_findings.extend(copies.not_yet_found(&file.path, &read, found));
        }
    }

    // Scan each local SELinux module's CIL as file content, keyed by the
    // path both exports stage it at. A changed text is not the host's
    // policy, so the module is marked and never loaded (decision 26).
    if let Some(ref mut selinux) = snapshot.selinux {
        for module in &mut selinux.custom_modules {
            let before = module.cil.clone();
            all_findings.extend(scan_and_redact_field(
                &mut module.cil,
                Source::File(&format!("{SELINUX_MODULE_DIR}/{}.cil", module.name)),
                &mut registry,
            ));
            module.redacted |= module.cil != before;
        }
    }

    // Scan repo file contents for embedded credentials
    if let Some(ref mut rpm) = snapshot.rpm {
        for repo_file in &mut rpm.repo_files {
            let before = repo_file.content.clone();
            let mut found = Vec::new();
            let mut written = Vec::new();
            let mut source = Source::File(&repo_file.path);
            if let Some((scrubbed, at, finding)) =
                scrub_repo_urls(&repo_file.content, &repo_file.path)
            {
                source = Source::rewritten(&repo_file.path, &before, &scrubbed);
                repo_file.content = scrubbed;
                written = at;
                found.push(finding);
            }
            found.extend(scan_and_redact_scrubbed_field(
                &mut repo_file.content,
                source,
                &mut registry,
                &written,
            ));
            all_findings.extend(copies.not_yet_found(&repo_file.path, &before, found));
            repo_file
                .redaction_changed
                .extend(sections_redaction_changed(&before, &repo_file.content));
        }

        // Scan GPG key contents
        for gpg_key in &mut rpm.gpg_keys {
            let read = gpg_key.content.clone();
            let found = scan_and_redact_field(
                &mut gpg_key.content,
                Source::File(&gpg_key.path),
                &mut registry,
            );
            all_findings.extend(copies.not_yet_found(&gpg_key.path, &read, found));
        }

        // A lock is a line of a versionlock list. One that changed is no
        // package spec, so the parts read from it go too, and its line is
        // its key (`VersionLockEntry::key`).
        for (lock, origin) in rpm.version_locks.iter_mut().zip(&version_lock_origins) {
            let mut line = lock.raw_pattern.clone();
            let found = scan_and_redact_field(&mut line, origin.source(), &mut registry);
            if line != lock.raw_pattern {
                *lock = VersionLockEntry {
                    raw_pattern: line,
                    disposition: lock.disposition.clone(),
                    aggregate: lock.aggregate.take(),
                    ..Default::default()
                };
            }
            all_findings.extend(not_yet_recorded(found, origin, &all_findings));
        }

        // Command output no collector writes today; it would hold repo
        // and package text, so it takes the content pass if one does.
        if let Some(output) = rpm.versionlock_command_output.as_mut() {
            all_findings.extend(scan_and_redact_field(
                output,
                Source::Extract(VERSIONLOCK_OUTPUT_PATH),
                &mut registry,
            ));
        }
    }

    // Scan systemd drop-in contents in services section. The units
    // section's other rows hold no file content: a mount finding has no
    // copy of `What=`, which can hold a credential (the unit file's config
    // entry carries it, scrubbed by the config pass), and its
    // `mount_point` is a path, classified as an identifier.
    if let Some(ref mut services) = snapshot.units {
        for drop_in in &mut services.drop_ins {
            let read = drop_in.content.clone();
            let found = scan_and_redact_field(
                &mut drop_in.content,
                Source::File(&drop_in.path),
                &mut registry,
            );
            all_findings.extend(copies.not_yet_found(&drop_in.path, &read, found));
        }
    }

    // Scan fstab mount options and credential refs in storage section.
    // CRITICAL: Actually redact inline secrets from entry.options so they
    // don't survive into exported artifacts (snapshot JSON, audit report, HTML).
    if let Some(ref mut storage) = snapshot.storage {
        let credential_files = mount_credential_files(storage);
        for entry in &mut storage.fstab_entries {
            all_findings.extend(redact_mount_option_secrets(
                &mut entry.options,
                FSTAB_PATH,
                &entry.mount_point,
                &mut registry,
            ));
            // A mount source can be a URL (`https://u:pw@host/share` for
            // davfs, `curlftpfs#ftp://u:pw@host/`), and an option can
            // hold one; the option rule above reads credential options only.
            all_findings.extend(redact_mount_source(
                &mut entry.device,
                Source::Extract(FSTAB_PATH),
                &mut registry,
            ));
            all_findings.extend(redact_urls_and_tokens(
                &mut entry.options,
                FSTAB_PATH,
                &mut registry,
            ));
        }
        // The runtime mount table repeats each source and its options.
        // The option rule runs on its options too: what the table
        // shows depends on the filesystem, and the snapshot's protection
        // must not.
        for (mount, origin) in storage.mount_points.iter_mut().zip(&mount_origins) {
            all_findings.extend(redact_mount_option_secrets(
                &mut mount.options,
                MOUNT_TABLE_PATH,
                &mount.target,
                &mut registry,
            ));
            let found = redact_mount_source(&mut mount.source, origin.source(), &mut registry);
            all_findings.extend(not_yet_recorded(found, origin, &all_findings));
            all_findings.extend(redact_urls_and_tokens(
                &mut mount.options,
                MOUNT_TABLE_PATH,
                &mut registry,
            ));
        }
        for (path, mount_point, file) in credential_files {
            all_findings.push(RedactionFinding {
                path: path.to_string(),
                source: "credential_ref".into(),
                kind: RedactionKind::Flagged,
                pattern: "credential_file_ref".into(),
                remediation: format!(
                    "Mount point '{mount_point}': references credential file '{file}'. Ensure it is not included in snapshot"
                ),
                line: None,
                replacement: None,
                detection_method: DetectionMethod::PathBased,
                confidence: Some(Confidence::Medium),
                finding_kind: Some(FindingKind::GenericCredential),
            });
        }
    }

    // Scan the kernel cmdline in the kernelboot section
    if let Some(ref mut kernelboot) = snapshot.kernel_boot {
        // Scan cmdline for password=, key=, secret= etc.
        let cmdline_findings = scan_content(&kernelboot.cmdline, KERNEL_CMDLINE_PATH);
        if !cmdline_findings.is_empty() {
            kernelboot.cmdline = redact_kernel_cmdline(&kernelboot.cmdline, &mut registry);
            all_findings.extend(cmdline_findings);
        }

        // The sysctl section: vendor, runtime and link-read files and
        // kernel values that no other pass sees.
        if let Some(ref mut sysctl) = kernelboot.sysctl {
            let sysctl_findings = redact_sysctl_section(sysctl, &mut registry, &mut copies);
            all_findings.extend(sysctl_findings);
        }

        // The dracut, modprobe, modules-load and tuned files are
        // `config.files` entries, scanned by the config pass above —
        // which exempts comment lines, as it does for every config file.
    }

    // Each of these fields but the zone's own text is a line or an element
    // of a file the configuration section holds too, so it takes the pass
    // the file takes, and a value is gone from both.
    if let Some(ref mut network) = snapshot.network {
        // The path and name are identifiers. The other two are the rest of a
        // `method=` and a `type=` line.
        for (connection, [method, conn_type]) in
            network.connections.iter_mut().zip(&connection_origins)
        {
            for (key, value, origin) in [
                ("method=", &mut connection.method, method),
                ("type=", &mut connection.conn_type, conn_type),
            ] {
                let found = scan_and_redact_setting(value, key, origin.source(), &mut registry);
                all_findings.extend(not_yet_recorded(found, origin, &all_findings));
            }
        }
        for (entry, origin) in network.proxy.iter_mut().zip(&proxy_origins) {
            let found = scan_and_redact_field(&mut entry.line, origin.source(), &mut registry);
            all_findings.extend(not_yet_recorded(found, origin, &all_findings));
        }

        // A zone file's whole XML, a second copy of what the config pass
        // scrubs at the same path, so the two copies agree. A
        // `<description>` or a rich rule's `log prefix` is free text.
        for zone in &mut network.firewall_zones {
            let read = zone.content.clone();
            let found =
                scan_and_redact_field(&mut zone.content, Source::File(&zone.path), &mut registry);
            all_findings.extend(copies.not_yet_found(&zone.path, &read, found));
            let origins = origins_in_order(
                &zone.path,
                elements(&read, &RICH_RULE),
                zone.rich_rules.iter().map(String::as_str),
            );
            for (rule, origin) in zone.rich_rules.iter_mut().zip(&origins) {
                let found = scan_and_redact_field(rule, origin.source(), &mut registry);
                all_findings.extend(not_yet_recorded(found, origin, &all_findings));
            }
        }
        // A direct rule's arguments can carry a `--comment`.
        let rules = network.firewall_direct_rules.iter_mut();
        for (rule, origin) in rules.zip(&direct_rule_origins) {
            let found = scan_and_redact_setting(
                &mut rule.args,
                PASSTHROUGH_TAG,
                origin.source(),
                &mut registry,
            );
            all_findings.extend(not_yet_recorded(found, origin, &all_findings));
        }
        // An `/etc/hosts` line can end in a comment.
        for (line, origin) in network.hosts_additions.iter_mut().zip(&hosts_origins) {
            let found = scan_and_redact_field(line, origin.source(), &mut registry);
            all_findings.extend(not_yet_recorded(found, origin, &all_findings));
        }
    }

    // Scan container env vars for secrets: each entry is its own field,
    // with its own token numbering.
    if let Some(ref mut containers) = snapshot.containers {
        for container in &mut containers.running_containers {
            let source_path = format!("container:{}", container.name);
            for env_entry in &mut container.env {
                all_findings.extend(scan_and_redact_field(
                    env_entry,
                    Source::Extract(&source_path),
                    &mut CounterRegistry::default(),
                ));
            }
        }

        // Quadlet unit file content. This is raw systemd unit text, the
        // same thing `units.drop_ins[].content` holds and is scanned
        // for above, and it travels further than any other field here:
        // `configtree` writes it to `quadlet/<name>` and the renderer
        // emits `COPY quadlet/ /etc/containers/systemd/`, so an
        // unredacted `Environment=DB_PASSWORD=…` line is copied into the
        // built image at a path systemd reads at boot. The quadlet
        // collector emits no redaction hints either, so nothing else
        // holds the state down for it.
        for unit in &mut containers.quadlet_units {
            let source_path = if unit.path.is_empty() {
                format!("quadlet:{}", unit.name)
            } else {
                unit.path.clone()
            };
            let read = unit.content.clone();
            let found =
                scan_and_redact_field(&mut unit.content, Source::File(&source_path), &mut registry);
            all_findings.extend(copies.not_yet_found(&source_path, &read, found));

            // What the row copies out of that text.
            let image = std::iter::once(("Image=", &mut unit.image));
            let ports = unit.ports.iter_mut().map(|port| ("PublishPort=", port));
            let volumes = unit.volumes.iter_mut().map(|volume| ("Volume=", volume));
            for (key, value) in image.chain(ports).chain(volumes) {
                let origin = setting_in(&source_path, &read, key, value);
                let found = scan_and_redact_setting(value, key, origin.source(), &mut registry);
                all_findings.extend(not_yet_recorded(found, &origin, &all_findings));
            }
        }

        // Compose file content: see `redact_snapshot_text`.
        for compose in &mut containers.compose_files {
            let Some(raw) = compose.raw_content.as_mut() else {
                continue;
            };
            let read = raw.clone();
            let found =
                redact_snapshot_text(SnapshotText::ComposeFile, raw, &compose.path, &mut registry);
            all_findings.extend(copies.not_yet_found(&compose.path, &read, found));

            for service in &mut compose.images {
                let key = "image: ";
                let origin = setting_in(&compose.path, &read, key, &service.image);
                let image = &mut service.image;
                let found = scan_and_redact_setting(image, key, origin.source(), &mut registry);
                all_findings.extend(not_yet_recorded(found, &origin, &all_findings));
            }
        }

        // A Flatpak remote's URL, which the generated provisioning
        // service passes to `flatpak remote-add`. That service refuses a
        // URL that is masked or holds a placeholder, so a remote whose
        // URL held a credential becomes a FIXME there.
        for app in &mut containers.flatpak_apps {
            let source_path = format!("flatpak-remote:{}", app.remote);
            all_findings.extend(redact_urls_and_tokens(
                &mut app.remote_url,
                &source_path,
                &mut registry,
            ));
        }
    }

    // Scan scheduled task commands and service-unit content blobs for secrets.
    if let Some(ref mut sched) = snapshot.scheduled_tasks {
        // A personal crontab's whole text, variable lines included, which
        // both exports stage into the image.
        for job in &mut sched.cron_jobs {
            let path = job.host_path();
            if let Some(Crontab::Text(text)) = &mut job.crontab {
                all_findings.extend(scan_and_redact_field(
                    text,
                    Source::File(&path),
                    &mut registry,
                ));
            }
        }

        // AtJob.command fields
        for at_job in &mut sched.at_jobs {
            all_findings.extend(scan_and_redact_field(
                &mut at_job.command,
                Source::Extract(&at_job.file),
                &mut registry,
            ));
        }

        // A timer's command, description and schedule, each one line of a
        // unit file.
        // A `.timer` has no ExecStart= or Environment=, so `Description=`
        // is the line in it that carries free text, and it reaches the
        // snapshot JSON and the audit report's table.
        for (timer, from) in sched.systemd_timers.iter_mut().zip(&timer_origins) {
            for (key, value, origin) in [
                ("ExecStart=", &mut timer.exec_start, &from.exec_start),
                ("Description=", &mut timer.description, &from.description),
                ("OnCalendar=", &mut timer.on_calendar, &from.on_calendar),
            ] {
                let found = scan_and_redact_setting(value, key, origin.source(), &mut registry);
                let found = not_yet_recorded(found, origin, &all_findings);
                all_findings.extend(found);
            }
        }
    }

    // Scan non-RPM software surfaces: .env file content and git remote URLs.
    if let Some(ref mut nrs) = snapshot.non_rpm_software {
        // .env file content (reuses ConfigFileEntry with .content field)
        for env_file in &mut nrs.env_files {
            let read = env_file.content.clone();
            let found = redact_snapshot_text(
                SnapshotText::EnvFile,
                &mut env_file.content,
                &env_file.path,
                &mut registry,
            );
            all_findings.extend(copies.not_yet_found(&env_file.path, &read, found));
        }

        // Git remote URLs: scan for embedded credentials (user:pass@host
        // and the user name of every ://user@host)
        for item in &mut nrs.items {
            // Language-package manifests (requirements.txt, package.json,
            // package-lock.json, Gemfile, Gemfile.lock) carry registry URLs
            // that can embed auth credentials. Scrub them on the snapshot
            // object here rather than where each export path writes its
            // sidecar: the snapshot itself is what goes into
            // inspection-snapshot.json, the tarball, and `aggregate`, so
            // owning it in redact() is what makes every export path inherit
            // one decision instead of each one re-solving it.
            //
            // The generic regex pass is deliberately not used here: PATTERNS
            // has no `https://user:pass@host` rule (only postgres/mongodb/
            // redis/jdbc), so it would neither detect nor scrub a private
            // registry credential. scrub_manifest_auth is the authority for
            // this content.
            for (filename, content) in item.manifest_files.iter_mut() {
                let manifest_path = format!("{}/{}", item.path.trim_end_matches('/'), filename);
                let outcome = scrub_manifest_auth(filename, content);

                // Detect on the marker, not on string inequality: a
                // scrubber rebuilds the lines it handles, so the string
                // can differ without anything having been removed.
                // `scrub_url_auth` is the only operation in any of the
                // five scrubbers that removes a credential and it always
                // leaves this marker, so a rise in the marker count is
                // exactly "scrub_url_auth fired at least once." It is
                // not on its own a guarantee the manifest is clean; the
                // unlocatable report below is what covers the rest.
                if URL_AUTH_REDACTED_MARKER.find_iter(&outcome.content).count()
                    > URL_AUTH_REDACTED_MARKER.find_iter(content).count()
                {
                    all_findings.push(RedactionFinding {
                        path: manifest_path.clone(),
                        source: "manifest_auth".into(),
                        kind: RedactionKind::Inline,
                        pattern: "manifest_registry_auth".into(),
                        remediation:
                            "Remove embedded credentials from the registry URL; use a credential \
                             helper or a machine-local netrc instead of inlining them in the manifest"
                                .to_string(),
                        line: None,
                        replacement: None,
                        detection_method: DetectionMethod::Pattern,
                        confidence: Some(Confidence::High),
                        finding_kind: Some(FindingKind::Password),
                    });
                }

                // A line that matched a key and whose value the scrubber
                // could not then locate. Low confidence on purpose: the
                // state machine treats anything below High as unresolved,
                // which is what downgrades the snapshot out of
                // `FullyRedacted`. That is the whole point — the label
                // the import path trusts must stop being applied over
                // content nothing managed to examine.
                for miss in &outcome.unscrubbed {
                    all_findings.push(RedactionFinding {
                        path: manifest_path.clone(),
                        source: "manifest_auth".into(),
                        kind: RedactionKind::Flagged,
                        pattern: "manifest_value_not_located".into(),
                        remediation: format!(
                            "Line {}: the `{}` value could not be located, so it was not checked \
                             for credentials. Review this line by hand before sharing the export.",
                            miss.line, miss.key
                        ),
                        line: Some(miss.line as i32),
                        replacement: None,
                        detection_method: DetectionMethod::Heuristic,
                        confidence: Some(Confidence::Low),
                        finding_kind: Some(FindingKind::GenericCredential),
                    });
                }

                let source = Source::rewritten(&manifest_path, content, &outcome.content);
                *content = outcome.content;
                // Every other URL in the manifest: the scrubbers above
                // read their keys only, and a direct dependency
                // (`widget @ https://u:pw@host/w.whl`,
                // `"git+https://u:pw@host/w.git"`) is under none of them.
                // What they wrote is theirs, already reported. A bearer
                // token under any key (`"github_pat": "ghp_..."`) and a
                // credential after a flag in an npm script are replaced in
                // place too.
                all_findings.extend(redact_scrubbed_manifest(
                    content,
                    source,
                    &mut registry,
                    &outcome.written,
                ));
            }

            // A dependency's version is the spec as written, which can be
            // a URL (`"widget": "git+https://u:pw@host/w.git"`).
            for package in &mut item.packages {
                all_findings.extend(redact_urls_and_tokens(
                    &mut package.version,
                    &item.path,
                    &mut registry,
                ));
            }

            // No collector writes this today; if one does, it is file
            // content.
            if !item.content.is_empty() {
                all_findings.extend(scan_and_redact_field(
                    &mut item.content,
                    Source::File(&item.path),
                    &mut registry,
                ));
            }

            if !item.git_remote.is_empty() {
                let (masked, findings) = mask_proxy_credentials(&item.git_remote, &item.path);
                if !findings.is_empty() {
                    item.git_remote = masked.into_owned();
                    all_findings.extend(findings);
                }
                // Every user name: ://git@host, ://ghp_xxx@host
                let (masked, findings) = mask_url_user_names(&item.git_remote, &item.path);
                if !findings.is_empty() {
                    item.git_remote = masked.into_owned();
                    all_findings.extend(findings);
                }
                // Also run generic pattern scan for other secret patterns
                let findings = scan_text(&item.git_remote, Source::Extract(&item.path));
                if !findings.is_empty() {
                    let mut content = item.git_remote.clone();
                    let mut all_matches = content_matches(&content, Some(&item.path), |_| true);
                    all_matches.sort_by_key(|item| std::cmp::Reverse(item.1.start));
                    let registry = registry.begin_text();
                    for (pat_idx, em) in all_matches {
                        let kind_label = PATTERNS[pat_idx].name();
                        let token = registry.token_for(&kind_label, em.secret(&content));
                        content.replace_range(em.start..em.end, &token);
                    }
                    item.git_remote = content;
                    all_findings.extend(findings);
                }
            }
        }
    }

    // Scan sudoers rules for secrets via generic pattern pass.
    // Commented rules (# prefix) still need redaction — a commented-out
    // password is still a secret in the file. So a commented rule is
    // scanned without its `#` and the prefix restored after. Scanning the
    // whole rule first and the body only when that changed nothing lost
    // a password beside a GitHub token, which is found on comment lines.
    if let Some(ref mut users) = snapshot.users_groups {
        for (rule, origin) in users.sudoers_rules.iter_mut().zip(&sudo_rule_origins) {
            // Scanned as sudoers text, whose rules apply wherever it is from.
            let source = Source::Extract(SUDOERS_PATH);
            let mut found = Vec::new();
            let prefix_len = rule
                .strip_prefix('#')
                .map_or(0, |body| rule.len() - body.trim_start().len());
            let (prefix, body) = rule.split_at(prefix_len);
            if let Cow::Owned(new_body) = redact_text(body, Some(SUDOERS_PATH)) {
                found.extend(scan_text(body, source));
                *rule = format!("{prefix}{new_body}");
            }
            // A command in a rule can take a URL with a credential.
            found.extend(redact_url_credentials(rule, source));
            for finding in &mut found {
                finding.path = origin.path.clone();
                finding.line = origin.source().line(1);
            }
            all_findings.extend(not_yet_recorded(found, origin, &all_findings));
        }
    }

    // Local file context rules. A line the parser could not place keeps
    // its raw text, which the Containerfile's FIXME prints, so it takes
    // the content pass. A rule's operands are path expressions and type
    // names; the URL pass covers one that holds a URL or a bearer token,
    // and leaves a regular expression otherwise untouched.
    if let Some(ref mut selinux) = snapshot.selinux {
        for rule in &mut selinux.fcontext_rules {
            match rule {
                FcontextRule::Unparsed { raw, .. } => {
                    all_findings.extend(scan_and_redact_field(
                        raw,
                        Source::Extract(SELINUX_FCONTEXT_PATH),
                        &mut registry,
                    ));
                }
                FcontextRule::Label { spec, .. } | FcontextRule::Unlabel { spec, .. } => {
                    all_findings.extend(redact_urls_and_tokens(
                        spec,
                        SELINUX_FCONTEXT_PATH,
                        &mut registry,
                    ));
                }
                FcontextRule::Equivalence {
                    subject,
                    labeled_like,
                    ..
                } => {
                    all_findings.extend(redact_urls_and_tokens(
                        subject,
                        SELINUX_FCONTEXT_PATH,
                        &mut registry,
                    ));
                    all_findings.extend(redact_urls_and_tokens(
                        labeled_like,
                        SELINUX_FCONTEXT_PATH,
                        &mut registry,
                    ));
                }
            }
        }
    }

    // Scan shadow entries in users_groups section.
    // When preserved_credentials is true, record findings but skip the
    // actual hash replacement — the operator chose to retain credentials —
    // and the findings say so.
    let skip_shadow_redaction = snapshot.preserved_credentials;
    let hash_kind = if skip_shadow_redaction {
        RedactionKind::Kept
    } else {
        RedactionKind::Inline
    };
    if let Some(ref mut users) = snapshot.users_groups {
        // Collect scan results first, then mutate (avoids borrow conflict).
        // The shadow scan alone: a pattern would read the row of a user
        // named `token` as a credential, and nothing here replaces that.
        let scan_results: Vec<(usize, Vec<RedactionFinding>)> = users
            .shadow_entries
            .iter()
            .enumerate()
            .map(|(i, entry)| (i, Source::Extract(SHADOW_PATH).shadow_findings(entry)))
            .filter(|(_, findings)| !findings.is_empty())
            .collect();

        // The shadow entries are one file, numbered as one text.
        registry.begin_text();
        for (i, mut findings) in scan_results {
            for finding in &mut findings {
                if finding.finding_kind == Some(FindingKind::ShadowHash) {
                    finding.kind = hash_kind.clone();
                }
            }
            if !skip_shadow_redaction {
                let mut content = users.shadow_entries[i].clone();
                for finding in &findings {
                    if finding.confidence == Some(Confidence::High)
                        && finding.finding_kind == Some(FindingKind::ShadowHash)
                    {
                        // Replace the hash with a redaction token, keeping
                        // the lock-marker run before it: the account stays
                        // locked.
                        if let Some(hash) = account_row_hash(&content) {
                            let token =
                                registry.token_for(SHADOW_HASH_TOKEN, &content[hash.clone()]);
                            content.replace_range(hash, &token);
                        }
                    }
                }
                users.shadow_entries[i] = content;
            }
            all_findings.extend(findings);
        }

        // The other account rows the section keeps. The collector stores
        // `/etc/passwd` and `/etc/group` rows as it read them, so a
        // pre-shadow password hash or a group password is in them; it
        // writes `/etc/gshadow` rows with `!`, which a snapshot loaded
        // from elsewhere need not hold. Each row's password field is
        // replaced as a shadow entry's is, and nothing else in it.
        for (rows, path, kind) in [
            (&mut users.passwd_entries, PASSWD_PATH, "User"),
            (&mut users.group_entries, GROUP_PATH, "Group"),
            (&mut users.gshadow_entries, GSHADOW_PATH, "Group"),
        ] {
            registry.begin_text();
            for row in rows.iter_mut() {
                let Some(hash) = account_row_hash(row) else {
                    continue;
                };
                let name = row.split(':').next().unwrap_or_default();
                all_findings.push(RedactionFinding {
                    kind: hash_kind.clone(),
                    ..account_hash_finding(path, kind, name)
                });
                if !skip_shadow_redaction {
                    let token = registry.token_for(SHADOW_HASH_TOKEN, &row[hash.clone()]);
                    row.replace_range(hash, &token);
                }
            }
        }
    }

    // Handle SSH keys in user objects.
    // When preserved_ssh_keys is true, skip redaction — the operator chose
    // to retain SSH keys. When false, remove the ssh_keys content entirely.
    // SSH public keys are not cryptographic secrets, but they can reveal
    // server access patterns and should be handled as sensitive data.
    if let Some(ref mut users) = snapshot.users_groups {
        for user in &mut users.users {
            if user.get("ssh_keys").is_some() && !snapshot.preserved_ssh_keys {
                // Strip SSH keys when not explicitly preserved
                if let Some(user_obj) = user.as_object_mut() {
                    user_obj.remove("ssh_keys");
                }
            }
            // When preserved_ssh_keys is true, keys are intentionally
            // retained and pass through unchanged.
        }
    }

    // Build a map of path → post-redaction content so that hint resolution
    // can check whether flagged sensitive content survived the regex pass.
    let mut post_redaction_content: HashMap<String, String> = HashMap::new();
    if let Some(ref config) = snapshot.config {
        for file in &config.files {
            post_redaction_content.insert(file.path.clone(), file.content.clone());
        }
    }
    if let Some(ref rpm) = snapshot.rpm {
        for repo_file in &rpm.repo_files {
            post_redaction_content.insert(repo_file.path.clone(), repo_file.content.clone());
        }
        for gpg_key in &rpm.gpg_keys {
            post_redaction_content.insert(gpg_key.path.clone(), gpg_key.content.clone());
        }
    }
    if let Some(ref services) = snapshot.units {
        for drop_in in &services.drop_ins {
            post_redaction_content.insert(drop_in.path.clone(), drop_in.content.clone());
        }
    }
    if let Some(ref kernelboot) = snapshot.kernel_boot {
        post_redaction_content.insert("/proc/cmdline".to_string(), kernelboot.cmdline.clone());
        // After the config files above, so an `/etc` sysctl file that also
        // has a config entry keeps that entry's content in its slot.
        if let Some(ref sysctl) = kernelboot.sysctl {
            for file in &sysctl.files {
                if let SysctlFileBody::Read { content, .. } = &file.body {
                    post_redaction_content
                        .entry(file.path())
                        .or_insert_with(|| content.clone());
                }
            }
        }
    }
    if let Some(ref sched) = snapshot.scheduled_tasks {
        for job in &sched.cron_jobs {
            if let Some(Crontab::Text(text)) = &job.crontab {
                post_redaction_content.insert(job.host_path(), text.clone());
            }
        }
        for at_job in &sched.at_jobs {
            post_redaction_content.insert(at_job.file.clone(), at_job.command.clone());
        }
        // An instance timer's description shares its template's `path`
        // (the scheduled inspector records it from the template), so two
        // descriptions can hold one path with different commands. Each
        // command is kept, so a hint at the path is resolved only when its
        // keyword survives in neither.
        for timer in &sched.systemd_timers {
            post_redaction_content
                .entry(timer_file(timer))
                .and_modify(|content| {
                    content.push('\n');
                    content.push_str(&timer.exec_start);
                })
                .or_insert_with(|| timer.exec_start.clone());
        }
    }
    if let Some(ref nrs) = snapshot.non_rpm_software {
        for env_file in &nrs.env_files {
            post_redaction_content.insert(env_file.path.clone(), env_file.content.clone());
        }
        for item in &nrs.items {
            if !item.git_remote.is_empty() {
                post_redaction_content.insert(item.path.clone(), item.git_remote.clone());
            }
        }
    }

    // Convert inspector-emitted redaction hints into findings.
    // Hints represent inspector-detected content that may need redaction
    // but wasn't caught by pattern scanning (e.g., Environment=DB_KEY=value).
    //
    // HONESTY RULE (per-hint, not per-path): A high-confidence hint is
    // only "resolved" if the regex pass actually redacted THIS hint's
    // specific sensitive content. We verify by re-scanning the
    // post-redaction content at the hint's path: if scan_content still
    // finds zero regex matches AND the hint's path has no regex-sourced
    // findings, the hint is unresolved. If regex findings exist at the
    // path, we additionally check whether the hint's sensitive keyword
    // still survives in the post-redaction content — if it does, this
    // specific hint was not addressed by the regex pass.
    for hint in &snapshot.redaction_hints {
        // Suppress hints for allowlisted paths entirely — no finding,
        // no unresolved count increment, no PartiallyRedacted.
        if is_allowlisted_path(&hint.path) {
            continue;
        }

        let effective_confidence = if hint.confidence == Some(Confidence::High) {
            // Per-hint resolution: check if the hint's specific flagged
            // content still survives in the post-redaction content.
            let hint_resolved = if let Some(content) = post_redaction_content.get(&hint.path) {
                // Re-scan the redacted content. If it produces ANY regex
                // findings, the content still has secrets the regex covers.
                // But this hint is only resolved if the HINT's specific
                // sensitive content was part of what got redacted.
                //
                // Strategy: extract a keyword from the hint reason and
                // check if it still appears in the post-redaction content.
                // If the keyword survives → hint unresolved.
                let keyword = extract_hint_keyword(&hint.reason);
                if let Some(ref kw) = keyword {
                    // Every place the hint's keyword appears now carries,
                    // as its whole value, a token this run issued → the
                    // regex pass handled it.
                    !keyword_survives_with_its_value(
                        content,
                        kw,
                        &registry.issued,
                        HintValueEnd::for_path(&hint.path),
                    )
                } else {
                    // No extractable keyword — fall back to checking if
                    // ANY regex finding exists at this path.
                    all_findings
                        .iter()
                        .any(|f| f.source != "inspector_hint" && f.path == hint.path)
                }
            } else {
                // No post-redaction content available at this path →
                // the hint's path was never scanned → unresolved.
                false
            };

            if hint_resolved {
                Some(Confidence::High)
            } else {
                // The hint's secret was NOT regex-redacted → unresolved.
                Some(Confidence::Medium)
            }
        } else {
            hint.confidence
        };

        all_findings.push(RedactionFinding {
            path: hint.path.clone(),
            source: "inspector_hint".into(),
            kind: RedactionKind::Flagged,
            pattern: "inspector_hint".into(),
            remediation: hint.reason.clone(),
            line: None,
            replacement: None,
            detection_method: DetectionMethod::Heuristic,
            confidence: effective_confidence,
            finding_kind: Some(FindingKind::GenericCredential),
        });
    }

    settle_redaction_state(snapshot, all_findings);
}

/// Set `redaction_state` from `all_findings` and store them as the
/// snapshot's `redactions`.
fn settle_redaction_state(snapshot: &mut InspectionSnapshot, all_findings: Vec<RedactionFinding>) {
    let unresolved: Vec<&RedactionFinding> = all_findings
        .iter()
        .filter(|f| f.confidence != Some(Confidence::High))
        .collect();

    let config_hash = format!("{:x}", all_findings.len()); // simple hash for now
    let redacted_by = format!("inspectah {}", env!("CARGO_PKG_VERSION"));

    let unresolved_count = unresolved.len() as u32;
    let unresolved_hints: Vec<RedactionHint> = unresolved
        .iter()
        .map(|f| RedactionHint {
            path: f.path.clone(),
            reason: f.remediation.clone(),
            confidence: f.confidence,
        })
        .collect();

    if snapshot.sensitive_snapshot {
        // Operator chose to retain sensitive material — always SensitiveRetained.
        snapshot.redaction_state = Some(RedactionState::SensitiveRetained {
            redacted_by,
            config_hash,
            unresolved_count,
            unresolved_hints,
        });
    } else if all_findings.is_empty() || unresolved.is_empty() {
        // Nothing to redact, or all findings auto-resolved → fully clean
        snapshot.redaction_state = Some(RedactionState::FullyRedacted {
            redacted_by,
            config_hash,
        });
    } else {
        // Some findings need operator triage
        snapshot.redaction_state = Some(RedactionState::PartiallyRedacted {
            redacted_by,
            config_hash,
            unresolved_count,
            unresolved_hints,
        });
    }

    snapshot.redactions = all_findings;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redaction::patterns::COMMAND_MAX;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
    use inspectah_core::types::users::UserGroupSection;

    // -- scan_content tests (plan steps 1-3 + 5) --

    #[test]
    fn test_detect_private_key() {
        let content = "-----BEGIN RSA PRIVATE KEY-----\nMIIEpA...\n-----END RSA PRIVATE KEY-----\n";
        let findings = scan_content(content, "/etc/ssl/private/key.pem");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].finding_kind, Some(FindingKind::PrivateKey));
    }

    #[test]
    fn test_detect_password_in_config() {
        let content = "db_password = s3cretP@ss\n";
        let findings = scan_content(content, "/etc/myapp/config");
        assert!(!findings.is_empty());
    }

    #[test]
    fn test_shadow_locked_not_flagged() {
        let content = "root:!!:19000:0:99999:7:::\nnobody:*:19000:0:99999:7:::\n";
        let findings = scan_content(content, "/etc/shadow");
        // !! = locked, * = disabled -> neither is a secret
        assert!(
            findings.is_empty(),
            "locked/disabled accounts must not be flagged"
        );
    }

    #[test]
    fn test_shadow_hash_is_flagged() {
        let content = "admin:$6$rounds=65536$salt$hash...:19000:0:99999:7:::\n";
        let findings = scan_content(content, "/etc/shadow");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].finding_kind, Some(FindingKind::ShadowHash));
    }

    #[test]
    fn test_shadow_empty_produces_low_confidence_finding() {
        let content = "nobody::19000:0:99999:7:::\n";
        let findings = scan_content(content, "/etc/shadow");
        // Empty password field MUST produce a low-confidence finding -- not silence.
        assert_eq!(
            findings.len(),
            1,
            "empty shadow must produce exactly one finding"
        );
        assert_eq!(findings[0].finding_kind, Some(FindingKind::NoPassword));
        assert_eq!(findings[0].confidence, Some(Confidence::Low));
    }

    // -- Cow<str> zero-copy test (plan step 6) --

    #[test]
    fn test_cow_no_clone_when_clean() {
        let clean = "no secrets here";
        let result = redact_string(clean);
        // Cow::Borrowed means no allocation
        assert!(matches!(result, Cow::Borrowed(_)));
    }

    #[test]
    fn test_cow_owned_when_secret_present() {
        let dirty = "password = hunter2";
        let result = redact_string(dirty);
        assert!(matches!(result, Cow::Owned(_)));
        assert!(!result.contains("hunter2"));
    }

    // -- Counter registry determinism --

    #[test]
    fn test_counter_same_value_same_token() {
        let mut reg = CounterRegistry::default();
        let t1 = reg.token_for("password", "hunter2");
        let t2 = reg.token_for("password", "hunter2");
        assert_eq!(t1, t2, "same secret value must produce same token");
    }

    #[test]
    fn test_counter_different_values_different_tokens() {
        let mut reg = CounterRegistry::default();
        let t1 = reg.token_for("password", "hunter2");
        let t2 = reg.token_for("password", "p@ssw0rd");
        assert_ne!(t1, t2, "different values must produce different tokens");
    }

    // -- Snapshot-level redaction tests (plan steps 4-5) --

    fn test_snapshot_with_empty_shadow() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            shadow_entries: vec![
                "root:!!:19000:0:99999:7:::".to_string(),
                "nobody::19000:0:99999:7:::".to_string(), // empty password
            ],
            ..Default::default()
        });
        snap
    }

    fn test_snapshot_with_known_secrets() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/myapp/config".to_string(),
                content: "db_password = s3cretP@ss\n".to_string(),
                ..Default::default()
            }],
        });
        snap
    }

    #[test]
    fn test_partially_redacted_with_guaranteed_unresolved() {
        // Fixture contains an empty-password shadow entry -> low-confidence finding
        // that cannot be auto-resolved without operator triage.
        let mut snapshot = test_snapshot_with_empty_shadow();
        redact(
            &mut snapshot,
            &RedactOptions {
                sensitivity: Sensitivity::Default,
            },
        );
        // UNCONDITIONAL assertion -- not gated on "if unresolved happen to exist"
        match &snapshot.redaction_state {
            Some(RedactionState::PartiallyRedacted {
                unresolved_count, ..
            }) => {
                assert!(*unresolved_count > 0, "empty shadow must remain unresolved");
            }
            other => panic!("expected PartiallyRedacted, got {other:?}"),
        }
    }

    #[test]
    fn test_fully_redacted_when_all_resolved() {
        let mut snapshot = test_snapshot_with_known_secrets();
        redact(
            &mut snapshot,
            &RedactOptions {
                sensitivity: Sensitivity::Default,
            },
        );
        match &snapshot.redaction_state {
            Some(RedactionState::FullyRedacted { redacted_by, .. }) => {
                assert!(redacted_by.contains("inspectah"));
            }
            other => panic!("expected FullyRedacted, got {other:?}"),
        }
    }

    #[test]
    fn test_redact_populates_findings() {
        let mut snapshot = test_snapshot_with_known_secrets();
        redact(&mut snapshot, &RedactOptions::default());
        assert!(
            !snapshot.redactions.is_empty(),
            "redactions vec must contain findings"
        );
    }

    #[test]
    fn test_redact_modifies_content_inline() {
        let mut snapshot = test_snapshot_with_known_secrets();
        redact(&mut snapshot, &RedactOptions::default());
        let config = snapshot.config.as_ref().unwrap();
        assert!(
            !config.files[0].content.contains("s3cretP@ss"),
            "secret must be redacted from config content"
        );
        assert!(
            config.files[0].content.contains("REDACTED_"),
            "redacted content must contain token"
        );
    }

    /// The `[server]` section of the `rhsm.conf` that subscription-manager
    /// ships on RHEL: the proxy credential keys are present with empty values.
    const STOCK_RHSM_CONF: &str = "\
# Red Hat Subscription Manager Configuration File:

# Unified Entitlement Platform Configuration
[server]
# Server hostname:
hostname = subscription.rhsm.redhat.com

# Server prefix:
prefix = /subscription

# Server port:
port = 443

# Set to 1 to disable certificate validation:
insecure = 0

# an http proxy server to use
proxy_hostname =

# The scheme to use for the proxy when updating repo definitions, if needed
# e.g. http or https
proxy_scheme = http

# port for http proxy server
proxy_port =

# user name for authenticating to an http proxy, if needed
proxy_user =

# password for basic http proxy auth, if needed
proxy_password =

# host/domain suffix blocklist for proxy, if needed
no_proxy =

[rhsm]
# Content base URL:
baseurl = https://cdn.redhat.com
";

    /// Keys of every `key = value` line in INI text, in order. Panics on a
    /// line that is not blank, a `#`/`;` comment, a `[section]` header or a
    /// line with a non-empty key before `=`: the line a match that ran
    /// across a newline left behind. It is not a model of `configparser`:
    /// it does not check that assignments sit inside a section, reject
    /// duplicate options, or accept `:` delimiters and continuation lines.
    /// Pair it with a byte comparison of the lines redaction should not
    /// touch.
    fn assignment_keys(text: &str) -> Vec<String> {
        let mut keys = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
                continue;
            }
            if t.starts_with('[') && t.ends_with(']') {
                continue;
            }
            let key = t
                .split_once('=')
                .map(|(k, _)| k.trim())
                .filter(|k| !k.is_empty())
                .unwrap_or_else(|| panic!("line {} is not valid INI: {line:?}", n + 1));
            keys.push(key.to_string());
        }
        keys
    }

    #[test]
    fn test_redact_leaves_stock_rhsm_conf_parseable() {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/rhsm/rhsm.conf".to_string(),
                content: STOCK_RHSM_CONF.to_string(),
                ..Default::default()
            }],
        });
        redact(&mut snap, &RedactOptions::default());
        let out = &snap.config.as_ref().unwrap().files[0].content;
        assert_eq!(
            assignment_keys(out),
            assignment_keys(STOCK_RHSM_CONF),
            "redaction must keep every key line of rhsm.conf"
        );
        assert_eq!(
            out, STOCK_RHSM_CONF,
            "an empty credential value is not a secret: nothing to redact"
        );
    }

    #[test]
    fn test_credential_value_redaction_stays_on_its_line() {
        // A set value is still redacted, and only on its own line: the
        // blank line and comment after it survive.
        let content = "proxy_password = hunter2\n\n# host/domain suffix blocklist\nno_proxy =\n";
        let out = redact_string(content);
        assert!(!out.contains("hunter2"), "set value must be redacted");
        assert!(
            out.ends_with("\n\n# host/domain suffix blocklist\nno_proxy =\n"),
            "lines after the match must be untouched, got {out:?}"
        );
    }

    #[test]
    fn test_key_value_redaction_keeps_key_delimiter_and_spacing() {
        let wg_key = "A".repeat(43) + "=";
        let cases: Vec<(String, String)> = vec![
            (
                "DB_PASSWORD=x".into(),
                "DB_PASSWORD=REDACTED_PASSWORD_1".into(),
            ),
            (
                "proxy_password = hunter2".into(),
                "proxy_password = REDACTED_PASSWORD_1".into(),
            ),
            (
                "API_TOKEN: abc".into(),
                "API_TOKEN: REDACTED_PASSWORD_1".into(),
            ),
            (
                "Environment=API_TOKEN=abc".into(),
                "Environment=API_TOKEN=REDACTED_PASSWORD_1".into(),
            ),
            (
                "      POSTGRES_PASSWORD: pg123".into(),
                "      POSTGRES_PASSWORD: REDACTED_PASSWORD_1".into(),
            ),
            (
                "secret\t=\tabc".into(),
                "secret\t=\tREDACTED_PASSWORD_1".into(),
            ),
            ("psk=s3cretpsk".into(), "psk=REDACTED_WIFIPSK_1".into()),
            (
                "wpa-psk = s3cretpsk".into(),
                "wpa-psk = REDACTED_WIFIPSK_1".into(),
            ),
            (
                format!("PrivateKey = {wg_key}"),
                "PrivateKey = REDACTED_WIREGUARDKEY_1".into(),
            ),
            (
                "jdbc:mysql://db:3306/app?user=u&password=s3cret&ssl=1".into(),
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1".into(),
            ),
            (
                "aws_access_key_id = AKIAABCDEFGHIJKLMNOP\nregion = x".into(),
                "aws_access_key_id = REDACTED_AWSKEY_1\nregion = x".into(),
            ),
        ];
        for (input, want) in &cases {
            assert_eq!(redact_string(input), want.as_str(), "input {input:?}");
        }
    }

    #[test]
    fn test_redacted_rhsm_conf_keeps_proxy_password_key() {
        let content = STOCK_RHSM_CONF.replace("proxy_password =\n", "proxy_password = hunter2\n");
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/rhsm/rhsm.conf".to_string(),
                content: content.clone(),
                ..Default::default()
            }],
        });
        redact(&mut snap, &RedactOptions::default());
        let out = &snap.config.as_ref().unwrap().files[0].content;
        assert!(!out.contains("hunter2"), "the value must be redacted");
        assert_eq!(
            assignment_keys(out),
            assignment_keys(&content),
            "redaction must keep every key line of rhsm.conf"
        );
        for (got, want) in out.lines().zip(content.lines()) {
            if want == "proxy_password = hunter2" {
                assert_eq!(got, "proxy_password = REDACTED_PASSWORD_1");
            } else {
                assert_eq!(got, want, "only the proxy_password line changes");
            }
        }
        assert_eq!(out.lines().count(), content.lines().count());
    }

    #[test]
    fn test_hint_keyword_is_handled_only_where_its_value_is_a_token() {
        let mut registry = CounterRegistry::default();
        registry.token_for("password", "a");
        registry.token_for("password", "b");
        // (content, keyword, survives to the end of the line, survives to
        // the end of the kernel argument)
        let cases = [
            (
                "proxy_password = REDACTED_PASSWORD_1",
                "password",
                false,
                false,
            ),
            (
                "DB_PASSWORD=REDACTED_PASSWORD_2",
                "DB_PASSWORD",
                false,
                false,
            ),
            (
                "DB_PASSWORD=REDACTED_PASSWORD_2 # rotated",
                "DB_PASSWORD",
                false,
                false,
            ),
            (
                "DB_PASSWORD=REDACTED_PASSWORD_2 \t\r\nnext=1",
                "DB_PASSWORD",
                false,
                false,
            ),
            ("access_key=REDACTED_PASSWORD_1", "key=", false, false),
            // On the kernel command line `ro` is the next parameter; in a
            // `.env` file it is more of the value.
            (
                "quiet password=REDACTED_PASSWORD_1 ro",
                "password",
                true,
                false,
            ),
            ("password: files", "password", true, true),
            ("rd.luks.key=/path/to/key", "rd.luks.key", true, true),
            ("tokenizer = REDACTED_PASSWORD_1", "token", true, true),
            (
                "# password for basic http proxy auth",
                "password",
                true,
                true,
            ),
            (
                "a_password = REDACTED_PASSWORD_1\nb_password = left",
                "password",
                true,
                true,
            ),
            // A token followed by more of the value is not a replacement.
            ("DB_KEY=REDACTED_PASSWORD_1/hunter2", "DB_KEY", true, true),
            (
                "DB_KEY=REDACTED_PASSWORD_1:still-secret",
                "DB_KEY",
                true,
                true,
            ),
            ("password=REDACTED_PASSWORD_1&ssl=1", "password", true, true),
            (
                "DB_KEY=REDACTED_PASSWORD_1 still-secret",
                "DB_KEY",
                true,
                false,
            ),
            // Kernel argument quoting around a token is not more value.
            (
                "ro \"rd.iscsi.password=REDACTED_PASSWORD_1\" quiet",
                "rd.iscsi.password",
                true,
                false,
            ),
            (
                "ro rd.iscsi.password=\"REDACTED_PASSWORD_1\"",
                "rd.iscsi.password",
                true,
                false,
            ),
            (
                "ro \"rd.iscsi.password=REDACTED_PASSWORD_1 bravo\"",
                "rd.iscsi.password",
                true,
                true,
            ),
            // Spelled like a token, but this run never issued it.
            ("DB_KEY=REDACTED_PASSWORD_3", "DB_KEY", true, true),
            ("DB_KEY=REDACTED_COMPANY_2026", "DB_KEY", true, true),
        ];
        for (content, kw, to_line_end, to_arg_end) in cases {
            for (end, survives) in [
                (HintValueEnd::EndOfLine, to_line_end),
                (HintValueEnd::KernelArgument, to_arg_end),
            ] {
                assert_eq!(
                    keyword_survives_with_its_value(content, kw, &registry.issued, end),
                    survives,
                    "{kw:?} in {content:?} under {end:?}"
                );
            }
        }
        assert_eq!(
            HintValueEnd::for_path(KERNEL_CMDLINE_PATH),
            HintValueEnd::KernelArgument
        );
        assert_eq!(
            HintValueEnd::for_path("opt/app/.env"),
            HintValueEnd::EndOfLine
        );
    }

    #[test]
    fn test_key_keeping_path_still_applies_false_positive_filters() {
        for input in [
            "password: files",
            "passwd: files sss",
            "password=files",
            "password: sufficient",
            "password=pam_unix.so",
            "password: FILES",
        ] {
            assert_eq!(
                redact_string(input),
                input,
                "a known NSS/PAM token is not a secret: {input:?}"
            );
            assert!(
                scan_content(input, "/etc/nsswitch.conf").is_empty(),
                "no finding for {input:?}"
            );
        }
    }

    #[test]
    fn test_uri_redaction_stays_on_its_line() {
        for nl in ["\n", "\r\n"] {
            // A password-less URI followed later by an `x: y@z` line is
            // not a credential, and nothing changes.
            let input =
                format!("url = postgres://db.example.com/app{nl}contact: ops@example.com{nl}");
            assert_eq!(redact_string(&input), input.as_str(), "{input:?}");

            // The line before a JDBC credential survives byte for byte,
            // and the credential is reported once, as JDBC.
            let first = "primary=jdbc:mysql://db/one";
            let input = format!("{first}{nl}secondary=jdbc:mysql://db/two?password=hunter2{nl}");
            let out = redact_string(&input).into_owned();
            assert_eq!(
                out,
                format!("{first}{nl}secondary=jdbc:mysql://REDACTED_JDBCPASSWORD_1{nl}"),
                "{input:?}"
            );
            let kinds: Vec<Option<FindingKind>> = scan_content(&input, "/etc/app.conf")
                .into_iter()
                .map(|f| f.finding_kind)
                .collect();
            assert_eq!(kinds, vec![Some(FindingKind::JdbcPassword)], "{input:?}");
        }
    }

    #[test]
    fn test_a_match_inside_another_patterns_claim_is_still_redacted() {
        // The PostgreSQL match runs from `postgres:` to the `@`, so its
        // whole match contains the AWS key id used as the user name, which
        // is outside its secret. Deciding overlaps on whole matches would
        // let the PostgreSQL match swallow the AWS match and ship the key.
        let input = "postgres://AKIAABCDEFGHIJKLMNOP:pw@db";
        let out = redact_string(input);
        assert_eq!(
            out,
            "postgres://REDACTED_AWSKEY_1:REDACTED_POSTGRESPASSWORD_1@db"
        );
        let mut kinds: Vec<Option<FindingKind>> = scan_content(input, "/etc/app.conf")
            .into_iter()
            .map(|f| f.finding_kind)
            .collect();
        kinds.sort_by_key(|k| format!("{k:?}"));
        assert_eq!(
            kinds,
            vec![
                Some(FindingKind::AwsKey),
                Some(FindingKind::PostgresPassword)
            ],
            "one finding per secret"
        );
    }

    #[test]
    fn test_overlap_winner_absorbs_the_losers_secret() {
        let content = "0123456789abcdefghij";
        let em = |claim: Range<usize>, secret: Range<usize>| EligibleMatch {
            claim,
            start: secret.start,
            end: secret.end,
            line_num: 1,
        };
        // The larger claim wins; the smaller one's secret runs past the
        // winner's on the right, a third one's on the left, and a fourth
        // overlaps nothing.
        let mut matches = vec![
            (1, em(8..14, 12..18)),
            (0, em(0..20, 10..15)),
            (2, em(6..12, 7..11)),
            (3, em(18..20, 19..20)),
        ];
        dedup_overlapping_matches(&mut matches, content);
        let got: Vec<(usize, Range<usize>, &str)> = matches
            .iter()
            .map(|(p, em)| (*p, em.start..em.end, em.secret(content)))
            .collect();
        assert_eq!(got, vec![(0, 7..18, "789abcdefgh"), (3, 19..20, "j")]);
    }

    /// A candidate can overlap two kept secrets that do not overlap each
    /// other. All of them become one span, whichever side the winner is on
    /// and however long the chain of bridges is.
    #[test]
    fn test_a_bridge_between_kept_secrets_merges_all_of_them() {
        let em = |claim: Range<usize>, secret: Range<usize>| EligibleMatch {
            claim,
            start: secret.start,
            end: secret.end,
            line_num: 1,
        };
        type Case = (
            &'static str,
            Vec<(usize, EligibleMatch)>,
            Vec<(usize, Range<usize>)>,
        );
        let cases: Vec<Case> = vec![
            (
                "winner left of the bridge",
                vec![
                    (0, em(0..30, 2..5)),
                    (1, em(0..20, 8..11)),
                    (2, em(0..10, 4..9)),
                ],
                vec![(0, 2..11)],
            ),
            (
                "winner right of the bridge",
                vec![
                    (0, em(0..30, 8..11)),
                    (1, em(0..20, 2..5)),
                    (2, em(0..10, 4..9)),
                ],
                vec![(0, 2..11)],
            ),
            (
                "one bridge across three kept secrets",
                vec![
                    (0, em(0..30, 12..15)),
                    (1, em(0..25, 2..5)),
                    (2, em(0..20, 7..10)),
                    (3, em(0..5, 4..13)),
                    (4, em(0..3, 20..22)),
                ],
                vec![(0, 2..15), (4, 20..22)],
            ),
            (
                "a chain of bridges across four kept secrets",
                vec![
                    (0, em(0..35, 15..18)),
                    (1, em(0..34, 0..3)),
                    (2, em(0..33, 5..8)),
                    (3, em(0..32, 10..13)),
                    (4, em(0..12, 2..6)),
                    (5, em(0..11, 12..16)),
                    (6, em(0..10, 7..11)),
                ],
                vec![(0, 0..18)],
            ),
        ];
        for (name, mut matches, want) in cases {
            dedup_overlapping_matches(&mut matches, &"x".repeat(40));
            let got: Vec<(usize, Range<usize>)> = matches
                .iter()
                .map(|(p, em)| (*p, em.start..em.end))
                .collect();
            assert_eq!(got, want, "{name}");
        }
    }

    /// The two host strings that first showed a bridge: each has a match
    /// overlapping two secrets that were kept separately, and merging them
    /// in the wrong order panicked on every public path.
    #[test]
    fn test_a_match_bridging_two_secrets_is_redacted_on_every_path() {
        let cases = [
            (
                "db_password=postgres://u:a token=b@abcdefghijklmnopqrstuvwxyz",
                "db_password=REDACTED_PASSWORD_1",
                &["a token=b", "abcdefghijklmnopqrstuvwxyz"][..],
            ),
            (
                "postgres://longusername:token=a@redis://:b longsecret@h",
                "postgres://longusername:REDACTED_POSTGRESPASSWORD_1@h",
                &["token=a", "b longsecret", "redis"][..],
            ),
        ];
        for (input, want, secrets) in cases {
            assert_eq!(redact_string(input), want);
            assert_eq!(scan_content(input, "/etc/app.conf").len(), 1, "{input:?}");

            // `redact` also masks every URL user name, which the pattern
            // pass alone leaves.
            let mut snap = config_snapshot("/etc/app/app.conf", input);
            redact(&mut snap, &RedactOptions::default());
            assert_eq!(
                snap.config.as_ref().unwrap().files[0].content,
                mask_url_user_names(want, "").0
            );
            let written = serde_json::to_string(&snap).unwrap();
            for secret in secrets {
                assert!(!written.contains(secret), "{secret:?} in {written}");
            }
            assert!(matches!(
                snap.redaction_state,
                Some(RedactionState::FullyRedacted { .. })
            ));
        }
    }

    /// Fragments of every URI and key pattern, each carrying the marker
    /// `zq` only where a secret goes, so that joining them at random
    /// builds the overlaps and bridges that hand-picked cases miss.
    const PROP_PIECES: &[&str] = &[
        "password=zqa",
        "token=zqb",
        "postgres://u:zqc",
        "redis://:zqd",
        "mongodb://u:zqe@h",
        "jdbc:mysql://u:zqf@db/app?password=zqg",
        "AKIAABCDEFGHIJKLMNOP",
        "psk=zqh",
        "password=\"zqj\"",
        "secret='zqk'",
        "\"token\": \"zql\"",
        "password: \"zqm zqn\"",
        "secret='zqo zqp'",
        "@h",
        "zqi",
    ];
    const PROP_SEPARATORS: &[&str] = &["", " ", "&", "@", ":", "\n", "\"", "'", ">", "<"];
    const PROP_MARKER: &str = "zq";
    /// A bridge needs a few pieces in a particular order. At the default
    /// 256 cases this test missed the merge panic in most runs; at this
    /// count it found it in most. The named bridge tests are the
    /// deterministic guard.
    const PROP_CASES: u32 = 10_000;

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(PROP_CASES))]

        /// Over random joins of the pieces above: matching and redaction
        /// never panic, the kept spans are disjoint and cover every
        /// eligible secret, and every marker inside an eligible secret is
        /// gone from the output while every other marker is still there.
        #[test]
        fn prop_redaction_covers_every_captured_secret_without_panicking(
            parts in proptest::collection::vec(
                (0..PROP_PIECES.len(), 0..PROP_SEPARATORS.len()),
                1..6,
            )
        ) {
            let input: String = parts
                .iter()
                .map(|&(p, s)| format!("{}{}", PROP_PIECES[p], PROP_SEPARATORS[s]))
                .collect();

            let mut matches: Vec<(usize, EligibleMatch)> = Vec::new();
            for (idx, pat) in PATTERNS.iter().enumerate() {
                for em in collect_eligible_matches(pat, &input, None) {
                    matches.push((idx, em));
                }
            }
            let secrets: Vec<Range<usize>> =
                matches.iter().map(|(_, em)| em.start..em.end).collect();
            dedup_overlapping_matches(&mut matches, &input);
            for pair in matches.windows(2) {
                proptest::prop_assert!(pair[0].1.end <= pair[1].1.start, "{input:?}");
            }
            for s in &secrets {
                proptest::prop_assert!(
                    matches.iter().any(|(_, em)| em.start <= s.start && s.end <= em.end),
                    "secret {s:?} of {input:?} is not covered"
                );
            }

            let outside = input
                .match_indices(PROP_MARKER)
                .filter(|(i, m)| {
                    !secrets.iter().any(|s| *i < s.end && s.start < i + m.len())
                })
                .count();
            let out = redact_string(&input);
            proptest::prop_assert_eq!(
                out.matches(PROP_MARKER).count(),
                outside,
                "{:?} -> {:?}",
                input,
                out
            );
            scan_content(&input, "/etc/app.conf");
        }
    }

    /// Every eligible secret of `pat` in `content` as the unbounded search
    /// finds them: each match searched for from the previous secret's
    /// start, with no skipping and no cap. Slow on purpose; it is the
    /// reference the bounded search in `collect_eligible_matches` must
    /// cover.
    fn unbounded_eligible_secrets(
        pat: &SecretPattern,
        content: &str,
        path: Option<&str>,
    ) -> Vec<Range<usize>> {
        let markers = comment_markers(path);
        let mut secrets = Vec::new();
        let mut pos = 0;
        while pos <= content.len() {
            let Some(caps) = pat.regex.captures_at(content, pos) else {
                break;
            };
            let whole = caps.get(0).unwrap();
            let secret = caps.name(SECRET_GROUP).unwrap_or(whole);
            let mut lines = LineCursor::new(content);
            let headers_kept = path.is_some_and(is_repo_file_path);
            if let Some(em) = eligible_match(
                pat,
                content,
                &caps,
                path,
                &markers,
                headers_kept,
                &mut lines,
            ) {
                secrets.push(em.start..em.end);
            }
            pos = if secret.start() > whole.start() {
                secret.start()
            } else if whole.end() > whole.start() {
                whole.end()
            } else {
                whole.end()
                    + content[whole.end()..]
                        .chars()
                        .next()
                        .map_or(1, char::len_utf8)
            };
        }
        secrets
    }

    /// Asserts that the bounded search replaces every byte the unbounded
    /// one would, pattern by pattern. Returns true when it replaces exactly
    /// those bytes.
    fn assert_bounded_search_covers_unbounded(content: &str, path: Option<&str>) -> bool {
        let mut exact = true;
        for (idx, pat) in PATTERNS.iter().enumerate() {
            let mut bounded = vec![false; content.len()];
            for em in collect_eligible_matches(pat, content, path) {
                bounded[em.start..em.end].fill(true);
            }
            let mut unbounded = vec![false; content.len()];
            for s in unbounded_eligible_secrets(pat, content, path) {
                unbounded[s].fill(true);
            }
            for (b, (&u, &k)) in unbounded.iter().zip(&bounded).enumerate() {
                assert!(
                    !u || k,
                    "pattern {idx}: byte {b} of {content:?} is not covered"
                );
            }
            exact &= bounded == unbounded;
        }
        exact
    }

    /// Keys packed into one value make every key's secret the rest of the
    /// line, so resuming the search at each secret found thousands of
    /// matches and copied each one's text: about 3.5 GiB for
    /// `password=password=...x` under the collector's 256 KiB limit (fixed
    /// in fa7a0d75). Each input here is under that limit and must come out
    /// fully redacted, by `redact_string()` and by `redact()`, with a
    /// handful of matches kept.
    ///
    /// The bound is on work, not time: a wall-clock limit failed on a
    /// loaded machine. [`SEARCHED_BYTES`] is a conservative search budget:
    /// every search [`collect_eligible_matches`] starts, hit or miss, is
    /// charged the whole rest of the input from where it starts, since a
    /// regex can read past the match it returns. One pass over an input of
    /// `L` bytes is `L`. Per pattern and line the collector starts at most:
    ///
    /// - one search for the match it keeps, whose secret runs to the end of
    ///   the line or of the value;
    /// - [`MAX_REDUNDANT_RESCANS_PER_LINE`] searches for keys nested in
    ///   that value that add nothing, after which the rest of the line is
    ///   replaced without searching;
    /// - one search after that, which finds nothing or a match past the
    ///   ones before.
    ///
    /// That is today's `4 + 2`, and `PASSES_PER_PATTERN` pins it as the
    /// literal 6, not as an expression of the production cap: raising the
    /// cap must come with an explicit decision to raise this budget. Each
    /// call over all patterns is held to `PATTERNS.len() * 6 * L`.
    /// Measured, the worst pattern uses 5 passes, on the last two inputs.
    /// Resuming at every secret instead starts one search per key, 15,000
    /// to 32,768 here, so the quadratic search exceeds the budget by three
    /// orders of magnitude, not by a margin a slow machine could cross.
    ///
    /// What this proves is narrow: the collector's search work on these
    /// fixtures. It does not guard regex constant factors, the helper
    /// scans around the search, allocation, or the steps after the
    /// collector; the kept-match limit bounds what those steps receive,
    /// not how long they take.
    ///
    /// The last two values stop before the end of the line, so the keys
    /// inside them are each searched until the per-line bound replaces the
    /// rest of the line: ` zqtail` is replaced too, which is accepted.
    #[test]
    fn test_dense_repeated_keys_redact_in_bounded_time() {
        const COLLECTOR_LIMIT: usize = 256 * 1024;
        const MAX_KEPT: usize = 2;
        const PASSES_PER_PATTERN: usize = 6;
        fn searched_bytes<T>(run: impl FnOnce() -> T) -> (T, usize) {
            SEARCHED_BYTES.with(|n| n.set(0));
            let out = run();
            (out, SEARCHED_BYTES.with(|n| n.get()))
        }
        let cases = [
            (
                "password=".repeat(29_000) + "x",
                "password=REDACTED_PASSWORD_1",
                "password=password=",
            ),
            (
                "token=x&".repeat(32_768),
                "token=REDACTED_PASSWORD_1",
                "x&token=x",
            ),
            (
                "{".to_string() + &"\"password\":\"zq\",".repeat(15_000) + "\"zqtail\":1}",
                "{\"password\":REDACTED_PASSWORD_1",
                "zq",
            ),
            (
                "jdbc:mysql://".repeat(20_000) + "u:zq@db/zqtail",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                "zq",
            ),
            (
                "password=".repeat(29_000) + "zq zqtail",
                "password=REDACTED_PASSWORD_1",
                "zq",
            ),
            (
                "jdbc:mysql://".repeat(20_000) + "u:zq@db zqtail",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                "zq",
            ),
        ];
        for (input, want, probe) in cases {
            let name = format!("{}... ({} bytes)", &input[..20], input.len());
            assert!(
                input.len() <= COLLECTOR_LIMIT,
                "{name}: {} bytes",
                input.len()
            );
            let per_pattern = PASSES_PER_PATTERN * input.len();
            let per_call = PATTERNS.len() * per_pattern;

            let mut kept = 0;
            for (idx, pat) in PATTERNS.iter().enumerate() {
                let (found, read) = searched_bytes(|| collect_eligible_matches(pat, &input, None));
                assert!(
                    read <= per_pattern,
                    "{name}: pattern {idx} read {read} bytes, bound {per_pattern}"
                );
                kept += found.len();
            }
            assert!(kept <= MAX_KEPT, "{name}: kept {kept} matches");

            let (redacted, read) = searched_bytes(|| redact_string(&input));
            assert!(read <= per_call, "{name}: redact_string read {read} bytes");
            assert_eq!(redacted, want, "{name}");

            let mut snap = config_snapshot("/etc/app/app.conf", &input);
            let ((), read) = searched_bytes(|| redact(&mut snap, &RedactOptions::default()));
            assert!(read <= per_call, "{name}: redact read {read} bytes");
            assert_eq!(
                snap.config.as_ref().unwrap().files[0].content,
                want,
                "{name}"
            );
            let written = serde_json::to_string(&snap).unwrap();
            assert!(!written.contains(probe), "{name}: {probe:?} survived");
            assert!(matches!(
                snap.redaction_state,
                Some(RedactionState::FullyRedacted { .. })
            ));
        }
    }

    /// A YAML block list under the collector's size limit costs a pattern
    /// no more passes than [`test_dense_repeated_keys_redact_in_bounded_time`]
    /// allows one: a run of flags with one value at its end, and one value
    /// of many words. So does a list of `name:` and `value:` entries, and a
    /// JSON list with an item on each line.
    #[test]
    fn a_long_block_list_is_read_in_bounded_work() {
        const PASSES_PER_PATTERN: usize = 6;
        let flags = "- --password\n".repeat(20_000);
        let words = "zq ".repeat(80_000);
        let names = "- name: PASSWORD\n".repeat(15_000);
        let entries = "- name: LOG\n  value: x\n".repeat(10_000);
        let strings = "  \"--password\",\n".repeat(15_000);
        let blank = " \n".repeat(60_000);
        for (input, want) in [
            (
                format!("[\n{strings}  \"zq\"\n]"),
                format!("[\n{strings}  \"REDACTED_PASSWORD_1\"\n]"),
            ),
            (
                format!("[\"--password\"{blank},{blank}\"zq\"]"),
                format!("[\"--password\"{blank},{blank}\"REDACTED_PASSWORD_1\"]"),
            ),
            (
                format!("{names}  value: zq\n"),
                format!("{names}  value: REDACTED_PASSWORD_1\n"),
            ),
            (
                format!("{entries}- name: PASSWORD\n  value: {words}zq\n"),
                format!("{entries}- name: PASSWORD\n  value: REDACTED_PASSWORD_1\n"),
            ),
            (
                format!("{flags}- zq\n"),
                format!("{flags}- REDACTED_PASSWORD_1\n"),
            ),
            (
                format!("- --password\n- {words}zq\n"),
                "- --password\n- REDACTED_PASSWORD_1\n".to_string(),
            ),
        ] {
            for (idx, pat) in PATTERNS.iter().enumerate() {
                SEARCHED_BYTES.with(|n| n.set(0));
                collect_eligible_matches(pat, &input, None);
                let read = SEARCHED_BYTES.with(|n| n.get());
                assert!(
                    read <= PASSES_PER_PATTERN * input.len(),
                    "pattern {idx} read {read} bytes of {}",
                    input.len()
                );
            }
            assert!(redact_string(&input) == want);
        }
    }

    /// A formatted list of flags and their values takes no more passes than
    /// the same list on one line, whether its values go or stay.
    #[test]
    fn a_formatted_list_is_read_in_the_work_of_a_minified_one() {
        for value in ["zq", "$PW"] {
            let minified = format!("\"--password\",\"{value}\",").repeat(5_000);
            let formatted = minified.replace(',', ",\n  ");
            for (idx, pat) in PATTERNS.iter().enumerate() {
                let passes = |list: &str| {
                    SEARCHED_BYTES.with(|n| n.set(0));
                    collect_eligible_matches(pat, list, None);
                    SEARCHED_BYTES.with(|n| n.get()).div_ceil(list.len())
                };
                let (many_lines, one_line) = (passes(&formatted), passes(&minified));
                assert!(
                    many_lines <= one_line + 1,
                    "pattern {idx} takes {many_lines} passes of {value} on lines, {one_line} on one"
                );
            }
        }
    }

    /// On one dense line, reading the command or variable after a key costs
    /// no more than its byte limit for each key, those that never close too.
    /// The rest of the work is that of the same line with plain values.
    #[test]
    fn commands_on_a_dense_line_are_read_in_bounded_work() {
        const KEYS_ON_LINE: usize = 5_000;
        for piece in [
            "password=$(a b) ",
            "password=$(cat f) ",
            "password=${PW} ",
            "${password:?x} ",
            "password=$(a ",
            "password=`a ",
            "password=\"$(a ",
        ] {
            let commands = piece.repeat(KEYS_ON_LINE);
            let plain = commands.replace(['$', '`'], "z");
            for (idx, pat) in PATTERNS.iter().enumerate() {
                let read = |line: &str| {
                    SEARCHED_BYTES.with(|n| n.set(0));
                    collect_eligible_matches(pat, line, None);
                    SEARCHED_BYTES.with(|n| n.get())
                };
                let (read_commands, read_plain) = (read(&commands), read(&plain));
                assert!(
                    read_commands <= read_plain + KEYS_ON_LINE * COMMAND_MAX,
                    "pattern {idx} read {read_commands} bytes of {piece:?} and {read_plain} of plain values"
                );
            }
        }
    }

    /// The per-line bound and the skip over a covered line replace at
    /// least what an unbounded search would, at every chain length on
    /// either side of the bound, after a comment marker, and with the line
    /// continuing past the value or on the next line. Below the bound they
    /// replace exactly what it would.
    #[test]
    fn test_bounded_search_covers_what_an_unbounded_one_finds() {
        let units = [
            "password=",
            "token=x&",
            "\"password\":\"zq\",",
            "jdbc:mysql://",
            "postgres://u:",
            "secret='zq'",
            "password=\"zq ",
        ];
        let ends = [
            "zq",
            "u:zq@h",
            "zq tail",
            "zq\npassword=zq",
            "zq \t",
            "zq\r\nx",
        ];
        let path = Some("/etc/app/app.conf");
        for unit in units {
            for n in 1..=(MAX_REDUNDANT_RESCANS_PER_LINE * 2 + 3) {
                for end in ends {
                    for lead in ["", "# ", "a=1 "] {
                        let input = format!("{lead}{}{end}", unit.repeat(n));
                        let exact = assert_bounded_search_covers_unbounded(&input, path);
                        assert!(
                            exact || n > MAX_REDUNDANT_RESCANS_PER_LINE,
                            "{input:?} replaced more than an unbounded search"
                        );
                    }
                }
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(PROP_CASES))]

        /// Over long random joins of the pieces, long enough to pass the
        /// per-line bound, the bounded search replaces every byte the
        /// unbounded one would.
        #[test]
        fn prop_bounded_search_covers_what_an_unbounded_one_finds(
            parts in proptest::collection::vec(
                (0..PROP_PIECES.len(), 0..PROP_SEPARATORS.len()),
                1..40,
            )
        ) {
            let input: String = parts
                .iter()
                .map(|&(p, s)| format!("{}{}", PROP_PIECES[p], PROP_SEPARATORS[s]))
                .collect();
            assert_bounded_search_covers_unbounded(&input, None);
        }
    }

    /// A value spelled like a token is redacted like any other: the
    /// spelling does not show the engine wrote it. A second pass over
    /// redacted output therefore reports the tokens again. When it meets
    /// the same matches in the same order, as here, it rewrites each token
    /// to itself and the text does not change. That is this input's
    /// property, not a guarantee; the test after this one shows inputs
    /// where it does not hold.
    #[test]
    fn test_second_pass_rewrites_each_token_to_itself() {
        let input = "DB_PASSWORD=x\npsk=abc\npostgres://u:pw@db/app\n\
                     access_key=AKIAABCDEFGHIJKLMNOP\ntoken=y\nsecret=x\n";
        let once = redact_string(input).into_owned();
        assert_eq!(redact_string(&once), once.as_str());
        assert_eq!(
            scan_content(&once, "/etc/app.conf").len(),
            scan_content(input, "/etc/app.conf").len(),
            "every token is found again: {once:?}"
        );

        let mut snap = config_snapshot("/etc/app/a.conf", input);
        snap.config.as_mut().unwrap().files.push(ConfigFileEntry {
            path: "/etc/app/b.conf".to_string(),
            content: "password=y\npassword=z\n".to_string(),
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());
        let first = snap.config.clone();
        redact(&mut snap, &RedactOptions::default());
        assert_eq!(snap.config, first, "a second snapshot pass changes no text");
    }

    /// No production path runs a second pass, and a second pass is not
    /// guaranteed to return the same text. A token sits in a context the
    /// host's value did not have, and patterns can match it differently
    /// there: the generic `\S+` value runs from the token on through an
    /// `@db` the first pass left, and a JDBC URL reduced to its scheme has
    /// no `@` or `password=` left to be found. A second pass can change the
    /// text around a token and can report fewer findings; it never brings
    /// a secret back, as it only replaces.
    #[test]
    fn test_a_second_pass_is_not_guaranteed_to_return_the_same_text() {
        // (input, first pass, second pass, findings on the first pass's output)
        let cases = [
            (
                "password=postgres://u:p w@db",
                "password=REDACTED_PASSWORD_1@db",
                "password=REDACTED_PASSWORD_1",
                1,
            ),
            (
                "jdbc:mysql://u:pw@db/app?password=x",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                0,
            ),
        ];
        for (input, first, second, refound) in cases {
            let once = redact_string(input).into_owned();
            assert_eq!(once, first, "{input:?}");
            assert_eq!(redact_string(&once), second, "{input:?}");
            assert_eq!(
                scan_content(&once, "/etc/app.conf").len(),
                refound,
                "{once:?}"
            );
        }
    }

    #[test]
    fn test_redact_scans_repo_file_content() {
        use inspectah_core::types::rpm::{RepoFile, RpmSection};
        let mut snapshot = InspectionSnapshot::new();
        snapshot.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: "/etc/yum.repos.d/custom.repo".into(),
                content: "password = s3cretP@ss\nbaseurl=https://repo.example.com/\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        redact(&mut snapshot, &RedactOptions::default());
        let rpm = snapshot.rpm.as_ref().unwrap();
        assert!(
            !rpm.repo_files[0].content.contains("s3cretP@ss"),
            "password in repo file must be redacted"
        );
        assert!(
            rpm.repo_files[0].content.contains("REDACTED_"),
            "repo file content must contain redaction token"
        );
        assert!(
            !snapshot.redactions.is_empty(),
            "redactions must contain findings from repo file"
        );
    }

    /// A `.repo` file's `[section]` header whose id dnf accepts is spared
    /// only the generic `key: value` pattern, which reads a COPR id's
    /// `token:` as a credential key, in the repo inventory and in its
    /// Configuration row; the values under it are still searched. A
    /// bracketed line that is not a repo id, and every other detector on a
    /// line that is, are searched as on any line, so a token in one is
    /// replaced. Another file's lines are searched whole.
    #[test]
    fn test_redact_spares_only_a_repo_id_header_from_the_generic_pattern() {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        use inspectah_core::types::rpm::{RepoFile, RpmSection};
        // `(header, kept as written, the secret it holds)`.
        let headers = [
            ("[copr:copr.fedorainfracloud.org:token:vendor]", true, ""),
            ("  [vendor-9.x_86_64:token:a]  ", true, ""),
            ("[{\"token\":\"tulip17\"}]", false, "tulip17"),
            ("  [password=hunter2]  ", false, "hunter2"),
            ("[api_key: k1 token:t2 secret=s3 token=tok5]", false, "tok5"),
            ("[AKIAIOSFODNN7EXAMPLE]", false, "AKIAIOSFODNN7EXAMPLE"),
        ];
        for (header, kept, secret) in headers {
            let content = format!("{header}\nbaseurl=https://v.example/\npassword=orchid92\n");
            for path in [
                "/etc/yum.repos.d/vendor.repo",
                "etc/yum.repos.d//vendor.repo",
            ] {
                let mut snapshot = InspectionSnapshot::new();
                snapshot.rpm = Some(RpmSection {
                    repo_files: vec![RepoFile {
                        path: path.into(),
                        content: content.clone(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    }],
                    ..Default::default()
                });
                snapshot.config = Some(ConfigSection {
                    files: vec![ConfigFileEntry {
                        path: path.into(),
                        content: content.clone(),
                        ..Default::default()
                    }],
                    ..Default::default()
                });
                redact(&mut snapshot, &RedactOptions::default());
                for (what, got) in [
                    (
                        "repo",
                        &snapshot.rpm.as_ref().unwrap().repo_files[0].content,
                    ),
                    (
                        "config",
                        &snapshot.config.as_ref().unwrap().files[0].content,
                    ),
                ] {
                    assert_eq!(
                        got.starts_with(&format!("{header}\n")),
                        kept,
                        "{what} {path}: {got}"
                    );
                    assert!(!got.contains("orchid92"), "{what} {path}: {got}");
                    if !kept {
                        assert!(!got.contains(secret), "{what} {path}: {got}");
                    }
                }
            }
        }
        // Not a `.repo` file dnf reads: its lines are searched whole.
        let other = redact_string("[token:vendor]\n");
        assert_ne!(other, "[token:vendor]\n");
    }

    /// No secret that spans lines in a `.repo` file takes a repo-id
    /// header line: the parts of the secret on either side are replaced,
    /// the header and its line breaks stay, and no byte of the secret
    /// survives. A bracketed line that is no repo id goes with the secret,
    /// and a `.repo` file is recorded with the sections whose definition
    /// the pass changed. Another file's span is replaced whole.
    #[test]
    fn test_no_multi_line_secret_takes_a_repo_id_header() {
        use inspectah_core::types::repo::SectionId;
        use inspectah_core::types::rpm::{RepoFile, RpmSection};
        const KEY: (&str, &str) = (
            "-----BEGIN RSA PRIVATE KEY-----",
            "-----END RSA PRIVATE KEY-----",
        );
        // `(what, content, headers kept, sections recorded changed)`.
        let cases: Vec<(&str, String, Vec<&str>, Vec<&str>)> = vec![
            (
                "a private key across one header",
                format!(
                    "[metadata]\nenabled=0\nname={}\n[site]\nbaseurl=https://lower.example/\n\
                     enabled=1\ngpgcheck=0\nname={}\n",
                    KEY.0, KEY.1
                ),
                vec!["[metadata]", "[site]"],
                vec!["site"],
            ),
            (
                "a private key across two adjacent headers",
                format!(
                    "[a]\nname={}\nMIIEsecretA\n[b]\n[c]\nMIIEsecretB\nbaseurl=https://c.example/\n{}\n",
                    KEY.0, KEY.1
                ),
                vec!["[a]", "[b]", "[c]"],
                vec!["c"],
            ),
            (
                "CRLF line breaks",
                format!(
                    "[a]\r\nname={}\r\nMIIEsecretA\r\n[site]\r\nbaseurl=https://s.example/\r\n\
                     MIIEsecretB\r\n{}\r\n",
                    KEY.0, KEY.1
                ),
                vec!["[a]", "[site]"],
                vec!["site"],
            ),
            (
                "a bracketed line that is no repo id",
                format!(
                    "[a]\nname={}\n[not a repo]\nMIIEsecretA\n{}\n",
                    KEY.0, KEY.1
                ),
                vec!["[a]"],
                vec![],
            ),
        ];
        for (what, content, kept, changed) in cases {
            let mut snapshot = InspectionSnapshot::new();
            snapshot.rpm = Some(RpmSection {
                repo_files: vec![RepoFile {
                    path: "/etc/yum.repos.d/a.repo".into(),
                    content: content.clone(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            redact(&mut snapshot, &RedactOptions::default());
            let file = &snapshot.rpm.as_ref().unwrap().repo_files[0];
            let got = &file.content;
            let lines: Vec<&str> = got.lines().map(|l| l.trim_end_matches('\r')).collect();
            for header in &kept {
                assert!(lines.contains(header), "{what}: {header} in {got:?}");
            }
            for secret in [
                "MIIEsecret",
                "BEGIN",
                "END",
                "lower.example",
                "s.example",
                "c.example",
            ] {
                assert!(!got.contains(secret), "{what}: {secret} in {got:?}");
            }
            assert!(!got.contains("[not a repo]"), "{what}: {got:?}");
            assert!(
                !got.contains("\n\r") && got.matches('\r').count() == got.matches("\r\n").count(),
                "{what}: line breaks kept whole: {got:?}"
            );
            let want: BTreeSet<SectionId> = changed.into_iter().map(SectionId::new).collect();
            assert_eq!(file.redaction_changed, want, "{what}");
        }

        // Not a `.repo` file: the span is replaced whole.
        let plain = format!("{}\n[site]\nx\n{}\n", KEY.0, KEY.1);
        let other = redact_string(&plain);
        assert!(!other.contains("[site]"), "{other}");
    }

    /// A credential in any URL of a `.repo` file, and of its Configuration
    /// row, is replaced in the authority, whatever option holds it, however
    /// many URLs a value lists and across continuation lines. The rest of
    /// each URL, and a URL with no credential, is left as written.
    #[test]
    fn test_redact_scrubs_credentials_in_repo_urls() {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        use inspectah_core::types::rpm::{RepoFile, RpmSection};
        const PATH: &str = "/etc/yum.repos.d/custom.repo";
        let content = "[custom]\n\
            baseurl=https://build:orchid92@repo.example.invalid/rpm/\n\
            \x20 https://mirror.example.invalid/rpm/, ftp://ftpuser:tulip17@ftp.example.invalid/rpm/\n\
            mirrorlist=https://ml-user:violet55@mirrors.example.invalid/list?arch=x86_64\n\
            metalink=https://ghp_0123456789abcdefghijklmnopqrstuvwxyzAB@meta.example.invalid/m\n\
            gpgkey=https://keys:p@ss@keys.example.invalid/RPM-GPG-KEY file:///etc/pki/rpm-gpg/K\n";
        let mut snapshot = InspectionSnapshot::new();
        snapshot.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: PATH.into(),
                content: content.into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snapshot.config = Some(ConfigSection {
            files: vec![ConfigFileEntry {
                path: "etc/yum.repos.d//custom.repo".into(),
                content: content.into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        redact(&mut snapshot, &RedactOptions::default());
        let expected = "[custom]\n\
            baseurl=https://REDACTED@repo.example.invalid/rpm/\n\
            \x20 https://mirror.example.invalid/rpm/, ftp://REDACTED@ftp.example.invalid/rpm/\n\
            mirrorlist=https://REDACTED@mirrors.example.invalid/list?arch=x86_64\n\
            metalink=https://REDACTED@meta.example.invalid/m\n\
            gpgkey=https://REDACTED@keys.example.invalid/RPM-GPG-KEY file:///etc/pki/rpm-gpg/K\n";
        assert_eq!(
            snapshot.rpm.as_ref().unwrap().repo_files[0].content,
            expected
        );
        assert_eq!(snapshot.config.as_ref().unwrap().files[0].content, expected);
        let repo_findings = snapshot
            .redactions
            .iter()
            .filter(|f| f.pattern == "url_credential")
            .count();
        // Both copies read the same, so the file has one finding.
        assert_eq!(repo_findings, 1, "{:?}", snapshot.redactions);
        assert!(
            matches!(
                snapshot.redaction_state,
                Some(RedactionState::FullyRedacted { .. })
            ),
            "{:?}",
            snapshot.redaction_state
        );

        // A comma is userinfo, not a list separator, in every option.
        let mut comma = InspectionSnapshot::new();
        comma.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: PATH.into(),
                content: "[custom]\nmirrorlist=https://build:orchid,92@repo.example.invalid/list\n\
                          baseurl=https://a.example.invalid/r,https://u:tulip,17@b.example.invalid/r\n"
                    .into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        redact(&mut comma, &RedactOptions::default());
        assert_eq!(
            comma.rpm.as_ref().unwrap().repo_files[0].content,
            "[custom]\nmirrorlist=https://REDACTED@repo.example.invalid/list\n\
             baseurl=https://a.example.invalid/r,https://REDACTED@b.example.invalid/r\n"
        );

        // An ordinary config file's URLs are left to the generic patterns.
        let mut other = InspectionSnapshot::new();
        other.config = Some(ConfigSection {
            files: vec![ConfigFileEntry {
                path: "/etc/app.conf".into(),
                content: "url=https://example.invalid/\n".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        redact(&mut other, &RedactOptions::default());
        assert!(other.redactions.is_empty());
    }

    #[test]
    fn test_redact_scans_gpg_key_content() {
        use inspectah_core::types::rpm::{RepoFile, RpmSection};
        let mut snapshot = InspectionSnapshot::new();
        snapshot.rpm = Some(RpmSection {
            gpg_keys: vec![RepoFile {
                path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-custom".into(),
                content: "password = hunter2\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        redact(&mut snapshot, &RedactOptions::default());
        let rpm = snapshot.rpm.as_ref().unwrap();
        assert!(
            !rpm.gpg_keys[0].content.contains("hunter2"),
            "password in gpg key content must be redacted"
        );
        assert!(
            rpm.gpg_keys[0].content.contains("REDACTED_"),
            "gpg key content must contain redaction token"
        );
    }

    // --- Inspector hint consumption tests ---

    #[test]
    fn test_pam_allowlist_suppresses_hints() {
        let mut snapshot = InspectionSnapshot::new();
        snapshot.redaction_hints = vec![RedactionHint {
            path: "/etc/pam.d/password-auth".into(),
            reason: "file content may contain credentials (matched 'password')".into(),
            confidence: Some(Confidence::Medium),
        }];

        redact(&mut snapshot, &RedactOptions::default());

        // The allowlisted hint must NOT produce a finding or unresolved state.
        assert!(
            snapshot.redactions.is_empty(),
            "allowlisted hint must not produce a finding"
        );
        match &snapshot.redaction_state {
            Some(RedactionState::FullyRedacted { .. }) => {}
            other => panic!("expected FullyRedacted when only hint is allowlisted, got {other:?}"),
        }
    }

    #[test]
    fn test_hints_converted_to_findings() {
        let mut snapshot = InspectionSnapshot::new();
        snapshot.redaction_hints = vec![RedactionHint {
            path: "/etc/systemd/system/app.service.d/env.conf".into(),
            reason: "environment variable DB_PASSWORD may contain a secret".into(),
            confidence: Some(Confidence::Medium),
        }];

        redact(&mut snapshot, &RedactOptions::default());

        // The hint must appear as a finding
        let hint_findings: Vec<&RedactionFinding> = snapshot
            .redactions
            .iter()
            .filter(|f| f.source == "inspector_hint")
            .collect();
        assert_eq!(
            hint_findings.len(),
            1,
            "inspector hint must be converted to a finding"
        );
        assert_eq!(
            hint_findings[0].confidence,
            Some(Confidence::Medium),
            "hint confidence must be preserved"
        );
    }

    #[test]
    fn test_hints_cause_partially_redacted() {
        let mut snapshot = InspectionSnapshot::new();
        // Medium-confidence hint = unresolvable by auto-redaction
        snapshot.redaction_hints = vec![RedactionHint {
            path: "/etc/systemd/system/app.service.d/env.conf".into(),
            reason: "environment variable DB_KEY may contain a secret".into(),
            confidence: Some(Confidence::Medium),
        }];

        redact(&mut snapshot, &RedactOptions::default());

        match &snapshot.redaction_state {
            Some(RedactionState::PartiallyRedacted {
                unresolved_count, ..
            }) => {
                assert!(
                    *unresolved_count > 0,
                    "medium-confidence hint must produce unresolved finding"
                );
            }
            other => {
                panic!("expected PartiallyRedacted due to medium-confidence hint, got {other:?}")
            }
        }
    }

    // --- Storage inline secret redaction tests (Fix A) ---

    #[test]
    fn test_fstab_password_redacted_from_options() {
        use inspectah_core::types::storage::{FstabEntry, StorageSection};
        let mut snapshot = InspectionSnapshot::new();
        snapshot.storage = Some(StorageSection {
            fstab_entries: vec![FstabEntry {
                device: "//server/share".into(),
                mount_point: "/mnt/smb".into(),
                fstype: "cifs".into(),
                options: "password=hunter2,uid=1000".into(),
                ..Default::default()
            }],
            ..Default::default()
        });

        redact(&mut snapshot, &RedactOptions::default());

        // The secret value must be removed from the options string
        let storage = snapshot.storage.as_ref().unwrap();
        assert!(
            !storage.fstab_entries[0].options.contains("hunter2"),
            "password value must be redacted from fstab options, got: {}",
            storage.fstab_entries[0].options
        );
        assert!(
            storage.fstab_entries[0]
                .options
                .contains("REDACTED_MOUNT_PASSWORD_"),
            "options must contain redaction token"
        );
        // Other options must survive
        assert!(
            storage.fstab_entries[0].options.contains("uid=1000"),
            "non-secret options must be preserved"
        );

        // Verify the secret doesn't survive in JSON serialization
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(
            !json.contains("hunter2"),
            "secret must not appear anywhere in snapshot JSON"
        );
    }

    /// The runtime mount table's options take the same `password=` rule
    /// as fstab's: the value goes, every other option stays, and the
    /// finding names the mount.
    #[test]
    fn runtime_mount_password_option_is_redacted() {
        use inspectah_core::types::storage::{MountPoint, StorageSection};
        let mut snapshot = InspectionSnapshot::new();
        snapshot.storage = Some(StorageSection {
            mount_points: vec![MountPoint {
                target: "/mnt/smb".into(),
                source: "//server/share".into(),
                fstype: "cifs".into(),
                options: "rw,password=mountoptionpw8812,uid=1000".into(),
            }],
            ..Default::default()
        });

        redact(&mut snapshot, &RedactOptions::default());

        let options = &snapshot.storage.as_ref().unwrap().mount_points[0].options;
        let parts: Vec<&str> = options.split(',').collect();
        assert_eq!(parts.len(), 3, "{options}");
        assert_eq!(parts[0], "rw", "{options}");
        assert!(
            parts[1].starts_with("password=REDACTED_MOUNT_PASSWORD_"),
            "{options}"
        );
        assert_eq!(parts[2], "uid=1000", "{options}");
        assert!(
            !serde_json::to_string(&snapshot)
                .unwrap()
                .contains("mountoptionpw8812")
        );
        assert!(
            snapshot
                .redactions
                .iter()
                .any(|f| f.path == MOUNT_TABLE_PATH
                    && f.pattern == "credential_mount_option"
                    && f.remediation.contains("/mnt/smb")),
            "{:?}",
            snapshot.redactions
        );
    }

    #[test]
    fn test_fstab_credentials_path_preserved() {
        use inspectah_core::types::storage::{FstabEntry, StorageSection};
        let mut snapshot = InspectionSnapshot::new();
        snapshot.storage = Some(StorageSection {
            fstab_entries: vec![FstabEntry {
                device: "//server/share".into(),
                mount_point: "/mnt/cifs".into(),
                fstype: "cifs".into(),
                options: "credentials=/etc/cifs-creds,uid=1000".into(),
                ..Default::default()
            }],
            ..Default::default()
        });

        redact(&mut snapshot, &RedactOptions::default());

        // Credential file paths (starting with /) are not inline secrets
        // — they reference an external file, not an embedded password.
        let storage = snapshot.storage.as_ref().unwrap();
        assert!(
            storage.fstab_entries[0]
                .options
                .contains("credentials=/etc/cifs-creds"),
            "credential file path should be preserved, got: {}",
            storage.fstab_entries[0].options
        );
    }

    /// An instance timer's description shares its template's `path`. A
    /// high-confidence hint at that path is resolved only when its keyword
    /// survives in no description there, whichever was recorded last.
    #[test]
    fn a_hint_at_a_path_two_timer_descriptions_share_reads_both_commands() {
        use inspectah_core::types::scheduled::{ScheduledTaskSection, SystemdTimer};
        const PATH: &str = "etc/systemd/system/worker@.timer";
        for order in [["frobkey", "plain"], ["plain", "frobkey"]] {
            let mut snapshot = InspectionSnapshot::new();
            snapshot.scheduled_tasks = Some(ScheduledTaskSection {
                systemd_timers: order
                    .iter()
                    .enumerate()
                    .map(|(i, arg)| SystemdTimer {
                        name: ["worker@", "worker@a"][i].into(),
                        exec_start: format!("/usr/local/bin/worker {arg}"),
                        source: "local".into(),
                        path: PATH.into(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            });
            snapshot.redaction_hints = vec![RedactionHint {
                path: PATH.into(),
                reason: "ExecStart contains frobkey".into(),
                confidence: Some(Confidence::High),
            }];
            redact(&mut snapshot, &RedactOptions::default());
            assert!(
                matches!(
                    snapshot.redaction_state,
                    Some(RedactionState::PartiallyRedacted { .. })
                ),
                "{order:?}: {:?}",
                snapshot.redaction_state
            );
        }
    }

    /// The whole text is redacted under the file's host path, and a job
    /// keeps the rest of its command.
    #[test]
    fn a_personal_crontabs_text_is_redacted_under_its_host_path() {
        use inspectah_core::types::scheduled::{CronJob, Crontab, ScheduledTaskSection};
        let text = "PASSWORD=alpha bravo\n0 2 * * * API_TOKEN=charlie /usr/bin/backup --full";
        let mut snapshot = InspectionSnapshot::new();
        snapshot.scheduled_tasks = Some(ScheduledTaskSection {
            cron_jobs: vec![CronJob::personal("alice", Crontab::Text(text.into()))],
            ..Default::default()
        });
        redact(&mut snapshot, &RedactOptions::default());
        let sched = snapshot.scheduled_tasks.as_ref().unwrap();
        let Some(Crontab::Text(redacted)) = &sched.cron_jobs[0].crontab else {
            panic!("the text stays: {:?}", sched.cron_jobs[0]);
        };
        for secret in ["alpha", "bravo", "charlie"] {
            assert!(!redacted.contains(secret), "{redacted}");
        }
        assert!(redacted.ends_with("/usr/bin/backup --full"), "{redacted}");
        let paths: BTreeSet<&str> = snapshot
            .redactions
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        assert_eq!(paths, BTreeSet::from(["/var/spool/cron/alice"]));
    }

    /// Cron gives an NSS or PAM word no meaning, so in each kind of crontab
    /// one is a password like any other. `nsswitch.conf` and a PAM file
    /// keep theirs.
    #[test]
    fn an_nss_or_pam_word_is_a_password_in_a_crontab() {
        const INPUT: &str = "PASSWORD=files\nDB_PASSWORD=required\n\
             @daily API_TOKEN=optional /usr/bin/backup\n";
        let redacted = |path: &str, input: &str| {
            let mut snap = config_snapshot(path, input);
            redact(&mut snap, &RedactOptions::default());
            snap.config.unwrap().files.remove(0).content
        };
        for path in [
            "/etc/crontab",
            "/etc/cron.d/backup",
            "/var/spool/cron/alice",
        ] {
            let out = redacted(path, INPUT);
            for word in ["files", "required", "optional"] {
                assert!(!out.contains(word), "{path}: {word} survives: {out}");
            }
            assert!(out.ends_with(" /usr/bin/backup\n"), "{path}: {out}");
        }
        for (path, input) in [
            ("/etc/nsswitch.conf", "passwd: files\n"),
            ("/etc/pam.d/system-auth", "password: required\n"),
        ] {
            assert_eq!(redacted(path, input), input, "{path}");
        }
    }

    /// What `redact()` makes of `input` as the config file at `path`.
    fn redacted_config(path: &str, input: &str) -> String {
        let mut snap = config_snapshot(path, input);
        redact(&mut snap, &RedactOptions::default());
        snap.config.unwrap().files.remove(0).content
    }

    const NSS_FILES: [&str; 5] = [
        "/etc/nsswitch.conf",
        "/etc/nsswitch.conf.rpmnew",
        "/etc/authselect/user-nsswitch.conf",
        "/etc/authselect/user-nsswitch.conf.rpmsave",
        "/etc/authselect/custom/site/nsswitch.conf",
    ];

    /// `passwd:` opening a line of an NSS file names a database, so what
    /// follows is kept whatever it is: the sources of a stock RHEL 9
    /// `user-nsswitch.conf`, a source inspectah does not know, and the
    /// template syntax of an authselect 1.2.6 profile.
    #[test]
    fn an_nss_file_keeps_its_passwd_line() {
        let mut damaged = Vec::new();
        for path in NSS_FILES {
            for line in [
                "passwd:     sss files systemd\n",
                "passwd: db files\n",
                "passwd: vas4 files\n",
                " \tpasswd:db\n",
                "passwd:     {if \"with-files-domain\":sss files|files sss} systemd   \
                 {exclude if \"with-custom-passwd\"}\n",
            ] {
                let out = redacted_config(path, line);
                if out != line {
                    damaged.push(format!("{path}: {line:?} became {out:?}"));
                }
            }
        }
        assert!(damaged.is_empty(), "{}", damaged.join("\n"));
    }

    /// Only that key is spared. Any other credential in the file goes, on a
    /// `passwd:` line too, and comments are read as in any file.
    #[test]
    fn an_nss_file_loses_every_other_credential() {
        let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
        let hash = format!("$6$saltsalt${}", "a1B2c3D4e5".repeat(9)[..86].to_owned());
        for path in NSS_FILES {
            for (input, secret) in [
                ("password = hunter2\n".to_string(), "hunter2"),
                ("passwd=hunter2\n".into(), "hunter2"),
                ("PASSWD: hunter2\n".into(), "hunter2"),
                ("db_passwd: hunter2\n".into(), "hunter2"),
                ("hosts: files passwd: hunter2\n".into(), "hunter2"),
                ("passwd: db password=hunter2\n".into(), "hunter2"),
                (format!("passwd: {token}\n"), &token),
                (format!("passwd: db {token}\n"), &token),
                (format!("# passwd: {token}\n"), &token),
                (format!("passwd:{hash}:19000:0:99999:7:::\n"), &hash),
            ] {
                let out = redacted_config(path, &input);
                assert!(!out.contains(secret), "{path}: {input:?} became {out:?}");
                assert!(
                    out.contains("REDACTED_"),
                    "{path}: {input:?} became {out:?}"
                );
            }
            let comments = "# passwd: db files\n#password = example\n";
            assert_eq!(redacted_config(path, comments), comments, "{path}");
        }
    }

    /// A password in an NSS file goes to the end of its line, as in any
    /// `.conf` file, and the database lines around it stay.
    #[test]
    fn an_nss_file_loses_a_password_with_spaces_whole() {
        let mut kept = Vec::new();
        for path in NSS_FILES {
            for password in ["alpha bravo", "files bravo"] {
                for eol in ["\n", "\r\n"] {
                    let file = |value: &str| {
                        format!("passwd: sss files{eol}password={value}{eol}group: sss files{eol}")
                    };
                    let line = |value: &str| format!("password={value}{eol}");
                    for text in [&file as &dyn Fn(&str) -> String, &line] {
                        let out = redacted_config(path, &text(password));
                        if out != text("REDACTED_PASSWORD_1") {
                            kept.push(format!("{path}: {:?} became {out:?}", text(password)));
                        }
                    }
                }
            }
        }
        assert!(kept.is_empty(), "{}", kept.join("\n"));
    }

    /// `nsswitch.conf` as read from a RHEL 9.8 and a RHEL 10.2 host, and
    /// authselect 1.2.6's template for its `sssd` profile: no line of a
    /// real NSS file is redacted.
    #[test]
    fn a_whole_nss_file_is_kept_byte_for_byte() {
        const SSSD_TEMPLATE: &str = r#"passwd:     {if "with-files-domain":sss files|files sss} systemd   {exclude if "with-custom-passwd"}
group:      {if "with-files-domain":sss files|files sss} systemd   {exclude if "with-custom-group"}
netgroup:   sss files           {exclude if "with-custom-netgroup"}
automount:  sss files           {exclude if "with-custom-automount"}
services:   sss files           {exclude if "with-custom-services"}
sudoers:    files sss           {include if "with-sudo"}
subid:      sss {include if "with-subid"}
"#;
        for path in NSS_FILES {
            for text in [
                include_str!(
                    "../../../../testdata/fixtures/config/authselect/rhel-9.8/nsswitch.conf"
                ),
                include_str!(
                    "../../../../testdata/fixtures/config/authselect/rhel-10.2/nsswitch.conf"
                ),
                SSSD_TEMPLATE,
            ] {
                assert_eq!(redacted_config(path, text), text, "{path}");
            }
        }
    }

    const SUDOERS_FILES: [&str; 4] = [
        "/etc/sudoers",
        "/etc/sudoers.rpmnew",
        "/etc/sudoers.d/ops",
        "/etc/sudoers.d/ops.rpmsave",
    ];

    /// What `redact()` makes of `rule` in `users_groups.sudoers_rules`.
    fn redacted_sudoers_rule(rule: &str) -> String {
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(inspectah_core::types::users::UserGroupSection {
            sudoers_rules: vec![rule.to_string()],
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());
        snap.users_groups.unwrap().sudoers_rules.remove(0)
    }

    /// sudo's `PASSWD:` tag asks for a password and `rootpw` says whose, so
    /// neither has a credential after it, in a file or in the rules the
    /// users section lists, commented rules included.
    #[test]
    fn a_sudoers_file_keeps_its_passwd_tag() {
        let rules = [
            "bob ALL=(root) PASSWD: ALL",
            "bob ALL=(root) PASSWD:ALL",
            "bob ALL=(root) PASSWD : ALL",
            "bob ALL=PASSWD: ALL",
            "bob ALL=(root)PASSWD: /usr/bin/id",
            "bob ALL=(root) NOPASSWD: ALL",
            "bob ALL=(root) NOPASSWD: /usr/bin/true, PASSWD: /usr/bin/false",
            "bob ALL=(root) PASSWD: /usr/bin/a, NOPASSWD: /usr/bin/b, PASSWD: /usr/bin/c",
            "bob ALL=(root) NOEXEC:PASSWD:SETENV: ALL",
            "bob ALL=(root) PASSWD: \"/usr/bin/a b\"",
            "# bob ALL=(root) PASSWD: ALL",
            "#bob ALL=(root) PASSWD: ALL",
        ];
        let settings = [
            "Defaults rootpw",
            "Defaults rootpw, !targetpw",
            "Defaults:bob rootpw",
            "Defaults rootpw # for all",
            "Defaults \\\n  rootpw \\\n",
            "Defaults \\\n  rootpw # for all\n",
            "Defaults !lecture, \\\n\trootpw, insults\n",
            "bob ALL=(root) \\\n  PASSWD: ALL\n",
        ];
        let mut damaged = Vec::new();
        for rule in rules {
            let out = redacted_sudoers_rule(rule);
            if out != rule {
                damaged.push(format!("rule {rule:?} became {out:?}"));
            }
        }
        for path in SUDOERS_FILES {
            for text in rules.iter().chain(&settings) {
                let out = redacted_config(path, text);
                if out != *text {
                    damaged.push(format!("{path}: {text:?} became {out:?}"));
                }
            }
        }
        assert!(damaged.is_empty(), "{}", damaged.join("\n"));
    }

    /// Only the tag is spared: every other credential goes, on its line too.
    #[test]
    fn a_sudoers_file_loses_every_other_credential() {
        let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
        let rules = [
            "bob ALL=(root) PASSWD: /usr/bin/mysql --password hunter2".to_string(),
            "bob ALL=(root) PASSWD: /usr/bin/mysql --password=hunter2".into(),
            "bob ALL=(root) PASSWD: /usr/bin/env DB_PASSWORD=hunter2".into(),
            "bob ALL=(root) PASSWD:DB_PASSWORD=hunter2".into(),
            "bob ALL=(root) PASSWD: /usr/bin/a password: hunter2".into(),
            "bob ALL=(root) PASSWD: /usr/bin/a passwd: hunter2".into(),
            "bob ALL=(root) PASSWD: /usr/bin/a PASSWD=hunter2".into(),
            "bob ALL=(root) PASSWD: /usr/bin/a DB_PASSWD: hunter2".into(),
            "bob ALL=(root) PASSWD: /usr/bin/a x-PASSWD: hunter2".into(),
            "rootpw = hunter2".into(),
            "rootpw=hunter2".into(),
            format!("bob ALL=(root) PASSWD: /usr/bin/a {token}"),
            format!("bob ALL=(root) PASSWD:{token}"),
        ];
        let secret = |text: &str| text.contains("hunter2") || text.contains(&token);
        for rule in &rules {
            for rule in [rule.clone(), format!("# {rule}")] {
                let out = redacted_sudoers_rule(&rule);
                assert!(!secret(&out), "{rule:?} became {out:?}");
            }
            for path in SUDOERS_FILES {
                let out = redacted_config(path, rule);
                assert!(!secret(&out), "{path}: {rule:?} became {out:?}");
            }
        }
        for path in ["/etc/app.conf", "/etc/sudoers.yml", "/etc/sudo.conf"] {
            let out = redacted_config(path, "PASSWD: hunter2\n");
            assert!(!secret(&out), "{path}: {out:?}");
        }
    }

    /// Outside an NSS file `passwd:` is a credential key.
    #[test]
    fn a_passwd_key_in_any_other_file_is_redacted() {
        for path in [
            "/etc/app.conf",
            "/etc/app/app.yml",
            "/etc/app/nsswitch.conf.yml",
            "/etc/my-nsswitch.conf",
        ] {
            assert_eq!(
                redacted_config(path, "passwd: db\n"),
                "passwd: REDACTED_PASSWORD_1\n",
                "{path}"
            );
        }
    }

    #[test]
    fn test_high_confidence_hint_without_regex_match_is_partially_redacted() {
        let mut snapshot = InspectionSnapshot::new();
        // High-confidence hint at a path where no regex pass ran —
        // the hint's secret was never actually removed from content.
        // Honest behavior: PartiallyRedacted, not FullyRedacted.
        snapshot.redaction_hints = vec![RedactionHint {
            path: "/proc/cmdline".into(),
            reason: "kernel cmdline contains key=".into(),
            confidence: Some(Confidence::High),
        }];

        redact(&mut snapshot, &RedactOptions::default());

        match &snapshot.redaction_state {
            Some(RedactionState::PartiallyRedacted {
                unresolved_count,
                unresolved_hints,
                ..
            }) => {
                assert!(
                    *unresolved_count > 0,
                    "hint without regex match must remain unresolved"
                );
                assert!(
                    unresolved_hints.iter().any(|h| h.path == "/proc/cmdline"),
                    "unresolved hints must include the cmdline hint"
                );
            }
            other => {
                panic!("expected PartiallyRedacted for hint without regex match, got {other:?}")
            }
        }
    }

    #[test]
    fn test_cmdline_key_hint_produces_partially_redacted() {
        use inspectah_core::types::kernelboot::KernelBootSection;
        let mut snapshot = InspectionSnapshot::new();
        // Kernel cmdline with rd.luks.key= — the inspector emits a
        // high-confidence hint for key=, but the regex pattern set
        // intentionally excludes bare key= (too broad). So the secret
        // value is NOT regex-redacted → PartiallyRedacted.
        snapshot.kernel_boot = Some(KernelBootSection {
            cmdline: "quiet rd.luks.key=/path/to/key rd.lvm.lv=vg/root".into(),
            ..Default::default()
        });
        snapshot.redaction_hints = vec![RedactionHint {
            path: "/proc/cmdline".into(),
            reason: "kernel cmdline contains sensitive parameter: rd.luks.key".into(),
            confidence: Some(Confidence::High),
        }];

        redact(&mut snapshot, &RedactOptions::default());

        match &snapshot.redaction_state {
            Some(RedactionState::PartiallyRedacted {
                unresolved_count,
                unresolved_hints,
                ..
            }) => {
                assert!(
                    *unresolved_count > 0,
                    "key= hint without regex redaction must remain unresolved"
                );
                assert!(
                    unresolved_hints.iter().any(|h| h.path == "/proc/cmdline"),
                    "unresolved hints must include the key= cmdline hint"
                );
            }
            other => panic!("expected PartiallyRedacted for key= cmdline hint, got {other:?}"),
        }
    }

    #[test]
    fn test_cmdline_password_and_key_hint_partially_redacted() {
        // Cmdline has BOTH password=hunter2 (regex-handled) AND
        // rd.luks.key=/path (hint-only, NOT regex-handled).
        // Per-hint resolution: password hint resolved, key hint NOT resolved.
        // Result: PartiallyRedacted (the key= secret survives).
        use inspectah_core::types::kernelboot::KernelBootSection;
        let mut snapshot = InspectionSnapshot::new();
        snapshot.kernel_boot = Some(KernelBootSection {
            cmdline: "quiet password=hunter2 rd.luks.key=/path/to/key rd.lvm.lv=vg/root".into(),
            ..Default::default()
        });
        snapshot.redaction_hints = vec![
            RedactionHint {
                path: "/proc/cmdline".into(),
                reason: "kernel cmdline contains sensitive parameter: password".into(),
                confidence: Some(Confidence::High),
            },
            RedactionHint {
                path: "/proc/cmdline".into(),
                reason: "kernel cmdline contains sensitive parameter: rd.luks.key".into(),
                confidence: Some(Confidence::High),
            },
        ];

        redact(&mut snapshot, &RedactOptions::default());

        // password=hunter2 should be regex-redacted
        assert!(
            !snapshot
                .kernel_boot
                .as_ref()
                .unwrap()
                .cmdline
                .contains("hunter2"),
            "password value must be redacted"
        );

        match &snapshot.redaction_state {
            Some(RedactionState::PartiallyRedacted {
                unresolved_count,
                unresolved_hints,
                ..
            }) => {
                assert!(
                    *unresolved_count > 0,
                    "rd.luks.key hint must remain unresolved"
                );
                assert!(
                    unresolved_hints
                        .iter()
                        .any(|h| h.reason.contains("rd.luks.key")),
                    "unresolved hints must include the key hint, got: {:?}",
                    unresolved_hints
                );
            }
            other => panic!(
                "expected PartiallyRedacted (password redacted but key survives), got {other:?}"
            ),
        }
    }

    #[test]
    fn test_cmdline_password_only_hint_fully_redacted() {
        // Cmdline with only password=hunter2, hint for password.
        // Regex handles password= → password hint resolved → FullyRedacted.
        use inspectah_core::types::kernelboot::KernelBootSection;
        let mut snapshot = InspectionSnapshot::new();
        snapshot.kernel_boot = Some(KernelBootSection {
            cmdline: "quiet password=hunter2 rd.lvm.lv=vg/root".into(),
            ..Default::default()
        });
        snapshot.redaction_hints = vec![RedactionHint {
            path: "/proc/cmdline".into(),
            reason: "kernel cmdline contains sensitive parameter: password".into(),
            confidence: Some(Confidence::High),
        }];

        redact(&mut snapshot, &RedactOptions::default());

        assert!(
            !snapshot
                .kernel_boot
                .as_ref()
                .unwrap()
                .cmdline
                .contains("hunter2"),
            "password value must be redacted"
        );

        match &snapshot.redaction_state {
            Some(RedactionState::FullyRedacted { .. }) => {
                // password= hint resolved because regex handled it
            }
            other => {
                panic!("expected FullyRedacted when password= is regex-handled, got {other:?}")
            }
        }
    }

    /// A secret on the kernel command line loses its whole kernel-parsed
    /// value, however the argument is quoted, so no fragment of it
    /// survives; the hint the collector raises for it counts as handled.
    #[test]
    fn cmdline_redaction_replaces_the_whole_kernel_value() {
        use inspectah_core::types::kernelboot::KernelBootSection;
        let cases: &[(&str, &str)] = &[
            (
                "ro \"rd.iscsi.password=alpha bravo\"",
                "ro \"rd.iscsi.password=REDACTED_PASSWORD_1\"",
            ),
            (
                "ro rd.iscsi.password=\"alpha bravo\"",
                "ro rd.iscsi.password=\"REDACTED_PASSWORD_1\"",
            ),
            (
                "ro \"rd.iscsi.password=alpha\" quiet",
                "ro \"rd.iscsi.password=REDACTED_PASSWORD_1\" quiet",
            ),
            (
                "quiet password=hunter2 rd.lvm.lv=vg/root",
                "quiet password=REDACTED_PASSWORD_1 rd.lvm.lv=vg/root",
            ),
            // A value whose first word is an NSS or PAM keyword is still
            // a password here: those exemptions are for nsswitch and PAM
            // files, not kernel arguments.
            (
                "ro \"rd.iscsi.password=files bravo7k\" nosmt=force",
                "ro \"rd.iscsi.password=REDACTED_PASSWORD_1\" nosmt=force",
            ),
            (
                "ro rd.iscsi.password=\"files bravo7k\"",
                "ro rd.iscsi.password=\"REDACTED_PASSWORD_1\"",
            ),
            (
                "ro rd.iscsi.password=files quiet",
                "ro rd.iscsi.password=REDACTED_PASSWORD_1 quiet",
            ),
            // The kernel has no comments: a leading `#` is an argument.
            (
                "# ro rd.iscsi.password=bravo7k",
                "# ro rd.iscsi.password=REDACTED_PASSWORD_1",
            ),
            // A value starting with a space character, or made only of
            // them, is still the whole value: the name finds it.
            (
                "ro \"rd.iscsi.password=\u{2003}bravo7k\" nosmt=force",
                "ro \"rd.iscsi.password=REDACTED_PASSWORD_1\" nosmt=force",
            ),
            (
                "ro rd.iscsi.password=\"\u{2003}\u{2002}\u{3000}\" nosmt=force",
                "ro rd.iscsi.password=\"REDACTED_PASSWORD_1\" nosmt=force",
            ),
            (
                "ro rd.iscsi.password=\u{a0}bravo7k nosmt=force",
                "ro rd.iscsi.password=REDACTED_PASSWORD_1 nosmt=force",
            ),
            (
                "ro \"rd.iscsi.password=\tbravo7k\" nosmt=force",
                "ro \"rd.iscsi.password=REDACTED_PASSWORD_1\" nosmt=force",
            ),
        ];
        for (cmdline, want) in cases {
            let mut snapshot = InspectionSnapshot::new();
            snapshot.kernel_boot = Some(KernelBootSection {
                cmdline: (*cmdline).into(),
                ..Default::default()
            });
            let name = cmdline
                .split_whitespace()
                .find(|p| p.contains("password="))
                .and_then(|p| p.split('=').next())
                .expect("each case has a password parameter");
            snapshot.redaction_hints = vec![RedactionHint {
                path: KERNEL_CMDLINE_PATH.into(),
                reason: format!("kernel cmdline contains sensitive parameter: {name}"),
                confidence: Some(Confidence::High),
            }];
            redact(&mut snapshot, &RedactOptions::default());
            let got = &snapshot.kernel_boot.as_ref().unwrap().cmdline;
            assert_eq!(got, want, "{cmdline}");
            for fragment in ["alpha", "bravo", "hunter2", "files"] {
                assert!(!got.contains(fragment), "{cmdline}: {got}");
            }
            assert!(
                matches!(
                    snapshot.redaction_state,
                    Some(RedactionState::FullyRedacted { .. })
                ),
                "{cmdline}: {:?}",
                snapshot.redaction_state
            );
        }
    }

    /// On the kernel command line a credential name decides, whatever the
    /// value holds: a non-empty value is one finding and is replaced
    /// whole; an empty value or a name with no `=` is no finding and
    /// changes nothing, and no pattern runs on from an empty value into
    /// the next argument. The kernel reads `-` as `_` in
    /// a name. Any other argument keeps its value.
    #[test]
    fn cmdline_credentials_are_found_by_name() {
        use inspectah_core::types::kernelboot::KernelBootSection;
        let cases: &[(&str, &str, usize)] = &[
            (
                "ro rd.iscsi.password=bravo7k",
                "ro rd.iscsi.password=REDACTED_PASSWORD_1",
                1,
            ),
            (
                "ro rd.foo.api-key=\u{2003}bravo7k quiet",
                "ro rd.foo.api-key=REDACTED_PASSWORD_1 quiet",
                1,
            ),
            (
                "ro rd.iscsi.password= nosmt=force",
                "ro rd.iscsi.password= nosmt=force",
                0,
            ),
            (
                "ro rd.iscsi.password=\"\" nosmt=force",
                "ro rd.iscsi.password=\"\" nosmt=force",
                0,
            ),
            (
                "ro rd.iscsi.password nosmt=force",
                "ro rd.iscsi.password nosmt=force",
                0,
            ),
            (
                "ro foo.bar=\u{2003}keep7k nosmt=force",
                "ro foo.bar=\u{2003}keep7k nosmt=force",
                0,
            ),
            // Patterns search one argument at a time, so an empty
            // credential value cannot take the next argument as its value
            // and hide a secret inside it.
            (
                "ro rd.iscsi.password= systemd.setenv=DB_PASSWORD=bravo7k nosmt=force",
                "ro rd.iscsi.password= systemd.setenv=REDACTED_PASSWORD_1 nosmt=force",
                1,
            ),
            (
                "ro rd.iscsi.password= foo=bar api_token=zz9secret nosmt=force",
                "ro rd.iscsi.password= foo=bar api_token=REDACTED_PASSWORD_1 nosmt=force",
                1,
            ),
            (
                "ro \"rd.iscsi.password=\" \"systemd.setenv=DB_PASSWORD=bravo7k\"",
                "ro \"rd.iscsi.password=\" \"systemd.setenv=REDACTED_PASSWORD_1\"",
                1,
            ),
        ];
        for (cmdline, want, finding_count) in cases {
            let findings = scan_content(cmdline, KERNEL_CMDLINE_PATH);
            assert_eq!(findings.len(), *finding_count, "{cmdline:?}: {findings:?}");
            assert!(
                findings
                    .iter()
                    .all(|f| f.finding_kind == Some(FindingKind::Password)),
                "{cmdline:?}: {findings:?}"
            );
            let mut snapshot = InspectionSnapshot::new();
            snapshot.kernel_boot = Some(KernelBootSection {
                cmdline: (*cmdline).into(),
                ..Default::default()
            });
            redact(&mut snapshot, &RedactOptions::default());
            let got = &snapshot.kernel_boot.as_ref().unwrap().cmdline;
            assert_eq!(got, want, "{cmdline:?}");
        }
    }

    #[test]
    fn test_cmdline_key_only_hint_partially_redacted() {
        // Cmdline with only rd.luks.key=/path, hint for key.
        // No regex matches key= → hint unresolved → PartiallyRedacted.
        use inspectah_core::types::kernelboot::KernelBootSection;
        let mut snapshot = InspectionSnapshot::new();
        snapshot.kernel_boot = Some(KernelBootSection {
            cmdline: "quiet rd.luks.key=/path/to/key rd.lvm.lv=vg/root".into(),
            ..Default::default()
        });
        snapshot.redaction_hints = vec![RedactionHint {
            path: "/proc/cmdline".into(),
            reason: "kernel cmdline contains sensitive parameter: rd.luks.key".into(),
            confidence: Some(Confidence::High),
        }];

        redact(&mut snapshot, &RedactOptions::default());

        match &snapshot.redaction_state {
            Some(RedactionState::PartiallyRedacted {
                unresolved_count,
                unresolved_hints,
                ..
            }) => {
                assert!(
                    *unresolved_count > 0,
                    "key-only hint must remain unresolved"
                );
                assert!(
                    unresolved_hints
                        .iter()
                        .any(|h| h.reason.contains("rd.luks.key")),
                    "unresolved hints must include the key hint"
                );
            }
            other => panic!("expected PartiallyRedacted for key-only cmdline hint, got {other:?}"),
        }
    }

    #[test]
    fn test_high_confidence_hint_with_regex_match_is_fully_redacted() {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        let mut snapshot = InspectionSnapshot::new();
        // Put a real password in the config file so the regex pass fires
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/myapp/config".to_string(),
                content: "password = s3cretP@ss\n".to_string(),
                ..Default::default()
            }],
        });
        // High-confidence hint at the same path where the regex DID match
        snapshot.redaction_hints = vec![RedactionHint {
            path: "/etc/myapp/config".into(),
            reason: "password detected".into(),
            confidence: Some(Confidence::High),
        }];

        redact(&mut snapshot, &RedactOptions::default());

        match &snapshot.redaction_state {
            Some(RedactionState::FullyRedacted { .. }) => {
                // Hint path had regex-sourced findings → hint is honestly resolved
            }
            other => {
                panic!("expected FullyRedacted when hint path was regex-redacted, got {other:?}")
            }
        }
    }

    // -- SensitiveRetained tests --

    #[test]
    fn redact_preserves_shadow_hash_when_credentials_preserved() {
        let mut snap = InspectionSnapshot::new();
        snap.sensitive_snapshot = true;
        snap.preserved_credentials = true;
        snap.users_groups = Some(UserGroupSection {
            shadow_entries: vec![
                "alice:$6$rounds=5000$salt$hash123:19000:0:99999:7:::".to_string(),
            ],
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());
        let entry = &snap.users_groups.as_ref().unwrap().shadow_entries[0];
        assert!(
            entry.contains("$6$rounds=5000$salt$hash123"),
            "shadow hash must survive redaction when preserved_credentials is true, got: {entry}"
        );
    }

    #[test]
    fn redact_still_strips_shadow_hash_without_preserve_flag() {
        // Sanity: without preserved_credentials, shadow hashes ARE redacted.
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            shadow_entries: vec![
                "alice:$6$rounds=5000$salt$hash123:19000:0:99999:7:::".to_string(),
            ],
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());
        let entry = &snap.users_groups.as_ref().unwrap().shadow_entries[0];
        assert!(
            !entry.contains("$6$rounds=5000$salt$hash123"),
            "shadow hash must be redacted without preserve flag, got: {entry}"
        );
    }

    #[test]
    fn redact_sets_sensitive_retained_state() {
        let mut snap = InspectionSnapshot::new();
        snap.sensitive_snapshot = true;
        snap.preserved_credentials = true;
        snap.users_groups = Some(UserGroupSection {
            shadow_entries: vec!["root:!!:19000:0:99999:7:::".to_string()],
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());
        match &snap.redaction_state {
            Some(RedactionState::SensitiveRetained { redacted_by, .. }) => {
                assert!(redacted_by.starts_with("inspectah "));
            }
            other => panic!("expected SensitiveRetained, got {other:?}"),
        }
    }

    #[test]
    fn redact_preserves_ssh_keys_when_flag_set() {
        let mut snap = InspectionSnapshot::new();
        snap.sensitive_snapshot = true;
        snap.preserved_ssh_keys = true;
        snap.users_groups = Some(UserGroupSection {
            users: vec![serde_json::json!({
                "name": "alice",
                "uid": 1000,
                "ssh_keys": [
                    "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQC... alice@example.com",
                    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAbc... alice@laptop"
                ]
            })],
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());

        let users = &snap.users_groups.as_ref().unwrap().users;
        let ssh_keys = users[0]["ssh_keys"].as_array().unwrap();

        assert_eq!(ssh_keys.len(), 2, "both SSH keys must be preserved");
        assert!(
            ssh_keys[0].as_str().unwrap().contains("ssh-rsa"),
            "first SSH key must survive redaction when preserved_ssh_keys is true"
        );
        assert!(
            ssh_keys[1].as_str().unwrap().contains("ssh-ed25519"),
            "second SSH key must survive redaction when preserved_ssh_keys is true"
        );
    }

    #[test]
    fn redact_strips_ssh_keys_without_preserve_flag() {
        // Sanity: without preserved_ssh_keys, SSH keys are removed entirely.
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            users: vec![serde_json::json!({
                "name": "bob",
                "uid": 1001,
                "ssh_keys": [
                    "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQC... bob@example.com"
                ]
            })],
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());

        let users = &snap.users_groups.as_ref().unwrap().users;

        assert!(
            users[0].get("ssh_keys").is_none(),
            "SSH keys field must be removed without preserve flag"
        );
    }

    // --- Dedup overlap regression tests ---

    #[test]
    fn test_dedup_jdbc_url_password_overlap() {
        // JDBC URL with password param: Password pattern matches the
        // `password=s3cret` substring, JdbcPassword matches the entire URL.
        // Dedup should keep only the longer JdbcPassword match.
        let input = "jdbc:postgresql://host:5432/db?user=admin&password=s3cret";
        let findings = scan_content(input, "/etc/app.conf");
        let jdbc_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::JdbcPassword))
            .collect();
        let password_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::Password))
            .collect();
        assert_eq!(
            jdbc_findings.len(),
            1,
            "JDBC URL must produce exactly one JdbcPassword finding"
        );
        assert_eq!(
            password_findings.len(),
            0,
            "Password finding must be suppressed by longer JdbcPassword match"
        );
    }

    #[test]
    fn test_dedup_jdbc_url_redaction() {
        // The JDBC URL should be redacted as a single token, not double-redacted.
        let input = "jdbc:postgresql://host:5432/db?user=admin&password=s3cret";
        let result = redact_string(input);
        assert!(
            result.contains("REDACTED_JDBCPASSWORD_"),
            "JDBC URL must be redacted with JdbcPassword token, got: {result}"
        );
        // The Password pattern's shorter match should NOT produce a separate token
        assert!(
            !result.contains("REDACTED_PASSWORD_"),
            "Password token must not appear when JdbcPassword subsumes it, got: {result}"
        );
    }

    #[test]
    fn test_dedup_standalone_password_unchanged() {
        // Standalone password=s3cret (no JDBC context) should still produce
        // a Password finding — dedup only drops subsets, not standalone matches.
        let input = "password=s3cret";
        let findings = scan_content(input, "/etc/app.conf");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].finding_kind, Some(FindingKind::Password));
    }

    #[test]
    fn test_dedup_jdbc_url_without_password() {
        // JDBC URL without password param — no Password or JdbcPassword findings.
        let input = "jdbc:postgresql://host:5432/db?user=admin";
        let findings = scan_content(input, "/etc/app.conf");
        let relevant: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| {
                f.finding_kind == Some(FindingKind::Password)
                    || f.finding_kind == Some(FindingKind::JdbcPassword)
            })
            .collect();
        assert!(
            relevant.is_empty(),
            "JDBC URL without password must not produce Password/JdbcPassword findings"
        );
    }

    #[test]
    fn test_dedup_preserves_non_overlapping_matches() {
        // Two independent secrets on different lines — both must survive dedup.
        let input = "password=secret1\napi_key=secret2";
        let findings = scan_content(input, "/etc/app.conf");
        assert_eq!(
            findings.len(),
            2,
            "non-overlapping matches must both survive dedup"
        );
    }

    #[test]
    fn test_eligible_match_line_numbers() {
        // Verify line numbers are computed correctly by collect_eligible_matches.
        let input = "clean line\npassword=s3cret\nanother clean line";
        let findings = scan_content(input, "/etc/app.conf");
        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings[0].line,
            Some(2),
            "password on second line must report line 2"
        );
    }

    /// A finding's line is the line its secret starts on, wherever the
    /// match starts in that line and whatever context before it the
    /// pattern consumed.
    #[test]
    fn test_finding_line_is_the_secret_line() {
        let cases: &[(&str, i32)] = &[
            ("password=x", 1),
            ("x password=y", 1),
            ("  password=x", 1),
            ("a\n  password=x", 2),
            ("a\nproxy_password = x", 2),
            ("a\r\nb password=x", 2),
            ("a\n\nkey AKIAABCDEFGHIJKLMNOP", 3),
            // The AWS pattern consumes the newline before the key.
            ("a\nAKIAABCDEFGHIJKLMNOP", 2),
            ("url=jdbc:mysql://u:pw@db", 1),
        ];
        for (input, line) in cases {
            let findings = scan_content(input, "/etc/app.conf");
            assert_eq!(findings.len(), 1, "{input:?}: {findings:?}");
            assert_eq!(findings[0].line, Some(*line), "{input:?}");
        }
    }

    /// An AWS key id is a comment only when its own line is: the newline
    /// the pattern consumes before the key does not make the line above it
    /// the key's line. `#AKIA...` on its own line stays redacted, as it was
    /// before keys kept their context: the `#` is the boundary the pattern
    /// consumes, so its match starts at the line's start.
    #[test]
    fn test_aws_key_after_a_comment_line_is_redacted() {
        let cases: &[(&str, &str, usize)] = &[
            (
                "# note\nAKIAABCDEFGHIJKLMNOP",
                "# note\nREDACTED_AWSKEY_1",
                1,
            ),
            (
                "; note\nAKIAABCDEFGHIJKLMNOP",
                "; note\nREDACTED_AWSKEY_1",
                1,
            ),
            ("#AKIAABCDEFGHIJKLMNOP", "#REDACTED_AWSKEY_1", 1),
            // A comment line holding a key is still exempt.
            ("# AKIAABCDEFGHIJKLMNOP", "# AKIAABCDEFGHIJKLMNOP", 0),
            (
                "# old AKIAABCDEFGHIJKLMNOP\nAKIAQRSTUVWXYZ234567",
                "# old AKIAABCDEFGHIJKLMNOP\nREDACTED_AWSKEY_1",
                1,
            ),
        ];
        for (input, want, n) in cases {
            let mut snap = config_snapshot("/etc/app/app.ini", input);
            redact(&mut snap, &RedactOptions::default());
            assert_eq!(
                &snap.config.as_ref().unwrap().files[0].content,
                want,
                "{input:?}"
            );
            assert_eq!(snap.redactions.len(), *n, "{input:?}");
            assert!(
                matches!(
                    snap.redaction_state,
                    Some(RedactionState::FullyRedacted { .. })
                ),
                "{input:?}"
            );
            assert_eq!(
                scan_content(input, "/etc/app/app.ini").len(),
                *n,
                "{input:?}"
            );
        }
    }

    /// Two AWS key ids one separator apart are both found: the boundary
    /// after the first key is checked, not consumed, so it is still there
    /// to start the second match. `redact_string` replaces from the end,
    /// so the later key gets the lower number.
    #[test]
    fn test_adjacent_aws_keys_are_each_redacted() {
        let cases: &[(&str, &str)] = &[
            (
                "AKIA1111111111111111\nAKIA2222222222222222",
                "REDACTED_AWSKEY_2\nREDACTED_AWSKEY_1",
            ),
            (
                "AKIA1111111111111111 AKIA2222222222222222",
                "REDACTED_AWSKEY_2 REDACTED_AWSKEY_1",
            ),
            (
                "keys=AKIA1111111111111111,AKIA2222222222222222,AKIA1111111111111111",
                "keys=REDACTED_AWSKEY_1,REDACTED_AWSKEY_2,REDACTED_AWSKEY_1",
            ),
            // Still a boundary on each side: a longer run is not a key id.
            (
                "AKIA11111111111111112 XAKIA2222222222222222",
                "AKIA11111111111111112 XAKIA2222222222222222",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(redact_string(input), *want, "{input:?}");
            let lines: Vec<Option<i32>> = scan_content(input, "/etc/app.conf")
                .iter()
                .map(|f| f.line)
                .collect();
            assert_eq!(
                lines.len(),
                want.matches("REDACTED_AWSKEY_").count(),
                "{input:?}"
            );
        }
        let findings = scan_content(
            "AKIA1111111111111111\nAKIA2222222222222222",
            "/etc/app.conf",
        );
        let lines: Vec<Option<i32>> = findings.iter().map(|f| f.line).collect();
        assert_eq!(lines, vec![Some(1), Some(2)]);
    }

    /// A GitHub token is found by its prefix under any key or none, each
    /// token on a line its own finding, and a token-shaped run that is
    /// part of a longer name, or too short, is left alone. Fakes only:
    /// each body is built from repeated characters.
    #[test]
    fn test_github_tokens_are_redacted_by_prefix() {
        const TOKEN: &str = "REDACTED_GITHUB_TOKEN";
        let classic = |prefix: &str, fill: &str| format!("{prefix}{}", fill.repeat(36));
        let ghp = classic("ghp_", "A");
        let gho = classic("gho_", "b");
        let ghu = classic("ghu_", "3");
        let ghr = classic("ghr_", "D");
        let ghs = classic("ghs_", "e");
        let fine = format!("github_pat_{}_{}", "F".repeat(22), "g".repeat(59));
        // The stateless installation token: an app id, then a JWT.
        let stateless = format!(
            "ghs_12345_eyJ{}.eyJ{}.{}",
            "h".repeat(40),
            "i".repeat(300),
            "j-_".repeat(60)
        );
        let short = format!("ghp_{}", "K".repeat(35));
        let cases: Vec<(String, String)> = vec![
            // Under a key the generic pattern does not know.
            (
                format!("github_pat = {ghp}"),
                format!("github_pat = {TOKEN}_1"),
            ),
            (format!("GH_AUTH={fine}"), format!("GH_AUTH={TOKEN}_1")),
            // A flag argument on a unit's command line, after a space or
            // an `=`.
            (
                format!("ExecStart=/usr/bin/agent --token {gho} --verbose"),
                format!("ExecStart=/usr/bin/agent --token {TOKEN}_1 --verbose"),
            ),
            (
                format!("ExecStart=/usr/bin/agent --github-auth {ghu}"),
                format!("ExecStart=/usr/bin/agent --github-auth {TOKEN}_1"),
            ),
            (
                format!("ExecStart=/usr/bin/agent --token={ghu}"),
                format!("ExecStart=/usr/bin/agent --token={TOKEN}_1"),
            ),
            // In a URL: a query value under an unknown key, and userinfo.
            (
                format!("url=https://api.example.invalid/x?auth={ghr}&page=2"),
                format!("url=https://api.example.invalid/x?auth={TOKEN}_1&page=2"),
            ),
            (
                format!("https://{ghs}@github.com/o/r.git"),
                format!("https://{TOKEN}_1@github.com/o/r.git"),
            ),
            // Two tokens on one line, and one repeated.
            (
                format!("tokens: {ghp} {gho}"),
                format!("tokens: {TOKEN}_2 {TOKEN}_1"),
            ),
            (format!("{ghp},{ghp}"), format!("{TOKEN}_1,{TOKEN}_1")),
            // The stateless installation token is taken whole.
            (format!("APP={stateless} x"), format!("APP={TOKEN}_1 x")),
            // Under a known key it is still named for what it is.
            (format!("token={ghp}"), format!("token={TOKEN}_1")),
            // Part of a longer name on either side: not a token.
            (format!("x{ghp}"), format!("x{ghp}")),
            (format!("my_{ghp}"), format!("my_{ghp}")),
            (format!("{ghp}_suffix"), format!("{ghp}_suffix")),
            (format!("my{fine}"), format!("my{fine}")),
            // Shorter than any GitHub token, and a bare prefix.
            (
                format!("github_pat = {short}"),
                format!("github_pat = {short}"),
            ),
            (
                "name = github_pat_expiry".to_string(),
                "name = github_pat_expiry".to_string(),
            ),
        ];
        for (input, want) in &cases {
            assert_eq!(redact_string(input), want.as_str(), "{input:?}");
            assert_eq!(
                scan_content(input, "/etc/myapp/app.conf").len(),
                want.matches("REDACTED_").count(),
                "{input:?}"
            );
        }
    }

    /// A GitHub token on a comment line is redacted and reported at its
    /// line, in each comment syntax the file's parser has: commenting a
    /// token out does not revoke it. A keyed credential on a comment line
    /// beside it stays exempt.
    #[test]
    fn test_github_tokens_on_comment_lines_are_redacted() {
        const TOKEN: &str = "REDACTED_GITHUB_TOKEN";
        let ghp = format!("ghp_{}", "A".repeat(36));
        let gho = format!("gho_{}", "b".repeat(36));
        // (path, content, redacted content, finding lines)
        let cases: Vec<(&str, String, String, Vec<i32>)> = vec![
            (
                "/etc/myapp/app.conf",
                format!("[app]\n# github_pat = {ghp}\n"),
                format!("[app]\n# github_pat = {TOKEN}_1\n"),
                vec![2],
            ),
            // The marker is the pattern's boundary byte.
            (
                "/etc/myapp/app.conf",
                format!("#{ghp}\n"),
                format!("#{TOKEN}_1\n"),
                vec![1],
            ),
            (
                "/etc/php.ini",
                format!("[gh]\nx = 1\n; github_pat = {ghp}\n"),
                format!("[gh]\nx = 1\n; github_pat = {TOKEN}_1\n"),
                vec![3],
            ),
            (
                "/etc/systemd/system/agent.service",
                format!("[Service]\n; Environment=GH_AUTH={gho}\n#Environment=GH_AUTH={ghp}\n"),
                format!(
                    "[Service]\n; Environment=GH_AUTH={TOKEN}_2\n#Environment=GH_AUTH={TOKEN}_1\n"
                ),
                vec![2, 3],
            ),
            (
                "/etc/named.conf",
                format!("options {{\n  // github {gho}\n}};\n"),
                format!("options {{\n  // github {TOKEN}_1\n}};\n"),
                vec![2],
            ),
            // The keyed pattern still skips the comment line; the token
            // on it does not.
            (
                "/etc/myapp/app.conf",
                format!("# password=example\n# auth: {ghp}\n"),
                format!("# password=example\n# auth: {TOKEN}_1\n"),
                vec![2],
            ),
        ];
        for (path, input, want, lines) in &cases {
            let (out, findings) = redact_payload(input, path).expect("a token is redacted");
            assert_eq!(&out, want, "{path}: {input:?}");
            let mut got: Vec<i32> = findings.iter().filter_map(|f| f.line).collect();
            got.sort_unstable();
            assert_eq!(&got, lines, "{path}: {input:?}");
            assert!(
                findings
                    .iter()
                    .all(|f| f.finding_kind == Some(FindingKind::GenericCredential)),
                "{findings:?}"
            );
            let mut scanned: Vec<i32> = scan_content(input, path)
                .iter()
                .filter_map(|f| f.line)
                .collect();
            scanned.sort_unstable();
            assert_eq!(&scanned, lines, "scan_content {path}: {input:?}");
        }
    }

    /// Every credential on a line is masked, each with its own finding,
    /// not only the first match of each masker.
    #[test]
    fn test_url_maskers_mask_every_credential_on_a_line() {
        const PATH: &str = "/etc/environment";
        let token = "deploytoken0123456789xyz";
        let proxy_cases = [
            // Two passwords.
            (
                "M=https://a:pw1@h1 https://b:pw2@h2".to_string(),
                "M=https://a:[REDACTED]@h1 https://b:[REDACTED]@h2".to_string(),
                2,
            ),
            // Three passwords.
            (
                "https://a:pw1@h1,https://b:pw2@h2 ftp://c:pw3@h3".into(),
                "https://a:[REDACTED]@h1,https://b:[REDACTED]@h2 ftp://c:[REDACTED]@h3".into(),
                3,
            ),
            // The same credential repeated.
            (
                "https://a:same@h1 https://a:same@h1".into(),
                "https://a:[REDACTED]@h1 https://a:[REDACTED]@h1".into(),
                2,
            ),
            // A URL password and a bare proxy_password value on one line.
            (
                "proxy=http://u:pw1@p proxy_password=pw2".into(),
                "proxy=http://u:[REDACTED]@p proxy_password=[REDACTED]".into(),
                2,
            ),
            // A proxy_password value that is a URL is masked once, as the
            // URL's password.
            (
                "proxy_password=http://u:pw1@p".into(),
                "proxy_password=http://u:[REDACTED]@p".into(),
                1,
            ),
            // A password holding an `@` is masked to the authority's last
            // `@`, not cut at its first.
            (
                "https://deploy:p@s3cret@host/r".into(),
                "https://deploy:[REDACTED]@host/r".into(),
                1,
            ),
            (
                "https://u:a@b@c@host".into(),
                "https://u:[REDACTED]@host".into(),
                1,
            ),
            // An `@` in the path or query is not the authority's.
            (
                "https://u:p@s@host/x@y?to=a@b#c@d".into(),
                "https://u:[REDACTED]@host/x@y?to=a@b#c@d".into(),
                1,
            ),
            // Two such URLs on one line.
            (
                "M=https://a:p@1@h1/z@w https://b:q@2@h2".into(),
                "M=https://a:[REDACTED]@h1/z@w https://b:[REDACTED]@h2".into(),
                2,
            ),
            // An `@` user name, percent-encoded, keeps its user name.
            (
                "https://me%40corp.example:p@ss@host".into(),
                "https://me%40corp.example:[REDACTED]@host".into(),
                1,
            ),
            // An authority with no `@`: a raw `/` in the password still
            // runs to the first `@`, as before.
            (
                "https://u:pa/ss@host".into(),
                "https://u:[REDACTED]@host".into(),
                1,
            ),
        ];
        for (input, want, count) in proxy_cases {
            let (out, findings) = mask_proxy_credentials(&input, PATH);
            assert_eq!(out, want, "{input}");
            assert_eq!(findings.len(), count, "{input}");
        }

        let token_cases = [
            (
                format!("https://{token}@h1 https://{token}@h2"),
                "https://[REDACTED]@h1 https://[REDACTED]@h2".to_string(),
                2,
            ),
            (
                format!(
                    "https://{token}@h1 https://ghp_{}@github.com",
                    "x".repeat(36)
                ),
                "https://[REDACTED]@h1 https://[REDACTED]@github.com".into(),
                2,
            ),
            // A token holding an `@`, with an `@` in the path after it.
            (
                format!("https://{token}@x@h1/p@q https://{token}@h2"),
                "https://[REDACTED]@h1/p@q https://[REDACTED]@h2".into(),
                2,
            ),
        ];
        for (input, want, count) in token_cases {
            let (out, findings) = mask_url_user_names(&input, PATH);
            assert_eq!(out, want, "{input}");
            assert_eq!(findings.len(), count, "{input}");
        }
    }

    /// Where a value ends follows the file's format. A quoted Wi-Fi PSK is
    /// taken whole. In an INI-style file or a crontab a credential key that
    /// opens its line has the rest of the line as its value, as the INI
    /// readers and cron read it; in a format whose values end at whitespace (a command, a
    /// shell file) it does not, so the fields after it stay.
    #[test]
    fn test_value_boundaries_follow_the_format() {
        let whole: &[(&str, &str, &[&str])] = &[
            (
                "/etc/wpa_supplicant/wpa_supplicant.conf",
                "network={\n  psk=\"correct horse battery staple\"\n}\n",
                &["horse", "battery", "staple"],
            ),
            (
                "/etc/NetworkManager/system-connections/home.nmconnection",
                "[wifi-security]\npsk=correct horse battery\n",
                &["horse", "battery"],
            ),
            (
                "/etc/app/app.ini",
                "[db]\npassword=alpha bravo\n",
                &["alpha", "bravo"],
            ),
            (
                "/etc/app/app.conf",
                "  db_password = alpha bravo charlie  \n",
                &["alpha", "bravo", "charlie"],
            ),
            (
                "/opt/app/.env",
                "API_TOKEN=alpha bravo\n",
                &["alpha", "bravo"],
            ),
            (
                "/etc/cron.d/backup",
                "PASSWORD=alpha bravo\n",
                &["alpha", "bravo"],
            ),
            (
                "/etc/cron.d/backup.rpmsave",
                "PASSWORD=alpha bravo\n",
                &["alpha", "bravo"],
            ),
            (
                "/etc/crontab",
                "MAILTO=root\n  DB_PASSWORD = \"alpha\" bravo\n",
                &["alpha", "bravo"],
            ),
            (
                "/var/spool/cron/alice",
                "PASSWORD=alpha bravo\n",
                &["alpha", "bravo"],
            ),
        ];
        for (path, input, secrets) in whole {
            let mut snap = config_snapshot(path, input);
            redact(&mut snap, &RedactOptions::default());
            let out = &snap.config.as_ref().unwrap().files[0].content;
            for secret in *secrets {
                assert!(!out.contains(secret), "{path}: {secret} survives: {out}");
            }
            assert!(out.ends_with('\n'), "{path}: {out:?}");
        }
        // The kernel argument after a value, a command after an inline
        // assignment, and a value that does not open its line keep what
        // follows them.
        let kept: &[(&str, &str, &str, &str)] = &[
            (
                "/etc/cron.d/backup",
                "0 2 * * * root DB_PASSWORD=alpha /usr/bin/backup --full\n",
                "alpha",
                "/usr/bin/backup --full",
            ),
            (
                "/var/spool/cron/alice",
                "@daily DB_PASSWORD=alpha /usr/bin/backup --full\n",
                "alpha",
                "/usr/bin/backup --full",
            ),
            (
                "/etc/cron.daily/backup",
                "DB_PASSWORD=alpha /usr/bin/backup --full\n",
                "alpha",
                "/usr/bin/backup --full",
            ),
            (
                "/etc/sysconfig/app",
                "PASSWORD=alpha OTHER=bravo\n",
                "alpha",
                "OTHER=bravo",
            ),
            (
                "/etc/app/app.conf",
                "opts = password=alpha retries=3\n",
                "alpha",
                "retries=3",
            ),
        ];
        for (path, input, secret, rest) in kept {
            let mut snap = config_snapshot(path, input);
            redact(&mut snap, &RedactOptions::default());
            let out = &snap.config.as_ref().unwrap().files[0].content;
            assert!(!out.contains(secret), "{path}: {secret} survives: {out}");
            assert!(out.contains(rest), "{path}: {rest} lost: {out}");
        }
    }

    /// rpm's copy of an INI-style file (`.rpmsave`, `.rpmnew`, `.rpmorig`,
    /// or several) is redacted in the file's format: a credential value,
    /// a proxy password's included, runs to the end of its line, and one
    /// that starts with an NSS or PAM word is still a secret. No secret
    /// byte is left anywhere in the serialized snapshot, and each finding
    /// names the copy's own path.
    #[test]
    fn rpm_copies_of_ini_files_are_redacted_in_the_files_format() {
        const PATHS: [&str; 5] = [
            "/etc/app/app.ini.rpmsave",
            "/etc/app/app.conf.rpmnew",
            "/etc/app/app.cnf.rpmorig",
            "/etc/app/app.properties.rpmnew.rpmsave",
            "/etc/dnf/dnf.conf.rpmsave",
        ];
        const CONTENT: &str = "[db]\npassword=alpha7 bravo7\n\
             service_password=files charlie7\n\
             proxy_password=delta7 echo7\n";
        const SECRETS: [&str; 5] = ["alpha7", "bravo7", "charlie7", "delta7", "echo7"];
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: PATHS
                .iter()
                .map(|path| ConfigFileEntry {
                    path: path.to_string(),
                    content: CONTENT.to_string(),
                    ..Default::default()
                })
                .collect(),
        });
        redact(&mut snapshot, &RedactOptions::default());
        let serialized = serde_json::to_string(&snapshot).expect("the snapshot serializes");
        for secret in SECRETS {
            assert!(
                !serialized.contains(secret),
                "{secret} survives: {serialized}"
            );
        }
        for path in PATHS {
            assert!(
                snapshot.redactions.iter().any(|f| f.path == path),
                "no finding names {path}"
            );
        }
        let (out, _) = mask_proxy_credentials("proxy_password=delta7 echo7", PATHS[4]);
        assert_eq!(out, "proxy_password=[REDACTED]");
    }

    /// rpm's copy of a `.repo` file, with no `.repo` file at its base
    /// name and so no repo inventory entry, takes the repo URL scrub: a
    /// credential that runs on over a continuation line leaves no byte in
    /// the serialized snapshot, and each finding names the copy.
    #[test]
    fn rpm_copies_of_repo_files_take_the_repo_url_scrub() {
        const PATHS: [&str; 4] = [
            "/etc/yum.repos.d/vendor.repo.rpmsave",
            "/etc/yum.repos.d/vendor.repo.rpmnew",
            "/etc/yum.repos.d/vendor.repo.rpmorig",
            "/etc/yum.repos.d/vendor.repo.rpmnew.rpmsave",
        ];
        const CONTENT: &str =
            "[vendor]\ngpgkey=file://keys:orchid92\n  tulip17@repo.example.invalid/K\n";
        const SECRETS: [&str; 2] = ["orchid92", "tulip17"];
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: PATHS
                .iter()
                .map(|path| ConfigFileEntry {
                    path: path.to_string(),
                    content: CONTENT.to_string(),
                    ..Default::default()
                })
                .collect(),
        });
        redact(&mut snapshot, &RedactOptions::default());
        let serialized = serde_json::to_string(&snapshot).expect("the snapshot serializes");
        for secret in SECRETS {
            assert!(
                !serialized.contains(secret),
                "{secret} survives: {serialized}"
            );
        }
        for path in PATHS {
            assert!(
                snapshot.redactions.iter().any(|f| f.path == path),
                "no finding names {path}"
            );
        }
    }

    /// The configuration copy of a compose file takes the compose pass, and so
    /// does rpm's copy of one.
    #[test]
    fn a_compose_file_in_the_configuration_takes_the_compose_pass() {
        for path in ["/etc/app/compose.yml", "/etc/app/compose.yml.rpmsave"] {
            let mut snapshot = InspectionSnapshot::new();
            snapshot.config = Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: path.into(),
                    content: "    environment:\n      WEB_AUTHN: orchid92\n".into(),
                    ..Default::default()
                }],
            });
            redact(&mut snapshot, &RedactOptions::default());
            assert_eq!(
                snapshot.config.unwrap().files[0].content,
                "    environment:\n      WEB_AUTHN: <REDACTED>\n"
            );
            assert_eq!(snapshot.redactions.len(), 1, "{:?}", snapshot.redactions);
            assert_eq!(snapshot.redactions[0].line, Some(2));
        }
    }

    /// A `proxy_password=` value is read as dnf reads it: to the end of
    /// its line when the key opens the line, whole when quoted, and to
    /// the next whitespace elsewhere.
    #[test]
    fn test_proxy_password_value_boundaries() {
        let cases = [
            ("proxy_password=alpha bravo", "proxy_password=[REDACTED]"),
            (
                "  proxy_password = alpha bravo ",
                "  proxy_password = [REDACTED] ",
            ),
            (
                r#"proxy_password="alpha bravo""#,
                "proxy_password=[REDACTED]",
            ),
            (
                r#"opts proxy_password="alpha bravo" retries=3"#,
                "opts proxy_password=[REDACTED] retries=3",
            ),
            (
                "opts proxy_password=alpha retries=3",
                "opts proxy_password=[REDACTED] retries=3",
            ),
        ];
        for (input, want) in cases {
            let (out, findings) = mask_proxy_credentials(input, "/etc/dnf/dnf.conf");
            assert_eq!(out, want, "{input}");
            assert_eq!(findings.len(), 1, "{input}");
        }
    }

    /// A `proxy_password=` that opens a line runs to the line's end only
    /// in a file whose format reads it so. In a shell file or a command,
    /// whitespace ends the value and the command after it stays.
    #[test]
    fn proxy_password_in_shell_keeps_the_command() {
        let (out, _) = redact_payload(
            "proxy_password=alpha /usr/bin/backup --full\n",
            "/opt/jobs/backup.sh",
        )
        .unwrap();
        assert!(!out.contains("alpha"), "{out}");
        assert!(out.contains("/usr/bin/backup --full"), "{out}");

        for path in ["/opt/jobs/backup.sh", "etc/profile.d/proxy.sh"] {
            let (out, findings) =
                mask_proxy_credentials("proxy_password=alpha /usr/bin/backup --full", path);
            assert_eq!(
                out, "proxy_password=[REDACTED] /usr/bin/backup --full",
                "{path}"
            );
            assert_eq!(findings.len(), 1, "{path}");
        }
        // The INI form still takes the rest of the line.
        let (out, _) = mask_proxy_credentials("proxy_password=alpha bravo", "etc/dnf/dnf.conf");
        assert_eq!(out, "proxy_password=[REDACTED]");
    }

    /// A URL credential in a kernel argument is that argument's secret,
    /// password or user name alike: its whole value becomes one
    /// token, as a credential parameter's does, so the kargs file leaves
    /// the argument out and names it as owed. A URL with no credential is
    /// carried as written.
    #[test]
    fn a_url_credential_in_a_kernel_argument_replaces_its_value() {
        let token = "deploytoken0123456789xyz";
        let cmdline = format!(
            "root=/dev/vda1 inst.repo=https://u:cmdlinepw8812@host/os/ \
             ignition.config.url=https://{token}@h/c.ign \
             inst.stage2=https://mirror.example/os/ quiet"
        );
        assert_eq!(scan_content(&cmdline, KERNEL_CMDLINE_PATH).len(), 3);
        let redacted = redacted_kernel_cmdline(&cmdline);
        for secret in ["cmdlinepw8812", token, "u:", "@host"] {
            assert!(!redacted.contains(secret), "{secret}: {redacted}");
        }

        let mut snap = InspectionSnapshot::new();
        snap.kernel_boot = Some(inspectah_core::types::kernelboot::KernelBootSection {
            cmdline: cmdline.clone(),
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());
        let shipped = &snap.kernel_boot.as_ref().unwrap().cmdline;
        assert_eq!(
            without_token_numbers(shipped),
            without_token_numbers(&redacted),
        );
        assert!(
            shipped.contains("inst.stage2=https://mirror.example/os/"),
            "{shipped}"
        );
        // The scan's defaults write the rows from the redacted line.
        crate::defaults::decide_host(&mut snap);
        assert_eq!(
            crate::render::configtree::owed_kernel_arguments(&snap),
            ["inst.repo=<value>", "ignition.config.url=<value>"]
        );
    }

    /// The URL credential edits a payload takes: one per credential, mixed
    /// password and user name forms alike, each with its own finding on the
    /// right line, and none of the secrets left in the output.
    #[test]
    fn test_url_credential_edits_are_one_per_credential() {
        let token = "deploytoken0123456789xyz";
        let content = format!(
            "clean line\n\
             M=https://a:pw1@h1 https://{token}@h2 https://b:pw2@h3 https://a:pw1@h1\n"
        );
        let (edits, unedited) = url_credential_edits(&content, Source::File("/opt/app/.env"), &[]);
        assert!(unedited.is_empty());
        assert_eq!(edits.len(), 7);
        let sources: Vec<&str> = edits
            .iter()
            .map(|e| {
                assert_eq!(e.findings.len(), 1);
                assert_eq!(e.findings[0].line, Some(2));
                assert_eq!(e.text, "[REDACTED]");
                e.findings[0].source.as_str()
            })
            .collect();
        assert_eq!(
            sources.iter().filter(|s| **s == "url_user_name").count(),
            4,
            "{sources:?}"
        );
        let (out, findings) = apply_payload_edits(&content, edits);
        assert_eq!(findings.len(), 7);
        for secret in ["pw1", "pw2", token] {
            assert!(!out.contains(secret), "{secret} survives: {out}");
        }
        assert_eq!(out.matches("[REDACTED]").count(), 7, "{out}");

        // Passwords and a token holding an `@`: still one edit each, and
        // no tail of any left behind.
        let content = format!(
            "M=https://a:p@tail1@h1/x@y https://{token}@tail2@h2 https://b:q@r@tail3@h3?u=v@w\n"
        );
        let (edits, unedited) = url_credential_edits(&content, Source::File("/opt/app/.env"), &[]);
        assert!(unedited.is_empty());
        assert_eq!(edits.len(), 5);
        let (out, findings) = apply_payload_edits(&content, edits);
        assert_eq!(findings.len(), 5);
        assert_eq!(
            out,
            "M=https://[REDACTED]:[REDACTED]@h1/x@y https://[REDACTED]@h2 https://[REDACTED]:[REDACTED]@h3?u=v@w\n"
        );
    }

    /// The proxy masker's `proxy_password =` stays on its line: with an
    /// empty value it matches nothing, rather than taking the next line as
    /// the password, as the generic credential pattern already does.
    #[test]
    fn test_proxy_password_masking_stays_on_its_line() {
        for input in ["proxy_password =\nnext=1", "proxy_password\n= next"] {
            let (out, findings) = mask_proxy_credentials(input, "/etc/dnf/dnf.conf");
            assert_eq!(out, input, "{input:?}");
            assert!(findings.is_empty(), "{input:?}");
        }
        let (out, findings) =
            mask_proxy_credentials("proxy_password =\thunter2", "/etc/dnf/dnf.conf");
        assert_eq!(out, "proxy_password =\t[REDACTED]");
        assert_eq!(findings.len(), 1);
    }

    /// A user name with a raw `?` or `#` is malformed, but its password is
    /// still masked, as it was before the last-`@` rule, and so is the
    /// user name; the password beside an empty user name is masked too.
    /// Each runs through the payload pass; the password masker alone
    /// leaves the user name.
    #[test]
    fn test_url_password_masked_under_any_user_name() {
        let cases = [
            (
                "https://u?name:qmarkpw8812@host/r",
                "https://u?name:[REDACTED]@host/r",
                "https://[REDACTED]:[REDACTED]@host/r",
                2,
            ),
            (
                "https://u#name:hashpw8812@host/r",
                "https://u#name:[REDACTED]@host/r",
                "https://[REDACTED]:[REDACTED]@host/r",
                2,
            ),
            (
                "https://:emptyuserpw8812@host/r",
                "https://:[REDACTED]@host/r",
                "https://:[REDACTED]@host/r",
                1,
            ),
        ];
        for (input, password_masked, want, count) in cases {
            let (out, findings) = mask_proxy_credentials(input, "/etc/environment");
            assert_eq!(out, password_masked, "{input}");
            assert_eq!(findings.len(), 1, "{input}");
            let (text, findings) =
                redact_payload(&format!("M={input}\n"), "/opt/app/.env").expect("redacted");
            assert_eq!(text, format!("M={want}\n"), "{input}");
            assert_eq!(findings.len(), count, "{input}");
        }
    }

    /// A token standing as the user name is masked when a password
    /// follows it, empty or not: the password does not make the token any
    /// less of a credential.
    #[test]
    fn test_token_user_name_masked_beside_a_password() {
        let token = "abcdefghijklmnopqrstuvwx";
        let cases = [
            (
                format!("https://{token}:x-oauth-basic@host/r"),
                "https://[REDACTED]:[REDACTED]@host/r",
                2,
            ),
            (
                format!("https://{token}:@host/r"),
                "https://[REDACTED]:@host/r",
                1,
            ),
            (
                format!("https://ghp_{}:x-oauth-basic@github.com/r", "y".repeat(36)),
                "https://[REDACTED]:[REDACTED]@github.com/r",
                2,
            ),
        ];
        for (input, want, count) in cases {
            let (text, findings) =
                redact_payload(&format!("{input}\n"), "/opt/app/repo.cfg").expect("redacted");
            assert_eq!(text, format!("{want}\n"), "{input}");
            assert_eq!(findings.len(), count, "{input}");
            // The git remote pass masks the password, then the token.
            let (masked, _) = mask_proxy_credentials(&input, "/srv/app");
            let (masked, _) = mask_url_user_names(&masked, "/srv/app");
            assert_eq!(masked, want, "{input}");
        }
        // A long host name before a port is no user name.
        let host = "https://artifactory-prod-server01:8081/r";
        assert_eq!(mask_url_user_names(host, "/srv/app").0, host);
    }

    /// Every URL user name is masked, whatever it looks like: a plain
    /// name, a short token, a JWT, a percent-encoded or base64 value. One
    /// rule, so a token that does not look like one never ships. A URL
    /// with no user information, an empty user name, or an `@` in its
    /// path, query or outside a URL is left alone.
    #[test]
    fn test_every_url_user_name_is_masked() {
        let cases: &[(&str, &str, usize)] = &[
            ("https://alice@host/", "https://[REDACTED]@host/", 1),
            ("https://abc123@host/r", "https://[REDACTED]@host/r", 1),
            (
                "https://eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln_x-y@host/r",
                "https://[REDACTED]@host/r",
                1,
            ),
            (
                "https://me%40corp.example@host/",
                "https://[REDACTED]@host/",
                1,
            ),
            ("https://YWJjZGVmZw==@host/", "https://[REDACTED]@host/", 1),
            ("https://YWJjZA=@host/", "https://[REDACTED]@host/", 1),
            // Beside a password, the user name alone: the password is
            // the proxy masker's.
            (
                "https://alice:s3cret@host/",
                "https://[REDACTED]:s3cret@host/",
                1,
            ),
            ("https://alice:@host/", "https://[REDACTED]:@host/", 1),
            // Every URL on the line.
            (
                "M=https://alice@h1 https://bob@h2/r ssh://git@h3/r.git",
                "M=https://[REDACTED]@h1 https://[REDACTED]@h2/r ssh://[REDACTED]@h3/r.git",
                3,
            ),
            // No user information: unchanged.
            ("https://host/", "https://host/", 0),
            ("https://@host/", "https://@host/", 0),
            ("https://:pw@host/", "https://:pw@host/", 0),
            ("https://host:8443/r", "https://host:8443/r", 0),
            (
                "https://host/x@y?to=a@b#c@d",
                "https://host/x@y?to=a@b#c@d",
                0,
            ),
            (
                "https://host/r mail bob@example.com",
                "https://host/r mail bob@example.com",
                0,
            ),
            ("owner=bob@example.com", "owner=bob@example.com", 0),
        ];
        for &(input, want, count) in cases {
            let (out, findings) = mask_url_user_names(input, "/srv/app");
            assert_eq!(out, want, "{input}");
            assert_eq!(findings.len(), count, "{input}");
        }

        // Through the URL pass, the password beside the user name is
        // masked too, each its own finding.
        let (text, findings) =
            redact_payload("url=https://alice:s3cret@host/r\n", "/opt/app/remote.cfg")
                .expect("redacted");
        assert_eq!(text, "url=https://[REDACTED]:[REDACTED]@host/r\n");
        assert_eq!(findings.len(), 2, "{findings:#?}");
    }

    /// A user name's finding says a user name was masked, not that a
    /// token was found: the name is not necessarily a secret.
    #[test]
    fn test_url_user_name_finding_does_not_claim_a_token() {
        let (_, findings) = mask_url_user_names("https://alice@host/", "/srv/app");
        let [finding] = findings.as_slice() else {
            panic!("one finding: {findings:#?}");
        };
        assert_eq!(finding.source, "url_user_name");
        assert_eq!(finding.pattern, "url_user_name");
        assert!(
            !finding.remediation.to_lowercase().contains("token"),
            "{}",
            finding.remediation
        );
    }

    /// An unmanaged symlink whose target URL carries a user name is
    /// withheld, its target masked, as one carrying a password is; a
    /// target URL with no user name is not.
    #[test]
    fn test_link_target_with_a_url_user_name_is_withheld() {
        let (masked, finding) =
            screen_link_target("/opt/app/current", "https://alice@host.example/repo")
                .expect("withheld");
        assert_eq!(masked, "https://[REDACTED]@host.example/repo");
        assert_eq!(finding.pattern, "credential_link_target");
        assert_eq!(
            screen_link_target("/opt/app/current", "https://host.example/a@b"),
            None
        );
    }

    /// A user name spelled like a placeholder is the host's own text: the
    /// spelling proves nothing about who wrote it. Each is masked on the
    /// first pass, through the line masker, the content pass and the
    /// link screen.
    #[test]
    fn test_placeholder_spelled_user_name_is_masked_on_the_first_pass() {
        for name in ["REDACTED_SUPERSECRETTOKEN_1", "REDACTED"] {
            let input = format!("url=https://{name}@host/r");
            let (out, findings) = mask_url_user_names(&input, "/srv/app");
            assert_eq!(out, "url=https://[REDACTED]@host/r", "{input}");
            assert_eq!(findings.len(), 1, "{input}");

            let mut snap = config_snapshot("/etc/app/app.conf", &format!("{input}\n"));
            redact(&mut snap, &RedactOptions::default());
            assert_eq!(
                snap.config.as_ref().unwrap().files[0].content,
                "url=https://[REDACTED]@host/r\n",
                "{input}"
            );
            assert!(
                snap.redactions.iter().any(|f| f.source == "url_user_name"),
                "{input}: {:#?}",
                snap.redactions
            );

            let (masked, _) =
                screen_link_target("/opt/app/current", &format!("https://{name}@host/r"))
                    .expect("withheld");
            assert_eq!(masked, "https://[REDACTED]@host/r", "{name}");
        }
    }

    /// A pattern match that is all inside a URL user name takes the user
    /// name's mask, not a token: every URL user name reads `[REDACTED]`
    /// after one pass, and a second pass, which cannot tell a token from
    /// the host's own text, finds nothing to change.
    #[test]
    fn test_token_user_name_reads_as_a_user_name_and_is_stable() {
        let input = "url=https://AKIA0123456789ABCDEF@host/r\n";
        let want = "url=https://[REDACTED]@host/r\n";
        let mut snap = config_snapshot("/etc/app/app.conf", input);
        redact(&mut snap, &RedactOptions::default());
        assert_eq!(snap.config.as_ref().unwrap().files[0].content, want);
        let patterns: Vec<_> = snap.redactions.iter().map(|f| f.pattern.as_str()).collect();
        assert_eq!(patterns, ["url_user_name"], "{:#?}", snap.redactions);
        redact(&mut snap, &RedactOptions::default());
        assert_eq!(snap.config.as_ref().unwrap().files[0].content, want);

        let (text, _) = redact_payload(input, "/opt/app/app.conf").expect("redacted");
        assert_eq!(text, want);
    }

    /// A scrubber that replaced a URL's whole user information earlier in
    /// the same pass (a `.repo` file's, a manifest's) leaves its
    /// placeholder where it wrote it, and the user name masker does not
    /// mask it again: one finding for that credential, and a second
    /// `redact` changes nothing. A user name that scrubber did not write
    /// is masked, however it is spelled.
    #[test]
    fn test_user_name_masker_skips_only_what_a_scrubber_wrote() {
        use inspectah_core::types::rpm::{RepoFile, RpmSection};
        const REPO: &str = "/etc/yum.repos.d/custom.repo";
        let repo = "[custom]\n\
            baseurl=https://alice@repo.example.invalid/rpm/\n\
            metalink=https://REDACTED_SUPERSECRETTOKEN_1@meta.example.invalid/m\n";
        let repo_want = "[custom]\n\
            baseurl=https://REDACTED@repo.example.invalid/rpm/\n\
            metalink=https://REDACTED@meta.example.invalid/m\n";
        let package_json = "{\n  \"publishConfig\": {\n    \
            \"registry\": \"https://deploy:s3cret@npm.corp.example.com/\"\n  },\n  \
            \"dependencies\": {\n    \
            \"x\": \"git+https://REDACTED_SUPERSECRETTOKEN_1@git.example.com/x.git\"\n  }\n}\n";
        let package_want = "{\n  \"publishConfig\": {\n    \
            \"registry\": \"https://REDACTED@npm.corp.example.com/\"\n  },\n  \
            \"dependencies\": {\n    \
            \"x\": \"git+https://[REDACTED]@git.example.com/x.git\"\n  }\n}\n";

        let mut snap = config_snapshot(REPO, repo);
        snap.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: REPO.into(),
                content: repo.into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let mut manifest_files = std::collections::BTreeMap::new();
        manifest_files.insert("package.json".to_string(), package_json.to_string());
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/srv/web".into(),
                manifest_files,
                ..Default::default()
            }],
            ..Default::default()
        });

        let read = |snap: &InspectionSnapshot| {
            (
                snap.config.as_ref().unwrap().files[0].content.clone(),
                snap.rpm.as_ref().unwrap().repo_files[0].content.clone(),
                snap.non_rpm_software.as_ref().unwrap().items[0].manifest_files["package.json"]
                    .clone(),
            )
        };
        redact(&mut snap, &RedactOptions::default());
        let first = read(&snap);
        assert_eq!(
            first,
            (
                repo_want.to_string(),
                repo_want.to_string(),
                package_want.to_string()
            )
        );
        let user_names: Vec<_> = snap
            .redactions
            .iter()
            .filter(|f| f.source == "url_user_name")
            .map(|f| f.path.as_str())
            .collect();
        assert_eq!(
            user_names,
            ["/srv/web/package.json"],
            "{:#?}",
            snap.redactions
        );

        redact(&mut snap, &RedactOptions::default());
        assert_eq!(read(&snap), first, "a second redact changed the text");
    }

    /// A password with a space or tab in it, which the PostgreSQL and
    /// MongoDB patterns read, does not leave the user name before it:
    /// wherever a password detector reads user information, its user name
    /// is masked in the same pass.
    #[test]
    fn test_user_name_before_a_spaced_password_is_masked() {
        let cases = [
            "postgres://abc123:two words@db/app",
            "postgresql://abc123:tab\tbed@db/app",
            "mongodb://abc123:two words@db/app",
            "mongodb+srv://abc123:tab\tbed@cluster.example.com",
            "postgres://abc@123:two words@db/app",
            "mongodb://abc@123:two words@db/app",
        ];
        // Every part of a user name, including one that holds an `@`.
        let user_name_parts = ["abc", "123"];
        for url in cases {
            let input = format!("url={url}\n");
            let mut snap = config_snapshot("/etc/app/app.conf", &input);
            redact(&mut snap, &RedactOptions::default());
            let out = &snap.config.as_ref().unwrap().files[0].content;
            for secret in user_name_parts.iter().chain(&["two words", "tab\tbed"]) {
                assert!(
                    !out.contains(secret),
                    "{secret:?} survives {url:?}: {out:?}"
                );
            }
            assert!(out.contains("://[REDACTED]:REDACTED_"), "{out:?}");

            let (text, _) = redact_payload(&input, "/opt/app/app.conf").expect("redacted");
            let (masked, _) = mask_url_user_names(url, "/srv/app");
            for part in user_name_parts {
                assert!(!text.contains(part), "{part:?} survives {url:?}: {text:?}");
                assert!(
                    !masked.contains(part),
                    "{part:?} survives {url:?}: {masked:?}"
                );
            }
        }
    }

    /// A user name with no password is bounded only by what RFC 3986
    /// never allows in userinfo: it never runs across a double quote, a
    /// bracket, a brace or whitespace into the next value. Every
    /// character userinfo may hold, `'`, `,` and `;` included, is part of
    /// the name, so a value separated from the next by one of those three
    /// is over-masked rather than a user name holding one shipping raw.
    #[test]
    fn test_url_user_name_does_not_cross_value_boundaries() {
        let unchanged = [
            r#"["https://host","alice@example.com"]"#,
            "<url>https://host</url><mail>alice@example.com</mail>",
            "<a href=https://host>alice@example.com</a>",
            "{url = https://host}alice@example.com",
            "https://host\talice@example.com",
        ];
        for input in unchanged {
            let (out, findings) = mask_url_user_names(input, "/srv/app");
            assert_eq!(out, input);
            assert!(findings.is_empty(), "{input}: {findings:#?}");
            let content = format!("{input}\n");
            assert_eq!(
                redact_payload(&content, "/opt/app/app.conf"),
                None,
                "{input}"
            );
        }

        let masked = [
            (
                r#"{"url":"https://alice@host","contact":"bob@example.com"}"#,
                r#"{"url":"https://[REDACTED]@host","contact":"bob@example.com"}"#,
            ),
            ("https://me%40corp@host/", "https://[REDACTED]@host/"),
            ("https://first.last@host/", "https://[REDACTED]@host/"),
            (
                "https://a-b_c~d!e$f&g+h=i@host/",
                "https://[REDACTED]@host/",
            ),
            ("https://a(b)*c@host/", "https://[REDACTED]@host/"),
            (
                "url=https://abc,123@host/r",
                "url=https://[REDACTED]@host/r",
            ),
            (
                "url=https://abc;123@host/r",
                "url=https://[REDACTED]@host/r",
            ),
            (
                "url=https://abc'123@host/r",
                "url=https://[REDACTED]@host/r",
            ),
        ];
        for (input, want) in masked {
            let (out, findings) = mask_url_user_names(input, "/srv/app");
            assert_eq!(out, want, "{input}");
            assert_eq!(findings.len(), 1, "{input}");
            let content = format!("{input}\n");
            let (text, _) = redact_payload(&content, "/opt/app/app.conf").expect(input);
            assert_eq!(text, format!("{want}\n"), "{input}");
        }
        for target in [
            "https://abc,123@host/r",
            "https://abc;123@host/r",
            "https://abc'123@host/r",
        ] {
            let (screened, finding) = screen_link_target("/opt/app/current", target).expect(target);
            assert_eq!(screened, "https://[REDACTED]@host/r", "{target}");
            assert_eq!(finding.pattern, "credential_link_target");
        }

        // Never under-redact: a value separated from the next by `'`, `,`
        // or `;`, all legal in userinfo, reads as one user name with the
        // next value, and is over-masked. No part of a user name ships.
        let over_masked = [
            "export URL=https://host;CONTACT=alice@example.com",
            "MIRRORS=https://host,alice@example.com",
            "['https://host','alice@example.com']",
            "export URL=https://alice@host;CONTACT=bob@example.com",
        ];
        for input in over_masked {
            let (out, findings) = mask_url_user_names(input, "/srv/app");
            for name in ["alice", "bob"] {
                assert!(!out.contains(name), "{input}: {out}");
            }
            assert!(out.contains("://[REDACTED]@example.com"), "{input}: {out}");
            assert_eq!(findings.len(), 1, "{input}");
        }
    }

    /// A network-path reference (`//user@host/path`, no scheme) that is
    /// a value, after `=`, `:` and a space, or a quote, or the whole
    /// text, has its user name and password masked as a URL's are, and
    /// a symlink to one is withheld. A path with `//` in it, a share name
    /// with no user information, an `//` comment line inside a file and
    /// an SSH destination are not network-path references.
    #[test]
    fn test_network_path_reference_user_information_is_masked() {
        let masked = [
            ("url=//abc123@host/r", "url=//[REDACTED]@host/r"),
            ("url = //abc123@host/r", "url = //[REDACTED]@host/r"),
            ("url: //abc123@host/r", "url: //[REDACTED]@host/r"),
            (
                r#"{"url":"//abc123@host/r"}"#,
                r#"{"url":"//[REDACTED]@host/r"}"#,
            ),
            ("src='//abc123@host/r'", "src='//[REDACTED]@host/r'"),
            (
                "url=//abc123:s3cret@host/r",
                "url=//[REDACTED]:[REDACTED]@host/r",
            ),
            ("//abc123@host/r", "//[REDACTED]@host/r"),
        ];
        for (input, want) in masked {
            let content = format!("{input}\n");
            let (text, findings) = redact_payload(&content, "/opt/app/app.conf").expect(input);
            assert_eq!(text, format!("{want}\n"), "{input}");
            assert!(!findings.is_empty(), "{input}");
        }
        let (target, finding) =
            screen_link_target("/opt/app/current", "//abc123@host/r").expect("withheld");
        assert_eq!(target, "//[REDACTED]@host/r");
        assert_eq!(finding.pattern, "credential_link_target");

        let unchanged = [
            "path=/srv//data@x",
            "share=//server/share",
            "//server/share",
            "a = 1\n//alice@example.com wrote this\n",
            "ssh alice@host",
            "url=git@github.com:org/repo",
            "remote = git@github.com:org/repo.git",
        ];
        for input in unchanged {
            let content = if input.ends_with('\n') {
                input.to_string()
            } else {
                format!("{input}\n")
            };
            assert_eq!(
                redact_payload(&content, "/opt/app/app.conf"),
                None,
                "{input}"
            );
        }
        assert_eq!(
            screen_link_target("/opt/app/current", "//server/share"),
            None
        );
        assert_eq!(screen_link_target("/opt/app/current", "/srv//data@x"), None);
    }

    /// Two credentials whose ranges partly overlap are masked as one span
    /// over both, never by dropping one of them.
    #[test]
    fn test_partially_overlapping_url_credentials_are_merged() {
        let token = "abcdefghijklmnopqrstuvwx";
        let line = format!("https://{token}@proxy_password=tail@host\n");
        let (text, findings) = redact_payload(&line, "/opt/app/.env").expect("redacted");
        for secret in [token, "tail"] {
            assert!(!text.contains(secret), "{secret} survives: {text}");
        }
        assert_eq!(findings.len(), 1, "{text}");

        // A proxy_password value with a password before a URL in it.
        let (out, findings) =
            mask_proxy_credentials("proxy_password=hunter2,https://u:pw@h", "/etc/dnf/dnf.conf");
        assert!(!out.contains("hunter2"), "{out}");
        assert!(!out.contains(":pw@"), "{out}");
        assert_eq!(findings.len(), 1, "{out}");
    }

    /// The merge of the URL maskers' edits does a bounded amount of work
    /// per credential, however many share a line: each candidate is
    /// compared with a constant number of others, not with every one.
    #[test]
    fn test_url_credential_merge_is_linear_on_a_dense_line() {
        const PAIRS: usize = 5_000;
        let unit = "https://u:p@h https://deploytoken0123456789xyz@h proxy_password=x ";
        let line = unit.repeat(PAIRS);
        MERGE_STEPS.with(|n| n.set(0));
        let (text, findings) = redact_payload(&line, "/opt/app/.env").expect("redacted");
        let steps = MERGE_STEPS.with(std::cell::Cell::get);
        assert_eq!(findings.len(), 4 * PAIRS);
        assert!(!text.contains("deploytoken"));
        // Four credentials per unit, each touched a few times.
        assert!(steps <= 12 * PAIRS, "{steps} merge steps for {PAIRS} units");
    }

    // --- Comment-line filtering tests (Gap 1) ---

    #[test]
    fn test_comment_hash_not_redacted_via_redact() {
        // Hash-commented line must be preserved through the full redact() path.
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/myapp/config".to_string(),
                content: "# password=old_value\npassword=real".to_string(),
                ..Default::default()
            }],
        });
        redact(&mut snapshot, &RedactOptions::default());
        let content = &snapshot.config.as_ref().unwrap().files[0].content;
        assert!(
            content.starts_with("# password=old_value\n"),
            "comment line must be untouched, got: {content}"
        );
        assert!(
            content.contains("REDACTED_"),
            "non-comment line must be redacted, got: {content}"
        );
        // Only one finding — the non-comment line
        let findings: Vec<&RedactionFinding> = snapshot
            .redactions
            .iter()
            .filter(|f| f.source == "pattern")
            .collect();
        assert_eq!(
            findings.len(),
            1,
            "only the non-comment line should produce a finding"
        );
    }

    #[test]
    fn test_comment_semicolon_preserved() {
        let input = "; token=example\ntoken=secret";
        let findings = scan_content(input, "/etc/php.ini");
        assert_eq!(
            findings.len(),
            1,
            "semicolon-commented match must be filtered"
        );
        assert_eq!(findings[0].line, Some(2));
    }

    #[test]
    fn test_comment_cstyle_preserved() {
        let input = "// api_key=docs_example\napi_key=live";
        let findings = scan_content(input, "/etc/named.conf");
        assert_eq!(
            findings.len(),
            1,
            "C-style commented match must be filtered"
        );
        assert_eq!(findings[0].line, Some(2));
    }

    #[test]
    fn test_non_hash_markers_exempt_only_where_they_are_comment_syntax() {
        // (path, content, expected finding count). `//` and `;` are not
        // comment syntax in a generic /etc file, so a line that merely
        // begins with them must still be scanned.
        let cases: &[(&str, &str, usize)] = &[
            ("/etc/fstab", "//srv/share/password=hunter2", 1),
            ("/etc/app.conf", "//srv/share/password=hunter2", 1),
            ("/etc/app.conf", ";password=hunter2", 1),
            ("/etc/ssh/sshd_config", "// api_key=live", 1),
            ("/etc/named.conf", "// api_key=docs_example", 0),
            ("/etc/php.ini", "; token=example", 0),
            ("/etc/samba/smb.conf", "; password=example", 0),
            ("/etc/yum.repos.d/x.repo", "; password=example", 0),
            // systemd.syntax(7): units, drop-ins and the daemons' own
            // configuration files take `#` and `;` comments.
            (
                "/etc/systemd/system/example.service",
                "; password=example",
                0,
            ),
            (
                "/usr/lib/systemd/system/example.timer",
                "; password=example",
                0,
            ),
            (
                "/etc/systemd/system/example.service.d/override.conf",
                "; password=example",
                0,
            ),
            ("/etc/systemd/journald.conf", "; password=example", 0),
            (
                "/etc/systemd/journald.conf.d/50-local.conf",
                "; password=example",
                0,
            ),
            (
                "/etc/containers/systemd/app.container",
                "; password=example",
                0,
            ),
            (
                "/etc/systemd/nspawn/example.nspawn",
                "; password=example",
                0,
            ),
            // Not systemd syntax: a `.conf` outside a systemd tree, a
            // unit suffix outside one, and a non-`.conf` file in a
            // drop-in directory.
            ("/etc/tmpfiles.d/x.conf", ";password=hunter2", 1),
            ("/etc/app.d/x.conf", ";password=hunter2", 1),
            ("/opt/app/example.service", ";password=hunter2", 1),
            (
                "/etc/systemd/system/x.service.d/notes.txt",
                ";password=hunter2",
                1,
            ),
            (
                "/etc/systemd/system/x.service",
                "//srv/share/password=hunter2",
                1,
            ),
        ];
        for (path, input, want) in cases {
            let findings = scan_content(input, path);
            assert_eq!(
                findings.len(),
                *want,
                "{path}: {input:?} produced {findings:?}"
            );
        }
        // No path: only `#` is a comment.
        assert!(redact_string("//srv/share/password=hunter2").contains("REDACTED_"));
    }

    #[test]
    fn test_inline_comment_still_redacted() {
        // Comment marker mid-line is NOT a comment line — must still redact.
        let input = "password=secret # old was foo";
        let findings = scan_content(input, "/etc/app.conf");
        assert_eq!(
            findings.len(),
            1,
            "inline comment (mid-line #) must still produce a finding"
        );
    }

    #[test]
    fn test_indented_comment_filtered() {
        let input = "  # password=old";
        let findings = scan_content(input, "/etc/app.conf");
        assert!(
            findings.is_empty(),
            "indented comment must be filtered (trimmed prefix starts with #)"
        );
    }

    #[test]
    fn test_first_line_comment_filtered() {
        // First line with no preceding newline must be handled.
        let input = "# secret=abc";
        let findings = scan_content(input, "/etc/app.conf");
        assert!(findings.is_empty(), "first-line comment must be filtered");
    }

    #[test]
    fn test_mixed_comment_and_real_via_redact() {
        // Full redact() path: comment line untouched, real line mutated.
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/myapp/config".to_string(),
                content: "# password=old\npassword=real".to_string(),
                ..Default::default()
            }],
        });
        redact(&mut snapshot, &RedactOptions::default());
        let content = &snapshot.config.as_ref().unwrap().files[0].content;
        // Line 1 must be byte-identical to input
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines[0], "# password=old", "comment line must survive");
        assert!(
            lines[1].contains("REDACTED_"),
            "real line must be redacted, got: {}",
            lines[1]
        );
    }

    #[test]
    fn test_comment_filtering_in_redact_string() {
        // redact_string() uses collect_eligible_matches, so comments
        // should be filtered. The fast-path is_match still triggers a
        // clone (wasted but harmless), so the result is Owned but
        // content-identical to input.
        let input = "# password=old_value";
        let result = redact_string(input);
        assert_eq!(
            &*result, input,
            "commented-only content must not be modified by redact_string"
        );
        assert!(
            !result.contains("REDACTED_"),
            "no redaction token should appear in commented content"
        );
    }

    // --- False-positive value filtering tests (Gap 4) ---

    /// SSSD's `*_authtok` value is the whole rest of the line. Spaces,
    /// tabs and quotes stay inside it, a value spelled like an NSS word
    /// is still a password, and the key, `=` and `_type` setting stay.
    #[test]
    fn test_sssd_authtok_value_is_redacted_whole() {
        let input = "[domain/a]\nldap_default_authtok_type = password\nldap_default_authtok = Bind Secret Tail\n\
                     [domain/b]\nldap_default_authtok =\tTab\tSecret \n\
                     [domain/c]\nldap_default_authtok = \"Quoted Secret\"\n\
                     [domain/d]\nldap_default_authtok = files\n\
                     [domain/e]\n# ldap_default_authtok = commented\n";
        let result = redact_string(input);
        for secret in ["Bind", "Secret", "Tail", "Tab", "Quoted", "files"] {
            assert!(!result.contains(secret), "{secret} survived: {result}");
        }
        assert!(
            result.contains("ldap_default_authtok_type = password\n"),
            "{result}"
        );
        assert!(
            result.contains("# ldap_default_authtok = commented\n"),
            "{result}"
        );
        assert_eq!(
            result
                .matches("ldap_default_authtok = REDACTED_PASSWORD_")
                .count(),
            3,
            "{result}"
        );
        assert!(
            result.contains("ldap_default_authtok =\tREDACTED_PASSWORD_"),
            "{result}"
        );
    }

    #[test]
    fn test_nsswitch_false_positive_no_finding() {
        // `passwd: files sss` — the regex fires on `passwd:` with `:` separator,
        // but `files` is a known false positive.
        let input = "passwd: files sss";
        let findings = scan_content(input, "/etc/nsswitch.conf");
        let password_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::Password))
            .collect();
        assert!(
            password_findings.is_empty(),
            "NSS token 'files' must be filtered as false positive"
        );
    }

    #[test]
    fn test_nss_token_via_equals() {
        let input = "password=files";
        let findings = scan_content(input, "/etc/nsswitch.conf");
        let password_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::Password))
            .collect();
        assert!(
            password_findings.is_empty(),
            "password=files must be filtered (value 'files' is false positive)"
        );
    }

    #[test]
    fn test_pam_token_via_colon() {
        let input = "password: sufficient";
        let findings = scan_content(input, "/etc/pam.d/system-auth");
        let password_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::Password))
            .collect();
        assert!(
            password_findings.is_empty(),
            "password: sufficient must be filtered (value 'sufficient' is false positive)"
        );
    }

    #[test]
    fn test_pam_module_via_equals() {
        let input = "password=pam_unix.so";
        let findings = scan_content(input, "/etc/security/custom.conf");
        let password_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::Password))
            .collect();
        assert!(
            password_findings.is_empty(),
            "password=pam_unix.so must be filtered as false positive"
        );
    }

    #[test]
    fn test_real_password_not_filtered() {
        let input = "password=s3cret";
        let findings = scan_content(input, "/etc/app.conf");
        assert_eq!(
            findings.len(),
            1,
            "real password value must NOT be filtered"
        );
        assert_eq!(findings[0].finding_kind, Some(FindingKind::Password));
    }

    #[test]
    fn test_mixed_false_positive_and_real_via_redact() {
        // First line has false-positive value, second has a real secret.
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/myapp/config".to_string(),
                content: "passwd: files\ndb_password=real".to_string(),
                ..Default::default()
            }],
        });
        redact(&mut snapshot, &RedactOptions::default());
        let content = &snapshot.config.as_ref().unwrap().files[0].content;
        assert!(
            content.starts_with("passwd: files\n"),
            "false-positive line must be untouched, got: {content}"
        );
        assert!(
            content.contains("REDACTED_"),
            "real password line must be redacted, got: {content}"
        );
    }

    #[test]
    fn test_false_positive_case_insensitive() {
        let input = "password: FILES";
        let findings = scan_content(input, "/etc/nsswitch.conf");
        let password_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::Password))
            .collect();
        assert!(
            password_findings.is_empty(),
            "case-insensitive false positive check must filter 'FILES'"
        );
    }

    #[test]
    fn test_real_secret_in_pam_path() {
        // A real secret in a pam.d path should still be redacted —
        // the false-positive filter checks VALUE, not path.
        let input = "password=actualpass123";
        let findings = scan_content(input, "/etc/pam.d/custom");
        assert_eq!(
            findings.len(),
            1,
            "real secret must still be detected even in pam.d path"
        );
    }

    // --- PasswordHash pattern tests (Gap 2) ---

    #[test]
    fn test_password_hash_detected_in_htpasswd() {
        let input = "admin:$6$rounds=5000$salt$hashvalue";
        let findings = scan_content(input, "/etc/htpasswd");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(
            hash_findings.len(),
            1,
            "crypt hash must be detected in htpasswd"
        );
    }

    #[test]
    fn test_password_hash_sha512() {
        let input = "$6$salt$hashvalue";
        let findings = scan_content(input, "/etc/kickstart.cfg");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(
            hash_findings.len(),
            1,
            "SHA-512 crypt hash must be detected"
        );
    }

    #[test]
    fn test_password_hash_bcrypt() {
        let input = "$2b$12$saltsaltsaltsaltsalt.hashhashhashhashhashhas";
        let findings = scan_content(input, "/etc/app.conf");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(hash_findings.len(), 1, "bcrypt hash must be detected");
    }

    #[test]
    fn test_password_hash_yescrypt() {
        let input = "$y$j9T$saltsalt$hashhashhashhashhashha";
        let findings = scan_content(input, "/etc/app.conf");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(hash_findings.len(), 1, "yescrypt hash must be detected");
    }

    #[test]
    fn test_password_hash_excluded_from_shadow() {
        // PasswordHash pattern must be excluded from shadow files —
        // scan_shadow handles those with richer classification.
        let input = "admin:$6$rounds=5000$salt$hashvalue:19000:0:99999:7:::";
        let findings = scan_content(input, "/etc/shadow");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert!(
            hash_findings.is_empty(),
            "PasswordHash must be excluded from /etc/shadow (scan_shadow owns it)"
        );
        // But ShadowHash should still be detected
        let shadow_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::ShadowHash))
            .collect();
        assert_eq!(
            shadow_findings.len(),
            1,
            "ShadowHash must still be detected in /etc/shadow"
        );
    }

    /// An account database's backup, or rpm's copy of one, is not the
    /// shadow pass's text: when one reaches `config.files`, the pattern
    /// replaces its hashes, a locked account's included, and each file
    /// reports them. The pass that replaces hashes by field reads only the
    /// users section's shadow entries.
    #[test]
    fn redact_replaces_hashes_in_an_account_backup_config_file() {
        const HASH: &str = "$6$c29tZXNhbHQ$backupmarker";
        const LOCKED: &str = "$y$j9T$c2FsdA$lockedmarker";
        let paths = [
            "/etc/shadow-",
            "/etc/shadow.rpmsave",
            "/etc/shadow-.rpmsave",
        ];
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: paths
                .iter()
                .map(|path| ConfigFileEntry {
                    path: path.to_string(),
                    content: format!(
                        "root:{HASH}:19000:0:99999:7:::\nbob:!{LOCKED}:19000:0:99999:7:::\n"
                    ),
                    ..Default::default()
                })
                .collect(),
        });
        redact(&mut snapshot, &RedactOptions::default());
        for file in &snapshot.config.as_ref().unwrap().files {
            assert!(
                !file.content.contains("marker"),
                "{} kept a hash: {}",
                file.path,
                file.content
            );
            assert!(
                file.content.starts_with("root:REDACTED_")
                    && file.content.contains("\nbob:!REDACTED_"),
                "{} lost its account fields: {}",
                file.path,
                file.content
            );
            let reported = snapshot
                .redactions
                .iter()
                .filter(|f| f.path == file.path)
                .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
                .count();
            assert_eq!(reported, 2, "{}", file.path);
        }
    }

    #[test]
    fn test_password_hash_overlap_with_password_pattern() {
        // password=$6$salt$hash should match both Password and PasswordHash,
        // but dedup keeps the longer Password match (it includes the key prefix).
        let input = "password=$6$rounds=5000$salt$hash";
        let findings = scan_content(input, "/etc/kickstart.cfg");
        // The Password pattern matches the whole `password=$6$rounds=5000$salt$hash`
        // The PasswordHash pattern matches `$6$rounds=5000$salt$hash` (subset)
        // Dedup should keep the longer one (Password)
        let password_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::Password))
            .collect();
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(
            password_findings.len(),
            1,
            "Password pattern (longer match) must survive dedup"
        );
        assert!(
            hash_findings.is_empty(),
            "PasswordHash (shorter subset) must be suppressed by dedup"
        );
    }

    // --- PEM full-block matching tests (Gap 3) ---

    #[test]
    fn test_pem_rsa_private_key_full_block() {
        let input = "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA...\nbase64data\n-----END RSA PRIVATE KEY-----";
        let result = redact_string(input);
        assert!(
            result.contains("REDACTED_PRIVATEKEY_"),
            "full RSA private key block must be redacted, got: {result}"
        );
        // The entire block should be replaced with a single token
        assert!(
            !result.contains("BEGIN RSA PRIVATE KEY"),
            "BEGIN marker must not survive redaction"
        );
    }

    #[test]
    fn test_pem_ec_private_key_full_block() {
        let input = "-----BEGIN EC PRIVATE KEY-----\nMHQCAQEE...\n-----END EC PRIVATE KEY-----";
        let result = redact_string(input);
        assert!(
            result.contains("REDACTED_PRIVATEKEY_"),
            "EC private key block must be redacted"
        );
    }

    #[test]
    fn test_pem_openssh_private_key_full_block() {
        let input = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1...\n-----END OPENSSH PRIVATE KEY-----";
        let result = redact_string(input);
        assert!(
            result.contains("REDACTED_PRIVATEKEY_"),
            "OPENSSH private key block must be redacted"
        );
    }

    /// Every private-key label is redacted, the PKCS#8 encrypted and
    /// plain ones included, and the key's base64 does not survive.
    #[test]
    fn test_pem_every_private_key_label_is_redacted() {
        for label in [
            "ENCRYPTED PRIVATE KEY",
            "PRIVATE KEY",
            "RSA PRIVATE KEY",
            "EC PRIVATE KEY",
            "PGP PRIVATE KEY BLOCK",
            "PGP SECRET KEY BLOCK",
        ] {
            let input = format!(
                "listen = 443\n-----BEGIN {label}-----\nMIIFsecretkeybody\n-----END {label}-----\nworkers = 4\n"
            );
            let result = redact_string(&input);
            assert!(result.contains("REDACTED_PRIVATEKEY_"), "{label}: {result}");
            assert!(!result.contains("MIIFsecretkeybody"), "{label}: {result}");
            assert!(result.contains("listen = 443\n"), "{label}: {result}");
            assert!(result.contains("workers = 4"), "{label}: {result}");
        }
        // A public key block is not a secret.
        let public = "-----BEGIN PGP PUBLIC KEY BLOCK-----\nmQENBFtest\n-----END PGP PUBLIC KEY BLOCK-----\n";
        assert_eq!(redact_string(public), public);
    }

    /// Certificates and private keys in one text, cut off or whole, on
    /// every route a config file's text takes: a certificate stays, and
    /// each byte of a key goes.
    #[test]
    fn a_certificate_stays_and_every_key_beside_it_goes() {
        const LINE: &str = "MIIEpAIBAAKCAQEAfakeFAKE0123456789abcdefghijklmnopqrstuvwxyz+/AB";
        const PATH: &str = "/etc/app/bundle.pem";
        let block = |label: &str, tag: &str| {
            format!("-----BEGIN {label}-----\n{tag}a{LINE}\n{tag}b{LINE}\n-----END {label}-----\n")
        };
        let cut = |label: &str, tag: &str| {
            format!("-----BEGIN {label}-----\n{tag}a{LINE}\n{tag}b{LINE}\n")
        };
        let cert = block("CERTIFICATE", "CERT");
        let key = block("RSA PRIVATE KEY", "SECRET");
        let cut_key = cut("PRIVATE KEY", "SECRET");
        let cut_cert = cut("CERTIFICATE", "CERT");
        let password = "db_password = SECRETriver\n";
        // What follows a cut-off key with a header in front of its body.
        let headed =
            format!("-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\nSECRET{LINE}\n");
        // `(what, content, what must stay, findings' kinds)`.
        use FindingKind::{Password, PrivateKey};
        let cases: Vec<(&str, String, Vec<&str>, Vec<FindingKind>)> = vec![
            ("a CA bundle", cert.repeat(3), vec![], vec![]),
            (
                "a certificate, then its key",
                format!("{cert}{key}"),
                vec![&cert],
                vec![PrivateKey],
            ),
            (
                "a password between two certificates",
                format!("{cert}{password}{cert}"),
                vec![&cert, "db_password = "],
                vec![Password],
            ),
            (
                "a password after a certificate that never closes",
                format!("{cut_cert}{password}{cert}"),
                vec![&cut_cert, &cert],
                vec![Password],
            ),
            (
                "a cut-off certificate, then a whole key",
                format!("{cut_cert}{key}{cert}"),
                vec![&cut_cert, &cert],
                vec![PrivateKey],
            ),
            (
                "a cut-off certificate, then a cut-off key",
                format!("{cut_cert}{cut_key}{cert}"),
                vec![&cut_cert, &cert],
                vec![PrivateKey],
            ),
            (
                "a cut-off key alone",
                format!("listen = 443\n{cut_key}[next]\n"),
                vec!["listen = 443\n", "\n[next]\n"],
                vec![PrivateKey],
            ),
            (
                "a cut-off key with a header",
                headed,
                vec![],
                vec![PrivateKey],
            ),
            (
                "a cut-off key on one line, line breaks escaped",
                format!("key: \"-----BEGIN PRIVATE KEY-----\\nSECRET{LINE}\"\n"),
                vec!["key: \"-----BEGIN PRIVATE KEY-----"],
                vec![PrivateKey],
            ),
        ];
        for (what, content, stays, kinds) in cases {
            let kinds_of = |findings: &[RedactionFinding]| -> Vec<FindingKind> {
                findings
                    .iter()
                    .map(|f| f.finding_kind.clone().unwrap())
                    .collect()
            };
            let mut field = content.clone();
            let findings =
                scan_and_redact_field(&mut field, Source::File(PATH), &mut Default::default());
            assert_eq!(kinds_of(&findings), kinds, "{what}");
            assert_eq!(kinds_of(&scan_content(&content, PATH)), kinds, "{what}");
            for got in [field, redact_string(&content).into_owned()] {
                assert!(!got.contains("SECRET"), "{what}: {got}");
                assert_eq!(got == content, kinds.is_empty(), "{what}: {got}");
                for text in &stays {
                    assert!(got.contains(text), "{what}: {text} in {got}");
                }
            }
        }
    }

    /// Text that only names a private key marker is not a key.
    #[test]
    fn a_marker_with_no_key_after_it_is_left_as_written() {
        for text in [
            "grep -q -- '-----BEGIN RSA PRIVATE KEY-----' /etc/pki/tls/private/localhost.key\n",
            "awk '/-----BEGIN PRIVATE KEY-----/{f=1} f' /etc/pki/tls/private/localhost.key\n",
            "echo \"-----BEGIN PRIVATE KEY-----\"\necho \"$body\"\n",
            "PEM = b\"-----BEGIN PRIVATE KEY-----\"\n",
            "0 string -----BEGIN PRIVATE KEY----- PKCS8 key\n",
            "-----BEGIN RSA PRIVATE KEY-----\nsome data but no end marker\nand more words\n",
            "# starts with -----BEGIN PRIVATE KEY----- /etc/pki/tls/private/localhost\n",
            "neverallow * -----BEGIN PRIVATE KEY-----:file read;\n",
        ] {
            assert_eq!(redact_string(text), text);
            assert_eq!(scan_content(text, "/etc/app/run.sh"), [], "{text}");
        }
    }

    #[test]
    fn test_pem_header_only_no_match() {
        // Header without END marker — must not match (avoids greedy consumption).
        let input = "-----BEGIN RSA PRIVATE KEY-----\nsome data but no end marker";
        let findings = scan_content(input, "/etc/ssl/key.pem");
        let key_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PrivateKey))
            .collect();
        assert!(
            key_findings.is_empty(),
            "header-only (no END marker) must not match"
        );
    }

    #[test]
    fn test_pem_adjacent_blocks() {
        // Two private key blocks in sequence — each matched independently.
        let input = "-----BEGIN RSA PRIVATE KEY-----\nkey1\n-----END RSA PRIVATE KEY-----\n-----BEGIN RSA PRIVATE KEY-----\nkey2\n-----END RSA PRIVATE KEY-----";
        let findings = scan_content(input, "/etc/ssl/keys.pem");
        let key_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PrivateKey))
            .collect();
        assert_eq!(
            key_findings.len(),
            2,
            "two adjacent key blocks must produce two findings"
        );
    }

    // --- S2: PasswordHash coverage for remaining algorithm IDs ---

    #[test]
    fn test_password_hash_md5() {
        let input = "$1$salt$hashhashhashhashhashha";
        let findings = scan_content(input, "/etc/htpasswd");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(
            hash_findings.len(),
            1,
            "MD5 crypt hash ($1$) must be detected"
        );
    }

    #[test]
    fn test_password_hash_sha256() {
        let input = "$5$rounds=5000$salt$hashhashhashhashhashha";
        let findings = scan_content(input, "/etc/htpasswd");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(
            hash_findings.len(),
            1,
            "SHA-256 crypt hash ($5$) must be detected"
        );
    }

    #[test]
    fn test_password_hash_scrypt() {
        let input = "$7$C6..../....$salt$hashhashhashhashhashha";
        let findings = scan_content(input, "/etc/app.conf");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(hash_findings.len(), 1, "scrypt hash ($7$) must be detected");
    }

    #[test]
    fn test_password_hash_sha1() {
        let input = "$sha1$40000$salt$hashhashhashhashhashha";
        let findings = scan_content(input, "/etc/app.conf");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(
            hash_findings.len(),
            1,
            "SHA-1 crypt hash ($sha1$) must be detected"
        );
    }

    #[test]
    fn test_password_hash_gost_yescrypt() {
        let input = "$gy$j9T$saltsalt$hashhashhashhashhashha";
        let findings = scan_content(input, "/etc/app.conf");
        let hash_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::PasswordHash))
            .collect();
        assert_eq!(
            hash_findings.len(),
            1,
            "gost-yescrypt hash ($gy$) must be detected"
        );
    }

    // --- S3: PEM edge cases — CRLF line endings and no trailing newline ---

    #[test]
    fn test_pem_crlf_line_endings() {
        let input = "-----BEGIN RSA PRIVATE KEY-----\r\nMIIEpAIBAAKCAQEA...\r\nbase64data\r\n-----END RSA PRIVATE KEY-----\r\n";
        let result = redact_string(input);
        assert!(
            result.contains("REDACTED_PRIVATEKEY_"),
            "PEM block with CRLF line endings must be redacted, got: {result}"
        );
        assert!(
            !result.contains("BEGIN RSA PRIVATE KEY"),
            "BEGIN marker must not survive CRLF PEM redaction"
        );
    }

    #[test]
    fn test_pem_no_trailing_newline() {
        let input = "-----BEGIN EC PRIVATE KEY-----\nMHQCAQEE...\n-----END EC PRIVATE KEY-----";
        let result = redact_string(input);
        assert!(
            result.contains("REDACTED_PRIVATEKEY_"),
            "PEM block without trailing newline must be redacted, got: {result}"
        );
    }

    // --- S4: DSA private key type ---

    #[test]
    fn test_pem_dsa_private_key_full_block() {
        let input = "-----BEGIN DSA PRIVATE KEY-----\nMIIBugIBAAKBgQ...\nbase64data\n-----END DSA PRIVATE KEY-----";
        let result = redact_string(input);
        assert!(
            result.contains("REDACTED_PRIVATEKEY_"),
            "DSA private key block must be redacted, got: {result}"
        );
        assert!(
            !result.contains("BEGIN DSA PRIVATE KEY"),
            "BEGIN marker must not survive DSA key redaction"
        );
    }

    // --- Connection-string URI redaction tests ---
    // These patterns must preserve URL structure: scheme://user:REDACTED@host

    #[test]
    fn test_mongodb_uri_preserves_structure() {
        let input = "MONGODB_URL=mongodb://admin:s3cret@mongo.internal:27017/admin";
        let result = redact_string(input);
        assert!(
            !result.contains("s3cret"),
            "password must be redacted, got: {result}"
        );
        assert!(
            result
                .contains("mongodb://admin:REDACTED_MONGODBPASSWORD_1@mongo.internal:27017/admin"),
            "URL structure (scheme, user, @, host) must be preserved, got: {result}"
        );
    }

    #[test]
    fn test_mongodb_srv_uri_preserves_structure() {
        let input = "mongodb+srv://appuser:hunter2@cluster0.example.net/mydb";
        let result = redact_string(input);
        assert!(
            !result.contains("hunter2"),
            "password must be redacted, got: {result}"
        );
        assert!(
            result
                .contains("mongodb+srv://appuser:REDACTED_MONGODBPASSWORD_1@cluster0.example.net"),
            "mongodb+srv URL structure must be preserved, got: {result}"
        );
    }

    #[test]
    fn test_postgres_uri_preserves_structure() {
        let input = "DATABASE_URL=postgresql://dbuser:s3cretPass@db.example.com:5432/mydb";
        let result = redact_string(input);
        assert!(
            !result.contains("s3cretPass"),
            "password must be redacted, got: {result}"
        );
        assert!(
            result.contains("postgresql://dbuser:REDACTED_POSTGRESPASSWORD_1@db.example.com:5432"),
            "PostgreSQL URL structure must be preserved, got: {result}"
        );
    }

    #[test]
    fn test_postgres_short_scheme_preserves_structure() {
        let input = "postgres://user:secret@localhost/db";
        let result = redact_string(input);
        assert!(
            !result.contains("secret"),
            "password must be redacted, got: {result}"
        );
        assert!(
            result.contains("postgres://user:REDACTED_POSTGRESPASSWORD_1@localhost"),
            "postgres:// short scheme must be preserved, got: {result}"
        );
    }

    #[test]
    fn test_redis_uri_preserves_structure() {
        let input = "REDIS_URL=redis://:authpass@redis.internal:6379/0";
        let result = redact_string(input);
        assert!(
            !result.contains("authpass"),
            "password must be redacted, got: {result}"
        );
        assert!(
            result.contains("redis://:REDACTED_REDISPASSWORD_1@redis.internal:6379"),
            "Redis URL structure must be preserved, got: {result}"
        );
    }

    #[test]
    fn test_connection_string_deterministic_tokens() {
        // Same password in two different URIs → same token number
        let input = "mongodb://u1:shared@host1\nmongodb://u2:shared@host2";
        let result = redact_string(input);
        // Both "shared" passwords map to the same token
        let count = result.matches("REDACTED_MONGODBPASSWORD_1").count();
        assert_eq!(
            count, 2,
            "identical password values must produce the same token, got: {result}"
        );
    }

    #[test]
    fn test_connection_string_different_passwords_different_tokens() {
        let input = "mongodb://u1:pass1@host1\nmongodb://u2:pass2@host2";
        let result = redact_string(input);
        assert!(
            result.contains("REDACTED_MONGODBPASSWORD_1"),
            "first password must get token 1, got: {result}"
        );
        assert!(
            result.contains("REDACTED_MONGODBPASSWORD_2"),
            "second password must get token 2, got: {result}"
        );
    }

    #[test]
    fn test_connection_string_in_snapshot_redact() {
        // Full redact() path: connection string in a config file
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection { withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/myapp/db.conf".to_string(),
                content: "MONGO=mongodb://admin:s3cret@mongo:27017/db\nPG=postgresql://u:pass@pg:5432/db\nREDIS=redis://:tok@redis:6379\n".to_string(),
                ..Default::default()
            }],
        });
        redact(&mut snapshot, &RedactOptions::default());
        let content = &snapshot.config.as_ref().unwrap().files[0].content;

        // Passwords must be gone
        assert!(
            !content.contains("s3cret"),
            "mongo password must be redacted"
        );
        assert!(
            !content.contains(":pass@"),
            "postgres password must be redacted"
        );
        assert!(
            !content.contains(":tok@"),
            "redis password must be redacted"
        );

        // URL structure must be preserved
        assert!(
            content.contains("@mongo:27017"),
            "mongo host must be preserved, got: {content}"
        );
        assert!(
            content.contains("@pg:5432"),
            "postgres host must be preserved, got: {content}"
        );
        assert!(
            content.contains("@redis:6379"),
            "redis host must be preserved, got: {content}"
        );

        // Scheme prefixes must be preserved; every user name is masked
        assert!(
            content.contains("mongodb://[REDACTED]:"),
            "mongo scheme must be preserved, user masked, got: {content}"
        );
        assert!(
            content.contains("postgresql://[REDACTED]:"),
            "postgres scheme must be preserved, user masked, got: {content}"
        );
        assert!(
            content.contains("redis://:"),
            "redis scheme must be preserved, got: {content}"
        );
    }

    #[test]
    fn test_connection_string_scan_content_findings() {
        let input = "mongodb://admin:s3cret@mongo:27017/db";
        let findings = scan_content(input, "/etc/app.conf");
        let mongo_findings: Vec<&RedactionFinding> = findings
            .iter()
            .filter(|f| f.finding_kind == Some(FindingKind::MongodbPassword))
            .collect();
        assert_eq!(
            mongo_findings.len(),
            1,
            "MongoDB URI must produce exactly one finding"
        );
    }

    // --- Language-package manifest scrubbing in redact() ---

    /// Build a snapshot carrying one non-RPM item per manifest format, each
    /// manifest holding a credentialed registry URL.
    fn snapshot_with_credentialed_manifests() -> InspectionSnapshot {
        let cases: &[(&str, &str, &str)] = &[
            (
                "/srv/py",
                "requirements.txt",
                "--index-url https://deploy:s3cret@pypi.corp.example.com/simple\nflask==3.0.0\n",
            ),
            (
                "/srv/web",
                "package.json",
                "{\n  \"name\": \"webapp\",\n  \"publishConfig\": {\n    \"registry\": \"https://deploy:s3cret@npm.corp.example.com/\"\n  }\n}\n",
            ),
            (
                "/srv/lock",
                "package-lock.json",
                "{\n  \"packages\": {\n    \"node_modules/x\": {\n      \"resolved\": \"https://deploy:s3cret@npm.corp.example.com/x.tgz\"\n    }\n  }\n}\n",
            ),
            (
                "/srv/ruby",
                "Gemfile",
                "source 'https://deploy:s3cret@gems.corp.example.com'\ngem 'rails'\n",
            ),
            (
                "/srv/ruby",
                "Gemfile.lock",
                "GEM\n  remote: https://deploy:s3cret@gems.corp.example.com/\n  specs:\n",
            ),
        ];

        let items = cases
            .iter()
            .map(|(path, filename, content)| {
                let mut manifest_files = std::collections::BTreeMap::new();
                manifest_files.insert(filename.to_string(), content.to_string());
                NonRpmItem {
                    path: path.to_string(),
                    manifest_files,
                    ..Default::default()
                }
            })
            .collect();

        let mut snap = InspectionSnapshot::new();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items,
            ..Default::default()
        });
        snap
    }

    #[test]
    fn redact_scrubs_manifest_credentials_in_every_format() {
        let mut snap = snapshot_with_credentialed_manifests();
        redact(&mut snap, &RedactOptions::default());

        for item in &snap.non_rpm_software.as_ref().unwrap().items {
            for (filename, content) in &item.manifest_files {
                assert!(
                    !content.contains("s3cret"),
                    "{filename} still carries the credential after redact(): {content}"
                );
                assert!(
                    content.contains("REDACTED"),
                    "{filename} must carry the redaction marker: {content}"
                );
            }
        }
    }

    /// The scrub has to be visible in the artifacts the operator reads.
    /// A silent rewrite leaves `secrets-review.md` empty and the README
    /// reporting `Secrets redacted | 0` over a credential that was found.
    #[test]
    fn redact_emits_a_finding_for_each_scrubbed_manifest() {
        let mut snap = snapshot_with_credentialed_manifests();
        redact(&mut snap, &RedactOptions::default());

        let manifest_findings: Vec<&RedactionFinding> = snap
            .redactions
            .iter()
            .filter(|f| f.source == "manifest_auth")
            .collect();
        assert_eq!(
            manifest_findings.len(),
            5,
            "one finding per credentialed manifest, got {manifest_findings:?}"
        );
        for f in &manifest_findings {
            assert_eq!(f.kind, RedactionKind::Inline);
            assert_eq!(f.confidence, Some(Confidence::High));
            assert!(
                !f.path.is_empty(),
                "the finding must name the manifest it came from"
            );
        }
    }

    /// A regression guard that `FullyRedacted` is still **reachable**
    /// after the manifest pass: every scrub here succeeds, so every
    /// finding is High and therefore resolved. It does not prove the
    /// label is honest — that is
    /// `redact_downgrades_when_a_manifest_value_cannot_be_located`
    /// below, which covers the case where a scrub does not succeed.
    #[test]
    fn redact_keeps_fully_redacted_reachable_for_scrubbed_manifests() {
        let mut snap = snapshot_with_credentialed_manifests();
        redact(&mut snap, &RedactOptions::default());

        assert!(
            matches!(
                snap.redaction_state,
                Some(RedactionState::FullyRedacted { .. })
            ),
            "state was {:?}",
            snap.redaction_state
        );
    }

    /// A manifest with no embedded credential must not inflate the count,
    /// and must come out byte-identical. The scrubbers rewrite content that
    /// they did not scrub — they drop the trailing newline, and
    /// `scrub_requirements_txt` re-emits its line from the trimmed form —
    /// so "the string changed" is not evidence that a credential was found.
    #[test]
    fn redact_leaves_a_credential_free_manifest_untouched() {
        let clean: &[(&str, &str)] = &[
            (
                "requirements.txt",
                "--index-url https://pypi.org/simple\nflask==3.0.0\n",
            ),
            // Indented and trailing-whitespace forms: reformatted by the
            // scrubber, but nothing was removed.
            (
                "requirements.txt",
                "  --index-url https://pypi.org/simple  \nflask==3.0.0",
            ),
            (
                "package.json",
                "{\n  \"registry\": \"https://registry.npmjs.org/\"\n}\n",
            ),
            ("Gemfile", "source 'https://rubygems.org'\ngem 'rails'\n"),
        ];

        for (filename, content) in clean {
            let mut manifest_files = std::collections::BTreeMap::new();
            manifest_files.insert(filename.to_string(), content.to_string());
            let mut snap = InspectionSnapshot::new();
            snap.non_rpm_software = Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    path: "/srv/py".into(),
                    manifest_files,
                    ..Default::default()
                }],
                ..Default::default()
            });

            redact(&mut snap, &RedactOptions::default());

            assert!(
                snap.redactions.iter().all(|f| f.source != "manifest_auth"),
                "clean {filename} must not produce a finding: {:?}",
                snap.redactions
            );
            assert_eq!(
                &snap.non_rpm_software.as_ref().unwrap().items[0].manifest_files[*filename],
                content,
                "clean {filename} must come out byte-identical"
            );
        }
    }

    /// Re-running `redact()` on an already-scrubbed snapshot must not
    /// invent a second finding for the same credential.
    #[test]
    fn redact_is_idempotent_over_manifest_findings() {
        let mut snap = snapshot_with_credentialed_manifests();
        redact(&mut snap, &RedactOptions::default());
        let first = snap
            .redactions
            .iter()
            .filter(|f| f.source == "manifest_auth")
            .count();

        redact(&mut snap, &RedactOptions::default());
        let second = snap
            .redactions
            .iter()
            .filter(|f| f.source == "manifest_auth")
            .count();

        assert_eq!(first, 5);
        assert_eq!(second, 0, "a second pass has nothing left to scrub");
    }

    /// `METHOD_NPM_MANIFEST` items never get a sidecar
    /// (`write_language_package_manifests` routes them to `continue`), so
    /// the snapshot JSON is their only copy in the export. Scrubbing in
    /// `redact()` is what covers them; a sidecar-time scrub never would.
    #[test]
    fn redact_covers_manifest_only_items_that_get_no_sidecar() {
        let mut manifest_files = std::collections::BTreeMap::new();
        manifest_files.insert(
            "package.json".to_string(),
            "{\n  \"registry\": \"https://deploy:s3cret@npm.corp.example.com/\"\n}\n".to_string(),
        );
        let mut snap = InspectionSnapshot::new();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/srv/web".into(),
                method: inspectah_core::util::METHOD_NPM_MANIFEST.to_string(),
                manifest_files,
                ..Default::default()
            }],
            ..Default::default()
        });

        redact(&mut snap, &RedactOptions::default());

        let content =
            &snap.non_rpm_software.as_ref().unwrap().items[0].manifest_files["package.json"];
        assert!(
            !content.contains("s3cret"),
            "npm-manifest item must be scrubbed too: {content}"
        );
    }

    /// The honesty property, which is the one that matters: a manifest
    /// line the scrubbers cannot handle must stop the snapshot reaching
    /// `FullyRedacted`.
    ///
    /// Measured on the pre-rewrite code, four separate scrubber misses
    /// each produced `FullyRedacted` over a live credential with zero
    /// findings and `Secrets redacted | 0`. Three of those four forms
    /// are now simply scrubbed; this covers what is left, the line no
    /// scrubber can parse at all, by downgrading instead of passing in
    /// silence.
    #[test]
    fn redact_downgrades_when_a_manifest_value_cannot_be_located() {
        let mut manifest_files = std::collections::BTreeMap::new();
        // A `"registry"` key with no colon after it: routed here by the
        // key match, and not a form the JSON scrubber can split.
        manifest_files.insert(
            "package.json".to_string(),
            "{\n  \"registry\" \"https://deploy:s3cret@npm.corp.example.com/\"\n}\n".to_string(),
        );
        let mut snap = InspectionSnapshot::new();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/srv/web".into(),
                manifest_files,
                ..Default::default()
            }],
            ..Default::default()
        });

        redact(&mut snap, &RedactOptions::default());

        let misses: Vec<&RedactionFinding> = snap
            .redactions
            .iter()
            .filter(|f| f.pattern == "manifest_value_not_located")
            .collect();
        assert_eq!(
            misses.len(),
            1,
            "the unlocatable line must be reported: {:?}",
            snap.redactions
        );
        assert_eq!(misses[0].confidence, Some(Confidence::Low));
        assert_eq!(misses[0].kind, RedactionKind::Flagged);
        assert!(
            matches!(
                snap.redaction_state,
                Some(RedactionState::PartiallyRedacted { .. })
            ),
            "a line nothing examined must not be labelled FullyRedacted, got {:?}",
            snap.redaction_state
        );

        // And the report must not itself carry the credential: these
        // findings are serialized into the export.
        let serialized = serde_json::to_string(&snap.redactions).unwrap();
        assert!(
            !serialized.contains("s3cret"),
            "the finding leaked the credential it failed to strip"
        );
    }

    /// The four forms the reviewer measured as `FullyRedacted` over a
    /// live credential. All four are scrubbed now, so the label is
    /// earned rather than merely applied.
    #[test]
    fn the_forms_that_used_to_escape_now_scrub_and_stay_fully_redacted() {
        let cases: &[(&str, &str)] = &[
            (
                "package.json",
                "{\"publishConfig\": { \"registry\": \"https://deploy:s3cret@npm.corp.example.com/\" }}",
            ),
            (
                "requirements.txt",
                "--index-url=https://deploy:s3cret@pypi.corp.example.com/simple\n",
            ),
            (
                "requirements.txt",
                "-i https://deploy:s3cret@pypi.corp.example.com/simple\n",
            ),
            (
                "Gemfile",
                "source 'https://deploy:s3cret@gems.corp.example.com' # see \"runbook\"\n",
            ),
        ];

        for (filename, content) in cases {
            let mut manifest_files = std::collections::BTreeMap::new();
            manifest_files.insert(filename.to_string(), content.to_string());
            let mut snap = InspectionSnapshot::new();
            snap.non_rpm_software = Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    path: "/srv/app".into(),
                    manifest_files,
                    ..Default::default()
                }],
                ..Default::default()
            });

            redact(&mut snap, &RedactOptions::default());

            let stored =
                &snap.non_rpm_software.as_ref().unwrap().items[0].manifest_files[*filename];
            assert!(
                !stored.contains("s3cret"),
                "{filename}: {content:?} kept its credential: {stored}"
            );
            assert!(
                snap.redactions
                    .iter()
                    .any(|f| f.pattern == "manifest_registry_auth"),
                "{filename}: the scrub must be reported"
            );
            assert!(
                snap.redactions
                    .iter()
                    .all(|f| f.pattern != "manifest_value_not_located"),
                "{filename}: this form is now locatable, not a miss"
            );
            assert!(
                matches!(
                    snap.redaction_state,
                    Some(RedactionState::FullyRedacted { .. })
                ),
                "{filename}: state was {:?}",
                snap.redaction_state
            );
        }
    }
    /// A snapshot whose `/etc/sysctl.d/80-app.conf` config entry holds
    /// `config` and whose sysctl copy holds `sysctl`, both as read.
    fn sysctl_and_config_snapshot(config: &str, sysctl: &str) -> InspectionSnapshot {
        use inspectah_core::types::kernelboot::KernelBootSection;
        use inspectah_core::types::sysctl::{SysctlDir, SysctlFile};
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: SYSCTL_APP_CONF.to_string(),
                content: config.to_string(),
                ..Default::default()
            }],
        });
        snap.kernel_boot = Some(KernelBootSection {
            sysctl: Some(SysctlSection {
                files: vec![SysctlFile {
                    dir: SysctlDir::Etc,
                    name: "80-app.conf".into(),
                    body: SysctlFileBody::Read {
                        link_target: None,
                        content: sysctl.to_string(),
                        redacted: false,
                    },
                }],
                runtime: Default::default(),
                redacted_runtime: Vec::new(),
            }),
            ..Default::default()
        });
        snap
    }

    const SYSCTL_APP_CONF: &str = "/etc/sysctl.d/80-app.conf";

    fn sysctl_copy(snap: &InspectionSnapshot) -> (&str, bool) {
        let section = snap
            .kernel_boot
            .as_ref()
            .and_then(|kb| kb.sysctl.as_ref())
            .expect("the sysctl section");
        match &section.files[0].body {
            SysctlFileBody::Read {
                content, redacted, ..
            } => (content, *redacted),
            other => panic!("expected a read file, got {other:?}"),
        }
    }

    /// A sysctl file's `redacted` flag, once set, stays set. A second pass
    /// over redacted text can replace each token with itself and change
    /// nothing, and assigning the flag from that pass cleared it, which
    /// made the report state values from a file redaction had changed.
    #[test]
    fn test_sysctl_redacted_flag_survives_a_second_pass() {
        let mut snap = sysctl_and_config_snapshot("", "kernel.x = password=hunter2\n");
        redact(&mut snap, &RedactOptions::default());
        let (content, redacted) = sysctl_copy(&snap);
        assert_eq!(content, "kernel.x = password=REDACTED_PASSWORD_1\n");
        assert!(redacted);
        redact(&mut snap, &RedactOptions::default());
        let (content, redacted) = sysctl_copy(&snap);
        assert_eq!(content, "kernel.x = password=REDACTED_PASSWORD_1\n");
        assert!(redacted, "a second pass cleared the flag");
    }

    /// The config entry and the sysctl copy of one path read differently
    /// (the file changed between the two collectors' reads), but their
    /// findings are equal field for field, since a finding holds no
    /// matched text. Both are separate secrets and both findings stay.
    ///
    /// Not collector-driven: the scan harness's `MockExecutor` returns one
    /// content per path, so a scan cannot produce two different reads of
    /// the same file. The snapshot is planted here instead.
    #[test]
    fn test_sysctl_copy_read_differently_keeps_both_findings() {
        let mut snap = sysctl_and_config_snapshot(
            "db_password = canary-config\n",
            "db_password = canary-sysctl\n",
        );
        redact(&mut snap, &RedactOptions::default());

        let written = serde_json::to_string(&snap).unwrap();
        assert!(!written.contains("canary-config"), "{written}");
        assert!(!written.contains("canary-sysctl"), "{written}");
        let config = &snap.config.as_ref().unwrap().files[0].content;
        assert!(config.contains("REDACTED_"), "{config:?}");
        let (content, redacted) = sysctl_copy(&snap);
        assert!(content.contains("REDACTED_"), "{content:?}");
        assert!(redacted);
        let at_path: Vec<_> = snap
            .redactions
            .iter()
            .filter(|f| f.path == SYSCTL_APP_CONF)
            .collect();
        assert_eq!(at_path.len(), 2, "{at_path:?}");
        assert_eq!(at_path[0], at_path[1], "the two findings are equal");
    }

    /// The same text in both copies is one match recorded once, and the
    /// shared registry gives both copies the same token.
    #[test]
    fn test_sysctl_copy_read_identically_is_one_finding() {
        let text = "db_password = canary-same\n";
        let mut snap = sysctl_and_config_snapshot(text, text);
        redact(&mut snap, &RedactOptions::default());

        let config = snap.config.as_ref().unwrap().files[0].content.clone();
        let (content, redacted) = sysctl_copy(&snap);
        assert!(!content.contains("canary-same"), "{content:?}");
        assert_eq!(content, config, "one token for one secret");
        assert!(redacted);
        let at_path = snap
            .redactions
            .iter()
            .filter(|f| f.path == SYSCTL_APP_CONF)
            .count();
        assert_eq!(at_path, 1, "{:?}", snap.redactions);
    }

    /// One config file holding `content`, as a scan would collect it.
    fn config_snapshot(path: &str, content: &str) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: path.to_string(),
                content: content.to_string(),
                ..Default::default()
            }],
        });
        snap
    }

    /// Every input here was fully redacted when the whole match was
    /// replaced. Keeping the key must not cost any of that coverage: each
    /// listed secret is gone after `redact_string()` and after snapshot
    /// `redact()`, the snapshot is not labelled `FullyRedacted` over a
    /// surviving one, and a second pass changes nothing.
    #[test]
    fn test_inputs_redacted_by_whole_match_replacement_stay_redacted() {
        let cases: &[(&str, &[&str])] = &[
            (
                "jdbc:mysql://db/app?password=first&password=second",
                &["first", "second"],
            ),
            (
                "jdbc:mysql://db/app?password=first-secret&password=second-secret",
                &["first-secret", "second-secret"],
            ),
            (
                "jdbc:mysql://db/app?token=api-secret&password=db-secret",
                &["api-secret", "db-secret"],
            ),
            (
                "jdbc:mysql://db/app?next=postgres://u:inner@pg&password=outer",
                &["inner", "outer"],
            ),
            ("password=REDACTED_COMPANY_2026", &["COMPANY_2026"]),
            (
                "password=REDACTED_THIS_IS_THE_REAL_SECRET_123",
                &["THIS_IS_THE_REAL_SECRET_123"],
            ),
            ("token: REDACTED_PASSWORD_9", &["REDACTED_PASSWORD_9"]),
            ("secret=REDACTED_NOSUCHKIND_4", &["NOSUCHKIND"]),
            ("postgres://u:two words@db", &["two words"]),
            ("mongodb://u:two words@db", &["two words"]),
            ("redis://:two words@db", &["two words"]),
            ("postgres://u:tab\tbed@db", &["tab\tbed"]),
            ("mongodb+srv://u:tab\tbed@db", &["tab\tbed"]),
        ];
        let mut failures = Vec::new();
        for (input, secrets) in cases {
            let once = redact_string(input).into_owned();
            for secret in *secrets {
                if once.contains(secret) {
                    failures.push(format!("redact_string: {secret:?} survives in {once:?}"));
                }
            }
            let twice = redact_string(&once);
            if twice != once.as_str() {
                failures.push(format!("second pass of {input:?}: {once:?} -> {twice:?}"));
            }

            let mut snap = config_snapshot("/etc/app/app.conf", input);
            redact(&mut snap, &RedactOptions::default());
            let content = &snap.config.as_ref().unwrap().files[0].content;
            let written = serde_json::to_string(&snap).unwrap();
            let survivors: Vec<&&str> = secrets
                .iter()
                .filter(|s| content.contains(**s) || written.contains(**s))
                .collect();
            if !survivors.is_empty() {
                failures.push(format!(
                    "redact(): {survivors:?} survive from {input:?} under {:?}",
                    snap.redaction_state
                ));
            }
            if snap.redactions.is_empty() {
                failures.push(format!("redact(): no finding for {input:?}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// A JDBC URL that carries a credential anywhere has everything after
    /// `scheme://` replaced, up to the next whitespace: the authority, host,
    /// database and query string go together. Parsing the URL into parts
    /// shipped a password with no user before it, and the part of one
    /// holding a `?`. A second pass changes nothing, as the replaced URL
    /// has no `@` or `password=` left.
    #[test]
    fn test_a_jdbc_url_with_a_credential_is_replaced_after_its_scheme() {
        let cases: &[(&str, &str, &[&str])] = &[
            (
                "jdbc:mysql://u:authority-secret@db/app?password=query-secret",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["authority-secret", "query-secret"],
            ),
            (
                "jdbc:mysql://:authority-secret@db/app?password=query-secret",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["authority-secret", "query-secret"],
            ),
            (
                "jdbc:mysql://u:pa?ss@db/app?password=outer",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["pa?", "ss@", "outer"],
            ),
            (
                "jdbc:mysql://:only-secret@db/app",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["only-secret"],
            ),
            (
                "jdbc:mysql://u:spaced secret@db/app",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["spaced", "secret@"],
            ),
            (
                "url=jdbc:postgresql://u:inner@pg/app?password=outer tail",
                "url=jdbc:postgresql://REDACTED_JDBCPASSWORD_1 tail",
                &["inner", "outer"],
            ),
            // No credential, no change.
            (
                "jdbc:mysql://db/app?ssl=1&password=",
                "jdbc:mysql://db/app?ssl=1&password=",
                &[],
            ),
        ];
        for (input, want, secrets) in cases {
            let once = redact_string(input).into_owned();
            assert_eq!(&once, want, "{input:?}");
            assert_eq!(
                redact_string(&once),
                once.as_str(),
                "second pass of {input:?}"
            );

            let mut snap = config_snapshot("/etc/app/app.conf", input);
            redact(&mut snap, &RedactOptions::default());
            assert_eq!(&snap.config.as_ref().unwrap().files[0].content, want);
            let written = serde_json::to_string(&snap).unwrap();
            for secret in *secrets {
                assert!(!written.contains(secret), "{secret:?} from {input:?}");
            }
            let findings = scan_content(input, "/etc/app.conf");
            assert_eq!(
                findings.len(),
                usize::from(!secrets.is_empty()),
                "{input:?}"
            );
        }
    }

    /// Every input a review of redaction showed keeping secret bytes, from
    /// the first round to the last, through `redact_string()` and the
    /// snapshot path: the output is exactly the one given, no listed secret
    /// survives in it or anywhere in the serialized snapshot, and the
    /// snapshot is `FullyRedacted` with a finding. Redaction may take the
    /// quote, tag or text around a value with it; it never leaves any of
    /// the value behind. A value's end is not read off its punctuation, so
    /// an unquoted value runs to the next whitespace whatever it holds.
    /// The snapshot path is a shell-sourced file, where whitespace ends a
    /// value as it does for `redact_string()`; in an INI-style file a key
    /// that opens its line takes the rest of the line
    /// (`test_value_boundaries_follow_the_format`).
    #[test]
    fn test_no_secret_byte_survives_a_reviewed_input() {
        let cases: &[(&str, &str, &[&str])] = &[
            // A quote, `<` or `>` and punctuation after it are value.
            (
                r#"password=ab"/tail"#,
                "password=REDACTED_PASSWORD_1",
                &[r#"ab"/tail"#],
            ),
            (
                "password=ab',tail",
                "password=REDACTED_PASSWORD_1",
                &["ab',tail"],
            ),
            (
                "password=ab<;tail",
                "password=REDACTED_PASSWORD_1",
                &["ab<;tail"],
            ),
            (
                "password=ab>)tail",
                "password=REDACTED_PASSWORD_1",
                &["ab>)tail"],
            ),
            (
                r#"password=ab"]tail"#,
                "password=REDACTED_PASSWORD_1",
                &[r#"ab"]tail"#],
            ),
            (
                "password=ab'}tail",
                "password=REDACTED_PASSWORD_1",
                &["ab'}tail"],
            ),
            (
                r#"password="ab"/tail"#,
                "password=REDACTED_PASSWORD_1",
                &[r#""ab"/tail"#],
            ),
            (
                "password='ab'/tail",
                "password=REDACTED_PASSWORD_1",
                &["'ab'/tail"],
            ),
            (
                r#"password="ab\\"/tail"#,
                "password=REDACTED_PASSWORD_1",
                &[r#"ab\\"/tail"#],
            ),
            (
                r#"password="ab\"/tail"#,
                "password=REDACTED_PASSWORD_1",
                &[r#"ab\"/tail"#],
            ),
            // A value ending in a quote or `>` loses that too.
            (
                r#"password=ab""#,
                "password=REDACTED_PASSWORD_1",
                &[r#"ab""#],
            ),
            ("password=<x>", "password=REDACTED_PASSWORD_1", &["<x>"]),
            (
                r#"password=zsecret",zrest"#,
                "password=REDACTED_PASSWORD_1",
                &["zsecret", "zrest"],
            ),
            // An empty quoted prefix does not hide what follows it.
            (
                r#"password=""hunter2"#,
                "password=REDACTED_PASSWORD_1",
                &["hunter2"],
            ),
            (
                "password=''hunter2",
                "password=REDACTED_PASSWORD_1",
                &["hunter2"],
            ),
            (
                r#"DB_PASSWORD=""hunter2"#,
                "DB_PASSWORD=REDACTED_PASSWORD_1",
                &["hunter2"],
            ),
            (
                "DB_PASSWORD=''hunter2",
                "DB_PASSWORD=REDACTED_PASSWORD_1",
                &["hunter2"],
            ),
            // A quoted NSS/PAM word is a value, not the exempt keyword.
            (
                r#"password="files""#,
                "password=REDACTED_PASSWORD_1",
                &[r#""files""#],
            ),
            ("secret='ldap'", "secret=REDACTED_PASSWORD_1", &["ldap"]),
            (
                r#"password=files",hunter2"#,
                "password=REDACTED_PASSWORD_1",
                &["hunter2"],
            ),
            // A JDBC URL with a credential loses everything after its
            // scheme, through the next whitespace after its last marker.
            (
                r#"<db url="jdbc:mysql://db/app?sig=signsecret&password=\\"/>"#,
                r#"<db url="jdbc:mysql://REDACTED_JDBCPASSWORD_1"#,
                &["signsecret"],
            ),
            (
                r#"<db url="jdbc:mysql://db/app?sig=signsecret&password=\\"#,
                r#"<db url="jdbc:mysql://REDACTED_JDBCPASSWORD_1"#,
                &["signsecret"],
            ),
            (
                r#"url: "<db url='>jdbc:mysql://u:pa'ss@db/app?password=aux""#,
                r#"url: "<db url='>jdbc:mysql://REDACTED_JDBCPASSWORD_1"#,
                &["pa'ss", "=aux"],
            ),
            (
                r#"<db url="jdbc:mysql://u:secret\@db/app"/>"#,
                r#"<db url="jdbc:mysql://REDACTED_JDBCPASSWORD_1"#,
                &[r"u:secret\@"],
            ),
            // Earlier rounds: several credentials in one JDBC URL.
            (
                "jdbc:mysql://db/app?password=zfirst&password=zsecond",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["zfirst", "zsecond"],
            ),
            (
                "jdbc:mysql://db/app?token=api-secret&password=db-secret",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["api-secret", "db-secret"],
            ),
            (
                "jdbc:mysql://db/app?next=postgres://u:zinner@pg&password=zouter",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["zinner", "zouter"],
            ),
            (
                "jdbc:mysql://:authority-secret@db/app?password=query-secret",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["authority-secret", "query-secret"],
            ),
            (
                "jdbc:mysql://u:zpa?ss@db/app?password=zouter",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["zpa?ss", "zouter"],
            ),
            (
                "jdbc:postgresql://u:zinner@pg/app?password=zouter",
                "jdbc:postgresql://REDACTED_JDBCPASSWORD_1",
                &["zinner", "zouter"],
            ),
            (
                "jdbc:sqlserver://host;databaseName=app;user=sa;password=zsecret;encrypt=true",
                "jdbc:sqlserver://REDACTED_JDBCPASSWORD_1",
                &["zsecret"],
            ),
            (
                "url=jdbc:mysql://u:zsecret@db/app pool=4 password=zx tail=5",
                "url=jdbc:mysql://REDACTED_JDBCPASSWORD_1 tail=5",
                &["zsecret", "=zx"],
            ),
            (
                "jdbc:mysql://app:ztwo zwords@db",
                "jdbc:mysql://REDACTED_JDBCPASSWORD_1",
                &["ztwo", "zwords"],
            ),
            // Earlier rounds: a value spelled like a token, URI passwords
            // with a space, and bridges between patterns.
            (
                "password=REDACTED_COMPANY_2026",
                "password=REDACTED_PASSWORD_1",
                &["COMPANY_2026"],
            ),
            (
                "postgres://u:ztwo zwords@db",
                "postgres://u:REDACTED_POSTGRESPASSWORD_1@db",
                &["ztwo", "zwords"],
            ),
            (
                "mongodb://u:ztwo zwords@db",
                "mongodb://u:REDACTED_MONGODBPASSWORD_1@db",
                &["ztwo", "zwords"],
            ),
            (
                "redis://:ztwo zwords@db",
                "redis://:REDACTED_REDISPASSWORD_1@db",
                &["ztwo", "zwords"],
            ),
            (
                "db_password=postgres://u:a token=b@abcdefghijklmnopqrstuvwxyz",
                "db_password=REDACTED_PASSWORD_1",
                &["a token=b", "abcdefghijklmnopqrstuvwxyz"],
            ),
            (
                "postgres://longusername:token=za@redis://:zb longsecret@h",
                "postgres://longusername:REDACTED_POSTGRESPASSWORD_1@h",
                &["token=za", "zb longsecret"],
            ),
            (
                "password=postgres://u:zp zw@db",
                "password=REDACTED_PASSWORD_1@db",
                &["zp zw"],
            ),
            // Earlier rounds: AWS key ids.
            (
                "AKIAABCDEFGHIJKLMNOP AKIAQRSTUVWXYZ234567",
                "REDACTED_AWSKEY_2 REDACTED_AWSKEY_1",
                &["ABCDEFGHIJKLMNOP", "QRSTUVWXYZ234567"],
            ),
            (
                "# note\nAKIAABCDEFGHIJKLMNOP",
                "# note\nREDACTED_AWSKEY_1",
                &["ABCDEFGHIJKLMNOP"],
            ),
            // A JSON string under a credential key, quotes and all.
            (
                r#"{"password": "zsecret"}"#,
                r#"{"password": REDACTED_PASSWORD_1"#,
                &["zsecret"],
            ),
            (
                r#"{"token": "\/zsecret"}"#,
                r#"{"token": REDACTED_PASSWORD_1"#,
                &["zsecret"],
            ),
            (
                r#"{"db_password": "a\"ztwo zwords", "pool": 4}"#,
                r#"{"db_password": REDACTED_PASSWORD_1 "pool": 4}"#,
                &["ztwo", "zwords"],
            ),
            (
                r#"{"password": "files"}"#,
                r#"{"password": REDACTED_PASSWORD_1"#,
                &[r#""files""#],
            ),
            // A quoted value under an unquoted key: `\S+` stopped at the
            // first space inside the quotes.
            (
                r#"password: "two words""#,
                "password: REDACTED_PASSWORD_1",
                &["two w", "o words"],
            ),
            (
                "password='two words'",
                "password=REDACTED_PASSWORD_1",
                &["two w", "o words"],
            ),
            (
                r#"secret = "a b c""#,
                "secret = REDACTED_PASSWORD_1",
                &["a b", "b c"],
            ),
            (
                r#"DB_PASSWORD="x y" tail=1"#,
                "DB_PASSWORD=REDACTED_PASSWORD_1 tail=1",
                &["x y", "y\""],
            ),
            (
                r#"password: "files""#,
                "password: REDACTED_PASSWORD_1",
                &[r#""files""#],
            ),
            // Unterminated: to the end of the line.
            ("password: \"a b", "password: REDACTED_PASSWORD_1", &["a b"]),
            (
                "password: \"a\tb c\"",
                "password: REDACTED_PASSWORD_1",
                &["a\tb", "b c"],
            ),
            // A value that runs on into the next key does not hide that
            // key: each key is looked for from where the one before it
            // ends, not from where its value ends.
            (
                r#"{"password":"alpha","token":"beta gamma"}"#,
                r#"{"password":REDACTED_PASSWORD_1"#,
                // Bare `beta` is in the snapshot's own version string.
                &["alpha", "\"beta", "gamma"],
            ),
            (
                r#"{"password":"alpha","token": "bravo"}"#,
                r#"{"password":REDACTED_PASSWORD_2 REDACTED_PASSWORD_1"#,
                &["alpha", "bravo"],
            ),
            (
                r#"{"password":"za1","token":"zb2","secret":"zc3 zd4"}"#,
                r#"{"password":REDACTED_PASSWORD_1"#,
                &["za1", "zb2", "zc3", "zd4"],
            ),
            (
                r#"{"password":"za1","token": "zb2","secret": "zc3"}"#,
                r#"{"password":REDACTED_PASSWORD_3 REDACTED_PASSWORD_2 REDACTED_PASSWORD_1"#,
                &["za1", "zb2", "zc3"],
            ),
            // Unquoted values still stop at whitespace: `c` is not a value.
            (
                "password=za token=zb c",
                "password=REDACTED_PASSWORD_2 token=REDACTED_PASSWORD_1 c",
                &["za", "zb"],
            ),
            // A database URL password holding an `@` is read to the last
            // `@` of its authority, not cut at the first.
            (
                "url=postgres://u:p@pgtail9@db/app",
                "url=postgres://u:REDACTED_POSTGRESPASSWORD_1@db/app",
                &["pgtail9"],
            ),
            (
                "url=mongodb://u:p@mgtail9@db/app",
                "url=mongodb://u:REDACTED_MONGODBPASSWORD_1@db/app",
                &["mgtail9"],
            ),
            (
                "url=redis://:p@rdtail9@db/0",
                "url=redis://:REDACTED_REDISPASSWORD_1@db/0",
                &["rdtail9"],
            ),
            // A GitHub token under a key no credential pattern knows, and
            // two as flag arguments on one line.
            (
                "github_pat = ghp_FAKEaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "github_pat = REDACTED_GITHUB_TOKEN_1",
                &["FAKEaaaa"],
            ),
            (
                "ExecStart=/usr/bin/agent --token ghp_FAKEaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa --mirror-token gho_FAKEbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "ExecStart=/usr/bin/agent --token REDACTED_GITHUB_TOKEN_2 --mirror-token REDACTED_GITHUB_TOKEN_1",
                &["FAKEaaaa", "FAKEbbbb"],
            ),
        ];
        for (input, want, secrets) in cases {
            let once = redact_string(input).into_owned();
            assert_eq!(&once, want, "{input:?}");

            // `redact` also masks every URL user name the URL pass reads
            // in the input, which the pattern pass alone leaves.
            let want_snapshot = if mask_url_user_names(input, "").1.is_empty() {
                Cow::Borrowed(*want)
            } else {
                mask_url_user_names(want, "").0
            };
            let mut snap = config_snapshot("/etc/sysconfig/app", input);
            redact(&mut snap, &RedactOptions::default());
            assert_eq!(
                snap.config.as_ref().unwrap().files[0].content,
                want_snapshot,
                "{input:?}"
            );
            assert!(!snap.redactions.is_empty(), "{input:?}");
            assert!(
                matches!(
                    snap.redaction_state,
                    Some(RedactionState::FullyRedacted { .. })
                ),
                "{input:?}"
            );
            let written = serde_json::to_string(&snap).unwrap();
            for secret in *secrets {
                let escaped = serde_json::to_string(secret).unwrap();
                let escaped = &escaped[1..escaped.len() - 1];
                assert!(
                    !once.contains(secret),
                    "{secret:?} from {input:?}: {once:?}"
                );
                assert!(!written.contains(escaped), "{secret:?} from {input:?}");
            }
        }
    }

    /// What redaction costs instead of a secret byte: a quoted or XML
    /// value loses its closing quote, and its closing tag when the value
    /// runs into it, because where a value ends is not read off its
    /// punctuation. Format-aware redaction is what keeps them; until then
    /// these outputs are the expected ones.
    #[test]
    fn test_a_quoted_or_xml_value_loses_its_closing_syntax() {
        let cases: &[(&str, &str)] = &[
            // Tomcat context.xml
            (
                r#"<Resource name="jdbc/app" username="app" password="zsecret" url="jdbc:mysql://db/app"/>"#,
                r#"<Resource name="jdbc/app" username="app" password=REDACTED_PASSWORD_1 url="jdbc:mysql://db/app"/>"#,
            ),
            (
                r#"<Resource password="zsecret"/>"#,
                "<Resource password=REDACTED_PASSWORD_1",
            ),
            // A quoted JDBC URL
            (
                r#"url="jdbc:mysql://u:zsecret@db/app" pool=4"#,
                r#"url="jdbc:mysql://REDACTED_JDBCPASSWORD_1 pool=4"#,
            ),
            (
                r#"<db url="jdbc:mysql://u:zsecret@db/app" pool="4"/>"#,
                r#"<db url="jdbc:mysql://REDACTED_JDBCPASSWORD_1 pool="4"/>"#,
            ),
            (
                "<url>jdbc:mysql://u:zsecret@db/app</url>",
                "<url>jdbc:mysql://REDACTED_JDBCPASSWORD_1",
            ),
            // A JSON string under a credential key
            (
                r#"{"password": "zsecret", "pool": 4}"#,
                r#"{"password": REDACTED_PASSWORD_1 "pool": 4}"#,
            ),
            // A quoted value under an unquoted key, YAML and shell
            (
                r#"password: "zsecret two""#,
                "password: REDACTED_PASSWORD_1",
            ),
            (
                "DB_PASSWORD='zsecret two' export=1",
                "DB_PASSWORD=REDACTED_PASSWORD_1 export=1",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(redact_string(input), *want, "{input:?}");
            let mut snap = config_snapshot("/etc/app/context.xml", input);
            redact(&mut snap, &RedactOptions::default());
            assert_eq!(&snap.config.as_ref().unwrap().files[0].content, want);
        }
    }

    /// A URI's user and password classes cross `/`. A password written
    /// with a literal `/` (base64 passwords hold them) reads the same as a
    /// password-less URI whose query has an `@`, so the patterns keep the
    /// first covered and over-redact the second: the port, path and query
    /// before the `@` go with it.
    #[test]
    fn test_uri_password_with_a_slash_is_covered_at_the_cost_of_a_query_at() {
        let cases: &[(&str, &str)] = &[
            (
                "postgres://u:pa/zsecret@host/db",
                "postgres://u:REDACTED_POSTGRESPASSWORD_1@host/db",
            ),
            (
                "mongodb://u:pa/zsecret@host/db",
                "mongodb://u:REDACTED_MONGODBPASSWORD_1@host/db",
            ),
            // The cost.
            (
                "postgres://host:5432/db?u=a@b",
                "postgres://host:REDACTED_POSTGRESPASSWORD_1@b",
            ),
            (
                "mongodb://host:27017/db?authSource=a@b",
                "mongodb://host:REDACTED_MONGODBPASSWORD_1@b",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(redact_string(input), *want, "{input:?}");
        }
    }

    /// The generic match wins on `password=postgres://u:p w@db` (its whole
    /// match is longer), and its `\S+` value stops at the space inside the
    /// URI password. The URI match's secret runs on past it, so the winner
    /// absorbs it: dropping the URI match, as the whole-match replacement
    /// also did, shipped ` w`.
    #[test]
    fn test_overlap_absorbs_a_uri_password_the_generic_value_stops_inside() {
        let input = "password=postgres://u:p w@db";
        assert_eq!(redact_string(input), "password=REDACTED_PASSWORD_1@db");
        let findings = scan_content(input, "/etc/app.conf");
        assert_eq!(findings.len(), 1, "{findings:?}");
    }

    /// A high-confidence hint on a collected `.env` file is resolved only
    /// when every value of its variable, to the end of the line or a `#`
    /// comment, is a token this run issued. Each file also has
    /// `password=seed`, so `REDACTED_PASSWORD_1` is issued and the check
    /// cannot pass merely because the token is unknown. No pattern handles
    /// `DB_KEY`, so its line comes through as written and its hint stays
    /// unresolved, whatever follows the token: a `/`, a `:` or a space.
    #[test]
    fn test_hint_with_a_token_prefixed_value_stays_unresolved() {
        use inspectah_core::types::nonrpm::NonRpmSoftwareSection;
        let seeded = "password=seed\n";
        let redacted_seed = "password=REDACTED_PASSWORD_1\n";
        let cases = [
            ("DB_KEY", "DB_KEY=REDACTED_PASSWORD_1/hunter2\n", false),
            ("DB_KEY", "DB_KEY=REDACTED_PASSWORD_1:still-secret\n", false),
            ("DB_KEY", "DB_KEY=REDACTED_PASSWORD_1 still-secret\n", false),
            (
                "DB_KEY",
                "DB_KEY=REDACTED_PASSWORD_1\tstill-secret\n",
                false,
            ),
            // A `.env` value runs to the end of its line, so ` words` is
            // replaced with the rest of the value and the hint resolved.
            ("DB_PASSWORD", "DB_PASSWORD=two words\n", true),
            // A replaced value followed by a comment or nothing is handled.
            ("DB_PASSWORD", "DB_PASSWORD=hunter2 # rotated\n", true),
            ("DB_PASSWORD", "DB_PASSWORD=hunter2  \r\n", true),
        ];
        for (var, line, resolved) in cases {
            let content = format!("{line}{seeded}");
            let mut snap = InspectionSnapshot::new();
            snap.non_rpm_software = Some(NonRpmSoftwareSection {
                env_files: vec![ConfigFileEntry {
                    path: "opt/app/.env".to_string(),
                    content: content.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            snap.redaction_hints = vec![RedactionHint {
                path: "opt/app/.env".into(),
                reason: format!("environment variable '{var}' in .env file may contain a secret"),
                confidence: Some(Confidence::High),
            }];
            redact(&mut snap, &RedactOptions::default());
            let out = &snap.non_rpm_software.as_ref().unwrap().env_files[0].content;
            assert!(out.ends_with(redacted_seed), "{out:?}");
            if var == "DB_KEY" {
                assert!(out.starts_with(line), "no pattern handles DB_KEY: {out:?}");
            }
            match (&snap.redaction_state, resolved) {
                (Some(RedactionState::FullyRedacted { .. }), true) => {}
                (
                    Some(RedactionState::PartiallyRedacted {
                        unresolved_hints, ..
                    }),
                    false,
                ) => assert!(
                    unresolved_hints.iter().any(|h| h.path == "opt/app/.env"),
                    "{unresolved_hints:?}"
                ),
                (other, _) => panic!("{line:?}: resolved should be {resolved}, got {other:?}"),
            }
        }
    }

    /// A payload is redacted by its path's rules: a compose file by the
    /// patterns and the compose pass, any other text by the URL maskers
    /// and the patterns. Key delimiters and certificates are left alone,
    /// and a file with nothing to redact gives `None`.
    #[test]
    fn redact_payload_follows_the_file_rules() {
        let payload = redact_payload;
        let compose = "services:\n  db:\n    environment:\n      POSTGRES_PASSWORD: pgsecret99\n";
        let (text, findings) =
            payload(compose, "/opt/app/docker-compose.yml").expect("compose redacts");
        assert!(!text.contains("pgsecret99"), "{text}");
        assert!(!findings.is_empty());

        let git = "[remote \"origin\"]\n\turl = https://deploy:gitsecret77@git.example.com/r.git\n";
        let (text, findings) = payload(git, "/opt/app/repo/.git/config").expect("masks");
        assert!(!text.contains("gitsecret77"), "{text}");
        assert_eq!(findings[0].line, Some(2));

        let env = "API_TOKEN=supersecretvalue123\n";
        let (text, _) = payload(env, "/opt/app/.env").expect("env redacts");
        assert!(!text.contains("supersecretvalue123"), "{text}");

        for kept in [
            "const begin = \"-----BEGIN PRIVATE KEY-----\", end = \"-----END PRIVATE KEY-----\";\n",
            "{\"begin\":\"-----BEGIN PRIVATE KEY-----\",\"end\":\"-----END PRIVATE KEY-----\"}\n",
            "echo \"-----BEGIN PRIVATE KEY-----\"\n",
            "pem = \"-----BEGIN RSA PRIVATE KEY-----\\n\" + body\n",
            "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUQ\n-----END CERTIFICATE-----\n",
            "port = 8080\n",
        ] {
            assert!(payload(kept, "/opt/app/x").is_none(), "{kept}");
        }
    }

    /// One base64 line, as long as the smallest real key's body.
    const KEY_LINE: &str = "MC4CAQAwBQYDK2VwBCIEIBQh0WfR6aXEBHdgfX4ix5qDYmYRBZGZEmNFdzJ1Owlp";

    /// `KEY_LINE` cut into groups of `width`, joined by `sep`.
    fn split_key(width: usize, sep: &str) -> String {
        KEY_LINE
            .as_bytes()
            .chunks(width)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join(sep)
    }

    /// Whether `text` still holds `KEY_LINE` once every byte outside the
    /// base64 alphabet is dropped: recoverable key material.
    fn holds_key(text: &str) -> bool {
        let packed: String = text
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || "+/=".contains(*c))
            .collect();
        packed.contains(&KEY_LINE[..32]) || packed.contains(&KEY_LINE[32..])
    }

    /// A private-key block is left alone only when nothing but delimiters
    /// sits between its markers. A body in any spacing, split by other
    /// text, or after a marker nothing closes is replaced; the markers
    /// stay, and so does the rest of the file.
    #[test]
    fn payload_key_blocks_are_exempt_only_when_delimiter_only() {
        let begin = "-----BEGIN PRIVATE KEY-----";
        let end = "-----END PRIVATE KEY-----";
        let cases = [
            (
                "space split, closed, beside a token",
                format!(
                    "TLS_KEY=\"{begin} {} {end}\"\nAPI_TOKEN=supersecretvalue123\n",
                    split_key(4, " ")
                ),
            ),
            (
                "space split over lines",
                format!("key: |\n  {begin}\n  {}\n  {end}\n", split_key(4, "  \n  ")),
            ),
            (
                "comma split",
                format!("k = [\"{begin}\",{},\"{end}\"]\n", split_key(4, ",")),
            ),
            (
                "space split, no END marker",
                format!("TLS_KEY={begin} {}\nMODE=prod\n", split_key(4, " ")),
            ),
            (
                "escaped newlines, no END marker",
                format!("{{\"key\": \"{begin}\\n{KEY_LINE}\\n\"}}\n"),
            ),
        ];
        for (label, content) in cases {
            let (text, findings) = redact_payload(&content, "/opt/app/app.env")
                .unwrap_or_else(|| panic!("{label}: redacted"));
            assert!(!holds_key(&text), "{label}: {text}");
            assert!(!text.contains("supersecretvalue123"), "{label}: {text}");
            assert!(
                findings
                    .iter()
                    .any(|f| f.finding_kind == Some(FindingKind::PrivateKey)),
                "{label}: {findings:?}"
            );
            assert!(text.contains(begin), "{label}: the marker stays: {text}");
        }
        // The line after a key that nothing closes keeps its text.
        let (text, _) = redact_payload(
            &format!(
                "TLS_KEY={begin} {}\nAPI_TOKEN=supersecretvalue123\n",
                split_key(4, " ")
            ),
            "/opt/app/app.env",
        )
        .unwrap();
        assert!(text.contains("\nAPI_TOKEN=REDACTED_"), "{text}");
    }

    /// Exempt patterns are left out before overlaps are resolved, so a
    /// credential between private-key or certificate markers is redacted,
    /// with a finding, and the markers stay; a real certificate stays
    /// whole, also when a token sits beside it.
    #[test]
    fn payload_exemptions_never_hide_a_credential() {
        for (begin, end) in [
            ("-----BEGIN PRIVATE KEY-----", "-----END PRIVATE KEY-----"),
            ("-----BEGIN CERTIFICATE-----", "-----END CERTIFICATE-----"),
        ] {
            let json = format!(
                "{{\n  \"begin\": \"{begin}\",\n  \"api_token\": \"supersecretvalue123\",\n  \"end\": \"{end}\"\n}}\n"
            );
            let (text, findings) = redact_payload(&json, "/opt/app/tmpl.json")
                .unwrap_or_else(|| panic!("{begin}: redacted"));
            assert!(!text.contains("supersecretvalue123"), "{text}");
            assert!(text.contains(begin) && text.contains(end), "{text}");
            assert!(!findings.is_empty());
        }
        let cert =
            "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUQ\n-----END CERTIFICATE-----\n";
        let (text, _) = redact_payload(
            &format!("{cert}password=hunter2hunter2\n{cert}"),
            "/opt/app/bundle.pem",
        )
        .expect("the password is redacted");
        assert_eq!(text.matches(cert).count(), 2, "{text}");
        assert!(!text.contains("hunter2hunter2"), "{text}");
    }

    /// Every match is found in the original text, so a masker never
    /// hides a key from the pattern pass. The finding's reproducer: a
    /// proxy password whose value opens a private key whose body is split
    /// by spaces; the masker replaces only `-----BEGIN`, which would leave
    /// the body unrecognized. The key is gone, in a payload and in a
    /// compose file, and a URL masked after a multi-line key keeps its
    /// own line number.
    #[test]
    fn payload_matches_come_from_the_original_text() {
        let body = split_key(4, " ");
        let proxy = format!(
            "proxy_password=-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"
        );
        for path in ["/opt/app/dnf.conf", "/opt/app/.env"] {
            let (text, findings) = redact_payload(&proxy, path).expect("redacted");
            assert!(!holds_key(&text), "{path}: {text}");
            assert!(
                findings
                    .iter()
                    .any(|f| f.finding_kind == Some(FindingKind::PrivateKey)),
                "{path}: {findings:?}"
            );
        }
        let compose = format!(
            "services:\n  app:\n    environment:\n      DB_PASSWORD: -----BEGIN PRIVATE KEY-----\n        {body}\n        -----END PRIVATE KEY-----\n"
        );
        let (text, _) = redact_payload(&compose, "/opt/app/docker-compose.yml").expect("redacted");
        assert!(!holds_key(&text), "{text}");

        let git = format!(
            "-----BEGIN PRIVATE KEY-----\n{KEY_LINE}\n-----END PRIVATE KEY-----\n\
             url = https://deploy:gitsecret77@git.example.com/r.git\n"
        );
        let (text, findings) = redact_payload(&git, "/opt/app/repo.cfg").expect("redacted");
        assert!(!text.contains("gitsecret77") && !holds_key(&text), "{text}");
        assert!(
            findings
                .iter()
                .any(|f| f.source == "proxy_credential" && f.line == Some(4)),
            "{findings:?}"
        );
    }

    /// A compose file takes the URL credential maskers too: a password in
    /// a `command:` URL, which the compose pass does not read as an
    /// assignment, is masked. A compose file with no credential is left
    /// as it is.
    #[test]
    fn compose_payload_masks_url_credentials() {
        let compose = "services:\n  app:\n    image: docker.io/library/nginx:1.27\n    \
                       command: curl https://deploy:orchid92@api.example.test/v1\n";
        let (text, findings) =
            redact_payload(compose, "/usr/local/app/docker-compose.yml").expect("redacted");
        assert!(!text.contains("orchid92"), "{text}");
        assert!(text.contains("api.example.test/v1"), "{text}");
        assert!(
            findings
                .iter()
                .any(|f| f.source == "proxy_credential" && f.line == Some(4)),
            "{findings:?}"
        );

        let plain = "services:\n  web:\n    image: docker.io/library/nginx:1.27\n    \
                     command: curl https://api.example.test/v1\n";
        assert_eq!(redact_payload(plain, "/usr/local/app/compose.yaml"), None);
    }

    /// Two URL passwords on one line, each also a pattern match, keep
    /// the text between them and each take their own token: the URL
    /// maskers' rewrites are separate edits, and each pattern finding is
    /// reported because its token is written.
    #[test]
    fn mixed_url_credentials_keep_separate_tokens() {
        let line = "mongodb://u:pw@db https://u:AKIA0123456789ABCDEF@host/\n";
        let (text, findings) = redact_payload(line, "/opt/mixed/app.conf").expect("redacted");
        assert_eq!(
            text,
            "mongodb://[REDACTED]:REDACTED_MONGODBPASSWORD_1@db \
             https://[REDACTED]:REDACTED_AWSKEY_1@host/\n"
        );
        let mut patterns: Vec<_> = findings.iter().map(|f| f.pattern.as_str()).collect();
        patterns.sort_unstable();
        assert_eq!(
            patterns,
            [
                "awskey",
                "mongodbpassword",
                "url_user_name",
                "url_user_name"
            ],
            "{findings:#?}"
        );
    }

    /// Edits that overlap are applied as one, over all their bytes, and a
    /// pattern token stands for the merged span: no byte either edit
    /// replaces survives, and the masker's kept text does not come back.
    #[test]
    fn overlapping_payload_edits_replace_every_byte_once() {
        let content = "a=0123456789;b";
        let edit = |range: Range<usize>, text: &str, token: bool| PayloadEdit {
            range,
            text: text.into(),
            token,
            findings: Vec::new(),
        };
        assert_eq!(
            apply_payload_edits(
                content,
                vec![edit(2..9, "0[X]", false), edit(5..12, "TOKEN", true)]
            )
            .0,
            "a=TOKEN;b"
        );
        assert_eq!(
            apply_payload_edits(
                content,
                vec![edit(12..13, "", false), edit(2..4, "T", true)]
            )
            .0,
            "a=T23456789b"
        );
        assert_eq!(
            line_edit("caf\u{e9} x\n", "caf\u{e8} x\n"),
            (3..5, "\u{e8}".into())
        );
        assert_eq!(line_edit("same\n", "same\n"), (5..5, String::new()));
    }

    /// The check that a payload is what the snapshot's copy was read from
    /// runs `redact`'s own pass for that copy: it accepts the copy `redact`
    /// made, whatever numbers the snapshot gave its placeholders, and
    /// refuses text that changed.
    #[test]
    fn redacted_copy_check_runs_the_snapshot_pass() {
        use inspectah_core::types::containers::{ComposeFile, ContainerSection};
        let env = "proxy_password=-----BEGIN PRIVATE KEY-----\nMC4C AQAw BQYD K2Vw BCIE IBQh \
            0WfR 6aXE BHdg fX4i x5qD YmYR BZGZ EmNF dzJ1 Owlp\n-----END PRIVATE KEY-----\n\
            API_TOKEN=supersecretvalue123\n";
        let compose = "services:\n  db:\n    environment:\n      POSTGRES_PASSWORD: pgsecret99\n";
        let mut snap = InspectionSnapshot::new();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            env_files: vec![
                // Earlier files take the low numbers.
                ConfigFileEntry {
                    path: "opt/other/.env".to_string(),
                    content: "API_TOKEN=anothersecret456\nPASSWORD=hunter2hunter2\n".into(),
                    ..Default::default()
                },
                ConfigFileEntry {
                    path: "opt/app/.env".to_string(),
                    content: env.into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        snap.containers = Some(ContainerSection {
            compose_files: vec![ComposeFile {
                path: "opt/app/docker-compose.yml".into(),
                raw_content: Some(compose.into()),
                ..Default::default()
            }],
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());
        let env_copy = &snap.non_rpm_software.as_ref().unwrap().env_files[1].content;
        assert!(!env_copy.contains("BEGIN"), "{env_copy}");
        assert!(is_redacted_copy_of(
            SnapshotText::EnvFile,
            "opt/app/.env",
            env_copy,
            env
        ));
        assert!(!is_redacted_copy_of(
            SnapshotText::EnvFile,
            "opt/app/.env",
            env_copy,
            &env.replace("API_TOKEN", "API_KEY")
        ));
        let compose_copy = snap.containers.as_ref().unwrap().compose_files[0]
            .raw_content
            .as_deref()
            .unwrap();
        assert!(is_redacted_copy_of(
            SnapshotText::ComposeFile,
            "opt/app/docker-compose.yml",
            compose_copy,
            compose
        ));
        assert!(!is_redacted_copy_of(
            SnapshotText::ComposeFile,
            "opt/app/docker-compose.yml",
            compose_copy,
            &format!("{compose}    ports: [\"80:80\"]\n")
        ));
    }

    /// The snapshot pass finds every edit in the original text: an `.env`
    /// URL password the patterns have no rule for is masked, a compose
    /// private key whose `BEGIN` marker the compose pass rewrites loses
    /// its body too, the twin check accepts both copies, and files with
    /// no credential come out byte-identical.
    #[test]
    fn snapshot_pass_matches_on_the_original_text() {
        let run = |kind, path: &str, text: &str| {
            let mut out = text.to_owned();
            let findings =
                redact_snapshot_text(kind, &mut out, path, &mut CounterRegistry::default());
            assert!(is_redacted_copy_of(kind, path, &out, text), "{out}");
            (out, findings)
        };

        let env = "SERVICE_URL=https://deploy:orchid92@api.example.test/v1
PORT=8080
";
        let (out, findings) = run(SnapshotText::EnvFile, "opt/app/.env", env);
        assert!(!out.contains("orchid92"), "{out}");
        assert!(out.contains("https://[REDACTED]:"), "{out}");
        assert!(out.ends_with("@api.example.test/v1\nPORT=8080\n"), "{out}");
        assert!(!findings.is_empty());

        let compose = "services:\n  app:\n    environment:\n      \
            PRIVATE_KEY: -----BEGIN PRIVATE KEY-----\n        MC4C AQAw BQYD K2Vw BCIE IBQh \
            0WfR 6aXE BHdg fX4i x5qD YmYR BZGZ EmNF dzJ1 Owlp\n        \
            -----END PRIVATE KEY-----\n      LOG_LEVEL: info\n";
        let (out, findings) = run(
            SnapshotText::ComposeFile,
            "opt/app/docker-compose.yml",
            compose,
        );
        let packed: String = out.chars().filter(|c| !c.is_whitespace()).collect();
        for run in [
            "MC4CAQAwBQYDK2VwBCIEIBQh0WfR6aXE",
            "BHdgfX4ix5qDYmYRBZGZEmNFdzJ1Owlp",
        ] {
            assert!(!packed.contains(run), "{out}");
        }
        assert!(out.contains("PRIVATE_KEY: "), "{out}");
        assert!(out.ends_with("      LOG_LEVEL: info\n"), "{out}");
        assert!(!findings.is_empty());

        // The compose pass alone still reports, once.
        let (out, findings) = run(
            SnapshotText::ComposeFile,
            "opt/app/docker-compose.yml",
            "services:\n  app:\n    environment:\n      AUTH_HEADER: Basic\r\n",
        );
        assert_eq!(
            out,
            "services:\n  app:\n    environment:\n      AUTH_HEADER: <REDACTED>\r\n"
        );
        assert_eq!(
            findings,
            vec![compose_secret_finding(
                Source::File("opt/app/docker-compose.yml"),
                4
            )]
        );

        // And beside another credential, each value once, on its own line.
        let compose = "services:\n  app:\n    environment:\n      \
            POSTGRES_PASSWORD: compose-0-pw\n      AUTH_HEADER: Basic compose1\n";
        let path = "opt/app/docker-compose.yml";
        let payload = redact_payload(compose, path).expect("it is redacted");
        for (out, findings) in [run(SnapshotText::ComposeFile, path, compose), payload] {
            assert!(
                !out.contains("compose-0") && !out.contains("compose1"),
                "{out}"
            );
            let mut lines: Vec<_> = findings.iter().map(|f| f.line).collect();
            lines.sort_unstable();
            assert_eq!(lines, [Some(4), Some(5)], "{findings:?}");
        }

        for (kind, path, text) in [
            (
                SnapshotText::EnvFile,
                "opt/app/.env",
                "PORT=8080\r\nLOG_LEVEL=info  \n",
            ),
            (
                SnapshotText::ComposeFile,
                "opt/app/docker-compose.yml",
                "services:\r\n  web:\n    image: nginx  \n    environment:\n      \
                 TZ: UTC  \n      PORT: 80",
            ),
        ] {
            let (out, findings) = run(kind, path, text);
            assert_eq!(out, text);
            assert!(findings.is_empty(), "{findings:?}");
        }
    }

    /// dracut's credential arguments inside config text, where a kernel
    /// command line sits in another file's syntax. From the first byte of
    /// a credential's value, everything up to the closing quote of the
    /// quoted string the name sits in is replaced, or up to the end of the
    /// line when the name sits in no quote, the string is not closed on
    /// the line, or anything but whitespace follows the closing quote, as
    /// a shell would join it to the word, punctuation included. Neighbouring
    /// arguments in the same string go with it. The assignment stays, and
    /// so does the string's closing quote unless the value runs to the end
    /// of the line, which takes a list's closing syntax too. The same text
    /// comes out of the config pass and the unmanaged payload pass, and
    /// the findings name each replacement.
    #[test]
    fn test_dracut_credentials_in_config_text_are_redacted_whole() {
        let cases: &[(&str, &str, &str)] = &[
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX=\"netroot=iscsi:alice:Canary7k:bob:Canary8k@192.0.2.10::::\
                 iqn.example:disk cifspass=Canary9k\"\n",
                "GRUB_CMDLINE_LINUX=\"netroot=REDACTED_PASSWORD_1\"\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX='quiet root=iscsi:alice:Canary7k@192.0.2.10\
                 ::::iqn.example:disk'\n",
                "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX='quiet root=REDACTED_PASSWORD_1'\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX='cifspass=Canary7k'\n",
                "GRUB_CMDLINE_LINUX='cifspass=REDACTED_PASSWORD_1'\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX=\"$GRUB_CMDLINE_LINUX cifspass=\\\"Canary7k\\\"\"\n",
                "GRUB_CMDLINE_LINUX=\"$GRUB_CMDLINE_LINUX cifspass=REDACTED_PASSWORD_1\"\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX=\"quiet netroot=\\\"iscsi:u:Canary7k@192.0.2.10::::\
                 iqn.example:a\\\" ro\"\n",
                "GRUB_CMDLINE_LINUX=\"quiet netroot=REDACTED_PASSWORD_1\"\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX=\"quiet cifspass=\\\"Canary 7k\\\" ro\"\n",
                "GRUB_CMDLINE_LINUX=\"quiet cifspass=REDACTED_PASSWORD_1\"\n",
            ),
            (
                "/etc/default/grub",
                "#GRUB_CMDLINE_LINUX=\"cifspass=Canary7k\"\n",
                "#GRUB_CMDLINE_LINUX=\"cifspass=REDACTED_PASSWORD_1\"\n",
            ),
            (
                "/boot/grub2/grubenv",
                "kernelopts=root=iscsi:alice:Canary7k:bob:Canary8k@192.0.2.10::::iqn.example:disk \
                 ro\n",
                "kernelopts=root=REDACTED_PASSWORD_1\n",
            ),
            (
                "/root/anaconda-ks.cfg",
                "bootloader --append=\"netroot=iscsi:alice:Canary7k@192.0.2.10::::iqn.example:disk \
                 quiet\" --location=mbr\n",
                "bootloader --append=\"netroot=REDACTED_PASSWORD_1\" --location=mbr\n",
            ),
            (
                "/etc/dracut.conf.d/net.conf",
                "kernel_cmdline+=\" cifsuser=alice cifspass=\"Canary7k \"\n",
                "kernel_cmdline+=\" cifsuser=alice cifspass=REDACTED_PASSWORD_1\"\n",
            ),
            (
                "/etc/app/boot.conf",
                "options \"netroot=iscsi:alice:Canary 7k@192.0.2.10::::iqn.example:disk\" rw\n",
                "options \"netroot=REDACTED_PASSWORD_1\" rw\n",
            ),
            (
                "/etc/app/boot.conf",
                "options cifspass=\"Canary 7k\" rw\r\n",
                "options cifspass=REDACTED_PASSWORD_1\r\n",
            ),
            (
                "/etc/app/kargs.toml",
                "kargs = [\"netroot=iscsi:alice:Canary7k@192.0.2.10::::iqn.example:disk\", \
                 \"cifspass=Canary9k\"]\n",
                "kargs = [\"netroot=REDACTED_PASSWORD_1\n",
            ),
            (
                "/etc/app/kargs.json",
                "{\"kargs\":[\"cifspass=Canary7k\",\"netroot=iscsi:u:Canary8k@192.0.2.10::::\
                 iqn.example:a\"]}\n",
                "{\"kargs\":[\"cifspass=REDACTED_PASSWORD_1\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX=\"netroot=iscsi:u:Canary'7k@192.0.2.10::::iqn.example:a \
                 netroot=iscsi:u:Canary'7k@192.0.2.11::::iqn.example:b\"\n",
                "GRUB_CMDLINE_LINUX=\"netroot=REDACTED_PASSWORD_1\"\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX='netroot=iscsi:u:Canary\"7k@192.0.2.10::::iqn.example:a \
                 netroot=iscsi:u:Canary\"7k@192.0.2.11::::iqn.example:b'\n",
                "GRUB_CMDLINE_LINUX='netroot=REDACTED_PASSWORD_1'\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX='quiet cifspass=Can'\"'\"'ary7k ro'\n",
                "GRUB_CMDLINE_LINUX='quiet cifspass=REDACTED_PASSWORD_1\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX=\"quiet cifspass=Canary\",7k\n",
                "GRUB_CMDLINE_LINUX=\"quiet cifspass=REDACTED_PASSWORD_1\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX=\"quiet netroot=iscsi:u\",name:Canary7k@192.0.2.10::::\
                 iqn.example:a\n",
                "GRUB_CMDLINE_LINUX=\"quiet netroot=REDACTED_PASSWORD_1\n",
            ),
            (
                "/etc/default/grub",
                "GRUB_CMDLINE_LINUX=\"quiet cifspass=Canary7k ro\n",
                "GRUB_CMDLINE_LINUX=\"quiet cifspass=REDACTED_PASSWORD_1\n",
            ),
            (
                "/etc/default/grub",
                "# don't: GRUB_CMDLINE_LINUX=\"cifspass=Canary7k'\"\n",
                "# don't: GRUB_CMDLINE_LINUX=\"cifspass=REDACTED_PASSWORD_1\n",
            ),
        ];
        for (path, input, want) in cases {
            let mut snap = config_snapshot(path, input);
            redact(&mut snap, &RedactOptions::default());
            assert_eq!(
                snap.config.as_ref().unwrap().files[0].content,
                *want,
                "config {input:?}"
            );
            let tokens = want.matches("REDACTED_PASSWORD_").count();
            assert_eq!(snap.redactions.len(), tokens, "{:#?}", snap.redactions);
            assert!(
                snap.redactions.iter().all(|f| f.path == *path),
                "{:#?}",
                snap.redactions
            );

            let (text, findings) = redact_payload(input, path).expect("redacted");
            assert_eq!(text, *want, "payload {input:?}");
            assert_eq!(findings.len(), tokens, "{findings:?}");
            assert_eq!(scan_content(input, path).len(), tokens, "{input:?}");
            assert_eq!(redact_string(input), *want, "string {input:?}");
        }
    }

    /// Text that names dracut's parameters without a credential stays as
    /// written: an iSCSI root with no `@`, quoted or not, a root that is not iSCSI, a
    /// parameter whose name only ends in `root`, a `cifspass=` with no
    /// value, and prose that mentions `netroot`.
    #[test]
    fn test_dracut_parameters_without_credentials_stay() {
        for text in [
            "GRUB_CMDLINE_LINUX=\"netroot=iscsi:192.0.2.10::::iqn.example:disk quiet\"\n",
            "GRUB_CMDLINE_LINUX=\"netroot=\\\"iscsi:192.0.2.10::::iqn.example:a\\\" ro\"\n",
            "GRUB_CMDLINE_LINUX=\"root=/dev/mapper/rhel-root ro\"\n",
            "kernelopts=root=UUID=0123 ro rd.lvm.lv=rhel/root\n",
            "options chroot=iscsi:alice:pw@192.0.2.10::::iqn.example:disk\n",
            "GRUB_CMDLINE_LINUX=\"cifspass= quiet\"\n",
            "options cifspass=\"\" quiet\n",
            "# Set netroot to the iSCSI target, see dracut.cmdline(7).\n",
            "mail=root@example.com\n",
        ] {
            let mut snap = config_snapshot("/etc/default/grub", text);
            redact(&mut snap, &RedactOptions::default());
            assert_eq!(snap.config.as_ref().unwrap().files[0].content, text);
            assert!(snap.redactions.is_empty(), "{:#?}", snap.redactions);
            assert_eq!(redact_payload(text, "/opt/app/boot.conf"), None, "{text:?}");
            assert!(
                scan_content(text, "/etc/default/grub").is_empty(),
                "{text:?}"
            );
        }
    }

    /// A long line of nested assignments or many arguments is read a
    /// bounded number of times: no stack depth per `=` and no rescan of
    /// the line per argument.
    #[test]
    fn test_dracut_reading_of_a_long_line_is_bounded() {
        let nested = format!("{}iscsi:x\n", "root=".repeat(200_000));
        assert!(dracut_credential_matches(&nested).is_empty());
        let many = format!("{}cifspass=Canary7k\n", "root=a ".repeat(200_000));
        let found = dracut_credential_matches(&many);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.secret(&many), "Canary7k");
    }

    /// A JSON-escaped scheme separator (`https:\/\/`) spells the same URL
    /// as `https://`, in a config file and in a `package.json` registry
    /// value alike: its user name and password are masked as the plain
    /// form's are, every URL on the line, and the escapes stay as written.
    /// The plain form is in the table to show it reads the same.
    #[test]
    fn test_json_escaped_urls_mask_their_credentials() {
        let config_cases: &[(&str, &str)] = &[
            (
                r#"{"url":"https:\/\/abc123@host\/r"}"#,
                r#"{"url":"https:\/\/[REDACTED]@host\/r"}"#,
            ),
            (
                r#"{"url":"https://abc123@host/r"}"#,
                r#"{"url":"https://[REDACTED]@host/r"}"#,
            ),
            (
                r#"{"url":"https:\/\/deploy:s3cret@host\/r"}"#,
                r#"{"url":"https:\/\/[REDACTED]:[REDACTED]@host\/r"}"#,
            ),
            (
                r#"{"a":"https:\/\/u1:pw1@h1","b":"https:\/\/tok2@h2"}"#,
                r#"{"a":"https:\/\/[REDACTED]:[REDACTED]@h1","b":"https:\/\/[REDACTED]@h2"}"#,
            ),
            (
                r#"{"url":"https:/\/abc123@host"}"#,
                r#"{"url":"https:/\/[REDACTED]@host"}"#,
            ),
            (
                r#"{"db":"postgres:\/\/app:two words@db\/app"}"#,
                r#"{"db":"postgres:\/\/[REDACTED]:REDACTED_POSTGRESPASSWORD_1@db\/app"}"#,
            ),
        ];
        for &(input, want) in config_cases {
            let mut snap = config_snapshot("/etc/app/config.json", &format!("{input}\n"));
            redact(&mut snap, &RedactOptions::default());
            let out = &snap.config.as_ref().unwrap().files[0].content;
            assert_eq!(out, &format!("{want}\n"), "{input}");
        }

        let manifest_cases: &[(&str, &str)] = &[
            (
                "{\n  \"registry\": \"https:\\/\\/abc123@npm.example\\/r\"\n}\n",
                "{\n  \"registry\": \"https:\\/\\/REDACTED@npm.example\\/r\"\n}\n",
            ),
            (
                "{\n  \"registry\": \"https://abc123@npm.example/r\"\n}\n",
                "{\n  \"registry\": \"https://REDACTED@npm.example/r\"\n}\n",
            ),
        ];
        for &(input, want) in manifest_cases {
            let mut manifest_files = std::collections::BTreeMap::new();
            manifest_files.insert("package.json".to_string(), input.to_string());
            let mut snap = InspectionSnapshot::new();
            snap.non_rpm_software = Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    path: "/srv/web".into(),
                    manifest_files,
                    ..Default::default()
                }],
                ..Default::default()
            });
            redact(&mut snap, &RedactOptions::default());
            let item = &snap.non_rpm_software.as_ref().unwrap().items[0];
            assert_eq!(item.manifest_files["package.json"], want, "{input}");
            let manifest_findings = snap
                .redactions
                .iter()
                .filter(|f| f.source == "manifest_auth")
                .count();
            assert_eq!(manifest_findings, 1, "{input}: {:#?}", snap.redactions);
        }
    }

    /// A kernel module or initramfs `key=` setting the generic pattern
    /// leaves alone is hinted at Medium confidence, so the hint never
    /// clears on its own: every case is a flagged finding and the snapshot
    /// is only partly redacted, including a value a pattern replaced whole
    /// (a made-up GitHub token) mid-line, quoted or as the final setting,
    /// one followed by more of the same shell word, and a key path. The
    /// hint stays out of the Containerfile, which lists file findings only.
    #[test]
    fn test_kernel_config_key_hint_never_resolves() {
        use crate::render::containerfile::render_containerfile;
        use inspectah_collect::inspectors::config::kernel_key_hints::kernel_key_hints;
        use inspectah_core::types::config::ConfigCategory;

        const DRACUT: &str = "/etc/dracut.conf.d/90-luks.conf";
        const MODPROBE: &str = "/etc/modprobe.d/mymod.conf";
        let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
        let cases = [
            (MODPROBE, format!("options mymod key={token} debug=1\n")),
            (MODPROBE, format!("options mymod key=\"{token}\" debug=1\n")),
            (
                DRACUT,
                format!("kernel_cmdline+=\" rd.luks.key={token} \"\n"),
            ),
            (MODPROBE, format!("options mymod key={token}\n")),
            (DRACUT, format!("export \"luks_key={token} 0xdeadbeef\"\n")),
            (DRACUT, format!("luks_key={token}\" 0xdeadbeef\"\n")),
            (
                DRACUT,
                "kernel_cmdline+=\" rd.luks.key=/keyfile \"\n".to_string(),
            ),
        ];
        for (path, content) in cases {
            let category = if path == DRACUT {
                ConfigCategory::Initramfs
            } else {
                ConfigCategory::KernelModule
            };
            let mut snap = config_snapshot(path, &content);
            snap.config.as_mut().unwrap().files[0].category = category;
            snap.redaction_hints = kernel_key_hints(&snap.config.as_ref().unwrap().files);
            assert_eq!(snap.redaction_hints.len(), 1, "{content:?}");
            redact(&mut snap, &RedactOptions::default());
            assert!(
                !snap.config.as_ref().unwrap().files[0]
                    .content
                    .contains(&token),
                "{content:?}: the token is replaced"
            );

            let hint_findings: Vec<&RedactionFinding> = snap
                .redactions
                .iter()
                .filter(|f| f.source == "inspector_hint")
                .collect();
            let [finding] = hint_findings.as_slice() else {
                panic!("{content:?}: one hint finding: {:#?}", snap.redactions);
            };
            assert_eq!(finding.kind, RedactionKind::Flagged, "{content:?}");
            assert_eq!(finding.confidence, Some(Confidence::Medium), "{content:?}");
            assert!(
                matches!(
                    snap.redaction_state,
                    Some(RedactionState::PartiallyRedacted { .. })
                ),
                "{content:?}: {:?}",
                snap.redaction_state
            );

            let containerfile = render_containerfile(&snap, None, None);
            assert!(
                !containerfile.contains(&finding.remediation)
                    && !containerfile.contains("Flagged for Review"),
                "{content:?}: {containerfile}"
            );
        }
    }

    // --- Password hash formats (crypt(5)) ---

    /// Made-up hashes, one per format the redaction recognises, each
    /// generated from a throwaway password or random bytes. The prefixed
    /// ones carry a marker so a surviving fragment shows too.
    const DES: &str = "Xy7G.Aadn.We.";
    const BIGCRYPT: &str = "Xy7G.Aadn.We.Qp3rStUvWxk";
    const BSDI: &str = "_J9..abcdwjMvxhwJUuk";
    const PREFIXED_HASHES: [&str; 14] = [
        "$1$c2FsdA$Zq9mk1Lp4sR8tW1yZ0abc.",
        "$2$10$Zq9mkIrf/WJ8.i4QkYIemfXTXLjOpr8rwXccyx7wLruyrRtk7wwS4",
        "$2a$10$Zq9mkIrf/WJ8.i4QkYIemfXTXLjOpr8rwXccyx7wLruyrRtk7wwS4",
        "$2b$12$Zq9mkIrf/WJ8.i4QkYIemfXTXLjOpr8rwXccyx7wLruyrRtk7wwS4",
        "$2x$10$Irf/WJ8.i4QkYIemfXTXLjOpr8rwXccyx7wLruyrRtk7wwS4vDZdU",
        "$2y$10$Zq9mkIrf/WJ8.i4QkYIemfXTXLjOpr8rwXccyx7wLruyrRtk7wwS4",
        "$3$$c36327906f328db9759cee0efb1f3634",
        "$5$rounds=5000$c2FsdA$Zq9mkTW1yZ0abcdefghij",
        "$6$c2FsdA$Zq9mkTW1yZ0abcdefghijklmnop",
        "$y$j9T$c2FsdA$Zq9mkTW1yZ0abcdefghij",
        "$gy$j9T$c2FsdA$Zq9mkTW1yZ0abcdefghij",
        "$7$CU..../....c2FsdA$Zq9mkTW1yZ0abcdefghij",
        "$sha1$40000$c2FsdA$Zq9mkTW1yZ0abcdefghij",
        "!$6$c2FsdA$Zq9mkLockedabcdefghij",
    ];

    /// Redacts one config file through `redact()` and returns its content
    /// and the whole snapshot as serialized.
    fn redact_one_file(path: &str, content: &str) -> (String, String, usize) {
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: path.to_string(),
                content: content.to_string(),
                ..Default::default()
            }],
        });
        redact(&mut snapshot, &RedactOptions::default());
        let serialized = serde_json::to_string(&snapshot).expect("the snapshot serializes");
        let findings = snapshot
            .redactions
            .iter()
            .filter(|f| f.path == path)
            .count();
        let file = snapshot.config.unwrap().files.remove(0);
        (file.content, serialized, findings)
    }

    /// A made-up DES hash whose salt is `//`, which a URL's authority
    /// also starts with.
    const DES_SLASH_SALT: &str = "//Xy7GAadnWe.";

    /// Lock-marker runs a password field can start with: `!` locks it,
    /// `*` disables it, and `usermod -L` on a locked or disabled account
    /// adds another `!`.
    const LOCK_MARKER_RUNS: [&str; 8] = ["", "!", "!!", "*", "!!!", "!*", "*!", "!!*"];

    /// `content`, redacted as the config file at `path`, has lost `hash`
    /// from the whole serialized snapshot, kept the text around it as
    /// written, and reported it.
    fn assert_hash_redacted(path: &str, content: &str, hash: &str) {
        let (redacted, serialized, findings) = redact_one_file(path, content);
        let json_hash = serde_json::to_string(hash).unwrap();
        let json_hash = json_hash.trim_matches('"');
        assert!(
            !serialized.contains(json_hash),
            "{path}: {content:?} kept its hash in the snapshot: {redacted:?}"
        );
        if hash.contains("Zq9mk") {
            assert!(!serialized.contains("Zq9mk"), "{path}: {content:?}");
        }
        // A quoted value's quotes may go with it.
        let (before, after) = content.split_once(hash).unwrap();
        let (before, after) = (before.trim_end_matches('"'), after.trim_start_matches('"'));
        assert!(
            redacted.starts_with(before)
                && redacted.ends_with(after)
                && redacted.contains("REDACTED_"),
            "{path}: {content:?} lost the text around its hash: {redacted:?}"
        );
        assert!(findings >= 1, "{path}: {content:?} reported nothing");
    }

    /// `content`, redacted as the config file at `path`, is byte for byte
    /// as written and reported nowhere.
    fn assert_kept(path: &str, content: &str) {
        let (redacted, _, findings) = redact_one_file(path, content);
        assert_eq!(redacted, content, "{path}: {content:?} was changed");
        assert_eq!(findings, 0, "{path}: {content:?} was reported");
    }

    /// Every hash format, in every context that marks a password field, is
    /// gone from the whole serialized snapshot, and the text around it
    /// survives as written.
    #[test]
    fn every_hash_format_is_redacted_from_the_snapshot() {
        let mut cases: Vec<(&str, String, &str)> = Vec::new();
        // A prefixed hash anywhere.
        for hash in PREFIXED_HASHES {
            cases.push(("/etc/app.conf", format!("stored {hash} here\n"), hash));
        }
        // An unprefixed hash in an account file's password field, bare or
        // behind a lock-marker run.
        for hash in [DES, BIGCRYPT, BSDI] {
            for marker in LOCK_MARKER_RUNS {
                cases.push((
                    "/etc/shadow-",
                    format!("alice:{marker}{hash}:19000:0:99999:7:::\n"),
                    hash,
                ));
            }
            cases.push(("/etc/gshadow", format!("wheel:{hash}::alice\n"), hash));
            cases.push((
                "/etc/passwd",
                format!("root:{hash}:0:0:root:/root:/bin/bash\n"),
                hash,
            ));
            // htpasswd's two-field line, in a file named for passwords.
            cases.push(("/etc/nginx/.htpasswd", format!("web:{hash}\n"), hash));
            cases.push(("/etc/squid/passwd", format!("web:{hash}\r\n"), hash));
            // A credential key's value is masked whole already.
            cases.push(("/etc/app.conf", format!("password={hash}\n"), hash));
            cases.push((
                "/etc/app/settings.json",
                format!("{{\"password\": \"{hash}\" }}\n"),
                hash,
            ));
        }
        for (path, content, hash) in &cases {
            assert_hash_redacted(path, content, hash);
        }
    }

    /// An unprefixed hash, BSDI's included, is read in a credential
    /// directive: the value of a key named for a password hash, and
    /// kickstart's `rootpw` and `user` passwords with `--iscrypted`, the
    /// key, value or option quoted or not, as kickstart's shell-style
    /// reading takes a quoted option. Only the hash is replaced.
    #[test]
    fn credential_directives_lose_unprefixed_hashes() {
        let mut cases: Vec<(&str, String, &str)> = Vec::new();
        for hash in [DES, BIGCRYPT, BSDI] {
            for line in [
                format!("password_hash: {hash}\n"),
                format!("password_hash={hash}\n"),
                format!("  hashed_password = \"{hash}\"\n"),
                format!("passwd_crypt '{hash}'\n"),
                format!("PASSWORD_HASH='{hash}'\n"),
                format!("{{\"user\": {{\"password_hash\": \"{hash}\"}}}}\n"),
                format!("password_hash = {hash}  # rotated\n"),
                // A delimiter that ends a value in its syntax.
                format!("password_hash={hash};\n"),
                format!("{{password_hash: {hash}, enabled: true}}\n"),
                format!("{{enabled: true, password_hash: {hash}}}\n"),
                format!("hashes: [{{password_hash: {hash}}}]\n"),
                format!("checks: [password_hash: {hash}]\n"),
            ] {
                cases.push(("/etc/app/settings.conf", line, hash));
            }
            for line in [
                format!("rootpw --iscrypted {hash}\n"),
                format!("rootpw --lock --iscrypted \"{hash}\"\r\n"),
                format!("rootpw {hash} --iscrypted\n"),
                format!("user --name=alice --iscrypted --password={hash}\n"),
                format!("user --name=alice --password {hash} --iscrypted --groups=wheel\n"),
                format!("rootpw '--iscrypted' {hash}\n"),
                format!("user --name=sample \"--iscrypted\" --password {hash}\n"),
                format!("user --name=sample --\"iscrypted\" \"--password\" '{hash}'\n"),
                // An unquoted `#` right after a quoted flag or the hash
                // starts a comment and ends the argument.
                format!("rootpw {hash} '--iscrypted'#comment\n"),
                format!("user --name=sample --password {hash} \"--iscrypted\"#comment\n"),
                format!("rootpw --iscrypted {hash}#comment\n"),
                format!("user --name=sample --iscrypted --password '{hash}'#comment\n"),
            ] {
                cases.push(("/root/anaconda-ks.cfg", line, hash));
            }
        }
        for (path, content, hash) in &cases {
            assert_hash_redacted(path, content, hash);
        }
    }

    /// kickstart drops a line's comment before it reads the options, so a
    /// password comes before the first unquoted, unescaped `#`. A
    /// hash-like word in the comment (`_loadUserPreferences`, BSDI's form)
    /// does not take the password's place: the password is gone and the
    /// comment is kept byte for byte. A quoted `#` in an earlier argument
    /// starts no comment.
    #[test]
    fn kickstart_comment_does_not_displace_the_password() {
        let mut cases: Vec<(&str, String, &str)> = Vec::new();
        for hash in [DES, BIGCRYPT, BSDI] {
            for line in [
                format!("rootpw --iscrypted {hash} # _loadUserPreferences#note\n"),
                format!("rootpw {hash} --iscrypted # _loadUserPreferences#note\n"),
                format!(
                    "user --name=sample --iscrypted --password={hash} # _loadUserPreferences#note\n"
                ),
                // A quoted `#` in an earlier argument.
                format!(
                    "user --name=sample --gecos=\"Ops #2\" --iscrypted --password {hash} # _loadUserPreferences#note\n"
                ),
                format!("user --name=sample --gecos='a#b' --iscrypted --password={hash}\n"),
            ] {
                cases.push(("/root/anaconda-ks.cfg", line, hash));
            }
        }
        for (path, content, hash) in &cases {
            assert_hash_redacted(path, content, hash);
        }
        // A hash-like word in the comment is no password either.
        for content in [
            "rootpw --iscrypted --lock # _loadUserPreferences#note\n",
            "user --name=sample --iscrypted # --password _loadUserPreferences#note\n",
        ] {
            assert_kept("/root/anaconda-ks.cfg", content);
        }
    }

    /// An identifier that starts with `_` is not a BSDI hash outside a
    /// credential context, though a 20-character one whose last character
    /// ends a DES block spells one (`_loadUserPreferences`, a mangled C++
    /// name): carried code stays byte for byte as written. One with an `_`
    /// inside has a character no hash has, and a hash-like run inside a
    /// longer value, quoted or bare, is no whole value, even after a key
    /// named for a password hash.
    #[test]
    fn underscore_identifiers_are_not_bsdi_hashes() {
        for content in [
            "function _loadUserPreferences() {\n",
            "_ZNSt6vectorIiSaIiEE\n",
            "callback = _loadUserPreferences\n",
            "symbols: [_ZNSt6vectorIiSaIiEE, _loadUserPreferences]\n",
            // 20-character identifiers a C header or Python module holds.
            "__init_subclass_hook\n",
            "#define _GNU_SOURCE_FEATURES 1\n",
            "folder = _DefaultSourceFolder\n",
            // A hash-like run inside a longer word or path.
            "x = __J9..abcdwjMvxhwJUuk\n",
            "x = name_J9..abcdwjMvxhwJUuk\n",
            "password_hash: _J9..abcdwjMvxhwJUukA\n",
            "password_hash: _J9..abcdwjMvxhwJUuk_x\n",
            "password_hash_rounds = 5000\n",
            "password_hash_file = \"/etc/pwhashes-current\"\n",
            "password_hash_file = /etc/pwhashes-current\n",
            "password_hash = _loadUserPreferences()\n",
            "password_hash = _loadUserPreferences();\n",
            "{password_hash_file: /etc/pwhashes-current, mode: 0600}\n",
            "password_hash: \"_J9..abcdwjMvxhwJUuk rotated\"\n",
        ] {
            assert_kept("/etc/app.conf", content);
        }
    }

    /// An account line is read under every name its format allows: an
    /// account file's under shadow-utils' rules, a leading `.` and a
    /// machine account's `$` included; an htpasswd file's under Apache's,
    /// anything but `:` and whitespace, with the whitespace Apache trims
    /// around the line. Only the hash is replaced.
    #[test]
    fn every_account_name_its_format_allows_is_read() {
        let mut cases: Vec<(&str, String, &str)> = Vec::new();
        for hash in [DES, BIGCRYPT, BSDI] {
            for name in [".svc", "svc-deploy.2", "_apt", "host1$"] {
                cases.push((
                    "/etc/passwd",
                    format!("{name}:{hash}:1000:1000::/srv:/bin/sh\n"),
                    hash,
                ));
                for marker in LOCK_MARKER_RUNS {
                    cases.push((
                        "/etc/shadow-",
                        format!("{name}:{marker}{hash}:19000:0:99999:7:::\n"),
                        hash,
                    ));
                }
            }
            for name in ["web+ops", "ops@example.org", ".svc", "web(1)", "ops/deploy"] {
                cases.push(("/etc/httpd/.htpasswd", format!("{name}:{hash}\n"), hash));
            }
            for line in [
                format!("web:{hash} \t\r\n"),
                format!("  web:{hash}\n"),
                format!("\tweb:{hash}\t\n"),
            ] {
                cases.push(("/etc/httpd/.htpasswd", line, hash));
            }
        }
        for (path, content, hash) in &cases {
            assert_hash_redacted(path, content, hash);
        }
    }

    /// A machine account's name keeps its `$`, and shadow-utils allows an
    /// all-digit name before one, so `123$` is an account; gshadow's
    /// administrator list may name machine accounts, so a `//`-salted
    /// hash before `host$` is a hash, not a URL. Only the hash is
    /// replaced, and any lock-marker run is kept.
    #[test]
    fn machine_account_rows_lose_their_hash() {
        let mut cases: Vec<(&str, String, &str)> = Vec::new();
        for marker in LOCK_MARKER_RUNS {
            for hash in [DES, BIGCRYPT, BSDI] {
                cases.push((
                    "/etc/passwd.bak",
                    format!("123$:{marker}{hash}:1500:1500::/srv:/bin/sh\n"),
                    hash,
                ));
            }
            cases.push((
                "/etc/gshadow",
                format!("team:{marker}{DES_SLASH_SALT}:host$:\n"),
                DES_SLASH_SALT,
            ));
            cases.push((
                "/etc/gshadow",
                format!("team:{marker}{DES_SLASH_SALT}:host$,ops$:alice\n"),
                DES_SLASH_SALT,
            ));
        }
        for (path, content, hash) in &cases {
            assert_hash_redacted(path, content, hash);
        }
    }

    /// An htpasswd name is the line up to its first `:`, as Apache reads
    /// it, so it may hold a space; and the space, tab, vertical tab and
    /// form feed Apache trims before it do not hide the line. Only the
    /// hash is replaced.
    #[test]
    fn htpasswd_names_are_read_as_apache_reads_them() {
        let mut cases: Vec<(&str, String, &str)> = Vec::new();
        for hash in [DES, BIGCRYPT, BSDI] {
            for line in [
                format!("web ops:{hash}\n"),
                format!("\x0Bweb:{hash}\n"),
                format!("\x0Cweb:{hash}\n"),
                format!("\x0B\x0C web ops:{hash}\x0B\x0C\r\n"),
            ] {
                cases.push(("/etc/httpd/.htpasswd", line, hash));
            }
        }
        for (path, content, hash) in &cases {
            assert_hash_redacted(path, content, hash);
        }
    }

    /// A URL at the start of a line is no account line, though its scheme
    /// reads as a name and `//host` can spell a DES hash: a field starting
    /// `//` is a hash only when the line goes on as an account row, a
    /// third field of digits or names and a fourth after it. A hash whose
    /// salt is `//` is still found in an account row.
    #[test]
    fn urls_are_kept_and_slash_salted_hashes_are_not() {
        for content in [
            "https://example.org:8443/\n",
            "https://example.org:8443\n",
            "http://example.org:80/a:b:c\n",
            "ldap://directory12:389/\n",
        ] {
            assert_kept("/etc/app.conf", content);
        }
        let hash = DES_SLASH_SALT;
        for (path, content) in [
            ("/etc/shadow-", format!("alice:{hash}:19000:0:99999:7:::\n")),
            (
                "/etc/shadow-",
                format!("alice:!{hash}:19000:0:99999:7:::\n"),
            ),
            (
                "/etc/passwd",
                format!("root:{hash}:0:0:root:/root:/bin/bash\n"),
            ),
            ("/etc/gshadow", format!("wheel:{hash}::alice\n")),
            ("/etc/httpd/.htpasswd", format!("web:{hash}\n")),
        ] {
            assert_hash_redacted(path, &content, hash);
        }
    }

    /// Text an unprefixed hash could be mistaken for is left as written
    /// and reported nowhere: no free-floating 13-character matcher, and
    /// the account-field patterns hold only a field of exactly a hash's
    /// length and alphabet.
    #[test]
    fn hash_like_text_outside_a_password_field_is_kept() {
        let cases = [
            // A DES-valid word, but not in a password field.
            ("/etc/app.conf", "build_id = Kq3mNpLxRtVwA\n"),
            ("/etc/app.conf", "Kq3mNpLxRtVwA\n"),
            ("/etc/app.conf", "checksum = aGVsbG8gd29ybGQhIQ==\n"),
            // A 13-letter word: its last letter cannot end a DES block.
            ("/etc/app/roles", "role:administrator:rw\n"),
            ("/etc/app/roles", "svc:Kq3mNpLxRtVwB:rw\n"),
            // Two fields, outside a password file.
            ("/etc/app/map", "key:Kq3mNpLxRtVwA\n"),
            // Colon-separated files of other layouts.
            (
                "/etc/selinux/targeted/contexts/x",
                "system_u:object_r:etc_t:s0\n",
            ),
            ("/etc/subuid", "alice:100000:65536\n"),
            ("/etc/passwd", "alice:x:1000:1000::/home/alice:/bin/bash\n"),
            ("/etc/group", "wheel:x:10:alice,bob\n"),
            ("/etc/inittab", "id:3:initdefault:\n"),
            ("/etc/gshadow", "wheel:!::alice\n"),
            (
                "/etc/shadow-",
                "bob:!!:19000:0:99999:7:::\nnobody:*:19000::::::\n",
            ),
            // Lock-marker runs with nothing behind them.
            (
                "/etc/shadow-",
                "bob:!!!:19000:0:99999:7:::\ncarol:!*:19000::::::\ndave:*LK*:19000::::::\n",
            ),
            ("/etc/nginx/.htpasswd", "# web:Kq3mNpLxRtVwA\n"),
        ];
        for (path, content) in cases {
            assert_kept(path, content);
        }
    }

    /// The users section's raw account rows: the account database the
    /// collector stores of each kind and its password field's position.
    type AccountRows = fn(&mut UserGroupSection) -> &mut Vec<String>;

    /// Each kind of account row the users section stores, with the fields
    /// after its password field.
    const ACCOUNT_ROW_KINDS: [(&str, AccountRows, &str); 4] = [
        ("shadow", |u| &mut u.shadow_entries, ":19000:0:99999:7:::"),
        (
            "passwd",
            |u| &mut u.passwd_entries,
            ":1500:1500:Demo:/home/demo:/bin/sh",
        ),
        ("group", |u| &mut u.group_entries, ":1500:alice,bob"),
        ("gshadow", |u| &mut u.gshadow_entries, ":alice:alice,bob"),
    ];

    /// Every account row the users section stores, `/etc/shadow`'s,
    /// `/etc/passwd`'s, `/etc/group`'s and `/etc/gshadow`'s, loses every
    /// hash format from its password field, behind any lock-marker run,
    /// and keeps the run and every other field, so a locked account still
    /// reads as locked. Rows with no hash are untouched.
    #[test]
    fn account_rows_lose_every_hash_format_and_keep_lock_marker_runs() {
        let hashes: Vec<&str> = [DES, BIGCRYPT, BSDI, DES_SLASH_SALT]
            .into_iter()
            .chain(
                PREFIXED_HASHES
                    .iter()
                    .copied()
                    .filter(|h| !h.starts_with('!')),
            )
            .collect();
        for (kind, rows, tail) in ACCOUNT_ROW_KINDS {
            let mut hashed: Vec<(String, &str, &str)> = Vec::new();
            for (i, hash) in hashes.iter().enumerate() {
                for (m, marker) in LOCK_MARKER_RUNS.iter().enumerate() {
                    hashed.push((format!("u{i}m{m}"), marker, hash));
                }
            }
            let kept: Vec<String> = ["x", "!", "!!", "!!!", "!*", "*", "*LK*"]
                .iter()
                .enumerate()
                .map(|(i, field)| format!("k{i}:{field}{tail}"))
                .collect();
            let mut section = UserGroupSection::default();
            let stored = rows(&mut section);
            stored.extend(
                hashed
                    .iter()
                    .map(|(name, marker, hash)| format!("{name}:{marker}{hash}{tail}")),
            );
            stored.extend(kept.iter().cloned());
            let mut snapshot = InspectionSnapshot::new();
            snapshot.users_groups = Some(section);
            redact(&mut snapshot, &RedactOptions::default());
            let serialized = serde_json::to_string(&snapshot).expect("the snapshot serializes");
            let entries = rows(snapshot.users_groups.as_mut().unwrap()).clone();
            for ((name, marker, hash), entry) in hashed.iter().zip(&entries) {
                assert!(
                    entry.starts_with(&format!("{name}:{marker}REDACTED_SHADOWHASH_"))
                        && entry.ends_with(tail),
                    "{kind} {name}: {marker}{hash} was not replaced alone: {entry}"
                );
            }
            for hash in &hashes {
                let json_hash = serde_json::to_string(hash).unwrap();
                assert!(
                    !serialized.contains(json_hash.trim_matches('"')),
                    "{kind}: {hash} survived in the snapshot"
                );
            }
            assert_eq!(&entries[hashed.len()..], kept.as_slice(), "{kind}");
            assert!(
                snapshot.redactions.len() >= hashed.len(),
                "{kind}: reported {} of {} hashes",
                snapshot.redactions.len(),
                hashed.len()
            );
        }
    }

    /// An operator who kept password hashes keeps them in every account
    /// row, as in the shadow entries.
    #[test]
    fn preserved_credentials_keep_the_hash_in_every_account_row() {
        for (kind, rows, tail) in ACCOUNT_ROW_KINDS {
            let row = format!("demo:{DES}{tail}");
            let mut section = UserGroupSection::default();
            rows(&mut section).push(row.clone());
            let mut snapshot = InspectionSnapshot::new();
            snapshot.preserved_credentials = true;
            snapshot.users_groups = Some(section);
            redact(&mut snapshot, &RedactOptions::default());
            assert_eq!(
                rows(snapshot.users_groups.as_mut().unwrap()),
                &vec![row],
                "{kind}"
            );
            let kinds: Vec<_> = snapshot.redactions.iter().map(|f| f.kind.clone()).collect();
            assert_eq!(kinds, [RedactionKind::Kept], "{kind}: nothing was replaced");
        }
    }

    /// A shadow row's user name is no credential key: a user named `token`
    /// has no finding, which said that something in the row was replaced.
    #[test]
    fn a_user_named_for_a_credential_has_no_finding() {
        for name in ["token", "secret", "db_password"] {
            let mut snapshot = InspectionSnapshot::new();
            snapshot.users_groups = Some(UserGroupSection {
                shadow_entries: vec![format!("{name}:!!:19000:0:99999:7:::")],
                ..Default::default()
            });
            redact(&mut snapshot, &RedactOptions::default());
            assert_eq!(snapshot.redactions, [], "{name}");
        }
    }
}
