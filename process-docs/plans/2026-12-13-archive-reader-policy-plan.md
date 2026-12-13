# Archive Reader Policy Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Every code task is test-first: write the failing test the task names, run it and see it fail for the stated reason, then implement.

**Goal:** inspectah reads its own tarballs through one streaming reader with one set of limits, one top-directory rule and one link rule, so build, refine and aggregate accept and refuse the same archives, and inspectah never writes an archive it will refuse to read.

**Architecture:** a new module `crates/pipeline/src/archive/` holds the confinement primitives (moved from `build/extract.rs`), `ArchiveLimits`, `ArchiveError`, and three entry points: `read_archive` (stream every member once, checked, to a visitor), `extract` (write the accepted members under a `&StagingDir`) and `read_snapshot` (stream the archive, keep the snapshot). The five production readers call them: build extract, refine load, refine export, aggregate snapshot, aggregate payloads. The tarball writer checks the same limits while it packs.

**Tech Stack:** Rust (`tar` 0.4.45, `flate2`, `thiserror`), test archives built in-test with `tar::Builder`.

**Design:** the archive reader options brief of 2026-12-13 (kept outside this repository), Option B with the B-small limits. The decisions below are the approved direction; the brief holds the alternatives. Line numbers were read at `30ccd18b`; the symbol name is the identifier.

## Decisions

All (Mark Russell, 2026-12-13).

