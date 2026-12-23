# Release Notes: v0.9.1-beta.4

## What's new in v0.9.1-beta.4

**Re-scan every host and aggregate fleets again.** The snapshot schema is now
42, and snapshots, saved refine sessions and aggregates from v0.9.1-beta.3 and
earlier do not load.

The schema changed because of fleet users: an aggregate gave each local user the
first host's password, shell, home and SSH keys, even when the other hosts
disagreed. This release also redacts credentials that earlier scans missed, so
review any scan bundle you have already shared. Kept SSH keys can now go into
the image, refine checks and keeps the RPMs you upload, and several files and
units that were lost on the way to the image are now carried.

### Breaking changes

inspectah has no backwards-compatibility promise before 1.0. Re-scan each host,
and aggregate again for a fleet, before using anything below.

- **Fleet users no longer take one host's password, shell, home or keys.** Where
  the hosts disagree on one of these for a local user, the aggregate now takes
  the value that grants least: no password, `/usr/sbin/nologin`, `/home/<name>`
  or no SSH keys. A user the hosts disagree about for sudo is listed without it,
  which changes no sudoers file. A warning and the audit report name each user
  and setting. Fleet refine has no controls for users, so set the value you want
  in the exported files.
- **Kept SSH keys go into the image under Image delivery.** With Local user
  delivery set to Image, keys kept with `--preserve ssh-keys` are now part of the
  image: the first boot creates each user's `authorized_keys`, unless the file
  already exists. `inspectah-users.ks` and `inspectah-users.toml` no longer carry
  those keys. Anyone holding a kept key can log in to every machine built from
  the image, so use this for test machines only. Refine now names the users the
  image creates with neither a password nor a key, who could not log in.
- **The refine API changed.** Scripts that call it need these updates:
  - The view response sends `credentials_in_image`, with `hashes` and `keys`, in
    place of `preserved_hash_in_image`.
  - An uploaded RPM is removed with `DELETE /api/upload-rpm/{name}/{arch}`, such
    as `/api/upload-rpm/nginx/x86_64`. The old one-part path gets 404 and leaves
    the upload in place.
  - `host_version` and `uploaded_version` start with the epoch when it is not 0,
    as in `1:2.4-1.el9`.
  - An entry in the `x-export-warnings` header can have a `key` in place of
    `text`, such as `image_holds_kept_ssh_keys`.
  - A path under `/api/` that does not exist gets 404 with a JSON error, where it
    got 200 and the app's page.
  - An Exclude all on a section with no row it can change gets 422.
- **`rpm.dnf_history_removed` is gone from the snapshot.** It was always an empty
  list. Configs a removed package left behind are now listed as Orphaned in
  Configuration Files instead.

### Security

**Re-scan, and review scan bundles you shared earlier.** Change any password or
credential you find in one.

- **Older password hash formats are redacted.** Hashes in traditional DES,
  bigcrypt, BSDI extended DES, bcrypt `$2x$` and NT `$3$` formats could survive
  in collected configuration, such as an `.htpasswd` or a kickstart file. A hash
  in an `/etc/passwd` or `/etc/group` row survived too. All are now replaced.
- **rpm's copies of INI-style files are redacted like the originals.** In a copy
  such as `app.ini.rpmsave`, a password with a space in it kept the part after
  the space, and one that starts with a word such as `files` was kept whole.
- **Account backups and copies of protected files stay out of scans.** A scan
  could keep the password hashes in a backup such as `/etc/shadow-`, or the
  content of a copy such as `/etc/chrony.keys.rpmsave`. On RHEL, released
  versions could reach one only through a link in `/etc`.
- **Credentials in JSON-escaped URLs are masked.** A URL written as
  `https:\/\/user:pass@host` kept its user name and password in config files,
  unmanaged files and `package.json` registry values, and in the scan warning and
  audit report when a `gpgkey=` was written that way.

### Refine: uploaded RPMs

- **An upload is identified by its header, not its filename.** A source RPM, a
  file that is not an RPM, or a different package than its name says is refused
  with the reason. It used to be exported in that package's place.
- **An upload survives a page reload.** The package still reads "RPM provided"
  and the upload can still be removed. After a reload it used to look like a
  package with no repo, with no way to remove the file.
