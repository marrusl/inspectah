/// <reference types="vite/client" />
/**
 * The save state in both apps (autosave spec § 2.4 to § 3): a change whose
 * response says the save failed shows the alert and the toolbar label even
 * when the refetch after it fails, the alert is the first thing in the
 * main content, and focus goes to the main content when the alert leaves
 * with its button focused. `fetch` is the only thing replaced, so the real
 * client records each view.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";
import type { AutosaveState } from "../api/types";

const FIXTURES = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/*.json",
  { eager: true },
);

function fixture(name: string): Record<string, unknown> {
  const entry = FIXTURES[`./fixtures/system-tuning/${name}.json`];
  if (!entry) throw new Error(`no recorded fixture ${name}.json`);
  return structuredClone(entry.default) as Record<string, unknown>;
}

const BANNER = import.meta.glob<{ default: Record<string, unknown> }>(
  "../../e2e/fixtures/aggregate/banner-aggregate-view.json",
  { eager: true },
);
const BANNER_VIEW = structuredClone(Object.values(BANNER)[0].default);

const FAILED: AutosaveState = {
  state: "failed",
  path: "/scans/.inspectah-session-web.json",
  error: "Permission denied (os error 13)",
  retrying: false,
};
const TITLE = "Not saved: refine cannot write the session file";

/** What each change is answered with: its view's save state. */
let changeAnswer: AutosaveState;
/** Whether a GET of a view after the first one fails. */
let refetchFails: boolean;
let generation: number;
/** The save state the server holds, which every view carries. */
let serverState: AutosaveState;
/** When set, the first view is answered once this settles. */
let firstViewHeld: Promise<void> | null;
/** When set, a GET of the groups fails once this settles. */
let groupsFailure: Promise<void> | null;

