---
name: e2e-fixtures-are-hand-maintained
description: Where a Playwright or Vitest fixture can be recorded from the real handler on a small snapshot, it is (convergence spec § 9.4); the single-host presets and the units fixtures are recorded by `e2e_fixtures_test`, every single-host and aggregate fixture round-trips through its DTO (`fixture_round_trip_test`), the fixtures still written by hand describe an API the server may not serve, and `npm run test:e2e` can report green while its real-server coverage silently skips.
---

# Record a Fixture; Hold the Rest to the Types

The JSON files under `crates/web/ui/e2e/fixtures/` are what
`e2e/helpers/mock-api.ts` serves through `page.route()` in place of a
real refine server. Two rules from § 9.4 of the convergence spec govern
every fixture a frontend test reads:

- "Where a fixture can be recorded from the real handler on a small
  snapshot, it is, as `crates/web/tests/system_tuning_fixtures_test.rs`
  already records the single-host system-tuning bodies."
- "The touched components' Vitest tests read these fixtures, not
  hand-built objects."

**Recorded.** `crates/web/tests/e2e_fixtures_test.rs` builds each
single-host preset's small snapshot (`crates/web/tests/e2e_presets.rs`,
and `units_presets.rs` for the units scenarios), drives it through the
router with the requests the UI sends, and fails when a committed body
differs from what the router returns. It records
`single-host/view.json`, `view-with-groups.json`, `view-units-stock10.json`
and `view-units-kitchen-sink.json`;
`post-responses/{op,undo,redo,user-password}/success.json` (with
`_status`); the `exclude-undo-redo`, `group-exclude`, `group-ungroup`,
`local-user-delivery`, `repo-disagree-single-host`,
`repo-epel-single-host` and
`units-exclude-tmp-mount` sequences; and every Vitest units fixture
(`kitchen-sink`, `planted`, `stock10` and `stock9.units.json`, the six unit
fields of a recorded view). After a deliberate change, re-record and read
the diff:

```bash
UPDATE_E2E_FIXTURES=1 cargo test -p inspectah-web --test integration e2e_fixtures_test::
```

A spec asserts what the recorded body holds: when a backend change moves
a count or a Containerfile line, the spec changes with the recording,
and keeps asserting the behavior it tests. The preset's two modified
package files are site rows, listed without a collapsed group; a
package the scan excluded and nobody included is not listed, so the
preset has none.

