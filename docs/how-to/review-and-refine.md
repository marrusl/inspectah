---
title: Review and Refine Findings
parent: How-To Guides
nav_order: 1
---

# Review and Refine Findings

After scanning a host, use the refine UI to review findings, adjust
classifications, and produce a refined Containerfile ready for your
image build.

## Prerequisites

- A scan output tarball (`.tar.gz`) from a previous `inspectah scan` run,
  made by the same inspectah release you run `refine` with. `refine` loads
  a snapshot only when its schema version matches the binary's exactly. A
  tarball from a different release stops with an `unsupported schema version`
  error; re-scan with the current release.

## Launch the refine UI

```bash
inspectah refine ./scan-output.tar.gz
```

The server starts on port 8642 and opens your browser automatically.
To use a different port:

```bash
inspectah refine --port 9000 ./scan-output.tar.gz
```

To suppress the browser launch:

```bash
inspectah refine --open false ./scan-output.tar.gz
```

## Navigate the refine UI

The UI opens on Packages. The sidebar header shows the host name, OS name,
and OS version, and below it the sidebar lists seven groups in a fixed
order. A group with one section is a plain link. A group with several is
expandable, and its sections are listed beneath it.

| Group | Sections | What it contains |
|-------|----------|------------------|
| Packages | Packages | RPM packages, the Repositories bar, package groups, and a Version Changes panel |
| System Configuration | Configuration Files, Kernel & Boot, System Tuning, Security & Access Control | Modified files under `/etc` (sysctl files among them), kernel and boot settings, the tuned profile, the kernel arguments and a read-only sysctl explanation, and SELinux |
| Services & Scheduling | Systemd units, Scheduled Tasks, Containers | systemd units and drop-ins, cron, at, and timer jobs, Quadlet units, and Flatpaks |
| Users & Identity | Users & Groups | Local non-system user accounts |
| Network | Network | Reference only |
| Storage | Storage | Reference only |
| Software & Files | Non-RPM Software, Language Packages, Unmanaged Files | Software outside the package manager, pip, npm, and gem environments, and files from `/opt`, `/srv`, and `/usr/local` |

Every section refine shows is always in the sidebar. The Secrets and
Subscription sections are not part of the refine UI; the HTML report still
shows them. A section with nothing to show says
so in the content area, for example "No unit differs from its preset, and no drop-in was found."
Software & Files also tells you when the scan did not collect unmanaged
files and to re-run with `--include-unmanaged` to review them.

Each section where you make decisions carries a blue count badge. A
reference section carries an empty grey badge with no count: you can read
the findings but not change them. Reference sections are included in the export
as they are.

The stats bar at the top shows a Packages counter and a Configs counter,
each as `N included / M excluded`. When a counter has rows with no
decision it adds `/ K informational`; the count is left out at zero. `K`
counts the rows that offer no decision and ship nothing of their own. A
locked row counts as excluded. The stats bar
also holds Undo, Redo, Reset to defaults, and Export.

### Find items and move around

| Key | Action |
|-----|--------|
| `1` to `7` | Jump to the sidebar group in that position. In a group with several sections it opens the first one you decide on. |
| `/` | Open section search (current section) |
| `Ctrl+K` | Focus global search |
| `Ctrl+Z`, `Ctrl+Shift+Z` | Undo, redo |
| `Ctrl+E` | Show or hide the Containerfile preview |
| `Ctrl+Shift+E` | Open the Export dialog |
| `Ctrl+Shift+X` | With focus on a section's sidebar link that has an Actions menu, run its Exclude all item. See [Change a whole section at once](#change-a-whole-section-at-once). |
| `?` | List the keyboard shortcuts |

`Cmd` works in place of `Ctrl`. The single-key shortcuts (`1` to `7`, `/`,
`?`) do nothing while focus is in a text field, and no shortcut acts while a
dialog is open.

