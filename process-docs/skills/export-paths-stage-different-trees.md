# Two export paths, one Containerfile renderer

There are two ways a user gets a buildable export, they stage their
trees with different code, and both render their Containerfile from the
same `crates/pipeline/src/render/containerfile.rs`. Every `COPY` the
renderer can emit therefore has to be satisfied twice, by two writers
that nothing forces to agree.

| | CLI scan tarball | refine web download |
|---|---|---|
| staged by | `render::render_all` (`crates/pipeline/src/render/mod.rs`) | `render_refine_export` (`crates/refine/src/session.rs`) |
| reached via | `inspectah scan` → `run_pipeline` | `POST /api/tarball` |
| extra steps | none | uploads, payload re-extraction from the source tarball, aggregate variants, compose, and a **top-level allowlist that deletes anything not named in it** |

## The failure this produces

A `COPY` whose source one path writes and the other does not. The build
dies at that step naming a path, with nothing earlier in the log
pointing at the export, and `x-export-warnings` empty. Four instances
to date, all found by hand on a real host rather than by the suite:

1. `config/usr/lib/tmpfiles.d/migrated-var.conf` — written by
   `render_all` only. Fixed by extracting `write_tmpfiles_conf`, which
   now carries the warning comment that is the short form of this file.
2. `quadlet/` — written by `write_config_tree` on **both** paths, then
   deleted on the web path by the step-`2h` allowlist. The comment
   justifying the deletion claimed the Containerfile reached quadlets
   through `config/` paths; it never did, and `configtree.rs` leaves
   every recorded quadlet to the containers section precisely so that it
   cannot.
3. `language-packages/<eco>/<hash>/…` — the mirror image. The manifest
   writer lived in the refine crate, so the **CLI** tarball emitted the
   `COPY` and wrote nothing. Moved to
   `render::language_packages::write_language_package_manifests`,
   beside the renderer that emits those lines, and called from both.
4. An uploaded RPM whose staged name could not be proved: the export
   emitted the `COPY` anyway. That one now demotes to a FIXME.

5. A high-confidence npm project held one manifest (a lockfile with no
   `package.json`), so the renderer emitted an active `COPY` for a file
   the writer never staged. `npm ci` needs both files anyway (npm 11
   exits `EUSAGE` with either alone), so the collector now marks a
   project high only when it read both, and the writer stages npm
   manifests only for high-confidence items. The renderer and the writer
   both ask `npm_item_is_active`, which also requires both manifests in
   `manifest_files`, because a snapshot the earlier collector wrote can
   still say high over one file. The below-high block carries no `COPY`
   at all, commented or not, since nothing stages its files; it names a
   missing manifest instead. **A writer must stage
   exactly what the active `COPY` lines carry:** staging content for a
   commented-out block trips the reverse guard below, because the files
   ship in the export and never reach the image. The fixture carries a
   lockfile-only project for this case. Medium-confidence pip items
   still stage their `requirements.txt` under a commented block; no
   fixture exercises that yet.
