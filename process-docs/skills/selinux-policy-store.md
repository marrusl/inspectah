---
name: selinux-policy-store
description: Where an SELinux host keeps its local modules (and their CIL), disabled modules, port labels and persistent booleans, what the base's store holds, how semanage.conf's store-root is lexed, why warnings never name the store's path, which module names may reach a command suggestion, and why the collector reads the policy store rather than /etc/selinux/<type> or semanage boolean -l.
---

# The SELinux policy store

`/etc/selinux/<type>/` is the **installed** policy: what the kernel loads,
plus `contexts/files/file_contexts.local` and `.subs`, which libsemanage
writes out on every commit. The **policy store** that `semodule` and
`semanage` modify is somewhere else:

| Host | Store root | Where it comes from |
|---|---|---|
| Package-mode RHEL 9 and 10 | `/var/lib/selinux` | libsemanage's default; `semanage.conf` sets no `store-root` |
| bootc images (`rhel-bootc:10.3`) | `/etc/selinux` | `store-root=/etc/selinux` in `/etc/selinux/semanage.conf` |

The active store is `<store-root>/<type>/active`. `PolicyStore::active()`
in `crates/collect/src/inspectors/selinux.rs` reads `store-root` from
`semanage.conf` and falls back to `/var/lib/selinux`, so read anything
else in the store through it (`PolicyStore::join()`).

**A diagnostic never names the store's path.** Both parts of it are
configuration (`store-root`, and `SELINUXTYPE` from `/etc/selinux/config`),
each value runs to the end of its line, and warnings are not redacted, so
`store-root = /var/lib/selinux # password=...` would carry the note into
both exports' snapshot and audit report, the README and the HTML report.
`PolicyStore` has no `Display`; a warning names the store by
`PolicyStore::LABEL`, a place in it by its relative name
(`modules/disabled/ in ...`, `the priority 400 modules in ...`), and an
error by `e.kind()` only, since an I/O error's text can hold the path
(the size-cap error in `RealExecutor::read_file` does, and so does every
`MockExecutor` error). A new warning about the store follows the same
rule; `a_configured_store_root_reaches_no_export` checks every file of
both exports and refine's view for a sentinel in `store-root`.

`store_root_from_conf()` follows libsemanage's own lexer and parser
(`libsemanage/src/conf-scan.l` and `conf-parse.y`, SELinux 3.6), not a
generic `key=value` reading, because the two differ where it matters:

- `"..."` around the value is stripped, so `store-root = "/etc/selinux"`
  is `/etc/selinux`. Flex takes the longer of the quoted and unquoted
  rules, so a quoted value followed by anything, even a trailing space,
  is read unquoted and keeps its quotes.
- An unquoted value runs to the end of the line. `#` there is literal:
  the lexer has no inline comments, so do not add shell-style stripping.
- Every assignment replaces the last (`parse_store_root_path` frees the
  old path). Taking the first one read a stale store silently. Until 2026-11-21 the module collector read
`/etc/selinux/<type>/active/modules/400`, which does not exist on a
package-mode host, and its unit test mocked that same path, so the suite
passed while every module on RHEL 9.8 and 10.2 went unreported.

## Modules

`active/modules/<priority>/<name>/` holds `cil`, `hll` and `lang_ext`
(all bzip2-compressed except `lang_ext`). Priorities are directories
named by number, beside `disabled/`.

- **100**: the base policy, from `selinux-policy-<type>`. Not local.
- **200**: modules an RPM installs with `%selinux_modules_install`
  (`container`, `insights_core`, ...). The package carries them. Not local.
- **400**: `semodule -i`'s default. Local, except `extra_varrun` and
  `extra_binsbin`, which selinux-policy's own `varrun-convert.sh` and
  `binsbin-convert.sh` generate there and its RPM macros rebuild in every
  transaction; the bootc base image already carries `extra_varrun` at 400.
- **Any other number**: local, put there with `semodule -X <n> -i`.

