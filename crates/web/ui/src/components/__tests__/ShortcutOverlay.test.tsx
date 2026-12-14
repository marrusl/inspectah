import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ShortcutOverlay } from "../ShortcutOverlay";

describe("ShortcutOverlay", () => {
  it("renders nothing when closed", () => {
    const { container } = render(
      <ShortcutOverlay isOpen={false} onClose={vi.fn()} />,
    );

    expect(container.innerHTML).toBe("");
  });

  it("renders modal with shortcut groups when open", () => {
    render(<ShortcutOverlay isOpen={true} onClose={vi.fn()} />);

    expect(screen.getByTestId("shortcut-overlay")).toBeInTheDocument();
    expect(screen.getByText("Keyboard Shortcuts")).toBeInTheDocument();
  });

  it("renders all three shortcut groups", () => {
    render(<ShortcutOverlay isOpen={true} onClose={vi.fn()} />);

    expect(screen.getByTestId("shortcuts-navigation")).toBeInTheDocument();
    expect(screen.getByTestId("shortcuts-actions")).toBeInTheDocument();
    expect(screen.getByTestId("shortcuts-global")).toBeInTheDocument();
  });

  it("shows navigation shortcuts", () => {
    render(<ShortcutOverlay isOpen={true} onClose={vi.fn()} />);

    expect(screen.getByText("Next item")).toBeInTheDocument();
    expect(screen.getByText("Previous item")).toBeInTheDocument();
    expect(screen.getByText("First item")).toBeInTheDocument();
    expect(screen.getByText("Last item")).toBeInTheDocument();
  });

  it("lists 1-7 for the single-host sidebar groups", () => {
    render(<ShortcutOverlay isOpen={true} onClose={vi.fn()} />);

    const nav = screen.getByTestId("shortcuts-navigation");
    expect(nav).toHaveTextContent("1-7");
    expect(nav).toHaveTextContent("Jump to sidebar group by position");
    expect(nav).not.toHaveTextContent("1-9");
  });

  it("lists 1-9 section jumps in aggregate mode", () => {
    render(<ShortcutOverlay isOpen={true} onClose={vi.fn()} isAggregateMode />);

    const nav = screen.getByTestId("shortcuts-navigation");
    expect(nav).toHaveTextContent("1-9");
    expect(nav).toHaveTextContent("Jump to section by index");
    expect(nav).not.toHaveTextContent("1-7");
  });

  it("shows action shortcuts", () => {
    render(<ShortcutOverlay isOpen={true} onClose={vi.fn()} />);

    expect(screen.getByText("Toggle include/exclude")).toBeInTheDocument();
    expect(screen.getByText("Expand/collapse detail")).toBeInTheDocument();
  });

  it("shows global shortcuts", () => {
    render(<ShortcutOverlay isOpen={true} onClose={vi.fn()} />);

    expect(
      screen.getByText("Open section search (current section)"),
    ).toBeInTheDocument();
    expect(screen.getByText("Focus global search")).toBeInTheDocument();
    expect(screen.getByText("Undo")).toBeInTheDocument();
    expect(screen.getByText("Redo")).toBeInTheDocument();
    expect(screen.getByText("Toggle Containerfile panel")).toBeInTheDocument();
    expect(screen.getByText("Export")).toBeInTheDocument();
    expect(screen.getByText("Show keyboard shortcuts")).toBeInTheDocument();
    expect(screen.getByText("Close search / overlay")).toBeInTheDocument();
  });

  it("lists the sidebar exclude shortcut", () => {
    render(<ShortcutOverlay isOpen={true} onClose={vi.fn()} />);

    const global = screen.getByTestId("shortcuts-global");
    expect(global).toHaveTextContent("Ctrl+Shift+X");
    expect(global).toHaveTextContent("Exclude all in the section whose sidebar link has focus, except a default target");
    expect(global).not.toHaveTextContent("Ctrl+Shift+A");
  });

  it("omits the sidebar exclude shortcut in aggregate mode", () => {
    render(<ShortcutOverlay isOpen={true} onClose={vi.fn()} isAggregateMode />);

    const global = screen.getByTestId("shortcuts-global");
    expect(global).not.toHaveTextContent("Ctrl+Shift+X");
  });

  it("calls onClose when modal close button is clicked", async () => {
    const onClose = vi.fn();
    render(<ShortcutOverlay isOpen={true} onClose={onClose} />);

    // PatternFly Modal has a close button
    const closeButton = screen.getByLabelText("Close");
    await userEvent.click(closeButton);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
