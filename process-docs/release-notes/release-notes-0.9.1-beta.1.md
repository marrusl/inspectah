# Release Notes: v0.9.1-beta.1

## What's new in v0.9.1-beta.1

**Re-scan your hosts and aggregate fleets again.** The snapshot schema is now
38, and snapshots, saved refine sessions and aggregates from earlier releases do
not load.

This release carries file ownership, accounts and hand-built SELinux policy
modules into the image, and makes a fleet follow every host: defaults need every
host to agree, differing files keep each version with its hosts, and ownership,
accounts, kernel arguments and unmanaged files are merged and reported per host.
Refine shows why each row is in or out, refuses changes the scan locked, and
asks before it includes a row that needs confirmation. The Containerfile checks
its base once, with one `verify-base.sh` run.

### Breaking changes

inspectah has no backwards-compatibility promise before 1.0. Each item below
means: re-scan the host, and aggregate again for a fleet.

- **Snapshot schema 38.** A snapshot from an earlier release, and a saved
  refine session or aggregate made from one, no longer loads in `refine` or
  `aggregate`. The
  [snapshot schema reference](https://github.com/marrusl/inspectah/blob/main/docs/reference/snapshot-schema.md)
  lists what the snapshot now records.
- **The default base image is `:latest`.** The Containerfile builds `FROM` the
  `latest` tag for the host's major release, such as `rhel10/rhel-bootc:latest`,
  in place of a pinned minor. A comment names the release and digest it was
  checked against. Name a minor with `--base-image` to pin it.
- **A scan's defaults match an untouched refine export.** The scan tarball
  leaves out what refine leaves out on opening a scan: a package that is not a
  leaf, one nothing installed needs, one from no repo until you include it, one
  marked for review, anaconda's installer defaults, a configuration file left by
  a removed package and a low-confidence language environment. Each says why.
- **Package groups install only what the host has.** A `dnf group install` line
  appears only when the scan read the group's definition completely and every
  mandatory and default package is installed and included. Any other group is
  installed package by package, with a comment saying why.
- **Plainer Containerfile lines.** Unit-state commands are written plain in one
  `RUN`, `policycoreutils-python-utils` is installed only when the base lacks
  it, and `migrated-var.conf` leaves out caches and dnf state.
- **The Containerfile has no Static Routes or Firewall Configuration
  section.** They only listed route file names and counted the firewall zone
  files, which the configuration `COPY` already carries and still copies. The
  kickstart and audit report still list route files.
- **The `/var` tmpfiles.d file is `migrated-var.conf`.** The export ships its
  `/var` directory lines as `/usr/lib/tmpfiles.d/migrated-var.conf`, in place of
  `inspectah-var.conf`.
- **Account files are no longer copied whole.** A host's edited `/etc/passwd`,
  `/etc/shadow`, `/etc/group`, `/etc/gshadow`, `/etc/subuid` or `/etc/subgid`
  replaced the base image's accounts. The users section now carries local users,
  hand-added system accounts, shell, home and group changes, subordinate ids and
  group administrators; the audit report lists what it does not carry. The
  Containerfile writes the host's `LANG` and `LC_*` where they differ from the
  base.
- **Every local user is delivered by the kickstart and blueprint.** The per-user
  Containerfile strategy and the per-user include on a single host are gone. One
  switch on the users section, Provisioning by default, can create every local
  user in the Containerfile instead, for testing; it warns this is not for
  production.
- **Files under a directory link are carried only at their real path.** A file
  found through a linked directory in `/etc` is exported once, where it lives,
  and an administrator's own directory link is not recreated in the image. The
  scan names each such link; add it to the Containerfile if an application reads
  through it. The system TLS bundle stays at `/etc/ssl/certs`.
- **A link, hard link or bind mount of a machine-state file no longer carries
  its content.** A link, hard link or bind mount of a file such as
  `/etc/hostname` or `/etc/authselect/switchable-auth` under another name, and
  the file such a link points to, were exported as ordinary files holding that
  content. Each is now a withheld row of that file, never exported, so
  `authselect select` on RHEL 10 no longer prints `[error]` lines.
- **DER private keys and PKCS#12 archives are withheld.** With
  `--include-unmanaged`, a private key in DER or BER form (PKCS#8, PKCS#1 RSA,
  DSA, SEC1 EC) or a PKCS#12 archive was copied into the export and the image.
  Each is now withheld by its structure, also under `--no-redaction`. Every
  PKCS#12 archive is withheld, truststores included; supply it at deploy time.
  DER certificates and public keys still ship.
- **Every URL user name is masked.** The user name in any URL reads
  `[REDACTED]` in the snapshot and both exports, so `ssh://git@host/` reads
  `ssh://[REDACTED]@host/`. A kernel argument holding a URL with a user name is
  withheld and listed as owed, and so is a symlink whose target holds one.
  `--no-redaction` keeps them.
- **Only enabling an incompatible package-manager service is locked.** A
  disable or mask of `dnf-makecache.service`, `dnf-makecache.timer` or
  `packagekit.service`, and a drop-in for one, is an ordinary row, carried by
  default. Such a service keeps its inventory entry, so a fleet counts a host
  that leaves it enabled by preset.
- **Refine refuses what contradicts the scan's locks.** Refine no longer
  re-decides a host's or a fleet's defaults when it opens a snapshot; it shows
  what the scan or `aggregate` wrote. It refuses to open or export a snapshot
  whose locks are not the scan's, and refuses every change to a locked row.
  `/etc/fstab` and `/etc/crypttab` are never configuration rows.
- **Including a row that needs confirmation carries an acknowledgement.**
  Refine's API refuses, with 422 `warn_unacknowledged`, any change to what such
  a row ships unless the request sets `acknowledged: true`. The rows are a
  package with no repo source, a host-identity file, and a fleet's differing
  machine-state file or file-context rule. A repo or group switch that includes
  skips and lists them.
- **Refine switches non-RPM items one at a time.** A non-RPM item's switch, and
  "Exclude all" on Software, did not change it, and two items with one name at
  different paths, such as two binaries called `tool`, shared one id. Each is now
  named by its path, its switch changes only it, and an excluded binary loses its
  Containerfile stub.
- **Refine's bulk menu offers "Exclude all" only.** "Include all", its Ctrl or
  Cmd+Shift+A shortcut and the unmanaged file list's "Reset to All" are removed,
  because they included rows that need confirmation with no prompt.
- **Fleet refine's API follows row decisions and group ids.**
  `/api/aggregate/view` replaces row `include`, `locked` and `attention_reason`
  with `disposition`, `level` and `advisories`, drops `is_decision_section`, and
  replaces `summary.informational_variant_count` with
  `summary.variants_without_picker`. Sections and `stats` use `/api/groups` ids:
  `config`, `scheduled_tasks` and `non_rpm_software`; compose rows join
  `containers`. `TunedSelection` no longer takes a profile key. Re-scan the
  hosts and aggregate again.
- **Fleet changes.** Each of these changes what an aggregate carries:
  - Defaults follow every host: a row is included only when every host has it
    and every deciding host included it. A differing config, default target or
    tuned profile carries its most common value, and refine offers the others.
  - Packages absent from any host stay excluded by default. One explicit on some
    hosts and a dependency on others keeps an excluded row with its
    explicit-host count; include it in fleet refine to carry it. An enabled-unit
    owner can override a dependency default only after presence, locks and
    host-fact exclusions allow it.
  - A unit takes the state most hosts have, with a tie going to enabled, then
    disabled, then masked. A host whose unit is at its preset counts with that
    state.
  - Kernel arguments are carried one by one: each operator argument every host
    has, with its most common value, in place of one host's whole command line.
  - Carried files get the owner and group pair most of their hosts have and only
    the mode bits all of them grant. An aggregate used to record no source-host
    ownership. Refine exports the selected or edited version's ownership.
  - A fleet creates local users and groups at the pinned id when hosts hold an
    account at different ids, and never creates a directory account, one that is
    local on some hosts and served by a directory service on others.
  - Machine-state files keep each host's version, excluded, where an aggregate
    withheld every one. Including an identity file asks first.
  - `/etc/hosts` follows the fleet's configuration rules, with differences
    retained as versions, so the kickstart no longer lists every host's lines.
    The most common version is selected, but the path can remain excluded by
    presence, host decisions or per-host content.
  - An aggregate keeps one metadata record per host. The HTML report and the
    refined export are named after the fleet's label.
  - Fleet tarballs carry each input's unmanaged files and repo-less RPMs,
    checked and kept once.
  - When hosts share the selected base image reference, `aggregate` uses the
    newest recorded extraction for the fleet's base facts and RPM baseline,
    rather than the first host by name. Each host's checked base remains
    recorded separately.
  - Fleets compare what they carry: rows that differ only in decisions share a
    version, and ties between payloads use the lower content hash. Unit states
    keep their own tie order. Repository files offer a chooser and diff; default
    targets, tuned profiles, file-context rules and kernel arguments list values
    with their hosts. `inspectah aggregate` warns when inputs were scanned with
    redaction both off and on.

### Users, accounts and ownership

- **System accounts that carried files need get a sysusers file.** An account
  nothing creates is declared in `sysusers/00-<name>.conf` at the source host's
  id, applied before the packages, with the host's login shell or
  `/usr/sbin/nologin`. An account a package creates is left to the package.
- **Carried files keep their mode, owner, group and special bits.** `/etc`
  files were staged at `0644` and owned by root, so a `0600` `sshd_config`
  reached the image readable by everyone, and unmanaged files and directories
  lost their owner, group, setuid, setgid and sticky bits. Each now keeps the
  source host's value, restored with plain `chown` and `chmod` lines. A file
  whose mode the scan did not record is staged at `0600`. A carried directory
  keeps its mode, setgid included, in the export tarball and in
  `inspectah build`.
- **One ownership notice.** The beta.8 list of unmanaged files that lose their
  owner becomes an ownership notice in both audit reports, the refine export's
  warnings and the scan's output, with a count line in the Containerfile. A file
  owned by a local user the kickstart and blueprint do not create falls back to
  `root`, and the notice names it.
- **`/var` directory lines name their accounts.** The export's `/var`
  tmpfiles.d file names each directory's owner and group instead of the host's
  ids, with numbers only for directory-service accounts. An owner the image
  cannot create falls back to `root`, with a notice. A parent such as
  `/var/lib/pgsql` owned by `postgres` at `0700` now gets its own line instead
  of being provisioned as root.
- **`tmpfiles.d` lines get their accounts.** A system account a carried line
  names is created at the source host's id, and a local user the kickstart and
  blueprint create is no longer listed as missing. The notice names only a line
  whose account the image cannot get.
- **The scan names package links an administrator repointed.** When `rpm -Va`
  reports that the target of a link a package ships was changed, the scan says
  so, with the host's target when it can read it. The image gets the package's
  target, so recreate the host's link if you need it.
- **Refine shows each carried file's source-host ownership.** Configuration,
  repository, GPG key, firewall zone, drop-in and unmanaged file rows show the
  owner, group and mode the scan recorded, read-only, and say when the scan
  narrowed a world-writable mode or recorded none.

### SELinux

- **Hand-built SELinux policy modules and permissive domains are carried into
  the image.** custom modules are staged in `selinux/modules/` and loaded with
  `semodule -i`; permissive-domain modules use `semanage permissive`. Identical
  base modules are left alone and listed in the audit report. Conflicting,
  disabled or redacted modules get comments instead. An incomplete policy-store
  inventory withholds the host's modules and any fleet's modules merged with it,
  with a warning.
- **An image from a host that was not enforcing boots permissive.** The scan
  records the mode a host boots with. A permissive or disabled host gets a `sed`
  on `SELINUX=` in `/etc/selinux/config`, under a comment on finding denials and
  returning to enforcing. Disabled hosts also get the relabel steps. Enforcing
  hosts get nothing.
- **SELinux settings the base already has are not written.** The scan reads the
  base image's SELinux store, and booleans, equivalences, port labels and
  modules it already holds are left out; file-context rules are all written. The
  section is plain `semanage` and `setsebool` lines in one policy `RUN`, with the
  mode `sed` on its own `RUN` line. A line that would silently replace or never
  apply is a comment instead.
- **The policy store is never copied as configuration.** On a host whose store
  lives under `/etc/selinux`, the scan collected the store's `active/`,
  `policy/` and `tmp/` files and its lock files as configuration, which would
  have replaced the image's own policy until its next rebuild.
- **Port labels are read on hosts without `semanage`**, from the policy store's
  `ports.local`. "Exclude all" on SELinux and API requests to exclude a port
  label now remove its `semanage port` command from the Containerfile. Compose
  files, module streams and version locks also follow their inclusion
  decisions.
- **The kernel arguments file no longer copies `selinux=0` or `enforcing=0`.**
  Either would have booted every host from the image with SELinux off or
  permissive, whatever its config said.

### Fleets and refine

- **Fleets warn about host changes they drop.** When an aggregate's image leaves
  out a host's own version of a file (not on every host, not included on every
  host, differing per host, or outvoted), `inspectah aggregate` and refine's
  export count them by reason and name the first few. The audit report lists
  each with its hosts.
