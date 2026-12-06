# Carried-file ownership: one resolver

`crates/pipeline/src/render/ownership.rs` builds one `OwnershipPlan` per
render (`OwnershipPlan::from_snapshot`). Every ownership line, account
line, tmpfiles `d` line owner, notice and report row comes from it.
Nothing else reads the snapshot's `ownership` section or
`VarDirectory.ownership` to decide output: a new surface that needs an
owner, group or mode asks the plan.

## The include set

The plan covers exactly what the render carries:

- every `staged_writes(snap).writes` entry whose kind stages host bytes
  (`ConfigFile`, `RepoFile`, `GpgKey`, `FirewallZone`, `DropIn`), joined
  by `Destination` to `ownership.paths`;
- every quadlet unit `staged_quadlets` lists, at the path `COPY quadlet/`
  gives it (`/etc/containers/systemd/<name>`, whatever directory the scan
  read it from), with the record at the host path its bytes came from
  (`QuadletUnit.path`). One from a directory the scan records nothing
  for (a home directory, `/usr/share/containers/systemd`) fails closed.
  The plan and the stager read the same list, so a unit is staged at
  its planned mode and two units with one name plan and stage the later
  one;
- every included, not withheld unmanaged item outside `/srv` that is not
  a symlink (a `/srv` finding belongs to the `/var` strategy);
- every `Directory` record above one of those or above an included,
  not withheld unmanaged link, and no other directory. The link is never
  planned, but a recorded `0700` directory that holds only a link would
  otherwise be made by the unmanaged section's `mkdir -p` at `0755`;
- the accounts the carried tmpfiles.d fragments name, line by line. A
  fragment the render writes (a staged `/etc` config fragment, refine
  edits included, or the staged target of an unmanaged link) is parsed
  from that content with `TmpfilesLine::from_content`. Only a carried
  fragment whose content the snapshot lacks, an unmanaged one, reads
  the scan's recorded lines in `ownership.tmpfiles_accounts`: the render
  never reads payloads, because a refine session imported from a bare
  snapshot has none and the two export paths must plan alike. The
  fragments themselves come from the include set alone
  (`carried_fragments`): staged writes in a tmpfiles.d directory,
  carried unmanaged `/usr/local/lib/tmpfiles.d/*.conf` items, and
  included unmanaged links there resolved one hop to a carried target.
  Recorded lines are a content source, never the discovery source: the
  scan records nothing for a fragment whose lines name no account, so
  discovering from them misses a fragment an edit gave its first
  account;
- the `/var` directories whose effective backing is `Provision`, as
  `var_lines`.

Generated content (cron units, the flatpak service, the kargs file) gets
no entry and keeps `0644 root:root`. A symlink is never planned: the plan
has no symlink kind, so no link is a `chown` or `chmod` operand.

## Resolver order, per subject

Owner (user namespace) and group (group namespace) resolve independently:

1. Id 0 is `Root`, by id, never by name.
2. `Unknown` ownership: both subjects `Fallback(StatFailed)`; no record
   at all: `Fallback(NotRecorded)`.
3. `Unnamed`: `Fallback(OrphanId)` without a host name,
   `Fallback(InvalidName)` with one.
4. A local account (the users section lists the user, lists the group as
   custom, or the group is a listed user's own same-named primary
   group, and the ownership does not record it as `Directory`: a
   recorded directory source is read first, so a directory account is
   never local on any path): under `Image`, `ByName` when the users block creates it; then
   `ByNumber { via: Provisioning }` when `ProvisioningDelivery` has it
   `AtId` the recorded id, under either delivery value; otherwise
   `Fallback(NotDelivered)` with the gap (`Refused`, `Excluded`,
   `NoFixedId`).
5. A `LocalFiles` account not in the users section: a system account.
   The plan's `create` list gets it at the host's id (with no id when a
   fleet left it unpinned, below), and a user's
   primary group enters `create` ahead of it whether or not a path names
   the group. A primary group that is unnamed, local or a directory group
   makes the user `Fallback(Uncreatable)`, with no `useradd`.
6. A `Directory` account: `ByNumber { via: Directory }`, never created;
   `Fallback(NotPinned)` when a fleet left it unpinned.
7. A tmpfiles name NSS did not know: `Fallback(NotFound)`.

**Directory accounts are never created** (convergence spec § 6.10,
decision 16). An account that is local on one host and from a directory
on another merges as `Directory`. The fleet merge leaves such names out
of the users list, and `ProvisioningDelivery` and the users block skip
any the list still names (`DirectoryNames`). A local user in a
directory group is still delivered (§ 6.12), with the group left off its
lines (`DirectoryNames::deliverable`): a supplementary one is dropped,
and a primary one becomes `users` (gid 100, shipped by `setup`), since
any line naming the group would create it. The plan reports each with
`NoticeRow::DirectoryNotCreated`: every directory account a fleet host
had locally, and every one the users section lists.

`ProvisioningDelivery` (`render/users.rs`) is the one walk
`render_kickstart` and `render_blueprint_toml` render from, so the
resolver's idea of what provisioning creates cannot drift from what the
two fragments write. A user's own group is `AtId` only when both
fragments write its gid: under `Image` the blueprint leaves the gid out
for a user the users block creates (the osbuild workaround), but step 4
places that group by name first anyway.

## Fallback table

| Cause | Image owner and group | Image mode |
|---|---|---|
| `stat` failed or not recorded | `root:root` | `0600` file, `0700` directory |
| Owner falls back | `root` for the owner | host bits; a file's special bits cleared |
| Group falls back | `root` for the group | host bits, group bits cleared; special bits cleared |

