/**
 * The page's save state: the session file's state as the last view the
 * client received reports it (autosave spec § 2.4).
 *
 * Every client function that returns a view records it here, so a
 * component that sends a change itself (`applyOp` from a section) is
 * covered without its own wiring, and a failure a change's response
 * reports shows even when the refetch after it fails. Kept in the module,
 * not in React state, so both apps read one value; a reload starts empty.
 *
 * Only a view moves it: a request that fails, is refused, or is held back
 * by `changeGate` records nothing, because the server may well have saved.
 */
import type { AutosaveState } from "./types";

/** What a view carries that this module reads. */
interface ViewSaveState {
  generation: number;
  autosave?: AutosaveState;
}

let current: AutosaveState | null = null;
let currentGeneration = -Infinity;
const listeners = new Set<() => void>();

function sameState(a: AutosaveState | null, b: AutosaveState): boolean {
  if (a === null || a.state !== b.state) return false;
  if (a.state !== "failed" || b.state !== "failed") return true;
  return a.path === b.path && a.error === b.error && a.retrying === b.retrying;
}

/**
 * Record a view's save state. A view with a lower generation than one
 * already recorded is ignored, so a slow response cannot bring back an
 * older state; an equal one replaces it, since the server writes only
 * when the timeline moves. A view with no `autosave` is ignored.
 */
export function recordView(view: ViewSaveState): void {
  if (!view.autosave || view.generation < currentGeneration) return;
  currentGeneration = view.generation;
  if (sameState(current, view.autosave)) return;
  current = view.autosave;
  for (const listener of listeners) listener();
}

/** The recorded state, or `null` before any view arrived. */
export function readAutosaveState(): AutosaveState | null {
  return current;
}

/** Call `listener` whenever the recorded state changes. */
export function subscribeAutosaveState(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Forget the recorded state, as a page load does. For tests. */
export function resetAutosaveState(): void {
  current = null;
  currentGeneration = -Infinity;
}

/**
 * A failure's identity: its path, error text and `retrying`. Two failures
 * with the same key are the same condition; `null` for any other state.
 * The server sends the io error alone, with no temporary file name, so
 * every attempt at one persistent failure has the same key, and a new
 * error on the same file has a new one.
 */
export function failureKey(state: AutosaveState | null): string | null {
  if (state?.state !== "failed") return null;
  return JSON.stringify([state.path, state.error, state.retrying]);
}
