/// <reference types="vite/client" />
/**
 * The two Storage sections through the application (storage mounts spec
 * § 7): where focus lands when either opens, and the number key that
 * reaches them.
 *
 * Mounts `App` against the bodies the real router returns for the
 * recorded `mounts` and `row-families` sessions
 * (`crates/web/tests/system_tuning_fixtures_test.rs`). `fetch` is the only
 * thing replaced.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";

const FIXTURES = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/*.json",
  { eager: true },
);

function fixture(name: string): unknown {
  const entry = FIXTURES[`./fixtures/system-tuning/${name}.json`];
  if (!entry) throw new Error(`no recorded fixture ${name}.json`);
  return entry.default;
}

/** Answer the client's requests from one recorded session. */
function serveSession(session: string) {
  const routes: Record<string, unknown> = {
    "/api/health": fixture(`${session}.health`),
    "/api/groups": fixture(`${session}.groups`),
    "/api/view": fixture(`${session}.view`),
    "/api/snapshot/sections": fixture(`${session}.sections`),
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      if (!(url in routes)) {
        return { ok: false, status: 404, json: async () => ({ error: url }) };
      }
      return { ok: true, status: 200, json: async () => routes[url] };
    }),
  );
}

async function sidebar() {
  return screen.findByRole("navigation", { name: "Sections" });
}

/** jsdom's storage is shared by every test; each starts with an empty one. */
function stubLocalStorage() {
  const store = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => store.get(key) ?? null,
    setItem: (key: string, value: string) => void store.set(key, value),
    removeItem: (key: string) => void store.delete(key),
    clear: () => store.clear(),
    key: () => null,
    get length() {
      return store.size;
    },
  });
}

beforeEach(() => {
  stubLocalStorage();
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("Storage sections in the app", () => {
  it("focuses the Mount points heading from the sidebar, then Tab reaches the first detail button", async () => {
    serveSession("mounts");
    render(<App />);
    const nav = await sidebar();
    await userEvent.click(await within(nav).findByRole("link", { name: "Mount points" }));
    const heading = await screen.findByRole("heading", { level: 2, name: "Mount points" });
    await waitFor(() => expect(heading).toHaveFocus());
    await userEvent.tab();
    const fstab = screen.getByRole("list", { name: "fstab entries context items" });
    const firstButton = within(fstab).getAllByRole("button")[0];
    expect(firstButton).toHaveFocus();
    expect(firstButton).toHaveAttribute("aria-expanded", "false");
  });

  it("focuses the /var directories heading from the sidebar", async () => {
    serveSession("row-families");
    render(<App />);
    const nav = await sidebar();
    await userEvent.click(await within(nav).findByRole("link", { name: "/var directories" }));
    const heading = await screen.findByRole("heading", { level: 2, name: "/var directories" });
    await waitFor(() => expect(heading).toHaveFocus());
  });

  it("opens Mount points on key 6 with the Storage group collapsed, focus on its link", async () => {
    serveSession("mounts");
    render(<App />);
    const nav = await sidebar();
    const toggle = await within(nav).findByRole("button", { name: "Storage" });
    await userEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    (document.activeElement as HTMLElement | null)?.blur();
    await userEvent.keyboard("6");
    await screen.findByRole("heading", { level: 2, name: "Mount points" });
    const link = await within(nav).findByRole("link", { name: "Mount points" });
    await waitFor(() => expect(link).toHaveFocus());
    expect(link).toHaveAttribute("aria-current", "page");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
  });

  it("on Mount points with Storage collapsed, key 6 expands the group and the next click focuses its heading", async () => {
    window.history.replaceState(null, "", "/#storage");
    serveSession("mounts");
    render(<App />);
    const nav = await sidebar();
    const heading = await screen.findByRole("heading", { level: 2, name: "Mount points" });
    await waitFor(() => expect(heading).toHaveFocus());
    const toggle = await within(nav).findByRole("button", { name: "Storage" });
    await userEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    (document.activeElement as HTMLElement | null)?.blur();

    await userEvent.keyboard("6");
    await waitFor(() => expect(toggle).toHaveAttribute("aria-expanded", "true"));
    const link = await within(nav).findByRole("link", { name: "Mount points" });
    await waitFor(() => expect(link).toHaveFocus());

    await userEvent.click(within(nav).getByRole("link", { name: "/var directories" }));
    const varHeading = await screen.findByRole("heading", {
      level: 2,
      name: "/var directories",
    });
    await waitFor(() => expect(varHeading).toHaveFocus());
  });

  it("still focuses the first row of another context section", async () => {
    serveSession("row-families");
    render(<App />);
    const nav = await sidebar();
    await userEvent.click(await within(nav).findByRole("link", { name: /^Scheduled Tasks/ }));
    await screen.findByRole("heading", { level: 2, name: "Scheduled Tasks" });
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-testid") ?? "").toMatch(
        /^context-item-/,
      ),
    );
  });
});

/** One search result: its option, section label and title. */
interface Result {
  option: HTMLElement;
  label: string;
  title: string;
}

async function globalSearch(query: string): Promise<Result[]> {
  const input = screen.getByLabelText("Search all sections");
  await userEvent.clear(input);
  await userEvent.type(input, query);
  const list = screen.getByTestId("global-search-results");
  return within(list)
    .queryAllByRole("option")
    .map((option) => {
      const [label, title] = Array.from(option.querySelectorAll("span")).map(
        (s) => s.textContent ?? "",
      );
      return { option, label, title };
    });
}

/** Wait for the app's first section to settle, so focus does not move later. */
async function settle() {
  await screen.findByRole("heading", { level: 2 });
  await act(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
}

/** The row id the server gives a mount row (spec § 11.3). */
const rowId = (...parts: (string | number)[]) => JSON.stringify(parts);

/** Pick `result` and wait for the row `id` to hold focus. */
async function pickAndExpectFocus(result: Result, id: string) {
  await userEvent.click(result.option);
  await waitFor(() =>
    expect(document.activeElement?.getAttribute("data-testid")).toBe(`context-item-${id}`),
  );
}

describe("Storage rows in global search", () => {
  it("labels mount results by section and group, and each pick focuses its own row", async () => {
    serveSession("mounts");
    render(<App />);
    await settle();

    const roots = (await globalSearch("rhel-root")).filter((r) => r.title === "/");
    expect(roots.map((r) => r.label)).toEqual([
      "Mount points · fstab entries",
      "Mount points · Mounted at scan time",
    ]);
    await pickAndExpectFocus(roots[0], rowId("fstab", "/", 0));

    const mounted = (await globalSearch("rhel-root")).filter((r) => r.title === "/")[1];
    await pickAndExpectFocus(mounted, rowId("mount", "/", 0));
  });

  it("reaches the two swap rows independently", async () => {
    serveSession("mounts");
    render(<App />);
    await settle();

    const swaps = (await globalSearch("swap")).filter((r) => r.title === "none");
    expect(swaps).toHaveLength(2);
    await pickAndExpectFocus(swaps[0], rowId("fstab", "none", 0));
    const second = (await globalSearch("swap")).filter((r) => r.title === "none")[1];
    await pickAndExpectFocus(second, rowId("fstab", "none", 1));
  });

  it("labels a /var row by its own section", async () => {
    serveSession("row-families");
    render(<App />);
    await settle();

    const results = (await globalSearch("/var/lib/appone")).filter(
      (r) => r.title === "/var/lib/appone",
    );
    expect(results.map((r) => r.label)).toEqual(["/var directories"]);
  });
});
