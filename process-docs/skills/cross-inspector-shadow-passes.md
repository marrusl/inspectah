---
name: cross-inspector-shadow-passes
description: Where a file lands in two inventories with two dispositions, one of them must be marked Inventory at collect time -- in its own pass, below finalize_cross_inspector, never inside a sibling pass's early returns; the repo pass runs again after redaction and after an aggregate merge, and load checks it. Masks are states and an administrator's storage unit file is a config entry, so neither is in units.drop_ins. Also: absence from units.state_changes is not an exclusion.
---

# Cross-Inspector Shadow Passes

Several collectors write into overlapping path space. The `/etc` walk
records a file into `config.files`, and the units inspector records the
same drop-in (`<unit>.d/*.conf`, for a unit of any kind) or full unit
shadow into `units.drop_ins`. The double-listing is deliberate: each
section needs the data.

Two kinds of file under `/etc/systemd/system` are not in
`units.drop_ins`, so no pass shadows their config entries:

- **A mask is a state, not a file.** A `/dev/null` link or a zero-length
  unit file is recorded as a `Masked` state change and nothing else, and
  carried only as `systemctl mask`. Earlier releases also recorded a
  masked unit as an empty full shadow.
- **An administrator's storage unit file belongs to config.** A mount,
  automount or swap unit the administrator wrote is a mount finding
  (advisory only, never a `systemctl` line), and its unit file stays an
  ordinary config entry, carried on that row's own decision.

The kernel/boot inspector also reads `/etc/sysctl.d/` files into
`kernel_boot.sysctl`, but that section only explains: it owns no
disposition and writes nothing to the export, so it needs no pass. A
section that only records what the host had does not compete for a
carriage decision.

What is not safe is **two live dispositions over one carriage
decision.** The renderer picks one writer per output path, so the other
disposition becomes a control that lies:

- `render/configtree.rs` subtracts unit-owned paths from the config
  tree **unconditionally** (today `owned_elsewhere`, read by
  `staged_writes`), while the drop-ins writer skips excluded
  entries. Config included plus drop-in excluded wrote the file to
  neither tree with the config checkbox still checked; config excluded
  plus drop-in included shipped it anyway. Measured end to end on a RHEL
  9.8 host, 2026-11-01, with `x-export-warnings: []` in every case.

`owned_elsewhere` subtracts a path only because another section records
that path. Never subtract by directory: a prefix is not proof that
anything writes the file. The stager used to drop every config entry
under `/etc/containers/systemd/`, while the containers inspector records
only top-level files with a quadlet extension, so quadlet drop-ins
(`<unit>.d/*.conf`), files in subdirectories and stray files reached the
image in no form on both export paths, as did every file there when the
containers section was not collected. Only `quadlet_units` paths are
subtracted now; the rest is configuration. Tested in
`copy_source_exists_test.rs`.

## The rule

The section that materializes the file owns the decision. Every other
section's entry for that path is marked informational with
`shadowed_by` set, **at collect time**, in
`pipeline::collect::finalize_cross_inspector`.

Doing it there and not in the renderer is what makes it stick: the
refine session refuses `SetInclude` on an inventory item with
`InventoryNotToggleable`, so the bad state is unreachable from the web
and CLI surfaces alike rather than merely warned about downstream.
`orchestrate.rs` is the wrong home — the production `scan` command calls
`collect()` directly and never `run_pipeline()`.

## The trap: a pass inside another pass's early returns

`finalize_cross_inspector` is a **dispatcher**. It calls each pass
unconditionally and holds no logic of its own:

```rust
pub fn finalize_cross_inspector(snapshot: &mut InspectionSnapshot) {
    shadow_unit_owned_paths(snapshot);
    shadow_repo_owned_paths(snapshot);
}
```

Two passes: `shadow_unit_owned_paths` (`ConfigShadow::Units`) and
`shadow_repo_owned_paths`, which calls core's
`repo_ownership::settle_repo_ownership` (`ConfigShadow::Repositories`):
every config entry at the destination of an `rpm.repo_files` or
`rpm.gpg_keys` entry becomes inventory, a repo file or key no repo op
can carry is excluded, and every config entry at a rejected key's path
takes that key's placeholder as its content. A sysctl pass sat beside them until sysctl files
became ordinary config entries. Each pass owns its own missing-section
`return`s, and each is its own function called from the dispatcher,
never appended to another pass's body.

