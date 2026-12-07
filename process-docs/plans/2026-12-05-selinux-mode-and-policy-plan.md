# SELinux Mode and Policy Implementation Plan

> ## Executed (2026-12-06)
>
> **Checkbox state below is not evidence.** Classified from the tree:
> - Merged to `main`: Landing C `23679ae3` (SELinux facts); Landing D
>   `a3f51001` (mode, policy `RUN`, carried modules, reports); the real-host
>   fixes `d30f94b3`; docs, CHANGELOG and skills `c3bf00f5`.
> - The spec is in `process-docs/specs/implemented/`.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Every code task is test-first: write the failing test the task names, run it and see it fail for the stated reason, then implement.

**Goal:** the scan records the mode each host boots with, its hand-built policy modules and permissive domains, its port labels from the store file, and the base image's SELinux store; the Containerfile writes the mode as one teaching `sed` (never disabled) and the local policy as plain lines in one `RUN`, minus what the base holds, with `selinux/apply-file-contexts.sh` gone.

**Architecture:** host facts change three `SelinuxSection` fields and add one; base facts are one more `BaselineData` field, `selinux: BaseSelinux`, read in the baseline container the Containerfile plan extended. The render decides an `ImageMode` once and builds one policy `RUN` in `crates/pipeline/src/render/selinux.rs`, which the Containerfile's Security & Access Control section and both export paths read. A shared config parser and a shared module-in-effect choice serve host and base alike.

**Tech Stack:** Rust (serde, insta, proptest), the mock executor, a pure-Rust bzip2 decoder.

**Spec:** `process-docs/specs/implemented/2026-12-05-selinux-mode-and-policy.md`, approved by Mark Russell 2026-12-05 at `aea64c3e`. Section (§) and decision (1 to 27) numbers are the spec's. It builds on `process-docs/specs/implemented/2026-12-05-containerfile-simplification.md` ("the Containerfile spec"), and takes over from it where its § 2 table says. The symbol name is the identifier; line numbers were read at `aea64c3e`.

## Order between the two plans

The Containerfile plan (`process-docs/plans/2026-12-05-containerfile-simplification-plan.md`) lands first. This plan's code tasks (2 to 10) start after that plan's Landing B is on `main`: they use its `BaselineData` fields (`release`, `paths`), its extraction steps in `extract_baseline`, its `selinux_needs_semanage` and `base_lacks_package` (its Task 12), and its gate B golden fixture and test (its Task 14). Task 1 here has no code and may run before. This plan's real-host task (11) builds a gate B export that carries both plans' changes.

| Landing | Tasks | Branch | Lands |
|---|---|---|---|
| C, SELinux facts | 2 to 6 | `feat/selinux-facts` | after Task 6 |
| D, policy `RUN` | 7 to 10 | `feat/selinux-policy-run` | after Task 10 |
| Real host | 11 | none (runs `main` after Landing D) | report only, plus fixes it finds |
| Docs | 12, 13 | shared checkout, docs-only commits | after Task 11 |

## Global Constraints

- **Schema.** The Containerfile plan bumps `SCHEMA_VERSION` to 37 and owns the one `**Breaking:**` entry. This plan changes schema 37 with no further bump: `selinux.mode` becomes `SelinuxModes`, `selinux.custom_modules` becomes `Vec<LocalModule>`, `selinux.module_conflicts` and `baseline.selinux` are added, `baseline.selinux` required whenever `baseline` is present (§ 6.4). It extends that `**Breaking:**` entry; it adds none of its own.
- **No compatibility code** (Mark Russell, 2026-11-20). No `#[serde(default)]` on a new required field, no upgrade of a string `mode`.
- **Settled in the Containerfile plan, not redone here:** `policycoreutils-python-utils` on the main install line only when the base lacks it, through `selinux_needs_semanage` (decision 8). This plan widens that predicate's body only.
- **Owned here, taken over from the Containerfile spec** (its proposal L, § 7.7 second bullet, § 7.8 SELinux row, § 14.4): one `setsebool -P` for all booleans, the one policy `RUN`, the removal (not rewrite) of `selinux/apply-file-contexts.sh` and its generator, and the `/srv` equivalence decided from `baseline.paths`. `VAR_SYMLINKED_TOPLEVELS` goes; `BASE_VAR_SYMLINKS` and `BASE_IMAGE_DIRECTORIES` stay, because `render/unit_plan.rs` reads them for mount units.
- **Never `SELINUX=disabled` or `selinux=0`** in any output file (decision 15). `ImageMode` has no disabled variant.
- **Kernel arguments file** leaves out `selinux=`, `enforcing=` and `autorelabel` (decision 16).
- **Command safety** (decision 11): every host-derived token in an instruction is checked, never escaped (`process-docs/skills/containerfile-value-quoting.md`); a refused value is one `# FIXME` line with the value as a Rust string literal. Comment lines pass through `join_lines`.
- **No diagnostic names the store's path** (`process-docs/skills/selinux-policy-store.md`).
- **Real host:** RHEL 9 and 10 ship dnf 4. No dnf5 command or option.
- **Rendered text** follows the voice rules: no em dashes, not "shape", not "immutable". The builder may tighten § 7.3's wording within them.
- **Worktree discipline** (code tasks): work only in the worktree the orchestrator names. Before each Cargo command or `git commit`, unset `CARGO_TARGET_DIR` in the same shell. Iterate with `cargo test -p <crate> --lib <filter>` or `cargo test -p <crate> --test integration <filter>`; a new integration test file is declared in that crate's `tests/main.rs`. Do not run fmt, clippy or the workspace suite separately: the pre-commit hook runs all three and refuses while a non-docs file is unstaged or untracked. Commit with `git add <paths>` and `git commit -F <file>`; report the hook's per-gate lines. Never `--no-verify`.
- **Docs tasks** (12, 13) run in the shared checkout, touch only paths in `.githooks/docs-only-paths`, `git add` any new file, then `git commit --only <paths> -F <file>`.
- **Commits:** `type(scope): description`, imperative, body says why, one trailer `Assisted-by: <tool> (<model>)`, never `Co-Authored-By:`. No person or reviewer names in commits, comments or docs.

## Review Focus

