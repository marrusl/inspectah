import { isIncluded } from "../api/disposition";
import { useCallback, useEffect, useRef, useState } from "react";
import { Badge, Label, Content } from "@patternfly/react-core";
import type { LanguagePackageEnv } from "../api/types";
import type { PendingGuard } from "../hooks/usePendingGuard";

/** Confidence-to-PatternFly Label color mapping per Plan 1 gate. */
const CONFIDENCE_COLOR: Record<string, "green" | "orange" | "grey"> = {
  high: "green",
  medium: "orange",
  low: "grey",
};

/** Human-readable manifest basis labels. */
const MANIFEST_LABELS: Record<string, string> = {
  "requirements.txt": "from requirements.txt",
  "dist-info": "from dist-info",
  "package-lock.json": "from package-lock.json",
  "Gemfile.lock": "from Gemfile.lock",
};

/**
 * Guard keys, one per request kind, built from the fields the request
 * sends to name its target, JSON-encoded so no field value can collide.
 */
function pinGuardKey(
  ecosystem: string,
  envPath: string,
  pkg: string,
  version: string,
): string {
  return JSON.stringify(["pin", ecosystem, envPath, pkg, version]);
}

/**
 * A package row's React key. An environment can hold two versions of one
 * name (RubyGems installs them side by side), so the name alone repeats.
 */
function packageRowKey(name: string, version: string): string {
  return JSON.stringify([name, version]);
}

function bulkPinGuardKey(ecosystem: string, envPath: string): string {
  return JSON.stringify(["bulk-pin", ecosystem, envPath]);
}

/**
 * What became of a pin request, as its owner reports it. The owner shows a
 * refusal on the page and resolves rather than rejects, so the list
 * announces success only for `applied`.
 */
export type PinOutcome = "applied" | "refused";

/** Method value that triggers expandable package sublists. */
const EXPANDABLE_METHOD = "npm global";

export interface LanguagePackageListProps {
  environments: LanguagePackageEnv[];
  /** Toggle callback. Receives { ecosystem, path } matching ItemId::LanguageEnv. */
  onToggle: (ecosystem: string, path: string) => void;
  isPending: boolean;
  /** Item to scroll into view (from global search). Format: "ecosystem:path". */
  revealItemId?: string;
  /**
   * Callback to pin/unpin a single package, named by name and version. The
   * pin stays disabled until the returned promise settles, and its change
   * is announced only when the outcome is `applied`.
   */
  onSetPackagePin?: (
    ecosystem: string,
    envPath: string,
    pkg: string,
    version: string,
    pinned: boolean,
  ) => Promise<PinOutcome>;
  /**
   * Callback to bulk pin/unpin all packages in an environment. The button
   * stays disabled until the returned promise settles, and the change is
   * announced only when the outcome is `applied`.
   */
  onSetBulkPackagePin?: (
    ecosystem: string,
    envPath: string,
    pinned: boolean,
  ) => Promise<PinOutcome>;
  /** When non-empty, auto-expands environments with matching packages and highlights matches. */
  searchQuery?: string;
  /**
   * Pin requests in flight. A single pin and a bulk pin in one environment
   * do not block each other: each sends explicit values. The owner must
   * outlive this list, which unmounts on a section switch.
   */
  pinGuard: PendingGuard;
}

