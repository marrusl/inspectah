# Scheduled Tasks: Lead with the Cron-to-Timer Choice

| Field | Value |
|---|---|
| Date | 2026-12-29 |
| Status | Proposed. One question is open (§ 9). |
| Release | 0.9.1-beta.5 (Mark Russell, 2026-12-29) |
| Decision it implements | Scheduled Tasks is a decision surface that leads with the cron-to-timer choice, not a reference listing (Mark Russell, 2026-11-18). |
| Scope | The single-host refine page, the fields it needs, and "Exclude all" for this section. The fleet page and the HTML report are out of scope. |
| Evidence | **Read:** code at `aaa94833f`. **Seen:** saved scans and exports of RHEL 9, RHEL 10 and Fedora 44 hosts from 2026-12-21 (schema 42), and two earlier image build logs. **Inferred** claims are marked. The page was not opened in a browser. |

## 1. Problem

The page is one flat list: cron files, timers, at jobs, then the timers made from cron (`project_ref_scheduled_tasks`). On the RHEL 10 scan that is 28 rows: 6 cron files, 17 timers (15 from packages), 1 at job and 4 generated timers. The four checkboxes come last, about 20 rows from the cron files they belong to, and no row says what the image will do.

## 2. The page

Text mock-up with the RHEL 10 rows, using the default recommended in § 9, after the operator checked `backup-daily`. `[>]` expands the row.

```
Scheduled Tasks                                                            h2
Choose which of this host's cron jobs become systemd timers in the image,
and see what happens to its other scheduled tasks.

CRON JOBS                                                                  h3
This image has cron, so cron runs the cron files copied to it.

/etc/cron.d/backup-daily                       See in Configuration Files
Copied to the image, where cron runs it.
  [x] Convert to a timer   0 2 * * *   /usr/local/bin/backup.sh >> /v...  [>]
      (Runs twice) Cron and cron-backup-daily.timer both run this job.
      Leave out the cron file, or clear this box.
      [Leave out the cron file]

/etc/crontab                                   See in Configuration Files
Copied to the image, where cron runs it.
  [ ] Convert to a timer   30 2 * * *  /usr/bin/logrotate /etc/logrot...  [>]
      Not converted. Cron runs this job.

/etc/cron.daily/cleanup.sh                     See in Configuration Files
Copied to the image, where cron runs it.
  [ ] Convert to a timer   @daily      /etc/cron.daily/cleanup.sh         [>]
      Not converted. Cron runs this job.

/var/spool/cron/appuser
Not copied. User crontabs are not carried to the image.
  [x] Convert to a timer   */15 * * * *  /opt/myapp/scripts/health-ch...  [>]
      Becomes cron-appuser.timer.

AT JOBS                                                                    h3
touch /tmp/driftify-at-probe     queued by admin                          [>]
      (Manual step) Not carried. If the image still needs this job, write a
      systemd timer for it. The Containerfile lists the command in a FIXME.

LOCAL TIMERS                                                               h3
driftify-backup.timer   *-*-* 03:00:00         See in Configuration Files [>]
      Copied to the image, not enabled. It was not enabled on this host.
myapp-report.timer      daily                  See in Configuration Files [>]
      Copied to the image and enabled.            See in Systemd units

> From packages  17                                             h3, collapsed
```

### 2.1 Groups

In this order. A group with no rows is not shown.

| Group (subsection id) | Holds | Open |
|---|---|---|
| Cron jobs (`cron`) | Every cron file not in "From packages", each with its jobs under it | Yes |
| At jobs (`at`) | At jobs | Yes |
| Local timers (`local_timers`) | Timers whose `source` is `local` | Yes |
| From packages (`from_packages`) | Timers whose `source` is `vendor`, and cron files a package owns that have no job and no Configuration Files row (`0hourly`, `0anacron`, an untouched `crontab`) | **Collapsed**, with a count |

### 2.2 A cron file and its jobs are one block

The file line says what happens to the file. Each job in it is a nested line with its own checkbox. A file with one job uses the same two lines, so there is one layout to learn.

- **Several jobs in one file:** one nested line per job, each converted on its own.
- **A job that could not be converted:** the job keeps its place and says what to do (§ 3.2).
- **A cron file excluded in Configuration Files:** the block stays and the file line says so. Its jobs can still become timers, which is how a job moves from cron to a timer.
- **Stock cron files:** "From packages". A package-owned file the host changed has a Configuration Files row, so it stays in Cron jobs.

