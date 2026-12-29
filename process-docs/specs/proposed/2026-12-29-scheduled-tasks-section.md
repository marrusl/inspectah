# Scheduled Tasks: Say What the Image Does with Each Task

| Field | Value |
|---|---|
| Date | 2026-12-29 |
| Status | Proposed. The parts in § 5 wait for a real-host test. |
| Release | 0.9.1-beta.5 (Mark Russell, 2026-12-29) |
| Decision it implements | inspectah does not convert cron jobs to systemd timers, by default or on request. The jobs stay in cron (Mark Russell, 2026-12-29). |
| Scope | The single-host refine page, carrying personal crontabs, and removing the conversion everywhere. The layout of the fleet page and of the HTML report is out of scope. |
| Evidence | **Measured:** images built from RHEL 9 and RHEL 10 hosts, booted as containers. **Read:** code at `7e5ccdf80`. **Seen:** the RHEL 10 fixture `testdata/fixtures/gate-b/rhel10-single.json`. **Inferred** claims are marked. The page was not opened in a browser. |

## 1. What the page is for

The page answers one question for each task on this host: **what happens to it in the image?** Today it is a flat list of cron files, timers and at jobs, more than half of them from packages, and no row answers that.

**Why there is no conversion.** Cron is installed and running in the built image, so a cron file copied there already works: it ran every valid job tested, as the right user. A timer made from the same file ran the job a second time, always as root.

**What the operator can decide.** A cron file under `/etc` has its include switch in Configuration Files, and a timer has its rows there and in Systemd units. This page links to them and does not repeat them. The exception is a **personal crontab** (`/var/spool/cron/<user>`), which has no row anywhere else, so its switch is here.

## 2. The page

The RHEL 10 fixture's rows. `[on]` is a switch, `->` is a link.

```
Scheduled Tasks                                                            h2
What happens to this host's scheduled tasks in the image. Cron jobs stay in
cron. To leave out a cron file, exclude it in Configuration Files.

CRON JOBS                                                                  h3
/etc/cron.d/backup-daily                          -> Configuration Files
  Copied to the image, where cron runs it as it does on this host.
    0 2 * * *      root      /usr/local/bin/backup.sh >> /var/log/...
/etc/crontab                                      -> Configuration Files
  Copied to the image, where cron runs it as it does on this host.
    30 2 * * *     root      /usr/bin/logrotate /etc/logrotate.conf
/etc/cron.daily/cleanup.sh             daily      -> Configuration Files
  Copied to the image, where cron runs it as it does on this host.
/var/spool/cron/appuser                                             [on]
  Written to the image as /etc/cron.d/crontab-appuser.
  Runs as appuser. That user is created when the machine is provisioned,
  and cron skips these jobs until then.           -> Users & Groups
    */15 * * * *   appuser   /opt/myapp/scripts/health-check.sh

AT JOBS                                                                    h3
touch /tmp/driftify-at-probe           queued by opsadmin
  (Not carried) If the image still needs this job, add it to cron or write
  a systemd timer. The Containerfile lists the command in a FIXME.

LOCAL TIMERS                                                               h3
myapp-report.timer                     daily      -> Configuration Files
  Copied to the image and enabled.                -> Systemd units
driftify-backup.timer                  03:00      -> Configuration Files
  Copied to the image, not enabled. It was not enabled on this host.

> From packages  17                                             h3, collapsed
```

**Groups,** in this order. A group with no rows is not shown.

| Group (subsection id) | Holds |
|---|---|
| Cron jobs (`cron`) | Every cron file and personal crontab that is not in "From packages" |
| At jobs (`at`) | At jobs |
| Local timers (`local_timers`) | Timers whose `source` is `local` |
| From packages (`from_packages`) | Timers whose `source` is `vendor`, and package-owned cron files with no Configuration Files row (`0hourly`, `0anacron`, an unedited `crontab`). Collapsed, with a count. |

**Job lines** show the schedule, user and command as the file has them. A file with more than five shows five and a "Show N more" button. A script directory row shows its period instead.

## 3. What each row says

(Label) is a compact outline PatternFly `Label`. "Not carried" is grey, as in Systemd units (`unitOutcome.ts`). "Nothing runs it" is orange, because the operator can fix it. Everything else is plain text.

### 3.1 Cron files and personal crontabs

The first match wins.

