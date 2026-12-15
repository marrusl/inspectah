# Refine Autosave: Show What Is Saved, and Say When It Is Not

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-14 |
| Status | Proposed. § 9 records the rulings; § 8 has two smaller calls, each with a recommendation. |
| Scope | What the refine page and the refine terminal tell the operator about the session file refine already writes: a launch check that warns before any work when the session file cannot be written, a quiet saved state in the toolbar, a one-line page alert while saving fails, and accurate start and stop lines in the terminal. The small server change that lets the page know. |
| Out of scope | Any change to what is saved or when. Saving client-only page state (the open section, an unsent draft). Tracking whether the operator exported. The browser back button and the disconnected state, which are separate lines of the same backlog item (§ 2.5 says how this alert sits with the disconnected banner). |
| Backlog item | `inspectah-web-ui-polish-batch`, the "Autosave UX improvements (roadmap, needs spec)" line. |
| Verified | Code read at inspectah `8a408c580` (2026-12-14); PatternFly behavior read from the installed `@patternfly/react-core` 6.5.1. Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Problem

Refine already autosaves, and there is no persistence gap to close for the
operator's decisions. Every change that moves the session timeline (apply,
view directive, batch, undo, redo, reset) calls `RefineSession::try_autosave`
(`crates/refine/src/session.rs:1860, 1895, 1934, 2004, 2018, 2035`), which
writes the whole timeline and cursor to `.inspectah-session-<stem>.json`
beside the tarball through a temp file and rename
(`crates/refine/src/autosave.rs:51-64`). The write finishes before the HTTP
response is sent, inside the same session lock (`crates/web/src/handlers.rs:375-395`).
So a browser reload loses nothing the server holds, closing the browser loses
nothing, and stopping refine loses nothing: the next `inspectah refine` on
the same tarball offers to resume (`crates/cli/src/commands/refine.rs:130-170`).
Uploaded RPMs survive too, because they live in `<stem>-uploads/` and are
rescanned on start (`session.rs:1182-1205`).

The gaps are in what the operator is told:

1. **A failed save is silent on the page.** `try_autosave` reports a failure
   only with `eprintln!` to the server terminal (`session.rs:1014-1047`). A
   permission or read-only error sets `durability_degraded` and every later
   save is skipped without another word. The mutation still returns 200 and
   the page shows the change as made. The operator learns that nothing was
   kept only when the next `refine` finds no session, or an old one.
2. **The page never says changes are saved.** Nothing in `crates/web/ui/src`
   mentions saving except the failure text "The change was not saved"
   (`MainContent.tsx:259`, `repoControl.ts:304`), which is about a refused
   change, not the session file. The docs say it
   (`docs/getting-started.md:283-285`, `docs/how-to/review-and-refine.md:786-790`);
   the page does not.
3. **The stop line contradicts the docs.** On Ctrl-C, refine prints
   "Warning: unsaved changes. Use POST /api/tarball to export before
   stopping." (`refine.rs:259-263`). "Dirty" there means the decisions
   differ from the scan's defaults (`session.rs:2309-2324`), not that
   anything is unsaved. It fires after every session with a change, even
   one that was exported, and it tells a page user to make an API call.

What is not saved across a server restart, and stays that way: the
"viewed" marks on context items (`session.rs:69-72`, held in memory only),
and client-only page state (open section, an open kernel argument draft, a
typed password not yet sent). Section 6 explains why each is left alone.

So "autosave" here is mostly about telling the operator what is already
saved, plus one real defect: a save failure the page never hears about.

## 2. Behavior

### 2.1 What is saved, and when

Unchanged. One write per change that moves the timeline, finished before
the response. There is no separate "saving" phase the page can observe:
while a change is in flight the toolbar already disables Undo and Redo
(`StatsBar.tsx:229-245`), and that is the saving state. No spinner or
"Saving..." text is added.

### 2.2 Launch check

Before the server starts, refine checks that it can write the session file,
so an operator on a read-only copy hears about it before making a single
decision rather than after.

