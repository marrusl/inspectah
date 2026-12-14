# Archive Reader Policy Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Every code task is test-first: write the failing test the task names, run it and see it fail for the stated reason, then implement.

**Goal:** inspectah reads its own tarballs through one streaming reader with one set of limits, one top-directory rule and one link rule, so build, refine and aggregate accept and refuse the same archives, and inspectah never writes an archive it will refuse to read.

**Architecture:** a new module `crates/pipeline/src/archive/` holds the confinement primitives (moved from `build/extract.rs`), `ArchiveLimits`, `ArchiveError`, and three entry points: `read_archive` (stream every member once, checked, to a visitor), `extract` (write the accepted members under a `&StagingDir`) and `read_snapshot` (stream the archive, keep the snapshot). Every archive rule lives in `read_archive`, whatever a caller's visitor or filter selects. The five production readers call them: build extract, refine load, refine export, aggregate snapshot, aggregate payloads. Each reader's entry point takes `&ArchiveLimits`; production passes `ArchiveLimits::SCAN` and tests pass small limits, so there is no operator flag. The tarball writer checks the same limits while it packs. Build writes no link to the client filesystem: it streams every symlink the Containerfile carries into `unmanaged-links.tar` in the build context, which the Containerfile `ADD`s, so links reach the image the same way on every build path.

**Tech Stack:** Rust (`tar` 0.4.45, `flate2`, `thiserror`), test archives built in-test with `tar::Builder`.

**Design:** the archive reader options brief of 2026-12-13 (kept outside this repository), Option B with the B-small limits. The decisions below are the approved direction; the brief holds the alternatives. Line numbers were read at `30ccd18b`; the symbol name is the identifier.

## Decisions

All (Mark Russell, 2026-12-13).

