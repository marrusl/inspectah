# Real-host validation runs

Running the scan → refine → build loop against a real RHEL host rather
than against fixtures. Everything here was measured on RHEL 9.8 aarch64,
2026-10-31, and each item cost time to discover.

## A clean host is not a test

A fresh RHEL install has almost nothing to detect. Scanning one produces
a near-empty snapshot and exercises refine with no data in it — a test
that cannot fail. Apply synthetic drift first with the companion
fixture tool, then scan. The drift tool's own summary is the oracle: the
gap between what it planted and what the scan found is worth more than
anything the UI shows, because it is measured against known ground truth
rather than against our own fixtures.

Profiles are **cumulative**. A partially-applied larger profile cannot
host a clean run of a smaller one; revert the VM to a clean snapshot
instead of trying to undo.

## Record the times of every run

Every real-host run that scans, aggregates or refines records the
wall-clock time of each of those steps it performed (Mark Russell,
2026-11-29). A run that only scans records only the scan. inspectah has
no benchmark harness, so a slowdown is found only when a person notices
it; this log is how the next person has something to compare against.

Step names, used as written in the log:

- `scan`: one row per host.
- `aggregate`: note the number of hosts.
- `refine startup`: from starting `inspectah refine` to its first
  successful API response.
- `refine operation`: one include or exclude round trip.
- `export download`: the tarball request.
- `base pull`: a cold pull of the base image.
- `podman build`: `podman build` of the export, as root.
- `inspectah build`: `inspectah build` of the export; use `--no-cache`, or
  it reuses `podman build`'s layers and finishes in seconds.
- `to-existing-root`: `bootc install to-existing-root` of the built image.
- `composefs to-disk`: `bootc install to-disk --composefs-backend`.

