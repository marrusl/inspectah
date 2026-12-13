//! Comment lines in rendered files.
//!
//! **Every renderer that builds its file as a vector of lines joins it with
//! [`join_lines`].** Those files are the Containerfile, the `/var`
//! tmpfiles.d fragment, the kickstart suggestion, and the users kickstart
//! and blueprint fragments. The join escapes [`escape_comment_text`]'s
//! characters in every comment line, so a snapshot value interpolated into
//! a comment cannot end it early, wherever the line was built and whether
//! or not its site remembered to escape. A site that escapes its own value
//! first loses nothing: the escaped text holds none of these characters,
//! so the join leaves it as it is.
//!
//! Two `#`-comment files in `configtree.rs` are built as strings
//! instead and do not pass through the join. The flatpak provisioning unit
//! escapes its value-carrying comments (the unknown-URL remote and the
//! refusal FIXMEs) at the site. The kernel arguments TOML writes fixed
//! comment text only, so nothing from the snapshot reaches a comment
//! there.
//!
//! The guard sits at the join rather than at each `format!("# ...")`
//! because the renderers emit a few hundred comment lines from plain
//! `String`s, and a new one can only be guarded by the place every line
//! passes through. It covers comment lines only. A value reaching an
//! instruction is refused or proved before it gets there (see
//! `process-docs/skills/containerfile-value-quoting.md`): escaping it at
//! the join would silently change the command. A Containerfile
//! instruction that holds a character [`needs_escape`] lists, such as a
//! bidi override in a quoted path, is kept as it is and gets a note
//! directly above it naming the value escaped
//! ([`note_hidden_characters`], applied before the join).
//!
//! A file assembled some other way does not get this guard, so build any
//! new one as a `Vec<String>` of lines and join it here. Each element is
//! one line: a comment folded into a multi-line element after its first
//! line would reach the file unescaped, and debug builds assert that none
//! is.

pub use inspectah_core::types::destination::LINE_TERMINATORS;

