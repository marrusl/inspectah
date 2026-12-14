# Kernel Argument Rows: an Include Switch, and a Value Choice in a Fleet

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-14 |
| Status | Proposed. § 9 lists the decisions. |
| Scope | Each operator kernel argument becomes a row with the include switch, on a single host and in a fleet, shown in the System Tuning section on both. In a fleet each row also offers every value its hosts hold as a variant, picked in the variant chooser the default target and the tuned profile already use. On both, the operator can type a new value for an argument through the config file variant edit ops. The snapshot change that records the choice and the order of the arguments, the fleet's host decision counts, the refine ops and their refusals, the single-host and aggregate API rows, the UI, and how the kargs.d file is built from the rows. |
| Out of scope | Adding an argument no host has: an edit changes the value of an existing row, never its name. Any change to how a fleet merges arguments beyond reading each host's rows and recording a disposition and a selection. Which arguments the bootloader filter removes: whether `rd.md.uuid`, `rd.lvm.vg`, `rd.luks.name` and `rd.dm.uuid` belong in it is a separate follow-up (§ 11). |
| Decisions it implements | Kernel arguments in a fleet get the row's include switch and the fleet's variant chooser, as the default target and the tuned profile do (Mark Russell, 2026-11-29; decision 45 of the convergence spec). Arguments merge one by one and the most prevalent value wins (Mark Russell, 2026-11-24). The switch plus radio group control, with "none" being the switch turned off (Mark Russell, 2026-11-29; decision 40). One row per argument name, with each value the hosts hold offered as a variant (Mark Russell, 2026-12-14). A single host gets one row per operator argument with the include switch (Mark Russell, 2026-12-14). Kernel argument values are editable, on a single host and in a fleet (Mark Russell, 2026-12-14). A refined host counts in the fleet tally with its refined value, typed values included (Mark Russell, 2026-12-14). |
| Changes | The convergence spec's § 13 non-goal "Editing kernel arguments on a single host" no longer holds: a single host's arguments get an include switch (Mark Russell, 2026-12-14). The "no free-text values" part of the 2026-11-29 control decision no longer holds for kernel arguments: their values are editable (Mark Russell, 2026-12-14). |
| Prerequisite | The convergence spec's fleet rows, `process-docs/specs/implemented/2026-11-29-aggregate-contract-convergence.md`. Met: implemented in 0.9.1-beta.1. |
| Backlog item | `inspectah-fleet-kernel-arguments-need-a-switch-and-a-value-chooser`. |
| Verified | Code read at inspectah `c15f92ba4` (2026-12-14). Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Problem

On five hosts, three with `hugepages=1024` and two with `hugepages=2048`, the fleet image gets `1024`, and refine shows it as "3 of 5 hosts". The operator cannot exclude the argument or pick `2048`. On a single host every operator argument is carried and none can be dropped. In both cases the only route is to edit the generated kargs.d file after export, where nothing records the choice and the next export overwrites it.

## 2. What the code does today

