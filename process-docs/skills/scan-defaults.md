# Scan defaults: `decide_host`

## Problem

A default used to be decided in five places: collectors, the scan's
package pass, the fleet merge, refine's loader and refine's session
constructor. The scan tarball and an untouched refine export of it
disagreed on packages, configs, services and language environments, and
each new default had to be written twice.

## The rule

On a single host every default is written once, by
`inspectah_pipeline::defaults::decide_host`, which `finish_scan` runs
after the dnf cache pass and before the reconciliation passes
(`settle_repo_ownership`, then `exclude_timers_of_excluded_cron_jobs`).

- **Core decides, pipeline fills facts.** Each rule is a function in
  `crates/core/src/defaults/rules.rs` from a row's facts (core types
  only) to an `Option<Candidate>`. Pipeline fills the facts from what
  only it computes: the classifier's tag, the install route
  (`route_for`), the auto-carriage class and the unit-owner holds.
- **Collectors record facts and write no default.** A config collector
  records a machine-state member at its own path, included; the units
  collector records a runtime updater's row as any other. A pass that
  runs during collection and must treat a class member specially asks
  `ConfigFileEntry::is_machine_state`, which reads the path as well as
  the disposition, because the class's default lands after collection.
- **Refine writes no default and repairs no lock.** The scan's
  `decide_host` and the aggregate command's `decide_fleet` write every
  default, so `load_for_refine` and `RefineSession::new` open a
  single-host or fleet snapshot as it was written; the load only runs
  the lock check. A test that opens refine on a hand-built snapshot
  must give it the scan's dispositions first (`decide_host` in an integration test, the
  disposition written by hand in a `src` unit test). Refine and web
  source must not name `decide_host` or `decide_fleet`, comments
  included: `refine_and_web_name_neither_pass` scans for both words.

## The lock check

`inspectah_pipeline::defaults::check_locks` (`defaults/locks.rs`) runs
in `load_for_refine`, in `resume_from` after the replay, and in
`export_plan`. It writes nothing and refuses the first contradiction as
`RefineError::LocksContradicted` (422 `locks_contradicted` at the export
route; not 409, which the client reads as a stale generation):

- A row a name or path rule locks (an enabling state row of an
  incompatible service, inspectah's own repo as a config row or a repo
  file, an anaconda platform package) that is not `Locked`, `Decided` or
  `Informational`, is `NotLocked`. The scan and the check read the same
  facts, so a legal exception lives in the rule, not in the check: the
  own-repo config rule reads `ConfigFacts::captured`
  (`ConfigFileEntry::content_captured`) and does not lock a row whose
  read failed, which has nothing to ship (spec § 3.2 rule 3).
- A `Locked` row whose rule gives no lock, or another reason, is
  `LockedWithoutRule`. Every other locked row is found by walking the
  serialized snapshot for any `disposition` or `*_disposition` field of
  kind `locked`, and named by its JSON pointer (`LockedRow::Other`), so a
  new section with a disposition is covered without a change here.
- On a fleet the anaconda platform rule reads the merge's count of
  hosts that installed the package with the installer
  (`AggregatePrevalence::anaconda_on`), as `decide_fleet` does. Each
  fleet config path and repo file path is also checked whole first:
  `MixedLockAtPath` when some of its decided rows are locked and others
  not, and `IdentityVariantsUnlocked` when a carriable path whose member
  names the machine has more than one captured host variant and is not
  locked.
- Core's loader runs first and refuses an own-repo config row and repo
  file at one path that are not locked alike, so a test of a single
  own-repo contradiction keeps only one of the two rows.

Every op naming a locked row (`SetInclude` either way and the three
variant ops) is refused with `RefineError::RowLocked` before any target
check, and the web layer answers 422 `{"error": "row_locked",
"item_id": ...}`. A group switch and a repo cascade skip a locked row;
"Exclude all" builds no op for one (`batch_toggle_group` takes decided
rows only), and `apply_batch` refuses a batch that holds one. Resume
refuses a saved timeline at the first entry, counted from one, that the
session now refuses (`ReplayRefused`, with the refusal as its `cause`),
the redo tail included: an op on a locked row, an op that needed the
`warn` acknowledgement it does not carry, or a batch holding anything
but exclusions that pass the target and lock checks. Each entry is
judged against the projection of the entries before it.

## One reason per row

