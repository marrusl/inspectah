---
title: Your First Migration
parent: Tutorials
nav_order: 1
---

# Your First Migration

This tutorial walks you through a complete migration analysis from start
to finish. You will scan a running host, understand what inspectah found,
make decisions in the refine UI, export the result, and build a bootc
container image from that export. In the run captured for this page the
scan took under a minute and the image build about three minutes. Your
triage time is the open-ended part.

## The scenario

You have a RHEL 9.8 host that has been running a mixed workload for a
while. (The same workflow applies to CentOS Stream and Fedora hosts.) Over
time it accumulated the usual operational reality:

- Apache (`httpd`) and nginx, both enabled
- A Python application with a virtual environment in `/opt/myapp`, a
  second virtual environment in `/opt/legacy-app`, and an npm application
  in `/opt/webapp`
- Quadlet units for Redis and a web app, plus a Compose file in `/opt/myapp`
- Cron jobs and systemd timers, an SELinux file context rule for
  `/srv/www`, sshd moved to port 2222, and a tuned profile
- The EPEL repository, with a few packages installed from it
- Debugging packages you installed during troubleshooting: `strace`,
  `tcpdump`, and `tmux`

You want to rebuild this host as a bootc image so you can manage it
declaratively, version its configuration in Git, and deploy updates
with `bootc upgrade` instead of `dnf update`.

inspectah will figure out what on this host actually matters: what the
base image already provides, what you intentionally added, and what is
just noise.

The output on this page comes from a real run against a host with
synthetic drift, so a few names, such as `driftify-backup.timer`, belong to
that test host and will not appear on yours. Your counts will differ.

## Prerequisites

Before you start, make sure you have:

- **inspectah installed**: see [Getting Started](../getting-started.md)
  for installation options (RPM or from source)
- **Root access** on the host you want to scan
- **Podman installed** (`dnf install podman`), needed for the build step

**For RHEL users:** inspectah uses a base image for baseline subtraction,
from local storage when it is already there and from a pull otherwise. RHEL
base images require registry authentication for the pull:

```bash
sudo podman login registry.redhat.io
```

The scan runs as root, so this login is root's. Step 7 runs the build as
your own user, which needs its own `podman login registry.redhat.io`.

Fedora and CentOS Stream base images are on public registries and do not
require authentication.

## Step 1: Scan the host

SSH into the host and run inspectah as root:

```bash
sudo inspectah scan
```

inspectah detects the source system, resolves the target base image and
uses it from local storage or pulls it, then runs its inspection pipeline.
This first run pulled the image:

```
Detecting source system...
  Red Hat Enterprise Linux 9.8 (Plow)
Resolving target image...
  registry.redhat.io/rhel9/rhel-bootc:9.8 (OsRelease)
Preparing baseline image registry.redhat.io/rhel9/rhel-bootc:9.8...
Pulled registry.redhat.io/rhel9/rhel-bootc:9.8 (sha256:173c055cc9c7)
  Baseline extracted: 457 packages
  Resolved via: os-release (auto-detected)
Inspecting host rhel9...
  ✓ RPM packages                 584 packages, 4 repos
  ✓ Services                     5 units
  ✓ Storage                      done
  ✓ Kernel & boot                done
  ✓ Network                      done
  ✓ Containers                   none found
  ✓ Users & groups               done
  ✓ Scheduled tasks              16 timers
  ✓ Config files                 62 modified
  ✓ SELinux                      done
  ✓ Non-RPM packages             4 ecosystems
      ELF binaries 13 · Python virtualenvs 2 · npm packages 2 · git repos 1

  ┄┄┄
  14 version changes (14 target-newer, 0 host-newer)
  62 modified configs · 2 npm packages · 1 git repo

  Inspected in 27s
  Report: rhel9-20261104-222606.tar.gz
  To review: inspectah refine rhel9-20261104-222606.tar.gz
```

This output was recorded before the scan collected every unit kind. The
`Services` line now reads `Units`, and counts the unit state changes of
every kind (sockets, timers and the rest), not services alone.