- **Collection.** The scan reads `/proc/cmdline` and nothing else for arguments (`crates/collect/src/inspectors/kernelboot.rs:68-89`), and stores it whole in `kernel_boot.cmdline`. It does not record which arguments a base image or bootc would set. The only base-image arguments the snapshot holds are the SELinux ones from the base's kargs.d, collected from its kargs.d listing (`crates/collect/src/baseline.rs:646`) into `baseline.selinux.kernel_args`, which the audit report reads (`crates/pipeline/src/render/audit.rs:1252-1268`). Redaction rewrites the stored line (`crates/pipeline/src/redaction/engine.rs:2902-2904`) before `finish_scan` runs `decide_host` (`crates/pipeline/src/orchestrate.rs:58-64`).
- **Parsing and the filter.** `kernel_args` splits a line as the kernel's `next_arg` does (`crates/core/src/cmdline.rs:79`); a bare flag has `value() == None`, an empty assignment `Some("")` (`cmdline.rs:50-53`). It tolerates a quote that is never closed: `audit="1` reads as name `audit`, value `1` (`cmdline.rs:107-127`). `operator_kargs` (`crates/pipeline/src/render/safety.rs:593-601`) drops every argument named in `KARGS_BOOTLOADER_NAMES` (`safety.rs:498-514`: `ro`, `rhgb`, `quiet`, `splash`, `nosplash`, `noplymouth`, `root`, `rd.lvm.lv`, `rd.luks.uuid`, `resume`, `BOOT_IMAGE`, `initrd`, `LANG`, `console`, `crashkernel`) or `KARGS_SELINUX_NAMES` (`selinux`, `enforcing`, `autorelabel`), and any argument holding a control character or the Latin-1 space. It checks each parsed argument, so a tab or line break between two arguments is a separator and is never seen.
- **The fleet merge.** `decide_fleet` calls `kernel_arguments` (`crates/pipeline/src/defaults/fleet.rs:139`, body `606-663`) with each host's `cmdline` (`host_cmdlines`, `crates/core/src/aggregate/facts.rs:194`). It groups each host's operator arguments by name with `kernel_name_eq` (`-` equals `_`), takes a host's value as the ordered list of every occurrence of the name, and hands each name to core's `fleet_kernel_argument` (`crates/core/src/defaults/rules.rs:635`). That ranks values by host count with a `value_hash` tie break and sets `carried` and a `reason`: `not_on_every_host`, `per_host_content`, or `unwritable_kernel_argument` when the winning host's spelling cannot stand beside another argument. The merge writes the carried arguments into the fleet's `kernel_boot.cmdline` name by name, each name's occurrences together (`fleet.rs:651-662`), so a line that interleaves two names, `hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500`, loses its order in a fleet. It stores the tallies in `kernel_boot.argument_tallies`. No host decision is recorded for an argument: the merge records one for the default target, the tuned profile and each file-context rule (`Recorder::record_own_mergers`, `facts.rs:660-676`), and writes the tuned profile's counts into `kernel_boot.tuned_aggregate` (`write_tallies`, `facts.rs:885-901`; the field, `crates/core/src/types/kernelboot.rs:64-70`), which the API reads (`aggregate_prevalence_dto`, `crates/web/src/aggregate_handlers.rs:2504`).
- **The tally type.** `ArgumentTally { name, carried, reason, values }` (`kernelboot.rs:127-145`), with `values: Vec<ValueEntry<Vec<Option<String>>>>` in rank order. It has no disposition and no selection, and a single host has none (`kernelboot.rs:71-76`). `ArgumentTally::advisories` treats the first value as the one that ships (`kernelboot.rs:151-155`), and so does the read-only aggregate list (`winner: i == 0`, `aggregate_handlers.rs:1803`); the default target and tuned profile read the selected value instead (`ItemTally::of_selected_value`, `crates/core/src/aggregate/advisories.rs:278-292`).
- **The render.** Single host and fleet alike, the render reads only `kernel_boot.cmdline`. `split_operator_kargs` (`crates/pipeline/src/render/configtree.rs:1511`) sorts the operator arguments, in line order, into carried and redacted, leaving out each that no spelling can write. `kargs_toml` (`configtree.rs:1566-1580`) writes `/usr/lib/bootc/kargs.d/inspectah-migrated.toml` (`KARGS_PATH`, `configtree.rs:67`) with a fixed header and one TOML string per carried argument, in line order. `owed_kernel_arguments` (`configtree.rs:1543`) names the redacted ones and `unwritable_kernel_arguments` (`configtree.rs:1525`) counts the unwritable ones. The Containerfile writes its kargs block only when that file is staged (`crates/pipeline/src/render/containerfile.rs:2644-2658`). Other readers of `cmdline` write no kernel argument: the audit report's "Kernel Command Line" (`audit.rs:831-836`) and its autorelabel check (`audit.rs:1233-1237`), the HTML report (`report.rs:923`), the README hint (`readme.rs:232`), the `/etc/default/grub` comparison against the running line (`crates/pipeline/src/default_grub.rs:74-79`), and redaction's bookkeeping, which records the redacted line as `/proc/cmdline`'s content (`engine.rs:3388`).
- **Snapshot checks.** `InspectionSnapshot::load` and `to_validated_json` check machine state and repo ownership, and nothing about kernel arguments (`crates/core/src/snapshot.rs:239-262`).
- **Refine and the API.** There is no `ItemId` for an argument (`crates/refine/src/types.rs:39-160`). The aggregate view sends a separate read-only `kernel_arguments` list (`aggregate_handlers.rs:64-66`, built at `1784-1807`), and the comment at `1977-1980` says Kernel & Boot has no item list. The UI shows that list under System Tuning (`crates/web/ui/src/components/AggregateApp.tsx:956-961`, `KernelArgumentList` in `aggregate/FleetLists.tsx:68-108`).
- **The single host.** The command line is one read-only context item titled "Kernel cmdline", holding the whole raw line, in the Kernel & Boot section's defaults subsection (`crates/web/src/adapter.rs:1416-1431`, fed by `crates/refine/src/projection/reference.rs:427`). A context item can carry a decision (`context_decision`, `adapter.rs:852-863`; the tuned profile's item has one, `adapter.rs:1350-1361`), but `ContextItem.tsx` renders a switch only when its owner passes a `control` (`ContextItem.tsx:68`), and `MainContent.tsx` passes one only in the scheduled tasks section (`MainContent.tsx:1445-1490`). Context sections are fetched once (`hooks/useSections.ts`) and not again after an op. The single host decides its tuned profile in the System Tuning section instead: `TunedSection`, fed by the view's `tuned` list (`SystemTuningSection.tsx`, `MainContent.tsx:1261-1280`), and the view is fetched again after every op, undo, redo and reset (`App.tsx:274-285`).
- **The config variant edit path this design reuses.** `RefinementOp::EditVariant { item_id, content, based_on, acknowledged }` and `DiscardVariant { item_id, variant, acknowledged }` (`crates/refine/src/types.rs:198-214`). `apply_edit` (`variant_ops.rs:323-399`) hashes the typed content; when it matches a host variant or an earlier edit it selects that one, otherwise it records a user variant in `VariantProjectionState.user_variants`, keyed by path, notes the variant it was made from, and selects it. `apply_discard` (`variant_ops.rs:463`) removes a user variant, and `validate_discard` (`variant_ops.rs:676`) refuses a host variant. A user variant is known only through `VariantProjectionState`, which `build_variant_state` builds by replaying the session's ops from an empty state (`crates/refine/src/session.rs:3141-3160`; `variant_ops.rs:701-707`), so a user variant already in an opened snapshot is not one. Materialization adds each user variant as a new config entry with `aggregate: None`, so it lists no hosts, and marks the selection (`materialize_config_variants`, `variant_ops.rs:1005-1090`). `EditVariant` validation in the session refuses credential content with 422 (`RefineError::NotCarriable`, `session.rs:2912-2920`; `crates/web/src/error.rs:139-142`) and any kind other than `Config`, `DropIn` and `Quadlet` with 400 (`session.rs:2903-2966`). No UI sends `EditVariant` today: it appears only in `crates/web/ui/src/api/types.ts:515`, and `VariantView.tsx` has no edit control.
- **The value rows this design copies.** The tuned profile keeps its values in `kernel_boot.tuned_values` and the selected one in `tuned_active`. `SelectVariant` on `ItemId::TunedSelection` is validated against the listed value hashes (`crates/refine/src/aggregate/variant_ops.rs:122-162`) and materialized into `tuned_active`, setting `edited` only when the shipped value changes (`variant_ops.rs:175-211`). The API row uses `value_variants` (`aggregate_handlers.rs:2672`), and the UI's `VariantView` treats `DefaultTarget` and `TunedSelection` as value kinds with no diff (`VariantView.tsx:31-41`). An aggregate row opens `VariantView` only when `variants.count > 1`, and the read-only `ItemDetailPane` otherwise, in both the flat and the zone layout (`AggregateSection.tsx:225`, `282`). An option is disabled only while a request is pending (`VariantView.tsx:382`), and its host names sit on one line, cut with an ellipsis (`aggregate.css:397-404`).
- **Refusals.** A refusal body is either a catalog key with typed fields, the keys in `REFUSAL_KEYS` (`crates/web/src/error.rs:22-29`), or an English message (`error.rs:101-157`). The UI's `errorText` passes only the key to the catalog (`crates/web/ui/src/api/types.ts:2193-2195`). The fleet view's `useAggregateMutation` never rejects; a refused op reaches its `onError(err, op)` callback (`hooks/useAggregateMutation.ts:6-35`), which shows it as a page-level error.
- **Exclude all.** The System Config group's bulk exclusion enumerates each kind it knows; in System Tuning that is the tuned row alone (`crates/web/src/handlers.rs:896-933`).

## 3. Design summary

Every snapshot that has a command line gets argument tallies and an argument order. The scan writes a one-host tally per operator argument and the order in which the line holds their occurrences; the fleet merge builds its tallies, their host decision counts, and its order from the hosts'. Each tally holds a disposition and a selection, so each argument is a row. The selection is one of the values the hosts hold, or the one value the operator typed. The render builds the kargs.d file from the tallies, in the recorded order, on a single host and in a fleet, through one function; it no longer parses `cmdline` for that. A single host's `cmdline` stays the host's raw line, shown for reference. Both views show the rows in System Tuning. The choice lives in the exported snapshot, so it survives a reopen and needs no edit to the generated file.

## 4. The design questions

### 4.1 Item identity