The repo pass also runs **after** collection, because a shadow set at
collect time does not survive two later stages: `finish_scan` runs it
again after redaction, which rewrites repo content and can leave a key
no stored repo file names, and `merge_snapshots` runs it once after every
section is merged, because the config merge clones one host's entry per
content variant and repo files and keys pick their representatives
independently. `InspectionSnapshot::load` checks the result
(`check_repo_ownership`) and refuses a snapshot that breaks it, with one
exception. inspectah's own COPR repo file may sit at one path as a config
row and a repo file row, unshadowed, when the config row is `Locked {
inspectah_own_repo }`, its path passes `is_inspectah_own_repo_path`, and
a repo file row at the same destination carries the same lock
(`own_repo_pair`). The lock already keeps the file out of the image, and
the convergence spec's § 7.1 lock table allows the pair. The exception is
in the check only: settlement still shadows that config row like any
other, so both outcomes load. Do not widen it to the lock alone (a
locked config row with no matching locked repo row, or at another path,
is still refused), and do not drop it to restore the rejection. Both
passes compare paths by `Destination` (through core's
`shadow_matching_config_entries`), so an ostree scan's relative
`etc/...` spelling and a `//` path are shadowed too. When the body of
`finalize_cross_inspector` **was** the old sysctl pass, a second pass
appended to it would not have run on any host that took one of that
pass's early returns, which was most of them. Nothing would report it:
the annotation's absence looks exactly like "no overlap on this host,"
no warning fires, and the export is merely wrong.

Each pair of passes has one unit test per direction in
`collect::finalize_tests`: each pass runs on a host where the other
returns early (`the_repo_pass_runs_where_the_units_pass_returns_early`
and its mirror).

## Name the variant for the set, not the field

`ConfigShadow::Units`, not `ServiceDropIn`: `units.drop_ins`
carries full unit shadows under `/etc/systemd/system/` as well as
`*.service.d/*.conf`, and a name describing the field would promise less
than the variant owns. This is the same defect as the earlier
`is_systemd_unit_alias`, which was named for aliases while testing for
something broader.

`ConfigShadow` is matched exhaustively in
`refine/projection/types.rs::config_ref_summary`; the compiler finds it,
but a new variant always needs a real summary string there, not a
catch-all arm.

## Testing an overlap

A verdict-only or tree-only assertion misses half of this class. For an
overlapping path, drive **all four combinations** of the two toggles
through `RefineSession` and assert on the staged file tree **and** the
Containerfile. Assert the contract, not a fixed table: *every decision
the session accepted is one the export obeys*, and exactly one of the
two toggles is accepted. A table of expected outcomes passes against the
buggy code, because carriage already followed the owner's disposition —
what was broken was that a second control was also accepted.

Use collector-produced input: `MockExecutor` plus the real inspectors
through `collect()`, as `crates/cli/tests/units_scan_test.rs` does,
over the `UnitHost` builder in `crates/cli/tests/support/unit_hosts.rs`.
No JSON fixture in the repository had a
non-empty `units.drop_ins` before that test, which is why this
survived a 26-task review cycle and two whole-branch reviews, and a
hand-built fixture is free to encode a layout the collectors cannot
produce.

## Shadowing moves the control; the surfaces have to follow it

Marking an entry `Inventory` only makes the bad state unreachable. On
its own it leaves a row whose checkbox vanished and nothing naming what
replaced it, which is a functional answer and not a usable one. Each
surface has to name the new owner and route to it.

Two things are easy to get wrong here:

- **There is no subtitle to wait for.** `CONTROLLED_IN_SERVICE_DROP_INS`
  is unreachable for a service shadow: only `project_ref_kernel_boot`
  builds a `RefConfigRef`, and a drop-in's `ConfigCategory` is `Other`,
  so it never enters `customizations_from_config`. Render the owner
  label from `shadowed_by` directly.
