import { act, render, screen, fireEvent, within } from "@testing-library/react";
import { describe, it, expect, vi } from "vitest";
import { RepoBar } from "../RepoBar";
import { ANNOUNCEMENT_CLEAR_MS } from "../../hooks/useLiveAnnouncement";
import type { RepoGroupInfo } from "../../api/types";

const mockRepos: RepoGroupInfo[] = [
  {
    section_id: "baseos",
    provenance: "verified",
    is_distro: true,
    tier: "distro",
    package_count: 12,
    effective_member_count: 12,
    effective_included: 12,
    effective_unlisted: 0,
    control: "none",
    kept: true,
    carriage_count: 0,
    carriage_included: 0,
    owns: [],
  },
  {
    section_id: "appstream",
    provenance: "verified",
    is_distro: true,
    tier: "distro",
    package_count: 28,
    effective_member_count: 28,
    effective_included: 28,
    effective_unlisted: 0,
    control: "none",
    kept: true,
    carriage_count: 0,
    carriage_included: 0,
    owns: [],
  },
  {
    section_id: "crb",
    provenance: "verified",
    is_distro: false,
    tier: "official_optional",
    package_count: 4,
    effective_member_count: 4,
    effective_included: 4,
    effective_unlisted: 0,
    control: "full",
    kept: true,
    carriage_count: 0,
    carriage_included: 0,
    owns: [],
  },
  {
    section_id: "epel",
    provenance: "incomplete",
    is_distro: false,
    tier: "third_party",
    package_count: 8,
    effective_member_count: 8,
    effective_included: 8,
    effective_unlisted: 0,
    control: "full",
    kept: true,
    carriage_count: 0,
    carriage_included: 0,
    owns: [],
  },
];

/** Factory for a toggleable baseline repo fixture, overridable per test. */
function repo(overrides: Partial<RepoGroupInfo>): RepoGroupInfo {
  return {
    section_id: "epel",
    provenance: "verified",
    is_distro: false,
    tier: "third_party",
    package_count: 2,
    effective_member_count: 2,
    effective_included: 1,
    effective_unlisted: 0,
    control: "full",
    kept: true,
    carriage_count: 0,
    carriage_included: 0,
    owns: [],
    ...overrides,
  };
}

