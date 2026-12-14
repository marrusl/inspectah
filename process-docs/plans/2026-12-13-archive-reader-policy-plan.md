# Archive Reader Policy Implementation Plan

> ## Executed (2026-12-14)
>
> **Checkbox state below is not evidence.** Classified from the tree:
> - Landing A, one reader: `crates/pipeline/src/archive/` (`b95cd466d`,
>   `8ee06047b`), with its tests in `crates/pipeline/tests/archive_reader_test.rs`.
> - Landing B, links tar and build: `unmanaged-links.tar` written by
>   `render/links_tar.rs` (`9846abd5d`), `inspectah build` extracting
>   through the shared reader (`3f1071ec7`).
> - Fixes found after: symlink targets kept byte for byte (`34d9f9ca7`),
>   macOS metadata skipped by signature (`d5a5dd123`).
> - Docs, CHANGELOG and skills: the commit that carries this marker.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Every code task is test-first: write the failing test the task names, run it and see it fail for the stated reason, then implement.

**Goal:** inspectah reads its own tarballs through one streaming reader with one set of limits, one top-directory rule and one link rule, so build, refine and aggregate accept and refuse the same archives, and inspectah never writes an archive it will refuse to read.

**Architecture:** a new module `crates/pipeline/src/archive/` holds the confinement primitives (moved from `build/extract.rs`), `ArchiveLimits`, `ArchiveError`, and three entry points: `read_archive` (stream every member once, checked, to a visitor), `extract` (write the accepted members under a `&StagingDir`) and `read_snapshot` (stream the archive, keep the snapshot). Every archive rule lives in `read_archive`, whatever a caller's visitor or filter selects. The five production readers call them: build extract, refine load, refine export, aggregate snapshot, aggregate payloads. Each reader's entry point takes `&ArchiveLimits`; production passes `ArchiveLimits::SCAN` and tests pass small limits, so there is no operator flag. The tarball writer checks the same limits while it packs. No tarball holds a link under `unmanaged/`: wherever a Containerfile is rendered (a scan, an aggregate, a refine export), one renderer writes every link a directory `COPY unmanaged/...` would carry into `unmanaged-links.tar` beside it, which the Containerfile `ADD`s, so those links reach the image the same way on every build path and an extracted tarball is a complete build context. Build extracts and builds.

**Tech Stack:** Rust (`tar` 0.4.45, `flate2`, `thiserror`), test archives built in-test with `tar::Builder`.

**Design:** the archive reader options brief of 2026-12-13 (kept outside this repository), Option B with the B-small limits. The decisions below are the approved direction; the brief holds the alternatives. Line numbers were read at `30ccd18b`; the symbol name is the identifier.

## Decisions

All (Mark Russell, 2026-12-13).

