---
title: Aggregation
parent: How-To Guides
nav_order: 2
---

# Aggregation

When migrating multiple hosts, aggregation combines individual scan
snapshots into a unified cross-host view. This lets you see which packages,
configs, and services are common across your infrastructure versus unique to specific
hosts.

{% raw %}
<div class="diagram-embed" style="margin: 2em 0;">
  <iframe id="diagram-aggregate-topology"
          src="../diagrams/aggregate-topology.html"
          title="Aggregate Topology: interactive preview"
          width="100%" height="450" frameborder="0"
          loading="lazy" tabindex="0"></iframe>
  <div style="margin-top: 0.5em;">
    <button id="btn-diagram-aggregate-topology"
            onclick="(function(btn){
      var iframe = document.getElementById('diagram-aggregate-topology');
      if (iframe.requestFullscreen) {
        iframe.requestFullscreen();
        iframe._triggerBtn = btn;
        document.addEventListener('fullscreenchange', function handler() {
          if (!document.fullscreenElement) {
            document.removeEventListener('fullscreenchange', handler);
            if (iframe._triggerBtn) {
              iframe._triggerBtn.focus();
              iframe._triggerBtn = null;
            }
          }
        });
      } else {
        window.open(iframe.src, '_blank');
      }
    })(this)"
            aria-label="Open Aggregate Topology in fullscreen">
      Open interactive diagram
    </button>
  </div>
  <p><em>How aggregation combines individual host scans into a unified cross-host view with prevalence zones. Click "Open interactive diagram" for zoom, pan, and click-to-expand detail.</em></p>
</div>
{% endraw %}

## Prerequisites

- Two or more scan output tarballs (`.tar.gz`) from `inspectah scan` runs on
  different hosts. `aggregate` needs at least two inputs, and every one must
  load.
- Every tarball from the same inspectah release. A tarball from a different
  release does not load: `aggregate` stops with `inputs refused:`, names the
  file, and writes nothing. Re-scan the host with the current release.
- A different hostname on each host. A host with an empty `/etc/hostname`,
  such as a DHCP-named cloud instance, is recorded under its transient name,
  the one `hostname` prints. `aggregate` refuses two scans that share a
  hostname with `duplicate hostname: <name>`. A host with no name at all
  (its transient name is systemd's default, which `hostnamectl` reports as
  a `default` hostname source) still aggregates, listed as
  `<unnamed N, scanned <time>>`. To give it a readable name, run
  `hostnamectl set-hostname` before you scan.
- The same OS major version on every host. `aggregate` refuses a mix, for
  example RHEL 9 and RHEL 10, with `OS major version mismatch`.
- The same architecture on every host. `aggregate` refuses a mix, for example
  x86_64 and aarch64, with `architecture mismatch`. Aggregate each
  architecture on its own.
- All hosts should target the same base image for meaningful comparison

## Scan multiple hosts

Run `inspectah scan` on each host you want to include in the aggregate. Collect
the resulting tarballs in a single directory on your workstation.

```bash
# On each host
sudo inspectah scan -o /tmp/scan-output.tar.gz

# Copy tarballs to your workstation
scp host-a:/tmp/scan-output.tar.gz scans/host-a.tar.gz
scp host-b:/tmp/scan-output.tar.gz scans/host-b.tar.gz
scp host-c:/tmp/scan-output.tar.gz scans/host-c.tar.gz
```

Tarball filenames do not affect analysis. Use whatever naming convention
helps you identify hosts.

## Aggregate the snapshots

Combine the tarballs into a single aggregate snapshot. Pass tarballs directly:

```bash
inspectah aggregate scans/host-a.tar.gz scans/host-b.tar.gz
```

Or point at a directory:

```bash
inspectah aggregate scans/
```

Both forms print the same kind of summary and write the result to the
current directory:

```
$ inspectah aggregate scans/rhel9-20261104-222606.tar.gz scans/rhel9-b-20261104-223850.tar.gz
Aggregate (2 hosts)
Baseline (unanimous): registry.redhat.io/rhel9/rhel-bootc:9.8
Merged: 25 packages, 62 config files, 5 services
Output: aggregate-20261104-233953.tar.gz
```

