import { useId, useState, useRef } from "react";
import { Button, Label } from "@patternfly/react-core";
import { catalogLabel, catalogSentence } from "../../catalog/catalog";
import type {
  AggregateItem,
  ItemId,
  LanguagePackageVariantPayload,
  VariantPackageList,
  UnmanagedFileVariantPayload,
} from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import type { UseAggregateDiffResult } from "../../hooks/useAggregateDiff";
import { DiffDrawer } from "./DiffDrawer";
import { KernelArgumentEditor } from "../KernelArgumentEditor";
import { UnshippedList, detailText } from "./PayloadDetail";

/** How many characters of a version's hash the view shows. */
const HASH_PREFIX = 8;

/**
 * The kinds `/api/aggregate/diff` accepts (`aggregate_diff`); every other
 * kind's versions are compared by their payload, or not at all, so they
 * offer no diff the server would refuse.
 */
const DIFFABLE_KINDS: ReadonlySet<ItemId["kind"]> = new Set([
  "Config",
  "RepoFile",
  "Compose",
]);

/**
 * The radio group's accessible name: a value row's names the row (spec
 * § 9.3), a kernel argument's the argument, since a fleet shows many of
 * them (kernel argument rows spec § 4.5); every other row's names the
 * versions.
 */
function radioGroupName(itemId: ItemId): string {
  switch (itemId.kind) {
    case "DefaultTarget":
      return "Default target value";
    case "TunedSelection":
      return "Tuned profile";
    case "KernelArgument":
      return `${itemId.key.name} value`;
    default:
      return "Variant options";
  }
}

/** The rows whose options are values, not content (spec § 9.2). */
const VALUE_KINDS: ReadonlySet<ItemId["kind"]> = new Set([
  "DefaultTarget",
  "TunedSelection",
  "KernelArgument",
]);

/**
 * What a fleet kernel argument row's editor sends, and what it shows
 * while and after a request is in flight (kernel argument rows spec § 7,
 * Fleet). Owned by the fleet app, which stays mounted for the session, so
 * a request in flight and its refusal survive a section switch. Rows are
 * named by their argument name; requests by the row's `item_id`.
 */
export interface KernelArgumentEdits {
  /** The catalog sentence of the row's last refused edit or discard. */
  failure: (name: string) => string | undefined;
  /**
   * The draft of the row's edit or discard in flight, refused, or dropped
   * from the queue unsent by an earlier failure.
   */
  keptDraft: (name: string) => string | undefined;
  /** Type `content` as the row's value; resolves true when applied. */
  apply: (itemId: ItemId, content: string) => Promise<boolean>;
  /** Discard the typed value `hash`, with `draft` in the editor. */
  discard: (itemId: ItemId, hash: string, draft: string) => Promise<boolean>;
  /** The operator closed the editor: its shown refusal is acknowledged. */
  dismiss: (name: string) => void;
}

export interface VariantViewProps {
  /**
   * The row whose versions are offered: an aggregate row, or a repo file,
   * which has no row of its own and is chosen in its repo group's detail.
   */
  item: Pick<AggregateItem, "item_id" | "variants" | "variant_payload"> &
    Partial<Pick<AggregateItem, "disposition">>;
  ack: UseVariantAckResult;
  onSelectVariant: (itemId: ItemId, hash: string) => void;
  diffHook: UseAggregateDiffResult;
  /**
   * A request for this row is in flight: every option is disabled until
   * the view after it arrives, so a second choice is not sent against the
   * stale selection.
   */
  pending?: boolean;
  /** A kernel argument row's editor, shown below its options. */
  kernelArgumentEdits?: KernelArgumentEdits;
}

// ---------------------------------------------------------------------------
// Section-specific variant comparison sub-components
// ---------------------------------------------------------------------------

