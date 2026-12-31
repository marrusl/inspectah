---
name: refine-fleet-lists
description: How the fleet refine page's lists of rows are built, which row is in the Tab order, how other rows' controls leave it, and what tests must do because of that.
---

# Refine: the Fleet Page's Lists

## Structure

`AggregateSection` draws each group's rows as a `ul`, named by the group, or
by the section when it shows one plain list. Each row (`AggregateItemRow`) is
an `li` that holds two things: its own line (`aggregate-item-row__main`) and,
when open, its detail. The `ul` keeps an explicit `role="list"`: Safari drops
the role of a list with `list-style: none`.

- An `li` allows no `aria-expanded`, so the state is on the disclosure button.
  A row that opens always has one, and a row with nothing to open has none.
- The row's `aria-label` is the item and its state (`fleetRowName`). What else
  the operator needs without a switch (a lock's reason, the section that
  decides) is in `aria-describedby`.
- Reveal scrolls the row's own line, not the `li`, whose detail can be taller
  than the page. The focus ring is drawn on that line for the same reason.

The fleet's Packages rows (`PackageList` with `mode="aggregate"`) follow the
same focus rules. A single host's rows do not: every switch there is a Tab
stop.

## The current row

`useCurrentRow` keeps one current row for each list, by item key and not by
index, so it survives a refresh and follows an item to another group. When the
item is gone, the next row of the old order that is left takes over, else the
one before. Focus or a click anywhere in a row makes it current. `onClickCapture`
is there because Safari gives a clicked button no focus.

`useRowControlTabStops` sets `tabindex="-1"` on the controls of every other
row, and gives them back what they had when their row becomes current. It works
on the DOM with a `MutationObserver`, not through props, so that it covers a
control added to a row or its detail, PatternFly's included. Do not
replace it with `inert` or `hidden`: those take the controls from the mouse and
from a screen reader's browsing. What it remembers is in a ref outside the
effect: StrictMode runs the effect twice, and a second run that starts with no
memory finds every control at -1 and never gives it back.

Not supported: a control whose own component changes its `tabIndex` while its
row is not the current one, such as one of a group with its own roving tab
stop. A control gets back the value it had when it was parked, so a 0 its
component has since made -1 comes back as 0, a Tab stop too many. No row holds
such a control today. A new control needs nothing only if its `tabIndex` never
changes; for one that does, this hook has to change first.

## When the focused row goes

`useAggregateFocusRecovery` runs after a refresh that left focus on the body:
the same control, its item's row, the list's current row, any row that shows.
With none, an empty section or closed groups only, it calls the section-change
focus, which takes the section heading. An item that moved into a closed group
is no exception: its group's button does not take the focus, so that there is
one landing, the one a section change has. A control that waits to take its
focus back (`useFocusReturn`) goes first: recovery holds until the wait ends,
then runs only if the focus is still on the body. Focus that moves during the
wait cancels it, even if the element that took it lets it go again. Recovery
leaves the focus alone while a dialog is open.

An RPM upload or removal replaces the row's button. The dialog returns focus to
the button that opened it, else to `findPackageRow`'s target: the row, or an
excluded row's switch. `FleetRpmButton` keys Upload and Remove apart, so that
one never inherits the other's focus and a second Enter does not undo the first.

## Keys

The row's handler returns unless the event's target is the row itself, so keys
in a control inside it are that control's. `Space` and `x` go through the
control's `requestChange(row)`: the argument is where Cancel returns focus.
The handler calls `preventDefault` on a toggle key before any check, then drops
a repeat: a key that changes nothing must still not scroll the page, and a held
one must not toggle again as each request settles.

## Tests

- Click the row's line (`row.firstElementChild`), not the row: a click in the
  middle of an open row lands in its detail.
- Tab reaches one row's controls only. Move to the row with `j` first, as
  `moveToRow` in `e2e/kernel-arguments.spec.ts` does.
- jsdom runs the observer in a microtask: await a user event, or `waitFor`,
  before reading `tabIndex` after a change.
- A recorded view with a lower `generation` than the one shown is dropped, so
  an undo needs a recording made after the undo, not the first view again.
- The whole-page scans in `e2e/fleet-lists.spec.ts` name each control that
  opens a detail, by section. A recorded view with a new one fails the count
  until the list names it.

## Related

- [refine-section-history](refine-section-history.md): where focus goes on a
  section change.
- [web-disposition-contract](web-disposition-contract.md): the switch in a row.
