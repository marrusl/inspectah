# Kernel Argument Rows: an Include Switch, and a Value Choice in a Fleet

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-14 |
| Status | Proposed. § 9 lists the decisions. |
| Scope | Each operator kernel argument becomes a row with the include switch, on a single host and in a fleet. In a fleet each row also offers every value its hosts hold as a variant, picked in the variant chooser the default target and the tuned profile already use. On both, the operator can type a new value for an argument through the config file variant edit ops. The snapshot change that records the choice, the refine ops, the single-host and aggregate API rows, the UI, and how the kargs.d file is built from the rows. |
| Out of scope | Adding an argument no host has: an edit changes the value of an existing row, never its name. Any change to how a fleet merges arguments beyond reading each host's rows and recording a disposition and a selection. Which arguments the bootloader filter removes: whether `rd.md.uuid`, `rd.lvm.vg`, `rd.luks.name` and `rd.dm.uuid` belong in it is a separate follow-up (§ 11). |
| Decisions it implements | Kernel arguments in a fleet get the row's include switch and the fleet's variant chooser, as the default target and the tuned profile do (Mark Russell, 2026-11-29; decision 45 of the convergence spec). Arguments merge one by one and the most prevalent value wins (Mark Russell, 2026-11-24). The switch plus radio group control, with "none" being the switch turned off (Mark Russell, 2026-11-29; decision 40). One row per argument name, with each value the hosts hold offered as a variant (Mark Russell, 2026-12-14). A single host gets one row per operator argument with the include switch (Mark Russell, 2026-12-14). Kernel argument values are editable, on a single host and in a fleet (Mark Russell, 2026-12-14). |
| Changes | The convergence spec's § 13 non-goal "Editing kernel arguments on a single host" no longer holds: a single host's arguments get an include switch (Mark Russell, 2026-12-14). |
| Prerequisite | The convergence spec's fleet rows, `process-docs/specs/implemented/2026-11-29-aggregate-contract-convergence.md`. Met: implemented in 0.9.1-beta.1. |
| Backlog item | `inspectah-fleet-kernel-arguments-need-a-switch-and-a-value-chooser`. |
| Verified | Code read at inspectah `5a111046a` (2026-12-14). Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Problem

On five hosts, three with `hugepages=1024` and two with `hugepages=2048`, the fleet image gets `1024`, and refine shows it as "3 of 5 hosts". The operator cannot exclude the argument or pick `2048`. On a single host every operator argument is carried and none can be dropped. In both cases the only route is to edit the generated kargs.d file after export, where nothing records the choice and the next export overwrites it.

## 2. What the code does today

