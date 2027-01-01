---
title: Output Artifacts
parent: Reference
nav_order: 4
---

# Output Artifacts

Each inspectah command produces a defined set of files. This reference lists
every artifact by command, distinguishing always-written files from
conditional ones.

Source of truth: `crates/pipeline/src/render/mod.rs` (scan),
`crates/refine/src/session.rs` (refine export),
`crates/cli/src/commands/aggregate.rs` aggregate.

---

## `inspectah scan`

### Tarball naming

```
<hostname>-<YYYYMMDD>-<HHMMSS>Z.tar.gz
```

This pattern is schematic: it has placeholders, so there is nothing to
capture. A real name from the sample host is `rhel9-20261104-222606.tar.gz`.

The date and time are UTC, which the `Z` marks. Tarballs from releases
before 0.9.0-beta.8 used the scanning host's local time and no `Z`.

The tarball wraps a single prefix directory with the same name as the stamp.
Naming is produced by `get_output_stamp()` in `render/tarball.rs`.

A scan run with `--no-redaction` adds `-UNREDACTED` to both, before
`.tar.gz`. A path given with `-o` is written as given, and only the prefix
directory is marked. The README, both audit reports and the secrets review
open with a banner after `--no-redaction` or `--preserve`. A tarball with no
marker is no promise that it is clean: `-o` or a rename drops the suffix, a
`--preserve` tarball has only the banner, `--inspect-only` and `--json-only`
JSON has neither, and redaction works by pattern and can miss a secret. See
[How an export is marked](../how-to/customize-output.md#how-an-export-is-marked).

### Tarball rules and limits

`inspectah build`, `inspectah refine` and `inspectah aggregate` read a
tarball by the same rules, and a scan, an aggregate and a refine export
are checked against them as they are written:

- One top directory holds every member, and `inspection-snapshot.json`
  sits directly in it, once.
- No path appears twice.
- A symbolic link is accepted only under `base-links/`, with the target
  the host gave it. A tarball holding a link anywhere else, `unmanaged/`
  included, is refused.
- Hard links, devices, FIFOs and sparse members are refused.
- At most 590.1 MiB (618,790,912 bytes) uncompressed, 10,000 members and
  256 MiB for any one member. A tar long-name or long-link record counts
  as a member.
- macOS metadata is skipped, not refused. Top-level `._*` and `.DS_Store`
  members are skipped by name. Below the top directory a regular `._*`
  member is skipped when its content starts with the AppleDouble marker,
  and a regular `.DS_Store` when it starts with the Finder marker, so a
  tarball repacked with macOS `tar` loads and builds. A host file with
  one of those names and other content is kept.

A tarball that breaks a rule fails with the file name and the problem,
naming the member or the place in the stream when it can. A tarball
with no snapshot names no member, and a limit crossed in the tar headers
is reported before or after a member. `aggregate` stops on an invalid
input, as it does when an input crosses a limit. For an unmanaged
file over 256 MiB, re-scan with `--exclude-path` to leave it out of the
export, and deploy that file another way.

### Always-written artifacts

These files are written by `render_all()` on every scan, regardless of
system state.

| File | In the refine export | Description |
|------|----------------------|-------------|
| `Containerfile` | Yes | Image build definition. COPY lines are derived from the materialized config tree roots. |
| `audit-report.html` | No | HTML audit report (PatternFly). |
| `audit-report.md` | Yes | Findings, recommendations, storage plan, version drift. |
| `secrets-review.md` | Yes | What redaction found, by file and line, for operator review. After `--no-redaction`, the possible secrets left in place. It also names each file in `/etc/credstore/` and `/etc/credstore.encrypted/` that the scan could not read, for you to supply on each machine. It links to [Move a Secret Out of a Config File](../how-to/move-secrets-out.md). It holds no values. |
| `README.md` | No | Summary with build commands and FIXME checklist. |
| `kickstart-suggestion.ks` | No | Deploy-time settings (network, storage, bootloader). |
| `inspection-snapshot.json` | Yes | Full structured snapshot (JSON). Can be re-rendered or imported into refine. |
| `config/` | Yes | Materialized config files to COPY into the image. Always created as a directory; contents are conditional on what the system has. |

### Conditional artifacts

These files or directories are only written when the corresponding data
exists in the snapshot. If a file is missing from your tarball, the scanned
system did not have the relevant configuration.

| File / Directory | Condition | Description |
|------------------|-----------|-------------|
| `config/etc/` | Config files with `include: true` exist | Modified configs, repo files, GPG keys, firewall zones, audit rules, PAM configs, kernel modules, modprobe, dracut conf, sysctl files (`etc/sysctl.conf` and `etc/sysctl.d/*.conf`, copied as the host had them), and custom tuned profiles (`etc/tuned/<profile>/`), each by its own row's include, whatever the active profile row decides. |
| `config/usr/lib/bootc/kargs.d/inspectah-migrated.toml` | An included kernel argument row's value holds no redaction placeholder | Kernel argument drop-in for bootc, a top-level `kargs = [...]` array, built from the snapshot's argument rows in the line's order. Each entry is written in a canonical spelling, so the kernel reads it back as the row's value beside the arguments bootc adds after it: `audit="1` is written `audit=1`. A repeated argument with a redacted occurrence is owed whole: left out, and named in the audit report's Provisioning steps for `bootc install to-disk --karg`. A row whose value cannot be written, such as one holding an unclosed double quote, is excluded, left out whole and counted by the export notices. An excluded row, turned off by its switch in refine's System Tuning section on a single host or a fleet, is written as neither. |
| `config/usr/share/inspectah/crontabs/` | A personal crontab is included and can be carried | One file per user, named for the user and holding the text of the host's `/var/spool/cron/<user>` byte for byte, apart from redacted values. Each is mode `0600`. |
| `config/usr/lib/tmpfiles.d/inspectah-crontabs.conf` | The same | A line that gives `/var/spool/cron` mode `0700`, then one line per crontab that copies it to `/var/spool/cron/<user>` at boot, owned by `root` at mode `0600`, on a machine that has no crontab for that user. The Containerfile's `# === Scheduled Tasks ===` section copies both in, and has a `# FIXME:` line with the reason for each personal crontab that cannot be carried. On an aggregate, a `# Personal crontabs not carried` line names those left out by default because not every host has them. |
| `env-files/` | `non_rpm_software.env_files` has included entries | `.env` files, separated from `config/` because they are high-probability secret carriers. |
| `quadlet/` | `containers.quadlet_units` has included entries | Quadlet unit files for container workloads. One file per unit. |
| `flatpak/flatpak-install.json` | `containers.flatpak_apps` has included entries | JSON manifest of Flatpak apps to install. |
| `flatpak/flatpak-provision.service` | `containers.flatpak_apps` has included entries | Systemd service to provision Flatpak apps on first boot. |
| `drop-ins/` | `units.drop_ins` has included entries | Systemd unit drop-in overrides for units of any kind, and full unit shadows (e.g., `drop-ins/etc/systemd/system/<unit>.d/override.conf`). |
| `subscription/` | `--preserve subscription` used during scan | RHEL subscription material for non-RHEL builds. Contains `entitlement/` (cert/key pairs), `rhsm/ca/` (CA certs), `rhsm/rhsm.conf`, and `redhat.repo`. |
| `inspectah-users.ks` | `users_groups` has included users or custom groups | Kickstart fragment for user/group provisioning. |
| `inspectah-users.toml` | `users_groups` has included users or custom groups | Blueprint TOML fragment for bootc-image-builder user/group provisioning. |
| `language-packages/` | `non_rpm_software.language_packages` has included entries | Manifest files for pip/npm/gem language package environments. |
| `unmanaged/` | `--include-unmanaged` was used and `unmanaged_files` has included entries | Files from `/opt`, `/srv`, `/usr/local` not owned by RPM or language packages. Symlinks are recorded in the snapshot. Those below copied directories travel in `unmanaged-links.tar`, and other eligible image-bound links get Containerfile commands. No symlink member is staged under `unmanaged/`. Findings under `/srv` are bundled here too, but the Containerfile emits no `COPY` for them: it carries a comment block, and `audit-report.md` a note, saying to carry them with your `/var` strategy (restore them into `/var/srv` after deployment, or give them their own mount). |
| `unmanaged-links.tar`, `unmanaged-links.txt` | `--include-unmanaged` was used and a symlink sits below a directory the Containerfile copies whole | The links such a `COPY` would carry, as an uncompressed archive of symlink entries, and a listing of them, one `/<path> -> <target>` per line, ordered by path, with special characters escaped for display. The Containerfile unpacks the archive with `ADD unmanaged-links.tar /`. See [Symlinks under copied directories](../how-to/build-bootc-image.md#symlinks-under-copied-directories). |
| `repoless-packages/` | Repo-less RPMs detected with cached or uploaded `.rpm` files | RPM files for packages with no repository source. Used by `dnf localinstall` in the Containerfile. |
| `compose/` | `containers.compose_files` has included entries with captured content | Each compose file at its host path, for the Containerfile's compose note. A fleet writes the selected version of each path and keeps the others under `aggregate/variants/`. For a file under `/etc` whose versions are the same in Configuration Files, that is the version selected there. |
| `selinux/modules/` | `selinux.custom_modules` has a module the Containerfile loads | One `<name>.cil` file for each hand-built policy module carried into the image, the module's text as the host's policy store held it. The Containerfile copies the directory to `/tmp/selinux-modules/`, installs the files with one `semodule -i` line and deletes the copies. A module the base already holds, one redacted and one that differs across a fleet's hosts are not staged. Two names that differ only in case stop the export with an error naming both. |
| `verify-base.sh` | The snapshot has a `baseline`, that is, the scan read the base image | Script that checks, once, that the base image in `FROM` still has what the Containerfile relies on: the directories it writes into are not links, and each account an id depends on has that id. A different release prints a note and the build goes on. The Containerfile copies it to `/tmp` and runs it at the end of the package install `RUN`. See [Check the base image](../how-to/build-bootc-image.md#check-the-base-image). |
| `sysusers/` | The export declares a system account that nothing in the image creates | One `00-<name>.conf` file per account name, holding its `g` and `u` lines at the source host's ids. The Containerfile copies the directory to `/usr/lib/sysusers.d/` and runs `systemd-sysusers` on the files. An aggregate can add `01-<name>.conf` for a user that shares a group's name. A declared account gets the `systemd-sysusers` default shell, not the source host's. See [Stating an account's id](../how-to/build-bootc-image.md#stating-an-accounts-id). |

### Kernel arguments left out

The kargs.d file never carries an argument the boot loader, installer or
base image sets (`root`, `ro`, `console`, `crashkernel`, `rd.lvm.lv`,
`rd.luks.uuid`, `resume` and the like), nor one whose value names the
source host's hardware, since every host built from the image would
point its initramfs at those devices:

- LVM, LUKS and RAID sets: `rd.lvm.vg`, `rd.luks.name`, `rd.luks.data`,
  `rd.luks.key`, `rd.md.uuid`, `rd.dm.uuid`, `luks.uuid`, `luks.name`,
  `luks.data`, `luks.key`
- the root filesystem and other block devices: `boot`, `rootflags`,
  `rootfstype`, `rootfallback`, `resume_offset`, `rd.zipl`
- storage-network identity: `rd.iscsi.initiator`, `rd.nvmf.hostnqn`,
  `rd.nvmf.hostid`
- the PXE boot interface: `BOOTIF`
- s390 devices: `rd.zfcp`, `rd.dasd`, `rd.znet`, `rd.znet_ifname`,
  `rd.cio_accept`

Pass any of these the target needs at install time with
`bootc install to-disk --karg`. A single host's audit report shows them
in its kernel command line; a fleet's audit report does not, since a
fleet's command line is built from the arguments it carries.

`ip`, `bootdev`, `ifname`, `netroot`, `fcoe`, `rd.nvmf.discover`,
`rd.luks.options` and `rd.luks.allow-discards` are carried: their value
can be an operator's choice (`ip=dhcp`), and on the same hardware a
network boot needs them together. Review them when the image targets
other hardware. Operator choices such as `rd.break` and
`rd.driver.blacklist` are carried too.

### Data under `/var`

inspectah does not plan or carry data under `/var`, except personal
crontabs. A new deployment starts with a `/var` that holds nothing else from
the source host, and image updates do not change `/var` after that, except to
add a crontab for a user who has none. Move application data under `/var`,
such as databases and service state, separately. The README, the HTML report
and the audit report each say so.

The image holds personal crontabs under `/usr`, and a `tmpfiles.d` line copies
each to `/var/spool/cron` at boot.

### Systemd unit state

The Containerfile writes the state changes the scan found under
`# === Systemd Unit State ===`, after the configuration and drop-in `COPY`
lines: a mask, an enabled or disabled unit whose state differs from its preset,
and an enabled local unit whatever its preset. A unit at its preset is recorded
in the snapshot's inventory and gets no command, with the two exceptions named
under Shadowed units below. The commands are one `RUN`, joined by `&&`, in
the order `set-default`, `enable`, `disable`, `mask`. A verb with one unit puts
it on the command's line; a verb with more puts each unit on its own line,
ordered by unit kind and then name. Every `systemctl` line in the Containerfile comes from this one plan. The
rules below decide what a line says. Refine shows the same reason on the unit's
row.

**Commands left out.** An `# Omitted: <unit> (<reason>)` line replaces a
command that would fail or do something the source host did not:

- an `enable` or `disable` of a local or shadowed unit whose unit file is
  excluded, or of a vendor unit with another unit file copied in at its name;
- a `mask` where a unit file is copied in at the same name, since
  `systemctl mask` fails on a regular file;
- any command for a vendor unit, or a package-owned mount, automount or swap
  unit, whose owning package is excluded or not carried and that nothing the
  image installs may need. A local unit has no owning package, and a shadowed
  unit follows its staged file, as below.

**Commands are plain.** A command for a unit that is not left out is written
as `systemctl <verb> -- <unit>`, with no test of the unit file. A package the
source host had is assumed to reach the image: the base image ships it, a
Containerfile install line names it, or dnf installs it because another
package needs it. If dnf does not bring a package, the build fails at the
`systemctl` line that names its unit, and you remove the line or add the
package. When the base image turns weak dependencies off
(`install_weak_deps=False`), a comment above the install `RUN` says that
packages the host had as weak dependencies may not reach the image. No RHEL
base does today.

```dockerfile
RUN systemctl set-default -- multi-user.target \
 && systemctl enable -- \
        httpd.service \
        nginx.service \
 && systemctl disable -- cockpit.socket \
 && systemctl mask -- \
        bluetooth.service \
        kdump.service
```

**Units the image needs.** A `disable` or `mask` of `bootc-*`, `ostree-*` or
`systemd-remount-fs.service`, and a `mask` of `tmp.mount`, are never carried;
a `# FIXME:` says the image needs the unit. An `enable` of any of them is
carried.

**Package updaters.** `dnf-automatic*.timer` and
`packagekit-offline-update.service` are excluded by default, because an
image-based host is updated by a new image. Include one in refine to carry it.

**Local units.** A service, socket, path, timer, target or slice whose file is
only in `/etc/systemd/system/` is a state change when it is enabled, whatever
the presets say, and gets its `enable` when that file is copied, since the
image has the unit only if the export carries it. A disabled local unit gets
no `disable`. A mount, automount or swap unit you wrote gets advisory comments
and never a command. A fleet aggregate leaves the command out when hosts hold
different versions of the file.

**Shadowed units.** A unit whose vendor file you replaced in
`/etc/systemd/system/` is compared with its preset like any vendor unit: it is
a state change when its state differs from its preset. Its `enable` or
`disable` is carried when the shadow file is copied, whether or not its
package is in the image, since the image loads the `/etc` file. A shadow of a unit otherwise at its preset has no
state row and shows on its drop-in row only, with two exceptions. A
preset-enabled shadow that adds `[Install]` links the package's unit does not
make gets an `enable` after its `COPY`, and an `Also=` difference can produce a
state row at the preset.

**How state is read.** The scan does not take `systemctl list-unit-files` at
its word, because it reports `enabled` for any link to a unit. It reads the
links the unit's effective `[Install]` section names, against the links under
`/etc/systemd/system/` and the links packages ship. A unit is enabled when
every named link is present and at least one is under `/etc`, and disabled
when none is under `/etc`. A unit whose `[Install]` section holds an
`UpheldBy=`, a specifier the scan does not expand or a name it does not admit
gets no `enable`, and its links are reported with that reason. A unit with
`Also=` members gets its command only when every member's links on the source
host match what the command does. Otherwise the Containerfile names each member
and the lines to add by hand.

**Template instances.** An instance such as `getty@tty2.service` gets its
`enable` only when the `/etc` configuration the scan identified for it is in
the export as the host had it. The scan identifies the paths that the unit
file and the drop-ins systemd applies to the instance (its own and its
template's) name with `%i` or `%I`, and the file read by `wg-quick@`,
`openvpn-client@` and `openvpn-server@` instances. It does not discover every
file the application reads: an `EnvironmentFile=` or other path with no
specifier, such as `/etc/sysconfig/x`, is not checked.

When an identified file is excluded, was not captured or is not in the
export, an `# Omitted:` line names the file and reason. Include an excluded
file in refine to carry the `enable`; for the other two, put the file in the
image yourself. A file a package owns and you did not change is not in the
export, but the image's package supplies it: add the `enable` by hand. A file
with a redacted secret stays in the export with the secret removed, and
redaction withholds the `enable`: provision the secret on the deployed host and
enable the unit there. An instance that keeps data under `/var` also
gets an `# Advisory:` line, since the image does not carry the data.

### Machine-state files

Files that belong to one machine (keytabs, SSH host keys, private keys,
PKCS#12 archives, RHSM and Insights registration, `/etc/machine-id`, the
hostname, the iSCSI initiator name and similar) are not copied into the
image by default. They are of two kinds:

- **Withheld** files, credentials and registration state such as keytabs,
  SSH host keys, private keys, RHSM and Insights files and
  `/etc/machine-id`, are never copied. The scan does not keep their
  contents at all, except with `--preserve subscription`: it then keeps the
  RHEL entitlement certificates and keys and the RHSM configuration, in
  `inspection-snapshot.json` and under `subscription/`.
- **Carriable** files, such as `/etc/hostname`, the iSCSI initiator name,
  the Salt minion id, the NVMe host ids and `syspurpose.json`, keep their
  content and are excluded by default. Refine can include one, after a
  confirmation for some members (on a single host the iSCSI initiator name
  and the Salt minion id; in a fleet every file that names the machine, and
  any configuration file whose hosts differ), and the export then copies it
  under `config/etc/`. In a fleet, the export copies the selected
  version; a file that names the machine and differs between hosts is
  locked and never copied.

 Keytabs,
private keys and PKCS#12 archives are also recognized by their content
wherever they are, including `--include-unmanaged` files: a keytab by its
header, a PEM private key anywhere in the file, and a DER private key or
PKCS#12 archive by the structure the file opens with. Java JKS and JCEKS
keystores and PuTTY `.ppk` keys are recognized by their first bytes, and
NSS key databases (`key4.db`, legacy `key3.db`) by their key records
anywhere in the file; a database's `-wal`, `-shm` and `-journal` files
go with it, and a `key4.db` companion is withheld when its database is
missing.
A PuTTY key or NSS key database is withheld as a private key, and a Java keystore as a Java keystore, to be supplied at
deploy time; NSS certificate and module databases (`cert9.db`,
`cert8.db`, `secmod.db`) are not withheld. Every
PKCS#12 archive is withheld, a truststore included, because an encrypted
archive hides whether it holds a key, and so is every Java keystore,
because telling a truststore from a keystore means reading every entry.
Each file is listed in the
audit report and the HTML report, in the configuration files section under
**Machine state**, with its reason and what replaces it.

When a file owes a step at provisioning, every export says so:

- the Containerfile has a comment-only `# === Provisioning ===` section
  after the configuration files, one line per step and no paths;
- `audit-report.md`, and the scan's `README.md`, have a
  `## Provisioning steps` section with each step and the paths it covers,
  and `audit-report.html` has the same under Configuration Files;
- the scan prints a `Notice:` line on stderr, and the refine export carries
  the same notice in its warnings.

A snapshot that holds a credential, any file row at a withheld path, or a
row at a carriable path that is not that file's own machine-state row
(an ordinary configuration row, or one naming another member) is refused
when it is loaded or rendered. In a fleet the rows at a carriable path must
also share one disposition and member, with at most the selected one
included. Re-scan the
host to produce one that loads.

### `--inspect-only` mode

When `--inspect-only` is passed, the scan writes only
`inspection-snapshot.json` (to `--output` path or stdout). No tarball, no
rendered artifacts.

---

## `inspectah aggregate`

`inspectah aggregate` merges multiple scan tarballs into a single aggregate-level
snapshot and renders a combined tarball.

### Tarball naming

```
aggregate-<label>-<YYYYMMDD>-<HHMMSS>Z.tar.gz
aggregate-<YYYYMMDD>-<HHMMSS>Z.tar.gz
```

These patterns are schematic: they have placeholders, so there is nothing to
capture. The first is for a directory input, whose name is the label: a real
name is `aggregate-scans-20261104-234031.tar.gz`. The second is for tarball
arguments, which give no label to add. When at least one host was scanned with
`--no-redaction`, `-UNREDACTED` is added before `.tar.gz` and to the top
directory, `--output-dir` included. `--output-file` is written as given.

### Artifacts

`inspectah aggregate` calls `render_all()` on the merged snapshot, producing the
same always-written and conditional artifacts as `inspectah scan` (see
above).

The Containerfile has no aggregate header, so it equals an untouched refine
export's. The aggregate's metadata (host count, baseline image,
provisionality note) is in `audit-report.md`'s summary and in the command's
output. Under image delivery the Containerfile creates
every account the build needs, system accounts and local users and their
groups, in one phase before the packages section: groups with a fixed gid,
then the other groups, then users with a fixed uid, then the rest. A comment
beside each pinned id lists the other ids the hosts gave that account.

Beyond what a scan writes, an aggregate tarball holds:

| Path | Contents |
|---|---|
| `aggregate/unmanaged/<sha256>` | The payload store: one file per unmanaged file version the aggregate offers, read from the input tarballs, named by its SHA-256 and checked against it. The bytes come from the first host, in hostname order, that holds them. |
| `unmanaged/` | Staged from the store: the selected version of each included unmanaged path, with symlinks handled through the links archive or Containerfile instructions. A version no input held is never staged. |
| `repoless-packages/` | The cached RPM of each repo-less package the fleet carries, included or not, read from the input tarballs' `repoless-packages/`, as a scan tarball carries its own. The bytes come from the first host, in hostname order, that holds the file. A package whose RPM no input holds gets no `COPY`; the Containerfile says how to supply it. |

The snapshot and the store hold member content: every host's hostname,
iSCSI initiator name, Salt minion id and NVMe host ids, each host's version
of the other carriable machine-state files, and the unmanaged files and
cached RPMs the member scans shipped. Treat an aggregate tarball, and any refine export of
it, as private fleet inventory.

### `--json-only` mode

When `--json-only` is passed, only the merged `inspection-snapshot.json` is
written (to `--output-file`, `--output-dir`, or stdout). No tarball, no
rendered artifacts.

---

## `inspectah refine` export

The refine UI export of an untouched scan equals the scan tarball, except
for three files only the scan writes. It excludes artifacts that are not part of the approved export
contract.

### Tarball structure

The Export button saves the file under the name the server sends,
`inspectah-<hostname>-refined.tar.gz`. The archive
wraps a single prefix directory named `inspectah-<hostname>-refined/`, for
example `inspectah-rhel9-refined/`. A direct `POST /api/tarball` names the
file `inspectah-<hostname>-refined.tar.gz` instead. When the scan, or any host
of an aggregate, was not redacted, the file and the directory both end in
`-refined-UNREDACTED`.

### Always-written artifacts

| File | Description |
|------|-------------|
| `Containerfile` | Reflects the session's include/exclude decisions. Package groups render as in the preview pane: a group whose definition the scan read completely and whose mandatory and default packages are all installed on the host and included as one `dnf group install` line, with its included optional packages by name, and any other group as its included members. |
| `audit-report.md` | Findings and recommendations. |
| `inspection-snapshot.json` | Projected snapshot reflecting all refinement operations applied. |
| `schema/snapshot.schema.json` | JSON Schema placeholder. Scan writes it too. |

### Conditional artifacts

Same conditions as scan:

| File / Directory | Condition |
|------------------|-----------|
| `subscription/` | The scan was taken with `--preserve subscription`. It holds the same files as the scan tarball's `subscription/`. The Export dialog asks you to acknowledge sensitive data, and `secrets-review.md` names the entitlement key the directory and `inspection-snapshot.json` hold. |
| `config/` | Included config files exist in projected snapshot. |
| `env-files/` | Included env files exist. |
| `quadlet/` | Included quadlet units exist. |
| `flatpak/` | Included flatpak apps exist. |
| `drop-ins/` | Included unit drop-ins exist. |
| `inspectah-users.ks` | Included users or custom groups exist. |
| `inspectah-users.toml` | Included users or custom groups exist. |
| `language-packages/` | Included language package manifests exist. |
| `unmanaged/` | Unmanaged files with `include: true` exist. Carried over from the scan tarball, so it is present only if the scan used `--include-unmanaged`. `/srv` findings are bundled but get no `COPY`, as in scan. For a fleet, staged from the aggregate's payload store instead: the selected version of each included path. |
| `aggregate/unmanaged/` | A fleet export only: the aggregate tarball's payload store, carried unchanged, so a re-opened export can select another version. |
| `unmanaged-links.tar`, `unmanaged-links.txt` | The Containerfile has an `ADD unmanaged-links.tar /` line, written from the export's own decisions. |
| `repoless-packages/` | Repo-less RPMs detected (cached or uploaded). |
| `compose/` | Included compose files exist. |
| `selinux/modules/` | The Containerfile loads a hand-built policy module, as in scan. |
| `verify-base.sh` | The projected snapshot has a `baseline`. |
| `sysusers/` | The export declares a system account that nothing in the image creates, as in scan. |

### RPM-modified config files

An RPM-owned config file that `rpm -Va` reports as changed in content is
included by default on both paths. The change is treated as yours, so the
file is copied into `config/` and the image, the same as the package that
owns it. A config file you did not change is left to the base image and
dnf. The scan tarball's audit report lists the copied files under
"Modified RPM-Owned Files", and an export with no decisions copies the
same files as the scan, among them `ssh/sshd_config` on the sample host.

An RPM-owned config symlink that was re-pointed to `/dev/null`, such as
a package's `/etc/sysctl.d/99-sysctl.conf` link masked by an
administrator, is treated the same way: it is copied as an empty file of
the same name, which masks the file it names just as the link did. A
package symlink re-pointed to any other file is not carried.

`rpm -Va` reports that a file changed, not who changed it. Tools such as
subscription-manager, authselect, or a realm join also rewrite RPM-owned
configs. A file copied into the image also hides later package updates to
it. Review the Configuration Files section in refine and exclude any you
do not want in the image.

An export with no decisions equals the scan tarball it came from, apart
from the three files only the scan writes and a repo-less RPM you
uploaded.

### Excluded from refine export

These scan artifacts are intentionally omitted from the export contract:

- `audit-report.html`
- `README.md`
- `kickstart-suggestion.ks`

The export contract is enforced by an allowlist in `render_refine_export()`
and verified by `export_contract_test.rs`.

---

## Tarball structure diagram

Each listing below is the output of `tar tzf` on a tarball from the
sample host. Each is shortened: the entries under `config/etc/` are
omitted (93 in the scan listing, 104 in the export, 106 in the aggregate).
The entries that remain are printed unchanged, except that a `sysctl/`
directory is removed from each: these tarballs come from an earlier
release, which wrote one, and inspectah no longer does. Sysctl files now
arrive under `config/etc/`, among the omitted entries, so on a current
release those counts include them.

### Scan tarball

This listing is from a scan with `--include-unmanaged`, so `unmanaged/`
appears. A default scan omits that directory. Other conditional
directories from the tables above, such as `env-files/` and
`subscription/`, do not appear because this scan had nothing for them or
was not asked for them.

```
rhel9-20261104-223931/
rhel9-20261104-223931/Containerfile
rhel9-20261104-223931/README.md
rhel9-20261104-223931/audit-report.html
rhel9-20261104-223931/audit-report.md
rhel9-20261104-223931/drop-ins/
rhel9-20261104-223931/drop-ins/etc/
rhel9-20261104-223931/drop-ins/etc/systemd/
rhel9-20261104-223931/drop-ins/etc/systemd/system/
rhel9-20261104-223931/drop-ins/etc/systemd/system/bluetooth.service
rhel9-20261104-223931/drop-ins/etc/systemd/system/httpd.service.d/
rhel9-20261104-223931/drop-ins/etc/systemd/system/httpd.service.d/limits.conf
rhel9-20261104-223931/drop-ins/etc/systemd/system/httpd.service.d/override.conf
rhel9-20261104-223931/drop-ins/etc/systemd/system/kdump.service
rhel9-20261104-223931/drop-ins/etc/systemd/system/sshd.service
rhel9-20261104-223931/inspectah-users.ks
rhel9-20261104-223931/inspectah-users.toml
rhel9-20261104-223931/inspection-snapshot.json
rhel9-20261104-223931/kickstart-suggestion.ks
rhel9-20261104-223931/language-packages/
rhel9-20261104-223931/language-packages/npm/
rhel9-20261104-223931/language-packages/npm/23f9725da273/
rhel9-20261104-223931/language-packages/npm/23f9725da273/package-lock.json
rhel9-20261104-223931/language-packages/npm/23f9725da273/package.json
rhel9-20261104-223931/language-packages/pip/
rhel9-20261104-223931/language-packages/pip/3ee13faaf2c5/
rhel9-20261104-223931/language-packages/pip/3ee13faaf2c5/requirements.txt
rhel9-20261104-223931/language-packages/pip/77fce1b75e7a/
rhel9-20261104-223931/language-packages/pip/77fce1b75e7a/requirements.txt
rhel9-20261104-223931/quadlet/
rhel9-20261104-223931/quadlet/myapp.network
rhel9-20261104-223931/quadlet/redis.container
rhel9-20261104-223931/quadlet/webapp.container
rhel9-20261104-223931/secrets-review.md
rhel9-20261104-223931/unmanaged/
rhel9-20261104-223931/unmanaged/opt/
rhel9-20261104-223931/unmanaged/opt/legacy-app/
rhel9-20261104-223931/unmanaged/opt/legacy-app/requirements.txt
rhel9-20261104-223931/unmanaged/opt/myapp/
rhel9-20261104-223931/unmanaged/opt/myapp/docker-compose.yml
rhel9-20261104-223931/unmanaged/opt/myapp/lib
rhel9-20261104-223931/unmanaged/opt/myapp/requirements.txt
rhel9-20261104-223931/unmanaged/srv/
rhel9-20261104-223931/unmanaged/srv/www/
rhel9-20261104-223931/unmanaged/srv/www/index.html
rhel9-20261104-223931/unmanaged/usr/
rhel9-20261104-223931/unmanaged/usr/local/
rhel9-20261104-223931/unmanaged/usr/local/bin/
rhel9-20261104-223931/unmanaged/usr/local/bin/deploy.sh
rhel9-20261104-223931/unmanaged/usr/local/bin/driftify-probe
rhel9-20261104-223931/unmanaged/usr/local/bin/ng
rhel9-20261104-223931/unmanaged/usr/local/bin/pm2
rhel9-20261104-223931/unmanaged/usr/local/bin/pm2-dev
rhel9-20261104-223931/unmanaged/usr/local/bin/pm2-docker
rhel9-20261104-223931/unmanaged/usr/local/bin/pm2-runtime
rhel9-20261104-223931/unmanaged/usr/local/bin/tsc
```

*Sample output from a RHEL 9.8 test host. Command: `tar tzf
rhel9-20261104-223931.tar.gz`, from `sudo inspectah -y scan
--include-unmanaged`, with one file added under `/srv`.* The listing was
taken before the scan wrote `compose/`: a scan of this host also holds
`compose/opt/myapp/docker-compose.yml`, as the export below does.

### Refine export tarball

The export has a prefix directory. It has no `README.md`,
`audit-report.html` or `kickstart-suggestion.ks`. This export
has no `unmanaged/` because the scan it came from did not use
`--include-unmanaged`.

```
inspectah-rhel9-refined/
inspectah-rhel9-refined/Containerfile
inspectah-rhel9-refined/audit-report.md
inspectah-rhel9-refined/compose/
inspectah-rhel9-refined/compose/opt/
inspectah-rhel9-refined/compose/opt/myapp/
inspectah-rhel9-refined/compose/opt/myapp/docker-compose.yml
inspectah-rhel9-refined/drop-ins/
inspectah-rhel9-refined/drop-ins/etc/
inspectah-rhel9-refined/drop-ins/etc/systemd/
inspectah-rhel9-refined/drop-ins/etc/systemd/system/
inspectah-rhel9-refined/drop-ins/etc/systemd/system/bluetooth.service
inspectah-rhel9-refined/drop-ins/etc/systemd/system/httpd.service.d/
inspectah-rhel9-refined/drop-ins/etc/systemd/system/httpd.service.d/limits.conf
inspectah-rhel9-refined/drop-ins/etc/systemd/system/httpd.service.d/override.conf
inspectah-rhel9-refined/drop-ins/etc/systemd/system/kdump.service
inspectah-rhel9-refined/drop-ins/etc/systemd/system/sshd.service
inspectah-rhel9-refined/inspectah-users.ks
inspectah-rhel9-refined/inspectah-users.toml
inspectah-rhel9-refined/inspection-snapshot.json
inspectah-rhel9-refined/language-packages/
inspectah-rhel9-refined/language-packages/npm/
inspectah-rhel9-refined/language-packages/npm/23f9725da273/
inspectah-rhel9-refined/language-packages/npm/23f9725da273/package-lock.json
inspectah-rhel9-refined/language-packages/npm/23f9725da273/package.json
inspectah-rhel9-refined/language-packages/pip/
inspectah-rhel9-refined/language-packages/pip/3ee13faaf2c5/
inspectah-rhel9-refined/language-packages/pip/3ee13faaf2c5/requirements.txt
inspectah-rhel9-refined/language-packages/pip/77fce1b75e7a/
inspectah-rhel9-refined/language-packages/pip/77fce1b75e7a/requirements.txt
inspectah-rhel9-refined/quadlet/
inspectah-rhel9-refined/quadlet/myapp.network
inspectah-rhel9-refined/quadlet/redis.container
inspectah-rhel9-refined/quadlet/webapp.container
inspectah-rhel9-refined/schema/
inspectah-rhel9-refined/schema/snapshot.schema.json
inspectah-rhel9-refined/secrets-review.md
```

*Sample output from a RHEL 9.8 test host. Command: `tar tzf
export.tar.gz`, where `export.tar.gz` is the refine download for the scan
`rhel9-20261104-222606.tar.gz`.*

### Aggregate tarball

```
aggregate-scans-20261104-234031/
aggregate-scans-20261104-234031/Containerfile
aggregate-scans-20261104-234031/README.md
aggregate-scans-20261104-234031/audit-report.html
aggregate-scans-20261104-234031/audit-report.md
aggregate-scans-20261104-234031/drop-ins/
aggregate-scans-20261104-234031/drop-ins/etc/
aggregate-scans-20261104-234031/drop-ins/etc/systemd/
aggregate-scans-20261104-234031/drop-ins/etc/systemd/system/
aggregate-scans-20261104-234031/drop-ins/etc/systemd/system/bluetooth.service
aggregate-scans-20261104-234031/drop-ins/etc/systemd/system/httpd.service.d/
aggregate-scans-20261104-234031/drop-ins/etc/systemd/system/httpd.service.d/limits.conf
aggregate-scans-20261104-234031/drop-ins/etc/systemd/system/httpd.service.d/override.conf
aggregate-scans-20261104-234031/drop-ins/etc/systemd/system/kdump.service
aggregate-scans-20261104-234031/drop-ins/etc/systemd/system/sshd.service
aggregate-scans-20261104-234031/inspectah-users.ks
aggregate-scans-20261104-234031/inspectah-users.toml
aggregate-scans-20261104-234031/inspection-snapshot.json
aggregate-scans-20261104-234031/kickstart-suggestion.ks
aggregate-scans-20261104-234031/language-packages/
aggregate-scans-20261104-234031/language-packages/npm/
aggregate-scans-20261104-234031/language-packages/npm/23f9725da273/
aggregate-scans-20261104-234031/language-packages/npm/23f9725da273/package-lock.json
aggregate-scans-20261104-234031/language-packages/npm/23f9725da273/package.json
aggregate-scans-20261104-234031/language-packages/pip/
aggregate-scans-20261104-234031/language-packages/pip/3ee13faaf2c5/
aggregate-scans-20261104-234031/language-packages/pip/3ee13faaf2c5/requirements.txt
aggregate-scans-20261104-234031/language-packages/pip/77fce1b75e7a/
aggregate-scans-20261104-234031/language-packages/pip/77fce1b75e7a/requirements.txt
aggregate-scans-20261104-234031/quadlet/
aggregate-scans-20261104-234031/quadlet/myapp.network
aggregate-scans-20261104-234031/quadlet/redis.container
aggregate-scans-20261104-234031/quadlet/webapp.container
aggregate-scans-20261104-234031/schema/
aggregate-scans-20261104-234031/schema/snapshot.schema.json
aggregate-scans-20261104-234031/secrets-review.md
```

*Sample output from a RHEL 9.8 test host. Command: `tar tzf
aggregate-scans-20261104-234031.tar.gz`, from `inspectah aggregate scans/`
over two scans of the sample host.*

An aggregate tarball has the same structure as a scan tarball, plus
`aggregate/unmanaged/` when any input carried unmanaged files. This sample
was recorded before aggregates carried unmanaged files and cached RPMs,
from scans taken without `--include-unmanaged`, so it has neither
`unmanaged/`, the store nor `repoless-packages/`.
