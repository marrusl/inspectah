# Aggregate Contract Convergence

## Metadata

| Field | Value |
|---|---|
| Date | 2026-11-29 |
| Status | Implemented. Landed on main in 0.9.1-beta.1 (2026-12-07). The decisions taken while drafting are in § 15; § 16 is no longer open. |
| Release | 0.9.1-beta.1. This spec defines and gates the tag; nothing else holds it (Mark Russell, 2026-11-25). |
| Scope | One vocabulary for a row's disposition, its reason and its advisories, across single host and fleet. One defaults module: rules in core, two passes in pipeline, none in refine. The single-host defaults that move from refine into the scan. The fleet's merge rules: presence, variants and winners, packages, units, kernel arguments, `/etc/hosts`, machine state, ownership and host provenance. The aggregate web DTOs, counts and the shared UI pieces. Notices, reports, tests and the release run. |
| Decisions it implements | The aggregate defaults model (Mark Russell, 2026-11-24 and 2026-11-25). "Explicit on every host" for packages (Mark Russell, 2026-11-24). Packages that own an enabled unit are carried, and the not-carried notice (Mark Russell, 2026-11-21). Fleet ownership resolved across the hosts holding the winning variant (Mark Russell, 2026-11-25), and across the hosts holding the selected variant (decision 59). Refine's defaults are right and the scan moves onto them (Mark Russell, 2026-11-05 and 2026-11-11). The acceptance cases (Mark Russell, 2026-11-23). The 59 decisions in § 15 (Mark Russell, 2026-11-28 to 2026-12-01), where decision 36 sets decision 14 aside. |
| Prerequisite | The unmanaged-file hash fix (decision 32), as its own change before landing 1. Met: it landed on `main` on 2026-11-29 as `5c9ffec8` to `ce58af0a`, with schema 34. |
| Backlog items | Closes `inspectah-fleet-config-with-variants-is-excluded-by-default`, `inspectah-advisory-vocabulary-unification`, `inspectah-scan-tarball-and-refine-export-disagree-on-defaults`, `inspectah-aggregate-carries-no-hostname-provenance`, `inspectah-aggregate-banner-says-all-reviewed-on-a-section-with-none`, `inspectah-aggregate-export-dialog-config-excluded-count-is-zero`, `inspectah-cross-tree-symlink-placeholders-count-as-payload-votes-in-fleet-merge` and `inspectah-vacuous-aggregate-section-tests`. Also closes, as the author's call, `inspectah-advisory-stats-bucket-counts-inventory-rows-and-the-export-dialog-says-their-files-are-not-copied` (§ 9.3) and `inspectah-refine-frontend-drops-the-var-context-item-advisory` (§ 9.2), whose code this spec rewrites. Closes `inspectah-repo-cascade-flattens-advisory-dispositions`: task 1b keeps the advisory dispositions the repo cascade flattened, and task 9 restores a repo's selection when it is turned back on (decision 56). Leaves `inspectah-repo-switch-reads-off-on-load-when-dependency-members-are-excluded` open for the switch's on or off state and its "not listed" count; its restore requirement is decision 56. Leaves `inspectah-systemd-unit-advisory-sentences-read-as-containerfile-comments-with-no-stated-action` open; a headline added there uses § 3's vocabulary. Leaves `inspectah-e2e-fixtures-describe-an-api-the-server-does-not-serve` open for the fixtures this spec does not touch (§ 9.4). |
| Inputs | A code analysis, 2026-11-24. The carried-file ownership spec, § 6 (`process-docs/specs/implemented/2026-11-25-carried-file-ownership.md`). The machine-state class spec (`process-docs/specs/implemented/2026-11-21-machine-state-class.md`). The unified systemd units spec (`process-docs/specs/implemented/2026-11-13-unified-systemd-units.md`). A product consult and a UX consult on the choice between an advisory and a reason, 2026-11-29: their shared rule is § 3.7. A bootc consult, a security consult, a product consult and a UX consult on accounts whose ids differ across hosts, 2026-11-29: decisions 16, 18 and 19. The bootc consult read bootc `main` at `f6f639e2`, two open bootc pull requests (2586 at `df58b007`, 2384 at `6ea15fef`) and the systemd `v252` man sources. |
| Verified | Code citations read at `7f7c0ebf` (2026-11-28 and 2026-11-29), at `b2f31312` or at `a8258952` (2026-11-29), schema 33; no file under `crates/` differs between the three. The unmanaged-file and schema claims of § 4.2, § 6.2, § 7 and § 9.2 were re-read at `ce58af0a` (2026-11-29), schema 34, where `crates/` differs from `a8258952` only by the unmanaged-hash fix (decision 32). Claims marked read at `9c0701af` (2026-11-29) were read there; no file under `crates/` differs from `ce58af0a`. Claims marked read at `3c196945` (2026-11-29) were read there; no file under `crates/` differs from `9c0701af`. Claims marked read at `77731f17` (2026-11-29) were read there; `crates/` differs from `3c196945` by three `rpm -Va` fixes, in the RPM collector, the config collector's audit rules and the merge's `rpm_va` list. Claims marked read at `38af147b` (2026-11-30) were read there, after task 1b landed. Line numbers are a convenience; the symbol name is the identifier. Nothing was built or run for this spec. Claims marked *inferred* were reasoned, not read. |

**No code, documentation, or CHANGELOG entry was written to produce this file.**

## 1. Problem

inspectah has two ways to describe what an operator decided, two places a fleet's defaults are computed, and no rule that makes a tarball agree with an export nobody edited.

1. **Two vocabularies.** A single host's rows carry `FindingKind`. The aggregate web layer flattens that to `AggregateItem.include: bool` and carries per-item detail as untyped JSON (`section_metadata`, `variant_payload`, both `serde_json::Value`; `crates/web/src/aggregate_handlers.rs`, read at `7f7c0ebf`). The merge's only way to state a default is `set_include` (§ 4.1).
2. **Defaults are decided in five places** (§ 4.1). The scan decides some, the merge decides others, and refine decides more on every load. A scan tarball and an untouched refine export of it differ, and so do an aggregate tarball and an untouched export of it.
3. **The fleet's defaults are wrong in ways the operator cannot see.**
   - A config on every host whose content differs is excluded on every variant, because each variant carries its own count and the gate reads it (`narrow_non_universal`). Measured on a two-host RHEL 10.2 fleet: `/etc/sysctl.d/99-driftify.conf` differs in one line, the switch is off, the badge reads "1/2 hosts", and the export loses every setting in the file.
   - A package on every host that is a leaf on some and a dependency on others has no row at all (a code analysis, 2026-11-24, read at `4b520879`; not re-read).
   - The merge sets every merged row included first, which discards what each host's scan decided (§ 4.1).
4. **Counts are computed by remainder.** `AggregateApp.tsx` counts included rows and calls the rest excluded (`const excluded = items.length - included`, read at `7f7c0ebf`). Any third disposition falls into that remainder without anyone choosing it.
5. **Notices differ between paths.** The fleet refine view has an empty `not_carried_notice` while the export names the dropped unit owners.

### Acceptance cases

From the roadmap (Mark Russell, 2026-11-23), with the case this spec drops marked:

> Its acceptance cases are fleet config variants excluded by default (`inspectah-fleet-config-with-variants-is-excluded-by-default`, the first); the machine-state class as a contract disposition; fleet parity in the refine view, which today has an empty `not_carried_notice` while the export names the dropped unit owners, and the leaf-only merge that drops them; `kernel_boot.grub_defaults`, which the aggregate merges but the collector never fills, decided as fill or drop in the contract; refine's per-operation cost if the beta.8 profile finds it architectural; and the `AggregateApp.tsx` remainder pattern the convergence item records.

Restructuring refine for per-operation cost is dropped, because the cost was found and fixed in beta.8 (decision 22). § 12.3 maps each of the others to a rule and a test.

## 2. Design summary

- **One vocabulary.** A row's disposition is decided, locked or informational (§ 3). A default that is not "included" carries a typed reason. A warning on a row is an advisory. Counts have three buckets, read from the type. The wire carries keys and typed data; display text comes from a catalog.
- **Facts, then decisions.** Collectors and the merge record facts. Two passes in pipeline decide defaults from them: one at the end of a scan, one after a merge. The rules they apply live in core. Refine applies the operator's edits and nothing else (§ 4).
- **A tarball equals an export nobody edited**, for a single host and for a fleet (§ 12.2). One edit makes one change.
- **One fleet rule for defaults, in one order.** A row is included by default only when every host has it and every host included it (§ 4.4). Among variants, the most prevalent wins (§ 6.2). The fleet pass applies its rules in a fixed order, and a lock is final, so every fleet has exactly one answer (§ 4.6).
- **A decided row says whether an operator edited it** (§ 3.2), so a fleet combines operator edits and host facts and recomputes the rest.
- **A `warn` override is acknowledged in the request**, and the server refuses it otherwise (§ 9.1).
- **The operator sees why and how many.** Every row shows n/N, how many hosts included it, per-variant counts with their hosts, and the reason for its default.
- **A fleet offers the same edits as a single host.** A fleet operator aggregates first and does not refine each member, so fleet refine needs effectively the same edit scope (Mark Russell, 2026-11-29). The exception is where one value cannot stand for all the hosts it would ship to (§ 6.9).
- **No export type and no stability promise are designed here** (§ 8).

## 3. Vocabulary

This section comes first in the decisions because every later section uses these words.

### 3.1 Today

Read at `7f7c0ebf`.

- **One enum answers three questions.** `FindingKind` (`crates/core/src/types/finding.rs`) has four variants: `Actionable { include }`, `Advisory { advisory_type, rationale }`, `Inventory`, and `MachineState { member, include }`. Between them they say whether a decision is offered, why a default is what it is, and whether the row carries a message. Only `MachineState` can say why, and only `Advisory` can carry a message.
- **"Actionable" does not name every editable row.** A machine-state row is edited by the operator too. `is_included()` treats both variants alike; the UI's `isToggleable()` (`crates/web/ui/src/api/disposition.ts`) is true for `actionable` only.
- **Counts.** `SectionStats` (`crates/refine/src/types.rs`) has `included`, `excluded` and `advisory`. `from_dispositions` is an exhaustive match. `Advisory` and `Inventory` both count as `advisory`, and so does `MachineState` outside the Configuration section, whatever its `include`.
- **Three label vocabularies.** The HTML report prints the serde name of an advisory type (`cross_tree_symlink`) through `advisory_type_str` (`crates/pipeline/src/render/advisory.rs`). Refine web has its own map, `ADVISORY_TYPE_LABELS` ("Cross-tree symlink"). The audit markdown prints path and rationale with no type (`collect_group_advisories`, `crates/pipeline/src/render/audit.rs`).
- **A type that is not in the enum.** The HTML report synthesizes a services-table row typed `"full_shadow"` (`ORPHAN_SHADOW_ADVISORY_TYPE`, `crates/pipeline/src/render/report.rs`) for a full-shadow unit file whose unit has no state change. The row says `include: false` and is counted in the advisory badge. `AdvisoryType` has no such variant.
- **The same file is a carried row elsewhere.** A full shadow is one `units.drop_ins` entry with `shadow_type: full_shadow`, included by default, with a fixed rationale sentence (`crates/collect/src/inspectors/units/mod.rs`). Refine shows it as a drop-in row with its own include. Refine stopped inventing a state row for it on 2026-11-13 (`a2773e02`), as the units spec required, so the two earlier framings of it as "a toggle in refine, an advisory in reports" are now one carried file that the reports describe as if it were not carried.
- **A second meaning of "informational".** `AggregateSummary.informational_variant_count` (`crates/web/src/aggregate_handlers.rs`) counts items that have variants on a kind with no variant picker.

### 3.2 The disposition

`FindingKind` in `crates/core/src/types/finding.rs` is replaced by `Disposition` (Mark Russell, 2026-11-28). The Rust type takes the name the field and the TypeScript type already have. The unrelated enum of the same name in `crates/core/src/types/redaction.rs`, which names kinds of secret, is not changed.

```rust
/// What the operator can do with a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Disposition {
    /// A decision is offered on this row. `include` is the answer in force.
    Decided {
        include: bool,
        /// Why the default is what it is, when a rule set it (§ 4). Kept
        /// when an operator edits the row.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<DefaultReason>,
        /// An operator action set `include` (decision 34).
        #[serde(default)]
        edited: bool,
    },
    /// The item is on the host and never ships. No decision is offered.
    Locked { reason: LockReason },
    /// This row offers no decision. Whether the thing it describes ships
    /// is decided on another row, or it does not ship.
    Informational {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        advisory: Option<ReportAdvisory>,
    },
}
```

| Today | Becomes |
|---|---|
| `Actionable { include }` | `Decided { include, reason: None, edited: false }` |
| `MachineState { member, include }` | `Decided { include, reason: Some(DefaultReason::MachineState { member }), edited: false }` |
| Any row with `locked: true` | `Locked { reason }` |
| `Advisory { advisory_type, rationale }` | `Informational { advisory: Some(..) }` |
| `Inventory` | `Informational { advisory: None }` |

Rules:

1. A machine-state row is a decided row whose default has a reason. The reason holds a `CarriableMember`, as the variant does today, so a credential still cannot be written as a disposition. Withheld members keep their own row type with no include (`WithheldConfigEntry`, `WithheldUnmanagedEntry`) and are not dispositions.
2. **Three override levels** (Mark Russell, 2026-11-29). `plain`: one edit includes the row. `warn`: one edit behind a confirmation, which the request carries as an acknowledgement (§ 9.1). `locked`: not offered. A decided row's level is `plain` or `warn` and is read from its reason, as it is read from the member today (`CarriableMember::override_level`); a row with no reason is `plain`. In a fleet, a `machine_state` reason on a member that names the machine is at `warn` whatever the member's own level (decision 37), so the level is read from the reason and from whether the snapshot is a fleet's. `locked` is its own disposition, so a row that is both locked and included cannot be written. Today a runtime check prevents that state (`clamp_locked_items`, `crates/refine/src/session.rs`).
3. **The bar for `Locked`:** the item is known to be present, and inspectah is certain it is wrong for the target. Anything short of certain is `warn`. An item with nothing to ship (a withheld credential) is not locked; it has no disposition.
4. `DefaultReason` and `LockReason` are separate types, so a reason cannot sit on the wrong disposition. § 4 lists both.
5. The `locked: bool` and `attention_reason: Option<String>` fields on rows are removed (§ 7). The disposition says whether the operator can change a row, and its typed reason says why, with the sentence in the catalog (§ 3.5).
6. `Informational` does not mean "not in the image". A configuration row that is a repo file or a unit drop-in is informational because another section's row decides it (`shadowed_by`).
7. The helpers `included()`, `excluded()`, `from_bool()` and `is_included()` keep their names and meanings. At `7f7c0ebf` about 1,270 lines call the three constructors and about 500 call `is_included()`; about 60 lines in about 20 files match a variant by name, and those are rewritten. In TypeScript, about 10 lines outside tests match a variant name, about 54 more are in tests, and 21 e2e fixture files carry an old `kind` (read at `b2f31312`); the larger TypeScript change is the readers of `locked` and `attention_reason` (§ 9.2).
8. **A field its variant does not have is refused.** `deny_unknown_fields` on the enum is the intended mechanism (*inferred* from serde's documented behavior for internally tagged enums, not run); § 12.1 tests that `{"kind":"locked","include":true,..}` and a `Decided` object with an `advisory` field are refused by both loaders.
9. **Absent dispositions.** Refine's raw-JSON patch that inserts `{"kind":"actionable","include":true}` where a row has no `disposition` (`patch_missing_includes`, `crates/refine/src/normalize.rs`, read at `b2f31312`) is removed. A row whose `disposition` is absent takes its field's named serde default, as the field's type states it today: included for packages and config rows, informational where the default is inventory (network rows), excluded for `tuned_disposition` (`default_finding_excluded`, `default_finding_inventory`, `crates/core/src/types/finding.rs`, read at `b2f31312`). Each becomes the matching `Disposition` with no reason and `edited: false`.
10. **What each helper does to the reason and to `edited`** (decision 34):

    | Helper | `include` | `reason` | `edited` |
    |---|---|---|---|
    | `included()`, `excluded()`, `from_bool()` | As named | `None` | `false` |
    | `decided(include, reason)`, which every rule in § 4 uses | As given | As given | `false` |
    | `with_edit(include)`, which every operator op uses: `SetInclude`, a variant op that moves or sets a path's include (§ 9.2), and each op a batch or cascade expands to | As given | Kept | `true` |
    | `with_include()` | Removed. Its callers outside tests (read at `b2f31312`: the merge, refine's normalizers and lock clamp, the op apply in `session.rs`, the variant include carry in `variant_ops.rs`, and one in `render/machine_state.rs`) become `decided` where a rule sets the include and `with_edit` where an operator op does, so no call site can set an include without saying which it is. The variant include carry (`variant_ops::carry_path_include`) is neither: it moves the path's one disposition, `edited` included, to the selected entry and sets every other entry at the path excluded with the same reason and `edited`. | | |

    `with_edit` on a `Locked` or `Informational` row returns it unchanged; the op that called it is refused first (§ 9.1). An op that changes nothing records nothing, as today, so it sets no `edited`. Undo, redo and reset replay the session's ops over the opened snapshot, so each returns a row to the disposition the snapshot holds, `edited` included: that is every reset to default refine has, because refine computes no default (§ 4.2).

### 3.3 Buckets

A count has three buckets, and they are read from the type:

| Bucket | Meaning | Disposition |
|---|---|---|
| `included` | In the image | `Decided { include: true, .. }` |
| `excluded` | Left out of the image | `Decided { include: false, .. }`, `Locked { .. }` |
| `informational` | This row was never a candidate for the image, or another row decides it | `Informational { .. }` |

- One function in core maps a disposition to its bucket, with an exhaustive match. Every count the server sends is built with it: `SectionStats` in the single-host view and the same `stats` in the aggregate view (§ 9.3). No surface computes a bucket as a remainder (§ 9).
- The UI's one TypeScript bucket function (§ 9.3) maps one row's disposition to its bucket, for the counts the client makes over rows it lists. One fixture file of serialized dispositions and their buckets is read by a Rust test of the core function and by a Vitest test of the TypeScript one, so the two cannot disagree on any variant.
- `SectionStats.advisory` is renamed `informational`.
- `excluded` no longer means "the operator excluded it". Fleet defaults exclude rows by rule; the reason on the row says which rule.
- A locked row counts as `excluded`: to the operator it is something left out of the image. The row shows that it cannot be changed, and why.
- A machine-state row counts by its `include`, in the list that shows it. The Configuration section keeps counting its machine-state list apart from its decision list.
- `AggregateSummary.informational_variant_count` is renamed in § 9.2, so that "informational" has one meaning.

### 3.4 Advisories

**"Advisory" names a message, not a disposition** (Mark Russell, 2026-11-28). An advisory tells the operator something to think about. Whether the row has a decision is a separate fact.

There are two sets, and a type cannot be in both:

```rust
/// A finding with nothing to carry. Stored in the snapshot, inside
/// `Disposition::Informational`.
pub struct ReportAdvisory {
    pub advisory_type: ReportAdvisoryType,
    pub rationale: String,
}

pub enum ReportAdvisoryType {
    UnbackedVarDir,
    CrossTreeSymlink,
    Modernization,
    ContentNotCaptured,
}

/// A warning about a row that has a decision.
pub enum CarryAdvisoryType {
    /// The file replaces a vendor unit of the same name.
    FullShadow,
    /// The unit's /etc files add links its package's unit does not make.
    AddsLinks,
    /// A unit it enables through `Also=` is not enabled.
    AlsoMemberOff,
    /// The plan refuses this command (§ 10.3 of the units spec).
    TargetNeedsUnit { action: UnitAction },
    /// inspectah does not know what this instance reads.
    InstanceReadsUnknown,
    /// The planned instance enable is carried on its unit file alone.
    InstanceCarriedAlone,
    /// A configuration path the instance reads was staged from a scan
    /// with no redaction, or holds a value redaction flagged and kept.
    InstanceConfigUnchecked { path: String },
    /// Enabling may start the instance before its data under /var exists.
    InstanceDataUnderVar { paths: Vec<String> },
    // The fleet advisories of § 6.13.
}
```

1. **A report advisory is stored.** It is today's `Advisory` payload, unchanged, and it can only be written inside `Informational`. "Content not captured" on an included row is therefore not a value the type can hold.
2. **A carry advisory is computed, not stored.** It is derived from facts the row already holds, so there is no second copy that could disagree with the fact, and nothing to write wrongly. `SystemdDropIn.shadow_rationale` is removed; its sentence was the same for every row and moves to the catalog (§ 3.5).
3. **A row can have more than one carry advisory.** § 6 adds the fleet ones (a winning variant held by fewer than half the hosts, a tie, hosts that disagree on ownership). The decided model calls those "flags"; in this spec and on every surface they are advisories, so there is one word.
4. **The unit notes that ride on `attention_reason` today become carry advisories.** Read at `b2f31312`: the units collector writes three operator notes into a state row's `attention_reason` on rows that stay decided and unlocked (`ADDS_LINKS_REASON`, `MEMBER_OFF_REASON` and `target_needs_unit_text`, `crates/collect/src/inspectors/units/mod.rs` and `crates/core/src/baseline.rs`) and appends `INSTANCE_READS_UNKNOWN`; the unit plan adds `instance_notes` and `data_advisories` (`crates/pipeline/src/render/unit_plan.rs`), which `unit_state_views` joins into the same field (`crates/refine/src/projection/decisions.rs`), and the plan finds the unknown-template case by searching that field's text. Where each is computed:

   | Advisory | Computed by | From |
   |---|---|---|
   | `adds_links`, `instance_reads_unknown` | One core function, `units::row_advisories` | Two typed facts the collector writes on `UnitStateChange` in place of the text: `adds_links: bool` and `reads_unknown: bool` |
   | `also_member_off` | The same core function | The row's `also` members' links, and the row being at its preset |
   | `target_needs_unit { action }` | The same core function | The unit's name and implied action (`target_needs_unit`, `crates/core/src/baseline.rs`) |
   | `instance_carried_alone`, `instance_config_unchecked`, `instance_data_under_var` | `plan_units`, in pipeline, because each depends on the export plan | The plan's decision that the instance enable is carried; the `reads_unknown` fact replaces the text search |

   Both shells get them through one pipeline function, `unit_row_advisories(snapshot, plan, unit)`, which joins the core function's list and the plan's. The single-host projection and the aggregate handler both call it and put the list in the row DTO's `advisories` (§ 9.2). The Containerfile's `# Advisory:` line for data under `/var` is rendered from the same advisory's catalog sentence.
5. **Every other `attention_reason` writer is a reason or a lock.** The refine normalizers' lock sentences become `LockReason`s (§ 4.5), and fstab rows become `Informational` (§ 5.3).
6. **The two sets share one list of wire names and one label lookup**, so every surface shows a single list headed "Advisories".
7. Moving a type from one set to the other is a code change that has to be made on purpose.

The sentences stored today in `rationale` stay as stored English text. Converting them to typed data is translation work and is a non-goal here (§ 13).

### 3.5 Labels

**The snapshot and the refine API carry stable keys and typed data, never display text. Each surface turns a key into text from an English catalog keyed by the wire name** (Mark Russell, 2026-11-29). Translating the interface is a mid-term goal (Mark Russell, 2026-11-29); adding a language then means adding a catalog, and nothing in the snapshot or the API changes.

- The wire name (`cross_tree_symlink`, `full_shadow`) is the key.
- The HTML report, the audit markdown and the refine UI read the label from the catalog. The API sends no label. `advisory_type_str` as a display path and `ADVISORY_TYPE_LABELS` as a hand-kept map both go.
- The audit markdown gains the type label on every advisory line, the `/var` and full-shadow ones included.
- New text this spec adds on rows (default reasons, § 4; lock reasons; carry advisories, § 3.4 and § 6) is typed data with catalog entries from the start.

**What this spec converts.** Row reasons, lock reasons and advisories, and `TriageReason::Custom("unresolved redaction hint")` (`crates/refine/src/classify.rs`, read at `b2f31312`), which becomes the key `unresolved_redaction_hint`. Read at `b2f31312`, the API still sends English elsewhere: section `display_name`s, the groups endpoint's `label`s, `ExportWarning.text` (the not-carried and machine-state notices, which the UI de-duplicates by exact text, `exportWarnings.ts`), and error bodies. Those stay text in this spec and are later translation work (§ 13). The warning lines § 10 adds are `ExportWarning` entries built the same way.

**Catalog entries.** Each wire name has one entry:

```json
"tied_winner": {
  "label": "Tied winner",
  "sentence": {
    "one": "The variant on {winner_hosts_list} is selected by rule, tied {winner_hosts}/{total} with {tied_count} other variant.",
    "other": "The variant on {winner_hosts_list} is selected by rule, tied {winner_hosts}/{total} with {tied_count} other variants."
  },
  "plural_on": "tied_count"
}
```

The wire value it renders: `{"key":"tied_winner","winner_hosts_list":["web1"],"winner_hosts":1,"total":2,"tied_count":1}`.

- `label` is the short name in an advisory list. `sentence` is the text on the row and in the reports.
- A placeholder is `{field}`, and each names one typed field of the key (§ 4.5, § 6.13). A number is printed as is. A list field prints at most three items, then "and N more", through one list function in each renderer. A host list prints host names.
- A sentence has `one` and `other` forms when the key names a count field in `plural_on`, chosen by that field being 1. Only English is written, so no message-format library is added.
- **Unknown key.** The UI shows the label "Advisory" or "Reason" and the wire name in code style, and logs it once. The Rust renderers cannot meet an unknown key, because their keys are enum variants and the coverage test below fails first.
- **Tests** (§ 12.1): the catalog's keys equal the set of wire names, in both directions; each sentence's placeholders equal its key's fields; and one fixture of serialized reasons and advisories, each with its expected sentence, is rendered by the Rust lookup and by the TypeScript one, which must both match it.

Whether the catalog is one file that the Rust build embeds and the UI build imports, or two files held equal by the key test, is left to the plan. The fixture test holds either way.

### 3.6 The full shadow on each surface

An admin copies `/usr/lib/systemd/system/sshd.service` to `/etc/systemd/system/sshd.service` and edits the copy. The unit is still enabled, as its preset says, so the scan records no state change.

| Surface | Today | After |
|---|---|---|
| Snapshot | A `units.drop_ins` entry, included, `shadow_type: full_shadow`, with `shadow_rationale` | The same entry without `shadow_rationale` |
| Refine | A drop-in row with its own include | The same row, with the `full_shadow` advisory shown on it |
| HTML report | A synthesized services row, `include: false`, typed `full_shadow`, counted as an advisory | The file is shown with carried unit files, as included, and listed under Advisories with its label. No synthesized row. Not counted as informational. |
| Audit markdown | Path and rationale under "Advisories" | The same line with the type label, and a statement that the file is carried |

A full shadow that the operator excludes is an excluded row that still has the advisory.

### 3.7 Advisory or reason

A doubtful row can be included with an advisory or excluded with a reason. One rule chooses (Mark Russell, 2026-11-29):

**Include with an advisory when inspectah knows the row is real and doubts only how it is done. Exclude with a reason when inspectah doubts that the row belongs at all.**

- A full shadow is real: systemd loads the file. The doubt is that a drop-in would have been the better tool. Included, with an advisory.
- An Orphaned configuration file is a guess: it is in the list only because its file name contains the name of a removed package (§ 5). Excluded, with a reason.

A later rule that meets this choice applies the sentence above and says which side of it the row is on.

## 4. The defaults module

### 4.1 Today

Read at `7f7c0ebf`. A default is decided in five places:

| Where | What it decides |
|---|---|
| Collectors (`crates/collect`) | Every admitted config is included (`ConfigCollector::admit`); a machine-state path is excluded; a runtime updater unit is excluded (`apply_runtime_updater_default`); an active tuned profile is included (`kernelboot.rs`) |
| `finish_scan` (`crates/pipeline/src/orchestrate.rs`) | Auto packages nothing included needs, and held unit owners, are excluded (`apply_scan_package_defaults`, reading `classify_auto_carriage`'s `Unneeded` and `HeldOwner`; a held owner has one of four `OwnerHold` causes, `crates/pipeline/src/render/not_carried.rs`) |
| The merge (`crates/core/src/aggregate/merge.rs`) | Every merged row is set included, then every row with `count < total` is excluded (`narrow_non_universal`); 51 lines call `set_include` or `with_include`, tests included. A merged runtime updater row is excluded (`apply_runtime_updater_default`, called from `merge_service_sections`). A stock tuned profile, or one not on every host, is excluded (`merge_kernelboot_sections`). |
| `load_for_refine` (`crates/refine/src/normalize.rs`) | `normalize_incompatible_services`, `normalize_merge_hostile_configs` |
| `RefineSession::new` (`crates/refine/src/session.rs`) | `normalize_config_defaults`, `normalize_inspectah_repo_files`, `normalize_package_defaults`, `normalize_language_env_defaults`, on every load, single host and aggregate alike |

Three other passes write dispositions and are reconciliation, not defaults: each follows from another row's decision, not from a rule about the row itself.

| Where | What it writes |
|---|---|
| The cross-inspector shadow passes (`finalize_cross_inspector`, `crates/pipeline/src/collect.rs`) | A file another section carries becomes inventory with `shadowed_by` |
| `settle_repo_ownership` (`crates/core/src/repo_ownership.rs`), run in `finish_scan`, after the merge and on load | A repo file or key no kept repo section names, a default repo file, and a rejected or base-image key are excluded; config twins of owned files are shadowed |
| `exclude_units_of_excluded_cron_jobs` (`crates/refine/src/session.rs`), run on every refine projection (read at `a8258952`) | A generated timer whose cron job is excluded is excluded |

The aggregate command renders the merged snapshot directly (`crates/cli/src/commands/aggregate.rs`) and never runs the refine rows, so a fleet tarball and an untouched refine export of it can differ, as a scan tarball and its export can. Every claim in this subsection was read at `7f7c0ebf`, `b2f31312` or `a8258952`.

Crates depend in one direction: core, collect, pipeline, refine, web, cli. The package default asks which repo files the export stages (`InstallRepos::of`, `route_for`, `default_carried_unit_owners`, all in `crates/pipeline/src/render/`), and the classifier that drives the package and config defaults is in refine (`crates/refine/src/classify.rs`, about 735 lines without tests).

### 4.2 After

**Core holds the tables, the reason types and each rule. Pipeline runs the two passes that apply them. Nothing else decides a default** (Mark Russell, 2026-11-29; classification lives in scan and the aggregate subcommand, and refine applies only user edits, Mark Russell, 2026-11-24).

- `inspectah_core::defaults` holds the incompatible-services and runtime-updater lists (moved from `baseline.rs`), `DefaultReason`, `LockReason`, and each rule as a function from a row's facts to a disposition. The machine-state table stays in `machine_state.rs` beside it. The merge-hostile list is deleted (§ 5.3).
- Pipeline holds `decide_host`, which `finish_scan` calls, and `decide_fleet`, which the aggregate command calls. The scan command and `run_pipeline` both call `finish_scan`.
- **What happens after `finish_scan`.** Read at `ce58af0a`, two steps still change a scan's snapshot after it: the scan command clears `unmanaged_files` when the operator declines bundling (`crates/cli/src/commands/scan.rs`), and the bundler records each payload's redaction (`payload_redaction`) and its digest (`content_hash`), which it clears on every row first and sets only from the copy it writes (`render::unmanaged::bundle_unmanaged_files`, decision 32). Neither writes a disposition, and neither may: § 12.1 tests that every disposition after bundling equals the one `decide_host` wrote. The reconciliation passes of § 4.1 run where they run today.
- **The classifier moves from refine to pipeline, with the types it decides in.** Read at `b2f31312`, `crates/refine/src/classify.rs` returns refine's display types (`RefinedConfig`, `RefinedPackage` and the rest) and calls refine's `projection::row_ownership`, so it cannot move as it is. `TriageBucket`, `TriageReason`, `TriageAnnotation` and `TriageTag` move to `inspectah_pipeline::classify`, whose functions return each row's key and its `TriageTag` and nothing refine owns. Refine builds its `Refined*` types from that result and adds the projection fields (ownership) itself. Refine reads the classifier's result; it does not act on it.
- Collectors record facts and write no default. A collector that sets a default today (the runtime updater) stops, and the rule runs in `decide_host`.
- **The merge records facts and decides nothing.** `merge_snapshots` returns `MergedFacts`, which has no `Serialize`, no render entry point and private fields with read accessors. Its one conversion to an `InspectionSnapshot` is `decide_fleet`, which takes it by value. Every `set_include` in `merge.rs` goes, and with it `AggregateMergeable::set_include`, `narrow_non_universal` and the merge's call to `apply_runtime_updater_default`. This proves less than it may seem to: `InspectionSnapshot` has public fields and a `Default` (`crates/core/src/snapshot.rs`, read at `b2f31312`), so code can still build a snapshot by hand. What § 12.1 tests is the narrower property, plus the paths that matter: each of the aggregate command's output paths writes exactly the snapshot `decide_fleet` returned.
- **Refine calls neither pass.** A test fails when `crates/refine` or `crates/web` names `decide_host` or `decide_fleet`. The crate graph does not enforce this, because refine depends on pipeline. Refine does run the lock check of § 9.1, which writes nothing.
- **What refine's projection still writes.** Read at `a8258952`, every projection runs four passes after the ops (`RefineSession::project_ops`, `crates/refine/src/session.rs`). `clamp_locked_items` goes, because a `Locked` row cannot be included. `demote_lost_routes` writes an annotation, not a disposition. The other two follow from an operator's edit to another row, and each writes the reason a pass writes: the generated-timer reconciliation (`cron_job_excluded`, § 4.5), and `hold_owners_losing_a_repo`, which holds a unit owner with `unit_owner_held { hold: repo_excluded }` when the operator excludes its repo. Neither decides a default.

### 4.3 Three groups of rule

| Group | What the rule reads | Scan | Fleet |
|---|---|---|---|
| Host fact | Something true of one host: a file's kind, a confidence, an operator's edit in a refined tarball | `decide_host` | Not run again. Combined by § 4.4. |
| Context | What else is in the image: which packages are included, which repo files are staged | `decide_host` | `decide_fleet` runs it again on the merged data |
| Fleet-only | Counts across hosts; also the stock tuned profile, kept from today's merge (§ 6.13) | Not run | `decide_fleet` |

A rule keyed on a name or a path alone (a runtime updater, a machine-state path, inspectah's own repo) gives every host the same answer, so hosts cannot disagree on it. It runs in both passes. The exception is the runtime updater, the one such rule that neither locks nor sets a machine-state reason: `decide_fleet` does not run it again, and it reaches the fleet row through each host's contribution (§ 4.4), so an edit in a host's tarball still counts (§ 4.6 step 6). A rule that also reads the row's payload (an incompatible service's state) runs in both passes too, and in a fleet it reads the winning payload (§ 4.6).

### 4.4 Combining host defaults

**A fleet row is included by default only when every host has it and every host included it** (Mark Russell, 2026-11-29).

- "Every host has it" is the presence rule (§ 6.1).
- **A host that is present and made no decision does not veto** (Mark Russell, 2026-11-29). A host whose copy could not be read and a host whose row is a cross-tree symlink placeholder each have an informational row (§ 6.1). "Every host included it" counts only the hosts that contribute a decision, as below. The merged row records how many hosts had no decision, and refine shows it.
- **What each host contributes** (decision 34). A host's row is read in this order, and the first line that matches applies:

  | The host's row | Contributes |
  |---|---|
  | `Locked`, or a machine-state reason, whatever its `edited` | Nothing here. Locks and machine state are decided before this step and are final (§ 4.6 steps 3 and 4). |
  | `Informational`, or no row on a host that § 6.4 counts as present | No decision |
  | `edited: true` | Its `include` |
  | `edited: false`, with a host-fact reason or `runtime_updater` (§ 4.5) | Excluded, with that reason |
  | `edited: false`, with any other reason, or with no reason | Included: no host-fact rule excluded it. The context, fleet-only and reconciliation rules run again on the merged data (§ 4.6 steps 5, 7 and 9). |

- The merged row records how many of the hosts that have it included it, and how many of those contributions were edits. Refine shows the counts ("on 20/20, included on 15, 3 by an edit").
- The package rule "explicit on every host" (Mark Russell, 2026-11-24) is this rule: a package that is not explicit on a host contributes "excluded, `installed_with`" there, read from the fact the host recorded (explicit or not), not from the host's own `installed_with` exclusion. A host whose scan has no leaf data (`leaf_packages` absent) records no such fact: this rule reads nothing from it, and its row contributes as the table above says, as today's merge leaves such a host out of the leaf sets (`merge_rpm_sections`, read at `a8258952`).
- **Which reason the fleet row carries** (*author's call*). When every host that excluded the row gave the same reason, the fleet row carries that reason. Otherwise it carries `not_included_on_every_host`. The merge records which hosts gave each reason, so refine can show them.
- **Only host-fact defaults and operator edits are combined this way.** A host's untouched context-rule result is not carried into the fleet. The context rules run again on the merged data (§ 4.6).

### 4.5 Reasons

Every default that is not "included" writes its reason on the row (Mark Russell, 2026-11-24). A reason is typed data. Its sentence is in the catalog (§ 3.5), and any count it mentions is read from the row.

The levels below are confirmed (Mark Russell, 2026-11-29).

| `DefaultReason` | Group | Applies to | Level |
|---|---|---|---|
| `machine_state { member }` | Name | A carriable class path | `plain` or `warn` by member, as today. In a fleet, `warn` for every member that names the machine (§ 6.9, decision 37) |
| `runtime_updater` | Name | A unit that updates packages in place | `plain`, as today |
| `removed_package_leftover { package }` | Host fact | An Orphaned config (§ 3.7) | `plain` |
| `low_confidence` | Host fact | A language environment below high confidence | `plain` |
| `installer_default` | Host fact | An anaconda default package | `plain` |
| `unknown_provenance` | Context | A package whose install route is repo-less (`route_for`, which reads the repo files the export stages) | `warn` |
| `needs_review { cause }` | Host fact | A package the classifier puts in its investigate bucket and the anaconda rules do not classify, with `cause` one of `local_install`, `no_repo_source`, `version_downgrade` (older than the base image's) and `no_baseline` (no base image list to compare with) (`classify_package`, read at `a8258952`; decision 42) | `plain` |
| `installed_with { parents }` | Context | A package that is not explicit | `plain` |
| `not_needed` | Context | An auto package nothing included pulls in | `plain` |
| `unit_owner_held { hold }` | Context | An auto package that owns an enabled unit and is held (`OwnerHold`: `disabled_repo`, `no_repo`, `unresolved`, `repo_excluded`) | `plain` |
| `value_differs_across_hosts` | Fleet-only | A SELinux file-context rule that hosts set differently (§ 6.8, decisions 41 and 53) | `warn` (decision 43) |
| The other fleet reasons | Fleet-only | § 6.13 | § 6.13 |

| `LockReason` | Applies to |
|---|---|
| `incompatible_service` | § 6.5 |
| `inspectah_own_repo` | inspectah's own COPR repo file, as a config row and as a repo file |
| `installer_platform` | An anaconda platform package, as today (`is_platform_plumbing`) |

A reconciliation exclusion (§ 4.1) carries the reason `repo_ownership { cause }`, with `cause` one of `unnamed`, `default_repo`, `rejected_key` and `base_image_key`, at `plain`. It is not a default: refine's repo switch decides it, as today.

A generated timer whose cron job is excluded is excluded with the reason `cron_job_excluded { cron_job }`, at `plain`, and an include of it is refused while the cron job stays excluded, as today. Read at `a8258952`, this runs only in refine's projection (`exclude_units_of_excluded_cron_jobs`, `crates/refine/src/session.rs`), and the render carries a generated timer by its own include (`plan_generated`, `crates/pipeline/src/render/unit_plan.rs`), so a fleet that excluded a cron job and kept its timer would render differently from its untouched export. The pass moves to pipeline and runs in both passes' reconciliation (`finish_scan`, § 4.6 step 9) as well as in the projection. It keeps the row's `edited`. It is reconciliation, not a default.

In `decide_host` a row has at most one reason. When more than one rule matches, a lock wins, then a reason at `warn`, then the first match in the order of the tables above. So a repo-less package takes `unknown_provenance` even when `installer_default` or `needs_review` also matches, and keeps its `warn` level: read at `923f7ea9`, the collector marks an anaconda package that no enabled repo serves as repo-less (`crates/collect/src/inspectors/rpm/repoless.rs`), and the anaconda classifier classes such a package by name alone, so it can be an installer default too (`crates/refine/src/classify.rs`). `decide_fleet`'s order is § 4.6.

### 4.6 The order of rules in the fleet pass

`decide_fleet` applies its rules in this order (decision 30). Each step says what it may set and what it may not change. A row that a step marks final keeps its disposition to the end of the pass, so for any fleet there is exactly one answer.

1. **Rows with nothing to carry.** A path where no host's copy could be read stays `Informational` with "content not captured" (§ 6.1), except a carriable class path, which stays one withheld row (§ 7.1). *Final.*
2. **The winner** among a row's variants or payloads (§ 6.2, § 6.4, § 6.6, § 6.8), for every row that has them, whatever its presence (decision 10). Sets the selected variant and the `tied_winner`, `minority_winner` and `payload_differs` advisories. Sets no disposition.
3. **Locks**, judged on the row's key and its winning payload, never read from a host's own lock: `incompatible_service` on a state row whose winning state enables the unit (§ 6.5), `inspectah_own_repo` by path, `installer_platform` on a package an anaconda host classed as platform plumbing, and `machine_identity` (§ 6.9). *Final:* no later step changes a locked row, and no op makes it ship (§ 9.1). A variant that would enable an incompatible unit is therefore never shipped.
4. **Machine state** (§ 6.9): `machine_state` or `machine_state_varies` on a carriable class path that step 3 did not lock. *Final:* no later step removes the reason or changes its level. Presence, the per-host rule and host agreement are recorded on these rows as counts and advisories, not as reasons, and § 4.4 does not include them, even when every host included the row and the content matches (decision 44).
5. **Content and presence exclusions**, in this order, the first that applies: on a SELinux file-context rule whose hosts hold more than one value, `value_differs_across_hosts` (§ 6.8), whether or not every host has the rule; then `not_on_every_host` (§ 6.1); then, on an unmanaged path where some entries are offered and others not, `entry_kinds_differ` (§ 6.2); then `per_host_content` (§ 6.2). Differing file-context values are tested before presence so that a host lacking the rule cannot put the row at `plain`: two hosts with context X, one with Y and one without the rule give `value_differs_across_hosts` at `warn`, and the row shows 3/4 like any row. *Final:* host agreement and the context rules never include a row this step excluded, and only step 7's `unknown_provenance` replaces its reason. The per-host content rule therefore beats host agreement.
6. **Host agreement** (§ 4.4) on every row steps 1 to 5 left open. A unit's state row takes decision 28's rule instead, in step 8, unless a host edited it or a host contributes `runtime_updater`, when it takes host agreement over the contributions like any row.
7. **Context rules and the fleet-only default** on the merged data, on rows step 6 decided and that no host edited: the package rules of § 6.3, the install route, and `stock_tuned_profile` when the winning tuned profile is a stock one (§ 6.13). A context rule may include a package that step 6 excluded with `installed_with` (an owner of an enabled unit), and may exclude a row step 6 included (`not_needed`, `unit_owner_held`, `unknown_provenance`, `stock_tuned_profile`). **`unknown_provenance` also reaches the rows that limit leaves out** (*author's call*): on every package whose merged route is repo-less, whatever reason step 5 or step 6 gave it and whether or not a host edited it, `unknown_provenance` is the row's reason, in place of any other, so the row is at `warn`, as a repo-less package is on a single host (§ 4.5). Otherwise a package not on every host would keep `not_on_every_host` from step 5, and an edited one the reason host agreement gave it, both at `plain`. It changes no include except the exclusion above, and the row still shows its n/N and the hosts per reason. It changes nothing else.
8. **Unit state rows** that no earlier step decided: included when the unit will exist in the image, by the packages steps 6 and 7 decided (§ 6.4, decision 28); otherwise excluded with `unit_not_in_image`.
9. **Reconciliation** on the decided snapshot: `settle_repo_ownership`, as after today's merge, and the generated-timer reconciliation (§ 4.5). They change only repo files, keys, the shadows of their config twins and generated timers, and never a locked or machine-state row.

Operator edits in a refined host tarball are read in step 6 only. Steps 3 to 5 do not read them, so an edit on every host includes neither a locked row nor a row the content rules excluded (§ 12.1, the precedence test).

**Where each reason is set.** One row per `DefaultReason` and `LockReason` of § 4.5 and § 6.13. "A host edited it" means at least one host's row at the key has `edited: true`. "Today" is the code that writes the exclusion at `a8258952`.

| Reason | Today | `decide_host` | `decide_fleet` | A host edited it | A unit state row |
|---|---|---|---|---|---|
| `machine_state { member }` | The config collector (`MachineState`) | Name rule, by path | Step 4 | Counted on the row; changes nothing | Not a unit row |
| `machine_state_varies { member }` | None: the merge writes a withheld row | Never | Step 4 | Counted on the row; changes nothing | Not a unit row |
| `runtime_updater` | The units collector and the merge (`apply_runtime_updater_default`) | Name rule, by unit name | Step 6: each untouched host contributes it (§ 4.4) | Host agreement over the contributions | Step 6 decides it, so step 8 never does |
| `removed_package_leftover { package }` | `normalize_config_defaults` | Host fact | Step 6, from the contributions | Host agreement | Not a unit row |
| `low_confidence` | `normalize_language_env_defaults` | Host fact | Step 6 | Host agreement | Not a unit row |
| `installer_default` | The anaconda classifier, through `normalize_package_defaults` | Host fact | Step 6 | Host agreement | Not a unit row |
| `needs_review { cause }` | `normalize_package_defaults`, the investigate bucket | Host fact | Step 6; step 7 puts `unknown_provenance` in its place when the merged route is repo-less | Host agreement | Not a unit row |
| `unknown_provenance` | `normalize_package_defaults`, the trust gate | Context, before every reason at `plain` | Step 7, on every package whose merged route is repo-less, in place of any reason steps 5 and 6 gave it | Set: it replaces the reason and leaves the include as step 6 set it | Not a unit row |
| `installed_with { parents }` | `normalize_package_defaults` (not a leaf); the merge's leaf filter | Context | Step 6, from each host's explicit fact (§ 4.4); step 7 may include an owner of an enabled unit | Host agreement | Not a unit row |
| `not_needed` | `apply_scan_package_defaults` (`Unneeded`) | Context | Step 7 | Not set | Not a unit row |
| `unit_owner_held { hold }` | `apply_scan_package_defaults` (`HeldOwner`); `hold_owners_losing_a_repo` in refine's projection | Context | Step 7 | Not set | Not a unit row |
| `not_on_every_host` | `narrow_non_universal`; the prevalence gates of `normalize_config_defaults` and `normalize_package_defaults`; `merge_default_target`, `merge_fcontext_rules` and the tuned gate, where a host lacks the item | Never | Step 5, after `value_differs_across_hosts`; on a repo-less package, step 7's `unknown_provenance` takes its place | Final: no edit includes the row | Step 5 decides a state row a host lacks, before step 8 |
| `value_differs_across_hosts` | `merge_fcontext_rules`, where hosts set a rule differently | Never | Step 5, first, whether or not every host has the rule | Final: no edit includes the row | Not a unit row |
| `entry_kinds_differ` | `narrow_non_universal`, which excludes every entry at such a path with no reason | Never | Step 5 | Final: no edit includes the row | Not a unit row |
| `unwritable_kernel_argument` | § 6.6, a kernel argument whose winning value no spelling on the fleet line can hold (an occurrence with an unclosed double quote), set when step 5 would otherwise carry it | `plain` |
| `per_host_content` | None | Never | Step 5 | Final | Step 5, as for any payload (§ 6.8) |
| `not_included_on_every_host` | None | Never | Step 6, when the hosts that excluded the row did not all give one reason (§ 4.4) | Set by host agreement | An edited state row, in step 6 |
| `unit_not_in_image { package }` | None | Never | Step 8 | Not set: step 6 decides an edited state row | Step 8 |
| `stock_tuned_profile` | `merge_kernelboot_sections` | Never: a single host includes its active profile | Step 7 | Not set: host agreement decides | Not a unit row |
| `repo_ownership { cause }` | `settle_repo_ownership`; the repo collector (a default repo file, a rejected key, a key the base image ships) | Reconciliation in `finish_scan` | Step 9 | The repo switch decides it, as today | Not a unit row |
| `cron_job_excluded { cron_job }` | `exclude_units_of_excluded_cron_jobs`, refine's projection only | Reconciliation in `finish_scan` | Step 9 | Set whatever the edit; `edited` is kept | Not a unit row |
| `incompatible_service` (lock) | `normalize_incompatible_services` | Name and state rule | Step 3, on the winning state | Final | Step 3 decides it |
| `inspectah_own_repo` (lock) | `normalize_config_defaults`, `normalize_inspectah_repo_files` | By path | Step 3 | Final | Not a unit row |
| `installer_platform` (lock) | The anaconda classifier | Host fact read by a lock rule | Step 3 | Final | Not a unit row |
| `machine_identity { member }` (lock) | None | Never | Step 3 | Final | Not a unit row |

**Today's exclusions that take no reason.** Each other exclusion the scan, the merge and refine write at `a8258952` goes, as follows:

- A variant held by fewer hosts than the fleet, on a row every host has (`narrow_non_universal` on a variant's own count): gone. The variant's count no longer gates (decision 10).
- A default target or a tuned profile that hosts set differently (`merge_default_target`, the tuned gate in `merge_kernelboot_sections`): the most prevalent wins, with `payload_differs`, and the operator can choose another value the hosts have (§ 6.8).
- A SELinux file-context rule that hosts set differently (`merge_fcontext_rules`): the exclusion is kept, with the reason `value_differs_across_hosts` (§ 6.8).
- An unmanaged path where some entries are offered and others not (`narrow_non_universal`, because no keyed variant is on every host): the exclusion is kept, with the reason `entry_kinds_differ` (§ 6.2).
- A config in the classifier's baseline bucket (`RpmOwnedDefault`, `BaselineMatch`): the rule is deleted (§ 5.5).
- fstab and crypttab (`normalize_merge_hostile_configs`): deleted; a fstab entry is informational (§ 5.3).
- A state row that disables or masks an incompatible unit, and a drop-in for one: ordinary rows (decision 13).
- `clamp_locked_items`: removed (§ 4.2).
- `rpm.base_image_only` entries, recorded excluded: `Informational`. Their readers count them (`render/baseline_fmt.rs`) or read their names (`crates/web/src/adapter.rs`); none reads their include.
- `leaf_packages` cleared on a fleet in `RefineSession::new`: removed in landing 2 (§ 5.1).
- `demote_lost_routes`: writes no disposition (§ 4.2).
- A SELinux boolean that hosts set differently (`merge_selinux_booleans`): it has no row and no disposition, and stays a listed conflict that is not carried (§ 13).

## 5. Single-host defaults at scan

The single-host half is specified here and lands first (§ 17), so that the fleet pass is built on the module the scan already uses.

### 5.1 What moves

Every default in the refine rows of § 4.1's first table moves into `decide_host`. `load_for_refine` and `RefineSession::new` then run no default pass on a single-host snapshot. On a fleet snapshot they keep running, rewritten onto the new types, until `decide_fleet` exists; landing 2 removes them for fleets, with the lines that clear `leaf_packages` on an aggregate and the two prevalence gates (`agg.count < agg.total` in `normalize_package_defaults` and `normalize_config_defaults`), which § 6 replaces (decision 31). Refine's raw-JSON disposition patch goes in landing 1 (§ 3.2 rule 9).

| Today, in refine | After, in `decide_host` |
|---|---|
| Incompatible service excluded and locked | § 6.5 |
| inspectah's own COPR repo file excluded and locked | `Locked { inspectah_own_repo }` |
| Orphaned config excluded | `Decided { include: false, removed_package_leftover }` (Mark Russell, 2026-11-29) |
| A package that is not a leaf excluded | `installed_with` |
| A package whose install route is repo-less excluded (the trust gate in `normalize_package_defaults`) | `unknown_provenance`, at `warn` |
| A package in the classifier's investigate bucket excluded: a local install, no repo source, a downgrade, or no baseline to compare with | `needs_review { cause }`, or `unknown_provenance` where the route is repo-less (§ 4.5) |
| Anaconda platform package excluded and locked | `Locked { installer_platform }` |
| Anaconda installer-default package excluded | `installer_default`, or `unknown_provenance` where the route is repo-less (§ 4.5) |
| Anaconda package promoted by a service or config signal, or ambiguous: included | Included, no reason |
| A package that owns a unit enabled on the host included | Included, no reason (Mark Russell, 2026-11-21) |
| Language environment at medium, low or unknown confidence excluded | `low_confidence` |

Unchanged by the move: a config with an unresolved redaction hint is classed "investigate" and stays included by default. The scan's own defaults of § 4.1 (`apply_scan_package_defaults`, the runtime updater) move into `decide_host` too, a held owner taking `unit_owner_held` in place of a bare exclusion.

### 5.2 What stays in refine

A repo-less package that needs an upload is resolved in refine, because only refine can take the upload (Mark Russell, 2026-11-05). Its default exclusion is the trust gate, which moves to the scan as `unknown_provenance` (§ 5.1), so the scan tarball and an untouched export agree on it. What stays in refine is the upload: read at `b2f31312`, recording one (`RefineSession::set_uploaded`) sets the package's `uploaded`, `repoless_cached`, `cache_path` and `uploaded_version` and changes no disposition. Those four fields, the staged RPM under `repoless-packages/` and the install lines that route that package are the only permitted difference in § 12.2's parity test, and only in a case where an upload was made; an untouched export has none.

### 5.3 fstab and crypttab

Read at `a2a5cba5` by a code analysis and not re-read: `/etc/fstab` and `/etc/crypttab` are `%ghost` files on RHEL 9.8 and 10.2, the collector never takes them as config rows, and `storage.fstab_entries` reach only reports and kickstart comments. Refine's lock on them changes nothing that ships.

- `normalize_merge_hostile_configs` and `MERGE_HOSTILE_PATHS` are deleted.
- A fstab entry is `Informational`: it can never ship, so it offers no decision (§ 3.2 rule 6).
- A collector test asserts that neither path is ever a config row, on the RPM and the ostree branch.

### 5.4 Already closed

Two rows the earlier trace listed are no longer differences at `7f7c0ebf`:

- **RPM-modified configs.** The collector admits every captured config as included.
- **A full-shadow unit.** Refine no longer adds a state row for it (§ 3.1), so neither path writes a `systemctl` line for it.

### 5.5 Not live today

`normalize_config_defaults` excludes configs of kind `RpmOwnedDefault` and `BaselineMatch`. No collector emits either kind at `7f7c0ebf`: an unmodified RPM config is skipped before it is read, and nothing constructs `BaselineMatch` outside tests. The rule is deleted with the normalizer.

## 6. Fleet merge rules

The merge records the facts below. `decide_fleet` applies the rules. Where a subsection restates a decision taken before this spec, the record gives its date.

### 6.1 Presence

- **An item is present on a host when it exists there at all, with any content.** Defaults include only what is on every host (Mark Russell, 2026-11-24). A row present on fewer hosts is excluded with the reason `not_on_every_host`, and shows n/N, unless § 4.6 gives it an earlier reason or one at `warn`: a lock, a machine-state reason (§ 6.9), `value_differs_across_hosts` on a file-context rule whose values differ (§ 6.8), or `unknown_provenance` on a repo-less package (§ 4.6 step 7).
- **A host whose copy could not be read is present** (decision 12). It holds no variant. The row has the advisory `content_not_read`, with the number of such hosts. When no host's copy could be read, the row stays informational with "content not captured".
- **A host is present at an item exactly where its scan recorded a row for it**, for every kind, as today's merge has it (decision 36). A host with no row at a path is not present there and holds no variant, whatever package owns the path on it. The one exception is a unit's state: § 6.4 reads it from the scan's unit inventory on a host with no state row. At a `config.files` path, the host's row gives its state, by the first line that matches:

  | The host's row at the path | State |
  |---|---|
  | A cross-tree symlink placeholder | Present, no variant |
  | A row whose content could not be read, or the withheld row of § 6.9's carve-out after a failed read | Present, copy not read |
  | A withheld row or a class entry at a class path outside § 6.9's carve-out | Not asked: that path stays one withheld row (§ 6.9) |
  | Any other row, of any disposition | Holds the variant of its content |
  | No row | Absent |

- **A config some hosts changed and the rest did not is not on every host.** Changed on 1 of 3 hosts, it is excluded with `not_on_every_host` and shows 1/3. Changed the same way on 2 of 3, it is excluded and shows 2/3, and one override includes it. Changed on every host, the winner rule of § 6.2 applies.
- **A row with no payload never votes for content.** A cross-tree symlink placeholder and an uncaptured file are informational (§ 3.2) and are kept out of every content variant. Today the placeholder counts as a vote and hashes like an empty file, because `content_captured()` is false only for `ContentNotCaptured` (read at `7f7c0ebf`). Tested in both hostname orders. Closes `inspectah-cross-tree-symlink-placeholders-count-as-payload-votes-in-fleet-merge`.

### 6.2 Variants and the winner

- **Variant identity** is SHA-256 over the stored content, byte for byte (Mark Russell, 2026-11-24; decision 11). Nothing in the content is rewritten before it is hashed, because the spelling of a placeholder does not prove that redaction wrote it: two hosts' `/etc/salt/minion_id` can read `REDACTED_NODE_1` and `REDACTED_NODE_2` as their real ids, and the redactor says the same of a password spelled like a token (`crates/pipeline/src/redaction/engine.rs`, read at `a8258952`).
- **Placeholders are numbered within each stored text** (decision 39). Read at `a8258952`, `redact` numbers them across the whole snapshot with one registry (`CounterRegistry`), so one file redacted on two hosts can read `REDACTED_PASSWORD_1` on one and `REDACTED_PASSWORD_2` on the other when the hosts hold different secrets in other files. The redaction pass instead starts each stored text's numbering afresh, as the bundler already does for the unmanaged payloads it redacts itself (`redact_payload`, read at `ce58af0a`; `process-docs/skills/machine-state-class.md`), and keeps one snapshot-wide set of the tokens it issued, which its hint check reads (`CounterRegistry::issued`). A placeholder then depends only on its own text, so no provenance needs to reach the merge: a file that differs between hosts only in its secrets' values is one variant, which is decision 11's accepted consequence; a scan taken with redaction off, and a file redaction left unchanged, hash as read; two copies that differ in which of their secrets are equal are two variants, as their stored text shows; and literal text spelled like a token is compared as written, so the two minion ids above are two variants and § 6.9 locks them. The secrets report already says a token proves nothing across files (`render/secrets.rs`). The key never covers content as it was before redaction. The carried bytes are the stored content of the variant's first host in hostname order.
- **Unmanaged files** take the same key: SHA-256 over the bytes the export ships, never over content as it was before redaction. **Invariant:** no hash of content as it was before redaction is kept in a snapshot or a tarball when the payload is redacted or withheld (decision 32). Read at `ce58af0a`: the walk computes no digest (`crates/collect/src/inspectors/nonrpm.rs`); `bundle_unmanaged_files` (`render/unmanaged.rs`) clears every row's `content_hash` before it reads or writes anything, then sets it on each regular file it writes, read back from the copy (`UnmanagedFile::record_shipped_payload`); refine reads the field and never sets it; and the merge keys unmanaged variants on it (`content_variant_key`, `merge.rs`), so a row whose `content_hash` is empty has no key. The walk includes every row it writes, and no rule in § 5.1 excludes an unmanaged row, so every row is included when the bundler runs. **An entry is offered** when it has a key and an input tarball holds bytes whose SHA-256 is that key ("Where a fleet's bytes come from", below). A scan tarball holds them for every row its bundler wrote; a refined host tarball holds them only for the rows it included. Every other entry, keyed or not, is an observation. Every row a host can hold at an unmanaged path:

  | The host's row | Key | State (§ 6.1) | Can win | An operator can choose it | Ships |
  |---|---|---|---|---|---|
  | A payload shipped as read: binary, text redaction changed nothing in, or a scan taken with redaction off (`payload_redaction: unchanged`) | The digest of the copy shipped | Holds the variant of its content when offered; an observation otherwise | When offered | When offered | When it is the path's selected variant and the path is included, with the bytes an input held |
  | A redacted payload (`redacted`), including a file the snapshot also holds (an `.env` or compose file), which ships the snapshot's redacted copy, numbered by the redaction pass as the bullet on placeholders says | The digest of the redacted copy | As the row above | When offered | When offered | As the row above |
  | A payload withheld because redaction could not check it (`withheld`: not UTF-8, too large, or changed since the scan read it) | None | Present, no variant | Only on a path where no entry is offered | No | Never |
  | A recreated symlink, including one whose target could not be read, which stages nothing | None | Present, no variant | Only on a path where no entry is offered | No | Its link, only as the winner of such a path, when included |
  | A symlink withheld for a credential in its target (`link_target_credential`) | None | Present, no variant | Only on a path where no entry is offered | No | Never |
  | A row the bundler does not write: one excluded when it runs (none is, as above), or one at a path the export withholds by name (`unmanaged_withheld`, `crates/pipeline/src/render/configtree.rs`: under `/etc/systemd/system`, or a withheld member's path) | None | Present, no variant | Only on a path where no entry is offered | No | Never |
  | A row whose payload the scan shipped, excluded by an operator in refine, in a refined host tarball | The key the bundler recorded at scan, kept | As the first row, and it contributes its exclusion (§ 4.4) | Only when another input holds its bytes: refine's export copies only included payloads (`extract_payload_dirs_from_tarball`, `crates/refine/src/session.rs`, read at `9c0701af`), so this tarball holds none | As the column before | As the first row |
  | Any row of a snapshot written without bundling (`--inspect-only`) | None | Does not reach a fleet: the scan writes it as JSON, and the aggregate command reads only tarballs (`load_snapshot_from_tarball`, `crates/cli/src/commands/aggregate.rs`) | | | |
  | A path in `unmanaged_files.withheld` | Not a row of `items` | Not asked: a class path stays one withheld row (§ 6.9) | No | No | Never |

  - **An observation never votes**, as § 6.1 says of a row with no payload: it holds no variant, and no variant's count includes its host. Its host is present (§ 6.1), and its row is a decided row, so unlike a placeholder it contributes its include to host agreement like any host's row (§ 4.4) (decision 52). That include decides a default only on a path where no entry is offered: on a path that also has offered entries, step 5 of § 4.6 excludes the row first (below), and the host's include is counted on the row.
  - **Some entries are offered, others not: excluded by default** (decision 48), with the reason `entry_kinds_differ`, at `plain`, set in § 4.6 step 5 after `not_on_every_host` and before `per_host_content` (decision 52 for the reason, its name, its level and its place). A host whose entry is not offered holds something the scan knows and that differs, a link or a file whose payload did not ship, so shipping the offered winner over it by default would change that host's layout; and one host's file could win over links on all the others, because a link cannot be chosen while any file is offered. This is an exception to decision 9 for an unmanaged path with mixed kinds; decision 9 still governs a path whose entries are all offered. Read at `ce58af0a`, the merge already excludes every entry at such a path, because no keyed variant is on every host (`narrow_non_universal`, removed by § 4.2); that exclusion is kept and now carries a reason. The row shows each entry with its hosts. The row's variants are the offered entries alone, and the winner rule below runs over them. An override includes the offered winner, which needs no acknowledgement, and the fleet then ships it to every host, one whose own row was a link, a withheld payload or bytes no input held included. The entries that are not offered still cannot be chosen and never ship. The observations stay entries of their own with their hosts, grouped as "What is compared" says, ranked after every offered variant and never `Selected`; today the merge groups the unkeyed ones by the whole row (`VariantKey::NoDigest`, `merge_with_variants`). The selected variant carries the path's one disposition (below), so no observation is included or ships.
  - **No entry is offered.** The path has no variant and no choice. Read at `ce58af0a`, the merge keeps one row, the most prevalent with a tie to the first host, and keeps of the other hosts' rows only the winner's host list (`payload_hosts`, in `merge_items`). After, the entries group as "What is compared" says, one per distinct value with its hosts (decision 52, a change to the landed merge, which § 6.8's payload counts and hosts need). The winner is § 6.8's: the most prevalent entry, a tie broken by a hash of its compared value, with § 6.8's advisories and § 6.2's per-host rule. It carries the path's disposition. A recreated link ships when it wins and is included. Every other entry ships nothing whatever its disposition: a withheld payload or a withheld link, as on a single host, and a keyed entry whose bytes no input holds (`unmanaged_file_withheld`, below).
  - **What is compared.** Agreement between observations, each entry's count, the winner and the per-host content condition read only the fields of `UnmanagedFile` that decide what ships (`crates/core/src/types/nonrpm.rs`, read at `9c0701af`), by the first line that matches:

    | The entry | Compared |
    |---|---|
    | Offered | `content_hash`, its key |
    | A key, and no input holds its bytes | `content_hash` |
    | No key, `file_type` symlink and `payload_redaction` unchanged: a link | `link_target` |
    | No key, anything else: a withheld payload, a link withheld for its target, a row the bundler did not write | `payload_redaction`, with its cause |

    Never compared: `size`, `provenance` (the timestamp `last_modified` and the signals derived from the host), `under_var`, `disposition`, `locked`, `acknowledged`, `aggregate` and `variant_selection`. Read at `9c0701af`, the merge compares unkeyed rows as whole rows with only the prevalence cleared and the include set (`normalized_row`, `crates/core/src/aggregate/merge.rs`), and the collector records each link's timestamp (`provenance.last_modified`), so three hosts holding one link target, deployed at different times, are three entries of one host each, and the per-host rule excludes the link. Each entry shows its first host's row in hostname order and lists its hosts, so no host's link target or withheld reason is reported as another's; the timestamps are not kept per host (decision 52).
  - **Where a fleet's bytes come from.** Read at `9c0701af`, no fleet ships an unmanaged payload. The aggregate command reads only `inspection-snapshot.json` from each input (`load_snapshot_from_tarball`, `crates/cli/src/commands/aggregate.rs`) and calls `render_all`, which writes a `COPY unmanaged/...` line for each included unmanaged file (`unmanaged_file_lines`, `crates/pipeline/src/render/unmanaged.rs`) and stages no payload: only the scan calls the bundler (`crates/cli/src/commands/scan.rs`). So the aggregate tarball has no `unmanaged/`, and its Containerfile names sources the tarball does not hold (*inferred*: `podman build` stops at the first such `COPY`; not run). A refine export of that tarball extracts the included paths' `unmanaged/` entries from it (`extract_payload_dirs_from_tarball`), finds none, and carries the same `COPY` lines with no bytes. § 12.2's fleet parity holds today only because both sides lack the same files. After:
    - The aggregate command reads each input tarball's `unmanaged/` entries with its snapshot. A host holds a keyed row's bytes when its tarball's regular-file entry at `unmanaged/<path>` hashes, by SHA-256, to the row's key. An entry that hashes to anything else is a warning naming the host and the path, and is not held. The merge records on each keyed entry whether an input held its bytes (§ 7).
    - The aggregate tarball holds each held key's bytes once, in a store named by digest under `aggregate/unmanaged/`, taken from the first host in hostname order that holds them (decision 52). The store holds only bytes an input's own bundler wrote, so the fleet tarball holds no payload its inputs did not.
    - One pipeline function stages a fleet's `unmanaged/` from the snapshot and the store, skipping every entry `unmanaged_file_withheld` withholds: for each included path whose selected variant is offered, that variant's bytes from the store, their SHA-256 checked against the key before they are written; and each included link that wins its path, recreated as the bundler recreates one. A store entry that is missing or does not match refuses the write and names the path. The aggregate command calls it for its tarball. Refine's export of a fleet calls it in place of extracting `unmanaged/`, and carries the store unchanged, so a refined fleet can still select another offered variant. A single-host export is unchanged.
    - `unmanaged_file_withheld` gains the reason `payload_not_in_inputs`, for an entry with a key whose bytes no input held, so the render, the export and the notices give it no `COPY`, no extraction and no shipped-copy advice, as for a withheld payload.
    - This release carries fleet payloads (decision 35).
  - **What reaches the snapshot and the API.** An observation stays an entry at the path with its hosts in `aggregate`, and the path's prevalence counts its hosts in `count` and their includes in `included_on`, as for any host's row. § 7 adds one fact for these entries: whether an input held a keyed entry's bytes. Read at `ce58af0a`, the aggregate view offers as options only the entries with a key, offers no choice when fewer than two remain, and lists the rest in the unmanaged variant payload's `unshipped`, each with `file_type`, `hosts` and `host_count` (`UnmanagedFileVariantPayload`, `UnshippedFileObservation`, `crates/web/src/aggregate_handlers.rs`). That is kept, as the unmanaged variant of § 9.2's tagged `variant_payload`, with "offered" in place of "with a key": `unshipped` also lists a keyed entry whose bytes no input held, and a `SelectVariant` naming it is refused with 422, as for any key that is not an option. On a path with no offered entry and more than one entry, `unshipped` lists every entry, the winner's included.
- The merge warns when its inputs differ in redaction state.
- **Every path gets a winner and per-variant counts**, whatever its presence (decision 10). Presence gates only the default.
- **The winner is the most prevalent variant. A tie breaks by content hash order** (Mark Russell, 2026-11-24).
- **A tie is shown as a tie**: the advisory `tied_winner`, rendered as "A selected by rule, tied 4/4 with B" (Mark Russell, 2026-11-25).
- **A winner held by fewer than half the hosts** has the advisory `minority_winner` (Mark Russell, 2026-11-24).
- **Per-host content.** When a path is on every host, the fleet has at least 3 hosts, and the winning variant is held by one host, the row is excluded with the reason `per_host_content`, "every host has different content, likely per-host" (Mark Russell, 2026-11-24). This replaces an exclusion list: static NetworkManager and ifcfg files, host certificates at fixed paths, and configs with the host's name in them all meet it.
- **One disposition per path.** Selecting a different variant moves the include with it, as it does today (landed 2026-11-25 at `6f042503`; `process-docs/skills/variant-selection-carries-the-include.md`): the path stays included when any entry was, and excluded otherwise, so a selection on an excluded path leaves it excluded (`carry_path_include`, read at `3c196945`). The same holds for the value choice of § 6.8. A selection sets `edited` (§ 3.2), and one that changes what an included `warn` row ships needs the acknowledgement (§ 9.1). The skill file is updated in the task that changes this.

The first acceptance case under these rules: on the two-host fleet, `/etc/sysctl.d/99-driftify.conf` is on 2/2 hosts with two variants at 1/1. The fleet is smaller than 3, so the per-host rule does not apply. The winner is the first by hash order, the row is included, and it has the `tied_winner` advisory.

### 6.3 Packages

- **A package is named on the install line only if it is explicit (user-installed) on every host** (Mark Russell, 2026-11-24). This is § 4.4 applied to packages.
- **A package on every host that is explicit on only some keeps its row**, excluded, with the reason `installed_with` and its counts: "on 20/20, explicit on 5, installed with P". Excluding P takes it along through dnf. Today such a package has no row (§ 1). The merge records, per package, the number of hosts on which it is explicit.
- **Accepted consequence** (Mark Russell, 2026-11-24): with no included parent it is excluded although some hosts asked for it. One edit includes it. The intent cascade is not taken (§ 13).
- **A package that owns a unit enabled on the source hosts is carried by default**, and "package on every host" for that rule reads "package in the image", named or pulled in as a dependency (Mark Russell, 2026-11-21 and 2026-11-24). An owner whose dependencies need a disabled repo is not carried by default; the notice names it with the reason. In a fleet, "enabled" keeps today's meaning: enabled on at least one host (`units.enabled_on_any_host`, read at `7f7c0ebf`).
- The context rules of § 4.3 (not needed, unit owner, install route) run again on the merged data, because what is in the fleet image differs from what was in each host's.
- Package identity is `name.arch` throughout.

### 6.4 Units and quadlets

- **The default state of a unit is the most prevalent state across hosts**, for native units and quadlets alike (Mark Russell, 2026-11-24).
- **A unit's state is a payload with a winner, as § 6.8** (Mark Russell, 2026-11-29). Every host that has the unit votes with its state. A host where the unit is at its preset has no state row, and its vote is read from the scan's unit inventory. The merged inventory already keeps the state most hosts have (`UnitSection.enabled_on_any_host`'s comment, read at `7f7c0ebf`).
- **The state row is included by default when the unit will exist in the image:** its owning package is in the image, named or pulled in as a dependency, or its own unit file is carried. This is the "package in the image" reading (Mark Russell, 2026-11-24), and for a unit's state row it takes the place of § 4.4, unless a host edited the row or a host's row is a runtime updater's (§ 4.6 steps 6 and 8). A unit enabled on 15 of 20 hosts and at a disabled preset on the other 5 is enabled in the fleet. A unit missing from 5 hosts has a package that is not on every host, so the package is excluded and the state row with it.
- **Ties:** enabled beats anything, for working images; disabled beats masked, since a mask could break the hosts that only disabled the unit (Mark Russell, 2026-11-24).
- A unit file or a quadlet is also config, and its content follows § 6.2. *Inferred:* a quadlet's enablement mostly lives in its `[Install]` section, so it follows the content variant.
- The runtime-updater default (`apply_runtime_updater_default`) moves into the passes like every other default (§ 4.2). In a fleet each host's untouched runtime-updater row contributes its exclusion (§ 4.4), so a runtime updater enabled on every host stays excluded (§ 4.6 step 6).

### 6.5 Incompatible services

Decision 13. The units are `dnf-makecache.service`, `dnf-makecache.timer` and `packagekit.service` (`INCOMPATIBLE_SERVICES`, read at `7f7c0ebf`).

| Row | Disposition |
|---|---|
| A state row that enables one | `Locked { incompatible_service }` |
| A state row that disables or masks one | An ordinary row, included by default |
| A drop-in for one | An ordinary row |

- The enabled inventory keeps an incompatible unit's entry, so a host where the unit is enabled by preset casts its preset vote under § 6.4 (decision 57, Mark Russell, 2026-11-30). The unit still does not count as enabled when deciding which packages to carry, because the package-owner rule (`enabled_units_by_owner`) filters the incompatible units.
- The rule is keyed on the unit's name and its state, and runs in both passes. In a fleet it is judged on the winning state (§ 4.6 step 3, decision 30), never read from a host's own lock: when one host enables the unit and two disable it, the winner is disabled and the row is ordinary, with `payload_differs`. No op can make the row ship an enable (§ 9.1).
- **The presets, measured on RHEL 9.8 and RHEL 10.2 VMs (2026-11-30, § 12.5).** The scan records a state row only when a unit differs from its preset, so the preset decides which of these rows exist. On both releases `dnf-makecache.timer` is enabled by preset (`90-default.preset`: `enable dnf-makecache.timer`) and enabled on a stock host, so a stock host has no state row for it: a host that disables or masks it produces an ordinary row, and a host that leaves it enabled produces none. `dnf-makecache.service` is `static`, with no preset, so no host has a state row for it. `packagekit.service` is not installed on a stock host of either release (no `PackageKit` package, no unit file), so its rows exist only where a host installed it.

### 6.6 Kernel arguments

- **Arguments merge one by one.** Each argument is an item, carried when it is on every host; a differing value takes the most prevalent (Mark Russell, 2026-11-24). This replaces the pick of one whole command line (`merge_kernelboot_sections`, `most_prevalent_scalar`).
- **Where it runs.** The parser that reads a command line the kernel's way (`kernel_args`) and the bootloader filter (`is_bootloader_karg`) are in pipeline (`crates/pipeline/src/render/safety.rs`, read at `b2f31312`). The merge therefore records each host's `kernel_boot.cmdline` as a fact, and `decide_fleet` merges the arguments.
- **Identity.** An argument is identified by its parsed name, compared as the kernel compares names, with `-` and `_` equal (`kernel_name_eq`). Only operator arguments take part: the ones `operator_kargs` keeps after the bootloader filter, which removes `root`, `resume`, `rd.luks.uuid`, `rd.lvm.lv`, `console`, `crashkernel` and the rest of `KARGS_BOOTLOADER_NAMES` before any merge.
- **A host's value for a name** is the ordered list of every occurrence of that name on the host's line, each kept as `KernelArg::value` gives it (read at `a8258952`): none for an argument with no `=` (a bare flag, `nosmt`), and the text after the `=` otherwise, which may be empty. So `printk.time` and `printk.time=` are two values, as they are to the kernel, and a repeated argument (`rd.md.uuid=A rd.md.uuid=B`) is one value of two parts. Each host votes once per name. The comparison key, the tallies of § 7 and the tie hash all read this form, in which a bare occurrence serializes as `null`.
- **The winner** is the most prevalent value; a tie breaks by the hash of the value's serialized form, as § 6.8. § 6.2's per-host rule applies to the value, so a per-host `ip=` address on three or more hosts is not carried. `minority_winner`, `tied_winner` and `payload_differs` apply.
- **Order and spelling.** Carried arguments are written in the order of their first appearance, reading each host's line in hostname order. The values of one name keep their order within the winning value. Each carried occurrence is written as the first host in hostname order that holds the winning value wrote it (`KernelArg::raw`), so a bare flag stays bare and an empty assignment keeps its `=`.
- **No edit in this spec's three landings** (decision 45). Read at `b2f31312`, a single host shows its command line as one read-only context item and carries every operator argument; there is no item id for an argument. In these landings a fleet keeps that: the arguments are not rows with a disposition, and refine shows each one read-only with its n/N, its values with their hosts, whether it is carried and why not (§ 9.2). The fleet's `kernel_boot.cmdline` holds the carried operator arguments, and `kernel_boot.argument_tallies` holds every argument's facts (§ 7). Decision 45 gives a fleet's arguments an include switch and a value chooser after these landings, with its own short design and review, built after the fleet row exists (§ 13).
- A redacted argument is tallied like any other; when carried, the kargs.d file leaves it out and the owed-argument notice names it, as on a single host (`kargs_toml`, `owed_kernel_arguments`).
- Output stays the kargs.d TOML inspectah writes under `/usr/lib/bootc/kargs.d/`.
- `kernel_boot.grub_defaults` is removed (decision 17).

Examples, on three hosts, none of them removed by the bootloader filter: `mitigations=auto,nosmt` on all three is carried; `hugepages=512` on two is not carried, `not_on_every_host`; `audit=1` on two and `audit=0` on one carries `audit=1` with `payload_differs`; `ip=` with a different address on each is not carried, `per_host_content`; `rd.md.uuid=A rd.md.uuid=B` on all three is carried as both, in that order.

### 6.7 `/etc/hosts`

`/etc/hosts` is ordinary config: its drift is shown and § 6.2 applies. The kickstart's merged list of every host's added lines goes (`hosts_additions` in `merge_network_sections`, read at `7f7c0ebf`). Per-place differences belong to config management (Mark Russell, 2026-11-24).

### 6.8 Kinds with a payload and no content picker

Decision 9. Cron jobs, timers, module streams, version locks, flatpaks and SELinux port labels have one payload per item and no variant picker.

- The most prevalent payload wins, and a tie breaks by a hash of the payload. Today the tie breaks by first hostname (`merge_items`).
- **The payload is what ships**, as § 6.2's "What is compared" says for unmanaged entries: the row without its `disposition`, any `locked`, its `aggregate` and any variant selection. Read at `9c0701af`, `merge_items` compares these kinds as whole rows with only the prevalence cleared and the include set (`normalized_row`), so once § 3.2's disposition carries `edited` and a reason, two hosts with one payload would count as two.
- § 6.2's per-host rule and its `minority_winner` and `tied_winner` advisories apply.
- The row shows "k of n hosts have this payload" (the advisory `payload_differs`).
- **Repo files become a variant kind**, with the picker configs have.
- **The active tuned profile, the default target and SELinux file-context rules** are payloads too (decision 9), and a host that has none is absent (§ 6.1). Read at `a8258952`, the merge excludes each of them when hosts disagree (the tuned gate in `merge_kernelboot_sections`, `merge_default_target`, `merge_fcontext_rules`).
- **The default target and the active tuned profile offer a value choice in a fleet** (decision 40). The most prevalent value is the default, with `payload_differs` and the other advisories above. The operator can choose another value that the hosts have, through the row's include switch and the fleet's existing variant chooser (§ 9.3): the switch decides whether the image sets the value, and the radio group decides which value. "None", the target image's own default, is always available: it is the switch turned off. Choosing a value while the switch is off leaves it off, as § 6.2's "one disposition per path" says for variants; the row has one disposition, and a selection preserves `include` and the reason and sets `edited: true`, as for any variant selection. A stock tuned profile keeps its default exclusion and its reason (§ 6.13); its value is still selected, so including it ships that profile. A value no host has cannot be entered (§ 13). These rows have no content, so they have no diff, no edit and no discard (§ 9.2). On a single host nothing changes: one value, a switch, no radio group.
- **A SELinux file-context rule that hosts set differently is excluded by default** (decision 41), as today's merge does, with the reason `value_differs_across_hosts` (§ 6.13), whether or not every host has the rule: differing values are tested before presence (§ 4.6 step 5), so a host that lacks the rule never puts the row at `plain`, and the row shows its n/N. It is not given the most prevalent value: a context is security policy, and a host that tightened a rule is not outvoted without the operator acting. The row still shows each value and its hosts. An override includes the most prevalent value, and it is at `warn`: turning the switch on needs the acknowledgement, which names which hosts had which value (decision 43, § 9.1). Only a `Label`, `Unlabel` or `Equivalence` rule has this switch. An `Unparsed` line has no disposition (`FcontextRule::Unparsed`, `crates/core/src/types/selinux.rs`) and the renderer never includes it, printing it inside a FIXME (`crates/pipeline/src/render/selinux.rs`), so it stays informational and read-only on a single host and in a fleet (§ 9.2). There is no chooser for these rows in this release.
- NetworkManager, firewall and kernel-module rows are informational. For them this is display only.

### 6.9 Machine state

Withheld members are unchanged: the scan holds no content for them, on a single host or in a fleet.

A carriable member is kept in a fleet with its content, its variants and their hosts (Mark Russell, 2026-11-29; decision 26). Today the merge drops the content and writes a withheld row (`merge_config_sections`, read at `7f7c0ebf`).

| Carriable member in the fleet | Disposition |
|---|---|
| Same content on every host that has it | `Decided { include: false, machine_state }`. A configuration member is overridable at its own level, as on a single host. A member that names the machine is at `warn`, whatever its single-host level (decision 37). |
| Content differs, and the member names the machine | `Locked { machine_identity }` on every variant row at the path. Each host's value is shown read-only. |
| Content differs, and the member is configuration | `Decided { include: false, machine_state_varies }` with variants as § 6.2, at `warn`. An override includes the row with the selected variant, with the acknowledgement (§ 9.1). |

- **These rows are decided by this table alone** (§ 4.6 steps 3 and 4). Presence never hides an override (decision 30): a row not on every host is still offered. Host agreement does not include a machine-state row, even where every host's refined tarball included its own copy and the content matches (decision 44); the edited count is shown on the row. The per-host content rule does not replace `machine_state_varies`; it shows as the `minority_winner` and `tied_winner` advisories.
- **An identity file in a fleet always needs the acknowledgement** (decision 37). Read at `b2f31312`, `CarriableMember::override_level` puts `hostname` and `nvme_host_id` at `plain`, so at its single-host level one click would ship one host's NVMe NQN to hosts that never held the file. In a fleet every member that names the machine is at `warn` instead, on a row that holds the same content on every host that has it, whether or not every host has it. The acknowledgement names the hosts known to share the value, describes separately the hosts whose copy could not be read, and names the hosts that never held the file (§ 9.1). It is not a lock: a fleet of deliberate clones that share a name is a real case. Single-host levels are unchanged.
- **Which members name the machine** is a new property of `CarriableMember`. The existing reason (`MachineStateReason`) does not give it: at `7f7c0ebf` it classes syspurpose as host identity. The assignment (decision 49): `hostname`, `iscsi_initiator_name`, `salt_minion_id`, `nvme_host_id` and `ipa_default_conf` name the machine; `syspurpose`, `authselect_switchable` and `grub_tuned` are configuration. `ipa_default_conf` names the machine because `ipa-client-install` always writes the client's own FQDN as `host` in its `[global]` section, so in a fleet it follows the first two rows of the table: same content on several hosts is at `warn` with `hosts` and `absent_hosts` (decision 37), and differing content is `Locked { machine_identity }`.
- **Which class paths this section merges.** Read at `b2f31312`, `ClassPaths` is built from rows: any path that is a withheld row or a machine-state entry on any host, and the generic merge drops every observation at such a path from every host, while the class merge writes one withheld row (`ClassPaths::from_hosts`, `class_representative`, `crates/core/src/aggregate/merge.rs`). One carve-out is made: a carriable rule path whose every observation is that member's own entry, or a withheld row of that same member after a failed read, is merged by this section, and the failed read counts as an unread copy (§ 6.1). Every other class path stays one withheld row with no content and no variant, as today: an alias, an inode twin, a path withheld under another member on any host, and an alias that is ordinary on one host and withheld on another. Presence and the winner never run on those.
- **What the snapshot may hold** is restated in § 7.1, for single hosts and fleets.
- **Holding every host's identifiers in one fleet snapshot is acceptable**, which answers the question decision 26 put, on these conditions, which the spec keeps: the credential read gates and `machine_state::validate` stay as they are; every retained variant is the host's redacted content; each host's value is shown in refine only, and reports, notices, warnings and Containerfile comments name the path, the member and the hosts, never the content; and the fleet tarball is described in the docs as private fleet inventory (§ 11).
- The provisioning steps the class lists are unchanged, and are still counted per step.

### 6.10 Ownership

The merge fills the ownership fields the carried-file ownership spec lists in its § 6. Today `merge_ownership_sections` merges `acl` and `capabilities` and leaves `paths`, `users`, `groups` and `tmpfiles_accounts` empty, so a fleet export has no recorded ownership and every carried path takes the unknown-owner fallback (*inferred* from the code, read at `a2a5cba5` by a code analysis).

| Field | Rule |
|---|---|
| `ownership.paths` | Resolved per variant, across the hosts that hold that variant, and stored with it (decision 59). Owner and group: the most prevalent pair; a tie takes the first pair in byte order of owner, then group (*author's call*). Mode: the bitwise AND of those hosts' image modes, each host's clamp applied first (Mark Russell, 2026-11-25). The variant key stays content only. A path with one variant has one record, settled across every host that holds it. |
| Which record ships | The selected variant's. The default selection is the winning variant, so by default the image carries what the winning variant's hosts recorded. When the operator selects another variant, refine's export, and the Containerfile and tarball it writes, read that variant's owner, group and mode. A variant created by `EditVariant` takes the ownership and mode of the variant it was edited from (decision 59). |
| Disagreement | When the hosts holding a variant disagree on owner or group, the row has the advisory `ownership_differs`. When a host outside the winning pair had a narrower mode, it has `narrower_mode_elsewhere`. Both are computed on the selected variant's hosts. The audit report lists both (Mark Russell, 2026-11-25). The row may also carry an advisory when the selected variant's owner, group or mode differs from what the default winner would have carried; the implementer decides whether it earns its place (decision 59). |
| `Unknown` on some hosts | The hosts that recorded ownership decide; unknown on every host takes the fallback (decision 15). Advisory `ownership_unknown_on_hosts`. |
| `ownership.users`, `ownership.groups` | One entry per account name. Its id is the most prevalent, a tie takes the lowest, and the other ids are recorded with their hosts (decision 18), subject to the collision rule below. Advisory `account_id_varies`. |
| An account's `source` | Directory on any host means directory (decision 16). Advisory `account_source_differs`. The directory result governs every path that can create an account, below. |
| An account's `declared_by` | The most prevalent declaration among the hosts that hold the pinned id; a tie takes the first by declaring file name, then by declared id, and "no declaration" counts as a value that loses every tie (decision 51). |
| `ownership.tmpfiles_accounts` | Follows the selected variant of its fragment, as ownership and mode do: each variant keeps the account lines its hosts recorded, and the selected fragment's lines ship (decision 59). |
| `ownership.acl`, `ownership.capabilities` | Unchanged: the union of `paths`, `gaps` concatenated with each gap's host. |
| `storage.var_directories[].ownership` | The same rule as `ownership.paths`, across the hosts that have the directory (a directory has no variants). Today the first host in hostname order wins. |
| `users_groups.local_user_delivery` | One value per aggregate, `provisioning` unless edited. Unchanged. |

**Id collisions** (decision 38, which refines decision 18). Pinning each name on its own can give two accounts one id: host A has `postgres` 996 and `redis` 995, host B has `postgres` 995 and `redis` 996, both names tie, and both pin to 995. Read at `b2f31312`, a created account is made with `useradd -u` and `groupadd -g` and no `-o` (`crates/pipeline/src/render/containerfile.rs`), so the second one fails the build. The rule, per namespace:

1. Accounts are pinned in order: the one whose winning id is held by the most hosts first, ties in byte order of name.
2. An id already pinned to another name is not a candidate; the account takes its next most prevalent id, ties to the lowest.
3. Id 0 is never a candidate for any name but `root`.
4. An account with no candidate left is listed with its ids and hosts and is not pinned: a created account is created without a fixed id, and files a directory account owns take the unknown-owner fallback.

**How creation honors the ids** (decision 58, Mark Russell, 2026-12-01). A fleet's pinned ids are protected against automatic allocation for image delivery only.

- Under image delivery, the Containerfile creates every account the build creates, system accounts and local users and their groups, in one phase before the packages section. Within each namespace the order is: groups with a fixed gid, the other groups, users with a fixed uid, the unpinned users. A group is created before any user that needs it. An unpinned account is created without a fixed-id argument. A pinned id is therefore held before any package scriptlet or other account creation can allocate it.
- Under provisioning delivery (kickstart, blueprint), the fixed ids are written, but inspectah promises no creation order: the installer decides it (osbuild, for example, creates blueprint users in name order). An account the installer creates at a fixed id can collide with one the installer allocates, and the account notice (§ 10) says so.

**Directory accounts on every path that creates an account** (decision 16). Read at `b2f31312`: the users merge keeps the union of local users by name (`merge_usersgroups_sections`, `merge.rs`); the ownership resolver asks whether a name is local before it reads the account's `source` (`resolve_name`, `crates/pipeline/src/render/ownership.rs`); and provisioning and the users block walk the local users list (`ProvisioningDelivery::from_snapshot`, `crates/pipeline/src/render/users.rs`). So a name a fleet resolves as a directory account could still be created. After this spec:

- The fleet's users list leaves out every user and group name that the merged ownership resolves as a directory account (§ 6.12's exception).
- The resolver reads a recorded `Directory` source before it asks whether the name is local, so a directory account is never resolved as local on any path.
- Provisioning and image delivery (`local_user_delivery` either way) create no account whose name the ownership records as a directory account, and each refuses one with a notice row if it meets one.
- § 12.1 tests a name local on one host and a directory account on another, under both delivery modes, and asserts no `useradd`, `groupadd`, kickstart or blueprint line names it.

### 6.11 Host provenance

Decision 20. The merge keeps each host's metadata as its own record under the aggregate's metadata: the host's name, how the name was obtained (detected, or set by the override), and the rest of that host's `meta` map as the scan wrote it. The union of every host's `meta` into one map is removed (`merge_snapshots`). A fleet where one host's name came from the override says so for that host.

### 6.12 Users and groups

Unchanged, with one exception. A fleet keeps today's per-user include and the union of users by name until a users respec decides them (§ 13). The exception: a name the merged ownership resolves as a directory account is left out of the union, so decision 16 holds on every path that creates an account (§ 6.10).

### 6.13 Fleet reasons and advisories

These add to § 4.5's tables. Each is a wire name with a catalog sentence.

| `DefaultReason` | Rule | Level |
|---|---|---|
| `not_on_every_host` | § 6.1, set in § 4.6 step 5 after `value_differs_across_hosts`; a repo-less package takes `unknown_provenance` in its place (step 7) | `plain` |
| `per_host_content` | § 6.2 | `plain` |
| `not_included_on_every_host` | § 4.4, when no other reason names why | `plain` |
| `installed_with { parents }` | § 6.3 | `plain` |
| `unit_not_in_image { package }` | § 4.6 step 8, § 6.4; `package` is omitted when no owner is established (an ownerless local, shadowed or unrecorded unit whose file is not carried) | `plain` |
| `stock_tuned_profile` | A stock tuned profile in a fleet, kept from today's merge (`is_stock_tuned_profile`), set in § 4.6 step 7. A single host keeps including its active profile, as today (*author's call*: unchanged behavior). | `plain` |
| `machine_state { member }` | § 6.9, same content on every host | By member, as on a single host, except that a member that names the machine is at `warn` (decision 37) |
| `value_differs_across_hosts` | § 6.8, a SELinux file-context rule that hosts set differently, whether or not every host has it, set first in § 4.6 step 5, before `not_on_every_host` (decision 53) | `warn` (decision 43) |
| `entry_kinds_differ` | § 6.2, an unmanaged path where some entries are offered and others not, set in § 4.6 step 5 (decisions 48 and 52) | `plain` |
| `machine_state_varies { member }` | § 6.9, a configuration member whose content differs | `warn` |

| `LockReason` | Rule |
|---|---|
| `machine_identity { member }` | § 6.9 |

| Carry advisory | Rule |
|---|---|
| `full_shadow` and the unit advisories of § 3.4 | § 3.6, § 3.4 |
| `tied_winner`, `minority_winner` | § 6.2 |
| `payload_differs` | § 6.8 |
| `content_not_read` | § 6.1 |
| `ownership_differs`, `narrower_mode_elsewhere`, `ownership_unknown_on_hosts` | § 6.10 |
| `account_id_varies`, `account_source_differs`, `account_not_pinned` | § 6.10 |

Every carry advisory is computed from facts on the merged row (§ 3.4), so the merge stores the facts: per-variant hosts, the included-on, edited-on and no-decision counts, the hosts per exclusion reason, per-account ids with hosts, and the ownership tallies.

## 7. Snapshot and schema changes

The schema version goes up once per landing that changes a type: **35** with the vocabulary and the single-host defaults, **36** with the fleet facts (§ 17). Schema 34 is the unmanaged-hash fix (decision 32), already on `main`: it set `SCHEMA_VERSION` and `MIN_SCHEMA` to 34, so a schema-33 snapshot is refused (`crates/core/src/snapshot.rs`, read at `ce58af0a`). There is no compatibility with earlier snapshots; the operator re-scans.

| Change | Landing |
|---|---|
| Every row's `disposition` takes § 3.2's wire format, `edited` included | 1 |
| `locked` and `attention_reason` removed from every row type | 1 |
| `UnitStateChange` gains the facts `adds_links` and `reads_unknown` (§ 3.4) | 1 |
| `SystemdDropIn.shadow_rationale` removed | 1 |
| `kernel_boot.grub_defaults` removed | 1 |
| Redaction placeholders are numbered within each stored text (§ 6.2) | 2 |
| A fleet's default target and active tuned profile keep one entry per value with its hosts, in rank order (`units.default_target.values`, `kernel_boot.tuned_values`, each `[{"value": ..., "hosts": [...]}]`, absent on a single host). A default target's stored `value` is the complete host-sourced `TargetUnit`, the target's name with its `UnitFragment`, because the planner reads the fragment for its file-staging and package-presence checks (`plan_default_target`, `crates/pipeline/src/render/unit_plan.rs`); a tuned profile's stored `value` is the profile's name, a plain string. The selected value stays in `default_target.target` and `kernel_boot.tuned_active`, which is what the render reads (§ 6.8; decision 53 for the field names) | 2 |
| Aggregate prevalence gains the included-on, edited-on and no-decision counts, and the hosts per exclusion reason | 2 |
| Each package gains the number of hosts on which it is explicit | 2 |
| Repo files gain variants | 2 |
| Per-account ids with their hosts; ownership tallies | 2 |
| A fleet path with more than one variant keeps each variant's own record and tally in `ownership.fleet.variants`, keyed by path and then by the variant's content key; `ownership.paths` holds the selected variant's (§ 6.10, decision 59). A path with one variant has no entry there | 2 |
| Per-host metadata records replace the merged `meta` map | 2 |
| Carriable machine-state rows keep content and variants in a fleet | 2 |
| An unmanaged path's observations are kept as one entry per distinct value of the fields that decide what ships, with their hosts, whether or not the path has an offered entry (§ 6.2) | 2 |
| A fleet's keyed unmanaged entry records whether an input tarball held its bytes; the aggregate tarball holds those bytes in a store under `aggregate/unmanaged/`, outside the snapshot (§ 6.2) | 2 |
| `kernel_boot.argument_tallies` added, each value a list of occurrences that are `null` for a bare flag or a string; a fleet's `kernel_boot.cmdline` holds the carried operator arguments | 2 |
| `network.hosts_additions` removed from the merged snapshot | 2 |

The aggregate DTO's deprecated fields go with § 9.2: `AggregateItem.include`, `locked` and `attention_reason`, and the scalar `triage.prevalence`. `AggregateItem.prevalence` stays and is the one home for host counts (§ 9.2).

### 7.1 What the snapshot may hold

`machine_state::validate` runs at every load, at the snapshot writer and at refine resume (read at `a8258952`, `crates/core/src/machine_state.rs`). The table lists every rule and exception it has today and what each becomes. A rule marked restated checks the same thing on the new types and refuses exactly what it refused before: none is widened or narrowed. Paths are compared after `normal_path`, as today. A "file row" is any object holding a string `path` beside a string `content` or `raw_content`, in any section, as today. A "class row" is a `config.files` row that rule 10's function recognizes.

| # | Today | After | Change |
|---|---|---|---|
| 1 | A `config.files` row at a withheld rule's path is refused | The same | Unchanged |
| 2 | A `config.files` row at a carriable rule's path must be a `MachineState` row naming that path's member | It must be `Decided` with `machine_state` or `machine_state_varies`, or `Locked` with `machine_identity`, naming that path's member. Any other disposition there is refused, a `Locked` row with another lock reason included | Restated |
| 3 | A `MachineState` row at a path no carriable rule names is refused | A row with one of rule 2's reasons or its lock, at a path no carriable rule names, is refused | Restated |
| 4 | No path is both a `config.files` row and a `config.withheld` row, and no path is in `config.withheld` twice | The same | Unchanged |
| 5 | A path in `unmanaged_files.withheld` is in no `items` entry and is listed once | The same | Unchanged |
| 6 | No string anywhere is a keytab or a whole-file private key (`credential_content`) | The same | Unchanged |
| 7 | No file row is at a withheld path: a withheld rule's path, or a path in `config.withheld` or `unmanaged_files.withheld` | The same | Unchanged |
| 8 | A path that holds a class row has exactly one file row, and it is that class row | On a single host, the same. In a fleet, every file row at the path is a class row, one per variant | Restated for fleet variants |
| 9 | Rules 6, 7 and 8 skip the `subscription` section, which `--preserve subscription --ack-sensitive` fills with certificates and keys on purpose (`UNCHECKED_SECTION`) | The same | Unchanged |
| 10 | The walker recognizes a class row by the string `disposition.kind == "machine_state"`, and rule 2 matches `FindingKind::MachineState` | One core function answers whether a serialized disposition is one of rule 2's, for rules 2, 3 and 8. § 12.1 tests it against the serializer's own output for each of them, so a rename fails a test instead of passing every snapshot | Restated |
| 11 | None | In a fleet, every row at a carriable path has the same disposition kind, the same reason or lock, and the same member | New |
| 12 | None | In a fleet, at most one row at a carriable path is included, and it is the selected variant | New |
| 13 | None | In a fleet, when one row at a carriable path is `Locked`, all are. Rule 11 implies it; it is checked on its own so the refusal names it | New |

**Every lock against these rules.** A lock reason can sit on four kinds of row, and two of them hold content:

| Lock | Rows that carry it | Content | Rules that reach it |
|---|---|---|---|
| `machine_identity` | `config.files` rows at a carriable path, one per variant | Yes | 2, 6, 7, 8, 11, 12 and 13 |
| `inspectah_own_repo` | inspectah's own COPR `.repo` file, as a `config.files` row and as an `rpm.repo_files` row | Yes | 6 and 7. Every carriable rule names one exact path and none is under `/etc/yum.repos.d/` (`every_carriable_rule_names_one_path`), so rules 2, 3, 8 and 11 to 13 never reach it, and its two file rows at one path are allowed |
| `incompatible_service` | A unit state row | No | None: it is not a file row |
| `installer_platform` | A package row | No | None |

**A failed read at a carriable path.** In a fleet, a host whose read failed at a path § 6.9's carve-out merges is counted on the row as an unread copy and keeps no row of its own; a path where every host's read failed stays one withheld row, as today. So rules 2 and 4 hold.

An operator edit keeps the reason (§ 3.2 rule 10), so an included machine-state row keeps its member and passes rule 2. The lock check of § 9.1 is separate: it compares dispositions with the lock rules and writes nothing.

## 8. The export

There is no separate export type (decision 24). A refined aggregate is the export tarball: the snapshot, with the operator's edits applied, beside the rendered output.

What that snapshot gives a reader today, stated as fact and with no promise attached:

- Each row is identified by its kind and a natural key: a path, a unit name, or `name.arch` for a package.
- Each content variant carries its key (§ 6.2) and the hosts that hold it.
- Each decided row says whether an operator edited it (§ 3.2).
- Each host has its own metadata record (§ 6.11).
- Entries under `/usr` from the unmanaged-file walk survive the merge. § 12.1 adds a test for this; whether it holds today was not checked.

## 9. Refine and web

### 9.1 Refine

- **Load.** `load_for_refine` and `RefineSession::new` run no default pass on a single-host snapshot (§ 5.1). On a fleet snapshot they keep refine's passes until landing 2 removes them (decision 31). A session opened on a snapshot shows what the snapshot says.
- **The lock check.** `inspectah_pipeline::defaults::check_locks` evaluates every lock rule keyed on a name or a path, and the path-wide lock of a fleet's variants, against the snapshot's dispositions. It refuses, and never repairs, a snapshot that contradicts them: a row a rule locks that is not `Locked` (a state row that enables an incompatible unit, inspectah's own repo file, a platform package an anaconda host classed), a `Locked` row no rule locks, a fleet path where one row is `Locked` and another is not, and a machine-identity path whose variants differ and are not `Locked`. It runs in `load_for_refine`, at resume after the autosaved ops are replayed, and before an export is written. It writes nothing, so refine still decides no default (§ 4.2). Read at `b2f31312`, the normalizers re-lock these rows on every load instead (`normalize_incompatible_services`, `normalize_inspectah_repo_files`); after this spec a crafted or hand-edited snapshot is refused. This is not a privilege boundary: whoever writes a snapshot already controls every included row's content.
- **Every op on a `Locked` row is refused with 422:** `SetInclude` either way, `SelectVariant`, `EditVariant` and `DiscardVariant`. Read at `b2f31312`, `apply` treats `SetInclude { include: true }` on a locked row as a silent no-op (`crates/refine/src/session.rs`, where the test `set_include_on_locked_item_is_rejected` asserts `Ok`), and the variant ops check no lock (`validate_target`, `variant_ops::validate_select`); both change. Batch toggles, group switches and repo cascades skip a `Locked` row rather than fail the whole op. Replaying an autosaved timeline stops at the first op that is now refused and names it.
- An edit to a withheld row is refused with 422, as today.
- **The `warn` acknowledgement** (decision 33). `SetInclude`, `SelectVariant`, `EditVariant` and `DiscardVariant` gain `acknowledged: bool`, default `false`:

  ```json
  {"op": "SetInclude", "target": {"item_id": {"kind": "Package", "key": {"name": "mytool", "arch": "x86_64"}}, "include": true, "acknowledged": true}}
  ```

  **The rule.** The server refuses with 422 and `{"error": "warn_unacknowledged", "item_id": ...}` an op after which a `warn` row is included and whose include, selected variant or that variant's content the op changed, unless the op carries `acknowledged: true`. The `warn` rows are those whose reason is at `warn` (§ 4.5, § 6.13): `unknown_provenance`, `machine_state` at a `warn` member or, in a fleet, at any member that names the machine (decision 37), `machine_state_varies`, and `value_differs_across_hosts` (decision 43). Edit and discard carry the field rather than require the row to be excluded first, so a `machine_state_varies` row is edited the way it is selected, behind the same confirmation (decision 47). Read at `b2f31312`, `SetInclude` carries only `item_id` and `include` (`crates/refine/src/types.rs`), and the machine-state dialog sends an ordinary `SetInclude` once it closes (`MainContent.tsx`), so the server cannot tell a confirmed include from a direct one.

  Every request that changes a session, read at `a8258952` (`RefinementOp`, `crates/refine/src/types.rs`; `variant_ops.rs`; the routes in `crates/web/src/lib.rs`):

  | Request | Can it change what an included `warn` row ships | Acknowledgement | Without it |
  |---|---|---|---|
  | `SetInclude { include: true }`, on `ItemId::FcontextRule` too (decision 43) | Yes: the row starts shipping | Carried | 422 |
  | `SetInclude { include: false }` | No: the row stops shipping | Not needed | Applies |
  | `SetInclude` on `ItemId::Repo`, the repo cascade | Yes, through the packages it includes | Never: a cascade does not acknowledge | When it includes, each `warn` row is left unchanged and listed in the response. When it excludes, it applies to `warn` rows like any other, with no acknowledgement |
  | `SetInclude` on `ItemId::Group`, a group switch | Yes, through its members | Never | As the repo cascade |
  | A batch toggle with `include: false` (`/api/batch-toggle/{group_slug}`, "Exclude all") | No: rows stop shipping | Not needed | Applies: every decided row in the group that is not `Locked` is excluded, an included `warn` row too |
  | A batch toggle with `include: true` | Not accepted (decision 46) | None | Refused with 400, as a request the endpoint does not support, and nothing changes |
  | A `Batch` entry posted to `/api/op` (`TimelineEntry::Batch`), whatever its ops; read at `923f7ea9` | Not accepted: only the server builds a batch, for "Exclude all" (*author's call*) | None | Refused with 400, as a request the endpoint does not support, before any op is checked; nothing changes |
  | `SelectVariant` | Yes, on an included row | Carried | 422 |
  | `SelectVariant` on `DefaultTarget` or `TunedSelection` (§ 9.2) | No: neither row is at `warn` | None | Applies |
  | `EditVariant` | Yes, on an included row: it selects the edited content (`apply_edit`) | Carried | 422 |
  | `DiscardVariant` | Yes, on an included row whose selected variant it discards: the selection falls back to another (`apply_discard`) | Carried | 422 |
  | `SetPackagePin`, `SetBulkPackagePin` | No: they pin a language package's version, and no language environment row is at `warn` | None | Applies |
  | `SetLocalUserDelivery`, `UserPassword` | No: an account row has no `warn` reason | None | Applies |
  | `UngroupGroup`, a view directive | No: it changes no disposition and no content | None | Applies |
  | Marking a section viewed (`/api/viewed`) | No: it records review progress only | None | Applies |
  | An RPM upload and its removal (`/api/upload-rpm`) | No: it changes a package's install route, not its include or its content (§ 5.2). An included `unknown_provenance` package was acknowledged when it was included | None | Applies |
  | Undo | Only back to a state the timeline already reached, each of whose ops carried what this rule asked | Not asked again | Applies |
  | Redo | As the op it makes active again | The recorded one, not asked again | Applies |
  | Reset | Only back to the opened snapshot's dispositions | Not asked | Applies |
  | Replay of an autosaved timeline at resume | As each op it replays | The recorded one | Replay stops at the first op now refused and names it |
  | The projection's cascades (§ 4.2) | No: they only exclude | None | Not a request |

  The UI sets `acknowledged` only from its confirmation dialog. On a fleet row of a member that names the machine, the dialog names as sharing the value only the hosts in the row's `hosts` that are not in its `unread_hosts`, describes the unread copies separately as hosts whose copy could not be read, and names the hosts that never held the file from `absent_hosts` (§ 9.2). A host whose read failed is present (§ 6.1) and is never described as sharing the value. On a fleet file-context rule, the dialog names each value with the hosts that hold it (decision 43).
- **Cascades never acknowledge, and there is no bulk include except a repo cascade, a group switch and the single-host per-directory switch** (decisions 33, 46 and 50). A group switch or repo cascade that would include a `warn` row leaves it unchanged, and the response lists the rows it left unchanged so the UI can say so. Read at `77731f17`: the single-host sidebar has a menu on each group, and on each triage section of a multi-section group, offering "Include all" and "Exclude all" (on the unit sections, "all except the default target" when the snapshot sets one), with a confirmation on "Exclude all" for Packages (`Sidebar.tsx`); each item posts `{include}` to `/api/batch-toggle/{group_slug}` (`batchToggleGroup`, `api/client.ts`; `handleBatchToggle`, `App.tsx`); the handler adds a `SetInclude` for every row of the group that is neither advisory nor locked (`batch_toggle_group`, `crates/web/src/handlers.rs`); and `apply_batch` drops only includes of locked rows and records the rest as one `TimelineEntry::Batch`, one undo step (`crates/refine/src/session.rs`, `crates/refine/src/types.rs`). So "Include all" on Configuration includes machine-state rows with no prompt today. Read at `923f7ea9`, there are three more ways to act in bulk:
  - **A keyboard shortcut.** In the single-host sidebar, with focus on an element inside an actionable group wrapper (`[data-group-slug][data-group-actionable]`), Ctrl or Cmd with Shift and A runs "Include all", and with Shift and X runs "Exclude all" (`handleSidebarKeyDown`, `Sidebar.tsx`).
  - **A batch posted to `/api/op`.** The handler deserializes a `TimelineEntry` and sends a `Batch { ops }` entry straight to `apply_batch` (`apply_op`, `crates/web/src/handlers.rs`), so a client can submit any ops as one batch, includes of `warn` rows among them. `apply_batch` drops only `SetInclude { include: true }` on a locked row and records the rest; it runs none of `apply`'s checks, neither `validate_target` nor the group and repo checks (`crates/refine/src/session.rs`). The UI never sends one: its `TimelineEntry` type has only `Op` and `View` (`api/types.ts`), and the one batch a session records is the one `batch_toggle_group` builds.
  - **The unmanaged-file list's own controls**, which do not use the batch endpoint and send one `SetInclude` per file (`UnmanagedFileList.tsx`): "Reset to All" sends `include: true` for every excluded unmanaged file (`handleUnmanagedResetAll`, `App.tsx`); the per-directory switch sends `include` for every file in its directory, in either direction (`handleToggleUnmanagedGroup`); and "Include None" sends `include: false` for every included file. All three belong to the single-host shell; the aggregate view renders none of them.

  The aggregate view has no bulk menu and sends no batch request, though the route serves a fleet session too. After:
  - The single-host sidebar menu offers "Exclude all" only, and the confirmation on "Exclude all" for Packages stays. The Ctrl or Cmd, Shift and A shortcut is removed with "Include all"; the Shift and X shortcut stays.
  - The fleet view has no bulk menu today and gains none.
  - The batch-toggle handler refuses `include: true` with 400 before it builds any op, on a single-host and a fleet session alike.
  - "Exclude all" excludes every decided row in the group that is not `Locked`, a `warn` row included, with no acknowledgement, as one timeline step.
  - **`/api/op` refuses a `Batch` entry** with 400, as a request the endpoint does not support, before any op is checked (*author's call*: the UI sends none, so refusing the form costs no feature, and it is smaller than validating client batches). A batch is something only the server builds, for "Exclude all", and it holds only `SetInclude { include: false }`, with no op for a `Locked` row. Any batch the server applies, live or during replay, puts each op through the same target, lock and acknowledgement checks as a single op before anything is recorded; a batch holding any other op, or an op those checks refuse, is refused whole. A refusal changes neither the snapshot nor the timeline, and replay stops at such a batch and names it, as for any op.
  - **"Reset to All" is removed** from the unmanaged-file list (decision 50). "Include None" stays: it only excludes.
  - **The per-directory switch stays**, in both directions, in the single-host view only (decision 50). Its requests are ordinary `SetInclude`s with no acknowledgement, so, as for any single op, the server refuses an include of a `warn` row, applies an exclusion of one, and refuses either on a `Locked` row. The fleet view gains no directory switch.
  - A repo cascade (`SetInclude` on `ItemId::Repo`) and a group switch (`SetInclude` on `ItemId::Group`) are not bulk actions in decision 46's sense: each follows from one decision, and both stay, in both directions, under decision 33's rule above. With the single-host per-directory switch they are the three exceptions to "no bulk include", and the only controls that include more than one row.
- **Turning a repo back on restores its packages** (decision 56). Read at `38af147b`, `SetInclude` on `ItemId::Repo` sets every package it reaches to the op's include (`cascade_repo_packages` through `edit_include`, `crates/refine/src/session.rs`), so turning a repo off and on again includes every member, the dependencies the scan left excluded among them, and only Undo returns to the earlier selection. After:
  - **What is remembered.** An exclude of a repo remembers each package its cascade reaches (attributed to the repo, neither `Locked` nor `Informational`) with that package's disposition just before the op. An exclude while an earlier exclude of the same repo is still in effect keeps the earlier memory.
  - **What turning it back on restores.** The next include of that repo sets each remembered package back to its remembered disposition, reason and `edited` included, so a package the operator never touched reads as the scan left it, and an operator's choice made before the exclude comes back. The memory is then spent. A repo with no memory, off since the scan or with its exclude undone, includes every member as today. Repo files and keys follow § 6.1 of the repo ownership spec as today.
    - Changed 2026-12-29: a repo with no memory returns each package to the scan's default instead of including every member, so its include never names a dependency. This is the 2026-11-18 decision (Mark Russell) that a package never touched returns to the scan-time default. A repo with its exclude undone is on, so it is offered no include.
  - **A package changed while the repo was off** keeps its current disposition: one that is no longer the disposition the exclude left, by any op (its own `SetInclude`, a group switch, "Exclude all"), is not restored. The operator's later choice wins.
  - **A `warn` package** remembered as included is left unchanged and listed, as for every include by a repo cascade (decision 33): a restore does not acknowledge.
  - **Undo, redo, reset and resume.** The memory is not stored. `project_ops` reads it from the active timeline as it replays, so undoing the exclude forgets it, undoing the include brings the excluded state back, reset clears it, and a resumed timeline replays to the same result with no autosave change. The repo no-op rule replays the op as it does today, so it counts what a restore moves.
- **A `machine_state_varies` override** is two ops: `SelectVariant`, which ships nothing while the row is excluded, then an acknowledged `SetInclude`. Undo reverts the include first.
- Refine computes nothing about a fleet that the aggregate command did not. There is no host exclusion in refine at `7f7c0ebf`, and this spec adds none (§ 13).

### 9.2 What the API sends

Read at `b2f31312` unless marked. Every row DTO in either shell that carries `include`, `locked` or `attention_reason` today carries `disposition`, `level` and `advisories` instead. `level` is `plain`, `warn` or `locked`, computed by core from the disposition and from whether the snapshot is a fleet's (§ 3.2 rule 2), so the UI never derives it. Reasons and advisories are wire keys with their typed fields, and the UI takes display text from the catalog (§ 3.5).

**Single-host row families** (`crates/web/src/web_types.rs`, `crates/web/ui/src/api/types.ts`):

| DTO | Today | After |
|---|---|---|
| Package rows (`RefinedPackage`, whose `entry` is the core row with `disposition` and `locked`) and the UI's `PackageListPackage` | `PackageListPackage` holds `include` only (`PackageList.tsx`), and both shells convert to it | `disposition`, `level`, `advisories` on both, so an `unknown_provenance` package shows its reason and asks for the acknowledgement |
| Config rows (`ConfigFileDto`, which wraps `RefinedConfig`) | `disposition`, `locked`, `attention_reason` | `disposition`, `level`, `advisories` |
| Unit state rows (`ServiceDecisionDto`) | `include`, `locked`, `attention_reason` | `disposition`, `level`, `advisories` (§ 3.4) |
| Drop-in rows (`DropInDecisionDto`) | `include`, `locked`, `attention_reason`, `shadow_rationale` | `disposition`, `level`, `advisories` (`full_shadow`) |
| Quadlet, flatpak and tuned rows (`QuadletDecisionDto`, `FlatpakDecisionDto`, `TunedDecisionDto`) and the default target (`DefaultTargetView`) | `include` and `locked` | `disposition`, `level`, `advisories` |
| Language environment and unmanaged file rows (`LanguagePackageEnvDto`, `UnmanagedFileItemDto`) | `include` | `disposition`, `level`, `advisories` |
| Generated timer rows (`GeneratedTimerDto`), whose control sends `ItemId::GeneratedTimer` (`MainContent.tsx`) | `include`, `locked`, and `cron_job_excluded`, the excluded cron job that excludes the row; an include is refused while it is set (`validate_generated_timer`, `crates/refine/src/session.rs`) | `disposition`, `level`, `advisories`, with `cron_job_excluded` kept and read from the row's `cron_job_excluded` reason (§ 4.5). The refusal is kept. Read at `a8258952` |
| Account rows (`UserGroupDecision`, the core row the view sends as it is) | `disposition` | `disposition`, `level`, `advisories` |
| `ContextDecision` | `include` and `locked` | The `disposition` and `level` of the row it governs |
| `ContextItem` | The server sends `advisory`; the TypeScript type omits it | The TypeScript type gains it, and the shared control's advisory list renders it. Closes `inspectah-refine-frontend-drops-the-var-context-item-advisory`. |
| `RepoGroupInfo.effective_member_count` | "Actionable and not locked" | "Decided", the same set, read from the new type |
| `GroupInfo.effective_member_count` and `locked_count`, `GroupMemberInfo.locked` | Read from the rows' `locked` | Read from the `Locked` disposition, the same set |
| `SectionStats` | `included`, `excluded`, `advisory` | `included`, `excluded`, `informational` |

These are every row type the single-host view sends (`ViewResponse`, `crates/web/src/web_types.rs`) that carries an include, a lock, an attention reason or a disposition, read at `a8258952`. The aggregate row and the machine-state row follow; `BatchTogglePayload.include` is a request field, accepted only as `false` (§ 9.1).

The examples below are excerpts. Each shows the fields this spec adds or changes and leaves out fields it keeps as they are, such as `source_repo`, `repo_conflict`, `shadowed_by`, `variants.count`, the package row's `triage`, the triage `zone`, and the machine-state row's `mode` and `size`. The fixtures of § 9.4 are complete.

**An aggregate row:**

```json
{
  "item_id": {"kind": "Config", "key": {"path": "/etc/sysctl.d/99-driftify.conf"}},
  "disposition": {"kind": "decided", "include": true, "edited": false},
  "level": "plain",
  "advisories": [{"key": "tied_winner", "winner_hosts_list": ["web1"], "winner_hosts": 1, "total": 2, "tied_count": 1}],
  "prevalence": {"count": 2, "total": 2, "included_on": 2, "edited_on": 0, "no_decision": 0, "reasons": []},
  "variants": {
    "selected": "3f2a...",
    "options": [
      {"hash": "3f2a...", "hosts": ["web1"], "host_count": 1, "selected": true},
      {"hash": "9b10...", "hosts": ["web2"], "host_count": 1, "selected": false}
    ]
  },
  "triage": {"bucket": "site", "reason": "..."}
}
```

A package explicit on 5 of 20 hosts:

```json
{
  "item_id": {"kind": "Package", "key": {"name": "jq", "arch": "x86_64"}},
  "disposition": {"kind": "decided", "include": false, "reason": {"kind": "installed_with", "parents": ["ansible-core.noarch"]}, "edited": false},
  "level": "plain",
  "advisories": [],
  "prevalence": {"count": 20, "total": 20, "included_on": 5, "edited_on": 0, "no_decision": 0, "explicit_on": 5,
                 "reasons": [{"reason": {"kind": "installed_with", "parents": ["ansible-core.noarch"]}, "hosts": ["h06", "h07"]}]}
}
```

`reasons` lists every host in full; the example is cut short.

- **The prevalence contract.** `AggregateItem.prevalence` is the one home for host counts: `count` (hosts where the item is present, § 6.1), `total`, `included_on`, `edited_on`, `no_decision`, `explicit_on` (packages only), and `reasons`, the hosts per exclusion reason. Read at `b2f31312`, Rust's `AggregateTriageDto.prevalence` is a bare `u32` while the TypeScript type declares it `{ count, total }`, and every n/N in the UI reads `item.prevalence` (`AggregateItemRow.tsx`, `ItemDetailPane.tsx`, the package conversion in `AggregateApp.tsx`). So `triage.prevalence` is removed, and the TypeScript `triage` type becomes `{ bucket, reason, zone? }`, which is what the server sends.
- **`triage.reason` is a triage key, not the row's exclusion reason.** The row's reason is `disposition.reason`. The single-host `AUTO_EXCLUDE_LABELS` map (`DecisionItem.tsx`) gives way to `DefaultReason` from the catalog, and `ItemDetailPane`'s test for a `"universal"` bucket, which the server never sends, is rewritten on the buckets it does send.
- `section_metadata` and `variant_payload` become tagged enums, one variant per section or kind that has one. The aggregate language-package metadata takes the single-host field names `detected_version` and `pinned`; read at `b2f31312` it sends `version`, which the TypeScript type and `ItemDetailPane` do not read.
- `AggregateSummary.informational_variant_count` is renamed `variant_count_without_picker`, so "informational" has one meaning (§ 3.3).
- The aggregate view carries `stats`, built by the core bucket function, as the single-host view does (§ 9.3).

**Each kind that has variants or payloads:**

| Kind | Row id | Option | Picker | Diff |
|---|---|---|---|---|
| Config | `Config { path }` | A content key, as today | Yes | As today |
| Drop-in, quadlet, compose, language environment | As today | A content key, as today | As today | As today |
| Unmanaged file (§ 6.2; today read at `ce58af0a`) | As today | A content key, only for an offered entry: a key, and bytes an input held; the payload's `unshipped` lists the other entries with their hosts | When at least two entries are offered | As today |
| Repo file (decision 9) | `RepoFile { path }`, new | A content key | Yes, on the file, in its repo group's detail | Yes |
| Carriable machine state, `machine_state_varies` | `Config { path }` | A content key | Yes; the include, and a choice, edit or discard while it is included, need the acknowledgement | Yes |
| Machine identity, locked | `Config { path }` | None | No: each host's value in a read-only table | No |
| Unit state (§ 6.4) | `Unit { unit }` | None: the winning state and the hosts per state, as payload | No | No |
| Cron job, timer, module stream, version lock, flatpak, SELinux port label (§ 6.8) | As today | None: payload counts and hosts | No | No |
| Active tuned profile (§ 6.8) | `TunedSelection`, which names no profile, as `DefaultTarget` names no target: the snapshot holds at most one, and the row keeps its id when another value is selected. Read at `3c196945`, it is `TunedSelection { profile }`, and `SetInclude` checks the profile against the opened snapshot's `tuned_active` and applies only while the projected one still matches (`crates/refine/src/session.rs`), so a selection would orphan the id (decision 53) | A value option, below; `payload_differs`, `tied_winner` and `minority_winner`; `prevalence` from the merged facts. Read at `9c0701af`, the aggregate handler derives `count` from the include flag instead (all hosts when included, 0 otherwise) | Yes, in a fleet whose hosts hold two or more values (§ 9.3) | No |
| Default target (§ 6.8) | `DefaultTarget`, as on a single host. Read at `9c0701af`, the aggregate view sends no row for it; it gains one | A value option, as the tuned profile | As the tuned profile | No |
| SELinux file-context rule (§ 6.8) | `FcontextRule { key }`, new (decision 43), for a `Label`, `Unlabel` or `Equivalence` rule only, keyed as the merge groups rules (`fcontext_rule_key`, `crates/core/src/aggregate/merge.rs`: a label or unlabel rule's spec and file type, an equivalence's subject). Read at `3c196945`, `ItemId` has no variant for these rules and the single-host view lists them as read-only reference rows (`crates/refine/src/projection/reference.rs`), so no op can include one. It accepts `SetInclude` only, the override of § 6.8, at `warn`, so an include carries the acknowledgement (§ 9.1). An `Unparsed` line has no `FcontextRule` id: it stays an informational, read-only row in both views, with its values and their hosts, and a `SetInclude` naming one is refused with 400, as an op on a kind that does not accept it. The single-host view keeps its read-only rows. Read at `9c0701af`, the aggregate SELinux section sends port labels only; it gains these rows | None: the values and the hosts per value, as payload, with the row's disposition and reason | No, in this release | No |
| Kernel argument (§ 6.6) | None: not a row | None | No | No |

- Read at `b2f31312`: `variant_ops::item_path` accepts neither repo files nor unit states, `aggregate_diff` accepts only `Config` (`crates/web/src/aggregate_handlers.rs`), and `ItemId::Repo` names a repo section, not a file, so the repo-file picker needs `ItemId::RepoFile` and the diff endpoint must accept it. Repo rows keep `ItemId::Repo` for the repo switch.
- **A value option** (decisions 40 and 53). Read at `3c196945`, `SelectVariant.target` is a `ContentHash`, which accepts only 64 hex characters (`ContentHash::new`, `crates/refine/src/types.rs`), and an option's `hash` is a `String` holding one (`AggregateVariantOption`, `crates/web/src/aggregate_handlers.rs`). A compose file's key is already the SHA-256 of a serialized value (`serde_json::to_string(&e.images)`, `validate_select`). So a value option's `hash` is the SHA-256 of the JSON serialization of the stored value (§ 7), the same hash § 6.8 breaks a tie by, and neither type changes. For the default target the stored value is the complete `TargetUnit`, so the hash covers its name and its fragment, and two hosts whose targets share a name and differ in their unit file are two options. For the tuned profile the stored value is a plain string, so the hash is over the profile's name. The option gains `value`, display text sent on value options only: the target's name for the default target, and the profile's name for the tuned profile. It is not the stored value. The UI shows it where a content option shows its hash prefix. `variants.selected` is the hash of the selected value, which is the one in `tuned_active` or `default_target.target` (§ 7).

  ```json
  "variants": {
    "selected": "8c1e...",
    "options": [
      {"hash": "8c1e...", "value": "multi-user.target", "hosts": ["db1", "db2"], "host_count": 2, "selected": true},
      {"hash": "47d0...", "value": "graphical.target", "hosts": ["ws1"], "host_count": 1, "selected": false}
    ]
  }
  ```

- **`SelectVariant` on a value row.** Read at `3c196945`, `variant_ops::item_path` returns a path for `Config`, `DropIn`, `Quadlet`, `Compose`, `LanguageEnv` and `UnmanagedFile` only, and `validate_select` refuses every other kind with 400 ("SelectVariant only supported for Config/DropIn/Quadlet/Compose items"). After, it also accepts `ItemId::TunedSelection` and `ItemId::DefaultTarget` on a snapshot whose row lists values: the target must be the hash of one listed value, or the op is refused with 422 as an unknown target; on a single host, which lists none, it is refused with 400 as today. `VariantProjectionState` gains one selection for each of the two rows, and materialization writes the complete selected stored value into `kernel_boot.tuned_active` or `default_target.target`: for the default target, the whole selected `TargetUnit`, fragment included, so the planner's file and package checks run on the selected target as on any other. A selection preserves `include` and the reason and sets `edited: true`, as for any variant selection (§ 6.2), and the render is unchanged. Undo, redo and replay work as for any op.
- **No diff, no edit and no discard** on a value row: there is no content. Read at `3c196945`, `EditVariant` on a kind with no path is refused with 400 ("EditVariant not supported for ...", `session.rs`) and `DiscardVariant` with 400 (`validate_discard`); both stay so for these two kinds, and the diff endpoint does not accept them.
- The aggregate Kernel & Boot section gains a read-only list: `{"name": "audit", "carried": true, "values": [{"value": ["1"], "hosts": ["a", "b"], "winner": true}, {"value": ["0"], "hosts": ["c"], "winner": false}], "advisories": [{"key": "payload_differs", ...}]}`, with a `reason` when not carried. A bare flag's occurrence is `null` in `value`, so `printk.time` reads `[null]` and `printk.time=` reads `[""]`.

**Machine-state rows.** Read at `b2f31312`, they come from `MachineStateRowDto` (`crates/web/src/web_types.rs`, built by `adapter::machine_state_rows`), not from `AggregateItem`, and its `override` is `never | warn | plain`, where `never` means withheld with no content. After:

```json
{
  "path": "/etc/iscsi/initiatorname.iscsi",
  "member": "iscsi_initiator_name",
  "names_machine": true,
  "disposition": {"kind": "locked", "reason": {"kind": "machine_identity", "member": "iscsi_initiator_name"}},
  "override": "locked",
  "content_captured": true,
  "notice": {"kind": "owed", ...},
  "values": [
    {"hosts": ["db1"], "content": "InitiatorName=iqn.1994-05.com.redhat:0a1b2c3d4e5f"},
    {"hosts": ["db2"], "content": "InitiatorName=iqn.1994-05.com.redhat:6a7b8c9d0e1f"}
  ],
  "unread_hosts": [],
  "prevalence": {"count": 2, "total": 2, "included_on": 0, "edited_on": 0, "no_decision": 0,
                 "reasons": [{"reason": {"kind": "machine_state", "member": "iscsi_initiator_name"}, "hosts": ["db1", "db2"]}]}
}
```

- **`prevalence`** is the aggregate row's prevalence contract (`count`, `total`, `included_on`, `edited_on`, `no_decision`, `reasons`), built from the same merged facts, on every fleet machine-state row that holds content. It is how § 6.9's edited count and § 9.3's n/N and included-on figures reach these rows, which are not `AggregateItem`s; a variant's own host list cannot give them. Each host's row counts by what that host's snapshot holds, as on any row, though step 4 of § 4.6 decides the fleet row alone. A withheld row has none: it has no hosts' decisions to count.
- `override` gains `locked`, kept apart from `never`, so the UI does not draw a row that holds content as a withheld one. It is the row's level (§ 3.2 rule 2): on a fleet row of a member that names the machine it is `warn`, whatever the member's single-host level (decision 37).
- **`hosts` and `absent_hosts`** are sent on every fleet machine-state row that holds content: the hosts that hold the file, and the hosts that never held it. `hosts` is presence (§ 6.1), so it includes a host whose copy could not be read, which `unread_hosts` also lists. The confirmation of § 9.1 reads all three: it names as sharing the value only the hosts in `hosts` that are not in `unread_hosts` (decision 53).
- `values` is sent only on a `Locked { machine_identity }` row, in the view (*author's call*: the values are small, and refine is the one surface § 6.9 lets show them). A `machine_state_varies` row sends `variants` in the aggregate row's form instead. `item_id` is present exactly when `override` is `plain` or `warn`.
- `names_machine` is the member's property (§ 6.9). Read at `b2f31312`, the Export dialog calls every included `warn` machine-state row a host identity (`ExportDialog.tsx`); it reads `names_machine` instead, so a differing configuration member is not described as one.

**Accounts.** Read at `b2f31312`, the aggregate view leaves out `users_groups` (`aggregate_handlers.rs`). It gains a `users_groups` section that holds, in this spec, only the accounts whose ids differ:

```json
{"namespace": "user", "name": "appsvc", "pinned_id": 1001, "other_ids": [{"id": 2001, "hosts": ["app3"]}], "directories": ["/var/lib/appsvc"], "source": "local_files"}
```

An account the collision rule left unpinned has `"pinned_id": null` (§ 6.10).

### 9.3 UI

No redesign (decision 25). The aggregate keeps its layout.

Shared between the two shells:

1. **One count function in TypeScript**, mapping one row's disposition to its bucket with an exhaustive switch, and one source for every count. Each surface, and what it counts:

   | Surface | Counts | From |
   |---|---|---|
   | Toolbar, both shells | Per section: included, excluded, informational | `stats`, built by core (§ 3.3) |
   | Export dialog | Excluded packages, excluded configs, informational rows | `stats` |
   | Sidebar badges | Per section, the toolbar's figures | `stats` |
   | In-list rollups: `UnmanagedFileList`'s group header, `MachineStateGroup`'s "left out", the repo group counts, the package list filters | The rows of that list | The TypeScript function |
   | The aggregate toolbar summary (`StatsBar.tsx`) | Hosts and rows in the fleet | The view |
   | The aggregate banner | Variant items not yet acknowledged, in the active section | Acknowledgement state. Not a disposition count. |

   This replaces the remainder (§ 1) and closes both count bugs:
   - `inspectah-aggregate-export-dialog-config-excluded-count-is-zero`: the dialog's counts look for a section named `config_files` and the server sends `configs` (`AggregateApp.tsx`, `aggregate_handlers.rs`, read at `7f7c0ebf`). The dialog reads `stats`, keyed by the registry ids below.
   - `inspectah-aggregate-banner-says-all-reviewed-on-a-section-with-none`: read at `b2f31312`, the banner takes its severity from the active section and prints the fleet-wide total in its headline (`AggregateBanner.tsx`). The count function does not touch that code, so the banner gets its own fix: the headline counts the active section's variant items and is hidden when the section has none.
   - The Export dialog's informational line no longer says the rows' files are not copied, because an informational row can be carried through another row (§ 3.2 rule 6; `ExportDialog.tsx`). It says they are listed in the audit report. Closes `inspectah-advisory-stats-bucket-counts-inventory-rows-and-the-export-dialog-says-their-files-are-not-copied`.
2. **One control for a row's disposition**: the switch, the lock with its reason, the default's reason, and the advisory list. Its inputs: the disposition, the level, the advisories, the fleet counts when there are any, the row's `ItemId`, an accessible label, the pending state from `usePendingGuard`, and a change callback that takes the include and the acknowledgement, which opens the confirmation for a `warn` row. Its consumers: `DecisionItem`, the `PackageList` rows in both shells, the unit rows (`unitOutcome.ts` and `UnitGroup`), `MachineStateGroup`, `AggregateItemRow`, and `ContextItem` for its advisory list. **The disposition alone decides whether a switch shows.** Read at `b2f31312`, `AggregateItemRow`'s `decidesHere` reads the section flag `is_decision_section`, false for scheduled tasks, network, storage, SELinux, non-RPM software and compose; that flag is removed.
3. **The aggregate sidebar is fed from the groups endpoint**, joined by section id. Read at `b2f31312`, the endpoint's ids (`SectionGroup::member_sections`, `crates/pipeline/src/section_group.rs`) and the aggregate's differ: `config` against `configs`, `scheduled_tasks` against `scheduled`, `non_rpm_software` against `nonrpm`; the registry has no `compose`; and it lists sections the aggregate does not send. The rule: the aggregate DTO adopts the registry's ids; the aggregate's compose rows are sent in `containers`, which is where the single host shows them; a registry section the aggregate does not send is hidden in the fleet sidebar, not shown empty; and keyboard shortcuts, search and banner links use the registry ids. The endpoint's static `is_triage` does not decide whether a row has a switch.

On an aggregate row:

- n/N on every toggle, how many hosts included the row, and how many of those were edits.
- Per-variant counts with their hosts. Comparing variants and switching the winner use the existing select-variant operation and diff drawer; the minimum this spec requires is counts and host lists added to them (§ 9.2), not a new view.
- A locked machine-identity row shows each host's value in a read-only table behind a disclosure, with no picker and no disabled button.
- "System accounts with differing ids" in Users and Groups, shown only when there is one (§ 10).
- **The default target and the tuned profile** (decision 40) use the row's switch and the existing variant chooser (`VariantView.tsx`), which renders a radio group of the options, each with its host count and host names, and selects through `SelectVariant`. Each option shows its value, not a hash, and offers no "Diff vs selected". While the switch is off, the group shows a line saying the image default is used and the selection applies when the row is included, and it stays operable. The radio group's accessible name names the row: "Default target value", "Tuned profile". Read at `3c196945`, it is the generic "Variant options" for every row. "Exclude all" turns the switch off and leaves the selection alone, and the row is counted like any other. On a single host there is one value, a switch and no radio group.
- **A SELinux file-context rule** in a fleet shows each value with its hosts, read-only, and its switch from its disposition, with no chooser. Turning the switch on opens the confirmation, which names the hosts that hold each value (§ 9.1).

**Bulk controls** (decisions 46 and 50, § 9.1). On a single host the sidebar menu offers "Exclude all" only and loses its include shortcut, and the unmanaged-file list loses "Reset to All" and keeps "Include None" and its per-directory switch. The fleet view has no bulk menu and no directory switch, and gains neither: a fleet unmanaged row, an `entry_kinds_differ` row included, is included one row at a time.

Left for the later UI convergence work: replacing the aggregate row with the single-host row, merging the two sidebars, and zones against triage sections.

### 9.4 Fixtures

The hand-maintained fixtures change in the same task as the DTOs they mirror (decision 25).

- **A Rust test deserializes each fixture into its DTO** with unknown fields refused, serializes it again and compares the result with the file, so a fixture that lacks a field the server always sends, or carries one it never sends, fails. Read at `b2f31312`, the aggregate DTOs derive `Serialize` only. Read at `a8258952`, two fields in these responses borrow a `&'static str`, which cannot be deserialized into: `ProvisioningNoticeDto::Owed.command` and `ProvisioningStepDto.command` (`crates/web/src/web_types.rs`), and no other field of `web_types.rs` or `aggregate_handlers.rs` does. The DTOs, and the types they hold, gain `Deserialize`, and both fields become owned strings.
- Where a fixture can be recorded from the real handler on a small snapshot, it is, as `crates/web/tests/system_tuning_fixtures_test.rs` already records the single-host system-tuning bodies.
- **The touched components' Vitest tests read these fixtures**, not hand-built objects. A hand-built object is how the language-package mismatch of § 9.2 stays hidden.
- Read at `b2f31312`, `e2e/fixtures/aggregate/aggregate-view.json` carries no `locked` on its items and a `triage` of `{ "bucket": "universal", "prevalence": {...} }`, neither of which the server sends, so it is re-recorded.
- `inspectah-vacuous-aggregate-section-tests` closes here: the three `aggregate_unmanaged_files_*` tests read `section_items()` with a length assertion.
- This does the work of `inspectah-e2e-fixtures-describe-an-api-the-server-does-not-serve` for the fixtures this spec touches. The item stays open for the rest.

## 10. Notices and reports

- **Not carried.** The fleet refine view shows the same not-carried notice as the fleet export and as a single host: packages still not carried get one warning naming them, a count and the first few (Mark Russell, 2026-11-21). The existing single-host parity test (`crates/cli/tests/not_carried_parity_test.rs`) gains a fleet case, on a fixture whose notice is known and not empty, so the case cannot pass by comparing two empty notices.
- **Advisories.** The HTML report and the audit markdown list every advisory, stored or computed, under "Advisories" with its catalog label (§ 3.5). A full shadow is shown as a carried file (§ 3.6).
- **Ownership.** The audit report lists every row with `ownership_differs` or `narrower_mode_elsewhere` (§ 6.10).
- **Accounts whose ids differ** (decision 19). For each such account: its pinned id, or that it is not pinned (§ 6.10), each other id with its hosts, and the directories recorded as that account's. It appears in the audit report, as a comment in the Containerfile beside the line that pins the id, as one warning line from the aggregate command and from the export, and in refine's Users and Groups section. Under provisioning delivery it also says that the installer decides creation order, so an account created at a fixed id can collide with one the installer allocates (§ 6.10). No unit and no shell snippet is generated. The listing says what happens on a host that keeps its own state: files under the listed directories keep that host's old id, which in the image may belong to another account or to none, so a service can fail or read another account's files, and pinning an id repairs nothing already on disk. *Inferred*, with the tmpfiles behavior it rests on in § 12.5.
- **Host changes not carried** (*author's call*). One warning line from the aggregate command and from the export, also in `x-export-warnings`, gives the number of rows where at least one host's own modified content is not in the image, by reason (`per_host_content`, `not_on_every_host`, `not_included_on_every_host`, and a winner that leaves out another variant), with the first few paths. The audit report lists them all with their hosts. inspectah cannot judge which content is stricter, but it can say what it dropped, so a hardened host in a minority is not dropped silently.
- **Machine-state values are never printed** outside refine (§ 6.9). Reports, notices, warnings and Containerfile comments name the path, the member and the hosts.
- **Every default's reason** is on its row in refine and in the reports, from the catalog.

## 11. Changelog and docs

Each of these is a `**Breaking:**` entry that says what changed and to re-scan:

- The snapshot's disposition format, with `edited`, and schema 35 and 36.
- A scan's defaults now match an untouched refine export: an Orphaned config is excluded, a repo-less package is excluded until included, a package refine marks for review is excluded with its cause, incompatible services follow § 6.5, and the remaining rows of § 5.1.
- Only a row that would enable an incompatible unit is locked; a disable or a mask of one is carried.
- Refine refuses a snapshot whose locks contradict the lock rules, refuses every edit to a locked row with an error where an include was silently ignored, and refuses an include, a variant choice, an edit or a discard that changes what a `warn` row ships without an acknowledgement; a repo cascade or a group switch that includes leaves `warn` rows unchanged and says so.
- Fleet defaults: a config on every host with differing content is included with a chosen variant; a package explicit on only some hosts has a row and is excluded; per-host content is excluded; kernel arguments merge one by one, and a bare flag and an empty assignment stay apart; the default target and the tuned profile take the most prevalent value, and the operator can choose another value the hosts have or turn the row off for the image's own default; a SELinux file-context rule that hosts set differently stays excluded, shows its reason, and can be included with its most prevalent value behind a confirmation that names which hosts had which value; a carriable machine-state file is kept, and including one that names the machine always needs the confirmation; an unmanaged file that some hosts ship and others hold as a link or a withheld file stays excluded, shows its reason, and can be included with the winner among the shipped copies; a fleet tarball and its export now carry the unmanaged payloads they offer, read from the input tarballs, and offer none whose bytes no input holds.
- A fleet never creates an account that any host resolves from a directory, and pins no id twice.
- The kickstart no longer lists every host's added `/etc/hosts` lines.
- `kernel_boot.grub_defaults` is removed.

Five entries are not breaking: turning a repo back on in refine restores the package selection it had when it was turned off, instead of including every package from it (decision 56); the aggregate command and the export warn about hosts' changes they did not carry (§ 10); the audit report lists accounts whose ids differ with the consequence on a host that keeps its own state; redaction placeholders are numbered within each file, not across the scan (§ 6.2); and the sidebar's bulk menu offers "Exclude all" only, with "Include all" and its keyboard shortcut removed and its request refused, `/api/op` accepts no batch, and the single-host unmanaged-file list's "Reset to All" is removed while its per-directory switch stays (§ 9.1, decision 50).

Docs pages that describe a difference between the scan tarball and a refine export, or the fleet's defaults, are updated in the landing that removes the difference. The fleet docs say that a fleet tarball holds every host's hostname, initiator name, minion id and NVMe ids and is private fleet inventory (§ 6.9).

## 12. Testing

### 12.1 Contract tests

| Rule | Test |
|---|---|
| § 3.2 | Serde round trip for each disposition; a locked row with an `include`, and a decided row with an `advisory`, are refused by `InspectionSnapshot::load` and by `load_for_refine`; a row with no `disposition` takes its field's default through both loaders; each row of rule 10's helper table, including that an edit keeps the reason and sets `edited` |
| § 3.3 | The bucket function, one case per variant; a count test that fails to compile when a variant is added; the shared disposition fixture read by the Rust and the Vitest test |
| § 3.4 | Each unit advisory from its fact, on the single-host row DTO and the aggregate one; the plan finds the unknown-template case from the typed fact |
| § 3.5 | Catalog keys equal the wire names in both directions; each sentence's placeholders equal its key's fields; the shared rendering fixture through the Rust and the TypeScript lookup; an unknown key in the UI shows the generic label |
| § 4.2 | `MergedFacts` cannot be rendered or serialized; each of the aggregate command's output paths writes the snapshot `decide_fleet` returned; `crates/refine` and `crates/web` do not name either pass; every disposition after unmanaged bundling equals the one `decide_host` wrote |
| § 4.4 | Included only when every host has it and every host with a decision included it; an unread host and a placeholder host do not veto; an untouched host and an edited host are treated as § 4.4's table says, through serialized host exports; the included-on, edited-on and no-decision counts |
| § 4.6 | The precedence test below; one case per row of the reason table, each through serialized host snapshots |
| § 5 | One case per row of § 5.1, each cause of `needs_review` included; a repo-less anaconda package the classifier calls an installer default takes `unknown_provenance` at `warn`; fstab and crypttab are never config rows, on the RPM and the ostree branch |
| § 6.1 | One case per line of § 6.1's table, through serialized host snapshots; a withheld row is a row; a no-payload row never votes, in both hostname orders; a config modified on one host of three and left as packaged on the other two, excluded `not_on_every_host` with a count of 1/3; the same config modified the same way on two hosts of three, excluded `not_on_every_host` with a count of 2/3; a deleted RPM-owned config is absent; a package installed on two hosts and not on the third, and an unowned file present on two hosts and absent from the third, each excluded `not_on_every_host` with a count of 2/3 |
| § 6.2 | Winner, tie by hash, minority winner, per-host rule at 3 hosts and not at 2; one file redacted on two hosts whose other files hold different secrets is one variant; literal `REDACTED_NODE_1` and `REDACTED_NODE_2` in two hosts' `/etc/salt/minion_id`, in a fleet scanned with redaction on and in one scanned with it off, are two variants and the row is `Locked { machine_identity }`; selection moves the include. For the unmanaged table, landed at `ce58af0a`: `bundling_keeps_no_digest_but_of_a_copy_it_wrote`, `a_bundle_that_fails_before_copying_leaves_no_digest` and `no_digest_of_an_unredacted_payload_is_exported` (the key of each bundled row), `hosts_differing_only_in_a_redacted_secret_are_one_fleet_variant`, `unmanaged_file_without_a_digest_joins_no_variant` and `unmanaged_rows_without_a_digest_keep_their_own_metadata` (the merge), `unmanaged_variants_offer_only_selections_refine_accepts` (the view), and `schema_33_refused` in the three loaders. Added: a keyed row on one host and a withheld payload on the other, and a keyed row on one host and a link on the other, each in both hostname orders, excluded by default with `entry_kinds_differ` at `plain` with each entry and its hosts shown and the other host counted present and its include counted, then included by a `SetInclude` with no acknowledgement, shipping the keyed winner and nothing for the other entry, which no `SelectVariant` can choose; a path where no host has a key, with two link targets and with a link beside a withheld payload, one entry per compared value with its hosts, the winner by § 6.8 in both hostname orders, and no option offered; three hosts holding the same included link target `/opt/app/current -> releases/v2` with different timestamps and provenance, one entry with payload agreement 3/3, included, not `per_host_content`, and with three distinct targets, three entries and § 6.8's winner; a cron job and a flatpak whose hosts differ only in `edited` and reason, one payload; real refined host tarballs A and B that excluded a binary payload X, the only hosts holding it, beside C's scan tarball with Y at the path, asserting that X is listed in `unshipped` with 2 hosts and is not an option, that the path is excluded with `entry_kinds_differ`, that a `SelectVariant` of X is 422, that the aggregate tarball holds Y's bytes in its store under `aggregate/unmanaged/` and has no file at `unmanaged/<path>`, that after selecting and including Y the export's `unmanaged/<path>` holds Y's bytes, and that no file in either tarball holds X's; as its own case, untouched parity on a path whose offered payload starts included, the aggregate tarball's and the untouched export's `unmanaged/<path>` holding the same bytes (§ 12.2); the same with C absent, asserting no option, no `COPY` naming the path and no `unmanaged/<path>` whatever the include; an input whose `unmanaged/` entry does not hash to its row's key, warned and not held; an included link recreated in both the aggregate tarball and the export; an `.env` file the snapshot also holds, redacted on two hosts whose other files hold different secrets, is one variant |
| § 6.3 | Explicit on every host; the explicit-on-some row asserted by `name.arch` with both counts; unit owner carried; a held owner's `unit_owner_held`; excluding the parent leaves the row unchanged |
| § 6.4, § 6.5 | Most prevalent state with preset hosts voting from the inventory; each tie rule; the state row follows its package; the three rows of § 6.5's table |
| § 6.6, § 6.7 | Each example of § 6.6, on arguments the bootloader filter keeps; a repeated argument; the written order; a bare flag against an empty assignment (`printk.time` on two hosts, `printk.time=` on one, then the reverse), in both hostname orders, giving two values with their own counts and writing the winner's spelling; no merged hosts list in the kickstart |
| § 6.8 | Tie by payload hash in both hostname orders; repo file variants; a default target and a tuned profile that hosts set differently take the most prevalent value, offer each value as an option with its hosts, and ship another value once it is selected and the row included; a default target selection that chooses an alternate target whose fragment differs, a local target and a shadowed one, keeps the complete selected `TargetUnit` through serialization and load and reaches the planner with its fragment, and one whose unit file is excluded is still declined by the planner; a selection while the row is excluded leaves it excluded, and any selection keeps the reason and sets `edited: true`; a `SelectVariant` naming a value no host has is 422, and on a single host 400; an `EditVariant` and a `DiscardVariant` naming either row are 400; "Exclude all" leaves the selection unchanged; a stock tuned profile selected by rule stays excluded with `stock_tuned_profile`; a file-context rule that hosts set differently is excluded with `value_differs_across_hosts` at `warn`, shows each value with its hosts, and a `SetInclude` on its `FcontextRule` id is 422 without the acknowledgement and includes the most prevalent value with it, while a repo cascade or group switch that includes leaves it unchanged; an `Unparsed` line has no `FcontextRule` id, is informational and read-only in both views, and a `SetInclude` naming one is 400 |
| § 6.9 | Each row of the table; `hostname`, `nvme_host_id` and `ipa_default_conf` with the same content on two hosts of three, and on three of three, each at `warn` with `hosts` and `absent_hosts` set, refused without the acknowledgement and included with it, while a single host keeps each member's own level; a machine-state row every host's refined tarball included with matching content stays excluded with its reason, the edits counted; an identity member on three hosts, one with a captured value, one whose read failed and one without the file, whose confirmation names only the first as sharing the value, describes the second as unread and names the third as never holding the file; the class-path carve-out and each case it leaves withheld, in both hostname orders; withheld members unchanged; no credential string in the merged snapshot; no member content in any report, notice or warning |
| § 6.10 | Each row of the table; ownership settled per variant over that variant's holders only; refine's export of a non-winning selected variant carrying its holders' owner, group and mode; an `EditVariant` variant inheriting its source variant's; a single-host export unchanged; the tied ownership pair in both hostname orders; the id collision rule with the two-host example and id 0; a directory account on one host and local on another, under both delivery modes, creates no account |
| § 6.11 | One record per host; an overridden name is marked on its own host only |
| § 7.1 | One case per rule, including `fleet_machine_state_variants_survive_validated_write_and_load` for both differing-content rows, a fleet hostname variant copied into another section (refused), and an included machine-state row that round-trips with its member; the class-row recognizer against the serializer's output; inspectah's own COPR repo file, captured with content as a config row and a repo-file row, survives a validated write, `InspectionSnapshot::load` and `load_for_refine`, and stays `Locked { inspectah_own_repo }` with every op on it refused; a snapshot whose subscription section was preserved with `--preserve subscription --ack-sensitive` survives validation; a fleet path where every host's read failed stays one withheld row |
| § 8 | `/usr` entries survive the merge |
| § 9.1 | The lock check refuses each contradiction it names, at load, at resume and before export; every op on a locked row is 422, one case per op, and a batch skips it; each `warn` op without the acknowledgement is 422 and with it applies; a batch toggle with `include: true` is 400 on every group and section slug and changes nothing; a batch exclude, a group switch turned off and a repo cascade that excludes each exclude an included `warn` row with no acknowledgement, and the batch exclude skips a `Locked` row and is one undo step; a group switch and a repo cascade that include leave each `warn` row unchanged and list it; the single-host sidebar menu offers "Exclude all" and no "Include all", with the Packages confirmation kept, and Ctrl or Cmd, Shift and A does nothing on each element the shortcut fires from today, the ones inside an actionable group wrapper that the existing Shift and X tests use, while Shift and X still runs "Exclude all" from the same elements; a `Batch` entry posted to `/api/op` is 400 and changes neither the snapshot nor the timeline, whether it holds `SetInclude { include: true }` on a `warn` row, an op on a `Locked` row, or only exclusions; an autosaved timeline whose recorded batch holds an include, or an op on a `Locked` row, stops replay at that batch and names it, with nothing recorded; the single-host unmanaged-file list has no "Reset to All" and keeps "Include None", and its per-directory switch includes and excludes every file in its directory as ordinary `SetInclude`s, an include of a `warn` row among them refused without the acknowledgement, an exclusion of one applied, and either on a `Locked` row refused; the fleet view has no bulk menu and no directory switch; a repo turned off and on again restores each package's disposition from before the exclude, reason and `edited` included, keeps a package changed while the repo was off as it was changed, leaves a `warn` package remembered as included unchanged and lists it, includes every member when there is nothing to restore, and gives the same projection after undo, redo, reset and resume as live (decision 56); on an included `warn` row, an `EditVariant` and a `DiscardVariant` of the selected variant are each 422 without the acknowledgement and apply with it, live and during replay; each other row of the request table |
| § 9.2, § 9.3 | Every aggregate section id is a registry id; the switch follows the disposition, not the section; a generated timer whose cron job is excluded keeps `cron_job_excluded` and its include is refused; a fleet machine-state row carries `prevalence`; the fleet's tuned profile, default target and file-context rows carry their counts, hosts and advisories from the merged facts, a tuned profile on 2 of 3 hosts reading 2/3; a value option's `hash` is the SHA-256 of its stored value's JSON, a default target's complete `TargetUnit`, and it carries `value`, the name as display text; the two value rows' radio groups are named "Default target value" and "Tuned profile", and with the switch off show the image-default line and stay operable |
| § 9.4 | Each fixture deserializes into its DTO with unknown fields refused and serializes back to the same JSON |

**The precedence test** (`fleet_rule_precedence_matrix`, § 4.6):

| Fleet | Expected |
|---|---|
| One host enables an incompatible unit and two disable it | The winning state is disabled, so step 3 does not lock it. An ordinary state row, included when the unit will exist in the image, with `payload_differs`. |
| Three hosts hold three different contents at one path, and each included its own | `per_host_content`, excluded (step 5), with `tied_winner` and `minority_winner`. Host agreement is not consulted. |
| A machine-identity file on two hosts of three with different values | `Locked { machine_identity }` (step 3). Presence does not change it. |
| Every host's refined tarball included its own differing identity value | `Locked { machine_identity }`. The edits are counted on the row and change nothing. |
| A `machine_state_varies` row that also meets the per-host content rule | `machine_state_varies`, excluded, at `warn` (step 4), with `tied_winner` and `minority_winner`. Not `per_host_content`. |
| Every host has `dnf-automatic.timer` enabled, untouched by an operator, and its package will be in the image | `runtime_updater`, excluded (step 6): each host contributes it, and step 8 does not reach the row. |
| Every host includes the stock tuned profile `virtual-guest`, untouched | `stock_tuned_profile`, excluded (step 7). |
| Four hosts hold one file-context key: two with context X, one with Y, and one without the rule | `value_differs_across_hosts`, excluded, at `warn` (step 5, before presence), showing 3/4 and each value with its hosts. An unacknowledged `SetInclude` on its `FcontextRule` id is 422; an acknowledged one includes it with X; a group switch or repo cascade that includes leaves it unchanged. |
| A repo-less package on two hosts of three, untouched; and a repo-less package on every host that one host's refined tarball excluded by an edit | `unknown_provenance`, excluded, at `warn` (step 7), in place of `not_on_every_host` in the first and of host agreement's reason in the second, showing 2/3 and the edited count. An unacknowledged include of either is 422. |

### 12.2 Parity

- **Single host:** the scan tarball equals an untouched refine export of it.
- **Fleet:** the aggregate tarball equals an untouched refine export of it.

"Equals" is defined over a named manifest. Read at `b2f31312`, refine's export keeps only an allowed list of top-level names (`allowed_top_level`, `crates/refine/src/session.rs`), which leaves out three files the scan writes (`render_all`, `crates/pipeline/src/render/mod.rs`): `audit-report.html`, `README.md` and `kickstart-suggestion.ks`. This spec does not change what refine exports. So:

- **`unmanaged/` in a fleet** holds, on both sides, the bytes of each included path's selected offered variant and each included winning link, staged by § 6.2's one function from the store under `aggregate/unmanaged/`, which both sides hold too. The fleet case uses a fixture with an included offered payload, so it cannot pass with both sides empty.
- **Compared byte for byte, and required in both:** `Containerfile`, `audit-report.md`, `secrets-review.md`, and every file under `config/`, `drop-ins/`, `quadlet/`, `flatpak/`, `tuned/`, `env-files/`, `compose/`, `language-packages/`, `unmanaged/` and `repoless-packages/`, with `inspectah-users.ks`, `inspectah-users.toml`, `aggregate/` and `schema/` when either side writes them (all on the allowed list). The snapshots are compared as values.
- **Required in the scan's output and absent from the export:** exactly the three files above, so a test fails if refine starts or stops writing one.
- **No other member** is in either side.

The exception of § 5.2 does not arise in an untouched export, so the parity test asserts full equality over the manifest; a second case records one upload and asserts that the difference is exactly § 5.2's list. Both statements are crate tests on fixtures, and both run in the release run on real scans.

### 12.3 Acceptance cases

| Case | Rule | Test |
|---|---|---|
| Fleet config variants excluded by default | § 6.2 | A two-host fixture with one differing config: included, winner by hash, `tied_winner`. Release run: the sysctl file. |
| The machine-state class as a disposition | § 3.2, § 6.9, § 7.1 | The three rows of § 6.9's table, each written and loaded through `machine_state::validate`; the aggregate DTO carries the disposition |
| Fleet not-carried parity | § 10 | The fleet case of the not-carried parity test, with a known non-empty notice |
| The leaf-only merge | § 6.3 | The explicit-on-some row exists by `name.arch`, excluded, with its present and explicit-on counts |
| `kernel_boot.grub_defaults` | § 6.6 | The field is gone; `/etc/default/grub` merges as a config row |
| The remainder pattern | § 3.3, § 9.3 | The TypeScript count function has one arm per disposition and no remainder |

### 12.4 The release run

One VM session before the tag, not a per-commit gate (Mark Russell, 2026-11-28): two scans, aggregate, refine driven by Playwright, `podman build`, `bootc container lint`, and an ownership check in the built image, on RHEL 9 and RHEL 10.

It must show:

- Both parity statements of § 12.2 on the real scans.
- The sysctl file included in the fleet image with a chosen variant, and the choice visible in refine.
- A package explicit on one host and a dependency on the other present as an excluded row with its counts.
- The same not-carried notice in the fleet refine view and in the fleet export.
- A carriable machine-state file that matches on both hosts offered for override, and one that differs locked with both values shown.
- Carried files in the built fleet image owned as § 6.10 resolves them, for the selected variant of each.
- The toolbar, the Export dialog and the sidebar showing the same per-section figures, which are the view's `stats`, and the banner's count equal to the active section's variant items not yet reviewed.
- A `warn` include confirmed end to end: an `unknown_provenance` package and, where the fleet has one, a `machine_state_varies` row, each refused without the acknowledgement and applied with it.
- A reason and an advisory rendered from the catalog with no wire key on screen: `tied_winner` on the sysctl file.
- An accessibility (axe) pass on the shared disposition control and the read-only per-host disclosure.

The run also records its times (decision 29): the wall-clock time of each scan, the aggregate, refine startup, one refine operation and the export download, added to `process-docs/real-host-timings.md` as the real-host validation skill describes. The log has no run of the previous release on these VMs yet, so this run times the same steps with beta.8 as well. A large difference is raised before the tag. No limit is set.

### 12.5 Real-host checks owed

The first three were run for this spec: the first on 2026-11-30, the second and third on 2026-12-01. The fourth and fifth are owed.

| Claim | Needed for |
|---|---|
| The preset of `dnf-makecache.timer` on RHEL 9 and RHEL 10. Measured on RHEL 9.8 and RHEL 10.2 VMs, 2026-11-30: enabled by preset and enabled on a stock host on both; `dnf-makecache.service` static; `packagekit.service` not installed | § 6.5; a gate before that rule is built |
| `systemd-sysusers` leaves an existing account's id alone. Measured on RHEL 9.8 and RHEL 10.2 VMs, 2026-12-01: with `appsvc` at uid 2001, `u appsvc 1001` and `systemd-sysusers` left the account at uid 2001 and its group at gid 2001, and created nothing at 1001 | Decision 18 |
| A `tmpfiles.d` `d` line sets the owner and mode of the directory it names and leaves the files inside it alone. Measured on RHEL 9.8 and RHEL 10.2 VMs, 2026-12-01: `d /var/lib/appsvc 0750 1001 1001 -` and `systemd-tmpfiles --create` moved the directory from 2001:2001 0755 to 1001:1001 0750 and left a file inside at 2001:2001 0644 | § 10's account listing text |
| On ostree and image mode, an `/etc` file whose only change is its owner, group or mode, with the same content, counts as modified, so the metadata § 6.10 carries for its selected variant is not silently lost. Made in the release run | Decision 59. If the file does not count as modified, the carried metadata can be lost on that path, and the case goes to the spec owner before the tag |
| The lookup order in `nsswitch.conf` on a host joined to a directory | Decision 16's rationale; it does not change the rule, and § 6.10's no-creation rule does not depend on it. Made in the release run where a directory-joined host exists; where none does, the release report records it as owed and the tag does not wait for it (decision 55) |

## 13. Non-goals

- **A users respec.** Users and groups across a fleet are unchanged here.
- **Matching config value by value**, so that two files that mean the same are one variant.
- **The intent cascade** for packages: recomputing a package's include from "explicit, or required by an included package, on each host". It changes two rows per edit and needs per-host dependency provenance the merge discards.
- **A vendor-default vote**: counting a host that holds a config as its package ships it, with no row at the path, as present and agreeing (decision 36). It is for a later spec, starting from checks on real hosts.
- **A first-boot ownership repair**, and any snippet for one (decision 19). It belongs to a later spec for conversion paths that keep host state.
- **An export type or a stability promise** (decision 24).
- **Detecting that several inputs are one machine** (decision 20).
- **Host exclusion in refine.**
- **Converting the advisory sentences already stored in snapshots** to typed data (§ 3.4).
- **Converting the API's other English** to keys: section display names, group labels, `ExportWarning` text and error bodies (§ 3.5).
- **Editing kernel arguments** on a single host (§ 6.6).
- **The include switch and value chooser for a fleet's kernel arguments.** Decided and not built in this spec (decision 45): it follows the three landings, with its own short design and review, once the fleet row exists. Until then a fleet's arguments are read-only (§ 6.6).
- **A scan flag that collects no configuration**, for a host that keeps its own `/etc`. It belongs to the later spec for conversion paths that keep host state, which decisions 18 and 19 name (decision 46).
- **Changing which files refine's export writes** (§ 12.2), except that a fleet export stages `unmanaged/` from the aggregate tarball's store and carries the store under `aggregate/`, a name already on the allowed list (§ 6.2).
- **The UI convergence work** beyond § 9.3's three shared pieces.
- **A fuller end-to-end test scope** than § 12.4.
- **A performance test harness**: timed checks in the commit gate or in CI, benchmark fixtures, and limits (decision 29). It is specified separately.
- **Free-text entry** of a default target or a tuned profile that no host has (§ 6.8).
- **A value chooser for SELinux file-context rules**, and a switch for them in the single-host view (§ 6.8, § 9.2).
- **SELinux booleans that hosts set differently.** They stay a listed conflict with no row, not carried, as today (§ 4.6).

## 14. Strongest case against

- **It is a large change on the spec that gates the release.** It restructures the disposition across every row type, moves every default, rewrites the merge's decisions and changes the fleet's behavior in most sections, in one release. A defect in the passes changes every image inspectah produces. The mitigation is the landing order of § 17 and the two parity tests; the case against is that parity tests show two paths agree, not that either is right.
- **One host can veto a fleet default** (§ 4.4). In a large fleet a single odd classification excludes a row the rest wanted. The row shows both counts, but an operator with hundreds of rows may not look.
- **A fleet snapshot now holds per-host identifiers** (§ 6.9), where today it holds none. It is acceptable on § 6.9's conditions; an accidentally published fleet tarball is still a map of hosts to storage and directory identities.
- **The fleet is wrong between landings.** No tag is cut between them (§ 17), but anyone running `main` between landing 1 and landing 3 sees fleet behavior that is neither the old nor the new contract.
- **A config changed on most hosts and left as packaged on a few is excluded by default** (decision 36). It is not on every host, so it needs an override, and its count does not say whether the remaining hosts hold the packaged file or no file.
- **The refine API gains a request contract** (the acknowledgement, § 9.1) and a refusal for locked rows, so every client that posts ops changes in landing 1.
- **The catalog is plumbing for a translation that does not exist yet.**
- **A fleet tarball now carries unmanaged payloads** (§ 6.2), one copy of every offered variant, where today it carries none. It grows with the number of distinct payloads, and it holds a payload one host's operator excluded whenever another input still holds it.
- **Every redacted snapshot's placeholders change** (§ 6.2). A reader who matched a token across two files of one scan loses that, though the secrets report already says a token proves nothing across files.

Evidence that would change the design:

- Fleet scans in which the every-host rule excludes a large share of rows that all but one or two hosts included: that argues for a threshold in § 4.4.
- A security ruling that per-host identifiers may not be held together: § 6.9 falls back to keeping groupings without the values or any hash of them, with groupings keyed by ids local to the snapshot, because a hash of a hostname or a short initiator suffix can be confirmed by search.
- The single-host landing changing an image in a way the parity test did not predict: that argues for landing the defaults module section by section.
- Fleet scans in which many configs are excluded only because some hosts hold the packaged copy: that argues for a vendor-default vote in a later spec, built on checks run on real hosts (decision 36).

## 15. Decisions

Taken in the drafting session, in order.

1. **The single-host defaults half is specified in this spec**, not in a spec of its own (Mark Russell, 2026-11-28). Rejected: a separate short spec, which would let single-host code start sooner and would design the defaults module's interface twice.
2. **The disposition is restructured** into "a decision is offered" or "informational", § 3.2 (Mark Russell, 2026-11-28). Rejected: keeping four variants and renaming the count bucket only, which leaves "Actionable" not naming every editable row and leaves a carried file with a warning nowhere to go. Rejected: a fourth count bucket for machine state, which would hide that an included machine-state file is in the image.
3. **"Advisory" names a message, and a full shadow is a carried row that has one**, §§ 3.4 and 3.6 (Mark Russell, 2026-11-28). Rejected: a second word for a warning on a carried row. Rejected: a state row written at scan for a full shadow, which would restore the invented state change the units spec removed.
4. **Stable keys on the wire, display text from a catalog**, § 3.5 (Mark Russell, 2026-11-29). Rejected: a label function in core whose text the API sends, which fixes the reader's language at the server.
5. **The rule tables, the reason type and each rule live in core; the pass that applies them runs in pipeline**, § 4 (Mark Russell, 2026-11-29). The package default asks which repo files the export stages (`InstallRepos::of`, `route_for`, `default_carried_unit_owners`, all in pipeline, read at `7f7c0ebf`), and core can call no other crate. The merge records facts and stops deciding; it returns a type that only the fleet pass can turn into a snapshot. Rejected: the whole pass in core, which would move the export's staging checks into core with it.
6. **An Orphaned configuration file is excluded at scan, with a reason**, and § 3.7's rule decides every later choice between an advisory and a reason (Mark Russell, 2026-11-29). The reason's wire name is `removed_package_leftover`, and the row says the match is by file name only. Orphan detection runs after the unowned-file walk and skips what that walk collected (`detect_orphaned_configs`, read at `7f7c0ebf`), so an Orphaned row is a file the normal walk left out. Rejected: included with an advisory, which treats a name match as the walk's own evidence and lets a wrong match take effect in the image.
7. **Three override levels: `plain`, `warn` and `locked`**, § 3.2 (Mark Russell, 2026-11-29). `locked` is for an item that is known to be present and that inspectah is certain is wrong for the target. Rejected: no lock at all, with a confirmation on every such row, because a confirmation is weaker protection against an image that does not boot. Rejected: a `locked` flag beside `include`, which lets a locked, included row be written.
8. **A fleet row is included by default only when every host has it and every host included it**, § 4.4 (Mark Russell, 2026-11-29). Rejected: only the hosts that hold the winning variant vote, which is harder to explain and gives no answer for a kind with no variants. Rejected: ignoring host defaults and classifying the merged data, which needs a second, fleet version of every host rule. Accepted consequence: one host can veto a default the others agree on; the row shows both counts and one edit includes it.
9. **One winner rule for every kind that has a payload**, § 6.2 (Mark Russell, 2026-11-29). The most prevalent payload wins and a tie breaks by payload hash; the per-host content rule applies; the row shows how many hosts hold the winning payload, with the minority-winner and tie advisories. Repo files become a full variant kind with the picker configs have. The other kinds with no picker today (cron jobs, timers, module streams, version locks, flatpaks, SELinux port labels) get the counts and advisories and no picker in this release. At `7f7c0ebf` `merge_items` already picks the most prevalent payload and breaks a tie by first hostname. Rejected: excluding a row whenever payloads disagree, which contradicts the first acceptance case.
10. **Every path gets a winner and per-variant counts; presence gates only the default**, § 6.2 (Mark Russell, 2026-11-29).
11. **The variant hash covers what ships**, § 6.2 (Mark Russell, 2026-11-29). A config's key stays SHA-256 over its stored content, redacted unless the host was scanned raw, and no hash of raw content is stored. The merge warns when its inputs differ in redaction state. Rejected: a raw-content hash, which would let the per-host rule catch a file that differs only in a secret and would also let a reader test guesses at that secret. Accepted consequence: such a file looks the same on every host and is included, with the placeholder in it.
12. **A host whose copy could not be read counts as present**, § 6.1 (Mark Russell, 2026-11-29). It votes for no variant, and the row has an advisory giving the number of such hosts. When no host's copy could be read, the row stays informational with "content not captured". Rejected: keeping those hosts as a group that blocks universality, which contradicts "presence means the item exists at all, with any content" (Mark Russell, 2026-11-24). Accepted consequence: the fleet ships the winner to hosts whose own content was never seen.
13. **Only a row that would enable an incompatible unit is locked**, § 6.5 (Mark Russell, 2026-11-29). A row that disables or masks one carries normally, and a drop-in for one is an ordinary row. The unit still does not count as enabled on the host when deciding which packages to carry. Rejected: refine's blanket lock on every row and drop-in of those units. This narrows current behavior and gets a changelog entry. The preset of `dnf-makecache.timer` on RHEL 9 and RHEL 10 is unverified (§ 12).
14. **The vendor default is a variant, derived from data every scan already stores**, § 6.1 (Mark Russell, 2026-11-29). A host holds the vendor default of a path when an installed package on it owns the path (`rpm.file_ownership`, which `query_file_ownership` fills from `rpm -qa` on every scan, read at `7f7c0ebf`), the host has no modified row for it, and `rpm` did not report it missing there. The vendor default can win; when it does, the fleet carries nothing for the path and says why. No new query and no new list of paths. The one addition is the set of RPM-owned paths under `/etc` that `rpm -Va` reports missing; how the scan treats those lines today was not checked. A host whose ownership query failed is shown on the row as an advisory. Rejected: recording a row for every unmodified RPM config, and a separate index of them.
15. **Ownership unknown on some hosts:** the hosts that recorded ownership decide, and a path unknown on every host takes the fallback, § 6.10 (Mark Russell, 2026-11-29). The unknown hosts are shown as an advisory.
16. **An account that is local on some hosts and from a directory on others is a directory account**, and the row has an advisory, § 6.10 (Mark Russell, 2026-11-29, on a security consult's recommendation). It is never created or mirrored, and files it owns are referred to by number. When this is wrong the failure is visible: a service's user does not resolve at first boot on a host with no directory. Rejected: the most prevalent source wins. Under that rule both failures are silent: a local account that takes precedence over the directory account of the same name, so central disable no longer governs it, or files owned by one id while the service runs as another. Which of the two happens depends on the lookup order in `nsswitch.conf` on a joined host, which is unverified on RHEL 9 and RHEL 10 (§ 12).
17. **`kernel_boot.grub_defaults` is dropped**, § 6.6 (Mark Russell, 2026-11-29). The collector sets it to an empty string on every scan (`crates/collect/src/inspectors/kernelboot.rs`, read at `7f7c0ebf`); its merge line, its redaction pass and its web adapter branch go with it. `/etc/default/grub` is already a config row that is never copied and carries an advisory when it sets an argument kargs.d will not hold (`crates/pipeline/src/default_grub.rs`). Rejected: filling the field.
18. **An account with different ids on different hosts:** creation pins the most prevalent id, a tie takes the lowest, and the others are listed, § 6.10 (Mark Russell, 2026-11-29). The rule assumes the image's account database is the one in force on the deployed host. That holds for a clean install. On a host whose `/var` is kept, files under the listed directories keep that host's old id, which in the image may belong to another account or to none. It does not hold where a host's own `/etc/passwd` survives, and a spec for such a conversion path revisits it. (Corrected on 2026-11-29: the earlier sentence said the rule also held for a conversion that keeps only `/var`.) `systemd-sysusers` does nothing when the name already exists (systemd `v252` man source, read by a bootc consult, 2026-11-29; unverified on a host), so a pinned line never changes an existing account's id.
19. **This spec lists accounts whose ids differ and generates no repair**, § 10 (Mark Russell, 2026-11-29). The listing gives each account, its pinned id, the other ids with their hosts, and the directories recorded as that account's. There is no generated unit and no shell snippet. A first-boot repair unit belongs to a later spec for conversion paths that keep host state, which takes as inputs the conditions a security consult set for it (2026-11-29): confine the unit so everything outside the account's own directories is read-only to it; follow no links and cross no mounts; change only ids the fleet recorded, and none that belongs to an account in the booted image; mark completion with a stamp file, not `ConditionFirstBoot=`; generate it only when the operator opts in. Rejected: a `tmpfiles.d` `Z` line, which re-owns a whole tree on every boot, including files that are another account's on purpose. Rejected: a `chown -R` snippet in the report, which a security consult rated the riskiest of the options.
20. **Host provenance is in**, § 6.11 and § 8 (Mark Russell, 2026-11-29). The merge keeps each host's metadata as its own record, with the host's name and how the name was obtained, in place of one map merged first-writer-wins (`merge_snapshots`, `crates/core/src/aggregate/mod.rs`, read at `7f7c0ebf`). Closes `inspectah-aggregate-carries-no-hostname-provenance`. Not in: detecting that several inputs are one machine under different names. The natural key is the machine id, which the machine-state class withholds.
21. **Five backlog items are closed by this spec, each in the task that rewrites its code** (Mark Russell, 2026-11-29): `inspectah-fleet-config-with-variants-is-excluded-by-default`, `inspectah-aggregate-banner-says-all-reviewed-on-a-section-with-none`, `inspectah-aggregate-export-dialog-config-excluded-count-is-zero`, `inspectah-cross-tree-symlink-placeholders-count-as-payload-votes-in-fleet-merge` and `inspectah-vacuous-aggregate-section-tests`.
22. **Refine's per-operation cost is dropped from the acceptance cases** (Mark Russell, 2026-11-29). What is dropped is restructuring refine for speed. The beta.8 work found one cause and fixed it: on a host whose `redhat.repo` holds about 500 sections, each refine operation, refine startup and the export download took around 13 s, and an operation or download now takes under a second (`CHANGELOG.md`, read at `7f7c0ebf`). It found nothing architectural; the profile itself was not re-read for this spec.
23. **The override levels in § 4.5 are confirmed** (Mark Russell, 2026-11-29): its three locks (a row that would enable an incompatible unit, inspectah's own COPR repo file, an anaconda platform package), `unknown_provenance` at `warn`, and every other reason there at `plain`. Decision 26 adds one more lock and one more `warn`, for machine state in a fleet (§ 6.13).
24. **No separate export type and no stability promise are designed here**, § 8 (Mark Russell, 2026-11-29). Promises wait until 1.0 is declared, for the same reason the snapshot makes none before then (no backwards compatibility before 1.0; Mark Russell, 2026-11-20), and the consumer the type was meant for does not exist yet. A consumer of a refined aggregate reads the snapshot in the export and inherits whatever compatibility inspectah and its snapshot offer, which today is none. This sets aside, for this spec, the roadmap's second movement (a versioned refined-aggregate export contract type in core, inside 1.0's promise; Mark Russell, 2026-08-14); it is decided later. Rejected for now: a second serialized file with its own version, and a stable Rust interface over the snapshot.
25. **The aggregate UI is not redesigned, and three shared pieces are pulled in**, § 9 (Mark Russell, 2026-11-29, on a web consult's recommendation): one count function in TypeScript used by both shells; one shared control for a row's disposition (switch, lock, reason, advisories), used by the single-host row and the aggregate row; and the aggregate sidebar fed from the existing groups endpoint. Left for the later UI convergence work: replacing the aggregate row with the single-host row, merging the two sidebars, and zones against triage sections. Fixtures change in the same task as the DTOs they mirror, with a Rust test that deserializes them. Rejected: the contract-forced changes alone, which would build the disposition rendering twice.
26. **A carriable machine-state file is kept in a fleet, with its content, its variants and their hosts**, § 6.9 (Mark Russell, 2026-11-29, after a product consult and a UX consult). Same content on every host: an excluded row the operator can override, as on a single host. Content differs and the member names the machine: locked, with each host's value shown read-only. Content differs and the member is configuration: an excluded row with variants, overridable behind a confirmation. A fleet operator aggregates first and does not refine each member, so fleet refine needs effectively the same edit scope as a single host (Mark Russell, 2026-11-29); a lock is the exception where one value cannot stand for all the hosts it would ship to. Rejected: keeping every class path withheld in a fleet, under which a file that is safe to hold and was dropped looks the same in refine as a credential the scan refused. Rejected: locking every member whose content differs, which fails decision 7's bar for a file that is ordinary configuration. The security review is asked by name whether holding every host's identifiers in one snapshot is acceptable.
27. **A host that is present and made no decision does not veto a fleet default**, § 4.4 (Mark Russell, 2026-11-29). Rejected: the literal reading of decision 8, under which a host on the vendor default or with an unread copy blocks the default, which defeats counting it as present.
28. **A unit's state is a payload with a winner, and its row is included when the unit will exist in the image**, § 6.4 (Mark Russell, 2026-11-29). Rejected: treating a state row as present only on the hosts that have one, under which a unit enabled on most hosts and at its preset on the rest reads as not on every host.
29. **Performance is not tested by this spec, and timings are recorded by hand**, § 12.4 (Mark Russell, 2026-11-29). Recording times is standard for every real-host run that scans, aggregates or refines, not only this release run, and the record is kept as history in one file, `process-docs/real-host-timings.md`, which the real-host validation skill points to. Those runs already happen for full UX testing, so the record costs little and is added to often. Rejected for this spec and left to a separate one: a timed test in the commit gate, which every commit would pay for and which fails falsely on a busy machine; and a performance job in the release workflow, which needs fixtures, regenerated at every schema version because a snapshot is read only at its exact version. What this leaves: nothing automatic notices a slowdown, and two hosts cannot show a cost that grows with the number of hosts.
30. **The fleet pass applies its rules in one fixed order, and a lock is final**, § 4.6 (Mark Russell, 2026-11-29). The winner is picked first. A lock is judged on the winning state, and no later rule changes a locked row or removes a machine-state reason or its level. A variant that would enable an incompatible unit cannot be chosen. The per-host content rule beats host agreement. Presence never hides an override, in line with decision 10, so a row not on every host is still offered for override. Each step states what it may set and what it may not change, so every fleet has exactly one answer, and § 12.1's precedence test pins five fleets. Rejected: "a later step may change what an earlier one set", under which a host that enabled an incompatible unit locks a fleet that disables it, presence or host agreement can unlock a machine-identity row and ship one host's initiator name to every host, and the per-host rule can strip a machine-state reason and its `warn` level (a contract review and a security review, 2026-11-29).
31. **The landings move the defaults passes in two steps, and no adapter for the old aggregate UI is written**, § 17 (Mark Russell, 2026-11-29). Landing 1 keeps refine's default and lock passes for fleet snapshots and removes them for single-host snapshots only. Landing 2 removes them for fleets once `decide_fleet` exists, and takes the fleet row and its counts with it. Landing 3 keeps the remaining shared pieces. Rejected: removing every refine pass in landing 1, which leaves a fleet with no defaults and its incompatible services and inspectah's own repo unlocked until landing 2 (a contract review and a web contract review, 2026-11-29). Rejected: an adapter that maps the new dispositions onto the old aggregate DTO, which cannot describe an informational row truthfully and is thrown away a landing later. The one exception is decision 54's internal conversion inside task 1, which is not a format and is gone before landing 1 ends.
32. **The unmanaged-file hash leak is fixed as its own change, ahead of this spec, and this spec extends decision 11 to unmanaged files**, § 6.2 (Mark Russell, 2026-11-29). The invariant: no hash of content as it was before redaction is kept in a snapshot or a tarball when the payload is redacted or withheld. Read at `b2f31312`, the unmanaged collector hashes the host file, the bundler keeps that hash when it redacts or withholds the payload, and the fleet merge keys variants on it, so a reader who knows the rest of a file can test guesses at a redacted secret (a security review, 2026-11-29). This spec does not design the fix beyond the invariant. Rejected: fixing it as a task of this spec, which would leave a live exposure in place until the release's largest change lands. The fix landed on 2026-11-29 as `5c9ffec8` to `ce58af0a`, with schema 34; § 6.2 states what it does.
33. **A `warn` override carries an acknowledgement in the request, and the server refuses it without one**, § 9.1 (Mark Russell, 2026-11-29). This is a new request contract. It covers a direct include, a variant choice that starts shipping a `warn` row, and bulk includes, which never acknowledge and so leave `warn` rows unchanged. Read at `b2f31312`, today's confirmation lives only in the UI, the request carries none, and the sidebar's "Include all" already includes machine-state rows with no prompt (a security review, 2026-11-29). Rejected: a confirmation shown only in the UI, which a bulk path or a direct call goes around.
34. **A decided row records whether an operator edited it**, § 3.2 (Mark Russell, 2026-11-29). One field, `edited`, set by any operator action; the reason is kept. The fleet pass combines host-fact defaults and edited rows, and recomputes untouched context defaults (§ 4.4). Every reset to default clears it; in refine that is undo, redo and reset, which replay the session's ops over the opened snapshot. § 3.2 rule 10 says what each helper does to the reason and to the field. Rejected: clearing the reason on an edit, which loses a machine-state row's member and its level (a contract review, 2026-11-29). Rejected: inferring an edit from the reason, which cannot tell a package an operator included and then excluded from one the rule excluded.
35. **A fleet carries unmanaged payloads in this release**, § 6.2 (Mark Russell, 2026-11-29). A payload is offered only when an input tarball holds its bytes, and the aggregate command stages those bytes for the fleet tarball and for refine's fleet export (tasks 27 and 28). Read at `9c0701af`, no fleet ships an unmanaged payload: the aggregate command reads only each input's snapshot, and its Containerfile names `unmanaged/` sources the tarball does not hold. Rejected: listing fleet unmanaged files with their hosts and carrying none in this release, which is smaller and leaves a fleet that holds software outside packages unable to carry it, against the rule that fleet refine offers effectively the same edits as a single host (decision 26).
36. **No vendor-default vote is built in this spec, and decision 14 is set aside for it**, § 6.1 (Mark Russell, 2026-11-29). A host is present at a path exactly when its scan recorded a row there, for every kind, as today's merge has it. A host with no row holds no variant and casts no vote. So a config modified on 1 of 3 hosts is not on every host and nothing is carried; one modified the same way on 2 of 3 is excluded by default, shows 2/3, and one override includes it; one modified on every host takes the winner rule as before, and the first acceptance case is unaffected. Decision 14's record stays as written: this decision sets it aside here, as decision 24 sets aside the roadmap's export type. The reason is complexity for a rare case: the package that owns such a file is carried either way, and including the common config is one edit. Rejected: keeping the vote on evidence from `rpm -Va`, in which each of four review rounds found a case where silence was read as proof of the packaged content (a contract review, 2026-11-29). Rejected: a vote on positive proof, a hash the scan computes of the host's file to compare with the package's, which is new collection work for a case an operator settles with one override. A later spec may return to the vote, starting from checks on real hosts.
37. **An identity file in a fleet always needs the acknowledgement**, § 6.9 (Mark Russell, 2026-11-29). In a fleet, every carriable member that names the machine is at `warn`, whatever its level on a single host. Read at `b2f31312`, `CarriableMember::override_level` puts `hostname` and `nvme_host_id` at `plain`, so at that level one click would ship one host's NVMe NQN to hosts that never held the file. The acknowledgement names the hosts that share the value and the hosts that never held the file. Single-host levels are unchanged. This adjusts decision 26's "at the member's own level, as on a single host" for members that name the machine in a fleet; decision 26's record stays as written. Rejected: locking an identity file that is not on every host, because decision 7's bar for a lock is certainty that the item is wrong for the target, and a fleet of deliberate clones sharing a name is a real case. Rejected: leaving each member at its single-host level.
38. **The id collision rule of § 6.10 is accepted as written**, and refines decision 18 (Mark Russell, 2026-11-29). All four steps hold, including that an account with no candidate left is listed and not pinned. Rejected: failing the build whenever two accounts would take one id, which would make a common two-host fleet unbuildable with no way for the operator to choose an id. Rejected: failing the build only when an account has no candidate left.
39. **Redaction placeholders are numbered within each stored text**, § 6.2 (Mark Russell, 2026-11-29). Rejected: keeping scan-wide numbering and recording the position of each placeholder the engine wrote, so the merge ignores numbers only there. It leaves single-host output unchanged, and costs a field on six row kinds and a second way of computing a variant's key.
40. **The default target and the active tuned profile get a value choice in a fleet**, §§ 6.8 and 9.3 (Mark Russell, 2026-11-29). The most prevalent value is the default, as decision 9 says, with `payload_differs` and the other advisories of § 6.8. The operator can choose another value that the hosts have; free-text entry of a value no host has is not built. The control is the row's include switch plus the fleet's existing variant chooser (Mark Russell, 2026-11-29, on a UX consult's recommendation): the switch decides whether the image sets the value, and the radio group decides which value. "None", the target image's own default, is always available, and it is the switch being off: Mark asked that these two rows always have a "none" choice, then chose this control knowing "none" would be the off state and not an entry in the list. On a single host nothing changes. Rejected: a dropdown listing the values with "None (image default)" as an entry, which would be the first dropdown in the UI, would hide counts and host names behind a click, and would replace the shared disposition control (decision 25) on two rows. Rejected: a toggle group, which the UI already uses as a view filter.
41. **A SELinux file-context rule that hosts set differently is excluded by default**, § 6.8 (Mark Russell, 2026-11-29), as today's merge does, and is not given the most prevalent value. A context is security policy, and a host that tightened a rule should not be outvoted without the operator acting. The row still shows each value and its hosts, and an override includes the most prevalent value. There is no chooser for these rows in this release. Rejected: the most prevalent value winning by default, as for the default target and the tuned profile (decision 40).
42. **A package the classifier puts in its investigate bucket is excluded with `needs_review { cause }`**, § 4.5 (Mark Russell, 2026-11-29), with its four causes, placed after `unknown_provenance` in the order of § 4.5's table. Rejected: four separate reasons named for each cause, which are self-describing on the wire and behave identically today.
43. **Overriding a SELinux file-context rule in a fleet needs the acknowledgement**, §§ 6.8 and 9.1 (Mark Russell, 2026-11-29). The switch that gives decision 41's override an op stays: `SetInclude` on `ItemId::FcontextRule`, for `Label`, `Unlabel` and `Equivalence` rules. The reason `value_differs_across_hosts` is at `warn`, so turning the switch on needs the acknowledgement, which names which hosts had which value. At `plain`, a bulk or cascading include could turn it on and ship the most prevalent context, possibly the looser one, to the host that tightened it, which is what decision 41 exists to prevent. This replaces the `plain` level §§ 4.5 and 6.13 gave the reason. Rejected: no switch, the rows read-only as on a single host. Rejected: the switch at `plain`.
44. **A machine-state row is never included by host agreement**, § 4.6 step 4 (Mark Russell, 2026-11-29). A machine-state reason is final: the hosts' own includes and edits are counted on the row and do not include it, even when every host included it and the content matches. This confirms the strict reading of decision 30. Rejected: including the row when every host included it and the content matches. Rejected: doing that only for the members that are configuration.
45. **Kernel arguments in a fleet get the include switch and the value chooser, in a follow-up**, §§ 6.6 and 13 (Mark Russell, 2026-11-29). As for the default target, where hosts give an argument different values the most prevalent wins (Mark Russell, 2026-11-24), and the operator should be able to exclude an argument or choose another value the hosts have. It gets its own short design and review, and is built after the fleet row exists. In this spec's three landings the arguments stay read-only. Rejected: leaving kernel arguments read-only for good. Rejected: designing it inside this spec's last revision.
46. **Of the bulk actions, "Exclude all" stays and "Include all" goes**, in the single-host view and the fleet view, § 9.1 (Mark Russell, 2026-11-29). The menu offers "Exclude all" only, and the batch endpoint refuses `include: true`. "Exclude all" excludes every row in the group that is not locked, a `warn` row included, with no acknowledgement, and its confirmation for Packages stays. The use Mark had in mind for bulk actions was leaving out all configuration, which is better done as a scan flag so the configuration is never collected; he kept "Exclude all" because it only removes, and it lets an operator clear a noisy section such as unmanaged files and include the few rows wanted. That scan flag belongs to the later spec for conversion paths that keep host state, which decisions 18 and 19 name (§ 13). A repo cascade and a group switch are not bulk actions: each is the consequence of one decision, both stay in both directions, and decision 33's rule for them is unchanged. This removes the bulk include that decision 33 covered; decision 33's record stays as written. Rejected: removing both. Rejected: keeping "Include all" with the skip rules.
47. **Editing or discarding a variant on a row that needed the acknowledgement asks again**, § 9.1 (Mark Russell, 2026-11-29). `EditVariant` and `DiscardVariant` carry `acknowledged`, as `SetInclude` and `SelectVariant` do. Rejected: refusing an edit or a discard while the row is included, so the operator must exclude it first and include it again.
48. **An unmanaged path where hosts hold different kinds of entry is excluded by default**, § 6.2 (Mark Russell, 2026-11-29). On a path where some entries are offered and others not (a link, a withheld payload, a key whose bytes no input holds), the path is excluded with a reason. The row shows each entry with its hosts. An override includes the winning offered entry, chosen as § 6.2 says; the entries that are not offered still cannot be chosen and never ship. A link is not an unreadable copy: the scan knows what that host has, and it is something different, so shipping a regular file over it by default changes that host's layout; and one host's file could win over links on the others, because a link cannot be chosen while any file is offered. This is an exception to decision 9 for unmanaged paths with mixed kinds; decision 9 still governs a path whose entries are all offered, and a path where no entry is offered is unchanged. It keeps today's merge behavior for such a path, and the exclusion now carries a reason. Rejected: including the winning offered entry by default, which is decision 9's rule for content variants.
49. **Which carriable members name the machine**, § 6.9 (Mark Russell, 2026-11-29). `hostname`, `iscsi_initiator_name`, `salt_minion_id`, `nvme_host_id` and `ipa_default_conf` name the machine; `syspurpose`, `authselect_switchable` and `grub_tuned` are configuration. `/etc/ipa/default.conf` names the machine because FreeIPA's installer writes the client's own name into it: `configure_ipa_conf()` in `ipaclient/install/client.py` sets `host` to the client FQDN in `[global]` on every client install, with no condition, identically on the `ipa-4-9`, `ipa-4-12` and `master` branches, and `default.conf(5)` and the `ipalib/constants.py` default (`host` is the local FQDN) agree. Its `server` and `xmlrpc_uri` also vary with the server the client enrolled against. So decision 37 covers it: in a fleet, same content on several hosts is at `warn`, and differing content is locked.
50. **On the single-host unmanaged-file list, "Reset to All" goes and the per-directory switch stays**, § 9.1 (Mark Russell, 2026-11-29). "Reset to All" includes every excluded unmanaged file, so it is "Include all" under another name, and it does not reset to the opened snapshot. Undo and the session reset cover a mistaken "Exclude all". The per-directory switch stays, in both directions, as a stated exception to "no bulk include": a directory is one thing the operator decides about, as a repo or a group is, and it is what makes "exclude everything, then include this one directory" practical. It is single-host only. It is not carried into the fleet view, where decision 48's `entry_kinds_differ` rows are at `plain` and a loop of includes would turn them on with no prompt. How this fits decision 46: that decision removed "Include all" from the sidebar menu and the batch endpoint and kept a repo cascade and a group switch as consequences of one decision; this one finds the same "Include all" in the unmanaged-file list and removes it, and adds the per-directory switch, on a single host, as a third exception of the same kind. Decision 46's record stays as written. Rejected: keeping both, which leaves an include-all in the product after decision 46 removed it. Rejected: removing both, which leaves an operator who wants one directory of a large list to click each file.
51. **An account's `declared_by`, when the hosts that hold its pinned id disagree, is the most prevalent declaration among those hosts**, § 6.10 (Mark Russell, 2026-11-29). A tie takes the first by declaring file name, then by declared id, and "no declaration" counts as a value that loses every tie. Accepted as written.
52. **The rules that carry out decision 48 are accepted as written**, § 6.2 (Mark Russell, 2026-11-29). The exclusion's reason is `entry_kinds_differ`, at `plain`, set in § 4.6 step 5 after `not_on_every_host` and before `per_host_content`. A host whose entry is not offered is present and contributes its include, which decides a default only on a path where no entry is offered. Entries are compared by the one field that decides what ships (an offered entry's key, a key whose bytes no input held, a link's target, a withheld row's `payload_redaction` with its cause), never by timestamps, provenance or decision fields, and the timestamps are not kept per host. A path where no entry is offered keeps one entry per compared value, with its hosts. The fleet's payload store is filled from the first host in hostname order that holds the bytes.
53. **The rules that carry out decisions 37, 40 and 41 are accepted as written**, §§ 6.8, 6.13, 7 and 9.2 (Mark Russell, 2026-11-29). A SELinux file-context rule that hosts set differently takes the reason `value_differs_across_hosts`, set first in § 4.6 step 5, before `not_on_every_host`; its `warn` level and `ItemId::FcontextRule` are decision 43's. A value option's `hash` is the SHA-256 of the JSON serialization of the stored value, which for a default target is the complete `TargetUnit`, and the option's `value` is display text derived from the name. A fleet keeps its values in `units.default_target.values` and `kernel_boot.tuned_values`. `ItemId::TunedSelection` names no profile. A fleet machine-state row sends `hosts`, meaning presence, and `absent_hosts`, and the confirmation names as sharing the value only the hosts in `hosts` that are not in `unread_hosts`.
54. **Task 1 lands as three branches, joined by one internal conversion that the third removes**, § 17 (Mark Russell, 2026-11-29). As one branch, task 1 is about 1,270 constructor lines, about 60 match sites, the TypeScript type and 21 fixture files, too large to review with care. It lands as 1a, the core types alone; 1b, the row types, their readers, the snapshot validation that reads them (§ 7.1 rules 2, 3, 8 and 10), every operator disposition write (§ 3.2 rule 10), the wire format, schema 35 and the fixtures, so every behavior change of task 1 is in 1b; and 1c, every remaining constructor rewritten to the value it already builds. Between 1b and 1c, a constructor not yet rewritten still builds `FindingKind` and converts it with one `From<FindingKind> for Disposition`. The conversion is internal code only. From 1b on, `FindingKind` has no serde derive, so it is never a snapshot load path, never on the wire and never a compatibility shim, and a schema-34 snapshot is refused from 1b on. 1c deletes the conversion and `FindingKind`, and landing 1 does not end while either remains. This is the one exception to decision 31's no-adapter rule, allowed because it never outlives landing 1 and is never a format. Rejected: one branch for task 1, whose review is too large to read with care. Rejected: a read view from `Disposition` back to `FindingKind`, which has no form for a locked row.
55. **The `nsswitch.conf` lookup-order check may be recorded as owed in the release report when no directory-joined host exists**, §§ 12.5 and 16 (Mark Russell, 2026-11-29). The check confirms decision 16's rationale and changes no rule: § 6.10's no-creation rule does not depend on it. The release run makes it where a host joined to a directory is available. Where none is, the release report lists it as owed, and the tag does not wait for it. Rejected: holding the tag until a joined host is set up, which delays the release for a result that cannot change what the release builds.
56. **Turning a repo back on restores the package selection it had when it was turned off**, § 9.1 (Mark Russell, 2026-11-30). An exclude of a repo remembers each package its cascade reaches with that package's disposition just before the op, and the next include of the repo sets each one back, reason and `edited` included, instead of including every member. A second exclude while the first is still in effect keeps the first memory. A package whose disposition changed while the repo was off keeps the change, detected by comparing its disposition with the one the exclude left, not by marking it from each op that can reach it; a package remembered as included at `warn` is not restored to included, but stays excluded and is listed, as decision 33 has every cascade do; a repo with no memory includes every member, as today (changed 2026-12-29: it returns each to the scan's default, § 9.1). The memory is read from the active timeline as the projection replays it, never stored, so undo, redo, reset and resume need no rule of their own. This carries out the restore Mark Russell set on 2026-11-18: each package returns to the state it had immediately before the repo was turned off, the operator's own choices included. Rejected: restoring to the opened snapshot's dispositions, which loses the choices the operator made before the exclude. Rejected: a memory kept in the session, which undo, reset and the autosave would each have to keep in step.
57. **An incompatible unit keeps its entry in the enabled inventory**, § 6.5 (Mark Russell, 2026-11-30). A host whose `dnf-makecache.timer` is enabled by preset reaches the fleet with an inventory entry, so it casts its preset vote under § 6.4: two hosts that disable the timer and one stock host give disabled on 3 of 3, an included row. The unit still never counts as enabled when deciding which packages to carry, because the package-owner rule filters `INCOMPATIBLE_SERVICES`. Rejected: removing the entry from the inventory, under which a stock host casts no vote and the same fleet gives `not_on_every_host` and an excluded row.
58. **A fleet's pinned ids are protected against automatic allocation for image delivery only**, § 6.10 (Mark Russell, 2026-12-01). Under image delivery the Containerfile creates every account the build creates, system accounts and local users and their groups, in one phase before the packages section, ordered per namespace: groups with a fixed gid, the other groups, users with a fixed uid, the unpinned users. Group-before-user dependencies hold, and an unpinned account gets no fixed-id argument. Under provisioning delivery (kickstart, blueprint) the fixed ids are written but inspectah promises no creation order, because the installer decides it (osbuild, for example, creates blueprint users in name order), so a provisioning-created account at a fixed id can collide with one the installer allocates, and the account notice says so. Rejected: holding pinned ids with temporary placeholder accounts during automatic allocation, because placeholders were released before packages install, could not order blueprint users, and cleanup could remove a real account of the same name.
59. **Ownership and mode follow the selected variant**, § 6.10 (Mark Russell, 2026-12-01). When a fleet file has variants, the owner, group and mode the image carries are those recorded by the hosts holding the variant that ends up selected, not the overall winner's. At merge they are settled per variant, over that variant's holders only, by the rule the spec already uses for the whole path, and stored with the variant. Refine's export, and the Containerfile and tarball it writes, read the selected variant's. A variant created by `EditVariant` takes the ownership and mode of the variant it was edited from. An advisory when the selected variant's ownership or mode differs from the default winner's is optional. A Gate B check confirms that on ostree and image mode an `/etc` file whose only change is ownership or mode counts as modified (§ 12.5). Rejected: carrying the overall winner's ownership and mode with every variant, which ships a variant under metadata its holders never recorded.

## 16. Open questions

1. **Per-host identifiers in a fleet snapshot** (§ 6.9). Answered: acceptable, on the conditions § 6.9 states. The fallback of § 14 stays recorded in case a later ruling differs.
2. **A machine-identity file not on every host** (§ 6.9). Answered: in a fleet every member that names the machine is at `warn` (decision 37).
3. **The id collision rule** (§ 6.10). Answered: accepted as written (decision 38).
4. **An account's `declared_by` when hosts disagree** (§ 6.10). Answered: accepted as written (decision 51).
5. **Which carriable members name the machine** (§ 6.9). Answered: decision 49.
6. **The real-host checks of § 12.5.** The `dnf-makecache.timer` preset is a gate before § 6.5 is built. The `nsswitch.conf` lookup order is made in the release run where a directory-joined host exists, and recorded as owed in the release report where none does (decision 55). The others are verified in the release run or before the task that relies on them.
7. **A threshold for § 4.4.** The every-host rule lets one host veto. Whether a large fleet needs "all but k" is left until there is fleet data (§ 14).
8. **Three author's calls: a reason, placeholders and an acknowledgement.** The `needs_review` reason and its causes (§ 4.5): answered (decision 42). Placeholders numbered within each stored text (§ 6.2): answered (decision 39). An acknowledgement carried by edit and discard (§ 9.1): answered (decision 47).
9. **Unmanaged entries that are not offered** (§ 6.2). A path where some entries are offered and others not: answered, excluded by default (decision 48). The author's calls that carry it out: answered, accepted as written (decision 52).
10. **Fleet unmanaged payloads in this release** (§ 6.2, § 17). Answered: carried (decision 35).
11. **The author's calls that carry out decisions 37, 40 and 41.** Answered: the reason's `warn` level and `ItemId::FcontextRule` by decision 43, and the rest accepted as written (decision 53).

## 17. Size

**XL: about 37 tasks in three landings, one prerequisite, now met, and two gates.** This is larger than the earlier estimate of 14 to 18 for convergence, which was made before the defaults model, the vocabulary change and the single-host half were in it. Of the 37, 12 are mainly web work (tasks 9 to 13, 30 to 35 and 37), and tasks 4 and 36 are half web; a web consult's count of 15 to 17 web tasks split DTOs and their fixtures into separate tasks, which decision 25 keeps together.

**The three landings are stages of one release** (Mark Russell, 2026-11-29). No tag is cut between them, and fleet behavior may be wrong for a user between stages; it is right at the end of landing 3. A repo constraint holds throughout: every commit passes the pre-commit gate, which runs fmt, clippy and the workspace tests, so each landing, and each task in it, compiles and passes the workspace suite.

**Prerequisite.** The unmanaged-file hash fix (decision 32), as its own change. Met: landed on 2026-11-29 as `5c9ffec8` to `ce58af0a`, with schema 34.

**Gate A.** The preset of `dnf-makecache.timer` on RHEL 9 and RHEL 10 (§ 12.5), before task 7.

**Landing 1: vocabulary and single-host defaults. Schema 35.** After it, a scan tarball equals an untouched refine export of it. Fleet snapshots keep refine's passes, rewritten onto the new types (decision 31).

1. **Core types:** `Disposition` with `edited`, `DefaultReason`, `LockReason`, the two advisory sets, the bucket function, the helpers of § 3.2 rule 10, strict field checks; `locked`, `attention_reason`, `shadow_rationale` and `grub_defaults` removed; schema 35; fixture churn. It lands as three branches, 1a to 1c (decision 54).
2. **Validation:** a test per rule of § 7.1's table, its single-host rules, on the new types, and the own-repo and preserved-subscription round trips. The restatement of rules 2, 3 and 8 and the class-row recognizer land in task 1b, because the walker cannot recognize a schema-35 class row without them (decision 54).
3. **Unit advisories:** the collector's typed facts, the core function, the plan's advisories and `unit_row_advisories` (§ 3.4).
4. **Catalog:** the English catalog, the lookups in Rust and TypeScript, the formatting rules, and the key, field and rendering tests (§ 3.5).
5. **Reports:** the HTML report and the audit markdown read labels from the catalog; a full shadow is shown as a carried file with its advisory.
6. **The classifier moves** to pipeline with its triage types; refine builds its display types from the result (§ 4.2).
7. **The defaults module:** tables and rules in core; `decide_host` in `finish_scan`; collectors stop deciding; the rows of § 5.1, `needs_review` included; the generated-timer reconciliation moved to pipeline and run in `finish_scan`; `base_image_only` entries informational; the bundling boundary test.
8. **Refine load and locks:** single-host default passes and the disposition patch removed; fleet passes kept on the new types; `clamp_locked_items` removed and the projection's cascades writing their reasons (§ 4.2); `check_locks` at load, resume and export; every op on a locked row refused; cascades skip locked rows; the merge-hostile normalizer deleted and the collector test added.
9. **The acknowledgement:** the request field on `SetInclude`, `SelectVariant`, `EditVariant` and `DiscardVariant`, the server's refusal, every row of § 9.1's request table, cascades and group switches that skip `warn` rows, a repo turned back on restoring the selection its exclude remembered through that include path (decision 56), the batch endpoint refusing `include: true` with the sidebar menu offering "Exclude all" only and its include shortcut removed (decision 46), `/api/op` refusing a `Batch` entry and every server-built batch checked op by op, live and on replay, "Reset to All" removed from the unmanaged-file list and its per-directory switch kept on a single host only (decision 50), and the UI's confirmation sending it, for machine state and `unknown_provenance` packages (§ 9.1).
10. **Single-host DTOs and types** for every family in § 9.2's table, the generated-timer and account rows included, with their recorded fixtures; the aggregate handlers read the new disposition into the old aggregate DTO's fields so they compile: `include` from `is_included()`, `locked` from the `Locked` variant, `attention_reason` empty. This is a direct read, not an adapter layer, and landing 2 removes it with the old fields.
11. **The shared disposition control** in `DecisionItem`, the package list, the unit rows, `MachineStateGroup` and `ContextItem`.
12. **Single-host counts:** `stats` from core, the TypeScript bucket function with the shared fixture test, and the Export dialog's text.
13. **Single-host tests:** the fixture round-trip test, the single-host parity test over § 12.2's manifest, Vitest and Playwright for the flows touched.
14. **Changelog and docs** for landing 1.

**Landing 2: the fleet and its row. Schema 36.** After it, an aggregate tarball equals an untouched refine export of it, and refine shows a fleet through the new aggregate row and counts (decision 31). The variant view, the sidebar and the machine-state and account views are still the old ones until landing 3.

15. **`MergedFacts`:** the merge returns facts; every `set_include` removed; the included-on, edited-on, explicit-on and reason tallies; each host's command line.
16. **Presence:** § 6.1's table, with unread copies present and no-payload rows kept out of variants.
17. **Payload groups for every kind,** the tuned profile, the default target and file-context rules included, with the value lists of the default target and the tuned profile (§ 7); placeholders numbered within each stored text in the redaction pass; repo files as a variant kind with `ItemId::RepoFile`; unmanaged observations kept one entry per value of the fields that decide what ships, and § 6.8's payloads compared without their decision fields (§ 6.2, § 6.8); ties by hash.
18. **`decide_fleet`:** § 4.6's order and its reason table, `value_differs_across_hosts` and `entry_kinds_differ` included, host agreement with `edited`, the context rules and `stock_tuned_profile` run again, the generated-timer reconciliation; the precedence test.
19. **Packages:** the explicit-on-some row, the unit-owner rule and `unit_owner_held`, the fleet not-carried notice and its parity case.
20. **Units:** the most prevalent state and its tie rules; § 6.5 in a fleet; state rows that follow their package.
21. **Kernel arguments** one by one in `decide_fleet`, a bare flag kept apart from an empty assignment; the `/etc/hosts` list removed.
22. **Ownership:** `paths`, accounts with the collision rule, `tmpfiles_accounts` and `/var` directories merged by § 6.10.
23. **Directory accounts** on every path that creates an account: the users union, the resolver's order, provisioning and image delivery.
24. **Machine state in a fleet:** the class-path carve-out, the names-the-machine property, `warn` for every member that names the machine and the level function that reads it (decision 37), the three rows of § 6.9, § 7.1's fleet rules and the path-wide lock check.
25. **Host provenance** records.
26. **The aggregate command** calls `decide_fleet` on both of its output paths; refine's fleet passes removed; the fleet parity test.
27. **Fleet payloads in the aggregate command:** reading each input's `unmanaged/` with its snapshot, the digest check and its warning, the held-bytes fact, the store under `aggregate/unmanaged/`, the one function that stages a fleet's `unmanaged/` from the store, and `payload_not_in_inputs` in `unmanaged_file_withheld` (§ 6.2). New work: nothing reads an input's payloads today.
28. **Fleet payloads in refine's export:** staging `unmanaged/` through task 27's function in place of extraction for a fleet, carrying the store, refusing a missing or mismatched store entry, and the refined-tarball regression of § 12.1.
29. **Notices and reports:** the accounts listing with its consequence text, the host-changes notice, and ownership advisories in the audit report, the Containerfile and the CLI.
30. **Aggregate DTOs:** the disposition, level and advisories, the prevalence contract, typed metadata and payloads, `stats`, the deprecated fields removed, the tuned profile's counts from the merged facts, and new rows for the default target and file-context rules with their counts, hosts and advisories (§ 9.2), with their fixtures recorded and round-trip tested.
31. **The aggregate row and the fleet package list** on the shared control; n/N, included-on and edited-on; the switch read from the disposition alone.
32. **Fleet counts:** the toolbar, the Export dialog and the in-list rollups on `stats` and the bucket function; the export-dialog count bug closed.

**Landing 3: the remaining shared pieces.**

33. **The variant view:** the option contract of § 9.2, with counts and hosts on the existing select and diff, an unmanaged row's `unshipped` hosts, the repo-file picker and its diff, the read-only unit-state and kernel-argument lists, and the tuned profile, default target and file-context rows with their counts, hosts and advisories.
34. **The sidebar** on the groups endpoint with the registry ids; the banner's own fix.
35. **Machine-state rows and the accounts list** in the fleet view, with `MachineStateRowDto`'s new fields, `prevalence`, `hosts` and `absent_hosts` included, the confirmation naming those hosts with unread copies kept apart from the hosts that share the value, and the `users_groups` section, with their fixtures recorded and round-trip tested, one of them a three-host identity row with a captured value, a failed read and a host without the file.
36. **Value choices and the file-context switch** (decisions 40 and 41): `SelectVariant` on `TunedSelection` and `DefaultTarget`, with its validation, its projection state and the materialization that writes the complete selected value, a default target's whole `TargetUnit`; `TunedSelection` without a profile; the value option's `hash` over the stored value and its display `value`; `ItemId::FcontextRule` with `SetInclude` at `warn`, its acknowledgement and the confirmation that names each value's hosts (decision 43), for `Label`, `Unlabel` and `Equivalence` rules only, with an `Unparsed` line read-only and a `SetInclude` naming one refused; the variant view on the two value rows with the switch-off line and the row-named radio groups; the tests of § 12.1 for § 6.8.
37. **Fleet tests and docs:** the remaining aggregate fixtures, the vacuous tests fixed, Playwright and the accessibility pass for the fleet flows; changelog and docs.

**Gate B.** The release run (§ 12.4).