One row per argument name, as the merge already groups them: `ItemId::KernelArgument { name }`, where `name` is the tally's `name` and an op matches it with `kernel_name_eq`. An argument repeated on a line is still one row, and its value is the whole ordered list: `rd.md.uuid=A rd.md.uuid=B` is one value of two parts, as § 6.6 of the convergence spec already tallies it. The same id names the row on a single host and in a fleet. The fleet's host decisions are recorded under `ItemKey { kind: RowKind::KernelArgument, key }`, the key being the name with every `-` read as `_`, so names `kernel_name_eq` treats as one are one item.

### 4.2 Per name, with values as variants

Excluding is per name: turning the switch off drops every occurrence of the argument. In a fleet, the values appear the way a config file's variants do: each distinct value the hosts hold is one variant, listed with its host count and host names, and the radio group picks which one ships (Mark Russell, 2026-12-14). A repeated argument's whole ordered list is one value, so `rd.md.uuid=A rd.md.uuid=B` on two hosts and `rd.md.uuid=A` on one are two variants, at 2 and 1 hosts. A value the operator types (§ 4.6) is one more variant, as an edited config file is.

### 4.3 A bare flag and an empty assignment

They are already two values in the tally (`null` and `""`, `kernelboot.rs:138-144`), so in a fleet they are two variants. Each variant's display text is the argument as it would be written, `nosmt` and `nosmt=`, built by the canonical spelling the kargs.d builder uses (§ 5.2), so what the operator picks is what ships. No extra label: the case is rare on real hosts and the literal text tells them apart.

The backlog item's example `quiet` / `quiet=` never reaches a row: `quiet` is in `KARGS_BOOTLOADER_NAMES`, so the filter drops it first. `printk.time` / `printk.time=` is a real example.

### 4.4 The single host

A single host gets one row per operator argument, with the include switch and no chooser, since it has one value per name (Mark Russell, 2026-12-14).

- **Where the tallies come from.** `decide_host` writes one tally per operator argument name from the redacted `cmdline`, grouped and valued exactly as the fleet merge groups and values a host's line: name by `kernel_name_eq`, spelled as its first occurrence; value the ordered list of occurrences. Each tally has one value, listing the host by the name the snapshot records (`meta.hostname`), and that value is the selection. The disposition is included, or excluded with `unwritable_kernel_argument` when no spelling can write the value (§ 5.2). It also writes the line's argument order (§ 5.1). The scan's other defaults run in `decide_host` already, after redaction (§ 2), so a redacted value is tallied as redacted, as in a fleet.
- **What the operator sees.** In the System Tuning section, below the tuned profile rows, a "Kernel Arguments" list with one row per argument, fed by the view's `kernel_arguments` list (§ 6.3) as the tuned rows are fed by `tuned`. Each row has the switch, the host's argument as written (`hugepages=1024`), and an edit control (§ 7). The view is fetched again after every op, undo, redo and reset, so the switch and the value never show a stale state. The read-only "Kernel cmdline" item stays in Kernel & Boot's defaults subsection, holding the host's full line, bootloader arguments included: it shows why an argument such as `root=` has no row. A context item in Kernel & Boot was the alternative; it would need the context control wiring `MainContent` has only for scheduled tasks, plus a fetch of the context sections after every change, and the fleet's rows are in System Tuning too.
- **Ops.** `SetInclude` on `KernelArgument` edits the tally's disposition, as on a fleet (§ 6.1). `EditVariant` changes the row's value (§ 4.6) and `DiscardVariant` returns it to the host's. `SelectVariant` on a single host is refused with 400, as on the other value rows with no value list (`variant_ops.rs:150-158`); a single host chooses nothing, it only edits.
- **What the export records.** The single-host snapshot carries the tallies with their dispositions and selections, the argument order, and `cmdline` unchanged. Reopening shows the same choices.
- **How kargs.d is built.** From the tallies and the order, by the function a fleet uses (§ 5.2). A single host and a fleet share one render path, and an untouched single host writes its arguments in its line's order.
- **A refined single host in a fleet.** The fleet merge reads each host's tallies in place of its `cmdline`. A host's value for an argument is its selection, typed or observed: the one its own export would ship. A refined host counts in the fleet tally with its refined value, typed values included (Mark Russell, 2026-12-14), and is listed as holding it, so in the fleet a value one host's operator typed is an observed value with that host. The host's decision is recorded as every other row's is (convergence spec § 4.4): an edited row contributes its include, an untouched included row contributes included, and an untouched row excluded with `unwritable_kernel_argument` contributes no decision, since the fleet judges writability on its own selection (§ 5.2).

### 4.5 The control

In a fleet, the switch and the variant chooser work exactly as for the tuned profile. The switch decides whether the image sets the argument; the radio group decides which value. "None" is the switch off. Selecting a value while the switch is off leaves it off and shows the existing line saying the selection applies once the row is included. A selection keeps the include and the reason, and sets `edited` when it changes the shipped value. "Exclude all" in System Tuning turns every argument's switch off, on both views, and leaves the selections (§ 6.6). The radio group's accessible name names the argument (`hugepages value`), since a fleet shows many of these rows. On a single host there is the switch alone. A row whose selection cannot be written shows the reason in place of the switch (§ 5.2). Both views add the editor of § 4.6.

### 4.6 Editing a value

Kernel argument values are editable, on a single host and in a fleet (Mark Russell, 2026-12-14), through the config file variant edit ops (§ 2), not a new op. Each row holds at most one typed value, and only as its selection.

- **What is typed.** The argument as it is written on a command line, name included: `hugepages=4096`. A bare flag is typed as the name alone (`nosmt`), an empty assignment with its `=` (`nosmt=`), and a repeated argument as its occurrences separated by spaces (`hugepages=8 hugepages=1500`). The editor opens holding the selection's display text (§ 4.3), so changing one character is one keystroke.
- **What is accepted.** `EditVariant { item_id: KernelArgument { name }, content }` is checked in this order, and the first check that fails refuses the op with 422 and the refusal key named (§ 6.4):
  1. The session's credential-content refusal (`session.rs:2912-2920`), as for every edit.
  2. The whole of `content` holds no control character (`has_line_break_or_control`, so no tab and no line break) and no Latin-1 no-break space byte (`KERNEL_LATIN1_SPACE`): occurrences are separated by plain spaces. Checked on the input before parsing, since parsing turns a tab or a line break into a separator. `kernel_argument_control_character`.
  3. The whole of `content` holds an even number of `"`. Checked before parsing, since `kernel_args` reads `audit="1` and `hugepages="4096` as closed. `kernel_argument_unclosed_quote`.
  4. `kernel_args(content)` yields at least one argument, and every one has a name equal to the row's under `kernel_name_eq`: an edit changes a value, never which argument the row is. `kernel_argument_names_differ`, with the row's `name`.
  5. No occurrence holds a redaction placeholder (`holds_redaction_token`): a typed placeholder would be left out of kargs.d and reported as owed, which is never what the operator meant. `kernel_argument_redaction_placeholder`.
  6. Every occurrence of the parsed value has a canonical spelling under the row's `name` (§ 5.2), and the line those spellings make, read back through `kernel_args`, yields names equal to the row's under `kernel_name_eq` and exactly the parsed values, in order. `kernel_argument_not_written_as_typed`.

  An edit on an excluded row is accepted: it records and selects the value, and the row stays excluded.
