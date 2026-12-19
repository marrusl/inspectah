//! What an export tells the operator beyond the tarball itself.
//!
//! Every entry carries a [`ExportWarningKind`], so a consumer never infers
//! severity from the wording. The fields are private, and producers build
//! entries through the three constructors, [`ExportWarning::failure`],
//! [`ExportWarning::notice`] and [`ExportWarning::notice_message`], each of
//! which names the kind. `Deserialize` is derived so a test can parse the
//! header back, which is the one other way to make an entry.
//!
//! The web route serializes the list into the `x-export-warnings` response
//! header as `[{"kind":"failure","text":"..."}, ...]`. An entry built from
//! an [`ExportMessage`] has no `text`: its catalog key and typed fields sit
//! flat beside `kind`, as in
//! `{"kind":"notice","key":"image_holds_kept_ssh_keys","users":2}`.

use serde::{Deserialize, Serialize};

/// How serious an export warning is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportWarningKind {
    /// Something the operator asked for is not in the export: a staged RPM
    /// that could not be verified, for example.
    Failure,
    /// The export is what the operator asked for, and this is worth
    /// knowing about it: packages it leaves out by default, for example.
    Notice,
}

impl ExportWarningKind {
    /// The label the CLI prints before an entry's text: `Failure` or
    /// `Notice`, capitalized like the `Warning:` and `Error:` lines it
    /// prints on the same stream.
    fn label(self) -> &'static str {
        match self {
            Self::Failure => "Failure",
            Self::Notice => "Notice",
        }
    }
}

/// An export warning whose sentence is in the catalog: `key` picks the
/// entry, the fields fill it. Serialized flat beside `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "key")]
pub enum ExportMessage {
    /// The image holds kept SSH keys for `users` local users.
    #[serde(rename = "image_holds_kept_ssh_keys")]
    ImageHoldsKeptSshKeys {
        /// How many local users' kept keys the image writes.
        users: usize,
    },
}

/// What an entry says: English text, or a catalog message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum WarningBody {
    Text { text: String },
    Message(ExportMessage),
}

/// One entry of an export's warnings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportWarning {
    kind: ExportWarningKind,
    #[serde(flatten)]
    body: WarningBody,
}

impl ExportWarning {
    /// Something the operator asked for is missing from the export.
    pub fn failure(text: impl Into<String>) -> Self {
        Self {
            kind: ExportWarningKind::Failure,
            body: WarningBody::Text { text: text.into() },
        }
    }

    /// Something worth knowing about an export that is otherwise as asked.
    pub fn notice(text: impl Into<String>) -> Self {
        Self {
            kind: ExportWarningKind::Notice,
            body: WarningBody::Text { text: text.into() },
        }
    }

    /// A notice whose sentence is the catalog's for `message`.
    pub fn notice_message(message: ExportMessage) -> Self {
        Self {
            kind: ExportWarningKind::Notice,
            body: WarningBody::Message(message),
        }
    }

    /// This entry's kind.
    pub fn kind(&self) -> ExportWarningKind {
        self.kind
    }

    /// This entry's text, for display; `None` for a catalog message.
    pub fn text(&self) -> Option<&str> {
        match &self.body {
            WarningBody::Text { text } => Some(text),
            WarningBody::Message(_) => None,
        }
    }

    /// This entry's catalog message; `None` for a text entry.
    pub fn message(&self) -> Option<&ExportMessage> {
        match &self.body {
            WarningBody::Text { .. } => None,
            WarningBody::Message(message) => Some(message),
        }
    }
}

/// `Notice: <text>` or `Failure: <text>`, as the CLI prints an entry on
/// stderr, with a catalog message's sentence as its text. The label comes
/// from the kind, never from the text.
impl std::fmt::Display for ExportWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.body {
            WarningBody::Text { text } => write!(f, "{}: {text}", self.kind.label()),
            WarningBody::Message(message) => write!(
                f,
                "{}: {}",
                self.kind.label(),
                inspectah_core::catalog::sentence(message)
            ),
        }
    }
}

/// Reduce a package id to the bytes a staged filename may carry, mapping
/// everything else to `_`.
///
/// The id comes from a scanned snapshot and the warning built from it ends
/// up in an HTTP response header, where a newline is header injection.
/// Mapping every other byte makes the result printable ASCII by
/// construction, rather than leaving the header boundary to check.
fn sanitize_package_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '~' | '^' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// [`sanitize_package_id`], then cut to at most `max` bytes, ending in
/// `...` when cut, for a snapshot-chosen name bound for the warnings
/// header.
pub fn sanitize_bounded(id: &str, max: usize) -> String {
    const ELLIPSIS: &str = "...";
    let mut id = sanitize_package_id(id);
    if id.len() > max {
        // Sanitized ids are ASCII, so any byte index is a char boundary.
        id.truncate(max - ELLIPSIS.len());
        id.push_str(ELLIPSIS);
    }
    id
}

