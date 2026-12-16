---
name: source-release-and-target-major
description: The scan takes RHEL and CentOS Stream 9 and later and Fedora 41 and later as sources, and only a base image of the host's major release; three checks in core's baseline.rs run at fixed points in run_scan, and default resolution no longer maps or clamps a release.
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
