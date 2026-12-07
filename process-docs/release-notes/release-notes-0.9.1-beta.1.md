# Release Notes: v0.9.1-beta.1

## What's new in v0.9.1-beta.1

This release makes the image a closer copy of the host and makes fleets honest
about what they merge. Carried files keep their owner, group, mode and special
bits, users and system accounts are carried one by one instead of by copying
`/etc/passwd`, and hand-built SELinux policy modules reach the image. A fleet
now follows every host: defaults need every host to agree, differing files keep
each version with its hosts, and ownership, accounts, kernel arguments and
unmanaged files are merged and reported per host. Refine shows why each row is
in or out, refuses changes the scan locked, and asks before it includes a row
that needs confirmation. The Containerfile checks its base once, with one
`verify-base.sh` run. The snapshot schema is now 38.

### Breaking changes

inspectah has no backwards-compatibility promise before 1.0. Each item below
means: re-scan the host, and aggregate again for a fleet.

- **Snapshot schema 38.** An earlier snapshot no longer loads in `refine` or
  `aggregate`. The snapshot now records each carried file's owner, group and
  mode, the base image's release, accounts, directories and locale, the host's
  system accounts, locale settings, boot mode, policy modules and whether its
  policy store was read in full. The
  snapshot schema reference, `docs/reference/snapshot-schema.md`, lists the
  changes.
- **The default base image is `:latest`.** The Containerfile builds `FROM` the
  `latest` tag for the host's major release, such as `rhel10/rhel-bootc:latest`,
  in place of a pinned minor. A comment names the release and digest it was
  checked against. Name a minor with `--base-image` to pin it.
- **A scan's defaults match an untouched refine export.** The scan tarball
  leaves out what refine left out on opening a scan: a package that is not a
  leaf, one nothing installed needs, one from no repo, one marked for review,
  anaconda's installer defaults, a configuration file left by a removed package
  and a low-confidence language environment. Each says why. Without a base
  image every added package is marked for review.
- **Package groups install only what the host has.** A `dnf group install` line
  appears only when the scan read the group's definition completely and every
  mandatory and default package is installed and included. Any other group is
  installed package by package, with a comment saying why.
- **Files under a directory link are carried only at their real path.** A file
  found through a linked directory in `/etc` is exported once, where it lives,
  and an administrator's own directory link is not recreated. The scan names
  each such link; add it to the Containerfile if an application reads through
  it.
- **Links and bind mounts of machine-state files no longer carry content.** A
  symlink, hard link or bind mount of a file such as `/etc/hostname`, and the
  file such a link points to, was exported as an ordinary file holding that
  content. Each is now a withheld row of that file and is never exported.
- **DER private keys and PKCS#12 archives are withheld.** With
  `--include-unmanaged`, a private key in DER or BER form (PKCS#8, PKCS#1 RSA,
  DSA, SEC1 EC) or a PKCS#12 archive was copied into the export and the image.
  Each is now withheld by its structure, also under `--no-redaction`. Every
  PKCS#12 archive is withheld, truststores included, because encryption hides
  whether it holds a key; supply it at deploy time. DER certificates and public
  keys still ship.
- **Every URL user name is masked.** The user name in any URL reads
  `[REDACTED]` in the snapshot and both exports, whatever it looks like, so
  `ssh://git@host/` reads `ssh://[REDACTED]@host/`. A kernel argument holding a
  URL with a user name is withheld and listed as owed, and so is a symlink whose
  target holds one. `--no-redaction` keeps them.
- **Only enabling an incompatible package-manager service is locked.** A
  disable or mask of `dnf-makecache.service`, `dnf-makecache.timer` or
  `packagekit.service`, and a drop-in for one, is an ordinary row, carried by
  default. A row that would enable one stays locked.
- **The `/var` tmpfiles.d file is `migrated-var.conf`.** The export ships its
  `/var` directory lines as `/usr/lib/tmpfiles.d/migrated-var.conf`, in place of
  `inspectah-var.conf`.
- **Refine refuses what contradicts the scan's locks.** Refine no longer
  re-decides defaults or re-locks rows when it opens a snapshot; it shows what
  the scan or `aggregate` wrote. It refuses to open, resume or export a snapshot
  whose locks are not the scan's, and refuses every change to a locked row.
  `/etc/fstab` and `/etc/crypttab` are never configuration rows.