```
$ inspectah aggregate scans/
Aggregate: scans (2 hosts)
Baseline (unanimous): registry.redhat.io/rhel9/rhel-bootc:9.8
Merged: 25 packages, 62 config files, 5 services
Output: aggregate-scans-20261104-234031.tar.gz
```

With a directory input, the file name is `aggregate-`, then the directory
name, then a timestamp. With tarball arguments there is no name to add, so
the file name is `aggregate-` and the timestamp.

### Output options

Write the aggregate tarball to a specific location:

```bash
inspectah aggregate --output-file aggregate-prod.tar.gz scans/
```

```
Aggregate: scans (2 hosts)
Baseline (unanimous): registry.redhat.io/rhel9/rhel-bootc:9.8
Merged: 25 packages, 62 config files, 5 services
Output: aggregate-prod.tar.gz
```

Or specify an output directory:

```bash
inspectah aggregate --output-dir output/ scans/
```

```
Aggregate: scans (2 hosts)
Baseline (unanimous): registry.redhat.io/rhel9/rhel-bootc:9.8
Merged: 25 packages, 62 config files, 5 services
Output: output/aggregate-scans-20261104-234031.tar.gz
```

To get JSON output instead of a tarball (useful for scripting), use
`--json-only`. The merged snapshot goes to stdout and the warnings stay on
stderr:

```bash
inspectah aggregate --json-only scans/
```

### Choose the target

When the hosts were scanned against different targets, the aggregate takes
the one most of them used and marks the baseline provisional. `--target-image`
picks the target instead. It must be one that at least one host was scanned
against, because the aggregate takes its base facts, such as the base's
packages and accounts, from that host's scan:

```bash
inspectah aggregate --target-image registry.redhat.io/rhel9/rhel-bootc:9.6 scans/
```

```
Aggregate: scans (3 hosts)
Baseline (chosen by the operator): registry.redhat.io/rhel9/rhel-bootc:9.6
Merged: 25 packages, 62 config files, 5 services
Output: aggregate-scans-20261104-234032.tar.gz
```

The reference is compared as `inspectah scan --base-image` writes it, so
`registry.redhat.io/rhel9/rhel-bootc` matches a scan against
`registry.redhat.io/rhel9/rhel-bootc:latest`. The command pulls no image and
compares no packages again. A target that no host was scanned against is
refused:

```
error: aggregate validation failed:
  No host in this fleet was scanned against quay.io/centos-bootc/centos-bootc:stream9, so inspectah has no base facts for it. Choose a target the hosts were scanned against (registry.redhat.io/rhel9/rhel-bootc:9.4 and registry.redhat.io/rhel9/rhel-bootc:9.6), or scan a host again with --base-image quay.io/centos-bootc/centos-bootc:stream9 and aggregate again.
```

To compare the hosts against a different image, re-scan each one with
`--base-image` (see [Baseline Subtraction](baseline-subtraction.md)) and
aggregate the new tarballs.

Every input must record the base image and target it was scanned against.
A tarball from an earlier version of inspectah that records neither stops
the run, and the error names the file. Scan that host again and aggregate
again.

### Sensitive data acknowledgment

When any contributing scan was run with `--preserve` or `--no-redaction`,
the merged output contains sensitive material. The aggregate command refuses to
produce output unless you acknowledge this with `--ack-sensitive`:

```bash
inspectah aggregate --ack-sensitive scans/
```

Without the flag, the aggregate command exits with an error listing which
sensitive data types are present and instructing you to re-run with
`--ack-sensitive`.

When at least one host was scanned with `--no-redaction`, the aggregate's
file name and top directory end in `-UNREDACTED`, as in
`aggregate-scans-20261229-143000Z-UNREDACTED.tar.gz`, its reports open with a
banner, and the command prints a line that says so. A name you give with
`--output-file` is kept as you typed it; only the top directory inside is
marked. When a host was scanned with `--preserve`, the reports open with a
banner naming the kinds of data kept, and the name does not change. An
aggregate made from a marked aggregate is marked too.

