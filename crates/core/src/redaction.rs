use std::borrow::Cow;
use std::ops::Range;

/// A directory where systemd looks up a service's credentials by name
/// (systemd.exec(5), `LoadCredential=` and `LoadCredentialEncrypted=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialStore {
    /// `/etc/credstore/`: each file is a credential as it is.
    Plain,
    /// `/etc/credstore.encrypted/`: each file is one that `systemd-creds`
    /// encrypted.
    Encrypted,
}

impl CredentialStore {
    /// The store the file at `path` is under, and the file's name in it. A
    /// name with a `/` is one systemd does not look up. Some sections of the
    /// snapshot keep a path without its leading `/`.
    pub fn holding(path: &str) -> Option<(Self, &str)> {
        let path = path.trim_start_matches('/');
        [Self::Plain, Self::Encrypted]
            .into_iter()
            .find_map(|store| Some((store, path.strip_prefix(store.dir())?)))
    }

    /// The directory, without its leading `/`.
    const fn dir(self) -> &'static str {
        match self {
            Self::Plain => "etc/credstore/",
            Self::Encrypted => "etc/credstore.encrypted/",
        }
    }

    /// How a deployed machine gets a credential the image does not have.
    pub const fn supply(self) -> &'static str {
        match self {
            Self::Plain => "supply it on each deployed machine at deploy time",
            Self::Encrypted => {
                "encrypt it again on each deployed machine, because an encrypted credential \
                 opens only on the machine that made it"
            }
        }
    }
}

/// How a key and its value are written on a single line.
///
/// Every hand-rolled scrubber in this codebase shared one defect: it
/// found the right *line* and then took the wrong *span*, because it
/// searched for the separator from the start of the line rather than
/// from the end of the key it had already matched. There were eight
/// instances across six functions. [`value_span_after_key`] is the one
/// place that decision is now made, and these are the four syntaxes its
/// callers actually parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueSyntax {
    /// `"key": "value"` — a JSON object member. A colon, then a
    /// double-quoted run. The span excludes the quotes.
    JsonMember,
    /// `source "value"` or `source 'value'` — a quoted argument after
    /// whitespace, in either quote style. The span excludes the quotes,
    /// and the closing quote must match the opening one.
    QuotedArgument,
    /// `--index-url VALUE` or `--index-url=VALUE` — an option argument
    /// separated by whitespace or `=`, running to the next whitespace.
    OptionArgument,
    /// `KEY=value` or `KEY: value` — an assignment whose value runs to
    /// the end of the line.
    Assignment,
}

/// Byte offset of the first non-whitespace character of `s`.
fn leading_whitespace(s: &str) -> usize {
    s.len() - s.trim_start().len()
}

/// The span inside a quoted run that begins at the first non-whitespace
/// character at or after `from`. The closing quote must match the
/// opening one, so an apostrophe inside a double-quoted value, or a
/// quoted comment later on the line, cannot end the run. A backslash
/// escapes the character after it, as JSON and Ruby strings read one, so
/// `"https://u:a\"b@host"` runs past its `\"`: ending there left the
/// credential after it unexamined.
fn quoted_run(line: &str, from: usize, quotes: &[char]) -> Option<Range<usize>> {
    let rest = line.get(from..)?;
    let open = from + leading_whitespace(rest);
    let quote = line.get(open..)?.chars().next()?;
    if !quotes.contains(&quote) {
        return None;
    }
    let inner = open + quote.len_utf8();
    let mut chars = line.get(inner..)?.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == quote {
            return Some(inner..inner + i);
        }
    }
    None
}

/// Locate the value belonging to the key that ends at `key_end`.
///
/// `key_end` is the byte offset just past the key the caller already
/// matched. The caller knows which key it routed this line for, and
/// this function must not re-guess it: searching forward from the key
/// is the entire point. A bare `line.find(':')` locates the key-value
/// separator only when the matched key happens to be the first one on
/// the line, which is how a compact `"publishConfig": { "registry":
/// "https://user:pass@host" }` kept its credential.
///
/// Returns the byte range of the value within `line`, excluding quotes.
///
/// # A `None` is not "nothing to scrub"
///
/// `None` means the value could not be located. The caller routed this
/// line here *because it matched a key*, so `None` says the line is
/// written in a form this function does not understand and its value
/// has gone unexamined. Callers must surface that rather than return
/// the line unchanged and say nothing — that silence is what let four
/// separate misses ship under a `FullyRedacted` label.
pub fn value_span_after_key(
    line: &str,
    key_end: usize,
    syntax: ValueSyntax,
) -> Option<Range<usize>> {
    if key_end > line.len() || !line.is_char_boundary(key_end) {
        return None;
    }
    let rest = &line[key_end..];

    match syntax {
        ValueSyntax::JsonMember => {
            let colon = rest.find(':')?;
            // Only whitespace may sit between the key and its colon. If
            // anything else does, the colon belongs to a different
            // member and following it would be the original defect.
            if !rest[..colon].trim().is_empty() {
                return None;
            }
            quoted_run(line, key_end + colon + 1, &['"'])
        }
        ValueSyntax::QuotedArgument => quoted_run(line, key_end, &['"', '\'']),
        ValueSyntax::OptionArgument => {
            // The character right after the key has to be the
            // separator, so a prefix match against a longer option does
            // not silently take that option's argument.
            let sep = rest.chars().next()?;
            if sep != '=' && !sep.is_whitespace() {
                return None;
            }
            let after = key_end + sep.len_utf8();
            let start = after + leading_whitespace(&line[after..]);
            if start >= line.len() {
                return None;
            }
            let end = line[start..]
                .find(char::is_whitespace)
                .map_or(line.len(), |p| start + p);
            Some(start..end)
        }
        ValueSyntax::Assignment => {
            let sep = rest.chars().next()?;
            if sep != '=' && sep != ':' {
                return None;
            }
            let after = key_end + sep.len_utf8();
            let start = after + leading_whitespace(&line[after..]);
            Some(start..line.len())
        }
    }
}

/// A line a scrubber was asked to handle and could not.
///
/// The scrubbers are rewriters, not detectors: when one could not
/// locate the value it was routed to rewrite, it returned the line
/// unchanged and emitted nothing, so the snapshot stayed
/// `FullyRedacted` over a live credential with no finding anywhere to
/// contradict it. This is that silence made reportable.
///
/// It deliberately carries no line text. These travel into
/// `snapshot.redactions`, which is serialized into the export, and the
/// whole premise is that the line may hold a credential nothing
/// managed to strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnscrubbedLine {
    /// 1-based line number within the scrubbed content.
    pub line: u32,
    /// The key or directive that routed this line to a scrubber.
    pub key: String,
}

/// Scrubbed content, plus the lines the scrubber could not handle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrubOutcome {
    pub content: String,
    pub unscrubbed: Vec<UnscrubbedLine>,
    /// Where in `content` the scrubber wrote a URL user information
    /// placeholder, in order: what it replaced, as opposed to text that
    /// merely reads like its placeholder.
    pub written: Vec<Range<usize>>,
}