- **Including a row that needs confirmation carries an acknowledgement.**
  Refine's API refuses, with 422 `warn_unacknowledged`, any change to what such
  a row ships unless the request sets `acknowledged: true`. The rows are a
  package with no repo source, a host-identity file, and a fleet's differing
  machine-state file or file-context rule. A saved session holding such a
  change, or an include batch, no longer resumes.
- **Saved refine sessions with some changes no longer resume.** This covers a
  change to the tuned profile row, and a change to a non-RPM item. A non-RPM
  item is now named by its path, so two binaries called `tool` at different
  paths are two rows, its switch changes only it, and an excluded binary loses
  its Containerfile stub.
- **Fleet refine's API uses the groups' section ids.** `/api/aggregate/view`
  names its sections, their `stats` and the banner's items by the ids
  `/api/groups` lists: `configs` is now `config`, `scheduled` is
  `scheduled_tasks` and `nonrpm` is `non_rpm_software`, and the `compose`
  section is gone, its rows sent in `containers`. The summary's
  `variant_count_without_picker` becomes `variants_without_picker`, a count per
  section. Update anything that reads the old fields.
- **Fleet changes.** Each of these changes what an aggregate carries:
  - Defaults follow every host: a row is included only when every host has it
    and every deciding host included it. A differing config, default target or
    tuned profile carries its most common value.
  - A package is included only when it is explicit on every host. One installed
    as a dependency on some hosts keeps its row, excluded.
  - A unit takes the state most hosts have, with a tie going to enabled, then
    disabled, then masked. A host whose unit is at its preset counts with that
    state.
  - Kernel arguments are carried one by one: each operator argument every host
    has, with its most common value, in place of one host's whole command line.
  - Carried files get the owner and group most of their hosts have and only the
    mode bits all of them grant. An aggregate used to record no ownership, so
    carried files were `root`-owned at `0600`.
  - A fleet creates local users and groups at the pinned id when hosts hold an
    account at different ids, and never creates a directory account, one that is
    local on some hosts and served by a directory service on others.
  - Machine-state files keep each host's version, excluded, where an aggregate
    withheld every one. Including an identity file asks first.
  - `/etc/hosts` is an ordinary configuration file, so the kickstart no longer
    lists every host's lines.
  - An aggregate keeps one metadata record per host. The HTML report and the
    refined export are named after the fleet's label, and the README and
    kickstart name no single host.
  - Fleet tarballs carry each input's unmanaged files and repo-less RPMs,
    checked and kept once.
  - Fleet refine lists each unit state with its hosts, in place of one combined
    "another state" list.
  - An enabled incompatible service keeps its inventory entry, so a fleet counts
    a host that leaves `dnf-makecache.timer` enabled by preset.

### Users, accounts and ownership

- **Account files are no longer copied whole.** A host's edited `/etc/passwd`,
  `/etc/shadow`, `/etc/group`, `/etc/gshadow`, `/etc/subuid` or `/etc/subgid`
  replaced the base image's accounts. The users section now carries local users,
  hand-added system accounts, shell, home and group changes, subordinate ids and
  group administrators. The audit report lists what it does not carry, such as a
  system account's password. The Containerfile writes the host's `LANG` and
  `LC_*` where they differ from the base.
- **Every local user is delivered by the kickstart and blueprint.** The per-user
  Containerfile strategy and the per-user include on a single host are gone. One
  switch on the users section, Provisioning by default, can also create every
  local user in the Containerfile, for testing; it warns that this is not for
  production.
- **System accounts that carried files need get a sysusers file.** An account
  nothing creates is declared in `sysusers/00-<name>.conf` at the source host's
  id, applied before the packages, with the host's login shell or
  `/usr/sbin/nologin`. An account a package creates is left to the package.
- **Carried files keep their owner, group, mode and special bits.** Carried
  `/etc` files, repository files, GPG keys, firewall zones, drop-ins and
  quadlets were all staged at `0644` and owned by root, so a `0600`
  `sshd_config` or a `0640` `named.conf` reached the image readable by
  everyone. Each now keeps the source host's mode, and the Containerfile
  restores owners and special bits with plain `chown` and `chmod` lines. A file
  whose mode the scan did not record is staged at `0600`. A carried directory
  keeps its mode, setgid included.
- **One ownership notice.** The beta.8 list of unmanaged files that lose their
  owner becomes an ownership notice in both audit reports, the refine export's
  warnings and the scan's output. A file owned by a local user the kickstart and
  blueprint create is owned by number; one owned by a user they do not create
  falls back to `root`, and the notice names it.