- **Fleet reports and refine list differing account ids.** both reports list every
  fleet advisory. Accounts whose ids differ appear read-only in refine's Users &
  Groups section with their pinned id, other ids, hosts and directories. The
  audit report, Containerfile and `inspectah aggregate` list them too. Existing
  files keep their old ids; no repair is generated.
- **Fleet refine matches single-host refine.** Fleet sections use the same
  groups and names as a single host, sections absent from the aggregate
  response are omitted, and compose files appear under Containers. A fleet row that offers a decision has its switch in every section,
  and each row and the fleet package list show how many hosts have it, how many
  included it and how many of those by an edit, with its advisories. A unit whose
  hosts hold different states shows the state the fleet keeps and each other
  state, with its own count and hosts.
- **Fleet refine lists an unmanaged file or language environment once**, with
  its versions in the chooser, and an entry that cannot be chosen, such as a
  link, is listed with its target and hosts. It offers a diff only where it can
  show one, and the banner counts the section on screen.
- **Choosing a variant in fleet refine changes the exported file.** For a
  configuration file, drop-in or quadlet whose content differs across hosts, the
  export carries the variant you pick. Picking a language environment's variant
  leaves other ecosystems' environments in that directory alone.
- **The fleet Export dialog counts excluded configs**, and fleet refine's diff
  lines are readable in both themes.
