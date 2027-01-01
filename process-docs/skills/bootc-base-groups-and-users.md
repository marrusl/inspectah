# Groups on a bootc base live in two files

## The users block runs only under `Image`

Every local user always goes into the kickstart and blueprint fragments.
The Containerfile users block (`ContainerfileUserPlan`) is built only when
the section switch `UserGroupSection::local_user_delivery` is `Image`, and
then for every delivered user, not a chosen few; under `Provisioning`, the
default, the plan is empty, so `creates_user` and `guaranteed_gid` answer
nothing and a tmpfiles.d line names no local account. On a single host the
per-user `include` is not read anywhere (`included_users`); a fleet
aggregate (`aggregate_meta` set) still honours it. A preserved password hash
under `Image` goes into an image layer, and the Markdown audit, the HTML
report and refine (the view's `credentials_in_image`) each say so once,
all from `users::credentials_in_image`, whose two flags are independent:
`hashes` is set by an accepted user with a preserved crypt hash (a password set in refine is not preserved), and `keys` by a
user whose `keys_in_image` holds. The hash notice therefore needs a preserved hash
and ignores keys, the keys notice needs a key the image writes and
ignores hashes, and a refused user, or one with neither, sets neither.
Ask the plan, never a per-user field or the password choices alone.

Anything that renders account commands for a RHEL bootc image (the
Containerfile's users block in `crates/pipeline/src/render/users.rs`, and
whatever renderer comes next) needs two facts about the base and one rule
about gids. All three were measured on `rhel9/rhel-bootc:9.8` and
`rhel10/rhel-bootc:10.2` (bootc 1.16.4) on 2026-11-21.

## The base keeps most groups in `/usr/lib/group`

The base `/etc/group` holds six groups (`root`, `adm`, `wheel`,
`systemd-journal`, `tss`, `kvm`). The other 55 (9.8) or 61 (10.2) are in
`/usr/lib/group`, read through nss-altfiles. So:

- **`getent group` and `groupadd` see both files.** `groupadd` refuses a
  name (exit 9) or a gid (exit 4) that exists only in `/usr/lib/group`.
  Reading the base's `/etc/group` alone gives the wrong answer.
- **`useradd -G <g>` fails (exit 6) when `<g>` is only in
  `/usr/lib/group`**, because supplementary membership is written to
  `/etc/group`. Copy the entry first, `grep -q '^<g>:' /etc/group || grep
  '^<g>:' /usr/lib/group >> /etc/group`: only when it is not already in
  `/etc/group`, since a duplicate entry breaks the tools.
  Upstream documents the copy in bootc's `bootc-users-and-groups.7.md`.
- `useradd -g <g>` works against a `/usr/lib/group` entry; only `-G` needs
  the copy.

## System accounts follow the package that creates them, or get a sysusers file

`OwnershipPlan::accounts` gives every account a carried path or a carried
tmpfiles.d line names one `AccountPlan` (`render/ownership.rs`; containerfile
simplification spec § 7.3). Never re-derive which accounts the image has in
the renderer. The order of decision: the base holds it (`InBase`); the
package that creates it on the source host is in the base or the install
set (`PackageCreates`) or is not (`CreatorNotInImage`); a local or directory
account as the users section says; otherwise nothing creates it and the
export declares it (`Declare`).

- **A package's account is the package's** (decision 7). When a package
  creates an account, inspectah stays out of the way: nothing is written
  and files are chowned by name. The id is dnf's. Ids matter only when
  `/var` is kept in place, where the host's own `/etc/passwd` holds the
  account at the host's id. A customer who needs another id states it by
  adding `sysusers/00-<name>.conf` and naming it in the `systemd-sysusers`
  line; the earlier file wins, and the package's own line then logs a
  harmless conflict at boot. An account the base already holds cannot be
  renumbered this way.
- **An account nothing creates is declared in its own file**
  (`render/sysusers.rs`, `sysusers_files`): `sysusers/00-<name>.conf`, a
  `g` line first for a same-named group, a `u` line with name, id, GECOS
  and home. The Containerfile copies the directory to
  `/usr/lib/sysusers.d/` and runs `systemd-sysusers` naming exactly those
  files, in the System Accounts section before the repositories, so no
  package can take the id first. The files stay in the image, so
  `systemd-sysusers` at boot recreates the account on a host whose
  modified `/etc/passwd` lacks it, and `bootc container lint` sees a
  declaration. One call lets an unpinned line take the id of a pinned line
  named later in it; a single host's lines all carry the host's id, and a
  fleet runs one call per `CreationStep`, with a same-named user's `u` line
  in `01-<name>.conf`.
- **The shell is the host's login shell, or the `systemd-sysusers`
  default.** A `u` line appends the host's shell (`DeclaredUser::shell`,
  from `users_groups.system_users`) unless it is `/sbin/nologin` or
  `/usr/sbin/nologin`; a line with no shell gets `/usr/sbin/nologin` for
  a nonzero id (measured on RHEL 9.8 and 10.2, 2026-12-05). This replaces
  decision 18, which dropped the host's shell. Local users keep the users
  section's own shell.