The checkbox carries the visible words "Convert to a timer". Today it is a bare box beside a unit name. Expanding a job shows the generated timer and service text, so the operator can check the conversion before exporting.

## 3. What each row says

(Label) is a compact outline PatternFly `Label`, orange, used only where the operator has something to do. Everything else is plain text.

### 3.1 Cron file

| Case | Text |
|---|---|
| Copied, image has cron | Copied to the image, where cron runs it. |
| Copied, image has no cron | Copied to the image, but nothing runs it there. Only a timer runs its jobs. |
| Excluded | Not copied. It is excluded in Configuration Files. |
| User crontab | Not copied. User crontabs are not carried to the image. |
| Package-owned, no job offered (added to the line above) | A package owns this file, so its jobs are not offered as timers. |
| No job in a file no package owns (added) | No job was found in this file. |

### 3.2 Cron job

The first match wins. A generated unit the export declines keeps the server's existing declined text, ahead of this table.

| Case | Text |
|---|---|
| Unchecked, cron runs the file | Not converted. Cron runs this job. |
| Unchecked, otherwise | Not converted. Nothing runs this job in the image. |
| No command found | (Manual step) No command was found for this job, so `{unit}` does nothing. Set `ExecStart=` in `{service_file}` after you export. |
| Schedule not converted | (Manual step) The schedule `{cron_expr}` could not be converted, so `{unit}` runs daily at 02:00. Correct `OnCalendar=` in `{timer_file}` after you export. |
| Its script is excluded | (Will fail) `{unit}` runs `{path}`, which is excluded in Configuration Files. Include that file, or clear this box. |
| Cron also runs it, from `cron.d` or `crontab`, every job in the file is checked | (Runs twice) Cron and `{unit}` both run this job. Leave out the cron file, or clear this box. |
| Cron also runs it, but other jobs in the file are unchecked | (Runs twice) Cron and `{unit}` both run this job. Clear this box, or convert every job in the file and leave the file out. |
| Cron also runs it, from `cron.hourly` to `cron.monthly` | (Runs twice) Cron and `{unit}` both run this script. Clear this box. |
| `@reboot` | Becomes `{unit}`, which runs once at every boot. |
| Converted | Becomes `{unit}`. |

"Leave out the cron file" is a secondary small button. It sends the existing `SetInclude` on that file's `Config` item with `include: false`, so Configuration Files shows the same decision and Undo reverses it. It is not offered for a script directory, because the timer runs that script.

### 3.3 Other rows

| Row | Text |
|---|---|
| At job | (Manual step) Not carried. If the image still needs this job, write a systemd timer for it. The Containerfile lists the command in a FIXME. |
| Local timer, enabled | Copied to the image and enabled. |
| Local timer, not enabled on the host | Copied to the image, not enabled. It was not enabled on this host. |
| Local timer, unit row excluded | Copied to the image, not enabled. It is excluded in Systemd units. |
| Local timer, file excluded | Not copied. Its file is excluded in Configuration Files. |
| From packages (one line for the group, not per row) | These come with packages, so the image has each one whose package it has. Nothing to choose here. |

The line under the Cron jobs heading is one of two: "This image has cron, so cron runs the cron files copied to it." or "This image has no cron, so a job runs there only if it becomes a timer."

## 4. Does cron run in the image?

**What the evidence shows for RHEL.** The base package lists in the RHEL 9 and RHEL 10 scans have no `cronie`, but both exported Containerfiles install it. Two saved build logs (RHEL 9, 2026-12-07; RHEL 10, 2026-12-14) show the build enabling `crond.service`, copying `/etc`, and enabling the timers converted from the same cron files. What is not measured is a booted image running a job.

**This is a product bug, not a wording question.** If crond runs those files, every converted `cron.d`, `crontab` and `cron.daily` job runs twice in a default RHEL export: `backup-daily` at 02:00 from cron and at 02:00 from its timer. User crontabs are not copied, so they run once.

**Handling.** The server works out `cron_in_image` for the export as it stands: `cronie` is in the base or among the packages the export may install, and the export does not leave `crond.service` disabled or masked.

- **The check confirms cron runs:** build the page as designed. With the default in § 9, a job runs twice only if the operator checks its box and leaves the file in, and the row then says so.
- **The check finds cron does not run:** `cron_in_image` is false for that case. The "has cron" and "Runs twice" texts and the button never appear, and jobs start checked as today. Layout, groups and fields do not change. The Fedora 44 scan is already this case: neither the host nor its base has `cronie`.

