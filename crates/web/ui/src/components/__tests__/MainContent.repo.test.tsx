/**
 * Covers § 8.12's phase 0 activation block for the single-host mount, as
 * the repo ownership spec's § 5.5 amends it: the live RepoBar, mounted by
 * MainContent, reads the repo Switch from the decision (`kept`) and the
 * carriage, and posts the direction they derive, which the server never
 * refuses, through `handleRepoToggle`.
 *
 * Unlike MainContent.ungroup.test.tsx, `applyOp` here is a *stateful* fake,
 * not `vi.fn()`: a case asserting only that the op fired would not catch the
 * historical-direction bug this task fixes, since both the old and new code
 * call `applyOp` at least once. The fake applies the Repo arm of § 5.3 of
 * the repo ownership spec (exclude every member, or put back what the
 * exclude found, and set `kept`; reject an include of a kept repo, and an
 * exclude that moves nothing, with a 422) and an
 * accepted package-level `SetInclude` (moves its own member and the repo's
 * count, leaves `kept` alone), so the test can tell which direction the UI
 * actually posted and whether the server accepted it.
 */
import { recordedPackage } from "../../test-utils/recordedRows";
import { useState } from "react";
import { describe, it, expect, vi } from "vitest";
import {
  render,
  screen,
  fireEvent,
  waitFor,
  within,
} from "@testing-library/react";
import { MainContent } from "../MainContent";
import type { MainContentProps } from "../MainContent";
import type {
  RefinedPackage,
  RefinementOp,
  RepoGroupInfo,
  ViewResponse,
} from "../../api/types";
import { ApiError } from "../../api/types";
import * as client from "../../api/client";
import { emptyView } from "../../test-utils/emptyView";

vi.mock("../../api/client", () => ({
  ungroupGroup: vi.fn(),
  applyOp: vi.fn(),
  fetchView: vi.fn(),
}));

// --- Fixtures ---

/** One "vendor" repo with two effective (actionable, unlocked) members. */
function makeVendorRepo(overrides: Partial<RepoGroupInfo> = {}): RepoGroupInfo {
  return {
    section_id: "vendor",
    provenance: "verified",
    is_distro: false,
    tier: "third_party",
    package_count: 2,
    listed_count: 2,
    listed_included: 2,
    dependency_count: 0,
    control: "full",
    kept: true,
    carriage_count: 0,
    carriage_included: 0,
    owns: [],
    ...overrides,
  };
}

function makeMemberPackage(
  name: string,
  include: boolean,
): RefinedPackage {
  return {
    ...recordedPackage(),
    entry: { ...recordedPackage().entry, name, version: "1.0", release: "1", arch: "x86_64", state: "added", disposition: { kind: "decided", include, edited: false }, source_repo: "vendor" },
    triage: {
      triage: { mode: "single_host", baseline: null },
      primary_reason: "package_baseline_match",
      annotations: [],
    },
  };
}

function makeView(repo: RepoGroupInfo): ViewResponse {
  return emptyView({
    packages: [makeMemberPackage("a", true), makeMemberPackage("b", true)],
    repo_groups: [repo],
  });
}

// --- Stateful fake for applyOp: § 3.2's Repo arm, in one line ---

