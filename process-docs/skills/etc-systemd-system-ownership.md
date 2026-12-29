---
name: etc-systemd-system-ownership
description: Who owns each thing under /etc/systemd/system. A mask is a state, a link is a state or a link finding, a storage unit's file and a local unit's file are config entries, a full shadow and a unit's drop-ins are drop-in rows, the default target is its own record; the config walk and the orphan pass exclude the three dependency directories; a timer's state, file and schedule each have one control; an unmanaged file there is withheld. Under /etc/systemd/user, only an enablement link to a carried admin user unit is recorded.
---

# Who owns what under `/etc/systemd/system`

Several inspectors read `/etc/systemd/system`: the config walk records
unowned and modified files there, the units inspector reads states, links,
drop-ins and shadows, and the scheduled inspector reads timers. Each thing
found there has one owner and one control, so the export has one writer
for each file and one row that decides it. This is the contract, from
§ 7.7 and § 8 of the units spec. A new reader of the directory takes its
place in these tables or leaves the thing to its owner.

## Each path directly under the directory

The units inspector decides by the form of what is at
`/etc/systemd/system/<name>`, testing a symlink before anything else:

| What is at the path | Recorded as | Its file is written by |
|---|---|---|
| A link to `/dev/null`, or a zero-length regular file | A `Masked` state change when the name and the fragment under the mask classify as carried; a mount finding with state `Masked` when they classify as advisory. Nothing else. | Nobody. `systemctl mask` makes the link in the image. |
| A link to another unit's file | Nothing, or a `ManualLink` with relation `Alias` when the unit's `Alias=` does not name it. | Nobody. |
| A regular, non-empty file of a storage kind (`.mount`, `.automount`, `.swap`) | A mount finding. The file is a config entry. | The config tree, on the config row's decision. |
| A regular, non-empty file of an ordinary kind with a vendor file of the same name | A full shadow in `units.drop_ins`. | The drop-in writer, on that row's decision. The config entry at the path is `Inventory` with `shadowed_by` set. |
| A regular, non-empty file of an ordinary kind with no vendor file | A `Local` fragment. The file is a config entry. | The config tree, on the config row's decision. |
| `default.target`, a link | The `DefaultTarget` record, its own row and its own `set-default` line. It is not an alias. | Nobody. `systemctl set-default` makes the link in the image. |

- **A mask has one representation.** However the host wrote it, a mask is
  a state and the export carries no file for it. The config walk skips
  symlinks, and zero-length regular files with a unit suffix, directly
  under the directory (`is_systemd_unit_symlink`), and `staged_writes`
  withholds a zero-length file at a unit path from any other route.
- **A storage unit's file has one owner, the config section.** A regular
  `/etc/systemd/system/tmp.mount` beside a vendor `tmp.mount` is a config
  entry under its own toggle, not a full shadow, and the unit is advisory.
