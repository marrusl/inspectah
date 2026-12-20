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
- or state another section owns (systemd `.wants`, `.requires` and
  `.upholds` links).

Name the generator in a comment beside the entry. "The distro ships
files here" is never the reason, because those files never reach the
list. When removing an entry, leave a comment at the removal site and an
inspector-level test that an unowned file matching the old pattern is a
config entry, so the pattern is not re-added.

## Entries kept on an unverified claim

`/etc/profile.d/gnupg2.*`, `/etc/logrotate.d/kvm_stat`,
`/etc/dconf/db/distro.d/*` (and `locks/*`) and `/etc/dnf/protected.d/*`
came in with a claim that RHEL 10 ships them unowned. No fixture shows
it. `rpm -qf` on a RHEL 10 host would settle each one: an owned file
there means the entry only ever drops admin files and should go the way
of the depmod and blacklist globs.
