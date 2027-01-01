---
title: Inspector Coverage
parent: Reference
nav_order: 5
---

# Inspector Coverage

Inspectors are the data-collection modules that populate snapshot sections.
Each inspector implements the `Inspector` trait and runs during the scan phase.
There are twelve: eleven always run, and the Subscription inspector runs only
when you pass `--preserve subscription` (or `--preserve all`).

**Source:** `crates/collect/src/inspectors/`
{: .text-grey-dk-000 }

## Execution model

Inspectors run in two waves:

1. **Wave 1** runs the RPM inspector and the Subscription inspector (when enabled) in parallel. The RPM inspector's output (installed packages, file ownership, verification results) is extracted into an `RpmState` struct.
2. **Wave 2** runs the other ten inspectors in parallel. They receive the `RpmState` as read-only context to classify files as RPM-owned or unowned.

If the RPM inspector fails entirely, the Wave 2 inspectors that require RPM state return `InspectorError::Failed`: Config, ScheduledTasks, Selinux, and NonRpm. The rest still run, and the scan is marked incomplete.

After both waves, one cross-inspector pass marks a file that two sections both carry. The section that writes the file to the export keeps the decision, and the other section's entry becomes informational. See [Unit shadows](#unit-shadows).

The modernization advisory catalog (`inspectors/modernization.rs`) is not an inspector. The Config inspector calls it. See [Advisory catalogs](#advisory-catalogs).

## What a scan reads and runs

This section is for security teams who review the scan or see it in the logs of an endpoint security product. A scan runs as root. It reads files itself and also starts the host's own tools, such as `rpm`, `dnf`, `podman`, `systemctl`, and `pip`, `npm` and `gem` where they are installed. A product may still report any of this.

**Programs.** The scan starts no command on a program it finds. In the [scan roots](#nonrpminspector), it reads the first 8 bytes of each file that no package owns, to see whether it is a program, and records the name and path of each one. For this it opens no packaged file, no file in a `/opt/<name>` directory where a package installed a file, and none in a Python virtual environment or in containers storage. Containers storage that you name with `--scan-path` is read, but not when a folder above it is already a scan root: it is then skipped as before. Files that the scan knows by name, such as `package-lock.json`, `.env` files, compose files and the metadata of Python packages, are read in full, also in packaged directories.

**Commands that go through files.** A command here names a directory at most, never a program. No option turns off the first two rows:

| Command | On | Why |
|:--------|:---|:----|
| `rpm -Va` | Every packaged file, those of security agents included | Finds changed configuration. Reads the files in full, and runs the verify scripts that some packages carry |
| `getfacl -R`, `getcap -r` | `/etc`, `/opt`, `/usr/local` | Find access control lists and capabilities. Read attributes, not contents |
| `pip list --path` | The `site-packages` directory of each virtual environment | Lists its packages |
| `find ... -name '*.so'` | Each `site-packages` directory | Looks for compiled extensions by name |
| `test -d`, `ls -1` | The directories of global npm packages | Finds the packages |
| `rpm -qf` | The directory of each global npm package | Asks whether a package owns it |

**Commands in the base image.** The scan starts a container from the base image, without a network, and runs commands in it, such as `nsenter -t 1 ... podman exec inspectah-baseline-<number> find /etc /opt /usr/local ...`. A log on the host shows them with these paths, but they look inside the base image, not at the host's files.

**With `--include-unmanaged`.** The scan also reads files under `/opt`, `/srv` and `/usr/local` that no package owns in full, so that it can keep private keys out of its output. That includes files that a security agent's updater placed in `/opt`, and containers storage below these directories. It starts no command on them. It does not follow links. A FIFO, socket or device is not opened, listed or copied: a warning in the audit report counts them and names up to three. This covers only the listing and copying of unmanaged files: a file the scan looks for by name, such as `.env`, is still opened without this check. A file that is gone or replaced by one of these before it is copied is left out, and the output says so. The scan also leaves out the language environments it has already listed, directories with the pruned names listed under [NonRpmInspector](#nonrpminspector), and excluded paths. For files elsewhere in `/usr` that no package owns, it reads at most the first 8 bytes. `--exclude-path /opt/<name>` keeps this scan from listing the directory or opening its files, but has no effect on the reads and commands above. See [Excluding paths](../how-to/non-rpm-software.md#excluding-paths).

## Inspector reference

### RpmInspector

| | |
|:---|:---|
| **ID** | `Rpm` |
| **Applies to** | `PackageBased`, `RpmOstree` and `Bootc` systems |
| **Snapshot field** | `rpm` (`RpmSection`) |
| **Source** | `inspectors/rpm/` (multi-file module) |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `rpm -qa --queryformat` | Installed package list (NEVRA) |
| `rpm -qa --queryformat '@@%{NAME}\n[%{FILENAMES}\n]'` | Per-package file ownership, grouped by package name (sentinel format) |
| `rpm -Va` | Package verification results (modified files) |
| `dnf repoquery --userinstalled` | Leaf package classification |
| Batched `rpm -q` requires, recommends and supplements, and an `rpm -qa` provides index | Dependency graph for leaf/auto classification. File requirements resolve through the file ownership query above. Falls back to `dnf repoquery --requires --resolve --recursive --installed` when either rpm query fails |
| `dnf repoquery --installed` (`%{name} %{arch} %{from_repo}`) | Source repository of each package, per architecture; falls back to `rpm -qi` |
| `dnf makecache` | Builds the repository metadata cache once, with a 120 s budget, before the repo files are read and before the queries that need it. If it does not finish, those queries are not run, even where an older cache is on disk: the groups, enabled repositories and repository availability are reported as unknown, and the scan warns |
| `dnf -C group list --installed`, `dnf -C group info` | Installed package groups. Installed environments are not groups and are skipped. If the list fails, the groups are unknown and the scan warns |
| `/etc/yum.repos.d/` | Repository configuration files |
| `gpgkey=` paths in those repo files | Imported GPG keys (a file is kept only if one of its lines begins with a PGP public key header; a file that also holds a PGP private key block is refused) |
| `/etc/dnf/modules.d/*.module` | Enabled module streams |
| `/etc/yum/pluginconf.d/versionlock.list`, `/etc/dnf/plugins/versionlock.list` | Version lock entries |
| `dnf -C repolist --enabled` | Enabled repository list (for repo-less detection) |
| `dnf -C repoquery --available` | Availability check for packages recorded against an installer pseudo-repository |
| `find /var/cache/dnf -name *.rpm` | Cached RPM files for repo-less packages |

**dnf and the network.** On a dnf 4 host with the subscription-manager plugin installed (detected by its module, `/usr/lib/python3.*/site-packages/dnf-plugins/subscription-manager.py`, whether or not `/etc/dnf/plugins/subscription-manager.conf` exists; the scan does not read that file), dnf loads that plugin on every call, and the plugin contacts its server before dnf reads anything. The queries that read only the rpmdb (`repoquery --installed`, `--userinstalled`, `--requires --resolve --recursive --installed`, `history list`) therefore run with `--disableplugin=subscription-manager`, so they answer on a host with no network. `makecache` and the metadata queries keep every plugin, so the repositories they read are the ones dnf would use. If `dnf repoquery --installed` still fails, the packages it asked about are recorded with their source repository unknown (`repo_attribution` `lookup_failed`), excluded for review, and never treated as repo-less, and the scan warns. When dnf could not be run at all (exit status 127), the `cause` is `dnf_unavailable` and the advice is to make the dnf command usable before re-scanning; otherwise it is `query_failed` and the advice is to re-scan with repository access.

**Shared ownership query.** The Storage and NonRpm inspectors need the full set of RPM-owned paths, not the per-package grouping. They run `rpm --query --all --qf '[%{FILESTATES} %{FILENAMES}\n]'`, which prints one path per line after its install state, so a path containing a space stays whole. A path recorded under `/lib`, `/lib64`, `/bin` or `/sbin` is also recorded in its `/usr` form so ownership matches on a usrmerged host. The RPM inspector itself still uses the sentinel format above for its grouped result.

**Section fields:** `packages_added`, `base_image_only`, `rpm_va`, `repo_files`, `gpg_keys`, `version_changes`, `leaf_packages`, `auto_packages`, `leaf_dep_tree`, `dep_closures`, `dep_alternatives`, `unresolved_requirements`, `module_streams`, `version_locks`, `installed_groups`, `file_ownership`.

**Repo-less detection** (`inspectors/rpm/repoless.rs`): After the main RPM inventory, packages whose `source_repo` is empty or names a disabled/removed repository are flagged as repo-less. A package that provides repository configuration the export carries, and that an enabled repository serves by name, is repo-enabling instead and leaves the repo-less set. For each remaining repo-less package, the inspector scans `/var/cache/dnf/` for cached `.rpm` files matching the package NEVRA. Matching uses case-insensitive substring comparison between install-time short names (e.g., `AppStream`) and full repo IDs (e.g., `rhel-9-for-aarch64-appstream-rpms`). Cached RPMs are bundled in the tarball under `repoless-packages/`; uncached RPMs are annotated as `MANUAL` for user provision via the refine UI.

---

### ConfigInspector

| | |
|:---|:---|
| **ID** | `Config` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `config` (`ConfigSection`) |
| **Source** | `inspectors/config/` (multi-file module) |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `rpm -Va` results (from RpmState) | RPM-owned files under `/etc` with modified content |
| `/etc/` directory walk | Unowned configuration files |
| `dnf history list --reverse`, then `dnf history info` for up to 100 transactions at a time | Packages removed since install and the `.rpmsave` copies rpm kept for them, to find orphaned config files left behind in `/etc` |
| `/etc/crypto-policies/config` | Active crypto policy |
| `/etc/NetworkManager/system-connections/` | Connection files with `method=auto` (DHCP) are left out of the file list |
| Path classification rules | Category assignment (network, security, auth, etc.) |
| Modernization catalog | Advisory entries for legacy patterns (see [Advisory catalogs](#advisory-catalogs)) |

**Which `/etc` files are Configuration Files entries.** This inspector owns every file under `/etc` that the export carries as configuration, including the ones other inspectors report on. PAM files (`/etc/pam.d/`), audit rules (`/etc/audit/rules.d/`), custom tuned profiles (`/etc/tuned/`), kernel module and modprobe files (`/etc/modules-load.d/`, `/etc/modprobe.d/`), dracut configuration (`/etc/dracut.conf.d/`) and sysctl files (`/etc/sysctl.conf`, `/etc/sysctl.d/`) are Configuration Files entries with a category. The SELinux and Kernel/Boot inspectors do not decide them. The Kernel/Boot inspector reads the sysctl files to explain them, but each `/etc` sysctl file is carried, or not, by its Configuration Files row alone. Loaded kernel modules (`lsmod`) are inventory in the Kernel/Boot section, not a decision.

**Skipped files.** Metadata-only changes to an RPM-owned file are skipped, as are system-generated files that are not RPM-owned (machine identity, `/etc/resolv.conf`, host keys, SELinux policy store files, `/etc/audit/audit.rules.prev`, and similar), and dev artifacts (`.git`, `node_modules`, and similar directories). So is `/etc/containers/networks/systemd-<name>.json`, which podman writes when a quadlet `.network` unit starts: the unit is carried and makes it again. Known limit: a unit with `NetworkName=` writes a file with that name, which is listed like a network made by hand with `podman network create`. Exclude it if the unit is carried. Known limit: only the name is read, so a network that was made by hand and named `systemd-office`, or one whose `.network` unit was removed, is skipped too. Add a `.network` unit for it. `/etc/pki/tls/certs/localhost.crt`, the certificate that `httpd` makes for `mod_ssl` on its first start, is skipped too, and a scan warning and a note above the Machine state list in `refine` say so: its private key is never carried, and `httpd` does not start when it finds the certificate without the key. The image makes a new pair. If you put your own certificate at that path, deliver it together with its key when you deploy a machine. Known limit: when a package other than `sscg` owns that path as its own configuration file and the certificate was renewed since, the file is carried like any changed configuration file, without its key. Exclude it, or deliver the key. A file whose content cannot be captured, because it is over 256 KiB, cannot be read, or is not text, is kept as a `content_not_captured` advisory with no content, so no export copies it into the image. An oversized or permission-denied file also marks the section degraded.

**How the image finds its base's accounts.** The base image keeps most of its accounts in `/usr/lib/passwd` and `/usr/lib/group`, which are read only when the `passwd:` and `group:` lines of `nsswitch.conf` name `altfiles`. A package-mode host's file usually does not. Without `altfiles` the image still builds and passes the lint, but `sshd` does not start. Two exports carry the host's lines:

- **A custom authselect profile**, whose template is `/etc/authselect/custom/<name>/nsswitch.conf`. If `create-profile --symlink-nsswitch` made it a link, the export carries the host's template as a file.
- **An `/etc/nsswitch.conf` that authselect does not manage**, which RHEL 10 carries as it is, for example after `authselect opt-out`. A scan warning names what it lacks, and so does the file's row in `refine` while it is included.

For both, the Containerfile adds `altfiles` after the last source of each line that lacks it, so what the host lists still comes first. The file in the export's `config/` stays as the host had it. For a custom profile named `hardening`:

```
RUN sed -i -E '/^(passwd|group):/s/systemd/systemd altfiles/' /etc/authselect/custom/hardening/nsswitch.conf
RUN authselect select custom/hardening with-faillock --force
```

A `getent` check follows, whether or not the lines needed the edit. It looks up the user and group `bin`, and if either is not found it stops the build and names the file to change. This is the case for a file with no `passwd:` or `group:` line, which inspectah does not add, or with an action such as `[NOTFOUND=return]` before `altfiles`. Add a missing line whole:

```
passwd: files altfiles
group: files altfiles
```

A profile that ships with authselect gets neither, because the base's own copy names `altfiles`.

Known limit: `bin` stands for the other accounts. A base that has no `bin` in those two files stops the build, and a `bin` that comes from another source passes the check. In a template, conditions with `and` or `or`, `{continue if}` and `{stop if}` are not read fully, so the check decides there.

Known limit: on RHEL 9, when authselect does not manage the file, a change made by hand is not carried, and the scan cannot tell that there is one, because `rpm -V` does not show it. Add the file to the image yourself, with `altfiles` on both lines.

**Ostree and bootc.** The code has a branch that diffs `/usr/etc` against `/etc`, but the inspector declares itself applicable to `PackageBased` systems only, so a scan does not reach it.

---

### UnitsInspector

| | |
|:---|:---|
| **ID** | `Units` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `units` (`UnitSection`) |
| **Source** | `inspectors/units/` (`mod.rs`; `resolve.rs` for the unit file each name loads; `install.rs` for its `[Install]` section; `links.rs` for the links and what they mean; `also.rs` for `Also=` members) |

**Unit kinds.** Services, sockets, paths, timers, targets and slices carry their state. A mount, automount or swap unit carries its state when a package owns its unit file under `/usr/lib/systemd/system/`; one the administrator wrote is a mount finding (below) and gets a `systemctl` line only when the export renames it for a mount point under a link into `/var`. Device and scope units are not recorded, though drop-ins for them are. A template carries only a mask. A template instance enabled by a link under `/etc/systemd/system/`, an instance with a unit file of its own, and a masked instance are recorded with their state and carried like any unit; a masked instance is carried as `systemctl mask`. A disabled instance backed only by its template has no link left, so the scan finds it from the presets (the template's `DefaultInstance=` under a bare `enable` rule, or each instance a rule lists) and from the `Also=` of enabled units, and records it as disabled. An instance at its preset has no state change and no line. An instance's `enable` is carried only when every configuration file the scan identified for it under `/etc` is in the export as the host had it (below). An instance of a template inspectah has no table entry for, whose unit file names nothing it reads, is carried on its unit file alone, with a note on its `refine` row.

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `systemctl list-unit-files --no-pager` | Installed units of every kind. Its `enabled` and `disabled` are not used: the state is read from the links. Only when no preset file can be read does the degraded unit inventory record them |
| `/usr/lib/systemd/system-preset/`, `/etc/systemd/system-preset/` (`*.preset`) | Preset rules, to tell an operator change from a vendor default |
| `/etc/systemd/system/<unit>` and `/usr/lib/systemd/system/<unit>` | The unit file the name loads: local, a full shadow of a vendor file, the vendor file, or a mask |
| `[Install]` in the unit file and in the `.conf` drop-ins of `<unit>.d/` and, for an instance, its template's `.d/`, under both directories | The links `systemctl enable` would make, and the units its `Also=` names |
| Links in `*.wants/`, `*.requires/` and `*.upholds/`, and aliases, under `/etc/systemd/system/` | The links the source host has, which decide whether a unit is enabled |
| Links under `/usr/lib/systemd/system/` | The links packages ship, which complete an install and never start one |
| `/etc/systemd/system/default.target` | The default target |
| The rest of systemd's unit search path (`/usr/local/lib/systemd/system/`, `/run/systemd/system/`, `/etc/systemd/system.control/` and others) | Only checked: a unit file or `[Install]` drop-in there that changes what loads refuses the unit with a warning |
| `rpm -qf --queryformat` on `/usr/lib/systemd/system/<unit>` | Owning package of each vendor unit file |
| `/etc/systemd/system/<unit>.d/*.conf` | Drop-in overrides, for a unit of any kind |
| `/etc/systemd/system/<unit>` against `/usr/lib/systemd/system/` | Full unit shadows |
| `Where=` and `Options=` in an administrator's mount, automount or swap unit file | The mount point and whether the unit is `nofail`, for its mount finding |
| The paths holding `%i` or `%I` in an enabled template instance's unit file and drop-ins (any key outside `[Install]`, and `StateDirectory=` under `/var/lib`), and inspectah's table for the templates whose unit file does not name them (`wg-quick@.service`, `openvpn-client@.service`, `openvpn-server@.service`, `dirsrv@.service`) | The configuration under `/etc` the instance reads (`required_config`), and the data under `/var` it keeps, recorded when the path exists on the host (`data_paths`) |

**Enablement is read from the links.** `systemctl list-unit-files` says `enabled` whenever it finds a link to a unit, whoever made it. The inspector reads the unit's effective `[Install]` section instead, as `systemctl enable` reads it (an empty `WantedBy=`, `RequiredBy=` or `Alias=` in a drop-in clears the values before it; type-wide `service.d/` and dash-prefix `a-.service.d/` drop-ins are not read for it), and compares the links it names with the links on the host. A unit is enabled when every link its section names is under `/etc/systemd/system/` or shipped by a package, and at least one is under `/etc`; it is disabled when none is under `/etc`. A link a package ships completes an install and never starts one. A unit with some of its links and not others, or whose `[Install]` names no link, has no state of its own and gets no state change.

**What becomes a state change.** The inspector records operator intent only. A masked unit is always recorded, whichever form the mask takes: a link to `/dev/null` or a zero-length file. A vendor unit, a full shadow, or a package-owned storage unit is recorded when its state differs from its preset; with no matching preset rule there is no evidence of a change, and nothing is recorded. A preset line with a verb the inspector does not read stops the lookup for the units it matches and gives a warning naming the line. A local unit, whose file is only under `/etc/systemd/system/`, is recorded when it is enabled, whatever the presets say, because the image does not have it unless the export carries it; a disabled local unit is not recorded. A unit file a package owns under `/etc/systemd/system/` counts as local, with no owner. Timers follow the same rules as every other kind: a local timer that is enabled, or a vendor timer whose state differs from its preset, is a state change, and the unit row is the timer's one state control. Units at their preset state produce no state change, with two exceptions for a packaged unit enabled under an `enable` preset. When its full shadow or `/etc` drop-ins only add links the package's unit does not make, it is an enabled state change, since the image's package install linked it from the package's `[Install]` and the `enable` after the `COPY` adds the rest. When one of its `Also=` members is not enabled on the host, it is an enabled state change, so that the export can say what enabling it would also do (see Links and `[Install]` below). Every unit with an install state, or a mask, is recorded in the section's `inventory` with its state and preset.

Alias and generated units are dropped silently, and so are static and indirect units, unless a link under `/etc/systemd/system/` names one or it has a file or drop-in directory of its own name there. Runtime-only or invalid states produce a warning. `remote-cryptsetup.target` disabled against its `enable` preset is left alone, since a stock RHEL 9 install leaves it that way. A unit whose file or `[Install]` drop-in sits elsewhere on the search path where it changes what loads (under `/usr/local/lib/systemd/system/` or `/run`, for example), an alias, and a link to a file elsewhere each get a warning naming the path and no state change, whatever the unit's state. A unit file that is not valid UTF-8 keeps its unit, and its `[Install]` section is one the scan cannot rely on (below).

**Units the export never switches off.** A `disable` or `mask` of `bootc-*`, `ostree-*` or `systemd-remount-fs.service`, and a `mask` of `tmp.mount`, are not carried: the Containerfile writes a `# FIXME:` saying why, and refine shows the same reason on the row. An `enable` of any of them is carried. The bootc base image mounts `/tmp` from `tmp.mount`, and without it `/tmp` is read-only.

**Units that update packages in place.** `dnf-automatic*.timer` and `packagekit-offline-update.service` are recorded with their state and excluded by default, since an image-based host is updated by a new image. Include one in `refine` to carry it anyway.

#### Links and `[Install]`

The inspector reports what the links and `[Install]` sections say that a `systemctl` line cannot carry. Each finding is an advisory in the unit state section, comment lines only, and a row with no toggle in `refine`'s single-host Services list:

| Finding | What the advisory gives |
|:--------|:------------------------|
| A link under `/etc/systemd/system/` the unit's `[Install]` does not make: one made by hand, one for a unit with no `[Install]` links, one of a unit with only some of its links, an `.upholds` link, or an alias | Why it is not carried, and the `RUN systemctl add-wants` or `add-requires` line that recreates a `.wants` or `.requires` link, or how to add an `.upholds` link or an alias by hand (for an alias: make the link after the configuration `COPY`, or add `Alias=` in a drop-in and enable the unit after that `COPY`) |
| A link to an instance of `systemd-cryptsetup@.service` or `systemd-fsck@.service`, which names a volume or device of the source host | Why it is not carried, with no command |
| A unit whose `[Install]` holds an `UpheldBy=`, a specifier the scan does not expand (any but `%i`, `%p` and `%N`), or a name it does not admit, or whose unit file or `[Install]` drop-in cannot be read as text | Each of its links with the reason; and, when it has an `[Install]` file under `/etc` or assigns `Also=`, one block saying the image's links can differ from the source host's. The unit gets no `enable` or `disable` then |
| A preset-enabled packaged unit whose `/etc` files drop or replace a link the package's unit makes, or change its `Also=` | One advisory per difference: the `add-wants` or `add-requires` line for a link only the source host has, a `RUN if test -L <path>; then rm -- <path>; fi` line for a link only the package install makes (or, when the export copies a file to that path, a line saying that file replaces the link), and no command for an `Also=` difference |

While the export leaves out the unit file a link needs, its advisory names that file and gives no command. While the export leaves out one of a unit's `[Install]` files, that unit's advisories become one `# Omitted:` line naming the files that are not in the export. A link a package ships under `/usr/lib/systemd/system/` is never reported, and a link whose parent or own name is not a unit name gets a warning.

**`Also=` members.** `systemctl enable` and `disable` also act on every unit a unit's `[Install]` names in `Also=`, and on the units those name. Each state change records those members and what the links say about each. An `enable` or `disable` of a unit with members is carried only when every member's links match what the command does, a member with a row of its own is carried with the same verb, and neither the unit nor a member has an `[Install]` file under `/etc/systemd/system/`, whether or not the export copies it. Otherwise the command is an advisory naming the members that keep it from being carried and, where it can, the lines to add by hand. In a fleet aggregate such a command is always an advisory.

#### The default target

When `/etc/systemd/system/default.target` links to a target with a unit file the scan reads, the export sets it with `RUN systemctl set-default`, as the first command of the unit state section. It is not compared with a preset. It is left out with an `# Omitted:` line when the target is local or a replacement whose file the export excludes, or when the target's package is not in the image. In `refine` it has its own toggle. A link to anything else gives a warning and nothing is set. A fleet aggregate keeps the target most hosts set, and includes it when every host sets a default target.

#### What the export does with each state change

The Containerfile writes the commands in a `# === Systemd Unit State ===` section after the configuration `COPY`, so each command runs after the files it names are in place. The commands are one `RUN`, joined by `&&`: the default target first, then `enable`, `disable` and `mask`, with every unit after `--`. The commands are plain: there is no test that the unit file exists, so if dnf does not install a package the host had, the build fails at the `systemctl` line that names its unit. A unit name is single-quoted only when the shell would otherwise change it, as it would the `\` in an escaped name such as `backup\x2djob.service`:

```dockerfile
# === Systemd Unit State ===
RUN systemctl set-default -- multi-user.target \
 && systemctl enable -- \
        httpd.service \
        cockpit.socket \
 && systemctl mask -- kdump.service
```

A command the export cannot reproduce is left out with a `# Omitted:` line naming the unit and the reason, and `refine` shows the same reason on the unit row:

| Condition | Reason given |
|:----------|:-------------|
| A local unit whose unit file is excluded | its unit file is not in the export |
| A shadowed unit whose shadow is excluded, or a vendor unit with a unit file staged at its name | the `[Install]` section in the image would not be the one recorded on the source host |
| An `enable` or `disable` whose `[Install]` drop-in is excluded, or with an `[Install]` drop-in the export would copy that the scan did not record | the `[Install]` section in the image would not be the one recorded on the source host |
| A template instance's `enable` whose configuration file is excluded, or is not in the export | its configuration is excluded from the export, or is not in the export |
| A template instance's `enable` whose configuration file was not captured | its configuration was not captured |
| A template instance's `enable` whose configuration file holds a value the redaction pass replaced | its configuration holds a redacted value; provision the secret on the deployed host and enable the unit there |
| On a fleet aggregate, a template instance's `enable` whose configuration file has more than one version across hosts | its configuration differs between hosts in the fleet, so the staged copy may not be the one this instance reads |
| A template instance's `enable` when a setting of its unit file or drop-ins names a path for it in a form inspectah cannot read as systemd does, or a drop-in directory or drop-in it reads could not be read | the setting and the file and line it is on, or the file that could not be read, never the setting's value, and that the `enable` is not carried |
| A package-owned mount, automount or swap unit with an administrator's file staged at its name | the export carries an administrator's unit file for it |
| A `mask` where a unit file is staged at the same name (`systemctl mask` fails on a regular file) | the export also carries a unit file at that path |
| A vendor or package-owned storage unit whose package is excluded, not carried, or not in the target image | the package |

A shadowed unit's command depends on its shadow, not on its package; the rules in the table above, and the rule for units the image needs, still apply to it. A mask follows its package like an `enable`: the mask of a vendor unit whose package is excluded, not carried, or not in the target image is left out with the package reason. The rule for units the image needs and the staged-file rule are checked first. A mask with no unit file, or of a unit no package owns, is carried. On a fleet aggregate, a local unit or shadow whose file has more than one version across hosts is left out too: the row may have been recorded from another host's file.

A template instance whose `enable` is carried and that keeps data under `/var` gets one `# Advisory:` line before the `RUN` lines, since the image carries the unit's configuration and not its data. `refine` shows the same sentence on the unit row:

```dockerfile
# Advisory: dirsrv@example.service keeps data under /var/lib/dirsrv/slapd-example. The image does not carry it, and the carried enable may start the unit on first boot. Put the data in place before that boot, or the unit starts without it.
```

A carried instance's `refine` row also notes each configuration file the export stages unredacted, when the scan ran with `--no-redaction`, and each that holds a value the redaction pass flagged and did not change. These notes are not Containerfile lines.

#### Mount findings

A mount, automount or swap unit the administrator wrote is recorded in `mount_findings`: a unit file only under `/etc/systemd/system/`, a full copy over a vendor file, a vendor file no package owns, or a mask with no unit file anywhere. Its unit file stays a Configuration Files entry, carried on that row's own decision. The Containerfile writes an advisory for each finding in the unit state section, as comment lines. inspectah does not enable, disable or mask such a unit, except to enable one it renames for a link into `/var` (below):

```dockerfile
# Advisory: data.mount is enabled on the source host. inspectah does not enable, disable or mask a mount, automount or swap unit the administrator wrote.
#   Its unit file is copied into the image. No enable line is written, but the unit still starts if another unit requires it or names its mount point in RequiresMountsFor=, and it replaces a unit of the same name that the image ships.
#   To carry it, add after the configuration COPY: RUN mkdir -p -- /data
#   To carry it, add after the configuration COPY: RUN systemctl enable -- data.mount
```

The lines that follow the first depend on the finding: whether its unit file is staged; a mount point under `/usr`, one bootc and ostree own (`/`, `/boot`, `/boot/efi`, `/sysroot`, `/var`), one under `/home`, `/mnt`, `/root` or `/srv` that the export did not rename (links into `/var` in the RHEL bootc base image), or one under `/opt` (a directory of the read-only image); a staged `tmp.mount`; a mount or swap whose unit file was read and has no `nofail`, and with no drop-in, which could set it (a unit file that is not text or could not be read gets no `nofail` line); and, for an enabled or masked unit, the lines to add by hand, which are the ones its row in refine gives. A masked finding does not mount, so it gets no mount point or `nofail` line.

A mount point anywhere but under `/boot`, `/var`, `/etc`, `/run`, `/tmp`, `/dev`, `/proc` or `/sys` must exist in the image, since systemd cannot create it on a read-only root, so a `mkdir` line comes before the `enable`. A mount point with a `%` specifier gets no `mkdir` line. When the mount point is a file, as for a bind mount over one file, the `mkdir` line does not fit, since it makes a directory: create an empty file there instead. There are no lines to add for a mount point bootc and ostree own, by the unit's `Where=` or its name; for `tmp.mount`; for an enabled unit whose file is not in the export, or that the advisory says to rename; and for a masked unit whose file is in the export, since `systemctl mask` cannot replace a file. When the export has the file of a unit for a mount point bootc and ostree own, a line says to exclude it, since it can replace the mount the image needs. `Where=` and `Options=` are read by logical line, as systemd reads them, so a line that continues another setting is part of that setting. The mount source (`What=`) is not recorded.

**A mount point under a link into `/var`.** systemd refuses a mount point that passes through a link. On the RHEL bootc base images `/srv` is a link to `var/srv`, so `srv.mount` with `Where=/srv` fails there and `var-srv.mount` with `Where=/var/srv` mounts. When the base image holds a directory at or above a mount unit file's `Where=` as a link into `/var`, the export copies the unit file under the name systemd gives the resolved path, as `systemd-escape --path` writes it, with `Where=` set to that path and every other line as the host had it. Which directories are links, and where they point, comes from the base image itself, read during the scan. The export enables the renamed unit when the source host has it enabled:

```dockerfile
RUN systemctl enable -- var-srv.mount
# Advisory: srv.mount is enabled on the source host. The image enables it as var-srv.mount.
#   /srv is a link to var/srv in the base image, and systemd refuses a mount point that passes through a link, so the unit file is copied into the image as var-srv.mount with Where=/var/srv.
```

A unit that is not enabled on the source host is renamed and gets no enable line. `/srv/data` becomes `var-srv-data.mount`, and `/root/backup` becomes `var-roothome-backup.mount`, since `/root` is a link to `var/roothome`. An automount unit, and a mount unit with an automount of the same name, are not renamed: systemd pairs the two by name, so rename such a pair by hand from the advisory. A renamed unit whose `[Install]` section names other units in `Also=` is not enabled, because `systemctl enable` would enable those units too, and the advisory says so. If the source host also has a unit of the new name, neither file replaces the other: the unit is copied unchanged under its own name, and the advisory says why. Drop-ins for the old name stay under it and do not apply to the renamed unit, which the advisory also says. Other units that name the old unit, in `Requires=` or `After=` for example, are not changed.

When the export cannot be sure the new name is right, it copies the unit unchanged under its own name with the advice to rename it, as above, and a line saying why: a `Where=` with a `%` specifier, which the export does not expand; included copies of the unit file that differ in `Where=` or `Also=`; or an automount pair, as above. If the renamed file would conflict with another file the export stages, such as a file under a directory of the new name, neither is copied, nothing is enabled, and the line names the conflict. A unit file whose `Where=` line continues onto the next line is not renamed either.

#### Unit shadows

A unit file under `/etc/systemd/system/` can change a unit two ways, and the export treats them differently.

| Kind | Detected by | What it means |
|:-----|:------------|:--------------|
| Drop-in | A `.conf` file under `/etc/systemd/system/<unit>.d/` | An override merged on top of the vendor unit. Base image updates to the vendor unit still apply. |
| Full shadow | A non-empty `<unit>` file directly under `/etc/systemd/system/` whose vendor unit exists in `/usr/lib/systemd/system/` | The administrator's file replaces the vendor unit. Base image updates to that unit are silently ignored. |

Both are Service Drop-ins entries. Drop-ins are collected for a unit of any kind, mount, automount, swap and timer units included. Full shadows are collected for every kind except storage units: a full copy of a mount, automount or swap unit is a mount finding. A timer's full shadow is a Service Drop-ins entry like any other. A full shadow is found whether or not the unit also has a state change, so a unit enabled at its preset (for example `sshd.service`) is still reported. A mask is not a shadow: it is a masked state, carried only as `systemctl mask`.

A full shadow that has no state change gets no unit row, in the scan or in `refine`. Its decision is its Service Drop-ins entry, which in `refine` is a row in the Systemd units section and carries the shadow badge and explanation and the include toggle for the file. Excluding that row leaves the file out of the export; the export writes no `systemctl` line for the unit.

**One decision per file.** The same path can appear in Configuration Files (from the `/etc` walk) and in Service Drop-ins. The Service Drop-ins entry owns the decision; in single-host `refine` it is the row in the Systemd units section. The Configuration Files entry for that path is marked informational with the note "controlled in Service Drop-ins", and `refine` refuses to toggle it. This avoids two checkboxes over one file, where one could be on and the other off. Sysctl files need no such handling: the Kernel/Boot inspector records them for its explanation and offers no decision over them.

**Drop-ins with no unit-state row.** A unit with no state change, such as one at its preset state, has no parent unit row. In `refine`, its drop-ins appear in a separate group headed "Other drop-ins", with the note "The units these belong to have no row in this group." Each drop-in row there is the decision for its file.

---

### NetworkInspector

| | |
|:---|:---|
| **ID** | `Network` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `network` (`NetworkSection`) |
| **Source** | `inspectors/network.rs` |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `/etc/NetworkManager/system-connections/` | NetworkManager connection profiles |
| `/etc/sysconfig/network-scripts/` | Legacy ifcfg connection files |
| `/etc/firewalld/zones/`, `/etc/firewalld/direct.xml` | Firewall zones and direct rules |
| `/etc/sysconfig/network-scripts/route-*`, `/etc/iproute2/rt_*` | Static route files and iproute2 routing-table files |
| `ip route`, `ip rule` | Active routes and policy rules |
| `/etc/hosts` | Custom host entries (non-localhost lines) |
| `/etc/environment`, `/etc/profile.d/`, `/etc/dnf/dnf.conf`, `/etc/yum.conf` | Proxy settings |
| `/etc/resolv.conf` | DNS provenance (systemd-resolved, NetworkManager, or hand-edited) |

**ifcfg banner.** When any connection came from `/etc/sysconfig/network-scripts/`, the `refine` Network section shows an info banner at the top: the source host uses ifcfg network scripts, RHEL 9 and later targets use NetworkManager keyfiles by default, ifcfg is deprecated in RHEL 9 and removed in RHEL 10, and network configuration should be planned separately. The banner is informational. ifcfg files are not in the modernization catalog and carry no advisory.

---

### StorageInspector

| | |
|:---|:---|
| **ID** | `Storage` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `storage` (`StorageSection`) |
| **Source** | `inspectors/storage.rs` |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `/etc/fstab` | Persistent mount definitions (required: the inspector fails without it) |
| `findmnt --json` | Active mount points (the section degrades without it) |
| `lvs --reportformat json` | LVM volume configuration (optional) |
| Mount options | Credential reference detection (`credentials=`, inline `password=`) |

#### Data under `/var`

The Storage inspector does not walk `/var`. inspectah does not plan or carry data under `/var`, except personal crontabs: a new deployment starts with a `/var` that holds nothing else from the source host, and image updates do not change `/var` after that, except to add a crontab for a user who has none. Move application data under `/var`, such as databases and service state, separately.

---

### ScheduledTasksInspector

| | |
|:---|:---|
| **ID** | `ScheduledTasks` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `scheduled_tasks` (`ScheduledTaskSection`) |
| **Source** | `inspectors/scheduled.rs` |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `/etc/cron.d/`, `/etc/crontab` | System cron entries. A file crond skips by its name is not listed: one that starts with `.` or `#`, or ends in `~`, `.rpmsave`, `.rpmnew` or `.rpmorig`. |
| `/etc/cron.hourly/`, `/etc/cron.daily/`, `/etc/cron.weekly/`, `/etc/cron.monthly/` | Periodic cron scripts |
| `/var/spool/cron/` | Personal crontabs: type, link count, owner and mode, and the text of each one cron would accept |
| `/etc/passwd` | Which uid may own each personal crontab, and whether its user has a local account |
| `*.timer` files in `/etc/systemd/system/` and `/usr/lib/systemd/system/` | Existing systemd timers (local and vendor), with the paired `.service` file's `ExecStart` |
| `/var/spool/at/` | Pending at jobs |

**Cron jobs stay in cron.** No job is converted to a systemd timer. A cron file under `/etc` is carried by its Configuration Files entry, and its row here is a description. A personal crontab is carried by its own row.

**Personal crontabs are recorded with their text**, byte for byte apart from redacted values, so the export can carry them. The row records a reason instead of the text when the file cannot be carried:

| Reason | When |
|:-------|:-----|
| `not_accepted` | Cron would refuse the file, so the image must not turn it into a valid crontab. It is accepted only as a regular file with one hard link, readable by its owner, with no execute, setuid, setgid or sticky bit and no write bit for group or others. A symlink is refused, although cron follows some. The owner must be root or the user. When `/etc/passwd` does not name the user, as for a directory user, any uid is accepted that the file does not give to another account. If `/etc/passwd` cannot be read, only root is accepted. |
| `unreadable` | The read failed, the file is over 1 MB, or it is not UTF-8. |
| `hosts_differ` | On an aggregate, the hosts have different texts for the user. The texts are compared after redaction, so two that differ only in a redacted password count as the same. |

A crontab is also left out when inspectah does not write the user name into a build file, as with `alice@example.com`. The Containerfile gives the reason for each in a `# FIXME:` line.

**A crontab whose user has no local account** is carried, and refine, the audit reports and the Containerfile say that the scan found none. Cron skips the jobs of a user the host does not have, so the file can be left over from a deleted account. inspectah does not say that it is: it checks `/etc/passwd` only, and the user can come from a directory service such as SSSD. An aggregate does not say it either, since it records no system accounts.

**Timers are described here and controlled elsewhere.** An existing timer's row records its schedule (`OnCalendar=`), its command (`ExecStart=`), its description and where its file is, and has no include toggle. Its state (enabled, disabled or masked) is a row in the Systemd units section, and a local timer's file is a Configuration Files entry, or a Service Drop-ins entry when it is a copy of a vendor timer. At jobs are listed in a `# FIXME:` and never carried, so their rows take no operation.

Scans cron, at and timer command content for secret-like patterns (`password`, `secret`, `token`, `key`, `credential`) and emits redaction hints.

---

### ContainersInspector

| | |
|:---|:---|
| **ID** | `Containers` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `containers` (`ContainerSection`) |
| **Source** | `inspectors/containers.rs` |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `/etc/containers/systemd/`, `/usr/share/containers/systemd/`, `/etc/systemd/system/` | Quadlet unit files (`.container`, `.volume`, `.network`, `.kube`, `.pod`, `.image`, `.build`) |
| `~/.config/containers/systemd/` for each user in `/etc/passwd` with UID 1000 to 59999 | User-level Quadlet files |
| `docker-compose*.yml`, `docker-compose*.yaml`, `compose*.yml`, `compose*.yaml` under `/opt`, `/srv`, `/etc` | Compose file discovery |
| `podman ps --format json`, `podman inspect` | Running container inventory |
| `flatpak list --app --system`, `flatpak remote-list --system` | Installed Flatpak applications and their remotes |

Parses `Image=` directives from `.container` Quadlet files to identify container image references.

**Compose detection:** Discovered compose files are stored in `compose_files` and bundled in the tarball under `compose/`. In the Containerfile, compose stacks are rendered as a reference-only comment block (no COPY or RUN) with a pointer to the bundled files and guidance on Quadlet migration.

---

### NonRpmInspector

| | |
|:---|:---|
| **ID** | `NonRpm` |
| **Applies to** | `PackageBased` systems |
| **Snapshot fields** | `non_rpm_software` (`NonRpmSoftwareSection`), `unmanaged_files` (`UnmanagedFileSection`) |
| **Source** | `inspectors/nonrpm.rs` |

**Scan roots:** `/opt`, `/srv`, `/usr/local`, `/var/www`. Two flags add to them. `--scan-home all|USER,...` adds the home directories of users with UID 1000 through 59999 (`all`) or of the named users, never a home of `/`, and `--scan-path PATH` (repeatable) adds an absolute path that exists. A flag path already under a default root, or under another added root, is not added again. Directories matching `node_modules`, `.git`, `.cache`, `.npm`, `__pycache__`, `.tox`, `.venv`, `.eggs`, `target`, `build`, `dist` and `vendor` are pruned during recursive walks, and so is containers storage: `/var/lib/containers/storage` and each user's `.local/share/containers/storage`.

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `pyvenv.cfg` file walk | Python virtual environment discovery, including whether the venv sets `include-system-site-packages = true` |
| `pip list --path <site-packages> --format=json` | Per-venv pip package inventory |
| `.dist-info/` directory scan | Fallback venv package detection when `pip list` fails, and system-level pip packages under `/usr/lib/python3*/site-packages`, `/usr/lib64/python3*/site-packages` and `/usr/local/lib/python3*/site-packages` |
| `find <site-packages> -name '*.so'` | C extension detection |
| `rpm --query --all --qf '[%{FILESTATES} %{FILENAMES}\n]'` | RPM ownership filtering for system pip packages, system gems and programs, from one list of all packaged files |
| `rpm -qf <path>` | RPM ownership filtering for npm globals |
| `package-lock.json` file walk | npm project discovery (lockfile version 1, 2 and 3 parsing) |
| `package.json` | npm manifest fallback when no lockfile present |
| `npm root -g`, `npm list -g --json`, `<prefix>/<pkg>/package.json` | npm global packages (see below) |
| `Gemfile.lock` file walk | Ruby gem project discovery (specs section parsing) |
| `Gemfile` | Ruby project manifest collection |
| `gem environment gemdir`, `gem list --local --no-details` | System-installed gem detection |
| `.env`, `.env.local` and similar files under the scan roots | Environment variable files (redaction-sensitive) |
| `.git/config` under the scan roots | Git remote URLs |
| The first 8 bytes of each file under the scan roots that no package owns | ELF binary detection |

**Language package detection methods:**

| Method | Ecosystem | Confidence | Description |
|:-------|:----------|:-----------|:------------|
| `python venv` | pip | High or Medium | `pyvenv.cfg` found. High when a `requirements.txt` is collected and RPM state is available, otherwise Medium. Packages come from `pip list`, or from `.dist-info/` directories if that fails. |
| `pip dist-info` | pip | Medium | System-level site-packages. A package whose dist-info directory is in the list of packaged files is filtered out. When that list cannot be read, no package is listed and a warning says so. |
| `npm lockfile` | npm | High | `package-lock.json` found; dependencies parsed from lockfile |
| `npm manifest` | npm | Low | `package.json` found but no lockfile; dependency names extracted, no pinned versions |
| `npm global` | npm | High or Medium | Global packages. High when `npm list -g --json` supplied the list for the prefix `npm root -g` reported, otherwise Medium. |
| `gem lockfile` | gem | High | `Gemfile.lock` found; gems parsed from specs section |
| `gem system` | gem | Medium | System gems via `gem list --local --no-details`, without the default gems that ship with Ruby. A gem whose gemspec is in the list of packaged files is filtered out. When that list cannot be read, no gem is listed and a warning says so. |

Programs are reported as `ELF binary` (High), with their name and path, and git repositories as `git repo`. A program is a file that starts with the ELF magic number, so shared libraries are listed too, and static libraries (`.a`) are not.

**Programs that are not listed.** When a package owns a file anywhere below `/opt/<name>`, no program in that directory is listed. A vendor's updater adds programs there that no package owns. The rule covers the whole of `/opt/<name>`: with a packaged product in `/opt/acme/a`, a program that you installed in `/opt/acme/b` is not listed either. Use `--include-unmanaged` to list such programs. Two cases can leave out more than you expect:

- Directories are compared by identity, not by path. If `/opt/local` is a link to `/usr/local` and a package installed a file through that link, all of `/usr/local` is left out.
- A file that a package lists counts even when it is missing from the host.

Programs in a Python virtual environment are not listed one by one, because the environment has its own entry. Any directory that holds a `pyvenv.cfg` file counts as one.

**npm global packages.** The inspector asks `npm root -g` for the global prefix and also checks `/usr/lib/node_modules` and `/usr/local/lib/node_modules`. For the prefix `npm` reports, it merges `npm list -g --json` with a directory walk of `<prefix>/<pkg>/package.json` (scoped `@scope/pkg` packages included), preferring the `npm list` versions. Other prefixes use the directory walk only. A package whose install path an RPM owns is dropped. Each prefix with remaining packages becomes one `npm global` item.

**Environment badges.** The `refine` language package list marks an environment with `C extensions` when a `.so` file exists in its site-packages, and with `system site-packages` when the venv's `pyvenv.cfg` enables system site-packages, meaning it can import packages the RPM layer provides.

**Confidence rendering:** High-confidence items render as active Containerfile directives. Medium-confidence items render as commented-out directives. Low-confidence items render as advisory comments only.

**Unmanaged file scanning** (`scan_unmanaged_files()`): `--include-unmanaged` catalogs and bundles unmanaged files from `/opt`, `/srv` and `/usr/local`. Files there that RPM does not own, and that no Tier 1 language package environment claims, are cataloged with provenance signals:

| Signal | Source | Description |
|:-------|:-------|:------------|
| Kind | `lstat`, the first 8 bytes, and the file name | ELF binary, script (starts with `#!`), Java archive (`.jar`, `.war`, `.ear`), configuration file (by extension), symlink, or data file |
| Size, last modified | `lstat` | File size and modification time |
| Owner, group, mode | `lstat` | Owning user and group IDs, and permission and special bits, recorded in the snapshot's `ownership` section by path |
| Writable mount | `/proc/mounts` | Whether the file resides on a mount with the `rw` option (longest matching mount point wins) |
| Mutable | `stat -c %Z /etc/machine-id` (fallback: install time of the `filesystem` package) | Whether the file changed after the system was installed |
| Service working dir | `grep -rh WorkingDirectory=` over `/etc/systemd/system` and `/usr/lib/systemd/system` | Whether the path is under a service's `WorkingDirectory` |

Before a file is cataloged, the machine-state read gate checks it: a hard link or other name for a machine-state file, a Kerberos keytab (by its header), a file holding a PEM private key anywhere in it, a DER private key (PKCS#8, encrypted PKCS#8, PKCS#1 RSA including multi-prime, traditional DSA, SEC1 EC) or a PKCS#12 archive (by the ASN.1 structure the file opens with, in DER or any BER encoding OpenSSL reads) is recorded in `unmanaged_files.withheld` and never bundled, with or without `--no-redaction`. A Java JKS or JCEKS keystore or a PuTTY `.ppk` key, by its first bytes, or an NSS key database (`key4.db`, legacy `key3.db`), by its key records anywhere in the file, is withheld the same way, and so are the database's `-wal`, `-shm` and `-journal` files (a `key4.db` companion even when the database is missing), a Java keystore as `java_keystore` and the others as a private key. Every PKCS#12 archive and Java keystore is withheld, a truststore holding only certificates included. NSS certificate and module databases (`cert9.db`, `cert8.db`, `secmod.db`), DER certificates, CRLs and public keys are cataloged as usual.

A `.env`, compose or quadlet file below these roots that is withheld is not in its own section either, so its other settings are not in the export. The key text can still be in a `.env` file or quadlet that links to a withheld file, in a `.env` file inside a language package environment, and, without `--include-unmanaged`, in any of these files. There, a redacted scan replaces the key, and a scan with `--no-redaction` keeps it and lists it in `secrets-review.md`.

Symlinks are detected without following and preserved as tar symlink entries. In the Containerfile, a symlink under a directory that a `COPY` carries arrives with that `COPY`; any other symlink renders as a `RUN ln -sfn` directive.

---

### KernelbootInspector

| | |
|:---|:---|
| **ID** | `KernelBoot` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `kernel_boot` (`KernelBootSection`) |
| **Source** | `inspectors/kernelboot.rs` |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `/proc/cmdline` | Kernel command line (scanned for secret-like parameters) |
| `lsmod` | Currently loaded kernel modules (inventory) |
| `/etc/sysctl.d/`, `/run/sysctl.d/`, `/usr/local/lib/sysctl.d/`, `/usr/lib/sysctl.d/`, `sysctl -a` | The sysctl search path and the running value of every key the files set or exclude. See [Sysctl files](#sysctl-files). |
| `/etc/locale.conf` | Locale |
| `timedatectl show --property=Timezone` | Timezone configuration |
| `tuned-adm active` | Active tuned profile |

This inspector does not read `/etc/modprobe.d/`, `/etc/modules-load.d/`, `/etc/dracut.conf.d/` or `/etc/tuned/`. Those files are Configuration Files entries (see [ConfigInspector](#configinspector)).

#### Sysctl files

The inspector records what the sysctl search path held and what the kernel reports, and resolves the files the way systemd-sysctl does. It decides nothing: sysctl files reach the image only as Configuration Files entries, copied as the host had them.

- **What it reads.** Every `*.conf` entry in the four directories, highest priority first. A file in a higher-priority directory replaces a file of the same name in a lower one. A link to `/dev/null` is a mask and is not read. A link whose final target is under `/etc/` or one of the four directories is read through, and its target is recorded (the link `/etc/sysctl.d/99-sysctl.conf` records `/etc/sysctl.conf`). A link to anywhere else is recorded and not read.
- **How lines are resolved.** Lines follow `sysctl.d(5)`: a leading `-` on an assignment ignores a failure to set the key, and a line `-<key>` with no `=` excludes the key, so a later exclusion cancels an earlier assignment. `net.ipv4.ip_forward` and `net/ipv4/ip_forward` are one key. A glob is reported as written and not expanded.
- **What it records.** The files and their content, and the running value of every key a file assigns or excludes, from `sysctl -a`. Multi-value settings are compared token by token, so a tab in the kernel's output and a space in a file do not count as a difference.
- **When the explanation is unavailable.** A directory that cannot be listed, an entry that cannot be read (a dangling link included, or content over 256 KiB), or a failed `sysctl -a` leaves no sysctl section and marks the inspector degraded with the reason. The files are still carried as Configuration Files.
- **When values are not stated.** A surviving link to a file outside `/etc/` and the sysctl directories, a file whose content redaction changed, or a running value redaction removed means inspectah does not know every input. The reports then name that file or key and state no values or drift for the host.

The audit report, the HTML report and the System Tuning section in `refine` explain the result: values and their source lines, runtime drift, vendor files an `/etc` file replaces, files that are not carried, and lines reported as written.

---

### SelinuxInspector

| | |
|:---|:---|
| **ID** | `Selinux` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `selinux` (`SelinuxSection`) |
| **Source** | `inspectors/selinux.rs` |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `getenforce`, then `/sys/fs/selinux/enforce` | SELinux mode (enforcing/permissive/disabled) |
| `/etc/selinux/config` | Policy type (`SELINUXTYPE`, default `targeted`) |
| `/etc/selinux/semanage.conf` | Policy store root (`store-root`, default `/var/lib/selinux`), read as libsemanage reads it: a quoted value loses its quotes, and the last assignment wins |
| `<store-root>/<type>/active/modules/<priority>` | Locally installed policy modules: every priority except 100 (base policy) and 200 (installed by packages), less `extra_varrun` and `extra_binsbin` at 400, which selinux-policy generates there |
| `<store-root>/<type>/active/modules/disabled` | Modules turned off with `semodule -d`, base and custom alike; a disabled custom module is not listed as an active one |
| `<store-root>/<type>/active/booleans.local`, then `semanage boolean -l -C` | Booleans set persistently (`setsebool -P`); a runtime-only change is not collected, because the host itself loses it at reboot |
| `/etc/selinux/<type>/contexts/files/file_contexts.local` and `file_contexts.subs` | Custom file context rules, in the order the policy resolves them |
| `semanage fcontext -l -C` | File context rules, only when neither file above is readable |
| `semanage port -l -C` | Custom port label assignments |
| `/proc/sys/crypto/fips_enabled` | FIPS mode status |

The `semanage` commands run through `chroot` into the host root.

Each boolean set persistently is carried as `RUN setsebool -P <name> on|off`. A name that is not an SELinux boolean name (a letter, then letters, digits, `_`, `-` and single `.`s) gets a `FIXME` instead. In a fleet aggregate, a boolean that one host sets on and another off is not set: a `FIXME` names it and the hosts on each side. A `booleans.local` line the scan cannot read is reported in a scan warning by its line number and the reason, never by its text.

The scan records module names, not their content, so the Containerfile cannot carry a custom module. It names each one in a `FIXME` with commented-out `COPY` and `semodule -i` lines; `semodule -c -E <name>` on the source host writes the `<name>.cil` file they install. Modules turned off with `semodule -d` get their own `FIXME`, with a commented-out `semodule -d` line, and a custom one among them is marked as needing to be installed first. The line stays commented because a module the target's policy does not ship fails the build, and disabling a base module changes confinement for everything it covers. A store directory the scan cannot read in full is reported in a scan warning.

PAM files and audit rules are not read here. They are Configuration Files entries (see [ConfigInspector](#configinspector)).

#### File context replay

The Containerfile replays the custom file context rules you include as `semanage fcontext` commands, in the order the source host held them, so the image's own policy store carries them.

- **Rule order.** `file_contexts.local` and `file_contexts.subs` list rules in insertion order, which is also the order the policy resolves overlapping local expressions. `semanage fcontext -l -C` prints the same table sorted by expression, which can change which rule wins, so it is the fallback only.
- **Install step.** `semanage` comes from `policycoreutils-python-utils`. The RHEL 10 base has it. When the scanned base lacks it, as on RHEL 9, the package joins the main `dnf install` line with a one-line comment, and the block installs nothing itself.
- **Replay.** Each rule removes its own key from the local store if present, then adds it, or modifies it when the target policy defines the key. A rule whose path the target already maps as an equivalence is skipped with a FIXME in the build output, because deleting its key would delete that equivalence. A rule that cannot be rendered safely becomes a `FIXME` comment instead of a command.
- **`/var/srv` equivalence.** `/srv` is a symlink to `/var/srv` on the base image and the policy has no `/var/srv` alias, so when a rule needs it the block adds a `/var/srv` equivalence for `/srv`. The Containerfile comment says it was synthesized.
- **No `restorecon`.** The block emits no `restorecon`. Labels for image content are computed when bootc pulls the image, from the image's own policy, so a rule only needs to be in the policy store. Data you restore into `/var` after deployment (`/var/srv` included) keeps the labels it arrived with, so run `restorecon -R` on it before starting the services that use it.

---

### UsersGroupsInspector

| | |
|:---|:---|
| **ID** | `UsersGroups` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `users_groups` (`UserGroupSection`) |
| **Source** | `inspectors/users.rs` |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `/etc/passwd` | Non-system users (UID 1000 to 59999) |
| `/etc/shadow` | Password aging, hash status |
| `/etc/group` | Non-system groups (GID 1000 to 59999) |
| `/etc/gshadow` | Group shadow entries |
| `/etc/sudoers`, `/etc/sudoers.d/` | Sudoers rules |
| `~/.ssh/authorized_keys` | SSH key references (redacted by default) |
| `/etc/subuid`, `/etc/subgid` | Subordinate UID/GID mappings |

---

### SubscriptionInspector

| | |
|:---|:---|
| **ID** | `Subscription` |
| **Applies to** | `PackageBased` systems |
| **Snapshot field** | `subscription` (`SubscriptionSection`) |
| **Source** | `inspectors/subscription.rs` |
| **Activation** | Only runs when `--preserve subscription` is passed |

**What it reads:**

| Data source | Purpose |
|:------------|:--------|
| `/etc/pki/entitlement/*.pem` | Entitlement certificate and key pairs (serial-number matched) |
| `/etc/rhsm/ca/` | CA certificates (e.g., `redhat-uep.pem`) |
| `/etc/rhsm/rhsm.conf` | Subscription manager configuration |
| `/etc/yum.repos.d/redhat.repo` | Red Hat repository definition |
| `/etc/pki/consumer/cert.pem` | Consumer cert for org metadata (org ID, system UUID, RHSM server) |

**Section fields:** `entitlement_certs`, `ca_certs`, `config_files`, `earliest_expiry`, `incomplete`, `org_id`, `system_uuid`, `rhsm_server`, `source_hostname`.

**Behaviors:**

- Cert/key files are base64-encoded in the snapshot and decoded during tarball staging.
- Certificate expiry is parsed from X.509 PEM data. Certs expiring within 14 days or already expired trigger warnings.
- Bundle completeness is evaluated against a four-component contract (entitlement pair, CA cert, rhsm.conf, redhat.repo). Missing components set `incomplete: true` with a warning naming the missing item.
- Symlinks within subscription paths are followed; symlinks resolving outside approved roots are rejected with a warning.
- Files over 1 MB are rejected.
- Permission-denied errors produce warnings (not silent skips).

---

## Ownership recording

After the inspectors run, the scan records the owner, group and mode of
every path the export can carry in the snapshot's `ownership` section, with
the accounts those paths name. Every `lstat` runs as root, so a mode the
scan could not read is recorded as unknown rather than guessed. Under
`/etc`, a mode with a world-writable bit is narrowed beside the host mode,
which stays recorded, and the record says so. Paths under `/opt` and
`/usr/local` keep the bit.

| Command | Purpose |
|:--------|:--------|
| `getent passwd`, `getent group` | Account names and ids, read through NSS, so a name SSSD or LDAP serves is found. An id enumeration did not list is looked up with `getent passwd <id>` |
| `/etc/passwd`, `/etc/group`, `/usr/lib/passwd`, `/usr/lib/group` | Whether an account is local or served by a directory |
| `/usr/lib/sysusers.d/*.conf` | Which package declares an account, and whether it pins the id |
| `getfacl -R --skip-base --absolute-names`, one per root | Paths under `/etc`, `/opt` and `/usr/local` that carry a POSIX ACL |
| `getcap -r`, one per root | Paths under the same roots that carry a file capability |

The scan records ACL and capability paths only, never their entries, and
the export does not carry either: the ownership notice lists the paths
found. A command that fails on one root is recorded as a gap for that
root and named in the notice. A tool that is not installed is one notice
row saying so, and that its check did not run. A stock RHEL 10.2 host has
no `getfacl` (no `acl` package), so every scan there says ACLs were not
checked; install `acl` on the source host before scanning to get the ACL
list. RHEL 9.8 ships it.

---

## Advisory catalogs

Some findings are informational rows with an advisory: they tell you about a pattern that needs a decision or a different approach in an image, but they do not ask you to include or exclude a file. Three catalogs produce them. Each is folded into Configuration Files by the Config inspector.

### Modernization

The catalog lives in `inspectors/modernization.rs`. It runs when the source OS major version can be read from `os-release`. Each pattern lists legacy paths and a replacement.

| Pattern | Fires on | Replacement |
|:--------|:---------|:------------|
| SysVinit script | Each file in `/etc/init.d/` with no `/usr/lib/systemd/system/<name>.service` of the same name | A systemd unit |
| xinetd configuration | Each file in `/etc/xinetd.d/` | systemd socket activation |

If the path is already a Configuration Files entry, it becomes an advisory. Otherwise a new advisory entry with no content is added.

### Cross-tree symlinks

For each unowned symlink under `/etc`, the Config inspector resolves the final target. A link that crosses `/etc` to `/var` or `/etc` to `/usr` produces an advisory: a link into `/var` makes the configuration stateful through `/var` persistence, outside the `/etc` three-way merge, and a link into `/usr` points into the read-only `/usr` layer. A link that cannot be resolved produces a "Broken cross-tree symlink" advisory. These standard system links are allowlisted and produce nothing: `/etc/localtime` into `/usr/share/zoneinfo/`, `/etc/alternatives/` into `/usr/`, the CA bundle and `cert.pem` links into `/etc/pki/`, `/etc/crypto-policies/back-ends/` into `/usr/share/crypto-policies/`, and `/etc/resolv.conf` into `/run/`.

An advisory entry is never written to the export. It also keeps its advisory status when a unit drop-in would otherwise shadow the same path.

### ifcfg deprecation banner

The ifcfg banner is not an advisory entry. It is the `refine` Network section note described under [NetworkInspector](#networkinspector).

---

## Redaction engine

The redaction engine runs as a pipeline stage after collection, before
rendering. It is not an inspector but operates on inspector output.

**Source:** `crates/pipeline/src/redaction/`, with the compose scrubber in `crates/core/src/redaction.rs`
{: .text-grey-dk-000 }

### What redaction covers

| Surface | What is scanned |
|:--------|:----------------|
| Configuration Files | File content, including drop-ins, `.env` files and repo files. A plain systemd credential, a file directly in `/etc/credstore/`, is replaced whole. |
| RPM | Repo file content and GPG key content |
| Services | Drop-in and full-shadow unit content |
| Storage | Mount sources and options, in `/etc/fstab` and the mount table (see "Mount options" below), and references to credentials files |
| Kernel/Boot | The kernel command line, and the sysctl section: file content, link targets and running values. A running value with a match is removed, not scrubbed, and a changed file or a removed value leaves the host's sysctl values and drift unstated. |
| Network | Proxy lines, firewalld zones and their rich rules, direct rules, and added `/etc/hosts` lines |
| Containers | Container environment variables, Quadlet unit content, and compose file content |
| Scheduled tasks | The whole text of personal crontabs, and at and timer commands, and timer descriptions. The text of a cron file under `/etc` is covered as a configuration file. |
| Non-RPM software | `.env` files, git remote URLs, and language-package manifests (`requirements.txt`, `package.json`, `package-lock.json`, `Gemfile`, `Gemfile.lock`), where registry URLs can carry credentials |
| Users | Sudoers rules and shadow entries |

What a section copies out of a configuration file, such as a proxy line, a timer's description or a quadlet's image, is redacted as the file is. A value replaced in the file is replaced in the copy too, and `secrets-review.md` lists it once.

Compose files get two passes, in every copy the export holds. The compose scrubber rewrites credentials by its own key list, in a URL of any scheme. The generic pattern pass then reports, and catches a connection string whose key name carries no secret-like word.

### Pattern types

| Pattern | What it matches | Example |
|:--------|:---------------|:--------|
| PEM private key | Full private key blocks (`-----BEGIN...-----END`), including RSA, EC, DSA and OpenSSH, and the body of a key whose `-----END` line is missing. A certificate is public and stays as it is. | Private keys |
| Password hash | Modular crypt hashes (`$1$`, `$2b$`, `$5$`, `$6$`, `$y$`, and others) anywhere in content | `$6$rounds=...` |
| Credential assignment | `password`, `passwd`, `passphrase`, `secret`, `token`, `api_key`, `apikey`, `x-api-key`, `access_key`, `authToken` and similar keys, whole or at the end of a longer name (`db_password`, `dbPassword`, `ClientSecret`, `accessKey`), names ending in `_pass`, and `PGPASSWORD`, `MYSQL_PWD`, `bindpw`, `rootpw` and `requirepass`, followed by `=` or `:` and a value, or as a JSON key followed by a string. See "Key names left as written" below. | `db_password=...`, `"dbPassword": "..."`, `SMTP_PASS=...` |
| Credential directive | The value after `bindpw` (`nslcd.conf`, `ldap.conf`), `rootpw` (`slapd.conf`, kickstart) or `requirepass` (`redis.conf`) and a space, at the start of a line. kickstart's options stay, and on a `rootpw` line with `--iscrypted` only a password hash is replaced. | `bindpw ...`, `rootpw --plaintext ...` |
| Credential flag | The whole argument, quoted or with escaped spaces, after a flag whose name ends in `password`, `passwd`, `passphrase`, `secret`, `token`, `authtoken`, `apikey`, `api-key`, `api-secret`, `access-key`, `secret-key` or `auth-key`, with `-` or `_` between the words, on one line, as the next string of a list, on the same line or a later one, or as the next item of a YAML block list. A quote or separator that belongs to the text around the argument stays. See "Flags left as written" below for what is no credential there. | `--password ...`, `--client-secret ...`, `"--token", "..."` |
| Connection string | PostgreSQL, MongoDB and Redis URIs and JDBC URLs with a password | `mongodb://user:pass@host/db` |
| Cloud and network keys | AWS access key IDs (`AKIA`, `ASIA`, `ABIA`, `ACCA`, `A3T`), WireGuard keys, Wi-Fi PSKs | `AKIA...` |
| GitHub token | A token by its prefix (`ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`, `github_pat_`), under any key or none: a flag argument, a URL, an unknown key | `--token ghp_...` |
| GitLab token | A token by its prefix (`glpat-`, `gldt-`, `glrt-`, `glptt-` and GitLab's other token prefixes), under any key or none. A personal access token prefix changed by an administrator is not recognized. | `glpat-...` |
| OpenShift token | An OAuth token, under any key or none. An image digest (`sha256:`) is not one. | `sha256~...` |
| Vault token | A service, batch or recovery token, under any key or none. Tokens from Vault 1.9 and earlier (`s.`, `b.`, `r.`) are found only under a known key. | `hvs....` |
| Slack credential | A token by its prefix (`xoxb-`, `xoxp-`, `xoxe.`, `xapp-` and others), and the path of a webhook URL | `https://hooks.slack.com/services/...` |
| Artifactory key | An API key or reference token, under any key or none | `AKCp...` |
| age identity | An age secret key, under any key or none | `AGE-SECRET-KEY-1...` |
| JSON Web Token | A signed or encrypted token whose header names an algorithm, under any key or none | `eyJ....eyJ....` |
| Registry login | The `auth` value of a containers `auth.json` or Docker `config.json`, under any quoting, when it decodes to `user:password` or, with no user name, `:password`; `identitytoken` and `registrytoken` beside it; and a whole login file in one line of base64, as a Kubernetes Secret holds it. The file is carried with placeholders, its registry names and credential helpers kept, so log in again on the image. | `"auth": "..."` |
| HTTP credential | The value after `Bearer` or `Basic` in an `Authorization` header, or after `Bearer` anywhere when it is 20 characters or more and holds a digit | `Authorization: Bearer ...`, `Authorization: Basic ...` |
| systemd credential | The whole of each file directly in `/etc/credstore/`, whatever it holds. Files in `/etc/credstore.encrypted/` stay as they are. Known limit: when a link under `/etc` connects such a file with one outside that directory, the text is also carried under the other path, where only the other patterns apply. A file in either directory that the scan could not read is not in the export: `secrets-review.md` names it under "Credential files to supply", with any value in its name masked. In a fleet, the copy of a host that could read it can be in the export. | `/etc/credstore/db-password` |

### Behaviors

- **Comment-line filtering**: lines beginning with `#` are excluded from
  pattern matching to avoid false positives in commented-out configuration.
  The vendor credentials in the table, from GitHub token to HTTP credential,
  are the exception: they are redacted in comments too, because commenting
  a token out does not revoke it.
- **Names of files and directories**: redaction reads what a file holds, not
  what it is called. Known limit: a secret in a name, such as a directory
  `/opt/app/password=hunter2/`, is not replaced. It stays in the exported
  path, the snapshot, the Containerfile and the audit reports.
- **Private keys with no `-----END` line**: in a configuration file, what
  follows the `-----BEGIN` line is redacted only when it holds 24 or more
  base64 characters in a row, which tells a key from text about keys. Known
  limit: a cut-off key with less than that, or broken into shorter pieces,
  is not redacted.
- **Key names left as written**: the credential word must end the name, so
  `passwordFile`, `secretName`, `tokenUrl` and `accessKeyId` are not
  credentials. `PWD`, `OLDPWD` and `bypass` are not either. Under a
  camelCase name, `true` and `false` stay (`usePassword: true`,
  `automountServiceAccountToken: false`), and so does the value of
  `existingSecret`, `existingSecretKey`, `imagePullSecret`,
  `certificatesSecret`, `tlsSecret` and `envFromSecret`, which name a
  Kubernetes Secret or a key in one. A value that is only `:`, as in
  `with-custom-passwd::`, is markup and stays. A name that ends in `_AUTH`
  is a credential in upper case only (`QUEUE_AUTH=user:hunter2`), since a
  lower-case one, such as `require_auth`, is a service's own setting. Under
  it a switch stays (`true`, `false`, `yes`, `no`, `on`, `off`, `1`, `0`), and
  so does the name of a method, as in `SMTP_AUTH=login`: `basic`, `digest`,
  `plain`, `login`, `cram-md5`, `ntlm`, `gssapi`, `kerberos`, `ldap`, `pam`,
  `oauth2` and `none`, in any case. It stays only when it is the whole
  value, so `QUEUE_AUTH="plain # x"` is replaced. Known limits:
  - Any other method under such a name is replaced, as in
    `REGISTRY_AUTH=htpasswd`.
  - In a list on one line or in JSON, `["QUEUE_AUTH=plain # x"]` stays: what
    follows the method reads as a comment.
  - Other abbreviations, such as `dbPass`, `DB_PWD` or, outside mount
    options, a bare `pass`, are not recognized.
  - Any other setting under such a name is replaced: a number or `yes`, a
    Secret's name under `pullSecret` or `secretKey`, which can hold the
    credential itself, and the path in `SecureBootPrivateKey=` in
    `uki.conf`.
  - An image or a volume whose name ends in such a word, as in
    `quay.io/acme/token:latest` or `/srv/token:/data:ro`, loses what follows
    the `:`, in its quadlet or compose file and in the fields copied from it.
    `secrets-review.md` lists the line: put the tag or path back in the
    exported file before you build.
- **Variables in cron files**: in `/etc/crontab`, `/etc/cron.d/` and
  personal crontabs, a variable's value is redacted to the end of its line,
  as cron reads it. In a job line, only the value itself is. Known limit:
  cron also accepts a quoted variable name, and no pattern matches one, so
  the password in `"PASSWORD"=two words` stays.
- **A scheme before a credential**: in `QUEUE_AUTH: Basic dXNlcjpwYXNz` or
  `API_TOKEN: Bearer abc`, without quotes, the scheme and the credential are
  both replaced. Schemes are the methods above and `Bearer`, `Token`,
  `ApiKey` and `Negotiate`. After `=` this is so in a unit's `Environment=`,
  an item of a YAML block list, a file that is read to the end of its line
  (`.conf`, `.ini`, a crontab) and an environment file: `.env`, `.env.*`,
  `*.env`, `/etc/environment`, and any file under `/etc/sysconfig/` or
  `/etc/default/` that is no script. Elsewhere the next word can be a
  command, as in `SMTP_AUTH=login agent --run`. Known limits:
  - After `=` in any other file, and in a list on one line or in JSON
    (`["QUEUE_AUTH=Basic abc"]`), the credential stays. `secrets-review.md`
    does not list it under a name that ends in `_AUTH`; under another name
    it lists the line, where only the scheme was replaced.
  - Only the first word after the scheme goes. After `=`, one written as
    `name=value` stays, since it can be the next variable.
  - A credential that starts with `$` stays, since it can be a variable.
  - A YAML list item that is such an assignment and a command of one word
    loses the command.
- **A key and its value written apart**: known limits, unless the value has
  a form of its own, such as a vendor credential:
  - In JSON held in a JSON string, as in
    `"config": "{\"db_password\": \"hunter2\"}"`, the value of a credential
    key stays.
  - A value on a line after its key's, as YAML and JSON allow, stays, except
    in a YAML block scalar, in a `name:` and `value:` entry, in a registry
    login, and after a flag in a list.
- **Quoted keys**: known limit: before a `:`, a quoted key is read only as
  JSON writes it, `"db_password": "..."` with both sides in double quotes, so
  the credential stays, and `secrets-review.md` does not list it, when the key
  or the value is in single quotes, the value is unquoted or a block on the
  lines below, or a `name:` and `value:` entry has either of those two keys in
  quotes.
- **A block scalar under a credential key**: after `db_password: |` or `>`,
  one placeholder replaces all the lines indented deeper than the key. The
  header and the indentation stay, so the YAML still parses. Known limit: in
  a compose file, a block under a name that only the compose scrubber knows,
  such as `APP_SECRET_VALUE`, stays, and `secrets-review.md` does not list
  it.
- **Assignments quoted whole**: in `Environment="DB_PASSWORD=two words"`
  the value is redacted up to the closing quote, which stays. So it is
  after `export`, `declare`, `env`, `-e` and `--env`, and in a YAML list
  item (`- "DB_PASSWORD=two words"`). Anywhere else the quoted text can be
  a command, as in `sh -c "DB_PASSWORD=x agent --run"`, and only the first
  word is redacted. Known limits:
  - In a list on one line or in JSON (`["DB_PASSWORD=two words"]`), the
    words after the first stay. So they do after `export`,
    `declare` or `env` when an earlier quoted assignment holds a space
    (`export "X=two words" "DB_PASSWORD=..."`), and after `env` with an
    option (`env -i`).
  - A YAML list item that is a command starting with such an assignment is
    replaced to its closing quote, unless the item before it is `-c`.
  - A value of one word loses its closing quote.
- **`SetCredential=` in a unit or drop-in**: in `SetCredential=NAME:VALUE`,
  the value is redacted only when NAME ends in a credential word, as
  `db_password` does, and only up to the first space unless quotes enclose
  the value. Known limit: the value in `SetCredential=api:hunter2` stays, and
  so does `words` in `SetCredential=db_password:two words`. A token with a
  form of its own, such as a GitHub token, is redacted under any name.
  systemd.exec(5) says not to use this setting for secrets, because
  unprivileged processes can read the value over IPC.
- **Flags left as written**: the argument of a credential flag stays when
  it is a variable such as `$TOKEN`, an unquoted word that starts with `-`
  (it reads as the next flag), a slot in a template or usage text
  (`{{ pw }}`, `{pw}`, `<password>`, `--password PASSWORD`), or a word of a
  sentence (`--password is required`). Braces or angles around anything but
  a plain name, as in `{Cedar9!Oak}`, are a password and are redacted; a
  password that is a plain name in them is not. A switch that turns a
  credential off or asks for one, such as `--no-ask-password`,
  `--skip-password` or `--verify-passphrase`, has none. The items of a
  list follow the same rules. A podman `--secret` stays
  when it has podman's options in it (`id=token,src=...`,
  `db,type=env`), or is a bare name after the word `podman`, `docker` or
  `buildah` in the same command or in a quadlet's `PodmanArgs=`: it names a
  secret podman holds. For any other program `--secret` is redacted. Known
  limits:
  - The program in the container is not told from podman, so its own secret
    in `podman run IMAGE --secret ...` or `podman exec` is not redacted.
  - In a list over several lines, `podman` on an earlier line is not seen, so
    the bare name after `--secret` is replaced.
  - A short option (`mysql -pBirch9`, or `-p` and the password as list
    items) and `curl -u user:Birch9` are not redacted, unless a credential
    key is before them.
- **A flag in a list of strings**: in JSON, TOML or a script, line breaks
  around the comma between the flag and its value change nothing. Known
  limit: with a comment between the two, the value is not redacted.
- **A flag in a YAML block list**: the next line's item is the argument when
  it is indented as the flag is. Its quotes and a comment after it stay. An
  expansion stays in single quotes too when it has brackets, as in
  `'$(TOKEN)'`. Known limits: an argument after a blank or a comment line,
  one written as a block scalar (`|`), and one in a list inside a list
  (`- - --password`) are not redacted.
- **A `name:` and `value:` entry**: in a YAML list, as in a container's
  `env:`, the `value:` on the line after `- name: DB_PASSWORD` is redacted
  as it is after `DB_PASSWORD:`. Its quotes and a comment after it stay, and
  so does `valueFrom:`. A value that is only `$(NAME)`, in quotes or not,
  stays too: Kubernetes reads it as another variable of the container.
  Known limits: an entry with `value:` first or with another line between
  the two, on one line (`{name: X, value: y}`) or in JSON is not redacted,
  nor is a quoted value past its first line.
- **Variables and commands as a value**: after a credential key and its `=`
  or `:`, `${NAME}`, `${NAME:-}` and `${NAME:?message}` stay when they are
  the whole value, inside its double quotes if it has them. So does a
  command that only reads one file, `$(cat /run/secrets/db)` or
  `$(< /run/secrets/db)`. Any other command in `$(...)` or backticks can
  hold a password, as `$(mysql -pBirch9)` does, so a placeholder replaces
  all of it and the quotes around it stay. A variable or file read is
  redacted too with text joined to it, in single quotes, on the kernel
  command line, in systemd's `Environment=`, and after a key that opens its
  line in an INI-style file or a crontab, where nothing expands it. The
  quote that closes a prompt, as in `read -s -p "Password: " PW`, stays.
  Known limits:
  - A script whose command was replaced no longer fetches the value. Restore
    that line by hand.
  - A bare `$NAME` or `$1` is replaced, because `$Birch9` can be a password,
    and so is a default, as in `${NAME:-none}`. With `;` or `)` after its
    closing quote the placeholder takes that too, and the script may not
    parse. Nor may it with an unquoted command as the default, as in
    `PASSWORD=${PASSWORD:-$(cat f)}`, where the placeholder ends at the
    first space.
  - A command that goes on to the next line with a `\` at the line's end is
    replaced whole. With any other line break outside single quotes, as
    after a `|`, only its first word is, so the script does not parse, and a
    password on a later line is redacted only if it has a key or form of its
    own. The same goes for a command of more than 4096 bytes.
  - A command after `psk=` that ends in another credential assignment, as in
    `PSK="$(tool TOKEN=x)"`, loses its closing quote.
  - A password that has the form of a whole variable, as `${Birch9}`, is not
    redacted outside the places above.
- **sudo's own words**: in `/etc/sudoers`, a file in `/etc/sudoers.d/` or
  rpm's copy of one, the tag `PASSWD:` asks for a password and `rootpw` says
  whose, so what follows either stays. Any other credential in the file, on
  the same line too, is redacted.
- **Where a flag's argument ends**: a string that ends right after the flag,
  as in `"agent --password " + pw`, stays as written: the flag has no
  argument there. `&&` or `||` ends an argument, and so does `;`, `)`, `&`
  or `|` right after a quoted one. An argument after `=`
  (`--password=Birch9`) ends the same way. Known limits, where part or all
  of a password is not redacted:
  - Punctuation that ends an unquoted password, as the comma in
    `--password Birch9,`, stays while the rest is replaced: it cannot be
    told from the list or sentence around it.
  - In an argument with a quote partway through and a space or separator
    right after that quote (`MAPLE" RIVER"`), the part from the quote on
    stays.
  - A quoted password that starts with a space or with one of `,` `:` `;`
    `)` `]` `}` `+` `.` `%` `&` `|` stays when a quote of the same kind
    earlier on the line has no pair. An apostrophe between two letters does
    not count, unless the word before it is a Python string prefix such as
    `f` or `rb`.
  - A password in a string added to the one with the flag
    (`"--password " + "Birch9"`) stays.
  - A value on the line after the flag's in a script (`--password \`, then
    the value) stays.
  - In a unit's `ExecStart=`, an unquoted value after a space that starts
    with `&&` or `||` stays as it is.

  Known limits the other way, where text that is no password is replaced
  too:
  - A single `;`, `&` or `|` in an unquoted argument is read as part of the
    password, as it is in a unit's `ExecStart=`, so `--password x;ls` loses
    `;ls` in a shell script.
  - A variable joined to the string with the flag is lost in
    `"--password=" + pw` and in `ssh host 'agent --password '"$PW"' -v'`.
  - `echo "use --password ">&2` loses its closing quote and `>&2`.
  - In a script held on one line of JSON, an escaped line break (`\n`) does
    not end the argument, so the first word or string of the next line is
    lost.
- **Manifests**: a language-package manifest is searched for registry URLs,
  the vendor credentials in the table and credential flags, so the password
  in a `package.json` script is redacted. Its other keys, such as
  `"password": "..."`, and a `# password=...` comment in a `requirements.txt`
  or `Gemfile` are left as written, because `token` can be the name of a
  package there. Known limit: with `--scan-path /etc`, the export holds a
  manifest under `/etc` twice. Such a value is replaced in the `config/` copy,
  and `secrets-review.md` lists it as replaced, but it stays in the snapshot
  and in the manifest under `language-packages/`. Check manifests under `/etc`
  by hand.
- **Mount options**: the values of `password=`, `pass=`, `password2=` and
  `pass2=` are redacted, and so is what follows `credentials=` when it is not
  an absolute path. This applies to `/etc/fstab` and a copy of it such as
  `fstab.rpmsave`, the mount table, and `.mount` units with their drop-ins.
  The path of a credentials file stays. `secrets-review.md` lists it for you
  to check when `/etc/fstab` or the mount table names it. Known limits:
  - A credentials file that only a `.mount` unit, a drop-in or a copy of
    `/etc/fstab` names is not listed.
  - A credential written after `cred=`, the short form of `credentials=`,
    is not redacted.
  - A password in the user name (`user=name%password`), which current
    `mount.cifs` no longer accepts, is not redacted.
  - A value ends at a comma, as it does for `mount.cifs`.
  - `pass=` anywhere else, as in an autofs map, is not redacted.
- **Quadlet secrets**: `Secret=` in a `.container` or `.build` quadlet, or
  in a drop-in of one, takes the name of a secret podman holds, so the
  line stays as written. In any other file `Secret=` is redacted.
- **False-positive filtering**: known non-sensitive values after
  `password:` or `passwd:` (NSS and PAM tokens such as `files`, `sss`,
  `required`, `pam_unix.so`) are filtered out before redaction, except on
  the kernel command line and in a crontab, where they mean nothing and are
  redacted. Files under `/etc/pam.d/` are exempt from inspector hints.
- **Structure preservation**: a redacted secret becomes a token of the
  form `REDACTED_<KIND>_<N>`, such as `REDACTED_PASSWORD_1`, and the key
  and delimiter before it stay. A PostgreSQL, MongoDB or Redis URI
  keeps its scheme and host, its password becomes a token and its user
  name `[REDACTED]`. A
  JDBC URL that carries a credential keeps only its scheme:
  `jdbc:mysql://REDACTED_JDBCPASSWORD_1`. A credential value is replaced
  up to the next whitespace, and a quoted value or JSON string whole with its quotes, so a
  quoted, JSON or XML value can lose its closing quote, brace or tag. See [Known limitations](known-limitations.html).
- **URL user names**: the user name in any URL
  (`https://alice@host/`, `https://alice:pw@host/`) becomes `[REDACTED]`,
  whatever it looks like, because a token used as a user name can look
  like an ordinary name. So does the user name of a network-path value
  such as `url=//alice@host/`. A repository or manifest URL's whole
  credential becomes `REDACTED` instead. A user name with no password
  ends at a double quote, bracket, brace or whitespace, which a user
  name cannot hold. It can hold `'`, `,` and `;`, so a URL followed by
  another value after one of those reads as one user name and is masked
  with it: `URL=https://host;CONTACT=alice@example.com` becomes
  `URL=https://[REDACTED]@example.com`. A URL with no user name is
  unchanged, and `--no-redaction` keeps every user name.
- **Inspector hints**: inspectors emit `RedactionHint` values to flag
  content they know is sensitive (e.g., sudoers env vars matching secret
  patterns, SSH key material). The redaction engine uses these hints to
  supplement pattern-based scanning. A hint whose flagged content survives
  the pattern pass is reported as unresolved. Known limit:
  `secrets-review.md` can show a value an inspector hinted at, such as one in a
  sudo rule, a scheduled command, the service of a timer, a compose file, a
  `.env` file or a proxy file (`proxy_password` in `dnf.conf` too), a second
  time, as a possible credential with `--` for the line.
  A hint whose content was replaced is listed as "already replaced" and not
  counted.
- **Where a finding is**: a line number in `secrets-review.md` is the line of
  the file on the host. `--` in its place means the scan kept that text apart
  from its file, as it does for `/etc/fstab` fields and the mount table. A
  secret in a sudo rule, a proxy line, an `/etc/hosts` line, a firewalld rule
  or a timer's command or description is listed at its line of the file when
  that is a carried configuration file. A sudo
  rule from any other file is listed under
  `sudo rules: /etc/sudoers and /etc/sudoers.d`: search both for the
  finding's key.
- **Without redaction**: a `--no-redaction` scan runs the same pass over a
  copy, keeps only the findings and ships every value. Its list differs from a
  redacted scan's in a few ways. An unmanaged text file that is too large or
  not UTF-8 is "not checked" and still ships, where redaction leaves it out. A
  credential in a file's own path is masked in the list. The same kind of
  finding is one row for each line, and one for the file where the line is not
  known, so two logins on one line, or two passwords in `/etc/fstab`, can show
  once. The note that `/etc/shadow` holds password hashes appears only with
  `--preserve password-hashes`. A binary file is not read for secrets by either
  scan and is not listed.

### Redaction state

After the pass, the snapshot carries one of these states:

| State | Meaning |
|:------|:--------|
| `FullyRedacted` | Every match was handled, or there were none. It does not mean that no secret remains: one in a form the patterns do not know is not found. |
| `PartiallyRedacted` | At least one finding is unresolved, with a count and the hints. |
| `SensitiveRetained` | You kept sensitive data on purpose (`--preserve`). |
| `Raw` | Redaction did not run (`--no-redaction`). The snapshot lists what the same patterns find in `secrets_in_place`, and `secrets-review.md` shows it. |

A finding is unresolved when its confidence is below High. An unresolved scrubber finding downgrades the snapshot to `PartiallyRedacted`. For example, when a language-package manifest line matches a credential-bearing key but the scrubber cannot locate the value, the line is reported as a low-confidence finding with its line number rather than passed as clean. Review those lines by hand before sharing the export.
