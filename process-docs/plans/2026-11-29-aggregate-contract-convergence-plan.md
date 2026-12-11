# Aggregate contract convergence: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task by task. Steps use checkbox (`- [ ]`) syntax for tracking. Every code task is test-first: write the failing tests the task names, run them and see each fail for the stated reason, then implement.

**Goal:** one vocabulary for a row's disposition, reason and advisories across single host and fleet; every default decided in two pipeline passes and none in refine; a scan tarball and an aggregate tarball each equal to an untouched refine export of it; the fleet merge rules of spec § 6; the aggregate DTOs, counts and three shared UI pieces. This gates the 0.9.1-beta.1 tag.

**Spec:** `process-docs/specs/implemented/2026-11-29-aggregate-contract-convergence.md`, at `85e49c9d` (eight review rounds, all seats approved; § 16 items 4, 9 and 11 answered as decisions 51 to 53; decision 54 splits task 1; decision 55 lets the nsswitch check be owed; decision 56, added 2026-11-30, restores a repo's selection when it is turned back on). The spec is the contract. Section numbers (§), decision numbers (1 to 56) and task numbers (1 to 37, § 17) are the spec's; this plan keeps the spec's task numbers, with task 1 as three branches, 1a to 1c (decision 54). The symbol name is the identifier; line numbers are not used.

**Architecture:** core holds `Disposition`, the reason and advisory types, the bucket function, the English catalog, the rule tables and each rule as a function from a row's facts to a disposition (`inspectah_core::defaults`). Pipeline runs `decide_host` at the end of `finish_scan` and `decide_fleet` on the merge's `MergedFacts`, and holds `check_locks`, the classifier and the unit-plan advisories. Refine applies operator ops, checks locks and acknowledgements, and decides nothing. The web layer sends `disposition`, `level` and `advisories` as keys and typed fields; both UIs render text from the catalog.

**Tech stack:** Rust (serde, insta, the mock executor), TypeScript and React (Vitest, Playwright, axe). No new crate or npm dependency.

**Starting state** (read on `main` at `8e910c14`): schema 34 (`SCHEMA_VERSION` and `MIN_SCHEMA`, `crates/core/src/snapshot.rs`), with the unmanaged-hash fix (`5c9ffec8` to `ce58af0a`, decision 32) and the three `rpm -Va` fixes (`4b909047`, `2369f11b`, `77731f17`) landed; none is planned again. `crates/core/src/defaults.rs` already exists and holds the ownership clamp (`ownership_clamp`). `FindingKind`, `with_include`, `narrow_non_universal`, every refine normalizer, `patch_missing_includes`, `clamp_locked_items` and `restore_config_advisories` are still present, and `cascade_repo_packages` still writes `FindingKind::from_bool`.

## Global constraints

- **Wire text:** "The snapshot and the refine API carry stable keys and typed data, never display text. Each surface turns a key into text from an English catalog keyed by the wire name" (§ 3.5). Every reason, lock reason, advisory and new refusal body this plan adds is a key plus typed fields with its sentence in the catalog. `ExportWarning.text`, section `display_name`s, group `label`s and error bodies stay English text in this spec (§ 3.5, § 13); the warning lines § 10 adds are built from typed values whose sentence comes from the catalog, then stored in `ExportWarning.text` as § 3.5 says.
- **Package identity** is `name.arch` throughout.
- **dnf:** RHEL 10 ships dnf 4.20 and RHEL 9 dnf 4. dnf5 is Fedora only. No task assumes dnf5 commands, output or options.
- **No compatibility code.** inspectah has no backwards-compatibility promise before 1.0. Schema 35 (landing 1) and 36 (landing 2) each get a `**Breaking:**` changelog entry that says what changed and to re-scan. No migration notes, upgrade code, compat shims or load hints. A schema-34 snapshot is refused by every loader from Task 1b on.
- **Hostname order** means the merge's one host order (`crates/core/src/aggregate/mod.rs`, after validation has refused duplicate hosts). Every "first host in hostname order" rule reads it.
- **Machine-state values** are never printed outside refine: reports, notices, warnings and Containerfile comments name the path, the member and the hosts (§ 6.9, § 10).
- **Voice** in CHANGELOG and `docs/`: no em dashes, not "shape", not "immutable".
- **No person or reviewer is named** in commits, code comments, tests or docs.

## Review focus

Inputs the spec implies and no task's spec-named tests exercise, most likely to bite first. Each has a test in the owning task.

1. **A hostile or malformed input tarball's `unmanaged/` entries** (Task 27): `..` components, absolute names, a symlink or hard link at `unmanaged/<path>`, a directory where a file is expected, two entries for one path. A person expects these never to be followed or staged, and a warning naming the host and the path. Test `fleet_payload_read_refuses_non_regular_and_escaping_entries`.
2. **A repo file whose content differs on every host** (Task 19), as `redhat.repo` can with per-host certificate paths (*inferred*, not measured). A person expects the packages it serves to keep their install routes, not to fall to `unknown_provenance` because the file lost a `per_host_content` vote. Test `per_host_repo_file_keeps_its_packages_routes`.
3. **A host whose scan has no section at all** (Task 16), an inspector that failed on one host: every row of that section shows `n-1/N` with `not_on_every_host` and the host counted absent, nothing panics, and no other section changes. Test `host_missing_a_section_is_absent_from_its_rows`.
4. **Kernel arguments with quoting or a second `=`** (Task 21): `foo="a b"` and `opt=x=y` keep their parsed name, compare by value, and are written with the first winning host's raw spelling. Test `quoted_and_nested_equals_kargs_carry_their_raw_spelling`.
5. **Host names that sort differently by case or non-ASCII byte** (Tasks 17, 21, 27): `Web2`, `web1`, `wéb3`. Every first-host rule (carried bytes, the payload store, a karg's spelling, an entry's displayed row) picks the same host. Test `every_first_host_rule_uses_the_merge_host_order`.

---

## How every task runs

- **One branch per task**, named in the task's heading line (`conv/NN-<slug>`), in its own worktree from the orchestration repo's `workflow/inspectah-worktree create <branch>`. One code dispatch at a time. The orchestrator lands each task after its review seat approves (`inspectah-worktree land <branch>`, then `cleanup`). Implementers commit, never push, never land. Real-host tasks change no code and use no worktree.
- **Verification.** Iterate with crate-scoped tests: `cargo test -p <crate> --lib <filter>`, or `cargo test -p <crate> --test integration <filter>`. Every crate's integration tests are modules of one `integration` binary declared in that crate's `tests/main.rs` (`process-docs/skills/integration-test-layout.md`). The pre-commit hook runs fmt, clippy and the workspace suite on every non-docs commit; that is the gate, so no task plans a separate workspace test or clippy run. Report the hook's per-gate lines. Unset `CARGO_TARGET_DIR` before each Cargo command or commit. Never `--no-verify`.
- **Frontend.** A task that edits `crates/web/ui/src` also runs `npx tsc --noEmit` and `npx vitest run` in `crates/web/ui` before committing, never at the same time as a cargo command, and the Playwright specs it names; report `skipped` apart from `passed` (`process-docs/skills/e2e-fixtures-are-hand-maintained.md`).
- **Fixtures** change in the same task as the DTOs or snapshot fields they mirror (decision 25). Each schema bump regenerates the testdata snapshots and tarballs that `testdata_tarballs_load` reads.
- **Changelog.** A task with a user-visible change adds or edits its entry under `## [Unreleased]` per `process-docs/changelog-policy.md`. `[Unreleased]` states the net change, so a later task rewrites an earlier task's entry rather than adding a second one. Tasks 14 and 37 hold the entries to § 11's list.
- **Skills.** A task that adds or moves a crate module, a command or a major directory updates `process-docs/skills/codebase-layout.md`; a task that changes what a skill file states updates that file in the same commit.
- **Commits:** `type(scope): description`, imperative, body says why, trailer `Assisted-by: <tool> (<model>)`, never `Co-Authored-By:`. Stage by explicit path, commit with `git commit -F <file>`.
- **Done** for every task means: its named tests pass, the hook passes, the changelog and skill steps are done, and the task's own "Done when" line holds.

## Order and dependencies

The spec's task numbers are kept. Execution order differs from the numbering in two places: Task 4 (catalog) runs before Task 3, because Task 3's Containerfile `# Advisory:` line renders from the catalog; and Gate A runs any time before Task 7.

| Unit | Order | Each depends on |
|---|---|---|
| Landing 1, schema 35 | 1a, 1b, 1c, 2, 4, 3, 5, 6, Gate A, 7, 8, 9, 10, 11, 12, 13, 14 | 1b on 1a; 1c on 1b; 2, 4, 6 on 1c; 3 on 1c and 4; 5 on 4; 7 on 6 and Gate A; 8 on 7; 9 on 8; 10 on 3, 4 and 9; 11 on 10; 12 on 10; 13 on 7 to 12; 14 on 13 |
| Landing 2, schema 36 | 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, Check R-accounts, 29, 29b, 30, 31, 32 | 15 on landing 1; 16 on 15; 17 on 16; 18 on 17; 19, 20, 21 on 18; 22 on 17; 23 on 22; 24 on 18 and 2; 25 on 15; 26 on 18 to 25; 27 on 26; 28 on 27; 29 on 22, 23 and Check R-accounts; 29b on 22 and 29; 30 on 26 and 29b; 31 on 30 and 11; 32 on 30 and 12 |
| Landing 3 | 33, 34, 35, 36, 37 | 33 on 30; 34 on 30; 35 on 24 and 30; 36 on 17 and 33; 37 on 33 to 36 |
| Gate B | the release check | everything |

**Single-host defaults parity ships first.** Landing 1 lands in full, with Task 13's single-host parity test passing, before any landing-2 branch is created. No tag is cut between landings; fleet behavior may be wrong between them and is right at the end of landing 3 (§ 17).

## Real-host checks (§ 12.5)

Each runs on the rhel9 and rhel10 test VMs under `process-docs/skills/real-host-validation-runs.md` (revert to the clean snapshot first; record every command and its output in the report), changes no code, and writes its result into the spec's § 12.5 row and the sentence that relies on it, as a docs-only commit in the shared checkout.

| Check | Claim | Placed | If it contradicts the spec |
|---|---|---|---|
| **Gate A** | The preset of `dnf-makecache.timer` on RHEL 9 and RHEL 10: `systemctl list-unit-files dnf-makecache.timer dnf-makecache.service packagekit.service` (STATE and PRESET columns) and `grep -r dnf-makecache /usr/lib/systemd/system-preset/` | Before Task 7. Task 7's and Task 20's fixtures model the measured presets, per release where they differ | Stop. Task 7 does not start until the spec owner rules |
| **Check R-accounts** | `systemd-sysusers` leaves an existing account's id alone (decision 18); a `tmpfiles.d` `d` line sets the owner and mode of the directory it names and leaves the files inside alone (§ 10). Method: create `appsvc` with uid 2001, write `u appsvc 1001` to a sysusers file and run `systemd-sysusers`; create `/var/lib/appsvc/f` owned 2001, add `d /var/lib/appsvc 0750 1001 1001 -` and run `systemd-tmpfiles --create`; `stat` both | Before Task 29, whose account listing text rests on both | Stop. Task 29's text goes back to the spec owner |
| **nsswitch order** | The lookup order in `nsswitch.conf` on a host joined to a directory | In Gate B, where a directory-joined host exists; where none does, Gate B's report records it as owed and the tag does not wait for it (§ 12.5, decision 55). It changes no rule | Reported; decision 16's rule stands |

---

## File structure

| File | Responsibility |
|---|---|
| `crates/core/src/types/finding.rs` | `Disposition`, `ReportAdvisory`, `ReportAdvisoryType` (today's `AdvisoryType`), `Bucket`, `bucket`, the § 3.2 rule 10 helpers (Task 1a); the internal conversion from `FindingKind` (added in Task 1b, removed with `FindingKind` in Task 1c) |
| `crates/core/src/types/advisory.rs` (new) | `CarryAdvisory`, every carry advisory of § 3.4 and § 6.13 with its typed fields (Task 1a) |
| `crates/core/src/defaults/` (new directory; `defaults.rs` moves to `defaults/ownership.rs`) | `mod.rs`; `reasons.rs`: `DefaultReason`, `LockReason`, `OverrideLevel` reading (Task 1a); `tables.rs`: incompatible services and runtime updaters moved from `baseline.rs` (Task 7); `rules.rs`: each rule and the one precedence function (Task 7). A directory because the module grows from one rule to about twenty |
| `crates/core/src/catalog/{mod.rs,en.json}` (new) | The English catalog and the Rust lookup (Task 4) |
| `crates/core/src/units.rs` (new) | `row_advisories` (Task 3) |
| `crates/core/src/machine_state.rs` | `is_class_disposition` and rules 2, 3 and 8 restated (Task 1b), the single-host rule matrix (Task 2), fleet rules 11 to 13 (Task 24) |
| `crates/core/src/types/hash.rs` (new) | `ContentHash`, moved from `crates/refine/src/types.rs`, and `value_hash` (Task 17) |
| `crates/core/src/aggregate/{mod.rs,merge.rs}` | `MergedFacts`, presence, payload groups, tallies (Tasks 15 to 17, 21, 22, 24, 25) |
| `crates/pipeline/src/classify/` (new; moved from `crates/refine/src/classify.rs`) | Triage types and classifier functions keyed by natural row key (Task 6) |
| `crates/pipeline/src/defaults/` (new) | `host.rs`: `decide_host`; `fleet.rs`: `decide_fleet`; `locks.rs`: `check_locks`; `reconcile.rs`: the generated-timer reconciliation (Tasks 7, 8, 15, 18) |
| `crates/pipeline/src/render/{report.rs,audit.rs,advisory.rs,unit_plan.rs,unmanaged.rs,containerfile.rs,ownership.rs,users.rs,kickstart.rs}` | Catalog labels, carry advisories, fleet payload staging, ownership and account rules (Tasks 3, 5, 22, 23, 27, 29) |
| `crates/refine/src/{normalize.rs,session.rs,types.rs,aggregate/variant_ops.rs}` | Every operator write on `with_edit`, load without default passes, `check_locks` calls, op refusals, `acknowledged`, value selections (Tasks 1b, 8, 9, 26, 28, 36) |
| `crates/web/src/{web_types.rs,aggregate_handlers.rs,adapter.rs,handlers.rs,lib.rs}` | DTOs, `level`, `advisories`, `stats`, batch refusals (Tasks 9, 10, 12, 30, 35) |
| `crates/web/ui/src/catalog/{en.json,catalog.ts}` (new) | The UI copy of the catalog and the TypeScript lookup (Task 4) |
| `crates/web/ui/src/components/DispositionControl.tsx` (new) | The shared disposition control (Task 11) |
| `crates/web/ui/src/api/{types.ts,disposition.ts}` | `Disposition`, `bucketOf` (Tasks 1b, 12) |
| `crates/web/ui/src/__tests__/fixtures/contract/` (new) | `disposition-buckets.json`, `catalog-render.json`, read by Rust and Vitest (Tasks 1a, 4, 12) |

**The catalog is two files held equal** (§ 3.5 leaves this to the plan): `crates/core/src/catalog/en.json` is canonical and embedded with `include_str!`; `crates/web/ui/src/catalog/en.json` is its copy, and a Rust test asserts the two are byte-equal. Each build then reads only its own tree; the shared rendering fixture holds the two lookups together.

---

## Landing 1: vocabulary and single-host defaults (schema 35)

After it, a scan tarball equals an untouched refine export of it. Fleet snapshots keep refine's passes, rewritten onto the new types (decision 31).

Task 1 lands as three branches (decision 54): 1a adds the types beside the old ones; 1b moves every row, reader, the snapshot validation, every operator write, the wire and the fixtures onto them, and holds every behavior change of Task 1; 1c rewrites the remaining constructors, each to the value it already builds. Between 1b and 1c one internal conversion, `impl From<FindingKind> for Disposition`, lets a constructor not yet rewritten compile. It is never a load path: from 1b on `FindingKind` has no serde derive. Task 1c removes it, and landing 1 does not continue to Task 2 until it is gone.

### Task 1a: core types (`conv/01a-disposition-types`; Rust lane; M)

**Spec:** § 3.2 (the disposition, its serde rules and rule 10's helpers), § 3.3 (the bucket function), § 3.4 (the two advisory sets), § 4.5 (the reasons), decision 17.

**Files:**
- Modify: `crates/core/src/types/finding.rs` (`Disposition`, `Bucket`, `bucket`, the helpers, beside `FindingKind`, which is unchanged); create `crates/core/src/types/advisory.rs`; move `crates/core/src/defaults.rs` to `crates/core/src/defaults/ownership.rs` and create `defaults/{mod.rs,reasons.rs}`; `crates/core/src/types/machine_state.rs` (`OverrideLevel` gains `Locked`, and each exhaustive match on it).
- Create: `crates/web/ui/src/__tests__/fixtures/contract/disposition-buckets.json` (every disposition form, serialized, with its bucket).

No row type changes, and the schema stays 34.

**Interfaces (produces):**
- `pub enum Disposition { Decided { include: bool, reason: Option<DefaultReason>, edited: bool }, Locked { reason: LockReason }, Informational { advisory: Option<ReportAdvisory> } }`, serde as § 3.2 (tag `kind`, snake case, `deny_unknown_fields`).
- `Disposition::{included(), excluded(), from_bool(bool), decided(include: bool, reason: Option<DefaultReason>), with_edit(&self, include: bool) -> Disposition, is_included(&self) -> bool, level(&self, fleet: bool) -> OverrideLevel}`. `level` returns `Plain`, `Warn` or `Locked`, never `Never`; a fleet `machine_state` on a member that names the machine is `Warn` once Task 24 adds `names_machine`, and until then `level` ignores `fleet`.
- `pub enum Bucket { Included, Excluded, Informational }`; `pub fn bucket(d: &Disposition) -> Bucket`, an exhaustive match.
- `pub enum DefaultReason` with every reason of § 4.5 and § 6.13, tag `kind`, typed fields as the tables give them: `machine_state { member }`, `machine_state_varies { member }`, `runtime_updater`, `removed_package_leftover { package }`, `low_confidence`, `installer_default`, `unknown_provenance`, `needs_review { cause: NeedsReviewCause }`, `installed_with { parents: Vec<String> }`, `not_needed`, `unit_owner_held { hold: OwnerHold }`, `not_on_every_host`, `per_host_content`, `not_included_on_every_host`, `unit_not_in_image { package }`, `stock_tuned_profile`, `value_differs_across_hosts`, `entry_kinds_differ`, `repo_ownership { cause: RepoOwnershipCause }`, `cron_job_excluded { cron_job }`. `OwnerHold` moves from `render/not_carried.rs` to core with its four causes.
- `pub enum LockReason { IncompatibleService, InspectahOwnRepo, InstallerPlatform, MachineIdentity { member } }`.
- `pub enum CarryAdvisory`, tag `key`, with the variants of § 3.4 and § 6.13. Fields: `tied_winner { winner_hosts_list, winner_hosts, total, tied_count }` as § 3.5's example; each other fleet advisory carries the counts and host lists its § 6 rule names (`minority_winner { winner_hosts, total }`, `payload_differs { winner_hosts, total }`, `content_not_read { hosts }`, the ownership and account ones with the hosts per value). Task 4's placeholder test holds the catalog to these fields.

**Steps:**
- [ ] **Step 1: failing tests** in `crates/core/tests/disposition_test.rs` (declared in `tests/main.rs`): `disposition_serde_round_trip` (table over every variant, with and without reason, `edited` both ways); `locked_with_include_is_refused_by_serde` (`{"kind":"locked","include":true,...}`) and `decided_with_advisory_is_refused_by_serde`, each through `serde_json::from_str::<Disposition>`; `helper_table` (one case per row of § 3.2 rule 10: the constructors give `reason: None, edited: false`; `decided` keeps the reason and `edited: false`; `with_edit` keeps the reason and sets `edited: true`; `with_edit` on `Locked` and `Informational` returns the row unchanged); `bucket_per_variant` reading `disposition-buckets.json`.
- [ ] **Step 2:** `cargo test -p inspectah-core --test integration disposition` fails to compile on `Disposition`.
- [ ] **Step 3: implement** the types and helpers above.
- [ ] **Step 4:** the Step 1 tests pass.
- [ ] **Step 5:** no changelog entry (nothing user-visible yet). Update `codebase-layout.md` for the defaults directory and `advisory.rs`.
- [ ] **Step 6:** commit.

**Done when:** every type and helper above exists with its tests, and no row type, loader or fixture outside `fixtures/contract/` changed.

### Task 1b: rows, readers and the wire (`conv/01b-disposition-rows`; Rust lane, with the TypeScript type change; L)

**Spec:** § 3.2 rules 8 and 9 through the loaders and rule 10 at every operator write, § 7 landing-1 rows except `UnitStateChange` and `shadow_rationale`, § 7.1 rules 2, 3, 8 and 10 (the restatement and the recognizer), decisions 34 and 54.

**Ordering within landing 1:** `attention_reason` is removed from every row type except `UnitStateChange`, and `SystemdDropIn.shadow_rationale` stays; Task 3 removes the first with the typed facts that replace it, because the unit plan finds the unknown-template case by searching that text, and Task 5 removes the second with its catalog sentence. `patch_missing_includes` goes here, not in Task 8, because it inserts the old wire name `actionable` that this task's loader refuses. `clamp_locked_items` goes here, not in Task 8, because a `Locked` row cannot be included, so it has nothing to do. The class-row recognizer and rules 2, 3 and 8 go here, not in Task 2, because the validation walker recognizes a class row by the old string `"machine_state"`: without them no schema-35 snapshot holding a machine-state row passes `validate` at load or at write. Every operator disposition write goes here, not in Task 1c, because an edit keeps its reason and sets `edited` (§ 3.2 rule 10, decision 34) while Task 1c keeps every constructor's result unchanged.

**Files:**
- Modify: every row type's disposition field to `Disposition`; remove `locked` and `attention_reason` (except on `UnitStateChange`) from every row type; `kernel_boot.grub_defaults` in `crates/collect/src/inspectors/kernelboot.rs`, `crates/pipeline/src/redaction/engine.rs`, `crates/pipeline/src/render/mod.rs` and the web adapter branch; `crates/core/src/snapshot.rs` (35).
- Modify: every reader (the roughly 60 match sites) to match on `Disposition`.
- Modify: each `with_include` caller a rule drives (the merge, refine's normalizers, `render/machine_state.rs`) to `decided`; refine's normalizers write `Locked { reason }` in place of `locked: true` plus a sentence; every constructor that sets `locked: true` writes `Locked { reason }`; remove `patch_missing_includes`, `clamp_locked_items` and `with_include`.
- Modify: every operator disposition write to `with_edit`, whether it calls `with_include` or a constructor today. In `crates/refine/src/session.rs`: the `SetInclude` arm of the op apply (`project_ops`) for every item kind (packages, configs, units with their drop-ins, the default target, drop-ins, quadlets, flatpaks, the tuned profile, group members, cron jobs with their generated units, generated timers, language environments); the repo op (`cascade_repo_packages`, and `apply_repo_op`'s owned repo files and keys); `recompute_view`'s classified-state copy onto the projected snapshot, which carries the row's disposition in place of rebuilding it from a bool. In `crates/refine/src/aggregate/variant_ops.rs`: the unmanaged-variant include, and `carry_path_include`, which moves the path's one disposition, `edited` included, to the selected entry and sets every other entry at the path excluded with the same reason and `edited`. An expanded op that would not change a row's include leaves the row as it is, so a cascade sets `edited` only on rows it changes. Step 3 starts with `grep -rn 'from_bool\|with_include\|FindingKind::' crates/refine/src crates/web/src` outside test modules, and converts every hit that applies an op, a cascade or a group switch; what is left is rules, fixtures and tests.
- Modify: `crates/core/src/machine_state.rs`: `is_class_disposition` (rule 10), which the serialized-value walker (`walk_value`) calls in place of its `"machine_state"` string test; rules 2, 3 and 8 read it (rule 2: `Decided` with a `machine_state` or `machine_state_varies` reason, or `Locked { machine_identity }`, naming that path's member; any other disposition at a carriable path refused, a `Locked` row with another lock reason included). Rule 8's fleet variants are Task 24's.
- Modify: `crates/core/src/types/finding.rs`: remove `FindingKind`'s serde derives and attributes; add `impl From<FindingKind> for Disposition` (`Actionable { include }` to `Decided { include, reason: None, edited: false }`; `Advisory` to `Informational` with the matching `ReportAdvisory`; `Inventory` to `Informational { advisory: None }`; `MachineState { member, include }` to `Decided { include, reason: Some(MachineState { member }), edited: false }`), with a doc comment saying Task 1c removes it. Constructors not rewritten here convert through it.
- Modify: `crates/web/src` Rust so it compiles with each DTO's wire unchanged except the core dispositions it embeds: `include` from `is_included()`, `locked` from the `Locked` variant, `attention_reason` `None`. This is the direct read § 17 Task 10 describes for the aggregate handlers; it lands here because nothing compiles without it.
- Modify: `crates/web/ui/src/api/types.ts` (`Disposition` union `decided | locked | informational`), `crates/web/ui/src/api/disposition.ts` (`isToggleable` is `kind === 'decided'`); rename `kind` in the 21 e2e fixture files and the tests that build dispositions.
- Regenerate the testdata snapshots and tarballs.

**Interfaces (produces):** `inspectah_core::machine_state::is_class_disposition(value: &serde_json::Value) -> bool`, true for a serialized `Decided` with a `machine_state` or `machine_state_varies` reason or a `Locked { machine_identity }`; rules 2, 3 and 8 call it.

**Steps:**
- [ ] **Step 1: failing tests:** in `crates/core/tests/disposition_test.rs`, `locked_with_include_is_refused` and `decided_with_advisory_is_refused` through `InspectionSnapshot::load`, and the same two in `crates/refine/tests/serde_test.rs` through `load_for_refine`; `absent_disposition_takes_field_default` (package and config rows included, network rows informational, `tuned_disposition` excluded, each `reason: None`, `edited: false`, through both loaders); `schema_34_refused` in the three loaders `snapshot-schema-versioning.md` names; `grub_defaults_is_gone` (a snapshot holding the field is refused as an unknown field); `finding_kind_conversion_table` (one case per `FindingKind` variant, deleted with the conversion in Task 1c); in `crates/core/tests/machine_state_validate_test.rs` (new, declared in `tests/main.rs`), `class_recognizer_matches_serializer_output` (serialize each of rule 2's three forms with serde and assert `is_class_disposition`, and assert false for every other variant) and `included_machine_state_row_round_trips_with_member` (written, then loaded by `InspectionSnapshot::load` and `load_for_refine`, it keeps its member and passes rule 2); in `crates/refine/tests/session_test.rs`, `repo_cascade_keeps_informational_rows` (a repo cascade over a package whose row is `Informational { advisory: Some(..) }` leaves it unchanged), `operator_writes_keep_reason_and_set_edited` (table, one case per write site above, each on a decided row with a reason: the new `include`, the same reason, `edited: true`; a variant selection moves the path's `edited` to the selected entry), `no_op_write_records_nothing` (a `SetInclude` that matches the row's include adds no timeline entry and leaves `edited: false`; a repo cascade leaves `edited: false` on a member already at its include), `undo_redo_reset_and_replay_restore_the_opened_row` (after an edit, undo and reset give the opened row with its reason and `edited: false`, redo gives `edited: true`, and a session resumed from its autosave replays to the same rows) and `view_projection_keeps_reason_and_edited` (after an edit, the projected snapshot behind the Containerfile preview holds the session row's disposition).
- [ ] **Step 2:** the loader tests fail on the schema-34 row format, the recognizer test on the old string, and the operator-write tests on a cleared reason and `edited: false`.
- [ ] **Step 3: implement** the files above.
- [ ] **Step 4:** the Step 1 tests pass; `cargo test -p inspectah-core --test integration`, `-p inspectah-refine --test integration` and `-p inspectah-web` pass; `npx tsc --noEmit` and `npx vitest run` pass.
- [ ] **Step 5:** `**Breaking:**` entry under Changed: the snapshot's disposition format, with `edited`, schema 35, re-scan. Update `finding-disposition-serde-defaults.md`, `serde-include-default-ambiguity.md`, `web-disposition-contract.md`, `variant-selection-carries-the-include.md` (the include carry now moves `edited`) and `machine-state-class.md` (the recognizer).
- [ ] **Step 6:** commit.

**Done when:** no `with_include`, `locked` field, `attention_reason` outside `UnitStateChange`, or `grub_defaults` remains under `crates/`; `FindingKind` has no serde derive and is used only by constructors and the conversion; every operator write goes through `with_edit`; the walker recognizes a class row through `is_class_disposition`; and the backlog item `inspectah-repo-cascade-flattens-advisory-dispositions` is fixed by `repo_cascade_keeps_informational_rows`.

### Task 1c: constructors, and the conversion removed (`conv/01c-disposition-constructors`; Rust lane; L)

**Spec:** decision 54.

**Files:** every constructor under `crates/` that still builds `FindingKind`, production and test code (about 1,270 lines), rewritten to the `Disposition` constructors (`included()`, `excluded()`, `from_bool`, `decided`, `Informational { .. }`), each producing the value the conversion produced; then delete `impl From<FindingKind> for Disposition`, `finding_kind_conversion_table` and `FindingKind`. No operator write is among them: Task 1b moved those to `with_edit`, so every constructor left is a rule, a collector, a fixture or a test value, and the rewrite changes no result.

**Steps:**
- [ ] **Step 1:** no new test. The change preserves behavior: the existing suite and the insta snapshots hold it.
- [ ] **Step 2: implement** the rewrite, then delete the conversion and `FindingKind`.
- [ ] **Step 3:** regenerating the testdata snapshots and tarballs gives no diff; `cargo test -p` passes for each crate the rewrite touched.
- [ ] **Step 4:** no changelog entry (internal only).
- [ ] **Step 5:** commit.

**Done when:** `grep -rn 'FindingKind' crates/` prints nothing, which also shows the conversion is gone, and the testdata regeneration in Step 3 left no diff.

### Task 2: the validation matrix (`conv/02-validate`; Rust lane; S)

**Spec:** § 7.1 rules 1 to 10 and the lock table, single-host half.

**Files:** tests in `crates/core/tests/machine_state_validate_test.rs` (created by Task 1b); `crates/core/src/machine_state.rs` only where a case finds a rule that Task 1b's restatement widened or narrowed.

**Interfaces (consumes):** `is_class_disposition` and rules 2, 3 and 8 as Task 1b restated them. It produces no new interface.

**Steps:**
- [ ] **Step 1: tests:** `validate_rules_single_host`, one case per rule 1 to 9, each refusing exactly what it refuses at `8e910c14` (rule 2: a `Locked { inspectah_own_repo }` row at a carriable path is refused; rule 10 is Task 1b's `class_recognizer_matches_serializer_output`); `inspectah_own_repo_survives_validated_write_and_load` (a COPR `.repo` file as a config row and a repo-file row, written, loaded by `InspectionSnapshot::load` and `load_for_refine`, still `Locked { inspectah_own_repo }`); `preserved_subscription_survives_validation`.
- [ ] **Step 2:** run them at the branch base. This task tests a restatement that already landed, so a passing case confirms it; a failing case names a rule Task 1b changed.
- [ ] **Step 3:** fix each failing case in `machine_state.rs`, never in the test.
- [ ] **Step 4:** pass. **Step 5:** update `machine-state-class.md` only if a fix changes what it states. **Step 6:** commit.

**Done when:** each of § 7.1 rules 1 to 10 has a case on the new types, and none refuses anything new.

### Task 4: catalog (`conv/04-catalog`; Rust and web lanes; M)

**Spec:** § 3.5 whole; § 3.4 rule 6.

**Files:** create `crates/core/src/catalog/{mod.rs,en.json}`, `crates/web/ui/src/catalog/{en.json,catalog.ts}`, `crates/web/ui/src/__tests__/fixtures/contract/catalog-render.json`; replace `ADVISORY_TYPE_LABELS` (`crates/web/ui/src/api/disposition.ts`) and its readers with `catalogLabel`.

**Interfaces (produces):**
- Rust: `pub fn label(wire_name: &str) -> Option<&'static str>`; `pub fn sentence<T: Serialize>(message: &T) -> String` (reads the tag `kind` or `key`, fills `{field}` placeholders, chooses `one` or `other` by the `plural_on` field being 1); `pub fn format_list(items: &[String]) -> String` (at most three, then "and N more").
- TypeScript: `catalogLabel(key: string): string`, `catalogSentence(message: { kind?: string; key?: string; [field: string]: unknown }): string`, `formatList(items: string[]): string`. An unknown key returns the label "Advisory" or "Reason" with the wire name in code style, and logs it once.
- One entry per wire name of `DefaultReason`, `LockReason`, `ReportAdvisoryType` and `CarryAdvisory`, in § 3.5's form (`label`, `sentence`, optional `plural_on`).

**Steps:**
- [ ] **Step 1: failing tests:** `catalog_keys_equal_wire_names` (both directions, over a test-only list of one example per variant built by an exhaustive match, so a new variant fails to compile until listed); `catalog_placeholders_equal_fields`; `catalog_render_fixture` (every case in `catalog-render.json` renders to its expected sentence); `ui_catalog_equals_core_catalog` (byte equality); Vitest `catalog.test.ts`: the same fixture through `catalogSentence`, `formatList` at 3 and 5 items, the unknown-key fallback and its single log line.
- [ ] **Step 2:** fail on the missing module. **Step 3:** implement; write the English sentences. **Step 4:** pass, `tsc`, `vitest`. **Step 5:** `codebase-layout.md` (the catalog). **Step 6:** commit.

**Done when:** every wire name has exactly one catalog entry and both lookups render the fixture identically.

### Task 3: unit advisories (`conv/03-unit-advisories`; Rust lane; M)

**Spec:** § 3.4 rule 4 and its table; § 7 row "`UnitStateChange` gains the facts".

**Files:** `crates/core/src/types/units.rs` (`UnitStateChange`: `adds_links: bool`, `reads_unknown: bool`, `attention_reason` removed); `crates/core/src/units.rs` (new); `crates/core/src/baseline.rs` (`target_needs_unit` keeps the rule, loses `target_needs_unit_text`); `crates/collect/src/inspectors/units/mod.rs` (write the facts, drop `ADDS_LINKS_REASON`, `MEMBER_OFF_REASON`, `INSTANCE_READS_UNKNOWN`); `crates/pipeline/src/render/unit_plan.rs` (`plan_units` emits typed `instance_*` advisories and reads `reads_unknown` in place of the text search; the Containerfile `# Advisory:` line for data under `/var` from the catalog sentence); `crates/refine/src/projection/decisions.rs` (`unit_state_views` stops joining text).

**Interfaces (produces):** `inspectah_core::units::row_advisories(snapshot: &InspectionSnapshot, unit: &str) -> Vec<CarryAdvisory>` (`adds_links`, `instance_reads_unknown`, `also_member_off`, `target_needs_unit { action }`); `inspectah_pipeline::render::unit_plan::unit_row_advisories(snapshot: &InspectionSnapshot, plan: &UnitPlan, unit: &str) -> Vec<CarryAdvisory>` (the core list followed by the plan's).

**Steps:**
- [ ] **Step 1: failing tests** in `crates/pipeline/tests/unit_plan_test.rs`: `unit_advisories_from_facts` (table, one case per advisory of § 3.4's table, each from its fact); `plan_finds_unknown_template_from_fact` (the export plan is unchanged against the existing unknown-template fixture); `var_data_containerfile_line_from_catalog`.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass, and the units fixtures' Containerfiles are byte-identical. **Step 5:** update `unit-state-correctness.md` and `unit-install-state.md` where they name `attention_reason`. **Step 6:** commit.

**Done when:** no unit note is carried as text, and the unit plan's decisions are unchanged on every fixture.

### Task 5: reports (`conv/05-reports`; Rust and web lanes; M)

**Spec:** § 3.1 (the synthesized row), § 3.5 (labels), § 3.6, § 10 "Advisories" and "Every default's reason".

**Files:** `crates/pipeline/src/render/{report.rs,report_data.rs,audit.rs,advisory.rs}` (labels and sentences from the catalog; `advisory_type_str` is no longer a display path; `ORPHAN_SHADOW_ADVISORY_TYPE` and the synthesized services row go; a full shadow listed with carried unit files and under Advisories; each row's reason rendered from the catalog); `crates/core/src/types/units.rs` and `crates/collect/src/inspectors/units/mod.rs` (`SystemdDropIn.shadow_rationale` removed); the drop-in DTO stops sending `shadow_rationale`.

**Steps:**
- [ ] **Step 1: failing tests** in `crates/pipeline/tests/`: `full_shadow_reported_as_carried_with_advisory` (HTML: no services row typed `full_shadow`, the file among carried unit files, listed under Advisories with the label, not counted informational; audit: the line carries the label and says the file is carried); `audit_advisory_lines_carry_labels` (every advisory line, `/var` included); `report_rows_render_reason_sentence` (a hand-built row per reason group renders its catalog sentence and no wire key).
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass; update insta snapshots and review each diff. **Step 5:** Changed entry: reports name each advisory by its label and show a full-shadow unit file as carried. **Step 6:** commit.

**Done when:** no report surface prints a serde name or the synthesized `full_shadow` row.

### Task 6: the classifier moves to pipeline (`conv/06-classify`; Rust lane; M)

**Spec:** § 4.2 "The classifier moves"; § 3.5 (`unresolved_redaction_hint`).

**Files:** create `crates/pipeline/src/classify/` from `crates/refine/src/classify.rs` with `TriageBucket`, `TriageReason`, `TriageAnnotation`, `TriageTag` (moved from `crates/refine/src/types.rs`); refine keeps only the builders of `RefinedPackage`, `RefinedConfig` and the other display types, plus ownership; `crates/refine/src/aggregate/classify.rs` imports the moved types.

**Interfaces (produces):** `inspectah_pipeline::classify::{classify_packages, classify_configs, classify_services, classify_containers, classify_tuned}`, each `(&InspectionSnapshot) -> Vec<Classified<K>>` with `pub struct Classified<K> { pub key: K, pub tag: TriageTag }`, keyed by the row's natural key (`name.arch` for packages, the path for configs, the unit name for services). `TriageReason::Custom("unresolved redaction hint")` becomes the key `unresolved_redaction_hint`, with a catalog entry.

**Steps:**
- [ ] **Step 1: failing test** in `crates/refine/tests/`: `refined_rows_unchanged_by_classifier_move` (insta snapshot of every `Refined*` list on the existing classifier fixtures, recorded before the move); the moved unit tests run from pipeline.
- [ ] **Step 2:** record the snapshot at the branch base. **Step 3:** move. **Step 4:** the snapshot is unchanged except the redaction-hint reason's key. **Step 5:** `codebase-layout.md`, `anaconda-classifier-flow.md`. **Step 6:** commit.

**Done when:** `crates/pipeline/src/classify` names no refine type and refine's rows are unchanged.

### Gate A: `dnf-makecache.timer` preset (real host; no branch)

As the real-host table says. Task 7 starts only after its result is recorded in § 12.5 and agrees with § 6.5.

### Task 7: the defaults module and `decide_host` (`conv/07-decide-host`; Rust lane; L)

**Spec:** § 4.2, § 4.3, § 4.5 (both tables, the generated-timer reconciliation, the one-reason precedence), § 5.1, § 5.4, § 5.5, § 6.5 single-host rows, decisions 6, 13, 42.

**Files:** `crates/core/src/defaults/{tables.rs,rules.rs}` (incompatible-services and runtime-updater lists moved from `baseline.rs`); `crates/pipeline/src/defaults/{mod.rs,host.rs,reconcile.rs}`; `crates/pipeline/src/orchestrate.rs` (`finish_scan`: the dnf cache pass, then `decide_host` where `apply_scan_package_defaults` runs today, then `settle_repo_ownership`, then `exclude_timers_of_excluded_cron_jobs`); `crates/pipeline/src/render/not_carried.rs` (`apply_scan_package_defaults` folded into `decide_host`; a held owner takes `unit_owner_held { hold }`); collectors stop deciding (`apply_runtime_updater_default` no longer called from the units collector; the config collector writes no machine-state default); `rpm.base_image_only` entries `Informational`; `exclude_units_of_excluded_cron_jobs` moves from `crates/refine/src/session.rs` to `reconcile.rs` and the projection calls it there.

**Interfaces (produces):**
- Core: `pub enum Candidate { Lock(LockReason), Reason(DefaultReason) }`; `pub fn resolve(candidates: impl IntoIterator<Item = Candidate>) -> Disposition` (a lock wins, then a reason at `warn`, then the first in § 4.5's table order; none means included with no reason); one rule per row of § 5.1 as `fn(&<Row>Facts) -> Option<Candidate>`, where each `*Facts` struct holds core types only (`PackageFacts { explicit: Option<bool>, repo_less: bool, investigate: Option<NeedsReviewCause>, anaconda: Option<AnacondaClass>, carriage: AutoCarriageFact }` and the like), so pipeline fills them from `classify`, `route_for` and `classify_auto_carriage`.
- Pipeline: `pub fn decide_host(snapshot: &mut InspectionSnapshot)`; `pub fn exclude_timers_of_excluded_cron_jobs(snapshot: &mut InspectionSnapshot)` (keeps `edited`).

**Steps:**
- [ ] **Step 1: failing tests** in `crates/pipeline/tests/decide_host_test.rs` (new): `scan_defaults_follow_section_5_1` (table, one case per row of § 5.1's table, each through a mock-executor scan and `finish_scan`, asserting the exact `Disposition`); `needs_review_causes` (the four causes); `repoless_installer_default_takes_unknown_provenance_at_warn`; `one_reason_precedence` (a lock beats a `warn` reason beats table order); `incompatible_service_rows` (§ 6.5: an enabling state row locked, a disabling or masking one included, a drop-in ordinary, the unit absent from the enabled inventory used for package carriage, on the presets Gate A measured); `runtime_updater_excluded_by_decide_host_not_collector` (the collector's row is included; after `finish_scan` it is excluded with `runtime_updater`); `generated_timer_of_excluded_cron_excluded_at_scan`; `base_image_only_is_informational`; `orphaned_config_takes_removed_package_leftover`; `low_confidence_language_env_excluded`; in `crates/cli/tests/`: `dispositions_unchanged_by_unmanaged_bundling` (every disposition after `bundle_unmanaged_files` equals the one `decide_host` wrote).
- [ ] **Step 2:** fail. **Step 3:** implement. Refine's single-host normalizers still run on load until Task 8 and must leave these dispositions as they are. **Step 4:** pass. **Step 5:** `**Breaking:**` entry under Changed: a scan's defaults now match an untouched refine export (§ 11's second and third bullets), re-scan. Update `not-carried-auto-packages.md`, `service-omission-model.md`, `codebase-layout.md`. **Step 6:** commit.

**Done when:** every default of § 4.1's first table except the fleet rows is written by `decide_host`, and no collector writes a default.

### Task 8: refine load and locks (`conv/08-refine-locks`; Rust lane; M)

**Spec:** § 4.2 "Refine calls neither pass" and "What refine's projection still writes", § 5.1 (load), § 5.3, § 9.1 "Load", "The lock check", "Every op on a `Locked` row".

**Files:** `crates/refine/src/normalize.rs` (on a single-host snapshot `load_for_refine` and `RefineSession::new` run no default pass; on a fleet snapshot they keep `normalize_incompatible_services`, `normalize_inspectah_repo_files`, `normalize_config_defaults`, `normalize_package_defaults` and `normalize_language_env_defaults` on the new types; `normalize_merge_hostile_configs` and `MERGE_HOSTILE_PATHS` deleted); `crates/pipeline/src/defaults/locks.rs`; `crates/refine/src/session.rs` (`check_locks` at load, at resume after replay, before export; ops on `Locked` refused; batch and cascades skip `Locked`; `hold_owners_losing_a_repo` writes `unit_owner_held { hold: repo_excluded }`); fstab entries `Informational`.

**Interfaces (produces):** `inspectah_pipeline::defaults::check_locks(snapshot: &InspectionSnapshot) -> Result<(), LockViolation>`, with `pub enum LockViolation { NotLocked { item }, LockedWithoutRule { item }, MixedLockAtPath { path }, IdentityVariantsUnlocked { path } }` (the last two meaningful once Task 24 exists). A refused op returns 422 with `{"error": "row_locked", "item_id": ...}`.

**Steps:**
- [ ] **Step 1: failing tests:** `check_locks_refuses_each_contradiction` (table over the four violations at load, resume and export); `op_on_locked_row_is_422` (one case per op: `SetInclude` both ways, `SelectVariant`, `EditVariant`, `DiscardVariant`); the existing `set_include_on_locked_item_is_rejected` now asserts `Err`; `batch_and_cascades_skip_locked_rows`; `replay_stops_at_refused_op_and_names_it`; `single_host_load_changes_no_disposition` (every disposition of a decided snapshot equal after `RefineSession::new`); `refine_and_web_name_neither_pass` (scan `crates/refine/src` and `crates/web/src` for `decide_host` and `decide_fleet`); in `crates/collect/tests/config_test.rs`, `fstab_and_crypttab_are_never_config_rows` (RPM and ostree branch); Task 2's own-repo test extended: every op on it refused.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** `**Breaking:**` entry: refine refuses a snapshot whose locks contradict the lock rules and every edit to a locked row; only a row that would enable an incompatible unit is locked. Update `refine-server-trust-boundary.md` if it states the old relock. **Step 6:** commit.

**Done when:** refine writes no default on a single host and repairs no lock anywhere.

### Task 9: the acknowledgement and bulk actions (`conv/09-acknowledge`; Rust and web lanes; L)

**Spec:** § 9.1 "The `warn` acknowledgement" (the request table, every row), "Cascades never acknowledge", the `machine_state_varies` two-op override, "Turning a repo back on restores its packages"; decisions 33, 46, 47, 50, 56.

**Closes** `inspectah-repo-cascade-flattens-advisory-dispositions` (inspectah-team backlog): Task 1b fixed its flattening half, and this task carries its re-enable restore. The orchestrator closes the item after this task lands.

**Files:** `crates/refine/src/types.rs` (`acknowledged: bool`, `#[serde(default)]`, on `SetInclude`, `SelectVariant`, `EditVariant`, `DiscardVariant`); `crates/refine/src/session.rs` (the rule; `apply_batch` runs each op through `validate_target`, the lock check and the acknowledgement check and refuses the batch whole; replay stops at a refused batch; `project_ops` keeps, per repo, the dispositions an exclude's cascade found and `apply_repo_op` restores them on the next include, through the same include path that leaves `warn` rows unchanged); `crates/web/src/handlers.rs` (`batch_toggle_group` refuses `include: true` with 400 before building any op; `apply_op` refuses `TimelineEntry::Batch` with 400); the op response gains `left_unchanged: Vec<ItemId>` for a cascade or group switch; `crates/web/ui/src/components/Sidebar.tsx` ("Exclude all" only, the Packages confirmation kept, Ctrl or Cmd, Shift and A removed, Shift and X kept); `crates/web/ui/src/components/UnmanagedFileList.tsx` and `App.tsx` ("Reset to All" and `handleUnmanagedResetAll` removed; "Include None" and the per-directory switch kept, single host only); `MainContent.tsx` (the confirmation dialog sends `acknowledged: true` for machine-state rows and `unknown_provenance` packages; nothing else sets it).

**Restore design** (decision 56). The memory is a local of `project_ops`'s replay, keyed by `RepoIndex::repo_identity`, and never stored, so undo, redo, reset and resume stay consistent with no new state; the alternative, a session field, would have to be kept in step with each of them. A package "changed while the repo was off" is detected by comparing its disposition with the one the exclude left, rather than by marking it from every op that can reach it, so the package op, the group switch and "Exclude all" need no hook. The restore sits here rather than in Task 8 because this task rewrites the cascade's include path for `warn` rows, so the include side of a repo cascade is designed in one place.

**Interfaces (produces):** refusal body `{"error": "warn_unacknowledged", "item_id": ...}` with status 422; `RefinementOp::{SetInclude, SelectVariant, EditVariant, DiscardVariant}` each with `acknowledged`.

**Steps:**
- [ ] **Step 1: failing tests** in `crates/refine/tests/session_test.rs` and `crates/web/tests/api_test.rs`: `acknowledgement_request_table` (one case per row of § 9.1's request table, asserting status, body and the resulting snapshot and timeline); `batch_toggle_include_is_400` on every group and section slug, nothing changed; `batch_exclude_excludes_warn_rows_skips_locked_one_undo_step`; `cascade_and_group_switch_leave_warn_rows_and_list_them` (a repo restore of a `warn` package remembered as included among the cases, decision 56); `api_op_refuses_batch_entry` (three batch contents, snapshot and timeline unchanged); `replay_stops_at_recorded_include_batch`; `edit_and_discard_on_included_warn_row_need_acknowledgement` (live and on replay); Vitest: the sidebar menu has no "Include all"; the unmanaged list has no "Reset to All"; Playwright `keyboard.spec.ts`: Ctrl or Cmd, Shift and A does nothing on each element the Shift and X tests use, and Shift and X still runs "Exclude all"; `refine-controls.spec.ts`: the per-directory switch sends one `SetInclude` per file, a `warn` include refused; in `crates/refine/src/session.rs`, `repo_reenable_restores_remembered_selection` (table, on a repo with an included leaf, an excluded dependency, an operator-excluded package and an `Informational` member, asserting each package's exact `Disposition` after exclude then include: untouched members equal their pre-exclude value with `edited` false and the dependency still excluded; the operator's earlier exclusion comes back with `edited` true; the `Informational` member never changes; a package included by its own `SetInclude` while the repo is off stays included, and one excluded by a group switch while off stays excluded; a second exclude while the first is in effect keeps the first memory; a second off and on cycle restores the same selection; a repo with no exclude in the active timeline includes every member); `repo_reenable_restore_through_undo_redo_reset_and_resume` (exclude, include, then undo, redo, undo twice and reset each give the projection the timeline names, and an autosaved session resumed with `resume_from` projects the same dispositions as the live one).
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass, `tsc`, `vitest`, the two Playwright specs. **Step 5:** `**Breaking:**` entry for the request contract; Changed entry for the bulk menu (§ 11's last paragraph); Changed entry, not breaking: turning a repo back on in refine restores the package selection it had when it was turned off, instead of including every package from it. Update `refine-server-trust-boundary.md` and `web-ui-direct-request-guard.md`. **Step 6:** commit.

**Done when:** no request includes a `warn` row without `acknowledged: true`, only the server builds a batch, and a repo turned off and on again leaves every package as it was before the exclude except those changed while it was off and the `warn` packages it lists.

### Task 10: single-host DTOs (`conv/10-single-host-dtos`; web lane; L)

**Spec:** § 9.2 "Single-host row families" (every row of the table) and "Machine-state rows" (the single-host fields: `disposition`, `advisories`, and `override` as the level), § 9.3 item 2 (the data `MachineStateGroup`'s control reads), § 9.4 (first, second and third bullets for the single-host bodies).

**Files:** `crates/web/src/web_types.rs`, `crates/web/src/adapter.rs`, `crates/web/ui/src/api/types.ts`; every DTO in § 9.2's single-host table sends `disposition`, `level` (`Disposition::level(false)`) and `advisories` (`unit_row_advisories` for unit rows, `full_shadow` for drop-ins) in place of `include`, `locked`, `attention_reason`, `shadow_rationale`; `GeneratedTimerDto.cron_job_excluded` read from the reason; `ContextItem` gains `advisory` in TypeScript; group and repo counts read the `Locked` variant; the single-host DTOs and the types they hold gain `Deserialize`; `ProvisioningNoticeDto::Owed.command` and `ProvisioningStepDto.command` become `String`; `MachineStateRowDto` (`adapter::machine_state_rows`) and its TypeScript type replace `include` with `disposition` (the row's `Disposition`; absent on a withheld row, which has `override: never` and no disposition, § 3.2 rule 1) and `advisories` (the row's carry advisories), and read `override` from `Disposition::level(false)` on a row that holds content, so Task 11's control on `MachineStateGroup` reads only what the server sends (the fleet-only fields are Task 35's); re-record the single-host and post-response fixtures from the real handler where `system_tuning_fixtures_test.rs` shows how, the machine-state view fixtures (`crates/web/ui/src/__tests__/fixtures/system-tuning/machine-state*.view.json`) included.

**Steps:**
- [ ] **Step 1: failing tests:** `crates/web/tests/fixture_round_trip_test.rs` (new): `each_single_host_fixture_round_trips` (deserialize with unknown fields refused, serialize, compare); `crates/web/tests/decision_surface_test.rs`: `every_row_family_sends_disposition_level_advisories` (one case per § 9.2 table row); `generated_timer_keeps_cron_job_excluded_and_refuses_include`; `machine_state_rows_send_disposition_and_advisories` (a row holding content sends its decided disposition with its `machine_state` reason, `advisories`, and `override` from the member's level; a withheld row sends neither field and `override: never`); Vitest: `ContextItem` renders its advisory.
- [ ] **Step 2:** fail. **Step 3:** implement; record fixtures. **Step 4:** pass, `tsc`, `vitest`. **Step 5:** update `web-disposition-contract.md` and `e2e-fixtures-are-hand-maintained.md`. **Step 6:** commit.

**Done when:** no single-host DTO sends `include`, `locked` or `attention_reason`; this closes `inspectah-refine-frontend-drops-the-var-context-item-advisory`.

### Task 11: the shared disposition control (`conv/11-disposition-control`; web lane; M)

**Spec:** § 9.3 item 2; § 9.2 "`triage.reason` is a triage key" (the single-host half: `AUTO_EXCLUDE_LABELS` gives way to the catalog).

**Files:** create `crates/web/ui/src/components/DispositionControl.tsx`; consumers `DecisionItem.tsx`, `PackageList.tsx` (single-host shell; the fleet list is Task 31), `unitOutcome.ts` and `UnitGroup.tsx`, `MachineStateGroup.tsx`, `ContextItem.tsx` (its advisory list).

**Interfaces (produces):** `DispositionControl` props: `disposition: Disposition`, `level: OverrideLevel`, `advisories: Advisory[]`, `fleet?: Prevalence`, `itemId: ItemId`, `label: string`, `pending: boolean`, `onChange(include: boolean, acknowledged: boolean): void`. A `warn` row opens the confirmation and calls `onChange(include, true)` only from it. The disposition alone decides whether a switch shows.

**Steps:**
- [ ] **Step 1: failing tests** (Vitest, reading Task 10's recorded fixtures, no hand-built rows): `DispositionControl.test.tsx`: a switch for `decided`, a lock with its reason for `locked`, neither for `informational`; the reason sentence from the catalog; the advisory list headed "Advisories"; a `warn` include opens the dialog; each consumer renders the control, `MachineStateGroup` from the recorded machine-state fixture's `disposition`, `override` and `advisories`.
- [ ] **Step 2:** fail. **Step 3:** implement; remove `AUTO_EXCLUDE_LABELS`. **Step 4:** pass; Playwright `a11y.spec.ts` on the control. **Step 5:** none (no user-visible change beyond Task 9's). **Step 6:** commit.

**Done when:** every single-host consumer of § 9.3 item 2 renders `DispositionControl`.

### Task 12: single-host counts (`conv/12-single-host-counts`; Rust and web lanes; S)

**Spec:** § 3.3 (counts, `SectionStats.informational`), § 9.3 item 1 (single-host surfaces, the Export dialog text).

**Files:** `crates/refine/src/types.rs` (`SectionStats { included, excluded, informational }` built only with `bucket`); `crates/web/ui/src/api/disposition.ts` (`bucketOf(d: Disposition): Bucket`, exhaustive switch); `ExportDialog.tsx` (informational rows "are listed in the audit report"); the in-list rollups of § 9.3's table on `bucketOf`.

**Steps:**
- [ ] **Step 1: failing tests:** Rust `section_stats_from_bucket` (each variant counted in its bucket; a `Locked` row is `excluded`; a machine-state row by its include); Vitest `bucketOf.test.ts` reading `disposition-buckets.json`; `ExportDialog` text.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** Changed entry: the Export dialog no longer says informational rows' files are not copied. **Step 6:** commit.

**Done when:** no single-host count is a remainder; closes `inspectah-advisory-stats-bucket-counts-inventory-rows-and-the-export-dialog-says-their-files-are-not-copied`.

### Task 13: single-host parity and flow tests (`conv/13-single-host-parity`; Rust and web lanes; M)

**Spec:** § 12.2 (single host, the manifest, the upload case), § 12.1 rows § 3.2 to § 5 not yet covered, § 12.3 rows that are single-host.

**Files:** `crates/refine/tests/export_parity_test.rs` (rewritten on the manifest); `crates/web/ui/e2e/{refine-controls,machine-state,repos,triage}.spec.ts`; re-record the e2e single-host fixtures at schema 35.

**Steps:**
- [ ] **Step 1: failing tests:** `scan_tarball_equals_untouched_export` (byte equality over the listed files and directories, snapshots as values, exactly `audit-report.html`, `README.md` and `kickstart-suggestion.ks` only in the scan, no other member on either side); `upload_differs_only_by_section_5_2_list`; the touched flows in Playwright against the re-recorded fixtures.
- [ ] **Step 2:** run against `main`; the parity test fails wherever a default still differs. **Step 3:** fix each difference at its source in `decide_host` or the projection, never in the test. **Step 4:** pass. **Step 5:** none. **Step 6:** commit.

**Done when:** single-host parity holds over § 12.2's manifest.

### Task 14: landing 1 changelog and docs (`conv/14-landing1-docs`; docs dispatch in the shared checkout; S)

**Spec:** § 11 (the landing-1 entries), § 11's last paragraph (docs that describe a scan-versus-export difference).

- [ ] Hold `[Unreleased]` to § 11's landing-1 items as net changes, each under the 80-word ceiling.
- [ ] Update `docs/how-to/review-and-refine.md`, `docs/reference/triage-classification.md`, `docs/reference/snapshot-schema.md` and any other page under `docs/` that describes a scan-versus-export difference or the old disposition kinds (`grep -rn 'actionable\|inventory\|locked' docs/`).
- [ ] Commit with `git commit --only <paths>`. The orchestrator then lands landing 1.

**Done when:** landing 1 is on `main` and its docs and changelog describe its end state.

---

## Landing 2: the fleet and its row (schema 36)

After it, an aggregate tarball equals an untouched refine export of it, and refine shows a fleet through the new aggregate row and counts.

### Task 15: `MergedFacts` (`conv/15-merged-facts`; Rust lane; L)

**Spec:** § 4.2 "The merge records facts", § 6.13 last paragraph, § 7 row "Aggregate prevalence gains", decision 5.

**Ordering:** § 4.2 makes `decide_fleet` the merge's only conversion to a snapshot, so it exists from this task. Here its body is today's merge decisions moved unchanged (`narrow_non_universal`, the runtime-updater call, the kernel-boot tuned gate, `merge_default_target`'s and `merge_fcontext_rules`' exclusions), so the aggregate output is unchanged and today's merge tests move with it. Task 18 replaces the body with § 4.6. The aggregate command calls it on both output paths from this task.

**Files:** `crates/core/src/aggregate/{mod.rs,merge.rs}` (`merge_snapshots` returns `MergedFacts`; every `set_include` and `AggregateMergeable::set_include` removed); `crates/core/src/types/aggregate.rs` (`AggregatePrevalence` gains `included_on`, `edited_on`, `no_decision`, `explicit_on: Option<u32>`, `reasons: Vec<ReasonHosts>`); `crates/pipeline/src/defaults/fleet.rs`; `crates/cli/src/commands/aggregate.rs`; `crates/core/src/snapshot.rs` (36).

**Interfaces (produces):** `pub struct MergedFacts` (no `Serialize`, private fields, read accessors including `host_cmdlines() -> &[(String, String)]` in host order and `contributions(item) -> &[HostContribution]`); `pub struct ReasonHosts { pub reason: DefaultReason, pub hosts: Vec<String> }`; `inspectah_pipeline::defaults::decide_fleet(facts: MergedFacts) -> InspectionSnapshot`.

**Steps:**
- [ ] **Step 1: failing tests:** a `compile_fail` doc test that `serde_json::to_string(&facts)` and `render_all(&facts, ..)` do not compile; `prevalence_tallies_from_serialized_hosts` (included-on, edited-on, no-decision and the hosts per reason, from host snapshots written and read back); `schema_35_refused`; the moved merge tests pass unchanged through `decide_fleet`.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass; aggregate fixtures' outputs unchanged. **Step 5:** `**Breaking:**` schema 36 entry, re-scan (one entry for the landing, rewritten by later tasks). **Step 6:** commit.

**Done when:** `merge.rs` sets no include.

### Task 16: presence (`conv/16-presence`; Rust lane; M)

**Spec:** § 6.1 whole, decision 12, decision 36.

**Files:** `crates/core/src/aggregate/merge.rs` (the § 6.1 `config.files` table; an unread copy is present with no variant; a cross-tree symlink placeholder and an uncaptured file never join a content variant; `content_captured()` false for placeholders).

**Steps:**
- [ ] **Step 1: failing tests** in `crates/core/tests/aggregate_merge_test.rs`: `presence_table` (one case per line of § 6.1's table, through serialized host snapshots); `no_payload_row_never_votes` (both hostname orders); the four count cases of § 12.1's § 6.1 row (1/3, 2/3, a deleted RPM-owned config absent, a package and an unowned file each 2/3); `host_missing_a_section_is_absent_from_its_rows` (Review focus 3).
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** none (Task 18 states the fleet defaults). **Step 6:** commit.

**Done when:** closes `inspectah-cross-tree-symlink-placeholders-count-as-payload-votes-in-fleet-merge`.

### Task 17: payload groups for every kind (`conv/17-payload-groups`; Rust lane; L)

**Spec:** § 6.2 (variant identity, placeholders, the unmanaged table and its bullets "An observation never votes", "No entry is offered", "What is compared", "What reaches the snapshot"), § 6.7, § 6.8 (payload comparison, repo files, tuned profile, default target, file-context rules), § 7 rows for placeholders, value lists, repo-file variants and unmanaged observations; decisions 9, 10, 11, 39, 40, 52, 53.

**Files:** `crates/pipeline/src/redaction/engine.rs` (each stored text numbers its placeholders afresh; `CounterRegistry::issued` stays snapshot-wide for the hint check); `crates/core/src/aggregate/merge.rs` (payload comparison without `disposition`, `locked`, `aggregate` and variant selection; ties by the hash of the compared value; repo files as a variant kind; unmanaged entries grouped by the one compared field of "What is compared"; `units.default_target.values` and `kernel_boot.tuned_values` in rank order; file-context values with their hosts; `/etc/hosts` as an ordinary config); `crates/refine/src/types.rs` (`ItemId::RepoFile { path }`); `crates/refine/src/aggregate/variant_ops.rs` (`item_path` accepts `RepoFile`); `crates/web/src/aggregate_handlers.rs` (`aggregate_diff` accepts `RepoFile`); `crates/core/src/types/hash.rs` (new): `ContentHash` moves here from `crates/refine/src/types.rs` with its methods and serde form unchanged, because the merge in core breaks ties with it and refine depends on core, not the reverse; refine's `types` module re-exports it (`pub use inspectah_core::types::hash::ContentHash`), so its users in refine and web keep their imports.

**Interfaces (produces):** `pub struct ValueEntry<T> { pub value: T, pub hosts: Vec<String> }`; `DefaultTargetSection.values: Option<Vec<ValueEntry<TargetUnit>>>`, `KernelBootSection.tuned_values: Option<Vec<ValueEntry<String>>>`, absent on a single host; `inspectah_core::types::hash::value_hash<T: Serialize>(value: &T) -> ContentHash` (SHA-256 of `serde_json::to_string`), used for ties here and for option hashes in Task 36.

**Steps:**
- [ ] **Step 1: failing tests:** `placeholders_numbered_per_text` (one file redacted on two hosts whose other files hold different secrets is one variant; an `.env` file the snapshot also holds, the same); `literal_redacted_tokens_are_two_variants` (`REDACTED_NODE_1` and `REDACTED_NODE_2`, redaction on and off; the lock itself is Task 24's); `payload_tie_by_hash` (both hostname orders); `cron_and_flatpak_differing_only_in_decision_fields_are_one_payload`; `repo_file_variants`; the unmanaged cases of § 12.1's § 6.2 row that concern grouping (no host keyed: two link targets, a link beside a withheld payload; three hosts, one link target, different timestamps, one entry 3/3; three targets, three entries); `value_lists_in_rank_order` (default target complete `TargetUnit` through serialization and load; tuned names); `every_first_host_rule_uses_the_merge_host_order` (Review focus 5, the carried-bytes and displayed-row sites); `inputs_differing_in_redaction_state_warn` (§ 6.2: one host scanned raw and one redacted gives one aggregate warning naming the hosts in each state; today the command only gates export on a raw input, so this warning is new, built from a typed `redaction_state_differs { raw_hosts, redacted_hosts }` with a catalog sentence).
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** Changed entry: placeholders are numbered within each file (not breaking, § 11); update `codebase-layout.md` (`types/hash.rs`), `redaction-owns-the-snapshot-object.md` and `nonrpm-stored-path-normalization.md` if they state scan-wide numbering or row grouping. **Step 6:** commit.

**Done when:** every kind with a payload has a winner, per-variant counts and hosts, whatever its presence.

### Task 18: `decide_fleet` (`conv/18-decide-fleet`; Rust lane; L)

**Spec:** § 4.4 (the contributions table, the reason carry rule), § 4.6 (all nine steps, the reason table), § 6.2 (winner, `tied_winner`, `minority_winner`, `per_host_content`, `entry_kinds_differ`), § 6.8 (`payload_differs`, `value_differs_across_hosts`, the default-target and tuned defaults), § 6.13; decisions 8, 27, 30, 41, 43, 44, 48.

**Files:** `crates/pipeline/src/defaults/fleet.rs` (the body replaced by § 4.6's steps, each a private function named for its step); `crates/core/src/defaults/rules.rs` (the fleet-only rules); the context rules of Task 7 called on merged data in step 7; the generated-timer reconciliation and `settle_repo_ownership` in step 9.

**The precedence matrix is built across tasks.** This task creates `fleet_rule_precedence_matrix` with § 12.1's rows that need only this task: three contents at one path (row 2), the stock tuned profile (row 7), the four-host file-context key (row 8, its disposition and counts; the op assertions are Task 36's), and the repo-less packages (row 9). Task 20 adds rows 1 and 6, and Task 24 rows 3 to 5.

**Steps:**
- [ ] **Step 1: failing tests** in `crates/pipeline/tests/decide_fleet_test.rs` (new): `host_agreement` (every host has it and every host with a decision included it; an unread host and a placeholder host do not veto; an untouched and an edited host as § 4.4's table says, through serialized host exports; the reason carried when every excluding host gave one, `not_included_on_every_host` otherwise); `reason_table` (one case per row of § 4.6's reason table that this task's rules set, each through serialized host snapshots); the first acceptance case (two hosts, `/etc/sysctl.d/99-driftify.conf` at 1/1 and 1/1, included, `tied_winner`, winner by hash); `per_host_rule_at_three_not_two`; `entry_kinds_differ_cases` (§ 12.1's keyed-plus-withheld and keyed-plus-link cases in both hostname orders, `plain`, each entry and its hosts, the other host counted present with its include); `fleet_rule_precedence_matrix` (rows 2, 7, 8, 9).
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** `**Breaking:**` fleet-defaults entry (§ 11's fifth bullet), written for the rules landed so far and completed by Tasks 19 to 24. Update `aggregate-vs-single-host-behavioral-split.md`. **Step 6:** commit.

**Done when:** every step of § 4.6 runs in order and a final step's disposition is never changed later.

### Task 19: packages (`conv/19-fleet-packages`; Rust lane; M)

**Spec:** § 6.3, § 4.4 "explicit on every host", § 4.6 step 7, § 10 "Not carried"; decisions 8, 31.

**Files:** `crates/core/src/aggregate/merge.rs` (per-package `explicit_on`; a package explicit on some hosts keeps its row); `crates/pipeline/src/defaults/fleet.rs` (`installed_with` from each host's explicit fact; the unit-owner rule over "package in the image"; `unit_owner_held`); `crates/pipeline/src/render/not_carried.rs` (the fleet notice); `crates/cli/tests/not_carried_parity_test.rs` (fleet case).

**Steps:**
- [ ] **Step 1: failing tests:** `explicit_on_every_host_included`; `explicit_on_some_row_exists` (by `name.arch`, both counts, `installed_with { parents }`); `unit_owner_carried` and `held_owner_unit_owner_held`; `excluding_parent_leaves_row_unchanged`; `host_without_leaf_data_contributes_no_explicit_fact`; `fleet_not_carried_notice_parity` (a fixture whose notice is known and not empty; refine view and export agree); `per_host_repo_file_keeps_its_packages_routes` (Review focus 2); precedence row 9 already passes from Task 18.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** extend the fleet-defaults entry; update `not-carried-auto-packages.md`. **Step 6:** commit.

**Done when:** the leaf-only merge is gone (acceptance case "The leaf-only merge").

### Task 20: units (`conv/20-fleet-units`; Rust lane; M)

**Spec:** § 6.4, § 6.5 in a fleet, § 4.6 steps 3, 6 and 8; decision 28.

**Files:** `crates/core/src/aggregate/merge.rs` (a unit's state as a payload; a preset host's vote from the unit inventory); `crates/pipeline/src/defaults/fleet.rs` (step 3's incompatible-service lock on the winning state; step 8 with `unit_not_in_image { package }`; the tie rules).

**Steps:**
- [ ] **Step 1: failing tests:** `unit_state_most_prevalent_with_preset_votes`; `unit_state_tie_rules` (enabled beats anything; disabled beats masked); `state_row_follows_its_package`; `incompatible_service_fleet_rows` (§ 6.5's three rows, judged on the winning state, on Gate A's presets); precedence rows 1 and 6.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** extend the fleet-defaults entry; update `unit-install-state.md`. **Step 6:** commit.

### Task 20b: incompatible units keep their inventory vote (`conv/20b-incompatible-vote`; Rust lane; S)

**Spec:** § 6.4, § 6.5, decision 57.

**Files:** `crates/pipeline/src/defaults/host.rs` (`decide_host` no longer drops the enabled inventory entry of an incompatible unit); the fleet lock path (`fleet_locks`, or wherever the same drop happens).

**Steps:**
- [ ] **Step 1: failing tests:** `stock_host_casts_preset_vote` (two hosts disable `dnf-makecache.timer`, one is stock: disabled on 3 of 3, included); `incompatible_unit_not_enabled_for_package_carry` (an enabled incompatible unit does not make its owner package carried); the existing pinning test flips to the new reading.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** add the changelog line. **Step 6:** commit.

### Task 21: kernel arguments and `/etc/hosts` (`conv/21-fleet-kargs`; Rust lane; M)

**Spec:** § 6.6 (all bullets and examples), § 6.7, § 7 rows `kernel_boot.argument_tallies` and `network.hosts_additions`; decision 45 (read-only in these landings).

**Files:** `crates/pipeline/src/defaults/fleet.rs` (argument merge from `MergedFacts::host_cmdlines` through `kernel_args`, `operator_kargs`, `kernel_name_eq`); `crates/core/src/types/kernelboot.rs` (`argument_tallies: Option<Vec<ArgumentTally>>`, each value `Vec<Option<String>>`, `null` for a bare flag; `ArgumentTally::advisories`); `crates/core/src/aggregate/merge.rs` (`hosts_additions` removed from `merge_network_sections`); `crates/pipeline/src/render/kickstart.rs`.

**Interfaces (produces):** `pub struct ArgumentTally { pub name: String, pub carried: bool, pub reason: Option<DefaultReason>, pub values: Vec<ValueEntry<Vec<Option<String>>>> }`, the stored facts only, `values` in rank order with the winner first; `impl ArgumentTally { pub fn advisories(&self, total: usize) -> Vec<CarryAdvisory> }`, which computes `minority_winner`, `tied_winner` and `payload_differs` from `values` and the fleet's host count at projection and is never stored (§ 3.4 rule 2, § 6.13). Task 30's kernel-argument list, and any report line that names an argument's advisory, call it.

**Steps:**
- [ ] **Step 1: failing tests:** `section_6_6_examples` (the five examples); `repeated_argument_is_one_value`; `carried_order_and_spelling`; `bare_flag_and_empty_assignment_stay_apart` (two orders of hosts, both hostname orders); `quoted_and_nested_equals_kargs_carry_their_raw_spelling` (Review focus 4); `redacted_argument_left_out_and_owed`; `kickstart_has_no_merged_hosts_list`; `argument_tallies_store_facts_not_advisories` (a serialized fleet snapshot has no `advisories` key in any tally, and `advisories` on the loaded tallies gives `payload_differs` for § 6.6's `audit=1` example and `tied_winner` for a tie).
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** extend the fleet-defaults entry; `**Breaking:**` line that the kickstart no longer lists every host's `/etc/hosts` lines; update `kernel-arguments-file.md`. **Step 6:** commit.

### Task 22: ownership (`conv/22-fleet-ownership`; Rust lane; M)

**Spec:** § 6.10 table and "Id collisions"; decisions 15, 18, 38, 51.

**Files:** `crates/core/src/aggregate/merge.rs` (`merge_ownership_sections` fills `paths`, `users`, `groups`, `tmpfiles_accounts`; `storage.var_directories[].ownership`; per-account ids with hosts; the ownership tallies); `crates/core/src/types/ownership.rs` (the fields for other ids and hosts).

**Steps:**
- [ ] **Step 1: failing tests** in `crates/core/tests/aggregate_merge_test.rs`: `ownership_table_rows` (one per row of § 6.10's table, `declared_by` by decision 51 included); `tied_owner_pair_both_orders`; `id_collision_rule` (the two-host `postgres` and `redis` example; id 0 only for `root`; an account with no candidate left listed and not pinned).
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** update `carried-file-ownership.md`; remove the interim `aggregate_interim_fails_closed` test the ownership plan named, now replaced. **Step 6:** commit.

### Task 23: directory accounts (`conv/23-directory-accounts`; Rust lane; S)

**Spec:** § 6.10 "Directory accounts on every path", § 6.12; decision 16.

**Files:** `crates/core/src/aggregate/merge.rs` (`merge_usersgroups_sections` leaves out names the merged ownership resolves as directory accounts); `crates/pipeline/src/render/ownership.rs` (`resolve_name` reads a recorded `Directory` source first); `crates/pipeline/src/render/users.rs` (`ProvisioningDelivery::from_snapshot` and the users block refuse a directory account with a notice row).

**Steps:**
- [ ] **Step 1: failing test:** `directory_account_never_created` (a name local on one host and a directory account on another, under both `local_user_delivery` values: no `useradd`, `groupadd`, kickstart or blueprint line names it, and a notice row does).
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** `**Breaking:**` line: a fleet never creates an account any host resolves from a directory, and pins no id twice. **Step 6:** commit.

### Task 24: machine state in a fleet (`conv/24-fleet-machine-state`; Rust lane; L)

**Spec:** § 6.9 whole, § 7.1 rules 8, 11, 12, 13 and "A failed read at a carriable path", § 4.6 steps 3 and 4, § 9.1 "The lock check" (the path-wide and identity checks); decisions 26, 37, 44, 49.

**Files:** `crates/core/src/types/machine_state.rs` (`CarriableMember::names_machine(self) -> bool`: true for `hostname`, `iscsi_initiator_name`, `salt_minion_id`, `nvme_host_id`, `ipa_default_conf`); `Disposition::level` reads it in a fleet; `crates/core/src/aggregate/merge.rs` (the class-path carve-out in `ClassPaths::from_hosts` and `class_representative`; carriable members kept with content, variants and hosts); `crates/pipeline/src/defaults/fleet.rs` (steps 3 and 4: `machine_identity`, `machine_state`, `machine_state_varies`); `crates/core/src/machine_state.rs` (rules 11 to 13); `crates/pipeline/src/defaults/locks.rs` (`MixedLockAtPath`, `IdentityVariantsUnlocked`).

**Steps:**
- [ ] **Step 1: failing tests:** `fleet_machine_state_table` (§ 6.9's three rows); `identity_member_at_warn_in_fleet` (`hostname`, `nvme_host_id` and `ipa_default_conf` at 2/3 and 3/3, each `warn`, refused without the acknowledgement and included with it; a single host keeps each member's own level); `machine_state_never_included_by_host_agreement`; `class_path_carve_out_and_each_withheld_case` (both hostname orders); `fleet_path_where_every_read_failed_stays_withheld`; `fleet_machine_state_variants_survive_validated_write_and_load` (both differing-content rows); `fleet_hostname_variant_copied_elsewhere_is_refused`; `no_credential_or_member_content_outside_refine` (no member content in any report, notice or warning); `check_locks_path_wide_and_identity`; precedence rows 3, 4 and 5.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** extend the fleet-defaults entry; update `machine-state-class.md`. **Step 6:** commit.

### Task 25: host provenance (`conv/25-host-provenance`; Rust lane; S)

**Spec:** § 6.11; decision 20.

**Files:** `crates/core/src/aggregate/mod.rs` (`merge_snapshots` keeps one record per host: name, how the name was obtained, the rest of its `meta`; the merged `meta` union removed); `crates/core/src/types/aggregate.rs`.

**Steps:**
- [ ] **Step 1: failing tests:** `one_metadata_record_per_host`; `overridden_name_marked_on_its_host_only`.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** Added entry: a fleet records each host's metadata and how its name was obtained. **Step 6:** commit.

**Done when:** closes `inspectah-aggregate-carries-no-hostname-provenance`.

### Task 26: the aggregate command and refine's fleet passes (`conv/26-fleet-parity`; Rust lane; M)

**Spec:** § 4.2 (each output path writes the snapshot `decide_fleet` returned), § 5.1 and § 9.1 "Load" (landing 2 removes refine's fleet passes, the `leaf_packages` clearing and the two prevalence gates), § 12.2 (fleet), § 8 (`/usr` entries survive the merge).

**Files:** `crates/cli/src/commands/aggregate.rs`; `crates/refine/src/normalize.rs` and `crates/refine/src/session.rs` (every default pass and the fleet `leaf_packages` clearing removed; `load_for_refine` and `RefineSession::new` run no default pass on any snapshot); `crates/refine/tests/export_parity_test.rs` (fleet case).

**Ordering against § 12.2:** the fleet parity case here uses a fixture with no unmanaged payload, because payload staging is Tasks 27 and 28; Task 28 adds the case with an included offered payload that § 12.2 requires.

**Steps:**
- [ ] **Step 1: failing tests:** `each_aggregate_output_writes_the_decided_snapshot` (the tarball's and the directory output's snapshots equal `decide_fleet`'s, as values); `aggregate_tarball_equals_untouched_export` (manifest as § 12.2, no unmanaged payload); `fleet_load_changes_no_disposition`; `usr_entries_survive_the_merge`.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** none beyond the fleet-defaults entry. **Step 6:** commit.

**Done when:** refine decides no default on any snapshot.

### Task 27: fleet payloads in the aggregate command (`conv/27-fleet-payload-store`; Rust lane; M)

**Spec:** § 6.2 "Where a fleet's bytes come from" (first four bullets), § 7 row for held bytes and the store; decisions 35, 52.

**Files:** `crates/cli/src/commands/aggregate.rs` (read each input's `unmanaged/` with its snapshot: regular-file entries only, confined to `unmanaged/`, each hashed by SHA-256 against its row's key; a mismatch is a warning naming the host and the path and is not held; the store under `aggregate/unmanaged/<digest>` filled from the first host in hostname order); `crates/core/src/types/nonrpm.rs` (`bytes_held: bool` on a fleet's keyed entry); `crates/pipeline/src/render/unmanaged.rs` (the one staging function; `unmanaged_file_withheld` gains `payload_not_in_inputs`); `crates/pipeline/src/render/configtree.rs` if it hosts `unmanaged_file_withheld`.

**Interfaces (produces):** `pub fn stage_fleet_unmanaged(snapshot: &InspectionSnapshot, store: &Path, out: &Path) -> Result<(), StageError>` (for each included path whose selected variant is offered, the store's bytes, their SHA-256 checked before write; each included winning link recreated as the bundler recreates one; a missing or mismatched store entry refuses and names the path).

**Steps:**
- [ ] **Step 1: failing tests** in `crates/cli/tests/`: `input_payload_hash_mismatch_warned_not_held`; `store_holds_each_held_key_once_from_first_host`; `aggregate_tarball_stages_selected_offered_payload`; `entry_with_no_input_bytes_is_payload_not_in_inputs` (no `COPY`, no extraction, no shipped-copy advice); the real-tarball case of § 12.1's § 6.2 row (refined host tarballs A and B that excluded X beside C's Y), its aggregate half; the same with C absent; `included_link_recreated_in_aggregate_tarball`; `fleet_payload_read_refuses_non_regular_and_escaping_entries` (Review focus 1, under `process-docs/skills/archive-extraction-confinement.md`).
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** extend the fleet-defaults entry (fleet tarballs carry the unmanaged payloads they offer); update `export-paths-stage-different-trees.md` and `codebase-layout.md` (`aggregate/unmanaged/`). **Step 6:** commit.

### Task 28: fleet payloads in refine's export (`conv/28-fleet-payload-export`; Rust lane; M)

**Spec:** § 6.2 "Where a fleet's bytes come from" (third bullet, refine's half), "What reaches the snapshot and the API" (the `SelectVariant` refusal), § 12.2 fleet `unmanaged/`, § 13 last-but-one non-goal.

**Files:** `crates/refine/src/session.rs` (a fleet export calls `stage_fleet_unmanaged` in place of `extract_payload_dirs_from_tarball` and carries `aggregate/` unchanged); `crates/refine/src/aggregate/variant_ops.rs` (`SelectVariant` naming an entry that is not offered is 422).

**Steps:**
- [ ] **Step 1: failing tests:** the § 12.1 § 6.2 real-tarball case, its export half (after selecting and including Y the export's `unmanaged/<path>` holds Y's bytes; no file in either tarball holds X's; `SelectVariant` of X is 422); `untouched_fleet_parity_with_offered_payload` (§ 12.2's fleet case with an included offered payload); `export_refuses_missing_or_mismatched_store_entry`; `included_link_recreated_in_export`.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** none. **Step 6:** commit.

**Done when:** fleet parity holds over § 12.2's manifest with payloads.

### Check R-accounts (real host)

As the real-host table says. Task 29 starts after it.

### Task 29: notices and reports (`conv/29-fleet-notices`; Rust lane; M)

**Spec:** § 10 (ownership, accounts whose ids differ, host changes not carried, machine-state values never printed); decisions 19, 51.

**Files:** `crates/pipeline/src/render/{audit.rs,containerfile.rs,report.rs}`, `crates/pipeline/src/export_warning.rs`, `crates/cli/src/commands/aggregate.rs`, refine's export warnings (`x-export-warnings`).

**Interfaces (produces):** typed notice values with catalog entries, `account_ids_differ { name, pinned_id: Option<u32>, other_ids, directories }` and `host_changes_not_carried { counts_by_reason, first_paths }`; `ExportWarning.text` is rendered from them (Global constraints). `ExportWarning.text` stays a prose field until inspectah's translation work (`inspectah-i18n-sizing-and-spec`), as § 3.5 says; it is not a finding against this task.

**Steps:**
- [ ] **Step 1: failing tests:** `ownership_advisories_in_audit_report`; `account_listing_on_every_surface` (audit report, Containerfile comment beside the pinning line, one CLI warning line from the aggregate command and from the export, with the consequence text Check R-accounts confirmed; no unit and no shell snippet); `host_changes_not_carried_warning` (the count by reason with the first few paths, in `x-export-warnings` too; the audit report lists all with hosts); `member_content_never_printed` extended to these surfaces.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** Added entries (not breaking): the host-changes warning and the account listing (§ 11's "Four entries are not breaking"). Update `refine-export-warnings-header.md`. **Step 6:** commit.

### Task 29b: ownership and mode follow the selected variant (`conv/29b-variant-ownership`; Rust lane; M)

**Spec:** § 6.10 (the `ownership.paths` and "Which record ships" rows), § 12.5, decision 59.

**Files:** `crates/core/src/aggregate/merge.rs` (`merge_ownership_sections` settles each path once per variant, over that variant's holders, using the settling rule it applies today to the winning variant) and `crates/core/src/aggregate/ownership.rs` (`winner_hosts`, which today names only the winning variant's hosts, gives every variant's hosts); `crates/refine/src/projection/reference.rs` (`row_ownership` reads the selected variant's record); `crates/refine/src/aggregate/variant_ops.rs` (`apply_edit` gives an edited variant its source variant's ownership and mode); `crates/pipeline/src/render/ownership.rs` and the export path that writes the Containerfile and tarball, which read the selected variant's record.

**Interfaces (produces):** each `ownership.paths` record is keyed by its path and its variant, so a path with one variant has one record as today. Whether that needs a new field on the record, and so an entry in § 7 and the schema 36 notes, is decided in Step 1 from the code and recorded there; nothing in this task assumes it. The optional advisory for a selected variant whose ownership or mode differs from the default winner's is the implementer's call (decision 59); if it is built it has a catalog entry.

**Steps:**
- [ ] **Step 1: failing tests:** `ownership_settled_per_variant` (two variants of one path, held by different hosts with different owners and modes: each variant's record is settled over its own holders only, by the most prevalent pair and the AND of the clamped modes); `selected_nonwinning_variant_export_carries_its_owner_and_mode` (refine selects the variant that did not win; the exported Containerfile and tarball carry that variant's owner, group and mode, not the winner's); `edit_variant_inherits_source_ownership` (an `EditVariant` on the selected variant carries the source variant's owner, group and mode, including after selecting the non-winning one); `single_host_ownership_unchanged` (a single host's export and a one-variant fleet path are byte-identical to before); the existing `ownership_differs` and `narrower_mode_elsewhere` tests move to the selected variant's hosts.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** add the changelog line if the fleet export's owner or mode changes for a selected variant (not breaking); update `process-docs/skills/carried-file-ownership.md`. **Step 6:** commit.

### Task 30: aggregate DTOs (`conv/30-aggregate-dtos`; web lane; L)

**Spec:** § 9.2 from "An aggregate row" to the kernel-argument list, § 7's last paragraph, § 9.4, § 3.3 (aggregate `stats`).

**Files:** `crates/web/src/aggregate_handlers.rs` (`AggregateItem` sends `disposition`, `level` (`level(true)`), `advisories`, the prevalence contract; `include`, `locked`, `attention_reason` and `triage.prevalence` removed; `section_metadata` and `variant_payload` tagged enums; language-package metadata as `detected_version` and `pinned`; `informational_variant_count` renamed `variant_count_without_picker`; `stats`; the tuned profile's counts from the merged facts; new rows for the default target and the file-context rules; the read-only kernel-argument list, its advisories from `ArgumentTally::advisories`); `crates/web/ui/src/api/types.ts` (`triage` is `{ bucket, reason, zone? }`); `Deserialize` on the aggregate DTOs; re-record `e2e/fixtures/aggregate/`.

**Steps:**
- [ ] **Step 1: failing tests:** `each_aggregate_fixture_round_trips` (in the Task 10 test file); `aggregate_row_carries_disposition_and_prevalence` (the two § 9.2 examples as assertions); `fleet_tuned_default_target_fcontext_rows_carry_counts` (a tuned profile on 2 of 3 hosts reads 2/3); `aggregate_view_carries_stats_from_bucket`; `aggregate_unit_rows_carry_unit_advisories` (§ 12.1's § 3.4 row, the aggregate half, through `unit_row_advisories`); `aggregate_unmanaged_files_*` rewritten to read `section_items()` with a length assertion.
- [ ] **Step 2:** fail. **Step 3:** implement; record fixtures. **Step 4:** pass, `tsc`, `vitest`. **Step 5:** update `web-disposition-contract.md`. **Step 6:** commit.

**Done when:** closes `inspectah-vacuous-aggregate-section-tests`.

### Task 31: the aggregate row and fleet package list (`conv/31-aggregate-row`; web lane; M)

**Spec:** § 9.3 item 2 (aggregate consumers), § 9.3 "On an aggregate row" (n/N, included-on, edited-on), § 9.2 "`triage.reason`" (the `"universal"` test rewritten).

**Files:** `crates/web/ui/src/components/aggregate/{AggregateItemRow.tsx,ItemDetailPane.tsx}`, the fleet package conversion in `AggregateApp.tsx`; `is_decision_section` and `decidesHere` removed.

**Steps:**
- [ ] **Step 1: failing tests** (Vitest on Task 30's fixtures): the row renders `DispositionControl` by disposition alone in a section the old flag called non-decision; "on 20/20, included on 15, 3 by an edit"; `ItemDetailPane` on the buckets the server sends.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** none. **Step 6:** commit.

### Task 32: fleet counts (`conv/32-fleet-counts`; web lane; S)

**Spec:** § 9.3 item 1 (fleet surfaces), the export-dialog count bug.

**Files:** `AggregateApp.tsx` (`const excluded = items.length - included` removed; toolbar and Export dialog read `stats` keyed by registry ids), `StatsBar.tsx`, the in-list rollups on `bucketOf`.

**Steps:**
- [ ] **Step 1: failing tests:** Vitest: the toolbar, the Export dialog and the in-list rollups equal `stats` on the aggregate fixture; no remainder; the Export dialog's config excluded count is the fixture's.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** Fixed entry: the fleet Export dialog's excluded-config count. **Step 6:** commit.

**Done when:** closes `inspectah-aggregate-export-dialog-config-excluded-count-is-zero`; acceptance case "The remainder pattern". The orchestrator lands landing 2 after this task.

---

## Landing 3: the remaining shared pieces

### Task 33: the variant view (`conv/33-variant-view`; web lane; M)

**Spec:** § 9.2 "Each kind that has variants or payloads" (every row except the value rows' selection), § 9.3 "Per-variant counts".

**Files:** `crates/web/ui/src/components/aggregate/VariantView.tsx` and the diff drawer: counts and hosts on options, an unmanaged row's `unshipped` with hosts, the repo-file picker and its diff, the read-only unit-state and kernel-argument lists, the tuned, default-target and file-context rows with their counts, hosts and advisories (read-only here; Task 36 adds their controls).

**Steps:**
- [ ] **Step 1: failing tests** (Vitest on recorded fixtures): one case per row of § 9.2's kind table that this task renders. **Step 2:** fail. **Step 3:** implement. **Step 4:** pass; Playwright `aggregate.spec.ts`. **Step 5:** Changed entry if the repo-file picker is new to users (it is). **Step 6:** commit.

### Task 34: the sidebar and the banner (`conv/34-fleet-sidebar`; web lane; M)

**Spec:** § 9.3 item 3, § 9.3 item 1 (the banner's own fix).

**Files:** `crates/web/src/aggregate_handlers.rs` (section ids become the registry's `SectionGroup::member_sections` ids; compose rows in `containers`); `AggregateApp.tsx` (sidebar from the groups endpoint; a registry section the aggregate does not send is hidden; shortcuts, search and banner links on registry ids); `AggregateBanner.tsx` (the headline counts the active section's variant items and is hidden when there are none).

**Steps:**
- [ ] **Step 1: failing tests:** Rust `every_aggregate_section_id_is_a_registry_id`; Vitest: hidden empty sections; the banner on a section with no variant items. **Step 2:** fail. **Step 3:** implement; re-record the aggregate fixtures the id change touches. **Step 4:** pass; Playwright `aggregate.spec.ts`, `keyboard.spec.ts`. **Step 5:** Fixed entry for the banner. **Step 6:** commit.

**Done when:** closes `inspectah-aggregate-banner-says-all-reviewed-on-a-section-with-none`.

### Task 35: machine-state rows and accounts in the fleet view (`conv/35-fleet-machine-state-view`; web lane; M)

**Spec:** § 9.2 "Machine-state rows" and "Accounts", § 9.1 the confirmation text, § 9.3 the read-only disclosure and "System accounts with differing ids"; decision 53.

**Files:** `crates/web/src/web_types.rs` (`MachineStateRowDto` gains the fleet-only fields: `names_machine`, `override: locked`, `values` on a `Locked { machine_identity }` row only, `unread_hosts`, `hosts`, `absent_hosts`, `prevalence`; `item_id` exactly when `override` is `plain` or `warn`; `disposition` and `advisories` are Task 10's); `adapter::machine_state_rows`; the aggregate `users_groups` section; `MachineStateGroup.tsx` (read-only values table behind a disclosure; the confirmation names `hosts` minus `unread_hosts` as sharing the value, the unread hosts apart, the `absent_hosts` as never holding the file); `ExportDialog.tsx` reads `names_machine`; the Users and Groups listing.

**Steps:**
- [ ] **Step 1: failing tests:** fixture round trips, one of them a three-host identity row with a captured value, a failed read and a host without the file; Vitest: the confirmation's three host lists on that fixture; the disclosure; the accounts list shown only when one exists. **Step 2:** fail. **Step 3:** implement; record fixtures. **Step 4:** pass; Playwright `machine-state.spec.ts`, `users.spec.ts`. **Step 5:** extend the fleet machine-state changelog text. **Step 6:** commit.

### Task 36: value choices and the file-context switch (`conv/36-value-choices`; Rust and web lanes; L)

**Spec:** § 6.8 (value choice, file-context override), § 9.2 "A value option", "`SelectVariant` on a value row", "No diff, no edit and no discard", the `TunedSelection` and `FcontextRule` rows of the kind table, § 9.3 the two value rows and the file-context row, § 12.1's § 6.8 row; decisions 40, 41, 43, 53.

**Files:** `crates/refine/src/types.rs` (`ItemId::TunedSelection` with no profile; `ItemId::FcontextRule { key }` for `Label`, `Unlabel`, `Equivalence`); `crates/refine/src/aggregate/variant_ops.rs` (`validate_select` accepts the two value rows on a snapshot that lists values; unknown hash 422; single host 400); `crates/refine/src/session.rs` (`VariantProjectionState` gains the two selections; materialization writes the complete selected value into `kernel_boot.tuned_active` or `default_target.target`; `SetInclude` on `FcontextRule` at `warn`; `Unparsed` lines have no id and a `SetInclude` naming one is 400); `crates/web/src/aggregate_handlers.rs` (value options: `hash` from `value_hash`, `value` display text); `VariantView.tsx` (radio groups named "Default target value" and "Tuned profile"; the switch-off line; no "Diff vs selected"); the file-context row's switch and confirmation.

**Steps:**
- [ ] **Step 1: failing tests:** every case of § 12.1's § 6.8 row not already covered (selection ships the other value once included; the alternate target with a differing fragment reaches the planner and an excluded unit file is still declined; a selection while excluded stays excluded and keeps the reason, `edited: true`; unknown value 422, single host 400; `EditVariant` and `DiscardVariant` 400; "Exclude all" leaves the selection; stock tuned stays `stock_tuned_profile`; file-context include 422 without the acknowledgement and includes the most prevalent value with it, a cascade or group switch leaves it); precedence row 8's op assertions; `value_option_hash_is_sha256_of_stored_value_json`; Vitest and Playwright for the two radio groups' names, the switch-off line and their operability.
- [ ] **Step 2:** fail. **Step 3:** implement. **Step 4:** pass. **Step 5:** extend the fleet-defaults entry with the value choice and the file-context confirmation. **Step 6:** commit.

### Task 37: fleet tests and docs (`conv/37-fleet-docs`; web lane for tests, then a docs commit; M)

**Spec:** § 9.4 (remaining aggregate fixtures), § 11 (all entries), § 12.3, § 12.4's axe item for the fleet flows, § 11's last paragraph (docs, fleet tarball as private fleet inventory).

- [ ] Re-record the remaining aggregate fixtures; Playwright for the fleet flows; the axe pass on the shared control and the read-only per-host disclosure.
- [ ] Hold `[Unreleased]` to § 11's full list as net changes under the ceiling.
- [ ] Update `docs/explanation/aggregate-consensus.md`, `docs/how-to/aggregation.md`, `docs/reference/output-artifacts.md`, `docs/reference/snapshot-schema.md`, `docs/reference/known-limitations.md`; the fleet docs say a fleet tarball holds every host's hostname, initiator name, minion id and NVMe ids and is private fleet inventory.
- [ ] Commit the code part in the worktree; commit the docs part with `git commit --only <paths>`.

**Done when:** each § 12.3 acceptance case points at a passing test.

---

## Gate B: the release check (real host; before the tag)

One VM session before the tag, not a per-commit gate (Mark Russell, 2026-11-28), on the rhel9 and rhel10 test VMs, under `process-docs/skills/real-host-validation-runs.md` with the matching VM skill. Drift comes from driftify, with recorded commands for any § 12.4 case driftify does not make, and the report says which, so that the hosts hold the § 12.4 cases (the differing sysctl file, a package explicit on one host and a dependency on the other, a matching and a differing carriable machine-state file).

1. Two scans (one per host), aggregate, refine driven by Playwright, export, `podman build` of the fleet Containerfile as root on that release's `rhel-bootc` base, `bootc container lint`, and an ownership check (`stat`) of carried files inside the built image. Repeat on each release.
2. It must show every item of § 12.4's list, both parity statements of § 12.2 on the real scans among them.
3. It times each scan, the aggregate, refine startup, one refine operation and the export download, with this release and with beta.8 on the same VMs, and adds both to `process-docs/real-host-timings.md`. A large difference is raised before the tag; no limit is set.
4. It records the nsswitch check where a directory-joined host exists, or lists it as owed in the report (decision 55).
5. It checks, on the ostree and image-mode host of each release, that an `/etc` file whose only change is its owner, group or mode, with the same content, counts as modified (decision 59, § 12.5), so the metadata Task 29b carries is not silently lost. If it does not count, the report says so and the case goes to the spec owner before the tag.

The report lists each § 12.4 item with its evidence. A failure stops the tag and goes to the spec owner.

## Backlog items

Named by slug; updated outside this repository. The spec's Metadata lists what this work closes; each closes in the task named above. Two more are affected:

- `inspectah-repo-cascade-flattens-advisory-dispositions`: fixed by Task 1b (`cascade_repo_packages` uses `with_edit`).
- `inspectah-aggregate-contract-convergence`: closed when this plan lands.
