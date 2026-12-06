---
title: Update Size and Rechunking
parent: How-To Guides
nav_order: 9
---

# Update Size and Rechunking

The image you build from an inspectah export is a layer on top of the base
image. This page explains what that costs when the base image updates, what
rechunking changes, and what to check before you try it. inspectah does not
rechunk for you: it has no flag for it and the generated Containerfile has no
rechunking step.

This page is for someone who has built an image from an export and is looking
at update size. It assumes you have read
[Build a bootc Image from inspectah Output](build-bootc-image.md).

## Why a base update rebuilds your layers

An image layer is stored under a digest that depends on its content and on
the layer below it. When Red Hat publishes a new base image, the layers of
the base change, and every layer your Containerfile adds on top of them is
built on a different parent. Podman cannot reuse its cached layers, so
the build runs every instruction again and produces new layers.

The rebuilt layers are new to every host that already holds your previous
image, so a host that updates downloads them again, even when the files in a
layer did not change.

**Merging `RUN` lines does not change this.** The generated Containerfile
groups its instructions by what they do, which gives fewer layers and
removes duplicate copies of the SELinux policy store and the rpm database.
That makes the image smaller. It does not change what a base update costs,
because a new base forces your layers to rebuild whether there are 12 of them
or 40.

## What rechunking does

Rechunking rewrites the layers of a built image, so that a later version of
the image reuses more of the layers an earlier version already put on a host.
A host that updates then downloads the layers that changed instead of the
whole image. That is the improvement: reuse of unchanged content between
versions of your image. Rechunking does not shrink the files themselves.

## Tools

- **chunkah** is available upstream (`quay.io/coreos/chunkah`). It is not
  supported downstream yet.
- **`rpm-ostree compose build-chunked-oci`** is the rough downstream
  equivalent.

Neither is part of inspectah. The generated Containerfile does not call them,
and there is no inspectah flag to enable them. Treat the stages below as a
starting point to adapt from each tool's own documentation.

## Before you try it

### Builder version

chunkah's `FROM --after` needs podman 6 or buildah 1.44 or later. RHEL 10.2
ships podman 5.8.2 and RHEL 9 ships podman 5.8.x, so the stock builder on
either release is older than that floor. Build on a host with a newer podman
or buildah, or use `rpm-ostree compose build-chunked-oci` instead.

### What a fully rechunked image drops

A fully rechunked image does not keep the base image's own layers. It also
drops the base's ostree commit and Red Hat's labels. The first update after a
host switches to a fully rechunked image therefore downloads everything: no
layer on the host matches the new image. Plan for that one large update.

### The 128-layer limit

The RHEL base image is already chunked: the RHEL 9.8 and CentOS Stream 10
bases have 66 layers. An image with more than 128 layers needs bootc 1.9.0 or
later to be pulled. RHEL 9.8 and RHEL 10.2 ship bootc 1.16.4, which is past
that version.

### Rechunking only your layers

A full rechunk drops the base's layers, as above. Rechunking only the layers
added since `FROM` is the case chunkah issue #127 covers. Check the issue's
state before you rely on it.

## Example stages

These stages show the layout, not working commands. They are written for you
to adapt: the argument lists are placeholders, inspectah does not generate
them, and they were not run for this page. Take the real arguments from the
chunkah or `rpm-ostree` documentation for the version you use.

A multi-stage Containerfile builds the image from the export first, then
hands the result to a rechunking stage:

```dockerfile
# Illustrative layout. Adapt it; do not paste it into a build.

# Stage 1: the Containerfile inspectah generated, unchanged.
FROM registry.redhat.io/rhel10/rhel-bootc:latest AS migrated
# ... the rest of the generated Containerfile ...

# Stage 2: rechunk the result. The arguments come from the chunkah
# documentation for the version you run.
FROM quay.io/coreos/chunkah AS rechunked
# ... chunkah invocation over the "migrated" stage ...
```

With `rpm-ostree`, the rechunking is a command run on the built image, not a
Containerfile stage:

```bash
# Illustrative. Replace the placeholders with the options the rpm-ostree
# documentation gives for your version.
podman build -t localhost/rhel10-refined:v1 .
rpm-ostree compose build-chunked-oci <options> <input image> <output>
```

## Which to choose

If your hosts update often and the download size matters, try rechunking on a
test image first and compare what a host downloads on the second update, not
the first. If you update rarely, or you run RHEL's stock builder, the
generated Containerfile is the supported path and needs nothing extra.
