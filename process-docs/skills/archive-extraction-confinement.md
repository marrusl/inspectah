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
| `SeenPaths::record(ConfinedRel, EntryKind)` | Defence in depth, not the load-bearing check: it refuses a second entry at a path already written (symlink then file, file then symlink) with a clearer error, but the on-disk checks below close every such route on their own (shown by mutation). Every repeat is refused, a repeated directory included. A member below a link or a regular file, and a link or regular member at a path an earlier member implied as a directory, are refused in either order (`AncestorNotDirectory`). Keys compare by component, so `a//b` equals `a/b`. It stores each member's path once in an ordered map and finds ancestors by the neighbouring keys, never by storing every ancestor prefix: that copy was quadratic in a name's length, so one deep GNU long name could take gigabytes under every limit (`deep_name_storage_is_proportional`). |
| `create_confined_dir(root, ConfinedRel) -> io::Result<PathBuf>` | A symlink or non-directory at any ancestor, checked on disk with `symlink_metadata`, creating missing components one at a time with `create_dir`. Also catches a link an earlier export step left under the root, which no in-memory record would see. |
| `EntryKind::classify(tar::EntryType, &str)` | Hardlinks, special files (char, block, FIFO, unknown, a PAX global header) and GNU sparse files (below). `read_archive` refuses a PAX sparse file, a regular header carrying `GNU.sparse.*` records, as the same sparse file. |
| `OpenOptions::new().write(true).create_new(true)` on the leaf, inline at the call site | Any existing leaf, including a symlink, dangling or not. `O_EXCL` never follows a final link. |
| `DeferredDirectoryModes::create(root, ConfinedRel, header_mode)`, then `apply(root)` once every member is written | A directory member's mode set on creation: since directory members carry their recorded modes, a `0555` `/usr/lib` or a `0500` directory could not receive the members below it, so `tar`'s `unpack_in` and `Archive::unpack` fail on a real scan as non-root. `create` makes the directory with `create_confined_dir` and records the mode; `apply` sets the modes deepest first, re-checking every component is a real directory, so no mode lands through a link. Every reader that writes an inspectah tarball's directories uses it, through `archive::extract`: `inspectah build` and refine's export. |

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
  the victim was truncated and overwritten. Do not add one as the check.

On a case-insensitive filesystem (default macOS), `opt/x` and `opt/X` are one
file but two seen-set keys. The on-disk checks (`create_confined_dir` and
`create_new`) still refuse that case, which is one reason they are not optional.

## A reader that writes no archive path

`aggregate` reads each input tarball's `unmanaged/` entries into a
payload store (`PayloadStore::read_input_with_limits`,
`crates/pipeline/src/fleet_payloads.rs`). Nothing there is written at a
tarball path: a store file is named by the SHA-256 computed over its
bytes, and kept only when that equals the snapshot row's key. It is a
`read_archive` visitor all the same, because the answer "held or not"
must not depend on how an entry was spelled:

- The reader's refusal of any member, `../unmanaged/x` or a repeated
  keyed path included, refuses the whole input as `InputRefused`, with
  nothing held from it, entries read before it included (written first
  as `.incoming-*` files, kept only when the input completes).
- A limit is not a warning: `read_input_with_limits` returns the
  `ArchiveError::Limit`, and the aggregate command fails the run and
  writes nothing. The snapshot read (`fleet_input::load_snapshot`) does
  the same; any other snapshot failure is listed under `inputs refused:`
  and fails the run too.
- Only a regular member at a keyed path is hashed; a link or directory
  there is a warning naming the host, its tarball's path and the entry's
  path, and is not held. The tarball's path is in the warning because a
  host label is not unique (two unnamed hosts, or one host scanned twice).