- **How it is applied.** `apply_edit` and `apply_discard` gain a `KernelArgument` branch over the per-name state of § 6.1. The typed value's hash is `value_option_hash` of the parsed value. When a host holds that value, the edit selects it and drops the row's typed value, as `apply_edit` converges on a host's config content. Otherwise the value replaces the row's typed value, if any, and is selected. Selecting a host's value on a fleet also drops the typed value; undo brings it back. `based_on` is not read: the row keeps no origin, because discarding always returns it to its default value.
- **Discarding.** `DiscardVariant` names the hash of the row's typed value. It drops the value and selects the row's default value: the host's own value on a single host, the merge's winner (the first value in rank order) in a fleet. A host's value cannot be discarded (400, as `validate_discard`), and any other hash is 422. Edit and discard keep the row's include and reason; `edited` follows the rule of § 6.1. A discard is validated against the row's projected include: when the row is included and its default value has no canonical spelling (§ 5.2), the discard is refused with 422 `kernel_argument_discard_unwritable`, since it would leave an included row whose selection cannot be written (§ 5.1). The typed value stays selected and the op is not recorded. Excluding the row first and then discarding is allowed: the row is then excluded with an unwritable selection, as the scan or the fleet pass leaves it. So `opt=a"b` observed, `opt=good` typed and included, then discarded, is refused; the same discard after the switch is turned off succeeds.
- **An opened snapshot.** The session seeds the per-name state from the opened snapshot before it replays any op: a tally whose selection is typed starts with that value as its typed value, selected. `build_variant_state` starts from that seeded state, not from an empty one. So a typed value in a reopened export is validated, replaced, discarded, undone and redone exactly as one typed in the session.
- **How it is materialized.** The tally's `selected` becomes `Typed` with the value, or `Observed` with a host's value (§ 5.1). `values` never holds a typed value.
- **How it shows as not observed.** In a fleet, the typed value is an option after the hosts' values, listing no hosts, with the label of the wire key `typed_value` in place of a host count. On a single host, the row shows the typed value with the same label beside the host's own value.
- **Survival.** The exported snapshot holds the typed value as the tally's selection, so a reopen shows it with no ops replayed and the next export writes it again.

## 5. Snapshot, merge and render

### 5.1 The tally and the order

```rust
pub struct ArgumentTally {
    /// The argument's name, as the first host in hostname order spells it.
    pub name: String,
    /// The row's decision. Replaces `carried` and `reason`.
    pub disposition: Disposition,
    /// The value the row ships when included.
    pub selected: ArgumentSelection,
    /// Each value the hosts hold, with its hosts, in rank order. Never a
    /// typed value. Exactly one on a single host.
    pub values: Vec<ValueEntry<ArgumentValue>>,
    /// In a fleet, the row's prevalence and host decision counts, as
    /// `tuned_aggregate`. Absent on a single host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<AggregatePrevalence>,
}

#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ArgumentSelection {
    /// One of `values`.
    Observed(ArgumentValue),
    /// The one value the operator typed in refine, held by no host.
    Typed(ArgumentValue),
}
```

`KernelBootSection` gains two fields, both required at schema 39 with no serde default, so a payload missing either is refused: `argument_tallies: Vec<ArgumentTally>`, in the order of each name's first occurrence and empty when the line has no operator argument, and `argument_order: Vec<String>`, one entry per occurrence, naming its tally's `name`. A single host after an edit of `hugepages`:

```json
"argument_tallies": [
  {"name": "hugepagesz",
   "disposition": {"kind": "decided", "include": true, "edited": false},
   "selected": {"kind": "observed", "value": ["1G", "2M"]},
   "values": [{"value": ["1G", "2M"], "hosts": ["web01"]}]},
  {"name": "hugepages",
   "disposition": {"kind": "decided", "include": true, "edited": true},
   "selected": {"kind": "typed", "value": ["8", "1500"]},
   "values": [{"value": ["4", "1500"], "hosts": ["web01"]}]}
],
"argument_order": ["hugepagesz", "hugepages", "hugepagesz", "hugepages"]
```

**Load checks.** `InspectionSnapshot::load` and `to_validated_json` both refuse a kernel section that breaks any of these, naming the argument and the rule; the remedy is a re-scan:

- no two tallies whose names are equal under `kernel_name_eq`;
- every tally has at least one value, and every value at least one occurrence; on a single host (no `aggregate_meta`), exactly one value;
- an `Observed` selection is one of the tally's `values`; a `Typed` one is none of them and has at least one occurrence;
- an included tally's selection has a canonical spelling for every occurrence (§ 5.2);
- every `argument_order` entry is the `name` of a tally, and every tally is named at least once.

The canonical spelling moves into core (`inspectah_core::cmdline::canonical_spelling`) so the load check can call it.

**The fleet merge.** The core merge builds the fleet's tallies from the hosts' as it builds `tuned_values`: per name, each host's selection as that host's value, grouped and ranked as `fleet_kernel_argument` ranks them today, with `aggregate` from `value_prevalence`. `Recorder::record_own_mergers` records each host's decision on every argument (§ 4.4), and `write_tallies` writes the counts into each tally's `aggregate`, as for the tuned profile. The fleet pass then decides each tally through `value_verdict` with the per-host rule: step 5 (`not_on_every_host`, `per_host_content`) first, and final, so no host's include lifts it; then step 6, host agreement, which excludes with the reason every excluding host gave or `not_included_on_every_host`. A row still included whose winner has no canonical spelling is then excluded with `unwritable_kernel_argument`, as today. The selection is the winner. `fleet_kernel_argument` splits: its grouping and ranking move to the merge, its step 5 is `value_verdict`'s. `MergedFacts.host_cmdlines` goes.

The fleet's order is the first host's, in hostname order, followed, for each later host in hostname order, by its entries for names no earlier host holds, in that host's order. Five hosts with the same interleaved huge-page line keep the interleaving. Schema goes from 38 to 39.

### 5.2 Building the kargs.d entries

```rust
/// What the export does with each kernel argument row.
pub struct KargsPlan {
    /// The kargs.d entries, in `argument_order`: each occurrence of an
    /// included row's selection, canonically spelled. Never holds a
    /// redaction placeholder.
    pub written: Vec<String>,
    /// The owed notice's entries, one per included row whose selection
    /// holds a placeholder: `name=<value>`, or `<value>` when the name
    /// holds one or the value is a bare flag.
    pub owed: Vec<String>,
    /// How many rows have a selection no spelling can write. Each is
    /// excluded (§ 5.1), so none is in `written` or `owed`.
    pub unwritable: usize,
}

pub fn kargs_plan(kernel: &KernelBootSection) -> KargsPlan
```

