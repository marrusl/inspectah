# Scheduled Tasks: Say What the Image Does with Each Task

| Field | Value |
|---|---|
| Date | 2026-12-29 |
| Status | Proposed. § 5 lists what still has to be checked on a real host. |
| Release | 0.9.1-beta.5 (Mark Russell, 2026-12-29) |
| Decisions it implements | inspectah does not convert cron jobs to systemd timers, by default or on request. A personal crontab is carried unchanged, as a personal crontab (Mark Russell, 2026-12-29). |
| Scope | The single-host refine page, carrying personal crontabs, and removing the conversion everywhere. The layout of the fleet page and of the HTML report is out of scope. |
| Evidence | **Measured:** RHEL 9 and RHEL 10 images, booted as containers for § 1 and on virtual machines, with hand-written files, for § 4. **Read:** code at `d360a8159`. **Seen:** the RHEL 10 fixture `testdata/fixtures/gate-b/rhel10-single.json`. **Inferred** claims are marked. The page was not opened in a browser. |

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
  Copied to the image as appuser's crontab. Cron runs its jobs as appuser.
  appuser is created when the machine is provisioned. Until then, cron
  skips these jobs.                               -> Users & Groups
    */15 * * * *             /opt/myapp/scripts/health-check.sh >> ...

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

**Job lines** show the schedule, user and command as the file has them. A personal crontab has no user column. A file with more than five jobs shows five and a "Show N more" button. A script directory row shows its period instead.

## 3. What each row says

(Label) is a compact outline PatternFly `Label`. "Not carried" is grey, as in Systemd units (`unitOutcome.ts`). "Nothing runs it" is orange, because the operator can fix it. Everything else is plain text.

### 3.1 Cron files and personal crontabs

The first match wins.

| Case | Text |
|---|---|
| Cron file left out or withheld | Left out. See its row in Configuration Files. |
| Cron file the scan did not collect | (Not carried) The scan could not collect this file. |
| Personal crontab that cannot be carried | (Not carried) plus one reason from § 4.2 |
| Personal crontab switched off | Left out. Turn this on to carry its jobs. |
| Copied, but `cronie` is not in the image | (Nothing runs it) It is copied, but the image does not install `cronie`. |
| Copied, but `crond.service` is disabled or masked | (Nothing runs it) It is copied, but `crond.service` is not enabled in the image. |
| Cron file, copied | Copied to the image, where cron runs it as it does on this host. |
| Personal crontab, copied | Copied to the image as `{user}`'s crontab. Cron runs its jobs as `{user}`. |

A "Nothing runs it" row links to the `cronie` row in Packages or the `crond.service` row in Systemd units, when there is one.

**When the user is not in the image yet.** By default the export creates local users at provisioning, not in the image. While Users & Groups does that, a row that cron runs gets one more line for each such user its jobs name, in `cron.d` files as well as personal crontabs, with a link to Users & Groups:

> `{user}` is created when the machine is provisioned. Until then, cron skips these jobs.

If one of that user's jobs is `@reboot`, the line goes on: "An `@reboot` job runs at the first boot after the user exists." When local users are created in the image, neither is shown. `root` never gets the line.

### 3.2 Other rows

| Row | Text |
|---|---|
| At job | (Not carried) If the image still needs this job, add it to cron or write a systemd timer. The Containerfile lists the command in a FIXME. |
| Local timer, enabled | Copied to the image and enabled. |
| Local timer, not enabled on the host | Copied to the image, not enabled. It was not enabled on this host. |
| Local timer, unit row excluded | Copied to the image, not enabled. It is excluded in Systemd units. |
| Local timer, file left out | Left out. See its row in Configuration Files. |
| From packages, one line for the group | These come with packages. The image has each one whose package it has. |

**Files cron ignores.** crond skips some names in `/etc/cron.d`, such as `*.rpmsave`. The collector stops listing them as cron files. They keep their Configuration Files row.

## 4. Carrying personal crontabs

The crontab goes into the image byte for byte (§ 4.3 has the one exception), and a `tmpfiles.d` line copies it to `/var/spool/cron` at boot if the machine has no crontab for that user. Kept as a personal crontab, it runs in the same SELinux context as on the host, and `crontab -l` and `crontab -e` still work.

### 4.1 What the export writes

A host with personal crontabs for `alice` and `bob` gets these Containerfile lines:

```
# === Scheduled Tasks ===
# Personal crontabs, copied to /var/spool/cron at boot: alice, bob
COPY config/usr/share/inspectah/crontabs/ /usr/share/inspectah/crontabs/
COPY config/usr/lib/tmpfiles.d/inspectah-crontabs.conf /usr/lib/tmpfiles.d/
```