1. **A carried module that silently replaces or stays under a base module.** A host module whose name is in the base's inventory (local copy with other CIL, or turned off) must render a comment, no staged file and no `semodule` line. Task 9, `inventory_collision_not_carried` (both cases).
2. **A redacted module loaded as policy.** A CIL holding a numbered token or the URL mask `[REDACTED]`, including an imported snapshot with `redacted: false`, is never staged or loaded. Task 9, `redacted_module_not_loaded`.
3. **A host config with comments or odd case.** `SELINUX=permissive # for now`, `SELINUX=Permissive`, `SELINUX= permissive` all read permissive, the same way for host and base. Task 2, `config_parser_matches_libselinux`.
4. **A fleet merged twice.** `merge(merge(A, B), C)` equals the direct merge for modules and keeps every host's mode. Tasks 2 and 5, `fleet_mode_survives_remerge` and `module_merge_associative`.
5. **A host-derived token that reaches an instruction unchecked.** A module name, boolean, port, label spec or equivalence operand holding `; touch /pwned`, `$(id)`, a quote or a newline renders one FIXME and appears in no instruction line. A permissive type that fails the CIL name check never reaches `semanage permissive`: its module loads with `semodule -i`, its CIL unchanged. Tasks 3, 8 and 9, `hostile_module_name_refused_at_load`, `hostile_values_never_reach_instructions`, `unsafe_permissive_type_loads_as_module`.

---

## File structure

| File | Responsibility |
|---|---|
| `crates/core/src/types/selinux.rs` | `SelinuxMode`, `HostSelinuxMode`, `SelinuxModes`, `ModuleName`, `LocalModule`, `PermissiveEffects`, `SelinuxModuleConflict`, `ModuleVariant`, `CilDigest`, `is_cil_name`, `module_is_redacted`; `SelinuxSection` field changes (Tasks 2, 3, 4, 5) |
| `crates/core/src/selinux_config.rs` (new) | `parse_selinux_config`, the one libselinux-style parser host and base share (Task 2) |
| `crates/core/src/cmdline.rs` (new) | `KernelArg`, `kernel_args`, moved from `pipeline/src/render/safety.rs`, which re-exports them (Task 2) |
| `crates/core/src/baseline.rs` | `BaselineData.selinux: BaseSelinux`, `BaseModule`, `PortLabelKey` (Task 6) |
| `crates/core/src/aggregate/merge.rs` | `SelinuxModes::Fleet` in place of `most_prevalent_scalar` on `mode`; module merge by name and digest (Tasks 2, 5) |
| `crates/collect/src/inspectors/selinux.rs` | Mode facts; widened store walk and module-in-effect choice; CIL read and decompression; `ports.local` parser; `parse_semanage_ports`, `PORT_RE` and the `chroot semanage` call go (Tasks 2, 3) |
| `crates/collect/src/baseline.rs` | `BaseSelinux` extraction in the baseline container (Task 6) |
| `crates/collect/Cargo.toml` | `bzip2` with a pure-Rust backend (Task 3) |
| `crates/pipeline/src/redaction/engine.rs`, `crates/pipeline/src/render/mod.rs` (classifier) | CIL scrubbed by the file-content pass (Task 4) |
| `crates/pipeline/src/render/selinux.rs` | `ImageMode`, the policy `RUN` builder, subtraction, hazards, module staging; `FCONTEXT_SCRIPT`, its header, `write_fcontext_script` and the generator, `count_paragraph`, `replay_paragraph`, `symlink_paragraph`, `VAR_SYMLINKED_TOPLEVELS` go (Tasks 7, 8, 9) |
| `crates/pipeline/src/render/containerfile.rs` | `selinux_section_lines` reads the builder (Tasks 7, 8, 9) |
| `crates/pipeline/src/render/{safety.rs,configtree.rs}` | `KARGS_SELINUX_NAMES` filtered in `operator_kargs` (Task 7) |
| `crates/pipeline/src/render/{audit.rs,report.rs,readme.rs}`, `crates/refine/src/projection/reference.rs` | Mode and module rows; README branch goes (Tasks 2, 10) |
| `crates/pipeline/src/render/mod.rs`, `crates/refine/src/session.rs` | Stage `selinux/modules/<name>.cil`; stop staging the script (Tasks 8, 9) |
| `testdata/fixtures/selinux/base-9.8/`, `base-9.9/`, `base-10.3/`, `host-modules/` (new) | Recorded store files (Task 1) |

---

### Task 1: Record base and host store files

**Spec:** § 3 "What the bases already hold", "Module files"; § 6.2; § 9.1 Module in effect and Permissive recognition rows (fixtures).

Real-host task, no Rust. Follow `process-docs/skills/real-host-validation-runs.md`: revert the rhel9 test VM to its clean snapshot first; record every command and its output.

