// The kernel argument value editor (kernel argument rows spec § 7, The
// editor), on the recorded single-host argument rows.

import { describe, it, expect, vi } from "vitest";
import { useState } from "react";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { KernelArgumentEditor } from "../KernelArgumentEditor";
import type { ArgumentValueDto, KernelArgumentDto } from "../../api/types";
import { recordedView } from "../../__tests__/fixtures/recorded";

/** A recorded row of the argument-rows host, `hugepages` typed as `hugepages=8 hugepages=1500`. */
function recordedArgument(name: string): KernelArgumentDto {
  const row = recordedView("kernel-arguments").kernel_arguments.find((r) => r.name === name);
  if (!row) throw new Error(`no recorded ${name} row`);
  return row;
}

const REFUSAL = "Type only hugepages, once or more, as a kernel command line writes it.";
const DISCARD_REFUSAL =
  'Discarding would return hugepages to hugepages=4 hugepages=1500, which cannot be written while the argument is included. Exclude it first, then discard.';

interface HarnessProps {
  selection: ArgumentValueDto;
  pending?: boolean;
  /** What the server answers an edit: true applied, false refused. */
  applies?: boolean;
  discards?: boolean;
  onApply?: (content: string) => void;
  onDiscard?: (hash: string) => void;
}

/**
 * The editor under an owner that keeps the row's refusal, as
 * `MainContent` does: a refused request sets the sentence, an applied one
 * or a dismissal clears it.
 */
function Harness({
  selection,
  pending = false,
  applies = true,
  discards = true,
  onApply = () => {},
  onDiscard = () => {},
}: HarnessProps) {
  const [failure, setFailure] = useState<string | undefined>();
  return (
    <KernelArgumentEditor
      name="hugepages"
      selection={selection}
      pending={pending}
      failure={failure}
      onApply={async (content) => {
        onApply(content);
        setFailure(applies ? undefined : REFUSAL);
        return applies;
      }}
      onDiscard={async (hash) => {
        onDiscard(hash);
        setFailure(discards ? undefined : DISCARD_REFUSAL);
        return discards;
      }}
      onDismiss={() => setFailure(undefined)}
    />
  );
}

const untyped = () => recordedArgument("hugepages").observed;
const typed = () => recordedArgument("hugepages").selected;

