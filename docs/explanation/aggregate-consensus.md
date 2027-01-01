---
title: Aggregate Consensus
parent: Explanation
nav_order: 4
---

# Aggregate Consensus

Inspecting a single host tells you what that host looks like. Inspecting
multiple hosts tells you something more valuable: what your infrastructure
actually *is*. Aggregate consensus is the mechanism inspectah uses to transform
individual host data into a unified picture of your environment -- separating
the patterns that define your infrastructure from the one-off differences that do not.

## Why consensus matters

Most enterprise Linux environments are not snowflakes. Hosts are deployed from
the same base image, configured by the same automation, and expected to run
the same workloads. When you are planning a migration to image mode, the
question is not "what does host-47 look like?" but "what do all my hosts look
like, and where do they disagree?"

Consensus analysis answers that question directly. It identifies which
artifacts are truly universal across your infrastructure (and therefore belong in your
target image), which appear on most hosts (and probably belong there too), and
which show up on only a handful of machines (and need individual attention).

Without consensus, multi-host migration planning devolves into auditing each host
independently and manually correlating the results. With it, inspectah reduces
fifty hosts to a single prioritized view where the important
differences float to the top.

## From hosts to aggregate: the merge step

Aggregate analysis begins with individual host scans. Each host produces an
inspection snapshot -- a complete inventory of packages, configuration files,
services, containers, kernel parameters, and other system artifacts.

The merge step combines these snapshots into a single aggregate snapshot.
For every item that appears across the hosts, the merge records its
**prevalence**: how many hosts have it, which hosts those are, how many of
them included it and how many of those by an edit in refine, and which hosts
excluded it for each reason. For an item with content versions it records
each version with its own hosts.

