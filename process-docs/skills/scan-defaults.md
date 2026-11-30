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
- **Refine writes no single-host default.** `load_for_refine` and
  `RefineSession::new` run their normalizers on a fleet snapshot only. A
  test that opens refine on a hand-built single-host snapshot must give it
  the scan's dispositions first (`decide_host` in an integration test,
  the disposition written by hand in a `src` unit test, since refine and
  web source must not name `decide_host`).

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

- **A scan with no baseline excludes its added packages** as
  `needs_review { no_baseline }`, as an untouched refine export always
  did. Test fixtures that expect packages included need a baseline
  (`BaselineData` with no packages is enough to put them in Site).
- **Incompatible services** (§ 6.5): a state row that enables one is
  `Locked { incompatible_service }`; a disable, a mask and a drop-in are
  ordinary rows. `decide_host` also drops the unit's enabled inventory
  entries, so it never makes its owner a carried unit owner.
- **A repo-less package with a cached RPM** is excluded as
  `unknown_provenance`, but the scan tarball still stages the RPM under
  `repoless-packages/`: refine extracts it from the scan tarball when the
  operator includes the package. The scan's own Containerfile does not
  copy it.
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
