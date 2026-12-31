import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, act } from "@testing-library/react";
import { useState } from "react";
import { useAggregateFocusRecovery } from "../useAggregateFocusRecovery";

// Test harness that exposes generation bumping
function TestHarness({ initialGeneration }: { initialGeneration: number }) {
  const [gen, setGen] = useState(initialGeneration);
  useAggregateFocusRecovery(gen);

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
  let rafCallbacks: FrameRequestCallback[];

  beforeEach(() => {
    rafCallbacks = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation(
      (cb: FrameRequestCallback) => {
        rafCallbacks.push(cb);
        return rafCallbacks.length;
      },
    );
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  function flushRaf() {
    const cbs = [...rafCallbacks];
    rafCallbacks = [];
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
      useAggregateFocusRecovery(gen);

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
    useAggregateFocusRecovery(gen);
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
  });

  it("leaves focus on a control still in the page, such as an editor's button", () => {
    function EditorHarness() {
      const [gen, setGen] = useState(1);
      useAggregateFocusRecovery(gen);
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
      useAggregateFocusRecovery(null);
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
    expect(rafCallbacks).toHaveLength(0);
  });
});