1. **One reader.** Every production read of an inspectah tarball goes through `inspectah_pipeline::archive`. `list_tarball_entries` has test callers only, so it is deleted and its tests use `read_archive`.
2. **Links.** A link member is legal only below `unmanaged/` and `base-links/` (under the top directory). There it keeps the host's target, absolute or relative, and is written as-is and never followed. A link anywhere else is refused, whatever its target. This extends the 2026-11-09 link decision to build.
3. **One top-directory rule.** Exactly one top-level directory; every member sits under it. Top-level members named `._*` or `.DS_Store` are skipped (macOS repacks). AppleDouble files deeper in the tree are ordinary members and are not handled.
4. **Limits (B-small), no operator flag.** 590 MiB decompressed stream (`512 MiB + 10,000 × 8 KiB`, today's `MAX_STREAM_SIZE`), 10,000 members, 256 MiB per member. The snapshot is a member, so its cap is the member cap. Refine load's separate 512 MiB summed-size check goes: the stream limit bounds the same bytes.
5. **Over a limit, fail** with an error that names the limit and the member. Nothing is withheld to fit. This applies to the writer as well: a scan, aggregate or export that would exceed a limit fails.
6. **Refine maps every archive refusal to `ArchiveSafety` (400).**
7. **Refine's RPM upload cap is 256 MiB**, the member limit, so a refined export always loads back.
8. **Duplicates are refused by every reader.** One rule, `SeenPaths`: a repeated directory member is allowed (nothing is replaced), any other repeat or a type change is refused.
9. **One snapshot.** Exactly one `inspection-snapshot.json`, a regular member directly under the top directory. A second one is a duplicate; a link there is outside the link zones; a directory there, or none, is refused.
10. **Build follows Task 1's outcome** on whether podman follows a link in a `COPY` source. If it does, build refuses the links a `COPY` reaches that way (Task 7, contingent part).

## Landings

| Landing | Tasks | Branch | Lands |
|---|---|---|---|
| Real host, podman links | 1 | none | report only; gates Task 7 |
| A, one reader | 2 to 6 | `feat/archive-reader` | after Task 6 |
| B, build | 7 | `feat/build-archive-reader` | after Landing A and Task 1 |
| Real host, end to end | 8 | none (runs `main` after Landing B) | report, plus fixes it finds |
| Docs | 9 | shared checkout, docs-only commits | after Task 8 |

Task 1 runs as its own dispatch with the VM skill, in parallel with Landing A.

## Global Constraints

- **No compatibility code** (Mark Russell, 2026-11-20). No fallback to the old prefix rules, no acceptance of root-level snapshots, no load hints.
- **Error text** names the tarball's file name (not its directory), the member, and the rule or limit: `scan-web01.tar.gz is not an inspectah tarball: subscription/entitlement is a symbolic link; links are only accepted under unmanaged/ and base-links/`, `scan-web01.tar.gz exceeds the 590 MiB decompressed limit (at unmanaged/opt/big.bin)`. Member paths are archive-controlled: write them with control characters escaped (`str::escape_debug` on the lossy string).
- **Fixtures from real scans are never committed.** Task 2's corpus test reads a directory named by `INSPECTAH_REAL_TARBALLS`, outside the repository, and is `#[ignore]`d. Committed tests build their archives in-test with synthetic names and contents.
- **Worktree discipline** (code tasks): work only in the worktree the orchestrator names. Before each Cargo command or `git commit`, unset `CARGO_TARGET_DIR` in the same shell. Iterate with `cargo test -p <crate> --lib <filter>` or `cargo test -p <crate> --test integration <filter>`; a new integration test file is declared in that crate's `tests/main.rs`. Do not run fmt, clippy or the workspace suite separately: the pre-commit hook runs all three and refuses while a non-docs file is unstaged or untracked. Commit with `git add <paths>` and `git commit -F <file>`; report the hook's per-gate lines. Never `--no-verify`.
- **Docs task** (9) runs in the shared checkout, touches only paths in `.githooks/docs-only-paths`, `git add`s any new file, then `git commit --only <paths> -F <file>`.
- **Commits:** `type(scope): description`, imperative, body says why, one trailer `Assisted-by: <tool> (<model>)`, never `Co-Authored-By:`. No person or reviewer names in commits, comments or docs.
- **Rendered and error text** follows the voice rules: no em dashes, not "shape", not "immutable".

## Review Focus

1. **A fixed-name read that meets a link.** `Containerfile`, `subscription/*` and `inspection-snapshot.json` can never be links after extraction or in a streamed read. Tasks 2 and 7, `link_outside_zones_is_refused` (table over those names) and `subscription_link_is_refused_before_podman`.
2. **A limit that a crafted header slips past.** A PAX `size` override, a GNU long-name record past the stream budget, and a sparse member are each refused. Task 2, `limits_table`.
3. **Two readers that disagree.** One crafted archive per refusal rule gives the same refusal from build, refine load, refine export and aggregate. Task 7, `every_reader_refuses_alike`.
4. **A write outside the staging root.** `extract` takes `&StagingDir` only; build's `--keep-context` extracts to staging and renames. Task 7, `keep_context_extracts_through_staging`.
5. **A writer that produces what the reader refuses.** Task 3, `writer_refuses_what_the_reader_refuses`.

---

## File structure

| File | Responsibility |
|---|---|
| `crates/pipeline/src/archive/mod.rs` (new) | `ArchiveLimits`, `ArchiveError`, `LimitKind`, `Member`, `read_archive`, `extract`, `read_snapshot`, the top-directory and link-zone rules (Task 2) |
| `crates/pipeline/src/archive/confine.rs` (new) | `EntryKind`, `ArchiveViolation`, `ConfinedRel`, `confined_rel`, `confined_path`, `is_single_normal_component`, `create_confined_dir`, `SeenPaths`, `BudgetReader`, `BudgetProbe`, `DeferredDirectoryModes`, moved from `build/extract.rs` (Task 2) |
| `crates/pipeline/src/build/extract.rs` | Deleted (Task 7). Its importers move to `crate::archive` in Task 2 |
| `crates/pipeline/src/staging.rs` | `StagingDir::new_in`, `StagingDir::keep` (Task 7) |
| `crates/pipeline/src/render/tarball.rs` | Limit checks in `create_tarball`; `list_tarball_entries` goes (Tasks 2, 3) |
| `crates/pipeline/src/build/mod.rs` | Build extracts with `archive::extract`; `--keep-context` through staging; contingent `COPY` source check (Task 7) |
| `crates/refine/src/tarball.rs` | `from_tarball` on `read_snapshot`; `extract_safe*`, `flatten_if_needed`, the file `read_snapshot` and the size constants go (Task 4) |
| `crates/refine/src/session.rs` | `extract_payload_dirs_with_budget` on `read_archive`; `archive_violation` maps to `ArchiveSafety`; `write_aggregate_variants` sanitizes I/O text (Task 5) |
| `crates/web/src/lib.rs` | `UPLOAD_LIMIT_BYTES` from the member limit (Task 3) |
| `crates/cli/src/commands/aggregate.rs` | `load_snapshot_from_tarball` on `read_snapshot` (Task 6) |
| `crates/pipeline/src/fleet_payloads.rs` | `read_entries` on `read_archive`; `INPUT_STREAM_BUDGET` goes (Task 6) |
| `testdata/e2e-fixture.tar.gz`, `tests/e2e/fixtures/factor-topology/*.tar.gz` | Repacked under one top directory (Task 4) |

---

### Task 1: Does podman follow a link in a `COPY` source?

Real-host task, no Rust, its own dispatch. Follow `process-docs/skills/real-host-validation-runs.md`: revert the rhel9 test VM to its clean snapshot first; record every command and its output. Linux podman on RHEL 9, run as root and again as an unprivileged user.

- [ ] **Step 1: Set up.** On the VM, write a token to `/tmp/inspectah-link-probe/secret` (a path no base image holds). Make a build context with `Containerfile` (`FROM` any small base the VM can pull, such as `ubi9/ubi-minimal`) and:
  - `unmanaged/abs-file -> /tmp/inspectah-link-probe/secret`
  - `unmanaged/abs-dir -> /tmp/inspectah-link-probe`
  - `unmanaged/rel-out -> ../../../../../tmp/inspectah-link-probe/secret`
  - `unmanaged/opt/myapp/lib -> /usr/lib64/myapp` (the driftify standard profile link)
- [ ] **Step 2: Four cases,** one `COPY` each, one build per case:
  - (a) link as the source: `COPY unmanaged/abs-file /probe-a`
  - (b) link inside a copied directory, as inspectah's Containerfile copies: `COPY unmanaged/ /probe-b/`
  - (c) link as a component of the source: `COPY unmanaged/abs-dir/secret /probe-c`
  - (d) relative link leaving the context: `COPY unmanaged/rel-out /probe-d`
- [ ] **Step 3: Read the result.** For each built image, `podman run --rm <image> sh -c 'ls -l /probe-*; cat /probe-a /probe-c /probe-d'`, and the build's exit status and error.

**Pass** (podman does not follow): no case puts the token in the image. In (b), `/probe-b/abs-file` and `/probe-b/opt/myapp/lib` are links with the host's targets. Cases (a), (c) and (d) fail the build or copy a link, never the token.

**Fail:** any case puts the token in the image. Report which.

**What the outcome changes:**
- Pass: Task 7 runs as written, without its contingent part.
- Only (a), (c) or (d) follow: Task 7 includes its contingent part.
- (b) follows: stop. Every fleet tarball holds an absolute link under `unmanaged/`, and inspectah's own Containerfile copies `unmanaged/` whole, so refusing would refuse real tarballs. This goes to Mark before Task 7 starts.

### Task 2: The archive module

**Files:**
- Create: `crates/pipeline/src/archive/mod.rs`, `crates/pipeline/src/archive/confine.rs`; `pub mod archive;` in `crates/pipeline/src/lib.rs`
- Modify: every importer of `build::extract` primitives to import from `crate::archive` (`fleet_payloads.rs`, `render/{language_packages,unmanaged,aggregate_variants,configtree}.rs`, `crates/refine/src/{tarball,session}.rs`). `build/extract.rs` keeps only `TarballExtractor` until Task 7.
- Modify: `crates/pipeline/src/render/tarball.rs` (delete `list_tarball_entries`); `crates/pipeline/tests/e2e.rs` and the module's own tests list members through `read_archive`
- Test: `crates/pipeline/tests/archive_reader_test.rs` (new); unit tests in `archive/mod.rs`

**Interfaces:**

```rust
pub struct ArchiveLimits { pub stream_bytes: u64, pub members: u32, pub member_bytes: u64 }
impl ArchiveLimits { pub const SCAN: Self; } // 590 MiB, 10,000, 256 MiB (decision 4)

pub enum Member<'e> {
    Directory { rel: ConfinedRel<'e>, mode: u32 },
    Regular   { rel: ConfinedRel<'e>, mode: u32, size: u64, data: &'e mut dyn Read },
    Symlink   { rel: ConfinedRel<'e>, target: &'e Path }, // only under unmanaged/ or base-links/
}

/// `rel` is below the top directory. Every check of decisions 2 to 5 and 8
/// has passed before `visit` sees a member.
pub fn read_archive<E: From<ArchiveError>>(
    path: &Path, limits: &ArchiveLimits,
    visit: impl FnMut(Member<'_>) -> Result<(), E>,
) -> Result<(), E>;

/// Write the members `want` accepts under `root`, with the confinement
/// primitives and the header modes (`DeferredDirectoryModes`, `PAYLOAD_MODE_BITS`).
pub fn extract(path: &Path, limits: &ArchiveLimits, root: &StagingDir,
               want: impl FnMut(&Path) -> bool) -> Result<(), ArchiveError>;

/// Decision 9: the snapshot's text, after every member has been checked.
pub fn read_snapshot(path: &Path, limits: &ArchiveLimits) -> Result<String, ArchiveError>;

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    Open { file: String, source: io::Error },
    Read { file: String, source: io::Error },          // corrupt gzip or tar
    Violation { file: String, violation: ArchiveViolation },
    Limit { file: String, kind: LimitKind, member: Option<String> },
    Write { file: String, member: String, source: io::Error },
}
pub enum LimitKind { Stream, Members, Member }
```

`ArchiveViolation` gains `NoTopDirectory`, `OutsideTopDirectory(String)`, `LinkOutsideZones(String)`, `SnapshotMissing`, `SnapshotNotRegular` and loses `SymlinkEscape`. `EntryKind::classify` stays the one type check, so sparse, hardlink, device, FIFO and unknown members are refused. Path checks are by component (`confined_path`), never by substring, so `foo..bar` passes.

- [ ] **Step 1: Failing tests** in `archive_reader_test.rs`, each building its archive in-test:
  - `top_directory_rule`: one top directory passes; two top directories, a regular file at the top level, and an archive with no members each refuse (`NoTopDirectory`, `OutsideTopDirectory`); `T/` with a top-level `._T` and `.DS_Store` passes and neither reaches the visitor (the macOS item's repack).
  - `link_zones`: `T/unmanaged/usr/local/bin/pm2 -> ../lib/node_modules/pm2/bin/pm2` and `T/unmanaged/opt/myapp/lib -> /usr/lib64/myapp` (the driftify standard profile's links) and `T/base-links/x -> /etc/y` reach the visitor with their targets unchanged.
  - `link_outside_zones_is_refused`: a link at `T/Containerfile`, `T/subscription/entitlement`, `T/subscription/metadata.json`, `T/inspection-snapshot.json`, `T/config/etc/x`, `T/repoless-packages/a.rpm` and `T/aggregate/unmanaged/<digest>` each refuses `LinkOutsideZones`, whatever the target (relative inside, absolute).
  - `component_checks`: `T/a/foo..bar` passes; `T/../x`, `T/a/../../x` and `/T/x` refuse.
  - `duplicates`: a repeated regular member, a regular then a link at one path, and two `T/inspection-snapshot.json` each refuse; a repeated directory passes.
  - `limits_table`, with small `ArchiveLimits`: one row per limit (stream, members, member) names the limit and the member; a PAX `size` record larger than the member limit over a ustar size of 0 refuses; GNU long-name records past the stream budget refuse with `Limit { kind: Stream }`, not an allocation; a `GNUSparse` member refuses.
  - `read_snapshot_rule`: the snapshot directly under `T` is returned; one at `T/unmanaged/x/inspection-snapshot.json` alone gives `SnapshotMissing`; a directory at the name gives `SnapshotNotRegular`.
  - `extract_writes_inert_links`: `extract` into a `StagingDir` writes both driftify links with `read_link` equal to the member's target, and a link member followed by a regular member below it refuses.
  - `error_text_escapes_member_names`: a member name holding `\n` and `\x1b` appears escaped in the error's `Display`.
  - `real_scan_tarballs_pass_the_reader`, `#[ignore]`: every `*.tar.gz` below `INSPECTAH_REAL_TARBALLS` passes `read_archive`, `extract` and `read_snapshot`. It checks the archive layer only, not the snapshot schema, so older captures count.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration archive_reader`. Expected: compile errors.
- [ ] **Step 3: Implement.** Move the primitives unchanged in behavior. `read_archive` wraps the gzip decoder in `BudgetReader`, counts members, checks `entry.size()` (which a PAX `size` overrides) against the member limit before the visitor reads data, and maps an exhausted `BudgetProbe` to `Limit { kind: Stream }`. Skipped macOS members still count against the limits.
- [ ] **Step 4: Run** the filter and, with `INSPECTAH_REAL_TARBALLS` set to the directory the orchestrator names, `cargo test -p inspectah-pipeline --test integration real_scan_tarballs -- --ignored`. Expected: PASS; report the count of tarballs read.
- [ ] **Step 5: Commit** `feat(pipeline): one streaming reader for inspectah tarballs`.

### Task 3: The writer checks the limits; refine's upload cap

Depends on Task 2.

**Files:**
- Modify: `crates/pipeline/src/render/tarball.rs` (`create_tarball` checks `ArchiveLimits::SCAN`), `crates/pipeline/src/render/mod.rs` (`RenderError::ArchiveLimit { kind: LimitKind, member: Option<String> }`)
- Modify: `crates/cli/src/commands/scan.rs` (the error suggests `--exclude-path <path>` for an unmanaged member over the member limit)
- Modify: `crates/web/src/lib.rs` (`UPLOAD_LIMIT_BYTES` is `ArchiveLimits::SCAN.member_bytes`), `crates/web/tests/api_test.rs` (the boundary tests use the new value)
- Test: `crates/pipeline/src/render/tarball.rs` unit tests

- [ ] **Step 1: Failing tests.** `writer_refuses_what_the_reader_refuses`, with small limits: a staged file over the member limit, more members than the limit, and a tree over the stream limit each fail `create_tarball` with `ArchiveLimit` naming the limit and (for the first) the member, and leave no tarball file behind; a tree exactly at each limit is written and passes `read_archive` with the same limits. `upload_limit_is_the_member_limit` in `api_test.rs`.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --lib tarball` and `cargo test -p inspectah-web --test integration upload`. Expected: FAIL.
- [ ] **Step 3: Implement.** Member count and each file's size from the walk, before writing; stream bytes counted by a counting writer between `tar::Builder` and the gzip encoder (it counts at least what the reader counts, so the check is never looser). `create_tarball` takes the limits as a parameter, so tests pass small ones and production passes `SCAN`. On failure remove the partial file.
- [ ] **Step 4: Run** the same filters. Expected: PASS.
- [ ] **Step 5: Commit** `feat(pipeline)!: refuse to write a tarball over the read limits`.

### Task 4: Refine load streams the snapshot

Depends on Task 2. Closes the macOS item and the duplicate half of the refine extraction item.

**Files:**
- Modify: `crates/refine/src/tarball.rs` (`from_tarball` calls `archive::read_snapshot`; `extract_safe`, `extract_safe_with_budget`, `flatten_if_needed`, the file-based `read_snapshot`, `MAX_UNPACKED_SIZE`, `MAX_FILE_COUNT`, `MAX_SINGLE_FILE`, `STREAM_OVERHEAD_PER_ENTRY` go; `MAX_STREAM_SIZE` and `stream_error` go once Task 5 drops their last caller)
- Modify: `crates/refine/src/types.rs` (`impl From<ArchiveError> for RefineError`: `Open` and `Read` to `TarballError`, every other variant to `ArchiveSafety`)
- Modify: `testdata/e2e-fixture.tar.gz`, `tests/e2e/fixtures/factor-topology/{app,db,web}-servers.tar.gz`: repacked under one top directory, contents byte-identical (`tar` on the Mac with `COPYFILE_DISABLE=1`, so no `._` members)
- Modify: refine tests that build archives without a top directory (`crates/refine/tests/{tarball_test,session_test,helpers/mod}.rs` and the unit tests in `tarball.rs`)
- Test: `crates/refine/tests/tarball_test.rs`, `crates/refine/tests/testdata_tarballs_load.rs`

- [ ] **Step 1: Failing tests.** `macos_repack_loads`: a scan tarball with top-level `._T` and `.DS_Store` loads. `root_level_snapshot_is_refused`: a snapshot with no top directory gives `ArchiveSafety`. `duplicate_snapshot_is_refused`: two snapshot members give `ArchiveSafety` (today the last one wins). `link_outside_zones_refused_at_load`: a link at `T/config/etc/x` gives `ArchiveSafety`. `load_writes_nothing`: loading leaves no new directory under the system temp directory. Port `extension_records_past_the_stream_budget_are_refused` to the new path. `testdata_tarballs_load` passes on the repacked fixtures.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --test integration tarball`. Expected: FAIL.
- [ ] **Step 3: Implement.** Delete the throwaway extraction and its two tests: Task 2's `extract_writes_inert_links` covers `a_directory_member_below_a_link_is_refused`, and Task 7 ports `read_only_directories_receive_their_files_and_keep_their_modes` to build.
- [ ] **Step 4: Run** the filter, `cargo test -p inspectah-refine --test integration testdata_tarballs`, and `cargo test -p inspectah-cli --test integration refine`. Expected: PASS.
- [ ] **Step 5: Commit** `fix(refine)!: load the snapshot from the stream, one top directory, no duplicates`.

### Task 5: Refine export on the reader, one error kind

Depends on Task 4. Closes the refine errors item.

**Files:**
- Modify: `crates/refine/src/session.rs`: `extract_payload_dirs_with_budget` becomes a `read_archive` visitor that keeps today's routing and writes (the allowlists, the repo-less one-component and regular-file checks, the store digest and regular-file checks, `PayloadModes`, `STORE_FILE_MODE`, the directory modes at the end); its own prefix cut, `classify`, `SeenPaths` and `BudgetReader` go, since the reader does them. It takes `&ArchiveLimits` so tests pass small ones. `archive_violation` and every refusal of a source member map to `ArchiveSafety`. `write_aggregate_variants` passes its I/O error text through `sanitize_path_for_log`.
- Test: the export unit tests in `session.rs`, `crates/refine/tests/export_contract_test.rs`

- [ ] **Step 1: Failing tests.** `export_source_refusals_are_archive_safety`: a source tarball with a repo-less member that is a link, a store key that is not a digest, a duplicate unmanaged member and one over the stream budget each give `ArchiveSafety`, not `TarballError`. `export_refuses_unchecked_prefix`: a member `../unmanaged/x` is refused (today it is cut to `unmanaged/x`). `variant_write_error_is_sanitized`: a variant path below a symlinked ancestor, holding a control character, gives an error whose text has the character escaped. The existing export tests pass unchanged apart from the variant they match.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --lib extract_payload` and `cargo test -p inspectah-refine --test integration export`. Expected: FAIL.
- [ ] **Step 3: Implement.** `read_archive` rejects a whole archive that build would reject, so an export now refuses a source tarball with a link outside the zones even where the export takes nothing from that member.
- [ ] **Step 4: Run** the same filters and `cargo test -p inspectah-web --test integration export`. Expected: PASS.
- [ ] **Step 5: Commit** `fix(refine): read export sources through the shared reader, one refusal kind`.

### Task 6: Aggregate on the reader

Depends on Task 2. Closes the aggregate item.

**Files:**
- Modify: `crates/cli/src/commands/aggregate.rs` (`load_snapshot_from_tarball` calls `archive::read_snapshot`, then `InspectionSnapshot::load`)
- Modify: `crates/pipeline/src/fleet_payloads.rs` (`read_entries` becomes a `read_archive` visitor; `INPUT_STREAM_BUDGET` goes and `read_input_with_budget` takes `&ArchiveLimits`; the warnings for non-regular keyed members and RPMs stay)
- Modify: aggregate tests that build archives without a top directory (`crates/cli/tests/fleet_payload_store_test.rs`, the unit tests in `aggregate.rs`)
- Test: `crates/cli/src/commands/aggregate.rs` unit tests, `crates/cli/tests/fleet_payload_store_test.rs`

- [ ] **Step 1: Failing tests.** `aggregate_snapshot_rule`: an unmanaged file named `inspection-snapshot.json` before the real one is not taken (today the first match at any depth wins); two snapshots are refused; a snapshot that is a link or a directory is refused. `aggregate_input_over_limit_is_named`: an input over the stream limit is skipped with a warning naming the file and the limit, and `--strict` refuses it, as any unreadable input is today. The schema refusal tests (`schema 25 is refused` and the rest) pass with their archives under a top directory.
- [ ] **Step 2: Run** `cargo test -p inspectah-cli --lib aggregate` and `cargo test -p inspectah-cli --test integration fleet_payload`. Expected: FAIL.
- [ ] **Step 3: Implement.** The snapshot read already checks every member, so the payload read meets only archives that passed; its refusal stays `InputRefused` for the case of a file changed between the two reads.
- [ ] **Step 4: Run** the same filters. Expected: PASS.
- [ ] **Step 5: Commit** `fix(aggregate): bound the tarball read, one snapshot at the expected path`.

### Task 7: Build on the reader

Depends on Landing A and on Task 1's outcome. Closes the build link and build budget items.

**Files:**
- Modify: `crates/pipeline/src/build/mod.rs`: extract with `archive::extract(.., &ArchiveLimits::SCAN, &staging, |_| true)`. Without `--keep-context`, `staging` is today's `StagingDir`. With it, `staging` is `StagingDir::new_in(<cache>/inspectah/builds)`, renamed to `build-<pid>` after extraction and kept with `StagingDir::keep`; an existing non-empty target fails the rename and gives today's preflight message. The "exists and is non-empty" pre-check goes.
- Modify: `crates/pipeline/src/staging.rs` (`new_in(parent) -> io::Result<Self>`, `keep(self) -> PathBuf`)
- Delete: `crates/pipeline/src/build/extract.rs` (`TarballExtractor`); `mod extract` from `build/mod.rs`
- Modify: test callers of `TarballExtractor` extract with `archive::extract` into a `StagingDir`: `crates/pipeline/tests/{ownership_contract,build_subscription,directory_mode_export}_test.rs`, `crates/pipeline/src/render/tarball.rs` tests, `crates/cli/tests/{directory_mode_refine_export,copy_source_exists,read_only_directory_open,unmanaged_redaction}_test.rs`, `crates/cli/tests/support/{sysctl_hosts,unit_hosts}.rs`
- Test: `crates/pipeline/tests/build_subscription_test.rs`, `crates/cli/tests/build_cli_test.rs`, `crates/cli/tests/archive_readers_agree_test.rs` (new)

- [ ] **Step 1: Failing tests.**
  - `build_accepts_fleet_links`: a tarball holding the two driftify links extracts, and both are links with their member targets (today: `symlink escape`).
  - `build_accepts_dotdot_in_a_name`: `T/config/etc/foo..bar` extracts (today: path traversal).
  - `build_refuses_sparse`: a `GNUSparse` member refuses (today: written as regular).
  - `subscription_link_is_refused_before_podman`: `T/subscription/entitlement -> /home` gives `PreflightFailed` naming the member, and no podman command is built (dry run).
  - `keep_context_extracts_through_staging`: with `--keep-context` the kept directory holds the tree, no staging directory is left beside it, and a pre-existing non-empty `build-<pid>` fails with the preflight message.
  - `every_reader_refuses_alike`: one table of crafted archives (two top directories, a link outside the zones, a duplicate, a sparse member, a member over the limit with small limits) gives a refusal from build, `inspectah_refine::tarball::from_tarball`, refine export and aggregate's snapshot load, each naming the same member.
  - `real_scan_tarballs_build_extract`, `#[ignore]`: every `*.tar.gz` below `INSPECTAH_REAL_TARBALLS` extracts through build's path and holds a `Containerfile`.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration build_subscription` and `cargo test -p inspectah-cli --test integration archive_readers_agree`. Expected: FAIL.
- [ ] **Step 3: Implement.** Port `read_only_directories_receive_their_files_and_keep_their_modes` to build's path.
- [ ] **Step 3a: Contingent, only if Task 1 found (a), (c) or (d) followed.** Before podman runs, build reads the extracted `Containerfile`'s `COPY` and `ADD` lines in the form inspectah writes (one line, plain arguments, options starting `--`). A `COPY` or `ADD` it cannot read that way (JSON array form, a heredoc, a continuation) refuses the build. For each source, walk its components inside the context with `symlink_metadata`: a component that is a link with an absolute target refuses the build naming the line and the link; if (d) followed, so does a relative target that leaves the context when resolved lexically. A link inside a copied directory is not checked (case (b) passed). Test first: `copy_source_link_is_refused`, one row per case that followed, plus a JSON-form `COPY` row; inspectah's own gate B Containerfile passes.
- [ ] **Step 4: Run** the filters, `cargo test -p inspectah-cli --test integration build`, and with `INSPECTAH_REAL_TARBALLS` set, `cargo test -p inspectah-cli --test integration real_scan_tarballs_build -- --ignored`. Expected: PASS.
- [ ] **Step 5: Commit** `fix(build)!: extract through the shared reader, links kept under unmanaged/ and base-links/`.

## After the landings

### Task 8: Real host, end to end

Hosts: the rhel9 and rhel10 test VMs, reverted to their clean snapshots before use (`process-docs/skills/real-host-validation-runs.md`). Build `inspectah` from `main` after Landing B. Record every command and its output.

- [ ] **Step 1:** On each VM after `driftify --profile standard`: `inspectah scan --include-unmanaged`; `inspectah aggregate` over that scan and a second one; `inspectah build` of the single-host scan and of the fleet tarball, as root. Both builds succeed, and in each image `/opt/myapp/lib` and the npm bin links are links with the host's targets.
- [ ] **Step 2:** Refine the fleet tarball, export it untouched, load the export back into refine, and `inspectah build` it.
- [ ] **Step 3:** On the Mac, repack a scan tarball with macOS `tar` (no `COPYFILE_DISABLE`), and check that refine and aggregate load it and build extracts it.
- [ ] **Step 4: Report.** Any failure is fixed in a new worktree dispatch with a test that pins it, before Task 9.

### Task 9: Docs, CHANGELOG and skills

**Files:**
- Modify: `CHANGELOG.md` `## [Unreleased]`, per `process-docs/changelog-policy.md`:
  - Changed: **Breaking: one rule for reading inspectah tarballs**: `build`, `refine` and `aggregate` now read a tarball the same way. A tarball needs exactly one top directory, may hold links only under `unmanaged/` and `base-links/`, and no member twice. A tarball may hold up to 590 MiB uncompressed, 10,000 members and 256 MiB per member; `build` and `aggregate` had no limit. A tarball over a limit fails, naming the limit and the member. Re-scan the host; for a file over 256 MiB, re-scan with `--exclude-path`.
  - Changed: a scan, aggregate or refine export that would exceed those limits fails, naming the member, instead of writing a tarball that cannot be read back.
  - Changed: refine accepts an RPM upload of up to 256 MiB, down from 500 MiB, so a refined export always loads back.
  - Fixed: `inspectah build` accepts tarballs with unmanaged links, fleet tarballs included, keeping each link's target.
  - Fixed: a tarball repacked with macOS `tar` loads in `refine` and `aggregate` and builds.
  - Fixed: `inspectah build` accepts a file whose name contains `..`, such as `foo..bar`.
- Modify: `docs/how-to/repoless-rpms.md` (the upload limit), `docs/reference/output-artifacts.md` (the tarball rules and limits, if it describes the tarball layout), the `inspectah build` how-to (the `--keep-context` and link text, if any)
- Modify: `process-docs/skills/archive-extraction-confinement.md`: rewrite around `crate::archive` (the primitives' new home, the three entry points, the link zones, the top-directory rule, one `ArchiveLimits`, the writer check); the "session loader's limits" section becomes the shared limits; the sparse and stream-budget sections stay with the new paths
- Modify: `process-docs/skills/sensitive-tarball-gate.md` ("the checked-in fixtures have it at the root" is no longer true; aggregate no longer matches the basename at any depth)
- Modify: `process-docs/skills/codebase-layout.md` (`pipeline/src/archive/`, `build/extract.rs` gone), `process-docs/skills/index.md` if a skill is added or renamed
- Modify: `process-docs/plans/README.md` and this plan's marker, per the README's form

- [ ] **Step 1:** Write the changes. Each changelog entry at most 80 words. No em dashes, not "shape", not "immutable".
- [ ] **Step 2: Check.** `grep -rn "TarballExtractor\|build::extract\|list_tarball_entries\|flatten_if_needed\|INPUT_STREAM_BUDGET\|500 MiB" docs process-docs/skills` returns nothing.
- [ ] **Step 3: Commit** (docs-only) `docs: document the shared tarball reader and its limits`.

---

## Backlog items

Read in the project's open backlog on 2026-12-13. The backlog is kept outside this repository; Task 9's report says which closed.

| Item | Still right | This plan |
|---|---|---|
| `inspectah-build-rejects-tarballs-with-unmanaged-symlinks` | Yes, and wider than written: fleet tarballs and relative `..` links are refused too | **Closes** (Task 7) |
| `inspectah-build-extractor-has-no-stream-budget` | Yes; it misses build's acceptance of sparse members | **Closes** (Task 7, both halves) |
| `inspectah-refine-extraction-lacks-the-build-extractors-duplicate-member-and-link-target-checks` | Duplicate half yes; link half stale (it asks for build's old target rule) | **Closes** (Task 4: duplicates refused, no extraction; links follow decision 2) |
| `inspectah-aggregate-tarball-load-is-unbounded` | Yes; it misses the any-depth snapshot match | **Closes** (Task 6) |
| `inspectah-refine-archive-errors-map-inconsistently` | Yes | **Closes** (Task 5: one kind, sanitized I/O text). `UntrustedSnapshot` for snapshot paths stays: those are snapshot refusals, not archive ones |
| `inspectah-macos-repacked-tarball-fails-with-missing-inspection-snapshot` | Yes | **Closes** (Task 4, Task 8 Step 3) |
