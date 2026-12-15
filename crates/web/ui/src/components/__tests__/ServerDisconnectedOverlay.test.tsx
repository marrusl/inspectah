import { describe, it, expect, vi, afterEach } from "vitest";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {
  RECONNECTED_TEXT,
  ServerDisconnectedOverlay,
} from "../ServerDisconnectedOverlay";

afterEach(() => {
  vi.useRealTimers();
});

describe("ServerDisconnectedOverlay", () => {
  it("shows nothing while connected", () => {
    render(<ServerDisconnectedOverlay connected onCheckNow={() => {}} />);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("opens a dialog named for the lost connection, with no way to close it but a check", async () => {
    const onCheckNow = vi.fn();
    render(<ServerDisconnectedOverlay connected={false} onCheckNow={onCheckNow} />);
    // PatternFly's danger icon adds "Danger alert:" before the title.
    const dialog = screen.getByRole("dialog", {
      name: /Lost connection to inspectah refine$/,
    });
    expect(dialog).toHaveAccessibleDescription(/not answering/);
    expect(screen.queryByRole("button", { name: /close/i })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Check now" }));
    expect(onCheckNow).toHaveBeenCalledTimes(1);
  });

  it("announces the reconnect once the dialog has closed", () => {
    vi.useFakeTimers();
    const { rerender } = render(
      <ServerDisconnectedOverlay connected={false} onCheckNow={() => {}} />,
    );
    rerender(<ServerDisconnectedOverlay connected onCheckNow={() => {}} />);
    expect(screen.queryByRole("dialog")).toBeNull();
    act(() => {
      vi.runOnlyPendingTimers();
    });
    expect(screen.getByTestId("server-connection-status")).toHaveTextContent(
      RECONNECTED_TEXT,
    );
  });

  it("does not announce a reconnect on first render", () => {
    vi.useFakeTimers();
    render(<ServerDisconnectedOverlay connected onCheckNow={() => {}} />);
    act(() => {
      vi.runOnlyPendingTimers();
    });
    expect(screen.getByTestId("server-connection-status")).toHaveTextContent("");
  });
});
