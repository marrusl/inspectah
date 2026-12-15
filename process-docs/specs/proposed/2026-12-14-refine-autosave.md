# Refine Autosave: Show What Is Saved, and Say When It Is Not

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-14 |
| Status | Proposed. § 9 lists the decisions. |
| Scope | What the refine page and the refine terminal tell the operator about the session file refine already writes: a quiet saved state in the toolbar, a warning when a write fails, and accurate start and stop lines in the terminal. The small server change that lets the page know. |
| Out of scope | Any change to what is saved or when. Saving client-only page state (the open section, an unsent draft). Tracking whether the operator exported. The browser back button and the disconnected overlay, which are separate lines of the same backlog item. |
| Backlog item | `inspectah-web-ui-polish-batch`, the "Autosave UX improvements (roadmap, needs spec)" line. |
| Verified | Code read at inspectah `8a408c580` (2026-12-14). Line numbers are a convenience; the symbol name is the identifier. Nothing was run for this spec. |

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

### 2.2 What the server reports

`RefineSession` keeps the outcome of its last save attempt:

| State | Meaning |
|---|---|
| `none` | No save attempted yet: a fresh session with no changes. |
| `saved` | The last write succeeded. |
| `failed` | The last write failed. Carries the sidecar path, the error text, and `retrying: bool` (false once `durability_degraded` is set, true for a transient error, which the next change retries). A hash failure (`session.rs:1014-1019`) is `failed` with `retrying: true`. |

Both view responses carry it as `autosave`: the single-host view built by
`adapter::build_web_view` (which `/api/op`, undo, redo, reset and the other
mutation handlers return) and `AggregateViewResponse`
(`crates/web/src/aggregate_handlers.rs:51`). The page reads it from whichever
view it last received, so the state is current after every change with no
extra request.

### 2.3 What the operator sees

**Toolbar status.** In the StatsBar's end group, before Undo:

- `saved`: a check icon and the text "Changes saved". Plain text, not a
  control.
- `none`: nothing.
- `failed`: a PatternFly `Label` with `status="warning"` reading "Not
  saved". Shown at every width.

At widths below the `lg` breakpoint the `saved` text is hidden (it is
reassurance, and the toolbar is crowded there); `failed` stays.

**Page warning.** While the state is `failed`, an inline warning alert sits
at the top of the main content, directly above the "Change not applied"
alert group (`App.tsx:916`, `AggregateApp.tsx:992`):

- Title: "Changes are not being saved"
- Body, `retrying: false`: "refine cannot write the session file
  `<path>`: `<error>`. Your changes still apply and Export still works, but
  they are lost when refine stops. Export before you stop refine
  (Ctrl+Shift+E), or restart refine on a copy of the tarball in a directory
  you can write to."
- Body, `retrying: true`: "refine could not write the session file
  `<path>`: `<error>`. It tries again on your next change. Until a save
  succeeds, your latest changes are lost if refine stops."

The alert has no close button: it describes a condition that holds on every
change until it clears, and the toolbar label alone does not say what to
do. When a later save succeeds (`retrying: true` only), the alert goes away
and the toolbar shows "Changes saved".

**How it fits the existing alerts.**

- "Change not applied" (`OpFailureAlert`) is for a change the server
  refused or never received. A save failure is the opposite case: the
  change applied, only the file write failed. The two never share text, and
  both can show at once.
- The disconnected overlay (being changed to poll `/api/health`) owns the
  "server unreachable" case. The page never sets `failed` on its own from a
  network error: the server may well have saved. While the overlay shows,
  the toolbar keeps the last state it received; after reconnect, the next
  view sets it.

### 2.4 Reload, server restart, quitting refine

- **Browser reload:** the page refetches the view and shows its `autosave`
  state. A fresh session with no changes shows nothing; anything else shows
  what the server last recorded.
- **Server restart:** the operator answers the resume prompt in the
  terminal. A resumed session saves once on start (`session.rs:1115`), so
  the page shows "Changes saved" as soon as it reconnects.
- **Starting refine:** after "Starting refine server on ...", print one
  line: `Session saved to <sidecar path> after each change.`
- **Stopping refine:** replace the stop warning in `refine.rs:259-270`:

| Session at stop | Line printed |
|---|---|
| No change from the scan's defaults | Nothing (unchanged). |
| Changes, last save succeeded | `Your changes are saved in <path>. Run inspectah refine <tarball> again to resume them.` |
| Changes, last save failed | `Warning: refine could not save your latest changes to <path> (<error>), so they are not kept.` |
| Lock not acquired in time | The existing "could not be checked" line, with "unsaved changes" reworded to "the save state". |

None of these lines mention export or `POST /api/tarball`: whether the
operator exported is not something refine records (§ 7).

## 3. Keyboard, ARIA and focus

- Nothing new takes focus, and no status change moves focus.
- "Changes saved" is static text, not a live region: it would otherwise be
  announced after every toggle, on top of each change's own announcement.
  The check icon is `aria-hidden`. A screen reader reaches the text by
  reading the toolbar.
