import { useEffect, useRef, useState } from "react";
import { Button, ExpandableSection, Label } from "@patternfly/react-core";
import type { NotCarriedRow } from "../api/types";
import { useFocusReturn } from "../hooks/useFocusReturn";
import { rpmUploadKey } from "../hooks/useRpmUpload";
import { PACKAGE_ITEM_PREFIX } from "./PackageList";

/** DOM id of the group, the target of the Export dialog's review link. */
export const NOT_CARRIED_GROUP_ID = "not-carried-group";

export interface NotCarriedGroupProps {
  /** `not_carried_packages` from the view, rendered in array order. */
  rows: NotCarriedRow[];
  /** One-click include: the caller sends `SetInclude` with `row.item_id`. */
  onInclude: (row: NotCarriedRow) => void;
  isPending?: boolean;
  /** Rows (by `notCarriedPendingKey`) whose Include request is in flight. */
  pendingKeys?: ReadonlySet<string>;
  /**
   * When true, expand (the rest included), scroll into view and focus the
   * toggle, once.
   */
  reveal?: boolean;
  /** Called after a reveal was handled, so the caller can clear it. */
  onRevealed?: () => void;
  /** A search result's or link's item id; expands the group when it names a row. */
  revealItemId?: string;
}

const NO_PENDING: ReadonlySet<string> = new Set();

/** Stable row identity: `name.arch`, as in the package list. */
export function notCarriedRowKey(row: NotCarriedRow): string {
  return `${row.item_id.key.name}.${row.item_id.key.arch}`;
}

/**
 * The key a row's in-flight Include is held under: the package's name and
 * arch as a pair, as on its package-list row, so two packages that join to
 * one `name.arch` never share it.
 */
export function notCarriedPendingKey(row: NotCarriedRow): string {
  return rpmUploadKey(row.item_id.key);
}

/** Prefix of a row's test id; the rest is `notCarriedRowKey`. */
export const NOT_CARRIED_ROW_TESTID_PREFIX = "not-carried-row-";
const REST_TESTID = "not-carried-rest";

/** The row keys of the named list and of the rest, in display order. */
function listKeys(rows: NotCarriedRow[]): string[][] {
  return [
    rows.filter((r) => r.notable).map(notCarriedRowKey),
    rows.filter((r) => !r.notable).map(notCarriedRowKey),
  ];
}

/**
 * The Include button of each row on the page under `section`, by row key,
 * matched by test id as a string rather than a selector built from a name.
 */
function includeButtons(section: HTMLElement | null): Map<string, HTMLElement> {
  const buttons = new Map<string, HTMLElement>();
  if (!section) return buttons;
  for (const li of section.querySelectorAll<HTMLElement>("li[data-testid]")) {
    const id = li.getAttribute("data-testid") ?? "";
    const button = li.querySelector<HTMLElement>("button");
    if (id.startsWith(NOT_CARRIED_ROW_TESTID_PREFIX) && button) {
      buttons.set(id.slice(NOT_CARRIED_ROW_TESTID_PREFIX.length), button);
    }
  }
  return buttons;
}

/**
 * Where focus goes when the row `key` has left, its Include button with it:
 * the next surviving Include in the row's list, else the previous one, else
 * the rest toggle, else the group toggle, else the section heading when the
 * group is gone. `lists` are the lists as they were before the row left.
 */
function focusAfterRowLeft(
  key: string,
  lists: string[][],
  section: HTMLElement | null,
  container: HTMLElement | null,
): void {
  if (section) {
    const includes = includeButtons(section);
    const list = lists.find((l) => l.includes(key)) ?? [];
    const at = list.indexOf(key);
    const order = [...list.slice(at + 1), ...list.slice(0, at).reverse()];
    const neighbour = order.map((k) => includes.get(k)).find(Boolean);
    const toggle =
      section.querySelector<HTMLElement>(`[data-testid="${REST_TESTID}"] button`) ??
      section.querySelector<HTMLElement>("button");
    const target = neighbour ?? toggle;
    if (target) {
      target.focus();
      return;
    }
  }
  // The group is gone: the section heading, made focusable the way App's
  // last-resort heading focus does it.
  const heading = container?.querySelector<HTMLElement>("h2");
  if (!heading) return;
  if (!heading.hasAttribute("tabindex")) heading.setAttribute("tabindex", "-1");
  heading.focus();
}

