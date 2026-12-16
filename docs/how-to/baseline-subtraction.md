---
title: Baseline Subtraction
parent: How-To Guides
nav_order: 3
---

# Baseline Subtraction

Baseline subtraction compares your host's packages against a target container
image so inspectah can distinguish OS-provided content from site-specific
additions. This guide covers how to control that comparison.

## How baseline resolution works

When you run `inspectah scan`, it automatically resolves the target base image
using this chain (first match wins):

1. **CLI override**: The `--base-image` flag, if provided
2. **Universal Blue metadata**: Detected from UBlue-specific files on the host
3. **bootc status**: The image reference reported by `bootc status`
4. **Fedora Atomic Desktop**: Matched from os-release variant ID
5. **os-release mapping**: Derived from `/etc/os-release`

The os-release mapping reads the distribution ID and version and picks the
matching bootc base:

- **RHEL 9 and 10** resolve to the `:latest` tag of the `rhel-bootc` image
  for the host's major release, for example
  `registry.redhat.io/rhel9/rhel-bootc:latest` on any RHEL 9 host. The tag
  follows each new minor release. The host's minor release does not pick the
  tag. To compare against one minor release, pass it with `--base-image`.
- **CentOS Stream** resolves to `quay.io/centos-bootc/centos-bootc:stream9`
  (or `stream10`).
- **Fedora** resolves to `quay.io/fedora/fedora-bootc` at the host's release.

inspectah scans RHEL 9 and 10, CentOS Stream 9 and 10, and Fedora 41 and
later. It refuses an older host before pulling anything: upgrade a RHEL 8
host to RHEL 9.6 or later with Leapp, then scan it.

The base image must be the host's major release, so a `--base-image` such as
a RHEL 10 image for a RHEL 9 host is refused. Another distro or an earlier
minor release of the same major release is accepted.

Once resolved, inspectah uses the container image from local podman storage,
or pulls it from the registry when it is not stored, and extracts its package
manifest. Every package on your host that matches the base image is classified
as **Baseline** and excluded from the generated Containerfile by default.

## Specify a target base image

When auto-detection picks the wrong image, or you want to compare against a
different target, use `--base-image`:

```bash
# Fedora example
sudo inspectah scan --base-image quay.io/fedora/fedora-bootc:41

# CentOS Stream example
sudo inspectah scan --base-image quay.io/centos-bootc/centos-bootc:stream9

# RHEL example (requires registry.redhat.io authentication unless the image is in local storage)
sudo inspectah scan --base-image registry.redhat.io/rhel9/rhel-bootc:9.6
```

This overrides all auto-detection and uses the specified image reference
directly. The image must be pullable from the host where you run the scan,
or already in that host's local podman storage.

### Cross-distro conversion

The `--base-image` flag also enables cross-distro comparison. For example,
if you are migrating a CentOS Stream host to RHEL, point at the RHEL base
image:

```bash
sudo inspectah scan --base-image registry.redhat.io/rhel9/rhel-bootc:9.6
```

Packages that exist in both the host and the target image are classified as
Baseline, even though the host was not originally running that image. This
gives you a clear view of what you need to carry forward versus what ships
with the target.

## Baseline extraction is mandatory

inspectah requires baseline extraction to classify packages and configurations
correctly. If the scan cannot get the target base image from local storage or the
registry, it exits with code 3 and shows a detailed error with remediation
guidance.

For disconnected or air-gapped environments, you have two options:

1. **Pre-stage the base image:** Pull the image on a connected machine, save it
   as a tarball with `podman save`, transfer it to the target host, and load it
   with `podman load`. The image you load has to be the one the scan resolves.
   Without `--base-image`, a RHEL 9 host resolves to
   `registry.redhat.io/rhel9/rhel-bootc:latest` (`rhel10` on RHEL 10), so stage
   that reference. A loaded `rhel-bootc:9.6` or `9.8` is ignored, because the
   scan looks for the `latest` tag. To stage a specific minor release instead,
   load it and pass the same reference with `--base-image`. Because the image
   is already in local storage, the scan uses it and does not contact the
   registry.

   ```bash
   # On a connected machine:
   podman pull registry.redhat.io/rhel9/rhel-bootc:latest
   podman save -o rhel9-bootc-latest.tar registry.redhat.io/rhel9/rhel-bootc:latest

   # Transfer the tarball to the target host, then:
   sudo podman load -i rhel9-bootc-latest.tar
   sudo inspectah scan
   ```

   To stage and use a specific minor release, pull and save
   `registry.redhat.io/rhel9/rhel-bootc:9.8` the same way, then run
   `sudo inspectah scan --base-image registry.redhat.io/rhel9/rhel-bootc:9.8`.

2. **Use a local or mirror registry:** Configure a mirror registry in your
   air-gapped environment and ensure the target base image is replicated there.
   inspectah will pull from the configured registry.

## What baseline extraction does

During a baseline scan, inspectah:

1. **Resolves** the base image reference (auto-detection or CLI override)
2. **Normalizes** the image reference to a fully qualified form
3. **Pulls** the container image layers (with progress output), or uses the
   image already in local storage without pulling. A stored image is not
   refreshed: pull it again or remove it with `podman rmi` to pick up a newer
   build.
   The scan checks for the image with `podman image exists` and uses whatever
   copy is stored, however old. The default reference is the `:latest` tag, and
   the packages in the base image can change as that tag advances, so a stale
   local copy can change which packages count as part of the base. Run
   `podman pull <ref>` before the scan to refresh the stored copy. For
   repeatable results, pin a minor release with `--base-image`, for example
   `registry.redhat.io/rhel9/rhel-bootc:9.8`, or a digest reference such as
   `registry.redhat.io/rhel9/rhel-bootc@sha256:<digest>`, and keep that image in
   local storage.
4. **Extracts** the package manifest from the image
5. **Compares** each host package against the manifest

Packages that match are left out of `rpm.packages_added` in the snapshot
data, and the base image's package list is recorded under `baseline.packages`
(an object keyed by `name.arch`). The refine UI uses this to pre-populate
triage decisions, letting you focus on the packages that actually differ from
the base image.

### Network requirements

Baseline extraction needs the target image. When it is not already in local
podman storage, the host needs network access to the registry hosting it. For
air-gapped environments, see the section above on pre-staging the base image via
`podman save` and `podman load`.

## Verify the resolved image

The scan output shows which image was resolved and how:

```
Resolving target image...
  registry.redhat.io/rhel9/rhel-bootc:latest (OsRelease)
Preparing baseline image registry.redhat.io/rhel9/rhel-bootc:latest...
Pulled registry.redhat.io/rhel9/rhel-bootc:latest (sha256:173c055cc9c7)
  Baseline extracted: 457 packages
  Resolved via: os-release (auto-detected)
```

When the image is already in local podman storage, no pull runs and the
`Pulled` line is replaced by:

```
Using local image registry.redhat.io/rhel9/rhel-bootc:latest (sha256:173c055cc9c7)
  Not pulled. To refresh it, run podman pull registry.redhat.io/rhel9/rhel-bootc:latest or podman rmi registry.redhat.io/rhel9/rhel-bootc:latest.
```

The resolution strategy tells you which step in the chain was used. The
resolve line carries the strategy's internal name in parentheses, and the
`Resolved via` line spells it out; with `--base-image` it reads
`Resolved via: --base-image (user-specified)`. If auto-detection selected the
wrong image, re-run with `--base-image` to override.

## Aggregate baseline

When the hosts of a fleet were scanned against different targets, the
`--target-image` flag on `inspectah aggregate` picks which of them the
aggregate takes. It must be a target at least one host was scanned against.
See the [Aggregation](aggregation.md) guide for details.