describe("RepoBar", () => {
  it("renders REPOSITORIES header", () => {
    render(<RepoBar repos={mockRepos} onToggle={vi.fn()} />);
    expect(screen.getByText("Repositories")).toBeInTheDocument();
  });

  it("renders distro repos with 'always included' label", () => {
    render(<RepoBar repos={mockRepos} onToggle={vi.fn()} />);
    expect(screen.getByText("baseos")).toBeInTheDocument();
    expect(screen.getByText("appstream")).toBeInTheDocument();
    const alwaysLabels = screen.getAllByText("always included");
    expect(alwaysLabels).toHaveLength(2);
  });

  it("renders toggleable repos with Switch controls", () => {
    render(<RepoBar repos={mockRepos} onToggle={vi.fn()} />);
    expect(screen.getByText("crb")).toBeInTheDocument();
    expect(screen.getByText("epel")).toBeInTheDocument();
    const switches = screen.getAllByRole("switch");
    expect(switches.length).toBeGreaterThanOrEqual(2);
  });

  it("distro repos have no toggle", () => {
    render(<RepoBar repos={mockRepos} onToggle={vi.fn()} />);
    const alwaysLabels = screen.getAllByText("always included");
    expect(alwaysLabels).toHaveLength(2);
  });

  // The two states where the decision and the effective counts disagree
  // (§ 3.2, position 29 of the refine-ui-fixup spec; § 5.5 of the repo
  // ownership spec): members all excluded by hand while the repo is kept,
  // and members all included while the repo is excluded.
  const stateA: Partial<RepoGroupInfo> = {
    section_id: "vendor",
    control: "full",
    kept: true,
    carriage_count: 0,
    carriage_included: 0,
    owns: [],
    effective_member_count: 2,
    effective_included: 0,
    effective_unlisted: 0,
  };
  const stateB: Partial<RepoGroupInfo> = {
    section_id: "vendor",
    control: "full",
    kept: false,
    carriage_count: 0,
    carriage_included: 0,
    owns: [],
    effective_member_count: 2,
    effective_included: 2,
    effective_unlisted: 0,
  };

  it("reads the decision and the counts, and posts the direction the server accepts", () => {
    const onToggle = vi.fn();
    const { rerender } = render(
      <RepoBar repos={[repo(stateA)]} onToggle={onToggle} />,
    );
    expect(screen.getByRole("switch")).not.toBeChecked();
    expect(screen.getByText("2 packages excluded")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("switch"));
    expect(onToggle).toHaveBeenCalledWith("vendor", true);

    // Excluded in refine with its members put back by hand: the include
    // moves the decision, so it is what the switch posts.
    rerender(<RepoBar repos={[repo(stateB)]} onToggle={onToggle} />);
    expect(screen.getByRole("switch")).not.toBeChecked();
    expect(
      screen.getByText("2 of 2 packages included, excluded in refine"),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("switch"));
    expect(onToggle).toHaveBeenLastCalledWith("vendor", true);

    rerender(
      <RepoBar
        repos={[repo({ ...stateB, kept: true })]}
        onToggle={onToggle}
      />,
    );
    expect(screen.getByRole("switch")).toBeChecked();
    fireEvent.click(screen.getByRole("switch"));
    expect(onToggle).toHaveBeenLastCalledWith("vendor", false);
  });

  it("renders the not-listed clause and never the visible count", () => {
    render(
      <RepoBar
        repos={[
          repo({
            ...stateA,
            effective_included: 1,
            effective_unlisted: 1,
            package_count: 1,
          }),
        ]}
        onToggle={vi.fn()}
      />,
    );
    expect(
      screen.getByText("1 of 2 packages included, 1 not listed"),
    ).toBeInTheDocument();
    expect(screen.getByRole("switch")).not.toBeChecked();
    // package_count (1) never drives the row on its own -- the only "1"
    // on screen is inside the composed count text asserted above.
    expect(screen.queryByText("1")).not.toBeInTheDocument();
  });

  it("gives two same-count repos distinguishable accessible names", () => {
    // `aria-label` overrides the visible repo name in accessible-name
    // computation, so the name next to the switch does not disambiguate
    // for a user navigating by control. Identical counts are the worst
    // case: without the repo id in the label, both switches announce the
    // same string. Queried by name, not by role, on purpose.
    render(
      <RepoBar
        repos={[
          repo({ section_id: "epel", effective_included: 2 }),
          repo({ section_id: "vendor", effective_included: 2 }),
        ]}
        onToggle={vi.fn()}
      />,
    );
    const epelSwitch = screen.getByRole("switch", { name: /epel/ });
    const vendorSwitch = screen.getByRole("switch", { name: /vendor/ });
    expect(epelSwitch).not.toBe(vendorSwitch);
    // The count text added this phase stays in the accessible name.
    for (const el of [epelSwitch, vendorSwitch]) {
      expect(el).toHaveAccessibleName(
        expect.stringContaining("2 of 2 packages included"),
      );
    }
  });

  it("shows conflict count badge with aria-live when provided", () => {
    render(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={0}
        onRestoreDismissed={vi.fn()}
      />,
    );
    expect(screen.getByText(/3 conflicts/i)).toBeInTheDocument();
  });

  it("shows 'Show N dismissed' restore button when dismissedCount > 0", () => {
    const onRestore = vi.fn();
    render(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={2}
        onRestoreDismissed={onRestore}
      />,
    );
    const restoreBtn = screen.getByRole("button", {
      name: /show 2 dismissed/i,
    });
    expect(restoreBtn).toBeInTheDocument();
    fireEvent.click(restoreBtn);
    expect(onRestore).toHaveBeenCalled();
  });

  it("hides restore button when dismissedCount is 0", () => {
    render(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={0}
        onRestoreDismissed={vi.fn()}
      />,
    );
    expect(
      screen.queryByRole("button", { name: /show.*dismissed/i }),
    ).not.toBeInTheDocument();
  });

  it("badge shows visible conflict count (total minus dismissed)", () => {
    render(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={5}
        dismissedCount={2}
        onRestoreDismissed={vi.fn()}
      />,
    );
    expect(screen.getByText(/3 conflicts/i)).toBeInTheDocument();
    expect(screen.queryByText(/5 conflicts/i)).not.toBeInTheDocument();
  });

  it("badge hidden when all conflicts are dismissed", () => {
    render(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={3}
        onRestoreDismissed={vi.fn()}
      />,
    );
    expect(screen.queryByText(/conflicts/i)).not.toBeInTheDocument();
  });

  it("badge uses singular 'conflict' when visibleConflicts is 1", () => {
    render(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={2}
        dismissedCount={1}
        onRestoreDismissed={vi.fn()}
      />,
    );
    expect(screen.getByText("1 conflict")).toBeInTheDocument();
  });

  it("announces when conflicts are dismissed", () => {
    const { rerender } = render(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={0}
        onRestoreDismissed={vi.fn()}
      />,
    );
    rerender(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={2}
        onRestoreDismissed={vi.fn()}
      />,
    );
    const announcement = screen.getByTestId("repo-bar-announcement");
    expect(announcement).toHaveTextContent("2 conflicts dismissed");
  });

  it("announces singular 'conflict dismissed' for one dismissal", () => {
    const { rerender } = render(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={0}
        onRestoreDismissed={vi.fn()}
      />,
    );
    rerender(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={1}
        onRestoreDismissed={vi.fn()}
      />,
    );
    const announcement = screen.getByTestId("repo-bar-announcement");
    expect(announcement).toHaveTextContent("1 conflict dismissed");
  });

  it("announces when all conflicts are restored", () => {
    const { rerender } = render(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={3}
        onRestoreDismissed={vi.fn()}
      />,
    );
    rerender(
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={0}
        onRestoreDismissed={vi.fn()}
      />,
    );
    const announcement = screen.getByTestId("repo-bar-announcement");
    expect(announcement).toHaveTextContent("All conflicts restored");
  });

  // A live region speaks when its content changes. Two actions that set
  // the same text must each still put fresh content in the region.
  describe("repeated announcements", () => {
    const at = (dismissedCount: number) => (
      <RepoBar
        repos={mockRepos}
        onToggle={vi.fn()}
        conflictCount={3}
        dismissedCount={dismissedCount}
        onRestoreDismissed={vi.fn()}
      />
    );

    /** Counts the mutations that put `text` into the region. */
    function countInsertions(region: HTMLElement, text: string) {
      const observer = new MutationObserver(() => {});
      observer.observe(region, {
        childList: true,
        characterData: true,
        subtree: true,
      });
      let inserted = 0;
      return {
        take() {
          for (const r of observer.takeRecords()) {
            const added =
              r.type === "characterData"
                ? (r.target.textContent ?? "").includes(text)
                : Array.from(r.addedNodes).some((n) =>
                    (n.textContent ?? "").includes(text),
                  );
            if (added) inserted += 1;
          }
          return inserted;
        },
        disconnect: () => observer.disconnect(),
      };
    }

    it.each([
      {
        name: "two dismissals of one conflict each",
        steps: [0, 1, 2],
        text: "1 conflict dismissed",
      },
      {
        name: "a restore after each dismissal",
        steps: [0, 1, 0, 1, 0],
        text: "All conflicts restored",
      },
    ])("announces $name every time", ({ steps, text }) => {
      const { rerender } = render(at(steps[0]));
      const region = screen.getByTestId("repo-bar-announcement");
      const counter = countInsertions(region, text);
      try {
        let expected = 0;
        let lastText = "";
        for (const count of steps.slice(1)) {
          rerender(at(count));
          if (region.textContent === text) expected += 1;
          lastText = region.textContent ?? "";
          expect(counter.take()).toBe(expected);
        }
        expect(lastText).toBe(text);
        expect(expected).toBe(2);
      } finally {
        counter.disconnect();
      }
    });

    // The message clears for the next one, but an older message's timer
    // must not blank a newer message early.
    it("clears a message on its own timer, not an older one's", () => {
      vi.useFakeTimers();
      try {
        const { rerender } = render(at(0));
        const region = screen.getByTestId("repo-bar-announcement");
        rerender(at(1));
        act(() => vi.advanceTimersByTime(ANNOUNCEMENT_CLEAR_MS - 1000));
        rerender(at(0));
        act(() => vi.advanceTimersByTime(1000));
        expect(region.textContent).toBe("All conflicts restored");
        act(() => vi.advanceTimersByTime(ANNOUNCEMENT_CLEAR_MS - 1000));
        expect(region.textContent).toBe("");
      } finally {
        vi.useRealTimers();
      }
    });
  });

  // Dismiss and restore are routine results of the user's own click.
  it("live region is a polite status", () => {
    render(<RepoBar repos={mockRepos} onToggle={vi.fn()} />);
    const announcement = screen.getByTestId("repo-bar-announcement");
    expect(announcement).toHaveAttribute("role", "status");
    expect(announcement).toHaveAttribute("aria-live", "polite");
    expect(announcement).toHaveAttribute("aria-atomic", "true");
  });

  it.each(["disabled", "stale"] as const)(
    "renders no switch and the state text for %s",
    (provenance) => {
      render(
        <RepoBar
          repos={[
            repo({
              provenance,
              control: "none",
              effective_member_count: 2,
              effective_included: 1,
            }),
          ]}
          onToggle={vi.fn()}
        />,
      );
      expect(screen.queryByRole("switch")).toBeNull();
      expect(
        screen.getByText(
          provenance === "disabled"
            ? "disabled on host"
            : "repo id not found in any .repo file",
        ),
      ).toBeInTheDocument();
    },
  );

  it("renders no switch for a verified repo with no effective member", () => {
    render(
      <RepoBar
        repos={[
          repo({
            provenance: "verified",
            control: "none",
            effective_member_count: 0,
            effective_included: 0,
          }),
        ]}
        onToggle={vi.fn()}
      />,
    );
    expect(screen.queryByRole("switch")).toBeNull();
    expect(
      screen.getByText("nothing to decide: no package to change and no file or key the export can carry"),
    ).toBeInTheDocument();
  });

  it("keeps the switch for verified and incomplete with members", () => {
    render(
      <RepoBar
        repos={[
          repo({
            provenance: "incomplete",
            effective_member_count: 2,
            effective_included: 2,
          }),
        ]}
        onToggle={vi.fn()}
      />,
    );
    expect(screen.getByRole("switch")).toBeInTheDocument();
    expect(
      screen.getByText("repo definition incomplete"),
    ).toBeInTheDocument();
  });

  it("names a repo with an empty name, and keeps the empty name as its identity", () => {
    const onRepoFilterChange = vi.fn();
    render(
      <RepoBar
        repos={[
          repo({
            section_id: "",
            provenance: "unknown",
            control: "none",
            package_count: 1,
            effective_member_count: 0,
            effective_included: 0,
          }),
        ]}
        onToggle={vi.fn()}
        onRepoFilterChange={onRepoFilterChange}
      />,
    );
    const row = screen.getByTestId("repo-bar-row-");
    expect(row).toHaveTextContent(/^Unknown repository/);
    // Still plain text: an empty name is not a filter value.
    expect(screen.queryByRole("button", { name: /Unknown repository/ })).toBeNull();
  });

  it("renders no switch for unknown provenance, with the commandline title swap", () => {
    render(
      <RepoBar
        repos={[
          repo({
            section_id: "@commandline",
            provenance: "unknown",
            control: "none",
            effective_member_count: 0,
            effective_included: 0,
          }),
        ]}
        onToggle={vi.fn()}
      />,
    );
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.getByText("Local / Manual installs")).toBeInTheDocument();
    expect(
      screen.getByText("installed outside any repo"),
    ).toBeInTheDocument();
  });
});