- **Collection.** The scan reads `/proc/cmdline` and nothing else for arguments (`crates/collect/src/inspectors/kernelboot.rs:68-89`), and stores it whole in `kernel_boot.cmdline`. It does not record which arguments a base image or bootc would set. The only base-image arguments the snapshot holds are the SELinux ones from the base's kargs.d (`baseline.selinux.kernel_args`, read in `crates/pipeline/src/render/audit.rs:1252-1268`). Redaction rewrites the stored line (`crates/pipeline/src/redaction/engine.rs:2902-2904`) before `finish_scan` runs `decide_host` (`crates/pipeline/src/orchestrate.rs:58-64`).
- **Parsing and the filter.** `kernel_args` splits a line as the kernel's `next_arg` does (`crates/core/src/cmdline.rs:79`); a bare flag has `value() == None`, an empty assignment `Some("")` (`cmdline.rs:50-53`). `operator_kargs` (`crates/pipeline/src/render/safety.rs:593-601`) drops every argument named in `KARGS_BOOTLOADER_NAMES` (`safety.rs:498-514`: `ro`, `rhgb`, `quiet`, `splash`, `nosplash`, `noplymouth`, `root`, `rd.lvm.lv`, `rd.luks.uuid`, `resume`, `BOOT_IMAGE`, `initrd`, `LANG`, `console`, `crashkernel`) or `KARGS_SELINUX_NAMES` (`selinux`, `enforcing`, `autorelabel`), and any argument holding a control character or the Latin-1 space.
- **The fleet merge.** `decide_fleet` calls `kernel_arguments` (`crates/pipeline/src/defaults/fleet.rs:139`, body `606-663`) with each host's `cmdline` (`host_cmdlines`, `crates/core/src/aggregate/facts.rs:194`). It groups each host's operator arguments by name with `kernel_name_eq` (`-` equals `_`), takes a host's value as the ordered list of every occurrence of the name, and hands each name to core's `fleet_kernel_argument` (`crates/core/src/defaults/rules.rs:635`). That ranks values by host count with a `value_hash` tie break and sets `carried` and a `reason`: `not_on_every_host`, `per_host_content`, or `unwritable_kernel_argument` when the winning host's spelling cannot stand beside another argument. The merge writes the carried arguments into the fleet's `kernel_boot.cmdline`, each occurrence spelled as the first host holding the winning value wrote it (`fleet.rs:651-662`), and stores the tallies in `kernel_boot.argument_tallies`.
- **The tally type.** `ArgumentTally { name, carried, reason, values }` (`crates/core/src/types/kernelboot.rs:127-145`), with `values: Vec<ValueEntry<Vec<Option<String>>>>` in rank order. It has no disposition and no selection, and a single host has none (`kernelboot.rs:71-76`; the collector sets `None`, `kernelboot.rs:147` in the inspector).
- **The render.** Single host and fleet alike, the render reads only `kernel_boot.cmdline`. `kargs_toml` (`crates/pipeline/src/render/configtree.rs:1566-1580`) writes `/usr/lib/bootc/kargs.d/inspectah-migrated.toml` (`KARGS_PATH`, `configtree.rs:67`) with a fixed header and one TOML string per carried argument, leaving out redacted ones, which `owed_kernel_arguments` names (`configtree.rs:1543`), and unwritable ones, which `unwritable_kernel_arguments` counts (`configtree.rs:1525`). The Containerfile writes its kargs block only when that file is staged (`crates/pipeline/src/render/containerfile.rs:2644-2658`). Other readers of `cmdline` are display or comparison only: the audit report's "Kernel Command Line" (`audit.rs:831-836`), the HTML report (`report.rs:923`), the README hint (`readme.rs:232`), and the `/etc/default/grub` comparison against the running line (`crates/pipeline/src/default_grub.rs:74-79`).
- **Refine and the API.** There is no `ItemId` for an argument (`crates/refine/src/types.rs:39-160`). The aggregate view sends a separate read-only `kernel_arguments` list (`crates/web/src/aggregate_handlers.rs:64-66`, built at `1784-1807`), and the comment at `1977-1980` says Kernel & Boot has no item list. The UI shows that list under System Tuning (`crates/web/ui/src/components/AggregateApp.tsx:956-961`, `KernelArgumentList` in `aggregate/FleetLists.tsx:68-108`).
- **The single host.** The command line is one read-only context item titled "Kernel cmdline", holding the whole raw line, in the Kernel & Boot section's defaults subsection (`crates/web/src/adapter.rs:1416-1431`, fed by `crates/refine/src/projection/reference.rs:427`). The same section already carries a decision on a context item: the tuned profile, in its customizations subsection, through `context_decision(ItemId::TunedSelection, ...)` (`adapter.rs:1350-1361`, `852-863`), which `ContextItem.tsx` renders as a switch.
- **The config variant edit path this design reuses.** `RefinementOp::EditVariant { item_id, content, based_on, acknowledged }` and `DiscardVariant { item_id, variant, acknowledged }` (`crates/refine/src/types.rs:198-214`). `apply_edit` (`variant_ops.rs:323-399`) hashes the typed content; when it matches a host variant or an earlier edit it selects that one, otherwise it records a user variant in `VariantProjectionState.user_variants`, keyed by path, notes the variant it was made from, and selects it. `apply_discard` (`variant_ops.rs:463`) removes a user variant, and `validate_discard` (`variant_ops.rs:676`) refuses a host variant. Materialization adds each user variant as a new config entry with `aggregate: None`, so it lists no hosts, and marks the selection (`materialize_config_variants`, `variant_ops.rs:1005-1090`). `EditVariant` validation in the session refuses credential content and any kind other than `Config`, `DropIn` and `Quadlet` with 400 (`crates/refine/src/session.rs:2903-2966`). No UI sends `EditVariant` today: it appears only in `crates/web/ui/src/api/types.ts:515`, and `VariantView.tsx` has no edit control.
- **The value rows this design copies.** The tuned profile keeps its values in `kernel_boot.tuned_values` and the selected one in `tuned_active`. `SelectVariant` on `ItemId::TunedSelection` is validated against the listed value hashes (`crates/refine/src/aggregate/variant_ops.rs:122-162`) and materialized into `tuned_active`, setting `edited` only when the shipped value changes (`variant_ops.rs:175-211`). The API row uses `value_variants` (`aggregate_handlers.rs:2672`), and the UI's `VariantView` treats `DefaultTarget` and `TunedSelection` as value kinds with no diff (`VariantView.tsx:31-41`).

