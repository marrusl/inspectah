# Containerfile Simplification: Gather Facts at Scan Time, Write Plain Lines

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-05 |
| Status | Proposed. The decisions in § 4.1 are Mark Russell's (2026-12-05). The proposals in § 4.2 were put to him and drew no objection; each is recorded as proposed, for Mark to confirm. Type choices marked **for Mark** in § 6.1 and the questions in § 0 need an answer before planning. |
| Release | 0.9.1-beta.1 (the tag waits on this spec, 2026-12-05). |
| Scope | What the generated Containerfile writes for accounts, ownership, directory links, unit state, SELinux lines and the base image tag; the new facts the scan reads from the base image container it already starts; one new build-context script, `verify-base.sh`; the readability rewrite of `selinux/apply-file-contexts.sh`; how `RUN` lines are grouped; a user docs page on update size and rechunking. |
| Out of scope | The `--in-place` scan mode and its readiness report (§ 14.1). SELinux mode (§ 14.2). The target image chooser, presets, EUS and ELCP images (§ 14.3). Scan-time dnf resolution (decision 10). Any chunkah flag (decision 11). |
| Backlog items | § 10 lists the seven read for this spec and what this spec does to each. |
| Inputs | The 2026-12-04 inventory of every Containerfile mechanism and what it protects against; the 2026-12-05 research on layer count, `RUN` grouping and chunkah; the 2026-12-05 research on ids on the in-place path (bootc #2317, #2384, #2586). Facts this spec needs from them are restated where used. |
| Verified | Code read at inspectah `82a549ef` (2026-12-05). Line numbers are a convenience; the symbol name is the identifier. The before excerpts are the gate B RHEL 10.2 single-host export (rendered at `0c3488ac`, 2026-12-04); § 7.10 says which of its lines `main` has already changed. Measured this session on local copies of `registry.redhat.io/rhel10/rhel-bootc:latest` (10.3) and `rhel9/rhel-bootc:9.8` with `podman run --network none`: the proposed `verify-base.sh` (note on a minor difference, failure on a major one, failure on a planted directory link), the rewritten `apply-file-contexts.sh` (adds the rule and the `/srv` equivalence, and a second run changes nothing), a merged `setsebool -P a=on b=on`, and the sizes of the new scan facts (§ 6.3). The 21 MB policy-store layer per `setsebool -P` was measured on a RHEL 9.8 bootc base on 2026-12-05. Nothing was built with `podman build` and nothing was booted for this spec; § 11.2 names those checks. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 0. Open questions for Mark

The body follows the decisions as given. These are places where the author thinks a decision misses a case or reads two ways. Each says what the body assumes until answered.

1. **Proposal B and the first-layer rule for directories.** Proposal B says real ownership differences get a plain `chown` and the directory block goes. For **files** that holds. For **directories** it does not: a deployed bootc host takes a directory's owner and mode from the first image layer that holds it and drops a later layer's `chown` or `chmod` (measured on RHEL 9.8 and 10.2, bootc 1.16.4, 2026-11-26). A `chown` after the `COPY` is correct in `podman run` and wrong on every deployed host. The body (§ 7.4) therefore keeps one plain line per real directory departure, `install -d -o <owner> -g <group> -m <mode> <dir>`, before the `COPY` that writes into it, and only for a directory nothing else creates. The block with its link loop and `if [ ! -e ]` tests goes. On gate B no directory qualifies, so nothing renders. *Assumed: this reading of B.*
   - Related: the ownership skill cites bootc pull request 2571 as the upstream fix for this. It is not: #2571 (merged 2026-11-20) sets only the root directory's mode to `0555`. No upstream fix is known.
   - A directory a package or the base creates, whose host owner or mode differs from the package's, cannot be corrected by any Containerfile line. The body writes a one-line comment and an audit row for it.
2. **Proposal B and files.** "When the package already sets the owner, the Containerfile says nothing" holds for directories only. `COPY` writes every file `root:root`, whatever the package declared, so a carried file owned by `sssd` needs its `chown` even when that is the package's own owner. The body compares files against `root:root` (today's rule) and directories against their creator. *Assumed.*
3. **Decision 4 against decision 1 for `apply-file-contexts.sh`.** The script exists because the render cannot see the base's local SELinux rules. Under "gather, don't guard", the scan could read them (and the base policy's port and file context definitions) from the baseline container, and the render could write three plain `semanage` lines with no script. The RHEL 9 base has no `semanage`, so the scan would read the policy store files instead. The body rewrites the script for readability, as decision 4 says, and lists the gather alternative as a follow-up (§ 14.5). *Assumed: rewrite now, gather later.*
4. **What `verify-base.sh` checks.** The proposed behavior is to fail only when a fact the render relied on is wrong. The body narrows that to facts that would otherwise go wrong **silently**: a directory link a `COPY` would replace, an id `systemd-sysusers` would quietly not get, an id a numeric `chown` assumes is free. Anything that fails loudly on its own line (a package dnf cannot find, `semanage` missing, a unit `systemctl` cannot enable) is left to that line, as decision 9 does for units. It also fails on a different major release or distribution, which could read as defending against a hand edit (decision 2). *Assumed: fail on major or distribution, with a message that says to re-scan or delete the check.*
5. **`/var/cache` in `migrated-var.conf`.** Proposal B drops directories a package or tmpfiles entry creates. `main` already drops those the host's creators make; this spec adds the base's own tmpfiles entries (§ 7.9). On gate B that changes little: 36 of the file's 50 `d` lines are under `/var/cache`, which no package or tmpfiles entry creates (man-db locale caches, dnf repo caches the same Containerfile deletes). Should `/var/cache/**`, and paths the build itself deletes (`/var/lib/dnf`), be dropped by rule? *Assumed: no, not in this spec.*
6. **`:latest` and the fleet aggregate.** Hosts scanned at different times can be checked against different minors and digests of the same `:latest` tag. The body proposes that the aggregate's base facts come from the newest extraction, and that the audit report names hosts checked against another minor (§ 6.4). *Needs a yes or no.* Also: with `:latest`, a 10.2 host is compared against a 10.3 base, so packages that differ only by the minor update appear in the package comparison. The body assumes that is wanted, since 10.3 is the target.
7. **Decision 7, "able to state ids".** The body reads this as: for an account the image creates (a `00-<name>.conf` inspectah writes, or one a package creates), the user states the id in a sysusers file that sorts first. For an account the **base** already holds, a sysusers file cannot renumber it (sysusers never renumbers an existing account); stating a different id for those belongs to the `--in-place` brainstorm. *Assumed.*
8. **A carried directory that is a link in the base.** Proposal C says "a check or FIXME". Two valid patterns: (a) leave that subtree out of the staged tree, with a FIXME saying where the files are and why; (b) stage the files under the link's target in the base, so they appear where the link exposes them, with a comment saying so. **Recommended: (b)** when the target is a directory inside the same `COPY` root, and (a) otherwise. Neither case has been seen on a real host; on both RHEL bases the directory links under `/etc` are `/etc/ssl/certs`, `/etc/xdg/systemd/user`, `/etc/pki/entitlement-host`, `/etc/rhsm-host`, three under `/etc/yum` and one under `/etc/swid` (measured 2026-12-05 on 9.8 and 10.3).

## 1. Intent

The generated Containerfile is as simple, elegant and readable as possible, like hand-written work. It gets users most of the way and teaches as it goes; it is not a turnkey tool that encodes every edge case. Generous comments are fine. Unavoidable logic goes in script files. A section with nothing to say does not appear (Mark Russell, 2026-12-04).

Most of what makes today's Containerfile unreadable has one cause: the render cannot see the base image, so decisions it could make once are moved into the build as shell. On the gate B RHEL 10.2 export that means 7 link-check loops before `COPY` lines, an accounts block that creates nothing (the base already holds `sssd`), a 90-line block with two `awk` sysusers.d tokenizers that pins an id the base already holds, a directory block and an ownership block that restate eight packages' own modes, four provisioning id guards for ids no RHEL base uses, a `[ -e ]` test on one unit, and an 8-line `dnf install` of a package the RHEL 10 base already has. The scan already starts a container from the base to run `rpm -qa` (`extract_baseline`, `crates/collect/src/baseline.rs`). This spec has that container answer the other questions too, so the render can decide once and write the line a person would write, or nothing.

What the render cannot know is what happens after it: a user edits `FROM`, or `:latest` moves. That is the user's responsibility (decision 2), with one short script, `verify-base.sh`, that checks at build time the few facts that would otherwise go wrong silently (decision 3).

## 2. Goals, non-goals, anti-goals

**Goals**

- The gate B export's Containerfile goes from 415 lines and 46 layers to about 232 lines and 28 layers (§ 7.10), with no guard loops, no `awk`, and no account, directory or sysusers block.
- Every fact the render decides from is in the snapshot, read at scan time from the host or the base image.
- Each fact the build relies on that could change under a new base without an error is checked once, by `verify-base.sh`, with a message that says what to do.
- Scripts an admin reads use descriptive names, comments and functions (decision 4).
- `RUN` lines are grouped by what they do, which also removes duplicated policy-store copies.

**Non-goals**

- Matching the host's ids for accounts the base already holds or a package creates (decision 7). In-place id work is the `--in-place` spec (§ 14.1).
- Designing the SELinux mode policy (§ 14.2), the target chooser (§ 14.3), scan-time dnf resolution (decision 10) or chunkah support (decision 11).
- Fixing the wording of unit advisories or the marker vocabulary beyond what this spec touches (§ 10).

**Anti-goals**

- No new build-time guard in the Containerfile. A check that cannot be decided at render time goes in `verify-base.sh` or is not made.
- No logic that defends against hand edits (decision 2).
- No extra packages on the install line to make a later command certain (decision 9).
- No compatibility code for older snapshots: the schema version goes up and an older snapshot must be re-scanned (pre-1.0 rule, Mark Russell, 2026-11-20).

## 3. Constraints

