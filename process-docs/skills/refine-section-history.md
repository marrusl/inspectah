---
name: refine-section-history
description: The refine UI records every section change in the URL's hash through `useSectionHistory`, with no router; a section id `/api/groups` does not list (`configs`, `compose`) must be in App's `SECTION_ALIASES` or Back and pasted URLs send it to Packages; section focus targets a focusable row that shows, else a heading naming the section (Mount points and Scheduled Tasks take their heading first), each number key is a request of its own (counted, so a key for the section already open still expands its group) and retries focusing its link until the group shows it, giving way to newer focus, and focus waits while a modal is open (`useModalFocusFallback`); a dialog that opens over another needs `useModalStacking` until PatternFly react-core 6.7; and Vitest's setup resets the URL before each test because the apps read their first section from it.
---

# Section history lives in the hash

Refine has no router. Section links carry `#<section>` hrefs
(`sectionHref.ts`) and their clicks stay `preventDefault`ed.
`hooks/useSectionHistory.ts` keeps the URL in step with the section on
screen instead, in both `SingleHostApp` (`App.tsx`) and `AggregateApp`:

- Each section change, however it was made (sidebar, number keys, global
  search, a reveal), pushes one history entry. The first section on load,
  and any fallback to Packages, replaces the entry in place, so Back never
  lands on a URL that only redirects and Forward is never cut off.
- `popstate` and `hashchange` call the app's own sidebar handler
  (`handleSidebarSelect`, `handleSelectSection`). Focus after Back is
  therefore whatever a sidebar click does; do not add a separate path.
- Both apps open on `initialSectionFromHash()`, so a reload or a pasted
  `#units` opens that section.

## The known-section list

A URL can name anything, so a hash is checked against the session's
sections once they load: on a single host the ids `/api/groups` lists
(hidden groups already filtered by `useGroups`) plus `SECTION_ALIASES`
in `App.tsx`; on a fleet, the ids its aggregate view sends. An id outside
the list opens Packages. `configs` and `compose` render sections of their
own but are not in `/api/groups`: a new section id reached by search or a
number key, but absent from `/api/groups`, must be added to
`SECTION_ALIASES`, or Back to it, and a reload of it, open Packages.
Retired ids (`RETIRED_SECTIONS`) are mapped to Packages before the first
render.

## Focus after a section change

Both apps move focus to the section's first reviewable row, else a
focusable heading. Escape in the section filter (`/`) gives the focus back
to what had it before, else does the same (`AppShell`). Mount points (`storage`) and Scheduled Tasks
(`scheduled_tasks`) focus their `h2` first (`HEADING_FOCUS_SECTIONS` in
`MainContent.tsx`, which gives that heading `tabIndex={-1}`), so a
screen reader hears the name and the intro line before the rows. A number key leaves focus
on the section's sidebar link instead (`focusActiveNavItem` in
`components/navFocus.ts`). Each number key is a request of its own: App
counts them (`numberKeyJumps`), and the count is a dependency of the
focus effect and of the Sidebar's auto-expand effect, so a key for the
section already open still expands its collapsed group and focuses its
link. The focus effect reads and clears the number-key flag
(`keyboardNavRef`) as it runs, so the intent never carries over to the
next navigation. In a collapsed group the link sits in PatternFly's
`hidden` and `inert` subnav until the auto-expand effect has rendered,
and `.focus()` on it does nothing, so the focus retries for a few frames
until the link is out of `[hidden]`. The retry gives way to anything
newer: a try stops when a modal is open or focus has moved off the
element it was on when the retry began (focus that fell to the body does
not count), and when a newer navigation reruns the focus effect, its
cleanup stops the retry and the effect's own pending frame. jsdom
focuses hidden elements and renders the expansion before the first
frame, so the retry's own cases are unit tests with held frames
(`components/__tests__/navFocus.test.ts`), and in the app only
`e2e/keyboard.spec.ts` catches a regression. The rest:
`focusSectionContent` in `App.tsx`,
`focusFleetSectionContent` in `AggregateApp.tsx`. On a fleet the row
must show and take focus: a collapsed zone keeps its rows in the page
under a `hidden` region. A section change starts every zone as it opens
by default (`ZoneGroup` is keyed by section), but the same function runs
when a dialog closes, over zones the operator may have closed, so the
first row in the page can be one a `.focus()` cannot reach. The fleet
asks for each list's current row (`CURRENT_FLEET_ROW_SELECTOR`, see
[refine-fleet-lists](refine-fleet-lists.md)), skips rows under `[hidden]`, checks that each focus landed, and
otherwise focuses the section heading: an
`h2` naming the current section, first in `aggregate-content`. It stays
visually hidden; while it has focus the content area takes the focus
outline (`:has()` in `aggregate.css`), so a sighted keyboard user sees
where focus went. Do not reveal the heading on focus instead: it moves
the content as it takes and loses focus, and a click that starts on
moved content is lost. A subsection heading (Sysctl, System accounts) is
never the fallback. Packages is named
explicitly on a single host (`PACKAGE_ROW_SELECTOR`): its rows are `listitem`s, and its
sort header is a `role="row"` that takes no focus. The generic row query
asks for `[role="row"][tabindex]` for the same reason; a `.focus()` on a
row with no tabindex does nothing and leaves focus on the body.

While a modal is open (`isModalOpen()`, any `aria-modal="true"`), a
section change, from Back or Forward behind the disconnect dialog for
example, does not move focus: it belongs to the dialog.
`useModalFocusFallback` runs the section focus when the last modal closes
and PatternFly's focus return found nothing to return to (the element
that had focus left with its section). Where that element is still in
the page, PatternFly's return stands, and where a control is to get focus
back once its request settles (`isFocusReturnAwaited` in
`useFocusReturn.ts`), the fallback leaves focus on the body for it. A new section focus path goes
through the same function, so it gets the deferral and the fallback too.

## Stacked dialogs

The disconnect notice can open over another dialog (Export, Upload
RPMs). PatternFly react-core 6.5's Modal handles one modal at a time:
each render of an open modal sets `aria-hidden` on every other child of
the body, the newer dialog included, and closing one un-hides the whole
page while the other is still open. `useModalStacking`, called from
`ServerConnectionNotice`, rewrites the body's children after those
sweeps so only the newest dialog is reachable and the page stays hidden
until the last one closes. Any other dialog that can open over a dialog
needs the same hook. react-core 6.7.0 fixes this upstream
(patternfly-react#12627); drop the hook when the UI moves to it.

## Tests

jsdom keeps one URL per test file, and the apps read their first section
from it, so `src/test-setup.ts` resets the URL to `/` before every test.
A test that wants a section on load sets the hash before rendering. The
hook's own cases are in `hooks/__tests__/useSectionHistory.test.ts`; the
browser flows (Back, Forward, reload, pasted URL, the `configs` and
`compose` aliases, focus on Packages, both views, and on a fleet a
zone closed in the section before and a section with no rows) are in
`e2e/history.spec.ts`; Back during an outage, in both views, and a
dialog stacked over Export are in `e2e/server-connection.spec.ts`, with
the focus after a dialog closes over closed zones.
