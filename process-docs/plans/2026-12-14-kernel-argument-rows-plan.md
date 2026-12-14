# Kernel Argument Rows Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Every code task is test-first: write the failing test the task names, run it and see it fail for the stated reason, then implement.

**Goal:** each operator kernel argument becomes a row with the include switch, on a single host and in a fleet; a fleet row offers every value its hosts hold through the variant chooser; both views take a typed value through the config variant edit ops; the kargs.d file is built from the rows.

**Spec:** `process-docs/specs/proposed/2026-12-14-fleet-kernel-arguments.md` at `48d040565`. This plan cites it as "§ N" and does not restate it: read the section a task names before starting the task. Where a task needs something the spec does not settle, the task says so and points to [Open points](#open-points); do not decide it in code.

**Architecture:** spec § 3. The three landings are the spec's § 10 (Mark Russell, 2026-12-14). Line numbers in the spec were read at `c15f92ba4`, and no code has changed since; the symbol name is the identifier.

**Tech Stack:** Rust (`serde`, `thiserror`, `insta`), the React UI under `crates/web/ui` (Vitest, Playwright, PatternFly 6).

**Implementer key.** Each task is marked **[Rust]**, **[Frontend]**, **[Rust + Frontend]** (one commit must touch both, because the pre-commit hook runs the cargo gates and Vitest on the same commit), or **[Docs]**.

## Landings

| Landing | Tasks | Branch | Lands |
|---|---|---|---|
| A, snapshot, merge, render and refine ops | A1 to A9 | `feat/kernel-argument-rows-a` | after A9 |
| B, single-host rows and the editor | B1 to B7 | `feat/kernel-argument-rows-b`, cut from `main` after A lands | after B7 |
| C, fleet rows | C1 to C7 | `feat/kernel-argument-rows-c`, cut from `main` after B lands | after C7 |

Each landing ends with its docs task, committed on the landing's branch as a docs-only commit, so `land` brings the code, the CHANGELOG entry and the docs to `main` together and `main` never holds one without the other. The landing's review seat approves the branch before `land`. B and C run in order: B adds the catalog label, `errorText`'s typed fields and `KernelArgumentEditor` that C reuses.

## Global Constraints

- **No compatibility code** (Mark Russell, 2026-11-20). Schema 38 snapshots are refused, not upgraded. The CHANGELOG entry says to re-scan and re-aggregate.
- **Wire keys, not prose** (§ 6.7). Every new reason, refusal and label is a catalog key with typed fields; edit `crates/core/src/catalog/en.json`, copy it over `crates/web/ui/src/catalog/en.json`, and follow `process-docs/skills/catalog.md` for each new enum variant.
- **Test a kargs.d file by parsing it,** never by `contains` (`process-docs/skills/kernel-arguments-file.md`): read it back with `toml` and each entry through `kernel_args`.
- **Fixtures.** Where a fixture can be recorded from the real handler on a small snapshot, it is; the rest round-trip through their DTO (`process-docs/skills/e2e-fixtures-are-hand-maintained.md`). Re-record commands: `UPDATE_SYSTEM_TUNING_FIXTURES=1 cargo test -p inspectah-web --test integration system_tuning_fixtures_test::` and `UPDATE_E2E_FIXTURES=1 cargo test -p inspectah-web --test integration e2e_fixtures_test::`. Read every re-recorded diff; a change outside the kernel argument fields and the schema version is a regression until explained.
- **Worktree discipline** (code tasks): work only in the worktree the orchestrator names. Before each Cargo command or `git commit`, unset `CARGO_TARGET_DIR` in the same shell. Iterate with crate-scoped tests: `cargo test -p <crate> --lib <filter>` or `cargo test -p <crate> --test integration <filter>`; a new integration test file is declared in that crate's `tests/main.rs`. Frontend: from `crates/web/ui`, `npx vitest run <path>` and `npx playwright test <spec>`. Do not run fmt, clippy or the workspace suite separately: the pre-commit hook runs them, and Vitest when a commit touches `crates/web/ui/`, and refuses while a non-docs file is unstaged or untracked. Playwright is not in the hook: run the spec the task names and report its result. Commit with `git add <paths>` and `git commit -F <file>`; report the hook's per-gate lines. Never `--no-verify`.
- **Commits:** `type(scope): description`, imperative, body says why, one trailer `Assisted-by: <tool> (<model>)`, never `Co-Authored-By:`. No person, team or reviewer names in commits, comments or docs.
- **Rendered, error and catalog text** follows the voice rules: no em dashes, not "shape", not "immutable".

## Review Focus

1. **A kargs.d entry the kernel reads differently from the row.** Every written entry reads back through `kernel_args` as the row's name and selection, in `argument_order`. A2 and A3, `kargs_plan_reads_back`.
2. **A snapshot that loads with rows the render cannot honor.** Each § 5.1 load check refuses through `InspectionSnapshot::load` and `to_validated_json`. A2, `kernel_argument_load_checks`.
3. **An edit that ships something other than what was typed.** The § 4.6 checks run in order, each refusal names its key, and an accepted edit writes exactly the parsed value. A6, `edit_refusals_in_order`, `edit_accepts`.
4. **A typed value lost or orphaned across export and reopen.** A6 and A8, the seeded state and the edit, export, reopen cycles on both kinds of snapshot.
5. **Fleet counts that disagree with what each host's export would ship.** A8, `counts_from_refined_exports`.
6. **A fleet `cmdline` that drifts from its tallies** (§ 12). A3 and A5: after every kernel argument op the fleet's `cmdline` equals `kargs_plan(..).written` joined by spaces.

---

## File structure

| File | Responsibility |
|---|---|
| `crates/core/src/cmdline.rs` | `canonical_spelling` (A1) |
| `crates/core/src/types/kernelboot.rs` | `ArgumentTally` with `disposition`, `selected`, `aggregate`; `ArgumentSelection`; `KernelBootSection.argument_order`; `ArgumentTally::advisories` at the selection (A2, A7) |
| `crates/core/src/snapshot.rs` | `SCHEMA_VERSION` and `MIN_SCHEMA` 39; the § 5.1 load checks (A2) |
| `crates/core/src/aggregate/{merge.rs,facts.rs,advisories.rs}` | The fleet's tallies, counts and order from the hosts' rows; `RowKind::KernelArgument`; `host_cmdlines` goes; `item_tally` arm (A4, A7) |
| `crates/core/src/defaults/rules.rs` | `fleet_kernel_argument` split (A4) |
| `crates/pipeline/src/defaults/host.rs` | `decide_host` writes the single host's tallies and order (A2) |
| `crates/pipeline/src/defaults/fleet.rs` | The fleet pass decides the tallies through `value_verdict` and writes the fleet `cmdline` (A2 to A4) |
| `crates/pipeline/src/render/{configtree.rs,safety.rs}` | `KargsPlan`, `kargs_plan`; `kargs_toml`, `owed_kernel_arguments`, `unwritable_kernel_arguments` read it; `standalone_spelling`'s canonical tail calls core (A1, A3) |
| `crates/refine/src/types.rs` | `ItemId::KernelArgument`, `RefineError::KernelArgumentRefused` (A5, A6) |
| `crates/refine/src/aggregate/variant_ops.rs`, `crates/refine/src/session.rs` | Per-name projection state, seeding, `SetInclude`, `SelectVariant`, `EditVariant`, `DiscardVariant`, the edit validator, materialization (A5, A6) |
| `crates/web/src/error.rs` | Refusal bodies and `REFUSAL_KEYS` (A5, A6) |
| `crates/web/src/aggregate_handlers.rs` | Read-only list from the new tally (A2, A7); aggregate rows and `AggregateVariantOption.typed`/`unavailable` (C1); list and DTOs removed (C5) |
| `crates/web/src/{web_types.rs,adapter.rs}` | `ValueOrigin`, `ValueUnavailable`, `ArgumentValueDto`, `KernelArgumentDto`, `ViewResponse.kernel_arguments` (B1) |
| `crates/web/src/handlers.rs` | Exclude all over argument rows (B2) |
| `crates/web/ui/src/api/types.ts` | `ItemId` kind, DTO types, `errorText` typed fields (B3, C2) |
| `crates/web/ui/src/components/KernelArgumentEditor.tsx` (new) | The editor (B4) |
| `crates/web/ui/src/components/KernelArgumentSection.tsx` (new), `SystemTuningSection.tsx`, `MainContent.tsx` | Single-host rows, pending guard, failures, sidebar count (B5) |
| `crates/web/ui/src/components/aggregate/{VariantView.tsx,AggregateSection.tsx,AggregateItemRow.tsx}`, `AggregateApp.tsx`, `crates/web/ui/src/aggregate.css` | Fleet rows, editor in `VariantView`, refusal routing, wrapping and host disclosure (C2 to C4); `KernelArgumentList` in `FleetLists.tsx` goes (C5) |
| `crates/web/ui/e2e/kernel-arguments.spec.ts` (new) | Playwright and keyboard checks, both views (B6, C6) |

---

## Landing A: snapshot, merge, render and refine ops

After A: no new UI; the ops answer through the API alone; the default export writes today's entries in canonical spelling and, in a fleet, in the hosts' order (§ 10).

### Task A1: The canonical spelling in core [Rust]

Spec: § 5.1 (last paragraph), § 5.2 Spelling.

**Files:**
- Modify: `crates/core/src/cmdline.rs` (`canonical_spelling`), `crates/pipeline/src/render/safety.rs` (`standalone_spelling` keeps its raw-text branch and calls core for the canonical tail)

- [ ] **Step 1: Failing test** `canonical_spelling_table` (unit, `cmdline.rs`): bare flag, empty assignment, plain value, a value that needs quotes, a value with an odd number of `"` (no spelling); each spelling, followed by another word, reads back through `kernel_args` as the same name and value.
- [ ] **Step 2: Run** `cargo test -p inspectah-core --lib cmdline`. Expected: compile error.
- [ ] **Step 3: Implement.** Move the tail unchanged in behavior. `cargo test -p inspectah-pipeline --lib safety` still passes.
- [ ] **Step 4: Commit** `refactor(core): move the canonical kernel argument spelling into core`.

### Task A2: Tallies, order and schema 39 [Rust]

Spec: § 4.1, § 4.4 (Where the tallies come from), § 5.1 (type, order, load checks). This task changes the type and fills it from the existing inputs; the render still reads `cmdline` until A3, and the fleet still reads host lines until A4.

**Files:**
- Modify: `crates/core/src/types/kernelboot.rs`, `crates/core/src/snapshot.rs`
- Modify: `crates/pipeline/src/defaults/host.rs` (tallies and order from the redacted `cmdline`, through one pipeline helper that groups and values a host's line as § 4.4 says)
- Modify: `crates/pipeline/src/defaults/fleet.rs` (`kernel_arguments` writes the new fields: disposition from today's verdict, selection the winner as `Observed`, and the fleet order of § 5.1 built from each host's order; it reaches each host's order by running the same helper over `host_cmdlines` until A4 replaces that input). The order merge is one function A4 keeps.
- Modify: readers of `carried` and `reason`: `ArgumentTally::advisories`, `build_kernel_arguments` in `crates/web/src/aggregate_handlers.rs` ("carried" reads `disposition` include; the winner marker stays `i == 0` until A7)
- Fixtures: `testdata/e2e-fixture.tar.gz` (schema 39, and `argument_tallies` and `argument_order` as `decide_host` writes them for its `cmdline`; repack per `process-docs/skills/snapshot-schema-versioning.md`), `testdata/fixtures/gate-b/rhel10-single.json`, new `testdata/fixtures/snapshot/schema-38-kernel-arguments-without-decisions.json`, the schema literals the versioning skill lists, re-recorded System Tuning health fixtures, re-recorded `insta` snapshots that hold the kernel section
- Test: `crates/core/tests/snapshot_test.rs`, `crates/pipeline/tests/fleet_kernel_arguments_test.rs`, `crates/pipeline/tests/host_kernel_arguments_test.rs` (new)

- [ ] **Step 1: Failing tests.**
  - `host_tallies_match_operator_arguments`: a host with `hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt audit="1` gets one tally per name in first-occurrence order, each with one value listing `meta.hostname`, selection `Observed` of that value, `argument_order` naming every occurrence; `audit` is excluded with `unwritable_kernel_argument`; a filtered name (`root=`, `selinux=`) has no tally; a redacted value is tallied redacted.
  - `kernel_argument_load_checks`: one payload per § 5.1 load check, each refused by `InspectionSnapshot::load` and by `to_validated_json`, naming the argument and the rule.
  - `schema_38_is_refused` through the three loaders the versioning skill names, using the new schema-38 fixture.
  - `fleet_tallies_on_the_new_type`: the convergence spec's § 6.6 examples hold under the new types (§ 10).
  - `fleet_order_follows_the_hosts`: the § 5.1 order rule, including a later host adding a name no earlier host holds.
- [ ] **Step 2: Run** `cargo test -p inspectah-core --test integration snapshot_test::`, `cargo test -p inspectah-pipeline --test integration host_kernel_arguments_test::` and `cargo test -p inspectah-pipeline --test integration fleet_kernel_arguments_test::`. Expected: compile errors.
- [ ] **Step 3: Implement.** Both fields required with no serde default. Raise `SCHEMA_VERSION` and `MIN_SCHEMA` to 39 together. Re-record fixtures and read the diffs.
- [ ] **Step 4: Run** the filters and `cargo test -p inspectah-refine --test integration testdata_tarballs_load`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(core)!: record kernel argument decisions and order in schema 39`.

### Task A3: `kargs_plan` and the render [Rust]

Spec: § 5.2, § 5.3, § 4.4 (How kargs.d is built).

**Files:**
- Modify: `crates/pipeline/src/render/configtree.rs` (`KargsPlan`, `kargs_plan`; `kargs_toml`, `owed_kernel_arguments`, `unwritable_kernel_arguments` read it and no longer parse `cmdline`)
- Modify: `crates/pipeline/src/defaults/fleet.rs` (the fleet `cmdline` is `written` joined by spaces, § 5.2)
- Test: `crates/pipeline/tests/kargs_plan_test.rs` (new), `crates/cli/tests/kargs_file_export_test.rs`; re-record the gate B golden and any Containerfile `insta` snapshot whose kargs entries change spelling (`cargo insta review`; only kargs lines may change)

- [ ] **Step 1: Failing tests** (§ 10 Tests, Landing A, the render items; rows are set by editing the snapshot's tallies directly, since the ops come in A5):
  - `kargs_plan_reads_back`: bare, empty, quoted and repeated selections.
  - `untouched_order`: the single host and the five-host fleet of the interleaved huge-page line write the four entries in line order; a scan's default export writes the same entries in the same order as before, up to canonical spelling.
  - `redaction_owed`: a redacted argument is owed while included and leaves the notice when excluded; a repeated argument with one redacted occurrence is owed whole; all arguments redacted gives no kargs.d file, no Containerfile block and every one named.
  - `unwritable_counted`: an excluded `opt=a"b` row is counted by the notice and is in neither `written` nor `owed`.
  - `typed_occurrence_counts`: a typed selection with fewer and with more occurrences than the order holds (§ 5.2 Order).
  - `exclusion_and_reselection_change_the_file`: the § 5.3 outputs; excluding every argument removes the file and the Containerfile block; a selection on an excluded row ships nothing.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration kargs_plan_test::` and `cargo test -p inspectah-cli --test integration kargs_file_export_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.** `split_operator_kargs` stays for its other caller until [Open point 2](#open-points) is settled; the kargs writers stop calling it.
- [ ] **Step 4: Run** the filters. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render)!: build the kargs.d file from the argument rows`.

### Task A4: The fleet merge from the hosts' rows [Rust]

Spec: § 5.1 (The fleet merge, fleet order), § 4.1 (`ItemKey`), § 4.4 (A refined single host in a fleet).

**Files:**
- Modify: `crates/core/src/aggregate/merge.rs` (tallies from each host's selection, grouped and ranked, `aggregate` from `value_prevalence`; the fleet order from the hosts' `argument_order` through A2's order function)
- Modify: `crates/core/src/aggregate/facts.rs` (`RowKind::KernelArgument`; `record_own_mergers` records each host's decision per § 4.4; `write_tallies` writes each tally's `aggregate`; `MergedFacts.host_cmdlines` goes)
- Modify: `crates/core/src/defaults/rules.rs` (`fleet_kernel_argument` split: grouping and ranking to the merge, step 5 to `value_verdict`)
- Modify: `crates/pipeline/src/defaults/fleet.rs` (`kernel_arguments` decides each tally through `value_verdict` with the per-host rule, then excludes an unwritable winner; the host-line helper call goes)
- Test: `crates/core/tests/aggregate_merge_test.rs`, `crates/pipeline/tests/fleet_kernel_arguments_test.rs`, `crates/pipeline/tests/decide_fleet_test.rs`

- [ ] **Step 1: Failing tests.** Host snapshots are serialized and reloaded before the merge, with dispositions and typed selections set on their tallies by hand (A8 repeats these from real refine exports):
  - `host_decisions_counted`: an edited exclusion, an untouched host and a host with a typed value give the expected `included_on`, `edited_on` and `reasons`; the typed value is a fleet value held by its host.
  - `per_host_rule_is_final`: a `not_on_every_host` or `per_host_content` exclusion stays whatever the hosts include.
  - `unwritable_host_row_contributes_nothing`: a host row excluded with `unwritable_kernel_argument` and untouched contributes no decision.
  - `fleet_order_from_host_orders`: five hosts with the interleaved line keep the interleaving.
  - The convergence spec's § 6.6 examples still hold.
- [ ] **Step 2: Run** `cargo test -p inspectah-core --test integration aggregate_merge_test::` and `cargo test -p inspectah-pipeline --test integration fleet_kernel_arguments_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the filters and `cargo test -p inspectah-pipeline --test integration decide_fleet_test::`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(aggregate): merge kernel arguments from each host's rows`.

### Task A5: `SetInclude` and `SelectVariant` [Rust]

Spec: § 4.1, § 4.5, § 6.1 (`SetInclude`, `SelectVariant`, State, Materialization), § 6.4 (`kernel_argument_value_unwritable`, the refusal plumbing).

**Files:**
- Modify: `crates/refine/src/types.rs` (`ItemId::KernelArgument { name }`; `RefineError::KernelArgumentRefused { item_id, refusal }` with its first case)
- Modify: `crates/refine/src/aggregate/variant_ops.rs` (per-name state; `SelectVariant` validation and materialization; on a fleet, `cmdline` rewritten from `kargs_plan`), `crates/refine/src/session.rs` (`SetInclude` through `edit_include` on both kinds)
- Modify: `crates/web/src/error.rs` (the body form, `REFUSAL_KEYS`), `crates/core/src/catalog/en.json` and its UI copy (`kernel_argument_value_unwritable`)
- Test: `crates/refine/tests/kernel_argument_ops_test.rs` (new)

- [ ] **Step 1: Failing tests.**
  - `set_include_both_kinds`: excluding and including a row on a single host and a fleet; an unknown name is 422 `unknown target`; including an unwritable selection is 422 `kernel_argument_value_unwritable`.
  - `select_variant_fleet`: reselecting the two-host value over the three-host winner sets `edited` and keeps include and reason; an unwritable value is 422 `kernel_argument_value_unwritable`, an unknown hash 422, the op on a single host 400; selecting on an excluded row leaves it excluded.
  - `fleet_cmdline_follows_ops`: after each op the fleet `cmdline` equals `kargs_plan(..).written` joined.
  - `refusal_keys_are_catalog_keys` holds for the new key.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --test integration kernel_argument_ops_test::` and `cargo test -p inspectah-web --lib error`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the filters and `cargo test -p inspectah-refine --test integration value_choice_test::`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(refine): include, exclude and reselect kernel argument rows`.

### Task A6: `EditVariant`, `DiscardVariant` and the seeded state [Rust]

Spec: § 4.6 (all of it), § 6.1 (`EditVariant` and `DiscardVariant`), § 6.4 (the other six keys).

**Files:**
- Modify: `crates/refine/src/session.rs` (the § 4.6 checks in order, after the credential refusal; the `KernelArgument` branch of `EditVariant` validation; seeding from the opened snapshot before replay, and `build_variant_state` starting from it)
- Modify: `crates/refine/src/aggregate/variant_ops.rs` (`apply_edit` and `apply_discard` branches, discard validation against the projected include, materialization of `Typed`)
- Modify: `crates/refine/src/types.rs` (the remaining refusal cases), `crates/web/src/error.rs`, the catalog (six keys with their `name` and `value` fields)
- Test: `crates/refine/tests/kernel_argument_ops_test.rs`

- [ ] **Step 1: Failing tests.**
  - `edit_accepts`: `nosmt`, `nosmt=`, a quoted value and a repeated argument, each written as typed; a name differing only in `-` and `_`; a host's value, which converges on it and drops the typed value; an edit on an excluded row, recorded with the row still excluded.
  - `edit_refusals_in_order`: one case per § 4.6 check, each 422 with its key: credential content, a tab, a line break, a Latin-1 space, `audit="1`, `hugepages="4096`, another argument's name, an empty line, a redaction placeholder, and a value that does not read back as typed. One case trips two checks and gets the earlier key.
  - `discard`: a typed value restores the default (the host's on a single host, the winner in a fleet); a host's value is 400; an unknown hash is 422.
  - `discard_unwritable`: § 10's `opt=a"b` sequence, on both kinds, and again after exporting the included typed value and reopening: the refused discard leaves the row, the typed selection, the export and the undo history as they were; after the switch is turned off the discard succeeds and the row is excluded with `opt=a"b` selected and counted.
  - `typed_unwritable_repair`: typing a writable value on the `opt=a"b` row lets it be included and clears the count.
  - `seeded_typed_value`: on both kinds, edit, export, reopen, discard, export ships the default; edit, export, reopen, edit again, export ships the replacement; after the reopened discard, undo and redo restore and drop the typed value, keeping include and reason.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --test integration kernel_argument_ops_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.** The validator needs `KERNEL_LATIN1_SPACE`, private to `crates/pipeline/src/render/safety.rs` today: see [Open point 1](#open-points).
- [ ] **Step 4: Run** the filter and `cargo test -p inspectah-refine --test integration aggregate_variant_ops_test::`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(refine): type and discard a kernel argument value`.

### Task A7: Advisories at the selection and the read-only list [Rust]

Spec: § 6.5; § 10 Landing A (the read-only fleet list paragraph).

**Files:**
- Modify: `crates/core/src/types/kernelboot.rs` (`ArgumentTally::advisories`), `crates/core/src/aggregate/advisories.rs` (`RowKind::KernelArgument` arm of `item_tally`)
- Modify: `crates/web/src/aggregate_handlers.rs` (`build_kernel_arguments`: winner marker from the selection, a typed selection appended as an entry with no hosts and `winner: true`)
- Test: `crates/refine/tests/kernel_argument_ops_test.rs`, `crates/web/tests/aggregate_dto_test.rs`

- [ ] **Step 1: Failing tests.**
  - `reselection_moves_advisories_and_marker`: reselecting the two-host value through the API moves the advisories and the list's marker to it.
  - `typed_selection_advisory`: a typed selection gives `minority_winner` with `winner_hosts: 0`, no tie, and every host count unchanged.
  - `read_only_list_after_typed_edit`: the § 10 sequence on the five-host fleet of § 1 (edit to `hugepages=4096`, export, reopen), checked before the export and after the reopen.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --test integration kernel_argument_ops_test::` and `cargo test -p inspectah-web --test integration aggregate_dto_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.** Re-record the aggregate System Tuning and e2e fixtures if they change, and read the diff.
- [ ] **Step 4: Run** the filters. Expected: PASS.
- [ ] **Step 5: Commit** `feat(aggregate): read kernel argument advisories at the selection`.

### Task A8: Refined exports in a fleet, and parity [Rust]

Spec: § 4.4 (A refined single host in a fleet), § 10 Tests, Landing A (host decision counts, fleet parity).

**Files:**
- Test: `crates/refine/tests/kernel_argument_fleet_counts_test.rs` (new), `crates/refine/tests/export_parity_test.rs`

- [ ] **Step 1: Failing tests.**
  - `counts_from_refined_exports`: three single hosts refined through the session (an edited exclusion, untouched, a typed value), each exported and reloaded, merged: the expected `included_on`, `edited_on` and `reasons`; the typed value counted for its host; the counts survive the fleet's export and reopen.
  - `untouched_fleet_parity_with_kernel_arguments`: fleet parity with no ops holds for a fleet whose hosts hold the interleaved line and a redacted argument.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --test integration kernel_argument_fleet_counts_test::` and `cargo test -p inspectah-refine --test integration export_parity_test::`. Expected: PASS if A2 to A7 are right; a failure is a defect in them, fixed in this task with the test that pins it.
- [ ] **Step 3: Commit** `test(refine): kernel argument counts from refined host exports`.

### Task A9: Landing A docs, CHANGELOG and skills [Docs]

Spec: § 10 Changelog (Landing A), Docs (A).

**Files:**
- Modify: `CHANGELOG.md` `## [Unreleased]` under Changed and Fixed, per `process-docs/changelog-policy.md`, each entry at most 80 words:
  - Changed: `**Breaking: snapshot schema 39**`: kernel argument tallies and their order are on every snapshot and record a decision; a schema 38 snapshot, and a refine session or aggregate made from one, no longer loads. Re-scan the hosts and aggregate again.
  - Changed: the kargs.d file writes each argument in a canonical spelling, and a repeated argument with a redacted occurrence is owed whole.
  - Fixed: a fleet's kargs.d file keeps the hosts' order of interleaved arguments such as `hugepagesz` and `hugepages`.
- Modify: `docs/reference/snapshot-schema.md` (the `kernel_boot.argument_tallies` row and a new `argument_order` row, the kernel section description, and the schema 39 paragraph with the version it states; follows § 5.1)
- Modify: `process-docs/skills/kernel-arguments-file.md` (the fleet section: the merge reads host rows, `host_cmdlines` gone, canonical spelling in place of raw text, rows with dispositions; the redaction section: a row owed whole; `kargs_plan` as the one builder), `process-docs/skills/snapshot-schema-versioning.md` (39, and why 38 is refused), `process-docs/skills/variant-selection-carries-the-include.md` (the kernel argument row beside the default target and tuned profile), `process-docs/skills/codebase-layout.md` if a file was added
- Open: `docs/reference/output-artifacts.md:92` describes the kargs.d spelling and redaction rule this landing changes; the spec does not list it ([Open point 3](#open-points)).

- [ ] **Step 1:** Write the changes.
- [ ] **Step 2: Check.** `grep -rn "host_cmdlines\|fleet_kernel_argument\|schema 38\|are both 38" docs process-docs/skills` returns only historical schema paragraphs.
- [ ] **Step 3: Commit** (docs-only, on the landing branch) `docs: document kernel argument rows in the snapshot`.

---

## Landing B: single-host rows and the editor

After B: a single host's arguments are rows in System Tuning with the switch and the editor; Exclude all covers them on both kinds; the fleet still shows the read-only list.

### Task B1: The single-host DTO [Rust]

Spec: § 6.3, § 6.7, § 7 (catalog `typed_value`).

**Files:**
- Modify: `crates/web/src/web_types.rs` (`ValueOrigin`, `ValueUnavailable`, `ArgumentValueDto`, `KernelArgumentDto`, `ViewResponse.kernel_arguments`), `crates/web/src/adapter.rs` (built from the projected snapshot's tallies, in tally order)
- Modify: the catalog (`typed_value`, per `process-docs/skills/catalog.md`)
- Fixtures: re-record the single-host System Tuning fixtures; add a recorded session to `crates/web/tests/system_tuning_fixtures_test.rs` with argument rows (the interleaved huge-page line, one row with a typed value, one unwritable row); re-record `e2e/fixtures/single-host/view.json`
- Test: `crates/web/tests/system_tuning_fixtures_test.rs`, `crates/web/tests/fixture_round_trip_test.rs`

- [ ] **Step 1: Failing tests.** `kernel_arguments_view`: the § 6.3 example after an edit of `hugepages`; an empty list on a host with no operator argument; `unavailable` on the unwritable row's `observed` and `selected`; `hash` equals `value_option_hash` of the value and is what `DiscardVariant` accepts; the view after an op, undo, redo and reset.
- [ ] **Step 2: Run** `cargo test -p inspectah-web --test integration system_tuning_fixtures_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.** What an aggregate session's `/api/view` puts in `kernel_arguments` is [Open point 4](#open-points).
- [ ] **Step 4: Run** the filter and `cargo test -p inspectah-web --test integration fixture_round_trip_test::`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(web): serve a single host's kernel argument rows`.

### Task B2: Exclude all over argument rows [Rust]

Spec: § 6.6, § 4.5 (Exclude all), § 10 Tests, Landings B and C (Exclude all).

**Files:**
- Modify: `crates/web/src/handlers.rs` (System Tuning part of the bulk exclusion)
- Test: `crates/web/tests/aggregate_dto_test.rs` (fleet), a single-host case beside the existing System Tuning exclusion test

- [ ] **Step 1: Failing tests.** `exclude_all_tuning_covers_kernel_arguments`, on both kinds: every decided argument row turned off in the same batch as the tuned row, selections untouched (a typed value stays selected), one undo restores all; on a fleet the read-only list shows the result.
- [ ] **Step 2: Run** `cargo test -p inspectah-web --test integration exclude_all`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the filter. Expected: PASS.
- [ ] **Step 5: Commit** `feat(web): exclude kernel argument rows with System Tuning`.

### Task B3: UI types, catalog and refusal text [Frontend]

Spec: § 7 (first paragraph), § 6.3 (TS types), § 6.4 (last paragraph, `errorText`).

**Files:**
- Modify: `crates/web/ui/src/api/types.ts` (`ItemId` gains `KernelArgument`; `ArgumentValueDto`, `KernelArgumentDto`; `ViewResponse.kernel_arguments`; `errorText` passes the body's typed fields with the key), `crates/web/ui/src/catalog/en.json` (copied from core)
- Test: `crates/web/ui/src/api/__tests__/refusalText.test.ts`, `crates/web/ui/src/catalog/__tests__/catalog.test.ts`

- [ ] **Step 1: Failing tests.** `kernel_argument_names_differ` with `name` renders the sentence with the name filled; `kernel_argument_discard_unwritable` with `name` and `value`; a key with no fields is unchanged; existing refusals render as before.
- [ ] **Step 2: Run** `npx vitest run src/api/__tests__/refusalText.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the file and `npx vitest run src/catalog`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): fill refusal sentences from their typed fields`.

### Task B4: `KernelArgumentEditor` [Frontend]

Spec: § 7 The editor.

**Files:**
- Create: `crates/web/ui/src/components/KernelArgumentEditor.tsx`, `crates/web/ui/src/components/__tests__/KernelArgumentEditor.test.tsx`

- [ ] **Step 1: Failing tests,** each from § 7: the accessible names (`Edit hugepages value`, `New hugepages value`, `Apply hugepages value`, `Cancel`, `Discard typed hugepages value` only while a typed value is selected); opens on the selection's text; Enter applies, Escape cancels and returns focus; disabled while a request is in flight; a refusal keeps the draft and focus, sets `aria-invalid`, and the sentence sits in a live region named by `aria-describedby`; a refused discard shows the same way; the draft resets when the selection's hash changes; an applied edit or discard closes the editor and returns focus. Props carry the row's selection and callbacks; the owning view sends the ops.
- [ ] **Step 2: Run** `npx vitest run src/components/__tests__/KernelArgumentEditor.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the file. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): an editor for a kernel argument value`.

### Task B5: Single-host rows in System Tuning [Frontend]

Spec: § 4.4 (What the operator sees), § 4.5 (single host), § 7 Single host.

**Files:**
- Create: `crates/web/ui/src/components/KernelArgumentSection.tsx`
- Modify: `crates/web/ui/src/components/SystemTuningSection.tsx`, `MainContent.tsx` (pending guard keyed `["kernel-argument", name]`, failures, dropping kept failures after undo, redo or reset, routing a refused `SetInclude` to the row and a refused edit or discard to the editor), the sidebar's System Tuning count and the section's empty state
- Fixtures: `crates/web/ui/src/__tests__/fixtures/system-tuning/` (recorded in B1)
- Test: `crates/web/ui/src/components/__tests__/SystemTuningSection.test.tsx`, `crates/web/ui/src/components/__tests__/MainContent.kernel-arguments.test.tsx` (new)

- [ ] **Step 1: Failing tests,** reading the recorded fixtures: the switch named `Include hugepages`; the host's text whole and wrapped; a typed value with the `typed_value` label beside the host's text; an `unavailable` row shows the catalog label and sentence in place of the switch; the empty state and sidebar count include the arguments; a row showing the new state after an op, an undo, a redo and a reset; a refused `SetInclude` on the row's failure line, a refused edit in the editor.
- [ ] **Step 2: Run** `npx vitest run src/components/__tests__/SystemTuningSection.test.tsx src/components/__tests__/MainContent.kernel-arguments.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the files. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): single-host kernel argument rows`.

### Task B6: Single-host browser and keyboard checks [Frontend]

Spec: § 7 Acceptance (the single-host parts).

**Files:**
- Create: `crates/web/ui/e2e/kernel-arguments.spec.ts`
- Fixtures: a single-host e2e fixture with a typed value beside the host's, recorded by `e2e_fixtures_test` (add the preset to `crates/web/tests/e2e_presets.rs`), with an op response for an edit and a refusal

- [ ] **Step 1: Failing spec.** At 1280 and 1440 px wide: the host's value and the typed value show whole and wrapped; the section has no horizontal scroll (`scrollWidth <= clientWidth`); the editor and its refusal fit the row. Keyboard alone: toggle the switch, open the editor, edit and apply, cancel, discard, and undo from the page's Undo control.
- [ ] **Step 2: Run** `npx playwright test e2e/kernel-arguments.spec.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** fixes the spec finds.
- [ ] **Step 4: Run** the spec and `npx playwright test e2e/system-tuning.spec.ts e2e/responsive.spec.ts`. Expected: PASS.
- [ ] **Step 5: Commit** `test(ui): single-host kernel argument rows at desktop widths`.

### Task B7: Landing B docs, CHANGELOG and skills [Docs]

Spec: § 10 Changelog (Landing B), Docs (B).

**Files:**
- Modify: `CHANGELOG.md` `## [Unreleased]` Added: in refine, a single host's kernel arguments can be excluded and given a new value.
- Modify: `docs/how-to/review-and-refine.md` (the System Tuning part near line 489: the rows, the switch, the editor, the typed value label, Exclude all)
- Modify: `process-docs/skills/codebase-layout.md` (`KernelArgumentSection.tsx`, `KernelArgumentEditor.tsx`), `process-docs/skills/web-disposition-contract.md` (`ViewResponse.kernel_arguments`, the kernel argument refusal bodies)

- [ ] **Step 1:** Write the changes.
- [ ] **Step 2: Commit** (docs-only, on the landing branch) `docs: document single-host kernel argument rows`.

---

## Landing C: fleet rows

After C: each fleet argument is a System Tuning row with the switch, the variant chooser and the editor; the read-only list is gone.

### Task C1: Aggregate rows and their options [Rust]

Spec: § 6.2, § 4.3, § 6.5.

**Files:**
- Modify: `crates/web/src/aggregate_handlers.rs` (an `AggregateItem` per tally in `system_tuning` after the tuned row: disposition, advisories, `aggregate_prevalence_dto` of the tally's `aggregate`, `variants` from `value_variants` with § 4.3 display text and the typed value last; `AggregateVariantOption.typed` and `.unavailable`). The read-only list stays until C5.
- Fixtures: re-record the aggregate System Tuning fixtures; add a recorded aggregate session with a repeated argument, a typed value and an unwritable value
- Test: `crates/web/tests/aggregate_dto_test.rs`, `crates/web/tests/system_tuning_fixtures_test.rs`

- [ ] **Step 1: Failing tests.** `kernel_argument_aggregate_rows`: the § 6.2 example; a one-value row still has its `variants`; `nosmt` and `nosmt=` as two options with literal text; an unwritable option carries `unavailable`; the counts match the tuned row's fields.
- [ ] **Step 2: Run** `cargo test -p inspectah-web --test integration aggregate_dto_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the filter and the fixture tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(web): serve fleet kernel arguments as rows`.

### Task C2: Fleet rows in the chooser [Frontend]

Spec: § 7 Fleet (first four bullets), § 4.5.

**Files:**
- Modify: `crates/web/ui/src/api/types.ts` (`AggregateVariantOption.typed`, `.unavailable`), `crates/web/ui/src/components/aggregate/{AggregateItemRow.tsx,AggregateSection.tsx,VariantView.tsx}`
- Test: `crates/web/ui/src/components/aggregate/__tests__/{VariantView,AggregateSection,AggregateItemRow,VariantKinds}.test.tsx`

- [ ] **Step 1: Failing tests,** reading the recorded fixtures: the collapsed row named by the selected option's text, with the `typed_value` label when typed; a `KernelArgument` row opens `VariantView` at `variants.count == 1` in the flat and the zone layout; `VALUE_KINDS` has no diff for it; the radio group is named `hugepages value`; an `unavailable` option is disabled with the label named by `aria-describedby`; a `typed` option shows the label in place of the host count.
- [ ] **Step 2: Run** `npx vitest run src/components/aggregate/__tests__`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the directory. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): fleet kernel argument rows in the variant chooser`.

### Task C3: The editor in a fleet row, and refusal routing [Frontend]

Spec: § 7 Fleet (`VariantView` holds the editor; `onError` routing), § 7 The editor.

**Files:**
- Modify: `crates/web/ui/src/components/aggregate/VariantView.tsx`, `crates/web/ui/src/components/AggregateApp.tsx`
- Test: `crates/web/ui/src/components/aggregate/__tests__/AggregateApp.variants.test.tsx`, `crates/web/ui/src/hooks/__tests__/useAggregateMutation.test.ts`

- [ ] **Step 1: Failing tests.** The editor below the options, reached on a one-value row in both layouts; a refused `EditVariant` or `DiscardVariant` on a `KernelArgument` goes to that row's editor with the sentence and kept draft, not the page-level error; every other refusal still reaches the page-level error.
- [ ] **Step 2: Run** `npx vitest run src/components/aggregate/__tests__/AggregateApp.variants.test.tsx src/hooks/__tests__/useAggregateMutation.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the files. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): edit a fleet kernel argument value`.

### Task C4: Option wrapping and the host disclosure [Frontend]

Spec: § 7 Fleet (option wrapping bullet).

**Files:**
- Modify: `crates/web/ui/src/components/aggregate/VariantView.tsx`, `crates/web/ui/src/aggregate.css` (the option host line, `aggregate.css:397-404`)
- Test: `crates/web/ui/src/components/aggregate/__tests__/VariantView.test.tsx`

- [ ] **Step 1: Failing tests.** On a kernel argument option the value has no ellipsis class; host names sit behind `Show 40 hosts` with `aria-expanded`, which toggles the full list; other kinds keep today's one-line host list.
- [ ] **Step 2: Run** `npx vitest run src/components/aggregate/__tests__/VariantView.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the file. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): wrap kernel argument values and disclose their hosts`.

### Task C5: Remove the read-only list [Rust + Frontend]

Spec: § 6.2 (last paragraph), § 7 Fleet (`KernelArgumentList` goes).

**Files:**
- Modify: `crates/web/src/aggregate_handlers.rs` (the `kernel_arguments` field, `AggregateKernelArgument`, `AggregateKernelArgumentValue`, `build_kernel_arguments`, and the comment that Kernel & Boot has no item list where it is now wrong)
- Modify: `crates/web/ui/src/api/types.ts`, `crates/web/ui/src/components/AggregateApp.tsx`, `crates/web/ui/src/components/aggregate/FleetLists.tsx` (`KernelArgumentList`), their tests
- Fixtures: re-record the aggregate fixtures; update the hand-written aggregate e2e fixtures and hold them to the DTO with `fixture_round_trip_test`

- [ ] **Step 1: Failing test.** `aggregate_view_has_no_kernel_argument_list`: the aggregate view body has no `kernel_arguments` key, and the System Tuning section's items hold one row per tally.
- [ ] **Step 2: Run** `cargo test -p inspectah-web --test integration aggregate_dto_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.** `grep -rn "KernelArgumentList\|AggregateKernelArgument\|kernel_arguments" crates/web/src crates/web/ui/src` lists only the single-host field and the rows.
- [ ] **Step 4: Run** the filter, `cargo test -p inspectah-web --test integration fixture_round_trip_test::` and `npx vitest run src/components`. Expected: PASS.
- [ ] **Step 5: Commit** `refactor(web)!: drop the read-only fleet kernel argument list`.

### Task C6: Fleet browser and keyboard checks [Frontend]

Spec: § 7 Acceptance (the fleet parts).

**Files:**
- Modify: `crates/web/ui/e2e/kernel-arguments.spec.ts`
- Fixtures: an aggregate e2e fixture whose row value is a repeated argument over 120 characters held by 40 hosts, recorded where the harness can build that merge, otherwise written by hand and held to the DTO (the fixture rule in Global Constraints)

- [ ] **Step 1: Failing spec.** At 1280 and 1440 px wide: the 120-character value shows whole and wrapped; the section has no horizontal scroll; the host disclosure opens and closes; the editor and its refusal fit the row. Keyboard alone: toggle the switch, choose a value, open the editor, edit and apply, cancel, discard, and undo from the page's Undo control.
- [ ] **Step 2: Run** `npx playwright test e2e/kernel-arguments.spec.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** fixes the spec finds.
- [ ] **Step 4: Run** the spec and `npx playwright test e2e/aggregate.spec.ts e2e/system-tuning.spec.ts`. Expected: PASS.
- [ ] **Step 5: Commit** `test(ui): fleet kernel argument rows at desktop widths`.

### Task C7: Landing C docs, CHANGELOG and skills [Docs]

Spec: § 10 Changelog (Landing C), Docs (C).

**Files:**
- Modify: `CHANGELOG.md` `## [Unreleased]` Added: in a fleet, each kernel argument can be excluded, take another value its hosts have, or take a new value typed in refine.
- Modify: `docs/how-to/aggregation.md:335-336` (the read-only sentence becomes the row, the chooser and the editor), `docs/reference/known-limitations.md:98-102` (rewritten per § 10; the entry's workaround at line 108 is part of it)
- Modify: `process-docs/skills/web-disposition-contract.md` (the `kernel_arguments` list paragraph near line 577 becomes the System Tuning rows and the new option fields), `process-docs/skills/kernel-arguments-file.md` ("A fleet's arguments are read-only in this release" goes), `process-docs/skills/codebase-layout.md` (`FleetLists.tsx` without `KernelArgumentList`)
- Modify: this plan's marker and `process-docs/plans/README.md`, per the README's form

- [ ] **Step 1:** Write the changes.
- [ ] **Step 2: Check.** `grep -rn "read-only in this release\|KernelArgumentList\|cannot be edited" docs process-docs/skills` returns nothing about kernel arguments.
- [ ] **Step 3: Commit** (docs-only, on the landing branch) `docs: document fleet kernel argument rows`.

---

## Open points

The spec is silent on these; each needs a call before or during the task named.

1. **Where the validator reads the Latin-1 space byte** (A6). § 4.6 check 2 names `KERNEL_LATIN1_SPACE`, a private constant in `crates/pipeline/src/render/safety.rs`. Refine depends on pipeline, so making it public there works; moving it to `inspectah_core::cmdline` beside `canonical_spelling` also works. The spec names neither.
2. **The `/etc/default/grub` comparison after A3.** `settle_default_grub` compares the file with "what the kargs.d writer carries" through `split_operator_kargs` on the raw line (`process-docs/skills/kernel-arguments-file.md`). After A3 the writer is `kargs_plan`, which owes a repeated argument with one redacted occurrence whole, where the split treats each occurrence alone. At scan time the two differ only in that case. The spec lists the comparison as a reader of `cmdline` that writes nothing (§ 2) and says nothing about switching it to `kargs_plan`. A3 leaves it on `split_operator_kargs`.
3. **`docs/reference/output-artifacts.md:92`** describes the kargs.d spelling and which arguments are left out. Landing A changes both (canonical spelling, owed whole) and Landing B adds exclusion. § 10's docs list does not name the file.
4. **`kernel_arguments` on an aggregate session's `/api/view`** (B1). Aggregate sessions serve `/api/view` (the recorded `aggregate.view.json`). § 6.3 says the field is always present and built from the tallies, and is written for a single host; it does not say whether a fleet view fills it or sends it empty.
5. **The backlog item is stale.** `inspectah-fleet-kernel-arguments-need-a-switch-and-a-value-chooser` is still marked blocked on the convergence spec's second landing, which shipped in 0.9.1-beta.1 (§ Metadata, Prerequisite). It closes after Landing C.

## Backlog items

Read in the project's open backlog on 2026-12-14.

| Item | Still right | This plan |
|---|---|---|
| `inspectah-fleet-kernel-arguments-need-a-switch-and-a-value-chooser` | The ask is; the `blocked` flag is not (Open point 5) | **Closes** after Task C7 |