**How it checks.** After the resume prompt is answered and before
"Starting refine server on ...", refine calls
`tempfile::NamedTempFile::new_in(<sidecar directory>)` and drops the result
at once. That is the first call `save_session` makes
(`crates/refine/src/autosave.rs:51-64`), so it fails for the same reasons a
save would: permission denied, a read-only filesystem, a missing directory.
`tempfile` deletes the file on drop, so the check leaves nothing behind. It
never writes the sidecar itself: a fresh session with no changes still
leaves no session file, and the next run still sees no resume prompt. Only
a crash in the moment between create and drop leaves a `.tmpXXXXXX` file,
the same leftover an interrupted save can already leave.

**What it prints.** On success, the start line:

```
Session saved to <sidecar path> after each change.
```

On failure, instead of that line, on stderr:

```
Warning: refine cannot write the session file <sidecar path>: <error>.
Your changes will apply and Export will work, but until refine can write
this file, your changes are lost when refine stops. To keep your work, stop
refine now (Ctrl-C) and run it on a copy of the tarball in a directory you
can write to.
```

Refine then starts as usual. The check warns and does not ask: a prompt
would break `--yes` and scripted runs, and an operator who only wants to
look at the findings loses nothing.

**What it records.** A failed check sets the session's save state (§ 2.3)
to `failed`, so the page shows the alert on first load. It classifies the
error the way `try_autosave` does: permission denied or read-only filesystem
gives `retrying: false`, anything else `retrying: true`. It does not set
`durability_degraded`: the first change still attempts a real write, and
the state follows that write's outcome.

### 2.3 What the server reports

`RefineSession` keeps the outcome of its last save attempt, or of the
launch check while no save has run:

| State | Meaning |
|---|---|
| `none` | No save attempted yet and the launch check passed: a fresh session with no changes. |
| `saved` | The last write succeeded. |
| `failed` | The launch check or the last write failed. Carries the sidecar path, the error text, and `retrying: bool` (false once `durability_degraded` is set, or for a permanent launch-check error; true for a transient error, which the next change retries). A hash failure (`session.rs:1014-1019`) is `failed` with `retrying: true`. |

Both view responses carry it as `autosave`: the single-host view built by
`adapter::build_web_view` (which `/api/op`, undo, redo, reset and the other
mutation handlers return) and `AggregateViewResponse`
(`crates/web/src/aggregate_handlers.rs:51`). The page reads it from whichever
view it last received, so the state is current after every change with no
extra request.

### 2.4 What the operator sees

**Toolbar status.** In the StatsBar's end group, before Undo:

- `saved`: a check icon and the text "Changes saved". Plain text, not a
  control. Hidden below the `lg` breakpoint: it is reassurance, and the
  toolbar is crowded there.
- `none`: nothing.
- `failed`: a PatternFly `Label` with `status="warning"` reading "Not
  saved". Shown at every width. Not a control.

The label stays alongside the page alert because the two do different jobs:
the alert sits at the top of the main content, which scrolls
(`.inspectah-layout__main` has `overflow-y: auto`), so it leaves the screen
as soon as the operator reads further down a section; the toolbar does not
scroll. The label is the reminder that stays in view, the alert is the
explanation. Both use the words "Not saved" so they read as one condition,
not two.

**Page alert.** While the state is `failed`, an inline warning alert sits
at the top of the main content, directly above the "Change not applied"
alert group (`App.tsx:916`, `components/AggregateApp.tsx:992`). It has no
close button. It has two forms, and its one line is the control that
switches between them.

- **Collapsed:** one line, the title, as a disclosure button:
  - `retrying: false`: "Not saved: refine cannot write the session file"
  - `retrying: true`: "Not saved: refine could not write the session file"
- **Expanded:** the same line, then the details:
  - `retrying: false`: "Path: `<path>`. Error: `<error>`. Your changes
    still apply and Export still works, but they are lost when refine
    stops. Export before you stop refine (Ctrl+Shift+E), or restart refine
    on a copy of the tarball in a directory you can write to."
  - `retrying: true`: "Path: `<path>`. Error: `<error>`. refine tries again
    on your next change. Until a save succeeds, your latest changes are
    lost if refine stops. If this keeps happening, export before you stop
    refine (Ctrl+Shift+E)."

**Default state.** Expanded the first time a failure appears, because the
operator has not yet seen the path, the error or what to do. After that,
the operator's choice holds for the rest of the page's life. The choice is
tied to the failure: the page remembers which failure (path, error,
`retrying`) the operator collapsed, and a different failure opens expanded
again, because it is new information. A transient failure that clears and
then returns with the same error comes back collapsed if the operator had
collapsed it. The memory lives in `App` and `AggregateApp`, which stay
mounted, like `useOpFailure`. A browser reload clears it, so the alert
opens expanded once more; a reload is a fresh look, and one expanded alert
is a small cost.