The `Containers` line counts running containers only. The Quadlet units
and Compose file on this host are captured anyway, as Step 7 shows.

## Step 2: Examine the tarball

The scan produced a tarball named after your hostname and a timestamp.
List its contents:

```bash
tar tzf rhel9-20261104-222606.tar.gz
```

You should see something like this. The full listing has 136 lines, so
this one is shortened: each `...` stands for omitted lines, and the lines
shown are unchanged.

```
rhel9-20261104-222606/
rhel9-20261104-222606/Containerfile
rhel9-20261104-222606/README.md
rhel9-20261104-222606/audit-report.html
rhel9-20261104-222606/audit-report.md
rhel9-20261104-222606/config/
...
rhel9-20261104-222606/config/etc/nsswitch.conf.bak
...
rhel9-20261104-222606/drop-ins/
...
rhel9-20261104-222606/inspection-snapshot.json
rhel9-20261104-222606/kickstart-suggestion.ks
rhel9-20261104-222606/language-packages/
...
rhel9-20261104-222606/quadlet/
...
rhel9-20261104-222606/secrets-review.md
...
```

Key files:

| File | What it is |
|------|------------|
| `Containerfile` | A draft image build definition ready for `podman build` |
| `audit-report.md` | Human-readable summary of everything inspectah found |
| `audit-report.html` | HTML audit report, same data in a visual format |
| `secrets-review.md` | Any redacted sensitive content flagged for your review |
| `inspection-snapshot.json` | Machine-readable snapshot that the refine UI reads |
| `config/` | Modified config files, ready to COPY into the image |

For a complete description of every artifact, see
[Output Artifacts](../reference/output-artifacts.md).

## Step 3: Read the audit report

Open `audit-report.md` to understand what inspectah found. The report
groups findings by section. Here is what it says for this host:

**Packages:** the base image `registry.redhat.io/rhel9/rhel-bootc:9.8`
ships 457 packages, and the host has 584 installed. 182 packages on the
host are not in the base image; the report lists them under Added
Packages. Most are dependencies of the 25 top-level packages that refine lists
for you to decide on. One of
the 25, `epel-release`, is listed separately as a repo-enabling package.
14 shared packages carry a different version in the base image, and in
every case the base image is newer (the kernel, `grub2`, `tzdata`, and
others).

**Configs:** 47 unowned config files are listed, meaning no RPM ships
them: NetworkManager and firewalld settings, audit rules, `/etc/myapp/`,
sudoers drop-ins, systemd units and timers, and the like. Eight more are
listed under "Modified RPM-Owned Files": files an installed package ships
that you changed. The scan reported 62 modified configs in total; Step 4
shows how refine sorts all 62.

**Kernel and SELinux:** a Sysctl section that lists each key the host's
sysctl files set, with its running value and the file and line that set
it, and any key whose running value differs from the files. SELinux is in
enforcing mode, with one custom file context rule that labels `/srv/www`
as `httpd_sys_content_t`.

**Services:** `httpd` and `nginx` are enabled, and `bluetooth` and
`kdump` are masked. The report flags three unit files in
`/etc/systemd/system/` (`kdump`, `bluetooth`, `sshd`) as advisories,
because they fully shadow the vendor units and base image updates to
those units would be ignored.

**Users:** three accounts: the one you log in with, `appuser` (both
interactive, with sudo and an SSH key), and `dbuser` (non-interactive).

**Non-RPM software:** 18 items, among them 13 ELF binaries, two Python
virtual environments, npm packages, and a git repository.

**Redactions:** 19 findings; `secrets-review.md` lists them and says what
was done about each.

The audit report tells you the *what*. The refine UI is where you
decide *what to do about it*.

## Step 4: Open the refine UI

Run refine on your workstation, not on the scanned host. Refine needs
nothing from the scanned host: it works from the tarball, plus any RPMs
you upload in the browser. Copy the scan tarball to your workstation,
then start the refine server. The `scp` line is illustrative: replace
`user@host` with your own login and host.