and this `inspectah-crontabs.conf`:

```
C /var/spool/cron/alice 0600 root root - /usr/share/inspectah/crontabs/alice
C /var/spool/cron/bob 0600 root root - /usr/share/inspectah/crontabs/bob
```

A host with none, or with every one switched off, gets no line, no file and no directory, and no section unless it has local timers or at jobs.

- **Owner:** always `root`. Cron refuses a crontab owned by the wrong uid, so the user's uid is never written.
- **Mode:** each file under `crontabs/` is staged at `0600`, because `0644` would let every user on the machine read it. The stager's default for generated files is `0644`, so this must be set.
- **Where it is written:** after `write_config_tree`, beside `write_users_tmpfiles`, in both export paths. The files then add no `COPY config/usr/ /usr/`.
- **The switch** is per crontab and on by default, for `root` and every other user. It does not follow the user: on a single host no user can be left out, and if a fleet leaves one out, cron skips that crontab until the user exists.

The local timer comments and the at job FIXME stay, with "Convert to systemd timers or cron" changed to "Add to cron or write a systemd timer".

### 4.2 What cannot be carried

| Reason | Text after "Not carried" |
|---|---|
| `unreadable` | The scan could not read this crontab. |
| `name_refused` | inspectah does not write the user name `{user}` into a build file. Add this crontab to the image yourself. |
| `hosts_differ` (fleet only) | The hosts have different crontabs for `{user}`. |

`unreadable` covers a failed read, a file over 1 MB and text that is not UTF-8. `name_refused` is a name `AccountName` rejects, such as `alice@example.com`. Each one gets a line under Scheduled Tasks, for someone who never opens refine: `# FIXME: the crontab of appuser is not carried: the scan could not read it`. One the operator switched off gets no line.

### 4.3 A crontab that holds a credential

Today only the job commands are redacted, in the generated units. The crontab's text is not in the snapshot. Now the whole text is, so redaction scans all of it, variable lines included, under `/var/spool/cron/<user>`.

It is then treated as a configuration file is: it stays included, the export carries the placeholder in place of the password, and the job line on the page shows that placeholder. An unresolved hint shows the existing `unresolved_redaction_hint` label and sentence. The Containerfile gets no line of its own for either. `secrets-review.md` lists the crontab with one new advice line:

> Carried in the image with placeholders in place: on each machine, put the real values in with `crontab -u {user} -e`. An image upgrade keeps that change.

### 4.4 User docs

`docs/how-to/review-and-refine.md` gets a section, "Review scheduled tasks", that says what the page leaves out: a crontab the user deletes comes back at the next boot, and a changed crontab in a later image does not reach a machine that already has one. `docs/reference/output-artifacts.md` lists the two new paths.

## 5. Still to check on a real host

Measured on both releases with hand-written files: jobs run as the right user, a user created after boot is picked up within a minute with no restart, an existing file is kept, and a deleted one returns. Not measured:

