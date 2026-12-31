# Refine export warnings header

`POST /api/tarball` returns the tarball as the body, so what the export
wants to tell the operator travels in the `x-export-warnings` response
header. The constant is `EXPORT_WARNINGS_HEADER` in
`crates/web/src/handlers.rs`.

## The contract

The value is a JSON array of objects, never a bare string:

```json
[{"kind":"notice","text":"..."},{"kind":"failure","text":"..."}]
```

- `kind` is `"failure"` or `"notice"`, the serialized
  `ExportWarningKind` (`crates/pipeline/src/export_warning.rs`).
  A failure is something the operator asked for that is not in the
  export. A notice is worth knowing about an export that is otherwise as
  asked. A client styles by `kind` and never infers severity from `text`.
- `text` is display text, printable ASCII. A keyed entry has no `text`:
  it carries a catalog `key` and typed fields flat beside `kind`, such as
  `{"kind":"notice","key":"image_holds_kept_ssh_keys","users":2}`
  (`ExportWarning::notice_message`, `ExportMessage` in
  `crates/pipeline/src/export_warning.rs`). `ExportWarning::text()` is
  `None` for it; a caller that needs the display form uses `Display`,
  which prints the catalog sentence. Keyed entries count toward the entry
  and byte caps like any other.
- At most 20 entries (`MAX_HEADER_WARNINGS`) and 7 KB
  (`MAX_HEADER_BYTES`, the tail included): the leading run of whole
  entries that fits both, then one more, `"...and N more"`, counting
  every entry left out, whose kind is `failure` when any entry it
  replaces is a failure, else `notice`. So the array is never longer
  than 21. `warnings_header_value` (`crates/web/src/handlers.rs`) is the
  only place the list is bounded: producers return complete lists.
- `[]` when there is nothing to say. Every successful export sends the
  header.

The header has no entry for an included package the export has no RPM or
repository for. The Export dialog says it before the download instead
(`MissingRpmNotice.tsx`), from the package rows' `needs_upload` state, so
nothing in the header repeats it.

## Producers

`ExportWarning` has private fields and two constructors, `failure()` and
`notice()`; producers build entries only through those, so every entry
names its kind (`Deserialize` exists so a test can parse the header
back). `render_refine_export` in `crates/refine/src/session.rs` returns:

- `not_carried_notice` (`crates/pipeline/src/render/not_carried.rs`):
  one notice, first in the list, when the export
  leaves out not-carried packages that own a unit enabled on the source
  host. It reads `not_carried_packages`, the list the `# Not carried`
  block renders for a host and a fleet alike, and filters to entries with
  enabled units. Unit owners are carried by default, so it appears only
  for a held owner, an owner a fleet's hosts do not all have, or once an
  operator excludes one. See
  `not-carried-auto-packages.md`.
- `rpm_va_failed_notice` (`crates/pipeline/src/render/rpm_verify.rs`):
  one failure, right after the not-carried notice, when the scan's
  `rpm -Va` failed and modified RPM-owned configuration may be missing.
- `unmanaged_redaction_notice` (`crates/pipeline/src/render/unmanaged.rs`):
  one notice, right after the failed `rpm -Va`, when included unmanaged
  payloads were redacted before bundling or are left out (not checkable
  for credentials, or a symlink whose target holds one). The scan prints
  the same entry, and its clauses, `unmanaged_redaction_reasons`, are
  the 428 `sensitivity_summary` entries for those payloads, so the
  refusal, the header and the scan's line cannot drift.