```bash
scp user@host:rhel9-20261104-222606.tar.gz .
inspectah refine rhel9-20261104-222606.tar.gz
```

You will see these three lines, all printed to standard error:

```
Loading snapshot...
Starting refine server on http://127.0.0.1:8642
Press Ctrl-C to stop.
```

Your browser opens automatically. If it does not, navigate to
`http://127.0.0.1:8642`.

Running refine on the scanned host and forwarding the port is possible
but not recommended: `ssh -L 8642:127.0.0.1:8642 user@host`. Use
`127.0.0.1` in the forward, not `localhost`, which can resolve to `::1`
where refine does not listen. Refine has no per-session authentication
yet, so on a shared host other local users can reach its port while it
runs. Use the forward only on a host where you are the only user.

On Windows, run the Linux binary inside WSL2 and open the printed URL in
your Windows browser. This should work but has not been tested yet; if
the browser does not open automatically, paste the URL refine prints.

The refine UI groups findings into seven sections: Packages, System
Configuration, Services & Scheduling, Users & Identity, Network, Storage,
and Software & Files. Network and Storage have nothing to decide.

Each item has a bucket and a disposition:

- The **bucket** (Baseline, Site, or Investigate) says how much attention
  the item needs. Packages and config files get one.
- The **disposition** (Decided, Locked, or Informational) says whether you
  can decide it. Only Decided items have an include/exclude toggle.
  Locked and Informational items are listed with an explanation and no
  toggle; refine refuses a change to one.

For this host, the 25 packages are 24 Site packages and one Investigate
package (`epel-release`, which has no repository source). All 25 are
Decided. Of the 62 configs, 57 are Decided and 5 are not: 2
Informational with an advisory (`/etc/init.d/legacy-app`, a SysV init script that needs a
`.service` unit in image mode, and `/etc/mydb/config.yaml`, a symlink that
crosses from `/etc` into `/var`) and 3 Informational with no advisory (two `httpd.service.d`
drop-ins and the `sshd.service` unit file, which the export carries
through the service drop-ins). The sysctl files under `/etc/sysctl.d/`
are ordinary Decided configs. Eight of the Decided configs
are RPM-owned files you modified; Step 5 covers them.

See [Triage Classification](../reference/triage-classification.md) for
how each bucket is assigned.

## Step 5: Make triage decisions

Work through the sections and decide what belongs in your image. These
are the decisions made on this host. Everything not mentioned stayed at
its default.

### Packages: keep what you need, drop what was incidental

- **Keep:** `httpd` and `nginx`, which define the workload, plus the
  other Site packages such as `git`, `rsync`, and `tuned`. They become
  `dnf install` lines in the Containerfile.
- **Exclude:** `strace`, `tcpdump`, and `tmux`. These are debugging tools
  from past troubleshooting and do not belong in a production image.
  Toggle each to excluded.
- **From EPEL, keep only `htop`.** Four packages come from EPEL: `bat`,
  `fd-find`, `htop`, and `the_silver_searcher`. The EPEL switch under
  Repositories is on, and its label counts these four and the
  dependencies `dnf` installs with them. Leave it on, because `htop`
  installs from EPEL, and toggle `bat`, `fd-find`, and
  `the_silver_searcher` to excluded. The label now starts "1 of 4
  packages".

Turning the EPEL switch off instead would also leave its `.repo` file and
key out of the image. If you then took `htop` back, the Containerfile
would have a `# FIXME:` in place of its install, because nothing in the
image would say where to get it.

`epel-release` is the one Investigate item. It is excluded by default and
this tutorial leaves it that way. The EPEL `.repo` files still ship in
the image because the EPEL switch is on, which is how `htop` installs.

### Configs: drop what is stale

