# Anaconda Gap Classifier Flow

## Problem

Packages sourced from the `anaconda` pseudo-repo are installer artifacts,
not user intent. Without classification, every Anaconda-installed package
shows up in the migration scope, creating enormous noise.

## How It Works

The classifier (`inspectah_pipeline::classify::classify_packages`) returns
each package's triage tag; `package_disposition` gives the disposition the
tag's reason sets, and refine's normalization applies it during
`RefineSession::new()`, before any user ops are replayed. The classifier
examines each package's `source_repo` field:

1. **`source_repo == "anaconda"`** triggers classification
2. Packages with active services or modified configs are **promoted**
   (treated as user intent via `TriageReason::PackageInstallerPromotedService`
   or `PackageInstallerPromotedConfig`)
3. Remaining anaconda packages are classified as **platform plumbing**
   (`TriageReason::PackagePlatformPlumbing`) and locked-excluded

## Key Invariants

- **Locked items reject `set_include` ops.** A platform-plumbing package
  cannot be toggled back to included by the user. The session enforces
  this — see `locked_platform_plumbing_package_rejects_set_include` test.
- **User ops survive reclassification.** The session restores user
  refinement operations after anaconda reclassification runs. Commit
  `590424a4` fixed a bug where reclassification was silently discarding
  prior user toggles.
- **Containerfile rendering checks `source_repo`.** The renderer at
  `crates/pipeline/src/render/containerfile.rs:577` has special handling:
  anaconda packages with `include == true` (promoted ones) are rendered
  normally; platform plumbing is omitted.

## Where to Find It

- Classification logic: `crates/pipeline/src/classify/mod.rs`
  (`apply_anaconda_classification`, `package_disposition`)
- Triage reason enum: `crates/pipeline/src/classify/types.rs`
- Where refine applies it: `normalize_package_defaults` in
  `crates/refine/src/normalize.rs`
- Web handler mapping: `crates/web/src/aggregate_handlers.rs` (search
  for `package_platform_plumbing`)
- Tests: `crates/pipeline/src/classify/tests.rs` (`anaconda_classification`),
  `crates/web/tests/api_test.rs:1507`,
  `crates/refine/src/session.rs:4255`
