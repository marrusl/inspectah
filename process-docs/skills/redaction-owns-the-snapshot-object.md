# Redaction belongs on the snapshot object, not at the writer

`inspection-snapshot.json` is `serde_json::to_string_pretty(snap)`. Any
field that holds raw host content and is not scrubbed **on the snapshot
object** ships in the clear, no matter how carefully the sidecar copy of
the same content was scrubbed on its way out.

This is the redaction form of the two-export-paths problem
([export-paths-stage-different-trees](export-paths-stage-different-trees.md)),
and it bites harder, because the symptom is silence rather than a failed
build.

**Read the last section first.** Four fields had this gap, and the
principle written down here did not prevent the second, third and fourth
of them. What prevents them is the pair of tests at the end.

## The instance

`redact()` (`crates/pipeline/src/redaction/engine.rs`) walked
`non_rpm_software.env_files` and `items[].git_remote` and never
`items[].manifest_files`. The only thing that scrubbed a manifest was
`scrub_manifest_auth`, called by `write_language_package_manifests` as it
wrote the sidecar. So in one export, measured on a real host:

```
language-packages/npm/<hash>/package.json   "registry": "https://REDACTED@npm.corp.example.com/"
inspection-snapshot.json                    "registry": "https://deploy:<credential>@npm.corp.example.com/"
```

The refine export path had noticed this and patched it locally, with a
projection over `manifest_files` just before its own
`to_string_pretty`. The scan path never got the equivalent. Two paths,
one of them fixed, is the standing failure mode here.

## Where to put the scrub

**In `redact()`.** It is the one place that owns the snapshot object
before either path serializes it, so a scrub there cannot be inherited
by one path and not the other. A scrub at a writer is, by construction,
a scrub one path can skip.

Corollary: a sidecar-time scrub does not even cover its own path
completely. `write_language_package_manifests` routes by
`LanguageMethod` and stages `python venv`, `pip dist-info`, `npm lockfile`
and `gem lockfile`; a `package.json`-only project (`npm manifest`) is
never staged. For those projects the snapshot
JSON is the *only* copy of the manifest in the export, so a writer-side
scrub reaches none of them.

**A warning is never scrubbed.** `redact()` scrubs file contents and the
fields it knows; `snapshot.warnings` serializes as written, and the README
and refine's Services section print each `message`. So a warning names
where a host value is (the unit, the key, the file and line), never the
value: the units collector's unknown-needs warning once copied a whole
`ExecStart=` line, token and all, into `message` and `extra.value`. A
test for a new warning puts a sentinel credential in the host value and
asserts it is absent from every file of both exports and from refine's
view and sections.

## A credential in a URL authority has no generic pattern

`PATTERNS` matches the PostgreSQL, MongoDB, Redis and JDBC URL forms
only, so `https://user:pass@host/` passes the generic pass untouched.
**Every content-bearing field gets the URL pass.** `scan_and_redact_field`
is the one pass for a field of host text: pattern edits and URL
credential edits (`url_credential_edits`), both read off the original
text and merged by `apply_payload_edits`, as `redact_snapshot_text` does
for `.env` and compose files. A field the pattern pass would misread,
or that a dedicated pass has already scrubbed for patterns, takes the
URL pass (`redact_urls_and_tokens`): the URL maskers plus the bearer
token patterns (`Reach::AnyHostText`), which replace a token's own bytes
and so keep any syntax. That covers mount options, manifests
after their key scrubbers, dependency versions, Flatpak remote URLs
and SELinux file context operands (an unplaced `file_contexts.local`
line takes the content pass). With the maskers alone, a
`"github_pat": "ghp_..."` in a `package.json` and a token in an
`/etc/hosts` comment shipped, the second printed into the Containerfile.
A field that is run, not just copied, must refuse a placeholder as well
as a masked value: the Flatpak provisioning service passes a remote URL
to `flatpak remote-add`, and a URL holding `REDACTED_*_<N>` is still a
bare word it would run, registering the placeholder as the credential.
So it writes a FIXME for a URL that `holds_redaction_token`, as it does
for one `BareWord::parse_url` refuses. A sudoers rule takes the maskers
alone (`redact_url_credentials`), after the whole pattern pass. The kernel command line finds URL credentials per
argument (`url_credentials_in_line` in `kernel_cmdline_matches`), so the
argument's whole value is replaced and the kargs writer leaves it out,
and a sysctl runtime value holding one is removed. Each of these once
ran the patterns alone or nothing, and `https://u:secret@host` shipped
from it into the snapshot, the exports and the image: inventory every
`String` of a new snapshot type the day it lands. A new content field
calls `scan_and_redact_field` or `redact_urls_and_tokens`, never an
inlined loop. `redact_url_credentials` is the maskers alone, without
the bearer token patterns, so it is only for a field that already took
the whole pattern pass, as a sudoers rule does; `every_field_of_a_content_bearing_type_is_classified`
fails to compile until a new field of a covered type is classified, and
`exactly_the_exempt_fields_survive_the_export` plants a keyword-free URL
password (`SENTINEL-URL-*`) in each covered field and checks the
serialized snapshot and every exported file for it. Other
URL forms have dedicated scrubs in `redact()`: manifests use
`scrub_manifest_auth` first, git remotes `mask_proxy_credentials` and
`mask_url_user_names` in turn, and `.repo`
files and their Configuration rows `scrub_repo_urls` (a row is picked by
its path, rpm's copies such as `vendor.repo.rpmsave` included through
`rpm_backup_base`, never by the repo inventory, which holds no copy),
which applies core's `scrub_repo_credentials`: a
URL begins at each `scheme://`, and its credential runs to the last `@`
before the first `/` or `?` of its option value, reading on through the
value's continuation lines. Never cut a value at a comma, `#`, `;`,
whitespace or a continuation line first: RFC 3986 allows sub-delimiters
in userinfo, and the parser cuts at all of those, so a password holding
one becomes pieces, and a piece with no `@` (`keys:orchid92` from
`file://keys:orchid92;tail@host/KEY`) reads as a plain path. Splitting
`mirrorlist=` values on commas first kept `orchid,92`'s tail. The rule
over-redacts syntax (`https://host # mail admin@x` loses `host # mail
admin`), never a credential byte. A repo URL's credential becomes
`REDACTED` in the authority, so the operator can see where to supply it.
A raw (`--no-redaction`) scan keeps it, by design.

**Mask every match on the line, never the first.** A line can hold
several credentials (`MIRRORS=https://a:pw1@h1 https://b:pw2@h2`), so a
masker over credential text takes every match: `captures_iter`,
`find_iter` or `replace_all`, never `Regex::replace`, `find` or
`captures`, which stop at the first and ship the rest raw. The URL
maskers (`mask_proxy_credentials`, then a token user name masker) once used
`Regex::replace` and leaked the second URL's password into the snapshot
and both exports. Each credential is its own edit carrying its own
finding, so the payload merge reports one row per credential. Test a
masker with two and three credentials on a line, the same one repeated,
and mixed forms.

**Find the scheme separator through `SCHEME_SEPARATORS`, never a literal
`://`.** JSON may escape a slash, so `{"url":"https:\/\/abc123@host/r"}`
is valid JSON for `https://abc123@host/r`, and every matcher that looked
for `://` shipped its credential. Core's `SCHEME_SEPARATORS`
(`crates/core/src/redaction.rs`) is the one list of spellings: `://` with
a backslash before either slash, or both. Core's scrubbers find one with
`find_scheme_separator`; the pipeline's regex fragment `SCHEME_SEPARATOR`
and its compiled form `SCHEME_SEPARATOR_RE`
(`crates/pipeline/src/redaction/patterns.rs`) are built from the list. The
URL regexes in `engine.rs`, the PostgreSQL, MongoDB, Redis and JDBC
patterns, `user_name_before_password`, the manifest marker count,
`scrub_url_auth` and `url_spans` in `language_packages.rs`, and in core
`scrub_url_userinfo`, `repo_credential_spans`, `scrub_reference_userinfo`
and the compose scrubber all key on it, and a new URL credential matcher
must too. Only the credential changes; the escapes stay. Decoding the
string is format-aware redaction, design only (Mark Russell, 2026-11-21).

Core is not exempt because dnf reads `\/` as two characters. That makes
`gpgkey=https:\/\/user:pass@host/KEY` a path to dnf, so the key read fails
and the scan warns, naming the reference. A warning is copied into the
snapshot at collection and into the audit report, and redaction never
reads it, so the reference scrubber is the only thing between the
password and the export. The one core `://` left is `GpgKeyRef::parse`,
which classifies a reference as remote or local as dnf would and masks
nothing; diagnostics name a reference by `KeyRef::named`, never by it.

**A URL's userinfo runs to the last `@` of the authority.** A password
may hold an `@` (`deploy:p@s3cret@host`), and a masker that stops at the
first `@` ships the tail; no generic pattern covers an https password,
so nothing else catches it. Bound the authority first, then take its
last `@`, so an `@` in the path or query never takes the host. Each
scrubber bounds it and falls back differently, so state each one's own:

| scrubber | authority ends at | authority with no `@` |
|---|---|---|
| `scrub_url_auth` (manifests) | `/`, `?`, `#`, never whitespace: a caller usually hands it one value or token, but `located()`'s fallback for a value it cannot locate hands it the whole line | nothing is scrubbed; no fallback |
| `PROXY_CRED_RE` (URL pass) | `/`, `?`, `#`, whitespace | the first `@` before whitespace |
| PostgreSQL, MongoDB, Redis patterns | `/`, `?`, `#`, whitespace | the first `@` before a line break, so `u:two words@db` and `u:pa/ss@db` stay covered |
| compose scrubber (`userinfo_end`) | `/`, `?`, `#`, whitespace | the first `@` after the scheme, anywhere on the line |

A secret capture group never stops at the first `@` of the authority. Bound the **password**, never the user name: the
user name may be empty (`https://:pw@host`) or malformed
(`https://u?name:pw@host`), and excluding `?` and `#` from it to bound
the authority left those passwords raw.