/**
 * The count line for the rows that are not notable, in the words of the
 * Containerfile's count line: "other" only when some rows are named above it.
 */
function restLine(count: number, someNamed: boolean): string {
  const noun = count === 1 ? "package" : "packages";
  const other = someNamed ? "other " : "";
  return `${count} ${other}${noun} with no enabled unit and no changed files`;
}

/**
 * Auto packages the export leaves out (the Containerfile's `# Not carried`
 * block), each with a one-click include. The server orders the rows (unit
 * owners first) and decides which rows own an enabled unit and which are
 * notable; this component re-derives neither. As in the Containerfile, the
 * notable rows are named and the rest are counted in one line, here a
 * collapsed disclosure so each of them stays includable. An empty list
 * renders nothing, because the payload cannot tell "nothing listed" from
 * "the classifier fell back".
 */
export function NotCarriedGroup({
  rows,
  onInclude,
  isPending = false,
  pendingKeys = NO_PENDING,
  reveal = false,
  onRevealed,
  revealItemId,
}: NotCarriedGroupProps) {
  const [expanded, setExpanded] = useState(false);
  const [restExpanded, setRestExpanded] = useState(false);
  // A reveal of one of our rows expands the group in the same render, so
  // App finds the row on the page.
  const revealedRow = rows.some(
    (row) => `${PACKAGE_ITEM_PREFIX}${notCarriedRowKey(row)}` === revealItemId,
  )
    ? revealItemId
    : undefined;
  const [lastReveal, setLastReveal] = useState<string>();
  if (revealedRow !== lastReveal) {
    setLastReveal(revealedRow);
    if (revealedRow !== undefined) {
      setExpanded(true);
      setRestExpanded(true);
    }
  }
  const sectionRef = useRef<HTMLElement>(null);
  // The row whose Include was pressed last, until the view that settles it:
  // the lists as they were then, the element around the group, which holds
  // the heading once the group is gone, and whether focus was given back
  // to its Include, so that it is still ours to move.
  const includedRef = useRef<{
    key: string;
    pendingKey: string;
    lists: string[][];
    container: HTMLElement | null;
    focusReturned: boolean;
  } | null>(null);

  const moveFocusOn = () => {
    const included = includedRef.current;
    if (!included) return;
    includedRef.current = null;
    focusAfterRowLeft(
      included.key,
      included.lists,
      sectionRef.current,
      included.container,
    );
  };

  // Once the request settles, unless the operator moved on while it ran:
  // focus goes back to the Include of a row that is still listed, and past
  // a row that has left.
  const includeSent = useFocusReturn(
    includedRef.current !== null && pendingKeys.has(includedRef.current.pendingKey),
    () => {
      const included = includedRef.current;
      if (!included) return;
      const button = includeButtons(sectionRef.current).get(included.key);
      if (!button) return moveFocusOn();
      button.focus();
      included.focusReturned = true;
    },
  );

  // A row can also leave after its request settled, with a view that comes
  // later, and take the focus given back to its Include with it.
  useEffect(() => {
    const included = includedRef.current;
    if (!included || pendingKeys.has(included.pendingKey)) return;
    if (rows.some((r) => notCarriedRowKey(r) === included.key)) {
      // Listed in a view newer than the request: it was not included.
      includedRef.current = null;
      return;
    }
    if (included.focusReturned && document.activeElement === document.body) {
      moveFocusOn();
    }
    // `pendingKeys` is read, not watched: only a new list can drop the row.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rows]);

  useEffect(() => {
    if (!reveal) return;
    setExpanded(true);
    // The Export dialog's link promises every row, so the rest opens too.
    setRestExpanded(true);
    onRevealed?.();
    // Two frames: the section change that brought the packages view up
    // focuses the view's first row in the next frame (App.tsx), which would
    // scroll this group back out of sight if it ran after us.
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        const section = sectionRef.current;
        if (!section) return;
        section.scrollIntoView({ behavior: "smooth", block: "start" });
        section.querySelector("button")?.focus({ preventScroll: true });
      }),
    );
  }, [reveal, onRevealed]);

  if (rows.length === 0) return null;

  const owners = rows.filter((r) => r.owns_enabled_unit).length;
  const notable = rows.filter((r) => r.notable);
  const rest = rows.filter((r) => !r.notable);
  const toggleText =
    owners > 0
      ? `Not carried (${rows.length}) · ${owners} own an enabled unit`
      : `Not carried (${rows.length})`;

  const renderRow = (row: NotCarriedRow) => {
    const key = notCarriedRowKey(row);
    return (
      <li
        key={key}
        data-testid={`${NOT_CARRIED_ROW_TESTID_PREFIX}${key}`}
        className={
          row.owns_enabled_unit
            ? "inspectah-not-carried__row inspectah-not-carried__row--owner"
            : "inspectah-not-carried__row"
        }
      >
        <div className="inspectah-not-carried__main">
          <span className="inspectah-not-carried__name">
            {row.display_name}
          </span>
          <span className="inspectah-not-carried__repo">
            {row.source_repo}
          </span>
          {row.owns_enabled_unit && (
            <span className="inspectah-not-carried__units">
              <Label
                color="orange"
                isCompact
                data-testid="not-carried-owner-label"
              >
                Enabled on source host
              </Label>
              {row.enabled_units.map((unit) => (
                <code key={unit}>{unit}</code>
              ))}
            </span>
          )}
          {row.changed_files && (
            <Label
              color="blue"
              isCompact
              data-testid="not-carried-changed-label"
            >
              Has changed files
            </Label>
          )}
        </div>
        <Button
          className="inspectah-not-carried__include"
          variant="secondary"
          size="sm"
          aria-label={`Include ${row.display_name}`}
          isDisabled={isPending || pendingKeys.has(notCarriedPendingKey(row))}
          onClick={() => {
            includedRef.current = {
              key,
              pendingKey: notCarriedPendingKey(row),
              lists: listKeys(rows),
              container: sectionRef.current?.parentElement ?? null,
              focusReturned: false,
            };
            includeSent();
            onInclude(row);
          }}
        >
          Include
        </Button>
      </li>
    );
  };

  return (
    <section
      id={NOT_CARRIED_GROUP_ID}
      ref={sectionRef}
      data-testid="not-carried-group"
      className="inspectah-not-carried"
    >
      <ExpandableSection
        toggleText={toggleText}
        isExpanded={expanded}
        onToggle={(_e, isExpanded) => setExpanded(isExpanded)}
      >
        <p
          className="inspectah-not-carried__help"
          data-testid="not-carried-help"
        >
          Auto-installed packages the export leaves out, listed in the
          Containerfile's <code># Not carried</code> block. Most are packages
          nothing carried in the image needs. On a single host, a package that
          owns an enabled unit is carried by default unless it is held back: it
          may need a package the image cannot install, such as one from a repo
          disabled on the host. On a fleet, it can also be left out because not
          every host has or includes it. Packages you exclude can appear here
          too. The Containerfile gives each held package's reason. As there, the
          packages that own an enabled unit or have changed files are named and
          the rest are counted in one line, which you can expand here.
          Including a package adds it to the install list, lets dnf resolve its
          dependencies and restores its enabled units. For held packages,
          resolve the reason shown in the Containerfile first.
        </p>
        {notable.length > 0 && (
          <ul className="inspectah-not-carried__list">
            {notable.map(renderRow)}
          </ul>
        )}
        {rest.length > 0 && (
          <ExpandableSection
            className="inspectah-not-carried__rest"
            data-testid={REST_TESTID}
            toggleText={restLine(rest.length, notable.length > 0)}
            isExpanded={restExpanded}
            onToggle={(_e, isExpanded) => setRestExpanded(isExpanded)}
          >
            {/* Only while open: a fleet's rest runs to hundreds of rows. */}
            {restExpanded && (
              <ul className="inspectah-not-carried__list">
                {rest.map(renderRow)}
              </ul>
            )}
          </ExpandableSection>
        )}
      </ExpandableSection>
    </section>
  );
}
