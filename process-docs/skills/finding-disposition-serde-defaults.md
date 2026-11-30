---
name: finding-disposition-serde-defaults
description: Every `disposition: Disposition` field must name its serde default explicitly when it is not "included" — field-level `serde(default)` uses `Disposition::default()` (decided, included, no reason, no edit) and ignores the struct's own `Default` impl.
---

# `Disposition` Serde Defaults

`Disposition` (`crates/core/src/types/finding.rs`) is the disposition
every row in the snapshot carries:

```rust
pub enum Disposition {
    Decided { include: bool, reason: Option<DefaultReason>, edited: bool },
    Locked { reason: LockReason },
    Informational { advisory: Option<ReportAdvisory> },
}
```

`Disposition::default()` is `Decided { include: true, reason: None,
edited: false }`. That is the right default for a row the user is
expected to decide, and the wrong default for everything else.

## The Rule

**A `disposition: Disposition` field that is not included-by-default
must name its default function.** Bare `#[serde(default)]` resolves to
`Disposition::default()`:

```rust
// Informational rows (network items, loaded kernel modules).
#[serde(default = "crate::types::finding::default_finding_inventory")]
pub disposition: Disposition,

// Rows that must not be baked in without an explicit decision.
#[serde(default = "crate::types::finding::default_finding_excluded")]
pub tuned_disposition: Disposition,
```

Both helpers live in `crates/core/src/types/finding.rs`:
`default_finding_inventory` returns `Informational { advisory: None }`
and `default_finding_excluded` returns `Decided { include: false }`, each
with no reason and no edit. Decided rows (`PackageEntry`,
`ConfigFileEntry`, `UnitStateChange`, …) correctly keep bare
`#[serde(default)]`: for those, included-by-default is the intended
contract.

There is no load-time patch: refine's loader goes through
`InspectionSnapshot::load` unchanged, so the field's own default is the
only answer an absent key gets on every load path (§ 3.2 rule 9 of the
aggregate contract convergence spec).

## Why a Struct `Default` Impl Does Not Cover You

`NMConnection` has a hand-written `impl Default` that sets an
informational disposition. That impl **does not** participate in
deserialization of a missing field. Serde's field-level `default`
attribute calls `Default::default()` on the *field's* type, never on the
containing struct. A struct `Default` impl only applies when serde is told
to use it at the container level (`#[serde(default)]` on the struct
itself), which none of these types do.

So a struct-level `Default` that looks like it encodes the intended
disposition is decorative as far as JSON is concerned. The field attribute
is the only thing that matters.

## Why It Matters

Live scans are safe: collectors set every disposition explicitly. The
exposure is the **`--from-snapshot` re-render path** and any hand-edited or
externally produced snapshot JSON. An absent `disposition` key silently
became included, which turns informational network items and undecided
tuned profiles into content that renders into the Containerfile.

The failure is silent in both directions: nothing errors, and tests that
build snapshot structs in Rust set the disposition directly and never
exercise deserialization. **Regression tests for this class must go through
JSON with the key absent**, through `InspectionSnapshot::load()` and
refine's `load_for_refine()`: `absent_disposition_takes_field_default` in
`crates/core/tests/disposition_test.rs` and
`crates/refine/tests/serde_test.rs`.

## When Adding a New Disposition-Bearing Field

1. Decide the disposition an absent key should mean.
2. If it is anything other than decided-included, point
   `#[serde(default = "…")]` at the matching helper (add one to
   `finding.rs` if a new default class appears).
3. Add a test that deserializes JSON **without** the key and asserts the
   intended variant.

## Evidence

Found during the v0.9.0-beta.2 extended-findings gap audit: the two
default helpers had been written for exactly this purpose and had zero
call sites, while `tuned_disposition` and the three network `disposition`
fields all used the bare attribute.

## See Also

- `crates/core/src/types/finding.rs` — `Disposition`, both default helpers
- `crates/core/src/types/network.rs` — `NMConnection`, `FirewallZone`,
  `FirewallDirectRule`
- `crates/core/src/types/kernelboot.rs` — `tuned_disposition`
- [serde-include-default-ambiguity](serde-include-default-ambiguity.md) —
  the older `include: bool` variant of the same class of bug