Take a time with `time` around a command. For a refine request, add
`-w '%{time_total}\n'` to the `curl`; the requests are the ones in
[Driving refine without a browser](#driving-refine-without-a-browser).

Add one row per step to `process-docs/real-host-timings.md`, in the
run's other notes commit or as its own docs-only commit. A row needs
what lets two rows be compared: the date, the inspectah version or
commit, release or debug build, and the host (OS release, architecture,
vCPUs, memory). Note anything that drives cost: the drift profile
applied, the number of sections in the host's repo files, the number of
hosts aggregated. Put no hostnames, addresses or other identifiers of a
machine in the log; the repo is public.

No limit is set. The log is a history. When a time is much larger than
the last row for the same step on a comparable host, say so in the
run's report.

Record the wall-clock time of the whole command, not the scan's own
`Inspected in` line: that counts the inspectors only. On 2026-11-29 a
scan printed `Inspected in 13s` and took 57 s, most of the rest pulling
the baseline image on a freshly reverted guest. Say in the row whether
the image was already in root's podman storage, because that is the
largest cost on a clean guest. `start=$(date +%s)` before and
`$(( $(date +%s) - start ))` after, in the same remote shell, is enough
for a scan (see [Cross-compiling and shipping](#cross-compiling-and-shipping)
for why not `/usr/bin/time`).

The scan rows of the first run that followed this method (2026-11-29)
worked as written. The aggregate and refine steps have not been
followed yet.

## Two steps every release check adds to the loop

A release check runs scan, refine and build on a RHEL 9 and a RHEL 10
guest. It also runs the two steps below on both majors (Mark Russell,
2026-12-17): the users-in-image image is built from a scan that kept
account data, and the nine ignored tests that need real input are run.

### The users-in-image image comes from a scan that keeps hashes and keys

Users in the image are of little use without their passwords and keys,
so a scan that redacted them cannot test the feature end to end. Keep
the main scan redacted: that is the default most operators run, and the
rest of the check is about it. Before the second scan, generate a key
pair on the Mac for the run and add its public key to `appuser`'s
`authorized_keys` beside driftify's planted line. Add a second generated
public key with the option `command="echo a\nb"` (a literal backslash
and `n`) and a `%` in its comment. Then scan the same guest a second
time with the two users items preserved:

```
sudo ./inspectah scan -y --progress flat \
  --preserve password-hashes,ssh-keys --ack-sensitive -o ~/scan-preserved.tar.gz
```

These two items are exactly what the users export reads. `--no-redaction`
does not stand in for them: the users collector stores a hash or a key
line only when `--preserve` names it, and `--no-redaction` alone unmasks
every other secret while keeping neither. `--preserve all` also keeps the
subscription certificates, which changes how the export builds and has
nothing to do with users.

Refine that tarball, switch delivery to `Image` (the `SetLocalUserDelivery`
op in the beta.3 notes below), export and build as usual. On a
driftify `standard` guest the guest's own login account has a password;
driftify's `appuser` and `dbuser` have none, and `appuser` has one
planted `authorized_keys` line. Check:

- **Hashes go into the image.** The Containerfile's users block has a
  `RUN printf '%s\n' '<user>:<hash>' ... | chpasswd -e` line under the
  `# WARNING: Embedding password hashes` comment, with one record per
  user that had a password. In the built image,
  `sudo podman run --rm <image> getent shadow <user>` shows the same
  second field as `sudo getent shadow <user>` on the guest. The audit
  report carries the warning that begins "Local user delivery is set to
  Image, so each password hash kept with Preserve is written into an
  image layer".
- **Keys go into the image.** The users block has the `COPY` of
  `config/usr/lib/tmpfiles.d/inspectah-users.conf` and no "not in this
  image" comment for `appuser`. The staged file has a `d` line for
  `/var/home/appuser/.ssh` and an `f` line for `authorized_keys` carrying
  both keys. `inspectah-users.ks` and `inspectah-users.toml` have the
  comment that `appuser`'s SSH keys are in the image and no `sshkey` or
  `key =` line for it.

Install by two routes, each booted:

- `bootc install to-existing-root`, the route this skill already boots.
  Before the reboot, check that `/var/home/appuser` (at least its
  `.ssh/authorized_keys`) does not exist in the new deployment, so the
  keys on first boot can only come from the image. Do not assume `/var`
  is empty: on 2026-12-18 it held `cache lib log roothome spool tmp www`
  and no `home`.
- A bootc-image-builder disk built with `inspectah-users.toml`, attached
  to the guest as a second disk or made into a new VM, and booted. With no
  `key =` line for `appuser`, tmpfiles writes both keys, as on the first
  route. That attachment is the one VM configuration change this check
  makes beyond start, stop and revert (Mark Russell, 2026-12-18). After
  the first-boot checks, detach the disk or delete the VM made for it,
  and confirm it: the guest's configuration lists only the disks it had
  before the run, and the hypervisor lists no VM made for this check.
  Then revert the guest's snapshot. The run record states both.

On first boot of each route, on RHEL 9 and RHEL 10:

1. Log in with the generated key and nothing else, so a fallback cannot
   hide a failure:
   `ssh -o IdentitiesOnly=yes -o IdentityAgent=none -o PreferredAuthentications=publickey -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no -i <generated key> appuser@<vm>`.
   `appuser` has no password. On failure, read `sshd -T` (`usepam`,
   `authorizedkeysfile`) and `chage -l appuser` before changing anything.
2. `systemctl show -p After sshd.service` and the boot journal show sshd
   starting after `systemd-tmpfiles-setup.service` finished.
3. `stat -c '%a %U %G'` on `/var/home/appuser`, `.ssh` and
   `authorized_keys` gives `700`, `700`, `600`, owner `appuser` and group
   `id -gn appuser`; `cmp` of `authorized_keys` with the expected bytes
   passes: both keys as kept, each followed by one newline.
4. Before any relabel, `matchpathcon /home/appuser/.ssh /var/home/appuser/.ssh`
   and `ls -Zd /var/home/appuser/.ssh /var/home/appuser/.ssh/authorized_keys`
   show `ssh_home_t`.

Put no key material or hash in the run's notes.

The preserved tarball, its export and the image hold the guest
account's real password hash. Keep them on the guest and the Mac, and
put no hash in the run's notes or report.

### The nine ignored tests that need real input

Run on the Mac, from a checkout at the commit under test. Filter by test
name: a plain `cargo test --workspace -- --ignored` also runs three child
halves that only their parent tests can drive, and two of them fail on
their own. That is expected, not a regression.

**The corpus tests.** They read every `*.tar.gz` below
`INSPECTAH_REAL_TARBALLS`, recursively, and fail when there is none.
The run's own output is the input: copy each guest's scan tarballs (the
main and the preserved one) and its refine exports, plus any fleet
aggregate, into one directory on the Mac, one subdirectory per guest.

```
INSPECTAH_REAL_TARBALLS=<dir> \
  cargo test -p inspectah-pipeline --test integration real_scan_tarballs -- --ignored --nocapture
INSPECTAH_REAL_TARBALLS=<dir> \
  cargo test -p inspectah-cli --test integration real_scan_tarballs -- --ignored --nocapture
```

Each runs one test, `real_scan_tarballs_pass_the_reader` and
`real_scan_tarballs_build_extract`. A pass is `1 passed` from each: every
tarball passes the archive reader, and `inspectah build`'s extraction
finds a Containerfile and both unmanaged-links files whenever that
Containerfile adds them. The cost is the compile, about a minute; the
tests take seconds.

**The users build tests.** The four `b1_*` cases, the two `keys_*` cases and
`custom_profile_finds_the_base_accounts` in
`crates/pipeline/tests/users_build_test.rs` render a users block and
build it `FROM` a real `rhel-bootc` base with podman, then check the
users, groups and homes in the image. The last one builds the authselect
section instead. At `38d5f6329` it passed on RHEL 9 and failed on RHEL 10,
in a case that needed `user-nsswitch.conf`, which RHEL 10 does not read.
That case is gone. At `8d9446c8e` all three cases pass on 9.9 and 10.3
(2027-01-01), so authselect 1.2.6 on RHEL 9 reads `{if not "..."}` too. They
need podman, a `registry.redhat.io` login, and for the two `httpd` cases,
`b1_missing_name_occupied_gid` and `b1_same_name_different_gid`, a base
whose builds can install `httpd`.

CI runs all seven: `.github/workflows/users-build.yml` builds them on the
newest RHEL 9 and RHEL 10 `rhel-bootc` bases, on x86_64, every week and on
a push to `main` that changes the users renderer or these tests. The two
`httpd` cases run there on a copy of the base with Red Hat's public UBI
BaseOS and AppStream repos added, which need no subscription. The
workflow names every ignored case in the file and fails when a name is
missing or extra, so add a new case to `on_base`, or to
`on_base_with_ubi` if it installs packages.

CI does not prove an install from the entitled RHEL repos. So before a
release the two `httpd` cases still run on both bases against those
repos, as part of the real-host run. Real-host runs use a real
subscription; GitHub never gets one (Mark Russell, 2026-12-28).

The Mac's podman
machine has no entitlement of its own: on 2026-12-18 `dnf` inside it got 403
from the RHEL CDN, and on 2026-12-19 a newly created machine was not
registered, so `dnf` found no enabled repositories. It can borrow one.
Register a throwaway RHEL container with `subscription-manager`, keep copies
of its `/etc/pki/entitlement` and `/etc/rhsm` folders on the Mac, and put a
`podman` wrapper first on `PATH` that adds them to every `podman run` and
`podman build` as read-only volumes at `/run/secrets/etc-pki-entitlement` and
`/run/secrets/rhsm` (the tests call podman with fixed arguments, so a wrapper
is the way to add mounts). With that, all six cases passed on 9.9 and 10.3 on
2026-12-19. Alternatively, the `rhel9` and `rhel10` test guests give rootless
builds entitled repo access, and the cases ran there from a cross-built test
binary, as in
[§ Measured, 2026-12-19](#measured-2026-12-19-the-httpd-users-build-cases-on-the-rhel-guests).
Run them once per base, using the bases the run's scans targeted:

```
INSPECTAH_BUILD_TEST_BASE=registry.redhat.io/rhel10/rhel-bootc:10.2 \
  cargo test -p inspectah-pipeline --test integration users_build_test -- --ignored --test-threads=1
INSPECTAH_BUILD_TEST_BASE=registry.redhat.io/rhel9/rhel-bootc:9.8 \
  cargo test -p inspectah-pipeline --test integration users_build_test -- --ignored --test-threads=1
```

A pass is `7 passed` for each base. With five cases (2026-11-22) they
took 212 s on 10.2 and 313 s on 9.8. With six cases and the wrapper
(2026-12-19) they took 365 s on 10.3 and 418 s on 9.9, so allow about
fifteen minutes for both. These tests build from synthetic snapshots
made by the collector over a mock host, not from a scan tarball. None
of their users has a password hash, and only the two `keys_*` cases
give a user kept keys: `alice` gets two made-up ones. The `chpasswd`
line and a real key login are proved only by the preserved scan above.

## A unit file directly in `/etc/systemd/system` never reaches `config.files`

The single most valuable finding of the first real-host run, and the
mechanism is not where you would look for it.

**Fixed 2026-11-01.** The account below is the behaviour through
`4af6582f` and is kept because the sequence that hid it is the lesson.
What the predicate does now, and what the fix did and did not move, is
in [§ Measured, 2026-11-01: the walk fix](#measured-2026-11-01-the-walk-fix-and-what-it-did-not-move).

`is_systemd_unit_alias` (`crates/collect/src/inspectors/config/walk.rs`)
runs **after** the three documented exclusion lists, so reading
`UNOWNED_EXCLUDE_EXACT`, `_GLOBS` and `_PREFIX` does not explain the
behaviour. It is:

```rust
const PREFIX: &str = "/etc/systemd/system/";
if let Some(rest) = path.strip_prefix(PREFIX) {
    !rest.is_empty() && !rest.contains('/')
} else { false }
```

**Named for alias symlinks, implemented as a nesting-depth test.** It
never checks whether the path is a symlink. An admin-written full unit
shadow — a regular file, owned by no package, exactly the thing a
migration must carry — is discarded for having no `/` left after the
prefix. Measured: `/etc/systemd/system/sshd.service` (regular file,
unowned) absent from `config.files`; `httpd.service.d/*.conf` present.

Three review rounds argued over a rule that read `config.files` for such
units without anyone noticing, because the fixtures put unit files in
`config.files` where the real collector routes them to
`services.drop_ins` as `shadow_type: full_shadow`.

**Correction, 2026-11-01.** An earlier revision of this file said one
route survives and called the rule "near-dead rather than dead", citing
a pipeline test (since removed with the `/var` walk) as the one that
encodes it. **That citation was wrong and the status is `unproven`, not
`near-dead`.** The test's `config_file()` helper hardcodes
`kind: ConfigFileKind::Unowned`, so the entry feeding `config_units` is
unowned — exactly the class the real walk filters. Listing the path in
`rpm.file_ownership` makes the case "packaged" in name only. The test
exercises the classifier's path and include bits; it is not an
RPM-modified collector snapshot.

What still holds: `is_excluded_unowned` is consulted only for *unowned*
files (`config/mod.rs:198`), so an RPM-**owned** unit at
`/etc/systemd/system/<name>` that `rpm -Va` reports modified short-circuits before the alias check and
would reach `config.files`. That
control flow was re-read and is sound. What does **not** hold is any
evidence that it happens: no test and no measurement shows a real
collector producing such an entry. The route may exist. Nothing we have
demonstrates it does.

**The transferable lesson is the sequence, not the finding.** This is
the same error three layers deep. A fixture encoded a layout the
collector cannot produce. A review believed the fixture. A correction to
that review cited a second fixture carrying the same defect. Each layer
reasoned correctly from a premise nobody measured. A hand-built snapshot
is not evidence about collector behaviour at any depth, including inside
a correction that is otherwise right.

**Before trusting a test that feeds `config.files` a unit path, check
whether a real scan would ever put one there — and check the helper that
builds the entry, not just the path string.**

## Two things that hide a defect from a real-host refine run

Both cost time on 2026-11-01. Each one makes the host answer look right.

**Excluding a full shadow in refine also excludes the owning package.**
Unchecking `/etc/systemd/system/crond.service` left `cronie` excluded in
the exported snapshot. A case that tests what happens while the vendor
package is carried then tests nothing: with the package gone, a wrong
rule and the right rule agree. Re-include the package in the same
session (`SetInclude` on `ItemId::Package`) before downloading the
export.

**`inspectah refine --fresh` prompts.** With saved operations on disk it
asks `Discard 1 saved operations? [y/N]` and quits on EOF, so a script
that backgrounds it with no stdin dies with curl exit 7 and an empty
log. Pipe `y` into it.

### Measured, 2026-11-01: the walk fix, and what it did not move

The predicate now tests the file type instead of the path depth. Same
host, same driftified state, privileged scan, control snapshot from the
merged `main` at `4af6582f`:

| path | before | after |
|---|---|---|
| `/etc/systemd/system/sshd.service` (regular file) | absent | **present** |
| `/etc/systemd/system/bluetooth.service` (link to `/dev/null`) | absent | absent |
| `/etc/systemd/system/kdump.service` (link to `/dev/null`) | absent | absent |
| `/etc/systemd/system/httpd.service.d/limits.conf` | present | present |

`config.files` went from 57 to 62 entries. The five arrivals are the
full shadow plus four admin-written units driftify plants
(`driftify-backup.service`/`.timer`, `myapp-report.service`/`.timer`).
Nothing was removed and nothing outside `/etc/systemd/system` moved.

**One thing the before-picture would have led you to expect, that did
not happen.** It was measured rather than reasoned, and it matters more
than the row that flipped.

- **The export tree did not change at all.** Byte-identical file sets
  between the two binaries; the only Containerfile difference is the
  captured-file count. `configtree::service_owned_paths` subtracts every
  `services.drop_ins` path from the generic config tree, so a full
  shadow is still written from `drop-ins/` alone and is not duplicated.

**Note the mask links.** `bluetooth.service` and `kdump.service` are
symlinks to `/dev/null`, which is masking, not aliasing. A predicate
written to the strict definition — a symlink whose target is another
unit file — would have pulled both into `config.files`. They are
excluded because the test is "is it a symlink", and the services
inspector records masked units separately. Worth knowing before anyone
tightens the rule: the services inspector labels both of them
`shadow_type: full_shadow`, which is wrong for a mask link, and that
mislabel predates the walk fix.

### Measured, 2026-11-01: one file, two dispositions, written nowhere

Found while checking what the walk fix widened. **It is not caused by
the walk fix, and it is reachable on `main` today.**

A `*.service.d/*.conf` drop-in appears in **both** `config.files` and
`services.drop_ins`, so refine offers two independent include switches
for one file. `configtree::service_owned_paths` subtracts the path from
the generic config tree with **no disposition check**, while the
drop-ins writer skips excluded entries. Set the config side included and
the services side excluded and the file is written to neither tree.

Measured end to end through the refine API with the `main` binary at
`4af6582f`: exclude the drop-in `/etc/systemd/system/httpd.service.d/limits.conf`,
leave its `config.files` twin included, download the tarball, and the
file is in neither `config/` nor `drop-ins/`. `x-export-warnings` is
`[]`. The reverse polarity carries the file from `drop-ins/`, so the
config-side switch is inert for these paths in both directions.

The walk fix extends the affected set from drop-in `.conf` files to bare
unit files: the same probe with the fixed binary and
`/etc/systemd/system/sshd.service` loses the file the same way.

### Measured, 2026-11-01: a drop-in over a preset-state unit builds correctly

The question behind the drop-in include guard: what does the export do
with a drop-in whose parent unit carries no `systemctl enable` line?
Answer: the right thing, and it is the ordinary case rather than a
corner.

Planted `/etc/systemd/system/chronyd.service.d/inspectah-probe.conf` on
`rhel9`. `chronyd.service` is `enabled` against an `enabled` preset, so
the services inspector put it in `preset_matched_units` and wrote no
`state_changes` row; the scan tarball from `f8839078` staged the file
under `drop-ins/` and emitted `COPY drop-ins/etc/systemd/system/
/etc/systemd/system/` with nothing naming `chronyd.service` in the
Service Enablement block.

`podman build` of that Containerfile, unmodified, against
`registry.redhat.io/rhel9/rhel-bootc:9.8`, inspected in the layer after
`COPY config/etc/ /etc/`:

```
/etc/systemd/system/chronyd.service.d/inspectah-probe.conf   present
/etc/systemd/system/multi-user.target.wants/chronyd.service  Jan  1 1970 -> /usr/lib/...
systemctl is-enabled chronyd.service                         enabled
```

The `Jan 1 1970` timestamp is the tell: that wants-link came from the
base image's own preset, not from anything inspectah wrote. The host was
enabled, the image is enabled, and the drop-in is in place. Emitting no
enable line is the correct output for a unit at its preset, not an
omission.

Two notes for whoever runs this next.

- **The build needs two workarounds, neither of them a bug in the
  export.** The driftify standard profile sets `HTTPS_PROXY` to an
  unresolvable `proxy.internal` and leaves `access.redhat.com` out of
  `NO_PROXY`, so the signature fetch fails; run podman under
  `env -u HTTP_PROXY -u HTTPS_PROXY -u NO_PROXY`. And the CLI scan
  tarball emits `COPY language-packages/...` lines for a directory only
  the web export writes, so the build dies there. Build with
  `--layers=true` and inspect the last good layer; everything the
  services sections do is finished by then.
- **A full shadow's wants-link still points at the vendor path.**
  `/etc/systemd/system/multi-user.target.wants/sshd.service ->
  /usr/lib/systemd/system/sshd.service` while the shadow sits at
  `/etc/systemd/system/sshd.service`. Measured on 2026-11-13: systemd
  loads the `/etc` file and the link target does not matter. See
  [§ Measured, 2026-11-13](#measured-2026-11-13-systemd-unit-state-links-masks-and-build-time-systemctl).

## Stock files reach findings, and fixtures never contain them

Curated fixtures hold only interesting files. Real hosts hold the
distro's furniture, and several inspectors pick it up:

- `/etc/iproute2/README` is the only file in that directory on stock
  RHEL 9.8 and 10.2 (iproute2 moved to stateless config). It was
  reported as a static route on every stock scan until the collector
  kept only `rt_*` files there.
- `/var/spool/at/spool` is a stock *directory* of the `at` package. It
  was collected as an at job with every field empty until the collector
  kept only regular files in the spool. The same run showed every job
  wrapped in `at`'s `${SHELL:-/bin/sh} << 'marcinDELIMITER...'`
  here-document, which a hand-written fixture job never has.
- The `/var` walk returns ~65 directories on a lightly-used host, of
  which the great majority are `man` locale caches and dnf cache
  directories.

When adding an inspector, test it against a stock host before a drifted
one. The stock run is where false positives live.

## A zero-length unit file is masked

Worth knowing before filing it as a bug. A unit masked on the host is a
symlink to `/dev/null`; the export writes it as a **0-byte regular
file**, and the Containerfile's `COPY` lands *after* its `systemctl
mask`, overwriting the symlink. This looks like it silently unmasks the
unit. It does not — systemd treats a zero-length unit file as masked, and
`systemctl is-enabled` inside the built image confirms `masked`.

## `/etc/hostname` is often empty

A DHCP-named host has an empty `/etc/hostname` and only a transient
hostname; `hostnamectl --static` is empty too. `collect.rs` reads
`/etc/hostname` first and, when it is empty or whitespace, the kernel's
transient name from `/proc/sys/kernel/hostname`. It records which file
supplied the name in `meta["hostname_source"]`, or `none` when nothing
named the host, on every scan; a snapshot with no `hostname_source`
predates the rule.

A kernel name counts as no name only when it is the kernel's unset
`(none)`, or when `hostnamectl --json=short` reports `HostnameSource`
`default` for it: hostnamed's verdict that the name is systemd's
fallback, not one anything set. Spelling decides nothing, so a
`localhost` someone set stays the host's name. If `hostnamectl` is
missing or fails, the kernel name is kept, and two such `localhost` hosts
are refused as a duplicate hostname.

`aggregate` identifies a snapshot with no hostname by a SHA-256 digest of
its content (`HostIdentity::Unnamed` in `aggregate/validate.rs`), never
by its timestamp, which independent hosts can share. It lists unnamed
hosts after the named ones, ordered by scan time and then digest,
numbered as `<unnamed N, scanned <time>>`, and refuses two only when
their content is identical.

Fixtures all set a static hostname, so the fallback only appears on real
hardware. On a real-host run, check `hostname_source` in the snapshot
against `hostnamectl` on the host.

## Persistent SELinux booleans read as non-customised

`semanage boolean -l` prints *state* and *default*. A persistent change
(`setsebool -P`) updates the stored default, so both columns read the
same. Only a runtime-only change leaves them different. Any filter of the
form `current != default` therefore keeps transient state and discards
durable admin customisation, the exact inverse of what a migration
wants. The collector reads the policy store's `booleans.local` instead,
with `semanage boolean -l -C` as the fallback; see `selinux-policy-store`.
On a real host, check the snapshot against `semanage boolean -l -C`.

## sysctl values are not string-comparable

The kernel returns multi-value sysctls **tab**-separated; config files
write them **space**-separated. Comparing raw strings reports
`net.ipv4.ip_local_port_range` as drift on any host that sets it to its
own configured value. Compare through `sysctl_values_equal` in
`crates/core/src/types/sysctl/parse.rs`, which compares
whitespace-split token sequences; keep the stored runtime values and the
file content raw, since they are the snapshot contract.

## Driving refine without a browser

The server allows requests with **no `Origin` header** (`origin_guard`
treats absent-Origin as a non-browser client), so `curl` drives the full
API directly:

```
inspectah refine <tarball> --port 8642 --open false --fresh
curl -s localhost:8642/api/snapshot/sections
curl -s -X POST localhost:8642/api/op -H 'content-type: application/json' \
  -d '{"kind":"Op","op":"SetInclude","target":{"item_id":{"kind":"Package","key":{"name":"nginx","arch":"aarch64"}},"include":false}}'
curl -f -X POST localhost:8642/api/tarball -H 'content-type: application/json' -H 'x-ack-sensitive: true' -d '{"generation":N}' -o export.tar.gz
```

Always send `x-ack-sensitive: true` on an export in this procedure. The
server asks for it whenever the session holds anything sensitive: a
snapshot marked sensitive (kept password hashes or SSH keys), an included
unmanaged file whose payload is sensitive, or a password set in refine.
Without the header the export answers `428` with a JSON error, and
`curl -s ... -o` would save that error as the tarball. `-f` makes curl fail
on the HTTP error instead.

`TimelineEntry` is internally tagged on `kind`; `RefinementOp` uses
`tag = "op", content = "target"`; `ItemId` uses `tag = "kind", content = "key"`.
`/api/tarball` requires the current `generation` from `/api/view` and
returns `409` on a stale one. Export warnings ride in the
`x-export-warnings` response header.

### Backgrounding the server over ssh leaks the session

This one is silent and costs nothing until you notice it eight hours
later. Measured 2026-11-01.

```
ssh host 'nohup inspectah refine … --port 8755 & sleep 5; curl …'
```

**does not return.** Redirecting the server's stdout and stderr is not
enough: the backgrounded process still inherits the ssh session's
descriptors, so sshd holds the connection open waiting for them to
close. The local `ssh` sits there indefinitely and the refine server
stays up on the guest holding its port.

What it looks like from outside: an agent that reported success hours
ago but whose harness entry never goes idle, because it still has a
live child. The run itself was fine — only the teardown leaked.

Use `ssh -n`, or `setsid`, or close the descriptors explicitly:

```
ssh -n host 'setsid nohup inspectah refine … > /tmp/refine.log 2>&1 < /dev/null & disown; sleep 5; curl …'
```

And check before you finish: `pgrep -af "inspectah.*refine"` on the
guest, `ps -eo pid,etime,command | grep "[s]sh <host>"` on the Mac.
A refine server run on the Mac cannot be checked with `pgrep -af`: on
macOS, `pgrep -a` means "include ancestors", and it matched an unrelated
process. Use `lsof -iTCP:<port> -sTCP:LISTEN` there.
`--fresh` is a second reason to look — it prompts
`Discard N saved operations? [y/N]` and quits on EOF, so a scripted run
can die with `curl` exit 7 and an empty log.

## Verify every COPY source before blaming the build

Two export-contract defects were found this way, and the second was
invisible in the build log because an earlier step failed first:

```
grep '^COPY ' Containerfile | sed "s/^COPY //" | while read -r line; do
  src=$(printf '%s' "$line" | awk '{print $1}' | sed "s/^'//; s/'$//")
  [ -e "$src" ] || echo "MISSING $src"
done
```

Run this against an extracted export before `podman build`. It names
every missing source at once, where the build names only the first.

The quoting matters: an earlier revision of this file used
`tr -d "'"`, which under a layer of shell quoting deletes literal
characters out of the hashes in `language-packages/<eco>/<hash>/` and
reports four missing files that are all present. Check a "MISSING" path
against `ls` before believing it.

**Both defects are fixed** — `quadlet/` is in the refine export and the
language-package manifests are written by both paths — and
`crates/cli/tests/copy_source_exists_test.rs` now holds the invariant.
Why the two paths could disagree at all, and what the guard does not
cover, is in
[export-paths-stage-different-trees](export-paths-stage-different-trees.md).

### Measured, 2026-11-08: disabled-repo and repo-less exports build

This is the first `podman build` of the disabled-repo and repo-less
render paths, at `f85f4297`, on RHEL 9.8 aarch64 against
`rhel-bootc:9.8`, after a standard drift run. Five contexts were built:
the scan tarball, an untouched refine export, one with `nginx` excluded,
one with an uploaded RPM, and a scan with a cached repo-less RPM. All
five passed with no `COPY` source missing. Each ended in
`bootc container lint` with the two known warnings. `--layers=true` was
not needed this time, but the proxy workaround still was.

**Planting a disabled-repo package.** On EL9, `epel-release` ships
`epel-cisco-openh264.repo` with its main section enabled, so a standard
drift run leaves the repo already enabled:

```
sudo dnf install -y openh264
sudo sed -i '0,/^enabled=1/s//enabled=0/' /etc/yum.repos.d/epel-cisco-openh264.repo
```

The scan then renders `openh264` in its own block, with
`--enablerepo=epel-cisco-openh264`, and the build log shows it resolved
from that repo. The edit makes the `.repo` file an RPM-modified config,
and the image keeps it disabled. Installing `epel-release` after the
repo `COPY` leaves the `.rpmnew` that the Containerfile comment
predicts.

**Planting a cached repo-less RPM.** The collector looks for cached RPMs
with `find /var/cache/dnf -name '*.rpm'`, so a planted copy anywhere
under that tree counts:

```
dnf download dos2unix
sudo dnf install -y ./dos2unix-*.rpm            # from_repo @commandline
sudo mkdir -p /var/cache/dnf/local/packages && sudo cp dos2unix-*.rpm /var/cache/dnf/local/packages/
```

With both plants in place, the scan tarball's single combined step is
`dnf install -y --enablerepo=epel-cisco-openh264 openh264 /tmp/dos2unix-*.rpm`.
The build resolved both packages in one transaction (`Install 2
Packages`, one from `@commandline` and one from the disabled repo).

**Uploading over the API.** The multipart field must be named `file`.
The response says whether the RPM matched a package:

```
curl -X POST localhost:8642/api/upload-rpm -F "file=@openh264-2.3.1-1.el9.aarch64.rpm"
# {"match_kind":"exact","matched":"openh264.aarch64","status":"matched",...}
```

A matched upload bumps the generation. Read it again from `/api/view`
before calling `/api/tarball`. An RPM for a package with no repo-less
annotation comes back `"status":"unmatched"` and changes nothing.
`epel-release` installed from a URL is such a package, although it is
`@commandline`. A matched upload of a disabled-repo package replaces its
`--enablerepo` install with a `COPY` and a `/tmp` path.

**The drift proxy reaches plain ssh commands too.**
`/etc/profile.d/proxy.sh` is sourced for non-interactive ssh shells, so
`dnf download` as the login user fails with
`Could not resolve proxy: proxy.internal`. Run it under the same
`env -u HTTP_PROXY -u HTTPS_PROXY -u NO_PROXY` as the build.

**A remote `pkill -f` matches its own shell.** `pkill -f "inspectah refine"`
inside `ssh host '...'` also kills the `bash -c` that carries the
pattern, so nothing after it runs. Use `pgrep -a inspectah`, which
matches the process name, to check, and run the kill on its own.

Timings for a full build of the drifted export, measured on the guest
with `date +%s`: 337 s to 476 s per context, run one at a time.

### Measured, 2026-11-08: the dependency tree after the provides-index fix

Rescanned at `c397f274` on RHEL 9.8 aarch64 (rpm 4.16.1.3) after a
standard drift run.

**The provides-index query works on EL9.** On a clean guest,
`rpm -qa --queryformat '[%{=NAME}.%{=ARCH}\t%{PROVIDENAME}\n]'` exits 0
and prints 35,877 lines, two tab-separated fields each, in 69 ms. Every
installed package appears in it. Piped into `head`, rpm reports 141
(SIGPIPE), which is not a failure.

**The dnf fallback is silent, so check it with exec auditing.**
`classify_leaf_auto` falls back from rpm to dnf without a log line, and
the scan log looks the same either way. Wrap the scan in an audit rule
and read the execs afterwards:

```
sudo auditctl -a always,exit -F arch=b64 -S execve -F auid=1000 -k inspscan
sudo ./inspectah scan -y --progress flat -o ~/scan.tar.gz
sudo auditctl -D
sudo sh -c 'cat /var/log/audit/audit.log.* /var/log/audit/audit.log'
```

The rpm path shows one `rpm -q --queryformat @@%{NAME}...` call with
every added package as arguments, then one `rpm -qa` provides index. The
fallback shows one `dnf repoquery --requires --resolve --recursive
--installed` per added package. Three traps:

- auditd hex-encodes any argument that contains a tab, a newline or a
  brace, so `grep PROVIDENAME` finds nothing. Decode the `aN=` fields
  before you search them.
- A scan can start enough processes to rotate an 8 MB `audit.log` while
  it runs. Read the rotated files too.
- `ausearch -k <key>` returned `<no matches>` here while the raw log
  held the records. Read the raw log.

**Planting a non-leaf package that owns an enabled unit:**
`sudo dnf install -y pcp-zeroconf`. Its `%post` enables `pmcd`, `pmie`
and `pmlogger`, which are owned by `pcp`, a hard requirement of the
leaf. A refine export with `pcp-zeroconf` included keeps all three
units. Excluding it as well omits them. Both exports build. `cockpit`
does not work for this: its enable-able unit is `cockpit.socket`, and
the services inspector collects only `--type=service`, so a socket
never reaches the snapshot.

**What the tree still leaves out.** It records hard requirements only.
File requirements (`/usr/bin/perl`) and rich dependencies
(`(cockpit-ws-selinux = ... if selinux-policy-base)`) are dropped when
the requires are parsed, and weak dependencies were never in it. dnf
installs all of these in the image anyway. On a cockpit host, the
export printed `# Omitted: iscsi-starter.service` while the image held
`iscsi-initiator-utils` through `cockpit-storaged`'s Recommends. Check
the built image before reading an `# Omitted:` comment as proof that a
package is absent.

### Measured, 2026-11-09: weak, file and rich edges, on EL9 and EL10

Rescanned at `1be5bd44` on RHEL 9.8 (rpm 4.16.1.3) and RHEL 10.2
(rpm 4.19.1.1), both aarch64, after a standard drift run plus `cockpit`
and `pcp-zeroconf`. Both rpm versions accept the tagged
`[R\t…][W\t…][S\t…]` requires query. The exec audit shows it once, then
the provides index once, with no `dnf repoquery --requires` after it.
On each host, all 28 leaf closures matched the libsolv check below.

**Planting on EL10.** The driftify standard profile runs on RHEL 10.
The `openh264` disabled-repo plant does not: EPEL 10 has no
`epel-cisco-openh264.repo`, and dnf finds no `openh264`. `pcp-zeroconf`
behaves differently on EL10. It hard-requires `pcp-pmda-bpftrace`, and
`bcc` Recommends `kernel-devel`, so the install pulls 94 packages,
including `gcc`, `gcc-toolset-15-*`, `clang-libs` and Perl. Its leaf
closure is 110 packages, against 10 on EL9. That is correct, not a
collapsed tree. Expect it before reading a large closure as a defect.

**Weak dependencies reach the image.** `rhel-bootc:9.8` and `:10.2`
both report `install_weak_deps` as `True`
(`podman run <image> python3 -c 'import dnf; print(dnf.Base().conf.install_weak_deps)'`).
So a Recommends edge in the tree is a package the build installs.

**An independent closure check, with no rpm parsing of our own.** Run
it on the guest under `sudo python3 -I`. The dnf API resolves
capabilities and file paths through libsolv:

```python
import dnf
b = dnf.Base(); b.fill_sack(load_system_repo=True, load_available_repos=False)
inst = b.sack.query().installed()
providers = {f"{p.name}.{p.arch}" for p in inst.filter(provides=cap)}
# per package: p.requires, p.recommends, p.supplements are reldep lists
```

Build edges from those lists with the inspector's rule, walk from each
leaf, and filter the result to the auto set. Rich expressions come back
as strings starting with `(`, and you evaluate them yourself. That part
of the check is therefore not independent. `p.reason` (`group`,
`dependency`, `weak-dependency`, `user`) tells you which of the
"needed by no leaf" packages are installer comps installs, and which
are their dependencies.

**A self-conditional rich dependency is a version floor, not an edge.**
`(foo >= 1.2 if foo)` never makes dnf install `foo`. At `1be5bd44` the
tree evaluated the condition, found `foo` installed and credited it. The
tree now holds back a provider only when the condition holds through it
alone (see [rpm-output-field-parsing](rpm-output-field-parsing.md)).
Neither host hit the old behaviour: every such dependency on an added
package targeted a baseline or uninstalled package (`selinux-policy`,
`fedora-release-common`). A rescan that wants to exercise it needs an
added package whose condition names another added package. The next
subsection confirms the reworked four-field provides index on rpm 4.16
and 4.19.

### Measured, 2026-11-09: the reworked tree, and the versioned provides index

Rescanned at `e55a45f7` on the same two hosts, with the same drift and
plants. **The four-field provides index works on rpm 4.16.1.3 and
4.19.1.1.** On a clean guest it exits 0 and prints exactly as many
lines as the old two-field query (35,877 on EL9, 38,080 on EL10), each
with four fields, in 77 ms and 146 ms. Under `head` it reports 141. The
flags print as decimal integers, and an unversioned provide prints an
empty version. Expect bits other than the comparison ones:

| flags | meaning | version |
|---|---|---|
| `8` | `EQUAL`, the package's own `name = evr` | set |
| `32768` | `FIND_PROVIDES`, an auto-generated soname such as `libc.so.6()(64bit)` | empty |
| `32776` | `FIND_PROVIDES` and `EQUAL`, a generated provide with a version | set |
| `268435464` | `CONFIG` and `EQUAL`, the `config(<pkg>)` provides | set |
| `0` | explicit unversioned provide, such as bash's `/bin/sh` | empty |

No line on either host had a version without a comparison bit. The exec
audit showed the index once per scan, with no `dnf repoquery --requires`
after it.

Both leaf trees came out identical to the `1be5bd44` run, closure for
closure, and still matched the libsolv check on 28 of 28 leaves. The
check now mirrors the rework: libsolv resolves each versioned atom, and
the script subtracts an `if` condition's witnesses and builds
Supplements trigger clauses as `DepExpr` did at that commit. The tree
has since stopped subtracting every witness (it holds back a provider
only when the condition fails without it), so a later run's script has
to re-evaluate the condition without each provider instead. On these hosts none of
the new rules changed an edge. No Supplements became a joint rule,
because `glibc` is in the base image and drops out of the langpack's
`and`. No self-conditional dependency targeted an added package. Every
versioned rich dependency picked the same added packages with and
without its version. To exercise those rules, a host needs an added
package in each role.

### Measured, 2026-11-09: the not-carried class, scan to build

Run at `af96710c` on the same two hosts. Each was reverted to its clean
snapshot, given the drift and plants of the rescan above, and scanned as
root. Package counts reproduce that rescan:

- RHEL 9: 235 added, 28 leaf, 207 auto;
- RHEL 10: 262 added, 28 leaf, 234 auto.

The expected set is the rescan's list of auto packages that no leaf
needs.

**The scan's not-carried list equals the expected set**, by `name.arch`:
38 packages on RHEL 9 and 24 on RHEL 10. The Containerfile block and the
audit table carry the same count. Against the `e55a45f7` scan, every
disposition is the same except those packages, which are now excluded.
Owners of an enabled unit lead the list, then the rest, each part by
name: `cronie`, `firewalld`, `insights-client` (RHEL 9 only) and
`rsyslog`.

**`audit` is not in the class here.** The planted `cockpit` pulls it in,
through `setroubleshoot-server` in the built image, so it stays included
and every image has it. To see `audit` in the list you need a host
without `cockpit`.

**No unit was omitted as not carried.** Every unit the class owns was
enabled at its preset, so it has no `state_changes` row, and no
`systemctl` line exists to drop. Neither path wrote a `# Omitted:` line
on either host. To exercise the `NotCarried` reason, a not-carried
package needs a unit enabled against its preset, such as `rhcd` on
RHEL 9.

**What moved from the `e55a45f7` scan tarball.** The Containerfile gains
only the block. The install lines were already leaf names only, so they
did not change, and neither did the export's file tree.

**Scan tarball against an unchanged refine export.** These are the
permitted differences seen:

- `epel-release` is installed by the RHEL 9 scan and left out of the
  RHEL 9 refine export. On RHEL 10 it has no repo source, so both paths
  render it as a manual step.
- `sshd.service` is enabled in the refine export on both hosts.

**One difference is outside the permitted list, on both hosts.**
Refine's list has one more entry, `dnf-plugins-core.noarch` (39 and 25).
Its only puller in `leaf_dep_tree` is `epel-release`. Refine excludes
that package as repo-less pending an upload, so nothing included pulls
`dnf-plugins-core` in. The refine images do not have it, so the refine
list is right.

The RHEL 10 scan is the side that is off. There, `epel-release` routes
repo-less and stays included as the manual step, so `dnf-plugins-core`
counts as pulled in. The image installs neither package, so the scan
neither installs `dnf-plugins-core` nor lists it. On RHEL 9 the scan
installs `epel-release` from the copied repo, and the image has both.

When you compare the two snapshots, two more things look like
differences and are not part of this change:

- Refine's snapshot excludes every pulled-in auto package (169 and 210),
  while the scan includes them. The install lines still agree, because
  both paths render leaf names only.
- The refine export carries nine more `rpm_owned_modified` config files,
  which the scan excludes by default. The scan's file tree is unchanged
  from `e55a45f7`. One of the nine is `/etc/crontab`, from the
  not-carried `crontabs`, so the refine image ships a crontab with no
  cron.

**COPY sources and builds.** The COPY-source check was clean on all four
exports.

- **RHEL 9:** both builds passed, in 498 s and 416 s, and ended in
  `bootc container lint` with the two known warnings.
- **RHEL 10:** both builds failed at the package install, because
  `RPM-GPG-KEY-EPEL-10` is missing.

The RHEL 10 cause predates this change. EL10's `epel.repo` writes
`gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major`.
`extract_gpg_keys` in `crates/collect/src/inspectors/rpm/repos.rs` does
not expand dnf variables, so the read fails and the key is skipped
without a warning. The snapshot then has no `gpg_keys`, and the export
has no `COPY config/etc/pki/rpm-gpg/`. EL9's file names the key
literally, so EL9 is unaffected. With the host's key added by hand to a
copy of each context, under that one `COPY` line, both RHEL 10 exports
built, in 324 s and 242 s. Both now build unmodified: see
[§ Measured, 2026-11-11: gpgkey= dnf variables, scan to build](#measured-2026-11-11-gpgkey-dnf-variables-scan-to-build).

**The images.**

- `rpm -q firewalld audit cronie` reports `firewalld` and `cronie` not
  installed in all four images, and `audit` installed, as above.
- The units of the class are not found.
- `sshd`, `httpd`, `nginx`, `pmcd`, `pmie`, `pmlogger` and `tuned` are
  enabled, as are `iscsi-starter` and `NetworkManager-wait-online` on
  RHEL 9. `bluetooth` and `kdump` are masked.
- Every `systemctl` step succeeded.

**Checking the call-site order needs an auto repo-less package.** With
the standard plants, every repo-less or disabled-repo package
(`epel-release`, `openh264`) is a leaf, and leaves are never in the
class, so the main scans cannot tell the order. After the builds, on
RHEL 10:

```
dnf download dos2unix                    # under the proxy workaround
sudo dnf install -y ./dos2unix-*.rpm
sudo mkdir -p /var/cache/dnf/local/packages && sudo cp dos2unix-*.rpm /var/cache/dnf/local/packages/
sudo dnf mark remove dos2unix            # now auto, from_repo @commandline
```

The rescan has `dos2unix.aarch64` in `auto_packages`, needed by no
leaf, annotated as a cached repo-less RPM, and included. The scan
installs it with `COPY repoless-packages/...`, and the not-carried
block is byte-identical to the main scan's, with 24 entries. Classified
before the repo-less pass, it would have been in the class.

### Measured, 2026-11-11: gpgkey= dnf variables, scan to build

Run at `403843fd` on RHEL 9.8 and RHEL 10.2, both aarch64, each reverted
to its clean snapshot, given a standard drift run, and scanned as root.
No other plants.

**Both RHEL 10 exports build unmodified.** The scan collects
`RPM-GPG-KEY-EPEL-10` once per section that names it (six: three in
`epel.repo`, three in `epel-testing.repo`), each with
`gpgkey_references` holding the literal `...-EPEL-$releasever_major`.
The scan Containerfile copies the key and installs `epel-release` from
the Repo-enabling block with no "does not carry" FIXME, the audit says
`yes` under Carried by Export, and refine reports `epel` as `verified`
and accepts excluding it. The scan build and an unchanged refine export
both passed, in 471 s and 400 s, with `Importing GPG key 0xE37ED158 ...
From: /etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10` in each log. Both ended in
`bootc container lint` with three warnings, `nonempty-boot`,
`nonempty-run-tmp` and `var-tmpfiles`: `rhel-bootc:10.2` adds the first.

The scan image has `epel-release` and now `dnf-plugins-core` with it, as
a weak dependency. That closes the 2026-11-09 gap where the RHEL 10 scan
counted `dnf-plugins-core` as pulled in but installed neither. The
refine export excludes `epel-release` by default on both majors, so its
image has the key and the EPEL packages (`htop`, `bat`, `fd-find`) but
not `epel-release`.

**RHEL 9 is unchanged.** EPEL 9 names its key literally, so its nine
entries carry no reference. Both builds passed, in 668 s and 476 s, with
the two known lint warnings.

**RHEL 10.2 runs dnf4, not dnf5.** `dnf --version` prints `4.20.0` on
its first line (RHEL 9.8: `4.14.0`), `/usr/bin/dnf` links to `dnf-3`,
and no `/usr/share/dnf5/vars.d` exists. So the dnf5 empty-`releasever_major`
question does not arise on this release. On both hosts `redhat-release`
provides `system-release(releasever)`, `(releasever_major)` and
`(releasever_minor)` with flag `8` (`EQUAL`), as `10`, `10`, `2` and `9`,
`9`, `8`, and dnf's own values match the expansion. `dnf config-manager
--dump-variables` is the dnf4 dump. On RHEL 9.8 it leaves out
vars-file variables; read them through the dnf API instead:

```
sudo python3 -I -c 'import dnf; b=dnf.Base(); b.conf.substitutions.update_from_etc("/"); b.read_all_repos(); print({r.id: list(r.gpgkey) for r in b.repos.values()})'
```

`update_from_etc` is the step that reads the vars directories. Without
it the API leaves `$name` unexpanded, which looks like dnf ignoring the
file.

**Probing the vars directories.** A disabled repo file with one section
per case, `gpgkey=` naming `RPM-GPG-KEY-$gkprobe-$releasever_major`
(`/etc/yum/vars/gkprobe` holding `EPEL`), the same through
`${gkprobe2}` in `/etc/dnf/vars`, `$nosuchvar`, and `/etc/os-release`.
On both hosts the scan resolved the first two to the EPEL key, as dnf
did, which confirms the dnf4 directory list. It warned for the other
two with the documented sentences, in README.md and the audit report.
`dnf5` is not installable on RHEL 9.8 from BaseOS, AppStream or EPEL 9
(`No match for argument: dnf5`), so the dnf5-beside-dnf4 case was not
run.

**Every stock RHEL host carried a false GPG warning in this run.**
`RPM-GPG-KEY-redhat-release` opens with several lines of prose before
its first `-----BEGIN PGP PUBLIC KEY BLOCK-----` (line 10 on RHEL 9.8,
line 12 on RHEL 10.2), and `validate_gpg_content` tested `starts_with`
after trimming whitespace. So the collector had always excluded that
key as not PGP, and printed one stderr line per `redhat.repo` section
(500 on RHEL 9.8, 209 on RHEL 10.2). Since `403843fd` it also wrote a
snapshot warning telling the operator to COPY the key in. The file is a
real key file holding several key blocks, and the base image ships a
copy of the same size, so the builds were unaffected: each image lists
the Red Hat release keys as imported `gpg-pubkey` packages. The
collector now accepts a key file when any line begins with the header,
so the stock key is collected.

**Rescan at `9974f5f9`: one entry per key, the stock key left to the
base image.** Same hosts, reverted, standard drift, scanned as root. Each
snapshot now holds two `gpg_keys` entries where the `403843fd` run held
215 on RHEL 10.2 and 509 on RHEL 9.8. The stock key is recorded once,
excluded, with `shipped_by_base: redhat-release` (`rpm -V redhat-release`
exit 0 on both, `rpm -qf` names `redhat-release`), with its full content
(20700 bytes on 10.2, 3682 on 9.8). EPEL's key is recorded once,
included, owned by `epel-release`, which the base lacks; on 10.2 its
`gpgkey_references` holds the `$releasever_major` literal. No GPG warning
in the snapshot and no `RPM-GPG-KEY` line on stderr. Snapshot size went
from 5,205,871 to 5,139,765 bytes on 10.2 and from 5,336,264 to
5,138,878 on 9.8; the version between the two, which collected the stock
key once per section with its content, was never run here. Both
Containerfiles read `GPG Keys (1)`, the directory `COPY`, and
`# Not copied: /etc/pki/rpm-gpg/RPM-GPG-KEY-redhat-release (the base image
ships it (redhat-release, unmodified on the source host))`; the audit has
a `GPG Keys Not Copied (1)` table with the same reason, and the staged
`config/etc/pki/rpm-gpg/` holds only the EPEL key. The unchanged refine
export carries the same section (HTTP 200, `x-export-warnings: []`).

All four builds passed with the COPY-source check clean: RHEL 10.2 scan
488 s and refine 373 s (lint `nonempty-boot`, `nonempty-run-tmp`,
`var-tmpfiles`), RHEL 9.8 scan 644 s and refine 458 s (the last two).
Every image imports the EPEL key (`0xE37ED158` on 10, `0x3228467C` on 9)
and the Red Hat keys from the base image's file, and the image's
`RPM-GPG-KEY-redhat-release` has the base image's sha256 (`d5ddf4a0...` on
10.2, `0db3dc1b...` on 9.8, each also the host's). The scan images have
`epel-release`; the refine images do not, as before.

On RHEL 9.8 the drift run dropped the ssh session that started it
(`Read from remote host ...: Operation timed out`) while driftify carried
on. Start a drift-then-scan run on the guest with `ssh -n ... setsid
nohup`, as for refine, and wait on a marker file, not on the session.

### Measured, 2026-11-12: sysctl carriage, scan to build

Run at `97b4da13` on RHEL 9.8 and RHEL 10.2, both aarch64, each reverted
to its clean snapshot and given a standard drift run. tuned was active
with `throughput-performance` on both. Every criterion passed on both
hosts.

**What the drift run gives you, and what it does not.** It writes
`/etc/sysctl.d/99-driftify.conf`, `hugepages.conf` and `thp.conf`. Only
`vm.compaction_proactiveness` drifts (`thp.conf` asks for `0`, the
kernel runs `20`). `vm.nr_hugepages` came up at `128` on both guests, so
it did not drift. Four cases had to be planted by hand, in three passes
on the same guest, each scanned:

```
# pass A
echo 'kernel.sysrq = 1' | sudo tee -a /etc/sysctl.conf    # not applied: drifts against 50-default.conf's 16
sudo ln -s /dev/null /etc/sysctl.d/50-coredump.conf       # mask over a vendor file
echo 'kernel.pid_max = 4194304' | sudo tee /etc/sysctl.d/50-pid-max.conf   # same-name shadow
# pass B
sudo ln -sfn /dev/null /etc/sysctl.d/99-sysctl.conf       # rpm -Va: ....L....
# pass C
echo 'db_password = canary-realhost' | sudo tee /etc/sysctl.d/80-app.conf
```

They go in separate passes because each later plant changes the whole
explanation: the mask on `99-sysctl.conf` turns the `/etc/sysctl.conf`
edit off, and a redacted file makes values and drift unknown. Both hosts
ship `50-coredump.conf` and `50-pid-max.conf` in `/usr/lib/sysctl.d`, and
`rpm -qf` names `systemd-udev` for both `/etc/sysctl.conf` and the
`99-sysctl.conf` link. RHEL 10.2 adds `10-map-count.conf`.

**What passed.**

- Pass A: two drift lines (`kernel.sysrq`, sourced through the
  `99-sysctl.conf` link with the link note, and `vm.compaction_proactiveness`)
  and two vendor-replacement lines (`disables` and `replaces`). No table
  row is sourced from a masked or shadowed vendor file. The mask is staged
  as a 0-byte regular file, and the other files with the host's sha256.
  An `item_id` of kind `Sysctl` gets HTTP 400 and the generation does not
  move. Excluding `/etc/sysctl.conf` in refine lists `99-sysctl.conf` as
  not carried, `excluded` via `/etc/sysctl.conf`, and the next export
  drops the file.
- Pass B: one `config.files` entry for `99-sysctl.conf`, RPM-owned
  modified with flags `....L....` and empty content. It is staged as a
  0-byte file. Nothing in the sysctl block names it, and `kernel.sysrq`
  falls back to `50-default.conf`.
- Builds: the scan tarball and an unchanged refine export built on both
  hosts with the COPY-source check clean. RHEL 9.8 took 590 s and 409 s,
  with the two known lint warnings. RHEL 10.2 took 427 s and 323 s, with
  the three. In every image, `systemd-sysctl --cat-config` reads
  `/etc/sysctl.d/50-coredump.conf` and `50-pid-max.conf` in place of their
  `/usr/lib/sysctl.d` namesakes, which stay in the image from the base.
  `kernel.core_pattern` appears nowhere in its output, and the 0-byte
  `99-sysctl.conf` is read as empty.
- Pass C: the canary is in no file of the tarball, the HTML report or
  `/api/view`. The explanation is unknown, with one `redacted_file` input.
- An ancestor link: with `/usr/local/lib/sysctl.d` a link to a directory
  under `/var`, its file is recorded as `outside_link` with the `/var`
  target and its content is not read. Values and drift become unknown, and
  the file is listed as not carried (`usr_local_lib`).

**For the next run.**

- RHEL 10.2 build logs print
  `%transfiletriggerpostun(info-...) scriptlet failed` and
  `Error in <unknown> scriptlet in rpm package libipa_hbac` during the
  package install, and the build still succeeds. This is not caused by
  the export.
- A redacted sysctl file is staged with its placeholder line
  (`REDACTED_PASSWORD_6`), which systemd-sysctl will not read as an
  assignment. The pass C export was not built.
- `secrets-review.md` lists the redacted sysctl file twice, with identical
  rows.
- Two shell traps. zsh reads `$h:t15/...` as a history modifier, so write
  `"${h}:t15/..."`. podman refuses an upper-case image tag.

### Measured, 2026-11-12: the scan's not-carried notice on stock hosts

Run at `a4d93647` on RHEL 9.8 and RHEL 10.2, both aarch64, each reverted
to its clean snapshot and scanned as root with **no drift**. Every check
passed on both hosts: the `Notice:` line is the last stderr line in flat,
pretty and `--quiet` modes, stdout is empty, `--inspect-only` prints no
notice and valid JSON, and the exit status is 0.

**A stock host lists five owners, not the three a drifted host lists.**

| host | not carried | owners of an enabled unit |
|---|---|---|
| RHEL 9.8 | 51 | `audit`, `cronie`, `firewalld`, `insights-client`, `rsyslog` |
| RHEL 10.2 | 35 | `audit`, `audit-rules`, `cronie`, `firewalld`, `rsyslog` |

So the line names three and ends `and 2 more` on both. Nothing a stock
host installs pulls `audit` in; on a drifted host the planted `cockpit`
does (see the 2026-11-09 run). The owners lead the Containerfile block
and the audit table in the same order, both lists are identical, and the
count matches the rows with an enabled unit. An unchanged refine export
of the RHEL 10.2 tarball sent the same text as its only
`x-export-warnings` entry.

**Capturing pretty mode without a local TTY.** An agent's shell has no
terminal, so `ssh -t` allocates none. Run util-linux `script` on the
guest instead, which gives the scan a pty there:

```
script -q -e -c 'sudo ./inspectah scan -y -o ~/tty.tar.gz' tty.typescript
```

Read the typescript with `cat -v`; the spinner frames come before the
summary.

### Measured, 2026-11-13: systemd unit state, links, masks and build-time systemctl

No inspectah build was involved. Measured on RHEL 9.8 (systemd 252) and
RHEL 10.2 (systemd 257), both aarch64, stock and after a kitchen-sink
drift run, with planted units, and in `podman build` from
`rhel9/rhel-bootc:9.8` and `rhel10/rhel-bootc:10.2`. Each fact holds on
both releases unless it names one.

**What `list-unit-files` and `is-enabled` report.**

- Both releases print the preset column.
- Template instances get no row. With `wg-quick@wg0` enabled, the
  template reads `wg-quick@.service indirect disabled` and `is-enabled`
  reads `enabled` for the instance. A template whose `DefaultInstance=`
  is the enabled instance reads `enabled` (`getty@.service` with
  `getty@tty1`). A concrete instance file, such as
  `/etc/systemd/system/probe@site.service`, gets its own row.
- `indirect` also covers a unit whose `[Install]` holds only `Also=`
  (`sssd-kcm.service` and its siblings, stock on both), and a unit whose
  only link is an alias its `[Install]` does not declare. The services
  inspector drops `indirect` without a warning, so an enabled instance
  never reaches a snapshot through this column.
- A hand-made link into another target's `.wants` makes an installable
  unit `enabled` in both commands. The same link to a unit with no
  `[Install]` makes it `enabled` with preset `disabled`, where it read
  `static` before. A declared `Alias=` link left alone after its wants
  link is removed still reads `enabled`.
- A `/dev/null` link and a zero-length regular file both read `masked`
  (`LoadState=masked`). A file holding only a comment line, or only
  blank lines, is **not** a mask. It reads `enabled` with
  `LoadState=bad-setting`, and it replaces the vendor unit with a broken
  one. Test for size zero, not for "no content after trimming".
- A concrete instance file under `/etc` wins over a template under
  `/usr/lib`: `FragmentPath` and `ExecStart` both come from it, and
  `enable` links the instance to its own file.
- `enable` reads `[Install]` from a drop-in, in
  `/etc/systemd/system/<unit>.d/` and in `/usr/lib/systemd/system/<unit>.d/`.
- `UpheldBy=` in `[Install]` works on systemd 257 only. RHEL 10 makes
  `<target>.upholds/<unit>` on `enable`. RHEL 9 prints the "no
  installation config" text, exits 0 and makes no link.
- `disable` removes only links under `/etc`. A unit a package pulls in
  through `/usr/lib/systemd/system/<target>.wants/` reads `disabled`
  afterwards and is still in that target's `WantedBy=`. `disabled` does
  not mean the unit will not start.

**Stock hosts against the base images.**

- `tmp.mount` is `disabled` against a `disabled` preset on both hosts,
  nothing pulls it in, and `/tmp` is not a separate mount. Both base
  images ship `/usr/lib/systemd/system/local-fs.target.wants/tmp.mount`,
  so on the target `/tmp` is mounted from that unit while `is-enabled`
  reads `disabled`. In an image only `mask` changes that. What `/tmp` is
  on a booted host with the mask was not measured.
- One unit both carry has a different preset on the host and in the
  base image, on each release: `dnf-makecache.timer` (`enabled` on the
  hosts, `disabled` in both images). Three more (`multi-user.target`,
  `systemd-remount-fs.service`, and `sshd@.service` on RHEL 10) read
  `static` in the image and `indirect` or `enabled-runtime` on the host.
  The RHEL 9 host also has `remote-cryptsetup.target`
  `disabled` against an `enable` preset, where the image has it
  `enabled`. That is a target that differs from preset on every stock
  RHEL 9 host, with no administrator involved.
- Both stock hosts report `systemd-remount-fs.service` as
  `enabled-runtime`, which the services inspector warns about.
- On a stock and a drifted host of each release, no socket, path, slice
  or storage unit differed from preset, one target did with no
  administrator involved (`remote-cryptsetup.target`, above), and the
  only enabled instance was `getty@tty1.service`. The only differing
  units that were not services were one local timer and
  `remote-cryptsetup.target`. Two clean installs and one drift tool are
  not a fleet.
- A package install enables some units through another unit's `Also=`.
  On RHEL 9, `NetworkManager-wait-online.service` and, once
  `device-mapper-multipath` is installed, `multipathd.socket` are
  enabled against a `disable` preset with no administrator involved.
- The packaged units that use `Also=` in the measured package set are
  vendor units with nothing under `/etc` but links.
- A package install in the image applies the preset and links the unit
  by the vendor `[Install]` (measured for `cups` and `libvirt-daemon`).
- An upheld unit is started as soon as its `.upholds` link exists and
  restarted whenever it goes inactive, so a `Type=oneshot` unit without
  `RemainAfterExit=yes` loops until it hits its start limit and leaves
  the host degraded on every boot. Measured on RHEL 10 (RHEL 9 makes no
  `.upholds` link, above, and ignores one made by hand, though it honours
  `Upholds=` in a drop-in: § 2026-11-19 below).
- On a package-mode host with `tmp.mount` masked, after a reboot `/tmp`
  is a plain directory on the writable root filesystem.
- Layout of both base images: `/home`, `/mnt`, `/root` (to
  `var/roothome`) and `/srv` are links into `/var`. `/opt` and
  `/usr/local` are directories. `/tmp` and `/var/tmp` are mode 1777
  directories.

**`systemctl` in a `RUN` step, with no manager running.**

- `enable`, `disable`, `mask`, `set-default`, `add-wants` and
  `add-requires` work. `systemctl enable -- 'unit'` works, and an
  instance named with `\x2d` links as `probe@a\x2db.service`.
- `mask` of a unit absent from the image succeeds. `mask` fails with
  `already exists`, exit 1, when a regular file is at the `/etc` path,
  zero length included.
- `enable` of an absent unit exits 1. `disable` of an absent unit exits
  1 on RHEL 9, and on RHEL 10 prints the same error and **exits 0**.
- `add-wants` and `add-requires` of an absent unit exit 1. For a unit
  with an `/etc` full shadow they link to the `/etc` file.
- `enable` and `disable` follow `Also=` through a chain (a names b, b
  names c: all three change). `mask` does not follow it: only the named
  unit is masked. An `Also=` member absent from the image is skipped
  with `Failed to enable auxiliary unit ..., ignoring.` and exit 0. A
  masked member is skipped with `Unit ... is masked, ignoring.`
- `is-enabled` and `list-unit-files` work in a `RUN` step. `systemctl
  cat` and `show` fail with `System has not been booted with systemd`,
  and `systemd-analyze verify` prints nothing and exits 0. To ask the
  manager, run the built image with systemd as PID 1:
  `sudo podman run -d --systemd=always <image> /sbin/init`, then
  `podman exec`. That is a container, not a booted host, and podman
  mounts its own tmpfs on `/tmp` in that mode.

**A full shadow loads from `/etc` whatever its wants-link names.** A link
made by `enable` before the `/etc` copy lands points at `/usr/lib/...`
and still does after the `COPY`. Run with systemd as PID 1, the image
loads the `/etc` file (`FragmentPath=/etc/systemd/system/vshadow2.service`,
the administrator's `Description=`), and the unit is active, on both
releases. systemd resolves the name, so the link target does not matter.
`enable` after the `COPY` links to the `/etc` file.

**`Also=` on packaged daemons, and rendering links without `enable`.**
Measured the same day on clean hosts after installing a broad AppStream
daemon list, and in the base images after `dnf install cups libvirt-daemon`.

- With the daemons installed, 60 unit files on each release carry
  `Also=`. Every member is installable: none is static, absent or a
  timer naming its service. Most are the libvirt socket triples
  (`virtXd.socket`, `-ro`, `-admin`), which name each other, and each
  `virtXd.service` names its three sockets. `libvirtd.service` and
  `virtqemud.service` also name `virtlogd.socket` and
  `virtlockd.socket`, which belong to other packages.
- `disable` of a member follows that member's own `Also=`: disabling
  `virtqemud.socket` or `virtqemud-ro.socket` removes all three socket
  links.
- `disable` removes every link to the unit and to its `Also=` members
  under `/etc`, including hand-made links. A link a person made to a
  static member, or to an installable member in another target's
  `.wants`, is removed too. `disable libvirtd.service` removes the
  `virtlogd` and `virtlockd` socket links that `virtqemud.service`
  also names.
- An `enable` then `disable` pair, the unit's own command and then the
  opposite verb for each `Also=` member recorded on the other side,
  reproduced the host exactly for `cups.service` and `cups.socket`.
- The four template units of the instance tables, read on the installed
  hosts: `wg-quick@.service` runs `wg-quick up %i` and names no path
  under `/etc`. The OpenVPN templates (`openvpn-client@`,
  `openvpn-server@`) pass `--config %i.conf` with a
  `WorkingDirectory=`. `dirsrv@.service` names its
  `/etc/dirsrv/slapd-%i` directory and never names its data directory.
- `add-wants` and `add-requires` do not read `[Install]`. They create
  no `Also=` member link and no alias link. No verb creates an alias
  link without `enable`: `systemctl link` does nothing for a unit
  already in the search path, so the alias has to be an `ln -s`.
- `preset-all` puts every unit back to preset, whichever way it was
  rendered. `--preset-mode=enable-only` re-enables anything rendered off
  against an `enable` preset. Neither runs at first boot (next
  item).
- **First boot does not re-apply presets.** Both base images ship a
  zero-length `/etc/machine-id`. Installed with `bootc install
  to-existing-root` and booted, RHEL 10 logged `Initializing machine ID
  from random generator` and `first-boot-complete.target ... skipped
  because of an unmet condition check (ConditionFirstBoot=yes)`. A
  `systemctl disable`, an `rm` of a unit's links, a shipped preset file
  with `systemctl preset`, `mask` and `add-wants` all kept their
  build-time state through two boots. RHEL 9 showed the same unit
  states on its console. Only this install route was tried.
- **A masked `tmp.mount` makes `/tmp` read-only on a booted bootc
  host.** The base images pull `tmp.mount` in through a vendor link.
  With it masked, `/tmp` is the read-only composefs root's directory
  (`touch: ... Read-only file system`), `bootc status` fails with
  `Ensuring selinux install_t type: ... Read-only file system` (it works
  with `TMPDIR=/var/tmp`), and `bootc-publish-rhsm-facts.service` fails
  at boot. Measured on RHEL 10.2.
- **Booting a probe image on a test guest.** Run `bootc install
  to-existing-root` from the image with `podman run --privileged
  --pid=host -v /var/lib/containers:/var/lib/containers -v /dev:/dev -v
  /:/target --security-opt label=type:unconfined_t`, passing
  `--root-ssh-authorized-keys` with a copy of the key under `/root` (the
  guest's `/home` is a separate volume). Then log in as root with
  `-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null`, since
  the host keys are new. The installed system has no Parallels tools,
  so `prlctl list -f` shows no address, and `prlctl restart` is
  cancelled. On RHEL 9.8 the installed system never got an address,
  with or without an NM keyfile, and the cause was not found (probably
  the probe's `tmp.mount` mask: see
  [§ Measured, 2026-11-14: unit state at first boot](#measured-2026-11-14-unit-state-at-first-boot)). Bake a
  oneshot unit into the probe image that writes its measurements to
  `/var` and a summary to `/dev/tty1`, then read the summary with
  `prlctl capture <vm> --file x.png`. Revert the guest afterwards.
- A podman container booted with `--systemd=always` cannot stand in for
  a first boot: podman writes its own machine-id into it even when none
  is supplied, and mounts its own tmpfs on `/tmp`.
- Installing `podman-docker` on RHEL 10.2 upgraded podman to 6.1.1, and
  the next `podman build` failed at its first `RUN` with
  `netavark: failed to load network options: IO error: invalid type:
  sequence, expected a map`. `podman build --network=host` worked.
- zsh reads `$ip:table.tsv` as `$ip` with the `:t` modifier, so
  `scp $ip:file` copies a mangled path. Write `"${ip}:file"`.

**Two traps from this run.**

- Give each probe a name no earlier step touches. A `mask` of an absent
  unit leaves a `/dev/null` link, and a later `enable` that names the
  same unit through `Also=` reports it as masked. Wrap each probe as
  `RUN ...; ( probe ); echo "rc=$?"` so one failure does not stop the
  build.
- `ssh host 'a && b && setsid nohup c ... & disown'` backgrounds the
  whole `&&` list, so the session stays open until `c` ends. Put the
  `setsid nohup` command in an `ssh -n` call of its own. Killing that
  local `ssh` lets the rest of the local script run, which here started
  a second copy of a planting script on the same guest; revert before
  trusting what it measured.

### Measured, 2026-11-14: cockpit.socket end to end

Run R1 of the units spec, at `6220362e` on the units branch (`inspectah
version` on each guest printed `commit 6220362e`). RHEL 9.8 and RHEL
10.2, both aarch64, each reverted to its clean snapshot, given a
standard drift run, scanned as root, and the scan tarball built
unmodified with `podman build --layers=true` under the proxy workaround.
**The built image reads the host's state on both releases.**

**Neither the clean snapshot nor the base image has cockpit.** On the
clean guests `rpm -q cockpit-ws` reports it not installed and
`systemctl list-unit-files cockpit.socket` lists 0 unit files, so there
is no preset column to read before drift. Install it first with
`sudo dnf install -y cockpit`, which is the package the standard profile
installs anyway (driftify then prints `already installed`). In the base
images, `podman run --rm <base> systemctl is-enabled cockpit.socket`
answers `Failed to get unit file state ... No such file or directory`
(exit 1) on `rhel-bootc:9.8` and `not-found` (exit 4) on
`rhel-bootc:10.2`. So the comparison that can fail is against the layer
after `COPY config/etc/ /etc/`, the last one before the unit state
section: the build's package install has applied the preset there.

| | RHEL 9.8 | RHEL 10.2 |
|---|---|---|
| preset rule | none for cockpit; `99-default-disable.preset`: `disable *` | `90-default.preset:475`: `enable cockpit.socket` |
| after `dnf install cockpit`: `list-unit-files` state, preset | `disabled disabled` | `enabled enabled` |
| driftify's line | `cockpit.socket: preset disabled, setting enabled` | `cockpit.socket: preset enabled, setting disabled` |
| host after drift: `list-unit-files` | `enabled disabled` | `disabled enabled` |
| unmodified base image: `is-enabled` | no such file (not installed) | `not-found` |
| layer before the unit state section: `is-enabled` | `disabled` | `enabled` |
| built image: `list-unit-files` | `enabled disabled` | `disabled enabled` |
| built image: `is-enabled` | `enabled` | `disabled` |

In each case the image moved off the preset in the direction the host
did, so the run discriminates on both releases and no hand plant was
needed. The snapshot row is `current_state: enabled, default_state:
disable` on RHEL 9 and `disabled`, `enable` on RHEL 10, both `fragment:
vendor`, `owning_package: cockpit-ws`, included.

**The Containerfile lines.** On both, `# === Systemd Unit State ===`
follows `COPY config/etc/ /etc/`, opens with the `tmp.mount` FIXME, and
puts the socket after the services in its verb's list. RHEL 9:

```
RUN systemctl enable -- \
    ...
    'nginx.service' \
    'cockpit.socket' \
    'multipathd.socket'
```

The build printed `Created symlink
/etc/systemd/system/sockets.target.wants/cockpit.socket →
/usr/lib/systemd/system/cockpit.socket.` for that step. RHEL 10:

```
RUN systemctl disable -- \
    'cockpit.socket'
```

The build printed `Removed
'/etc/systemd/system/sockets.target.wants/cockpit.socket'.`, the link the
package install had made earlier in the same build.

The two excerpts above are what those runs recorded. The current
Containerfile writes the unit state commands in the plain layout below,
which is an illustration of that layout, not output from either run: an
optional `systemctl set-default --` first, then one `systemctl <verb> --`
per verb, joined by `&&`, names bare, a verb with one unit on the
command's line and a verb with several listing each on its own
continuation line.

```
RUN systemctl set-default -- multi-user.target \
 && systemctl enable -- \
        nginx.service \
        cockpit.socket \
 && systemctl disable -- example.service
```

**What else the scans showed.**

- Warnings: the snapshot holds one on RHEL 9 and two on RHEL 10. Both
  hosts have `unit systemd-remount-fs.service has state
  'enabled-runtime'`, and RHEL 10 adds the skipped ELF scan (`readelf`
  absent). Nothing on stderr is a warning. None names a `.scope` or
  `.device` unit, `NotADirectory`, or a `*.d` path. The only `.scope` and
  `.device` strings in the snapshot are man page paths and one unit
  file's `Conflicts=` line.
- Owner lookups: every `vendor` fragment in `units.state_changes` has an
  `owning_package` (9 of 9 on RHEL 9, 6 of 6 on RHEL 10), so no lookup
  failed. The scan prints no count of failed lookups: read from the
  collector, not measured, an unknown owner shows only as a null there.
- Unit state lines, by verb: RHEL 9 `enable` 9 and `mask` 2; RHEL 10
  `enable` 5, `disable` 1 and `mask` 2. `state_changes` holds 12 and 9
  rows; the third masked row in each is `tmp.mount`, which the FIXME
  covers.
- Both builds passed with the COPY-source check clean, in 346 s and
  288 s, with the known lint warnings (two and three).

**A hand-made link is not carried yet.** `driftify-static.service` is
`enabled` on both hosts through a hand-made `multi-user.target.wants/`
link to a unit with no `[Install]`. It is in the `enable` list, the
build printed no link for it, and the image reads `static` with no
link. Inferred, not measured: this is the expected phase 2 output, since
the plan gives hand-made links to phase 4.

### Measured, 2026-11-14: unit state at first boot

Run R3 of the units spec, on RHEL 9.8 (systemd 252) and RHEL 10.2
(systemd 257), both aarch64. Each case started from a guest reverted to
its clean snapshot, built a probe image on the guest as root, installed
it with `bootc install to-existing-root` as described in the 2026-11-13
section (with `--root-ssh-authorized-keys`), and rebooted with
`sudo systemctl reboot`. The probe is a `Type=simple` unit,
`After=multi-user.target`, that waits 25 s, writes `systemctl is-enabled`,
`is-active`, `FragmentPath`, `findmnt`, `systemctl --failed` and filtered
`journalctl -b` lines to `/var`, pages them on `/dev/tty1`, and powers the
guest off seven minutes later. Results were read over root ssh where the
installed system allowed it and from `prlctl capture` otherwise. Before
each reboot, the deployed `/etc/machine-id` was read on the old root at
`/ostree/deploy/default/deploy/*.0/etc/machine-id`.

**An image whose `/etc/machine-id` reads `uninitialized` gets a preset
pass at first boot.** Built from each base with
`systemctl disable chronyd.service` (preset `enable`), `systemctl enable
dnf-makecache.timer` (preset `disable`), `systemctl mask
irqbalance.service`, then `printf 'uninitialized\n' > /etc/machine-id`.
`to-existing-root` deployed that file unchanged (14 bytes). Both releases
logged `Detected first boot.`, `Populated /etc with preset unit
settings.` and `Reached target First Boot Complete`.

| after first boot | RHEL 9.8 | RHEL 10.2 |
|---|---|---|
| `chronyd.service`, disabled in the image | `enabled`, `active` | `enabled`, `active` |
| `dnf-makecache.timer`, enabled in the image | `enabled` | `disabled`, link gone |
| the probe, enabled in the image, no preset rule (`disable *`) | ran | `disabled`, never started |
| `irqbalance.service`, masked | `masked` | `masked` |

So RHEL 9 undoes a rendered `disable` that departs from preset and keeps
a rendered `enable`, and RHEL 10 undoes both. `mask` survives on both.
Inferred, not measured: the difference is each systemd's first-boot
preset mode.

**A zero-length `/etc/machine-id` gets no preset pass.** Every other
image here kept the base's zero-length file (deployed size 0), and every
boot logged `First Boot Complete was skipped because of an unmet
condition check (ConditionFirstBoot=yes)` and no preset line.
`bootc install to-disk --via-loopback --generic-image --filesystem xfs`
from `rhel10/rhel-bootc:10.2` to a 12 GB file wrote a 0-byte
`/etc/machine-id` into its deployment too (loop-mounted read-only). That
disk was not booted: the guests have one disk, so `to-disk` as a booted
route was not run. Anaconda was not run either: it needs the guest booted
from installer media with a kickstart and a registry the installer can
pull the probe from, and neither was set up.

**Rendered `enable`, `disable` and `mask` on RHEL 9 hold at first boot.**
Branch build at `6220362e`, standard drift run after `dnf install -y
cockpit`, plus `sudo systemctl disable irqbalance.service` by hand
because the standard profile renders no `disable` on RHEL 9 (it disables
`kdump` at minimal and masks it at standard). The scan rendered
`enable` (nine units, `cockpit.socket` among them), `disable --
'irqbalance.service'` and `mask -- 'bluetooth.service' 'kdump.service'`.
The scan tarball built unmodified (310 s, 348 s and 330 s on three runs)
and was installed. Read from the console on two runs and over root ssh on
the third, with the same result each time:

| unit | `is-enabled` | `is-active` |
|---|---|---|
| `cockpit.socket`, `httpd.service`, `nginx.service` | `enabled` | `active` |
| `irqbalance.service` | `disabled` | `inactive` |
| `kdump.service`, `bluetooth.service` | `masked` | `inactive` |

`systemctl --failed` was empty and `is-system-running` read `running`.
The full `journalctl -b` of the third run has `Listening on Cockpit Web
Service Socket.`, `Started The Apache HTTP Server.` and `Started The
nginx HTTP and reverse proxy server.`, no line naming `irqbalance`,
`kdump` or `bluetooth`, and no preset line. `mask` leaves the base image's own `multi-user.target.wants/kdump.service`
and `bluetooth.target.wants/bluetooth.service` links in place; the units
stay inactive.

**`tmp.mount` on a booted host.**

- Unmasked, on both releases: `/tmp` is a writable tmpfs mounted by
  `tmp.mount` through the base's `local-fs.target.wants/tmp.mount` link,
  while `is-enabled` reads `disabled`. `bootc status` works.
- Masked, on RHEL 9.8: `/tmp` is not a mount, `stat -f` reads
  `overlayfs`, and `touch /tmp/x` fails. `bootc status` fails with
  `Ensuring selinux install_t type: ... Read-only file system`, and
  `systemctl --failed` lists `bootc-publish-rhsm-facts.service`,
  `dbus-broker.service` and `dbus.socket`. The host got no network
  address. RHEL 10.2 was measured masked on 2026-11-13.

**A `disable` of a unit the base pulls in through a vendor `.wants` link
does nothing.** The units each base pulls in that way and that have an
`[Install]` section: `tmp.mount`, `rpm-ostree-fix-shadow-mode.service`,
and `ostree-readonly-sysroot-migration.service` on RHEL 9.8 or
`systemd-sysext.socket`, `systemd-pcrextend.socket` and
`systemd-pcrlock.socket` on RHEL 10.2. Each reads `disabled` in the base
already. `systemctl disable` of three of them in a `RUN` step exited 0,
printed nothing and removed nothing. After boot every one was started
(`active`, or on RHEL 9 `ostree-readonly-sysroot-migration.service`
queued and then skipped by its own `ConditionPathIsReadWrite=`).

**Both bases already default to `graphical.target`.** `systemctl
get-default` printed `graphical.target` in `rhel-bootc:9.8` and `:10.2`
before anything set it. With no display manager installed
(`display-manager.service` not found, though `graphical.target` wants
it), both booted to `graphical.target` with no failed unit and no jobs
left.

**Mounts under `/opt` and `/usr`, and a copied `tmp.mount`.** Same result
on both releases. Each mount unit was a tmpfs with
`WantedBy=multi-user.target`, copied to `/etc/systemd/system` and enabled.

- `/opt/<dir>`, directory in the image: mounted, with `Directory ... to
  mount over is not empty, mounting anyway.` The image's file under it is
  hidden until `umount`.
- `/opt/<dir>`, no directory in the image: `mount point does not exist`,
  the unit `failed`, and the host `degraded`. Boot still completed.
  `/opt` is read-only on the booted host.
- `/usr/share/<dir>`, directory in the image: mounted over the read-only
  image, hiding its file.
- `/etc/systemd/system/tmp.mount`, a copy of the vendor unit with
  `size=77m`, no enable line: `FragmentPath` is the `/etc` file, `/tmp`
  is mounted at 77 MiB, and `is-enabled` reads `disabled`. The vendor
  link starts the copy by name.

**Traps from this run.**

- **A drifted image refuses root ssh.** The standard profile writes
  `/etc/ssh/sshd_config.d/00-driftify.conf` with `PermitRootLogin no`.
  sshd keeps the first value it reads, so a probe drop-in must sort before
  `00-driftify.conf`: `00-r3-probe.conf` did not work and
  `00-a-r3-probe.conf` did. On RHEL 9.8 a booted
  image without a `tmp.mount` mask had an address every time.
- **RHEL 9's systemd logs units by description.** `Started The Apache
  HTTP Server`, not `httpd.service`, so grepping `journalctl -b` for unit
  names finds almost nothing on RHEL 9. Use `journalctl -b -u <unit>`.
- **A preset pass also undoes the probe.** On RHEL 10 the first-boot
  preset pass disabled the probe unit, so nothing reached the console. A
  probe for this case has to be read over ssh, or carried by a preset
  file that enables it.

### Measured, 2026-11-14: the small systemd facts phase 4 relies on

Run R5 of the units spec. No inspectah build: every case is a unit planted
by hand. RHEL 9.8 (systemd 252-67.el9_8.6) and RHEL 10.2 (systemd
257-23.el10_2.2), both aarch64, guests reverted to their clean snapshots.
Each base image carries the same systemd build as its guest. Unless a line
names one release, both gave the same result. Where each case ran:

- the search path and `systemd-fsck@`: the package-mode guest, with systemd
  as PID 1;
- the `[Install]` reads, `disable`, `preset` and `tuned`: `podman run --rm`
  of `rhel-bootc:9.8` and `:10.2`, with no manager, as in a `RUN` step;
- the additive sequence: `podman build`;
- the timer: an image built, installed with `bootc install
  to-existing-root` and booted, read over root ssh.

**An empty `[Install]` key in a drop-in resets it, except `Also=`.** With
`WantedBy=multi-user.target` in the unit (under `/etc` or `/usr/lib`) and
an `/etc` drop-in holding only `WantedBy=`, `enable` prints the "no
installation config" text, exits 0 and makes no link, and `is-enabled`
reads `static`. `WantedBy=` followed by `WantedBy=graphical.target` links
`graphical.target.wants` only. An empty `Alias=` drops the alias link. An
empty `Also=` resets nothing: the member was still enabled. `RequiredBy=`
was not tried.

**`enable` reads `[Install]` only from the unit's own `.d` and, for an
instance, its template's `.d`.** A vendor drop-in holding
`WantedBy=multi-user.target` in `/usr/lib/systemd/system/service.d/`
(type-wide) or in `r5px-.service.d/` for `r5px-a.service` (dash prefix)
made no link: `static`, "no installation config". The same file in
`<unit>.service.d/` or `<template>@.service.d/` linked the unit. In those
two directories, an `/etc` drop-in with the same file name and no
`[Install]` hides the vendor one, and `enable` makes no link. An `/etc`
file of that name in the type-wide directory does not hide a vendor
drop-in in the unit's own directory.

**The search path is the documented order.** `systemd-analyze
unit-paths` prints `/etc/systemd/system.control`,
`/run/systemd/system.control`, `/run/systemd/transient`,
`/run/systemd/generator.early`, `/etc/systemd/system`,
`/etc/systemd/system.attached`, `/run/systemd/system`,
`/run/systemd/system.attached`, `/run/systemd/generator`,
`/usr/local/lib/systemd/system`, `/usr/lib/systemd/system`,
`/run/systemd/generator.late`. Planted pairs agreed with it:
`FragmentPath` was `/run` over `/usr/lib`, `/usr/local/lib` over
`/usr/lib`, `/etc` over `/run` and over `/usr/local/lib`, and `/run` over
`/usr/local/lib`.

**A concrete instance file beats its template wherever each one sits.**
`r5ci@site.service` under `/usr/lib` loaded over a template
`r5ci@.service` under `/etc`, `/run/systemd/system` or
`/usr/local/lib/systemd/system`. `enable` linked the instance to the
`/usr/lib` file, and the unit ran that file's `ExecStart`. The 2026-11-13
section has the reverse placement.

**`disable` exits 0 when an `Also=` member is absent from the image, on
both releases.** `enable` of a unit naming an absent member prints `Failed
to enable auxiliary unit ..., ignoring.` and exits 0. `disable` of it
removes its own link, prints nothing about the member and exits 0, with or
without a prior `enable`. A present member beside the absent one is linked
and removed as usual. Only an absent unit named on the command line fails,
and only on RHEL 9 (exit 1; RHEL 10 prints the error and exits 0).

**`systemctl preset` and template instances.** Each template had
`DefaultInstance=one`.

| Rule | `preset` on | Link |
|---|---|---|
| `enable t@.service` | `t@.service` | `t@one` |
| `enable t@.service` | `t@one.service` or `t@two.service` | none |
| `enable t@two.service` | `t@two.service` | `t@two` |
| `enable t@two.service` | `t@.service` | none |
| `enable t@.service two three` | `t@.service` | `t@two` and `t@three`, not `t@one` |
| `enable t@.service two three` | `t@two.service` | `t@two` |
| `enable t@.service two three` | `t@one.service` | none |
| `disable t@.service` | `t@one.service`, an enabled instance | link removed |

A bare template rule reaches the default instance only through a preset of
the template, which is what a package scriptlet and `preset-all` do. Preset
on the instance name does nothing, even when it is the default instance.
`list-unit-files` shows the template's preset as `enabled` for the bare rule
and the list form, and `disabled` for an instance rule. Stock rules: both
bases have `90-systemd.preset: enable getty@.service`, and RHEL 9.8 also
has `90-default.preset: enable getty@tty1.service`.

**`systemd-fsck@` has no link; `systemd-cryptsetup@` was not measured.**
Both guests have `/boot/efi` as vfat with fsck pass `2`, and `/`, `/boot`
and `/home` as xfs with pass `0`. The instance for the EFI partition is
`loaded active exited`, `static`, from the template under `/usr/lib`, and
is pulled in only by `Requires=` in the generated
`/run/systemd/generator/boot-efi.mount`. No link names it under
`/etc/systemd`, `/run/systemd` or `/usr/lib/systemd/system`, and the
template has no `[Install]`. Neither guest has an encrypted volume
(`/etc/crypttab` is empty), so the cryptsetup case was not run.

**The additive sequence gives one new link and leaves the existing one
alone.** From each base, `dnf install -y rsyslog` linked
`multi-user.target.wants/rsyslog.service` by its preset (`enable
rsyslog.*`). Then, in two separate images:

- a `COPY` of `/etc/systemd/system/rsyslog.service.d/50-extra.conf`
  holding `WantedBy=extra.target`, then `systemctl enable rsyslog.service`:
  exit 0, one new link `extra.target.wants/rsyslog.service` to the
  `/usr/lib` file;
- a `COPY` of a full shadow (the vendor file with `WantedBy=extra.target`
  added), then `enable`: exit 0, one new link to the `/etc` file.

In both images the package's link kept its target (`/usr/lib/...`) and its
mtime. `enable` also printed `added as a dependency to a non-existent unit
extra.target`, which is a notice, not an error. The unit has no alias
(`Alias=syslog.service` ships commented out), so an existing alias link was
not part of the test.

**systemd refuses to start a timer whose service is not in the image, and
nothing records it as a failure.** The image carried
`/etc/systemd/system/r5t.timer` (`OnBootSec=15s`,
`WantedBy=timers.target`) and no `r5t.service`. At build time `systemctl
enable r5t.timer` exited 0 with no warning and made one link,
`timers.target.wants/r5t.timer`. After the boot on each release:

- `r5t.service` `LoadState=not-found`;
- `r5t.timer` `loaded`, `inactive (dead)`, `Result=success`, `Trigger:
  n/a`, `is-enabled` `enabled`;
- the journal for the timer: `Refusing to start, unit r5t.service to
  trigger not loaded.`, then `Failed to start ...`;
- `systemctl --failed` empty, `is-system-running` `running`.

A control timer with its service present in the same image fired and ran
the service. So the start job is rejected and the host is not degraded. The
two journal lines are the only trace.

**`tuned` is enabled by preset in both bases.** Neither base has `tuned`.
After `dnf install -y tuned` (2.28.0-1 on both), `is-enabled tuned.service`
reads `enabled` and `list-unit-files` reads `enabled enabled`, with the
link `multi-user.target.wants/tuned.service`. The rule that names it is
`90-default.preset: enable tuned.service` (line 122 on 9.8, 213 on 10.2),
ahead of `99-default-disable.preset: disable *`.

**Traps from this run.**

- A probe `RUN` whose last command fails fails the build, even after
  `( probe ); echo "rc=$?"` wrappers on the earlier commands. End the step
  with `; true` when its last line is an `ls` expected to miss.
- A `podman pull` of a base image can die mid-blob with `unexpected EOF`
  from the CDN. `podman pull --retry 5` completed it on the second try.

### Measured, 2026-11-16: stock hosts at the units branch tip

Part of run R4 of the units spec. Branch build `f9ddc7de` and, for
comparison, `main` at `f6fe8333` (`inspectah version` printed each
commit on the guest). RHEL 9.8 and RHEL 10.2, both aarch64, each reverted
to its clean snapshot and scanned as root with no drift, branch first.
Both builds' snapshots are `complete` on both hosts.

| | RHEL 9.8 | RHEL 10.2 |
|---|---|---|
| state changes | `NetworkManager-wait-online.service` `enabled`, preset `disable` | none |
| inventory | 91 units; two away from preset: that one and `remote-cryptsetup.target` (`disabled`, preset `enable`) | 107 units, none away from preset |
| `remote-cryptsetup.target` | inventory only, no row | `enabled` at its preset |
| default target | `multi-user.target` | `multi-user.target` |
| manual links, undetermined installs, mount findings | none | none |
| link warnings (all seven causes) | none | none |
| `Also=` owner advisories | none | none |

Every row is explained. `remote-cryptsetup.target` is held back by the
stock-state constant. `NetworkManager-wait-online.service` is the known
`Also=` class (a package install enables it in the image too).
`getty@tty1.service` is the only enabled instance, at its `enable`
preset, so it has no row.

**The default target is a stock line on both releases.** Both clean
guests have `/etc/systemd/system/default.target ->
/usr/lib/systemd/system/multi-user.target`, owned by no package and
dated the install, and both base images default to `graphical.target`
(2026-11-14). So every stock scan now renders
`RUN systemctl set-default -- 'multi-user.target'`, which moves the image
to the host's target. That is what § 10.5 asks for. `main` renders
nothing for it.

**Degraded and warning lists, `main` against the branch.** No section is
degraded on either build. RHEL 9.8: one warning on each, `unit
systemd-remount-fs.service has state 'enabled-runtime'`, from inspector
`services` on `main` and `units` on the branch. RHEL 10.2: the same
warning plus the skipped ELF scan (`readelf` absent), identical on both.
The widened `Also=` walk added no warning and no degraded reason on a
stock host. The `main` Containerfile's `Service Enablement` section
enables `NetworkManager-wait-online.service` on RHEL 9 and holds
nothing on RHEL 10.

Scan time on the clean guests: 41 s to 90 s for the branch build, 17 s
to 55 s for `main`, the first scan on each guest including the base
image pull.

### Measured, 2026-11-16: a link to a template name starts an instance

Throwaway units on the clean guests of the section above, then
`daemon-reload`, a branch scan, and a reboot. `tl-bar@.service` is a
`Type=oneshot` unit with `RemainAfterExit=yes` and `ExecStart=/bin/echo
tl-bar-started %i`. `tl-fooi@.target` and `tl-foot@.target` are template
targets, and links in `multi-user.target.wants` pull in `tl-fooi@a.target`
and `tl-foot@b.target`. Three links name the template:

```
/etc/systemd/system/multi-user.target.wants/tl-bar@.service   plain parent
/etc/systemd/system/tl-fooi@a.target.wants/tl-bar@.service    instance parent
/etc/systemd/system/tl-foot@.target.wants/tl-bar@.service     template parent
```

Same result on systemd 252 and 257, after `daemon-reload` and after a
reboot:

- **Plain parent: systemd fills in the parent's name as the instance.**
  `systemctl show -p Wants multi-user.target` lists
  `tl-bar@multi-user.service`, and after the reboot it ran
  (`tl-bar-started multi-user`, `active (exited)`). The journal's only
  line about the link, at each load, is `multi-user.target: Wants
  dependency dropin /etc/systemd/system/multi-user.target.wants/tl-bar@.service
  target /etc/systemd/system/tl-bar@.service has different name`.
  `is-enabled tl-bar@.service` reads `enabled`.
- **Instance parent:** `tl-fooi@a.target` wants `tl-bar@a.service`.
- **Template parent:** every instance of the parent wants the matching
  instance: `tl-foot@b.target` wants `tl-bar@b.service`, and
  `tl-foot@c.target`, never started, wants `tl-bar@c.service`.
- After the reboot `tl-bar@a.service` and `tl-bar@b.service` ran too.

So a link to a template name is never inert under a `.wants` directory.
The branch scan at `f9ddc7de` named the plain-parent link with cause
`template` and the text "systemd starts no unit from a link to a template
name without an instance, so the link has no effect", which this
measurement contradicts. Build behavior, re-measured at `49027f6e` on both
releases: the warning names the instance systemd starts
(`starts tl-bar@multi-user.service`, and a `starts` field on the link), and
that instance ran after a reboot. See
[§ the instance fixes](#measured-2026-11-16-the-instance-fixes-at-49027f6e).
The two other links get cause `instance_filled`, whose text claims
nothing about the effect, and that holds. The scan made `enable` rows for
`tl-fooi@a.target` and `tl-foot@b.target` with the attention reason for an
instance on no list.

### Measured, 2026-11-16: cockpit.socket at the branch tip, both directions

Run R1 of the units spec at `f9ddc7de`, on guests reverted to their clean
snapshots: `dnf install -y cockpit`, a standard drift run, a scan as
root, and `podman build --layers=true --network=host` of the unmodified
scan tarball under the proxy workaround, with the COPY-source check
clean. On RHEL 10, where the profile disables the socket, `systemctl
enable podman.socket` (preset `disable` on the host and `disabled` in
the base image) was added by hand before the scan, so that release has
a socket moved off its preset in each direction.

| | RHEL 9.8 | RHEL 10.2 |
|---|---|---|
| `cockpit.socket` before drift: state, preset | `disabled disabled` | `enabled enabled` |
| host after drift and plant | `cockpit.socket enabled`; `podman.socket disabled` | `cockpit.socket disabled`; `podman.socket enabled` |
| base image `is-enabled` | `cockpit.socket`: no such file | `cockpit.socket`: `not-found`; `podman.socket`: `disabled` |
| rendered | `enable -- ... 'cockpit.socket' 'multipathd.socket' ...` | `enable -- ... 'podman.socket' ...` and `disable -- 'cockpit.socket'` |
| build output for those lines | `Created symlink .../sockets.target.wants/cockpit.socket` | `Created symlink .../podman.socket`, then `Removed '.../cockpit.socket'` (the link the package install made in the same build) |
| built image `list-unit-files` | `cockpit.socket enabled disabled` | `cockpit.socket disabled enabled`, `podman.socket enabled disabled` |

**The built image reads the host's state on both releases, enabled
against preset and disabled against preset.** Builds took 511 s (RHEL 9)
and 394 s (RHEL 10).

The rest of the unit section, the same on both apart from the RHEL 9
rows below: `set-default -- 'multi-user.target'`; `enable` for
`driftify-also-member`, `getty@tty2`, `httpd`, `nginx` and
`myapp-report.timer`; `mask` for `bluetooth` and `kdump`; the
`tmp.mount` FIXME; an `Also=` advisory for the local
`driftify-also-main.service` (its own unit file under `/etc` is an
install file, so rule 7 declines it, as § 17 says it will); and an
`add-wants` advisory for the hand-made `driftify-static.service` link.
RHEL 9 adds `NetworkManager-wait-online.service`, `iscsi-starter.service`
and `multipathd.socket`, each enabled against a `disable` preset with no
driftify `systemctl` step naming it: the known `Also=` class
(`iscsi-starter.service` is the only `Also=` of `iscsi.service`, which
has an `enable` preset; read on the kitchen-sink host below). One
link warning on each host, cause `masked`:
`dbus-org.bluez.service` and `bluetooth.target.wants/bluetooth.service`,
links of the masked `bluetooth.service`. Expected.

### Measured, 2026-11-16: kitchen-sink at the branch tip, scan to build

Runs R2 and R4 of the units spec at `f9ddc7de`, with `main` at
`f6fe8333` for comparison. RHEL 9.8 and RHEL 10.2, each reverted to its
clean snapshot and given a kitchen-sink drift run (driftify `294d8b1`,
545 s on RHEL 9 and 382 s on RHEL 10). One case was planted by hand
before the scans, since the profile has no instance whose configuration
is clean:
`/etc/systemd/system/ci@.service` (`ExecStart=/bin/cat /etc/ci/%i.conf`,
`Type=oneshot`, `RemainAfterExit=yes`, `WantedBy=multi-user.target`),
`/etc/ci/site.conf`, and `systemctl enable ci@site.service`. Both builds
then scanned as root, branch first.

**WireGuard (R2 observation 3).** On both hosts `config.files` holds
`/etc/wireguard/wg0.conf` (`unowned`, mode 0600 on the host), its
`PrivateKey =` line replaced by `REDACTED_WIREGUARDKEY_1`, and
`redactions` holds an `inline` finding for it (`wireguard_key`, line 3).
The row has `required_config: ["/etc/wireguard/wg0.conf"]`, and the
Containerfile has `# Omitted: wg-quick@wg0.service (its configuration
/etc/wireguard/wg0.conf holds a redacted value; provision the secret on
the deployed host and enable the unit there)` and no `enable` for it.
So the config walk does record the file, which § 10.8 had left open.

**A clean instance (observation 4, scan side).** `ci@site.service` has
`required_config: ["/etc/ci/site.conf"]`, the file is in `config.files`
with its content, and the unit is in the `enable` list.

**The package that would own `/etc/systemd/system/service.d/*.conf`
(observation 6).** None exists in the enabled repositories, so the
snapshot question does not arise. Searched with `dnf repoquery --file
'/etc/systemd/system/service.d/*'`: on the clean guests (BaseOS and
AppStream of each release) and again after the drift run with EPEL
enabled (EPEL 9 and `epel-cisco-openh264` on RHEL 9, EPEL 10 on RHEL 10).
Every search printed nothing. Neither clean guest has the directory
under `/etc` or `/usr/lib`. For scale, the wider pattern
`/etc/systemd/system/*.d/*` does match per-unit drop-ins in `cloud-init`
and `ipa-server-common` (RHEL 9) and `ipa-server-common`, `php-fpm` and
`php8.4-fpm` (RHEL 10), which are not type-wide.

**A local service with no paired timer (observation 1).** Both scan
tarballs were built unmodified, with `--layers=true --network=host` under
the proxy workaround and the COPY-source check clean.

- `main`: the `Service Enablement` block comes before every `COPY` of
  `/etc` and names `driftify-also-main.service`, whose file is only in
  the config tree. The build stops there on both releases: `Failed to
  enable unit, unit driftify-also-main.service does not exist.` (RHEL 9)
  and `Failed to enable unit: Unit driftify-also-main.service does not
  exist` (RHEL 10), exit status 1.
- Branch: `# === Systemd Unit State ===` follows `COPY config/etc/ /etc/`,
  and both builds passed (761 s on RHEL 9, 539 s on RHEL 10). The local
  units it enables (`driftify-also-member.service`, `ci@site.service`)
  are in the image by then. `driftify-also-main.service` itself is an
  `Also=` advisory, as in the standard run.

**The libvirt advisory against the host (observation 5).** On both hosts
`virtnetworkd.service` is `enabled` with
`multi-user.target.wants/virtnetworkd.service`, and the three sockets are
`disabled`, with no `virtnetworkd*` link in `sockets.target.wants`. The
scan carries a `disable` row for each socket (each against an `enable`
preset) and makes the service an advisory naming all three sockets as
`not enabled there`, with the lines `enable -- 'virtnetworkd.service'`
then `disable --` for each socket. The `cups.service` and
`iscsid.service` advisories have the same form for one socket each. Built
from the branch image as it is, `virtnetworkd.service` and
`iscsid.service` read `disabled`. With the three advisories' eight lines
appended, in their order, every unit reads as on the host, and the
`.wants` directories hold the same `virtnetworkd`, `cups` and `iscsid`
links as the host's. The first `disable` of a socket removes all three
socket links, through the sockets' own `Also=`, and the two after it
print nothing. On both releases `cups.service` was already `enabled`, and
`cups.socket` `disabled`, without the lines: `cups.service` has an
`enable` preset, the package install enabled it, and the socket's own
`disable` row is carried. That advisory is the owner check of § 7.4; its
lines are redundant here and harmless.

**The booted image (observations 2 and 4).** The branch image, with one
layer added for the probe (`/etc/ssh/sshd_config.d/00-a-probe.conf`
allowing root key login, and a probe unit), installed with `bootc
install to-existing-root` (deployed `/etc/machine-id` size 0 on both)
and booted. Same on both releases, read over root ssh:

- The full shadow: `sshd.service` `FragmentPath=/etc/systemd/system/sshd.service`,
  `ExecStart` with the shadow's `-o LogLevel=VERBOSE`, `active`.
- `ci@site.service`: `enabled`, `active`, `FragmentPath` the `/etc`
  template, and its journal shows `greeting = hello` read from
  `/etc/ci/site.conf`. `getty@tty2.service` is `active` too.
- `wg-quick@wg0.service`: `disabled`, `inactive`.
- `virtnetworkd.service` and `iscsid.service` `disabled`, their sockets
  `disabled`, as in the build above without the advisory lines.
- First boot logged `First Boot Complete was skipped`, as in R3.
- `is-system-running` read `degraded`. The failed units are drift content
  the export does not supply, not unit state: `nginx.service` (`Unable to
  locate executable '/usr/local/bin/notify-deploy.sh'`, which the
  kitchen-sink drop-in names in `ExecStartPost=`), `sssd.service`, the
  quadlet units `webapp.service` and `dev-tools.service` (image pulls
  from registries the guest cannot reach), and on RHEL 10
  `audit-rules.service`.

**Every row, classified (R4, kitchen-sink).** No row is unexplained.

| Row | RHEL 9 | RHEL 10 | Reason |
|---|---|---|---|
| `tmp.mount` masked | FIXME, not carried | same | driftify minimal; § 10.3 |
| `bluetooth`, `kdump` masked | `mask` | same | driftify |
| `httpd`, `nginx`, `driftify-also-member`, `myapp-report.timer`, `getty@tty2` enabled | `enable` | same | driftify |
| `ci@site` enabled | `enable` | same | planted, configuration staged |
| `wg-quick@wg0` enabled | `# Omitted:` redacted | same | driftify; § 10.8 |
| `driftify-also-main` enabled (local, `Also=`) | advisory, install file | same | § 17: a local unit with `Also=` is never carried |
| `virtnetworkd`, `iscsid` enabled, `Also=` sockets off | advisory | same | driftify pairs; rule 7 |
| `cups.service` enabled at its `enable` preset, `cups.socket` off | advisory (owner check) | same | driftify pair; § 7.4 |
| `cups.socket`, `iscsid.socket`, three `virtnetworkd` sockets disabled | `disable` | same | driftify pairs, against `enable` presets |
| `cockpit.socket` | `enable` | `disable` | driftify, against preset |
| `NetworkManager-wait-online`, `multipathd.socket`, `iscsi-starter` enabled against `disable` | `enable` | no row: `NetworkManager-wait-online` and `iscsi-starter` at an `enable` preset, `multipathd.socket` `static` | the known `Also=` class: `iscsi-starter` is the only `Also=` of `iscsi.service` (preset `enable`, `indirect` on the host) |
| `driftify-static` hand-made link | `add-wants` advisory | same | driftify; `StaticUnit` |
| `driftify-upheld` | n/a (RHEL 9 makes no `.upholds` link) | link advisory and `UndeterminedInstall` | driftify; § 7.3 |
| default target | `set-default -- 'graphical.target'` | same | driftify |
| `remote-cryptsetup.target` disabled against `enable` | inventory, no row | at preset | stock-state constant |

**How often the link warnings fire.** Every warning with a link `cause`,
per host and run. Both hosts gave the same counts in every run.

| Run | `masked` | `template` | `instance_filled` | `not_read`, `refused`, `alias`, `dangling` |
|---|---|---|---|---|
| stock | 0 | 0 | 0 | 0 |
| stock plus the template-link plants | 0 | 1 (planted) | 2 (planted) | 0 |
| standard (R1) | 2 | 0 | 0 | 0 |
| kitchen-sink | 2 | 0 | 0 | 0 |
| kitchen-sink plus the hand plants below | 2 | 0 | 0 | 0 |

The two `masked` links are `/etc/systemd/system/dbus-org.bluez.service`
(the alias) and `bluetooth.target.wants/bluetooth.service`, both of the
masked `bluetooth.service`: expected, and true, since a masked unit
starts from neither. The planted ones are in
[§ a link to a template name starts an instance](#measured-2026-11-16-a-link-to-a-template-name-starts-an-instance):
the `instance_filled` text holds, and the `template` text does not. No
run produced a `not_read`, `refused`, `alias` or `dangling` warning.

### Measured, 2026-11-16: what an instance reads, systemd against the scan

On each kitchen-sink guest of the section above, after its scans and
builds, more cases were planted by hand, `daemon-reload` was run, each
instance was enabled, `systemctl show` was read for every one, and the
branch build scanned again. Every result below is the same on RHEL 9.8
and RHEL 10.2.

**Shipped templates.** `wireguard-tools`, `389-ds-base` (AppStream) and
`openvpn` (EPEL) installed on both: `wireguard-tools-1.0.20210914-3.el9`,
`389-ds-base-2.9.0-5.el9_9`, `openvpn-2.5.11-2.el9`;
`wireguard-tools-1.0.20250521-1.el10`, `389-ds-base-3.3.0-5.el10_3`,
`openvpn-2.7.9-1.el10_3`. Instances `openvpn-client@c1`,
`openvpn-server@s1` and `dirsrv@example`, each with a small unowned file
where the unit reads it (`/etc/openvpn/client/c1.conf`,
`/etc/openvpn/server/s1.conf`, `/etc/dirsrv/slapd-example/dse.ldif`) and
`/var/lib/dirsrv/slapd-example/marker`.

| Instance | What the unit reads (`systemctl show`) | `required_config` | `data_paths` | Rendered |
|---|---|---|---|---|
| `wg-quick@wg0` | `wg-quick up wg0` | `/etc/wireguard/wg0.conf` | none | `# Omitted:` redacted value |
| `openvpn-client@c1` | `--config c1.conf` in `WorkingDirectory=/etc/openvpn/client` | `/etc/openvpn/client/c1.conf` | none | `enable` |
| `openvpn-server@s1` | `--status /run/openvpn-server/status-s1.log ... --config s1.conf` in `WorkingDirectory=/etc/openvpn/server` | **no row** | **no row** | **nothing** |
| `dirsrv@example` | `ns-slapd -D /etc/dirsrv/slapd-example`, `ExecStartPre=` on `.../dse.ldif`, `EnvironmentFile=-/etc/sysconfig/dirsrv-example` | `/etc/dirsrv/slapd-example`, `/etc/dirsrv/slapd-example/dse.ldif` | `/var/lib/dirsrv/slapd-example` | `enable`, and the data advisory |

(Each `required_config` also held the type-wide plant below, as systemd
did.)

**`openvpn-server@` is never carried.** The shipped unit on both
releases has `ExecStart=/usr/sbin/openvpn --status
%t/openvpn-server/status-%i.log ...`. The reader expands only `%i`, `%I`,
`%p`, `%N` and `%%` (`specifiers.rs`), so the operand holding `%t` and
`%i` is uninterpretable, and the instance gets no state change. The scan
says so only as a snapshot warning: `unit openvpn-server@s1.service has
state 'enabled' - its ExecStart= setting in
/usr/lib/systemd/system/openvpn-server@.service (line 13) names a path
for the instance that inspectah cannot read as systemd does, so what
the instance reads is unknown and its enable is not carried`. The
Containerfile names the unit nowhere. systemd expands `%t` to `/run`.
Build behavior, re-measured at `49027f6e` on both releases: the reader
expands `%t` and the system manager's other fixed directory specifiers,
so the instance's `required_config` is the fixed table's
`/etc/openvpn/server/<i>.conf`, its enable is carried when that file is
staged, and it is omitted when the file is excluded. See
[§ the instance fixes](#measured-2026-11-16-the-instance-fixes-at-49027f6e).

**`dirsrv@` names its directory.** The derivation finds both the
directory and `dse.ldif` from the unit's own lines, and the fixed table
adds the data path. Rule 6 passed with the directory holding one staged
unowned file. The `-` prefixed `EnvironmentFile=` is left out, as
systemd treats it as optional. A real instance directory holds more
(certificate databases, a PIN file), which this run did not plant.

**Reader cases.** Each template is a `Type=oneshot` unit under `/etc` with
`WantedBy=multi-user.target`.

| Case | systemd (`systemctl show`, journal) | Scan | Rendered |
|---|---|---|---|
| `ExecStart=/usr/bin/true --config "/etc/w x/%i.conf"` | argv `--config /etc/w x/a.conf` | `/etc/w x/a.conf` | `enable` (file planted) |
| `/etc/systemd/system/service.d/50-rq-env.conf`: `EnvironmentFile=/etc/rqenv/%i.env` | every service gets it; `rt@b`: `/etc/rqenv/b.env` | `/etc/rqenv/b.env`, and on every enabled instance | `enable` (files planted) |
| `w-.service.d/50-wq.conf` for `w-q@a`: `EnvironmentFile=/etc/wq/%i.env` | `/etc/wq/a.env` | `/etc/wq/a.env` | `enable` |
| `rr@`: `EnvironmentFile=/etc/rr/%i.env`, then `rr@.service.d/10-reset.conf`: `EnvironmentFile=` | `/etc/rr/a.env` gone | gone; `10-reset.conf` in `install_drop_ins` | `enable` |
| `rs@`: the same value, then `[Unit] EnvironmentFile=` in a drop-in | `Unknown key ... in section [Unit], ignoring`; `/etc/rs/a.env` kept | kept | `# Omitted:` not in the export (file absent) |
| `rw@`: `[Unit] EnvironmentFile=/etc/rw/%i.env` | `Unknown key ...`, ignoring; nothing added | `/etc/rw/a.env` added | `# Omitted:` not in the export |
| `rl@`: `WorkingDirectory=/etc/rl/%i`, then `WorkingDirectory=-/` + 2048 `./` + `srv` | `Failed to resolve unit specifiers in working directory path ...`; stays `/etc/rl/site` | `/etc/rl/site` kept | `# Omitted:` not in the export |
| `rlc@`: the same, then `WorkingDirectory=-/srv/t` | `!/srv/t` | cleared; drop-in in `install_drop_ins` | `enable` |

Only `rw@` differs from systemd: an assignment systemd ignores still
adds its path, as built on purpose, which omits an enable systemd would
start without the file. The journal line wording differs by release (RHEL
9: `Unknown key name 'EnvironmentFile' in section 'Unit', ignoring.`).

**Instance timers.** `/etc/systemd/system/tt@.timer` with
`OnCalendar=*-*-* 04:00:00`, `tt@.service` and `tu@.service`, and
`tt@.timer.d/.hidden.conf` holding `[Timer]` `Unit=tu@%i.service`.
`tt@one.timer` and `tt@two.timer` enabled. systemd ignores the hidden
file: `Triggers=tt@one.service`, `DropInPaths=` empty. The scan records
the same triggers, `tt@one.service` and `tt@two.service`, and both
instances get `enable` rows. The hidden file is in `units.drop_ins`, and
in `config.files` as inventory. Refine's scheduled section has three rows
with distinct ids: `timer:etc/systemd/system/tt@.timer` (the template,
titled `tt@`), `timer-instance:["etc/systemd/system/tt@.timer","tt@one"]`
and `timer-instance:["etc/systemd/system/tt@.timer","tt@two"]`. Each
instance's `searchable_text` starts with its own name, so a search for
`tt@two` finds one scheduled row; `tt@` finds all three. The description
and command are not expanded per instance (`instance timer %i`,
`/usr/bin/echo tt %i`).

### Measured, 2026-11-16: the instance fixes at `49027f6e`

Part B of the branch-tip runs. Branch build `49027f6e` (`inspectah
version` printed `commit 49027f6e` on each guest), RHEL 9.8 (systemd
252-67.el9_8.6) and RHEL 10.2 (systemd 257-23.el10_2.2), both aarch64,
each reverted to its clean snapshot. No drift run. The plants, as root:
EPEL from `epel-release-latest-<major>`, `dnf install openvpn`
(`openvpn-2.5.11-2.el9`, `openvpn-2.7.9-1.el10_3`), an unowned
`/etc/openvpn/server/s1.conf`, `systemctl enable openvpn-server@s1.service`;
the template links below; `systemctl enable podman.socket`, `disable
irqbalance.service` and `mask kdump.service` for the R3 image; and the
timers of the next section. Scanned as root in 62 s and 18 s.

**`openvpn-server@s1` is carried, and omitted when its file is
excluded.** The shipped `/usr/lib/systemd/system/openvpn-server@.service`
is byte-identical to the test fixtures `OPENVPN_SERVER_EL9` (908 bytes)
and `OPENVPN_SERVER_EL10` (847 bytes) in `crates/cli/tests/units_scan_test.rs`,
which were built from upstream sources. On both hosts:

- the row has `required_config: ["/etc/openvpn/server/s1.conf"]` and no
  `data_paths`, and no warning names the unit;
- the scan Containerfile lists `'openvpn-server@s1.service'` in its
  `enable` line, the build printed `Created symlink
  .../multi-user.target.wants/openvpn-server@s1.service →
  /usr/lib/systemd/system/openvpn-server@.service.`, and the image reads
  `enabled`;
- in refine, `SetInclude` with `{"kind":"Config","key":{"path":"/etc/openvpn/server/s1.conf"}}`
  set to false, then an export (HTTP 200): the Containerfile has `#
  Omitted: openvpn-server@s1.service (its configuration
  /etc/openvpn/server/s1.conf is excluded from the export)`, no
  `systemctl` line names the unit, and `config/etc/openvpn/server` is not
  in the export. `x-export-warnings` held only the not-carried notice.

**A template link under a plain parent names the instance systemd
starts.** The scan's warning, cause `template`, with `starts` on the link:

```
link /etc/systemd/system/multi-user.target.wants/tl-bar@.service (tl-bar@.service, starts tl-bar@multi-user.service) is not reported or carried: its unit is a template, and systemd fills in the parent's name without its type as the instance and starts that instance with the parent
```

After a reboot, `tl-bar@multi-user.service` was `active (exited)` and the
journal had `tl-bar-started multi-user`, on both releases.

**Template links under an alias, a masked and a missing parent.** The same
`tl-bar@.service`, linked from three more `.wants` directories.
`tlw.target` (enabled) has `Wants=tlm.target tln.target`, so the boot asks
for all three parents. Same on both releases:

| Parent | `systemctl show -p Wants` after `daemon-reload` | After a reboot | Scan |
|---|---|---|---|
| `tla.target`, the `Alias=` link of an enabled `tlr.target` | `tlr.target` (and `tla.target`, the same unit) wants `tl-bar@tlr.service` | `tl-bar@tlr.service` ran | `instance_filled` |
| `tlm.target -> /dev/null` | `tlm.target` (`masked`) wants `tl-bar@tlm.service` | `tl-bar@tlm.service` loaded, never started | `instance_filled`; `mask -- 'tlm.target'` rendered |
| `tln.target`, no unit file | `not-found`, no wants | nothing started | `instance_filled` |

So an alias parent fills in the unit's own name, not the alias's. A
masked parent names an instance and never starts it. A parent with no
unit file reads no `.wants` link at all. The journal's `has different
name` line appears for the plain, alias and masked parents, not for the
missing one. The `instance_filled` text claims nothing about the effect,
so it holds for all three.

### Measured, 2026-11-16: R5's open items

Same guests and day as the section above. Each case ran in one of two
places:

- `podman run --rm` of `rhel-bootc:9.8` and `:10.2`, with no manager, as
  in a `RUN` step: the drop-in order, the four directories above `/etc`,
  `%I` in `[Install]`, the preset cases, the resets, the additive
  sequence, the preset file search and the scriptlets;
- the package-mode guest, with systemd as PID 1: the four directories
  above `/etc` again, with `systemctl set-property`, the timer, and
  `systemd-cryptsetup@`.

Every result is the same on both releases unless a line names one.

**The instance's `.d` wins over its template's, in both placements.**
`enable g2@x.service`, the template under `/usr/lib` with no `[Install]`,
one file of the same name, `50-g2.conf`, in each directory:

| `g2@x.service.d/` | `g2@.service.d/` | Link |
|---|---|---|
| `/etc`, no `[Install]` | vendor, `WantedBy=multi-user.target` | none, "no installation config" |
| vendor, no `[Install]` | `/etc`, `WantedBy=multi-user.target` | none |
| `/etc`, `WantedBy=graphical.target` | vendor, `WantedBy=multi-user.target` | `graphical.target.wants` only |
| vendor, `WantedBy=graphical.target` | `/etc`, `WantedBy=multi-user.target` | `graphical.target.wants` only |
| none | vendor or `/etc`, `WantedBy=multi-user.target` | `multi-user.target.wants` |

**A drop-in above `/etc` hides a same-named one below it.** The hiding
file is `50-CPUWeight.conf` holding `[Service]` `CPUWeight=200`, the name
`systemctl set-property ... CPUWeight=` gives its file. The hidden file,
of the same name, holds `WantedBy=multi-user.target`.

| Hidden file | Hiding file | In the image | On the host |
|---|---|---|---|
| the unit's `.d` under `/etc` | the unit's `.d` | no link, each of the four directories | no link, each of the four |
| the unit's `.d` under `/usr/lib` | the unit's `.d` | no link, each of the four | no link, each of the four |
| the template's `.d` under `/etc` | the instance's `.d` | no link, each of the four | no link, each of the four |
| the template's `.d` under `/usr/lib` | the instance's `.d` | no link, each of the four | not run |
| the instance's `.d` under `/etc` | the template's `.d` | **linked**, each of the four | not run |
| any of these | removed (the image without the hiding file) | linked | linked |

On the host, `set-property` wrote the hiding file to
`/etc/systemd/system.control/<unit>.d/` and, with `--runtime`, to
`/run/systemd/system.control/<unit>.d/`, for an instance under its own
name (`mc1@x.service.d`). The other two directories were planted by hand.
The manager hides the same way: `DropInPaths` listed only the control
file. The last table row is the order § 7.2 reads from source: every
directory of the instance's name before any of its template's, then the
root. `systemctl revert` removed the control files for the controls.

**`/run/systemd/generator.early` does not keep a hand-placed file.** An
online `systemctl enable` reloads the manager (one `Reloading.` journal
line per call), and a reload re-runs the generators, which replaces that
directory: it was gone after the re-test. In the first host run, the
vendor case and the template case in `generator.early` linked. Re-run with
each file written just before its own `enable`, online and with
`SYSTEMD_OFFLINE=1`, nothing linked on either release. Inferred, not
measured: the first run's links came from the reload of the previous
case's `enable` removing the next case's file.

**`%I` in `[Install]` fails `enable`, after the values before it.** On
`pi@a\x2db.service`:

| `[Install]` | `enable` | Links |
|---|---|---|
| `WantedBy=pi-%I.target` | `Failed to enable unit, invalid specifier in "pi-%I.target".` (RHEL 10: `Failed to enable unit: Invalid specifier in unit pi-%I.target`), exit 1 | none |
| `WantedBy=multi-user.target pk-%I.target` | the same error, exit 1 | `multi-user.target.wants` |
| `Alias=pl-%I@.service`, `WantedBy=multi-user.target` | the same error for the alias, exit 1 | `multi-user.target.wants` |
| `WantedBy=pj-%i.target` (control) | exit 0 | `pj-a\x2db.target.wants/pj@a\x2db.service` |

So `enable` does not skip `%I`: it fails the `RUN` step, with any link it
made before the value. § 7.2 declines the value, so no `enable` is
rendered for such a unit.

**A preset line starting with `;` is a comment, and a drop-in whose name
starts with `.` is not read.** A preset file holding `;enable psemi.service`,
`xenable pxv.service`, `#enable phash.service` and `enable ppos.service`:
`systemctl preset` printed `Couldn't parse line 'xenable pxv.service'.
Ignoring.` and nothing for the other lines, linked `ppos` only, and
`list-unit-files` read `psemi.service disabled disabled`. A
`<unit>.d/.hidden.conf` holding `WantedBy=multi-user.target`, under `/etc`
or under `/usr/lib`: "no installation config", no link. The same file
named `hidden.conf` linked the unit.

**For an instance with its own unit file, a template rule does not count
and later rules decide.** Units `t@three.service` (and `t@.service`, but
for the last row) under `/usr/lib`, each with
`WantedBy=multi-user.target`, a preset file ending in `disable *`, then
`systemctl preset t@three.service`:

| Rules before `disable *` | Link |
|---|---|
| `enable t@.service two`, `enable t@three.service` | linked |
| `enable t@.service`, `enable t@three.service` | linked |
| `disable t@.service`, `enable t@three.service` | linked |
| `enable t@three.service` (control) | linked |
| `enable t@.service two`, `enable t@three.service`, no `t@.service` file | linked |

**An empty `RequiredBy=` resets, as `WantedBy=` does. An empty `UpheldBy=`
resets on RHEL 10.** Unit under `/usr/lib`, drop-in under `/etc`:

| Unit `[Install]` | `/etc` drop-in | `enable` | `is-enabled` |
|---|---|---|---|
| `RequiredBy=multi-user.target` | `RequiredBy=` | "no installation config", exit 0, no link | `static` |
| the same | `RequiredBy=` then `RequiredBy=graphical.target` | `graphical.target.requires` only | `enabled` |
| `RequiredBy=multi-user.target` then `RequiredBy=`, both in the unit | none | no link | `static` |
| `RequiredBy=multi-user.target` | none (control) | `multi-user.target.requires` | `enabled` |
| `UpheldBy=multi-user.target`, RHEL 10 | `UpheldBy=` | no link | `static` |
| the same, RHEL 10 | `UpheldBy=` then `UpheldBy=graphical.target` | `graphical.target.upholds` only | `enabled` |

RHEL 9 prints `Unknown key name 'UpheldBy' in section 'Install',
ignoring.` for every such line, links nothing and reads `static`. § 7.2
declined the `RequiredBy=` reset as `Undetermined(RequiredByReset)`; § 17
names this measurement as one that moves the reader to follow it. The
build after this run follows it: the `[Install]` reader resets
`RequiredBy=` as it resets `WantedBy=`, and `RequiredByReset` is gone.

**The additive sequence leaves an existing alias link alone.** In a fresh
container of each base, for `bluetooth.service` (`WantedBy=bluetooth.target`,
`Alias=dbus-org.bluez.service`), `NetworkManager-dispatcher.service`
(`Alias=` only) and `NetworkManager.service` (whose alias link belongs to
its `Also=` member): an `/etc` drop-in holding `WantedBy=extra.target`, or
a full shadow with that line added, then `systemctl enable <unit>`. Every
case exited 0 and made exactly one new link,
`extra.target.wants/<unit>`, to the `/usr/lib` file for the drop-in and to
the `/etc` file for the shadow. Every existing link, the alias links
included (`dbus-org.bluez.service -> /usr/lib/systemd/system/bluetooth.service`),
kept its target and its `1970-01-01` mtime from the base, under the
shadow too.

**No stock preset file has a list-form line.** Searched in both bases and
on both guests with `^\s*(enable|disable)\s+\S+@\S*\s+\S`: no match. The
only lines naming an `@` unit are `90-systemd.preset:18: enable
getty@.service` (all four) and `90-default.preset:9: enable
getty@tty1.service` (RHEL 9 base and guest only).

**What package scriptlets pass to `systemctl preset`.** Every package
owning a file named `*@*` under `/usr/lib/systemd/system` or
`/usr/lib/systemd/user` in each base (30 paths on RHEL 9, 42 on RHEL 10;
every one a template or a drop-in directory, no concrete instance file),
read with `rpm -q --scripts`. `systemd-update-helper install-system-units`
runs `systemctl --no-reload preset "$@"`.

| Package | Names passed to `install-system-units` |
|---|---|
| `mdadm` | `mdmonitor.service`, `raid-check.timer` |
| `nvme-cli` | RHEL 9: none (the scriptlet runs `systemctl enable nvmefc-boot-connections`). RHEL 10: `nvmefc-boot-connections.service`, `nvmf-autoconnect.service`, **`nvmf-connect@.service`**, `nvmf-connect-nbft.service` |
| `openssh-server` | `sshd.service`, `sshd.socket` |
| `ostree` | `ostree-remount.service` |
| `podman` | none (RHEL 9 has `systemctl disable` of `podman.service` and `podman.socket`) |
| `systemd` | none; on first install its `%post` runs `systemctl preset-all` and `systemctl --global preset-all` |
| `systemd-udev` | the udev units, `systemd-boot-update.service`, `systemd-pstore.service`, and on RHEL 10 `remote-cryptsetup.target` |
| `zram-generator` | none |
| `yggdrasil` (RHEL 10) | `yggdrasil.service`, system and user |

So one scriptlet presets a template by its template name, none presets an
instance by name, and `systemd`'s own first install presets everything.

**`systemd-cryptsetup@` lives in the generator directory only.** Neither
guest has an installer-encrypted volume, so one was planted: a 64 MiB
LUKS2 file under `/var/tmp`, a key file, and a line in `/etc/crypttab`,
then `daemon-reload`. The generator wrote
`/run/systemd/generator/systemd-cryptsetup@r5c.service` and two links,
`cryptsetup.target.requires/` and `dev-mapper-r5c.device.requires/`, both
in `/run/systemd/generator`. Nothing under `/etc/systemd` or
`/usr/lib/systemd/system` names it. `UnitFileState=generated`,
`is-enabled` and `list-unit-files` read `generated`, and a start opened
`/dev/mapper/r5c`. Like `systemd-fsck@`, the instance has no link a scan
reads. The plant was removed afterwards.

**A timer's `Unit=` holding `%I` is dropped by systemd, and the scan
expands it.** On the host, `/etc/systemd/system/ti@.timer` with
`Unit=tiu@%I.service`, `tj@.timer` with `Unit=tju@%i.service`, both
`tiu@.service` and `tju@.service` present, each instance enabled and
started:

| Instance | systemd | Scan `trigger.unit` |
|---|---|---|
| `ti@a\x2db.timer` | `Failed to resolve unit specifiers in tiu@%I.service, ignoring: Invalid slot`; `Triggers=ti@a\x2db.service`; `Refusing to start, unit ti@a\x2db.service to trigger not loaded.` | `tiu@a-b.service` |
| `ti@plain.timer` | the same error; `Triggers=ti@plain.service`; refused | `tiu@plain.service` |
| `tj@a\x2db.timer` | `Triggers=tju@a\x2db.service`, `active` | `tju@a\x2db.service` |

So systemd ignores the assignment, with or without an escape in the
instance, and the timer falls back to its same-named service. Started by
hand, `tiu@a-b.service` ran, so the unit exists and no timer reaches it.
The scan renders `enable` for both `ti@` instances, which matches the
host, where they are enabled and never fire. The build after this run
ignores such an assignment, as systemd does, so the recorded trigger is
the same-named service (unit-tested, not re-run on the guests).

### Measured, 2026-11-16: an image-builder disk, read before boot

Part of run R3. The scan tarball of the section above, built unmodified on
each guest (`podman build --layers=true --network=host`, COPY-source
check clean, 264 s on RHEL 9 and 163 s on RHEL 10), renders `enable` for
`podman.socket`, `disable -- 'irqbalance.service'` and `mask --
'kdump.service'`. The image's `/etc/machine-id` is 0 bytes. The lint
warnings were `nonempty-run-tmp`, `var-tmpfiles`, `sysusers` (new here,
not investigated) and on RHEL 10 `nonempty-boot`.

**The image-builder deploys a zero-length machine-id.** On each guest:

```
sudo podman run --rm --privileged --pull=never --security-opt label=type:unconfined_t \
  -v /var/lib/containers/storage:/var/lib/containers/storage -v ./bib-out:/output \
  registry.redhat.io/rhel<major>/bootc-image-builder:latest --type raw --rootfs xfs localhost/r3probe:latest
```

The builder images carried `version` labels `9.9` and `10.3`. Each run
took about a minute and wrote a 10 GiB sparse `disk.raw` (2.1 and 2.9 GiB
used) with three partitions: `EFI-SYSTEM` (vfat), `boot` and `root` (xfs).
Loop-mounted read-only (`losetup -P -r`, `mount -o ro,norecovery`):

- `ostree/deploy/default/deploy/<checksum>.0/etc/machine-id`: **0 bytes**,
  on both releases;
- the deployment's `/etc`: `sockets.target.wants/podman.socket`, no
  `multi-user.target.wants/irqbalance.service`, `kdump.service ->
  /dev/null` with the base's own `multi-user.target.wants/kdump.service`
  still there, and `default.target -> multi-user.target`;
- the boot entry's options: `root=UUID=... rw boot=UUID=... console=tty0
  console=ttyS0 ostree=...`, no `systemd.firstboot` or other first-boot
  argument.

**Not booted.** Booting the disk needs a VM that has it as a disk: a new
VM, or a second disk on `rhel9` or `rhel10`, which are VM configuration
changes beyond the start, stop and revert these guests allow, or nested
virtualization, which is off on both (`prlctl list -i`: `Nested
virtualization: off`; no `/dev/kvm` in either guest). So this route's
first-boot journal line and booted unit states are unmeasured.

**The installer routes were not run.**

- The installer ISO route needs the guest to boot that ISO with a
  separate disk to install to. Each guest has one disk, and attaching an
  ISO is a VM configuration change. The image-builder ISO was not built.
- A plain `ostreecontainer` kickstart needs boot media (`rhel9`'s
  `cdrom0` holds `rhel-9.8-aarch64-boot.iso`, connected; `rhel10`'s holds
  the 10.2 boot ISO, disconnected), a way to hand the installer the
  kickstart (a kernel argument typed at the console, or an `OEMDRV`
  volume), and a registry the installer can pull the probe image from.
  No registry runs on the test network.

**A layer that reinstalls `systemd` writes a machine-id.** From each
base, `RUN dnf -y reinstall systemd` (`252-67.el9_8.6`,
`257-23.el10_2.2`) in `podman build`: `/etc/machine-id` was 0 bytes
before the step and 33 bytes after it, holding a fresh ID, on both
releases. RHEL 10's `systemd` `%post` runs `systemd-machine-id-setup`
before its first-install check (read from `rpm -q --scripts`). Inferred,
not measured: an upgrade of `systemd` in a layer does the same, and the
image then ships one ID to every host deployed from it, with no first
boot.

### Measured, 2026-11-19: `Upholds=` and the `.upholds/` directory

No inspectah build was involved. On `rhel9` (RHEL 9.8, `systemd 252
(252-67.el9_8.6)`) and `rhel10` (RHEL 10.2, `systemd 257
(257-23.el10_2.2-gbb93cb8)`), both aarch64, each reverted to its clean
snapshot. Probe: `/etc/systemd/system/upprobe.service` with
`ExecStart=/usr/bin/sleep infinity` and no `[Install]`. Each form was
added, then `daemon-reload`, and read with `systemctl show -p Upholds
multi-user.target`, `show -p UpheldBy upprobe.service`, `is-active` and
the unit's journal, then after `systemctl kill -s KILL` and after
`systemctl stop`.

| Form | RHEL 9 (252) | RHEL 10 (257) |
|---|---|---|
| `Upholds=upprobe.service` in `/etc/systemd/system/multi-user.target.d/*.conf` | honoured: `Upholds=` and `UpheldBy=` set, started on `daemon-reload`, restarted after `kill -s KILL` and after `stop` | the same |
| link in `/etc/systemd/system/multi-user.target.upholds/` | ignored: `Upholds=` empty, not started; killed it stays `failed` | honoured, as the drop-in |

So a drop-in `Upholds=` is the form that works on both releases, and an
advisory that tells the reader to add one needs no release caveat. A
RHEL 9 source host's `.upholds/` link, like its `UpheldBy=` (§ 2026-11-13
above), did nothing there. A first pass that stopped the probe before
removing the drop-in left it running, because the drop-in restarted it:
remove the configuration and `daemon-reload` before `stop` when cleaning
up an upheld unit.

`systemctl enable` on 252 makes no `.upholds` link either: read from
upstream source, not measured. v252's `src/shared/install.c` parses only
`Alias=`, `WantedBy=`, `RequiredBy=`, `DefaultInstance=` and `Also=` in
`[Install]`, so it skips `UpheldBy=`; v254 added the `UpheldBy=` key and
the `.upholds/` directory together (its NEWS lists both in one item). The
RHEL 9 measurement above, the directory ignored, is consistent with no
downstream backport. Advice text about an `UpheldBy=` unit therefore names
systemd 254 rather than claiming `enable` makes the link everywhere.

### Measured, 2026-11-21: authselect in the base images

No inspectah build was involved. On `rhel9` and `rhel10`, in throwaway
containers and `podman build` from `rhel-bootc:9.8` and `:10.2`
(`--pull=never --network=host --layers=false`, proxy variables unset),
nothing changed on the hosts. The full table, the custom-profile builds
and the bytes the tests use are in
[ghost-config-files](ghost-config-files.md#measured-in-rhel-bootc-98-and-102-2026-11-21).
What a later run needs to know:

- **authselect 1.5.2 (RHEL 10) passes a content edit.** A line appended
  to `/etc/authselect/system-auth`, mode kept, leaves `authselect check`
  at exit 0; 1.2.6 (RHEL 9) exits 3 and names the file. Compare with
  `authselect test --<file> <profile> <features>` instead.
- **`RUN authselect select sssd with-faillock with-mkhomedir --force`
  builds on both**, `authselect check` passes afterwards, and `bootc
  container lint` ends with one warning, `var-tmpfiles`. Adding
  `--nobackup` breaks RHEL 9 (`Directory [/var/lib/authselect] does not
  exist`).
- **`sed -i` through `/etc/nsswitch.conf` replaces the link** with a
  regular file, so it tests a replaced link, not a content edit. Append
  with `printf ... >>` to keep the file and its mode.
- **The ghost query's full output** (`rpm -qa` with `%{FILENAMES:shescape}`)
  was 118,684 records on RHEL 9.8 and 124,732 on RHEL 10.2, with no
  quote or control character in any path.

### Measured, 2026-11-21: every ghost file, and the ghost branch's scope

On `rhel9` and `rhel10` after a driftify kitchen-sink run, read-only: the
ghost query, `FILEMODES` and `stat` over every `%ghost` path under
`/etc`, then a scan as root at `1a4172b1`. Every ghost file is classified
in [ghost-config-files](ghost-config-files.md#every-ghost-file-on-the-test-hosts-classified).
What a later run needs to know:

- **`/etc/fstab` and `redhat.repo` are ghosts on both releases**, of
  `setup` and `subscription-manager`. `redhat.repo` was 272,787 bytes on
  RHEL 9.8, over the config read limit. Both are now left to their
  sections; the scans carried neither and the config section was
  complete on both hosts.
- **RHEL 10.2 ghosts the files whose defaults moved to `/usr/lib`**
  (`/etc/systemd/*.conf`, `/etc/udev/udev.conf`, `/etc/containers/*.conf`)
  and `/etc/chrony.keys`. None existed on the test hosts, so a real
  withheld key file was not observed; a plant would change the host.
- **The kitchen-sink profile plants text files at `/etc/krb5.keytab` and
  `/etc/krb5.keytab.ad`.** They are unowned, so the unowned walk, which
  applies no machine-state rule yet, collects them and both scans staged
  them under `config/etc/`. That is the machine-state class's case, not
  the ghost branch's.
- **Download an RPM to read its file flags** when the package is not
  installed: `dnf download <pkg>` under the proxy workaround, then
  `rpm -qp --queryformat '[%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES}\n]'`.
  Remove the files by literal path: the agent harness refuses an `rm`
  whose target is a shell variable.

### Measured, 2026-11-26: carried-file ownership builds

Task 20 of the carried-file ownership plan, at `7aee19ca`, on `rhel9` and
`rhel10`, each reverted before every case group. The facts the export
relies on are in
[carried-file-ownership](carried-file-ownership.md#measured-on-real-hosts);
what a later run needs to know:

- **The drift is `testdata/real-host/ownership/apply.sh`**, one group per
  scan, run as root from a directory holding it and the two fixture RPMs.
  driftify plants none of these cases. Build the RPMs from
  `testdata/real-host/ownership/rpms/*.spec` with `rpmbuild -bb` in a
  `ubi9` or `ubi10` container (`dnf install rpm-build` works there).
  `apply.sh` copies each one it installs to `/var/cache/dnf/local/packages/`,
  so the export installs it as a repo-less RPM.
- **Scan with `--include-unmanaged`**, or no `/opt` case reaches the export.
- **Switch users to `Image` through refine**:
  `POST /api/local-user-delivery` with `{"delivery":"image"}`, then
  `/api/tarball` with the current generation. The scan always writes
  `provisioning`.
- **A build meant to stop is cheap to examine afterwards.** Run the
  stopped `RUN` body alone in a container of the base
  (`sh /body.sh; echo rc=$?; getent ...`), or build a copy of the
  Containerfile cut just before the stopping step and read that image.
- **Timings:** scans took 19 s to 75 s, and the builds that ran to the
  end 89 s to 237 s, with no drift run.
- **The harness refuses `rm -rf`**, so move a used work directory aside
  on the guest instead of deleting it before a second run.

### Measured, 2026-11-26: carried-file ownership on booted hosts

Task 21 of the carried-file ownership plan, on `rhel9` and `rhel10`,
binary `7aee19ca`. What the booted hosts showed is in
[carried-file-ownership](carried-file-ownership.md#booted-hosts); how
the run was done:

- **Build every image on the package-mode guest first**, then
  `podman save --format oci-archive` the ones the booted host needs to
  a directory on the root filesystem, such as `/t21-images`. After
  `to-existing-root` and a reboot, the old root is mounted at
  `/sysroot`, so `podman load -i /sysroot/t21-images/<name>.oci.tar`
  puts them in the booted host's storage without a registry. The
  booted host's `/var` is new and empty, and root has no registry login
  there, so a `FROM` of a registry image fails; build later images
  `FROM` a loaded or booted local tag.
- **`bootc switch --transport containers-storage localhost/<tag>`, then
  rebuild the same tag and `bootc upgrade`**, works on bootc 1.16.4 and
  is how to test an upgrade without a registry.
- **To reach a host whose `/etc/passwd` lacks an account**, install an
  image without it, `useradd` a throwaway user so `/etc/passwd` is
  locally modified, then switch. `bootc rollback` returns to the earlier
  deployment with its own `/etc` untouched, so one install can serve a
  second switch.
- **Root ssh worked on every boot of both releases** with
  `--root-ssh-authorized-keys` and the guest's usual address, and a
  reboot took about 40 s. Host keys change at install, so use
  `-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null` and
  leave `known_hosts` alone; a revert restores the old keys.
- **Check a directory's metadata on the booted host, never only in the
  image**: the two differ for any directory changed after the layer that
  created it.

### Measured, 2026-11-28: NVMe and iSCSI ids on a booted RHEL 9 host

On `rhel9`, reverted. `rhel-bootc:9.8` pulled (about 10 minutes), a probe
built from it with one added `RUN dnf -y install iscsi-initiator-utils`
(`podman build --pull=never --network=host`), installed with `bootc
install to-existing-root --root-ssh-authorized-keys`, rebooted, read over
root ssh. Drives [machine-state-class](machine-state-class.md#notices).

- **The base bakes one NVMe host id.** `rhel-bootc:9.8` ships
  `/etc/nvme/hostnqn` and `hostid` (unowned, nvme-cli 2.16, libnvme
  1.16.1), written by nvme-cli's `%post` (`nvme gen-hostnqn`, then
  `nvme show-hostnqn` with the prefix cut for `hostid`) when the base
  was composed. The image's `initramfs.img` holds the same two files:
  dracut's `95nvmf` installs them, and adds `rd.nvmf.hostnqn=` and
  `rd.nvmf.hostid=` to the cmdline it generates.
- **Nothing rewrites them on the booted host.** After the reboot both
  files held the base image's values byte for byte (uuid
  `d82239b4-...`), while the guest's DMI `product_uuid` was
  `d574ae6f-...`; `ostree admin config-diff` listed neither, no unit in
  `/usr/lib/systemd/system` writes them (only `nvmf-autoconnect.service`
  names `hostnqn`), and `journalctl -b` had no NVMe id line. Every
  machine built from this base shares one NVMe host identity.
- **Without the files, nvme-cli uses the firmware.** With both moved
  aside, `nvme show-hostnqn` and `nvme gen-hostnqn` each printed
  `nqn.2014-08.org.nvmexpress:uuid:<product_uuid>`. So the provisioning
  step `nvme gen-hostnqn > /etc/nvme/hostnqn` gives each machine its
  firmware-derived NQN. RHEL 10.2 was checked in the image only: no id
  files.
- **The iSCSI initiator name is not baked.** The base ships no
  `iscsi-initiator-utils` and no `/etc/iscsi`. Installing the package in
  the build writes only `iscsid.conf`. On the booted host
  `/etc/iscsi/initiatorname.iscsi` was absent at boot (nothing had
  started iscsid; `iscsi-init.service` is `disabled`), and `systemctl
  start iscsid.service` ran `iscsi-init.service` (iscsid `Requires=` it,
  `ConditionPathExists=!` the name) which wrote a fresh
  `InitiatorName=iqn.1994-05.com.redhat:<random>`.
- The package-mode guest itself has both NVMe files, unowned and equal
  to its DMI uuid, with nvme-cli not installed.

### Measured, 2026-11-28: the ELF walk's magic-number gate

The walk has since stopped running commands: it lists an ELF file by its
magic number alone, as `ELF binary`. The counts below are from before.

On `rhel10` (RHEL 10.2 aarch64), reverted, with `binutils`, `strace` and
`file` installed. Tree: `/usr/share/doc` and `/usr/lib64/python3*` copied
under `/opt/bulk`, `ls` and `tar` copied to `/opt/bulk/bin`, and an empty
`python3 -m venv /opt/venv`: 5,113 regular files under `/opt`, 92 of them
ELF. Binaries `4df6e535` (main) and `9e0fd467` (the gate), each run as:

```
sudo strace -f -qq -e trace=execve -e signal=none -o trace-<b>.txt \
  ./inspectah-<b> scan --inspect-only --yes --include-unmanaged \
  --progress flat -v -o out-<b>
```

| | main | gate |
|---|---|---|
| execve, whole scan | 16,144 | 10,303 |
| `readelf -S` | 2,916 | 96 |
| `file -b` from the ELF walk | 2,820 | 0 |
| Non-RPM step, unstraced | 10.6 s | 0.1 s |
| Whole scan, unstraced, image cached | 40.5 s | 29.9 s |

Both snapshots hold the same 96 `readelf (c/c++)` items, identical in
path, language, linkage, shared libraries and version. The remaining
1,850 `file -b` calls, and the `rpm`, `stat`, `test` and `sha256sum`
calls, come from the `--include-unmanaged` walk, which this gate does
not touch. Three of the 96 items are the venv's `bin/python*` links,
which the walk follows to `/usr/bin/python3`.

Step timings come from piping `--progress flat` through a loop that
prefixes each line with `date +%s%N`: flat mode prints a step's lines
when it ends, so the gap before them is the step's duration.

### Measured, 2026-12-06: plain-line Containerfiles on real bases

Task 15 of the Containerfile simplification plan, at `65e75707`, on RHEL
9.8 and 10.2 guests. What a later run needs to know:

- **`latest` is a newer minor than the guest.** The render now writes
  `rhel9/rhel-bootc:latest` and `rhel10/rhel-bootc:latest`, which were
  RHEL 9.9 and 10.3 (bootc 1.17.1, ostree 2026.4) on this date. The scan
  extracts its base facts from that image, so `verify-base.sh` checks
  against 9.9 or 10.3, not the guest's release.
- **The 10.3 base uses gids 976 to 990** (981 `printadmin`, 982
  `systemd-oom`, and so on; 9.9 left 981 and 982 free). A probe that
  pins an id there collides on 10.3; pick ids below 970. `/srv` in both
  bases is a link to the absent `var/srv`, so `mkdir -p /srv/x` fails.
- **A package whose only account declaration is a sysusers.d file**
  creates the account at install on RHEL 10 (rpm 4.19 runs it) and not
  on RHEL 9 (rpm 4.16): there the account appears only when
  `systemd-sysusers` runs. `rpm -i` of such a package in each base shows
  it in seconds.
- **`inspectah build` reuses layers** from an earlier `podman build` of
  the same context, so a second build that took 2 s proved nothing. Pass
  `-- --no-cache` for an independent build.
- **Reading a `bootc install to-disk --composefs-backend --via-loopback`
  disk.** Loop-mount partition 2 read-only (`losetup -P -r`, `mount -o
  ro,norecovery`; `lsblk` showed no filesystem type, `blkid` did). There
  is no `ostree/deploy`: the tree is `composefs/images/<digest>`, an
  EROFS image (`mount -t erofs -o ro,loop`), and the deployment's `/etc`
  copy is `state/deploy/<digest>/etc`. Stat with `%u:%g`, since the
  guest resolves names with its own account map. The install took 18 to
  25 s.
- **The ownership fixture's `/opt/app/links` plants make `inspectah
  build` refuse the export** (an absolute link target); move them aside
  before the scan when the run needs that command.

### Measured, 2026-12-11: the timezone, scan to build

The timezone fix at `7c24f532`, on RHEL 9.8 and 10.2 guests with no
drift, each set to a different zone with `timedatectl set-timezone`.
What a later run needs to know:

- **The `New-Oct26` snapshots run at `America/New_York`, not UTC.** A
  stock scan of either guest therefore already writes the
  `/etc/localtime` link. To see the line move, set another zone; to
  check that a UTC host gets no line, set `UTC` first.
- **The bootc bases ship no `/etc/localtime` at all.** In
  `rhel9/rhel-bootc:latest` (9.9) and `rhel10/rhel-bootc:latest` (10.3)
  `readlink /etc/localtime` prints nothing, so the image runs at UTC by
  absence, and the zoneinfo files are present for the link to point at.
- **Check the result in the built image**, not in the Containerfile:
  `podman run --rm <image> sh -c 'readlink -f /etc/localtime; date +%Z'`
  printed `/usr/share/zoneinfo/Europe/Berlin` and `CET`, and
  `/usr/share/zoneinfo/Asia/Tokyo` and `JST`.

### Measured, 2026-12-17: the beta.3 release check

At `f2c711c67` on RHEL 9.8 and 10.2 guests, standard drift plus the
repo-less `dos2unix` plant. What a later run needs to know:

- **Check the cross-major refusal before the main scan.** On a freshly
  reverted guest root's podman storage is empty, so `sudo podman images`
  before and after `scan --base-image` of the other major shows whether
  anything was pulled. The refusal took under a second.
- **To build an image with local users in it**, post
  `{"kind":"Op","op":"SetLocalUserDelivery","target":{"delivery":"image"}}`
  to `/api/op` before the export. The guest's own login account (uid
  1000, in `wheel`) is a local user too, so the image creates it beside
  driftify's `appuser` and `dbuser` and copies `wheel` into `/etc/group`.
  That image adds a `sysusers` lint warning naming each created user and
  group, which on RHEL 10 is otherwise absent.
- **Read the full lint lists in a container of the built image**:
  `sudo podman run --rm --network=none <image> bootc container lint
  --no-truncate`. The build's own lint shows five entries per warning.
- **`/tmp/node-compile-cache` on RHEL 10.** Node 22 writes a module
  compile cache there during the build's `npm` steps: 2.6 MB, 557 of the
  571 `nonempty-run-tmp` entries. It is not an npm download cache, and
  the beta.3 cache fix does not remove it. RHEL 9.8 ships Node 16 and
  has no such directory.

### Measured, 2026-12-18: kept SSH keys in the image, both install routes

At `c6fb5ba00` on the RHEL 9.8 and 10.2 guests, standard drift, both
guests reverted before and after. The check of
[The users-in-image image comes from a scan that keeps hashes and keys](#the-users-in-image-image-comes-from-a-scan-that-keeps-hashes-and-keys),
run as written there. **The export and the first-boot checks passed on
both releases and both routes. The users build tests are incomplete:**
`keys_create` and `keys_existing_file` pass on both bases, which settles
the build claims for kept keys, but the two `httpd` cases could not run
(below), so the whole-file build test step did not pass.
`rhel-bootc:latest` resolved to 9.9 (`systemd-252-79.el9_9.1`) and 10.3
(`systemd-257-33.el10`), the bases the scans targeted, so the users
build tests ran on `:latest` rather than the `9.8` and `10.2` tags the
commands above name.

- **Users build tests, Mac podman machine.** `keys_create`,
  `keys_existing_file`, both `b1_positive_*` cases pass on each base
  (296 s on 9.9, 402 s on 10.3). The two `httpd` cases could not run
  on either base: they stop in setup, before their build, because `dnf`
  in the podman machine got `403` from the RHEL CDN, so the machine no
  longer reaches the RHEL repos as the section above says. That is the
  environment, not a result on their merits; they were not run
  elsewhere.
- **What the key cases print when they pass.** A logging `podman` shim
  first on `PATH` kept every call. Each keyed and keyless build log has
  its `RUN : <case> <pid>` line, full lint output and `Checks passed:
  12`; the two warning sets are identical on each base (`sysusers` for
  `alice` and `appgrp`, `var-tmpfiles` for
  `var/roothome/buildinfo/content-sets.json`, no `...and N more` line).
  The `AAAA...` placeholder key bodies drew no message from tmpfiles:
  the named run printed nothing. The run with no file named exited 0 on
  both releases and printed only `journal-nocow.conf:26: Failed to
  resolve specifier: uninitialized /etc/ detected, skipping.`
- **The export.** Scan with `--preserve password-hashes,ssh-keys
  --ack-sensitive`, refine to Image, export with `x-ack-sensitive:
  true` (without it `/api/tarball` answers `428`). The users block has
  the `COPY` of `inspectah-users.conf` and no "not in this image"
  comment. The staged `f` line for `appuser` holds driftify's key and
  both generated keys, with `\\n` and `%%` in the second; driftify's
  `#` comment line is not kept. The guest's own login account kept its
  key too, so the header's keyed entry counts `users: 2`. The kickstart
  and blueprint have "SSH keys for ... are in the image" for both users
  and no `sshkey` or `key =` line. The images built (446 s and 402 s)
  with the lint warning sets of the beta.3 image-delivery builds.
- **Route 1, `to-existing-root`.** Before the reboot the new
  deployment's `/var` had no `home`. The install took 91 s on RHEL 9
  and 63 s on RHEL 10.
- **Route 2, image-builder disk.** Built on each guest from the built
  image with the export's `inspectah-users.toml` as `/config.toml`
  (builder `9.9` and `10.3`, 111 s and 73 s), copied to the Mac,
  written over the raw `.hds` of a 10240 MB `plain` disk on a new VM
  (`prlctl create <vm> -d rhel --no-hdd`, then `--device-add hdd --type
  plain --size 10240 --iface sata`), booted. The VM's address is in
  `arp -an` by its MAC; it has no Parallels tools. Each VM was deleted
  after its checks, and `rhel9` and `rhel10` never had a disk added:
  `prlctl list -i` was the same before and after but for uptime.
- **First boot, all four.** The key-only login as `appuser` with the
  generated key worked. The second key's forced command ran
  (`command="echo a\nb"` reached `sshd` with its backslash). `cmp` of
  `authorized_keys` with the expected bytes passed: three keys, each
  followed by one newline, 300 bytes. `stat` gave `700`, `700`, `600`,
  `appuser appgroup`. `matchpathcon` and `ls -Z` gave `ssh_home_t` for
  `/home/appuser/.ssh`, `/var/home/appuser/.ssh` and `authorized_keys`.
  `systemctl show -p After sshd.service` lists `sysinit.target` and
  `systemd-tmpfiles-setup.service`; the journal has tmpfiles setup
  finished 0.25 to 1.1 s before sshd started. `sshd -T`: `usepam yes`,
  `strictmodes yes`, `authorizedkeysfile .ssh/authorized_keys`.
- **Reaching root on these boots.** Drift's `PermitRootLogin no` is
  carried, so root ssh is refused. The guest's login account is in the
  image with its kept key and its carried `sudoers.d` file, so ssh as
  that account with `sudo` reads what needs root.

Recalled claims of the spec's § 3 this settles, on both releases: `f`
writes its argument only when it creates the file (`keys_existing_file`);
the argument keeps quotes and spaces, unescapes C escapes and expands
`%` specifiers on systemd 252 as on 257, and `f` adds no newline
(`keys_create` and the booted `cmp`); a parent is created before its
children within one invocation (both tmpfiles runs, and first boot);
tmpfiles setup runs before `sysinit.target` and so before sshd (booted
ordering); no new lint warning (the build tests' comparison); the policy
labels `/var/home/<u>/.ssh` `ssh_home_t` like `/home` (booted labels);
StrictModes passes on the canonical path for `700`, `700`, `600` (the
login). From § 8, a passwordless user logs in by key alone. On route 1
the new deployment's `/var` held `cache`, `lib`, `log`, `roothome`,
`spool`, `tmp` and `www` but no `home` before the reboot, so the keys
on first boot came from the image's tmpfiles lines; that does not show
the broader claim that `/var` starts empty. Not exercised: OpenSSH
reading a last line with no newline, and a second boot.

### Measured, 2026-12-19: the `httpd` users build cases on the RHEL guests

At `2fde99c1f`, the two cases the 2026-12-18 run could not run,
`b1_missing_name_occupied_gid` and `b1_same_name_different_gid`, run on
the RHEL 9.8 and 10.2 guests instead of the Mac's podman machine. Both
guests reverted to their clean snapshot before and after; no code
changed. **Both cases pass on both bases, and so does the whole file.**

- **Route.** From a detached worktree at the commit, build the test
  binary and print its path:

  ```
  cargo zigbuild -p inspectah-pipeline --test integration \
    --target aarch64-unknown-linux-musl --message-format=json-render-diagnostics
  ```

  Of the `compiler-artifact` messages on stdout, take the `executable`
  field of the one whose `target.name` is `integration` (55 s, a static
  debug ELF of about 400 MB). Copy it to the guest and run it there as
  the login user, not with `sudo`:
  `INSPECTAH_BUILD_TEST_BASE=<base> ./integration --ignored
  --test-threads=1 --exact users_build_test::<case> ...`. The two
  `httpd` cases read nothing from the checkout.
- **Fixtures for a whole-file run.** The other four cases read
  `testdata/fixtures/users-block` through a path compiled in from
  `env!("CARGO_MANIFEST_DIR")`:
  `<checkout>/crates/pipeline/../../testdata/fixtures/users-block`, where
  `<checkout>` is the absolute path of the worktree that built the
  binary. The path is not normalized, so on the guest
  `<checkout>/crates/pipeline` must exist as well, or the four cases
  fail with `ENOENT`. On the guest:
  `sudo mkdir -p <checkout>/crates/pipeline <checkout>/testdata/fixtures`,
  then `sudo chown -R mrussell: <checkout>/testdata/fixtures`, leaving
  the ancestors root-owned and traversable (mode `0755` from `mkdir`),
  then, as the login user, extract a tar of the Mac's `users-block`
  directory into `<checkout>/testdata/fixtures`. The revert removes it.
  This run used the broader `sudo chown -R mrussell: /Users` instead.
- **Entitled repo access, rootless, as observed.** These two guests gave
  rootless builds entitled repo access; this is what was seen, not a
  rule for every RHEL host. `subscription-manager status` printed
  `Overall Status: Registered` on both; on `rhel9` it also printed that
  Content Access Mode is Simple Content Access, and on `rhel10` it
  printed no content access line. `dnf -q repolist` on each listed its
  BaseOS and AppStream repos. Also observed on both: podman's
  `/usr/share/containers/mounts.conf` holds
  `/usr/share/rhel/secrets:/run/secrets`; the certificate and key in
  `/etc/pki/entitlement` are mode `0644`, owner root. In a rootless
  container of each base, `/run/secrets` held `etc-pki-entitlement`,
  `redhat.repo` and `rhsm`, `dnf repolist` listed the same two repos,
  `dnf -y install httpd` exited 0, and `apache` was gid 48. Rootless
  podman, the way the test calls it, was the first choice and worked, so
  the run did not try root. Both accounts already had a
  `registry.redhat.io` login.
- **Bases.** `rhel-bootc:latest` resolved to 9.9
  (`sha256:40c492d6c97b...`, `systemd-252-79.el9_9.1`, `dnf-4.14.0`) and
  10.3 (`sha256:c74344437dd1...`, `systemd-257-33.el10`, `dnf-4.20.0`),
  the same digests as the 2026-12-18 run.
- **Results.** The two `httpd` cases: `2 passed` on 9.9 (136 s) and on 10.3
  (66 s), the base already pulled into the user's storage. The whole file, run after them:
  `6 passed` on 9.9 (121 s) and on 10.3 (64 s). Each `httpd` case
  reads `apache`'s gid only after `dnf -y install httpd` succeeds, so a
  pass cannot come from a skipped install.

### Measured, 2026-12-19: a /srv mount unit renamed and booted

At `6f968dced` on the RHEL 9.8 and 10.2 guests, each reverted before and
after. A single-unit check, not a release check: no drift profile, only
a hand-written tmpfs unit, `/etc/systemd/system/srv.mount`
(`Where=/srv`, `WantedBy=local-fs.target`), enabled and mounted on the
package-mode host. Scan with the default base (`rhel-bootc:latest`, 9.9
and 10.3), untouched refine export, `podman build` as root,
`to-existing-root` with `--root-ssh-authorized-keys`, two reboots.
**Passed on both releases.**

- **The export.** `config/etc/systemd/system/var-srv.mount` differs from
  the source file only in `Where=/var/srv`; no `srv.mount` is staged.
  The `Systemd Unit State` block has `systemctl enable --` naming
  `var-srv.mount` and the advisory saying the image enables it under
  that name. The scan tarball carries the same rename; refine is not
  needed to see it. The build's `RUN` made
  `local-fs.target.wants/var-srv.mount`.
- **Before the first boot** the new deployment's `/var` had no `srv`, so
  the mount point did not come from the install. The image also ships
  `d /var/srv` in `/usr/lib/tmpfiles.d/var.conf`.
- **Booted, both releases, both boots.** `var-srv.mount` `enabled` and
  `active (mounted)`, `findmnt /var/srv` a 16 MiB tmpfs, `/srv` the
  base's link to `var/srv` (`findmnt /srv` reports `/var/srv`), a file
  written under `/srv/` read back from the tmpfs at `/var/srv`,
  `systemctl --failed` empty, `is-system-running` `running`. systemd
  adds `Requires=` and `After=var.mount` from the path on its own. The
  journal has only the `Mounting` and `Mounted` lines for the unit.
- **Root ssh and an address on every boot of both releases**, about
  25 s per reboot.
- **`pkill -f "inspectah refine"` inside the same `ssh` command kills
  that remote shell**, because its own command line holds the pattern,
  so nothing after it runs. Stop the server in an `ssh` call of its own,
  or by its pid.

### Measured, 2026-12-19: subscription builds, `/var/lib/rhsm` and `rhsm.conf`

At `f0d78c6c3`, then the fixes at `63c117179`, on the RHEL 9.8 and 10.2
guests, each reverted to its clean snapshot before and after. No drift
profile: `tmux` installed on each host so the install `RUN` has a package
to fetch. `scan --preserve subscription --ack-sensitive`, default base
(`rhel-bootc:latest`, 9.9 and 10.3, the 2026-12-18 digests). The
preserved tarballs held the guests' real entitlement key, so they and
everything extracted from them stayed on the guests: only names, sizes,
modes and checksums were read, and the revert is the cleanup.

- **Switching RHEL pass-through off for one command.** A registered guest
  passes its subscription to every container through
  `/usr/share/containers/mounts.conf`, so a build there cannot show
  whether mounted certificates work. `podman --default-mounts-file
  <empty file> build ...` gives the build no `/run/secrets` and `dnf` no
  repositories, which is what a Mac or Fedora builder sees. The flag is
  global and hidden from `podman --help` (podman 5.8.2).
- **The how-to's mounts over `/etc/pki/entitlement` and `/etc/rhsm`**
  built (92 s) only with pass-through on, where `dnf` printed
  `subscription-manager is operating in container mode` and used the
  host's `/run/secrets`. With pass-through off both releases stopped at
  the install step: `Error: There are no enabled repositories in
  "/etc/yum.repos.d", ...`. The `/run/secrets` mounts `inspectah build`
  uses, with `$(pwd)` sources and `:z`, built with pass-through off on
  both (90 s and 59 s), and so did a refine export with the scan
  tarball's `subscription/` mounted from its own directory (93 s). The
  `./subscription/...` sources the Containerfile header, README and
  secrets review printed stop podman before the build: `Error: validating
  volumes: invalid host path, must be an absolute path`. `inspectah
  build` of the scan tarball on a registered guest used pass-through and
  no `-v` (94 s).
- **A refine export carried no `subscription/`.** Export with
  `x-ack-sensitive: true` (without it `428`); `tar -tzf | grep
  subscription` matched nothing, though the export's
  `inspection-snapshot.json` kept the `subscription` section with the
  certificate and key content, and its Containerfile header and
  `secrets-review.md` still told the reader to mount `./subscription/`.
  The cause was the refine export's `allowed_top_level` list, which had
  no `subscription`. The export now carries `subscription/` exactly when
  the scan tarball has it (Mark Russell, 2026-12-19), and
  `export_carries_subscription_exactly_when_the_scan_has_it` in the
  refine parity tests holds it, with `subscription/` among the compared
  directories. That fix was not re-measured on the guests. A name
  missing from that list is deleted from every export without a word,
  so a new top-level directory needs both the list and the parity
  test's compared directories.
- **`/var/lib/rhsm` after a build.** Neither base has `/var/lib/rhsm`. A
  `dnf -y install tmux && dnf clean all` probe, and the export builds on
  both mount routes, left `cache/productid_repo_mapping.json`,
  `productid.js` and `repo_server_val/redhat.repo` there; each section's
  `sslclientcert` and `sslclientkey` lines in the last name the build
  host's entitlement serial (1002 lines on 9.9, 426 on 10.3). The install
  `RUN` now removes `/var/lib/rhsm`; after the fix the header's command
  as printed (pass-through off, RHEL 9) and `inspectah build` (RHEL 10)
  built with `Checks passed: 11` and no `/var/lib/rhsm` in the image.
  Rationale: [install-run-cleanup-list](install-run-cleanup-list.md).
- **Why `/etc/rhsm/rhsm.conf` reads as modified.** `rpm -V
  subscription-manager` gives `S.5....T.  c /etc/rhsm/rhsm.conf` on both
  guests, and the file differs from the one `rpm2cpio` extracts from the
  same package only in `proxy_port =` becoming `proxy_port =-1`. The
  installer's journal (`/var/log/anaconda/journal.log`) shows the
  installer's rhsm-service setting `'server.proxy_port': '-1'` through its
  D-Bus config call during registration, and the installed file's mtime
  equals that of `/etc/pki/consumer/cert.pem`, under a minute after the
  package was installed and before `anaconda-ks.cfg` was written. In both base images `rpm -V` flags only `T` for the file
  (every file carries `T` there) and `proxy_port =` is unchanged. So on
  these guests the installer's registration wrote the change. Not
  measured: a `subscription-manager register` from the command line on an
  unregistered host, which needs a register step.
- **Method.** `rpm -V` as a user prints `missing ... (Permission denied)`
  for the root-only `/var/lib/rhsm` directories; read the config line
  alone or run it with `sudo`. Mask credential keys before saving any diff
  or journal line about `rhsm.conf`: the installer journal logs the
  registration call's arguments.

### Measured, 2026-12-20: the pre-tag run

At `ff30ed378` on the RHEL 9.8 and 10.2 guests, each reverted, standard
drift plus hand plants. What a later run needs to know:

- **A freshly reverted guest's entitlement can be refused.** On this
  date every `dnf` call that needed metadata failed with `403` from the
  CDN on both guests, though `subscription-manager status` read
  `Registered` and the certificate dates were valid. rhsmcertd's first
  cert check, 2 minutes plus a random splay after boot (14 and 16
  minutes here, logged as `Waiting ... before performing first cert
  check` in `/var/log/rhsm/rhsmcertd.log`), deleted the snapshot's
  certificate as `rogue`, wrote a new one, and `dnf` worked from then on.
  Do not wait for it: with the guest owner's agreement, run
  `sudo subscription-manager refresh` once, before the first scan. If
  that fails, or `dnf` still gets `403`, do not repeat it. Record the
  output, and until rhsmcertd's own check do only work that needs no
  repository. A scan before the certificate is replaced reports its
  groups and repository contents as unknown.
- **A browser on the Mac can drive a refine running on the guest**
  through `ssh -N -f -L 8642:localhost:8642 <host>`, then
  `http://localhost:8642/`. The local port must be refine's own, or every
  change is refused with `403`. Stop the tunnel afterwards with
  `pkill -f` on its own command line, and check with `lsof`.
- **`python3-psutil` arrives with the standard drift on both releases**
  as a weak dependency in cockpit's tree, not by name, so it sits in the
  "Container Management" group's `optional_installed` and the scan
  excludes it as installed with `cockpit`. Both clean snapshots already
  have the group installed.
- **`python3-dnf-plugin-versionlock` comes from BaseOS** on RHEL 9.8 and
  10.2 (`dnf repoquery` with `%{repoid}`), on every version either repo
  lists.
- zsh reads `$ip:export.tar.gz` as `$ip` with the `:e` modifier, as it
  does `:t`. Write `"${ip}:export.tar.gz"`.

### Measured, 2026-12-21: the pre-tag run, with Fedora 44

At `a152a925f` on the RHEL 9.8 and 10.2 guests and a Fedora 44 guest,
each reverted, standard drift plus hand plants. What a later run needs
to know:

- **Left to rhsmcertd, a new certificate can take two hours.** The CDN
  refused both RHEL guests after the revert, as on 2026-12-20, but
  rhsmcertd's splay was 86 and 120 minutes this time, not 14 and 16. `dnf` worked within a
  minute of `(Cert Check) Certificates updated.` Refresh by hand instead,
  as above. Only if the refresh fails, read the wait in
  `/var/log/rhsm/rhsmcertd.log` (`Waiting 2.0 minutes plus N splay
  seconds ... before performing first cert check`) and plan around it.
- **A made-up DES, bigcrypt or BSDI hash must have the real format's
  last character.** Each 11-character DES block ends in one of
  `.26AEIMQUYcgkosw`. A plant ending in another character is not a hash,
  and redaction is right to leave it; that cost one rescan.
- **dnf 5 history is not read.** On Fedora 44 (dnf 5.4.6),
  `dnf history info` prints `Packages altered:` with `Install` and
  `Remove` actions and no scriptlet output, where the orphan pass reads
  dnf 4's `Packages Altered:`, `Removed` and rpm's `saved as` lines. A
  `.rpmsave` a removed package left is therefore not listed, and the scan
  says nothing about it. `dnf group list --installed` is not parsed
  either: an installed group (Container Management) left
  `installed_groups` empty with no warning.
- **A dnf 5 version lock is a config file, not a lock.**
  `dnf versionlock add` writes `/etc/dnf/versionlock.toml`, which the
  scan carries as a modified config; `rpm.version_locks` stays empty and
  the Containerfile has no `dnf versionlock` line.
- **The Fedora 44 default base** is `quay.io/fedora/fedora-bootc:44`,
  chosen from os-release. A cold pull made the first scan 39 s.
- **`pkill -f "inspectah refine"` over ssh kills the ssh session**,
  because the remote shell's own command line matches. Write the pattern
  as `"[i]nspectah refine"`.
- **Two refine processes write the snapshot's keys in different
  orders.** The meta and warning objects of one export differed in key
  order between two runs of the same binary on the same scan, while the
  parsed JSON was equal. Compare exports from different processes by
  parsed content, not bytes.

### Measured, 2026-12-29: the beta.5 release pass

At `06190016a` on the RHEL 9.8 and 10.2 guests, each reverted, hand plants
and then standard drift. What a later run needs to know:

- **A browser needs the same port on both ends of the tunnel.** Refine
  refuses a write whose `Origin` is not its own address (`403`, "origin not
  allowed"), and the port counts. Reads work through any local port, so
  the page opens and looks healthy, and the first click fails. Use
  `ssh -N -L 18609:localhost:18609 <host>` with `inspectah refine --port
  18609`. `curl` sends no `Origin`, so it works either way.
- **One `subscription-manager refresh` ends the entitlement wait.** Measured
  on the RHEL 10 guest, 79 minutes after boot, with `dnf makecache` still
  refused with `403` and the first cert check due at 160 minutes: the
  refresh took 1.5 s, printed `1 local certificate has been deleted.`, and
  the next `dnf makecache` worked. Run right after a revert and boot, it
  took 1.8 s on RHEL 9.8 and 1.1 s on RHEL 10.2, with the same result; in
  `/etc` it changed only the entitlement certificate and `redhat.repo`. It
  is a change to the guest's subscription data, so run it only with the
  guest owner's agreement. A snapshot taken after the refresh booted with
  `dnf` working. Not measured: whether rhsmcertd replaces the certificate
  again at its own check, which could make the one in such a snapshot
  stale. A run that outlasts the check should record the serials in
  `/etc/pki/entitlement` before and after it.
- **An auto-attach can end the wait early too.** The RHEL 9 guest's first
  cert check was also due 160 minutes after boot, but `rhsmcertd.log`
  announced an auto-attach check at 24 minutes, and `dnf` worked at 25.
  RHEL 10 logged only the cert check. Read every `Waiting` line.
- **Imitating a kickstart without boot media.** After `bootc install
  to-existing-root` and before the reboot, bind the new deployment's `/var`
  into it and run the export's `group` and `user` lines from
  `inspectah-users.ks` there with `chroot <deployment> useradd`, then
  relabel the account files and the homes. The accounts then exist at first
  boot, as Anaconda leaves them. It does not test Anaconda itself. The
  stateroot's `/var` already holds the image's `/var/spool/cron`, so move
  that aside first to see `systemd-tmpfiles` create it.
  On RHEL 10.2, `setfiles` refuses the RHEL 10.3 image's `file_contexts`
  and leaves the account files as `etc_t`, so `chpasswd` on the booted
  image cannot open `/etc/passwd`. Run `restorecon` on them there first.
- **Standard drift stops root's ssh.** Driftify sets `PermitRootLogin no`,
  and the image carries it, so root keys given to `bootc install` do not
  let you in. Log in as the login user and use `sudo`.
- **Some units fail on a booted image of a drifted host, and none is a
  defect.** `sssd.service` has driftify's made-up IPA domain and no keytab,
  because the keytab is machine state that the export leaves out. A quadlet
  whose image is on a made-up registry cannot pull it.
  On RHEL 10, `audit-rules.service` fails on aarch64 because a driftify
  rule names the `open` system call, which aarch64 does not have; no rule
  loads then. Restart `sssd` on the source before installing: it fails
  there too.
- **A wide check for damaged stock files is cheap.** Copy the host's own
  text files from `/etc` and `/usr/share/doc` under one new folder in
  `/etc`, scan, and compare each carried copy with its original. Every
  difference is a redaction match in text that a distribution ships.
- **Two scans of one guest are not a fleet.** `inspectah aggregate` refuses
  two hosts with one hostname. Set a static one for the second scan
  (`hostnamectl set-hostname <name>`). A transient name was reset during
  the scan on both guests: the scan printed the new name and the snapshot
  recorded the old one.

### Measured, 2026-12-31: the 0.9.2 release check

At `b272eea1f` on the RHEL 9.8 and 10.2 guests, each reverted. What a
later run needs to know:

- **Check name lookups before you time a scan.** On these guests each
  lookup took 5 s, and a scan of a drifted host took 72 on RHEL 9 and 115
  on RHEL 10 instead of 28 and 24. The previous release was as slow on the
  same host. `getent ahosts cdn.redhat.com` shows it: 5 s, where an A or an
  AAAA question sent alone is answered in under 10 ms. Adding `options
  single-request-reopen` to the guest's `/etc/resolv.conf` brings it to
  12 ms. NetworkManager writes that file again on each boot.
- **Run the users build tests without drift's proxy.** Standard drift writes
  `/etc/profile.d/proxy.sh` with a made-up proxy, and podman passes the
  login shell's proxy variables into the container, so the two `httpd` cases
  stop at `dnf`. Unset `http_proxy`, `https_proxy`, `no_proxy` and their
  capital forms first. All six cases pass on 9.9 and 10.3.
- **A second host for a fleet needs a reboot between the scans.** It brings
  out files that the running system writes: `augenrules` leaves
  `/etc/audit/audit.rules.prev`, and a quadlet `.network` unit leaves
  `/etc/containers/networks/systemd-<name>.json`. At this commit both
  showed as configuration files, on both releases. At `ab9d80bad` neither
  does, in a scan or in an aggregate, and a booted RHEL 9 image makes the
  network again from its unit. A network made with `podman network create` is stored in the
  same directory and has no other source, so it stays unless it is named
  `systemd-<name>`, and so does the file of a `.network` unit with
  `NetworkName=`, which has that name.
- **Unit pairs that name each other in `Also=`.** No order of `enable` and
  `disable` gives one on and one off. `systemctl add-wants
  multi-user.target <unit>` does, on systemd 252 and 257.
- **An alias link may point at a name with no file beside it.** `ln -s --
  chronyd.service /etc/systemd/system/<alias>.service` reaches the unit in
  `/usr/lib/systemd/system` on both versions, for status, start and stop,
  and after `daemon-reload`.
- **A missing device and `RequiredBy=local-fs.target`.** With `nofail` the
  RHEL 10 image boots. Without it, it stops in emergency mode.
- **Give a test mount unit the name of its path.** One whose `Where=` did
  not match its file name failed `local-fs.target`, `/tmp` was not mounted,
  and the RHEL 9 guest came up with no network.
- **One slow EPEL mirror can hold a build for more than 10 minutes.** `dnf` in the
  build prints nothing meanwhile. Its `dnf.librepo.log`, read through
  `/proc/<pid>/root/var/log/`, names the mirror.

The redaction, compose and runtime-file fixes were checked again at
`ab9d80bad` on 2027-01-01, on the same guests:

- **Compare two builds on one host, file by file.** Install ordinary services,
  append a comment to each of their configuration files so that the export
  carries them, and scan with the old and the new build. With about 30
  services and 150 carried files, the whole difference was one comment line.
  Sort the snapshot's lists before comparing: `rpm.file_ownership` has no
  fixed order.
- **A list item quoted whole can stop parsing.** In YAML,
  `- "QUEUE_AUTH=x"` loses its closing quote with its value, as
  `- "DB_PASSWORD=x"` did before, so the file no longer parses. See
  [Known limitations](../../docs/reference/known-limitations.md).
- **`sscg` 4.0.3 owns no `localhost.crt`.** Both releases ship it now. On a
  host that has started `httpd` with `mod_ssl`, the certificate is an unowned
  file, so the export carries it without its key. `httpd-init` then stops
  with `Missing certificate key!`, and `httpd` does not start on the image
  (seen on RHEL 9). `v0.9.1-beta.5` carries it too. Later builds leave the
  certificate out, with a scan warning, when no package owns it or `sscg`
  owns it as a `%ghost` file. At `716d82496`, on booted RHEL 9.9 and 10.3
  images, `httpd` makes a new pair that matches and answers HTTPS.
  `httpd-init` then shows as `inactive` with `Result=success`, which is
  normal for it. Another package's own configuration file at that path is
  still carried once it was changed.
- **Check the accounts with `getent`, not with the build.** A custom
  authselect profile on either release, or the plain file `authselect
  opt-out` leaves on RHEL 10, has no `altfiles`, so the image does not find
  its base's accounts. At `716d82496` such an image built and passed the
  lint, unless a step needed such an account, as `chown root:sssd` did for a
  carried `sssd.conf`. It then booted with no ssh. Later builds add the
  source in the Containerfile and run `getent passwd bin && getent group
  bin`: at `38d5f6329`, images from a custom `sssd` profile (both releases)
  and from `opt-out` (RHEL 10) booted with ssh and no name lost.
  See [bootc-base-groups-and-users](bootc-base-groups-and-users.md).
- **RHEL 9.8 has no `authselect opt-out`.** `authselect` 1.2.6 prints its
  usage and exits 1, and a stock host's `nsswitch.conf` is already a plain
  file. A hand edit to it is not carried, and no report names it: the file is
  `glibc`'s there, and `rpm -V glibc` does not show the edit. There is no
  warning either, since an untouched 9.8 host looks the same.
- **Update podman's companions with it on RHEL 10.** `dnf install podman`
  brought 6.1.4 and left netavark 1.17.2, and every `podman network create`
  failed with `unrecognized subcommand 'create'`. `dnf upgrade netavark
  aardvark-dns containers-common` fixed it.
- **Forward the same port for a refine page over ssh.** With `-L
  28608:localhost:18608` the page loads and the server refuses each change
  with `403`.

## A redaction test that checks for the secret proves nothing about the file

The auth scrubber doubled the quotes around every URL it rewrote, so a
redacted export's `package-lock.json` was unparseable on every
`"resolved"` line. `npm ci` reports that as a missing or too-old
lockfile, which points nowhere near the export, and the build dies at
that step after fifteen successful ones.

It shipped past a test over exactly that path. The test asserted the
credential was gone and `REDACTED@host` survived, and both were true of
`""https://REDACTED@host/…""`. **Assert that the staged file still
parses**, in the format the package manager will read it in, and only
then assert what was removed. The same reasoning covers any scrubber
that rewrites structured text in place.

The first unmodified export to build end to end on a real host,
`29/29` with `bootc container lint` passing, came after that fix. Two
warnings from the lint, `nonempty-run-tmp` and `var-tmpfiles`, are
about content the base image and the build's own `dnf` leave behind,
not about anything the export wrote.

## Cross-compiling and shipping

```
cargo zigbuild --target aarch64-unknown-linux-musl --release
```

Produces a statically linked, stripped ARM64 ELF in ~15 s on an M-series
Mac. Confirm the shipped binary is the commit under test with
`inspectah version`, which prints the short commit — the cheapest guard
against validating a stale binary.

**Two builds at once break the UI step.** `crates/web/build.rs` runs
`npm ci` and `npm run build` in `crates/web/ui` for every build, whatever
the target directory. A second `cargo build` of the same checkout,
running at the same time with another `--target-dir`, makes `npm ci` fail
with `ENOTEMPTY` or `npm run build` fail partway. If `ui/dist` is already
built from the commit under test, `INSPECTAH_SKIP_UI=1` skips the step
and embeds the existing assets. Otherwise wait for the other build.

`/usr/bin/time` is **not installed** on a minimal RHEL 9. Use
`start=$(date +%s)` / `$((end-start))` for timings on the guest. An
agent cannot time its own run; time the command.

## A cold dnf metadata cache takes a minute on RHEL 9

Measured 2026-12-04 on the `New-Oct26` snapshots. The RHEL 9.8 snapshot
has an empty `/var/cache/dnf`: the first dnf call that needs repository
metadata (`dnf group list`, `group info`, `repolist`,
`repoquery --available`) rebuilds it, which took 48 to 56 s (about
583 MB with filelists; the download is only about 7 s, the rest is dnf
4.14 building its indexes), and `dnf makecache` alone took 54 s. The
RHEL 10.2 snapshot carries a 38-day-stale cache that `dnf -C` answers
from in about 1 s; a full refresh there took 21 to 25 s. With a warm
cache any of these takes about 2 s. Calls that read only the rpmdb
(`repoquery --installed`, `--userinstalled`, `history list`) stay fast
either way.

Before the fix, the collector's 30 s per-command budget killed the cold
`group list` and the snapshot silently had no groups. The scan now runs
one `dnf makecache` with a 300 s budget and every metadata query with
`-C`, so expect the "Refreshing dnf repository metadata" step to take
up to a minute on a freshly reverted RHEL 9 guest. A dnf killed
mid-refresh did not block the next dnf call: dnf takes over a lock whose
recorded process is gone.

**A registered guest with no network** (all outbound traffic but ssh
dropped, measured 2026-12-04 on rhel9): every dnf call, `-C` and
rpmdb-only ones included, hung at `Updating Subscription Management
repositories.` until the collector killed it, because dnf 4 loads the
subscription-manager plugin on every call and the plugin contacts its
server first. The scan took 8.3 min. With no cache and the network
*up*, `dnf -C` fails in about 2 s; with the network blocked on a
subscribed host, each plugin-loaded call waits out its budget instead.
The scan now runs the rpmdb-only calls with
`--disableplugin=subscription-manager` (they load no repo, so they need
no plugin), keeps the plugin on `makecache` and every `-C` query so
repo selection (`redhat.repo` regeneration, `disable_system_repos`) is
dnf's own, gives `makecache` 120 s, and runs no `-C` query when it does
not finish: an offline host reports its groups, enabled repositories and
repository availability as unknown, with `dnf_metadata_refresh_failed`
and one `dnf_query_failed` (`refresh_did_not_finish`) per skipped query,
even when a cache on disk could answer (rhel10 has a 38-day-old one). A
stale-cache read was built on 2026-12-04 and cut the same day, under the
rule that a feature which keeps failing review on new edge cases is cut,
not refined: deciding from the plugin conf whether a plugin-less read
selects the right repos needed dnf's and the plugin's two different
parsers. So an offline guest should spend about
120 s in dnf. dnf 4 loads the plugin from its module
(`/usr/lib/python3.*/site-packages/dnf-plugins/subscription-manager.py`,
hyphenated, per the package and Red Hat solution 7087835; the path is
not measured here) even with `/etc/dnf/plugins/subscription-manager.conf`
removed (measured 2026-12-04: rhel9 hung 224 s that way), so the scan
detects the plugin by the module file alone and never reads the conf;
disabling a plugin the conf already turns off costs nothing. To reproduce, drop outbound
traffic except the ssh subnet with nft on the guest; a host that fails
DNS fast does not show the hang. `makecache` runs before the repo files
are captured, so the captured `redhat.repo` is the regenerated one.

### Measured, 2026-12-31: what a scan runs and opens

- **The audit log needs no install and shows every process.** `auditd` runs
  on stock RHEL 9.8 and 10.2. Add an `execve` rule for the scan's session,
  raise the backlog (`auditctl -b 65536`), and check that `auditctl -s`
  still says `lost 0` afterwards. Delete the rules when done.
- **Match opened files by inode, not by name.** The scan reopens a file it
  has pinned as `/proc/self/fd/<n>`, and tools such as `getcap` open names
  relative to a directory, so a search for the path misses both.
- **Plant special files, and run each scan under `timeout`.** A FIFO, a
  socket and a device node under `/opt` cost one line each, and an open
  that waits shows only as a scan that never ends.

## Test VM hygiene

- Killing a local `ssh` does **not** kill the remote process. Output
  redirected to a file on the guest survives the disconnect; `pkill` on
  the guest is what stops it.
- The drift tool's standard profile sets `PermitRootLogin no`, effective
  on the next sshd restart. It no longer moves sshd off port 22 (a
  standard run on 2026-11-08 left it on 22), but drift still stacks
  across runs, so revert the guest before each one.
- A scan pulls the bootc base image (about 2 GB, here
  `quay.io/fedora/fedora-bootc:44`) into root's podman storage. On a
  guest you will not revert, remove it with `sudo podman rmi`.
- Shut a guest down with `poweroff` inside it, not by killing the VM. A
  guest killed mid-write can leave the rpmdb or journal inconsistent,
  which later reads as an inspectah bug.