## 3. Design summary

Every snapshot that has a command line gets argument tallies: the scan writes a one-host tally per operator argument, and the fleet merge builds its tallies from the hosts' tallies. Each tally gains a disposition and a selected value, so each argument is a row. A value the operator types is one more value on the tally, with no hosts, selected. The render builds the kargs.d file from the tallies, on a single host and in a fleet, through one function; it no longer parses `cmdline` for that. A single host's `cmdline` stays the host's raw line, shown for reference. The choice lives in the exported snapshot, so it survives a reopen and needs no edit to the generated file.

## 4. The design questions

### 4.1 Item identity

One row per argument name, as the merge already groups them: `ItemId::KernelArgument { name }`, where `name` is the tally's `name` and an op matches it with `kernel_name_eq`. An argument repeated on a line is still one row, and its value is the whole ordered list: `rd.md.uuid=A rd.md.uuid=B` is one value of two parts, as § 6.6 of the convergence spec already tallies it. The same id names the row on a single host and in a fleet.

### 4.2 Per name, with values as variants

Excluding is per name: turning the switch off drops every occurrence of the argument. In a fleet, the values appear the way a config file's variants do: each distinct value the hosts hold is one variant, listed with its host count and host names, and the radio group picks which one ships (Mark Russell, 2026-12-14). A repeated argument's whole ordered list is one value, so `rd.md.uuid=A rd.md.uuid=B` on two hosts and `rd.md.uuid=A` on one are two variants, at 2 and 1 hosts. A value the operator types (§ 4.6) is one more variant, as an edited config file is.

### 4.3 A bare flag and an empty assignment

They are already two values in the tally (`null` and `""`, `kernelboot.rs:138-144`), so in a fleet they are two variants. Each variant's display text is the argument as it would be written, `nosmt` and `nosmt=`, built by the same function the kargs.d builder uses (§ 5.2), so what the operator picks is what ships. No extra label: the case is rare on real hosts and the literal text tells them apart.

The backlog item's example `quiet` / `quiet=` never reaches a row: `quiet` is in `KARGS_BOOTLOADER_NAMES`, so the filter drops it first. `printk.time` / `printk.time=` is a real example.

### 4.4 The single host

A single host gets one row per operator argument, with the include switch and no chooser, since it has one value per name (Mark Russell, 2026-12-14).

- **Where the tallies come from.** `decide_host` writes one tally per operator argument name from the redacted `cmdline`, grouped and valued exactly as the fleet merge groups and values a host's line: name by `kernel_name_eq`, value the ordered list of occurrences. Each tally has one value, listing the scanned host, and that value is selected. The disposition is included, or excluded with `unwritable_kernel_argument` when no spelling can write the value (§ 5.2). The scan's other defaults run in `decide_host` already, after redaction (§ 2), so a redacted value is tallied as redacted, as in a fleet.
- **What the operator sees.** In the Kernel & Boot section's customizations subsection, one context item per argument, titled with the argument's written text (`hugepages=1024`), with `context_decision(ItemId::KernelArgument { name }, ...)`, the mechanism the tuned profile row uses, so `ContextItem.tsx` renders the switch with no new component. The read-only "Kernel cmdline" item stays in the defaults subsection, holding the host's full line, bootloader arguments included, for reference: it is what the operator compares the rows against, and it shows why an argument such as `root=` has no row.
- **Ops.** `SetInclude` on `KernelArgument` edits the tally's disposition, as on a fleet (§ 6). `EditVariant` changes the row's value (§ 4.6) and `DiscardVariant` returns it to the host's. `SelectVariant` on a single host is refused with 400, as on the other value rows with no value list (`variant_ops.rs:150-158`); a single host chooses nothing, it only edits.
- **What the export records.** The single-host snapshot carries the tallies with their dispositions and any typed value, and `cmdline` unchanged. Reopening shows the same choices.
- **How kargs.d is built.** From the tallies, by the function a fleet uses (§ 5.2). A single host and a fleet share one render path.
- **A refined single host in a fleet.** The fleet merge reads each host's tallies in place of its `cmdline`, so a host's switch and edit reach the fleet. A host's value for an argument is its selected value, the one its own export would ship, so a host whose value the operator edited votes with the typed value and is listed as holding it. § 4.4 of the convergence spec applies as written: an edited host row contributes its include, an untouched one contributes included, and the fleet row records the counts. `unwritable_kernel_argument` is judged again on the fleet's winner, never carried from a host.

