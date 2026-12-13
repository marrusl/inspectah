//! Literal text in Markdown: a host value rendered as an inline code span
//! that no Markdown reader can reinterpret.
//!
//! Inside a code span, HTML, links, images, emphasis and backslash escapes
//! are all literal (CommonMark § Code spans), so a value only has to be
//! kept from ending the span, the line, or a table cell:
//!
//! - control characters other than tab, and U+2028 and U+2029, become
//!   `\u{..}` escapes, so no value can end a line, a table row or a list
//!   item, and so do the bidi and invisible format characters the comment
//!   escaper lists, so no value can reorder or hide what a reader sees;
//! - the fence is one backtick longer than the longest backtick run in the
//!   value, so an embedded run cannot close it;
//! - in a table cell, `|` becomes `\|`. GFM splits a row into cells before
//!   inline parsing, honors that escape inside a code span, then removes
//!   the backslash (cmark-gfm `table.c`, `unescape_pipes`). That removal
//!   pairs each backslash with the byte after it, so a backslash
//!   immediately before a `|` in the value is written `\u{5c}`; no other
//!   backslash changes, and none is doubled, because inside a code span
//!   one is already literal.
//!
//! An empty value renders as the fixed text `(empty)`.

use super::comment::needs_escape;

/// What an empty value renders as.
const EMPTY: &str = "(empty)";

/// A host value as literal text, the escaping every surface shares:
/// control characters other than tab, U+2028 and U+2029, and the bidi and
/// invisible format characters, as `\u{..}` escapes, and `(empty)` for
/// "". No fence and no pipe escape; the HTML
/// report prints this through MiniJinja's autoescape.
pub fn literal_text(value: &str) -> String {
    if value.is_empty() {
        EMPTY.to_string()
    } else {
        escape_line_breaking(value)
    }
}

/// Inline code span per spec § 5.5 "Literal text"; `(empty)` for "".
pub fn md_code(value: &str) -> String {
    let escaped = literal_text(value);
    if value.is_empty() {
        return escaped;
    }
    let longest_run = escaped.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest_run + 1);
    // CommonMark strips one space from each end of a span whose content
    // begins and ends with a space and is not all spaces; padding both
    // ends keeps such a value, and one that begins or ends with a
    // backtick, exactly as it is.
    let all_spaces = escaped.chars().all(|c| c == ' ');
    let pad =
        !all_spaces && (longest_run > 0 || (escaped.starts_with(' ') && escaped.ends_with(' ')));
    if pad {
        format!("{fence} {escaped} {fence}")
    } else {
        format!("{fence}{escaped}{fence}")
    }
}

/// As [`md_code`], with `|` written `\|` for a GFM table cell.
///
/// A backslash immediately before a `|` is written `\u{5c}`, the same
/// escape [`md_code`] uses for control characters. GFM's pipe unescaping
/// pairs each backslash with the byte after it and removes only the
/// backslash of an unpaired `\|` (cmark-gfm `table.c` and comrak
/// `parser/table.rs`, `unescape_pipes`), so no run of backslashes before
/// `\|` reads back as a backslash followed by a pipe.
pub fn md_code_cell(value: &str) -> String {
    /// The escape for a backslash that sits before a pipe.
    const BACKSLASH_ESCAPE: &str = "\\u{5c}";

    let mut kept = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'|') {
            kept.push_str(BACKSLASH_ESCAPE);
        } else {
            kept.push(c);
        }
    }
    md_code(&kept).replace('|', "\\|")
}

/// Multi-line host text, such as a config file's diff, with every
/// character [`literal_text`] escapes written the same way except the
/// newline, which stays as it is so the text keeps its lines.
///
/// For text shown on several lines: a Markdown fenced block, or an HTML
/// page, where a newline outside `<pre>` displays as a space. A carriage
/// return is still escaped, so a CRLF line shows its `\u{d}`. No `(empty)`
/// for "", no fence and no pipe escape.
pub fn multiline_text(value: &str) -> String {
    value
        .split('\n')
        .map(escape_line_breaking)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The shortest fence CommonMark allows for a fenced code block.
const MIN_FENCE: usize = 3;

/// Multi-line host text as a Markdown fenced code block: the opening
/// fence with its `info` string, the text through [`multiline_text`], and
/// the closing fence, one line each.
///
/// The fence is three backticks, or one longer than the longest backtick
/// run in the text. A closing fence must be at least as long as the
/// opening one (CommonMark § Fenced code blocks), so no line of the text,
/// a line of three backticks included, can close the block early.
pub fn md_fenced_block(info: &str, text: &str) -> [String; 3] {
    let escaped = multiline_text(text);
    let longest_run = escaped.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest_run + 1).max(MIN_FENCE));
    [format!("{fence}{info}"), escaped, fence]
}

