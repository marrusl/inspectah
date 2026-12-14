import { useEffect, useId, useRef, useState } from "react";
import {
  Button,
  HelperText,
  HelperTextItem,
  TextInput,
} from "@patternfly/react-core";
import type { ArgumentValueDto } from "../api/types";

/**
 * The editor for one kernel argument row's value (kernel argument rows
 * spec § 7, The editor), used on a single host and in a fleet. It sends
 * nothing itself: the owning view sends `EditVariant` and
 * `DiscardVariant` through its guarded request, keeps the row's refusal
 * and passes it back as `failure`.
 */
export interface KernelArgumentEditorProps {
  /** The row's argument name, which names every control. */
  name: string;
  /** The row's selected value: the field opens on its text. */
  selection: ArgumentValueDto;
  /** A request for the row is in flight. */
  pending: boolean;
  /** The catalog sentence of the row's last refused edit or discard. */
  failure?: string;
  /**
   * Send the typed `content` as an edit. Resolves true when the server
   * applied it, false when it refused it.
   */
  onApply: (content: string) => Promise<boolean>;
  /**
   * Discard the typed value named by `hash`. Resolves true when the
   * server applied it, false when it refused it.
   */
  onDiscard: (hash: string) => Promise<boolean>;
  /** The operator closed the editor: a shown refusal is acknowledged. */
  onDismiss?: () => void;
}

export function KernelArgumentEditor({
  name,
  selection,
  pending,
  failure,
  onApply,
  onDiscard,
  onDismiss,
}: KernelArgumentEditorProps) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState(selection.text);
  const openButton = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  // Whether the editor has been open, so closing it returns focus to the
  // button, and the first render does not take focus.
  const wasOpen = useRef(false);
  const failureId = useId();

  // The draft follows the selection: after an applied edit, a discard,
  // an undo, a redo or a reset, it is the new selection's text.
  useEffect(() => {
    setDraft(selection.text);
  }, [selection.hash, selection.text]);

  useEffect(() => {
    if (open) {
      field.current?.focus();
    } else if (wasOpen.current) {
      openButton.current?.focus();
    }
    wasOpen.current = open;
  }, [open]);

  const close = () => {
    setOpen(false);
    onDismiss?.();
  };

  const settle = (applied: boolean) => {
    if (applied) {
      setOpen(false);
    } else {
      // A refusal keeps the draft and the focus in the field.
      field.current?.focus();
    }
  };

  const apply = () => {
    if (pending) return;
    void onApply(draft).then(settle);
  };

  const discard = () => {
    if (pending) return;
    void onDiscard(selection.hash).then(settle);
  };

  if (!open) {
    return (
      <Button
        ref={openButton}
        variant="link"
        isInline
        aria-label={`Edit ${name} value`}
        isDisabled={pending}
        onClick={() => {
          setDraft(selection.text);
          setOpen(true);
        }}
      >
        Edit
      </Button>
    );
  }

  return (
    <div className="inspectah-kernel-argument-editor">
      <TextInput
        ref={field}
        aria-label={`New ${name} value`}
        value={draft}
        onChange={(_event, value) => setDraft(value)}
        isDisabled={pending}
        validated={failure ? "error" : "default"}
        aria-invalid={failure ? true : undefined}
        aria-describedby={failureId}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            apply();
          } else if (event.key === "Escape") {
            event.preventDefault();
            close();
          }
        }}
      />
      <HelperText id={failureId} isLiveRegion>
        {failure && <HelperTextItem variant="error">{failure}</HelperTextItem>}
      </HelperText>
      <div className="inspectah-kernel-argument-editor__actions">
        <Button
          variant="primary"
          size="sm"
          aria-label={`Apply ${name} value`}
          isDisabled={pending}
          onClick={apply}
        >
          Apply
        </Button>
        <Button variant="link" size="sm" isDisabled={pending} onClick={close}>
          Cancel
        </Button>
        {selection.typed && (
          <Button
            variant="link"
            size="sm"
            aria-label={`Discard typed ${name} value`}
            isDisabled={pending}
            onClick={discard}
          >
            Discard typed value
          </Button>
        )}
      </div>
    </div>
  );
}