**Which names are priorities.** libsemanage writes a priority's directory
with `%03u` (`semanage_module_get_path` in `modules.c`), and its listing
(`semanage_direct_list_all` in `direct_api.c`, SELinux 3.6, read in
source) passes over hidden names and `disabled`, reads every other name
with `strtoul` as a priority it accepts only from 1 to 999, then opens the
directory at the `%03u` name. So the only directories it reads modules
from are `001` to `999`, zero-padded to three digits. Other names do not
all fail its listing: `0400` parses as 400 and reopens `400`, so the
listing can succeed when `400` exists. inspectah does not follow
libsemanage name by name. Its own rule is conservative: only `001` to
`999` are priorities, and `000`, `1000`, `50`, `0400` and any other
non-hidden name are not. `modules_entry` in the collector encodes this
for the host and the base. On the host such an entry withholds the custom modules with a
warning naming it; in the base its entries are counted as left out. Do
not read a directory name with a plain `parse::<u16>()`: `000/ghost` then
reads as a local module at priority 0 and is carried. The recorded base
stores (`testdata/fixtures/selinux/base-*`) hold only `100`, `200` and
`400`.

The generated-module exception holds at 400 only (the CentOS Stream
`selinux-policy.spec` generates them there); a module with either name at
any other priority is the administrator's and is reported.

`disabled/` holds one empty file per module turned off with `semodule
-d`, by name and whatever its priority; the module stays installed and
the policy is built without it. The collector puts every name there in
`disabled_modules`, with origin `local` when the module is at a local
priority and `packaged` otherwise, and removes a disabled local module
from `custom_modules`: offering it for installation as active would
switch on policy the host turned off. A store with no `disabled/` has
nothing disabled; one that cannot be read is a scan warning and withholds
the custom modules (below). The
Containerfile names disabled modules in a FIXME with a commented
`semodule -d` line rather than running it: a module the target policy
lacks fails the build, disabling a base module changes confinement
broadly, and an aggregate does not record which hosts disabled it.

Every module directory is read with `read_dir_strict`: `read_dir` drops
entries it fails to read, and a partial listing looks complete.

### A complete inventory, or none

Which copy of a module is in effect depends on every priority directory
and on `disabled/`, so the collector records custom modules only from an
inventory read in full; otherwise it records none, sets
`selinux.module_inventory` to `incomplete` and warns that the modules were
withheld. An empty `custom_modules` therefore does not mean "none": a
fleet merge with any incomplete input carries no custom module and no
conflict (`ModuleInventory::FleetIncomplete`), because another host's
copy of a name would otherwise be carried with no conflict. For the same
reason the field has no `serde(default)`: a snapshot without it does not
load, since absence would read as `complete`.

A walk can also succeed on every read and still be wrong: libsemanage
commits by building a sandbox and renaming it over `active/`
(`semanage_commit_sandbox` in `semanage_store.c`, SELinux 3.6), so a
`semodule` run between the listing and the reads mixes two generations.
The collector takes no lock. It reads `active/commit_num`, which every
commit rewrites, before the walk and again after the last CIL read;
missing, unreadable or changed, the inventory is incomplete. A
`disabled/` the `modules/` listing named and a later read does not find
was removed by a commit, so it is incomplete too, not "nothing
disabled". A test fixture of a store needs a `commit_num`, or every
module is withheld (`MockExecutor::with_file_rewritten_after_read`
simulates a commit).

The base image's store gets no `commit_num` check: it is read by
`podman exec` in a container inspectah created from the image and runs
nothing else in, so no transaction can commit to it during the read.
`extract_baseline` in `crates/collect/src/baseline.rs` creates it with
`sleep infinity` as its entrypoint and no network, and every command it
then runs there (`rpm -qa`, `cat`, `getent`, `find`, `base64`) only
reads. A command that writes to the store added there would need the
check.

