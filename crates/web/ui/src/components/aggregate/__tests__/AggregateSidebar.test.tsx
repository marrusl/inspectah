import { describe, it, expect, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateSidebar, sidebarSectionIds } from "../AggregateSidebar";
import { sectionHref } from "../../sectionHref";
import type { AggregateViewResponse } from "../../../api/types";
import {
  aggregate3View,
  recordedGroups,
  reposView,
  softwareView,
  variantKindsView,
} from "./recordedRows";

const ack = {} as never;

function renderSidebar(
  view: AggregateViewResponse,
  options: { activeSection?: string; onSelect?: (id: string) => void; groups?: typeof recordedGroups | null } = {},
) {
  return render(
    <AggregateSidebar
      sections={view.sections}
      stats={view.stats}
      groups={options.groups === undefined ? recordedGroups : options.groups}
      activeSection={options.activeSection ?? "packages"}
      onSelect={options.onSelect ?? vi.fn()}
      ackState={ack}
    />,
  );
}

/** The badge text the nav item of section `id` shows. */
function badgeOf(id: string): string | null | undefined {
  return screen
    .getByTestId("aggregate-sidebar")
    .querySelector(`a[href="${sectionHref(id)}"]`)
    ?.querySelector(".pf-v6-c-badge")?.textContent;
}

/** The group headings and their entries, in the order the sidebar shows them. */
function shownGroups(): [string, string[]][] {
  const nav = screen.getByRole("navigation", { name: "Aggregate sections" });
  return [...nav.querySelectorAll("section")].map((group) => [
    group.querySelector("h2")?.textContent ?? "",
    [...group.querySelectorAll("a")].map((a) => a.getAttribute("href") ?? ""),
  ]);
}