/// A host value bound for the warnings header that may be a path or a
/// host name: a control character (a newline would be header injection)
/// or a non-ASCII one becomes `?`, which `HeaderValue` would otherwise
/// refuse, and it is cut to at most `max` bytes, ending in `...` when cut.
/// Unlike [`sanitize_bounded`] it keeps `/` and spaces, so a path still
/// reads as one.
pub fn header_value(value: &str, max: usize) -> String {
    const ELLIPSIS: &str = "...";
    let clean: String = value
        .chars()
        .map(|c| {
            if c.is_control() || !c.is_ascii() {
                '?'
            } else {
                c
            }
        })
        .collect();
    if clean.len() <= max {
        return clean;
    }
    // ASCII by construction, so any byte index is a char boundary.
    format!("{}{ELLIPSIS}", &clean[..max - ELLIPSIS.len()])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CLI line for each kind: the label is the kind's, whatever the
    /// text says.
    #[test]
    fn display_labels_each_entry_by_its_kind() {
        assert_eq!(ExportWarning::notice("a").to_string(), "Notice: a");
        assert_eq!(
            ExportWarning::failure("Notice: b").to_string(),
            "Failure: Notice: b"
        );
    }

    /// The render fixture the core catalog tests and the UI both read.
    const RENDER_FIXTURE: &str =
        include_str!("../../web/ui/src/__tests__/fixtures/contract/catalog-render.json");

    /// The one keyed message, with the count the fixture uses.
    const KEPT_KEYS: ExportMessage = ExportMessage::ImageHoldsKeptSshKeys { users: 2 };

    /// The message's `key` is its catalog key, and the catalog has a
    /// label for it.
    #[test]
    fn export_message_key_is_the_catalog_key() {
        let value = serde_json::to_value(KEPT_KEYS).expect("serializes");
        assert_eq!(value["key"], "image_holds_kept_ssh_keys");
        assert!(inspectah_core::catalog::label("image_holds_kept_ssh_keys").is_some());
    }

    /// The fixture's case is this message as serialized, and the catalog
    /// renders the variant to the fixture's sentence.
    #[test]
    fn export_message_matches_the_render_fixture() {
        let fixture: serde_json::Value =
            serde_json::from_str(RENDER_FIXTURE).expect("the fixture parses");
        let case = fixture["sentences"]
            .as_array()
            .expect("a sentences list")
            .iter()
            .find(|c| c["message"]["key"] == "image_holds_kept_ssh_keys")
            .expect("a fixture case for image_holds_kept_ssh_keys");
        assert_eq!(
            serde_json::to_value(KEPT_KEYS).expect("serializes"),
            case["message"]
        );
        assert_eq!(
            inspectah_core::catalog::sentence(&KEPT_KEYS),
            case["sentence"].as_str().expect("a sentence")
        );
    }

    /// A keyed entry is flat beside `kind`, carries no `text`, parses
    /// back equal, and prints its catalog sentence.
    #[test]
    fn keyed_entry_serializes_flat() {
        let entry = ExportWarning::notice_message(KEPT_KEYS);
        let json = serde_json::to_string(&entry).expect("serializes");
        assert_eq!(
            json,
            r#"{"kind":"notice","key":"image_holds_kept_ssh_keys","users":2}"#
        );
        let back: ExportWarning = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, entry);
        assert_eq!(back.message(), Some(&KEPT_KEYS));
        assert_eq!(back.text(), None);
        assert_eq!(
            entry.to_string(),
            format!("Notice: {}", inspectah_core::catalog::sentence(&KEPT_KEYS))
        );
        assert_eq!(
            entry.to_string(),
            "Notice: The image contains SSH keys kept by this scan for 2 of its local \
             users: their holders can log in to every machine built from it. Build only \
             test machines from this image."
        );

        // A text entry is unchanged on the wire and has no message.
        let text = ExportWarning::notice("a");
        assert_eq!(
            serde_json::to_string(&text).expect("serializes"),
            r#"{"kind":"notice","text":"a"}"#
        );
        assert_eq!(text.text(), Some("a"));
        assert_eq!(text.message(), None);
    }

    /// A path keeps its slashes; control and non-ASCII characters become
    /// `?`; a long value is cut and marked.
    #[test]
    fn header_value_table() {
        let cases: &[(&str, &str)] = &[
            ("/etc/app.conf", "/etc/app.conf"),
            ("/etc/a\r\nX-Evil: 1", "/etc/a??X-Evil: 1"),
            ("/etc/\u{7f}\u{e9}", "/etc/??"),
            ("/etc/abcdefghijklmnopqrstu", "/etc/abcdefghijkl..."),
        ];
        for (input, want) in cases {
            assert_eq!(header_value(input, 20), *want, "{input:?}");
        }
    }

    /// Every byte class the export's warnings can carry.
    ///
    /// The id comes from a scanned snapshot and the warning built from
    /// it ends up in an HTTP response header.
    #[test]
    fn sanitize_package_id_table() {
        let cases: &[(&str, &str)] = &[
            ("epel-release.noarch", "epel-release.noarch"),
            ("libstdc++-devel.x86_64", "libstdc++-devel.x86_64"),
            ("foo~rc1^git1.noarch", "foo~rc1^git1.noarch"),
            // The header-injection shape, and the two bytes that carry it.
            ("evil\r\nX-Evil: 1.noarch", "evil__X-Evil__1.noarch"),
            // DEL is the one `serde_json::to_string` does not escape on
            // the way into the response header, so this row is not
            // redundant with that layer -- it is the only thing keeping
            // a byte `HeaderValue` rejects out of the value.
            ("evil\u{7f}.noarch", "evil_.noarch"),
            // Non-ASCII: serde_json emits these raw, and a header value
            // may not hold them. One `_` per *char*, not per byte:
            // '\u{20ac}' is three bytes and becomes one underscore.
            // `validate_staged_name` next door scans bytes, so the two
            // do not agree on granularity -- which does not matter for
            // either one's purpose, but is worth a reader knowing before
            // they assume it does.
            ("\u{03c0}kg.noarch", "_kg.noarch"),
            ("a\u{20ac}b.noarch", "a_b.noarch"),
            ("evil$(id).noarch", "evil__id_.noarch"),
            ("", ""),
        ];
        for (input, want) in cases {
            assert_eq!(sanitize_package_id(input), *want, "{input:?}");
        }
    }
}