### 4.5 The control

In a fleet, the switch and the variant chooser work exactly as for the tuned profile. The switch decides whether the image sets the argument; the radio group decides which value. "None" is the switch off. Selecting a value while the switch is off leaves it off and shows the existing line saying the selection applies once the row is included. A selection keeps the include and the reason and sets `edited` when it changes the shipped value. "Exclude all" turns the switch off and leaves the selection. The radio group's accessible name names the argument (`hugepages value`), since a fleet shows many of these rows. On a single host there is the switch alone. Both views add the edit field of § 4.6.

### 4.6 Editing a value

Kernel argument values are editable, on a single host and in a fleet (Mark Russell, 2026-12-14), through the config file variant edit ops (§ 2), not a new op.

- **What is typed.** The argument as it is written on a command line, name included: `hugepages=4096`. A bare flag is typed as the name alone (`nosmt`), an empty assignment with its `=` (`nosmt=`), and a repeated argument as its occurrences separated by spaces (`rd.md.uuid=A rd.md.uuid=B`). The edit field opens holding the selected value's display text (§ 4.3), so changing one character is one keystroke.
- **What is accepted.** `EditVariant { item_id: KernelArgument { name }, content }` is accepted only when all of these hold, and is refused with 422 otherwise:
  - `kernel_args(content)` yields at least one argument, and every one has a name equal to the row's under `kernel_name_eq`: an edit changes a value, never which argument the row is.
  - `operator_kargs(content)` keeps every argument: no control character, no Latin-1 space.
  - Every occurrence has a spelling that stands beside another argument (`standalone_spelling`, the writability check observed values get), and the line `image_kargs` would write for the parsed value, read back through `kernel_args`, yields exactly the names and values parsed from `content`.
  - No occurrence holds a redaction placeholder (`holds_redaction_token`): a typed placeholder would be left out of kargs.d and reported as owed, which is never what the operator meant.
  The session's existing credential-content refusal (`session.rs:2912-2920`) runs first, as for every edit.
- **How it is applied.** `apply_edit` and `apply_discard` gain a `KernelArgument` branch. The typed value's hash is `value_option_hash` of the parsed value, so typing a value a host already holds converges on that variant and selects it, as `apply_edit` does for config content. Otherwise the value is recorded in a per-argument map beside `user_variants` (argument name to hash to parsed value; `user_variants` holds content strings keyed by path) and selected. `DiscardVariant` removes a typed value and selects the row's winner again; a host's value cannot be discarded (400, as `validate_discard`). Selecting a typed value changes the shipped value, so the row gets `edited`, as any selection does.
- **How it is materialized.** The selected typed value is appended to the tally's `values` as a `ValueEntry` with `hosts: []`, after every observed value, and becomes `selected`. That is the config file pattern: a user variant is a new entry that lists no hosts. Unlike a config file, a typed value the operator moved away from (by typing another or selecting a host's value) is not kept as an alternative: a single host has no chooser to offer it from, and undo already brings it back. So a tally holds at most one typed value, and only as its selection.
- **How it shows as not observed.** In a fleet, the variant lists no hosts, and in place of a host count it shows the label for the wire key `typed_value`, from the catalog. On a single host, the row's title is the typed value with the same label, and the host's own value stays visible beside it for comparison.
- **Survival.** The exported snapshot holds the typed value in the tally, selected, so a reopen shows it with no ops replayed and the next export writes it again.

## 5. Snapshot, merge and render

### 5.1 The tally

```rust
pub struct ArgumentTally {
    pub name: String,
    /// The row's decision. Replaces `carried` and `reason`.
    pub disposition: Disposition,
    /// The value the row ships when included: one of `values`.
    pub selected: ArgumentValue,
    pub values: Vec<ValueEntry<ArgumentValue>>,
}
```

