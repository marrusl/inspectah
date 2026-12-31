---
name: variant-selection-carries-the-include
description: On a fleet aggregate a path's include is one decision and the selected variant is the only entry that carries it; the renderer reads dispositions, never variant_selection, so selection and include must move together in refine's projection.
---

# Variant selection carries the include

A fleet aggregate keeps several entries at one path when hosts disagree on
its content: one `VariantSelection::Selected`, the rest `Alternative`. Two
facts make this easy to get wrong:

- **The renderer reads dispositions only.** `configtree::offers` and the
  quadlet writer take every included entry; nothing in `crates/pipeline`
  consults `variant_selection` to decide what ships. Two included entries
  at one destination with different content are a `Conflict` and both are
  withheld.
- **The refine view shows the Selected entry's include.** The aggregate
  handlers emit the Selected (or Only) row and fold the rest into
  `variants`, so a path whose include sits on an Alternative reads as
  excluded while its Alternative ships.

## The rule

After replay, `RefineSession::project_ops` runs
`variant_ops::carry_path_include`: for each path with more than one entry
and a `Selected` one, the path is included when any entry is, and only the
`Selected` entry carries that include. It moves the path's one
disposition, not a bool: the `Selected` entry takes the path's include,
every other decided entry at the path is excluded, and each keeps the
path's reason (the included entry's, or the first decided entry's) and
its `edited`, which is set when an operator op set any entry there. A
locked or informational entry is left as it is. It covers config files,
drop-ins, quadlets, compose files, unmanaged files and repo files (a
repo cascade sets every repo-file entry at the path; the pass moves the
include to the selected one). Test:
`session_test::operator_writes::a_variant_selection_moves_edited_to_the_selected_entry`.

So every writer of a variant-kind disposition sets the **path**:

- `SetInclude` on `Config`, `DropIn` or `Quadlet` sets every entry at the
  path, never the first one found (the first is the merge's winner, not the
  user's choice). A unit toggle's drop-in cascade already reaches every
  entry.
- A no-op or already-held check reads the path's include (any entry), not
  the first entry: `config_path_included` in `session.rs`.
- Any reader that asks whether a **destination** ships asks for any
  included entry there, never every entry: on a fleet the entries are
  versions of one file and exactly one is included, so "every" reads a file
  with two versions as left out. For repo files and keys
  `carried_destinations` in `session.rs` is that one rule, for versions and
  for two spellings of one path alike. The repo switch's counts
  (`RepoState`, and so `carried` and the no-op refusals) and the `repo_owned`
  export state both read it. A reader that asks what a repo file *defines*
  uses `selected_repo_files`. Limit: a file that is included but that the
  stager withholds counts as carried, since no repo op could change that;
  its `repo_owned` entry says it is withheld. `check_repo_noop` replays an
  include of a repo that is kept but not fully carried, and refuses it when
  no row moves, so a wrong count cannot record an empty Undo step. Test:
  `crates/web/tests/fleet_repo_switch_test.rs`.
- `SelectVariant` only changes `variant_selection`; the pass moves the
  include. Both op orders give the same projection. A selection or a
  content edit that changes which variant a path ships marks every
  decided entry there `edited`, keeping its include and reason
  (`mark_changed_selections_edited`). The mark records that the operator
  changed the path, so it stays when a later op returns the path to its
  first variant (A, then B, then A, or an edit then its discard).
  Comparing the shipped variant before and after `materialize_variants`
  cannot see that, so replay also notes each path an op moves off an
  earlier op's selection (`VariantProjectionState::reselected`, and
  `language_env_reselected` for language environments). Selecting the
  variant the path already ships, and nothing else, leaves it unedited;
  undo replays the ops that remain, so undoing every change does too. A
  repo-file selection follows the same rule. Tests:
  `session_test::operator_writes::variant_changes_mark_the_path_edited`,
  `aggregate_variant_ops_test::a_repo_file_path_stays_edited_once_its_version_changed`.
- A repo-file `SelectVariant` is applied **as it is replayed**
  (`variant_ops::select_repo_file`), not after replay, and the replay then
  rebuilds its `RepoIndex` from the selected versions: two versions of a
  `.repo` file can define different sections naming different keys, and a
  later repo toggle must reach the sections, keys and ownership of the
  version selected at that point. The session's own `repo_index`, which
  every repo view and no-op check reads, is rebuilt the same way whenever
  the selections up to the cursor change (`refresh_repo_index`). Anything
  that reads repo ops from the timeline (the replay, `excluded_sections_at`,
  `packages_included_explicitly_with`) walks it through `ReplayRepoIndex`,
  so each op is resolved under the index in force when it was made; reading
  old ops through the final index lets the controls disagree with the
  export when a selection changes which sections exist. A
  selection that changes the selected version also marks every decided
  entry at the path `edited`, keeping its include and reason, as the
  replay goes, so the mark stays when a later selection returns to the
  first version. It names only a recorded repo-file variant,
  never an operator-written config variant at the same path. Test:
  `aggregate_variant_ops_test::repo_toggles_follow_the_selected_repo_file_version`.

