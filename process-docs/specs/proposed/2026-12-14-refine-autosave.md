# Refine Autosave: Show What Is Saved, and Say When It Is Not

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-14 |
| Status | Proposed. § 8 records the rulings; no calls are open. |
| Scope | What the refine page and the refine terminal tell the operator about the session file refine already writes: a launch check that warns before any work when the session file cannot be written, a quiet saved state in the toolbar, a one-line page alert while saving fails, and accurate start and stop lines in the terminal. The small server change that lets the page know. |
| Out of scope | Any change to what is saved or when. Saving client-only page state (the open section, an unsent draft). Restoring uploaded RPMs on load or resume (§ 1). Tracking whether the operator exported. The browser back button and the disconnected state, which are separate lines of the same backlog item (§ 2.6 says how this alert sits with the disconnected banner). |
| Backlog item | `inspectah-web-ui-polish-batch`, the "Autosave UX improvements (roadmap, needs spec)" line. |
| Verified | Code read at inspectah `6acfa1c8e` (2026-12-14), and the connection change's worktree at `ffe814977` for § 2.6; PatternFly behavior read from the installed `@patternfly/react-core` 6.5.1. Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Problem

Refine already autosaves the operator's decisions, and there is no
persistence gap to close for them. Every change that moves the session
timeline (apply, view directive, batch, undo, redo, reset) calls
`RefineSession::try_autosave`
(`crates/refine/src/session.rs:1860, 1895, 1934, 2004, 2018, 2035`), which
writes the whole timeline and cursor to `.inspectah-session-<stem>.json`
beside the tarball through a temp file and rename (`autosave::save_session`,
`crates/refine/src/autosave.rs:51-64`). The write finishes before the HTTP
response is built, inside the same session lock
(`crates/web/src/handlers.rs:375-395`). So a browser reload loses no
decision the server holds, closing the browser loses none, and stopping
refine loses none: the next `inspectah refine` on the same tarball offers to
resume (`crates/cli/src/commands/refine.rs:130-170`).

Uploaded RPMs are a partial exception, recorded here and not changed by this
spec. The files stay in `<stem>-uploads/`, but nothing rescans them on load
or resume: `ensure_upload_dir` (`session.rs:1182-1205`), which re-marks the
staged files, runs only when an upload is handled
(`crates/web/src/upload.rs:161, 421`). A resumed session therefore does not
know about earlier uploads until the operator uploads again.

The gaps are in what the operator is told:

1. **A failed save is silent on the page.** `try_autosave`
   (`session.rs:1008-1047`) reports a failure only with `eprintln!` to the
   server terminal. A permission or read-only error sets
   `durability_degraded` and every later save is skipped without another
   word. The mutation still returns 200 and the page shows the change as
   made. The operator learns that nothing was kept only when the next
   `refine` finds no session, or an old one.
2. **The page never says changes are saved.** Nothing in `crates/web/ui/src`
   mentions saving except the failure text "The change was not saved"
   (`MainContent.tsx:259`, `repoControl.ts:304`), which is about a refused
   change, not the session file. The docs say it
   (`docs/getting-started.md:283-285`, `docs/how-to/review-and-refine.md:786-790`);
   the page does not.
3. **The stop line contradicts the docs.** On Ctrl-C, refine prints
   "Warning: unsaved changes. Use POST /api/tarball to export before
   stopping." (`refine.rs:259-269`). "Dirty" there means the decisions
   differ from the scan's defaults (`session.rs:2309-2324`), not that
   anything is unsaved. It fires after every session with a change, even
   one that was exported, and it tells a page user to make an API call. It
   also stays silent in the one case where something is lost: a change back
   to the defaults (Undo or Reset) whose save failed, which leaves the older
   decisions in the session file for the next run to resume.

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

Before the server starts, refine reports whether it can write the session
file, so an operator on a read-only copy hears about it before making a
single decision rather than after.

**Where it runs.** In `run_refine`, after `open_session` returns a session
(the resume prompt answered, or skipped with `--yes` or when there is no
saved session) and before "Starting refine server on ...". It never reads
stdin, so it adds nothing to `--yes` and scripted runs.