`kernel_boot.argument_tallies` becomes a `Vec<ArgumentTally>` present on every snapshot, empty when the line has no operator argument. `selected` holds the value itself, as `tuned_active` holds the profile name, so `value_variants` (`aggregate_handlers.rs:2672`) works unchanged. Load refuses a tally whose `selected` is not one of its `values`. A value with no hosts is a typed value (§ 4.6); load accepts at most one per tally, and only as the selected value, since a typed value that is no longer selected is discarded, not kept. The fleet merge sets `selected` to the winner and the disposition from what `fleet_kernel_argument` decides today, then from host agreement (§ 4.4): included, or excluded with `not_on_every_host`, `per_host_content`, `unwritable_kernel_argument` or a reason host agreement gives. No new reason. `MergedFacts` carries each host's tallies in place of `host_cmdlines`. Schema goes from 38 to 39.

### 5.2 Building the kargs.d entries

One pipeline function, `image_kargs(&[ArgumentTally]) -> Vec<String>`, returns the included tallies in tally order (line order on a single host; first appearance, hosts in hostname order, in a fleet), each occurrence of the selected value spelled canonically: `name` for a bare flag, else `name=value` when it reads back as itself beside another argument, else `name="value"` (the canonical tail of `standalone_spelling`, `safety.rs:538-548`). `kargs_toml`, `owed_kernel_arguments` and the unwritable count read it in place of parsing `cmdline`; a redacted entry is split out as today.

The tally holds parsed values, not each host's raw text, and the kernel reads `audit="1"` and `audit=1` the same way, so the spelling of a quoted value can change from today's output; the file then reads more like a hand-written one.

`cmdline` keeps its role as a fact. On a single host it is the host's raw line, which the reference item, the audit report and the `/etc/default/grub` comparison read. On a fleet, which has no host line of its own, it holds `image_kargs` joined by spaces, written by the merge and rewritten by refine's materialization after the kernel argument ops, so the audit report's "Kernel Command Line" shows what the image carries. Nothing that writes kargs.d reads it.

**An unwritable value** (an odd number of `"`, so no spelling closes it) is listed with its hosts but is not an option, as an unmanaged entry whose bytes no input holds is listed and not offered (convergence § 6.2). A row whose selected value is unwritable is excluded with `unwritable_kernel_argument`, and a `SetInclude` that would include it is refused with 422; in a fleet, selecting a writable value lifts that. This only arises from a malformed host line, so it gets no UI of its own beyond the reason the row shows.

### 5.3 What the output looks like

Five hosts; every host has `mitigations=auto,nosmt` and `audit=1`; `hugepages` is `1024` on three and `2048` on two. Default export:

```toml
# Migrated from kernel cmdline by inspectah
kargs = ["mitigations=auto,nosmt", "hugepages=1024", "audit=1"]
```

After turning `audit` off and selecting `hugepages=2048`:

```toml
# Migrated from kernel cmdline by inspectah
kargs = ["mitigations=auto,nosmt", "hugepages=2048"]
```

A single host with the same three arguments, `audit` switched off, writes the first two of its own values. The Containerfile is unchanged: its kargs block is the same five lines whenever the file is staged (`containerfile.rs:2647-2656`), and disappears when every argument is excluded, because `kargs_toml` returns `None` for no entries. No comment names an excluded or reselected argument, in the kargs.d file or the Containerfile; refine's view and the exported snapshot are the record. A redacted argument behaves as today: left out of kargs.d and named by the owed notice while included; turning it off removes it from the notice.

### 5.4 How the choice survives

Refine's export writes the projected snapshot (`crates/refine/src/session.rs:5966-5975`), so the tallies carry the disposition, `selected` and any typed value, on a single host and in a fleet. Reopening the export in refine shows the same choices with no ops replayed. Nothing depends on editing the generated kargs.d file.

## 6. Refine and the API