`kargs_toml` writes `written`, and returns `None` when it is empty; `owed_kernel_arguments` returns `owed`; the unwritable notice reads `unwritable`. None of them parses `cmdline`. An excluded row is in neither `written` nor `owed`, so turning a redacted argument off removes it from the owed notice; it is counted in `unwritable` while its selection cannot be written, so the notice about a malformed host line stays until the operator types a writable value.

**Order.** `written` walks `argument_order`. At each entry, when that name's row is included and is not owed, it writes the next occurrence of the selection not yet written. At the name's last entry it also writes every occurrence still left. A typed value with fewer occurrences than the host had leaves the later entries empty; one with more writes its extra occurrences after the last. An untouched single host writes its line's order; `hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500` stays interleaved.

**Spelling.** Each occurrence is spelled canonically: `name` for a bare flag, else `name=value` when it reads back as itself beside another argument, else `name="value"` (the canonical tail of `standalone_spelling`, `safety.rs:538-548`), with the tally's `name`. The tally holds parsed values, not each host's raw text, and the kernel reads `audit="1"` and `audit=1` the same way, so the spelling of a quoted value can change from today's output; the file then reads more like a hand-written one.

**Redaction.** A row whose selection holds a placeholder in any occurrence is owed whole: none of its occurrences is written. Its value is one ordered list (§ 4.1), and writing part of a repeated argument would ship a list no host had. Today's per-occurrence split writes the unredacted occurrences of such an argument, and the writable occurrences of one that holds an unwritable occurrence (`opt=good opt=a"b`). These are the two places the default export's entries change beyond spelling and the fleet's order: an argument with a redacted occurrence is owed whole, and one with an unwritable occurrence is excluded whole (§ 5.1).

`cmdline` keeps its role as a fact. On a single host it is the host's raw line, which the reference item, the audit report and the `/etc/default/grub` comparison read. On a fleet, which has no host line of its own, it holds `written` joined by spaces, written by the merge and rewritten by refine's materialization after the kernel argument ops, so the audit report's "Kernel Command Line" shows what the image carries. Nothing that writes kargs.d reads it.

**An unwritable value** holds a `"` that no spelling closes, as in `opt=a"b`. It is listed with its hosts and offered as a disabled option with the reason `unwritable_kernel_argument` (§ 6.2). A row whose selection is unwritable is excluded with that reason, by the scan or the fleet pass; a `SetInclude` that would include it, a `SelectVariant` naming an unwritable value, and a `DiscardVariant` on an included row whose default value is unwritable are refused (§ 6.4). The operator repairs it by typing a value, with the editor opening on the value's text, or in a fleet by selecting another. There is no separate model for malformed host lines: they are rare, and the ordinary editor is the repair.

### 5.3 What the output looks like

Five hosts, each line `mitigations=auto,nosmt hugepages=… audit=1`, with `hugepages` `1024` on three and `2048` on two. Default export:

```toml
# Migrated from kernel cmdline by inspectah
kargs = ["mitigations=auto,nosmt", "hugepages=1024", "audit=1"]
```

After turning `audit` off and selecting `hugepages=2048`:

```toml
# Migrated from kernel cmdline by inspectah
kargs = ["mitigations=auto,nosmt", "hugepages=2048"]
```

A single host with `hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt` writes those five entries in that order. After `hugepages` is edited to `hugepages=8 hugepages=1500`:

```toml
# Migrated from kernel cmdline by inspectah
kargs = ["hugepagesz=1G", "hugepages=8", "hugepagesz=2M", "hugepages=1500", "nosmt"]
```

The Containerfile is unchanged: its kargs block is the same five lines whenever the file is staged (`containerfile.rs:2647-2656`), and disappears when every argument is excluded or owed, because `kargs_toml` returns `None` for no entries. No comment names an excluded or reselected argument, in the kargs.d file or the Containerfile; refine's view and the exported snapshot are the record.

### 5.4 How the choice survives

Refine's export writes the projected snapshot (`crates/refine/src/session.rs:5966-5975`), so the tallies carry the disposition and the selection, typed or observed, and the order, on a single host and in a fleet. Reopening the export in refine shows the same choices with no ops replayed, and the seeded state of § 4.6 keeps a typed value editable and discardable. Nothing depends on editing the generated kargs.d file.

## 6. Refine and the API

### 6.1 Ops and projection state

- **`SetInclude { item_id: KernelArgument { name } }`** edits the tally's disposition with `edit_include` (`session.rs:292`), on either kind of snapshot. An unknown name is 422 (`unknown target`). Including a row whose selection is unwritable is 422 `kernel_argument_value_unwritable`.
- **`SelectVariant`**, on a fleet only, takes the `value_option_hash` of one listed host value or of the row's typed value. An unknown hash is 422 (`unknown target`), an unwritable value 422 `kernel_argument_value_unwritable`, and the op on a single host 400.
- **`EditVariant` and `DiscardVariant`** follow § 4.6 on either kind of snapshot, with `acknowledged` unused: no kernel argument row is at `warn`. A discard on an included row whose default value is unwritable is 422 `kernel_argument_discard_unwritable`.
- **State.** `VariantProjectionState` gains a map from the normalized name (§ 4.1) to the row's state: the selected value's hash when an op selected one, the typed value when there is one, and a reselected flag, as `selected_tuned` and `tuned_reselected` hold the tuned profile's (`variant_ops.rs:95-105`). It is seeded from the opened snapshot (§ 4.6).
- **Materialization** writes each row's selection, keeps its include and reason, and sets `edited` when the shipped value differs from the value the row opened with, or an earlier op reselected, as `materialize_value_selections` does for the tuned profile (`variant_ops.rs:175-211`). On a fleet it then rewrites `cmdline` from `kargs_plan`.

### 6.2 Fleet rows

Each tally becomes an `AggregateItem` in the `system_tuning` section, after the tuned profile row, where the read-only list sits today: its disposition; its advisories (§ 6.5); `aggregate_prevalence_dto` of its `aggregate`, so the row shows the host decision counts (`included_on`, `edited_on`, `reasons`) a tuned row shows; and `variants` from `value_variants` over the hosts' values with the display text of § 4.3, followed by the typed value when there is one. `AggregateVariantOption` gains two optional fields, each a catalog message with no other fields:

```rust
pub struct AggregateVariantOption {
    pub hash: String,
    pub value: Option<String>,
    pub hosts: Vec<String>,
    pub host_count: usize,
    pub selected: bool,
    /// On a value the operator typed, which no host holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<ValueOrigin>,
    /// On a value that cannot be selected, with why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<ValueUnavailable>,
}

#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ValueOrigin { TypedValue }

#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ValueUnavailable { UnwritableKernelArgument }
```

```ts
export interface AggregateVariantOption {
  hash: string;
  value?: string;
  hosts: string[];
  host_count: number;
  selected: boolean;
  typed?: { kind: "typed_value" };
  unavailable?: { kind: "unwritable_kernel_argument" };
}
```