The writer on the other side, `stage_fleet_unmanaged`, does write
snapshot paths, and uses the primitives in full: `confined_rel` on
`unmanaged/<path>`, `create_confined_dir` for the parent, `create_new`
on the leaf (or, below a base link only, `symlink` under `base-links/`,
which never follows a final link), and the
store file checked with `symlink_metadata` and re-hashed before its bytes
are copied. Its root is the aggregate's fresh render directory, or
refine's export directory when refine exports a fleet.
`fleet_payload_read_refuses_non_regular_and_escaping_entries` and
`stage_fleet_unmanaged_refuses_a_missing_or_mismatched_store_entry`
(`crates/cli/tests/fleet_payload_store_test.rs`) are its cases, with a
victim outside the store and a walk of the sandbox.

## Links: only `base-links/` holds link members

No inspectah tarball holds a link under `unmanaged/`. The links a directory
`COPY unmanaged/<dir>/` carries travel in `unmanaged-links.tar`, a regular
member beside the Containerfile that `ADD unmanaged-links.tar /` unpacks
inside the build (`render/links_tar.rs`, `carried_unmanaged_links`). A link
no `COPY` carries is its `ln -sfn` line. The bundler and
`stage_fleet_unmanaged` stage only a link's parent directory, so every
directory a `COPY` makes keeps its planned mode, and refine's single-host
export makes those parent directories itself, since no member names them.
`LINK_ZONES` is `["base-links"]`, so every reader refuses a link under
`unmanaged/` as `LinkOutsideZones`; a tarball written before the change is
refused and must be re-scanned.

**Why: podman on a Mac drops dangling links in the build context.**
podman-remote reads the context over the machine's virtio-fs share, which
leaves out a link whose target does not exist on the Mac, without an error.
A directory `COPY` then builds an image missing the link. An unmanaged link
usually points at a host path (`/usr/lib64/myapp`), so on a Mac most were
dangling. The engine extracts an `ADD`ed tar itself, inside the machine, so
no link crosses the share as a link; a probe that `ADD`ed a tar of dangling
links kept every one. Do not go back to staging links for a `COPY`.

**The archive must be deterministic and agree with the reader.** Every
header field comes from the snapshot: GNU headers through
`tarball::append_symlink` (long names and long targets get long-name and
long-link records, which count as members toward the limits like any
record), uid and gid 0 with
empty user and group names (`ADD` keeps the header owner and ignores
`--chown` for an extracted archive, buildah `add.go` and `copier`, so the
header owner must be the owner `COPY` gives), mode `0o777`, mtime the
link's own `provenance.last_modified`, entries sorted by path bytes.
`links_tar_is_byte_identical` holds this.

**Targets stay unrestricted.** A link's target is recorded as `readlink`
gives it, absolute or relative, climbing with `..`; refusing those would
fail every export from a host with a link below a base link. Nothing in the
extraction writes through a link, and the packer (`render/tarball.rs`)
stores a link with `read_link` rather than following it.

**Write link targets with `append_symlink`, never `append_link`.** The
`tar` crate's `Builder::append_link` and `Header::set_link_name` (0.4.45)
rebuild a target that fits the header from its path components: `file/.`
becomes `file`, which can turn a dangling link into a working link to a
regular file, `a/./b` becomes `a/b` and `//` collapses. A target too long
for the header goes into a long-link record as-is, so the same flaw hid in
short targets only, and the decision whether a record is needed was made on
the normalized length. `render::tarball::append_symlink` writes the bytes
as given: `set_link_name_literal` when they fit the 100-byte field, else a
GNU long-link record (`././@LongLink`, mode 0644, uid, gid and mtime 0,
size the target plus its NUL) written before the member and its long-name
record, as GNU tar orders them, with the header keeping the first 100
bytes. `extension_bodies` counts the record on the literal length, so the
writer's member count and size checks still agree with the reader.
Both the links archive and the packer's `base-links/` members go through
it. `links_tar_keeps_targets_byte_for_byte` and
`base_link_targets_keep_their_bytes` hold short and long targets with `/.`,
`//` and a trailing `/`, and one whose literal bytes need the record though
its normalized form would fit.

## The shared limits

