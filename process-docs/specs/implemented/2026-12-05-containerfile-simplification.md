# Containerfile Simplification: Gather Facts at Scan Time, Write Plain Lines

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-05 |
| Status | Implemented on inspectah main: Landing A `4dcfc39f..1479159f`; Landing B `1479159f..65e75707`; the real-host fix for accounts declared only in sysusers.d `dc103b26..0bfa8ddc`; docs, CHANGELOG and skills `0bfa8ddc..314ea325`. The decisions in § 4.1 are Mark Russell's (2026-12-05). The items in § 4.2 were implemented as proposed. |
| Release | 0.9.1-beta.1 (the tag waits on this spec, 2026-12-05). |
| Scope | What the generated Containerfile writes for accounts, ownership, directory links, unit state, SELinux lines and the base image tag; the new facts the scan reads from the base image container it already starts, and the snapshot fields only the removed blocks read; one new build-context script, `verify-base.sh`; the readability rewrite of `selinux/apply-file-contexts.sh`; how `RUN` lines are grouped; a user docs page on update size and rechunking. |
| Out of scope | The `--in-place` scan mode (§ 14.1). SELinux mode (§ 14.2). The target image chooser, presets, EUS and ELCP images (§ 14.3). Scan-time dnf resolution (decision 10). Any chunkah flag (decision 11). |
| Backlog items | § 10 lists the seven read for this spec and what this spec does to each. |
| Inputs | The 2026-12-04 inventory of every Containerfile mechanism and what it protects against; the 2026-12-05 research on layer count, `RUN` grouping and chunkah; the 2026-12-05 research on ids on the in-place path (bootc #2317, #2384, #2586); the upstream sources on directory metadata named in § 3. Facts this spec needs from them are restated where used. |
| Verified | Code read at inspectah `82a549ef` (2026-12-05); the staging, unmanaged-copy, account, aggregate and target-classifier code § 6 and § 7 rely on re-read at `d407850a`; the early-copy, accounts-phase, directory-block, tarball-writer and build-extraction code § 7.3, § 7.4 and § 8 rely on re-read at `633ef50a`. Line numbers are a convenience; the symbol name is the identifier. The before excerpts are the gate B RHEL 10.2 single-host export (rendered at `0c3488ac`, 2026-12-04); § 7.10 says which of its lines `main` has already changed. Measured 2026-12-05 with `podman run --network none` on local copies of `registry.redhat.io/rhel10/rhel-bootc:latest` (10.3) and `rhel9/rhel-bootc:9.8`: the release note and the directory-link check of `verify-base.sh` (a note on both, a failure on a planted link), a merged `setsebool -P a=on b=on`, the `/srv` equivalence and rule steps of `apply-file-contexts.sh` (a second run changes nothing), and the sizes of the new scan facts (§ 6.3). The two-direction id check (§ 7.2) and the checked lookups (§ 7.2, § 7.7) are not yet run. Measured 2026-12-05 inside the RHEL 9.8 bootc base (systemd 252, coreutils 8.32) and the RHEL 10.2 bootc base (systemd 257, coreutils 9.5): `systemd-sysusers` id allocation within one call (§ 3, § 7.3), a package installed after the declarations, the shell a declared user gets, and the group and setgid bit `install -d`, `mkdir -p` and `chmod` give a directory under a setgid parent (§ 3). The 21 MB policy-store layer per `setsebool -P` was measured on a RHEL 9.8 bootc base. The gate B 10.2 snapshot was read for carried directory ownership: `/etc/sssd` (`root:sssd 0750`) is the only carried directory not owned by `root:root`. Nothing was built with `podman build` and nothing was booted for this spec; § 11.2 names those checks. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Intent

The generated Containerfile is as simple, elegant and readable as possible, like hand-written work. It gets users most of the way and teaches as it goes; it is not a turnkey tool that encodes every edge case. Generous comments are fine. Unavoidable logic goes in script files. A section with nothing to say does not appear (Mark Russell, 2026-12-04).

Most of what makes today's Containerfile unreadable has one cause: the render cannot see the base image, so decisions it could make once are moved into the build as shell. On the gate B RHEL 10.2 export that means 7 link-check loops before `COPY` lines, an accounts block that creates nothing (the base already holds `sssd`), a 90-line block with two `awk` sysusers.d tokenizers that pins an id the base already holds, a directory block and an ownership block that restate eight packages' own modes, four provisioning id guards for ids no RHEL base uses, a `[ -e ]` test on one unit, and an 8-line `dnf install` of a package the RHEL 10 base already has. The scan already starts a container from the base to run `rpm -qa` (`extract_baseline`, `crates/collect/src/baseline.rs`). This spec has that container answer the other questions too, so the render can decide once and write the line a person would write, or nothing.

What the render cannot know is what happens after it: a user edits `FROM`, or `:latest` moves. That is the user's responsibility (decision 2), with one short script, `verify-base.sh`, that checks at build time the few facts that would otherwise go wrong silently (decision 3).

## 2. Goals, non-goals, anti-goals

**Goals**

- The gate B export's Containerfile goes from 415 lines and 46 layers to about 237 lines and 28 layers (§ 7.10), with no guard loops, no `awk`, and no account, directory or sysusers block.
- Every fact the render decides from is in the snapshot, read at scan time from the host or the base image, and the snapshot keeps no fact that nothing reads (decision 16).
- Each fact the build relies on that could change under a new base without an error is checked once, by `verify-base.sh`, with a message that says what to do.
- Scripts an admin reads use descriptive names, comments and functions (decision 4).
- `RUN` lines are grouped by what they do, which also removes duplicated policy-store copies.

**Non-goals:** matching the host's ids for accounts the base holds or a package creates (decision 7; in-place id work is § 14.1); the SELinux mode policy, the target chooser, scan-time dnf resolution, chunkah support; unit advisory wording and the marker vocabulary beyond what this spec touches (§ 10).

**Anti-goals:** no new build-time guard in the Containerfile (a check that cannot be decided at render goes in `verify-base.sh` or is not made); no logic that defends against hand edits (decision 2); no extra packages on the install line to make a later command certain (decision 9); no compatibility code for older snapshots: the schema version goes up and older snapshots are re-scanned (Mark Russell, 2026-11-20).

## 3. Constraints

- **Which layer sets a directory's owner and mode depends on the bootc backend.** OCI image-spec `layer.md` (§ Applying Changesets) says a later layer's entry for an existing directory replaces its attributes: last wins, which is what `podman run` shows. bootc's ostree backend, the one RHEL bootc bases use, builds the deployed tree by checking out each layer in order in ostree's `UnionFiles` mode (`write_merge_commit_impl`, ostree-ext `container/store.rs`), and ostree's checkout sets owner, mode and xattrs only on a directory it creates (`checkout_tree_at_recurse`, `ostree-repo-checkout.c`). So the first layer wins on `bootc install to-disk`, `install to-existing-root`, `switch` and `upgrade` (measured on RHEL 9.8 and 10.2, bootc 1.16.4, 2026-11-26). The composefs backend merges with `Directory::merge` (composefs-rs `generic_tree.rs`): last wins. First-layer-wins is an upstream bug. bootc PR #2571 (merged 2026-11-20, in v1.17.5) fixes only `/`; bootc PR #2236, open on 2026-12-05, adds plumbing that nothing in the ostree backend calls, so no general fix is wired in and this spec designs for first-layer-wins (decision 17). **The rule that holds on both backends: every layer that has an entry for a directory carries its final owner and mode.** Only the first and the last such layer decide, so a middle layer that disagrees is harmless once the last one restores the owner. No line in a derived image can change the metadata of a directory the base holds on an ostree host.
- **`COPY` writes every file and directory `root:root`** and keeps the build-context mode. A directory `COPY` onto a path that is a directory link in the image replaces the link with a plain directory holding only the copied files (measured on `/etc/ssl/certs`, RHEL 9.8 and 10.2, 2026-11-27).
- **Missing parents are made `0755`** by a single-file `COPY` (buildah's copier default), by `mkdir -p`, and by `install -d` whatever its `-m` (GNU coreutils manual), owned `root:root` unless a parent is setgid. None of them reads the staged parent's mode. Under a setgid parent, a directory `mkdir -p` or `install -d` creates, its missing parents included, takes the parent's group and the setgid bit and comes out `2755` (the kernel's rule), unless the command sets them: `install -d -m 00700` clears the inherited setgid bit but keeps the inherited group, and `install -d -o root -g root` resets the group (measured on RHEL 9.8 and 10.2, coreutils 8.32 and 9.5, 2026-12-05). A single-file `COPY` under a setgid parent is not measured.
- **GNU `chmod` keeps a directory's setuid and setgid under a four-digit numeric mode**: on a `2770` directory `chmod 0700` gives `2700` and `chmod 00700` gives `0700` (measured with coreutils 8.32 on RHEL 9.8 and 9.5 on 10.2, `process-docs/skills/carried-file-ownership.md`).
- **`systemd-sysusers` silently takes another id** when the requested one is used, and never renumbers an existing account. A `u` line's primary group is the same-named group unless the id field says `uid:group` (`sysusers.d(5)`). All sysusers.d files sort by name across directories and the earliest entry for a name wins; files named on the command line are read in command-line order instead (measured for id allocation). One call processes every group line before any user line and reserves a pinned id only when it reaches that line, so an unpinned line earlier in the call takes a later line's pinned id with no error (measured on RHEL 9.8 and 10.2, systemd 252 and 257, 2026-12-05: `g aagrp -` named before `g bbgrp 982` gave `aagrp` 982 and `bbgrp` 981, exit 0; the same for `u` lines).
- **The RHEL bootc bases keep most accounts in `/usr/lib/passwd` and `/usr/lib/group`** through nss-altfiles. `getent` sees both files.
- **Each `RUN` that changes the SELinux policy carries a full copy of the policy store**: 21 MB uncompressed per `setsebool -P` `RUN`, measured on a RHEL 9.8 bootc base. A second `dnf install` duplicates the rpmdb (40 MB on the RHEL 9.8 base).
- **The base image is already chunked** (66 layers on RHEL 9.8 and CentOS Stream 10). bootc 1.9.0 or later is needed to pull an image with more than 128 layers; RHEL 9.8 and 10.2 ship bootc 1.16.4.
- **RHEL 9.8, 9.9 and 10.3 bootc bases leave `install_weak_deps` at its default (on)**, read from `/etc/dnf/dnf.conf` in each image, 2026-12-05.
- **The in-place design** (bootc #2317, #2384, #2586, all open on 2026-12-05) keeps `/var` and merges `/etc` per file: a file the host modified wins whole. So each host keeps its own `/etc/passwd` and `/etc/group`, and every account the host had resolves to the host's id.

## 4. Decisions

### 4.1 Decided

1. **Gather, don't guard.** Where the Containerfile carries an edge case only because the scan did not collect a fact, the scan collects the fact instead. Tarball growth is judged case by case (Mark Russell, 2026-12-05). § 6.3 gives the growth here: about 50 KB of JSON on a 5.9 MB snapshot.
2. **Hand edits are the user's responsibility.** Editing `FROM`, using `:latest`, or other hand edits make the user responsible for the result. The Containerfile states which base it was rendered and checked against; it does not defend against later edits (Mark Russell, 2026-12-05).
3. **A base check script.** A short script checks, at build time, that the base still has what the render relied on (Mark Russell, 2026-12-05). What it checks is proposal H.
4. **Scripts admins read are human-readable**: descriptive variable names, comments, no one-letter names. `selinux/apply-file-contexts.sh` fails this and is rewritten under this spec (Mark Russell, 2026-12-05). § 7.7.
5. **The default base image tag is `:latest` for the host's major release**, and the user can override it with `--base-image`. The Containerfile comment records the minor version and digest it was checked against. A pinned minor silently stops getting updates for users without EUS access. The target chooser, presets, EUS image paths, the 6-year ELCP images and retiring the 2-year images are a separate brainstorm (Mark Russell, 2026-12-05).
6. **Three use cases**: a learning tool; new and redeployed servers with no in-place data, where ids do not matter; and true in-place migration, where `/var` stays and `/etc` is a three-way merge, and the user cares about ids matching their data but does not need config carried. Design for the in-place path with `/var` kept and `/etc` merged (bootc #2384, #2586, issue #2317), which is expected to merge (Mark Russell, 2026-12-05).
7. **When a package creates an account, inspectah stays out of the way.** Ids matter only when `/var` is migrated in place. A customer with consistent ids that differ from the base's should be able to state them (Mark Russell, 2026-12-05). Proposal J says what "state them" covers.
8. **An `--in-place` scan mode** (fast scan, minimal tarball, minimal Containerfile, refine still available as a Containerfile browser) is a separate brainstorm and spec, with its readiness report and aggregate id disagreement (Mark Russell, 2026-12-05). § 14.1 records inputs.
9. **Unit-state commands are written plain**: no `[ -e <unit file> ]` test and no extra package on the install line. A package the host had is assumed to reach the image; if dnf does not bring it, the build fails at `systemctl` and the user fixes it. If a base ever turns weak dependencies off, inspectah warns rather than adding logic (Mark Russell, 2026-12-05).
10. **No scan-time dnf resolution** in this spec; the 2026-11-21 no-solver ruling stands (Mark Russell, 2026-12-05).
11. **chunkah is not supported downstream yet.** It is available upstream, and `rpm-ostree compose build-chunked-oci` is the rough downstream equivalent. No flag and nothing in the Containerfile (Mark Russell, 2026-12-05).
12. **SELinux mode** is a separate brainstorm. This spec covers only the Containerfile mechanics of SELinux lines (Mark Russell, 2026-12-05).
13. **Directory ownership follows the every-layer rule (§ 3).** A real ownership difference on a directory created by a package the build installs is applied in the same `RUN` as that `dnf install`. After the `COPY` that writes a directory `root:root`, one plain `chown` line restores the owner of each copied directory whose final owner is not root, whether that is the package's default or a real difference. Mode needs nothing: the staged tree carries it. A directory the base holds whose host metadata differs from the base's cannot be changed on an ostree host: it gets a one-line comment and an audit row. No link loop, no `if [ ! -e ]`, no restating root-owned defaults (Mark Russell, 2026-12-05). § 7.4. Review found the mode clause too broad; proposal B corrects it, for Mark to confirm.
14. **An account follows the package that creates it.** If that package does not reach the image (excluded, not carried, or not in the target), inspectah declares nothing. The carried files that name that owner are copied `root:root` and get a one-line comment instead of a `chown`: "owned by appsvc on the source host; appsvc comes from `appsvc-server`, which this image does not install" (Mark Russell, 2026-12-05). § 7.3.
15. **Excluded packages in refine.** When a package is excluded, its configs and units are greyed out and excluded by default, and the user can override. A follow-up for the refine UI, not this spec (Mark Russell, 2026-12-05). § 14.6.
16. **The schema change removes what this spec retires.** A snapshot field that only the machinery this spec removes reads leaves the schema in the same change that adds the base facts, so schema 37 is one change, not an addition with cruft left behind (Mark Russell, 2026-12-05). § 6.5.
17. **Directory metadata keeps the every-layer rule, and today's renderer machinery stays where it already handles a case.** The ostree backend's first-layer-wins is an upstream bug, but no fix is wired in (bootc PR #2236 is plumbing with no caller), so the spec designs for it. The Containerfile still reads simply; complexity that renders only when its case occurs is acceptable (Mark Russell, 2026-12-05). The link check before directory commands stays, as a `verify-base.sh` check called in the install `RUN` before those commands, with no inline guard in the Containerfile (Mark Russell, 2026-12-05). § 7.2, § 7.3, § 7.4.
18. **Declared accounts get the `systemd-sysusers` default shell** (`/usr/sbin/nologin` for a nonzero id), not the source host's shell (Mark Russell, 2026-12-05). § 7.3.
19. **Edge cases are cut to the simplest safe option, with the limitation stated** (Mark Russell, 2026-12-05), under the standing rule that a case that keeps failing review is cut, not refined, when the common case stays easy (Mark Russell, 2026-11-29). § 7.11 lists them.

### 4.2 Proposed, for Mark to confirm

- **A. Remove the id machinery from the Containerfile** (proposed): the accounts block, the sysusers block with both `awk` programs, the `inspectah-accounts.conf` mirror and override, and the provisioning uid and gid guards. Keep one sysusers file per account name, `00-<name>.conf` (in a fleet a same-named user's line in `01-<name>.conf`), sorting before package files, only when nothing on the source host creates the account, its primary group exists before the packages, and a carried file or tmpfiles line needs it; the user edits the id there. A fleet's accounts phase stays for its local users (aggregate decision 58). § 7.3, § 9.
- **B. Files compare against `root:root`, directories against their first writer** (proposed). `COPY` writes every file `root:root` whatever the package declared, so a carried file owned by `sssd` keeps its `chown` even when that is the package's own owner; a file's restoring `chmod` is planned on its own, as today. A directory's first writer is, in build order, the base, a `COPY` before the packages, a package the build installs, or a later instruction, as today's directory block ranks them. A directory the base or an installed package creates first compares against it (`rpm -V` flags `U`, `G`, `M`). A directory an early `COPY` creates, an installed package's included, is made at its final metadata in a `RUN` before that `COPY` when that is not `root:root 0755` or it sits under a setgid ancestor; an installed package that ships it at other metadata also gets its correction in the install `RUN`. Any other carried directory whose final metadata is not `root:root 0755`, or that sits under a setgid ancestor, is made explicitly, parents first, in the install `RUN`: a single-file `COPY`, `mkdir -p` or `install -d` would otherwise create it at `0755`, and under a setgid ancestor with that ancestor's group and setgid bit. Every directory command writes both owner and group, root included, and a five-digit mode. This corrects decision 13's "mode needs nothing", which holds only where a directory `COPY` is the first writer. § 7.4.
- **C. Directory links** (proposed): the scan records the base's directory links under `/etc`, `/opt` and `/usr/local`. A carried directory that is a link in the base is left out of the staged tree with a FIXME saying where its files are and why; never seen on a real host. The repository and GPG key directory loops and the 40-path config loop go. § 7.5.
- **D. Group `RUN` lines by what they do** (proposed): one policy `RUN` for booleans, file contexts and ports, one `systemctl` `RUN`, `policycoreutils-python-utils` on the main install line only when the base lacks it. § 7.8.
- **E. chunkah and `rpm-ostree compose build-chunked-oci` get a user docs page** in `docs/`, not a flag (proposed). § 12.
- **F. Base facts are all or nothing** (proposed). The new fields are required; an `exec` that fails in the running baseline container fails the extraction the way a failed `rpm -qa` does today, so a snapshot has every base fact or no `baseline`. § 6.1.
- **G. `migrated-var.conf` filters** (proposed): the existing creator filter stays, and `/var/cache/**`, `/var/lib/dnf/**` and the paths the install `RUN` deletes are dropped by rule. The base's `/var` and its tmpfiles entries are not read: a carried `/etc/tmpfiles.d` file can override a base file of the same name and remove its line, so a path the base declares is not proof the image creates it. § 7.9.
- **H. `verify-base.sh` runs once, at the end of the `dnf install` `RUN` and before the directory commands there, and fails only on facts that would go wrong silently** (proposed): a directory link that a later `COPY` would replace or that a directory command would act through, including one a package created, and an account whose name and id do not match each other, in either direction, after `systemd-sysusers` and the install. A different minor or major release or another distribution prints a note, not a failure (decision 2). The script reads declared ids from the `sysusers/` files, so an id is changed in one file. An account's id is checked only where a numeric `chown`, a sysusers file or an active `migrated-var.conf` line depends on it: generated tmpfiles lines name every other account by name, which needs no check, and write a directory-service account by number. The repository and key directories copied before the install are not checked at that point: no RHEL bootc base has made one a link. § 7.2.
- **I. `PackageCreates` applies only when the creating package reaches the image** (proposed), in the base or the install set; decision 14 covers the rest. § 7.3.
- **J. Stating ids covers only accounts the image creates** (proposed): an account in a `00-<name>.conf` inspectah writes, or one a package creates. A sysusers file cannot renumber an account the base already holds; that belongs to the `--in-place` brainstorm. § 7.3.
- **K. Fleet aggregates with `:latest`** (proposed): the target is chosen as today, then one input with that target and a `baseline` is chosen by newest extraction, and both the base facts and the RPM baseline fields come from it. The audit report names each host checked against another minor or digest. § 6.4.
- **L. `apply-file-contexts.sh` gets the readability rewrite now** (proposed); gathering the base's SELinux local rules so the script becomes plain `semanage` lines is a follow-up (§ 14.4).

## 5. Approaches considered

1. **Keep the guards, move them into scripts.** Rejected: it keeps all the logic, only hides it, and the checks it keeps mostly test facts the scan can know (the base's accounts, links, packages).
2. **Drop the guards, gather nothing.** Rejected: two failures are silent. A directory `COPY` over a base link loses the link's content with no error, and `systemd-sysusers` quietly takes another id.
3. **Gather at scan time, write plain lines, re-check the silent facts once in `verify-base.sh`.** **Picked.** It is decisions 1 to 3 together.
4. **First-boot id reconcile unit** (re-own `/var` data to the image's ids, or renumber `/etc/passwd`). Rejected for this spec: on the in-place merge path the host's own `/etc/passwd` wins and `/var` already lines up, so a re-own would break every service; on the shipped `to-existing-root` path `/var` starts empty. Ids on the in-place path go to the `--in-place` spec.
5. **Scan-time dnf transaction in the base.** Ruled out by decision 10.

## 6. Scan additions

All new facts come from the baseline container `extract_baseline` already creates, starts with `--network none`, and removes (`crates/collect/src/baseline.rs`, after `rpm -qa`). Each is one `podman exec`.

### 6.1 Types

```rust
/// What the scan read from the base image's container. Every field is read
/// in the same container run as `packages`; a failed read fails the whole
/// extraction, so a snapshot has all of these or no `baseline`.
pub struct BaselineData {
    pub image_digest: String,
    pub packages: HashMap<String, BaselinePackageEntry>,
    pub extracted_at: String,
    /// The base's /etc/os-release, in the `OsRelease` type the snapshot
    /// already uses for the host's (`os_release`).
    pub release: OsRelease,
    /// Every account `getent passwd` and `getent group` list in the base.
    pub accounts: BaseAccounts,
    /// Directories and directory links under /etc, /opt and /usr/local, and
    /// the links at the top of the filesystem (/srv, /home, /root, ...), as
    /// the container shows them: the last layer's metadata. A deployed
    /// ostree host keeps the first layer's, which can differ (§ 7.4).
    pub paths: BTreeMap<AbsolutePath, BasePath>,
    /// `install_weak_deps` from the base's /etc/dnf/dnf.conf.
    pub installs_weak_deps: bool,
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

**Base unknown** (no `baseline`: hand-built snapshots and failed extractions). The render writes the same plain lines as when the base lacks every account and has no links, writes no `verify-base.sh`, and says once under `FROM`: "# Not checked against a base image: the scan could not read one."

### 6.2 What the scan reads

| # | Fact | Command in the baseline container | Used for |
|---|---|---|---|
| 1 | Release | read `/etc/os-release`, parsed as the host's is | The `FROM` comment; the header and release note of `verify-base.sh` (`NAME`, `ID`, `VERSION_ID`) |
| 2 | Accounts | `getent passwd`, `getent group` | Whether an account a carried path needs is in the base (§ 7.3); whether a declared id is taken at render (§ 7.3) |
| 3 | Directories and directory links | `find /etc /opt /usr/local -xdev \( -type d -o -type l -xtype d \)` with mode, uid, gid and link target, plus the links directly under `/` | Directory links a `COPY` would replace (§ 7.5); a carried directory's metadata in the base (§ 7.4); the `/var`-linked top-level directories the SELinux script needs, replacing `VAR_SYMLINKED_TOPLEVELS` and `BASE_VAR_SYMLINKS` (`render/selinux.rs`) |
| 4 | Weak dependencies | read `/etc/dnf/dnf.conf` | The weak-dependency comment (§ 7.6) |

Two host-side facts:

- **Which package creates each account** is computed at render from fields the snapshot already has and the aggregate already merges: the name of the host's `/usr/lib/sysusers.d` file that declares it (`ownership.users[].declared_by`, `ownership.groups[].declared_by`, merged by most hosts as today), joined to `rpm.file_ownership` for the package that ships that file. Nothing new persists, and the declaration keeps only the file name (§ 6.5). A package that only ships files owned by an account is not evidence that it creates the account.
- **`%ghost` paths.** The flags query the config inspector already runs lists every packaged path with its flags; the scan keeps the `%ghost` ones under `/etc`, `/opt` and `/usr/local` as `rpm.ghost_paths` (the aggregate takes the union). A package that lists a directory only as `%ghost` does not create it (§ 7.4).

```rust
/// What creates an account on the source host, as far as the scan can tell.
pub enum AccountCreator {
    /// A sysusers.d file this package ships declares it.
    PackageSysusers { package: String },
    /// Nothing the scan can see creates it.
    Unknown,
}
```

`Unknown` is the fail-safe direction: the render then declares the account itself (§ 7.3). If a package did create it after all, that package finds the account present and leaves it alone.

### 6.3 Tarball cost

Measured on `rhel10/rhel-bootc:latest` (10.3), 2026-12-05: 38 users and 67 groups (about 3 KB of JSON), 661 directories and links, 618 of them under `/etc` (about 40 KB, 5 KB compressed), and under 2 KB for the release and weak-dependency facts. About 45 KB in all, under 1% of the gate B snapshot's 5.9 MB. The `%ghost` paths are not measured.

### 6.4 Fleet aggregate

Today `select_target_image` picks the most common target reference (or `--target-image`), and `select_baseline` and `find_baseline_host_idx` (`core/src/aggregate/mod.rs`) each take the first host by name with that target and a `baseline`. With `:latest`, hosts scanned on different days can have read different minors and digests. After: the target is chosen as today; then one input with that target and a `baseline` is chosen, the newest `extracted_at`, ties to the host name; the aggregate's `baseline` and the RPM baseline fields `merge_rpm_sections` takes from the baseline host both come from that one input (proposal K). The audit report names each host whose facts came from another minor or digest. With `:latest` a 10.2 host is compared against a 10.3 base, so packages that differ only by the minor update appear in the package comparison; that is wanted, since 10.3 is the target.

### 6.5 Schema

`SCHEMA_VERSION` goes from 36 to 37 in one change that adds the base facts and removes the fields only the removed blocks read (decision 16).

**Added:** `baseline.release`, `baseline.accounts`, `baseline.paths` and `baseline.installs_weak_deps` (§ 6.1), required whenever `baseline` is present (proposal F); `rpm.ghost_paths` (§ 6.2). `AccountPlan`, `DirectoryPlan`, `FileLine` and `AccountCreator` are render types and never persist.

**Removed**, all in `crates/core/src/types/ownership.rs`:

| Field or type | What reads it today | Why nothing reads it after this spec |
|---|---|---|
| `SysusersDeclaration.id` and its type `SysusersId` (`Pinned`, `Unpinned`) | The sysusers override (`declared`, `render/ownership.rs`), which pins a package line that leaves the planned id free or fixes another; the aggregate's `declaration_key`, as the last tie-break between declarations | The override goes (§ 9, rule 13.10). A package's account gets dnf's id (decision 7), so whether the package's line fixes one decides nothing. The aggregate breaks ties on the file name alone |
| `SysusersFile` (`Named`, `Refused`), `SysusersFileName` and `SysusersFileNameError`: the `ExportToken` parse with its `.conf` and leading-character rules | The override writes the file name into a `RUN` line as an operand and a redirect target; `Refused` feeds the `RefusedSysusersFile` notice row | No instruction writes a host sysusers.d file name. The creator join (§ 6.2) only looks the name up in `rpm.file_ownership`, and a name the parse would refuse is still a valid key there |
| `HostUser.shell` | The accounts block's `useradd -s` (`SystemAccount::User`, `render/ownership.rs`) | The accounts block goes. A `00-<name>.conf` `u` line writes name, id, GECOS and home, so a declared account gets the `systemd-sysusers` default shell, `/usr/sbin/nologin` for a nonzero id (decision 18, § 7.3). Local users keep the users section's own `shell` |

With its id and the parse gone, a declaration is the name of the declaring file: `declared_by: Option<String>` on `HostUser` and `HostGroup`, a file name under `/usr/lib/sysusers.d` as the host has it. A fleet merges it by `process-docs/specs/implemented/2026-11-29-aggregate-contract-convergence.md` decision 51: the most prevalent among the hosts holding the pinned id, a tie to the first file name, and "no declaration" loses every tie; the rule's last tie-break, by declared id, has no id left to compare. Two declarations with one file name are now one value, so hosts whose files differed only in the id they declared count together. `SysusersDeclaration` goes with its fields.

Everything else in the ownership section stays, each field read by § 7.3 or § 7.4 or by the audit report's account and ownership rows. `ownership.paths` keeps its recording rule: a carried directory the scan does not record is `root:root 0755` on the host, which is also what every first writer other than the base or a package gives it, so the rule still yields every carried directory's final metadata (§ 7.4).

`**Breaking:**` changelog line: the snapshot records more of the base image and drops the sysusers id, file-name and shell fields the removed blocks read, and the Containerfile changes in the ways below; a system account the image declares now gets the `systemd-sysusers` default shell (`/usr/sbin/nologin`) instead of the source host's shell; re-scan.

## 7. Render changes

### 7.1 `FROM` and the base tag

`resolve_from_os_release` (`crates/core/src/baseline.rs`) resolves:

| Host | Today | After |
|---|---|---|
| RHEL 9.x, RHEL 8.x | `rhel9/rhel-bootc:<minor, floor 9.6>` | `rhel9/rhel-bootc:latest` |
| RHEL 10.x | `rhel10/rhel-bootc:<minor, floor 10.0>` | `rhel10/rhel-bootc:latest` |
| CentOS Stream | `centos-bootc:stream<N>` | unchanged |
| Fedora | `fedora-bootc:<release, floor 41>` | unchanged: `fedora-bootc:latest` would cross releases |

`--base-image` overrides as today. `RHEL_BOOTC_MIN` and the RHEL branch's `clamp_version` call go.

`MigrationContext::target_major_version` (`core/src/types/system.rs`) reads the major release from the tag, so `:latest` makes EL8 to EL9 classify as `SameStream`. Nothing outside that file uses `MigrationContext` or `MigrationKind`, so both go with their tests, including the two `test_el8_*` cases that pin the tag. A target classifier, when one is needed, takes the major from `baseline.release`.

The comment under `FROM` records what the render was checked against:

```dockerfile
FROM registry.redhat.io/rhel10/rhel-bootc:latest
# Checked against RHEL 10.2 (digest sha256:c31402d782de). latest moves to each
# new RHEL 10 minor release. verify-base.sh, after the packages, stops the
# build if the base no longer has what this file relies on, and notes a
# different release.
```

With `--base-image` set to a pinned reference, the second sentence is left out.

### 7.2 `verify-base.sh`

Rendered into the build context next to the `Containerfile` by both export paths (the CLI tarball and refine's download) whenever the snapshot has a `baseline`. It runs once, inside the main `dnf install` `RUN`: after the packages and their cleanup, and before the directory commands that end that `RUN` (§ 7.4). Those commands must stay in the package's layer for the every-layer rule (§ 3), and a link a package made must stop the build before an `install -d`, `chown` or `chmod` acts through it, so the check goes between them rather than in a `RUN` of its own:

```dockerfile
COPY verify-base.sh /tmp/verify-base.sh
RUN dnf install -y \
        ... the package list and today's cleanup, unchanged ... \
 && bash /tmp/verify-base.sh && rm /tmp/verify-base.sh
```

With no install line, the same call opens the `RUN` that holds the directory commands, after the package sysusers.d command of § 7.4 when there is one, or forms a `RUN` of its own at the same place when there are neither. By then `systemd-sysusers` (§ 7.3) and every package have run, so an id a package allocated and a link a package created are both visible.

**What it checks** (proposal H). Only facts the render relied on that a different base could break without an error:

1. **Directories the build writes into or changes are not links.** Three sources, each with every ancestor up to its carried root (`/etc`, `/opt`, `/usr/local`), as today's `link_checked` walks them: the directories the later `COPY` lines write into (the set today's guards check, plus the unmanaged directory `COPY` destinations, which today's guards skip); every operand of a directory command in the install `RUN`, the Ownership `RUN` and the unmanaged section's `mkdir -p` for link-only directories, whether or not a `COPY` writes there; and each directory those commands' operands sit under. The repository and key `COPY` lines and the directory commands before them (§ 7.4) run before the install and get no check of their own: the render already leaves out any subtree the base holds as a link (§ 7.5), and no RHEL bootc base has made one of those directories a link. The configuration `COPY` writes into the same directories again, so they are on the list.
2. **Each account an id depends on has that id, and the id belongs to that account**: every declared account, with ids read from the `sysusers/` files; every id a numeric `chown` uses for a provisioned or directory-service account; and every directory-service id an active line of `migrated-var.conf` writes by number (`Subject::tmpfiles_field`, § 7.9), advisory `#d` lines excluded. An absent name or id passes, since provisioning creates its accounts later and a directory service serves its accounts at runtime. Rendered only when there are any.

The release is compared and a difference printed as a note; the build goes on. Packages, commands and unit files are not checked: those fail loudly on their own lines. The script collects every problem before exiting, so one build run lists them all.

The script for the gate B export, with the directory list shortened. Gate B declares no account, chowns nothing by number and writes no `/var` line by number, so it has no id section.

```bash
#!/bin/bash
# verify-base.sh: checks that the base image in FROM still has what this
# Containerfile relies on. inspectah wrote the Containerfile from a scan of
# gateb-a and checked it against this base:
#
#   image    registry.redhat.io/rhel10/rhel-bootc:latest
#   release  Red Hat Enterprise Linux 10.2
#   digest   sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870
#
# It runs after the packages are installed, so it sees what they added. It
# checks only facts that would go wrong without an error if the base
# changed; a package dnf cannot find or a unit systemctl cannot enable fails
# on its own line. A different release prints a note and the build goes on:
# once you change FROM, the result is yours to judge. A wrong fact stops the
# build and says what to do. Edit or delete any check: this script is a head
# start, not a guarantee.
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
# Package names, accounts and paths in the Containerfile come from a RHEL
# 10.2 base. Another release can differ in any of them.
source /etc/os-release
if [ "$ID" != "$checked_distribution" ] || [ "$VERSION_ID" != "$checked_release" ]; then
    echo "verify-base.sh: note: this base is $PRETTY_NAME; the Containerfile was checked against RHEL $checked_release. Package names, accounts and paths can differ between releases."
fi

# Directories the build writes into or changes
#
# Each of these is a real directory in the checked base. If a base or a
# package makes one of them a symbolic link, a COPY replaces the link with a
# plain directory that holds only the copied files, and a chown, chmod or
# mkdir changes whatever the link points to. Neither gives an error.
written_directories=(
    /etc/NetworkManager
    /etc/NetworkManager/system-connections
    /etc/audit
    # ... 41 more in the export, one per line
    /usr/local/bin
)
for directory in "${written_directories[@]}"; do
    if [ -L "$directory" ]; then
        report_problem "$directory is a symbolic link in this image, to $(readlink "$directory"). Move the export's files under it to the place the link points to, or remove them, then build again."
    fi
done

if [ "$problems_found" -gt 0 ]; then
    echo "verify-base.sh: $problems_found problem(s); see above." >&2
    exit 1
fi
echo "verify-base.sh: this base has what the Containerfile relies on."
```

**The id section, when the export has one.** From a fixture with a system account nothing creates (`appsvc`, uid 975, primary group `appgrp`, gid 970) and files a local user owns (`appuser`, uid and gid 1001), inserted before the summary:

```bash
# Accounts this image declares or uses by number
#
# If the image already gives one of these ids to another account, or already
# has the account at another id, systemd-sysusers keeps what is there without
# an error, and files at the expected id no longer belong to the account.
# Declared accounts' ids are read from the sysusers files the Containerfile
# copied in, so you change an id in one place: sysusers/00-<name>.conf.

# Prints one field of an account's entry, or nothing when it is absent.
# getent exits 2 for an absent key; any other failure stops the build
# rather than reading as "absent".
account_field() {
    local database="$1"
    local key="$2"
    local field="$3"
    local entry status=0
    entry="$(getent "$database" "$key")" || status=$?
    case "$status" in
        0) echo "$entry" | cut -d: -f"$field" ;;
        2) ;;
        *) echo "verify-base.sh: getent $database $key failed with status $status." >&2
           exit 1 ;;
    esac
}

check_account() {
    local database="$1"
    local account="$2"
    local expected_id="$3"
    local where_to_change="$4"
    # Declared apart from the assignment: "local x=$(...)" hides a failure.
    local id_holder account_id
    id_holder="$(account_field "$database" "$expected_id" 1)"
    account_id="$(account_field "$database" "$account" 3)"
    if [ -n "$id_holder" ] && [ "$id_holder" != "$account" ]; then
        report_problem "$database id $expected_id belongs to $id_holder in this image, but $account needs it. Pick a free id in $where_to_change, then build again."
    fi
    if [ -n "$account_id" ] && [ "$account_id" != "$expected_id" ]; then
        report_problem "$account has $database id $account_id in this image, not $expected_id. Change $where_to_change to match, or find what created $account, then build again."
    fi
}

for sysusers_file in /usr/lib/sysusers.d/00-appgrp.conf /usr/lib/sysusers.d/00-appsvc.conf; do
    while read -r line_type account id _; do
        id="${id%%:*}"                  # a u line's id is uid:group
        [ "$id" != "-" ] || continue    # "-": systemd-sysusers picks the id
        case "$line_type" in
            u) check_account passwd "$account" "$id" "sysusers/${sysusers_file##*/}" ;;
            g) check_account group "$account" "$id" "sysusers/${sysusers_file##*/}" ;;
        esac
    done < "$sysusers_file"
done

# appuser's files are copied with numeric ids, because provisioning creates
# appuser after the image is built.
check_account passwd appuser 1001 "the kickstart or blueprint, and the chown lines in the Containerfile"
check_account group appgroup 1001 "the kickstart or blueprint, and the chown lines in the Containerfile"
```

The release note and the link check were run 2026-12-05 with `podman run --network none`: on `rhel10/rhel-bootc:latest` (10.3) and `rhel9/rhel-bootc:9.8` the script prints the note and passes, and on 10.3 with `/etc/myapp` planted as a link it fails on that directory. The id section above is not yet run; § 11.2 lists its cases.

**Where its lists come from.** The release and digest from `baseline` (§ 6.1). The directory list from the staged writes of every directory `COPY` after the install, the same set `copy_guard` and `guard_copy_of` (`render/containerfile.rs`) read today, plus unmanaged destinations, plus the operands of every directory command after the install (§ 7.4) and of the link-only `mkdir -p` lines, each with its ancestors by `link_checked`'s walk. The sysusers files and numeric ids from the account plan (§ 7.3), and the directory-service ids from the active `migrated-var.conf` lines. Every value is one shell word, quoted where it needs quoting by the existing shell-word helpers.

**Fleet aggregates** render it from the aggregate's base facts (§ 6.4).

### 7.3 Accounts

Every account a carried path or a carried tmpfiles.d line names gets one plan entry:

```rust
/// What the export does about one account a carried path or a carried
/// tmpfiles.d line names.
pub enum AccountPlan {
    /// The base image holds it. Nothing is written; files are chowned by name.
    InBase,
    /// A package in the base or the install set creates it (decision 7),
    /// by `file`, its sysusers.d file in /usr/lib/sysusers.d. Nothing is
    /// written; files are chowned by name. On a base whose rpm does not
    /// apply sysusers.d at install (rpm before 4.19, as on RHEL 9, or no
    /// rpm version in the base facts), the install RUN runs
    /// `systemd-sysusers` on `file` after its packages (§ 7.4). On such a
    /// base a `file` holding a line break or control character cannot
    /// be named in the build, so the account is planned as one nothing
    /// creates instead.
    PackageCreates { package: String, file: String },
    /// The package that creates it on the source host does not reach the
    /// image (decision 14). Nothing is declared; paths it owns are copied
    /// root:root with a one-line comment.
    CreatorNotInImage { package: String },
    /// Nothing creates it: sysusers/00-<name>.conf (in a fleet a same-named
    /// user's line goes in 01-<name>.conf, below). `id` is the source
    /// host's, or `None` when a fleet left the account unpinned
    /// (`AccountTally::pinned`): the file then says `-` and verify-base.sh
    /// checks nothing for it. `base_holder` is the account the scanned base
    /// gives `id` to, if any; the file then carries a FIXME naming it, and
    /// verify-base.sh fails until the user picks another id.
    Declare { id: Option<u32>, base_holder: Option<AccountName> },
    /// A local account the Containerfile creates (`LocalUserDelivery::Image`):
    /// on a single host in the Users section after the packages, in a fleet
    /// in the accounts phase before them (decision 58). Files are chowned by
    /// name after the Users section; a directory command that runs before
    /// the account exists names it as § 7.4 says.
    ImageDelivered,
    /// A local account provisioning creates at `id`. Files are chowned by
    /// number, and verify-base.sh checks each id a chown uses.
    Provisioned { id: u32 },
    /// A directory-service account, never created. Files are chowned by
    /// number, generated tmpfiles lines name it by number, and
    /// verify-base.sh checks the id wherever either uses it.
    DirectoryService { id: u32 },
    /// Today's fallbacks (`FallbackCause`): a local account nothing creates
    /// at its id, a user whose primary group cannot be created, a directory
    /// account a fleet left unpinned, a name the host did not know. One more
    /// `Uncreatable` reason: a user `Declare` would cover whose primary group
    /// only a package the image installs creates
    /// (`PrimaryGroupFromPackage { group, package }`). Files stay root:root
    /// with today's notice row.
    Fallback { cause: FallbackCause },
}
```

Decision order: `InBase`; then, for a creator other than `Unknown`, `PackageCreates` when its package is in `baseline.packages` or the install set and `CreatorNotInImage` otherwise; then local and directory-service accounts as today (`ImageDelivered`, `Provisioned`, `DirectoryService`, `Fallback`); then `Declare`, unless the user's primary group plans as `PackageCreates`, which gives `Fallback` with `PrimaryGroupFromPackage` (below). A user's primary group is planned with it, as today. No arm but `Declare` with `Some(id)`, `Provisioned` and `DirectoryService` carries an id, so no match can write a host id the fleet left unpinned.

**Rendered**, only when at least one entry is `Declare`. One file per account name: a user and a group of the same name share it, the `g` line first. The accounts are created before the repositories, so no package can take an id first:

```dockerfile
# === System Accounts ===
# appsvc and appgrp own files this image carries, and nothing creates them.
# Each is declared in its own file under sysusers/, at the source host's
# ids; change an id there if your data uses another.
COPY sysusers/ /usr/lib/sysusers.d/
RUN systemd-sysusers /usr/lib/sysusers.d/00-appgrp.conf /usr/lib/sysusers.d/00-appsvc.conf
```

`sysusers/00-appsvc.conf`:

```
# appsvc owns files this image carries, and nothing creates it.
# The id is the source host's. Change it here if your data uses another.
u appsvc 975:appgrp "appsvc" /var/lib/appsvc
```

`sysusers/00-appgrp.conf` holds `g appgrp 970` under the same two comment lines. The user names its primary group, so the group's id stays in the group's own file. For a same-named pair, `00-appsvc.conf` holds `g appsvc 976` and then `u appsvc 975:appsvc ...`. The files stay in the image, so `systemd-sysusers` at boot recreates the account on a host whose `/etc/passwd` lacks it, and `bootc container lint` sees a declaration. The `RUN` names its files rather than running every sysusers.d file in the base. A `u` line sets no shell, so a declared account gets the `systemd-sysusers` default, `/usr/sbin/nologin` for a nonzero id, whatever shell the source host gave it (decision 18; measured on RHEL 9.8 and 10.2, 2026-12-05). A package installed after the declarations took an id below every declared one with no collision (`memcached`, same hosts and date).

**Pinned ids before automatic ones.** One `systemd-sysusers` call lets an unpinned line take the pinned id of a line named later on its command line (§ 3, measured). On a single host every declaration carries the source host's id, so its one call allocates nothing and the order of its files does not matter. A fleet can leave a declaration unpinned, so a fleet's declarations run in `CreationStep::ORDER` (groups with a fixed gid, the other groups, users with a fixed uid, the unpinned users), one `systemd-sysusers` call per step that has declarations, naming that step's files. No call then holds both a pinned and an unpinned line. A same-named user and group fall in two steps, so in a fleet they are two files: the `g` line in `00-<name>.conf` and the `u` line in `01-<name>.conf`, which also sorts before every package file.

**Fleet image delivery keeps its accounts phase** (`accounts_phase_lines`, aggregate decision 58). In a fleet whose local users the image creates, the same section, before the repositories, interleaves the local users' group and `useradd` lines with those calls step by step, as today's phase interleaves its system accounts: each step's `systemd-sysusers` call, then that step's local lines. A local user's primary or supplementary group can have a fixed gid below 1000 (`enrich_supplementary_groups` records every gid range), where `systemd-sysusers` allocates, so every fixed group, local or declared, exists before any automatic group allocation. The Users section after the packages then holds only passwords, homes and keys, as today (`ContainerfileUserPlan::body`). Each account is created once: on a single host local users in the Users section, in a fleet in this phase.

**A declared user whose primary group only a package creates** (decision 19, § 7.11). The `systemd-sysusers` line runs before the packages, so that group does not exist yet. Running the declarations after the packages instead would let a package's dynamic allocation take a declared id first, which the before-packages order exists to prevent, and which aggregate decision 58 forbids for a fleet's pinned ids. So nothing is declared: the user plans as `Fallback` with `PrimaryGroupFromPackage`, its files are copied `root:root`, and each gets one comment line in the Ownership section, as for `CreatorNotInImage`:

```dockerfile
# /opt/app/data: owned by appsvc on the source host. Its primary group appgrp
# comes from appgrp-server, so appsvc is not declared here; declare it in a
# sysusers.d file after that package if the image needs it.
```

**`CreatorNotInImage`** renders one comment line per carried path, in the Ownership section (§ 7.4):

```dockerfile
# /etc/appsvc/app.conf: owned by appsvc on the source host; appsvc comes from
# appsvc-server, which this image does not install.
```

**Stating an id for a package's account** (decision 7, proposal J). Nothing is rendered. The docs (§ 12) show how: add `sysusers/00-<name>.conf` with the id and add its name to the `systemd-sysusers` line. The earlier file wins, so the account is created at that id before dnf runs and the package finds it present; `systemd-sysusers` then logs a cosmetic conflict line at boot for the package's own line. Accounts the base already holds cannot be renumbered this way.

**On gate B** every account a carried path names is in the base (`sssd`), and the only other named accounts (`appuser`, `appgroup`) appear in a carried tmpfiles line, by name, which needs no check. Nothing renders.

### 7.4 Ownership

Decision 13 and proposal B. Every carried directory gets a plan from its final metadata and the instruction that writes it first:

```rust
/// What the Containerfile writes for one carried directory. Every layer
/// that holds the directory must carry `final_metadata` (§ 3): the first
/// through `first_layer`, an installed package's through its correction, a
/// directory COPY through the staged mode, and the last through a chown
/// after the COPY when the final owner is not root.
pub struct DirectoryPlan {
    pub final_metadata: Metadata,
    pub first_layer: FirstLayer,
}

/// "Needs making" below: `final_metadata` is not root:root 0755, or an
/// ancestor's `final_metadata` has the setgid bit.
pub enum FirstLayer {
    /// A package the build installs creates it with `final_metadata`, or
    /// nothing in the image creates it and it does not need making: every
    /// other first writer gives it root:root 0755.
    AlreadyRight,
    /// A COPY before the packages creates it (the tree it copies, a
    /// directory that tree holds, or a missing parent of its destination)
    /// and it needs making: `install -d` at `final_metadata` in a RUN
    /// before that COPY, parents first. `package_differs` names a package
    /// the build installs that ships it with other metadata (rpm -V flags
    /// U, G or M); its layer holds the directory too, so the install RUN
    /// also gets the chown and chmod `FixAfterInstall` writes. `None` when
    /// no installed package ships it or one ships it at `final_metadata`.
    MakeBeforeEarlyCopy { package_differs: Option<String> },
    /// A package the build installs creates it with other metadata (rpm -V
    /// flags U, G or M): chown to both subjects, then a five-digit chmod,
    /// in the same RUN as `dnf install`.
    FixAfterInstall { package: String },
    /// Nothing in the base or the install set creates it, and it needs
    /// making: `install -d` at `final_metadata` in the same RUN as
    /// `dnf install`, after any parent that needs the same.
    MakeAfterInstall,
    /// The base holds it, and no line can change its first layer on an
    /// ostree host. `host_differs` is the source host's metadata when it
    /// differs from the base's; `final_metadata` is then the base's as the
    /// container shows it, and the host's value goes in a comment line and
    /// an audit row.
    InBase { host_differs: Option<Metadata> },
}

/// What the Containerfile writes for one carried file, after the COPY.
pub struct FileLine {
    /// `chown -h` when the owner or group is not root. A `CreatorNotInImage`
    /// owner stays root, with one comment line.
    pub chown: Option<(Subject, Subject)>,
    /// `chmod` to the image mode when `chmod_restores` holds, as today: a
    /// special bit (never staged, and chown clears it) or no owner read bit
    /// (staged with u+r so a rootless build can read it). After the chown.
    pub chmod: Option<Mode>,
}
```

- **Directories keep their final mode from staging to the build context**, as files already do, in both export paths. Staging sets a directory's mode after its children are written. The tarball writer gives each directory member its staged mode, setgid included (`create_tarball`, `render/tarball.rs`, writes `0755` for every directory today). `inspectah build` extraction applies each directory member's header mode after every member is extracted, deepest first, so a restrictive directory still receives its children, and keeps its confinement checks (`build/extract.rs` creates directories at the default mode today). Refine's re-extraction of unmanaged payloads does the same for the directories it makes. This reverses the carried-file-ownership spec's "Directories stay `0755` in the tarball" (§ 5.2 there).
- **The export fails on a path it cannot read.** The tarball walk stops with an error naming the path instead of skipping it (`create_tarball` discards walk errors today), so a directory the exporter cannot search loses no content silently (§ 7.11).
- **The first writer**, in build order, as today's `directory_block` ranks it: the base, when `baseline.paths` has the directory; a `COPY` before the packages that creates it (`EarlyCopies`, `early_copy_makes`); a package in the install set that ships it other than as `%ghost` (`rpm.file_ownership`, `rpm.ghost_paths`); otherwise an instruction inspectah writes. A package's directory differs when `rpm.rpm_va` has a `U`, `G` or `M` flag for it; a base directory no package ships differs when the container view's metadata is not the host's. With no `rpm_va` (a non-package source), a package's directory is treated as matching and the audit report says ownership was not compared.
- **Made explicitly, parents first.** A single-file `COPY`, an `mkdir -p` for link-only directories, a language-package step and `install -d` itself all create missing parents at `0755`, and under a setgid ancestor with that ancestor's group and the setgid bit (§ 3). So a directory that nothing in the image creates is made before any of them, in the install `RUN`, when it should be anything other than `root:root 0755` or when any ancestor's `final_metadata` has the setgid bit. A parent that is itself `MakeAfterInstall` gets its own line first, so every directory between a setgid ancestor and a made directory is made explicitly and none is left to inherit; with no setgid ancestor, a parent at `root:root 0755` needs no line. inspectah does not model what a directory would inherit: it writes the directory's own metadata. A `%ghost` directory is `MakeAfterInstall` when it needs making; `install -d` in the same `RUN` is right whether or not a scriptlet made it, since it sets the mode and owner of a directory that exists (*recalled* from coreutils `mkdir-p.c`, not run).
- **Before an early `COPY`.** The repository and key `COPY` lines run before the install. Each `MakeBeforeEarlyCopy` directory, parents first, is made with `install -d` in one `RUN` just before the first of them, after the System Accounts section. That holds for a directory an installed package also ships: the early `COPY`'s layer comes first, so the package cannot set it on an ostree host. When that package ships it at other metadata (`package_differs`), its layer also gets the correction at the end of the install `RUN`, for podman and the composefs backend. On RHEL bases the repository and GPG key directories are base-held and nothing renders; the case is a key directory outside them, such as `/opt/vendor/keys`.
- **Exact owner, group and mode.** Every directory command writes both subjects, root included, and a five-digit mode, as today's `block_entry_command` and `DIRECTORY_MODE_PREFIX` do: `install -d -o root -g root -m 00750` to make a directory, `chown root:root` then `chmod 00700` to correct one a package made, `chmod 02775` where the final mode keeps setgid. A five-digit mode clears a setgid bit the directory has or inherits when the final mode lacks it, and `-g` or `chown` replaces an inherited group (§ 3, measured). The `chmod` comes after the `chown` of the same directory.
- **What is guaranteed.** For a directory inspectah makes or an installed package creates, every layer carries `final_metadata`, so podman, the ostree backend and the composefs backend agree, outside the cases § 7.11 lists. A base-held directory gets no such promise: `baseline.paths` is the container view, the base's last layer, and a deployed ostree host keeps the base's first layer, which can differ (`/etc/ssh/sshd_config.d` is `0755` in the RHEL base's container view and `0700` deployed, recorded in `process-docs/skills/carried-file-ownership.md`).
- **Subjects** keep the existing resolver's rules: by name for `InBase`, `PackageCreates`, `Declare` and `ImageDelivered`, by number for `Provisioned` and `DirectoryService`, `root:root` for `CreatorNotInImage` and `Fallback`, clamps as today. A directory command runs before some accounts exist, so its subjects follow today's `block_account`: on a single host an `ImageDelivered` account, which the Users section creates after the packages, is written by the id that section guarantees (`useradd -u`, a fixed group line), or `root` with today's `LateAccount` row when it gives none; in a fleet the accounts phase has already created it, so it is written by name. A `PackageCreates` account named by a `MakeBeforeEarlyCopy` command is written `root` there, with a row (§ 7.11), when it does not exist yet: the build installs its package, or the base's rpm does not apply sysusers.d, so the package sysusers.d command after the packages creates it. On an rpm 4.19 base a package in the base created it when the base was built, and the command writes it by name. The `chown` after the last `COPY` names every account by name as above.

**Rendered.** On a base whose rpm does not apply sysusers.d at install (rpm before 4.19, or no rpm version in `baseline.packages`), a package's sysusers.d accounts do not exist until boot, so the main `dnf install` `RUN` runs `systemd-sysusers` on the sysusers.d file of every `PackageCreates` account, one line naming each file once, sorted, after the last package transaction and before the cleanup (`&& systemd-sysusers /usr/lib/sysusers.d/appsvc.conf`). Each path is one shell word, single-quoted when a bare word cannot hold it (`'/usr/lib/sysusers.d/x;y.conf'`). On an account that exists the call changes nothing; on an rpm 4.19 base, such as RHEL 10, the line is not rendered. With no install line the same command opens the `RUN` that stands in its place, before the `verify-base.sh` call and the directory commands, since a package in the base can declare an account the base lacks. `FixAfterInstall` and `MakeAfterInstall` lines end the main `dnf install` `RUN`, after its cleanup and the `verify-base.sh` call (`&& chown root:root /etc/nginx/conf.d && chmod 00700 /etc/nginx/conf.d`, `&& install -d -o root -g root -m 00700 /opt/app && install -d -o appsvc -g appgrp -m 00750 /opt/app/data`); a `MakeBeforeEarlyCopy` directory's `package_differs` correction goes with them. With no install line they form one `RUN`, opened by the package sysusers.d command when there is one and then the `verify-base.sh` call, before the first instruction that writes into them. `MakeBeforeEarlyCopy` lines form one `RUN` before the first early `COPY` (`RUN install -d -o root -g root -m 00700 /opt/vendor`). The ownership lines go in one `RUN` after the last `COPY` of carried content and after the Users section, so every account they name exists: a plain `chown` for each directory whose final owner is not `root:root`, then each file's `chown -h` and `chmod`:

```dockerfile
# === Ownership ===
# COPY writes every directory and file as root and drops special bits.
# These get the source host's owner and mode back.
RUN chown root:sssd /etc/sssd \
 && chown appsvc:appsvc /etc/appsvc \
 && chown -h appsvc:appsvc /etc/appsvc/secret.conf \
 && chown -h appsvc:appgrp /opt/app/bin/helper \
 && chmod 4750 /opt/app/bin/helper \
 && chmod 4755 /usr/local/bin/root-helper
```

An `InBase` directory with `host_differs` gets one comment line in that section, such as `# /etc/sudoers.d is 0700 on the source host and 0750 in the base. A deployed host keeps the base's first layer, which no later layer can change.`

**On gate B** the eight directories of today's blocks are all created by a package the base holds or the image installs, and `rpm -V` flags none of them. Seven are `root:root` and need nothing. `/etc/sssd` is `root:sssd 0750`, the package's own owner, so one `chown root:sssd /etc/sssd` after the configuration `COPY` restores it for podman and the composefs backend. No carried file needs a `chown` or a `chmod`, and no carried directory needs `install -d`. The audit report keeps its "Carried File Ownership" rows, now stating each one's first writer.

### 7.5 Directory links

The render reads `baseline.paths` (§ 6.1). For each directory a `COPY` writes into:

- a real directory in the base, or absent from it: nothing is written; the path goes on `verify-base.sh`'s list;
- a `DirectoryLink` in the base: the subtree is left out of the staged tree, and a FIXME names the link, its target, and where the files are in the build context (proposal C).

`copy_guard`, `guard_copy_of`, `COPY_REPLACES_LINK`, `link_refusal` and `LINK_IN_IMAGE` go, and with them the 7 link-check loops on gate B. `link_checked`'s ancestor walk stays and feeds `verify-base.sh`'s list (§ 7.2, § 8).

### 7.6 Unit state

Decision 9. The presence tier "possible" (`classify_service_presence` step 3, and step 5's `BaselineUnavailable` branch) becomes plain, like "certain". Declines (`NotCarried`, `PackageExcluded`, `NotInTargetImage`) are unchanged. The section's commands go into one `RUN`, in today's order:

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

The Scheduled Tasks section's `systemctl enable` of converted timers stays beside the timers it enables.

**Weak dependencies.** If `baseline.installs_weak_deps` is false (no RHEL base today), the Packages section gets one comment line: packages the source host had as weak dependencies may not reach the image, and a `systemctl` line for one of their units then fails.

### 7.7 SELinux mechanics

- **`policycoreutils-python-utils`** goes on the main `dnf install` line, with a one-line comment, only when the base lacks it (`baseline.packages`). Its own `RUN dnf install` goes. On RHEL 10 the base has it; on RHEL 9 it joins the main list.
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

Each part is rendered only when it has something to say. The explanation paragraphs about labels and `/var` restorecon move to the script's header and the audit report. The custom-module FIXME is unchanged.

**`selinux/apply-file-contexts.sh`, rewritten (decision 4, proposal L).** Same steps, order and outcomes as today: the `/srv` equivalence is added when absent, left alone when identical, and stops the build when different; a rule whose path the image maps as an equivalence is skipped with a warning; otherwise the rule's own local key is removed if present, then added, or modified when the base policy defines it. What changes is the text: named functions, long options, one variable per meaning, and messages prefixed with the script's name rather than `FIXME:`. The `/var`-linked top-level directories come from `baseline.paths`. The header says why it is a script (a plain `semanage fcontext -a` fails on a rule that exists, and `-d` on a path the base maps as an equivalence deletes the equivalence), that nothing runs `restorecon`, and that data restored into `/var` needs `restorecon -R`. For gate B it is about 75 lines; the core is:

```bash
# Prints the target this image maps a path to as an equivalence, or nothing.
# Stops the build if semanage cannot list the local rules, rather than
# reading a failed lookup as "no equivalence".
equivalence_target_of() {
    local path_expression="$1"
    local local_rules subject operator target
    local_rules="$(semanage fcontext --list --locallist)" \
        || fail "could not list this image's local file contexts with semanage."
    while read -r subject operator target; do
        if [ "$operator" = "=" ] && [ "$subject" = "$path_expression" ]; then
            echo "$target"
        fi
    done <<<"$local_rules"
}

# Adds a label rule. It replaces a local rule for the same path if the base
# has one, and changes the label instead when the base policy already
# defines a rule for that path.
add_label_rule() {
    local selinux_type="$1"
    local path_expression="$2"
    # Declared apart from the assignment: "local x=$(...)" hides a failure.
    local equivalence_target
    equivalence_target="$(equivalence_target_of "$path_expression")"
    if [ -n "$equivalence_target" ]; then
        warn "skipped the rule for $path_expression: this image maps that path as an equivalence of $equivalence_target, and replacing it would delete the equivalence. To apply the rule, remove the equivalence (semanage fcontext --delete --equal $equivalence_target '$path_expression') and build again."
        return
    fi
    semanage fcontext --delete "$path_expression" 2>/dev/null || true
    semanage fcontext --add --type "$selinux_type" "$path_expression" \
        || semanage fcontext --modify --type "$selinux_type" "$path_expression"
}

# [the /srv equivalence step: equivalence_target_of /var/srv, then add it
#  when absent, stop when it differs]

# Rules from the source host, in the order it held them.
add_label_rule httpd_sys_content_t '/srv/www(/.*)?'
```

Measured 2026-12-05 in `rhel10/rhel-bootc:latest` (10.3), before the checked lookup was added: the merged `setsebool -P` sets both booleans, the script adds `/var/srv = /srv` and the rule, a second run changes nothing, and `semanage port -a` on 10.3 reports the port already defined and modifies it, so that line stays plain. Rules with other file types or a full context use the same `add_label_rule` with the arguments `rule1_args` builds today (`render/selinux.rs`).

### 7.8 `RUN` grouping

One `RUN` per concern, as a person writing by hand would group them. Counted against the gate B export's 32 `RUN` lines:

| Gate B export | After |
|---|---|
| 4 `setsebool -P`, 2 `semanage fcontext`, 1 `semanage port`, 1 `dnf install policycoreutils-python-utils` (8 `RUN`) | 1 (§ 7.7) |
| 4 unit-state `RUN` | 1 (§ 7.6) |
| 2 tuned `echo` | 1 |
| 5 standalone link-check loops, and the accounts, directory, sysusers, provisioning-guard and ownership blocks (10 `RUN`) | 1, the `chown` of `/etc/sssd` (§ 7.4) |
| none | 0: `verify-base.sh` runs inside the package install `RUN` (§ 7.2) |
| 8 others: the package install, the timer `enable`, `authselect`, 4 language-package steps, `bootc container lint` | 8, unchanged |

Language-package installs stay one `RUN` per environment: each is its own failure. Layer count on gate B goes from 46 (32 `RUN`, 14 `COPY`) to 28 (12 `RUN`, 16 `COPY`, the two new `COPY` lines being `verify-base.sh` and the SELinux script). Bytes saved: three of four policy-store copies (about 63 MB uncompressed), the `semanage` layers' copies (*inferred* to be the same size each), and one rpmdb copy on RHEL 9 bases. Merging does not change what a base update costs: a new base forces the derived layers to rebuild, and rechunking is what improves reuse of unchanged content (§ 12).

### 7.9 `/var` provisioning

`migrated-var.conf` keeps the existing creator filter (`effective_var_backing`, `render/var_dirs.rs`) and also drops everything under `/var/cache` and `/var/lib/dnf`, and every path the install `RUN` removes (`/var/log/dnf*`, `/var/log/hawkey.log`, `/var/log/rhsm`) (proposal G). Neither the base's `/var` nor its tmpfiles configuration is read: a carried `/etc/tmpfiles.d` file overrides a base file of the same name whole, so a path the base declares is no proof the image creates it. A stock directory the base also creates keeps its `d` line, which is harmless. Today's commented `#d` lines for unresolved creators are unchanged. On gate B, 36 of the file's 50 `d` lines are under `/var/cache` and go.

### 7.10 Before and after on gate B

The before excerpts are from the gate B RHEL 10.2 single-host export. Since it was rendered, `main` has dropped the empty Static Routes section, renamed `inspectah-var.conf` to `migrated-var.conf`, and moved the SELinux file-context logic into `selinux/apply-file-contexts.sh`, about 15 fewer lines.

**Top of file.** Before (lines 1 to 22): `FROM` at the `10.2` tag; a 5-line `RUN` that creates `sssd` at gid 995 unless it exists, stops the build if the gid is taken, and appends it to `inspectah-accounts.conf`; then a link-check `RUN for` loop, like the drop-in one below, before each of the repository and key `COPY` lines. After: the § 7.1 lines, then each `COPY` under its header with no loop before it.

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
    ... the same for /etc/audit/rules.d, /etc/firewalld, /etc/firewalld/zones

# === System Account Declarations ===
# Keep a sysusers.d line only for accounts no package declares: a
# package's own line already covers its account.
    ... 4 more comment lines, then 82 lines of shell: a mirror of
    ... inspectah-accounts.conf, two awk programs (a sysusers.d tokenizer and
    ... a prune program), and a third that copies
    ... /usr/lib/sysusers.d/sssd.conf to /etc/sysusers.d/sssd.conf with
    ... sssd's gid pinned

# === Service Drop-ins ===
# 3 unit drop-in(s): override snippets for systemd units
RUN for p in /etc/systemd /etc/systemd/system /etc/systemd/system/httpd.service.d; do \
      [ ! -L "$p" ] || { echo "inspectah: $p is a symlink in the image but a directory on the source host, so the next COPY would replace the link. Move the export's files under it to the path the link points to, or exclude them, then rebuild." >&2; exit 1; }; \
    done
COPY drop-ins/etc/systemd/system/ /etc/systemd/system/
```

After: the Service Drop-ins header, its count comment and the `COPY`. The other two blocks are gone; `COPY verify-base.sh` sits before the install `RUN`, which ends with the § 7.2 call.

**Configuration files.** Before (lines 221 to 227): a comment, then one `RUN for p in ...` over 40 directories, then `COPY config/etc/ /etc/`. After: the header, the count comment and the `COPY`.

**Unit state.** Before (lines 242 to 254): four `RUN` lines, one each for `set-default`, `enable`, `mask`, and a `disable` of `cockpit.socket` behind `if [ -e /usr/lib/systemd/system/cockpit.socket ]` with a two-line comment. After: the single `RUN` in § 7.6.

**Quadlets.** The 3-line link loop before `COPY quadlet/ /etc/containers/systemd/` goes.

**Ownership.** Before (lines 316 to 338):

```dockerfile
# === Ownership ===
    ... a 1-line count comment and 3 lines of explanation
RUN if getent passwd 1001 >/dev/null && [ "$(getent passwd 1001 | cut -d: -f1)" != appuser ]; then \
      echo "inspectah: uid 1001 (appuser, created at install) is taken in the image" >&2; exit 1; fi \
    ... the same test for user appuser at another uid, gid 1001, and group appgroup
    ... 3 lines of explanation
RUN for p in /etc/audit /etc/audit/rules.d /etc/firewalld /etc/firewalld/zones /etc/ssh /etc/ssh/sshd_config.d /etc/sssd /etc/sudoers.d; do \
      [ ! -L "$p" ] || { echo "inspectah: $p is a symlink in the image" >&2; exit 1; }; \
    done \
 && chown -h root:root /etc/audit /etc/audit/rules.d /etc/firewalld /etc/firewalld/zones /etc/ssh/sshd_config.d /etc/sudoers.d \
 && chown -h root:sssd /etc/sssd \
 && chmod 00750 /etc/audit /etc/audit/rules.d /etc/firewalld /etc/firewalld/zones /etc/sssd /etc/sudoers.d \
 && chmod 00700 /etc/ssh/sshd_config.d
```

After:

```dockerfile
# === Ownership ===
# COPY writes every directory and file as root and drops special bits.
# These get the source host's owner and mode back.
RUN chown root:sssd /etc/sssd
```

The ACL gap stays in the audit report.

**Kernel and boot.** Two `RUN echo` lines become one `RUN` joined by `&&`.

**SELinux.** Before (lines 351 to 393): four `RUN setsebool -P` lines, a 6-line count paragraph, the 8-line `dnf install policycoreutils-python-utils`, a 5-line replay paragraph, a 4-line equivalence paragraph, two guarded `semanage fcontext` `RUN` lines, and `RUN semanage port`. After: the block in § 7.7.

**Counts on gate B.**

The before column is the gate B export, counted instruction by instruction (§ 7.8); `main` today is estimated from the changes named above, not re-rendered.

| | Before (gate B export) | `main` today (estimate) | After |
|---|---|---|---|
| Containerfile lines | 415 | about 400 | about 237 |
| Layers added to the base | 46 (32 `RUN`, 14 `COPY`) | about 46 | 28 (12 `RUN`, 16 `COPY`) |
| Script files in the build context | 0 | 1 (`apply-file-contexts.sh`, about 45 lines) | 2 (`verify-base.sh` about 100 lines, `apply-file-contexts.sh` about 75) |
| `awk` programs | 2 | 2 (plus 1 in the script) | none |

### 7.11 Stated limitations

Cases cut to the simplest safe option (decision 19). None renders anything extra in the common case. The build how-to (§ 12) lists them.

- **A user whose primary group only a package creates** is not declared; its files are copied `root:root` with a comment (§ 7.3). The admin declares it after the package if the image needs it.
- **A directory its owner cannot read or search** (for example `0300`) is staged at that mode with no temporary widening. An exporter that cannot traverse it stops with an error naming it (§ 7.4); exporting as root reads it. Whether a rootless `podman build` reads it is not measured.
- **An account a package creates, named by a directory command before an early `COPY`**, does not exist yet when the build installs that package or applies its sysusers.d file: that command writes `root`, so a deployed ostree host keeps `root` for that directory; the `chown` after the last `COPY` restores the owner for podman and the composefs backend.

## 8. Code that goes

Rough counts from reading the files at `82a549ef`; test code changes at least as much.

| Where | What goes | About |
|---|---|---|
| `render/containerfile.rs` | The accounts block's `useradd` lines (`account_command`, and `accounts_section_lines` shrinks to the `systemd-sysusers` lines; `accounts_phase_lines` stays for a fleet's local lines, § 7.3), the sysusers block (`ACCOUNTS_MIRROR` and its constants, `SYSUSERS_FIELDS_AWK`, `SYSUSERS_PARSE_AWK`, `mirror_prune_command`, `OVERRIDE_AWK`, `sysusers_override_command`, `sysusers_section_lines`), the numeric guards (`guard_commands`, `guard_comment`, `GUARD_COMMENT_*`), the directory block (`block_entry_command`, `directory_section_lines`, `DIRECTORY_COMMENT`, `ANCESTOR_DIRECTORY_MODE`), the link checks (`COPY_REPLACES_LINK`, `copy_guard`, `guard_copy_of`, `LINK_IN_IMAGE`, `link_refusal`). `link_checked`'s ancestor walk stays and feeds `verify-base.sh`'s list; `DIRECTORY_MODE_PREFIX` stays. `ownership_section_lines` shrinks to the `chown` chain | 620 out, 100 in |
| `render/ownership.rs` | `SystemAccount` and the plan's `create` list, `declared`, `SysusersOverride`, `NumericGuard` and `guard`, `DirectoryHolder`, most of `FirstLayerCause`, `BlockDirectory`, `BlockEntry`, `DirectoryBlock`, `directory_block`, most of `Holders`. `EarlyCopies` and `early_copy_makes` stay for the first-writer order, and `block_account` with `BlockAccount` and the `LateAccount` row for directory commands that run before an account exists (§ 7.4). Replaced by `AccountPlan`, `DirectoryPlan` and `FileLine` | 850 out of 2,344 non-test, 270 in |
| `render/ownership_notice.rs` | The `created_accounts`, `required_accounts` and `sysusers` notice groups, merged into one group reading `AccountPlan`; the `RefusedSysusersFile` row | 200 out, 80 in |
| `core/src/types/ownership.rs`, `collect/src/accounts.rs`, `core/src/accounts.rs`, `core/src/aggregate/ownership.rs` | The schema removals of § 6.5: `SysusersDeclaration`, `SysusersFile`, `SysusersFileName`, `SysusersFileNameError`, `SysusersId`, `HostUser::shell`; the collector's id parse (`user_line_id`, `plain_id`) and its `Refused` branch; the id half of `declaration_key` | 150 out, 10 in |
| `render/unit_plan.rs` | The guarded tier: `PresenceDecision`'s guarded outcome, `GUARDED_COMMANDS_COMMENT`, `guarded_command`, the `certain` set in `Presence`, the `guard` accessors; `trigger_presence` keeps only its decline cases | 250 |
| `render/selinux.rs` | Unconditional `INSTALL_PRECONDITION`, `count_paragraph`, `replay_paragraph`, `symlink_paragraph`, `VAR_SYMLINKED_TOPLEVELS`, `BASE_VAR_SYMLINKS`. The script generator is rewritten | 150 out, similar in |
| `core/src/baseline.rs` | `RHEL_BOOTC_MIN` and the RHEL clamp in `resolve_from_os_release` | 20 |
| `core/src/types/system.rs` | `MigrationContext`, `MigrationKind`, `target_major_version` and their tests (§ 7.1) | 150 |
| `core/src/aggregate/mod.rs` | `select_baseline` and `find_baseline_host_idx`, replaced by one selection (§ 6.4) | 40 out, 30 in |
| `render/tarball.rs`, `build/extract.rs`, refine's re-extraction (`refine/src/session.rs`) | Nothing goes. Directory members carry their staged mode, extraction applies directory modes after every member, deepest first, and the tarball walk fails on an unreadable path instead of skipping it (§ 7.4) | 60 in |
| Tests | `ownership_contract_test.rs` (2,079 lines) and `ownership_support` (1,166) largely rewritten; `landing2_render_unchanged.rs` (359) has served its landing and goes; `unit_plan_test.rs` guarded cases and `selinux_block_shell_test.rs` text expectations change | several thousand lines |

**Comes:** `BaseAccounts`, `BasePath`, `baseline.release` as an `OsRelease`, `rpm.ghost_paths` and the extraction steps (about 200 lines with tests); `AccountCreator`; `AccountPlan`, `DirectoryPlan`, `FileLine` and their render; `verify-base.sh` and the sysusers file generators, staged in both export paths.

## 9. Earlier decisions this supersedes

From `process-docs/specs/implemented/2026-11-25-carried-file-ownership.md`:

| Decision | What it protected | What happens to that risk now |
|---|---|---|
| § 2.2 rule 10 (pin every system account the image creates for carried content at the host's id, mirror it, override unpinned package declarations, stop on a taken id) | A rebuild giving a build-created account a different id, which bootc never remaps | Kept for accounts nothing creates (`00-<name>.conf`). For package-created accounts, accepted under decision 7: the id is dnf's. On the in-place path the host's own `/etc/passwd` holds the account at the host's id |
| 13.6 (stop the build when an account's id is taken in the image by another name) | `useradd` or `systemd-sysusers` quietly giving the account another id | Decided at render from the base's accounts (a FIXME in the sysusers file) and re-checked by `verify-base.sh` after the install, name to id and id to name |
| 13.8 (accounts block with `useradd` at the host's id before packages; `sysusers.d` mirror after packages; prune names a package or the base declares) | Rebuild renumbering, a lint warning, and duplicate declarations | One static file per account name, written only for accounts the base lacks and nothing creates, so it collides with neither; still before the packages, and a fleet's local users still in the same phase (aggregate decision 58). 13.8 rejected "a mirror staged as a fixed file" for exactly those two collisions; gathering the base's accounts and each account's creator removes both |
| 13.10 (override `/etc/sysusers.d/<package file>` pinning an unpinned package declaration) | A deployed host whose `/etc/passwd` lacks the account allocating a different id at boot | Accepted under decision 7. The override was *inferred* redundant on every real run (the base holds the account in `/usr/lib/group`), and on the in-place path the host's `/etc/passwd` holds it |
| 13.5, the build guard half (numeric `chown` with a uid and gid guard for local users) | An id provisioning will use already held by another account in the image | Re-checked by `verify-base.sh` after the install, in both directions, as today's guard does. The numeric `chown` itself stays |
| § 5.2 "Directories stay `0755` in the tarball" | Nothing on its own; the ownership block set directory modes | Directories are staged at their final mode and keep it through the tarball and `inspectah build` extraction; one nothing creates is made at it in the install `RUN`, and one an early `COPY` creates before that `COPY` (§ 7.4) |
| § 5.3 sequence (accounts block, directory block, sysusers block, ownership block with guards and link refusal) | As above | Replaced by § 7.3 and § 7.4 |

Also superseded:

- **The directory block** (Mark Russell, 2026-11-27), added after measuring that a deployed host keeps a directory's first-layer metadata. That fact stands for the ostree backend; the block is replaced by decision 13 and proposal B, which make only the directories nothing else creates and those an early `COPY` would create at the wrong metadata.
- **The link checks before every directory `COPY`** (inspectah `5e99d3e2` and `b8594035`, 2026-11-27), added after the `/etc/ssl/certs` loss. The scan already records files only at their real path, which removed that measured case; the rest is decided at render (§ 7.5) and re-checked by `verify-base.sh`.
- **`process-docs/specs/implemented/2026-11-13-unified-systemd-units.md` § 10.2 rule 5's guarded commands**, and the presence rule "a dependency is never certain" (Mark Russell, 2026-11-21), revised by decision 9.
- **The pinned-minor base tag with a floor** (Mark Russell, 2026-08-14), reversed by decision 5.
- **The unconditional `semanage` install** (`INSTALL_PRECONDITION`, measured on RHEL 9.8 only).

Unchanged: carried-file-ownership decisions 13.1 (setuid and setgid), 13.2 (world-writable clamp), 13.3 (fleet ownership), 13.4 (local users to provisioning), 13.7 (ACLs and capabilities noticed) and 13.9 (`/var` parents).

Skills to rewrite with the code: `carried-file-ownership.md`, `bootc-base-groups-and-users.md`, `service-omission-model.md` (presence tiers), `export-paths-stage-different-trees.md` (two new staged files), `codebase-layout.md`.

## 10. Backlog items

Read in inspectah-team `workflow/backlog/inspectah/open/`. This spec does not edit them.

| Item | Still accurate at `82a549ef` | What this spec does |
|---|---|---|
| `inspectah-selinux-section-reads-nothing-like-a-hand-written-containerfile` | Partly: the file-context guards moved into `apply-file-contexts.sh` on 2026-12-04 | **Closes.** One `RUN`, the install line only when needed, explanation in the script header and the audit report, the script readable |
| `inspectah-selinux-precondition-installs-a-package-the-rhel-10-base-already-has` | Yes | **Closes** (§ 7.7) |
| `inspectah-storage-ownership-rows-report-var-directories-the-image-already-reproduces` | Yes | **Changes.** Supplies the rule it asks for (compare with the creator, § 7.4) for the export. The refine Storage rows wait on the storage-scope item; left open |
| `inspectah-var-provisioning-is-dominated-by-stock-directories` | Yes | **Changes.** Applies the build-deleted-path and `/var/cache/**` filters beside the existing creator filter (§ 7.9), which removes most of its measured lines. Stock directories the base also creates, such as `/var/lib/tpm2-tss/system`, keep their lines; left open |
| `inspectah-containerfile-operator-instruction-vocabulary` | Yes | **Changes** item 1 only: build-time failures in the scripts no longer print `FIXME:`. Items 2 to 7 left open |
| `inspectah-systemd-unit-advisory-sentences-read-as-containerfile-comments-with-no-stated-action` | Yes | **Leaves.** Removes one comment it does not cover (the guarded-commands comment) |
| `inspectah-etc-systemd-user-has-no-symlink-rule` | Yes, still unmeasured | **Leaves.** A config-walk exclusion question. The base walk (§ 6.2) will show whether `/etc/systemd/user` holds anything in the base, half its measurement |

## 11. Tests

### 11.1 Output contract

Tests assert on rendered output, never on plan internals. Table-driven where cases share a template. Every "renders nothing" row also asserts the absence of the lines the neighbouring rows render, and every fixture's Containerfile is checked against a positive inventory of the commands it must contain, so a renderer that drops lines cannot pass.

- **Gate B golden.** The gate B snapshot, upgraded to schema 37 with base facts from a recorded 10.2 extraction, renders a Containerfile whose changed sections are § 7.10's after excerpts, the § 7.2 `verify-base.sh` and the § 7.7 script, compared whole (`insta`).
- **No-guard invariant.** For every fixture, image-delivered local users included, the Containerfile contains no `[ -L`, no `[ -e`, no `awk`, no `RUN for `, and no `getent` outside the retained local-group lines (`group_lines`, `render/users.rs`), which keep today's lookups. A property test over generated snapshots checks the same.
- **Schema.** `SCHEMA_VERSION` 37 is accepted and 36 refused, before any field is decoded, through all three loaders: `InspectionSnapshot::load`, refine's `tarball::from_tarball`, and `inspectah aggregate`'s `load_snapshot_from_tarball`. A version 37 snapshot whose `baseline` lacks a base fact is refused. A version 37 snapshot round-trips with `declared_by` as a file name and no `shell` on a user. An extraction whose `podman exec` fails at any step leaves no `baseline` and removes the container.
- **Accounts table.** One row per `AccountPlan` kind: what the Containerfile, `sysusers/`, `verify-base.sh` and the audit report contain. `InBase`, `PackageCreates` and `ImageDelivered` render no declaration and chown by name. `CreatorNotInImage` renders a comment per path, no `chown` and no declaration. A package that only owns files under the account's name gives `Declare`, not `PackageCreates`. `Declare` renders `COPY sysusers/` and the `systemd-sysusers` line before the repositories, one `00-<name>.conf`, and that file in the script's sysusers loop; with `base_holder` the file carries a FIXME naming the holder. A user whose primary group has another name renders `u appsvc 975:appgrp` and `00-appgrp.conf`; a same-named pair whose gid differs from its uid renders one file on a single host, `g` line first. `Declare` with no id (a fleet left it unpinned) writes `-` and no check. `Provisioned` and `DirectoryService` with a numeric `chown` add one `check_account` line per id; `Provisioned` named only in a tmpfiles line, nothing. A `/var`-only `DirectoryService` fixture, its account named only in an active `migrated-var.conf` `d` line and no numeric `chown` anywhere: the line writes the id and `verify-base.sh` has one `check_account` line per id; named only in an advisory `#d` line, no check. Each `Fallback` cause keeps today's row and `root:root`. A `Declare` user whose primary group a package in the install set creates: no `sysusers/` file, files `root:root`, the § 7.3 comment per path and the row. A declared `u` line carries no shell, and a local user's `useradd -s` keeps the source host's shell. `ImageDelivered` on a single host, owning an `install -d` directory: the install `RUN` names it by the users section's fixed uid and gid; with no fixed uid, `root` and the `LateAccount` row; the Ownership `RUN` names it by name in both. `ImageDelivered` in a fleet: the accounts phase creates each local group and user once, before the repositories, in decision 58's order, each step's local lines after that step's `systemd-sysusers` call; the Users section holds no `groupadd` or `useradd`; the `install -d` names it by name. A fleet with an unpinned declared group and a local user whose fixed primary or supplementary gid is the next automatic system gid: that `groupadd -g` comes before the `systemd-sysusers` call naming the unpinned group. A fleet whose unpinned declaration's file sorts before a pinned one (`00-aagrp.conf` with `g aagrp -`, `00-bbgrp.conf` with `g bbgrp 982`): `00-bbgrp.conf` is named in an earlier call than `00-aagrp.conf`, and no call names both. A same-named pair in a fleet: the `g` line in `00-<name>.conf` and the `u` line in `01-<name>.conf`, each in its own step's call; on a single host, one file and one call.
- **Ownership table.** Directory matching its package, root-owned: nothing. Directory matching its package, owned by an account: `chown` after the last `COPY`. Directory differing from a package the build installs: `chown` to both subjects and a five-digit `chmod` at the end of the install `RUN`, plus the `chown` after the `COPY` when the owner is not root. Base-held directory differing from the host: one comment, staged at the base's mode. Unheld `root:root 0700` directory holding one file copied by file-form `COPY`, and one holding only links: `install -d -o root -g root -m 00700` in the install `RUN`. Unheld `0700` parent above an account-owned child: the parent's `install -d` before the child's. A `%ghost` directory at `0750`: `install -d`. A key copied before the install into `/opt/vendor/keys`, where `/opt/vendor` is `root:root 0700` on the host and shipped at that metadata by a package the build installs: `install -d -o root -g root -m 00700 /opt/vendor` in a `RUN` before that `COPY`, and nothing for it in the install `RUN`; the same with the package shipping it at `0755`: the same early `RUN`, and also `chown root:root /opt/vendor && chmod 00700 /opt/vendor` at the end of the install `RUN`. A package directory at `2770` whose final mode is `0700`: `chown root:root`, then `chmod 00700`. Every directory command in every fixture names both owner and group and has a five-digit mode. Setgid parent, kept from today's `made_under_a_setgid_parent`: a package's `/opt/shared` at `root:appgrp 02775`, under it a `root:root 0750` `/opt/shared/priv`, a `root:root 0755` `/opt/shared/a` above a `root:root 0700` `/opt/shared/a/b`, and a `root:root 0755` `/opt/shared/links` holding only links: the install `RUN` writes `install -d -o root -g root -m 00750 /opt/shared/priv`, `-m 00755 /opt/shared/a` before `-m 00700 /opt/shared/a/b`, and `-m 00755 /opt/shared/links` before the unmanaged section's `mkdir -p`; the same tree under a `0755` parent renders no line for `/opt/shared/a` or `/opt/shared/links`. § 11.2 checks the made directories' actual group. No install line: the same lines in one `RUN` before the first `COPY`, opened by the `verify-base.sh` call. Files: root-owned `4755` gets `chmod 4755` and no `chown`; root-owned `0040` gets `chmod 0040` and no `chown`; an account's `0640` file gets `chown -h` and no `chmod`; an account's setuid file gets `chown -h`, then `chmod`.
- **Links.** A carried directory that is a `DirectoryLink` in the base is absent from the staged tree and named in a FIXME; a real directory renders nothing and appears on `verify-base.sh`'s list. The repository and key directories are listed only when a later `COPY` writes into them. A directory holding only unmanaged links, below a directory a package ships, with no `COPY` into either: both appear on the list, and the install `RUN` calls `verify-base.sh` before its first `install -d`, `chown` or `chmod`. An `install -d` operand and every ancestor up to its carried root appear on the list.
- **Directory modes through export and build.** For `0700`, `0750` and `02775` directories each holding a file: the CLI tarball and refine's download carry each directory member at that mode, and `inspectah build`'s extracted build context has each directory at that mode with its file inside. A staged directory the exporter cannot search stops the export with an error naming the path (run as a non-root user).
- **`/var`.** A directory under `/var/cache`, one under `/var/lib/dnf`, and `/var/log/rhsm` are absent from `migrated-var.conf`; an application directory stays, including one whose base tmpfiles line a carried same-named `/etc/tmpfiles.d` file overrides.
- **SELinux.** Package present, absent, and base unknown: the install line only when absent or unknown. Empty settings: no section. Booleans only: one `setsebool -P` `RUN` and no script `COPY`. File contexts or ports: the script `COPY` and its call in the same `RUN`.
- **Weak dependencies.** `installs_weak_deps` false renders the comment; true renders none.
- **Base tag.** `resolve_from_os_release` for RHEL 8.10, 9.4, 9.8, 10.0, 10.2, CentOS Stream 9 and 10, Fedora 40 and 44.
- **Aggregate.** Two hosts whose host-name order is the opposite of their extraction order: the aggregate's `baseline` and its RPM baseline fields both come from the newer extraction. A host with another target reference is never chosen. `declared_by` by file name: the more prevalent file name wins; a tie goes to the first file name; a declaration beats "no declaration" on a tie; "no declaration" wins when more hosts have none; a host outside the pinned id's holders casts no vote.
- **Unit state.** A unit whose package is only a dependency renders plain inside the one `systemctl` `RUN`; excluded packages still decline.
- **Base unknown.** A snapshot with no `baseline` renders plain lines, the one "not checked" comment, and no `verify-base.sh`.
- **Both export paths.** The refine export of each fixture equals the CLI tarball's Containerfile, `verify-base.sh`, `sysusers/` and `selinux/` files (the existing export parity test).

### 11.2 Executed scripts

- **`verify-base.sh`** runs under a stub root, as `selinux_block_shell_test.rs` runs the SELinux script under a stub `semanage`: a stub `/etc/os-release`, a stub `getent` with a settable exit status, sysusers files, and directories or links at the listed paths. Cases: same release (silent, exit 0); other minor, other major, other distribution (note, exit 0); a listed directory as a link (exit 1, message names it); a sysusers file's id held by another name (exit 1, names the file); the account present at another id with its own id free (exit 1); the expected binding (exit 0); name and id both absent (exit 0); a `-` id (no check); a numeric-chown id held by another name (exit 1); a `/var`-only directory-service id held by another name (exit 1) and that account absent from the image (exit 0); `getent` failing with status 1 or 3 (exit 1, says the lookup failed); two problems at once (both printed, exit 1).
- **`apply-file-contexts.sh`** keeps today's executed cases under the stub `semanage`, with the new messages, plus `semanage fcontext --list` failing: the build stops before any `--delete`.
- **Real base, no build.** `verify-base.sh` and the SELinux block run with `podman run --network none` in `rhel9/rhel-bootc:latest` and `rhel10/rhel-bootc:latest`, as this spec did. In the same containers, `systemd-sysusers` on a rendered `00-appsvc.conf` gives `appsvc` the shell `/usr/sbin/nologin` (decision 18); the fleet fixtures' rendered accounts phase gives every pinned account its id; and the setgid fixture's install `RUN` directory commands, run under a `root:appgrp 02775` `/opt/shared`, leave every made directory group `root` with no setgid bit.
- **Link before directory commands.** Under the stub root, a package-created link at an ancestor of an `install -d` operand that no `COPY` writes: the install `RUN`'s chain exits 1 at `verify-base.sh`, naming the link, and the stub records no `install -d`, `chown` or `chmod`.
- **Real build and boot.** On RHEL 9.8 and 10.2 VMs after `driftify --profile standard`: scan, build, `bootc container lint`, install with `bootc install to-existing-root`, boot. Check that the image builds with no guard output; that `/etc/sssd` and an `install -d` directory deploy at their planned owner and mode; that a `00-<name>.conf` account deploys at its id with no conflict line in `journalctl -u systemd-sysusers`; and the purpose-built ownership fixture (`appsvc`, `appgrp`, the setuid helper, a `0700` application directory under `/opt`, a key copied before the packages under a `0700` `/opt/vendor`) end to end, built once with `podman build` and once with `inspectah build`. Once, the same image installed with `bootc install to-disk --composefs-backend`, to confirm the last-wins row of § 3 on a booted host.

## 12. Documentation and changelog

- **New page, `docs/how-to/update-size-and-rechunking.md`** (proposal E). Covers: why a base update forces the derived layers to rebuild, and that merging `RUN` lines does not change that; what rechunking does, and how it improves reuse of unchanged content; that chunkah is available upstream (`quay.io/coreos/chunkah`) and not supported downstream yet, and that `rpm-ostree compose build-chunked-oci` is the rough downstream equivalent; the builder floor (chunkah's `FROM --after` needs podman 6 or buildah 1.44 or later; RHEL 10.2 ships podman 5.8.2 and RHEL 9 ships 5.8.x); that a fully rechunked image drops the base's own layers, its ostree commit and Red Hat's labels, so the first update after switching downloads everything; the 128-layer limit and bootc 1.9.0; and chunkah issue #127 (rechunking only the layers added since `FROM`). Example stages are written for the reader to adapt, not generated.
- **Changed pages:** the build how-to (`verify-base.sh`, the `sysusers/` directory and the shell a declared account gets, the SELinux block, the limitations in § 7.11), the output-artifacts reference (two new build-context entries), the CLI reference and getting-started (default base tag `:latest`, sample output), the CI integration how-to (pinning a minor with `--base-image`), and a short section on stating an account's id with a `00-<name>.conf` file.
- **CHANGELOG `[Unreleased]`:** `**Breaking:**` snapshot schema 37 records the base image's release, accounts and directories, and the host's `%ghost` paths, and drops the sysusers id, file-name and account shell fields only the removed Containerfile blocks read; a system account the image declares gets the `systemd-sysusers` default shell (`/usr/sbin/nologin`) instead of the source host's shell; re-scan. `**Breaking:**` the default base image is `:latest` for the host's major release. Changed: the Containerfile drops its account, sysusers, directory, link-check and id-guard blocks and checks the base once with `verify-base.sh`. Fixed: directory modes survive the export tarball and `inspectah build` extraction, and an export stops on a path it cannot read instead of leaving it out. Changed: unit-state commands are written plain. Changed: SELinux settings apply in one `RUN`, and `policycoreutils-python-utils` is installed only when the base lacks it. Changed: `migrated-var.conf` leaves out caches and dnf state.

## 13. Left to the builder

- Step order inside `extract_baseline` and the exact `find` invocation, within § 6.2's meanings.
- Whether `parse_rpm_va` keeps directory lines today, and making it do so if not (§ 7.4 reads `U`, `G`, `M` for directories).
- Which `%ghost` paths `rpm.ghost_paths` keeps, as long as every carried directory's flag is there.
- The exact comment wording, within the voice rules: no em dashes in rendered text, and a section with nothing to say does not appear.
- Refine's presentation of the new audit rows; refine needs no new control in this spec.

## 14. Follow-ups

1. **`--in-place` scan mode** (decision 8). Inputs recorded here, not designed: a readiness report listing accounts whose host id differs from the base and any host id that lands on a different account in the base (on RHEL 10.2, the host's gid 999 is `systemd-coredump` while image content at gid 999 is the base's `ssh_keys`); whether `nsswitch.conf` from authselect drops `altfiles` when the host's file wins the merge, which would hide every account that exists only in the base's `/usr/lib/passwd`; image files under `/usr` owned by those accounts; things on the host that should not be there before a move to bootc; aggregate id disagreement across hosts. The booted test that settles the `/etc` merge behavior needs a bootc carrying #2384.
2. **SELinux mode** (decision 12).
3. **Target image chooser** (decision 5): presets, EUS image paths, ELCP images, retiring the 2-year images.
4. **Gathering the base's SELinux local store** so `apply-file-contexts.sh` becomes plain `semanage` lines (proposal L). The RHEL 9 base has no `semanage`, so the scan would read the policy store files.
5. **Other lines that ignore the base's packages.** Gate B's "WARNING: python3 not found in RPM package list" is written although the RHEL 10.2 base has `python3`. Same cause, same fix (read `baseline.packages`).
6. **Refine: excluded packages grey out their configs and units** (decision 15). When a package is excluded, its configs and units are greyed out and excluded by default, and the user can include them again.

## 15. Strongest case against

- **A snapshot of the base is not the base.** Today's guards test the image actually being built. This design tests the image that was scanned, and decision 5 makes the two drift by construction: `:latest` moves. `verify-base.sh` re-checks only the facts its author thought of, and a different major release now passes with a note. Anything else the render relied on is unchecked: a base that starts creating a `/var` directory `migrated-var.conf` also creates (harmless), a base-held directory whose metadata changes (silent), a new local SELinux rule in the base (loud, in the script), a base that drops `python3` (loud). The claim that the silent ones are listed rests on reading, not on a base that actually changed.
- **Package-created accounts lose their pin.** Under decision 7, an account a package creates gets whatever id dnf gives it on each build. On a host installed with `bootc install to-existing-root`, `/etc/passwd` comes from the image, and a later rebuild that numbers the account differently leaves the first build's `/var` data at the old id on hosts whose `/etc/passwd` was since modified. Decisions 13.8 and 13.10 existed for that. The design bets that dnf's allocation is stable across rebuilds of the same package set, and that in-place users will be on the merge path where the host's `/etc/passwd` wins. Neither is measured.
- **The directory rule rests partly on source reading.** The ostree rows of § 3 are measured; the composefs backend's last-wins is read from composefs-rs, not booted. If a post-processing step on the composefs install path normalizes directory metadata, the `chown` after the `COPY` is wasted but harmless. When bootc wires #2236 into the ostree backend it becomes last-wins; the every-layer rule survives that change, a rule built on first-wins would not.
- **Plain unit commands fail far from the cause.** A `systemctl enable` that fails because dnf did not bring a dependency's package reads as a unit problem, not a package one. A named package on the install line (rejected by decision 9) would have failed at dnf, closer to the cause.
- **The check comes late.** `verify-base.sh` runs after the install, the slowest step, so a taken id or a new link costs a full package install before it is reported. Today's guards stop earlier for ids. The placement buys one run that sees what packages added.
- **Stock `/var` lines stay.** Without the base's tmpfiles entries, directories the base also creates keep their `d` lines. They are harmless, and the noise the backlog item measured was mostly `/var/cache`.
- **The evidence base is thin.** Two VMs, stock and driftify, plus purpose-built fixtures. Hosts set up long ago, with hardened `/etc` modes or custom accounts under `/opt`, are the ones most likely to need the blocks this removes.
- **Cut cases stay cut.** § 7.11's limitations are real gaps on the hosts most likely to hit them: a hand-built service account whose group a package supplies, a directory with an unusual mode. Each fails toward root ownership or a loud export error, never toward a wrong owner on someone else's files, but each leaves the admin a manual step.
- **More files to read.** A reader now has a Containerfile, two scripts and a `sysusers/` directory where they had one file. Each is shorter and plainer, but the learning-tool use case (decision 6) is served by one file read top to bottom.

**Evidence that would change this design:**

- A booted check showing that two rebuilds of the same package set give a package-created account different ids. That would argue for pinning package accounts too, as a render rule, not a guard.
- A base where `/etc/yum.repos.d`, `/etc/pki`, `/etc/systemd/system` or `/etc/containers/systemd` is a directory link, or a carried directory turns into one across a minor release. That would argue for widening the link check.
- bootc #2384 merging with a line-level `passwd` merge that prefers the image's ids. That would change which ids matter on the in-place path.
- A booted composefs-backend host showing `755` for a directory a later layer changed. That would mean the `chown` after the `COPY` does nothing there either, and the first layer alone decides.
- A real host where a dependency's unit commands often fail the plain `systemctl` line. That would argue for naming such packages on the install line after all.