impl ScrubOutcome {
    /// Content only, for the callers that have no way to report.
    pub fn into_content(self) -> String {
        self.content
    }
}

/// File name globs the containers inspector reads as compose files, and
/// the name rule redaction applies compose scrubbing by. Each pattern
/// holds at most one `*`.
pub const COMPOSE_FILE_PATTERNS: &[&str] = &[
    "docker-compose*.yml",
    "docker-compose*.yaml",
    "compose*.yml",
    "compose*.yaml",
];

/// Whether a file named `name` is a compose file by
/// [`COMPOSE_FILE_PATTERNS`].
pub fn is_compose_file_name(name: &str) -> bool {
    COMPOSE_FILE_PATTERNS
        .iter()
        .any(|pattern| match pattern.split_once('*') {
            Some((prefix, suffix)) => {
                name.len() >= prefix.len() + suffix.len()
                    && name.starts_with(prefix)
                    && name.ends_with(suffix)
            }
            None => *pattern == name,
        })
}

/// The length of the `${NAME}`, `${NAME:-}` or `${NAME:?message}` that opens
/// `text`: a variable that holds no value of its own. With any other
/// operator the braces can hold a password, as in `${NAME:-hunter2}`.
pub fn variable_len(text: &str) -> Option<usize> {
    let name = text.strip_prefix("${")?;
    let after = name.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    if after.len() == name.len() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let close = if after.starts_with(":?") {
        after.find(['}', '\r', '\n'])?
    } else if after.starts_with(":-") {
        2
    } else {
        0
    };
    let end = text.len() - after.len() + close;
    text[end..].starts_with('}').then_some(end + 1)
}

/// Whether a compose value is one variable ([`variable_len`]), which
/// compose fills in, and nothing else but double quotes around it and a
/// comment after it.
fn is_compose_variable(value: &str) -> bool {
    let quote = if value.starts_with('"') { "\"" } else { "" };
    let text = &value[quote.len()..];
    variable_len(text)
        .and_then(|len| text[len..].strip_prefix(quote))
        .is_some_and(|after| {
            let comment = after.trim_start();
            comment.is_empty() || (comment.len() < after.len() && comment.starts_with('#'))
        })
}

/// Whether `text`, what follows a YAML key's `:`, opens with the header of a
/// block scalar (`|`, `>-`, `|2+ # a note`) and nothing else on its line: the
/// value is on the lines after it.
pub fn is_block_scalar_header(text: &str) -> bool {
    const INDICATORS_MAX: usize = 2;
    let Some(rest) = text.strip_prefix(['|', '>']) else {
        return false;
    };
    let after = rest.trim_start_matches(|c: char| matches!(c, '+' | '-' | '1'..='9'));
    let end = after.trim_start_matches([' ', '\t']);
    rest.len() - after.len() <= INDICATORS_MAX
        && (end.is_empty()
            || end.starts_with(['\r', '\n'])
            || (end.len() < after.len() && end.starts_with('#')))
}

/// The end of an upper-case variable name whose value is a login, as in
/// `QUEUE_AUTH=user:password`, unless it is a setting ([`is_auth_setting`]).
pub const AUTH_SUFFIX: &str = "_AUTH";

/// A switch under a name that ends in [`AUTH_SUFFIX`].
const AUTH_SWITCHES: &[&str] = &["true", "false", "yes", "no", "on", "off", "0", "1"];

/// The name of a way to authenticate, which is no credential by itself.
pub const AUTH_METHODS: &[&str] = &[
    "basic", "digest", "plain", "login", "cram-md5", "ntlm", "gssapi", "kerberos", "ldap", "pam",
    "oauth2", "none",
];

/// Whether `text`, all of the value of a name that ends in [`AUTH_SUFFIX`],
/// is a setting and no credential: a switch or one of [`AUTH_METHODS`], in
/// any case.
pub fn names_auth_setting(text: &str) -> bool {
    let mut settings = AUTH_SWITCHES.iter().chain(AUTH_METHODS);
    settings.any(|setting| setting.eq_ignore_ascii_case(text))
}

/// Whether `value`, as a line gives it after a name that ends in
/// [`AUTH_SUFFIX`], is a setting (`SMTP_AUTH=login`): all of it is one
/// ([`names_auth_setting`]) but the quotes around it, what closes a string
/// or a list after it, and a comment after that. A `#` or a bracket inside
/// its quotes, or inside those of the whole assignment, is part of it.
pub fn is_auth_setting(value: &str) -> bool {
    let closes_a_list = |c: char| matches!(c, ',' | ';' | ')' | ']' | '}');
    let quotes = |c: char| matches!(c, '\\' | '"' | '\'');
    let escapes = value.len() - value.trim_start_matches('\\').len();
    let is_quoted = value[escapes..].starts_with(['"', '\'']);
    let (text, after) = if is_quoted {
        let quote = &value[..=escapes];
        let Some(parts) = value[quote.len()..].split_once(quote) else {
            return false;
        };
        parts
    } else {
        let end = value.find(|c| matches!(c, ' ' | '\t') || closes_a_list(c) || quotes(c));
        value.split_at(end.unwrap_or(value.len()))
    };
    let after = if is_quoted || after.starts_with(quotes) {
        after.trim_start_matches(|c| closes_a_list(c) || quotes(c))
    } else {
        after.trim_start_matches(closes_a_list)
    };
    let comment = after.trim_start_matches([' ', '\t']);
    names_auth_setting(text)
        && (after.is_empty() || (comment.len() < after.len() && comment.starts_with('#')))
}

