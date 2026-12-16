import { recordedContextItem } from "../../test-utils/recordedRows";
import { describe, it, expect, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ContextItem } from "../ContextItem";
import { recordedSections } from "../../__tests__/fixtures/recorded";
import type { ContextItem as ContextItemType } from "../../api/types";

describe("ContextItem", () => {
  const mockItem: ContextItemType = {
    ...recordedContextItem("scheduled_tasks", "cron:etc/cron.d/backup"),
    id: "svc-1",
    title: "httpd.service",
    subtitle: "Apache HTTP Server",
    detail:
      "Loaded: loaded (/usr/lib/systemd/system/httpd.service; enabled)\nActive: active (running)",
    searchable_text: "httpd apache web server",
  };

  const mockItemNoDetail: ContextItemType = {
    ...recordedContextItem("scheduled_tasks", "cron:etc/cron.d/backup"),
    id: "svc-2",
    title: "sshd.service",
    subtitle: "OpenSSH Server",
    detail: null,
    searchable_text: "sshd ssh server",
  };

  // The /var directories row of a directory nothing on the host declares,
  // as the real router sends it (`row-families`, recorded by
  // `system_tuning_fixtures_test.rs`): it shows its catalog label and its
  // stored rationale.
  it("renders its advisory", () => {
    const varSection = recordedSections("row-families").find(
      (s) => s.id === "var_directories",
    )!;
    const varRow = varSection.items.find((i) => i.id === "/var/lib/appone")!;
    expect(varRow.advisory?.advisory_type).toBe("unbacked_var_dir");
    render(<ContextItem item={varRow} />);
    const advisory = screen.getByTestId("context-item-advisory-/var/lib/appone");
    expect(within(advisory).getByRole("list", { name: "Advisories" })).toHaveTextContent(
      "Unbacked /var directory",
    );
    expect(advisory).toHaveTextContent(varRow.advisory!.rationale);
  });

  it("renders no advisory on a row without one", () => {
    render(<ContextItem item={mockItem} />);
    expect(screen.queryByTestId("context-item-advisory-svc-1")).not.toBeInTheDocument();
  });

  it("renders title and subtitle", () => {
    render(<ContextItem item={mockItem} />);
    expect(screen.getByText("httpd.service")).toBeInTheDocument();
    expect(screen.getByText("Apache HTTP Server")).toBeInTheDocument();
  });

  it("renders without subtitle when null", () => {
    const itemNoSubtitle: ContextItemType = { ...mockItem, subtitle: null };
    render(<ContextItem item={itemNoSubtitle} />);
    expect(screen.getByText("httpd.service")).toBeInTheDocument();
    expect(screen.queryByText("Apache HTTP Server")).not.toBeInTheDocument();
  });

  it("shows expand control when detail is present", () => {
    render(<ContextItem item={mockItem} />);
    const expandButton = screen.getByRole("button", {
      name: "Expand detail for httpd.service",
    });
    expect(expandButton).toBeInTheDocument();
  });

  it("does not show expand control when detail is null", () => {
    render(<ContextItem item={mockItemNoDetail} />);
    const expandButton = screen.queryByRole("button", {
      name: "Expand detail for sshd.service",
    });
    expect(expandButton).not.toBeInTheDocument();
  });

  it("expands to show detail when clicked", async () => {
    const user = userEvent.setup();
    render(<ContextItem item={mockItem} />);

    // Detail should not be visible initially
    expect(screen.queryByText(/Loaded: loaded/)).not.toBeInTheDocument();

    const expandButton = screen.getByRole("button", {
      name: "Expand detail for httpd.service",
    });
    await user.click(expandButton);

    // Detail should be visible after click
    expect(screen.getByText(/Loaded: loaded/)).toBeInTheDocument();
    expect(screen.getByText(/Active: active/)).toBeInTheDocument();
  });

  it("collapses when clicked again", async () => {
    const user = userEvent.setup();
    render(<ContextItem item={mockItem} />);

    const expandButton = screen.getByRole("button", {
      name: "Expand detail for httpd.service",
    });
    await user.click(expandButton);
    expect(screen.getByText(/Loaded: loaded/)).toBeInTheDocument();

    const collapseButton = screen.getByRole("button", {
      name: "Collapse detail for httpd.service",
    });
    await user.click(collapseButton);
    expect(screen.queryByText(/Loaded: loaded/)).not.toBeInTheDocument();
  });

  it("updates aria-expanded attribute", async () => {
    const user = userEvent.setup();
    render(<ContextItem item={mockItem} />);

    const expandButton = screen.getByRole("button");
    expect(expandButton).toHaveAttribute("aria-expanded", "false");

    await user.click(expandButton);
    expect(expandButton).toHaveAttribute("aria-expanded", "true");

    await user.click(expandButton);
    expect(expandButton).toHaveAttribute("aria-expanded", "false");
  });

  // The button is icon-only, so its name says which row it opens: the
  // title, and the group when the row is in one (storage mounts spec § 8).
  it("names its detail button by the row's title and group", async () => {
    const user = userEvent.setup();
    const boot = recordedSections("mounts")
      .find((s) => s.id === "storage")!
      .subsections!.find((sub) => sub.id === "fstab")!
      .items.find((i) => i.title === "/boot")!;
    render(<ContextItem item={boot} groupName="fstab entries" />);
    await user.click(
      screen.getByRole("button", { name: "Expand detail for /boot, fstab entries" }),
    );
    expect(
      screen.getByRole("button", { name: "Collapse detail for /boot, fstab entries" }),
    ).toHaveAttribute("aria-expanded", "true");
  });

  it("has data-testid and tabIndex for focus targeting", () => {
    render(<ContextItem item={mockItem} />);
    const el = screen.getByTestId("context-item-svc-1");
    expect(el).toBeInTheDocument();
    expect(el).toHaveAttribute("tabindex", "-1");
  });
  describe("scheduled timer row", () => {
    const timerRow: ContextItemType = {
      ...recordedContextItem("scheduled_tasks", "timer:logrotate"),
      id: "backup",
      title: "backup",
      subtitle: "daily",
      detail: "/usr/local/bin/backup.sh",
      searchable_text: "backup daily timer",
      unit: "backup.timer",
      unit_row: true,
    };

    it("links to the unit row and offers no include control", async () => {
      const user = userEvent.setup();
      const onNavigateToUnit = vi.fn();
      render(
        <ContextItem item={timerRow} onNavigateToUnit={onNavigateToUnit} />,
      );

      const link = screen.getByRole("link", { name: "backup.timer" });
      await user.click(link);
      expect(onNavigateToUnit).toHaveBeenCalledExactlyOnceWith("backup.timer");
      // The link does not also open the row's detail.
      expect(
        screen.queryByText("/usr/local/bin/backup.sh"),
      ).not.toBeInTheDocument();
      expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
      expect(screen.queryByRole("switch")).not.toBeInTheDocument();
    });

    it("names the unit as text when the unit has no row", () => {
      const onNavigateToUnit = vi.fn();
      render(
        <ContextItem
          item={{ ...timerRow, unit: "cleanup.timer", unit_row: false }}
          onNavigateToUnit={onNavigateToUnit}
        />,
      );
      expect(screen.getByText("cleanup.timer")).toBeInTheDocument();
      expect(screen.queryByRole("link")).not.toBeInTheDocument();
    });

    it("names no unit on a row that is not a timer", () => {
      render(<ContextItem item={mockItem} onNavigateToUnit={vi.fn()} />);
      expect(screen.queryByRole("link")).not.toBeInTheDocument();
      expect(
        screen
          .getByTestId("context-item-svc-1")
          .querySelector("[data-testid^='context-item-unit-']"),
      ).toBeNull();
    });
  });
});