- **Exclude:** `/etc/nsswitch.conf.bak`, a stale backup file.
- **Check the RPM-modified configs.** RPM-owned files you modified are
  included by default, in the scan tarball and in refine, where they are
  Site items. On this host that is eight files:
  `chrony.conf`, `crontab`, `httpd/conf/httpd.conf`, `krb5.conf`,
  `nginx/nginx.conf`, `rhsm/rhsm.conf`, `security/faillock.conf`, and
  `ssh/sshd_config`, which carries the changed `Port 2222`. `rpm -Va`
  reports that a file changed, not who changed it: `rhsm/rhsm.conf` and
  `security/faillock.conf` are often rewritten by subscription-manager
  and authselect rather than by hand. This tutorial keeps all eight.
  Exclude any you do not want in the image.
- **Nothing to decide:** `/etc/init.d/legacy-app` (informational, with an advisory) has no
  toggle. The advisory is work you do outside refine: write a systemd
  unit for the init script.
- **Keep the sysctl files.** `/etc/sysctl.d/thp.conf` and the other
  sysctl files are included, and each is copied into the image as it is.
  The System Tuning section explains what they set and whether any key
  runs at a different value on the host; it has nothing to decide.

After these decisions the stats bar shows 18 packages included and 7
excluded, and `Configs: 56 included / 1 excluded / 5 informational`. The 5
counts every config you cannot toggle: the 2 with an advisory and the 3 without.

The goal is not to migrate everything. The goal is to migrate what
defines this workload and leave behind what was incidental to the
host's lifetime.

## Step 6: Export refined results

Use the **Export** button in the toolbar, then **Export** again in the
dialog. The browser downloads a tarball that reflects your decisions.
Nothing in the scan tarball from Step 1 changes: your decisions live only
in this export.

The browser saves the export as `inspectah-rhel9-refined.tar.gz`, named
for the scanned host, in its
download directory (often `~/Downloads`) on the machine that runs the
browser, which is your workstation. Copy the file to the host where you
will build, for example with `scp`.

The export holds the scan tarball's tree, with your decisions applied,
apart from `README.md`, `audit-report.html` and `kickstart-suggestion.ks`,
which only the scan writes. It unpacks into a single directory named
`inspectah-<hostname>-refined/`.

When you are done, stop the refine server with Ctrl-C in the terminal.

## Step 7: Build the image

Build the export, not the scan tarball. The scan tarball from Step 1
still describes the host as it was found, so building it would ignore
every decision from Step 5. From the directory that holds `inspectah-rhel9-refined.tar.gz`:

```bash
inspectah build inspectah-rhel9-refined.tar.gz --tag rhel9-refined:v1
```

This extracts the export and runs `podman build` for you. The build ran
as a regular user. Each Containerfile step prints as it runs; this
excerpt keeps the first step, the last step, and the summary:

```
STEP 1/29: FROM registry.redhat.io/rhel9/rhel-bootc:9.8
...
STEP 29/29: RUN bootc container lint
...
Checks passed: 11
Checks skipped: 1
Warnings: 2
...
✓ Build succeeded: rhel9-refined:v1
  Digest: sha256:847a9fc951113875767df1f2d9f8e040f40755bde869fc6e1a140552b491643d
```

The build finished with 29 of 29 steps. `bootc container lint` passed 11
checks, skipped 1, and raised 2 warnings, which do not fail the build.

### Check the result

Run `rpm -q` inside the image for the packages you excluded and the ones
you kept:

```bash
podman run --rm localhost/rhel9-refined:v1 rpm -q strace tmux tcpdump htop bat httpd
```

```
package strace is not installed
package tmux is not installed
package tcpdump is not installed
htop-3.3.0-1.el9.aarch64
package bat is not installed
httpd-2.4.62-13.el9_8.9.aarch64
```

`rpm -q` exits with a non-zero status when any package is missing, so
expect one here. `strace`, `tmux`, `tcpdump`, and `bat` are gone, and
`htop` and `httpd` are installed. The package decisions from Step 5
reached the image.

The config exclusion is different. `/etc/nsswitch.conf.bak` is not in the
export's `config/` tree, so your copy did not travel. But the base image
itself ships a file at that path, so you will still find one in the built
image. The exclusion kept the host's copy out; it cannot remove the
base image's.

### Read the Containerfile

To see what the build used, extract the export and read its
Containerfile:

```bash
tar xzf inspectah-rhel9-refined.tar.gz
cat inspectah-rhel9-refined/Containerfile
```

The Containerfile is long, so this excerpt keeps the base image, the
package list, the service steps, and the config copy. Each `...` stands for
omitted lines; the lines shown are unchanged. It was recorded with an
earlier release, whose export also enabled `sshd.service` and wrote the
unit commands in a different place and form; Services below says what
differs now.

```dockerfile
FROM registry.redhat.io/rhel9/rhel-bootc:9.8
...
# === Packages (18) ===
RUN dnf install -y \
    at \
    git \
    htop \
    httpd \
    info \
    langpacks-en \
    man-pages \
    nginx \
    nmap-ncat \
    nodejs \
    python3-pip \
    rsync \
    sssd \
    tree \
    tuned \
    unzip \
    vim-enhanced \
    wget \
    && dnf clean all \
    && rm -rf \
        /var/cache/dnf \
        /var/lib/dnf/history* \
        /var/lib/rhsm \
        /var/log/dnf* \
        /var/log/hawkey.log \
        /var/log/rhsm
...
# === Service Enablement ===
RUN systemctl enable \
    httpd.service \
    NetworkManager-wait-online.service \
    nginx.service \
    sshd.service
RUN systemctl mask \
    bluetooth.service \
    kdump.service
...
# === Configuration Files ===
# 56 config file(s) captured

COPY config/etc/ /etc/
```

Compare it with the Containerfile inside the scan tarball from Step 1:

- Packages: the scan tarball's Containerfile installs 24 packages. The
  export installs 18: the 24, less the six that dropped (`strace`,
  `tcpdump`, `tmux`, `bat`, `fd-find`, and `the_silver_searcher`).
- Configs: the scan tarball's Containerfile captures 57 config files. The
  export captures 56: the 57, less `/etc/nsswitch.conf.bak`.
- Repositories: `epel-release` is repo-less on this host, so the scan
  excludes it by default and neither Containerfile installs it unless you
  include it in refine. The EPEL repo files ship in both, because the EPEL
  switch stayed on.
- Services: the export enables and masks the same units as the scan
  tarball's Containerfile. The recorded excerpt above also enables
  `sshd.service`, because refine used to add an enable for a unit file
  that fully shadows the vendor unit, although you did not decide it.
  It no longer does. The export still copies the `sshd.service` unit file.
  The current export also writes these commands differently from the
  recorded excerpt: under the header `# === Systemd Unit State ===`
  instead of `# === Service Enablement ===`, after the
  `COPY config/etc/ /etc/` line instead of before it, so each command
  runs after the files it names are in place, and as one `RUN` that joins
  the commands with `&&`, with each unit of a verb that has more than one
  on its own line (`httpd.service \`).

The rest of the Containerfile covers the Python virtual environments, the npm application, the three
Quadlet units, the Compose file as a reference, the
tuned profile, and the SELinux file context and port rules.

You can also build manually with `podman build`. See
[How to Build a bootc Image](../how-to/build-bootc-image.md) for full
details on RHEL entitlement handling, cross-architecture builds, and
pushing to a registry.

## What you accomplished

You started with a running host and ended with a bootc container image
that captures only what matters: the packages, configs, and services that
define your workload. Everything the base image already provides was
subtracted automatically. The incidental packages you excluded in refine
are not in the image, because you built the export rather than the scan
tarball.

## What's next

- **Refine further**: review the
  [How to Review and Refine](../how-to/review-and-refine.md) guide for
  advanced triage techniques.
- **Roll up multiple hosts**: if you have multiple hosts to migrate, scan
  them all and aggregate the results to find common patterns. See
  [How to Aggregate Multiple Hosts](../how-to/aggregation.md).
- **Subtract a baseline**: learn how baseline subtraction works and
  how to use custom base images. See
  [How to Subtract a Baseline](../how-to/baseline-subtraction.md).
- **Explore the CLI**: see all available commands and flags in the
  [CLI Reference](../reference/cli.md).
