# Containerfile Simplification Implementation Plan

> ## Executed (2026-12-06)
>
> **Checkbox state below is not evidence.** Classified from the tree:
> - Merged to `main`: Landing A `4dcfc39f..1479159f`; Landing B
>   `1479159f..65e75707`; the real-host fix for accounts declared only in
>   sysusers.d `dc103b26..0bfa8ddc`; docs, CHANGELOG and skills
>   `0bfa8ddc..314ea325`.
> - The spec is in `process-docs/specs/implemented/`.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Every code task is test-first: write the failing test the task names, run it and see it fail for the stated reason, then implement.

**Goal:** the scan reads the base image's release, accounts, directories and weak-dependency setting in the baseline container it already starts, and the Containerfile uses those facts to write plain lines: no guard loops, no `awk`, no account, sysusers or directory block, with one `verify-base.sh` that checks the few facts a changed base would break silently.

**Architecture:** the scan grows four base facts on `BaselineData` and `rpm.ghost_paths`, all in schema 37 (this plan owns the one bump). The render builds one `AccountPlan` per named account and one `DirectoryPlan` per carried directory in `crates/pipeline/src/render/ownership.rs`, replacing today's accounts block, sysusers block, directory block, numeric guards and link checks. Two new build-context files come from the same plans in both export paths: `verify-base.sh` and `sysusers/00-<name>.conf`.

**Tech Stack:** Rust (serde, insta, proptest), the mock executor, bash for the rendered script and its stub-root tests.

**Spec:** `process-docs/specs/implemented/2026-12-05-containerfile-simplification.md`, approved by Mark Russell 2026-12-05 at `ebe2bc03`. The spec is the contract: section (§), decision (1 to 19) and proposal (A to L) numbers are the spec's. Read it with `process-docs/specs/implemented/2026-12-05-selinux-mode-and-policy.md`, which replaces part of it (below). The symbol name is the identifier; line numbers were read at `aea64c3e`.

## Order between the two plans

This plan lands first. The SELinux plan (`process-docs/plans/2026-12-05-selinux-mode-and-policy-plan.md`) builds on this plan's `BaselineData` fields, its extraction steps, its `selinux_needs_semanage` predicate and its gate B golden fixture, so its code tasks start after this plan's Landing B is on `main`. Its Task 1 (recording base store files) has no code and may run any time. Nothing in this plan depends on the SELinux plan.

| Landing | Tasks | Branch | Lands |
|---|---|---|---|
| A, base facts and schema 37 | 1 to 4 | `feat/base-facts` | after Task 4 |
| B, plain lines | 5 to 14 | `feat/containerfile-plain-lines` | after Task 14 |
| Real host | 15 | none (runs `main` after Landing B) | report only, plus fixes it finds |
| Docs | 16 to 18 | shared checkout, docs-only commits | after Task 15 |

## Global Constraints

- **Schema.** `SCHEMA_VERSION` and `MIN_SCHEMA` go from 36 to 37 once, in Task 2. Task 7 removes fields under 37 with no second bump; the SELinux plan also changes 37 with no bump. Nothing is released between them: the 0.9.1-beta.1 tag waits on both plans.
- **No compatibility code** (Mark Russell, 2026-11-20). No migration notes, upgrade code, load shims or `#[serde(default)]` on a new required field. One `**Breaking:**` changelog entry for schema 37 says what changed and to re-scan (Task 17); the SELinux plan extends that same entry.
- **The SELinux script is not rewritten here.** Proposal L and the script half of § 7.7 are withdrawn by the SELinux spec (its § 2, decision 6): `selinux/apply-file-contexts.sh` is removed there, not rewritten. This plan does not touch the script, `render_fcontext_rules`, `count_paragraph`, `replay_paragraph`, `symlink_paragraph`, `VAR_SYMLINKED_TOPLEVELS` or `BASE_VAR_SYMLINKS`.
- **Overlap given to the SELinux plan:** one `setsebool -P` for all booleans and the one policy `RUN` (§ 7.7 second bullet), the § 7.8 SELinux row and its layer counts, the § 11.1 "Empty settings / booleans only / file contexts or ports" rows, the § 11.2 `apply-file-contexts.sh` row, and the § 6.2 row 3 use of `baseline.paths` for `/srv`. **Kept here:** `policycoreutils-python-utils` on the main install line only when the base lacks it, and the removal of `INSTALL_PRECONDITION` (§ 7.7 first bullet, § 11.1 "Package present, absent, and base unknown" row).
- **Real host:** RHEL 9 and 10 ship dnf 4 (dnf 4.20 on RHEL 10). No dnf5 command or option anywhere.
- **Default base tag** `rhel9/rhel-bootc:latest` and `rhel10/rhel-bootc:latest`; CentOS Stream and Fedora unchanged (§ 7.1).
- **Directory commands** write both owner and group, root included, and a five-digit mode (`install -d -o root -g root -m 00750`, `chmod 00700`, `chmod 02775`); the `chmod` follows the `chown` of the same directory (§ 7.4).
- **No new Containerfile guard.** No `[ -L`, `[ -e`, `awk`, `RUN for ` or `getent` outside the retained `group_lines` lookups (§ 11.1 no-guard invariant).
- **Rendered text** follows the voice rules: no em dashes, not "shape", not "immutable". Comment lines pass through `join_lines`. Script values are one shell word through `shell_word` or `single_quote` (`render/safety.rs`).
- **Worktree discipline** (code tasks): work only in the worktree the orchestrator names. Before each Cargo command or `git commit`, unset `CARGO_TARGET_DIR` in the same shell. Iterate with `cargo test -p <crate> --lib <filter>` or `cargo test -p <crate> --test integration <filter>`; a new integration test file is declared in that crate's `tests/main.rs`. Do not run fmt, clippy or the workspace suite separately: the pre-commit hook runs all three and refuses while a non-docs file is unstaged or untracked. Commit with `git add <paths>` and `git commit -F <file>`; report the hook's per-gate lines. Never `--no-verify`.
- **Docs tasks** (16 to 18) run in the shared checkout, touch only paths in `.githooks/docs-only-paths`, `git add` any new file, then `git commit --only <paths> -F <file>`.
- **Commits:** `type(scope): description`, imperative, body says why, one trailer `Assisted-by: <tool> (<model>)`, never `Co-Authored-By:`. No person or reviewer names in commits, comments or docs.

## Review Focus

1. **A base fact the extraction half-reads.** An `exec` that fails after `rpm -qa` succeeded must leave no `baseline` and still remove the container (proposal F). Task 2, `extraction_step_failure_leaves_no_baseline`, one row per new step.
2. **A link a package creates under a directory the build changes.** `verify-base.sh` must run inside the install `RUN` before the first `install -d`, `chown` or `chmod`, and list every operand's ancestors, not only `COPY` destinations. Task 9, `package_link_stops_before_directory_commands` (stub root).
3. **An unpinned fleet declaration taking a pinned id.** No `systemd-sysusers` call names both a pinned and an unpinned file. Task 6, `fleet_unpinned_file_sorting_first_runs_in_later_call`.
4. **A restrictive or setgid directory losing its mode between staging and the build.** The tarball and `inspectah build` extraction must keep `0700`, `0750`, `02775` and still hold the file inside. Task 8, `directory_modes_survive_export_and_build`.
5. **A carried directory that is a link in the base.** Its subtree leaves the staged tree and a FIXME names it; a `COPY` must never be written over it. Task 5, `base_link_subtree_left_out_with_fixme`.

---

## File structure