- `ownership_notice::export_warnings`
  (`crates/pipeline/src/render/ownership_notice.rs`): two notices, right
  after the unmanaged redaction notice, when the render's ownership plan
  reports anything (§ 5.8 of the carried-file ownership spec), then a keyed
  third, `image_holds_kept_ssh_keys`, when the Image-delivery block writes
  kept SSH keys (`users` is how many users' keys the image holds, from
  `keys_in_image`). The two:
  `OwnershipPlan::export_notice`, the counts of fallbacks, created and
  provisioned accounts, sysusers.d overrides, special bits, world-writable
  and refused paths, ACL and capability findings and gaps, and `Image`
  users, pointing at `audit-report.md`; then the fixed after-deployment
  text. Neither holds host text, and both come from the same plan as the
  Containerfile's ownership lines and the staged modes. The scan prints
  the counts entry on stderr, then the keyed entry's catalog sentence
  when there is one.
  A hand-made fixture whose carried files have no `ownership.paths`
  record falls back on every one and so gets this notice; record the
  paths when a test means to assert `[]`.
  A mock host with no `getfacl` or `getcap` records a detection gap, so
  its export carries both entries too; a test about other entries drops
  the ones `ownership_notice::export_warnings` gives for the same plan.
- `fleet_notices::host_changes_warning`
  (`crates/pipeline/src/render/fleet_notices.rs`): a fleet's
  `host_changes_not_carried` notice of convergence spec § 10, right after
  the ownership entries, at most one: the rows where some host's own
  content is not in the image, counted by reason, with the first three
  paths.
- `not_verified_warning` (`session.rs`): one failure per included package that claimed
  a staged upload the export could not prove. Its `name.arch` is
  sanitized and cut to `NOT_VERIFIED_ID_MAX` (128) bytes.
- `fleet_notices::account_warnings`, last: one `account_ids_differ` or
  `directory_account_ids_differ` notice per account whose ids differ
  across the hosts, or that no id was left to pin, every one, with its
  pinned id, the other ids and their hosts, its recorded directories and
  what that means on a host that keeps its own state. Each line repeats
  the consequence (about 900 bytes), so a large fleet's run of them is
  what the header's byte limit drops first; they go last so it never
  drops an entry ahead of them. The audit report lists every account.

`fleet_notices::export_warnings` is the host changes line then every
account line, which `inspectah aggregate` prints on stderr, uncapped.
Both fleet producers word each line from the catalog, each host value
through `header_value`. A single host has none.

The notice goes first because there is at most one, so the cap can only
ever drop failures behind it. The same rule places any other entry the
cap must never drop: an entry of which there is at most one goes ahead
of every list with no bound, such as the machine-state and repo notices,
which take one entry per override or per ownerless repo file. The failed
`rpm -Va` and the unmanaged redaction notice sit there for that reason; placing it first among failures
was not enough, since twenty repo notices push it into the tail.
`export_header_keeps_a_failed_rpm_va_past_a_run_of_repo_notices` in
`crates/web/tests/api_test.rs` pins it through the real route.

The upload-directory rescan's warnings (`"skipped {name} in the upload
directory: ..."`, from `rescan_upload_dir`) are `String`s returned by
`ensure_upload_dir` and are **not** in this header. Nothing surfaces them
yet (backlog: `inspectah-rescan-warnings-have-no-consumer`).

## Client

The refine UI reads the header in `exportTarball`
(`crates/web/ui/src/api/client.ts`), which returns `{blob, warnings}`.
Parsing is `parseExportWarnings` in `crates/web/ui/src/api/exportWarnings.ts`,
and it never throws, because the tarball is already downloaded when it runs:

- A missing header is `[]`.
- A header that is not JSON, or not an array, becomes one `failure` entry
  saying the warnings could not be read. Entries without a string `text`
  and without a known catalog `key` are dropped and replaced by that same
  entry, once, at the end.
- A keyed entry is rendered from the client's catalog
  (`crates/web/ui/src/catalog/en.json`) into its sentence. An unknown key,
  or a catalog render error, is the same unreadable failure, never a
  thrown error.
- An unknown `kind` is shown as a `failure`, never hidden and never
  downgraded to a notice.