Module names are directory entries, or arrive in an imported snapshot,
so they can hold anything. The collector keeps every name as inventory;
the Containerfile renderer puts one in a command suggestion, written
(`# RUN semodule -d <name>`) or implied (the `semodule -c -E <name>`
instructions), only when `is_module_name()` in
`crates/core/src/types/selinux.rs` accepts it. That is libsemanage's
`semanage_module_validate_name` (`libsemanage/src/modules.c`, SELinux
3.6): `^[a-zA-Z](\.?[a-zA-Z0-9_-])*$`, ASCII only. libsemanage checks
every module it installs, disables or extracts against it, so a name
that fails is nothing `semodule` can act on. Such a name goes in a
`FIXME` of its own, written as a Rust string literal (`{:?}`), so it
reads as one value and a newline in it is `\n`; `comment::join_lines`
also escapes terminators in every comment line. A suggestion is a
comment, but an operator who uncomments `# RUN semodule -d apache;id`
runs `id`.

The snapshot holds each local module's CIL (`LocalModule.cil`), so the
Containerfile carries the module: both export paths stage it at
`selinux/modules/<name>.cil` and the policy `RUN` loads it with
`semodule -i`. `ModuleName` deserializes only from a name `is_module_name()`
accepts, so no other name reaches a file name or a command. Two names that
differ only in case are two modules to libsemanage and one file on a
case-insensitive filesystem, so staging opens each file with `create_new`
and stops the export with an error naming both modules.

### Reading a module's CIL

`collect_custom_modules` walks every priority directory, not only the local
ones, so it can choose each name's copy in effect before it records
anything. Of all the copies of one name, at 100, 200 and any local priority,
the highest priority is the one the policy is built from (source reading,
libsemanage `semanage_store.c`). A name in `disabled/` has none. Only a copy
in effect at a local priority, and not generated, is recorded. A local copy
below the one in effect does nothing on the host, so it is a scan warning
naming the module and both priorities and is not carried. `semodule -i`
installs at 400, which sits above the base's own copies at 100 and 200.

`active/modules/<priority>/<name>/cil` is bzip2-compressed by default;
`bzip-blocksize=0` in `semanage.conf` stores it plain. The collector reads
the file as bytes through `PolicyStore::join` and decompresses it when it
starts with the bzip2 magic (`BZh`), so it assumes no tool in the base
image beyond coreutils. libsemanage keeps a `cil` for every module, whatever
language it was installed from. The read is capped at
`MAX_MODULE_CIL_BYTES`, compressed and decompressed; a module over the cap,
unreadable, or with a name that fails `is_module_name()` is a scan warning
naming the module and never the store's path.

A module's text goes through the file-content redaction pass
(`selinux/modules/<name>.cil` is its key). `module_is_redacted` answers for
staging and the render alike: the flag, or a CIL holding a `REDACTED_<KIND>_<N>`
token or the URL mask `[REDACTED]`. Such a module is not staged and not
loaded; a placeholder is not policy, and `[REDACTED]` inside a `filecon`
path is still a valid regex.

### Permissive domains are modules

`semanage permissive -a T` writes the module `permissive_T` at priority 400,
whose whole decompressed CIL is `(typepermissive T)`. The render recognizes
that exact content, trimmed, under the name `permissive_T` with `T` a valid
CIL name (`LocalModule::permissive_type`), and writes `semanage permissive -a
T` for it, which stores the same module. Any other module, including a
hand-named one holding only a `typepermissive`, is loaded with `semodule -i`
under its own name. A top-level `typepermissive` in a carried module is named
in the Containerfile comment and the audit report
(`permissive_effects().types`); one nested in a `block`, `in`, `macro` or
`optional` may name a scoped type, so it is reported as not resolved. inspectah
does not evaluate CIL. `semanage permissive -a` on a domain already permissive
exits 0 with no change; on a type the policy lacks it exits 1.

## Port labels

`semanage port -a` writes `active/ports.local`: `portcon <protocol> <port or
low-high> <context>` lines. The collector reads that file
(`collect_port_labels`), so a host without `semanage` still reports its port
labels. The earlier `chroot semanage port -l -C` reported nothing, silently,
on such a host (a package-mode RHEL 9 host without `policycoreutils-python-utils`).
An unreadable file is a scan warning and an absent one means none.

## The base's store