/// Escape every character that could end a line or disguise the text:
/// the set `comment::needs_escape` lists, that is control characters
/// other than tab, the Unicode line and paragraph separators, and the
/// bidi and invisible format characters, whose raw form would let a
/// reader see text the value does not hold. The zero-width joiner and
/// non-joiner are kept, as in comments.
fn escape_line_breaking(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if needs_escape(c) {
                format!("\\u{{{:x}}}", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md_code_renders_values_literally() {
        let cases = [
            ("plain", "vm.swappiness", "`vm.swappiness`"),
            ("empty", "", "(empty)"),
            ("newline", "a\nb", "`a\\u{a}b`"),
            ("line separator", "a\u{2028}b", "`a\\u{2028}b`"),
            ("paragraph separator", "a\u{2029}b", "`a\\u{2029}b`"),
            ("NUL", "a\0b", "`a\\u{0}b`"),
            ("carriage return", "a\rb", "`a\\u{d}b`"),
            ("DEL", "a\u{7f}b", "`a\\u{7f}b`"),
            ("tab kept", "32768\t60999", "`32768\t60999`"),
            ("three backticks", "a```b", "```` a```b ````"),
            ("leading backtick", "`a", "`` `a ``"),
            ("pipe unchanged", "|/usr/lib/x %P", "`|/usr/lib/x %P`"),
            ("backslash not doubled", "a\\b", "`a\\b`"),
            ("html stays literal", "<img src=x>", "`<img src=x>`"),
            ("space at both ends", " x ", "`  x  `"),
            ("all spaces", "  ", "`  `"),
        ];
        for (name, value, expected) in cases {
            assert_eq!(md_code(value), expected, "{name}");
        }
    }

    /// The escaping every surface shares: line breaks, bidi and invisible
    /// format characters (not the joiners) and `(empty)`, with no fence and
    /// no pipe escape.
    #[test]
    fn literal_text_escapes_line_breaks_and_hidden_characters() {
        let cases = [
            ("plain", "vm.swappiness", "vm.swappiness"),
            ("empty", "", "(empty)"),
            ("newline", "a\nb", "a\\u{a}b"),
            ("line separator", "a\u{2028}b", "a\\u{2028}b"),
            ("tab kept", "32768\t60999", "32768\t60999"),
            ("backticks kept", "a```b", "a```b"),
            ("pipe kept", "a|b", "a|b"),
            ("html stays as written", "<img src=x>", "<img src=x>"),
            (
                "bidi override",
                "a\u{202e}cba\u{202c}",
                "a\\u{202e}cba\\u{202c}",
            ),
            ("isolate", "a\u{2066}b\u{2069}", "a\\u{2066}b\\u{2069}"),
            ("zero-width space", "a\u{200b}b", "a\\u{200b}b"),
            ("byte-order mark", "\u{feff}a", "\\u{feff}a"),
            ("soft hyphen", "a\u{ad}b", "a\\u{ad}b"),
            ("arabic letter mark", "a\u{61c}b", "a\\u{61c}b"),
            ("next line", "a\u{85}b", "a\\u{85}b"),
            ("non-joiner kept", "a\u{200c}b", "a\u{200c}b"),
            (
                "joiner kept",
                "\u{1f469}\u{200d}\u{1f4bb}",
                "\u{1f469}\u{200d}\u{1f4bb}",
            ),
            ("neighbour kept", "a\u{2065}b", "a\u{2065}b"),
        ];
        for (name, value, expected) in cases {
            assert_eq!(literal_text(value), expected, "{name}");
        }
    }

    /// Every hidden character is escaped as [`literal_text`] escapes it;
    /// the newline is kept.
    #[test]
    fn multiline_text_keeps_newlines_only() {
        let cases = [
            ("plain", "a\nb", "a\nb"),
            ("empty", "", ""),
            ("carriage return", "a\r\nb", "a\\u{d}\nb"),
            ("bidi override", "a\n\u{202e}b", "a\n\\u{202e}b"),
            ("line separator", "a\u{2028}b", "a\\u{2028}b"),
            ("tab kept", "a\tb", "a\tb"),
            ("joiner kept", "a\u{200d}b", "a\u{200d}b"),
        ];
        for (name, value, expected) in cases {
            assert_eq!(multiline_text(value), expected, "{name}");
        }
    }

    /// The fence outgrows every backtick run in the text, and the text is
    /// escaped as [`multiline_text`] escapes it.
    #[test]
    fn md_fenced_block_fence_outgrows_the_text() {
        let cases = [
            ("plain", "-a\n+b", "```diff", "-a\n+b", "```"),
            ("one backtick", "+`x`", "```diff", "+`x`", "```"),
            (
                "three backticks",
                " ```\n+x",
                "````diff",
                " ```\n+x",
                "````",
            ),
            ("five backticks", "+`````", "``````diff", "+`````", "``````"),
            (
                "bidi override",
                "+a\u{202e}b",
                "```diff",
                "+a\\u{202e}b",
                "```",
            ),
        ];
        for (name, text, open, body, close) in cases {
            assert_eq!(
                md_fenced_block("diff", text),
                [open.to_string(), body.to_string(), close.to_string()],
                "{name}"
            );
        }
    }

    #[test]
    fn md_code_cell_escapes_only_the_pipe() {
        let cases = [
            ("pipe", "|/usr/lib/x %P", "`\\|/usr/lib/x %P`"),
            ("two pipes", "a|b|c", "`a\\|b\\|c`"),
            ("backslash before pipe", "a\\|b", "`a\\u{5c}\\|b`"),
            ("two backslashes before pipe", "a\\\\|b", "`a\\\\u{5c}\\|b`"),
            ("backslash not doubled", "a\\b", "`a\\b`"),
            ("empty", "", "(empty)"),
            ("newline", "a\nb", "`a\\u{a}b`"),
        ];
        for (name, value, expected) in cases {
            assert_eq!(md_code_cell(value), expected, "{name}");
        }
    }
}
