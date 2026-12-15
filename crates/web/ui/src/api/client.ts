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
import { sendChange } from "./changeGate";
import { recordView } from "./autosaveState";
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
  const res = await sendChange(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!res.ok) return parseJsonError(res);
  return res.json() as Promise<T>;
}

/** GET a view, recording its save state (`autosaveState`). */
async function getView(url: string): Promise<ViewResponse> {
  const view = await getJson<ViewResponse>(url);
  recordView(view);
  return view;
}

/** POST a change that answers with a view, recording its save state. */
async function postView(url: string, body: unknown): Promise<ViewResponse> {
  const view = await postJson<ViewResponse>(url, body);
  recordView(view);
  return view;
}

// --- Read endpoints ---

export function fetchHealth(): Promise<HealthResponse> {
  return getJson("/api/health");
}

/**
 * Whether the refine server answers at all. Any HTTP response counts, an
 * error status or a body that is not JSON included, so this is decided
 * when `fetch` settles and the body is never read: only a request that
 * gets no response (refused, reset, or aborted through `signal`) is
 * `false`, which is the one way `fetch` rejects.
 */
export function serverAnswers(signal: AbortSignal): Promise<boolean> {
  return fetch("/api/health", { method: "GET", cache: "no-store", signal }).then(
    () => true,
    () => false,
  );
}

export function fetchView(): Promise<ViewResponse> {
  return getView("/api/view");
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
  return postView(`/api/batch-toggle/${groupSlug}`, { include });
}

// --- Mutation endpoints ---

export function applyTimelineEntry(
  entry: TimelineEntry,
): Promise<ViewResponse> {
  return postView("/api/op", entry);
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
  return postView("/api/undo", {});
}

export function redo(): Promise<ViewResponse> {
  return postView("/api/redo", {});
}

export function resetDefaults(): Promise<ViewResponse> {
  return postView("/api/reset", {});
}

export async function markViewed(id: string): Promise<void> {
  const res = await sendChange("/api/viewed", {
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
   * `inspectah-<hostname>-refined.tar.gz`, as a bare file name; `null`
   * when it sent none, or none that is safe to save under.
   */
  filename: string | null;
}

/**
 * One `; name=value` parameter (RFC 6266): a token name, then a quoted
 * string with backslash escapes or a bare value up to the next `;`.
 * Sticky, so a quoted value is consumed whole and a `;` or a lookalike
 * name inside it is never read as a parameter.
 */
const DISPOSITION_PARAM =
  /\s*;\s*([^\s=;]+)\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([^;]*))/y;

/** `charset'language'percent-encoded` (RFC 5987), the `filename*` value. */
const EXT_VALUE = /^([^']*)'[^']*'(.*)$/;

/** Decode a `filename*` value; `null` for a charset or encoding it cannot read. */
function decodeExtValue(value: string): string | null {
  const match = EXT_VALUE.exec(value);
  if (!match) return null;
  const [, charset, encoded] = match;
  try {
    switch (charset.toLowerCase()) {
      case "utf-8":
        return decodeURIComponent(encoded);
      case "iso-8859-1":
        // Each %XX is one byte, and each byte one code point.
        return encoded.replace(/%([0-9a-f]{2})/gi, (_, hex: string) =>
          String.fromCharCode(parseInt(hex, 16)),
        );
      default:
        return null;
    }
  } catch {
    // A malformed UTF-8 sequence (URIError): treated like an unknown
    // charset, so the plain `filename` gets its turn.
    return null;
  }
}

/**
 * The last path component, without leading dots or control characters:
 * `a.download` gets a plain name and never a path or a dotfile.
 */
function safeBasename(name: string): string {
  const last = name.split(/[\\/]/).pop() ?? "";
  return last
    .replace(/[\u0000-\u001f\u007f]/g, "")
    .replace(/^[.\s]+/, "")
    .trim();
}

/**
 * The download name a `Content-Disposition` value gives, reduced to a safe
 * basename, or `null` when it gives none that survives. Parameter names are
 * case-insensitive, and `filename*` is preferred over `filename` (RFC 6266
 * section 4.3).
 */
export function dispositionFilename(header: string | null): string | null {
  if (!header) return null;
  const params = new Map<string, string>();
  DISPOSITION_PARAM.lastIndex = header.search(/;|$/);
  let match: RegExpExecArray | null;
  while ((match = DISPOSITION_PARAM.exec(header)) !== null) {
    const name = match[1].toLowerCase();
    const value =
      match[2] !== undefined
        ? match[2].replace(/\\(.)/g, "$1")
        : match[3].trim();
    // The first occurrence wins, as a repeated parameter is invalid.
    if (!params.has(name)) params.set(name, value);
  }
  const extended = params.get("filename*");
  const candidates = [
    extended !== undefined ? decodeExtValue(extended) : null,
    params.get("filename") ?? null,
  ];
  for (const candidate of candidates) {
    const safe = candidate === null ? "" : safeBasename(candidate);
    if (safe) return safe;
  }
  return null;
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
  const res = await sendChange("/api/tarball", {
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
  return postView("/api/local-user-delivery", { delivery });
}

export function setUserPassword(
  username: string,
  choice: "none" | "preserve" | "new",
  hash?: string,
): Promise<ViewResponse> {
  return postView("/api/user-password", { username, choice, hash });
}

export function fetchUserPreview(reveal = false): Promise<UserPreviewResponse> {
  const url = reveal ? "/api/user-preview?reveal=true" : "/api/user-preview";
  return getJson(url);
}

// --- Language package pin endpoints ---

/**
 * Pin one language package, named by name and version: an environment can
 * hold two versions of one name.
 */
export function setPackagePin(
  ecosystem: string,
  envPath: string,
  pkg: string,
  version: string,
  pinned: boolean,
): Promise<ViewResponse> {
  return postView("/api/set-package-pin", {
    ecosystem,
    env_path: envPath,
    package: pkg,
    version,
    pinned,
  });
}

export function setBulkPackagePin(
  ecosystem: string,
  envPath: string,
  pinned: boolean,
): Promise<ViewResponse> {
  return postView("/api/set-bulk-package-pin", {
    ecosystem,
    env_path: envPath,
    pinned,
  });
}
