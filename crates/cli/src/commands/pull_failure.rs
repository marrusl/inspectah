//! Pull failure classification, formatting, and credential sanitization.
//!
//! When a `podman pull` fails, the raw stderr is noisy and may contain
//! credentials. This module classifies errors into actionable categories
//! and formats user-friendly messages with per-category remediation
//! guidance. A pull failure quotes podman's error as a [`PodmanPullError`]:
//! its last error lines, made safe to show by [`terminal_safe`] and then
//! bounded. No other baseline error quotes a tool's stderr. The live pull
//! progress shows podman's lines through [`terminal_safe`] too.
//!
//! The classifier and formatter are called from `scan.rs` on pull failure
//! (exit 3) and resolution failure (exit 1). [`format_baseline_error`] is
//! the entry point for any baseline extraction failure: it sends only a
//! real pull failure through the pull classifier.

use std::fmt;
use std::ops::Range;

use inspectah_collect::baseline::{ExtractionError, ImageSource};
use inspectah_core::redaction::URL_CREDENTIAL_MASK;

use super::pull_progress::strip_ansi;

/// Most lines of podman's error a pull failure message quotes: the last
/// ones, where podman prints the error.
pub const PULL_ERROR_EXCERPT_LINES: usize = 3;

/// Widest quoted line, in characters, marker included. A longer line keeps
/// its end, where a wrapped Go error puts its root cause.
pub const PULL_ERROR_EXCERPT_WIDTH: usize = 240;

/// Starts a quoted line that was cut to [`PULL_ERROR_EXCERPT_WIDTH`].
pub const PULL_ERROR_CUT_MARKER: &str = "[...]";

/// Classified pull failure categories, ordered by diagnostic priority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullFailureKind {
    /// TLS certificate verification failed (self-signed, expired, etc.)
    TlsCertError,
    /// Registry requires authentication but credentials are missing/invalid.
    AuthRequired,
    /// Registry host could not be reached (DNS, network, firewall).
    RegistryUnreachable,
    /// The connection to the registry or its CDN dropped mid-transfer: an
    /// EOF, a reset or a broken pipe. Often transient.
    ConnectionLost,
    /// Image reference does not exist in the registry.
    ImageNotFound,
    /// Unrecognized failure: the message says how the pull ended.
    Unknown,
}

impl fmt::Display for PullFailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TlsCertError => write!(f, "TLS certificate error"),
            Self::AuthRequired => write!(f, "authentication required"),
            Self::RegistryUnreachable => write!(f, "registry unreachable"),
            Self::ConnectionLost => write!(f, "connection lost"),
            Self::ImageNotFound => write!(f, "image not found"),
            Self::Unknown => write!(f, "unknown pull error"),
        }
    }
}

/// Classify redacted error text.
///
/// Priority order: TLS > ConnectionLost > Auth > Registry > NotFound >
/// Unknown. This order matters: a TLS error may also mention auth, but the
/// root cause is the certificate, not the credentials. A dropped connection
/// comes before auth because nothing in it is about credentials.
fn classify_error_text(text: &str) -> PullFailureKind {
    let lower = text.to_lowercase();

    // TLS first — most specific, often masks auth errors
    if lower.contains("certificate")
        || lower.contains("x509")
        || lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("insecure")
    {
        return PullFailureKind::TlsCertError;
    }

    // A connection that dropped mid-request. Go prints io.EOF as `EOF`,
    // io.ErrUnexpectedEOF as `unexpected EOF`, ECONNRESET as `connection
    // reset by peer` and EPIPE as `broken pipe`; containers/image wraps
    // them, for example `happened during read: unexpected EOF (while
    // reconnecting: Get "<url>": EOF)`.
    if contains_word(&lower, "eof")
        || lower.contains("connection reset")
        || lower.contains("broken pipe")
    {
        return PullFailureKind::ConnectionLost;
    }

    // Auth — 401/403 or explicit auth messages
    if lower.contains("unauthorized")
        || lower.contains("authentication required")
        || contains_word(&lower, "403")
        || lower.contains("denied")
        || lower.contains("login")
    {
        return PullFailureKind::AuthRequired;
    }

    // Registry unreachable — DNS/network failures
    if lower.contains("dial tcp")
        || lower.contains("no such host")
        || lower.contains("connection refused")
        || lower.contains("timeout")
        || lower.contains("could not resolve")
        || lower.contains("network is unreachable")
        || lower.contains("i/o timeout")
    {
        return PullFailureKind::RegistryUnreachable;
    }

    // Image not found — 404 or manifest missing
    if lower.contains("manifest unknown")
        || lower.contains("not found")
        || contains_word(&lower, "404")
        || lower.contains("name unknown")
    {
        return PullFailureKind::ImageNotFound;
    }

    PullFailureKind::Unknown
}

/// Whether `word` occurs in `text` with no ASCII letter or digit on either
/// side, so `403` in a digest's hex or `eof` inside a longer word is not a
/// match.
fn contains_word(text: &str, word: &str) -> bool {
    let bytes = text.as_bytes();
    text.match_indices(word).any(|(at, _)| {
        let before = at.checked_sub(1).map(|i| bytes[i]);
        let after = bytes.get(at + word.len()).copied();
        ![before, after]
            .into_iter()
            .flatten()
            .any(|b| b.is_ascii_alphanumeric())
    })
}

/// How podman's progress lines start: a pull prints them before its error,
/// and they never carry it.
const PULL_PROGRESS_PREFIXES: &[&str] = &[
    "Trying to pull ",
    "Resolved \"",
    "Getting image source signatures",
    "Checking if image destination supports signatures",
    "Copying blob ",
    "Copying config ",
    "Writing manifest ",
    "Storing signatures",
];

/// The line podman prints its error on starts with this.
const PODMAN_ERROR_PREFIX: &str = "Error:";

/// podman's error from a failed pull, ready to quote: the lines from its
/// last `Error:` line on (every line, when there is none), progress lines
/// and blank lines left out, each made safe to show by [`terminal_safe`].
/// The lines are not yet cut; [`Self::excerpt`] bounds them.
///
/// Its only constructor is [`Self::from_stderr`], so a pull failure
/// message cannot quote text that skipped redaction.
#[derive(Debug, Default)]
pub struct PodmanPullError {
    lines: Vec<String>,
}

impl PodmanPullError {
    /// Read podman's error from the pull's collected stderr.
    ///
    /// Every line goes through [`terminal_safe`] before any cut, so a cut
    /// cannot leave half of a credential that the scrubber no longer
    /// recognizes.
    pub fn from_stderr(stderr: &str) -> Self {
        let mut lines: Vec<String> = stderr
            .lines()
            .map(terminal_safe)
            .filter(|line| {
                let line = line.trim_start();
                !line.is_empty()
                    && !PULL_PROGRESS_PREFIXES
                        .iter()
                        .any(|prefix| line.starts_with(prefix))
            })
            .collect();
        let start = lines
            .iter()
            .rposition(|line| line.trim_start().starts_with(PODMAN_ERROR_PREFIX))
            .unwrap_or(0);
        Self {
            lines: lines.split_off(start),
        }
    }

    /// The failure's class, read from the redacted error lines.
    pub fn kind(&self) -> PullFailureKind {
        classify_error_text(&self.lines.join("\n"))
    }

    /// The last [`PULL_ERROR_EXCERPT_LINES`] lines, each cut to
    /// [`PULL_ERROR_EXCERPT_WIDTH`].
    fn excerpt(&self) -> impl Iterator<Item = String> + '_ {
        let skip = self.lines.len().saturating_sub(PULL_ERROR_EXCERPT_LINES);
        self.lines[skip..].iter().map(|line| cut_to_width(line))
    }
}

