import { useState, useEffect, useLayoutEffect, useRef } from "react";
import type {
  AggregateSection,
  AggregateItem,
  ItemId,
  LanguagePackageMetadata,
  UnmanagedFileMetadata,
} from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import type { UseAggregateDiffResult } from "../../hooks/useAggregateDiff";
import { ZoneGroup } from "./ZoneGroup";
import {
  AggregateItemRow,
  itemDisplayName,
  opensDetail,
  opensVariantView,
} from "./AggregateItemRow";
import { VariantView } from "./VariantView";
import type { KernelArgumentEdits } from "./VariantView";
import { ItemDetailPane } from "./ItemDetailPane";

export interface NavTarget {
  sectionId: string;
  itemId: ItemId;
}

export interface AggregateSectionContentProps {
  section: AggregateSection | undefined;
  filterText: string;
  /** `acknowledged` is true only from the `warn` confirmation. */
  onToggle: (itemId: ItemId, include: boolean, acknowledged: boolean) => void;
  /** Rows whose toggle is in flight, keyed by their JSON `item_id`. */
  pendingKeys?: ReadonlySet<string>;
  ack: UseVariantAckResult;
  onExpandVariant?: (itemId: ItemId) => void;
  /** Force-open variant view (idempotent, used by portal navigation). */
  onForceExpandVariant?: (itemId: ItemId) => void;
  pendingNavTarget?: NavTarget | null;
  onNavTargetConsumed?: () => void;
  /** Currently expanded item for inline variant view. */
  expandedItemId?: ItemId | null;
  /** Callback when a variant option is selected. */
  onSelectVariant?: (itemId: ItemId, hash: string) => void;
  /** Diff hook for variant comparison. */
  diffHook?: UseAggregateDiffResult;
  /** Owning repo per repo-owned path (see AggregateItemRow). */
  repoOwners?: ReadonlyMap<string, string>;
  /** Reveal a repo's row under Repositories, in Packages. */
  onNavigateToRepo?: (sectionId: string) => void;
  /** The kernel argument rows' editor, owned by the fleet app. */
  kernelArgumentEdits?: KernelArgumentEdits;
}

/**
 * Build searchable text for section-level filtering.
 * Mirrors the enrichment in AggregateApp.itemSearchableText so that
 * in-section filters match the same fields as global search.
 */
function itemFilterText(sectionId: string, item: AggregateItem): string {
  const displayName = itemDisplayName(item.item_id);
  if (sectionId === "language_packages" && item.section_metadata) {
    const meta = item.section_metadata as unknown as LanguagePackageMetadata;
    const packageNames = (meta.packages ?? []).map((p) => p.name).join(" ");
    return [displayName, meta.ecosystem, packageNames, meta.manifest_basis ?? ""]
      .filter(Boolean)
      .join(" ");
  }
  if (sectionId === "unmanaged_files" && item.section_metadata) {
    const meta = item.section_metadata as unknown as UnmanagedFileMetadata;
    return [displayName, meta.file_type].filter(Boolean).join(" ");
  }
  return displayName;
}

function filterItems(
  items: AggregateItem[],
  filterText: string,
  sectionId: string,
): AggregateItem[] {
  if (!filterText) return items;
  const lower = filterText.toLowerCase();
  return items.filter((item) =>
    itemFilterText(sectionId, item).toLowerCase().includes(lower),
  );
}

function itemIdKey(id: ItemId): string {
  return JSON.stringify(id);
}

/** Every row of `section`, in the order the page draws them. */
export function sectionRows(section: AggregateSection): AggregateItem[] {
  if (!section.zones) return section.items ?? [];
  return [
    ...section.zones.divergent.items,
    ...section.zones.near_consensus.items,
    ...section.zones.consensus.items,
  ];
}

function findItemZone(
  section: AggregateSection,
  targetId: string,
): "consensus" | "near_consensus" | "divergent" | null {
  if (!section.zones) return null;
  for (const item of section.zones.consensus.items) {
    if (itemIdKey(item.item_id) === targetId) return "consensus";
  }
  for (const item of section.zones.near_consensus.items) {
    if (itemIdKey(item.item_id) === targetId) return "near_consensus";
  }
  for (const item of section.zones.divergent.items) {
    if (itemIdKey(item.item_id) === targetId) return "divergent";
  }
  return null;
}

