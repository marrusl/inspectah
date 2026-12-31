import { isIncluded } from "../api/disposition";
import { useState, useCallback, useId } from "react";
import { Label } from "@patternfly/react-core";
import type {
  DeclinedView,
  QuadletDecisionDto,
  FlatpakDecisionDto,
  ViewResponse,
  RefinementOp,
  TriageTag,
} from "../api/types";
import { applyOp } from "../api/client";
import type { PendingGuard } from "../hooks/usePendingGuard";
import { isRowToggleKey, useRowNavigation } from "../hooks/useRowNavigation";
import {
  attentionLabelColor,
  formatTriageReason,
  triageBucketToAttention,
  extractTriageBucket,
} from "./attentionUtils";
import { RowNote } from "./RowNote";

export interface ContainerSectionProps {
  quadlets: QuadletDecisionDto[];
  flatpaks: FlatpakDecisionDto[];
  /**
   * Why the export does not write the provisioning service the flatpak
   * applications share. The text is the server's, shown as given.
   */
  flatpakDeclined?: DeclinedView;
  onViewUpdate: (view: ViewResponse) => void;
  onMutationError: (err: Error) => void;
  /**
   * Requests in flight. The owner must outlive this section, which
   * unmounts on a section switch.
   */
  pendingGuard: PendingGuard;
}

/** The rows j/k/g/G move between: quadlets, then flatpaks. */
const CONTAINER_ROW_SELECTOR =
  '[data-testid^="quadlet-item-"], [data-testid^="flatpak-item-"]';

const LEVEL_BORDER: Record<string, string> = {
  investigate: "3px solid var(--pf-t--global--color--status--danger--default)",
  site: "3px solid var(--pf-t--global--color--status--info--default)",
  divergent: "3px solid var(--pf-t--global--color--status--warning--default)",
  baseline: "none",
  partial: "3px solid var(--pf-t--global--color--status--custom--default)",
  universal: "none",
};

/**
 * Guard keys, one per item kind, built from the same fields as the op's
 * `item_id` so distinct items never share a guard. JSON keeps the encoding
 * unambiguous whatever characters the fields hold.
 */
function quadletGuardKey(path: string): string {
  return JSON.stringify(["quadlet", path]);
}

function flatpakGuardKey(
  appId: string,
  remote: string,
  branch: string,
): string {
  return JSON.stringify(["flatpak", appId, remote, branch]);
}

/** The note naming the declined flatpak provisioning service. */
const FLATPAK_DECLINED_ID = "declined-generated-flatpak";

function badgeTextForTriage(triage: TriageTag): string | null {
  const level = triageBucketToAttention(triage);
  if (level === "routine") return null;
  return formatTriageReason(triage.primary_reason);
}

