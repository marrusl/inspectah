import { useCallback, useRef, useState } from "react";
import {
  Alert,
  AlertActionCloseButton,
  AlertGroup,
} from "@patternfly/react-core";
import { ApiError } from "../api/types";
import { NOTHING_TO_CHANGE_PREFIX } from "./repoControl";
import { leftUnchangedRefusal } from "./MainContent";

/** The 403 body `origin_guard` sends for a write from a foreign origin. */
export const ORIGIN_REFUSED_ERROR = "origin not allowed";

/** The page-level failure's title. */
export const OP_FAILURE_TITLE = "Change not applied";

/**
 * What the page says about the origin refusal. The common cause is an SSH
 * forward to a local port other than the one the server printed: the page
 * loads (any loopback port is accepted), but every write is refused.
 */
export const ORIGIN_REFUSED_TEXT =
  "The refine server refuses changes from this page's address. Open the page " +
  "at the address inspectah refine printed. Through an SSH tunnel, forward the " +
  "same local port as the server's, such as ssh -L 8642:localhost:8642.";

/**
 * What the page-level alert says about a failed change, or `null` when
 * the failure is not one to report there: a 422 `nothing to change:`
 * (the view was stale; nothing failed) and a `warn_rows_left_unchanged`
 * refusal (its own message names the rows).
 */
export function opFailureText(err: unknown): string | null {
  if (leftUnchangedRefusal(err) !== null) return null;
  if (err instanceof ApiError) {
    if (err.status === 422 && err.message.startsWith(NOTHING_TO_CHANGE_PREFIX)) {
      return null;
    }
    if (err.status === 403 && err.body?.error === ORIGIN_REFUSED_ERROR) {
      return ORIGIN_REFUSED_TEXT;
    }
  }
  const message = err instanceof Error ? err.message : String(err);
  return message === "" ? "The server gave no reason." : message;
}

export interface OpFailure {
  /** Bumped on every report, so a repeat of the same text is announced. */
  id: number;
  text: string;
}

/**
 * The page's last failed change, held by a component that stays mounted
 * for the session (App, AggregateApp), so a failure that lands while the
 * operator is elsewhere is still shown.
 */
export function useOpFailure(): {
  failure: OpFailure | null;
  report: (err: unknown) => void;
  dismiss: () => void;
} {
  const [failure, setFailure] = useState<OpFailure | null>(null);
  const idRef = useRef(0);
  const report = useCallback((err: unknown) => {
    const text = opFailureText(err);
    if (text === null) return;
    setFailure({ id: ++idRef.current, text });
  }, []);
  const dismiss = useCallback(() => setFailure(null), []);
  return { failure, report, dismiss };
}

/**
 * The page-level alert for a change the server refused or that never
 * reached it. The group is a polite live region that stays in the page,
 * so a failure that lands later is announced; the alert is keyed by the
 * report, so the same failure twice is announced twice.
 */
export function OpFailureAlert({
  failure,
  onDismiss,
}: {
  failure: OpFailure | null;
  onDismiss: () => void;
}) {
  return (
    <AlertGroup isLiveRegion data-testid="op-failure-region">
      {failure && (
        <Alert
          key={failure.id}
          variant="danger"
          isInline
          component="h3"
          title={OP_FAILURE_TITLE}
          data-testid="op-failure"
          actionClose={
            <AlertActionCloseButton
              aria-label="Dismiss the failure"
              onClose={onDismiss}
            />
          }
        >
          {failure.text}
        </Alert>
      )}
    </AlertGroup>
  );
}