/** Compute a unified package diff across variant package lists. */
interface PackageDiffRow {
  name: string;
  /** Version per variant, keyed by content_hash. Missing = not present. */
  versions: Map<string, string>;
  /** "common" | "changed" | "added" | "removed" — relative to the selected variant. */
  status: "common" | "changed" | "added" | "removed";
}

function buildPackageDiff(variants: VariantPackageList[]): PackageDiffRow[] {
  // Map: package name -> Map<content_hash, versions>. One environment can
  // hold two versions of a name (RubyGems installs them side by side), so a
  // variant's cell lists every version it holds, sorted, so that two
  // variants holding the same set compare equal.
  const pkgMap = new Map<string, Map<string, string[]>>();
  const variantHashes = variants.map((v) => v.content_hash);

  for (const variant of variants) {
    for (const pkg of variant.packages) {
      let hashMap = pkgMap.get(pkg.name);
      if (!hashMap) {
        hashMap = new Map();
        pkgMap.set(pkg.name, hashMap);
      }
      const held = hashMap.get(variant.content_hash) ?? [];
      held.push(pkg.detected_version);
      hashMap.set(variant.content_hash, held);
    }
  }

  const rows: PackageDiffRow[] = [];
  for (const [name, held] of pkgMap) {
    const versions = new Map(
      [...held].map(([hash, list]) => [hash, [...list].sort().join(", ")]),
    );
    const presentIn = variantHashes.filter((h) => versions.has(h));
    const uniqueVersions = new Set(versions.values());

    let status: PackageDiffRow["status"];
    if (presentIn.length === variantHashes.length) {
      status = uniqueVersions.size === 1 ? "common" : "changed";
    } else {
      // Present in some but not all — check if in selected variant
      const selectedVariant = variants.find((v) => v.selected);
      if (selectedVariant && versions.has(selectedVariant.content_hash)) {
        status = "removed"; // In selected but missing from another
      } else {
        status = "added"; // Not in selected, added in another
      }
    }

    rows.push({ name, versions, status });
  }

  // Sort: changed first, then added, removed, common
  const ORDER: Record<string, number> = { changed: 0, added: 1, removed: 2, common: 3 };
  rows.sort((a, b) => (ORDER[a.status] ?? 4) - (ORDER[b.status] ?? 4) || a.name.localeCompare(b.name));

  return rows;
}