export function ContainerSection({
  quadlets,
  flatpaks,
  flatpakDeclined,
  onViewUpdate,
  onMutationError,
  pendingGuard,
}: ContainerSectionProps) {
  const { pendingKeys: pendingIds, runGuarded } = pendingGuard;
  const [expandedPaths, setExpandedPaths] = useState<Set<string>>(new Set());
  // `aria-describedby` is a list split on whitespace and a path can hold a
  // space, so the withheld notes' ids are generated, never built from the
  // path; the test ids keep the path.
  const noteId = useId();

  const handleToggleQuadlet = useCallback(
    (path: string, currentInclude: boolean) => {
      const op: RefinementOp = {
        op: "SetInclude",
        target: {
          item_id: { kind: "Quadlet", key: { path } },
          include: !currentInclude,
        },
      };
      runGuarded(quadletGuardKey(path), () =>
        applyOp(op)
          .then((updatedView) => onViewUpdate(updatedView))
          .catch((err) =>
            onMutationError(
              err instanceof Error ? err : new Error(String(err)),
            ),
          ),
      );
    },
    [runGuarded, onViewUpdate, onMutationError],
  );

  const handleToggleFlatpak = useCallback(
    (
      appId: string,
      remote: string,
      branch: string,
      currentInclude: boolean,
    ) => {
      const op: RefinementOp = {
        op: "SetInclude",
        target: {
          item_id: { kind: "Flatpak", key: { app_id: appId, remote, branch } },
          include: !currentInclude,
        },
      };
      runGuarded(flatpakGuardKey(appId, remote, branch), () =>
        applyOp(op)
          .then((updatedView) => onViewUpdate(updatedView))
          .catch((err) =>
            onMutationError(
              err instanceof Error ? err : new Error(String(err)),
            ),
          ),
      );
    },
    [runGuarded, onViewUpdate, onMutationError],
  );

  const totalItems = quadlets.length + flatpaks.length;
  const handleRowNavigation = useRowNavigation(CONTAINER_ROW_SELECTOR);

  if (totalItems === 0) {
    return (
      <div
        className="inspectah-service-section"
        data-testid="container-section"
      >
        <p style={{ padding: "var(--pf-t--global--spacer--md)", opacity: 0.6 }}>
          No quadlet or flatpak items detected.
        </p>
      </div>
    );
  }

  let rowIndex = 0;

  return (
    <div
      className="inspectah-service-section"
      role="grid"
      aria-label="Containers"
      data-testid="container-section"
      onKeyDown={handleRowNavigation}
    >
      {quadlets.map((q) => {
        const idx = rowIndex++;
        const bucket = extractTriageBucket(q.triage);
        const borderLeft = LEVEL_BORDER[bucket] ?? "none";
        const badge = badgeTextForTriage(q.triage);
        const level = triageBucketToAttention(q.triage);
        const isPending = pendingIds.has(quadletGuardKey(q.path));
        const withheldId = `${noteId}-quadlet-withheld-${idx}`;

        return (
          <div
            key={q.path}
            role="row"
            aria-rowindex={idx + 1}
            aria-label={q.name}
            aria-describedby={q.withheld ? withheldId : undefined}
            aria-expanded={q.content ? expandedPaths.has(q.path) : undefined}
            tabIndex={idx === 0 ? 0 : -1}
            data-testid={`quadlet-item-${q.path}`}
            className="inspectah-decision-row"
            style={{ borderLeft }}
            onKeyDown={(e) => {
              if (e.target !== e.currentTarget) return;
              if (isRowToggleKey(e)) {
                e.preventDefault();
                if (e.repeat) return;
                handleToggleQuadlet(q.path, isIncluded(q.disposition));
              }
              if (e.key === "Enter" && q.content) {
                e.preventDefault();
                setExpandedPaths((prev) => {
                  const next = new Set(prev);
                  if (next.has(q.path)) next.delete(q.path);
                  else next.add(q.path);
                  return next;
                });
              }
            }}
          >
            <div
              className="inspectah-decision-row__main"
              onClick={
                q.content
                  ? () => {
                      setExpandedPaths((prev) => {
                        const next = new Set(prev);
                        if (next.has(q.path)) {
                          next.delete(q.path);
                        } else {
                          next.add(q.path);
                        }
                        return next;
                      });
                    }
                  : undefined
              }
              style={q.content ? { cursor: "pointer" } : undefined}
            >
              <div role="gridcell" className="inspectah-decision-row__toggle">
                <input
                  type="checkbox"
                  role="checkbox"
                  id={`switch-quadlet-${q.path}`}
                  checked={isIncluded(q.disposition)}
                  onChange={() => handleToggleQuadlet(q.path, isIncluded(q.disposition))}
                  onClick={(e) => e.stopPropagation()}
                  disabled={isPending}
                  aria-label={`Toggle ${q.name}`}
                  style={{ minWidth: 20, minHeight: 20 }}
                />
              </div>
              <div role="gridcell" className="inspectah-decision-row__name">
                <span>{q.name}</span>
                <span
                  style={{
                    fontSize: "var(--pf-t--global--font--size--xs)",
                    opacity: 0.6,
                    marginLeft: "var(--pf-t--global--spacer--xs)",
                  }}
                >
                  {q.image}
                </span>
              </div>
              <div role="gridcell" className="inspectah-decision-row__badge">
                <Label color="grey" isCompact>
                  Quadlet
                </Label>
                <span
                  style={{
                    fontSize: "var(--pf-t--global--font--size--xs)",
                    opacity: 0.6,
                    marginLeft: "var(--pf-t--global--spacer--xs)",
                  }}
                >
                  {q.withheld ? "Not copied" : "Image content"}
                </span>
              </div>
              {badge && (
                <div role="gridcell" className="inspectah-decision-row__badge">
                  <Label color={attentionLabelColor(level)}>{badge}</Label>
                </div>
              )}
              {q.content && (
                <div role="gridcell" style={{ marginLeft: "auto" }}>
                  <span
                    aria-hidden="true"
                    style={{
                      fontSize: "var(--pf-t--global--font--size--xs)",
                      opacity: 0.7,
                      padding: "2px 6px",
                    }}
                  >
                    {expandedPaths.has(q.path) ? "▼ Unit" : "▶ Unit"}
                  </span>
                </div>
              )}
            </div>
            {q.withheld && (
              <RowNote
                id={withheldId}
                testId={`withheld-quadlet-${q.path}`}
                className="inspectah-unit-note--withheld"
                text={q.withheld.text}
              />
            )}
            {q.content && expandedPaths.has(q.path) && (
              <pre
                data-testid="quadlet-content"
                style={{
                  maxHeight: "300px",
                  overflow: "auto",
                  whiteSpace: "pre-wrap",
                  fontSize: "var(--pf-t--global--font--size--xs)",
                  padding: "var(--pf-t--global--spacer--sm)",
                  margin: 0,
                  background:
                    "var(--pf-t--global--background--color--secondary--default)",
                  borderTop:
                    "1px solid var(--pf-t--global--border--color--default)",
                }}
              >
                {q.content}
              </pre>
            )}
          </div>
        );
      })}

      {flatpaks.length > 0 && flatpakDeclined && (
        <div role="row">
          <div
            role="gridcell"
            id={FLATPAK_DECLINED_ID}
            data-testid={FLATPAK_DECLINED_ID}
            className={`inspectah-decision-row__helper-text inspectah-unit-note inspectah-unit-declined inspectah-unit-declined--${flatpakDeclined.renders}`}
          >
            {flatpakDeclined.text}
          </div>
        </div>
      )}

      {flatpaks.map((f) => {
        const idx = rowIndex++;
        const bucket = extractTriageBucket(f.triage);
        const borderLeft = LEVEL_BORDER[bucket] ?? "none";
        const badge = badgeTextForTriage(f.triage);
        const level = triageBucketToAttention(f.triage);
        const isPending = pendingIds.has(
          flatpakGuardKey(f.app_id, f.remote, f.branch),
        );

        return (
          <div
            key={`${f.app_id}:${f.remote}:${f.branch}`}
            role="row"
            aria-rowindex={idx + 1}
            aria-label={f.app_id}
            tabIndex={idx === 0 ? 0 : -1}
            data-testid={`flatpak-item-${f.app_id}`}
            aria-describedby={flatpakDeclined ? FLATPAK_DECLINED_ID : undefined}
            className="inspectah-decision-row"
            style={{ borderLeft }}
            onKeyDown={(e) => {
              if (e.target !== e.currentTarget) return;
              if (isRowToggleKey(e)) {
                e.preventDefault();
                if (e.repeat) return;
                handleToggleFlatpak(f.app_id, f.remote, f.branch, isIncluded(f.disposition));
              }
            }}
          >
            <div className="inspectah-decision-row__main">
              <div role="gridcell" className="inspectah-decision-row__toggle">
                <input
                  type="checkbox"
                  role="checkbox"
                  id={`switch-flatpak-${f.app_id}`}
                  checked={isIncluded(f.disposition)}
                  onChange={() =>
                    handleToggleFlatpak(f.app_id, f.remote, f.branch, isIncluded(f.disposition))
                  }
                  disabled={isPending}
                  aria-label={`Toggle ${f.app_id}`}
                  style={{ minWidth: 20, minHeight: 20 }}
                />
              </div>
              <div role="gridcell" className="inspectah-decision-row__name">
                <span>{f.app_id}</span>
                <span
                  style={{
                    fontSize: "var(--pf-t--global--font--size--xs)",
                    opacity: 0.6,
                    marginLeft: "var(--pf-t--global--spacer--xs)",
                  }}
                >
                  {f.remote}/{f.branch}
                </span>
              </div>
              <div role="gridcell" className="inspectah-decision-row__badge">
                <Label color="grey" isCompact>
                  Flatpak
                </Label>
                <span
                  style={{
                    fontSize: "var(--pf-t--global--font--size--xs)",
                    opacity: 0.6,
                    marginLeft: "var(--pf-t--global--spacer--xs)",
                  }}
                >
                  First boot
                </span>
              </div>
              {badge && (
                <div role="gridcell" className="inspectah-decision-row__badge">
                  <Label color={attentionLabelColor(level)}>{badge}</Label>
                </div>
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
}