1. **One reader.** Every production read of an inspectah tarball goes through `inspectah_pipeline::archive`. `list_tarball_entries` has test callers only, so it is deleted and its tests use `read_archive`.
2. **Links.** A link member is legal only below `unmanaged/` and `base-links/` (under the top directory). There it keeps the host's target, absolute or relative, and is written as-is and never followed. A link anywhere else is refused, whatever its target. This extends the 2026-11-09 link decision to build. Once Task 7 lands, the reader refuses a link under `unmanaged/` and only `base-links/` may hold one (Mark Russell, 2026-12-13). Task 7, which follows from decision 12, stops every writer staging a link under `unmanaged/` and narrows the zones to `base-links/` (Reader rules). Every scan made before then holds links under `unmanaged/` and is refused by every reader until it is re-scanned.
3. **One top-directory rule, and macOS metadata skipped by signature.** Exactly one top-level directory; every member sits under it. Top-level members named `._*` or `.DS_Store` are skipped by name (macOS repacks): no host file can sit there. Below the top directory, at any depth, a regular member whose final component starts with `._` and whose content starts with the AppleDouble magic `00 05 16 07` is skipped, and so is a regular `.DS_Store` whose content starts with the Finder magic `00 00 00 01 42 75 64 31` (`Bud1`). A member with either name and other content, or a link, directory or other non-regular member with either name, is an ordinary member under the other rules, so no host file is lost (Mark Russell, 2026-12-14). A skipped member is checked by every reader rule, counts as a member and counts against the stream limit, as the writer counts the host file it packed; it is only not visited, so no reader writes or holds it.
4. **Limits (B-small), no operator flag.** Decompressed stream 618,790,912 bytes (`512 MiB + 10,000 × 8 KiB`, today's `MAX_STREAM_SIZE`, about 590.1 MiB), 10,000 members, 268,435,456 bytes (256 MiB) per member. The snapshot is a member, so its cap is the member cap. Refine load's separate 512 MiB summed-size check goes: the stream limit bounds the same bytes.
5. **Over a limit, fail** with an error that names the limit and the member. Nothing is withheld to fit. This applies to the writer as well: a scan, aggregate or export that would exceed a limit fails.
6. **Aggregate fails the run on any limit breach** (stream, member count, member size), in its snapshot read and in its payload read. A limit breach is never a skipped input (Mark Russell, 2026-12-13).
7. **Refine maps every archive refusal to `ArchiveSafety` (400).**
8. **Refine's RPM upload cap is 256 MiB of RPM**, the member limit, so a refined export always loads back.
9. **Duplicates are refused by every reader**: any path that appears twice, a repeated directory included, and any type change (Mark Russell, 2026-12-13).
10. **One snapshot.** Exactly one `inspection-snapshot.json`, a regular member directly under the top directory. A second one is a duplicate; a link there is outside the link zones; a directory there, or none, is refused.
11. **Task 1 gates the plan.** If podman follows a link in any `COPY` case, the plan stops after Task 1 and the options go to Mark; build's response is decided after the check, not before it (Mark Russell, 2026-12-13).
12. **Links a directory `COPY` carried travel in an archive rendered with the Containerfile.** Task 1 measured podman on a Mac dropping links whose targets do not exist on the Mac from a directory `COPY`.
    - **The `ln -sfn` lines stay** (Mark Russell, 2026-12-13). A link today's Containerfile makes with `RUN mkdir -p -- <dir> && ln -sfn -- <target> <path>` is made inside the build, so the Mac drop never touched it, and its line is unchanged. `unmanaged-links.tar` carries only the links a directory `COPY unmanaged/...` would otherwise carry, which are the ones the drop loses. Regular files keep their plain `COPY unmanaged/...` lines.
    - **The archive is rendered where the Containerfile is rendered, not by build** (Mark Russell, 2026-12-13). `unmanaged-links.tar` and `unmanaged-links.txt` are written from the snapshot the Containerfile is rendered from, when a scan or the aggregate command writes its tarball and when refine exports one, so the tarball holds `Containerfile`, `unmanaged-links.tar` and `unmanaged-links.txt` side by side and a plain `podman build` of the extracted tarball works, as it does today. `inspectah build` extracts and builds: it parses no snapshot and writes no archive.

## Reader rules

What `read_archive` checks, in one pass, for every member whatever the caller selects:

- Decisions 2, 3, 4, 9 and 10.
- **Link zones:** `base-links/` only. Through Landing A the zones are `unmanaged/` and `base-links/`, because the scan, the aggregate command and refine's export still stage links under `unmanaged/`; Task 7 stops that and removes `unmanaged/` from the zones in the same commit. The zones are one constant, and the refusal text names them from it.
- **Component checks** by component (`confined_path`), never by substring: `T/a/foo..bar` passes, `T/../x`, `T/a/../../x` and `/T/x` refuse.
- **Type check:** `EntryKind::classify` stays the one type check, so sparse, hardlink, device, FIFO and unknown members are refused.
- **Ancestor consistency**, in both member orders: a member's ancestors are directories. A member below a path already seen as a link or a regular file is refused (`T/base-links/d -> /tmp/x`, then `T/base-links/d/f`), and a link or regular member at a path already seen as the ancestor of an earlier member is refused (`T/base-links/d/f`, then `T/base-links/d -> /tmp/x`). `SeenPaths` records each member's ancestors as implied directories to do this. An implied directory that later arrives as a directory member is not a duplicate; a second directory member is.
- **Stream to the end:** after the end-of-archive marker, `read_archive` reads the decompressed stream to its end through the budget, so trailing data counts against the stream limit and gzip's length and CRC check runs.

## Landings

| Landing | Tasks | Branch | Lands |
|---|---|---|---|
| Real host, podman links | 1 | none | done 2026-12-13, report only |
| A, one reader | 2 to 6 | `feat/archive-reader` | after Task 6 |
| B, the links tar and build | 7, 8 | `feat/links-tar-build-reader` | after Task 8 |
| Real host, end to end | 9 | none (runs `main` after Landing B) | report, plus fixes it finds |
| Docs | 10 | shared checkout, docs-only commits | after Task 9 |

Task 1 ran first, as its own dispatch with the VM skill. Its gate (decision 12) leaves Landing A's link rule as written; Task 7 moves the links a directory `COPY` carried into the links tar and narrows the rule, so Landing A starts now.

Out of scope: refine and the report listing links from the same data, and a post-build check that the image holds every link.

## Global Constraints

- **No compatibility code** (Mark Russell, 2026-11-20). No fallback to the old prefix rules, no acceptance of root-level snapshots, no load hints.
- **Error text** names the tarball's file name (not its directory), the member, and the rule or limit: `scan-web01.tar.gz is not an inspectah tarball: subscription/entitlement is a symbolic link; links are only accepted under base-links/`, `scan-web01.tar.gz exceeds the decompressed stream limit of 618790912 bytes (590.1 MiB) at unmanaged/opt/big.bin`. A limit is printed in bytes with its MiB value to one decimal; a count limit as the count. Member paths are archive-controlled: write them with control characters escaped (`str::escape_debug` on the lossy string).
- **Fixtures from real scans are never committed.** The corpus tests read a directory named by `INSPECTAH_REAL_TARBALLS`, outside the repository, and are `#[ignore]`d. Each corpus test fails when it finds no tarball, so it cannot pass vacuously. Committed tests build their archives in-test with synthetic names and contents.
- **Worktree discipline** (code tasks): work only in the worktree the orchestrator names. Before each Cargo command or `git commit`, unset `CARGO_TARGET_DIR` in the same shell. Iterate with `cargo test -p <crate> --lib <filter>`, `cargo test -p <crate> --test integration <filter>`, or for `inspectah-cli`, which has no library target, `cargo test -p inspectah-cli --bin inspectah <filter>`; a new integration test file is declared in that crate's `tests/main.rs`. Do not run fmt, clippy or the workspace suite separately: the pre-commit hook runs all three and refuses while a non-docs file is unstaged or untracked. Commit with `git add <paths>` and `git commit -F <file>`; report the hook's per-gate lines. Never `--no-verify`.
- **Docs task** (10) runs in the shared checkout, touches only paths in `.githooks/docs-only-paths`, `git add`s any new file, then `git commit --only <paths> -F <file>`.
- **Commits:** `type(scope): description`, imperative, body says why, one trailer `Assisted-by: <tool> (<model>)`, never `Co-Authored-By:`. No person or reviewer names in commits, comments or docs.
- **Rendered and error text** follows the voice rules: no em dashes, not "shape", not "immutable".

## Review Focus

1. **A fixed-name read that meets a link.** `Containerfile`, `subscription/*` and `inspection-snapshot.json` can never be links after extraction or in a streamed read. Tasks 2 and 8, `link_outside_zones_is_refused` (table over those names) and `subscription_link_is_refused_before_podman`.
2. **A limit that a crafted header slips past, or a boundary off by one.** A PAX `size` override, a GNU long-name record past the stream budget, and a sparse member are each refused; each limit accepts exactly at its value and refuses one over. Task 2, `limits_table`.
3. **Two readers that disagree.** One crafted archive per rule, in both member orders where order matters, gives the same refusal from all five readers. Tasks 6 and 8, `every_reader_refuses_alike`.
4. **A malformed archive reported as a server fault.** Corrupt gzip, truncated tar and a bad header are `ArchiveSafety` (400); only a failure of the filesystem itself is `TarballError`. Tasks 4 and 5.
5. **A write outside the staging root.** `extract` takes `&StagingDir` only; build's `--keep-context` extracts to staging and renames. Task 8, `keep_context_extracts_through_staging`.
6. **A writer that produces what the reader refuses.** Task 3, `writer_refuses_what_the_reader_refuses`; Task 7, `no_writer_stages_an_unmanaged_link`.
7. **A link that reaches the image some other way, twice, or not at all.** No tarball holds a link under `unmanaged/`, the links tar holds exactly the links a directory `COPY` would carry, each link is either a tar entry or an `ln -sfn` line, a refine edit changes the section, the tar and the list together, and the tar's headers never carry a uid, a time or an order from the machine that rendered it. Task 7, `carried_links_are_directory_copy_links`, `links_tar_matches_the_snapshot`, `links_tar_is_byte_identical`, `unmanaged_links_on_both_export_paths`, `refine_export_reflects_link_edits`, and `plain_podman_build_of_the_extracted_tarball` with a podman stand-in in the repository; Task 9 on podman-remote, with a plain `podman build`, and on rhel9.

---

## File structure

| File | Responsibility |
|---|---|
| `crates/pipeline/src/archive/mod.rs` (new) | `ArchiveLimits`, `ArchiveError`, `LimitKind`, `LimitAt`, `Member`, `read_archive`, `extract`, `read_snapshot`, the reader rules (Task 2); the link zones narrow to `base-links/` (Task 7) |
| `crates/pipeline/src/archive/confine.rs` (new) | `EntryKind`, `ArchiveViolation`, `ConfinedRel`, `confined_rel`, `confined_path`, `is_single_normal_component`, `create_confined_dir`, `SeenPaths`, `BudgetReader`, `BudgetProbe`, `DeferredDirectoryModes`, moved from `build/extract.rs`; `SourceReader`, `SourceProbe` (new) (Task 2) |
| `crates/pipeline/src/build/extract.rs` | Deleted (Task 8). Its importers move to `crate::archive` in Task 2 |
| `crates/pipeline/src/staging.rs` | `StagingDir::new_in`, `StagingDir::keep` (Task 8) |
| `crates/pipeline/src/render/tarball.rs` | `PackError`; limit checks in `create_tarball`; `list_tarball_entries` goes (Tasks 2, 3) |
| `crates/pipeline/src/orchestrate.rs` | `PipelineError::Pack` (Task 3) |
| `crates/pipeline/src/fleet_input.rs` (new) | `load_snapshot`, aggregate's snapshot read, moved out of the CLI so tests can call it (Task 6) |
| `crates/pipeline/src/build/mod.rs` | Build's extraction through `archive::extract`; `--keep-context` through staging (Task 8) |
| `crates/pipeline/src/render/links_tar.rs` (new) | `UNMANAGED_LINKS_TAR`, `UNMANAGED_LINKS_LIST`, `write_unmanaged_links`: the one renderer of the deterministic `unmanaged-links.tar` and `unmanaged-links.txt` (Task 7) |
| `crates/pipeline/src/render/mod.rs` | `render_all` calls `write_unmanaged_links` beside the Containerfile (Task 7) |
| `crates/pipeline/src/render/unmanaged.rs` | `carried_unmanaged_links`; the links section after the unmanaged `COPY` and `ln -sfn` lines; the bundler and `stage_fleet_unmanaged` stage no link under `unmanaged/`; the `/srv` note names a link's target (Task 7) |
| `crates/refine/src/tarball.rs` | `from_tarball_with_limits`, on `read_snapshot`; `extract_safe*`, `flatten_if_needed`, the file `read_snapshot` and the size constants go (Task 4) |
| `crates/refine/src/session.rs` | `extract_payload_dirs_with_limits` on `read_archive`; refusals map to `ArchiveSafety`; the export's pack step takes `&ArchiveLimits`; `write_aggregate_variants` sanitizes I/O text (Task 5). The export writes the links files beside its Containerfile, and the single-host extraction creates each included link's parent directory (Task 7) |
| `crates/refine/src/archive_agreement_tests.rs` (new, `#[cfg(test)]`) | The crafted archives and the reader-agreement table across the five readers, in refine because refine's unit tests reach its private export reader and every public reader below it (Tasks 6, 7, 8) |
| `crates/web/src/lib.rs`, `crates/web/src/upload.rs` | `UPLOAD_RPM_LIMIT_BYTES` counted on the RPM field; `UPLOAD_REQUEST_LIMIT_BYTES` on the request (Task 3) |
| `crates/cli/src/commands/aggregate.rs` | `load_inputs` and `read_payloads` on the pipeline readers; a limit breach fails the run (Task 6) |
| `crates/pipeline/src/fleet_payloads.rs` | `read_input_with_limits` on `read_archive`; `INPUT_STREAM_BUDGET` goes (Task 6) |
| `testdata/e2e-fixture.tar.gz`, `tests/e2e/fixtures/factor-topology/*.tar.gz` | Repacked under one top directory (Task 4) |

---

### Task 1: Does podman follow a link in a `COPY` source?

Real-host task, no Rust, its own dispatch, run before any other task. Done 2026-12-13; its result below is the record, and Task 1 runs no further probe. Follow `process-docs/skills/real-host-validation-runs.md`: revert the rhel9 test VM to its clean snapshot first; record every command and its output. Three runs of the same probe: Linux podman on RHEL 9 as root (rootful), the same VM as an unprivileged user (rootless), and podman-remote on the Mac against its podman machine. The podman-remote run matters on its own: the client and the engine are different hosts, so link handling can differ from a local build. As measured after the probe, the client sends no archive: it calls `/libpod/local/build`, and the engine reads the context over the machine's virtio-fs share of the Mac's filesystem.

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

**Gate for the rest of the plan:** the links a directory `COPY` carried reach the image through the links tar on every build path (decision 12). The measured result does not stand in the way:
- No host file reached any image. (a), (c) and (d) fail the build or copy what the link names inside the context, and no inspectah `COPY` names a link as its source or passes through one: after Task 7 no tarball holds a link under `unmanaged/`, and no `COPY` reads `base-links/`, the one place links remain.
- (b)'s drop on podman-remote is answered by Task 7, which moves every link a directory `COPY` carried into the links tar. The engine extracts the tar itself, so no link crosses the machine share as a link (the diagnosis after the probe built an `ADD` of a tar holding dangling links on podman-remote and kept every one). A link an `ln -sfn` line makes is made inside the build and never crossed the share.
- Task 9 checks the gate on rhel9 and on podman-remote from a real fleet tarball, through `inspectah build` and through a plain `podman build`.

### Task 2: The archive module

Depends on Task 1.

**Files:**
- Create: `crates/pipeline/src/archive/mod.rs`, `crates/pipeline/src/archive/confine.rs`; `pub mod archive;` in `crates/pipeline/src/lib.rs`
- Modify: every importer of `build::extract` primitives to import from `crate::archive` (`fleet_payloads.rs`, `render/{language_packages,unmanaged,aggregate_variants,configtree}.rs`, `crates/refine/src/{tarball,session}.rs`). `build/extract.rs` keeps only `TarballExtractor` until Task 8.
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
    Symlink   { rel: ConfinedRel<'e>, target: &'e Path }, // only in a link zone (Reader rules)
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
  - `link_zones`: these reach the visitor with their targets unchanged: the driftify standard profile's links at `base-links/` paths, `T/base-links/usr/local/bin/pm2 -> ../lib/node_modules/pm2/bin/pm2` and `T/base-links/opt/myapp/lib -> /usr/lib64/myapp`; `T/base-links/x -> /etc/y`; a relative target that escapes the zone, `T/base-links/b -> ../../../x`; and, until Task 7 moves them to `link_outside_zones_is_refused`, `T/unmanaged/opt/myapp/lib -> /usr/lib64/myapp` and `T/unmanaged/a -> ../../../../../etc/passwd`.
  - `link_outside_zones_is_refused`: a link at `T/Containerfile`, `T/subscription/entitlement`, `T/subscription/metadata.json`, `T/inspection-snapshot.json`, `T/config/etc/x`, `T/repoless-packages/a.rpm` and `T/aggregate/unmanaged/<digest>` each refuses `LinkOutsideZones`, whatever the target (relative inside, absolute).
  - `component_checks`: `T/a/foo..bar` passes; `T/../x`, `T/a/../../x` and `/T/x` refuse.
  - `ancestor_consistency`, each pair in both orders: `T/base-links/d -> /tmp/x` and `T/base-links/d/f`; a regular `T/config/a` and `T/config/a/b`; each refuses `AncestorNotDirectory` naming both paths. A file below an implied directory that later arrives as a directory member passes.
  - `duplicates`: a repeated regular member, a repeated directory member, a regular then a link at one path, a directory then a regular at one path, and two `T/inspection-snapshot.json` each refuse (`DuplicatePath` or `TypeReplacement`).
  - `limits_table`, with small `ArchiveLimits`, one pair of rows per limit, each accepted exactly at the limit and refused one over, the refusal naming the limit and the member:
    - members: an archive of exactly `members` members, two of them a top-level `._T` and `.DS_Store`, passes; one more member refuses `Members` at that member. The skipped macOS members count.
    - member: a member of exactly `member_bytes` passes; `member_bytes + 1` refuses `Member` at that member.
    - stream: the test measures the archive's full decompressed length `L` with `flate2` alone; `stream_bytes = L` passes, `stream_bytes = L - 1` refuses `Stream`.
    - a PAX `size` record larger than the member limit over a ustar size of 0 refuses `Member`; GNU long-name records past the stream budget refuse `Stream` with `LimitAt::HeaderAfter`, not an allocation; a `GNUSparse` member refuses.
  - `malformed_archives`: a gzip stream with a flipped byte in its deflate data, a tar cut off inside a member (gzip closed properly), a header with a bad checksum, and a valid tar with a corrupted gzip CRC each give `Malformed`; a path that is a directory gives `SourceRead`; a missing path gives `Open`. `is_refusal` is true for the first four only.
  - `snapshot_rule`, through `read_archive` and `read_snapshot`: the snapshot directly under `T` is returned by `read_snapshot`; one at `T/unmanaged/x/inspection-snapshot.json` alone gives `SnapshotMissing`; a directory at the name gives `SnapshotNotRegular`; a refused member after the snapshot still refuses.
  - `extract_writes_inert_links`: `extract` into a `StagingDir` writes the `base-links/` links of `link_zones` with `read_link` equal to the member's target, and refuses a link member followed by a member below it with `AncestorNotDirectory` even when `want` rejects both.
  - `error_text_escapes_member_names`: a member name holding `\n` and `\x1b` appears escaped in the error's `Display`.
  - `committed_fixtures_pass_the_reader`: `testdata/e2e-fixture.tar.gz` and the three `tests/e2e/fixtures/factor-topology/*.tar.gz` pass `read_archive` and `read_snapshot` (it fails until Task 4 repacks them; Task 2 commits it `#[ignore]`d with that reason, and Task 4 removes the `#[ignore]`).
  - `real_scan_tarballs_pass_the_reader`, `#[ignore]`: every `*.tar.gz` below `INSPECTAH_REAL_TARBALLS` passes `read_archive`, `extract` and `read_snapshot`, and the test fails if it finds none. It checks the archive layer only, not the snapshot schema, so older captures count until Task 7: a capture written before Task 7 holds links under `unmanaged/` and is refused from then on, so Task 9 runs the corpus tests over fresh scans.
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
- [ ] **Step 4: Implement.** Delete the throwaway extraction and its two tests: Task 2's `extract_writes_inert_links` covers `a_directory_member_below_a_link_is_refused`, and Task 8 ports `read_only_directories_receive_their_files_and_keep_their_modes` to build.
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
    | `T/base-links/d -> /tmp/x` and `T/base-links/d/f`, both orders; regular `T/misc/a` and `T/misc/a/b`, both orders | `AncestorNotDirectory` |
    | a repeated regular member; a repeated directory member; a directory then a regular at one path | `DuplicatePath`, `TypeReplacement` |
    | no snapshot; a directory at the snapshot name; a second snapshot; a snapshot that is a link | `SnapshotMissing`, `SnapshotNotRegular`, `DuplicatePath`, `LinkOutsideZones` |
    | a sparse member; a hardlink; a FIFO | `SpecialFileType`, `Hardlink` |
    | one member over the member limit; one over the count; one byte over the stream; a PAX `size` override; GNU long-name records past the stream | `Limit` of each kind |
    | corrupt gzip; a truncated tar; a header with a bad checksum | `Malformed` |

    Each row that does not fix its own path runs twice: with the offending member before the snapshot, and after it under `T/misc/`, a path outside export's allowlists and aggregate's payload keys. The accepted rows load in every reader and, where the reader writes, keep each link's target: both driftify links, an escaping relative target and an absolute target, all under `base-links/`; `T/a/foo..bar`; a macOS repack at the top level; a macOS repack below it, whose AppleDouble and `.DS_Store` members no reader writes or holds while a same-named `._*` host file is exported, held and extracted; and each limit's at-limit archive.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration fleet_input`, `cargo test -p inspectah-cli --bin inspectah aggregate`, `cargo test -p inspectah-cli --test integration aggregate`, `cargo test -p inspectah-cli --test integration fleet_payload` and `cargo test -p inspectah-refine --lib archive_agreement`. Expected: FAIL.
- [ ] **Step 3: Implement.** The snapshot read checks every member, so in production the payload read meets only archives that passed; a refusal there means the file changed between the two reads, and a limit refusal still fails the run.
- [ ] **Step 4: Run** the same filters. Expected: PASS.
- [ ] **Step 5: Commit** `fix(aggregate): bound the tarball read, fail on a limit, one snapshot at the expected path`.

### Task 7: The links tar, rendered with the Containerfile

Depends on Landing A. With Task 8, closes the build link item.

**What changes** (decision 12):
- **Which links.** `carried_unmanaged_links(snap)` in `render/unmanaged.rs`: each included link `rendered_files` keeps, with a non-empty target, that a directory `COPY unmanaged/<dir>/` line carries (`is_copied`), the directory's own `COPY` or an ancestor's. These are the links today's Containerfile carries through a directory `COPY`, which are the links the Mac drop loses. A link no `COPY` carries keeps today's line unchanged: its `RUN mkdir -p -- <dir> && ln -sfn -- <target> <path>`, its `# FIXME` when `symlink_refusal` refuses it, or its `# SYMLINK: ... unknown` comment, and `link_directory_destinations` is unchanged with it. `unmanaged_file_lines` and `write_unmanaged_links` both call `carried_unmanaged_links`, so the section and the archive agree by construction.
- **Each link exists once.** No writer stages a link under `unmanaged/`. The scan's bundler and `stage_fleet_unmanaged` drop only their `symlink` call and still create the link's parent directory, so every directory a directory `COPY` makes is staged with its planned mode as today. A carried link is then a tar entry and nothing else, a link no `COPY` carries is its Containerfile line and nothing else, and no `COPY` meets a link on any build path. Whether a `COPY` of a live link and an `ADD` of the same path conflict does not arise. A link under `/srv` was staged only for the `/var` strategy note, which no `COPY` reads; that note's list now names it as `<path> -> <target>`, both sanitized as its other comments are. A `base-links/` link is staged as today: no `COPY` reads `base-links/`, so nothing there reaches the image.
- **The reader.** `base-links/` becomes the only link zone (Reader rules), in this task's commit, so a link under `unmanaged/` is refused `LinkOutsideZones` by every reader on `read_archive`: the four in Task 6's agreement table. Build still extracts with `TarballExtractor` until Task 8 moves it onto the reader and adds its column to the table. Refine reads links from the snapshot only (its rows, the Containerfile, the links tar), never from members, so it needs no link member. No reader reads `unmanaged-links.tar`: refine and the aggregate command render their own from their snapshot, and build hands it to podman as it hands over the Containerfile. The archive is trusted as the Containerfile beside it is. A client that cannot write links, such as Windows, needs none for a build, since the only link members left are under `base-links/`.
- **Refine's single-host export** got an unmanaged link's parent directory by extracting the link's member. It now creates, below `unmanaged/`, the parent directory of each included, not withheld unmanaged link whose payload directory is `unmanaged/`, before its directory modes apply. So an untouched export holds the scan tarball's directories (convergence spec § 12.2), and a link excluded at scan and included in refine gets the directory a scan that included it stages. A fleet's export stages `unmanaged/` with `stage_fleet_unmanaged`, as the aggregate command does.
- **One renderer.** `render/links_tar.rs`: `pub fn write_unmanaged_links(snap: &InspectionSnapshot, out: &Path) -> Result<usize, RenderError>` writes `out/unmanaged-links.tar` and `out/unmanaged-links.txt` when `carried_unmanaged_links` is not empty, and neither otherwise, and returns the count. Every path that renders a Containerfile calls it beside the Containerfile, from the same snapshot: `render_all` (the scan, the aggregate command and `run_pipeline`) and refine's export (step 3, after the top-level clean-up, with both names added to `allowed_top_level`). Refine's export renders from its projected snapshot, as it renders the Containerfile, so excluding or including a link in refine changes the section, the archive and the list together on export. Its doc comment says, as `write_tmpfiles_conf`'s does, that every path rendering a Containerfile must call it.
- **The archive.** `unmanaged-links.tar` at the tarball's top, uncompressed, symlink entries only: no directory or regular entry, so the extraction changes no directory that a `COPY` or the base made. Each carried link's parent directory is staged below the directory `COPY` that carries it, so it exists before the `ADD` runs. Entry path is the image path without its leading `/` (`opt/myapp/lib`). Fixed header fields: GNU headers through `tar::Builder::append_link`, which writes GNU long-name and long-link records for a path or target over 100 bytes; uid and gid 0 and empty user and group names, the owner `COPY` gives every unmanaged path today, since the renderer emits no `--chown` on unmanaged lines and the ownership section's `chown -h` runs after the `ADD` as it runs after the `COPY` today; mode `0o777`, the mode Linux reports for every link and so the one the scanned host had (the snapshot records no other); mtime the link's own mtime the walk recorded, `provenance.last_modified` (`stat` without `-L`); device fields zero. Entries sorted by path bytes. Every field comes from the snapshot, so the same snapshot gives the same bytes on any machine at any time. `ADD` keeps the header owner and does not apply `--chown` to an extracted archive (buildah v1.45.2 `add.go` and `copier`), which is why the header owner must be the `COPY` owner.
- **The list.** `unmanaged-links.txt` beside it: one `/<path> -> <target>` per line, in the tar's order, each line ending in `\n`, path and target escaped as the Global Constraints escape member paths, so a line break in a target cannot split a line.
- **Limits.** Both files are regular members of the tarball and count toward Task 3's limits like any other.

**Rendered section**, after every unmanaged `COPY` and `ln -sfn` line and before the `/srv` note, and so before the ownership section, only when a link is carried:

```
# Symlinks below the directories copied above, kept with their
# original targets. ADD unpacks the archive inside the build; a COPY
# loses links whose targets do not exist on the build machine.
# Listed in unmanaged-links.txt.
ADD unmanaged-links.tar /
```

**Files:**
- Create: `crates/pipeline/src/render/links_tar.rs` (`UNMANAGED_LINKS_TAR`, `UNMANAGED_LINKS_LIST`, `write_unmanaged_links`); `pub mod links_tar;` in `crates/pipeline/src/render/mod.rs`
- Modify: `crates/pipeline/src/render/mod.rs` (`render_all` calls `write_unmanaged_links` after the Containerfile)
- Modify: `crates/pipeline/src/render/unmanaged.rs`: `pub fn carried_unmanaged_links(snap) -> Vec<&UnmanagedFile>`; `unmanaged_file_lines` emits the section; `bundle_unmanaged_files` and `stage_fleet_unmanaged` stage no link; `var_srv_comment_lines` names a link's target
- Modify: `crates/pipeline/src/archive/mod.rs` (the link zones lose `unmanaged/`)
- Modify: `crates/refine/src/session.rs` (export step 3 and `allowed_top_level`; the single-host extraction creates the included links' parent directories)
- Modify: `crates/cli/tests/copy_source_exists_test.rs`: the source parser reads `ADD` lines as it reads `COPY` lines, so every `ADD` source must exist in the export too, and `unmanaged-links.tar` is carried by its `ADD` like any `COPY` source; `unmanaged-links.txt` joins `NOT_IMAGE_CONTENT`, with the reason that it is the operator's listing of the links tar, never installed, so the reverse check does not count it as orphaned image content. The same list in `crates/refine/tests/upload_export_test.rs` gets the same entry, and its reverse guard reads `ADD` sources the same way, so the two stay one list
- Modify: `crates/cli/tests/build_cli_test.rs`: `fake_podman` moves to `crates/cli/tests/support/fake_podman.rs` (declared in `tests/main.rs` with `#[path]`, as `sysctl_hosts` is), unchanged, so `build_cli_test.rs` and `unmanaged_links_test.rs` share it
- Modify: tests that put links under `unmanaged/` in an archive they build or expect: `crates/pipeline/tests/archive_reader_test.rs` (`link_zones`' `unmanaged/` rows move to `link_outside_zones_is_refused`), `crates/refine/src/archive_agreement_tests.rs` (a refusal row for a link at `T/unmanaged/opt/myapp/lib`, `LinkOutsideZones`), the refine export unit tests in `session.rs` that extract an unmanaged link, the bundler and fleet staging unit tests in `unmanaged.rs`; the insta snapshots and expected Containerfiles (UI end-to-end fixtures included) that hold a directory `COPY` carrying a link or a `/srv` link
- Test: `crates/pipeline/src/render/unmanaged.rs` unit tests, `crates/pipeline/tests/links_tar_test.rs` (new), `crates/cli/tests/unmanaged_links_test.rs` (new, declared in `tests/main.rs`, on `unmanaged_redaction_test.rs`'s scan and export helpers), `crates/cli/tests/fleet_payload_store_test.rs`, `crates/cli/tests/copy_source_exists_test.rs`, `crates/refine/tests/upload_export_test.rs`, `crates/cli/tests/build_cli_test.rs`, the refine export tests in `session.rs`, `crates/pipeline/tests/archive_reader_test.rs`, `crates/refine/src/archive_agreement_tests.rs`

- [ ] **Step 1: Failing tests.** **Fixtures:** in every fixture below that holds a carried link, each parent directory a test asserts has a planned mode that is neither `0o755` nor what the umask gives a new directory (for example `0o750` for `/opt/myapp` and `0o710` for its link-only subdirectory), and each link has its own nonzero `last_modified`, distinct from every other link's, so a default mode or a zero or shared mtime cannot satisfy a mode or mtime assertion.
  - `links_section_renders_only_when_links_are_carried` (renderer unit test): a snapshot with no carried link renders no section and no mention of `unmanaged-links`; one with a dangling link inside a directory `COPY` renders exactly the section above, after the last unmanaged `COPY` or `ln -sfn` line and before the ownership section; a link no `COPY` carries, beside it, keeps its `RUN mkdir -p -- ... && ln -sfn` line, byte for byte as today, and is not in the archive. No unmanaged line holds `--chown`.
  - `carried_links_are_directory_copy_links`, a table over `carried_unmanaged_links`: in are a link in a directory `COPY`'s directory, a link in a link-only subdirectory below one, and one whose target holds a control character (as the `COPY` carries it today); out are a link no `COPY` carries, a link with no target, a refused link no `COPY` carries, an excluded link, a withheld link, a link staged under `base-links/` and a link under `/srv`. Each out case renders what it renders today.
  - `srv_link_is_named_with_its_target`: an included `/srv` link appears in the `/srv` note as `<path> -> <target>`, a control character in either escaped.
  - `links_tar_matches_the_snapshot` in `links_tar_test.rs`, from a snapshot whose directory `COPY`s carry both driftify links, a dangling absolute link, a 16-level relative link, a link whose target is over 100 bytes and one whose path is over 100 bytes, beside an `ln -sfn` link, a refused link no `COPY` carries and a `base-links/` link: `write_unmanaged_links` writes an `unmanaged-links.tar` whose entries, read with `tar::Archive`, are exactly the carried links, each a symlink entry with the snapshot's target, uid 0, gid 0, empty user and group names, mode `0o777` and the snapshot's `last_modified` as mtime, sorted by path, with no directory or regular entry; it returns the carried count.
  - `links_tar_is_byte_identical`: two writes of the same snapshot into different directories, and one of the snapshot with its unmanaged items in reverse order, give byte-identical `unmanaged-links.tar` and `unmanaged-links.txt`.
  - `links_list_matches_the_tar`: each line of `unmanaged-links.txt` is `/<path> -> <target>` for the tar entry at the same position; a target holding `\n` appears escaped on one line.
  - `no_carried_links_no_files`: a snapshot with only `ln -sfn` links, and one with no link, write neither file and return 0.
  - `unmanaged_links_on_both_export_paths` in `unmanaged_links_test.rs`: a host with `/opt/myapp/` holding two regular files, a dangling `lib -> /usr/lib64/myapp` and a link-only subdirectory, plus a link no `COPY` carries, scanned with the bundler and packed, then exported untouched by refine. Each tarball holds `Containerfile`, `unmanaged-links.tar` and `unmanaged-links.txt` side by side under its top directory, with the tar's entries equal to `carried_unmanaged_links` of its snapshot; it holds no link member under `unmanaged/`, and each carried link's parent directory is a member with its planned mode. The export's two files are byte-identical to the scan's. A host with no carried link gives tarballs with neither file.
  - `plain_podman_build_of_the_extracted_tarball` in `unmanaged_links_test.rs` (`#[cfg(unix)]`), the in-repo stand-in for Task 9 Step 4's plain `podman build`: the same host, scanned with the bundler and packed through the scan's render and pack path, so its carried links are known (`opt/myapp/lib -> /usr/lib64/myapp` and the link in the link-only subdirectory; the link no `COPY` carries is not one). The test extracts the tarball with the system `tar xzf`, as an operator would, never through `inspectah build` or `archive::extract`. It then runs a podman stand-in made with `fake_podman` directly, as `podman build .` with the extracted directory as its working directory, with no inspectah process involved. The stand-in's script appends its arguments as one line to an invocation log outside the context, refuses any first argument other than `build`, and copies the context's `Containerfile` and the source of every `ADD` line in it into a capture directory outside the context, reading only from the context, as the engine does. The test asserts: the invocation log holds exactly one line, starting `build`; the captured Containerfile holds the line `ADD unmanaged-links.tar /` exactly once; the captured `unmanaged-links.tar` reads to its end with `tar::Archive`, a valid archive; and its entries are exactly the carried links, each a symlink entry with the host's target, and nothing else. On the old render path it fails at the `ADD` assertion: the Containerfile has no `ADD` line, so the stand-in captures no archive; Step 2 records that failure. It goes in Task 7 because it tests only what the renderer and the packer write, and a plain build never calls `inspectah build`, so it fails before this task and passes after it whatever Task 8 does. In Task 8 it would already pass after Task 7, so it could not be written test-first there.
  - `no_writer_stages_an_unmanaged_link`: the bundler and `stage_fleet_unmanaged` leave no symlink under `unmanaged/`, and the parent directories they stage are the ones they staged before (both unit tests in `unmanaged.rs`).
  - `refine_export_reflects_link_edits` (refine export test), from a scan tarball whose directory `COPY` carries two links: excluding one drops it from the archive and the list; excluding both writes neither file and no section; including a link the scan excluded adds it to both and creates its parent directory; excluding a sibling regular file so the directory `COPY` becomes one-file `COPY`s moves both links to `ln -sfn` lines and writes neither file.
  - `aggregate_tarball_carries_links` in `fleet_payload_store_test.rs`: an aggregate over two inputs whose snapshots carry a link in a directory `COPY` writes both files, matching `carried_unmanaged_links` of the merged snapshot, and no link member under `unmanaged/`.
  - `copy_source_exists_test` reads `ADD` lines: every `COPY` and `ADD` source exists in the scan, aggregate and refine export trees of a fixture that carries links, and `unmanaged-links.txt` is exempt from the reverse check as `NOT_IMAGE_CONTENT`; the refine guard in `upload_export_test.rs` agrees. This is regression coverage, not the red for this task: before Task 7 the renderer emits no `ADD`, so a parser that reads `ADD` lines stays green. `plain_podman_build_of_the_extracted_tarball` is the test that fails on the old render path.
  - `link_zones` and `every_reader_refuses_alike`: a link under `unmanaged/` is refused `LinkOutsideZones` by every reader in the table, which holds Task 6's four; Task 8 adds build's column, and the same row then covers build.
  - The existing convergence tests (an untouched export equals the scan or aggregate tarball) pass with the new members.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --lib unmanaged`, `cargo test -p inspectah-pipeline --test integration links_tar`, `cargo test -p inspectah-pipeline --test integration archive_reader`, `cargo test -p inspectah-cli --test integration unmanaged_links`, `cargo test -p inspectah-cli --test integration fleet_payload`, `cargo test -p inspectah-cli --test integration copy_source`, `cargo test -p inspectah-refine --test integration upload_export`, `cargo test -p inspectah-refine --lib export` and `cargo test -p inspectah-refine --lib archive_agreement`. Expected: FAIL, and `plain_podman_build_of_the_extracted_tarball` fails at its `ADD` assertion with the stand-in invoked once and no archive captured; the task report quotes that failure.
- [ ] **Step 3: Implement.** Update the insta snapshots with `cargo insta review`, accepting only the links section and the `/srv` note's link lines, and the expected Containerfiles the same way; report the list.
- [ ] **Step 4: Run** the filters, `cargo test -p inspectah-cli --test integration refine` and `cargo test -p inspectah-cli --test integration unmanaged_redaction`. Expected: PASS. The corpus tests are not run here: a capture written before this task holds links under `unmanaged/` and is refused (re-scan; no compatibility). Task 9 runs them over fresh scans.
- [ ] **Step 5: Commit** `fix(render)!: carry directory-copied unmanaged links in an archive beside the Containerfile`.

### Task 8: Build on the reader

Depends on Task 7. Closes the build budget item, and with Task 7 the build link item.

**What build does:** extract and build. Since Task 7 the tarball holds `Containerfile`, `unmanaged-links.tar` and `unmanaged-links.txt` side by side, so the extracted tree is the build context as it stands. Build parses no snapshot, writes no archive and checks no link against a snapshot. It prints nothing about links: the Containerfile's section and `unmanaged-links.txt` say what is carried, and a count line would repeat them.
- **Extraction.** `plan_and_execute` calls `archive::extract(tarball, &ArchiveLimits::SCAN, &staging, |_| true)`. A refusal becomes `PreflightFailed` naming the file, the member and the rule; a filesystem failure gives today's extraction error. The only link members left are under `base-links/`, which no `COPY` reads; `extract` writes them as inert links where the platform has links and skips them elsewhere, as today's extractor does.
- **`--keep-context`.** Without it, `staging` is today's `StagingDir`. With it, `staging` is `StagingDir::new_in(<cache>/inspectah/builds)`, renamed to `build-<pid>` after extraction and kept with `StagingDir::keep`; an existing non-empty target fails the rename and gives today's preflight message. The "exists and is non-empty" pre-check goes.

**Files:**
- Modify: `crates/pipeline/src/build/mod.rs` (the extraction above; `--keep-context` through staging)
- Modify: `crates/pipeline/src/staging.rs` (`new_in(parent) -> io::Result<Self>`, `keep(self) -> PathBuf`)
- Delete: `crates/pipeline/src/build/extract.rs` (`TarballExtractor`); `mod extract` from `build/mod.rs`
- Modify: test callers of `TarballExtractor` extract with `archive::extract` into a `StagingDir`: `crates/pipeline/tests/{ownership_contract,build_subscription,directory_mode_export}_test.rs`, `crates/pipeline/src/render/tarball.rs` tests, `crates/cli/tests/{directory_mode_refine_export,copy_source_exists,read_only_directory_open,unmanaged_redaction}_test.rs`, `crates/cli/tests/support/{sysctl_hosts,unit_hosts}.rs`
- Modify: `crates/refine/src/archive_agreement_tests.rs` (build's column)
- Test: `crates/pipeline/tests/build_extract_test.rs` (new), `crates/pipeline/tests/build_subscription_test.rs`, `crates/refine/src/archive_agreement_tests.rs`

- [ ] **Step 1: Failing tests.**
  - `build_extracts_the_links_files`: a tarball written by the scan render path with carried links extracts with `Containerfile`, `unmanaged-links.tar` and `unmanaged-links.txt` byte-identical to their members, and the dry-run podman command builds from the extracted directory as today. This is regression coverage for build's path: today's extractor already writes regular `.tar` and `.txt` members, so it can pass after Task 7 without this task's change. Task 7's `plain_podman_build_of_the_extracted_tarball` covers the archive a build hands to podman.
  - `build_accepts_base_links_links`: a tarball holding the two driftify links and an escaping relative link under `base-links/` extracts (today: `symlink escape`).
  - `build_refuses_an_unmanaged_link`: a tarball with a link under `unmanaged/`, as one written before Task 7 holds, gives `PreflightFailed` naming the member and the link rule, and no podman command is built (dry run).
  - `build_accepts_dotdot_in_a_name`: `T/config/etc/foo..bar` extracts (today: path traversal).
  - `build_refuses_sparse`: a `GNUSparse` member refuses (today: written as regular).
  - `subscription_link_is_refused_before_podman`: `T/subscription/entitlement -> /home` gives `PreflightFailed` naming the member, and no podman command is built (dry run).
  - `keep_context_extracts_through_staging`: with `--keep-context` the kept directory holds the tree, the links files included, no staging directory is left beside it, and a pre-existing non-empty `build-<pid>` fails with the preflight message.
  - `every_reader_refuses_alike` gains build's column, the build extraction into a `StagingDir` with the table's small limits: every refusal row refuses naming the same member and rule, and every accepted row passes.
  - `real_scan_tarballs_build_extract`, `#[ignore]`: every `*.tar.gz` below `INSPECTAH_REAL_TARBALLS` passes build's extraction and holds a `Containerfile`, and, when that Containerfile has `ADD unmanaged-links.tar /`, both links files; the test fails if it finds no tarball.
- [ ] **Step 2: Run** `cargo test -p inspectah-pipeline --test integration build_extract`, `cargo test -p inspectah-pipeline --test integration build_subscription` and `cargo test -p inspectah-refine --lib archive_agreement`. Expected: FAIL.
- [ ] **Step 3: Implement.** Port `read_only_directories_receive_their_files_and_keep_their_modes` to build's path.
- [ ] **Step 4: Run** the filters and `cargo test -p inspectah-cli --test integration build`. Expected: PASS. Task 9 runs `real_scan_tarballs_build_extract` over fresh scans.
- [ ] **Step 5: Commit** `fix(build)!: extract tarballs through the shared reader`.

## After the landings

### Task 9: Real host, end to end

Hosts: the rhel9 and rhel10 test VMs, reverted to their clean snapshots before use (`process-docs/skills/real-host-validation-runs.md`). Build `inspectah` from `main` after Landing B. Record every command and its output.

**Checking a link in an image**, used below: `test -L` holds, `readlink` gives the expected target, and `stat -c '%u:%g %a'` gives the owner the Containerfile's ownership section sets for that path (0:0 unless a `chown -h` line names it) and mode 777, since Linux keeps no mode of its own for a link. The links checked are every line of the tarball's `unmanaged-links.txt` and the link of every unmanaged `ln -sfn` line, so `/opt/myapp/lib` and the npm bin links are covered whichever route carries them.

- [ ] **Step 1:** On each VM after `driftify --profile standard`: `inspectah scan --include-unmanaged`; `inspectah aggregate` over that scan and a second one; `inspectah build` of the single-host scan and of the fleet tarball, as root. Both builds succeed. Each tarball lists no link member under `unmanaged/` (`tar tvzf`), and holds `unmanaged-links.tar` and `unmanaged-links.txt` beside its `Containerfile` exactly when the Containerfile has `ADD unmanaged-links.tar /`. Check the links in each image.
- [ ] **Step 2:** Refine the fleet tarball, export it untouched, load the export back into refine, and `inspectah build` it. The export's two links files are byte-identical to the fleet tarball's.
- [ ] **Step 3:** On the Mac, repack a scan tarball with macOS `tar` (no `COPYFILE_DISABLE`), and check that refine and aggregate load it, and that `inspectah build` through podman-remote builds it with its links checked in the image.
- [ ] **Step 4: podman-remote, a plain `podman build`, and rhel9, from a fleet tarball with dangling links.** Copy Step 1's rhel9 fleet tarball to the Mac and check that its `unmanaged-links.txt` names links whose targets do not exist on the Mac (`/opt/myapp/lib -> /usr/lib64/myapp`, or a relative npm bin link). On the Mac, against `podman-machine-default` as it is configured, without changing the machine or the connection: `inspectah build` it through podman-remote; then extract it with `tar xzf` and run one plain `podman build` in the extracted directory, without inspectah. On rhel9, `inspectah build` the same tarball as root. Check the links in all three images. Any listed link that is missing or not a link fails the gate (Task 1).
- [ ] **Step 5: Corpus.** Copy the tarballs of Steps 1 and 2 to one directory on the Mac and run `cargo test -p inspectah-pipeline --test integration real_scan_tarballs -- --ignored` with `INSPECTAH_REAL_TARBALLS` set to it. Expected: PASS; report the count of tarballs and of carried links.
- [ ] **Step 6: Report.** Any failure is fixed in a new worktree dispatch with a test that pins it, before Task 10.

### Task 10: Docs, CHANGELOG and skills

**Files:**
- Modify: `CHANGELOG.md` `## [Unreleased]`, per `process-docs/changelog-policy.md`:
  - Changed: **Breaking: one rule for reading inspectah tarballs**: `build`, `refine` and `aggregate` now read a tarball the same way. A tarball needs exactly one top directory, may hold links only under `base-links/`, and no member or directory twice. A tarball may hold up to 590.1 MiB uncompressed, 10,000 members and 256 MiB per member; `build` and `aggregate` had no limit. A malformed or over-limit tarball fails, naming the member. A tarball made by an earlier release holds links under `unmanaged/` and is refused by every reader: re-scan the host; for a file over 256 MiB, re-scan with `--exclude-path`.
  - Changed: **Breaking: unmanaged symlinks under copied directories reach the image through an archive**: a tarball holds no symlink under `unmanaged/`. A scan, an aggregate and a refine export write the symlinks a directory `COPY unmanaged/...` used to carry into `unmanaged-links.tar`, listed in `unmanaged-links.txt`, beside the Containerfile, which adds it with `ADD unmanaged-links.tar /`. Symlinks the Containerfile makes with `ln -sfn` are unchanged. An extracted tarball still builds with a plain `podman build`. Re-scan the host.
  - Changed: `inspectah aggregate` stops when an input exceeds a tarball limit, instead of skipping it.
  - Changed: a scan, aggregate or refine export that would exceed those limits fails, naming the member, instead of writing a tarball that cannot be read back.
  - Changed: refine accepts an RPM upload of up to 256 MiB, down from 500 MiB, so a refined export always loads back.
  - Fixed: `inspectah build` builds tarballs with unmanaged symlinks, fleet tarballs included, keeping each link's target, instead of refusing them.
  - Fixed: building with podman on a Mac keeps unmanaged links whose targets do not exist on the Mac, instead of leaving them out of the image without an error.
  - Fixed: a tarball repacked with macOS `tar` loads in `refine` and `aggregate` and builds.
  - Fixed: `inspectah build` accepts a file whose name contains `..`, such as `foo..bar`.
  - Fixed: refine reports a corrupt or truncated tarball as a refused tarball (400), not a server error.
- Modify: `docs/how-to/repoless-rpms.md` (the upload limit), `docs/reference/output-artifacts.md` (the tarball rules and limits, and `unmanaged-links.tar` and `unmanaged-links.txt` in the tarball layout, if it describes the layout), `docs/how-to/build-bootc-image.md`: a note on why symlinks under copied directories come from `unmanaged-links.tar` (podman on a Mac reads the build context over a file share that loses links whose targets do not exist on the Mac; `ADD` unpacks the archive inside the build, so every build path gets the same links) and what `unmanaged-links.txt` lists
- Modify: `process-docs/skills/archive-extraction-confinement.md`: rewrite around `crate::archive` (the primitives' new home, the three entry points, the reader rules including ancestor consistency and the stream drained to its end, the link zone, the top-directory rule, one `ArchiveLimits` passed by every entry point, the writer check and `PackError`, the refusal and filesystem error split, and why no writer stages a link under `unmanaged/`: the renderer writes the links tar beside every Containerfile, and build only extracts); the "session loader's limits" section becomes the shared limits; the sparse and stream-budget sections stay with the new paths
- Modify: `process-docs/skills/sensitive-tarball-gate.md` ("the checked-in fixtures have it at the root" is no longer true; aggregate no longer matches the basename at any depth)
- Modify: `process-docs/skills/codebase-layout.md` (`pipeline/src/archive/`, `pipeline/src/fleet_input.rs`, `pipeline/src/render/links_tar.rs`, `build/extract.rs` gone), `process-docs/skills/index.md` if a skill is added or renamed
- Modify: `process-docs/plans/README.md` and this plan's marker, per the README's form

- [ ] **Step 1:** Write the changes. Each changelog entry at most 80 words. No em dashes, not "shape", not "immutable".
- [ ] **Step 2: Check.** `grep -rn "TarballExtractor\|build::extract\|list_tarball_entries\|flatten_if_needed\|INPUT_STREAM_BUDGET\|UPLOAD_LIMIT_BYTES\|500 MiB" docs process-docs/skills` returns nothing.
- [ ] **Step 3: Commit** (docs-only) `docs: document the shared tarball reader and its limits`.

---

## Backlog items

Read in the project's open backlog on 2026-12-13. The backlog is kept outside this repository; Task 10's report says which closed.

| Item | Still right | This plan |
|---|---|---|
| `inspectah-build-rejects-tarballs-with-unmanaged-symlinks` | Yes, and wider than written: fleet tarballs and relative `..` links are refused too. Once build accepts them, podman on a Mac drops the dangling ones (Task 1) | **Closes** (Task 7: no tarball holds a link under `unmanaged/`, and the links a directory `COPY` carried travel in the links tar; Task 8: build extracts every tarball inspectah writes) |
| `inspectah-build-extractor-has-no-stream-budget` | Yes; it misses build's acceptance of sparse members | **Closes** (Task 8, both halves) |
| `inspectah-refine-extraction-lacks-the-build-extractors-duplicate-member-and-link-target-checks` | Duplicate half yes; link half stale (it asks for build's old target rule) | **Closes** (Task 4: duplicates refused, no extraction; links follow decision 2) |
| `inspectah-aggregate-tarball-load-is-unbounded` | Yes; it misses the any-depth snapshot match | **Closes** (Task 6) |
| `inspectah-refine-archive-errors-map-inconsistently` | Yes | **Closes** (Tasks 4 and 5: every refusal, malformed archives and writer limits included, is `ArchiveSafety`; filesystem failures stay `TarballError`; sanitized I/O text). `UntrustedSnapshot` for snapshot paths stays: those are snapshot refusals, not archive ones |
| `inspectah-macos-repacked-tarball-fails-with-missing-inspection-snapshot` | Yes | **Closes** (Task 4, Task 9 Step 3) |
