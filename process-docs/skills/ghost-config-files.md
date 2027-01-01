# `%ghost` files under `/etc`, and authselect

## Why a branch of their own

A package lists a `%ghost` file without shipping its content. rpm has
nothing to compare it with: `rpm -V` checks a ghost file's mode, owner
and group, never its digest or size, and the unowned walk skips it
because a package owns it. Without the ghost branch, an admin's edit to
one reaches no collector. Measured on RHEL 9.8 and 10.2 (and Fedora 44
for grub): `/etc/sssd/sssd.conf` (`cng`),
`/etc/authselect/authselect.conf` and `nsswitch.conf` (`g`, no config
flag), `/etc/default/grub` (`cng`), `/etc/machine-id` and
`/etc/hostname` (`cng`).

A `chmod` of a ghost file does reach `rpm -Va`, as `.M.......  g
<path>` (measured on both releases, 2026-11-21). The `rpm -Va` branch
drops that row as metadata-only, so the ghost branch must not skip a
path just because `rpm -Va` named it.

## The rule

`crates/collect/src/inspectors/config/ghost.rs` and
`collect_ghost_configs` in `config/mod.rs`:

- **Found by one query:** `rpm -qa --queryformat
  '[%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES:shescape}\n]'`. `%{=NAME}`
  repeats the scalar on each array iteration. A path can hold a newline,
  and rpm's queryformat cannot print a NUL (`\0` prints a literal `0` on
  rpm 4.16.1.3 and 4.19.1.1), so the path is shell-quoted and the
  output is read as a stream of `<package> <flags> '<path>'\n` records:
  a quote inside the path is `'\''`, everything else is literal. Every
  record must parse or the section is degraded. A decoded path holding a
  control character is a scan warning and is never read. The full query
  output of both test hosts (118,684 and 124,732 records) parses with no
  error and no refused path.
- **Every ghost file under `/etc`, not only `%config`:** authselect's
  files carry `g` alone. Requiring `c` loses them.
- **Read only a regular file**, by `Executor::file_kind` (`lstat`): not
  a symlink, not a directory (`%ghost %dir`), and never a FIFO, socket
  or device, since opening a FIFO with no writer blocks and the
  subprocess timeout does not cover file reads. `MockExecutor`'s
  `with_special_file` registers such a path and panics if it is read.
