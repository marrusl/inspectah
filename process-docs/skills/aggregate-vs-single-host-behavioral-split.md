---
name: aggregate-vs-single-host-behavioral-split
description: Aggregate (merged) and single-host snapshots follow different rules for leaf filtering, redaction state, and Containerfile generation. Code that ignores this distinction silently produces wrong output.
---

# Aggregate vs. Single-Host Behavioral Split

inspectah operates in two modes determined at snapshot load time by
`aggregate_meta` presence in the `InspectionSnapshot`. `RefineMode::Aggregate`
vs `RefineMode::SingleHost` is set in `crates/refine/src/session.rs`.
Code that does not check the mode produces silently wrong results.

## Key Behavioral Differences

### 1. Leaf filtering is single-host only (by design)

Leaf-only package filtering (showing only user-installed packages, hiding
auto-dependencies) applies only to single-host snapshots. Aggregate snapshots
skip leaf filtering deliberately — aggregate mode uses prevalence-based
intersection (strict consensus) to filter packages instead. Per-host leaf
data still exists in each constituent snapshot, but the refine view guard
at `session.rs:1912` disables the leaf filter when `is_aggregate_snapshot`.

Guard: `pkg.aggregate.is_some()` disables leaf-only filtering for
Containerfile generation. The refine session skips leaf filtering when
`refine_mode` is `Aggregate`.

### 2. Redaction state does not propagate through aggregate merge

Aggregate merges set `merged.redaction_state = None` (per-host state is
dropped). But boolean flags propagate with `any()` semantics:
`sensitive_snapshot`, `preserved_credentials`, `preserved_ssh_keys`,
`preserved_subscription`. Check these booleans, not `redaction_state`,
on aggregate snapshots. See `crates/core/src/aggregate/mod.rs` line ~125.
For "was redaction skipped", call `InspectionSnapshot::is_unredacted()`,
which reads both `redaction_state` and `redaction_skipped`.

### 2b. A fleet's `meta` names no host