describe("AggregateSidebar", () => {
  it("gives every section entry link semantics and keyboard activation", async () => {
    const onSelect = vi.fn();
    renderSidebar(variantKindsView, { onSelect });
    const nav = screen.getByRole("navigation", { name: "Aggregate sections" });
    for (const section of variantKindsView.sections) {
      const link = within(nav).getByRole("link", {
        name: new RegExp(`^${section.display_name} `),
      });
      link.focus();
      expect(link).toHaveFocus();
      await userEvent.keyboard("{Enter}");
      expect(onSelect).toHaveBeenLastCalledWith(section.id);
    }
    expect(onSelect).toHaveBeenCalledTimes(variantKindsView.sections.length);
    expect(window.location.hash).toBe("");
  });

  // Spec § 9.3 item 3: the sidebar is the groups endpoint's, joined by
  // section id, and a registry section the aggregate does not send is
  // hidden, not shown empty.
  it("lists the sent sections under the registry's groups and hides the rest", () => {
    renderSidebar(aggregate3View);
    expect(shownGroups()).toEqual([
      ["Packages", ["#packages"]],
      ["System Configuration", ["#config", "#system_tuning"]],
      ["Services & Scheduling", ["#units"]],
    ]);
    const nav = screen.getByRole("navigation", { name: "Aggregate sections" });
    for (const hidden of ["Kernel & Boot", "Security & Access Control", "Scheduled Tasks", "Containers", "Users & Groups", "Network", "Storage", "Secrets"]) {
      expect(within(nav).queryByText(hidden, { exact: false }), hidden).toBeNull();
    }
  });

  it("orders the software fleet's sections as the registry does", () => {
    renderSidebar(softwareView);
    expect(shownGroups()).toEqual([
      ["System Configuration", ["#system_tuning"]],
      ["Software & Files", ["#non_rpm_software", "#language_packages", "#unmanaged_files"]],
    ]);
    expect(sidebarSectionIds(recordedGroups, softwareView.sections)).toEqual([
      "system_tuning",
      "non_rpm_software",
      "language_packages",
      "unmanaged_files",
    ]);
  });

  it("labels each entry with the registry's label", () => {
    renderSidebar(aggregate3View);
    const nav = screen.getByRole("navigation", { name: "Aggregate sections" });
    expect(within(nav).getByRole("link", { name: /^Systemd units / })).toHaveAttribute("href", "#units");
  });

  it("lists the sent sections in the server's order while the groups have not loaded", () => {
    renderSidebar(aggregate3View, { groups: null });
    const nav = screen.getByRole("navigation", { name: "Aggregate sections" });
    expect([...nav.querySelectorAll("a")].map((a) => a.getAttribute("href"))).toEqual(
      aggregate3View.sections.map((s) => sectionHref(s.id)),
    );
  });

  it("highlights the active section", () => {
    renderSidebar(aggregate3View, { activeSection: "config" });
    const config = screen
      .getByText("Configuration Files", { exact: false })
      .closest("[aria-current]");
    expect(config).toHaveAttribute("aria-current", "page");
  });

  // Spec § 9.3 item 1: the sidebar badges are the toolbar's figures, from
  // `stats`.
  it("shows each section's included and total rows as the server counts them", () => {
    renderSidebar(variantKindsView);
    for (const section of variantKindsView.sections) {
      const counts = variantKindsView.stats[section.id];
      expect(counts, section.id).toBeDefined();
      const informationalOnly = counts.total > 0 && counts.informational === counts.total;
      const expected = informationalOnly ? String(counts.total) : `${counts.included} / ${counts.total}`;
      expect(badgeOf(section.id), section.id).toBe(expected);
    }
  });

  it("reads the badges from stats, not from the rows", () => {
    // Every recording's stats are its rows' counts, so a badge counted from
    // the rows would match. Only the stats move here, which no fleet can
    // produce, so a row count fails.
    const view = structuredClone(aggregate3View);
    view.stats.packages = { total: 9, included: 6, excluded: 3, informational: 0 };
    view.stats.config = { total: 5, included: 0, excluded: 0, informational: 5 };
    renderSidebar(view);
    expect(badgeOf("packages")).toBe("6 / 9");
    expect(badgeOf("config")).toBe("5");
  });

  it("shows a section with only informational rows by its total", () => {
    // The recorded two-host repo fleet: its Configuration rows are the repo
    // file and key, which the repo toggle decides.
    renderSidebar(reposView);
    expect(reposView.stats.config).toMatchObject({ total: 2, informational: 2 });
    expect(badgeOf("config")).toBe("2");
  });

  it("shows an empty section as 0 / 0", () => {
    // The software fleet has no tuned profile; System Tuning is always sent.
    renderSidebar(softwareView);
    expect(softwareView.stats.system_tuning).toMatchObject({ total: 0 });
    expect(badgeOf("system_tuning")).toBe("0 / 0");
  });

  // The sidebar lists the sent sections flat until `/api/groups` answers,
  // then regroups them, which replaces every link. A link focused from the
  // keyboard before the groups answer keeps the focus.
  it("keeps keyboard focus on a link when the groups arrive", () => {
    const props = {
      sections: aggregate3View.sections,
      stats: aggregate3View.stats,
      activeSection: "packages",
      onSelect: vi.fn(),
      ackState: ack,
    };
    const { rerender } = render(<AggregateSidebar {...props} groups={null} />);
    const nav = screen.getByRole("navigation", { name: "Aggregate sections" });
    const flat = within(nav).getByRole("link", { name: /^Configuration Files / });
    flat.focus();
    expect(flat).toHaveFocus();

    rerender(<AggregateSidebar {...props} groups={recordedGroups} />);

    const grouped = within(nav).getByRole("link", { name: /^Configuration Files / });
    expect(grouped).not.toBe(flat);
    expect(grouped).toHaveFocus();
  });

  it("does not take the focus when no sidebar link had it", () => {
    const props = {
      sections: aggregate3View.sections,
      stats: aggregate3View.stats,
      activeSection: "packages",
      onSelect: vi.fn(),
      ackState: ack,
    };
    const { rerender } = render(
      <>
        <button type="button">elsewhere</button>
        <AggregateSidebar {...props} groups={null} />
      </>,
    );
    const elsewhere = screen.getByRole("button", { name: "elsewhere" });
    elsewhere.focus();
    rerender(
      <>
        <button type="button">elsewhere</button>
        <AggregateSidebar {...props} groups={recordedGroups} />
      </>,
    );
    expect(elsewhere).toHaveFocus();
  });
});
