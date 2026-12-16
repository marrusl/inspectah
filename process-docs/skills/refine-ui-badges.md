# Refine UI badges and pills

Rules for the coloured labels on refine rows and the badges in the
sidebar that are easy to break.

## Config reason pills are coloured by reason

A config row's reason pill (`DecisionItem.tsx`) takes its colour from
`reasonLabelColor(triage.primary_reason, level)` in `attentionUtils.ts`,
not from `attentionLabelColor(level)`. With colour by level alone, every
informational Unowned, Modified and Orphaned pill was blue, and a demo
review could not tell them apart.

- Modified is blue, Unowned purple, Orphaned orange (`REASON_LABEL_COLORS`).
- A row at `needs_review` is red whatever its reason. The level wins.
- Any reason not in the map keeps its attention colour: Package Default and
  Baseline Match are routine (no pill on a single host; blue when a fleet
  makes them informational), and an unresolved redaction hint is red.
- Teal was rejected for Unowned: in the light theme it is too close to blue.
- Measured text-on-fill contrast for PatternFly 6.5.1 filled labels: light
  theme blue 12.6, purple 11.3, orange 12.2, red 12.1; dark theme 9.1, 7.6,
  8.8, 8.8. Compact and regular labels share these colours. Re-measure if a
  pill moves to the outline variant or a new colour joins the map.
- Package, unit, tuned and container pills still colour by level.
- The Attention pills in `ConfigDetail.tsx` still colour by level. They
  read the deprecated `attention` field, which the server no longer sends
  on a config row (`RefinedConfig` has only `triage`), so they do not
  render. A test that injects `attention` proves nothing about production.

## A sidebar badge shows a count only where the count is a decision

A count belongs beside a section only when a nonzero number tells the
operator the section needs a visit and every counted row is a decision.
A row total that is always large on a real host and never moves as the
operator decides is not one. Every other section gets the grey empty
`ReferenceBadge` (`Sidebar.tsx`, exported), which is `aria-hidden` and
keeps the badge column in place.

**Single host.** `decisionCount()` in `Sidebar.tsx` has a branch per
counted triage section: Users & Groups, Scheduled Tasks, System Tuning,
Containers, Language Packages and Unmanaged Files. Every other section
returns `null`, never `"0"`, so it gets the grey badge and is never
announced as cleared. That covers sections with no rule (Kernel & Boot,
Security & Access Control, Non-RPM Software), which once fell through to a
false `"0"` and announced "Kernel & Boot: 0 decisions remaining", and
Packages, Configuration Files and Systemd units, whose row totals were
dropped as counters (Mark Russell, 2026-12-15).

- Only a computed `"0"` drives the "N: 0 decisions remaining" announcement.
  For a kept counter it means the section is empty, not that the operator
  is done: no kept counter falls as rows are decided.
- A section the server marks triage (`section_group.rs`) that should show a
  count needs its own branch; marking it triage is not enough.
- Test selectors for an uncounted section match its label alone
  (`/^Packages$/`); `e2e/helpers/assertions.ts::sidebarLink` accepts both.

**Fleet.** `AggregateSidebar.tsx` shows "included / total" from the
server's per-section stats on a triage section with a row to decide, an
empty one included ("0 / 0"), with `aria-label` "N of M included". It
shows the grey badge on a reference section (`is_triage: false` in the
groups registry) and on a section whose rows are all informational.
Before `/api/groups` answers, the flat list has no triage flag, so only
the informational rule applies. Users & Groups shows no badge at all
(`REFERENCE_LISTINGS`). The fleet sidebar has no live announcement.