The mode starts from the scan's clamp when there is one. Nothing in the
plan widens a host mode, and no path defaults to `0644`. A carried path
the token set refuses as an `ExportPath` is not planned; it is a
`RefusedPath` row with the mode it stages at, both subjects treated as
`root`.

## The setuid rule

`PlannedPath.mode` holds permission bits only; `special` holds what the
ownership block restores after `chown`, which clears setuid and setgid.

- File setuid or setgid carries only when neither subject falls back and
  the image mode is neither group- nor world-writable. `Root` counts. A
  kept bit adds one `NumericSpecial` note (the stern warning) per
  distinct `via` among its `ByNumber` subjects, so a provisioned owner
  with a directory group gets both.
- Sticky on a regular file is dropped with no note: it does nothing on
  Linux.
- Directory setgid carries unless the group falls back; sticky always
  carries; setuid carries only when both subjects carry.
- Every dropped bit is a `SpecialDropped` note with its reason.

## The ownership block

`ownership_section_lines` (`render/containerfile.rs`) renders the block
right after the users block, from the plan alone:

- **Guards first**, one `RUN`, two checks per `NumericGuard`: the id is
  not another account's, and the name is not at another id. They sit
  after the packages, so an account a package created at its own id is
  caught.
- **Then one `RUN`, in this order:** the link refusal, `chown -h` grouped
  by owner and group, directory `chmod`, then file `chmod`.
- **The link refusal (`link_checked`) checks every directory above every
  `chown` and `chmod` operand, down to below its carried root, and each
  `chmod` operand itself.** `chown -h` acts on a final link but, like
  `chmod` and `mkdir`, follows a link in any directory above its operand:
  `[ ! -L ]` on `/opt/alias/private` passes when `/opt/alias` is the link.
  The carried roots (`CARRIED_ROOTS`) are the base's and are not checked;
  a path under none is checked up to `/`. A link there stops the build,
  since only the build can see the image; there is no render-time row.
- **`chown` before `chmod`, always.** `chown` by root clears setuid and
  setgid, so a special bit reaches the image only through a `chmod` after
  the `chown`. Never stage it: the staged mode stays `& 0o777`.
- **Every `chown` is `chown -h`.** It acts on a link itself, so a path
  that is a link in the image but was not on the host cannot redirect
  it. No operand ends in `/`, which would resolve a link (`Destination`
  normalizes it away).
- **`chmod` has no `-h`,** so every `chmod` operand is checked with
  `[ ! -L "$p" ]` first and a link stops the build. The plan has no
  symlink kind, so no carried link is ever an operand.
- **What gets a `chmod`:** `PlannedPath::chmod_restores`, every planned
  directory (the tarball stages directories at `0755`), and a file with
  a special bit or with no owner read bit (staged with `u+r` so a
  rootless build can read it). Other file modes come from the staged
  tree. `staged_file_modes` adds `u+r` only where `chmod_restores`
  holds, so the staged widening and the restoring `chmod` come from one
  test. A `RefusedPath` file gets no `chmod`, so it stages at its exact
  mode, `0040` and `0000` included: never a `u+r` nothing takes back.
- **A directory `chmod` is five digits** (`00700`, `02775`): GNU `chmod`
  keeps a directory's setuid and setgid under a four-digit mode, so
  `chmod 0700` on a base directory at `2770` leaves `2700`. Files stay
  four digits; `Mode`'s serialization is unchanged.
- **A file whose subjects are both `root` in the image gets no `chown`**,
  `Root` or a fallback: its `COPY` writes it `root:root`. **Every planned
  directory gets one, `root:root` included**: a package or base
  directory the export copies only a file into keeps its owner, and the
  `chmod` would then set the planned mode on the wrong owner.
- A `RefusedPath` row is a `# FIXME:` through `sanitize_for_comment`;
  no command names the path.

## The directory block

A deployed host takes a directory's owner and mode from the first
image layer that holds it and drops a later layer's `chown` or `chmod`
of it; a file's arrives (measured 2026-11-27 on RHEL 10.2, bootc
1.16.4 and ostree 2025.7, through an install and a `bootc switch` to a
no-cache rebuild; see "Booted hosts"). So `directory_section_lines`
(`render/containerfile.rs`) makes the carried directories, with their
owner and mode, in one `RUN` of their own, from the plan's
`directories` (`DirectoryBlock`, built by `Resolver::directory_block`).

- **Where it sits: right after the packages block, before the sysusers
  block and every later `COPY`.** After the packages, so it claims no
  package's directory: an early `mkdir` of bind's `/etc/named` froze it
  on a deployed host at the early mode, against bind's
  `0750 root:named`, and `rpm -V` flagged it (measured on RHEL 10.2).
  Before the sysusers block, whose override `mkdir -p`s
  `/etc/sysusers.d`.
- **Copies before the packages stay there, and the plan knows what they
  write.** `early_copies` (`render/containerfile.rs`) lists the trees
  and files the repository and GPG key `COPY` lines write, from
  `place_gpg_keys`, the same decisions `packages_section_lines` renders.
  A planned directory one of them makes first (its destination, a
  parent of it, or a directory the copied `config/` tree holds, read from
  the staged writes with `StagedFileKind::in_config_tree`) is left out of
  the block with an `EarlierCopy` row: a deployed host keeps that
  `COPY`'s `0755 root:root`. A directory below a copied tree that only a
  later `COPY` writes into, such as unmanaged files under a key
  directory, is not in that tree and stays in the block.
