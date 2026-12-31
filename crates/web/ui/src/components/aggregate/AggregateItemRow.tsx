import { useId } from "react";
import { Button, Label } from "@patternfly/react-core";
import type {
  AggregateItem,
  ConfigShadow,
  ItemId,
  LanguagePackageMetadata,
  UnmanagedFileMetadata,
} from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import { isLocked } from "../../api/disposition";
import { catalogLabel, catalogSentence } from "../../catalog/catalog";
import { DispositionControl } from "../DispositionControl";
import { RowNote } from "../RowNote";
import {
  CONTROLLED_IN_SYSTEMD_UNITS,
  DECIDED_UNDER_REPOSITORIES,
} from "../shadowOwner";

export interface AggregateItemRowProps {
  item: AggregateItem;
  /**
   * The operator's change. `acknowledged` is true only from the `warn`
   * confirmation.
   */
  onToggle: (itemId: ItemId, include: boolean, acknowledged: boolean) => void;
  /** A request for this row is in flight: its switch is disabled. */
  pending?: boolean;
  ack: UseVariantAckResult;
  onExpandVariant?: (itemId: ItemId) => void;
  /** Whether this row's inline variant view is expanded. */
  isExpanded?: boolean;
  /** Section ID from the parent AggregateSection — drives metadata rendering. */
  sectionId?: string;
  /**
   * The repo whose switch decides each repo-owned path: the first owner,
   * by section id, that has a switch. A path with none gets no link.
   */
  repoOwners?: ReadonlyMap<string, string>;
  /** Reveal a repo's row under Repositories, in Packages. */
  onNavigateToRepo?: (sectionId: string) => void;
}

const SHADOW_LABELS: Record<ConfigShadow, string> = {
  repositories: DECIDED_UNDER_REPOSITORIES,
  units: CONTROLLED_IN_SYSTEMD_UNITS,
};

/**
 * Whether the row opens its variant view or detail pane. A row another
 * section decides (`shadowed_by`) is inventory: the server refuses its
 * include, variant and edit ops, so it offers none of them. Whether the
 * row has a switch is its disposition's to say (`DispositionControl`),
 * never the section it is listed in (spec § 9.3 item 2).
 */
export function opensDetail(item: AggregateItem): boolean {
  return item.shadowed_by === undefined;
}

/**
 * Whether the row's detail is its variant view: a row with more than one
 * version or value, and a kernel argument row whatever its count, so a
 * value every host holds can still be edited (kernel argument rows spec
 * § 7, Fleet).
 */
export function opensVariantView(item: AggregateItem): boolean {
  if (item.variants == null) return false;
  return item.variants.count > 1 || item.item_id.kind === "KernelArgument";
}

/* ---- Section metadata helpers ---- */

const FILE_TYPE_LABELS: Record<string, string> = {
  elf_binary: "ELF Binary",
  shell_script: "Shell Script",
  data: "Data",
  text: "Text",
  symlink: "Symlink",
  directory: "Directory",
};

/** Map a backend file_type slug to a human-readable label. */
export function formatFileType(fileType: string): string {
  if (FILE_TYPE_LABELS[fileType]) return FILE_TYPE_LABELS[fileType];
  // Title-case unknown types: "python_script" → "Python Script"
  return fileType
    .split("_")
    .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
    .join(" ");
}

/** Format byte count to a human-readable size string. */
export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  if (bytes < 1024 * 1024 * 1024)
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

export function attentionDisplayLabel(level: string): string {
  switch (level) {
    case "needs_review":
      return "Needs review";
    case "informational":
      return "Info";
    case "routine":
      return "Routine";
    default:
      return level.replace(/_/g, " ");
  }
}