// A row with no switch states its repo's condition in text beside the
// name. That text is the row's description, so a screen reader that lands
// on the row hears the subject and its state together. Queried by
// accessible name and description, not by role alone.
describe("RepoBar row names and descriptions", () => {
  const noSwitch = (section_id: string, provenance: RepoGroupInfo["provenance"]) =>
    repo({
      section_id,
      provenance,
      control: "none",
      effective_member_count: 0,
      effective_included: 0,
    });

  function rows(onRepoFilterChange?: (id: string | null) => void) {
    render(
      <RepoBar
        repos={[
          mockRepos[0],
          noSwitch("legacy", "disabled"),
          noSwitch("gone", "stale"),
          noSwitch("@commandline", "unknown"),
          repo({ section_id: "epel" }),
        ]}
        onToggle={vi.fn()}
        onRepoFilterChange={onRepoFilterChange}
      />,
    );
    return screen.getByRole("list", { name: "Repositories" });
  }

  it.each([
    ["baseos", "always included"],
    ["legacy", "disabled on host"],
    ["gone", "repo id not found in any .repo file"],
    ["Local / Manual installs", "installed outside any repo"],
  ])("names the row %s and describes it by its state", (name, description) => {
    const list = rows();
    expect(within(list).getByRole("listitem", { name, description })).toBeInTheDocument();
  });

  it("keeps the row's name when its repo name is a filter button", () => {
    const list = rows(vi.fn());
    const row = within(list).getByRole("listitem", {
      name: "legacy",
      description: "disabled on host",
    });
    // The button keeps its own name for the filter action.
    expect(
      within(row).getByRole("button", { name: "Show only packages from legacy" }),
    ).toBeInTheDocument();
  });

  it("gives a row with a switch and no badge no description", () => {
    const list = rows();
    const row = within(list).getByRole("listitem", { name: "epel" });
    expect(row).not.toHaveAttribute("aria-describedby");
  });

  it("puts every repo row in the Repositories list", () => {
    const list = rows();
    const rowsInList = within(list)
      .getAllByRole("listitem")
      .filter((li) => li.parentElement === list);
    expect(rowsInList).toHaveLength(5);
  });

  it("gives the Repositories list an explicit list role", () => {
    // jsdom maps any ul to a list, so only the attribute shows that WebKit,
    // which drops list semantics on a ul without markers, keeps it.
    expect(rows()).toHaveAttribute("role", "list");
  });
});