- A list longer than `MAX_CLIENT_WARNINGS` (21: the server's
  `MAX_HEADER_WARNINGS` of 20 plus its tail) keeps the first 20 and ends
  with one `failure`, `"...and N more not shown"`. A well-formed header
  never reaches this; it keeps the dialog bounded if one does. If the
  server's cap changes, change this constant with it.

`ExportDialog.tsx` closes on success when the list is empty. Otherwise it
stays open as "Downloaded, with warnings", with the accessible name
"Export warnings" in place of "Export tarball", and one inline alert per entry:
`failure` as `warning` (the export itself succeeded; the dialog keeps
`danger` for "Export failed"), `notice` as `info`. The text is the alert
title as a React text node, rendered as an `h2` under the dialog's `h1`
(PatternFly's default `h4` fails axe's heading order). Alerts are not
individually dismissable; closing the dialog dismisses them. The
ownership notice's after-deployment entry is long enough to make the
list scroll, so the modal body is a focusable region named "Export
warnings list" (axe's scrollable-region rule).

### The pre-download notice and the dedupe

Before download, the dialog shows the view payload's
`not_carried_notice` when it is non-null, as an `info` alert collapsed to
a count. The count is the `not_carried_packages` rows with
`owns_enabled_unit` set (never re-derived from `enabled_units`). Its "Show
details" button lists those rows and their units in place, and only the
expanded details carry the link ("See all N not-carried packages in
Packages", N being every `not_carried_packages` row), which closes the dialog and has the page (`App.tsx` or `AggregateApp.tsx`, through
`useNotCarriedReveal`) switch to the packages view and
reveal the Not carried group (`NotCarriedGroup.tsx`: expand, scroll,
focus the toggle). Without a handler the expanded
details have no link, never a dead one. How the disclosure is built:
[patternfly-alert-details-disclosure](patternfly-alert-details-disclosure.md).

After download, `withoutShownNotice` (`exportWarnings.ts`) drops header
entries whose `kind` and `text` equal a notice the dialog showed, and
only those. The shown list is the view's `not_carried_notice` plus its
`machine_state_notices`, which the server builds with the export's own
`export_notices`; the dialog shows their substance as the machine-state
info alert (`machine_state_steps`) and the included-identity warning.
For a host and a fleet alike the server builds both from
`not_carried_notice_for` on the same list, so equality is the whole
test; never match on a text pattern. A fleet view fills
`not_carried_notice` as a host's does (`aggregate_handlers.rs`), so the
fleet notice can appear before download, and the same equality check
drops the matching header entry after it. A header
notice that differs (the view and the export drifted) has not been seen
and stays in the list. If nothing is left, the dialog closes as it does
for `[]`. The notice compared is the one the dialog showed, taken from
its props when Export is pressed.

The header is already in the CORS `expose_headers` list
(`crates/web/src/lib.rs`), which matters only for a cross-origin dev page;
the served UI is same-origin.

## Why each byte is safe in a header

Entry text can carry snapshot-chosen names, so two layers apply.
`serde_json::to_string` escapes the C0 range, which closes header
injection. It passes DEL and non-ASCII through, which `HeaderValue`
rejects (a 500 rather than a download), so every snapshot-named string
goes through `sanitize_package_id` first. `warnings_header_value_escapes_c0_and_leaves_the_rest_to_the_sanitizer`
pins the division.

## Why the header stays small

The cap bounds the number of entries, not their size, and a snapshot
chooses how long a package name is. So every snapshot-named string is
also length-bounded, through `sanitize_bounded` in
`crates/pipeline/src/export_warning.rs`: a
failure's id to `NOT_VERIFIED_ID_MAX` (128) bytes, each notice name to
`NOT_CARRIED_NOTICE_NAME_MAX` (64), and the notice names at most three.
`not_verified_warning_bounds_a_hostile_package_id` serializes the worst
case (the notice, nineteen bounded failures and the tail) and asserts it
under 8 KB, the size at which browsers and proxies may drop a header; it
measures about 4.2 KB. A new producer that puts a snapshot string in
`text` uses `sanitize_bounded`, and that test grows a case for it, or,
for a path or a host name, whose `/` and spaces `sanitize_bounded` would
mangle, `header_value` (same file: control and non-ASCII characters to
`?`, cut to a bound). The fleet notices pass every value through
`header_value` at 64 bytes;
`fleet_warning_values_are_header_safe` in
`crates/pipeline/tests/fleet_notices_test.rs` holds a hostile path to
printable ASCII and a bounded line.