**How it checks.** It depends on how the session was opened:

- **Resumed session.** `resume_from` has already made one real write
  (`session.rs:1115`), and the session's save state (§ 2.3) records how it
  went. The launch check reports that state and does not probe: a probe can
  pass where the real write failed (a hash failure, or a rename refused
  after the temp file was created), and a passing probe never clears a
  recorded failure.
- **Fresh session.** No write has run, so the state is `none`. Refine calls
  `tempfile::NamedTempFile::new_in(<sidecar directory>)` and drops the
  result at once. That is the first call `save_session` makes, so it fails
  for the same reasons a save would: permission denied, a read-only
  filesystem, a missing directory. `tempfile` deletes the file on drop, so
  the probe leaves nothing behind. It never writes the sidecar itself: a
  fresh session with no changes still leaves no session file, and the next
  run still sees no resume prompt. Only a crash in the moment between
  create and drop leaves a `.tmpXXXXXX` file, the same leftover an
  interrupted save can already leave.

**What it records.** A passing probe records nothing; the state stays
`none`. A failing probe sets the state to `failed`, classifying the error
the way `try_autosave` does: permission denied or read-only filesystem gives
`retrying: false`, anything else `retrying: true`. It does not set
`durability_degraded`, so the first change still attempts a real write and
the state follows that write's outcome, including `saved` if it succeeds.

**What it prints.** When the state after the check is `none` or `saved`,
the start line:

```
Session saved to <sidecar path> after each change.
```

When it is `failed`, instead of that line, on stderr. For a fresh session:

```
Warning: refine cannot write the session file <sidecar path>: <error>.
Your changes will apply and Export will work, but until refine can write
this file, your changes are lost when refine stops. To keep your work, stop
refine now (Ctrl-C) and run it on a copy of the tarball in a directory you
can write to.
```

For a resumed session, where copying the tarball alone would leave the
resumed decisions behind:

```
Warning: refine cannot write the session file <sidecar path>: <error>.
The session you resumed is still in that file, but until refine can write
it, new changes are lost when refine stops. To keep them, export before you
stop refine, then run refine on the exported tarball in a directory you can
write to.
```

Refine then starts as usual. The check warns and does not ask: a prompt
would break `--yes` and scripted runs, and an operator who only wants to
look at the findings loses nothing.

### 2.3 What the server reports

`RefineSession` keeps the outcome of its last save attempt, or of the
launch probe while no write has run:

| State | Meaning |
|---|---|
| `none` | No write attempted yet and the launch probe passed: a fresh session with no changes. |
| `saved` | The last write succeeded. |
| `failed` | The launch probe or the last write failed. Carries the sidecar path, the error text, and `retrying: bool`. `retrying` is false once `durability_degraded` is set, and for a permanent probe error; true for a transient error, which the next change retries. A hash failure (`session.rs:1014-1020`) is `failed` with `retrying: true`, its error text naming the tarball read. |

How the state moves:

- Every real write sets it: success gives `saved`, whatever came before,
  including the first write after a permanent probe failure; failure gives
  `failed` with that write's error.
- A save skipped because `durability_degraded` is set leaves the failure as
  it is.
- A refused or no-op request, which does not reach `try_autosave`, leaves
  the state as it is.
- The probe sets it only from `none`, and only to `failed` (§ 2.2).

Beside the state, the session keeps one internal flag for the stop line
(§ 2.7), not sent to the page: **a change is unsaved**. A change whose write
fails or is skipped sets it; a successful write clears it. The probe and
the resume write never set it: before the first change there is nothing the
file lacks.

Both view responses carry the state as `autosave`: the single-host view
built by `adapter::build_web_view` (which `/api/op`, undo, redo, reset and
the other mutation handlers return) and `AggregateViewResponse`
(`crates/web/src/aggregate_handlers.rs:51`). Both already carry
`generation`, which every timeline move increases.

### 2.4 How the page receives it

