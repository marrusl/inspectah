import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { DiffDrawer } from "../DiffDrawer";
import type { AggregateDiffResponse } from "../../../api/types";
import aggregateDiffJson from "../../../../e2e/fixtures/post-responses/aggregate-diff/success.json";

/**
 * The recorded `aggregate-3` chrony diff (`e2e_fixtures_test`): three
 * lines deleted, one inserted, three equal, in one hunk.
 */
const sampleDiff = aggregateDiffJson as unknown as AggregateDiffResponse;

describe("DiffDrawer", () => {
  it("shows loading state", () => {
    render(
      <DiffDrawer
        diff={null}
        isLoading={true}
        error={null}
        onRetry={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    expect(screen.getByRole("status")).toBeInTheDocument();
  });

  it("shows error with retry", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();

    render(
      <DiffDrawer
        diff={null}
        isLoading={false}
        error="Network error"
        onRetry={onRetry}
        onClose={vi.fn()}
      />,
    );

    expect(screen.getByText(/network error/i)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /retry/i }));
    expect(onRetry).toHaveBeenCalled();
  });

  it("renders unified diff with additions and deletions", () => {
    render(
      <DiffDrawer
        diff={sampleDiff}
        isLoading={false}
        error={null}
        onRetry={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    // Equal line
    expect(screen.getByText(/^rtcsync/)).toBeInTheDocument();
    // Deleted line
    expect(screen.getByText(/^server ntp1\.example\.com iburst/)).toBeInTheDocument();
    // Inserted line
    expect(screen.getByText(/^pool 2\.rhel\.pool\.ntp\.org iburst/)).toBeInTheDocument();
  });

  it("shows diff stats", () => {
    render(
      <DiffDrawer
        diff={sampleDiff}
        isLoading={false}
        error={null}
        onRetry={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    expect(screen.getByText(/\+1 insertion$/)).toBeInTheDocument();
    expect(screen.getByText(/-3 deletions/)).toBeInTheDocument();
  });

  it("calls onClose when close button clicked", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();

    render(
      <DiffDrawer
        diff={sampleDiff}
        isLoading={false}
        error={null}
        onRetry={vi.fn()}
        onClose={onClose}
      />,
    );

    await user.click(screen.getByRole("button", { name: /close/i }));
    expect(onClose).toHaveBeenCalled();
  });

  it("shows empty state when diff is null and not loading", () => {
    render(
      <DiffDrawer
        diff={null}
        isLoading={false}
        error={null}
        onRetry={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    // Should still render close button but no diff content
    expect(screen.getByRole("button", { name: /close/i })).toBeInTheDocument();
    expect(screen.queryByText(/insertions/)).not.toBeInTheDocument();
  });

  it("renders diff lines with correct prefixes and CSS classes", () => {
    const { container } = render(
      <DiffDrawer
        diff={sampleDiff}
        isLoading={false}
        error={null}
        onRetry={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    // Equal line (space prefix, no modifier class)
    const equalLines = container.querySelectorAll(
      ".diff-drawer__line:not(.diff-drawer__line--insert):not(.diff-drawer__line--delete)",
    );
    expect(equalLines.length).toBeGreaterThan(0);
    const firstEqualLine = equalLines[0];
    expect(
      firstEqualLine.querySelector(".diff-drawer__line-prefix")?.textContent,
    ).toBe(" ");

    // Delete line (- prefix, delete class)
    const deleteLines = container.querySelectorAll(
      ".diff-drawer__line--delete",
    );
    expect(deleteLines).toHaveLength(3);
    expect(
      deleteLines[0].querySelector(".diff-drawer__line-prefix")?.textContent,
    ).toBe("-");

    // Insert lines (+ prefix, insert class)
    const insertLines = container.querySelectorAll(
      ".diff-drawer__line--insert",
    );
    expect(insertLines).toHaveLength(1);
    insertLines.forEach((line) => {
      expect(line.querySelector(".diff-drawer__line-prefix")?.textContent).toBe(
        "+",
      );
    });
  });

  it("renders hunk range header", () => {
    render(
      <DiffDrawer
        diff={sampleDiff}
        isLoading={false}
        error={null}
        onRetry={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    // Range header format: @@ -start,count +start,count @@
    expect(screen.getByText("@@ -0,6 +0,4 @@")).toBeInTheDocument();
  });

  it("names the base as the - side and the target as the + side, as the hunks are", () => {
    render(
      <DiffDrawer
        diff={sampleDiff}
        isLoading={false}
        error={null}
        onRetry={vi.fn()}
        onClose={vi.fn()}
        targetLabel="e5f6g7h8 (web-4, web-5)"
        baseLabel="a1b2c3d4 (web-1, web-2) [selected]"
      />,
    );

    const title = screen.getByTestId("diff-drawer-title");
    expect(title.textContent).toBe(
      "Diff: - a1b2c3d4 (web-1, web-2) [selected] + e5f6g7h8 (web-4, web-5)",
    );
  });

  it("shows generic title when no operand labels provided", () => {
    render(
      <DiffDrawer
        diff={sampleDiff}
        isLoading={false}
        error={null}
        onRetry={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    const title = screen.getByTestId("diff-drawer-title");
    expect(title.textContent).toBe("Diff");
  });
});