When more than one rule matches, `resolve` keeps one: a lock wins, then a
reason at `warn` (`unknown_provenance`, a `warn` machine-state member),
then the first in the spec's § 4.5 table order (`table_rank`). A
repo-less package therefore takes `unknown_provenance` even when it is an
installer default or in the investigate bucket.

Table order alone would make `not_needed` and `unit_owner_held`
unreachable on a single host, because every package they apply to is
also not a leaf, and `installed_with` comes first. So the match sets are
kept apart instead: `installed_with` does not match a package that owns
an enabled unit (carried, or held with its own reason) or one nothing
pulls in. A carried unit owner is included with no reason whether or not
a leaf pulls it in (spec § 5.1). Keep new package rules
disjoint the same way where order would hide one.

## The redaction-hint exception

A config with an unresolved redaction hint is classed investigate and
stays included by default (spec § 5.1), an Orphaned one too: the
`removed_package_leftover` rule does not match when `ConfigFacts`
carries `unresolved_hint`. `decide_host` reads that fact from the
classifier's own tag (`TriageReason::UnresolvedRedactionHint`, set for
`PartiallyRedacted` and `SensitiveRetained` snapshots), so the default
and refine's investigate bucket mark the same row. A lock or a
machine-state rule still applies to such a row.

## Writing

`decide_host` writes only on a `Decided` row a rule matched. A `Locked` or
`Informational` row (an advisory, a shadowed file, a `base_image_only`
entry) keeps its disposition, and so does a row no rule matches: it keeps
what the scan recorded, which leaves a collect-time reconciliation
exclusion (a default repo file) in place.

Every package fact is read before any package disposition is written, so
the auto-carriage class is judged on the packages as collected. The pass
is not idempotent in general: a second run sees excluded leaves, which
pull nothing in, and can move their dependencies from `installed_with` to
`not_needed`. It runs once, in `finish_scan`.

## Consequences to keep in mind

- **Incompatible services** (§ 6.5): a state row that enables one is
  `Locked { incompatible_service }`; a disable, a mask and a drop-in are
  ordinary rows. The unit's enabled inventory entry stays, so the host
  votes in a fleet (decision 57); `enabled_units_by_owner` filters the
  incompatible units, so it never makes its owner a carried unit owner.
- **A repo-less package with a cached RPM** is excluded as
  `unknown_provenance`, but the scan tarball still stages the RPM under
  `repoless-packages/`, and every refine export carries it the same way,
  included or not (spec § 12.2's parity). A `COPY` names it only once the
  operator includes the package; the scan's own Containerfile does not.
  An aggregate tarball carries its inputs' cached RPMs the same way
  (`export-paths-stage-different-trees.md`).
- **Refine lists every package that takes an upload**: a package with a
  `repoless_annotation` routed `Repoless`, `Upload` or `LostRepo`
  (`route_for`) keeps its row through the view's hidden-dependency and
  leaf filters (`takes_upload` in `recompute_view`), whatever its
  default. The classifier files only an empty or `@commandline` source
  as investigate, so a package from a disabled repo the export cannot
  install from was excluded as `unknown_provenance` and hidden, with no
  row for the UI's upload button, which keys on `repoless_annotation`
  alone (`a_repoless_disabled_repo_package_has_a_row_that_takes_an_upload`).
  `LostRepo` is in the set because a disabled section whose source
  redaction removed routes there, not to `Repoless`
  (`a_repoless_package_on_a_redacted_lost_repo_has_a_row_that_takes_an_upload`).
  The annotation is required: an excluded package on a lost repo that the
  host installed by name carries none, and stays an unlisted dependency
  (`an_unannotated_dependency_on_a_lost_repo_stays_unlisted`).
  `DisabledRepo` is left out: the export installs it from its repo.
- **Scan test helpers must run `decide_host`** before a snapshot is
  written or reloaded: machine-state validation refuses a member path
  whose row does not name its member.

## Where to find it

- Rules, facts, `resolve`, `table_rank`: `crates/core/src/defaults/rules.rs`
- Name lists: `crates/core/src/defaults/tables.rs`
- The pass: `crates/pipeline/src/defaults/host.rs`
- The generated-timer reconciliation: `crates/pipeline/src/defaults/reconcile.rs`
- Tests: `crates/cli/tests/decide_host_test.rs` (each § 5.1 row through a
  mock scan), the unit tests in `rules.rs`