One row, with a value typed in refine selected (hashes shortened):

```json
{
  "item_id": {"kind": "KernelArgument", "key": {"name": "hugepages"}},
  "disposition": {"kind": "decided", "include": true, "edited": true},
  "prevalence": {"count": 5, "total": 5, "included_on": 5, "edited_on": 0,
                 "no_decision": 0, "reasons": []},
  "variants": {
    "count": 3,
    "selected": "9c1d",
    "options": [
      {"hash": "4be0", "value": "hugepages=1024", "hosts": ["a", "b", "c"],
       "host_count": 3, "selected": false},
      {"hash": "77fa", "value": "hugepages=2048", "hosts": ["d", "e"],
       "host_count": 2, "selected": false},
      {"hash": "9c1d", "value": "hugepages=4096", "hosts": [],
       "host_count": 0, "selected": true, "typed": {"kind": "typed_value"}}
    ]
  }
}
```

The `kernel_arguments` list and its DTOs (`AggregateKernelArgument`, `AggregateKernelArgumentValue`) go. A fleet `kernel_boot` section is the alternative placement; it adds a section the fleet sidebar does not list today, so it is left out.

### 6.3 Single-host rows

`ViewResponse` gains `kernel_arguments: Vec<KernelArgumentDto>`, always present, empty when the host has no operator argument, in tally order. The adapter builds it from the projected snapshot's tallies. The Kernel & Boot "Kernel cmdline" item is unchanged.

```rust
/// One operator kernel argument row on a single host.
pub struct KernelArgumentDto {
    /// The row's `ItemId::KernelArgument` key.
    pub name: String,
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The host's own value.
    pub observed: ArgumentValueDto,
    /// The value the row ships when included: `observed`, unless a typed
    /// value is selected.
    pub selected: ArgumentValueDto,
}

pub struct ArgumentValueDto {
    /// `value_option_hash` of the value: what `DiscardVariant` names.
    pub hash: String,
    /// The argument as written (§ 4.3), every occurrence.
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<ValueOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<ValueUnavailable>,
}
```

```ts
export interface ArgumentValueDto {
  hash: string;
  text: string;
  typed?: { kind: "typed_value" };
  unavailable?: { kind: "unwritable_kernel_argument" };
}

export interface KernelArgumentDto {
  name: string;
  disposition: Disposition;
  level: OverrideLevel;
  observed: ArgumentValueDto;
  selected: ArgumentValueDto;
}
```

```json
{"name": "hugepages",
 "disposition": {"kind": "decided", "include": true, "edited": true},
 "level": "plain",
 "observed": {"hash": "51aa", "text": "hugepages=4 hugepages=1500"},
 "selected": {"hash": "e03b", "text": "hugepages=8 hugepages=1500",
              "typed": {"kind": "typed_value"}}}
```

### 6.4 Refusals

Each new refusal is a catalog key with typed fields, in the body form `REFUSAL_KEYS` already use: `{"error": "<key>", "item_id": {...}, <fields>}`. `RefineError` gains `KernelArgumentRefused { item_id, refusal }`, `refusal` an enum of the cases below, and `error.rs` writes its body; every key joins `REFUSAL_KEYS`, so `refusal_keys_are_catalog_keys` holds each to a catalog entry. All are 422.

| Key | Op | Fields | Catalog sentence |
|---|---|---|---|
| `kernel_argument_control_character` | `EditVariant` | | Separate occurrences with plain spaces. Tabs, line breaks and other control characters cannot be written. |
| `kernel_argument_unclosed_quote` | `EditVariant` | | A double quote is not closed. Close it or remove it. |
| `kernel_argument_names_differ` | `EditVariant` | `name` | Type only {name}, once or more, as a kernel command line writes it. |
| `kernel_argument_redaction_placeholder` | `EditVariant` | | This holds a redaction placeholder, which the image would not get. Type the real value. |
| `kernel_argument_not_written_as_typed` | `EditVariant` | | This value cannot be written so that the kernel reads it back as typed. |
| `kernel_argument_value_unwritable` | `SetInclude`, `SelectVariant` | | This value holds a double quote that is never closed, so it cannot be written. Select or type another value first. |
| `kernel_argument_discard_unwritable` | `DiscardVariant` | `name`, `value` | Discarding would return {name} to {value}, which cannot be written while the argument is included. Exclude it first, then discard. |

`value` is the default value's display text (§ 4.3), the argument's literal text, not a sentence.

The existing refusals keep their status and body: credential content 422 `not carried:`, an unknown name or hash 422 `unknown target:`, `SelectVariant` on a single host 400, discarding a host's value 400.

The UI's `errorText` passes the body's typed fields to the catalog with the key (`catalogSentence({ kind: body.error, ...fields })`), so `{name}` is filled. `ApiError` already keeps the body, so a view routes a refusal by its `item_id` (§ 7).

### 6.5 Advisories

`ArgumentTally::advisories`, and a new `RowKind::KernelArgument` arm of `item_tally`, read `ItemTally::of_selected_value` at the selection, so the advisories describe what ships. A typed selection is first added as an entry holding no host, since `of_selected_value` falls back to the first entry when none holds the selection: a typed value then gives `minority_winner` with `winner_hosts: 0` and no tie, and the hosts' counts are unchanged.

### 6.6 Exclude all

The System Tuning part of bulk exclusion (`handlers.rs:902`, `920-933`) also sends `SetInclude { include: false }` for each decided argument row, on both kinds of snapshot, in the same batch, so the whole exclusion is one undo step. Selections are untouched.

### 6.7 Translation

No new prose in the snapshot or the API. Reasons, advisories and refusals are wire keys with typed fields, `typed_value` is a catalog label, and row titles and variant display text are the argument's literal text, not sentences.

## 7. UI

The UI's `ItemId` type gains `{ kind: "KernelArgument"; key: { name: string } }`, and the catalog gains `typed_value` and the refusal keys of § 6.4.

**The editor.** One new component, `KernelArgumentEditor`, used on both views; it sends the existing `EditVariant` and `DiscardVariant` ops.

- A button named `Edit hugepages value` opens it. It holds a text field named `New hugepages value`, opened on the selection's text, and the buttons `Apply hugepages value` and `Cancel`; while a typed value is selected, also `Discard typed hugepages value`.
- Enter applies; Escape cancels, closes the editor and returns focus to the button that opened it.
- While a request for the row is in flight, the field and buttons are disabled.
- A refusal keeps the draft and the focus in the field, sets `aria-invalid`, and shows the catalog sentence below the field in a live-region helper text the field names with `aria-describedby`, so it is announced. A refused discard (`kernel_argument_discard_unwritable`) shows the same way, and the typed value stays selected and in the field.
- The draft is reset to the selection's text whenever the selection's hash changes: after an applied edit, a discard, an undo, a redo or a reset. An applied edit or a discard closes the editor and returns focus to its button.

