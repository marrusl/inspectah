import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  Banner,
  Button,
  Flex,
  FlexItem,
  Modal,
  ModalBody,
  ModalFooter,
  ModalHeader,
} from "@patternfly/react-core";
import { useLiveAnnouncement } from "../hooks/useLiveAnnouncement";
import { useModalStacking } from "../hooks/useModalStacking";
import {
  HEALTH_POLL_INTERVAL_MS,
  type ConnectionStatus,
  type ServerConnection,
} from "../hooks/useServerConnection";

export const LOST_TITLE = "Lost connection to inspectah refine";
export const RESTORED_TITLE = "Connection restored";
/** Said, and shown, once the server answers again after an outage. */
export const RESTORED_TEXT = "Connection restored. Reload to continue.";
/** Said when a check the operator asked for gets no answer. */
export const NO_ANSWER_TEXT = "Still no answer from the refine server.";

/**
 * Why changes are paused, as a refused change reports it (`changeGate`),
 * or `null` while they are not.
 */
export function changesPausedReason(status: ConnectionStatus): string | null {
  switch (status) {
    case "connected":
      return null;
    case "disconnected":
      return "Changes are paused while the refine server is not answering.";
    case "restored":
      return "Changes are paused until the page is reloaded. Reload to continue.";
  }
}

/** The dialog's Check now / Reload button, which takes focus when it opens. */
const DIALOG_ACTION_ID = "server-connection-action";

const BannerContext = createContext<React.ReactNode>(null);

/** The connection banner, for the page to show at its top; `null` while connected. */
export function useConnectionBanner(): React.ReactNode {
  return useContext(BannerContext);
}

export interface ServerConnectionNoticeProps {
  connection: Omit<ServerConnection, "checkNow"> & { checkNow: () => void };
  /** Reloads the page. The URL keeps the section's hash, so it opens again. */
  onReload: () => void;
  children: React.ReactNode;
}

/**
 * What the page shows while the refine server is not answering, and after
 * it answers again.
 *
 * An outage opens a dialog. Close and Escape turn it into a warning banner
 * at the top of the page, so the loaded findings stay readable, and the
 * dismissal holds until the outage ends; the next outage opens the dialog
 * again. Escape is taken before anything else sees it, so a dialog the
 * outage opened over stays open. Changes are paused throughout
 * (`changeGate`), which the dialog and the banner say.
 *
 * When the server answers again the page is not rebuilt in place: it may
 * be a restarted server with another scan. The dialog, or the banner,
 * says `RESTORED_TEXT` and offers Reload, and changes stay paused until
 * the operator reloads. The action button keeps its element when Check now
 * becomes Reload, so focus stays on it.
 *
 * Opened over another dialog, it is the one dialog screen readers reach;
 * dismissed, it gives that dialog back, focus included, and the page stays
 * hidden until that dialog closes too (`useModalStacking`).
 *
 * Each of the dialog and the banner has its own polite status region: while
 * the dialog is open PatternFly hides the rest of the page from screen
 * readers, the banner included. A failed Check now and the restore are
 * announced in whichever is showing; failed automatic checks are not.
 */
