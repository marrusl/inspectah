---
name: rpm-upload-header-check
description: An RPM uploaded in refine is identified by its header, never by its filename. The upload handler, the upload-directory rescan and the export check all read it with `inspectah_core::rpm_header::read_identity`, tests stage real headers with `test_support::rpm::TestRpm`, and rpmbuild-written fixtures live in `crates/core/testdata/rpm/`.
---

# Uploads are verified by RPM header

The filename of an uploaded RPM is not evidence of what the file is. A
capture run staged the bytes of `units` under `dos2unix`'s NEVRA filename
and refine answered "matched" and would have exported it. Every path that
decides what a staged file is now reads its header (Mark Russell,
2026-12-20).

## The rules

`RefineSession::match_uploaded_rpm(filename, &identity)` decides, over the
packages that take an upload (repo-less in the projection, route not
`ByName`):

- The filename only picks which package to check. When it names one, the
  header's `name` and `arch` must be that package's, or the result is a
  `HeaderContradiction`, which the handler answers with 422. It names one
  by, in order: exact NEVRA; then the name and arch
  `RpmFilename::parse_untrusted` reads; then, only when
  `RpmFilename::form` is `NameForm::NonStandard`, shorter `-` prefixes of
  that name.
  - A standard `name-version-release.arch.rpm` (`NameForm::Nevra`) is cut
    at its second-to-last `-` (when the version starts with a digit), and
    that name is complete: never shorten it. If it is not a target, the
    filename names nothing and the header decides. With `foo` and `foo-2`
    both taking an upload, `foo-2-2-1.x86_64.rpm` names `foo-2`; with only
    `foo`, it names nothing, and a valid `foo-2` header is staged
    unmatched. Cutting at the first `-<digit>`, or shortening `foo-2` to
    `foo`, refused that valid upload as a contradiction.
  - Any other filename is cut at the first `-<digit>` and may be
    shortened: the permalink `epel-release-latest-9.noarch.rpm` reads
    `epel-release-latest` and reaches `epel-release` by shortening.
- When the filename names none, the package with the header's `name.arch`
  matches; with none, the upload is `Ok(None)` and stays staged
  `"unmatched"`.
- A noarch build never matches an arch-specific package.
- The version is the header's. A different epoch, version or release is
  `VersionDiffers`; `uploaded_version` and `host_version` read `E:V-R`
  only when the epoch is not 0 (`rpm_header::scanned_evr`, which also
  treats a scanned `""` or `(none)` epoch as 0).

Where each path applies them:

- **Upload handler** (`crates/web/src/upload.rs`): `StagedPart::identity`
  reads the part file through its own handle *before* the session lock is
  taken, since `commit` holds the lock for its whole body. Not a readable
  binary RPM, or a source RPM: 422 and nothing is staged.
- **Rescan** (`RefineSession::rescan_upload_dir`): a file no package claims
  is opened, proved the same regular file `symlink_metadata` saw, and read;
  a refusal is skipped with a warning on the existing warning path. A file
  a package already claims is not re-read here; the export reads it. It
  runs on the first upload and, for an upload directory that exists, at
  `resume_from`.
