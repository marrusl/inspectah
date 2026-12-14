# Archive extraction confinement

Any code that writes a path taken from a tarball, or from a snapshot that came
out of one, under a root directory must keep the write inside that root. The
refine export does this three times: step 2e copies `unmanaged/` and
`repoless-packages/` entries out of the source scan tarball (for a fleet, the
payload store under `aggregate/unmanaged/` in place of `unmanaged/`, each entry
a regular file named by a digest or the export fails), step 2e then stages a
fleet's `unmanaged/` from that store with `stage_fleet_unmanaged`, and step 2c
writes aggregate variant files named by snapshot paths. Both inputs come from the same
supplied tarball, so an allowlist built from the snapshot is not a check: the
attacker writes both halves of it.

## The primitives

`crates/pipeline/src/archive/confine.rs` holds the shared pieces, re-exported from
`inspectah_pipeline::archive`. Use them; do not write another extractor's worth
of checks inline. A reader of an inspectah tarball does not call them one by one:
it goes through `archive::read_archive`, which applies every reader rule to every
member (one top directory, the link zones, the snapshot rule, the
`ArchiveLimits`) before a visitor sees it.

| Primitive | Closes |
|---|---|
| `confined_rel(&str) -> Result<ConfinedRel, ArchiveViolation>` (`confined_path(&Path)` for a tar member's own, possibly non-UTF-8, path) | `..`, root, prefix and leading `.` components. A component test, not a substring test: `foo..bar` is a legal name. |
| `SeenPaths::record(ConfinedRel, EntryKind)` | Defence in depth, not the load-bearing check: it refuses a second entry at a path already written (symlink then file, file then symlink) with a clearer error, but the on-disk checks below close every such route on their own (shown by mutation). Every repeat is refused, a repeated directory included. Each member's ancestors are recorded as implied directories, so a member below a link or a regular file, and a link or regular member at a path an earlier member implied as a directory, are refused in either order (`AncestorNotDirectory`). Keys compare by component, so `a//b` equals `a/b`. |
| `create_confined_dir(root, ConfinedRel) -> io::Result<PathBuf>` | A symlink or non-directory at any ancestor, checked on disk with `symlink_metadata`, creating missing components one at a time with `create_dir`. Also catches a link an earlier export step left under the root, which no in-memory record would see. |
| `EntryKind::classify(tar::EntryType, &str)` | Hardlinks, special files (char, block, FIFO, unknown) and GNU sparse files (below). |
| `OpenOptions::new().write(true).create_new(true)` on the leaf, inline at the call site | Any existing leaf, including a symlink, dangling or not. `O_EXCL` never follows a final link. |
| `DeferredDirectoryModes::create(root, ConfinedRel, header_mode)`, then `apply(root)` once every member is written | A directory member's mode set on creation: since directory members carry their recorded modes, a `0555` `/usr/lib` or a `0500` directory could not receive the members below it, so `tar`'s `unpack_in` and `Archive::unpack` fail on a real scan as non-root. `create` makes the directory with `create_confined_dir` and records the mode; `apply` sets the modes deepest first, re-checking every component is a real directory, so no mode lands through a link. Every reader that writes an inspectah tarball's directories uses it: `TarballExtractor` and `archive::extract`. |

`ConfinedRel` is a newtype so `create_confined_dir` and `SeenPaths` cannot be
handed an unchecked path. `ConfinedRel::parent()` of a one-component path is
empty, and `create_confined_dir` treats that as the root itself.

### Snapshot fields that name one file

A snapshot string that names a single file or directory under a fixed export
directory is the same class with a smaller input: a manifest file name in
`language_packages.rs`, or a timer or quadlet unit name in `configtree.rs`. `Path::join` with an absolute name
replaces the base, and `..` leaves it. Check such a value with
`is_single_normal_component` before the join, and skip a refused one with a
warning (or a Containerfile FIXME where the Containerfile would otherwise
`COPY` the missing file). A multi-component snapshot path, such as a config
file's, goes through `validate_path` or `confined_rel` instead.

## Why each part is needed

- **Component check alone** misses a symlink entry followed by a regular file at
  the same path: every component is ordinary, and `File::create` follows the link.
- **A seen set alone** misses a symlink at `opt/d` followed by a file at
  `opt/d/x`: the two paths differ, and `create_dir_all` succeeds through a
  symlinked directory.
- **`create_new` alone** refuses an existing leaf, not a symlinked ancestor.
- **Canonicalize after the write is not containment.** It finds the escape after
  the victim was truncated and overwritten. `TarballExtractor` still has one, as
  defense in depth; do not copy it as the check.

On a case-insensitive filesystem (default macOS), `opt/x` and `opt/X` are one
file but two seen-set keys. The on-disk checks (`create_confined_dir` and
`create_new`) still refuse that case, which is one reason they are not optional.

## A reader that writes no archive path

`aggregate` reads each input tarball's `unmanaged/` entries into a
payload store (`PayloadStore::read_input`, `crates/pipeline/src/fleet_payloads.rs`).
Nothing there is written at a tarball path: a store file is named by the
SHA-256 computed over its bytes, and kept only when that equals the
snapshot row's key. It still applies the same checks, because the
answer "held or not" must not depend on how an entry was spelled:

- `confined_rel` on **every** entry's whole path, not only the part below
  the top-level directory: an entry named `../unmanaged/x` is otherwise
  stripped to `unmanaged/x`. A refusal refuses the whole input, with
  nothing held from it, entries read before it included (written first
  as `.incoming-*` files, kept only when the input completes).
- A second entry at a keyed path (`SeenPaths`) refuses the input: which
  of the two the hash came from would be ambiguous.
- Only a regular entry (`EntryKind::Regular`) at a keyed path is hashed;
  a link, hard link, directory, special file or sparse file there is a
  warning naming the host, its tarball's path and the entry's path, and is
  not held. The tarball's path is in the warning because a host label is
  not unique (two unnamed hosts, or one host scanned twice).
- The stream is bounded (`BudgetReader`, `INPUT_STREAM_BUDGET`).

The writer on the other side, `stage_fleet_unmanaged`, does write
snapshot paths, and uses the primitives in full: `confined_rel` on
`unmanaged/<path>`, `create_confined_dir` for the parent, `create_new`
on the leaf (or `symlink`, which never follows a final link), and the
store file checked with `symlink_metadata` and re-hashed before its bytes
are copied. Its root is the aggregate's fresh render directory, or
refine's export directory when refine exports a fleet.
`fleet_payload_read_refuses_non_regular_and_escaping_entries` and
`stage_fleet_unmanaged_refuses_a_missing_or_mismatched_store_entry`
(`crates/cli/tests/fleet_payload_store_test.rs`) are its cases, with a
victim outside the store and a walk of the sandbox.

## Symlink targets stay unrestricted for unmanaged files

The collector records an unmanaged symlink's target as `readlink` gives it, so a
real target may be absolute or relative and may climb with `..`. Refusing absolute or `..` targets, as
`TarballExtractor` does for `inspectah build`, would fail every export from a
host with an unmanaged symlink. Do not apply that rule here. Targets are safe to
leave alone because nothing in the extraction writes through a link, and the
packer (`render/tarball.rs`) stores a link with `read_link` rather than following
it. Unmanaged symlinks are kept, not skipped: the export tree must agree with its
snapshot.

## The shared limits

`archive::ArchiveLimits::SCAN` holds every read and write of an inspectah
tarball to 618,790,912 decompressed bytes, 10,000 members and 256 MiB per
member. `read_archive` checks `entry.size()`, never `entry.header().size()`:
the `tar` crate extracts the PAX `size` when one is present, so the ustar
header can say 0 for an entry that unpacks to gigabytes. Refine's load reads
the snapshot from the stream with `archive::read_snapshot`, so nothing is
extracted and a link at the snapshot's name is refused as a link outside the
zones before anything opens it. `create_tarball` takes the same limits, so no
writer produces a tarball a reader refuses.

### Bound the decompressed stream, not only the entries

The `tar` crate (0.4.45) reads GNU long-name, GNU long-link and PAX records
whole into memory with an unbounded `read_to_end` before it returns the entry
they belong to. No check on an entry can bound them: the allocation is done by
the time there is an entry. So `read_archive` wraps the gzip decoder in
`BudgetReader` (`crates/pipeline/src/archive/confine.rs`) before handing it to
`tar::Archive`, and keeps the `BudgetProbe`. A new reader of an inspectah
tarball is a `read_archive` visitor, not its own loop:

- **Every consumed byte counts**: headers, padding, extension records and
  skipped entry data. The budget is `ArchiveLimits::stream_bytes`, 512 MiB
  plus 8 KiB of headers per allowed member.
- **Exhaustion is an error, never an end of stream**, so a cut-off archive is
  not mistaken for a complete one.
- **Classify errors with the probe.** `tar` wraps the reader's error in its
  own, so `read_archive` asks `probe.exhausted()` and reports
  `ArchiveError::Limit`, which refine maps to `ArchiveSafety`. That includes
  errors from a visitor copying entry data, which would otherwise be
  reported as write errors.
- **Keep the per-entry checks.** The stream bound is a backstop on memory;
  the entry-size and count limits still give the precise refusal.
- **Test with small injected limits** (`from_tarball_with_limits`,
  `extract_payload_dirs_with_limits`), a record twice the budget, one case
  each for PAX, long name and long link. Before the bound, the long-name and
  long-link cases fail with an ordinary unpack error, not acceptance, so
  assert the `ArchiveSafety` variant, not just an error.

### A stream budget does not bound a sparse entry

A GNU sparse entry stores only its data blocks; the `tar` crate (0.4.45,
`archive.rs` `parse_sparse_header`) fills each hole with `io::repeat(0)`
when the entry is read. Those zeros are made above the reader `tar::Archive`
was given, so `BudgetReader` never sees them: a few KiB of archive can yield
a read of any size, and `entry.size()` reports that logical size. A reader
that copies or hashes entry bytes under a stream budget alone is therefore
unbounded for sparse entries. No inspectah packer writes one (they all use
`append_data` with an explicit `Regular` type), so `EntryKind::classify`
refuses `GNUSparse` as a special file rather than budgeting its logical
bytes. The aggregate payload read reports it as not regular; refine's export
fails on one; `read_archive` refuses one for every reader on it. `TarballExtractor` still accepts sparse
entries with its own match, and has no stream budget at all.
`fleet_payload_read_refuses_sparse_entries` is the regression: its entry's
logical bytes hash to the row's key, so a read that followed them holds a
16 MiB store file under a 64 KiB budget.

The bound caps memory at about the budget, not far below it: one record can
still be most of 590 MiB. `aggregate`'s payload read uses it;
`inspectah build`'s `TarballExtractor` and `aggregate`'s snapshot reader
do not yet.

## Trust assumption

The ancestor walk and the leaf open are not atomic. That is safe only because
the export root is a fresh `tempfile::tempdir()` that this process alone writes.
If a root ever becomes caller-supplied, this needs `openat`-style resolution
(`openat2(RESOLVE_BENEATH)` on Linux) instead.

## The guard in `copy_proved_uploads`

Its `symlink_metadata(&dest_dir).is_dir()` check has no known reaching input
once 2c and 2e are confined. Keep it: `create_dir_all` writes through a
symlinked directory, and the next export step that can leave one there will not
announce itself.

## Testing a confinement fix

Call the writer directly with a controlled root (`sandbox/export`) and a seeded
victim outside it (`sandbox/victim/authorized_keys`). Every refusal case asserts
three things: the call errs, the victim still reads its original bytes, and a
walk of the sandbox outside the root is unchanged (catches files and directories
created outside). Check containment before the error, so a failure reports the
damage. Build traversal headers by writing the name field directly, since
`Header::set_path` refuses `..`. Include positive cases (an absolute-target
symlink survives intact, a `foo..bar` name extracts) to catch over-refusal. The
cases live in `session.rs` under `export_write_confinement`, the fleet store's
among them (`a_fleet_store_entry_the_aggregate_did_not_write_is_refused`).

Test each protection on its own: an ancestor-check test must aim at a leaf that
does not exist, or `create_new` refuses the existing victim and masks a missing
ancestor check; a leaf test must plant the link on disk, not in the tarball, or
the seen set refuses it first.
