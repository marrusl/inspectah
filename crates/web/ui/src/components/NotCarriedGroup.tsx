import { useEffect, useRef, useState } from "react";
import { Button, ExpandableSection, Label } from "@patternfly/react-core";
import type { NotCarriedRow } from "../api/types";

/** DOM id of the group, the target of the Export dialog's review link. */
export const NOT_CARRIED_GROUP_ID = "not-carried-group";

export interface NotCarriedGroupProps {
  /** `not_carried_packages` from the view, rendered in array order. */
  rows: NotCarriedRow[];
  /** One-click include: the caller sends `SetInclude` with `row.item_id`. */
  onInclude: (row: NotCarriedRow) => void;
  isPending?: boolean;
  /** Rows (by `notCarriedRowKey`) whose Include request is in flight. */
  pendingKeys?: ReadonlySet<string>;
  /**
   * When true, expand (the rest included), scroll into view and focus the
   * toggle, once.
   */
  reveal?: boolean;
  /** Called after a reveal was handled, so the caller can clear it. */
  onRevealed?: () => void;
}

const NO_PENDING: ReadonlySet<string> = new Set();

/** Stable row identity: `name.arch`, as in the package list. */
export function notCarriedRowKey(row: NotCarriedRow): string {
  return `${row.item_id.key.name}.${row.item_id.key.arch}`;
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
}: NotCarriedGroupProps) {
  const [expanded, setExpanded] = useState(false);
  const [restExpanded, setRestExpanded] = useState(false);
  const sectionRef = useRef<HTMLElement>(null);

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
        data-testid={`not-carried-row-${key}`}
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
          isDisabled={isPending || pendingKeys.has(key)}
          onClick={() => onInclude(row)}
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
          nothing carried in the image needs. A package that owns an enabled
          unit on the source host is carried by default, so it is listed here
          only if you excluded it or it is held back: it may need a package the
          image cannot install, such as one from a repo disabled on the host.
          The Containerfile gives each held package's reason. As there, the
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
            data-testid="not-carried-rest"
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