- **Held directories, from the scan's RPM data.** `Holders::shipped`
  reads `rpm.file_ownership` for the packages that ship a path,
  `rpm.baseline_package_names` for whether the base ships it, and
  `var_dirs::export_install_set` (the `/var` evidence's install set)
  for whether the image installs it. A base package's directory keeps
  the base's metadata whatever a later layer does, and an installed
  package's already exists: both are left to the package with a `Held`
  row and keep their ownership block lines. A row names the first layer
  that holds the directory: a base package, then an early `COPY`
  (`EarlierCopy`), then an installed package, so a key directory an
  installed package also ships reads as the `COPY`'s.
- **An installed package's directory is still in the block, made only
  when missing** (`BlockEntry::Held`): `if [ ! -e <dir> ]`, then made and
  set at its planned owner and mode, with no build output when it exists.
  A package that lists a directory `%ghost` does not create it, and
  `rpm.file_ownership` is `%{FILENAMES}` alone, with no file flags, so
  the render cannot tell. Without this, such a directory was made at
  `0755 root:root` (as an ancestor here, or by the later `COPY`) while its
  `Held` row claimed the package's metadata; the row now says the build
  makes it with the image's owner and mode if the package does not create
  it. Base-held directories are not in the block: a base `%ghost`
  directory is still made by the later `COPY`.
- **Presence of the rest is decided at build time.** RPM data cannot
  prove the base lacks a directory (a base directory no package owns
  reads as unheld). So each planned directory in the block is
  `if [ -e <dir> ]`: present, the build prints one line naming it and
  leaves it; missing, it is made and set. Each gets a conditional
  `MaybeBase` row: if the base image already holds it, a deployed host
  keeps the base's owner and mode. With no baseline, the row also names
  an uninstalled package that ships it.
- **Parents first, never `mkdir -p`.** `entries` holds each planned
  directory and every ancestor up to the nearest one a base package
  ships, sorted by path, so a parent precedes its children. An ancestor
  is made only when missing, at `0755 root:root`: one with no record had
  that on the host.
- **Every directory the block makes gets `chown -h` and a five-digit
  `chmod`, `root:root` included.** A directory made under a setgid
  parent takes the parent's group and its setgid bit; only the explicit
  `chown -h root:root` and `chmod 00NNN` clear them. `BlockAccount::Root`
  exists for this, so no subject is ever left out of the `chown`.
- **The link refusal covers every directory the block makes and every
  directory above one**, down to below the carried root: `mkdir`,
  `chown -h` and `chmod` follow a link above their operand, so a base or
  package that holds such a directory as a link stops the build.
- **Accounts:** the accounts block has run, so a name it or the base
  holds resolves. A `ByNumber` subject is written by number. A local
  account the users block creates (`Image`) does not exist yet: it is
  written by the id that block gives it (`fixed_uid`,
  `guaranteed_gid`), or left `root` with a `LateAccount` row when the
  `useradd` has no `-u`.
- **The base's metadata on a host can differ from what `podman run` of
  the base shows:** the first base layer wins (`/etc/ssh/sshd_config.d`
  is `755` in the image view and `700` deployed).
- **The ownership block still sets every planned directory:** a `COPY`
  resets an existing directory's mode in the image.
- **Counts:** `FirstLayerCause::is_certain` splits the notice's count
  into directories a host does not get at the image's owner and mode
  (held, earlier copy, late account) and ones it gets only if the base
  lacks them (`MaybeBase`).
- A refused directory path is a `# FIXME:` in the block and is not made.

## `/var` lines

`/var` ownership reaches a host only as `d` lines in
`/usr/lib/tmpfiles.d/migrated-var.conf`, never as image content: bootc
unpacks `/var` content at install only, while a `d` line sets owner and
mode on every boot. `var_conf` (`render/containerfile.rs`) writes one line
per provisioned or unresolved directory from the plan's `var_lines`, and
nothing else:

- **Sorted by path**, so a kept parent precedes its leaf
  (`/var/lib/pgsql` before `/var/lib/pgsql/data`). The plan keeps scan
  order; the renderer sorts.
- **Fields from the subjects** (`Subject::tmpfiles_field`): names for
  `Root`, `ByName` and `ByNumber { via: Provisioning }`, since
  provisioning creates local accounts before first boot; the number for
  `ByNumber { via: Directory }`, which tmpfiles may not resolve before the
  directory service answers; `root` for a fallback. There is no numeric
  fallback.
- **Create-only for `Unknown`.** A directory whose `stat` failed gets
  `d <path> :0700 :root :root -`: the `:` prefix (systemd `v252`) applies
  each field only when the line creates the directory, so a fresh install
  gets `0700 root:root` and an existing directory keeps its owner. It is
  never a `RUN mkdir`, and its fallback is a `VarFallback` row.
- **`Unresolved` lines are advisory.** The export cannot tell whether the
  base creates such a directory, so its line is a commented `#d` the
  operator may uncomment. It is still a plan line (`VarLineKind::Advisory`)
  resolved by the same subject and mode code, but the resolver rolls back
  everything resolving it added: no account to create, no guard, no
  override, no row. Nothing in the build acts on it, so nothing may be
  planned for it. There is no second resolver.

## A fleet's ownership

`merge_ownership_sections` (`aggregate/merge.rs`) and
`aggregate/ownership.rs` fill an aggregate's section; the resolver reads
it like a single host's (convergence spec § 6.10).

- **Who decides a path**: each variant is settled over the hosts that
  hold it (decision 59), read from the merged rows through
  `ItemTally::of_rows` (`variant_hosts`, keyed by `destination()`, each
  variant by its `content_variant_key()`). `ownership.paths` and
  `fleet.paths` hold the record that ships, the winner's at merge; a
  path with more than one variant also keeps every variant's record and
  tally in `fleet.variants`. A path with one variant has no
  `fleet.variants` entry. A path no row stages (a directory above one)
  and a row with no winner: every host that recorded it. A config row
  another section carries (`shadowed_by`, `carriage_shadowed`) takes no
  part, so a drop-in's own rows decide it. A `tmpfiles_accounts`
  fragment takes its lines from the first host holding the winner, and
  a fragment with more than one variant keeps each variant's lines in
  `fleet.tmpfiles_variants`.
- **The selected variant's record ships**: refine's projection calls
  `variant_ops::ship_variant_ownership` after `materialize_variants`.
  An `EditVariant` variant first takes the record of its origin, the
  host variant resolved when the edit is replayed (`based_on`, else the
  one then selected; an edit made from an edit takes that edit's
  origin; `edit_origins`). The origin is fixed at replay, so remaking a
  discarded ancestor from another source never moves a surviving
  descendant's ownership. Then
  `ship_selected_variants` copies each `Selected` row's record into
  `paths` and `fleet.paths`, and its fragment lines into
  `tmpfiles_accounts` (`OwnershipSection::ship_variant`). The
  renderer, notices and row details read `paths` as before, so nothing
  downstream knows about variants; undo and redo replay the ops and
  land on the same record. A selected variant whose holders recorded
  nothing leaves the path unrecorded, the unknown-owner fallback. An
  account only that variant's hosts have is still in the section (the
  account merge is a union by name), so the accounts block creates it
  once the variant naming it ships.