**Single host.** `SystemTuningSection` gains a "Kernel Arguments" list below the tuned rows, `KernelArgumentSection`, fed by `viewData.kernel_arguments`. Each row shows:

- the switch, named `Include hugepages`;
- the host's argument text, which wraps and is never cut;
- when a typed value is selected, that text with the `typed_value` label beside the host's text, both whole;
- the editor's button.

When the selection is `unavailable`, the switch is replaced by the catalog label and sentence, as a blocked generated-timer row shows its reason. The section's empty state and the sidebar's System Tuning count include the arguments. `MainContent` owns the rows' pending guard, keyed `["kernel-argument", name]`, and their failures, as it owns the tuned and generated-timer ones, and drops kept failures after a successful undo, redo or reset. A refused `SetInclude` shows on the row's failure line; a refused `EditVariant` or `DiscardVariant` shows in the editor.

**Fleet.** `KernelArgumentList` and its use in `AggregateApp.tsx` go; the rows render through `AggregateSectionContent` like any other.

- The collapsed row is named by the selected option's text, as the tuned row reads its selected value (`AggregateItemRow.tsx:174-180`), with the `typed_value` label when the selection is typed.
- Expanding a `KernelArgument` row always opens `VariantView`, whatever `variants.count` is, in the flat and the zone layout, so a fleet whose hosts all hold `hugepages=1024` can still be edited. `VariantView` lists the options, one included, and below them the editor.
- `VALUE_KINDS` gains `KernelArgument` (no diff), and `radioGroupName` returns `hugepages value`.
- An option with `unavailable` is disabled, with the catalog label beside its value, named by `aria-describedby`. An option with `typed` shows the `typed_value` label in place of its host count.
- On a kernel argument option the value wraps whole, with no ellipsis, and the host names sit behind a disclosure button, `Show 40 hosts` with `aria-expanded`, that shows the full list, wrapped.
- `AggregateApp`'s `onError(err, op)` sends a refused `EditVariant` or `DiscardVariant` on a `KernelArgument` to that row's editor rather than the page-level error. Every other refusal is shown as today.

**Acceptance.**

- Vitest: every accessible name above; the refusal's `aria-invalid`, `aria-describedby` and kept draft; the editor reached on a one-value fleet row in both layouts; a disabled `unavailable` option; a single-host row showing the new state after an op, an undo, a redo and a reset.
- Keyboard alone: toggle the switch, open the editor, edit and apply, cancel, discard, and undo from the page's Undo control, on both views.
- In the browser, with Playwright, at 1280 and 1440 pixels wide: a fleet row whose value is a repeated argument over 120 characters, held by 40 hosts, and a single-host row with a typed value beside the host's. Both values show whole and wrapped, the section has no horizontal scroll, the host disclosure opens and closes, and the editor and its refusal fit the row. Phones are not a target.
- Fixtures under `src/__tests__/fixtures/system-tuning/` are updated, and single-host System Tuning fixtures gain argument rows.

## 8. Arguments never offered

Today the filter decides, before any tally, by name: the bootloader, installer and base-image names and the SELinux names in § 2, plus arguments with control characters or the Latin-1 space. None of them is tallied, so none becomes a row on either view, and this design keeps that; the single host still shows them in the reference line. The collector does not know which arguments the target base image or bootc sets (§ 2), so inspectah cannot say "the base sets this" for any other argument; this design does not add that. `/etc/default/grub` stays a config row with its existing advisory (`crates/pipeline/src/default_grub.rs`).

## 9. Decisions

- The switch and variant chooser for fleet kernel arguments (Mark Russell, 2026-11-29).
- Most prevalent value wins, per argument (Mark Russell, 2026-11-24).
- "None" is the switch off (Mark Russell, 2026-11-29). The same decision's "no free-text values" is superseded for kernel arguments by the editing decision below.
- One row per argument name; each value the hosts hold, a repeated argument's whole list counting as one value, is offered as a variant with its host count (Mark Russell, 2026-12-14).
- A single host gets one row per operator argument with the include switch, which sets aside the convergence spec's § 13 non-goal (Mark Russell, 2026-12-14).
- Kernel argument values are editable, on a single host and in a fleet, through the config file variant edit ops (Mark Russell, 2026-12-14).
- A refined host counts in the fleet tally with its refined value, typed values included (Mark Russell, 2026-12-14).

The rest is implementation detail proposed here: bare flag and empty assignment shown literally (§ 4.3); rows in System Tuning on both views (§ 4.4, § 6.2); what an edit accepts, in which order, and its refusal keys (§ 4.6, § 6.4); one typed value per row, held only as its selection, and a reopened typed value seeded into the session (§ 4.6); tallies and the argument order on every snapshot, with `disposition`, `selected` and the fleet's `aggregate` on the tally (§ 5.1); one `kargs_plan` builder with canonical spelling, the recorded order, and a row with a redacted occurrence owed whole (§ 5.2); an unwritable value as a disabled option (§ 5.2); advisories read at the selection (§ 6.5).

## 10. Landings, tests and changelog

**Three landings.** The Rust below the views is one schema change and lands whole. The two views each add their own rows, wiring and refusal routing, and the editor is new UI, so each view is its own landing. Each leaves main correct and shippable.

- **Landing A, snapshot, merge, render and refine.**
  - Contents: the tally, the selection and the order, with the load checks and `canonical_spelling` in core; tallies and order in `decide_host`; the merge building tallies, counts and order from the hosts', and the fleet pass deciding them; `kargs_plan` and the render reading it; `SetInclude`, `EditVariant` and `DiscardVariant` on both snapshots and `SelectVariant` on a fleet, with the validator, the seeded state and materialization; the refusal keys in `error.rs` and the catalog; advisories at the selection. The read-only fleet list keeps working, built from the new tally: "carried" is "included", and its winner marker reads `selected`. Since `values` never holds a typed value, the adapter (`build_kernel_arguments`) appends a typed selection after the hosts' values as an entry with no hosts and `winner: true`, so the list shows the value that ships, marked as kept; no host value is marked then. No new UI: the list renders that entry as any other, with a host count of 0. Schema 39.
  - After it: no new row in the UI, and the ops are reachable through the API alone. The default export writes the same entries as today, in canonical spelling and, in a fleet, in the hosts' order.
