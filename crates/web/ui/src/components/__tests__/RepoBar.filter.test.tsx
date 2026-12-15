import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, it, expect, vi } from "vitest";
import { useState } from "react";
import { RepoBar } from "../RepoBar";
import type { RepoGroupInfo, ViewResponse } from "../../api/types";
import singleHostView from "../../../e2e/fixtures/single-host/view.json";

/** The recorded single-host preset's repos. */
const REPOS = (singleHostView as unknown as ViewResponse).repo_groups;

/** A repo of the recording that lists packages, and one that lists none. */
function repoWithPackages(): RepoGroupInfo {
  const repo = REPOS.find((r) => r.package_count > 0);
  if (!repo) throw new Error("the single-host recording has no repo with packages");
  return repo;
}

function Harness({ repos }: { repos: RepoGroupInfo[] }) {
  const [filter, setFilter] = useState<string | null>(null);
  return (
    <>
      <RepoBar
        repos={repos}
        onToggle={vi.fn()}
        repoFilter={filter}
        onRepoFilterChange={setFilter}
      />
      <output data-testid="filter">{filter ?? "none"}</output>
    </>
  );
}

describe("RepoBar click-to-filter", () => {
  it("offers each repo with packages as a toggle button, not pressed", () => {
    const repo = repoWithPackages();
    render(<Harness repos={REPOS} />);
    const button = screen.getByRole("button", {
      name: `Show only packages from ${repo.section_id}`,
    });
    expect(button).toHaveAttribute("aria-pressed", "false");
  });

  it("filters on a click and clears on a second click", async () => {
    const repo = repoWithPackages();
    render(<Harness repos={REPOS} />);
    const button = screen.getByRole("button", {
      name: `Show only packages from ${repo.section_id}`,
    });
    await userEvent.click(button);
    expect(screen.getByTestId("filter")).toHaveTextContent(repo.section_id);
    expect(button).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId("repo-bar-announcement")).toHaveTextContent(
      `Package list shows only ${repo.section_id}`,
    );

    await userEvent.click(button);
    expect(screen.getByTestId("filter")).toHaveTextContent("none");
    expect(button).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByTestId("repo-bar-announcement")).toHaveTextContent(
      "Package list shows every repo",
    );
  });

  it("is operable from the keyboard", async () => {
    const repo = repoWithPackages();
    render(<Harness repos={REPOS} />);
    const button = screen.getByRole("button", {
      name: `Show only packages from ${repo.section_id}`,
    });
    button.focus();
    await userEvent.keyboard("{Enter}");
    expect(screen.getByTestId("filter")).toHaveTextContent(repo.section_id);
    await userEvent.keyboard(" ");
    expect(screen.getByTestId("filter")).toHaveTextContent("none");
  });

  it("choosing another repo moves the filter to it", async () => {
    const repos: RepoGroupInfo[] = [
      { ...repoWithPackages(), section_id: "baseos" },
      { ...repoWithPackages(), section_id: "appstream" },
    ];
    render(<Harness repos={repos} />);
    await userEvent.click(screen.getByRole("button", { name: "Show only packages from baseos" }));
    await userEvent.click(screen.getByRole("button", { name: "Show only packages from appstream" }));
    expect(screen.getByTestId("filter")).toHaveTextContent("appstream");
    expect(
      screen.getByRole("button", { name: "Show only packages from baseos" }),
    ).toHaveAttribute("aria-pressed", "false");
  });

  it("offers no filter for a repo with no packages", () => {
    const repos: RepoGroupInfo[] = [{ ...repoWithPackages(), section_id: "empty", package_count: 0 }];
    render(<Harness repos={repos} />);
    expect(screen.queryByRole("button", { name: /Show only packages from/ })).toBeNull();
    expect(screen.getByText("empty")).toBeInTheDocument();
  });

  it("offers no filter without a handler", () => {
    render(<RepoBar repos={REPOS} onToggle={vi.fn()} />);
    expect(screen.queryByRole("button", { name: /Show only packages from/ })).toBeNull();
  });
});

describe("RepoBar selected repo marker", () => {
  it("marks the pressed repo beside its name with more than colour, and only that one", async () => {
    const repo = repoWithPackages();
    render(<Harness repos={REPOS} />);
    const button = screen.getByRole("button", {
      name: `Show only packages from ${repo.section_id}`,
    });
    expect(screen.queryByTestId("repo-filter-marker")).toBeNull();

    await userEvent.click(button);
    const marker = screen.getByTestId("repo-filter-marker");
    // Inside the button, beside the name; aria-pressed already says it.
    expect(button).toContainElement(marker);
    expect(marker).toHaveAttribute("aria-hidden", "true");
    expect(marker.querySelector("svg")).not.toBeNull();
    expect(button).toHaveClass("inspectah-repo-bar__filter--active");
    // The button's name stays the same; the marker adds nothing to it.
    expect(button).toHaveAccessibleName(`Show only packages from ${repo.section_id}`);

    await userEvent.click(button);
    expect(screen.queryByTestId("repo-filter-marker")).toBeNull();
    expect(button).not.toHaveClass("inspectah-repo-bar__filter--active");
  });
});