- **The pair**: owner and group group by name for a named account
  (its id may differ by host) and by id and host name for an unnamed
  one. The most prevalent pair wins, a tie to the first in byte order
  of owner, then group. Every recorded deciding host ANDs its mode,
  whichever pair it holds, so the image mode is never wider than any
  host holding the content: the record keeps the AND of raw modes, and
  a clamp holds the AND of image modes when it is narrower. The tally's
  `other_modes` keeps only the losing-pair hosts whose mode lacks a bit
  the winning pair's own AND has (`narrower_mode_elsewhere`). `Unknown` and a missing record count
  as unknown hosts; with no recorded host the record is `Unknown` (one
  `stat` failed) or absent.
- **Accounts**: one entry per name, `Found` if any host found it. Ids
  rank by host count, a tie to the lower id. Pinning runs in the
  collision rule's order (most hosts on the top id first, then name);
  each name takes its first id no earlier name took, never 0 unless it
  is `root`. With none left, `AccountTally::pinned` is `None` and the
  entry's `uid`/`gid` holds its top id, which the export never writes:
  `SystemAccount` then has no id (`groupadd -r`, `useradd -r` without
  `-u`, mirrored at `$(id -u ...)` or `getent`), and a directory
  account falls back. After pinning, every named owner, group and
  primary group in the section moves to its account's pinned id.
- **`/var` directories**: `settle_var_directories` applies the same rule
  across the hosts that have each directory; the storage merge still
  picks the row by backing.
- **Tallies are facts, not advisories**: `OwnershipSection::fleet` holds
  an `OwnershipTally` or `AccountTally` only where the hosts disagreed,
  and `fleet.variants` only for a path with more than one variant, so a
  single host and a unanimous one-variant fleet keep it empty and off
  the wire. `path_advisories`, `var_directory_advisories`,
  `user_advisories` and `group_advisories` compute the § 6.13
  advisories from it; nothing stores one.
- **Where they show** (convergence spec § 10,
  `render/fleet_notices.rs`): both reports list every fleet advisory
  under Advisories with its catalog label (`fleet_advisories`): each
  item's `tied_winner`, `minority_winner`, `payload_differs` and
  `content_not_read` (`aggregate::advisories::fleet_item_advisories`),
  each path's and `/var` directory's ownership advisories, and each
  account's `account_id_varies` or `account_not_pinned` and
  `account_source_differs`. The audit report's section is Fleet
  Advisories and Accounts; the HTML report's list is in the Aggregate
  Overview. The audit section also lists every account whose ids differ,
  or that no id was left to pin, under Accounts Whose Ids Differ
  (`aggregate::notices::account_ids_differ`: the pinned id, the other ids
  with their hosts, and the directories recorded as the account's, from
  `ownership.paths` directory records and `/var` directories whose merged
  owner or group names it). A directory account (the merged section's
  `source`) is `directory_account_ids_differ`, whose sentence says the
  image does not create it and owns its files by the pinned number, or
  by root when it is not pinned. The same sentence is a comment beside
  the line that pins the id: ahead of the accounts block's `RUN` for an
  account that block creates (in the accounts phase, the `RUN` of its
  step), and ahead of the users block's group line or `useradd` for a
  local user or group delivered to the image
  (`LocalUserDelivery::Image`). It is also a warning line from the
  aggregate command and the export, one per account. It says what an id
  that differs means on a host that keeps its own state, from two
  real-host facts (spec § 12.5, RHEL 9.8 and 10.2): `systemd-sysusers`
  leaves an existing account's id alone, and a `tmpfiles.d` `d` line
  re-owns the directory it names but not the files inside. The catalog
  says "a tmpfiles.d line of type d", the measured type: a recursive type
  is not covered by the fact. No unit and no shell snippet is generated
  (decision 19).
