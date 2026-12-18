# Release Notes: v0.9.1-beta.3

## What's new in v0.9.1-beta.3

**Re-scan your hosts and aggregate fleets again.** The snapshot schema is now
41, and snapshots, saved refine sessions and aggregates from earlier releases do
not load.

This release makes the base image a requirement: every scan names one of the
host's own major release, and every snapshot and fleet input must record it.
It drops the `/var` directory plan, shortens the users block and the list of
packages the Containerfile says were not carried, and reworks refine's Storage
section and several of its labels. The generated image no longer carries npm,
pip and Node caches, and `verify-base.sh` no longer names the scanned host.

### Breaking changes

inspectah has no backwards-compatibility promise before 1.0. Each item below
means: re-scan the host, and aggregate again for a fleet.

- **The scan refuses unsupported source releases and cross-major base
  images.** inspectah scans RHEL 9 and 10, CentOS Stream 9 and 10, and Fedora
  41 and later. A RHEL 8 or CentOS Stream 8 host, or Fedora before 41, is
  refused before anything is pulled; it used to be compared with a RHEL 9,
  CentOS Stream 9 or Fedora 41 base. For a RHEL 8 host, upgrade it to RHEL 9.6
  or later with Leapp, then scan it. A base image of another major release than
  the host's, such as `--base-image registry.redhat.io/rhel10/rhel-bootc` on a
  RHEL 9 host, is refused too, before the pull when the image name gives its
  release and otherwise once its `/etc/os-release` is read. Another distro or an
  earlier minor release of the same major release is still accepted. Both
  refusals exit 1.
- **Snapshots and fleet inputs must record a same-major base image.**
  `inspectah refine`, `inspectah aggregate` and every reader of a scan or
  aggregate tarball now refuse a snapshot that records no base image, no target
  image or no host release, or whose base image is of another major release than
  the host's or has a release that cannot be read. `inspectah aggregate` stops on
  such an input and names the file, and stops the same way on an input that does
  not parse, where it used to skip it with a warning. An aggregate's
  `--target-image` must now be a target at least one input was scanned against,
  compared as `inspectah scan --base-image` writes the reference. Another image
  is refused with the targets the hosts were scanned against.
- **inspectah no longer plans directories under `/var`.** The export no longer
  writes `migrated-var.conf` or the Containerfile's `/var` directory
  provisioning block, and refine, the HTML report and the audit report no longer
  list `/var` directories. The README and both reports now say that application
  data under `/var` must be moved separately.
- **The RPM section no longer copies the base image.** A snapshot's `rpm`
  section no longer carries `baseline_package_names` or `base_image`; the
  snapshot's own `baseline` and `target_image` already record them.
- **A shorter users block when local users go into the image.** The
  Containerfile's Users and Groups section now writes a plain `groupadd -g` for
  each group the base image lacks, copies a base group such as `wheel` into
  `/etc/group` only when a user joins it, and leaves the base's other groups
  alone, so a user whose primary group the base holds gets the base's gid. It no
  longer checks group ids before creating a group: a `groupadd` that collides
  with the image fails the build with its own message. It also no longer
  restores the host's subordinate user and group id ranges for local users, in
  the Containerfile or the kickstart's `%post`: `useradd` assigns them as on any
  new host, and the audit report lists each user's ranges as not carried. The
  `subids_at_provisioning` account change is gone from the audit data. The same
  snapshot now exports a different users block, kickstart and blueprint.
- **Storage rows moved in `/api/snapshot/sections`.** The `storage` section's
  mount rows left its top-level `items` for one subsection per group, with new
  ids. A script that reads these rows or ids must be updated.
- **The refine API no longer sends `stats.baseline_available`.** The field was
  always true, since every snapshot now records a base image. The view
  response's `baseline_summary` is now a required field rather than one that may
  be null.

### Refine

- **Storage lists mount points only.** Storage now opens "Mount points", a
  read-only list grouped as fstab entries, mounted at scan time, LVM volumes
  and, when a mount names a credentials file, mount credentials. Long device
  paths and mount options wrap inside their rows.
