# Kernel Argument Rows Implementation Plan

> ## Executed (2026-12-14)
>
> **Checkbox state below is not evidence.** Classified from the tree:
> - Landing A, snapshot, merge, render and refine ops: schema 39
>   (`2dc4e0b12`), the kargs.d file from the rows (`ab27c5af3`), the
>   fleet merge (`725ca64b4`), the refine ops (`3c9169ba2`, `f1eb810c6`),
>   docs (`1bfab01aa`).
> - Landing B, single-host rows and the editor: the rows served
>   (`2381df121`), the editor (`4d0dd7376`), the rows (`73ee37e07`),
>   docs (`f67efb2f8`).
> - Landing C, fleet rows: the rows served (`40a295b12`), the chooser
>   (`bb9bdd469`), the editor (`a625a0db1`), wrapping and the host
>   disclosure (`b675dcd2b`), the read-only list removed (`5c89520a0`),
>   the browser checks (`55e69440e`).

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Every code task is test-first: write the failing test the task names, run it and see it fail for the stated reason, then implement.

**Goal:** each operator kernel argument becomes a row with the include switch, on a single host and in a fleet; a fleet row offers every value its hosts hold through the variant chooser; both views take a typed value through the config variant edit ops; the kargs.d file is built from the rows.

**Spec:** `process-docs/specs/proposed/2026-12-14-fleet-kernel-arguments.md` at `48d040565`. This plan cites it as "§ N" and does not restate it: read the section a task names before starting the task. Where the spec does not settle something a task needs, the task carries the choice and [Implementation choices](#implementation-choices) lists it; do not decide anything else in code.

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
7. **A `/etc/default/grub` advisory removed for an argument kargs.d does not write.** The comparison takes its carried set from the same rows and planner as the writer. A3, `grub_comparison_follows_kargs_plan`.
8. **A refusal whose status or body differs from § 6.4.** A5 and A6, `kernel_argument_refusals_are_keys_and_typed_fields` and `kernel_argument_op_responses`.

---

## File structure

| File | Responsibility |
|---|---|
| `crates/core/src/cmdline.rs` | `canonical_spelling`, `KERNEL_LATIN1_SPACE` (A1) |
| `crates/core/src/types/kernelboot.rs` | `ArgumentTally` with `disposition`, `selected`, `aggregate`; `ArgumentSelection`; `KernelBootSection.argument_order`; `merge_argument_orders`, the § 5.1 fleet order (A2); `ArgumentTally::advisories` at the selection (A2, A7) |
| `crates/core/src/snapshot.rs` | `SCHEMA_VERSION` and `MIN_SCHEMA` 39; the § 5.1 load checks (A2) |
| `crates/core/src/aggregate/{merge.rs,facts.rs,advisories.rs}` | Adapted to the new type (A2); the fleet's tallies, counts and order from the hosts' rows; `RowKind::KernelArgument`; `host_cmdlines` goes; `item_tally` arm (A4, A7) |
| `crates/core/src/defaults/rules.rs` | `fleet_kernel_argument` builds the new type (A2), then splits (A4) |
| `crates/collect/src/inspectors/kernelboot.rs` | The section starts with no tallies and no order for `decide_host` to fill (A2) |
| `crates/pipeline/src/defaults/host.rs` | `host_argument_rows`, one host line's rows with their scan dispositions; `decide_host` writes them (A2); the grub comparison calls it (A3) |
| `crates/pipeline/src/defaults/fleet.rs` | The fleet pass decides the tallies through `value_verdict` and writes the fleet `cmdline` (A2 to A4) |
| `crates/pipeline/src/render/{configtree.rs,safety.rs}` | `KargsPlan`, `kargs_plan` and the planner behind it; `kargs_toml`, `owed_kernel_arguments`, `unwritable_kernel_arguments` read it; `split_operator_kargs` goes; `standalone_spelling`'s canonical tail calls core (A1, A3) |
| `crates/pipeline/src/default_grub.rs` | `compare` takes its carried set from the rows and the planner (A3) |
| `crates/refine/src/types.rs` | `ItemId::KernelArgument`, `RefineError::KernelArgumentRefused` (A5, A6) |
| `crates/refine/src/aggregate/variant_ops.rs`, `crates/refine/src/session.rs` | Per-name projection state, seeding, `SetInclude`, `SelectVariant`, `EditVariant`, `DiscardVariant`, the edit validator, materialization (A5, A6) |
| `crates/refine/Cargo.toml` | `toml` dev dependency (A6) |
| `crates/web/src/error.rs` | Refusal bodies and `REFUSAL_KEYS`, with their response table (A5, A6) |
| `crates/web/tests/kernel_argument_api_test.rs` (new) | Refusal statuses and bodies through `/api/op` (A5, A6) |
| `crates/web/src/aggregate_handlers.rs` | Read-only list from the new tally (A2, A7); aggregate rows and `AggregateVariantOption.typed`/`unavailable` (C1); list and DTOs removed (C5) |
| `crates/web/src/{web_types.rs,adapter.rs}` | `ValueOrigin`, `ValueUnavailable`, `ArgumentValueDto`, `KernelArgumentDto`, `ViewResponse.kernel_arguments`, empty on an aggregate session (B1) |
| `crates/web/src/handlers.rs` | Exclude all over argument rows (B2) |
| `crates/web/ui/src/api/types.ts` | `ItemId` kind, DTO types, `errorText` typed fields (B3, C2) |
| `crates/web/ui/src/components/aggregate/AggregateItemRow.tsx` | `itemDisplayName`'s `KernelArgument` branch (B3); the fleet row's title (C2) |
| `crates/web/ui/src/components/KernelArgumentEditor.tsx` (new) | The editor (B4) |
| `crates/web/ui/src/components/KernelArgumentSection.tsx` (new), `SystemTuningSection.tsx`, `MainContent.tsx` | Single-host rows, pending guard, failures, sidebar count (B5) |
| `crates/web/ui/src/components/aggregate/{VariantView.tsx,AggregateSection.tsx,AggregateItemRow.tsx}`, `AggregateApp.tsx`, `crates/web/ui/src/aggregate.css` | Fleet rows, editor in `VariantView`, refusal routing, wrapping and host disclosure (C2 to C4); `KernelArgumentList` in `FleetLists.tsx` goes (C5) |
| `crates/web/ui/e2e/kernel-arguments.spec.ts` (new) | Playwright and keyboard checks, both views (B6, C6) |

---

## Landing A: snapshot, merge, render and refine ops

After A: no new UI; the ops answer through the API alone; the default export writes today's entries in canonical spelling and, in a fleet, in the hosts' order (§ 10).

### Task A1: The canonical spelling and the Latin-1 space byte in core [Rust]

Spec: § 5.1 (last paragraph), § 5.2 Spelling, § 4.6 check 2.

**Files:**
- Modify: `crates/core/src/cmdline.rs` (`canonical_spelling`; `pub const KERNEL_LATIN1_SPACE: u8`, moved from `crates/pipeline/src/render/safety.rs`), `crates/pipeline/src/render/safety.rs` (`standalone_spelling` keeps its raw-text branch and calls core for the canonical tail; `operator_kargs` reads the byte from core)

- [ ] **Step 1: Failing test** `canonical_spelling_table` (unit, `cmdline.rs`): bare flag, empty assignment, plain value, a value that needs quotes, a value with an odd number of `"` (no spelling); each spelling, followed by another word, reads back through `kernel_args` as the same name and value.
- [ ] **Step 2: Run** `cargo test -p inspectah-core --lib cmdline`. Expected: compile error.
- [ ] **Step 3: Implement.** Move the tail unchanged in behavior. Move `KERNEL_LATIN1_SPACE` beside it unchanged: a byte, and `operator_kargs` still checks the argument's bytes for it, not a Unicode space class. A6's validator reads it from core. `cargo test -p inspectah-pipeline --lib safety` still passes.
- [ ] **Step 4: Commit** `refactor(core): move the canonical kernel argument spelling into core`.

### Task A2: Tallies, order and schema 39 [Rust]

Spec: § 4.1, § 4.4 (Where the tallies come from), § 5.1 (type, order, load checks). This task changes the type and fills it from the existing inputs; the render still reads `cmdline` until A3, and the fleet still reads host lines until A4.

**Files:**
- Modify: `crates/core/src/types/kernelboot.rs` (the types; `merge_argument_orders`, the § 5.1 fleet order over the hosts' `argument_order` lists in hostname order, a later host's name matched to an earlier one by `kernel_name_eq` and spelled as the first host spells it; core owns it because A4's merge, in core, calls it and core cannot depend on pipeline), `crates/core/src/snapshot.rs`
- Modify: `crates/pipeline/src/defaults/host.rs` (`host_argument_rows(cmdline, hostname)`, `pub(crate)`: one host line's tallies and order, grouped and valued as § 4.4 says, each row included or, when an occurrence has no `canonical_spelling`, excluded with `unwritable_kernel_argument`; `decide_host` writes its result for the redacted `cmdline`, and A3's grub comparison calls it)
- Modify: `crates/pipeline/src/defaults/fleet.rs` (`kernel_arguments` writes the tallies `fleet_kernel_argument` builds and the fleet order from `merge_argument_orders`, reaching each host's order through `host_argument_rows` over `host_cmdlines` until A4 replaces that input)
- Modify, mechanical, so this task's own tests and commit gates pass (A4 does the substantive work): `fleet_kernel_argument` in `crates/core/src/defaults/rules.rs` returns the new tally (disposition `decided` from its reason, `selected` `Observed` of the winner, `aggregate` `None`); `merge_kernelboot_sections` in `crates/core/src/aggregate/merge.rs` starts both fields empty for the fleet pass to fill; the collector's initializer in `crates/collect/src/inspectors/kernelboot.rs` starts both empty for `decide_host` to fill; the field-exhaustive destructures in `KernelBootSection::any_read` and `crates/pipeline/src/render/mod.rs`; `crates/core/src/aggregate/advisories.rs` reading the list in place of the `Option`; every `KernelBootSection` literal in tests
- Modify: readers of `carried` and `reason`: `ArgumentTally::advisories`, `build_kernel_arguments` in `crates/web/src/aggregate_handlers.rs` ("carried" reads `disposition` include; the winner marker stays `i == 0` until A7)
- Fixtures: `testdata/e2e-fixture.tar.gz` (schema 39, and `argument_tallies` and `argument_order` as `decide_host` writes them for its `cmdline`; repack per `process-docs/skills/snapshot-schema-versioning.md`), `testdata/fixtures/gate-b/rhel10-single.json`, new `testdata/fixtures/snapshot/schema-38-kernel-arguments-without-decisions.json`, the schema literals the versioning skill lists, re-recorded System Tuning health fixtures, re-recorded `insta` snapshots that hold the kernel section
- Test: `crates/core/tests/snapshot_test.rs`, `crates/pipeline/tests/fleet_kernel_arguments_test.rs`, `crates/pipeline/tests/host_kernel_arguments_test.rs` (new)

- [ ] **Step 1: Failing tests.**
  - `host_tallies_match_operator_arguments`: a host with `hugepagesz=1G hugepages=4 hugepagesz=2M hugepages=1500 nosmt audit="1` gets one tally per name in first-occurrence order, each with one value listing `meta.hostname`, selection `Observed` of that value, included, and `argument_order` naming every occurrence. `audit` is included with value `1`: the parser closes the trailing quote (§ 2), and `canonical_spelling` writes it `audit=1`. A host with `nosmt opt=a"b` gets `opt` excluded with `unwritable_kernel_argument`, its selection `Observed` of `a"b`. A filtered name (`root=`, `selinux=`) has no tally; a redacted value is tallied redacted.
  - `kernel_argument_load_checks`: one payload per § 5.1 load check, each refused by `InspectionSnapshot::load` and by `to_validated_json`, naming the argument and the rule.
  - `schema_38_is_refused` through the three loaders the versioning skill names, using the new schema-38 fixture.
  - `fleet_tallies_on_the_new_type`: the convergence spec's § 6.6 examples hold under the new types (§ 10).
  - `fleet_order_follows_the_hosts`: the § 5.1 order rule, including a later host adding a name no earlier host holds.
- [ ] **Step 2: Run** `cargo test -p inspectah-core --test integration snapshot_test::`, `cargo test -p inspectah-pipeline --test integration host_kernel_arguments_test::` and `cargo test -p inspectah-pipeline --test integration fleet_kernel_arguments_test::`. Expected: compile errors.
- [ ] **Step 3: Implement.** Both fields required with no serde default. Raise `SCHEMA_VERSION` and `MIN_SCHEMA` to 39 together. Re-record fixtures and read the diffs.
- [ ] **Step 4: Run** the filters, `cargo test -p inspectah-core --test integration aggregate_merge_test::` and `cargo test -p inspectah-refine --test integration testdata_tarballs_load`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(core)!: record kernel argument decisions and order in schema 39`.

### Task A3: `kargs_plan` and the render [Rust]

Spec: § 5.2, § 5.3, § 4.4 (How kargs.d is built), § 8 (the `/etc/default/grub` row keeps its advisory).

**Files:**
- Modify: `crates/pipeline/src/render/configtree.rs` (`KargsPlan`, `kargs_plan`, and the planner it wraps, which takes a row list and an order; `kargs_toml`, `owed_kernel_arguments`, `unwritable_kernel_arguments` read it and no longer parse `cmdline`; `split_operator_kargs` goes once the grub comparison stops calling it)
- Modify: `crates/pipeline/src/default_grub.rs` (`compare` takes its carried set from the rows and the planner, see Step 3)
- Modify: `crates/pipeline/src/defaults/fleet.rs` (the fleet `cmdline` is `written` joined by spaces, § 5.2)
- Test: `crates/pipeline/tests/kargs_plan_test.rs` (new), `crates/cli/tests/kargs_file_export_test.rs`, the unit tests in `crates/pipeline/src/default_grub.rs`; re-record the gate B golden and any Containerfile `insta` snapshot whose kargs entries change spelling (`cargo insta review`; only kargs lines may change)

- [ ] **Step 1: Failing tests** (§ 10 Tests, Landing A, the render items; rows are set by editing the snapshot's tallies directly, since the ops come in A5):
  - `kargs_plan_reads_back`: bare, empty, quoted and repeated selections, and an observed `audit="1` row, written `audit=1`.
  - `untouched_order`: the single host and the five-host fleet of the interleaved huge-page line write the four entries in line order; a scan's default export writes the same entries in the same order as before, up to canonical spelling.
  - `redaction_owed`: a redacted argument is owed while included and leaves the notice when excluded; a repeated argument with one redacted occurrence is owed whole; all arguments redacted gives no kargs.d file, no Containerfile block and every one named.
  - `unwritable_counted`: an excluded `opt=a"b` row is counted by the notice and is in neither `written` nor `owed`.
  - `typed_occurrence_counts`: a typed selection with fewer and with more occurrences than the order holds (§ 5.2 Order).
  - `exclusion_and_reselection_change_the_file`: the § 5.3 outputs; excluding every argument removes the file and the Containerfile block; a selection on an excluded row ships nothing.
  - `grub_comparison_follows_kargs_plan` (unit, `default_grub.rs`): the file is compared with what the writer now carries. Running `rd.iscsi.password= rd.iscsi.password=Sup3rS3cret` with the file setting only `rd.iscsi.password=`: the row is owed whole, so the file's argument is not carried and the row keeps the not-carried advisory. Running `opt=good opt=a"b` with the file setting only `opt=good`: the row is excluded as unwritable, so the same. Running `hugepagesz=1G hugepages=4 audit="1` with the file setting `hugepagesz=1G hugepages=4 audit=1`: carried, and the row is removed. The existing comparison cases still pass.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration kargs_plan_test::`, `cargo test -p inspectah-cli --test integration kargs_file_export_test::` and `cargo test -p inspectah-pipeline --lib default_grub`. Expected: FAIL.
- [ ] **Step 3: Implement.** `kargs_plan(kernel)` wraps a planner over a row list and an order, and the grub comparison calls the same planner. `settle_default_grub` runs in `finalize_cross_inspector`, before redaction and before `decide_host`, so the snapshot holds no tallies yet and reading them would compare against nothing. `compare` therefore builds the rows itself: `host_argument_rows` (A2) over `redacted_kernel_cmdline(running)`, the raw line still its source, through the planner; its carried set is `written`, each entry read back through `kernel_args`, matched as `same_arg` matches today. A row owed whole or excluded as unwritable then carries none of its occurrences, as the writer does. `split_operator_kargs` has no caller left and goes; update `compare`'s doc comment, which names it.
- [ ] **Step 4: Run** the filters. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render)!: build the kargs.d file from the argument rows`.

### Task A4: The fleet merge from the hosts' rows [Rust]

Spec: § 5.1 (The fleet merge, fleet order), § 4.1 (`ItemKey`), § 4.4 (A refined single host in a fleet).

**Files:**
- Modify: `crates/core/src/aggregate/merge.rs` (tallies from each host's selection, grouped and ranked, `aggregate` from `value_prevalence`; the fleet order from the hosts' `argument_order` through A2's `merge_argument_orders`, already in core)
- Modify: `crates/core/src/aggregate/facts.rs` (`RowKind::KernelArgument`; `record_own_mergers` records each host's decision per § 4.4; `write_tallies` writes each tally's `aggregate`; `MergedFacts.host_cmdlines` goes)
- Modify: `crates/core/src/defaults/rules.rs` (`fleet_kernel_argument`, which A2 only adapted to the new type, splits: grouping and ranking to the merge, step 5 to `value_verdict`)
- Modify: `crates/pipeline/src/defaults/fleet.rs` (`kernel_arguments` decides each tally through `value_verdict` with the per-host rule, then excludes an unwritable winner; its `host_argument_rows` call over `host_cmdlines` goes)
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
- Test: `crates/refine/tests/kernel_argument_ops_test.rs` (new); the unit tests in `crates/web/src/error.rs`; `crates/web/tests/kernel_argument_api_test.rs` (new, declared in `crates/web/tests/main.rs`)

- [ ] **Step 1: Failing tests.** The refine tests assert the `RefineError` an op returns; the web tests pin the status and body the client gets.
  - `set_include_both_kinds`: excluding and including a row on a single host and a fleet; an unknown name is `UnknownTarget`; including an unwritable selection is `KernelArgumentRefused` with `kernel_argument_value_unwritable`.
  - `select_variant_fleet`: reselecting the two-host value over the three-host winner sets `edited` and keeps include and reason; an unwritable value is refused with `kernel_argument_value_unwritable`, an unknown hash is `UnknownTarget`, the op on a single host is refused as the other value rows with no value list refuse it; selecting on an excluded row leaves it excluded.
  - `fleet_cmdline_follows_ops`: after each op the fleet `cmdline` equals `kargs_plan(..).written` joined.
  - `kernel_argument_refusals_are_keys_and_typed_fields` (unit, `error.rs`, table-driven like `acknowledgement_refusals_are_keys_and_typed_fields`): each `KernelArgumentRefused` case answers 422 with the exact body `{"error":"<key>","item_id":{"key":{"name":"<name>"},"kind":"KernelArgument"}, <fields>}`. This task adds the `kernel_argument_value_unwritable` row; A6 adds the other six.
  - `kernel_argument_op_responses` (route level, `kernel_argument_api_test.rs`, table-driven over session kind, op, status and body): a `SetInclude` and a `SelectVariant` that reach `kernel_argument_value_unwritable` through `/api/op` answer 422 with its body, `item_id` included; the § 6.4 refusals that keep their status and body do so on argument rows: an unknown name and an unknown hash 422 `unknown target:`, `SelectVariant` on a single host 400. A6 adds its rows.
  - `refusal_keys_are_catalog_keys` holds for the new key.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --test integration kernel_argument_ops_test::`, `cargo test -p inspectah-web --lib error` and `cargo test -p inspectah-web --test integration kernel_argument_api_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the filters and `cargo test -p inspectah-refine --test integration value_choice_test::`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(refine): include, exclude and reselect kernel argument rows`.

### Task A6: `EditVariant`, `DiscardVariant` and the seeded state [Rust]

Spec: § 4.6 (all of it), § 6.1 (`EditVariant` and `DiscardVariant`), § 6.4 (the other six keys).

**Files:**
- Modify: `crates/refine/src/session.rs` (the § 4.6 checks in order, after the credential refusal; the `KernelArgument` branch of `EditVariant` validation; seeding from the opened snapshot before replay, and `build_variant_state` starting from it)
- Modify: `crates/refine/src/aggregate/variant_ops.rs` (`apply_edit` and `apply_discard` branches, discard validation against the projected include, materialization of `Typed`)
- Modify: `crates/refine/src/types.rs` (the remaining refusal cases), `crates/web/src/error.rs`, the catalog (six keys with their `name` and `value` fields)
- Modify: `crates/refine/Cargo.toml` (`toml = "0.8"` under `[dev-dependencies]`, the version pipeline and cli use: the export tests below read the kargs.d file back with `toml`, per Global Constraints)
- Test: `crates/refine/tests/kernel_argument_ops_test.rs`; the unit tests in `crates/web/src/error.rs`; `crates/web/tests/kernel_argument_api_test.rs`

- [ ] **Step 1: Failing tests.** As in A5, the refine tests assert the `RefineError`; the web tests pin status and body.
  - `edit_accepts`: `nosmt`, `nosmt=`, a quoted value and a repeated argument, each written as typed; a name differing only in `-` and `_`; a host's value, which converges on it and drops the typed value; an edit on an excluded row, recorded with the row still excluded.
  - `edit_refusals_in_order`: one case per § 4.6 check, each refused with its key: credential content, a tab, a line break, a Latin-1 space, `audit="1`, `hugepages="4096`, another argument's name, an empty line, a redaction placeholder, and a value that does not read back as typed. `audit="1` is refused here because it is typed: an observed `audit="1` is a writable row (A2). One case trips two checks and gets the earlier key.
  - `discard`: a typed value restores the default (the host's on a single host, the winner in a fleet); a host's value is refused as `validate_discard` refuses it; an unknown hash is `UnknownTarget`.
  - `discard_unwritable`: § 10's `opt=a"b` sequence, on both kinds, and again after exporting the included typed value and reopening: the refused discard leaves the row, the typed selection, the export and the undo history as they were; after the switch is turned off the discard succeeds and the row is excluded with `opt=a"b` selected and counted.
  - `typed_unwritable_repair`: typing a writable value on the `opt=a"b` row lets it be included and clears the count.
  - `seeded_typed_value`: on both kinds, edit, export, reopen, discard, export ships the default; edit, export, reopen, edit again, export ships the replacement; after the reopened discard, undo and redo restore and drop the typed value, keeping include and reason.
  - `kernel_argument_refusals_are_keys_and_typed_fields` (`error.rs`): the six remaining rows, each 422 with its exact body; `kernel_argument_names_differ` carries `name`, `kernel_argument_discard_unwritable` carries `name` and the literal default `value`.
  - `kernel_argument_op_responses` (`kernel_argument_api_test.rs`): each of the six reached through `/api/op` on a single host and a fleet answers 422 with its body, `item_id` and typed fields included; the kept refusals keep their status and body on argument rows: credential content 422 `not carried:`, discarding a host's value 400, an unknown discard hash 422 `unknown target:`.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --test integration kernel_argument_ops_test::`, `cargo test -p inspectah-web --lib error` and `cargo test -p inspectah-web --test integration kernel_argument_api_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.** The validator's check 2 reads `inspectah_core::cmdline::KERNEL_LATIN1_SPACE` (A1) and checks the input's bytes for it.
- [ ] **Step 4: Run** the filters and `cargo test -p inspectah-refine --test integration aggregate_variant_ops_test::`. Expected: PASS.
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
  - Changed: the kargs.d file writes each argument in a canonical spelling. A repeated argument is left out whole when one of its occurrences is redacted (the argument is owed) or cannot be written (the export notices count it). The `/etc/default/grub` advisory compares the file with these entries.
  - Fixed: a fleet's kargs.d file keeps the hosts' order of interleaved arguments such as `hugepagesz` and `hugepages`.
- Modify: `docs/reference/snapshot-schema.md` (the `kernel_boot.argument_tallies` row and a new `argument_order` row, the kernel section description, and the schema 39 paragraph with the version it states; follows § 5.1)
- Modify: `docs/reference/output-artifacts.md` (the kargs.d row near line 92: written when an included row's selection holds no redaction placeholder; each entry in canonical spelling, in the line's order, so `audit="1` is written `audit=1`; a repeated argument with a redacted occurrence owed whole and named in Provisioning steps; a row whose selection cannot be written excluded, left out whole and counted by the export notices; an excluded row written as neither, which refine's API offers from this landing)
- Modify: `process-docs/skills/kernel-arguments-file.md` (the fleet section: the merge reads host rows, `host_cmdlines` gone, canonical spelling in place of raw text, rows with dispositions; the redaction section: a row owed whole; `kargs_plan` as the one builder; the `/etc/default/grub` comparison builds the rows with `host_argument_rows` and reads the planner's `written`, since it runs before redaction and `decide_host`), `process-docs/skills/snapshot-schema-versioning.md` (39, and why 38 is refused), `process-docs/skills/variant-selection-carries-the-include.md` (the kernel argument row beside the default target and tuned profile), `process-docs/skills/codebase-layout.md` if a file was added

- [ ] **Step 1:** Write the changes.
- [ ] **Step 2: Check.** `grep -rn "host_cmdlines\|fleet_kernel_argument\|split_operator_kargs\|schema 38\|are both 38" docs process-docs/skills` returns only historical schema paragraphs.
- [ ] **Step 3: Commit** (docs-only, on the landing branch) `docs: document kernel argument rows in the snapshot`.

---

## Landing B: single-host rows and the editor

After B: a single host's arguments are rows in System Tuning with the switch and the editor; Exclude all covers them on both kinds; the fleet still shows the read-only list.

### Task B1: The single-host DTO [Rust]

Spec: § 6.3, § 6.7, § 7 (catalog `typed_value`).

**Files:**
- Modify: `crates/web/src/web_types.rs` (`ValueOrigin`, `ValueUnavailable`, `ArgumentValueDto`, `KernelArgumentDto`, `ViewResponse.kernel_arguments`), `crates/web/src/adapter.rs` (built from the projected snapshot's tallies, in tally order, on a single-host session; empty on an aggregate session)
- Modify: the catalog (`typed_value`, per `process-docs/skills/catalog.md`)
- Fixtures: the field is required, so every fixture the round-trip gate reads as a `ViewResponse` or an `OpResponse` (which flattens one) gains it, single-host and aggregate sessions alike:
  - re-record the System Tuning fixtures, every `<session>.view.json` and `<session>.op.json`, the aggregate session's included (`UPDATE_SYSTEM_TUNING_FIXTURES=1`, Global Constraints);
  - add a recorded single-host session to `crates/web/tests/system_tuning_fixtures_test.rs` with argument rows (the interleaved huge-page line, one row with a typed value, one unwritable row);
  - add a recorded aggregate session there of two hosts holding operator arguments, serving `/api/view` and `/api/aggregate/view` (C1 extends it);
  - re-record the e2e fixtures `e2e_fixtures_test` records (`UPDATE_E2E_FIXTURES=1`), `e2e/fixtures/single-host/view.json` among them; to each hand-maintained e2e fixture the manifest types as `ViewResponse` or `OpResponse`, the aggregate sessions' `post-responses` and `sequences` bodies included, add `"kernel_arguments": []` where its session has no argument row, else the rows its session serves.
- Test: `crates/web/tests/system_tuning_fixtures_test.rs`, `crates/web/tests/fixture_round_trip_test.rs`

- [ ] **Step 1: Failing tests.**
  - `kernel_arguments_view`: the § 6.3 example after an edit of `hugepages`; an empty list on a host with no operator argument; `unavailable` on the unwritable row's `observed` and `selected`; `hash` equals `value_option_hash` of the value and is what `DiscardVariant` accepts; the view after an op, undo, redo and reset.
  - `aggregate_view_has_no_single_host_kernel_arguments`: on the new aggregate session, `/api/view` and an `/api/op` answer hold `"kernel_arguments": []`, and `/api/aggregate/view` still lists the fleet's arguments.
- [ ] **Step 2: Run** `cargo test -p inspectah-web --test integration system_tuning_fixtures_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.** On an aggregate session (the snapshot has `aggregate_meta`) the adapter sends `kernel_arguments: []` ([Implementation choices](#implementation-choices)).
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
- Modify, so the strict TypeScript build passes with the new members (the cargo gates build the UI, `tsc` included): `itemDisplayName` in `crates/web/ui/src/components/aggregate/AggregateItemRow.tsx`, an exhaustive switch returning `string`, gains `case "KernelArgument": return itemId.key.name;` (C2 keeps the fleet row's presentation); every TypeScript literal typed `ViewResponse` in test helpers gains `kernel_arguments`
- Test: `crates/web/ui/src/api/__tests__/refusalText.test.ts`, `crates/web/ui/src/catalog/__tests__/catalog.test.ts`, `crates/web/ui/src/components/aggregate/__tests__/AggregateItemRow.test.tsx`

- [ ] **Step 1: Failing tests.** `kernel_argument_names_differ` with `name` renders the sentence with the name filled; `kernel_argument_discard_unwritable` with `name` and `value`; a key with no fields is unchanged; existing refusals render as before; `itemDisplayName` names a `KernelArgument` item by its `name`.
- [ ] **Step 2: Run** `npx vitest run src/api/__tests__/refusalText.test.ts src/components/aggregate/__tests__/AggregateItemRow.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the files, `npx vitest run src/catalog` and `npx tsc`. Expected: PASS.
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
- Modify: `process-docs/skills/codebase-layout.md` (`KernelArgumentSection.tsx`, `KernelArgumentEditor.tsx`), `process-docs/skills/web-disposition-contract.md` (`ViewResponse.kernel_arguments`, empty on an aggregate session; the kernel argument refusal bodies)
- Check: `docs/reference/output-artifacts.md`'s kargs.d row (A9) still describes the output with the switch in the UI; update it if this landing changed what it says.

- [ ] **Step 1:** Write the changes.
- [ ] **Step 2: Commit** (docs-only, on the landing branch) `docs: document single-host kernel argument rows`.

---

## Landing C: fleet rows

After C: each fleet argument is a System Tuning row with the switch, the variant chooser and the editor; the read-only list is gone.

### Task C1: Aggregate rows and their options [Rust]

Spec: § 6.2, § 4.3, § 6.5.

**Files:**
- Modify: `crates/web/src/aggregate_handlers.rs` (an `AggregateItem` per tally in `system_tuning` after the tuned row: disposition, advisories, `aggregate_prevalence_dto` of the tally's `aggregate`, `variants` from `value_variants` with § 4.3 display text and the typed value last; `AggregateVariantOption.typed` and `.unavailable`). The read-only list stays until C5.
- Fixtures: re-record the aggregate System Tuning fixtures; extend B1's recorded aggregate session with a repeated argument, a typed value and an unwritable value
- Test: `crates/web/tests/aggregate_dto_test.rs`, `crates/web/tests/system_tuning_fixtures_test.rs`

- [ ] **Step 1: Failing tests.** `kernel_argument_aggregate_rows`: the § 6.2 example; a one-value row still has its `variants`; `nosmt` and `nosmt=` as two options with literal text; an unwritable option carries `unavailable`; the counts match the tuned row's fields.
- [ ] **Step 2: Run** `cargo test -p inspectah-web --test integration aggregate_dto_test::`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the filter and the fixture tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(web): serve fleet kernel arguments as rows`.

### Task C2: Fleet rows in the chooser [Frontend]

Spec: § 7 Fleet (first four bullets), § 4.5.

**Files:**
- Modify: `crates/web/ui/src/api/types.ts` (`AggregateVariantOption.typed`, `.unavailable`), `crates/web/ui/src/components/aggregate/{AggregateItemRow.tsx,AggregateSection.tsx,VariantView.tsx}` (`itemDisplayName`'s `KernelArgument` branch is B3's; this task titles the collapsed row by the selected option)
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
- Modify: `CHANGELOG.md` `## [Unreleased]`, each entry at most 80 words:
  - Added: in a fleet, each kernel argument can be excluded, take another value its hosts have, or take a new value typed in refine.
  - Breaking, for C5's removal of `AggregateViewResponse.kernel_arguments`: `/api/aggregate/view` no longer has a `kernel_arguments` list; each fleet argument is a System Tuning item with its values as variants. While A9's `**Breaking: snapshot schema 39**` entry is still under `## [Unreleased]`, extend it with this; once a release has taken it, add a `**Breaking:**` entry under Changed that says this and to re-scan the hosts and aggregate again.
- Check: `docs/reference/output-artifacts.md`'s kargs.d row still describes the output with fleet rows; update it if this landing changed what it says.
- Modify: `docs/how-to/aggregation.md:335-336` (the read-only sentence becomes the row, the chooser and the editor), `docs/reference/known-limitations.md:98-102` (rewritten per § 10; the entry's workaround at line 108 is part of it)
- Modify: `process-docs/skills/web-disposition-contract.md` (the `kernel_arguments` list paragraph near line 577 becomes the System Tuning rows and the new option fields), `process-docs/skills/kernel-arguments-file.md` ("A fleet's arguments are read-only in this release" goes), `process-docs/skills/codebase-layout.md` (`FleetLists.tsx` without `KernelArgumentList`)
- Modify: this plan's marker and `process-docs/plans/README.md`, per the README's form

- [ ] **Step 1:** Write the changes.
- [ ] **Step 2: Check.** `grep -rn "read-only in this release\|KernelArgumentList\|cannot be edited" docs process-docs/skills` returns nothing about kernel arguments.
- [ ] **Step 3: Commit** (docs-only, on the landing branch) `docs: document fleet kernel argument rows`.

---

## Implementation choices

The spec does not settle these; the plan does, and each task named carries the choice.

1. **`KERNEL_LATIN1_SPACE` moves to `inspectah_core::cmdline`** (A1, read by A6). § 4.6 check 2 names it without placing it. It sits beside `canonical_spelling`, the other kernel argument rule both pipeline and refine read, and stays a byte check.
2. **The `/etc/default/grub` comparison builds its own rows** (A3). § 5.2 keeps the comparison reading the raw line, and § 8 keeps the row's advisory, which is right only when the comparison carries what the writer carries. It runs before redaction and `decide_host`, so it builds the rows with `host_argument_rows` and reads the planner `kargs_plan` wraps.
3. **`docs/reference/output-artifacts.md` is updated in A9**, and checked in B7 and C7. § 10's docs list omits it, but its kargs.d row describes the spelling and the omissions Landing A changes.
4. **An aggregate session's `/api/view` sends `kernel_arguments: []`** (B1). § 6.3's DTO describes one host's argument: `observed` is the host's own value, which a fleet tally, holding a value per group of hosts, does not have. The fleet's arguments are served by `/api/aggregate/view` (A7's list, then C1's rows), and the aggregate UI reads no argument rows from `/api/view`. The field stays present, as § 6.3 requires.

## Backlog items

Read in the project's open backlog on 2026-12-14.

| Item | Still right | This plan |
|---|---|---|
| `inspectah-fleet-kernel-arguments-need-a-switch-and-a-value-chooser` | The ask is; its `blocked` flag is stale, since the prerequisite shipped in 0.9.1-beta.1 (§ Metadata) | **Closes** after Task C7 |
