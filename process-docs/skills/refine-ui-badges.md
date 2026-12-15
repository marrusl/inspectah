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

## A sidebar badge shows a count only where a rule computes one

`decisionCount()` in `Sidebar.tsx` has a branch per counted triage section.
A triage section with no branch returns `null`, never `"0"`: it gets the
grey empty `ReferenceBadge` and is never announced as cleared. Before this,
Kernel & Boot, Security & Access Control and Non-RPM Software fell through
to `"0"`, showed 0 with rows on screen, and the live region told screen
reader users "Kernel & Boot: 0 decisions remaining".

- Only a computed `"0"` drives the "N: 0 decisions remaining" announcement.
- A section the server marks triage (`section_group.rs`) that should show a
  count needs its own branch; marking it triage is not enough.
- The fleet sidebar (`AggregateSidebar.tsx`) reads the server's per-section
  stats, which `build_stats` builds for every section it sends, and has no
  live announcement, so it has no such fallthrough.