6. A package from a repo the host keeps disabled installs from that repo
   with `--enablerepo`, so its block carries no `COPY` of a cached RPM.
   All three `repoless-packages/` writers (the scan tarball's, refine's
   payload extraction, refine's upload copy) still staged one. They now
   ask `render::repoless::route_for`, the one routing decision the
   renderer reads too, and stage a file only for the route that copies
   it. The scan tarball's writer moved to
   `render::repoless::write_cached_rpms` for the reason in the next
   section, and the guard calls it.

## Parity over the manifest

The convergence spec's § 12.2 makes the two trees one value: the scan
tarball equals an untouched refine export of it.
`crates/refine/tests/export_parity_test.rs` (`manifest_parity`) holds it
over the named manifest, on a host with a row for every scan default and
the ownership matrix's scanned hosts:

- `Containerfile`, `audit-report.md` and `secrets-review.md` in both,
  byte for byte; every member under `config/`, `drop-ins/`, `quadlet/`,
  `flatpak/`, `tuned/`, `env-files/`, `compose/`, `language-packages/`,
  `unmanaged/`, `repoless-packages/`, `selinux/`, `sysusers/`,
  `base-links/`, `aggregate/` and `schema/`, `verify-base.sh`, and
  `inspectah-users.ks` and `.toml`, byte for byte with its mode (a link
  by its target) when either side writes it;
- `inspection-snapshot.json` as a value;
- `audit-report.html`, `README.md` and `kickstart-suggestion.ks` in the
  scan and never in the export;
- no other member on either side.

A second case records one upload and allows only § 5.2's difference: the
package's `uploaded`, `repoless_cached`, `cache_path` and
`uploaded_version`, its staged RPM, and Containerfile lines naming it.

For a fleet, `unmanaged/` is not taken from a scan tarball. The aggregate
command reads each input's payloads into a store
(`fleet_payloads::PayloadStore`), writes the offered keys to
`aggregate/unmanaged/<digest>`, and stages `unmanaged/` from there with
`render::unmanaged::stage_fleet_unmanaged`. Refine's export of a fleet
(a snapshot with `aggregate_meta`) extracts no `unmanaged/` entry from
the aggregate tarball: `extract_payload_dirs_with_limits` carries every
store file instead, each a regular file named by a digest or the export
fails, and `render_refine_export` then calls `stage_fleet_unmanaged` over
the projected snapshot. So a refined fleet ships the bytes of whichever
offered variant the operator selected, and a missing or mismatched store
file refuses the export naming the path.

A fleet's `repoless-packages/` is the aggregate command's too. The same
`PayloadStore` read holds each input's cached RPMs, by name, at the names
`render::repoless::carried_cached_rpms` gives for that input's snapshot;
`record_held` clears `repoless_cached` on any input row whose RPM no input
held, before the merge, so the fleet renders the repo-less advice and no
`COPY` of a file it lacks; `write_fleet_rpms` writes
`carried_cached_rpms(merged)` into the tarball. Refine's export of the
aggregate extracts `repoless-packages/` as it does for a scan, from the
same set, so the two agree (spec § 12.2). The fleet parity case
(`untouched_fleet_parity_with_offered_payload`) holds an included
offered payload. A keyed row whose bytes no input held, and a fleet's
regular-file row with no key at all (no input's bundler wrote it), are
withheld (`PayloadNotInInputs`, from `unmanaged_file_withheld`, which the
render and `stage_fleet_unmanaged` both ask): no `COPY`, no staged copy,
on both paths, and the rest of the export proceeds. Refine refuses a
`SelectVariant` naming such a row. Only an offered payload whose store
file is missing or mismatched refuses the export. A test fleet merged
from unbundled scans therefore ships no unmanaged file; merge bundled
inputs (`ownership_support::scan_bundled`) when the case needs one.

Two writers follow from it. `render::write_schema_placeholder` writes
`schema/` for `render_all` (so the scan, `run_pipeline` and the
aggregate) and for refine; the scan wrote none before. Refine's payload
extraction carries every cached repo-less RPM the scan staged, included
or not, as `write_cached_rpms` stages it; a `COPY` names one only when
it is included. A new member either side writes goes into the manifest
lists in that test, or the test fails it as unlisted.

## What to do when adding a staged directory

Put the writer in `crates/pipeline/src/render/` beside the function
that emits its `COPY` lines, and call it from both paths. A writer that
can only be called from one of them is the defect, written down.

Two names came with the plain-line Containerfile, and both paths stage
them from the one writer: `verify-base.sh` (`write_verify_base`, written
whenever the snapshot has a `baseline`; the install `RUN` copies it in and
runs it) and `sysusers/` (`write_sysusers_files`, one file per declared
account; the System Accounts section copies it to `/usr/lib/sysusers.d/`).
Both are in refine's `allowed_top_level`, beside `base-links/`, which no
`COPY` reads.

**Nothing a `COPY` reads names the host or the fleet.** A file the
Containerfile copies in is an image layer, and an `rm` in a later layer
does not take its bytes out of the image. `verify-base.sh` once named the
scanned hostname, or the fleet's label and host count, in its header; it
names the base only now. Host and fleet identity belong in the reports,
the README and the kickstart, which no `COPY` reads. The hostname checks
in `machine_state_scan_test.rs` and `ghost_config_scan_test.rs` scan every
artifact and exempt only the reports; do not exempt a copied file to make
them pass.

If you add a top-level name to the refine export, add it to
`allowed_top_level` in the same change. Every name in that list is one
the renderer can `COPY`; omitting one does not produce a smaller
archive, it produces an archive that cannot build.

## The guard, and the fixture that makes it mean something

`crates/cli/tests/copy_source_exists_test.rs` asserts the invariant on
both paths: every `COPY <src>` the renderer emits has a `<src>` in the
export tree rendered alongside it.

**The fixture is half of it.** A snapshot with no quadlets, no drop-ins
and no language packages satisfies the invariant vacuously, which is how
defects 2 and 3 survived two green suites for months. The fixture there
is collector-shaped, built through the three calls `scan.rs` makes, and
a companion test fails if the renderer stops emitting
`COPY quadlet/`, `COPY drop-ins/` or `COPY language-packages/npm/` over
it. Extend that list when you add a staged directory.

Two things the guard does **not** cover, deliberately:

- `unmanaged/` is re-extracted from the **source tarball** on a single
  host (and staged from the carried store on a fleet), not rendered from
  the snapshot, so a fixture without one cannot exercise it. `repoless-packages/` is covered since 2026-11-08: the fixture
  carries two cached repo-less RPMs, one `@commandline` and one from a
  disabled repo, the CLI half stages them through `write_cached_rpms`,
  and the refine half exports from a source tarball packed from that
  tree, with the disabled-repo RPM added as a stale scan would have left
  it.
- ~~A file the export silently drops with no `COPY` emitted for it.~~
  **Covered since 2026-11-04** by `assert_every_staged_file_is_copied` in
  the same file, which asks the mirror question: does some `COPY` carry
  *this staged file* into the image. It found a real one — deleting
  `COPY flatpak/ /usr/share/inspectah/flatpak/` leaves the provision
  service copied and enabled while the manifest it reads at boot never
  ships, and the build still succeeds.
- **Still uncovered:** a file the export never stages *and* never
  references. Both guards read what is on disk or in the Containerfile,
  so content that disappears before either sees it is invisible to both.
  The historical example is `configtree.rs`'s old
  `etc/containers/systemd/` prefix suppression, which dropped every
  configuration entry under the quadlet directory, drop-ins and stray
  files included, until 2026-11-22. It is pinned now by two tests in
  `copy_source_exists_test.rs` that name the files they expect rather
  than reading the tree: `non_quadlet_files_under_the_quadlet_directory_are_carried_on_both_paths`
  checks those files reach `config/` on both export paths, and
  `an_excluded_quadlet_is_not_carried_back_as_configuration` checks a
  quadlet excluded in refine is not staged again through its config row.
  Any other loss of this kind still needs its own named-file test.

## A staged file's mode crosses every writer

`COPY` gives the image file the mode of its build-context copy, so every
staged file's permission bits have to survive every hop, on both export
paths. Until 2026-11-23 an unmanaged payload's survived none past the
first, and until 2026-11-25 no carried `/etc` file's did: every member
packed 0644, which stripped exec bits from `/opt` scripts and made a
0600 `.env` or `sshd_config` world-readable. A mode is decided once and
then carried, never re-derived:

1. **Decided** by the ownership plan, `OwnershipPlan::staged_file_modes`:
   the plan's `mode & 0o777`, which already holds the clamp and the
   fallback narrowing (a group that falls back loses its group bits; a
   path recorded `Unknown` or not recorded is 0600). `u+r` is added (a
   rootless build cannot read a `0040` file) only where
   `PlannedPath::chmod_restores` holds, the same test the Ownership
   section renders its `chmod` from; a refused path, which no `chmod` can
   name, stages at its exact mode, `0000` included. `write_config_tree`
   (`render/configtree.rs`) stages each config-tree write and each
   quadlet unit under `quadlet/` (`staged_quadlets`) with it, or 0644
   for generated content the plan has no entry for.
   `bundle_unmanaged_files` (`render/unmanaged.rs`) stages each payload
   copied from the host with it through `PayloadModes`; a payload the
   plan does not cover (a `/srv` finding, which no `COPY` carries) keeps
   its host mode masked with `PAYLOAD_MODE_BITS`. The host file's own
   mode is never what ships when the plan has an answer.
2. **Packed** by `create_tarball` (`render/tarball.rs`) from the on-disk
   mode, masked with `PAYLOAD_MODE_BITS`, for regular files under
   `unmanaged/`, `config/`, `drop-ins/` and `quadlet/` (`is_staged_member`, compared
   by component), every member owned by uid 0. A staged file with no
   owner read bit is read under a temporary `u+r` and its mode put back
   (`read_member`), so a packer not running as root can pack it.
   Everything else packs 0644. **A writer that puts a file under `config/`, `drop-ins/` or
   `quadlet/` sets its mode**, or the operator's umask reaches the image:
   `write_tmpfiles_conf` sets 0644 on the `/var` fragment for this
   reason.
3. **Re-staged** by refine's `extract_payload_dirs_with_limits`
   (`session.rs`), which sets an extracted payload to its own plan's mode
   (`PayloadModes` over the projected snapshot), not the scan tarball
   member's, so a member packed wider than the plan is narrowed and its
   re-pack through step 2 keeps that.
4. **Applied** by `inspectah build`'s extraction (`build::extract_context`,
   the shared reader's `archive::extract`), which sets every regular
   member's build-context copy to the member's mode, masked the same way.

A directory carries its final mode from staging to the build context, as
a file does, and a directory `COPY` writes it. `render_all` and refine's
export set each staged directory's mode after its children are written
(`set_staged_directory_modes`), `create_tarball` packs each directory
member at that mode, setgid included, and `inspectah build`'s extractor
and refine's re-extraction of payloads apply a directory member's mode
after every member, deepest first (`DeferredDirectoryModes`), so a
restrictive directory still receives its children. The tarball walk stops
with an error naming a path it cannot read instead of leaving it out. A
file's special bits are never staged.
`unmanaged_files_stage_the_planned_mode_on_both_export_paths` and
`refine_narrows_a_payload_the_scan_tarball_carries_wider`
(`crates/cli/tests/unmanaged_redaction_test.rs`) check every hop for
payloads, a group fallback and an unrecorded file included; the guard fixture's `0600` config file
(`copy_source_exists_test.rs`) checks the config tree on both paths and
through `inspectah build`'s extraction.

**A staging tree is a `StagingDir`.** A staged directory can keep a
mode without the owner write bit (`0555`, `0500`), and
`tempfile::TempDir`'s drop then cannot empty it, says nothing, and
leaves the tree in `$TMPDIR`. Every temporary directory a tree is staged
or extracted into (the scan and aggregate render, refine's export and
its load of a scan, `inspectah build`'s extraction) is an
`inspectah_pipeline::staging::StagingDir`, whose removal first adds
`u+rwx` to each directory, walking without following links, and warns
on stderr when it still fails. `crates/cli/tests/staging_cleanup_test.rs`
checks that refine's export and `inspectah aggregate` leave their
`TMPDIR` empty.

Ownership crosses none of the four hops: every member packs as uid 0,
and no `COPY` has `--chown`, so a `COPY` lands every payload `root:root`.
Owner, group and special bits reach the image afterwards, through the
Ownership section's `chown`, `chown -h` and `chmod` after the users block, from the
same plan (skill `carried-file-ownership`). The `COPY` decisions are
grouped, never a per-file path check: a refused `COPY` carries nothing,
and a directory `COPY` carries a file whose own path would be refused,
along with anything else under it by path component. The "not copied"
FIXMEs read the same decision (`unmanaged::is_copied`), so a FIXME is
emitted only for a path no successful `COPY` carries, nested files,
directories and symlinks under a carried ancestor included. The `ln`
lines read it too: a symlink a directory `COPY` carries gets no `ln`
line, since no tree stages it for the `COPY`: it is a member of
`unmanaged-links.tar`, which the section's `ADD unmanaged-links.tar /`
unpacks after its `COPY` and `ln` lines, with its recorded target byte
for byte (skill `archive-extraction-confinement`). Every `ln` the
renderer emits is `ln -sfn`. The recorded target is the walk's
`readlink`, or, when that came back empty, the bundler's own `read_link`
of the link, which the bundler writes back to `link_target` after
`screen_link_target` and before `render_all`. The scan export renders
after bundling, and refine and `aggregate` render from the snapshot the
scan tarball carries, so all three see the recovered target; only a link
neither read could resolve gets the "recreate manually" comment. Without `-n`, `ln -sf` onto an existing
symlink to a directory follows it and creates the link inside that
directory (`current -> v2` becomes `v2/v2 -> v2`), in GNU and BSD `ln`
alike; `a_rendered_ln_replaces_a_link_to_a_directory_instead_of_following_it`
runs the rendered command to check. A real directory at the destination
still gets the link inside it; `-T` would fail the build instead, but is
GNU only. The ownership count reads the walk's `lstat` record in
`ownership.paths`, not the bundled copy, which has already lost the
special bits. Directories are not named, though `ownership.paths` holds
each one the walk entered that departs from `0755 root:root`. A change that starts carrying
ownership or special bits must shrink or remove this notice in the same
commit, or it reports a loss that no longer happens.

## The COPY invariant has two directions and they need different granularity

Learned 2026-11-04 by running mutations against both halves. Getting this
wrong in either direction produces a guard that is useless or that people
weaken.

- **Forward** (every `COPY` source exists) is checked **per COPY line**.
  A missing source stops `podman build` at that line, so each line is
  independently load-bearing.
- **Reverse** (every staged file is carried) is checked **per staged
  file, with directory-prefix matching**, and must not be checked per
  COPY line. The config tree is copied by root: `write_config_tree`
  returns the roots it materialized and the renderer emits one
  `COPY config/<root>/ /<root>/` for each, so deeper lines are
  redundant. `COPY config/etc/systemd/system/ ...` and
  `COPY config/usr/lib/bootc/kargs.d/...` can both be deleted with no
  observable effect, because `COPY config/etc/ /etc/` and
  `COPY config/usr/ /usr/` already carry those paths.

**The general lesson, which cost a wrong finding in a report before it was
caught:** a surviving mutant is only evidence of a coverage gap once you
have shown the mutation changes observable behaviour. A mutation that
deletes genuinely redundant code is an *equivalent mutant*, and the suite
is right not to fail. Check equivalence before writing the finding up.

## The same check against a real export

```
grep '^COPY ' Containerfile | sed "s/^COPY //" | while read -r line; do
  src=$(printf '%s' "$line" | awk '{print $1}' | sed "s/^'//; s/'$//")
  [ -e "$src" ] || echo "MISSING $src"
done
```

Run it on an extracted export before `podman build`. It costs a second
and names every missing source at once, where the build names only the
first.
