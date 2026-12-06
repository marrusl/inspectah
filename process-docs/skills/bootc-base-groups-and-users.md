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
report and refine (the view's `preserved_hash_in_image`) each say so once,
all from `users::preserved_hash_in_image`: only an accepted user with a
crypt hash counts, so a refused user or one with no hash draws no notice.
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
  `/etc/group`. Copy the entry first,
  `getent group <g> | grep '^<g>:[^:]*:<gid>:' >> /etc/group`, and only when
  it is not already in `/etc/group`: a duplicate entry breaks the tools.
  Upstream documents the copy in bootc's `bootc-users-and-groups.7.md`.
- `useradd -g <g>` works against a `/usr/lib/group` entry; only `-G` needs
  the copy.

## System accounts are created before packages, by the ownership plan

The Containerfile's accounts block (`accounts_section_lines` in
`render/containerfile.rs`) sits between `FROM` and the repository `COPY`,
so a carried package that creates an account (`bind` and `named`) finds it
present and the image keeps the host's id. An id the build allocates can
change on a rebuild, and nothing on bootc remaps owners when it does.
Every line comes from `OwnershipPlan::create` (`render/ownership.rs`);
never re-derive which accounts to create in the renderer.

- **The plan closes over primary groups.** The block passes no `-G`, so a
  user's only prerequisite is its primary group, and the plan puts that
  group in `create` ahead of the user whether or not a carried path names
  it. A user whose primary group is unnamed, a local group or a directory
  group is never created: provisioning and the users block run too late,
  and directory accounts are never made local.
- **One `if` per account**, guarded by `getent`, so a base-held account is
  left alone and gets no mirror line. `&&` and `||` have equal precedence
  in `sh`: a bare `getent || groupadd && getent || useradd` chain runs the
  `useradd` after a refused `groupadd`. A taken id stops the build with a
  message naming the account and the id.
- **The mirror.** Each account the block creates is echoed into
  `/usr/lib/sysusers.d/inspectah-accounts.conf` at the id `getent`
  reports, which keeps `bootc container lint` quiet and restores the
  account on a host whose modified `/etc/passwd` lacks it. `useradd`, not
  `systemd-sysusers`, creates it: `systemd-sysusers` silently takes another
  id when the requested one is used.
- **The mirror is pruned by namespace after packages** (the sysusers
  block). Its `g n` line goes when another file declares `g n`, or `u n`
  with no `:` in the id field, which implies the same-named group; its
  `u n` line goes only when another file declares `u n`. A line stays
  when the declaration that would prune it fixes an id other than the
  mirror's (a fleet left the account unpinned and the image numbered
  it): the package's line must not be the only one left. The mirror is
  moved aside first so the glob lists only the other files and it is read
  last. No account name is written into that `RUN`.
- **The override.** A package that declares a planned account without a
  fixed id, or with a fixed id other than the one the build creates it
  at (an account a fleet left unpinned), gets `/etc/sysusers.d/<its file name>`: its file, read once,
  with every such account pinned at the image's id. A group the file only
  implies (a `u` line with no `:`) gets a `g <name> <gid>` line appended;
  `systemd-sysusers` handles groups first and a `u` line takes a queued
  same-named group's gid, so the pair pins both. A same-named file in
  `/etc/sysusers.d` replaces the package's file whole, so the override is
  regenerated from the package's current file on every build. Edited on a
  host, it stops following the image and masks every later change to the
  package's file, not only the id. A declaring file whose name
  `SysusersFileName` refuses gets no override, only a notice row.
- **`/etc/sysusers.d` does not exist on the RHEL bases.** The RHEL 9 and
  RHEL 10 `systemd` packages own `/etc/tmpfiles.d` but not
  `/etc/sysusers.d` (checked on `ubi9` and `ubi10`, systemd 252 and 257,
  2026-11-25; `rhel-bootc:9.8` and `:10.2` lack it too, measured
  2026-11-26), so the override `mkdir -p`s it before writing.