- **A cross-tree symlink no longer counts as an empty file in a fleet.** The
  symlink's host counts as having the path but casts no vote for its content.
- **Refine shows why each row is in or out.** Package, configuration, unit and
  machine-state rows show their lock or default reason, such as "Unknown
  provenance", and their advisories in one list headed "Advisories". Both reports
  name each advisory by its label and give each row's default reason as a
  sentence. The audit report also lists the packages and configuration files left
  out.
- **Refine counts informational rows as informational.** The stats bar's third
  count reads "informational" instead of "advisory", and the Export dialog says
  these rows are listed in the audit report.
- **Turning a repo back on in refine restores its packages.** The package
  selection it had when it was turned off comes back, your earlier choices
  included, instead of every package from it.
- **Refine lists every language environment the export installs.** The Language
  Packages view shows pip virtual environments and npm projects such as
  `/opt/webapp`, and turning one off removes it from the export.
- **Excluding an unmanaged file in refine takes it out of the export.** The
  file used to reach the image anyway.
- **Refine's small fixes.** A default repo's files are no longer struck through,
  and third-party repository names in the package list are readable.

### The Containerfile and the export

- **The Containerfile checks its base once.** One `verify-base.sh` run after the
  packages stops the build only on a fact that would go wrong without an error,
  such as a directory that is a link in the base or an account id another account
  holds. A different release prints a note and the build goes on.
