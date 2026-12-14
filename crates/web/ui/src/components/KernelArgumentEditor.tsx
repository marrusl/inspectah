import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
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
   * The draft of the row's edit or discard that is in flight, was
   * refused, or was never sent, kept by the owner. An editor that mounts while it is set,
   * after a section switch, opens on it. The owner keeps none once the
   * row's request is applied.
   */
  keptDraft?: string;
  /**
   * Send the typed `content` as an edit. Resolves true when the server
   * applied it, false when it refused it or it was never sent.
   */
  onApply: (content: string) => Promise<boolean>;
  /**
   * Discard the typed value named by `hash`, with `draft` in the field.
   * Resolves true when the server applied it, false when it refused it
   * or it was never sent.
   */
  onDiscard: (hash: string, draft: string) => Promise<boolean>;
  /** The operator closed the editor: a shown refusal is acknowledged. */
  onDismiss?: () => void;
}

export function KernelArgumentEditor({
  name,
  selection,
  pending,
  failure,
  keptDraft,
  onApply,
  onDiscard,
  onDismiss,
}: KernelArgumentEditorProps) {
  const [open, setOpen] = useState(keptDraft !== undefined);
  const [draft, setDraft] = useState(keptDraft ?? selection.text);
  const openButton = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  // Where focus goes next. It moves only once the row's request has
  // settled: a disabled control cannot take it, and the owner's guard
  // releases the row after the answer is handled.
  const [focusTarget, setFocusTarget] = useState<"field" | "button" | null>(null);
  const failureId = useId();

  // The draft follows the selection: after an applied edit, a discard,
  // an undo, a redo or a reset, it is the new selection's text. Only a
  // change does that, so a kept draft survives the mount.
  const shownSelection = useRef(selection);
  useEffect(() => {
    const shown = shownSelection.current;
    if (shown.hash === selection.hash && shown.text === selection.text) return;
    shownSelection.current = selection;
    setDraft(selection.text);
  }, [selection]);

  // An editor that mounted on a request still in flight, after a section
  // switch or a collapse, did not send it, so no answer reaches `settle`.
  // It learns the outcome when the row is released, from the draft the
  // owner still keeps: one kept, with or without a refusal, means the
  // request was refused or never sent and the editor stays open on it;
  // none kept means it was applied and the editor closes. Focus stays
  // where the operator has it.
  const adoptedRequest = useRef(pending && keptDraft !== undefined);
  useEffect(() => {
    if (!adoptedRequest.current || pending) return;
    adoptedRequest.current = false;
    if (keptDraft === undefined) setOpen(false);
  }, [pending, keptDraft]);

  useEffect(() => {
    if (focusTarget === null || pending) return;
    const target = focusTarget === "field" ? field.current : openButton.current;
    if (!target) return;
    target.focus();
    setFocusTarget(null);
  }, [focusTarget, pending, open]);

  const close = () => {
    setOpen(false);
    setFocusTarget("button");
    onDismiss?.();
  };

  const settle = (applied: boolean) => {
    if (applied) {
      setOpen(false);
      setFocusTarget("button");
    } else {
      // A refusal keeps the draft and the focus in the field.
      setFocusTarget("field");
    }
  };

  const apply = () => {
    if (pending) return;
    void onApply(draft).then(settle);
  };

  const discard = () => {
    if (pending) return;
    void onDiscard(selection.hash, draft).then(settle);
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
          setFocusTarget("field");
        }}
      >
        Edit
      </Button>
    );
  }

  // Escape cancels from any control in the editor, not only the field.
  // While the row's request is in flight nothing closes: the request
  // cannot be called back, and its answer belongs in this editor.
  const onEditorKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Escape" || pending) return;
    event.preventDefault();
    close();
  };

  return (
    // Keys reach this element from its own controls; it takes no focus.
    <div className="inspectah-kernel-argument-editor" onKeyDown={onEditorKeyDown}>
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
