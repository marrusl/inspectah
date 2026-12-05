# Containerfile Simplification: Gather Facts at Scan Time, Write Plain Lines

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-05 |
| Status | Proposed. The decisions in § 4.1 are Mark Russell's (2026-12-05). Each item in § 4.2 is proposed, for Mark to confirm. |
| Release | 0.9.1-beta.1 (the tag waits on this spec, 2026-12-05). |
| Scope | What the generated Containerfile writes for accounts, ownership, directory links, unit state, SELinux lines and the base image tag; the new facts the scan reads from the base image container it already starts; one new build-context script, `verify-base.sh`; the readability rewrite of `selinux/apply-file-contexts.sh`; how `RUN` lines are grouped; a user docs page on update size and rechunking. |
| Out of scope | The `--in-place` scan mode (§ 14.1). SELinux mode (§ 14.2). The target image chooser, presets, EUS and ELCP images (§ 14.3). Scan-time dnf resolution (decision 10). Any chunkah flag (decision 11). |
| Backlog items | § 10 lists the seven read for this spec and what this spec does to each. |
| Inputs | The 2026-12-04 inventory of every Containerfile mechanism and what it protects against; the 2026-12-05 research on layer count, `RUN` grouping and chunkah; the 2026-12-05 research on ids on the in-place path (bootc #2317, #2384, #2586); the upstream sources on directory metadata named in § 3. Facts this spec needs from them are restated where used. |
| Verified | Code read at inspectah `82a549ef` (2026-12-05). Line numbers are a convenience; the symbol name is the identifier. The before excerpts are the gate B RHEL 10.2 single-host export (rendered at `0c3488ac`, 2026-12-04); § 7.10 says which of its lines `main` has already changed. Measured 2026-12-05 with `podman run --network none` on local copies of `registry.redhat.io/rhel10/rhel-bootc:latest` (10.3) and `rhel9/rhel-bootc:9.8`: `verify-base.sh` (§ 7.2: a release note on both, a failure on a planted directory link, a failure on a sysusers file whose id another account holds), the rewritten `apply-file-contexts.sh` (adds the rule and the `/srv` equivalence, and a second run changes nothing), a merged `setsebool -P a=on b=on`, and the sizes of the new scan facts (§ 6.3). The 21 MB policy-store layer per `setsebool -P` was measured on a RHEL 9.8 bootc base. The gate B 10.2 snapshot was read for carried directory ownership: `/etc/sssd` (`root:sssd 0750`) is the only carried directory not owned by `root:root`. Nothing was built with `podman build` and nothing was booted for this spec; § 11.2 names those checks. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Intent

The generated Containerfile is as simple, elegant and readable as possible, like hand-written work. It gets users most of the way and teaches as it goes; it is not a turnkey tool that encodes every edge case. Generous comments are fine. Unavoidable logic goes in script files. A section with nothing to say does not appear (Mark Russell, 2026-12-04).

Most of what makes today's Containerfile unreadable has one cause: the render cannot see the base image, so decisions it could make once are moved into the build as shell. On the gate B RHEL 10.2 export that means 7 link-check loops before `COPY` lines, an accounts block that creates nothing (the base already holds `sssd`), a 90-line block with two `awk` sysusers.d tokenizers that pins an id the base already holds, a directory block and an ownership block that restate eight packages' own modes, four provisioning id guards for ids no RHEL base uses, a `[ -e ]` test on one unit, and an 8-line `dnf install` of a package the RHEL 10 base already has. The scan already starts a container from the base to run `rpm -qa` (`extract_baseline`, `crates/collect/src/baseline.rs`). This spec has that container answer the other questions too, so the render can decide once and write the line a person would write, or nothing.

What the render cannot know is what happens after it: a user edits `FROM`, or `:latest` moves. That is the user's responsibility (decision 2), with one short script, `verify-base.sh`, that checks at build time the few facts that would otherwise go wrong silently (decision 3).

## 2. Goals, non-goals, anti-goals

**Goals**

- The gate B export's Containerfile goes from 415 lines and 46 layers to about 237 lines and 29 layers (§ 7.10), with no guard loops, no `awk`, and no account, directory or sysusers block.
- Every fact the render decides from is in the snapshot, read at scan time from the host or the base image.
- Each fact the build relies on that could change under a new base without an error is checked once, by `verify-base.sh`, with a message that says what to do.
- Scripts an admin reads use descriptive names, comments and functions (decision 4).
- `RUN` lines are grouped by what they do, which also removes duplicated policy-store copies.

**Non-goals:** matching the host's ids for accounts the base holds or a package creates (decision 7; in-place id work is § 14.1); the SELinux mode policy, the target chooser, scan-time dnf resolution, chunkah support; unit advisory wording and the marker vocabulary beyond what this spec touches (§ 10).

**Anti-goals:** no new build-time guard in the Containerfile (a check that cannot be decided at render goes in `verify-base.sh` or is not made); no logic that defends against hand edits (decision 2); no extra packages on the install line to make a later command certain (decision 9); no compatibility code for older snapshots: the schema version goes up and older snapshots are re-scanned (Mark Russell, 2026-11-20).

## 3. Constraints

- **Which layer sets a directory's owner and mode depends on the bootc backend.** OCI image-spec `layer.md` (§ Applying Changesets) says a later layer's entry for an existing directory replaces its attributes: last wins, which is what `podman run` shows. bootc's ostree backend, the one RHEL bootc bases use, builds the deployed tree by checking out each layer in order in ostree's `UnionFiles` mode (`write_merge_commit_impl`, ostree-ext `container/store.rs`), and ostree's checkout sets owner, mode and xattrs only on a directory it creates (`checkout_tree_at_recurse`, `ostree-repo-checkout.c`). So the first layer wins on `bootc install to-disk`, `install to-existing-root`, `switch` and `upgrade` (measured on RHEL 9.8 and 10.2, bootc 1.16.4, 2026-11-26). The composefs backend merges with `Directory::merge` (composefs-rs `generic_tree.rs`): last wins. bootc PR #2571 (merged 2026-11-20, in v1.17.5) fixes only `/`; the general fix is deferred to bootc PR #2236, open on 2026-12-05. **The rule that holds on both backends: every layer that has an entry for a directory carries its final owner and mode.** Only the first and the last such layer decide, so a middle layer that disagrees is harmless once the last one restores the owner. No line in a derived image can change the metadata of a directory the base holds on an ostree host.
- **`COPY` writes every file and directory `root:root`** and keeps the build-context mode. A directory `COPY` onto a path that is a directory link in the image replaces the link with a plain directory holding only the copied files (measured on `/etc/ssl/certs`, RHEL 9.8 and 10.2, 2026-11-27).
- **`systemd-sysusers` silently takes another id** when the requested one is used, and never renumbers an existing account. All sysusers.d files sort by name across directories and the earliest entry for a name wins.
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
13. **Directory ownership follows the every-layer rule (§ 3).** A real ownership difference on a directory created by a package the build installs is applied in the same `RUN` as that `dnf install`. After the `COPY` that writes a directory `root:root`, one plain `chown` line restores the owner of each copied directory whose final owner is not root, whether that is the package's default or a real difference. Mode needs nothing: the staged tree carries it. A directory the base holds whose host metadata differs from the base's cannot be changed on an ostree host: it gets a one-line comment and an audit row. No link loop, no `if [ ! -e ]`, no restating root-owned defaults (Mark Russell, 2026-12-05). § 7.4.
14. **An account follows the package that creates it.** If that package does not reach the image (excluded, not carried, or not in the target), inspectah declares nothing. The carried files that name that owner are copied `root:root` and get a one-line comment instead of a `chown`: "owned by appsvc on the source host; appsvc comes from `appsvc-server`, which this image does not install" (Mark Russell, 2026-12-05). § 7.3.
15. **Excluded packages in refine.** When a package is excluded, its configs and units are greyed out and excluded by default, and the user can override. A follow-up for the refine UI, not this spec (Mark Russell, 2026-12-05). § 14.6.

### 4.2 Proposed, for Mark to confirm

- **A. Remove the id machinery from the Containerfile** (proposed): the accounts block, the sysusers block with both `awk` programs, the `inspectah-accounts.conf` mirror and override, and the provisioning uid and gid guards. Keep one sysusers file per account, `00-<name>.conf`, sorting before package files, only when nothing on the source host creates the account and a carried file or tmpfiles line needs it; the user edits the id there. § 7.3, § 9.
- **B. Files compare against `root:root`, directories against their creator in the image** (proposed). `COPY` writes every file `root:root` whatever the package declared, so a carried file owned by `sssd` keeps its `chown` even when that is the package's own owner. A directory compares against the package that creates it (`rpm -V` flags `U`, `G`, `M`) or the base. § 7.4.
- **C. Directory links** (proposed): the scan records the base's directory links under `/etc`, `/opt` and `/usr/local`. A carried directory that is a link in the base is left out of the staged tree with a FIXME saying where its files are and why; never seen on a real host. The repository and GPG key directory loops and the 40-path config loop go. § 7.5.
- **D. Group `RUN` lines by what they do** (proposed): one policy `RUN` for booleans, file contexts and ports, one `systemctl` `RUN`, `policycoreutils-python-utils` on the main install line only when the base lacks it. § 7.8.
- **E. chunkah and `rpm-ostree compose build-chunked-oci` get a user docs page** in `docs/`, not a flag (proposed). § 12.
- **F. Base facts are all or nothing** (proposed). The new fields are required; an `exec` that fails in the running baseline container fails the extraction the way a failed `rpm -qa` does today, so a snapshot has every base fact or no `baseline`. § 6.1.
- **G. `migrated-var.conf` filters** (proposed): by the base's own tmpfiles entries and the host's creators only, with no walk of the base's `/var`; `/var/cache/**`, `/var/lib/dnf/**` and the paths the install `RUN` deletes are dropped by rule. § 7.9.
- **H. `verify-base.sh` fails only on facts that would go wrong silently** (proposed): a directory link a `COPY` would replace, and an id `systemd-sysusers` would quietly not get. A different minor or major release or another distribution prints a note, not a failure (decision 2). `sysusers/` is copied in before the script runs and the script reads the ids from those files, so an id is changed in one file. An account's id is checked only where a numeric `chown` or a sysusers file depends on it; tmpfiles lines name accounts by name and need no check. § 7.2.
- **I. `PackageCreates` applies only when the creating package reaches the image** (proposed), in the base or the install set; decision 14 covers the rest. § 7.3.
- **J. Stating ids covers only accounts the image creates** (proposed): an account in a `00-<name>.conf` inspectah writes, or one a package creates. A sysusers file cannot renumber an account the base already holds; that belongs to the `--in-place` brainstorm. § 7.3.
- **K. Fleet aggregates with `:latest`** (proposed): the aggregate's base facts come from the newest extraction, and the audit report names each host checked against another minor or digest. § 6.4.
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
    /// `ID` and `VERSION_ID` from the base's /etc/os-release.
    pub release: BaseRelease,
    /// Every account `getent passwd` and `getent group` list in the base.
    pub accounts: BaseAccounts,
    /// Directories and directory links under /etc, /opt and /usr/local, and
    /// the links at the top of the filesystem (/srv, /home, /root, ...).
    pub paths: BTreeMap<AbsolutePath, BasePath>,
    /// /var directories the base's own tmpfiles.d configuration creates.
    pub var_tmpfiles_directories: BTreeSet<AbsolutePath>,
    /// `install_weak_deps` from the base's /etc/dnf/dnf.conf.
    pub installs_weak_deps: bool,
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

**Base unknown** (no `baseline`: hand-built snapshots and failed extractions). The render writes the same plain lines as when the base lacks every account and has no links, writes no `verify-base.sh`, and says once under `FROM`: "# Not checked against a base image: the scan could not read one."

### 6.2 What the scan reads

| # | Fact | Command in the baseline container | Used for |
|---|---|---|---|
| 1 | Release | read `/etc/os-release` | The `FROM` comment; the release note in `verify-base.sh` |
| 2 | Accounts | `getent passwd`, `getent group` | Whether an account a carried path needs is in the base (§ 7.3); whether a declared id is taken at render (§ 7.3) |
| 3 | Directories and directory links | `find /etc /opt /usr/local -xdev \( -type d -o -type l -xtype d \)` with mode, uid, gid and link target, plus the links directly under `/` | Directory links a `COPY` would replace (§ 7.5); a carried directory's metadata in the base (§ 7.4); the `/var`-linked top-level directories the SELinux script needs, replacing `VAR_SYMLINKED_TOPLEVELS` and `BASE_VAR_SYMLINKS` (`render/selinux.rs`) |
| 4 | Base tmpfiles directories under `/var` | `systemd-tmpfiles --cat-config`, keeping the path of every line that creates a directory under `/var` | `migrated-var.conf` (§ 7.9) |
| 5 | Weak dependencies | read `/etc/dnf/dnf.conf` | The weak-dependency comment (§ 7.6) |

One host-side fact uses data the scan already has: **which package creates each account**, from the host's sysusers.d declarations (`ownership.users[].declared_by`, `ownership.groups[].declared_by`) joined to `rpm.file_ownership` to name the package that ships the declaring file, and from the file owners each package declares (`rpm -qa --qf '[%{NAME} %{FILEUSERNAME} %{FILEGROUPNAME}\n]'`, deduplicated) for accounts a scriptlet creates:

```rust
/// What creates an account on the source host, as far as the scan can tell.
pub enum AccountCreator {
    /// A sysusers.d file this package ships declares it.
    PackageSysusers { package: String, file: SysusersFileName },
    /// This package ships files owned by it, so it or one it requires
    /// creates it.
    PackageFiles { package: String },
    /// Nothing the scan can see creates it.
    Unknown,
}
```

`Unknown` is the fail-safe direction: the render then declares the account itself (§ 7.3). If a package did create it after all, that package finds the account present and leaves it alone.

### 6.3 Tarball cost

Measured on `rhel10/rhel-bootc:latest` (10.3), 2026-12-05: 38 users and 67 groups (about 3 KB of JSON), 661 directories and links, 618 of them under `/etc` (about 40 KB, 5 KB compressed), 114 `/var` tmpfiles lines (about 5 KB), and under 2 KB for the rest. About 50 KB in all, under 1% of the gate B snapshot's 5.9 MB.

### 6.4 Fleet aggregate

The aggregate already requires one base image reference across hosts. With `:latest`, hosts scanned on different days can have read different minors and digests of it. The aggregate's base facts are the newest extraction's (`extracted_at`), and the audit report names each host whose facts came from another minor or digest (proposal K). With `:latest` a 10.2 host is compared against a 10.3 base, so packages that differ only by the minor update appear in the package comparison; that is wanted, since 10.3 is the target.

### 6.5 Schema

`SCHEMA_VERSION` goes from 36 to 37. `**Breaking:**` changelog line: the snapshot records more of the base image and the Containerfile changes in the ways below; re-scan.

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

The comment under `FROM` records what the render was checked against:

```dockerfile
FROM registry.redhat.io/rhel10/rhel-bootc:latest
# Checked against RHEL 10.2 (digest sha256:c31402d782de). latest moves to each
# new RHEL 10 minor release. verify-base.sh stops the build if the base no
# longer has what this file relies on, and notes a different release.
COPY verify-base.sh /tmp/verify-base.sh
RUN bash /tmp/verify-base.sh && rm /tmp/verify-base.sh
```

With `--base-image` set to a pinned reference, the second sentence is left out. When the export declares accounts, `COPY sysusers/` comes first (§ 7.3).

### 7.2 `verify-base.sh`

Rendered into the build context next to the `Containerfile` by both export paths (the CLI tarball and refine's download).

**What it checks** (proposal H). Only facts the render relied on that a different base could break without an error:

1. **Directories the `COPY` lines write into are not links.** The set today's guards check, plus the directories the unmanaged-file `COPY` lines write into, which today's guards skip.
2. **Ids `systemd-sysusers` or a numeric `chown` depend on are free** in the base, or held by the expected name. Declared accounts' ids are read from the `00-<name>.conf` files the Containerfile has already copied in; ids a numeric `chown` uses for a provisioned or directory-service account are listed in the script. Rendered only when there are any.

The release is compared and a difference printed as a note; the build goes on. Packages, commands and unit files are not checked: those fail loudly on their own lines. The script collects every problem before exiting, so one build run lists them all.

The whole script for the gate B export follows. Gate B declares no account and chowns nothing by number, so it has no id section.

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
# It checks only facts that would go wrong without an error if the base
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

**The id section, when the export has one.** From a fixture with a system account nothing creates (`appsvc`, uid 975), its group (`appgrp`, gid 970), and files a local user owns (`appuser`, uid and gid 1001), inserted before the summary:

```bash
# Ids this image declares or uses by number
#
# If the base already gives one of these ids to another account,
# systemd-sysusers picks a different id without an error, and files at the
# old id no longer belong to the account. Declared accounts' ids are read
# from the sysusers files the Containerfile copied in, so you change an id
# in one place: sysusers/00-<name>.conf.
check_id_is_free() {
    local database="$1"
    local id="$2"
    local account="$3"
    local where_to_change="$4"
    local current_holder
    current_holder="$(getent "$database" "$id" | cut -d: -f1)" || true
    if [ -n "$current_holder" ] && [ "$current_holder" != "$account" ]; then
        report_problem "$database id $id is $current_holder in this base, but this image needs it for $account. Pick a free id in $where_to_change, then build again."
    fi
}

for sysusers_file in /usr/lib/sysusers.d/00-appgrp.conf /usr/lib/sysusers.d/00-appsvc.conf; do
    while read -r line_type account id _; do
        case "$line_type" in
            u) check_id_is_free passwd "${id%%:*}" "$account" "sysusers/${sysusers_file##*/}" ;;
            g) check_id_is_free group "$id" "$account" "sysusers/${sysusers_file##*/}" ;;
        esac
    done < "$sysusers_file"
done

# appuser's files are copied with numeric ids, because provisioning creates
# appuser after the image is built.
check_id_is_free passwd 1001 appuser "the kickstart or blueprint, and the chown lines in the Containerfile"
check_id_is_free group 1001 appgroup "the kickstart or blueprint, and the chown lines in the Containerfile"
```

Measured 2026-12-05 with `podman run --network none`: on `rhel10/rhel-bootc:latest` (10.3) and on `rhel9/rhel-bootc:9.8` it prints the release note and passes; on 10.3 with `/etc/myapp` planted as a link it fails on that directory; with a sysusers file naming an id the base gives to another account it fails and names the file.

**Where its lists come from.** The release and digest from `baseline` (§ 6.1). The directory list from the staged writes every `COPY` line copies, the same set `copy_guard` and `guard_copy_of` (`render/containerfile.rs`) read today, plus unmanaged destinations. The sysusers files and numeric ids from the account plan (§ 7.3). Every value is one shell word, quoted where it needs quoting by the existing shell-word helpers.

**Fleet aggregates** render it from the aggregate's base facts (§ 6.4).

### 7.3 Accounts

Every account a carried path or a carried tmpfiles.d line names gets one plan entry:

```rust
/// What the export does about one account a carried path or a carried
/// tmpfiles.d line names.
pub enum AccountPlan {
    /// The base image holds it. Nothing is written; files are chowned by name.
    InBase,
    /// A package in the base or the install set creates it (decision 7).
    /// Nothing is written; files are chowned by name.
    PackageCreates { package: String },
    /// The package that creates it on the source host does not reach the
    /// image (decision 14). Nothing is declared; paths it owns are copied
    /// root:root with a one-line comment.
    CreatorNotInImage { package: String },
    /// Nothing creates it: sysusers/00-<name>.conf at the source host's id.
    /// `base_holder` is the account the scanned base gives that id to, if
    /// any; the file then carries a FIXME naming it, and verify-base.sh fails
    /// until the user picks another id.
    Declare { id: u32, base_holder: Option<AccountName> },
    /// A local user or group provisioning creates. Files are chowned by
    /// number, and verify-base.sh checks each id a chown uses.
    Provisioned { id: u32 },
    /// A directory-service account. Files are chowned by number; never created.
    DirectoryService { id: u32 },
}
```

Decision order: `InBase`; then, for a creator other than `Unknown`, `PackageCreates` when its package is in `baseline.packages` or the install set and `CreatorNotInImage` otherwise; then local and directory-service accounts as today; then `Declare`. A user's primary group is planned with it, as today.

**Rendered**, only when at least one entry is `Declare`. `sysusers/` is copied in before `verify-base.sh` runs, so the script reads the ids from it, and the accounts are created before the repositories, so no package can take an id first:

```dockerfile
# === System Accounts ===
# appsvc and appgrp own files this image carries, and nothing creates them.
# Each is declared in its own file under sysusers/, at the source host's
# ids; change an id there if your data uses another.
COPY sysusers/ /usr/lib/sysusers.d/
COPY verify-base.sh /tmp/verify-base.sh
RUN bash /tmp/verify-base.sh && rm /tmp/verify-base.sh
RUN systemd-sysusers /usr/lib/sysusers.d/00-appgrp.conf /usr/lib/sysusers.d/00-appsvc.conf
```

`sysusers/00-appsvc.conf`:

```
# appsvc owns files this image carries, and nothing creates it.
# The id is the source host's. Change it here if your data uses another.
u appsvc 975 "appsvc" /var/lib/appsvc
```

`sysusers/00-appgrp.conf` is the same with `g appgrp 970`. The files stay in the image, so `systemd-sysusers` at boot recreates the account on a host whose `/etc/passwd` lacks it, and `bootc container lint` sees a declaration. The `RUN` names its files rather than running every sysusers.d file in the base.

**`CreatorNotInImage`** renders one comment line per carried path, in the Ownership section (§ 7.4):

```dockerfile
# /etc/appsvc/app.conf: owned by appsvc on the source host; appsvc comes from
# appsvc-server, which this image does not install.
```

**Stating an id for a package's account** (decision 7, proposal J). Nothing is rendered. The docs (§ 12) show how: add `sysusers/00-<name>.conf` with the id and add its name to the `systemd-sysusers` line. The earlier file wins, so the account is created at that id before dnf runs and the package finds it present; `systemd-sysusers` then logs a cosmetic conflict line at boot for the package's own line. Accounts the base already holds cannot be renumbered this way.

**On gate B** every account a carried path names is in the base (`sssd`), and the only other named accounts (`appuser`, `appgroup`) appear in a carried tmpfiles line, by name, which needs no check. Nothing renders.

### 7.4 Ownership

Decision 13 and proposal B. Every carried directory gets a plan from its final metadata and its first layer:

```rust
/// What the Containerfile writes for one carried directory. Every layer
/// that holds the directory must carry `final_metadata` (§ 3): the first
/// layer through `first_layer`, the COPY through the staged mode, and the
/// last through a chown after the COPY when the final owner is not root.
pub struct DirectoryPlan {
    pub final_metadata: Metadata,
    pub first_layer: FirstLayer,
}

pub enum FirstLayer {
    /// The base or a package the build installs creates it with
    /// `final_metadata`, or the COPY creates it and it is root:root.
    AlreadyRight,
    /// A package the build installs creates it with other metadata (rpm -V
    /// flags U, G or M): chown or chmod in the same RUN as `dnf install`.
    FixAfterInstall { package: String },
    /// Nothing in the image creates it and its owner is not root:
    /// `install -d` in the same RUN as `dnf install`.
    MakeAfterInstall,
    /// The base holds it with metadata other than the source host's. No line
    /// can change it on an ostree host, so `final_metadata` is the base's
    /// (staged at the base's mode) and the host's value goes in one comment
    /// line and an audit row.
    BaseDiffers { host: Metadata },
}

/// What the Containerfile writes for one carried file.
pub enum FileLine {
    /// root:root on the source host, or owned by a `CreatorNotInImage`
    /// account (one comment line). COPY gives root:root and the staged mode.
    Nothing,
    /// Another owner or group: `chown -h` after the COPY, then `chmod` when
    /// special bits must be restored, since chown clears them.
    Chown { owner: Subject, group: Subject, special_bits: Option<SpecialBits> },
}
```

- **Directories are staged at their final mode** in both export paths, as files already are. This reverses the carried-file-ownership spec's "Directories stay `0755` in the tarball" (§ 5.2 there).
- **The creator** is a package that ships the path (`rpm.file_ownership`) and is in the base or the install set, or a base directory no package owns (`baseline.paths`). "Matches" means `rpm.rpm_va` has no `U`, `G` or `M` flag for the path. With no `rpm_va` (a non-package source), a package's directory is treated as matching and the audit report says ownership was not compared.
- **Subjects** keep the existing resolver's rules: by name for `InBase`, `PackageCreates` and `Declare`, by number for `Provisioned` and `DirectoryService`, `root:root` for `CreatorNotInImage`, other fallbacks and clamps as today.

**Rendered.** `FixAfterInstall` and `MakeAfterInstall` lines end the main `dnf install` `RUN`, after its cleanup (`&& chmod 0700 /etc/nginx/conf.d`, `&& install -d -o appsvc -g appsvc -m 0750 /etc/appsvc`); with no install line they form one `RUN` before the first `COPY` that writes into them. The ownership lines after the content go in one `RUN` after the last `COPY` of carried content: a plain `chown` for each directory whose final owner is not `root:root`, and the `FileLine::Chown` lines:

```dockerfile
# === Ownership ===
# COPY writes every directory and file as root. These are owned by another
# account on the source host.
RUN chown root:sssd /etc/sssd \
 && chown appsvc:appsvc /etc/appsvc \
 && chown -h appsvc:appsvc /etc/appsvc/secret.conf \
 && chown -h appsvc:appgrp /opt/app/bin/helper \
 && chmod 4750 /opt/app/bin/helper
```

A `BaseDiffers` directory gets one comment line in that section, such as `# /etc/sudoers.d is 0700 on the source host; the image keeps the base's 0750, which no later layer can change on a deployed host.`

**On gate B** the eight directories of today's blocks are all created by a package the base holds or the image installs, and `rpm -V` flags none of them. Seven are `root:root` and need nothing. `/etc/sssd` is `root:sssd 0750`, the package's own owner, so its first layer is already right and one `chown root:sssd /etc/sssd` after the configuration `COPY` restores it for podman and the composefs backend. No carried file has a non-root owner. The audit report keeps its "Carried File Ownership" rows, now stating each one's creator.

### 7.5 Directory links

The render reads `baseline.paths` (§ 6.1). For each directory a `COPY` writes into:

- a real directory in the base, or absent from it: nothing is written; the path goes on `verify-base.sh`'s list;
- a `DirectoryLink` in the base: the subtree is left out of the staged tree, and a FIXME names the link, its target, and where the files are in the build context (proposal C).

`copy_guard`, `guard_copy_of`, `COPY_REPLACES_LINK`, `link_checked`, `link_refusal` and `LINK_IN_IMAGE` go, and with them the 7 link-check loops on gate B.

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

**`selinux/apply-file-contexts.sh`, rewritten (decision 4, proposal L).** Same steps, order and outcomes as today: the `/srv` equivalence is added when absent, left alone when identical, and stops the build when different; a rule whose path the image maps as an equivalence is skipped with a warning; otherwise the rule's own local key is removed if present, then added, or modified when the base policy defines it. What changes is the text: named functions, long options, one variable per meaning, and messages prefixed with the script's name rather than `FIXME:`. The `/var`-linked top-level directories come from `baseline.paths`. The header says why it is a script (a plain `semanage fcontext -a` fails on a rule that exists, and `-d` on a path the base maps as an equivalence deletes the equivalence), that nothing runs `restorecon`, and that data restored into `/var` needs `restorecon -R`. For gate B it is 68 lines; the core is:

```bash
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

# [the /srv equivalence step: add it when absent, stop when it differs]

# Rules from the source host, in the order it held them.
add_label_rule httpd_sys_content_t '/srv/www(/.*)?'
```

Measured 2026-12-05 in `rhel10/rhel-bootc:latest` (10.3): the merged `setsebool -P` sets both booleans, the script adds `/var/srv = /srv` and the rule, a second run changes nothing, and `semanage port -a` on 10.3 reports the port already defined and modifies it, so that line stays plain. Rules with other file types or a full context use the same `add_label_rule` with the arguments `rule1_args` builds today (`render/selinux.rs`).

### 7.8 `RUN` grouping

One `RUN` per concern, as a person writing by hand would group them:

| Today on gate B | After |
|---|---|
| 4 `setsebool -P`, 2 `semanage fcontext`, 1 `semanage port`, 1 `dnf install policycoreutils-python-utils` (8 `RUN`) | 1 `RUN` (§ 7.7) |
| 5 unit-state `RUN` | 1 (§ 7.6) |
| 2 tuned `echo` | 1 |
| 7 link-check loops, accounts, directory block, sysusers block, provisioning guards, ownership block (12) | 1, the `chown` of `/etc/sssd` (§ 7.4) |
| `verify-base.sh` | 1 |

Language-package installs stay one `RUN` per environment: each is its own failure. Layer count on gate B goes from 46 (32 `RUN`, 14 `COPY`) to 29 (13 `RUN`, 16 `COPY`, the two new `COPY` lines being `verify-base.sh` and the SELinux script). Bytes saved: three of four policy-store copies (about 63 MB uncompressed), the `semanage` layers' copies (*inferred* to be the same size each), and one rpmdb copy on RHEL 9 bases. Merging does not change what a base update re-downloads: every derived layer is new on each rebuild (§ 12).

### 7.9 `/var` provisioning

`migrated-var.conf` keeps the existing creator filter (`effective_var_backing`, `render/var_dirs.rs`) and also drops (proposal G):

- every directory the base's own tmpfiles.d configuration creates (`baseline.var_tmpfiles_directories`);
- everything under `/var/cache` and `/var/lib/dnf`, and every path the install `RUN` removes (`/var/log/dnf*`, `/var/log/hawkey.log`, `/var/log/rhsm`).

The base's `/var` is not walked. Today's commented `#d` line with "FIXME: confirm the base image creates ..." becomes a decision: dropped when the base's tmpfiles create it, an ordinary `d` line when not. On gate B, 36 of the file's 50 `d` lines are under `/var/cache` and go.

### 7.10 Before and after on gate B

The before excerpts are from the gate B RHEL 10.2 single-host export. Since it was rendered, `main` has dropped the empty Static Routes section, renamed `inspectah-var.conf` to `migrated-var.conf`, and moved the SELinux file-context logic into `selinux/apply-file-contexts.sh`, about 15 fewer lines.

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

After: the § 7.1 lines, then each `COPY` under its header with no loop before it.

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

After: the Service Drop-ins header, its count comment and the `COPY`. The other two blocks are gone.

**Configuration files.** Before (lines 221 to 227): a comment, then one `RUN for p in ...` over 40 directories, then `COPY config/etc/ /etc/`. After: the header, the count comment and the `COPY`.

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
    ... the same test for user appuser at another uid, gid 1001, and group appgroup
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

After:

```dockerfile
# === Ownership ===
# COPY writes every directory and file as root. These are owned by another
# account on the source host.
RUN chown root:sssd /etc/sssd
```

The ACL gap stays in the audit report.

**Kernel and boot.** Two `RUN echo` lines become one `RUN` joined by `&&`.

**SELinux.** Before (lines 351 to 393): four `RUN setsebool -P` lines, a 6-line count paragraph, the 8-line `dnf install policycoreutils-python-utils`, a 5-line replay paragraph, a 4-line equivalence paragraph, two guarded `semanage fcontext` `RUN` lines, and `RUN semanage port`. After: the block in § 7.7.

**Counts on gate B.**

| | Before (gate B export) | `main` today (estimate) | After |
|---|---|---|---|
| Containerfile lines | 415 | about 400 | about 237 |
| Layers added to the base | 46 (32 `RUN`, 14 `COPY`) | 46 | 29 (13 `RUN`, 16 `COPY`) |
| Script files in the build context | 0 | 1 (`apply-file-contexts.sh`, about 45 lines) | 2 (`verify-base.sh` 100 lines, `apply-file-contexts.sh` 68 lines) |
| `awk` programs | 2 | 2 (plus 1 in the script) | 1, in the script |

## 8. Code that goes

Rough counts from reading the files at `82a549ef`; test code changes at least as much.

| Where | What goes | About |
|---|---|---|
| `render/containerfile.rs` | The accounts block (`account_command`, `accounts_section_lines`, `accounts_phase_lines`, `account_comments`), the sysusers block (`ACCOUNTS_MIRROR` and its constants, `SYSUSERS_FIELDS_AWK`, `SYSUSERS_PARSE_AWK`, `mirror_prune_command`, `OVERRIDE_AWK`, `sysusers_override_command`, `sysusers_section_lines`), the numeric guards (`guard_commands`, `guard_comment`, `GUARD_COMMENT_*`), the directory block (`block_entry_command`, `directory_section_lines`, `DIRECTORY_COMMENT`, `ANCESTOR_DIRECTORY_MODE`), the link checks (`COPY_REPLACES_LINK`, `copy_guard`, `guard_copy_of`, `link_checked`, `LINK_IN_IMAGE`, `link_refusal`). `ownership_section_lines` shrinks to the `chown` chain | 650 out, 80 in |
| `render/ownership.rs` | `SystemAccount` and the plan's `create` list, `declared`, `SysusersOverride`, `NumericGuard` and `guard`, `DirectoryHolder`, `FirstLayerCause`, `BlockAccount`, `BlockDirectory`, `BlockEntry`, `DirectoryBlock`, `directory_block`, `block_account`, `EarlyCopies` and `early_copy_makes`, most of `Holders`. Replaced by `AccountPlan`, `DirectoryPlan` and `FileLine` | 900 out of 2,344 non-test, 250 in |
| `render/ownership_notice.rs` | The `created_accounts`, `required_accounts` and `sysusers` notice groups, merged into one group reading `AccountPlan` | 200 out, 80 in |
| `render/unit_plan.rs` | The guarded tier: `PresenceDecision`'s guarded outcome, `GUARDED_COMMANDS_COMMENT`, `guarded_command`, the `possible` set in `Presence`, the `guard` accessors; `trigger_presence` keeps only its decline cases | 250 |
| `render/selinux.rs` | Unconditional `INSTALL_PRECONDITION`, `count_paragraph`, `replay_paragraph`, `symlink_paragraph`, `VAR_SYMLINKED_TOPLEVELS`, `BASE_VAR_SYMLINKS`. The script generator is rewritten | 150 out, similar in |
| `core/src/baseline.rs` | `RHEL_BOOTC_MIN` and the RHEL clamp in `resolve_from_os_release` | 20 |
| Tests | `ownership_contract_test.rs` (2,079 lines) and `ownership_support` (1,166) largely rewritten; `landing2_render_unchanged.rs` (359) has served its landing and goes; `unit_plan_test.rs` guarded cases and `selinux_block_shell_test.rs` text expectations change | several thousand lines |

**Comes:** `BaseRelease`, `BaseAccounts`, `BasePath`, `AccountCreator` and the extraction steps (about 200 lines with tests); `AccountPlan`, `DirectoryPlan`, `FileLine` and their render; `verify-base.sh` and the sysusers file generators, staged in both export paths.

## 9. Earlier decisions this supersedes

From `process-docs/specs/implemented/2026-11-25-carried-file-ownership.md`:

| Decision | What it protected | What happens to that risk now |
|---|---|---|
| § 2.2 rule 10 (pin every system account the image creates for carried content at the host's id, mirror it, override unpinned package declarations, stop on a taken id) | A rebuild giving a build-created account a different id, which bootc never remaps | Kept for accounts nothing creates (`00-<name>.conf`). For package-created accounts, accepted under decision 7: the id is dnf's. On the in-place path the host's own `/etc/passwd` holds the account at the host's id |
| 13.6 (stop the build when an account's id is taken in the image by another name) | `useradd` or `systemd-sysusers` quietly giving the account another id | Decided at render from the base's accounts (a FIXME in the sysusers file) and re-checked by `verify-base.sh` for the base actually used |
| 13.8 (accounts block with `useradd` at the host's id before packages; `sysusers.d` mirror after packages; prune names a package or the base declares) | Rebuild renumbering, a lint warning, and duplicate declarations | One static file per account, written only for accounts the base lacks and nothing creates, so it collides with neither. 13.8 rejected "a mirror staged as a fixed file" for exactly those two collisions; gathering the base's accounts and each account's creator removes both |
| 13.10 (override `/etc/sysusers.d/<package file>` pinning an unpinned package declaration) | A deployed host whose `/etc/passwd` lacks the account allocating a different id at boot | Accepted under decision 7. The override was *inferred* redundant on every real run (the base holds the account in `/usr/lib/group`), and on the in-place path the host's `/etc/passwd` holds it |
| 13.5, the build guard half (numeric `chown` with a uid and gid guard for local users) | An id provisioning will use already held by another account in the image | Decided at render and re-checked by `verify-base.sh`. The numeric `chown` itself stays |
| § 5.2 "Directories stay `0755` in the tarball" | Nothing on its own; the ownership block set directory modes | Directories are staged at their final mode |
| § 5.3 sequence (accounts block, directory block, sysusers block, ownership block with guards and link refusal) | As above | Replaced by § 7.3 and § 7.4 |

Also superseded:

- **The directory block** (Mark Russell, 2026-11-27), added after measuring that a deployed host keeps a directory's first-layer metadata. That fact stands for the ostree backend; the block is replaced by decision 13.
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
| `inspectah-var-provisioning-is-dominated-by-stock-directories` | Yes | **Closes.** Applies every filter it lists: build-deleted paths, `/var/cache/**`, and the base's own tmpfiles entries beside the existing package filter (§ 7.9) |
| `inspectah-containerfile-operator-instruction-vocabulary` | Yes | **Changes** item 1 only: build-time failures in the scripts no longer print `FIXME:`. Items 2 to 7 left open |
| `inspectah-systemd-unit-advisory-sentences-read-as-containerfile-comments-with-no-stated-action` | Yes | **Leaves.** Removes one comment it does not cover (the guarded-commands comment) |
| `inspectah-etc-systemd-user-has-no-symlink-rule` | Yes, still unmeasured | **Leaves.** A config-walk exclusion question. The base walk (§ 6.2) will show whether `/etc/systemd/user` holds anything in the base, half its measurement |

## 11. Tests

### 11.1 Output contract

Tests assert on rendered output, never on plan internals. Table-driven where cases share a template.

- **Gate B golden.** The gate B snapshot, upgraded to schema 37 with base facts from a recorded 10.2 extraction, renders a Containerfile whose changed sections are § 7.10's after excerpts, the § 7.2 `verify-base.sh` and the § 7.7 script, compared whole (`insta`).
- **No-guard invariant.** For every fixture, the Containerfile contains no `getent`, no `[ -L`, no `[ -e`, no `awk`, and no `RUN for `. A property test over generated snapshots checks the same.
- **Accounts table.** One row per `AccountPlan` kind: what the Containerfile, `sysusers/`, `verify-base.sh` and the audit report contain. `InBase` and `PackageCreates` render nothing. `CreatorNotInImage` renders a comment per path, no `chown` and no declaration. `Declare` renders `COPY sysusers/` before the `verify-base.sh` lines, the `systemd-sysusers` line, one `00-<name>.conf`, and that file's path in the script's sysusers loop; with `base_holder` the file carries a FIXME naming the holder. `Provisioned` with a numeric `chown` adds one `check_id_is_free` line per id; `Provisioned` named only in a tmpfiles line adds nothing.
- **Ownership table.** Directory matching its package, root-owned: nothing. Directory matching its package, owned by an account: `chown` after the last `COPY`. Directory differing from a package the build installs: `chown` or `chmod` at the end of the install `RUN`, plus the `chown` after the `COPY` when the owner is not root. Directory differing from the base: one comment, staged at the base's mode. Unheld directory, root-owned, `0700`: nothing, staged at `0700`. Unheld directory owned by an account: `install -d` at the end of the install `RUN` and `chown` after the `COPY`. File owned by an account: `chown -h` after the last `COPY`. setuid file: `chmod` after the `chown`.
- **Links.** A carried directory that is a `DirectoryLink` in the base is absent from the staged tree and named in a FIXME; a real directory renders nothing and appears on `verify-base.sh`'s list.
- **`/var`.** A tmpfiles directory the base creates, one under `/var/cache`, one under `/var/lib/dnf`, and `/var/log/rhsm` are absent from `migrated-var.conf`; an application directory stays.
- **Base tag.** `resolve_from_os_release` for RHEL 8.10, 9.4, 9.8, 10.0, 10.2, CentOS Stream 9 and 10, Fedora 40 and 44.
- **Unit state.** A unit whose package is only a dependency renders plain inside the one `systemctl` `RUN`; excluded packages still decline.
- **Base unknown.** A snapshot with no `baseline` renders plain lines, the one "not checked" comment, and no `verify-base.sh`.
- **Both export paths.** The refine export of each fixture equals the CLI tarball's Containerfile, `verify-base.sh`, `sysusers/` and `selinux/` files (the existing export parity test).

### 11.2 Executed scripts

- **`verify-base.sh`** runs under a stub root, as `selinux_block_shell_test.rs` runs the SELinux script under a stub `semanage`: a stub `/etc/os-release`, a stub `getent`, sysusers files, and directories or links at the listed paths. Cases: same release (silent, exit 0); other minor, other major, other distribution (note, exit 0); a listed directory as a link (exit 1, message names it); a sysusers file's id held by another name (exit 1, message names the file); the same file edited to a free id (exit 0); a numeric-chown id held by another name (exit 1); two problems at once (both printed, exit 1).
- **`apply-file-contexts.sh`** keeps today's executed cases under the stub `semanage`, with the new messages.
- **Real base, no build.** `verify-base.sh` and the SELinux block run with `podman run --network none` in `rhel9/rhel-bootc:latest` and `rhel10/rhel-bootc:latest`, as this spec did.
- **Real build and boot.** On RHEL 9.8 and 10.2 VMs after `driftify --profile standard`: scan, build, `bootc container lint`, install with `bootc install to-existing-root`, boot. Check that the image builds with no guard output; that `/etc/sssd` and an `install -d` directory deploy at their planned owner and mode; that a `00-<name>.conf` account deploys at its id with no conflict line in `journalctl -u systemd-sysusers`; and the purpose-built ownership fixture (`appsvc`, `appgrp`, the setuid helper) end to end. Once, the same image installed with `bootc install to-disk --composefs-backend`, to confirm the last-wins row of § 3 on a booted host.

## 12. Documentation and changelog

- **New page, `docs/how-to/update-size-and-rechunking.md`** (proposal E). Covers: why every derived layer is downloaded again on each base update, and that merging `RUN` lines does not change that; what rechunking does; that chunkah is available upstream (`quay.io/coreos/chunkah`) and not supported downstream yet, and that `rpm-ostree compose build-chunked-oci` is the rough downstream equivalent; the builder floor (chunkah's `FROM --after` needs podman 6 or buildah 1.44 or later; RHEL 10.2 ships podman 5.8.2 and RHEL 9 ships 5.8.x); that a fully rechunked image drops the base's own layers, its ostree commit and Red Hat's labels, so the first update after switching downloads everything; the 128-layer limit and bootc 1.9.0; and chunkah issue #127 (rechunking only the layers added since `FROM`). Example stages are written for the reader to adapt, not generated.
- **Changed pages:** the build how-to (`verify-base.sh`, the `sysusers/` directory, the SELinux block), the output-artifacts reference (two new build-context entries), the CLI reference and getting-started (default base tag `:latest`, sample output), the CI integration how-to (pinning a minor with `--base-image`), and a short section on stating an account's id with a `00-<name>.conf` file.
- **CHANGELOG `[Unreleased]`:** `**Breaking:**` snapshot schema 37 records the base image's release, accounts, directories and `/var` tmpfiles entries; re-scan. `**Breaking:**` the default base image is `:latest` for the host's major release. Changed: the Containerfile drops its account, sysusers, directory, link-check and id-guard blocks and checks the base once with `verify-base.sh`. Changed: unit-state commands are written plain. Changed: SELinux settings apply in one `RUN`, and `policycoreutils-python-utils` is installed only when the base lacks it. Changed: `migrated-var.conf` leaves out caches, dnf state and directories the base creates.

## 13. Left to the builder

- Step order inside `extract_baseline` and the exact `find` and `systemd-tmpfiles` invocations, within § 6.2's meanings.
- Whether `parse_rpm_va` keeps directory lines today, and making it do so if not (§ 7.4 reads `U`, `G`, `M` for directories).
- How the account-creator fact is computed, as long as `Unknown` stays the fallback.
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
- **The evidence base is thin.** Two VMs, stock and driftify, plus purpose-built fixtures. Hosts set up long ago, with hardened `/etc` modes or custom accounts under `/opt`, are the ones most likely to need the blocks this removes.
- **More files to read.** A reader now has a Containerfile, two scripts and a `sysusers/` directory where they had one file. Each is shorter and plainer, but the learning-tool use case (decision 6) is served by one file read top to bottom.

**Evidence that would change this design:**

- A booted check showing that two rebuilds of the same package set give a package-created account different ids. That would argue for pinning package accounts too, as a render rule, not a guard.
- A base where `/etc/yum.repos.d`, `/etc/pki`, `/etc/systemd/system` or `/etc/containers/systemd` is a directory link, or a carried directory turns into one across a minor release. That would argue for widening the link check.
- bootc #2384 merging with a line-level `passwd` merge that prefers the image's ids. That would change which ids matter on the in-place path.
- A booted composefs-backend host showing `755` for a directory a later layer changed. That would mean the `chown` after the `COPY` does nothing there either, and the first layer alone decides.
- A real host where a dependency's unit commands often fail the plain `systemctl` line. That would argue for naming such packages on the install line after all.