/** Serve a recorded single-host or fleet session. */
function serve(
  layout: string,
  viewRoute: string,
  view: Record<string, unknown>,
) {
  const routes: Record<string, unknown> = {
    "/api/health": fixture(`${layout}.health`),
    "/api/groups": fixture(`${layout}.groups`),
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  let viewsServed = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      if (init?.method === "POST") {
        generation += 1;
        serverState = changeAnswer;
        const body = { ...fixture(`${layout}.view`), generation, autosave: serverState };
        return { ok: true, status: 200, json: async () => body };
      }
      if (url === "/api/groups" && groupsFailure) {
        await groupsFailure;
        return { ok: false, status: 500, json: async () => ({ error: "groups failed" }) };
      }
      if (url === viewRoute) {
        viewsServed += 1;
        if (viewsServed === 1 && firstViewHeld) await firstViewHeld;
        if (viewsServed > 1 && refetchFails) throw new TypeError("Failed to fetch");
        return {
          ok: true,
          status: 200,
          json: async () => ({ ...view, generation, autosave: serverState }),
        };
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
  vi.spyOn(console, "error").mockImplementation(() => {});
  changeAnswer = FAILED;
  refetchFails = true;
  generation = 10;
  serverState = { state: "none" };
  firstViewHeld = null;
  groupsFailure = null;
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const toolbar = () => document.querySelector<HTMLElement>(".inspectah-statsbar")!;
const alertButton = () => screen.findByRole("button", { name: TITLE });

describe("single host", () => {
  beforeEach(() => serve("repos", "/api/view", fixture("repos.view")));

  async function toggleToolA() {
    await screen.findByRole("heading", { level: 2, name: "Packages" });
    await userEvent.click(await screen.findByRole("checkbox", { name: "tool-a.x86_64" }));
  }

  it("shows a failure a direct change reports, though the refetch fails", async () => {
    render(<App />);
    await toggleToolA();
    const button = await alertButton();
    expect(button).toHaveAttribute("aria-expanded", "true");
    expect(within(toolbar()).getByText("Not saved")).toBeInTheDocument();
    // The first thing in the main content, above "Change not applied".
    const main = document.querySelector(".inspectah-layout__main")!;
    expect(main.firstElementChild).toContainElement(button);
  });

  it("shows a failure an Undo from the mutation queue reports", async () => {
    render(<App />);
    await screen.findByRole("heading", { level: 2, name: "Packages" });
    fireEvent.keyDown(document, { key: "z", ctrlKey: true });
    await alertButton();
  });

  it("moves focus to the main content when the alert leaves with focus on its button", async () => {
    refetchFails = false;
    render(<App />);
    await toggleToolA();
    (await alertButton()).focus();
    changeAnswer = { state: "saved" };
    fireEvent.keyDown(document, { key: "z", ctrlKey: true });
    await waitFor(() => expect(screen.queryByRole("button", { name: TITLE })).toBeNull());
    expect(document.querySelector(".inspectah-layout__main")).toHaveFocus();
    expect(within(toolbar()).getByText("Changes saved")).toBeInTheDocument();
  });

  it("leaves focus where it was when the alert leaves", async () => {
    refetchFails = false;
    render(<App />);
    await toggleToolA();
    await alertButton();
    // Not Undo itself: it is disabled while the Undo is pending.
    const undo = screen.getByRole("button", { name: "Export" });
    undo.focus();
    changeAnswer = { state: "saved" };
    await act(async () => {
      fireEvent.keyDown(document, { key: "z", ctrlKey: true });
    });
    await waitFor(() => expect(screen.queryByRole("button", { name: TITLE })).toBeNull());
    expect(undo).toHaveFocus();
  });

  it("keeps one save announcement region through a failed first load and its Retry", async () => {
    refetchFails = false;
    let failGroups!: () => void;
    groupsFailure = new Promise((resolve) => {
      failGroups = resolve;
    });
    let releaseView!: () => void;
    firstViewHeld = new Promise((resolve) => {
      releaseView = resolve;
    });
    render(<App />);
    const region = await screen.findByTestId("autosave-announcement");
    expect(region).toHaveAttribute("role", "status");
    expect(region).toHaveTextContent(/^$/);

    await act(async () => failGroups());
    await screen.findByTestId("initial-load-error");
    expect(screen.getByTestId("autosave-announcement")).toBe(region);
    expect(region).toHaveTextContent(/^$/);

    // The held first view carries the failure while the error is on screen.
    serverState = FAILED;
    await act(async () => releaseView());
    await waitFor(() => expect(region).toHaveTextContent(TITLE));
    expect(screen.getByTestId("autosave-announcement")).toBe(region);

    groupsFailure = null;
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    await screen.findByRole("heading", { level: 2, name: "Packages" });
    await alertButton();
    expect(screen.getByTestId("autosave-announcement")).toBe(region);
  });
});

describe("fleet", () => {
  // The hand-maintained banner fixture, so the fleet banner is on screen.
  beforeEach(() => serve("aggregate", "/api/aggregate/view", BANNER_VIEW));

  async function loaded() {
    render(<App />);
    return screen.findByTestId("aggregate-content");
  }

  it("announces a failure the first view carries in the region mounted while loading", async () => {
    let release!: () => void;
    firstViewHeld = new Promise((resolve) => {
      release = resolve;
    });
    render(<App />);
    await screen.findByText("Loading aggregate view...");
    const region = screen.getByTestId("autosave-announcement");
    expect(region).toHaveAttribute("role", "status");
    expect(region).toHaveTextContent(/^$/);

    serverState = FAILED;
    await act(async () => release());
    await screen.findByTestId("aggregate-content");
    await alertButton();
    await waitFor(() => expect(region).toHaveTextContent(TITLE));
    expect(screen.getByTestId("autosave-announcement")).toBe(region);
  });

  it("shows a failure an Undo reports, though the aggregate refetch fails", async () => {
    // Configuration Files holds the fixture's variant item, so the banner shows.
    window.history.replaceState(null, "", "/#config");
    const content = await loaded();
    await screen.findByTestId("aggregate-banner");
    fireEvent.keyDown(document, { key: "z", ctrlKey: true });
    const button = await alertButton();
    expect(within(toolbar()).getByText("Not saved")).toBeInTheDocument();
    // First child of the main content, before the fleet banner.
    expect(content.firstElementChild).toContainElement(button);
    const banner = screen.getByTestId("aggregate-banner");
    expect(
      button.compareDocumentPosition(banner) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("moves focus to the main content when the alert leaves with focus on its button", async () => {
    refetchFails = false;
    const content = await loaded();
    expect(content).toHaveAttribute("tabindex", "-1");
    fireEvent.keyDown(document, { key: "z", ctrlKey: true });
    (await alertButton()).focus();
    changeAnswer = { state: "saved" };
    fireEvent.keyDown(document, { key: "z", ctrlKey: true, shiftKey: true });
    await waitFor(() => expect(screen.queryByRole("button", { name: TITLE })).toBeNull());
    expect(content).toHaveFocus();
  });

  it("leaves focus where it was when the alert leaves", async () => {
    refetchFails = false;
    await loaded();
    fireEvent.keyDown(document, { key: "z", ctrlKey: true });
    await alertButton();
    const exportButton = screen.getByRole("button", { name: "Export" });
    exportButton.focus();
    changeAnswer = { state: "saved" };
    fireEvent.keyDown(document, { key: "z", ctrlKey: true, shiftKey: true });
    await waitFor(() => expect(screen.queryByRole("button", { name: TITLE })).toBeNull());
    expect(exportButton).toHaveFocus();
  });
});
