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
the upload. This page does not show the demotion output: the host used
for the examples had no way to reach that state, so the description above
rests on the source and its tests.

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

### Single upload

In the refine UI, a repo-less package with no RPM shows an upload button
in place of its checkbox and an "RPM needed" label. The button opens the
upload modal, titled "Upload RPM for" followed by the package name. Drag
and drop the `.rpm` file, or choose it with the browse button.

The modal checks the filename before it enables the Upload button. The
name before the first `-<digit>` must equal the package name, and the
file must end in `.<arch>.rpm` for the package's architecture or in
`.noarch.rpm`. A file that fails shows a message such as
`Expected package "units", filename suggests "gnu-units"`. The modal
also shows the expected pattern, `<name>-*-*.<arch>.rpm`.

The server then applies its own checks. These are the three outcomes,
measured with the refine API:

- **Filename outside the allowlist: refused with HTTP 400.** The
  filename must start with a letter or digit, use only the permitted
  bytes, and end in `.rpm` (case-insensitive). The response body carries
  the reason, and the modal shows it. A name with a space or a `../`
  prefix is refused; so is a file that does not end in `.rpm`:

```json
{"error":"filename rejected: staged filename does not end in .rpm"}
```

- **A `name.arch` that matches no repo-less package: accepted, not
  refused.** The server answers 200 with `"status":"unmatched"`, keeps the
  file in the session's uploads directory, and never exports it. The
  modal shows "No matching package". A non-NEVRA filename is accepted as
  long as its name and architecture match a package, for example
  `units.aarch64.rpm`. The response for a file named for the wrong
  architecture:

```json
{"host_version":null,"match_kind":null,"matched":null,"parsed":{"arch":"x86_64","name":"units","version_release":"2.21-4.el9"},"staged_as":"units-2.21-4.el9.x86_64.rpm","status":"unmatched","uploaded":1,"uploaded_version":null}
```

- **An RPM over 256 MiB: refused with HTTP 413.**

```json
{"error":"the RPM is larger than the 256 MiB upload limit"}
```

Matching is by filename. inspectah does not read the RPM header, so a
file renamed to match another package is treated as that package's RPM.

After a successful upload the package changes from "RPM needed" to
"RPM provided", and the Containerfile preview shows the `COPY` and the
install from that file. An uploaded RPM is rendered like this once the
package is included:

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

- A collapsible "Packages needing RPMs" checklist with a summary such as
  "1 of 3 packages matched". Packages still waiting are grey labels;
  matched packages are green.
- A drop zone, "Drag and drop RPM files here or browse", accepting `.rpm`
  files, several at once.
- A count of matched files and a "Matched RPMs" list. inspectah matches
  each file to its package by `name.arch`, reading both from a NEVRA
  filename.
- A "Conflicting uploads" warning when files do not resolve to one
  package each. The Upload button stays disabled while a conflict is
  listed.

When you press Upload, the files upload one after another and the file
list is locked until they finish. A file the server refuses is reported
in the dialog, for example "1 of 3 uploads failed", with the reason for
each. The failed files stay listed so you can retry them or remove them;
the files that uploaded are dropped from the list. When every file
uploads, the dialog closes.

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
because it was never captured or it was excluded, the package is handled like any other
repo-less package: it appears only in the repo-less block, and refine
starts it excluded.

The package still has no row of its own in the refine package list, so
you cannot see or exclude it there. The upload route accepts a file for
it by name and architecture, and an upload the export verifies takes
precedence: the package then installs from the uploaded RPM in the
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