- **POSIX awk only.** The prune and override programs run under the
  image's awk (gawk on RHEL) and are tested under whatever awk the test
  host has (BSD awk on macOS), with a stub `getent` first on `PATH`. Keep
  them to POSIX features. A `RUN` is folded onto one line before `sh`
  sees it, so the tests fold continuations the same way before running.
- **Both programs read fields as the scan does.** The scan's
  `sysusers_fields` (`crates/collect/src/accounts.rs`) unquotes `"..."`
  and `'...'` runs and backslash escapes, refuses an unterminated quote,
  and takes `u!` as a user line. The programs share one `awk` parser
  (`SYSUSERS_FIELDS_AWK` in `render/containerfile.rs`) that does the
  same, so `u "appsvc" -`, `u! appsvc -` and `u appsvc "-:appsvc"` are
  pinned and pruned like their bare forms. Raw `$2` and `$3` saw
  `"appsvc"` and `"-:appsvc"` and either missed the account or wrote
  `975:appsvc"`. The override replaces the id field in place, so the
  rest of the line keeps its bytes. The quote and backslash characters
  come from `sprintf("%c", ...)`: the program sits inside a single-quoted
  `sh` word in a `RUN`, so it can hold no `'`, and holding no `"` or `\`
  in it avoids every escaping layer. Keep the two parsers in step:
  `t17_programs_read_fields_as_the_scanner_does` collects each form with
  the scan's index and runs the rendered block on it.
- **Home and shell** are `ExportPath`s; one that refuses falls back to
  `/` and `/sbin/nologin`.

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

## `/home` is a symlink to a `/var/home` that does not exist at build time

`useradd -m` exits 12 and `install -d /home/<u>/...` exits 1. The bases set
`CREATE_HOME yes`, so even a plain `useradd` tries; pass `-M`. Create the
home at boot with a `tmpfiles.d` line, `d /var/home/<u> 0700 <u> <g> -`,
written into `/usr/lib/tmpfiles.d/` so updates replace it. Anything written
under `/var` at build time reaches a host only at first install.

`useradd -M` still prints `Creating mailbox file: No such file or
directory` (no `/var/spool/mail`) and exits 0. That is noise, not a failure.

## Every group keeps the host's gid, or the build stops

The export writes some ownership by number (the ownership block places
provisioned and directory accounts by number, behind guards).
If the image gave a group another gid, membership in it would grant nothing
on that directory and nothing in the build would say so. So each group line
succeeds only when the image has the name with the host's gid, or has
neither the name nor the gid (then `groupadd -g <gid>`). A name with another
gid, or the gid under another name, stops the build with a message naming
both. Do not use `groupadd -o` (two groups sharing permissions) or pick a
free gid (it silently changes numeric ownership elsewhere in the export).

The check runs at build time, not scan time, because a package installed
earlier in the Containerfile can create the group or take the gid, and the
operator can change `FROM` after the scan. The collector records the names
and gids the check needs on each user (`primary_group`, `group_gids`), from
any gid range; never infer a group name from a gid range.

## A tmpfiles.d line names only accounts the plan gives the image

`systemd-tmpfiles` skips a line whose owner or group it cannot resolve,
and `systemd-tmpfiles-setup.service` still reports success. The export's
own `/var` lines take their owner and group from the ownership plan
(`carried-file-ownership.md`, "`/var` lines"). A carried fragment's
accounts are placed by the same plan: a local account provisioning or
the users block delivers, a system account the accounts block creates
at the host's id, a directory account carried by name. The tmpfiles
owner notice (`render/tmpfiles_accounts.rs`) reads the plan's rows and
names only what it cannot place: a name NSS did not know, a system user
the build cannot create, a local account neither path delivers, and a
field `AccountName` refuses. No package-to-account table proves an
account any more: the accounts block creates the host's account before
packages, whichever package would have created it.

Ask the plan; do not re-derive which groups exist from the snapshot, and
do not assume a base group from its name.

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
