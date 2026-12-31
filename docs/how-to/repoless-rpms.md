---
title: Handle Repo-less RPMs
parent: How-To Guides
nav_order: 8
---

# Handle Repo-less RPMs

Some packages on your system may have no repository source: they were
installed from a local `.rpm` file, their original repo was disabled, or
the repo was removed after installation. inspectah detects these during
the scan and gives you a way to include them in your migration.

The examples on this page come from a RHEL 9.8 host that had a cached
`dos2unix` RPM, a `units` package installed from a local file with no
cached copy, and an `openh264` package whose repository had been
disabled.

## How detection works

Detection looks only at packages added on top of the base image. During
the scan, inspectah compares each package's recorded install-time
repository against the repositories `dnf repolist --enabled` reports. A
package is repo-less when:

- Its `source_repo` field is empty.
- Its `source_repo` is `@commandline` (installed from a local RPM path).
  These are always repo-less, unless the package is repo-enabling (see
  [Repo-enabling packages](#repo-enabling-packages)).
- Its `source_repo` names a repository that does not match any enabled
  repository. The match is a case-insensitive substring test: the
  recorded name, lowercased, must appear inside an enabled repo id. That
  handles short names against full ids (for example `AppStream` against
  `rhel-9-for-aarch64-appstream-rpms`). If `dnf repolist --enabled` fails,
  inspectah flags only the packages with an empty `source_repo`.

A package whose recorded repository is an installer pseudo-repo such as
`anaconda` gets one more check: if `dnf repoquery --available` shows an
enabled repository serves it, it is not repo-less.

Detection is a separate step from the cache search. For each repo-less
package, inspectah runs `find /var/cache/dnf -name '*.rpm'` and takes a
file whose path ends in `<name>-<version>-<release>.<arch>.rpm`. That is
an exact filename-suffix match on the package's name, version, release and
architecture. It is unrelated to the substring test above.

The detection code is in
`crates/collect/src/inspectors/rpm/repoless.rs`.

## What you get

Repo-less packages fall into two groups:

| Status | Meaning | Containerfile rendering |
|--------|---------|------------------------|
| **Cached** | A matching `.rpm` was found under `/var/cache/dnf/`, or you uploaded one in refine | A `COPY` of the RPM, installed from that file in the package install step, with the RPM bundled under `repoless-packages/` |
| **Missing** | No cached `.rpm` and no upload | A `MANUAL` comment block, all lines commented out |

The scan excludes every repo-less package by default, because nothing
vouches for where it came from, so the scan tarball, refine's preview and
an untouched refine export all show the cached block commented out.
Including the package in refine makes the lines active. The one
exception is a package from a disabled repository whose `.repo` file the
export carries (see
[A package from a disabled repository](#a-package-from-a-disabled-repository)).

### Cached RPM

This is the block an export writes for the cached `dos2unix` package
from the RHEL 9.8 host once you include it in refine:

```dockerfile
# === Repo-less RPM installs (1) ===
# Repo-less package: dos2unix (cached RPM, no repository provenance)
# WARNING: This package has no upstream repo and no GPG verification.
# It was found in the local dnf cache. Updates must be managed manually.
COPY repoless-packages/dos2unix-7.4.2-4.el9.aarch64.rpm /tmp/
RUN dnf install -y \
    /tmp/dos2unix-7.4.2-4.el9.aarch64.rpm \
    && rm /tmp/dos2unix-7.4.2-4.el9.aarch64.rpm \
    && dnf clean all \
    ...
```

The RPM is installed from the copied file by `dnf install`, in the same
command as any package from a repository the host keeps disabled (see
[A package from a disabled repository](#a-package-from-a-disabled-repository)),
so dnf resolves the two together whichever depends on the other. That
command is one of the commands of the Containerfile's single install `RUN`,
which ends with one cleanup. It runs before the main `dnf install` list in
that `RUN` and before any `systemctl` line. When the Containerfile
installs other packages, the `RUN` stands under the last package section,
after every `COPY` it needs.

The scan tarball, and refine before you include the package, show the
lines commented out:

```dockerfile
# Repo-less package: dos2unix (cached RPM, no repository provenance)
# WARNING: This package has no upstream repo and no GPG verification.
# Pre-excluded. Uncomment after verifying provenance:
# COPY repoless-packages/dos2unix-7.4.2-4.el9.aarch64.rpm /tmp/
# RUN dnf localinstall -y /tmp/dos2unix-7.4.2-4.el9.aarch64.rpm \
#     && rm /tmp/dos2unix-7.4.2-4.el9.aarch64.rpm
```

Cached RPMs are bundled in the scan tarball under `repoless-packages/`,
included or not, so a refine export can install one once you include
it.

### Missing RPM

A package with no cached RPM gets three comment lines and nothing else.
The `units` package (local install) looks like this:

```dockerfile
# MANUAL: units (no repo source, RPM not in cache)
# Provide the RPM via the refine UI upload, add a repo, or uncomment:
# RUN dnf install units
```

The annotation for an `@commandline` package reads as if the repository
were disabled (`repo '@commandline' not in enabled repos`). That is the
same detection path; it does not mean a repository named `@commandline`
exists.

The scan summary, `README.md` and `audit-report.md` have no repo-less
section. Look for the `=== Repo-less RPM packages ===` block in the
Containerfile, and for the `.rpm` files under `repoless-packages/`.

## Repo-enabling packages

A package that exists to enable a repository, such as `epel-release`, is
not handled as repo-less when the export can reproduce the repository it
enables. It installs by name from the repository definition the export
carries.

The scan decides this with two tests. The package was installed from a
local file and is named `*-release`; every path it owns under
`/etc/yum.repos.d/` and `/etc/pki/rpm-gpg/` is captured in the export,
with at least one `.repo` file among them. And an enabled repository on
the host serves the package by name, as `dnf repoquery --available`
reports. The scan records the serving repository ids on the package.

At render time the rule in `crates/pipeline/src/render/repo_enabling.rs`
does not look at the package name. It checks that the recorded proof
still holds in this export:

- An included `.repo` file defines a serving section.
- That section is enabled.
- Every `gpgkey=file://` path the section names is an included key.
- No repo file or key the package itself owns was dropped.

When all of that holds, the package installs by name in its own
`dnf install` command, ahead of the main package list in the install `RUN`,
with a comment saying why. This is the block from the scan on the RHEL 9.8 host:

```dockerfile
# === Repo-enabling packages (1) ===
# epel-release was installed outside any repo on the source host; the host's
# enabled repos served it, and its repo files and key are copied above, so it
# installs from the copied definition. The build needs those repo endpoints
# reachable with any credentials and CA trust they require. Installing after the
# COPY may leave a cosmetic epel-cisco-openh264.repo.rpmnew. Alternative, when
# dl.fedoraproject.org is reachable:
# RUN dnf install -y https://dl.fedoraproject.org/pub/epel/epel-release-latest-9.noarch.rpm
RUN dnf install -y \
    epel-release \
    && dnf clean all \
    && rm -rf \
        /var/cache/dnf \
        /var/lib/dnf/history* \
        /var/lib/rhsm \
        /var/log/dnf* \
        /var/log/hawkey.log \
        /var/log/rhsm
```

When a refine change removes the proof, for example by excluding the
repository file or its key, the package is demoted. The Containerfile has
no install line for it. A `FIXME` comment takes its place, and it is the
package's only advice. It names the repository to re-include in refine,
when re-including one would serve the package again, and offers the
upload path: upload the RPM and it installs as a repo-less package.
Re-including a repository also re-includes its packages, which the
comment says. Refine has no control for a `.repo` file or a key on its
own, so the comment never asks you to include one. When no repository
refine can re-include would serve the package, the comment offers only
the upload. This page does not show the demotion output: the description
above rests on the source and its tests, not on a run of the example host.
A demoted package is repo-less in refine's view, so it gets the upload
row described under [Single upload](#single-upload).

If the source host had a CodeReady Builder repository enabled (a section
whose id starts with `codeready-builder-`, other than its debug and
source variants), the Containerfile adds `--enablerepo=<id>` with the id
exactly as the host wrote it. It goes on the package, group,
module-stream and repo-enabling `dnf` transactions, with one comment
saying the repository was enabled on the source host. That also rests on
the source: the example host had no CodeReady Builder repository.

The scan tarball and an untouched refine export agree on the default:
`epel-release` starts excluded in both, and neither has a repo-enabling
section. Include the package in refine to get it.

## Providing missing RPMs

Upload the RPM in refine, as described next. For what differs in an
aggregate, see [On a fleet](#on-a-fleet).

### Single upload

In the refine UI, a repo-less package with no RPM shows an upload button
in place of its checkbox and an "RPM needed" label. The button opens the
upload modal, titled "Upload RPM for" followed by the package name. Drag
and drop the `.rpm` file, or choose it with the browse button.

Every package that takes an upload gets this row, whether or not it is a
leaf package. That covers a package with no source repository or installed
from a local file, and a package whose repository the export cannot install
from: one the host keeps disabled whose `.repo` file is absent, excluded or
defines no `baseurl`, `metalink` or `mirrorlist`, or whose repository text
refine lost, for example because source redaction removed it. A package the
export installs from its disabled repository takes no upload row, and
neither does a package on a lost repository that has no repo-less
annotation, such as an excluded dependency. This rests on `recompute_view`
in `crates/refine/src/session.rs` and the tests in
`crates/refine/tests/disabled_repo_gate_test.rs`, not on a run of the
refine UI.

The modal does not judge a file by its name. It enables the Upload button
for any file whose name ends in `.rpm`, in any case, and refuses only a
name that does not. The modal's hint, `<name>-*-*.<arch>.rpm`, is the usual
naming, not a rule it enforces. After the upload, the modal says which
package the server matched. If that is a different package from the one
the row is for, it warns with the matched package's name; if the header
matches no package, it says "No matching package".

The server does not trust the filename. It reads the package's name,
epoch, version, release and architecture from the RPM header, and the
header decides the match and the version shown. The filename only picks
which package the header is checked against: when it names a package that
takes an upload, the header must name that same `name.arch`. When it names
none, the package with the header's `name.arch` is the match, so a file
with a non-NEVRA name such as `units.aarch64.rpm` still matches if its
header says it is `units` for `aarch64`. The refusals and outcomes below
come from `crates/web/src/upload.rs`, `match_uploaded_rpm` in
`crates/refine/src/session.rs` and their tests (`crates/web/tests/api_test.rs`).
They rest on the source and its tests: this page's header-check text was
not measured against a running refine. The descriptions of the upload
dialogs rest on the dialog components (`RpmUploadModal.tsx`,
`RpmBatchUploadModal.tsx`), the upload hook (`useRpmUpload.ts`) and their
tests, not on a run of the refine UI. The 400 and 413 outcomes were
measured with the refine API before the header check was added, and their
code is unchanged.

- **Filename outside the allowlist: refused with HTTP 400.** The
  filename must start with a letter or digit, use only the permitted
  bytes, and end in `.rpm` (case-insensitive). The response body carries
  the reason, and the dialogs show it for a refusal the server makes. A
  name with a space or a `../` prefix is refused this way. A name that
  does not end in `.rpm` is refused by the server too, but only for a
  direct API request: neither dialog sends such a file. The single upload
  dialog refuses it locally ("File must be an .rpm package"), and the
  batch dialog marks it "Not an .rpm file" and skips it. This is the
  response to a direct API request for a file that does not end in `.rpm`:

```json
{"error":"filename rejected: staged filename does not end in .rpm"}
```

- **An RPM over 256 MiB: refused with HTTP 413.**

```json
{"error":"the RPM is larger than the 256 MiB upload limit"}
```

- **A file the header refuses: HTTP 422, nothing staged.** The body is
  `{"error":"<message>"}`. Three kinds of file get it:

  A file that is not a readable binary RPM, which includes a source RPM.
  The message names the file and the reason. For a source RPM:

  ```text
  units-2.21-4.el9.src.rpm is not a readable binary RPM: it is a source RPM; upload the binary RPM; nothing was staged
  ```

  The same message form carries the reason for a file that does not start
  with an RPM lead, one cut off inside its header, or one with a malformed
  header. It also covers header fields that fail inspectah's own checks: a
  name, version, release or architecture that is empty, has a character
  the check does not allow, or is longer than its limit. The reasons read,
  for example, `its header's name has a character inspectah does not accept` and
  `its header's version is longer than 256 bytes`. These are inspectah's
  checks, not proof that the RPM is malformed, and the limits are not
  rpm's:

  - The length limits are inspectah's. rpm sets no length limit on these
    fields; inspectah caps name, version and release at 256 bytes and
    architecture at 64 so that every message that echoes a header stays
    short.
  - The character rules are ASCII only. A name is letters, digits and
    `._+-`, and its first character must be a letter, digit or `_`.
    Version and release are letters, digits and `._+~^`. None may
    contain `..`. rpmbuild applies this character rule too, so a header
    that fails it is unusual.
  - Refusing `%`, `{` and `}` is inspectah's policy. rpmbuild accepts
    them in a name, version or release with only a warning that they may
    be an unexpanded macro; inspectah refuses them because a field that
    carries one is almost surely a packaging mistake.
  - The architecture rule, letters, digits and `_`, is inspectah's too.
    rpmbuild does not check the architecture field at all.

  A file whose header names a different package from the one its filename
  names. The message names the file, the package the filename names, and
  what the header says:

  ```text
  units-2.21-4.el9.aarch64.rpm: the filename names units.aarch64, but the file is dos2unix-7.4.2-4.el9.aarch64; nothing was staged
  ```

  A noarch file for an arch-specific package is the same refusal when the
  filename names the arch-specific package, such as
  `units-2.21-4.el9.aarch64.rpm` carrying a noarch `units` build: the
  message ends `but the file is units-2.21-4.el9.noarch; nothing was
  staged`. These example messages, and the source RPM message above, are
  the source's message formats filled in with this page's example
  packages. The tests cover the outcomes (the status code, that nothing is
  staged, that the header's identity appears in the error) and selected
  fragments of the wording, not these full strings.

- **A header that names no package that takes an upload: accepted, not
  refused.** The server answers 200 with `"status":"unmatched"`, keeps the
  file in the session's uploads directory under the name you sent, and
  never exports it. The modal shows "No matching package". This is what
  a different package's own RPM gets, and what a noarch build gets when
  its filename also says noarch and the package is arch-specific, such as
  `units-2.21-4.el9.noarch.rpm` for the aarch64 `units`. The response
  carries `matched`, `match_kind`, `host_version` and `uploaded_version`
  as null, `uploaded` as 1, the filename as parsed, and `staged_as`. An
  upload is unmatched only when the header is a readable binary RPM: a
  placeholder file named for another architecture is a 422, not an
  unmatched upload.

- **A matched upload whose version differs from the host's: still
  accepted.** The response says `"match_kind":"version_differs"` and
  carries `uploaded_version` and `host_version` read from the header and
  the scan. Each is written `E:V-R`, with the `E:` only when the epoch is
  not 0. Once the package is included, the Containerfile preview shows a
  comment with both. This is the line `an_upload_rpmbuild_wrote_is_accepted_with_its_header_version`
  asserts for an epoch 7 package:

  ```dockerfile
  # uploaded inspectah-fixture-7:1.2.3-4.aarch64; the host had 7:1.2.3-3
  ```

  An upload whose version equals the host's is `"match_kind":"exact"` and
  has no such comment.

After an upload, only the package the server's response names as matched
changes from "RPM needed" to "RPM provided". That can be a different row
from the one you uploaded for. An upload the server stages without a
match updates no row. When the matched package is included, the
Containerfile preview shows the `COPY` and the install from that file.
An uploaded RPM is rendered like this once the package is included:

```dockerfile
# Repo-less package: units (uploaded RPM, no repository provenance)
# WARNING: This package has no upstream repo and no GPG verification.
# It was uploaded in refine. Updates must be managed manually.
COPY repoless-packages/units-2.21-4.el9.aarch64.rpm /tmp/
RUN dnf install -y \
    /tmp/units-2.21-4.el9.aarch64.rpm \
    && rm /tmp/units-2.21-4.el9.aarch64.rpm \
    && dnf clean all \
    ...
```

Removing an uploaded RPM (the x on the "RPM provided" label) returns the
package to "RPM needed". A package whose RPM came from the dnf cache has
nothing uploaded to remove; the server answers 409.

### Batch upload

When several repo-less packages need RPMs, the "Upload RPMs" button opens
the batch modal, titled "Upload RPMs (N packages need RPMs)". It has:

- A collapsible "Packages needing RPMs" checklist, one grey label per
  package, with a note that inspectah identifies each RPM from its header.
- A drop zone, "Drag and drop RPM files here or browse", accepting `.rpm`
  files, several at once.

When you press Upload, the modal sends every file whose name ends in
`.rpm`, one after another, and locks the file list until they finish. It
does not match files to packages itself: the server reads each header and
answers with the outcome, which the modal lists by file name:

- **Matched:** the package the server matched, by `name.arch`.
- **Staged without a match:** the file is kept but its header names no
  package that needs an RPM.
- **Refused:** the server's refusal reason, including a 422 from the
  header check, or a request error such as `Failed to fetch` when the
  request did not get a response from the server.

When every file matched, the modal closes. Otherwise it stays open with a
summary such as "1 of 3 RPMs matched a package; 1 staged without a match;
1 failed" and the per-file list. Refused files stay in the file list so you
can retry or remove them; matched and staged files leave it. A package's
row shows "RPM provided" only for a package the server's response names as
matched.

### On a fleet

Upload an RPM for an aggregate as on a single host, for one package with its
row's **Upload RPM** button or for several with **Upload RPMs** in the
toolbar. Two things differ:

- **One RPM for a package and architecture serves every host.** A package
  installed for two architectures needs one RPM for each.
- **The row keeps its checkbox beside the button.** Including a package that
  says "RPM needed" does not install it: until you upload the RPM, the image
  is built without it. After the upload the row says "RPM provided", and you
  include the package to install it.

The aggregate uses the package record most hosts share, so a package can say
"RPM needed" although some hosts still have the RPM in their dnf cache. Look
there first. One whose RPM the aggregate carries says "RPM from host cache",
and needs no upload.

When the package's repository is off, refine says so. Turn the repository on
under Repositories, and the image installs the package from there with no RPM.
To keep it off, include the package under "From excluded repos": its row then
has the upload button.

If you upload a version other than the scanned one, the row shows both, and
the image gets the uploaded one. **Remove** takes the upload away and leaves
the package needing an RPM again. Undo, Redo and Reset to defaults change no
upload. While a file uploads, the dialog stays open and the rest of the page
waits for it.

Before the download, the Export dialog lists the packages you included that
the image will not have, and says when an uploaded RPM matches no package.

### Including cached RPMs

Cached and uploaded RPMs are excluded by default in refine. To include
one in your Containerfile:

1. Open the refine UI.
2. Go to the Packages view.
3. Find the repo-less package. A cached one carries a "No repo" label; an
   uploaded one carries "RPM provided".
4. Include it.

The Containerfile preview updates to show an active (not commented-out)
`COPY` and install. The preview labels an excluded
uploaded RPM "cached RPM", because the upload marks the package as
cached; only an included upload gets the "uploaded RPM" wording.

## A package from a disabled repository

A package whose repository is disabled on the source host, such as the
`openh264` package in the example, is repo-less: no enabled repository
serves it. The host still has the repository's definition, though, and
the package was installed from it on purpose. When the export carries
that `.repo` file, the disabled section in it defines a `baseurl`,
`metalink` or `mirrorlist`, and the export carries every
`gpgkey=file://` key the section names, the package installs from that
repository in its own `dnf install` command, with the repository enabled for
that command only. Packages from several disabled repositories share the
command, which then enables each of those repositories, and so do the cached and
uploaded RPMs installed from file, so a package in any of them can
depend on a package in another:

```dockerfile
# === Packages from repos disabled on the source host (1) ===
# 'epel-cisco-openh264' is disabled on the source host (enabled=0); the install RUN enables it for these packages only.
RUN dnf install -y --enablerepo=epel-cisco-openh264 \
    openh264 \
    && dnf clean all \
    ...
```

When CodeReady Builder is carried, its `--enablerepo` flags are on this
command too. The package does not appear in the main `dnf install` list,
the repo-less block or the manual follow-up. A package that a package
you installed yourself on the source host needed there is named in this
command even when refine starts it excluded or you exclude it, because the
command that installs the package needing it does not enable this
repository. A package that was installed as a dependency and that you
include in refine gets no such help: when what it needs comes only from
this repository, the build cannot install it. The command runs before
the `dnf group install` and the main `dnf install` list in the same `RUN`, so a package in
either can depend on it. Refine treats it the same
way: it is not pre-excluded, so an untouched export installs it exactly
as the scan tarball does.

When the export does not carry the `.repo` file or a key it names,
because it was never captured or it was excluded, or the repository
defines no source, the package is handled like any other repo-less
package: it appears only in the repo-less block, refine starts it
excluded, and it has a row with an upload button (see
[Single upload](#single-upload)).

While the export installs the package from its repository, it takes no
upload row, and a dependency in that state is not listed in the refine
package list, so you cannot see or exclude it there. The upload route
still accepts a file for it, matched by the RPM header's name and
architecture, and an upload the export verifies takes precedence: the package then installs from the uploaded RPM in the
repo-less block instead of from its repository. An RPM the scan found in
the dnf cache does not take precedence, and while the package installs
from its repository, neither the scan tarball nor the refine export
carries that cached RPM.

## Alternatives to bundling RPMs

Bundling RPMs works for one-off packages, but consider these
alternatives for a more maintainable image:

- **Add the repository** to your Containerfile and install via
  `dnf install`. This gives you update coverage.
- **Rebuild the package** for a supported repository if the source is
  available.
- **Replace the package** with an equivalent from an enabled
  repository if one exists.

The repo-less detection is a safety net: it ensures you know about
every package that cannot be reinstalled from a repo, so nothing falls
through the cracks during migration.
