---
title: Known Limitations
parent: Reference
nav_order: 8
---

# Known limitations

Problems in the current release that have a workaround and a planned fix.

## A later image's users and groups do not reach a host that changed them locally

**Symptom.** A user, group or group membership you add or change in a later
image is missing on a deployed host after `bootc upgrade`, while other hosts
get it.

**Cause.** The Containerfile writes carried users and groups to `/etc/passwd`
and `/etc/group` at build time. Both are in `/etc`, so a host that changed
either file locally, for example with `useradd` on the running system, keeps
its own copy on update. `bootc container lint` warns about this as its
`sysusers` lint.

**Who is affected.** Hosts built from an export that carries users
(local user delivery set to Image in refine) and whose `/etc/passwd` or `/etc/group`
was changed after deployment. On such a host, the `tmpfiles.d` line that
creates a user's home is skipped, with one journal line, only when the user
or group it names is missing from the host's files.

**Workarounds.** Make account changes on the deployed host the same way the
image would, or reconcile `/etc/passwd` and `/etc/group` there after the
update. SSH keys are in the image only when local user delivery is Image
and the scan kept them with `--preserve ssh-keys`; with Provisioning,
provision them at install time with kickstart (`sshkey`), cloud-init or a
systemd credential. The blueprint's one-key limit does not apply to a user
whose keys the image supplies, and still applies to any other user.

**Status.** By design for this release.

## Directory owner and mode on a deployed host come from the first layer that holds them

**Symptom.** A carried directory is `750 appsvc:appsvc` in the built image
but `755 root:root` on a deployed host, or a base directory such as
`/etc/sudoers.d` keeps the base's mode where the export asked for another.

**Cause.** bootc takes a directory's owner and mode from the first image
layer that holds it, and drops a later layer's `chown` or `chmod` of it
(measured on RHEL 9.8 and 10.2). The Containerfile makes each carried
directory in one block of its own so the carried owner and mode are the
first. A directory the base or a package already holds keeps the base's or
package's metadata, and so does one a `COPY` before that block writes. The
ownership notice names each of these directories in a row. A directory that
only might be in the base is conditional: the build checks.

**Workaround.** Where the carried owner or mode matters for a base-held
directory, set it on the deployed host or with a `tmpfiles.d` line in the
image (not tested here).

**Status.** By design for this release.

## ACL detection reports gaps on stock RHEL 10.2

**Symptom.** The ownership notice says `getfacl` is not installed, so
ACLs were not checked.

**Cause.** Stock RHEL 10.2 has no `acl` package, so the scan cannot list
the paths that carry an ACL (measured on 10.2; RHEL 9.8 ships it). ACLs and
file capabilities are not carried either way.

**Workaround.** Install `acl` on the source host before scanning.

**Status.** By design for this release.

## A redacted quoted or XML value loses its closing quote or tag

**Symptom.** A configuration file in the export no longer parses where
redaction replaced a secret. Tomcat's `<Resource password="p"/>` becomes
`<Resource password=REDACTED_PASSWORD_1`, and
`url="jdbc:mysql://u:pw@db/app" pool=4` becomes
`url="jdbc:mysql://REDACTED_JDBCPASSWORD_1 pool=4`. A JSON string under a
credential key is replaced with its quotes, so `{"password": "p"}` becomes
`{"password": REDACTED_PASSWORD_1`, and so is a quoted value under any
other credential key: `password: "p q"` becomes
`password: REDACTED_PASSWORD_1`.

**Cause.** Redaction does not yet read a file by its format. A value is
replaced up to the next whitespace, and a JDBC URL that carries a
credential is replaced after its scheme up to the next whitespace after
its last credential, so a closing quote or tag touching the value goes
with it. Ending a value at a quote or tag instead left part of the secret
in the export, because the same characters can be part of a password.

**Who is affected.** Any export whose configuration files hold a secret in
a quoted value, a JSON string, or an XML attribute or element.

**Workaround.** Restore the closing quote or tag by hand in the exported
file. The secret has to be supplied at deploy time in any case.

**Status.** Planned for a later release, which reads each file by its
format.

## A kernel argument value that cannot be written is left out

**Symptom.** A kernel argument whose value holds an unclosed double quote,
such as `opt=a"b`, is excluded with "Cannot be written", on a single host
and in a fleet. Its switch cannot include it, and in a fleet that value
cannot be chosen.

**Cause.** The kargs.d file sits before the arguments bootc adds, and no
spelling of such a value reads back as itself there: the open quote would
swallow the arguments after it.

