# Refine UI badges and pills

Rules for the coloured labels on refine rows and the badges in the
sidebar that are easy to break.

## Config reason pills are coloured by reason

A config row's reason pill (`DecisionItem.tsx`) and the Attention pills in
its details (`ConfigDetail.tsx`) take their colour from
`reasonLabelColor(reason, level)` in `attentionUtils.ts`, not from
`attentionLabelColor(level)`. With colour by level alone, every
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
