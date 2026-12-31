---
name: snapshot-schema-versioning
description: Snapshot JSON schema is version-gated by exact match (MIN_SCHEMA == SCHEMA_VERSION) -- not a rolling acceptance window.
---

# Snapshot Schema Versioning

`InspectionSnapshot` in `crates/core/src/snapshot.rs` carries a
`schema_version` field. The loading contract is an exact match:

```rust
pub const SCHEMA_VERSION: u32 = 45;

// ...

const MIN_SCHEMA: u32 = 45;

// `schema_version` is read alone first, then the rest
if !(Self::MIN_SCHEMA..=SCHEMA_VERSION).contains(&version) {
    return Err(SnapshotError::UnsupportedVersion(version));
}
```

`MIN_SCHEMA` and `SCHEMA_VERSION` are independent constants, not tied
together by the type system -- they just currently hold the same value
(both 45). Only `schema_version == 45` loads; any other value is
rejected. Snapshots on an older schema must be re-scanned -- there is no
migration path, and with the window closed to an exact match there is no
longer even a one-release grace period for a prior version.

**Raise `MIN_SCHEMA` with `SCHEMA_VERSION`, and decide it explicitly.**
Bumping `SCHEMA_VERSION` alone widens the window: 30 with `MIN_SCHEMA`
still 29 accepts both. Ask what the prior version *is* before leaving it
accepted, and derive the answer rather than reusing the last one.

Twenty-two bumps, two different arguments, all landing on "reject":

- 23 -> 24 added a cross-inspector annotation written once, at collect
  time, so a schema-23 snapshot is by definition one collected before
  that pass ran. It deserializes cleanly; accepting it would mean
  re-rendering from the state the pass exists to remove, with no field
  that tells the two apart. **Semantic staleness.**
- 24 -> 25 renamed and retyped a field on three `VarDirBacking`
  variants, so a schema-24 payload does not deserialize at all. Beyond
  the mechanics, the new value is a collect-time observation (which
  file on the host carried a directive) that nothing at load time could
  derive from the rest of the snapshot. **Unreadable and
  unupgradable.**
- 25 -> 26 added the `content_not_captured` advisory, so the config
  inspector records a file it could not read instead of an included
  entry with empty content. A schema-25 payload parses, but a failed
  read in it is that included empty entry, and an export copies it over
  the real file. Nothing in the payload tells it from a file that is
  really empty. **Semantic staleness**, with a correctness cost: the
  stale snapshot is not just less informative, it exports a wrong file.
- 26 -> 27 removed `kernel_boot.sysctl_overrides` (and the
  `SysctlOverride` type) in favour of `kernel_boot.sysctl`, which holds
  the files on systemd-sysctl's search path and the running values and
  resolves them by its precedence. A schema-26 payload still parses:
  serde drops the unknown key, so a removed field alone would not have
  forced anything. It is refused because it predates the precedence
  model. Its overrides were read per key with no notion of one file
  shadowing another, so a source it names may be a file the host never
  applied, and it carries none of the files the new section is built
  from. **Semantic staleness**, the removed field being the visible
  part. The refusal tests in all three loaders read one copy of that
  payload, `testdata/fixtures/snapshot/schema-26-sysctl-overrides.json`,
  so the next bump has a template for keeping the closed version's
  payload out of the test bodies.
- 27 -> 28 renamed the `services` section to `units`. A schema-27
  payload parses (serde drops the unknown `services` key), so the
  rename alone would leave an empty section, not an error. It is
  **unreadable**, since its section sits under a key nothing reads, and
  **semantically stale**: it was collected when the section held
  services only, so every socket and timer state the host had is absent
  from it with nothing to say so. Its refusal tests read
  `testdata/fixtures/snapshot/schema-27-services-section.json`, and
  each first loads the same section moved under `units` at the current
  version, so the test proves the version gate refuses it and not a
  broken payload.