`archive::ArchiveLimits::SCAN` holds every read and write of an inspectah
tarball to 618,790,912 decompressed bytes, 10,000 members and 256 MiB per
member. Refine's load reads the snapshot from the stream with
`archive::read_snapshot`, so nothing is extracted and a link at the
snapshot's name is refused as a link outside the zones before anything opens
it. `create_tarball` takes the same limits, so no writer produces a tarball a
reader refuses.

A member, for the count, is every tar record: a skipped macOS member (top
level or below it), and
each GNU long-name, long-link and PAX record, as well as each member they
describe. The writer counts a long-name record with `tar::Builder`'s own
test (`Header::set_path` failing on a fresh GNU header) and a long-link
record with `append_symlink`'s (the literal target over 100 bytes), so the
two count alike and name the same place: a
member's header when it is the one too many, `HeaderAfter` the member
before it when its extension record is.

### Apply the extension records in the reader

The `tar` crate's processed iterator (0.4.45, `EntriesFields::next_entry`)
reads GNU long-name, long-link and PAX records whole into memory with an
unbounded `read_to_end` before it returns the member they describe, and
skips any PAX record it cannot parse. No check on the member can bound or
see them. So `read_archive` walks `entries().raw(true)` and applies the
records itself (`crates/pipeline/src/archive/extension.rs`):

- each record counts as a member and is held to the member size before
  its body is read;
- its own header name may not be absolute or hold `..`; `.` passes, since
  GNU tar names its records `././@LongLink`;
- every PAX record must parse (`<length> <key>=<value>\n`, the length
  counting the whole record); `GNU.sparse.*` refuses the member as sparse;
- two records of a kind for one member, a GNU record and a PAX record
  giving the same name or target, a NUL in a name, and records with no
  member after them are malformed;
- raw entries are read at the header's size, so a PAX `size` must agree
  with the header: an inspectah member always fits the header's own size
  field, so a PAX `size` is only redundant or crafted. One over the member
  limit is still a `Member` limit at that member.

A link's target is given to `symlink` as-is, so the reader refuses a link
with no target, an empty one or one holding a NUL as malformed; otherwise
an export failed later, as a 500.

### Bound the decompressed stream, not only the entries

`read_archive` wraps the gzip decoder in `BudgetReader`
(`crates/pipeline/src/archive/confine.rs`) before handing it to
`tar::Archive`, and keeps the `BudgetProbe`. A new reader of an inspectah
tarball is a `read_archive` visitor, not its own loop:

- **Every consumed byte counts**: headers, padding, extension records,
  skipped entry data and what follows the end marker. The budget is
  `ArchiveLimits::stream_bytes`, 512 MiB plus 8 KiB of headers per allowed
  member.
- **Decode every gzip member.** `flate2::read::GzDecoder` stops after the
  first member, so a second one, however large or corrupt, was never read.
  `MultiGzDecoder` reads them all, as `tar xzf` does, so the CRC of each is
  checked and its bytes count; data after a member that is not one is
  malformed.
- **Require the end marker.** `tar`'s iterator ends cleanly at EOF on a
  block boundary as well as at the first zero block, so a cut archive reads
  as complete. `read_archive` reads the second zero block itself and refuses
  anything short of it.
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
  `extract_payload_dirs_with_limits`): each limit exactly at its value and
  one over, one case each for PAX, long name and long link, and assert the
  variant, not just an error.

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
bytes. `read_archive` refuses one for every reader on it, as a `GNUSparse`
header or as `GNU.sparse.*` PAX records on a regular header (the PAX sparse
formats, which `tar` reads as a regular member holding the sparse map).
`fleet_payload_read_refuses_sparse_entries` and `build_refuses_sparse` are
the regressions. In the first, the entry's logical bytes hash to the row's
key, so a read that followed them holds a 16 MiB store file under a 64 KiB
budget.

Every `read_archive` reader, refine's load and export, both of
`aggregate`'s reads and `inspectah build`'s extraction, holds an extension
record to the member size before reading it, and the whole stream to the
budget.

## macOS repack members are skipped by signature

