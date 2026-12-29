import { useRef } from "react";
import { act, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { isFocusReturnAwaited, useFocusReturn } from "../useFocusReturn";

/** A group of rows that share one `useFocusReturn`, as Not carried does. */
function Rows({ pending }: { pending: readonly string[] }) {
  const last = useRef("");
  const sent = useFocusReturn(pending.includes(last.current), () =>
    document.getElementById(last.current)?.focus(),
  );
  return (
    <>
      {["a", "b"].map((id) => (
        <button
          key={id}
          id={id}
          onClick={() => {
            last.current = id;
            sent();
          }}
        >
          {id}
        </button>
      ))}
      <button>elsewhere</button>
    </>
  );
}

const button = (name: string) => screen.getByRole("button", { name });

function press(name: string) {
  button(name).focus();
  act(() => button(name).click());
}

/** jsdom keeps a disabled control's focus; a browser drops it. */
function dropFocus() {
  (document.activeElement as HTMLElement).blur();
}

describe("useFocusReturn", () => {
  it("gives focus back once the request settles", () => {
    const { rerender } = render(<Rows pending={[]} />);
    press("a");
    rerender(<Rows pending={["a"]} />);
    dropFocus();
    expect(isFocusReturnAwaited()).toBe(true);
    rerender(<Rows pending={[]} />);
    expect(button("a")).toHaveFocus();
    expect(isFocusReturnAwaited()).toBe(false);
  });

  it("does not once another element took focus, even one that let it go", () => {
    const { rerender } = render(<Rows pending={[]} />);
    press("a");
    rerender(<Rows pending={["a"]} />);
    button("elsewhere").focus();
    dropFocus();
    expect(isFocusReturnAwaited()).toBe(false);
    rerender(<Rows pending={[]} />);
    expect(document.body).toHaveFocus();
  });

  it("follows the row changed last while an earlier row's request runs", () => {
    const { rerender } = render(<Rows pending={[]} />);
    press("a");
    rerender(<Rows pending={["a"]} />);
    press("b");
    rerender(<Rows pending={["a", "b"]} />);
    dropFocus();
    rerender(<Rows pending={["b"]} />);
    expect(document.body).toHaveFocus();
    rerender(<Rows pending={[]} />);
    expect(button("b")).toHaveFocus();
  });

  it("waits for nothing once its control has left the page", () => {
    const { rerender, unmount } = render(<Rows pending={[]} />);
    press("a");
    rerender(<Rows pending={["a"]} />);
    unmount();
    expect(isFocusReturnAwaited()).toBe(false);
  });
});