**Every URL user name is masked, with or without a password after it**
(Mark Russell, 2026-11-25). Never test whether a user name "looks like a
token": that heuristic let short, dotted (JWT), percent-encoded and
base64 tokens through, and `screen_link_target` inherited the miss.
`URL_USER_NAME_RE` masks `://user@`, `URL_USER_NAME_WITH_PASSWORD_RE`
masks the user before `PROXY_CRED_RE`'s password, as two edits, and the
latter reads userinfo exactly as `PROXY_CRED_RE` does, so the two never
disagree on what is userinfo. Wherever a URL pattern reads a password
(PostgreSQL and MongoDB take one with a space or tab in it), the user
name before it is masked too (`user_name_before_password`), whole, from
`://` to the password's `:` with any `@` in it: a password detector
that recognizes userinfo and leaves its user name shipped `abc123` from
`postgres://abc123:two words@db`, and rejecting a name with an `@` in
it shipped `123` from `postgres://abc@123:two words@db`. A network-path reference
that is a value (`url=//user@host`, after `=`, `: `, a quote, or as the
whole text) is masked as a URL is. The finding is `url_user_name` and
does not call the name a token or a secret.

**A user name with no password ends only where a user name cannot go.**
Redaction may over-redact the syntax around a credential but never
under-redacts (Mark Russell, 2026-11-19). `USER_NAME_STOP` ends a name
with no password at the authority's end, whitespace, and what RFC 3986
never allows in userinfo (double quote, `<`, `>`, `[`, `]`, `{`, `}`,
`|`, `\`, `^`, backquote), so `["https://host","alice@x"]` keeps both
values. Never add a character userinfo may hold to the stop set to
protect a neighbouring value: stopping at `'`, `,` and `;` shipped
`https://abc,123@host` raw. The accepted cost is over-masking a URL
followed by a value after one of those
(`URL=https://host;CONTACT=alice@x` becomes `URL=https://[REDACTED]@x`).

**Skip only what a scrubber wrote, never what reads like it.** A user
name spelled like a placeholder (`REDACTED`, `REDACTED_X_1`) is the
host's text until proven otherwise, and `https://REDACTED_SECRET_1@host`
is a real credential that a spelling test shipped. Provenance is
positional: `scrub_repo_urls` and `scrub_manifest_auth`
(`ScrubOutcome::written`) return the ranges where they wrote their
`REDACTED`, including over a userinfo that already read `REDACTED`, and
the URL pass after them (`url_credential_edits`'s `written`) skips an
edit inside one. Because those scrubbers rewrite every userinfo they
handle on every run, a second `redact` skips the same spans and changes
nothing, and the credential is reported once per pass. A pattern match
all inside a URL user name mints no token (`within_user_name`): the
user name reads `[REDACTED]`, which a second pass leaves alone, where a
token would read to it as one more user name to mask.

**Overlapping credential edits merge; an edit is dropped only when
another covers all of it.** `merge_credential_edits` unions partly
overlapping ranges: dropping the token edit of
`https://<token>@proxy_password=tail@host` because the
`proxy_password=` value overlapped it shipped the token. The one
precedence rule: a `proxy_password=` value that is itself one URL with a
URL edit inside gives way, so `proxy_password=http://u:p@h` keeps its
user and host. The merge walks sorted lists with advancing cursors,
never every pair: pairwise filtering made a dense 5 MB line ten billion
comparisons. `test_url_credential_merge_is_linear_on_a_dense_line` counts
merge steps (`MERGE_STEPS`), not time, so a loaded machine cannot make it
flaky.

**Diagnostics are not redacted, so name them from the raw value.** A
warning, notice or degraded reason is written at collection, before
`redact()` runs, and `redact()` never reads it. Sanitizing a reference
after the parser cut it is too late: the cut has already hidden which
bytes were a credential. So `parse_repo_sections` names each key
reference as it parses (`KeyRef::named`): the piece with every byte of a
`repo_credential_spans` span of the raw content replaced, spans found
before the comment cut, the list split and the continuation join. The
collector formats only that form, and a path only as that form expanded
with the host's variables, never the reference it reads; a variable
written inside a credential is not named either. `t6_no_separator_leaves_a_piece_of_a_key_reference_password`
holds it over each separator, inside a userinfo and after it.

**A repo-id header is spared one pattern, not every one.** A repo id
can spell a key (`[copr:...:token:vendor]`), and rewriting it leaves a
file that defines no repo. So in a `.repo` file dnf reads
(`is_repo_file_path`), the generic `key: value` pattern, the only one
flagged `spares_repo_id_headers`, skips a header line whose id dnf
accepts (`is_repo_id`, libdnf's `REPOID_CHARS`: letters, digits,
`-_.:`). Exempting every `[...]` line from every detector kept
`[{"token":"x"}]` whole: a bracketed line holding anything else is no
repo to dnf, and every other pattern, private keys and
JSON credentials among them, runs on every line. Elsewhere a YAML flow
sequence `[token: x]` is a real secret, and nothing is spared.

A secret that spans lines must not take a header either: a private key
from `name=-----BEGIN PRIVATE KEY-----` in one section to its END marker
as a later section's `name=` removed the `[site]` between them. In a
`.repo` file every match is cut around repo-id header lines
(`around_repo_id_headers`), checking every line the match spans, not
only the line it starts on; the header and its line breaks stay, and the
pieces on either side are replaced. The options between still go, so
`redact()` records the sections whose definition it changed
(`RepoFile::redaction_changed`), and the route-loss decision reads that
record, never the scrubbed text, as "Content parsed after redaction is
unknown" below requires.

## A field copied out of a file takes the file's pass

Collectors copy lines and values out of files that the configuration
section also holds whole: proxy lines, `/etc/hosts` additions, firewalld
rules, a timer's description, schedule and command, a quadlet's image,
ports and volumes, a compose service's image, version locks, and a
NetworkManager connection's method and type. Some of these once took the
URL pass alone, on the reasoning that the keyed patterns would misread
them, and some no pass, as identifiers. But a collector takes the rest of
the line, so a trailing `# password=...` comes with an image reference.
The same text went through those patterns in the file's configuration copy,
so nothing was protected, and `# password=...` after a host name was
replaced there, listed as replaced, and printed in the Containerfile.

- Such a field takes `scan_and_redact_field` under the file's path. The URL
  pass is only for a field no configuration copy answers for, or whose own
  format rules it out.
- A value read from a setting takes `scan_and_redact_setting`, with its key
  put back before it. `Description=# password=...` is data in the unit file,
  and a comment once the key is cut off.
- Find the line with `origins_in_order`, `setting_origin` or `setting_in`
  before the config pass changes the text, and drop what is already recorded
  there with `not_yet_recorded`, so that a value has one row.
- A mount source comes from `findmnt` or `/etc/fstab`, and its `What=` line
  from a unit. `redact_mount_source` gives it the unit's pass only when it is
  a URL or has a `=`: in `token:/export` the `:` ends a host name.
- When a changed field is the source of an identity, give the row another.
  A version lock that redaction changed has no name or architecture, so
  `VersionLockEntry::key` falls back to its line. Without that, every such
  lock is one row in a fleet and one switch in refine.
- Language manifests are the exception. `"token": "1.2"` and `token==1.0`
  are packages, so the keyed patterns stay off them, and a keyed value in a
  manifest under `/etc` stays in `manifest_files` while its configuration
  copy loses it. `docs/reference/inspector-coverage.md` names the limit.
  Closing it takes a reader for each format that tells a setting from a
  package name.

`file_extracts_redaction_test` in `crates/cli/tests` holds the rule. It runs
every collector over a table of host files and fails when a planted value is
in any field or exported file after redaction. Add a line there for a new
file or setting. A new field that copies a line already in the table fails
it with no change.

## Search forward from the key, never from the start of the line

This was the single defect behind eight separate credential leaks
across six functions, and it always looked the same: the scrubber found
the right **line** and then took the wrong **span**.

```
"publishConfig": { "registry": "https://deploy:s3cret@host/" }
                ^ line.find(':') stops here, so "registry" is read as the value
```

The caller already knows which key routed the line to the scrubber.
Give that to [`value_span_after_key`](../../crates/core/src/redaction.rs)
and let it search forward from the key's end. It has four named
syntaxes — `JsonMember`, `QuotedArgument`, `OptionArgument`,
`Assignment` — for the four forms the callers actually parse, and it is
the only place in the codebase that decides where a value starts.

Three rules it enforces that each cost a leak to learn:

- **Only whitespace may sit between the key and its separator.**
  Anything else means the separator belongs to a different key.
- **A quoted value must open at the first non-whitespace character
  after the separator, and close on the same quote character.** The old
  Gemfile loop tried `"` before `'` and broke on whichever appeared
  first anywhere on the line, so a quoted word in a trailing comment
  won over the source URL.
- **The character right after the key must be the separator**, so a
  prefix match against a longer option cannot take that option's
  argument.

Reconstruct through the located span, never through `replace`: the
Gemfile scrubber used `trimmed.replace(url, &scrubbed)` and rewrote
every occurrence of the matched text on the line, not the one it had
found.

For "every URL on this line" — `Gemfile.lock` — tokenize and replace in
**descending offset order**, so an earlier rewrite cannot invalidate a
later span. Same discipline the regex engine uses.

**Every key on the line, every URL in the value.** A located key is not
the line's only one: a compact `package-lock.json` holds a `"resolved"`
member per package on one line, pip takes several index options on one
line, and a Gemfile line can hold `source "a"; source "b"` or a
`gem "x", source: "..."` option. Each scrubber enumerates every key and
collects every span (`scrub_spans`), and `scrub_url_auth` scrubs every
`://` in a value, so `https://u:a@h1/,https://v:b@h2/` loses both. JSON
is read as JSON strings (`json_strings`), escapes included: a value
ends at its closing quote, not at a `\"` inside it, and a string equal
to the key that is followed by `,`, `}` or `]` is a value, not a member.
A miss on one key does not leave another located credential on its line
in place (`LineOutcome::Unlocatable` carries the rewritten line).

## Detect on the marker, not on string inequality

A scrubber rebuilds the lines it handles, so the output string can
differ from the input without anything having been removed. Use the
redaction marker's count instead:

```rust
if scrubbed.matches(URL_AUTH_REDACTED_MARKER.as_str()).count()
    > content.matches(URL_AUTH_REDACTED_MARKER.as_str()).count()
```

The count comparison rather than a `contains` keeps a second `redact()`
pass over an already-scrubbed snapshot from inventing a finding, and
keeps a credential-free manifest byte-identical through the pass.

**Know what the marker proves.** It answers "did `scrub_url_auth`
fire?" It does **not** answer "is this content now credential-free."
The marker says a scrub ran; the unlocatable report below is what
covers the rest.

## A scrubber that cannot find its value has to say so

This is the half that makes the span fixes durable rather than five
more patches.

The scrubbers are rewriters, not detectors. When one runs, or fails to
run, it emits nothing into `snapshot.redactions`, and three things
follow at once: `secrets-review.md` says nothing, `README.md` prints a
`Secrets redacted` count that does not include it (or omits the row
entirely, since `readme.rs` only prints it when the count is non-zero),
and the state stays eligible for `FullyRedacted` because nothing
unresolved weighs against it. `FullyRedacted` is the one state
`crates/refine/src/tarball.rs` trusts to skip re-redaction on import, so
a snapshot mislabelled that way stays unscrubbed through a round trip.

So: anything added to `redact()` that rewrites content must also push a
`RedactionFinding`. A high-confidence finding is a *resolved* one, which
keeps `FullyRedacted` reachable.

And the inverse, which is the part that was missing. A per-line
scrubber returns one of three answers, not two:

| answer | meaning | reported |
|---|---|---|
| `NotMine` | no key matched; nothing was routed here | no |
| `Rewritten` | the value was located; it may or may not have held a credential | only if the marker count rose |
| `Unlocatable` | **a key matched and the value could not be found** | yes, as an unresolved finding |

The third is the one that used to be folded into the first. A line a
scrubber was asked to handle and could not is reported at
`Confidence::Low`, which the state machine counts as unresolved, which
downgrades the snapshot out of `FullyRedacted`. That is deliberate: the
label the import path trusts must stop being applied over content
nothing examined.

**Reported is not shipped as given.** An unlocatable line still has
every URL on it scrubbed (`scrub_url_auth` over the whole line, in
`located`), and the URL pass then runs over the whole manifest. A value
whose quote the line never closes (`source "https://u:pw@host/\"`) is
unlocatable once quoted runs read escapes, and emitting that line
unchanged shipped a password the scrubber had removed before.

Two constraints on that report:

- **It carries no line text.** The findings are serialized into the
  export and the premise is that the line may hold a credential nothing
  stripped. File, line number and the key that routed it, nothing more.
- **It must not fire on well-formed input.** A located value that
  simply had no credential is silent, and a line no key matched is
  silent. Otherwise every ordinary manifest downgrades the state and
  the signal means nothing. `scrub_compose_secrets` has no unlocatable
  state at all now, because its key locator verifies the separator
  itself — say that rather than inventing a signal to be symmetrical.

## Comment exemptions follow the file's parser

A keyed pattern skips a line that starts with a comment marker, so each
marker is a promise about the parser that reads the file. `#` holds everywhere
but the kernel command line, which has no comments: a `#` opening
`/proc/cmdline` is an argument, and exempting it left every password on
the line in the snapshot and the kargs.d file.
`;` and `//` hold only where that file's parser says so
(`comment_markers` in `redaction/engine.rs`); elsewhere a line such as
`//srv/share/password=x` is data and must be scanned. Decide from the
parser's documentation, not the extension: `.conf` covers both
`smb.conf` (`;` is a comment) and `sshd_config`-style files (it is not).
systemd is the case that needs the path, not the name: `systemd.syntax(7)`
gives units, drop-ins and the daemons' own `.conf` files `#` and `;`
comments, so the test is a `systemd` directory component plus a unit
suffix, a `*.d/*.conf` drop-in, or a `.conf` directly in the `systemd`
directory. Getting it wrong in the narrow direction costs false findings;
in the wide direction it leaks, so widen only with a table row in
`test_non_hash_markers_exempt_only_where_they_are_comment_syntax`.

**A vendor token's pattern reads comment lines.** The exemption exists
because a keyed match on a comment line is usually an example or a
disabled default. A bearer token found by its vendor prefix is a whole
credential, and commenting it out does not revoke it: `# github_pat =
ghp_...` stays in the file, so it reached the snapshot, the config tree
and, through `COPY`, the image, and `secrets-review.md` had no row for
it. Each pattern says which lines it reads in its `reach` field:
`Reach::DataLines` skips comment lines, `Reach::AnyHostText` reads every
line. Mark the pattern; never test its index or name in the filter. The
AWS key id pattern keeps the exemption: an `AKIA` id is no credential
without its secret key, which a keyed pattern reads.
`test_github_tokens_on_comment_lines_are_redacted` and
`test_commented_github_tokens_are_redacted_and_reviewed` pin `#`, `;`
and `//` comments.

A match is on a comment line when the **secret's** line starts with a
marker before the match does (`is_comment_line`). Never read the line
the whole match starts on: the AWS pattern consumes the byte before the
key as its boundary, and when that byte was the newline ending a
`# note` line, the comment above exempted the key below it, which shipped
with no finding. Context the match consumed on the secret's own line is
not part of the prefix either, so `#AKIA...` stays redacted: the `#`
there is the pattern's boundary, and it was redacted before keys kept
their context (`test_aws_key_after_a_comment_line_is_redacted`). The JDBC
pattern consumes no boundary, so `#jdbc:...` is a comment line and exempt,
as `#password=x` is. A finding's line is
the secret's line too, counted as newlines before the secret plus one
(`line_number`); `str::lines` on the text before a match counts the
partial line and put every match not at column 0 one line low
(`test_finding_line_is_the_secret_line`).

**A finding names a line only when it is the host file's.** The snapshot
keeps some text apart from its file: a sudo rule, a timer's command, an
fstab field, an environment line. A line counted in such a text is line 1
of nothing, and `secrets-review.md` sent people to it. So each pass takes a
`Source`, not a path: `File` when the text is the whole file at the path,
`From` when it starts in a known line of it, and `Extract` for anything else,
which gets no line. A scrubber that drops a line break makes the rest an
extract too (`Source::rewritten`). Name the file the value is in: a
timer's `ExecStart=` is in the service, and a sudo rule can be in any file
of `/etc/sudoers.d`. `config_lines` finds such a line in the configuration
section, before the config pass changes the text. A line answers for one
rule: with the same rule in two files and one of them captured, the other
must still have its finding. When nothing says which
file it was, use a label that says where to look, never the likeliest
file.

A boundary after a secret is checked, not matched. The `regex` crate has
no lookahead, and a trailing `(?:[^A-Z0-9]|$)` consumed the separator the
next AWS key's match needed, so of two keys one character apart only the
first was found. The AWS pattern matches up to the key and its `accept`
check rejects a key followed by another key byte
(`test_adjacent_aws_keys_are_each_redacted`).

## A pattern replaces the secret, not its key

Every pattern in `redaction/patterns.rs` that matches anything besides
the secret (a key and its delimiter, a URI's scheme and user, the
boundary byte before an AWS key id) names the secret with a
`(?P<secret>...)` group (`SECRET_GROUP`). Only that group is replaced, so
`proxy_password = hunter2` becomes `proxy_password = REDACTED_PASSWORD_1`
with its key, delimiter and spacing as written. A pattern without the
group is replaced whole, which is right only when the whole match is the
secret: a PEM block, a password hash.
`test_every_pattern_with_context_declares_its_secret_group` fails when a
new pattern forgets the group.

**Mount options have one rule.** `is_inline_mount_credential` says which
option holds a credential itself, for the fields of the storage section and
for the pattern that reads `.mount` units and copies of `/etc/fstab`
(`holds_mount_options`). Add an option there, not to the generic key list:
`pass` means a password only in a list of mount options. Redaction, not the
collector, reports an fstab line, because a hint beside the redaction's own
finding made two of one line. `credentials=/path` is a file to check
(`mount_credential_files`), never a replacement.

**A certificate has no pattern.** It is public, and a placeholder in it
breaks whatever trusts it. It also hid things: the block ran from a
`BEGIN` that nothing closed to a later certificate's `END`, and what was
between them was reported as a certificate. A private key that nothing
closes is found by its own check, `unclosed_private_key_bodies`, in the
payload pass and, through `content_matches`, in every config pass. A
config pass asks for one unbroken run of base64 as well
(`UNCLOSED_KEY_RUN_MIN`), because config files hold comments and
messages about keys, and it leaves comment lines, as it does for a closed
key. Find a pattern in a test by what it reads, never by its position in
`PATTERNS`.

This is one rule in the engine, not a per-pattern template:
`collect_eligible_matches` sets `start..end` and `text` of every
`EligibleMatch` to the secret group, so every call site that replaces
`em.start..em.end` keeps the key, including the ones that call
`token_for` directly. A per-pattern `replacement_template` was the old
mechanism, and three call sites never honoured it.

Overlaps between patterns are decided on the **secret** spans, because
those are what get replaced. Deciding them on the whole match instead
drops any second secret that sits inside one pattern's context but
outside its secret, and that secret then ships: in
`postgres://AKIAABCDEFGHIJKLMNOP:pw@db` the PostgreSQL match runs from
`postgres:` to the `@`, and on whole matches it swallows the AWS key id
used as the user name
(`test_a_match_inside_another_patterns_claim_is_still_redacted`).

When two secrets do overlap, the whole match (`claim`) picks the winner,
larger first, and the winner **absorbs** the loser: its span grows to the
union of both secrets and takes the winner's token. Never drop the loser.
A conflict-free set of replaced spans does not mean every secret byte was
replaced: with the winner's secret alone, `jdbc:...?token=a&password=b`
shipped `a`, because the generic match `a&password=b` overlapped the JDBC
secret `b` and was thrown away. The cost of absorbing is over-redaction
where a pattern's value class overreaches (the generic `\S+` value can
run past the end of a URI password into its `@host`); the cost of
dropping is a credential in the export.

A match can overlap two kept secrets that do not overlap each other, and
so bridge them: in `db_password=postgres://u:a token=b@host` the URI
password `a token=b` touches both generic values. Everything connected
becomes one span, from the smallest start to the largest end, and its
text is read from the content, never stitched from the pieces. Stitching
assumes each pair overlaps; merging the two kept spans before the bridge
broke that and panicked on every redaction path
(`test_a_bridge_between_kept_secrets_merges_all_of_them`,
`prop_redaction_covers_every_captured_secret_without_panicking`).

Absorbing is the backstop, not the design. A pattern whose context can
hold other credentials makes its secret cover them. The JDBC pattern
fires on a URL that carries a credential anywhere, an `@` or a non-empty
`password=` after `scheme://`, and its secret is everything after
`scheme://` through the last such marker on the line and on to the next
whitespace: authority, host, database and query string together. So a
second `password=`, a `token=`, a nested URI and an authority password
are all inside it. That reach is what covers an authority password with
a space in it, and its cost is that a later `password=` or `@` on the
same line takes the assignments in between: stopping before ` key=`
would ship the end of a password such as `p@ss w=x`, which reads the same
as `p@db w=x@host`. It also takes a closing quote or tag that touches the
URL; see "Redaction may take syntax, never leave a secret byte" below.
Splitting the URL into an authority pattern and a query pattern was tried and shipped what the split got wrong: a password
with no user before it (`jdbc:mysql://:pw@db`) and the part of one before
a `?` (`jdbc:mysql://u:pa?ss@db`). The cost is the host and database
name, which a recipient no longer sees
(`test_a_jdbc_url_with_a_credential_is_replaced_after_its_scheme`).
`test_inputs_redacted_by_whole_match_replacement_stay_redacted` holds
every input the old whole-match replacement covered to the same
coverage.

Every pattern goes through that one function, so every filter applies to
every pattern, and the filters read the secret's text, never the key:
comment lines, the NSS/PAM values (`password: files`), and password
hashes in a shadow file. Do not add a second matching path.

**A filter is a claim about one file format; scope it by path.** The
NSS/PAM filter and the comment markers describe nsswitch, PAM and config
file syntax, and neither applies to `/proc/cmdline`
(`is_kernel_cmdline`). There the generic pattern's secret can be only
the first word of a quoted value, so in
`"rd.iscsi.password=files bravo7k"` the filter dropped `files`, the scan
found nothing, the whole-value pass never ran, and the password reached
both exports. `rd.iscsi.password=files` is a password on its own too.
Nor does the NSS/PAM filter apply to a crontab (`is_crontab`): cron gives
the words no meaning, and `PASSWORD=files` shipped.
sudo's `PASSWD:` tag is spared by path too (`is_sudoers_word`).
`users_groups.sudoers_rules` holds rules with no path of their own, so that
pass goes through `redact_text` with `/etc/sudoers`, not `redact_string`.
Before a new filter goes in, check it against the kernel command line
and any other path whose format it does not describe
(`nss_pam_and_comment_exemptions_do_not_apply_to_kernel_arguments`).

**No filter skips a value because it looks like a token.** Keeping the
key means a second pass over redacted text sees
`password=REDACTED_PASSWORD_1`, and skipping anything spelled
`REDACTED_<KIND>_<N>` looked like the way to keep that pass quiet. The
spelling is not provenance: `password=REDACTED_COMPANY_2026` is a
password a host can have, and that filter shipped it with no finding
under `FullyRedacted`. Nothing runs a second pass in production either:
`redact()` runs once, in `scan` and in `run_pipeline`, and `refine` and
`aggregate` load the redacted snapshot without calling it. So a second
pass reports most tokens again and replaces each with a token, usually
itself, but it is **not** guaranteed to return the same text. A token
sits in a context the host's value did not have, and a pattern can match
it differently there: `password=postgres://u:p w@db` becomes
`password=REDACTED_PASSWORD_1@db`, and a second pass lets the generic
`\S+` value run on through `@db` and gives `password=REDACTED_PASSWORD_1`.
A pass can also find fewer secrets than the one before: a JDBC URL
reduced to its scheme has nothing left to match. What a repeat pass
cannot do is bring a secret back, since it only replaces
(`test_a_second_pass_is_not_guaranteed_to_return_the_same_text`). To
make a second pass quiet, carry provenance (the snapshot's redaction
state, or the tokens a run issued) rather than reading it off the text.

Two consumers depended on the key going with the value, and a third
change of this kind must check them:

- **Hint resolution** in `redact()` used to call a high-confidence hint
  resolved when its keyword (`password`, `DB_PASSWORD`) was gone from
  the redacted text. The key now stays, so it asks
  `keyword_survives_with_its_value` instead: every occurrence's whole
  value, past spacing and one `=` or `:`, must be a token this run's
  `CounterRegistry` issued. Both halves matter. A token-spelled prefix is
  not enough: `DB_KEY=REDACTED_PASSWORD_1/hunter2` in a collected `.env`
  matches no pattern and was resolved over `hunter2`. Nor is the
  spelling: only the registry knows what this run replaced
  (`test_hint_with_a_token_prefixed_value_stays_unresolved`).
  Where the value ends depends on the file (`HintValueEnd`). On the
  kernel command line whitespace separates parameters, so the token must
  run to the next whitespace. Anywhere else the value runs to the end of
  the line, so only whitespace or a `#` comment may follow the token:
  `DB_KEY=REDACTED_PASSWORD_1 still-secret` is a `.env` value of two
  words, the second one never replaced. Add a path to the whitespace
  side only when its parser is known to end a value there.
  The kernel module and initramfs key hint (`kernel_key_hints`) is
  emitted at Medium, so it never reaches this check and never clears,
  even over a value a pattern replaced whole. Do not raise it to High or
  give it a resolver (Mark Russell, 2026-12-19): where a value ends in
  those files depends on shell quoting (`export "luks_key=TOKEN rest"`,
  `luks_key=TOKEN" rest"`), and each narrower end rule tried still
  cleared a partly replaced value
  (`test_kernel_config_key_hint_never_resolves`).
- **Tokens are keyed by the secret's text**, so the same value under two
  keys gets one token, as `CounterRegistry` intends.

## A command goes whole, whatever it runs

`PASSWORD=$(pass show db)` needs a decision that no value pattern makes: a
placeholder over its first word leaves a script that does not parse.
`credential_part` (`redaction/references.rs`) makes it for every keyed
pattern, from `eligible_match`, and for the `proxy_password=` pass. It
spares `${NAME}` and a command that only reads one file, and takes any other
command from its opening to its close.

Do not widen what is spared with a list of commands that are safe or
unsafe. `"$(mysql -phunter2)"`, `"$(openssl passwd hunter2)"` and
`"$(echo $(cat f) hunter2)"` hold a password under no key, so nothing else
finds it once the command stays. A command replaced for nothing costs one
line of a script.

- The command is read from the content, not from the match: the pattern may
  have ended the value at a space inside it.
- Text joined to a command in one string goes with it. The placeholder then
  takes both quotes or neither: a pattern that leaves the opening quote out
  of its secret (`name_value_entry`) keeps the closing one, and one that has
  it in its secret takes the string to its end, past quotes in the command.
- `${PASSWORD:?not set}` reads as a key, a `:` and a value, so the braces
  around the key are checked too (`open_variable`).
- After a command the search goes on past its end. A key inside it would
  add a value with the closing quote after the command.
- Compose content has a second pass with key names of its own,
  `scrub_compose_secrets` in `crates/core`, so `variable_len` is there and
  both use it. A new pass over assignments has to ask too, or it takes what
  the patterns left.

## A `key = value` pattern stays on its line

Whitespace around a delimiter is `[ \t]*`, never `\s*`. `\s` matches a
newline, so after an empty value the match runs on into the next line:
the stock RHEL `rhsm.conf` has `proxy_password =` followed by a blank
line and a comment, and the generic pattern took the key, the blank line
and the comment's `#`, leaving a line with no `=` that `configparser`
rejects. With `[ \t]*` the value class (`\S+`) must start on the key's
own line, so an empty value does not match at all. A test that only
checks the secret is gone passes over this. The byte comparison in
`test_redact_leaves_stock_rhsm_conf_parseable` is what proves it; its
`assignment_keys` helper only catches a line with no key before `=` and
is not a `configparser` model.

The same holds for every negated class: `[^:]`, `[^@]` and `[^?]` all
match a newline. The URI patterns use `[^:\r\n]`, `[^@\r\n]` and
`[^?\r\n]`, or a password-less `postgres://db/app` pairs with a
`contact: ops@host` line further down
(`test_uri_patterns_never_cross_a_line_break`). Exclude CR and LF, not
`\s`: a URI password with a space or tab in it is malformed but is still
a password, and `[^@\s]` stopped redacting `postgres://u:two words@db`. Do not exclude `/` either: a password written with a literal `/` reads
the same as a password-less URI with an `@` in its query
(`postgres://host:5432/db?u=a@b`), so excluding it ships the first to
fix the second
(`test_uri_password_with_a_slash_is_covered_at_the_cost_of_a_query_at`).
Only the PEM patterns span lines, on purpose, with `(?s)`.

## Redaction may take syntax, never leave a secret byte

Redaction may over-redact the syntax around a secret. It may never
under-redact the secret. Until redaction parses each file by its format,
no pattern decides where a value ends, or whether it holds a credential,
by inferring the file's syntax from punctuation.

So the generic credential value is `\S+`, and the JDBC secret runs to the
next whitespace after the line's last marker. A quote, `<` or `>` that
touches the value goes with it: Tomcat's `<Resource password="p"/>`
becomes `<Resource password=REDACTED_PASSWORD_1`, and
`url="jdbc:mysql://u:pw@db/app" pool=4` loses its closing quote. Those
outputs are pinned in `test_a_quoted_or_xml_value_loses_its_closing_syntax`,
so the cost is visible and deliberate, and fixing it means format-aware
redaction, not a smarter regex.

Inferring the end was tried, over four review rounds, and every version
shipped bytes `\S+` covered. An unquoted value that stopped at a quote,
`<` or `>` followed by `/`, `,`, `;`, `)`, `]` or `}` kept `/tail` of
`password=ab"/tail`, since those characters are as good in a password as
in markup. Quoted values read inside their quotes kept `hunter2` of
`DB_PASSWORD=""hunter2`, and a value read without its quotes became
`files`, which the NSS/PAM filter then exempted. JDBC patterns keyed on
the character before `jdbc:` needed an escape rule (a backslash escapes
in JSON and is a literal in XML), and setting backslashes aside read
`password=\\` as empty and left `sig=signsecret` in the query. A tag
walker that inferred an attribute's quote stopped inside `pa'ss` and
shipped the authority password. Every one of these inputs is a row in
`test_no_secret_byte_survives_a_reviewed_input`, which asserts the exact
output and that no secret survives anywhere in the serialized snapshot.
A new pattern adds a row there for each input it is meant to fix.

A new pattern beside the others cannot shorten what they cover, because
overlapping secrets absorb one another and none is dropped: a second
pattern can only make a span longer. JSON's `"password": "x"` is such a
pattern, last in `PATTERNS`, since the generic one needs its `=` or `:`
right after the key. Its secret is the whole string, quotes included,
through the next whitespace after the closing quote, so it never takes
less than `\S+` would from the opening quote. A value that loses its
quotes is not reread as `files` and exempted, and the JSON stops parsing,
which costs syntax, not a secret. The cost to findings: a one-line PEM
key in a JSON string now takes the longer match and a password token
rather than a private-key one. The second such pattern, last after it,
takes a quoted value under an unquoted key (`password: "two words"`)
whole, where `\S+` stopped at the space. Like the JSON one, it can only
lengthen a span that `\S+` starts at the same quote.

**Where a file's format says a value runs on, read it that way.** In an
INI-style file a value is the rest of its line, so `\S+` shipped `bravo`
from `password=alpha bravo`. The last pattern takes a credential key
that opens its line to the end of the line, and only in a file whose
name says INI (`value_runs_to_line_end`: `.ini`, `.cnf`, `.cfg`, `.conf`,
`.repo`, `.properties`, `.nmconnection`, `.env`) or that cron reads as a
crontab (`/etc/crontab`, `/etc/cron.d/*`, `/var/spool/cron/*`). In
`nsswitch.conf`, `user-nsswitch.conf` and rpm's copies of them, only a
`passwd:` that opens its line is spared, by this pattern and the other
key patterns (`is_nss_passwd_key`): it names a database. Cron gives a
variable the rest of its line, and a job line opens with its schedule, so
its command keeps what follows a value. The crontab test wants the host
path with its leading `/`: a job's command scanned alone, under a path
that lost the slash, still ends a value at whitespace, as it must. A
pattern that describes one format
sets `SecretPattern::paths`, and `eligible_match` checks it, so the
bounded search and its unbounded reference agree. Never widen a value to
the line's end where whitespace ends it: a command
(`DB_PASSWORD=x /usr/bin/backup`), a shell file, a kernel argument list
and a key inside another value (`opts = password=x retries=3`) keep what
follows. The same holds for the dedicated maskers: `PROXY_PASSWORD_LINE_RE`
reads a `proxy_password=` that opens its line to the end of it only in a
file `value_runs_to_line_end` names, since it runs on every content field:
unscoped, it turned `proxy_password=alpha /usr/bin/backup --full` in a
shell script into a line with no command. A quoted `proxy_password` or
Wi-Fi `psk` is taken whole. A quoted run
(`quoted_run`, `json_strings`) ends at its closing quote, never at a
backslash-escaped one.

A secret that runs past its own value can run into the next key, so the
search for a pattern's next match resumes where the last match's
**secret** starts, not where the whole match ends
(`collect_eligible_matches`, for every pattern). With `captures_iter`,
the JSON secret `"alpha","token":"beta` in
`{"password":"alpha","token":"beta gamma"}` moved the search past
`token`, which was never matched, and `gamma` shipped. Resuming at the
secret finds every key from the end of the key before it. A match found
inside an earlier secret overlaps it and is absorbed, so this only
lengthens spans; a pattern whose secret is the whole match has no key
and resumes after the match as before. The property test cannot see
this class: its oracle is the set of matches the engine discovers, so
an undiscovered key is absent from both sides. Each case is a row in
`test_no_secret_byte_survives_a_reviewed_input`.

Resuming inside a secret re-reads it, and keys packed into one value
make that quadratic: in `password=password=...x` every key's secret is
the rest of the line, and the first version found 29,000 matches in a
261 KB line and copied each one's text, about 3.5 GiB. Three rules keep
the search linear without replacing less. **Offsets, not copies:** an
`EligibleMatch` is ranges and a line number through collection,
filtering and the merge, filters read borrowed slices, and a caller
copies only a surviving span's text (`EligibleMatch::secret`).
**Skip covered suffixes:** a secret inside the range the pattern's
overlapping eligible secrets already cover is not kept, since it adds
no byte and loses the merge to the secret it sits in, and once that
range reaches the line break, the search moves to the break, since no
keyed pattern's match crosses one. **Fail toward over-redaction:** a
value that stops before its line does (`password=password=...x tail`)
still has its inner keys each read to `x`, so after
`MAX_REDUNDANT_RESCANS_PER_LINE` matches that start inside text already
read and add nothing, the rest of the line becomes one unfiltered
secret. Any bound added here must work that way: past it, replace more,
never stop searching. `test_bounded_search_covers_what_an_unbounded_one_finds`
and its property test check the bounded search against an unbounded
one, and `test_dense_repeated_keys_redact_in_bounded_time` times the
dense inputs. Line facts come from a forward `LineCursor` for the same
reason: counting newlines from the start of the content for every match
was quadratic too.

**A vendor token is found by its prefix, with a length floor and no
ceiling.** A key-gated pattern misses a token under a key it does not
know (`github_pat = ghp_...`), in a flag argument or in a URL query, so
a vendor format whose prefix is distinctive gets its own key-free
pattern, as AWS `AKIA` and GitHub's `gh?_` and `github_pat_` do. Add one
through `vendor_credential(name, form)`, after the patterns the tests
index by number, with the vendor page its format is from in the comment,
or the comment says no page states it. Write
the length as a floor: GitHub's installation tokens went from 40
characters to about 520 (`ghs_APPID_JWT`, two dots, no checksum) in
2026, and GitHub tells consumers not to assume a length. Do not gate a
match on a vendor checksum: a token-like fake costs a placeholder, a
real token missed ships.

**A vendor credential has a wire name of its own, not a `FindingKind`.**
A new variant needs a schema bump, and with it a re-scan. The name in
`Reach::AnyHostText { credential }` goes through `SecretPattern::name()`
into the finding's `pattern` string and the placeholder
(`gitlab_token`, `REDACTED_GITLAB_TOKEN_1`), and the finding kind stays
`GenericCredential`. The two must come from that one method: the review
derives its "Replaced with" column from `pattern`. Under a known key the
generic pattern's wider claim still wins the span, but
`name_vendor_credentials` gives the span the vendor's name when the bytes
around that one credential are quotes and separators, so `token=ghp_...` reads
`REDACTED_GITHUB_TOKEN_1`.

**A file that is a secret by where it is takes a pattern too.** The entry
for `/etc/credstore/` matches the whole text and is held to its directory by
`paths`, so every pass that reads the file, the raw list and the review have
it with no code of their own. Its match is the longest and it is first in
`PATTERNS`, so the merge leaves one finding. It reads `AnyHostText`: a
credential has no comments, and as `DataLines` one that starts with `#`
ships. The path is the row's own, so a copy a collector reads through a link
is not covered.

**Build a fake vendor token from parts at run time.** GitHub's push
protection blocks a push that holds a format-valid one, in a test as
anywhere. `redaction_vendor_tokens_test.rs` has a table of them; a row
there is checked in every kind of field.

**A key's name is a credential's only where it ends in the word.** Every
key pattern shares `credential_key!`, whose words end the name because the
delimiter has to come next: `dbPassword=` is a hit and `dbPasswordFile=` is
none. The camelCase words are matched by their capitals (`(?-i:...)`), so
sudo's `NOPASSWD:` and cloud-init's `chpasswd:` are none. Stock text uses
some of the names for other things, and each exception is for one of these:
systemd's `LoadCredential=` names a file (`Credential` is no camelCase
word), `openssl.cnf` has `challengePassword = A challenge password`, a
prompt, and dracut's scripts have `ask_passphrase=1`. Kubernetes and Helm
files have camelCase switches (`automountServiceAccountToken: false`) and
names of Secrets (`existingSecret: redis-auth`), where a placeholder breaks
the manifest. `is_no_other_value` leaves all of these but the first, so
every pattern built on `credential_key!` must have it in its `accept`.
A name that ends in `_AUTH` is a key in upper case only, since a service's
own directives have the word in lower case (`require_auth`, `proxy_auth`).
Its switches and method names (`SMTP_AUTH=login`) stay by one list in core,
`is_auth_setting`, which the compose scrubber asks too, so that the two
passes leave the same lines of a compose file. A word there is a setting only
as the whole value, so what may come off first depends on the quotes: a `#`
or a `]` inside them is the value's. A pattern whose secret leaves the quotes
out asks `names_auth_setting`, which takes nothing off. The generic pattern
sees one word, so `QUEUE_AUTH: Basic x` reads as a setting to it, and as
`Bearer` alone under `API_TOKEN`; `scheme_and_credential` takes both words.
After `=` the second word can be a command or the next assignment, so the
line before the key decides, as for a quoted assignment, and for a line of
its own the file does. `is_environment_file` names those files: asking
instead which files are scripts missed `/etc/profile`, and the command in
`SMTP_AUTH=login /usr/local/bin/check-mail` was replaced.
A YAML block scalar's header is no value: every keyed pattern reads
`db_password: |` as the value `|`, which put a row in the review while the
password on the next line shipped. `credential_part` moves such a match to
the block, and the compose scrubber leaves the header.
WireGuard's `PrivateKey` is a camelCase name too, and the generic pattern
wins ties, so that match gives way, with a comment after the key or not, or
the finding loses its name and the line its comment. A name
added to `credential_keys!` that is also a flag's (`passphrase`) must leave
the flag to the flag pattern, or `--passphrase=$PW` loses its variable.

**A quoted text that starts with an assignment can be a command.**
`Environment="DB_PASSWORD=two words"` holds one value and
`sh -c "DB_PASSWORD=x agent --run"` a command, and only what is before the
quote tells them apart (`is_quoted_assignment`). The whole text goes only
where that says an assignment follows; elsewhere the generic pattern takes
the first word. That pattern also takes the closing quote of a one-word
value, and the merge of overlapping spans keeps it, so a new pattern for
quoted text can add to a span and never shorten one.

**A flag's name does not say that a credential follows.** The flag
patterns (`credential_flag`) take their names from `credential_keys!`
through `flag_credential_keys!`, so a key added there is read as a flag
too. What follows can also be the next flag, a usage text's
`PASSWORD`, a sentence, a PAM control (`-password optional ...`), or the
name of a podman secret, and `is_flag_value` leaves those. Each exception
is there for text that stock files, units or common commands hold; add one
only with such text, since it is a way for a credential to ship. podman's `--secret`
(`is_podman_secret`) is left by its options, or by `podman`, `docker` or
`buildah` as a word before it in the same command. That ships the
`--secret` of a program in the container (`podman run IMAGE --secret x`),
an accepted limit: telling the two apart takes a copy of podman's option
list, which goes stale with each release. The key patterns apply the same
rule to `--secret=x`, and `is_quadlet_secret_name` keeps a quadlet's
`Secret=`, which only ever names a podman secret: a placeholder there
breaks the unit. It needs the file's path, so it is a filter in
`eligible_match` and not an `accept`. A hash after `--password` is left
to the hash patterns, which name it a hash and keep its quotes.

**A placeholder covers the argument and nothing around it.** A flag's value
ends where the word ends, not at the next space: `\S+` took the `"` and `,`
after the last word of a quoted command and left broken JSON. A quote after
the argument belongs to the text around it unless a word character follows
(`WORD_ARGUMENT`). `;`, `)`, `&` or `|` right after a quoted argument ends
it, and `&&` or `||` ends any; one alone inside an unquoted word is part of
it, since in a unit's `ExecStart=` it is part of the password. Punctuation
that ends an unquoted password (`--password x,`) stays, since a list or a
sentence ends a word the same way. A list item is a pattern for each way to quote it
(`flag_in_list`), with the quotes outside the secret, and all of them go
through `is_flag_value`, so an exception holds in a list as it does in a
command. In every list, a YAML block list (`block_list_flag`) too, the
value's regex refuses a leading `-`: a match that took the next flag as its
value moved the search past that flag's start, and the value of the second
flag in a row shipped. A list of quoted strings can have the pair on two
lines, and the engine's comment filter reads the value's line alone, so
`is_next_string_value` looks for a `#` before the flag. A `name:` and
`value:` entry (`name_value_entry`) is on two lines too and shares its
scalars (`yaml_scalar`). Its key is in `ENTRY_NAME_GROUP`, not before the
value, so a test of the key's name has to look there. There alone `$(NAME)`
is a Kubernetes variable and stays (`POD_VARIABLE`); under a key it is a
command. With `=`, the generic key pattern matches the flag too, and its
`\S+` runs on past the argument; `is_left_to_the_flag_pattern` drops that
match, but only when the flag pattern replaces the same value. So what the
flag pattern leaves (`--password=$PW`, `"--password=" + pw`) is still
replaced as any key's value is, but for `--passphrase=`.

**A quote right after a flag is told by what is before it.** In
`"agent --password " + pw` it closes a string, and a placeholder there
removes the variable from a working script; in `--password ',"x'` it opens
the password. The text after it can be the same in both, so do not judge by
that alone: `closes_a_string` asks whether that kind of quote, at that level
of escaping, is open at the flag. When the line is too long to tell, the
quote opens an argument, because a missed credential ships and a wrong
placeholder is seen in the review.

**A manifest takes the flag patterns and no key pattern**
(`redact_scrubbed_manifest`). A `package.json` script is a command, while
`"token"` or `password` there can be a dependency's name. No manifest is
checked against a hash of its own text: the hashes in lockfiles are of
packages.

**A login under an ordinary word is found by what it decodes to.** `auth`
is a setting in many files, so the registry login pattern asks that its
value be base64 of `user:password` (`decodes_to_a_login`), not that the
file have a known path: the same JSON is at `/etc/containers/auth.json`,
`/etc/ostree/auth.json`, in a script's heredoc and in a Kubernetes Secret.
The file is carried with placeholders and is no `machine_state` member.
That class withholds service secrets which redaction does not parse
(`/etc/chrony.keys`); this file it does, and the registry names and
credential helpers in it are configuration. The secret excludes its
quotes, so the file stays JSON.

**A form is a credential's text, not one writer's spelling of it.** The
first version of these patterns missed a JWT whose JSON was indented, a
webhook URL with a port, a quoted value starting with `-`, and cut a
`Bearer` value at JSON's `\/`. Ask of each form: can its JSON hold
whitespace, its slash an escape, its host a port, its value either quote
or an escaped one? Test for fragments of the value in the whole export
(`no_fragment_of_a_credential_survives`): a check for the whole value
passes over one that was cut short.

**An `accept` that often says no can redact a whole line.** The
collector counts overlapping matches it drops, and past
`MAX_REDUNDANT_RESCANS_PER_LINE` it replaces the rest of the line. So
narrow the regex to what the form can start with, and leave `accept` only
the last check (the JWT pattern's `e[wy]` before its header is decoded).

**Check a new pattern against stock files, not only saved scans.** A scan
records changed and unowned files, so its tarball holds few stock ones.
Run the old and the new `scan_content` over `/etc`, `/usr/lib` and
`/usr/share` of the rhel-bootc 9 and 10 images and compare the findings.

`SecretPattern::accept` exists for a condition the regex cannot state
because the `regex` crate has no lookahead: the AWS pattern's check that
no key byte follows the key. Use it only for a fact about bytes that
cannot be part of the secret. A check that rejects a match on inferred
syntax drops the whole match, and nothing falls back to cover it.

## Content parsed after redaction is unknown when the pass changed it

Some content is parsed *after* `redact()` has run: the sysctl
explanation reads `kernel_boot.sysctl` files and runtime values to say
what each key resolves to and whether it drifts. Parsing scrubbed text
gives a confident wrong answer. A key kept beside a token parses as a
setting whose value the host never had, a whole-match token (a PEM
block) leaves text that parses as a different setting or as none, and a
token compared with a host value can read as equal or as drift.

The rule: **when the pass changed a piece of content, what it says is
unknown, and nothing is parsed from the scrubbed text.** The pass records
the change on the object, and the consumer reads the record rather than
the text:

- `SysctlFileBody::Read.redacted` is set when the content changed.
  While that file survives shadowing (no same-named file in a
  higher-priority directory replaces it), `SysctlSection::effective()`
  returns `Unknown` with an input naming the file. Its lines contribute
  nothing to the as-written list either, because line numbers after a
  multi-line replacement are not the host's.
- A runtime value with any match is removed from `runtime` and its key
  added to `redacted_runtime`. No scrubbed remainder is stored, because
  nothing would read it, and the explanation names the key as unknown.
- A link target is a path, not a line systemd-sysctl parses, so a change
  there scrubs it without setting `redacted`.
- `RepoFile::redaction_changed` names the sections of a `.repo` file
  whose enabled state or source the pass changed and whose header
  survives. The route-loss decision reads such a section's host
  definition as unknown, as it reads one no stored file defines, and
  routes a package by the section the collector attributed it to before
  redaction, never by a case variant that survived.

The cost is accepted: a host whose sysctl files hold a secret-bearing
key gets no values or drift for any key (Mark, 2026-11-11). The
alternative is an explanation built from text the host never had.

The pass is the config pass reused, not a new scrubber
(`redact_sysctl_section` in `redaction/engine.rs`): the same patterns,
eligibility and comment exemptions under the field's path (runtime
values under `/proc/sys`), the same secret-span replacement and overlap
arbitration, the snapshot's one counter registry, and findings into `all_findings` like
any other, one per match per path. An `/etc` sysctl file that is also a
config entry is scrubbed in both copies, but the config pass has already
recorded its matches, so they are not recorded again (see "A file held
twice" below). A new consumer that parses content after redaction follows
the same rule: give the pass a flag to set, and read the flag.

## A hint's reason repeats no file text

A collector's `RedactionHint.reason` is copied into the finding's
`remediation` and into `unresolved_hints`, and no redaction pass reads any
of the three: text in a reason ships as it is. So a reason is fixed text,
plus at most a path, an account name or a variable name. Take a variable
name from a line with `assigned_name` (`crates/collect/src/inspectors/mod.rs`),
never with `split('=').next()`, which returns the whole line when it has no
`=`. Where it returns `None`, record a fixed reason at Medium confidence:
at High, `extract_hint_keyword` would look for a word of the fixed text in
the content, not find it, and call the hint resolved. The same holds for a
field that is meant to hold a path: `credential_refs` takes an absolute
path only, since anything else after `credentials=` is the credential.

## `secrets-review.md` reports findings, never content

`render_secrets_review` (`crates/pipeline/src/render/secrets.rs`) groups
`snap.redactions` by file: the key is the finding's `Destination`, so
`etc/x` and `/etc/x` are one heading, and a label with no path
(`container:web`, `quadlet:app`) stays as written. Every cell is a
path, an enum-owned label or a finding's own field; nothing is read from
file content, so the file cannot carry a secret byte. The "Replaced
with" column gives the placeholder **form** by the pass that recorded the
finding (`REDACTED_PASSWORD_<N>` for `source: "pattern"`, `[REDACTED]`
for the proxy and token maskers, and so on): `replacement` is always
`None` and the token's number is never recorded on the finding, so do not
print one as if it were.

Each file gets one `**At deploy time:**` line from `SupplyAdvice`, the
first rule that applies: a machine-state class row (its provisioning step,
"recreated" or "not needed in the image" as its notice says, or carried
by override), all excluded, all flagged, then by path (`container:`,
`/proc/cmdline`, `/etc/shadow`, `/etc/fstab`, a manifest, a `.repo`
file), then whether `staged_writes` or an included quadlet puts the file
in the image. A file that is machine state takes the class line only, so
it never also reads as carried. A new pass with a new `source` needs a
`replaced_with` arm, and a new kind of file a rule, or it falls to the
generic line.

**Say only what the export route proves.** Carriage is a positive signal:
a key `staged_writes` or an included quadlet writes is carried; anything
else is unmatched, not absent, because the unmanaged-files section and
others copy files this lookup does not see. So the fallback line says
inspectah did not match the file, never that it is not in the image, and
a flagged-only file says it ships as the host had it only when it is
carried (refine can exclude it). A finding recorded under a label is
resolved to where the stager writes it before the lookup:
`generated:<name>.service` and `.timer` are
`/etc/systemd/system/<name>.<suffix>` through `staged_unit_file`. A new
labelled pass whose output is staged needs the same resolution, or its
carried file reads as unmatched.

**A token locates, it does not identify.** Each scan numbers its own
secrets, container environments get their own registry, fleet merging
keeps each host's tokens, and different detection kinds can give one
value different tokens. So `REDACTED_PASSWORD_1` in two files, containers
or fleet variants does not mean the same credential, and the review says
so rather than promising one token per value.

**Count outcomes, not entries.** `snapshot.redactions.len()` is not a
number of redactions: a `Flagged` entry replaced nothing. Every count goes
through `FindingCounts` (`crates/pipeline/src/render/findings.rs`), which
reads the finding's `RedactionKind`. So the pass that acts sets the kind
that is true: `Inline` only when a placeholder stands where the value was,
`Removed` when the value is gone with nothing in its place (a running
sysctl value), and `Kept` when `--preserve` left it (a password hash). A
pass that scans more than it replaces reports only what it replaces: the
shadow pass takes hashes, so it does not run the patterns over a row. A
`Flagged` entry at High confidence is a hint redaction resolved: its
replacement has an entry of its own, so it is listed and not counted. One
below High is "for you to check", never "left in place": a hint recorded
with no confidence, such as a compose variable's, stays below High also
when a pattern replaced the value. A flagged row prints the finding's
`remediation`, which is why a hint's reason must repeat no file text.

The scan, the fleet aggregate and the refine export all write the file
through this one function.

**An unread credential is a file to supply, not a finding.** A file under a
`CredentialStore` (`crates/core/src/redaction.rs`, the one place that names
the directories) whose content was not captured is listed from its
`ContentNotCaptured` row, under a heading of its own, and never counted. Its
advice, there and in the audit report, comes from `CredentialStore::supply`:
advice to add such a file to the image puts a credential in the image. Its
path goes through `row_path`, since a file can be named `token=...`: read the
store off the real path first. In a fleet another host may have read the file,
so never say there that the export holds none of its content.

**A file held twice is listed once** (`crates/pipeline/src/redaction/copies.rs`).
A finding carries no matched text, so two equal findings can be two values on
one line. A field that holds a whole file goes through `Copies::not_yet_found`
with its text as read. Findings go, one for one, only when an earlier copy of
the file held byte-identical text; copies that differ keep both. Wire a new
field that holds a file the same way, and give every copy the same passes: a
compose file's configuration copy once took the patterns alone, so a value only
the compose pass finds shipped in the image while the review called it replaced.
A field that is one line of a configuration file (a sudo rule, a timer's
command, a proxy setting) finds its `Origin` first, and drops a finding equal to
one recorded at that line.

A hint has no line, so it is never matched to a finding: a value in a
sudo rule, a scheduled command, a timer's service, or a compose, `.env` or
proxy file can show a second row, "for you to check", with `--` for the line. That is a documented limit. Do not hide the row by
parsing the line again, since a mistake there hides a real secret.

**A placeholder never goes into executable configuration.** A redacted
value in a file the image reads at runtime is the operator's to replace,
and the review says so. A redacted kernel argument is different: in the
kargs file a placeholder is what the machine boots with, so the kargs
writer leaves the argument out and names it as an install-time step (see
[kernel-arguments-file](kernel-arguments-file.md)); the `/proc/cmdline`
line points at that step. A new writer of executable configuration from
a redacted field needs the same split.

## A raw scan lists what it left, and never in `redactions`

A `--no-redaction` scan has to say which secrets it left without a second set
of rules that could drift. `secrets_in_place`
(`crates/pipeline/src/redaction/in_place.rs`) runs `redact()` on a clone and
keeps only the findings, so a new pass or pattern is in the raw list with no
further work. `render::tests::a_raw_scan_lists_every_planted_secret_where_it_is`
compares that list with a redacted scan's on the sentinel snapshot: when you
add a sentinel to `SCRUBBED`, give it a row there with its path and line.

- **The rows go in `snapshot.secrets_in_place`.** `rule_6_instance_config` and
  `repo_owned.rs` take a finding in `redactions` for a value that is gone, so
  a row there would decline a unit whose configuration ships whole.
- **The list does not settle the state.** `record_late_findings` ends in
  `settle_redaction_state`, which would overwrite `Raw`, and the banner and
  the `-UNREDACTED` name with it. A late raw finding goes through
  `add_in_place`.
- **`redact()` must stay free of side effects.** It runs on a copy only
  because it writes no file and prints nothing.
- **A panic ends the scan, as it does with redaction on.** Every caller runs
  before the tarball or the `--inspect-only` JSON is written, so there is no
  export with a short list. Do
  not catch it: a list that lost a pass reads as clean.
- **A row's path is spelled when the row is made.** Some sections keep a path
  without its leading `/`, and `row_path` gives every row the spelling the
  review groups by. The merge and the counts then compare plain paths: do not
  normalize there again.
- **A row has no field for a value.** The path and the reason go through
  `masked`, since a directory can be named `token=...`.
- **The review dates what it says.** The list is from scan time, and refine can
  take a value out of a file after that, so a line from `advice_in_place` must
  not say that a value was replaced, that it is still there, or that the copy it
  names is the only one. The directories that can hold a copy are named once,
  above the list. The sentinel test fails when an export directory holds a
  sentinel and the review does not name it: add a new one there.
- **A finding a pass forgets is worse here.** A redacted scan has still
  replaced the value; a raw one ships it unmentioned. The compose pass once
  recorded nothing beside another finding in the same file.

## A digest of host content is that content

A hash of text redaction rewrites or withholds is an oracle for the
secret: with the rest of the file known (a stock config, a template), a
guess of `password=<guess>` can be checked against the digest offline.
So no snapshot field holds a digest of host bytes taken before
redaction. `UnmanagedFile.content_hash` was one: the walk ran
`sha256sum` over the host file, and the bundler then shipped a redacted
copy, or none, beside the original's digest, in the snapshot, the
tarball and every fleet aggregate built from it.

The rule now: **a stored digest is of the bytes the export ships, taken
from the copy written**. The walk computes none. `bundle_unmanaged_files`
clears every item's digest, then records one per regular file it wrote,
read back from the written copy (`UnmanagedFile::record_shipped_payload`).
A withheld payload, a credentialed link, any symlink and an
`--inspect-only` snapshot have none. Under `--no-redaction` the shipped
bytes are the host's, as the payload is. The clear comes before the
bundler's first check or read, so a bundle that fails part way leaves no
incoming digest behind: `bundling_keeps_no_digest_but_of_a_copy_it_wrote`
seeds a digest on every kind of row, and
`a_bundle_that_fails_before_copying_leaves_no_digest` fails the first
check.

A snapshot written before this rule is refused, not cleaned: schema 34
exists for it (`schema_33_refused` in all three loaders). Nothing in a
schema-33 payload tells a host-file digest from a shipped one, since an
unchanged file has the same digest either way, so a load-time pass could
only clear every digest or guess.

The fleet merge reads the digest as variant identity, so this is also
what makes two hosts whose file differs only in a secret one variant:
`redact_payload` numbers tokens per payload, so both ship
`password=REDACTED_PASSWORD_1`. A row with no digest is never a
variant's vote. It groups by the one field spec § 6.2's "What is
compared" names (`AggregateMergeable::observation_key`): a link shipped
as read by its target, anything else by its `payload_redaction` with its
cause. Never by its timestamps, size, provenance or decision fields, so
three hosts deploying one link target at different times are one entry.
Each distinct value is an entry naming only its own hosts and showing its
first host's row, with or without a digest elsewhere at the path:

- **Some host at the path has a digest.** The no-digest entries rank
  after every shipped variant and are never `Selected`
  (`unmanaged_rows_without_a_digest_keep_their_own_metadata`).
- **No host at the path has a digest.** The most prevalent entry is
  `Selected`, a tie broken by the hash of its compared value, so a link
  that wins ships when included (`unkeyed_entries_group_by_the_compared_field`,
  `one_link_target_at_different_times_is_one_entry`).

Refine's `validate_select` refuses a selection with no digest, so
the aggregate view offers only rows with one as variants and lists the
rest apart (`UnmanagedFileVariantPayload::unshipped`), with no choice
offered when fewer than two shipped variants remain. A file the snapshot
also holds (an `.env` or compose twin) ships the twin, which the
snapshot pass also numbers per stored text (below), so the same file
redacted on two hosts is one variant
(`env_file_redacted_on_two_hosts_is_one_variant`).

**Placeholders are numbered within each stored text** (spec § 6.2,
decision 39). `redact()` runs one `CounterRegistry`, and every helper
that redacts one stored text (`pattern_edits`, `redact_kernel_cmdline`,
`redact_mount_options`, a `git_remote`, the shadow entries as one file)
calls `begin_text` first, which restarts the numbering and keeps
`issued` snapshot-wide for the hint check. A token then depends only on
its own text: one config file redacted on two hosts whose other files
hold different secrets reads alike on both
(`placeholders_numbered_per_text`). A new helper that takes the registry
for one stored text calls `begin_text` too; one that splits a text into
parts must call it once for the whole text.

Other merged digests (config, drop-in, quadlet, language package
variants) are computed at merge time from snapshot content, which
`redact()` already scrubbed, so they need no such rule. A new stored
digest of host bytes follows this one: take it from what ships, after
redaction, or not at all.
`no_digest_of_an_unredacted_payload_is_exported` plants a `sha256sum`
answer on the mock host and checks that the host file's digest is in no
snapshot or export file.

## A hash with no `$id$` prefix is found only in a credential context

`HashFormat` in `crates/collect/src/password_hash.rs` lists every
crypt(5) encoding redaction knows, and every hash regex in
`redaction/patterns.rs` is built from it. It lives in collect because the
users inspector's shadow pass classes a password field with the same
list (`is_password_hash`), so an account whose hash redaction replaces
also reads `password_status: password_set`; collect cannot depend on the
pipeline. Each format's
`Detection` says where it can be told from ordinary text:

- `Anywhere`: a `$id$` prefix (`$1$`, `$2[abxy]$`, `$3$$`, `$5$`, `$6$`,
  `$y$`, `$gy$`, `$7$`, `$sha1$`), matched anywhere.
- `CredentialContext`: traditional DES and bigcrypt have no prefix at
  all, and BSDI extended DES's `_` is one identifiers start with too: a
  standalone 20-character identifier whose last character ends a DES
  block (`_loadUserPreferences`, a mangled `_ZNSt6vectorIiSaIiEE`) spells
  a BSDI hash, and its 4/4/11 structure and count range tell it from
  neither. A free-floating matcher would corrupt carried code, so all
  three are matched only where a credential is:
  - the second field of an account-file line with a third,
    `name:HASH:...`, in any file the patterns scan (`ACCOUNT_FIELD_HASH`).
    The name follows shadow-utils' rules (`is_account_file_name`):
    `AccountName`'s (a leading `.` is fine, a leading `-`, `.`, `..` and
    an all-digit name are not), or with a machine account's trailing `$`
    any name not starting `-`, so `123$` is an account. A password field
    starting `//` is a URL's authority after `scheme:` unless the line
    goes on as an account row, a third field of `[A-Za-z0-9._,$-]` and a
    fourth after it (`is_account_row_match`): `https://example.org:8443/`
    is kept, `alice://Xy7GAadnWe.:19000:...` and gshadow's
    `team://Xy7GAadnWe.:host$:` are hashes whose salt is `//`;
  - the second and last field of the line in a file whose name contains
    `passwd` (`.htpasswd`, squid's `passwd`), htpasswd's `name:HASH`
    (`LAST_FIELD_HASH`). The name is the line up to its first `:`, spaces
    inside it included (`web ops`), not starting a `#` comment, as Apache
    reads one, and the space, tab, vertical tab, form feed and carriage
    return Apache trims around the line are allowed and kept; no part of
    the match crosses a line break. Elsewhere `key:word` is too common.
    There a URL alone on a line, `https://example.org`, reads as
    `web://HASH` does and is replaced;
  - the value of a credential key (`password=`, `"password":`), which the
    generic credential patterns already mask whole;
  - the whole value of a key whose name holds `password` or `passwd` and
    `hash` or `crypt`, in any order and case (`password_hash`,
    `hashed_password`, `passwd_crypt`), after `=`, `:` or whitespace,
    key and value quoted or not (`HASH_KEY_VALUE`). The hash must be
    the whole value (`is_whole_key_value`): a quoted value's own closing
    quote follows it, and a bare value ends at whitespace, the end of
    the line, or a delimiter that ends a value in its syntax
    (`BARE_VALUE_DELIMITER`): shell's `;` and a YAML or JSON flow
    collection's `,`, `}` and `]`, so `password_hash=HASH;` and
    `{password_hash: HASH, enabled: true}` are read. A character that
    goes on a token (`(`, `-`, `/`, `.`) ends nothing, so a hash-shaped
    prefix is not enough: `/etc/pwhashes` in
    `password_hash_file = "/etc/pwhashes-current"` and
    `_loadUserPreferences` before `()` both spell a hash. Only the key is
    case-insensitive: the hash's last-character class must not be;
  - kickstart's crypted passwords, on a line with `--iscrypted`
    (`is_crypted_kickstart_password`), the options read as pykickstart
    reads them, with `shlex`'s quoting (`kickstart_line`), so
    `'--iscrypted'` and `--"iscrypted"` count: `rootpw`'s password
    argument wherever it stands among the options
    (`KICKSTART_ROOTPW_HASH`), and `user`'s
    `--password=HASH` or `--password HASH` (`KICKSTART_USER_HASH`).
    pykickstart splits with `comments=True`, so an unquoted, unescaped
    `#` ends the argument before it, at a word's start or inside it:
    `'--iscrypted'#note` is `--iscrypted`, and a hash with a `#` comment
    right after it is read. A quoted or escaped `#` is literal. Unlike
    `shlex`, the words after the `#` are still read, so an `--iscrypted`
    in a comment still counts: masking a plain-text password costs
    nothing, and stopping there would keep a hash-shaped one. The
    password, though, is looked for only before the comment: kickstart
    drops the comment, so the password always precedes it. A search of
    the whole line would take the last hash-shaped word, and in
    `rootpw --iscrypted HASH # _loadUserPreferences` that is the
    comment's (BSDI's form): only that word would be replaced, and the
    line-anchored pattern, searched again from that word, cannot come
    back for the hash.
    So the patterns take the first candidate, and the accept check drops
    one that ends past the comment's `#` (`KickstartLine::comment_start`,
    found with the same quoting rules), so a quoted `#`
    (`--gecos="Ops #2"`) starts no comment.

Only the hash span is replaced in each. An unprefixed hash must be
exactly a hash: crypt's alphabet, DES's length (13, or 13 plus 11 per
bigcrypt block, or BSDI's 20), and each 11-character block ending in one
of the 16 characters `.26AEIMQUYcgkosw`, because the last character
carries only 4 bits. That last rule keeps most 13-letter words out
(`role:administrator:rw`), and the trailing `:` keeps out `key:value`
lines; SELinux contexts, `/etc/subuid`, `/etc/inittab` and
`/etc/passwd`'s `x` never fit. Not covered: an unprefixed hash after any
other key (`hash:`, `secret_digest:`) or standing alone in free text,
the cost of not corrupting identifiers, or in any other field
(`/etc/security/opasswd`'s list, smbpasswd's hash fields). Nor is an
htpasswd line whose name starts with Unicode whitespace Apache does not
trim, such as U+00A0: `LAST_FIELD_HASH` refuses any `\s` as the name's
first character, while Apache trims only ASCII whitespace and keeps the
rest in the name. This miss is accepted (Mark Russell, 2026-12-21).

A password field can start with a lock-marker run: `!` locks it, `*`
disables it, and `usermod -L` adds a `!` before whatever is there, so
`!!!HASH` and `!*HASH` occur. The patterns and `split_lock_marker` take
the whole leading run of `!` and `*`, keep it, and read the rest.

The users section keeps raw account rows besides its shadow entries:
`passwd_entries` and `group_entries` as the collector read them, so a
pre-shadow passwd hash or a group password is in them, and
`gshadow_entries`, which the collector writes with `!`. `redact()`
replaces the hash in all four with `account_row_hash`, the same reading
`classify_shadow_line` makes, keeping the lock-marker run and every other
field, so a locked account still reads as locked. With
`preserved_credentials` the hashes are reported and kept in all four.

## Testing it

Assert over the **whole export directory**, not over one named file:
walk every file under the output dir and assert none contains the
fixture credential
(`render::tests::no_export_artifact_carries_a_manifest_credential`). The
leak above lived for five releases under a suite that checked the
sidecar. A test naming one file cannot see the copy two directories up.

Pair it with a credential-free fixture asserting the content comes back
**byte-identical**, which is what catches the reformat-as-scrub
confusion above.

## The class, and the two tests that close it

Four fields had this gap, found one at a time:

| field | also reached | found by |
|---|---|---|
| `non_rpm_software.items[].manifest_files` | the tarball, `aggregate` | audit |
| `containers.compose_files[].raw_content` | — | fixing the first |
| `containers.quadlet_units[].content` | **the built image** | review of the first fix |
| `scheduled_tasks.*.timer_content` | `config/etc/systemd/system/` | review of the first fix |
| `scheduled_tasks.systemd_timers[].description` | the audit report | the sweep test below |

`SystemdTimer` has carried no file content since phase 3 of the units
plan: a local timer's file is a config entry or a drop-in row, scrubbed
by those passes. The other type with `timer_content` was a unit made from
a cron entry, which the scan no longer makes.

`scheduled_tasks.cron_jobs[].crontab`, a personal crontab's text, was
scrubbed from the day it was added, under `/var/spool/cron/<user>`: both
exports stage it into the image. A cron file under `/etc` holds no text
on its row; its config entry does.

The sysctl section (`kernel_boot.sysctl`) was classified when it was
added, not found later: `SysctlSection.runtime` values,
`SysctlFileBody::Read.content` and `link_target`, and
`SysctlFileBody::OutsideLink.target` are scrubbed;
`SysctlFile.dir` and `name`, `Read.redacted` and `redacted_runtime` are
exempt. No sysctl type has a `Default`, so its patterns sit in
never-called functions the compiler still checks for completeness.

**A field written after `redact()` needs its own pass.** The unmanaged
walk runs after `redact()` (`scan.rs`), so no engine traversal sees
`UnmanagedFile.link_target`: `readlink` returns arbitrary bytes, and a
target of `https://u:pw@host/repo` shipped in the snapshot, the `ln -sf`
line and the bundled link. `redact_unmanaged_link_targets` runs as soon
as the walk returns, so `--inspect-only` JSON is covered, and the
bundler screens again whatever target it is about to recreate,
`read_link` fallback included (`screen_link_target`). A credentialed
target is kept masked and the link withheld
(`PayloadRedaction::LinkTargetCredential`), never recreated with the
mask: a masked target points nowhere. The guard now destructures
`InspectionSnapshot` and every section, so a new section field fails to
compile until it is classified; nested types below a section are
destructured only where they carry host text.

None of these was a parsing bug. Each was a content-bearing field nobody
wired into `redact()`. The quadlet one is the sharpest: a
`COPY quadlet/ /etc/containers/systemd/` put an unscrubbed
`Environment=DB_PASSWORD=` line into the built image, at a path systemd
reads at boot, with the snapshot stamped `FullyRedacted` and no finding
raised — and the identical content *is* scrubbed when it arrives as
`services.drop_ins[].content`.

Two tests in `crates/pipeline/src/render/mod.rs` now hold it shut, and
they need each other:

1. **`every_field_of_a_content_bearing_type_is_classified`** destructures
   every content-bearing snapshot struct with no `..` in the pattern, so
   **adding a field stops the build** until someone writes it into the
   scrubbed or exempt group with a reason. A compile error, not a
   convention.
2. **`exactly_the_exempt_fields_survive_the_export`** plants a distinct
   sentinel in every one of those fields, runs `redact()` and
   `render_all()`, and asserts that the set surviving anywhere under the
   export directory is **exactly** the declared exempt set.

Assert only that scrubbed fields vanish and you get an untested half.
That is precisely how `systemd_timers[].description` got through: it was
classified exempt on the reasoning that a `Description=` is prose rather
than a value, nothing planted a secret in it, and a real scan then put
one in the snapshot and in the rendered audit report. **An exemption
nothing exercises is an assumption, not a decision** — so the exempt
fields are planted too, and the test fails if one of them stops
surviving, which means someone wired it and the classification is stale.

When adding a field to a snapshot type: the compile error tells you to
classify it; if you classify it scrubbed, add a sentinel and wire the
field in `redact()`; if you classify it exempt, add a sentinel anyway
and say why in the comment beside it.