/// Scrubs secret-like values from compose YAML content.
///
/// Targets two categories of secrets:
/// 1. **Named secrets in env-var assignments:** Lines with `=` or `: ` where
///    the key matches secret patterns (PASSWORD, TOKEN, etc.).
/// 2. **URL-embedded credentials:** Values containing `://user:pass@host`
///    DSN patterns (DATABASE_URL, REDIS_URL, etc.).
///
/// A value that is only a variable holds no secret and stays, as does a
/// setting under a name that ends in [`AUTH_SUFFIX`]. So does the header of a
/// block scalar ([`is_block_scalar_header`]): this pass reads one line at a
/// time, and the pipeline's patterns replace the block.
///
/// Preserves compose YAML structure: top-level `secrets:` blocks and
/// `file:` references are NOT redacted (they are compose structure, not
/// env var values).
///
/// Lives in inspectah-core so both inspectah-collect and
/// inspectah-refine can use it without cross-crate dependency issues.
pub fn scrub_compose_secrets(content: &str) -> String {
    const SECRET_PATTERNS: &[&str] = &[
        "PASSWORD",
        "PASSWD",
        "SECRET",
        "TOKEN",
        "API_KEY",
        "PRIVATE_KEY",
        "AUTH",
        "CREDENTIAL",
    ];

    /// The byte length of the assignment key at the start of `body`.
    ///
    /// The key is the leading run of identifier characters, and the
    /// character right after it must be the separator. Locating the key
    /// first is what fixes the old split: `kv_split` used to take
    /// `trimmed.find('=')`, so a colon-style line whose *value* carried
    /// an `=` — `DATABASE_URL: postgres://u:p@h/db?sslmode=require` is
    /// the measured case — split inside the query string, produced a
    /// "key" that was the whole credentialed URL, and emitted the line
    /// untouched.
    fn assignment_key_len(body: &str) -> Option<usize> {
        let len = body
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'.' || *b == b'-')
            .count();
        if len == 0 || len == body.len() {
            return None;
        }
        let sep = body.as_bytes()[len];
        let key = &body[..len];
        match sep {
            // `KEY=value` is unambiguously an assignment in compose.
            b'=' => {}
            b':' => {
                // A colon is also YAML structure. Only an UPPER_SNAKE
                // key is an env var; `file:` under a `secrets:` block,
                // or `command:`, is not, and redacting those would
                // rewrite the compose file's own structure.
                if !key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    || !key.bytes().any(|b| b.is_ascii_uppercase())
                {
                    return None;
                }
                // A bare `KEY:` with no value is a nested block header.
                if body[len + 1..].trim().is_empty() {
                    return None;
                }
            }
            _ => return None,
        }
        Some(len)
    }

    /// Where the userinfo after a URL's `://` ends: at the last `@` of
    /// its authority, which ends at the first `/`, `?`, `#` or
    /// whitespace, so a password holding an `@` (`:p@s3cret@db`) is
    /// userinfo whole; stopping at the first `@` shipped its tail. When
    /// the authority holds no `@`, at the first `@` after it, as this
    /// scrubber always read it, so a password with a space or a raw `/`
    /// in it is still userinfo.
    fn userinfo_end(after_scheme: &str) -> Option<usize> {
        let authority = after_scheme
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .unwrap_or(after_scheme.len());
        after_scheme[..authority]
            .rfind('@')
            .or_else(|| after_scheme.find('@'))
    }

    /// Check if a value contains a URL with embedded credentials
    /// (e.g., `postgres://user:pass@host/db`).
    fn has_url_credentials(value: &str) -> bool {
        // Look for scheme://...:...@ pattern
        if let Some(sep) = find_scheme_separator(value, 0) {
            let after_scheme = &value[sep.end..];
            // Must have user:pass@host pattern
            if let Some(at_pos) = userinfo_end(after_scheme) {
                let userinfo = &after_scheme[..at_pos];
                return userinfo.contains(':');
            }
        }
        false
    }

    /// Scrub URL-embedded credentials: replace `user:pass` with
    /// `<REDACTED>:<REDACTED>` in `scheme://user:pass@host` patterns.
    fn scrub_url_credentials(value: &str) -> String {
        if let Some(sep) = find_scheme_separator(value, 0) {
            let scheme = &value[..sep.end];
            let after_scheme = &value[sep.end..];
            if let Some(at_pos) = userinfo_end(after_scheme) {
                let after_at = &after_scheme[at_pos..];
                return format!("{scheme}<REDACTED>:<REDACTED>{after_at}");
            }
        }
        value.to_string()
    }

    let mut result = String::with_capacity(content.len());
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            result.push_str(line);
            result.push('\n');
            continue;
        }

        let indent = &line[..line.len() - line.trim_start().len()];
        let upper = trimmed.to_uppercase();
        let matches_pattern = SECRET_PATTERNS.iter().any(|pat| upper.contains(pat));

        // A list-style entry (`- KEY=value`) carries its dash before the
        // key; everything after it is the assignment.
        let dash = if trimmed.starts_with("- ") { 2 } else { 0 };
        let body = &trimmed[dash..];

        // Locate the key, then the value that belongs to *that* key.
        let span = assignment_key_len(body)
            .and_then(|key_len| value_span_after_key(body, key_len, ValueSyntax::Assignment));

        // Not an assignment: ordinary YAML structure. `assignment_key_len`
        // verifies the separator itself, so once it answers there is no
        // "routed here but could not locate the value" state left for
        // this scrubber to be silent about.
        let Some(span) = span else {
            result.push_str(line);
            result.push('\n');
            continue;
        };

        let value = &body[span.clone()];
        let key_with_sep = &body[..span.start];
        let is_setting = key_with_sep
            .trim_end()
            .trim_end_matches(['=', ':'])
            .ends_with(AUTH_SUFFIX)
            && is_auth_setting(value);

        let is_header = key_with_sep.trim_end().ends_with(':') && is_block_scalar_header(value);

        // A secret-like key name redacts the whole value. Any key at all
        // redacts credentials embedded in a URL, which is how a
        // `DATABASE_URL` with no secret-like word in its name is caught.
        let replacement = if has_url_credentials(value) {
            Some(scrub_url_credentials(value))
        } else if matches_pattern && !is_setting && !is_header && !is_compose_variable(value) {
            Some("<REDACTED>".to_string())
        } else {
            None
        };

        match replacement {
            Some(new_value) => {
                result.push_str(indent);
                result.push_str(&trimmed[..dash]);
                result.push_str(key_with_sep);
                result.push_str(&new_value);
                result.push('\n');
            }
            None => {
                result.push_str(line);
                result.push('\n');
            }
        }
    }
    // Remove trailing newline added by the loop if original didn't have one.
    if !content.ends_with('\n') && result.ends_with('\n') {
        result.pop();
    }
    result
}

/// Every spelling of a URL's scheme separator: `://`, and JSON's escaped
/// `:\/\/`, where either slash may carry the backslash on its own.
/// `{"url":"https:\/\/abc123@host/r"}` is valid JSON for
/// `https://abc123@host/r`, and every scrubber that looked for a literal
/// `://` shipped its credential: the pipeline's URL matchers kept it in the
/// file, and core's reference scrubber kept it in a diagnostic, which the
/// snapshot and the audit report copy without another redaction pass.
///
/// The one definition: core's scrubbers find a separator with
/// [`find_scheme_separator`], and the pipeline builds its regex fragment
/// from this list. Only the credential is masked; the escapes stay as
/// written. Decoding the string instead is format-aware redaction, which
/// stays design only (Mark Russell, 2026-11-21). No spelling is a prefix of
/// another, so the order does not matter.
pub const SCHEME_SEPARATORS: [&str; 4] = ["://", r":\/\/", r":/\/", r":\//"];

/// Where the first scheme separator ([`SCHEME_SEPARATORS`]) at or after
/// byte `from` of `text` is, as a byte range, or `None` when there is
/// none.
pub fn find_scheme_separator(text: &str, from: usize) -> Option<Range<usize>> {
    let rest = text.get(from..)?;
    rest.match_indices(':').find_map(|(i, _)| {
        let at = from + i;
        SCHEME_SEPARATORS
            .iter()
            .find(|sep| text[at..].starts_with(*sep))
            .map(|sep| at..at + sep.len())
    })
}

/// What replaces the userinfo of a URL whose credential is scrubbed:
/// `https://REDACTED@host/`, the place an operator supplies the
/// credential at build time.
pub const URL_USERINFO_PLACEHOLDER: &str = "REDACTED";

