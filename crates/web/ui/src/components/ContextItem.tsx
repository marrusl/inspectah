import { useState, useCallback } from "react";
import type { ReactNode } from "react";
import { AngleRightIcon, AngleDownIcon } from "@patternfly/react-icons";
import type { ContextItem as ContextItemType } from "../api/types";
import { HostOwnership } from "./HostOwnership";

export interface ContextItemProps {
  item: ContextItemType;
  /** Opens the unit row a scheduled timer row names. */
  onNavigateToUnit?: (unit: string) => void;
  /** The row's switch and its messages, on a row that is a decision. */
  control?: ReactNode;
  /**
   * The name of the group the row is listed under, when it is in one. The
   * detail button's name carries it, so two rows with one title in two
   * groups (fstab `/` and mounted `/`) have buttons a screen reader tells
   * apart.
   */
  groupName?: string;
}

export function ContextItem({
  item,
  onNavigateToUnit,
  control,
  groupName,
}: ContextItemProps) {
  const [isExpanded, setIsExpanded] = useState(false);
  const hasDetail = item.detail != null && item.detail.trim().length > 0;
  const unit = item.unit;

  const handleToggle = useCallback(() => {
    setIsExpanded((prev) => !prev);
  }, []);

  return (
    <div
      role="listitem"
      data-testid={`context-item-${item.id}`}
      className="inspectah-context-row"
      tabIndex={-1}
    >
      <div
        className={
          control
            ? "inspectah-context-row__main inspectah-context-row__main--control"
            : "inspectah-context-row__main"
        }
        onClick={hasDetail ? handleToggle : undefined}
        style={hasDetail ? { cursor: "pointer" } : undefined}
      >
        <div
          id={`context-item-${item.id}`}
          className="inspectah-context-row__name"
        >
          <span className="inspectah-context-row__title">{item.title}</span>
          {item.subtitle && (
            <span className="inspectah-context-row__subtitle">
              {item.subtitle}
            </span>
          )}
        </div>
        {control}
        {unit != null && (
          <div className="inspectah-context-row__unit">
            {item.unit_row && onNavigateToUnit ? (
              <a
                href={`#units:${unit}`}
                data-testid={`context-item-unit-${item.id}`}
                onClick={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  onNavigateToUnit(unit);
                }}
              >
                {unit}
              </a>
            ) : (
              <code data-testid={`context-item-unit-${item.id}`}>{unit}</code>
            )}
          </div>
        )}
        {hasDetail && (
          <button
            onClick={(e) => {
              e.stopPropagation();
              handleToggle();
            }}
            aria-label={`${isExpanded ? "Collapse" : "Expand"} detail for ${item.title}${
              groupName !== undefined ? `, ${groupName}` : ""
            }`}
            aria-expanded={isExpanded}
            className="inspectah-decision-row__expand-btn"
          >
            {isExpanded ? <AngleDownIcon /> : <AngleRightIcon />}
          </button>
        )}
      </div>
      {/* A firewall zone row's host ownership; `undefined` on other rows. */}
      {item.ownership !== undefined && (
        <HostOwnership
          record={item.ownership}
          testId={`host-ownership-context-${item.id}`}
          className="inspectah-decision-row__helper-text inspectah-unit-note"
        />
      )}
      {hasDetail && isExpanded && (
        <pre className="inspectah-context-row__detail">{item.detail}</pre>
      )}
    </div>
  );
}
