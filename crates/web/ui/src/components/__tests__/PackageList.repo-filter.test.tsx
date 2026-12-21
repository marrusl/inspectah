import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, it, expect, vi } from "vitest";
import { PackageList, type PackageListPackage } from "../PackageList";
import type { GroupInfo, RepoGroupInfo, ViewResponse } from "../../api/types";
import { singleHostPackages } from "../singleHostPackages";
import singleHostView from "../../../e2e/fixtures/single-host/view.json";

const VIEW = singleHostView as unknown as ViewResponse;
const PACKAGES: PackageListPackage[] = singleHostPackages(structuredClone(VIEW.packages));
const BASEOS = "rhel-9-for-x86_64-baseos-rpms";
const APPSTREAM = "rhel-9-for-x86_64-appstream-rpms";

function namesShown(): string[] {
  const zone = screen.getByTestId("individual-packages-zone");
  return within(zone)
    .queryAllByTestId(/^package-row-/)
    .map((row) => row.getAttribute("data-testid")!.replace("package-row-", ""));
}

function renderList(props: Partial<Parameters<typeof PackageList>[0]> = {}) {
  return render(
    <PackageList
      mode="single"
      packages={PACKAGES}
      repoGroups={VIEW.repo_groups}
      onToggle={vi.fn()}
      onRepoToggle={vi.fn()}
      {...props}
    />,
  );
}

describe("PackageList repo filter", () => {
  it("lists only the chosen repo's packages and says so", () => {
    const expected = PACKAGES.filter((p) => p.source_repo === BASEOS).map((p) => p.name);
    renderList({ repoFilter: BASEOS, onClearRepoFilter: vi.fn() });
    expect(namesShown().sort()).toEqual([...expected].sort());
    expect(screen.getByTestId("package-list-summary")).toHaveTextContent(
      `${expected.length} packages from ${BASEOS}`,
    );
  });

  it("names the @commandline filter as the repo bar does", () => {
    const local = { ...PACKAGES[0], source_repo: "@commandline" };
    renderList({ packages: [local], repoFilter: "@commandline", onClearRepoFilter: vi.fn() });
    expect(screen.getByTestId("package-list-summary")).toHaveTextContent(
      "1 package from Local / Manual installs",
    );
  });

  it("clears from a visible control", async () => {
    const onClear = vi.fn();
    renderList({ repoFilter: APPSTREAM, onClearRepoFilter: onClear });
    await userEvent.click(screen.getByRole("button", { name: "Show all repos" }));
    expect(onClear).toHaveBeenCalledTimes(1);
  });

  it("combines with the section search: both must match", () => {
    const target = PACKAGES.find((p) => p.source_repo === BASEOS)!;
    const query = target.name.split(".")[0];
    renderList({ repoFilter: APPSTREAM, onClearRepoFilter: vi.fn(), searchQuery: query });
    expect(namesShown()).not.toContain(target.name);
  });

  it("names a package's repo when the scan could not", () => {
    const unnamed = PACKAGES.find((p) => p.source_repo === "");
    expect(unnamed).toBeDefined();
    renderList();
    const row = screen
      .getAllByTestId(/^package-row-/)
      .find((r) => r.getAttribute("data-testid")!.startsWith(`package-row-${unnamed!.name}`));
    expect(within(row!).getByTestId("repo-text")).toHaveTextContent("Unknown repository");
  });

  it("lists every repo's packages with no filter", () => {
    renderList();
    expect(namesShown()).toHaveLength(PACKAGES.length);
    expect(screen.queryByRole("button", { name: "Show all repos" })).toBeNull();
  });

  it("keeps a group only when one of its members comes from the repo", () => {
    const member = PACKAGES.find((p) => p.source_repo === BASEOS)!;
    const bare = member.name.slice(0, member.name.lastIndexOf("."));
    const group = (name: string, members: string[]): GroupInfo =>
      ({
        name,
        member_count: members.length,
        effective_member_count: members.length,
        effective_included: members.length,
        added_count: members.length,
        render_state: "renderable",
        optional_spillover_count: 0,
        members: members.map((m) => ({
          name: m,
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        })),
      }) as unknown as GroupInfo;
    renderList({
      repoFilter: BASEOS,
      onClearRepoFilter: vi.fn(),
      packageGroups: [group("Has baseos", [bare]), group("Elsewhere", ["not-installed"])],
    });
    const zone = screen.getByTestId("groups-zone");
    expect(within(zone).getByText("Has baseos")).toBeInTheDocument();
    expect(within(zone).queryByText("Elsewhere")).toBeNull();
  });
});

describe("PackageList search over excluded repos", () => {
  // A third-party repo whose switch excluded it and its packages: they are
  // listed under From excluded repos, not with the rest.
  const EXCLUDED = "third-party-rpms";
  const excludedRepo: RepoGroupInfo = {
    ...VIEW.repo_groups.find((r) => r.section_id === BASEOS)!,
    section_id: EXCLUDED,
    is_distro: false,
    tier: "third_party",
    control: "full",
    kept: false,
    package_count: 2,
  };
  const template = PACKAGES[0];
  const fromExcluded: PackageListPackage[] = ["widget.x86_64", "gadget.x86_64"].map(
    (name) => ({ ...structuredClone(template), name, source_repo: EXCLUDED }),
  );

  it.each(["single", "aggregate"] as const)(
    "%s: the section search narrows the excluded repo's packages too",
    (mode) => {
      renderList({
        mode,
        packages: [...PACKAGES, ...fromExcluded],
        repoGroups: [...VIEW.repo_groups, excludedRepo],
        searchQuery: "widget",
      });
      const zone = screen.getByTestId("excluded-zone");
      expect(zone).toHaveTextContent("1 package");
      expect(zone).toHaveTextContent("widget.x86_64");
      expect(zone).not.toHaveTextContent("gadget.x86_64");
    },
  );

  it.each(["single", "aggregate"] as const)(
    "%s: an excluded repo chosen in the repo bar and a query neither package matches lists none",
    (mode) => {
      renderList({
        mode,
        packages: [...PACKAGES, ...fromExcluded],
        repoGroups: [...VIEW.repo_groups, excludedRepo],
        repoFilter: EXCLUDED,
        onClearRepoFilter: vi.fn(),
        searchQuery: "no-such-package",
      });
      expect(namesShown()).toEqual([]);
      const zone = screen.getByTestId("excluded-zone");
      expect(zone).toHaveTextContent("0 packages");
      expect(zone).not.toHaveTextContent(/widget|gadget/);
    },
  );

  it.each(["single", "aggregate"] as const)(
    "%s: a repo and a query that does not match it list nothing",
    (mode) => {
      const target = PACKAGES.find((p) => p.source_repo === BASEOS)!;
      renderList({
        mode,
        repoFilter: APPSTREAM,
        onClearRepoFilter: vi.fn(),
        searchQuery: target.name.split(".")[0],
      });
      expect(namesShown()).not.toContain(target.name);
    },
  );
});
