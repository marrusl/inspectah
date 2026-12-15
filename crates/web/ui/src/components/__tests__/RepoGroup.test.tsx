import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { RepoGroup } from "../RepoGroup";
import type { RepoGroupInfo } from "../../api/types";

const baseRepo: RepoGroupInfo = {
  section_id: "epel",
  provenance: "verified",
  is_distro: false,
  tier: "third_party",
  package_count: 5,
  effective_member_count: 5,
  effective_included: 2,
  effective_unlisted: 0,
  control: "full",
  kept: true,
  carriage_count: 0,
  carriage_included: 0,
  owns: [],
};

/** Factory for a toggleable baseline repo fixture, overridable per test. */
function repo(overrides: Partial<RepoGroupInfo>): RepoGroupInfo {
  return { ...baseRepo, ...overrides };
}

describe("RepoGroup", () => {
  it("renders header with repo name", () => {
    render(
      <RepoGroup repo={baseRepo} defaultExpanded={true}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    expect(screen.getByText("epel")).toBeInTheDocument();
  });

  it("shows children when defaultExpanded is true", () => {
    render(
      <RepoGroup repo={baseRepo} defaultExpanded={true}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    expect(screen.getByTestId("child")).toBeVisible();
  });

  it("hides children when defaultExpanded is false", () => {
    render(
      <RepoGroup repo={baseRepo} defaultExpanded={false}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    expect(screen.queryByTestId("child")).not.toBeInTheDocument();
  });

  it("toggles expansion on chevron click", async () => {
    render(
      <RepoGroup repo={baseRepo} defaultExpanded={false}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    expect(screen.queryByTestId("child")).not.toBeInTheDocument();

    const chevron = screen
      .getByTestId("repo-group-epel")
      .querySelector(".inspectah-repo-group-header__chevron")!;
    await userEvent.click(chevron as HTMLElement);
    expect(screen.getByTestId("child")).toBeVisible();
  });

  it("toggles expansion on Enter key", async () => {
    render(
      <RepoGroup repo={baseRepo} defaultExpanded={false}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    const header = screen.getByTestId("repo-group-epel");
    header.focus();
    await userEvent.keyboard("{Enter}");
    expect(screen.getByTestId("child")).toBeVisible();
  });

  it("does NOT toggle expansion on Space key", async () => {
    render(
      <RepoGroup repo={baseRepo} defaultExpanded={false}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    const header = screen.getByTestId("repo-group-epel");
    header.focus();
    await userEvent.keyboard(" ");
    expect(screen.queryByTestId("child")).not.toBeInTheDocument();
  });

  it("force-expands when forceExpanded is true regardless of user toggle", async () => {
    const { rerender } = render(
      <RepoGroup repo={baseRepo} defaultExpanded={false}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    expect(screen.queryByTestId("child")).not.toBeInTheDocument();

    rerender(
      <RepoGroup repo={baseRepo} defaultExpanded={false} forceExpanded={true}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    expect(screen.getByTestId("child")).toBeVisible();
  });

  it("calls onRepoToggle when switch is clicked", async () => {
    const onRepoToggle = vi.fn();
    render(
      <RepoGroup
        repo={baseRepo}
        defaultExpanded={true}
        onRepoToggle={onRepoToggle}
      >
        <div>content</div>
      </RepoGroup>,
    );
    const toggle = screen.getByRole("switch", {
      name: "epel: 2 of 5 packages included",
    });
    await userEvent.click(toggle);
    // Two of five members included: the switch reads off and posts include.
    expect(onRepoToggle).toHaveBeenCalledWith("epel", true);
  });

  it("does not show toggle for distro repos", () => {
    const distroRepo: RepoGroupInfo = {
      ...baseRepo,
      section_id: "baseos",
      is_distro: true,
      control: "none",
    };
    render(
      <RepoGroup repo={distroRepo} defaultExpanded={true}>
        <div>content</div>
      </RepoGroup>,
    );
    expect(screen.queryByRole("switch")).not.toBeInTheDocument();
  });

  it("says an excluded repo is excluded in refine, with no strike-through", () => {
    const excludedRepo: RepoGroupInfo = {
      ...baseRepo,
      kept: false,
      effective_included: 0,
    };
    render(
      <RepoGroup repo={excludedRepo} defaultExpanded={false}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    expect(screen.getByText("epel").style.textDecoration).toBe("");
    expect(
      screen.getByRole("switch", {
        name: "epel: 5 packages excluded, excluded in refine",
      }),
    ).not.toBeChecked();
  });

  it("gives a carriage-only distro row its badge and a switch for its files", async () => {
    const onRepoToggle = vi.fn();
    render(
      <RepoGroup
        repo={repo({
          section_id: "baseos",
          is_distro: true,
          tier: "distro",
          control: "carriage_only",
          carriage_count: 2,
          carriage_included: 2,
          owns: [
            "/etc/pki/rpm-gpg/RPM-GPG-KEY-company",
            "/etc/yum.repos.d/company.repo",
          ],
        })}
        defaultExpanded={false}
        onRepoToggle={onRepoToggle}
      >
        <div>content</div>
      </RepoGroup>,
    );
    expect(screen.getByText("always included")).toBeInTheDocument();
    const sw = screen.getByRole("switch", {
      name: "baseos: repo files 2 of 2 carried; switch moves files and keys only, packages unchanged",
    });
    // Members are mixed (2 of 5) and do not count for a carriage-only switch.
    expect(sw).toBeChecked();
    await userEvent.click(sw);
    expect(onRepoToggle).toHaveBeenCalledWith("baseos", false);
  });

  it("shows infoCount in collapsed header when provided", () => {
    render(
      <RepoGroup repo={baseRepo} defaultExpanded={false} infoCount={3}>
        <div>content</div>
      </RepoGroup>,
    );
    expect(screen.getByText("3 informational")).toBeInTheDocument();
  });

  it("shows summaryText in collapsed header when provided", () => {
    render(
      <RepoGroup
        repo={baseRepo}
        defaultExpanded={false}
        summaryText="No action needed"
      >
        <div>content</div>
      </RepoGroup>,
    );
    expect(screen.getByText("No action needed")).toBeInTheDocument();
  });

  it("wraps children in a role='rowgroup' container with matching id", () => {
    render(
      <RepoGroup repo={baseRepo} defaultExpanded={true}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    const group = document.getElementById("repo-group-content-epel");
    expect(group).toBeTruthy();
    expect(group).toHaveAttribute("role", "rowgroup");
    expect(group).toHaveAttribute("aria-label", "epel packages");
  });

  it("focus stays on repo header after expand/collapse cycle", async () => {
    render(
      <RepoGroup repo={baseRepo} defaultExpanded={false}>
        <div data-testid="child">content</div>
      </RepoGroup>,
    );
    const header = screen.getByTestId("repo-group-epel");
    header.focus();
    expect(document.activeElement).toBe(header);
    await userEvent.keyboard("{Enter}");
    expect(document.activeElement).toBe(header);
    await userEvent.keyboard("{Enter}");
    expect(document.activeElement).toBe(header);
  });

  it.each(["disabled", "stale"] as const)(
    "renders no switch and the state text for %s",
    (provenance) => {
      render(
        <RepoGroup
          repo={repo({
            provenance,
            control: "none",
            effective_member_count: 2,
            effective_included: 1,
          })}
          defaultExpanded={true}
        >
          <div>content</div>
        </RepoGroup>,
      );
      expect(screen.queryByRole("switch")).toBeNull();
      expect(
        screen.getByText(
          provenance === "disabled"
            ? "disabled on host"
            : "repo id not found in any .repo file",
        ),
      ).toBeInTheDocument();
      const header = screen.getByTestId("repo-group-epel");
      expect(header).toHaveAttribute("aria-describedby", "repo-state-epel");
    },
  );

  it("renders no switch for a verified repo with no effective member", () => {
    render(
      <RepoGroup
        repo={repo({
          provenance: "verified",
          control: "none",
          effective_member_count: 0,
          effective_included: 0,
        })}
        defaultExpanded={true}
      >
        <div>content</div>
      </RepoGroup>,
    );
    expect(screen.queryByRole("switch")).toBeNull();
    expect(
      screen.getByText("nothing to decide: no package to change and no file or key the export can carry"),
    ).toBeInTheDocument();
  });

  it("keeps the switch for verified and incomplete with members", () => {
    render(
      <RepoGroup
        repo={repo({
          provenance: "incomplete",
          effective_member_count: 2,
          effective_included: 2,
        })}
        defaultExpanded={true}
      >
        <div>content</div>
      </RepoGroup>,
    );
    expect(screen.getByRole("switch")).toBeInTheDocument();
    expect(
      screen.getByText("repo definition incomplete"),
    ).toBeInTheDocument();
  });

  it("names a repo with an empty name in its header", () => {
    render(
      <RepoGroup
        repo={repo({
          section_id: "",
          provenance: "unknown",
          control: "none",
          effective_member_count: 0,
          effective_included: 0,
        })}
        defaultExpanded={true}
      >
        <div>content</div>
      </RepoGroup>,
    );
    expect(screen.getByTestId("repo-group-")).toHaveTextContent("Unknown repository");
  });

  it("renders no switch for unknown provenance, with the commandline title swap", () => {
    render(
      <RepoGroup
        repo={repo({
          section_id: "@commandline",
          provenance: "unknown",
          control: "none",
          effective_member_count: 0,
          effective_included: 0,
        })}
        defaultExpanded={true}
      >
        <div>content</div>
      </RepoGroup>,
    );
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.getByText("Local / Manual installs")).toBeInTheDocument();
    expect(
      screen.getByText("installed outside any repo"),
    ).toBeInTheDocument();
  });

  it("shows 'always included' state text for distro repos", () => {
    render(
      <RepoGroup
        repo={repo({ section_id: "baseos", is_distro: true, control: "none" })}
        defaultExpanded={true}
      >
        <div>content</div>
      </RepoGroup>,
    );
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.getByText("always included")).toBeInTheDocument();
  });
});