export function itemDisplayName(itemId: ItemId): string {
  switch (itemId.kind) {
    case "Package":
      return `${itemId.key.name}.${itemId.key.arch}`;
    case "Config":
      return itemId.key.path;
    case "Repo":
      return itemId.key.path;
    case "RepoFile":
      return itemId.key.path;
    case "ModuleStream":
      return itemId.key.module_stream;
    case "VersionLock":
      return itemId.key.name_arch;
    case "Unit":
      return itemId.key.unit;
    case "DropIn":
      return itemId.key.path;
    case "DefaultTarget":
      return "default.target";
    case "Quadlet":
      return itemId.key.path;
    case "Compose":
      return itemId.key.path;
    case "Flatpak": {
      const parts = [itemId.key.app_id];
      if (itemId.key.remote) parts.push(itemId.key.remote);
      if (itemId.key.branch) parts.push(itemId.key.branch);
      return parts.join(" / ");
    }
    case "NMConnection":
      return itemId.key.path;
    case "FirewallZone":
      return itemId.key.path;
    case "KernelModule":
      return itemId.key.name;
    case "TunedSelection":
      return "tuned profile";
    case "KernelArgument":
      return itemId.key.name;
    case "CronJob":
      return itemId.key.path;
    case "AtJob":
      return itemId.key.file;
    case "SelinuxPort":
      return itemId.key.protocol_port;
    case "FcontextRule":
      return itemId.key.key.kind === "path" ? itemId.key.key.spec : itemId.key.key.subject;
    case "Fstab":
      return itemId.key.mount_point;
    case "NonRpm":
      return itemId.key.by === "path" ? itemId.key.path : itemId.key.name;
    case "Group":
      return itemId.key.name;
    case "LanguageEnv":
      return `${itemId.key.ecosystem}:${itemId.key.path}`;
    case "UnmanagedFile":
      return itemId.key.path;
  }
}