export function ServerConnectionNotice({
  connection,
  onReload,
  children,
}: ServerConnectionNoticeProps) {
  const { status, outage, checkingNow, failedManualChecks, checkNow } = connection;
  const [dismissedOutage, setDismissedOutage] = useState<number | null>(null);
  const showing = status !== "connected";
  const dialogOpen = showing && dismissedOutage !== outage;
  const dismiss = useCallback(() => setDismissedOutage(outage), [outage]);

  // An announcement is said in the region that was showing when it was
  // made, and only there, so closing the dialog does not repeat it.
  const [announcement, announce] = useLiveAnnouncement();
  const [announcedIn, setAnnouncedIn] = useState<"dialog" | "banner">("dialog");
  const say = useCallback(
    (text: string) => {
      setAnnouncedIn(dialogOpen ? "dialog" : "banner");
      announce(text);
    },
    [dialogOpen, announce],
  );
  const previous = useRef({ status, failedManualChecks });
  useEffect(() => {
    const was = previous.current;
    previous.current = { status, failedManualChecks };
    if (status === "restored" && was.status !== "restored") {
      say(RESTORED_TEXT);
    } else if (failedManualChecks > was.failedManualChecks && status === "disconnected") {
      say(NO_ANSWER_TEXT);
    }
  }, [status, failedManualChecks, say]);

  // This dialog can open over another one, such as Export or Upload RPMs,
  // which PatternFly's Modal does not handle on its own.
  useModalStacking();

  // Escape while the dialog is open dismisses it and nothing else: taken
  // on the window in the capture phase, before PatternFly's listeners and
  // the focus trap's, so a dialog underneath does not close with it and
  // the trap is never released with this dialog still showing.
  useEffect(() => {
    if (!dialogOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      event.preventDefault();
      dismiss();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [dialogOpen, dismiss]);

  const restored = status === "restored";
  const action = (place: "dialog" | "banner") => {
    // In the banner an inline link, which PatternFly draws in the banner's
    // own text colour; a regular button's colours fail contrast on it.
    const look =
      place === "dialog"
        ? { id: DIALOG_ACTION_ID, variant: "primary" as const }
        : { variant: "link" as const, isInline: true };
    return restored ? (
      <Button key="action" {...look} onClick={onReload}>
        Reload
      </Button>
    ) : (
      <Button
        key="action"
        {...look}
        isLoading={place === "dialog" && checkingNow}
        isAriaDisabled={checkingNow}
        onClick={checkNow}
      >
        {checkingNow ? "Checking…" : "Check now"}
      </Button>
    );
  };
  const region = (place: "dialog" | "banner") => (
    <span
      className="inspectah-sr-only"
      role="status"
      aria-live="polite"
      aria-atomic="true"
      data-testid={`server-connection-status-${place}`}
    >
      {announcedIn === place && <span key={announcement.id}>{announcement.text}</span>}
    </span>
  );

  const banner = showing ? (
    <Banner
      status={restored ? "info" : "warning"}
      screenReaderText={restored ? "Info:" : "Warning:"}
      data-testid="server-connection-banner"
    >
      <Flex
        spaceItems={{ default: "spaceItemsMd" }}
        alignItems={{ default: "alignItemsCenter" }}
        flexWrap={{ default: "wrap" }}
      >
        <FlexItem>
          {restored ? (
            <>
              <strong>{RESTORED_TEXT}</strong> Changes stay paused until the page reloads.
            </>
          ) : (
            <>
              <strong>{LOST_TITLE}.</strong> Changes are paused until it answers; what is
              loaded stays readable.
            </>
          )}
        </FlexItem>
        <FlexItem>{action("banner")}</FlexItem>
      </Flex>
      {region("banner")}
    </Banner>
  ) : null;

  return (
    <BannerContext.Provider value={banner}>
      {children}
      <Modal
        isOpen={dialogOpen}
        variant="small"
        onClose={dismiss}
        aria-labelledby="server-connection-title"
        aria-describedby="server-connection-body"
        elementToFocus={`#${DIALOG_ACTION_ID}`}
        data-testid="server-disconnected"
      >
        <ModalHeader
          title={restored ? RESTORED_TITLE : LOST_TITLE}
          titleIconVariant={restored ? "info" : "warning"}
          labelId="server-connection-title"
        />
        <ModalBody id="server-connection-body">
          {restored ? (
            <>
              {RESTORED_TEXT} The server may have been restarted, possibly with
              another scan, so changes stay paused until this page reloads. The
              section you are on opens again.
            </>
          ) : (
            <>
              The refine server is not answering. It may have been stopped, or
              the machine it runs on may be asleep. Changes are paused until it
              answers. This page checks again every{" "}
              {HEALTH_POLL_INTERVAL_MS / 1000} seconds. Close this message to
              keep reading what is loaded.
            </>
          )}
        </ModalBody>
        <ModalFooter>
          {action("dialog")}
          {region("dialog")}
        </ModalFooter>
      </Modal>
    </BannerContext.Provider>
  );
}
