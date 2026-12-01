// The confirmation a `warn` row's change waits on (convergence spec § 9.1):
// the only place the UI sets `acknowledged`. Focus starts on Cancel. The
// dialog is portalled out of the row, but React still bubbles its events
// through the row, so a click or key here must not reach it.

import { useEffect, useId, useRef, type ReactNode } from "react";
import {
  Button,
  Modal,
  ModalBody,
  ModalFooter,
  ModalHeader,
} from "@patternfly/react-core";

export interface WarnConfirmDialogProps {
  title: string;
  body: ReactNode;
  /** The confirming button's text. */
  confirmLabel: string;
  /** Called once, from the confirming button; the dialog is then closed. */
  onConfirm: () => void;
  /** Called on Cancel, Escape or the close button. */
  onCancel: () => void;
  /**
   * Put focus back where it was when the dialog opened, once it closes.
   * A caller that returns focus itself leaves this off.
   */
  restoreFocus?: boolean;
  "data-testid"?: string;
}

export function WarnConfirmDialog({
  title,
  body,
  confirmLabel,
  onConfirm,
  onCancel,
  restoreFocus = false,
  "data-testid": testId = "disposition-confirm",
}: WarnConfirmDialogProps) {
  const generated = useId().replace(/:/g, "");
  const cancelId = `${generated}-cancel`;
  const opener = useRef<Element | null>(
    typeof document === "undefined" ? null : document.activeElement,
  );

  useEffect(() => {
    if (!restoreFocus) return;
    const element = opener.current;
    return () => {
      if (element instanceof HTMLElement && element.isConnected) element.focus();
    };
  }, [restoreFocus]);

  return (
    <span onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
      <Modal
        isOpen
        variant="small"
        onClose={onCancel}
        aria-labelledby={`${generated}-confirm-title`}
        elementToFocus={`#${cancelId}`}
        data-testid={testId}
      >
        <ModalHeader title={title} labelId={`${generated}-confirm-title`} />
        <ModalBody>{body}</ModalBody>
        <ModalFooter>
          <Button variant="primary" isDanger onClick={onConfirm}>
            {confirmLabel}
          </Button>
          <Button id={cancelId} variant="link" onClick={onCancel}>
            Cancel
          </Button>
        </ModalFooter>
      </Modal>
    </span>
  );
}