- **Fewer false follow-ups.** The Containerfile no longer asks for an RPM it
  already installs from `repoless-packages/`, no longer lists excluded packages
  under "Manual Follow-up Required", and an upload refine cannot verify no longer
  leaves `systemctl` commands for units whose dependencies are missing.
- **Modified package files are carried whatever `rpm -Va` marks them.** A
  changed `/etc` file its package marks as documentation, license or readme, or
  whose name ends in a space, was not carried.
- **Kernel arguments in `kargs.d` keep the next one apart.** An argument the
  host wrote with an unclosed quote is now written closed, and one no spelling
  can close is left out, with a notice.
- **A commented-out or invalid unit directive no longer marks a `/var`
  directory as created by the unit.** The export now provisions it.
- **`inspectah-users.ks` ends with a newline**, and
  **`kickstart-suggestion.ks` names the scanned release** in its `#version=`
  header instead of `RHEL9` on every host.

### Scan and reports

- **A first scan on RHEL 9 keeps its package groups, and an offline host fails
  fast.** With a cold dnf cache the scan silently recorded no groups. It now
  refreshes dnf metadata once, for up to two minutes. Offline, groups and
  repository checks are reported unknown with a warning, and a package whose
  source lookup fails is marked unknown, not repo-less.
- **Scans are faster on hosts with large `/opt` and home trees.** Only programs
  and libraries are examined now, and the scan reports the same ones.
- **FIPS mode reads "not read" when the scan could not read it**, with a warning,
  instead of reporting FIPS off. A fleet's Section Coverage leaves out hosts
  whose kernel data was not read.
