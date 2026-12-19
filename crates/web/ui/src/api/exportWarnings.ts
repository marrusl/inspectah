/**
 * Parser for the `x-export-warnings` header on `POST /api/tarball`.
 *
 * The contract is in process-docs/skills/refine-export-warnings-header.md:
 * a JSON array of entries, `kind` either "failure" or "notice". An entry is
 * either `{kind, text}`, with English text, or keyed, `{kind, key, ...}`,
 * with a catalog key and its typed fields and no text; a keyed entry shows
 * the catalog sentence for its key. An entry whose key the catalog does
 * not know, or with neither a key nor text, is unreadable. The tarball is
 * already in hand when this runs, so nothing here may throw: an unreadable
 * header becomes a failure entry the operator can see, never a broken
 * download and never silence.
 */

import { catalogSentence, isCatalogKey } from "../catalog/catalog";
import type { CatalogMessage } from "../catalog/catalog";

export type ExportWarningKind = "failure" | "notice";

export interface ExportWarning {
  kind: ExportWarningKind;
  /** Display text. Render as plain text, never as HTML or markdown. */
  text: string;
}

/** Shown in place of a header, or entries, the client could not read. */
export const UNREADABLE_WARNINGS_TEXT =
  "The server sent export warnings this page could not read. " +
  "Check the audit report and the Containerfile in the export.";

/**
 * The most entries a well-formed header can hold: `MAX_HEADER_WARNINGS`
 * (20, in crates/web/src/handlers.rs) plus the server's "...and N more"
 * tail. A longer list is not from that server, so the client keeps the
 * first 20 and replaces the rest with one failure saying how many were
 * dropped, rather than rendering an unbounded list.
 */
export const MAX_CLIENT_WARNINGS = 21;

const UNREADABLE: ExportWarning = {
  kind: "failure",
  text: UNREADABLE_WARNINGS_TEXT,
};

export function parseExportWarnings(raw: string | null): ExportWarning[] {
  // Every successful export sends the header, so absence means an older
  // server with nothing to report, not a lost message.
  if (raw === null) return [];

  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    return [UNREADABLE];
  }
  if (!Array.isArray(value)) return [UNREADABLE];

  const warnings: ExportWarning[] = [];
  let unreadable = false;
  for (const entry of value) {
    const text = entryText(entry);
    if (text === undefined) {
      unreadable = true;
      continue;
    }
    const { kind } = entry as { kind?: unknown };
    // An unknown kind is treated as the more severe one: a newer server's
    // severity this client does not know must not be shown as routine.
    warnings.push({ kind: kind === "notice" ? "notice" : "failure", text });
  }
  if (unreadable) warnings.push(UNREADABLE);
  if (warnings.length > MAX_CLIENT_WARNINGS) {
    const kept = warnings.slice(0, MAX_CLIENT_WARNINGS - 1);
    const dropped = warnings.length - kept.length;
    kept.push({ kind: "failure", text: `...and ${dropped} more not shown` });
    return kept;
  }
  return warnings;
}

/**
 * The display text for one header entry, or undefined when the client
 * cannot read it. A string `key` decides: the catalog sentence when the
 * catalog knows the key, unreadable otherwise. Without one, `text` must be
 * a string.
 */
function entryText(entry: unknown): string | undefined {
  if (typeof entry !== "object" || entry === null) {
    return undefined;
  }
  const { key, text } = entry as { key?: unknown; text?: unknown };
  if (typeof key === "string") {
    if (!isCatalogKey(key)) return undefined;
    // The fields come from the server unchecked, and the catalog renderer
    // can throw on fields it does not expect. This parser must never
    // throw, so an entry that fails to render is unreadable.
    try {
      return catalogSentence(entry as CatalogMessage);
    } catch {
      return undefined;
    }
  }
  return typeof text === "string" ? text : undefined;
}

/**
 * Drop the header entries the operator already saw before download.
 *
 * `shown` holds the view's `not_carried_notice` and its
 * `machine_state_notices`, which the server builds with the same functions
 * and lists as the header's entries, so an exact match on `kind` and
 * `text` is the whole test. Never match on a text pattern: a header notice
 * that differs from every one shown (the view and the export drifted) has
 * not been seen and must stay in the list.
 */
export function withoutShownNotice(
  warnings: ExportWarning[],
  shown: readonly ExportWarning[],
): ExportWarning[] {
  if (shown.length === 0) return warnings;
  return warnings.filter(
    (w) => !shown.some((s) => w.kind === s.kind && w.text === s.text),
  );
}
