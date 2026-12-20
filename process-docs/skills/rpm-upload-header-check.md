---
name: rpm-upload-header-check
description: An RPM uploaded in refine is identified by its header, never by its filename. The upload handler, the upload-directory rescan and the export check all read it with `inspectah_core::rpm_header::read_identity`, and tests stage real headers with `test_support::rpm::TestRpm`.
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

- The filename only picks which package to check. When it names one (exact
  NEVRA, then the shortened-prefix match), the header's `name` and `arch`
  must be that package's, or the result is a `HeaderContradiction`, which
  the handler answers with 422.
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
  a package already claims is not re-read here; the export reads it.
- **Export check** (`verify_staged_upload`, step 6): reads the header
  through the handle the copy uses, refuses `NotBinaryRpm` or
  `OtherPackage` (demoted and warned as a missing file is), then rewinds
  the handle. Forgetting the rewind copies the file from the end of its
  header; `export_takes_the_version_from_the_staged_header` pins it.

The renderer sanitizes `uploaded_version` before the Containerfile comment
even though the reader refuses characters rpm does not allow: it is file
content, not a name the staged-name allowlist proved.

## The reader

`crates/core/src/rpm_header.rs`, written here rather than taken from the
`rpm` crate (18 more lockfile entries, and its parser sizes and slices
from header fields unchecked). It reads the 96-byte lead (binary type,
header-style signature), skips the signature header and its padding to 8
bytes, and decodes NAME, VERSION, RELEASE, EPOCH, ARCH and SOURCERPM from
the main header. A missing SOURCERPM means a source package, as rpm reads
it.

Its limits, all checked before anything is read or allocated:

- `MAX_ENTRIES` 65535 per header (rpm's own limit);
- `MAX_STORE_BYTES` 64 MiB per data store;
- `MAX_READ_BYTES`, the lead plus both headers at those caps, enforced with
  `Read::take`;
- buffers grow only as bytes arrive (`take(n).read_to_end`), so a size the
  file claims but does not carry allocates nothing;
- every index entry's offset and extent is held to the store, strings to a
  NUL inside it.

Character rules, as rpmbuild applies them: name is letters, digits and
`._+-`, starting with a letter, digit or `_`; version and release are
letters, digits and `._+~^`; arch is letters, digits and `_`; none may
contain `..` or be empty. rpmbuild also admits `%{}` for unexpanded macros;
no built package carries them, so the reader refuses them.

`RpmIdentity` has private fields and only `read_identity` makes one, so a
value cannot be a source RPM or lack a tag. `no_input_panics` is a
`proptest` over random bytes and mutated valid packages.

## Tests stage real headers

`inspectah_core::test_support::rpm` (the `test-support` feature) writes
minimal valid RPMs: `TestRpm::new(name, version, release, arch)` with
`.epoch()`, `.source()`, `.without_source_rpm()` and `.payload()` (bytes
after the header, so two uploads of one package differ), `.bytes()`,
`.filename()` and `.identity()`; `rpm_bytes(...)` is the short form. It
validates nothing, so a test can build a header the reader must refuse.
Placeholder bytes such as `b"an rpm"` are now refused at upload and at
export; use the builder for any staged file a test expects to match or
export. The refine and web upload tests each have an `rpm(filename,
payload)` helper that builds the package a NEVRA filename names.