Both apps take `autosave` from the response to each successful change, at
once, not from the refetch that follows. Today neither would: the
single-host success path (`App.tsx:276-306`) invalidates the view and waits
for a refetch, and `useAggregateMutation` (`hooks/useAggregateMutation.ts:71-90`)
discards the mutation's view and fetches the aggregate one. A save failure
reported in a mutation response must show even when the refetch after it
fails.

- A small module beside the API client keeps the page's save state. Every
  client function that returns a view (`ViewResponse` or
  `AggregateViewResponse`) records that view's `autosave` and `generation`
  in it: the mutation functions in `api/client.ts` (`applyTimelineEntry`
  and its wrappers, undo, redo, `resetDefaults`, the batch and pin calls,
  and the rest that return `Promise<ViewResponse>`), `fetchView`, and
  `fetchAggregateView`. Recording in the client covers the components that
  call `applyOp` directly (`MainContent`, `ContainerSection`,
  `TunedSection`, `useUnitsSectionState`, `useKernelArgumentControls`)
  without touching each caller.
- **Generation order.** The module keeps the state from the highest
  generation it has received and ignores a view with a lower one, so a
  slow response cannot bring back "Changes saved" after a newer failure.
  An equal generation replaces it: the server writes only when the
  timeline moves, so two views at one generation carry the same state.
- A request that fails records nothing (§ 2.6).
- Both apps read the module through one hook (`useSyncExternalStore`). The
  fleet app keeps its aggregate refetch for the projection; only the save
  state comes from the module.

The module lives for the page's life; a reload starts it empty.

### 2.5 What the operator sees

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

**Page alert.** While the state is `failed`, an inline warning alert is the
first thing inside the main content container, above everything else there:

- Single-host: first child of `.inspectah-layout__main`, directly above the
  "Change not applied" alert group (`App.tsx:916`).
- Fleet: first child of `.inspectah-layout__main.aggregate-content`
  (`components/AggregateApp.tsx:961`), above `AggregateBanner`, the section
  search input and the "Change not applied" group, which today sit in that
  order.

It has no close button. It has two forms, and its one line is the control
that switches between them.

- **Collapsed:** one line, the title, as a disclosure button:
  - `retrying: false`: "Not saved: refine cannot write the session file"
  - `retrying: true`: "Not saved: refine could not write the session file"
- **Expanded:** the same line, then the details:
  - `retrying: false`: "Path: `<path>`. Error: `<error>`. Your changes
    still apply, but until refine can write this file they are lost when
    refine stops. Export before you stop refine (Ctrl+Shift+E). To have
    later changes saved, run refine on the exported tarball in a directory
    you can write to. Export needs a connection to refine: if a connection
    notice is showing, follow it first."
  - `retrying: true`: "Path: `<path>`. Error: `<error>`. refine tries again
    on your next change. Until a save succeeds, your latest changes are
    lost when refine stops. If this keeps happening, export before you stop
    refine (Ctrl+Shift+E) and run refine on the exported tarball in a
    directory you can write to. Export needs a connection to refine: if a
    connection notice is showing, follow it first."

Neither form offers restarting on a copy of the original tarball: once work
has been done, that copy holds none of the decisions in memory. The export
does (`RefineSession::export_plan` builds it from the projected snapshot),
so refine on the exported tarball starts from them; the undo history stays
behind. The launch warning keeps its stop-and-copy advice for a fresh
session, because no work exists yet.

**Default state and collapse memory.** Expanded the first time a failure
appears, because the operator has not yet seen the path, the error or what
to do. A failure is identified by its key: path, error text and
`retrying`. When the operator collapses a failure, the page remembers that
key; expanding it again forgets it. A failure whose key the page remembers
renders collapsed, including one that clears and later returns with the
same key; any other failure renders expanded, because it is new
information. The memory lives in `App` and `AggregateApp`, which stay
mounted, like `useOpFailure`. A browser reload clears it, so the alert
opens expanded once more; a reload is a fresh look, and one expanded alert
is a small cost.

Collapse memory and announcement (§ 3) are separate: the memory decides how
the alert renders, the announcement follows transitions between received
states, and neither reads the other.