A scan tarball repacked with macOS `tar` (bsdtar, `COPYFILE_DISABLE` unset)
carries a `._name` AppleDouble member beside nearly every file, and may carry
`.DS_Store` files. Left in, a directory `COPY` puts them in the image
(`/etc/tmpfiles.d/._x.conf`), and `bootc container lint` fails reading one
as text ("stream did not contain valid UTF-8").

`read_archive` skips:

- at the top level, any member named `._*` or `.DS_Store`, by name: every
  host file sits below the top directory, so nothing there can be one;
- below the top directory, at any depth, a **regular** member whose final
  component starts with `._` and whose first four bytes are the AppleDouble
  magic `00 05 16 07`, and a regular `.DS_Store` whose first eight bytes are
  the Finder magic `00 00 00 01 42 75 64 31` (`Bud1`).

The name alone is not enough below the top directory: `._name` and
`.DS_Store` are legal Linux file names, and a host file with one of them is
a file the image should carry. A member with either name and other content,
or a link, directory or other non-regular member with either name, is an
ordinary member under every other rule. The reader reads at most the magic's
length to decide, then hands a kept member's visitor those bytes ahead of
the rest, so a short or empty `._name` is read whole.

The signature check, and the guarantee that a same-named host file is kept,
hold below the top directory only. A top-level `._*` or `.DS_Store` member
is still skipped by name, whatever its kind or content, and before the type
and duplicate checks, as before: two top-level `.DS_Store` members, or a
top-level `._x` symlink, are accepted and not visited.

A skipped member below the top directory is checked by every reader rule (a
duplicate of it, or a member below it, is refused), counts as a member, and
counts against the stream limit; it is only not visited. The writer counts every host file it
packs, so a host file that happens to start with the magic counts on both
sides, and reader and writer agree on the member count.

When checking a repack by hand on the Mac, do not trust `tar tzf`: macOS
`tar` hides `._*` members when it lists an archive. List the members with
the `tar` crate, Python's `tarfile`, or GNU tar.

## Build extracts through the reader

`inspectah build` extracts with `build::extract_context`, which is
`archive::extract` under `ArchiveLimits::SCAN` and takes every member, and
returns its `ArchiveError` as-is so a library caller can tell a refusal
(`is_refusal`) from a filesystem failure. `plan_and_execute` turns it into
the preflight failure, "tarball extraction failed: " and `error_text`.
A refusal names the file, the member and the rule, before any podman
command is built, so a link at `subscription/entitlement`
never reaches a `-v` mount. The extracted tree is the build context as it
stands: the Containerfile, `unmanaged-links.tar` and `unmanaged-links.txt`
side by side. Build parses no snapshot and prints nothing about links.

With `--keep-context` the staging directory is made with
`StagingDir::new_in(<cache>/inspectah/builds)` and renamed to
`build-<pid>` once filled, then given up with `StagingDir::keep`. Nothing
is written into a directory the run did not make: a rename onto an empty
`build-<pid>` replaces it, and onto a non-empty one fails, which is the
"already exists and is non-empty" preflight message, and the staging
directory is removed, as it is when a member is refused after others were
written. `every_reader_refuses_alike` holds build's column beside
refine's and the aggregate command's. The dry-run and `--keep-context`
checks (`crates/cli/tests/build_extract_test.rs`) run the binary with the
podman stand-in first on `PATH` and `HOME` in the test's own
`StagingDir`, so they run without podman and never write to the user's
cache; a test that needs a non-empty `build-<pid>` makes it from a shell
that then `exec`s the binary, which keeps the shell's pid.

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
symlink under `base-links/` survives intact, a `foo..bar` name extracts) to
catch over-refusal. The
cases live in `session.rs` under `export_write_confinement`, the fleet store's
among them (`a_fleet_store_entry_the_aggregate_did_not_write_is_refused`).

Test each protection on its own: an ancestor-check test must aim at a leaf that
does not exist, or `create_new` refuses the existing victim and masks a missing
ancestor check; a leaf test must plant the link on disk, not in the tarball, or
the seen set refuses it first.
