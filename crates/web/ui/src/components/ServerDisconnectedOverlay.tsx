import { useEffect, useRef } from "react";
import {
  Button,
  Modal,
  ModalBody,
  ModalFooter,
  ModalHeader,
} from "@patternfly/react-core";
import { useLiveAnnouncement } from "../hooks/useLiveAnnouncement";
import { HEALTH_POLL_INTERVAL_MS } from "../hooks/useServerConnection";

/** Said once the server answers again and the dialog has closed. */
export const RECONNECTED_TEXT = "Reconnected to inspectah refine.";

export interface ServerDisconnectedOverlayProps {
  /** From `useServerConnection`. */
  connected: boolean;
  onCheckNow: () => void;
}

/**
 * While the refine server does not answer, a dialog covers the page: every
 * change would fail, so nothing behind it is offered. It has no close
 * button and Escape leaves it open; it closes when a poll is answered, and
 * the focus goes back where it was (PatternFly's focus trap returns it).
 *
 * Opening the dialog moves focus into it, so screen readers read its name
 * and description. The reconnect is announced in a live region, one task
 * after the dialog closes: while it is open PatternFly hides everything
 * else from screen readers, the region included, and a change made in the
 * same render as the close could land while the region is still hidden.
 */
export function ServerDisconnectedOverlay({
  connected,
  onCheckNow,
}: ServerDisconnectedOverlayProps) {
  const [announcement, announce] = useLiveAnnouncement();
  const wasConnected = useRef(connected);

  useEffect(() => {
    const was = wasConnected.current;
    wasConnected.current = connected;
    if (!connected || was) return;
    const timer = setTimeout(() => announce(RECONNECTED_TEXT), 0);
    return () => clearTimeout(timer);
  }, [connected, announce]);

  return (
    <>
      <Modal
        isOpen={!connected}
        variant="small"
        aria-labelledby="server-disconnected-title"
        aria-describedby="server-disconnected-body"
        data-testid="server-disconnected"
      >
        <ModalHeader
          title="Lost connection to inspectah refine"
          titleIconVariant="danger"
          labelId="server-disconnected-title"
        />
        <ModalBody id="server-disconnected-body">
          The refine server is not answering. It may have been stopped, or
          the machine it runs on may be asleep. Changes cannot be saved
          until it answers. This page checks again every{" "}
          {HEALTH_POLL_INTERVAL_MS / 1000} seconds and closes this message
          when it does.
        </ModalBody>
        <ModalFooter>
          <Button variant="primary" onClick={onCheckNow}>
            Check now
          </Button>
        </ModalFooter>
      </Modal>
      <span
        className="inspectah-sr-only"
        role="status"
        aria-live="polite"
        aria-atomic="true"
        data-testid="server-connection-status"
      >
        <span key={announcement.id}>{announcement.text}</span>
      </span>
    </>
  );
}