- **Created local accounts take the pinned id.** The users section keeps
  each user's first-seen uid and gid by host name
  (`merge_usersgroups_sections`, § 6.12), which a fleet may not have
  selected. `DirectoryNames::deliverable` (`render/users.rs`) is the one
  authority every path that creates a local account reads: it rewrites a
  user's `uid`, primary `gid` and `group_gids` to each fleet tally's
  pinned id, and to `0` (no fixed id) when none was left, and
  `DirectoryNames::group_gid` does the same for a custom group. The
  kickstart, the blueprint and the users block render from that, the
  resolver reads the same plan (`fixed_uid`, `guaranteed_gid`,
  `creates_group`), and both reports' users tables show
  `delivered_ids` ("not fixed" where none was left), so the creation
  commands, the numeric ownership and the reports agree. An unpinned
  group in the users block is
  `getent group <name> >/dev/null || groupadd <name>`, and
  `guaranteed_gid` is `None` for it.
- **Pinned ids are protected for image delivery only** (convergence
  spec § 6.10, decision 58). No placeholder account ever holds an id.
  - In a fleet with `LocalUserDelivery::Image`, the Containerfile creates
    every account the build creates in one Accounts section before the
    packages (`accounts_phase_lines`, `render/containerfile.rs`), in
    `CreationStep::ORDER` (`render/users.rs`): groups with a fixed gid,
    the other groups, users with a fixed uid, the other users. Each step
    is the accounts block's `RUN` for its system accounts, then the users
    block's own group or `useradd` lines (`step_lines`). Fixed ids exist
    before any id in their namespace is allocated, by the build or by a
    package, and every group before any user. The users block after the
    packages keeps only passwords, homes and keys.
    `ContainerfileUserPlan::creates_before_packages` decides the layout,
    and the directory block names an account the phase made with no fixed
    id rather than leaving it root (`block_account`).
  - A single host keeps the separate layout: the system accounts block
    before the packages and the users block after them, unchanged.
  - Provisioning writes the fixed ids, and `Provisioned::order` writes
    fixed ids first, but the installer decides the creation order (a
    blueprint builder may create users in name order), so nothing is
    promised. The account listing says so, and says an unpinned account
    may take a pinned id at provisioning. Under this delivery the system
    accounts block still allocates an unpinned system account before
    the packages, which can take an id a provisioned account is pinned
    to; the pinned account's listing says an earlier account may hold it.

## Refine reads, and writes only a fleet's selected record

On a single host, refine carries the `ownership` section through the
session unchanged: no op writes it, and every edit reaches ownership
only through the next render's plan. A fleet has one exception: the
projection copies each path's selected variant's record from
`fleet.variants` into `paths` and `fleet.paths`
(`variant_ops::ship_variant_ownership`, see "A fleet's ownership"), so a
selection, an edit, and their undo and redo change which host record
ships. The one write to `fleet.variants` adds records: an edited
variant takes a copy of its origin variant's record and tally
(`OwnershipSection::inherit_variant`, called from
`ship_variant_ownership`), and a host variant's record is never changed
or removed. Nothing writes the accounts or the clamps. Its
rows show that record read-only. Config,
repository, GPG key, firewall zone, drop-in and unmanaged rows each take
`row_ownership(snap, path)` (`crates/refine/src/projection/reference.rs`),
the record in `ownership.paths` at the row's own path, joined by
`Destination` so a `//` spelling finds it. The field
is absent when the scan recorded nothing there. It is the host's record,
not the plan's result: the image's owner, group and mode come from the
plan and can differ (a fallback, a clamp).

The UI shows it through one component, `HostOwnership`
(`crates/web/ui/src/components/HostOwnership.tsx`), labelled "On the
source host:" so nobody reads it as the image's result. A clamp is its
own line, "Mode narrowed from 0666 to 0664 by the scan", and never says
"in the image": the plan can narrow the mode further (a group that falls
back to root loses its group bits, so 0666 clamped to 0664 can end as
0604), and only the plan knows. A row with no record says "ownership
not recorded". Config rows carry the repository and GPG key files that
have one (rows with `shadowed_by: "repositories"`), and the
Repositories bar (`RepoBar.tsx`) shows it on every `repo_owned` entry,
owned or unlisted, so a key no config row lists still has it; there the
item names itself, so the detail is its `aria-describedby`. A firewall zone
is a `ContextItem`, a type every reference row shares, so its field is
tri-state on the wire: absent on rows that are not carried files, `null`
on a zone the scan has no record for, the record otherwise
(`Option<Option<PathRecord>>` in `web_types.rs`). An absent field on any
other row kind means "not recorded".

## Where the notice reads