The scan reads the same files in the baseline container, into
`baseline.selinux` (`BaseSelinux`, `crates/core/src/baseline.rs`), so the
render can leave out what the base already holds: `booleans.local`,
`file_contexts.local` and `.subs`, `file_contexts.subs_dist` (the policy's own
equivalences), `ports.local`, and the module inventory, by name, of every copy
in effect at a local priority (the generated `extra_varrun` included) and every
name in `disabled/`. The base's `/etc/selinux/config` goes through
`parse_selinux_config` in `crates/core/src/selinux_config.rs`, the one parser
the host and the base share, and the `kargs` of every file in
`/usr/lib/bootc/kargs.d/*.toml` supply `kernel_args`. A read that fails fails
the extraction and leaves no `baseline`; an absent file is none, and an absent
or incomplete config is `None` in the field it would fill.

What the bases hold (measured 2026-12-05): `booleans.local` with
`virt_use_nfs=1` and `virt_sandbox_use_all_caps=1` (set by `container-selinux`'s
`%post`) on RHEL 9.8, 9.9 and 10.3; no `file_contexts.local`, `.subs` or
`ports.local` content; at priority 400 nothing on RHEL 9 and only
`extra_varrun` on 10.3; nothing in `disabled/`, no file in `kargs.d`;
`SELINUX=enforcing` and `SELINUXTYPE=targeted`. On all three the store root is
`/etc/selinux`, and `/var/lib/selinux` does not exist.

Two things differ by minor release, measured on a real host on 2026-12-06:

- **RHEL 10.2's base holds `permissive_rhcd_t`; 10.3's does not.** On 10.2 the
  `rhc` package adds it in `%post`, so the render leaves a host's `rhcd_t` to
  the base there; on 10.3 it carries `semanage permissive -a rhcd_t`. Read the
  base's module inventory, not the packaging, to know what a base holds.
- **The `enforcing=` the policy loader takes.** With two `enforcing=` on the
  command line, RHEL 9.8 takes the first and RHEL 10.2 the last. The scan
  reads each with the loader's rules (`boot_enforcing`, `crates/core/src/cmdline.rs`);
  when they read differently it records `kernel_enforcing: null` with a scan
  warning, and the boot mode falls back to the configured mode, then the
  running one. Identical repeats keep their value.

## Mode and kernel arguments

`HostSelinuxMode` records `SELINUX=` and `SELINUXTYPE=` (from
`parse_selinux_config`), `selinux=` and `enforcing=` from `/proc/cmdline`
(`crates/core/src/cmdline.rs`, which parses as the kernel does), and the running
mode. `booted()` is the one place that reads them as the next boot does. The
image writes `SELINUX=permissive` with a `sed` on its own `RUN` line ahead of the
policy `RUN`, so deleting that one line, as the comment says, leaves a valid
Containerfile; a base whose own `kargs.d` sets `selinux=` or `enforcing=` can
override it, and the comment says so. The kargs.d file inspectah writes never
carries `selinux=`, `enforcing=` or `autorelabel` (`KARGS_SELINUX_NAMES`).
inspectah never writes `SELINUX=disabled`: bootc would then store the derived
layers unlabeled, and a host could not relabel `/usr`.

Measured on real hosts, 2026-12-06 (RHEL 9.8 and 10.2):

- **auditd keeps AVC records out of the journal.** With auditd running,
  `journalctl -b -g 'avc: +denied'` finds nothing on either base, so the comment
  names `ausearch -m AVC -ts boot` only.
- **Data moved from a `selinux=0` root reads `default_t`, not `unlabeled_t`,**
  until `restorecon -RF` relabels it. `bootc install to-existing-root`
  (1.16.4) labels every file without a label on the old root filesystem
  as its last step, looking each up as `/./<path>`, which the policy maps
  to `default_t`; files on other filesystems or written after the install
  stay unlabeled (measured 2026-12-07).
- **`/.autorelabel` cannot be created on the image:** the root is a read-only
  composefs mount, so the stock autorelabel service's failure is swallowed.
  `restorecon` works on `/etc` and `/var`.

## Booleans