## 5. Conversion defects this page would hide

Found while reading the converter (`crates/collect/src/inspectors/scheduled.rs`). "Becomes `{unit}`" is only honest once the first three are fixed, so they should land before the page.

1. **Several jobs in one file: only the last is exported.** Every job in a file gets the same unit name (`cron-<file>`), and the last write wins (`configtree.rs`, rule 5). The others are lost without a message. *Fix:* a unique name per job (`cron-backup-daily`, `cron-backup-daily-2`), unique across sources too.
2. **The job's user is dropped.** The generated service has no `User=`, so `appuser`'s crontab job runs as root in the image. *Fix:* record the user and write `User=`.
3. **The command is not run by a shell.** `ExecStart=/usr/local/bin/backup.sh >> /var/log/myapp/backup.log 2>&1` passes `>>` and `2>&1` to the script as arguments. Two of the four RHEL 10 jobs have this. `PATH=` and `SHELL=` lines in the cron file are dropped too. *Fix:* run it through the shell, carry those variables, and escape `%` and `$` for systemd.
4. **Inferred, needs a check:** `*/15` becomes `OnCalendar=*-*-* *:*/15:00`, which systemd may reject; the usual form has a start value, as in `*:00/15`. Run `systemd-analyze calendar` on it during the real-host check.

If 2 or 3 slips, the converted row must carry one of these instead of "Becomes `{unit}`.":

- (Manual step) This job ran as `{user}`, but `{unit}` runs it as root. Add `User={user}` to `{service_file}` after you export.
- (Manual step) This command needs a shell, and `{unit}` runs it without one. Change `ExecStart=` in `{service_file}` after you export.

Defect 1 has no fallback text: without unique names the jobs have no separate checkboxes.

## 6. Existing behavior

| Behavior | After this change |
|---|---|
| Checkbox | Same `SetInclude { GeneratedTimer }`, pending guard and failure message. |
| Undo, redo | Unchanged. No new op. |
| Sidebar count | Same rule: the number of checkboxes. 4 on the RHEL scans, 3 on Fedora. |
| Section search | None on this page today, and none added. `/` still does nothing visible here. |
| Global search | Every row stays searchable, labelled with its group. A cron file's title becomes its full path. A result in "From packages" opens the group in the same render, as `MachineStateGroup` does, because `App` opens only `attention-group-` ancestors. |
| Deep links | `#scheduled_tasks` and all row ids (`cron:`, `timer:`, `at:`, `generated:`) are unchanged. |
| Exclude all | **Changed.** It stops sending `CronJob` exclusions and clears only the checkboxes. Today it also excludes each cron job, and the row then says "include the cron job to carry this unit", but the single-host page has no control that does that, so only Undo recovers. Cron files are still copied either way; Configuration Files owns them. |

**Links out.** "See in Configuration Files" opens and focuses that file's row, through the page's existing `navigateToConfig`. A file with no row there has no link. The timer's link to Systemd units stays, where the unit has a row.

## 7. Small cases

| Case | Page |
|---|---|
| No cron jobs | No Cron jobs group. Intro: "This host has no cron jobs to convert. This page shows what happens to its other scheduled tasks." |
| Only package timers | That intro, and "From packages", still collapsed. |
| Only an at job | That intro, At jobs, and "From packages" if it has rows. |
| Nothing at all | The existing empty state. |

## 8. Keyboard, screen reader and layout

- **On opening the section,** focus goes to the `h2` (add `scheduled_tasks` to `HEADING_FOCUS_SECTIONS`), so a screen reader reads the name and then the intro.
- **Tab order** is reading order: file link, then per job the checkbox, "Leave out the cron file" if shown, and expand. Rows stay `tabIndex={-1}`, for reveal only. Collapsed rows are `hidden` and out of the order.
- **Headings:** `h2`, then one `h3` per group. "From packages" is an `h3` holding a button with `aria-expanded` and `aria-controls`.
- **Lists:** each group is a list named by its heading. A cron file is a list item holding a list named "Jobs in /etc/cron.d/backup-daily".
- **Checkbox name:** "Convert to a timer: 0 2 * * *, /usr/local/bin/backup.sh, from /etc/cron.d/backup-daily". `aria-describedby` points to the outcome text. The expand button and the links name their row too. DOM ids come from row indexes, never host text.
- **After a change,** one polite live region in the section says the new outcome, for example "Runs twice. Cron and cron-backup-daily.timer both run this job." Nothing is announced on load.
- **Focus after "Leave out the cron file":** the button goes away, so focus moves to that job's checkbox.
- **Narrow desktop widths:** schedule and command wrap under the checkbox label, and the link wraps under the path. Commands wrap and are not cut off; the mock-up shortens them only to fit.
- **PatternFly:** `Content`, `Label`, `Button`, `HelperText`, and the existing `inspectah-context-*` and `inspectah-unit-note` classes. No new tokens.