function LanguagePackageComparison({
  payload,
}: {
  payload: LanguagePackageVariantPayload;
}) {
  const { variant_packages } = payload;
  if (variant_packages.length < 2) return null;

  const rows = buildPackageDiff(variant_packages);

  return (
    <div
      className="variant-view__comparison"
      data-testid="variant-package-comparison"
    >
      <h3 className="variant-view__comparison-heading">Package comparison</h3>
      <table className="variant-view__comparison-table">
        <thead>
          <tr>
            <th>Package</th>
            {variant_packages.map((v) => (
              <th key={v.content_hash}>
                <span className="variant-view__comparison-hash">
                  {v.content_hash.substring(0, 8)}
                </span>
                <span className="variant-view__comparison-hosts">
                  {v.hosts.join(", ")}
                </span>
              </th>
            ))}
            <th>Status</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={row.name} className={`variant-view__pkg-row--${row.status}`}>
              <td className="variant-view__comparison-mono">{row.name}</td>
              {variant_packages.map((v) => (
                <td key={v.content_hash}>
                  {row.versions.get(v.content_hash) ?? "—"}
                </td>
              ))}
              <td>
                <span className={`variant-view__status-badge--${row.status}`}>
                  {row.status}
                </span>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Format bytes to a human-readable size string. */
function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024)
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

/** Format epoch seconds as a locale-appropriate date string. */
function formatTimestamp(epochSeconds: number): string {
  return new Date(epochSeconds * 1000).toLocaleString();
}

function UnmanagedFileComparison({
  payload,
}: {
  payload: UnmanagedFileVariantPayload;
}) {
  const { variant_metadata } = payload;
  if (variant_metadata.length < 2) return null;

  const contentDiffers = new Set(variant_metadata.map((v) => v.content_hash)).size > 1;

  return (
    <div
      className="variant-view__comparison"
      data-testid="variant-metadata-comparison"
    >
      <h3 className="variant-view__comparison-heading">File metadata comparison</h3>
      {contentDiffers && (
        <span
          className="variant-view__content-differs"
          data-testid="content-differs-indicator"
        >
          Content differs between variants
        </span>
      )}
      <table className="variant-view__comparison-table">
        <thead>
          <tr>
            <th>Variant</th>
            <th>Hosts</th>
            <th>Size</th>
            <th>Last modified</th>
          </tr>
        </thead>
        <tbody>
          {variant_metadata.map((v) => (
            <tr key={v.content_hash}>
              <td className="variant-view__comparison-mono">
                {v.content_hash.substring(0, 8)}
                {v.selected && (
                  <span className="variant-view__comparison-selected">
                    {" "}
                    (selected)
                  </span>
                )}
              </td>
              <td>{v.hosts.join(", ")}</td>
              <td>{formatSize(v.size)}</td>
              <td>{formatTimestamp(v.last_modified)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/**
 * What the view says when no option is drawn selected: a fleet path can
 * hold no selected version, and then nothing ships at it; a selection the
 * options do not list is named, so the operator sees what ships.
 */
function selectionStatus(selected: string, listed: boolean): string | null {
  if (selected === "") return detailText({ kind: "no_version_selected" });
  if (!listed) {
    return detailText({
      kind: "selected_version_not_listed",
      hash: selected.substring(0, HASH_PREFIX),
    });
  }
  return null;
}

export function VariantView({
  item,
  ack,
  onSelectVariant,
  diffHook,
  pending = false,
  kernelArgumentEdits,
}: VariantViewProps) {
  // Each rendered picker names its own radio group, so two pickers of
  // one item (a repo file two repos own) never share a group.
  const radioName = useId();
  const [showDiff, setShowDiff] = useState(false);
  const [diffTargetHash, setDiffTargetHash] = useState<string | null>(null);
  // The options whose host list a kernel argument row has disclosed.
  const [shownHosts, setShownHosts] = useState<ReadonlySet<string>>(() => new Set());
  const toggleHosts = (hash: string) =>
    setShownHosts((prev) => {
      const next = new Set(prev);
      if (!next.delete(hash)) next.add(hash);
      return next;
    });
  const viewRef = useRef<HTMLDivElement>(null);

  // Guard: return null for items without variants (after hooks)
  if (!item.variants) {
    return null;
  }

  const variants = item.variants;
  const selectedHash = variants.selected;
  // A fleet item can have no selected variant (`selected` is empty): there
  // is then nothing to diff against, so no comparison is offered or sent.
  const selectedOption = variants.options.find((o) => o.hash === selectedHash);

  const handleSelect = (hash: string) => {
    if (!pending && hash !== selectedHash) {
      onSelectVariant(item.item_id, hash);
    }
  };
  const status = selectionStatus(selectedHash, selectedOption !== undefined);
  const kernelName = item.item_id.kind === "KernelArgument" ? item.item_id.key.name : null;
  const diffable = DIFFABLE_KINDS.has(item.item_id.kind);
  // A value row whose switch is off keeps the image's own default; its
  // choice stays operable and applies once the row is included.
  const switchedOff =
    VALUE_KINDS.has(item.item_id.kind) &&
    item.disposition?.kind === "decided" &&
    !item.disposition.include;
  const payload = item.variant_payload;

  const isMarked = ack.isMarked(item.item_id);

  const handleDiffVsSelected = (targetHash: string) => {
    if (!selectedOption) return;
    setDiffTargetHash(targetHash);
    diffHook.fetchDiff(item.item_id, selectedHash, targetHash);
    setShowDiff(true);
  };

  const handleCloseDiff = () => {
    setShowDiff(false);
    setDiffTargetHash(null);
    diffHook.clearDiff();
  };

  const handleRetry = () => {
    if (diffTargetHash && selectedOption) {
      diffHook.fetchDiff(item.item_id, selectedHash, diffTargetHash);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    // Don't handle keys when focus is in a text input
    const tag = (e.target as HTMLElement).tagName?.toLowerCase();
    if (tag === "input" || tag === "textarea" || tag === "select") return;

    if (e.key === "Escape" && showDiff) {
      e.preventDefault();
      handleCloseDiff();
      return;
    }
  };

  // Build operand descriptions for the diff drawer header
  const targetOption = diffTargetHash
    ? variants.options.find((o) => o.hash === diffTargetHash)
    : null;

  return (
    <div
      ref={viewRef}
      className="variant-view"
      data-testid="variant-view"
      onKeyDown={handleKeyDown}
      tabIndex={-1}
    >
      <div
        className="variant-view__options"
        role="radiogroup"
        aria-label={radioGroupName(item.item_id)}
      >
        {variants.options.map((option) => {
          const hostLabel =
            option.host_count === 1 ? "1 host" : `${option.host_count} hosts`;
          const isSelected = option.hash === selectedHash;
          const unavailableId = `${radioName}-${option.hash}-unavailable`;
          // A kernel argument's value can run past the row's width and its
          // hosts to forty or more: the value wraps whole and the host
          // names sit behind a disclosure (kernel argument rows spec § 7).
          const disclosing = kernelName !== null;
          const hostsShown = shownHosts.has(option.hash);
          const hostListId = `${radioName}-${option.hash}-hosts`;

          const radio = (
            <input
              type="radio"
              name={radioName}
              value={option.hash}
              checked={isSelected}
              disabled={pending || option.unavailable !== undefined}
              aria-describedby={option.unavailable ? unavailableId : undefined}
              onChange={() => handleSelect(option.hash)}
            />
          );
          const info = (
            <span className="variant-view__option-info">
              {option.value !== undefined ? (
                <span
                  className={
                    disclosing
                      ? "variant-view__option-value variant-view__option-value--wrap"
                      : "variant-view__option-value"
                  }
                >
                  {option.value}
                </span>
              ) : (
                <span className="variant-view__option-hash">
                  {option.hash.substring(0, HASH_PREFIX)}
                </span>
              )}{" "}
              {option.typed ? (
                // A typed value is held by no host: its label stands in
                // for the host count (kernel argument rows spec § 7).
                <Label color="purple" isCompact className="variant-view__option-typed">
                  {catalogLabel(option.typed.kind, "reason")}
                </Label>
              ) : disclosing ? (
                <span className="variant-view__option-hosts">{hostLabel}</span>
              ) : (
                <>
                  <span className="variant-view__option-hosts">{hostLabel}:</span>{" "}
                  <span className="variant-view__option-hostnames">
                    {option.hosts.join(", ")}
                  </span>
                </>
              )}
              {option.unavailable && (
                <>
                  {" "}
                  <Label
                    id={unavailableId}
                    color="orange"
                    isCompact
                    className="variant-view__option-unavailable"
                  >
                    {catalogLabel(option.unavailable.kind, "reason")}
                  </Label>
                </>
              )}
            </span>
          );
          const indicator = isSelected && (
            <span
              className="variant-view__selected-indicator"
              data-testid="variant-selected-indicator"
            >
              Selected
            </span>
          );

          if (disclosing) {
            // The disclosure sits outside the label, so it neither selects
            // the option nor joins the radio's name.
            return (
              <div
                key={option.hash}
                className="variant-view__option variant-view__option--disclosing"
                data-testid="variant-option"
              >
                <label className="variant-view__option-choice">
                  {radio}
                  {info}
                  {indicator}
                </label>
                {!option.typed && option.hosts.length > 0 && (
                  <div className="variant-view__option-disclosure">
                    <Button
                      variant="link"
                      isInline
                      aria-expanded={hostsShown}
                      aria-controls={hostsShown ? hostListId : undefined}
                      onClick={() => toggleHosts(option.hash)}
                    >
                      {`Show ${hostLabel}`}
                    </Button>
                    {hostsShown && (
                      <p id={hostListId} className="variant-view__option-hostlist">
                        {option.hosts.join(", ")}
                      </p>
                    )}
                  </div>
                )}
              </div>
            );
          }

          return (
            <label
              key={option.hash}
              className="variant-view__option"
              data-testid="variant-option"
            >
              {radio}
              {info}
              {indicator}
              {!isSelected && selectedOption && diffable && variants.options.length >= 2 && (
                <Button
                  variant="link"
                  isInline
                  className="variant-view__diff-link"
                  onClick={(e) => {
                    e.preventDefault();
                    handleDiffVsSelected(option.hash);
                  }}
                >
                  Diff vs selected
                </Button>
              )}
            </label>
          );
        })}
      </div>

      {kernelName !== null && kernelArgumentEdits && selectedOption && (
        <div className="variant-view__editor">
          <KernelArgumentEditor
            name={kernelName}
            selection={{
              hash: selectedOption.hash,
              text: selectedOption.value ?? "",
              typed: selectedOption.typed,
              unavailable: selectedOption.unavailable,
            }}
            pending={pending}
            failure={kernelArgumentEdits.failure(kernelName)}
            keptDraft={kernelArgumentEdits.keptDraft(kernelName)}
            onApply={(content) => kernelArgumentEdits.apply(item.item_id, content)}
            onDiscard={(hash, draft) => kernelArgumentEdits.discard(item.item_id, hash, draft)}
            onDismiss={() => kernelArgumentEdits.dismiss(kernelName)}
          />
        </div>
      )}

      {switchedOff && (
        <p className="variant-view__image-default" data-testid="variant-image-default">
          {detailText({ kind: "image_default_while_excluded" })}
        </p>
      )}

      {status !== null && (
        <p className="variant-view__selection-status" data-testid="variant-selection-status">
          {status}
        </p>
      )}

      {payload?.kind === "language_env" && <LanguagePackageComparison payload={payload} />}

      {payload?.kind === "unmanaged_file" && (
        <>
          <UnmanagedFileComparison payload={payload} />
          <UnshippedList entries={payload.unshipped ?? []} />
        </>
      )}

      {ack.canReview(item.item_id) && (
        <div className="variant-view__actions">
          {/* One button for both states, so it keeps focus when pressed. */}
          {isMarked ? (
            <Button
              key="mark"
              variant="plain"
              className="variant-view__reviewed-indicator"
              onClick={() => ack.unmark(item.item_id)}
              data-testid="variant-reviewed-indicator"
              aria-label="Undo review"
            >
              Reviewed
            </Button>
          ) : (
            <Button
              key="mark"
              variant="primary"
              onClick={() => ack.mark(item.item_id)}
            >
              Mark as reviewed
            </Button>
          )}
          {!isMarked && ack.isReviewed(item.item_id) && (
            <span className="variant-view__picked" data-testid="variant-picked">
              {catalogSentence({ kind: "reviewed_by_pick" })}
            </span>
          )}
        </div>
      )}

      {showDiff && (
        <DiffDrawer
          diff={diffHook.diff}
          isLoading={diffHook.isLoading}
          error={diffHook.error}
          onRetry={handleRetry}
          onClose={handleCloseDiff}
          targetLabel={
            targetOption
              ? `${targetOption.hash.substring(0, HASH_PREFIX)} (${targetOption.hosts.join(", ")})`
              : undefined
          }
          baseLabel={
            selectedOption
              ? `${selectedOption.hash.substring(0, HASH_PREFIX)} (${selectedOption.hosts.join(", ")}) [selected]`
              : undefined
          }
        />
      )}
    </div>
  );
}