Language environments have no `variant_selection` field. Their include
is one decision per environment, the last `SetInclude` on it, recorded in
`VariantProjectionState::language_env_include`; a `SelectVariant` keeps
it (spec § 6.2), recorded in `language_env_selected`, so selecting a
variant of an excluded environment installs nothing. After replay,
`materialize_language_env_variants` gives that include to exactly one
variant, the selected one or, with no selection, the first (the merge's
most prevalent), and excludes the rest, moving the reason and `edited`
the same way; a selection that moved the include is an edit, and so is
one that moved it back (`language_env_reselected`). So an include never installs two
variants over the same staged manifests, and an explicit exclusion holds
even when a selection was made earlier. The variants are the items
`is_language_env_at` matches, the item whose
`NonRpmItem::language_ecosystem()` and path match the target. On a single
host that is one item, and the row's `SetInclude` sets it directly.
A fleet lists the environment under Non-RPM Software too, by
`ItemId::NonRpm`; a `SetInclude` there records the same
`language_env_include`, or it would include every version at once.
A language environment's identity is **ecosystem plus path**, not the
path alone: an npm and a gem environment in one directory are separate
items. Their selections live in
`VariantProjectionState::selected_language_env`, keyed by the merge's
`identity_key`, and `validate_select` matches the same identity. Keying
them by path lets one ecosystem's selection exclude, or overwrite, the
other's. The merge's ecosystem and the row's are one mapping
(`LanguageMethod`), so the two never name different items. A version's
hash in the view is the merge's `content_variant_key` itself, which
`validate_select` compares: never hash the packages again in the view.

The two value rows, the default target and the active tuned profile,
have one row and no entries per value: their values are listed in
`default_target.values` and `kernel_boot.tuned_values`. A `SelectVariant`
on `ItemId::DefaultTarget` or `ItemId::TunedSelection` names a value by
the hash of its stored value (`value_option_hash`) and is recorded in
`VariantProjectionState::selected_default_target` or `selected_tuned`;
`materialize_value_selections` writes the whole selected value into
`default_target.target` (the `TargetUnit` with its fragment, which the
planner's file and package checks read) or `tuned_active`, keeping the
row's include and reason. It marks the row `edited` by the variant rule:
when the selection changed the value the row ships, or an earlier one
did (`default_target_reselected`, `tuned_reselected`); selecting the
value the row opened with, and nothing else, leaves it unedited. Tests:
`value_choice_test::the_default_target_row_stays_edited_once_its_value_changed`,
`value_choice_test::the_tuned_row_stays_edited_once_its_value_changed`. So a selection on an
excluded row ships nothing until the row is included, and "Exclude all"
leaves the selection. The rows' advisories follow the selection:
`item_tally` builds their tally with `ItemTally::of_selected_value`, the
entry holding the carried value standing as the winner, so
`payload_differs` and `minority_winner` name the selected value's hosts;
presence and the include and edit counts stay the hosts' merged facts. A single host lists no values, and a selection
there is refused with 400. Test: `value_choice_test`.

A kernel argument row (`ItemId::KernelArgument { name }`) is a value row
too, one per argument name, its values in the tally's `values`. Its
state is per row, in `VariantProjectionState::kernel_arguments`, keyed
by the name with `-` read as `_`: the selected value's hash, the row's
one typed value, and a reselected flag. `materialize_kernel_arguments`
writes `selected` (`Observed` for a host's value, `Typed` for the typed
one), keeps the include and reason, and marks `edited` by the same rule;
on a fleet it then rewrites `cmdline` from `kargs_plan`. Unlike the
other value rows it takes `EditVariant` and `DiscardVariant` on either
kind of snapshot: an edit that types a host's value selects it and drops
the typed value, and a discard returns the row to its first listed
value. A typed value in an opened snapshot is seeded into the state
(`seeded_state`) before any op replays, so undo and redo after a reopen
see it. An include or a selection whose value cannot be written, and a
discard that would leave an included row unwritable, are refused with a
`KernelArgumentRefused` key. A single host lists one value, and
`SelectVariant` there is refused with 400. Tests:
`kernel_argument_ops_test`, `kernel_argument_fleet_counts_test`.

Replay must be **deterministic**: every map and set in
`VariantProjectionState` is a `BTreeMap` or `BTreeSet`, never a hash
container. Materialization appends edited variants in the order it walks
`user_variants`, and the no-op rules (a single op, a repo toggle, an
Exclude all batch) compare two replays of one timeline, each building a
fresh state. A hash map's random order placed the same edits differently
in each, so with two or more retained edits identical projections
compared unequal and a repeated Exclude all recorded an empty Undo step;
the exported `inspection-snapshot.json` changed order between exports
too. Fix the order in the projection, not in the comparison. Test:
`session_test::a_repeated_batch_with_edited_variants_is_refused`.

Single-host snapshots have one entry per path (`Only`), so the pass leaves
them alone. A group with no `Selected` entry is also left alone.

Tests: `selected_variant_is_the_one_the_export_ships` and its neighbours in
`crates/refine/tests/aggregate_variant_ops_test.rs` assert the staged write,
not only the flags.