describe("KernelArgumentEditor", () => {
  it("names every control by the argument", async () => {
    const user = userEvent.setup();
    const { unmount } = render(<Harness selection={untyped()} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    expect(screen.getByRole("textbox", { name: "New hugepages value" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Apply hugepages value" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Cancel" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Discard typed hugepages value" })).toBeNull();
    unmount();

    render(<Harness selection={typed()} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    expect(screen.getByRole("button", { name: "Discard typed hugepages value" })).toBeTruthy();
  });

  it("opens on the selection's text", async () => {
    const user = userEvent.setup();
    render(<Harness selection={typed()} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" }) as HTMLInputElement;
    expect(field.value).toBe("hugepages=8 hugepages=1500");
    expect(document.activeElement).toBe(field);
  });

  it("applies on Enter, then closes and returns focus", async () => {
    const user = userEvent.setup();
    const onApply = vi.fn();
    render(<Harness selection={untyped()} onApply={onApply} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" });
    await user.clear(field);
    await user.type(field, "hugepages=16{Enter}");
    expect(onApply).toHaveBeenCalledWith("hugepages=16");
    await waitFor(() =>
      expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull(),
    );
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Edit hugepages value" }),
    );
  });

  it("cancels on Escape and returns focus without sending", async () => {
    const user = userEvent.setup();
    const onApply = vi.fn();
    render(<Harness selection={untyped()} onApply={onApply} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    await user.type(screen.getByRole("textbox", { name: "New hugepages value" }), "x{Escape}");
    expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull();
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Edit hugepages value" }),
    );
    expect(onApply).not.toHaveBeenCalled();
  });

  it("cancels on Escape from each of its buttons, reached by Tab", async () => {
    const user = userEvent.setup();
    const onApply = vi.fn();
    render(<Harness selection={typed()} onApply={onApply} />);
    const edit = () => screen.getByRole("button", { name: "Edit hugepages value" });
    for (const [tabs, name] of [
      [1, "Apply hugepages value"],
      [2, "Cancel"],
      [3, "Discard typed hugepages value"],
    ] as const) {
      await user.click(edit());
      await user.tab();
      for (let i = 1; i < tabs; i += 1) await user.tab();
      expect(document.activeElement).toBe(screen.getByRole("button", { name }));
      await user.keyboard("{Escape}");
      expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull();
      expect(document.activeElement).toBe(edit());
    }
    expect(onApply).not.toHaveBeenCalled();
  });

  it("ignores Escape while a request for the row is in flight", async () => {
    const user = userEvent.setup();
    const onDismiss = vi.fn();
    function Pending({ pending }: { pending: boolean }) {
      return (
        <KernelArgumentEditor
          name="hugepages"
          selection={typed()}
          pending={pending}
          onApply={async () => true}
          onDiscard={async () => true}
          onDismiss={onDismiss}
        />
      );
    }
    const { rerender, container } = render(<Pending pending={false} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    rerender(<Pending pending />);
    // A browser drops focus from a disabled control, so the key lands on
    // whatever holds it; send it to the editor itself.
    const editor = container.querySelector(".inspectah-kernel-argument-editor")!;
    fireEvent.keyDown(editor, { key: "Escape" });
    expect(screen.getByRole("textbox", { name: "New hugepages value" })).toBeInTheDocument();
    expect(onDismiss).not.toHaveBeenCalled();
  });

  it("is disabled while a request for the row is in flight", async () => {
    const user = userEvent.setup();
    const { rerender } = render(<Harness selection={typed()} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    rerender(<Harness selection={typed()} pending />);
    for (const control of [
      screen.getByRole("textbox", { name: "New hugepages value" }),
      screen.getByRole("button", { name: "Apply hugepages value" }),
      screen.getByRole("button", { name: "Cancel" }),
      screen.getByRole("button", { name: "Discard typed hugepages value" }),
    ]) {
      expect(control).toBeDisabled();
    }
  });

  it("keeps the draft and the focus on a refusal and announces why", async () => {
    const user = userEvent.setup();
    render(<Harness selection={untyped()} applies={false} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" }) as HTMLInputElement;
    await user.clear(field);
    await user.type(field, "nosmt");
    await user.click(screen.getByRole("button", { name: "Apply hugepages value" }));
    await waitFor(() => expect(field.getAttribute("aria-invalid")).toBe("true"));
    expect(field.value).toBe("nosmt");
    expect(document.activeElement).toBe(field);
    const described = document.getElementById(field.getAttribute("aria-describedby") ?? "");
    expect(described?.textContent).toContain(REFUSAL);
    expect(described?.getAttribute("aria-live")).toBe("polite");
  });

  it("shows a refused discard the same way, the typed value kept", async () => {
    const user = userEvent.setup();
    render(<Harness selection={typed()} discards={false} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    await user.click(screen.getByRole("button", { name: "Discard typed hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" }) as HTMLInputElement;
    await waitFor(() => expect(field.getAttribute("aria-invalid")).toBe("true"));
    expect(field.value).toBe("hugepages=8 hugepages=1500");
    expect(document.activeElement).toBe(field);
    const described = document.getElementById(field.getAttribute("aria-describedby") ?? "");
    expect(described?.textContent).toContain(DISCARD_REFUSAL);
  });

  it("discards the typed value by its hash, then closes and returns focus", async () => {
    const user = userEvent.setup();
    const onDiscard = vi.fn();
    render(<Harness selection={typed()} onDiscard={onDiscard} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    await user.click(screen.getByRole("button", { name: "Discard typed hugepages value" }));
    expect(onDiscard).toHaveBeenCalledWith(typed().hash);
    await waitFor(() =>
      expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull(),
    );
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Edit hugepages value" }),
    );
  });

  it("resets the draft when the selection's hash changes", async () => {
    const user = userEvent.setup();
    const { rerender } = render(<Harness selection={typed()} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" }) as HTMLInputElement;
    await user.clear(field);
    await user.type(field, "hugepages=99");
    rerender(<Harness selection={untyped()} />);
    expect(field.value).toBe("hugepages=4 hugepages=1500");
  });

  it("moves focus once the row's request has settled, not while it disables the controls", async () => {
    const user = userEvent.setup();
    // The owner's guard releases the row after the answer is handled, so
    // the controls are still disabled when the editor learns the outcome.
    function Owner({ applies }: { applies: boolean }) {
      const [pending, setPending] = useState(false);
      const [failure, setFailure] = useState<string | undefined>();
      const send = async () => {
        setPending(true);
        await new Promise((r) => setTimeout(r, 0));
        setFailure(applies ? undefined : REFUSAL);
        setTimeout(() => setPending(false), 5);
        return applies;
      };
      return (
        <KernelArgumentEditor
          name="hugepages"
          selection={untyped()}
          pending={pending}
          failure={failure}
          onApply={send}
          onDiscard={send}
        />
      );
    }
    const { unmount } = render(<Owner applies={false} />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    await user.type(screen.getByRole("textbox", { name: "New hugepages value" }), "{Enter}");
    // jsdom keeps focus on a field that is disabled, where a browser drops
    // it, so the field must be enabled as well as focused.
    await waitFor(() => {
      const field = screen.getByRole("textbox", { name: "New hugepages value" });
      expect(field).toBeEnabled();
      expect(document.activeElement).toBe(field);
    });
    unmount();

    render(<Owner applies />);
    await user.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    await user.type(screen.getByRole("textbox", { name: "New hugepages value" }), "{Enter}");
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole("button", { name: "Edit hugepages value" }),
      ),
    );
  });
});