- **A storage unit's file can land under another name.** A mount unit
  file whose `Where=` passes through a directory the base holds as a link
  into `/var` (`baseline.paths`) is written as the unit systemd names for
  the resolved path, `Where=` rewritten (`render/mount_rename.rs`, decided
  once in `staged_writes` and kept in `StagedWrites::mount_renames`), and
  the plan enables that name when the finding is enabled and the renamed
  file is among the stager's final `writes`; a rename the stager withheld
  (a conflict at the new name, an ancestor conflict included) is advised as
  before with the conflict named, never enabled. The config
  row keeps its own path and toggle. Anything keyed by a staged destination
  that needs the host file behind it must map the new name back through
  `mount_renames`: the ownership include set does, or the file has no
  record and fails closed to `0600`, and so does the secrets review's
  carried set. Rewrite each offer's own bytes (`MountRename::rewrite`),
  never one payload per path, or two differing copies dedupe into the last
  one and slip past the conflict rule. An automount is never renamed, and
  neither is a mount unit whose stem the source host gives an automount in
  any state (excluded included): systemd pairs them by name, and checking
  that both halves survive staging costs more than the rare case is worth.
  A renamed unit that assigns `Also=` is not enabled: rule 7 reads members
  under the source host's name. When unsure, fall back to `Kept`: the old
  name and the old advice plus a reason line, never more machinery. Read
  sections and keys over core's `numbered_logical_lines`, so a continued
  section header (`[Install]\` then a blank line) is read as systemd reads
  it, and rewrite `Where=` over `physical_line_spans`, the same line model
  with byte ranges, so CR-only and NUL-delimited files rename too.

## Drop-ins

- `/etc/systemd/system/<unit>.d/*.conf` is collected for every unit name
  that parses, plus `*.device.d` and `*.scope.d`, and for generated
  parents. The drop-in row owns the file; the config entry at the same path
  is `Inventory` with `shadowed_by` set (`shadow_service_owned_paths` in
  `crates/pipeline/src/collect.rs`). A drop-in on a generated parent is
  carried and does not bring the parent back.
- A `.conf` in a type-wide directory (`service.d`) belongs to no unit.
  It is not a drop-in row: an unowned one reaches the snapshot as a config
  entry like any other unowned file under `/etc`. Whether a
  package-owned, unmodified one reaches a single-host snapshot is not
  verified (§ 13 run R2).
- A `.conf` in a dash-prefix directory (`a-.service.d`) is a drop-in row
  like any other: `collect_drop_ins` skips only the type-wide names, so
  `a-.service` is the row's `unit` and the config entry at the path is
  shadowed by it. Its toggle and writer are the drop-in row's.
- Neither is ever an install file of the units sharing that prefix or
  type, because `enable` does not read `[Install]` there (measured). Both
  are runtime sources all the same: an enabled instance's
  `required_config` and `data_paths` read their `[Service]` settings
  (`instance::runtime_drop_ins`, see
  [unit-install-state](unit-install-state.md)).
- Which drop-ins are install files, and what excluding one does to a
  unit's command, is in
  [service-omission-model](service-omission-model.md) (rule 5's drop-in
  half and rule 7).
- `SystemdDropIn.unit` stays a `String`: a drop-in may name a `.device` or
  `.scope`, which `UnitName` does not admit.

## Dependency directories

`*.wants/`, `*.requires/` and `*.upholds/` hold links, and a link is unit
state, never configuration. The units inspector reads them for the install
state and the link findings ([unit-install-state](unit-install-state.md)).
**The config walk excludes all three** (`UNIT_DEPENDENCY_LINK_GLOBS` in
`crates/collect/src/inspectors/config/walk.rs`, part of
`is_excluded_unowned_path`). The walk follows links, so without the
exclusion it records the linked unit's content at the link's path, and the
export stages a plain file where the link was. Every dependency directory
systemd reads links from belongs in the list, for that reason:
`*.upholds/*` is as much a link directory as `*.wants/*`, and a new one
systemd adds goes there too. **The orphan pass applies the same list**,
through the walk's own exclusion predicate (`is_refused_unowned`, see
[ghost-config-files](ghost-config-files.md)): it takes any `/etc` file
whose basename holds a removed package's name, so without it a link named
after the package became an `Orphaned` copy of the unit file.

## What stays with the scheduled inspector

| Fact | Owner | Control |
|---|---|---|
| A timer is enabled, disabled or masked | Units (`state_changes`) | The unit row |
| A local timer's file, and its paired service's file | Config (`config.files`), like every other local unit file | The config row |
| When a timer fires and what it runs (`OnCalendar=`, `ExecStart=`, description, trigger) | Scheduled (`systemd_timers`) | None. It is a description. |
| What a cron file under `/etc` runs | Scheduled (`cron_jobs`) | None. The file's config row carries it. |
| A personal crontab | Scheduled (`cron_jobs`) | Its own row |
| At jobs | Scheduled | None |

**Each fact has one control, and a fact that depends on another is
resolved at render by omission, never by a second writer.** An `enable`
depends on the unit file being in the image: if the operator excludes a
local timer's file, the `enable` is omitted with a reason, and nothing
else writes the file or enables the unit. The generated
`flatpak-provision.service` never lands over a collected one
([unit-state-correctness](unit-state-correctness.md)).

## Unmanaged files

An unmanaged file anywhere below the directory is withheld by one shared
decision, `configtree::unmanaged_withheld`, before bundling, extraction and
render ([unit-state-correctness](unit-state-correctness.md)). A unit file
belongs to the config section; the unmanaged route never writes there.

## `/etc/systemd/user`

No inspector reads user unit state, so the config walk is the only
recorder there. Unit files directly in the directory are config entries
like any other unowned or modified file. The links in
`*.wants/` and `*.requires/` are excluded by glob, with one rule cut out
of the glob, by target and never by list
(`user_unit_enablement_link` in `walk.rs`,
`UserUnitEnablement::from_link_path` in `core::types::config`):

- A link whose chain ends at a unit file that can back its name,
  directly in `/etc/systemd/user`, is held until the walk is over: the
  file of the same name, or for an instance (`agent@work.service`) its
  concrete file or its template's (`agent@.service`)
  (`UserUnitEnablement::candidate_files`). The file the unit loads from is
  `ConfigSection::user_unit_file`: the first candidate the section holds
  a row for, an entry or a withheld row, as systemd takes an instance's
  concrete file over its template's. The collector and the renderer both
  ask it, so they check the same file. The link is recorded only when it
  points at that file and the file is an entry the section carries as a
  file: content captured, not an advisory. A link to the template while
  the instance's concrete file exists records nothing. The record is an
  `Informational` placeholder with the `user_unit_enablement` advisory, no
  content, at the link's path. The link is read with `read_link` and
  `resolve_final_target` and nothing is opened, so a link to a FIFO or a
  withheld file records nothing.
- The Containerfile's User Units section, after the configuration COPY,
  runs `systemctl --global enable` once per unit, however many links name
  it, when the stager writes the file the unit loads from, and writes an
  `# Omitted:` line when it does not. That file's row is the one control:
  excluding an instance's concrete file in refine omits the unit, even
  with the template carried.
- **A link to a vendor unit (`/usr/lib/systemd/user/...`) records nothing,
  and that is a documented limit.** Carrying it would mean evaluating the
  user presets of the base image, which nothing does. A dangling link and
  a link to a unit of another name record nothing either.
- `*.upholds/` has no exclusion here: only the system directory's
  `.upholds` glob exists. A user `.upholds` link to an admin unit is
  followed by the walk and collected as an ordinary config entry holding
  the unit's content at the link's path; one to a packaged vendor unit is
  skipped as package-owned through its target.
- Bare names directly in the directory are not covered by any rule
  (`is_systemd_unit_symlink` is scoped to `/etc/systemd/system`). An
  alias to a vendor unit is skipped as package-owned through its target;
  an alias to an admin unit is collected as a copy of that unit's content
  under the alias name; a mask link to `/dev/null` is collected as an
  empty file, which systemd also reads as a mask. Only `dbus.service` has
  an exact exclusion. An admin unit's `Alias=` is written by
  `systemctl --global enable` in the image, so no separate alias handling
  is needed for an enabled unit.

## What this contract does not cover

The general rules for two inspectors claiming one path anywhere under
`/etc`, and the other claimants (quadlets, repo files, GPG keys), are not
written down yet; [cross-inspector-shadow-passes](cross-inspector-shadow-passes.md)
has the mechanism.

## Related

- [service-omission-model](service-omission-model.md): what each row's command needs from the export
- [unit-install-state](unit-install-state.md): how the links become a state
- [unit-state-correctness](unit-state-correctness.md): the staging decision and the unmanaged rule
- [cross-inspector-shadow-passes](cross-inspector-shadow-passes.md): one file in two inventories
