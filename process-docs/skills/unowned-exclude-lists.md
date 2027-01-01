# The unowned exclusion lists never see a package's regular files

`UNOWNED_EXCLUDE_EXACT`, `UNOWNED_EXCLUDE_GLOBS` and
`UNOWNED_EXCLUDE_PREFIX` (`crates/collect/src/inspectors/config/walk.rs`)
are consulted in two places in `config/mod.rs`: the walk's unowned
branch, after `rpm_va_paths`, `is_rpm_owned` and
`is_rpm_owned_via_symlink` have all declined the file, and the `%ghost`
branch (with `classify_ghost` in `ghost.rs`), whose files `rpm -V` does
not check for content. Directory links the walk records go through the
same test (`is_excluded_unowned_path`). A file a package ships as a
regular file, modified or not, never reaches them.

## Why it matters

An entry written "for the distro files" does the opposite of what it
names. A distro-shipped `/etc/depmod.d/*-dist.conf` or
`/etc/modprobe.d/*-blacklist.conf` is a regular package-owned file, and
no package on RHEL 9.8 or 10.2 ghosts one
(`testdata/fixtures/config/ghost/`), so the only files those globs ever
dropped were ones the admin or a third-party scriptlet wrote. Both were
removed: a dropped blacklist changes which driver binds in the image,
and a dropped depmod.d file changes which module wins a name collision,
with nothing on screen saying so.

## The rule for a new entry

An entry belongs in these lists only when something writes unowned or
`%ghost` files at that path that are not configuration:

- a generator or scriptlet that writes there at install or run time,
  often as a `%ghost` file (`update-ca-trust`, `update-crypto-policies`,
  `systemd-hwdb`, `semodule`, LVM's archive and backup, firewalld's
  `.xml.old` copies),
- host identity written at registration (`/etc/pki/product/`,
  `/etc/rhsm/facts/`),
- a generated certificate whose key is never carried, when the service
  fails on the certificate alone (`localhost.crt`, which `httpd-init` has
  `sscg` make). An administrator can put a file of their own at such a
  path, so the scan warns when it leaves one out,
- or state another section owns (systemd `.wants`, `.requires` and
  `.upholds` links).

Name the generator in a comment beside the entry. "The distro ships
files here" is never the reason, because those files never reach the
list. When removing an entry, leave a comment at the removal site and an
inspector-level test that an unowned file matching the old pattern is a
config entry, so the pattern is not re-added.

## Entries checked on real hosts

A read-only rpm check on clean RHEL 10.2 and RHEL 9.8 hosts
(2026-12-19, both reverted to their clean snapshots afterwards) settled
the entries that had come in on a claim that RHEL 10 ships them unowned:

| Entry | What the hosts had | Result |
|---|---|---|
| `/etc/dnf/protected.d/*` | regular files owned by grub2, redhat-release, setup, shim, sudo, systemd, yum, dnf-data and selinux-policy-targeted on both; no `%ghost` | removed |
| `/etc/profile.d/gnupg2.*` | regular gnupg2 files on RHEL 10; absent on RHEL 9 | removed |
| `/etc/logrotate.d/kvm_stat` | a regular kernel-tools file (flags `cn`) on both | removed |
| `/etc/sysconfig/network-scripts/readme-*` and the exact `readme-ifcfg-rh.txt` | `readme-ifcfg-rh.txt` only, on RHEL 9, a regular NetworkManager file | removed |
| `/etc/dconf/db/distro.d/*` and `locks/*` | on RHEL 10, `20-authselect`, an unowned link to `/etc/authselect/dconf-db` that authselect writes | kept, authselect named beside it |

A `*` in these lists also matches a `/`. For files directly in one directory,
test the name, as `is_quadlet_network_store` does for
`/etc/containers/networks/systemd-<unit>.json`. It reads the name only, so a
network made by hand under such a name is dropped as well, which
`docs/reference/inspector-coverage.md` lists as a limit.

`/etc/systemd/sleep.conf.d/*` was removed in the same change. It came in
as noise seen on one live run, which names no generator, and what it
dropped was an admin's `[Sleep]` drop-in such as `AllowSuspend=no`, so
the image could suspend where the host did not. A file seen on a live
host is not a reason either: find what wrote it.

`unowned_admin_files_the_exclusion_lists_used_to_drop_are_config_entries`
in `crates/collect/tests/config_test.rs` holds one unowned file for each
removed entry.
