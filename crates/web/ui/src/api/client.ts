import type {
  ViewResponse,
  ReferenceSection,
  AnnotatedTimelineEntry,
  ChangesSummary,
  HealthResponse,
  RefinementOp,
  TimelineEntry,
  ViewDirective,
  UserPreviewResponse,
  SectionGroupMeta,
  LocalUserDelivery,
} from "./types";
import { ApiError } from "./types";
import { parseExportWarnings } from "./exportWarnings";
import type { ExportWarning } from "./exportWarnings";

/** Matches `EXPORT_WARNINGS_HEADER` in crates/web/src/handlers.rs. */
const EXPORT_WARNINGS_HEADER = "x-export-warnings";

// --- Internal helpers ---

async function parseJsonError(res: Response): Promise<never> {
  const body = await res.json();
  throw new ApiError(res.status, body);
}

async function getJson<T>(url: string): Promise<T> {
  const res = await fetch(url, { method: "GET" });
  if (!res.ok) return parseJsonError(res);
  return res.json() as Promise<T>;
}

async function postJson<T>(url: string, body: unknown): Promise<T> {
  const res = await fetch(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!res.ok) return parseJsonError(res);
  return res.json() as Promise<T>;
}

// --- Read endpoints ---

export function fetchHealth(): Promise<HealthResponse> {
  return getJson("/api/health");
}

export function fetchView(): Promise<ViewResponse> {
  return getJson("/api/view");
}

export function fetchSections(): Promise<ReferenceSection[]> {
  return getJson("/api/snapshot/sections");
}

// Return all timeline entries (Op + View) so undo/redo can see View directives
// like UngroupGroup in the history cursor.
export function fetchOps(): Promise<AnnotatedTimelineEntry[]> {
  return getJson<AnnotatedTimelineEntry[]>("/api/ops");
}

export function fetchChanges(): Promise<ChangesSummary> {
  return getJson("/api/changes");
}

export function fetchViewed(): Promise<{ ids: string[] }> {
  return getJson("/api/viewed");
}

export function fetchGroups(): Promise<SectionGroupMeta[]> {
  return getJson("/api/groups");
}

/** Batch-toggle all actionable items in a section group. */
export function batchToggleGroup(
  groupSlug: string,
  include: boolean,
): Promise<ViewResponse> {
  return postJson(`/api/batch-toggle/${groupSlug}`, { include });
}

// --- Mutation endpoints ---

export function applyTimelineEntry(
  entry: TimelineEntry,
): Promise<ViewResponse> {
  return postJson("/api/op", entry);
}

/** Convenience wrapper: wraps a RefinementOp as a TimelineEntry and sends it. */
export function applyOp(op: RefinementOp): Promise<ViewResponse> {
  return applyTimelineEntry({ kind: "Op", ...op });
}

/** Send a ViewDirective (e.g. UngroupGroup) to the timeline. */
export function applyDirective(
  directive: ViewDirective,
): Promise<ViewResponse> {
  return applyTimelineEntry({ kind: "View", ...directive });
}

/** Convenience: ungroup a package group by name. */
export async function ungroupGroup(groupName: string): Promise<ViewResponse> {
  return applyDirective({
    directive: "UngroupGroup",
    group_name: groupName,
  });
}

export function excludeRepo(sectionId: string): Promise<ViewResponse> {
  return applyOp({
    op: "SetInclude",
    target: {
      item_id: { kind: "Repo", key: { path: sectionId } },
      include: false,
    },
  });
}

export function includeRepo(sectionId: string): Promise<ViewResponse> {
  return applyOp({
    op: "SetInclude",
    target: {
      item_id: { kind: "Repo", key: { path: sectionId } },
      include: true,
    },
  });
}

export function undo(): Promise<ViewResponse> {
  return postJson("/api/undo", {});
}

export function redo(): Promise<ViewResponse> {
  return postJson("/api/redo", {});
}

export function resetDefaults(): Promise<ViewResponse> {
  return postJson("/api/reset", {});
}

export async function markViewed(id: string): Promise<void> {
  const res = await fetch("/api/viewed", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ id }),
  });
  if (!res.ok && res.status !== 204) return parseJsonError(res);
}

export interface ExportResult {
  blob: Blob;
  /** Parsed `x-export-warnings` entries; `[]` when there is nothing to say. */
  warnings: ExportWarning[];
  /**
   * The server's download name from `Content-Disposition`,
   * `inspectah-<hostname>-refined.tar.gz`; `null` when it sent none.
   */
  filename: string | null;
}

/** The `filename` parameter of a `Content-Disposition` value, or `null`. */
function dispositionFilename(header: string | null): string | null {
  const match = header?.match(/filename="([^"]+)"|filename=([^";\s]+)/);
  return match ? (match[1] ?? match[2]) : null;
}

export async function exportTarball(
  generation: number,
  acknowledgeSensitive = false,
): Promise<ExportResult> {
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
  };
  if (acknowledgeSensitive) {
    headers["X-Acknowledge-Sensitive"] = "true";
  }
  const res = await fetch("/api/tarball", {
    method: "POST",
    headers,
    body: JSON.stringify({ generation }),
  });
  if (!res.ok) return parseJsonError(res);
  const warnings = parseExportWarnings(res.headers.get(EXPORT_WARNINGS_HEADER));
  return {
    blob: await res.blob(),
    warnings,
    filename: dispositionFilename(res.headers.get("Content-Disposition")),
  };
}

// --- User decision endpoints ---

export function setLocalUserDelivery(
  delivery: LocalUserDelivery,
): Promise<ViewResponse> {
  return postJson("/api/local-user-delivery", { delivery });
}

export function setUserPassword(
  username: string,
  choice: "none" | "preserve" | "new",
  hash?: string,
): Promise<ViewResponse> {
  return postJson("/api/user-password", { username, choice, hash });
}

export function fetchUserPreview(reveal = false): Promise<UserPreviewResponse> {
  const url = reveal ? "/api/user-preview?reveal=true" : "/api/user-preview";
  return getJson(url);
}

// --- Language package pin endpoints ---

export function setPackagePin(
  ecosystem: string,
  envPath: string,
  pkg: string,
  pinned: boolean,
): Promise<ViewResponse> {
  return postJson("/api/set-package-pin", {
    ecosystem,
    env_path: envPath,
    package: pkg,
    pinned,
  });
}

export function setBulkPackagePin(
  ecosystem: string,
  envPath: string,
  pinned: boolean,
): Promise<ViewResponse> {
  return postJson("/api/set-bulk-package-pin", {
    ecosystem,
    env_path: envPath,
    pinned,
  });
}