- **Never through a directory link**: `admit::locate` refuses a path
  with a symlink in any directory above it, with a scan warning, and
  hands back the normalized spelling the class is decided on (see
  [Admission](#admission-one-gate-before-every-read)).
- **Carries only general configuration no other section owns.**
  `classify_ghost` decides every path before anything reads it, in this
  order:
  - `MachineState`: a member of the machine-state class by path
    (`inspectah_core::machine_state::classify_path`), key files such as
    `chrony.keys`, bind's `rndc.key` and `rndc.conf` and unbound's keys
    included (member `service_key`). Admitted like configuration: the
    collector's read gate withholds it as a `config.withheld` row, never
    opened, or records a carriable member (the hostname) as a
    `MachineState` entry. See [machine-state-class](machine-state-class.md).
  - `OwnedBy(inspector)`: a file another section records. The tables
    (`OWNED_ELSEWHERE`, `OWNED_BY_RULE_ELSEWHERE`) hold each owner's own
    constant or predicate, the one it reads the file by: storage's
    `FSTAB_PATH` and `CRYPTTAB_PATH`, the users section's account
    databases, the SELinux section's `SELINUX_CONFIG_PATH`, kernelboot's
    `/etc/locale.conf`, and the repos section's `is_repo_file_path`
    (a `*.repo` file directly in `/etc/yum.repos.d`, the one test
    `collect_repo_files` reads by). A nested file or another suffix there
    is general configuration: a claim wider than its reader drops a file
    from both. Add a claim there, in the owner's module, rather than a
    second list here. Storage claims `crypttab`
    but does not parse it yet, so an entry in it is recorded nowhere.
    `OWNED_ELSEWHERE` is also the collector's admission claim
    (`collector.rs` `is_section_file`): `admit` and `admit_advisory`
    refuse every file in it on every branch, an edited RPM config
    `rpm -Va` reports, an unowned file and the ostree diff included, so a
    claim keeps the file out whatever its rpm state, not only as a ghost.
    The SELinux section also claims its policy store by rule
    (`selinux::is_policy_store_path`: `/etc/selinux/<type>/active/`,
    `policy/`, `tmp/` and the `semanage.*.LOCK` files). It is in
    `OWNED_BY_RULE_ELSEWHERE` for the ghost branch and checked by name in
    `is_section_file`, so it holds on every branch; the repos rule is not
    an admission claim. The stager does not guard the store.
    The stager's `owned_elsewhere` (`configtree.rs`) guards only part of
    that table in its own list, since the pipeline cannot read collect's
    constants: the users section's account files (`ACCOUNT_FILES`),
    `/etc/locale.conf` and `/etc/selinux/config`. A snapshot that already
    holds a row for one of those still never stages it. `/etc/fstab` and
    `/etc/crypttab` are not in it.
  - `Generated`: written on the host from input the image has or writes
    again (`GHOST_GENERATED_EXACT`, `GHOST_GENERATED_PREFIX`, authselect's
    generated files), or on the unowned walk's path lists
    (`is_excluded_unowned_path`), a dev artifact, or the SELinux
    fcontext store.
  - `Deferred`: the keymap files, which the open locale item decides.
  - `AuditRules`: `/etc/audit/audit.rules`, which the host decides (see
    [audit.rules](#etcauditauditrules)).
  - `Config`: everything else, collected as `RpmOwnedModified`,
    `rpm_va_flags: None`, with its package and content (redaction
    applies).
- **Skipped before the class:** a path an earlier branch already
  collected (an `rpm -Va` row with a content flag). **After it:** the
  unowned walk's checks that need the host (the unit-link test, DHCP
  connections). A file whose content is a keytab (first bytes `05 01` or
  `05 02`) or a whole-file private key is refused by the read gate inside
  `ConfigCollector::admit`, on this branch and every other, under any
  alias spelling, and becomes a withheld row. A key embedded in a larger
  configuration file is configuration and stays with redaction.
- **Not run** when `owned_paths` is empty; a failed query degrades the
  section. Mocks that run the config inspector with owned paths must
  register the query (an empty answer is fine), or the section reads
  degraded.

Each surviving candidate goes through `ConfigCollector::admit` with
`kind: RpmOwnedModified`, `package: Some(..)` and `rpm_va_flags: None`;
the branch never pushes an entry itself.

## Every ghost file on the test hosts, classified

Measured 2026-11-21 on `rhel9` (RHEL 9.8) and `rhel10` (RHEL 10.2),
both after a driftify kitchen-sink run, with the query above,
`FILEMODES` and `stat`. The lists are in
`testdata/fixtures/config/ghost/`, and
`measured_ghost_files_land_in_known_classes` (`ghost.rs`) pins every
entry: a ghost path a later measurement adds fails it until it is placed
in the table there.

What exists under `/etc` as a ghost: on RHEL 9.8, 157 regular files, 2
empty ones, 258 symlinks and 9 directories; on RHEL 10.2, 155, 2, 497
and 10. The symlinks (CA trust links under `/etc/pki/ca-trust` on both
and `/etc/pki/tls` on 10.2, the crypto-policies back-ends, the
authselect links in `/etc/pam.d` and `nsswitch.conf` on 10.2,
`localtime`, `mtab`, `motd.d`, `issue.d`) and the directories (the
`*.target.wants` directories) are never read: lstat says they are not
regular files.

| Ghost file | Package, flags | 9.8 | 10.2 | Class | Why |
|---|---|---|---|---|---|
| `/etc/sssd/sssd.conf` | sssd-common `cng` | yes | yes | Config | SSSD's configuration |
| `/etc/audit/rules.d/audit.rules` | audit(-rules) `cng` | yes | yes | Config | the rules input `augenrules` reads |
| `/etc/authselect/authselect.conf` | authselect-libs `g` | yes | yes | Config | rendered as `authselect select` |
| `/etc/authselect/user-nsswitch.conf` | authselect-libs `g` | yes | unowned | Config | admin input to `nsswitch.conf` |
| `/etc/cockpit/disallowed-users` | cockpit-ws `g` | yes | yes | Config | `%post` writes `root`; admins edit it |
| `/etc/crypto-policies/config` | crypto-policies `cmng` | yes | yes | Config | rendered as `update-crypto-policies --set` |
| `/etc/default/grub` | grub2-tools `cng` | yes | yes | Config | collected as an advisory, never copied |
| `/etc/systemd/{journald,logind,system,user,coredump,pstore,sleep,resolved}.conf` | systemd, systemd-udev, systemd-resolved `cng` | not ghosts | absent | Config | RHEL 10 moved the defaults to `/usr/lib/systemd/`; a file here is the admin's |
| `/etc/udev/udev.conf`, `iocost.conf` | systemd-udev `cng` | not ghosts | absent | Config | the same move to `/usr/lib/udev/` |
| `/etc/containers/containers.conf` | containers-common `g` | absent | absent | Config | admin overrides of the `/usr/share/containers` defaults |
| `/etc/containers/storage.conf` | containers-common `g` | not a ghost | absent | Config | the same |
| `/etc/gai.conf`, `/etc/gnupg/gpgconf.conf`, `/etc/npmignore`, `/etc/NetworkManager/VPN` | glibc, gnupg2, npm, NetworkManager | absent | absent | Config | admin-written when present |
| `/etc/fstab` | setup `cmng` | yes | yes | OwnedBy(Storage) | the storage section reads it |
| `/etc/crypttab` | systemd-udev `cng` | empty | empty | OwnedBy(Storage) | host block devices; storage does not parse it yet |
| `/etc/selinux/config` | selinux-policy `cng` | yes | yes | OwnedBy(Selinux) | the SELinux section reads it; no renderer carries the mode |
| `/etc/locale.conf` | systemd `cng` | yes | yes | OwnedBy(KernelBoot) | kernelboot records every setting and writes them into the image when they differ from the base's |
| `/etc/yum.repos.d/redhat.repo` | subscription-manager `g` | 272,787 bytes | 119,378 bytes | OwnedBy(Rpm) | the repos section's; on 9.8 over the 256 KiB read limit, which degraded the config section |
| `/etc/chrony.keys` | chrony `cg` | `cn`, not a ghost | absent | Credential | NTP authentication keys, `<id> <hash> HEX:<key>` |
| `/etc/machine-id`, `/etc/hostname` | systemd `cng` | yes | yes | MachineState | § 5.2 members |
| `/etc/authselect/{nsswitch.conf,system-auth,password-auth,fingerprint-auth,smartcard-auth,postlogin,dconf-db,dconf-locks}` | authselect-libs `g` | yes | yes | Generated | `authselect select` writes them again |
| `/etc/audit/audit.rules` | audit(-rules) `cng` | yes | yes | AuditRules | `augenrules --load` writes it from `rules.d` with the units exactly as packaged; carried with a warning otherwise |
| `/etc/avahi/etc/localtime` | avahi `g` | yes | yes | Generated | avahi's `%post` copies `/etc/localtime` into its chroot |
| `/etc/crypto-policies/state/*` | crypto-policies `g` | yes | yes | Generated | written from `config` |
| `/etc/crypto-policies/back-ends/nss.config` | crypto-policies `cmng` | yes | yes | Generated | the walk's back-ends glob |
| `/etc/foomatic/hashes.d/hashes.new` | cups-filters `g` | empty | empty | Generated | rewritten while the host runs (mtime after install) |
| `/etc/ld.so.cache` | glibc `cmng` | yes | yes | Generated | ldconfig |
| `/etc/machine-info` | systemd `cng` | absent | absent | Generated | the walk's exact list |
| `/etc/pki/ca-trust/extracted/*` | ca-certificates `g` | 124 files | 124 files | Generated | `update-ca-trust` |
| `/etc/selinux/targeted/contexts/files/*.bin` | selinux-policy-targeted `g` | yes | yes | Generated | compiled policy |
| `/etc/udev/hwdb.bin` | systemd-udev `g` | yes | yes | Generated | `systemd-hwdb update` |
| `/etc/lvm/cache/.cache`, `/etc/modprobe.d/kvm.rt.tuned.conf` | lvm2, tuned `g` | absent | absent | Generated | LVM's device cache; written by tuned's profile functions (`/usr/lib/tuned/functions`) |
| `/etc/cni/net.d/87-podman-bridge.conflist` | podman `g` | absent | not a ghost | Generated | the default network podman's old CNI backend wrote |
| `/etc/vconsole.conf`, `/etc/X11/xorg.conf.d/00-keyboard.conf` | systemd(-udev) `cng` | yes | yes | Deferred | the locale and keymap item |

Packages not installed on either host, read from their RPMs with `rpm
-qp` on 2026-11-21, give the rest of the credential list: `bind` lists
`/etc/rndc.key` and `/etc/rndc.conf` (`cng`), `unbound` lists
`/etc/unbound/unbound_{control,server}.{key,pem}` (`g`) on both
releases; the `.pem` certificates are `Generated` beside their keys, as
`sscg`'s `localhost.crt` is. That one is on the unowned walk's list,
since `sscg` 4.0.3 owns it no longer; a package's own regular file there
is still carried when changed. `libreswan` has no ghost under `/etc`.

**Not covered by this branch:** on RHEL 9.8 `/etc/chrony.keys` is a
plain `%config(noreplace)` file (`cn`, 540 bytes stock). An admin who
adds a key makes it an `rpm -Va` content change, and that branch
collects it with its content. The credential list is applied to the
ghost branch only.

## Admission: one gate before every read

`crates/collect/src/inspectors/config/admit.rs`. Every exclusion the
config inspector has matches a path by its spelling, and the kernel
follows links in every component of a path, `lstat` included. Two
checks close that, and every branch (`rpm -Va`, ghost, the unowned
walk, orphans, authselect's edited files) runs both:

- **`locate`, before any rule is asked.** The path is normalized (`.`
  and repeated separators removed; a `..` is refused), and its directory
  is resolved with `resolve_final_target`. The result is a `Located`:
  the requested spelling and the physical one (the resolved directory
  plus the file name), equal when no directory above is a link. Under a
  link, the path is refused when the physical file is outside `/etc`
  (`AliasLeavesEtc`) or when `classify_ghost` does not call either
  spelling `Config` (`AliasToWithheld`: key material, host identity, the
  account databases, another section's file, a generated file). Every
  branch then applies its own exclusions (`is_excluded_unowned`, dev
  artifacts, DHCP, the SELinux store) to both spellings through
  `Located::spellings`. **The unowned walk and the orphan pass share one
  predicate**, `is_refused_unowned` in `config/mod.rs`: the silent lists,
  unit links and masks, dev artifacts, DHCP connections and authselect's
  PAM links. The walk records every unowned path it does not refuse, so
  the orphan pass only ever sees refused paths; while it applied almost
  none of the exclusions, that was an exclusion bypass, reproduced with
  a test fixture only, because the pass did not yet read dnf 4's history
  (below), that brought a refused path back as an `Orphaned` entry with
  its content. Its one exception is rpm's backup
  copies (`.rpmsave`, `.rpmnew`, `.rpmorig`), which the walk refuses
  beside the predicate: a `.rpmsave` is the edited config rpm kept when
  it removed the package. Add a walk exclusion to the predicate, never
  beside it, unless it is one only the walk may apply.
  **A copy of a protected file is screened as the file, at the
  boundary, not in the orphan pass.** The backup exception and a live
  link the walk reads through both reach copies, and no fixed-name rule
  matches `/etc/chrony.keys.rpmsave` or `/etc/shadow-.rpmsave`. So the
  read gate (`ScreenedExecutor::screen`) classifies a copy by its base
  name (`rpm_backup_base`), on the path and on the path a link resolves
  to: a withheld member's copy is withheld as that member, a carriable
  member's is another name for it. The collector refuses every copy of
  an account database (`users::holds_account_database`: the database,
  its `-` backup, rpm's copy of either) in `is_section_file`, and
  `admit::readable` and `locate` refuse a link or linked directory
  naming one. Every branch admits through these, so `rpm -Va`,
  authselect's advisories and the ostree tiers get the same screening.
  A copy of an ordinary config is still collected with its content, and
  redaction reads it in its file's format: `value_runs_to_line_end`
  (`redaction/patterns.rs`) judges `app.ini.rpmsave` by `app.ini`, so
  the INI end-of-line password and proxy password rules apply, while
  findings keep the copy's own path. By its own name a copy got only
  the generic pattern, which stops at whitespace and drops NSS and PAM
  words such as `files`.
  **Where the orphan pass gets removed packages.** dnf 4 (4.14 on RHEL
  9, 4.20 on RHEL 10) names no package in `dnf history list`: a row is
  the numeric ID, the cut-off command line, the date, an action summary
  such as `Removed` or `Reason Change`, and a count. So `dnf_history.rs`
  reads only the IDs from the list and passes them to
  `dnf history info <id> <id> ...`, `HISTORY_INFO_BATCH` (100) IDs per
  call, with the subscription-manager flag on every call. It prints a
  block per transaction, newest first, each with a `Packages Altered:`
  section of one line per package: the action, the NEVRA, the repo.
  `Removed` and `Obsoleted` count; `Upgraded`, `Downgraded`,
  `Reinstalled`, `Reason Change` and a line marked `**` (not finished)
  do not. Package names come only from that section, as the scriptlet
  output under it has lines like
  `1 Removed "/etc/systemd/system/multi-user.target.wants/rsyslog.service"`.
  Pass the IDs one by one: a range such as `1..last` merges the
  transactions into one block. Batches keep each call's arguments,
  time and output far inside the executor's limits (30 s, 64 MiB);
  without batches a long history could fail the one call and read as
  no removals. A batch that fails, times out or is cut short at the
  output cap (`ExecResult::truncated`) stops the read: the pass runs on
  the batches before it, and the config inspector records the
  `dnf_history_incomplete` warning (`DnfHistoryWarning`, read and total
  transaction counts and the failure). A cut-short batch is dropped
  whole, since its last NEVRA may be cut and read as a shorter name.
  `LocalDnf::detect` may run `dnf --version` before the list.
  **Which package a leftover belongs to.**
  `RemovalHistory::package_for`, in order:
  - rpm's own message: the scriptlet output's
    `warning: <path> saved as <path>.rpmsave`. A transaction that
    also installed, upgraded, downgraded or reinstalled a package gives
    the path to nobody: rpm reports those packages' kept configs in the
    same output, and the name rule picked removed `foo` for
    `/etc/foo-bar.conf.rpmsave` beside an upgraded `foo-bar`. A
    transaction that only removed gives it to its one removed package,
    or to the one the name rule below picks among its removed packages,
    or to nobody. A
    path rpm reported is never decided by name across transactions: the
    latest report wins, and an unresolved one is nobody's.
  - otherwise the file's name, less rpm's backup suffixes
    (`rpm_backup_base`): it equals a package name or starts with it and
    `.`, `-` or `_`; of several, the longest. Installed package names
    compete too, so `rsyslog-gnutls.conf.rpmsave` is not a removed
    `rsyslog`'s. A directory's name names none of its files, and a name
    inside a word (`bind` in `rpcbind.rpmsave`) names nothing.
  - a package installed on the host now, in any version or
    architecture, has left nothing over, whichever rule named it.
    `RpmState::host_package_names` holds every host package name:
    `packages_added` and the base-image ones in `baseline_suppressed`
    (`name.arch`). `installed_packages` is only `packages_added`.
  The substring rule before this sent `rsyslog-logrotate.conf.rpmsave`
  to `rsyslog` and `rpcbind.rpmsave` to `bind`. A package removed with
  `rpm -e` is not in dnf's history, so its leftovers are not found
  (RHEL 9.8, 2026-12-21). The real output of both commands after
  removing packages is in `testdata/fixtures/config/dnf-history/`, with
  the user name, a filesystem UUID and the rescue kernel's machine ID
  replaced; the upgrade, downgrade and reinstall lines in the tests are
  hand-written, because the guests' repos refused downloads. A RHEL 9.8
  scan after removing `rsyslog` and `chrony` with edited configs listed
  `/etc/rsyslog.conf.rpmsave` and `/etc/chrony.conf.rpmsave` as
  `Orphaned` and withheld `/etc/chrony.keys.rpmsave` as a service key
  (2026-12-21). Package ownership and `rpm -Va` rows are not
  exclusions: the walk and the orphan scan check them on the walked
  spelling only (next bullet). With `/etc/app/state -> /etc`,
  `/etc/app/state/chrony.keys` read `/etc/chrony.keys` as `Config` before
  the first version of this gate; the same held for `machine-id`,
  `shadow` and a `/etc/yum.repos.d` alias, and all stay refused. A
  packaged path refused this way (ghost or `rpm -Va`) is a scan warning
  naming the path and the physical file; a walked one is skipped
  silently.
- **A file is carried only at its real path.** The unowned walk
  (`walk_recursive_inner` in `walk.rs`) never enters a link to a
  directory, wherever it points: a link inside `/etc` leads to a
  directory the walk reaches by its own name, and one out of `/etc` holds
  nothing the section carries. Each link goes to the walk's `links`
  list instead, and the inspector names links in scan warnings, after
  every branch has collected. A link a package owns is not named here:
  the package puts it in the image, and a target out of `/etc` is
  runtime or package data (httpd's `logs`, `modules` and `run`). A link
  no package owns is named:
  - a link out of `/etc` (a target that is not `/etc` or below it, so
    `/etc-other` is outside): "the files behind it are not carried.";
  - a link inside `/etc` that no exclusion list covers, with what was actually collected under its target: "N
    file(s) under it are carried at <target>, and the link is not.
    Recreate it in the image if it is needed.", or, when nothing was
    (the target is excluded, `/etc/rpm/...`, or empty), "no file under
    it is carried, and neither is the link."
- **A package link an administrator repointed is named.** `rpm -Va`
  reports it with `L` in the fifth flag column and nothing in the size
  or digest columns, so no branch carries it, and the image gets the
  package's target. Every such row, file or directory link, in `/etc`
  or anywhere else, gets a scan warning: "<path> is a link a package
  ships, and its target was changed on the host, to <target>. The image
  gets the package's link target: recreate the host's link in the image
  if it is needed." The target is the host's `readlink`; when it cannot
  be read, the ", to <target>" part is left out. Notice only: the link
  is never carried. Not named: a link under `/etc` to `/dev/null`,
  carried as a mask, and `/etc/pam.d/<name>` resolving to
  `/etc/authselect/<name>` for a file `authselect select` writes
  (`AUTHSELECT_GENERATED`). A PAM link to any other file under
  `/etc/authselect/`, such as a custom profile's, is named: the image
  does not recreate it.
- **The collector records every entry at its real path,** whichever
  branch found it (`ConfigCollector::real_path`, through
  `admit::locate`): an `rpm -Va` row or a `%ghost` file rpm lists
  beneath a directory link is recorded at the physical path, and
  `contains` dedupes by it, so the walk's real spelling does not add a
  second row. The machine-state screen still checks the requested
  spelling as well as the real one and the read path, the carriable
  class is taken from either spelling, and a member only the requested
  spelling names is withheld at its real path, unread (an IQN listed at
  `/etc/iscsi/initiatorname.iscsi` under a linked `/etc/iscsi`): snapshot
  validation refuses a `MachineState` entry at a path its class rule does
  not name, and the member is excluded by default anyway. And `entry_mut` and `is_withheld` resolve a
  path the same way, so a modernization advisory found under a link's
  spelling (`/etc/init.d/custom`) lands on the real-path entry.
- **Why not both spellings.** The walk used to enter a link and carry
  each file under the link's name as well, so an application reading
  the alias found it. On RHEL 9.8 and 10.2 (measured 2026-11-27) that
  put a CA file written through `/etc/ssl/certs`, ca-certificates' link
  to `/etc/pki/tls/certs`, in the export at both paths, and
  `COPY config/etc/ /etc/` turned the image's `/etc/ssl/certs` link into
  a directory holding only that file, losing `ca-bundle.crt` there. The
  cost of the rule: an administrator's own directory link
  (`/etc/httpd/conf.d -> ../httpd-live`) is not in the image, and
  the warning names it. Every directory `COPY` of the export (the
  repository and GPG key directories before the packages, each config
  root, the drop-ins and the quadlets) is also preceded by a link check
  over every directory it writes into, so a directory on the source host that is a link in the
  base stops the build before any `COPY` replaces it.
- **Why `/etc/yum/vars` never doubled.** It is a link to `../dnf/vars`
  on both releases, but `/etc/yum/` is on `UNOWNED_EXCLUDE_PREFIX`, so
  the alias spelling was dropped by the exclusion list, not by any link
  rule. The physical `/etc/dnf/vars` file is carried.
- Measured on `rhel9` and `rhel10`, 2026-11-21, after drift runs: no
  packaged file lies under a directory link in `/etc` (`find /etc -type
  l -xtype d` against `rpm -qa` file lists), and every directory link
  there points out of `/etc` (`/etc/httpd/logs`,
  `/etc/swid/swidtags.d/redhat.com`) or at a directory the walk reaches
  by its own name (`/etc/ssl/certs`, `/etc/yum/vars`,
  `/etc/xdg/systemd/user`).
- **`readable`, inside `capture_config`.** A regular file is read. A
  link is followed to its end: `/dev/null` is a mask, kept empty and
  never opened; a FIFO, socket or device is never opened; a regular file
  under `/etc` is read only when `classify_ghost` calls its path
  `Config`; anything else is not read. One exception leaves `/etc`: a
  custom authselect profile's link into the shipped profiles. A modified
  packaged file re-pointed at a withheld file is a scan warning; a walked
  link leaving `/etc` (other than the `/var` and `/usr` cross-tree cases
  and the allowlist) is a `CrossTreeSymlink` advisory with no content.
- **The reads that only decide** (DHCP detection over
  `system-connections`, the crypto policy, the anacrontab modernization
  rule, the empty-unit-file mask test in `is_excluded_unowned`) go
  through `may_read_to_decide`: the same `locate` and `readable` as a
  capture, so a link or linked directory to key material or out of
  `/etc` is never opened even though nothing read is kept.
- **No warning holds a value read from a file, even after validation.**
  Warnings reach the snapshot, the README, the HTML report and the audit
  report, and `redact()` does not scan them. Every config warning is
  fixed text plus paths: both crypto-policy warnings name
  `/etc/crypto-policies/config` and never the policy, because a value
  that passes the name check can still be a secret
  (`/etc/crypto-policies/config -> /etc/app/credentials` holding
  `PASSWORD:<value>` passes it, and both admission checks admit the
  link); a failed `authselect check` gives its exit code only, because
  its diagnostics can repeat `authselect.conf` (an unknown profile, in
  brackets). The paths a warning names (refused paths, link targets, the
  audit reasons) and `io::Error` text are not file content. The
  collected files carry the values, and redaction covers those.
- **`rpm -Va` decides the kind before it reads**: a metadata-only row is
  dropped before content capture, so a ghost FIFO with a `.M.......` row
  is never opened.

**Known limitation:** the checks and the read are separate calls, so a
file replaced between them (a regular file swapped for a FIFO, or a
directory for a link) is read as what it became. Closing that needs the
executor to open with `O_NONBLOCK` and check type and path through the
descriptor. Not covered by the gate: the ostree branch of the config
inspector (not reached, since the inspector applies to package-based
hosts only), and readers outside it, such as the repos section's
`collect_repo_files`, which opens each `*.repo` entry without a type
check.

### Link notices on real hosts, measured 2026-11-27

Binary `6f50f2ee`, RHEL 9.8 and 10.2, scans as root:

- **httpd's own links give no notice.** With `httpd` installed,
  `/etc/httpd/modules`, `run` and `state` (all `httpd-core`, targets out
  of `/etc`) produce no scan warning on either release.
- **A repointed package link gets the new notice, word for word as
  above.** `ln -sfn /var/log/httpd-alt /etc/httpd/logs` (a directory
  link) and `ln -sfn /etc/pki/tls/certs/ca-bundle.crt
  /etc/pki/tls/cert.pem` (a `ca-certificates` file link) each give
  `rpm -V` `....L....` and one warning naming the path and the host's
  `readlink` text. The image keeps the packages' targets
  (`../../var/log/httpd`,
  `/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem`).
- **No false notice on a stock host or after driftify standard:** no
  warning names `/etc/nsswitch.conf` or a PAM link on either release,
  authselect-configured (10.2 stock, both after driftify) or not (9.8
  stock).

## `/etc/audit/audit.rules`

`config/audit_rules.rs`. With the packaged units, `augenrules --load`
builds the file from `/etc/audit/rules.d/*.rules` (which the walk and
`rpm -Va` carry) and loads it: `ExecStartPost=-/sbin/augenrules --load`
in `auditd.service` on RHEL 9.8 (audit 3.1.5), `ExecStart=/usr/sbin/augenrules --load`
in `audit-rules.service` on RHEL 10.2 (audit-rules 4.0.3), whose
`auditd.service` has no loader. Both units are in
`testdata/fixtures/config/audit/`, copied from the hosts on 2026-11-21
(`rpm -V` clean). RHEL also supports loading the file directly: copy
the unit to `/etc/systemd/system/`, comment out the `augenrules` line
and enable the `auditctl -R /etc/audit/audit.rules` line the RHEL 9 unit
ships commented (its own comment and the RHEL 9 hardening guide,
"Disabling augenrules").

`augenrules` (read on both hosts) always writes its output when
`rules.d` exists, since the output starts with a header line, and loads
the old file unchanged when `rules.d` is missing.

**`source` does not read the units.** Parsing them, as it first did,
missed effective overrides: dash-prefix drop-in directories (`audit-.service.d`
applies to `audit-rules.service`), `/run`, hidden files, type-wide
precedence, zero-length masks, quoted arguments (`"--check"`) and
continued lines. Each was a case where the scan dropped a file the host
loads. So the file is `Augenrules` (not collected) only when all of
this holds, by presence alone:

- `/etc/audit/rules.d` is a directory;
- at least one loader unit (`auditd.service`, `audit-rules.service`) is
  in `/usr/lib/systemd/system/`, a regular file the file-flags query
  lists (`GhostQuery::packaged_units`), and `rpm -Va` ran to the end
  with no row for it. A failed or killed `rpm -Va` is not "unmodified":
  `RpmState::verification_results` is `None` then (from
  `RpmSection::rpm_va_complete`, which the snapshot does not record),
  and the file is carried;
- for both units, nothing else exists at `<dir>/<unit>` or at any
  drop-in directory systemd reads for it (`<unit>.d`, each dash prefix,
  `service.d`), in every directory of the system unit search path
  (`systemd.unit(5)`: `/etc`, `/run`, `/usr/local/lib`, the control,
  attached, transient and generator directories, and `/usr/lib` beyond
  the packaged file). A drop-in directory counts whatever it holds;
- no top-level link in those directories names a loader unit under
  another name (an alias, whose drop-ins systemd also reads).

Anything else is `Carried(Reason)`: collected, staged by both exports,
and a scan warning names the file and the path found (or the check that
could not run). Neither clean guest has a `service.d` directory under
`/etc` or `/usr/lib` (§ the `service.d` search in
`real-host-validation-runs.md`), so the stock layouts measured on 9.8
and 10.2 are `Augenrules`. A release that ships a type-wide vendor
drop-in (Fedora's `service.d/10-timeout-abort.conf`) would carry the
file with a warning on every host; that is the intended side to err on.

Carrying is the safe side: a carried file `augenrules` regenerates is
only rewritten at the first audit start, while a dropped file the host
loads directly leaves the image with no audit rules. Nothing sets the
host's 0640 on the staged file, as nothing does for the `rules.d` files.

**Not measured:** no host here was switched to direct loading, and the
`/run` and alias checks rest on `systemd.unit(5)`, not on a booted host.
A host where `audit-rules` is removed on RHEL 10 has only the packaged
`auditd.service`, which loads nothing, and is called `Augenrules`; the
file is dropped there, but nothing on that host loads it either.

## authselect

- `/etc/authselect/authselect.conf` (profile id, then one feature per
  line) is collected, never staged (`owned_elsewhere`), and rendered by
  `render/authselect.rs` as `RUN authselect select <profile> <features>
  --force` after the Configuration Files `COPY`, so a custom profile is
  in place. Every word is a `BareWord`; a refusal renders a FIXME.
- The generated files (`nsswitch.conf`, the PAM stacks, `dconf-*`) are
  not collected: `authselect select` writes them again. Neither are the
  `/etc/pam.d/<name>` links to them: packages own those, except RHEL
  10's `switchable-auth`, which the unowned walk skips with
  `is_authselect_generated_pam_link`, the same test that exempts them
  from the repointed-link notice. The test is name for name
  (`pam.d/<name>` resolving to `/etc/authselect/<name>`, a generated
  file), not "any link into `/etc/authselect/`": an admin's link into a
  custom profile is not recreated by `select` and is still collected.
  An alias whose target is an `AUTHSELECT_GENERATED` file, such as
  `/etc/authselect/system-auth`, is rejected at admission (`admit.rs`
  `readable`: the target classifies as generated, so it is
  `LinkToWithheld`). An alias of `switchable-auth` under another name is
  a withheld `authselect_switchable` row, never a config file, and the
  read gate refuses it to every other section: see
  `machine-state-class.md` on another name for a carriable member.
  `/etc/authselect/switchable-auth` itself is the `authselect_switchable`
  machine-state member, recorded and excluded by default. It is not in
  `AUTHSELECT_GENERATED`, because that list also drives the `authselect
  test` comparison below, which has not been measured for it.
  `user-nsswitch.conf` is admin input and is carried as a file (a ghost
  of `authselect-libs` on RHEL 9, unowned on RHEL 10). Only RHEL 9's
  authselect reads it: on RHEL 10, 1.5.2 ignored its `passwd:` line, no
  package owns it and the library does not contain its name (measured
  2027-01-01). A line for an image there goes in a custom profile's own
  `nsswitch.conf`.
- **Hand edits to the generated files** become `Modernization`
  advisories (an existing entry at that path is turned into one, so it
  is not copied over what `select` writes). Two sources, because
  `authselect check` is not enough on RHEL 10:
  - `authselect check`. It names a changed mode or a replaced link on
    both releases, and a content edit only on 1.2.6. A check that exits
    non-zero without naming a file or saying "not valid" is
    `AuthselectCheck::Failed`, never a clean result.
  - Each generated file under `/etc/authselect/` that is a regular file
    against `authselect test --<file> <profile> <features>`. `test`
    prints `File <path>:` and then the content; the file on disk has a
    header (`# Generated by authselect on <date>` and one more line on
    1.2.6, four lines on 1.5.2) up to the first blank line. With the
    header and trailing line breaks set aside the two are byte-equal on
    an untouched configuration from both releases.
  - A check or comparison that could not run is one scan warning naming
    why. A check that reports a change but no file is found is another.
- **Custom profiles.** `authselect create-profile <name> -b <base>
  --symlink-meta --symlink-pam` links `README`, `REQUIREMENTS` and the
  PAM templates into `/usr/share/authselect/vendor/<base>/` (RHEL 10
  adds `switchable-auth`). The walk collects such a link
  (`is_authselect_profile_link`) as a file with what it resolves to,
  instead of a cross-tree advisory. The renderer selects `custom/<name>`
  only when every config entry under `/etc/authselect/custom/<name>/`
  and its `README` are staged; otherwise the section is a FIXME naming
  the missing files and the command to run.
- **A custom profile's `nsswitch.conf` needs `altfiles` in the image.** It
  comes from the host, and RHEL 9.8's `sssd` template has neither the
  source nor a `with-altfiles` feature, so selecting that feature fails
  there (`Unknown profile feature`). `render/nsswitch.rs` edits the image's
  copy before the select line instead, which works on both releases. A
  template linked with `--symlink-nsswitch` is carried as a file with the
  host's content, as the other links are, so it is edited too.
  `altfiles_gap` in core judges the line as authselect writes it for the
  selected features. The check after the select line, a lookup of
  `bin`, decides what it does not judge. Shipped profiles get neither. What happens without the source:
  [bootc-base-groups-and-users](bootc-base-groups-and-users.md).

### Measured in rhel-bootc 9.8 and 10.2, 2026-11-21

On `rhel9` and `rhel10`, in throwaway containers and `podman build`
from `registry.redhat.io/rhel9/rhel-bootc:9.8` and
`registry.redhat.io/rhel10/rhel-bootc:10.2`, no host files changed.
The bytes the tests use are in `testdata/fixtures/config/authselect/`.

| | RHEL 9.8, authselect 1.2.6 | RHEL 10.2, authselect 1.5.2 |
|---|---|---|
| base image before any select | `No existing configuration detected.`, exit 2; `/etc/pam.d/system-auth` and `/etc/nsswitch.conf` regular files | profile `local`, no features; files are links into `/etc/authselect/` |
| `COPY` of `user-nsswitch.conf`, then `RUN authselect select sssd with-faillock with-mkhomedir --force` | exit 0 | exit 0 |
| what `--force` overwrote (its backup under `/var/lib/authselect/backups/`) | the base's own `fingerprint-auth`, `nsswitch.conf`, `password-auth`, `postlogin`, `smartcard-auth`, `system-auth`, replaced by links into `/etc/authselect/` | the `local` profile's output: `authselect.conf`, `dconf-db`, `dconf-locks`, the PAM files, `nsswitch.conf`, `switchable-auth` |
| carried `user-nsswitch.conf` line `hosts: files dns myhostname` | in the generated `nsswitch.conf` | in it, as `hosts:      files  dns myhostname`, which is the profile's own line: 1.5.2 does not read the file |
| `authselect check` afterwards | `Current configuration is valid.`, exit 0 | the same |
| `bootc container lint` | 12 passed, 1 skipped, 1 warning: `var-tmpfiles` for the select backup under `/var/lib/authselect/backups` | the same |
| `--nobackup` added | fails: `Directory [/var/lib/authselect] does not exist`, exit 5 | builds, check valid; lint still warns `var-tmpfiles`, for other files in `/var` |
| a line appended to `/etc/authselect/system-auth`, mode kept: `authselect check` | exit 3, `[error] [/etc/authselect/system-auth] has unexpected content!` | exit 0, `Current configuration is valid.` |
| `chmod 0600 password-auth`: `authselect check` | names it, `has wrong mode [0600], expected [0644]!` | the same |
| `sed -i` through `/etc/nsswitch.conf` (replaces the link) | `is not a symbolic link!`, `was not created by authselect!` | the same |
| `rpm -V authselect-libs` after the content edit | nothing for the file | the same |
| `rpm -V` after `chmod` of a ghost file | `.M.......  g /etc/authselect/password-auth` | the same |
| `authselect create-profile corp -b sssd --symlink-meta --symlink-pam` | 7 links into `/usr/share/authselect/vendor/sssd/`, 3 copied files | 8 links (adds `switchable-auth`) |
| select of that profile with `README` removed | `Unable to find profile [custom/noreadme]`, exit 1; the build fails the same way | the same |
| select with the `system-auth` template removed | exit 0, check valid, `system-auth` holds only its header (91 bytes): an empty PAM stack | the same (255 bytes) |
| custom profile staged as the export did before: links dropped | build fails at the select line | the same |
| links staged as files holding what they resolve to (what the export does now) | builds; `custom/corp with-faillock` selected; check valid; lint as above | the same |
| links staged as links | builds, same results | the same |

So `--force` is needed on RHEL 9 (the base has files authselect did not
write) and harmless on RHEL 10; `--nobackup` is not usable on RHEL 9.
The select adds its backup directory to a `var-tmpfiles` warning the
image raises without it, and adds no warning of its own.

### `switchable-auth` on RHEL 10, measured 2026-11-27

On `rhel10` (RHEL 10.2, authselect 1.5.2), binary `6f50f2ee`, stock,
after the ownership fixture and after driftify standard: every export
build printed, at its `RUN authselect select ... --force` step,

```
[error] [/etc/pam.d/switchable-auth] is not a symbolic link!
[error] [/etc/pam.d/switchable-auth] was not created by authselect!
```

- **The source is the export's config `COPY`, not the base.** In the
  base and on the host `/etc/pam.d/switchable-auth` is a link to
  `/etc/authselect/switchable-auth`, and neither path is owned by any
  package, `%ghost` included (`rpm -qf`), so it is not in
  `AUTHSELECT_GENERATED` and the ghost rule never sees it. The unowned
  walk collects the link as an actionable `pam` file holding what it
  resolves to and stages `config/etc/pam.d/switchable-auth` as a
  regular file, while the target itself is withheld as the
  `authselect_switchable` machine-state member. `authselect select local
  --force` run alone in the base prints nothing.
- **The image ends correct.** `--force` replaces the copied file with
  the link again; afterwards `authselect current` names the host's
  profile and features (`local`; `sssd` with `with-faillock` after
  driftify) and `authselect check` says `Current configuration is
  valid.` (exit 0). The cost is the two lines and one more file in the
  select's backup under `/var/lib/authselect/backups/`.
- Measured fixed, 2026-11-28, binary `d815a368`, `rhel10` after
  driftify standard (`sssd` with `with-faillock`): the snapshot has no
  `pam.d/switchable-auth` row and the scan export and an unchanged
  refine export stage nothing there. Both builds' `authselect select
  sssd with-faillock --force` step printed no `[error]` line. In both
  images `/etc/pam.d/switchable-auth` is a link to
  `/etc/authselect/switchable-auth`, `authselect current` names `sssd`
  and `with-faillock`, and `authselect check` is valid (exit 0).
- RHEL 9.8 does not have the file. The stock test host and
  `rhel-bootc:9.8` are not configured with authselect (`authselect
  current` exits 2) and the export renders no select line; after
  driftify selects `sssd with-faillock`, the export's select line
  prints no `[error]` and the image's `authselect check` is valid.

## Other files the branch reaches

- `sssd.conf` and `conf.d/*.conf`: carried with their host mode, like
  every config file (skill `carried-file-ownership`); there is no fixed
  `chmod 0600`, since a mode SSSD started with on the host is one it
  accepts, and a `0400` `sssd.conf` stays `0400`. A `*_authtok` value is redacted
  whole: SSSD's INI value is the rest of the line, spaces, tabs and
  quotes included, and a password spelled like an NSS word (`files`) is
  still a password. The SSSD pattern sets `filter_nss_pam_tokens:
  false`, which the generic `password=` patterns set to true.
- `/etc/default/grub`: the `grub_defaults` modernization rule makes it an
  advisory on any branch; it is never copied. Translating its
  `GRUB_CMDLINE_LINUX` into kargs.d is not done.
