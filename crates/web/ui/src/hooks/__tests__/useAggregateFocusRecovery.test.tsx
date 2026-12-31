import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, act } from "@testing-library/react";
import { useRef, useState } from "react";
import { useAggregateFocusRecovery } from "../useAggregateFocusRecovery";
import { useFocusReturn } from "../useFocusReturn";

const focusSection = vi.fn();

// Test harness that exposes generation bumping
function TestHarness({ initialGeneration }: { initialGeneration: number }) {
  const [gen, setGen] = useState(initialGeneration);
  useAggregateFocusRecovery(gen, focusSection);

  return (
    <div>
      <div data-item-id="item-a" tabIndex={0} data-testid="item-a">
        Item A
      </div>
      <div data-item-id="item-b" tabIndex={0} data-testid="item-b">
        Item B
      </div>
      <button data-testid="bump" onClick={() => setGen((g) => g + 1)}>
        Bump
      </button>
    </div>
  );
}

describe("useAggregateFocusRecovery", () => {
  let rafCallbacks: Map<number, FrameRequestCallback>;

  beforeEach(() => {
    rafCallbacks = new Map();
    let lastFrame = 0;
    focusSection.mockClear();
    vi.spyOn(window, "requestAnimationFrame").mockImplementation(
      (cb: FrameRequestCallback) => {
        rafCallbacks.set(++lastFrame, cb);
        return lastFrame;
      },
    );
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((frame) => {
      rafCallbacks.delete(frame);
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  function flushRaf() {
    const cbs = [...rafCallbacks.values()];
    rafCallbacks.clear();
    cbs.forEach((cb) => cb(0));
  }

  it("restores focus to previously focused item after generation bump", () => {
    const { getByTestId } = render(<TestHarness initialGeneration={1} />);

    const itemA = getByTestId("item-a");
    act(() => {
      itemA.focus();
    });
    expect(document.activeElement).toBe(itemA);

    // Bump generation
    act(() => {
      getByTestId("bump").click();
    });
    act(() => {
      flushRaf();
    });

    expect(document.activeElement).toBe(itemA);
  });

  it("falls back to first item when focused item is removed", () => {
    // Render with a removable item
    function RemovableHarness() {
      const [gen, setGen] = useState(1);
      const [showC, setShowC] = useState(true);
      useAggregateFocusRecovery(gen, focusSection);

      return (
        <div>
          <div data-item-id="item-a" tabIndex={0} data-testid="item-a">
            Item A
          </div>
          {showC && (
            <div data-item-id="item-c" tabIndex={0} data-testid="item-c">
              Item C
            </div>
          )}
          <button
            data-testid="remove-and-bump"
            onClick={() => {
              setShowC(false);
              setGen((g) => g + 1);
            }}
          >
            Remove & Bump
          </button>
        </div>
      );
    }

    const { getByTestId, queryByTestId } = render(<RemovableHarness />);

    const itemC = getByTestId("item-c");
    act(() => {
      itemC.focus();
    });
    expect(document.activeElement).toBe(itemC);

    // Remove item-c and bump generation
    act(() => {
      getByTestId("remove-and-bump").click();
    });
    expect(queryByTestId("item-c")).toBeNull();

    act(() => {
      flushRaf();
    });

    // Should fall back to item-a (the first remaining item)
    expect(document.activeElement).toBe(getByTestId("item-a"));
  });

  /** A list with rows `ids`, a switch in each, and `current` its tab stop. */
  function ListHarness({ gen, ids, current }: { gen: number; ids: string[]; current: string }) {
    useAggregateFocusRecovery(gen, focusSection);
    return (
      <>
        <div data-item-id="other" tabIndex={0} />
        <ul data-fleet-list="plain">
          {ids.map((id) => (
            <li key={id} data-item-id={id} data-testid={id} tabIndex={id === current ? 0 : -1}>
              <input type="checkbox" data-testid={`${id}-switch`} />
            </li>
          ))}
        </ul>
      </>
    );
  }

  it("gives the focus back to the control that lost it", () => {
    const { getByTestId, rerender } = render(<ListHarness gen={1} ids={["a", "b"]} current="b" />);
    const control = getByTestId("b-switch");
    act(() => {
      control.focus();
      control.blur();
    });
    rerender(<ListHarness gen={2} ids={["a", "b"]} current="b" />);
    act(flushRaf);
    expect(control).toHaveFocus();
  });

  it("goes to the current row of the list when the item is gone", () => {
    const { getByTestId, rerender } = render(
      <ListHarness gen={1} ids={["a", "b", "c"]} current="b" />,
    );
    act(() => getByTestId("b").focus());
    rerender(<ListHarness gen={2} ids={["a", "c"]} current="c" />);
    act(flushRaf);
    expect(getByTestId("c")).toHaveFocus();
    expect(focusSection).not.toHaveBeenCalled();
  });

  describe("while a control waits to take its focus back", () => {
    function Waiter({ pending, disabled }: { pending: boolean; disabled: boolean }) {
      const button = useRef<HTMLButtonElement>(null);
      const sent = useFocusReturn(pending, () => button.current?.focus());
      return (
        <button ref={button} disabled={disabled} onClick={sent}>
          Exclude all
        </button>
      );
    }
    interface WaitingProps {
      gen: number;
      pending: boolean;
      row?: boolean;
      control?: "enabled" | "disabled" | "removed";
    }
    function WaitingHarness({ gen, pending, row = true, control = "enabled" }: WaitingProps) {
      useAggregateFocusRecovery(gen, focusSection);
      return (
        <>
          {row && <div data-item-id="a" data-testid="a" tabIndex={0} />}
          {control !== "removed" && (
            <Waiter pending={pending} disabled={control === "disabled"} />
          )}
        </>
      );
    }

    /** A refresh, with or without the row, that comes before the request settles. */
    function refresh(row: boolean) {
      const view = render(<WaitingHarness gen={1} pending={false} />);
      const button = view.getByRole("button");
      act(() => {
        view.getByTestId("a").focus();
        button.focus();
        button.click();
      });
      view.rerender(<WaitingHarness gen={1} pending />);
      act(() => button.blur());
      view.rerender(<WaitingHarness gen={2} pending row={row} />);
      return { ...view, button };
    }

    /** `refresh`, and a frame in which recovery finds the control waiting. */
    function refreshWhileWaiting(row: boolean) {
      const view = refresh(row);
      act(flushRaf);
      expect(document.body).toHaveFocus();
      expect(focusSection).not.toHaveBeenCalled();
      return view;
    }

    it.each([
      ["a row still shows", true],
      ["no row is left", false],
    ])("leaves the lost focus to it when %s", (_name, row) => {
      const { button, rerender } = refreshWhileWaiting(row);
      rerender(<WaitingHarness gen={2} pending={false} row={row} />);
      expect(button).toHaveFocus();
      act(flushRaf);
      expect(button).toHaveFocus();
      expect(focusSection).not.toHaveBeenCalled();
    });

    it.each(["removed", "disabled"] as const)(
      "recovers without another refresh when the control ends up %s",
      (control) => {
        const { getByTestId, rerender } = refreshWhileWaiting(true);
        rerender(<WaitingHarness gen={2} pending={false} control={control} />);
        expect(document.body).toHaveFocus();
        act(flushRaf);
        expect(getByTestId("a")).toHaveFocus();
      },
    );

    describe.each([
      ["before the first frame", refresh],
      ["in a later frame", refreshWhileWaiting],
    ])("and another control takes the focus %s", (_when, start) => {
      it.each([
        ["let go", true, (el: HTMLElement) => el.blur()],
        ["let go with no row left", false, (el: HTMLElement) => el.blur()],
        ["removed", true, (el: HTMLElement) => el.remove()],
      ])("leaves the focus on the body once that control is %s", (_name, row, end) => {
        const { rerender } = start(row);
        const other = document.body.appendChild(document.createElement("button"));
        act(() => {
          other.focus();
          end(other);
        });
        other.remove();
        act(flushRaf);
        rerender(<WaitingHarness gen={2} pending={false} row={row} />);
        act(flushRaf);
        expect(document.body).toHaveFocus();
        expect(focusSection).not.toHaveBeenCalled();
      });
    });

    it("stops listening for focus once another control's focus cancels it", () => {
      const added = vi.spyOn(document, "addEventListener");
      const removed = vi.spyOn(document, "removeEventListener");
      const { container } = refreshWhileWaiting(true);
      const listeners = added.mock.calls.filter(([type]) => type === "focusin");
      const [, listener] = listeners[listeners.length - 1];
      expect(removed).not.toHaveBeenCalledWith("focusin", listener);
      const other = container.appendChild(document.createElement("button"));
      act(() => other.focus());
      expect(removed).toHaveBeenCalledWith("focusin", listener);
      expect(rafCallbacks.size).toBe(0);
    });

    it("focuses the section when the control is removed and no row is left", () => {
      const { rerender } = refreshWhileWaiting(false);
      rerender(<WaitingHarness gen={2} pending={false} row={false} control="removed" />);
      act(flushRaf);
      expect(focusSection).toHaveBeenCalledOnce();
    });
  });

  it("leaves focus on a control still in the page, such as an editor's button", () => {
    function EditorHarness() {
      const [gen, setGen] = useState(1);
      useAggregateFocusRecovery(gen, focusSection);
      return (
        <div>
          <div data-item-id="item-a" tabIndex={0} data-testid="item-a">
            Item A
          </div>
          <button data-testid="edit" onClick={() => setGen((g) => g + 1)}>
            Edit
          </button>
        </div>
      );
    }
    const { getByTestId } = render(<EditorHarness />);
    act(() => {
      getByTestId("item-a").focus();
    });
    const edit = getByTestId("edit");
    act(() => {
      edit.focus();
      edit.click();
    });
    act(() => {
      flushRaf();
    });
    expect(document.activeElement).toBe(edit);
  });

  it("does nothing when generation is null", () => {
    function NullGenHarness() {
      useAggregateFocusRecovery(null, focusSection);
      return (
        <div data-item-id="item-a" tabIndex={0} data-testid="item-a">
          Item A
        </div>
      );
    }

    const { getByTestId } = render(<NullGenHarness />);
    const itemA = getByTestId("item-a");
    act(() => {
      itemA.focus();
    });

    // No rAF should have been queued for null generation
    expect(rafCallbacks.size).toBe(0);
  });
});
