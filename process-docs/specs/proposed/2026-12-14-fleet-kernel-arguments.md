# Fleet Kernel Arguments: an Include Switch and a Value Choice

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-14 |
| Status | Proposed. § 9 lists what is decided and what is open for Mark. |
| Scope | In a fleet, each kernel argument becomes a row with the include switch and the variant chooser the default target and the tuned profile already have. The snapshot change that records the choice, the refine ops, the aggregate API row, the UI, and how the fleet's kargs.d file is built from the choices. |
| Out of scope | Editing kernel arguments on a single host (§ 4). Free-text entry of a value no host has. Any change to how a fleet merges arguments beyond recording a disposition and a selection. Any change to which arguments the bootloader filter removes (§ 11 notes one gap). |
| Decisions it implements | Kernel arguments in a fleet get the row's include switch and the fleet's variant chooser, as the default target and the tuned profile do (Mark Russell, 2026-11-29; decision 45 of the convergence spec). Arguments merge one by one and the most prevalent value wins (Mark Russell, 2026-11-24). The switch plus radio group control, with "none" being the switch turned off (Mark Russell, 2026-11-29; decision 40). |
| Prerequisite | The convergence spec's fleet rows, `process-docs/specs/implemented/2026-11-29-aggregate-contract-convergence.md`. Met: implemented in 0.9.1-beta.1. |
| Backlog item | `inspectah-fleet-kernel-arguments-need-a-switch-and-a-value-chooser`. |
| Verified | Code read at inspectah `5a111046a` (2026-12-14). Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Problem

On five hosts, three with `hugepages=1024` and two with `hugepages=2048`, the fleet image gets `1024`, and refine shows it as "3 of 5 hosts". The operator cannot exclude the argument or pick `2048`. The only route is to edit the generated kargs.d file after export, where nothing records the choice and the next export overwrites it.

## 2. What the code does today

- **Collection.** The scan reads `/proc/cmdline` and nothing else for arguments (`crates/collect/src/inspectors/kernelboot.rs:68-89`), and stores it whole in `kernel_boot.cmdline`. It does not record which arguments a base image or bootc would set. The only base-image arguments the snapshot holds are the SELinux ones from the base's kargs.d (`baseline.selinux.kernel_args`, read in `crates/pipeline/src/render/audit.rs:1252-1268`).
- **Parsing and the filter.** `kernel_args` splits a line as the kernel's `next_arg` does (`crates/core/src/cmdline.rs:79`); a bare flag has `value() == None`, an empty assignment `Some("")` (`cmdline.rs:50-53`). `operator_kargs` (`crates/pipeline/src/render/safety.rs:593-601`) drops every argument named in `KARGS_BOOTLOADER_NAMES` (`safety.rs:498-514`: `ro`, `rhgb`, `quiet`, `splash`, `nosplash`, `noplymouth`, `root`, `rd.lvm.lv`, `rd.luks.uuid`, `resume`, `BOOT_IMAGE`, `initrd`, `LANG`, `console`, `crashkernel`) or `KARGS_SELINUX_NAMES` (`selinux`, `enforcing`, `autorelabel`), and any argument holding a control character or the Latin-1 space.
- **The fleet merge.** `decide_fleet` calls `kernel_arguments` (`crates/pipeline/src/defaults/fleet.rs:139`, body `606-663`). It groups each host's operator arguments by name with `kernel_name_eq` (`-` equals `_`), takes a host's value as the ordered list of every occurrence of the name, and hands each name to core's `fleet_kernel_argument` (`crates/core/src/defaults/rules.rs:635`). That ranks values by host count with a `value_hash` tie break and sets `carried` and a `reason`: `not_on_every_host`, `per_host_content`, or `unwritable_kernel_argument` when the winning host's spelling cannot stand beside another argument. The merge then writes the carried arguments into the fleet's `kernel_boot.cmdline`, each occurrence spelled as the first host holding the winning value wrote it (`fleet.rs:651-662`), and stores the tallies in `kernel_boot.argument_tallies`.
- **The tally type.** `ArgumentTally { name, carried, reason, values }` (`crates/core/src/types/kernelboot.rs:127-145`), with `values: Vec<ValueEntry<Vec<Option<String>>>>` in rank order. It has no disposition and no selection.
- **The render.** Single host and fleet alike, the render reads only `kernel_boot.cmdline`. `kargs_toml` (`crates/pipeline/src/render/configtree.rs:1566-1580`) writes `/usr/lib/bootc/kargs.d/inspectah-migrated.toml` (`KARGS_PATH`, `configtree.rs:67`) with a fixed header and one TOML string per carried argument, leaving out redacted ones, which `owed_kernel_arguments` names (`configtree.rs:1543`). The Containerfile writes its kargs block only when that file is staged (`crates/pipeline/src/render/containerfile.rs:2644-2658`).
- **Refine and the API.** There is no `ItemId` for an argument (`crates/refine/src/types.rs:39-160`). The aggregate view sends a separate read-only `kernel_arguments` list (`crates/web/src/aggregate_handlers.rs:64-66`, built at `1784-1807`), and the comment at `1977-1980` says Kernel & Boot has no item list. The UI shows that list under System Tuning (`crates/web/ui/src/components/AggregateApp.tsx:956-961`, `KernelArgumentList` in `aggregate/FleetLists.tsx:68-108`).
- **The value rows this design copies.** The tuned profile keeps its values in `kernel_boot.tuned_values` and the selected one in `tuned_active`. `SelectVariant` on `ItemId::TunedSelection` is validated against the listed value hashes (`crates/refine/src/aggregate/variant_ops.rs:122-162`) and materialized into `tuned_active`, setting `edited` only when the shipped value changes (`variant_ops.rs:175-211`). The API row uses `value_variants` (`aggregate_handlers.rs:2672`), and the UI's `VariantView` treats `DefaultTarget` and `TunedSelection` as value kinds with no diff (`VariantView.tsx:31-41`).
- **A single host.** The command line is one read-only context item titled "Kernel cmdline", holding the whole raw line (`crates/web/src/adapter.rs:1416-1431`, fed by `crates/refine/src/projection/reference.rs:427`).