A path's own facts are its `notes` (fallback per subject, clamp,
world-writable carried, dropped bits, numeric warning). Account-level
facts are `rows` (provisioned users with their primary group and gid,
provisioned groups, directory accounts, not delivered,
uncreatable, refused sysusers file names, tmpfiles fallbacks, refused
tmpfiles names and directory accounts, `/var` fallbacks, refused paths,
directories a deployed host does not get at the image's owner and mode).
The accounts block, guards and overrides are their own lists, and the
plan carries the section's ACL and capability `Detection`s whole (not
filtered to carried paths) and whether `Image` puts local users in the
image; the notice (`render/ownership_notice.rs`) reads all of them and
nothing else. The host owner, group and mode a row quotes travel in the
plan too (`PlannedPath::host`, `NoticeRow::RefusedPath::host`,
`VarLine::host`), so never reach for `snapshot.ownership` or
`VarDirectory.ownership` from a notice. A numeric setuid or setgid file
is listed with the host's full `uid:gid` and the names the scan
recorded. A detection gap whose tool is not installed
(`DetectionGap::is_not_installed`, the reason the collector writes
through `not_installed_reason`) is one row per host and one counts
clause, saying only that the tool is not installed, so ACLs (or
capabilities) were not checked; any other gap is a row per root and
counts toward "roots where the ACL or capability check could not run".
A tmpfiles.d row says the image lacks the account only for a
cause that settles it (`NotDelivered`, `Uncreatable`, `NotFound`); any
other cause gets conditional wording, since the base or a package may
still provide the account. The Containerfile carries the counts line
alone, heading the Ownership section when that section has a line of its
own and standing alone otherwise; no path or account name from the
notice reaches it.

## The contract matrix

Spec § 10.1 runs end to end in `crates/pipeline/tests/ownership_contract_test.rs`,
one row per T id, over snapshots `tests/ownership_support/mod.rs` builds:
the real inspectors over a `MockExecutor` host, through the scan's own
calls (`collect_shared`, the unmanaged walk, `finish_ownership`,
`finish_scan`), then only refine or fleet-merge edits. Never hand-build
an `ownership` section there. A new case adds files to `main_host()` and
a row; refine's T12 parity (`crates/refine/tests/ownership_parity_test.rs`)
picks it up through the same module.

- The mock host needs what the collectors ask for: `test -L` answered for
  every unmanaged link (the walk asks the command, not `lstat`), a
  `systemctl list-unit-files` with a unit and a preset file for drop-ins,
  a source repository for packages, and a baseline. Without a baseline,
  refine excludes every package on import and an untouched export loses
  the package block.
- Refine re-applies its config and package defaults on import, so a
  snapshot that carries include edits refine would reverse is not an
  untouched-export parity case (backlog item
  `inspectah-scan-tarball-and-refine-export-disagree-on-defaults`).
- `inspectah build`'s extractor refuses an unmanaged link whose target is
  absolute or holds `..` (backlog item
  `inspectah-build-rejects-tarballs-with-unmanaged-symlinks`); extract an
  export without links.
- An aggregate's paths carry the merged ownership (below), so the
  `aggregate` snapshot reaches a recorded path's cause, as T37's
  excluded local user does.

## Measured on real hosts

Measured 2026-11-26 on RHEL 9.8 and RHEL 10.2 (aarch64), building on
`rhel-bootc:9.8` and `:10.2` as root with podman 5.8.2. The fixture
that plants each case is `testdata/real-host/ownership/apply.sh`.

- **Scan with `--include-unmanaged`.** Without it the scan has no
  unmanaged section, so nothing under `/opt` or `/usr/local` reaches
  the plan, and an export built from it shows none of the setuid,
  fallback or link cases.
- **Pick fixture ids below 978.** The bases' `/usr/lib/passwd` and
  `/usr/lib/group` use ids from 978 to 999 for their own accounts: gid
  985 is `systemd-coredump` on 9.8 and `yggdrasil` on 10.2, uid 985 is
  `systemd-oom` on 10.2, and 990 is `systemd-resolve` (uid) and
  `systemd-network` (gid) on both. A package-mode host allocates the
  same range downward from 999 to other accounts (its
  `systemd-coredump` is 999 on 9.8 and 993 on 10.2), so a host system
  account there that the base does not hold under the same name stops
  the accounts block, as designed. The spec's example ids 985 and 990
  stop the build on both bases.
- **A name the base holds is reused at the base's id.** The accounts
  block's `getent` guard skips it and `chown` by name resolves to the
  base's number, with no mirror line and no stop.
- **`COPY` resets an existing directory's mode.** `COPY config/etc/ /etc/`
  turns the base's `/etc/sudoers.d` from `0750` into the context's
  `0755`, so the ownership block's directory `chmod` is what keeps it
  `0750`.
- **GNU `chmod` keeps a directory's setgid under four digits.** On a
  `2770` directory, `chmod 0700` gives `2700` and `chmod 00700` gives
  `700`, with coreutils 8.32 (9.8) and 9.5 (10.2).
- **`install -d` on a directory that exists resets its owner, group
  and mode** (measured 2026-12-05 in `rhel-bootc:9.8` and `:10.2`, as
  root, coreutils 8.32 and 9.5). On a `2770 65534:65534` directory,
  `install -d -o root -g root -m 00750` leaves `750 root:root`, setgid
  cleared, so it needs no `chown` or `chmod` after it. A single-file
  `COPY f /opt/s/a/f` under a `2775 root:65534` `/opt/s` makes the
  missing `/opt/s/a` at `755 root:root` (podman 5.8.2): unlike `mkdir`,
  the `COPY` does not inherit the parent's group or setgid bit.
- **`chown` by root clears setuid.** `chmod 4750` then `chown` leaves
  `750`; `chown` then `chmod 4750` leaves `4750`.
- **`COPY --chown=root:cdrom` fails** on both bases, where `cdrom` is
  only in `/usr/lib/group`: `looking up UID/GID for "root:cdrom":
  determining run gid: group: unknown group error looking up group
  "cdrom"`. `RUN chown root:cdrom` gives `0:11`.
