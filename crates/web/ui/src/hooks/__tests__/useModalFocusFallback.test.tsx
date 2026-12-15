import { describe, it, expect, vi } from "vitest";
import { useState } from "react";
import { act, render, screen, waitFor } from "@testing-library/react";
import { Button, Modal, ModalBody, ModalHeader } from "@patternfly/react-core";
import { isModalOpen, useModalFocusFallback } from "../useModalFocusFallback";

/** A page with a button that opens a modal, and a removable trigger. */
function Harness({ fallback }: { fallback: () => void }) {
  useModalFocusFallback(fallback);
  const [open, setOpen] = useState(false);
  const [triggerShown, setTriggerShown] = useState(true);
  return (
    <>
      {triggerShown && <button onClick={() => setOpen(true)}>Open</button>}
      <button onClick={() => setTriggerShown(false)}>Remove trigger</button>
      <Modal isOpen={open} onClose={() => setOpen(false)} aria-labelledby="t">
        <ModalHeader title="A dialog" labelId="t" />
        <ModalBody>
          <Button onClick={() => setTriggerShown(false)}>Remove the trigger</Button>
          <Button onClick={() => setOpen(false)}>Done</Button>
        </ModalBody>
      </Modal>
    </>
  );
}

describe("useModalFocusFallback", () => {
  it("leaves PatternFly's return focus alone while the element is still in the page", async () => {
    const fallback = vi.fn();
    render(<Harness fallback={fallback} />);
    const trigger = screen.getByRole("button", { name: "Open" });
    trigger.focus();
    act(() => trigger.click());
    expect(isModalOpen()).toBe(true);
    act(() => screen.getByRole("button", { name: "Done" }).click());
    expect(isModalOpen()).toBe(false);
    await waitFor(() => expect(trigger).toHaveFocus());
    await new Promise((r) => requestAnimationFrame(r));
    expect(fallback).not.toHaveBeenCalled();
  });

  it("calls the fallback when the element focus would return to has left the page", async () => {
    const fallback = vi.fn();
    render(<Harness fallback={fallback} />);
    const trigger = screen.getByRole("button", { name: "Open" });
    trigger.focus();
    act(() => trigger.click());
    act(() => screen.getByRole("button", { name: "Remove the trigger" }).click());
    act(() => screen.getByRole("button", { name: "Done" }).click());
    await waitFor(() => expect(fallback).toHaveBeenCalledTimes(1));
  });

  it("does nothing on unrelated changes to the body", async () => {
    const fallback = vi.fn();
    render(<Harness fallback={fallback} />);
    const div = document.createElement("div");
    act(() => {
      document.body.appendChild(div);
      div.remove();
    });
    await new Promise((r) => requestAnimationFrame(r));
    expect(fallback).not.toHaveBeenCalled();
  });
});