**Recovery.** When a later write succeeds, whatever `retrying` said, the
alert goes away and the toolbar shows "Changes saved". This covers a
transient failure that clears and a permanent probe failure followed by a
first write that succeeds. Once `durability_degraded` is set, no write runs
again in that process, so the alert stays.

**How it fits the existing alerts.**

- "Change not applied" (`OpFailureAlert`) is for a change the server
  refused or never received. A save failure is the opposite case: the
  change applied, only the file write failed. Neither alert mentions the
  other's subject, and both can show at once: the save alert above,
  because it is a standing condition, and the per-change failures below it.
- Nothing in either alert or the label repeats the terminal text word for
  word; the terminal says it once, at launch and at stop.

### 2.6 Network errors and the disconnected state

A parallel change adds a disconnected state: when the server stops
answering, a dialog opens, closes to a persistent warning banner, and later
says "Connection restored. Reload to continue." Throughout, and until the
reload, its `changeGate` refuses every request that is not a GET before it
leaves the browser, Export's `POST /api/tarball` included
(`api/changeGate.ts`, `api/client.ts:270` in that worktree).

- The page never sets `failed` from a network error, a timeout, a refused
  `changeGate` request or a non-2xx response. The save state changes only
  when a view arrives; a request that fails leaves the last received state
  alone. The server may well have saved, and the disconnected state already
  owns "the server is unreachable".
- While disconnected and until the reload, the toolbar and the alert keep
  the last state received, and the alert keeps its form (collapsed or
  expanded). Writes are blocked, so no new save can fail behind the
  operator's back. The alert's Export advice says it needs a connection
  (§ 2.5), so it does not contradict the banner.
- **Vertical order, top down:** the disconnected banner, then the save
  alert, then the "Change not applied" group. The banner wins because it
  blocks every write and makes the other two stale; the save alert describes
  a condition of the session file, which the banner does not change.
- After the operator reloads, the page reads the state fresh from the
  first view.

### 2.7 Reload, server restart, quitting refine

- **Browser reload:** the page refetches the view and shows its `autosave`
  state. A fresh session with no changes shows nothing; anything else shows
  what the server last recorded.
- **Server restart:** the operator answers the resume prompt in the
  terminal; the resume write runs, and the launch line reports its outcome
  (§ 2.2). The page shows that state once the operator reloads, after the
  disconnected state's "Reload to continue": "Changes saved" if the resume
  write succeeded, the alert if it failed.
- **Stopping refine:** replace the stop warning in `refine.rs:259-269`. The
  check keeps its bounded `try_lock` (`POST_SERVE_LOCK_WAIT`) and reads
  everything it needs under that one guard: the unsaved-change flag, the
  failure's path and error, and `is_dirty()`. A failed save outranks
  "matches the defaults": after a failed Undo or Reset back to the
  defaults, the session file still holds the older decisions, and the next
  run would resume them.

| Session at stop | Line printed |
|---|---|
| A change is unsaved (§ 2.3), whatever the decisions now are | `Warning: your latest changes were not saved to <path> (<error>). Running refine on this tarball again starts from the last session that was saved, if any.` |
| Otherwise, decisions differ from the scan's defaults | `Your changes are saved in <path>. Run inspectah refine <tarball> again to resume them.` |
| Otherwise | Nothing (unchanged). |
| Lock not acquired in time | The existing "could not be checked" line, with "unsaved changes" reworded to "the save state". |

The second row is also right for a resumed session whose resume write
failed and which made no change since: the file still holds the resumed
decisions. None of these lines mention export or `POST /api/tarball`.
Whether the operator exported is not something refine records (§ 7).

## 3. Keyboard, ARIA, focus and announcements

**Toolbar.**

- "Changes saved" is static text, not a live region: it would otherwise be
  announced after every toggle, on top of each change's own announcement.
  The check icon is `aria-hidden`. A screen reader reaches the text by
  reading the toolbar.
- The "Not saved" `Label` is non-interactive text with its own words; no
  icon carries meaning alone. It is not in the Tab order.

