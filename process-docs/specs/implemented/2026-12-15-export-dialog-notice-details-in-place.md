# Export Dialog Notices: Show the Details in Place

## Metadata

| Field | Value |
|---|---|
| Date | 2026-12-15 |
| Status | Implemented on inspectah main: `0fcf354f9` (details open in place), `cf2e175b8` (link counts and dialog scan tests), and the skills correction `6878a694f`. The decision it implements is Mark Russell's (2026-12-15). |
| Scope | The machine-state notice and the Not carried notice in the Export dialog: their main control expands the details in place, and the expanded details carry the link that leaves the dialog. |
| Out of scope | The reveal paths the leave-the-dialog links call (`App.tsx` `handleReviewNotCarried` and `handleReviewMachineState`, `AppShell.tsx` `handleReviewMachineState`, the groups' reveal effects): they stay as they are. The notice titles. Wiring the links in a fleet (§ 2). The manual screen reader pass (`inspectah-refine-stacked-dialogs-screen-reader-pass`). |
| Decision it implements | The machine-state notice's main control opens its details inside the dialog, and the expanded details carry a link that leaves the dialog for the Configuration Files section (Mark Russell, 2026-12-15). The Not carried notice follows the same pattern, per the backlog item. |
| Backlog item | `inspectah-export-dialog-review-buttons-leave-the-dialog-instead-of-showing-details`. |
| Verified | Code read at inspectah `0bffe2364` (2026-12-15); `crates/web/ui/src` is unchanged since `a08c31268`, so the item's line numbers hold. PatternFly read from the installed `@patternfly/react-core` 6.5.1 (`dist/esm/components/Alert/Alert.js`, `AlertToggleExpandButton.js`) and the patternfly.org alert design guidelines. Nothing was run for this spec. |

**No code, user documentation, or CHANGELOG entry was written to produce this file.**

## 1. Problem

Each notice is a PatternFly expandable inline alert with two controls. The labelled action link ("Review machine state", "Review not-carried packages") closes the dialog and reveals the group in another section. The details the operator wants at export time open only from the alert's small icon-only chevron. So the obvious control leaves, and the control that answers "what is this?" is the one people miss.

## 2. Questions for Mark

None blocks implementation.

- **Scope, answerable later: a fleet gets no leave-the-dialog link.** `AggregateApp.tsx` passes neither `onReviewNotCarried` nor `onReviewMachineState` to `AppShell`, so in a fleet both notices have no action link today, and after this change they have the in-place details and no link (§ 7). Wiring the fleet reveal touches `AggregateApp.tsx` and is a separate change. Recommendation: ship this as specified, and run the fleet wiring as the next step if you want the link there.

## 3. Behavior

Both notices behave the same way. Each has its own expanded state, held in `ExportDialog`.

| State | Under the title | Body | Leave-the-dialog link |
|---|---|---|---|
| Collapsed (on every open of the dialog) | "Show details" | not rendered | not rendered |
| Expanded | "Hide details" | the details (§ 4) | rendered after the body, when the review handler is passed |

- Activating the toggle (click, Enter, Space) flips the state. Nothing else changes: the dialog stays open, Export keeps its enabled state.
- Activating the leave-the-dialog link calls the existing `handleReviewMachineState` or `handleReviewNotCarried`, unchanged: the dialog closes and the group is revealed in its section.
- **Each open of the dialog starts collapsed.** The state now lives in `ExportDialog`, which stays mounted while the `Modal` unmounts its children, so it has to be reset explicitly: in `handleClose`, and next to the successful export's direct `onClose()` call. Today's behavior is the same, because the alert's own state goes with the unmounted alert.
- The two notices are independent: expanding one leaves the other as it is.

### Wording (recommendation)

| Control | Text |
|---|---|
| Toggle, collapsed | Show details |
| Toggle, expanded | Hide details |
| Machine-state link, N > 1 | See all N machine-state files in Configuration Files |
| Machine-state link, N = 1 | See the machine-state file in Configuration Files |
| Not carried link, N > 1 | See all N not-carried packages in Packages |
| Not carried link, N = 1 | See the not-carried package in Packages |

This keeps the item's "Show details" / "Hide details" and refines its link text in one way: the noun carries the group's name. "See all 186 packages in Packages" reads as the whole package list, which has thousands; "186 not-carried packages" names the list the operator lands on. The counts are the counts the target groups show in their own toggles, so the number on the link is the number the operator sees on arrival:

- machine state: `machineStateRows.length`, the `Machine state (N)` count from `machineStateToggleText`. This is every row, so it can be larger than the title's "left out" count when the operator included some; "all" covers that.
- Not carried: `notCarriedPackages.length`, the `Not carried (N)` count in `NotCarriedGroup`.

"Configuration Files" and "Packages" are the section labels the sidebar shows (`MainContent.tsx` `config: "Configuration Files"`). All of these are React labels; no new server text is needed.

## 4. Composition

The fix drops `isExpandable` and `toggleAriaLabel` from both alerts, so they render as plain inline alerts whose children PatternFly always shows, and builds the disclosure inside the children:

```
Alert (info, inline, component="h2", title=<span id={titleId}>…</span>)
  children:
    Button variant="link" isInline  "Show details" / "Hide details"
    {expanded && <div id={detailsId}> …details… </div>}
  actionLinks:
    {expanded && handler && <AlertActionLink>See all N … in …</AlertActionLink>}
```

- **Machine-state details:** today's body, unchanged, with one wording fix: when there are no provisioning steps, "The other files are recreated without any step." becomes "These files are recreated without any step.", since there is no step list for "other" to refer to.
- **Not carried details:** today's body, unchanged.
- The details container takes `marginTop: var(--pf-t--global--spacer--sm)` so it does not sit against the toggle. No other new styling.
- The link stays an `AlertActionLink` in `actionLinks`, PatternFly's slot for an alert's actions. Rendering it only when expanded puts it after the details in DOM and visual order, which is what "inside the expanded details" means here.

## 5. Which toggle goes: PatternFly's chevron (strong recommendation)

1. **PatternFly cannot be driven from outside.** In 6.5.1 the expandable alert keeps its expanded state internally (`Alert.js`: `useState(false)`, toggled only by its own chevron) and has no `isExpanded` or `onToggle` prop. A labelled button cannot control it, so "make the alert controlled" means not using `isExpandable`.
2. **One state, one control.** Two toggles for the same details is the duplication the item warns about, and the icon-only one is the control Mark found too small to notice.
3. **Dropping the button instead contradicts the decision**, which makes the labelled main control the one that opens the details.

PatternFly's design guidelines describe the expandable alert only as "The expansion reveals additional information" and say nothing about where the toggle sits or whether it may be labelled. They do allow interactive elements in an inline alert's body and a navigation link in the description. The composition above stays inside that: an inline alert, a link-styled button in its body, and an action link in its action slot.

**Why the toggle sits under the title and not in the action slot (strong recommendation).** In the action slot, the toggle would follow the details in the DOM. Expanding would push the "Hide details" control down by the height of the body, away from the pointer and possibly below the dialog's scroll fold, and a screen reader user reading forward from the toggle would never meet the content it just revealed. Under the title, the control keeps its place above the content and the content follows it, which is the WAI-ARIA disclosure pattern and matches the stock expandable alert, whose chevron also leads.

## 6. Keyboard, focus and ARIA

**Tab order, collapsed:** the Not carried toggle, then the machine-state toggle (the Not carried notice renders first), then the existing controls. **Expanded:** toggle, then the leave-the-dialog link, then the next notice. The details contain no focusable element.

**Focus:**
- After toggling: focus stays on the toggle, and the details follow it in reading order. The toggle can shift on screen when the details open or close, because the `Modal` is vertically centred and its height changes; nothing pins its position, and nothing needs to.
- After the leave-the-dialog link: unchanged from today. The `Modal` closes; the group's reveal effect (`MachineStateGroup` and `NotCarriedGroup`, two animation frames after the section change) scrolls the group into view and focuses its own toggle.

**Toggle ARIA contract:**
- Role `button` (PatternFly `Button`), accessible name equal to its visible text, "Show details" or "Hide details", so Label in Name (WCAG 2.5.3) holds.
- `aria-expanded` `false` or `true`.
- `aria-controls={detailsId}` while expanded, when the container exists. The details are not rendered while collapsed, as the stock alert does today, so there is no hidden content for tests or assistive technology to find.
- `aria-describedby={titleId}`, pointing at a `span` wrapping the alert title (`useId`). Both notices have a "Show details" button in one dialog; tabbing skips the titles, so without the description a listener hears two identical buttons. With it, VoiceOver reads roughly "Show details, button, collapsed, 24 machine-state files left out · 2 provisioning steps".
- No live region. The state change is announced on the focused element; the new content is read by moving forward from the toggle.

**The leave-the-dialog link:** role `button` as today, accessible name equal to its text, which carries the count and the destination.

**The stacked dialogs pass.** This design adds no dialog and keeps the close-then-reveal path the pass already covers. When that pass runs, it should also note what is announced on the new toggles and on the leave link. This spec does not change that item's scope or close it.

## 7. Edge cases

| Case | Behavior |
|---|---|
| Machine state: rows, no provisioning steps | Title without the steps part (unchanged). Body is the fixed sentence from § 4 alone. |
| Machine state: rows, none left out, some steps | Title "0 machine-state files left out · 2 provisioning steps" (unchanged; see § 10). Body lists the steps. Link counts every row. |
| Machine state: steps but no rows | No notice: the notice shows only when `machineStateRows` is non-empty (unchanged). Whether the server can produce this was not checked. |
| Not carried: notice with zero unit owners | Does not happen: the server sends `not_carried_notice` only when at least one owner exists (`not_carried.rs`, `not_carried_notice_for_owners`). The existing title fallback stays; no new handling. |
| Singular counts | Link uses the N = 1 wording from § 3. Title and body plurals are unchanged. |
| Single host | Both links render, since `App.tsx` passes both handlers. |
| Fleet aggregate | Toggle and details work. No link, since no handler is passed (§ 2). Today a fleet has only the chevron, so this is a gain in its own right. |
| Both notices at once | Two independent toggles, each described by its own title; either, both or neither expanded. |
| Long details (many owners or steps) | The `ModalBody` scrolls as today. The toggle stays above the content it controls. |
| Narrow desktop widths | The small `Modal` keeps its width rules. The link text wraps inside the action group; the toggle text is short and does not wrap. |

## 8. PatternFly components and tokens

`Alert` (inline, not expandable), `Button` `variant="link"` `isInline`, `AlertActionLink`, `Content`. Token: `--pf-t--global--spacer--sm`. No custom component or token. Checked and not used: the `Alert` `isExpandable` mode (no controlled API in 6.5.1), and `ExpandableSection` inside the alert (its own toggle and caret would nest a second disclosure pattern inside the alert's heading structure for no gain).

## 9. Implementation notes

- Touches `crates/web/ui/src/components/ExportDialog.tsx` only, plus its tests. Remove `toggleAriaLabel` from both alerts. Keep `data-testid` values.

### Existing tests to update

Each test below names today's labels or scans today's notice. Each now expands the notice with "Show details", scoped to its notice, before using the link.

| Test | What changes |
|---|---|
| `ExportDialog.test.tsx` | The "Review …" buttons and the chevron's `toggleAriaLabel` give way to the toggle and the expanded link. |
| `AppShell.test.tsx`, `src/__tests__/MachineState.reveal.test.tsx` | The "Review …" buttons: expand first, then use the "See …" link. |
| `e2e/not-carried.spec.ts`, `e2e/machine-state.spec.ts` | Both labels: expand first, then use the link. |
| `e2e/a11y.spec.ts`, "the not-carried notice before the download" (near line 388) | Keeps its fleet collapsed scan, and gains the expanded scan below. |

### Acceptance cases

Vitest, in `ExportDialog.test.tsx`, for each notice (machine state and Not carried):
- Collapsed: the toggle reads "Show details", has `aria-expanded="false"` and no `aria-controls` attribute; no details container and no link are rendered.
- Expanded by click, by Enter and by Space, each from collapsed: the toggle reads "Hide details", has `aria-expanded="true"`, and its `aria-controls` names an element that exists and is this notice's details container, not the other notice's. A second activation collapses it and removes `aria-controls` again.
- Focus is on the toggle after each activation.
- The link is absent while collapsed, present when expanded with a handler, and absent when expanded with no handler. Its text carries the count from the data, with the singular wording at N = 1.
- With both notices shown, each toggle's accessible description equals its own notice's title text (`toHaveAccessibleDescription`), so the two "Show details" buttons are told apart.
- Expanding one notice leaves the other as it was.
- A reopened dialog starts with both notices collapsed, after Cancel and after a successful export.

Playwright with axe (`expectStrict` scoped to the dialog), in `e2e/a11y.spec.ts`:
- Single host, each notice from the recorded view its own Playwright spec already loads (`e2e/machine-state.spec.ts`, `e2e/not-carried.spec.ts`): the dialog scanned with the notice collapsed, then expanded. The both-notices case is covered in Vitest with built props, so no new recording is needed.
- Fleet: the existing collapsed scan of the Not carried notice, then the same notice expanded, scanned again. The fleet has no link (§ 7), so the expanded scan covers the details alone.

The machine-state axe test in `e2e/machine-state.spec.ts` scans the destination group, not the dialog; it stays as it is and does not stand in for the dialog scans above.

## 10. Future improvements (not in this change)

- Fleet links (§ 2).
- The machine-state title reads "0 machine-state files left out" when the operator included every row. A title for that case belongs with the title wording, not here.

## 11. Strongest case against this design

**The argument:** it gives up PatternFly's stock expandable alert for a hand-built disclosure inside a plain alert, and it costs a step: today the leave-the-dialog action is one click from the collapsed notice; after this change it is two, and an operator who already knows they want the Configuration Files section pays that every time. Keeping `isExpandable`, relabelling nothing, and only moving the chevron's prominence would stay closer to the design system.

**Why it does not change the recommendation:** the decision makes the labelled control the one that opens the details, which the stock alert cannot do, and the operator who wants to leave reaches the same place in one click from the sidebar.

**What would change it:** a PatternFly release that gives the expandable alert a controlled `isExpanded` and `onToggle` with a labelled toggle (worth checking during the planned `@patternfly/react-core` 6.7 upgrade; not checked for this spec), which would let the stock component do this with no hand-built disclosure; or a walkthrough in which operators reach for the leave-the-dialog link from the collapsed notice more often than for the details.