- 28 -> 29 added `rpm.dep_closures`, what each leaf and auto package
  certainly installs, leaves included, `rpm.dep_alternatives`, what
  else it may install as one of several providers,
  `rpm.unresolved_requirements`, the packages with a requirement that may
  need a package the host did not have, and, for an aggregate,
  `units.enabled_on_any_host`. A
  schema-28 payload parses, the fields defaulting to absent, and a
  carried auto package's dependencies then read as not installed: listed
  as not carried, left out of the disabled-repo install that needs them,
  their recorded `systemctl` commands dropped. The closure is a
  collect-time observation nothing at load time can rebuild from leaf
  closures, since sharing a closure does not say which package needs
  which. **Semantic staleness.** Its refusal tests read
  `testdata/fixtures/snapshot/schema-28-leaf-closures-only.json`, and each
  first loads the same payload with the closures at the current version.
- 29 -> 30 retyped `selinux.boolean_overrides` from free-form JSON
  objects to `SelinuxBoolean { name, value }`, the booleans set with
  `setsebool -P` as the policy store records them. The old objects were
  the booleans whose running value differed from the stored one, which is
  every runtime-only change and no persistent one. The same bump adds
  `selinux.disabled_modules` and `selinux.boolean_conflicts` (aggregate
  only). **Unreadable and semantically stale.** It is the first bump whose old payload fails to
  deserialize, so `load()` now reads `schema_version` alone before the
  rest, and the refusal is the version message rather than a field error.
  The refusal tests read
  `testdata/fixtures/snapshot/schema-29-selinux-runtime-booleans.json`,
  and the core test also loads it at the current version to show the
  field error the order avoids.

- 30 -> 31 added the machine-state class: a `machine_state` disposition,
  `config.withheld`, `unmanaged_files.withheld` and the sysctl body
  `withheld`. A schema-30 payload parses, but its keytab, SSH host keys
  or IQN are ordinary config entries the export copies into the image,
  or were dropped by a silent list with nothing to say so. **Semantic
  staleness**, with a disclosure cost. The refusal tests read
  `testdata/fixtures/snapshot/schema-30-keytab-carried.json`; the core
  test also loads it at the current version, where machine-state
  validation refuses it. From 31 on, `load` also runs
  `machine_state::validate`, so a hand-written fixture with a config
  entry at a class path fails to load: use a `MachineState` entry or a
  `withheld` row.
  The same release adds `ConfigShadow::Repositories`, `RepoFile::rejected`
  and `AggregatePrevalence::payload_hosts`, riding the same bump: a
  schema-30 snapshot's repo config twins are live and its rejected keys
  unmarked, so rendering it ships a repo file or key on either of two
  controls. `load` also runs `repo_ownership::check_repo_ownership`, so a
  hand-written fixture whose config row at a repo path is not shadowed, or
  whose ownerless key is included, fails to load: run
  `settle_repo_ownership` on it first.
  `UnmanagedFile::payload_redaction` rides it too: a snapshot without it
  came from a bundler that copied unmanaged text raw, and its tarball's
  `unmanaged/` holds the credentials it does not mark.
- 31 -> 32 replaced each user's `containerfile_strategy` with one section
  switch, `UserGroupSection::local_user_delivery` (`provisioning`, the
  default, or `image`). A schema-31 payload parses: the users are JSON
  objects, so the old key rides along unread, and the switch defaults to
  `provisioning`. The users its operator set to `useradd` would then leave
  the Containerfile with nothing to say so. **Semantic staleness**, and
  the old choice cannot be mapped: it was per user, the switch is not. The
  refusal tests (`schema_31_refused` in all three loaders) read
  `testdata/fixtures/snapshot/schema-31-user-strategy.json`; the core test
  also loads it at the current version, where it parses, so the version
  gate is what refuses it.
- 32 -> 33 added the `ownership` section: owner, group and mode of every
  host path the export can carry, keyed by image path, and the accounts
  those paths name. A schema-32 payload parses with the section absent,
  and the renderer reads an absent section as every host-byte write
  `Unknown`, so the export would fall back to root ownership and a narrow
  mode for every carried file. The owner names are a scan-time
  observation: a system uid cannot be mapped back to a name later.
  **Semantic staleness.** The refusal tests (`schema_32_refused` in all
  three loaders) read
  `testdata/fixtures/snapshot/schema-32-no-ownership.json`, an unmanaged
  file with its owner and mode on the provenance; the core test also
  loads it at the current version, where it parses with no section.
  The section's values that reach build instructions (`AccountName`,
  `Mode`, `Destination`) parse at load through
  `try_from = "String"`, so a hand-written fixture with a mode like
  `"644"` or a name with a space is a load error, not a render refusal.
  The machine-state member `pkcs12_archive` and the step
  `supply_pkcs12_archive` ride the same unreleased bump: a schema-33
  snapshot from before them carried DER keys and PKCS#12 archives as
  ordinary unmanaged payloads.