- **`/var` directory lines name their accounts.** The export's `/var`
  tmpfiles.d file names each directory's owner and group instead of the host's
  ids, with numbers only for directory-service accounts. A parent such as
  `/var/lib/pgsql` owned by `postgres` at `0700` now gets its own line instead
  of being provisioned as root.
- **`tmpfiles.d` lines get their accounts.** A system account a carried line
  names is created at the source host's id. The notice names only a line whose
  account the image cannot get.
- **The scan names package links an administrator repointed.** When `rpm -Va`
  reports that the target of a link a package ships was changed, the scan says
  so, with the host's target when it can read it. The image gets the package's
  target, so recreate the host's link if you need it.
- **Refine shows each carried file's source-host ownership.** Configuration,
  repository, GPG key, firewall zone, drop-in and unmanaged file rows show the
  owner, group and mode the scan recorded, read-only, and say when the scan
  narrowed a world-writable mode or recorded none.

### SELinux

- **Hand-built SELinux policy modules and permissive domains are carried.** The
  export holds each module's text in `selinux/modules/`, and the Containerfile
  loads them with `semodule -i`. A module the base already has, one redaction
  changed, and one a fleet's hosts disagree on are named in a comment instead. A
  host whose policy store was not read in full carries no module, and a warning
  names the hosts.
- **An image from a host that was not enforcing boots permissive.** The scan
  records the mode a host boots with. A permissive or disabled host gets a `sed`
  on `SELINUX=` in `/etc/selinux/config`, under a comment on finding denials and
  returning to enforcing. Disabled hosts also get the relabel steps. Enforcing
  hosts get nothing.
- **SELinux settings the base already has are not written.** The scan reads the
  base image's SELinux store, and booleans, equivalences, port labels and
  modules it already holds are left out. A line that would silently replace or
  never apply is a comment instead.
- **The policy store is never copied as configuration.** On a host whose store
  lives under `/etc/selinux`, the scan collected the store's `active/`,
  `policy/` and `tmp/` files as configuration, which would have replaced the
  image's own policy until its next rebuild.
- **Port labels are read on hosts without `semanage`**, from the policy store's
  `ports.local`, and excluding a port label in refine now removes it from the
  export.
- **The kernel arguments file no longer copies `selinux=0` or `enforcing=0`.**
  Either would have booted every host from the image with SELinux off or
  permissive, whatever its config said.

### Fleets and refine

- **Fleets warn about host changes they drop.** When an aggregate's image leaves
  out a host's own version of a file, `inspectah aggregate` and refine's export
  count them by reason and name the first few. The audit report lists each with
  its hosts, so a hardened host in a minority is not dropped silently.
- **The reports list a fleet's advisories and accounts whose ids differ.** For
  each account whose ids differ, the audit report, a Containerfile comment,
  `inspectah aggregate`, refine's export and its Users & Groups give its pinned
  id, other ids and directories. On a host keeping its own state, files there
  keep the old id; neither the pinned id nor a tmpfiles.d `d` line re-owns them.
  No repair is generated.
- **A fleet keeps every version and value with its hosts.** Repo files keep one
  row per version, offered in the Repositories bar with their hosts and a diff,
  and the export ships the chosen one. The default target, the active tuned
  profile, each SELinux file-context rule and each kernel argument keep every
  value the hosts set, listed in refine with their hosts.
- **A fleet compares what ships.** Two hosts whose cron job, flatpak or other
  row differs only in what someone decided about it hold one version, and a tie
  between versions goes to the lower content hash, not to the first host by
  name. `aggregate` warns when some hosts were scanned with redaction off and
  others with it on.
- **Fleet refine matches single-host refine.** The sidebar uses the same groups
  and names, each row has its switch, and each row and the fleet package list
  show how many hosts have it, how many included it and how many by an edit,
  with its advisories. Unmanaged files, language environments and non-RPM items
  appear once, with their versions in the chooser. Choosing a variant of a
  configuration file, drop-in or quadlet now changes the exported file.
- **Refine shows why each row is in or out.** Package, configuration, unit and
  machine-state rows show their lock or default reason, such as "Unknown
  provenance", and their advisories in one list headed "Advisories".
- **Refine's bulk menu offers "Exclude all" only.** "Include all", its shortcut
  and the unmanaged file list's "Reset to All" are removed, because they
  included rows that need confirmation with no prompt.
- **Turning a repo back on in refine restores its packages.** The package
  selection it had when it was turned off comes back, your earlier choices
  included, instead of every package from it.