When a later save succeeds (`retrying: true` only), the alert goes away and
the toolbar shows "Changes saved".

**How it fits the existing alerts.**

- "Change not applied" (`OpFailureAlert`) is for a change the server
  refused or never received. A save failure is the opposite case: the
  change applied, only the file write failed. Neither alert mentions the
  other's subject, and both can show at once: the save alert on top,
  because it is a standing condition, and the per-change failures below it.
- Nothing in either alert or the label repeats the terminal text word for
  word; the terminal says it once, at launch and at stop.

### 2.5 Network errors and the disconnected state

A parallel change adds a disconnected state: when the server stops
answering, a dialog opens, closes to a persistent warning banner, blocks
writes, and later says "Connection restored. Reload to continue."

- The page never sets `failed` from a network error, a timeout or a
  non-2xx response. `autosave` changes only when a view response arrives;
  a request that fails leaves the last received state alone. The server
  may well have saved, and the disconnected state already owns "the server
  is unreachable".
- While disconnected, the toolbar and the alert keep the last state
  received. Writes are blocked, so no new save can fail behind the
  operator's back.
- **Vertical order, top down:** the disconnected banner, then the save
  alert, then the "Change not applied" group. The banner wins because it
  blocks every write and makes the other two stale; the save alert describes
  a condition of the session file, which the banner does not change. After
  the operator reloads, the page reads `autosave` fresh.

### 2.6 Reload, server restart, quitting refine

- **Browser reload:** the page refetches the view and shows its `autosave`
  state. A fresh session with no changes shows nothing; anything else shows
  what the server last recorded.
- **Server restart:** the operator answers the resume prompt in the
  terminal, then the launch check runs (§ 2.2). A resumed session saves once
  on start (`session.rs:1115`), so the page shows "Changes saved" as soon as
  it reconnects.
- **Stopping refine:** replace the stop warning in `refine.rs:259-270`:

| Session at stop | Line printed |
|---|---|
| No change from the scan's defaults | Nothing (unchanged). |
| Changes, last save succeeded | `Your changes are saved in <path>. Run inspectah refine <tarball> again to resume them.` |
| Changes, last save failed | `Warning: refine could not save your latest changes to <path> (<error>), so they are not kept.` |
| Lock not acquired in time | The existing "could not be checked" line, with "unsaved changes" reworded to "the save state". |

None of these lines mention export or `POST /api/tarball`. Whether the
operator exported is not something refine records (§ 7).

## 3. Keyboard, ARIA and focus

**Toolbar.**

- "Changes saved" is static text, not a live region: it would otherwise be
  announced after every toggle, on top of each change's own announcement.
  The check icon is `aria-hidden`. A screen reader reaches the text by
  reading the toolbar.
- The "Not saved" `Label` is non-interactive text with its own words; no
  icon carries meaning alone. It is not in the Tab order.

**Page alert.** The alert follows the WAI-ARIA disclosure pattern, with the
button inside the alert's heading, as an accordion header does.

- The title is a `<button>` inside the alert's `h4`. Its accessible name is
  the title text. `aria-expanded="true"` or `"false"`, and
  `aria-controls="autosave-failure-details"`, the id of the details
  element. The details are rendered only while expanded; axe accepts an
  `aria-controls` target that is absent while `aria-expanded="false"`.
- **Keyboard:** the button is in the Tab order where the alert sits, before
  the "Change not applied" alerts and the main content. Enter and Space
  toggle it. There is no Escape handling: this is a disclosure, not a
  popup.
- **Focus:** toggling keeps focus on the button. Nothing moves focus to the
  alert when it appears, or away from it when it goes. If the button has
  focus when the alert goes away (a transient failure clears), focus moves
  to the main content container (`mainContentRef`, already `tabIndex={-1}`),
  so it is not lost to `body`.
- The caret icon (right when collapsed, down when expanded) is
  `aria-hidden`; the state is in `aria-expanded`.