- 33 -> 34 changed what `UnmanagedFile.content_hash` is a digest of: the
  copy the bundler ships, empty when nothing ships, where the walk used to
  hash the host's file as read. No field changed. A schema-33 payload
  parses with every digest intact, and one beside a redacted or withheld
  copy is an oracle for the secret it hid, which refine would re-export
  and the fleet merge keep as variant identity. Nothing in the payload
  tells the two kinds of digest apart (an unchanged file's are the same),
  so no load-time pass could drop only the stale ones. **Semantic
  staleness**, with a disclosure cost, and the first bump with no change
  to the JSON at all: the meaning of a field is part of the contract. The
  refusal tests (`schema_33_refused` in all three loaders) read
  `testdata/fixtures/snapshot/schema-33-host-file-digest.json`, a redacted
  and a withheld file each beside its host-file digest; the core test also
  loads it at the current version, where the digests survive, so the
  version gate is what refuses it.

- 34 -> 35 replaced every row's disposition with the `Disposition`
  format: `decided` with `include`, an optional typed `reason` and
  `edited`; `locked` with its reason; `informational` with an optional
  advisory. The rows' `locked` and `attention_reason` fields went (a unit
  state row records the facts `adds_links` and `reads_unknown` in place of
  its notes), and so did
  `kernel_boot.grub_defaults`, which no collector wrote. A schema-34
  payload does not deserialize at the current version: its `actionable`
  and `machine_state` kinds are no variant. It is also semantically stale:
  a lock it records has no reason, and nothing in it says which rows an
  operator edited. **Unreadable and semantically stale.** The refusal
  tests (`schema_34_refused` in all three loaders) read
  `testdata/fixtures/snapshot/schema-34-finding-kind-dispositions.json`;
  the core test also loads it at the current version, where it is a
  field error. `KernelBootSection` now refuses unknown fields
  (`grub_defaults_is_gone`). The older refusal tests that reload a
  closed version's payload at the current version first rewrite its
  dispositions with `crates/core/tests/support/current_dispositions.rs`,
  included by path in core and refine and by `include!` in cli's
  aggregate tests, so they still prove the version gate refuses it.

- 35 -> 36 gave a fleet item's `AggregatePrevalence` what each host
  decided on it: `included_on`, `edited_on` (of those, by an edit),
  `no_decision` and `reasons` (the hosts per host-fact exclusion
  reason), with `explicit_on` reserved for packages. In the same
  version, `anaconda_on` (a package's hosts that installed it with
  anaconda, which the fleet platform lock and the lock check read) and
  `other_payload_counts` (a one-payload item's competing payloads, for
  `tied_winner`) were added; both are skipped when empty. A schema-35
  aggregate parses with every tally zero, which reads as a fleet that
  included nothing, and the merged rows cannot rebuild them: each keeps
  one host's disposition. **Semantic staleness.** The refusal tests
  (`schema_35_refused` in all three loaders) read
  `testdata/fixtures/snapshot/schema-35-aggregate-without-tallies.json`;
  the core test also loads it at the current version, where it parses
  with `included_on` zero, so the version gate is what refuses it.

