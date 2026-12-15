/**
 * The one guard on every request that is not a GET. While the refine
 * server does not answer, or after it answers again but before the page is
 * reloaded, the page sends none of them: each is refused here, before it
 * leaves the browser, with a `ChangesPausedError` that the caller's own
 * failure handling shows, as it would a server refusal.
 *
 * A module-level switch rather than per-control state, because the
 * requests start in many places (the mutation queues, direct-request
 * controls, uploads, export), and a control that forgot to check a flag
 * would still send. App sets it from `useServerConnection`.
 */

let pausedReason: string | null = null;

/** A request the page did not send because changes are paused. */
export class ChangesPausedError extends Error {
  constructor(reason: string) {
    super(reason);
    this.name = "ChangesPausedError";
  }
}

/** Pause every request that is not a GET, saying why; `null` resumes. */
export function pauseChanges(reason: string | null): void {
  pausedReason = reason;
}

/**
 * `fetch` for a request that is not a GET. While changes are paused it
 * rejects with `ChangesPausedError` and sends nothing.
 */
export function sendChange(input: string, init: RequestInit): Promise<Response> {
  if (pausedReason !== null) {
    return Promise.reject(new ChangesPausedError(pausedReason));
  }
  return fetch(input, init);
}