/// The characters that end a URL's authority (RFC 3986 § 3.2). None of
/// them may appear in userinfo, so the userinfo of a URL is everything
/// from `://` to the last `@` before the first of them.
const AUTHORITY_END: [char; 3] = ['/', '?', '#'];

/// `text` with the userinfo of every URL in it replaced by
/// [`URL_USERINFO_PLACEHOLDER`]: `https://user:pass@host/` and
/// `https://token@host/` both become `https://REDACTED@host/`. Borrowed
/// when no URL carries userinfo.
///
/// A URL begins at each `scheme://` on a line, the separator spelled any
/// way [`SCHEME_SEPARATORS`] lists, so the JSON-escaped `https:\/\/` is one
/// too, and its authority runs to the first `/`, `?` or `#` after it or to
/// the end of the line. Nothing
/// else ends it: RFC 3986 allows commas, semicolons, `=`, `!`, `$`, `&`,
/// quotes and parentheses in userinfo, so `https://build:orchid,92@host/`
/// is one URL whose userinfo is `build:orchid,92`. That one rule serves
/// every `.repo` option: `mirrorlist=` and `metalink=` hold one URL, and
/// in a `baseurl=` or `gpgkey=` list each `scheme://` starts the next one,
/// whether a comma or whitespace separates them, so splitting a value on
/// commas first, which cut a password at its comma and left the rest in
/// place, is never needed. Whitespace inside an authority is not RFC
/// 3986, and is kept inside it, so a password with a space in it is
/// replaced whole too, at the cost of a list entry whose host is followed
/// by whitespace and a schemeless `x@y`.
pub fn scrub_url_userinfo(text: &str) -> Cow<'_, str> {
    replace_spans(text, &url_userinfo_spans(text))
}

/// Which bytes end a URL's authority when its userinfo is looked for.
#[derive(Clone, Copy)]
enum AuthorityRule {
    /// RFC 3986: `/`, `?`, `#` or a line break.
    Rfc3986,
    /// A `.repo` option value ([`repo_credential_spans`]): `/` or `?`, or
    /// the end of the value, whose continuation lines it reads through.
    RepoValue,
}

/// Where each URL's userinfo is in `text`, in order: the one rule of
/// [`scrub_url_userinfo`].
fn url_userinfo_spans(text: &str) -> Vec<Range<usize>> {
    userinfo_spans(text, AuthorityRule::Rfc3986)
}

/// Where a credential may sit in the URLs of `.repo` content: for each
/// `scheme://`, everything from there to the last `@` before the first
/// `/` or `?` of the option value holding it, which runs on through its
/// continuation lines (an indented line that is not a `[section]`
/// header), as dnf's ini reader reads a value.
///
/// Wider than [`scrub_url_userinfo`]'s rule on purpose: dnf splits a
/// `gpgkey=` or `baseurl=` value at a comma or whitespace, the scan cuts a
/// trailing `#` or `;` comment, and a continuation line starts another
/// list entry, so a password holding any of those
/// (`file://keys:orchid92;tail@host/KEY`) reaches the parser as pieces,
/// one of which holds no `@` to recognize it by. This rule reads the raw
/// value before any of that, so the whole credential is one span. The
/// cost is syntax: `https://host # mail admin@example.com` loses
/// `host # mail admin` to the placeholder.
pub fn repo_credential_spans(content: &str) -> Vec<Range<usize>> {
    userinfo_spans(content, AuthorityRule::RepoValue)
}

/// `content`, a `.repo` file or its Configuration row, with every span of
/// [`repo_credential_spans`] replaced by [`URL_USERINFO_PLACEHOLDER`].
/// Borrowed when there is none.
pub fn scrub_repo_credentials(content: &str) -> Cow<'_, str> {
    replace_spans(content, &repo_credential_spans(content))
}

/// `text` with each of `spans`, in order and apart, replaced by
/// [`URL_USERINFO_PLACEHOLDER`].
fn replace_spans<'a>(text: &'a str, spans: &[Range<usize>]) -> Cow<'a, str> {
    if spans.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for span in spans {
        out.push_str(&text[from..span.start]);
        out.push_str(URL_USERINFO_PLACEHOLDER);
        from = span.end;
    }
    out.push_str(&text[from..]);
    Cow::Owned(out)
}

/// `text`, which starts at byte `offset` of content whose
/// [`repo_credential_spans`] are `spans`, with every byte inside one of
/// them replaced: each run of such bytes becomes one
/// [`URL_USERINFO_PLACEHOLDER`]. What a diagnostic may name of a piece
/// cut from a repo value, whatever cut it.
pub fn without_repo_credentials(text: &str, offset: usize, spans: &[Range<usize>]) -> String {
    let end = offset + text.len();
    let inside: Vec<Range<usize>> = spans
        .iter()
        .filter(|s| s.start < end && s.end > offset)
        .map(|s| s.start.max(offset) - offset..s.end.min(end) - offset)
        .collect();
    replace_spans(text, &inside).into_owned()
}

/// Where a line break at `at` (the `\n`) is followed by a continuation
/// line of a `.repo` value: one that starts with a space or tab and is not
/// a `[section]` header.
fn continues_value(text: &str, at: usize) -> bool {
    let next = &text[at + 1..];
    next.starts_with([' ', '\t']) && !next.trim_start().starts_with('[')
}

/// The userinfo spans of `text` under `rule`.
fn userinfo_spans(text: &str, rule: AuthorityRule) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut pos = 0;
    while let Some(found) = find_scheme_separator(text, pos) {
        let sep = found.start;
        let line_start = text[..sep].rfind('\n').map_or(0, |i| i + 1);
        let scheme_start = text[line_start..sep]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')))
            .map_or(line_start, |i| line_start + i + 1);
        let is_url = text[scheme_start..sep]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic());
        let authority = found.end;
        let end = authority_end(text, authority, rule);
        if is_url && let Some(at) = text[authority..end].rfind('@') {
            spans.push(authority..authority + at);
        }
        pos = authority;
    }
    spans
}

/// Where the authority that starts at `from` ends under `rule`.
fn authority_end(text: &str, from: usize, rule: AuthorityRule) -> usize {
    let mut pos = from;
    loop {
        let rest = &text[pos..];
        let stop = match rule {
            AuthorityRule::Rfc3986 => {
                rest.find(|c: char| AUTHORITY_END.contains(&c) || c == '\n' || c == '\r')
            }
            AuthorityRule::RepoValue => rest.find(['/', '?', '\n']),
        };
        let Some(i) = stop else {
            return text.len();
        };
        let at = pos + i;
        match rule {
            AuthorityRule::RepoValue
                if text[at..].starts_with('\n') && continues_value(text, at) =>
            {
                pos = at + 1;
            }
            AuthorityRule::RepoValue if text[at..].starts_with('\n') => {
                // A `\r` before the line break is not part of the value.
                return if text[..at].ends_with('\r') {
                    at - 1
                } else {
                    at
                };
            }
            _ => return at,
        }
    }
}