- 36 -> 37 (containerfile simplification spec § 6.5, decision 16) added the
  base image's facts and removed what only the retired Containerfile
  blocks read, in one change. **Added:** `baseline.release` (the base's
  `os-release`), `baseline.accounts` (its users and groups with ids),
  `baseline.paths` (its directories, with owner, group and mode, and its
  directory links under `/etc`, `/opt` and `/usr/local`),
  `baseline.installs_weak_deps`, and `rpm.ghost_paths` (the host's
  `%ghost` paths). The base facts are required whenever `baseline` is
  present: an `exec` that fails in the baseline container fails the
  extraction, so a snapshot has every base fact or no `baseline`.
  **Removed:** `SysusersDeclaration.id` and its type `SysusersId`,
  `SysusersFile` with `SysusersFileName` and its error (a declaration is
  now the declaring file's name, `declared_by: Option<String>`), and
  `HostUser.shell`. A schema-36 payload does not parse at the current
  version: its `baseline` lacks the new facts, which are required, so
  deserialization fails with a missing-field error. The version gate
  refuses the file first, with `unsupported schema version: 36`, before
  that error can surface. **Structural incompatibility.** The
  refusal tests (`schema_36_refused` in all three loaders) read
  `testdata/fixtures/snapshot/schema-36-baseline-packages-only.json`, a
  `baseline` holding packages alone; the core test also changes that
  fixture's version to 37 and asserts the missing-field error, so the
  structural failure is covered apart from the gate.
  `selinux.module_inventory` rides the same unreleased bump, required
  with no `serde(default)`: a section without it holds no custom module
  whether the store was read in full or not, so absence cannot be read
  as complete. A schema-37 snapshot from a build before it is a
  missing-field error, not a version refusal; no released version wrote
  37 (`selinux_without_module_inventory_refused`).
- 37 -> 38 retyped `kernel_boot.locale` from the host's `LANG` as a
  string to every setting its `/etc/locale.conf` holds
  (`LocaleSettings`, a map keyed by `LANG` and the `LC_*` names, a name
  `locale.conf(5)` does not list refused at load), and added
  `baseline.locale`, the base's settings, required whenever `baseline`
  is present. The kernel and boot section now writes the host's
  settings into the image when they differ from the base's, so a
  schema-37 snapshot would drop every `LC_*` setting and read as
  differing from a base it was never compared with. **Unreadable and
  semantically stale.** The refusal tests (`schema_37_refused` in all
  three loaders) read
  `testdata/fixtures/snapshot/schema-37-locale-lang-only.json`; the core
  test also loads it at the current version, where it is a field error,
  and with the locale rewritten as settings, where it loads. Unlike
  `module_inventory` above, this did not ride the unreleased 37: the
  field changed type, and a dev snapshot holding the string would fail
  with a field error rather than the version message.
  `baseline.accounts.logins` (each base user's shell and home),
  `baseline.accounts.members` (each base group's members) and
  `users_groups.system_users` / `system_groups` (with each group's
  `gshadow_members`) ride the unreleased 38,
  required with no `serde(default)`: an absent list would read as a host
  with no system account edits, so nothing would be carried or reported.
- 38 -> 39 put `kernel_boot.argument_tallies` and
  `kernel_boot.argument_order` on every snapshot, both required with no
  `serde(default)`. Each operator kernel argument is a row with a
  `disposition` (replacing `carried` and `reason`), a `selected` value,
  observed or typed in refine, and, on a fleet, an `aggregate`; the order
  has one entry per occurrence. The kargs.d file is built from the rows,
  and load refuses rows the render cannot honor (`check_arguments`,
  `SnapshotError::KernelArgument`). **Unreadable and semantically
  stale.** A schema-38 snapshot records no decision per argument, its
  fleet tallies carry no host decision counts, and a fleet's order of
  interleaved arguments such as `hugepagesz` and `hugepages` cannot be
  recovered from it. The refusal tests (`schema_38_is_refused` in all
  three loaders) read
  `testdata/fixtures/snapshot/schema-38-kernel-arguments-without-decisions.json`;
  the core test also loads it at the current version, where it is a
  field error, and with the rows written in, where it loads.
  The machine-state member `java_keystore` and the step
  `supply_java_keystore` ride the same unreleased bump: a schema-39
  snapshot from before them withheld a Java keystore as
  `private_key_file`.
- 39 -> 40 dropped the `/var` directory walk: the storage section's
  directory list and its advisory, the fleet ownership record's
  per-directory tallies, and the advisory type are gone. A schema-39
  payload still deserializes, since serde ignores the keys it no longer
  knows, but it was collected and rendered under a feature that no
  longer exists. **Semantic staleness**, and the rule that a type change
  is a new schema. Re-scan.
- 40 -> 41 dropped `rpm.baseline_package_names` and `rpm.base_image`,
  the RPM section's copies of the snapshot's `baseline` and
  `target_image`; readers take those. A schema-40 payload still
  deserializes, but the rule that a type change is a new schema holds.
- 41 -> 42 settled each fleet user's password, shell, home, sudo flag
  and SSH keys across the hosts that have the user: a field they agree
  on keeps its value, one they disagree on takes the value that grants
  least, and `users_groups.fleet_fields_differ` records it for the
  fleet notices. That field defaults to empty, so a schema-41 aggregate
  parses, with each user's first-host password hash and kept keys
  intact and no notice; loading never reruns the merge. **Semantic
  staleness**, with a credential cost. The refusal tests
  (`schema_41_is_refused` in all three loaders) read
  `testdata/fixtures/snapshot/schema-41-aggregate-users-first-host.json`;
  the core test also loads it at the current version, where the hash
  and key load intact with no notice, so the version gate is what
  refuses it.
  The `user_unit_enablement` report advisory rides the same unreleased
  bump: no released version wrote 42, and a schema-42 snapshot from a
  build before it simply has no enablement links.
- 42 -> 43 gave the row of a personal crontab its `crontab`: the file's
  text, or why there is none. A schema-42 row parses with neither, and
  the export would drop the crontab without a word. The text is read on
  the host. **Semantic staleness.** The refusal tests
  (`schema_42_is_refused` in all three loaders) read
  `testdata/fixtures/snapshot/schema-42-crontab-path-only.json`.
  Loading also checks each cron row (`CronJob::check_crontab`): a
  personal crontab's row holds a `crontab`, and no other row does.
- 43 -> 44 removed the finding kind `certificate`, because redaction
  leaves a certificate in place. A schema-43 finding of that kind does
  not parse, and the certificate it names is a placeholder in the
  snapshot, which only a scan of the host can undo. **Removed variant**
  and stale content. The refusal tests (`schema_43_is_refused` in all
  three loaders) read
  `testdata/fixtures/snapshot/schema-43-certificate-finding.json`. The
  same version adds the finding kinds `removed` and `kept`, and the
  field `secrets_in_place`. No
  released version wrote 43; 0.9.1-beta.5 wrote 44.
- 44 -> 45 removed `lang`, `static`, `version`, `shared_libs`,
  `review_status` and `notes` from a non-RPM item, and gave every
  program the one method `ELF binary`. A schema-44 snapshot parses, but
  its programs keep methods such as `readelf (go)`, which is part of the
  key an aggregate merges by, and it lists programs that a scan now
  leaves out: those in a packaged `/opt` directory, a Python environment
  or containers storage. **Semantic staleness.** The refusal tests
  (`schema_44_is_refused` in all three loaders) read
  `testdata/fixtures/snapshot/schema-44-program-with-guessed-language.json`.
  No released version wrote 45: a later change on the way to the next
  release can ride it.

The second argument does not follow from the first. A renamed field
would force the bump even if the data were recoverable, and stale
semantics force it even when the payload parses. Check both.

### When to Bump the Version

Bump `SCHEMA_VERSION` whenever you change the `InspectionSnapshot`
struct in a way that changes the JSON shape:

- Adding a new `Option<T>` field with `#[serde(default)]` is safe
  without a bump (old JSON deserializes with `None`/default).
- Removing a field, renaming a field, or changing a field's type
  **requires** a bump, and so does removing a variant of a serialized
  enum: an old payload that holds it fails with a parse error, not with
  the message to re-scan.
- Adding a **variant to an existing serialized enum** requires a bump.
  Old readers reject the new string; and when the variant records a
  decision the collector makes, a snapshot without it is not merely
  missing a value, it is a snapshot from before that decision existed.
- Adding a new `SectionData` variant **does not** require a bump
  (new sections are `Option` fields on the snapshot, defaulting to
  `None` for old JSON).
- Changing what a field's value **means** requires a bump when an old
  value is wrong or unsafe to keep, even with the JSON unchanged: 33 ->
  34 changed only what `content_hash` is a digest of.

### What a Bump Touches Besides the Constant

`cargo test --workspace` finds most of these, but knowing them up front
saves a round trip. Test files embed `"schema_version": N` as a raw-JSON
or `json!` literal in `crates/cli/src/commands/aggregate.rs`,
`crates/cli/tests/refine_e2e_test.rs` and
`crates/refine/tests/normalize_test.rs` (the `load_for_refine` cases), and
`crates/core/tests/snapshot_test.rs` plus the `snapshot.rs` unit tests
name specific accepted and rejected versions.
`testdata/e2e-fixture.tar.gz` holds a serialized snapshot that
`crates/refine/tests/testdata_tarballs_load.rs` loads, so it has to be
rewritten at the new version: change the one `schema_version` value in
its `inspection-snapshot.json` and re-pack it, leaving out any macOS
`._` AppleDouble member and xattr headers a Finder or `bsdtar` pack adds.
The System Tuning fixtures under
`crates/web/ui/src/__tests__/fixtures/system-tuning/` record the health
body, which states the version; re-record them with
`UPDATE_SYSTEM_TUNING_FIXTURES=1` (the command is in
`crates/web/tests/system_tuning_fixtures_test.rs`).

Nothing fails when these go stale: this file,
`docs/reference/snapshot-schema.md` (it states the current version and
quotes the refusal message), and the literals in
`scripts/tests/check-sensitive-tarballs-test.sh`, which that script does
not check but which should not read as an old snapshot.

A bump also wants a test that the version just closed is refused
through every production loader, with a payload that shows why it is
refused: `InspectionSnapshot::load` (`crates/core/tests/snapshot_test.rs`),
refine's `tarball::from_tarball`, which goes through `load_for_refine`
(`crates/refine/tests/tarball_test.rs`), and `inspectah aggregate`'s
`load_snapshot_from_tarball` (unit tests in
`crates/cli/src/commands/aggregate.rs`).

### The serde(default) / skip_serializing_if Pattern

New `Option` fields on `InspectionSnapshot` follow a consistent
pattern:

```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub new_field: Option<NewType>,
```

For boolean flags:

```rust
#[serde(default, skip_serializing_if = "crate::is_false")]
pub new_flag: bool,
```

This keeps serialized JSON minimal (omitting `null` and `false` values)
while ensuring older JSON without these fields deserializes cleanly.
Missing either annotation breaks one direction of the roundtrip.

### Required Fields Are Probed Before the Full Parse

`baseline` and `target_image` are plain fields, not `Option`, so every
in-memory snapshot carries a base and a target. Making them required
did not bump the version: a snapshot that loaded before already had
both, and its JSON is unchanged (`a_valid_snapshot_round_trips_unchanged`
in `crates/core/tests/snapshot_test.rs` holds this on the gate B
fixture).

A required field without `serde(default)` turns a missing value into
serde's missing-field text, so `load` reads a small `Probe` first: the
version and each required field as `Option<serde::de::IgnoredAny>`. A
wrong version is refused first, then a missing or `null` `baseline` gets
`SnapshotRefusalKind::SnapshotWithoutBaseline` and a missing `target_image`
`SnapshotWithoutTarget`, the catalog sentences, before the full
deserialize runs. A new required field that needs a clear refusal goes
in the probe the same way; one that does not can rely on serde's text.

Tests build a snapshot with `InspectionSnapshot::new()` or the
test-only `Default`, both behind core's `test-support` feature, which
fill the fields from `inspectah_core::test_support` (`test_target`,
`test_base`, an empty RHEL 9.6 base). Production code builds one with
`InspectionSnapshot::compared_with(target, baseline)`.

### Aggregate Snapshots Share the Schema

Aggregate aggregation (`inspectah aggregate`) reads individual host snapshots
and produces a merged output. The aggregate metadata
(`AggregateSnapshotMeta`) is stored on the same `InspectionSnapshot`
struct. If you bump the schema version, aggregate re-aggregation also
requires re-scanning all constituent hosts.

## Why This Matters

Since schema 30 an old snapshot is refused by version before its fields
are read, so a retyped field no longer turns the refusal into an opaque
serde error. A required field without `serde(default)` still does that
to a snapshot **of the current version** that lacks it, such as a
hand-written fixture. With the window closed to an
exact match, a snapshot from the prior release no longer loads at all --
get the serde annotations right on the first commit, and re-scan rather
than rely on a grace period that no longer exists.

## See Also

- `crates/core/src/snapshot.rs` -- schema version, `load()`, all fields
- `crates/core/src/types/` -- section types referenced by snapshot
- `crates/core/src/types/aggregate.rs` -- `AggregateSnapshotMeta`
