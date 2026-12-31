import { useState, useEffect, useLayoutEffect, useMemo, useRef, type ReactNode } from "react";
import type {
  AggregateSection,
  AggregateItem,
  ItemId,
  LanguagePackageMetadata,
  UnmanagedFileMetadata,
} from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import type { UseAggregateDiffResult } from "../../hooks/useAggregateDiff";
import {
  FLEET_LIST_ATTRIBUTE,
  FLEET_ROW_SELECTOR,
  useCurrentRow,
  useRowControlTabStops,
} from "../../hooks/useCurrentRow";
import { useRowNavigation } from "../../hooks/useRowNavigation";
import { ZONE_LABELS, ZoneGroup } from "./ZoneGroup";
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

/** The one list of a section that shows no groups. */
const PLAIN_LIST = "plain";

/** The groups, in the order the page draws them; only the last starts closed. */
const ZONES = ["divergent", "near_consensus", "consensus"] as const;

/** One list of rows. `role` keeps it a list in Safari, which drops an unstyled one's. */
function FleetRowList({ id, name, children }: { id: string; name: string; children: ReactNode }) {
  const listRef = useRef<HTMLUListElement>(null);
  const handleNavigation = useRowNavigation(FLEET_ROW_SELECTOR);
  useRowControlTabStops(listRef);
  return (
    <ul
      ref={listRef}
      role="list"
      aria-label={name}
      className="inspectah-row-list"
      onKeyDown={handleNavigation}
      {...{ [FLEET_LIST_ATTRIBUTE]: id }}
    >
      {children}
    </ul>
  );
}

const NO_ITEMS: AggregateItem[] = [];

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
        // The row holds its open detail, which can be taller than the page:
        // its own line is what comes to the middle.
        (el.firstElementChild ?? el).scrollIntoView({ behavior: "smooth", block: "center" });
        el.classList.add("inspectah-highlight");
        el.focus({ preventScroll: true });
        setTimeout(() => el.classList.remove("inspectah-highlight"), 1500);
      }
      setForceExpandZone(null);
      onNavTargetConsumed?.();
    });
    return () => cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [revealCounter]);

  // The rows of each list, filtered: one for each group the server placed
  // rows in, or one for a section with no groups or with a single one.
  const filtered = (items: AggregateItem[] | undefined) =>
    section && items ? filterItems(items, filterText, section.id) : NO_ITEMS;
  const zones = section?.zones;
  const grouped =
    zones != null &&
    [zones.divergent, zones.near_consensus, zones.consensus].filter((z) => z.items.length > 0)
      .length > 1;
  const lists: Record<string, AggregateItem[]> = grouped
    ? {
        divergent: filtered(zones.divergent.items),
        near_consensus: filtered(zones.near_consensus.items),
        consensus: filtered(zones.consensus.items),
      }
    : { [PLAIN_LIST]: filtered(section && sectionRows(section)) };
  const { current, setCurrent } = useCurrentRow(
    section?.id ?? "",
    Object.fromEntries(
      Object.entries(lists).map(([list, items]) => [list, items.map((i) => itemIdKey(i.item_id))]),
    ),
  );
  // One handler for each list, the same from render to render, so a row is
  // not drawn again for it.
  const makeCurrent = useMemo(
    () =>
      Object.fromEntries(
        [PLAIN_LIST, ...ZONES].map((list) => [
          list,
          (itemId: ItemId) => setCurrent(list, itemIdKey(itemId)),
        ]),
      ),
    [setCurrent],
  );

  if (!section) return null;

  const rowProps = {
    onToggle,
    onExpandVariant,
    sectionId: section.id,
    repoOwners,
    onNavigateToRepo,
  };

  const isItemExpanded = (item: AggregateItem) =>
    expandedItemId != null &&
    JSON.stringify(item.item_id) === JSON.stringify(expandedItemId);

  const renderList = (list: string, name: string) => (
    <FleetRowList id={list} name={name}>
      {lists[list].map((item) => {
        const key = itemIdKey(item.item_id);
        const expanded = isItemExpanded(item) && opensDetail(item);
        const pending = pendingKeys?.has(key) ?? false;
        return (
          <AggregateItemRow
            key={key}
            item={item}
            {...rowProps}
            pending={pending}
            isExpanded={expanded}
            isCurrent={current[list] === key}
            onCurrent={makeCurrent[list]}
          >
            {expanded &&
              (opensVariantView(item) ? (
                onSelectVariant &&
                diffHook && (
                  <VariantView
                    item={item}
                    ack={ack}
                    onSelectVariant={onSelectVariant}
                    diffHook={diffHook}
                    pending={pending}
                    kernelArgumentEdits={kernelArgumentEdits}
                  />
                )
              ) : (
                <ItemDetailPane item={item} sectionId={section.id} />
              ))}
          </AggregateItemRow>
        );
      })}
    </FleetRowList>
  );

  if (!grouped) {
    return (
      <div className="aggregate-section" data-testid="aggregate-section">
        {lists[PLAIN_LIST].length > 0 && renderList(PLAIN_LIST, section.display_name)}
      </div>
    );
  }

  const noteCount = (items: AggregateItem[]) =>
    items.filter((item) => item.comparison_note !== undefined).length;

  // Keyed by section, so a group opened or closed in one section starts as it
  // does by default in the next.
  return (
    <div className="aggregate-section" data-testid="aggregate-section">
      {ZONES.filter((zone) => lists[zone].length > 0).map((zone) => (
        <ZoneGroup
          key={`${section.id}:${zone}`}
          zone={zone}
          count={zones[zone].count}
          noteCount={noteCount(zones[zone].items)}
          defaultExpanded={zone !== "consensus"}
          forceExpanded={forceExpandZone === zone}
        >
          {renderList(zone, ZONE_LABELS[zone])}
        </ZoneGroup>
      ))}
    </div>
  );
}