| Case | Text |
|---|---|
| Cron file left out or withheld | Left out. See its row in Configuration Files. |
| Cron file the scan did not collect | (Not carried) The scan could not collect this file. |
| Personal crontab switched off | Left out. Turn this on to carry its jobs. |
| Personal crontab that cannot be carried | (Not carried) plus one reason from § 4 |
| Copied, but `cronie` is not in the image | (Nothing runs it) It is copied, but the image does not install `cronie`. |
| Copied, but `crond.service` is disabled or masked | (Nothing runs it) It is copied, but `crond.service` is not enabled in the image. |
| Cron file, copied | Copied to the image, where cron runs it as it does on this host. |
| Personal crontab, written | Written to the image as `{path}`. |

A "Nothing runs it" row links to the `cronie` row in Packages or the `crond.service` row in Systemd units, when there is one.

**The job's user.** Cron skips a job whose user does not exist, and by default the export creates local users at provisioning, not in the image. While Users & Groups creates local users at provisioning, a row that cron runs gets one more line for each user its jobs name that the export creates, in `cron.d` files as well as personal crontabs:

> Runs as `{user}`. That user is created when the machine is provisioned, and cron skips these jobs until then.

It links to Users & Groups. When local users are created in the image, the line is not shown. There is no "left out" case: on a single host no local user can be left out.

### 3.2 Other rows

| Row | Text |
|---|---|
| At job | (Not carried) If the image still needs this job, add it to cron or write a systemd timer. The Containerfile lists the command in a FIXME. |
| Local timer, enabled | Copied to the image and enabled. |
| Local timer, not enabled on the host | Copied to the image, not enabled. It was not enabled on this host. |
| Local timer, unit row excluded | Copied to the image, not enabled. It is excluded in Systemd units. |
| Local timer, file left out | Left out. See its row in Configuration Files. |
| From packages, one line for the group | These come with packages. The image has each one whose package it has. |

**Files cron ignores.** crond skips some names in `/etc/cron.d`, such as `*.rpmsave`. The collector stops listing them as cron files. They keep their Configuration Files row. A script in `cron.daily` that is not executable gets no text of its own: it is copied with its mode, so it is skipped in the image as it is on the host.

## 4. Carrying personal crontabs

`/var/spool/cron/appuser` becomes `/etc/cron.d/crontab-appuser`, included by default.

- **Rewrite:** the user's name goes after the schedule (five fields, or one `@` word) on each job line. Variables, comments and blank lines stay as they are. The first line is `# From /var/spool/cron/appuser`.
- **Mode:** `root:root`, `0600`. The original is private to its user, and a world-readable copy would expose it.
- **Secrets:** the content goes through the same redaction as a configuration file, and the secrets list names the source path.
- **All or nothing:** the file is written whole or not carried.

| Reason | Text after "Not carried" |
|---|---|
| `unreadable` | The scan could not read this crontab. |
| `line_not_understood` | Line {line} could not be read as a job. Add these jobs to a file in `/etc/cron.d`, with `{user}` after each schedule. |
| `name_taken` | This host already has `{path}`. Add these jobs to it, with `{user}` after each schedule. |
| `hosts_differ` (fleet only) | The hosts have different crontabs for `{user}`. |

**Containerfile.** A carried crontab adds nothing: the file arrives with the existing `COPY` of `/etc`. One that is not carried gets one line under Scheduled Tasks, so that someone who never opens refine sees it: `# FIXME: the crontab of appuser is not carried: line 4 could not be read as a job`. One the operator switched off gets no line. The local timer comments and the at job FIXME stay, with "Convert to systemd timers or cron" changed to "Add to cron or write a systemd timer".

## 5. What depends on the real-host test

Everything that can change with the result is here.

| The test must show | If it does not |
|---|---|
| A rewritten file runs each job as its user, with the same `HOME`, shell and variables, at mode `0600` and with SELinux enforcing | § 4 is not built. Every personal crontab is "Not carried" with the text below, its switch is not drawn, and the Containerfile line is `# FIXME: the crontab of appuser is not carried`. |
| A job whose user is created after crond has started begins to run without a restart | "and cron skips these jobs until then" becomes "and cron skips these jobs until then. Restart `crond.service` after the user is created." |

**Fallback text:** (Not carried) Personal crontabs do not reach the image. To keep these jobs, add a file to `/etc/cron.d` with `{user}` after the schedule on each job line.

## 6. Existing behavior