- **Landing B, single-host rows and the editor.** `ViewResponse.kernel_arguments`, `KernelArgumentSection`, `KernelArgumentEditor`, the single host's refusal routing, `errorText`'s typed fields, the argument rows in Exclude all on both kinds (a fleet's read-only list shows the result), single-host fixtures and docs.
- **Landing C, fleet rows.** The aggregate rows and their variants with `typed` and `unavailable`, `VariantView` opening for every kernel argument row with the editor, the fleet's refusal routing, removal of the read-only list and its DTOs, the option wrapping and host disclosure, fleet fixtures and docs.

**Tests, Landing A.**

- The convergence spec's § 6.6 examples hold under the new types.
- `kargs_plan` reads back, through `kernel_args`, the name and value of every included selection, for bare, empty, quoted and repeated values.
- Untouched export:
  - A single host with `hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500` writes those four entries in that order.
  - A five-host fleet of that line writes the same.
  - A single-host scan's tallies match its operator arguments, and its default export writes the same entries in the same order as before, up to canonical spelling.
- Redaction:
  - A redacted argument is owed while included, and leaves the notice when excluded.
  - A repeated argument with one redacted occurrence is owed whole.
  - All arguments redacted: no kargs.d file, no Containerfile block, every one named in the notice.
- A malformed observed `opt=a"b`:
  - The row is excluded with `unwritable_kernel_argument` and counted by the notice.
  - Including it is 422 `kernel_argument_value_unwritable`.
  - Typing a writable value lets it be included and clears the count.
  - Type `opt=good`, include, discard: 422 `kernel_argument_discard_unwritable` with `name` and `value`; the row, its typed selection, the export and the undo history are as before the op. Turn the switch off, then discard: accepted, the row is excluded with `opt=a"b` selected and counted by the notice. Run on both kinds of snapshot, and again after exporting the included typed value and reopening, where the first discard is refused the same way.
- An exclusion on a single host, and a reselection and an exclusion in a fleet, change the kargs.d file as § 5.3 shows. Excluding every argument removes the file and the Containerfile block. A selection while excluded ships nothing.
- Host decision counts, from serialized refined single-host exports merged into a fleet:
  - An edited exclusion, an untouched host, and a host with a typed value give the expected `included_on`, `edited_on` and `reasons`.
  - The typed value is counted for its host.
  - The counts survive the fleet's export and reopen.
  - A `not_on_every_host` or `per_host_content` exclusion stays whatever the hosts include.
  - A host's `unwritable_kernel_argument` contributes no decision.
- `SelectVariant`:
  - An unwritable value is 422 `kernel_argument_value_unwritable`, an unknown hash 422, and the op on a single host 400.
  - Reselecting a two-host value over the three-host winner through the API moves the advisories and the read-only list's marker to it.
  - A typed selection gives `minority_winner` with `winner_hosts: 0` and leaves every host count unchanged.
- The read-only fleet list after an API edit to `hugepages=4096` on the five-host fleet of § 1, then export and reopen: before the export and after the reopen, the list holds `hugepages=4096` with no hosts, marked as kept, after the hosts' values; neither host value is marked; `1024` still lists its three hosts and `2048` its two.
- `EditVariant` accepts:
  - `nosmt`, `nosmt=`, a quoted value and a repeated argument, and writes each as typed;
  - a name differing only in `-` and `_`;
  - a value a host holds, which it converges on;
  - an edit on an excluded row, which is recorded and leaves the row excluded.
- `EditVariant` refuses with each key of § 6.4: another argument's name, an empty line, `audit="1`, `hugepages="4096`, a tab between occurrences, a line break, a Latin-1 space, a redaction placeholder.
- `DiscardVariant`: a typed value restores the row's default value; a host's value is 400; an unknown hash is 422.
- On both kinds of snapshot:
  - Edit, export, reopen, discard, export: the second export ships the default value.
  - Edit, export, reopen, edit again, export: the replacement ships.
  - After the reopened discard, undo and redo restore and drop the typed value, keeping the include and reason.
- Each load check of § 5.1 refuses a snapshot that breaks it.
- Fleet parity with no ops holds.

**Tests, Landings B and C.** The acceptance criteria of § 7, each view's part with its landing; Exclude all over argument rows on both kinds, leaving the selections and undoing as one step, in Landing B.

**Changelog.**

- Landing A:
  - `**Breaking:**` the snapshot schema is 39 because kernel argument tallies and their order are on every snapshot and record a decision; re-scan and re-aggregate.
  - Changed: the kargs.d file writes each argument in a canonical spelling, and a repeated argument with a redacted occurrence is owed whole.
  - Fixed: a fleet's kargs.d file keeps the hosts' order of interleaved arguments such as `hugepagesz` and `hugepages`.
- Landing B: Added: in refine, a single host's kernel arguments can be excluded and given a new value.
- Landing C: Added: in a fleet, each kernel argument can be excluded, take another value its hosts have, or take a new value typed in refine.

Docs: `docs/how-to/review-and-refine.md` gains the single-host rows and the editor (B). `docs/how-to/aggregation.md:335-336` and the `known-limitations.md` entry at `98-102` are rewritten (C). `docs/reference/snapshot-schema.md` follows the type (A).

## 11. Follow-up outside this design

**Whether the filter should drop more installer-written names.** The item's own example, and the convergence spec's, is `rd.md.uuid`, an argument the installer writes for a root on md RAID (*recalled, not checked on a host*), like `rd.lvm.lv` and `rd.luks.uuid`, which are filtered. On two hosts with different arrays the per-host rule does not apply (it needs three), so today the fleet carries one host's array UUID to both, and a single host carries its own into an image other machines may install. `rd.lvm.vg`, `rd.luks.name` and `rd.dm.uuid` look like the same class. With this design the operator can at least switch such a row off; whether the filter should drop them by default is a separate follow-up, starting from a check on a RAID VM.

## 12. Strongest case against

On a fleet, `cmdline` is derived from the tallies, and code that writes one without the other drifts. This design narrows the risk to display: nothing that writes kargs.d reads a fleet's `cmdline`. Dropping the fleet `cmdline` and having the audit and HTML reports call `kargs_plan` would remove it entirely, at the cost of those reports branching on single host and fleet.

The argument order is a second record beside the tallies. It is what keeps interleaved huge-page arguments paired, but a fleet takes it from its first host, so where hosts interleave differently the fleet's pairing follows that host. Per-name merging can already pair values no single host had: `hugepagesz` from three hosts and `hugepages` from three others. The order does not fix that, and the rows are where the operator sees it.

The single host gains a row per argument for a choice most operators never make, and the scan now writes tallies a single host did not need before. The alternative was one read-only line; it is simpler, and it is where the item's complaint (editing kargs.d after export) stays true for single hosts. The rows sit in System Tuning, apart from the Kernel & Boot reference line they are compared against.

Editing lets the operator write any value for a known argument, and inspectah cannot check that the kernel accepts it: the validator proves only that the value is written exactly as typed. A mistyped `hugepages=40966` ships. That is the same trust a config file edit gets, and the row still shows the hosts' values beside the typed one.

The value chooser makes it one click to ship one host's `ip=` or other per-host argument to every host, with no confirmation, where today that row is simply not carried. That matches how a `per_host_content` config row is included today, which also needs no confirmation.

Evidence that would change the design: an operator report that a canonical respelling broke a boot (that would argue for storing each host's spelling), the drift risk showing up in review (that would argue for removing the fleet `cmdline`), or fleets whose hosts interleave the same names differently (that would argue for an order per value).
