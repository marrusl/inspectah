---
name: web-disposition-contract
description: The refine web API sends `Disposition` as a three-variant tagged union (decided, locked, informational), not a bool, and every single-host row DTO and the aggregate row send `disposition`, `level` and `advisories` in place of `include`, `locked` and `attention_reason`; the TypeScript layer must branch on `kind`, every operator write goes through `with_edit`, and `adapter.rs` must restore config advisories from the original snapshot because the view is classified from the projection. Section stats partition into included/excluded/informational, counted with core's `bucket`.
---

# Finding Dispositions Across the Web API

`Disposition` (`crates/core/src/types/finding.rs`) reaches the
single-host refine web UI two different ways,
and the two have different failure modes.

## 1. `PackageEntry` / `ConfigFileEntry` — the enum crosses intact

`ViewResponse` carries `RefinedView` under `#[serde(flatten)]`, so
`packages[].entry.disposition` and `config_files[].entry.disposition`
serialize the core enum directly:

```json
{"kind": "decided", "include": true, "edited": false}
{"kind": "decided", "include": false, "reason": {"kind": "machine_state", "member": "hostname"}, "edited": true}
{"kind": "locked", "reason": {"kind": "incompatible_service"}}
{"kind": "informational", "advisory": {"advisory_type": "modernization", "rationale": "…"}}
{"kind": "informational"}
```

**Only `decided` has an `include` key.** A locked row never ships and
offers no decision; an informational row offers no decision either. The
TypeScript type is a discriminated union (`Disposition` in
`api/types.ts`) and the predicates live in `api/disposition.ts`:

- `isIncluded(d)` — mirrors `Disposition::is_included()`
- `isToggleable(d)` — `kind === "decided"`
- `advisoryOf(d)` — the advisory an informational row carries

No single-host row carries a `locked` field: a row's lock is
`disposition.kind === "locked"`. A locked row's words are its
`LockReason`'s catalog label (`lockLabelOf` in `api/disposition.ts`),
never a slug.