| Behavior | On this page |
|---|---|
| Place in the sidebar | Unchanged: Services & Scheduling. |
| Sidebar count | Same rule, the number of switches: one per personal crontab that can be carried, 1 on the RHEL 10 fixture. With none it is 0, which marks the section as needing no decision. |
| Exclude all | Switches off the personal crontabs and nothing else. With none, the menu is not offered, by the existing `batch_exclude_targets` rule. |
| Undo, redo | The switch sends `SetInclude` on `CronJob`, through `usePendingGuard`. The op is refused for any path that is not a personal crontab. |
| Global search | Every row, by path, user, schedule or command. A result in "From packages" opens the group in the same render, as `MachineStateGroup` does. |
| Deep links | `#scheduled_tasks` and the `cron:`, `timer:`, `timer-instance:` and `at:` row ids are unchanged. |
| Links out | "Configuration Files" opens and focuses that file's row (`navigateToConfig`). No link when there is no row. |
| Empty page | The existing empty state. With only package rows, the intro and the collapsed group. |

## 7. Keyboard, screen reader and layout

- **On opening the section,** focus goes to the `h2` (add `scheduled_tasks` to `HEADING_FOCUS_SECTIONS`).
- **Tab order** is reading order: each row's switch, links, then "Show N more". Rows are `tabIndex={-1}`, for reveal only. Collapsed rows are `hidden`.
- **Headings and lists:** `h2`, then one `h3` per group. Each group is a list named by its heading, and each file's jobs are a list named "Jobs in {path}". "From packages" is an `h3` holding a button with `aria-expanded` and `aria-controls`.
- **Switch:** `DispositionControl`, named "Carry {path}" and described by the row's outcome text. Links name their row, for example "/etc/crontab in Configuration Files". DOM ids come from row indexes, not host text.
- **After a change,** one polite live region says the new outcome with its path. Nothing is announced on load.
- **Focus after the switch's request settles** goes back to the switch, but only if no other element took focus while the request ran. `RepoBar` already works this way.
- **The same rule for two existing groups.** `NotCarriedGroup` checks only where focus is when the request settles, and `MachineStateGroup` does not check at all, so either can take focus from an operator who has moved on. Fix both with this page: any focus elsewhere while the request runs cancels the return, and in `NotCarriedGroup` also the move to the next row.
- **After "Show N more",** focus goes to the first newly shown job line.
- **Narrow desktop widths:** commands wrap and are never cut off; the mock-up shortens one to fit. Links wrap under the path.
- **PatternFly:** `Content`, `Label`, `Button`, `Switch`, and the existing `inspectah-context-*` classes. No new tokens.

## 8. Data the page needs

`/api/snapshot/sections` is fetched once, and `/api/view` comes back after every op, so anything an op can change goes in the view.

| Where | Field |
|---|---|
| Snapshot, `CronJob` (schema bump) | `jobs[]`: `schedule`, `user`, `command`, redacted. For a personal crontab also `user` and the redacted `content`, or a typed reason it cannot be carried. |
| Sections, `scheduled_tasks` | The four subsections of § 2, ids only. Cron rows add `jobs`, `period`, `config_path` when a config row exists. |
| View, `cron_files[]` | `path`, `outcome` (one kind per row of § 3.1, with its `path`, `line` or `user` fields) and `provisioned_users[]` (names). A personal crontab adds `disposition`, `level`, `advisories`. |
| View, `local_timers[]` | Row id and `outcome`: `enabled`, `not_enabled_on_host`, `unit_excluded`, `left_out`. |

The server works out each outcome from the export as it stands: the stager's writes, `export_installs` and the base package list for `cronie`, the unit plan for `crond.service`, and the local users with their delivery. Outcomes are tagged enums in `crates/core`, with their sentences in both copies of `en.json`. The intro, group names and group line go in `sectionText.ts`.

## 9. Removing the conversion

Found by searching the tree for the types, fields, ops, reason, comments and generated names. Paths are under `crates/` unless they start elsewhere.

### 9.1 What goes

**collect**
- `src/inspectors/scheduled.rs`: `cron_to_on_calendar` and its helpers, `make_timer_service`, `make_reboot_advisory`, `period_schedule`, and every push to `generated_timer_units`. `parse_cron_entries` stays, filling `jobs`.
- `tests/scheduled_test.rs`

