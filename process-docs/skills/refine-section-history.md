---
name: refine-section-history
description: The refine UI records every section change in the URL's hash through `useSectionHistory`, with no router; a section id `/api/groups` does not list (`configs`, `compose`) must be in App's `SECTION_ALIASES` or Back and pasted URLs send it to Packages, and Vitest's setup resets the URL before each test because the apps read their first section from it.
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

## Tests

jsdom keeps one URL per test file, and the apps read their first section
from it, so `src/test-setup.ts` resets the URL to `/` before every test.
A test that wants a section on load sets the hash before rendering. The
hook's own cases are in `hooks/__tests__/useSectionHistory.test.ts`; the
browser flows (Back, Forward, reload, pasted URL, both views) are in
`e2e/history.spec.ts`.