export function LanguagePackageList({
  environments,
  onToggle,
  isPending,
  revealItemId,
  onSetPackagePin,
  onSetBulkPackagePin,
  searchQuery,
  pinGuard,
}: LanguagePackageListProps) {
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [announcement, setAnnouncement] = useState("");
  const { pendingKeys: pinPending, runGuarded } = pinGuard;
  const expandBtnRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const envRowRefs = useRef<Map<string, HTMLDivElement>>(new Map());

  const handleToggle = useCallback(
    (ecosystem: string, path: string) => {
      if (!isPending) onToggle(ecosystem, path);
    },
    [onToggle, isPending],
  );

  const toggleExpand = useCallback((key: string) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) {
        next.delete(key);
      } else {
        next.add(key);
      }
      return next;
    });
  }, []);

  /** Auto-expand environments whose packages match searchQuery. */
  useEffect(() => {
    if (!searchQuery?.trim()) return;
    const q = searchQuery.toLowerCase();
    const keysToExpand: string[] = [];
    for (const env of environments) {
      if (env.method !== EXPANDABLE_METHOD) continue;
      if (env.packages.some((p) => p.name.toLowerCase().includes(q))) {
        keysToExpand.push(`${env.ecosystem}:${env.path}`);
      }
    }
    if (keysToExpand.length > 0) {
      setExpanded((prev) => {
        const next = new Set(prev);
        for (const k of keysToExpand) next.add(k);
        return next;
      });
    }
  }, [searchQuery, environments]);

  /** Scroll first matching package into view after search-driven expansion. */
  useEffect(() => {
    if (!searchQuery?.trim()) return;
    // Wait for expansion state change to render the sublist DOM
    requestAnimationFrame(() => {
      const match = document.querySelector(
        '[data-search-match="true"]',
      ) as HTMLElement | null;
      if (match) {
        match.scrollIntoView({ behavior: "smooth", block: "nearest" });
        match.focus();
      }
    });
  }, [searchQuery, environments]);

  /** Keyboard handler for expanded sublist: ArrowUp/Down navigate, Escape collapses. */
  const handleSublistKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLDivElement>, itemKey: string) => {
      const sublist = e.currentTarget;
      const items = Array.from(
        sublist.querySelectorAll<HTMLElement>('[role="listitem"]'),
      );
      const active = document.activeElement?.closest(
        '[role="listitem"]',
      ) as HTMLElement | null;
      const currentIndex = active ? items.indexOf(active) : -1;

      if (e.key === "ArrowDown") {
        e.preventDefault();
        const next = Math.min(currentIndex + 1, items.length - 1);
        items[next]?.focus();
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        const prev = Math.max(currentIndex - 1, 0);
        items[prev]?.focus();
      } else if (e.key === "Escape") {
        e.preventDefault();
        toggleExpand(itemKey);
        envRowRefs.current.get(itemKey)?.focus();
      }
    },
    [toggleExpand],
  );

  /** Pin/unpin one package and announce it once the server applies it. */
  const handlePackagePin = useCallback(
    (
      ecosystem: string,
      envPath: string,
      pkg: string,
      version: string,
      pinned: boolean,
    ) => {
      if (isPending || !onSetPackagePin) return;
      runGuarded(pinGuardKey(ecosystem, envPath, pkg, version), async () => {
        const outcome = await onSetPackagePin(
          ecosystem,
          envPath,
          pkg,
          version,
          pinned,
        );
        if (outcome !== "applied") return;
        setAnnouncement(
          `${pinned ? "Pinned" : "Unpinned"} ${pkg} ${version}`.trim(),
        );
      });
    },
    [onSetPackagePin, isPending, runGuarded],
  );

  /** Bulk pin, announced once the server applies it. */
  const handleBulkPin = useCallback(
    (
      ecosystem: string,
      envPath: string,
      pinned: boolean,
      pkgCount: number,
    ) => {
      if (!onSetBulkPackagePin) return;
      runGuarded(bulkPinGuardKey(ecosystem, envPath), async () => {
        const outcome = await onSetBulkPackagePin(ecosystem, envPath, pinned);
        if (outcome !== "applied") return;
        const action = pinned ? "Pinned" : "Unpinned";
        const noun = pkgCount === 1 ? "package" : "packages";
        setAnnouncement(
          `${action} ${pkgCount} ${noun} in ${ecosystem} globals`,
        );
      });
    },
    [onSetBulkPackagePin, runGuarded],
  );

  if (environments.length === 0) {
    return (
      <Content component="p" style={{ color: "var(--pf-t--global--text--color--subtle)" }}>
        None detected.
      </Content>
    );
  }

  const queryLower = searchQuery?.toLowerCase() ?? "";

  return (
    <>
      <div
        className="inspectah-lang-pkg-list"
        role="list"
        aria-label="Language package environments"
        data-testid="language-package-list"
      >
        {environments.map((env) => {
          const itemKey = `${env.ecosystem}:${env.path}`;
          const isExpandable = env.method === EXPANDABLE_METHOD;
          const isExpanded = expanded.has(itemKey);

          return (
            <div
              key={itemKey}
              role="listitem"
              tabIndex={isExpandable ? 0 : -1}
              aria-expanded={isExpandable ? isExpanded : undefined}
              ref={(el) => {
                if (el) envRowRefs.current.set(itemKey, el);
              }}
              data-testid={`lang-env-row-${itemKey}`}
              className="inspectah-lang-pkg-row"
              data-revealed={revealItemId === itemKey ? "true" : undefined}
              onKeyDown={
                isExpandable
                  ? (e: React.KeyboardEvent) => {
                      if (
                        e.key === "Enter" &&
                        e.target === e.currentTarget
                      ) {
                        e.preventDefault();
                        toggleExpand(itemKey);
                      }
                    }
                  : undefined
              }
            >
              <div className="inspectah-lang-pkg-row__main">
                <div className="inspectah-lang-pkg-row__toggle">
                  <input
                    type="checkbox"
                    role="checkbox"
                    checked={isIncluded(env.disposition)}
                    disabled={isPending}
                    aria-label={`Toggle ${env.ecosystem} environment at ${env.path}`}
                    onChange={() => handleToggle(env.ecosystem, env.path)}
                  />
                </div>
                <div className="inspectah-lang-pkg-row__info">
                  <div className="inspectah-lang-pkg-row__header">
                    <Label
                      className="inspectah-lang-pkg-row__ecosystem"
                      isCompact
                    >
                      {env.ecosystem}
                    </Label>
                    <span className="inspectah-lang-pkg-row__path">
                      {env.path}
                    </span>
                    {isExpandable && (
                      <button
                        type="button"
                        ref={(el) => {
                          if (el) expandBtnRefs.current.set(itemKey, el);
                        }}
                        className="inspectah-lang-pkg-row__expand-btn"
                        aria-label={`${isExpanded ? "Collapse" : "Expand"} package list for ${env.path}`}
                        onClick={() => toggleExpand(itemKey)}
                        data-testid={`lang-env-expand-${itemKey}`}
                      >
                        <span
                          className="inspectah-lang-pkg-row__chevron"
                          data-expanded={isExpanded ? "true" : undefined}
                        >
                          &#9654;
                        </span>
                      </button>
                    )}
                  </div>
                  <div className="inspectah-lang-pkg-row__meta">
                    <Badge isRead>
                      {env.packages.length} package
                      {env.packages.length !== 1 ? "s" : ""}
                    </Badge>
                    <Label
                      color={CONFIDENCE_COLOR[env.confidence] ?? "grey"}
                      isCompact
                    >
                      {env.confidence}
                    </Label>
                    <span className="inspectah-lang-pkg-row__basis">
                      {MANIFEST_LABELS[env.manifest_basis] ?? env.manifest_basis}
                    </span>
                    {env.has_c_extensions && (
                      <span role="status" aria-label="This environment contains C extensions">
                        <Label color="orange" isCompact>C extensions</Label>
                      </span>
                    )}
                    {env.system_site_packages && (
                      <span role="status" aria-label="This environment uses system site-packages">
                        <Label color="blue" isCompact>system site-packages</Label>
                      </span>
                    )}
                  </div>
                </div>
              </div>
              {isExpandable && isExpanded && (
                <div
                  className="inspectah-lang-pkg-sublist"
                  data-testid={`lang-env-sublist-${itemKey}`}
                  onKeyDown={(e) => handleSublistKeyDown(e, itemKey)}
                >
                  {onSetBulkPackagePin && env.packages.length >= 1 && (
                    <div className="inspectah-lang-pkg-sublist__bulk">
                      <button
                        type="button"
                        className="inspectah-lang-pkg-sublist__bulk-btn"
                        disabled={
                          isPending ||
                          pinPending.has(bulkPinGuardKey(env.ecosystem, env.path))
                        }
                        aria-label={`${env.packages.every((p) => p.pinned) ? "Unpin" : "Pin"} all packages in ${env.ecosystem} globals ${env.path}`}
                        onClick={() => {
                          const allPinned = env.packages.every(
                            (p) => p.pinned,
                          );
                          handleBulkPin(
                            env.ecosystem,
                            env.path,
                            !allPinned,
                            env.packages.length,
                          );
                        }}
                        data-testid={`lang-env-bulk-pin-${itemKey}`}
                      >
                        {env.packages.every((p) => p.pinned)
                          ? "Unpin all"
                          : "Pin all"}
                      </button>
                    </div>
                  )}
                  <div
                    role="list"
                    aria-label={`Packages in ${env.path}`}
                  >
                    {env.packages.map((pkg) => {
                      const isSearchMatch =
                        queryLower !== "" &&
                        pkg.name.toLowerCase().includes(queryLower);
                      return (
                        <div
                          key={packageRowKey(pkg.name, pkg.detected_version)}
                          role="listitem"
                          tabIndex={0}
                          className={`inspectah-lang-pkg-sublist__item${isSearchMatch ? " inspectah-lang-pkg-sublist__item--search-match" : ""}`}
                          data-testid={`lang-pkg-${pkg.name}`}
                          data-search-match={
                            isSearchMatch ? "true" : undefined
                          }
                          aria-keyshortcuts={
                            onSetPackagePin ? "Enter Space" : undefined
                          }
                          onKeyDown={
                            onSetPackagePin
                              ? (e: React.KeyboardEvent) => {
                                  // The pin checkbox handles Space itself; only
                                  // act when the row is the focused element, or
                                  // one keystroke fires two ops.
                                  if (e.target !== e.currentTarget) return;
                                  if (e.key !== "Enter" && e.key !== " ") return;
                                  e.preventDefault();
                                  handlePackagePin(
                                    env.ecosystem,
                                    env.path,
                                    pkg.name,
                                    pkg.detected_version,
                                    !pkg.pinned,
                                  );
                                }
                              : undefined
                          }
                        >
                          <span className="inspectah-lang-pkg-sublist__name">
                            {pkg.name}
                          </span>
                          <span className="inspectah-lang-pkg-sublist__version">
                            {pkg.detected_version}
                          </span>
                          {onSetPackagePin && (
                            <input
                              type="checkbox"
                              checked={pkg.pinned}
                              disabled={
                                isPending ||
                                pinPending.has(
                                  pinGuardKey(
                                    env.ecosystem,
                                    env.path,
                                    pkg.name,
                                    pkg.detected_version,
                                  ),
                                )
                              }
                              aria-label={`Pin ${pkg.name} to version ${pkg.detected_version}`}
                              onChange={() =>
                                handlePackagePin(
                                  env.ecosystem,
                                  env.path,
                                  pkg.name,
                                  pkg.detected_version,
                                  !pkg.pinned,
                                )
                              }
                              data-testid={`lang-pkg-pin-${pkg.name}`}
                            />
                          )}
                        </div>
                      );
                    })}
                  </div>
                </div>
              )}
            </div>
          );
        })}
      </div>
      {/* Outside the list: a list holds only its items. */}
      <div
        aria-live="polite"
        aria-atomic="true"
        style={{
          position: "absolute",
          width: "1px",
          height: "1px",
          padding: 0,
          margin: "-1px",
          overflow: "hidden",
          clip: "rect(0, 0, 0, 0)",
          whiteSpace: "nowrap",
          border: 0,
        }}
        data-testid="lang-pkg-announcement"
      >
        {announcement}
      </div>
    </>
  );
}
