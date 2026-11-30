import { useState, useCallback, useRef, useId } from "react";
import { Button, Label } from "@patternfly/react-core";
import { AngleRightIcon, AngleDownIcon } from "@patternfly/react-icons";
import type {
  RefinedPackage,
  RefinedConfig,
  AttentionLevel,
  Disposition,
  RefinementOp,
  VersionChangeEntry,
  ItemId,
  TriageTag,
  TriageReason,
} from "../api/types";
import { advisoryOf, isIncluded, isToggleable } from "../api/disposition";
import { catalogLabel, isCatalogKey } from "../catalog/catalog";
import { isRowToggleKey } from "../hooks/useRowNavigation";
import {
  attentionLabelColor,
  extractTriageBucket,
  formatReasonText,
  formatTriageBucket,
  formatTriageReason,
  triageBucketLabelColor,
  triageBucketToAttention,
} from "./attentionUtils";
import { PackageDetail } from "./PackageDetail";
import { ConfigDetail } from "./ConfigDetail";
import type { ShadowOwner } from "./shadowOwner";

export type DecisionItemKind =
  | { type: "package"; data: RefinedPackage }
  | { type: "config"; data: RefinedConfig };

export interface DecisionItemProps {
  item: DecisionItemKind;
  /** @deprecated Use triageTag instead. Kept for backward compat during migration. */
  level?: AttentionLevel;
  triageTag?: TriageTag;
  rowIndex: number;
  isViewed: boolean;
  isPending: boolean;
  tabIndex?: number;
  leafDepTree?: Record<string, string[]>;
  versionChanges?: VersionChangeEntry[];
  /** Set when this row's decision lives in another section (see shadowOwner.ts). */
  shadowOwner?: ShadowOwner;
  onToggleInclude?: (op: RefinementOp) => void;
  onMarkViewed: (id: string) => void;
  onKeyDown?: (e: React.KeyboardEvent) => void;
  /** Navigate to the owning row of a shadowed entry. */
  onNavigateToOwner?: (sectionId: string, itemId: string) => void;
}

export function itemId(item: DecisionItemKind): string {
  if (item.type === "package") {
    return `packages:${item.data.entry.name}.${item.data.entry.arch}`;
  }
  return `configs:${item.data.entry.path}`;
}

function itemName(item: DecisionItemKind): string {
  if (item.type === "package") {
    return `${item.data.entry.name}.${item.data.entry.arch}`;
  }
  return item.data.entry.path;
}

function disposition(item: DecisionItemKind): Disposition {
  return item.data.entry.disposition;
}

function isLocked(item: DecisionItemKind): boolean {
  return item.data.entry.disposition.kind === "locked";
}

function lockedReason(item: DecisionItemKind): string | null {
  if (item.type === "config" && item.data.entry.attention_reason) {
    return item.data.entry.attention_reason;
  }
  return null;
}

/** User-visible label for auto-excluded (unlocked, include=false) items.
 *  Returns null if the reason does not warrant a visible label. */
const AUTO_EXCLUDE_LABELS: Record<string, string> = {
  package_installer_default: "Installer default",
  package_installer_promoted_service: "Installer default",
  package_installer_promoted_config: "Installer default",
  package_installer_ambiguous: "Installer default",
  package_installer_evidence_unavailable: "Installer default",
  package_config_captured: "Installer default",
  package_provenance_unavailable: "Unclear provenance",
  package_no_repo_source: "No repo source",
  package_local_install: "No repo source",
  package_platform_plumbing: "Dependency",
};

function autoExcludeLabel(reason: TriageReason): string | null {
  if (typeof reason === "object") return null;
  return AUTO_EXCLUDE_LABELS[reason] ?? null;
}

function buildItemId(item: DecisionItemKind): ItemId {
  if (item.type === "package") {
    return {
      kind: "Package",
      key: { name: item.data.entry.name, arch: item.data.entry.arch },
    };
  }
  return { kind: "Config", key: { path: item.data.entry.path } };
}

function buildToggleOp(item: DecisionItemKind): RefinementOp {
  const itemId = buildItemId(item);
  return {
    op: "SetInclude",
    target: { item_id: itemId, include: !isIncluded(disposition(item)) },
  };
}