// A repo's spoken labels use the name its row shows: "Unknown repository"
// for a repo the scan could not name, "Local / Manual installs" for
// @commandline. The raw id stays the key, test id and callback value.
describe("RepoBar labels speak the row's name", () => {
  const owned = "/etc/yum.repos.d/unnamed.repo";

  function renderUnnamed(onDismissFailure = vi.fn(), onToggle = vi.fn()) {
    render(
      <RepoBar
        repos={[repo({ section_id: "", effective_included: 2, owns: [owned] })]}
        failures={new Map([["", { kind: "failed", text: "The change was not saved: boom" }]])}
        onDismissFailure={onDismissFailure}
        onToggle={onToggle}
      />,
    );
    return { onDismissFailure, onToggle };
  }

  it("names an unnamed repo's switch, owned-files list and dismiss button", () => {
    const { onDismissFailure, onToggle } = renderUnnamed();
    const sw = screen.getByRole("switch", { name: /^Unknown repository: / });
    expect(
      screen.getByRole("list", { name: "Files and keys of repo Unknown repository" }),
    ).toBeInTheDocument();
    const dismiss = screen.getByRole("button", {
      name: "Dismiss the message for repo Unknown repository",
    });
    fireEvent.click(sw);
    expect(onToggle).toHaveBeenCalledWith("", false);
    fireEvent.click(dismiss);
    expect(onDismissFailure).toHaveBeenCalledWith("");
  });

  it("names the @commandline repo's owned-files list by its display name", () => {
    render(
      <RepoBar
        repos={[
          repo({
            section_id: "@commandline",
            provenance: "unknown",
            control: "none",
            owns: [owned],
          }),
        ]}
        onToggle={vi.fn()}
      />,
    );
    expect(
      screen.getByRole("list", { name: "Files and keys of repo Local / Manual installs" }),
    ).toBeInTheDocument();
  });
});