**core**
- `src/types/scheduled.rs`: `GeneratedTimerUnit`, `ScheduledTaskSection::generated_timer_units`
- `src/defaults/reasons.rs`, `src/defaults/rules.rs`, `src/catalog/en.json`, `src/catalog/tests.rs`: `CronJobExcluded` and its catalog entry
- `src/aggregate/facts.rs`, `src/aggregate/merge.rs`: `RowKind::GeneratedTimer` and the merge
- `tests/aggregate_merge_test.rs`, `tests/disposition_test.rs`

**pipeline**
- `src/defaults/reconcile.rs` (the whole file), `src/defaults/mod.rs`, `src/defaults/fleet.rs`, `src/orchestrate.rs`: `exclude_timers_of_excluded_cron_jobs`
- `src/render/configtree.rs`: `StagedFileKind::GeneratedUnit`, the cron half of `generated_unit_groups`, and the rule for two cron units of one name
- `src/render/unit_plan.rs`: `GeneratedSource::Cron`, `UnitPlan::scheduled`, the cron half of `plan_generated`
- `src/render/containerfile.rs`: the section's `COPY config/etc/systemd/system/`, "Converted from cron", the `@reboot` comment, the enables, `refused_generated_name_fixme`
- `src/render/audit.rs`: generated units in the timer count, the `@reboot` warning
- `src/render/report.rs`, `src/render/report_data.rs`, `templates/report/scheduled.html`: the Generated Timer Units table, its rows and its share of the count
- `src/render/secrets.rs`, `src/redaction/engine.rs`: the `generated:` path prefix and the scan of generated unit text. The command scan moves to `jobs`.
- `src/render/mod.rs`, `src/render/tarball.rs`, `src/render/ownership.rs`: the field inventory, tests and a comment
- `tests/`: `configtree_single_source_test.rs`, `decide_fleet_test.rs`, `instruction_injection_test.rs`, `no_guard_invariant_test.rs`, `redaction_2c_surfaces_test.rs`, `redaction_vendor_tokens_test.rs`, `smoke_render_2c.rs`, `unit_plan_test.rs`

**refine**
- `src/types.rs`: `ItemId::GeneratedTimer`
- `src/session.rs`: `validate_generated_timer`, the op's apply arm, the cron job's cascade to its units, the reconcile call. `validate_cron_job` changes to accept personal crontabs only.
- `src/projection/types.rs`, `decisions.rs`, `reference.rs`: `GeneratedTimerView`, the scheduled variant of `GeneratedRowView`, `ScheduledSource::GeneratedTimer`, and the views and rows built from them
- `tests/`: `autosave_test.rs`, `serde_test.rs`, `session_test.rs`

**web**
- `src/web_types.rs`, `src/adapter.rs`: `GeneratedTimerDto`, `generated_timers`, `ContextItem::generated_timer`, the `generated:` row ids
- `src/handlers.rs`: both scheduled loops in `batch_exclude_ops`. One over personal crontabs replaces them.
- `src/aggregate_handlers.rs`: the include control on fleet cron rows that are not personal crontabs. It would change nothing.
- `tests/`: `aggregate_api_test.rs`, `api_test.rs`, `contract_snapshots.rs`, `decision_surface_test.rs`, `fixture_round_trip_test.rs`, `row_families.rs`, `system_tuning_fixtures_test.rs`, `units_presets.rs`

**web/ui** (under `crates/web/ui/src/`)
- `api/types.ts`, `catalog/en.json`, `components/Sidebar.tsx`, `components/aggregate/AggregateItemRow.tsx`, `App.tsx` (a comment)
- `components/MainContent.tsx`: `scheduledDeclined`, the generated failure state, `controlFor` and `declinedFor`
- `test-utils/emptyView.ts`, `test-utils/recordedRows.ts`
- Delete `__tests__/GeneratedTimerControl.test.tsx`. Edit the tests that use the type or a mock `generated_timers`: `ScheduledRowIds`, `noSystemdTimerItemId`, `App.routing`, `client`, `useMutation`, `useView`, `DecisionSections`, `EmptyStates`, `ExportDialog`, `FocusAndNavigation`, `MainContent.config-advisories`, `MainContent.declined-generated`, `MainContent.not-carried`, `MainContent.shadowed-configs`, `PendingGuards`, `ServiceSection`, `Sidebar`, `TunedSection`.

**cli**
- `src/commands/scan.rs` (a comment)
- `tests/decide_host_test.rs`, `tests/staged_writes_parity_test.rs`, `tests/units_scan_test.rs`, `tests/support/unit_hosts.rs`

