# Codebase Layout

Directory structure and module organization for inspectah. Helps new agents navigate the Rust workspace.

## Workspace structure

```
/
├── crates/           # All Rust crates
├── docs/             # GitHub Pages documentation
├── process-docs/     # Specs, plans, and skill files
├── completions/      # Shell completion scripts
├── packaging/        # RPM packaging (COPR)
├── release-artifacts/ # Local release binaries (gitignored, not in a clone)
├── scripts/          # Repo tooling run by the hook and CI (sensitive tarball gate), setup-dev.sh to install the hooks; shell tests in scripts/tests/
├── testdata/         # Fixtures for integration tests
└── tests/            # Fixture tarballs only (tests/e2e/fixtures/), no test code
```

## Crates (workspace members)

| Crate | Purpose | Executable? |
|-------|---------|-------------|
| `crates/cli/` | Binary entry point, argument parsing, command dispatch | Yes |
| `crates/web/` | Embedded web server (axum), React UI host | No |
| `crates/pipeline/` | Orchestrates inspectors, rendering, redaction | No |
| `crates/refine/` | Interactive triage engine, session persistence | No |
| `crates/collect/` | System inspectors (RPM, config, units, etc.) | No |
| `crates/core/` | Types, traits, snapshot container, aggregate merge/validate logic | No |

**Dependency direction**, as the manifests declare it: `core` depends on
no other workspace crate; `collect` on `core`; `pipeline` on `core` and
`collect`; `refine` on `core` and `pipeline`; `web` on `core`,
`pipeline` and `refine`; `cli` on all five.

## CLI commands

**Location:** `crates/cli/src/commands/`

| File | Subcommand |
|------|-----------|
| `scan.rs` | `inspectah scan` — single-host scan |
| `aggregate.rs` | `inspectah aggregate` — cross-host aggregation |
| `refine.rs` | `inspectah refine` — launch the web refine UI |
| `build.rs` | `inspectah build` — extract tarball, mount certs, run podman build |
| `version.rs` | `inspectah --version` or `inspectah version` |
| `pull_progress.rs` | Progress reporting during snapshot tarball pulls |
| `pull_failure.rs` | Error handling for snapshot pull failures |

## Core types

**Location:** `crates/core/src/types/`

