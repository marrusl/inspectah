import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ApiError } from "../../api/types";
import {
  OP_FAILURE_TITLE,
  ORIGIN_REFUSED_TEXT,
  OpFailureAlert,
  opFailureText,
  useOpFailure,
} from "../OpFailureAlert";

describe("opFailureText", () => {
  it("explains the origin refusal instead of repeating its key", () => {
    expect(
      opFailureText(new ApiError(403, { error: "origin not allowed" })),
    ).toBe(ORIGIN_REFUSED_TEXT);
  });

  it("shows any other refusal as the server sent it", () => {
    expect(opFailureText(new ApiError(500, { error: "internal error" }))).toBe(
      "internal error",
    );
    expect(
      opFailureText(new ApiError(400, { error: "invalid op payload: x" })),
    ).toBe("invalid op payload: x");
    expect(opFailureText(new TypeError("Failed to fetch"))).toBe(
      "Failed to fetch",
    );
  });

  it("reports nothing for a no-op or a refusal another message names", () => {
    expect(
      opFailureText(
        new ApiError(422, { error: "nothing to change: package x is excluded" }),
      ),
    ).toBeNull();
    expect(
      opFailureText(
        new ApiError(422, {
          error: "warn_rows_left_unchanged",
          item_ids: [
            { kind: "Package", key: { name: "a", arch: "x86_64" } },
          ],
        } as { error: string }),
      ),
    ).toBeNull();
  });
});

describe("OpFailureAlert", () => {
  it("keeps its live region in the page and shows a dismissible failure", async () => {
    let dismissed = false;
    const { rerender } = render(
      <OpFailureAlert failure={null} onDismiss={() => {}} />,
    );
    const region = screen.getByTestId("op-failure-region");
    expect(region).toHaveAttribute("aria-live", "polite");
    expect(screen.queryByTestId("op-failure")).toBeNull();

    rerender(
      <OpFailureAlert
        failure={{ id: 1, text: "internal error" }}
        onDismiss={() => {
          dismissed = true;
        }}
      />,
    );
    expect(screen.getByTestId("op-failure-region")).toBe(region);
    const alert = screen.getByTestId("op-failure");
    expect(alert).toHaveTextContent(OP_FAILURE_TITLE);
    expect(alert).toHaveTextContent("internal error");
    await userEvent.click(
      screen.getByRole("button", { name: "Dismiss the failure" }),
    );
    expect(dismissed).toBe(true);
  });
});

/**
 * A live region speaks when its content changes. The same failure twice
 * gives the same text, so `useOpFailure` numbers each report and the alert
 * is keyed by it: the second one puts fresh content in the region and is
 * announced again.
 */
describe("a repeated identical failure", () => {
  function Page({ err }: { err: unknown }) {
    const { failure, report, dismiss } = useOpFailure();
    return (
      <>
        <button type="button" onClick={() => report(err)}>
          Fail
        </button>
        <OpFailureAlert failure={failure} onDismiss={dismiss} />
      </>
    );
  }

  it("is announced each time", async () => {
    render(<Page err={new ApiError(500, { error: "internal error" })} />);
    const region = screen.getByTestId("op-failure-region");
    let announced = 0;
    const observer = new MutationObserver((records) => {
      for (const r of records) {
        if (
          Array.from(r.addedNodes).some((n) =>
            (n.textContent ?? "").includes("internal error"),
          )
        ) {
          announced += 1;
        }
      }
    });
    observer.observe(region, { childList: true, subtree: true });
    try {
      for (const expected of [1, 2]) {
        await userEvent.click(screen.getByRole("button", { name: "Fail" }));
        await vi.waitFor(() => expect(announced).toBe(expected));
        expect(region).toHaveTextContent("internal error");
      }
    } finally {
      observer.disconnect();
    }
  });
});