function makeFakeApi(initialView: ViewResponse) {
  const view: ViewResponse = structuredClone(initialView);
  const opsLog: RefinementOp[] = [];
  const calls: RefinementOp[] = [];
  /** Whether each package was included when its repo was excluded. */
  const before = new Map<string, boolean>();

  function findRepo(sectionId: string): RepoGroupInfo | undefined {
    return view.repo_groups.find((r) => r.section_id === sectionId);
  }

  async function applyOp(op: RefinementOp): Promise<ViewResponse> {
    calls.push(op);
    if (op.op !== "SetInclude") {
      throw new Error(`fake does not support op: ${op.op}`);
    }
    const { item_id, include } = op.target;

    if (item_id.kind === "Repo") {
      const repo = findRepo(item_id.key.path);
      if (!repo) throw new Error(`unknown repo: ${item_id.key.path}`);
      const alreadyHolds = include
        ? repo.kept
        : !repo.kept && repo.listed_included === 0;
      if (alreadyHolds) {
        throw new ApiError(422, {
          error: `nothing to change: ${item_id.key.path}`,
        });
      }
      for (const pkg of view.packages) {
        if (
          pkg.entry.source_repo === repo.section_id &&
          pkg.entry.disposition.kind === "decided"
        ) {
          const id = pkg.entry.name;
          if (!include) before.set(id, pkg.entry.disposition.include);
          pkg.entry.disposition = {
            kind: "decided",
            include: include
              ? pkg.entry.disposition.include || (before.get(id) ?? false)
              : false,
            edited: true,
          };
        }
      }
      repo.listed_included = view.packages.filter(
        (p) =>
          p.entry.disposition.kind === "decided" && p.entry.disposition.include,
      ).length;
      repo.kept = include;
      opsLog.push(op);
      return structuredClone(view);
    }

    if (item_id.kind === "Package") {
      const pkg = view.packages.find(
        (p) =>
          p.entry.name === item_id.key.name && p.entry.arch === item_id.key.arch,
      );
      if (!pkg) throw new Error(`unknown package: ${item_id.key.name}`);
      const wasIncluded =
        pkg.entry.disposition.kind === "decided" &&
        pkg.entry.disposition.include;
      pkg.entry.disposition = { kind: "decided", include, edited: true };
      const repo = findRepo(pkg.entry.source_repo);
      if (repo && wasIncluded !== include) {
        repo.listed_included += include ? 1 : -1;
      }
      opsLog.push(op);
      return structuredClone(view);
    }

    throw new Error(`fake does not support target: ${item_id.kind}`);
  }

  return {
    applyOp,
    repo: (sectionId: string) => findRepo(sectionId),
    opsLog: () => opsLog,
    lastPayload: () => calls[calls.length - 1],
  };
}

// --- Harness: MainContent is a controlled component, so a thin wrapper
// owns viewData and feeds applyOp's resolved view back through onViewUpdate,
// the way App.tsx's parent state does in production. ---

function Harness({
  initialView,
  onMutationError,
}: {
  initialView: ViewResponse;
  onMutationError: MainContentProps["onMutationError"];
}) {
  const [viewData, setViewData] = useState(initialView);
  return (
    <MainContent
      activeSection="packages"
      loading={false}
      viewData={viewData}
      sections={null}
      onViewUpdate={setViewData}
      onMutationError={onMutationError}
      sectionSearchOpen={false}
      onSectionSearchClose={vi.fn()}
    />
  );
}

async function excludeMemberRow(nameArch: string) {
  fireEvent.click(screen.getByRole("checkbox", { name: nameArch }));
  await waitFor(() => {
    expect(screen.getByRole("checkbox", { name: nameArch })).toHaveProperty(
      "checked",
      false,
    );
  });
}

/**
 * Scoped to ExcludedZone, not the whole document: a disabled repo's members
 * only have a checkbox there today, but the assertion should say that's
 * where it clicked rather than relying on it being the only checkbox with
 * this name in the document.
 */
async function includeExcludedZoneMember(nameArch: string) {
  const zone = () => within(screen.getByTestId("excluded-zone"));
  fireEvent.click(zone().getByRole("checkbox", { name: nameArch }));
  await waitFor(() => {
    expect(zone().getByRole("checkbox", { name: nameArch })).toHaveProperty(
      "checked",
      true,
    );
  });
}

