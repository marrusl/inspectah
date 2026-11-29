# Aggregate Contract Convergence

## Metadata

| Field | Value |
|---|---|
| Date | 2026-11-29 |
| Status | Proposed. Ready for review. The decisions taken while drafting are in § 15; what is still open is in § 16. |
| Release | 0.9.1-beta.1. This spec defines and gates the tag; nothing else holds it (Mark Russell, 2026-11-25). |
| Scope | One vocabulary for a row's disposition, its reason and its advisories, across single host and fleet. One defaults module: rules in core, two passes in pipeline, none in refine. The single-host defaults that move from refine into the scan. The fleet's merge rules: presence, variants and winners, packages, units, kernel arguments, `/etc/hosts`, machine state, ownership and host provenance. The aggregate web DTOs, counts and the shared UI pieces. Notices, reports, tests and the release run. |
| Decisions it implements | The aggregate defaults model (Mark Russell, 2026-11-24 and 2026-11-25). "Explicit on every host" for packages (Mark Russell, 2026-11-24). Packages that own an enabled unit are carried, and the not-carried notice (Mark Russell, 2026-11-21). Fleet ownership resolved across the hosts holding the winning variant (Mark Russell, 2026-11-25). Refine's defaults are right and the scan moves onto them (Mark Russell, 2026-11-05 and 2026-11-11). The acceptance cases (Mark Russell, 2026-11-23). The 28 decisions in § 15 (Mark Russell, 2026-11-28 and 2026-11-29). |
| Backlog items | Closes `inspectah-fleet-config-with-variants-is-excluded-by-default`, `inspectah-advisory-vocabulary-unification`, `inspectah-scan-tarball-and-refine-export-disagree-on-defaults`, `inspectah-aggregate-carries-no-hostname-provenance`, `inspectah-aggregate-banner-says-all-reviewed-on-a-section-with-none`, `inspectah-aggregate-export-dialog-config-excluded-count-is-zero`, `inspectah-cross-tree-symlink-placeholders-count-as-payload-votes-in-fleet-merge` and `inspectah-vacuous-aggregate-section-tests`. Leaves `inspectah-systemd-unit-advisory-sentences-read-as-containerfile-comments-with-no-stated-action` open; a headline added there uses § 3's vocabulary. |
| Inputs | A code analysis, 2026-11-24. The carried-file ownership spec, § 6 (`process-docs/specs/implemented/2026-11-25-carried-file-ownership.md`). The machine-state class spec (`process-docs/specs/proposed/2026-11-21-machine-state-class.md`). The unified systemd units spec (`process-docs/specs/implemented/2026-11-13-unified-systemd-units.md`). A product consult and a UX consult on the choice between an advisory and a reason, 2026-11-29: their shared rule is § 3.7. A bootc consult, a security consult, a product consult and a UX consult on accounts whose ids differ across hosts, 2026-11-29: decisions 16, 18 and 19. The bootc consult read bootc `main` at `f6f639e2`, two open bootc pull requests (2586 at `df58b007`, 2384 at `6ea15fef`) and the systemd `v252` man sources. |
| Verified | Code citations read at `7f7c0ebf` (2026-11-28 and 2026-11-29), schema 33. Line numbers are a convenience; the symbol name is the identifier. Nothing was built or run for this spec. Claims marked *inferred* were reasoned, not read. |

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
- **One fleet rule for defaults.** A row is included by default only when every host has it and every host included it (§ 4.4). Among variants, the most prevalent wins (§ 6.2).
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
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Disposition {
    /// A decision is offered on this row. `include` is the answer in force.
    Decided {
        include: bool,
        /// Why the default is what it is, when a rule set it (§ 4).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<DefaultReason>,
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
| `Actionable { include }` | `Decided { include, reason: None }` |
| `MachineState { member, include }` | `Decided { include, reason: Some(DefaultReason::MachineState { member }) }` |
| Any row with `locked: true` | `Locked { reason }` |
| `Advisory { advisory_type, rationale }` | `Informational { advisory: Some(..) }` |
| `Inventory` | `Informational { advisory: None }` |

Rules:

1. A machine-state row is a decided row whose default has a reason. The reason holds a `CarriableMember`, as the variant does today, so a credential still cannot be written as a disposition. Withheld members keep their own row type with no include (`WithheldConfigEntry`, `WithheldUnmanagedEntry`) and are not dispositions.
2. **Three override levels** (Mark Russell, 2026-11-29). `plain`: one edit includes the row. `warn`: one edit behind a confirmation. `locked`: not offered. A decided row's level is `plain` or `warn` and is read from its reason, as it is read from the member today (`CarriableMember::override_level`); a row with no reason is `plain`. `locked` is its own disposition, so a row that is both locked and included cannot be written. Today a runtime check prevents that state (`clamp_locked_items`, `crates/refine/src/session.rs`).
3. **The bar for `Locked`:** the item is known to be present, and inspectah is certain it is wrong for the target. Anything short of certain is `warn`. An item with nothing to ship (a withheld credential) is not locked; it has no disposition.
4. `DefaultReason` and `LockReason` are separate types, so a reason cannot sit on the wrong disposition. § 4 lists both.
5. The `locked: bool` and `attention_reason: Option<String>` fields on rows are removed (§ 7). The disposition says whether the operator can change a row, and its typed reason says why, with the sentence in the catalog (§ 3.5).
6. `Informational` does not mean "not in the image". A configuration row that is a repo file or a unit drop-in is informational because another section's row decides it (`shadowed_by`).
7. The helpers `included()`, `excluded()`, `from_bool()`, `is_included()` and `with_include()` keep their names and meanings. At `7f7c0ebf` about 1,270 lines call the three constructors and about 500 call `is_included()`; about 60 lines in about 20 files match a variant by name, with 8 more in TypeScript, and those are rewritten.

### 3.3 Buckets

A count has three buckets, and they are read from the type:

| Bucket | Meaning | Disposition |
|---|---|---|
| `included` | In the image | `Decided { include: true, .. }` |
| `excluded` | Left out of the image | `Decided { include: false, .. }`, `Locked { .. }` |
| `informational` | This row was never a candidate for the image, or another row decides it | `Informational { .. }` |

- One function in core maps a disposition to its bucket, with an exhaustive match. Single-host counts and aggregate counts both use it. No surface computes a bucket as a remainder (§ 9).
- `SectionStats.advisory` is renamed `informational`.
- `excluded` no longer means "the operator excluded it". Fleet defaults exclude rows by rule; the reason on the row says which rule.
- A locked row counts as `excluded`: to the operator it is something left out of the image. The row shows that it cannot be changed, and why.
- A machine-state row counts by its `include`, in the list that shows it. The Configuration section keeps counting its machine-state list apart from its decision list.
- `AggregateSummary.informational_variant_count` is renamed or removed in § 9, so that "informational" has one meaning.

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
}
```

1. **A report advisory is stored.** It is today's `Advisory` payload, unchanged, and it can only be written inside `Informational`. "Content not captured" on an included row is therefore not a value the type can hold.
2. **A carry advisory is computed, not stored.** It is derived by one core function from facts the row already holds: for `FullShadow`, the drop-in's `shadow_type`. Nothing is written to the snapshot for it, so there is no second copy that could disagree with the fact, and nothing to write wrongly. `SystemdDropIn.shadow_rationale` is removed; its sentence was the same for every row and moves to the catalog (§ 3.5).
3. **A row can have more than one carry advisory.** § 6 adds the fleet ones (a winning variant held by fewer than half the hosts, a tie, hosts that disagree on ownership). The decided model calls those "flags"; in this spec and on every surface they are advisories, so there is one word.
4. **The two sets share one list of wire names and one label lookup**, so every surface shows a single list headed "Advisories".
5. Moving a type from one set to the other is a code change that has to be made on purpose.

The sentences stored today in `rationale` stay as stored English text. Converting them to typed data is translation work and is a non-goal here (§ 13).

### 3.5 Labels

**The snapshot and the refine API carry stable keys and typed data, never display text. Each surface turns a key into text from an English catalog keyed by the wire name** (Mark Russell, 2026-11-29). Translating the interface is a mid-term goal (Mark Russell, 2026-11-29); adding a language then means adding a catalog, and nothing in the snapshot or the API changes.

- The wire name (`cross_tree_symlink`, `full_shadow`) is the key.
- The HTML report, the audit markdown and the refine UI read the label from the catalog. The API sends no label. `advisory_type_str` as a display path and `ADVISORY_TYPE_LABELS` as a hand-kept map both go.
- A test fails when a wire name has no catalog entry.
- The audit markdown gains the type label on every advisory line, the `/var` and full-shadow ones included.
- New text this spec adds (default reasons, § 4; carry advisories, § 6) is typed data with catalog sentences from the start.

Whether the catalog is one file that the Rust build embeds and the UI build imports, or two files held equal by a test, is left to the plan.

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
| Collectors (`crates/collect`) | Every admitted config is included (`ConfigCollector::admit`); a machine-state path is excluded; a runtime updater unit is excluded (`apply_runtime_updater_default`) |
| `finish_scan` (`crates/pipeline/src/orchestrate.rs`) | Auto packages nothing included needs are excluded (`apply_scan_package_defaults`) |
| The merge (`crates/core/src/aggregate/merge.rs`) | Every merged row is set included, then every row with `count < total` is excluded (`narrow_non_universal`); 51 lines call `set_include` or `with_include`, tests included. A merged runtime updater row is excluded (`apply_runtime_updater_default`, called from `merge_service_sections`). |
| `load_for_refine` (`crates/refine/src/normalize.rs`) | `normalize_incompatible_services`, `normalize_merge_hostile_configs` |
| `RefineSession::new` (`crates/refine/src/session.rs`) | `normalize_config_defaults`, `normalize_inspectah_repo_files`, `normalize_package_defaults`, `normalize_language_env_defaults`, on every load, single host and aggregate alike |

The aggregate command renders the merged snapshot directly (`crates/cli/src/commands/aggregate.rs`) and never runs the last two rows, so a fleet tarball and an untouched refine export of it can differ, as a scan tarball and its export can.

Crates depend in one direction: core, collect, pipeline, refine, web, cli. The package default asks which repo files the export stages (`InstallRepos::of`, `route_for`, `default_carried_unit_owners`, all in `crates/pipeline/src/render/`), and the classifier that drives the package and config defaults is in refine (`crates/refine/src/classify.rs`, about 735 lines without tests).

### 4.2 After

**Core holds the tables, the reason types and each rule. Pipeline runs the two passes that apply them. Nothing else decides a default** (Mark Russell, 2026-11-29; classification lives in scan and the aggregate subcommand, and refine applies only user edits, Mark Russell, 2026-11-24).

- `inspectah_core::defaults` holds the incompatible-services and runtime-updater lists (moved from `baseline.rs`), `DefaultReason`, `LockReason`, and each rule as a function from a row's facts to a disposition. The machine-state table stays in `machine_state.rs` beside it. The merge-hostile list is deleted (§ 5.3).
- Pipeline holds `decide_host`, which `finish_scan` calls, and `decide_fleet`, which the aggregate command calls. `finish_scan` already has the property this needs: the scan command and `run_pipeline` both call it, and nothing after it writes the snapshot.
- The classifier moves from refine to pipeline. Refine keeps the display types it shows triage with and reads the classifier's result; it does not act on it.
- Collectors record facts and write no default. A collector that sets a default today (the runtime updater) stops, and the rule runs in `decide_host`.
- **The merge records facts and decides nothing.** `merge_snapshots` returns `MergedFacts`, a type that is not a snapshot and cannot be rendered or serialized as one. `decide_fleet` is the only function that turns it into an `InspectionSnapshot`. A caller therefore cannot render or write a merged snapshot that no pass has decided. Every `set_include` in `merge.rs` goes, and with it `AggregateMergeable::set_include`, `narrow_non_universal` and the merge's call to `apply_runtime_updater_default`.
- **Refine calls neither pass.** A test fails when `crates/refine` or `crates/web` names `decide_host` or `decide_fleet`. The crate graph does not enforce this, because refine depends on pipeline.

### 4.3 Three groups of rule

| Group | What the rule reads | Scan | Fleet |
|---|---|---|---|
| Host fact | Something true of one host: a file's kind, a confidence, an operator's edit in a refined tarball | `decide_host` | Not run again. Combined by § 4.4. |
| Context | What else is in the image: which packages are included, which repo files are staged | `decide_host` | `decide_fleet` runs it again on the merged data |
| Fleet-only | Counts across hosts | Not run | `decide_fleet` |

A rule keyed on a name or a path alone (a runtime updater, a machine-state path, an incompatible service) gives every host the same answer, so hosts cannot disagree on it. It runs in both passes.

### 4.4 Combining host defaults

**A fleet row is included by default only when every host has it and every host included it** (Mark Russell, 2026-11-29).

- "Every host has it" is the presence rule (§ 6.1).
- **A host that is present and made no decision does not veto** (Mark Russell, 2026-11-29). A host holding the vendor default has no row for the path, and a host whose copy could not be read has an informational one. "Every host included it" counts only the hosts that hold a decided row. The merged row records how many hosts had no decision, and refine shows it.
- "Every host included it" reads the disposition each host's snapshot carries, whoever set it: the scan's default or an operator's edit in a refined tarball.
- The merged row records how many of the hosts that have it included it. Refine shows both counts ("on 20/20, included on 15").
- The package rule "explicit on every host" (Mark Russell, 2026-11-24) is this rule: a package that is not explicit on a host is excluded there.
- A row locked on any host is locked in the fleet. Lock rules are keyed on a name or a path, so in practice every host agrees.
- **Which reason the fleet row carries** (*author's call*). When every host that excluded the row gave the same reason, the fleet row carries that reason. Otherwise it carries `not_included_on_every_host`. The merge records how many hosts gave each reason, so refine can show them.
- **Only host-fact defaults and operator edits are combined this way.** A host's context-rule result is not carried into the fleet. The context rules run again on the merged data (§ 4.6).

### 4.5 Reasons

Every default that is not "included" writes its reason on the row (Mark Russell, 2026-11-24). A reason is typed data. Its sentence is in the catalog (§ 3.5), and any count it mentions is read from the row.

The levels below are confirmed (Mark Russell, 2026-11-29).

| `DefaultReason` | Group | Applies to | Level |
|---|---|---|---|
| `machine_state { member }` | Name | A carriable class path | `plain` or `warn` by member, as today |
| `runtime_updater` | Name | A unit that updates packages in place | `plain`, as today |
| `removed_package_leftover { package }` | Host fact | An Orphaned config (§ 3.7) | `plain` |
| `low_confidence` | Host fact | A language environment below high confidence | `plain` |
| `installer_default` | Host fact | An anaconda default package | `plain` |
| `unknown_provenance` | Host fact | A package with no known source | `warn` |
| `installed_with { parents }` | Context | A package that is not explicit | `plain` |
| `not_needed` | Context | An auto package nothing included pulls in | `plain` |
| Fleet reasons | Fleet-only | § 6.13 | § 6.13 |

| `LockReason` | Applies to |
|---|---|
| `incompatible_service` | § 6.5 |
| `inspectah_own_repo` | inspectah's own COPR repo file, as a config row and as a repo file |
| `installer_platform` | An anaconda platform package, as today (`is_platform_plumbing`) |

A row has at most one reason. When more than one rule matches, a lock wins, then the first match in the order of the tables above.

### 4.6 The order of rules in the fleet pass

`decide_fleet` applies its rules in this order, and a later step may change what an earlier one set:

1. **Locks** keyed on a name or a path (§ 4.5, § 6.5), and machine state (§ 6.9).
2. **Presence** (§ 6.1).
3. **The winner** among variants or payloads, and the per-host content rule (§ 6.2, § 6.8).
4. **Host defaults combined** (§ 4.4).
5. **Context rules**, on the merged data: the package rules of § 6.3 and the install route. A context rule may include a row that step 4 excluded (a package that owns an enabled unit) or exclude one it included (an auto package nothing included pulls in).

For packages, step 4 reads the fact each host recorded (explicit or not), not the `installed_with` exclusion a host's own context rule wrote.

## 5. Single-host defaults at scan

The single-host half is specified here and lands first (§ 17), so that the fleet pass is built on the module the scan already uses.

### 5.1 What moves

Every default in the last two rows of § 4.1's table moves into `decide_host`. `load_for_refine` and `RefineSession::new` then run no default pass, for a single host or an aggregate. The lines that clear `leaf_packages` on an aggregate and the two prevalence gates (`agg.count < agg.total` in `normalize_package_defaults` and `normalize_config_defaults`) are deleted with them; § 6 replaces what they did.

| Today, in refine | After, in `decide_host` |
|---|---|
| Incompatible service excluded and locked | § 6.5 |
| inspectah's own COPR repo file excluded and locked | `Locked { inspectah_own_repo }` |
| Orphaned config excluded | `Decided { include: false, removed_package_leftover }` (Mark Russell, 2026-11-29) |
| A package that is not a leaf excluded | `installed_with` |
| A package of unknown provenance excluded | `unknown_provenance` |
| Anaconda platform package excluded and locked | `Locked { installer_platform }` |
| Anaconda installer-default package excluded | `installer_default` |
| Anaconda package promoted by a service or config signal, or ambiguous: included | Included, no reason |
| A package that owns a unit enabled on the host included | Included, no reason (Mark Russell, 2026-11-21) |
| Language environment at medium, low or unknown confidence excluded | `low_confidence` |

Unchanged by the move: a config with an unresolved redaction hint is classed "investigate" and stays included by default.

### 5.2 What stays in refine

A repo-less package that needs an upload is excluded by refine and resolved there, because only refine can take the upload (Mark Russell, 2026-11-05). It is the one default refine still applies, and the one permitted difference in § 12's parity test.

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

`normalize_config_defaults` excludes configs of kind `RpmOwnedDefault` and `BaselineMatch`. No collector emits either kind at `7f7c0ebf`: an unmodified RPM config is skipped before it is read, and nothing constructs `BaselineMatch` outside tests. The rule is deleted with the normalizer. A fleet learns that a host holds a vendor default without any new row (§ 6.1), so a single host still shows none.

## 6. Fleet merge rules

The merge records the facts below. `decide_fleet` applies the rules. Where a subsection restates a decision taken before this spec, the record gives its date.

### 6.1 Presence

- **An item is present on a host when it exists there at all, with any content.** Defaults include only what is on every host (Mark Russell, 2026-11-24). A row present on fewer hosts is excluded with the reason `not_on_every_host`, and shows n/N.
- **A host whose copy could not be read is present** (decision 12). It holds no variant. The row has the advisory `content_not_read`, with the number of such hosts. When no host's copy could be read, the row stays informational with "content not captured".
- **A host holding the vendor default is present** (decision 14). It holds the variant "vendor default", which has no content. Hosts on different package versions hold the same variant. The merge asks this only for paths that have a row on at least one host, in one pass over each host's `rpm.file_ownership`, and builds no index of the whole list: that list holds every file of every package on the host. This is the author's call, and the cost it avoids is expected, not measured.
- **A row with no payload never votes for content.** A cross-tree symlink placeholder and an uncaptured file are informational (§ 3.2) and are kept out of every content variant. Today the placeholder counts as a vote and hashes like an empty file, because `content_captured()` is false only for `ContentNotCaptured` (read at `7f7c0ebf`). Tested in both hostname orders. Closes `inspectah-cross-tree-symlink-placeholders-count-as-payload-votes-in-fleet-merge`.

### 6.2 Variants and the winner

- **Variant identity** is SHA-256 over the stored content, byte for byte (Mark Russell, 2026-11-24; decision 11). The merge warns when its inputs differ in redaction state.
- **Every path gets a winner and per-variant counts**, whatever its presence (decision 10). Presence gates only the default.
- **The winner is the most prevalent variant. A tie breaks by content hash order** (Mark Russell, 2026-11-24).
- **A tie is shown as a tie**: the advisory `tied_winner`, rendered as "A selected by rule, tied 4/4 with B" (Mark Russell, 2026-11-25).
- **A winner held by fewer than half the hosts** has the advisory `minority_winner` (Mark Russell, 2026-11-24).
- **Per-host content.** When a path is on every host, the fleet has at least 3 hosts, and the winning variant is held by one host, the row is excluded with the reason `per_host_content`, "every host has different content, likely per-host" (Mark Russell, 2026-11-24). This replaces an exclusion list: static NetworkManager and ifcfg files, host certificates at fixed paths, and configs with the host's name in them all meet it.
- **When the vendor default wins**, the fleet carries nothing for the path. The row is excluded with the reason `vendor_default_prevails`. Selecting another variant includes the row with that variant's content.
- **One disposition per path.** Selecting a different variant moves the include with it, as it does today (landed 2026-11-25 at `6f042503`; `process-docs/skills/variant-selection-carries-the-include.md`).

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
- **The state row is included by default when the unit will exist in the image:** its owning package is in the image, named or pulled in as a dependency, or its own unit file is carried. This is the "package in the image" reading (Mark Russell, 2026-11-24), and for a unit's state row it takes the place of § 4.4. A unit enabled on 15 of 20 hosts and at a disabled preset on the other 5 is enabled in the fleet. A unit missing from 5 hosts has a package that is not on every host, so the package is excluded and the state row with it.
- **Ties:** enabled beats anything, for working images; disabled beats masked, since a mask could break the hosts that only disabled the unit (Mark Russell, 2026-11-24).
- A unit file or a quadlet is also config, and its content follows § 6.2. *Inferred:* a quadlet's enablement mostly lives in its `[Install]` section, so it follows the content variant.
- The runtime-updater default (`apply_runtime_updater_default`) moves into the passes like every other default (§ 4.2).

### 6.5 Incompatible services

Decision 13. The units are `dnf-makecache.service`, `dnf-makecache.timer` and `packagekit.service` (`INCOMPATIBLE_SERVICES`, read at `7f7c0ebf`).

| Row | Disposition |
|---|---|
| A state row that enables one | `Locked { incompatible_service }` |
| A state row that disables or masks one | An ordinary row, included by default |
| A drop-in for one | An ordinary row |

- The unit does not count as enabled on the host when deciding which packages to carry, as today (`normalize_incompatible_services` removes it from the enabled inventory).
- The rule is keyed on the unit's name, so it runs in both passes and every host agrees.
- **Unverified:** the preset of `dnf-makecache.timer` on RHEL 9 and RHEL 10. The scan records a state row only when a unit differs from its preset, so the preset decides which of these rows exist (§ 12.5).

### 6.6 Kernel arguments

- **Arguments merge one by one.** Each argument is an item, included when it is on every host; a differing value takes the most prevalent (Mark Russell, 2026-11-24). This replaces the pick of one whole command line (`merge_kernelboot_sections`).
- § 6.2's per-host rule applies to an argument's value, so `root=`, `resume=` and `rd.luks.uuid=` do not make every line unique.
- The split between operator arguments and the bootloader's own (`split_operator_kargs`, `is_bootloader_karg`) is unchanged.
- Output stays the kargs.d TOML inspectah writes under `/usr/lib/bootc/kargs.d/`.
- `kernel_boot.grub_defaults` is removed (decision 17).

### 6.7 `/etc/hosts`

`/etc/hosts` is ordinary config: its drift is shown and § 6.2 applies. The kickstart's merged list of every host's added lines goes (`hosts_additions` in `merge_network_sections`, read at `7f7c0ebf`). Per-place differences belong to config management (Mark Russell, 2026-11-24).

### 6.8 Kinds with a payload and no picker

Decision 9. Cron jobs, timers, module streams, version locks, flatpaks and SELinux port labels have one payload per item and no variant picker.

- The most prevalent payload wins, and a tie breaks by a hash of the payload. Today the tie breaks by first hostname (`merge_items`).
- § 6.2's per-host rule and its `minority_winner` and `tied_winner` advisories apply.
- The row shows "k of n hosts have this payload" (the advisory `payload_differs`).
- **Repo files become a variant kind**, with the picker configs have.
- NetworkManager, firewall and kernel-module rows are informational. For them this is display only.

### 6.9 Machine state

Withheld members are unchanged: the scan holds no content for them, on a single host or in a fleet.

A carriable member is kept in a fleet with its content, its variants and their hosts (Mark Russell, 2026-11-29; decision 26). Today the merge drops the content and writes a withheld row (`merge_config_sections`, read at `7f7c0ebf`).

| Carriable member in the fleet | Disposition |
|---|---|
| Same content on every host that has it | `Decided { include: false, machine_state }`. Overridable at the member's own level, as on a single host. |
| Content differs, and the member names the machine | `Locked { machine_identity }`. Each host's value is shown read-only. |
| Content differs, and the member is configuration | `Decided { include: false, machine_state_varies }` with variants as § 6.2. An override picks a variant, behind a confirmation. |

- **Which members name the machine** is a new property of `CarriableMember`. The existing reason (`MachineStateReason`) does not give it: at `7f7c0ebf` it classes syspurpose as host identity. The author's assignment: `hostname`, `iscsi_initiator_name`, `salt_minion_id`, `nvme_host_id` and `ipa_default_conf` name the machine; `syspurpose`, `authselect_switchable` and `grub_tuned` are configuration. `ipa_default_conf` is placed on the cautious side because the file is believed to hold the client's own name; that is recalled, not checked (§ 12.5).
- The fleet rule of § 4.4 still applies: an override is offered where the file is on every host.
- The provisioning steps the class lists are unchanged, and are still counted per step.
- **For the security review, by name:** a fleet snapshot will hold every host's hostname, initiator name, minion id and NVMe ids in one file. The class defines a carriable member as one whose content is safe to hold, and each host's own scan already holds its value. The review is asked whether holding them together changes that.

### 6.10 Ownership

The merge fills the ownership fields the carried-file ownership spec lists in its § 6. Today `merge_ownership_sections` merges `acl` and `capabilities` and leaves `paths`, `users`, `groups` and `tmpfiles_accounts` empty, so a fleet export has no recorded ownership and every carried path takes the unknown-owner fallback (*inferred* from the code, read at `a2a5cba5` by a code analysis).

| Field | Rule |
|---|---|
| `ownership.paths` | Resolved across the hosts that hold the winning variant. Owner and group: the most prevalent pair. Mode: the bitwise AND of those hosts' image modes, each host's clamp applied first (Mark Russell, 2026-11-25). The variant key stays content only. |
| Disagreement | When those hosts disagree on owner or group, the row has the advisory `ownership_differs`. When a host outside the winning pair had a narrower mode, it has `narrower_mode_elsewhere`. The audit report lists both (Mark Russell, 2026-11-25). |
| `Unknown` on some hosts | The hosts that recorded ownership decide; unknown on every host takes the fallback (decision 15). Advisory `ownership_unknown_on_hosts`. |
| `ownership.users`, `ownership.groups` | One entry per account name. Its id is the most prevalent, a tie takes the lowest, and the other ids are recorded with their hosts (decision 18). Advisory `account_id_varies`. |
| An account's `source` | Directory on any host means directory (decision 16). Advisory `account_source_differs`. |
| An account's `declared_by` | The most prevalent declaration. *Author's call, not decided.* |
| `ownership.tmpfiles_accounts` | Follows the winning variant of its fragment. |
| `ownership.acl`, `ownership.capabilities` | Unchanged: the union of `paths`, `gaps` concatenated with each gap's host. |
| `storage.var_directories[].ownership` | The same rule as `ownership.paths`, across the hosts that have the directory. Today the first host in hostname order wins. |
| `users_groups.local_user_delivery` | One value per aggregate, `provisioning` unless edited. Unchanged. |

A host whose `rpm.file_ownership` query failed cannot say whether it holds a vendor default (§ 6.1). The row has the advisory `rpm_ownership_unknown_on_hosts`.

### 6.11 Host provenance

Decision 20. The merge keeps each host's metadata as its own record under the aggregate's metadata: the host's name, how the name was obtained (detected, or set by the override), and the rest of that host's `meta` map as the scan wrote it. The union of every host's `meta` into one map is removed (`merge_snapshots`). A fleet where one host's name came from the override says so for that host.

### 6.12 Users and groups

Unchanged. A fleet keeps today's per-user include and the union of users by name until a users respec decides them (§ 13).

### 6.13 Fleet reasons and advisories

These add to § 4.5's tables. Each is a wire name with a catalog sentence.

| `DefaultReason` | Rule | Level |
|---|---|---|
| `not_on_every_host` | § 6.1 | `plain` |
| `per_host_content` | § 6.2 | `plain` |
| `vendor_default_prevails` | § 6.2 | `plain` |
| `not_included_on_every_host` | § 4.4, when no other reason names why | `plain` |
| `installed_with { parents }` | § 6.3 | `plain` |
| `machine_state { member }` | § 6.9, same content on every host | By member, as on a single host |
| `machine_state_varies { member }` | § 6.9, a configuration member whose content differs | `warn` |

| `LockReason` | Rule |
|---|---|
| `machine_identity { member }` | § 6.9 |

| Carry advisory | Rule |
|---|---|
| `full_shadow` | § 3.6 |
| `tied_winner`, `minority_winner` | § 6.2 |
| `payload_differs` | § 6.8 |
| `content_not_read` | § 6.1 |
| `rpm_ownership_unknown_on_hosts` | § 6.10 |
| `ownership_differs`, `narrower_mode_elsewhere`, `ownership_unknown_on_hosts` | § 6.10 |
| `account_id_varies`, `account_source_differs` | § 6.10 |

Every carry advisory is computed from facts on the merged row (§ 3.4), so the merge stores the facts: per-variant hosts, the included-on count, per-account ids with hosts, and the ownership tallies.

## 7. Snapshot and schema changes

The schema version goes up once per landing that changes a type: **34** with the vocabulary and the single-host defaults, **35** with the fleet facts (§ 17). There is no compatibility with earlier snapshots; the operator re-scans.

| Change | Landing |
|---|---|
| Every row's `disposition` takes § 3.2's wire format | 1 |
| `locked` and `attention_reason` removed from every row type | 1 |
| `SystemdDropIn.shadow_rationale` removed | 1 |
| `kernel_boot.grub_defaults` removed | 1 |
| Aggregate prevalence gains the number of hosts that included the row | 2 |
| Each package gains the number of hosts on which it is explicit | 2 |
| The set of RPM-owned paths under `/etc` that `rpm -Va` reports missing, if the scan does not already keep it | 2 |
| Per-account ids with their hosts; ownership tallies | 2 |
| Per-host metadata records replace the merged `meta` map | 2 |
| Carriable machine-state rows keep content and variants in a fleet | 2 |
| `network.hosts_additions` removed from the merged snapshot | 2 |

The aggregate DTO's deprecated fields go with § 9: `AggregateItem.include`, and the prevalence field the TypeScript types mark deprecated in favour of `triage.prevalence` (`crates/web/ui/src/api/types.ts`, read at `7f7c0ebf`).

## 8. The export

There is no separate export type (decision 24). A refined aggregate is the export tarball: the snapshot, with the operator's edits applied, beside the rendered output.

What that snapshot gives a reader today, stated as fact and with no promise attached:

- Each row is identified by its kind and a natural key: a path, a unit name, or `name.arch` for a package.
- Each content variant carries its hash and the hosts that hold it.
- Each host has its own metadata record (§ 6.11).
- Entries under `/usr` from the unmanaged-file walk survive the merge. § 12.1 adds a test for this; whether it holds today was not checked.

## 9. Refine and web

### 9.1 Refine

- `load_for_refine` and `RefineSession::new` run no default pass (§ 5.1). A session opened on a snapshot shows what the snapshot says.
- An edit to a `Locked` row is refused with 422, as an edit to a withheld row is today.
- An override at `warn` is confirmed in the UI and carries the confirmation in the request, as machine-state overrides do today.
- Refine computes nothing about a fleet that the aggregate command did not. There is no host exclusion in refine at `7f7c0ebf`, and this spec adds none (§ 13).

### 9.2 Aggregate DTOs

| Today | After |
|---|---|
| `AggregateItem.include: bool`, `locked: bool`, `attention_reason: Option<String>` | `disposition: Disposition`, and `advisories`, a list of typed carry advisories computed by core |
| `section_metadata: Option<serde_json::Value>` | A tagged enum, one variant per section that has metadata (language packages, unmanaged files) |
| `variant_payload: Option<serde_json::Value>` | A tagged enum, one variant per kind that has a payload |
| `prevalence: { count, total }` | Adds the number of hosts that included the row |
| `AggregateSummary.informational_variant_count` | Renamed so that "informational" has one meaning (§ 3.3); the name is left to the plan |
| No groups endpoint | The aggregate reads the existing groups endpoint, which holds no session data |

Reasons and advisories are sent as wire names with their typed fields. The UI takes display text from the catalog (§ 3.5).

### 9.3 UI

No redesign (decision 25). The aggregate keeps its layout.

Shared between the two shells:

1. **One count function in TypeScript**, mapping a disposition to its bucket with an exhaustive switch. The toolbar, the export dialog and the sidebar all use it. This replaces the remainder (§ 1) and closes both count bugs:
   - `inspectah-aggregate-export-dialog-config-excluded-count-is-zero`: the dialog's counts look for a section named `config_files` and the server sends `configs` (`AggregateApp.tsx`, `aggregate_handlers.rs`, read at `7f7c0ebf`).
   - `inspectah-aggregate-banner-says-all-reviewed-on-a-section-with-none`: the banner takes its severity from the active section and prints the fleet total (*inferred* by a web consult from `AggregateBanner.tsx`).
2. **One control for a row's disposition**: the switch, the lock with its reason, the default's reason, and the advisory list. The single-host row and the aggregate row both use it.
3. **The aggregate sidebar is fed from the groups endpoint.**

On an aggregate row:

- n/N on every toggle, and how many hosts included the row.
- Per-variant counts with their hosts. Comparing variants and switching the winner use the existing select-variant operation and diff drawer; the minimum this spec requires is counts and host lists added to them, not a new view.
- A locked machine-identity row shows each host's value in a read-only table behind a disclosure, with no picker and no disabled button.
- "System accounts with differing ids" in Users and Groups, shown only when there is one (§ 10).

Left for the later UI convergence work: replacing the aggregate row with the single-host row, merging the two sidebars, and zones against triage sections.

**Fixtures.** The hand-maintained fixtures change in the same task as the DTOs they mirror, and a Rust test deserializes each fixture into its DTO. `inspectah-vacuous-aggregate-section-tests` closes here: the three `aggregate_unmanaged_files_*` tests read `section_items()` with a length assertion.

## 10. Notices and reports

- **Not carried.** The fleet refine view shows the same not-carried notice as the fleet export and as a single host: packages still not carried get one warning naming them, a count and the first few (Mark Russell, 2026-11-21). The existing single-host parity test (`crates/cli/tests/not_carried_parity_test.rs`) gains a fleet case.
- **Advisories.** The HTML report and the audit markdown list every advisory, stored or computed, under "Advisories" with its catalog label (§ 3.5). A full shadow is shown as a carried file (§ 3.6).
- **Ownership.** The audit report lists every row with `ownership_differs` or `narrower_mode_elsewhere` (§ 6.10).
- **Accounts whose ids differ** (decision 19). For each such account: its pinned id, each other id with its hosts, and the directories recorded as that account's. It appears in the audit report, as a comment in the Containerfile beside the line that pins the id, as one warning line from the aggregate command and from the export, and in refine's Users and Groups section. No unit and no shell snippet is generated.
- **Every default's reason** is on its row in refine and in the reports, from the catalog.

## 11. Changelog and docs

Each of these is a `**Breaking:**` entry that says what changed and to re-scan:

- The snapshot's disposition format, and schema 34 and 35.
- A scan's defaults now match an untouched refine export: an Orphaned config is excluded, incompatible services follow § 6.5, and the remaining rows of § 5.1.
- Only a row that would enable an incompatible unit is locked; a disable or a mask of one is carried.
- Fleet defaults: a config on every host with differing content is included with a chosen variant; a package explicit on only some hosts has a row and is excluded; per-host content is excluded; kernel arguments merge one by one; a carriable machine-state file is kept.
- The kickstart no longer lists every host's added `/etc/hosts` lines.
- `kernel_boot.grub_defaults` is removed.

Docs pages that describe a difference between the scan tarball and a refine export, or the fleet's defaults, are updated in the landing that removes the difference.

## 12. Testing

### 12.1 Contract tests

| Rule | Test |
|---|---|
| § 3.2 | Serde round trip for each disposition; a locked row cannot be deserialized with an include; a report advisory cannot sit on a decided row |
| § 3.3 | The bucket function, one case per variant; a count test that fails to compile when a variant is added |
| § 3.5 | Every wire name has a catalog entry |
| § 4.2 | `MergedFacts` cannot be rendered or serialized; `crates/refine` and `crates/web` do not name either pass |
| § 4.4 | Included only when every host has it and every host with a decision included it; a vendor-default host and an unread host do not veto; the included-on and no-decision counts |
| § 5 | One case per row of § 5.1; fstab and crypttab are never config rows, on the RPM and the ostree branch |
| § 6.1 | Unread copy present; vendor default present; a deleted RPM-owned config is absent; a no-payload row never votes, in both hostname orders |
| § 6.2 | Winner, tie by hash, minority winner, per-host rule at 3 hosts and not at 2, vendor default wins, selection moves the include |
| § 6.3 | Explicit on every host; the explicit-on-some row and its counts; unit owner carried; excluding the parent leaves the row unchanged |
| § 6.4, § 6.5 | Most prevalent state with preset hosts voting from the inventory; each tie rule; the state row follows its package; the three rows of § 6.5's table |
| § 6.6, § 6.7 | Per-argument merge with a per-host value; no merged hosts list in the kickstart |
| § 6.8 | Tie by payload hash in both hostname orders; repo file variants |
| § 6.9 | Each row of the table; withheld members unchanged; no credential string in the merged snapshot |
| § 6.10 | Each row of the table |
| § 6.11 | One record per host; an overridden name is marked on its own host only |
| § 8 | `/usr` entries survive the merge |
| § 9 | Each fixture deserializes into its DTO; an edit to a locked row is 422 |

### 12.2 Parity

- **Single host:** the scan tarball equals an untouched refine export of it.
- **Fleet:** the aggregate tarball equals an untouched refine export of it.

"Equals" means the Containerfile, the config tree, the kickstart, the blueprint and the reports are the same bytes, and the snapshots are equal. The one permitted difference is § 5.2's repo-less package. Both are crate tests on fixtures, and both run in the release run on real scans.

### 12.3 Acceptance cases

| Case | Rule | Test |
|---|---|---|
| Fleet config variants excluded by default | § 6.2 | A two-host fixture with one differing config: included, winner by hash, `tied_winner`. Release run: the sysctl file. |
| The machine-state class as a disposition | § 3.2, § 6.9 | The three rows of § 6.9's table; the aggregate DTO carries the disposition |
| Fleet not-carried parity | § 10 | The fleet case of the not-carried parity test |
| The leaf-only merge | § 6.3 | The explicit-on-some row exists, excluded, with its counts |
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
- Carried files in the built fleet image owned as § 6.10 resolves them.
- The Export dialog, the sidebar and the banner agreeing on counts.

The run also records its times (decision 29): the wall-clock time of each scan, the aggregate, refine startup, one refine operation and the export download, added to `process-docs/real-host-timings.md` as the real-host validation skill describes. The log has no run of the previous release on these VMs yet, so this run times the same steps with beta.8 as well. A large difference is raised before the tag. No limit is set.

### 12.5 Real-host checks owed

None of these was run for this spec.

| Claim | Needed for |
|---|---|
| The preset of `dnf-makecache.timer` on RHEL 9 and RHEL 10 | § 6.5; a gate before that rule is built |
| What `rpm -Va` prints for a deleted RPM-owned config, and whether the scan keeps it | § 6.1 |
| `systemd-sysusers` leaves an existing account's id alone | Decision 18 |
| The lookup order in `nsswitch.conf` on a host joined to a directory | Decision 16's rationale; it does not change the rule |
| Whether `/etc/ipa/default.conf` holds the client's own name | § 6.9's assignment |

## 13. Non-goals

- **A users respec.** Users and groups across a fleet are unchanged here.
- **Matching config value by value**, so that two files that mean the same are one variant.
- **The intent cascade** for packages: recomputing a package's include from "explicit, or required by an included package, on each host". It changes two rows per edit and needs per-host dependency provenance the merge discards.
- **A first-boot ownership repair**, and any snippet for one (decision 19). It belongs to a later spec for conversion paths that keep host state.
- **An export type or a stability promise** (decision 24).
- **Detecting that several inputs are one machine** (decision 20).
- **Host exclusion in refine.**
- **Converting the advisory sentences already stored in snapshots** to typed data (§ 3.4).
- **The UI convergence work** beyond § 9.3's three shared pieces.
- **A fuller end-to-end test scope** than § 12.4.
- **A performance test harness**: timed checks in the commit gate or in CI, benchmark fixtures, and limits (decision 29). It is specified separately.

## 14. Strongest case against

- **It is a large change on the spec that gates the release.** It restructures the disposition across every row type, moves every default, rewrites the merge's decisions and changes the fleet's behavior in most sections, in one release. A defect in the passes changes every image inspectah produces. The mitigation is the landing order of § 17 and the two parity tests; the case against is that parity tests show two paths agree, not that either is right.
- **One host can veto a fleet default** (§ 4.4). In a large fleet a single odd classification excludes a row the rest wanted. The row shows both counts, but an operator with hundreds of rows may not look.
- **A fleet snapshot now holds per-host identifiers** (§ 6.9), where today it holds none.
- **The catalog is plumbing for a translation that does not exist yet.**

Evidence that would change the design:

- Fleet scans in which the every-host rule excludes a large share of rows that all but one or two hosts included: that argues for a threshold in § 4.4.
- A security ruling that per-host identifiers may not be held together: § 6.9 falls back to keeping groupings without values.
- The single-host landing changing an image in a way the parity test did not predict: that argues for landing the defaults module section by section.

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
18. **An account with different ids on different hosts:** creation pins the most prevalent id, a tie takes the lowest, and the others are listed, § 6.10 (Mark Russell, 2026-11-29). The rule assumes the image's account database is the one in force on the deployed host. That holds for a clean install and for a conversion that keeps only `/var`; it does not hold where a host's own `/etc/passwd` survives, and a spec for such a conversion path revisits it. `systemd-sysusers` does nothing when the name already exists (systemd `v252` man source, read by a bootc consult, 2026-11-29; unverified on a host), so a pinned line never changes an existing account's id.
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

## 16. Open questions

1. **Per-host identifiers in a fleet snapshot** (§ 6.9). Decided, and put to the security review by name. If the review rules against it, the fallback is to keep the groupings and host lists without the values.
2. **An account's `declared_by` when hosts disagree** (§ 6.10). The author's call is the most prevalent declaration. Not decided.
3. **Which carriable members name the machine** (§ 6.9). The author's assignment, with `ipa_default_conf` unverified.
4. **The real-host checks of § 12.5.** The `dnf-makecache.timer` preset is a gate before § 6.5 is built; the others are verified in the release run or before the task that relies on them.
5. **A threshold for § 4.4.** The every-host rule lets one host veto. Whether a large fleet needs "all but k" is left until there is fleet data (§ 14).

## 17. Size

**XL: about 28 tasks in three landings and two gates.** This is larger than the earlier estimate of 14 to 18 for convergence, which was made before the defaults model, the vocabulary change and the single-host half were in it. A web consult sized the web side alone at 15 to 17 tasks.

Each landing compiles, passes the workspace suite, and stands alone.

**Gate A.** The preset of `dnf-makecache.timer` on RHEL 9 and RHEL 10 (§ 12.5), before task 5.

**Landing 1: vocabulary and single-host defaults. Schema 34.** After it, a scan tarball equals an untouched refine export of it.

1. **Core types:** `Disposition`, `DefaultReason`, `LockReason`, the two advisory sets, the bucket function; `locked`, `attention_reason`, `shadow_rationale` and `grub_defaults` removed; schema 34; fixture churn.
2. **Catalog:** the English catalog, the lookup in Rust, the coverage test.
3. **Reports:** the HTML report and the audit markdown read labels from the catalog; a full shadow is shown as a carried file with its advisory.
4. **The classifier moves** from refine to pipeline; refine reads its result.
5. **The defaults module:** tables and rules in core; `decide_host` in `finish_scan`; collectors stop deciding; the rows of § 5.1.
6. **Refine load:** every default pass removed from `load_for_refine` and `RefineSession::new`; locked rows refused by type; the merge-hostile normalizer deleted and the collector test added.
7. **Single-host web:** DTOs and TypeScript types for the disposition; the shared disposition control; the shared count function; the catalog in the UI build.
8. **Fixtures and tests:** single-host fixtures, the deserialize test, the single-host parity test, Vitest and Playwright for the flows touched.
9. **Changelog and docs** for landing 1.

**Landing 2: the fleet. Schema 35.** After it, an aggregate tarball equals an untouched refine export of it, with the aggregate UI still on its old DTOs behind an adapter. *Author's call:* at the end of landing 2 the old UI must not show anything false, and need not offer the new edits. The adapter maps a locked row to the old DTO's `locked` flag and a decided row to `include`; fleet machine-state rows stay read-only, as they are today, until landing 3. Landings 2 and 3 need not be separate releases.

10. **`MergedFacts`:** the merge returns facts; every `set_include` removed; the included-on and explicit-on counts.
11. **Presence:** unread copies, the vendor default variant, the missing-path set from `rpm -Va`, no-payload rows kept out of variants.
12. **Payload groups for every kind;** repo files as a variant kind; ties by hash.
13. **`decide_fleet`:** presence, winner, tie, minority winner, the per-host rule, § 4.4, and the context rules run again.
14. **Packages:** the explicit-on-some row, the unit-owner rule, the fleet not-carried notice and its parity case.
15. **Units:** the most prevalent state and its tie rules; § 6.5 in a fleet.
16. **Kernel arguments** one by one; the `/etc/hosts` list removed.
17. **Ownership:** `paths`, accounts, `tmpfiles_accounts` and `/var` directories merged by § 6.10.
18. **Machine state:** carriable members kept; the names-the-machine property; the three rows of § 6.9.
19. **Host provenance** records.
20. **The aggregate command** calls `decide_fleet` on both of its output paths; the fleet parity test.
21. **Notices and reports:** the accounts listing in the audit report, the Containerfile and the CLI; ownership advisories in the audit report.

**Landing 3: the aggregate web layer.**

22. **Aggregate DTOs:** the disposition, typed metadata and payloads, counts, advisories and reasons as wire names; the deprecated fields removed.
23. **The aggregate row** on the shared disposition control; n/N and included-on.
24. **The variant view:** per-variant counts and hosts on the existing select and diff; the repo-file picker.
25. **Counts:** the shared count function in the toolbar, export dialog, sidebar and banner; both count bugs closed.
26. **The sidebar** on the groups endpoint.
27. **Machine-state rows and the accounts list** in the fleet view.
28. **Fixtures and tests:** aggregate fixtures, the deserialize test, the vacuous tests fixed, Playwright for the fleet flows; changelog and docs.

**Gate B.** The release run (§ 12.4).