export function AggregateItemRow({
  item,
  onToggle,
  pending = false,
  ack: _ack,
  onExpandVariant,
  isExpanded = false,
  sectionId,
  repoOwners,
  onNavigateToRepo,
}: AggregateItemRowProps) {
  // The tuned row names no profile (decision 53), and a kernel argument
  // row reads as the argument it ships (kernel argument rows spec § 7):
  // each reads as the value its options select.
  const selectedOption = item.variants?.options.find((o) => o.selected);
  const selectedValue = selectedOption?.value;
  const readsAsValue =
    item.item_id.kind === "TunedSelection" || item.item_id.kind === "KernelArgument";
  const name =
    readsAsValue && selectedValue !== undefined ? selectedValue : itemDisplayName(item.item_id);
  // A kernel argument whose selection cannot be written shows the reason
  // in place of its switch (spec § 4.5); choosing or typing another value
  // brings the switch back.
  const unwritable =
    item.item_id.kind === "KernelArgument" && selectedOption?.unavailable !== undefined;
  const hasVariants = item.variants != null && item.variants.count > 1;
  // A kernel argument every host holds the same way still opens its
  // chooser and editor (spec § 7, Fleet): its disclosure is named by the
  // argument and states whether the chooser is open, with no count.
  const oneValueKernelArgument =
    item.item_id.kind === "KernelArgument" && !hasVariants && opensVariantView(item)
      ? item.item_id.key.name
      : null;
  const locked = isLocked(item.disposition);
  const opens = opensDetail(item);
  const shadow = item.shadowed_by;
  const withheldId = useId();
  const comparisonId = useId();
  const describedBy = [
    item.withheld && withheldId,
    item.comparison_note && comparisonId,
  ].filter(Boolean);
  const owningRepo =
    shadow === "repositories" && item.item_id.kind === "Config"
      ? (repoOwners?.get(item.item_id.key.path) ?? null)
      : null;

  const handleVariantClick = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (opens) onExpandVariant?.(item.item_id);
  };

  const handleRowClick = () => {
    if (opens) onExpandVariant?.(item.item_id);
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    // A key on a control inside the row (the switch, a link) is that
    // control's: Space on the switch toggles it, not the row.
    if (e.target !== e.currentTarget) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      if (opens) onExpandVariant?.(item.item_id);
    } else if (e.key === "Escape" && isExpanded) {
      e.preventDefault();
      onExpandVariant?.(item.item_id); // toggle close
    }
  };

  /* Section-specific metadata fragments */
  let sectionMeta: React.ReactNode = null;

  if (sectionId === "language_packages" && item.section_metadata) {
    const meta = item.section_metadata as unknown as LanguagePackageMetadata;
    sectionMeta = (
      <span className="aggregate-item-row__section-meta">
        <Label
          color="blue"
          isCompact
          data-testid="section-meta-ecosystem"
          className="aggregate-item-row__ecosystem"
        >
          {meta.ecosystem}
        </Label>
        <span
          className={`aggregate-item-row__confidence aggregate-item-row__confidence--${meta.confidence}`}
          data-testid="section-meta-confidence"
        >
          {meta.confidence}
        </span>
        <Label
          color="grey"
          isCompact
          data-testid="section-meta-pkg-count"
          className="aggregate-item-row__pkg-count"
        >
          {meta.package_count} packages
        </Label>
        {meta.manifest_basis != null && (
          <span
            className="aggregate-item-row__manifest-basis"
            data-testid="section-meta-manifest-basis"
          >
            {meta.manifest_basis}
          </span>
        )}
      </span>
    );
  }

  if (sectionId === "unmanaged_files" && item.section_metadata) {
    const meta = item.section_metadata as unknown as UnmanagedFileMetadata;
    sectionMeta = (
      <span className="aggregate-item-row__section-meta">
        <Label
          color="blue"
          isCompact
          data-testid="section-meta-file-type"
          className="aggregate-item-row__file-type"
        >
          {formatFileType(meta.file_type)}
        </Label>
        <Label
          color="grey"
          isCompact
          data-testid="section-meta-size"
          className="aggregate-item-row__file-size"
        >
          {formatSize(meta.size)}
        </Label>
        {meta.under_var && (
          <span
            className="aggregate-item-row__var-warning"
            data-testid="section-meta-var-warning"
            title="File is under /var and may be ephemeral or runtime-generated"
            aria-label="/var warning"
          >
            &#9888;
          </span>
        )}
      </span>
    );
  }

  return (
    <div
      className={`aggregate-item-row${locked ? " aggregate-item-row--locked" : ""}${shadow ? " aggregate-item-row--readonly" : ""}`}
      data-testid="aggregate-item-row"
      data-item-id={JSON.stringify(item.item_id)}
      data-locked={locked ? "true" : undefined}
      data-shadowed-by={shadow}
      aria-describedby={describedBy.length > 0 ? describedBy.join(" ") : undefined}
      onClick={handleRowClick}
      onKeyDown={handleKeyDown}
      role="row"
      tabIndex={0}
    >
      <DispositionControl
        disposition={item.disposition}
        level={item.level}
        advisories={item.advisories}
        fleet={item.prevalence}
        // No `itemId`: the row carries `data-item-id`, which navigation
        // and reveal look up, and a second would make it ambiguous.
        label={name}
        pending={pending}
        readOnly={unwritable}
        onChange={(include, acknowledged) =>
          onToggle(item.item_id, include, acknowledged)
        }
      />
      <div className="aggregate-item-row__name">{name}</div>
      {selectedOption?.typed && (
        <Label color="purple" isCompact className="aggregate-item-row__typed">
          {catalogLabel("typed_value", "reason")}
        </Label>
      )}

      {sectionMeta}

      {shadow && (
        <Label
          color="purple"
          isCompact
          data-testid="shadow-owner-badge"
          className="aggregate-item-row__shadow-owner"
        >
          {SHADOW_LABELS[shadow]}
        </Label>
      )}

      {owningRepo !== null && onNavigateToRepo && (
        <Button
          variant="link"
          isInline
          data-testid="shadow-owner-link"
          onClick={(e) => {
            e.stopPropagation();
            onNavigateToRepo(owningRepo);
          }}
          // The row's own Enter and Space handler would cancel the
          // button's activation.
          onKeyDown={(e) => e.stopPropagation()}
        >
          Go to repo {owningRepo}
        </Button>
      )}

      {hasVariants && opens && (
        <button
          className="aggregate-item-row__variants"
          onClick={handleVariantClick}
          type="button"
          aria-expanded={isExpanded}
        >
          {item.variants!.count} variants{" "}
          <span
            className={`aggregate-item-row__variants-chevron${isExpanded ? " aggregate-item-row__variants-chevron--expanded" : ""}`}
            aria-hidden="true"
          >
            &#9656;
          </span>
        </button>
      )}
      {oneValueKernelArgument !== null && opens && (
        <button
          className="aggregate-item-row__variants"
          onClick={handleVariantClick}
          type="button"
          aria-label={`${oneValueKernelArgument} value`}
          aria-expanded={isExpanded}
        >
          Value{" "}
          <span
            className={`aggregate-item-row__variants-chevron${isExpanded ? " aggregate-item-row__variants-chevron--expanded" : ""}`}
            aria-hidden="true"
          >
            &#9656;
          </span>
        </button>
      )}
      {hasVariants && !opens && (
        <span className="aggregate-item-row__variants aggregate-item-row__variants--readonly">
          {item.variants!.count} variants
        </span>
      )}

      {item.withheld && (
        <RowNote
          id={withheldId}
          testId="aggregate-item-withheld"
          className="inspectah-unit-note--withheld"
          text={item.withheld.text}
        />
      )}
      {item.comparison_note && (
        <RowNote
          id={comparisonId}
          testId="aggregate-item-comparison-note"
          text={catalogSentence(item.comparison_note)}
        />
      )}
    </div>
  );
}