- **getfacl is not installed on a stock RHEL 10.2 host** (no `acl`
  package), so every scan there records a `getfacl is not installed`
  gap for each root. RHEL 9.8 ships acl 2.4.0. With one ACL and one
  capability planted, `getfacl -R --skip-base --absolute-names` prints
  `# file: /etc/<name>` and `getcap -r` (libcap 2.48 and 2.69) prints
  `<path> cap_net_raw=ep`, and the snapshot's `acl` and `capabilities`
  name exactly those paths with no gap.
- **On RHEL 9.8, no `stat` failure as root reached the plan** (measured
  2026-11-26; RHEL 10.2 not tried). The only way found to make `stat`
  fail for root was a FUSE mount without `allow_other`. Under `/etc` it
  degraded the config section, and the directory was neither carried nor
  recorded; `getfacl` exited 1 there and the scan recorded a gap for
  `/etc`. Under `/opt` the scan stopped in the unmanaged bundler's
  credential check (`could not be checked for credentials before
  copying it (permission denied); re-run the scan`) before writing any
  export. So the `Unknown` fallback was not seen in a built image; the
  contract matrix's T4 row and `t4_unknown_falls_back` cover it.

- **A file written through `/etc/ssl/certs` is carried once, at
  `/etc/pki/tls/certs`, and the image keeps the link.** On both hosts
  and both bases `/etc/ssl/certs` is a link to the absolute
  `/etc/pki/tls/certs` (ca-certificates). The config walk used to carry
  a file under a directory link's name as well, and
  `COPY config/etc/ /etc/` then made `/etc/ssl/certs` a real directory
  holding only that file, so `/etc/ssl/certs/ca-bundle.crt` was gone
  (measured 2026-11-27 on RHEL 9.8 and 10.2, binary `00b21332`). Now the
  walk enters no directory link and records each file only at its real
  path, whichever branch found it, with scan warnings naming the links
  (see [ghost-config-files](ghost-config-files.md)). Every directory
  `COPY` the export writes (`guard_copy_of` in `render/containerfile.rs`:
  the repository and GPG key directories before the packages, each
  config root, the drop-ins into `/etc/systemd/system` and the quadlets
  into `/etc/containers/systemd`) is preceded by a link check over every
  directory it writes into, each path one quoted shell word: a directory on the
  source host that is a link in the base stops the build before the
  first `COPY` that would replace it. The ownership block's later check
  could not see a link a `COPY` had already replaced.
  Re-measured 2026-11-27 at `6f50f2ee` on both releases, with the test
  CA planted through `/etc/ssl/certs` at `0640`: the snapshot has one
  config entry and one ownership record, both at
  `/etc/pki/tls/certs/inspectah-test-ca.pem`; the image keeps
  `/etc/ssl/certs -> /etc/pki/tls/certs`, `ca-bundle.crt` resolves
  through both spellings, the CA file is `640 root:root`, and `curl` to
  an HTTPS registry completes the TLS handshake through the default
  bundle and through `--cacert /etc/ssl/certs/ca-bundle.crt`.
- **The directory block makes `/etc/named/t21b` in the image on both
  releases** (`apply.sh success`, binary `6f50f2ee`, measured
  2026-11-27): the build prints no "already in the image" line for it,
  the image has it at `700 appsvc:appsvc` with bind's `/etc/named` at
  `750 root:named`, and `rpm -V bind` names only the deliberately
  modified `named.conf`. The fixture has no checker of its own; these
  are `stat` and `rpm -V` reads of the built image.

### How often the accounts block stops

Measured 2026-11-27 at `6f50f2ee` on stock RHEL 9.8 and 10.2 hosts and
on the same hosts after `driftify.py --profile standard`, each scanned
as root with and without `--include-unmanaged` and built on its
release's `rhel-bootc` base. No build stopped in the accounts block.

- **Every dynamic system account a stock host holds is in the base by
  name**, at a different id (10.2: `chrony` 995 on the host, 994 in the
  base; `sssd` 996 and 995; `systemd-coredump` 993 and 978, and so on).
  A name the base holds is reused at the base's id, so these never stop
  the build; a carried file they own is `chown`ed by name to the base's
  number.
- **Stock exports pin nothing.** After driftify, the only pinned account
  is `sssd` (`/etc/sssd` is `root:sssd`; on 9.8 also the user), which
  the base holds, so its `groupadd` is skipped.
- **A clash needs an account the base lacks and a carried path it
  owns.** After driftify both releases hold two such accounts at ids
  the base gives others: on 10.2 `setroubleshoot` 990 (uid 990 is
  `systemd-resolve` in the base, gid 990 `systemd-network`) and group
  `nginx` 992 (`chrony`); on 9.8 `setroubleshoot` 993 (uid
  `systemd-timesync`, gid `sssd`) and user `nginx` 995 (`sssd`).
  Neither owns a carried path, so neither was pinned; a carried file
  owned by one of them would stop the build at its `groupadd` or
  `useradd`.

### Booted hosts

Measured 2026-11-26 on RHEL 9.8 and RHEL 10.2 (aarch64, bootc 1.16.4,
ostree 2025.7), each export installed with `bootc install
to-existing-root` and moved on with `bootc switch` and `bootc upgrade`
from root's containers-storage.

