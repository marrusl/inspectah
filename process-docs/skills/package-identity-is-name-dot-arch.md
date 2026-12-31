---
name: package-identity-is-name-dot-arch
description: Package identity is canonical `name.arch` format throughout the codebase. Using bare package names causes multiarch collisions and silent data corruption.
---

# Package Identity Is `name.arch`

Packages in inspectah are identified by canonical `name.arch` strings
(e.g., `httpd.x86_64`, `glibc.i686`). This is enforced across three
crate boundaries:

- **inspectah-collect**: Emits `leaf_packages`, `auto_packages`, and
  `leaf_dep_tree` using `name.arch` keys.
- **inspectah-refine**: `canonical_package_id()` in `session.rs`
  produces the `name.arch` format. `ItemId::Package { name, arch }` is
  the typed identity used for all operations.
- **inspectah-pipeline**: Containerfile rendering uses `name.arch` for
  the `RUN dnf install -y` line when the bare name would not install the
  package: several arches of it are installed, or it is built for another
  arch than the base image (`is_foreign_arch`). A native or `noarch`
  package alone in its name keeps the bare name.

The snapshot has no field for the host's architecture. Read it with
`BaselineData::native_arch()`, the arch most of the base's packages have.
It is `None` for a base with no packages, as most test snapshots have, and
then only the several-arches rule applies. Do not infer it from
`packages_added`: a host can have added nothing but `i686` packages.

```rust
// crates/refine/src/session.rs
fn canonical_package_id(name: &str, arch: &str) -> String {
    format!("{name}.{arch}")
}
```

## Why This Matters

Using bare package names (just `name` without `.arch`) causes two
concrete bugs:

1. **Multiarch collision**: `glibc.x86_64` and `glibc.i686` collapse
   into a single `glibc` entry. One silently disappears from triage,
   counts, and Containerfile output.
2. **Leaf classification leak**: The dependency tree maps leaf packages
   to their dependencies. If keys are bare names, a package that is a
   leaf on one arch can be misclassified as a dependency of the
   same-named package on another arch.

In aggregate/merged snapshots, the same package name can appear with
different arches across hosts. The `name.arch` format keeps these
distinct.

## The Rule

When constructing package identities for:
- HashMap keys
- Set membership checks
- Display in Containerfile `dnf install` lines
- Comparison across collector/refine/pipeline boundaries

Always use `canonical_package_id(name, arch)` or the equivalent
`format!("{name}.{arch}")`. Never use `name` alone.

The `ItemId::Package { name, arch }` enum variant enforces this at the
type level for refine operations. Use it rather than string keys when
possible.

**A key that grants trust is the `(name, arch)` pair, never the joined
string.** Both fields come from the snapshot, and the join is not
one-to-one: `custom-tool.x86` for `noarch` and `custom-tool` for
`x86.noarch` both spell `custom-tool.x86.noarch`. Where a lookup decides
that a package is proved, its upload settles a warning or the export
routes it to a staged RPM, key by the two fields: refine's
`settled_uploads` set and core's `VerifiedUploads` map both do. So does
everything that records an upload, since a misrecorded upload is a lost
one: `UploadMatch` carries `name` and `arch`, `set_uploaded`,
`prior_cache` and the rescan's ownership maps take the pair, and the web
upload's supersession and occupancy checks compare it. The upload
response sends `matched_name` and `matched_arch` beside the display
string `matched`, and the dialog compares those. The refine UI's upload
state does too: `useRpmUpload` keys its maps and uploaded set by
`rpmUploadKey(name, arch)` (a JSON pair), App keys `rpmRowStates` the
same way, and a `PackageListPackage` carries `identity` so each row looks
up its own state and hands `{ name, arch }` to its upload, remove and
include controls. A row's include sends `SetInclude` with that pair and
holds its pending guard under `packagePendingKey` (the same JSON pair),
and a Not carried row's guard is `notCarriedPendingKey`, the same pair, so
one package's request disables both its rows and never a look-alike's.
Fleet rows carry the pair too: `fleetPackages` sets `identity` from the
row's `item_id`, AggregateApp finds the item a toggle names by that pair
and reports its pending packages by `rpmUploadKey`, so a fleet row's
React key, guard and `SetInclude` are its own. Excluded rows
are keyed by the pair, and the upload dialog returns focus to the button
that opened it, not one found by its label. An upload response credits a row only by `matched_name` and
`matched_arch`; one without them credits none, and the next view says
which package is uploaded. Removal is `DELETE
/api/upload-rpm/{name}/{arch}`, each segment percent-encoded, because
the server cannot split a joined id back into the package the row
meant. The joined string stays fine for display, labels and test ids,
and for matching scan-written lists such as `leaf_packages`.

**The aggregate merge still keys packages by the joined string.**
`PackageEntry::identity_key` is `name.arch`, and `merge_items` groups by
it, so two look-alikes from the hosts merge into one row, the other
counted as a differing payload. The fleet pass (`ItemKey`), the advisory
tally and the leaf facts key by the same string. A merged aggregate
therefore never holds two look-alike rows; the UI's pair handling covers
an aggregate whose metadata was crafted to hold them. Moving the merge to
the pair means changing that key everywhere it is read, not only in
`merge_items`.

## Evidence

The leaf filter implementation (2026-05-17 comms thread) required a
multi-slice fix across collect, refine, and pipeline specifically
because the original code used bare package names. The fix locked
canonical `name.arch` at the collector contract boundary and propagated
it through all downstream consumers. Reviews explicitly verified that
multiarch packages no longer collapse.

## See Also

- `crates/refine/src/session.rs` -- `canonical_package_id()`
- `crates/collect/src/inspectors/rpm/mod.rs` -- collector leaf output
- `crates/core/src/defaults/leaves.rs` -- `leaf_facts()`, which reads `leaf_dep_tree` by `name.arch` to tell explicit packages from pulled-in ones
- `serde-include-default-ambiguity.md` -- related deserialization pitfall