- **A matching upload clears the "Unknown provenance" warning.** Including the
  package no longer asks for confirmation. The warning comes back if the upload
  is removed or its file is lost.
- **Packages from disabled repos can be given an RPM.** A package installed from
  a repo the host keeps disabled had no row in Packages when its `.repo` file was
  missing, excluded or had no source. It now has a row with an upload button.

### Containerfile and image

- **User units enabled for every user stay enabled.** An administrator's unit in
  `/etc/systemd/user/` that was enabled with `systemctl --global enable` lost its
  enablement in the image. The Containerfile now runs the same command.
- **A mount unit under `/srv` now mounts.** The base image links `/srv` into
  `/var`, and systemd refuses a mount point that passes through a link. A unit
  such as `srv.mount` is now copied as `var-srv.mount` with `Where=/var/srv`, and
  enabled if it was enabled on the host. When inspectah is not sure of the new
  name, it keeps the old one and advises you to rename it. See
  [Mount findings](https://github.com/marrusl/inspectah/blob/main/docs/reference/inspector-coverage.md#mount-findings).
- **Subscription builds work from a refine export.** The export of a
  `--preserve subscription` scan left out the `subscription/` directory, so
  `inspectah build` had nothing to mount when run off a RHEL host. It is now
  included. The printed `podman build` command also runs: its mount paths were
  relative, which podman refuses.
- **Images no longer carry the build host's Red Hat repo list.** A build on an
  entitled host left a copy in `/var/lib/rhsm`, naming that host's entitlement
  certificate. The install step now removes it.
- **AlmaLinux and Rocky Linux bases follow the same repo rules as RHEL.** A
  package from a repo with `gpgcheck=0`, whose key was not carried, was left as an
  upload FIXME on these bases. It now installs, as it does on a RHEL base.

### Scan

- **Orphaned configs are found on RHEL.** On RHEL 9 and 10 the scan read no
  removed package from `dnf history`, so a config a removed package left behind,
  such as `/etc/rsyslog.conf.rpmsave`, was never listed as Orphaned. It now is,
  and it stays out of the image unless you include it.
- **Admin files are no longer skipped as distro files.** Unowned files in
  `/etc/systemd/sleep.conf.d/` and `/etc/dnf/protected.d/`, along with
  `/etc/depmod.d/*-dist.conf` and a few other paths, were left out. An image could
  suspend where the host had `AllowSuspend=no`. They are now carried.
- **Registration alone no longer marks `rhsm.conf` as modified.** Every registered
  RHEL host showed the file as an operator change and carried it into the image. A
  real proxy or Satellite setting still shows.
- **Accounts with an older password hash read as having a password.** A user with
  a DES, bigcrypt or BSDI hash read "unknown", and `--preserve password-hashes`
  did not keep the hash. It now does.

### Known limitations

- **Fedora: dnf 5 history and installed groups are not read.** Nothing warns
  about it, so a Fedora scan that lists no orphaned configs and no package groups
  does not mean the host has none. `/etc/dnf/versionlock.toml` is carried as a
  config file but is not recognized as a version lock. RHEL and CentOS Stream use
  dnf 4 and are not affected.
- **Vendor user units enabled for every user are not covered.** Only an
  administrator's units in `/etc/systemd/user/` keep their enablement. Enable the
  others in the Containerfile by hand.
- **Some key settings always need review.** A bare `key=`, or one such as
  `rd.luks.key=/keyfile`, in kernel module or initramfs config is always flagged
  in the secrets review, and the scan is labelled partially redacted, even when
  the value was already replaced.
- **Two exports of one scan are not identical archives.** The snapshot inside is
  now the same byte for byte, but the archive's file times still differ.

### Schema version

Schema version is **42**, up from 41 in v0.9.1-beta.3. Earlier snapshots do not
load.

### Binaries

Pre-built binaries for 3 platforms:
- `inspectah-darwin-arm64` -- macOS on Apple Silicon
- `inspectah-linux-arm64-bin` -- Linux on ARM64 (static musl binary)
- `inspectah-linux-amd64` -- Linux on x86_64 (static musl binary)

**Full changelog:** https://github.com/marrusl/inspectah/compare/v0.9.1-beta.3...v0.9.1-beta.4
