import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Alert, AlertGroup, Button } from "@patternfly/react-core";
import { AngleDownIcon, AngleRightIcon } from "@patternfly/react-icons";
import type { AutosaveState } from "../api/types";
import { failureKey } from "../api/autosaveState";
import { useAutosaveState } from "../hooks/useAutosaveState";
import { useLiveAnnouncement, type LiveAnnouncement } from "../hooks/useLiveAnnouncement";

/** The details element the alert's disclosure button controls. */
export const AUTOSAVE_DETAILS_ID = "autosave-failure-details";

/** Said when a save succeeds after a failure. */
export const SAVED_ANNOUNCEMENT = "Changes saved";

type SaveFailure = Extract<AutosaveState, { state: "failed" }>;

/** The alert's one line, which is also its disclosure button. */
export function autosaveFailureTitle(failure: SaveFailure): string {
  return failure.retrying
    ? "Not saved: refine could not write the session file"
    : "Not saved: refine cannot write the session file";
}

const CONNECTION_ADVICE =
  "Export needs a connection to refine: if a connection notice is showing, follow it first.";

function FailureDetails({ failure }: { failure: SaveFailure }) {
  const advice = failure.retrying
    ? "refine tries again on your next change. Until a save succeeds, your latest " +
      "changes are lost when refine stops. If this keeps happening, export before " +
      "you stop refine (Ctrl+Shift+E) and run refine on the exported tarball in a " +
      "directory you can write to."
    : "Your changes still apply, but until refine can write this file they are " +
      "lost when refine stops. Export before you stop refine (Ctrl+Shift+E). To " +
      "have later changes saved, run refine on the exported tarball in a " +
      "directory you can write to.";
  return (
    <p id={AUTOSAVE_DETAILS_ID}>
      Path: <code>{failure.path}</code>. Error: <code>{failure.error}</code>.{" "}
      {advice} {CONNECTION_ADVICE}
    </p>
  );
}

export interface AutosaveAlertState {
  /** The failure on screen, or `null` while saving is not failing. */
  failure: SaveFailure | null;
  /** Whether the failure's details show. */
  expanded: boolean;
  /** Expand or collapse the failure on screen. */
  toggle: () => void;
  /** What the app's status region says (`AutosaveAnnouncer`). */
  announcement: LiveAnnouncement;
}

/**
 * The page alert's state, held by an app component that stays mounted
 * (App, AggregateApp) so a collapse outlives section changes (autosave
 * spec § 2.5, § 3).
 *
 * A failure opens expanded. A collapse is remembered by the failure's key
 * (path, error, `retrying`), so the same failure, even after it clears
 * and returns, renders collapsed; any other failure opens expanded. A
 * reload forgets. Separately, each transition between received states is
 * announced: a failure that starts or changes its key says its title, a
 * recovery says "Changes saved", and nothing else says anything.
 */
export function useAutosaveAlert(): AutosaveAlertState {
  const state = useAutosaveState();
  const failure = state?.state === "failed" ? state : null;
  const key = failureKey(state);
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => new Set());
  const [announcement, announce] = useLiveAnnouncement();

  const previous = useRef<AutosaveState | null>(null);
  useEffect(() => {
    const before = previous.current;
    previous.current = state;
    if (state === before) return;
    const beforeKey = failureKey(before);
    if (failure !== null && key !== beforeKey) {
      announce(autosaveFailureTitle(failure));
    } else if (state?.state === "saved" && beforeKey !== null) {
      announce(SAVED_ANNOUNCEMENT);
    }
  }, [state, failure, key, announce]);

  const toggle = useCallback(() => {
    if (key === null) return;
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  }, [key]);

  return {
    failure,
    expanded: key !== null && !collapsed.has(key),
    toggle,
    announcement,
  };
}

function FailureAlert({
  failure,
  expanded,
  onToggle,
  focusTargetRef,
}: {
  failure: SaveFailure;
  expanded: boolean;
  onToggle: () => void;
  focusTargetRef: React.RefObject<HTMLElement | null>;
}) {
  const buttonRef = useRef<HTMLButtonElement>(null);
  // When the alert goes away with its button focused, focus would fall to
  // the body: send it to the main content instead. A layout cleanup runs
  // before React removes the button, while it still holds focus.
  useLayoutEffect(() => {
    const button = buttonRef.current;
    return () => {
      if (button !== null && document.activeElement === button) {
        focusTargetRef.current?.focus();
      }
    };
  }, [focusTargetRef]);

  return (
    <AlertGroup className="inspectah-autosave-alert-group">
      <Alert
        variant="warning"
        isInline
        component="h2"
        className="inspectah-autosave-alert"
        data-testid="autosave-alert"
        title={
          <Button
            ref={buttonRef}
            variant="plain"
            className="inspectah-autosave-alert__toggle"
            icon={expanded ? <AngleDownIcon /> : <AngleRightIcon />}
            aria-expanded={expanded}
            aria-controls={AUTOSAVE_DETAILS_ID}
            onClick={onToggle}
          >
            {autosaveFailureTitle(failure)}
          </Button>
        }
      >
        {expanded ? <FailureDetails failure={failure} /> : undefined}
      </Alert>
    </AlertGroup>
  );
}

/**
 * The page alert while saving fails: one line that is its own disclosure
 * button, and the path, error and advice when expanded. No close button:
 * it stays while the failure does. The first thing in an app's main
 * content container.
 */
export function AutosaveAlert({
  alert,
  focusTargetRef,
}: {
  alert: AutosaveAlertState;
  /** Takes focus when the alert goes away while its button has it. */
  focusTargetRef: React.RefObject<HTMLElement | null>;
}) {
  if (alert.failure === null) return null;
  return (
    <FailureAlert
      failure={alert.failure}
      expanded={alert.expanded}
      onToggle={alert.toggle}
      focusTargetRef={focusTargetRef}
    />
  );
}

/**
 * The app's visually hidden status region for save announcements, mounted
 * with the app and empty until needed. The child is keyed, so a repeated
 * text is read again.
 */
export function AutosaveAnnouncer({ announcement }: { announcement: LiveAnnouncement }) {
  return (
    <span
      className="inspectah-sr-only"
      role="status"
      aria-live="polite"
      aria-atomic="true"
      data-testid="autosave-announcement"
    >
      <span key={announcement.id}>{announcement.text}</span>
    </span>
  );
}