Each module defines the data model for a snapshot section:
- `rpm.rs` — RPM package types
- `config.rs` — Modified config file types
- `units.rs`: systemd unit types for the snapshot field `units` (`UnitSection`: `state_changes`, `inventory`, `drop_ins`, `mount_findings`, `manual_links`, `undetermined_installs`, `default_target`), and the one unit-file line model (`logical_lines`, `holds_install_section`); `UnitName` proves a unit name once and gives its kind, instance and template. A state change's unit is a `CarriedUnit` (an ordinary unit with its `UnitFragment`, or a package-owned storage unit); an administrator's mount, automount or swap unit is an `AdvisoryUnit` in a `MountUnitFinding`, never a state change. `InstanceName::template` builds a `UnitName` without a re-parse, which is sound only because `InstanceName`'s fields are private; any type that feeds an unchecked constructor of a proved type has no public fields (`UnitName`, `UnitSubject`, `UnitStateChange`'s unit and state, and `PlannedUnit` and `Destination` in the pipeline), so a caller cannot swap in text the parser never checked
- `hash.rs`: `ContentHash` (a SHA-256 in hex; refine's `types` re-exports it) and `value_hash`, the SHA-256 of a value's JSON, which the fleet merge breaks payload ties by and a value option is named by
- `containers.rs` — Podman/Docker container types
- `network.rs`, `storage.rs`, `kernelboot.rs`, `selinux.rs`, `scheduled.rs`, `nonrpm.rs`, `users.rs`
- `sysctl/`: `KernelBootSection.sysctl`, the sysctl search path as collected (`SysctlSection`, `SysctlDir`, `SysctlKey`); records, decides nothing
  - `parse.rs`: the one `sysctl.d(5)` line parser and `sysctl_values_equal`
  - `resolve.rs`: precedence resolution the way systemd-sysctl applies it (`SysctlSection::effective()` gives `Resolved` or `Unknown`), vendor replacements and carriage read from the config entries
- `aggregate.rs` — Aggregate-specific types (consensus items, variants)
- `repo.rs`: repository definitions, `parse_repo_sections`, the one `.repo` reader (`RepoSectionDef`, `GpgKeyRef`), `SectionId` (a header's exact spelling, the identity of a repo decision) beside the case-folding `RepoId`, `effective_definition` and `toggleable`, and `RepoParses`, the content-keyed parse memo refine shares across an operation
- `destination.rs`: `Destination`, a normalized image path, and `PathError`, moved from the pipeline's config tree so core's repo ownership pass and the stager compare paths one way; it serializes as its string and loading runs `Destination::new`, so it can key a snapshot map
- `ownership.rs`: the snapshot field `ownership` (`OwnershipSection`): a `PathRecord` per image path (`File`, `Directory` with the host's `Ownership` and an optional `ModeClamp`, or `Symlink`); `Ownership` is `Recorded` (owner and group as `AccountRef`, `Named` or `Unnamed`, and a `Mode`) or `Unknown`, never a root sentinel; `Mode` is four octal digits on the wire and loads only `[0-7]{4}`; the users and groups the paths name (`UserLookup`, `GroupLookup`, each account's `declared_by`, the sysusers.d file name that declares it); ACL and file capability `Detection`s with their gaps
- `account_name.rs`: `ExportToken` and `AccountName`, moved from the pipeline's `render/safety.rs`, which re-exports both, so the snapshot loads an account name with the parse the renderer runs; `AccountName` serializes as its string through `try_from`/`into`, `ExportToken` has no serde
- `subscription.rs` — RHSM entitlement types
- `system.rs`, `os.rs` — System metadata
- `finding.rs` — `Disposition`, every row's disposition (`Decided { include, reason, edited }`, `Locked { reason }`, `Informational { advisory }`, tag `kind`, `deny_unknown_fields`), its helpers (`included`, `excluded`, `from_bool`, `decided`, `with_edit`, `is_included`, `is_locked`, `machine_state_member`, `level`), and `Bucket` with `bucket()`, the one map from a disposition to its count; `ShadowType`, `AdvisoryType` (an alias of `advisory::ReportAdvisoryType`). `crates/web/ui/src/__tests__/fixtures/contract/disposition-buckets.json` holds every disposition form with its bucket, read by core's `disposition_test`
- `advisory.rs`: the two advisory sets. `ReportAdvisory` (`ReportAdvisoryType` plus stored `rationale`, built with `ReportAdvisory::new`), the only advisory stored, inside `Disposition::Informational`; `CarryAdvisory` (tag `key`), a warning on a decided row computed from its facts and never stored, with typed counts and host lists and no text
- `group_render.rs`, `verified_upload.rs`: group rendering and verified-upload types
- `symlink_allowlist.rs` — Cross-tree symlink allowlist for /usr → /etc paths
- `redaction.rs`, `completeness.rs`, `preflight.rs`, `warnings.rs`, `progress.rs`

**Core traits:** `crates/core/src/traits/` — Inspector, Executor, Renderer, Detector, Progress

**Group state:** `crates/core/src/group_state.rs`: `derive_group_state`, the one rule for how an installed DNF group renders (`GroupRenderState`), and `untouched_group_states`, the states with no operator op, which `render_all` passes the scan's Containerfile so it renders groups as an untouched refine export does (spec § 12.2). Refine evaluates the same rule over its timeline. A group is `Renderable` only when `dnf group install` installs exactly what the members by name would: `InstalledGroup.membership` is `GroupMembership::Verified` (the proof that the lists are complete; absent, as in a scan from before it existed, it reads `Unverified` and the group degrades with `membership_unverified`), every member of `members` (the definition's mandatory and default packages the host has) included or in the base image, none locked or informational, and the proof's `missing` (those the host lacks, which a group install would add) empty. `optional_installed` is never suppressed by a group install, since dnf leaves optional packages out. Refine's optional count (`optional_spillover_count`, the group row's "N optional still included" and the Packages summary's "N optional from groups") is the optional members the export installs by name (Mark Russell, 2026-12-21): the adapter reads it from `RefinedView.packages_named`, which `render_containerfile_with_names` (`render/containerfile.rs`) returns beside the preview from the packages section's own decision in that render, so it cannot drift from the Containerfile; never recount it from dispositions. The set includes the packages the renderer installs by name on its own account, `semanage`'s `policycoreutils-python-utils` and the version-lock plugin, recorded as the `name.arch` of their added rows whatever those rows' dispositions (`name_injected_install`); a new by-name install outside the plain, disabled-repo and repo-enabling lists must be recorded the same way. The UI shows each group's count whatever the group's state: on the group row whenever the group is not `renderable`, and summed over every listed group in the Packages summary. The `# Optional members from` comment follows the same set, read after the set is complete, and stands just before the section whose `RUN` holds the installs: the group and plain section, or with neither, the disabled-repo or repo-enabling one. The collector (`collect_installed_groups`) splits `dnf group info`'s lists that way and marks a group verified only when the info command succeeded, described the group once, and every non-blank line of its block is a field dnf 4 prints (`GROUP_INFO_FIELDS`), a known package list header, or one package name inside a list; a blank line ends a list, so a package name after one leaves the group unverified; conditional packages are not read. The list skips the `Installed Environment Groups:` section: an environment is a set of groups and is never recorded or passed to `group info`. A failed list leaves `installed_groups` as `None` (unknown) with a `dnf_query_failed` warning, never an empty list.

**Core data containers:** `snapshot.rs`, `pipeline.rs`, `baseline.rs` at `crates/core/src/`. `test_support.rs`, compiled only with the `test-support` feature that the other crates enable as a dev-dependency, holds the shared test target and empty base (`test_target`, `test_base`, `empty_base`), the minimal RPM builder `test_support::rpm::TestRpm`, and the helpers that put a test snapshot on another release (`rhel_release`, `target_for`) that `InspectionSnapshot::new()` and the test-only `Default` fill in. `baseline.rs` holds `BaselineData`: the base image's packages and, read in the same baseline container (all or nothing), its `release`, `accounts` (`BaseAccounts`, name to id), `paths` (`BasePath`: a directory with its mode and numeric owner, or a directory link) and `installs_weak_deps`, which the render decides from instead of guarding at build time. It also holds the named unit lists `TARGET_NEEDED_UNITS` and `TMP_MOUNT` (units the export never switches off, with the `target_needs_unit` rule) and `STOCK_STATE`; the lists a default reads, `RUNTIME_UPDATERS` and `INCOMPATIBLE_SERVICES`, are in `defaults/tables.rs`

**Machine-state class:** `crates/core/src/machine_state.rs` (the rule table, `classify_path`, `normal_path`, the content sniffs, the `ScreenedExecutor` read gate, `validate`) and `crates/core/src/types/machine_state.rs` (members, notices, `WithheldConfigEntry`, `WithheldUnmanagedEntry`); `crates/pipeline/src/render/machine_state.rs` builds the provisioning surfaces; `crates/collect/clippy.toml` refuses the direct routes around the gate (see `machine-state-class.md`)

**Host accounts:** `crates/core/src/accounts.rs` holds `HostAccounts`, the per-scan account index every inspector reads through `InspectionContext.accounts`: `user_ref`/`group_ref` give an owner id's `AccountRef` (the enumerated name, or `getent <db> <id>`'s answer when enumeration listed none or several), `user`/`group` give a name's `UserLookup`/`GroupLookup` with its `AccountSource` and sysusers.d `declared_by`; by-key lookups run once each, cached behind a `Mutex`; a `getent` run that fails (anything but exit 0 or 2, or an answer that is not the entry asked for) is cached as a miss and kept in `failures()`, which `pipeline/src/collect.rs` turns into `accounts` scan warnings. `HostAccounts::empty()` asks nothing, for test contexts. `crates/collect/src/accounts.rs` builds it (`index_host_accounts`: `getent passwd` and `getent group`, the local names in `/etc` and `/usr/lib` `passwd`/`group`, the `u` and `g` lines of `/usr/lib/sysusers.d/*.conf`, unquoted as `systemd-sysusers` does, an explicit `g` line outranking the group a `u` line implies); `crates/pipeline/src/collect.rs` builds it once before wave 1

**Ownership recorder and scan defaults:** `crates/core/src/ownership_recorder.rs` holds `OwnershipRecorder`, shared through `InspectionContext.ownership`: collectors call `record_content(exec, path, read)` (`stat`, for a file the stager writes: config entries in `ConfigCollector::push`, `rpm.repo_files`/`gpg_keys`, `network.firewall_zones`, `units.drop_ins`) or `record_unmanaged`/`record_unmanaged_directory` (`lstat`, from `walk_for_unmanaged`); withheld rows are never recorded. `finish(exec, accounts)` walks each recorded path's ancestors up to `/etc`, `/opt` or `/usr/local` (each directory read once; the content rule wins where both apply), keeps only directories that depart from `0755 root:root` or fail, names owners through `HostAccounts`, applies `core::defaults::ownership_clamp` (the world-writable-under-`/etc` clamp, the scan's only ownership default), and returns `OwnershipSection.paths`. One recorder and one account index span the scan, finished once by `collect::finish_ownership` after the last recording: `collect()` does it right after the waves, while `cli/src/commands/scan.rs` builds both itself, calls `collect_shared`, passes the same recorder to `scan_unmanaged_files` (which runs after `redact()`), then calls `finish_ownership`. A second finish or a second index would lose the content rule's precedence and the owners later account passes need. `finish_ownership` then runs the account dependency pass, `fill_ownership_accounts`, which fills `OwnershipSection.users` and `groups`: every `Named` owner and group of a recorded `File` or `Directory`, every name in the user and group fields of a carried tmpfiles.d fragment (config entries directly under `/etc/tmpfiles.d/` from their content, unmanaged files directly under `/usr/local/lib/tmpfiles.d/` re-read from the host, both through core's `TmpfilesEntry`; a field `AccountName` refuses is skipped), then each `Found` user's named primary group. It lives in `finish_ownership`, not `finalize_cross_inspector`, because the scan command's unmanaged walk runs after the cross-inspector passes; its lookup failures reach the `accounts` warnings because `warn_account_failures` runs after it. The walk records each directory it enters, a scan root such as `/srv` included; `/opt` and `/usr/local` are carried roots and never recorded. The mock executor's `with_file_mode` sets directory modes too, and `with_metadata_error` fails `stat`/`lstat` on a readable path

