---
name: snapshot-maps-are-sorted
description: Serialized snapshot types hold BTreeMap and BTreeSet, never HashMap or HashSet, so one scan writes the same bytes in every process.
---

# Snapshot maps are sorted maps

`inspection-snapshot.json` is the snapshot serialized field by field. A
`HashMap` or `HashSet` field serializes in its hasher's order, and
`std`'s `RandomState` seeds every instance differently, so the same scan
loaded and written twice gave two key orders. The 2026-12-21 pre-tag
real-host run found exports whose snapshots parsed to equal JSON but
differed in bytes, in `meta` and in a warning's flattened `extra`.

**Every map or set a snapshot type serializes is a `BTreeMap` or
`BTreeSet`**: `meta`, `rpm_repo_conflicts`, `Warning.extra`,
`NonRpmItem.manifest_files`, `RpmSection.baseline_module_streams` and
`BaselineData.packages` were moved, with the aggregate's `MergedRows`
fields that fill them. A hash map is fine for a lookup that never
serializes (a `#[serde(skip)]` field, a local index, render context);
convert at the boundary rather than widening the type.

Sort at the type, not in a post-pass over the JSON: a `serde_json::Value`
sorts its own keys (the `preserve_order` feature is off), so a test or a
fix that goes through `Value` hides the order the typed field writes.
`snapshot_maps_serialize_in_sorted_key_order` in
`crates/core/tests/snapshot_test.rs` serializes the typed snapshot to a
string with eight reverse-inserted keys per map; add a new map field to
it.

Not covered: the export tarball's member order is sorted
(`plan_members`), but each member's mtime is the staged file's, so two
exports of one snapshot still differ in their tar headers.
