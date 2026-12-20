/// <reference types="vite/client" />
/**
 * The sidebar's batch toggle holds a pending guard while its request is in
 * flight. On a narrow screen the sidebar is an overlay that App mounts only
 * while it is open, so closing it must not drop the guard.
 *
 * Mounts `App` against a recorded single-host layout. `fetch` is the only
 * thing replaced; the batch-toggle request is held open until the test
 * settles it.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import App from "../App";
import { OP_FAILURE_TITLE, ORIGIN_REFUSED_TEXT } from "../components/OpFailureAlert";

const FIXTURES = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/glob-only.*.json",
  { eager: true },
);

function fixture(name: string): unknown {
  const entry = FIXTURES[`./fixtures/system-tuning/glob-only.${name}.json`];
  if (!entry) throw new Error(`no recorded fixture glob-only.${name}.json`);
  return entry.default;
}

const NARROW = "(max-width: 1023px)";
const BATCH_URL = "/api/batch-toggle/packages-group";

let batchRequests = 0;
let settleBatch: () => void = () => {};
/** The batch request's answer once settled: the view, or a refusal. */
let batchRefusal: { status: number; body: { error: string } } | null = null;
const originalMatchMedia = window.matchMedia;

function serve() {
  const routes: Record<string, unknown> = {
    "/api/health": fixture("health"),
    "/api/groups": fixture("groups"),
    "/api/view": fixture("view"),
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      if (url === BATCH_URL) {
        batchRequests += 1;
        await new Promise<void>((resolve) => {
          settleBatch = resolve;
        });
        if (batchRefusal) {
          const { status, body } = batchRefusal;
          return { ok: false, status, json: async () => body };
        }
        return { ok: true, status: 200, json: async () => routes["/api/view"] };
      }
      if (!(url in routes)) {
        return { ok: false, status: 404, json: async () => ({ error: url }) };
      }
      return { ok: true, status: 200, json: async () => routes[url] };
    }),
  );
}

/** Report a narrow viewport, so App shows the sidebar as an overlay. */
function useNarrowViewport() {
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: (query: string) => ({
      matches: query === NARROW,
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }),
  });
}

function overlay(): HTMLElement {
  const el = document.getElementById("inspectah-sidebar-overlay");
  if (!el) throw new Error("sidebar overlay is not open");
  return el;
}

/** Ctrl+Shift+X on the Packages entry, then its confirmation: exclude
 *  every package. */
async function excludeAllPackages() {
  await act(async () => {
    const entry = within(overlay()).getByRole("link", { name: /^Packages$/ });
    entry.focus();
    fireEvent.keyDown(entry, { key: "x", ctrlKey: true, shiftKey: true });
  });
  await act(async () => {
    fireEvent.click(screen.getByTestId("packages-confirm-yes"));
  });
}

const kebab = () => within(overlay()).getByTestId("kebab-packages-group");

beforeEach(() => {
  batchRequests = 0;
  settleBatch = () => {};
  batchRefusal = null;
  serve();
  useNarrowViewport();
});

afterEach(() => {
  vi.unstubAllGlobals();
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: originalMatchMedia,
  });
});

describe("batch toggle guard across the sidebar overlay", () => {
  it("suppresses a repeat after the overlay closes and reopens, until the request settles", async () => {
    render(<App />);
    fireEvent.click(
      await screen.findByRole("button", { name: "Open navigation" }),
    );

    await excludeAllPackages();
    expect(batchRequests).toBe(1);

    fireEvent.click(screen.getByRole("button", { name: "Close navigation" }));
    expect(document.getElementById("inspectah-sidebar-overlay")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Open navigation" }));

    expect(kebab()).toBeDisabled();
    await excludeAllPackages();
    expect(batchRequests).toBe(1);

    await act(async () => settleBatch());
    await waitFor(() => expect(kebab()).toBeEnabled());

    await excludeAllPackages();
    expect(batchRequests).toBe(2);
  });
});

/**
 * A refused Exclude all is the page's to show: the sidebar's announcer is
 * screen-reader only, and gone with the overlay. The page alert says it,
 * and the sidebar says nothing more of it.
 */
describe("a refused Exclude all", () => {
  it("is shown on the page, not announced again by the sidebar", async () => {
    batchRefusal = { status: 500, body: { error: "internal error" } };
    render(<App />);
    fireEvent.click(
      await screen.findByRole("button", { name: "Open navigation" }),
    );
    await excludeAllPackages();
    await act(async () => settleBatch());

    const alert = await screen.findByTestId("op-failure");
    expect(alert).toHaveTextContent(OP_FAILURE_TITLE);
    expect(alert).toHaveTextContent("internal error");
    await waitFor(() => expect(kebab()).toBeEnabled());
    expect(screen.getByTestId("batch-toggle-announce")).toHaveTextContent(/^$/);
  });

  it("is shown when it settles after the overlay closed", async () => {
    batchRefusal = { status: 403, body: { error: "origin not allowed" } };
    render(<App />);
    fireEvent.click(
      await screen.findByRole("button", { name: "Open navigation" }),
    );
    await excludeAllPackages();
    fireEvent.click(screen.getByRole("button", { name: "Close navigation" }));
    expect(document.getElementById("inspectah-sidebar-overlay")).toBeNull();

    await act(async () => settleBatch());
    expect(await screen.findByTestId("op-failure")).toHaveTextContent(
      ORIGIN_REFUSED_TEXT,
    );
  });

  // The server refuses a batch that resolves no row with the 422 it sends
  // for an op on an advisory row: shown on the page as that refusal is,
  // and never announced as an exclusion.
  it("shows a batch with no row to exclude as the row-level refusal", async () => {
    batchRefusal = {
      status: 422,
      body: { error: "advisory finding is not toggleable: no row in packages-group takes a decision" },
    };
    render(<App />);
    fireEvent.click(
      await screen.findByRole("button", { name: "Open navigation" }),
    );
    await excludeAllPackages();
    await act(async () => settleBatch());

    const alert = await screen.findByTestId("op-failure");
    expect(alert).toHaveTextContent(OP_FAILURE_TITLE);
    expect(alert).toHaveTextContent("no row in packages-group takes a decision");
    await waitFor(() => expect(kebab()).toBeEnabled());
    expect(screen.getByTestId("batch-toggle-announce")).toHaveTextContent(/^$/);
  });

  it("says nothing on the page when there was nothing to change", async () => {
    batchRefusal = {
      status: 422,
      body: { error: "nothing to change: all 3 rows in the batch are already excluded" },
    };
    render(<App />);
    fireEvent.click(
      await screen.findByRole("button", { name: "Open navigation" }),
    );
    await excludeAllPackages();
    await act(async () => settleBatch());
    await waitFor(() =>
      expect(screen.getByTestId("batch-toggle-announce")).toHaveTextContent(
        "Nothing to change in Packages",
      ),
    );
    expect(screen.queryByTestId("op-failure")).toBeNull();
  });
});