When some hosts were scanned with redaction and some without, the aggregate's
`secrets-review.md` keeps the two apart: first what was replaced, then, under
its own heading, the possible secrets left in place on the hosts where
redaction did not run. The list has each file, line and kind once and does not
name the host. The image carries one host's version of a file, so it may not
hold every value listed for that file.

An unmarked aggregate is no promise that it is clean: `--output-file` or a
rename drops the suffix, `--json-only` output has no marker, and redaction
can miss a secret. See
[How an export is marked](customize-output.md#how-an-export-is-marked).

### Subscription merging

When multiple hosts have subscription data, the aggregate command selects the
bundle with the latest certificate expiry date. If expiry dates are
identical, the snapshot with the lexicographically first hostname wins.
Incomplete bundles (missing required components) are excluded from
selection. The winning bundle's `source_hostname` field records where it
came from.

### Verbose and strict modes

Show per-host detail during aggregation:

```bash
inspectah aggregate --verbose scans/
```

```
Aggregate: scans (2 hosts)
Baseline (unanimous): registry.redhat.io/rhel9/rhel-bootc:9.8
Merged: 25 packages, 62 config files, 5 services
Hosts:
  - rhel9
  - rhel9-b
Section coverage:
  config: 2/2 hosts
  containers: 2/2 hosts
  kernel_boot: 2/2 hosts
  network: 2/2 hosts
  non_rpm_software: 2/2 hosts
  rpm: 2/2 hosts
  scheduled_tasks: 2/2 hosts
  selinux: 2/2 hosts
  services: 2/2 hosts
  storage: 2/2 hosts
  users_groups: 2/2 hosts
Output: aggregate-scans-20261104-234033.tar.gz
```

This output was recorded before the snapshot's `services` section was
renamed `units`. The coverage line now reads `units: 2/2 hosts` and
follows `storage`.

Treat warnings (e.g., mismatched image references across hosts) as errors:

```bash
inspectah aggregate --strict scans/
```

With any warning, `--strict` prints each, then an
`error: aborting due to --strict` line, and exits with code 1. The
two scans above, taken 12 minutes apart, raise none. `stale scan dates` is
raised only when the earliest and the latest scan are more than 7 days apart,
so scanning a fleet host by host over a few days raises nothing. A scan whose
recorded timestamp cannot be read is left out of that check and raises
`scan dates could not be read`, naming the host, so `--strict` fails rather
than pass on dates it never compared. The other warnings are a baseline
conflict (hosts scanned against different images), a spread of minor
versions, and a mix of system types.

### Notices after the summary

After the `Output:` line, `inspectah aggregate` prints the same notices
refine's export of the fleet gives: packages not carried, machine-state
files, repository notices, a count by reason of the rows where a host's own
version of a file is not in the image (with the first few paths), and each
account whose ids differ between hosts, with the id the fleet pins. The
audit report in the tarball lists all of them with their hosts.

`aggregate` also reads each input tarball's `unmanaged/` files, from scans
taken with `--include-unmanaged`. A file whose SHA-256 does not match the
hash its scan recorded, or that is not a regular file, is not used, and a
warning names the host, the tarball and the path. `--strict` refuses on
these warnings like any other.

## Refine aggregate data

Open the aggregate tarball in the refine UI to get the cross-host view:

```bash
inspectah refine aggregate-scans-20261104-234031.tar.gz
```

The aggregate tarball loads only in the inspectah release that wrote it, like
any other snapshot. Refine opens it as `aggregate` decided it: the defaults,
their reasons and the selected versions are the ones in the tarball, and
refine changes only what you edit.

For details on using the refine UI, see the
[Review and Refine Findings](review-and-refine.md) guide.

### What the fleet view shows

The sidebar lists the same groups and section names as a single host, such
as Systemd units and Security & Access Control, and leaves out a section the
fleet has nothing in. Each badge on a section where you decide is the server's count for that
section; a reference section has an empty badge with no count.

Each row that offers a decision has its switch. Beside the switch it shows
how many hosts have it, how many included it, and how many of those
included it by an edit in refine, for example "on 3/3, included on 3, 1 by
an edit". A row
that is not included by default shows its reason, such as "Not on every
host" or "Per-host content", and every row lists its advisories, such as
"Tied winner" or "Content not read". A row the server marks read-only has
no switch. To exclude everything in a section at once, use its Actions menu;
see [Change a whole section at once](review-and-refine.md#change-a-whole-section-at-once).

[How a fleet decides defaults](../explanation/aggregate-consensus.md#how-a-fleet-decides-defaults)
gives the rules behind each default.

### Choose a version or a value

A configuration file, drop-in, quadlet, repository file or unmanaged file
whose hosts hold different versions lists each version with its hosts.
Select one to make it the version the export ships, with the owner, group
and mode that version's hosts recorded. A selection does not change the
row's switch: a path that is excluded stays excluded until you include it.

The default target (under Systemd units) and the tuned profile (under
System Tuning) list each value the hosts set. The switch decides whether
the image sets a value; the radio group chooses which one. With the switch
off, the image keeps its own default, and the value you chose applies once
you include the row.

Each kernel argument is a row under System Tuning, after the tuned
profile. Its switch decides whether the argument is written to the kargs.d
file. Select the row to see its values, each written whole as a kernel
command line writes it, such as `hugepages=4 hugepages=1500`, with how
many hosts hold it; Show 40 hosts lists them. Choose one to ship it.

Edit, below the values, opens the editor described in
[Review and refine](review-and-refine.md#review-kernel-arguments): type a
value no host holds, such as `hugepages=4096`, and it is listed last,
labeled "Typed in refine", and selected. Discard typed value returns the
row to the value most hosts hold. A refused value shows its reason below
the field. A value that cannot be written, such as `opt=a"b`, is labeled
"Cannot be written" and cannot be chosen.

### Confirm an include that ships one host's value

Some includes ask first, because the value they ship was not chosen by
every host:

- A machine-state file that names the machine, such as `/etc/hostname`, even
  when every host that has it holds the same value. The confirmation names
  the hosts known to share the value, the hosts whose copy could not be
  read, and the hosts that never held the file.
- A machine-state configuration file whose hosts hold different versions.
- A SELinux file-context rule that hosts set differently. Including it ships
  the most common value, and the confirmation names which hosts set which
  value.
- A package with no repository source, as on a single host.

A machine-state file that names the machine and differs between hosts is
locked. Its row shows each host's value read-only, behind a disclosure.

Turning on a repository or a section group never includes these rows: it
leaves them as they were and lists them.

### Export the fleet

The Export button saves the file under the name the server sends,
`inspectah-<label>-refined.tar.gz`, as for a single host. A direct
`POST /api/tarball` names the file the same way, in its
`Content-Disposition` header. For an aggregate with an unredacted host the name
ends in `-refined-UNREDACTED.tar.gz`. The export stages `unmanaged/` from the aggregate
tarball's payload store, writing only the selected version of each included
path, and carries the store under `aggregate/unmanaged/`, so a re-opened
export can still select another version. It carries the aggregate's
`repoless-packages/` too, so including a repo-less package whose cached RPM
a host's scan held installs it from that file. See
[Output Artifacts](../reference/output-artifacts.md#aggregate-tarball).

## Understand consensus

In the aggregate view, each item shows a host count indicating how many hosts
share that finding. A row is included by default only when every host has it
and every host that decided on it included it. Items unique to one or two
hosts may be host-specific customizations.

For details on how items are classified during triage, see the
[Triage Classification](../reference/triage-classification.md) reference.

## Keep the fleet tarball private

A fleet tarball holds every host's hostname, iSCSI initiator name, Salt
minion id and NVMe host ids, and its `aggregate/unmanaged/` store holds the
unmanaged files the member scans shipped. Reports, warnings and
Containerfile comments name the file and the hosts but never these values.
Treat the aggregate tarball, and every refine export of it, as private
inventory of those machines: store and share it the way you would the hosts'
own records.
