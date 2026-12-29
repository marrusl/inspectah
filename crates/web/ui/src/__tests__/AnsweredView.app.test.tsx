/// <reference types="vite/client" />
/**
 * A change the server applied shows at once, from the view its answer
 * carries: asking for the view again can be slow or fail, and the controls
 * are enabled by then, so the page would show, and act on, the state from
 * before the change.
 *
 * Mounts `App` on the recorded `row-families` host. Once a change is sent,
 * every request for the view hangs or fails.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import App from "../App";
import type { ViewResponse } from "../api/types";
import { recordedSections, recordedView } from "./fixtures/recorded";

const RECORDED = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/row-families.{groups,health}.json",
  { eager: true },
);
const body = (name: string) =>
  RECORDED[`./fixtures/system-tuning/row-families.${name}.json`].default;

/** Package counts only the changed view has. */
const CHANGED = { included: 41, excluded: 17 };

let changedBy: string[];
let laterView: () => Promise<Response>;

const answer = (status: number, json: unknown) =>
  ({ ok: status === 200, status, json: async () => json }) as Response;

beforeEach(() => {
  changedBy = [];
  vi.spyOn(console, "error").mockImplementation(() => {});
  const start = recordedView("row-families");
  start.stats = { ...start.stats, ops_applied: 1, can_undo: true, can_redo: true };
  // The packages of a global install are the ones listed and pinned.
  for (const env of start.language_packages ?? []) env.method = "npm global";
  const changed: ViewResponse = {
    ...start,
    generation: start.generation + 1,
    stats: {
      ...start.stats,
      sections: start.stats.sections.map((s) =>
        s.kind === "package" ? { ...s, ...CHANGED } : s,
      ),
    },
  };
  const routes: Record<string, unknown> = {
    "/api/health": body("health"),
    "/api/groups": body("groups"),
    "/api/snapshot/sections": recordedSections("row-families"),
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      if (url in routes) return answer(200, routes[url]);
      if ((init?.method ?? "GET") === "POST") {
        changedBy.push(url);
        return answer(200, changed);
      }
      if (url !== "/api/view") return answer(404, { error: url });
      return changedBy.length === 0 ? answer(200, start) : laterView();
    }),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function openLanguagePackages() {
  const nav = await screen.findByRole("navigation", { name: "Sections" });
  fireEvent.click(await within(nav).findByRole("link", { name: /^Language Packages/ }));
  fireEvent.click(
    await screen.findByRole("button", { name: /^Expand package list for/ }),
  );
}

const clickButton = (name: string) => async () =>
  fireEvent.click(await screen.findByRole("button", { name }));

const CHANGES = [
  { change: "Undo", url: "/api/undo", send: clickButton("Undo") },
  { change: "Redo", url: "/api/redo", send: clickButton("Redo") },
  {
    change: "Reset to defaults",
    url: "/api/reset",
    send: async () => {
      fireEvent.click(await screen.findByTestId("reset-defaults-btn"));
      fireEvent.click(await screen.findByTestId("reset-confirm-yes"));
    },
  },
  {
    change: "Exclude all",
    url: "/api/batch-toggle/scheduled_tasks",
    send: async () => {
      const nav = await screen.findByRole("navigation", { name: "Sections" });
      const entry = await within(nav).findByRole("link", { name: /^Scheduled Tasks/ });
      entry.focus();
      fireEvent.keyDown(entry, { key: "x", ctrlKey: true, shiftKey: true });
    },
  },
  {
    change: "a package pin",
    url: "/api/set-package-pin",
    send: async () => {
      await openLanguagePackages();
      fireEvent.click(await screen.findByTestId("lang-pkg-pin-express"));
    },
  },
  {
    change: "a bulk pin",
    url: "/api/set-bulk-package-pin",
    send: async () => {
      await openLanguagePackages();
      fireEvent.click(await screen.findByRole("button", { name: /^Pin all packages in/ }));
    },
  },
];

describe.each([
  { later: "is not answered", reply: () => new Promise<Response>(() => {}) },
  { later: "fails", reply: async () => answer(500, { error: "connection reset" }) },
])("the answered view shows when a later view request $later", ({ reply }) => {
  it.each(CHANGES)("after $change", async ({ url, send }) => {
    laterView = reply;
    render(<App />);
    const counts = await screen.findByText(/included \/ 1 excluded/);
    await send();
    await waitFor(() => expect(changedBy).toEqual([url]));
    await waitFor(() =>
      expect(counts).toHaveTextContent(
        `${CHANGED.included} included / ${CHANGED.excluded} excluded`,
      ),
    );
  });
});