**One control draws a row's disposition** (convergence spec § 9.3 item
2): `DispositionControl` (`components/DispositionControl.tsx`) takes the
row's `disposition`, `level` and `advisories`, the fleet counts when there
are any, the row's `ItemId`, the switch's accessible name, the pending
state and `onChange(include, acknowledged)`. The disposition alone decides
what it draws: a switch on `decided`, a lock with its reason's catalog
label on `locked`, neither on `informational`. A decided row's default
reason shows as its catalog label and sentence, a locked row's lock reason
as its sentence, and the advisory list, headed "Advisories", holds an
informational row's stored advisory (label and stored rationale) and then
each carry advisory (label and catalog sentence). The single-host
consumers are `DecisionItem`, the single-host `PackageList` rows (an
excluded repository's rows in `ExcludedZone` included), the unit
state rows (`ServiceSection`, from `unitRowPresentation`, which hands the
control no advisory on a declined or locked row), `MachineStateGroup` and
`CrontabSwitch` (a personal crontab's row in Scheduled Tasks).
Drop-in, default-target and the other section rows keep their own
checkboxes. The fleet consumers are
`AggregateItemRow` and the fleet `PackageList` rows, an excluded
repository's rows in `ExcludedZone` included, which pass the row's
`prevalence` as the fleet counts (`ExcludedPackage.prevalence`). The control renders them from the
catalog (core `types::aggregate::FleetCounts`, built by
`fleetCountsMessage`): `fleet_host_counts`, "on 20/20, included on 15, 3
by an edit", or, in the percent display, `fleet_host_shares`, "on 100%,
included on 75%, 3 by an edit"; each `without` form drops the edit
clause when no host edited the row. The counts are a button styled as
the prevalence badge: a click switches every fleet row between the two
displays (`usePrevalenceDisplay`, provided by `AggregateApp`).
The fleet package list has no column of its own for them: its
Prevalence sort control sits beside the Packages one (`SortHeader`'s
`grouped`) and its rows draw no right-hand column. `aria-sort` is on each
sort `columnheader`, never on its button. The detail pane beneath an expanded row keeps the counts
in its Prevalence field but not the advisory list, which the row's
control already shows.

- **Fleet pending state.** `AggregateApp` runs every fleet toggle through
  `usePendingGuard`, keyed by the row's JSON `item_id`, and holds the key
  until `useAggregateMutation`'s `mutate` promise settles: after the op
  and the view refresh that follows it, or when a failure drops the
  queue. The rows and the package list read the keys as `pending`, and
  the guard refuses a second activation from any path.

- **Layout.** The control's root and the grid cell that holds it
  (`inspectah-decision-row__control`) are `display: contents`, so the
  decision line sits in the row's line and the notes take a line of their
  own after the row's other cells. Put it in a wrapping flex line.
- **Row shortcuts.** A row's Space or `x` calls the control's
  `requestChange()` through its ref, never the op directly, so the `warn`
  confirmation cannot be skipped from the keyboard.
- **Descriptions.** The switch is described by the control's notes. A row
  with no switch (locked, informational) names the notes in its own
  `aria-describedby` through the `notesId` it gives the control; check
  `hasDispositionNotes` first, since a description must name an id that
  exists.
- **Wording.** A `warn` include opens the control's confirmation, with
  focus on Cancel and back on the switch once it closes. A row passes its
  own wording as `confirmation`: packages use `packageWarnConfirmation`
  (`components/packageConfirmation.tsx`), machine-state rows their reason's.

Never read `.include` directly and never fall back to `?? true`. That
fallback is what shipped advisories to the browser as items the user had
chosen to bake into the image, with toggles the session refuses.
`crates/web/src/error.rs` maps both refusals to 422, so a UI that still
offers the toggle produces a visible error rather than a silent no-op.
An op on a `Locked` row (`SetInclude` either way, `SelectVariant`,
`EditVariant`, `DiscardVariant`) is refused the same way, with the body
`{"error": "row_locked", "item_id": ...}`: keys and typed data, no
message. Each key-only refusal (`REFUSAL_KEYS` in `error.rs`:
`row_locked`, `locks_contradicted`, `warn_unacknowledged`,
`warn_rows_left_unchanged`, `batch_not_accepted`,
`bulk_include_not_accepted`) has a catalog entry, and the UI's `ApiError` takes its message from the catalog when
`error` is a catalog key (`errorText` in `api/types.ts`); any other
`error` is shown as sent.

**A no-op is not a failure.** `RefineError::NoopTarget` (a repo or group
switch, a machine-state decision, or an Exclude all batch that moves
nothing) is a 422 whose `error` is free text starting `nothing to
change:`, not a catalog key. The UI recognizes it by status 422 plus that
prefix (`NOTHING_TO_CHANGE_PREFIX` in `components/repoControl.ts`, which
the Exclude all announcement in `components/ExcludeAll.tsx` imports; `MainContent` keeps its own
copy for machine-state rows). Where the UI says anything about it, it
words it as a statement, never as "failed" or "not saved"; every other
error keeps its failure wording.

**An Exclude all with no target is refused, not a no-op.** A batch
whose rows are all already excluded is the `nothing to change:` no-op
above. A batch that resolves no row at all (every row informational or
locked, or a section with no decision row, such as Kernel & Boot) is a
422 `advisory finding is not toggleable: no row in <slug> takes a
decision`, the refusal an op on an advisory row gets: a 200 there let the
sidebar announce an exclusion that never happened. The UI must not offer
it in the first place: the view's `batch_exclude_targets` maps every
slug `/api/batch-toggle` accepts to the length of the batch
`batch_exclude_ops` (`handlers.rs`) would build, on a single host and a
fleet, and `useExcludeAll` (both sidebars) renders a section's kebab, and with it the Ctrl+Shift+X wrapper, only where that
count is above zero. Build the count from the same function as the
handler; a client-side count of view rows misses sections the view does
not carry (SELinux, non-RPM software).

**An Exclude all batch holds one op per item.** `decided_items` walks the
snapshot, where a fleet has an entry for each version of an item, so
`batch_exclude_ops` drops the repeats by `ItemId`. Packages are the
exception: they come from the view's rows. A dependency the list leaves out
is decided too, and excluded by name it would stay out when the package that
needs it is included again. A compose file is in the batch on a fleet only:
the single-host page has no switch to include it again. A test of what a
package exclusion exports needs the scan's defaults (`crate::scanned`): on a
hand-built host a dependency is included, and its unit commands stay. A new
kind with a switch must be added to `decided_items`:
`aggregate_dto_test::exclude_all_covers_every_switch_of_a_fleet_section_once`
compares the batch with the switches the fleet view sends.

**The `warn` acknowledgement** (convergence spec § 9.1, decision 33).
`SetInclude` and the three variant ops carry `acknowledged: bool`,
default `false`. `RefineSession::check_acknowledgement` refuses, with
`RefineError::WarnUnacknowledged` (422 `{"error": "warn_unacknowledged",
"item_id": ...}`), an op after which the row it names is included at
`warn` (`Disposition::level`) and ships something it did not before: its
include, its selected variant or that variant's content changed. The
test compares `warn_shipment` before and after the op, so an exclusion,
a discard of a variant that is not selected and any op on an excluded
row pass without it. A `warn` reason is written on a package
(`unknown_provenance`) and a config path (`machine_state`,
`machine_state_varies`); `may_be_warn` reads the opened snapshot, since
no op writes a reason.

**A matched upload settles `unknown_provenance`, and only while its file
does.** The proof is the staged file, never `PackageEntry.uploaded`,
which deserializes with the scan and survives the file being deleted or
replaced. `settled_uploads` (`crates/refine/src/session.rs`) names each
package that is `uploaded`, has the reason, and whose staged file
`verify_staged_upload` (the export's check) proves now: a regular file
in the prepared upload directory whose header names the package's name
and arch. It covers excluded packages too, which the export's
verified-upload map does not. The set holds each package's name and arch
as separate fields, not the joined `name.arch`: a snapshot chooses both,
and `custom-tool.x86` for `noarch` spells the same as `custom-tool` for
`x86.noarch`, so a joined key would let one package's upload settle the
other. `RefineSession::upload_settles` reads that set, and so does
everything else: both pages' views send a settled row
(`adapter::settled_disposition`) without the reason, so at `plain` with no label, sentence or
confirmation; `check_acknowledgement` passes its include; the
projection keeps the reason, which is the scan's and is exported.

The two acknowledgements are recorded differently. An operator's is
`acknowledged: true` and stands whatever happens to an upload. An
upload's is an include recorded with `acknowledged: false`: only a
settlement lets one in (`check_settled_include` refuses the rest with
422 `warn_unacknowledged`), and `project_history` gives it effect only
while the package is settled. Once the upload is removed, deleted or
replaced, the include leaves the row as a cascade does: excluded at
`warn`. So removing the upload drops the include, a redo of it does
nothing, and a resumed session with the upload gone leaves the row
excluded. Replay does not refuse such an include, since it ships
nothing (decision 33's test compares what ships).

**When it is read again.** The set is recomputed on every
`recompute_view`, and `revalidate_uploads` reads the disk again and
recomputes the view when it changed: `GET /api/view` and the export
call it. An op reads the set first too, but recomputes the view for a
change only once: its own recompute covers it when the op is recorded,
and `apply_with_outcome` recomputes when it is refused or changes
nothing. The checks in between read the projection, which reads the set
itself; the repo no-op check reads the view (`repo_state`), so a repo op
gets the recompute first. Recomputing for the change and again for the
op parsed every repo file twice over
(`an_op_after_a_settlement_change_parses_repo_files_no_more_than_one_without`). `resume_from` rescans an
existing upload directory (`ensure_upload_dir`) before building the
view, so a settled include survives a restart while its file does. A
refused upload never sets `uploaded`, so the warning stays. A repo cascade and a group switch never
acknowledge: `cascade_include` leaves an excluded `warn` row unchanged
and the op's `OpOutcome::left_unchanged` lists it, which `/api/op`
returns as `left_unchanged`. A switch that would move nothing but such
rows is refused instead of recorded as an empty step:
`RefineError::WarnRowsLeftUnchanged`, 422 `{"error":
"warn_rows_left_unchanged", "item_ids": [...]}`, so the client still
names each row (`leftUnchangedRefusal` in `MainContent`). The fleet page
announces both the same way: `useAggregateMutation` hands the op
response's `left_unchanged` to `AggregateApp` before it fetches the
aggregate view again, and `AggregateApp`'s error handler reads the
refusal, each into the same toast. The fleet view also sends
`not_carried_packages` and `not_carried_notice` from the session's
decisions, and `AggregateApp` passes them to the export dialog and the
rows to `NotCarriedGroup`, as the single-host view does. Only a confirmation dialog in the UI sets
`acknowledged`: the shared control's confirmation on a `warn` row, and
the dialog `MainContent` and `AggregateApp` each show for an include from
the Not carried list. Every op
the control sends carries `acknowledged`, `false` outside its
confirmation.

## 1a. `ContextItem` — the reference-row decision path

Reference sections (`ReferenceSection`, `crates/web/src/web_types.rs`)
render rows as `ContextItem`, which carries one optional decision field:

```rust
pub struct ContextItem {
    // ... id, title, subtitle, detail, searchable_text ...
    pub decision: Option<ContextDecision>,
    // ... unit_link, ownership: per-row-kind fields ...
}
```

`decision` (`item_id: ItemId`, `disposition`, `level`: the disposition and
`Disposition::level(false)` of the row it governs) is present when the
row is the place a `SetInclude` op targets. The TypeScript `ContextItem`
carries it as `decision?`. A reference row carries no advisory. The
other optional fields each belong to one row kind (a scheduled timer's
`unit` and `unit_row`, a firewall zone's `ownership`). Every optional field is
`#[serde(skip_serializing_if = "Option::is_none")]`, so a plain
reference row carrying none of them serializes byte-identically to the
pre-phase-0 layout. This is the only byte-identity guarantee the
design makes.

`adapter::context_decision()` is the single place that fills `decision`:
it returns `Some` for a decided row that is not a machine-state row and
for a locked one, and `None` for an informational row, so a row that
offers no decision renders with no control to offer.

## 1b. Row identity: mounts and Scheduled Tasks

**Mount row ids are source, identity and occurrence.** The Mount points
section (`storage`) sends its rows in subsections `fstab`, `mounted`,
`lvm` and, only when it has rows, `credentials`; the three mount groups
are sent even when empty, and none when every source is. Each row's id
is the JSON array `["fstab", mount_point, n]`, `["mount", target, n]`,
`["lvm", vg, lv, n]` or `["cred", mount_point, credential_path, n]`
(`MountRowIds` in `adapter.rs`), `n` counting earlier rows of the source
with equal fields. Paths alone collide: the fstab and live rows for `/`,
two swap lines with mount point `none`, a repeated fstab line. The four
groups send no `display_name`: the UI names them from
`catalog/sectionText.ts`. Storage
keeps its wire text, "Storage", which the fleet shows; the single-host
catalog overrides it with "Mount points".

**Scheduled row ids are kind and source.** `adapter::generic_row_id`
builds them from `GenericRefItem.scheduled` (`ScheduledSource`, set by
the reference projection):

| Row | Id |
|---|---|
| Cron job | `cron:<path>` |
| Collected timer | `timer:<path>`, or `timer:<name>` when the snapshot records no path |
| Instance timer described from its template's file | `timer-instance:` and the JSON-encoded `[path, name]` |
| At job | `at:<file>` |

The kind ends at the first `:` and contains none, so rows of two kinds
never share an id, and within a kind the source is unique. Names are not:
a shadowed timer's `/etc` and vendor files share one. A shared
id is a shared React key, DOM id and GlobalSearch key, so search and
reveal land on the wrong row. Rows of other reference sections keep the
projection's ids.

**A cron row's switch is in the view, not in the sections.** The view's
`cron_files` has one row per cron job, joined to its Scheduled Tasks row by
`cron:<path>` (`cronRowId` in `components/crontabs.ts`). `path` is the path
as recorded, with no leading `/`, and the `CronJob` op key; `host_path` is
the one to show. `disposition`, `level` and `advisories` are on a row
together or not at all: present on a personal crontab the export can carry
(`CronJob::has_switch`), absent on a cron file under `/etc`, which its
Configuration Files row decides, and on a crontab the export cannot carry.
Absent means no switch, and the row is not counted: the sidebar and the page
both read `crontabSwitches`, and Exclude all, its target count and the fleet
row read `has_switch`. An unresolved
credential hint on it is the carry advisory `unresolved_redaction_hint`.

**What the image does with a scheduled task is an `outcome`,** a catalog
key from `crates/core/src/types/task_outcome.rs`. An op can change a cron
file's and a local timer's, so theirs are in the view: `cron_files[]`, and
`local_timers[]`, joined by row id. An at job's is on its section row.
`crates/refine/src/projection/scheduled.rs` sets them, first match first,
from what computes the export: `crontab_fate`, `staged_writes`, and the
unit plan's `planned`, `declined` and `package_is_absent`. Do not read the
snapshot's rows for something one of those says, or the page and the
Containerfile disagree. The page joins the two in `components/scheduledTasks.ts` (`taskRow`),
which also names each row's links. `crates/web/tests/scheduled_outcome_test.rs` holds
each outcome to the rendered export. A cron row's jobs do not change, so
they are on its section row; the view holds none of a crontab's text. A
cron file that comes with its package and has no Configuration Files row
has no outcome, because the export does not touch it.

Paths are not unique either. An instance timer found by its link is
described from its template's file and records that file as its `path`,
the evidence its row shows, so `worker@.timer`, `worker@a.timer` and
`worker@b.timer` all record `etc/systemd/system/worker@.timer`. A timer
whose path's file is not `<name>.timer` (or `<name>`) is therefore
`timer-instance:` and `[path, name]` as JSON, never the two joined with a
separator, since a path and a unit name can both hold `:`. A timer that
describes its own file keeps `timer:<path>`. The JSON form holds quotes,
so a test that looks a row up by DOM id compares strings, as reveal does,
never through a CSS attribute selector.

**Reveal matches test ids exactly.** After a navigation, App finds the
target row by comparing each `data-testid` as a string
(`elementByTestId` in `components/packageRow.ts`). Do not build a CSS
selector from an item id: ids are host data, and a unit name can hold a
literal backslash (`backup\x2djob.timer`), which a selector reads as an
escape, so the link opens the section and focuses nothing.

A package or a user has its own branch: `packages:<name.arch>` finds the
package's row, else its row under Not carried, else its member line in a
package group, and `users:<name>` the user's card. The row must be on the page in the render that sets the
reveal: a collapsed group opens itself (`MachineStateGroup`,
`NotCarriedGroup`, `ExcludedZone`, `GroupRow`, "From packages"), and `MainContent`
drops a repository filter that could hide a package.

A fleet's package hit has its own reveal in `AggregateApp`, which clears
the repository filter. Both pages find the row with `findPackageRow`
(`components/packageRow.ts`): `package-row-<name.arch>` in the list, else
`excluded-package-row-<name.arch>` under "From excluded repos", whose
checkbox or Upload button takes focus. Both hand `PackageList` the name as
`revealPackage`, which opens that area when it is collapsed. A package with
no row and no member line ends the reveal, so a later view that has one does not take focus.

A single host draws the members of a `renderable` package group only inside
its `GroupRow`, as `group-member-<name>`, with no arch. `revealPackage`
opens the first such group that holds the package, all members shown when it
is past the first five, and `findGroupMember` finds the member, which takes
focus itself. The fleet view sends no package groups.

The `units` section is the exception: it finds its row by `data-unit-key`
(section 1c), and `REVEAL_TESTID_PREFIXES` does not apply to it. The
prefixes stay for every other section.

## 1c. Units: link rows, records and the default target

`/api/view` passes the projection's unit views through untouched
(`ManualLinkView`, `UndeterminedInstallView`, `DefaultTargetView`), so the
TypeScript types mirror serde exactly. Four wire forms are easy to get
wrong:

- **`ManualLinkView.cause` is externally tagged.** Six causes are bare
  strings (`"static_unit"`); `undetermined` is an object,
  `{"undetermined":{"reason":"upheld_by"}}`. Branch on `typeof`, never on
  string equality alone (`causeName` in `ServiceSection.tsx`).
- **`ItemId::DefaultTarget` has no `key`.** It is `{"kind":"DefaultTarget"}`,
  the one item id without one, since a snapshot records at most one
  default target. Code that reads `item_id.key` from an arbitrary item
  breaks on it.
- **Absent versus `null`.** `default_target` is absent, not `null`, when
  the host records none. `DefaultTargetView.declined` is `null`, not
  absent, when the target is carried. A unit row's `also` and
  `install_drop_ins` are absent when empty.
- **A unit row's `instance_of`, `required_config` and `data_paths`.**
  `instance_of` (the template) is absent on a unit that is not an
  instance. `required_config` and `data_paths` are always present, as
  plain lists, empty for a plain unit, so the TypeScript type has them as
  required `string[]` and every hand-made unit row, in a Vitest factory or
  an e2e fixture, carries both. Unit rows reach `/api/view` through
  `ServiceDecisionDto` in `crates/web/src/adapter.rs`, which copies fields
  one by one from the projection's `UnitStateView`, so a new projection
  field reaches the browser only once the DTO names it. The units list
  shows the three under the row (`instance-of-<unit>`,
  `required-config-<unit>`, `data-paths-<unit>`) and ties them to the
  row's toggle. A carried instance's § 10.8 data advisory is in the
  row's `advisories` (`unit_row_advisories`), with its other carry
  advisories; the row's disposition control lists them, never on a
  declined or locked row. A
  drop-in's full-shadow sentence is its `full_shadow` advisory's.
- **Link rows and undetermined records have no toggle.** They carry no
  `include`; their state follows the unit's install files, and
  `not_applied` lists the files the export leaves out, absent while the
  advisory applies.

**Row identity in the Systemd units section.** Two identities, each built
by one function in `unitOutcome.ts` and spelled nowhere else:

- **Row key**, `rowKey(record)`: `JSON.stringify([kind, ...identity])`,
  the row's logical identity. Unit state `["unit_state", unit]`, drop-in
  `["dropin", path]`, default target `["default_target"]`, link
  `["manual_link", relation, parent, unit]`, undetermined install
  `["undetermined_install", unit]`, mount finding
  `["mount_finding", unit]`. JSON, never a joined string, because a unit
  name can hold `-`, even `.service-` (`a.service-b.service`), and a
  joined key gives two links one id. Every row carries it in
  `data-unit-key`, on the element that carries its row test id. Global
  search entries and "Go to owner" send it as the item id.
- **Occurrence key**: the row key, `#`, and the record's ordinal among
  records of its own list with the same row key. A snapshot can hold a
  true duplicate (two records with one row key), and React reconciles
  repeated sibling keys wrongly, so the occurrence key is the React key,
  the pin, the roving tab stop and the focus key. It never reaches a DOM
  id, a URL, `data-unit-key`, a search entry or a test id, and nothing
  parses one.

The `units` reveal resolves the item id through `rowKeyForItemId`: a bare
unit name is always the `unit_states` row, and an id that starts with `[`
resolves only when it is exactly the bytes `JSON.stringify` writes for a
known kind and identity length, so a lookalike names no row. It then finds
the first row in document order whose `data-unit-key` equals the key,
compared as a string (`elementByUnitKey` in `App.tsx`). Anything that
navigates into the section sends a row key or a bare unit name.

A later occurrence of a duplicated row gets DOM ids of its own (a
generated suffix on today's ids), so its `aria-describedby` names its own
notes, while test ids stay shared with the first. Never look a note up by
`<prefix>-<unit>` id; use the test id. A units global search entry carries
its text on the entry (`searchText`), never in `searchTextMap`, whose bare
and `sectionId:itemId` keys could hand one entry another's text.

Every rule of the section (keys, outcomes, counts, group order, the group
header's badge and accessible name (`groupHeader`), what a row shows
(`unitRowPresentation`, `dropinRowPresentation`, `defaultTargetPresentation`,
`reportedRowLabels`), where focus goes after a removal
(`focusAfterRemoval`), which key presses a
row ignores (`rowKeyIgnored`), what is
visible under the filter, query and pins, the reveal plan, the empty
states, the filter bar's presentation and the order of shown rows) lives
in `unitOutcome.ts`. `useUnitsSectionState.ts` holds the React state and
calls those functions; `ServiceSection.tsx`, `UnitGroup.tsx` and
`UnitOutcomeFilter.tsx` render. A rule added to a component cannot be
tested without React and drifts from search and reveal, which share the
same functions.

The default target's pending-guard key is `["default_target"]`.

**Testing the units section in Vitest.**

- A test that loads a JSON fixture uses `import.meta.glob`:
  `tsconfig.json` has no `resolveJsonModule`, so a direct import fails
  `tsc`.
- `localStorage` is not defined in this jsdom environment; stub it with
  `vi.stubGlobal("localStorage", ...)`, as `Sidebar.test.tsx` does.
- PatternFly 6 `Label color="grey"` renders no `pf-m-grey` class; assert
  grey as the absence of a colour modifier.
- State set in an `onFocus` handler needs `act(() => el.focus())`.
  `blur()` on a disabled, focused checkbox does not move focus in jsdom,
  so a test of focus during a pending op starts from a focused row.
- Opening a section moves focus to its first `role="row"` a frame later,
  unless a text field took focus in between (Ctrl+K, `/`, a click in a
  search box): the newer request keeps focus. On mobile, closing the
  navigation overlay first focuses the hamburger a frame later, under the
  same rule, and the section's frame still replaces it; both frames share
  `focusMovedIntoTextField` in `App.tsx`. A test that starts after
  navigation waits two animation frames once the heading appears; a test
  of the race itself queues `requestAnimationFrame` callbacks and releases
  them by hand, as `FocusAndNavigation.test.tsx` does.
- A child that must change state its parent owns cannot call the setter
  during render (React warns). Set a request state in render and hand it
  over in a `useLayoutEffect` that resets it; the parent's update then
  flushes before paint and before a `requestAnimationFrame` lookup.
- Vitest does not process CSS, so a style a jsdom test must see is inline.

The fleet view shows none of these rows and still calls its section Services.

## 2. The hand-built decision DTOs: `disposition`, `level`, `advisories`

Every single-host row DTO sends three fields in place of `include`,
`locked` and `attention_reason` (convergence spec § 9.2):
`ServiceDecisionDto`, `DropInDecisionDto`, `QuadletDecisionDto`,
`FlatpakDecisionDto`, `TunedDecisionDto`, `DefaultTargetDto`,
`LanguagePackageEnvDto`, `UnmanagedFileItemDto`,
and the account rows (`UserGroupDecisionDto`, the core row flattened).
Package and config rows (`PackageRowDto`, `ConfigFileDto`) keep the
disposition on `entry` and add `level` and `advisories` beside it.

- `disposition` is the row's `Disposition` as the projection holds it,
  reason and `edited` included.
- `level` is `Disposition::level(false)`: `plain` or `warn` on a decided
  row, read from its reason, `locked` on a locked or informational row.
  The UI never derives it. `adapter::SINGLE_HOST` names the `false`.
- `advisories` are `CarryAdvisory` values (`{"key": ..., <typed
  fields>}`), never text: a unit row's from `unit_row_advisories`, a
  full-shadow drop-in's `[{"key": "full_shadow"}]`, and none on the
  other single-host rows. The UI takes each sentence from the catalog
  (`advisorySentences`).

`UnmanagedFileItemDto` also carries `withheld`, as a config row does,
found by the row's recorded `path` and present only on an included row: a
file under `/etc/systemd/system/` is withheld there
(`UnmanagedUnitPath`).

**Machine-state rows** (`MachineStateRowDto`, `adapter::machine_state_rows`)
send `disposition` and `advisories` on a row that holds content, and
neither on a withheld row, whose `override` is `never`. `override` on a
row with content is the disposition's level. The UI reads a row's
inclusion through `rowIncluded` (`MachineStateGroup.tsx`).

**The aggregate row** (`AggregateItem`, `crates/web/src/aggregate_handlers.rs`)
sends the same three fields, with `level` read for a fleet
(`Disposition::level(true)`, the handler's `FLEET`), so a
`machine_state` reason on a member that names the machine is `warn`.
Its `advisories` join, in this order: the row kind's own (a unit row's
from the decision projection, which reads `unit_row_advisories`; a full
shadow's `full_shadow`), the fleet winner's (`tied_winner`,
`minority_winner`, `payload_differs`, `content_not_read`, from core's
`advisories_by_item`, one walk of the snapshot per view), and the
ownership ones of the file the row stages (`FleetOwnership::paths`).
No report shows the winner advisories on a row, so this list is where
an operator sees them.

- **A fleet package row's RPM fields follow the export's route.** They have
  the single-host entry's names (`repoless_annotation`, `repoless_cached`,
  `uploaded`, `uploaded_version`), but `PackageRpm::of`
  (`crates/web/src/package_rpm.rs`) asks `route_for` first. A package the
  export installs from a repo the hosts keep disabled sends none of them,
  though the snapshot's row is annotated, and `repoless_cached` is true
  only when the export copies the RPM. An excluded package whose repo the
  export lost has no annotation in the projection, since
  `demote_lost_routes` annotates only included ones; its row sends the one
  it would get (`lost_route_annotation`), so the label shows before the
  operator includes it. The page's "RPM needed" and "RPM from host cache"
  labels (`fleetRpmPackages`, `FleetRpmState`) read nothing else. A
  single-host row with an annotation goes through the same function in
  `adapter.rs`, so its Upload button and labels follow the route too. One
  without an annotation sends none, whatever its route, and keeps its
  switch. The
  sentence beside "RPM needed" names the repo when its switch reads off
  (`repoToTurnOn`), since turning it on installs the package with no RPM;
  "From excluded repos" says that once for all its rows. A fleet row keeps
  its switch, with Upload or Remove beside it (`FleetRpmButton`). An
  excluded package of a repo that is off gets no Upload on either page
  (`offersRpmUpload`): including it comes first. `scanned_version` goes
  with `uploaded_version`, for the row to show both.

- **The section a row is listed in decides nothing.** The aggregate
  section DTO has no `is_decision_section`, and the UI has no
  `decidesHere`. A row's switch is its disposition's (`DispositionControl`),
  and whether it opens its variant view or detail pane is
  `opensDetail` (`AggregateItemRow.tsx`): every row but one another
  section decides (`shadowed_by`, or `version_note` for its version alone),
  whose variant ops the server refuses. The
  summary's `variants_without_picker` counts the rows with variants
  that offer no picker by the same two facts (`offers_variant_picker`:
  a kind `variant_ops::item_path` names, not locked, and neither field), per section id,
  leaving out a section with none.

- **Aggregate section ids are registry ids** (spec § 9.3 item 3). Every
  aggregate section takes its id and display name from
  `SectionGroup::member_sections` (`crates/pipeline/src/section_group.rs`),
  the registry `/api/groups` serves: `build_section` looks the label up
  by id and panics on an id outside it, or on a registry section with no
  label. Every registry section has a `label` today; a `None` label
  would mean a section the UI catalog names (`catalog/sectionText.ts`),
  `/api/groups` would send no `label`, and the fleet must never send
  that section. So the fleet's Configuration
  Files are `config`, Scheduled Tasks `scheduled_tasks` and Non-RPM
  Software `non_rpm_software`, in `sections`, in `stats` and in
  `summary.actionable_variant_items`. The registry has no `compose`: the
  compose rows are sent in `containers`, beside the quadlets and
  flatpaks, as on a single host. `every_aggregate_section_id_is_a_registry_id`
  (`e2e_fixtures_test`) holds every preset fleet, and one with a row of
  every kind, to the registry. A new aggregate section takes a registry
  id, or the registry gains it first.
- **The fleet sidebar is the groups endpoint's.** `AggregateApp` reads
  `/api/groups` with `useGroups`; `AggregateSidebar` lists the registry's
  groups in order, each with the member sections the view sent, joined by
  id, and hides a registry section the view did not send and a group
  left empty. The static `is_triage` decides nothing. Until the groups
  answer, it lists the sent sections flat in the server's order, then
  regroups them, which replaces every link. The sidebar keeps the section
  whose link has keyboard focus and focuses its new link after the
  regroup, unless the focus moved elsewhere meanwhile (Vitest and
  `aggregate.spec.ts` hold `/api/groups` to test it). A test that clicks
  a sidebar link still waits for a group (`section`) first, or it clicks
  a link that is about to be replaced. Number keys follow
  `sidebarSectionIds`, the sidebar's order, and search, banner links and
  machine-state search results (`config` in fleet mode) use registry ids.

- `prevalence` is the one home for host counts: `count` (hosts where the
  item is present: a variant row's `aggregate_count`, else its `count`),
  `total`, `included_on`, `edited_on`, `no_decision`, `explicit_on`
  (packages only) and `reasons`. `triage` is `{ bucket, reason, zone? }`
  and carries no count.
- **One rule sets `triage.zone`, and with it a row's group**: `row_zone`,
  which `AggregateItem::new` calls for every row, so a section builder
  never sets a zone. Hosts that hold more than one version or state put the
  row in `Divergent` (`AggregatePrevalence::hosts_differ`, or an
  ownership advisory); any other row goes by its host count. Packages go
  by host count alone, and the System Tuning rows and a two-host fleet
  have no zone. A version the operator wrote has no prevalence, so a
  builder of rows with versions passes `recorded_prevalence` of every
  entry at the path, never the selected entry's own, or an edit would
  move the row. A row no scan recorded is in the first group, and a row
  with no zone is never sent in `consensus`. The page's names are
  `ZONE_LABELS` in `ZoneGroup.tsx`; the wire values stay. A new kind of row
  needs a case in `every_row_kind_is_grouped_by_one_rule`.
- **What could not be compared is a note, never a move.** `comparison_note`
  is core's `ComparisonNote`, a catalog message:
  `redacted_values_may_differ` or `not_fully_compared`. A builder passes
  what it knows as `HostCopies`, and `AggregateItem::new` drops the note
  from a row one host has or whose hosts are known to differ. Pass
  `NOT_FULLY_COMPARED` when the merge does not compare what the hosts hold
  (a program's bytes, a withheld file, a connection or `/etc` cron file
  with no configuration row, a compose file recorded with no text). For
  stored text pass
  `ReplacedValues::text_copies(path)`, which reads the snapshot's
  findings: `flagged` and `kept` ones replaced nothing, and a
  `--no-redaction` scan has none. A finding on `/etc/fstab` does not say
  which mount, so that row also looks for a placeholder in its own fields.
- **A compose version is keyed by `ComposeFile::version_key` alone**: the
  hash of its text, or of its images when the record has none. The merge,
  `validate_select`, `materialize_compose_variants`, the change count, the
  picker's options and `aggregate_diff` all call it; a hash of their own in
  any of them offers a version that a selection cannot find. When what a
  key hashes changes, a saved session can name a key no version has now:
  `check_saved_version` refuses it on resume, for every kind. A compose
  file under `/etc` is a config row too, spelled with a leading `/` that the
  containers section leaves out, so compare the paths without it
  (`compose_config_row`). When the hosts' versions in the two rows are the
  same set of texts, the config row decides the version: the compose row
  carries `version_note`, offers no picker, answers a choice with 422 and
  where to make it, and a saved choice on it has no effect. When either row
  lacks a text, each keeps its picker. An operator's edit has no `aggregate`
  and is left out of the comparison, so the projection and the original give
  one answer. The diff sends
  `compose_content`, the text the export ships, never `raw_content`.
- `section_metadata` and `variant_payload` are tagged on `kind`
  (`language_env`, `unmanaged_file`, and `values` for the default target
  and the tuned profile, each value's display text with its hosts).
  Language packages use the single-host names `detected_version` and
  `pinned`. A unit state row always sends `unit_state`: the kept
  `state`, its `kept_hosts`, and `other_states`, each losing state with
  its own `hosts` in rank order, read from the merged row's
  `UnitStateChange::other_states` (the merge keeps them; the UI draws one
  `other_state_hosts` line per state and infers nothing). A cron job,
  flatpak or SELinux port label whose hosts hold more than one payload
  sends `payloads` (`PayloadHosts`: `kept_hosts`, `other_hosts`,
  `other_counts`, read from the merge's `payload_hosts` and
  `other_payload_counts`). The merge keeps no host list per losing
  payload of those kinds, so their `other_hosts` is one list for all of
  them.
  An unmanaged `unshipped` entry carries `selected` (on a path where no
  entry is offered, the winner, which the UI marks as kept) and `entry`,
  what it holds by spec § 6.2's compared field: `link_to { target }`,
  `payload_withheld { cause }` or `payload_not_in_inputs`
  (`observed_entry`). Each losing payload keeps its own count line
  (`other_counts`), never one line for all of them.
- **Sentences come from the catalog.** Every sentence these views show
  (the selection status, "Held by N hosts.", the other-version and
  other-state lines, the unshipped entries) is a core `VariantDetail`
  message rendered with `catalogSentence`; host names are shown beside
  it as data, never inside it, since a catalog list shows three.
- **One row per item.** Every kind with variants sends one row per item
  key, the selected entry's, or the first where none is selected:
  configs, drop-ins, quadlets and compose files always did, and unmanaged
  files (by path), language environments (by ecosystem and path, the
  included one) and Non-RPM items (by `NonRpmItem::identity`: ecosystem
  and path, or the name of an item with no path; the merge's
  `identity_key` is its text) do too. Never dedupe by display name: two
  binaries named `tool` at two paths are two merged items.
  `ItemId::NonRpm` holds that identity (`{"by": "path", "ecosystem",
  "path"}` or `{"by": "name", "name"}`), on single-host ops and fleet
  rows alike, and the projection applies `SetInclude` to every entry
  with it, so a name shared with another path never reaches the other
  item. Sending one row per entry gave the UI duplicate keys and the
  stats a count per entry.
- **A language package is its name and version.** One environment can
  hold two versions of a name (RubyGems installs them side by side, a
  `Gemfile.lock` lists platform builds, a venv can keep a stale
  `.dist-info`), so `ItemId::LanguagePackage` carries `version` beside
  `package`, `/api/set-package-pin` takes it, the projection pins every
  entry with both (`is_language_package`), and the UI keys a package
  row, its pin guard and its announcement by both. The fleet package
  comparison (`buildPackageDiff`) lists every version a variant holds,
  sorted, in one cell, and never keeps one version per name.
- **An option's `hash` is the key `SelectVariant` checks**, or the picker
  sends a selection the server refuses with 422. A compose file's is the
  SHA-256 of `serde_json::to_string(&images)` (`validate_select`);
  `a_compose_option_the_view_offers_is_selectable` selects one through
  the router.
- `repo_files` lists each repo file whose hosts hold more than one
  version, with its `RepoFile` id and `variants`. The UI offers it in the
  detail of each repo whose `owns` names the path (`RepoBar`'s
  `renderRepoDetail`), and a file no repo owns (the distro's default
  repo file has no switch) under Repositories on its own
  (`UnownedRepoFiles`, `unownedDetail`). The file has no row: its include
  is its repo's switch.
- A fleet `MachineStateRowDto` (`fleet_machine_state_rows`, levels read
  with `FLEET`) that holds content also sends `hosts` (presence, an
  unread copy included), `unread_hosts`, `absent_hosts` (the fleet's
  hosts not in `hosts`), `prevalence` (each host's own decision counted:
  the recorder keeps an untouched machine-state exclusion's reason on
  `Contribution::Final`, which host agreement never reads) and the
  fleet's `advisories`; a
  locked row sends no advisory, since a carry advisory warns about a row
  with a decision. A `machine_state_varies` row also sends `variants`,
  which `MachineStateGroup.renderRowDetail` shows and the diff accepts by
  its `Config` id. Only a `Locked { machine_identity }` row sends
  `values` (each host's content with its hosts), shown read-only behind
  a disclosure; never put a captured identity value on any other row.
  `item_id` is present exactly when `override` is `plain` or `warn`, and
  `names_machine` is on every row (the Export dialog's identity warning
  reads it, not the level). `AggregateApp` sends a row's include through
  `handleToggle`, pending under its JSON `item_id`, and a version chosen
  on an included `warn` row through `WarnConfirmDialog` with
  `versionChoiceConfirmation` (the `version_change_ships` catalog entry,
  its label the title, and the chosen version's hosts: only a
  configuration member offers versions, so it never speaks of an
  identity), then `SelectVariant` with `acknowledged: true`; on an excluded row the choice ships nothing and
  is sent at once. The confirmation of a row that names the machine
  lists `hosts` minus `unread_hosts` as sharing the value, the unread
  hosts apart and `absent_hosts`, each a `VariantDetail` catalog sentence
  with the names beside it (`confirmationHosts`).
- `users_groups` lists the accounts whose ids differ (`FleetAccountDto`,
  read from core's `account_ids_differ`), and the view then sends an
  empty `users_groups` section so the sidebar lists Users & Groups only
  when there is one; `FleetAccounts` renders each as its fleet notice.
- A file with no row (repo file, machine-state file) is chosen through
  `VersionsDisclosure`, which keeps its own `useAggregateDiff`, and every
  `VariantView` names its radio group with `useId`, so two pickers open
  at once never share a drawer or a group.
- A selection goes through `usePendingGuard` under the row's key, as a
  toggle does, and `VariantView` disables its options while the key is
  held, so a second choice against the stale `selected` sends nothing.
- `DiffDrawer`'s title names the base (the selected version) first with
  `-` and the target with `+`, the signs its hunks use.
- The view sends `stats` per section id, counted with core's `bucket`,
  and one list beside the sections: `fcontext_rules` (one `rule` per
  file-context key with its `item_id`, values, disposition, level,
  advisories and prevalence; an `unparsed` line with its raw text and the
  `hosts` the merge keeps for it, and no id). The fleet's kernel
  arguments are System Tuning items after the tuned row, one per tally
  (`kernel_argument_items`), unzoned as the tuned row is, each with
  `variants`: an option per value with its hosts, its `value` as
  `argument_text` writes it, `typed` (`{"kind": "typed_value"}`, no
  hosts) on a value typed in refine, listed last, and `unavailable`
  (`{"kind": "unwritable_kernel_argument"}`) on a value `value_writable`
  refuses. `VariantView` opens for every kernel argument row, one value
  or more, and holds `KernelArgumentEditor` below the options; a
  one-value row has no variant count but a disclosure button named
  `<name> value` with `aria-expanded`. `AggregateApp` sends its edit and
  discard under the row's guard key, `onError(err, op)` routes their
  refusal to that row's editor, and a refused or dropped draft is kept
  by argument name until the row's selected hash changes. A
  rule's id is `ItemId::FcontextRule {
  key }`, with `key` an `FcontextRuleKey` (`path` for a label or unlabel
  rule's spec and file type, `equivalence` for its subject): an unparsed
  line has no key variant, so an op naming one does not deserialize
  (400). It accepts `SetInclude` only; a rule whose hosts differ is at
  `warn` (`value_differs_across_hosts`), so its include needs
  `acknowledged: true`, and it ships the most prevalent value, the one
  the merge kept. The UI shows the rules under SELinux (`FleetLists.tsx`): `FcontextRuleList` takes
  `onToggle` and `pendingKeys` from `AggregateApp` (the same
  `handleToggle` and pending guard as any row), and its confirmation
  (`fcontextConfirmation`, the `fcontext_include_ships` catalog entry,
  its label the title) names each value with its hosts. Rendered with no
  `onToggle` it is read-only. The SELinux section is sent when the fleet
  has port labels or file-context rules, and its `stats` count the
  file-context rows too (`build_stats`): a rule by its disposition, an
  unparsed line as informational. "Exclude all" on SELinux
  (`batch_exclude_ops`) adds every keyed, decided rule beside the port
  labels, a `warn` rule included, in the one batch. A port label's id is
  `ItemId::SelinuxPort { protocol_port: "<protocol>:<port>" }`, the
  merge's key, built by `session::port_label_key` for the view and the
  batch alike; refine refuses any other spelling with 422. Every id kind
  a switch sends (ports, compose files, module streams and version locks
  included) has a validation arm, a projection arm and a no-op check in
  `session.rs`: a kind that falls through to `_ => {}` records history
  and changes nothing.
- The default target and the tuned row are value rows (spec § 9.2): the
  view sends their values as `variants`, one option per value in the
  merge's rank order, `hash` the SHA-256 of the stored value's JSON
  (`variant_ops::value_option_hash`, a whole `TargetUnit` for the
  default target, its fragment included) and `value` the display name.
  `ItemId::TunedSelection` names no profile, as `DefaultTarget` names no
  target, so the row keeps its id when another value is selected.
  `VariantView` names their radio groups "Default target value" and
  "Tuned profile", shows `value` where a content option shows its hash,
  offers no diff, and while the switch is off shows the
  `image_default_while_excluded` line and stays operable. The tuned
  row's counts come from `kernel_boot.tuned_aggregate`, which the merge
  writes as it writes a default target's prevalence and the fleet
  tallies fill.
- A content group with no `Selected` row still sends one row, its first,
  with `variants.selected` empty: the handler never assumes a selection,
  and neither may the UI. `VariantView` offers "Diff vs selected" and
  sends a diff only while an option is selected.
- Every aggregate DTO derives `Deserialize`. The types declared in
  `aggregate_handlers.rs` refuse unknown fields; the shared types the
  view holds (`RepoGroupInfo`, `MachineStateRowDto`, `SysctlViewDto`,
  `ExportWarning` and the core types) do not all, so the comparison in
  `each_aggregate_fixture_round_trips` is what refuses an extra field
  there. It holds every recorded `*.aggregate-view.json` and every e2e
  fixture the manifest types as `AggregateViewResponse` or
  `AggregateDiffResponse` to what the server can send.

**Sysctl is not a decision.** `ViewResponse.sysctl` is a
`SysctlViewDto`, the read-only System Tuning panel built by
`sysctl_view::project_sysctl`; it carries no `include` and no `ItemId`.
Each `/etc` sysctl file is decided by its Configuration Files row, which
the panel names by path. `tuned` stays on `ViewResponse` as decision
rows.

**Kernel arguments.** `ViewResponse.kernel_arguments` is a
`KernelArgumentDto` per argument tally (`adapter::kernel_argument_dtos`):
`name`, `disposition`, `level`, and `observed` and `selected`, each an
`ArgumentValueDto` with the value's `hash` (`value_option_hash`), its
`text` (`argument_text`), `typed` (`{"kind": "typed_value"}`) on a value
typed in refine, and `unavailable` (`{"kind":
"unwritable_kernel_argument"}`) when `value_writable` says it cannot be
written. An aggregate session sends `[]`; a fleet's arguments come from
the aggregate view. The ops are `SetInclude`, `EditVariant` and
`DiscardVariant` on `ItemId::KernelArgument { name }`. A refusal is a 422
`{"error": <catalog key>, "item_id": ..., <typed fields>}`, such as
`kernel_argument_names_differ` with `name`, or
`kernel_argument_discard_unwritable` with `name` and `value`; the UI's
`errorText` fills the sentence from those fields. Exclude all on
`system_tuning` also excludes each decided argument row and leaves its
selection.

## 3. Every operator write goes through `with_edit`

`RefinedView.config_files` is `classify_configs(&projected)`, where
`projected = project_snapshot()`.

`apply()` refuses `SetInclude` on an advisory, but **`resume_from` does
not re-validate** — it restores an autosaved timeline directly, on the
grounds that the ops were validated when first applied. A session saved
before that guard shipped can replay a toggle on an advisory config path.

`project_ops` therefore applies every operator write through
`session::edit_include`: a decided row whose include differs takes
`Disposition::with_edit(include)`, which keeps the row's reason and sets
`edited`; a row already at `include` is left as it is, so an op sets
`edited` only on rows it changes; a locked or informational row is never
changed. That covers every `SetInclude` arm, the unit's drop-in cascade,
the group switch, the repo cascade and
the repo's owned files and keys. The group switch goes through
`cascade_include`, which is `edit_include` except that a `warn` row it
would include is left as it is. A repo's include
restores what its exclude found (decision 56): `exclude_repo_packages`
remembers each decided member's disposition before and after the
exclude, in a `RepoMemory` local to the replay and never stored, and
`include_repo_packages` sets back each member whose disposition is still
the one the exclude left, unless it was included at `warn`. A second
exclude while one is in effect keeps the first memory. A repo with none
was off when the session opened: its include returns each member to the
scan's default, so it includes only a member an earlier session excluded
(`operator_excluded`), never one with a default reason, a dependency among
them. A repo's switch is on when `RepoState::carried` holds, whatever its
packages' state, and an include of a carried repo is refused. Undo, redo, reset and resume need no rule: the
memory is rebuilt from the active timeline. **Do not write `from_bool` or a
constructor for an operator op.** It overwrites an advisory wholesale,
loses a machine-state row's member and its level, and clears `edited`,
and the consequence is not cosmetic: `render_refine_export` renders from
`snapshot_projected()`, so a downgraded advisory means the
modernization-flagged file is copied into the image. Undo, redo, reset
and resume replay the ops over the opened snapshot, so each gives the
opened row back, `edited: false` included. The merge and the default
passes are rules, not edits: they write `decided` (the merge keeps the
row's reason) and never set `edited`. Tests: the
`session_test::operator_writes` module.

`adapter::build_web_view` also calls `restore_config_advisories`, which
takes both the set of advisory paths and their content from a single
`pipeline::render::advisory::config_advisories(session.snapshot())` call
against the original snapshot. Since the projection fix that restore is
defense in depth rather than the load-bearing guard it was written as.

**Take the advisory list and any row filter from one call on one
snapshot.** Reading advisories from the original while filtering rows
against the projection lets an entry render twice — once as an advisory
and once as a config row.

Refine writes no default on load (`normalize.rs` only checks locks), so
an informational disposition reaches the original as the scan or the
fleet pass wrote it, and the original is safe to read.

**A config lock never rewrites an informational row.** The inspectah
COPR repo rule locks a decided COPR row as `inspectah_own_repo` (the
scan's `decide_config`, and on a fleet `decide_fleet`'s lock step), and
keeps a row that is already
informational as it is. Rewriting a `content_not_captured` advisory as an
ordinary exclusion makes the refine export carry empty content as if it
were the file's, and `inspectah aggregate` over two such exports included
it and staged an empty file.
`a_locked_uncaptured_config_survives_refine_export_and_aggregation`
in `crates/cli/tests/not_carried_parity_test.rs` holds this. A locked row
cannot be included, so there is no clamp pass.

`/etc/fstab` and `/etc/crypttab` are never config rows:
`ConfigCollector::admit` and `admit_advisory` refuse storage's files on
every branch (`fstab_and_crypttab_are_never_config_rows`), as they refuse
every other section's claimed file (the account databases,
`/etc/selinux/config`, `/etc/locale.conf`), and every
fstab entry is `Informational` from the storage collector. Refine has no
pass for them.

## 4. `SectionStats` — three buckets, from core's `bucket`

`stats.sections[]` carries `total`, `included`, `excluded` and
`informational`. They partition the section:

```
included + excluded + informational === total
```

`SectionStats::from_dispositions` counts each row with core's
`bucket(d: &Disposition) -> Bucket` (`crates/core/src/types/finding.rs`,
an exhaustive match) and nothing else. A decided row counts by its
`include`, machine-state rows included; a locked row counts as
`excluded`, since to the operator it is left out of the image; an
informational row counts as `informational`. No surface derives a bucket
as a remainder: a group badge that once derived advisories as
`total - (included + excluded)` read `0 adv` for as long as the buckets
were wrong, and said nothing.

The UI's one bucket function is `bucketOf` in `src/api/disposition.ts`,
an exhaustive switch on `kind`. Core's `bucket`, `SectionStats` and
`bucketOf` are all held to one fixture,
`src/__tests__/fixtures/contract/disposition-buckets.json`
(`bucket_per_variant` in `crates/core/tests/disposition_test.rs`,
`section_stats_from_bucket` in `crates/refine/src/types.rs`,
`src/api/__tests__/bucketOf.test.ts`). A new disposition form goes into
that fixture.

Who counts what:

- `StatsBar.tsx`, `ExportDialog.tsx` and the single-host sidebar read
  `stats`. In a fleet, `AggregateApp` hands the toolbar and the Export
  dialog the aggregate view's `stats` map, one entry per section id, with
  `packages` given the `package` kind they look up (`config` is its own
  kind), and sums its `total`s for the toolbar's row count. A remainder
  there (`items.length - included`, and a lookup of a `config_files` id
  the server never sent) once made the fleet Export dialog read 0
  configs excluded. The fleet sidebar's badges are `stats` too: the total
  alone for a section whose rows are all informational, `included / total`
  for any other. Every recording's stats equal its rows' counts, so the
  test that proves the badge reads `stats` moves only the stats.
  `SectionCounts` shows `N informational` as a third count only when it
  is not zero. The Export dialog sums `informational` across the sections
  its stats carry and says those rows are listed in the audit report,
  naming the scope, through core's `InformationalRows` catalog message:
  `informational_package_and_config_rows` when the stats hold only the
  package and config kinds (a single host's), else
  `informational_rows_in_all_sections` (a fleet's). It does not say their
  files are not copied: an informational row can be carried through
  another row.
- **One list says what a fleet has to review.** The server's
  `summary.actionable_variant_items` (`reviewable_items`) holds every item
  that offers a picker and whose hosts hold two or more versions: section
  rows (`offers_variant_picker`), then `repo_files` under `packages`, then
  the `machine_state` rows with `variants` under `config`. A typed or
  edited version adds no item, and a kernel argument with one value is not
  listed though its editor opens. A new kind of picker must reach this
  list, or the counter misses it.
- **Reviewed means marked or picked, and one hook says so.** `picked` is
  the server's, from the ops in effect (`RefineSession::picked_versions`),
  so undo, redo and reset need no client rule. Marks are the client's:
  `useVariantAck` keeps them in `localStorage` by the aggregate's label and
  merge time, each with the item's `versions`, and never sends them. A mark
  counts only while its item is listed with those versions. That is tested
  as the list is read, never by pruning at load: the list is empty until
  the view arrives. The toolbar's counter (the one live region), the banner
  and `VariantView` all read this hook.
- **A fleet's reset goes through the mutation queue** (`reset` in
  `useAggregateMutation`), after a request in flight, and an earlier
  entry's failure does not drop it. The server refuses a reset with no
  steps, so with marks alone the page clears them and sends nothing.
  "Marks alone" needs a current view: `refetchError` holds from a failed
  refresh until one works. So every refresh after the first load goes
  through the queue too (`retry`), never through `fetchAggregateView`
  directly: one outside it can overlap a change, and its failure goes
  unrecorded. `retry` answers whether the refresh worked, which the Export
  dialog waits for before it says the view is current.
- **A fleet's Exclude all is a queue entry too** (`excludeAll`). It rejects
  with the refusal, or when an earlier failure dropped it, so
  `useExcludeAll` announces an exclusion only when there was one.
- `AggregateBanner` shows on every section while the list is not empty,
  the active section's links first and the rest behind a disclosure. A
  repo file and a machine-state file have no `AggregateItemRow`, so
  `handleBannerNavigate` focuses their own controls. A configuration row
  that is locked or that another section decides (`shadowed_by`) offers no
  picker, and counts in `variants_without_picker` instead. The banner says
  those counts through core's `VariantsWithoutPicker` catalog message: one
  line for the section on screen (`variants_without_picker_here`) and one
  for the rest (`variants_without_picker_elsewhere`), each only when not
  zero. Such rows are in Configuration Files, and in Containers for a compose
  file whose configuration row holds the same versions.
- The in-list rollups count the rows of their own list with `bucketOf`:
  `UnmanagedFileList`'s group header and totals, `MachineStateGroup`'s
  toggle text and the Export dialog's machine-state "left out" count
  (`rowBucket`, which counts a withheld row, having no disposition, as
  left out), and a disabled repo's package count in `DecisionList`.

The HTML report's group badge (`crates/pipeline/templates/report/group.html`)
counts advisories from the snapshot, not from `SectionStats`, and prints
`count - advisory_count` as "actionable". It is not built on `bucket`.

The Config section partitions its machine-state rows out before it
counts (`session.rs`, `config_files.retain`), so its stats are its
decision list's and `MachineStateGroup` counts the machine-state list.

**What reaches `informational` today.** `from_dispositions` is called
only over `packages` and `config_files`. In the Config section that is a
config advisory, and a config file whose path is also a Service Drop-ins
entry (`shadowed_by: Some(ConfigShadow::Units)`,
`Informational { advisory: None }`); `session::validate_target` refuses
a `SetInclude` against either. `loaded_modules[].disposition` defaults
to informational too, but no `ItemId` or view row reaches it and no
section counts it.

**One ordering caveat, pre-existing.** `build_web_view` calls
`restore_config_advisories` *after* `session.view()` has already computed
`view.stats` from the unrestored projection. For the
one case that restore exists for — a legacy autosave replaying a
`SetInclude` against an advisory path — the stats-driven surface
would undercount while the rows still render as advisories. Current
code refuses such a toggle, so this is reachable only through an old
sidecar.

## 5. The unnamed repo: a display name, not an identity

A package whose repo the scan could not name gives a `RepoGroupInfo`
with an empty `section_id` and `tier: "none"` (core's `repo_tier` also
returns `None` for `@commandline`).

- **Display only.** Show a repo through `repoDisplayName`
  (`components/repoControl.ts`): an empty id reads "Unknown repository"
  (`repoNameOrUnknown`) and `@commandline` reads "Local / Manual
  installs". The repo bar, the repo group header, the package list's repo
  column and its filter summary all use it, in visible text and in spoken
  labels (switch, owned-files list, dismiss button) alike. Never pass the
  display name anywhere but the screen.
- **The raw empty id stays the identity.** React keys, test ids
  (`repo-bar-row-`), op targets and repo filter values use `""`, so the
  fallback cannot collide with a real repo named "Unknown repository".
- **Not filterable.** The unnamed row renders its name as plain text,
  never a filter button (`RepoBar.tsx`, the `section_id === ""` check).
- **`RepoTier` mirrors all four server values**, `none` included. A
  `Record<RepoTier, ...>` must place `none`: the package list's Repo sort
  puts it after `third_party`, and a missing key there made the
  comparator return `NaN`.

## The fixtures round-trip through the DTOs

Every single-host response type derives `Deserialize` as well as
`Serialize` (the `/api/op` answer is `OpResponse`: the view flattened,
plus `left_unchanged`), and `crates/web/tests/fixture_round_trip_test.rs`
reads each recorded `system-tuning/*.{view,sections,op}.json` and each
e2e fixture `manifest.json` types as `ViewResponse`, `OpResponse` or
`ContextSections`, deserializes
it into the type, serializes it again and compares. A fixture that lacks
a field the server always sends, or carries one it never sends (a retired
`include`, say), fails. Two serde details keep the round trip exact: a
`Vec` or map field skipped when empty takes `#[serde(default)]`, and
`ContextItem.ownership`, absent or `null`, deserializes through
`present_or_null`, since a plain `Option<Option<_>>` reads `null` as
absent. A unit row's section and global search text includes its lock's
catalog label (`lockLabelOf`), the words its badge shows.

## Regression Test Shape

The disposition path fails silently, so a test that builds structs in
Rust and never round-trips through a session proves nothing. The
stale-projection case needs a real resume:
`crates/web/tests/config_advisory_resume_test.rs` writes a tarball, saves
an autosave sidecar with a stale `SetInclude`, calls
`RefineSession::resume_from`, and asserts on both consumers — the
serialized web view *and* `snapshot_projected()`, which is what the export
renders from. Asserting only the view passes while the export still bakes
the file in.

## See Also

- `crates/refine/src/session.rs` — `project_snapshot`, the `ItemId::Config` arm
- `crates/web/src/adapter.rs` — `restore_config_advisories`
- `crates/web/ui/src/api/disposition.ts` — the predicates
- `crates/pipeline/src/render/advisory.rs` — the shared collector
- [finding-disposition-serde-defaults](finding-disposition-serde-defaults.md)
  — the deserialization half of the same vocabulary