**The units scenarios.** `units_presets::kitchen_sink` is the units
section of a driftify kitchen-sink scan of RHEL 10.2 with the `/etc`
files its plan reads: the local unit files, the service the local timer
starts and its `scheduled_tasks` description (without them the plan
declines the enable), and the WireGuard configuration with the redaction
finding that declines its instance. `units_presets::planted` adds one
record per case the scan lacks. Inputs no single scan writes (the `dup-*`
records twice, an orphan drop-in, a file where a drop-in directory is)
are planted in the snapshot, so the server's answer to them is what is
recorded. The scan's defaults come from `decide_host` (`crate::scanned`),
so the incompatible-service lock and the runtime-updater exclusion are
the scan's, not written by hand. One planted row cannot be recorded,
because no host holds it: a unit row for `data-demo.mount` beside its
own mount finding (a host's mount is a packaged unit with a state change
or the administrator's, never both). `systemd-units/load.ts` seeds it
from the recorded `watch-demo.path` row and changes only the name, kind
and unit file. A new planted case goes into the snapshot first; seed one
in `load.ts` only when no snapshot can produce it, and say why there.

The aggregate e2e fixtures are recorded too: `e2e_fixtures_test` merges
the three-host `aggregate-3` hosts and the `vendor` repo fleets in
`e2e_presets.rs` through `merge_snapshots` and `decide_fleet`, pins
`merged_at`, and records `aggregate/` (health, sections, aggregate view,
`software-aggregate-view.json`, whose language environments and
unmanaged files carry the section metadata the detail pane reads, and
`fleet-rows-aggregate-view.json`, twenty hosts with `jq` on 20/20,
included on 15, 3 by an edit, a drop-in file the units section decides,
`localtool` from no repo at `warn`, `tmux` whose hosts disagree on its
repo, and a compose file in two versions, sent in `containers`;
`fleetPackages` converts its
packages for the fleet `PackageList` tests, and
`variant-kinds-aggregate-view.json`, four hosts where `var-d` differs in
every kind of the convergence spec's § 9.2 table, with one file alike on
every host once its password is redacted, which
`VariantKinds.test.tsx` tests one case per kind from, and
`unit-states-aggregate-view.json`, three hosts holding `chronyd.service`
enabled, disabled and masked, whose row names each losing state with its
host, `not-carried-aggregate-view.json`, two hosts where only one holds
`rhc`, the auto owner of a unit enabled there, so the view's
not-carried rows and notice name it, `tmpfiles-owner-aggregate-view.json`,
two hosts carrying a tmpfiles.d line whose user and group neither knew,
`rpm-needed-aggregate-view.json`, three hosts with a package that needs an
RPM, one whose RPM the hosts cached and one from a disabled repo,
and `banner-aggregate-view.json`,
two hosts, flat, whose one
actionable variant item `/etc/app/z.conf` is listed after `/etc/app/a.conf`
and whose drop-in has two versions and no picker),
the chrony diff (`post-responses/aggregate-diff/success.json`), the
`vendor.repo` diff (`repo-file.json`) and the
`sequences/aggregate-toggle-undo/` and `sequences/repo-disagree/` steps
through the real ops, `sequences/fleet-reset/` (the chrony file moved to its
other version, then reset), `sequences/not-carried-fleet/` (the not-carried
fleet after `rhc` is included), `sequences/rpm-needed-fleet/` (the
rpm-needed fleet after its two local installs are included, then after the
disabled repo's file is excluded; and, from the first of those, after an RPM
is uploaded for `vendor-tool` and then removed, with the upload's answer in
`post-responses/upload-rpm/fleet-matched.json`), `sequences/rpm-needed-single-host/` (one
of that fleet's hosts scanned alone, then after the same exclusion), and
`sequences/value-rows/` on the variant-kinds
fleet: its tuned profile's other value selected while the row is off,
then its `/srv/www` file-context rule included with the acknowledgement,
each with its op answer (`post-responses/op/value-row-select.json`,
`fcontext-include.json`). A script-converted fleet body can hold counts no
merge gives (a path present on fewer hosts than its versions cover), so
re-record rather than edit. The Vitest aggregate component tests start
from these rows and the recorded `*.aggregate-view.json` bodies under
`ui/src/__tests__/fixtures/system-tuning/` (`recordedRows.ts`), and so do
the aggregate client and search tests. A test of an op flow serves the
recorded step after each op, undo or redo, as `AggregateApp.repo.test.tsx`
does with `sequences/repo-disagree/`; it never builds the next view by
applying the op itself, which is a second copy of the server's rules.

**The axe pass for the fleet flows** is `a11y.spec.ts`'s "the fleet
flows" block, on these recordings: every WCAG 2.0 to 2.2 A and AA rule
and best practice, colour contrast included, every impact, no rule
disabled, scoped to the shared control (`[data-testid="disposition-control"]`),
the confirmations and the read-only per-host disclosure. Whole fleet
pages, every section in both themes, are `fleet-lists.spec.ts`'s. A scope selector that matches nothing makes axe
pass vacuously, so the helper asserts each one matches first.
`errors/` and `single-host/sections.json` are unchanged.

**Every single-host and aggregate fixture round-trips.** `crates/web/tests/fixture_round_trip_test.rs`
deserializes each recording and each fixture `manifest.json` types as
`ViewResponse`, `OpResponse`, `ContextSections`, `AggregateViewResponse`
or `AggregateDiffResponse` into its type,
serializes it again and compares, so a missing always-sent field or a
retired one fails there (see
[web-disposition-contract](web-disposition-contract.md)). A body still
written by hand that is in a retired layout does not deserialize: convert
the changed fields by script, then `UPDATE_ROUND_TRIP_FIXTURES=1 cargo
test -p inspectah-web --test integration fixture_round_trip_test::`
writes it as its type serializes it, and read the diff.

**Earlier drift in the hand-written fixtures**, which recording ended
for the presets above and which a fixture still written by hand can
repeat:

1. **Section ids disagree with the server.** `single-host/sections.json`
   lists nine section ids; `build_web_sections` emits eight, and only
   two names are shared between the two lists. `empty_reason` in the
   fixture is free-form prose; the server emits fixed tokens
   (`zero_drift`, `data_unavailable`) that `VersionChangesTable`'s
   `copyMap` depends on.
2. **A whole route can be missing from the mock map and nothing notices
   until the suite is actually run.** An unmocked `/api/*` fetch falls
   through to `vite.config.ts`'s proxy to 8642, and with nothing there
   the empty response makes `App.tsx` show "Failed to load" instead of
   the UI under test. `/api/groups` was missing this way until
   2026-11-21 and failed about half the suite. `applyMockApi` now serves
   it on every preset from the recording
   `src/__tests__/fixtures/system-tuning/files-no-tuned.groups.json`,
   which `system_tuning_fixtures_test` holds to the real handler; the
   handler's answer does not depend on the session. A spec that wants a
   narrower sidebar still registers its own `page.route` after
   `applyMockApi`, and that one wins.
3. **A hand-written view row can crash the app.** The single-host view
   fixtures once carried the retired `include` bool instead of
   `disposition`, so `isIncluded` in `src/api/disposition.ts` threw
   inside `MainContent` and the page went blank a moment after the stats
   bar rendered. A `beforeEach` that waits for `.inspectah-statsbar`
   still passes; the next locator then times out. When a mocked spec
   times out on an element that should be there, capture
   `page.on("pageerror")` before anything else.
4. **A hand-written triage tag read as a bucket it did not say.** The
   view fixtures wrote a single-host triage as `{"mode": "single_host",
   "baseline": "<bucket>"}`; the server writes the bucket as the key,
   `{"mode": "single_host", "<bucket>": null}`, and `extractTriageBucket`
   reads the key, so every such row showed as baseline and the specs
   expected a "Routine" group the server never sends for a modified
   file.

**A fixture edit changes a Rust snapshot.**
`crates/web/tests/fixture_structure_test.rs` snapshots several of these
files with insta, so adding a field to a view fixture breaks it. A
fixture-only commit is gated like any code commit, so the pre-commit
hook's `cargo test` refuses it while the snapshot is stale. After any
fixture edit, run the test yourself first and review the snapshot diff:

```bash
cargo test -p inspectah-web --test integration fixture_structure_test::
```

**A new always-present view key goes into every view fixture.**
`fixture_round_trip_test` refuses a view fixture without it. Re-record
the presets (`UPDATE_E2E_FIXTURES=1`) and the system-tuning sessions
(`UPDATE_SYSTEM_TUNING_FIXTURES=1 cargo test -p inspectah-web --test
integration system_tuning_fixtures_test::`), add it by script to a view
fixture still written by hand, and read the diffs. A key skipped when
empty or absent (`default_target`, a unit row's `also`) needs neither.

**A view fixture's Containerfile preview follows its
`local_user_delivery`.** Under `provisioning` the kickstart and
blueprint create local users, so the preview has no users block; only
`sequences/local-user-delivery/01-after-image.json` (`image`) has the
`groupadd` and `useradd` lines. A preview copied from one into the other
makes the switch look like it changes nothing.

**The compensating control named in `fixture_structure_test.rs`'s header
is nominal.** That file says Rust-type compatibility is "proven by
[the] real-server smoke tests" — `e2e/smoke-integration.spec.ts`. Those
tests `test.skip` every case in a per-test `beforeEach` (the API
endpoints block and the UI interactions block) when nothing answers
`http://127.0.0.1:8642/api/health`, which is the normal state for a
local run. (With `CI` set the spec throws instead of skipping, so a dead
backend fails there; a local run stays quiet.) **A skipped suite
exits 0.** Playwright prints `N skipped` on its own line, but a run
with zero tests passed still exits 0 and looks green to anything that
checks only the exit code. Read the `skipped` line in the output
explicitly, every time, and report it separately from `passed`. Treat a 100%-skipped file as a different fact
than a 100%-passed one, not as the same green.

## Running the Suite the Way CI Does

CI runs the mocked specs and `smoke-integration.spec.ts` in one step,
with `CI` set and a refine server on 8642 over
`testdata/e2e-fixture.tar.gz`. `CI` means one worker and one retry, and
`failOnFlakyTests`: the retry only records a trace, and a test that
passes on it still fails the run, so a summary line reading `1 flaky`
is a red run, not a green one. To reproduce it, from the worktree root:

```bash
cargo build -p inspectah-cli
./target/debug/inspectah refine --open=false testdata/e2e-fixture.tar.gz < /dev/null &
cd crates/web/ui && CI=1 npx playwright test
```

Two things bite a second run:

- **refine autosaves beside the tarball.** The run leaves
  `testdata/.inspectah-session-e2e-fixture.json` (gitignored), and the
  next `refine` over that tarball asks Resume, Start fresh or Quit. With
  stdin at `/dev/null` it reads that as Quit and exits, so nothing
  answers on 8642. Move the file aside before restarting the server. CI
  starts from a clean checkout and never sees it.
- **The smoke spec mutates the server.** Its UI half toggles a package
  and undoes it, so a second run against the same server starts from a
  different timeline. Restart the server between runs.

The suite takes about a minute in CI mode on a laptop. A run that takes
much longer is timing out on something, not running slowly.

## The Recorded Alternative

`crates/web/ui/src/__tests__/fixtures/system-tuning/` is the opposite
kind: `crates/web/tests/system_tuning_fixtures_test.rs` builds each
session with the collector-driven sysctl hosts, serves it through the
real router, and fails when a committed `<session>.<endpoint>.json`
differs from the body the handler returns. After a deliberate DTO
change, re-record and review the diff:

```bash
UPDATE_SYSTEM_TUNING_FIXTURES=1 cargo test -p inspectah-web --test integration system_tuning_fixtures_test::
```

**The `row-families` session** (`crates/web/tests/row_families.rs`)
holds one row of every single-host family the convergence spec's § 9.2
lists: an included and a locked unit, an ordinary and a full-shadow
drop-in, a `warn` package, a decided, a shadowed and an advisory config
row, a quadlet, a flatpak, the tuned profile, the default target, a
language environment, an unmanaged file, a cron file under `/etc`, a
personal crontab the export carries and one it cannot, a collected timer
and an account. It is recorded at `health`, `groups`,
`view` and `sections` (`/api/snapshot/sections`, the reference rows with
their `decision`). `row-families-crontab-excluded.op.json` and
`row-families-crontab-undone.view.json` are the same host after the
carried crontab is switched off, and after that is undone.
`decision_surface_test.rs` reads the same snapshot through the router.
Vitest reads the recordings through
`src/__tests__/fixtures/recorded.ts` (`recordedView`,
`recordedSections`, `recordedOp`), and `src/test-utils/recordedRows.ts`
has one accessor per row family (`recordedUnit`, `recordedDropIn`,
`recordedPackage`, `recordedConfig`, `recordedQuadlet`,
`recordedLanguageEnv`, `recordedContextItem` and the rest). A component
test seeds its row from the recorded row of the same family and
overrides only the fields it tests; `decidedRow` and `lockedRow` give the
decision fields of a recorded included, excluded or locked row when the
decision is what it varies. Never build a row object by hand.

**The `mounts` session** (`mounts_session` in
`system_tuning_fixtures_test.rs`) is a host's storage for the Mount
points tests: fstab `/` and `/boot`, two swap lines with mount point
`none`, a repeated line, a CIFS mount with `credentials=` and a long
option string, and a device given by a long `/dev/disk/by-id/` path;
`/` and `/boot` mounted at scan time; no LVM volumes, so the LVM group
is sent empty. It is recorded at the same four endpoints as
`row-families`; `StorageSections.test.tsx` and `e2e/storage.spec.ts`
serve it whole. The `/var` rows are in `row-families`.
`fixture_round_trip_test` round-trips every recording too.

**The Scheduled Tasks sessions** are built in
`crates/web/tests/scheduled_hosts.rs` from the RHEL 10 scan in
`testdata/fixtures/gate-b`. `scheduled-rhel10` is that host without the
sections the page does not use, recorded also after `cronie` is excluded
and after local users are created in the image, each then undone.
`scheduled-kinds` has every kind of row a single host can show, a cron file
and a crontab of seven jobs, and a masked `crond.service` whose unit row
starts excluded, so including it (`-crond-masked.op.json`) makes nothing
run any cron job. `ScheduledTasksPage.test.tsx`,
`e2e/scheduled-tasks.spec.ts` and `e2e/focus-return.spec.ts` serve them.

The `kernel-arguments` session is recorded after each op its rows send
(`kernel-arguments-nosmt-excluded`, `-edited` and `-discarded`, each an
`.op.json`) and through Undo, Redo and reset (`-undone`, `-redone` and
`-reset`, each a `.view.json`); the recorder checks that each answer is
also the view the session serves next. `MainContent.kernel-arguments.test.tsx`
answers its ops with them, and `KernelArguments.history.test.tsx` serves
them in a full `App`, driving the editor and the page's Undo, Redo and
Reset.

Anything run-specific in a body has to be pinned at the input, not
scrubbed from the output: the fleet merge writes the wall clock into
`aggregate_meta.merged_at`, which `/api/health` reports, so the
aggregate session sets it to a constant before the session opens.
Prefer this pattern for any new fixture a frontend test loads. A
browser test that needs the packages view with real rows can serve one
of these recordings as `/api/view` and override only the fields it
varies, as `e2e/not-carried.spec.ts` does with `files-no-tuned`; its
`.groups.json` also gives the sidebar real section links to click. A
recording can also be taken after ops: `machine_state_host_with_overrides`
applies `SetInclude` to the session before recording, which gives
`e2e/machine-state.spec.ts` and the Vitest tests a real "after the op"
view to answer `/api/op` with.

The repo ownership sessions record one host with a repo per control and
an owned file or key per export state: `repos` (scanned),
`repos-excluded` (after excluding `custom`, `a` and `baseos`, so a key is
kept by another repo and `site-tool` loses its route) and
`repos-aggregate` (the aggregate view of a fleet that narrows a repo's
file out). `RepoBar`, the repo-owned Configuration rows and
`e2e/repo-ownership.spec.ts` read them. **A recording served as the
answer to an op needs a newer `generation` than the view on screen.**
`useView` keeps the view with the newest generation, and every recording
starts its own count, so a test that serves one recording after another
renumbers the second (`e2e/repo-ownership.spec.ts`'s `renumbered`), or
the page keeps showing the first and the test reads stale rows.

**The units sections body is a real-host recording.**
`e2e/systemd-units.spec.ts` serves the recorded kitchen-sink view with
`single-host/sections-units-kitchen-sink.json`, the sections body of one
refine session over a driftify kitchen-sink scan of a real host, cut to
`units` and `scheduled_tasks`. Its `myapp-report.timer` row is the unit
row the view holds. It was recorded before `scheduled_tasks` had groups, and
its rows were put in groups by hand, with no jobs on the cron rows; take the
next one from a current build. Rules for taking or changing a real-host body:

- Check the body before committing, and leave out every row that names an
  account of the scanned machine. In a sections body these are an `at` job
  (its owner and home directory) and a per-user crontab (its spool path
  `var/spool/cron/<account>`); the account is in the `id`, `title`,
  `subtitle`, `detail` or `searchable_text`. The sensitive-tarball hook
  checks tarballs only, so nothing else catches it.
- `/api/health` returns an empty hostname at schema 28, so a test that
  searches for the host name needs the scan's output directory name.
- The preset `sections.json` cannot serve the units section: it lacks
  `scheduled_tasks`, and the preset view's two unit rows are not a units
  scenario.

## See Also

- `process-docs/skills/full-workspace-verification-gates.md` — the
  adjacent gotchas in running `cargo clippy`/`cargo test` at full
  strictness, and telling a slow run from a hung one.
