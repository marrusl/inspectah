import { useSyncExternalStore } from "react";
import type { AutosaveState } from "../api/types";
import { readAutosaveState, subscribeAutosaveState } from "../api/autosaveState";

/**
 * The session file's save state from the last view the page received, or
 * `null` before any (autosave spec § 2.4). Read by the toolbar and by
 * each app's save alert.
 */
export function useAutosaveState(): AutosaveState | null {
  return useSyncExternalStore(subscribeAutosaveState, readAutosaveState);
}