- **Announcement:** the alert group is *not* a live region, because
  expanding the details inside a live region would read them out again on
  every toggle. A visually hidden `role="status"` element, mounted with the
  app and empty until needed, receives the title text when a failure with a
  new key (path, error, `retrying`) arrives. So the condition is announced
  once when it starts, again only when the error changes, and never on
  expand or collapse. Recovery from a transient failure is not announced
  (§ 6).
- No information is in a tooltip: the path and error are in the details,
  which are keyboard and screen-reader reachable.

## 4. PatternFly components and tokens

`ToolbarItem` with `visibility={{ default: "hidden", lg: "visible" }}` for
the saved text; `CheckCircleIcon` with
`--pf-t--global--icon--color--status--success--default`; `Label` with
`status="warning"`. Toolbar text uses the same small text the stats use
(`Content component="small"`).

The alert is `Alert variant="warning" isInline` inside an `AlertGroup`
without `isLiveRegion`, with no `actionClose`. Its `title` is a
`Button variant="plain"` with `AngleRightIcon` or `AngleDownIcon` as the
icon and `aria-expanded` and `aria-controls` passed through. The status
message uses the `pf-v6-screen-reader` class.

**The gap, and why not PatternFly's expandable alert.** `Alert isExpandable`
was checked and does not fit: its expanded state is internal, so it cannot
open expanded or remember a collapse across a re-render keyed by failure;
it always starts collapsed; its toggle sets `aria-expanded` but no
`aria-controls`; and the toggle is a separate caret beside the title rather
than the title itself. One CSS rule makes the plain button inherit the
alert title's font and color (`font: inherit; color: inherit`); no new
tokens.

## 5. Must have now

All of it, in one round. The Rust part is in the refine and web crates and
the CLI, a few dozen lines; it should get a Rust-lane review whoever writes
it.

1. `RefineSession` records the save state of § 2.3, set in every exit path
   of `try_autosave`, with a public getter and a setter the launch check
   uses. `durability_degraded` stays as the skip switch.
2. The launch check of § 2.2: a `probe_writable(tarball)` beside
   `save_session` in `autosave.rs`, called from `run_refine` after the
   session is resolved, printing the start line or the warning and
   recording a failure on the session.
3. `autosave` on `ViewResponse` and `AggregateViewResponse`, and in the
   TypeScript types.
4. The toolbar status and the page alert of § 2.4, with the keyboard, ARIA,
   focus and announcement contract of § 3, in both the single-host app and
   the fleet app. Network errors never set `failed` (§ 2.5).
5. The stop lines of § 2.6.
6. Tests:
   - refine unit: a read-only tarball directory gives `failed` with
     `retrying: false` and skips later saves; `probe_writable` fails there,
     passes in a writable directory, and leaves the directory listing
     unchanged.
   - CLI: the warning and no start line on a read-only directory, the start
     line otherwise; the existing refine command tests updated for the new
     stop lines.
   - web: both views carry `autosave`, including a launch-check failure
     before any change.
   - Vitest: the three toolbar states; the alert's two titles and two
     detail bodies; no close button; expanded on first appearance;
     `aria-expanded` and `aria-controls` follow Enter and Space; a collapse
     holds across later views with the same failure and a new failure opens
     expanded; the status element gets the title once per failure key and
     not on toggle; a rejected fetch leaves the state as it was; focus moves
     to the main content when a focused alert goes away.
7. `docs/how-to/review-and-refine.md` § Autosave: one sentence on the launch
   warning, one on the toolbar status and the alert. CHANGELOG entry under
   `[Unreleased]`.

## 6. Edge cases kept and cut

Kept, because they are the cases the feature exists for:

- **Tarball in a directory refine cannot write** (copied from read-only
  media, an NFS export, another user's directory): the launch warning, then
  `failed`, `retrying: false`, from first load.
- **Disk full or a transient I/O error:** the launch check usually passes
  (it writes no bytes); the first failing change gives `failed`,
  `retrying: true`, and the state goes back to `saved` on the next
  successful write.
- **Directory becomes unwritable after launch** (remounted, permissions
  changed): no launch warning; the first failing change raises the alert.

Cut, with the reason:

- **A check that passes but a rename that fails**, such as a sticky
  directory holding another user's sidecar. Rare and operator-made; the
  first save reports it.
- **Announcing recovery.** A transient failure that clears is rare, and the
  toolbar text and the vanished alert already show it.
- **Remembering the collapse across a reload.** Would need storage for one
  boolean; a reload showing the details once more costs a click.
- **Two refine processes on one tarball.** Both write the same sidecar, last
  writer wins. Operator-created, unusual, and the operator can avoid it
  unaided.
- **Tarball deleted or replaced while refine runs.** The hash fails and the
  state is `failed`; no special text. Rare and self-inflicted.
- **Viewed marks lost on restart.** A reading aid, not a decision. Saving
  them would add a schema field to the sidecar for little value.
- **Client-only page state on reload** (open section, open draft, typed but
  unsent password). The operator redoes it in seconds; the open section is
  the back-button line of the same backlog item.
- **A `beforeunload` "leave page?" prompt.** Nothing the server holds is
  lost on reload, so the prompt would be a false alarm every time.

## 7. Future

- **Export tracking.** Record the generation of the last export, so the
  page and the stop line can say "Exported" or "Changed since export". The
  server only knows the bytes were sent, not that the browser saved them,
  so it is weaker than it looks; worth it if operators report stopping
  refine without exporting.
- **Hash the tarball once.** `try_autosave` rehashes the whole tarball on
  every change, under the session lock (`session.rs:1014`). With a large
  tarball that is latency on every toggle. Hashing once at load (and at
  resume) removes it. Related to
  `inspectah-view-path-blocks-a-worker-under-the-session-lock`.
- **An "Export now" action link** in the alert details, opening the Export
  dialog. Needs the dialog's open state lifted out of `AppShell`.

## 8. Options

Two smaller calls inside the rulings, each with a recommendation the rest
of the spec is written to.

**The toolbar "Not saved" label.**

- **A (recommended): keep it, non-interactive.** The main content scrolls
  and takes the alert with it; the toolbar does not. Without the label, an
  operator working further down a section has no sign that saving stopped.
- **B: drop it, and leave the toolbar empty while failed.** One fewer place
  that says "Not saved", but the empty slot reads the same as a fresh
  session, and the warning is out of sight most of the time.

**The alert's default state.**

- **A (recommended): expanded on first appearance, then the operator's
  choice per failure, cleared by a reload.** The first sight carries the
  path and the fix; after that the operator decides how much room it takes.
- **B: always collapsed.** Smallest footprint, but the first time the alert
  appears it says nothing about what to do, which is the part the operator
  needs most.

## 9. Decisions

1. **Scope:** the full must-have list of § 5, in one round
   (Mark Russell, 2026-12-14).
2. **Status source:** the view responses carry `autosave`, not
   `/api/health`, which would lag a change by a poll interval and tie this
   feature to the disconnected-state poll (Mark Russell, 2026-12-14).
3. **Failure alert:** refine checks at launch whether it can write the
   session file and warns in the terminal before any work; the page alert
   collapses to one line that is itself the control and never fully closes,
   with the path, the error and the advice in its expanded details
   (Mark Russell, 2026-12-14).
4. **Export tracking** stays in Future, and the stop line no longer
   mentions export (Mark Russell, 2026-12-14).

## 10. Strongest case against

The failure this spec guards against needs a tarball in a directory refine
cannot write, and the documented workflow copies the tarball to the
operator's own workstation, where that almost never happens. The launch
check now catches that case before any work, in the place the operator is
already looking when refine starts. On that reading, the launch warning and
the stop line carry nearly all the value, and the page alert with its
hand-built disclosure, the status element, the per-failure collapse memory
and a new API field are page chrome and contract for the remaining sliver:
a directory that stops being writable mid-session, or a full disk. The
persistent "Changes saved" text also restates what the docs already say.

What would change the recommendation: if real use shows refine is often run
on a tarball the operator did not copy (on the scanned host, from shared or
read-only storage), or that operators start refine from a launcher and
never read the terminal, the page alert matters as written. If neither
shows up, the cut-down version is items 1, 2 and 5 of § 5 plus the stop
lines' tests, and the page work waits for a report of a mid-session failure.

## Related

- `process-docs/skills/refine-server-shutdown.md`: why the stop check uses
  `try_lock` with a bound, which the new stop lines keep.
- `process-docs/skills/refine-server-trust-boundary.md`: the sidecar path
  in the API is no new exposure; every route already reads the session.
- `docs/how-to/review-and-refine.md` § Manage your session.
