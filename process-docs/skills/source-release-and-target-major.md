---
name: source-release-and-target-major
description: The scan takes RHEL and CentOS Stream 9 and later and Fedora 41 and later as sources, and only a base image of the host's major release; three checks in core's baseline.rs run at fixed points in run_scan, the snapshot load runs the target check again, and default resolution no longer maps or clamps a release.
---

# Supported Source Releases and the Same-Major Target

inspectah scans RHEL 9 and 10, CentOS Stream 9 and 10, and Fedora 41 and
later, and compares a host only with a base image of its own major release.
A base of another distro in that major release (a CentOS Stream 9 host
against `rhel9/rhel-bootc`) and a base of an earlier minor release are
accepted. There is no compatibility path for an older host: a RHEL 8 host
is upgraded to RHEL 9.6 or later with Leapp, then scanned.

## The three checks

All three are pure functions in `crates/core/src/baseline.rs` returning
`ScanRefusal`, and `run_scan` (`crates/cli/src/commands/scan.rs`) calls them
in this order. Each refusal prints `Error: ` and the catalog sentence
(`pull_failure::format_scan_refusal`) and exits 1, as an unresolvable target
does. Exit 3 stays reserved for a base that could not be read.

| Check | Runs | Refuses |
|---|---|---|
| `check_source_release` | right after `detect_source_system`, before resolution | `rhel` or `centos` below 9, `fedora` below `FEDORA_BOOTC_MIN`, or one of those with no readable major. Other IDs pass. A `--base-image` does not get around it. |
| `check_target_ref` | after the ref is normalized, before the pull | a ref whose own name gives another major: `rhel<N>/rhel-bootc` (any registry), `centos-bootc:stream<N>`, `fedora-bootc:<N>`. Every other ref passes here. |
| `check_target_release` | right after `extract_baseline`, before collection | a base whose `/etc/os-release` major differs from the host's, or that has none (the `without.target_release` sentence). |

The ref check exists only to save a pull for the official names. The read
check is the authority: a ref does not reliably give its release
(`:latest`, a custom or derived image), so it is never extended into a
general ref parser.

## The same rule at load

`InspectionSnapshot::load` (`crates/core/src/snapshot.rs`) runs the rule
again on every snapshot, last among its checks, so refine, the aggregate
command and every archive reader refuse a snapshot that skipped the scan's
checks. It refuses, in order, no `baseline`
(`snapshot_without_baseline`), no `target_image`
(`snapshot_without_target`), no `os_release`
(`snapshot_without_source_release`), then calls `check_target_release`
with the base's recorded release, so a cross-major or unreadable base gets
the scan's own `target_major_mismatch` sentence. The error is
`SnapshotError::Release(SnapshotRefusal)`; its text is the catalog
sentence. Refine prints it inside `RefineError::SnapshotLoad`, the
aggregate command as `error: inputs refused:` with one `<file>: <sentence>`
line per input, among the inputs that did not parse.

An aggregate passes because its `os_release` is the first host's and its
`baseline` is the selected input's, both of the fleet's one major (see
[aggregate-vs-single-host-behavioral-split](aggregate-vs-single-host-behavioral-split.md) § 6).

The base and target are required fields of `InspectionSnapshot`, so the
first two refusals come from a probe that runs before the full
deserialize (see
[snapshot-schema-versioning](snapshot-schema-versioning.md)); a snapshot in
memory always has both, and the scan, collection and every renderer take
them without an `Option`.

Every test that loads a snapshot gives it a target and an empty base of its
own release through `crates/core/tests/support/own_base.rs`
(`with_own_base`, `give_own_base`, `own_base_json`), included by path in
each crate's test binaries and, for unit tests, from `lib.rs` or
`main.rs`. A test whose subject is the base builds its own; one with a
base of empty `VERSION_ID` is given the host's release.

The test default target and base are RHEL 9, so a test that puts a
snapshot on another release sets the host, target and base together:
`inspectah_core::test_support::rhel_release`, `target_for` (the target a
scan resolves from a release) and `empty_base`. A RHEL 10 or Fedora host
left on the defaults is a pairing `load` refuses, and a test that renders
without loading never sees the refusal. The web fixture recorder
(`crates/web/tests/e2e_fixtures_test.rs`) checks that each preset loads
before it records it.

## Resolution no longer maps a release

`resolve_from_os_release` builds the ref from the host's own major release
and nothing else. The EL8-to-EL9 map and the Fedora round-up to 41 are gone,
along with `clamp_version`. Do not add a mapping back: a mapped default is a
cross-major target, which the read check would refuse after the pull.

## Testing

`run_scan` cannot be driven from a test (see
[scan-root-check-precedes-all-validation](scan-root-check-precedes-all-validation.md)),
so the rules are tested on the three functions in `baseline.rs`, and the
printed text through `format_scan_refusal` in `pull_failure.rs`. Both keys,
`source_release_unsupported` (its `distro` field picks the advice) and
`target_major_mismatch`, follow [catalog](catalog.md).