- **A directory's owner and mode come from the first layer that holds it** on a deployed bootc host (measured, § 0 item 1). Any directory metadata the image must deliver is set in the layer that creates the directory.
- **`COPY` writes every file `root:root`** and keeps the build-context file's mode. A directory `COPY` onto a path that is a directory link in the image replaces the link with a plain directory holding only the copied files (measured on `/etc/ssl/certs`, RHEL 9.8 and 10.2, 2026-11-27).
- **`systemd-sysusers` silently takes another id** when the requested one is used, and never renumbers an existing account. All sysusers.d files sort by name across directories and the earliest entry for a name wins.
- **The RHEL bootc bases keep most accounts in `/usr/lib/passwd` and `/usr/lib/group`** through nss-altfiles. `getent` sees both files.
- **Each `RUN` that changes the SELinux policy carries a full copy of the policy store**: 21 MB uncompressed per `setsebool -P` `RUN`, measured on a RHEL 9.8 bootc base. A second `dnf install` duplicates the rpmdb (40 MB on the RHEL 9.8 base).
- **The base image is already chunked** by rpm-ostree's chunker (66 layers on RHEL 9.8 and CentOS Stream 10). bootc 1.9.0 or later is needed to pull an image with more than 128 layers; RHEL 9.8 and 10.2 ship bootc 1.16.4.
- **RHEL 9.8, 9.9 and 10.3 bootc bases leave `install_weak_deps` at its default (on)**, verified 2026-12-05 by reading `/etc/dnf/dnf.conf` in each image.
- **The in-place design** (bootc #2317, #2384, #2586, all open on 2026-12-05) keeps `/var` and merges `/etc` per file: a file the host modified wins whole. So each host keeps its own `/etc/passwd` and `/etc/group`, and every account the host had resolves to the host's id.
- **Pre-1.0**: snapshot changes are breaking and need a re-scan; no shims.

## 4. Decisions

### 4.1 Decided

1. **Gather, don't guard.** Where the Containerfile carries an edge case only because the scan did not collect a fact, the scan collects the fact instead. Tarball growth is judged case by case (Mark Russell, 2026-12-05). § 6.3 gives the growth here: about 40 KB of JSON on a 5.9 MB snapshot.
2. **Hand edits are the user's responsibility.** Editing `FROM`, using `:latest`, or other hand edits make the user responsible for the result. The Containerfile states which base it was rendered and checked against; it does not defend against later edits (Mark Russell, 2026-12-05).
3. **A base check script.** A short script checks, at build time, that the base still has what the render relied on (Mark Russell, 2026-12-05). Proposed behavior, for Mark to confirm: fail only when a fact the render relied on is wrong, for example an account or a directory link it assumed; print a note, not a failure, when only the minor version differs. Proposed name: `verify-base.sh`. § 7.2 shows the whole script and the Containerfile lines that call it.
4. **Scripts admins read are human-readable**: descriptive variable names, comments, no one-letter names. The current `selinux/apply-file-contexts.sh` fails this and is rewritten under this spec (Mark Russell, 2026-12-05). § 7.7.
5. **The default base image tag is `:latest` for the host's major release**, and the user can override it with `--base-image`. The Containerfile comment records the minor version and digest it was checked against. A pinned minor silently stops getting updates for users without EUS access. This reverses the 2026-08-14 default of a pinned minor with a floor (`resolve_from_os_release`, `crates/core/src/baseline.rs`) (Mark Russell, 2026-12-05). The target chooser, presets, EUS image paths, the new 6-year ELCP images and retiring the 2-year images are a separate brainstorm.
6. **Three use cases**: a learning tool; new and redeployed servers with no in-place data, where ids do not matter; and true in-place migration, where `/var` stays and `/etc` is a three-way merge, and the user cares about ids matching their data but does not need config carried. Design for the in-place path with `/var` kept and `/etc` merged (bootc #2384, #2586, issue #2317), which is expected to merge. Under that design, files the host modified win the merge, so each host keeps its own `/etc/passwd` and `/etc/group` (Mark Russell, 2026-12-05).
7. **When a package creates an account, inspectah stays out of the way.** Ids matter only when `/var` is migrated in place. A customer with consistent ids that differ from the base's should be able to state them (Mark Russell, 2026-12-05). § 0 item 7 says how the body reads "state them".
8. **An `--in-place` scan mode** (fast scan, minimal tarball, minimal Containerfile, refine still available as a Containerfile browser) is a separate brainstorm and spec. Its readiness report and aggregate id disagreement belong there (Mark Russell, 2026-12-05). This spec records inputs only (§ 14.1).
9. **Unit-state commands are written plain**: no `[ -e <unit file> ]` test and no extra package on the install line. A package the host had is assumed to reach the image; if dnf does not bring it, the build fails at `systemctl` and the user fixes it. This revises the 2026-11-21 rule that "a dependency is never certain". If a base ever turns weak dependencies off, inspectah warns rather than adding logic (Mark Russell, 2026-12-05).
10. **No scan-time dnf resolution** in this spec; the 2026-11-21 no-solver ruling stands (Mark Russell, 2026-12-05).
11. **chunkah is not supported downstream yet.** It is available upstream, and `rpm-ostree compose build-chunked-oci` is the rough downstream equivalent. No flag and nothing in the Containerfile (Mark Russell, 2026-12-05).
12. **SELinux mode** (teach, don't carry; the permissive tiebreak; disabled hosts and relabel; per-domain permissive) is a separate brainstorm. This spec covers only the Containerfile mechanics of SELinux lines (Mark Russell, 2026-12-05).

### 4.2 Proposed, for Mark to confirm

- **A. Remove the id machinery from the Containerfile**: the accounts block, the sysusers block with both `awk` programs, the `inspectah-accounts.conf` mirror and override, and the provisioning uid and gid guards. Keep one sysusers file per account, `00-<name>.conf`, sorting before package files, only when no package creates the account and a carried file or tmpfiles line needs it; the user can edit the id there. § 7.3. § 9 states which earlier decisions this supersedes and what each was protecting.
- **B. Ownership compares against what the package declares** (`rpm.file_ownership`, `rpm -V` flags `U`, `G`, `M`), not a fixed `0755 root:root`. When the package already sets the owner, the Containerfile says nothing. Real differences get a plain `chown` with a one-line comment. The directory block goes. `migrated-var.conf` drops directories a package or tmpfiles entry already creates. § 7.4, § 7.9, and § 0 items 1, 2 and 5.
- **C. Directory links**: the scan records the base's directory links under `/etc` from the baseline container; the render writes a check or FIXME only for a carried directory that is a link in the base. The repository and GPG key directory loops and the 40-path config loop go. § 7.5, § 0 item 8.
- **D. Group `RUN` lines by what they do**: one `setsebool -P` with every boolean, one `systemctl` block, `policycoreutils-python-utils` on the main install line only when the base lacks `semanage`. Measured context: the gate B Containerfile adds 46 layers to a 66-layer base. § 7.8.
- **E. chunkah and `rpm-ostree compose build-chunked-oci` get a user docs page** in `docs/`, not a flag. § 12 says what the page covers; writing it is plan work.

## 5. Approaches considered

1. **Keep the guards, move them into scripts.** Every check stays a build-time check, now in a file a reader can skip. Keeps the "check the base you actually build on" property. Rejected: it keeps all the logic, only hides it, and the checks it keeps mostly test facts the scan can know (the base's accounts, links, packages). It also leaves the gate B blocks rendering on hosts where they do nothing.
2. **Drop the guards, gather nothing.** Write plain lines and let the build fail where it fails. Simplest. Rejected: two failures are silent, not loud. A directory `COPY` over a base link loses the link's content with no error, and `systemd-sysusers` quietly takes another id. Neither shows up until a deployed host misbehaves.
3. **Gather at scan time, write plain lines, re-check the silent facts once in `verify-base.sh`.** **Picked.** The render decides with the base in view, so most blocks render nothing; the build re-checks only what a changed base could break without an error, in one readable script. It is decisions 1 to 3 together.
4. **First-boot id reconcile unit** (re-own `/var` data to the image's ids, or renumber `/etc/passwd`). Rejected for this spec: on the in-place merge path the host's own `/etc/passwd` wins and `/var` already lines up, so a re-own would break every service; on the shipped `to-existing-root` path `/var` starts empty, so it runs at the wrong time. Ids on the in-place path go to the `--in-place` spec (§ 14.1).
5. **Scan-time dnf transaction in the base** to learn dependencies, account creators and unit files. Ruled out for now by decision 10.

## 6. Scan additions

All new facts come from the baseline container `extract_baseline` already creates, starts with `--network none`, and removes (`crates/collect/src/baseline.rs`, after step 4, `rpm -qa`). Each is one `podman exec`. One host-side fact (6.2, item 5) uses data the scan already has.

### 6.1 Types

```rust
/// What the scan read from the base image's container. Every field is read
/// in the same container run as `packages`.
pub struct BaselineData {
    pub image_digest: String,
    pub packages: HashMap<String, BaselinePackageEntry>,
    pub extracted_at: String,
    /// `ID` and `VERSION_ID` from the base's /etc/os-release.
    pub release: BaseRelease,
    /// Every account `getent passwd` and `getent group` list in the base.
    pub accounts: BaseAccounts,
    /// Directories and directory links under /etc, /opt and /usr/local, and
    /// the links at the top of the filesystem (/srv, /home, /root, ...).
    pub paths: BTreeMap<AbsolutePath, BasePath>,
    /// /var directories the base's own tmpfiles.d configuration creates.
    pub var_tmpfiles_directories: BTreeSet<AbsolutePath>,
}

pub struct BaseRelease {
    pub id: String,         // "rhel"
    pub version_id: String, // "10.2"
}

pub struct BaseAccounts {
    pub users: BTreeMap<AccountName, u32>,
    pub groups: BTreeMap<AccountName, u32>,
}

/// One path in the base. A path is a real directory or a link to one, never
/// both, so the map holds one enum rather than two sets that could overlap.
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BasePath {
    Directory { mode: Mode, uid: u32, gid: u32 },
    DirectoryLink { target: String },
}
```

**For Mark: how a partly failed base read is represented.** Two valid patterns.

- **Option 1, all or nothing (recommended).** The fields above are required. An `exec` that fails in a running container fails the extraction the way a failed `rpm -qa` does today (`ExtractionError`), so a snapshot either has every base fact or has no `baseline`. The render has two cases: base known, base unknown. *Easy:* every render decision reads a plain field; no partial state exists to test. *Hard:* a base that lacks `getent` or `find` (none known) loses the whole baseline, packages included.
- **Option 2, per fact.** Each new field is `Gathered<T> { Collected(T), Failed { step, reason } }`. *Easy:* a partial base still informs the package comparison. *Hard:* every render decision has a third case, and each needs its own fallback text and test.

Option 1 is recommended because the facts come from one container that either runs or does not, and the inventory found no base where one `exec` fails while the others work.

**Base unknown** (no `baseline`: hand-built snapshots and failed extractions). The render writes the same plain lines as when the base lacks every account and has no links, writes no `verify-base.sh`, and says once under `FROM`: "# Not checked against a base image: the scan could not read one." This is a stated assumption, not a guard.

### 6.2 What the scan reads

| # | Fact | Command in the baseline container | Used for |
|---|---|---|---|
| 1 | Release | read `/etc/os-release` | The `FROM` comment; the release check in `verify-base.sh` |
| 2 | Accounts | `getent passwd`, `getent group` | Whether an account a carried path needs is already in the base (§ 7.3); whether a numeric id is free (§ 7.4); the id checks in `verify-base.sh` |
| 3 | Directories and directory links | `find /etc /opt /usr/local -xdev \( -type d -o -type l -xtype d \)` with mode, uid, gid and link target, plus the links directly under `/` | Directory links a `COPY` would replace (§ 7.5); whether a carried directory already exists in the base, and at what owner and mode (§ 7.4); the `/var`-linked top-level directories the SELinux script needs, which replaces the hard-coded `VAR_SYMLINKED_TOPLEVELS` and `BASE_VAR_SYMLINKS` (`render/selinux.rs`) |
| 4 | Base tmpfiles directories under `/var` | `systemd-tmpfiles --cat-config`, keeping the path of every line that creates a directory under `/var` | `migrated-var.conf` drops directories the base creates (§ 7.9) and settles today's "confirm the base image creates" FIXME |
| 5 | Which accounts a package creates (host side) | none new: the host's sysusers.d declarations (`ownership.users[].declared_by`, `ownership.groups[].declared_by`) joined to `rpm.file_ownership` to name the package that ships the declaring file. Optionally also `rpm -qa --qf '[%{FILEUSERNAME}\n][%{FILEGROUPNAME}\n]'`, deduplicated on the host, for accounts a package's scriptlet creates without a sysusers file | Decision 7 (§ 7.3) |

Item 5 is recorded per account:

```rust
/// What creates an account on the source host, as far as the scan can tell.
pub enum AccountCreator {
    /// A sysusers.d file an installed package ships declares it.
    PackageSysusers { package: String, file: SysusersFileName },
    /// An installed package ships files owned by it, so that package or one
    /// it requires creates it.
    PackageFiles,
    /// Nothing the scan can see creates it.
    Unknown,
}
```

`Unknown` is the fail-safe direction: the render then declares the account itself (§ 7.3), which pins it at the host's id. If a package did create it after all, that package finds the account present and leaves it alone.

### 6.3 Tarball cost

Measured on `rhel10/rhel-bootc:latest` (10.3), 2026-12-05. The gate B snapshot is 5.9 MB and its tarball 6.2 MB.

| Fact | Size in the base | JSON, estimated | Notes |
|---|---|---|---|
| Release | 2 strings | under 100 bytes | |
| Accounts | 38 users, 67 groups | about 3 KB | |
| Directories and links | 661 entries, 32 KB as `find` text, 4 KB gzipped | about 40 KB, about 5 KB compressed | `/opt` and `/usr/local` are nearly empty in the base; 618 entries are under `/etc` |
| Base `/var` tmpfiles directories | 114 lines | about 5 KB | |
| Account creators | one field per recorded account | under 1 KB | |

Total: about 50 KB uncompressed, under 1% of the snapshot. Judged acceptable under decision 1.

### 6.4 Fleet aggregate

The aggregate already requires one base image reference across hosts. With `:latest`, hosts scanned on different days can have read different minors and digests of that reference. Proposed, **for Mark** (§ 0 item 6): the aggregate's base facts are the newest extraction's (`extracted_at`), and the audit report names each host whose facts came from another minor or digest. Account and link facts that differ between those extractions are not merged.

### 6.5 Schema

`SCHEMA_VERSION` goes from 36 to 37. `**Breaking:**` changelog line: the snapshot records more of the base image and the Containerfile changes in the ways below; re-scan.

## 7. Render changes

### 7.1 `FROM` and the base tag

`resolve_from_os_release` resolves:

| Host | Today | After |
|---|---|---|
| RHEL 9.x, RHEL 8.x | `rhel9/rhel-bootc:<minor, floor 9.6>` | `rhel9/rhel-bootc:latest` |
| RHEL 10.x | `rhel10/rhel-bootc:<minor, floor 10.0>` | `rhel10/rhel-bootc:latest` |
| CentOS Stream | `centos-bootc:stream<N>` | unchanged (already follows the stream) |
| Fedora | `fedora-bootc:<release, floor 41>` | unchanged: Fedora's major is its release, and `fedora-bootc:latest` would cross releases |

`--base-image` overrides as today. `RHEL_BOOTC_MIN` and the RHEL branch's `clamp_version` call go; the Fedora floor stays.

The comment under `FROM` records what the render was checked against, from the new `release` and the existing `image_digest`:

```dockerfile
FROM registry.redhat.io/rhel10/rhel-bootc:latest
# Checked against RHEL 10.2 (digest sha256:c31402d782de). latest moves to each
# new RHEL 10 minor release. verify-base.sh stops the build if the base no
# longer has what this file relies on, and notes a different minor release.
COPY verify-base.sh /tmp/verify-base.sh
RUN bash /tmp/verify-base.sh && rm /tmp/verify-base.sh
```

With `--base-image` set to a pinned reference, the second sentence of the comment is left out.

### 7.2 `verify-base.sh`

Rendered into the build context next to the `Containerfile`, by both export paths (the CLI tarball and refine's download). The Containerfile copies it in and runs it before anything else (§ 7.1).

**What it checks.** Only facts the render relied on that a different base could break without an error (§ 0 item 4):

1. **Release.** A different distribution or major release fails; a different minor prints a note.
2. **Directories the `COPY` lines write into** are not links. Today's guards check the same set before each `COPY`; the script adds the directories the unmanaged-file `COPY` lines write into, which today's guards skip.
3. **Ids the image declares or uses by number** are free in the base or held by the expected name: each `00-<name>.conf` account's id (a taken id would make `systemd-sysusers` pick another), and each id a numeric `chown` uses for a local user provisioning creates. Rendered only when there are any.

It does not check packages, commands or unit files: those fail loudly on their own lines.

**It collects every problem before exiting**, so one build run lists them all.

The whole script for the gate B export follows. Gate B declares no account and chowns nothing by number, so it has no section 3.

```bash
#!/bin/bash
# verify-base.sh: checks that the base image in FROM still has what this
# Containerfile relies on.
#
# inspectah wrote the Containerfile from a scan of gateb-a and checked it
# against this base:
#
#   image    registry.redhat.io/rhel10/rhel-bootc:latest
#   release  Red Hat Enterprise Linux 10.2
#   digest   sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870
#
# The Containerfile runs this script before anything else. It checks only
# facts that would go wrong without an error if the base changed under
# them. Anything that fails loudly on its own line, such as a package dnf
# cannot find or a unit systemctl cannot enable, is left to that line.
#
# A different minor release prints a note and the build goes on. A wrong
# fact stops the build with a message saying what to do. You can edit or
# delete any check: once you change FROM, the result is yours to judge,
# and this script is a head start, not a guarantee.
set -euo pipefail

checked_distribution="rhel"
checked_release="10.2"

problems_found=0

report_problem() {
    echo "verify-base.sh: $*" >&2
    problems_found=$((problems_found + 1))
}

# Release
#
# Package names, accounts and paths in the Containerfile come from a RHEL 10
# base. A minor release changes little; another major release or another
# distribution is a different system.
source /etc/os-release
checked_major="${checked_release%%.*}"
base_major="${VERSION_ID%%.*}"
if [ "$ID" != "$checked_distribution" ] || [ "$base_major" != "$checked_major" ]; then
    report_problem "this base is $PRETTY_NAME, and the Containerfile was checked against RHEL $checked_release. Scan the host again with --base-image set to this base, or delete this check if you mean to keep the file as it is."
elif [ "$VERSION_ID" != "$checked_release" ]; then
    echo "verify-base.sh: note: this base is $VERSION_ID; the Containerfile was checked against $checked_release."
fi

# Directories the COPY lines write into
#
# Each of these is a real directory in the checked base. If a base makes one
# of them a symbolic link, a COPY replaces the link with a plain directory
# that holds only the copied files, and whatever the link pointed to is gone
# from the image with no error.
copied_directories=(
    /etc/NetworkManager
    /etc/NetworkManager/system-connections
    /etc/audit
    /etc/audit/rules.d
    /etc/cockpit
    /etc/containers
    /etc/containers/systemd
    /etc/cron.d
    /etc/cron.daily
    /etc/crypto-policies
    /etc/dracut.conf.d
    /etc/firewalld
    /etc/firewalld/zones
    /etc/httpd
    /etc/httpd/conf
    /etc/ipa
    /etc/logrotate.d
    /etc/modprobe.d
    /etc/modules-load.d
    /etc/myapp
    /etc/nginx
    /etc/pam.d
    /etc/pki
    /etc/pki/rpm-gpg
    /etc/profile.d
    /etc/rhsm
    /etc/rsyslog.d
    /etc/security
    /etc/ssh
    /etc/ssh/sshd_config.d
    /etc/sssd
    /etc/sudoers.d
    /etc/sysconfig
    /etc/sysconfig/network-scripts
    /etc/sysctl.d
    /etc/systemd
    /etc/systemd/journald.conf.d
    /etc/systemd/system
    /etc/systemd/system/httpd.service.d
    /etc/tmpfiles.d
    /etc/tuned
    /etc/tuned/myapp
    /etc/yum.repos.d
    /opt/myapp
    /usr/local/bin
)
for directory in "${copied_directories[@]}"; do
    if [ -L "$directory" ]; then
        report_problem "$directory is a symbolic link in this base, to $(readlink "$directory"). Move the export's files under it to the place the link points to, or remove them, then build again."
    fi
done

if [ "$problems_found" -gt 0 ]; then
    echo "verify-base.sh: $problems_found problem(s); see above." >&2
    exit 1
fi
echo "verify-base.sh: this base has what the Containerfile relies on."
```

Measured 2026-12-05 by running it with `podman run --network none`: on `rhel10/rhel-bootc:latest` (10.3) it prints the minor-version note and passes; on `rhel9/rhel-bootc:9.8` it fails on the major release; on 10.3 with `/etc/myapp` planted as a link it fails on that directory.

**Section 3, when the export has one.** From a fixture with a system account no package creates (`appsvc`, uid 975), its group (`appgrp`, gid 970), and files a local user owns (`appuser`, uid and gid 1001):

```bash
# Ids this image declares or uses by number
#
# sysusers/ declares appsvc and appgrp at the source host's ids. If the base
# already gives one of those ids to another account, systemd-sysusers picks
# a different id without an error, and files and data at the old id no
# longer belong to the account. appuser's files are copied with its numeric
# ids, because provisioning creates appuser after the image is built.
check_id_is_free() {
    local database="$1"
    local id="$2"
    local expected_account="$3"
    local current_holder
    current_holder="$(getent "$database" "$id" | cut -d: -f1)" || true
    if [ -n "$current_holder" ] && [ "$current_holder" != "$expected_account" ]; then
        report_problem "$database id $id is $current_holder in this base, but this image needs it for $expected_account. Pick a free id in sysusers/00-$expected_account.conf (or for a local user, in the kickstart and blueprint), then build again."
    fi
}
check_id_is_free passwd 975 appsvc
check_id_is_free group 970 appgrp
check_id_is_free passwd 1001 appuser
check_id_is_free group 1001 appgroup
```

**Where its lists come from.** The release and digest from `baseline` (§ 6.1). The directory list from the staged writes every `COPY` line copies, the same set `copy_guard` and `guard_copy_of` (`render/containerfile.rs`) read today, plus unmanaged destinations. The ids from the account plan (§ 7.3). Every value is one shell word, quoted where it needs quoting by the existing shell-word helpers; nothing from the snapshot is interpolated unquoted.

**Fleet aggregates** render it from the aggregate's base facts (§ 6.4).

### 7.3 Accounts

Every account a carried path or a carried tmpfiles.d line names gets one plan entry:

```rust
/// What the export does about one account a carried path or a carried
/// tmpfiles.d line names.
pub enum AccountPlan {
    /// The base image holds it. Nothing is written; files are chowned by name.
    InBase,
    /// A package the source host had creates it (decision 7). Nothing is
    /// written; files are chowned by name and get whatever id dnf gives it.
    PackageCreates(AccountCreator),
    /// No package creates it and the base lacks it: sysusers/00-<name>.conf
    /// at the source host's id, and a check of that id in verify-base.sh.
    Declare { id: u32 },
    /// The scanned base already gives this id to another account: as
    /// Declare, plus a FIXME naming the holder, so the user picks an id
    /// before building. verify-base.sh fails until they do.
    DeclareIdTaken { id: u32, base_holder: AccountName },
    /// A local user or group provisioning creates. Files are chowned by
    /// number; verify-base.sh checks the id.
    Provisioned { id: u32 },
    /// A directory-service account. Files are chowned by number; never created.
    DirectoryService { id: u32 },
}
```

Decision order: `InBase`, then `PackageCreates` for any `AccountCreator` other than `Unknown`, then local and directory-service accounts as today, then `Declare` or `DeclareIdTaken`. A user's primary group is planned with it, as today.

**Rendered**, only when at least one entry is `Declare` or `DeclareIdTaken`, right after the `verify-base.sh` lines and before the repositories, so no package can take the id first:

```dockerfile
# === System Accounts ===
# appsvc and appgrp own files this image carries, and no package creates
# them. Each is declared in its own file under sysusers/, at the source
# host's ids; change an id there if your data uses another.
COPY sysusers/ /usr/lib/sysusers.d/
RUN systemd-sysusers /usr/lib/sysusers.d/00-appgrp.conf /usr/lib/sysusers.d/00-appsvc.conf
```

`sysusers/00-appsvc.conf`:

```
# appsvc owns files this image carries, and no package creates it.
# The id is the source host's. Change it here if your data uses another.
u appsvc 975 "appsvc" /var/lib/appsvc
```

`sysusers/00-appgrp.conf`:

```
# appgrp owns files this image carries, and no package creates it.
# The id is the source host's. Change it here if your data uses another.
g appgrp 970
```

The files stay in the image, so `systemd-sysusers` at boot recreates the account on a host whose `/etc/passwd` lacks it, and `bootc container lint` sees a declaration. They sort before package files. The `RUN` names its files rather than running every sysusers.d file in the base.

**Stating an id for a package's account (decision 7).** Nothing is rendered. The docs (§ 12) show the user how: add `sysusers/00-<name>.conf` with the id, and add its name to the `RUN` above. Because the earlier file wins, the account is created at that id before dnf runs, and the package finds it present. `systemd-sysusers` then logs a conflict line at boot for the package's own differing line; it is cosmetic, and the docs say so. Accounts the base already holds cannot be renumbered this way (§ 0 item 7).

**On gate B** every account a carried path names is in the base (`sssd`), or is a local user provisioning creates (`appuser`, `appgroup`, named by `/etc/tmpfiles.d/appone.conf`), and the base holds no id 1001. Nothing renders.

### 7.4 Ownership

Each carried path gets one line kind:

```rust
/// What the Containerfile writes for one carried directory.
pub enum DirectoryLine {
    /// A package or the base creates it with the source host's owner and
    /// mode (no U, G or M flag from rpm -V), or nothing creates it and it
    /// is root-owned: its mode is staged. Nothing is written.
    Nothing,
    /// A package or the base creates it with other metadata. A later layer
    /// cannot change a directory on a deployed host, so: one comment line and
    /// an audit row, no command.
    CreatorDiffers { creator: Creator, host: RecordedOwnership },
    /// Nothing else creates it and its owner or group is not root:
    /// `install -d` before the COPY that writes into it.
    Make { owner: Subject, group: Subject, mode: Mode },
}

/// What the Containerfile writes for one carried file.
pub enum FileLine {
    /// root:root on the source host. COPY gives that, and the mode is staged.
    Nothing,
    /// Another owner or group: `chown -h` after the COPY, then `chmod` when
    /// special bits must be restored, since chown clears them.
    Chown { owner: Subject, group: Subject, special_bits: Option<SpecialBits> },
}
```

- **Directories are staged at their mode** in both export paths, as files already are. This reverses the carried-file-ownership spec's "Directories stay `0755` in the tarball" (§ 5.2 there), so a root-owned directory needs no line at all.
- **Creator** is a package that ships the path (`rpm.file_ownership`) and is in the base or the install set, as `Holders::shipped` reads today, or a base directory no package owns (`baseline.paths`). "Matches" means `rpm.rpm_va` has no `U`, `G` or `M` flag for the path. With no `rpm_va` (a non-package source), a package's directory is treated as matching and the audit report says ownership was not compared.
- **Subjects** keep the existing resolver's rules: by name for `InBase`, `PackageCreates` and `Declare`, by number for `Provisioned` and `DirectoryService`, `root:root` fallbacks and clamps as today.

**Rendered.** `install -d` lines go in one `RUN` after the packages and the System Accounts lines, before the first `COPY` that writes into them, parents first:

```dockerfile
# === Carried Directories ===
# No package creates these. Each is made here with the source host's owner
# and mode before a COPY writes into it, because a deployed bootc host keeps
# the owner and mode a directory has in the first layer that holds it.
RUN install -d -o appsvc -g appsvc -m 0750 /etc/appsvc
```

`chown` lines go in one `RUN` after the last `COPY` of carried content:

```dockerfile
# === Ownership ===
# Files owned by an account other than root on the source host. COPY writes
# every file as root.
RUN chown -h appsvc:appsvc /etc/appsvc/secret.conf \
 && chown -h appsvc:appgrp /opt/app/bin/helper \
 && chmod 4750 /opt/app/bin/helper
```

A `CreatorDiffers` directory gets one comment line in that section, such as `# /etc/sudoers.d is 0700 on the source host; the image keeps sudo's 0750, and a later layer cannot change a directory on a deployed host.`

**On gate B** all eight directories of today's blocks are created by a package the base holds or the image installs (`audit`, `audit-rules`, `firewalld`, `openssh-server`, `sssd-common`, `sudo`), and `rpm -V` flags none of them; no carried file has a non-root owner. The directory block, the ownership block and the ownership count comment all disappear. The audit report keeps its "Carried File Ownership" rows, now stating each one's creator.

### 7.5 Directory links

The render reads `baseline.paths` (§ 6.1). For each directory a `COPY` writes into:

- a real directory in the base, or absent from it: nothing is written; the path goes on `verify-base.sh`'s list (§ 7.2);
- a `DirectoryLink` in the base: proposed, **for Mark** (§ 0 item 8), stage the subtree's files under the link's target when that is a directory inside the same `COPY` root, with one comment line saying so; otherwise leave the subtree out of the staged tree and write a FIXME naming the link, its target, and where the files are in the build context.

`copy_guard`, `guard_copy_of`, `COPY_REPLACES_LINK`, `link_checked`, `link_refusal` and `LINK_IN_IMAGE` go. The 7 link-check loops on gate B go, the 40-path one before `COPY config/etc/ /etc/` included.

### 7.6 Unit state

Decision 9. The presence tier "possible" (`classify_service_presence` step 3, and step 5's `BaselineUnavailable` branch) becomes plain, like "certain". Every command the plan carries is written plain. Declines (`NotCarried`, `PackageExcluded`, `NotInTargetImage`) are unchanged.

The section's commands go into one `RUN`, in today's order (`set-default`, enable, disable, mask):

```dockerfile
RUN systemctl set-default -- multi-user.target \
 && systemctl enable -- \
        driftify-also-member.service \
        getty@tty2.service \
        httpd.service \
        nginx.service \
        myapp-report.timer \
 && systemctl disable -- cockpit.socket \
 && systemctl mask -- \
        bluetooth.service \
        kdump.service
```

The Scheduled Tasks section's `systemctl enable` of converted timers stays beside the timers it enables, where a reader looks for it.

**Weak dependencies.** If the scanned base's `/etc/dnf/dnf.conf` sets `install_weak_deps=False` (none does today), the render writes one comment line in the Packages section: packages the source host had as weak dependencies may not reach the image, and a `systemctl` line for one of their units then fails. Reading `/etc/dnf/dnf.conf` is one more `exec` in § 6.2; no other logic follows from it.

### 7.7 SELinux mechanics

Decision 12 limits this to the lines.

- **`policycoreutils-python-utils`** goes on the main `dnf install` line, with a one-line comment, only when the base lacks it (`baseline.packages`). Its own `RUN dnf install` goes. On RHEL 10 the base has it, so nothing is added; on RHEL 9 it joins the main list.
- **Booleans, file contexts and port labels change the policy in one `RUN`**, so the image carries one copy of the policy store instead of one per command:

```dockerfile
# SELinux settings from the source host: 4 booleans, 1 file context rule and
# 1 port label. selinux/apply-file-contexts.sh adds the file context rule;
# read it before building. One RUN, because every RUN that changes the policy
# stores a full copy of it.
COPY selinux/apply-file-contexts.sh /tmp/apply-file-contexts.sh
RUN setsebool -P \
        virt_use_nfs=on \
        virt_sandbox_use_all_caps=on \
        httpd_can_network_connect=on \
        httpd_can_network_relay=on \
 && bash /tmp/apply-file-contexts.sh \
 && semanage port -a -t http_port_t -p tcp 8081 \
 && rm /tmp/apply-file-contexts.sh
```

Each part is rendered only when it has something to say; with no file context rule there is no `COPY` and no script step. The explanation paragraphs about labels and `/var` restorecon move to the script's header and the audit report. The custom-module FIXME is unchanged.

**`selinux/apply-file-contexts.sh`, rewritten (decision 4).** Same steps, order and outcomes as today: the `/srv` equivalence is added when absent, left alone when identical, and stops the build when different; a rule whose path the image maps as an equivalence is skipped with a warning; otherwise the rule's own local key is removed if present, then added, or modified when the base policy defines it. What changes is the text: functions with names, long options, one variable per meaning, messages prefixed with the script's name rather than `FIXME:` (a build-time failure is not a comment the reader skims past). The `/var`-linked top-level directories come from `baseline.paths`, not a constant. For gate B:

```bash
#!/bin/bash
# apply-file-contexts.sh: adds the source host's custom SELinux file context
# rules to this image's policy.
#
# inspectah wrote this file from the scan of gateb-a. The Containerfile
# copies it in and runs it once, during the build. Read it before you
# build; you can edit or delete any step.
#
# Why a script and not plain semanage lines: a rule can clash with one the
# base image already has, and a plain "semanage fcontext -a" fails on a
# rule that exists, while "semanage fcontext -d" on a path the base maps as
# an equivalence deletes the equivalence instead of a label. Each step
# below looks at the image's own rules first. A step that cannot go ahead
# safely either skips its rule with a warning or stops the build, and says
# what to do.
#
# Nothing here runs restorecon. bootc labels the image's files from this
# policy when it pulls the image. Data you restore into /var keeps the
# labels it arrived with: run "restorecon -R" on it before starting the
# services that use it.
set -euo pipefail

warn() {
    echo "apply-file-contexts.sh: warning: $*" >&2
}

stop_build() {
    echo "apply-file-contexts.sh: $*" >&2
    exit 1
}

# Prints the path that the given path is equivalent to in this image's
# local rules, or nothing when it has no equivalence.
equivalence_of() {
    local path="$1"
    local local_rules
    local_rules="$(semanage fcontext --list --locallist)" \
        || stop_build "could not list this image's local file context rules. Check that semanage works in the base image, then build again."
    awk -v path="$path" '$1 == path && $2 == "=" { print $3 }' <<<"$local_rules"
}

# Adds a label rule. It replaces a local rule for the same path if the base
# has one, and changes the label instead when the base policy already
# defines a rule for that path.
add_label_rule() {
    local selinux_type="$1"
    local path_expression="$2"
    if [ -n "$(equivalence_of "$path_expression")" ]; then
        warn "skipped the rule for $path_expression: this image maps that path as an equivalence, and replacing it would delete the equivalence. To apply the rule, remove the equivalence (semanage fcontext -d -e <its target> '$path_expression') and build again."
        return
    fi
    semanage fcontext --delete "$path_expression" 2>/dev/null || true
    semanage fcontext --add --type "$selinux_type" "$path_expression" \
        || semanage fcontext --modify --type "$selinux_type" "$path_expression"
}

# /srv is a link to /var/srv on bootc, and the policy has no rule that
# treats the two as one. This equivalence makes every /srv rule, stock and
# custom, label the real path.
srv_equivalent_to="$(equivalence_of /var/srv)"
if [ -z "$srv_equivalent_to" ]; then
    semanage fcontext --add --equal /srv /var/srv
elif [ "$srv_equivalent_to" != /srv ]; then
    stop_build "/var/srv is already equivalent to $srv_equivalent_to in this image, not to /srv. Remove that equivalence (semanage fcontext -d -e $srv_equivalent_to /var/srv), or exclude the /srv rules, then build again."
fi

# Rules from the source host, in the order it held them.
add_label_rule httpd_sys_content_t '/srv/www(/.*)?'
```

Measured 2026-12-05 in `rhel10/rhel-bootc:latest` (10.3) with `podman run`: the merged `setsebool -P` sets both booleans, the script adds `/var/srv = /srv` and the rule, a second run changes nothing, and `semanage port -a` on 10.3 reports the port already defined and modifies it. The `semanage port` line therefore stays plain.

Rules with other file types or a full context use the same `add_label_rule`, with the arguments `rule1_args` builds today (`render/selinux.rs`); the builder extends the function's parameters, not its structure.

### 7.8 `RUN` grouping

One `RUN` per concern, as a person writing by hand would group them:

| Today on gate B | After |
|---|---|
| 4 `setsebool -P`, 2 `semanage fcontext`, 1 `semanage port`, 1 `dnf install policycoreutils-python-utils` (8 `RUN`) | 1 `RUN` (§ 7.7) |
| 5 unit-state `RUN` (`set-default`, enable, mask, guarded disable) | 1 (§ 7.6) |
| 2 tuned `echo` | 1 |
| 7 link-check loops, accounts, directory block, sysusers block, provisioning guards, ownership block (12) | 0 |
| `verify-base.sh` | 1 |

Language-package installs stay one `RUN` per environment: each is its own concern and its own failure. Layer count on gate B goes from 46 (32 `RUN`, 14 `COPY`) to 28 (12 `RUN`, 16 `COPY`, the two new `COPY` lines being `verify-base.sh` and the SELinux script). Bytes saved: three of four policy-store copies (about 63 MB uncompressed, measured per `setsebool -P` on RHEL 9.8), the `semanage` layers' copies (*inferred* to be the same size each), and one rpmdb copy on RHEL 9 bases.

Merging does not change what a base update re-downloads: every derived layer is new on each rebuild. The docs page (§ 12) covers that.

### 7.9 `/var` provisioning

`migrated-var.conf` (already renamed on `main`) also drops every directory the base's own tmpfiles.d configuration creates (`baseline.var_tmpfiles_directories`) and every directory present in the base image. The existing creator filter (`effective_var_backing`, `render/var_dirs.rs`) is unchanged. Today's commented `#d` line with "FIXME: confirm the base image creates ..." becomes a decision: dropped when the base creates it, an ordinary `d` line when it does not. Whether `/var/cache/**` should be dropped by rule is § 0 item 5.

### 7.10 Before and after on gate B

The before excerpts are from the gate B RHEL 10.2 single-host export. Since it was rendered, `main` has dropped the empty Static Routes section, renamed `inspectah-var.conf` to `migrated-var.conf`, and moved the SELinux file-context logic into `selinux/apply-file-contexts.sh`; that is about 15 fewer lines, so `main` renders about 400 lines for the same snapshot.

**Top of file.** Before (lines 1 to 22):

```dockerfile
FROM registry.redhat.io/rhel10/rhel-bootc:10.2

# === System Accounts ===
# Accounts carried files need, created at the source host's ids before
# any package can allocate them. Each stops the build if its id is taken.
RUN if ! getent group sssd >/dev/null; then \
      groupadd -r -g 995 sssd \
        || { echo "inspectah: group sssd: gid 995 is taken in the image" >&2; exit 1; }; \
      echo "g sssd 995" >> /usr/lib/sysusers.d/inspectah-accounts.conf; \
    fi

# === Custom Repositories (2) ===
RUN for p in /etc/yum.repos.d; do \
      [ ! -L "$p" ] || { echo "inspectah: $p is a symlink in the image but a directory on the source host, so the next COPY would replace the link. Move the export's files under it to the path the link points to, or exclude them, then rebuild." >&2; exit 1; }; \
    done
COPY config/etc/yum.repos.d/ /etc/yum.repos.d/

# === GPG Keys (1) ===
RUN for p in /etc/pki /etc/pki/rpm-gpg; do \
      [ ! -L "$p" ] || { echo "inspectah: $p is a symlink in the image but a directory on the source host, so the next COPY would replace the link. Move the export's files under it to the path the link points to, or exclude them, then rebuild." >&2; exit 1; }; \
    done
COPY config/etc/pki/rpm-gpg/ /etc/pki/rpm-gpg/
```

After:

```dockerfile
FROM registry.redhat.io/rhel10/rhel-bootc:latest
# Checked against RHEL 10.2 (digest sha256:c31402d782de). latest moves to each
# new RHEL 10 minor release. verify-base.sh stops the build if the base no
# longer has what this file relies on, and notes a different minor release.
COPY verify-base.sh /tmp/verify-base.sh
RUN bash /tmp/verify-base.sh && rm /tmp/verify-base.sh

# === Custom Repositories (2) ===
COPY config/etc/yum.repos.d/ /etc/yum.repos.d/

# === GPG Keys (1) ===
COPY config/etc/pki/rpm-gpg/ /etc/pki/rpm-gpg/
```

**After the packages.** Before (lines 95 to 199, shortened where marked):

```dockerfile
# === Carried Directories ===
# Carried directories, made with their owner and mode before any COPY
# writes into them: a deployed bootc host keeps a directory's owner and
# mode from the first image layer that holds it.
RUN for p in /etc/audit /etc/audit/rules.d /etc/firewalld /etc/firewalld/zones; do \
      [ ! -L "$p" ] || { echo "inspectah: $p is a symlink in the image" >&2; exit 1; }; \
    done \
 && if [ ! -e /etc/audit ]; then mkdir /etc/audit && chown -h root:root /etc/audit && chmod 00750 /etc/audit; fi \
 && if [ ! -e /etc/audit/rules.d ]; then mkdir /etc/audit/rules.d && chown -h root:root /etc/audit/rules.d && chmod 00750 /etc/audit/rules.d; fi \
 && if [ ! -e /etc/firewalld ]; then mkdir /etc/firewalld && chown -h root:root /etc/firewalld && chmod 00750 /etc/firewalld; fi \
 && if [ ! -e /etc/firewalld/zones ]; then mkdir /etc/firewalld/zones && chown -h root:root /etc/firewalld/zones && chmod 00750 /etc/firewalld/zones; fi

# === System Account Declarations ===
# Keep a sysusers.d line only for accounts no package declares: a
# package's own line already covers its account.
# A package file that declares one of these accounts with no fixed id is
# copied to /etc/sysusers.d with the image's id pinned. The copy replaces
# the package's whole file and follows it on every rebuild; edited on a
# host, it masks every later change to that file.
RUN f=/usr/lib/sysusers.d/inspectah-accounts.conf; m=/tmp/inspectah-accounts.conf; \
    if [ -e "$f" ]; then \
      mv "$f" "$m"; \
      set -- /usr/lib/sysusers.d/*.conf; [ -e "$1" ] || set --; \
      awk -v m="$m" ' \
        BEGIN { bs = sprintf("%c", 92); dq = sprintf("%c", 34); sq = sprintf("%c", 39); tab = sprintf("%c", 9); cr = sprintf("%c", 13) } \
        function fields(s,    i, n, c, q, inf) { \
    ... 75 more lines: the tokenizer, a prune program, then a second awk program
    ... that copies /usr/lib/sysusers.d/sssd.conf to /etc/sysusers.d/sssd.conf
    ... with sssd's gid pinned
      ' /usr/lib/sysusers.d/sssd.conf > /etc/sysusers.d/sssd.conf \
        || { echo "inspectah: could not write the sssd.conf override" >&2; exit 1; }; \
    fi

# === Service Drop-ins ===
# 3 unit drop-in(s): override snippets for systemd units
RUN for p in /etc/systemd /etc/systemd/system /etc/systemd/system/httpd.service.d; do \
      [ ! -L "$p" ] || { echo "inspectah: $p is a symlink in the image but a directory on the source host, so the next COPY would replace the link. Move the export's files under it to the path the link points to, or exclude them, then rebuild." >&2; exit 1; }; \
    done
COPY drop-ins/etc/systemd/system/ /etc/systemd/system/
```

After:

```dockerfile
# === Service Drop-ins ===
# 3 unit drop-in(s): override snippets for systemd units
COPY drop-ins/etc/systemd/system/ /etc/systemd/system/
```

**Configuration files.** Before (lines 221 to 227): a comment, then one `RUN for p in ...` over 40 directories, then `COPY config/etc/ /etc/`. After:

```dockerfile
# === Configuration Files ===
# 57 config file(s) captured

COPY config/etc/ /etc/
```

**Unit state.** Before (lines 242 to 254):

```dockerfile
RUN systemctl set-default -- multi-user.target
RUN systemctl enable -- \
    driftify-also-member.service \
    getty@tty2.service \
    httpd.service \
    nginx.service \
    myapp-report.timer
RUN systemctl mask -- \
    bluetooth.service \
    kdump.service
# dnf may or may not install the packages these units come from, so each
# command runs only if the unit files it tests are in the image.
RUN if [ -e /usr/lib/systemd/system/cockpit.socket ]; then systemctl disable -- cockpit.socket; fi
```

After: the single `RUN` in § 7.6.

**Quadlets.** The 3-line link loop before `COPY quadlet/ /etc/containers/systemd/` goes.

**Ownership.** Before (lines 316 to 338):

```dockerfile
# === Ownership ===
# Carried file ownership: 1 account created at the source host's id; 2 accounts provisioning must create at the source host's ids; 1 package sysusers.d file overridden; 7 directories a deployed host does not get at the image's owner and mode; getfacl is not installed, so ACLs were not checked; audit-report.md lists each.
# Accounts created at install, at the source host's ids. Files below are
# owned by number; the build stops if the image uses an id or a name
# differently.
RUN if getent passwd 1001 >/dev/null && [ "$(getent passwd 1001 | cut -d: -f1)" != appuser ]; then \
      echo "inspectah: uid 1001 (appuser, created at install) is taken in the image" >&2; exit 1; fi \
 && if getent passwd appuser >/dev/null && [ "$(getent passwd appuser | cut -d: -f3)" != 1001 ]; then \
      echo "inspectah: the image already has user appuser at another uid" >&2; exit 1; fi \
 && if getent group 1001 >/dev/null && [ "$(getent group 1001 | cut -d: -f1)" != appgroup ]; then \
      echo "inspectah: gid 1001 (group appgroup, created at install) is taken in the image" >&2; exit 1; fi \
 && if getent group appgroup >/dev/null && [ "$(getent group appgroup | cut -d: -f3)" != 1001 ]; then \
      echo "inspectah: the image already has group appgroup at another gid" >&2; exit 1; fi
# Owner, group and special bits from the source host. Fix ownership here
# and rebuild: on a deployed host a chown freezes an /etc file against
# every later image, and /opt and /usr/local are read-only.
RUN for p in /etc/audit /etc/audit/rules.d /etc/firewalld /etc/firewalld/zones /etc/ssh /etc/ssh/sshd_config.d /etc/sssd /etc/sudoers.d; do \
      [ ! -L "$p" ] || { echo "inspectah: $p is a symlink in the image" >&2; exit 1; }; \
    done \
 && chown -h root:root /etc/audit /etc/audit/rules.d /etc/firewalld /etc/firewalld/zones /etc/ssh/sshd_config.d /etc/sudoers.d \
 && chown -h root:sssd /etc/sssd \
 && chmod 00750 /etc/audit /etc/audit/rules.d /etc/firewalld /etc/firewalld/zones /etc/sssd /etc/sudoers.d \
 && chmod 00700 /etc/ssh/sshd_config.d
```

After: nothing. The section does not appear. The ACL gap stays in the audit report.

**Kernel and boot.** Two `RUN echo` lines become one `RUN` joined by `&&`.

**SELinux.** Before (lines 351 to 393): four `RUN setsebool -P` lines, a 6-line count paragraph, the 8-line `dnf install policycoreutils-python-utils`, a 5-line replay paragraph, a 4-line equivalence paragraph, two guarded `semanage fcontext` `RUN` lines of 4 and 7 continued lines, and `RUN semanage port`. After: the block in § 7.7.

**The whole after Containerfile** is Appendix A.

**Counts on gate B.**

| | Before (gate B export) | `main` today (estimate) | After (Appendix A) |
|---|---|---|---|
| Containerfile lines | 415 | about 400 | 232 |
| Layers added to the base | 46 (32 `RUN`, 14 `COPY`) | 46 | 28 (12 `RUN`, 16 `COPY`) |
| Script files in the build context | 0 | 1 (`apply-file-contexts.sh`, about 45 lines) | 2 (`verify-base.sh` 110 lines, `apply-file-contexts.sh` 68 lines) |
| `awk` programs | 2 | 2 (plus 1 in the script) | 1, in the script |

## 8. Code that goes

Counts are rough, from reading the files at `82a549ef`; test code is counted separately and changes at least as much.

| Where | What goes | About |
|---|---|---|
| `render/containerfile.rs` | The accounts block (`account_command`, `accounts_section_lines`, `accounts_phase_lines`, `account_comments`), the sysusers block (`ACCOUNTS_MIRROR` and its constants, `SYSUSERS_FIELDS_AWK`, `SYSUSERS_PARSE_AWK`, `mirror_prune_command`, `OVERRIDE_AWK`, `sysusers_override_command`, `sysusers_section_lines`), the numeric guards (`guard_commands`, `guard_comment` and the `GUARD_COMMENT_*` constants), the directory block (`block_entry_command`, `directory_section_lines`, `DIRECTORY_COMMENT`, `ANCESTOR_DIRECTORY_MODE`), the link checks (`COPY_REPLACES_LINK`, `copy_guard`, `guard_copy_of`, `link_checked`, `LINK_IN_IMAGE`, `link_refusal`). `ownership_section_lines` shrinks to the `chown` chain | 650 lines out, 80 in |
| `render/ownership.rs` | `SystemAccount` and the plan's `create` list, `declared`, `SysusersOverride`, `NumericGuard` and `guard`, `DirectoryHolder`, `FirstLayerCause`, `BlockAccount`, `BlockDirectory`, `BlockEntry`, `DirectoryBlock`, `directory_block`, `block_account`, `EarlyCopies` and `early_copy_makes`, most of `Holders`. Replaced by `AccountPlan`, `DirectoryLine` and `FileLine` | 900 lines out of 2,344 non-test, 250 in |
| `render/ownership_notice.rs` | `created_accounts`, `required_accounts`, `sysusers` notice groups, reshaped into one account group reading `AccountPlan` | 200 out, 80 in |
| `render/unit_plan.rs` | The guarded tier: `PresenceDecision`'s guarded outcome, `GUARDED_COMMANDS_COMMENT`, `guarded_command`, the `possible` set in `Presence` and the `guard` accessors on planned units and targets; `trigger_presence` keeps only its decline cases | 250 |
| `render/selinux.rs` | Unconditional `INSTALL_PRECONDITION`, `count_paragraph`, `replay_paragraph`, `symlink_paragraph`, `VAR_SYMLINKED_TOPLEVELS`, `BASE_VAR_SYMLINKS`. The script generator is rewritten, not removed | 150 out, similar in |
| `core/src/baseline.rs` | `RHEL_BOOTC_MIN` and the RHEL clamp in `resolve_from_os_release` | 20, plus tests |
| Tests | `ownership_contract_test.rs` (2,079 lines) and `ownership_support` (1,166) are largely rewritten around the new plan; `landing2_render_unchanged.rs` (359) has served its landing and goes; the guarded-command cases in `unit_plan_test.rs` and `selinux_block_shell_test.rs`'s text expectations change | several thousand lines touched |

**Comes:** `BaseRelease`, `BaseAccounts`, `BasePath`, `AccountCreator` and the extraction steps (`collect/src/baseline.rs`, about 200 lines with tests); `AccountPlan`, `DirectoryLine`, `FileLine` and their render; `verify-base.sh` and the sysusers file generators; staging both in both export paths.

## 9. Earlier decisions this supersedes

From `process-docs/specs/implemented/2026-11-25-carried-file-ownership.md`:

| Decision | What it protected | What happens to that risk now |
|---|---|---|
| § 2.2 rule 10 (pin every system account the image creates for carried content at the host's id, mirror it, override unpinned package declarations, stop on a taken id) | A rebuild giving a build-created account a different id, which bootc never remaps | Kept for accounts no package creates (`00-<name>.conf`). For package-created accounts, accepted under decision 7: the id is dnf's. On the in-place path the host's own `/etc/passwd` holds the account at the host's id |
| 13.6 (stop the build when an account's id is taken in the image by another name) | `useradd` or `systemd-sysusers` quietly giving the account another id | Decided at render from the base's accounts (`DeclareIdTaken`, a FIXME) and re-checked by `verify-base.sh` for the base actually used |
| 13.8 (accounts block with `useradd` at the host's id before packages; `sysusers.d` mirror after packages; prune names a package or the base declares) | Rebuild renumbering, a lint warning, and duplicate declarations | One static file per account, written only for accounts the base lacks and no package creates, so it collides with neither. 13.8 rejected "a mirror staged as a fixed file" for exactly those two collisions; gathering the base's accounts and each account's creator removes both |
| 13.10 (override `/etc/sysusers.d/<package file>` pinning an unpinned package declaration) | A deployed host whose `/etc/passwd` lacks the account allocating a different id at boot | Accepted under decision 7. The override was *inferred* redundant on every real run (the base holds the account in `/usr/lib/group`), and on the in-place path the host's `/etc/passwd` holds it |
| 13.5, the build guard half (numeric `chown` with a uid and gid guard for local users) | An id provisioning will use already held by another account in the image | Decided at render from the base's accounts and re-checked by `verify-base.sh`. The numeric `chown` itself stays |
| § 5.2 "Directories stay `0755` in the tarball" | Nothing on its own; the ownership block set directory modes | Directories are staged at their mode |
| § 5.3 sequence (accounts block, directory block, sysusers block, ownership block with guards and link refusal) | As above | Replaced by § 7.3 and § 7.4 |

Also superseded:

- **The directory block** (Mark Russell, 2026-11-27), added after measuring that a deployed host keeps a directory's first-layer metadata. That fact stands; the block is replaced by one `install -d` per directory nothing else creates whose owner is not root (§ 7.4).
- **The link checks before every directory `COPY`** (inspectah `5e99d3e2` and `b8594035`, 2026-11-27), added after the `/etc/ssl/certs` loss. The scan already records files only at their real path, which removed that measured case; the rest is decided at render (§ 7.5) and re-checked by `verify-base.sh`.
- **`process-docs/specs/implemented/2026-11-13-unified-systemd-units.md` § 10.2 rule 5's guarded commands**, and the presence rule "a dependency is never certain" (Mark Russell, 2026-11-21), revised by decision 9.
- **The pinned-minor base tag with a floor** (Mark Russell, 2026-08-14), reversed by decision 5.
- **The unconditional `semanage` install** (`INSTALL_PRECONDITION`, measured on RHEL 9.8 only).

Unchanged: carried-file-ownership decisions 13.1 (setuid and setgid), 13.2 (world-writable clamp), 13.3 (fleet ownership), 13.4 (local users to provisioning), 13.7 (ACLs and capabilities noticed) and 13.9 (`/var` parents).

Skills to rewrite with the code: `carried-file-ownership.md` (also its citation of bootc #2571, § 0 item 1), `bootc-base-groups-and-users.md`, `service-omission-model.md` (presence tiers), `export-paths-stage-different-trees.md` (two new staged files), `codebase-layout.md`.

## 10. Backlog items

Read in inspectah-team `workflow/backlog/inspectah/open/`. This spec does not edit them.

| Item | Still accurate at `82a549ef` | What this spec does |
|---|---|---|
| `inspectah-selinux-section-reads-nothing-like-a-hand-written-containerfile` | Partly: the file-context guards moved into `apply-file-contexts.sh` on 2026-12-04 | **Closes.** One `RUN`, the install line only when needed, explanation in the script header and the audit report, the script readable. Its open question (which guards to keep, and where) is answered: kept, in the script |
| `inspectah-selinux-precondition-installs-a-package-the-rhel-10-base-already-has` | Yes | **Closes** (§ 7.7) |
| `inspectah-storage-ownership-rows-report-var-directories-the-image-already-reproduces` | Yes | **Changes.** Supplies the rule it asks for (compare with the creator, § 7.4) for the export. The refine Storage rows are a UI question that waits on the storage-scope item; left open |
| `inspectah-var-provisioning-is-dominated-by-stock-directories` | Yes | **Changes.** Adds the base's tmpfiles directories and base directories to the filter (§ 7.9). The cache rule is § 0 item 5; left open |
| `inspectah-containerfile-operator-instruction-vocabulary` | Yes | **Changes** item 1 only: build-time failures in the scripts no longer print `FIXME:`. Items 2 to 7 left open |
| `inspectah-systemd-unit-advisory-sentences-read-as-containerfile-comments-with-no-stated-action` | Yes | **Leaves.** Removes one comment it does not cover (the guarded-commands comment); the advisory wording is refine and pipeline text this spec does not touch |
| `inspectah-etc-systemd-user-has-no-symlink-rule` | Yes, still unmeasured | **Leaves.** It is a config-walk exclusion question, not a render guard. The base walk (§ 6.2) will show whether `/etc/systemd/user` holds anything in the base, which is half its measurement |

## 11. Tests

### 11.1 Output contract

Tests assert on rendered output, never on plan internals. Table-driven where cases share a template.

- **Gate B golden.** The gate B snapshot, upgraded to schema 37 with base facts from a recorded 10.2 extraction, renders Appendix A's Containerfile, the § 7.2 `verify-base.sh` and the § 7.7 script, compared whole (`insta`).
- **No-guard invariant.** For every fixture, the Containerfile contains no `getent`, no `[ -L`, no `[ -e`, no `awk`, and no `RUN for `. A property test over generated snapshots checks the same.
- **Accounts table.** One row per `AccountPlan` kind: what the Containerfile, `sysusers/`, `verify-base.sh` and the audit report each contain. `InBase` and `PackageCreates` render nothing; `Declare` renders the System Accounts lines, one `00-<name>.conf` and one id check; `DeclareIdTaken` adds a FIXME naming the holder; `Provisioned` adds only the id check.
- **Ownership table.** Directory matching its package: nothing. Directory differing from its package: one comment, no command. Unheld directory, root-owned, `0700`: nothing, staged at `0700`. Unheld directory owned by an account: `install -d` before the first `COPY` into it. File owned by an account: `chown -h` after the last `COPY`. setuid file: `chmod` after the `chown`.
- **Links.** A carried directory that is a `DirectoryLink` in the base renders per § 7.5; a real directory renders nothing and appears on `verify-base.sh`'s list.
- **Base tag.** `resolve_from_os_release` for RHEL 8.10, 9.4, 9.8, 10.0, 10.2, CentOS Stream 9 and 10, Fedora 40 and 44.
- **Unit state.** A unit whose package is only a dependency renders plain inside the one `systemctl` `RUN`; excluded packages still decline.
- **Base unknown.** A snapshot with no `baseline` renders plain lines, the one "not checked" comment, and no `verify-base.sh`.
- **Both export paths.** The refine export of each fixture equals the CLI tarball's Containerfile, `verify-base.sh`, `sysusers/` and `selinux/` files (the existing export parity test).

### 11.2 Executed scripts

- **`verify-base.sh`** runs under a stub root, as `selinux_block_shell_test.rs` runs the SELinux script under a stub `semanage`: a stub `/etc/os-release`, a stub `getent`, and directories or links at the listed paths. Cases: same release (pass), other minor (note, exit 0), other major (exit 1), other distribution (exit 1), a listed directory as a link (exit 1, message names it), an id held by another name (exit 1), two problems at once (both printed, exit 1).
- **`apply-file-contexts.sh`** keeps today's executed cases under the stub `semanage` (`selinux_block_shell_test.rs`), with the new messages.
- **Real base, no build.** `verify-base.sh` and the SELinux block run with `podman run --network none` in `rhel9/rhel-bootc:latest` and `rhel10/rhel-bootc:latest`, as this spec did.
- **Real build and boot.** On RHEL 9.8 and 10.2 VMs after `driftify --profile standard`: scan, build, `bootc container lint`, install with `bootc install to-existing-root`, boot. Check that the image builds with no guard output; that an `install -d` directory deploys at its planned owner and mode; that a `00-<name>.conf` account deploys at its id with no conflict line in `journalctl -u systemd-sysusers`; and the purpose-built ownership fixture (`appsvc`, `appgrp`, the setuid helper) end to end.

## 12. Documentation and changelog

- **New page, `docs/how-to/update-size-and-rechunking.md`** (proposal E). Covers: why every derived layer is downloaded again on each base update, and that merging `RUN` lines does not change that; what rechunking does (splits the finished image into layers by package so an update fetches only what changed); that chunkah is available upstream (`quay.io/coreos/chunkah`) and not supported downstream yet, and that `rpm-ostree compose build-chunked-oci` is the rough downstream equivalent; the builder floor (chunkah's `FROM --after` needs podman 6 or buildah 1.44 or later, and RHEL 10.2 ships podman 5.8.2 and RHEL 9 ships 5.8.x); that a fully rechunked image drops the base's own layers, its ostree commit and Red Hat's labels, so the first update after switching downloads everything; the 128-layer limit and bootc 1.9.0; and chunkah issue #127 (rechunking only the layers added since `FROM`), which would remove most of those costs. Example stages are written for the reader to adapt, not generated.
- **Changed pages:** the build how-to (`verify-base.sh`, the `sysusers/` directory, the SELinux block), the output-artifacts reference (two new build-context entries), the CLI reference and getting-started (default base tag `:latest`, sample output), the CI integration how-to (pinning a minor with `--base-image`), and a short section on stating an account's id with a `00-<name>.conf` file.
- **CHANGELOG `[Unreleased]`:** `**Breaking:**` snapshot schema 37 records the base image's release, accounts, directories and `/var` tmpfiles entries; re-scan. `**Breaking:**` the default base image is `:latest` for the host's major release. Changed: the Containerfile drops its account, sysusers, directory, link-check and id-guard blocks and checks the base once with `verify-base.sh`. Changed: unit-state commands are written plain. Changed: SELinux settings apply in one `RUN`, and `policycoreutils-python-utils` is installed only when the base lacks it.

## 13. Left to the builder

- Step order inside `extract_baseline` and the exact `find` and `systemd-tmpfiles` invocations, within § 6.2's meanings.
- Whether `parse_rpm_va` keeps directory lines today, and making it do so if not (§ 7.4 reads `U`, `G`, `M` for directories).
- How the account-creator fact is computed (§ 6.2 item 5), as long as `Unknown` stays the fallback.
- The exact comment wording, within the voice rules: no em dashes in rendered text, and a section with nothing to say does not appear.
- Where `verify-base.sh`'s directory list comes from in code (the staged writes), and its sort order.
- Whether the `RUN` of `systemd-sysusers` names files or uses a glob that matches only inspectah's files.
- Placement of `install -d` when an unheld directory is written by an early `COPY` (repositories, keys): before that `COPY`, after the System Accounts lines.
- Refine's presentation of the new audit rows; refine needs no new control.

## 14. Follow-up brainstorms

1. **`--in-place` scan mode** (decision 8). Inputs recorded here, not designed: a readiness report listing accounts whose host id differs from the base and any host id that lands on a different account in the base (on RHEL 10.2, the host's gid 999 is `systemd-coredump` while image content at gid 999 is the base's `ssh_keys`); whether `nsswitch.conf` from authselect drops `altfiles` when the host's file wins the merge, which would hide every account that exists only in the base's `/usr/lib/passwd`; image files under `/usr` owned by those accounts; things on the host that should not be there before a move to bootc; aggregate id disagreement across hosts. The booted test that settles the `/etc` merge behavior needs a bootc carrying #2384.
2. **SELinux mode** (decision 12).
3. **Target image chooser** (decision 5): presets, EUS image paths, ELCP images, retiring the 2-year images.
4. **`/var/cache` and build-deleted paths in `migrated-var.conf`** (§ 0 item 5), unless answered there.
5. **Gathering the base's SELinux local store** so `apply-file-contexts.sh` becomes three plain lines (§ 0 item 3).
6. **Other lines that ignore the base's packages.** Noticed, not in scope: gate B's "WARNING: python3 not found in RPM package list" is written although the RHEL 10.2 base has `python3`. Same cause, same fix (read `baseline.packages`).

## 15. Strongest case against

- **A snapshot of the base is not the base.** Today's guards test the image actually being built. This design tests the image that was scanned, and decision 5 makes the two drift by construction: `:latest` moves. `verify-base.sh` re-checks only the facts its author thought of. Anything else the render relied on is unchecked: a base that starts creating a `/var` directory `migrated-var.conf` also creates (harmless), a base-held directory whose metadata changes (silent), a new local SELinux rule in the base (loud, in the script), a base that drops `python3` (loud). The claim is that the silent ones are listed; that claim rests on reading, not on a base that actually changed.
- **Package-created accounts lose their pin.** Under decision 7, an account a package creates gets whatever id dnf gives it on each build. On a host installed with today's shipped `bootc install to-existing-root`, `/etc/passwd` comes from the image, `/var` is rebuilt, and a later rebuild that numbers the account differently leaves the first build's `/var` data at the old id on hosts whose `/etc/passwd` was since modified. Decisions 13.8 and 13.10 existed for that. The design bets that dnf's allocation is stable enough across rebuilds of the same package set, and that in-place users will be on the merge path where the host's `/etc/passwd` wins. Neither is measured.
- **Plain unit commands fail far from the cause.** A `systemctl enable` that fails because dnf did not bring a dependency's package fails in the unit-state `RUN`, which reads as a unit problem, not a package one. The guard skipped silently, which was worse, but a named package on the install line (rejected by decision 9) would have failed at dnf, closer to the cause.
- **The evidence base is thin.** Two VMs, stock and driftify, plus purpose-built fixtures. "Never fired" means "not on these hosts". Hosts set up long ago, with hardened `/etc` modes or custom accounts under `/opt`, are the ones most likely to need the blocks this removes.
- **`verify-base.sh` is a new artifact to understand.** A reader now has a Containerfile, two scripts and a `sysusers/` directory where they had one file. Each is shorter and plainer, but the learning-tool use case (decision 6) is served by one file read top to bottom.

**Evidence that would change this design:**

- A booted check showing that two rebuilds of the same package set give a package-created account different ids. That would argue for pinning package accounts too (a `00-<name>.conf` per account a carried path names), which is a render rule, not a guard.
- A base, RHEL or otherwise, where `/etc/yum.repos.d`, `/etc/pki`, `/etc/systemd/system` or `/etc/containers/systemd` is a directory link, or a carried directory turns into one across a minor release. That would argue for keeping the link check in `verify-base.sh` permanently and widening it.
- bootc #2384 merging with a line-level `passwd` merge that prefers the image's ids. That would change which ids matter on the in-place path and might bring back an id step.
- A real host where a dependency's unit commands fail the plain `systemctl` line often. That would argue for naming such packages on the install line after all.

## Appendix A. The gate B Containerfile after this spec

Rendered by hand from the gate B snapshot following §§ 7.1 to 7.9, starting from what `main` already renders. The builder's golden test (§ 11.1) replaces this with real output.

```dockerfile
FROM registry.redhat.io/rhel10/rhel-bootc:latest
# Checked against RHEL 10.2 (digest sha256:c31402d782de). latest moves to each
# new RHEL 10 minor release. verify-base.sh stops the build if the base no
# longer has what this file relies on, and notes a different minor release.
COPY verify-base.sh /tmp/verify-base.sh
RUN bash /tmp/verify-base.sh && rm /tmp/verify-base.sh

# === Custom Repositories (2) ===
COPY config/etc/yum.repos.d/ /etc/yum.repos.d/

# === GPG Keys (1) ===
COPY config/etc/pki/rpm-gpg/ /etc/pki/rpm-gpg/
# Not copied: /etc/pki/rpm-gpg/RPM-GPG-KEY-redhat-release: the base image ships it (redhat-release, unmodified on the source host)


# === Repo-less RPM packages ===
# Repo-less package: gateb-probe (cached RPM, no repository provenance)
# WARNING: This package has no upstream repo and no GPG verification.
# Pre-excluded — uncomment after verifying provenance:
# COPY repoless-packages/gateb-probe-1.0-1.noarch.rpm /tmp/
# RUN dnf localinstall -y /tmp/gateb-probe-1.0-1.noarch.rpm \
#     && rm /tmp/gateb-probe-1.0-1.noarch.rpm
# "Container Management" degraded (member excluded): members rendered individually
# Optional members from "Container Management"

# === Packages (34) ===
RUN dnf install -y \
    at \
    audit \
    audit-rules \
    bat \
    cockpit \
    cronie \
    device-mapper-multipath \
    fd-find \
    firewalld \
    git \
    grub2-efi-aa64-cdboot \
    grub2-tools-extra \
    htop \
    httpd \
    info \
    langpacks-en \
    man-pages \
    nginx \
    nmap-ncat \
    nodejs \
    python3-pip \
    rsync \
    rsyslog \
    sssd \
    sssd-kcm \
    strace \
    tcl \
    tcpdump \
    tmux \
    tree \
    tuned \
    unzip \
    vim-enhanced \
    wget \
    && dnf clean all \
    && rm -rf \
        /var/cache/dnf \
        /var/lib/dnf/history* \
        /var/log/dnf* \
        /var/log/hawkey.log \
        /var/log/rhsm

# Not carried: not user-installed on the source host, and nothing this image installs needs it (13)
#   buildah
#   dnf-plugins-core
#   dracut-config-rescue
#   grubby
#   initscripts-rename-device
#   libsysfs
#   lshw
#   lsscsi
#   parted
#   prefixdevname
#   rootfiles
#   samba-core-libs
#   samba-ndr-libs


# === Service Drop-ins ===
# 3 unit drop-in(s): override snippets for systemd units
COPY drop-ins/etc/systemd/system/ /etc/systemd/system/

# === Scheduled Tasks ===
COPY config/etc/systemd/system/ /etc/systemd/system/
# Local timers carried with their configuration or drop-in row (2): driftify-backup.timer, myapp-report.timer
# Converted from cron: 4 timer(s): cron-backup-daily, cron-crontab, cron-daily-cleanup-sh, cron-appuser
RUN systemctl enable -- \
    cron-appuser.timer \
    cron-backup-daily.timer \
    cron-crontab.timer \
    cron-daily-cleanup-sh.timer
# FIXME: 2 at job(s) found — convert to systemd timers or cron
#   at job: 
#   at job: ${SHELL:-/bin/sh} << ''marcinDELIMITER0c863098''; touch /tmp/driftify-at-probe; marcinDELIMITER0c863098

# === Configuration Files ===
# 57 config file(s) captured

COPY config/etc/ /etc/

# === Provisioning ===
# Not in the image: this host's identity. At provisioning:
#   realm join (or ipa-client-install, adcli join)
#   subscription-manager register (or rhc connect)
#   insights-client --register (or rhc connect)
#   deliver the private keys at deploy time

# === Authentication Profile (authselect) ===
# Profile and features from /etc/authselect/authselect.conf; authselect select writes nsswitch.conf and the PAM files from them
RUN authselect select sssd with-faillock --force

# === Systemd Unit State ===
# FIXME: tmp.mount is masked on the source host, where /tmp is then a directory on the root filesystem. Not carried: the bootc base image mounts /tmp from this unit, and without it /tmp is read-only.
RUN systemctl set-default -- multi-user.target \
 && systemctl enable -- \
        driftify-also-member.service \
        getty@tty2.service \
        httpd.service \
        nginx.service \
        myapp-report.timer \
 && systemctl disable -- cockpit.socket \
 && systemctl mask -- \
        bluetooth.service \
        kdump.service
# Advisory: driftify-also-main.service is enabled on the source host. Not carried: /etc/systemd/system/driftify-also-main.service sets [Install] for driftify-also-main.service, so the units systemctl enable reaches through Also= in the image may not be the ones recorded.
#   After reading that file, add after the configuration COPY:
#     RUN systemctl enable -- driftify-also-main.service
# Advisory: multi-user.target.wants/driftify-static.service is a link on the source host that driftify-static.service's [Install] section there does not make (it names no link: none, only Also=, or a list a drop-in reset to empty). Not carried.
#   To carry it, add after the configuration COPY: RUN systemctl add-wants -- multi-user.target driftify-static.service

# === Language Packages ===
# WARNING: python3 not found in RPM package list — add it before this section

# WARNING: This environment contains packages with C extensions that may need
# native compilation toolchains (gcc, python3-devel).
# pip packages: /opt/myapp/venv (from requirements.txt, RPM-filtered)
COPY language-packages/pip/77fce1b75e7a/requirements.txt /tmp/venv-requirements.txt
RUN python3 -m venv /opt/myapp/venv \
    && /opt/myapp/venv/bin/pip install -r /tmp/venv-requirements.txt \
    && rm /tmp/venv-requirements.txt

# pip packages: /opt/legacy-app/venv (from requirements.txt, RPM-filtered)
COPY language-packages/pip/3ee13faaf2c5/requirements.txt /tmp/venv-requirements.txt
RUN python3 -m venv --system-site-packages /opt/legacy-app/venv \
    && /opt/legacy-app/venv/bin/pip install -r /tmp/venv-requirements.txt \
    && rm /tmp/venv-requirements.txt

# npm packages: /opt/webapp (from package-lock.json)
COPY language-packages/npm/23f9725da273/package.json /opt/webapp/package.json
COPY language-packages/npm/23f9725da273/package-lock.json /opt/webapp/package-lock.json
RUN cd /opt/webapp && npm ci --production

# npm global packages: /usr/local/lib/node_modules (detected via npm list -g)
RUN npm install -g -- @angular/cli @types/node pm2 typescript


# === Unmanaged files (no package manager provenance) ===
# These files were copied directly from the source host. They have
# no upstream update path and must be manually maintained.
# Credentials in some were replaced with REDACTED_* placeholders before
# bundling: secrets-review.md says how to supply the real values.
COPY unmanaged/opt/legacy-app/requirements.txt /opt/legacy-app/requirements.txt
COPY unmanaged/opt/myapp/ /opt/myapp/
COPY unmanaged/usr/local/bin/ /usr/local/bin/
# === Container Workloads (3) ===
COPY quadlet/ /etc/containers/systemd/

# === Compose Stacks (reference only) ===
# === Compose stacks detected ===
# The following compose stacks were running on the source host.
# These are application workloads, not OS configuration.
# See compose/ in the build context for the original files.
#
# Consider converting to Quadlet units — .container files under
# /etc/containers/systemd/ that let systemd manage your container
# workloads natively.
#   man quadlet(5)
#   https://docs.podman.io/en/latest/markdown/podman-systemd.unit.5.html
#   https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/10/html/building_running_and_managing_containers/porting-containers-to-systemd-using-podman
#
#   - /opt/myapp/docker-compose.yml (2 services)

# === Kernel and Boot Configuration ===
# Tuned profile: throughput-performance
RUN echo "throughput-performance" > /etc/tuned/active_profile \
 && echo "manual" > /etc/tuned/profile_mode

# === Security & Access Control ===
# FIXME: 1 custom SELinux policy module(s) not carried: permissive_rhcd_t
# On the host, `semodule -c -E <name>` writes <name>.cil. Put each file in
# config/selinux/ and uncomment the two lines below.
# COPY config/selinux/ /tmp/selinux/
# RUN semodule -i /tmp/selinux/*.cil && rm -rf /tmp/selinux/
# SELinux settings from the source host: 4 booleans, 1 file context rule and
# 1 port label. selinux/apply-file-contexts.sh adds the file context rule;
# read it before building. One RUN, because every RUN that changes the policy
# stores a full copy of it.
COPY selinux/apply-file-contexts.sh /tmp/apply-file-contexts.sh
RUN setsebool -P \
        virt_use_nfs=on \
        virt_sandbox_use_all_caps=on \
        httpd_can_network_connect=on \
        httpd_can_network_relay=on \
 && bash /tmp/apply-file-contexts.sh \
 && semanage port -a -t http_port_t -p tcp 8081 \
 && rm /tmp/apply-file-contexts.sh

# === /etc/hosts Additions ===
# FIXME: These /etc/hosts entries need to be added to the image:
#   10.10.10.10 app.internal app
#   10.10.10.11 db.internal db

# === Proxy Configuration ===
# etc/profile.d/proxy.sh: export HTTP_PROXY=http://proxy.internal:3128
# etc/profile.d/proxy.sh: export HTTPS_PROXY=http://proxy.internal:3128
# etc/profile.d/proxy.sh: export NO_PROXY=localhost,127.0.0.1,.internal,github.com,githubusercontent.com,ghcr.io,quay.io,registry.redhat.io

# === /var directory provisioning ===
# /var directories provisioned via tmpfiles.d
COPY config/usr/lib/tmpfiles.d/migrated-var.conf /usr/lib/tmpfiles.d/migrated-var.conf
# FIXME: confirm the base image creates /var/lib/myapp; on the host myapp.service created it and no package owns that unit; if the base does not, uncomment the next line
#d /var/lib/myapp 0755 root root -

# === Validate bootc compatibility ===
RUN bootc container lint
```

Lines kept verbatim from today's output (the em dashes in the repo-less, at-job, language-package and compose comments among them) are out of this spec's scope and unchanged. The `/var/lib/myapp` FIXME stays in this appendix because deciding it needs the base tmpfiles fact (§ 7.9), which this hand rendering does not have.