**Workaround.** Type a value that can be written in the row's editor and
include it, or edit `config/usr/lib/bootc/kargs.d/inspectah-migrated.toml`
in the export by hand.

**Status.** By design.

## Some fleet choices are limited to what the hosts have

**Symptom.** The default target and the tuned profile offer only the values
the hosts set, or the image's own default. A SELinux file-context rule that
hosts set differently can only be left out or included with its most common
value.

**Cause.** Free-text values and a value chooser for file-context rules are
not built.

**Workaround.** Set another value in the exported Containerfile.

**Status.** By design for this release.

## SELinux booleans that hosts set to opposite values are not carried

**Symptom.** A boolean that some hosts set on and others set off, each with
`setsebool -P`, has no row in fleet refine and is not in the image.

**Cause.** A fleet lists such booleans as conflicts
(`selinux.boolean_conflicts`, with the hosts on each side) and decides
nothing for them. A host that never set the boolean does not take part: a
boolean one host sets and the others leave at the policy default is carried
with that host's value.

**Workaround.** Set the boolean in the Containerfile with `setsebool -P`.

**Status.** By design for this release.

## A config most hosts changed is excluded when a few kept the packaged copy

**Symptom.** A fleet row for a modified package file shows, for example,
18/20 and is excluded with "Not on every host", although the other hosts
hold the file as the package ships it.

**Cause.** A host is counted only where its scan recorded a row, and a scan
records no row for an unchanged package file. The count does not say whether
the remaining hosts hold the packaged file or no file.

**Workaround.** Include the row in refine if the packaged copy on the other
hosts may be replaced.

**Status.** By design for this release.

## Fleet refine has no controls for users and groups

**Symptom.** In fleet refine, Users & Groups appears only when some
account's ids differ between hosts or an account is left unpinned, and lists
those accounts read-only: the pinned id, if any, each other id with its
hosts, and the directories recorded as the account's. There is no switch for a user or group, and no setting for local
user delivery.

**Cause.** A fleet merges users and groups by name, and decides which ids to
pin and which names are directory accounts, but the controls for editing
them in a fleet are not built.

**Workaround.** Edit the exported `inspectah-users.ks`,
`inspectah-users.toml` or Containerfile by hand, or refine a single host's
scan, where the users section and its delivery switch are available.

**Status.** By design for this release.

## Provisioning delivery does not order fixed-id account creation

**Symptom.** With local user delivery set to Provisioning, a kickstart or
blueprint account created at a fixed id can fail, or take an id another
account needed, on install.

**Cause.** The installer decides the order it creates accounts in (osbuild,
for example, creates blueprint users in name order), so an account it
allocates automatically can take an id a later account is pinned to. Image
delivery creates every account before the packages, fixed ids first, and
avoids this. The account notice says so.

**Workaround.** Use image delivery, or create the pinned accounts first in
your own provisioning.

**Status.** By design for this release.

## Fleet refine refetches the view after every edit

**Symptom.** After each edit in fleet refine, the page makes a second
request before it updates.

**Cause.** The `/api/op` response carries the single-host view, not the
fleet's. The fleet page ignores it and fetches `/api/aggregate/view` again.
A client of the API must do the same.

**Status.** Interim.

## "Exclude all" also excludes items a single host shows read-only

**Symptom.** On a single host, "Exclude all" also excludes items that have no
switch there, so they cannot be turned back on one by one: port labels and
file-context rules on Security & Access Control, compose files on Containers,
and the items of Non-RPM Software. A fleet has a switch for each of them.

**Cause.** The section's bulk exclude covers every item that can be excluded
from the image, and the single-host view shows these without a switch.

**Workaround.** Undo the "Exclude all", which restores them, then exclude
the other rows one at a time.

**Status.** Interim.

## A host that cannot refresh its dnf metadata reports groups and repositories as unknown

**Symptom.** On a host that cannot reach its repositories, or on a
registered host its subscription server, the scan records no package groups,
does not check which repositories are enabled or what they serve, and warns
(`dnf_metadata_refresh_failed`, and a `dnf_query_failed` for each skipped
check). Its packages are listed one by one, and none is marked repo-less on
that evidence.

**Cause.** The scan runs `dnf makecache` once, for up to two minutes, and asks
dnf for groups and repository contents only when it finishes. It does not
read an older metadata cache instead: on a registered host, whether such a
read selects the repositories dnf would use depends on the
subscription-manager plugin's configuration.

**Workaround.** Give the host repository access, run `dnf makecache`, and
re-scan.

**Status.** By design for this release.