- **Ops.** `SetInclude { item_id: KernelArgument { name } }` edits the tally's disposition with `edit_include` (`session.rs:292`), on either kind of snapshot; an unknown name is 422. On a fleet, `SelectVariant` takes the `value_option_hash` of one listed writable value, the same SHA-256 of the value's JSON that the merge ties by; any other hash is 422. `VariantProjectionState` gains a map from argument name to selected hash and a per-name reselected flag, as `selected_tuned` and `tuned_reselected` (`variant_ops.rs:95-105`), and the map of typed values of § 4.6. `EditVariant` and `DiscardVariant` on `KernelArgument` follow § 4.6 on either kind of snapshot, with `acknowledged` unused: no kernel argument row is at `warn`.
- **Single-host rows.** `RefKernelBoot` gains the tallies, and `web_kernel_boot_section` turns each into the context item of § 4.4.
- **Fleet rows.** Each tally becomes an `AggregateItem` in the `system_tuning` section, where the read-only list sits today: its disposition, its advisories (`ArgumentTally::advisories`, unchanged), a prevalence computed from the tally (hosts holding any value, out of the fleet), and `variants` from `value_variants` with the display text of § 4.3. A typed value is an option with `hosts: []` and `host_count: 0`, which is what tells the UI to show the `typed_value` label. On a single host, the context item carries the selected value's display text, the host's own value, and the same key when they differ. The `kernel_arguments` list and its DTOs (`AggregateKernelArgument`, `AggregateKernelArgumentValue`) go. A fleet `kernel_boot` section, matching where a single host shows its rows, is the alternative placement; it adds a section the fleet sidebar does not list today, so it is left out.
- **Translation.** No new prose in the snapshot or the API. Reasons and advisories are existing wire keys. Row titles and variant display text are the argument's literal text, not sentences.

## 7. UI

The UI's `ItemId` type gains `KernelArgument`. On a single host nothing else changes: the rows are context items with a decision. In a fleet, `VariantView`'s `VALUE_KINDS` gains `KernelArgument`, and its accessible-name switch names the argument. `KernelArgumentList` and its use in `AggregateApp.tsx` go; the rows render through `AggregateSectionContent` like any other. Both views gain one new control, an edit field on the row: no UI sends `EditVariant` today (§ 2), so this is new, though it sends the existing op. It opens with the selected value's text, sends `EditVariant` on submit, shows the server's 422 message beside the field, and offers "Discard edit" (`DiscardVariant`) while a typed value is selected. The catalog gains `typed_value`. Fixtures under `src/__tests__/fixtures/system-tuning/` and the single-host Kernel & Boot fixtures are updated.

## 8. Arguments never offered

Today the filter decides, before any tally, by name: the bootloader, installer and base-image names and the SELinux names in § 2, plus arguments with control characters or the Latin-1 space. None of them is tallied, so none becomes a row on either view, and this design keeps that; the single host still shows them in the reference line. The collector does not know which arguments the target base image or bootc sets (§ 2), so inspectah cannot say "the base sets this" for any other argument; this design does not add that. `/etc/default/grub` stays a config row with its existing advisory (`crates/pipeline/src/default_grub.rs`).

## 9. Decisions

- The switch and variant chooser for fleet kernel arguments (Mark Russell, 2026-11-29).
- Most prevalent value wins, per argument (Mark Russell, 2026-11-24).
- "None" is the switch off; no free-text values (Mark Russell, 2026-11-29).
- One row per argument name; each value the hosts hold, a repeated argument's whole list counting as one value, is offered as a variant with its host count (Mark Russell, 2026-12-14).
- A single host gets one row per operator argument with the include switch, which sets aside the convergence spec's § 13 non-goal (Mark Russell, 2026-12-14).
- Kernel argument values are editable, on a single host and in a fleet, through the config file variant edit ops (Mark Russell, 2026-12-14).

The rest is implementation detail proposed here: bare flag and empty assignment shown literally (§ 4.3); what an edit accepts, and a typed value as a hostless variant (§ 4.6); a refined host voting with its selected value (§ 4.4); tallies on every snapshot, `disposition` and `selected` on the tally, and one `image_kargs` builder with canonical spelling (§ 5.1, § 5.2); an unwritable value listed and not offered (§ 5.2); fleet rows in `system_tuning` (§ 6).

## 10. Landings, tests and changelog