- **Hand-added system accounts are declared too.** With a baseline, every
  host system account (uid or gid below the local range, or the overflow
  ids) that the base lacks, that nothing in the image creates and that
  is not local or directory is planned by `Resolver::hand_added_accounts`
  even when no carried file names it. A resolve that does not end in
  `Declare` is rolled back; the user is listed in `undeclared()` and
  reported as not declared. `fill_ownership_accounts` adds these names
  to the ownership section, so the resolver sees their creator. On RHEL
  9, an account a package creates only from a scriptlet looks
  hand-added and is declared at the host's id. An account whose creator
  is a package's sysusers.d file is recorded in `package_accounts()` and
  listed in the audit report with the host's id: the image takes the
  package's id and settings (nginx was uid 995 on a RHEL 9 host and 992
  in its image, 2026-12-07), or lacks the account when the package does
  not reach the image.
- **The plan closes over primary groups.** A user's primary group is
  planned with it. A user whose primary group is unnamed, a local group, a
  directory group, or one only a package the image installs creates
  (`PrimaryGroupFromPackage`) is not declared: its files are copied
  `root:root` with a comment, and the admin declares it after the package
  if the image needs it (spec § 7.11). Running the declarations after the
  packages would let a package's dynamic allocation take a declared id
  first.
- **A taken id is a fixed fact, checked once.** The scan reads the base's
  accounts (`baseline.accounts`), so a declaration whose id the base gives
  another account is written with a FIXME naming the holder, and
  `verify-base.sh` fails until the id is changed. After the packages the
  script checks each declared id and each id a numeric `chown` or an
  active `/var` line writes, in both directions: the id belongs to the
  name, and the name sits at the id. `systemd-sysusers` keeps what is
  there without an error, so nothing else would notice. The script reads
  declared ids from the `sysusers/` files, so an id changes in one place.
- **No account block, mirror, prune or override.** The `useradd` accounts
  block, the `inspectah-accounts.conf` mirror, the awk prune and the
  `/etc/sysusers.d` override of a package's file are gone (spec § 9, rules
  13.8 and 13.10). The override was inferred redundant on every real run:
  the base holds the account in `/usr/lib/group`, and on the in-place path
  the host's `/etc/passwd` holds it. `/etc/sysusers.d` does not exist on
  the RHEL bases (the `systemd` packages own `/etc/tmpfiles.d` but not
  `/etc/sysusers.d`, checked 2026-11-25 and 2026-11-26), so a hand edit
  there starts with `mkdir -p`.
- **Home and shell** are `DeclaredValue`s: the host's `ExportPath`, the
  `systemd-sysusers` default (a nologin shell), or `Refused`, which writes
  nothing and gets a FIXME in the Users and Groups section and an audit
  row, as a refused value on a base account does.

## Edits to accounts the image has are `usermod` lines, never a file copy

`render/system_accounts.rs` (`SystemAccountEdits`) compares each host system
account the base holds, or the plan declares, with `baseline.accounts`
(`logins` gives the base's shell and home, `members` its supplementary
groups). Shells and homes are compared after spelling `/bin`, `/sbin`,
`/lib` and `/lib64` under `/usr` and dropping a trailing `/`: RHEL 9 and 10
merge them, and on a RHEL 9 host 15 of 19 shell differences were
`/sbin/nologin` against `/usr/sbin/nologin` (2026-12-07); a RHEL 10.2 host
has sssd's home as `/run/sssd/` where the base has `/run/sssd`.