## 9. Open question: which runner is the default?

When cron runs in the image, should a job in a copied cron file start **unconverted**?

**Recommendation: yes.** The job runs once, as the same user, through the same shell, and the operator opts in to a timer. User crontabs, and every job in an image without cron, still start checked, because otherwise nothing would run them.

**Strongest case against:** it converts fewer jobs by default, and timers are the usual direction for image-based hosts. The alternative is to keep converting by default and have the export leave out a cron file once all its jobs are converted. That needs a new "left out because it was converted" state in Configuration Files, does not work for `cron.daily` scripts (the timer needs the file), and makes the defects in § 5 the default result. If the real-host check shows cron does not run, the question goes away.

## 10. Data the page needs

`/api/snapshot/sections` is fetched once, while `/api/view` comes back after every op. Anything an op can change therefore goes in the view.

| Where | Field | Source |
|---|---|---|
| Snapshot, `GeneratedTimerUnit` | `user` | New; the collector drops it today (§ 5). Schema bump. |
| Sections, `scheduled_tasks` | Rows in the four subsections of § 2.1, ids only | Rearranged. Uses `source`, `rpm_owned` and the config rows, all in the snapshot. |
| Sections, job row | `cron_file` (path), `command`, `cron_expr`; `detail` is the unit text | In the snapshot. |
| Sections, cron file and local timer rows | `config_path` when a config row exists; `rpm_owned` on cron files | In the snapshot. |
| View | `cron_in_image: bool` | New, computed from `export_installs`, the base package list and the unit plan. |
| View, `cron_files[]` | `path`, `outcome`: `runs`, `inert`, `excluded`, `user_crontab` | New, computed. |
| View, `generated_timers[]` | `outcome`, one kind per row of § 3.2, with its `unit`, `cron_expr`, `path` or file fields | New on an existing DTO. |
| View, `local_timers[]` | row id, `outcome`: `enabled`, `not_enabled_on_host`, `unit_excluded`, `not_copied` | New; close to the split the Containerfile comments already make. |
| Defaults | An excluded-by-default reason, `cron_runs_job` | New, only if § 9 is yes. |

Outcomes are tagged enums in `crates/core`, with their sentences in both copies of `en.json`. The intro, group names and group lines belong to React and go in `sectionText.ts`, beside the Mount points text.

**Order of work:** (1) the § 5 converter fixes and the real-host check, (2) this page in one round: DTO fields, a `ScheduledTasksSection` component, tests, and the "Exclude all" change.

## 11. Cut, and later

**Cut:** the owning package on each "From packages" row (it needs a new lookup to say "nothing to choose here"); a checkbox for a whole file (rare, and the jobs are one click each); a report of cron lines the parser skips, such as a leading `-`; cron's either-day rule when both day fields are set, which systemd reads as both.

**Later:** section search on this page; the same grouping in the HTML report.

**Fleet:** computing outcomes on the server and grouping by cron file path should help the fleet page reuse this. One thing makes it harder: the fleet merges generated timers by name, so numbered names (§ 5 item 1) can pair different jobs when hosts list them in a different order. The fleet work should match on file, schedule and command.

## 12. Acceptance

1. On the RHEL 10 scan the page shows 4 cron file blocks with 4 checkboxes, 1 at job, 2 local timers, and a collapsed "From packages" with 17 rows.
2. Checking `backup-daily` shows "Runs twice". "Leave out the cron file" clears it, the file line reads "Not copied.", and one Undo brings the warning back.
3. Excluding `cronie` in Packages changes the unconverted jobs to "Nothing runs this job in the image." without a reload.
4. Excluding `/etc/cron.daily/cleanup.sh` while its timer is checked shows "Will fail".
5. A `cron.d` file with three jobs shows three checkboxes and exports three timers.
6. After "Exclude all", every checkbox is clear and can be checked again.
7. Global search for `fstrim` opens "From packages" and focuses the row.
8. The page passes axe, and a keyboard-only pass follows § 8.
