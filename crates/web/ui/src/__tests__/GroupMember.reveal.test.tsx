/**
 * A global search pick of a package drawn only inside a package group: the
 * group opens and the member takes focus. Through the whole application
 * against the recorded view with a group; `fetch` is the only thing
 * replaced. A fleet's view has no package groups.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";
import health from "./fixtures/system-tuning/repos.health.json";
import groups from "./fixtures/system-tuning/repos.groups.json";
import groupedView from "../../e2e/fixtures/single-host/view-with-groups.json";

type View = typeof groupedView;

/** A member of every group in the view, past the first five shown. */
function withManyMembers(): View {
  const view = structuredClone(groupedView);
  const [group] = view.package_groups;
  for (let i = 0; i < 8; i++) {
    group.members.push({ ...group.members[0], name: `a-filler-${i}` });
  }
  return view;
}

function serve(view: View) {
  const routes: Record<string, unknown> = {
    "/api/health": health,
    "/api/groups": groups,
    "/api/view": view,
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) =>
      url in routes
        ? { ok: true, status: 200, json: async () => routes[url] }
        : { ok: false, status: 404, json: async () => ({ error: url }) },
    ),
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

describe("a search hit for a package drawn only in a group", () => {
  it.each(["packages", "system_tuning"])(
    "from %s, opens the group and focuses the member",
    async (section) => {
      window.location.hash = `#${section}`;
      serve(structuredClone(groupedView));
      render(<App />);
      await pick("mod_ssl");
      const member = await screen.findByTestId("group-member-mod_ssl");
      await waitFor(() => expect(member).toHaveFocus());
      expect(member).toHaveClass("inspectah-highlight");
      expect(screen.queryByTestId("package-row-mod_ssl.x86_64")).toBeNull();
    },
  );

  it("shows a member past the first five, each time it is picked", async () => {
    window.location.hash = "#packages";
    serve(withManyMembers());
    render(<App />);
    for (let round = 0; round < 2; round++) {
      await pick("mod_ssl");
      await waitFor(() => expect(screen.getByTestId("group-member-mod_ssl")).toHaveFocus());
      const group = within(screen.getByTestId("group-row-Web Server"));
      await userEvent.click(group.getByRole("button", { name: "Collapse group" }));
      expect(screen.queryByTestId("group-member-mod_ssl")).toBeNull();
    }
  });

  it("opens only the first of two groups that hold it", async () => {
    window.location.hash = "#packages";
    const view = structuredClone(groupedView);
    view.package_groups.push({ ...view.package_groups[0], name: "Zeta Server" });
    serve(view);
    render(<App />);
    await pick("mod_ssl");
    await waitFor(() => expect(screen.getByTestId("group-member-mod_ssl")).toHaveFocus());
    expect(
      within(screen.getByTestId("group-row-Zeta Server")).getByRole("button", {
        name: "Expand group",
      }),
    ).toBeVisible();
  });

  it("leaves the group closed for a package listed on its own", async () => {
    window.location.hash = "#packages";
    serve(structuredClone(groupedView));
    render(<App />);
    await pick("mod_security");
    await waitFor(() =>
      expect(screen.getByTestId("package-row-mod_security.x86_64")).toHaveFocus(),
    );
    expect(screen.queryByTestId("group-member-mod_ssl")).toBeNull();
  });
});