describe("RepoBar's Switch in MainContent reads the decision and the files it carries", () => {
  it("state (a): kept with a member excluded, then off and on again", async () => {
    const initialView = makeView(makeVendorRepo());
    const fake = makeFakeApi(initialView);
    vi.mocked(client.applyOp).mockImplementation(fake.applyOp);
    const onMutationError = vi.fn();

    render(
      <Harness initialView={initialView} onMutationError={onMutationError} />,
    );

    // Reach the state through the mounted member row, not fixture surgery.
    await excludeMemberRow("b.x86_64");
    expect(fake.repo("vendor")).toMatchObject({
      kept: true,
      listed_count: 2,
      listed_included: 1,
    });
    const REPO = { kind: "Repo", key: { path: "vendor" } };
    expect(screen.getByRole("switch")).toBeChecked();
    expect(screen.getByText("1 of 2 packages")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("switch"));
    await waitFor(() =>
      expect(fake.lastPayload()).toEqual({
        op: "SetInclude",
        target: { item_id: REPO, include: false },
      }),
    );
    await waitFor(() => expect(screen.getByRole("switch")).not.toBeChecked());
    expect(screen.getByText("2 packages, excluded in refine")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("switch"));
    await waitFor(() =>
      expect(fake.lastPayload()).toEqual({
        op: "SetInclude",
        target: { item_id: REPO, include: true },
      }),
    );
    await waitFor(() => expect(screen.getByRole("switch")).toBeChecked());
    expect(onMutationError).not.toHaveBeenCalled();
    expect(fake.opsLog()).toHaveLength(3); // one package op, two repo ops
    expect(screen.getByText("1 of 2 packages")).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "b.x86_64" })).not.toBeChecked();
  });

  it("state (b): excluded with both members individually included, then kept again", async () => {
    // PackageList's `disabledRepos` split (`PackageList.tsx`) routes an
    // excluded repo's members into ExcludedZone, which wires per-row
    // checkboxes through the same `onToggle` the normal zone uses, so each
    // member stays individually clickable while the repo stays excluded.
    const initialView = makeView(makeVendorRepo());
    const fake = makeFakeApi(initialView);
    vi.mocked(client.applyOp).mockImplementation(fake.applyOp);
    const onMutationError = vi.fn();

    render(
      <Harness initialView={initialView} onMutationError={onMutationError} />,
    );

    // Exclude the repo via the Switch, then re-include each member
    // individually through its row in ExcludedZone.
    fireEvent.click(screen.getByRole("switch"));
    await waitFor(() => expect(screen.getByRole("switch")).not.toBeChecked());
    expect(fake.repo("vendor")).toMatchObject({
      kept: false,
      listed_included: 0,
    });

    await includeExcludedZoneMember("a.x86_64");
    await includeExcludedZoneMember("b.x86_64");
    expect(fake.repo("vendor")).toMatchObject({
      kept: false,
      listed_count: 2,
      listed_included: 2,
    });
    // The decision is still excluded, so the switch reads off and says so,
    // and the include it posts moves the decision: the server accepts it.
    expect(screen.getByRole("switch")).not.toBeChecked();
    expect(
      screen.getByText("2 of 2 packages, excluded in refine"),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("switch"));
    await waitFor(() =>
      expect(fake.lastPayload()).toEqual({
        op: "SetInclude",
        target: {
          item_id: { kind: "Repo", key: { path: "vendor" } },
          include: true,
        },
      }),
    );
    expect(onMutationError).not.toHaveBeenCalled();
    expect(fake.opsLog()).toHaveLength(4); // repo exclude, two member includes, repo include
    await waitFor(() => expect(screen.getByRole("switch")).toBeChecked());
    expect(screen.getByRole("switch")).toHaveAccessibleName("vendor: 2 packages");
    expect(fake.repo("vendor")).toMatchObject({
      kept: true,
      listed_included: 2,
    });
  });

  it("shows a 422 nothing to change on the row as information and refetches the view", async () => {
    // A stale view: the client thinks the repo is excluded, the server has
    // it kept with everything carried.
    const stale = makeView(
      makeVendorRepo({ kept: false, listed_included: 0 }),
    );
    const fresh = makeView(makeVendorRepo());
    vi.mocked(client.applyOp).mockRejectedValue(
      new ApiError(422, {
        error:
          "nothing to change: repo 'vendor' is already kept, with its files and keys carried",
      }),
    );
    vi.mocked(client.fetchView).mockResolvedValue(fresh);
    const onMutationError = vi.fn();

    render(<Harness initialView={stale} onMutationError={onMutationError} />);
    expect(screen.getByRole("switch")).not.toBeChecked();
    fireEvent.click(screen.getByRole("switch"));

    const notice = await screen.findByTestId("repo-failure-vendor");
    expect(notice).toHaveTextContent(
      "Nothing to change: repo 'vendor' is already kept, with its files and keys carried.",
    );
    expect(notice.className).toMatch(/info/);
    await waitFor(() => expect(screen.getByRole("switch")).toBeChecked());
    expect(client.fetchView).toHaveBeenCalledTimes(1);

    fireEvent.click(
      screen.getByRole("button", {
        name: "Dismiss the message for repo vendor",
      }),
    );
    expect(screen.queryByTestId("repo-failure-vendor")).toBeNull();
  });
});