**Two landings.** The single host roughly doubles the Rust work (tallies at scan, the render's switch to tallies, the merge reading host tallies, single-host projection and ops), and editing adds a validator and the first edit control in the UI, so the work splits where the UI changes:

- **Landing A, pipeline and single host.** The tally type and load check; tallies in `decide_host`; `image_kargs` and the render reading it; the fleet merge reading host tallies with host agreement; `SetInclude`, `EditVariant` and `DiscardVariant` on both snapshots and `SelectVariant` on a fleet, with the edit validator; materialization, typed values included; the single-host context items, which need only the UI's `ItemId` type. The fleet's read-only list keeps working, built from the new tally (carried is "included"). Schema 39.
- **Landing B, fleet rows and the edit field.** The aggregate rows and variants, removal of the read-only list and its DTOs, `VariantView`, the edit field on both views and the `typed_value` catalog entry, fixtures, docs. Landing A's edit ops are reachable only through the API until then.

Tests: the convergence spec's § 6.6 examples still hold under the new types; `image_kargs` reads back, through `kernel_args`, the name and value of every included selection, for bare, empty, quoted and repeated values; a single-host scan's tallies match its operator arguments and its default export writes the same entries as before, up to canonical spelling; an exclusion on a single host, and a reselection and an exclusion in a fleet, change the kargs.d file as § 5.3 shows, and excluding every argument removes the file and the Containerfile block; a refined host's exclusion excludes the fleet row through host agreement; a selection while excluded ships nothing; `SelectVariant` naming an unwritable or unknown value is 422, and on a single host 400; `EditVariant` accepts `nosmt`, `nosmt=`, a quoted value and a repeated argument and writes each as typed, converges on a host's value when one is typed, and is 422 for another argument's name, an empty line, an unclosed quote, a control character and a redaction placeholder; `DiscardVariant` of a typed value restores the winner, and of a host's value is 400; a typed value survives export and reopen and ships; a refined host's typed value is counted for that host in the fleet; a refined export of either kind reopens with its choices; fleet parity with no ops holds.

Changelog: `**Breaking:**` the snapshot schema is 39 because kernel argument tallies are on every snapshot and record a decision; re-scan and re-aggregate. Added: in refine, a kernel argument can be excluded, on a single host and in a fleet, and given a new value typed in refine; in a fleet it can also take another value its hosts have. Changed: the kargs.d file writes each argument in a canonical spelling. Docs: `docs/how-to/aggregation.md:335-336` and the `known-limitations.md` entry at `98-102` are rewritten, `docs/how-to/review-and-refine.md` gains the single-host switch and the edit field, and `docs/reference/snapshot-schema.md` follows the type.

## 11. Follow-up outside this design

**Whether the filter should drop more installer-written names.** The item's own example, and the convergence spec's, is `rd.md.uuid`, an argument the installer writes for a root on md RAID (*recalled, not checked on a host*), like `rd.lvm.lv` and `rd.luks.uuid`, which are filtered. On two hosts with different arrays the per-host rule does not apply (it needs three), so today the fleet carries one host's array UUID to both, and a single host carries its own into an image other machines may install. `rd.lvm.vg`, `rd.luks.name` and `rd.dm.uuid` look like the same class. With this design the operator can at least switch such a row off; whether the filter should drop them by default is a separate follow-up, starting from a check on a RAID VM.

## 12. Strongest case against

On a fleet, `cmdline` is derived from the tallies, and code that writes one without the other drifts. This design narrows the risk to display: nothing that writes kargs.d reads a fleet's `cmdline`. Dropping the fleet `cmdline` and having the audit and HTML reports call `image_kargs` would remove it entirely, at the cost of those reports branching on single host and fleet.

The single host gains a row per argument for a choice most operators never make, and the scan now writes tallies a single host did not need before. The alternative was one read-only line; it is simpler, and it is where the item's complaint (editing kargs.d after export) stays true for single hosts.

Editing lets the operator write any value for a known argument, and inspectah cannot check that the kernel accepts it: the validator proves only that the value is written exactly as typed. A mistyped `hugepages=40966` ships. That is the same trust a config file edit gets, and the row still shows the hosts' values beside the typed one.

The value chooser makes it one click to ship one host's `ip=` or other per-host argument to every host, with no confirmation, where today that row is simply not carried. That matches how a `per_host_content` config row is included today, which also needs no confirmation.

Evidence that would change the design: an operator report that a canonical respelling broke a boot (that would argue for storing each host's spelling), or the drift risk showing up in review (that would argue for removing the fleet `cmdline`).
