/// <reference types="vite/client" />
/**
 * An RPM uploaded in an earlier page load, through the whole application.
 * The server marks an uploaded package both `uploaded` and
 * `repoless_cached`, so the row has to read the first flag to tell an
 * operator's upload from an RPM the host's dnf cache supplied. `fetch` is
 * the only thing replaced.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";

const FIXTURES = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/repos*.json",
  { eager: true },
);

function fixture(name: string): unknown {
  const entry = FIXTURES[`./fixtures/system-tuning/${name}.json`];
  if (!entry) throw new Error(`no recorded fixture ${name}.json`);
  return structuredClone(entry.default);
}

interface ViewPackage {
  entry: Record<string, unknown> & { name: string };
}

/**
 * The repo host's view, with tool-a uploaded by the operator and tool-b
 * found in the host's dnf cache, as the server reports each.
 */
function viewWith(toolA: Record<string, unknown>): { generation: number } {
  const view = fixture("repos.view") as {
    generation: number;
    packages: ViewPackage[];
  };
  for (const pkg of view.packages) {
    if (pkg.entry.name === "tool-a") {
      Object.assign(pkg.entry, {
        repoless_annotation: "No repo source: upload the RPM",
        ...toolA,
      });
    }
    if (pkg.entry.name === "tool-b") {
      Object.assign(pkg.entry, {
        repoless_annotation: "No repo source: cached RPM bundled",
        repoless_cached: true,
        cache_path: "/var/cache/dnf/tool-b-1.0-1.el9.x86_64.rpm",
      });
    }
  }
  return view;
}

const UPLOADED = {
  repoless_cached: true,
  uploaded: true,
  cache_path: "/uploads/tool-a-1.0-1.el9.x86_64.rpm",
};
const NOT_UPLOADED = { repoless_cached: false };

let routes: Record<string, unknown>;
const deletes: string[] = [];

function serve(view: unknown, afterDelete: unknown) {
  routes = {
    "/api/health": fixture("repos.health"),
    "/api/groups": fixture("repos.groups"),
    "/api/view": view,
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  deletes.length = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      if (url.startsWith("/api/upload-rpm/") && init?.method === "DELETE") {
        deletes.push(url);
        routes["/api/view"] = afterDelete;
        return { ok: true, status: 200, json: async () => ({}) };
      }
      if (!(url in routes)) {
        return { ok: false, status: 404, json: async () => ({ error: url }) };
      }
      return { ok: true, status: 200, json: async () => routes[url] };
    }),
  );
}

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  vi.unstubAllGlobals();
});

describe("an RPM uploaded before the page loaded", () => {
  it("reads as provided, with its removal control, beside a host-cache RPM", async () => {
    serve(viewWith(UPLOADED), viewWith(NOT_UPLOADED));
    render(<App />);

    const uploaded = await screen.findByTestId("package-row-tool-a.x86_64");
    expect(await within(uploaded).findByText("RPM provided")).toBeInTheDocument();
    expect(
      within(uploaded).getByRole("button", {
        name: "Remove uploaded RPM for tool-a.x86_64",
      }),
    ).toBeInTheDocument();
    expect(within(uploaded).queryByText("RPM from host cache")).toBeNull();

    const cached = screen.getByTestId("package-row-tool-b.x86_64");
    expect(within(cached).getByText("RPM from host cache")).toBeInTheDocument();
    expect(within(cached).queryByText("RPM provided")).toBeNull();
    expect(
      within(cached).queryByRole("button", { name: /Remove uploaded RPM/ }),
    ).toBeNull();
  });

  it("asks for an upload again once the server has removed it", async () => {
    serve(viewWith(UPLOADED), viewWith(NOT_UPLOADED));
    render(<App />);

    const row = await screen.findByTestId("package-row-tool-a.x86_64");
    await userEvent.click(
      await within(row).findByRole("button", {
        name: "Remove uploaded RPM for tool-a.x86_64",
      }),
    );
    expect(deletes).toEqual(["/api/upload-rpm/tool-a.x86_64"]);
    // The view the page loaded still says cached, for the upload; only the
    // server knows the package had no RPM before it.
    await waitFor(() =>
      expect(
        within(screen.getByTestId("package-row-tool-a.x86_64")).getByRole(
          "button",
          { name: "Upload RPM for tool-a.x86_64" },
        ),
      ).toBeInTheDocument(),
    );
    expect(
      within(screen.getByTestId("package-row-tool-a.x86_64")).queryByText(
        "RPM from host cache",
      ),
    ).toBeNull();
    expect(
      within(screen.getByTestId("package-row-tool-b.x86_64")).getByText(
        "RPM from host cache",
      ),
    ).toBeInTheDocument();
  });
});
