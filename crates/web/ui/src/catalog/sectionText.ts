// Section and group names, and the sentences that go with them, that the
// refine API sends as keys only (storage mounts spec § 11.4).
//
// A section's key is its id (`storage`, `var_directories`); a group's key
// is `<section id>.<subsection id>` (`storage.fstab`). The server leaves
// the text field out for these, and this module turns the key into text.
// It is React-side only: unlike `en.json`, nothing here is rendered by
// Rust. Existing names the server sends are left to the server; an entry
// here wins over the server's text, so `storage` reads "Mount points" in
// the single-host view though the server still sends "Storage", which the
// fleet view keeps.

import type { ContextSubsection } from "../api/types";

/** Section names, by section id. */
const SECTION_NAMES: Record<string, string> = {
  storage: "Mount points",
  var_directories: "/var directories",
};

/** Group names, by `<section id>.<subsection id>`. */
const SUBSECTION_NAMES: Record<string, string> = {
  "storage.fstab": "fstab entries",
  "storage.mounted": "Mounted at scan time",
  "storage.lvm": "LVM volumes",
  "storage.credentials": "Mount credentials",
};

/** The line above the Mount points groups (spec § 4.2). */
export const STORAGE_INTRO =
  "Read-only: how the scanned host mounted its filesystems, for planning the deployment. Nothing here needs a decision.";

/** The line a group with no rows shows under its heading (spec § 5). */
export const EMPTY_GROUP_TEXT = "No entries recorded in this snapshot.";

/** An empty state's title and body. */
export interface EmptyStateText {
  title: string;
  body: string;
}

/** A section's empty states, by the server's `empty_reason`. */
export type SectionEmptyStates = Partial<Record<string, EmptyStateText>>;

/** No storage section in the snapshot: the same text in both sections. */
const STORAGE_DATA_UNAVAILABLE: EmptyStateText = {
  title: "Storage data unavailable",
  body: "This snapshot has no storage data.",
};

/**
 * Per-section empty states (spec § 5). None claims a probe ran: the
 * snapshot records no per-probe outcome, so each says what the snapshot
 * records.
 */
export const SECTION_EMPTY_STATES: Record<string, SectionEmptyStates> = {
  storage: {
    zero_drift: {
      title: "No mounts recorded",
      body: "This snapshot records no fstab entries, mounted filesystems or LVM volumes.",
    },
    data_unavailable: STORAGE_DATA_UNAVAILABLE,
  },
  var_directories: {
    zero_drift: {
      title: "No /var directories recorded",
      body: "No /var directory records in this snapshot.",
    },
    data_unavailable: STORAGE_DATA_UNAVAILABLE,
  },
};

/** A section's name: this catalog's, else the server's, else the id. */
export function sectionName(id: string, serverText?: string): string {
  return SECTION_NAMES[id] ?? serverText ?? id;
}

/** A group's name: this catalog's, else the server's, else the id. */
export function subsectionName(
  sectionId: string,
  subsection: Pick<ContextSubsection, "id" | "display_name">,
): string {
  return (
    SUBSECTION_NAMES[`${sectionId}.${subsection.id}`] ??
    subsection.display_name ??
    subsection.id
  );
}