- The "Not saved" `Label` is non-interactive text with its own words; no
  icon carries meaning alone.
- The page warning renders inside an `AlertGroup` with `isLiveRegion`
  (polite), like `OpFailureAlert`, so it is announced once when it appears.
  The alert is keyed by the failure (path, error, retrying), so a change in
  the error text announces again and a repeat of the same failure does not.
- Recovery from a transient failure is not announced (§ 6).
- No information is in a tooltip: the path and error are in the alert body,
  which is keyboard and screen-reader reachable.

## 4. PatternFly components and tokens

`ToolbarItem` with `visibility={{ default: "hidden", lg: "visible" }}` for
the saved text; `CheckCircleIcon` with
`--pf-t--global--icon--color--status--success--default`; `Label` with
`status="warning"`; `AlertGroup isLiveRegion` and `Alert variant="warning"
isInline` with no `actionClose`. Text in the toolbar uses the same small
text the stats use (`Content component="small"`). No custom CSS or tokens.

## 5. Must have now

One round. The Rust part is in the refine and web crates and the CLI, a few
dozen lines; it should get a Rust-lane review whoever writes it.

1. `RefineSession` records the last save outcome as in § 2.2, set in every
   exit path of `try_autosave`, with a public getter. `durability_degraded`
   stays as the skip switch.
2. `autosave` on `ViewResponse` and `AggregateViewResponse`, and in the
   TypeScript types.
3. The toolbar status and page warning of § 2.3, in both the single-host app
   and the fleet app.
4. The start line and the stop lines of § 2.4.
5. Tests: a refine unit test that a read-only tarball directory gives
   `failed` with `retrying: false` and skips later saves; a web test that
   both views carry `autosave`; Vitest for the three toolbar states and the
   alert's two bodies, its live region and its absence of a close button;
   the existing refine command tests updated for the new stop lines.
6. `docs/how-to/review-and-refine.md` § Autosave: one sentence on the
   toolbar status and the warning. CHANGELOG entry under `[Unreleased]`.

## 6. Edge cases kept and cut

Kept, because they are the cases the feature exists for:

- **Tarball in a directory refine cannot write** (copied from read-only
  media, an NFS export, another user's directory): `failed`,
  `retrying: false`, from the first change.
- **Disk full or a transient I/O error:** `failed`, `retrying: true`, and
  back to `saved` on the next successful write.

Cut, with the reason:

- **Announcing recovery.** A transient failure that clears is rare, and the
  toolbar text and the vanished alert already show it.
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
- **An "Export now" action link** in the failure alert, opening the Export
  dialog. Needs the dialog's open state lifted out of `AppShell`.

## 8. Options

**Where the page reads the state.**

- **A (recommended): on the view responses.** Current after every change,
  no polling, no lag. Two builders to touch.
- **B: on `/api/health`.** One place, and the disconnected-overlay change
  is about to poll it. But the state then lags a change by up to one poll
  interval, and it couples this feature to a poll that exists for a
  different reason.

**Whether to show the saved state at all.**

- **A (recommended): quiet "Changes saved" text, hidden below `lg`.**
  Answers the operator's real question ("is my work kept if I close
  this?") on the page instead of in the docs, for one toolbar item.
- **B: failure only.** Silence means saved. Less chrome, but an operator
  who has not read the docs has no way to know that, and the first time
  they see the word "saved" is when it has failed.

**Whether the warning can be dismissed.**

- **A (recommended): no close button** while the condition holds.
- **B: dismissible, and the toolbar label stays.** Less intrusive, but the
  label alone does not say what to do, and the condition gets worse with
  every change made after dismissing it.

## 9. Decisions for Mark

1. Status carrier: view responses (A) or `/api/health` (B).
2. Saved state: shown quietly (A) or failure only (B).
3. Failure warning: not dismissible (A) or dismissible (B).
4. Export tracking stays in Future, and the stop line stops mentioning
   export, rather than tracking export now.

## 10. Strongest case against

The failure this spec guards against needs a tarball in a directory refine
cannot write, and the documented workflow copies the tarball to the
operator's own workstation, where that almost never happens. On that
reading, a permanent toolbar item and a new API field are chrome and
contract for a near-zero case, and the honest fix is only the stop line,
which is the one piece that misleads every operator today. The persistent
"Changes saved" text also restates what the docs already say.

What would change the recommendation: if real use shows refine is often run
on a tarball the operator did not copy (on the scanned host, from shared or
read-only storage), the failure warning matters more and the case stands as
written. If operators never ask whether their work is kept, option B for the
saved state (failure only) is the better trade, and the must-have list
shrinks to items 1, 2, the failure half of 3, and 4.

## Related

- `process-docs/skills/refine-server-shutdown.md`: why the stop check uses
  `try_lock` with a bound, which the new stop lines keep.
- `process-docs/skills/refine-server-trust-boundary.md`: the sidecar path
  in the API is no new exposure; every route already reads the session.
- `docs/how-to/review-and-refine.md` § Manage your session.