/// One repo or key reference, as a diagnostic may name it, with any
/// credential in it replaced ([`scrub_url_userinfo`]). A reference that
/// holds a scheme separator in any spelling of [`SCHEME_SEPARATORS`] is a
/// URL here: dnf reads `gpgkey=https:\/\/user:pass@host/KEY` as a path, the
/// key read fails, and the warning that names it must not carry the
/// password. A `file://` value
/// is also named with `file://` removed, so a reference written
/// `file://keys:pass@host/KEY` reaches a message as `keys:pass@host/KEY`:
/// a relative value whose first component holds an `@` has that
/// component's userinfo replaced the same way. An absolute path is never
/// touched.
///
/// Every warning, notice, degraded reason or error that formats a
/// reference read from a repo file formats this instead, before any
/// other text is built from it: a diagnostic is copied into the snapshot
/// at collection, before redaction, and redaction does not read it.
pub fn scrub_reference_userinfo(reference: &str) -> Cow<'_, str> {
    if find_scheme_separator(reference, 0).is_some() {
        return scrub_url_userinfo(reference);
    }
    if reference.starts_with('/') {
        return Cow::Borrowed(reference);
    }
    let end = reference.find(AUTHORITY_END).unwrap_or(reference.len());
    match reference[..end].rfind('@') {
        Some(at) => Cow::Owned(format!("{URL_USERINFO_PLACEHOLDER}{}", &reference[at..])),
        None => Cow::Borrowed(reference),
    }
}

/// The mask a URL credential pass writes over a URL's user name or
/// password: `https://[REDACTED]@host`.
pub const URL_CREDENTIAL_MASK: &str = "[REDACTED]";

/// The start of the numbered placeholder the pattern pass writes,
/// `REDACTED_<KIND>_<N>` ([`redaction_token`]).
pub const REDACTION_TOKEN_PREFIX: &str = "REDACTED_";

/// The placeholder for the secret numbered `number` of `kind` in one
/// stored text: `REDACTED_<KIND>_<N>`, the kind upper-cased. A kind label
/// is lower-case ASCII letters, digits and `_`, so the token is all
/// `[A-Z0-9_]` and [`redaction_tokens`] finds it. `number` is the
/// counter, or `<N>` where a report shows the token's form only.
pub fn redaction_token(kind: &str, number: impl std::fmt::Display) -> String {
    format!(
        "{REDACTION_TOKEN_PREFIX}{}_{number}",
        kind.to_ascii_uppercase()
    )
}

/// One placeholder token found in text by [`redaction_tokens`], as byte
/// offsets into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionToken {
    /// The whole token, `REDACTED_<KIND>_<N>`.
    pub range: Range<usize>,
    /// Its number, `<N>`, which depends on what else its text holds. The
    /// byte before it is the `_` that ends the kind.
    pub number: Range<usize>,
}

/// Every placeholder token in `bytes`, in order: each match of
/// `REDACTED_[A-Z0-9_]+_[0-9]+`, the token [`redaction_token`] builds.
/// The one recognizer of the format: everything that looks for a token
/// in text reads it from here, so the writer and the readers cannot
/// drift apart. Lower-case kinds, a kind with no number, and the prefix
/// alone are not tokens.
///
/// One forward pass that reads each byte once, so the work stays linear
/// in the text however densely hostile input repeats the prefix. It takes
/// an iterator rather than `&str` so it cannot go back over the text.
///
/// Every byte of a match is in `[A-Z0-9_]`, the prefix's included, so a
/// match lies inside one run of those bytes. In a run, the first prefix
/// is the only one to test: a later prefix's kind and number lie in the
/// first one's run too. The number is the digits after the run's last
/// `_` that is not the kind's first byte and is followed by a digit, as
/// the pattern's greedy kind takes everything before it.
pub fn redaction_tokens<I: IntoIterator<Item = u8>>(bytes: I) -> RedactionTokens<I::IntoIter> {
    RedactionTokens {
        bytes: bytes.into_iter().enumerate(),
        scan: TokenScan::Prefix(0),
    }
}

/// Whether `bytes` hold a placeholder token ([`redaction_tokens`]).
pub fn holds_redaction_token(bytes: impl IntoIterator<Item = u8>) -> bool {
    redaction_tokens(bytes).next().is_some()
}

/// The iterator [`redaction_tokens`] returns.
pub struct RedactionTokens<I> {
    bytes: std::iter::Enumerate<I>,
    scan: TokenScan,
}

/// Where a [`RedactionTokens`] scan stands in the current run.
enum TokenScan {
    /// This many leading bytes of the prefix were just read.
    Prefix(usize),
    /// The run holds a whole prefix, starting at `start`, followed by the
    /// kind so far.
    Kind {
        start: usize,
        /// The kind has at least one byte.
        started: bool,
        /// The last byte read is a `_` after the kind's first byte, so a
        /// digit now starts a number.
        underscore: bool,
        /// The token the run holds so far: its last number's range.
        number: Option<Range<usize>>,
    },
}

impl<I: Iterator<Item = u8>> Iterator for RedactionTokens<I> {
    type Item = RedactionToken;