- **A directory's owner and mode set in a later layer never reach a
  deployed host.** On import, the first layer that holds a directory
  sets its metadata; a `chown` or `chmod` of it in any later layer is
  dropped, while the same change to a file arrives. The image itself
  (`podman run ... stat`) is correct, so a build check cannot see this.
  Measured: `/etc/appsvc` is `750 975:975` in the image and `755 0:0`
  deployed, in `/usr/etc` too; `/opt/app/lost` is `700` in the image
  and `755` deployed; a probe made with `mkdir` in one `RUN` and
  `chmod 0700` plus `chown 975:975` in the next deploys `755 0:0`, one
  made and changed in the same `RUN` deploys `700 975:975`, and
  `chmod 0700 /usr/share/doc` on a base directory deploys `755`. So
  the ownership block's directory `chown` and `chmod` do nothing on a
  booted host, for a directory the `COPY` created and for one the base
  created, which is why the directory block exists. Base directories keep the base's metadata (`/etc/sudoers.d`
  `750`), so the `COPY` reset to `755` does not reach a host either.
  The cause is bootc's ostree backend: ostree-ext's
  `write_merge_commit_impl` checks out each layer in `UnionFiles` mode,
  and ostree's checkout skips `fchown`, `fchmod` and xattrs on a
  directory that already exists. The composefs backend
  (`Directory::merge` in composefs-rs) is last-wins, as the OCI
  image-spec `layer.md` requires. bootc pull request 2571 (merged
  2026-11-20, in v1.17.5) fixes only `/`; the general fix is deferred
  to open pull request 2236. **The rule that holds on both backends:
  every layer that has an entry for a directory carries its final owner
  and mode.** Only the first and last such layers decide, so a `COPY`
  that writes the directory `root:root` in between is harmless when a
  `chown` after it restores the owner.
- **File ownership, mode and setuid arrive.** `/opt/app/bin/helper` is
  `4750 975:970` deployed; `/` is a composefs overlay mounted `ro`
  without `nosuid`; `/opt` and `/usr/local` are real read-only
  directories and `/srv`, `/root`, `/home` and `/mnt` are links into
  `/var`.
- **`systemd-sysusers` runs at the first boot of every new
  deployment** and placed every pinned account on a host whose
  modified `/etc/passwd` lacked it: the override's `u appsvc 975` plus
  appended `g appsvc 974` gave `975:974`, and the export's own
  `u appwork 973:972` gave `973:972`, with no conflict line in
  `journalctl -b -u systemd-sysusers`.
- **The `/etc` merge** behaves as § 12 Q1 reads: a `chown` alone makes
  `ostree admin config-diff` print `M chrony.conf` and the host copy
  wins the next upgrade while an untouched file follows;
  `cp -a /usr/etc/chrony.conf /etc/chrony.conf` drops it from
  `config-diff` and the next upgrade follows. A directory with an
  edited file inside keeps the host's mode in both directions.
- **`/var` lines** revert a host `chown` on parent and leaf at the next
  boot, and a create-only line (`:0700 :root :root`) leaves an
  existing directory alone and creates a missing one `700 root:root`.
- **An account renumbered in the image** keeps the host's old number:
  `/etc/passwd` was modified on the host, so the image's new id stayed
  in `/usr/etc/passwd`.

### The directory block on booted hosts

Measured 2026-11-27 on RHEL 9.8 and RHEL 10.2 (aarch64, bootc 1.16.4,
ostree 2025.7), with an export rendered at `020b2aa1` from the
`apply.sh success` group plus one carried directory below bind's
`/etc/named` (`/etc/named/t21b`, `0700 appsvc:appsvc`), which the
success group now plants itself. Each image was
installed with `bootc install to-existing-root`, then moved on with
`bootc switch` from root's containers-storage.

- **The block reaches the host.** It made `/etc/appsvc`,
  `/etc/named/t21b` and `/opt/app/lost`, with `/etc/named` and
  `/opt/app` as ancestors, and the build printed no "already in the
  image" line. Deployed, `/etc/appsvc` is `750 appsvc:appsvc`,
  `/etc/named/t21b` `700 appsvc:appsvc` and `/opt/app/lost`
  `700 root:root` (the T32 fallback), the same in `/usr/etc`. Without
  the block, both deployed at `755 root:root` on the same releases
  (measured 2026-11-26, see "Booted hosts").
- **A package's directory keeps the package's metadata.** bind's
  `/etc/named`, an ancestor that already exists when the block runs,
  deploys `750 root:named`, and `rpm -V bind` reports nothing for it.
  An early `mkdir` of it, before the packages, froze it instead
  (measured on RHEL 10.2).
- **Held directories match their rows.** Base-held `/etc/sudoers.d`
  (`sudo`) is `750` and `/etc/ssh/sshd_config.d` (`openssh-server`)
  `700`, the first base layer's values. `/etc/audit`, `/etc/firewalld`
  and their subdirectories, which the image installs from `audit` or
  `audit-rules` and `firewalld`, are the packages' `750`.
- **Files inside keep their own metadata:** `secret.conf`
  `600 appsvc:appsvc`, `helper` `4750 appsvc:appgrp`, `lost/f`
  `644 root:root`.
- **The `/etc` merge keeps the host's directory mode both ways
  (R16).** With `secret.conf` edited and `chmod 0755 /etc/appsvc` on
  the host, a switch to an image that changes nothing there leaves
  `755`. With the directory back at `0750` and the file still edited,
  a switch to a rebuild whose block makes `/etc/appsvc` `0710` leaves
  the host at `750` while `/usr/etc/appsvc` becomes `710`; so the
  block's mode does reach the new image default.