**Fixtures:** 83 recorded files hold the removed fields: 15 snapshots in `web/tests/snapshots/`, 42 files in `web/ui/e2e/fixtures/`, 25 in `web/ui/src/__tests__/fixtures/system-tuning/`, and `testdata/fixtures/gate-b/rhel10-single.json`. Also the Gate B Containerfile snapshot in `pipeline/tests/snapshots/`, which names the four timers, and `catalog-render.json` in `web/ui/src/__tests__/fixtures/contract/`, which holds the removed reason. Most hold only an empty `generated_timers`. Re-record what the tests write; `e2e-fixtures-are-hand-maintained.md` says which are edited by hand.

**Docs**
- User docs: `docs/explanation/migration-model.md` (a cron job becoming a timer is no longer a decision), `docs/reference/inspector-coverage.md`, `docs/reference/snapshot-schema.md`, `docs/reference/triage-classification.md`
- Skills in `process-docs/skills/`: `carried-file-ownership.md`, `codebase-layout.md`, `containerfile-value-quoting.md`, `e2e-fixtures-are-hand-maintained.md`, `etc-systemd-system-ownership.md`, `index.md`, `redaction-owns-the-snapshot-object.md`, `scan-defaults.md`, `service-omission-model.md`, `unit-state-correctness.md`, `web-disposition-contract.md` (§ 1b), `web-ui-direct-request-guard.md`

### 9.2 What must keep working

- Cron files are still listed, and still copied by their Configuration Files rows. No `/etc` cron file changes in the export.
- `flatpak-provision.service` is also a generated unit. `GeneratedNameCollision`, `generated_declined`, `GeneratedSource::FlatpakProvisioning` and `declined_generated` stay for it, and it is still copied before it is enabled.
- A local timer's file, enable and comments, and its link to its unit row.
- Secrets in cron commands are still found and redacted.
- Older snapshots and saved sessions are not converted. The schema version goes up, and the changelog has one entry: `**Breaking:** cron jobs are no longer converted to systemd timers`, saying that they stay in cron, that personal crontabs now go to `/etc/cron.d`, and to re-scan.

### 9.3 Order

1. **Removal and personal crontabs, in one landing.** Today only the generated timer carries a personal crontab's jobs, so removing it alone would drop them without a word. If the test in § 5 fails, this landing carries the "Not carried" row and Containerfile line instead.
2. **The page,** with the focus fix in the two existing groups.

Both go in 0.9.1-beta.5.

## 10. Acceptance

1. An export of the RHEL 10 fixture has no `cron-*` unit file, no `Converted from cron` line, and `etc/cron.d/crontab-appuser` whose job line reads `*/15 * * * * appuser ...`.
2. On a booted image built from a RHEL 9 and a RHEL 10 host, a job in `cron.d` and one in a personal crontab each run once per scheduled time, as their own user.
3. A personal crontab with `PATH=`, a comment, an `@daily` job and a `*/15` job keeps all four lines, and only the job lines gain the user.
4. A personal crontab with one line that is not a job is absent from the export, and both the page and the Containerfile name the line.
5. A password in a personal crontab's command appears nowhere in the export, the snapshot or `/api/view`.
6. On the RHEL 10 fixture the page shows 4 cron rows with 1 switch, 2 local timers and a collapsed "From packages" with 17 rows. The sidebar count is 1.
7. Excluding `cronie` in Packages changes all 4 cron rows to "Nothing runs it" without a reload, and one Undo changes them back.
8. Choosing to create local users in the image, in Users & Groups, removes the "Runs as `appuser`" line without a reload. Undo brings it back.
9. "Exclude all" switches off the personal crontab and no Configuration Files row. On a host with no personal crontab the menu is not offered.
10. Press a switch on this page, in Not carried and in Machine state, then move focus elsewhere before the request settles: focus stays where it was moved.
11. Global search for `fstrim` opens "From packages" and focuses the row.
12. The page passes axe, and a keyboard-only pass follows § 7.
13. A host with Flatpaks and no cron jobs still copies and enables `flatpak-provision.service`.
14. A search of `crates/` for `GeneratedTimer`, `generated_timer`, `cron_job_excluded` and `cron_to_on_calendar` finds nothing.

## 11. Later

Section search on this page, the same grouping in the HTML report, and outcomes on the fleet page.
