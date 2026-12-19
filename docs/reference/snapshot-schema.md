---
title: Snapshot Schema
parent: Reference
nav_order: 3
---

# Snapshot Schema

The `InspectionSnapshot` is the core data structure produced by `inspectah scan`.
It captures the full state of an RPM-based Linux system relevant to bootc
image-mode migration. The structure has 33 top-level fields, listed in the
tables below. A snapshot loads only in the inspectah release that wrote it:
see [Loading and schema version](#loading-and-schema-version).

**Schema version:** 41
{: .label .label-blue }

**Source:** `crates/core/src/snapshot.rs`
{: .text-grey-dk-000 }

{% raw %}
<div class="diagram-embed" style="margin: 2em 0;">
  <iframe id="diagram-data-flow-snapshot"
          src="../diagrams/data-flow.html"
          title="Data Flow, interactive preview"
          width="100%" height="450" frameborder="0"
          loading="lazy" tabindex="0"></iframe>
  <div style="margin-top: 0.5em;">
    <button id="btn-diagram-data-flow-snapshot"
            onclick="(function(btn){var iframe=document.getElementById('diagram-data-flow-snapshot');if(iframe.requestFullscreen){iframe.requestFullscreen();iframe._triggerBtn=btn;document.addEventListener('fullscreenchange',function handler(){if(!document.fullscreenElement){document.removeEventListener('fullscreenchange',handler);if(iframe._triggerBtn){iframe._triggerBtn.focus();iframe._triggerBtn=null;}}});}else{window.open(iframe.src,'_blank');}})(this)"
            aria-label="Open data flow diagram in fullscreen">
      Open interactive diagram
    </button>
  </div>
  <p><em>The data flow diagram traces snapshot data from host filesystems through inspectors, redaction, and rendering.</em></p>
</div>
{% endraw %}

## Top-level fields

| Field | Type | Description |
|:------|:-----|:------------|
| `schema_version` | `u32` | Schema version number, currently **41**. Checked on load: any other value is rejected. |
| `meta` | `Map<String, Value>` | Free-form metadata written by `scan`: `hostname`, `hostname_source`, `timestamp` (RFC 3339), and `inspectah_version`. `hostname` is the static name from `/etc/hostname`, or when that is empty the transient name from `/proc/sys/kernel/hostname`, and is omitted when neither names the host. `hostname_source` is the file that supplied it, or `none` when no name was found. On an aggregate it holds only `aggregate_source`; each host's keys are in `aggregate_meta.hosts`. |
| `os_release` | `OsRelease?` | Parsed `/etc/os-release` fields (name, version, version ID, ID, ID-like, pretty name, variant ID). |
| `system_type` | `SystemType` | Detected system kind, serialized as `package-mode`, `rpm-ostree`, or `bootc`. Default: `unknown`. |

## Inspector sections

Each section is populated by a dedicated inspector during the scan phase.
All are `Option` types: absent when the inspector did not run or was not applicable.

| Field | Type | Inspector | Description |
|:------|:-----|:----------|:------------|
| `rpm` | `RpmSection?` | `RpmInspector` | Installed packages, version changes, repo files, GPG keys, module streams, leaf/auto classification, and dependency trees: `dep_closures` maps each leaf and each dependency-installed package to the added packages installing it certainly brings, those it requires that nothing else provides, `dep_alternatives` maps it to the added packages it may bring as one of several providers of something it requires, and `leaf_dep_tree` maps each leaf to the dependency-installed packages it pulled in on the source host. On an aggregate, both cover every package the merge kept: `dep_closures` what it certainly installs on every host that has it, `dep_alternatives` the rest of what it may install on any. `unresolved_requirements` lists the added packages with a requirement that may need a package the host did not have, or one the scan could not read; it is absent on an aggregate. |
| `config` | `ConfigSection?` | `ConfigInspector` | RPM-owned modified files (`rpm -Va`), unowned `/etc` files, orphaned configs, including PAM files, audit rules, and custom tuned profiles. Ostree systems use `/usr/etc` overlay diffing instead. `withheld`: machine-state files whose contents the snapshot does not hold (credentials, and identity files a copy breaks), each with its member, mode and size. |
| `units` | `UnitSection?` | `UnitsInspector` | Systemd unit state for every unit kind. `state_changes`: enabled, disabled and masked units whose state differs from what the image would have, each with the unit file it loads and its owning package, and where they apply the units its `Also=` reaches (`also`), its `[Install]` drop-ins (`install_drop_ins`, `vendor_drop_ins`) and, for an enabled template instance, the configuration under `/etc` it reads (`required_config`) and the data under `/var` it keeps (`data_paths`), or, when what it reads could not be read, why (`needs_unknown`: the setting, file and line, or the file that could not be read, never the value). `inventory`: every unit with an install state or a mask, once each, with its preset. `drop_ins`: drop-in overrides and full unit shadows. `mount_findings`: the administrator's mount, automount and swap units. `manual_links` and `undetermined_installs`: links and `[Install]` sections inspectah reports and does not carry. `default_target`: the default target, when the host sets one. `enabled_on_any_host`: on an aggregate, every unit enabled on at least one host, whatever state the merged `inventory` keeps. |
| `network` | `NetworkSection?` | `NetworkInspector` | NetworkManager connections, firewall zones/direct rules, static routes, `/etc/hosts` additions (`hosts_additions`, a single host only: on an aggregate `/etc/hosts` is an ordinary `config` row and the field is not written), proxy settings, DNS provenance. |
| `storage` | `StorageSection?` | `StorageInspector` | fstab entries, active mount points, LVM volumes, `/var` directories with their backing, credential references in mount options. |
| `scheduled_tasks` | `ScheduledTaskSection?` | `ScheduledTasksInspector` | Cron jobs (system + user), systemd timers, at jobs, generated timer unit conversions. |
| `containers` | `ContainerSection?` | `ContainersInspector` | Quadlet unit files, compose YAML files, running containers (via Podman), installed Flatpak applications. |
| `non_rpm_software` | `NonRpmSoftwareSection?` | `NonRpmInspector` | Python virtualenvs, pip packages, Node.js modules, `.env` files, git repositories, unpackaged binaries. |
| `unmanaged_files` | `UnmanagedFileSection?` | `scan` | Files under `/opt`, `/srv`, and `/usr/local` that no RPM owns, with size, type, and provenance signals. `withheld`: files there that are a link to a machine-state file, a keytab, a file holding a PEM private key, a DER private key, a PKCS#12 archive, a Java keystore, a PuTTY key or an NSS key database, each with its member (`pkcs12_archive` for an archive, `java_keystore` for a Java keystore, `private_key_file` for any other key or keystore), never bundled. Present only when the scan ran with `--include-unmanaged`; omitted from the JSON otherwise. |
| `kernel_boot` | `KernelBootSection?` | `KernelbootInspector` | Kernel command line, the sysctl section (`sysctl`: the files on the sysctl search path and the running value of each key they name, recorded for explanation only), loaded kernel modules (`lsmod`), active tuned profile, `locale` (every setting the host's `/etc/locale.conf` holds, a map from `LANG` or an `LC_*` name to its value; `{}` when the file is absent or sets nothing, and `null` when it could not be read), timezone, alternatives. Loaded modules carry their own dispositions and the sysctl section carries none; module-loading configuration and sysctl files are in `config`. `sysctl` is absent when its collection failed and on an aggregate. `argument_tallies` holds one row per operator kernel argument, with its decision and the value it ships, and `argument_order` the order of its occurrences; the kargs.d file is built from these two, never from `cmdline`. On an aggregate, `cmdline` holds the kargs.d entries the fleet writes, joined by spaces. |
| `selinux` | `SelinuxSection?` | `SelinuxInspector` | SELinux `mode`, the facts that decide the mode a host boots with (`SELINUX=` and `SELINUXTYPE=` from `/etc/selinux/config`, `selinux=` and `enforcing=` from the kernel command line, and the running mode), as one host's record or, in a fleet aggregate, each host's by name. `custom_modules`: each hand-built policy module, permissive domains included, with its name, its CIL text and whether redaction changed it. `module_conflicts`: in a fleet aggregate, a module name whose text differs between hosts, with each version's digest, its hosts and whether redaction changed that version (`redacted`). `module_inventory`, required: whether `custom_modules` comes from a policy store read in full, `{"state": "complete"}`; `{"state": "incomplete"}` on a host whose store was not read in full, which records no custom module, with a scan warning; or, in a fleet aggregate with such hosts, `{"state": "fleet_incomplete", "hosts", "withheld"}`, naming those hosts and the module names the fleet's other hosts hold. A fleet with any incomplete host carries no custom module and no module conflict. Also modules disabled with `semodule -d`, booleans set persistently (and, in a fleet aggregate, the booleans hosts set differently), fcontext rules and where they were read from, port labels (read from the policy store's `ports.local`, so a host without `semanage` reports them), and FIPS mode. `fips_mode` is `null` when the section or the fleet aggregate did not collect it; the reports say "not read", never "off". On a single host, a missing `/proc/sys/crypto/fips_enabled` is recorded as `false`, and one that exists but cannot be read as `null`, with a scan warning. PAM files, audit rules, and custom tuned profiles are not here: they are `config` entries. |
| `users_groups` | `UserGroupSection?` | `UsersGroupsInspector` | Non-system users/groups, shadow entries, sudoers rules, SSH key references, every subuid/subgid entry, `local_user_delivery` (`provisioning` or `image`), `system_users` (each system account's name, uid, gid, shell, home, `password_set` and, when a `/usr/lib/sysusers.d` file declares the account, `declared_by`, that file's name) and `system_groups` (each system group's name, gid, members, administrators, `gshadow_members`, the `/etc/gshadow` member list or `null` when it has no line, and `password_set`). No system account or group password hash is stored. |
| `ownership` | `OwnershipSection?` | `scan` | Owner, group and mode of the host paths the export can carry. `paths` is keyed by image path, each a `file`, `directory` or `symlink`; a file or directory records its owner and group (by name and id, or by id alone when the host has no name the export can write) and its mode as four octal digits, or why `stat` failed, and a mode the scan narrows (`clamp`). `users` and `groups` hold the accounts those paths name: ids, home (users only), whether the answer came from local files or a directory service, and `declared_by`, the name of the `/usr/lib/sysusers.d` file that declares the account on the host. `acl` and `capabilities` list the paths with a POSIX ACL or a file capability, and the roots where the check could not run. On an aggregate, `paths` holds the selected version of each file's record, and `fleet.variants` keeps every version's own record for a file with more than one version. |
| `subscription` | `SubscriptionSection?` | `SubscriptionInspector` | RHEL subscription material: entitlement cert/key pairs, CA certs, rhsm.conf, redhat.repo. Includes cert expiry dates, bundle completeness, and org metadata. Only populated when `--preserve subscription` is used. |

## Quality and trust fields

| Field | Type | Description |
|:------|:-----|:------------|
| `preflight` | `PreflightResult` | Package availability check against the target image's repositories: which packages are available, unavailable, or unverifiable, and which repositories were unreachable. Always present (defaults to empty). |
| `warnings` | `Vec<Warning>` | Inspector-emitted warnings (non-fatal issues encountered during scan), each with an inspector name, a message, and an optional severity. |
| `completeness` | `Completeness` | Artifact completeness based on inspector failure state: `complete`, `partial` (lists the degraded inspectors), or `incomplete` (lists the failed and degraded inspectors). |

## Redaction fields

Sensitive data handling is built into the snapshot lifecycle.

| Field | Type | Description |
|:------|:-----|:------------|
| `redactions` | `Vec<RedactionFinding>` | Records of redacted content (what was removed and where). |
| `redaction_hints` | `Vec<RedactionHint>` | Inspector-emitted hints about content that may need redaction. Consumed by the redaction engine to supplement pattern-based scanning. |
| `redaction_state` | `RedactionState?` | Trust state for snapshot re-rendering: `fully_redacted`, `partially_redacted`, `sensitive_retained`, `unknown`, or `raw`. Only `fully_redacted` skips redaction on import. |
| `redaction_skipped` | `bool` | `true` when redaction was skipped during a scan. Set by `aggregate` from a `raw` input state; omitted when `false`. |

## Baseline fields

Baseline data connects the host snapshot to a target container image.

| Field | Type | Description |
|:------|:-----|:------------|
| `target_image` | `TargetImageIdentity` | Canonical reference and resolution strategy for the target base image. Required. |
| `baseline` | `BaselineData` | What the scan read from the target image's container. `packages` (the RPM database, used for added/removed classification), `image_digest` and `extracted_at`, and the base facts the Containerfile is written from: `release` (the base's parsed `/etc/os-release`), `accounts` (`users` and `groups`, each a name-to-id map, `logins`, each user's `shell` and `home`, and `members`, each group's member names), `paths` (every directory and directory link under `/etc`, `/opt` and `/usr/local`, plus the directory links at the top of the filesystem, as `directory` with mode, uid and gid or `directory_link` with its target) `installs_weak_deps`, `locale` (the settings the base's `/etc/locale.conf` holds, `{}` when it has none), and `selinux`, the base's SELinux configuration and local policy store: `configured` and `policy_type` from its `/etc/selinux/config` (`null` when absent), `kernel_args`, every `selinux=` and `enforcing=` in its `/usr/lib/bootc/kargs.d` files, its local booleans, file context rules, equivalences and port labels, and `modules`, each module in effect at a local priority with the digest of its text, or `disabled`. The facts are all required: one that cannot be read fails the extraction and the scan, so every snapshot has a `baseline` with all of them. A snapshot without `target_image` or `baseline`, or whose base is of another major release than `os_release`, does not load. |

## Sensitivity flags

| Field | Type | Description |
|:------|:-----|:------------|
| `sensitive_snapshot` | `bool` | `true` if this snapshot intentionally retains credential material. Set when `--preserve` or `--no-redaction` is used. |
| `preserved_credentials` | `bool` | `true` if password hashes were preserved by operator choice (`--preserve password-hashes`). |
| `preserved_ssh_keys` | `bool` | `true` if SSH authorized keys were preserved by operator choice (`--preserve ssh-keys`). |
| `preserved_subscription` | `bool` | `true` if RHEL subscription material was preserved by operator choice (`--preserve subscription`). |

## Aggregate fields

Present only in aggregate (multi-host) snapshots produced by `inspectah aggregate`.

| Field | Type | Description |
|:------|:-----|:------------|
| `aggregate_meta` | `AggregateSnapshotMeta?` | Aggregate-level metadata (hostnames, host count, label). `hosts` holds one record per host, in the order of `hostnames`: `name`, `name_source` (`detected`, `override` when the host's `hostname_source` is `INSPECTAH_HOSTNAME`, or `unnamed` when the scan found none and `name` is the label the aggregate gave the host) and `meta`, the rest of that host's `meta` map. Each record also holds `baseline`, `{version_id, image_digest}`: the release and digest of the base that host's packages were checked against, or `null` when its scan read no base. The merged snapshot keeps one `baseline`, taken from the newest extraction among the hosts that have the chosen target, so this is where a host checked against another minor or digest shows. `None` for single-host snapshots. |
| `rpm_repo_conflicts` | `Map<String, Vec<RepoSourceEntry>>` | Repo-source conflicts detected during aggregate merge. Maps `name.arch` identity keys to distinct repos with host counts. Empty for single-host snapshots. |

An aggregate also records facts inside the sections. Each is absent on a
single host unless its row says otherwise.

| Field | Type | Description |
|:------|:-----|:------------|
| `<row>.aggregate` | `AggregatePrevalence?` | On every merged row: `count`, `total` and `hosts`; `aggregate_count` and `aggregate_hosts` across all versions of a path; `included_on`, `edited_on` (how many of those by an edit) and `no_decision`; `reasons`, each `{"reason", "hosts"}`, the hosts that excluded the row for that reason; `payload_hosts` and `other_payload_counts` for a row merged to one payload. A package also records `explicit_on`, the number of hosts on which it is explicit, and `anaconda_on`, the number that installed it with the installer. A carriable machine-state row records `unread_hosts`, the hosts that have the file but whose copy could not be read. |
| `<row>.variant_selection` | `VariantSelection` | On a row that is one version of a path (configuration and machine-state files, drop-ins, quadlets, compose files, repository files, unmanaged files): `Selected`, `Alternative`, or `Only` when the path has one version. Always written, and `Only` on a single host. The selected or sole version, the `Selected` or `Only` row, is the one the export ships. |
| `config.files[]` at a carriable machine-state path | `ConfigFileEntry` | One row per version, with its content and hosts. Every row at the path has the same disposition kind and the same reason or lock, naming the same member: `decided` with reason `machine_state` or `machine_state_varies`, or `locked` with `machine_identity`. At most one row is included, the selected or sole version (`Selected` or `Only`); when one row is locked, all are. |
| `units.default_target.values` | `Vec<{value, hosts}>?` | Every default target the hosts set, the whole `TargetUnit` with the hosts that set it, the most hosts first and a tie broken by the value's hash. `default_target.target` is the selected one. |
| `kernel_boot.tuned_values` | `Vec<{value, hosts}>?` | Every active tuned profile the hosts have, by name, ranked as above. `tuned_active` is the selected one. |
| `kernel_boot.tuned_aggregate` | `AggregatePrevalence?` | The tuned profile row's prevalence: `count` and `hosts` hold the selected profile, `aggregate_count` every host that has a profile, and the decision counts are the hosts'. Absent when no host has a profile. |
| `kernel_boot.argument_tallies` | `Vec<ArgumentTally>` | On every snapshot, required. One row per operator kernel argument, in the order of each name's first occurrence, empty when the line has none: `name`, as the first host in hostname order spells it; `disposition`; `selected`, the value the row ships when included, `{"kind": "observed", "value"}` for one of `values` or `{"kind": "typed", "value"}` for a value typed in refine that no host holds; `values`, each `{"value", "hosts"}`, where a value is the list of the name's occurrences on a host's line, `null` for a bare flag, exactly one on a single host; and, on an aggregate, `aggregate`, the row's prevalence and host decision counts. A row whose selection has no canonical spelling is excluded with `unwritable_kernel_argument`. Load refuses two rows whose names the kernel reads as one (`-` and `_` alike), a row with no value or an empty one, a single-host row with more than one value, an `observed` selection not in `values` or a `typed` one that is, and an included row whose selection cannot be written. |
| `kernel_boot.argument_order` | `Vec<String>` | On every snapshot, required. One entry per occurrence of an operator argument, naming its row's `name`, in the line's order; on an aggregate, the first host's order followed by each later host's entries for names no earlier host holds. Load refuses an entry that names no row and a row no entry names. |
| `unmanaged_files.items[].bytes_held` | `bool?` | On a row with a `content_hash`, whether an input tarball held bytes with that SHA-256. `false` makes the row an entry that is listed but never offered or shipped. |
| `users_groups.fleet_fields_differ` | `Map<String, Vec<UserField>>` | Each local user, by name, whose hosts disagree on a field the merge compares, with those fields: `password`, `shell`, `home`, `sudo`, `ssh_keys`. The merged user holds the value that grants least for each: no password, `/usr/sbin/nologin`, `/home/<name>`, no sudo, no SSH keys. Absent when the hosts agree. |
| `ownership.fleet` | `FleetOwnership` | How the merge settled what the hosts disagreed on. `paths`: a tally per path of each owner and group with its hosts, the modes narrower than the winner's, and the hosts with no record. `variants`: for a path with more than one version, each version's own record and tally, keyed by path and then by the version's content hash; `ownership.paths` holds the selected version's. `users` and `groups`: per account, every id with its hosts, the `pinned` id (absent when none was left), and every source the hosts resolved it from. |

## Serialization

Snapshots serialize to JSON via `serde`. Key behaviors:

- Fields with `skip_serializing_if` annotations are omitted when empty, `None`, or `false` to keep output compact. Examples: `unmanaged_files`, `redaction_state`, and the four sensitivity flags.
- `serde(default)` on a field means a key missing from a snapshot of the current schema parses as that field's default. It is not a compatibility mechanism across schema versions. Findings are the one place the default is not uniform: a missing `disposition` key reads back as decided and included for most types, as informational for network findings and loaded kernel modules, and as excluded for `tuned_disposition`. See [Triage Classification](triage-classification.md#finding-dispositions).
- Schema version is checked on load, before the rest of the JSON is read. See below.

## Loading and schema version

`SCHEMA_VERSION` and `MIN_SCHEMA` in `crates/core/src/snapshot.rs` are both 41. The loading contract is an exact match, not a rolling window: a snapshot whose `schema_version` is anything other than 41 does not load, whether it is older or newer. There is no migration. A schema bump renames or retypes fields, and some of the data a new field holds is observed on the host at scan time, so it cannot be derived from an older snapshot afterward. Schema 30 replaces `selinux.boolean_overrides` with the booleans set persistently on the host (`setsebool -P`), each `{"name", "value"}`, read from the policy store. It adds `selinux.disabled_modules`, each `{"name", "origin"}` with origin `local` or `packaged`, and `selinux.boolean_conflicts`, each `{"name", "on_hosts", "off_hosts"}`, which only a fleet aggregate fills. Older snapshots listed the booleans whose running value differed from the stored one: runtime-only changes, with every persistent change missing. Schema 31 adds the machine-state class: `config.withheld` and `unmanaged_files.withheld` list the files that belong to one machine and whose contents the snapshot does not hold, a config entry may have the disposition `{"kind": "machine_state", "member", "include"}`, and a sysctl file's body may be `withheld`. A schema-30 snapshot carried such files as ordinary configuration, or dropped them without a trace. Schema 32 replaces each user's `containerfile_strategy` with one switch on the users section, `users_groups.local_user_delivery`, `provisioning` or `image`. A schema-31 snapshot would load with every user at provisioning, so the users it had the Containerfile create would leave the image without a word. Schema 33 adds the `ownership` section: the owner, group and mode of every host path the export can carry, and the accounts those paths name. A schema-32 snapshot would load with no ownership recorded, so every carried file would fall back to `root` ownership and a narrow mode. Schema 34 makes an unmanaged file's `content_hash` the SHA-256 of the copy the export ships, and leaves it empty for a symlink, a withheld file and an `--inspect-only` scan. A schema-33 snapshot may hold the SHA-256 of a file as the host had it, beside a copy with its credentials replaced or withheld, so anyone who knows the rest of the file could test guesses of the secret against it. Schema 34 also moves unmanaged file and `/var` directory ownership into `ownership`, out of `unmanaged_files.items[].provenance` (`uid`, `gid`, `permissions`) and `storage.var_directories[]` (`mode`, `owner_name`, `group_name`, `owner_uid`, `owner_gid`). Schema 35 writes every disposition as `decided` (with `include`, an optional `reason` and `edited`), `locked` (with its `reason`) or `informational` (with an optional `advisory`), and removes the rows' `locked`, `attention_reason` and `shadow_rationale` fields and `kernel_boot.grub_defaults`. A unit state row records the facts `adds_links` and `reads_unknown` in place of its notes. A schema-34 snapshot's dispositions use kinds nothing reads. Schema 36 adds to each fleet item's `aggregate` what its hosts decided: `included_on`, `edited_on` (how many of those included it by an edit), `no_decision` and `reasons`, each `{"reason", "hosts"}`, the hosts that excluded it for that reason. A package's `aggregate` also records `anaconda_on`, how many hosts installed it with the installer, and an item with one payload records `other_payload_counts`, how many hosts hold each other payload. Schema 36 also records the rest of a fleet's facts listed under [Aggregate fields](#aggregate-fields): the value lists for the default target and the tuned profile, the kernel argument tallies, per-version ownership and per-account ids, one row per version for repository and carriable machine-state files, whether an input held each unmanaged payload, and one record per host in `aggregate_meta.hosts`. A schema-35 aggregate would load with every count zero, as if no host had included anything. Schema 37 records what the base image holds, read in the base's own container at scan time: `baseline.release`, the base's parsed `/etc/os-release`; `baseline.accounts`, every user and group `getent` lists in the base, each with its numeric id; `baseline.paths`, every directory and directory link under `/etc`, `/opt` and `/usr/local`, and the directory links at the top of the filesystem, each a real `directory` with its mode, uid and gid or a `directory_link` with its target as the link spells it; and `baseline.installs_weak_deps`, from the base's `/etc/dnf/dnf.conf`, `true` when the key is absent. These are required: a scan that cannot read one of them writes no snapshot. It also adds `rpm.ghost_paths`, the paths under `/etc`, `/opt` and `/usr/local` that some package lists as `%ghost`, and `aggregate_meta.hosts[].baseline`, the release and digest of the base each host was checked against. It removes what only the retired Containerfile blocks read: the id and the file-name parse of an account's sysusers declaration (`declared_by` is now the declaring file's name as a string), and `ownership.users[].shell`. Schema 37 also changes `selinux.mode` from `getenforce`'s output to the facts that decide the boot mode, and `selinux.custom_modules` from a list of names to each module's name and CIL text, permissive domains included, with `module_conflicts` for a fleet's disagreements, and `selinux.module_inventory`, which says whether those modules come from a policy store read in full. A section without it does not load, since a host whose store was not read in full records no custom module and would otherwise read as a host with none. In a host's mode facts, `kernel_enforcing: null` also means the command line held `enforcing=` values that read differently, with a scan warning; `fips_mode` is `null` when the section or aggregate did not collect it, and on a single host `false` when `/proc/sys/crypto/fips_enabled` is missing and `null`, with a scan warning, when it could not be read. `baseline.selinux` is required whenever `baseline` is present. A schema-36 `baseline` holds packages only, so a schema-36 snapshot would load without the facts the Containerfile now relies on. Schema 38 records `kernel_boot.locale` as every setting the host's `/etc/locale.conf` holds, by name, where 37 held `LANG` alone as a string, and adds `baseline.locale`, the base's settings, required whenever `baseline` is present. The image gets the host's settings when they differ from the base's, so a schema-37 snapshot would drop every `LC_*` setting. Schema 38 also adds `baseline.accounts.logins` and `members` and `users_groups.system_users` and `system_groups`, all required, which the users section compares to carry edits to system accounts. Schema 39 puts `kernel_boot.argument_tallies` and `kernel_boot.argument_order` on every snapshot, both required: each operator kernel argument is a row with a disposition and the value it ships, and the kargs.d file is built from the rows in the line's order. `carried` and `reason` give way to `disposition`. A schema-38 snapshot records no decision per argument, and a fleet's order of interleaved arguments such as `hugepagesz` and `hugepages` cannot be recovered from it. Schema 40 drops the `/var` directory walk: the storage section's directory list and its advisory, and the fleet ownership record's per-directory tallies, are gone. inspectah does not plan or carry data under `/var`. Schema 41 drops `rpm.baseline_package_names` and `rpm.base_image`, the RPM section's copies of what `baseline` and `target_image` record.

In practice:

- A tarball from a different inspectah release does not load in `refine` or `aggregate` when the two releases use different schema versions, which is the usual case between releases. Re-scan the host with the release you are running.
- `refine` stops with an error. For a tarball whose snapshot is schema 39, the output is:

  ```text
  Loading snapshot...
  error: snapshot load error: unsupported schema version: 39 (accepted: 41)
  ```

- `aggregate` stops with `inputs refused:` and one line per tarball it cannot load, naming the file, and writes nothing.
- The version is read before the rest of the file, so a snapshot from another schema reports the version message even when its fields no longer parse. A file that is not JSON, or has no `schema_version`, reports a `json error`.