**Page alert.** The alert follows the WAI-ARIA disclosure pattern, with the
button inside the alert's heading, as an accordion header does.

- **Heading level:** `h2`. The shell's `h1` is the visually hidden
  "inspectah refine" (`AppShell.tsx:308`), section headings are `h2`
  (`MainContent.tsx:981`), and this alert stands at page level, not under a
  section. PatternFly's default for an alert title is `h4`.
- The title is a `<button>` inside the alert's `h2`. Its accessible name is
  the title text. `aria-expanded="true"` or `"false"`, and
  `aria-controls="autosave-failure-details"`, the id of the details
  element. The details are rendered only while expanded; axe accepts an
  `aria-controls` target that is absent while `aria-expanded="false"`.
- **Keyboard:** the button is the first Tab stop in the main content
  container, before the fleet banner and section search and before the
  "Change not applied" alerts. Enter and Space toggle it. There is no
  Escape handling: this is a disclosure, not a popup.
- **Focus:** toggling keeps focus on the button. Nothing moves focus to the
  alert when it appears. When the alert goes away, focus moves only if the
  button held it at that moment: then it goes to the main content container
  (`mainContentRef`, `tabIndex={-1}`), so it is not lost to `body`. If focus
  was anywhere else, it stays there. The single-host container already has
  the ref and `tabIndex={-1}` (`App.tsx:139, 912-914`); the fleet container
  has neither and gets both.
- The caret icon (right when collapsed, down when expanded) is
  `aria-hidden`; the state is in `aria-expanded`.
- No information is in a tooltip: the path and error are in the details,
  which are keyboard and screen-reader reachable.

**Announcements.** The alert group is *not* a live region, because
expanding the details inside a live region would read them out again on
every toggle. Each app mounts one visually hidden status region with the
app, empty until needed, driven by `useLiveAnnouncement`
(`hooks/useLiveAnnouncement.ts`), with the keyed child that hook expects so
a repeated text is read again: the same markup `RepoBar` uses
(`components/RepoBar.tsx:392-400`, `role="status"`, `aria-live="polite"`,
`aria-atomic="true"`, class `inspectah-sr-only`).

What is announced depends on the change between the previous received state
and the new one, compared by failure key:

| Previous | New | Announced |
|---|---|---|
| no failure (`none`, `saved`, or nothing yet received) | `failed`, key K | the title of K |
| `failed` K | `failed` K | nothing |
| `failed` K | `failed` K2 | the title of K2, even when its words match K's |
| `failed` | `saved` | "Changes saved" |
| `none` or `saved` | `saved` | nothing |

So a failure that clears and returns (`failed` K, `saved`, `failed` K) is
announced each time it starts, and keeps its collapsed form if the operator
collapsed it. Expanding and collapsing announce nothing. Ordinary
successful saves stay silent.

## 4. PatternFly components and tokens

`ToolbarItem` with `visibility={{ default: "hidden", lg: "visible" }}` for
the saved text; `CheckCircleIcon` with
`--pf-t--global--icon--color--status--success--default`; `Label` with
`status="warning"`. Toolbar text uses the same small text the stats use
(`Content component="small"`).

The alert is `Alert variant="warning" isInline component="h2"` inside an
`AlertGroup` without `isLiveRegion`, with no `actionClose`. Its `title` is a
`Button variant="plain"` with `AngleRightIcon` or `AngleDownIcon` as the
icon and `aria-expanded` and `aria-controls` passed through. The status
region uses the repo's existing `inspectah-sr-only` class.

**The gap, and why not PatternFly's expandable alert.** `Alert isExpandable`
was checked and does not fit: its expanded state is internal, initialized
to collapsed with no prop to control it, so it cannot open expanded or
render collapsed for a remembered failure; and the toggle is a separate
caret beside the title rather than the title itself. (It also sets no
`aria-controls`, which a disclosure may omit; that alone would not justify
the composition.) One CSS rule, scoped to the new alert, makes the plain
button inherit the alert title's font and color
(`font: inherit; color: inherit`); no new tokens, and nothing in the HTML
report changes.

