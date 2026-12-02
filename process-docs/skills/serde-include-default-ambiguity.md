---
name: serde-include-default-ambiguity
description: Item types used to carry a bare `include: bool` field, which collapsed "absent" and "explicit false" to the same value and needed pre-deserialization patching. A tagged disposition replaced those fields, and schema 35 removed refine's raw-JSON patch: an absent disposition takes its field's named serde default on every load path.
---

# Serde `include` Field Default Ambiguity (historical)

Several item types (`PackageEntry`, `ConfigFileEntry`, `EnabledModuleStream`,
`VersionLockEntry`, and others) used to carry a bare `include: bool` field
with this serde annotation:

```rust
#[serde(default = "crate::default_true")]
pub include: bool,
```

The intent was: absent field means "included by default" (`true`). But
serde's `default` attribute fires for *any* missing field, so there was
no way to distinguish "field was absent" from "field was explicitly
`false`" after deserialization.

Phase 0 of the refine UI fixup replaced `include: bool` on every one of
these types with a tagged disposition, today `disposition: Disposition`
(`decided` / `locked` / `informational`,
`crates/core/src/types/finding.rs`). An absent `disposition` key and an
explicit `{"kind": "decided", "include": false, "edited": false}` are two
distinct values, so there is no bool collapsing both cases to `false`.

## The Patch Is Gone

Refine's loader used to walk the raw JSON before typed deserialization
and insert `{"kind": "actionable", "include": true}` wherever a row in
`rpm.packages_added`, `rpm.base_image_only` or `config.files` had no
`disposition` (`patch_missing_includes`). Schema 35 removed it: it wrote
a wire name nothing reads any more, and for a field whose own default is
not "included" it would have disagreed with the field.

`load_for_refine()` (`crates/refine/src/normalize.rs`) now calls
`InspectionSnapshot::load()` on the raw JSON, so every loader gives an
absent key the same answer: the field's named serde default
([finding-disposition-serde-defaults](finding-disposition-serde-defaults.md)).
**Any code that loads snapshots for refine still uses `load_for_refine()`**,
because it runs the lock check that refuses a snapshot whose locks
contradict the lock rules; refine writes no default on load.

## Why This Matters

This bug class was silent -- tests with hand-constructed
`InspectionSnapshot` structs set `disposition` directly and never
exercise the deserialization path. Test absent keys through JSON.

## See Also

- `crates/core/src/types/finding.rs` -- `Disposition`, `default_finding_excluded()`, `default_finding_inventory()`
- `crates/core/src/types/rpm.rs` -- `PackageEntry` definition
- `crates/refine/src/normalize.rs` -- `load_for_refine()`