**Files:**
- Create: under each of `testdata/fixtures/selinux/base-9.8/`, `base-9.9/`, `base-10.3/` (from `rhel9/rhel-bootc:9.8`, `rhel9/rhel-bootc:latest`, `rhel10/rhel-bootc:latest`, each with `podman run --rm --network none`): `config` (`/etc/selinux/config`), `semanage.conf`, `booleans.local`, `file_contexts.subs_dist`, `modules.txt` (`find /etc/selinux/targeted/active/modules -mindepth 2 -maxdepth 2 | sort`), `kargs.txt` (`ls -1 /usr/lib/bootc/kargs.d/`, empty when none); on 10.3, `extra_varrun.cil.bz2` (the priority 400 copy's bytes, read with `base64 -w0` and decoded on the Mac)
- Create: `testdata/fixtures/selinux/host-modules/`: from the rhel9 VM after `driftify --profile standard` (package mode), `myapp.cil.bz2` from `/var/lib/selinux/targeted/active/modules/400/myapp/cil`, and `permissive_rhcd_t.cil.bz2` when present; a hand-written `myapp-plain.cil` holding the decompressed text

**Interfaces:**
- Produces: the files Tasks 3 and 6's mock-executor tests read. The extraction in Task 6 reads bytes with `base64 -w0 <path>` in the container: no tool beyond coreutils.

- [ ] **Step 1:** Record the files. Check them against § 3: two booleans (`virt_use_nfs=1`, `virt_sandbox_use_all_caps=1`) on all three, no `/var/srv` line in `subs_dist`, nothing in `modules/disabled/`, no kargs.d file, `SELINUX=enforcing`. Report any difference before Task 2 starts.
- [ ] **Step 2: Commit** (gated commit, in the Landing C worktree) `test(selinux): record RHEL bootc base stores and a package-mode module`.

## Landing C: SELinux facts

### Task 2: Boot mode facts and the shared config parser

**Spec:** § 6.1 whole; decisions 12, 13, 17 (merge half), 23 (fact half), 25; § 3 "Config parsing", "Today's mode field"; § 9.1 Config parsing row, Fleet row (mode), Schema row (`SelinuxModes`), README row.

**Files:**
- Create: `crates/core/src/selinux_config.rs`, `crates/core/src/cmdline.rs`
- Modify: `crates/core/src/types/selinux.rs`, `crates/core/src/lib.rs`, `crates/pipeline/src/render/safety.rs` (re-export `kernel_args`, `KernelArg`)
- Modify: `crates/collect/src/inspectors/selinux.rs` (`collect_selinux_mode` fills `HostSelinuxMode`; `read_policy_type` uses the shared parser)
- Modify: `crates/core/src/aggregate/merge.rs` (`merge_selinux_sections` builds `SelinuxModes::Fleet` from each input's hosts)
- Modify: readers of `sel.mode`: `crates/pipeline/src/render/{audit.rs,report.rs,readme.rs}` (README's `--enforce-container-sigpolicy` branch goes), `crates/refine/src/projection/reference.rs`
- Test: `crates/core/src/selinux_config.rs` unit tests, `crates/collect/tests/selinux_test.rs`, `crates/core/tests/aggregate_merge_test.rs`, `crates/pipeline/tests/report_labels_test.rs`

**Interfaces:**
- Produces:

```rust
pub struct SelinuxConfig { pub mode: Option<SelinuxMode>, pub policy_type: Option<String> }
pub fn parse_selinux_config(text: &str) -> (SelinuxConfig, Vec<ConfigWarning>);
pub enum ConfigWarning { NoModeLine, PolicyTypeNotCilName } // names the key, never the value
pub fn is_cil_name(name: &str) -> bool; // is_boolean_name's rule, one function both call
pub enum SelinuxMode { Enforcing, Permissive, Disabled }
pub struct HostSelinuxMode { /* the five fields of § 6.1, with its types */ }
impl HostSelinuxMode { pub fn booted(&self) -> Option<SelinuxMode>; }
pub enum SelinuxModes { Host(HostSelinuxMode), Fleet { hosts: BTreeMap<String, HostSelinuxMode> } }
impl SelinuxModes { pub fn hosts(&self) -> Vec<(Option<&str>, &HostSelinuxMode)>; }
```

  `SelinuxSection.mode: SelinuxModes`, no `#[serde(default)]`.

- [ ] **Step 1: Failing tests.** `booted_table`, one row per line of § 6.1's table (`selinux=0` with config enforcing gives `Disabled`; config `Disabled` gives `Disabled`; config enforcing with `enforcing=0` gives `Permissive`; config permissive with `enforcing=1` gives `Enforcing`; config `Some(m)`, no `enforcing=` gives `m`; no config gives `running`). `config_parser_matches_libselinux`: `SELINUX=permissive # for now`, `SELINUX=Permissive`, `SELINUX= permissive`, and `SELINUX=bogus` before `SELINUX=permissive` each give `Permissive`, and with `getenforce` `Enforcing` the host still boots permissive; ` SELINUX=permissive` (leading blank) and no line give `None` and `ConfigWarning::NoModeLine`; a `SELINUXTYPE=` value failing `is_cil_name` gives `None` and a warning whose text holds `SELINUXTYPE` and not the value. `last_kernel_arg_wins`: `/proc/cmdline` `enforcing=0 enforcing=1` gives `Some(true)`. `fleet_mode_survives_remerge`: three hosts merged as `merge(merge(a, b), c)` keep all three in `Fleet.hosts`. `readme_has_no_sigpolicy_flag` over every fixture.
- [ ] **Step 2: Run** `cargo test -p inspectah-core --lib selinux_config` and `cargo test -p inspectah-collect --test integration selinux`. Expected: compile errors.
- [ ] **Step 3: Implement.** Move `kernel_args` and `KernelArg` to core unchanged and re-export them from `render/safety.rs`. The collector reads `/etc/selinux/config` and `/proc/cmdline` through the executor, then `getenforce` or `/sys/fs/selinux/enforce` as today.
- [ ] **Step 4: Run** the same filters, and `cargo test -p inspectah-pipeline --test integration report`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(selinux)!: record the mode a host boots with, not getenforce's word`.

### Task 3: Host modules, permissive domains and `ports.local`

**Spec:** § 6.3 types, Collection paragraph; decisions 7, 18, 20; § 3 "Which copy of a module is in effect", "A permissive domain is a module", "Module files"; § 8 bzip2 sentence; § 9.1 Module in effect, Permissive recognition, Ports, Hostile values (module name at load).

**Files:**
- Modify: `crates/core/src/types/selinux.rs` (`ModuleName`, `LocalModule`, `PermissiveEffects`, `CilDigest`; `custom_modules: Vec<LocalModule>`)
- Modify: `crates/collect/src/inspectors/selinux.rs` (`collect_custom_modules` walks every priority directory and keeps the copy in effect; CIL through `PolicyStore::join`, read with `read_file_bytes`, decompressed when it starts with `BZh`; `collect_port_labels` reads `ports.local`; remove `PORT_RE`, `parse_semanage_ports` and the `chroot semanage port -l -C` call)
- Modify: `crates/core/src/traits/executor.rs` (`Executor::read_file_bytes`), `crates/core/src/machine_state.rs` (`ScreenedExecutor::read_file_bytes`), `crates/collect/src/executor/{real.rs,mock.rs}`, and the test executors `ScanTestExecutor` (`crates/cli/src/commands/scan.rs`) and `RootedHost` (`crates/collect/tests/screen_test.rs`)
- Modify: `crates/collect/Cargo.toml` (`bzip2` on its pure-Rust `libbz2-rs-sys` backend; `cargo tree -p inspectah-collect -i bzip2-sys` shows nothing)
- Modify: readers of `custom_modules` names: `crates/pipeline/src/render/{audit.rs,report.rs,containerfile.rs}`, `crates/refine/src/projection/reference.rs`, `crates/core/src/aggregate/merge.rs` (`dedup_strings` on modules replaced by a by-name dedup until Task 5)
- Test: `crates/collect/tests/selinux_test.rs`, `crates/collect/tests/screen_test.rs`, `crates/core/tests/snapshot_test.rs`

**Interfaces:**
- Produces:

```rust
#[serde(try_from = "String", into = "String")] pub struct ModuleName(String); // is_module_name
pub struct CilDigest(String); // lower-case SHA-256 hex of the CIL text
pub struct LocalModule { pub name: ModuleName, pub cil: String, pub redacted: bool, pub aggregate: Option<AggregatePrevalence> }
impl LocalModule {
    pub fn permissive_type(&self) -> Option<&str>;      // name permissive_T, CIL trimmed == "(typepermissive T)", is_cil_name(T)
    pub fn permissive_effects(&self) -> PermissiveEffects<'_>;
    pub fn digest(&self) -> CilDigest;
}
pub struct PermissiveEffects<'a> { pub types: Vec<&'a str>, pub unresolved: bool }
pub const MAX_MODULE_CIL_BYTES: usize; // the read cap, named; 1 MiB decompressed
```

- Produces, the binary-safe host read: `Executor::read_file` returns `String` (`read_to_string` in the real executor), so it cannot carry a compressed `cil` file. The raw readers of `HostRead` (`read_head`, `open_regular`, `open_read`) are not reachable from an inspector: `InspectionContext.executor` is the `ScreenedExecutor` gate, which deliberately does not implement `HostRead`. So the byte read is one more `Executor` method, gated like `read_file`:

```rust
/// The file's bytes, refused past `max` bytes. Through the gate, screened as `read_file` is.
fn read_file_bytes(&self, path: &Path, max: usize) -> io::Result<Vec<u8>>;
```

  `RealExecutor` reads through `HostRead::open_regular` and `take(max + 1)`, so a FIFO or device is never opened for I/O and an oversized file is an error, never a truncated read. `ScreenedExecutor` screens the path, opens it once with `open_regular`, screens the open file by inode as `file_magic` does, then applies `read_file`'s keytab, DER and `credential_content` checks to the bytes. `MockExecutor` answers from the bytes `with_file_bytes` already stores, logged as a full read, and honours `with_file_error`. The two test executors follow their own `read_file`: `ScanTestExecutor` answers `NotFound`, `RootedHost` reads its on-disk copy. The compressed read's `max` is `MAX_MODULE_CIL_BYTES`; the decompressed text is read through `take` with the same cap.

- Produces, in the collector, for Task 6 to reuse: `pub(crate) fn modules_in_effect(entries: &[(u16, String)], disabled: &BTreeSet<String>) -> ModulesInEffect` with `pub(crate) struct ModulesInEffect { pub in_effect: BTreeMap<String, u16>, pub shadowed: Vec<(String, u16, u16)> }`.

- [ ] **Step 1: Failing tests.** `module_in_effect_store`: a store fixture with a local copy at 150 under a packaged copy at 200, one at 300 under one at 400, a name in `disabled/`, and a local copy at 500 over a packaged one: only the copies at 400 and 500 are recorded, each shadowed one is a warning naming the module and both priorities and no path, the disabled one is in `disabled_modules`. `cil_read_compressed_and_plain`: `myapp.cil.bz2` (mocked with `with_file_bytes`) and `myapp-plain.cil` give equal `cil`. `read_file_bytes_gated`, in `crates/collect/tests/screen_test.rs` beside the `file_magic` gate tests: through the gate, a withheld path and a carriable member's alias are refused as `read_file` refuses them, a private key's bytes are refused, a file over `max` is an error, and a non-UTF-8 file comes back byte for byte. `oversized_module_warned`: over `MAX_MODULE_CIL_BYTES`, not recorded, one warning. Table `permissive_recognition`: `permissive_x` with `(typepermissive x)`, with a trailing newline, with surrounding spaces: `permissive_type() == Some("x")`; `myperm` with the same text and `permissive_x` with a second statement: `None`, and `permissive_effects().types == ["x"]`; a `typepermissive` inside a `block`: `types` empty, `unresolved`. `ports_local_parsed_without_semanage`: `portcon tcp 8081 system_u:object_r:http_port_t:s0`, a udp port and `portcon tcp 9000-9010 ...` give three labels on a mocked host with no `semanage`; an unreadable file is one warning naming no path; an absent one gives none. `hostile_module_name_refused_at_load`: a snapshot whose module name holds `;`, a space, `/` or a newline does not load.
- [ ] **Step 2: Run** `cargo test -p inspectah-collect --test integration selinux`, `cargo test -p inspectah-collect --test integration read_file_bytes` and `cargo test -p inspectah-core --test integration hostile_module`. Expected: FAIL.
- [ ] **Step 3: Implement.** Keep the existing store walk, warnings and `POLICY_GENERATED_MODULES` filter for the host.
- [ ] **Step 4: Run** the same. Expected: PASS.
- [ ] **Step 5: Commit** `feat(selinux)!: carry module text and read port labels from the store`.

### Task 4: Redaction of module text

**Spec:** § 6.3 Redaction paragraph; decision 26; § 9.1 Redaction row.

**Files:**
- Modify: `crates/pipeline/src/redaction/engine.rs` (`scan_and_redact_scrubbed_field` over each module's `cil`, keyed `selinux/modules/<name>.cil`; set `redacted` when the text changed), `crates/pipeline/src/render/mod.rs` (classifier: `mode` exempt, `custom_modules[].name` exempt, `cil` scrubbed, `redacted` exempt, `module_conflicts` exempt, `baseline.selinux` exempt)
- Modify: `crates/core/src/types/selinux.rs` (`module_is_redacted`)
- Test: `crates/pipeline/tests/redaction_new_surfaces_test.rs`

**Interfaces:**
- Produces: `pub fn module_is_redacted(module: &LocalModule) -> bool`: `redacted`, or the CIL holds a numbered redaction token or `[REDACTED]`. Staging (Task 9) and the render both call it.

- [ ] **Step 1: Failing tests.** `module_cil_scrubbed`: a sentinel credential in a module's CIL is absent from the redacted snapshot, from every file of both exports and from refine's view, and `redacted` is true. `module_is_redacted_forms`: numbered token, URL mask only, and an imported CIL holding either form with `redacted: false` all give true; clean text gives false. The classifier's exhaustive match compiles with the new fields.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration module_cil`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same and `redaction`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(redaction): scrub SELinux module text like file content`.

### Task 5: Fleet module merge

**Spec:** § 6.3 Fleet paragraph; decision 27; § 9.1 Fleet row (modules).

**Files:**
- Modify: `crates/core/src/types/selinux.rs` (`SelinuxModuleConflict`, `ModuleVariant`; `SelinuxSection.module_conflicts`), `crates/core/src/aggregate/merge.rs`
- Test: `crates/core/tests/aggregate_merge_test.rs`

**Interfaces:**
- Produces: `fn merge_selinux_modules(inputs: &[(Option<&str>, &SelinuxSection)]) -> (Vec<LocalModule>, Vec<SelinuxModuleConflict>)`: one map of name to digest to hosts from every input's `custom_modules` and `module_conflicts` variants; one digest is a module with its hosts, more is a conflict with every variant; `redacted` holds when it held on any input.

- [ ] **Step 1: Failing tests.** `module_merge_associative`: A and B hold `myapp` with different CIL, C holds A's variant, then a third variant, then (second case) A and B agree and C differs: `merge(merge(A, B), C)` equals the direct merge each time. `same_module_carried_once`: two hosts, same CIL: one module, both hosts. `conflict_keeps_variants`: two digests, each with its sorted hosts. `selinux_37_round_trip`: `SelinuxModes` in both variants, `LocalModule` and `ModuleVariant` serialize and load back equal.
- [ ] **Step 2: Run** `cargo test -p inspectah-core --test integration module_merge`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same. Expected: PASS.
- [ ] **Step 5: Commit** `feat(aggregate): merge SELinux modules by name and content`.

### Task 6: The base's SELinux store

**Spec:** § 6.2 whole; § 3 "Store location"; decision 19's inventory rule; § 9.1 Base facts row, Module in effect row (base half), Schema row (refused without `selinux`).

**Files:**
- Modify: `crates/core/src/baseline.rs` (`BaselineData.selinux`, `BaseSelinux`, `BaseModule`, `PortLabelKey`)
- Modify: `crates/collect/src/baseline.rs` (reads after the Containerfile plan's steps, before `rm`: `semanage.conf`, `config`, kargs.d files, `booleans.local`, `file_contexts.local`, `file_contexts.subs`, `file_contexts.subs_dist`, `ports.local`, the modules listing and `modules/disabled/`, each local module's `cil` through `base64 -w0`)
- Modify: every fixture and builder with a `baseline` (as the Containerfile plan's Task 2 did)
- Test: `crates/collect/tests/baseline_test.rs`, `crates/core/tests/snapshot_test.rs`

**Interfaces:**
- Produces: the § 6.2 types verbatim, with `BaseModule::Local(CilDigest)` and `BaseModule::Disabled`. Consumes `parse_selinux_config`, `modules_in_effect` (without the generated filter), `parse_file_contexts_local_line`, `parse_file_contexts_subs_line`, and Task 3's `ports.local` parser.

- [ ] **Step 1: Failing tests.** `base_store_rhel10`: from `base-10.3`, `booleans` holds the two virt booleans, `policy_equivalences` holds no `/var/srv` key, `modules` holds `extra_varrun` as `Local(<digest of the recorded CIL>)`, `configured == Some(Enforcing)`, `kernel_args` empty. `base_store_rhel9`: `modules` empty. `base_inventory_rules` over a store fixture: generated `extra_varrun` at 400 is `Local`; a name in `disabled/` is `Disabled`; an enabled name only at 200 is absent. `base_config_missing_or_lineless`: no `/etc/selinux/config`, and one without `SELINUX=`: `configured` `None`, the rest read. `base_module_decompress_failure_leaves_no_baseline`: no `baseline`, container removed. `schema_37_baseline_without_selinux_refused`. `base_kargs_selinux_args`: a kargs.d file with `kargs = ["enforcing=1", "quiet"]` gives `kernel_args == ["enforcing=1"]`.
- [ ] **Step 2: Run** `cargo test -p inspectah-collect --test integration base_store`. Expected: FAIL.
- [ ] **Step 3: Implement.** Absent file is "none"; a failed read or decompression fails the extraction (`ContainerStep::Exec`).
- [ ] **Step 4: Run** the same and `cargo test -p inspectah-core --test integration schema`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(baseline): read the base image's SELinux store`.

**Landing C ends.** The orchestrator lands `feat/selinux-facts`.

---

## Landing D: the policy `RUN`

### Task 7: Image mode, mode lines and kernel arguments

**Spec:** § 7.1 whole; § 7.3 Permissive host and Disabled host blocks, the kernel-argument sentence, the fleet hosts line; decisions 1 to 4, 13 to 17, 23, 24; § 9.1 Mode table, Never disabled row.

**Files:**
- Modify: `crates/pipeline/src/render/selinux.rs` (`ImageMode`, `image_mode`, mode lines)
- Modify: `crates/pipeline/src/render/safety.rs` (`KARGS_SELINUX_NAMES` beside `KARGS_BOOTLOADER_NAMES`, filtered in `operator_kargs`), `crates/pipeline/src/render/configtree.rs` if it lists owed arguments
- Test: `crates/pipeline/tests/selinux_mode_test.rs` (new), `crates/cli/tests/kargs_file_export_test.rs`

**Interfaces:**
- Produces:

```rust
pub enum ImageMode { KeepBase, Enforcing, Permissive, PermissiveAfterDisabled }
pub fn image_mode(snap: &InspectionSnapshot) -> ImageMode;
pub fn mode_lines(snap: &InspectionSnapshot, mode: ImageMode) -> ModeLines;
pub struct ModeLines { pub comments: Vec<String>, pub sed: Option<String> } // sed is the first command of the policy RUN
const KARGS_SELINUX_NAMES: &[&str] = &["selinux", "enforcing", "autorelabel"];
```

  `sed` is `sed -i 's/^SELINUX=.*/SELINUX=<word>/' /etc/selinux/config`, written when the mode is not `KeepBase` and its word differs from `baseline.selinux.configured` (no `baseline`: base taken as enforcing). `baseline.selinux.configured` `None`: no `sed`, the comment that the image's mode is not set and which mode the hosts call for. Non-empty `baseline.selinux.kernel_args`: one comment naming them. A host `policy_type` other than the base's: one FIXME naming both.

- [ ] **Step 1: Failing tests.** Table `mode_table`, one row per (config, `selinux=`, `enforcing=`, `getenforce`, base `SELINUX=`), asserting the Containerfile mode lines, the kargs.d file and the audit rows: enforcing everywhere: nothing; config permissive: `sed` to permissive and the permissive paragraph; config enforcing with `enforcing=0`: `sed`, the sentence "The host set enforcing=0 on its kernel command line; this image does not carry it.", no `enforcing=0` in kargs.d; `selinux=0` with config enforcing, and config disabled: `sed` to permissive and the relabel paragraph; config enforcing, running permissive: nothing, one audit row; host enforcing on a base configured permissive: `sed` to enforcing; nothing readable on a base configured enforcing, permissive, disabled, lineless, and with no `baseline`: nothing except the disabled base (`sed` to permissive), the not-read row each time; read host on a lineless base: no `sed`, the comment and row; base kargs.d `enforcing=1`: its comment and row, for an enforcing host too; host `SELINUXTYPE=mls` on a targeted base: the FIXME. `fleet_any_non_enforcing`: hosts enforcing, permissive, disabled: relabel paragraph and `Hosts that booted permissive: ...` style hosts line. `never_disabled` over every fixture plus a `proptest` over generated snapshots: no output file of either export holds `SELINUX=disabled`; no kargs.d file holds `selinux=`, `enforcing=` or `autorelabel`; `quiet foo=1 selinux=0 enforcing=0 autorelabel=1` yields `kargs = ["foo=1"]`, nothing owed, nothing unwritable.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration selinux_mode`. Expected: FAIL.
- [ ] **Step 3: Implement.** Comment text is § 7.3's, through `join_lines`.
- [ ] **Step 4: Run** the same and `cargo test -p inspectah-cli --test integration kargs`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): boot permissive after a host that was not enforcing, and say why`.

### Task 8: One policy `RUN` from the base and the host

**Spec:** § 7.2 Order (parts 1, 3 to 7), Command safety, Hazards, Base label rules; § 7.3 Local policy paragraph and permissive-domain sentence; decisions 5, 6, 8, 10, 11, 19 (booleans, equivalences, ports), 20; § 9.1 Base subtraction (non-module rows), Hazards, Hostile values, Order and grouping (less modules), Base unknown.

**Files:**
- Modify: `crates/pipeline/src/render/selinux.rs` (policy `RUN` builder; remove `FCONTEXT_SCRIPT`, `FCONTEXT_SCRIPT_IN_IMAGE`, `FCONTEXT_SCRIPT_HEADER`, `fcontext_script`, `write_fcontext_script`, `render_fcontext_rules`' script output, `RULE1_GUARD_LINES`, `rule1_lines`, `rule2_lines`, `count_paragraph`, `replay_paragraph`, `symlink_paragraph`, `VAR_SYMLINKED_TOPLEVELS`; `selinux_needs_semanage` now true for any rendered equivalence, label rule, port or permissive line)
- Modify: `crates/pipeline/src/render/containerfile.rs` (`selinux_section_lines`: one comment block and one `RUN`), `crates/pipeline/src/render/mod.rs` and `crates/refine/src/session.rs` (stop staging the script)
- Modify: `crates/pipeline/src/render/readme.rs` (the script's row in the export file table goes), `crates/pipeline/src/render/audit.rs` (the File Context Rules intro stops naming the script; Task 10 adds the rest of this file's rows)
- Delete: `crates/pipeline/tests/selinux_block_shell_test.rs` and its `mod` line (no rendered script decides anything at build time)
- Test: `crates/pipeline/tests/selinux_policy_run_test.rs` (new)
- Modify tests that name the script: `crates/pipeline/tests/selinux_support/mod.rs` (`script_copy_line`, `SCRIPT_IN_IMAGE`, `SCRIPT_RUN`, `SCRIPT_HEADER` and the script-step splitting in `block_runs` go; the module docs drop the shell test), `crates/pipeline/tests/smoke_render.rs` (`AFTER_TEXT` becomes the policy `RUN` block, `AUDIT_FCONTEXT_INTRO` the new intro, and `selinux_no_script_without_a_replayed_rule` goes, `policy_run_order` covering it), `crates/refine/tests/export_parity_test.rs` (the file context case asserts the rule's `semanage fcontext -a` line in both Containerfiles in place of the script's `COPY` and staged member), `crates/web/tests/aggregate_dto_test.rs` (the two preview assertions near lines 795 and 821 test for the rule's `semanage fcontext -a` line, absent before the include and present after, in place of the script name)
- Re-record: `crates/web/ui/e2e/fixtures/post-responses/op/fcontext-include.json`, `post-responses/op/value-row-select.json`, `sequences/value-rows/01-after-tuned-select.json`, `sequences/value-rows/02-after-fcontext-include.json` and `aggregate/variant-kinds-aggregate-view.json` (their recorded `containerfile_preview` holds the script's `COPY` and `RUN`; `e2e_fixtures_test` records all five, so they are regenerated, not edited)

**Interfaces:**
- Produces: `pub fn policy_run(snap: &InspectionSnapshot) -> PolicyRun` with `pub struct PolicyRun { pub comments: Vec<String>, pub copy: Option<String>, pub commands: Vec<String>, pub audit_rows: Vec<SelinuxRow> }`; `commands` empty means no `RUN`. Task 9 fills `copy` and part 2. Consumes `ModeLines.sed` as part 1, `BaselineData.selinux` and `BaselineData.paths`.

- [ ] **Step 1: Failing tests.**
  - `gate_b_policy_run`: the gate B fixture with the 10.2 base facts renders exactly § 7.5's after block (`RUN setsebool -P httpd_can_network_connect=on httpd_can_network_relay=on`, `-a -e /srv /var/srv`, the `/srv/www(/.*)?` rule, `semanage port -a -t http_port_t -p tcp 8081`, `semanage permissive -a rhcd_t`), no `virt_use_nfs`, no script.
  - `stock_rhel10_policy_run`: the stock no-drift host renders § 7.5's four lines and one layer; on a 9.8 base the install line also gains `policycoreutils-python-utils`.
  - Base subtraction rows: a boolean with the base's name and value: nothing and an audit row; other value: the line. The same for an equivalence (`subs` or `subs_dist`) and a port (`ports.local`). Label rules held by the base are written; a base with any local label rule adds the § 7.2 comment.
  - `srv_equivalence_from_base_paths`: `/srv` a `DirectoryLink` to `var/srv` and a host `/srv` rule: `-a -e /srv /var/srv`; `subs_dist` already maps it: no line.
  - Hazard (1): base `subs` maps `/var/srv` to `/opt`: the § 7.2 comment, no `-a -e`, the `/srv` rules still written; the same for a host equivalence whose subject `subs_dist` maps elsewhere.
  - Hazard (2): rules on `/var/srv`, `/var/srv(/.*)?`, `/var/srv(/.*)?$`, `/var/srv/www(/.*)?`, `/var/srv.d`: the comment each; `/var/srvx`: written; no `baseline`, host equivalence `/data2 = /data` and a rule on `/data2(/.*)?`: the comment.
  - `hostile_values_never_reach_instructions`: a boolean name, port type, context type, label spec and equivalence operand each holding `; touch /pwned`, `$(id)`, a quote or a newline: one FIXME each, the value in no instruction line; a fleet host name with a newline stays one comment line. A permissive type is not in this list: Task 3's recognition rule already keeps a type failing `is_cil_name` out of `permissive_type()`, and Task 3's name check refuses a module name holding shell syntax at load, so no such value can reach this render as a type. The case that can (a valid module name over an invalid CIL name, `permissive_-x` holding `(typepermissive -x)`, where `-x` would read as an option) is pinned here as: no `semanage permissive` line and no FIXME for it, and in Task 9 as the spec's fallback (§ 7.2 Command safety, Permissive type row; § 9.1's Hostile values row lists no permissive type either).
  - `policy_run_order`: a fixture with every part: one `RUN`, parts in § 7.2's order. No fixture's Containerfile contains `apply-file-contexts`, `semanage fcontext -l`, `semanage fcontext -d` or `||`.
  - `booleans_only_no_copy`: one `setsebool -P` `RUN`, no `COPY`.
  - `empty_settings_no_section`.
  - `base_unknown_policy_run`: no subtraction, no hazard (1), hazard (2) against the host's equivalences.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration selinux_policy_run`. Expected: FAIL.
- [ ] **Step 3: Implement.** Equivalences: the render's `/srv` one first, then the host's in store order; label rules all of the host's in store order; then ports; then one `semanage permissive -a <T>` per `permissive_type()` module. Re-record the gate B and the Containerfile plan's snapshot tests (`cargo insta review`) and check the totals: about 238 lines, 27 layers (12 `RUN`, 15 `COPY`). Re-record the e2e fixtures with `UPDATE_E2E_FIXTURES=1 cargo test -p inspectah-web --test integration e2e_fixtures_test::` and read the diff: only the SELinux part of each `containerfile_preview` changes.
- [ ] **Step 4: Run** the filter, `gate_b`, `no_guard`, `refine` export parity and `cargo test -p inspectah-web --test integration -- aggregate_dto e2e_fixtures_test`. Expected: PASS. `grep -rlE 'apply-file-contexts|FCONTEXT_SCRIPT' crates` returns nothing.
- [ ] **Step 5: Commit** `feat(render)!: write SELinux settings as plain lines in one RUN`.

### Task 9: Carry hand-built modules

**Spec:** § 7.2 Order part 2, Modules paragraph; § 7.3 module sentences; decisions 7, 19 (modules), 20, 21, 26, 27; § 9.1 Base subtraction (module rows), Modules, Fleet (module conflict), Permissive recognition (render half).

**Files:**
- Modify: `crates/pipeline/src/render/selinux.rs` (`carried_modules`, `write_selinux_modules`; part 2 of the `RUN`; not-carried comments), `crates/pipeline/src/render/mod.rs`, `crates/refine/src/session.rs`
- Test: `crates/pipeline/tests/selinux_policy_run_test.rs`, `crates/refine/tests/export_contract_test.rs`

**Interfaces:**
- Produces: `pub fn carried_modules(snap: &InspectionSnapshot) -> Vec<CarriedModule>` with `pub enum CarriedModule<'a> { Load(&'a LocalModule), Permissive(&'a str), NotCarried { name: &'a ModuleName, why: NotCarriedWhy } }` and `pub enum NotCarriedWhy { BaseHoldsOther, BaseTurnedOff, FleetConflict(&'a SelinuxModuleConflict), Redacted }`; `pub fn write_selinux_modules(snap, out) -> std::io::Result<()>` staging `selinux/modules/<name>.cil` for each `Load`.

- [ ] **Step 1: Failing tests.**
  - `modules_staged_and_loaded`: `COPY selinux/modules/ /tmp/selinux-modules/` directly before the `RUN`; part 2 is `semodule -i` naming each file in name order, then `rm -rf /tmp/selinux-modules`, before `setsebool`; each staged file equals the snapshot's CIL in the CLI tarball and refine's download.
  - `inventory_collision_not_carried`: base `Local` with other CIL: comment, no staged file, no `semodule` line; the same when the base's module of that name is a permissive domain and the host's is not, and the reverse; base `extra_varrun` at 400 and host `extra_varrun` in effect at 500: the same; base `myapp` at 200 and in `disabled/`, host `myapp` at 400: the same, the comment says the base turned it off. Same name and same CIL: nothing written, an audit row.
  - `redacted_module_not_loaded`: numbered token, URL mask only, imported CIL with either form and `redacted: false`: not staged or loaded, comment each saying `semodule -c -E <name>` on the host writes it.
  - `fleet_module_conflict_fixme`: two hosts, one name, different CIL: a FIXME naming the hosts on each side, no staged file.
  - `permissive_effects_sentences`: `myperm` holding `(typepermissive sshd_t)`: loaded with `semodule -i`, "Module myperm also makes sshd_t permissive." and its row; a nested `typepermissive`: the not-resolved sentence and row, no type named.
  - `unsafe_permissive_type_loads_as_module`: `permissive_-x` holding `(typepermissive -x)`, and `permissive_9x` holding `(typepermissive 9x)`: each staged as `selinux/modules/<name>.cil` byte-equal to the snapshot's CIL and loaded with `semodule -i`; no instruction line holds `semanage permissive`, and neither type appears in an instruction line.
  - `disabled_modules_unchanged`: today's FIXME and commented `semodule -d` lines.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration -- modules_staged inventory_collision redacted_module unsafe_permissive_type`. Expected: FAIL.
- [ ] **Step 3: Implement.** Decision 19's name checks run before choosing `semodule -i` or `semanage permissive -a`, on one namespace (decision 20).
- [ ] **Step 4: Run** the same and `cargo test -p inspectah-refine --test integration export`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): carry hand-built SELinux modules into the image`.

### Task 10: Audit, HTML report and refine

**Spec:** § 7.4 whole; § 3 `rhc` gap (no action).

**Files:**
- Modify: `crates/pipeline/src/render/audit.rs` (the Mode row and every row § 7.4 lists, reading `PolicyRun.audit_rows`, `ImageMode` and the scan warnings), `crates/pipeline/src/render/report.rs` and `report_data.rs` (the booted mode where `getenforce`'s word was), `crates/refine/src/projection/reference.rs` (mode item reads `booted`)
- Test: `crates/pipeline/tests/report_labels_test.rs`, `crates/pipeline/tests/fleet_notices_test.rs`

- [ ] **Step 1: Failing tests.** `audit_mode_row`: booted mode, how it was set (config or kernel argument) and the image's mode. `audit_running_differs_row`. Fleet: hosts by booted mode, each permissive domain's hosts, the not-read hosts. `html_shows_booted_mode`. Each § 7.4 row kind appears once for its fixture from Tasks 7 to 9.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration audit_mode`. Expected: FAIL.
- [ ] **Step 3: Implement.** Host names and module names in rows are escaped as today's rows escape them.
- [ ] **Step 4: Run** the same and `report`, then the landing check: `cargo test -p inspectah-pipeline --test integration -- selinux gate_b no_guard never_disabled` and `cargo test -p inspectah-refine --test integration export`. Expected: PASS. `grep -rn "apply-file-contexts\|FCONTEXT_SCRIPT\|VAR_SYMLINKED_TOPLEVELS\|parse_semanage_ports" crates` returns nothing. The same check over `docs/reference` runs in Task 12, which removes the script's rows there.
- [ ] **Step 5: Commit** `feat(report): show the boot mode and each SELinux decision`.

**Landing D ends.** The orchestrator lands `feat/selinux-policy-run`.

---

## After the landings

### Task 11: Real-host validation

**Spec:** § 9.2, § 9.3.

Hosts: the rhel9 (9.8) and rhel10 (10.2) test VMs, reverted to their clean snapshots before use and after any step that turns one into a bootc host (`process-docs/skills/real-host-validation-runs.md`). Build `inspectah` from `main` after Landing D. Record every command and its output.

- [ ] **Step 1: Real base, no build (§ 9.2).** With `podman run --network none` in `rhel10/rhel-bootc:latest`, and in `rhel9/rhel-bootc:latest` after installing `policycoreutils-python-utils` from the UBI 9 repositories: the gate B policy `RUN` exits 0 and `matchpathcon /var/srv/www/x` gives `httpd_sys_content_t`; Task 1's `myapp` CIL installs with `semodule -i` and `semodule -l` lists it; a module also installed at 200 is the one in effect after `semodule -i` at 400; one turned off with `semodule -d` is still listed disabled after `semodule -i`; the `sed` leaves `SELINUX=permissive` and `SELINUXTYPE=targeted`; on 10.3, `semanage permissive -a rhcd_t` leaves `permissive_rhcd_t` and `semanage permissive -l` lists `rhcd_t` as customized; the base-fact extraction on 9.8, 9.9 and 10.3 gives § 3's store contents.
- [ ] **Step 2: Real build and boot (§ 9.3).** A host set permissive in its config: scan, build, `bootc install to-existing-root`, boot: `getenforce` is `Permissive`, and both denial commands of the comment show an AVC from a planted denial; delete the `sed` line, rebuild and switch: `Enforcing`; on a host whose `/etc/selinux/config` was edited locally it stays `Permissive`. A host booted with `selinux=0`: after install, data restored into `/var` shows `unlabeled_t` until `restorecon -RF` and correct labels after; `/.autorelabel` cannot be created. A ports-only RHEL 9 host without `semanage` reports its port label.
- [ ] **Step 3: Gate B export.** Re-run the gate B single-host export on the 10.2 VM and `podman build` it as root; record the Containerfile's line and layer counts against § 7.5 (about 238 lines, 27 layers) and the `verify-base.sh` output.
- [ ] **Step 4: Report.** A source-read row of § 3 that the boot contradicts stops the docs task and goes to Mark before the comments ship. Any other failure is fixed in a new worktree dispatch, with a test that pins it.

### Task 12: Docs, CHANGELOG and skill

**Spec:** § 11 Docs and CHANGELOG.

**Files:**
- Modify: `docs/how-to/build-bootc-image.md` (SELinux part: the image mode, the teaching paragraphs, the relabel steps, carried modules and permissive domains, what the base already holds, both hazard comments, the base label rule comment), `docs/reference/output-artifacts.md` (`selinux/modules/` in, `selinux/apply-file-contexts.sh` out), `docs/reference/snapshot-schema.md` (the schema 37 SELinux fields)
- Modify: `CHANGELOG.md` `## [Unreleased]`, per `process-docs/changelog-policy.md`: extend the Containerfile plan's `**Breaking: snapshot schema 37**` entry with "the mode a host boots with and the text of its local policy modules" (still 80 words at most); Added: hand-built SELinux policy modules and permissive domains are carried into the image; Changed: an image from a host that was not enforcing boots permissive, with instructions for returning to enforcing; Changed: SELinux settings the base already has are not written, except file-context label rules, and the SELinux section is plain lines in one `RUN` with `selinux/apply-file-contexts.sh` gone; Fixed: port labels are read on hosts without `semanage`, and the kernel arguments file no longer copies `selinux=0` or `enforcing=0`
- Modify: `process-docs/skills/selinux-policy-store.md` (`ports.local`, the CIL read and decompression, the module copy in effect, permissive recognition, the base store and its kargs.d), `process-docs/skills/codebase-layout.md` (`core/src/selinux_config.rs`, `core/src/cmdline.rs`)

- [ ] **Step 1:** Write the changes. No em dashes, not "shape", not "immutable".
- [ ] **Step 2: Check.** `grep -rn "apply-file-contexts\|FCONTEXT_SCRIPT\|VAR_SYMLINKED_TOPLEVELS\|parse_semanage_ports" docs/reference docs/how-to/build-bootc-image.md` returns nothing. This is the documentation half of Task 10's landing check, which cannot pass before this task: `docs/reference/output-artifacts.md` lists the script in two tables until Step 1 removes it.
- [ ] **Step 3: Commit** (docs-only) `docs: document SELinux mode, carried modules and the plain policy RUN`.

### Task 13: Move the spec to implemented

- [ ] **Step 1:** `git mv` the spec from `process-docs/specs/proposed/` to `process-docs/specs/implemented/`; set its Status to implemented with the landing commits; no reference to its old path remains in `process-docs` or `docs`.
- [ ] **Step 2:** Add this plan's marker and a row to `process-docs/plans/README.md`.
- [ ] **Step 3: Commit** (docs-only) `docs(specs): move the SELinux mode and policy spec to implemented`.

---

## Backlog items

Read in the project's open backlog on 2026-12-05. The backlog is kept outside this repository; Task 13's report says which closed.

| Item | Still right | This plan |
|---|---|---|
| `inspectah-selinux-section-reads-nothing-like-a-hand-written-containerfile` | Partly: the guards moved into the script on 2026-12-04 | **Closes** (Tasks 8, 9), with the Containerfile plan |
| `inspectah-semanage-port-not-idempotent-against-target-policy` | No, stale: `port -a` on a defined port modifies with exit 0 on 10.3, 9.8 and 9.9 | **Closes**: the plain line stays, now measured (Task 11 confirms) |
| `inspectah-srv-equivalence-is-unmeasured-on-the-rhel-10-base` | Yes as written | **Closes**: `VAR_SYMLINKED_TOPLEVELS` goes, the equivalence is decided from base facts (Task 8) |
| `inspectah-selinux-precondition-installs-a-package-the-rhel-10-base-already-has` | Yes | Closed by the Containerfile plan's Task 12 |
| `inspectah-composefs-native-may-invalidate-relabel-claim` | Yes | Leaves; the "nothing here runs restorecon" sentence stays |