## 5. Must have now

All of it, in one round. The Rust part is in the refine and web crates and
the CLI, a few dozen lines; it should get a Rust-lane review whoever writes
it.

1. `RefineSession` records the save state of § 2.3 and the unsaved-change
   flag, set in every exit path of `try_autosave` (skipped, hash failure,
   write failure, success), with public getters and a setter the launch
   probe uses. `durability_degraded` stays as the skip switch.
2. The launch check of § 2.2: a `probe_writable(tarball)` beside
   `save_session` in `autosave.rs`, called from `run_refine` only while the
   state is `none`, then the start line or the fresh or resumed warning
   from the resulting state.
3. `autosave` on `ViewResponse` and `AggregateViewResponse`, and in the
   TypeScript types.
4. The page's save state module and hook of § 2.4, recorded from the
   client's view-returning functions in generation order.
5. The toolbar status and the page alert of § 2.5, with the keyboard, ARIA,
   focus and announcement contract of § 3, in both the single-host app and
   the fleet app, including the fleet container's new `mainContentRef` and
   `tabIndex={-1}`. Network errors never set `failed` (§ 2.6).
6. The stop lines of § 2.7, read under the existing bounded lock.
7. Tests:
   - **refine unit:**
     - A read-only tarball directory: the first change gives `failed`,
       `retrying: false`, sets the unsaved flag and degrades; a later
       change is skipped and leaves the same failure and the flag set.
     - A transient write failure (a directory at the sidecar path makes the
       rename fail with an error that is not a permission error) gives
       `failed`, `retrying: true`; after the directory is removed, the next
       change gives `saved` and clears the flag.
     - A permanent probe failure recorded on a session whose directory is
       then writable: the first change gives `saved`.
     - A refused op and a no-op request leave the state and the flag as
       they were, both after `saved` and after `failed`.
     - `probe_writable` fails in a read-only directory, passes in a
       writable one, and leaves the directory listing unchanged.
   - **CLI:**
     - The binary with stdin closed (`< /dev/null`) and `--yes`: a fresh
       session in a read-only directory prints the fresh warning and no
       start line, and the server starts; in a writable directory, the
       start line.
     - The same with a saved session in a directory made read-only after
       it was saved: `--yes` resumes, the resume write fails, and the
       resumed warning prints.
     - The launch step on a session already `failed` in a writable
       directory prints the warning and leaves the failure: a passing probe
       never clears it.
     - The stop check: the saved line, nothing, the unsaved warning, and
       the lock-timeout line. A failed Undo back to the defaults and a
       failed Reset each print the unsaved warning, and the sidecar still
       holds the older timeline. The existing refine command tests are
       updated for the new lines.
   - **web (Rust):** both views carry `autosave`, including a probe failure
     before any change; an op response carries the state its own write
     produced.
   - **Vitest, in both the single-host and fleet apps where the behavior is
     shared:**
     - The three toolbar states.
     - The alert's two titles and two detail bodies; the title in an `h2`;
       no close button; expanded on first appearance; `aria-expanded` and
       `aria-controls` follow Enter and Space.
     - Collapse memory: a collapse holds across later views with the same
       key; collapsed K, then `saved`, then K again renders collapsed; a
       new key renders expanded.
     - Every row of the announcement table in § 3, including K to K2 with
       identical titles, and no announcement on toggle.
     - A mutation that returns `failed` followed by a rejected refetch
       shows the alert, in both apps; a direct `applyOp` caller's response
       updates the state; a view with a lower generation arriving after a
       newer one does not change it; a rejected request leaves the state.
     - Focus: removing the alert while its button has focus moves focus to
       the main content container; removing it while focus is elsewhere
       leaves focus there. Both apps.
     - Fleet placement: the alert is the first child of the main content
       container, before `AggregateBanner`.
     - **With the connection change:** through disconnected, dismissed to
       the banner, and "Connection restored. Reload to continue", the save
       state and the alert's form hold, the order is banner, save alert,
       "Change not applied", and Export's POST is still refused by
       `changeGate`. Whichever of the two changes lands second carries
       these cases.
