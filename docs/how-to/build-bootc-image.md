---
title: Build a bootc Image from inspectah Output
parent: How-To Guides
nav_order: 6
---

# Build a bootc Image from inspectah Output

After running `inspectah scan` on a host, you have a tarball containing
everything needed to rebuild that system as a bootc container image. If you
triaged the findings in `inspectah refine`, the file you downloaded from it
(`export.tar.gz` in the examples below) builds the same way. The recommended
workflow uses `inspectah build`, which handles extraction, subscription cert
mounting, and `podman build` invocation automatically. A
[manual workflow](#manual-workflow-with-podman-build) is also available.

The command output on this page comes from a RHEL 9.8 aarch64 host with
synthetic drift, building the refine export of its scan.

## Prerequisites

- An `inspectah scan` tarball (for example `hostname-20260312-143000.tar.gz`) or a refine export
- [Podman](https://podman.io/) installed on your build machine
- **RHEL only:** valid subscription certificates (see [RHEL Subscription Cert Handling](#rhel-subscription-cert-handling)). Not needed for Fedora or CentOS Stream.

## Build with `inspectah build` (recommended)

`inspectah build` extracts the tarball, validates its contents, detects
subscription requirements, and runs `podman build` with the correct flags:

```bash
inspectah build export.tar.gz --tag rhel9-refined:v1
```

This handles everything: tarball extraction, archive safety validation,
RHEL subscription cert mounting (when needed), and podman invocation. The
build context is cleaned up automatically on completion. The tag must
include a version (`rhel9-refined:v1`, not `rhel9-refined`); `inspectah build`
refuses a tag without one before it starts podman.

The podman output streams to your terminal. The end of a successful build
looks like this:

```
Lint warning: nonempty-run-tmp: Found content in runtime-only directories (/run, /tmp):
  /run/httpd
  /run/httpd/htcacheclean
  /run/rhsm
  /run/tuned

Lint warning: var-tmpfiles: Found content in /var missing systemd tmpfiles.d entries:
  d /var/lib/dnf 0755 root root - -
  d /var/lib/dnf/repos/epel-21ce1e0cf71f4502 0755 root root - -
  d /var/lib/tuned 0755 root root - -
  d /var/log/tuned 0755 root root - -
  d /var/roothome/.cache 0755 root root - -
  ...and 1359 more
Found non-directory/non-symlink files in /var:
  var/lib/dnf/repos/epel-21ce1e0cf71f4502/countme
  var/lib/rhsm/cache/productid_repo_mapping.json
  var/lib/rhsm/productid.js
  var/lib/rhsm/repo_server_val/redhat.repo
  var/cache/ldconfig/aux-cache
  ...and 826 more

Checks passed: 11
Checks skipped: 1
Warnings: 2
COMMIT rhel9-refined:v1
--> 847a9fc95111
Successfully tagged localhost/rhel9-refined:v1
847a9fc951113875767df1f2d9f8e040f40755bde869fc6e1a140552b491643d
✓ Build succeeded: rhel9-refined:v1
  Digest: sha256:847a9fc951113875767df1f2d9f8e040f40755bde869fc6e1a140552b491643d
```

The `bootc container lint` step at the end of the Containerfile reports a
pass, skip, or warning count. Warnings do not fail the build. Here the lint
passed 11 checks, skipped 1, and printed 2 warnings.

#### Lint warnings to expect

These warnings are expected on an inspectah export and need no change to
the Containerfile:

- **`sysusers`**, naming your local users, when local user delivery is
  Image in refine. The users block writes them to `/etc/passwd` and
  `/etc/group` and never mirrors them in `sysusers.d`, by design; see
  [Known limitations](../reference/known-limitations.md). System accounts
  the export declares are in `sysusers/` and stay in the image, so they do
  not appear here.
- **`var-tmpfiles`** and **`nonempty-run-tmp`**, naming content that
  packages leave under `/var`, `/run` or `/tmp` during the build, such as
  `/var/lib/dnf` or `/run/rhsm`. The `/var` directories inspectah carries
  are `d` lines in `/usr/lib/tmpfiles.d/migrated-var.conf` and are not
  listed.
- **`nonempty-boot`** on RHEL 10.2, naming `efi` and `grub2` under
  `/boot`. The export writes nothing there.

Measured on RHEL 9.8 and RHEL 10.2 builds. A scan of a stock RHEL 10.2
host also says, in the audit report's ownership notice, that `getfacl` is
not installed, so ACLs were not checked. That note comes from the scan,
not the lint: install `acl` on the source host to get the ACL list.

### RHEL subscription handling

`inspectah build` automatically detects whether subscription certificates
are needed:

- **Building on a subscribed RHEL host:** uses the host's ambient
  subscription via RHEL pass-through. No extra flags needed.
- **Building on macOS, Fedora, or CI:** mounts subscription material from
  the tarball's `subscription/` directory. This requires a scan made with
  `--preserve subscription`. A refine export carries `subscription/` when
  the scan used `--preserve subscription`; the Export dialog then asks you
  to acknowledge the sensitive data. For example, to build the scan
  tarball:

```bash
# On the RHEL host: preserve subscription material
sudo inspectah scan --preserve subscription --ack-sensitive

# On your workstation: build with the bundled certs
inspectah build hostname-*.tar.gz --tag my-bootc-image:v1
```

### Preview before building

Use `--dry-run` to see the exact podman command without executing it:

```bash
inspectah build export.tar.gz --tag rhel9-refined:v1 --dry-run
```

```
Dry run, would execute:
/usr/bin/podman build -t \
  rhel9-refined:v1 --iidfile /tmp/.tmpLGDd53/.inspectah-iidfile -f Containerfile .
Build context removed: pass --keep-context to keep it and run this command.
```

The command runs from the extracted build context, which a dry run removes
when it finishes. Add `--keep-context` to keep it: the command then starts
with `cd` into the kept directory, so you can run it as printed.

### Keep the build context

By default, the extracted build context is cleaned up after the build. To
keep it for inspection:

```bash
inspectah build export.tar.gz --tag rhel9-refined:v1 --keep-context
```

The extracted directory is written to `~/.cache/inspectah/builds/`, in a
subdirectory named `build-` plus the process ID. `inspectah build` prints
the path on stderr when it finishes: `Build context kept at <path>`.

### Pass flags to podman

Pass additional arguments to `podman build` after `--`:

```bash
inspectah build export.tar.gz --tag rhel9-refined:v1 -- --no-cache --platform linux/arm64
```

## Manual workflow with `podman build`

If you prefer manual control or need to edit the Containerfile before
building, use the manual workflow.

### Extract the tarball

```bash
tar xzf export.tar.gz
cd inspectah-rhel9-refined/
```

A refine export extracts to `inspectah-<hostname>-refined/`. A scan tarball
extracts to `<hostname>-<timestamp>/`, for example
`hostname-20260312-143000/`.

The extracted directory contains:

| Path | Description |
|------|-------------|
| `Containerfile` | The bootc image definition generated by inspectah |
| `config/` | Configuration files to layer into the image |
| `verify-base.sh` | The check the Containerfile runs against the base image. Present when the scan read the base image. See [Check the base image](#check-the-base-image) |
| `sysusers/` | One `sysusers.d` file for each system account the image declares. Present only when the export declares one. See [Stating an account's id](#stating-an-accounts-id) |
| `selinux/` | `modules/`, one CIL file for each policy module the image loads. Present only when the host had hand-built modules to carry |
| `subscription/` | RHEL subscription certificates and config (when the scan used `--preserve subscription`) |
| `audit-report.md` | Storage, drift, and configuration audit |
| `README.md` | Build/deploy commands and FIXME checklist (scan tarball only) |

### Symlinks under copied directories

If the export holds a symlink below a directory the Containerfile copies
whole with `COPY unmanaged/...`, the link is not in that directory of the
export. It is in `unmanaged-links.tar`, beside the Containerfile, which an
`ADD unmanaged-links.tar /` line unpacks after the `COPY` lines.
`unmanaged-links.txt` lists the same links, one `/<path> -> <target>` per
line, ordered by path, with special characters escaped for display, so you
can read them without unpacking the archive.

The archive is there because podman on a Mac reads the build context over
a file share that loses a link whose target does not exist on the Mac,
and gives no error. `ADD` unpacks the archive inside the build, so
`inspectah build` and a manual `podman build` get the same links. Other
eligible image-bound unmanaged symlinks are recreated with `ln -sfn`
lines in the Containerfile. Comments identify links that need manual
handling, and `/srv` links belong to your `/var` strategy.

A tarball you repacked with macOS `tar` builds: `._*` and `.DS_Store`
metadata members are skipped. See
[Tarball rules and limits](../reference/output-artifacts.md#tarball-rules-and-limits).

### Review the Containerfile

Before building, review the generated Containerfile for accuracy:

```bash
cat Containerfile
```

Look for:

- **Base image:** confirm the `FROM` line references the correct bootc base image for your distro. On RHEL the tag is `:latest`, and the comment under `FROM` says which release and digest the export was checked against. See [Check the base image](#check-the-base-image).
- **Package list:** check that `dnf install` lines include the packages you expect. Remove anything unnecessary.
- **FIXME comments:** inspectah flags items that need manual review. Search for `FIXME` and resolve each one before building.
- **Configuration files:** `COPY` lines should reference files present in the `config/` directory.
- **Repo-enabling packages:** a package that enables a repository, such as `epel-release`, installs by name only when the repository that serves it is carried in the export. Otherwise the Containerfile has no install line for it, and a `FIXME` names the repository to re-include or the RPM to upload (see [Handle Repo-less RPMs](repoless-rpms.md)). When the source host had CodeReady Builder enabled, the package, group, module-stream, repo-enabling and disabled-repo `dnf` transactions carry `--enablerepo=<id>` for it, with one comment that says why. When it is repo-less, the scan excludes it by default, so it has no install line unless you include it in refine.
- **SELinux block:** the Containerfile sets the image's SELinux mode with a `sed` when that mode differs from the one the base image is configured with, which covers a source host that was not enforcing and an enforcing host on a permissive or disabled base, then writes the host's SELinux settings that the base image does not already have as plain lines in one `RUN`. Both are described below. `semanage` comes from `policycoreutils-python-utils`. The RHEL 10 base has it. When the scanned base lacks it, as on RHEL 9, the package joins the main `dnf install` line, with a one-line comment, and the SELinux block installs nothing itself.

**SELinux mode.** inspectah teaches the mode and does not copy it. The scan records what decides the mode a host boots with: `SELINUX=` in `/etc/selinux/config`, `selinux=` and `enforcing=` on the kernel command line, and what `getenforce` said. A host that boots enforcing, on a base whose `/etc/selinux/config` sets enforcing, gets nothing about mode, and the image keeps the base's. A host that booted permissive or with SELinux disabled gets an image that boots permissive: a `RUN sed` on `SELINUX=` in `/etc/selinux/config`, on its own line, under a comment that says why. Enforcing is the default on RHEL and Fedora, so the comment explains how to get back to it: run the workload on the image, list its denials with `ausearch -m AVC -ts boot` (from the `audit` package), and fix each with a boolean, a file context or a policy module. The last step depends on the base:

- **Base configured enforcing** (the usual case, and the one assumed when the scan read no baseline): delete the `sed` line and rebuild.
- **Base configured disabled:** deleting the line would give the image the base's disabled mode, so the comment says to change the `sed` line to set `SELINUX=enforcing` and rebuild.
- **Base already configured permissive:** the base already has the mode the image needs, so there is no `sed` line. The comment says to set `SELINUX=enforcing` in `/etc/selinux/config` and rebuild.

A host that already edited its own `/etc/selinux/config`, or set `enforcing=0` itself, keeps its own setting, so check `getenforce` after the reboot.

When every host boots enforcing but the base is configured disabled or permissive, the image does not keep the base's mode: it gets a `sed` that sets `SELINUX=enforcing`, with a one-line comment that names the base's mode.

A host that booted with SELinux disabled gets the same line and one more paragraph. Files written while SELinux was off have no label or a wrong one: `bootc install to-existing-root` labels the ones it finds on the old root filesystem `default_t`, and files on other filesystems, or written after the install, stay unlabeled. `restorecon -RF` fixes both. inspectah never writes `SELINUX=disabled` into an image, because bootc would then store the image's own files without labels and a host could not relabel `/usr`. Relabel the data you bring from that host, under `/var` or restored from backup, while the image runs permissive: `restorecon -RF /var`, or only the restored paths. Touching `/.autorelabel` does not work here, because the root filesystem is read-only. The longer the host ran with SELinux disabled, the more there is to relabel, and returning to enforcing may not be practical.

A fleet follows the same rule: if any host boots permissive or disabled, the image boots permissive, and a comment and the audit report name those hosts. A host whose mode the scan could not read does not count, and the audit report names it. When no host's mode was read, the image keeps the base's mode, with one exception: a base configured disabled still gets the `sed` that sets permissive, under a comment that says the host's mode was not read and the base is disabled. That comment carries no recovery steps, since nothing says the workload needs permissive. A difference that exists only at runtime, such as `setenforce 0` on a host configured enforcing, leaves the image enforcing and gets an audit report row.

The kernel arguments file, `inspectah-migrated.toml`, never carries `selinux=`, `enforcing=` or `autorelabel`: the config line is the one place the mode is set. When the base image's own `kargs.d` sets `selinux=` or `enforcing=`, a comment names them and says they override the config line on every host the image installs, and the audit report has a row. inspectah leaves the base's arguments alone, so check `getenforce` after the reboot there too, and before relabeling on a host that booted disabled. When the kernel command line has `enforcing=` in more than one place, reading differently, the scan cannot say which one the host boots with, because RHEL 9.8's policy loader takes the first and RHEL 10.2's the last. That includes one `enforcing=` argument after another that ends in it, such as `xenforcing=1`, which RHEL 9.8's loader matches first. It records the argument as unknown with a scan warning, and the host's mode comes from its config, then from its running mode. A base whose `/etc/selinux/config` names no mode gets a comment and no `sed`. A host whose policy type is not the base's (`mls` or `minimum` against `targeted`) gets a `FIXME` naming both; its settings are still written and fail the build if the base's policy lacks them.

**Local policy.** The settings follow the order an administrator would write them: modules, booleans, equivalences, file context rules, port labels, then permissive domains. One `COPY` brings in the module files, and one `RUN` holds every command, so the policy is stored once. Each part is written only when the host has something the base lacks:

- **Booleans** are one `setsebool -P` line. A boolean the base already sets to the same value is left out.
- **Equivalences and port labels** are `semanage fcontext -a -e` and `semanage port -a` lines. One the base already holds, same subject and target or same protocol, port and type, is left out. When `/srv` is a link to `/var/srv` on the base and the host has a rule under `/srv`, the Containerfile adds `/var/srv = /srv` so those rules apply there.
- **File context rules** are `semanage fcontext -a` lines, all of the host's, in the host's order. They are never compared against the base, because no RHEL base holds local file context rules. A base that does gets one comment saying which rule wins where two match the same path was not planned, and an audit report row.
- **Policy modules** the host built with `semodule -i` are carried. The export holds each module's CIL in `selinux/modules/<name>.cil`, and the `RUN` loads them with one `semodule -i` line, then deletes the copies. A module that does not fit the target policy fails the build at that line. The text is scrubbed like any carried file: a module whose text redaction changed is not carried, and its comment says `semodule -c -E <name>` on the host writes it. Two modules whose names differ only in case stop the export with an error naming both.
- **Permissive domains** made with `semanage permissive -a` are carried as `semanage permissive -a <type>` lines, last, with a comment saying SELinux logged that domain's denials on the host instead of blocking them and that deleting the line enforces it. They are stored as modules, so a hand-built module with other content that also holds a `typepermissive` is loaded with `semodule -i` instead, and a comment and an audit row name the domains it makes permissive. A `typepermissive` nested inside another statement is flagged as not resolved: inspectah does not evaluate CIL, so read it.

Some cases are written as a comment instead of a line, because the plain line would go wrong without an error:

- A module whose name the base already holds with different text is not carried, since `semodule -i` would replace the base's module.
- A module whose name the base turned off with `semodule -d` is not carried, since it would install turned off.
- A fleet whose hosts hold different text under one module name is not carried, with a `FIXME` naming the hosts on each side.
- An equivalence whose subject the base already maps to another target, such as `/var/srv`, is not added, since it would replace that mapping.
- A file context rule whose path starts with an equivalence subject, such as `/var/srv(/.*)?`, is not added, since it would never apply. The comment says to write it for the same path under `/srv`.

The audit report has a row for each of these, and for each setting left out because the base already has it.

After any `bootc switch` or upgrade, `ostree admin config-diff` lists `selinux/targeted/active/commit_num` as modified, and after an image that changes modules also `active/policy.kern` and `policy/policy.3x`. ostree rebuilds the policy from the merged store each time it deploys, so the host runs the new image's policy and these lines need no action.

Nothing here runs `restorecon`: the settings are written into the image's policy store, and labels are computed from that policy when bootc pulls the image. Data you restore into `/var` keeps the labels it arrived with; run `restorecon -R` on it before starting the services that use it. Here is the start of the section for a permissive host with a hand-built module, a permissive domain, file context rules and a port label:

```
# === Security & Access Control ===
# SELinux mode: the source host booted permissive, so this image does too.
# Enforcing is the default on RHEL and Fedora. Permissive logs what SELinux
# would deny and allows it, so an application that needs a denied access
# keeps working. To return to enforcing, run the workload on this image and
# list its denials with `ausearch -m AVC -ts boot` (audit package).
# Fix each with a boolean, a file
# context or a policy module, then delete the sed line below and rebuild.
# That reaches only hosts that have not edited their own /etc/selinux/config
# or set enforcing=0 themselves, so check getenforce after the reboot.
RUN sed -i 's/^SELINUX=.*/SELINUX=permissive/' /etc/selinux/config
# SELinux settings from the source host that this base does not already
# have, in one RUN: every RUN that changes the policy stores a full copy of
# it. bootc labels the image's files when it pulls the image, so nothing
# here runs restorecon. Data you restore into /var keeps the labels it
# arrived with; run restorecon -R on it.
# /srv is a link to /var/srv on this base; the equivalence makes /srv rules
# apply there.
# rhcd_t ran permissive on the source host: SELinux logged its denials
# instead of blocking them. Delete its line to enforce it.
COPY selinux/modules/ /tmp/selinux-modules/
RUN semodule -i /tmp/selinux-modules/myapp.cil \
 && rm -rf /tmp/selinux-modules \
 && setsebool -P httpd_can_network_connect=on httpd_can_network_relay=on \
 && semanage fcontext -a -e /srv /var/srv \
 && semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?' \
 && semanage port -a -t http_port_t -p tcp 8081 \
 && semanage permissive -a rhcd_t
```

The Containerfile is longer than the block above; this listing shows the SELinux section only. A base image that already holds `rhcd_t` as a permissive domain, as the RHEL 10.2 base does, gets no `semanage permissive` line for it. After the build, `semanage fcontext -l -C` inside the image lists the replayed rule and the equivalence:

```bash
podman run --rm localhost/rhel9-refined:v1 semanage fcontext -l -C
```

```
SELinux fcontext                                   type               Context

/srv/www(/.*)?                                     all files          system_u:object_r:httpd_sys_content_t:s0 

SELinux Local fcontext Equivalence 

/var/srv = /srv
```

**`/var` directories.** The scan records directories under `/var/lib`,
`/var/log` and `/var/cache` and checks whether something in the image will
create each one: a package, a `StateDirectory=`, `CacheDirectory=` or
`LogsDirectory=` unit directive, or a tmpfiles.d fragment the export carries.
A directory is `backed: creator carried by this export` when one does, and the
export adds nothing for it. An `unbacked: provisioned by this export`
directory has no creator, so the export provisions it: a `d` line in
`config/usr/lib/tmpfiles.d/migrated-var.conf`, which the Containerfile copies
to `/usr/lib/tmpfiles.d/`, or, when the scan could not read the directory's
owner and mode, a create-only line in that file (`d <path> :0700 :root :root -`),
never a `RUN mkdir`. The file leaves out everything under `/var/cache` and
`/var/lib/dnf`, and the paths the install `RUN` deletes, because the build
does not keep them. When the scan can neither place the creator nor
rule it out, the directory is `backing unconfirmed`, and the Containerfile
carries a `FIXME` with the `d` line commented out for you to decide:

```
# === /var directory provisioning ===
# /var directories with known ownership/mode provisioned via tmpfiles.d
COPY config/usr/lib/tmpfiles.d/migrated-var.conf /usr/lib/tmpfiles.d/migrated-var.conf
# FIXME: confirm the base image creates /var/lib/myapp; on the host myapp.service created it and no package owns that unit; if the base does not, uncomment the next line
#d /var/lib/myapp 0755 root root -
```

The refine Storage view shows the same outcome for each directory before you
export. See [Review and Refine Findings](review-and-refine.md).

### Check the base image

The `FROM` line names the base image, and the comment under it says what
the Containerfile was checked against:

```
FROM registry.redhat.io/rhel10/rhel-bootc:latest
# Checked against RHEL 10.2 (digest sha256:c31402d782de). latest moves to each
# new RHEL 10 minor release. verify-base.sh, after the packages, stops the
# build if the base no longer has what this file relies on, and notes a
# different release.
```

On RHEL the tag is `:latest` for the host's major release, so a rebuild
picks up each new minor release. A tag pinned to one minor stops getting
updates for anyone without extended update support. To pin one, pass
`--base-image` to the scan (see
[CI Integration](ci-integration.md#pin-a-base-image-minor)); the comment then
leaves out its second sentence. CentOS Stream and Fedora keep their own
tags.

When the scan could not read the base image, the comment says
`Not checked against a base image: the scan could not read one.` and the
export has no `verify-base.sh`.

If you edit `FROM`, or `:latest` moves, the result is yours to judge: the
Containerfile does not defend against hand edits. `verify-base.sh` is the one
exception. The export writes it next to the `Containerfile` whenever the scan
read the base image. The Containerfile copies it to `/tmp`, and the main
`dnf install` `RUN` runs it after the packages and their cleanup, then
removes it. With no packages to install, a `RUN` under `# === Base Image
Check ===` runs it before the directory commands.

It checks only facts that would go wrong without an error if the base
changed. A package dnf cannot find or a unit `systemctl` cannot enable fails
on its own line and needs no check.

- **Directories the build writes into or changes are not links.** If a base
  or a package makes one a symbolic link, a `COPY` replaces the link with a
  plain directory that holds only the copied files, and a `chown`, `chmod`
  or `mkdir` changes whatever the link points to. Neither gives an error.
  The script lists each such directory and its parents up to `/etc`, `/opt`
  or `/usr/local`.
- **Each account an id depends on has that id, and the id belongs to it.**
  This covers every account the export declares in `sysusers/` (the script
  reads their ids from those files), every account a numeric `chown` names,
  and every directory-service account `migrated-var.conf` writes by number.
  It runs only when the export has such an account. An account that is
  absent passes: provisioning or the directory service creates it later.

A different release or another distribution prints a note and the build
goes on. A wrong fact stops the build, and the script lists every problem
it found before it exits. Here is an example, with a link planted at a path
you would not see on a stock base:

```
verify-base.sh: /etc/myapp is a symbolic link in this image, to /var/lib/myapp. Move the export's files under it to the place the link points to, or remove them, then build again.
verify-base.sh: 1 problem(s); see above.
```

An id problem names the account and the id, and says where to change it:
`passwd id 975 belongs to other in this image, but appsvc needs it. Pick a
free id in sysusers/00-appsvc.conf, then build again.` or `appsvc has passwd
id 980 in this image, not 975.` The script is a head start, not a guarantee.
Edit or delete any check.

### Ownership and accounts

The export keeps each carried file's owner, group and mode. The Containerfile
writes it with plain lines, in this order, each under its own `# === ... ===`
heading. A section appears only when it has something to do.

1. **System Accounts**, before any package is installed, only when nothing in
   the image creates an account that a carried file or `tmpfiles.d` line
   names. Each account is declared in its own file under `sysusers/`, at the
   source host's id, so a package cannot take that id first. The block copies
   the directory to `/usr/lib/sysusers.d/` and runs `systemd-sysusers` on
   those files:

   ```
   # === System Accounts ===
   # appsvc and appgrp own files this image carries, and nothing creates them.
   # Each is declared in its own file under sysusers/, at the source host's
   # ids; change an id there if your data uses another.
   COPY sysusers/ /usr/lib/sysusers.d/
   RUN systemd-sysusers /usr/lib/sysusers.d/00-appgrp.conf /usr/lib/sysusers.d/00-appsvc.conf
   ```

   An account the base already holds, or that a package in the image
   creates, is not declared: the base's or the package's id stands.
2. **Directories before an early `COPY`**, rarely. The repository and GPG key
   `COPY` lines run before the packages. A directory one of them creates,
   when its owner and mode are not `root:root 0755`, is made first with
   `install -d` in a `RUN` of its own, parents first. On the RHEL bases the
   repository and key directories are already in the base, so this section
   does not appear unless a key directory sits elsewhere, such as
   `/opt/vendor/keys`.
3. **Packages**, as usual. Three things end the install `RUN`, in this order,
   each only when it has something to do:

   - `systemd-sysusers` on the `sysusers.d` files of accounts that packages
     create, on a base whose rpm does not apply them (see below);
   - the `verify-base.sh` call;
   - the commands for **carried directories**. A deployed bootc host keeps a
     directory's owner and mode from the first image layer that holds it,
     and ignores a later layer's `chown` or `chmod` of it. So a directory
     that nothing in the image creates, and whose metadata is not
     `root:root 0755`, is made here with
     `install -d -o <owner> -g <group> -m <mode>`, parents first. A directory
     a package creates with other metadata gets a `chown` and a `chmod`
     instead. With no packages to install, these lines form a `RUN` under
     `# === Base Image Check ===`.
4. **Ownership**, after the last `COPY` of carried content and after the
   users block, so every account it names exists. `COPY` writes every
   directory and file as `root` and drops special bits, so one `RUN` gives
   each carried directory whose owner is not `root` its owner back, then
   each file its `chown -h` and `chmod`. The `chmod` follows the `chown`,
   because `chown` clears setuid and setgid. On a RHEL 10.2 test host the
   only line is the `chown` of `/etc/sssd`, the one carried directory whose
   owner is not `root`:

   ```
   # === Ownership ===
   # COPY writes every directory and file as root and drops special bits.
   # These get the source host's owner and mode back.
   RUN chown root:sssd /etc/sssd
   ```

   A directory the base image holds is not changed: no line in a derived
   image can change the first layer's owner and mode of it on a bootc host.
   When the source host had other metadata for it, a comment says so, such
   as `/etc/ssh/sshd_config.d is 0700 on the source host and 0755 in the
   base.`
5. **`/var` directory provisioning**: `d` lines naming each directory's
   owner and group in `migrated-var.conf`, because bootc applies `/var`
   content from an image only at install, while a `d` line sets owner and
   mode at every boot. A directory the scan could not read gets a
   create-only line.

**Packages that create accounts.** When a package creates an account, the
export does not declare it: dnf allocates its id, and the export names the
account in a `chown` by name. Where that package does not reach the image
(it is excluded, not carried, or not in the target), nothing declares the
account, the carried files stay `root:root`, and a comment says so:

```
# /etc/appsvc/app.conf: owned by appsvc on the source host; appsvc comes from
# appsvc-server, which this image does not install.
```

On a base whose rpm is older than 4.19, which includes RHEL 9, rpm does not
apply a package's `sysusers.d` file at install, so the account would not
exist until boot and the `chown` after the last `COPY` would fail. The
generated Containerfile runs `systemd-sysusers` on those package files: at
the end of the package install `RUN`, before its cleanup, or at the head of
the `RUN` under `# === Base Image Check ===` when nothing is installed:

```
    && systemd-sysusers /usr/lib/sysusers.d/appsvc.conf
```

On RHEL 10 and other rpm 4.19 bases the line is not written.

An owner the image cannot create, or a mode the scan could not read, falls
back to `root` and a narrow mode. The "Carried File Ownership" section of
`audit-report.md` names each case; the Containerfile carries only counts. A
file owned by a local user that Kickstart or the blueprint creates is owned
by number. `verify-base.sh` checks that number against the image.

### Stating an account's id

The ids in `sysusers/` are the source host's. Change one when your data uses
another. Each account has its own file, named `00-<name>.conf`, and the
comment at the top of each file says what the file is for:

```
# appsvc owns files this image carries, and nothing creates it.
# The id is the source host's. Change it here if your data uses another.
u appsvc 975:appgrp "appsvc" /var/lib/appsvc
```

The `u` line's `975:appgrp` is the user id and the primary group. The group
has its own file, `00-appgrp.conf`, with `g appgrp 970`. A user and a group of
the same name share one file, the `g` line first. In an aggregate, a user that
shares a group's name goes in `01-<name>.conf`, so the group's file is
applied first.

Edit the id in that one file. `verify-base.sh` reads declared ids from
`sysusers/` too, so the Containerfile needs no change. A declared account
gets the `systemd-sysusers` default shell, `/usr/sbin/nologin` for a nonzero
id, not the shell the source host gave it. The files stay in the image, so a
host whose `/etc/passwd` lacks the account has it recreated at boot.

**An account a package creates.** The export does not state an id for it.
To pin one, add `sysusers/00-<name>.conf` with the id you want, and add that
file to the `systemd-sysusers` line of the System Accounts section. When the
export declared no account, it has no `sysusers/` directory or System
Accounts section, so create the directory and write both lines yourself,
before the package that creates the account:

```
COPY sysusers/ /usr/lib/sysusers.d/
RUN systemd-sysusers /usr/lib/sysusers.d/00-appsvc.conf
```

The file runs before dnf, and the package finds the account present. On a
base whose rpm does not apply package `sysusers.d` files, the install `RUN`
runs `systemd-sysusers` on the package's own file afterward: the account
exists, so that call changes nothing. The earlier file wins, so
`systemd-sysusers` logs a conflict line at boot for the package's own line.
That line is cosmetic.

This works only for accounts the image creates. A sysusers file cannot
renumber an account the base already holds: `systemd-sysusers` keeps what is
there without an error, and `verify-base.sh` stops the build when an id it
checks belongs to another account.

### Limitations

These cases are cut to the simplest safe option. None adds anything to the
Containerfile in the common case.

- **A user whose primary group only a package creates** is not declared. The
  declarations run before the packages, so that group does not exist yet.
  Its files are copied `root:root` with a comment. Declare the user in a
  `sysusers.d` file after that package if the image needs it.
- **A directory its owner cannot read or search**, for example mode `0300`,
  is staged at that mode with no temporary widening. An export from an
  account that cannot traverse it stops with an error naming it. Exporting as
  root reads it. Whether a rootless `podman build` reads it is not measured.
- **An account a package creates, named by a directory command before an
  early `COPY`,** does not exist yet when the build installs that package or
  applies its `sysusers.d` file. That command writes `root`, so a deployed
  ostree host keeps `root` for that directory. The `chown` after the last
  `COPY` restores the owner for podman and the composefs backend.

**The build stops when an id is taken.** The check that stops it is
`verify-base.sh`, and the fix differs.

- For a **declared** account, such as `appsvc`, the message names the
  `sysusers/` file. The base images use ids 978 to 999 for their own accounts
  (measured on RHEL 9.8 and 10.2; gid 985 is `systemd-coredump` on 9.8 and
  `yggdrasil` on 10.2), so a host system account in that range is the likely
  cause. Pick a free id in the file.
- For an account the export owns files by number, such as one Kickstart or
  the blueprint creates, or a directory-service account, the message names
  the Containerfile's `chown` lines and the provisioning source: the id has
  to change in all of them, or on the source host.

To find what holds an id, run
`podman run --rm <base image> getent passwd 985` (or `getent group`).

### Build the image

Run `podman build` from the extracted output directory:

```bash
podman build -f Containerfile -t my-bootc-image:latest .
```

This works directly for Fedora and CentOS Stream images, whose packages are
available from public repositories.

**For RHEL images**, mount subscription certificates into the build so `dnf`
can access Red Hat's package repositories. `podman build` requires an
absolute host path for each `-v` mount, so use `$(pwd)` or a full path:

```bash
podman build \
  -f Containerfile \
  -t my-bootc-image:latest \
  -v "$(pwd)/subscription/entitlement:/etc/pki/entitlement:ro" \
  -v "$(pwd)/subscription/rhsm:/etc/rhsm:ro" \
  .
```

A relative path such as `./subscription/entitlement` fails before the build
starts:

```
Error: validating volumes: invalid host path, must be an absolute path "./subscription/entitlement"
```

Build output streams to your terminal. A successful build ends with the
`Successfully tagged` line and the image ID.

### Force rebuild without cache

To rebuild from scratch, ignoring cached layers:

```bash
podman build --no-cache -f Containerfile -t my-bootc-image:latest .
```

## RHEL Subscription Cert Handling

Building a RHEL-based bootc image requires valid subscription certificates so
that `dnf install` can access Red Hat's package repositories during the build.

### Where certificates come from

When you scan a RHEL host with `--preserve subscription`, inspectah collects
subscription material and stores it in the tarball under `subscription/`.
The layout is illustrative: the entitlement file names carry a serial number
that differs on every host, and `123` stands in for it.

```
subscription/
├── entitlement/          # Cert/key pairs (e.g., 123.pem, 123-key.pem)
├── rhsm/
│   ├── ca/               # CA certificates (redhat-uep.pem, redhat-entitlement-authority.pem)
│   └── rhsm.conf         # RHSM configuration
└── redhat.repo           # Red Hat repo definition
```

These are the same certificates found on the host at:

- `/etc/pki/entitlement/*.pem`: entitlement certificate and key pairs
- `/etc/rhsm/ca/`: CA certificates
- `/etc/rhsm/rhsm.conf`: subscription manager configuration
- `/etc/yum.repos.d/redhat.repo`: Red Hat repository definition

Without `--preserve subscription`, subscription material is not collected.

### Using `inspectah build` (recommended)

`inspectah build` handles subscription cert mounting automatically. It detects
whether the build host has an ambient RHEL subscription and either uses
pass-through or mounts the tarball's bundled certs:

```bash
inspectah build export.tar.gz --tag rhel9-refined:v1
```

No manual `-v` flags needed.

### Manual cert mounting

If using the manual `podman build` workflow, mount the subscription
directories as read-only bind mounts, with absolute host paths:

```bash
podman build \
  -f Containerfile \
  -t my-bootc-image:latest \
  -v "$(pwd)/subscription/entitlement:/etc/pki/entitlement:ro" \
  -v "$(pwd)/subscription/rhsm:/etc/rhsm:ro" \
  .
```

### Building on a RHEL host

If you're building directly on a subscribed RHEL system, podman can use the
host's live certificates via RHEL pass-through. `inspectah build` detects
this automatically. For manual builds, mount the host's certificates:

```bash
podman build \
  -f Containerfile \
  -t my-bootc-image:latest \
  -v /etc/pki/entitlement:/etc/pki/entitlement:ro \
  -v /etc/rhsm:/etc/rhsm:ro \
  .
```

### Building RHEL images on non-RHEL hosts

You can build RHEL bootc images on macOS (via Podman Desktop), Fedora, or any
Linux with podman, as long as you have valid RHEL subscription certs.

The workflow:

1. Run `inspectah scan --preserve subscription --ack-sensitive` on the RHEL host
2. Copy the tarball to your workstation
3. Build with `inspectah build` or extract and mount the bundled certs manually

If you extracted the tarball and lost the bundled certs, copy them from the
source RHEL host. This block is illustrative: `rhel-host` is a placeholder for
your own host.

```bash
scp root@rhel-host:/etc/pki/entitlement/*.pem ./subscription/entitlement/
scp -r root@rhel-host:/etc/rhsm ./subscription/rhsm/
```

### Checking certificate expiry

RHEL subscription certificates expire. `inspectah build` checks expiry
automatically and warns when certificates are expired or expiring within
14 days.

For manual checks, name the certificate file, not the `*.pem` glob. The glob
also matches the `-key.pem` file next to each certificate, and `openssl x509`
fails with `x509: Extra option` when it gets two files. The file name is the
entitlement serial from your host; `123.pem` is a placeholder, so this block is
illustrative:

```bash
openssl x509 -enddate -noout -in subscription/entitlement/123.pem
```

If certificates are expired, re-register the source host with
`subscription-manager` and re-run `inspectah scan --preserve subscription`
to get fresh certs.

### Fedora and CentOS Stream

For Fedora and CentOS Stream images, no subscription certificates are
needed. Run `inspectah build` or `podman build` without subscription flags:

```bash
inspectah build export.tar.gz --tag rhel9-refined:v1
```

## Cross-Architecture Builds

To build for a different architecture than your host, use `--platform`. This
example builds for x86_64 from an aarch64 host. It was not run for this page,
because the build host was aarch64 and the emulation package was not installed.

```bash
podman build \
  --platform linux/amd64 \
  -f Containerfile \
  -t my-bootc-image:amd64 \
  .
```

Common platform values:

| Platform | Use case |
|----------|----------|
| `linux/amd64` | Standard x86_64 servers and cloud instances |
| `linux/arm64` | ARM servers, AWS Graviton, Apple Silicon VMs |

Cross-architecture builds require QEMU user-mode emulation. On Fedora/RHEL:

```bash
sudo dnf install qemu-user-static
```

On macOS with Podman Desktop, QEMU emulation is included automatically.

## Push to a Registry

After building, tag and push the image to your container registry. The
registry name is a placeholder, and pushing publishes an image, so this block
is illustrative:

```bash
# Log in to your registry
podman login registry.example.com

# Tag the image for your registry
podman tag my-bootc-image:latest registry.example.com/my-bootc-image:v1.0

# Push to the registry
podman push registry.example.com/my-bootc-image:v1.0
```

**For RHEL users:** authenticate with your Red Hat account to push to
Red Hat's registry:

```bash
podman login registry.redhat.io
```

## Troubleshooting

### dnf errors during build ("repository not found")

If building a RHEL-based image, subscription certificates may be missing or
expired. Check:

1. Is the Containerfile using a RHEL base image (`FROM registry.redhat.io/...`)?
   If so, you need subscription certs mounted.
2. Did you pass the `-v` flags to mount `entitlement/` and `rhsm/`, with absolute host paths?
3. Are the certificates still valid? Run `openssl x509 -enddate -noout -in subscription/entitlement/123.pem`, naming your certificate file.

Fix: Mount valid certificates as shown in [RHEL Subscription Cert Handling](#rhel-subscription-cert-handling).

For Fedora and CentOS Stream images, this error typically means the base
image's repository configuration is incorrect or network access is blocked.

### "unauthorized" pulling the base image

RHEL base images require registry authentication:

```bash
podman login registry.redhat.io
```

Use your Red Hat account credentials (the same as [access.redhat.com](https://access.redhat.com)).

Fedora and CentOS Stream base images are on public registries and do not
require authentication.

### Registry push fails ("not logged in")

Log in to the target registry before pushing:

```bash
podman login registry.example.com
```

### Missing packages in the built image

Review the generated Containerfile. inspectah captures the package list from
the source system, but some packages may not be available in the target base
image's repositories. Check `FIXME` comments in the Containerfile for flagged
items.

### Build context too large or slow

If the extracted output directory is large, podman sends the full context to
the build daemon. Use a `.containerignore` file to exclude unnecessary files.
This file is one you create, so the block is illustrative:

```
audit-report.md
README.md
*.tar.gz
```

## Next Steps

After building your bootc image:

1. **Test the image**: use [bootc-image-builder](https://github.com/containers/bootc-image-builder) to create a VM or ISO, or deploy directly to bare metal with `bootc switch`.
2. **Review the audit report**: `audit-report.md` in the tarball documents storage requirements, version drift, and configuration decisions.
3. **Check the README**: `README.md` in a scan tarball includes a FIXME checklist for manual review items. A refine export has no `README.md`.