export function AggregateSectionContent({
  section,
  filterText,
  onToggle,
  pendingKeys,
  ack,
  onExpandVariant,
  onForceExpandVariant,
  pendingNavTarget,
  onNavTargetConsumed,
  expandedItemId,
  onSelectVariant,
  diffHook,
  repoOwners,
  onNavigateToRepo,
  kernelArgumentEdits,
}: AggregateSectionContentProps) {
  const [forceExpandZone, setForceExpandZone] = useState<string | null>(null);
  const [revealCounter, setRevealCounter] = useState(0);

  // The committed target, so a queued reveal can tell whether its own target
  // is still current when the frame runs. Synced in a layout effect, which
  // always runs before the next animation frame.
  const currentTargetRef = useRef(pendingNavTarget);
  useLayoutEffect(() => {
    currentTargetRef.current = pendingNavTarget;
  }, [pendingNavTarget]);

  // When a nav target arrives for this section, determine which zone
  // contains it and force that zone open. Also expand the item's
  // variant view if it has variants.
  useEffect(() => {
    if (!pendingNavTarget || !section) return;
    if (pendingNavTarget.sectionId !== section.id) return;

    const targetKey = itemIdKey(pendingNavTarget.itemId);

    // Force-expand the zone containing the target item
    const zone = findItemZone(section, targetKey);
    if (zone) {
      setForceExpandZone(zone);
    }

    // Auto-expand the detail/variant view for the target item (force-open,
    // not toggle), when the row opens one: a row another section decides
    // offers no variant view.
    const expandFn = onForceExpandVariant ?? onExpandVariant;
    const target = sectionRows(section).find(
      (item) => itemIdKey(item.item_id) === targetKey,
    );
    if (expandFn && target !== undefined && opensDetail(target)) {
      expandFn(pendingNavTarget.itemId);
    }

    setRevealCounter((c) => c + 1);
  }, [pendingNavTarget, section, onExpandVariant]);

  // After forcing zone open and React re-renders, scroll + highlight + focus
  useEffect(() => {
    if (!pendingNavTarget || revealCounter === 0) return;

    const target = pendingNavTarget;
    const targetKey = itemIdKey(target.itemId);

    // Cancelled on unmount so the reveal never runs against a torn-down tree.
    const frame = requestAnimationFrame(() => {
      // The target was cleared or replaced while this frame was queued, with
      // no unmount or new reveal to cancel it: section content stays mounted
      // across sections. Reveal nothing and leave the target alone. Drop the
      // forced zone only if nothing replaced the target; a newer one sets its own.
      if (currentTargetRef.current !== target) {
        if (currentTargetRef.current === null) setForceExpandZone(null);
        return;
      }
      const selector = `[data-item-id='${targetKey.replace(/'/g, "\\'")}']`;
      const el = document.querySelector(selector) as HTMLElement | null;
      if (el) {
        el.scrollIntoView({ behavior: "smooth", block: "center" });
        el.classList.add("inspectah-highlight");
        el.focus();
        setTimeout(() => el.classList.remove("inspectah-highlight"), 1500);
      }
      setForceExpandZone(null);
      onNavTargetConsumed?.();
    });
    return () => cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [revealCounter]);

  if (!section) return null;

  const rowProps = {
    onToggle,
    ack,
    onExpandVariant,
    sectionId: section.id,
    repoOwners,
    onNavigateToRepo,
  };

  const isItemExpanded = (item: AggregateItem) =>
    expandedItemId != null &&
    JSON.stringify(item.item_id) === JSON.stringify(expandedItemId);

  // Flat mode: section has items directly (aggregate-of-2 or no zones)
  if (!section.zones) {
    const filtered = filterItems(section.items ?? [], filterText, section.id);
    return (
      <div className="aggregate-section" data-testid="aggregate-section">
        {filtered.map((item) => {
          const key = itemIdKey(item.item_id);
          const expanded = isItemExpanded(item);
          const hasVariants = opensVariantView(item);
          return (
            <div key={key}>
              <AggregateItemRow
                item={item}
                {...rowProps}
                pending={pendingKeys?.has(key) ?? false}
                isExpanded={expanded}
              />
              {expanded &&
                hasVariants &&
                opensDetail(item) &&
                onSelectVariant &&
                diffHook && (
                  <VariantView
                    item={item}
                    ack={ack}
                    onSelectVariant={onSelectVariant}
                    diffHook={diffHook}
                    pending={pendingKeys?.has(key) ?? false}
                    kernelArgumentEdits={kernelArgumentEdits}
                  />
                )}
              {expanded &&
                !hasVariants &&
                opensDetail(item) && (
                <ItemDetailPane item={item} sectionId={section.id} />
              )}
            </div>
          );
        })}
      </div>
    );
  }

  // Zone mode: the rows in the groups the server placed them in
  const zones = section.zones;
  const consensusFiltered = filterItems(zones.consensus.items, filterText, section.id);
  const nearConsensusFiltered = filterItems(
    zones.near_consensus.items,
    filterText,
    section.id,
  );
  const divergentFiltered = filterItems(zones.divergent.items, filterText, section.id);

  // Count zones with unfiltered items for header suppression
  const populatedZones = [
    zones.consensus.items.length > 0 ? 1 : 0,
    zones.near_consensus.items.length > 0 ? 1 : 0,
    zones.divergent.items.length > 0 ? 1 : 0,
  ].reduce((a, b) => a + b, 0);

  const suppressHeaders = populatedZones <= 1;

  const renderItems = (items: AggregateItem[]) =>
    items.map((item) => {
      const key = itemIdKey(item.item_id);
      const expanded = isItemExpanded(item);
      const hasVariants = opensVariantView(item);
      return (
        <div key={key}>
          <AggregateItemRow
            item={item}
            {...rowProps}
            pending={pendingKeys?.has(key) ?? false}
            isExpanded={expanded}
          />
          {expanded &&
            hasVariants &&
            opensDetail(item) &&
            onSelectVariant &&
            diffHook && (
              <VariantView
                item={item}
                ack={ack}
                onSelectVariant={onSelectVariant}
                diffHook={diffHook}
                pending={pendingKeys?.has(key) ?? false}
                kernelArgumentEdits={kernelArgumentEdits}
              />
            )}
          {expanded && !hasVariants && opensDetail(item) && (
            <ItemDetailPane item={item} sectionId={section.id} />
          )}
        </div>
      );
    });

  const noteCount = (items: AggregateItem[]) =>
    items.filter((item) => item.comparison_note !== undefined).length;

  if (suppressHeaders) {
    return (
      <div className="aggregate-section" data-testid="aggregate-section">
        {renderItems(divergentFiltered)}
        {renderItems(nearConsensusFiltered)}
        {renderItems(consensusFiltered)}
      </div>
    );
  }

  // Keyed by section, so a group opened or closed in one section starts as it
  // does by default in the next.
  return (
    <div className="aggregate-section" data-testid="aggregate-section">
      {divergentFiltered.length > 0 && (
        <ZoneGroup
          key={`${section.id}:divergent`}
          zone="divergent"
          count={zones.divergent.count}
          noteCount={noteCount(zones.divergent.items)}
          defaultExpanded={true}
          forceExpanded={forceExpandZone === "divergent"}
        >
          {renderItems(divergentFiltered)}
        </ZoneGroup>
      )}
      {nearConsensusFiltered.length > 0 && (
        <ZoneGroup
          key={`${section.id}:near_consensus`}
          zone="near_consensus"
          count={zones.near_consensus.count}
          noteCount={noteCount(zones.near_consensus.items)}
          defaultExpanded={true}
          forceExpanded={forceExpandZone === "near_consensus"}
        >
          {renderItems(nearConsensusFiltered)}
        </ZoneGroup>
      )}
      {consensusFiltered.length > 0 && (
        <ZoneGroup
          key={`${section.id}:consensus`}
          zone="consensus"
          count={zones.consensus.count}
          noteCount={noteCount(zones.consensus.items)}
          defaultExpanded={false}
          forceExpanded={forceExpandZone === "consensus"}
        >
          {renderItems(consensusFiltered)}
        </ZoneGroup>
      )}
    </div>
  );
}