## 3. Design summary

Each `ArgumentTally` gains a disposition and a selected value, so each argument is a row like the tuned profile. The fleet's `cmdline` stops being the merge's private output and becomes a function of the tallies: one pipeline function builds it from the included rows and their selected values, and both the merge and refine's projection call it. The render does not change. The choice lives in the exported snapshot, so it survives a reopen and needs no edit to the generated file.

## 4. The five questions

### 4.1 Item identity

**Recommendation.** One row per argument name, as the merge already groups them: `ItemId::KernelArgument { name }`, where `name` is the tally's `name` and an op matches it with `kernel_name_eq`. An argument repeated on a line is still one row, and its value is the whole ordered list: `rd.md.uuid=A rd.md.uuid=B` is one value of two parts, as § 6.6 of the convergence spec already tallies it.

**Alternative.** One row per occurrence, `{ name, index }`. Rejected: an index means nothing across hosts (one host writes `A B`, another `B A`, a third only `A`), so two hosts' "second occurrence" are not the same thing, and the merge would need a second grouping rule. Implementation detail, not open.

### 4.2 Excluding per name or per occurrence

**Recommendation.** Per name. Turning the switch off drops every occurrence of the argument. Dropping one occurrence of a repeated argument is a value choice, available when some host holds that shorter list.

**Alternative.** Per occurrence, letting the operator build `rd.md.uuid=A` alone when no host has it. That is a value no host has, which decision 40 rules out for the value rows (convergence § 13), and repeated operator arguments are rare: the operator can add one line to kargs.d by hand. **Open for Mark** only if he wants per-occurrence editing; the recommendation follows from decisions already made.

### 4.3 A bare flag and an empty assignment

**Recommendation.** They are already two values in the tally (`null` and `""`, `kernelboot.rs:138-144`), so they are two options in the radio group. Each option's display text is the argument as it would be written, `nosmt` and `nosmt=`, built by the same function the line builder uses (§ 5.2), so what the operator picks is what ships. No extra label.

**Alternative.** Add a catalog label such as "empty value" beside the `=` form, as a wire key the UI translates. It helps a reader who misses a trailing `=`, at the cost of one catalog entry. The case is rare on real hosts. Implementation detail, not open; flagged in case a reviewer thinks the trailing `=` is too easy to miss.

The item's example `quiet` / `quiet=` never reaches a row: `quiet` is in `KARGS_BOOTLOADER_NAMES`, so the filter drops it before the merge. `printk.time` / `printk.time=` is a real example.

### 4.4 The single-host view

**Recommendation.** Unchanged. The single host keeps its one read-only "Kernel cmdline" item and carries every operator argument, as convergence § 13 lists ("Editing kernel arguments on a single host" is a non-goal). A single-host `SetInclude` or `SelectVariant` naming `KernelArgument` is refused with 400, as `SelectVariant` on a value row is today on a snapshot with no value list (`variant_ops.rs:150-158`).

**Alternative.** Give a single host the same rows with a switch and no radio group, as the default target has on a single host. That needs the scan to write one-host tallies, the single-host page to gain a list it does not have, and the fleet merge to read a refined host's exclusions as host agreement (§ 4.4 of the convergence spec), none of which a fleet needs. It is the more uniform result, and the work is mostly in the single-host UI. **Open for Mark:** whether single-host argument editing is wanted at all; if so, it is its own follow-up.

### 4.5 The control