The merge records facts and decides nothing. A second step, the fleet pass,
reads those facts and sets each row's default, with the reason when the
default is not "included". The rules it applies are in
[How a fleet decides defaults](#how-a-fleet-decides-defaults). Refine opens
the aggregate as the pass left it and applies only your edits.

## Prevalence zones

Once prevalence data exists, inspectah classifies every item into a
**prevalence zone** based on whether its hosts agree and how widely it appears
across them. The thresholds are simple and deliberate:

| Zone | Condition | Meaning |
|------|-----------|---------|
| **Consensus** | count = total | Item appears on every host |
| **NearConsensus** | count >= half of total | Item appears on at least half the hosts |
| **Divergent** | hosts hold more than one version or state, or count < half of total | Hosts disagree about the item, or fewer than half have it |

A package is the exception: its zone comes from its host count alone, because
a newer version on some hosts usually reflects when they were patched.

The half-of-hosts boundary for NearConsensus is a practical threshold. An item
present on 7 of 10 hosts is probably intentional infrastructure -- it belongs
in most places and is just missing from a few. An item present on 2 of 10
hosts is more likely a role-specific addition or a leftover from manual
configuration.

Refine groups a section's rows by zone when the aggregate has three or more
hosts. With two, it shows one list. The groups are named for what they hold:

| Zone | Group in refine |
|------|-----------------|
| **Divergent** | Versions differ, or on few hosts |
| **NearConsensus** | On at least half the hosts |
| **Consensus** | Same on every host |

The hosts are compared by what their scans recorded: a file by its text after
redaction, a language environment by its packages, and permissions as the
merge settled them (see [Ownership and accounts](#ownership-and-accounts)).
Some rows cannot be compared in full. They still go by their host count, and
a note on the row says what is not known:

| Note on the row | When |
|-----------------|------|
| Redacted values may differ between hosts. | Redaction replaced a value in the item. A `--no-redaction` scan has its values compared, so it gets no note. |
| Not fully compared between hosts. | The scans hold too little to compare: a program that no package owns, a Git checkout, a file the scan left out, a personal crontab it could not read, or a connection or cron file with no configuration file row. |

Only a row that more than one host has, with no known difference, carries a
note. The header of each group says how many of its rows have one.

Some differences leave no trace after the merge, so no note names them:
environments with the same packages but different lock files, and files whose
permissions alone differ.

Zones group rows for review. They do not decide whether a row goes into the
image: a NearConsensus row is excluded by default like any row that is not
on every host.

## Aggregate buckets: consensus meets triage

Prevalence zones feed into inspectah's triage system through **aggregate buckets**,
which extend the single-host triage model (Baseline / Site / Investigate) with
multi-host categories. Packages and configuration files have a bucket, which
filtering and counting use. It is not the group a row is shown in:

| Aggregate Bucket | Source Zone | Triage Equivalent | What it means |
|------------------|-------------|-------------------|---------------|
| **Universal** | Consensus | Baseline | Present on all hosts, with no known difference. Part of your infrastructure's shared identity. |
| **Partial** | NearConsensus | Site | Present on at least half the hosts, with no known difference. Likely intentional, possibly inconsistently deployed. |
| **Divergent** | Divergent, not on every host | Investigate | Present on a minority of hosts, or on more of them in different versions. Role-specific, accidental, or leftover. |
| **Investigate** | Divergent, on every host | Investigate | A configuration file every host has, in more than one version. You choose which one ships. |

The mapping from aggregate buckets back to single-host triage equivalents means
the same filtering and prioritization logic works in both modes. A Divergent
item routes to the Investigate bucket, just as a suspicious single-host item
would. A Universal item routes to Baseline -- already accounted for, no action
needed.

{% raw %}
<div class="diagram-embed" style="margin: 2em 0;">
  <iframe id="diagram-aggregate-topology"
          src="../diagrams/aggregate-topology.html"
          title="Aggregate Topology: interactive preview"
          width="100%" height="450" frameborder="0"
          loading="lazy" tabindex="0"></iframe>
  <div style="margin-top: 0.5em;">
    <button id="btn-diagram-aggregate-topology"
            onclick="(function(btn){var iframe=document.getElementById('diagram-aggregate-topology');if(iframe.requestFullscreen){iframe.requestFullscreen();iframe._triggerBtn=btn;document.addEventListener('fullscreenchange',function handler(){if(!document.fullscreenElement){document.removeEventListener('fullscreenchange',handler);if(iframe._triggerBtn){iframe._triggerBtn.focus();iframe._triggerBtn=null;}}});}else{window.open(iframe.src,'_blank');}})(this)"
            aria-label="Open aggregate topology diagram in fullscreen">
      Open interactive diagram
    </button>
  </div>
  <p><em>The aggregate topology diagram shows how individual host scans combine through aggregation into multi-host analysis.</em></p>
</div>
{% endraw %}

## Config differences are the real signal

Package consensus is important, but in practice most hosts in a managed infrastructure
have similar package sets. The packages were installed from the same base image
and the same Ansible playbooks. Where hosts genuinely diverge is in their
**configuration**.

Consider 10 database servers. They all have PostgreSQL installed
(Universal, Baseline). They all have a `postgresql.conf` -- but 7 hosts have
one version of the file and 3 hosts have a different version. That config
divergence is the real migration signal. It tells you that your infrastructure is not
as uniform as it appears at the package level, and you need to decide which
version goes into your target image.

Inspectah handles this by **tracking versions**. When a config file path
appears with multiple content versions across the hosts, each version gets its
own host count and host list, and one row stands for the path. A version is
identified by the SHA-256 of the content the snapshot stores, after
redaction, so two hosts whose file differs only in a redacted secret hold one
version.

A host whose copy of the file the scan could not read (over 256 KiB,
permission denied, or not text) has the file but holds no version. It does
not count toward any version, it does not stop the row from being on every
host, and the row carries the advisory "Content not read" with the number
of such hosts.

This is why inspectah prioritizes config findings in aggregate mode. An infrastructure where
every host has the same packages but different `/etc/sysctl.conf` values is not
really converged -- and the migration plan needs to account for those
differences.

## How a fleet decides defaults

One rule runs through every section: **a row is included by default only
when every host has it and every host that decided on it included it.** A
host that never decided, because the row is informational there, does not
count against it. A row that fails the rule is excluded and says why, and
one edit in refine includes it. A single host can therefore keep a row out
of the fleet image; the row shows both counts so you can see when that
happened.

### Presence

A host has an item when its scan recorded a row for it, with any content. A
row present on fewer hosts than the fleet is excluded with the reason "Not on
every host" and shows its count, such as 2/3. A config file some hosts
changed and others left as packaged is not on every host, because the
unchanged hosts have no row for it.

### Versions and the winner

Every path with versions has a winner, whatever its presence: the version
the most hosts hold. A tie goes to the lower content hash and the row carries the
advisory "Tied winner"; a winner held by fewer than half the hosts carries
"Minority winner". You can select another version in refine. A selection
keeps the row's include as it was, so selecting a version of an excluded path
leaves it excluded.

On a fleet of three or more hosts, a path every host has where every host
holds a different version is excluded as per-host content: static network
files, host certificates and files holding the host's name all meet this
rule.

The same rules apply to the kinds that have one payload and no version
picker (cron jobs, timers, module streams, version locks, flatpaks, SELinux
port labels): the most common payload wins, and the row says how many hosts
have it.

A personal crontab is the exception, since its jobs would run on every machine
built from the image. It is carried only when every host that has one for the
user has the same text. Otherwise none is, and the Containerfile says why. One
that not every host has is left out by default, like any other row, and the
Containerfile names it under "Personal crontabs not carried".

### Values: the default target and the tuned profile

The default target and the active tuned profile take the value the most
hosts set. In refine the row's switch decides whether the image sets a value
at all, and its radio group chooses which value, among those the hosts set.
Turning the switch off leaves the target image's own default. A stock tuned
profile is excluded by default, with its reason.

### SELinux file-context rules

A file-context rule that hosts set differently is excluded by default, with
the reason "Value differs across hosts", whether or not every host has it.
It does not take the most common value on its own, because a host that
tightened a context should not be outvoted silently. Including it ships the
most common value, and refine asks first, naming which hosts set which value.

### Packages

A package is named on the install line only when it is explicit
(user-installed) on every host. A package every host has, but that some
installed as a dependency, keeps its row, excluded, with how many hosts
installed it explicitly and the packages that pull it in. A package that
owns a unit enabled on any host is carried, unless the image cannot install
it.

### Units

A unit takes the state the most hosts have. A host whose unit is at its
preset has no state row, so its vote comes from its unit inventory. A tie
goes to enabled, then disabled, then masked. The state row is included when
the unit will exist in the image: its package is installed, or its own unit
file is carried. Only a winning state that enables `dnf-makecache.service`,
`dnf-makecache.timer` or `packagekit.service` is locked.

### Kernel arguments

Arguments merge one by one. Each operator argument every host has is
carried, with its most common value; an argument on only some hosts is left
out, and so is one with a different value on every host of three or more. A
bare flag and an empty assignment (`printk.time` and `printk.time=`) are
different values. In this release refine shows each argument, its values
and hosts and whether it is carried, read-only.

### Machine-state files

A carriable machine-state file, such as `/etc/hostname` or
`syspurpose.json`, keeps each host's version in a fleet. Files the scan
withholds, such as keys and keytabs, still hold no content.

| The file in the fleet | Default |
|---|---|
| Same content on every host that has it | Excluded. Including a file that names the machine asks first, naming the hosts known to share the value, the hosts whose copy could not be read, and the hosts that never held the file. |
| Content differs, and the file names the machine (hostname, iSCSI initiator name, Salt minion id, NVMe host id, IPA `default.conf`) | Locked. Refine shows each host's value read-only. |
| Content differs, and the file is configuration (syspurpose, authselect, `/etc/grub.d/00_tuned`) | Excluded, with its versions. Including it asks first. |

### Unmanaged files

An unmanaged path is offered only where an input tarball holds the bytes of
a version. A path where some hosts ship a copy and others hold a link, a
withheld file or a copy no input holds is excluded, with the reason "Entry
kinds differ"; including it ships the most common offered copy to every
host.

### Ownership and accounts

Each version of a file carries the owner and group most of its own hosts
recorded, and only the mode bits all of them grant. The image takes the
selected version's owner, group and mode, so selecting another version
changes them too. The row says when that version's hosts disagreed on owner
and group ("Ownership differs"), or when a host outside the chosen owner and
group had a narrower mode ("Narrower mode elsewhere").

An account whose id differs between hosts is pinned to its most common id,
the lowest on a tie, and never to an id another account already took. An
account that a directory service answers for on any host is treated as a
directory account and is never created. Under image delivery the
Containerfile creates every account in one phase before the packages, fixed
ids first, so no package scriptlet can take a pinned id. Under provisioning
delivery the installer decides the order. The audit report, the
Containerfile and refine's Users & Groups section list each account whose
ids differ.

### `/etc/hosts`

`/etc/hosts` is ordinary configuration: its versions follow the rules above.
The kickstart no longer lists every host's added lines.

### What the fleet leaves out, said out loud

`inspectah aggregate` and refine's export print a warning that counts the
rows where a host's own version is not in the image, by reason, with the
first few paths. The audit report lists each with its hosts, so a hardened
host in a minority is not dropped silently.

## A fleet tarball is private fleet inventory

A fleet tarball holds every host's hostname, iSCSI initiator name, Salt
minion id and NVMe host ids, each with the hosts that hold it, and its
`aggregate/unmanaged/` store and `repoless-packages/` hold the unmanaged
files and cached RPMs the member scans shipped. Reports, notices, warnings and Containerfile comments name the
path, the file and the hosts, never these values; refine shows them. Store
and share a fleet tarball, and any export of it, as you would an inventory
of those machines.

## Practical implications

### What Universal means for migration

Items classified as Universal across your infrastructure are strong candidates for your
target image definition. If every host has `httpd` installed and configured the
same way, that belongs in the Containerfile. Universal consensus is inspectah's
way of saying "this is part of your infrastructure's identity."

### What Partial means for migration

Partial items are present on most hosts but not all. This often indicates
inconsistent deployment -- something that was supposed to be everywhere but
was missed on a few machines, or a package that is being rolled out gradually.
During migration, these items warrant a decision: should they be in the base
image (and the missing hosts were wrong), or should they be role-specific
layering?

### What Divergent means for migration

Divergent items are ones the hosts hold in different versions, or ones that
only a minority of hosts have. The second kind splits into two categories in
practice:

- **Role-specific additions**: a monitoring agent on the two hosts that serve
  as Prometheus endpoints, a debug package left on a staging server. These are
  legitimate and should be handled through image layering or host-specific
  configuration.

- **Drift and accidents**: a package someone installed by hand three years ago,
  a config file that was modified during an incident and never reverted. These
  are candidates for cleanup -- the migration is an opportunity to not carry
  them forward.

The Divergent classification does not judge which category an item falls into.
It surfaces the items and lets the operator decide.

### Single host analysis

When inspectah analyzes a single host, there is no aggregate consensus to compute.
Every item is trivially "unanimous" and the single-host triage model
(Baseline / Site / Investigate) applies directly. Aggregate consensus activates
with two or more hosts, where prevalence patterns become meaningful.

## How it connects to triage

Aggregate consensus and single-host triage are complementary systems, not
alternatives. Single-host triage classifies items based on their relationship
to the target image (is this package in the base image? is this config at its
default value?). Aggregate consensus classifies items based on their distribution
across hosts (does everyone have this, or just a few machines?).

In aggregate mode, both signals combine. An item might be classified as Site by
single-host triage (it is not in the target image) but Universal by aggregate
consensus (every host has it). That combination -- site-specific but universal
-- is a strong signal that this item belongs in the target image definition,
and the current base image selection may need adjustment.

The opposite combination is equally informative. An item classified as Baseline
by single-host triage but Divergent by aggregate consensus means the base image
includes something that most of the hosts have removed or replaced. That is
worth investigating.

See [Triage Philosophy](triage-philosophy) for the full single-host
classification model that aggregate consensus extends.
