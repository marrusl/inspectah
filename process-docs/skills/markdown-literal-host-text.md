# Host text in Markdown reports goes through `md_literal`

A host value interpolated into a Markdown report (a key, a value, a file
name, a link target, an unparsed line, a degradation reason) is data, not
Markdown. Printed bare, `<img src=x>` becomes an image, `[x](http://..)` a
link, a `|` splits a table row, and a newline in a file name ends the list
item or row it sits in.

`crates/pipeline/src/render/md_literal.rs` renders a value as an inline code
span nothing can reinterpret:

- `md_code(value)` for running text, `md_code_cell(value)` inside a GFM table
  cell. Never wrap a value in backticks by hand.
- Control characters other than tab, U+2028/U+2029, and the bidi and
  invisible format characters the comment escaper lists become `\u{..}`
  escapes: the one set `comment::needs_escape` defines. Tab stays, and so
  do the zero-width joiner and non-joiner, which real names need.
- The fence is one backtick longer than the longest backtick run in the
  value. The span is padded with one space at each end only when it has to
  be: the value holds a backtick, or begins and ends with a space. CommonMark
  strips exactly one space from each end of such a span, so padding keeps
  the literal exact; an all-space value is never stripped and is not padded.
- `md_code_cell` writes `|` as `\|`. GFM splits cells before inline parsing,
  honors that escape inside a code span and removes the backslash. Its
  pipe unescaping pairs each backslash with the byte after it and removes
  only the backslash of an unpaired `\|`, so a host `\|` cannot be written
  with backslashes alone: `\\|` reads back as two backslashes and a pipe.
  A backslash immediately before a pipe is therefore written `\u{5c}`, the
  helper's escape form, then the pipe as `\|`. No other backslash changes,
  and none is doubled: inside a code span one is already literal.
- An empty value prints `(empty)`.

Test it by parsing the rendered report with a GFM-conformant parser, not by
string matching: `crates/cli/tests/sysctl_scan_test.rs`
(`case_19_literal_rendering_audit`) parses the audit with `comrak` (a
`crates/cli` dev-dependency, `default-features = false`, table extension on)
and asserts each cell's code-node literal equals the value and the section
holds no HTML, link or image node.

The audit's `#### Sysctl` block uses it for every interpolation, and the
Warnings list in `README.md` and `audit-report.md` prints each warning
message as one `md_code` span: a message is prose with host values
already interpolated by the collector (repo file names, key paths, unit
names), so the renderer cannot escape only the host part. The inspector
name `README.md` prints in bold before each message is an `md_code` span
too: the scan sets it from code, but an imported snapshot can hold any
text there. Every audit site that used to wrap a host value in
hand-written backticks now calls the helper, `md_code_cell` in the
`/var` Directories table. `crates/cli/tests/warning_markdown_test.rs`
parses the reports; `audit_host_paths_render_literally` is a table with
one row per audit site, so a site moved to the helper gets a row there.

Every audit table cell and list entry that prints a free-form host
string goes through the helpers: every package field in the package
tables (Added, Left Out, Not carried, Repo-enabling, Version Changes,
GPG Keys Not Copied), module streams and duplicate-group names, the
source system name, user names and shells, NM connections, firewall
zone names and direct rule fields, fstab, LVM, and the `/var` table's
source verdict. A fenced block of host text, a modified config file's
`diff` or a file context rule's `sh` command, goes through
`md_literal::md_fenced_block`: the text through `multiline_text` (the
`needs_escape` set as `\u{..}` except the newline, so it keeps its
lines), inside a fence one backtick longer than any backtick run in
it, never shorter than three, so a line of backticks cannot close it.
`hidden_characters_test.rs` covers each site with every hidden
character (Not carried in `audit.rs`,
`not_carried_table_escapes_hidden_characters`), and
`audit_host_paths_render_literally` parses the new table sites.

Still raw, with the reason:

- unit names (Unit State Changes, Not carried's Enabled Units): a
  `UnitName` is ASCII by construction;
- words inspectah sets, not read from the host: a user's
  classification, aggregate section names, non-RPM methods, a
  credential reference's `source`, the completeness reason;
- the aggregate label: the operator's own input directory name;
- the GPG Keys Not Copied reason: it names a base image package;
- advisory rationales and the SELinux disposition text: prose built by
  inspectah, the SELinux text in `selinux.rs` and shared with the HTML
  report, which quotes the rule's own operands.

A cell value moved to the helper takes `md_code_cell`, never `md_code`:
GFM splits cells on an unescaped `|` before it sees a code span.

## The HTML report is not Markdown

The HTML report's sysctl block (`templates/report/kernel.html`) states
the same sentences, but never through `md_code`: its backticks would
print as text. Every value goes through `md_literal::literal_text`, the
escaping `md_code` itself calls (the `needs_escape` set as `\u{..}`,
`(empty)` for ""), with no fence and no pipe
escape. `report.rs` (`sysctl_runs`) turns each copy template into runs of
text: the copy's own backtick spans and every filled `{hole}` are `code`
runs, except `(empty)`, which is plain text as in the audit. The template
prints every run through MiniJinja's HTML autoescape, inside `<code>` for
a code run. Nothing in the block is marked `|safe`;
`sysctl_block_has_no_safe_filter` guards that.

Every other `{{ ... }}` in the HTML templates passes through
`report.rs`'s `display_formatter`, set on the environment: a string not
marked safe goes through `multiline_text` before the autoescape, so a
table cell, an attribute or a `<pre>` block never shows a hidden
character raw, and no template has to remember a filter. Safe strings
(the embedded CSS, script and filter JSON) skip it; the filter JSON is
escaped losslessly by `script_safe_json` instead, so it decodes to the
raw values. `the_html_report_shows_hidden_characters_escaped`
checks package, config and warning cells with the style and script
blocks removed.

The table filter in `assets/report.js` matches a query against each
raw value and against the value as the page displays it, so a name
copied from a cell (`vim\u{202e}`) finds its row and a pasted raw value
does too. Its `displayed` function repeats `multiline_text` in
JavaScript: every character in `HIDDEN_RANGES` but the newline as
`\u{hex}`. `HIDDEN_RANGES` is the `needs_escape` set as code point
ranges, written out by hand; `report_js_hidden_ranges_match_needs_escape`
in `report.rs` computes the ranges from `needs_escape` and fails when
the two differ, so a character added on the Rust side has to be added
there too. The filter's behavior is tested under Node's built-in test
runner (`crates/pipeline/tests/js/report_filter.test.mjs`, a DOM stub
around the production file), which `report_js_test.rs` runs, so
`cargo test` and the pre-commit hook run it and need `node` on PATH.

MiniJinja's autoescape writes `/` as `&#x2f;` (and `'` as `&#x27;`), so a
raw `html.contains("/etc/sysctl.d/..")` never matches, and a negative
assertion on such a string passes whatever the page holds. Decode the
entities first, as `html_text` in `crates/cli/tests/sysctl_scan_test.rs`
does.