- **Refine lists every language environment the export installs.** The Language
  Packages view shows pip virtual environments and npm projects such as
  `/opt/webapp`, and turning one off removes it from the export.
- **Excluding an unmanaged file in refine takes it out of the export.** The
  file used to reach the image anyway.

### The Containerfile and the export

- **The Containerfile checks its base once.** It drops its account, sysusers,
  directory, link-check and id-guard blocks. One `verify-base.sh` run after the
  packages stops the build only on a fact that would go wrong without an error,
  such as a directory that is a link in the base or an account id another
  account holds. A different release prints a note and the build goes on.
- **Plainer lines.** Unit-state commands are written plain,
  `policycoreutils-python-utils` is installed only when the base lacks it, and
  `migrated-var.conf` leaves out caches and dnf state. The Static Routes and
  Firewall Configuration sections, which only listed what other lines already
  carry, are gone.
- **Fewer false follow-ups.** The Containerfile no longer asks for an RPM it
  already installs from `repoless-packages/`, no longer lists excluded packages
  under "Manual Follow-up Required", and an upload refine cannot verify no
  longer leaves `systemctl` commands for units whose dependencies are missing.
- **An untouched refine export matches the scan tarball.** Both carry the
  `schema/` placeholder and `compose/` files, and a repo-less package left
  excluded keeps its cached RPM in the export.
- **The system TLS bundle stays at `/etc/ssl/certs`.** A CA file added through
  that path was also exported under it, and the build replaced the image's link
  with a directory holding only that file. The file is now carried only at
  `/etc/pki/tls/certs`.
- **No `[error]` lines from `authselect select` on RHEL 10.** The export no
  longer copies `/etc/pam.d/switchable-auth` as a regular file.
- **Modified package files are carried whatever `rpm -Va` marks them.** A
  changed `/etc` file its package marks as documentation, license or readme, or
  whose name ends in a space, was not carried.
- **Kernel arguments in `kargs.d` keep the next one apart.** An argument the
  host wrote with an unclosed quote is now written closed, and one no spelling
  can close is left out, with a notice.
- **`inspectah-users.ks` ends with a newline**, and
  **`kickstart-suggestion.ks` names the scanned release** in its `#version=`
  header instead of `RHEL9` on every host.

### Scan and reports

- **A first scan on RHEL 9 keeps its package groups, and an offline host fails
  fast.** With a cold dnf cache the scan silently recorded no groups. It now
  refreshes dnf metadata once, for up to two minutes. Offline, groups and
  repository checks are reported unknown with a warning, and a package whose
  source lookup fails is marked unknown, not repo-less.
- **Scans are faster on hosts with large `/opt` and home trees.** Looking for
  unpackaged programs took minutes on a host with Python environments or
  rootless podman storage. Only programs and libraries are examined now, and the
  scan reports the same ones.
- **Reports name each advisory by its label** and give each row's default reason
  as a sentence. The audit report also lists the packages and configuration
  files left out.
- **FIPS mode reads "not read" when the scan could not read it**, with a warning,
  instead of reporting FIPS off.
- **A stock iproute2 README is no longer a static route.** Every stock RHEL 9
  and 10 scan reported `/etc/iproute2/README` as a static route file.
- **NVMe host ids are a provisioning step on a RHEL 9 base.** Every machine
  built from the RHEL 9 bootc base shares the NVMe host identity the base ships.
  The Containerfile now lists regenerating `/etc/nvme/hostnqn` and `hostid` on
  each machine as a provisioning step, and no longer counts them as recreated.
- **Tool errors are quoted only for a failed pull, redacted.** A failed base
  image pull quotes the last three lines of podman's error with registry
  credentials removed. Other failed steps name how the tool ended without
  quoting it.
- **Base image pulls are sturdier.** A pull no longer crashes on non-ASCII
  output in a terminal, and a dropped download is no longer reported as an
  authentication failure.

### Security

- **Unmanaged file hashes no longer reveal redacted secrets.** With
  `--include-unmanaged`, the snapshot kept a SHA-256 of each file as read on the
  host, so anyone who knew the rest of a redacted or withheld file could test
  guesses of its secret. The hash now covers only the copy the export ships.
  Snapshots and tarballs from earlier releases may hold such a hash: treat them
  as sensitive and re-scan the host.
- **Redaction placeholders are numbered within each file**, so
  `REDACTED_PASSWORD_1` in one file says nothing about another, and one file
  redacted on two hosts reads alike on both.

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