/// One line of podman's raw output as it may be shown on a terminal: ANSI
/// escapes stripped, credentials redacted by [`sanitize_stderr`], then
/// every control character and Unicode direction control replaced by a
/// space (see [`printable`]), then redacted again.
///
/// The live pull output and the failure excerpt show podman's text only
/// through this function, and any cut comes after it. Redaction runs
/// before the controls become spaces, so a control inside a credential
/// cannot split it and leave the part after the space unredacted. It runs
/// again after, so a control inside a keyword (`Bearer\x07token`) cannot
/// hide the credential that follows.
pub fn terminal_safe(line: &str) -> String {
    sanitize_stderr(&printable(&sanitize_stderr(&strip_ansi(line))))
}

/// `line` with every control character (tab and C1 controls included)
/// and every Unicode direction control (U+202A to U+202E, U+2066 to
/// U+2069) replaced by a space, so none reaches the terminal raw or
/// reorders the text around it.
fn printable(line: &str) -> String {
    line.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// `line` when it fits [`PULL_ERROR_EXCERPT_WIDTH`] characters; otherwise
/// [`PULL_ERROR_CUT_MARKER`] and as much of its end as fits.
fn cut_to_width(line: &str) -> String {
    let len = line.chars().count();
    if len <= PULL_ERROR_EXCERPT_WIDTH {
        return line.to_owned();
    }
    let keep = PULL_ERROR_EXCERPT_WIDTH - PULL_ERROR_CUT_MARKER.chars().count();
    let start = line
        .char_indices()
        .nth(len - keep)
        .map_or(line.len(), |(at, _)| at);
    format!("{PULL_ERROR_CUT_MARKER}{}", &line[start..])
}

/// Sanitize stderr by redacting bearer tokens, URL user information and
/// query strings, token fields in a token response body, and
/// authorization headers.
///
/// This prevents credential leakage in error output shown to users or
/// collected in diagnostic bundles. Every occurrence of each form is
/// redacted, not only the first. Every form is found in the original
/// text and the spans are merged before any is replaced, so one form's
/// replacement never hides another's keyword: a query string or token
/// value holding `Authorization: Basic ...` loses the credential too.
pub fn sanitize_stderr(s: &str) -> String {
    let mut spans = Vec::new();

    // Bearer tokens: `Bearer <token>`, token up to the next whitespace.
    spans.extend(value_spans(s, "bearer ", |tail| {
        let start = horizontal_ws_len(tail);
        let len = tail[start..]
            .find(char::is_whitespace)
            .unwrap_or(tail.len() - start);
        (start, start + len)
    }));

    // Userinfo in URLs: `https://user:pass@host` -> `https://[REDACTED]@host`.
    // Read up to a path, so a password holding a bare `?` or `#` goes whole.
    spans.extend(value_spans(s, "://", |tail| {
        (0, userinfo_len(tail, PASSWORD_AUTHORITY_ENDS))
    }));

    // Query strings: `https://host/blob?token=x` -> `https://host/blob?[REDACTED]`.
    // Go's HTTP errors keep a URL's query, which can carry a download
    // token or a signed URL's credentials, and there is no list of
    // parameter names that covers them all, so the whole query goes. The
    // URL ends at whitespace or at a quote, backslash or angle bracket that
    // encloses it. The query is looked for from three starts, and every
    // span found is kept:
    // - the start of the URL;
    // - past the userinfo the scrub above removes, so a quote or space
    //   inside a password does not end the URL before its query;
    // - past the userinfo of the authority as a URL parser reads it,
    //   ending at `/`, `?` or `#`, so an `@` inside the query does not
    //   move the start past the query's `?`.
    // Each start finds a query the others miss, and keeping all of them
    // means adding one never loses what another found.
    for authority_ends in [None, Some(PASSWORD_AUTHORITY_ENDS), Some(AUTHORITY_ENDS)] {
        spans.extend(value_spans(s, "://", |tail| {
            let rest_start = authority_ends.map_or(0, |ends| userinfo_len(tail, ends));
            let rest = &tail[rest_start..];
            let rest_len = rest
                .find(|c: char| c.is_whitespace() || URL_ENCLOSERS.contains(&c))
                .unwrap_or(rest.len());
            match rest[..rest_len].find('?') {
                Some(q) => (rest_start + q + 1, rest_start + rest_len),
                None => (0, 0),
            }
        }));
    }

    // Token fields in a token response body, which containers/image quotes
    // when it cannot decode one: `"token":"x"` and `"access_token": "x"`,
    // plain or with Go's escaped quotes (`\"token\":\"x\"`).
    spans.extend(value_spans(s, "token\"", json_string_value));
    spans.extend(value_spans(s, "token\\\"", json_string_value));

    // Authorization headers: `Authorization: <value>`, value to end of line.
    spans.extend(value_spans(s, "authorization:", |tail| {
        let start = horizontal_ws_len(tail);
        let len = tail[start..]
            .find(['\n', '\r'])
            .unwrap_or(tail.len() - start);
        (start, start + len)
    }));

    replace_spans(s, spans)
}

/// What ends a URL's authority as a URL parser reads it: the path, query
/// or fragment, or the end of the line.
const AUTHORITY_ENDS: &[char] = &['/', '?', '#', '\n', '\r'];

/// What ends a URL's authority when reading it for a password: only the
/// path or the end of the line. A password written with a bare `?` or `#`
/// is still a password, and stopping there would ship the part before it.
/// The cost is that an `@` in a query with no path before it takes the
/// text up to it.
const PASSWORD_AUTHORITY_ENDS: &[char] = &['/', '\n', '\r'];

/// Length of the userinfo at the start of `tail`, the text after a URL's
/// `://`: everything before the last `@` of the authority, or 0 when the
/// authority has none. The authority runs to the first of `ends`. A space
/// or tab does not end it: a password written with one is still a
/// password, and stopping there shipped all of `https://u:two words@host`.
/// The cost is that an `@` later on the same line, with no end before it,
/// takes the text up to it.
fn userinfo_len(tail: &str, ends: &[char]) -> usize {
    let authority_len = tail.find(ends).unwrap_or(tail.len());
    tail[..authority_len].rfind('@').unwrap_or(0)
}

/// Characters that end a URL in stderr because they enclose it.
const URL_ENCLOSERS: &[char] = &['"', '\'', '\\', '<', '>', '`'];

/// The value of a JSON string field whose key's closing quote `tail`
/// follows: past `:` and an opening `"` or `\"`, up to the quote that
/// closes the string (see [`json_string_end`]). Without an opening quote
/// the value runs to the next quote, backslash, comma, brace or
/// whitespace. Without a `:` there is no value, so the word `token` in
/// prose is left alone.
fn json_string_value(tail: &str) -> (usize, usize) {
    let mut i = horizontal_ws_len(tail);
    if !tail[i..].starts_with(':') {
        return (0, 0);
    }
    i += 1;
    i += horizontal_ws_len(&tail[i..]);
    let rest = &tail[i..];
    if rest.starts_with("\\\"") {
        let start = i + 2;
        (start, json_string_end(tail, start, Quoting::GoEscaped))
    } else if rest.starts_with('"') {
        let start = i + 1;
        (start, json_string_end(tail, start, Quoting::Plain))
    } else {
        let len = rest
            .find(|c: char| matches!(c, '"' | '\\' | ',' | '}') || c.is_whitespace())
            .unwrap_or(rest.len());
        (i, i + len)
    }
}

/// How a JSON body appears in stderr.
#[derive(Clone, Copy)]
enum Quoting {
    /// As written: `{"token":"x"}`.
    Plain,
    /// Inside a Go `%q` string, so every `"` and `\` of the JSON carries a
    /// backslash of its own: `{\"token\":\"x\"}`.
    GoEscaped,
}

/// Byte offset in `s` of the quote that closes the JSON string whose
/// contents start at `start`, or the end of the line when there is none:
/// a body cut short, or a Go-quoted body whose own quoting ends first,
/// keeps nothing after its opening quote on that line.
///
/// A JSON backslash escapes the next character, so `\/` and `\"` do not
/// end the string. In a Go-quoted body the JSON characters are read
/// through Go's escapes first: `\\` is a JSON backslash, `\"` a JSON
/// quote, and any other escape is an ordinary character.
fn json_string_end(s: &str, start: usize, quoting: Quoting) -> usize {
    let line_end = s[start..].find(['\n', '\r']).map_or(s.len(), |i| start + i);
    let bytes = &s.as_bytes()[..line_end];
    let mut i = start;
    let mut escaped = false;
    while i < line_end {
        let at = i;
        let c = match quoting {
            Quoting::Plain => {
                i += 1;
                bytes[at]
            }
            Quoting::GoEscaped => match (bytes[at], bytes.get(at + 1)) {
                (b'\\', Some(&next)) => {
                    i += 2;
                    if matches!(next, b'\\' | b'"') {
                        next
                    } else {
                        b'x'
                    }
                }
                // A bare quote ends the Go string, and the JSON with it.
                (b'"', _) => return line_end,
                (b, _) => {
                    i += 1;
                    b
                }
            },
        };
        match (escaped, c) {
            (true, _) => escaped = false,
            (false, b'\\') => escaped = true,
            (false, b'"') => return at,
            (false, _) => {}
        }
    }
    line_end
}

/// Placeholder that replaces a redacted credential: the mask redaction
/// writes over a URL credential.
const REDACTED: &str = URL_CREDENTIAL_MASK;

/// The byte range of the value after every case-insensitive match of the
/// ASCII `keyword` in `s`, in `s`'s offsets.
///
/// `value` receives the text after the keyword and returns the value's
/// `(start, end)` byte range within it; an empty range is no value.
/// Matching runs on an ASCII-lowercased copy, which keeps byte offsets
/// identical to `s` (full Unicode lowercasing can change them).
fn value_spans(
    s: &str,
    keyword: &str,
    value: impl Fn(&str) -> (usize, usize),
) -> Vec<Range<usize>> {
    let lower = s.to_ascii_lowercase();
    lower
        .match_indices(keyword)
        .filter_map(|(found, _)| {
            let after = found + keyword.len();
            let (start, end) = value(&s[after..]);
            (end > start).then_some(after + start..after + end)
        })
        .collect()
}

/// `s` with each run of overlapping or touching `spans` replaced by one
/// [`REDACTED`].
fn replace_spans(s: &str, mut spans: Vec<Range<usize>>) -> String {
    spans.sort_by_key(|span| span.start);
    let mut out = String::with_capacity(s.len());
    let mut cursor = 0;
    let mut spans = spans.into_iter().peekable();
    while let Some(mut span) = spans.next() {
        while let Some(next) = spans.next_if(|next| next.start <= span.end) {
            span.end = span.end.max(next.end);
        }
        out.push_str(&s[cursor..span.start]);
        out.push_str(REDACTED);
        cursor = span.end;
    }
    out.push_str(&s[cursor..]);
    out
}

/// Length of the leading run of spaces and tabs in `s`.
fn horizontal_ws_len(s: &str) -> usize {
    s.len() - s.trim_start_matches([' ', '\t']).len()
}

/// Extract the registry hostname (with optional port) from an image reference.
///
/// Returns `None` for bare names without a registry prefix (e.g., `fedora:latest`).
fn registry_from_ref(image_ref: &str) -> Option<&str> {
    // Strip digest (@sha256:...) first
    let name = image_ref.split('@').next().unwrap_or(image_ref);

    // Strip tag — the tag colon is always after the last '/'
    let name = if let Some(slash_pos) = name.rfind('/') {
        // Only strip colon after the last slash (that's the tag separator)
        if let Some(colon_pos) = name[slash_pos..].find(':') {
            &name[..slash_pos + colon_pos]
        } else {
            name
        }
    } else {
        // No slash — colon is the tag separator (e.g., "fedora:latest")
        name.split(':').next().unwrap_or(name)
    };

    // A registry prefix contains a dot, colon (port), or is "localhost"
    if let Some(first_segment) = name.split('/').next()
        && (first_segment.contains('.')
            || first_segment.contains(':')
            || first_segment == "localhost")
    {
        return Some(first_segment);
    }
    None
}

/// Strip the tag or digest from an image reference, returning the repo-only part.
///
/// `quay.io/centos-bootc/centos-bootc:stream10` → `quay.io/centos-bootc/centos-bootc`
fn repo_from_ref(image_ref: &str) -> &str {
    let name = image_ref.split('@').next().unwrap_or(image_ref);
    if let Some(slash_pos) = name.rfind('/') {
        if let Some(colon_pos) = name[slash_pos..].find(':') {
            &name[..slash_pos + colon_pos]
        } else {
            name
        }
    } else {
        name.split(':').next().unwrap_or(name)
    }
}

/// Format a structured pull error message with per-category remediation.
///
/// Follows the approved spec contract:
/// - Stable header: "Error: cannot pull baseline image"
/// - Image ref echoed back
/// - One-line cause
/// - podman's error under the cause, redacted and bounded, when it printed one
/// - Per-category remediation (2-4 lines)
/// - Disconnected hint with actual image ref on every category
///
/// `outcome` is how the pull ended (an exit status, or that it timed
/// out), shown in an Unknown failure's cause.
pub fn format_pull_error(
    kind: &PullFailureKind,
    image_ref: &str,
    outcome: &str,
    error: &PodmanPullError,
) -> String {
    let registry = registry_from_ref(image_ref).unwrap_or("the registry");
    let mut msg = String::new();

    msg.push_str("Error: cannot pull baseline image\n\n");
    msg.push_str(&format!("  Image:  {image_ref}\n"));

    let cause = match kind {
        PullFailureKind::RegistryUnreachable => format!("cannot reach registry ({registry})"),
        PullFailureKind::ConnectionLost => {
            format!("the connection to the registry ({registry}) or its download server dropped")
        }
        PullFailureKind::AuthRequired => "authentication required".to_string(),
        PullFailureKind::ImageNotFound => "image or tag not found".to_string(),
        PullFailureKind::TlsCertError => "TLS certificate error".to_string(),
        PullFailureKind::Unknown => format!("pull failed ({outcome})"),
    };
    msg.push_str(&format!("  Cause:  {cause}\n\n"));

    let mut quoted = error.excerpt().peekable();
    if quoted.peek().is_some() {
        msg.push_str("  podman reported:\n");
        for line in quoted {
            msg.push_str(&format!("    {line}\n"));
        }
        msg.push('\n');
    }

    match kind {
        PullFailureKind::RegistryUnreachable => {
            msg.push_str("  Check network connectivity to the registry:\n");
            msg.push_str(&format!(
                "    curl -s https://{registry}/v2/ || echo \"unreachable\"\n"
            ));
            msg.push_str("  If behind a proxy, configure podman:\n");
            msg.push_str(
                "    Edit /etc/containers/registries.conf or set HTTP_PROXY/HTTPS_PROXY\n",
            );
        }
        PullFailureKind::ConnectionLost => {
            msg.push_str("  This is often brief. Run the scan again, or pull the image first:\n");
            msg.push_str(&format!("    podman pull {image_ref}\n"));
            msg.push_str("  If it keeps failing, check the network path and any proxy:\n");
            msg.push_str(
                "    Edit /etc/containers/registries.conf or set HTTP_PROXY/HTTPS_PROXY\n",
            );
        }
        PullFailureKind::AuthRequired => {
            msg.push_str("  Verify the image reference is correct (a wrong registry can look like an auth error):\n");
            msg.push_str("    inspectah scan --base-image <correct-registry>/<image>:<tag>\n");
            msg.push_str("  If the reference is correct, log in to the registry:\n");
            msg.push_str(&format!("    podman login {registry}\n"));
            msg.push_str(
                "  For Red Hat registries, use your Red Hat account or a service account token.\n",
            );
        }
        PullFailureKind::ImageNotFound => {
            let repo = repo_from_ref(image_ref);
            msg.push_str("  Verify the image reference is correct:\n");
            msg.push_str(&format!("    podman search {repo}\n"));
            msg.push_str(&format!("    skopeo list-tags docker://{repo}\n"));
            msg.push_str("  If your image is at a different registry or tag, use:\n");
            msg.push_str("    inspectah scan --base-image <correct-registry>/<image>:<tag>\n");
        }
        PullFailureKind::TlsCertError => {
            msg.push_str("  Verify the image reference is correct (a wrong registry can cause TLS errors):\n");
            msg.push_str("    inspectah scan --base-image <correct-registry>/<image>:<tag>\n");
            msg.push_str("  If using a private registry with self-signed certificates:\n");
            msg.push_str(
                "    sudo cp ca.crt /etc/pki/ca-trust/source/anchors/ && sudo update-ca-trust\n",
            );
            msg.push_str("  Or configure podman to trust the registry:\n");
            msg.push_str(
                "    Edit /etc/containers/registries.conf.d/ to add [[registry]] with insecure=true\n",
            );
        }
        PullFailureKind::Unknown => {
            msg.push_str("  Try pulling the image manually to see podman's full output:\n");
            msg.push_str(&format!("    podman pull {image_ref}\n"));
        }
    }

    msg.push_str(&format!(
        "\n  Disconnected? You can load images from a tarball:\n\
         \x20\x20\x20\x20podman save -o baseline.tar {image_ref}\n\
         \x20\x20\x20\x20podman load -i baseline.tar"
    ));

    msg
}

/// Format the message for any baseline extraction failure (exit 3).
///
/// Only [`ExtractionError::PullFailed`] goes through the pull classifier,
/// with `pull_stderr` holding the pull output the progress callback
/// collected; the message gives its class and quotes podman's error as a
/// [`PodmanPullError`]. A container step that fails on an image already in local
/// storage says nothing was pulled and gives no registry advice: on a
/// disconnected host that advice points at a cause that cannot apply.
pub fn format_baseline_error(err: &ExtractionError, image_ref: &str, pull_stderr: &str) -> String {
    let (step, image_source, reason) = match err {
        ExtractionError::PullFailed { reason, .. } => {
            let error = PodmanPullError::from_stderr(pull_stderr);
            return format_pull_error(&error.kind(), image_ref, reason, &error);
        }
        ExtractionError::ContainerFailed {
            step,
            image_source,
            reason,
            ..
        } => (step, image_source, reason),
        other => {
            return format!(
                "Error: cannot extract packages from the baseline image\n\n  \
                 Image:  {image_ref}\n  \
                 Cause:  {other}\n"
            );
        }
    };

    let mut msg = String::new();
    match image_source {
        ImageSource::Local => {
            msg.push_str("Error: cannot use the local baseline image\n\n");
            msg.push_str(&format!("  Image:  {image_ref}\n"));
            msg.push_str(&format!(
                "  Cause:  {step} failed on the image already in local storage; nothing was pulled\n"
            ));
        }
        ImageSource::Pulled => {
            msg.push_str("Error: cannot extract packages from the baseline image\n\n");
            msg.push_str(&format!("  Image:  {image_ref}\n"));
            msg.push_str(&format!(
                "  Cause:  {step} failed after the image was pulled\n"
            ));
        }
    }
    msg.push_str(&format!("  Reason: {reason}\n\n"));

    match image_source {
        ImageSource::Local => {
            msg.push_str("  The stored image may be damaged or incomplete. Check it with:\n");
            msg.push_str(&format!("    podman image inspect {image_ref}\n"));
            msg.push_str("  To replace it, remove it and load or pull it again:\n");
            msg.push_str(&format!("    podman rmi {image_ref}\n"));
        }
        ImageSource::Pulled => {
            msg.push_str("  Try the extraction by hand to diagnose:\n");
            msg.push_str(&format!("    podman run --rm {image_ref} rpm -qa\n"));
        }
    }

    msg
}

/// Format an error message for when the target image cannot be resolved.
///
/// Guides the user to provide `--base-image` explicitly with example references.
pub fn format_resolution_error(cause: &str) -> String {
    format!(
        "Error: could not determine target base image\n\n  \
         Cause:  {cause}\n\n  \
         Specify the target image explicitly:\n    \
         inspectah scan --base-image <registry>/<image>:<tag>\n\n  \
         Example:\n    \
         inspectah scan --base-image quay.io/centos-bootc/centos-bootc:stream10\n    \
         inspectah scan --base-image registry.redhat.io/rhel10/rhel-bootc:10.2"
    )
}

/// A scan refusal for stderr: the catalog's sentence, as the refine UI
/// would show the same key.
pub fn format_scan_refusal(refusal: &inspectah_core::baseline::ScanRefusal) -> String {
    format!("Error: {refusal}\n")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_scan_refusal_prints_the_catalog_sentence() {
        use inspectah_core::baseline::{ScanRefusal, SourceDistro};
        let refusal = ScanRefusal::SourceReleaseUnsupported {
            source_release: "CentOS Stream 8".to_string(),
            distro: SourceDistro::Centos,
        };
        assert_eq!(
            format_scan_refusal(&refusal),
            format!("Error: {}\n", inspectah_core::catalog::sentence(&refusal))
        );
        assert!(!format_scan_refusal(&refusal).contains("Leapp"));
    }
    use inspectah_collect::baseline::{ContainerStep, ImageSource};

    // ── Classifier tests ──────────────────────────────────────────

    /// The class the failure path reports for `stderr`.
    fn kind_of(stderr: &str) -> PullFailureKind {
        PodmanPullError::from_stderr(stderr).kind()
    }

    #[test]
    fn classify_tls_x509() {
        let kind = kind_of("error: x509: certificate signed by unknown authority");
        assert_eq!(kind, PullFailureKind::TlsCertError);
    }

    #[test]
    fn classify_tls_certificate() {
        let kind = kind_of("Error: tls: failed to verify certificate: x509: ...");
        assert_eq!(kind, PullFailureKind::TlsCertError);
    }

    #[test]
    fn classify_auth_unauthorized() {
        let kind = kind_of("Error: initializing source: unauthorized: authentication required");
        assert_eq!(kind, PullFailureKind::AuthRequired);
    }

    #[test]
    fn classify_auth_denied() {
        let kind = kind_of("Error: denied: requested access to the resource is denied");
        assert_eq!(kind, PullFailureKind::AuthRequired);
    }

    #[test]
    fn classify_registry_no_host() {
        let kind = kind_of("Error: initializing source: pinging container registry: no such host");
        assert_eq!(kind, PullFailureKind::RegistryUnreachable);
    }

    #[test]
    fn classify_image_not_found() {
        let kind = kind_of("Error: manifest unknown: manifest unknown");
        assert_eq!(kind, PullFailureKind::ImageNotFound);
    }

    #[test]
    fn classify_unknown() {
        let kind = kind_of("Error: something completely unexpected happened");
        assert_eq!(kind, PullFailureKind::Unknown);
    }

    #[test]
    fn classify_priority_tls_over_auth() {
        // Contains both TLS and auth keywords — TLS should win
        let kind =
            kind_of("Error: unauthorized: tls: certificate verify failed: x509: unknown authority");
        assert_eq!(kind, PullFailureKind::TlsCertError);
    }

    // ── Sanitizer tests ──────────────────────────────────────────

    #[test]
    fn sanitize_bearer_token() {
        let input =
            "Authorization failed: Bearer eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9.payload.sig rest";
        let result = sanitize_stderr(input);
        assert!(result.contains("[REDACTED]"));
        assert!(!result.contains("eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9"));
        assert!(result.contains("rest"));
    }

    #[test]
    fn sanitize_basic_auth_in_url() {
        let input = "pulling from https://user:s3cretP4ss@registry.example.com/repo:latest";
        let result = sanitize_stderr(input);
        assert!(result.contains("[REDACTED]@registry.example.com"));
        assert!(!result.contains("user:s3cretP4ss"));
    }

    #[test]
    fn sanitize_authorization_header() {
        let input = "header sent: Authorization: Basic dXNlcjpwYXNz\nnext line";
        let result = sanitize_stderr(input);
        assert!(result.contains("Authorization:"));
        assert!(result.contains("[REDACTED]"));
        assert!(!result.contains("dXNlcjpwYXNz"));
        assert!(result.contains("next line"));
    }

    #[test]
    fn sanitize_after_text_whose_lowercase_is_longer() {
        // 'İ' lowercases to three bytes from two; offsets must not shift.
        let input = "İ Authorization: Basic c2VjcmV0\nİ Bearer tok-x done";
        let result = sanitize_stderr(input);
        assert_eq!(
            result,
            "İ Authorization: [REDACTED]\nİ Bearer [REDACTED] done"
        );
    }

    #[test]
    fn sanitize_no_credentials() {
        let input = "Copying blob sha256:abc123 done\nWriting manifest";
        let result = sanitize_stderr(input);
        assert_eq!(result, input);
    }

    // ── Formatter tests (spec contract) ───────────────────────────

    #[test]
    fn format_stable_header() {
        let msg = format_pull_error(
            &PullFailureKind::AuthRequired,
            "quay.io/test:latest",
            "unauthorized",
            &PodmanPullError::default(),
        );
        assert!(msg.starts_with("Error: cannot pull baseline image"));
    }

    #[test]
    fn format_echoes_image_ref() {
        let msg = format_pull_error(
            &PullFailureKind::AuthRequired,
            "quay.io/centos-bootc/centos-bootc:stream10",
            "unauthorized",
            &PodmanPullError::default(),
        );
        assert!(msg.contains("Image:  quay.io/centos-bootc/centos-bootc:stream10"));
    }

    #[test]
    fn format_tls_error() {
        let msg = format_pull_error(
            &PullFailureKind::TlsCertError,
            "registry.example.com/image:latest",
            "x509: certificate error",
            &PodmanPullError::default(),
        );
        assert!(msg.contains("Cause:  TLS certificate error"));
        assert!(msg.contains("--base-image"));
        assert!(msg.contains("ca-trust"));
    }

    #[test]
    fn format_auth_error() {
        let msg = format_pull_error(
            &PullFailureKind::AuthRequired,
            "registry.redhat.io/rhel10/rhel-bootc:10.2",
            "unauthorized",
            &PodmanPullError::default(),
        );
        assert!(msg.contains("Cause:  authentication required"));
        assert!(msg.contains("podman login registry.redhat.io"));
    }

    #[test]
    fn format_registry_unreachable() {
        let msg = format_pull_error(
            &PullFailureKind::RegistryUnreachable,
            "quay.io/centos-bootc/centos-bootc:stream10",
            "no such host",
            &PodmanPullError::default(),
        );
        assert!(msg.contains("Cause:  cannot reach registry (quay.io)"));
        assert!(msg.contains("curl -s https://quay.io/v2/"));
    }

    #[test]
    fn format_not_found() {
        let msg = format_pull_error(
            &PullFailureKind::ImageNotFound,
            "quay.io/centos-bootc/centos-bootc:nonexistent",
            "manifest unknown",
            &PodmanPullError::default(),
        );
        assert!(msg.contains("Cause:  image or tag not found"));
        assert!(msg.contains("skopeo list-tags docker://quay.io/centos-bootc/centos-bootc"));
        assert!(
            !msg.contains(
                "skopeo list-tags docker://quay.io/centos-bootc/centos-bootc:nonexistent"
            ),
            "skopeo list-tags must use repo-only ref, not tagged ref"
        );
        assert!(msg.contains("podman search quay.io/centos-bootc/centos-bootc"));
    }

    #[test]
    fn format_unknown_names_how_the_pull_ended() {
        let msg = format_pull_error(
            &PullFailureKind::Unknown,
            "example.com/image:v1",
            "exit status 125",
            &PodmanPullError::default(),
        );
        assert!(
            msg.contains("Cause:  pull failed (exit status 125)"),
            "{msg}"
        );
        assert!(!msg.contains("podman reported:"), "{msg}");
        assert!(msg.contains("podman pull example.com/image:v1"), "{msg}");
    }

    #[test]
    fn format_disconnect_hint_uses_actual_ref() {
        let msg = format_pull_error(
            &PullFailureKind::RegistryUnreachable,
            "quay.io/centos-bootc/centos-bootc:stream10",
            "no such host",
            &PodmanPullError::default(),
        );
        assert!(
            msg.contains("podman save -o baseline.tar quay.io/centos-bootc/centos-bootc:stream10")
        );
        assert!(msg.contains("podman load"));
    }

    #[test]
    fn format_disconnect_hint_on_every_category() {
        for kind in &[
            PullFailureKind::TlsCertError,
            PullFailureKind::AuthRequired,
            PullFailureKind::RegistryUnreachable,
            PullFailureKind::ConnectionLost,
            PullFailureKind::ImageNotFound,
            PullFailureKind::Unknown,
        ] {
            let msg = format_pull_error(
                kind,
                "example.com/img:v1",
                "err",
                &PodmanPullError::default(),
            );
            assert!(msg.contains("Disconnected?"), "missing hint for {kind:?}");
            assert!(msg.contains("podman save"), "missing save for {kind:?}");
        }
    }

    #[test]
    fn unknown_pull_failure_quotes_its_stderr_redacted() {
        let stderr = "Bearer eyJsecret in line one\nline two\nline three";
        let err = ExtractionError::PullFailed {
            image_ref: "quay.io/test:v1".to_string(),
            reason: "exit status 125".to_string(),
        };
        let msg = format_baseline_error(&err, "quay.io/test:v1", stderr);
        assert!(
            msg.contains("Cause:  pull failed (exit status 125)"),
            "{msg}"
        );
        assert_eq!(
            quoted_lines(&msg),
            ["Bearer [REDACTED] in line one", "line two", "line three"],
            "{msg}"
        );
        assert!(!msg.contains("eyJsecret"), "{msg}");
    }

    #[test]
    fn format_auth_leads_with_base_image() {
        let msg = format_pull_error(
            &PullFailureKind::AuthRequired,
            "registry.example.com/img:v1",
            "",
            &PodmanPullError::default(),
        );
        let base_image_pos = msg.find("--base-image").unwrap();
        let login_pos = msg.find("podman login").unwrap();
        assert!(base_image_pos < login_pos);
    }

    #[test]
    fn format_tls_leads_with_base_image() {
        let msg = format_pull_error(
            &PullFailureKind::TlsCertError,
            "registry.example.com/img:v1",
            "",
            &PodmanPullError::default(),
        );
        let base_image_pos = msg.find("--base-image").unwrap();
        let ca_pos = msg.find("ca-trust").unwrap();
        assert!(base_image_pos < ca_pos);
    }

    // ── Resolution error test ────────────────────────────────────

    #[test]
    fn resolution_error_has_examples() {
        let msg = format_resolution_error("os-release missing IMAGE_REF");
        assert!(msg.contains("--base-image"));
        assert!(msg.contains("quay.io/centos-bootc/centos-bootc:stream10"));
        assert!(msg.contains("registry.redhat.io/rhel10/rhel-bootc:10.2"));
        assert!(
            !msg.contains("--no-baseline"),
            "must not reference removed flag"
        );
        assert!(msg.contains("os-release missing IMAGE_REF"));
    }

    // ── Truncation tests ─────────────────────────────────────────

    // ── Helper tests ─────────────────────────────────────────────

    #[test]
    fn registry_from_ref_qualified() {
        assert_eq!(
            registry_from_ref("registry.redhat.io/rhel10/rhel-bootc:10.2"),
            Some("registry.redhat.io")
        );
    }

    #[test]
    fn registry_from_ref_quay() {
        assert_eq!(
            registry_from_ref("quay.io/centos-bootc/centos-bootc:stream10"),
            Some("quay.io")
        );
    }

    #[test]
    fn registry_from_ref_bare() {
        assert_eq!(registry_from_ref("fedora:latest"), None);
    }

    #[test]
    fn registry_from_ref_localhost() {
        assert_eq!(
            registry_from_ref("localhost/myimage:test"),
            Some("localhost")
        );
    }

    #[test]
    fn registry_from_ref_with_port() {
        assert_eq!(
            registry_from_ref("myhost:5000/image:tag"),
            Some("myhost:5000")
        );
    }

    // ── Baseline extraction errors ────────────────────────────────

    const IMG: &str = "quay.io/centos-bootc/centos-bootc:stream10";

    fn container_failed(step: ContainerStep, image_source: ImageSource) -> ExtractionError {
        ExtractionError::ContainerFailed {
            step,
            image_ref: IMG.to_string(),
            image_source,
            reason: "exit status 125".to_string(),
        }
    }

    #[test]
    fn local_image_step_failure_is_not_reported_as_a_pull() {
        for (step, command) in [
            (ContainerStep::Create, "podman create"),
            (ContainerStep::Start, "podman start"),
            (ContainerStep::Exec, "podman exec"),
        ] {
            let err = container_failed(step, ImageSource::Local);
            let msg = format_baseline_error(&err, IMG, "");
            assert!(
                msg.starts_with("Error: cannot use the local baseline image\n"),
                "{step:?}: {msg}"
            );
            assert!(
                msg.contains(&format!("{command} failed")),
                "{step:?}: {msg}"
            );
            assert!(msg.contains("nothing was pulled"), "{step:?}: {msg}");
            assert!(msg.contains("Reason: exit status 125"), "{step:?}: {msg}");
            for pull_hint in ["cannot pull", "registry", "Disconnected?"] {
                assert!(
                    !msg.contains(pull_hint),
                    "{step:?}: local-image failure must not say {pull_hint:?}: {msg}"
                );
            }
        }
    }

    #[test]
    fn pulled_image_step_failure_names_the_step_not_the_pull() {
        let err = container_failed(ContainerStep::Start, ImageSource::Pulled);
        let msg = format_baseline_error(&err, IMG, "");
        assert!(
            msg.starts_with("Error: cannot extract packages from the baseline image\n"),
            "{msg}"
        );
        assert!(msg.contains("podman start failed"), "{msg}");
        assert!(!msg.contains("cannot pull"), "{msg}");
    }

    #[test]
    fn real_pull_failure_still_reports_as_a_pull() {
        let stderr = "Error: initializing source docker://x: pinging container registry \
                      registry.redhat.io: dial tcp: lookup registry.redhat.io: no such host";
        let err = ExtractionError::PullFailed {
            image_ref: IMG.to_string(),
            reason: "exit status 125".to_string(),
        };
        let msg = format_baseline_error(&err, IMG, stderr);
        let error = PodmanPullError::from_stderr(stderr);
        assert_eq!(
            msg,
            format_pull_error(&error.kind(), IMG, "exit status 125", &error)
        );
        assert!(
            msg.starts_with("Error: cannot pull baseline image\n"),
            "{msg}"
        );
    }

    /// Query strings and token response bodies that a failed pull prints,
    /// the first four with each credential twice, then token values
    /// holding JSON escapes, credentials nested inside another form, URL
    /// userinfo with a space, tab, quote or `?` in it, and queries holding
    /// an `@`:
    /// the scrubber and the live pull progress drop every copy, and a pull
    /// failure's message holds none.
    pub(crate) const QUERY_AND_BODY_CREDENTIALS: &[(&str, &str, &[&str])] = &[
        (
            "query token in a Go HTTP error",
            "Get \"https://cdn.example/blob?token=dl-secret-1\": EOF\n\
             Get \"https://cdn.example/blob?token=dl-secret-1\": EOF",
            &["dl-secret-1"],
        ),
        (
            "signed blob URL",
            "Get \"https://cdn.example/blob?X-Amz-Signature=sig-secret&X-Amz-Security-Token=sess-secret\": EOF; \
             retry https://cdn.example/blob?X-Amz-Signature=sig-secret&X-Amz-Security-Token=sess-secret",
            &["sig-secret", "sess-secret"],
        ),
        (
            "token response body, Go-escaped",
            "decoding bearer token (last URL \"https://auth.example/token\", body start \"{\\\"token\\\":\\\"body-secret\\\",\\\"access_token\\\":\\\"body-secret-2\\\",\\\"expires\"): bad",
            &["body-secret", "body-secret-2"],
        ),
        (
            "token response body, plain JSON",
            "body: {\"token\": \"plain-secret\", \"access_token\":\"plain-secret-2\"} and {\"token\":\"plain-secret\"",
            &["plain-secret", "plain-secret-2"],
        ),
        (
            "token value opening with an escaped slash, plain JSON",
            r#"body: {"token":"\/full-secret"}"#,
            &["full-secret"],
        ),
        (
            "token value opening with an escaped slash, Go-escaped",
            r#"body start "{\"token\":\"\\/full-secret\"}": bad"#,
            &["full-secret"],
        ),
        (
            "token value with an escaped slash inside",
            r#"body: {"access_token":"head\/tail-secret"}"#,
            &["head", "tail-secret"],
        ),
        (
            "token value with a Unicode escape",
            r#"body: {"token":"\u0041uni-secret"} start "{\"token\":\"\\u0041uni-secret-2\"}""#,
            &["uni-secret", "uni-secret-2"],
        ),
        (
            "Go-escaped token body cut short",
            r#"body start "{\"token\":\"cut-secret"): bad"#,
            &["cut-secret"],
        ),
        (
            "Authorization header inside a query string",
            "Get https://cdn.example/x?note=Authorization: Basic dXNlcjpwYXNz",
            &["dXNlcjpwYXNz"],
        ),
        (
            "Authorization header inside a token value",
            r#"body: {"token":"Authorization: Basic dXNlcjpwYXNz"}"#,
            &["dXNlcjpwYXNz"],
        ),
        (
            "URL password with a space",
            "Get https://u:two zwords@registry.example/x: denied",
            &["u:two", "zwords"],
        ),
        (
            "URL password with a tab",
            "Get https://u:tab\tzsecret@registry.example/x: denied",
            &["u:tab", "zsecret"],
        ),
        (
            "query after userinfo with a single quote",
            "Get https://u:pa'ss@h/x?sig=query-secret-1",
            &["pa'ss", "query-secret-1"],
        ),
        (
            "query after userinfo with a double quote",
            "Get https://u:pa\"ss@h/x?sig=query-secret-2",
            &["pa\"ss", "query-secret-2"],
        ),
        (
            "query after userinfo with backslashes",
            r"Get https://u:pa\\ss@h/x?sig=query-secret-3",
            &[r"pa\\ss", "query-secret-3"],
        ),
        (
            "query after userinfo with a space",
            "Get https://u:two zwords@h/x?sig=query-secret-4",
            &["u:two", "zwords", "query-secret-4"],
        ),
        (
            "query holding an @, with no path before it",
            "Get https://h?account=u@example.com&token=query-secret-5",
            &["query-secret-5"],
        ),
        (
            "query holding an @, after userinfo with a single quote",
            "Get https://u:pa'ss@h?account=u@example.com&token=query-secret-6",
            &["pa'ss", "query-secret-6"],
        ),
        (
            "URL password with a question mark",
            "Get https://u:pa?zss@registry.example/x: denied",
            &["u:pa", "zss"],
        ),
    ];

    #[test]
    fn sanitize_scrubs_query_strings_and_token_bodies() {
        for (name, input, secrets) in QUERY_AND_BODY_CREDENTIALS {
            let out = sanitize_stderr(input);
            for secret in *secrets {
                assert!(!out.contains(secret), "{name}: {secret:?} survived: {out}");
            }
            assert!(out.contains(REDACTED), "{name}: {out}");
        }
        // The URL up to its query, and the text around it, stay.
        assert_eq!(
            sanitize_stderr("Get \"https://cdn.example/blob?token=x\": EOF"),
            "Get \"https://cdn.example/blob?[REDACTED]\": EOF"
        );
        assert_eq!(
            sanitize_stderr("{\\\"token\\\":\\\"x\\\",\\\"expires_in\\\":60}"),
            "{\\\"token\\\":\\\"[REDACTED]\\\",\\\"expires_in\\\":60}"
        );
        // A JSON escape does not end a token value, plain or Go-escaped.
        assert_eq!(
            sanitize_stderr(r#"{"access_token":"head\/tail-secret","expires_in":60}"#),
            r#"{"access_token":"[REDACTED]","expires_in":60}"#
        );
        assert_eq!(
            sanitize_stderr(r#"{\"token\":\"\\/x\\\"y\",\"expires_in\":60}"#),
            r#"{\"token\":\"[REDACTED]\",\"expires_in\":60}"#
        );
        // A value with no closing quote runs to the end of its line.
        assert_eq!(
            sanitize_stderr("{\"token\":\"cut-secret\nnext line"),
            "{\"token\":\"[REDACTED]\nnext line"
        );
        // One form inside another: every span is found in the original
        // text, so a replacement cannot hide the `Authorization:` keyword.
        assert_eq!(
            sanitize_stderr("https://cdn.example/x?note=Authorization: Basic dXNlcjpwYXNz"),
            "https://cdn.example/x?[REDACTED] [REDACTED]"
        );
        assert_eq!(
            sanitize_stderr(r#"{"token":"Authorization: Basic dXNlcjpwYXNz"}"#),
            r#"{"token":"[REDACTED]"#
        );
        // URL userinfo runs to the `@` across spaces and tabs, never
        // across a line break.
        assert_eq!(
            sanitize_stderr("https://u:two words@registry.example/x"),
            "https://[REDACTED]@registry.example/x"
        );
        assert_eq!(
            sanitize_stderr("https://u:tab\tsecret@registry.example/x"),
            "https://[REDACTED]@registry.example/x"
        );
        assert_eq!(
            sanitize_stderr("Get https://registry.example\nops@corp.example/x"),
            "Get https://registry.example\nops@corp.example/x"
        );
        // A character the userinfo removes does not end the URL before
        // its query.
        for input in [
            "https://u:pa'ss@h/x?sig=query-secret",
            "https://u:pa\"ss@h/x?sig=query-secret",
            r"https://u:pa\\ss@h/x?sig=query-secret",
            "https://u:two words@h/x?sig=query-secret",
        ] {
            assert_eq!(
                sanitize_stderr(input),
                "https://[REDACTED]@h/x?[REDACTED]",
                "{input:?}"
            );
        }
        // An `@` in a query does not hide the query, with no path before
        // it or after a quote in the userinfo, and a bare `?` in a
        // password does not end the userinfo, though the query search then
        // takes the host as well.
        for (input, want) in [
            (
                "https://h?account=u@example.com&token=query-secret",
                "https://[REDACTED]",
            ),
            (
                "https://u:pa'ss@h?account=u@example.com&token=query-secret",
                "https://[REDACTED]",
            ),
            ("https://u:pa?ss@h/x", "https://[REDACTED]"),
            (
                "https://h/x?account=u@example.com&token=query-secret",
                "https://h/x?[REDACTED]",
            ),
        ] {
            assert_eq!(sanitize_stderr(input), want, "{input:?}");
        }
        // The word "token" in prose is not a JSON field.
        assert_eq!(
            sanitize_stderr("error decoding token response"),
            "error decoding token response"
        );
    }

    /// A failed pull's stderr, whatever credential it holds, is quoted
    /// with every credential redacted.
    #[test]
    fn pull_failure_messages_hold_no_stderr_credential() {
        let err = ExtractionError::PullFailed {
            image_ref: IMG.to_string(),
            reason: "exit status 125".to_string(),
        };
        for (name, input, secrets) in QUERY_AND_BODY_CREDENTIALS {
            let msg = format_baseline_error(&err, IMG, input);
            assert!(msg.contains("podman reported:"), "{name}: {msg}");
            for secret in *secrets {
                assert!(!msg.contains(secret), "{name}: {secret:?} survived: {msg}");
            }
        }
    }

    #[test]
    fn other_extraction_errors_are_not_reported_as_a_pull() {
        let err = ExtractionError::PodmanNotFound;
        let msg = format_baseline_error(&err, IMG, "");
        assert!(!msg.contains("cannot pull"), "{msg}");
        assert!(msg.contains("podman is not installed"), "{msg}");
    }
    // ── podman's error in a pull failure ─────────────────────────

    fn pull_failed() -> ExtractionError {
        ExtractionError::PullFailed {
            image_ref: IMG.to_string(),
            reason: "exit status 125".to_string(),
        }
    }

    /// What podman prints before its error on every pull.
    const PROGRESS: &str = "Trying to pull quay.io/centos-bootc/centos-bootc:stream10...\n\
                            Getting image source signatures\n\
                            Checking if image destination supports signatures\n\
                            Copying blob sha256:02b1c6875a6c done\n\
                            Copying config sha256:aabbccddeeff done\n\
                            Writing manifest to image destination";

    /// The lines of `msg` under its `podman reported:` label.
    fn quoted_lines(msg: &str) -> Vec<&str> {
        msg.split_once("  podman reported:\n")
            .map(|(_, rest)| {
                rest.lines()
                    .take_while(|line| line.starts_with("    "))
                    .map(|line| &line[4..])
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn every_class_quotes_podmans_error_under_its_cause() {
        for (kind, error) in [
            (
                PullFailureKind::TlsCertError,
                "Error: initializing source docker://r.example/x:1: pinging container registry r.example: Get \"https://r.example/v2/\": tls: failed to verify certificate: x509: certificate signed by unknown authority",
            ),
            (
                PullFailureKind::AuthRequired,
                "Error: initializing source docker://r.example/x:1: reading manifest 1 in r.example/x: unauthorized: authentication required",
            ),
            (
                PullFailureKind::RegistryUnreachable,
                "Error: initializing source docker://r.example/x:1: pinging container registry r.example: Get \"https://r.example/v2/\": dial tcp: lookup r.example: no such host",
            ),
            (
                PullFailureKind::ConnectionLost,
                "Error: copying system image from manifest list: writing blob: happened during read: unexpected EOF",
            ),
            (
                PullFailureKind::ImageNotFound,
                "Error: initializing source docker://r.example/x:1: reading manifest 1 in r.example/x: manifest unknown",
            ),
            (
                PullFailureKind::Unknown,
                "Error: something completely unexpected happened",
            ),
        ] {
            let stderr = format!("{PROGRESS}\n{error}");
            let msg = format_baseline_error(&pull_failed(), IMG, &stderr);
            assert_eq!(kind_of(&stderr), kind, "{msg}");
            let cause = msg.find("  Cause:  ").expect("cause line");
            let label = msg.find("  podman reported:\n").unwrap_or_else(|| {
                panic!("{kind:?}: no podman text: {msg}");
            });
            assert!(cause < label, "{kind:?}: {msg}");
            assert_eq!(quoted_lines(&msg), [error], "{kind:?}: {msg}");
            for progress in [
                "Copying blob",
                "Getting image source signatures",
                "Trying to pull",
            ] {
                assert!(!msg.contains(progress), "{kind:?}: {progress:?}: {msg}");
            }
        }
    }

    #[test]
    fn the_exit_status_and_the_manual_pull_stay() {
        let msg = format_baseline_error(
            &pull_failed(),
            IMG,
            "Error: something completely unexpected happened",
        );
        assert!(
            msg.contains("Cause:  pull failed (exit status 125)"),
            "{msg}"
        );
        assert!(msg.contains(&format!("    podman pull {IMG}\n")), "{msg}");
    }

    #[test]
    fn a_credential_in_podmans_error_shows_the_mask() {
        let stderr = "Error: initializing source docker://registry.example/x:1: reading manifest 1 in https://user:secret@registry.example/v2/x/manifests/1: unauthorized: authentication required";
        let msg = format_baseline_error(&pull_failed(), IMG, stderr);
        assert!(msg.contains("Cause:  authentication required"), "{msg}");
        assert!(
            msg.contains("https://[REDACTED]@registry.example/v2/x/manifests/1"),
            "{msg}"
        );
        assert!(!msg.contains("secret"), "{msg}");
    }

    #[test]
    fn an_overlong_line_keeps_its_end_and_says_it_was_cut() {
        let long = format!("Error: {} root cause at the end", "x".repeat(500));
        let msg = format_baseline_error(&pull_failed(), IMG, &long);
        let lines = quoted_lines(&msg);
        assert_eq!(lines.len(), 1, "{msg}");
        assert_eq!(lines[0].chars().count(), PULL_ERROR_EXCERPT_WIDTH, "{msg}");
        assert!(lines[0].starts_with(PULL_ERROR_CUT_MARKER), "{msg}");
        assert!(lines[0].ends_with("root cause at the end"), "{msg}");
        // A line at the bound is not cut.
        let fits = format!("Error: {}", "y".repeat(PULL_ERROR_EXCERPT_WIDTH - 7));
        let msg = format_baseline_error(&pull_failed(), IMG, &fits);
        assert_eq!(quoted_lines(&msg), [fits.as_str()], "{msg}");
    }

    #[test]
    fn more_error_lines_than_the_bound_show_the_last_ones() {
        let stderr = format!("{PROGRESS}\nError: one\ntwo\nthree\nfour");
        let msg = format_baseline_error(&pull_failed(), IMG, &stderr);
        assert_eq!(quoted_lines(&msg), ["two", "three", "four"], "{msg}");
        assert_eq!(PULL_ERROR_EXCERPT_LINES, 3);
    }

    #[test]
    fn a_warning_before_the_error_is_not_quoted() {
        let stderr = "WARN[0000] Failed to decode the keys [\"storage.options.x\"]\n\
                      Trying to pull r.example/x:1...\n\
                      Error: something completely unexpected happened";
        let msg = format_baseline_error(&pull_failed(), IMG, stderr);
        assert_eq!(
            quoted_lines(&msg),
            ["Error: something completely unexpected happened"],
            "{msg}"
        );
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        let stderr = "Error: bad \x1b[31mred\x1b[0m \x07bell \x08back \u{9b}31m c1 \x1b]0;title\x07 \ttab\x7f";
        let msg = format_baseline_error(&pull_failed(), IMG, stderr);
        assert!(!msg.chars().any(|c| c.is_control() && c != '\n'), "{msg:?}");
        let lines = quoted_lines(&msg);
        assert_eq!(lines.len(), 1, "{msg:?}");
        assert!(lines[0].contains("red"), "{msg:?}");
        assert!(!lines[0].contains("title"), "{msg:?}");
    }

    /// Podman lines that put a control character in or before a
    /// credential, each with the secrets that must never be shown. A
    /// control inside a value would split it if it became a space before
    /// redaction; one inside a keyword hides the value from a scrubber
    /// that runs only before the control becomes a space.
    pub(crate) const CONTROL_SPLIT_CREDENTIALS: &[(&str, &str, &[&str])] = &[
        (
            "bearer value",
            "Error: Bearer tokpartA\x07tokpartB rejected",
            &["tokpartA", "tokpartB"],
        ),
        (
            "bearer keyword",
            "Error: Bearer\x07tokpartC rejected",
            &["tokpartC"],
        ),
        (
            "query value",
            "Error: Get \"https://cdn.example/blob?sig=qpartA\u{9b}qpartB\": EOF",
            &["qpartA", "qpartB"],
        ),
        (
            "userinfo",
            "Error: https://ops:pwpartA\x7fpwpartB@registry.example/v2/: unauthorized",
            &["pwpartA", "pwpartB"],
        ),
    ];

    #[test]
    fn a_control_character_neither_splits_nor_hides_a_credential() {
        for (name, input, secrets) in CONTROL_SPLIT_CREDENTIALS {
            let msg = format_baseline_error(&pull_failed(), IMG, input);
            assert!(msg.contains(REDACTED), "{name}: {msg:?}");
            for secret in *secrets {
                assert!(!msg.contains(secret), "{name}: {secret:?}: {msg:?}");
            }
        }
    }

    #[test]
    fn direction_controls_never_reach_the_terminal() {
        let stderr = "Error: bad \u{202a}a\u{202b}b\u{202c}c\u{202d}d\u{202e}e\u{2066}f\u{2067}g\u{2068}h\u{2069}i";
        let msg = format_baseline_error(&pull_failed(), IMG, stderr);
        let lines = quoted_lines(&msg);
        assert_eq!(lines, ["Error: bad  a b c d e f g h i"], "{msg:?}");
    }

    // ── A dropped connection is a network failure ─────────────────

    /// The error from a real-host pull of 2026-12-07, as podman printed it
    /// before redaction, with a signed CDN query of the form a registry CDN
    /// sends. The query's bytes are random; these hold `403`.
    const CDN_EOF: &str = "Error: unable to copy from source docker://registry.redhat.io/rhel9/rhel-bootc:latest: copying system image from manifest list: writing blob: storing blob to file \"/var/tmp/container_images_storage1696102921/6\": happened during read: unexpected EOF (while reconnecting: Get \"https://cdn01.quay.io/quayio-production-s3/sha256/02/02b1c6875a6ca74619bc06e203af546702f68e48cbc516e93e49a87ae8c1dfdb?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Date=20261207T144810Z&X-Amz-Expires=600&X-Amz-Signature=9f4031c2&cf_expiry=1765119490&username=ops\": EOF)";

    #[test]
    fn a_dropped_connection_is_not_an_auth_failure() {
        for stderr in [
            CDN_EOF,
            // containers/image docker/body_reader.go wraps a reconnect failure.
            "Error: writing blob: happened during read: unexpected EOF (while reconnecting: Get \"https://cdn.example/blob\": EOF)",
            // A read the peer reset (syscall ECONNRESET).
            "Error: copying system image from manifest list: writing blob: happened during read: read tcp 10.0.0.5:51234->104.18.1.1:443: read: connection reset by peer",
            // A write the peer closed (syscall EPIPE).
            "Error: initializing source docker://r.example/x:1: Get \"https://r.example/v2/\": write tcp 10.0.0.5:51234->104.18.1.1:443: write: broken pipe",
            // A Go url.Error for a request the server closed: `Get "<url>": EOF`.
            "Error: initializing source docker://r.example/x:1: reading manifest 1 in r.example/x: Get \"https://r.example/v2/x/manifests/1\": EOF",
        ] {
            assert_eq!(kind_of(stderr), PullFailureKind::ConnectionLost, "{stderr}");
            let msg = format_baseline_error(&pull_failed(), IMG, &format!("{PROGRESS}\n{stderr}"));
            assert!(msg.contains("connection to the registry"), "{msg}");
            assert!(!msg.contains("authentication required"), "{msg}");
        }
    }

    #[test]
    fn a_status_code_in_a_digest_or_query_is_not_a_status() {
        // A digest's hex holding 403 or 404, and a query holding them,
        // are not HTTP statuses.
        for stderr in [
            "Error: reading blob sha256:aa403bb404cc: something completely unexpected happened",
            "Error: Get \"https://cdn.example/b?sig=x403y&login=1\": something completely unexpected happened",
        ] {
            assert_eq!(kind_of(stderr), PullFailureKind::Unknown, "{stderr}");
        }
        // A status podman prints still classifies.
        for (stderr, kind) in [
            (
                "Error: reading manifest 1 in r.example/x: StatusCode: 403, \"<html>\"",
                PullFailureKind::AuthRequired,
            ),
            (
                "Error: fetching blob: received unexpected HTTP status: 403 Forbidden",
                PullFailureKind::AuthRequired,
            ),
            (
                "Error: fetching blob: received unexpected HTTP status: 404 Not Found",
                PullFailureKind::ImageNotFound,
            ),
        ] {
            assert_eq!(kind_of(stderr), kind, "{stderr}");
        }
    }
}