- **Provenance settlement** (`settled_uploads`, refine's session): reads
  each uploaded `unknown_provenance` package's staged file with
  `verify_staged_upload`, included or not, on every view recompute and
  `revalidate_uploads`. A missing file or another package's header
  brings the warning back (`web-disposition-contract.md`).
- **Export check** (`verify_staged_upload`, step 6): reads the header
  through the handle the copy uses, refuses `NotBinaryRpm` or
  `OtherPackage` (demoted and warned as a missing file is), then rewinds
  the handle. Forgetting the rewind copies the file from the end of its
  header; `export_takes_the_version_from_the_staged_header` pins it.
- **Upload dialogs** (`RpmUploadModal`, `RpmBatchUploadModal`, and
  `useRpmUpload` in `crates/web/ui/src/`): no identity verdict, and no
  client copy of the server's filename rules. The server tries an exact
  NEVRA, then a filename-picked package checked against the header, then
  the header's own `name.arch`; a name cannot show which applies, so a
  client guess is wrong both ways (it refused `vendor-1-1.aarch64.rpm`
  holding `units.aarch64`, and keyed `foo_current_x86_64.rpm` holding
  `bar` to `foo`). The dialogs refuse only a name not ending in `.rpm`,
  in any case. The batch dialog sends every `.rpm` and shows each file's
  outcome from the response: matched package, staged unmatched, or the
  refusal. The hook marks a package uploaded only from a non-null
  `matched`, keyed by that value; an unmatched response marks nothing.
  Each view replaces the hook's uploaded set with the packages whose
  entry carries the server's `uploaded` flag, so an upload from an
  earlier page load counts. The flag is the only way to tell an upload
  from a host-cache RPM: the server sets `repoless_cached` for both.
  A matched upload and a removal each move the view generation
  (`set_uploaded` and `unmark_uploaded_rpm` call `invalidate_caches`);
  an unmatched upload changes no package and leaves it. Both responses
  carry `generation`, read in the same lock hold as the change. `App`
  refetches after each one, because only a new view brings what the
  server changed, such as the dnf-cache RPM a removal restores, and
  passes that generation to `useView.invalidateAt` as a floor: from then
  on no view below it is shown, from a fetch or a publish, and a refused
  view leaves the fetch error alone. So a view requested before the
  change and answering after it cannot undo the change on screen, even
  when the refetch fails; the row keeps the state the hook gave it until
  a view at or past the floor arrives. A batch changes a row as each file
  is accepted, so `uploadFiles` hands each accepted file's generation to
  `useView.raiseFloor` before sending the next file, and `App` refetches
  once at the end; raising the floor only at the end let a late view
  erase an earlier file's upload while a later file was pending. The
  guarantee covers the page's
  own changes only: a change another tab or client makes still reaches
  this page through the generation order alone. A removal clears the
  stale `repoless_cached` locally until that view brings the server's
  word on any cache state the upload had displaced. A mocked view in an
  e2e spec has to mark a matched package `uploaded` too, as the server
  does, and carry a generation at or past the one the mocked upload or
  removal answered with, or the page never shows it. Both pages draw the
  dialogs and row states from `usePackageRpmUploads`; the fleet page hands it
  its change queue in place of the generation floor.

What the retained handle buys, and what it does not: a rename or a new
file at the staged name cannot redirect the header read or the copy. A
process that can write the staged file can still rewrite it in place
after the header read, so the bytes copied can differ from the header
checked. The staged file's permissions decide who can; nothing here
adds protection against it.

The renderer sanitizes `uploaded_version` before the Containerfile comment
even though the reader refuses characters outside its own rules: it is file
content, not a name the staged-name allowlist proved.

## The reader

`crates/core/src/rpm_header.rs`, written here rather than taken from the
`rpm` crate (18 more lockfile entries, and its parser sizes and slices
from header fields unchecked). It reads the 96-byte lead (binary type,
header-style signature), skips the signature header and its padding to 8
bytes, and decodes NAME, VERSION, RELEASE, EPOCH, ARCH, SOURCERPM and
SOURCEPACKAGE from the main header.

Source or binary is decided first, as rpm's `headerIsSource`
(`lib/headerutil.cc`) decides it: a SOURCEPACKAGE entry (tag 1106) makes
a source package whatever its type or value, even with a binary lead and
a SOURCERPM; without it, a missing SOURCERPM does.

Every main-header entry, not only the decoded ones, meets rpm's
per-entry rules (`hdrblobVerifyInfo` in `lib/header.c`): type 1 to 9 (the
NULL type 0 is refused), a count of at least 1 and at most the store's
bytes, a STRING of count 1, numeric data that fits, `count` strings each
NUL-terminated inside the store, and data starting no earlier than the
previous entry's ends. The first entry is exempt from that ordering when
it is the `HEADERIMMUTABLE` region entry (tag 63), whose data is the
region trailer at the store's end, as rpm exempts it.

The region entry must be BIN with count 16 and its 16-byte trailer must
lie inside the store (`BadRegion`, or `OutOfBounds` for tag 63), and no
ordinary entry's data may intersect the trailer (`RegionTrailer`), as
rpm's `hdrblobVerifyRegion` and `hdrblobVerifyInfo` require. The
intersection check is not optional: without it a string whose own NUL is
gone ends at the first zero byte of the trailer, and the reader returns
an identity from a header rpm refuses
(`strings_cannot_terminate_in_the_region_trailer`). The trailer's
contents (its tag, type, count and negative offset) are not checked, and
neither are rpm's alignment check, its million-item array cap or its
tag-number floor: none changes what the reader decodes or how much it
scans.

The ordering rule is also what bounds the work. Strings are measured by
scanning for NULs, and the start is checked against the previous entry's
end before any scan, so successful scans cover disjoint ranges, and a
failed scan, or one whose entry reaches the trailer, ends the read. The
region entry is BIN and never scanned, so no store byte is scanned more
than twice.

Its limits, all checked before anything is read or allocated:

- `MAX_ENTRIES` 65535 for the main header and `MAX_SIGNATURE_ENTRIES` 32
  for the signature header, both rpm's own (`hdrblobVerifyLengths`);
- `MAX_STORE_BYTES` 64 MiB per data store: rpm's own for the signature
  header, inspectah's resource limit for the main header, where rpm
  allows 256 MiB;
- `MAX_READ_BYTES`, the lead plus both headers at those caps, enforced with
  `Read::take`;
- buffers grow only as bytes arrive (`take(n).read_to_end`), so a size the
  file claims but does not carry allocates nothing.

Field limits, inspectah's own (rpm has none), checked before a field is
scanned for characters or copied: `MAX_NAME_LEN`, `MAX_VERSION_LEN` and
`MAX_RELEASE_LEN` 256 bytes, `MAX_ARCH_LEN` 64, with wide headroom over
real packages (rpm's own arch names are under 20 bytes). Every message that echoes file
content (the 422 body, the rescan warning, `HeaderContradiction`) echoes
these fields, so `MAX_IDENTITY_DISPLAY_LEN` (846) bounds what it can
carry; `a_refusal_echoing_the_header_stays_short` and
`a_rescan_warning_echoing_the_header_stays_short` pin it.

Character rules. From rpmbuild's `rpmCharCheck`
(`build/parsePreamble.cc`): name is letters, digits and `._+-`, starting
with a letter, digit or `_`; version and release are letters, digits and
`._+~^`; none may contain `..` or be empty. Two rules are inspectah's
stricter policy: rpmbuild also permits `%`, `{` and `}` in all three and
only warns that they may be an unexpanded macro, and the reader refuses
them; and rpmbuild does not check arch, which comes from rpm's
configuration, so the reader's rule (letters, digits and `_`) is the set
those names use, the obsolete `hppa1.0` to `hppa2.0` aside.

`RpmIdentity` has private fields and only `read_identity` makes one, so a
value cannot be a source RPM or lack a tag. `no_input_panics` is a
`proptest` over random bytes and mutated valid packages.

## Tests stage real headers

`inspectah_core::test_support::rpm` (the `test-support` feature) writes
minimal valid RPMs whose main header opens with the `HEADERIMMUTABLE`
region rpmbuild writes: `TestRpm::new(name, version, release, arch)` with
`.epoch()`, `.source()`, `.without_source_rpm()`,
`.source_package_marker()`, `.entry(tag, TestValue)` (an extra STRING or
STRING_ARRAY entry after the identity tags), `.without_region()` (the
pre-region layout, where the last string ends the store, for cutting its
NUL) and `.payload()` (bytes after the header, so two uploads of one
package differ), `.bytes()`, `.filename()` and `.identity()`;
`rpm_bytes(...)` is the short form. It
validates nothing, so a test can build a header the reader must refuse.
Placeholder bytes such as `b"an rpm"` are now refused at upload and at
export; use the builder for any staged file a test expects to match or
export. The refine and web upload tests each have an `rpm(filename,
payload)` helper that builds the package a NEVRA filename names.

## Fixtures rpmbuild wrote

The builder and the reader come from one code base and can share a
mistake, so `crates/core/testdata/rpm/` holds packages rpmbuild wrote:
a noarch binary RPM, an aarch64 binary RPM with `Epoch: 7`, and their
source RPM, built from `inspectah-fixture.spec` in a UBI 9 container.
`packages_rpmbuild_wrote_read_as_rpm_reads_them` holds the reader to the
`rpm -qp` identities the README records and to refusing the source RPM;
`an_upload_rpmbuild_wrote_is_accepted_with_its_header_version`
(`crates/web/tests/api_test.rs`, through `upload_state_for`) uploads
the epoch fixture end to end.

To regenerate, run the `podman run` line in that directory's README. It
needs no subscription. A newer rpm-build writes different bytes: record
its version and the new `rpm -qp` lines in the README. On an x86_64
host the arch RPM comes out as `x86_64`; the tests name `aarch64`.

Real signed UBI 9 packages (`bash`, `tar` at epoch 2, `tzdata` noarch)
read the same as `rpm -qp` on 2026-12-20; they are not committed. To
check new rpm output the same way, `dnf download` packages in a UBI
container into a scratch directory and point a throwaway test at them.