A base account that a package in the image declares in
`/usr/lib/sysusers.d` is the package's and is not compared, even though the
base holds it: its values follow the package version, not an
administrator. On RHEL 10.2, openssh-server gives `sshd` the home
`/usr/share/empty.sshd` while the base's `/usr/lib/passwd` says
`/var/empty/sshd`, so comparing it wrote a `usermod` on every export. The
collector records the declaring file on `SystemUser::declared_by`, since
`ownership.users` holds only accounts a carried path names; the ownership
plan lists such an account in `package_accounts`, and the audit report says
it was not compared. A different shell or home, or added
supplementary groups, becomes one `RUN usermod -s .. -d .. -a -G ..` per
user at the end of the Users and Groups section, after the packages.

The RHEL bases keep every account but root in `/usr/lib/passwd` and
`/usr/lib/group`, and `usermod` reads only `/etc`: it exits 6 ("user 'bin'
does not exist in /etc/passwd") and stops the build. So each base account
an edit names, root aside, is first copied with `grep -q '^name:'
/etc/passwd || getent passwd name >> /etc/passwd`, and each base group an
edit adds a member to with the same line for `/etc/group`. Neither needs a
shadow line (checked on both bases, 2026-12-07).

Everything else is an `AccountChange` row in the audit report's Account
changes list, with its sentence in the catalog: a different uid or gid, a
removed base membership, a membership in a group the image does not
create, any system account or group password, system group
administrators, a group whose `/etc/gshadow` member list differs from its
`/etc/group` list (system or local; the `/etc/group` list is carried), and
each account a package creates. A fleet compares none of these: the merge
empties `system_users` and `system_groups`, and the audit report has one
`FleetAccountsNotCompared` row.

Passwords: the collector records only `password_set` for system accounts
and every group; no hash of either is stored, rendered or reported. Human
users keep their own policy (kickstart `--iscrypted`, blueprint
`password`, Image `chpasswd -e`), written only when the user's
`password_choice` is `preserve` or `new` (`render/users.rs`, `chosen_hash`):
a hash beside `none` never ships. The scan sets `preserve` on each user whose
hash `--preserve password-hashes` kept and `none` on the rest, so refine's
label, the export and the image-layer notice agree.

A fleet merge (`merge_usersgroups_sections`) keeps a user's fields only
where every host that has the user agrees. Each `UserField` (password:
status, hash and choice together; shell with its classification; home;
`has_sudo`; SSH keys: count and kept keys, order ignored) that the hosts
disagree on gets the value that grants least, never the first host's: no
hash at `none`, `/usr/sbin/nologin` and `non-interactive`,
`/home/<name>`, no sudo, no keys at a count of 0. The section records the
field in `fleet_fields_differ`, and `notices::user_fields_differ` turns
each record into a `user_field_differs` notice, one per user and field
(a catalog list names at most three items), on the warning lines and in
the audit report. Ids are not among the fields: the ownership tally pins
them. The merged entry's `classification_rationale` is dropped once any
field differs.

The notices are built from the stored record, never from the projected
state, so each sentence must stay true after refine edits the user. Refine
can set a new password on a merged user (`/api/user-password`), so the
password variant says what the merge did ("took neither host's"), not
what the export writes. The other fields have no refine edit, so their
variants may name the export's value. A new refine edit on one of them
means rewording its variant the same way. Changing what the merge writes
for any field changes what an older aggregate's values mean: bump the
schema (41 -> 42 in `snapshot-schema-versioning.md`).

## Subordinate ids and group administrators

The collector keeps every `/etc/subuid` and `/etc/subgid` line. A local
user's ranges are left to `useradd`, in the image and at provisioning, so
it gets what the image's `/etc/login.defs` assigns (`SUB_UID_MIN` is
100000 on RHEL 9 and 524288 on RHEL 10), as on any new host (Mark
Russell, 2026-12-15). Its ranges, and those of a base or package account
or a name no account has (such as podman's `containers`), are
`SubidsNotCarried` rows.

A system account the image declares gets the host's ranges back in the
Containerfile under either delivery, since `systemd-sysusers` assigns
none: per file, `usermod --del-subuids 0-4294967294`, then
`--add-subuids` with the host's; a file with no range for the account is
left alone. Dropping `0-4294967294` works on shadow-utils 4.9 (RHEL 9)
and 4.15 (RHEL 10), checked 2026-12-07. A range that is malformed, holds
no id or ends past 4294967294 refuses the account's whole list
(`ValueRefused`, field `subordinate_ids`).

Administrators from `gshadow_entries` are `gpasswd -A`: in the
Containerfile under `Image`, in a kickstart `%post` under
`Provisioning`. A blueprint has no route for them; it gets a `# NOTE`
naming the kickstart.

`COPY --chown=<name>` reads only the image's `/etc/passwd` and
`/etc/group`, so it fails the build ("looking up UID/GID") for any account
the base keeps in `/usr/lib/group`: on both bases `COPY --chown=root:cdrom`
stops with `looking up UID/GID for "root:cdrom"`, while `RUN chown
root:cdrom` works (measured 2026-11-26, podman 5.8.2). Set ownership with `chown -h` by name
in a `RUN` after the users block instead.

## Users split the same way, measured on booted hosts

On booted `rhel-bootc` hosts (2026-11-26), `/usr/lib/passwd` holds 34
(9.8) or 37 (10.2) lines and `/usr/lib/group` 55 or 61, while
`/etc/passwd` held 6 lines with three of them added by the test run
(a local user and two carried accounts). `chrony` is only in
`/usr/lib/passwd` and `getent passwd chrony` finds it. `nsswitch.conf`
reads `passwd: sss files altfiles systemd` on 9.8 and
`passwd: files altfiles systemd` with
`group: files [SUCCESS=merge] altfiles [SUCCESS=merge] systemd` on
10.2.

Without `altfiles` on both lines, an image builds and passes the lint, and
then boots with no ssh. Measured 2027-01-01 with a custom authselect profile
on RHEL 9 and with the lines `authselect opt-out` leaves on RHEL 10:

- 34 of 34 users and 51 of 56 groups are not found on RHEL 9, 35 of 36 and
  54 of 60 on RHEL 10.
- `sshd` restarts without end (`Privilege separation user sshd does not
  exist`). `polkit`, `chronyd` and `systemd-sysusers` fail, on RHEL 10 also
  `gssproxy`.
- With the source added by the Containerfile (`38d5f6329`, bases 9.9 and
  10.3, 2027-01-01), images from a custom `sssd` profile on both releases and
  from `opt-out` on RHEL 10 lose no name. They boot with a working ssh login
  and no failed unit.

The end of the line is the right place. It found every account for `files
systemd`, `files sss systemd`, `sss files`, `files [SUCCESS=merge] systemd`,
`files [SUCCESS=merge] sss [SUCCESS=merge] systemd` and `compat`, and `/etc`
wins when both hold a name. It does not work after `[NOTFOUND=return]`. The
bases leave `shadow:`, `gshadow:` and `initgroups:` without the source.

## `/home` is a symlink to a `/var/home` that does not exist at build time

`useradd -m` exits 12 and `install -d /home/<u>/...` exits 1. The bases set
`CREATE_HOME yes`, so even a plain `useradd` tries; pass `-M`. Create the
home at boot with a `tmpfiles.d` line, `d /var/home/<u> 0700 <u> <g> -`,
written into `/usr/lib/tmpfiles.d/` so updates replace it. Anything written
under `/var` at build time reaches a host only at first install.

`useradd -M` still prints `Creating mailbox file: No such file or
directory` (no `/var/spool/mail`) and exits 0. That is noise, not a failure.

## A group the base lacks keeps the host's gid; a base group is the base's

The users block is a testing aid, so it writes the lines a person would
and no build-time guard (Mark Russell, 2026-12-15). Which groups the base
holds is read from the baseline at render time (`base_holds`, as a scan
records it; `GroupLine` in `render/users.rs`):

- **The base lacks it:** `groupadd -g <host gid> <name>` (no `-g` for a
  fleet group left unpinned). When the image already has the name or the
  gid (a package installed earlier, or a changed `FROM`), `groupadd`
  fails and stops the build with its own message. `guaranteed_gid`
  answers only for these groups.
- **The base holds it and a `-G` names it:** the copy above, so the group
  keeps the base's gid even where the host's differs.
- **The base holds it and only a `-g` names it:** no line.

A user whose primary group the base holds gets the base's gid, not the
host's, so the `Image` blueprint's comment and the HTML report's gid
column read it from `ContainerfileUserPlan::base_primary_gid`, never from
the user's recorded `gid`.

Without a baseline the block would create every group, so a base group's
`groupadd` would fail the build. Every snapshot has one:
`InspectionSnapshot::baseline` is not an `Option`, a scan always collects
against the target, and an aggregate's `--target-image` must be one an
input was scanned against, so refine needs no refusal for Image delivery.
The renderer does not guard it either: a test that sets
`Image` by hand without `with_base_groups` gets plain `groupadd` lines for
base groups. Do not use
`groupadd -o` (two groups sharing permissions) or pick a free gid (it
silently changes numeric ownership elsewhere in the export). The collector
records the names and gids on each user (`primary_group`, `group_gids`),
from any gid range; never infer a group name from a gid range.

## A tmpfiles.d line names only accounts the plan gives the image

`systemd-tmpfiles` skips a line whose owner or group it cannot resolve,
and `systemd-tmpfiles-setup.service` still reports success. The export's
own `/var` lines take their owner and group from the ownership plan
(`carried-file-ownership.md`, "`/var` lines"). A carried fragment's
accounts are placed by the same plan: a local account provisioning or
the users block delivers, a system account the base or a package
creates, a system account declared in `sysusers/` at the host's id, a
directory account carried by name. The tmpfiles
owner notice (`render/tmpfiles_accounts.rs`) reads the plan's rows and
names only what it cannot place: a name NSS did not know, a system user
the build cannot create, a local account neither path delivers, and a
field `AccountName` refuses. No package-to-account table proves an
account: the plan joins an account to the package that creates it
(`account_creator`) and checks that package reaches the image.

Ask the plan; do not re-derive which groups exist from the snapshot, and
do not assume a base group from its name.

## A tmpfiles.d `C` line makes a missing parent `0755` and resets the file

Measured with `systemd-tmpfiles` on RHEL 9.8 and 10.2:

- A `C` line creates a missing parent directory as `0755 root root`. Put a
  `d` line with the right mode first. The image can hide a missing one:
  newer cronie packages set `/var/spool/cron` to `0700` in their own
  `tmpfiles.d` file.
- When the target exists its content is kept, but its owner and mode are
  set to the line's again at every boot. On a `C` line the create-only
  form (`:0600 :root :root`) does not prevent that.

## The `Image` blueprint leaves out the gid of each user the image creates

Under `Image` the users block has already created every user the plan
accepts, and bootc-image-builder turns `inspectah-users.toml` into an osbuild
`org.osbuild.users` stage. For a user that already exists, that stage calls
`usermod` and passes the gid as an int (`useradd` in the same stage wraps it
in `str()`, `usermod` does not), so `subprocess` raises `TypeError` and the
build aborts. Seen with osbuild 191 on the RHEL 9 and RHEL 10 builders;
osbuild `main` still had the bare `["--gid", gid]` on 2026-11-25.

So `render_blueprint_toml` writes a comment in place of `gid` for each user
`ContainerfileUserPlan::creates_user` names, and keeps the uid and
everything else. A user the plan refuses is not in the image, so it keeps
its gid. Group gids stay: `org.osbuild.groups` runs first with
`"force": true` and accepts groups the image already has, and the users
stage never passes a group's gid to `usermod`. `Provisioning` gives an
empty plan, so its blueprint is unchanged. The kickstart fragment needs no
change: Anaconda warns that the user exists and leaves it alone. Drop the
workaround once a fixed osbuild ships in the builders.

## A package's sysusers.d account exists at build time only on rpm 4.19

rpm applies a package's `/usr/lib/sysusers.d` files when it installs the
package only from 4.19. Measured in the bootc bases: `rpm -i` of a package
whose only account declaration is a sysusers.d file leaves the account
absent in `rhel9/rhel-bootc` (rpm 4.16.1.3) and creates it in
`rhel10/rhel-bootc` (rpm 4.19.1.1). On RHEL 9 the account appears only when
`systemd-sysusers` runs at boot, so an `install -d -o` or `chown` in the
build that names it fails with `invalid user`, unless the package's own
scriptlet happens to create it.

So a `PackageCreates` account carries the file that declares it, and the
install `RUN` runs `systemd-sysusers` on those files after the last package
transaction whenever the base's rpm, read from `baseline.packages`, is
older than 4.19 or not recorded (`base_rpm_applies_sysusers`). The call is
a no-op for an account that already exists, which is why an unknown rpm
version renders it rather than leaving it out. Three cases are easy to
miss. With no package transaction the line still renders, opening the `RUN`
that holds `verify-base.sh` and the directory commands: a package in the
base can declare an account the base lacks. Every file name must reach the
line, quoted with `shell_word` where needed, because dropping one leaves its
account missing; a name with a line break cannot be written in a
Containerfile, so on these bases its account plans as one nothing creates
(`created_elsewhere`) and gets a `sysusers/` declaration. And the `RUN`
that makes directories before an early `COPY` runs before the line, so on
these bases `block_account` writes `root` there for such an account even
when its package is in the base, as it does for a package the build
installs; package presence in the base does not mean the account exists.