Long entries are the other half. The count cap bounds how many entries
there are, not how long each is, and a fleet's account lines are about
900 bytes each, so twenty of them would pass 8 KB. `warnings_header_value`
also stops at `MAX_HEADER_BYTES` (7 KB), keeping room for its tail, and
the tail counts everything it left out.
`warnings_header_value_bounds_long_entries_by_size` in
`crates/web/src/handlers.rs` pins a valid header under the limit, a
leading run of whole entries, an exact tail count, and one entry too long
to fit on its own.

The notice-first order is pinned end to end by
`the_notice_leads_a_failure_from_the_same_export` in
`crates/cli/tests/not_carried_parity_test.rs`.

## The scan prints the notice too

`inspectah scan` has no refine export and no header, but it writes the
same not-carried defaults into its tarball, and an operator who builds
from that tarball never sees the Export dialog. So after the tarball is
written, `run_scan` (`crates/cli/src/commands/scan.rs`) calls the same
`not_carried_notice` on the scan's snapshot and prints it on stderr. On a
stock RHEL 10.2 host:

```
Notice: 5 packages that own a unit enabled on the source host are not carried: audit, audit-rules, cronie and 2 more. See the Not carried table in audit-report.md and the # Not carried block in the Containerfile.
```

- The line is `ExportWarning`'s `Display`: the label is the kind's
  (`Notice`, `Failure`), capitalized like the scan's `Warning:` and
  `Error:` lines on the same stream, never read from the text.
- It is the last thing printed, after the completion summary, in every
  verbosity including `--quiet`: quiet hides progress, not results.
- Nothing goes to stdout. `--inspect-only` prints nothing, because it
  writes neither the audit report nor the Containerfile the text points
  at.
- No cap (there is at most one entry) and the exit status is unchanged.
- Both pointers hold for the scan tarball: `render_all` writes the
  `### Not carried` table and the `# Not carried` block, and
  `the_scan_prints_a_notice_for_not_carried_unit_owners` asserts both
  next to the line. The command needs root and a real host, so that
  test runs the layer under it (collect, `decide_host`,
  `render_all`) and the same `not_carried_notice` and `Display`.

## It is not the record

Every entry restates something the tarball already carries: a demotion
is a `# FIXME` line in the Containerfile, and the not-carried notice
summarizes the `# Not carried` block and the audit report's table.
Truncating the list loses a convenience, not a fact.

## Reading older measurements

Since 2026-11-21 the scan and refine carry packages that own an enabled
unit, so a stock single-host export is back to `x-export-warnings: []`
and the scan prints no `Notice:` line. A fleet export carried the notice
for the unit owners its leaf-only merge dropped until that merge went;
it now carries them as a host does. Before that, from 2026-11-12:

Real-host notes from before 2026-11-12 record `x-export-warnings: []` on
stock exports. On a host with not-carried unit owners (`cronie`,
`firewalld`, `rsyslog` on the RHEL validation hosts) an unchanged export
now carries the not-carried notice, so `[]` is no longer the expected
value there. Those three are the drifted RHEL 10.2 host's owners. A
stock host also lists `audit`, plus `audit-rules` on RHEL 10.2 and
`insights-client` on RHEL 9.8, so its line names three and ends
`and 2 more`: see
[real-host-validation-runs](real-host-validation-runs.md).
