//! What to replace of the value after a credential key when the value is a
//! variable or a command (`PASSWORD=${PW}`, `PASSWORD=$(pass show db)`), or
//! the header of a YAML block scalar (`password: |`).

use crate::redaction::engine::{is_kernel_cmdline, note_searched_bytes};
use crate::redaction::patterns::{COMMAND_MAX, joined_line_before, value_runs_to_line_end};
use inspectah_core::redaction::{is_block_scalar_header, variable_len};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// What can stand between the value and the whitespace after it: the end of
/// a string, a list or a command around the assignment.
const CLOSING: &[char] = &['"', '\'', '`', ',', ';', ')', ']', '}'];

/// A command that only reads one file, `$(cat PATH)` or `$(< PATH)`.
static FILE_READ: LazyLock<Regex> = LazyLock::new(|| {
    let path = r"(?:[\w./~@+]|\$\w+|\$\{\w+\})(?:[\w./~@+-]|\$\w+|\$\{\w+\})*";
    Regex::new(&format!(
        r#"^(?-u:\$\((?:cat[ \t]+|<[ \t]*)(?:{path}|"{path}"|'{path}')[ \t]*\))"#
    ))
    .expect("the file read pattern compiles")
});

/// What to replace of the value that a pattern found at `value`, after a
/// key and its `=` or `:`, or `None` when it holds no credential.
///
/// - A variable ([`variable_len`]) or a [`FILE_READ`] that is the whole
///   value stays, unless the format takes it as written.
/// - Any other command that closes on its line goes whole, and only it: a
///   password in it (`$(mysql -phunter2)`) has no key of its own to be
///   found by, and `$(mysql` alone leaves a script that does not parse.
/// - The header of a YAML block scalar stays, and the block after it goes
///   ([`block_scalar_text`]).
/// - Any other value goes as the pattern found it.
pub(crate) fn credential_part(
    content: &str,
    path: Option<&str>,
    value: Range<usize>,
) -> Option<Range<usize>> {
    let (before, rest) = content.split_at(value.start);
    if before.ends_with([' ', '\t'])
        && before.trim_end_matches([' ', '\t']).ends_with(':')
        && is_block_scalar_header(rest)
    {
        return block_scalar_text(content, value.start);
    }
    // A pattern can leave the opening quote out of the value.
    let unquoted = before.strip_suffix('"').unwrap_or(before);
    let quoted = rest.starts_with('"') || unquoted.len() < before.len();
    let start = match open_variable(before) {
        Some(start) => start,
        None if unquoted.trim_end_matches([' ', '\t']).ends_with(['=', ':']) => {
            value.start + usize::from(rest.starts_with('"'))
        }
        None => return Some(value),
    };
    let text = &content[start..];
    if !text.starts_with(['$', '`']) || is_kernel_cmdline(path) {
        return Some(value);
    }
    let near = &text[..text.floor_char_boundary(COMMAND_MAX)];
    note_searched_bytes(near.len());
    let spared = variable_len(near).or_else(|| FILE_READ.find(near).map(|read| read.end()));
    let Some(len) = spared.or_else(|| command_len(near)) else {
        return Some(value);
    };
    let end = start + len;
    let after = &content[end..];
    let is_whole = (!quoted || after.starts_with('"'))
        && after
            .trim_start_matches(CLOSING)
            .chars()
            .next()
            .is_none_or(char::is_whitespace)
        && content
            .get(end..value.end)
            .is_none_or(|left| left.trim_start_matches(CLOSING).is_empty());
    if is_whole && spared.is_some() && !is_read_as_written(content, path, value.start) {
        return None;
    }
    if text.starts_with("${") {
        return Some(value);
    }
    if is_whole {
        return Some(start..end);
    }
    // The rest of the word goes too, and of the string if the value has its
    // opening quote.
    let word = after.find(char::is_whitespace).unwrap_or(after.len());
    let string = if rest.starts_with('"') {
        closing_len(&near[len..], 0, vec![b'"'])
    } else {
        None
    };
    let end = value.end.max(end + word.max(string.unwrap_or(0)));
    // The quote that closes the value stays where the one that opens it does.
    if unquoted.len() < before.len() && &content[value.end..end] == "\"" {
        return Some(value);
    }
    Some(value.start..end)
}

/// The text of the block scalar whose header is at `header`, without the
/// indentation of its first line or the line break after its last: the lines
/// indented deeper than the key, and the blank ones between them. `None` when
/// there are none.
fn block_scalar_text(content: &str, header: usize) -> Option<Range<usize>> {
    let key_line = content[..header]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let key = &content[key_line..header];
    let key_column = key.len() - key.trim_start_matches([' ', '\t', '-']).len();
    let mut at = header + content[header..].find('\n')? + 1;
    let mut block: Option<Range<usize>> = None;
    for line in content[at..].split_inclusive('\n') {
        let indent = line.len() - line.trim_start().len();
        let text = line.trim();
        if !text.is_empty() {
            if indent <= key_column {
                break;
            }
            let start = at + indent;
            block = Some(block.map_or(start, |block| block.start)..start + text.len());
        }
        at += line.len();
    }
    block
}

/// Where the `${` is when `before` ends in `${NAME:`: in `${PASSWORD:?not
/// set}` the patterns read a key, a `:` and a value.
fn open_variable(before: &str) -> Option<usize> {
    before
        .strip_suffix(':')?
        .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_')
        .strip_suffix("${")
        .map(str::len)
}

/// The length of the command that opens `text`, in backticks or `$(...)`,
/// to the `)` that pairs with it by the shell's quoting. `None` when it
/// does not close on its line.
fn command_len(text: &str) -> Option<usize> {
    (text.starts_with('`') || text.starts_with("$(")).then(|| closing_len(text, 1, Vec::new()))?
}

/// The length of `text` to the end of the command that opens it, or of the
/// string it is in, read from `at`. `open` is what closes each string and
/// parenthesis open there.
fn closing_len(text: &str, mut at: usize, mut open: Vec<u8>) -> Option<usize> {
    let bytes = text.as_bytes();
    let in_backticks = open.is_empty() && text.starts_with('`');
    loop {
        let byte = *bytes.get(at)?;
        let in_string = open.last() == Some(&b'"');
        match byte {
            b'\r' | b'\n' => return None,
            b'\\' => at += 1,
            b'`' if in_backticks => return Some(at + 1),
            _ if in_backticks => {}
            b'\'' if !in_string => at += 1 + bytes[at + 1..].iter().position(|b| *b == b'\'')?,
            b'"' if in_string => {
                open.pop();
                if open.is_empty() {
                    return Some(at + 1);
                }
            }
            b'"' => open.push(b'"'),
            b'(' if !in_string || text[..at].ends_with('$') => open.push(b')'),
            b')' if !in_string => {
                open.pop();
                if open.is_empty() {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
        at += 1;
    }
}

/// Whether the format expands nothing in the value at `value`, so that
/// `${hunter2}` can be a password: after a key that opens its line in an
/// INI-style file or a crontab, and in systemd's `Environment=`.
fn is_read_as_written(content: &str, path: Option<&str>, value: usize) -> bool {
    let line = joined_line_before(content, value);
    let key = line.trim_start().trim_end_matches([' ', '\t', '=', ':']);
    (path.is_some_and(value_runs_to_line_end) && !key.contains([' ', '\t']))
        || line
            .split_once('=')
            .is_some_and(|(key, _)| key.trim().ends_with("Environment"))
}