**Defaults module:** `crates/core/src/defaults/`: `ownership.rs` (`ownership_clamp`, re-exported as `core::defaults::ownership_clamp`) and `reasons.rs`: `DefaultReason` (why a decided row's default is what it is; tag `kind`; `level()` gives `Plain` or `Warn`), `LockReason` (why a row is `Locked`), and the cause enums they hold (`NeedsReviewCause`, `OwnerHold`, moved from `pipeline::render::not_carried`, which keeps the display text, and `RepoOwnershipCause`). Reasons are typed data; their sentences belong in the catalog, never in the snapshot. `tables.rs`: `INCOMPATIBLE_SERVICES`, `RUNTIME_UPDATERS`, the boot-chain name list (`is_platform_plumbing`, read by the anaconda classifier and the fleet platform lock) and their matchers. `rules.rs`: one rule per row of the convergence spec's § 5.1, each `fn(&<Row>Facts) -> Option<Candidate>` (`Candidate::{Lock, Reason}`), the facts structs (`PackageFacts`, `ConfigFacts`, `RepoFileFacts`, `UnitFacts`, `LanguageEnvFacts`, with `AnacondaClass`, `AutoCarriageFact`, `UnitOwnerFact`), `resolve` (one disposition from a row's candidates: a lock, then a `warn` reason, then `table_rank` order, none means included), and the `decide_*` functions per row kind; then the fleet-only rules of the fleet pass, pure functions of facts the pass builds: `fleet_installer_platform` (step 3, from the merge's `anaconda_on`), `content_and_presence` over `ContentFacts` with `PER_HOST_MIN_HOSTS` (step 5), `host_agreement` over the contributions (step 6) and `stock_tuned_profile` (step 7). Precedence and the rule for new defaults: `scan-defaults.md`

**Catalog:** `crates/core/src/catalog/`: `en.json`, the English display text for every wire name of `DefaultReason`, `LockReason`, `ReportAdvisoryType` and `CarryAdvisory` (a `label`, a `sentence` or its `one`/`other` forms chosen by `plural_on`, and optional `variants` and `items` templates), and `mod.rs`: `label(wire_name)`, `sentence(&message)`, which reads the tag `kind` or `key` and fills `{field}` placeholders, and `format_list`. The UI has a byte-equal copy at `crates/web/ui/src/catalog/en.json`, read by `catalog.ts`. How to add a key: [catalog](catalog.md)

**Unit advisories:** `crates/core/src/units.rs`: `row_advisories(snapshot, unit)` (and `change_advisories` for one row) computes a unit state row's own carry advisories from its facts: `adds_links`, `also_member_off` (a packaged owner at its `enable` preset with an `Unlinked` or `Other` member) and `target_needs_unit { action }`. The plan-dependent ones are in `UnitPlan.instance_advisories`, and `pipeline::render::unit_plan::unit_row_advisories` joins both lists for every surface

**Fleet merge:** `crates/core/src/aggregate/`: `validate.rs` refuses inputs (duplicate hosts, schema mismatch) and orders hosts; `merge.rs` holds the per-section mergers and the generic engine `merge_items` (group by `AggregateMergeable::identity_key`, pick the representative payload, prevalence per variant), which reads each host's disposition and writes none; `facts.rs` holds `MergedFacts`, what `merge_snapshots` returns: the merged rows (`MergedRows`, one public field per snapshot field, no `Serialize`, no render input) with no fleet default decided, each host's kernel command line and tuned profile in host order, and each host's `Contribution` to every item (`contributions(&ItemKey)`, keyed by `RowKind` and identity key; spec § 4.4's table; `into_parts` hands the fleet pass the rows and the `Contributions` together), from which the merge writes the prevalence tallies (`included_on`, `edited_on`, `no_decision`, `reasons`) on every generic-engine row, the default target and each file-context rule. The default target and the tuned profile are one item per fleet (`ItemKey::default_target()`, `ItemKey::tuned_profile()`), a file-context rule one per semantic key (`ItemKey::fcontext`); `RowKind::takes_per_host_rule` names the kinds § 6.2's per-host rule can exclude, and `RowKind::shows_winner_advisories` the kinds that show the winner advisories (those plus the informational network, firewall and kernel-module rows). A package's prevalence records `anaconda_on` (hosts that installed it with anaconda), and a one-payload row `other_payload_counts`. `advisories.rs`: `ItemTally`, one item's rows read for its winner, present and unread hosts, and the computed fleet carry advisories (`tied_winner`, `minority_winner`, `payload_differs`, `content_not_read`; `item_advisories(&snapshot, &ItemKey)` for one item, `fleet_item_advisories(&snapshot)` for every item, the kernel arguments included), never stored. `ownership.rs`: the fleet ownership merge (convergence spec § 6.10), which reads each staged path's winning-variant hosts, settles owner, group and mode, pins account ids under the collision rule, and keeps the tallies the ownership advisories are computed from (`carried-file-ownership.md`). `notices.rs`: the fleet notices of convergence spec § 10 as typed values the catalog words (`FleetNotice`): `account_ids_differ` (each account with its pinned id, other ids and hosts, and recorded directories; a directory account is `DirectoryAccountIdsDiffer`) and `host_changes`/`host_changes_not_carried` (each row whose hosts' own content the image leaves out, by reason). `visit_rows`/`visit_rows_mut` walk every list the generic engine builds. `inspectah_pipeline::defaults::decide_fleet` (`crates/pipeline/src/defaults/fleet.rs`) builds the only `InspectionSnapshot` from `MergedRows`, field by field, and decides it; the aggregate command writes and renders exactly what it returns. Compile-fail doctests on `decide_fleet` pin that neither `MergedFacts` nor `MergedRows` serializes, renders or converts.

**Repo ownership:** `crates/core/src/repo_ownership.rs` (`repo_ownership`, who owns each `.repo` file and key; `settle_repo_ownership`, run by the collector, `finish_scan` and `decide_fleet`; `check_repo_ownership`, run at load); `crates/pipeline/src/render/repo_owned.rs` writes the Containerfile lines and export notices about them; refine's `RepoIndex` reads its owner maps from it

**Core helper modules:** `crates/core/src/`
- `selinux_config.rs`: `parse_selinux_config`, the one reader of `/etc/selinux/config` (`SELINUX=` and `SELINUXTYPE=`, as libselinux reads them) for the scanned host and the base image
- `locale.rs`: `LocaleSettings`, the one reader of `/etc/locale.conf` (`LANG` and the `LC_*` names `locale.conf(5)` lists, as systemd reads them) for the scanned host and the base image, and `locale_outcome`, the one decision of what the image's file gets: the host's plain settings written, those that are not plain locale names refused (a backslash included, since escapes and continuations are not read), or the base's emptied when the host sets none. The kernel and boot section writes from it, and the audit report and refine report it
- `nsswitch.rs`: `altfiles_gap`, the one judgement of what an `nsswitch.conf` or authselect template lacks for the image to find the accounts under `/usr/lib` (`altfiles`); the Containerfile's edit follows it, and so does `nsswitch_advisories`, for a plain `/etc/nsswitch.conf`'s scan warning and row in refine
- `cmdline.rs`: the kernel command line parser (`kernel_args`) and the SELinux readings built on it: `last_kernel_switch` for `selinux=`, `policy_loader_enforcing` and `boot_enforcing` for `enforcing=`, which is `Conflicting` when RHEL 9 and 10 would disagree
- `crontab.rs`: `cron_lines`, the one parser of a crontab's job lines (schedule, user, command), by `CrontabFormat`; the scheduled inspector's credential hints and refine's Scheduled Tasks rows read it
- `types/task_outcome.rs`: what the image does with each scheduled task (`CronFileOutcome`, `LocalTimerOutcome`, `AtJobOutcome`), as catalog keys; refine's `projection/scheduled.rs` sets them from the export's plans
- `types/declined.rs`: `DeclinedReason`, why the export writes no command for a unit or the default target, as catalog messages, and `DeclinedWarning`, what to know before running the commands that go with it
- `types/unit_finding.rs`: `FindingReason`, what a refine row says about a link, install settings or a mount unit that has no decision, as catalog messages
- `rpm_filename.rs` — RPM filename parsing (`RpmFilename::parse_untrusted`) and the staged-upload filename allowlist (`validate_staged_name`); `nevra_filename`, the one builder of `name-version-release.arch.rpm`, which the scan's cache match, the export writer, the Containerfile `COPY`, and refine's upload matcher and occupant check all call so they name the same file. Never spell that format by hand
- `rpm_header.rs`: `read_identity`, the one reader of an RPM's header (name, epoch, version, release, arch; refuses source RPMs and malformed or capped-out headers), which refine's upload handler, rescan and export check share (`rpm-upload-header-check.md`)

## Inspectors

**Location:** `crates/collect/src/inspectors/`

Each inspector implements the `Inspector` trait (`inspect()` → section data,
`crates/core/src/traits/inspector.rs:15`). The production inspector list is
built in `crates/cli/src/commands/scan.rs` (`SubscriptionInspector` is added
only when the subscription is preserved), and the pipeline runs it through
`collect()` in `crates/pipeline/src/collect.rs`:
- `rpm/` — RPM package inventory, modules, repos, classifier
  - `rpm/repoless.rs` — Repo-less RPM detection (empty/disabled repos) and dnf cache scanning
  - `rpm/dnf_vars.rs`: the host's dnf variables, used to expand `gpgkey=` paths in `rpm/repos.rs`
  - `rpm/dnf_metadata.rs`: one `dnf makecache` with its own budget (`DNF_MAKECACHE_TIMEOUT`, a "Refreshing dnf repository metadata" progress step), after which every query that reads repository metadata (`group list`, `group info`, `repolist`, `repoquery --available`) runs cache-only (`-C`); a failure of either is a `DnfMetadataWarning` (core `types/rpm.rs`, sentences in the catalog), never a silent empty answer. `makecache` runs before the repo files are captured, with every plugin and `DNF_MAKECACHE_TIMEOUT` (120 s); if it does not finish (`Refresh::DidNotFinish`), no `-C` query runs and each is a `dnf_query_failed` with `refresh_did_not_finish` (the collector records the outcome on `RpmSection::metadata_refresh`, a `#[serde(skip)]` core `MetadataRefresh`, and the pipeline's repo-less pass reads it from there, never from the warnings). `LocalDnf::rpmdb_only` adds `--disableplugin=subscription-manager` to the rpmdb-only queries on a dnf 4 host that loads that plugin, detected by its module file `/usr/lib/python3.*/site-packages/dnf-plugins/subscription-manager.py` (hyphen) alone; the plugin conf is never read. A failed `dnf repoquery --installed` marks the packages it asked about `RepoAttribution::LookupFailed { cause }` (`dnf_source_repos_unknown`; exit 127 is `LookupFailure::DnfUnavailable`, warning `dnf_unavailable`, `PackageDnfUnavailable` / `needs_review { dnf_unavailable }`, advice to make dnf usable first; a unit owner whose closure has one is held `OwnerHold::SourceRepoUnknown`; in a fleet merge a known record beats a `LookupFailed` one whatever the prevalence or hash (`AggregateMergeable::fact_unknown`, `usable_payload`), and a failed host's untouched decision counts as none beside a known host, so the known hosts' default is the fleet's): the repo-less pass skips them, the classifier gives `PackageSourceRepoUnknown` / `needs_review { source_repo_unknown }`, and the Containerfile gives re-scan advice, never a MANUAL block or `COPY`
- `config/`: the config files the image carries, from four branches in `mod.rs`: modified packaged files (`rpm -Va`), `%ghost` files, the unowned `/etc` walk (`walk.rs`) and orphans of removed packages
  - `collector.rs`: `ConfigCollector::admit`, the only way a file enters the section: reads through the machine-state read gate and records a withheld row, a `MachineState` entry or an ordinary entry (see `machine-state-class.md`)
  - `admit.rs`: the checks before any read of a candidate: `locate` (a path under a directory link is admitted in both spellings, physical under `/etc` and both carried at their own path, and each branch's exclusions match both) and `readable` (never a FIFO, socket or device; a final link is read only to carried config under `/etc`). `capture_config` in `mod.rs` asks `readable` on every branch
  - `ghost.rs`: the `%ghost` branch: the file-flags query, `classify_ghost` (what is general config, a machine-state member, another section's file, generated, deferred) and the `authselect check`/`authselect test` parsing (see `ghost-config-files.md`)
  - `audit_rules.rs`: whether `/etc/audit/audit.rules` is written by `augenrules`: only when the audit loader units are exactly as packaged, decided by what is present in the unit search path, never by reading a unit
  - `kernel_key_hints.rs`: the config inspector's only redaction hints: a Medium hint for each bare `key=`, `*_key=` or `*.key=` name (`rd.luks.key=`) a `KernelModule` or `Initramfs` file sets outside the generic pattern's `*_key` list (`GENERIC_PATTERN_KEY_NAMES`, held equal to the pipeline's `credential_keys!` by a test in `redaction/patterns.rs`); Medium so `redact()` never clears one, even over a value a pattern replaced (see `redaction-owns-the-snapshot-object.md`)
  - `dnf_history.rs`: the removed packages the orphan pass looks for and which one each leftover belongs to: the IDs from `dnf history list`, then `dnf history info` in batches of `HISTORY_INFO_BATCH` IDs, whose `Packages Altered:` lines name each package and whose `saved as` lines name rpm's copies (see `ghost-config-files.md`)
  - `rhsm_proxy_port.rs`: `drop_registration_rewrite`, called by the rpm inspector on its `rpm -Va` rows: removes the `rhsm.conf` row when registration's `proxy_port =-1` is the file's only difference from the package, proven against the rpm database digest (see `subscription-preserve-flow.md`)
- `units/`: `UnitsInspector`, which writes the `units` section for every unit kind
  - `mod.rs`: the inspector: `systemctl list-unit-files`, the name gate, masks, drop-ins, owners, state changes, mount findings, instances found from links, the install comparison and the default target
  - `resolve.rs`: the unit file systemd would load for a name, from `/etc/systemd/system` and the vendor directory, and the search-path refusal (`UNREAD_SEARCH_PATH`)
  - `install.rs`: the effective `[Install]` section `enable` acts on, from the unit file and its own and template drop-ins (`read_install`, `read_vendor_install`)
  - `links.rs`: the links under both unit directories, the install state they give a unit, hand-made link findings and undetermined install records, and the comparison with the package's `[Install]` (see `unit-install-state.md`)
  - `also.rs`: the units `Also=` reaches from a unit and what the links say about each
  - `specifiers.rs`: `expand_unit_specifiers`, with one `SpecifierSet` each for the `[Install]` reader, the instance reader and a timer's `Unit=`, and `trigger_unit_ignored`, the `Unit=` values systemd ignores
  - `instance.rs`: what an enabled template instance needs (`instance_needs`): `required_config` and `data_paths` from the paths its effective unit names with `%i` or `%I`, and the fixed tables `INSTANCE_CONFIG_TABLE` and `INSTANCE_DATA_TABLE` (see `unit-install-state.md`)
- `containers.rs`, `network.rs`, `storage.rs`, `users.rs`, `selinux.rs`, `kernelboot.rs`, `nonrpm.rs`, `scheduled.rs`, `subscription.rs`
- `modernization.rs`: not an `Inspector`, detection rules for modernization advisories (SysVinit, xinetd, anacrontab). Note: ifcfg is treated as network inventory, not a modernization advisory.
- `nonrpm.rs` also contains `scan_unmanaged_files()` for Tier 2 unmanaged file cataloging

**Helper modules:** `crates/collect/src/`
- `rpm_ownership.rs` — RPM file ownership queries: the owned-path set the unmanaged walk reads
- `password_hash.rs`: `HashFormat`, the crypt(5) formats, and `is_password_hash`; the one list the users inspector's shadow pass and the pipeline's redaction patterns both read
- `ownership_detect.rs`: `detect_acls` and `detect_capabilities` (spec § 4.6) fill `OwnershipSection.acl` and `capabilities` from `collect::finish_ownership`, so either scan entry point runs them once. One `getfacl -R --skip-base --absolute-names <root>` and one `getcap -r <root>` per carried root (`ownership_recorder::CARRIED_ROOTS`); only a root whose `symlink_metadata` is `NotFound` is skipped, any other metadata error still runs both commands. Only the paths are kept, never ACL entries, which can name directory users: getfacl's `# file:` lines with octal escapes undone; getcap's unescaped lines read from the right, every split whose trailing words all validate as `cap_to_text` clauses being a candidate, a single candidate taken, several settled by which path the host has, and anything else a gap. getcap writes unreadable files to stderr and still exits 0, so non-empty stderr is a gap for both tools whatever the exit status; exit 127 reads `<tool> is not installed`; a gap keeps the paths the run printed. The aggregate merge (`merge_ownership_sections`) unions the paths and concatenates the gaps with each gap's `host` set from the host label; it carries nothing else of the section

**Executor abstraction:** `crates/collect/src/executor/` — `real.rs` (live system), `mock.rs` (test doubles)

**Baseline comparison:** `crates/collect/src/baseline.rs`

## Renderers

**Location:** `crates/pipeline/src/render/`

Artifact generators invoked after triage decisions finalized:
- `containerfile.rs` — Containerfile generation
- `authselect.rs`: the collected authselect selection rendered as `RUN authselect select <profile> <features> --force` after the config `COPY`, or a FIXME naming the files a custom profile is missing
- `nsswitch.rs`: the `sed` line that adds `altfiles` to a custom profile's `nsswitch.conf` or a plain `/etc/nsswitch.conf`, and the `getent` check after it
- `kickstart.rs` — Kickstart file for traditional installs
- `report.rs`, `report_data.rs`: HTML migration report; one template per section under `crates/pipeline/templates/report/` (`units.html` for the unit section)
- `audit.rs` — Audit trail of decisions
- `sysctl_report.rs`: the sysctl report model (`sysctl_report`) and its fixed copy; the audit, the HTML report and refine's sysctl panel all format it, so they cannot disagree
- `md_literal.rs`: host values as literal Markdown text (`literal_text`, code spans, table-cell pipe escapes); the HTML report shares `literal_text`
- `secrets.rs` — Redacted secrets summary
- `findings.rs`: what redaction did about each finding (`Outcome`) and the one count (`FindingCounts`) the README, both audit reports and `secrets-review.md` show; beside it `InPlaceCounts`, the same for what a raw scan left in place, which the scan's summary reads too
- `tarball.rs`: snapshot archive packaging; each directory member keeps its staged mode, setgid included, and the walk stops with an error naming a path it cannot read
- `users.rs`: User/group materialization (passwd/group entries), the group administrator fixes for each delivery (`AdminFix`), and the subordinate id fixes `system_accounts.rs` writes for declared accounts (`SubidFix`)
- `crontabs.rs`: `crontab_fate`, the one decision of whether the image gets a personal crontab and why not, read by refine's outcomes and by `CrontabPlan`, which the Scheduled Tasks section reads, with `secrets.rs` and `write_crontabs`, the one writer of `config/usr/share/inspectah/crontabs/` (mode `0600`) and `inspectah-crontabs.conf`, called by `render_all` and refine's export after the config tree; `copied_crontab_outcome` is the one place that says a carried crontab's user has no local account, never on a fleet, which records no system accounts
- `system_accounts.rs`: `SystemAccountEdits`, the `usermod` lines for host edits to system accounts the image has, and `account_changes`, the `AccountChange` rows the audit report lists for what is carried or not
- `not_carried.rs`: the not-carried class (`classify_auto_carriage`, `unit_owner_holds`, `not_carried_packages`); the one decider of which auto packages the image leaves out, read by the Containerfile, the audit report and `unit_plan.rs`; `ownership.rs`'s `export_install_set` asks `unit_plan::pulled_in_by_included` directly
- `unit_plan.rs`: `plan_units`, every `systemctl` line for a collected unit and the default target, checked against `staged_writes` (see `service-omission-model.md`); `declined_line`, the one source of the Containerfile's text for a declined command; `mount_advisory_lines` for mount findings; `manual_link_lines`, `undetermined_install_lines` and `also_advisory_lines` for link findings and rule 7; `unit_state_lines` writes the `# === Systemd Unit State ===` section
- `declined.rs`: the plan's `OmissionReason` as the `DeclinedReason` and commands refine shows on a declined row (see `service-omission-model.md`)
- `unit_finding.rs`: the same for the rows with no box (links, install settings, mount units): a `FindingReason`, its warning and its commands
- `language_packages.rs` — Tier 1 pip/npm/gem Containerfile rendering
- `compose.rs`: `write_compose_files`, the one `compose/` writer (each included compose file's selected content), called by `render_all` and refine's export; `aggregate_variants.rs` writes the other versions of a fleet path under `aggregate/variants/`
- `unmanaged.rs`: Tier 2 unmanaged file COPY directives, symlink `ln -sfn` for links no `COPY` carries, and `carried_unmanaged_links`, the links a directory `COPY` carries, which the section's `ADD unmanaged-links.tar /` and `links_tar.rs` both read; `bundle_unmanaged_files`, which copies the payloads into the scan tarball after the read gate checks each again; `stage_fleet_unmanaged`, which stages a fleet's `unmanaged/` from the payload store (each offered row's bytes, SHA-256 checked against its key before writing), the one function the aggregate command and refine's fleet export call. Neither stages a link under `unmanaged/`, only its parent directory; a link below a base link is still staged under `base-links/`
- `links_tar.rs`: `write_unmanaged_links`, the one writer of `unmanaged-links.tar` (deterministic GNU symlink entries, every field from the snapshot) and its listing `unmanaged-links.txt`, written beside the Containerfile by `render_all` and refine's export from the same snapshot; podman on a Mac drops a dangling link that crosses the machine's file share, so carried links travel in this archive (see `archive-extraction-confinement.md`)
- `ownership.rs`: `OwnershipPlan::from_snapshot`, the one ownership resolver: the include set, owner and group subjects, fallbacks and the clamp, special bits, one `AccountPlan` per account the carried files need (`accounts()`, decided in containerfile simplification spec § 7.3's order; `account_creator` joins a `declared_by` file to the package that ships it), notice rows, and `export_install_set`, the packages the export installs, which the directory check and the users block read (see `carried-file-ownership.md`); `users.rs`'s `ProvisioningDelivery` is the walk both provisioning renderers and the resolver read
- `ownership_notice.rs`: the ownership notice (spec § 5.8) built from the plan's rows: the audit report's Carried File Ownership section, the HTML report's, and the export warnings' after-deployment entry; host text only ever in code spans, escaped per surface. The plan itself gives the counts (`export_notice` for the export warnings and scan stderr, `containerfile_counts_line` for the Containerfile)
- `fleet_notices.rs`: the fleet notices on each surface (convergence spec § 10): `fleet_advisories`, every fleet advisory both reports list; the audit report's Fleet Advisories and Accounts and Host Changes Not Carried sections; the account listing comments the System Accounts section and the users block print beside each pinning line; and `export_warnings` (`host_changes_warning`, then `account_warnings`), the lines the aggregate command prints and refine's export sends
- `repoless.rs`: package routing (`route_for`, with the routes an export lost in `InstallRepos::lost_route`), repo-less install planning for the combined local and disabled-repo install, and the scan tarball's cached RPM writer
- `rpm_verify.rs`: `rpm_va_failed_notice`, the export warning for a snapshot whose `rpm -Va` failed, repeating the collector's `RPM_VA_FAILED_WARNING` on scan stderr and in the refine export
- `safety.rs` — Safety checks and destructive-action warnings
- `mount_rename.rs`: `mount_renames`, the rename of an administrator's mount unit file whose `Where=` passes through a base link into `/var` (read from `baseline.paths`): a `MountDecision` per mount or automount path: `Renamed` (the new name as `systemd-escape --path` writes it; each included copy rewritten on its own by `MountRename::rewrite`), `NameTaken` when the source host has a unit of that name, or `Kept` when the export cannot be sure (a `%` in `Where=`, copies that disagree, an automount or a mount unit with a same-stem automount in any state); `staged_writes` offers the renamed file and keeps the decisions in `StagedWrites::mount_renames`, which `unit_plan.rs` reads for the advisory and the enable (only a renamed file among the final `writes` is enabled)
- `configtree.rs`: the staged file tree. `staged_writes` is the one decision of which offered files the export writes, keyed by `Destination` (a normalized image path), with every withheld and refused offer; `is_staged` asks it. A file under a directory the base holds as a link (`baseline.paths`) is withheld as `UnderBaseLink` and staged under `base-links/`, which no `COPY` reads
- `baseline_fmt.rs` — Baseline comparison formatting
- `readme.rs` — Auto-generated README for output directory
- `advisory.rs`: the reports' advisories and reasons, all text from the catalog: `config_advisories`, `unit_advisories` (every units advisory, stored or computed, the full shadow's with its `FileCarriage` from `staged_writes`), `catalog_label`, `reason_sentence`; `repo_enabling.rs`: repository enablement
- `sensitivity.rs`: the `--no-redaction` and `--preserve` banners every report opens with, and the `-UNREDACTED` name marker (`export_stem`)
- `selinux.rs`: the SELinux section's render decisions. `image_mode` and `mode_lines` (the image's mode and its `sed`), `policy_run` (the comments, the module `COPY` and the one policy `RUN`, with the hazard and base-held decisions and the audit rows), `write_selinux_modules` (stages `selinux/modules/<name>.cil`, which both export paths call), and `fcontext_summaries` for the reports
- `sysusers.rs`: `sysusers/`, one `00-<name>.conf` per account name the plan declares because nothing else creates it (a fleet's same-named user goes in `01-<name>.conf`); `sysusers_files` gives each file's text and creation step, read by the Containerfile's System Accounts section and `verify-base.sh`; `write_sysusers_files`, which both export paths call
- `verify_base.rs`: `verify-base.sh`, the base check both export paths stage (`write_verify_base`) when the snapshot has a `baseline`, and the install `RUN` copies in and runs: the release note, the directories later `COPY` lines write into (`written_directories`, by `link_checked`'s walk), and the id section (`AccountChecks`): each pinned `sysusers/` file and each id a `chown` writes by number
- `tmpfiles_accounts.rs`: carried `tmpfiles.d` lines naming an account the ownership plan cannot give the image (unknown to NSS, an uncreatable system user, a local account neither path delivers, a refused name), for both audit reports and refine's `tmpfiles_missing_owners`, which the single-host and the fleet view both send (absent when empty) and `TmpfilesOwnerNotice` shows in Configuration Files with the catalog's `tmpfiles_owner_remedy` (the Containerfile gets only the ownership counts line); lines are parsed by `TmpfilesEntry` in `crates/core/src/types/storage.rs`, the one `tmpfiles.d` line parser, which unquotes and unescapes fields as systemd does.

**Section grouping:** `crates/pipeline/src/section_group.rs` — groups findings into report sections

**Fleet input snapshot:** `crates/pipeline/src/fleet_input.rs`: `load_snapshot`, the aggregate command's read of each input's snapshot through `archive::read_snapshot`; `FleetInputError` tells a reader refusal (`Archive`) from a snapshot that does not parse (`Parse`) or that load refuses (`Refused`), so the command can fail the run at once on a limit and list every other failure under `inputs refused:` before it fails

**Fleet payload store:** `crates/pipeline/src/fleet_payloads.rs`: `PayloadStore`, which the aggregate command fills from each input tarball's `unmanaged/` before the merge, in hostname order (a `read_archive` visitor: a keyed row's bytes are held only from a regular member at its path that hashes to its key; a mismatch or a link or directory there is a `PayloadWarning`; a member the reader refuses refuses that input, and a limit fails the run, under `archive-extraction-confinement.md`), then `record_held` sets `UnmanagedFile.bytes_held` on every input row and `write_fleet_store` writes the offered keys to `aggregate/unmanaged/<digest>` (`FLEET_PAYLOAD_STORE_DIR`) in the aggregate tarball. A keyed row no input held is not offered (`UnmanagedFile::is_offered`) and is withheld as `WithheldWhy::PayloadNotInInputs`. The same read holds each input's cached repo-less RPMs (`repoless-packages/<name>` for `render::repoless::carried_cached_rpms`, kept by name from the first holder and stored by digest; a missing, non-regular or differing copy is a `PayloadWarning`); `record_held` clears `repoless_cached` where no input held the RPM, and `write_fleet_rpms` writes the fleet's `repoless-packages/`

**Pipeline orchestration:** `crates/pipeline/src/orchestrate.rs`: `run_pipeline` chains collect, validate, redact, render and tarball. `finish_scan` is the scan's last snapshot change after redaction (repo-less cache annotation, then `decide_host`, then the reconciliation pass `settle_repo_ownership`), called by both `run_pipeline` and the scan command; nothing after it writes a disposition.

**Scan defaults:** `crates/pipeline/src/defaults/`: `fleet.rs` (`decide_fleet`: a fleet's defaults over `MergedFacts`, spec § 4.6's nine steps in order, the order, the facts and the writes here and the pure fleet rules in `core::defaults::rules`: nothing to carry, the winner, locks, machine state, content and presence exclusions, host agreement over each host's contribution, the context rules and `stock_tuned_profile`, unit state rows, then `settle_repo_ownership`; an item's winning row carries its one disposition and every other decided row is excluded with the same reason), `host.rs` (`decide_host`: fills each row's facts from the classifier, the install route, the auto-carriage class and the unit-owner holds, and writes core's result on decided rows a rule matched; configs, repo files, units and language environments first, packages last; a fleet snapshot is left alone) and `locks.rs` (`check_locks`, `LockViolation`, `LockedRow`: refine's lock check at load, resume and export, which writes nothing). Collectors write no default; refine computes none on any snapshot and refuses every op on a locked row. Inspector execution itself is `crates/pipeline/src/collect.rs`.

**Classifier:** `crates/pipeline/src/classify/`: `classify_packages`, `classify_configs`, `classify_services`, `classify_containers` and `classify_tuned`, each returning one `Classified { key, tag }` per row in the snapshot's row order, keyed by the row's natural key (`name.arch`, path, unit name, app id, active profile); the triage types (`TriageTag`, `TriageBucket`, `TriageReason`, `TriageAnnotation`, `Triage` and the aggregate bucket types) in `types.rs`; `TriageReason::anaconda_class` and `TriageTag::needs_review_cause`, the facts `decide_host` reads from a tag; the classifier writes no disposition

**Archive reader:** `crates/pipeline/src/archive/`: the one reader of inspectah tarballs. `mod.rs` holds `ArchiveLimits` (`SCAN`), `ArchiveError`, `read_archive` (streams every member once and applies every reader rule: one top directory, ordinary components, the link zones `LINK_ZONES`, no duplicates or members below a non-directory, one `inspection-snapshot.json` directly below the top, the stream, member-count and member-size limits, the end-of-archive marker, the stream drained to its end through every gzip member), `extract` (writes accepted members under a `StagingDir`), `read_snapshot` and `error_text` (an error with its causes, on one line); `confine.rs` holds the confinement primitives (`confined_rel`, `SeenPaths`, `create_confined_dir`, `BudgetReader`, `SourceReader`, `DeferredDirectoryModes`); `extension.rs` applies the GNU long-name, long-link and PAX records the reader walks as raw entries

**Build execution:** `crates/pipeline/src/build/`: `extract_context`, the build's extraction through the shared reader (`archive::extract` under `ArchiveLimits::SCAN`, a refusal a preflight failure; `--keep-context` extracts into `StagingDir::new_in` and renames to `build-<pid>`), RHEL pass-through detection, podman command construction

**Redaction engine:** `crates/pipeline/src/redaction/` — secret scrubbing patterns. The placeholders it writes are defined once in `crates/core/src/redaction.rs`: the numbered token `REDACTED_<KIND>_<N>` (`redaction_token` builds it, `redaction_tokens` is the one recognizer, `holds_redaction_token` its yes-or-no form) and the URL credential mask `[REDACTED]` (`URL_CREDENTIAL_MASK`). The engine, the kargs file in `render/configtree.rs`, `module_is_redacted` in core's SELinux types and the secrets review all read them from there, so the writer and its readers cannot drift. `references.rs` decides what is replaced of an assignment's value that is a variable or a command. `in_place.rs` lists what a `--no-redaction` scan leaves: the findings `redact()` makes on a copy, and those of the unmanaged files the bundler reads back.

## Refine web UI

**Location:** `crates/web/ui/src/`

React/TypeScript UI embedded into the Rust binary via `rust-embed`:
- `App.tsx` — top-level app shell
- `main.tsx` — entry point
- `components/` — React components
  - `aggregate/` — aggregate-specific views (variants, consensus, diff drawer)
  - Single-host components at top level (DecisionList, PackageList, ContainerfilePanel, etc.)
  - `LanguagePackageList.tsx` — Language Packages decision section (pip/npm/gem environments)
  - `UnmanagedFileList.tsx` — Unmanaged Files decision section (directory grouping, provenance signals)
  - `ServiceSection.tsx`, `UnitGroup.tsx`, `UnitOutcomeFilter.tsx`: the Systemd units section (single-host only) and its collapsible group and outcome filter bar; they render, and `unitOutcome.ts` decides row keys, outcomes, counts, groups, labels, what the filter and search show and the reveal plan, the group header's badge and name and which key presses a row ignores. The section's scoped styles in `App.css` hang off the `.inspectah-units-section` class, because the `.inspectah-decision-row` rules are shared with other sections and the fleet view: change the units section's layout there, never in the shared rules
  - `SystemTuningSection.tsx`: System Tuning section, the tuned decision rows, `KernelArgumentSection` and `SysctlPanel`
  - `KernelArgumentSection.tsx`, `KernelArgumentEditor.tsx`: a single host's kernel argument rows (switch, host and typed values, failure line) and the value editor that sends `EditVariant` and `DiscardVariant`; the rows' guard and kept failures come from `hooks/useKernelArgumentControls.ts`, which `MainContent` calls. A fleet row's `aggregate/VariantView.tsx` holds the same editor, with its guard and failures in `AggregateApp`
  - `SysctlPanel.tsx`, `sysctlCopy.ts`: the read-only sysctl panel and its copy, which mirrors `render/sysctl_report.rs` character for character
  - `RpmUploadModal.tsx` — Single-RPM upload modal; refuses only a name not ending in `.rpm`, shows the server's matched package and warns when it differs from the row's
  - `RpmBatchUploadModal.tsx` — Multi-RPM batch upload; sends every `.rpm` file and lists each file's outcome: the server's answer (matched, staged without a match, refused with its reason) or a request error such as `Failed to fetch`
  - `usePackageRpmUploads.tsx`: what a page's Packages section needs for RPM uploads (row states, toolbar button, both dialogs, removal), shared by the single-host and fleet pages
- `hooks/` — React hooks
  - `useRpmUpload.ts` — 5-state RPM upload row machine wired to POST /api/upload-rpm
  - `useKeyboard.ts`: keyboard shortcuts (number keys 1-8 jump to section groups from `/api/groups`; without groups, 1-9 jump to flat sections)
  - `useView.ts`, `useMutation.ts` — view data and mutation hooks
  - `useCurrentRow.ts`: the fleet lists' one row in the Tab order, and the parking of other rows' controls (see [refine-fleet-lists](refine-fleet-lists.md))
  - `useUnitsSectionState.ts`: the Systemd units section's state (filter, pins, collapse, reveal steps, tab stop, focus after a toggle); it calls `unitOutcome.ts` for every rule
- `catalog/`: `en.json` (a byte-equal copy of core's catalog, bundled) and `catalog.ts` (`catalogLabel`, `catalogSentence`, `formatList`, `isCatalogKey`), the one source of display text for reason and advisory wire keys; no component keeps its own label map. `sectionText.ts` is the React-only text for section and group names the API sends as keys only (`sectionName(id, serverText?)`, `subsectionName(sectionId, subsection)`: the entry here, else the server's text, else the id), with the sentences that go with them (the Mount points intro line, the empty-group line and per-section empty states); nothing in it is rendered by Rust
- `api/types.ts` — TypeScript types (LanguagePackageEnv, UnmanagedFileItem, ProvenanceSignals, RpmUploadRowState)
- `utils/` — utility functions
- `test-utils/` — test fixtures

Playwright end-to-end tests live beside `src/`, in `crates/web/ui/e2e/`.

**Backend API:** `crates/web/src/` — axum handlers for REST endpoints
  - `upload.rs` — `POST /api/upload-rpm` for repo-less RPM uploads (256 MiB RPM limit; the request-body limit adds 64 KiB for multipart framing)
  - `sysctl_view.rs`: `project_sysctl`, the sysctl panel DTOs projected from `sysctl_report` for single-host and aggregate views

## Refine logic

**Location:** `crates/refine/src/`

- `classify.rs`: builds the `Refined*` display rows from the pipeline classifier's result, adding ownership; decides nothing
- `session.rs` — Session state persistence and loading
- `aggregate/` — Aggregate-specific logic (classify, diff, variant operations)
- `normalize.rs`: `load_for_refine`, core's loader then the lock check (`defaults::locks::check_locks` in pipeline); refine writes no default on load, a single host's or a fleet's
- `autosave.rs` — Periodic auto-save during interactive triage
- `projection/` — Decision projection for renderer consumption; `scheduled.rs` sets each Scheduled Tasks row's outcome
- `tarball.rs`, `repo_index.rs` — Snapshot archive I/O
- `baseline_summary.rs`, `types.rs`: baseline summary, shared refine types; `group_state` is re-exported from core

## Tests

| Location | Type |
|----------|------|
| `crates/*/tests/` | Per-crate integration tests, built as one binary per crate (cli keeps `units_scan_test` as a second binary): `tests/main.rs` declares each file as a module (`autotests = false`); run one file with `cargo test -p <package> --test integration <file stem>::`, and cli's `units_scan_test` with `cargo test -p inspectah-cli --test units_scan_test`. See [integration-test-layout](integration-test-layout.md) |
| `crates/cli/tests/units_scan_test.rs` | The units section through the scan path on collector-built hosts, then render, refine and the fleet merge; hosts come from the `UnitHost` builder in `crates/cli/tests/support/unit_hosts.rs` |
| `crates/cli/tests/staged_writes_parity_test.rs` | The scan and refine exports stage the same files from one snapshot |
| `crates/collect/tests/units_test.rs` | The units inspector over `MockExecutor` |
| `crates/pipeline/tests/unit_plan_test.rs` | `plan_units` and the unit state section on hand-built `UnitSection`s |
| `crates/pipeline/tests/kernel_rows_support.rs` | `kernel_with_rows`: a hand-built kernel section with the argument rows `decide_host` writes for its `cmdline`, since kargs.d is built from the rows. Also compiled into web's tests with `#[path]` |
| `crates/pipeline/tests/js/` | Node built-in test runner tests of the HTML report's `assets/report.js` against a DOM stub; `report_js_test.rs` runs them with `node --test`, so `cargo test` does, and run alone with `node --test crates/pipeline/tests/js/report_filter.test.mjs` |
| `crates/web/ui/e2e/` | Playwright browser tests (React UI). The single-host presets' and the aggregate fixtures under `e2e/fixtures/` are recorded from the real router by `e2e_fixtures_test`; the few still written by hand are named in `e2e-fixtures-are-hand-maintained.md`. |
| `crates/web/ui/src/**/__tests__/` | Vitest unit tests (React components and hooks) |
| `tests/e2e/fixtures/` | Fixture tarballs (`factor-topology/`); no test code at the top level |
| `testdata/` | Fixtures for integration tests |

**Mock executor:** Test doubles with deterministic output keyed by `cmd + " " + args.join(" ")`.
See `mock-executor-key-format.md`.

## Documentation

**Location:** `docs/`

Diataxis structure for GitHub Pages:
- `docs/explanation/` — Explanatory deep-dives
- `docs/how-to/` — Task-oriented guides
- `docs/tutorials/` — Learning-oriented walkthroughs
- `docs/reference/` — API/command reference
- `docs/diagrams/` — D3 interactive diagrams
- `docs/contributing/` — Contributor guides

**Process docs:** `process-docs/` — specs, plans, skills (internal, not published)
  - `process-docs/skills/` — Non-obvious patterns and gotchas (this file)
  - `process-docs/release-notes/` — Per-release notes, `release-notes-<version>.md`
  - `process-docs/specs/` — Design specs
  - `process-docs/plans/` — Implementation plans

## Completions

**Location:** `completions/`

Checked-in shell completion scripts:
- `completions/inspectah.bash`
- `completions/inspectah.zsh`
- `completions/inspectah.fish`

`crates/cli/tests/completions_sync_test.rs` fails unless each file equals what `inspectah completions <shell>` prints; see [completions-are-checked-in-and-sync-tested](completions-are-checked-in-and-sync-tested.md). The RPM does not install these files. `packaging/inspectah.spec` generates its own from the built binary with the hidden `inspectah completions <shell>` subcommand.

## Gotchas

- **Attribution style** — LLM-assisted commits include `Assisted-by: <tool> (<model>)`. No other identifiers.
- **Build script version:** `crates/cli/build.rs` stamps version metadata at compile time. Don't manually update version strings in code.
- **Schema versioning:** Snapshot JSON has a `schema_version` field that MUST be bumped when a change alters what the snapshot serializes, though a new `Option` field with `#[serde(default)]` or a new `SectionData` variant does not. See `snapshot-schema-versioning.md`.
- **Package identity is `name.arch`** — Never use bare package names. See `package-identity-is-name-dot-arch.md`.
- **Clippy clean is one command:** `cargo clippy --workspace --all-targets -- -D clippy::all`, run identically by the pre-commit hook and CI. See `full-workspace-verification-gates.md`.
- **Every gate is fast** — measured on an M3 Pro: a from-scratch `cargo clean` plus build plus the full 3010-test suite is two to two and a half minutes, and the pre-commit hook on a realistic change is about a minute to a minute and a half (measured 2026-11-08). There is no per-binary startup idle. A run that has not returned in a few minutes is a hang, not a slow build; check `ps` elapsed time instead of waiting. `target/` grows (3.8 GB clean, 36 GB when neglected), and a periodic `cargo clean` is cheap maintenance. See `full-workspace-verification-gates.md`.
