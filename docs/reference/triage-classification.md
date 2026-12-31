---
title: Triage Classification
parent: Reference
nav_order: 2
---

# Triage Classification

inspectah sorts findings along two independent axes.

- A **triage bucket** (Baseline, Site, or Investigate) signals how much human
  attention an item needs. Packages, configuration files, services and service
  drop-ins, Quadlet units, Flatpaks, and the tuned profile get a bucket.
  Sysctl files are configuration files and are triaged as such. For
  packages and configuration files the bucket also sets the default
  inclusion in the generated Containerfile.
- A **disposition** (Decided, Locked, or Informational) says whether the user
  can decide the finding at all. Every finding carries one. See
  [Finding dispositions](#finding-dispositions).

Bucket classification works differently depending on whether you scanned a
single host or merged multiple hosts into an aggregate snapshot.

{% raw %}
<div class="diagram-embed" style="margin: 2em 0;">
  <iframe id="diagram-triage-decision-tree"
          src="../diagrams/triage-decision-tree.html"
          title="Triage Decision Tree, interactive preview"
          width="100%" height="450" frameborder="0"
          loading="lazy" tabindex="0"></iframe>
  <div style="margin-top: 0.5em;">
    <button id="btn-diagram-triage-decision-tree"
            onclick="(function(btn){
      var iframe = document.getElementById('diagram-triage-decision-tree');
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
            aria-label="Open Triage Decision Tree in fullscreen">
      Open interactive diagram
    </button>
  </div>
  <p><em>How inspectah classifies each item into Baseline, Site, or Investigate, and how aggregate prevalence layers on top. Click "Open interactive diagram" for zoom, pan, and click-to-expand detail.</em></p>
</div>
{% endraw %}

---

## Single-host classifications

When inspectah scans one host, every item receives one of three buckets:

| Bucket | Meaning | Default action |
|---|---|---|
| **Baseline** | Already present in the base image. No migration action needed. | Excluded from Containerfile |
| **Site** | User-installed, user-configured, or otherwise intentionally changed. This is your customization. | Included in Containerfile |
| **Investigate** | Unclear origin or ambiguous state. Needs human review before deciding. | Varies: packages excluded by default, config files included (flagged) |

### How each bucket is assigned

**Baseline** items matched one of these conditions:

- Package name appears in the base image manifest (`PackageBaselineMatch`)
- Package installed by Anaconda that is platform plumbing, which is also locked (`PackagePlatformPlumbing`), or installer default with no active service or modified configuration (`PackageInstallerDefault`)
- Config file content is identical to the RPM-shipped default (`ConfigDefault`, `ConfigBaselineMatch`)

Services and tuned profiles are never classified Baseline on
a single host, because no baseline data exists for them.

**Site** items show intentional customization:

- Package was added by the user and has a known repository source (`PackageUserAdded`)
- Package version was upgraded from the base image version (`PackageVersionChanged` with upgrade direction)
- Config file was modified from the RPM default (`ConfigModified`)
- Config file is unowned: not shipped by any RPM (`ConfigUnowned`)
- Config file is orphaned: its owning RPM was removed (`ConfigOrphaned`)
- Service was changed to a non-default state (`ServiceNonDefaultState`)
- Service has a drop-in override (`ServiceDropInPresent`)
- Quadlet container unit deployed by the user (`QuadletUserDeployed`)
- Flatpak with a remote and branch, provisioned at first boot (`FlatpakProvisionedOnFirstBoot`)
- Tuned profile is non-default (`TunedNonDefaultProfile`) or custom (`TunedCustomProfile`)
- Anaconda-installed package promoted by an enabled service plus a modified config, or by a modified config in a short list of packages (`PackageInstallerPromotedService`, `PackageInstallerPromotedConfig`)
- Package from the command line whose files are all captured as config files (`PackageConfigCaptured`), which is Site but excluded by default

**Investigate** items need human judgment:

- Package has no known repository source (`PackageNoRepoSource`)
- Package was locally installed from an RPM file (`PackageLocalInstall`)
- Package version was downgraded (`PackageVersionChanged` with downgrade direction)
- Package has an empty or `@commandline` source repository (`PackageNoRepoSource`)
- Anaconda-installed package that may reflect user intent (`PackageInstallerAmbiguous`), or whose evidence was degraded (`PackageInstallerEvidenceUnavailable`)
- Service has no owning package (`ServiceUnknownOrigin`)
- Flatpak has incomplete provenance data (`FlatpakIncompleteProvenance`)
- Tuned is active but the `tuned` package is not in the package list (`TunedUnusualState`)
- Config file with an unresolved redaction hint

### Annotations

Items may carry additional annotations alongside their bucket:

| Annotation | Meaning |
|---|---|
| `SensitivePath` | Item lives in a security-sensitive directory (e.g., `/etc/ssh/`, `/etc/pki/`) |
| `FirstBootProvisioned` | Item was provisioned during first boot (e.g., Flatpak from a manifest) |
| `RequiresProjectedPackage` | Config file belongs to a package that must also be included |

Annotations do not change the bucket. They add context for review.

---

## Aggregate classifications

When you merge multiple host snapshots into an aggregate, items receive an
aggregate bucket instead. Aggregate classification layers **prevalence** (how many
hosts have this item) on top of the single-host classification. The prevalence
gate is applied to packages and configuration files: one that is not present on
every host defaults to excluded.

| Bucket | Meaning | Prevalence | Default action |
|---|---|---|---|
| **Universal** | Present on all hosts, with no known difference. | count = total | Keeps its single-host default (the prevalence gate does not apply) |
| **Partial** | Present on some hosts, absent on others, with no known difference. Often role-specific. | count >= half of total | Excluded from Containerfile (prevalence gate) |
| **Divergent** | Present on fewer than half the hosts, or on more of them but not all, in more than one version. | count < total, and zone is Divergent | Excluded from Containerfile (prevalence gate) |
| **Investigate** | Present on all hosts in more than one version. Needs a choice. | count = total, and zone is Divergent | Keeps its single-host default (the prevalence gate does not apply) |

### Prevalence zones

Aggregate classification is built on **prevalence zones**, which are computed
from the ratio of hosts that have an item to the total host count, and from
whether those hosts hold the same thing:

| Zone | Condition | Maps to aggregate bucket |
|---|---|---|
| **Divergent** | hosts hold more than one version or state, or count * 2 < total (present on fewer than half) | Divergent, or Investigate when count = total |
| **Consensus** | count = total (present on every host) | Universal |
| **NearConsensus** | count * 2 >= total (present on at least half) | Partial |

The first row that applies decides. A package goes by its host count alone,
whatever versions the hosts have, so one that every host has is Universal.

A zone, a bucket and a group are three things. The zone says how widely the
hosts have an item and whether they are known to differ. The bucket is read
from the zone, and the filters and counts use it. The group is where refine
shows the row: one for each zone, on an aggregate of three or more hosts. A
file whose owner or mode differs between hosts, and nothing else, is shown in
the first group and keeps the bucket of its host count. See
[Work with aggregate data](../how-to/review-and-refine.md#work-with-aggregate-data)
for the groups, and
[Prevalence zones](../explanation/aggregate-consensus.md#prevalence-zones) for
what is compared and the notes on rows that cannot be compared in full.

### Aggregate-to-single-host mapping

For filtering and counting, aggregate buckets map back to single-host equivalents:

| Aggregate bucket | Single-host equivalent |
|---|---|
| Universal | Baseline |
| Partial | Site |
| Divergent | Investigate |
| Investigate | Investigate |

This mapping is used when the UI needs to show aggregate counts across both
single-host and aggregate views.

---

## The Partial vs. Divergent distinction

This is the most important distinction in aggregate classification. Both describe
items that not every host has, but they mean different things:

| | Partial | Divergent |
|---|---|---|
| **What varies** | **Presence**: the item exists on some hosts but not others | **Presence**: the item exists on fewer than half the hosts. Or **content**: the hosts that have it hold more than one version |
| **Prevalence** | At least half the aggregate has it | Fewer than half the aggregate has it, or any number short of all when the versions differ |
| **Typical cause** | Role-based deployment (web servers vs. database servers) | One-off installation, test host, legacy outlier, or a file edited host by host |
| **Default action** | Excluded from Containerfile | Excluded from Containerfile |

### Examples

**Partial: httpd on web servers.**
You have 10 hosts. 6 are web servers with `httpd` installed, 4 are database
servers without it. httpd appears on 6/10 hosts (NearConsensus zone), so it
gets the **Partial** bucket. It is excluded from the Containerfile by default
(not universal), but you can manually include it if this represents a
legitimate role-based package that should be in the target image.

**Divergent: debugging tool on one host.**
You have 10 hosts. 1 host has `strace` installed for a debugging session that
was never cleaned up. strace appears on 1/10 hosts (Divergent zone), so it
gets the **Divergent** bucket. It is excluded from the Containerfile because
it is not part of the standard deployment.

**Divergent: sshd_config with different AllowUsers.**
You have 10 hosts. 7 have a modified `/etc/ssh/sshd_config`, with an
`AllowUsers` line that is not the same on all of them. The hosts hold more
than one version (Divergent zone) and three have none, so it gets
**Divergent**. In aggregate mode, the refine UI lets you pick which variant of
the file to include. If all 10 hosts had one, it would get **Investigate**.

**Divergent: custom repo on a test host.**
You have 10 hosts. 2 have an EPEL repository configured. The repo config
appears on 2/10 hosts (Divergent zone), so it gets **Divergent**. It is
excluded by default but you can manually include it if you want EPEL in your
target image.

---

## Section types

Triage classification applies to these inspected sections. Item types that are
not listed have no triage bucket.

| Section | Item type | Common Baseline reasons | Common Site reasons |
|---|---|---|---|
| Packages | RPM packages | In base image manifest | User-added, version upgraded |
| Config Files | Files under `/etc/` | RPM default, baseline match | Modified, unowned, orphaned |
| Systemd units (the fleet view calls it Services) | systemd units and drop-ins | (none, no baseline data) | Non-default state, drop-in present |
| Containers | Quadlet units, Flatpaks | (none) | User-deployed, provisioned at first boot |
| Kernel/Boot | tuned profile | (none, no baseline data) | Non-default or custom tuned profile |

In the single-host refine view, the Systemd units section shows no triage
badge for the non-default-state reason. Other reasons, such as Unknown
Origin, show as in any section. The fleet view's
Services section is unchanged.

Loaded kernel modules, network findings, and the other reference sections
carry a disposition but no bucket. Scheduled tasks and non-RPM software have no
bucket either; their default comes from the item type (a language environment
below high confidence defaults to excluded).

---

## Finding dispositions

Every finding in the snapshot carries a `disposition`. It replaced the
`include: bool` flag that item types used to carry. The disposition answers a
different question from the bucket: not "how much attention does this need"
but "can the user decide it, and if not, why not".

| Disposition | In the snapshot | In the refine UI | In the export |
|---|---|---|---|
| **Decided** | `"kind": "decided"` with `include`, an optional `reason` and `edited` | The row has an include control. `reason` is why the default is what it is, when a rule set it. `edited` is set once an operator changed the row. | Included findings reach the Containerfile and the config tree. Excluded ones do not. |
| **Locked** | `"kind": "locked"` with a `reason` | The row shows a lock badge with the reason. No control. The stats bar counts it as excluded. | The item is on the host and never ships. |
| **Informational** | `"kind": "informational"` with an optional `advisory` | The row shows an "Informational" badge, or a badge naming the row that owns the decision, and its advisory when it has one. No control. The stats bar counts it as "N informational", omitted at zero. | Shown for reference only. A configuration-file advisory (modernization, cross-tree symlink) is not copied into the image. Listed under "Advisories" in the audit report. |

The field is named `disposition` on every item type, and `tuned_disposition` on
the kernel and boot section. No type carries a bare `include` flag, a `locked`
flag, an `attention_reason` or a `shadow_rationale`: the include state lives
inside the Decided variant, and a lock and its reason are the Locked variant.
Reasons and advisories are wire keys with typed fields. The snapshot holds no
sentence for them (a stored advisory's `rationale` is the one exception); the
refine UI and the reports read each key's label and sentence from one catalog.

The refine session refuses a request to change a locked or informational row.
The server answers HTTP 422 with a JSON body whose `error` field names the
reason:

- `row_locked`, with the row's `item_id`, for a locked row
- `advisory finding is not toggleable: <path>` and
  `inventory finding is not toggleable: <target>`, for an informational row

The same status code carries the refusal of a group or repository operation
that would change nothing (`nothing to change: <target>`).

Aggregate merging leaves Informational findings as they are. Only
Decided findings have their include flag changed.

### What is an advisory

An advisory is a message about a finding. An informational row stores one in
its `advisory`, with a `rationale`, when the user cannot act on the finding
through include and exclude. A row that has a decision can also list advisories
that the refine UI computes from the row's own facts, such as "Full shadow";
these are not stored in the snapshot and do not change the decision. Four
stored advisory types exist, in the `advisory_type` field:

| Type | What triggers it |
|---|---|
| `cross_tree_symlink` | An unowned symlink under `/etc` that is broken, or that resolves under `/var` or `/usr`, unless it is a known system link (for example `/etc/localtime`, `/etc/alternatives/`, the crypto policy back-ends, `/etc/resolv.conf`). Appears as a Configuration Files row. |
| `modernization` | A legacy artifact with a modern replacement: a SysVinit script in `/etc/init.d` with no systemd unit of the same name, or any file in `/etc/xinetd.d`. Appears as a Configuration Files row. |
| `content_not_captured` | A config file the scan found but could not read: over 256 KiB, permission denied, or not text. The entry has no content, so neither the scan nor refine copies it into the image, and the rationale says why. A file that also matches a `modernization` pattern stays `content_not_captured`, and its rationale gives both reasons. In an aggregate, a host that could not read the file is its own entry and does not count toward any other host's copy. Add the file by hand if the image needs it. Appears as a Configuration Files row. |
| `user_unit_enablement` | A link in `/etc/systemd/user/<unit>.wants/` or `.requires/` to an administrator's user unit file in `/etc/systemd/user/`, as `systemctl --global enable` makes it. The link is not copied: when the unit file's row is included, the Containerfile runs `systemctl --global enable` for the unit after the configuration files are copied. A link to a vendor user unit is not recorded. Appears as a Configuration Files row. |

Two related reports are not advisory dispositions:

- **Full unit shadows.** A unit file in `/etc/systemd/system/` that replaces the
  vendor unit in `/usr/lib/systemd/system/` is collected as a Service Drop-ins
  entry, included by default: base image updates to that unit do not take
  effect. It is detected even when the unit's state matches its preset. A
  shadowed unit at its preset has no unit row, and refine does not add one:
  the shadow's own row is the decision. In refine the full shadow is a
  drop-in row with that explanation beneath it. The HTML report shows it with
  the carried unit files, and both reports list it under Advisories as "Full
  shadow", saying whether the image carries it.
- **The ifcfg note.** When a network connection was collected from
  `/etc/sysconfig/network-scripts/`, the Network section shows a deprecation
  banner: RHEL 9 and later use NetworkManager keyfiles, and ifcfg support is
  removed in RHEL 10. It is a note on the section. The connection rows
  themselves are informational.

### What is informational

Informational findings are displayed for review and never decided. These item
types default to Informational:

- NetworkManager connections
- Firewall zones and firewall direct rules
- Loaded kernel modules
- `/etc/fstab` entries

Nothing renders a firewall zone or a loaded module into the image. The files
that configure module loading (`/etc/modules-load.d/`, `/etc/modprobe.d/`) are
ordinary Configuration Files entries.

A **Configuration Files** row can also become Informational when another section
carries the same file. This keeps one decision per file. The row shows the
owner instead of a control:

| Badge | When | Where the decision lives |
|---|---|---|
| Controlled in Systemd units | The file's path is also a Service Drop-ins entry (a `<unit>.d/*.conf` drop-in for a unit of any kind, or a full unit shadow). | In single-host refine, the explanation reads "The Systemd units row for this same path carries the file into the image. Decide it there." The row is the drop-in's row in the Systemd units section. |

The badge links to the owning row. An advisory entry is never converted this
way, so the warning is not lost.

A sysctl file is not converted either. The sysctl panel under System Tuning
explains what the files set but holds no decision, so each `/etc` sysctl
file keeps its own Configuration Files row and control.

---

## Include/exclude and the Containerfile

### Include defaults by bucket

Only Decided findings have an include default. Locked and Informational
findings pass through classification unchanged. For Decided packages and
configuration files, the bucket sets the starting state:

| Bucket | Effective include | Rationale |
|---|---|---|
| Baseline | No | Excluded by baseline subtraction |
| Site | Yes | User customization to reproduce. A package is included only if it is a leaf package, when leaf data is available. An orphaned config file is excluded. |
| Investigate | Varies by section | Packages: excluded by default. Config files: included. |
| Universal | Per single-host default | Present on every host, so the prevalence gate does not narrow it |
| Partial | No | Excluded by prevalence narrowing |
| Divergent | No | Excluded by prevalence narrowing |

Two sources of exclusion apply on top of the bucket:

1. **Baseline subtraction**: items matching the base image are excluded during
   the scan pipeline.
2. **Aggregate prevalence narrowing**: in aggregate mode, packages and config
   files not present on every host are excluded during the aggregate merge
   pass.

Snapshots written without a `disposition` key read back with a named default:
Decided and included for most item types, Informational for network findings and
loaded modules, and excluded for `tuned_disposition`.

### Defaults the scan writes

The scan writes every single-host default itself, and refine shows what the
scan wrote: it does not decide them again when it opens a snapshot. A scan
tarball and an untouched refine export of the same snapshot therefore agree,
apart from an upload made in refine. These rows are excluded by default, and
each shows its reason:

| Row | Reason shown |
|---|---|
| A package that is not a leaf | Installed with the packages that pulled it in |
| An auto package nothing included needs | Not needed |
| An auto package that owns a unit enabled on the host, when a repo problem would stop the image from installing it | Unit owner held |
| A package installed from no repo | Unknown provenance. Including it asks for confirmation. |
| A package the classifier marks Investigate: a local install, no repo source, or a downgrade. | Needs review, with the cause |
| An anaconda installer-default package | Installer default |
| A configuration file left by a removed package (Orphaned) | Removed package leftover |
| A unit that updates packages in place | Updates packages in place |
| A language environment below high confidence | Low confidence |
| A machine-state file such as `/etc/hostname`, or a repo file or key the repo ownership check rejects | Machine state, or its repo reason |

A package that owns a unit enabled on the host, and an anaconda package
promoted by an enabled service or a modified configuration file, are included
with no reason.

### Locked items

A locked row is `Locked` with a `reason`. The UI shows its include/exclude state
as excluded with no control, and a lock badge names the reason. Reasons in use:

| Reason | Row |
|---|---|
| Incompatible service | A service state row that would enable `dnf-makecache.service`, `dnf-makecache.timer` or `packagekit.service`, which do not work on an image-based host |
| inspectah's own repo | inspectah's own COPR repo file |
| Installer platform | A platform package installed by Anaconda |

Only a row that would enable one of those services is locked. A row that
disables or masks one, and a drop-in for one, is an ordinary row and is carried
by default. Fstab entries are not locked: they are informational, shown for
reference with no decision, and `/etc/fstab` and `/etc/crypttab` are never
configuration files.

Locked items are set by the scan, before refine opens the snapshot. They
represent non-negotiable decisions: items where including them would produce an
invalid or broken Containerfile. Refine refuses every change to a locked item
with `row_locked`, and refuses to open, resume or export a snapshot whose locks
are not the ones the scan writes.

A lock on a config file keeps it out of the image. A locked config file whose
content the scan could not capture stays a `content_not_captured` advisory, in
a refine export too, so an aggregate of such exports never treats its empty
content as the file's.

Users can override any **Decided** item's include/exclude state in the refine
UI, with one condition. A reason that needs a second look (Unknown provenance,
and a machine-state file that names the machine) makes the API refuse an
include, a variant choice, an edit or a discard that changes what the row
ships, with 422 `warn_unacknowledged`, unless the request sets
`acknowledged: true`. The refine UI sets it after its confirmation dialog.
A repository or group switch that includes leaves such rows unchanged and
lists them. The Containerfile is regenerated from the current include states
when exported.

### What "included" means in the Containerfile

The Containerfile action depends on the item type:

| Item type | Containerfile action |
|---|---|
| RPM package | `RUN dnf install -y <names>`, followed by `dnf clean all` |
| Config file | `COPY config/<root>/ /<root>/`, one per top-level directory of the included files (for example `COPY config/etc/ /etc/`) |
| Unit enable/disable/mask | One `RUN` joining `systemctl enable -- unit ...`, `disable` and `mask` with `&&`, each unit single-quoted only when its name needs it (a name holding `\`), in the `Systemd Unit State` section after the configuration `COPY`. A command the export cannot reproduce is an `# Omitted:` line with the reason instead |
| Unit drop-in or full unit shadow | `COPY drop-ins/etc/systemd/system/ /etc/systemd/system/` |
| Administrator's mount, automount or swap unit | No instruction: an advisory comment in the `Systemd Unit State` section. Its unit file is a config file |
| Quadlet unit | `COPY quadlet/ /etc/containers/systemd/` |
| Sysctl file (`/etc/sysctl.conf`, `/etc/sysctl.d/*.conf`) | A config file: carried unchanged by the `COPY config/etc/ /etc/` line |
| Scheduled task: a cron file under `/etc` | No instruction of its own: a description. Its file is a config file |
| Scheduled task: a personal crontab | `COPY config/usr/share/inspectah/crontabs/` and `COPY config/usr/lib/tmpfiles.d/inspectah-crontabs.conf` in the Scheduled Tasks section, or a `# FIXME:` with the reason it is not carried |
| Scheduled task: an existing timer | No instruction of its own: a description. Its file is a config file or a unit drop-in row, and its state a unit row in the `Systemd Unit State` section |

Locked and Informational findings produce no Containerfile line. That includes
firewall zones, NetworkManager connections, and loaded kernel modules: the
Containerfile never runs `firewall-offline-cmd`.

---

## Section promotion

Section promotion is the mechanism by which items that would normally be
invisible (classified as Baseline, or excluded by aggregate intersection) can be
surfaced for review or inclusion.

In the refine UI, users can:
- **Include** a Baseline item to add it to the Containerfile (e.g., pinning
  a specific package version even though it matches the base image)
- **Exclude** a Site or Investigate item to remove it from the Containerfile
  (e.g., dropping a debugging package you do not want in the target image)
- **Select a variant** in aggregate mode when multiple hosts have different
  versions of the same config file. Selecting a different variant does not
  yet change which variant is included, and the export writes the included
  one.

These user decisions override the automatic classification. The triage bucket
itself does not change, only the include/exclude flag is toggled. This
preserves the classification rationale while giving users full control over
the migration output.

When a section contains items that the user promoted (changed from excluded to
included), the export tarball includes the corresponding file roots so the
Containerfile's `COPY` directives have matching source files.