- **A stock iproute2 README is no longer a static route.** Every stock RHEL 9
  and 10 scan reported `/etc/iproute2/README` as a static route file.
- **NVMe host ids are a provisioning step on a RHEL 9 base.** Every machine
  built from the RHEL 9 bootc base shares the NVMe host identity the base ships.
  The Containerfile lists regenerating `/etc/nvme/hostnqn` and `hostid` on each
  machine as a provisioning step.
- **Tool errors are quoted only for a failed pull, redacted.** A failed base
  image pull quotes the last three lines of podman's error with registry
  credentials removed. Other failed steps name how the tool ended without
  quoting it.
- **Base image pulls are sturdier.** A pull no longer crashes on non-ASCII
  output in a terminal, and a dropped download is no longer reported as an
  authentication failure.
- **Redaction placeholders are numbered within each file**, so
  `REDACTED_PASSWORD_1` in one file says nothing about another, and one file
  redacted on two hosts reads alike on both.

### Security

- **Unmanaged file hashes no longer reveal redacted secrets.** With
  `--include-unmanaged`, the snapshot kept a SHA-256 of each file as read on the
  host, so anyone who knew the rest of a redacted or withheld file could test
  guesses of its secret. The hash now covers only the copy the export ships.
  Treat snapshots and tarballs from earlier releases as sensitive and re-scan the
  host.

### Known limitations

These have workarounds and are planned for a later release.