A fleet keeps each host's metadata as its own record,
`aggregate_meta.hosts`, in host order beside `aggregate_meta.hostnames`:
the host's label, `name_source` (`detected`, `override` when the
host's `hostname_source` is `INSPECTAH_HOSTNAME`, or `unnamed` for a label the merge gave a host
with no name) and the rest of its `meta`. The fleet's own `meta` holds
only `aggregate_source`, so `meta["hostname"]`, `timestamp` and the scan
scope keys are absent on an aggregate. A renderer that wants "the
snapshot's name" branches on `aggregate_meta` and uses the fleet's
`label` (the HTML report, the refined export's file name); one that would
present a host's name as the fleet's says something per host instead
(the kickstart) or nothing (the README). Never read one host's record
as the fleet's.

### 3. Containerfile rendering diverges

Single-host: `RUN dnf install -y` names the leaves in `leaf_packages`,
the carried unit owners, and locked and anaconda packages.
Aggregate: the merge keeps every package's row and writes the fleet's
leaves to `leaf_packages` (explicit on every host with leaf data that has
them), so the aggregate's install line takes the same path. Refine opens
an aggregate with its `leaf_packages` as written, so a refine export of an
untouched aggregate names what the aggregate tarball names.

### 4. Cross-inspector invariants established at collection do not survive the merge

Anything one inspector pass reconciles across sections holds per host and
**stops holding in the merged snapshot**. `merge_snapshots()` calls each
section merger independently (`crates/core/src/aggregate/mod.rs:240-255`);
no pass reconciles a config entry against the kernel, service, or container
section afterwards. Three properties combine to break the invariant:

- Config variant identity hashes **content**, not disposition
  (`crates/core/src/aggregate/merge.rs:119-125`). Two hosts with byte-identical
  files land in one variant group however they were dispositioned.
- A config row with no payload holds no variant (spec § 6.1): an unread
  copy (`ContentNotCaptured`) and a cross-tree symlink placeholder
  (`CrossTreeSymlink`) both have empty `content`, which hashes like a
  genuinely empty file. `ConfigFileEntry::content_captured()` is false for
  both, and the placeholder's `content_variant_key` is `None`, so it groups
  by its whole row, apart from content variants and from unread copies.
  Its host stays present through `aggregate_hosts`. A new no-payload row
  kind needs the same treatment or it votes for the empty variant.
- A single-content group clones the **lowest-host-index** entry with its
  disposition (`merge.rs`). The merge writes no include. `decide_fleet`
  replaces a decided or locked row's disposition with the fleet's (§ 5
  below) and keeps an informational one, so whether a merged row offers a
  decision is whichever kind the first host happened to contribute.
  Its `kind` and `package` are the first host's too: a path unowned on
  the first host and a modified `%ghost` config on another, with equal
  bytes, merges as one unowned row with no package.
- The other host's section entry survives in full alongside it, including
  fields the renderer keys off.
- Merged `rpm.file_ownership` is the **union**: one entry per package
  name, holding every path any host's copy owns, in host order. Versions
  differ between hosts, so one host's list can lack a path another's
  ships. A reader that needs a path's owner on any host, such as the
  not-carried changed-files join, reads it there rather than from a
  merged config row's `package`. A reader that needs what the image's
  version ships cannot get it from either: the merge knows no image
  version. The directory first-layer pass therefore trusts the union
  only for a package every host recorded at one payload (its merged
  row's `other_payload_counts` is empty), and makes the directory
  otherwise (`carried-file-ownership.md`).

Worked example: System Tuning, a section that exists in both modes with
mode-specific content. The sysctl explanation (effective values, runtime
drift, vendor files replaced) is true of one host's files and one host's
kernel. An earlier per-key sysctl merge picked one host's view as the
fleet's whole-struct winner, so the aggregate presented one host's
explanation as the fleet's. Now `merge_kernelboot_sections` sets
`kernel_boot.sysctl` to `None` (`crates/core/src/aggregate/merge.rs`),
and `render::sysctl_report::sysctl_report` checks `aggregate_meta`
**before** it looks at the section, returning `SysctlReport::Aggregate`.
The audit, the HTML report and the refine `SysctlPanel` all format that
one result, so on an aggregate each says the one fleet line
(`AGGREGATE_LINE`) and never "unavailable". The section itself stays
reachable in both modes: single-host refine renders the tuned rows and
the panel through `SystemTuningSection`, aggregate refine renders the
aggregate tuned rows and the same panel (`AggregateApp.tsx`). The sysctl
files themselves need nothing from the kernel section to merge: they are
config entries, merged by path with a variant per differing content.

The pattern: when a section's content is a per-host fact, do not merge
it into a winner. Drop it in the merge and branch on the mode once, in
the model every surface reads, before testing the section for absence;
otherwise an aggregate reads as a host whose collection failed.

Before relying on a cross-section invariant in a renderer, ask whether it was
established in `finalize_cross_inspector` (collection boundary, per host) or
after the merge. Only the latter holds for aggregate output.

### 5. A fleet's defaults come from every host's contribution, not from the merged row

`decide_fleet` (`crates/pipeline/src/defaults/fleet.rs`) applies spec
§ 4.6's steps in a fixed order, and a step that marks an item final (nothing
to carry, a lock, machine state, a content or presence exclusion) is never
changed by a later one. What it reads, and what is easy to get wrong:

- **An item is every merged row with one `RowKind` and identity key**, all
  its content variants together. Its winning row (`Selected` or `Only`)
  carries the item's one disposition; every other decided row of the item
  is excluded with the same reason (spec § 6.2, "One disposition per
  path"). Never decide a variant on its own `count`: a config on every host
  whose hosts all differ has every variant at `count < total`.
- **Presence is `aggregate_count`** (every host with a row at the path,
  unread copies and placeholders included), or `count` on a kind with no
  variants. `ItemTally` (`crates/core/src/aggregate/advisories.rs`) is the
  one reading of an item's rows; use it rather than reading prevalence
  fields again.
- **Host agreement reads `MergedFacts`' contributions**, never the merged
  row's disposition, which is only the first host's. A host whose copy
  could not be read and a placeholder host contribute no decision and do
  not veto (decision 27). An untouched host contributes its host-fact
  reason (or `runtime_updater`), and an edited host its include. The row
  carries the excluding hosts' one reason, or
  `not_included_on_every_host`.
- **The per-host content rule and the winner advisories are two
  predicates.** `RowKind::takes_per_host_rule` names the kinds § 6.2's rule
  can exclude (every content-variant kind, language environments
  included, the § 6.8 payload kinds, unit state, the value lists);
  `RowKind::shows_winner_advisories` adds the informational
  NetworkManager, firewall and kernel-module rows, whose advisories § 6.8
  keeps for display. A package is in neither: a version that differs on
  every host is not per-host content.
- **A one-payload kind keeps every payload's count**
  (`AggregatePrevalence::other_payload_counts`), so `tied_winner` works
  for cron jobs and the other § 6.8 kinds as for variants.
- **A unit's state row follows § 6.4, not host agreement.** The merge
  votes every host that has the unit, a host at its preset from its
  inventory (`preset_votes`), and that host contributes no decision, so
  a preset host never vetoes. An untouched state row skips step 6 and is
  decided in step 8 by whether the unit will exist in the image: its
  package (`export_installs(..).possible`) or its own `/etc` file, as
  staged. The pure rule is `core::defaults::rules::decide_fleet_unit_state`;
  `fleet.rs` only computes the `UnitFileSource`. Details:
  `unit-install-state.md` § Fleet merge.
- **Carry advisories are computed, never stored**: `item_advisories` reads
  them from the merged rows (§ 3.4 rule 2).
- **Refine decides no default on any snapshot.** `load_for_refine` and
  `RefineSession::new` run no default pass on a fleet or a single host,
  and no prevalence gate: they only refuse a snapshot whose locks
  contradict the lock rules (`check_locks`). An untouched refine export
  of a fleet equals the aggregate tarball over spec § 12.2's manifest
  (`aggregate_tarball_equals_untouched_export`), so both write
  `render_all`'s tree, `aggregate/variants/` included
  (`render::aggregate_variants`), and the aggregate command adds nothing
  of its own to the Containerfile. A test fixture that hand-builds a fleet
  must write what `decide_fleet` would: one disposition per path, on the
  selected variant, every other variant excluded.

### 6. A fleet has one target, and an input it was scanned against

Every input records a base image and a target: `InspectionSnapshot::load`
refuses one that does not, and the fields are not `Option`, so an
in-memory input always has both and `validate_snapshots` has no case for
a missing one. `select_target_image` and `select_baseline_input` always
return a target and an input index. The aggregate command stops on an input whose load is refused
(`FleetInputError::Refused`) and on one that does not parse
(`FleetInputError::Parse` or an archive refusal), listing each under
`inputs refused:` by its file name alone; it never skips an input. A
read past a limit stops it at once.

`--target-image` is normalized as the scan normalizes `--base-image`, then
`validate_target_override` refuses it unless at least one input recorded
that exact reference (`InputRefusal::TargetImageNotScanned`, naming the
references the inputs were scanned against). So the merged `baseline` is
always some input's, and its release is the host's major: the merged
`os_release` is the first host's, and validation has refused a fleet of
mixed majors. That is why the load gate holds for an aggregate as for a
single host.

`AggregateSnapshotMeta.baseline_provisional` and the target's strategy are
all the snapshot records about how the target was chosen. Surfaces read
`TargetAgreement::of` (unanimous, provisional, chosen); `CliOverride` is
written by both `--target-image` and a scan's `--base-image`, so "chosen"
names both flags. `baseline_provisional` is checked first: an aggregate
`--target-image` writes it false, so a provisional fleet picked its target
itself, even when the picked host's scan recorded `CliOverride`.

Tests that merge hosts built in memory go through
`crate::own_base::merge_snapshots` (in `crates/core/tests/support/own_base.rs`),
which gives each host a target and an empty base of its own release.

## Why This Matters

The most common mistake is writing code that works for single-host
snapshots and silently does the wrong thing for aggregate, or vice versa.
Specific failure modes:

- **Adding a new snapshot boolean** without updating the aggregate merge
  propagation in `crates/core/src/aggregate/mod.rs`. The new field
  defaults to `false` in the merged snapshot, hiding host-level truth.
- **Leaf-filtering aggregate data** causes migration work to disappear from
  the refine view and Containerfile.
- **Checking `redaction_state` on a aggregate snapshot** always returns
  `None`, even if constituent hosts had redaction applied.
- **Trusting a collection-time cross-section invariant in a renderer.** It
  holds per host and does not survive independent section merges.

## Evidence

The preserve flag consolidation review (2026-06-08) identified that the
spec did not adequately address aggregate merge propagation for new
`--no-redaction` behavior. The leaf filter fix (2026-05-17) required
explicit aggregate escape hatches in both refine and pipeline rendering to
prevent merged data from being incorrectly leaf-filtered.

## See Also

- `crates/core/src/aggregate/mod.rs` -- `merge_snapshots()` propagation
- `crates/refine/src/session.rs` -- `RefineMode` detection
- `crates/pipeline/src/render/containerfile.rs` -- aggregate guard
- `package-identity-is-name-dot-arch.md` -- related identity issue