**Recommendation.** Reuse the switch and the variant chooser exactly as the tuned profile does. The switch decides whether the image sets the argument; the radio group decides which value. "None" is the switch off. Selecting a value while the switch is off leaves it off and shows the existing line saying the selection applies once the row is included. A selection keeps the include and the reason and sets `edited` when it changes the shipped value. "Exclude all" turns the switch off and leaves the selection. The radio group's accessible name names the argument (`hugepages value`), since a fleet shows many of these rows. Decided (decision 40), not open.

**Alternative.** A multi-select of occurrences per argument. Rejected for the reason in § 4.2.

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

`selected` holds the value itself, as `tuned_active` holds the profile name, so `value_variants` (`aggregate_handlers.rs:2672`) works unchanged. Load refuses a tally whose `selected` is not one of its `values`. The merge sets `selected` to the winner and the disposition to `Decided { include, reason, edited: false }` from what `fleet_kernel_argument` decides today: included, or excluded with `not_on_every_host`, `per_host_content` or `unwritable_kernel_argument`. No new reason. Schema goes from 38 to 39.

### 5.2 Building the fleet's line

One pipeline function, `fleet_cmdline(&[ArgumentTally]) -> String`, writes the included tallies in tally order (first appearance, hosts in hostname order, as today), each occurrence of the selected value spelled canonically: `name` for a bare flag, else `name=value` when it reads back as itself beside another argument, else `name="value"` (the canonical tail of `standalone_spelling`, `safety.rs:538-548`). `decide_fleet` calls it in place of the line assembly at `fleet.rs:651-662`, and refine's materialization calls it after applying the kernel argument ops, so the render keeps reading `kernel_boot.cmdline` and has one path for single host and fleet.

**Recommendation: canonical spelling.** The tally holds parsed values, not each host's raw text, and the kernel reads `audit="1"` and `audit=1` the same way. The spelling of a quoted value can change from today's fleet output; the kargs.d file then reads more like a hand-written one.

**Alternative.** Store each value's first-holder spelling in the tally, keeping today's spelling exactly. One more field per value, kept only to preserve quoting the kernel ignores. Implementation detail, not open.

**An unwritable value** (an odd number of `"`, so no spelling closes it) is listed with its hosts but is not an option, as an unmanaged entry whose bytes no input holds is listed and not offered (convergence § 6.2). When the winner is unwritable, the row keeps today's exclusion with `unwritable_kernel_argument`, and a `SetInclude` that would include it is refused with 422 until a writable value is selected. This only arises from a malformed host line, so it gets no UI of its own beyond the reason the row already shows (cut as an edge case).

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

The Containerfile is unchanged: its kargs block is the same five lines whenever the file is staged (`containerfile.rs:2647-2656`), and disappears when every argument is excluded, because `kargs_toml` returns `None` for an empty line. No comment names an excluded or reselected argument, in the kargs.d file or the Containerfile; refine's view and the exported snapshot are the record. The audit report's "Kernel Command Line" shows the fleet's built line (`audit.rs:831-836`), so it reflects the choices. A redacted argument behaves as today: carried in the line, left out of kargs.d, named by the owed notice; turning it off removes it from the notice.

### 5.4 How the choice survives

Refine's export writes the projected snapshot (`crates/refine/src/session.rs:5966-5975`), so the tallies carry the disposition and `selected`, and the built `cmdline` matches them. Reopening the export in refine shows the same choices with no ops replayed. Nothing depends on editing the generated kargs.d file.

## 6. Refine and the API

- **Ops.** `SetInclude { item_id: KernelArgument { name } }` edits the tally's disposition with `edit_include` (`session.rs:292`). `SelectVariant` on it takes the `value_option_hash` of one listed writable value, the same SHA-256 of the value's JSON that the merge ties by; any other hash is 422. `EditVariant` and `DiscardVariant` on it are 400, as for the other value rows. `VariantProjectionState` gains a map from argument name to selected hash and a per-name reselected flag, as `selected_tuned` and `tuned_reselected` (`variant_ops.rs:95-105`).
- **Rows.** Each tally becomes an `AggregateItem` in the `system_tuning` section, where the read-only list sits today: its disposition, its advisories (`ArgumentTally::advisories`, unchanged), a prevalence computed from the tally (hosts holding any value, out of the fleet), and `variants` from `value_variants` with the display text of § 4.3. The `kernel_arguments` list and its DTOs (`AggregateKernelArgument`, `AggregateKernelArgumentValue`) go.
- **Placement, a small UX call.** `system_tuning` keeps the rows where operators find them now. The alternative is a fleet `kernel_boot` section, matching where a single host shows its line; it adds a section the fleet sidebar does not list today. Not blocking; flagged.
- **Translation.** No new prose in the snapshot or the API. Reasons and advisories are existing wire keys. The option display text is the argument's literal text, not a sentence.

