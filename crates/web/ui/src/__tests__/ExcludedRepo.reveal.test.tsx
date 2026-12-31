/**
 * A global search pick of a package whose repository was excluded: its row
 * is under "From excluded repos", which starts collapsed at 50 packages.
 * On a single host and on a fleet, through the whole application against
 * recorded views (`e2e/fixtures/sequences/`). `fetch` is the only thing
 * replaced.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";
import type { AggregateItem, AggregateViewResponse } from "../api/types";
import singleHealth from "./fixtures/system-tuning/repos.health.json";
import groups from "./fixtures/system-tuning/repos.groups.json";
import singleView from "../../e2e/fixtures/sequences/repo-epel-single-host/01-after-exclude.json";
import fleetHealth from "../../e2e/fixtures/aggregate/health.json";
import fleetView from "../../e2e/fixtures/sequences/repo-disagree/01-after-exclude.json";

/** Enough packages for the area to start collapsed. */
const COLLAPSING_COUNT = 60;

interface RepoGroup {
  section_id: string;
  is_distro: boolean;
  kept: boolean;
}
interface View {
  repo_groups: RepoGroup[];
}

/** `view` with copies of one excluded row until the area starts collapsed. */
function withManySingle(view: typeof singleView): View {
  const htop = view.packages.find((p) => p.entry.name === "htop")!;
  for (let i = 0; i < COLLAPSING_COUNT; i++) {
    const copy = structuredClone(htop);
    copy.entry.name = `filler-${i}`;
    view.packages.push(copy);
  }
  return view;
}

function itemKey(row: AggregateItem): { name: string } {
  return (row.item_id as { key: { name: string } }).key;
}

function withManyFleet(view: typeof fleetView): View {
  const section = (view as unknown as AggregateViewResponse).sections.find(
    (s) => s.id === "packages",
  )!;
  const rows = section.zones!.near_consensus.items;
  const tools = rows.find((r) => itemKey(r).name === "vendor-tools")!;
  for (let i = 0; i < COLLAPSING_COUNT; i++) {
    const copy = structuredClone(tools);
    itemKey(copy).name = `filler-${i}`;
    rows.push(copy);
  }
  return view;
}

const PAGES = [
  {
    page: "single host",
    health: singleHealth as unknown,
    viewRoute: "/api/view",
    view: (): View => structuredClone(singleView),
    manyView: (): View => withManySingle(structuredClone(singleView)),
    repo: "epel",
    query: "htop",
    target: "htop.x86_64",
  },
  {
    page: "fleet",
    health: fleetHealth as unknown,
    viewRoute: "/api/aggregate/view",
    view: (): View => structuredClone(fleetView),
    manyView: (): View => withManyFleet(structuredClone(fleetView)),
    repo: "vendor",
    query: "vendor-tools",
    target: "vendor-tools.x86_64",
  },
];

let routes: Record<string, unknown>;

function serve(page: (typeof PAGES)[number], view: View, afterUndo?: View) {
  routes = {
    "/api/health": page.health,
    "/api/groups": groups,
    [page.viewRoute]: view,
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      if (url === "/api/undo" && afterUndo !== undefined) {
        routes[page.viewRoute] = afterUndo;
        return { ok: true, status: 200, json: async () => afterUndo };
      }
      if (!(url in routes)) {
        return { ok: false, status: 404, json: async () => ({ error: url }) };
      }
      return { ok: true, status: 200, json: async () => routes[url] };
    }),
  );
}

async function pick(query: string) {
  const user = userEvent.setup();
  await user.type(await screen.findByLabelText("Search all sections"), query);
  await user.keyboard("{Enter}");
}

beforeEach(() => {
  // jsdom has no layout; the reveal scrolls before it focuses.
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  vi.unstubAllGlobals();
  window.location.hash = "";
});

describe.each(PAGES)("a search hit from an excluded repository, $page", (page) => {
  it.each(["packages", "system_tuning"])("from %s, focuses its checkbox", async (section) => {
    window.location.hash = `#${section}`;
    serve(page, page.view());
    render(<App />);
    await pick(page.query);
    await waitFor(() =>
      expect(screen.getByRole("checkbox", { name: page.target })).toHaveFocus(),
    );
  });

  it("opens the area when it is collapsed, each time it is picked", async () => {
    window.location.hash = "#system_tuning";
    serve(page, page.manyView());
    render(<App />);
    for (let round = 0; round < 2; round++) {
      await pick(page.query);
      await waitFor(() =>
        expect(screen.getByRole("checkbox", { name: page.target })).toHaveFocus(),
      );
      await userEvent.click(screen.getByRole("button", { name: /^Hide \d+ excluded$/ }));
      expect(screen.getByRole("button", { name: /^Show \d+ excluded$/ })).toBeVisible();
    }
  });

  it("does not wait for a row that is not there and take focus later", async () => {
    window.location.hash = "#packages";
    // The area is not drawn for a distribution's repository alone, so the
    // package has a search entry and no row until the repository is back.
    const rowless = page.view();
    const restored = page.view();
    for (const [view, change] of [
      [rowless, { is_distro: true }],
      [restored, { kept: true }],
    ] as const) {
      Object.assign(view.repo_groups.find((r) => r.section_id === page.repo)!, change);
    }
    serve(page, rowless, restored);
    render(<App />);
    await pick(page.query);
    // Past the frame or timer that looks for the row.
    await new Promise((resolve) => setTimeout(resolve, 50));

    fireEvent.keyDown(document, { key: "z", ctrlKey: true });
    const row = await screen.findByTestId(`package-row-${page.target}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(row).not.toContainElement(document.activeElement as HTMLElement);
  });
});