/// Escape every character in comment text that a reader could act on,
/// leaving all else as is.
///
/// That is every line terminator in [`LINE_TERMINATORS`], and every other
/// control character except tab: the C0 controls, DEL and the C1
/// controls. The newline ends a Containerfile comment, so the rest of the
/// value would become an instruction. The other terminators are escaped
/// whatever the build parser does with them, because a terminal or editor
/// may break the line there and show a reviewer a line the file does not
/// have: a carriage return returns to column 0 and overprints the comment,
/// and editors display U+2028 and U+2029 as line breaks. The remaining
/// controls cannot break a line, but ESC and the C1 CSI start terminal
/// escape sequences, which can move the cursor, erase or recolor what was
/// printed, so a `cat` of the file can show text it does not hold.
///
/// It also escapes the invisible format characters
/// [`is_invisible_format`] lists: bidirectional embeddings, overrides,
/// isolates and marks, the zero-width space and the soft hyphen. None of
/// them can end a comment, but each changes what an editor or terminal
/// shows without printing itself, so a reviewer could read a comment that
/// differs from what it holds. The zero-width non-joiner and joiner pass
/// through as they are.
///
/// A newline prints as the two characters `\n`, a carriage return as
/// `\r`, and the rest in `\u{1b}` form.
///
/// Use this on a whole comment line whose fixed wording contains quotes,
/// such as `OmissionReason::describe` output, where `sanitize_for_comment`'s
/// quote doubling would alter the wording.
pub(crate) fn escape_comment_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if needs_escape(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

/// Whether `c` is a character a person could be misled by when a host
/// value is shown as text: every line terminator in [`LINE_TERMINATORS`],
/// every other control character except tab, and the invisible format
/// characters [`is_invisible_format`] lists.
///
/// The one character set every surface escapes, or notes, when it shows a
/// host value: comment lines ([`escape_comment_text`]), the note above a
/// Containerfile instruction ([`note_hidden_characters`]), the Markdown
/// and HTML report text, the report's embedded JSON and the blueprint
/// TOML. Add a character here, not at a surface.
pub(crate) fn needs_escape(c: char) -> bool {
    c != '\t' && (c.is_control() || LINE_TERMINATORS.contains(&c) || is_invisible_format(c))
}

/// Whether `c` is a Unicode format character that reorders or hides text
/// without printing: the soft hyphen U+00AD, the Arabic letter mark
/// U+061C, the zero-width space U+200B, the direction marks U+200E and
/// U+200F, the embeddings and overrides U+202A to U+202E, the word joiner
/// and invisible operators U+2060 to U+2064, the isolates U+2066 to
/// U+2069, and the byte-order mark U+FEFF.
///
/// The zero-width non-joiner U+200C and joiner U+200D are left out (Mark
/// Russell, 2026-12-13): Persian and Indic text needs them to choose
/// letter forms, emoji sequences are joined by them, and neither can
/// reorder text, so escaping them would garble real names for no gain.
///
/// An explicit list rather than all of category Cf: `std` has no category
/// test, and these are the ones that disguise text in an editor or
/// terminal.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{200b}'
            | '\u{200e}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// Whether a rendered line is a comment: `#` after any leading spaces or
/// tabs, which is what the Containerfile, tmpfiles.d, kickstart and TOML
/// parsers read as one.
///
/// Only spaces and tabs are skipped, not `char::is_whitespace`, which
/// includes the line terminators: a line opened by a terminator is not a
/// comment, and treating it as one would escape an instruction.
fn is_comment_line(line: &str) -> bool {
    line.trim_start_matches([' ', '\t']).starts_with('#')
}

/// Join rendered lines into file text, one line per element, with every
/// comment line passed through [`escape_comment_text`].
///
/// Each element is one line of output. A comment element that held a
/// terminator would otherwise come out as two lines, the second one an
/// instruction; escaped, it stays one.
///
/// An element is never split on its terminators before the comment test:
/// a comment element carrying a hostile value would split into a comment
/// and an uncommented instruction, and only the comment would be escaped.
/// The one-line rule is checked in debug builds instead, see
/// [`buried_comment_line`].
pub(crate) fn join_lines<S: AsRef<str>>(lines: &[S]) -> String {
    lines
        .iter()
        .map(|line| {
            let line = line.as_ref();
            if is_comment_line(line) {
                escape_comment_text(line)
            } else {
                debug_assert!(
                    !buried_comment_line(line),
                    "a rendered element hides a comment line after its first, \
                     which join_lines cannot escape; push it as its own element: {line:?}"
                );
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether an element that is not itself a comment holds a comment line
/// after a terminator.
///
/// The join escapes an element only when it opens as a comment, so a
/// `#` line folded into an instruction element, as in
/// `format!("RUN x\n# {value}")`, would carry its value into the file
/// unescaped. Only debug builds check it: every test render runs the
/// check, and a release build never panics on snapshot input.
fn buried_comment_line(element: &str) -> bool {
    element.split(LINE_TERMINATORS).skip(1).any(is_comment_line)
}

/// The note [`note_hidden_characters`] writes above an instruction,
/// before the escaped words.
const HIDDEN_CHARACTERS_NOTE: &str =
    "# NOTE: the instruction below holds hidden characters, shown escaped: ";

/// The note above an instruction whose `words` hold a character
/// [`needs_escape`] lists, each word in [`escape_comment_text`] form.
fn hidden_characters_note(words: &[String]) -> String {
    let escaped: Vec<String> = words.iter().map(|w| escape_comment_text(w)).collect();
    format!("{HIDDEN_CHARACTERS_NOTE}{}", escaped.join(" "))
}

/// The note to put above a kickstart line whose host `value` holds a
/// character [`needs_escape`] lists, naming the value escaped, or `None`
/// when it has none.
///
/// The same note as above a Containerfile instruction, for a line the
/// renderer builds from one value it already holds, so it needs no
/// grouping: the `/etc/hosts` `printf` lines and the `sshkey` lines. The
/// line itself is written unchanged.
pub(crate) fn hidden_characters_note_for(value: &str) -> Option<String> {
    value
        .chars()
        .any(needs_escape)
        .then(|| hidden_characters_note(&[value.to_string()]))
}

/// Each instruction in a Containerfile's `lines` that holds a character
/// [`needs_escape`] lists: the index of its first element, and its
/// affected words as they stand in it, in order and without repeats.
///
/// An instruction runs from a line that is not a comment or blank to the
/// first line that does not end in the `\` continuation; comment and
/// blank lines inside a continuation belong to it. Words are split on
/// spaces and tabs outside single and double quotes, with `\` outside
/// single quotes escaping the next character, so a quoted path with a
/// space is one word, written with its quotes as the line has it.
///
/// **That is the whole grammar it reads, and it is less than a
/// Containerfile's.** It does not know heredocs: given
/// `COPY <<EOF /payload`, a body line and `EOF`, it would take the body
/// as instructions and put a note inside it, changing what is copied.
/// It also takes each element as at most one instruction: an element
/// holding two, on separate lines with no continuation, gets one note
/// for both. No renderer emits either today. A renderer that starts to
/// emit a heredoc, or several instructions in one element, extends this
/// grouping first. Debug builds assert that no instruction holds a
/// heredoc marker (see [`heredoc_marker`]), so a test that renders the
/// new branch finds it.
pub(crate) fn instructions_with_hidden_characters<S: AsRef<str>>(
    lines: &[S],
) -> Vec<(usize, Vec<String>)> {
    let mut found = Vec::new();
    let mut current: Option<(usize, String)> = None;
    let mut continuing = false;
    for (i, line) in lines.iter().enumerate() {
        let line = line.as_ref();
        if is_comment_line(line) || line.trim_matches([' ', '\t']).is_empty() {
            continue;
        }
        if !continuing {
            found.extend(current.take().and_then(affected_words));
            current = Some((i, String::new()));
        }
        let (_, text) = current.as_mut().expect("an instruction was started above");
        for physical in line.split('\n') {
            let trimmed = physical.trim_end_matches([' ', '\t']);
            continuing = trimmed.ends_with('\\');
            text.push_str(trimmed.strip_suffix('\\').unwrap_or(trimmed));
            text.push(' ');
        }
    }
    found.extend(current.and_then(affected_words));
    found
}

/// The instruction at `start` with its words that hold a character
/// [`needs_escape`] lists, or `None` when it has none.
fn affected_words((start, text): (usize, String)) -> Option<(usize, Vec<String>)> {
    debug_assert!(
        heredoc_marker(&text).is_none(),
        "a rendered Containerfile instruction opens a heredoc, which the \
         hidden-character grouping does not read; extend it first: {text:?}"
    );
    let mut words: Vec<String> = Vec::new();
    for word in shell_words(&text) {
        if word.chars().any(needs_escape) && !words.iter().any(|w| w == word) {
            words.push(word.to_string());
        }
    }
    (!words.is_empty()).then_some((start, words))
}

/// The first word of an instruction's `text` that opens a heredoc, as
/// BuildKit reads one: an unquoted word of optional digits, then `<<`.
///
/// Words keep their quotes, as BuildKit's heredoc scan does (raw quotes),
/// so a quoted `'<<none>>'`, the SELinux "no label" type, is not one.
fn heredoc_marker(text: &str) -> Option<&str> {
    shell_words(text).into_iter().find(|word| {
        word.trim_start_matches(|c: char| c.is_ascii_digit())
            .starts_with("<<")
    })
}

/// `text` split into words on spaces and tabs outside quotes, each word
/// as written, quotes included.
fn shell_words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = None;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some('\''), '\'') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => escaped = true,
            (Some('"'), '"') => quote = None,
            (Some(_), _) => {}
            (None, ' ' | '\t') => {
                if let Some(s) = start.take() {
                    words.push(&text[s..i]);
                }
                continue;
            }
            (None, '\'' | '"') => quote = Some(c),
            (None, _) => {}
        }
        start.get_or_insert(i);
    }
    if let Some(s) = start {
        words.push(&text[s..]);
    }
    words
}

/// A Containerfile's `lines` with a note directly above each instruction
/// that holds a character [`needs_escape`] lists, naming the affected
/// words escaped. The instruction itself is left exactly as it is.
///
/// The value is not refused or rewritten (Mark Russell, 2026-12-13): the
/// image has to get what the host has, and a bidi override in a path is
/// still that path. But such a character makes the line read differently
/// from what it runs, so a reviewer is told, once per instruction, and
/// sees the value in a form that cannot disguise itself. A file with no
/// such value gets no note.
pub(crate) fn note_hidden_characters<S: AsRef<str>>(lines: &[S]) -> Vec<String> {
    let mut notes = instructions_with_hidden_characters(lines)
        .into_iter()
        .peekable();
    let mut out = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        if let Some((_, words)) = notes.next_if(|(start, _)| *start == i) {
            out.push(hidden_characters_note(&words));
        }
        out.push(line.as_ref().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every line terminator, every control but tab and every invisible
    /// format character is escaped to visible text, so comment text stays
    /// on one line in the file and prints as itself in a terminal or
    /// editor. Neighbours of the listed ranges, and the zero-width
    /// non-joiner and joiner, are left alone.
    #[test]
    fn comment_text_keeps_no_line_terminator_or_control() {
        let cases = [
            ("plain", "plain"),
            ("a\nb", "a\\nb"),
            ("a\rb", "a\\rb"),
            ("a\r\nb", "a\\r\\nb"),
            ("a\u{0B}b", "a\\u{b}b"),
            ("a\u{0C}b", "a\\u{c}b"),
            ("a\u{85}b", "a\\u{85}b"),
            ("a\u{2028}b", "a\\u{2028}b"),
            ("a\u{2029}b", "a\\u{2029}b"),
            ("a\u{1b}[2Jb", "a\\u{1b}[2Jb"),
            ("a\u{0}b", "a\\u{0}b"),
            ("a\u{7f}b", "a\\u{7f}b"),
            ("a\u{9b}b", "a\\u{9b}b"),
            ("it's", "it's"),
            ("tab\there", "tab\there"),
            ("caf\u{e9} \u{2014}", "caf\u{e9} \u{2014}"),
            ("a\u{ad}b", "a\\u{ad}b"),
            ("a\u{61c}b", "a\\u{61c}b"),
            ("a\u{200b}b", "a\\u{200b}b"),
            ("a\u{200f}b", "a\\u{200f}b"),
            ("a\u{202a}b", "a\\u{202a}b"),
            ("a\u{202e}cba\u{202c}", "a\\u{202e}cba\\u{202c}"),
            ("a\u{2060}b", "a\\u{2060}b"),
            ("a\u{2064}b", "a\\u{2064}b"),
            ("a\u{2066}b\u{2069}", "a\\u{2066}b\\u{2069}"),
            ("\u{feff}a", "\\u{feff}a"),
            ("a\u{2065}b", "a\u{2065}b"),
            ("a\u{2010}b", "a\u{2010}b"),
            ("a\u{200c}b", "a\u{200c}b"),
            ("a\u{200d}b", "a\u{200d}b"),
            (
                "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
                "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
            ),
            ("\u{1f469}\u{200d}\u{1f4bb}", "\u{1f469}\u{200d}\u{1f4bb}"),
            ("\u{200b}\u{200d}\u{200e}", "\\u{200b}\u{200d}\\u{200e}"),
        ];
        for (input, escaped) in cases {
            let out = escape_comment_text(input);
            assert_eq!(out, escaped, "{input:?}");
            assert!(
                !out.contains(LINE_TERMINATORS),
                "{input:?}: escaped text holds a terminator"
            );
            assert!(
                !out.chars().any(|c| c.is_control() && c != '\t'),
                "{input:?}: escaped text holds a control"
            );
            assert!(
                !out.chars().any(is_invisible_format),
                "{input:?}: escaped text holds a format character"
            );
        }
    }

    /// The join escapes comment lines, indented ones included, and leaves
    /// every other line as it was given, so it never rewrites an
    /// instruction. Escaped text passes through unchanged a second time.
    #[test]
    fn join_escapes_comment_lines_only() {
        let cases: &[(&[&str], &str)] = &[
            (&["# a\nRUN x"], "# a\\nRUN x"),
            (&["  # a\u{2028}RUN x"], "  # a\\u{2028}RUN x"),
            (&["\t#a\u{1b}]0;t\u{7}"], "\t#a\\u{1b}]0;t\\u{7}"),
            (&["# a\\nb"], "# a\\nb"),
            (&["RUN a \\", "    && b"], "RUN a \\\n    && b"),
            (&["RUN echo '\u{1b}'"], "RUN echo '\u{1b}'"),
            (&["# one", "", "FROM x"], "# one\n\nFROM x"),
            (&[], ""),
        ];
        for (lines, joined) in cases {
            assert_eq!(join_lines(lines), *joined, "{lines:?}");
        }
    }

    /// An instruction element that hides a comment line after a
    /// terminator is caught; one whose later lines are instructions, or a
    /// comment element whatever it holds, is not.
    #[test]
    fn a_comment_after_a_terminator_in_an_instruction_is_caught() {
        let cases = [
            ("RUN x\n# value", true),
            ("RUN x\r\n  # value", true),
            ("RUN x\u{2028}\t#value", true),
            ("RUN x\n    && y", false),
            ("RUN x # trailing", false),
            ("# a\n# b", false),
            ("RUN x", false),
        ];
        for (element, buried) in cases {
            let caught = !is_comment_line(element) && buried_comment_line(element);
            assert_eq!(caught, buried, "{element:?}");
        }
    }

    /// Words split on unquoted spaces and tabs and keep their quotes; a
    /// backslash outside single quotes keeps the next character in the
    /// word.
    #[test]
    fn shell_words_split_outside_quotes() {
        let cases: &[(&str, &[&str])] = &[
            ("RUN a b", &["RUN", "a", "b"]),
            ("RUN  a\tb ", &["RUN", "a", "b"]),
            ("RUN 'a b' c", &["RUN", "'a b'", "c"]),
            ("RUN 'a b'/bin/x", &["RUN", "'a b'/bin/x"]),
            ("RUN \"a 'b\" c", &["RUN", "\"a 'b\"", "c"]),
            ("RUN a\\ b c", &["RUN", "a\\ b", "c"]),
            ("RUN 'a\\' b", &["RUN", "'a\\'", "b"]),
            ("RUN 'a'\\''b' c", &["RUN", "'a'\\''b'", "c"]),
            ("RUN a\u{2028}b", &["RUN", "a\u{2028}b"]),
            ("", &[]),
        ];
        for (text, words) in cases {
            assert_eq!(shell_words(text), *words, "{text:?}");
        }
    }

    /// Each instruction holding a hidden character is found at its first
    /// element, its continuation lines and multi-line elements included,
    /// and comment and blank lines inside a continuation do not end it.
    /// Comments, joiners and plain instructions are not found.
    #[test]
    fn instructions_with_hidden_characters_are_found_at_their_first_line() {
        /// The lines, and each instruction expected with its words.
        type Case<'a> = (&'a [&'a str], &'a [(usize, &'a [&'a str])]);
        let cases: &[Case] = &[
            (&["FROM x", "RUN a\u{202e}b"], &[(1, &["a\u{202e}b"])]),
            (
                &["RUN a \\", "    b\u{200b} \\", "    && c"],
                &[(0, &["b\u{200b}"])],
            ),
            (
                &["RUN a \\", "# note", "", "    b\u{200b}"],
                &[(0, &["b\u{200b}"])],
            ),
            (&["RUN a \\\n    b\u{feff}"], &[(0, &["b\u{feff}"])]),
            (
                &["COPY a\u{2066} b\u{2066}", "RUN a\u{2066} a\u{2066}"],
                &[(0, &["a\u{2066}", "b\u{2066}"]), (1, &["a\u{2066}"])],
            ),
            (&["# a\u{202e}", "RUN x"], &[]),
            (&["RUN \u{645}\u{6cc}\u{200c}\u{62e}"], &[]),
            (&["RUN a \\", "    b", "RUN c"], &[]),
            (&[], &[]),
        ];
        for (lines, found) in cases {
            let expected: Vec<(usize, Vec<String>)> = found
                .iter()
                .map(|(i, words)| (*i, words.iter().map(|w| w.to_string()).collect()))
                .collect();
            assert_eq!(
                instructions_with_hidden_characters(lines),
                expected,
                "{lines:?}"
            );
        }
    }

    /// The note goes directly above the affected instruction's first
    /// line, once, and every line given comes out unchanged.
    #[test]
    fn notes_go_above_the_instruction_and_change_no_line() {
        let note = |w: &str| format!("{HIDDEN_CHARACTERS_NOTE}{w}");
        let cases: &[(&[&str], Vec<String>)] = &[
            (&["FROM x", "RUN y"], vec!["FROM x".into(), "RUN y".into()]),
            (
                &["# why", "RUN a \\", "    b\u{202e}"],
                vec![
                    "# why".into(),
                    note("b\\u{202e}"),
                    "RUN a \\".into(),
                    "    b\u{202e}".into(),
                ],
            ),
            (
                &["COPY a\u{ad} /a", "RUN b\u{61c}"],
                vec![
                    note("a\\u{ad}"),
                    "COPY a\u{ad} /a".into(),
                    note("b\\u{61c}"),
                    "RUN b\u{61c}".into(),
                ],
            ),
        ];
        for (lines, expected) in cases {
            assert_eq!(note_hidden_characters(lines), *expected, "{lines:?}");
        }
    }

    /// An unquoted word opening with `<<`, after optional digits, is a
    /// heredoc marker; a quoted one, or `<<` inside a word, is not.
    #[test]
    fn heredoc_markers_are_found_unquoted_only() {
        let cases = [
            ("COPY <<EOF /payload", Some("<<EOF")),
            ("RUN <<-EOT bash", Some("<<-EOT")),
            ("RUN cat 3<<'X'", Some("3<<'X'")),
            ("RUN semanage fcontext -a -t '<<none>>' '/x'", None),
            ("RUN echo \"<<a\"", None),
            ("RUN a<<b", None),
            ("RUN dnf install -y vim", None),
        ];
        for (text, marker) in cases {
            assert_eq!(heredoc_marker(text), marker, "{text:?}");
        }
    }

    #[test]
    #[should_panic(expected = "opens a heredoc")]
    #[cfg(debug_assertions)]
    fn the_grouping_refuses_a_heredoc_in_debug_builds() {
        note_hidden_characters(&["COPY <<EOF /payload", "x", "EOF"]);
    }

    #[test]
    #[should_panic(expected = "hides a comment line")]
    #[cfg(debug_assertions)]
    fn the_join_refuses_a_buried_comment_in_debug_builds() {
        join_lines(&["RUN x\n# value"]);
    }
}