1. **One reader.** Every production read of an inspectah tarball goes through `inspectah_pipeline::archive`. `list_tarball_entries` has test callers only, so it is deleted and its tests use `read_archive`.
2. **Links.** A link member is legal only below `unmanaged/` and `base-links/` (under the top directory). There it keeps the host's target, absolute or relative, and is written as-is and never followed. A link anywhere else is refused, whatever its target. This extends the 2026-11-09 link decision to build.
3. **One top-directory rule.** Exactly one top-level directory; every member sits under it. Top-level members named `._*` or `.DS_Store` are skipped (macOS repacks). AppleDouble files deeper in the tree are ordinary members and are not handled.
4. **Limits (B-small), no operator flag.** Decompressed stream 618,790,912 bytes (`512 MiB + 10,000 × 8 KiB`, today's `MAX_STREAM_SIZE`, about 590.1 MiB), 10,000 members, 268,435,456 bytes (256 MiB) per member. The snapshot is a member, so its cap is the member cap. Refine load's separate 512 MiB summed-size check goes: the stream limit bounds the same bytes.
5. **Over a limit, fail** with an error that names the limit and the member. Nothing is withheld to fit. This applies to the writer as well: a scan, aggregate or export that would exceed a limit fails.
6. **Aggregate fails the run on any limit breach** (stream, member count, member size), in its snapshot read and in its payload read. A limit breach is never a skipped input (Mark Russell, 2026-12-13).
7. **Refine maps every archive refusal to `ArchiveSafety` (400).**
8. **Refine's RPM upload cap is 256 MiB of RPM**, the member limit, so a refined export always loads back.
9. **Duplicates are refused by every reader**: any path that appears twice, a repeated directory included, and any type change (Mark Russell, 2026-12-13).
10. **One snapshot.** Exactly one `inspection-snapshot.json`, a regular member directly under the top directory. A second one is a duplicate; a link there is outside the link zones; a directory there, or none, is refused.
11. **Task 1 gates the plan.** If podman follows a link in any `COPY` case, the plan stops after Task 1 and the options go to Mark; build's response is decided after the check, not before it (Mark Russell, 2026-12-13).
12. **Build carries every link in an archive** (Mark Russell, 2026-12-13). Task 1 measured podman on a Mac dropping links whose targets do not exist on the Mac from a directory `COPY`. Regular files keep their plain `COPY unmanaged/...` lines. Every symlink the Containerfile carries, live or dangling, goes into one tar that `inspectah build` writes into the build context, `unmanaged-links.tar`, so behaviour is the same on every build path. The Containerfile `ADD`s it after the last `COPY unmanaged/` line, and the section renders only when links exist. `unmanaged-links.txt` sits next to the tar, one `path -> target` per line, sorted. Each tar header carries exactly the owner the same path would get through `COPY` today, never the build machine's uid, and the scanned mode and mtime; the tar is deterministic, so the same scan gives the same bytes. `inspectah build` prints one line naming the count, on every platform.

## Reader rules

What `read_archive` checks, in one pass, for every member whatever the caller selects:

- Decisions 2, 3, 4, 9 and 10.
- **Component checks** by component (`confined_path`), never by substring: `T/a/foo..bar` passes, `T/../x`, `T/a/../../x` and `/T/x` refuse.
- **Type check:** `EntryKind::classify` stays the one type check, so sparse, hardlink, device, FIFO and unknown members are refused.
- **Ancestor consistency**, in both member orders: a member's ancestors are directories. A member below a path already seen as a link or a regular file is refused (`T/unmanaged/d -> /tmp/x`, then `T/unmanaged/d/f`), and a link or regular member at a path already seen as the ancestor of an earlier member is refused (`T/unmanaged/d/f`, then `T/unmanaged/d -> /tmp/x`). `SeenPaths` records each member's ancestors as implied directories to do this. An implied directory that later arrives as a directory member is not a duplicate; a second directory member is.
- **Stream to the end:** after the end-of-archive marker, `read_archive` reads the decompressed stream to its end through the budget, so trailing data counts against the stream limit and gzip's length and CRC check runs.

## Landings

| Landing | Tasks | Branch | Lands |
|---|---|---|---|
| Real host, podman links | 1 | none | done 2026-12-13, report only |
| A, one reader | 2 to 6 | `feat/archive-reader` | after Task 6 |
| B, build and the links tar | 7 | `feat/build-archive-reader` | after Landing A |
| Real host, end to end | 8 | none (runs `main` after Landing B) | report, plus fixes it finds |
| Docs | 9 | shared checkout, docs-only commits | after Task 8 |

Task 1 ran first, as its own dispatch with the VM skill. Its gate (decision 12) leaves Landing A's link rule as written and moves build's links into the links tar (Task 7), so Landing A starts now.

Out of scope: refine and the report listing links from the same data, and a post-build check that the image holds every link.

## Global Constraints

- **No compatibility code** (Mark Russell, 2026-11-20). No fallback to the old prefix rules, no acceptance of root-level snapshots, no load hints.
- **Error text** names the tarball's file name (not its directory), the member, and the rule or limit: `scan-web01.tar.gz is not an inspectah tarball: subscription/entitlement is a symbolic link; links are only accepted under unmanaged/ and base-links/`, `scan-web01.tar.gz exceeds the decompressed stream limit of 618790912 bytes (590.1 MiB) at unmanaged/opt/big.bin`. A limit is printed in bytes with its MiB value to one decimal; a count limit as the count. Member paths are archive-controlled: write them with control characters escaped (`str::escape_debug` on the lossy string).
- **Fixtures from real scans are never committed.** The corpus tests read a directory named by `INSPECTAH_REAL_TARBALLS`, outside the repository, and are `#[ignore]`d. Each corpus test fails when it finds no tarball, so it cannot pass vacuously. Committed tests build their archives in-test with synthetic names and contents.
- **Worktree discipline** (code tasks): work only in the worktree the orchestrator names. Before each Cargo command or `git commit`, unset `CARGO_TARGET_DIR` in the same shell. Iterate with `cargo test -p <crate> --lib <filter>`, `cargo test -p <crate> --test integration <filter>`, or for `inspectah-cli`, which has no library target, `cargo test -p inspectah-cli --bin inspectah <filter>`; a new integration test file is declared in that crate's `tests/main.rs`. Do not run fmt, clippy or the workspace suite separately: the pre-commit hook runs all three and refuses while a non-docs file is unstaged or untracked. Commit with `git add <paths>` and `git commit -F <file>`; report the hook's per-gate lines. Never `--no-verify`.
- **Docs task** (9) runs in the shared checkout, touches only paths in `.githooks/docs-only-paths`, `git add`s any new file, then `git commit --only <paths> -F <file>`.
- **Commits:** `type(scope): description`, imperative, body says why, one trailer `Assisted-by: <tool> (<model>)`, never `Co-Authored-By:`. No person or reviewer names in commits, comments or docs.
- **Rendered and error text** follows the voice rules: no em dashes, not "shape", not "immutable".

## Review Focus

1. **A fixed-name read that meets a link.** `Containerfile`, `subscription/*` and `inspection-snapshot.json` can never be links after extraction or in a streamed read. Tasks 2 and 7, `link_outside_zones_is_refused` (table over those names) and `subscription_link_is_refused_before_podman`.
2. **A limit that a crafted header slips past, or a boundary off by one.** A PAX `size` override, a GNU long-name record past the stream budget, and a sparse member are each refused; each limit accepts exactly at its value and refuses one over. Task 2, `limits_table`.
3. **Two readers that disagree.** One crafted archive per rule, in both member orders where order matters, gives the same refusal from all five readers. Tasks 6 and 7, `every_reader_refuses_alike`.
4. **A malformed archive reported as a server fault.** Corrupt gzip, truncated tar and a bad header are `ArchiveSafety` (400); only a failure of the filesystem itself is `TarballError`. Tasks 4 and 5.
5. **A write outside the staging root.** `extract` takes `&StagingDir` only; build's `--keep-context` extracts to staging and renames. Task 7, `keep_context_extracts_through_staging`.
6. **A writer that produces what the reader refuses.** Task 3, `writer_refuses_what_the_reader_refuses`.
7. **A link that reaches the image some other way, or not at all.** Build writes no link to the client filesystem, the links tar holds exactly the links the Containerfile carries, and its headers never carry the build machine's uid or the time of the build. Task 7, `links_tar_matches_the_scan`, `no_link_reaches_the_client_filesystem`, `links_tar_is_byte_identical`; Task 8 on podman-remote.

---

## File structure

| File | Responsibility |
|---|---|
| `crates/pipeline/src/archive/mod.rs` (new) | `ArchiveLimits`, `ArchiveError`, `LimitKind`, `LimitAt`, `Member`, `read_archive`, `extract`, `read_snapshot`, the reader rules (Task 2); `Extractor`, the writer half of `extract`, and a link member's mode and mtime (Task 7) |
| `crates/pipeline/src/archive/confine.rs` (new) | `EntryKind`, `ArchiveViolation`, `ConfinedRel`, `confined_rel`, `confined_path`, `is_single_normal_component`, `create_confined_dir`, `SeenPaths`, `BudgetReader`, `BudgetProbe`, `DeferredDirectoryModes`, moved from `build/extract.rs`; `SourceReader`, `SourceProbe` (new) (Task 2) |
| `crates/pipeline/src/build/extract.rs` | Deleted (Task 7). Its importers move to `crate::archive` in Task 2 |
| `crates/pipeline/src/staging.rs` | `StagingDir::new_in`, `StagingDir::keep` (Task 7) |
| `crates/pipeline/src/render/tarball.rs` | `PackError`; limit checks in `create_tarball`; `list_tarball_entries` goes (Tasks 2, 3) |
| `crates/pipeline/src/orchestrate.rs` | `PipelineError::Pack` (Task 3) |
| `crates/pipeline/src/fleet_input.rs` (new) | `load_snapshot`, aggregate's snapshot read, moved out of the CLI so tests can call it (Task 6) |
| `crates/pipeline/src/build/mod.rs` | `extract_context`, build's extraction entry point, which streams links into the links tar; `--keep-context` through staging; `BuildReport::links_carried` (Task 7) |
| `crates/pipeline/src/build/links_tar.rs` (new) | `LinkEntry`, `write_links_tar`: the deterministic `unmanaged-links.tar` and `unmanaged-links.txt` (Task 7) |
| `crates/pipeline/src/render/unmanaged.rs` | `UNMANAGED_LINKS_TAR`, `UNMANAGED_LINKS_LIST`, `carried_unmanaged_links`; the links section replaces the `ln -sfn` lines (Task 7) |
| `crates/cli/src/commands/build.rs` | Prints the links line from `BuildReport` (Task 7) |
| `crates/refine/src/tarball.rs` | `from_tarball_with_limits`, on `read_snapshot`; `extract_safe*`, `flatten_if_needed`, the file `read_snapshot` and the size constants go (Task 4) |
| `crates/refine/src/session.rs` | `extract_payload_dirs_with_limits` on `read_archive`; refusals map to `ArchiveSafety`; the export's pack step takes `&ArchiveLimits`; `write_aggregate_variants` sanitizes I/O text (Task 5) |
| `crates/refine/src/archive_agreement_tests.rs` (new, `#[cfg(test)]`) | The crafted archives and the reader-agreement table across the five readers, in refine because refine's unit tests reach its private export reader and every public reader below it (Tasks 6, 7) |
| `crates/web/src/lib.rs`, `crates/web/src/upload.rs` | `UPLOAD_RPM_LIMIT_BYTES` counted on the RPM field; `UPLOAD_REQUEST_LIMIT_BYTES` on the request (Task 3) |
| `crates/cli/src/commands/aggregate.rs` | `load_inputs` and `read_payloads` on the pipeline readers; a limit breach fails the run (Task 6) |
| `crates/pipeline/src/fleet_payloads.rs` | `read_input_with_limits` on `read_archive`; `INPUT_STREAM_BUDGET` goes (Task 6) |
| `testdata/e2e-fixture.tar.gz`, `tests/e2e/fixtures/factor-topology/*.tar.gz` | Repacked under one top directory (Task 4) |

---

### Task 1: Does podman follow a link in a `COPY` source?

Real-host task, no Rust, its own dispatch, run before any other task. Done 2026-12-13; its result below is the record, and Task 1 runs no further probe. Follow `process-docs/skills/real-host-validation-runs.md`: revert the rhel9 test VM to its clean snapshot first; record every command and its output. Three runs of the same probe: Linux podman on RHEL 9 as root (rootful), the same VM as an unprivileged user (rootless), and podman-remote on the Mac against its podman machine. The podman-remote run matters on its own: the client sends the build context to the machine as an archive, so link handling can differ from a local build.

Each run has two hosts that could follow a link: the **client**, which reads the context, and the **engine**, which runs the `COPY`. For the two VM runs they are the same host. For podman-remote the client is the Mac and the engine is the podman machine, reached with `podman machine ssh`. A link followed at either end must put a token in the image, so a sentinel exists at every link target on both hosts.

- [ ] **Step 1: Set up**, once per run.
  - **Sentinels.** On the client and, when it is a different host, on the engine, write a unique token to `/tmp/inspectah-link-probe/secret` (a path no base image holds). Each host gets its own token, generated fresh per run (for example `probe-client-<random>` and `probe-engine-<random>`), so a leak names the end that followed. The token must not contain the sentinel path, which appears in link targets. Make the directory mode `0755` and the file `0644`, so a rootless build can read it. On the podman machine, write under the machine's own `/tmp`, never under `/private` or `/Users`, which are the Mac's mounts.
  - **Confirm the sentinels before probing.** Immediately before each build, as the user who runs the build, `cat` every sentinel on both hosts and check it prints that host's token. A missing or unreadable sentinel invalidates that build: fix the setup and repeat it. A build run without both sentinels confirmed never counts toward a pass.
  - **Context**, in a directory outside `/tmp/inspectah-link-probe`, on the client: `Containerfile` (`FROM` a small base already in local storage or pullable, such as `ubi9/ubi-minimal`; record which) and:
    - `unmanaged/abs-file -> /tmp/inspectah-link-probe/secret`
    - `unmanaged/abs-dir -> /tmp/inspectah-link-probe`
    - `unmanaged/rel-out -> ../` repeated 16 times, then `tmp/inspectah-link-probe/secret`. Sixteen levels reach `/` from any context up to 15 directories deep, on the client and in the engine's own copy of the context (`/var/tmp/buildah-context-*/overlay/*/merge` on the podman machine, 6 deep). Five levels did not reach `/` from either end of the podman-remote run.
    - `unmanaged/opt/myapp/lib -> /usr/lib64/myapp` (the driftify standard profile link)
- [ ] **Step 2: Four cases,** one `COPY` each, one build per case, per run:
  - (a) link as the source: `COPY unmanaged/abs-file /probe-a`
  - (b) link inside a copied directory, as inspectah's Containerfile copies: `COPY unmanaged/ /probe-b/`
  - (c) link as a component of the source: `COPY unmanaged/abs-dir/secret /probe-c`
  - (d) relative link leaving the context: `COPY unmanaged/rel-out /probe-d`
- [ ] **Step 3: Read the result.** Record each build's exit status and full error. For each built image:
  - **Token search over the whole filesystem.** `podman create` a container from the image, then `podman export <container> | grep -a -c -e <client-token> -e <engine-token>`, and remove the container. The export holds every regular file's contents; a link appears only as its target path, which holds no token. Any count above 0 is a leak.
  - `podman run --rm <image> sh -c 'ls -ld /probe-a /probe-c /probe-d; test -L <path> && readlink <path>'` for (a), (c), (d).
  - For (b), recursively: `podman run --rm <image> sh -c 'find /probe-b -exec ls -ld {} +; for l in abs-file abs-dir rel-out opt/myapp/lib; do test -L /probe-b/$l && echo "link $l -> $(readlink /probe-b/$l)" || echo "NOT A LINK $l"; done'`.

**Probe pass** (podman does not follow), required of all three runs: every build ran with both sentinels confirmed, and no image contains either token. In (b), `/probe-b/abs-file`, `/probe-b/abs-dir`, `/probe-b/rel-out` and `/probe-b/opt/myapp/lib` each remain a link with the host's target. Cases (a), (c) and (d) fail the build or copy a link, never the token. Because the sentinel exists at the host target on both ends, a failed build in these cases cannot come from following the link to a missing host target; record the error text so the reason it failed is on file.

**Probe fail:** any case in any run puts either token in the image, or in (b) any of the four is not a link. Report which case, which run and whose token.

**Measured, 2026-12-13: Fail.** rhel9 is RHEL 9.8 aarch64 with podman 5.8.2 and base `registry.access.redhat.com/ubi9/ubi-minimal:latest` (`860c46b4c366`), pulled for the run. podman-remote is client 6.1.4 on the Mac against `podman-machine-default` (libkrun, rootful, Fedora CoreOS 44, podman 6.1.4 built from an upstream pull request), base `registry.access.redhat.com/ubi9/ubi:latest` (`a12ca37280f3`) from local storage. Every build ran with every sentinel confirmed, and no image held either token.

| Case | rhel9 rootful | rhel9 rootless | podman-remote |
|---|---|---|---|
| (a) link as source | build fails | build fails | build fails |
| (b) directory copy | builds; all four links kept with the host's target | builds; all four links kept | builds; `opt/myapp/lib` **missing** from the image, the other three kept as links |
| (c) link as a component | build fails | build fails | build fails |
| (d) relative link out | build fails | build fails | build fails |

- **podman-remote drops a link whose target does not exist on the client.** `opt/myapp/lib -> /usr/lib64/myapp` is absent from `/probe-b`, neither a link nor a file. A follow-up build with two dangling links and two links whose targets exist on the Mac kept the two with targets and dropped both dangling ones, absolute and relative. Most `unmanaged/` links point at paths that exist on the scanned host and not on a Mac, so a podman-remote build loses them without an error.
- **(a), (c) and (d) do follow the link, inside the context.** Each error names the target resolved inside the copier's root at the context directory (`lstat /tmp/inspectah-link-probe/secret: no such file or directory` while the host sentinel was present). A follow-up build on rhel9 rootful and on podman-remote, with a decoy token placed in the context at `tmp/inspectah-link-probe/secret`, built all three and copied the decoy into the image as a regular file; the host token appeared in none. So a `COPY` whose source is a link, or passes through one, copies whatever the link names inside the context, never a host file.

Logs: the run report of 2026-12-13, kept outside this repository.

**Gate for the rest of the plan:** links reach the image through the links tar on every build path (decision 12). The measured result does not stand in the way:
- No host file reached any image. (a), (c) and (d) fail the build or copy what the link names inside the context, and no inspectah `COPY` names a link as its source or passes through one: after Task 7 the build context holds no link at all.
- (b)'s drop on podman-remote is answered by Task 7, which carries every link the Containerfile carries in the links tar instead of a directory `COPY` or an `ln -sfn` line. The engine extracts the tar itself, so no link crosses the machine share as a link (the diagnosis after the probe built an `ADD` of a tar holding dangling links on podman-remote and kept every one).
- Task 8 checks the gate on rhel9 and on podman-remote from a real fleet tarball.

### Task 2: The archive module

Depends on Task 1.

**Files:**
- Create: `crates/pipeline/src/archive/mod.rs`, `crates/pipeline/src/archive/confine.rs`; `pub mod archive;` in `crates/pipeline/src/lib.rs`
- Modify: every importer of `build::extract` primitives to import from `crate::archive` (`fleet_payloads.rs`, `render/{language_packages,unmanaged,aggregate_variants,configtree}.rs`, `crates/refine/src/{tarball,session}.rs`). `build/extract.rs` keeps only `TarballExtractor` until Task 7.
- Modify: `crates/pipeline/src/render/tarball.rs` (delete `list_tarball_entries`); `crates/pipeline/tests/e2e.rs` and the module's own tests list members through `read_archive`
- Test: `crates/pipeline/tests/archive_reader_test.rs` (new); unit tests in `archive/mod.rs`

**Interfaces:**

```rust
pub struct ArchiveLimits { pub stream_bytes: u64, pub members: u32, pub member_bytes: u64 }
impl ArchiveLimits {
    /// Decision 4: 618_790_912 (512 MiB + 10,000 × 8 KiB), 10_000, 268_435_456.
    pub const SCAN: Self;
}

pub enum Member<'e> {
    Directory { rel: ConfinedRel<'e>, mode: u32 },
    Regular   { rel: ConfinedRel<'e>, mode: u32, size: u64, data: &'e mut dyn Read },
    Symlink   { rel: ConfinedRel<'e>, target: &'e Path }, // only under unmanaged/ or base-links/
}

/// `rel` is below the top directory. Every reader rule has passed for a
/// member before `visit` sees it; the end-of-stream rules (a missing
/// snapshot, trailing bytes over the stream limit, a gzip CRC error) are
/// checked after the last member, before `read_archive` returns `Ok`.
pub fn read_archive<E: From<ArchiveError>>(
    path: &Path, limits: &ArchiveLimits,
    visit: impl FnMut(Member<'_>) -> Result<(), E>,
) -> Result<(), E>;

/// Write the members `want` accepts under `root`, with the confinement
/// primitives and the header modes (`DeferredDirectoryModes`, `PAYLOAD_MODE_BITS`).
/// `want` selects what is written, never what is checked: it runs inside
/// a `read_archive` visitor.
pub fn extract(path: &Path, limits: &ArchiveLimits, root: &StagingDir,
               want: impl FnMut(&Path) -> bool) -> Result<(), ArchiveError>;

/// Decision 10: the snapshot's text, after every member has been checked.
pub fn read_snapshot(path: &Path, limits: &ArchiveLimits) -> Result<String, ArchiveError>;

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// The filesystem: the file cannot be opened.
    Open { file: String, source: io::Error },
    /// The filesystem: a read of the file itself failed (`SourceProbe` saw it).
    SourceRead { file: String, source: io::Error },
    /// The content: corrupt gzip, a bad CRC or length, truncated tar, a malformed header.
    Malformed { file: String, source: io::Error },
    Violation { file: String, violation: ArchiveViolation },
    Limit { file: String, kind: LimitKind, limit: u64, at: LimitAt },
    /// The filesystem: `extract` could not write below the staging root.
    Write { file: String, member: String, source: io::Error },
}
impl ArchiveError {
    /// `Malformed`, `Violation` and `Limit`: the archive is refused.
    /// The other variants are filesystem failures.
    pub fn is_refusal(&self) -> bool;
}
pub enum LimitKind { Stream, Members, Member }
/// Where the limit was crossed. A stream limit can be crossed inside an
/// extension record or the trailing bytes, before or after any member exists.
pub enum LimitAt { Member(String), HeaderAfter(Option<String>) }
```

`ArchiveViolation` gains `NoTopDirectory`, `OutsideTopDirectory(String)`, `LinkOutsideZones(String)`, `AncestorNotDirectory { path: String, ancestor: String }`, `SnapshotMissing`, `SnapshotNotRegular` and loses `SymlinkEscape`. `SourceReader` wraps the `File` under the gzip decoder and records, in its `SourceProbe`, an error from the file's own read; an I/O error from the decoder or the tar parser is `SourceRead` when the probe holds one, `Limit { kind: Stream }` when `BudgetProbe` is exhausted, and `Malformed` otherwise.

- [ ] **Step 1: Failing tests** in `archive_reader_test.rs`, each building its archive in-test:
  - `top_directory_rule`: one top directory passes; two top directories, a regular file at the top level, and an archive with no members each refuse (`NoTopDirectory`, `OutsideTopDirectory`); `T/` with a top-level `._T` and `.DS_Store` passes and neither reaches the visitor (the macOS item's repack).
  - `link_zones`: these reach the visitor with their targets unchanged: the driftify standard profile's links `T/unmanaged/usr/local/bin/pm2 -> ../lib/node_modules/pm2/bin/pm2` and `T/unmanaged/opt/myapp/lib -> /usr/lib64/myapp`; `T/base-links/x -> /etc/y`; and a relative target that escapes each zone, `T/unmanaged/a -> ../../../../../etc/passwd` and `T/base-links/b -> ../../../x`.
  - `link_outside_zones_is_refused`: a link at `T/Containerfile`, `T/subscription/entitlement`, `T/subscription/metadata.json`, `T/inspection-snapshot.json`, `T/config/etc/x`, `T/repoless-packages/a.rpm` and `T/aggregate/unmanaged/<digest>` each refuses `LinkOutsideZones`, whatever the target (relative inside, absolute).
  - `component_checks`: `T/a/foo..bar` passes; `T/../x`, `T/a/../../x` and `/T/x` refuse.
  - `ancestor_consistency`, each pair in both orders: `T/unmanaged/d -> /tmp/x` and `T/unmanaged/d/f`; a regular `T/config/a` and `T/config/a/b`; each refuses `AncestorNotDirectory` naming both paths. A file below an implied directory that later arrives as a directory member passes.
  - `duplicates`: a repeated regular member, a repeated directory member, a regular then a link at one path, a directory then a regular at one path, and two `T/inspection-snapshot.json` each refuse (`DuplicatePath` or `TypeReplacement`).
  - `limits_table`, with small `ArchiveLimits`, one pair of rows per limit, each accepted exactly at the limit and refused one over, the refusal naming the limit and the member:
    - members: an archive of exactly `members` members, two of them a top-level `._T` and `.DS_Store`, passes; one more member refuses `Members` at that member. The skipped macOS members count.
    - member: a member of exactly `member_bytes` passes; `member_bytes + 1` refuses `Member` at that member.
    - stream: the test measures the archive's full decompressed length `L` with `flate2` alone; `stream_bytes = L` passes, `stream_bytes = L - 1` refuses `Stream`.
    - a PAX `size` record larger than the member limit over a ustar size of 0 refuses `Member`; GNU long-name records past the stream budget refuse `Stream` with `LimitAt::HeaderAfter`, not an allocation; a `GNUSparse` member refuses.
  - `malformed_archives`: a gzip stream with a flipped byte in its deflate data, a tar cut off inside a member (gzip closed properly), a header with a bad checksum, and a valid tar with a corrupted gzip CRC each give `Malformed`; a path that is a directory gives `SourceRead`; a missing path gives `Open`. `is_refusal` is true for the first four only.
  - `snapshot_rule`, through `read_archive` and `read_snapshot`: the snapshot directly under `T` is returned by `read_snapshot`; one at `T/unmanaged/x/inspection-snapshot.json` alone gives `SnapshotMissing`; a directory at the name gives `SnapshotNotRegular`; a refused member after the snapshot still refuses.
  - `extract_writes_inert_links`: `extract` into a `StagingDir` writes both driftify links and both escaping links with `read_link` equal to the member's target, and refuses a link member followed by a member below it with `AncestorNotDirectory` even when `want` rejects both.
  - `error_text_escapes_member_names`: a member name holding `\n` and `\x1b` appears escaped in the error's `Display`.
  - `committed_fixtures_pass_the_reader`: `testdata/e2e-fixture.tar.gz` and the three `tests/e2e/fixtures/factor-topology/*.tar.gz` pass `read_archive` and `read_snapshot` (it fails until Task 4 repacks them; Task 2 commits it `#[ignore]`d with that reason, and Task 4 removes the `#[ignore]`).
  - `real_scan_tarballs_pass_the_reader`, `#[ignore]`: every `*.tar.gz` below `INSPECTAH_REAL_TARBALLS` passes `read_archive`, `extract` and `read_snapshot`, and the test fails if it finds none. It checks the archive layer only, not the snapshot schema, so older captures count.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration archive_reader`. Expected: compile errors.
- [ ] **Step 3: Implement.** Move the primitives unchanged in behavior except `SeenPaths`, which refuses a repeated directory and keeps the implied directories of the ancestor rule. `read_archive` wraps the file in `SourceReader`, the gzip decoder in `BudgetReader`, counts members (skipped macOS members included), checks `entry.size()` (which a PAX `size` overrides) against the member limit before the visitor reads data, and drains the stream to its end after the last member.
- [ ] **Step 4: Run** the filter and, with `INSPECTAH_REAL_TARBALLS` set to the directory the orchestrator names, `cargo test -p inspectah-pipeline --test integration real_scan_tarballs -- --ignored`. Expected: PASS; report the count of tarballs read. A corpus tarball that fails is reported with its rule and member, and the task stops for the orchestrator.
- [ ] **Step 5: Commit** `feat(pipeline): one streaming reader for inspectah tarballs`.

### Task 3: The writer checks the limits; refine's upload cap

Depends on Task 2.

**Files:**
- Modify: `crates/pipeline/src/render/tarball.rs`: `create_tarball(source, tarball, prefix, limits: &ArchiveLimits) -> Result<(), PackError>`. `PackError` is owned by pipeline, beside the limits it names, so `inspectah-core` (which pipeline depends on) does not have to know `LimitKind`:
  ```rust
  #[derive(Debug, thiserror::Error)]
  pub enum PackError {
      #[error(transparent)]
      Render(#[from] RenderError),
      Limit { file: String, kind: LimitKind, limit: u64, at: LimitAt },
  }
  ```
  `RenderError` in `inspectah-core` is unchanged.
- Modify: `crates/pipeline/src/orchestrate.rs` (`PipelineError::Pack(#[from] PackError)`), `crates/cli/src/commands/aggregate.rs` (passes `ArchiveLimits::SCAN`)
- Modify: `crates/cli/src/commands/scan.rs` (passes `ArchiveLimits::SCAN`; a `Member` limit on an `unmanaged/` member suggests `--exclude-path <path>`)
- Modify: `crates/web/src/lib.rs`: `UPLOAD_RPM_LIMIT_BYTES: u64 = ArchiveLimits::SCAN.member_bytes`; the route's `DefaultBodyLimit` is `UPLOAD_REQUEST_LIMIT_BYTES`, the RPM limit plus `UPLOAD_FRAMING_ALLOWANCE_BYTES` (64 KiB, the boundary lines and part headers of the one field the route takes). `crates/web/src/upload.rs`: `stage` counts the field's bytes in its chunk loop and returns 413 naming the 256 MiB RPM limit at the first byte past it; dropping the part file removes it.
- Modify: `crates/web/tests/api_test.rs` (the request-limit test uses `UPLOAD_REQUEST_LIMIT_BYTES`)
- Test: `crates/pipeline/src/render/tarball.rs` unit tests, `crates/web/tests/api_test.rs`

- [ ] **Step 1: Failing tests.**
  - `writer_refuses_what_the_reader_refuses`, with small limits, one pair per limit, each accepted exactly at the limit and refused one over:
    - member: a staged file of exactly `member_bytes` is written and passes `read_archive` with the same limits; one byte more fails `Limit { kind: Member }` at that member.
    - members: a tree that packs to exactly `members` members (the top directory counts) is written and passes; one more file fails `Members` at the member that would be one too many.
    - stream: the test packs a tree once with large limits and measures its decompressed length `L`; packing it with `stream_bytes = L` writes it and it passes `read_archive` with `L`; `stream_bytes = L - 1` fails `Stream` at the member being written, or `HeaderAfter(<last member>)` when the end-of-archive blocks cross it.
    - every failure leaves no tarball file behind.
  - `upload_rpm_limit_is_the_member_limit` in `api_test.rs`, with complete multipart bodies streamed in chunks: an RPM of exactly 268,435,456 bytes uploads (200) and is staged at that size; one of 268,435,457 bytes gives 413 and leaves the upload directory empty.
  - The existing `upload_over_the_route_limit_is_413_and_leaves_no_part_file` keeps its truncated-body cases, at `UPLOAD_REQUEST_LIMIT_BYTES`.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --lib tarball` and `cargo test -p inspectah-web --test integration upload`. Expected: FAIL.
- [ ] **Step 3: Implement.** Member count and each file's size from the walk, before writing; stream bytes counted by a counting writer between `tar::Builder` and the gzip encoder, so the writer counts every decompressed byte, end-of-archive blocks included, as the reader does. Production callers pass `ArchiveLimits::SCAN`. On failure remove the partial file.
- [ ] **Step 4: Run** the same filters, `cargo test -p inspectah-cli --test integration scan`, and `cargo test -p inspectah-cli --bin inspectah aggregate`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(pipeline)!: refuse to write a tarball over the read limits`.

### Task 4: Refine load streams the snapshot

Depends on Task 2. Closes the macOS item, the duplicate half of the refine extraction item, and the load half of the refine errors item.

**Files:**
- Modify: `crates/refine/src/tarball.rs`: `pub fn from_tarball_with_limits(path, &ArchiveLimits)` calls `archive::read_snapshot`; `from_tarball(path)` passes `ArchiveLimits::SCAN`. `extract_safe`, `extract_safe_with_budget`, `flatten_if_needed`, the file-based `read_snapshot`, `MAX_UNPACKED_SIZE`, `MAX_FILE_COUNT`, `MAX_SINGLE_FILE`, `STREAM_OVERHEAD_PER_ENTRY` go; `MAX_STREAM_SIZE` and `stream_error` go once Task 5 drops their last caller.
- Modify: `crates/refine/src/types.rs` (`impl From<ArchiveError> for RefineError`: `ArchiveSafety` when `is_refusal()`, so `Malformed`, `Violation` and `Limit`; `TarballError` for `Open`, `SourceRead` and `Write`)
- Modify: `testdata/e2e-fixture.tar.gz`, `tests/e2e/fixtures/factor-topology/{app,db,web}-servers.tar.gz`: repacked under one top directory named after the file's stem (`e2e-fixture/`, `app-servers/` and so on), with `tar` on the Mac and `COPYFILE_DISABLE=1`, so no `._` members
- Modify: refine tests that build archives without a top directory (`crates/refine/tests/{tarball_test,session_test,helpers/mod}.rs` and the unit tests in `tarball.rs`)
- Test: `crates/refine/tests/tarball_test.rs`, `crates/refine/tests/testdata_tarballs_load.rs`, `crates/pipeline/tests/archive_reader_test.rs` (`committed_fixtures_pass_the_reader` loses its `#[ignore]`)

- [ ] **Step 1: Failing tests.**
  - `macos_repack_loads`: a scan tarball with top-level `._T` and `.DS_Store` loads.
  - `root_level_snapshot_is_refused`: a snapshot with no top directory gives `ArchiveSafety`.
  - `duplicate_snapshot_is_refused`: two snapshot members give `ArchiveSafety` (today the last one wins).
  - `link_outside_zones_refused_at_load`: a link at `T/config/etc/x` gives `ArchiveSafety`.
  - `malformed_archive_is_archive_safety`: corrupt gzip, a truncated tar and a header with a bad checksum each give `ArchiveSafety`, not `TarballError` (today: `TarballError`, 500); a directory given as the tarball gives `TarballError`.
  - `load_creates_no_staging_directory`: the test re-runs its own test binary as a child, filtered to one `#[ignore]`d child test and with `TMPDIR` set to a path that does not exist; the child calls `from_tarball` on a valid tarball and must return `Ok`. Today it fails at `StagingDir::new`, which is the failure Step 2 must show.
  - Port `extension_records_past_the_stream_budget_are_refused` to `from_tarball_with_limits`.
  - `testdata_tarballs_load` passes on the repacked fixture.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --test integration tarball`. Expected: FAIL, `load_creates_no_staging_directory` for the reason above.
- [ ] **Step 3: Repack the fixtures and verify.** Before committing them, a `python3 -I` check reads each old and new fixture with `tarfile` and compares, for every member after removing the new top directory: name, type, mode, size, the SHA-256 of regular contents, and link target. The two lists are equal except the new top-directory member; the check's output goes in the task report.
- [ ] **Step 4: Implement.** Delete the throwaway extraction and its two tests: Task 2's `extract_writes_inert_links` covers `a_directory_member_below_a_link_is_refused`, and Task 7 ports `read_only_directories_receive_their_files_and_keep_their_modes` to build.
- [ ] **Step 5: Run** the filter, `cargo test -p inspectah-refine --test integration testdata_tarballs`, `cargo test -p inspectah-pipeline --test integration committed_fixtures`, and `cargo test -p inspectah-cli --test integration refine`. Expected: PASS.
- [ ] **Step 6: Commit** `fix(refine)!: load the snapshot from the stream, one top directory, no duplicates`.

### Task 5: Refine export on the reader, one error kind

Depends on Task 4. Closes the refine errors item with Task 4.

**Files:**
- Modify: `crates/refine/src/session.rs`: `extract_payload_dirs_with_budget` becomes `pub(crate) fn extract_payload_dirs_with_limits(.., limits: &ArchiveLimits)`, a `read_archive` visitor that keeps today's routing and writes (the allowlists, the repo-less one-component and regular-file checks, the store digest and regular-file checks, `PayloadModes`, `STORE_FILE_MODE`, the directory modes at the end); its own prefix cut, `classify`, `SeenPaths` and `BudgetReader` go, since the reader does them, and every member is still checked whatever the visitor routes. Production passes `ArchiveLimits::SCAN`. The visitor's refusal of a source member maps to `ArchiveSafety`; its own write failures below the export directory stay `TarballError`. The export's pack step takes `&ArchiveLimits` (production `SCAN`) and maps `PackError::Limit` to `ArchiveSafety` and `PackError::Render` to `TarballError`. `write_aggregate_variants` passes its I/O error text through `sanitize_path_for_log`.
- Test: the export unit tests in `session.rs`, `crates/refine/tests/export_contract_test.rs`, `crates/web/tests/api_test.rs`

- [ ] **Step 1: Failing tests.**
  - `export_source_refusals_are_archive_safety`: a source tarball with a repo-less member that is a link, a store key that is not a digest, a duplicate unmanaged member, one over the stream limit, corrupt gzip, a truncated tar and a header with a bad checksum each give `ArchiveSafety`, not `TarballError`.
  - `export_refuses_unchecked_prefix`: a member `../unmanaged/x` is refused (today it is cut to `unmanaged/x`).
  - `export_writer_limit_is_archive_safety`: with small limits on the pack step, an export over the member limit gives `ArchiveSafety` naming the member and leaves no tarball; an unwritable destination stays `TarballError`.
  - `variant_write_error_is_sanitized`: a variant path below a symlinked ancestor, holding a control character, gives an error whose text has the character escaped.
  - `export_of_malformed_source_is_400` in `api_test.rs`: a session whose source tarball is replaced by a truncated one after loading answers the export request with 400 and the refusal text.
  - The existing export tests pass unchanged apart from the variant they match.
- [ ] **Step 2: Run** `cargo test -p inspectah-refine --lib extract_payload`, `cargo test -p inspectah-refine --lib export`, `cargo test -p inspectah-refine --test integration export` and `cargo test -p inspectah-web --test integration export`. Expected: FAIL.
- [ ] **Step 3: Implement.** `read_archive` rejects a whole archive that build would reject, so an export now refuses a source tarball with a link outside the zones even where the export takes nothing from that member.
- [ ] **Step 4: Run** the same filters. Expected: PASS.
- [ ] **Step 5: Commit** `fix(refine): read export sources through the shared reader, one refusal kind`.

### Task 6: Aggregate on the reader; the agreement table

Depends on Tasks 4 and 5 (the table calls their entry points). Closes the aggregate item.

**Files:**
- Create: `crates/pipeline/src/fleet_input.rs`: `pub fn load_snapshot(path, &ArchiveLimits) -> Result<InspectionSnapshot, FleetInputError>`, today's `load_snapshot_from_tarball` on `archive::read_snapshot` then `InspectionSnapshot::load`, with its raw-redaction normalization. `FleetInputError` is `Archive(ArchiveError)` or `Parse(String)`.
- Modify: `crates/pipeline/src/fleet_payloads.rs`: `read_entries` becomes a `read_archive` visitor; `INPUT_STREAM_BUDGET` goes; `read_input_with_limits(.., &ArchiveLimits) -> Result<Vec<PayloadWarning>, ArchiveError>` returns `Err` only for `ArchiveError::Limit` (after discarding the input's incoming entries); any other refusal stays `PayloadWarning::InputRefused`. The warnings for non-regular keyed members and RPMs stay.
- Modify: `crates/cli/src/commands/aggregate.rs`: the input loop becomes `load_inputs(paths, &ArchiveLimits)` and the payload loop `read_payloads(store, hosts, &ArchiveLimits)`, both `anyhow::Result`, called with `ArchiveLimits::SCAN`. A `Limit` from either fails the run with the file, the limit and the member, and no output is written (decision 6). A snapshot read that fails any other way keeps today's handling: the input is skipped with a warning, and `--strict` fails the run.
- Modify: aggregate tests that build archives without a top directory (`crates/cli/tests/fleet_payload_store_test.rs`, the unit tests in `aggregate.rs`)
- Create: `crates/refine/src/archive_agreement_tests.rs` (`#[cfg(test)] mod archive_agreement_tests;` in `crates/refine/src/lib.rs`), holding the crafted archives and the table
- Test: `crates/pipeline/tests/fleet_input_test.rs` (new), `crates/cli/src/commands/aggregate.rs` unit tests, `crates/cli/tests/{fleet_payload_store,aggregate_input_warning}_test.rs`, `crates/refine/src/archive_agreement_tests.rs`

- [ ] **Step 1: Failing tests.**
  - `aggregate_snapshot_rule` in `fleet_input_test.rs`: an unmanaged file named `inspection-snapshot.json` before the real one is not taken (today the first match at any depth wins); two snapshots are refused; a snapshot that is a link or a directory is refused.
  - `limit_breach_fails_the_run` in the `aggregate.rs` unit tests, with small limits: `load_inputs` over an input past the member-count limit, and `read_payloads` over an input whose payload read crosses the stream limit, each return `Err` naming the file, the limit and the member; neither becomes a warning, with or without `--strict`.
  - `aggregate_limit_fails_the_run` in `aggregate_input_warning_test.rs`, through the binary at production limits: an input of 10,001 empty members makes `inspectah aggregate` exit non-zero naming the 10,000-member limit and the member, and write no tarball; an input with a duplicate member is skipped with a warning naming the member, as before.
  - The schema refusal tests (`schema 25 is refused` and the rest) pass with their archives under a top directory.
  - `every_reader_refuses_alike` in `archive_agreement_tests.rs`, four readers for now (`from_tarball_with_limits`, `extract_payload_dirs_with_limits` with the archive's own snapshot and no uploads, `fleet_input::load_snapshot`, `PayloadStore::read_input_with_limits`), each given the same small limits. Every refusal row gives a refusal from every reader naming the same member and rule (for the payload reader, an `InputRefused` warning or, for a limit, `Err`):

    | Row | Expected |
    |---|---|
    | no member; two top directories; a regular file at the top level | `NoTopDirectory`, `OutsideTopDirectory` |
    | `T/../x`; `/T/x` | `PathTraversal`, `AbsolutePath` |
    | a link at `T/config/etc/x` | `LinkOutsideZones` |
    | `T/unmanaged/d -> /tmp/x` and `T/unmanaged/d/f`, both orders; regular `T/misc/a` and `T/misc/a/b`, both orders | `AncestorNotDirectory` |
    | a repeated regular member; a repeated directory member; a directory then a regular at one path | `DuplicatePath`, `TypeReplacement` |
    | no snapshot; a directory at the snapshot name; a second snapshot; a snapshot that is a link | `SnapshotMissing`, `SnapshotNotRegular`, `DuplicatePath`, `LinkOutsideZones` |
    | a sparse member; a hardlink; a FIFO | `SpecialFileType`, `Hardlink` |
    | one member over the member limit; one over the count; one byte over the stream; a PAX `size` override; GNU long-name records past the stream | `Limit` of each kind |
    | corrupt gzip; a truncated tar; a header with a bad checksum | `Malformed` |

    Each row that does not fix its own path runs twice: with the offending member before the snapshot, and after it under `T/misc/`, a path outside export's allowlists and aggregate's payload keys. The accepted rows load in every reader and, where the reader writes, keep each link's target: both driftify links, the escaping relative targets of each zone, absolute targets in each zone, `T/a/foo..bar`, a macOS repack, and each limit's at-limit archive.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration fleet_input`, `cargo test -p inspectah-cli --bin inspectah aggregate`, `cargo test -p inspectah-cli --test integration aggregate`, `cargo test -p inspectah-cli --test integration fleet_payload` and `cargo test -p inspectah-refine --lib archive_agreement`. Expected: FAIL.
- [ ] **Step 3: Implement.** The snapshot read checks every member, so in production the payload read meets only archives that passed; a refusal there means the file changed between the two reads, and a limit refusal still fails the run.
- [ ] **Step 4: Run** the same filters. Expected: PASS.
- [ ] **Step 5: Commit** `fix(aggregate): bound the tarball read, fail on a limit, one snapshot at the expected path`.

### Task 7: Build on the reader, links in the links tar

Depends on Landing A. Closes the build link and build budget items.

**What build does with links** (decision 12):
- **Which links.** The links tar holds `carried_unmanaged_links(snap)`: every unmanaged link today's Containerfile carries, through a directory `COPY` or an `ln -sfn` line. That is an included, not withheld, link from `rendered_files` with a non-empty target that is either inside a directory `COPY` or passes `symlink_refusal`. A link with no recorded target keeps its `# SYMLINK: ... unknown` comment, and a refused link no directory `COPY` carries keeps its `# FIXME`; neither is in the tar. `unmanaged_file_lines` and build both call `carried_unmanaged_links`, so the section and the tar agree by construction.
- **`base-links/` links are not carried.** The renderer stages `base-links/` where no `COPY` reads it, and the Containerfile's FIXME says its files are not copied, so nothing under `base-links/` reaches the image today, links included. Build drops those link members: it neither writes them to disk nor puts them in the tar. The build line therefore names `unmanaged/` only.
- **Streamed, never extracted.** Build reads the archive once with `read_archive`. Directory and regular members go to `Extractor`, the writer half of `extract`; every link member is held in memory (path, target, mode, mtime) and never written to the client filesystem; the snapshot member's text is kept. After the stream ends, build parses the snapshot, takes `carried_unmanaged_links`, and writes the links tar from the held members. This is the chosen route because it keeps links off the client filesystem entirely: a Windows client, where extraction writes links only under `#[cfg(unix)]`, carries them the same as Linux and macOS; the extracted `unmanaged/` holds regular files only, so no directory `COPY` meets a link on any build path; and it uses the shared reader's one pass, with no second read of the tarball. Links are bounded by the member limit, so holding them in memory is small.
- **Agreement with the tarball.** A carried link with no link member at `unmanaged/<path>`, or whose member target differs from the snapshot's `link_target`, fails `PreflightFailed` naming the path: the tarball and its Containerfile disagree. A link member under `unmanaged/` that is not carried is dropped like a `base-links/` link. A top-level member named `unmanaged-links.tar` or `unmanaged-links.txt` fails `PreflightFailed` naming it, so the archive cannot supply its own.
- **The tar.** `unmanaged-links.tar` at the context root, uncompressed, symlink entries only: no directory or regular entries, so the extraction changes no directory that a `COPY` or the base made. Entry path is the image path without its leading `/` (`opt/myapp/lib`). Fixed header fields: GNU headers through `tar::Builder::append_link`, which writes GNU long-name and long-link records for a path or target over 100 bytes; uid and gid 0 and empty user and group names, the owner `COPY` gives every unmanaged path today, since the renderer emits no `--chown` on unmanaged lines and the ownership section's `chown -h` runs after the `ADD` as it runs after the `COPY` today; mode the scanned member's header mode masked to `0o7777`; mtime the scanned member's header mtime; device fields zero. Entries sorted by path bytes. ADD keeps the header owner and does not apply `--chown` to an extracted archive (buildah v1.45.2 `add.go` and `copier`), which is why the header owner must be the `COPY` owner.
- **The list.** `unmanaged-links.txt` beside it: one `/<path> -> <target>` per line, in the tar's order, each line ending in `\n`, path and target escaped as the Global Constraints escape member paths, so a line break in a target cannot split a line.
- **Neither file** is written when no link is carried, and the renderer emits no section.
- **The line.** `BuildReport::links_carried` holds the count; the CLI prints `Carrying N symlinks from unmanaged/ in unmanaged-links.tar (see unmanaged-links.txt)` when it is above 0 (`1 symlink` for one), from the same code on every platform.

**Rendered section**, appended to the unmanaged section after its last `COPY unmanaged/` line and before the `/srv` comments, and so before the ownership section. The `RUN mkdir -p` line renders only when a carried link's directory is made by no `COPY` (`link_directory_destinations`, the directories today's `ln` lines make, which `verify-base.sh` already lists); the archive holds no directory entries, so that line keeps the parent explicit, as today:

```
# Symlinks from the scanned host, kept with their original targets.
# ADD unpacks the archive inside the build; a plain COPY loses
# links whose targets do not exist on the build machine.
# Listed in unmanaged-links.txt.
RUN mkdir -p -- /usr/local/tools
ADD unmanaged-links.tar /
```

**Files:**
- Modify: `crates/pipeline/src/archive/mod.rs`: `pub struct Extractor<'r>` (`new(&'r StagingDir)`, `write(&mut self, Member<'_>) -> Result<(), ArchiveError>`, `finish(self) -> Result<(), ArchiveError>`, which applies the deferred directory modes); `extract` becomes `read_archive` plus `Extractor`, unchanged in behavior. `Member::Symlink` gains `mode: u32` and `mtime: u64` from the header.
- Modify: `crates/pipeline/src/build/mod.rs`: `pub fn extract_context(tarball: &Path, limits: &ArchiveLimits, staging: &StagingDir) -> Result<ContextReport, BuildOutcome>`, the streamed read above; a refusal becomes `PreflightFailed` naming the file, the member and the rule, and a filesystem failure today's extraction error. `ContextReport { links_carried: usize }` feeds `BuildReport::links_carried`. `plan_and_execute` calls it with `ArchiveLimits::SCAN`. Without `--keep-context`, `staging` is today's `StagingDir`. With it, `staging` is `StagingDir::new_in(<cache>/inspectah/builds)`, renamed to `build-<pid>` after extraction and kept with `StagingDir::keep`; an existing non-empty target fails the rename and gives today's preflight message. The "exists and is non-empty" pre-check goes.
- Create: `crates/pipeline/src/build/links_tar.rs`: `pub struct LinkEntry { path, target, mode, mtime }`, `pub fn write_links_tar(context: &Path, links: &[LinkEntry]) -> io::Result<()>`, writing both files.
- Modify: `crates/pipeline/src/render/unmanaged.rs`: `pub const UNMANAGED_LINKS_TAR: &str = "unmanaged-links.tar"`, `pub const UNMANAGED_LINKS_LIST: &str = "unmanaged-links.txt"`, `pub fn carried_unmanaged_links(snap) -> Vec<&UnmanagedFile>`; `unmanaged_file_lines` emits the section above in place of the `ln -sfn` lines.
- Modify: `crates/pipeline/src/staging.rs` (`new_in(parent) -> io::Result<Self>`, `keep(self) -> PathBuf`)
- Modify: `crates/cli/src/commands/build.rs` (the line)
- Delete: `crates/pipeline/src/build/extract.rs` (`TarballExtractor`); `mod extract` from `build/mod.rs`
- Modify: test callers of `TarballExtractor` extract with `archive::extract` into a `StagingDir`: `crates/pipeline/tests/{ownership_contract,build_subscription,directory_mode_export}_test.rs`, `crates/pipeline/src/render/tarball.rs` tests, `crates/cli/tests/{directory_mode_refine_export,copy_source_exists,read_only_directory_open,unmanaged_redaction}_test.rs`, `crates/cli/tests/support/{sysctl_hosts,unit_hosts}.rs`
- Modify: `crates/refine/src/archive_agreement_tests.rs` (build's column); the insta snapshots and expected Containerfiles that hold an unmanaged `ln -sfn` line or a directory `COPY` carrying a link
- Test: `crates/pipeline/src/render/unmanaged.rs` unit tests, `crates/pipeline/tests/build_links_tar_test.rs` (new), `crates/pipeline/tests/build_subscription_test.rs`, `crates/cli/tests/build_cli_test.rs`, `crates/refine/src/archive_agreement_tests.rs`

- [ ] **Step 1: Failing tests.**
  - `links_section_renders_only_when_links_are_carried` (renderer unit test): a snapshot with no carried link renders no section and no mention of `unmanaged-links`; one with a dangling link inside a directory `COPY` and a link in a directory no `COPY` makes renders exactly the section above, after the last `COPY unmanaged/` line and before the ownership section, with the one `RUN mkdir -p` naming only the second link's directory; a snapshot of links only, with no regular unmanaged file, renders the section without a `COPY unmanaged/` line. No unmanaged line holds `ln -sfn` or `--chown`.
  - `carried_links_are_todays_links`, a table over `carried_unmanaged_links`: in are a link inside a directory `COPY` (one with a control character in its target included, as the `COPY` carries it today) and a link outside one that passes `symlink_refusal`; out are a link with no target, a refused link outside any directory `COPY`, an excluded link, a withheld link, a link staged under `base-links/` and a link under `/srv`. The out cases keep today's comments.
  - `links_tar_matches_the_scan` in `build_links_tar_test.rs`, from a tarball built in-test with a snapshot carrying both driftify links, a dangling absolute link, a 16-level relative link, a link whose target is over 100 bytes and one whose path is over 100 bytes, plus a refused link no `COPY` carries and a link under `base-links/`: `extract_context` writes `unmanaged-links.tar` whose entries, read with `tar::Archive`, are exactly the carried links, each a symlink entry with the member's target, uid 0, gid 0, empty user and group names, and the mode and mtime of the scanned member's header, sorted by path, with no directory or regular entry. `links_carried` is the carried count.
  - `links_tar_is_byte_identical`: two extractions of the same tarball into different staging directories, and one of a tarball holding the same members in reverse order with a different archive mtime on its directories, give byte-identical `unmanaged-links.tar` and `unmanaged-links.txt`.
  - `links_list_matches_the_tar`: each line of `unmanaged-links.txt` is `/<path> -> <target>` for the tar entry at the same position; a target holding `\n` appears escaped on one line.
  - `no_link_reaches_the_client_filesystem`: after `extract_context`, a walk of the staging directory with `symlink_metadata` finds no symlink, under `unmanaged/` and `base-links/` included, and the regular files beside the links are written.
  - `no_carried_links_no_files`: a tarball whose snapshot carries no link writes neither file and reports 0.
  - `carried_link_must_match_the_tarball`: a snapshot carrying a link the archive does not hold, and one whose member target differs, each fail `PreflightFailed` naming the path, and no podman command is built (dry run).
  - `links_tar_name_is_reserved`: a member `T/unmanaged-links.tar`, and one `T/unmanaged-links.txt`, each fail `PreflightFailed` naming the member.
  - `build_reports_carried_links` in `build_cli_test.rs`, dry run: a tarball carrying 3 links prints `Carrying 3 symlinks from unmanaged/ in unmanaged-links.tar (see unmanaged-links.txt)`, one carrying 1 prints `Carrying 1 symlink from unmanaged/ in unmanaged-links.tar (see unmanaged-links.txt)`, one carrying none prints no such line.
  - `build_accepts_fleet_links`: a tarball holding the two driftify links and an escaping relative link in each zone passes `extract_context` (today: `symlink escape`); the unmanaged links are in the links tar with their targets.
  - `build_accepts_dotdot_in_a_name`: `T/config/etc/foo..bar` extracts (today: path traversal).
  - `build_refuses_sparse`: a `GNUSparse` member refuses (today: written as regular).
  - `subscription_link_is_refused_before_podman`: `T/subscription/entitlement -> /home` gives `PreflightFailed` naming the member, and no podman command is built (dry run).
  - `keep_context_extracts_through_staging`: with `--keep-context` the kept directory holds the tree, `unmanaged-links.tar` and `unmanaged-links.txt`, no staging directory is left beside it, and a pre-existing non-empty `build-<pid>` fails with the preflight message.
  - `every_reader_refuses_alike` gains build's column, `extract_context` into a `StagingDir` with the table's small limits: every refusal row refuses naming the same member and rule, and every accepted row passes and leaves no link in the staging directory.
  - `real_scan_tarballs_build_extract`, `#[ignore]`: every `*.tar.gz` below `INSPECTAH_REAL_TARBALLS` passes `extract_context`, holds a `Containerfile`, and, when its Containerfile has the links section, an `unmanaged-links.tar` whose entries are its snapshot's carried links; the test fails if it finds no tarball.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --lib unmanaged`, `cargo test -p inspectah-pipeline --test integration build_links_tar`, `cargo test -p inspectah-pipeline --test integration build_subscription`, `cargo test -p inspectah-cli --test integration build_reports` and `cargo test -p inspectah-refine --lib archive_agreement`. Expected: FAIL.
- [ ] **Step 3: Implement.** Port `read_only_directories_receive_their_files_and_keep_their_modes` to build's path. Update the insta snapshots with `cargo insta review`, accepting only changes to the unmanaged links lines, and the expected Containerfiles the same way; report the list.
- [ ] **Step 4: Run** the filters, `cargo test -p inspectah-cli --test integration build`, and with `INSPECTAH_REAL_TARBALLS` set, `cargo test -p inspectah-pipeline --test integration real_scan_tarballs_build -- --ignored`. Expected: PASS; report the count of tarballs and of carried links.
- [ ] **Step 5: Commit** `fix(build)!: carry unmanaged links in an archive the Containerfile adds`.

## After the landings

### Task 8: Real host, end to end

Hosts: the rhel9 and rhel10 test VMs, reverted to their clean snapshots before use (`process-docs/skills/real-host-validation-runs.md`). Build `inspectah` from `main` after Landing B. Record every command and its output.

- [ ] **Step 1:** On each VM after `driftify --profile standard`: `inspectah scan --include-unmanaged`; `inspectah aggregate` over that scan and a second one; `inspectah build` of the single-host scan and of the fleet tarball, as root. Both builds succeed and print the links line. In each image, every line of the context's `unmanaged-links.txt` (from `--keep-context`) is checked: `test -L` holds, `readlink` gives the listed target, `stat -c '%u:%g %a'` gives the owner the Containerfile's ownership section sets for that path (0:0 unless a `chown -h` line names it) and mode 777, the mode the scan recorded, since Linux keeps no mode of its own for a link. `/opt/myapp/lib` and the npm bin links are among them.
- [ ] **Step 2:** Refine the fleet tarball, export it untouched, load the export back into refine, and `inspectah build` it.
- [ ] **Step 3:** On the Mac, repack a scan tarball with macOS `tar` (no `COPYFILE_DISABLE`), and check that refine and aggregate load it, and that `inspectah build` through podman-remote builds it with the unmanaged links still links in the image.
- [ ] **Step 4: podman-remote and rhel9 from a fleet tarball with dangling links.** Copy Step 1's rhel9 fleet tarball to the Mac and check that its `unmanaged/` holds links whose targets do not exist on the Mac (`/opt/myapp/lib -> /usr/lib64/myapp` and the relative npm bin links). On the Mac, `inspectah build --keep-context` it through podman-remote against `podman-machine-default` as it is configured, without changing the machine or the connection; on rhel9, build the same tarball as root. In both images, check every line of `unmanaged-links.txt` as Step 1 does: a link, the scanned target, the owner and the mode. Any listed link that is missing or not a link fails the gate (Task 1).
- [ ] **Step 5: Report.** Any failure is fixed in a new worktree dispatch with a test that pins it, before Task 9.

### Task 9: Docs, CHANGELOG and skills

**Files:**
- Modify: `CHANGELOG.md` `## [Unreleased]`, per `process-docs/changelog-policy.md`:
  - Changed: **Breaking: one rule for reading inspectah tarballs**: `build`, `refine` and `aggregate` now read a tarball the same way. A tarball needs exactly one top directory, may hold links only under `unmanaged/` and `base-links/`, and no member or directory twice. A tarball may hold up to 590.1 MiB uncompressed, 10,000 members and 256 MiB per member; `build` and `aggregate` had no limit. A malformed or over-limit tarball fails, naming the member. Re-scan the host; for a file over 256 MiB, re-scan with `--exclude-path`.
  - Changed: **Breaking: unmanaged symlinks reach the image through an archive**: the Containerfile no longer recreates unmanaged links with `ln -sfn` or copies them with `COPY unmanaged/`. `inspectah build` writes every link the Containerfile carries into `unmanaged-links.tar`, listed in `unmanaged-links.txt`, and the Containerfile adds it with `ADD unmanaged-links.tar /`. To build by hand, start from `inspectah build --keep-context`, which keeps both files. Re-scan the host.
  - Changed: `inspectah aggregate` stops when an input exceeds a tarball limit, instead of skipping it.
  - Changed: a scan, aggregate or refine export that would exceed those limits fails, naming the member, instead of writing a tarball that cannot be read back.
  - Changed: refine accepts an RPM upload of up to 256 MiB, down from 500 MiB, so a refined export always loads back.
  - Fixed: `inspectah build` accepts tarballs with unmanaged links, fleet tarballs included, keeping each link's target.
  - Fixed: building with podman on a Mac keeps unmanaged links whose targets do not exist on the Mac, instead of leaving them out of the image without an error.
  - Fixed: a tarball repacked with macOS `tar` loads in `refine` and `aggregate` and builds.
  - Fixed: `inspectah build` accepts a file whose name contains `..`, such as `foo..bar`.
  - Fixed: refine reports a corrupt or truncated tarball as a refused tarball (400), not a server error.
- Modify: `docs/how-to/repoless-rpms.md` (the upload limit), `docs/reference/output-artifacts.md` (the tarball rules and limits, if it describes the tarball layout), `docs/how-to/build-bootc-image.md`: a note on why unmanaged links come from `unmanaged-links.tar` (podman on a Mac reads the build context over a file share that loses links whose targets do not exist on the Mac; `ADD` unpacks the archive inside the build, so every build path gets the same links), what `unmanaged-links.txt` lists, and that a hand `podman build` starts from `--keep-context`, plus the `--keep-context` text
- Modify: `process-docs/skills/archive-extraction-confinement.md`: rewrite around `crate::archive` (the primitives' new home, the three entry points, the reader rules including ancestor consistency and the stream drained to its end, the link zones, the top-directory rule, one `ArchiveLimits` passed by every entry point, the writer check and `PackError`, the refusal and filesystem error split, build streaming links into `unmanaged-links.tar` and writing none to disk, and why); the "session loader's limits" section becomes the shared limits; the sparse and stream-budget sections stay with the new paths
- Modify: `process-docs/skills/sensitive-tarball-gate.md` ("the checked-in fixtures have it at the root" is no longer true; aggregate no longer matches the basename at any depth)
- Modify: `process-docs/skills/codebase-layout.md` (`pipeline/src/archive/`, `pipeline/src/fleet_input.rs`, `build/extract.rs` gone), `process-docs/skills/index.md` if a skill is added or renamed
- Modify: `process-docs/plans/README.md` and this plan's marker, per the README's form

- [ ] **Step 1:** Write the changes. Each changelog entry at most 80 words. No em dashes, not "shape", not "immutable".
- [ ] **Step 2: Check.** `grep -rn "TarballExtractor\|build::extract\|list_tarball_entries\|flatten_if_needed\|INPUT_STREAM_BUDGET\|UPLOAD_LIMIT_BYTES\|500 MiB" docs process-docs/skills` returns nothing.
- [ ] **Step 3: Commit** (docs-only) `docs: document the shared tarball reader and its limits`.

---

## Backlog items

Read in the project's open backlog on 2026-12-13. The backlog is kept outside this repository; Task 9's report says which closed.

| Item | Still right | This plan |
|---|---|---|
| `inspectah-build-rejects-tarballs-with-unmanaged-symlinks` | Yes, and wider than written: fleet tarballs and relative `..` links are refused too. Once build accepts them, podman on a Mac drops the dangling ones (Task 1) | **Closes** (Task 7: accepted, and carried in the links tar) |
| `inspectah-build-extractor-has-no-stream-budget` | Yes; it misses build's acceptance of sparse members | **Closes** (Task 7, both halves) |
| `inspectah-refine-extraction-lacks-the-build-extractors-duplicate-member-and-link-target-checks` | Duplicate half yes; link half stale (it asks for build's old target rule) | **Closes** (Task 4: duplicates refused, no extraction; links follow decision 2) |
| `inspectah-aggregate-tarball-load-is-unbounded` | Yes; it misses the any-depth snapshot match | **Closes** (Task 6) |
| `inspectah-refine-archive-errors-map-inconsistently` | Yes | **Closes** (Tasks 4 and 5: every refusal, malformed archives and writer limits included, is `ArchiveSafety`; filesystem failures stay `TarballError`; sanitized I/O text). `UntrustedSnapshot` for snapshot paths stays: those are snapshot refusals, not archive ones |
| `inspectah-macos-repacked-tarball-fails-with-missing-inspection-snapshot` | Yes | **Closes** (Task 4, Task 8 Step 3) |
