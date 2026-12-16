---
name: patternfly-alert-details-disclosure
description: PatternFly 6.5.1's expandable Alert keeps its expanded state inside the component, with no isExpanded or onToggle prop, so no labelled control can open it. The Export dialog's notices are plain inline alerts with a hand-built disclosure in their children. An Alert's heading defaults to h4, so one inside a dialog sets component="h2".
---

# Alert details as a labelled disclosure

## The expandable Alert cannot be driven from outside

In `@patternfly/react-core` 6.5.1, `Alert` with `isExpandable` holds its
state in `useState(false)` (`dist/esm/components/Alert/Alert.js`) and
toggles it only from its own icon-only chevron. There is no `isExpanded`,
`onToggle` or controlled mode. A labelled button elsewhere in the alert
cannot open or close those details, and a second control beside the
chevron would give one set of details two toggles.

So when the details need a labelled control, drop `isExpandable` and
`toggleAriaLabel` and build the disclosure inside the alert's children,
as `ExportDialog.tsx` does for the machine-state and Not carried notices
(spec `2026-12-15-export-dialog-notice-details-in-place.md`):

- A `Button variant="link" isInline` first in the children, reading
  "Show details" or "Hide details", with `aria-expanded`,
  `aria-controls` naming the details container only while it exists,
  and `aria-describedby` naming a `span` (from `useId`) wrapped around
  the alert's title. Two such buttons in one dialog would otherwise
  sound the same.
- The details rendered only while expanded, after the button.
- Any action that leaves the view stays an `AlertActionLink` in
  `actionLinks`, passed only while expanded, so it follows the details.

The expanded state lives in the component that owns the `Modal`, which
stays mounted when the `Modal` unmounts its children. Reset it on every
close path, including a direct `onClose()` that skips the dialog's own
close handler, or the dialog reopens expanded.

Recheck on a PatternFly upgrade: a controlled expandable Alert with a
labelled toggle would let the stock component do this.

## An Alert's heading is h4 unless told otherwise

`Alert` renders its title in an `h4` by default. Inside a dialog whose
title is the `h1`, that skips levels, and a scoped axe scan with the
`best-practice` tag (the `expectStrict` helper in `e2e/a11y.spec.ts`)
fails `heading-order`. Pass `component="h2"` on every alert that sits
directly under the dialog title.