- **The owner row may not render at all.** A drop-in reaches
  `units.drop_ins` whenever the file exists, but its unit reaches
  `units.state_changes` only when the unit's enable state diverges
  from its preset. A unit at its preset state therefore has a drop-in
  and no parent service row, and the web `ServiceSection` nested
  drop-ins under their parent, so the owning row rendered nowhere. That
  is the common case, not an edge one. Before pointing an operator at an
  owner, check the owner is on screen.

The join key needs no new field: `unit_dropins[].path` is the same
string `shadow_matching_config_entries` matched on. `shadowed_by` is
`skip_serializing_if = "Option::is_none"`, so a TypeScript mirror
declares it optional and never `null`.

## Absence from `state_changes` is not an exclusion

The same preset fact bites a second time, one layer down, and this one
cost the operator the file.

`session.rs` guarded `SetInclude(DropIn, true)` by requiring the parent
unit to be an **included** `state_changes` row. A unit at its preset
state has no row at all, so the test could never pass, and the drop-in
switched off once stayed off for the rest of the session. Exclusion was
unguarded, so the sequence was reachable in one click. The comment above
it said "cannot include a drop-in when its parent service is excluded",
which is a different and correct intent that the predicate did not
implement.

Write the predicate as the positive test for the state you mean to
refuse:

```rust
let parent_excluded = svc_section.state_changes.iter().any(|s| {
    s.unit == dropin.unit
        && matches!(
            s.disposition,
            Disposition::Decided { include: false, .. } | Disposition::Locked { .. }
        )
});
```

Three things make the narrowed guard the right one, all measured on RHEL
9.8, 2026-11-01:

- **A drop-in whose parent carries no `systemctl enable` line is not
  broken.** Built the exported Containerfile and looked:
  `/etc/systemd/system/multi-user.target.wants/chronyd.service` comes
  from the base image's own preset, the drop-in sits beside it, and
  `systemctl is-enabled` reads `enabled` — the host's state, reproduced,
  with inspectah emitting nothing for that unit. There was no hazard to
  protect against.
- **The export cannot tell "no row" from "excluded row" anyway.**
  `plan_units` filters `state_changes` by `is_included()`, so both
  produce the same Containerfile.
- **What the guard really protects is the cascade.** `SetInclude` on a
  `Unit` sets every drop-in for that unit to the same disposition, so
  re-including one drop-in alone would undo the operator's parent
  decision for a single file. That is a decision-model conflict, not an
  export defect, and it is the only state worth refusing.

The cascade is also the answer to a question that looks open from the
source: the web owner badge reads `unit_dropins[].include`, so it
cannot report "Owner included" under an excluded parent — the cascade
has already set it false. Measured through `/api/view`.

## Known and unmeasured

Only the service case above has been measured. A read of the source
suggests the same or related failures for quadlets
(`containers.quadlet_units`, subtracted from the config tree whatever
the quadlet's own disposition). It has no host measurement. Repo files
and GPG keys left this list with the `Repositories` shadow: the stager's
yield rule no longer lets an included config twin outvote the repo
toggle, and `crates/cli/tests/repo_ownership_test.rs` drives both
controls through collector-built hosts. Local systemd timers are no longer on this list: the stager
has no local-timer writer, so a local timer's file is staged only by its
config row, or its drop-in row for a full shadow. **Do not fix one from a source trace**:
this subsystem has produced a chain of confident, wrong conclusions
reasoned from unverified premises. Measure first.

## See Also

- `crates/pipeline/src/collect.rs` -- `finalize_cross_inspector` and the passes
- `crates/core/src/types/config.rs` -- `ConfigShadow`, `ConfigFileEntry::shadowed_by`, `shadow_matching_config_entries`
- `crates/core/src/repo_ownership.rs` -- `repo_ownership`, `settle_repo_ownership`, `check_repo_ownership`
- `crates/pipeline/src/render/configtree.rs` -- `owned_elsewhere` and `staged_writes`
- `crates/cli/tests/units_scan_test.rs` -- the four-state regression test, and both legs of the drop-in guard
- `crates/refine/src/session.rs` -- the `ItemId::DropIn` arm of `SetInclude` validation, and the `ItemId::Unit` cascade
- `real-host-validation-runs.md` -- why measurement beats fixtures here