| Check | If it fails |
|---|---|
| An image built from inspectah's own export, with `cronie` installed by `dnf` in that build, runs a crontab for `root` and for an ordinary user, each job once per scheduled time | Fix before release |
| With the source at `0600` in the image, the copy still happens and an ordinary user cannot read the source | Fix before release. Do not fall back to `0644`. |
| A machine with no `/var/spool/cron`, switched to an image that has `cronie` and a crontab: jobs run, `crontab -e` works, and the directory is `0700 root root` | Add `d /var/spool/cron 0700 root root -` as the first line of `inspectah-crontabs.conf` |
| An `@reboot` job in a personal crontab, with the user created after boot, runs at the next boot (read in cronie's source, measured only for `/etc/cron.d`) | Correct the sentence in § 3.1 |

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
| Snapshot, `CronJob` (schema bump) | For a personal crontab only: its redacted text, or `unreadable`, or `hosts_differ`. |
| Sections, `scheduled_tasks` | The four subsections of § 2, ids only. Cron rows add `jobs[]` (`schedule`, `user`, `command`), `period`, and `config_path` when a config row exists. |
| View, `cron_files[]` | `path`, `outcome` (one kind per row of § 3.1, with its `user` or `reason` fields) and `provisioned_users[]` (`name`, `has_reboot_job`). A personal crontab adds `disposition`, `level`, `advisories`. |
| View, `local_timers[]` | Row id and `outcome`: `enabled`, `not_enabled_on_host`, `unit_excluded`, `left_out`. |

The server reads `jobs[]` from text already in the snapshot and already redacted: the crontab's own, or the cron file's in its Configuration Files entry. No job is stored or redacted twice.

The server works out each outcome from the export as it stands: the stager's writes, `export_installs` and the base package list for `cronie`, the unit plan for `crond.service`, and the local users with their delivery. Outcomes are tagged enums in `crates/core`, with their sentences in both copies of `en.json`. The intro, group names and group line go in `sectionText.ts`.

## 9. Removing the conversion

Found by searching the tree for the types, fields, ops, reason, comments and generated names. Paths are under `crates/` unless they start elsewhere.

### 9.1 What goes

- **collect** `src/inspectors/scheduled.rs`: `cron_to_on_calendar` and its helpers, `make_timer_service`, `make_reboot_advisory`, `period_schedule`, and every push to `generated_timer_units`. The line parser moves to `core`, for the server's `jobs[]` and for the inspector's credential hints, which stay.
- **core** `src/types/scheduled.rs`: `GeneratedTimerUnit`, `ScheduledTaskSection::generated_timer_units`
- **core** `src/defaults/reasons.rs`, `src/defaults/rules.rs`, `src/catalog/en.json`, `src/catalog/tests.rs`: `CronJobExcluded` and its catalog entry
- **core** `src/aggregate/facts.rs`, `src/aggregate/merge.rs`: `RowKind::GeneratedTimer` and the merge
- **pipeline** `src/defaults/reconcile.rs` (the whole file), `src/defaults/mod.rs`, `src/defaults/fleet.rs`, `src/orchestrate.rs`: `exclude_timers_of_excluded_cron_jobs`
- **pipeline** `src/render/configtree.rs`: `StagedFileKind::GeneratedUnit`, the cron half of `generated_unit_groups`, and the rule for two cron units of one name
- **pipeline** `src/render/unit_plan.rs`: `GeneratedSource::Cron`, `UnitPlan::scheduled`, the cron half of `plan_generated`
- **pipeline** `src/render/containerfile.rs`: the section's `COPY config/etc/systemd/system/`, "Converted from cron", the `@reboot` comment, the enables, `refused_generated_name_fixme`
- **pipeline** `src/render/audit.rs`: generated units in the timer count, the `@reboot` warning
- **pipeline** `src/render/report.rs`, `src/render/report_data.rs`, `templates/report/scheduled.html`: the Generated Timer Units table, its rows and its share of the count
- **pipeline** `src/render/secrets.rs`, `src/redaction/engine.rs`: the `generated:` path prefix, and the scans of generated commands and unit text. The scan of a personal crontab's text replaces them; a cron file's text is already scanned as a configuration file.
- **pipeline** `src/render/mod.rs`, `src/render/tarball.rs`, `src/render/ownership.rs`: the field inventory, tests and a comment
- **refine** `src/types.rs`: `ItemId::GeneratedTimer`
- **refine** `src/session.rs`: `validate_generated_timer`, the op's apply arm, the cron job's cascade to its units, the reconcile call. `validate_cron_job` changes to accept personal crontabs only.
- **refine** `src/projection/types.rs`, `decisions.rs`, `reference.rs`: `GeneratedTimerView`, the scheduled variant of `GeneratedRowView`, `ScheduledSource::GeneratedTimer`, and the views and rows built from them
- **web** `src/web_types.rs`, `src/adapter.rs`: `GeneratedTimerDto`, `generated_timers`, `ContextItem::generated_timer`, the `generated:` row ids
- **web** `src/handlers.rs`: both scheduled loops in `batch_exclude_ops`. One over personal crontabs replaces them.
- **web** `src/aggregate_handlers.rs`: the include control on fleet cron rows that are not personal crontabs. It would change nothing.
- **web/ui** `components/MainContent.tsx`: `scheduledDeclined`, the generated failure state, `controlFor` and `declinedFor`. Also, under `src/`, `api/types.ts`, `catalog/en.json`, `components/Sidebar.tsx`, `components/aggregate/AggregateItemRow.tsx`, and a comment in `App.tsx`.
- **cli** `src/commands/scan.rs` (a comment)

**Tests and test helpers** are not listed: the compiler and the search in § 10 find them. Delete `web/ui/src/__tests__/GeneratedTimerControl.test.tsx`; edit the rest.

**Fixtures:** 83 recorded files hold the removed fields: 15 snapshots in `web/tests/snapshots/`, 42 files in `web/ui/e2e/fixtures/`, 25 in `web/ui/src/__tests__/fixtures/system-tuning/`, and `testdata/fixtures/gate-b/rhel10-single.json`. Also the Gate B Containerfile snapshot in `pipeline/tests/snapshots/`, which names the four timers, and `catalog-render.json` in `web/ui/src/__tests__/fixtures/contract/`, which holds the removed reason. Most hold only an empty `generated_timers`. Re-record what the tests write; `e2e-fixtures-are-hand-maintained.md` says which are edited by hand.

**Docs**
- User docs: `docs/explanation/migration-model.md` lines 153-154 (a cron job becoming a timer is no longer a decision), `docs/how-to/review-and-refine.md` ("timer unit content" under Review sensitive data), `docs/reference/inspector-coverage.md`, `docs/reference/snapshot-schema.md`, `docs/reference/triage-classification.md`
- Skills in `process-docs/skills/`: `carried-file-ownership.md`, `codebase-layout.md`, `containerfile-value-quoting.md`, `e2e-fixtures-are-hand-maintained.md`, `etc-systemd-system-ownership.md`, `index.md`, `redaction-owns-the-snapshot-object.md`, `scan-defaults.md`, `service-omission-model.md`, `unit-state-correctness.md`, `web-disposition-contract.md` (§ 1b), `web-ui-direct-request-guard.md`

**driftify,** a separate repo with its own commit: `docs/coverage-detail.md` line 109 ("converted to systemd timers"), and the comment `driftify.py` line 2858 writes into a cron file ("inspectah should convert this to a systemd timer").

### 9.2 What must keep working

- Cron files are still listed, and still copied by their Configuration Files rows. No `/etc` cron file changes in the export.
- `flatpak-provision.service` is also a generated unit. `GeneratedNameCollision`, `generated_declined`, `GeneratedSource::FlatpakProvisioning` and `declined_generated` stay for it, and it is still copied before it is enabled.
- A local timer's file, enable and comments, and its link to its unit row.
- Secrets in cron files and personal crontabs are still found and redacted.
- Older snapshots and saved sessions are not converted. The schema version goes up, and the changelog has one entry: `**Breaking:** cron jobs are no longer converted to systemd timers`, saying that they stay in cron, that personal crontabs are now carried, and to re-scan.

### 9.3 Order

1. **Removal and personal crontabs, in one landing.** Today only the generated timer carries a personal crontab's jobs, so removing it alone would drop them without a word.
2. **The page,** with the focus fix in the two existing groups.

Both go in 0.9.1-beta.5. The checks in § 5 run on the first landing.

## 10. Acceptance

1. An export of the RHEL 10 fixture has no `cron-*` unit file and no `Converted from cron` line. A host with crontabs for `alice` and `bob` gets exactly the lines in § 4.1. A host with none gets no crontab line, file or directory.
2. The staged copy of a crontab with no credential has the same bytes as the host's, comments, variables and a missing last newline included, and mode `0600`, in both the scan and the refine export. No `tmpfiles.d` line names an owner other than `root`.
3. An unreadable crontab, and in a fleet one whose text differs between hosts, is absent from the export, and the Containerfile says why. For the unreadable one the page does too.
4. A password in a personal crontab, in a command or a variable line, appears nowhere in the export, the snapshot or `/api/view`. The crontab is still carried, with the placeholder, and `secrets-review.md` lists it with the advice in § 4.3.
5. On the RHEL 10 fixture the page shows 4 cron rows with 1 switch, 2 local timers and a collapsed "From packages" with 17 rows. The sidebar count is 1.
6. Excluding `cronie` in Packages changes all 4 cron rows to "Nothing runs it" without a reload, and one Undo changes them back.
7. Choosing to create local users in the image, in Users & Groups, removes the "`appuser` is created" line without a reload. Undo brings it back. With an `@reboot` job the line has its second sentence. A crontab for `root` has neither.
8. "Exclude all" switches off the personal crontabs, `root`'s included, and no Configuration Files row. On a host with no personal crontab the menu is not offered.
9. Press a switch on this page, in Not carried and in Machine state, then move focus elsewhere before the request settles: focus stays where it was moved.
10. Global search for `fstrim` opens "From packages" and focuses the row.
11. The page passes axe, and a keyboard-only pass follows § 7.
12. A host with Flatpaks and no cron jobs still copies and enables `flatpak-provision.service`.
13. A search of `crates/` for `GeneratedTimer`, `generated_timer`, `cron_job_excluded` and `cron_to_on_calendar` finds nothing.
14. The checks in § 5 pass on RHEL 9 and RHEL 10.

## 11. Later

Section search on this page, the same grouping in the HTML report, and outcomes on the fleet page.