8. `docs/how-to/review-and-refine.md` § Autosave: one sentence on the launch
   warning, one on the toolbar status and the alert, and one noting that
   uploads stay on disk but are not restored on resume. CHANGELOG entry
   under `[Unreleased]`.

The test list is the largest part of the round. If it does not fit, the
split is items 1, 2, 3 and 6 with their Rust and CLI tests first, and the
page (items 4 and 5) second; the terminal lines stand on their own.

## 6. Edge cases kept and cut

Kept, because they are the cases the feature exists for:

- **Tarball in a directory refine cannot write** (copied from read-only
  media, an NFS export, another user's directory): the launch warning, then
  `failed`, `retrying: false`, from first load.
- **Disk full or a transient I/O error:** the launch probe usually passes
  (it writes no bytes); the first failing change gives `failed`,
  `retrying: true`, and the state goes back to `saved` on the next
  successful write.
- **Directory becomes unwritable after launch** (remounted, permissions
  changed): no launch warning; the first failing change raises the alert.
- **A failed Undo or Reset back to the defaults:** the stop warning, from
  the unsaved-change flag.
- **Recovery from a failure:** announced once, as "Changes saved".

Cut, with the reason:

- **A probe that passes on a fresh session but a rename that fails**, such
  as a sticky directory holding another user's sidecar. Rare and
  operator-made; the first save reports it.
- **Remembering the collapse across a reload.** Would need storage for one
  set of keys; a reload showing the details once more costs a click.
- **A server restart the page does not notice.** The save module keeps the
  highest generation it saw; a restarted server's lower generation would be
  ignored until a reload. The connection change's reload requirement makes
  this rare.
- **Two refine processes on one tarball.** Both write the same sidecar, last
  writer wins. Operator-created, unusual, and the operator can avoid it
  unaided.
- **Tarball deleted or replaced while refine runs.** The hash fails and the
  state is `failed`; no special text. Rare and self-inflicted.
- **Uploads not restored on resume** (§ 1). An existing limitation of
  upload handling, not of autosave; restoring them is a separate change.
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

## 8. Decisions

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
5. **Toolbar label:** keep the non-interactive "Not saved" label while
   saving fails. The main content scrolls and takes the alert with it; the
   toolbar does not, so without the label an operator further down a
   section has no sign that saving stopped (Mark Russell, 2026-12-14).
6. **Alert default state:** expanded on first appearance, then the
   operator's collapse remembered per failure, cleared by a reload. The
   first sight carries the path and the fix; after that the operator
   decides how much room it takes (Mark Russell, 2026-12-14).

## 9. Strongest case against

The failure this spec guards against needs a tarball in a directory refine
cannot write, and the documented workflow copies the tarball to the
operator's own workstation, where that almost never happens. The launch
check catches that case before any work, in the place the operator is
already looking when refine starts, and the corrected stop line catches the
rest at the end. On that reading, the terminal carries nearly all the value,
and the page work is chrome and contract for the remaining sliver: a
directory that stops being writable mid-session, or a full disk. That page
work has grown in this revision: a client-side save module with generation
ordering, a transition table for announcements, focus recovery in two apps,
and tests that depend on a parallel change. The persistent "Changes saved"
text also restates what the docs already say.

What would change the recommendation: if real use shows refine is often run
on a tarball the operator did not copy (on the scanned host, from shared or
read-only storage), or that operators start refine from a launcher and
never read the terminal, the page alert matters as written. If neither
shows up, the cut-down version is items 1, 2 and 6 of § 5 with their
Rust and CLI tests, and the page work waits for a report of a mid-session
failure.

## Related

- `process-docs/skills/refine-server-shutdown.md`: why the stop check uses
  `try_lock` with a bound, which the new stop lines keep.
- `process-docs/skills/refine-server-trust-boundary.md`: the sidecar path
  in the API is no new exposure; every route already reads the session.
- `docs/how-to/review-and-refine.md` § Manage your session.