`setsebool -P` and `semanage boolean -m` write `active/booleans.local`:
a libsemanage comment header, then `name=0|1` lines (it also reads
`true`/`false`). That file is the set of booleans set persistently, a
persistent `off` included. The collector reads it (a file read, so the
host needs no `semanage`) and falls back to `chroot <root> semanage
boolean -l -C` only when the store cannot be read; that command prints
`(running, persistent)` and the second column is the one kept. A readable
store with no `booleans.local` means none are set. A line the parser does
not read (no `=`, a name outside the boolean grammar, a value other than
0, 1, true or false) is reported in a scan warning by **line number and
reason only**. Warnings are not redacted, and a line that is not what
libsemanage writes can hold anything; the end-to-end test puts a sentinel
credential in one and checks both exports and refine for it.

Not collected:

- **`semanage boolean -l` without `-C`**: a persistent change rewrites
  the default it prints, so "current differs from default" keeps exactly
  the runtime-only changes and drops the persistent ones. The collector
  did this until 2026-11-21.
- **Runtime-only changes** (`setsebool` without `-P`, or the sysfs files
  under `/sys/fs/selinux/booleans/`, which hold running and pending values
  only): the host loses them at its next boot, so the image matches the
  host as it boots.

The boolean name grammar is `is_boolean_name()` in
`crates/core/src/types/selinux.rs`: libsepol's CIL name rule (a letter,
then letters, digits, `_` and `-`, with `.` for names qualified by a
block). The renderer refuses any other name with a FIXME, which also
keeps shell globs (`*`, `?`, `[...]`) and empty names out of `RUN`.

In a fleet aggregate, `merge_selinux_booleans()` moves a boolean that one
host sets on and another off into `boolean_conflicts`, with the hosts on
each side, and the renderer names it in a FIXME instead of emitting both
commands (host order would pick the value). Agreed booleans stay in
`boolean_overrides`. A host that names one twice holds the last value.

The renderer writes one `setsebool -P <name>=on|off ...` command in the
policy `RUN`; `setsebool -P` succeeds in a `rhel-bootc:10.3` container
(2026-11-21). The bootc base image itself carries `virt_use_nfs=1` and
`virt_sandbox_use_all_caps=1` in its `booleans.local`, so a RHEL 10 host
usually lists those too; the render leaves out a boolean the base already
sets to the same value.

## The store on a bootc host after a deploy

ostree runs `semodule -N --refresh` inside every new deployment, right
after the `/etc` merge, when the deployment has a merge deployment and
`semodule` has `--refresh` (`sysroot_finalize_selinux_policy()` in
`ostree-sysroot-deploy.c`). So after any `bootc switch` or upgrade,
measured on RHEL 9.8 and 10.2 (2026-12-07):

- `active/commit_num` differs from `/usr/etc`: `--refresh` always
  increments it.
- After an image whose policy came from `semodule -i`, `active/policy.kern`
  and `policy/policy.<N>` differ too: same policy content, different bytes.
- `semanage.read.LOCK` and `semanage.trans.LOCK` exist in `/etc` only.

The refresh rebuilds the policy from the merged store, so the host runs
the new image's modules and port labels; these differences need no action.
**A scan must not carry any of it.** A compiled `policy.kern` or a
`commit_num` copied into an image's `/etc` would override the image's own
policy until its next refresh. `selinux::is_policy_store_path` claims
`/etc/selinux/<type>/active/`, `policy/`, `tmp/` and the lock files for
this section, and the config collector's `is_section_file` refuses them on
every branch, the ostree `/usr/etc` diff included
(`selinux_policy_store_is_never_a_config_row`). That ostree branch does not
run in a scan yet (`ConfigInspector::applicable_to` is package-based only),
so there the test is a guard for when it does. `/etc/selinux/config` is
claimed by name; `semanage.conf` stays ordinary configuration.

## Testing

Mock the store at its real path through the collector (see
`crates/cli/tests/selinux_scan_test.rs`, which also mocks a runtime-only
boolean in sysfs to prove it is not carried), and render both exports
from what the collector produced. A hand-built `SelinuxSection` cannot catch a
collector that reads the wrong path.