In a list, `j` or `Down` moves to the next row, `k` or `Up` to the one before,
`g` to the first and `G` to the last. On a package row, `Space` or `x` includes
or excludes it. An aggregate's rows have more keys: see
[Move through an aggregate's rows](#move-through-an-aggregates-rows).

## Understand triage indicators

Each item gets a triage classification that tells you what it means for
your migration:

**Baseline**: The item matches the base image. It ships with the OS and
does not need to appear in your Containerfile. Baseline items are excluded
from the Containerfile by default.

**Site**: The item was added or configured by your organization. It belongs
in the Containerfile to reproduce your environment. Site items are included
by default.

**Investigate**: The item's provenance is unclear or it has an unusual
characteristic that needs human judgment. Examples include locally installed
packages (no repository), packages with unknown source repositories,
version downgrades, and items at security-sensitive paths.

Each triage tag also carries a reason explaining why it was classified that
way (for example, "Matches base image package" or "Locally installed RPM").
A row that is excluded by default, or locked, shows its reason in the
words of inspectah's catalog, such as "Installer default", "Unknown
provenance", "Needs review" or "Incompatible service", with a sentence that
says why. A scan tarball and an untouched refine export of it start from the
same defaults: refine shows what the scan wrote and does not decide them
again.

### Findings you can and cannot decide

The triage classification says how much attention an item needs. A second
property says whether you can decide it at all. See
[Triage Classification](../reference/triage-classification.md) for the full
model.

| Row shows | Meaning |
|-----------|---------|
| A checkbox | You decide whether it goes into the image. A grey label beside it gives the reason for the default, when a rule set one. |
| A lock badge, such as "Incompatible service" | Locked. The item is on the host and never goes into the image, and the row offers no decision. |
| "Informational", or a badge naming the row that owns the decision | The row is shown for reference. There is no checkbox. |

A row can also list "Advisories": warnings about the row, each with its
label, such as "Full shadow" or "Modernization",
and a sentence. An advisory on a row with a checkbox does not change the
decision. An informational row's advisory is listed in the audit report, and
its file is not copied into the image.

A configuration file that a unit drop-in already carries is informational,
so the decision is made once. Its badge reads "Controlled in Systemd
units", with the owning row's state beside it and a "Go to owner" link. The
explanation beside it reads "The Systemd units row for this same path
carries the file into the image. Decide it there."
A unit at its preset state that has a drop-in is listed under "Other
drop-ins" at the end of the group for its kind in the Systemd
units section.

The Systemd units section groups its rows by kind: Default target,
Services, Sockets, Timers, Paths and Other units, in that order. A kind
with no row is not shown. Each group has a header you can collapse, with
a count badge of the unit rows or reported rows it shows (drop-ins are
not counted). The Default target group has no count, and neither has a
kind group that shows only orphan drop-ins. Under All, a kind group's header also
flags the rows that are not carried, for example "5 not carried". Rows
are sorted by unit name, and a row stays where it is when you include or
exclude it. The groups and rows work as follows:

- **Default target.** The target the source host boots to has its own
  group, with a line saying that, included, the image boots to it too.
- **Rows.** A row shows the unit's current state, then `preset:` and the
  preset's state, then whether the export carries it. A unit with no
  package shows `(local)`, `(shadowed)` or `(absent)` where the package
  name would be. Kind shows as a chip only in Other units, which mixes
  kinds. A row inspectah flagged shows why, for example a package updater
  that is excluded by default, and one row shows one reason.
- **Outcome labels.** When inspectah declines to carry a unit's command,
  or the default target's, the row shows "Not carried", and under it what
  the image does not do, why, and what to do about it. Commands are on
  their own lines: one that starts with `RUN` goes into the Containerfile,
  after the configuration `COPY`, and any other runs on the deployed host.
  A note above them names any other units the command also switches that
  may not match the source host.
  A row you excluded writes no command either, but it shows no label, only its
  unchecked box.
- **Links.** "Switched together with:" lists the units a unit's `Also=`
  setting reaches, each with its state on the source host. One that has
  its own row in the section is a link to that row. A path a unit needs
  that has a Configuration Files row links to it.
- **Filter.** When a row is not carried or is excluded, a Show bar above
  the groups offers All, Not carried, Carried and Excluded, each with
  its count. "Not carried" means the image may not match the source host
  there, and the exported Containerfile has a comment for the row.
  Choosing a value hides the other rows and
  announces how many rows are shown. A row you toggle stays visible,
  with its drop-ins, until you change the filter or the search.
- **Other links and mounts.** The last group lists what inspectah reports
  and leaves to you: links a unit's `[Install]` section does not make,
  units whose `[Install]` cannot be relied on, and the administrator's
  mount, automount and swap units. Rows have no box. Each says what the
  image has instead, why, and what to do. A line that starts with `RUN`
  goes in the Containerfile after the configuration `COPY`. Run any other
  on the source host and in the image, and compare. Rows for one unit sit
  together, and a mount unit's row links to its unit file's Configuration
  Files row.
  A link row reads, for example, "wanted by" or "upheld by" its parent,
  and shows "Not carried", or "Only the vendor unit names it" when the
  source host's files for the unit leave that link out. A unit whose
  `[Install]` cannot be relied on reads "install settings in" and its
  files. The note under the row gives the cause. A mount unit's row shows its
  kind, a link to its file, its note and "Not carried". One that the image
  enables under a new name, because its directory is a link there, counts
  as Carried and has no label. So does one that is off on the source host
  and whose file is in the export. For a mount the image has itself, such
  as `/var` or `/boot`, there is no line to add.
- **Drop-ins and files.** A full unit file that replaces the vendor's
  shows "Replaces vendor unit", and a drop-in with an `[Install]` section
  shows "Changes what starts it". A drop-in's badge reads "Unit excluded"
  while its unit is excluded. A configuration file or drop-in that the export
  does not write, because another file claims the same path, shows why
  under its row.
- **Search and keys.** `/` searches the section for the words a row shows.
  The rows are one tab stop; `j` and `k` or the arrow keys move between
  rows across groups, and `g` and `G` go to the first and last. Following
  a link, "Go to owner" or a search result opens a collapsed group and
  clears a filter that would hide the row it lands on.

The sidebar and the section heading say "Systemd units", in the fleet
(aggregate) refine view too. The fleet view does not yet show unit kinds, groups, the outcome filter, the reason a command is
declined, withheld files or mount findings: they appear in the
single-host view and in the Containerfile preview.

If a request to change a locked or informational row does reach the server,
the server refuses it with HTTP 422. A locked row answers `row_locked`.
The refine UI does not offer the control in the first place.

## Include and exclude items

Toggle any item that has a checkbox between included and excluded to control whether
it appears in the generated Containerfile. The UI reflects these changes
immediately in the Containerfile preview pane.

Including an item adds it to the Containerfile. Excluding it removes it.
You can override the automatic triage classification in either direction:
include a Baseline item you want to pin, or exclude a Site item you have
decided not to carry forward.

### Repositories

The Repositories bar above the package list has one line per repository. A
repository decides its packages and also the `.repo` file that defines it
and the GPG keys its `gpgkey=` names: the repository's switch is the only
control over whether that file and those keys are copied into the image.

A repository has one of three kinds of switch, or none:

- **A full switch** decides the repository's packages, its `.repo` file and
  its keys. A repository gets one when it is not a distro repository, its
  repo definition on the host is enabled, and it has an
  unlocked package or a file or key the export can copy, so a repository
  whose packages are all locked, or that has none, still has a switch for
  its file. An incomplete definition adds "repo definition incomplete" to
  the line.
- **A files-and-keys switch** is for a distro repository, or one disabled on
  the host, that defines a `.repo` file or names a key the export can copy,
  such as a `company.repo` that mirrors `baseos` or a vendor file whose
  every repository is disabled. It never moves packages. The line keeps its
  state text, "always included" or "disabled on host", and reads "switch
  moves files and keys only".
- **No switch** when there is nothing to decide. The line shows state text
  instead:

| State text | Repository |
|------------|------------|
| "always included" | A distro repository with no file or key to copy |
| "disabled on host" | The repo definition is present but disabled, and owns no file or key to copy |
| "repo id not found in any .repo file" | Packages name the repository, but no repo definition on the host does, usually because it was removed or renamed after install |
| "installed outside any repo" | A pseudo repository or an empty repo id. The `@commandline` repository, for packages installed from a local file, is titled "Local / Manual installs". |
| "nothing to decide: no package to change and no file or key the export can carry" | Every package is locked or informational, and there is no file or key to copy |

A switch never touches a locked package. Its label says what comes from
the repository:

- "3 packages, plus 9 dependencies" for a full switch: the packages the
  Packages view lists, then the dependencies it leaves out, which `dnf`
  installs with the packages that need them. When you have excluded some of
  the listed packages, it reads "2 of 3 packages, plus 9 dependencies". A
  package the scan leaves out because nothing in the image needs it is not
  counted.
- "repo files I of N carried" after that when some of the repository's
  files and keys are left out, and alone for a repository with no packages
  or a files-and-keys switch.
- ", excluded in refine" at the end once you have excluded the repository.

The switch is on when the image has the repository: you have not excluded
it, and every file and key it can copy is copied. In a fleet whose hosts
have different versions of the `.repo` file, that is the version you chose,
or the one most hosts have. Excluding some or all of its packages does not
turn it off. Turning it off excludes the repository: a full switch excludes
its packages, and both kinds leave out its `.repo` file and keys. Turning it on again restores the package selection the repository
had when you turned it off, your earlier choices included, and includes its
file, in the version chosen before, and its keys. A package you changed
while the repository was off keeps your change.

A repository can also be off when you open the scan: in a fleet, when not
every host has its file or key, or when you excluded it before exporting
the tarball you opened. Turning it on then includes its file and keys and
returns its packages to the scan's defaults, except those you changed since
opening it. The switch never adds a dependency to `dnf install`.

Under each line, the bar lists the files and keys the repository owns, by
name, with what the export does with each. A file that is copied has no
note. The notes are:

| Note | Meaning |
|------|---------|
| "not shipped" | Left out, by your switch or by default |
| "kept by `<repo>`" | You excluded this repository, but another repository you kept defines the same file or names the same key, so it is still copied |
| "base image" | The base image already ships the key |
| "default repo file" | A file such as `redhat.repo`, which the build gets from the base image or the subscription mount, so it is never copied |
| "rejected: is not a PGP public key", "rejected: holds private key material" | The scan did not store the key file, so it is never copied |
| "withheld: `<reason>`" | The export does not write the file, for the reason given |

A file or key that no repository line lists, such as a default repo file
whose repositories have no packages, or a key whose `gpgkey=` reference
redaction changed, is listed under "Files and keys no repo switch decides",
with why the export does or does not copy it.

A `.repo` file that defines several repositories is copied whole while any
repository you kept needs it, so a repository you excluded stays defined in
the image as the host had it. The Containerfile and the export's warnings
say so.

The `.repo` file's and the keys' rows under Configuration Files are
read-only. They read "Decided under Repositories", with "Ships" or "Not
shipped" beside it, a sentence saying why, and a "Go to repo `<repo>`" link
that opens Packages at that repository's switch. In the fleet (aggregate)
view these rows are read-only too: they read "Decided under Repositories"
with a "Go to repo `<repo>`" link, without the Ships state or the
sentence.

The server refuses a repository operation that would change nothing, with
a message instead of a recorded change. Refine shows it on the
repository's line and reloads the view, since the view it acted on was out
of date:

- "nothing to decide in '`<repo>`': no effective member and no file or key
  the export can carry"
- "repo '`<repo>`' is already kept, with its files and keys carried"
- "repo '`<repo>`' is already excluded, with no effective member included
  and nothing more to drop"

A package group operation that would change nothing is refused the same
way, for example "nothing to change: all 8 effective members of 'epel' are
already excluded".

After you exclude a repository with a full switch, its packages are listed
under "From excluded repos" at the end of the Packages view. Each has its own
checkbox, so you can bring one package back without re-including the
repository; the repository's label then shows the partial count.

On a single host, a package with no serving repository has an Upload button
in place of the checkbox, here as in the main list. Use it to supply the
RPM, as described in [Handle Repo-less RPMs](repoless-rpms.md). On a fleet
the package keeps its checkbox and says "RPM needed"; include it, and the
Upload button is beside it. See [On a fleet](repoless-rpms.md#on-a-fleet).

A package stays included when the export leaves out the `.repo` file or a
key its repository needs, for example after you turn off a files-and-keys
switch, but it cannot be installed by name. It says "RPM needed", with an
Upload button, and the Export dialog names it before the
download. The Containerfile prints a `# FIXME:` in place of its install,
naming the repository switch that brings the file and keys back, or the RPM
upload.

### Packages not carried

Packages that were not user-installed on the source host, and that
nothing the image installs needs, are left out of the export and listed
in the Containerfile's `# Not carried` block. In the Packages view they
are in the "Not carried" group below the package list, collapsed, with a
count of the packages and of those that own a unit enabled on the source
host, such as `firewalld` or `cronie`. Those come first, marked "Enabled
on source host" with their units.

Choose Include on a row to carry the package: it leaves the group, joins
the package list as an included package, and the export installs it and
enables its units again. To leave it out again, clear its checkbox in the
package list, or undo.

A package that owns a unit enabled on the source host, such as
`firewalld`, is carried by default, and so are the packages it needs,
such as `python3-firewall`. If you exclude it, it is listed here with
those packages, and including it again takes them all out of the group.
One that needs a repo disabled on the source host, or a package that no
enabled repo serves, or that may need a package the source host did not
have, is not carried by default: it is listed here with that reason, and
the export notice names it with the reason too. So is one that needs a
package from a repo you exclude in the Repositories bar, for as long as
that repo is excluded. You can
include it, but the build installs it from the repos the image enables
only, so it fails when what it needs is not there.
Including any other package takes the packages it needs out of the group
too, since dnf installs them with it. Their unit commands, and the included
package's own, run only if the unit file is in the image. A package that
dnf may or may not install is not listed here either: one of several that
provide the same thing, one a package only recommends, or one a conditional
dependency needs once the export leaves another package out.

On an aggregate, a package that owns an enabled unit can also be listed
because not every host has or includes it. Its row in the package list shows
the host counts.

The group is not shown when nothing is listed, and also when the scan
has no leaf data to decide what is needed.

### Machine state

Some configuration files belong to one machine rather than to the image:
Kerberos keytabs, SSH host keys and certificates, private keys, PKCS#12
archives, RHSM and Insights registration, `/etc/machine-id`, the hostname and the iSCSI
initiator name. The Configuration section lists them in a collapsed
**Machine state** block, apart from the configuration files, and the export
leaves each one out. Every row says why the file belongs to the host and
what replaces it on a deployed machine: a step to run at provisioning, such
as `realm join` or `subscription-manager register`, or a file first boot or
the installer recreates.

What you can do with a row depends on what it is:

- **Host credentials** (keys, keytabs, certificates) are never carried.
  The scan does not keep their contents, so there is nothing to include.
  The exception is `--preserve subscription`, which keeps the RHEL
  entitlement certificates and keys for the build, in
  `inspection-snapshot.json` and under `subscription/`, not for the image.
  With `--include-unmanaged`, a `.env` or compose file under `/opt`, `/srv`
  or `/usr/local` with a private key in it is one of these too: the whole
  file is left out, its other settings included.
  Deliver the others at deploy time. A PKCS#12 archive is withheld whether or
  not it holds a private key, since an encrypted archive hides its
  entries, so a truststore is left out too: supply it yourself. A Java
  keystore (JKS or JCEKS) is listed as a Java keystore and is withheld
  the same way, truststore or not: supply it at deploy time, from a
  secret or a build step. PuTTY keys and NSS key databases are listed as
  private keys.
- **Host identity** files the scan captured, such as the hostname or
  `/etc/nvme/hostnqn`, can be included. The iSCSI initiator name and the
  Salt minion id ask you to confirm first, since every machine built from
  the image would share that identity.
- On a fleet aggregate, no machine-state file can be included: a fleet
  image carrying one host's identity is what the list exists to prevent.

The export's audit report lists every machine-state file, and the
Containerfile, the audit report and the export warnings name the
provisioning steps the files owe.

The NVMe host id depends on the base the Containerfile builds on, read
from its image name, so `--base-image` decides it. The RHEL 9 bootc base
(`rhel9/rhel-bootc`) ships one `/etc/nvme/hostnqn` and
`/etc/nvme/hostid`, so every machine built from it shares one NVMe
identity. On that base, or on any base whose release inspectah cannot
tell, such as your own derived image, give each machine its own: run
`nvme gen-hostnqn > /etc/nvme/hostnqn` and write the UUID at the end of
that NQN to `/etc/nvme/hostid`. The image's initramfs holds the base's
two files too, so if the machine connects to NVMe over Fabrics during
early boot, also pass its values as kernel arguments at install, for
example `bootc install to-disk --karg rd.nvmf.hostnqn=<nqn> --karg
rd.nvmf.hostid=<uuid>`. On the RHEL 10 base (`rhel10/rhel-bootc`) nothing
is owed: each machine's id comes from its firmware UUID.

### Package groups

A package group installed with `dnf group install` appears as one row with
its package count. Expand it to see its members, or choose "ungroup" to
dissolve it into individual package rows. The row has no group-level switch;
you change a group through its members. A group whose members are each
locked or from the base image reads "nothing to decide: all members are
locked or from base", and a group action on it is refused.

A group renders as one `dnf group install` line only when the scan read
the group's definition completely and every mandatory and default package
of it is installed on the host and included, in the scan's Containerfile,
the preview and the export alike. Its included optional packages are
installed by name as well, since a group install leaves them out, and so
is a member built for another architecture, such as `libfoo.i686`. Any
other group, one with an excluded, locked or missing member, one whose
definition the scan could not read completely, or any group in a scan
from an earlier release, renders as its included members, with a comment
naming the reason.

### Locked items

Some items display as locked: the row has no checkbox, and a lock badge
gives the reason. Locked items are set by the scan, before refine opens the
snapshot. They are decisions where including the item would produce an
invalid Containerfile, such as a service state row that would enable
`dnf-makecache.service`, `dnf-makecache.timer` or `packagekit.service`,
inspectah's own repo file, or a package the installer uses for platform
setup. A row that disables or masks one of those services, and a drop-in for
one, is an ordinary row and is carried by default. Host state such as
`/etc/fstab` entries is informational: shown, never carried.

Refine refuses every change to a locked row, and refuses to open, resume or
export a snapshot whose locks are not the ones the scan writes. Re-scan the
host to get a snapshot it accepts.

### Rows that need confirmation

An include is never silent on a row whose reason says including it needs a
second look: a package with no repo source ("Unknown provenance") and a file
that names the machine, such as the host name. Including one asks you to
confirm first, and the API refuses the change with 422 `warn_unacknowledged`
unless the request sets `acknowledged: true`, as the confirmation dialog
does. The same holds for choosing a version, editing or discarding such a
row when it changes what the row ships. A repository or group switch that
includes leaves these rows as they are and lists them in the result; when
nothing else would change, the switch is refused with
`warn_rows_left_unchanged`.

### Change a whole section at once

Sections where you decide have an Actions menu, a kebab button (⋮) on the
section's link in the sidebar, labeled "Actions for" and the section name. Its
Exclude all item excludes every unlocked item in that section, and one undo
reverses the whole change. A fleet has the same menu. An item with several
versions is excluded once, and the version you chose stays chosen. With focus
on a section's sidebar link that has an Actions menu, `Ctrl+Shift+X`
(`Cmd+Shift+X` on macOS) runs the same action.
It does nothing from a group heading. There is no
"Include all": it would include rows that need confirmation with no prompt.
Include rows one at a time, or by repository or directory. Excluding every package
asks you to confirm first, and leaves the switches under Repositories as they
are. There is no menu on Users & Identity, and none on the reference sections.
On a single host, compose files have no checkbox and stay in the export. Some
other items without a checkbox are excluded; see
[Known limitations](../reference/known-limitations.md#exclude-all-also-excludes-items-a-single-host-shows-read-only).

To discard every change, use Reset to defaults in the stats bar. It is
available once you have made a change, and asks you to confirm. It cannot be
undone. On a fleet it also clears the versions you chose or edited and your
"Reviewed" marks, and is available when marks are all there is to clear.

## Review sysctl settings

Sysctl files are configuration files. Each file under `/etc/sysctl.d/`, and
a modified `/etc/sysctl.conf`, is a row in Configuration Files, and that row
alone decides whether the file goes into the image. A file that goes in is
copied as the host had it, under its own name, so the image applies the
same settings in the same order.

The System Tuning section holds the tuned profile row and, on a single
host, the kernel argument rows (see [Review kernel
arguments](#review-kernel-arguments)), which you decide, and a read-only
sysctl panel, which explains what the host's sysctl files do. The panel
has no checkboxes. It shows:

- The effective value of each key the files set, the running value beside
  it ("same" when they match, "not exposed" when the kernel does not list
  the key), and the file and line that set it.
- Runtime drift: keys that run at a value other than the one the files
  request. The image gets the files, not the running values, so a value
  set by hand with `sysctl -w`, or by tuned or another service, is not
  carried.
- Vendor files an `/etc` file replaces or disables, and whether that file
  is carried.
- Files that are not carried, and why: files in `/run/sysctl.d/` are
  generated at runtime, files in `/usr/local/lib/sysctl.d/` are carried
  only as unmanaged files, and an `/etc` file you excluded stays behind.
- Lines reported as written, such as globs, which inspectah does not
  expand.

The Files table at the end of the panel names each file's Configuration
Files row as a link, or "none" when the file has no row. Use that link to
include or exclude the file. A file path in the vendor, not-carried or
unknown-input lines also links to its row when it has one. The source
paths in the values table and the drift lines are plain text.

When inspectah does not know every input, the panel states no values or
drift for the host and names the reason instead: a file it could not read,
a link to a file outside `/etc/` and the sysctl directories, or a file or
running value that redaction changed. The same explanation is in the audit
report and the HTML report.

## Review kernel arguments

On a single host, System Tuning lists the host's kernel arguments under
Kernel Arguments, below the tuned profile, one row for each argument
name. The arguments the bootloader sets, such as `BOOT_IMAGE`, `root` and
`ro`, have no row. An included row is written to
`config/usr/lib/bootc/kargs.d/inspectah-migrated.toml`. Each row shows:

- The switch, such as Include hugepages, which decides whether the
  argument is written.
- The argument as the host has it, whole. A repeated argument is one row
  holding every occurrence in order, such as `hugepages=4 hugepages=1500`.
- A value you typed, beside the host's and labeled "Typed in refine".
- Edit, which opens the editor.

To give an argument a new value, select Edit, type the argument as a
kernel command line writes it, once or more, and select Apply or press
Enter. For example, type `hugepages=8 hugepages=1500` to change the first
huge-page count and keep the second. Cancel or Escape closes the editor
and changes nothing. Discard typed value returns the row to the host's
value.

Refine refuses a value that names another argument, holds a control
character such as a tab or line break, or an unclosed double quote, holds a redaction placeholder, or cannot
be written so that the kernel reads it back as typed. The reason shows
below the field, and your text stays there to correct.

A row whose value cannot be written, such as `opt=a"b`, is excluded and
shows the reason in place of the switch. Type a value that can be written
to include it. Discarding a typed value is refused while the argument is
included if the host's value cannot be written: exclude it first.

Exclude all covers the argument rows. It leaves typed values in place,
and one undo reverses it. Undo, Redo and Reset to defaults cover these
rows as they cover the others.

In fleet refine, each kernel argument is a row too, with every value its
hosts hold to choose from; see [Aggregation](aggregation.md).

## Review scheduled tasks

Scheduled Tasks lists the host's cron jobs, at jobs and local timers. Each
row says what the image does with the task, and links to the row that
decides it, if there is one. The text changes with every choice you make in refine.

- **Nothing runs it**: the cron file is copied, but the image lacks cron or
  does not enable it. The link opens the row to change.
- **Not carried**: the task does not reach the image, and its row says why.
- **A user created when the machine is provisioned**: cron skips that user's
  jobs until the user exists.
- **No local account**: a personal crontab is copied, but the host's
  `/etc/passwd` does not have its user. Cron runs the jobs only where the user
  exists, for example from a directory service. If the account was deleted,
  turn the crontab's switch off.

"From packages" holds the tasks that come with packages. It is closed until
you open it.

Cron jobs stay in cron. To leave one out of the image:

- **A personal crontab** (`/var/spool/cron/<user>`): turn off its switch
  under Scheduled Tasks. A personal crontab with no switch is one the export
  cannot carry, and a `# FIXME:` line in the Containerfile says why.
- **A cron file under `/etc`**, such as `/etc/cron.d/backup`: clear its
  checkbox under Configuration Files.

The image copies a personal crontab to `/var/spool/cron` at boot, on a
machine that has none for that user. That has these effects:

- A machine that already has a crontab for the user keeps its own, so a
  change to the crontab in a later image does not reach it. Each boot sets
  the file's owner to `root` and its mode to `0600`, so a crontab that cron
  refused because of them can start to run.
- Rolling back, or turning the switch off for a later image, does not remove
  a crontab already on the machine. Remove it there with
  `crontab -u <user> -r`, or with `rm /var/spool/cron/<user>` if the user no
  longer exists.
- A crontab the user deletes comes back at the next boot while the image
  still has it. To stop its jobs on one machine, comment them out instead.

Before you deploy the image, check these yourself:

- **Placeholders**: a job that holds a redaction placeholder still runs on
  schedule. Put the real value in first, or remove the job. For a personal
  crontab, use `crontab -u <user> -e` on each machine.
- **Quoted variable names**: cron accepts `"PASSWORD"=secret`, with the name
  in quotes, but redaction does not recognize it, so the password stays in
  the export. Look for such lines before you share it.
- **SELinux login mappings**: custom ones are not carried, so a user's jobs
  can run in a different SELinux context than on the source host. List the
  host's with `semanage login -l -C`, and add those you need to the image.
- **Script directories**: the scripts in `/etc/cron.hourly`,
  `/etc/cron.daily`, `/etc/cron.weekly` and `/etc/cron.monthly` run only if
  the image has what starts them: `/etc/cron.d/0hourly`, from the `cronie`
  package, for the hourly ones, and for the rest either anacron, from
  `cronie-anacron`, or `/etc/cron.d/dailyjobs`, from `cronie-noanacron`.
  Cron starts anacron once an hour. Anacron then waits 5 to 50 minutes
  before the daily scripts, and by default does nothing on battery power, so
  a script that has not run soon after boot is not yet a failure.

## Handle version changes

When the scan detects that a package version differs from the base image,
the change is listed in the Version Changes panel at the bottom of the
Packages view. The panel is collapsed until you expand it. It lists the
package with its host version and target version, in two groups:
downgrades first, then upgrades. Upgrades are normal maintenance.
Downgrades are flagged for investigation since they may indicate a pinned
version that needs explicit handling in the Containerfile.

## Review language packages

Each pip, npm, or gem environment under Language Packages has an include
checkbox, a confidence label, and how it was detected. Environments that
contain C extensions or use the system site-packages directory carry a "C
extensions" or "system site-packages" badge.

npm global environments expand to list their packages. Each package has a
pin checkbox that fixes the Containerfile line at the detected version, and
each of these environments has a "Pin all" button, even when it holds a
single package. With a package row focused, `Enter` or `Space` toggles its
pin. A section search that matches a package expands its environment and
moves focus to the first match.

In an aggregate, each environment is one row, whichever way the scan found
it. When the hosts hold different packages, the row offers each host's
version, and the export has the one you choose. The same environment also has
a row under Non-RPM Software, and the switch on either row changes both. An
npm global environment is included or excluded as a whole. An aggregate shows
its packages without pin checkboxes, so the version you choose decides which
packages are installed, and the build takes whatever versions npm resolves.

## Check a carried file's ownership

A configuration file, repository file, GPG key, firewall zone, drop-in or
unmanaged file row shows, under "On the source host:", the owner, group and
mode the scan recorded. It is read-only: the image's owner, group and mode
come from the export and can differ, for example when an owner the image
cannot create falls back to `root`. A row says "Mode narrowed from 0666 to
0664 by the scan" when the scan removed a world-writable bit, and
"ownership not recorded" when the scan had nothing for the path. The
export's warnings and the audit report's "Carried File Ownership" section
list what changes in the image and what a deployed host does not get.

## Manage users and groups

Every local user discovered on the host goes into the Kickstart and
Blueprint TOML artifacts. The section has one switch for all of them:

- **Local user delivery**: Provisioning, the default, leaves account
  creation to the Kickstart or blueprint at install time. Image also creates
  every local user in the Containerfile, for testing; it is not recommended
  for production, and a hash kept with "Keep existing password" is then
  written into an image layer. The image gets each account and no home
  content: the home directory is created at first boot. SSH keys kept
  with `--preserve ssh-keys` go into the image: the first boot creates
  each user's `~/.ssh/authorized_keys` from them, and only if the file does
  not exist yet, so a file an installer or a user already wrote is never
  overwritten. The Kickstart and Blueprint TOML then carry no key for those
  users, only a comment that the image holds them. Anyone holding a kept
  key can log in to every machine built from the image, so build only test
  machines from it. Keys the image does not hold, because the scan redacted
  them, the user's home is not created by the image, or a key was refused
  for a control character, stay a provisioning matter: use the `sshkey`
  lines in the Kickstart artifact, cloud-init or a systemd credential, and
  the Containerfile names the key file the host had. The rule is per user:
  if the image supplies any of a user's keys, the Kickstart and Blueprint
  TOML supply none of that user's keys, so a refused key for that user is
  in neither. Correct the key and rescan, or add it by hand.
  With Image, a carried file a local user owns is owned by name. With
  Provisioning, it is owned by the id the Kickstart or blueprint gives the
  user, behind a build guard; a file owned by a user neither creates falls
  back to `root`, and the ownership notice names it.

Each user card also has:

- **Password**: Choose "No password", "Keep existing password" (offered
  only when the scan preserved the user's hash, and then selected at
  first), or "Set new password", which you type and confirm in the
  browser. The export writes a hash only for the last two.

Under Image, a user with no password and no SSH key in the image cannot
log in to a machine built from it, and the card says so. Set a password
for the user here, or scan again with
`--preserve password-hashes,ssh-keys` so the scan keeps what the image
needs.

The Users & Groups view produces Kickstart and Blueprint TOML artifacts for
the output tarball, and the artifact preview shows how each user will appear
based on your selections.

## Review sensitive data

Redaction runs during the scan, before the tarball is written. It covers
file content in configuration, repo, drop-in, and unit files, the kernel
command line, sysctl files and running values, container environment
variables, Quadlet unit text, compose files, personal crontabs, at and
timer commands, language-package manifests, and sudoers and shadow
entries. The full list is in the
[Redaction engine](../reference/inspector-coverage.md#redaction-engine)
reference.

The redaction state records how complete the scrubbing was:

- **Fully redacted**: Every match was handled, or there were none. It does
  not mean that no secret remains: redaction finds known patterns, and a
  secret in another form is not found.
- **Partially redacted**: At least one finding is unresolved. A line that
  a scrubber matched by key but could not parse is reported this way, with
  its line number, instead of being passed as clean.
- **Sensitive retained**: You kept sensitive data on purpose with
  `--preserve`.
- **Raw**: The scan ran with `--no-redaction`, so nothing was scrubbed.
  `secrets-review.md` lists what the patterns found and left in place.

Review unresolved lines by hand before you share the export.

Items at sensitive paths receive an Investigate classification with a reason
indicating the sensitivity. The triage reason explains why each path was
flagged so you can decide whether to include it, exclude it, or handle it
through a separate secrets management approach.

When the snapshot retains sensitive data, or you set a new password for a
user, the Export dialog says "Sensitive data detected" and asks you to
acknowledge it before it lets you export.

### Use real values first

A redacted export has placeholders where the passwords were, so a service
that needs one does not work until you supply it. To build an image that
works now and move the secrets out later, scan without redaction:

```bash
sudo inspectah scan --no-redaction --ack-sensitive
```

Nothing is replaced. The scan lists what its patterns found in
`secrets-review.md`, and an export from refine keeps that list. Refine and
build from this scan, then work through the list without inspectah:

1. Take the files in order. The ones with the most findings come first, and
   each says how to move its values out.
2. Edit a file from the bottom up, so the line numbers above stay right.
3. Search the whole export for each value you took out, before you commit or
   share any of it. There can be more than one copy of a file: a `.env` file
   under `/opt` can be in both `env-files/` and `unmanaged/`, a compose file in
   both `compose/` and `unmanaged/`, and an aggregate keeps the versions it did
   not select in `aggregate/variants/`. `secrets-review.md` names the directories
   to search. The `Containerfile` and the reports can repeat a command.
4. Change each real secret where it is used as well: git history and older
   images keep the old value.

[Move a Secret Out of a Config File](move-secrets-out.md) works through one
password from start to finish.

Read the list with these limits in mind:

- **It is not complete.** It holds what known patterns match. A secret in
  another form is not in it, and a binary file is not read at all.
- **A finding is a place, not one secret.** It can stand for several secrets of
  the same kind on one line, or in the whole file where the line is `--`. Read
  all of the line.
- **It says what the scan found.** A line number is the one in the file as
  scanned. A later edit, in refine too, can move the line or take the value out
  of the file, and the list stays the same. `inspection-snapshot.json` keeps the
  host's version of a file you edit in refine. `--` means that the line is not
  known, so search the file.
- **"Not checked" files still ship.** With `--include-unmanaged`, a text file
  that is too large or not UTF-8 is in the export as it was on the host, and
  nothing read it for secrets. A redacted scan leaves such a file out. Check it
  yourself.
- **A path can be masked.** When a file's own path holds a credential, the list
  shows a `REDACTED_` placeholder or `[REDACTED]` there, so the path does not
  match the file's name exactly. An ordinary path that only looks as if it holds
  one, such as `/opt/app/my-token:v2/settings.ini`, is masked too, to be safe.
- **The list is not for sharing.** It holds no values, but it says where they
  are, and `inspection-snapshot.json` beside it can hold the values. Do not
  commit either with the files you clean.

You do not need a second scan for the list. A redacted scan of the same host is
still useful when you want an export with the values it finds taken out. The
decisions you make in refine on one scan do not carry over to the other.

Before you build, know who can read a secret in an image: everyone who can
pull the image, and root on each host that runs it. Deleting the value later
does not take it back, because it stays in the older image and its layers. A
value that shipped must be changed, not only deleted.

## Export refined results

When you are satisfied with your selections, choose Export, or press
`Ctrl+Shift+E`. The dialog reports how many packages and configuration files
are excluded. It reports informational rows apart from exclusions: "Informational
rows (N) are listed in the audit report." The browser saves the file under the name the server sends,
`inspectah-<hostname>-refined.tar.gz`. The archive
inside unpacks to `inspectah-<hostname>-refined/`, which contains:

- The refined Containerfile reflecting all your include/exclude decisions
- Updated scan data with your triage overrides applied
- The audit report

When the scan ran with `--no-redaction`, the file name and the directory end
in `-refined-UNREDACTED` instead, and the audit report and secrets review open
with a banner. After a `--preserve` scan they open with a banner naming the
kinds of data kept, whatever you changed in refine, and the name stays as
above. An unmarked export is no promise that it is clean: a rename drops the
suffix, a `--preserve` export has only the banner, and redaction can miss a
secret. See
[How an export is marked](customize-output.md#how-an-export-is-marked).

Closing the dialog while an export is being prepared, with Cancel, Close or
Escape, cancels the export, and no file is saved. Open the dialog again to
retry.

When the export leaves out packages that own a unit enabled on the
source host, the dialog says so before you download, in a collapsed
notice such as "2 packages that own enabled units will not be carried".
Expand it for the names and units. Its "See all N not-carried
packages in Packages" link closes the dialog and opens the Not carried group
in the Packages view.

When an export comes with warnings, such as an uploaded RPM the export
could not verify, the dialog stays open after the download as
"Downloaded, with warnings" and lists them. It does not repeat the
not-carried notice it showed before the download.

## Work with aggregate data

When refining an aggregate scan (multiple hosts merged into one tarball), the
dashboard switches to aggregate mode. An aggregate tarball loads under the
same exact-match rule as a single-host one. Instead of single-host triage
buckets, the rows of a section are in up to three groups when the aggregate
has three or more hosts. An aggregate of two hosts shows one list.

**Versions differ, or on few hosts**: The hosts hold more than one version
or state of the item, whichever one is selected, or fewer than half the
hosts have it. Review these first. Rows with a version to choose are at the
top.

**On at least half the hosts**: At least half the hosts have the item, and no
difference between them is known.

**Same on every host**: Every host has the item, and no difference between
them is known. This group starts closed.

A row can carry a note. "Redacted values may differ between hosts" means that
redaction replaced a value, so the hosts' values were not compared. "Not fully
compared between hosts" means that the scans hold too little to tell, as for a
program that no package owns. Each group's header counts its rows with a note.
Check those before you rely on them. For what is compared, see
[Prevalence zones](../explanation/aggregate-consensus.md#prevalence-zones).

A section whose rows are all in one group shows them as a plain list. Packages
and System Tuning have no groups.

The aggregate summary shows the total host count and highlights items with
version conflicts: cases where the same item exists in different versions
or configurations across hosts. Each version shows its host count so you
can see how widespread it is.

For items with more than one version, you can:

- **Select a version**: Choose which host's version to use. Selecting one
  chooses the content exported when the configuration file is included. It does
  not turn an excluded file on.
- **Edit a version**: Modify the content directly
- **Discard a version**: Remove a version from consideration

The count at the top of the page, such as "3 of 11 items with versions
reviewed", covers every item whose hosts hold more than one version to choose
from: configuration files, drop-ins, quadlets, compose files, repository files,
machine-state files, language environments, unmanaged files, kernel arguments,
the default boot target and the tuned profile. It counts items, not versions.

A compose file under `/etc` has a row in Configuration Files and one in
Containers. When both rows hold the same versions, choose the version in
Configuration Files: the Containers row follows, says so, and is not counted
again. If you edit the file there, the export's copy under `compose/` stays the
version you edited, without your changes. When the versions differ, for example
because one host's file is too large for Configuration Files to hold, each row
has its own choice: choose the same version in both. A compose file elsewhere,
such as under `/opt`, has its own choice too.

An item is reviewed when you choose or edit its version, or when you select
**Mark as reviewed** below its versions to accept the one selected. Undoing the
choice takes it back, unless the item is also marked. A mark changes no
decision and is not in the export. Marks are kept in your browser, for this
aggregate only.

The banner above each section links to every item not yet reviewed. A link
opens the item's group and moves to its row.

### Move through an aggregate's rows

`Tab` stops once in each list, at its current row: the row you used last, or
the first one. From there it goes to that row's checkbox, its buttons and its
open detail, then out of the list. To reach another row's controls, move to
that row first, or click it.

With focus on the row itself:

| Key | Action |
|-----|--------|
| `j` or `Down`, `k` or `Up` | Next row, previous row |
| `g`, `G` | First row, last row |
| `Space` or `x` | Include or exclude the item, with the same confirmation as its checkbox |
| `Enter` | Open or close its versions or details |
| `Escape` | Close them |

In a control inside the row, keys do what they always do for that control. A
locked row, or one that another section decides, does not change with `Space`,
and the row says why. `Enter` does nothing on a row with nothing to open, such
as a package.

Machine-state files, packages that are not carried, and the packages of
excluded repositories are not in these lists: `Tab` stops at each of their
controls.

### Conflicts between hosts

Repository source conflicts are also surfaced when a package is sourced
from different repositories on different hosts.

Sysctl files merge like any configuration file, with a version per
differing content. The sysctl explanation is per host: in aggregate mode
the System Tuning panel says so in one line, and each host's own scan has
the full explanation.

## Manage your session

### Undo and redo

Every change you make is tracked. Use the Undo and Redo buttons in the stats
bar, or `Ctrl+Z` and `Ctrl+Shift+Z`, to step back and forward through your
edit history. A section-wide "Exclude all" counts as one
step.

### Resume a previous session

Session progress is saved automatically alongside the tarball in a file
named `.inspectah-session-<basename>.json` (for example,
`.inspectah-session-hostname-20260527-143000.json` for a tarball named
`hostname-20260527-143000.tar.gz`).

When you run `inspectah refine` on the same tarball again and a saved
session exists, it shows the number of saved operations and asks whether to
resume, start fresh, or quit. Resuming restores all your previous
include/exclude decisions. If the session cannot be resumed, for example
because the tarball changed since it was saved, `refine` stops with an
error and keeps the saved session rather than starting fresh.

To start fresh and discard saved progress, pass `--fresh`. If a saved
session exists, `refine` asks you to confirm before it discards it:

```bash
inspectah refine --fresh scan-output.tar.gz
```

### Autosave

Refine attempts to save the session after each change, so you do not need to
save manually. Decisions that were saved successfully are restored when you
run refine again on the same tarball.

At start, refine checks whether it can write the session file beside the
tarball. If it cannot, it prints a warning in the terminal that names the
file and the error, and tells you what to do: changes still apply and Export
still works, but changes that remain unsaved are lost when refine stops.

The toolbar shows "Changes saved" after each save. If a save fails, it shows
"Not saved" and the page shows an alert that names the session file path and
the error. Export before you stop refine (`Ctrl+Shift+E`), then run refine on
the exported tarball in a directory you can write to.

RPMs you uploaded stay on disk in `<stem>-uploads/` beside the tarball, and
refine uses them again when you resume. If you delete one, its package needs
an RPM again.