## 7. UI

`VariantView`'s `VALUE_KINDS` gains `KernelArgument`, and its accessible-name switch names the argument. `KernelArgumentList` and its use in `AggregateApp.tsx` go; the rows render through `AggregateSectionContent` like any other. Fixtures under `src/__tests__/fixtures/system-tuning/` are updated.

## 8. Arguments never offered

Today the filter decides, before the merge, by name: the bootloader, installer and base-image names and the SELinux names in § 2, plus arguments with control characters or the Latin-1 space. None of them is tallied, so none becomes a row, and this design keeps that. The collector does not know which arguments the target base image or bootc sets (§ 2), so inspectah cannot say "the base sets this" for any other argument; this design does not add that. `/etc/default/grub` stays a config row with its existing advisory (`crates/pipeline/src/default_grub.rs`).

## 9. Decisions

### 9.1 Decided

- The switch and variant chooser for fleet kernel arguments (Mark Russell, 2026-11-29).
- Most prevalent value wins, per argument (Mark Russell, 2026-11-24).
- "None" is the switch off; no free-text values (Mark Russell, 2026-11-29).

### 9.2 Proposed, implementation detail

- One row per name; a repeated argument's value is its ordered list (§ 4.1).
- Bare flag and empty assignment are two options shown literally (§ 4.3).
- `disposition` and `selected` on the tally; the fleet line built from the tallies by one function, spelled canonically (§ 5.1, § 5.2).
- An unwritable value is listed and not offered (§ 5.2).
- Rows in `system_tuning` (§ 6).

### 9.3 Open for Mark

1. **Per-occurrence exclusion** (§ 4.2). Recommendation: no, per name only.
2. **Single-host argument editing** (§ 4.4). Recommendation: not in this item; a single host stays one read-only line.

## 10. Landing, tests and changelog

**One landing.** The DTO change removes the list the UI reads, so the API and the UI move together, and the UI part is small because `VariantView` already does value rows. Rough split of the work inside it: core type and load check; `fleet_cmdline` and the merge; refine ops and materialization; aggregate rows; UI and fixtures; docs.

Tests: the convergence spec's § 6.6 examples still hold under the new types; `fleet_cmdline` reads back, through `kernel_args`, the name and value of every included selection, for bare, empty, quoted and repeated values; a reselection and an exclusion change the kargs.d file as § 5.3 shows, and excluding every argument removes the file and the Containerfile block; a selection while excluded ships nothing; `SelectVariant` naming an unwritable or unknown value is 422, and both ops are 400 on a single host; a refined fleet export reopens with its choices; fleet parity with no ops holds.

Changelog: `**Breaking:**` the snapshot schema is 39 because each fleet kernel argument tally changed; re-scan and re-aggregate. Added: in fleet refine, a kernel argument can be excluded or given another value its hosts have. Changed: a fleet's kargs.d file writes each argument in a canonical spelling. Docs: `docs/how-to/aggregation.md:335-336` and the `known-limitations.md` entry at `98-102` are rewritten; `docs/reference/snapshot-schema.md` follows the type.

## 11. Findings outside this design

- **`rd.md.uuid` is not filtered.** The item's own example, and the convergence spec's, is an argument the installer writes for a root on md RAID (*recalled, not checked on a host*), like `rd.lvm.lv` and `rd.luks.uuid`, which are filtered. On two hosts with different arrays the per-host rule does not apply (it needs three), so today the fleet carries one host's array UUID to both, and a single host carries its own into an image other machines may install. `rd.lvm.vg`, `rd.luks.name` and `rd.dm.uuid` look like the same class. Worth a check on a RAID VM; it is a filter question, not part of this design.
- **The single-host cmdline subtitle slices bytes.** `adapter.rs:1418-1419` takes `&cmdline[..77]`, which panics when byte 77 falls inside a multibyte character. Unrelated to this design.

## 12. Strongest case against

The tallies become a second source of truth beside `cmdline`, which is now derived from them, and any code that writes one without the other drifts. The alternative that avoids it is to have the render read the tallies on a fleet and drop the fleet `cmdline`, at the cost of a second render path for kernel arguments. This design picks one render path and one builder called from both places; a load check that a fleet's `cmdline` equals `fleet_cmdline(tallies)` would close the gap if a reviewer judges the drift risk real.

Second, the value chooser makes it one click to ship one host's `ip=` or other per-host argument to every host, with no confirmation, where today that row is simply not carried. That matches how a `per_host_content` config row is included today, which also needs no confirmation.

Evidence that would change the design: real fleets where repeated arguments with differing subsets are common (that would argue for per-occurrence editing), or an operator report that a canonical respelling broke a boot (that would argue for storing each host's spelling).
