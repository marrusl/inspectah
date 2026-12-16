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
import { render, screen, waitFor, within } from "@testing-library/react";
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