const LEVEL_BORDER: Record<string, string> = {
  needs_review: "3px solid var(--pf-t--global--color--status--danger--default)",
  informational: "3px solid var(--pf-t--global--color--status--info--default)",
  routine: "none",
  investigate: "3px solid var(--pf-t--global--color--status--danger--default)",
  divergent: "3px solid var(--pf-t--global--color--status--warning--default)",
  site: "none",
  baseline: "none",
  partial: "3px solid var(--pf-t--global--color--status--custom--default)",
  universal: "none",
};

export function DecisionItem({
  item,
  level,
  triageTag,
  rowIndex,
  isViewed,
  isPending,
  tabIndex = 0,
  leafDepTree,
  versionChanges,
  shadowOwner,
  onToggleInclude,
  onMarkViewed,
  onKeyDown: onKeyDownProp,
  onNavigateToOwner,
}: DecisionItemProps) {
  const [isExpanded, setIsExpanded] = useState(false);
  const id = itemId(item);
  const name = itemName(item);
  const itemDisposition = disposition(item);
  const included = isIncluded(itemDisposition);
  // Advisory and Inventory findings are the tool reporting something, not a
  // decision the user owns. The session refuses SetInclude on both, so a
  // toggle here would be a control that silently does nothing.
  const toggleable = isToggleable(itemDisposition);
  const advisory = advisoryOf(itemDisposition);
  // Logs an unknown key once; the badge then shows the wire name instead.
  const advisoryLabel = advisory !== null ? catalogLabel(advisory.advisory_type) : null;
  const locked = isLocked(item);
  const reasonText = lockedReason(item);
  // Why the export does not write this config row's file, as the server
  // wrote it (spec § 11.1).
  const withheld = item.type === "config" ? item.data.withheld : undefined;
  // The ids `aria-describedby` names. A path can hold a space, and that
  // attribute is a list split on whitespace, so the ids are generated and
  // never built from the path; the test ids keep the path.
  const noteId = useId();
  const advisoryRationaleId = `${noteId}-advisory-rationale`;
  const shadowOwnerExplanationId = `${noteId}-shadow-owner-explanation`;
  const lockedReasonId = `${noteId}-locked-reason`;
  const withheldId = `${noteId}-withheld`;
  const hasBeenToggled = useRef(false);

  // Derive effective attention level: triageTag takes priority over legacy level prop
  const effectiveLevel: AttentionLevel = triageTag
    ? triageBucketToAttention(triageTag)
    : (level ?? "routine");

  const isNeedsReview = effectiveLevel === "needs_review";
  const showUnviewedDot = isNeedsReview && !isViewed;

  const matchingVc =
    item.type === "package" && versionChanges
      ? (versionChanges.find(
          (vc) =>
            vc.name === item.data.entry.name &&
            vc.arch === item.data.entry.arch,
        ) ?? null)
      : null;

  const handleToggle = useCallback(() => {
    if (!onToggleInclude || locked || !toggleable) return;
    const op = buildToggleOp(item);
    onToggleInclude(op);
    onMarkViewed(id);
    hasBeenToggled.current = true;
  }, [item, onToggleInclude, onMarkViewed, id, locked, toggleable]);

  const handleExpand = useCallback(() => {
    const willExpand = !isExpanded;
    setIsExpanded(willExpand);
    if (willExpand && !hasBeenToggled.current) {
      onMarkViewed(id);
    }
  }, [isExpanded, onMarkViewed, id]);

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      if (e.target !== e.currentTarget) return;
      if (isRowToggleKey(e)) {
        e.preventDefault();
        handleToggle();
      } else if (e.key === "Enter") {
        e.preventDefault();
        handleExpand();
      } else if (onKeyDownProp) {
        onKeyDownProp(e);
      }
    },
    [handleToggle, handleExpand, onKeyDownProp],
  );

  // Derive border and badge from triage or legacy attention
  const topAttention = item.data.triage
    ? triageBucketToAttention(item.data.triage)
    : effectiveLevel;
  const topReason = item.data.attention?.[0];

  // Use triage bucket for border when available, otherwise legacy level
  const triageBucketKey = triageTag
    ? triageTag.triage.mode === "single_host"
      ? (Object.keys(triageTag.triage).find((k) => k !== "mode") ?? "baseline")
      : triageTag.triage.bucket
    : null;
  const borderLeft = triageBucketKey
    ? (LEVEL_BORDER[triageBucketKey] ?? "none")
    : (LEVEL_BORDER[effectiveLevel] ?? LEVEL_BORDER.routine);

  // Triage bucket badge for package rows (repo-first exception: badge, not bucket grouping)
  const bucketBadge = (() => {
    if (item.type !== "package" || !triageTag) return null;
    const bucket = extractTriageBucket(triageTag);
    // Skip badge for baseline — it's the default, no signal value
    if (bucket === "baseline" || bucket === "universal") return null;
    return {
      text: formatTriageBucket(bucket),
      color: triageBucketLabelColor(bucket),
    };
  })();

  // Auto-exclude reason label for unlocked, excluded items. A non-toggleable
  // finding is not excluded — it was never a candidate for inclusion — so
  // labelling it with an exclusion reason would misreport why it is out.
  const excludeReasonLabel = (() => {
    if (included || locked || !toggleable) return null;
    if (!triageTag) return null;
    return autoExcludeLabel(triageTag.primary_reason);
  })();

  // Badge text from triage primary_reason or legacy attention
  const badgeText = (() => {
    if (triageTag) {
      const reason = triageTag.primary_reason;
      if (typeof reason === "object" && "custom" in reason)
        return reason.custom;
      if (reason === "package_provenance_unavailable")
        return "Baseline Unavailable";
      if (reason === "package_user_added" && item.type === "package") {
        return (item.data as RefinedPackage).entry.source_repo || "Unknown";
      }
      if (effectiveLevel === "routine") return null;
      return formatTriageReason(reason);
    }
    // Legacy path
    if (effectiveLevel === "informational") {
      if (topReason?.reason === "package_provenance_unavailable")
        return "Baseline Unavailable";
      if (
        topReason?.reason === "package_user_added" &&
        item.type === "package"
      ) {
        return (item.data as RefinedPackage).entry.source_repo || "Unknown";
      }
      return topReason
        ? formatReasonText(topReason.reason, topReason.detail)
        : null;
    }
    if (effectiveLevel === "needs_review" && topReason) {
      return formatReasonText(topReason.reason, topReason.detail);
    }
    return null;
  })();

  return (
    <div
      role="row"
      aria-rowindex={rowIndex}
      aria-label={name}
      aria-describedby={
        [
          advisory !== null
            ? advisoryRationaleId
            : shadowOwner
              ? shadowOwnerExplanationId
              : locked
                ? lockedReasonId
                : null,
          withheld ? withheldId : null,
        ]
          .filter((v): v is string => v !== null)
          .join(" ") || undefined
      }
      tabIndex={tabIndex}
      onKeyDown={handleKeyDown}
      data-testid={`decision-item-${id}`}
      data-expanded={isExpanded ? "true" : "false"}
      data-locked={locked ? "true" : undefined}
      data-disposition={itemDisposition.kind}
      className={`inspectah-decision-row${locked ? " inspectah-decision-row--locked" : ""}`}
      style={{ borderLeft }}
    >
      <div
        className="inspectah-decision-row__main"
        onClick={handleExpand}
        style={{ cursor: "pointer" }}
      >
        {onToggleInclude && toggleable && (
          <div role="gridcell" className="inspectah-decision-row__toggle">
            <input
              type="checkbox"
              role="checkbox"
              id={`switch-${id}`}
              checked={included}
              onChange={handleToggle}
              onClick={(e) => e.stopPropagation()}
              disabled={isPending || locked}
              aria-label={
                locked
                  ? `${name} (locked: ${reasonText ?? "cannot toggle"})`
                  : `Toggle ${name}`
              }
            />
          </div>
        )}
        <div role="gridcell" className="inspectah-decision-row__name">
          {showUnviewedDot && (
            <span
              role="img"
              data-testid="unviewed-dot"
              className="inspectah-decision-row__dot"
              aria-label="Not yet reviewed"
            />
          )}
          <span style={{ fontWeight: showUnviewedDot ? 600 : 400 }}>
            {name}
          </span>
        </div>
        {advisory !== null && (
          <div
            role="gridcell"
            className="inspectah-decision-row__badge"
            data-testid="advisory-badge"
          >
            <Label color="blue" isCompact>
              Advisory:{" "}
              {isCatalogKey(advisory.advisory_type) ? (
                advisoryLabel
              ) : (
                <code>{advisory.advisory_type}</code>
              )}
            </Label>
          </div>
        )}
        {itemDisposition.kind === "informational" && advisory === null &&
          (shadowOwner ? (
            <>
              <div
                role="gridcell"
                className="inspectah-decision-row__badge"
                data-testid="shadow-owner-badge"
              >
                <Label color="purple" isCompact>
                  {shadowOwner.label}
                </Label>
              </div>
              {shadowOwner.state && (
                <div
                  role="gridcell"
                  className="inspectah-decision-row__badge"
                  data-testid="shadow-owner-state"
                >
                  <Label
                    color={shadowOwner.state.included ? "green" : "grey"}
                    isCompact
                  >
                    {shadowOwner.state.text}
                  </Label>
                </div>
              )}
              {shadowOwner.target && onNavigateToOwner && (
                <div role="gridcell" className="inspectah-decision-row__badge">
                  <Button
                    variant="link"
                    isInline
                    data-testid="shadow-owner-link"
                    onClick={(e) => {
                      e.stopPropagation();
                      onNavigateToOwner(
                        shadowOwner.target!.sectionId,
                        shadowOwner.target!.itemId,
                      );
                    }}
                  >
                    {shadowOwner.linkText ?? "Go to owner"}
                  </Button>
                </div>
              )}
            </>
          ) : (
            <div
              role="gridcell"
              className="inspectah-decision-row__badge"
              data-testid="inventory-badge"
            >
              <Label color="grey" isCompact>
                Inventory
              </Label>
            </div>
          ))}
        {bucketBadge && (
          <div
            role="gridcell"
            className="inspectah-decision-row__badge"
            data-testid="triage-bucket-badge"
          >
            <Label color={bucketBadge.color} isCompact>
              {bucketBadge.text}
            </Label>
          </div>
        )}
        {badgeText && !locked && (
          <div role="gridcell" className="inspectah-decision-row__badge">
            <Label color={attentionLabelColor(topAttention)}>{badgeText}</Label>
          </div>
        )}
        {locked && (
          <div
            role="gridcell"
            className="inspectah-decision-row__badge"
            id={lockedReasonId}
            data-testid={`locked-badge-${id}`}
          >
            <Label color="grey" isCompact>
              {reasonText ?? "LOCKED"}
            </Label>
          </div>
        )}
        {excludeReasonLabel && (
          <div
            role="gridcell"
            className="inspectah-decision-row__badge"
            data-testid={`exclude-reason-${id}`}
          >
            <Label color="grey" isCompact>
              {excludeReasonLabel}
            </Label>
          </div>
        )}
        <div role="gridcell" className="inspectah-decision-row__expand">
          <button
            onClick={handleExpand}
            aria-expanded={isExpanded}
            aria-label={`${isExpanded ? "Collapse" : "Expand"} ${name}`}
            tabIndex={-1}
            className="inspectah-decision-row__expand-btn"
          >
            {isExpanded ? <AngleDownIcon /> : <AngleRightIcon />}
          </button>
        </div>
      </div>
      {/* Advisory rationale below the row — the whole content of the finding */}
      {advisory !== null && (
        <div
          id={advisoryRationaleId}
          className="inspectah-decision-row__helper-text"
          data-testid={`advisory-rationale-${id}`}
          style={{
            paddingLeft: "calc(var(--pf-t--global--spacer--md) + 28px)",
            paddingBottom: "var(--pf-t--global--spacer--xs)",
            fontSize: "var(--pf-t--global--font--size--xs)",
            color: "var(--pf-t--global--text--color--subtle)",
            fontStyle: "italic",
          }}
        >
          {advisory.rationale}
        </div>
      )}
      {/* Where the decision went — the row itself offers no control */}
      {shadowOwner && (
        <div
          id={shadowOwnerExplanationId}
          className="inspectah-decision-row__helper-text"
          data-testid={`shadow-owner-explanation-${id}`}
          style={{
            paddingLeft: "calc(var(--pf-t--global--spacer--md) + 28px)",
            paddingBottom: "var(--pf-t--global--spacer--xs)",
            fontSize: "var(--pf-t--global--font--size--xs)",
            color: "var(--pf-t--global--text--color--subtle)",
            fontStyle: "italic",
          }}
        >
          {shadowOwner.explanation}
        </div>
      )}
      {withheld && (
        <div
          id={withheldId}
          data-testid={`withheld-${id}`}
          className="inspectah-decision-row__helper-text inspectah-unit-note inspectah-unit-note--withheld"
        >
          {withheld.text}
        </div>
      )}
      {isExpanded && (
        <div role="gridcell" className="inspectah-decision-row__detail">
          {item.type === "package" ? (
            <PackageDetail
              pkg={item.data as RefinedPackage}
              leafDepTree={leafDepTree}
              versionChange={matchingVc}
            />
          ) : (
            <ConfigDetail config={item.data as RefinedConfig} />
          )}
        </div>
      )}
    </div>
  );
}