    fn next(&mut self) -> Option<RedactionToken> {
        let prefix = REDACTION_TOKEN_PREFIX.as_bytes();
        loop {
            let Some((at, b)) = self.bytes.next() else {
                // The text ends the run.
                return match std::mem::replace(&mut self.scan, TokenScan::Prefix(0)) {
                    TokenScan::Kind {
                        start,
                        number: Some(number),
                        ..
                    } => Some(RedactionToken {
                        range: start..number.end,
                        number,
                    }),
                    _ => None,
                };
            };
            let in_run = b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
            let scan = std::mem::replace(&mut self.scan, TokenScan::Prefix(0));
            self.scan = match scan {
                TokenScan::Prefix(read) if b == prefix[read] && read + 1 == prefix.len() => {
                    TokenScan::Kind {
                        start: at + 1 - prefix.len(),
                        started: false,
                        underscore: false,
                        number: None,
                    }
                }
                TokenScan::Prefix(read) if b == prefix[read] => TokenScan::Prefix(read + 1),
                // The prefix's first byte does not recur in it, so after a
                // mismatch the only partial match left is a new first byte.
                TokenScan::Prefix(_) => TokenScan::Prefix(usize::from(b == prefix[0])),
                TokenScan::Kind { start, number, .. } if !in_run => {
                    // A byte outside the run cannot start a prefix.
                    if let Some(number) = number {
                        return Some(RedactionToken {
                            range: start..number.end,
                            number,
                        });
                    }
                    TokenScan::Prefix(0)
                }
                TokenScan::Kind {
                    start,
                    started,
                    underscore,
                    number,
                } => {
                    let number = match number {
                        _ if underscore && b.is_ascii_digit() => Some(at..at + 1),
                        Some(n) if n.end == at && b.is_ascii_digit() => Some(n.start..at + 1),
                        number => number,
                    };
                    TokenScan::Kind {
                        start,
                        started: true,
                        underscore: started && b == b'_',
                        number,
                    }
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What [`redaction_token`] builds, [`redaction_tokens`] finds, whole
    /// and with its number where it is; near misses are not tokens.
    #[test]
    fn redaction_tokens_find_what_redaction_token_builds() {
        for (kind, number) in [("password", 1), ("mount_password", 12), ("githubtoken", 3)] {
            let token = redaction_token(kind, number);
            let text = format!("key = {token}\n");
            let found: Vec<RedactionToken> = redaction_tokens(text.bytes()).collect();
            assert_eq!(found.len(), 1, "{text}");
            assert_eq!(&text[found[0].range.clone()], token, "{text}");
            assert_eq!(&text[found[0].number.clone()], number.to_string(), "{text}");
            assert_eq!(&text[found[0].number.start - 1..][..1], "_", "{text}");
        }
        assert_eq!(redaction_token("password", "<N>"), "REDACTED_PASSWORD_<N>");

        // (case, text, the tokens in it)
        let cases: &[(&str, &str, &[&str])] = &[
            ("prefix alone", "REDACTED_", &[]),
            ("prefix and number, no kind", "REDACTED_1", &[]),
            ("kind with no number", "REDACTED_PASSWORD", &[]),
            ("kind and `_`, no number", "REDACTED_PASSWORD_", &[]),
            ("lower-case kind", "REDACTED_password_1", &[]),
            ("lower-case prefix", "redacted_PASSWORD_1", &[]),
            ("`_` as the kind's first byte", "REDACTED__1", &[]),
            ("the URL mask", URL_CREDENTIAL_MASK, &[]),
            (
                "a token",
                "a=REDACTED_PASSWORD_1;",
                &["REDACTED_PASSWORD_1"],
            ),
            ("inside a word", "xREDACTED_A_1x", &["REDACTED_A_1"]),
            ("digits after a letter", "REDACTED_A_1B2", &["REDACTED_A_1"]),
            (
                "the last number wins",
                "REDACTED_A_1_22",
                &["REDACTED_A_1_22"],
            ),
            (
                "two tokens",
                "REDACTED_A_1 REDACTED_B_2",
                &["REDACTED_A_1", "REDACTED_B_2"],
            ),
            (
                "a prefix inside a run",
                "REDACTED_REDACTED_X_1",
                &["REDACTED_REDACTED_X_1"],
            ),
            (
                "text ends in the number",
                "REDACTED_KIND_10",
                &["REDACTED_KIND_10"],
            ),
        ];
        for (case, text, expected) in cases {
            let found: Vec<&str> = redaction_tokens(text.bytes())
                .map(|t| &text[t.range])
                .collect();
            assert_eq!(&found, expected, "{case}");
            assert_eq!(
                holds_redaction_token(text.bytes()),
                !expected.is_empty(),
                "{case}"
            );
        }
    }

    /// The one-pass scan restarts a partial prefix match only at a new
    /// `R`, which is right only while `R` does not recur in the prefix.
    #[test]
    fn redaction_token_prefix_has_no_repeated_first_byte() {
        let (first, rest) = REDACTION_TOKEN_PREFIX.split_at(1);
        assert!(!rest.contains(first), "{REDACTION_TOKEN_PREFIX}");
    }

    /// Every character RFC 3986 allows in userinfo stays inside it, so
    /// the whole credential is replaced, in a single-URL option and in
    /// a list, separated by commas or whitespace; the rest of each URL,
    /// and a URL with no userinfo, is left as written.
    #[test]
    fn url_userinfo_is_replaced_whole_through_every_character_it_may_hold() {
        let cases = [
            (
                "mirrorlist=https://build:orchid,92@repo.example.invalid/list",
                "mirrorlist=https://REDACTED@repo.example.invalid/list",
            ),
            (
                "metalink=https://u:a;b=c!d$e&f'g(h)i*j+k~l%40m@h.example/m?x=a@b",
                "metalink=https://REDACTED@h.example/m?x=a@b",
            ),
            (
                "baseurl=https://a.example/r,https://u:p,q@b.example/r https://c.example",
                "baseurl=https://a.example/r,https://REDACTED@b.example/r https://c.example",
            ),
            (
                "baseurl=https://u:p@a.example,https://v:w@b.example/",
                "baseurl=https://REDACTED@a.example,https://REDACTED@b.example/",
            ),
            (
                "baseurl=https://a.example,https://b.example/",
                "baseurl=https://a.example,https://b.example/",
            ),
            (
                "mirrorlist=https://u:two words@h.example/l",
                "mirrorlist=https://REDACTED@h.example/l",
            ),
            (
                "gpgkey=file://keys:orchid92@keys.example.invalid/K file:///etc/pki/rpm-gpg/K",
                "gpgkey=file://REDACTED@keys.example.invalid/K file:///etc/pki/rpm-gpg/K",
            ),
            (
                "proxy=ftp://u:p@[2001:db8::1]:21/x\n  https://h.example/?q=u@v#a@b\n",
                "proxy=ftp://REDACTED@[2001:db8::1]:21/x\n  https://h.example/?q=u@v#a@b\n",
            ),
            (
                "[copr:copr.fedorainfracloud.org:token:vendor]",
                "[copr:copr.fedorainfracloud.org:token:vendor]",
            ),
            ("note: see ://u:p@x", "note: see ://u:p@x"),
            (
                r#"{"url":"https:\/\/u:orchid92@a.example\/r","alt":"https:\/\/v:tulip17@b.example\/r"}"#,
                r#"{"url":"https:\/\/REDACTED@a.example\/r","alt":"https:\/\/REDACTED@b.example\/r"}"#,
            ),
            (
                r"x=https:/\/u:orchid92@a.example/ y=https:\//v:tulip17@b.example/",
                r"x=https:/\/REDACTED@a.example/ y=https:\//REDACTED@b.example/",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(scrub_url_userinfo(input), want, "{input}");
        }
        assert!(matches!(
            scrub_url_userinfo("baseurl=https://h.example/"),
            Cow::Borrowed(_)
        ));
    }

    /// A `.repo` value's credential runs to the last `@` before the first
    /// `/` or `?` of the value, through every separator the parser later
    /// cuts at, a continuation line included; a line that is not a
    /// continuation (a header, a comment, a new option) ends it.
    #[test]
    fn a_repo_value_credential_runs_through_every_separator_the_parser_cuts_at() {
        let cases = [
            (
                "gpgkey=file://keys:orchid92;tulip17@h.example/K\n",
                "gpgkey=file://REDACTED@h.example/K\n",
            ),
            (
                "gpgkey=file://keys:orchid92#tulip17@h.example/K\n",
                "gpgkey=file://REDACTED@h.example/K\n",
            ),
            (
                "gpgkey=file://keys:orchid92,tulip17@h.example/K\n",
                "gpgkey=file://REDACTED@h.example/K\n",
            ),
            (
                "gpgkey=file://keys:orchid92 \ttulip17@h.example/K\n",
                "gpgkey=file://REDACTED@h.example/K\n",
            ),
            (
                "gpgkey=file://keys:orchid92\n  tulip17@h.example/K\n",
                "gpgkey=file://REDACTED@h.example/K\n",
            ),
            (
                "gpgkey=file://keys:orchid92\r\n\ttulip17@h.example/K\r\n",
                "gpgkey=file://REDACTED@h.example/K\r\n",
            ),
            (
                "baseurl=https://u:orchid92@a.example/r;comment\n",
                "baseurl=https://REDACTED@a.example/r;comment\n",
            ),
            (
                "baseurl=https://a.example\n  https://u:p@b.example/\n",
                "baseurl=https://a.example\n  https://REDACTED@b.example/\n",
            ),
            (
                "baseurl=https://a.example\n[b]\nname=x@y\n",
                "baseurl=https://a.example\n[b]\nname=x@y\n",
            ),
            (
                "baseurl=https://a.example\n# admin@example.invalid\n",
                "baseurl=https://a.example\n# admin@example.invalid\n",
            ),
            (
                "baseurl=https://a.example\nname=ops@example.invalid\n",
                "baseurl=https://a.example\nname=ops@example.invalid\n",
            ),
            (
                "mirrorlist=https://a.example/l?u=x@y\n",
                "mirrorlist=https://a.example/l?u=x@y\n",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(scrub_repo_credentials(input), want, "{input:?}");
        }
    }

    /// A piece cut from a repo value loses every byte of a credential
    /// span it holds, wherever the cut fell.
    #[test]
    fn a_piece_of_a_repo_value_is_named_without_its_credential_bytes() {
        let content = "gpgkey=file://keys:orchid92;tulip17@h.example/K\n";
        let spans = repo_credential_spans(content);
        for (piece, want) in [
            ("file://keys:orchid92", "file://REDACTED"),
            ("tulip17@h.example/K", "REDACTED@h.example/K"),
            ("h.example/K", "h.example/K"),
        ] {
            let offset = content.find(piece).expect("the piece is in the content");
            assert_eq!(
                without_repo_credentials(piece, offset, &spans),
                want,
                "{piece}"
            );
        }
    }

    /// A reference a diagnostic names, with `file://` removed or not,
    /// loses its userinfo; an absolute path is never touched.
    #[test]
    fn a_reference_named_in_a_diagnostic_loses_its_userinfo() {
        for (input, want) in [
            (
                "keys:orchid92@keys.example.invalid/RPM-GPG-KEY",
                "REDACTED@keys.example.invalid/RPM-GPG-KEY",
            ),
            (
                "file://keys:orchid,92@keys.example.invalid/K",
                "file://REDACTED@keys.example.invalid/K",
            ),
            ("/etc/pki/rpm-gpg/a@b", "/etc/pki/rpm-gpg/a@b"),
            ("RPM-GPG-KEY-x", "RPM-GPG-KEY-x"),
            (
                r"https:\/\/build:CanaryRepoCredential@keys.example.invalid/KEY",
                r"https:\/\/REDACTED@keys.example.invalid/KEY",
            ),
            (
                r"https:\/\/a:orchid92@h.example\/K,https:/\/b:tulip17@h.example\/K",
                r"https:\/\/REDACTED@h.example\/K,https:/\/REDACTED@h.example\/K",
            ),
        ] {
            assert_eq!(scrub_reference_userinfo(input), want, "{input}");
        }
    }

    /// The finder reads every spelling the list holds, at the first
    /// place one starts, and nothing that only resembles one.
    #[test]
    fn find_scheme_separator_reads_every_spelling() {
        // (text, where the first separator is)
        let cases: &[(&str, Option<std::ops::Range<usize>>)] = &[
            ("https://h", Some(5..8)),
            (r"https:\/\/h", Some(5..10)),
            (r"https:/\/h", Some(5..9)),
            (r"https:\//h", Some(5..9)),
            ("a:b https://h", Some(9..12)),
            (r"https:\/h", None),
            ("https:/h", None),
            (r"https:\\//h", None),
            ("", None),
        ];
        for (text, want) in cases {
            assert_eq!(find_scheme_separator(text, 0), *want, "{text}");
        }
        assert_eq!(find_scheme_separator("a://b c://d", 2), Some(7..10));
        assert_eq!(find_scheme_separator("a://b", 99), None);
    }

    /// A `.repo` value written with JSON's escaped separator has its
    /// userinfo replaced as the plain one does, and so does each piece a
    /// key reference names.
    #[test]
    fn an_escaped_separator_starts_a_repo_value_credential() {
        let content = "gpgkey=https:\\/\\/build:orchid92@keys.example.invalid/K\n";
        assert_eq!(
            scrub_repo_credentials(content),
            "gpgkey=https:\\/\\/REDACTED@keys.example.invalid/K\n"
        );
        let spans = repo_credential_spans(content);
        let piece = &content["gpgkey=".len()..content.len() - 1];
        assert_eq!(
            without_repo_credentials(piece, "gpgkey=".len(), &spans),
            "https:\\/\\/REDACTED@keys.example.invalid/K"
        );
    }

    /// The compose scrubber reads an escaped separator as the plain one.
    #[test]
    fn scrub_compose_secrets_reads_an_escaped_separator() {
        assert_eq!(
            scrub_compose_secrets("    DATABASE_URL=postgres:\\/\\/u:orchid92@db/app\n"),
            "    DATABASE_URL=postgres:\\/\\/<REDACTED>:<REDACTED>@db/app\n"
        );
    }

    #[test]
    fn compose_file_names_follow_the_globs() {
        for name in [
            "docker-compose.yml",
            "docker-compose.prod.yaml",
            "compose.yml",
            "compose.yaml",
        ] {
            assert!(is_compose_file_name(name), "{name}");
        }
        for name in ["docker-compose.json", "mycompose.yml", "compose", ".env"] {
            assert!(!is_compose_file_name(name), "{name}");
        }
    }

    #[test]
    fn scrub_compose_secrets_redacts_eq_style() {
        let input =
            "services:\n  web:\n    environment:\n      DB_PASSWORD=hunter2\n      APP_PORT=8080\n";
        let scrubbed = scrub_compose_secrets(input);
        assert!(scrubbed.contains("DB_PASSWORD=<REDACTED>"));
        assert!(scrubbed.contains("APP_PORT=8080")); // not secret
        assert!(!scrubbed.contains("hunter2"));
    }

    #[test]
    fn scrub_compose_secrets_preserves_comments_and_blanks() {
        let input = "# A comment\n\nservices:\n  app:\n    image: nginx\n";
        let scrubbed = scrub_compose_secrets(input);
        assert_eq!(input, scrubbed);
    }

    #[test]
    fn scrub_compose_secrets_handles_api_token() {
        let input = "    API_TOKEN=abc123\n";
        let scrubbed = scrub_compose_secrets(input);
        assert!(scrubbed.contains("API_TOKEN=<REDACTED>"));
    }

    #[test]
    fn scrub_compose_secrets_redacts_url_embedded_credentials() {
        let input = "    DATABASE_URL=postgres://admin:s3cret@db.example.com/mydb\n";
        let scrubbed = scrub_compose_secrets(input);
        assert!(
            scrubbed.contains("<REDACTED>:<REDACTED>@db.example.com"),
            "URL-embedded credentials should be scrubbed: {scrubbed}"
        );
        assert!(!scrubbed.contains("admin"));
        assert!(!scrubbed.contains("s3cret"));
    }

    /// A URL password holding an `@` is scrubbed through the last `@` of
    /// its authority, not cut at the first; an `@` in the path or query
    /// stays, and a password with a space or a raw `/` in it is still
    /// scrubbed whole, as before.
    #[test]
    fn scrub_compose_secrets_reads_url_credentials_to_the_last_at() {
        let cases = [
            (
                "    DATABASE_URL=redis://:p@s3cret@db/0\n",
                "    DATABASE_URL=redis://<REDACTED>:<REDACTED>@db/0\n",
            ),
            (
                "    DATABASE_URL: postgres://u:p@s3cret@db/app?x=a@b\n",
                "    DATABASE_URL: postgres://<REDACTED>:<REDACTED>@db/app?x=a@b\n",
            ),
            (
                "    DATABASE_URL=postgres://u:two words@db/app\n",
                "    DATABASE_URL=postgres://<REDACTED>:<REDACTED>@db/app\n",
            ),
            (
                "    DATABASE_URL=postgres://u:pa/ss@db/app\n",
                "    DATABASE_URL=postgres://<REDACTED>:<REDACTED>@db/app\n",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(scrub_compose_secrets(input), want, "{input}");
        }
    }

    #[test]
    fn scrub_compose_secrets_redacts_redis_url() {
        let input = "    REDIS_URL=redis://user:pass@redis.internal:6379\n";
        let scrubbed = scrub_compose_secrets(input);
        assert!(!scrubbed.contains("pass"));
        assert!(scrubbed.contains("<REDACTED>:<REDACTED>@redis.internal"));
    }

    #[test]
    fn scrub_compose_secrets_preserves_secrets_block() {
        let input = "secrets:\n  db_password:\n    file: ./secrets/db_pass.txt\n  api_key:\n    external: true\n";
        let scrubbed = scrub_compose_secrets(input);
        assert_eq!(
            input, scrubbed,
            "top-level secrets: block must be preserved: {scrubbed}"
        );
    }

    #[test]
    fn scrub_compose_secrets_preserves_file_references() {
        let input = "    file: ./secrets/my_secret.txt\n";
        let scrubbed = scrub_compose_secrets(input);
        assert_eq!(input, scrubbed, "file: references must be preserved");
    }

    #[test]
    fn scrub_url_without_credentials_preserved() {
        let input = "    APP_URL=https://app.example.com/api\n";
        let scrubbed = scrub_compose_secrets(input);
        assert!(
            scrubbed.contains("https://app.example.com/api"),
            "URL without credentials should not be modified"
        );
    }

    #[test]
    fn scrub_compose_secrets_colon_style_url_credentials() {
        let input = "      DATABASE_URL: postgres://user:pass@db/prod\n";
        let scrubbed = scrub_compose_secrets(input);
        assert!(
            scrubbed.contains("<REDACTED>:<REDACTED>@db/prod"),
            "colon-style URL credentials should be scrubbed: {scrubbed}"
        );
        assert!(!scrubbed.contains("user"));
        assert!(!scrubbed.contains("pass"));
    }

    #[test]
    fn scrub_compose_secrets_eq_style_url_credentials_still_works() {
        let input = "      DATABASE_URL=postgres://user:pass@db/prod\n";
        let scrubbed = scrub_compose_secrets(input);
        assert!(
            scrubbed.contains("<REDACTED>:<REDACTED>@db/prod"),
            "equals-style URL credentials should still be scrubbed: {scrubbed}"
        );
        assert!(!scrubbed.contains("user"));
        assert!(!scrubbed.contains("pass"));
    }

    #[test]
    fn scrub_compose_secrets_colon_style_secret_pattern() {
        let input = "      DB_PASSWORD: hunter2\n";
        let scrubbed = scrub_compose_secrets(input);
        assert!(
            scrubbed.contains("DB_PASSWORD: <REDACTED>"),
            "colon-style secret pattern should be redacted: {scrubbed}"
        );
        assert!(!scrubbed.contains("hunter2"));
    }

    /// A compose variable stays, and nothing that can hold a value does.
    #[test]
    fn scrub_compose_secrets_keeps_a_variable() {
        for value in [
            "${DB_PASSWORD}",
            "\"${DB_PASSWORD}\"",
            "${DB_PASSWORD} # from .env",
            "${DB_PASSWORD:?set DB_PASSWORD}",
            "${DB_PASSWORD:-}",
        ] {
            for line in [
                format!("      DB_PASSWORD: {value}\n"),
                format!("      - DB_PASSWORD={value}\n"),
            ] {
                assert_eq!(scrub_compose_secrets(&line), line);
            }
        }
        for value in [
            "${DB_PASSWORD}hunter2",
            "${DB_PASSWORD} hunter2",
            "${DB_PASSWORD}#hunter2",
            "\"${DB_PASSWORD} hunter2\"",
            "\"${DB_PASSWORD}\"hunter2",
            "\"${DB_PASSWORD}",
            "hunter2${DB_PASSWORD}",
            "${DB_PASSWORD:-hunter2}",
            "${DB_PASSWORD:-${X}}",
            "$(cat /run/db)",
            "$hunter2",
            "'${hunter2}'",
        ] {
            assert_eq!(
                scrub_compose_secrets(&format!("      DB_PASSWORD: {value}\n")),
                "      DB_PASSWORD: <REDACTED>\n",
                "{value}"
            );
        }
    }

    #[test]
    fn variable_len_takes_no_default() {
        for text in [
            "${PW}",
            "${_pw2}",
            "${PW:-}",
            "${PW:?}",
            "${PW:?set \"PW\"}",
        ] {
            for after in ["", "}", " x", "é"] {
                assert_eq!(variable_len(&format!("{text}{after}")), Some(text.len()));
            }
        }
        for text in [
            "",
            "$PW",
            "$(PW)",
            "x${PW}",
            "${",
            "${}",
            "${PW",
            "${1}",
            "${!PW}",
            "${PW:-x}",
            "${PW-}",
            "${PW:-$X}",
            "${PW:=}",
            "${PW:+x}",
            "${PW%x}",
            "${PW:?x",
            "${PW:?x\n}",
        ] {
            assert_eq!(variable_len(text), None, "{text}");
        }
    }

    #[test]
    fn scrub_compose_secrets_colon_style_preserves_nonsecret() {
        let input = "      APP_PORT: 8080\n";
        let scrubbed = scrub_compose_secrets(input);
        assert!(
            scrubbed.contains("APP_PORT: 8080"),
            "colon-style non-secret should be preserved: {scrubbed}"
        );
    }
}