- **Redaction, kernel command lines**: a command line embedded in another file, such as `kernel_cmdline=` in `/etc/dracut.conf.d`, can keep part of a credential after partial replacement, so review those files before sharing an export. A `rd.luks.key=` value that starts with a Unicode space is not redacted; it is a key-file path, not the key.
- **Redaction, shell-quoted values**: a value written with shell escaping or `$'...'` quoting, such as `GRUB_CMDLINE_LINUX="rd.iscsi.password=\"a b\""` in `/etc/default/grub`, can be only partly redacted in the snapshot. Review such files before sharing an export.
- **Redaction, repositories and `--no-redaction`**: redaction can remove URL text or configuration syntax as well as credentials. Inspect the exported `.repo` files and restore non-secret text before building. A package whose usable repository route is lost gets a `FIXME` naming a switch that restores it or an RPM upload. `--no-redaction` keeps credentials in exports.
- **Redaction, quoted and XML values**: redaction replaces a value up to the next whitespace, so a closing quote or tag touching it goes too. Tomcat's `<Resource password="p"/>` loses its `"/>`, and a JSON string under a credential key loses its quotes. Restore the closing quote or tag by hand in the exported file.
- **Redaction, URL passwords and later `@` characters**: a URL password is masked through the last `@` of its authority, which ends at the first `/`, `?`, `#` or whitespace. A later `@` before one of those, as in `https://u:p@host,notify=a@b`, makes the mask consume the host and the non-secret text between. No secret is exposed, but check the exported line and restore the text.
- **`/etc/default/grub`**: the file is never copied. It gets an advisory when it sets arguments kargs.d does not carry, or when the scan cannot compare it confidently, as with shell constructs the reader does not model. Review the file and put any additional required arguments in a kargs.d file yourself.
- **Unmanaged files under `/opt` and `/srv`**: binary OpenPGP packets are not detected, though PEM keys are. A PEM key with odd line breaks (`&#10;`, `%0A`, `<br>`), a UTF-16, compressed or double-encoded file, or a key cut off below the minimum length can also be missed. A file can change between the check and the copy.
- **ACLs and file capabilities**: neither is carried. Stock RHEL 10.2 has no `acl` package, so the ownership notice says `getfacl` is not installed and ACLs were not checked there. Install `acl` on the source host before scanning.
- **Directory owner and mode on a deployed host**: bootc takes a directory's owner and mode from the first image layer that holds it. A directory the base or a package already holds keeps their metadata, and the ownership notice names each one. Set the owner or mode on the deployed host, or with a `tmpfiles.d` line in the image.
- **Users and groups after a local change**: with local user delivery set to Image, users and groups are written to `/etc/passwd` and `/etc/group` at build time. A host that changed either file locally, for example with `useradd`, keeps its own copy on `bootc upgrade` and misses later additions. `bootc container lint` warns about this as its `sysusers` lint.
- **System accounts**: a fleet does not compare system accounts, so a fleet image keeps the base image's. An account a package creates keeps the base image's uid and gid, which can differ from the host's; to pin one, add a `sysusers/00-<name>.conf` file before the package. A system account's password is never carried, and the audit report lists it. A user whose primary group only a package creates is not declared.
- **Fixed-id accounts under Provisioning delivery**: the installer decides the order it creates accounts in, so an account it allocates automatically can take an id a later account is pinned to. Use Image delivery, which creates every account before the packages with fixed ids first, or create the pinned accounts first in your own provisioning.
- **Fleet refine, users and groups**: Users & Groups lists accounts whose ids differ, read-only, and has no switch and no setting for local user delivery. Edit the exported `inspectah-users.ks`, `inspectah-users.toml` or Containerfile by hand, or refine a single host's scan.
- **Fleet refine, kernel arguments and values**: System Tuning lists each kernel argument with its values and hosts but offers no switch or value choice, so edit `config/usr/lib/bootc/kargs.d/inspectah-migrated.toml` by hand. The default target and tuned profile offer only the values the hosts set, or the image's default, and a differing SELinux file-context rule can only be left out or included with its most common value.
- **Fleet SELinux booleans**: a boolean some hosts set on and others off has no row and is not in the image; the aggregate lists it as a conflict with the hosts on each side. Set it in the Containerfile with `setsebool -P`.
- **Fleet configs most hosts changed**: a row for a modified package file shows, for example, 18/20 and is excluded with "Not on every host", because a scan records no row for an unchanged package file and the count cannot say whether the other hosts hold the packaged file or none. Include the row in refine if the packaged copy may be replaced.
- **"Exclude all" on SELinux, single host**: it also excludes the host's file-context rules, which that view shows read-only. Undo it, then exclude the other rows one at a time.
- **Offline hosts**: on a host that cannot refresh its dnf metadata, groups and repository checks are reported unknown, with a warning, and no package is marked repo-less on that evidence. Give the host repository access, run `dnf makecache` and re-scan.
- **Repositories on other distributions**: on a host that is not RHEL, CentOS or Fedora, such as AlmaLinux or Rocky Linux, inspectah treats the build's dnf version as unknown. It can then require a key the build would not check, and an installable package can get an upload `FIXME`. Check the Containerfile's `FIXME` lines before building.
- **Repositories, repeated signature options**: inspectah uses the last assignment across `gpgcheck` and `pkg_gpgcheck`, but dnf 5 updates each name's value and applies the names in first-occurrence order. On Fedora, a section that mixes the two names with repeats can fail the build for a missing key or leave out an installable package. Use one signature option per section before scanning.
- **When `rpm -Va` fails**: the scan warns, on stderr, in the audit report and in the refine export, but on Fedora a stock repo file is still not counted as the base image's, so excluding it can leave its packages with an upload `FIXME`. Resolve the failure and re-scan.
- **Packages and units**: an enabled unit's owner whose dependencies need a repo disabled on the host is not carried by default. The notice names it and says why, and you can include it. Refine rows do not show the hold reason; the Containerfile and the audit report do. Guarded unit commands are not shown in refine.
- **Package dependencies**: `Supplements` conditions are judged on the source host, and the dnf fallback ignores weak dependencies. Review the built image's packages and unit commands, and include any required package the export leaves out.
- **`/etc/crypttab`**: storage does not parse encrypted-volume mappings, and the file is never a configuration row. Provide any encrypted-volume configuration yourself.
- **Timezone**: the recorded value has no export command, and `/etc/localtime` is not copied. Set the timezone in the image. Locale settings are carried.
- **`tmpfiles.d` lines owned by a skipped account**: a carried line whose user or group the image cannot create is still skipped at boot, now with a notice in every report. Its directory may not be created at all. Create the account, change the owner in the Containerfile, or create the directory yourself.
- **`/srv` mount units**: a mount unit for `/srv` is carried under its original name with an advisory, not rewritten. `/srv` is a symlink into `/var` on the bootc base images, so rename the unit to `var-srv.mount` and set `Where=/var/srv`.

### Schema version

Schema version is **38**, up from 31 in v0.9.0-beta.8. Earlier snapshots do not
load.

### Binaries

Pre-built binaries for 3 platforms:
- `inspectah-darwin-arm64` -- macOS on Apple Silicon
- `inspectah-linux-arm64-bin` -- Linux on ARM64 (static musl binary)
- `inspectah-linux-amd64` -- Linux on x86_64 (static musl binary)

**Full changelog:** https://github.com/marrusl/inspectah/compare/v0.9.0-beta.8...v0.9.1-beta.1
