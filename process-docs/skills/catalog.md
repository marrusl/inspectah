# Catalog

The snapshot and the refine API carry wire keys and typed fields, never
display text. Every surface takes the label and the sentence for a reason
or an advisory from the English catalog.

## Where it lives

- `crates/core/src/catalog/en.json`: the catalog. `crates/core/src/catalog/mod.rs`
  embeds it and exports `label`, `sentence` and `format_list`.
- `crates/web/ui/src/catalog/en.json`: a byte-equal copy, bundled into the
  UI build. `catalog.ts` exports `catalogLabel`, `catalogSentence`,
  `formatList` and `isCatalogKey`.
- `crates/web/ui/src/__tests__/fixtures/contract/catalog-render.json`:
  serialized messages with their expected sentences, and lists with their
  expected text. The Rust test `catalog_render_fixture` and the Vitest
  `catalog.test.ts` both render it.

Edit the core file, then copy it over the UI one:
`cp crates/core/src/catalog/en.json crates/web/ui/src/catalog/en.json`.
`ui_catalog_equals_core_catalog` fails until the two are byte-equal.

## Adding a key

A new variant of `DefaultReason`, `LockReason`, `ReportAdvisoryType`,
`CarryAdvisory`, `ConfigWarning`
(`crates/core/src/types/config.rs`, a config scan warning refine shows
too), `InputWarning`, `ScanRefusal`
(`crates/core/src/baseline.rs`, why the scan stops before collecting),
`AccountChange`
(`crates/core/src/types/users.rs`, each system account edit the audit
report lists as carried or not), `FleetNotice`
(`crates/core/src/aggregate/notices.rs`), `FleetCounts`
(`crates/core/src/types/aggregate.rs`, the fleet row's host counts or
percents the UI builds from the row's prevalence), `VariantDetail`
(the same file, what the fleet views say of a row's versions and
values), `ComparisonNote` (the same file, why a fleet row's hosts may
still differ), `VersionNote` (the same file, why a fleet row offers no
choice of its versions) or `InformationalRows` (`crates/core/src/types/finding.rs`, the
Export dialog's informational line, by the scope its stats cover),
`VariantsWithoutPicker` (`crates/core/src/types/aggregate.rs`, the fleet
banner's rows with versions and no picker, here or elsewhere),
`VersionReview` (the same file, the fleet's review counter),
`DeclinedReason` (`crates/core/src/types/declined.rs`, why the export writes
no command for a unit), `DeclinedWarning` (the same file, what to know
before running the commands), `FindingReason`
(`crates/core/src/types/unit_finding.rs`, what a reported link, install
record or mount unit says), or a
new value of an enum one of
them holds, needs:

1. Its name in the matching `variant_names!` or `every_unit_variant!` list
   in `crates/core/src/catalog/tests.rs`. The match there is exhaustive, so
   the tests do not compile until it is named.
2. An example in that file's `*_examples()` function. A variant with no
   example fails `catalog_keys_equal_wire_names`. For a count named in
   `plural_on`, give one example at 1 and one above.
3. An entry in `en.json`, keyed by the wire name: `label`, and `sentence`
   as one string or as `one` and `other` forms with `plural_on` naming the
   count field. Wire names are unique across the four enums.
4. A case in the fixture for each example. The expected sentence is
   written by hand and read, not generated and trusted.

A key whose enum lives outside core, which core cannot name, is listed in
`KEYS_OUTSIDE_CORE` in `crates/core/src/catalog/tests.rs`. Core reads it as
a field-free reason message, `{"kind": "<key>"}`: the placeholder test holds
its sentence to no placeholders, and the fixture needs a case for that
message, as for any example. The enum's own crate tests that its wire name
equals the key, has a label and renders as the fixture's case. Among
them: the web layer's key-only refusals `row_locked`, `locks_contradicted`,
`warn_unacknowledged`, `warn_rows_left_unchanged`, `batch_not_accepted`
and `bulk_include_not_accepted` (`REFUSAL_KEYS` in
`crates/web/src/error.rs`, `refusal_keys_are_catalog_keys`), which the UI
renders as the error's message.

`unresolved_redaction_hint` is a core key, a `CarryAdvisory` on a personal
crontab's row, and also the wire name of
`inspectah_pipeline::classify::TriageReason::UnresolvedRedactionHint`,
which a configuration file's row carries. The fixture has a case for each:
`{"key": ...}` for the advisory and `{"kind": ...}` for the triage reason
(`unresolved_redaction_hint_is_a_catalog_key`).

## Rendering rules

The Rust and the TypeScript lookups follow the same rules. Change both
together, and the fixture will tell you if they drift.

- A placeholder is `{field}`, and the placeholders of every sentence form
  equal the message's fields (`catalog_placeholders_equal_fields`).
- A message that omits an optional field takes the entry's `without`
  sentence for it. A `without` key may name several fields joined by `+`
  (`directories+pinned_id`): it applies when every one is omitted, and the
  applying key naming the most fields wins. Give each combination its own
  key: `catalog_placeholders_equal_fields` fails when two keys of equal
  size apply to one example, since the choice would then depend on key
  order, which the Rust map and the TypeScript object do not share.
- A list renders at most three items (`format_list`), so a value with
  more parts that must all show, such as `host_changes_not_carried`'s four
  counts, is one field per part, not a list.
- A number prints as is. A string prints as is, unless the entry has a
  `variants` map for the field: then each enum value maps to its text, and
  every value must be mapped. A flag always renders through that map,
  from the keys `true` and `false`.
- An object tagged `kind` (an `AccountRef`) renders through the field's
  `variants` template for its tag, filled from the object's own fields.
- A list renders through `format_list`: up to three items, then "and N
  more". A list of objects renders each item through the entry's `items`
  template for that field, whose placeholders equal the item's fields.
- Catalog sentences are user-facing text and follow the Voice Rules.
  Text the renderers write themselves follows them too, no em dash among
  them: `gate_b_generated_text_has_no_em_dash` in
  `crates/pipeline/tests/gate_b_golden_test.rs` fails if one reaches the
  Containerfile or the audit report.

## In the reports

The HTML report and the audit markdown take every advisory label and every
row reason from `crates/pipeline/src/render/advisory.rs`: `catalog_label`
for a `ReportAdvisoryType` or a `CarryAdvisory`, and `reason_sentence` for a
row's `DefaultReason` or `LockReason`. A report never prints a wire key. A
stored advisory's `rationale` is still stored English text and is shown as
the body under its label. The full shadow is a unit file row with the
`full_shadow` advisory, not a services row and not counted informational.

**Escape per surface.** `sentence` substitutes host values raw and is
surface-neutral. A Markdown surface calls `sentence_with` with `md_code`
(or `md_code_cell` in a table cell), which wraps each substituted host
value and leaves the catalog's own text alone; the HTML report uses
`sentence` and lets minijinja's auto-escaping handle it.

**Carried is the stager's answer, not the row's.** Whether the image gets
a full shadow is read from `staged_writes` (`FileCarriage`: carried,
excluded, or included and withheld), never from `is_included()` alone: the
stager withholds an included file on a conflict, an ancestor conflict
included, or a zero-length unit file.

## Unknown keys

The Rust renderers cannot meet an unknown key: their keys are enum
variants and the tests cover every one. The UI can, through a newer
server. `catalogLabel` returns "Advisory" or "Reason" and logs the key
once; a component shows the wire name in code style beside it, using
`isCatalogKey` to tell.
