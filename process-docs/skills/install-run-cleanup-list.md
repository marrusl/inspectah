# The install RUN's cleanup list

The Containerfile's single install `RUN` ends with `dnf clean all` and an
`rm -rf` of a fixed list of paths. The list is `dnf_cleanup_lines` in
`crates/pipeline/src/render/containerfile.rs`, with its `/var/log` globs in
`BUILD_REMOVED_VAR_PATHS` beside it:

```
/var/cache/dnf
/var/lib/dnf/history*
/var/lib/rhsm
/var/log/dnf*
/var/log/hawkey.log
/var/log/rhsm
```

The expected output is pinned in
`process-docs/specs/implemented/2026-06-11-group-rendering-spec.md`, the
render snapshots, the web fixtures recorded from the router, and two docs
pages that quote a Containerfile (`docs/how-to/repoless-rpms.md`,
`docs/tutorials/first-migration.md`). Two tests assume `/var/log/rhsm` is the
last path (`ownership_contract_test.rs`, `verify_base_test.rs`), so add a new
path before it.

## Why a list and not a wipe

Three positions exist, and this list sits between them:

- **Upstream bootc guidance**: `dnf install && dnf clean all` and nothing
  more. Upstream's own `var-log` lint then warns, because dnf leaves files
  under `/var/log` on every install.
- **RHEL image mode documentation**: `rm -rf /var/{cache,log} /var/lib/{dnf,rhsm}`.
- **inspectah**: the paths dnf, hawkey and subscription-manager write during
  the build, and nothing else.

A wholesale `/var/log` or `/var/cache` wipe also deletes directories a
package creates there, such as `/var/log/<pkg>`, which hides a missing
`tmpfiles.d` entry from lint's `var-tmpfiles` rule and from first-deploy
seeding. That argument is weaker since inspectah stopped planning `/var`
directories, but it still decides the list: remove what the build writes,
measured, not whole trees.

## Why each path

- `/var/cache/dnf`: `dnf clean all` leaves `packages.db`, per-repo
  `repodata/` stubs and lock files behind.
- `/var/lib/dnf/history*`: the history database of the build's transaction.
- `/var/log/dnf*`, `/var/log/hawkey.log`, `/var/log/rhsm`: the build's logs.
- `/var/lib/rhsm`: subscription-manager's dnf plugins write three files
  there during a build on an entitled host. Measured 2026-12-19 on
  `rhel-bootc` 9.9 and 10.3, both through RHEL host pass-through and through
  tarball mounts under `/run/secrets`: `cache/productid_repo_mapping.json`,
  `productid.js` and `repo_server_val/redhat.repo`. The last is the build
  host's repo list, 501 sections on 9.9 and 213 on 10.3, and each section's
  `sslclientcert` and `sslclientkey` lines name the build host's entitlement
  serial: build-host identity in every image. The base images have no
  `/var/lib/rhsm` at all, and their `rpm-ostree-autovar.conf` tmpfiles
  entries recreate `/var/lib/rhsm` and its subdirectories at boot, so the
  whole directory goes, as the RHEL documentation's line does. Removing only
  `repo_server_val/` was the alternative; the product-id files are build
  state too, and the base never ships them.

## What the list leaves, measured

After the install `RUN` of a stock RHEL 9.8 export (2026-12-19), `/var`
under `lib/dnf`, `log` and `cache` held only `/var/cache/ldconfig/aux-cache`
and four empty rsyslog files (`maillog`, `messages`, `secure`, `spooler`).
None names the build host.

## Before changing the list

Build a probe on a registered RHEL host and compare its `/var` with the
base image's, by file name, size, mode and checksum:

```
podman run --rm <image> sh -c \
  'find /var/lib/rhsm /var/lib/dnf /var/log /var/cache -type f | sort'
```

Do the same in the base image. A file in the probe and not in the base was
written by the build; judge it by path and name, and by whether it names
the build host, without printing its contents.