| File | Responsibility |
|---|---|
| `crates/core/src/baseline.rs` | `BaselineData` gains `release`, `accounts`, `paths`, `installs_weak_deps`; `BaseAccounts`, `BasePath`; `resolve_from_os_release` returns `:latest` for RHEL; `RHEL_BOOTC_MIN` goes (Tasks 2, 4) |
| `crates/core/src/types/rpm.rs` | `RpmSection.ghost_paths: BTreeSet<String>` (Task 2) |
| `crates/core/src/snapshot.rs` | `SCHEMA_VERSION`, `MIN_SCHEMA` to 37 (Task 2) |
| `crates/core/src/types/ownership.rs` | `HostUser.declared_by`, `HostGroup.declared_by` become `Option<String>`; `SysusersDeclaration`, `SysusersFile`, `SysusersFileName`, `SysusersFileNameError`, `SysusersId`, `HostUser.shell` go (Task 7) |
| `crates/core/src/types/system.rs` | `MigrationContext`, `MigrationKind`, `target_major_version` go (Task 4) |
| `crates/core/src/aggregate/{mod.rs,merge.rs,ownership.rs}` | One baseline input chosen by newest extraction, each host's base kept in its host record (Task 3); `ghost_paths` union (Task 2); `declaration_key` by file name (Task 7) |
| `crates/core/src/types/aggregate.rs` | `HostRecord.baseline: Option<HostBaseline>` (Task 3) |
| `crates/collect/src/baseline.rs` | Four new `podman exec` reads between `rpm -qa` and `rm` (Task 2) |
| `crates/collect/src/inspectors/rpm/mod.rs`, `inspectors/config/ghost.rs` | The RPM inspector runs the file-flags query and keeps `%ghost` paths under `/etc`, `/opt`, `/usr/local` in `rpm.ghost_paths` (Task 2) |
| `crates/collect/src/accounts.rs` | `user_line_id`, `plain_id`, the `Refused` branch go; record the declaring file name (Task 7) |
| `crates/collect/src/inspectors/rpm/modules.rs` | `parse_rpm_va` keeps directory lines with `U`, `G`, `M` (Task 9) |
| `crates/pipeline/src/render/ownership.rs` | `AccountCreator`, `AccountPlan`, `Metadata`, `DirectoryPlan`, `FirstLayer`, `FileLine`; old account, guard, override and directory-block types go (Tasks 6, 9, 10) |
| `crates/pipeline/src/render/verify_base.rs` (new) | `VerifyBase` inputs and the script text; `write_verify_base` (Tasks 5, 6, 9) |
| `crates/pipeline/src/render/sysusers.rs` (new) | `sysusers/00-<name>.conf` text and `write_sysusers_files` (Task 6) |
| `crates/pipeline/src/render/containerfile.rs` | `from_lines` comment; System Accounts section; install `RUN` tail; early `RUN`; Ownership `RUN`; unit-state and tuned grouping; removed blocks (Tasks 4 to 12) |
| `crates/pipeline/src/render/configtree.rs` | Leave out base-link subtrees; directory modes staged (Tasks 5, 8) |
| `crates/pipeline/src/render/{tarball.rs,mod.rs}`, `crates/pipeline/src/build/extract.rs`, `crates/refine/src/session.rs` | Directory member modes, walk errors, deepest-first mode apply; stage the two new files in both export paths (Tasks 5, 6, 8) |
| `crates/pipeline/src/render/ownership_notice.rs`, `render/audit.rs` | One accounts notice group from `AccountPlan`; first-writer rows; base-check host rows (Tasks 3, 6, 10) |
| `crates/pipeline/src/render/unit_plan.rs` | Guarded tier goes (Task 11) |
| `crates/pipeline/src/render/selinux.rs` | `selinux_needs_semanage`; `INSTALL_PRECONDITION` goes (Task 12) |
| `crates/pipeline/src/render/var_dirs.rs` | Cache, dnf and build-deleted filters (Task 13) |
| `testdata/fixtures/baseline/rhel-9.8/`, `rhel-10.2/` (new) | Raw outputs of the four base reads (Task 1) |
| `testdata/fixtures/gate-b/rhel10-single.json` (new) | Gate B golden input (Task 14) |

---

## Landing A: base facts and schema 37

### Task 1: Measure `install -d` on an existing directory and record the base reads

**Spec:** § 7.4 `%ghost` bullet (the one claim recalled, not run); § 6.2 rows 1 to 4; § 3 single-file `COPY` under a setgid parent (not measured).

Real-host task, before any code relies on it. Follow `process-docs/skills/real-host-validation-runs.md`: revert the rhel9 and rhel10 test VMs to their clean snapshots first; record every command and its output in the report.

**Files:**
- Create: `testdata/fixtures/baseline/rhel-9.8/{os-release,passwd,group,paths.tsv,toplevel.tsv,dnf.conf}`, the same under `rhel-10.2/`
- Modify: `process-docs/skills/carried-file-ownership.md` (one paragraph: the measured result)

**Interfaces:**
- Produces: the raw text files Task 2's mock-executor tests and Task 14's golden fixture read. `paths.tsv` and `toplevel.tsv` are the exact output of the commands below, which Task 2's extraction runs verbatim.

- [ ] **Step 1: `install -d` on a directory that exists.** In `registry.redhat.io/rhel9/rhel-bootc:9.8` and `registry.redhat.io/rhel10/rhel-bootc:10.2` with `podman run --rm --network none`:

```bash
mkdir /opt/x && chown 65534:65534 /opt/x && chmod 2770 /opt/x
install -d -o root -g root -m 00750 /opt/x
stat -c '%a %U:%G' /opt/x
```

Expected for the spec's claim to hold: `750 root:root`. Record coreutils' version (`rpm -q coreutils`).

- [ ] **Step 2: Single-file `COPY` under a setgid parent.** On each VM, `podman build` a two-line Containerfile: `RUN install -d -o root -g 65534 -m 02775 /opt/s`, then `COPY f /opt/s/a/f`. Record `stat -c '%a %U:%G' /opt/s/a` in the built image. Fact only, no gate.

- [ ] **Step 3: Record the base reads.** In the same two images, with `podman run --rm --network none`, save each output to the fixture file named:

```bash
cat /etc/os-release                                    > os-release
getent passwd                                          > passwd
getent group                                           > group
find /etc /opt /usr/local -xdev \( -type d -o \( -type l -xtype d \) \) \
     -printf '%y\t%m\t%U\t%G\t%l\t%p\n'                > paths.tsv
find / -mindepth 1 -maxdepth 1 -type l -xtype d \
     -printf '%y\t%m\t%U\t%G\t%l\t%p\n'                > toplevel.tsv
cat /etc/dnf/dnf.conf                                  > dnf.conf
```

- [ ] **Step 4: Gate.** If Step 1 prints anything but `750 root:root` on either release, stop and report to the orchestrator: § 7.4's `%ghost` rule needs a decision from Mark before Task 9 (the candidate is a `chown` and `chmod` after the `install -d`). Otherwise go on.

- [ ] **Step 5: Commit** the fixtures (gated commit, in the Landing A worktree): `test(baseline): record RHEL 9.8 and 10.2 base reads for extraction tests`. Commit the skill paragraph separately as docs-only: `docs(skills): record install -d on an existing directory`.

### Task 2: Base facts, `%ghost` paths and schema 37

**Spec:** § 6.1, § 6.2, § 6.3, § 6.5 Added, proposal F; § 11.1 Schema row.

**Files:**
- Modify: `crates/core/src/baseline.rs`, `crates/core/src/types/rpm.rs`, `crates/core/src/snapshot.rs`, `crates/core/src/aggregate/merge.rs` (`merge_rpm_sections` unions `ghost_paths`)
- Modify: `crates/collect/src/baseline.rs` (`extract_baseline`)
- Modify: `crates/collect/src/inspectors/rpm/mod.rs` (the RPM inspector runs the file-flags query and fills `RpmSection.ghost_paths`), `crates/collect/src/inspectors/config/ghost.rs` (the record reader `parse_ghost_files` uses, shared with a second reader that keeps `%ghost` paths under given prefixes). RPM collection owns the query because the config inspector returns a Config section and sees RPM facts only through the read-only `RpmState` (`core/src/traits/inspector.rs`), so it cannot fill an RPM field.
- Modify: every fixture and test builder holding `"baseline"` or `schema_version: 36` (`grep -rlE '"schema_version": *36|"image_digest"' testdata crates --include='*.json' --include='*.snap'`; Rust builders by `grep -rn "BaselineData {" crates`)
- Test: `crates/collect/tests/baseline_test.rs`, `crates/core/tests/snapshot_test.rs`, `crates/cli/tests/baseline_requirement_test.rs`

**Interfaces:**
- Produces, in `inspectah_core::baseline`:

```rust
pub struct BaselineData {
    pub image_digest: String,
    pub packages: HashMap<String, BaselinePackageEntry>,
    pub extracted_at: String,
    pub release: OsRelease,
    pub accounts: BaseAccounts,
    pub paths: BTreeMap<Destination, BasePath>,
    pub installs_weak_deps: bool,
}
pub struct BaseAccounts { pub users: BTreeMap<AccountName, u32>, pub groups: BTreeMap<AccountName, u32> }
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BasePath { Directory { mode: Mode, uid: u32, gid: u32 }, DirectoryLink { target: String } }
impl BaselineData {
    /// For the `FROM` comment: `"RHEL 10.2"` when `ID` is `rhel`, otherwise `"<NAME> <VERSION_ID>"`.
    pub fn release_label(&self) -> String;
}
```

  The spec's `AbsolutePath` key is `Destination` (`core/src/types/destination.rs`), which already normalizes an image path and keys snapshot maps. An account name the base holds that `AccountName` refuses is left out of `BaseAccounts` with a scan warning naming the count, never the name.
- Produces: `RpmSection.ghost_paths: BTreeSet<String>`.
- Consumes: `OsRelease` (`core/src/types/os.rs`) and the host's os-release parser, `Mode`, `AccountName`.

- [ ] **Step 1: Failing tests.** In `crates/collect/tests/baseline_test.rs`, with the mock executor answering each new `podman exec` from Task 1's files:

```rust
#[test] fn extraction_reads_base_facts_rhel10() {
    let data = extract_with_fixture("rhel-10.2").unwrap().data;
    assert_eq!(data.release.version_id.as_deref(), Some("10.2"));
    assert!(data.accounts.groups.contains_key(&name("sssd")));
    assert!(matches!(data.paths[&dest("/etc/sssd")], BasePath::Directory { .. }));
    assert!(data.installs_weak_deps);
}
#[test] fn extraction_records_top_level_links() {
    // /srv -> var/srv on both bases
    assert!(matches!(&extract_with_fixture("rhel-9.8").unwrap().data.paths[&dest("/srv")],
        BasePath::DirectoryLink { target } if target == "var/srv"));
}
#[test] fn extraction_step_failure_leaves_no_baseline() {
    for step in ["os-release", "getent passwd", "getent group", "find /etc", "find /", "dnf.conf"] {
        let (result, exec) = extract_failing_at(step);
        assert!(result.is_err(), "{step}");
        assert!(exec.ran("podman rm -f"), "{step}: container removed");
    }
}
```

  `install_weak_deps=False` in a fixture `dnf.conf` gives `false`; an absent key gives `true` (dnf 4's default). In `crates/core/tests/snapshot_test.rs`: `schema_36_refused_by_every_loader` (`InspectionSnapshot::load`, refine's `tarball::from_tarball`, the CLI's `load_snapshot_from_tarball`, each reporting the version message); `schema_37_baseline_without_release_refused` (and the same for `accounts`, `paths`, `installs_weak_deps`). In the RPM inspector's unit tests, `ghost_paths_from_flags_query` (mock executor answering `rpm -qa --queryformat` with `RPM_FILE_FLAGS_FORMAT`): `%ghost` paths under `/etc`, `/opt` and `/usr/local` are kept, a `%ghost` path under `/var` and a non-ghost path under `/opt` are not; a failed or unreadable answer gives an empty set and one RPM degraded reason. In `ghost_config_scan_test.rs`: a `%ghost` directory under `/etc` reaches `rpm.ghost_paths`, and the config branch still carries the `%ghost` files it carries today. Aggregate: two hosts' `ghost_paths` union.

- [ ] **Step 2: Run** `cargo test -p inspectah-collect --test integration baseline`, `cargo test -p inspectah-collect --lib ghost_paths` and `cargo test -p inspectah-core --test integration schema`. Expected: compile errors on the new fields.

- [ ] **Step 3: Implement.** The new reads run between `rpm -qa` and the explicit `rm`, each through `run_nsenter`, each failing with `container_failed(ContainerStep::Exec, ...)`. Parse `os-release` with the host's parser; `getent` lines by `:` field 1 and 3; `paths.tsv` rows by tab (`%y` `d` gives `Directory`, `l` gives `DirectoryLink { target: %l }`), mode from `%m` through `Mode::new(u16::from_str_radix(..., 8))`. The RPM inspector runs `ghost::RPM_FILE_FLAGS_FORMAT` once after its ownership query; a failed or unreadable answer leaves `ghost_paths` empty and adds a degraded reason worded like the config branch's. The config branch keeps its own run of the same query, unchanged: that costs one more `rpm -qa` per scan, and the alternative, handing one parsed run to config through `RpmState`, would rework the config branch's failure handling and tests for no change in output. Bump both constants to 37. `docs/reference/snapshot-schema.md` changes in Task 16, not here.

- [ ] **Step 4: Run** the same commands. Expected: PASS.

- [ ] **Step 5: Commit** `feat(baseline)!: read release, accounts, directories and weak dependencies from the base`.

### Task 3: One baseline input for a fleet (proposal K)

**Spec:** § 6.4; § 11.1 Aggregate row (first two sentences).

**Files:**
- Modify: `crates/core/src/aggregate/mod.rs` (`select_baseline`, `find_baseline_host_idx` replaced; `host_records` fills each record's `baseline`), `crates/core/src/aggregate/merge.rs` (`merge_rpm_sections` takes the chosen index)
- Modify: `crates/core/src/types/aggregate.rs` (`HostRecord.baseline`, `HostBaseline`)
- Modify: `crates/pipeline/src/render/audit.rs` (one row per host checked against another minor or digest)
- Test: `crates/core/tests/aggregate_merge_test.rs`, `crates/pipeline/tests/fleet_notices_test.rs`

**Interfaces:**
- Produces: `fn select_baseline_input(inputs: &[InspectionSnapshot], target: &str) -> Option<usize>` in `aggregate/mod.rs`: among inputs whose target reference is `target` and that have a `baseline`, the newest `extracted_at`, ties to the lower host name. Both the aggregate's `baseline` and the RPM baseline fields come from that index.
- Produces, in `types/aggregate.rs`: `pub struct HostBaseline { pub version_id: Option<String>, pub image_digest: String }` and `HostRecord.baseline: Option<HostBaseline>`, under schema 37 with no further bump and no `#[serde(default)]`. The merged snapshot keeps one `baseline`, and today's `HostRecord` carries no host's base release or digest, so without this field the audit renderer, which reads only the merged snapshot, has nothing to compare.

- [ ] **Step 1: Failing tests.** `baseline_from_newest_extraction`: hosts `a` (extracted `2026-12-01T10:00:00Z`, digest `sha256:old`) and `b` (`2026-12-05T10:00:00Z`, `sha256:new`), so the first host by name is the older extraction: the aggregate's `baseline.image_digest` and its `rpm.baseline_package_names` both come from `b`. `other_target_never_chosen`: a newer host with another target reference is skipped. `host_records_keep_each_base`: `aggregate_meta.hosts` holds `a` with `sha256:old` and `b` with `sha256:new`, each with its `version_id`, and a host with no `baseline` holds `None`. In `fleet_notices_test.rs`, `audit_names_hosts_checked_against_another_base`: the merged snapshot is serialized, loaded back with `InspectionSnapshot::load`, and only then rendered; the audit report names `a` with `sha256:old` and does not name `b`.
- [ ] **Step 2: Run** `cargo test -p inspectah-core --test integration baseline_from`. Expected: FAIL (`a`, the first host by name, chosen).
- [ ] **Step 3: Implement** `select_baseline_input` and route both callers through it. In `host_records`, copy each input's `baseline.release.version_id` and `baseline.image_digest` into its record while the inputs are still held, before the merge drops them. The audit row compares each `aggregate_meta.hosts[].baseline` with the merged `baseline` and names each host whose `version_id` or `image_digest` differs.
- [ ] **Step 4: Run** both crates' filters. Expected: PASS.
- [ ] **Step 5: Commit** `feat(aggregate): take a fleet's base facts from its newest extraction`.

### Task 4: `:latest` base tag and the `FROM` comment

**Spec:** § 7.1; decision 5; § 6.1 "Base unknown"; § 11.1 Base tag and Base unknown rows.

**Files:**
- Modify: `crates/core/src/baseline.rs` (`resolve_from_os_release`, `RHEL_BOOTC_MIN` and its tests go; `clamp_version` stays for Fedora)
- Modify: `crates/core/src/types/system.rs` (remove `MigrationContext`, `MigrationKind`, `target_major_version`, their tests including both `test_el8_*`)
- Modify: `crates/pipeline/src/render/containerfile.rs` (`from_lines(base, baseline, pinned)`)
- Test: `crates/core/src/baseline.rs` unit tests, `crates/pipeline/tests/smoke_render.rs`

**Interfaces:**
- Produces: `fn from_lines(base: Option<&str>, baseline: Option<&BaselineData>, base_image_overridden: bool) -> Vec<String>`.
- Consumes: `BaselineData::release_label` and `image_digest` (Task 2).

- [ ] **Step 1: Failing tests.** Table `resolve_from_os_release_tags`: RHEL 8.10, 9.4, 9.8 give `registry.redhat.io/rhel9/rhel-bootc:latest`; 10.0, 10.2 give `rhel10/rhel-bootc:latest`; CentOS Stream 9 and 10 give `centos-bootc:stream9`/`stream10`; Fedora 40 gives `fedora-bootc:41`, 44 gives `:44`. `from_comment_records_checked_release`: with a 10.2 baseline at digest `sha256:c31402d782de...`, the lines under `FROM` are the § 7.1 block (`# Checked against RHEL 10.2 (digest sha256:c31402d782de). latest moves to each`, ...). `from_comment_pinned_drops_latest_sentence`: `--base-image ...:10.2` leaves out the second sentence. `from_comment_base_unknown`: no `baseline` gives exactly `# Not checked against a base image: the scan could not read one.`
- [ ] **Step 2: Run** `cargo test -p inspectah-core --lib resolve_from` and `cargo test -p inspectah-pipeline --test integration from_comment`. Expected: FAIL.
- [ ] **Step 3: Implement.** The digest shows its first 12 hex characters. Delete the migration types; `grep -rn "MigrationContext\|MigrationKind" crates` returns nothing after.
- [ ] **Step 4: Run** the same. Expected: PASS.
- [ ] **Step 5: Commit** `feat(baseline)!: default to the latest RHEL minor and record the checked base`.

**Landing A ends.** The orchestrator lands `feat/base-facts`.

---

## Landing B: plain lines

### Task 5: `verify-base.sh`, release note and directory links

**Spec:** § 7.2 (release and directory checks, placement, both export paths), § 7.5, proposals C and H; § 11.1 Links and Both export paths rows; § 11.2 `verify-base.sh` release and link cases.

**Files:**
- Create: `crates/pipeline/src/render/verify_base.rs`
- Modify: `crates/pipeline/src/render/containerfile.rs` (remove `copy_guard`, `guard_copy_of`, `COPY_REPLACES_LINK`, `LINK_IN_IMAGE`, `link_refusal` and their call sites; `COPY verify-base.sh /tmp/verify-base.sh` before the install `RUN`, which ends `&& bash /tmp/verify-base.sh && rm /tmp/verify-base.sh`; with no install line, a `RUN` of its own at the same place)
- Modify: `crates/pipeline/src/render/configtree.rs` (a carried subtree under a base `DirectoryLink` is not staged)
- Modify: `crates/pipeline/src/render/mod.rs` and `crates/refine/src/session.rs` (`render_refine_export`): call `write_verify_base`
- Test: `crates/pipeline/tests/verify_base_test.rs` (new), `crates/pipeline/tests/verify_base_shell_test.rs` (new, stub root as `selinux_block_shell_test.rs` runs its script), `crates/refine/tests/export_contract_test.rs`

**Interfaces:**
- Produces:

```rust
pub struct VerifyBase {
    pub image: String,
    pub release_name: String,        // os-release NAME and VERSION_ID: "Red Hat Enterprise Linux 10.2"
    pub checked_distribution: String, // os-release ID
    pub checked_release: String,      // VERSION_ID
    pub digest: String,
    pub scanned_host: String,
    pub written_directories: BTreeSet<String>,
    pub account_checks: AccountChecks, // empty until Task 6
}
impl VerifyBase { pub fn from_snapshot(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Option<Self>; pub fn script(&self) -> String; }
pub fn write_verify_base(snap: &InspectionSnapshot, uploads: &VerifiedUploads, out: &Path) -> std::io::Result<()>;
pub const VERIFY_BASE: &str = "verify-base.sh";
```

  `from_snapshot` is `None` with no `baseline`. `written_directories` is the staged writes of every directory `COPY` after the install (the set `copy_guard` read), plus the unmanaged directory `COPY` destinations, each with its ancestors by `link_checked`'s walk; Task 9 adds directory command operands.
- Consumes: `StagedWrites`, `link_checked`, `BaselineData.release`.

- [ ] **Step 1: Failing tests.** In `verify_base_test.rs`:
  - `base_link_subtree_left_out_with_fixme`: a carried `/etc/foo/a.conf` with `/etc/foo` a `DirectoryLink { target: "/usr/share/foo" }` in the base: nothing under `config/etc/foo` is staged, and the Containerfile holds one FIXME naming `/etc/foo`, `/usr/share/foo` and the build-context path.
  - `real_directory_listed_not_guarded`: `/etc/myapp` a real base directory: no line in the Containerfile mentions it outside the `COPY`, and `written_directories` holds `/etc` and `/etc/myapp`.
  - `repo_dirs_listed_only_when_later_copy_writes`: `/etc/yum.repos.d` is absent from the list when only the early repository `COPY` writes it.
  - `verify_base_call_ends_install_run`: the install `RUN`'s last two commands are `bash /tmp/verify-base.sh` and `rm /tmp/verify-base.sh`, after `dnf clean all`; `COPY verify-base.sh /tmp/verify-base.sh` is the line before it.
  - `no_verify_base_without_baseline`: no file staged, no `COPY verify-base.sh`.
  - `verify_base_staged_in_both_exports`: the CLI tarball's and refine's `verify-base.sh` are byte-equal (extend the existing export parity test).

  In `verify_base_shell_test.rs`, under a stub root: the test builds `VerifyBase` with its listed paths under a temp dir, replaces `/etc/os-release` and `/usr/lib/sysusers.d/` in the script text with the temp dir's copies, and puts stub commands first on `PATH`, as `selinux_block_shell_test.rs` stubs `semanage`: `same_release_silent` (exit 0, stdout `verify-base.sh: this base has what the Containerfile relies on.`, no note); `other_minor_notes` (`VERSION_ID=10.3`: stdout holds `note: this base is`, exit 0); `other_major_notes`, `other_distribution_notes` (exit 0); `listed_link_fails` (exit 1, stderr names the directory and its `readlink`); `two_problems_both_reported` (two links: both named, `2 problem(s)`, exit 1).
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration verify_base`. Expected: FAIL (module absent).
- [ ] **Step 3: Implement** `VerifyBase` and `script()` from the § 7.2 text: header with image, release and digest; `set -euo pipefail`; `report_problem`; the release block; the `written_directories` loop; the summary. Every listed value goes through `shell_word`. Remove the guard functions and their tests.
- [ ] **Step 4: Run** the same filter and `cargo test -p inspectah-refine --test integration export`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): check the base once with verify-base.sh instead of link loops`.

### Task 6: Account plan and sysusers files

**Spec:** § 7.3 whole, § 6.2 creator join and `AccountCreator`, decisions 7, 14, 18, 19, proposals A, I, J; § 7.2 id section; § 9 rows 13.6, 13.8, 13.10, 13.5; § 11.1 Accounts table; § 11.2 id cases.

**Files:**
- Modify: `crates/pipeline/src/render/ownership.rs` (add `AccountCreator`, `AccountPlan`; remove `SystemAccount`, the plan's `create`, `declared`, `SysusersOverride`, `NumericGuard`, `guard`, `guards`, `overrides`)
- Create: `crates/pipeline/src/render/sysusers.rs`
- Modify: `crates/pipeline/src/render/containerfile.rs` (`accounts_section_lines` becomes the System Accounts section; `accounts_phase_lines` interleaves per § 7.3; remove `account_command`, `ACCOUNTS_MIRROR` and its constants, `SYSUSERS_FIELDS_AWK`, `SYSUSERS_PARSE_AWK`, `mirror_prune_command`, `OVERRIDE_AWK`, `sysusers_override_command`, `sysusers_section_lines`, `guard_commands`, `guard_comment`, `GUARD_COMMENT_*`)
- Modify: `crates/pipeline/src/render/ownership_notice.rs` (`created_accounts`, `required_accounts`, `sysusers` groups merge into one reading `AccountPlan`; `RefusedSysusersFile` row goes)
- Modify: `crates/pipeline/src/render/verify_base.rs` (id section), `crates/pipeline/src/render/mod.rs` and `crates/refine/src/session.rs` (`write_sysusers_files`)
- Test: `crates/pipeline/tests/account_plan_test.rs` (new), `crates/pipeline/tests/verify_base_shell_test.rs`, `crates/pipeline/tests/ownership_contract_test.rs` and `ownership_support/` (rewrite the account cases), `crates/pipeline/tests/landing2_render_unchanged.rs` (delete, and its `mod` line)

**Interfaces:**
- Produces, in `render/ownership.rs`:

```rust
pub enum AccountCreator { PackageSysusers { package: String }, Unknown }
pub enum AccountPlan {
    InBase,
    PackageCreates { package: String },
    CreatorNotInImage { package: String },
    Declare { id: Option<u32>, base_holder: Option<AccountName> },
    ImageDelivered,
    Provisioned { id: u32 },
    DirectoryService { id: u32 },
    Fallback { cause: FallbackCause },
}
pub fn account_creator(snap: &InspectionSnapshot, name: &AccountName, ns: Namespace) -> AccountCreator;
impl OwnershipPlan { pub fn accounts(&self) -> &BTreeMap<(Namespace, AccountName), AccountPlan>; }
```

  `Uncreatable` gains `PrimaryGroupFromPackage { group: AccountName, package: String }`. `account_creator` joins `declared_by` (still `SysusersDeclaration` until Task 7; read its file name) to `rpm.file_ownership` for `/usr/lib/sysusers.d/<file>`.
- Produces, in `render/sysusers.rs`: `pub fn sysusers_files(plan: &OwnershipPlan, scope: SnapshotScope) -> Vec<StagedSysusersFile>` with `pub struct StagedSysusersFile { pub name: String, pub step: CreationStep, pub text: String }` (not `SysusersFile`, which is the core type Task 7 removes), and `pub fn write_sysusers_files(snap: &InspectionSnapshot, uploads: &VerifiedUploads, out: &Path) -> std::io::Result<()>`.
- Produces, in `verify_base.rs`: `pub struct AccountChecks { pub sysusers_files: Vec<String>, pub numeric: Vec<NumericCheck> }`, `pub struct NumericCheck { pub database: &'static str, pub name: AccountName, pub id: u32, pub where_to_change: &'static str }`.

- [ ] **Step 1: Failing tests.** Table `account_plan_rows` in `account_plan_test.rs`, one row per kind, asserting the Containerfile, `sysusers/`, `verify-base.sh` and audit report, with the spec's fixture (`appsvc` uid 975, primary group `appgrp` gid 970; `appuser` uid and gid 1001):
  - `InBase` (`sssd` in `baseline.accounts`), `PackageCreates`, `ImageDelivered`: no `sysusers/` file, no `systemd-sysusers`, `chown` by name.
  - `CreatorNotInImage` (`appsvc` declared by `appsvc.conf` shipped by `appsvc-server`, not in the base or install set): no declaration, no `chown` of its paths, the comment `# /etc/appsvc/app.conf: owned by appsvc on the source host; appsvc comes from` / `# appsvc-server, which this image does not install.`
  - `package_owning_files_is_not_creator`: a package that only owns files under `appsvc` gives `Declare`.
  - `Declare`: `COPY sysusers/ /usr/lib/sysusers.d/` and `RUN systemd-sysusers /usr/lib/sysusers.d/00-appgrp.conf /usr/lib/sysusers.d/00-appsvc.conf` before the first repository line; `00-appsvc.conf` is the § 7.3 text ending `u appsvc 975:appgrp "appsvc" /var/lib/appsvc`; `00-appgrp.conf` ends `g appgrp 970`; both named in `verify-base.sh`'s sysusers loop.
  - `declare_base_holder_fixme`: base gives uid 975 to `other`: the file carries a FIXME naming `other`.
  - `same_named_pair_single_host`: `appsvc` uid 975, group `appsvc` gid 976: one `00-appsvc.conf`, `g appsvc 976` then `u appsvc 975:appsvc`.
  - `declare_unpinned_fleet`: `Declare { id: None }` writes `-` and no check.
  - `declared_user_has_no_shell`: no `u` line holds a shell; a local user's `useradd -s` keeps the host shell.
  - `primary_group_from_package_falls_back`: `appsvc`'s primary group `appgrp` comes from `appgrp-server` in the install set: no `sysusers/` file, files `root:root`, the § 7.3 three-line comment per path, the notice row.
  - `provisioned_numeric_check`: `appuser` with a numeric `chown`: `check_account passwd appuser 1001 "the kickstart or blueprint, and the chown lines in the Containerfile"` and the `group appgroup 1001` line; named only in a tmpfiles line: no check.
  - `var_only_directory_service_check`: a `DirectoryService` account named only in an active `migrated-var.conf` `d` line: the line writes the id, one `check_account` per id; named only in an advisory `#d` line: no check.
  - `base_unknown_declares_as_if_base_empty`: no `baseline`: `appsvc` plans `Declare`, and no `verify-base.sh` is staged.
  - `sysusers_files_in_both_exports`: the CLI tarball's and refine's `sysusers/` trees are byte-equal.
  - Fleet: `fleet_accounts_phase_order` (each local group and user created once, before the repositories, each step's local lines after that step's `systemd-sysusers` call; the Users section holds no `groupadd` or `useradd`); `fleet_local_fixed_gid_before_unpinned_group` (a local group at the next automatic system gid: its `groupadd -g` precedes the call naming the unpinned group); `fleet_unpinned_file_sorting_first_runs_in_later_call` (`00-aagrp.conf` with `g aagrp -`, `00-bbgrp.conf` with `g bbgrp 982`: `00-bbgrp.conf` named in an earlier call, no call names both); `fleet_same_named_pair_two_files` (`g` in `00-<name>.conf`, `u` in `01-<name>.conf`, each in its step's call).

  In `verify_base_shell_test.rs`, stub `getent` with a settable exit status: `sysusers_id_held_by_other_name` (exit 1, names `sysusers/00-appsvc.conf`); `account_at_other_id` (exit 1); `expected_binding` (exit 0); `name_and_id_absent` (exit 0); `dash_id_not_checked`; `numeric_chown_id_held` (exit 1); `var_only_directory_id_held` (exit 1) and `var_only_account_absent` (exit 0); `getent_status_1_fails` and `getent_status_3_fails` (exit 1, says the lookup failed).
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration account_plan`. Expected: FAIL.
- [ ] **Step 3: Implement.** Decision order exactly as § 7.3: `InBase`; then a non-`Unknown` creator gives `PackageCreates` when its package is in `baseline.packages` or the install set, else `CreatorNotInImage`; then today's local and directory-service arms; then `Declare`, or `Fallback(PrimaryGroupFromPackage)` when the primary group plans as `PackageCreates`. Single host: one `systemd-sysusers` call naming every file. Fleet: one call per `CreationStep::ORDER` step that has declarations, local lines interleaved. The id section text is § 7.2's verbatim, with the lists from `AccountChecks`.
- [ ] **Step 4: Run** the filter, `ownership_contract`, `users_render` and `fleet`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): declare only accounts nothing creates, in one sysusers file each`.

### Task 7: Schema removals under 37

**Spec:** § 6.5 Removed table and the `declared_by` paragraph; decision 16; § 11.1 Schema row (round-trip) and Aggregate row (`declared_by` votes).

**Files:**
- Modify: `crates/core/src/types/ownership.rs`, `crates/collect/src/accounts.rs`, `crates/core/src/accounts.rs`, `crates/core/src/aggregate/ownership.rs` (`declaration_key`), `crates/pipeline/src/render/ownership.rs` (`account_creator` reads the string), `crates/pipeline/src/render/audit.rs`, every test builder setting `shell` or `SysusersDeclaration`
- Test: `crates/core/tests/ownership_serde_test.rs`, `crates/core/tests/aggregate_merge_test.rs`, `crates/collect/src/accounts.rs` unit tests

**Interfaces:**
- Produces: `HostUser { uid, primary_group, home, source, declared_by: Option<String> }`, `HostGroup { gid, source, declared_by: Option<String> }`. `declaration_key(declared: Option<&str>) -> (bool, String)`.

- [ ] **Step 1: Failing tests.** `declared_by_round_trips_as_file_name`: a 37 snapshot with `"declared_by": "sssd.conf"` and no `shell` loads and re-serializes equal. Aggregate table `declared_by_votes`: more prevalent file name wins; tie to the first file name; a declaration beats none on a tie; none wins when more hosts have none; a host outside the pinned id's holders casts no vote; two hosts whose files differ only in declared id count together.
- [ ] **Step 2: Run** `cargo test -p inspectah-core --test integration declared_by`. Expected: FAIL.
- [ ] **Step 3: Implement** the removals; `grep -rn "SysusersId\|SysusersFileName\|SysusersDeclaration\|\.shell\b" crates --include='*.rs'` holds only users-section `shell` reads after.
- [ ] **Step 4: Run** core, collect and pipeline filters `ownership`, `declared_by`, `accounts`. Expected: PASS.
- [ ] **Step 5: Commit** `refactor(ownership)!: keep only the declaring file name for an account`.

### Task 8: Directory modes through export and build

**Spec:** § 7.4 first two bullets; § 9 row "§ 5.2 Directories stay 0755"; § 7.11 second bullet; § 11.1 Directory modes row.

**Files:**
- Modify: `crates/pipeline/src/render/configtree.rs` (a staged directory's mode set after its children are written), `crates/pipeline/src/render/tarball.rs` (`create_tarball`: directory members carry the staged mode, setgid included; a walk error is returned naming the path)
- Modify: `crates/pipeline/src/build/extract.rs` (record each directory member's header mode; apply after every member, deepest first; keep the confinement checks)
- Modify: `crates/refine/src/session.rs` (`extract_payload_dirs_with_budget`: the same for directories it makes)
- Test: `crates/pipeline/tests/directory_mode_export_test.rs` (new), `crates/cli/tests/` export case for refine's download, `crates/pipeline/src/build/extract.rs` unit tests

**Interfaces:**
- Produces: `create_tarball` returns `Err(RenderError::Unreadable { path })` (add the variant) on any walk error.

- [ ] **Step 1: Failing tests.** `directory_modes_survive_export_and_build`: for `0700`, `0750` and `02775` staged directories each holding a file, the CLI tarball and refine's download carry each directory member at that mode, and `inspectah build`'s extraction leaves each directory at that mode with its file inside. `unsearchable_directory_stops_export` (skip when run as root): a `0000` staged directory makes the export fail with an error naming the path.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration directory_mode`. Expected: FAIL (`0755` members).
- [ ] **Step 3: Implement.** Extraction makes directories writable during extraction and applies recorded modes in reverse path-depth order at the end.
- [ ] **Step 4: Run** the same and `cargo test -p inspectah-pipeline --lib extract`. Expected: PASS.
- [ ] **Step 5: Commit** `fix(export): keep directory modes through the tarball and build extraction`.

### Task 9: Directory plan and directory commands

**Spec:** § 7.4 whole except the Ownership `RUN`, proposal B, decisions 13 and 17; § 7.2 check 1 (operands); § 7.11 third bullet; § 11.1 Ownership table directory rows and Links row (operands); § 11.2 "Link before directory commands".

**Depends on:** Task 1's gate.

**Files:**
- Modify: `crates/pipeline/src/render/ownership.rs` (add `Metadata`, `DirectoryPlan`, `FirstLayer`; remove `DirectoryHolder`, most of `FirstLayerCause` (keep `LateAccount` as a row cause), `BlockDirectory`, `BlockEntry`, `DirectoryBlock`, `directory_block`, most of `Holders`; keep `EarlyCopies`, `early_copy_makes`, `block_account`, `BlockAccount`)
- Modify: `crates/pipeline/src/render/containerfile.rs` (remove `block_entry_command`, `directory_section_lines`, `DIRECTORY_COMMENT`, `ANCESTOR_DIRECTORY_MODE`; keep `DIRECTORY_MODE_PREFIX`; install `RUN` tail after the `verify-base.sh` call; one early `RUN` before the first repository or key `COPY`)
- Modify: `crates/collect/src/inspectors/rpm/modules.rs` (`parse_rpm_va` keeps directory entries flagged `U`, `G` or `M`, if it drops them today)
- Modify: `crates/pipeline/src/render/verify_base.rs` (add every directory-command operand and the unmanaged link-only `mkdir -p` operands, with ancestors)
- Test: `crates/pipeline/tests/ownership_contract_test.rs` (directory rows), `crates/pipeline/tests/verify_base_shell_test.rs`, `crates/collect/tests/` rpm-va case

**Interfaces:**
- Produces:

```rust
pub struct Metadata { pub owner: AccountRef, pub group: AccountRef, pub mode: Mode }
pub struct DirectoryPlan { pub final_metadata: Metadata, pub first_layer: FirstLayer }
pub enum FirstLayer {
    AlreadyRight,
    MakeBeforeEarlyCopy { package_differs: Option<String> },
    FixAfterInstall { package: String },
    MakeAfterInstall,
    InBase { host_differs: Option<Metadata> },
}
impl OwnershipPlan { pub fn directories(&self) -> &BTreeMap<Destination, DirectoryPlan>; }
```

  Comparison against the base and packages is by id (`AccountRef::id`); an `InBase` `final_metadata` names its accounts from `baseline.accounts`, `Unnamed` when absent. "Needs making": `final_metadata` is not `root:root 0755`, or an ancestor's `final_metadata` has the setgid bit.
- Consumes: `AccountPlan` (Task 6) for subjects; `block_account` rules for commands that run before an account exists.

- [ ] **Step 1: Failing tests** (Ownership table, directory rows, each asserting absence of neighbours' lines):
  - `package_dir_matching_root_owned_renders_nothing`.
  - `package_dir_differs_fixed_in_install_run`: `rpm_va` flags `M` on `/etc/nginx/conf.d`, final `root:root 0700`: the install `RUN` ends `&& chown root:root /etc/nginx/conf.d && chmod 00700 /etc/nginx/conf.d`.
  - `unheld_0700_dir_made_after_install`: `/opt/app` `root:root 0700` holding one file by file-form `COPY`, and a second holding only links: `install -d -o root -g root -m 00700` for each in the install `RUN`.
  - `parent_made_before_account_child`: `install -d -o root -g root -m 00700 /opt/app && install -d -o appsvc -g appgrp -m 00750 /opt/app/data`, in that order.
  - `ghost_dir_made`: a `%ghost` `0750` directory gets `install -d`.
  - `early_copy_dir_made_before_copy`: a key into `/opt/vendor/keys`, `/opt/vendor` `root:root 0700` shipped at that metadata by an installed package: `RUN install -d -o root -g root -m 00700 /opt/vendor` directly before that `COPY`, nothing for it in the install `RUN`; with the package shipping it at `0755`: the same early `RUN`, and `chown root:root /opt/vendor && chmod 00700 /opt/vendor` at the end of the install `RUN`.
  - `setgid_package_dir_cleared`: a package directory at `2770` whose final mode is `0700`: `chown root:root`, then `chmod 00700`.
  - `made_under_a_setgid_parent` (kept name): package `/opt/shared` `root:appgrp 02775`; `/opt/shared/priv` `root:root 0750`; `/opt/shared/a` `0755` above `/opt/shared/a/b` `0700`; `/opt/shared/links` `0755` with only links: the install `RUN` writes `install -d -o root -g root -m 00750 /opt/shared/priv`, `-m 00755 /opt/shared/a` before `-m 00700 /opt/shared/a/b`, and `-m 00755 /opt/shared/links` before the unmanaged `mkdir -p`; the same tree under a `0755` parent writes no line for `/opt/shared/a` or `/opt/shared/links`.
  - `no_install_line_directory_run`: no packages: the same lines in one `RUN` before the first `COPY`, opened by the `verify-base.sh` call.
  - `image_delivered_single_host_install_d`: an `ImageDelivered` owner of an `install -d` directory is written by the Users section's fixed uid and gid; with no fixed uid, `root` and the `LateAccount` row. In a fleet, by name.
  - `package_account_before_early_copy_is_root`: a `PackageCreates` owner named by a `MakeBeforeEarlyCopy` command is written `root`, with its row.
  - `every_directory_command_names_both_subjects` over every ownership fixture: each `install -d` has `-o` and `-g`, each mode five digits.
  - `install_d_operands_listed`: each operand and its ancestors up to the carried root are in `written_directories`; a link-only directory below a package directory with no `COPY` into either: both listed.

  Stub root (as Task 5): `package_link_stops_before_directory_commands`: a package-created link at an ancestor of an `install -d` operand no `COPY` writes; the test runs the install `RUN`'s chain from `bash /tmp/verify-base.sh` on, with stub `install`, `chown` and `chmod` first on `PATH`: it exits 1 at `verify-base.sh`, naming the link, and the stubs record no call.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration ownership_contract`. Expected: FAIL.
- [ ] **Step 3: Implement** the first-writer order of § 7.4 (base, early `COPY` via `early_copy_makes`, an installed package that ships it other than as `%ghost`, otherwise inspectah) and the five `FirstLayer` arms. With no `rpm_va`, a package's directory matches and the audit says ownership was not compared.
- [ ] **Step 4: Run** the same and `verify_base`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): make carried directories in the layer that first holds them`.

### Task 10: Ownership `RUN` and file lines

**Spec:** § 7.4 `FileLine`, Rendered paragraph, `InBase` comment, gate B paragraph; decision 14 comment; § 11.1 Ownership table file rows and directory `chown` rows.

**Files:**
- Modify: `crates/pipeline/src/render/ownership.rs` (`FileLine`), `crates/pipeline/src/render/containerfile.rs` (`ownership_section_lines` becomes the § 7.4 `chown` chain; `link_checked` stays only as the walk feeding `verify-base.sh`)
- Modify: `crates/pipeline/src/render/audit.rs` ("Carried File Ownership" rows state each first writer)
- Test: `crates/pipeline/tests/ownership_contract_test.rs`

**Interfaces:**
- Produces: `pub struct FileLine { pub chown: Option<(Subject, Subject)>, pub chmod: Option<Mode> }` and `OwnershipPlan::files(&self) -> &BTreeMap<Destination, FileLine>`.

- [ ] **Step 1: Failing tests.** `owned_dir_chowned_after_copy`: `/etc/sssd` `root:sssd 0750` matching its package: the Ownership section is exactly the § 7.10 after block (`RUN chown root:sssd /etc/sssd`). Files: `root_setuid_file_chmod_only` (root-owned `4755`: `chmod 4755`, no `chown`); `root_0040_file_chmod_only`; `account_0640_file_chown_only` (`chown -h appsvc:appsvc`, no `chmod`); `account_setuid_file_chown_then_chmod`. `in_base_dir_differs_comment`: `/etc/sudoers.d` `0700` on the host and `0750` in the base: one comment naming both modes and no command. `creator_not_in_image_comment_no_chown`.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration ownership_contract`. Expected: FAIL.
- [ ] **Step 3: Implement** the chain in one `RUN` after the last `COPY` of carried content and after the Users section: directories whose final owner is not `root:root`, then each file's `chown -h`, then its `chmod`.
- [ ] **Step 4: Run** the same. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): restore carried owners with one plain chown chain`.

### Task 11: Plain unit state in one `RUN`, weak dependencies

**Spec:** § 7.6, decision 9; § 11.1 Unit state and Weak dependencies rows.

**Files:**
- Modify: `crates/pipeline/src/render/unit_plan.rs` (step 3 and step 5's `BaselineUnavailable` branch of `classify_service_presence` become plain; remove `PresenceDecision`'s guarded outcome, `GUARDED_COMMANDS_COMMENT`, `guarded_command`, the `possible` set and the `guard` accessors; `trigger_presence` keeps its declines); one `RUN` for the section in today's order
- Modify: `crates/pipeline/src/render/containerfile.rs` (`packages_section_lines`: the weak-dependency comment when `installs_weak_deps` is false)
- Test: `crates/pipeline/tests/unit_plan_test.rs`

- [ ] **Step 1: Failing tests.** `dependency_unit_renders_plain`: a unit whose package is only a dependency is in the `systemctl enable --` list, and the file holds no `[ -e`. `unit_state_one_run`: the § 7.6 block, one `RUN` joined by `&&`, `set-default`, `enable`, `disable`, `mask` in that order. `excluded_package_still_declines`. `weak_deps_off_comment` and `weak_deps_on_no_comment`.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration unit_plan`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same. Expected: PASS.
- [ ] **Step 5: Commit** `feat(render): write unit state plain in one RUN`.

### Task 12: `semanage` on the install line, tuned in one `RUN`

**Spec:** § 7.7 first bullet; § 7.8 tuned row; § 11.1 SELinux row, first sentence only. The rest of § 7.7 is the SELinux plan's.

**Files:**
- Modify: `crates/pipeline/src/render/selinux.rs` (add `selinux_needs_semanage`; remove `INSTALL_PRECONDITION`), `crates/pipeline/src/render/containerfile.rs` (`packages_section_lines` adds `policycoreutils-python-utils` with a one-line comment; `selinux_section_lines` drops the precondition; `kernel_boot_section_lines` joins the two tuned `echo` lines)
- Test: `crates/pipeline/tests/selinux_install_line_test.rs` (new)

**Interfaces:**
- Produces: `pub fn selinux_needs_semanage(snap: &InspectionSnapshot) -> bool` in `render/selinux.rs`: true when a rendered fcontext command or included, rendering port label exists. The SELinux plan widens its body; callers do not change. `pub fn base_lacks_package(snap: &InspectionSnapshot, name: &str) -> bool`: true when `baseline` is absent or its packages lack `name`.

- [ ] **Step 1: Failing tests.** Table `semanage_install_line`: base has `policycoreutils-python-utils` (10.2): absent from every `dnf install`; base lacks it (9.8): on the main install line with its comment, and no second `RUN dnf install`; base unknown: on the main line; no `semanage` need: absent. `tuned_one_run`: one `RUN` with both `echo`s joined by `&&`.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration semanage_install_line`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same and `selinux`. Expected: PASS.
- [ ] **Step 5: Commit** `fix(render): install semanage only when the base lacks it`.

### Task 13: `/var` provisioning filters

**Spec:** § 7.9, proposal G; § 11.1 `/var` row.

**Files:**
- Modify: `crates/pipeline/src/render/var_dirs.rs` (`effective_var_backing` callers drop paths under `/var/cache` and `/var/lib/dnf`, and the install `RUN`'s removed paths; name the list as one constant shared with the cleanup line)
- Test: `crates/pipeline/tests/var_backing_export_test.rs`

**Interfaces:**
- Produces: `pub const BUILD_REMOVED_VAR_PATHS: &[&str]` holding `/var/log/dnf*`, `/var/log/hawkey.log`, `/var/log/rhsm` as globs, read by both the install cleanup and the filter.

- [ ] **Step 1: Failing test** `var_conf_drops_caches_and_build_removed`: `/var/cache/man/en`, `/var/lib/dnf/repos` and `/var/log/rhsm` are absent from `migrated-var.conf`; `/var/lib/myapp` stays, including when its base tmpfiles line is overridden by a carried same-named `/etc/tmpfiles.d` file.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration var_conf_drops`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same and `var_backing`. Expected: PASS.
- [ ] **Step 5: Commit** `fix(render): leave caches and dnf state out of /var provisioning`.

### Task 14: Gate B golden and the no-guard invariant

**Spec:** § 11.1 Gate B golden, No-guard invariant, Both export paths; § 7.10.

**Files:**
- Create: `testdata/fixtures/gate-b/rhel10-single.json`: the gate B RHEL 10.2 single-host snapshot, which the orchestrator supplies at dispatch, at schema 37, trimmed to the sections the Containerfile reads, with `baseline` filled from Task 1's `rhel-10.2` reads and digest `sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870`. Keep it under 500 KB. `scripts/check-sensitive-tarballs.sh` reads only archives: given the raw JSON it fails as an unreadable tarball, and its `--staged` and `--tracked` modes skip a `.json` file. So package the fixture for the check and run it on the archive, in a temporary directory nothing commits: `cp testdata/fixtures/gate-b/rhel10-single.json "$tmp/inspection-snapshot.json" && tar -czf "$tmp/gate-b.tar.gz" -C "$tmp" inspection-snapshot.json && scripts/check-sensitive-tarballs.sh "$tmp/gate-b.tar.gz"`, with `tmp=$(mktemp -d)`. Expected: exit 0. Remove `$tmp` after.
- Create: `crates/pipeline/tests/gate_b_golden_test.rs`, `crates/pipeline/tests/no_guard_invariant_test.rs`
- Modify: `crates/pipeline/tests/main.rs`

- [ ] **Step 1: Tests.** `gate_b_containerfile` (`insta::assert_snapshot!` of the whole Containerfile), `gate_b_verify_base` (whole script). Review the accepted snapshot against § 7.10: no account, directory or sysusers block, no link loop, `COPY verify-base.sh` before the install `RUN`, the Ownership section `RUN chown root:sssd /etc/sssd`, one unit-state `RUN`, one tuned `RUN`, no `policycoreutils-python-utils` install. The SELinux section is still today's apart from the precondition; the SELinux plan re-records it. `no_guard_invariant` over every fixture under `testdata/fixtures` that renders, image-delivered users included: no `[ -L`, `[ -e`, `awk`, `RUN for `, and no `getent` outside `group_lines`; a `proptest` over generated snapshots checks the same. Each fixture also checks a positive command inventory (its expected `dnf install`, `COPY` and `systemctl` lines), so a renderer that drops lines fails.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration -- gate_b no_guard`, review and accept with `cargo insta review`.
- [ ] **Step 3: Commit** `test(render): pin the gate B Containerfile and the no-guard invariant`.

**Landing B ends.** The orchestrator lands `feat/containerfile-plain-lines`.

---

## After the landings

### Task 15: Real-host validation

**Spec:** § 11.2 "Real base, no build" and "Real build and boot"; the setgid measurement.

Hosts: the rhel9 (9.8) and rhel10 (10.2) test VMs, reverted to their clean snapshots before use and after any step that turns one into a bootc host (`process-docs/skills/real-host-validation-runs.md`). Build `inspectah` from `main` after Landing B. Record every command and its output.

- [ ] **Step 1: Real base, no build.** With `podman run --network none` in `rhel9/rhel-bootc:latest` and `rhel10/rhel-bootc:latest`: run the gate B `verify-base.sh` (note, pass); a planted link at `/etc/myapp` (fail naming it); the id section from Task 6's fixture against the base's accounts, both directions; `systemd-sysusers` on a rendered `00-appsvc.conf` gives `appsvc` the shell `/usr/sbin/nologin`; the fleet fixtures' rendered accounts phase gives every pinned account its id; the setgid fixture's install `RUN` directory commands under a `root:appgrp 02775` `/opt/shared` leave every made directory group `root` with no setgid bit.
- [ ] **Step 2: Real build and boot.** On each VM after `driftify --profile standard`: scan, build, `bootc container lint`, `bootc install to-existing-root`, boot. Check: no guard output in the build log; `/etc/sssd` and an `install -d` directory deploy at their planned owner and mode; a `00-<name>.conf` account deploys at its id with no conflict line in `journalctl -u systemd-sysusers`. Then the ownership fixture (`appsvc`, `appgrp`, the setuid helper, a `0700` `/opt` application directory, a key copied before the packages under a `0700` `/opt/vendor`) end to end, built once with `podman build` and once with `inspectah build`.
- [ ] **Step 3: Gate B export.** Re-run the gate B single-host export on the 10.2 VM with this `main` and `podman build` it as root; record line count, layer count and the `verify-base.sh` output against § 7.10's targets (the SELinux section is the SELinux plan's).
- [ ] **Step 4: composefs.** Once, install the 10.2 image with `bootc install to-disk --composefs-backend` and record `stat` of `/etc/sssd`, confirming § 3's last-wins row.
- [ ] **Step 5: Report.** Any failure is fixed in a new worktree dispatch before Task 16, with a test that pins it.

### Task 16: User docs

**Spec:** § 12 first two bullets, proposal E.

**Files:**
- Create: `docs/how-to/update-size-and-rechunking.md` (§ 12 first bullet, every listed point; example stages for the reader to adapt)
- Modify: `docs/how-to/build-bootc-image.md` (`verify-base.sh`, the `sysusers/` directory, the shell a declared account gets, § 7.11's limitations, "Stating an account's id" with a `00-<name>.conf` file and adding it to the `systemd-sysusers` line), `docs/reference/output-artifacts.md` (`verify-base.sh`, `sysusers/`), `docs/reference/cli.md` and `docs/getting-started.md` (default tag `:latest`, sample output), `docs/how-to/ci-integration.md` (pin a minor with `--base-image`), `docs/how-to/index.md` (link the new page), `docs/reference/snapshot-schema.md` (schema 37 version paragraph and the new and removed fields, `aggregate_meta.hosts[].baseline` included)

- [ ] **Step 1:** Write the pages. No em dashes, not "shape", not "immutable".
- [ ] **Step 2:** `grep -nP '\x{2014}' <each file>` (the em dash) returns nothing new.
- [ ] **Step 3: Commit** (docs-only) `docs: explain verify-base.sh, sysusers files and rechunking`.

### Task 17: CHANGELOG and skills

**Spec:** § 12 CHANGELOG bullet, less its SELinux one-`RUN` entry (the SELinux plan's); § 9 skills list.

**Files:**
- Modify: `CHANGELOG.md` `## [Unreleased]`, per `process-docs/changelog-policy.md` (labels under Changed with `Breaking:`, 80 words each at most):
  - Changed, `**Breaking: snapshot schema 37**`: the snapshot records the base image's release, accounts and directories and the host's `%ghost` paths, and drops the sysusers id, file-name and account shell fields; a system account the image declares gets `/usr/sbin/nologin`; re-scan.
  - Changed, `**Breaking: default base image**`: `:latest` for the host's major release.
  - Changed: the Containerfile drops its account, sysusers, directory, link-check and id-guard blocks and checks the base once with `verify-base.sh`; unit-state commands are written plain; `policycoreutils-python-utils` is installed only when the base lacks it; `migrated-var.conf` leaves out caches and dnf state.
  - Fixed: directory modes survive the export tarball and `inspectah build`, and an export stops on a path it cannot read.
- Modify: `process-docs/skills/carried-file-ownership.md` (every-layer rule, `DirectoryPlan`, `FirstLayer`, directory modes staged, `install -d` measurement), `bootc-base-groups-and-users.md` (`AccountPlan`, sysusers files, decision 7), `service-omission-model.md` (no guarded tier), `export-paths-stage-different-trees.md` (two new staged files), `snapshot-schema-versioning.md` (37 and why), `codebase-layout.md` (`verify_base.rs`, `sysusers.rs`), `index.md` if a skill is added

- [ ] **Step 1:** Write the entries and skill edits.
- [ ] **Step 2: Commit** (docs-only) `docs: record the Containerfile simplification in the changelog and skills`.

### Task 18: Move the spec to implemented

- [ ] **Step 1:** `git mv` the spec from `process-docs/specs/proposed/` to `process-docs/specs/implemented/`; set its Status to implemented with the landing commits; replace `in this directory` in the SELinux spec's Inputs row with the new path; a recursive grep of `process-docs` and `docs` for the old proposed path returns nothing.
- [ ] **Step 2:** Add this plan's marker and a row to `process-docs/plans/README.md`, in the existing marker form.
- [ ] **Step 3: Commit** (docs-only) `docs(specs): move the Containerfile simplification spec to implemented`.

---

## Backlog items

Read in the project's open backlog on 2026-12-05. The backlog is kept outside this repository; Task 18's report says which closed.

| Item | Still right | This plan |
|---|---|---|
| `inspectah-selinux-precondition-installs-a-package-the-rhel-10-base-already-has` | Yes: `INSTALL_PRECONDITION` is still unconditional | **Closes** (Task 12) |
| `inspectah-selinux-section-reads-nothing-like-a-hand-written-containerfile` | Partly: the guards moved into the script on 2026-12-04 | Closed by the SELinux plan, with this one |
| `inspectah-storage-ownership-rows-report-var-directories-the-image-already-reproduces` | Yes | Changes (Task 10 compares with the creator for the export); stays open for refine's Storage rows |
| `inspectah-var-provisioning-is-dominated-by-stock-directories` | Yes | Changes (Task 13); stock directories the base also creates keep their lines; stays open |
| `inspectah-containerfile-operator-instruction-vocabulary` | Yes | Changes item 1 (`verify-base.sh` messages, no `FIXME:` at build time); items 2 to 7 stay open |
| `inspectah-systemd-unit-advisory-sentences-read-as-containerfile-comments-with-no-stated-action` | Yes | Leaves (removes only the guarded-commands comment) |
| `inspectah-etc-systemd-user-has-no-symlink-rule` | Yes, unmeasured | Leaves; Task 1's `paths.tsv` shows whether the base holds `/etc/systemd/user` |
