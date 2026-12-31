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


const guard = { pendingKeys: new Set<string>(), runGuarded: vi.fn() };
const NO_EXCLUDE_ALL = {
  excludeTargets: {},
  onExcludeAll: vi.fn(),
  excludeAllGuard: guard,
};

function renderSidebar(
  view: AggregateViewResponse,
  options: { activeSection?: string; onSelect?: (id: string) => void; groups?: typeof recordedGroups | null } = {},
) {
  return render(
    <AggregateSidebar
      {...NO_EXCLUDE_ALL}
      excludeTargets={view.batch_exclude_targets}
      sections={view.sections}
      stats={view.stats}
      groups={options.groups === undefined ? recordedGroups : options.groups}
      activeSection={options.activeSection ?? "packages"}
      onSelect={options.onSelect ?? vi.fn()}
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

/** The grey empty reference badge of section `id`, or null when it has a count. */
function referenceBadgeOf(id: string): HTMLElement | null {
  return screen.queryByTestId(`reference-badge-${id}`);
}

/** The aggregate view with a Network section added, counted as `stats`. */
function withNetwork(stats: AggregateViewResponse["stats"][string]): AggregateViewResponse {
  const view = structuredClone(aggregate3View);
  view.sections.push({ id: "network", display_name: "Network", items: [] });
  view.stats.network = stats;
  return view;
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
        // A counted entry's name continues with its count; a grey badge
        // adds nothing.
        name: new RegExp(`^${section.display_name}( |$)`),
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
  it("shows each triage section's included and total rows as the server counts them", () => {
    renderSidebar(variantKindsView);
    for (const section of variantKindsView.sections) {
      const counts = variantKindsView.stats[section.id];
      expect(counts, section.id).toBeDefined();
      // Every section here has a row to decide, so each keeps its count.
      expect(counts.informational, section.id).toBeLessThan(counts.total || 1);
      expect(badgeOf(section.id), section.id).toBe(`${counts.included} / ${counts.total}`);
      expect(referenceBadgeOf(section.id), section.id).toBeNull();
    }
  });

  it("names each count for a screen reader as included of total", () => {
    renderSidebar(aggregate3View);
    const nav = screen.getByRole("navigation", { name: "Aggregate sections" });
    const { included, total } = aggregate3View.stats.packages;
    const link = within(nav).getByRole("link", { name: /^Packages / });
    expect(within(link).getByLabelText(`${included} of ${total} included`)).toHaveTextContent(
      `${included} / ${total}`,
    );
    expect(link).toHaveAccessibleName(`Packages ${included} of ${total} included`);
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
    expect(referenceBadgeOf("config")).not.toBeNull();
  });

  // A section with nothing to decide is inventory, not a work queue: it
  // gets the grey empty badge the single-host sidebar gives one.
  it("gives a section with only informational rows the grey empty badge", () => {
    // The recorded two-host repo fleet: its Configuration rows are the repo
    // file and key, which the repo toggle decides.
    renderSidebar(reposView);
    expect(reposView.stats.config).toMatchObject({ total: 2, informational: 2 });
    const badge = referenceBadgeOf("config");
    expect(badge).toHaveClass("pf-m-read");
    expect(badge).toHaveTextContent(/^$/);
    expect(badge).toHaveAttribute("aria-hidden", "true");
    const nav = screen.getByRole("navigation", { name: "Aggregate sections" });
    expect(within(nav).getByRole("link", { name: "Configuration Files" })).toBeInTheDocument();
  });

  it("gives a reference section the grey empty badge, whatever its rows", () => {
    // Network is reference in the registry; a count beside it would read as
    // work to do.
    renderSidebar(withNetwork({ total: 4, included: 3, excluded: 1, informational: 0 }));
    const badge = referenceBadgeOf("network");
    expect(badge).toHaveClass("pf-m-read");
    expect(badge).toHaveTextContent(/^$/);
    expect(badge).toHaveAttribute("aria-hidden", "true");
    // Control: a triage section in the same sidebar keeps its count.
    expect(badgeOf("packages")).toBe(
      `${aggregate3View.stats.packages.included} / ${aggregate3View.stats.packages.total}`,
    );
  });

  it("applies only the informational rule before the groups load", () => {
    // The flat list has no registry to say which sections are reference.
    const view = withNetwork({ total: 4, included: 3, excluded: 1, informational: 0 });
    view.stats.config = { total: 2, included: 0, excluded: 0, informational: 2 };
    renderSidebar(view, { groups: null });
    expect(badgeOf("network")).toBe("3 / 4");
    expect(referenceBadgeOf("config")).not.toBeNull();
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
      ...NO_EXCLUDE_ALL,
      sections: aggregate3View.sections,
      stats: aggregate3View.stats,
      activeSection: "packages",
      onSelect: vi.fn(),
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
      ...NO_EXCLUDE_ALL,
      sections: aggregate3View.sections,
      stats: aggregate3View.stats,
      activeSection: "packages",
      onSelect: vi.fn(),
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