- **Each detail button and grouped search result has a name.** In context
  sections such as Network or Kernel & Boot, every row's detail button was named
  "Expand detail". It now names the row and, in a group, the group, such as
  "Expand detail for /boot, fstab entries". A global search result from a group
  names it too, such as "Mount points · fstab entries".
- **The Export dialog's notices open their details in place.** The
  machine-state and not-carried notices now have a "Show details" button that
  lists the provisioning steps or the packages and their units inside the
  dialog. A link in the expanded details, such as "See all 6 machine-state files
  in Configuration Files", still closes the dialog and goes to the group.
- **The sidebar counts only sections with decisions.** On a single host,
  Packages, Configuration Files and Systemd units no longer show a row total,
  which never changed as you decided; they show the grey empty badge, as
  reference sections do. In a fleet, reference sections and sections with only
  informational rows show it too, and a screen reader reads each remaining count
  as "2 of 4 included".
- **A number key keeps focus on the sidebar in a collapsed group.** Pressing a
  group's number key while that group was collapsed opened the section but left
  focus where it was. The key now expands the group, also when its section is
  already open, and moves focus to the section's sidebar link, as it does for an
  expanded group.

### Containerfile and image

- **Only the not-carried packages that matter are named.** The Containerfile's
  `# Not carried` block now names a package only when it owns a unit enabled on
  the source host or has files changed there, and counts the rest in one line,
  which the audit report lists in full. In a fleet, a change on any host counts.
  Refine's Not carried group follows the same rule: it names those packages,
  marks the ones with changed files, and keeps the rest behind one collapsed
  count line that still lets you include each of them.
- **The image no longer carries npm, pip and Node caches.** The generated
  Containerfile's `pip install`, `npm ci` and `npm install -g` lines left their
  download caches in `/root`, which is `/var/roothome` in a bootc image, so they
  shipped as image `/var` content and made up most of `bootc container lint`'s
  `var-tmpfiles` list. On RHEL 10 the npm lines also left Node's compile cache in
  `/tmp`, most of the lint's `nonempty-run-tmp` list. Each line now leaves
  neither.
- **The generated `verify-base.sh` no longer names the scanned host.** Its
  header named the host the scan read, or a fleet's label and host count. The
  Containerfile copies the script into the image before it runs and removes it,
  so that name stayed in an image layer. The header now names only the base image
  it was checked against; the reports still name the host. Export again to get
  the new script.

### Scan and fleet

- **Single-quoted os-release values are read.** An `/etc/os-release` value
  written in single quotes, such as `VERSION_ID='9.6'`, kept its quotes, so the
  snapshot recorded them and the base image was chosen or checked against a
  release that did not parse. Single and double quotes are now both stripped.
- **A target chosen with `--target-image` no longer reads as unanimous.** An
  aggregate whose target was chosen on the command line said "Unanimous (all
  hosts match)" in the audit report and "unanimous" in the HTML report and the
  command's summary, even when the hosts were scanned against different targets,
  and the baseline conflict warning named the most common target instead. Each
  now says the target was chosen by the operator, and the warning names the
  chosen target. A fleet whose hosts were all scanned with `--base-image` against
  one target reads as chosen too; hosts scanned against different targets still
  read as provisional when no `--target-image` was given.
- **A fleet reads every host's file list for a package.** An aggregate kept each
  package's list of files from the first host that had it, so a file only
  another host's version of the package ships was not known as that package's.
  Every host's list now counts wherever the fleet asks which package ships a
  file, such as the `.repo` file a repo-enabling package provides or the
  sysusers.d file that creates an account. A directory only some hosts' version
  of a package ships is still created with its recorded owner and mode by the
  Containerfile, since the version the image installs may not create it.

### Schema version

Schema version is **41**, up from 39 in v0.9.1-beta.2. Schema 40 dropped the
`/var` directory walk and schema 41 dropped the RPM section's copies of the base
image. Earlier snapshots do not load.

### Binaries

Pre-built binaries for 3 platforms:
- `inspectah-darwin-arm64` -- macOS on Apple Silicon
- `inspectah-linux-arm64-bin` -- Linux on ARM64 (static musl binary)
- `inspectah-linux-amd64` -- Linux on x86_64 (static musl binary)

**Full changelog:** https://github.com/marrusl/inspectah/compare/v0.9.1-beta.2...v0.9.1-beta.3
