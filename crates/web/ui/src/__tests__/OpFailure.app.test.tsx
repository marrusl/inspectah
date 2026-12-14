/// <reference types="vite/client" />
/**
 * A change the server refuses is shown on the page, not only logged: a
 * package include (a direct request from MainContent) and an Undo (App's
 * own mutation queue), each refused with the status the server sends.
 * Mounts `App` against the recorded repo host; `fetch` is the only thing
 * replaced.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";
import { OP_FAILURE_TITLE, ORIGIN_REFUSED_TEXT } from "../components/OpFailureAlert";

const FIXTURES = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/repos*.json",
  { eager: true },
);

function fixture(name: string): unknown {
  const entry = FIXTURES[`./fixtures/system-tuning/${name}.json`];
  if (!entry) throw new Error(`no recorded fixture ${name}.json`);
  return structuredClone(entry.default);
}

/** What the server answers each POST with: a status and a JSON body. */
let refusal: { status: number; body: { error: string } };

function serve() {
  const routes: Record<string, unknown> = {
    "/api/health": fixture("repos.health"),
    "/api/groups": fixture("repos.groups"),
    "/api/view": fixture("repos.view"),
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      if (init?.method === "POST") {
        return {
          ok: false,
          status: refusal.status,
          json: async () => refusal.body,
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
  serve();
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function toggleToolA() {
  await screen.findByRole("heading", { level: 2, name: "Packages" });
  await userEvent.click(
    await screen.findByRole("checkbox", { name: "tool-a.x86_64" }),
  );
}

describe("a refused change on a single host", () => {
  it("names the cause when the server refuses the page's origin", async () => {
    refusal = { status: 403, body: { error: "origin not allowed" } };
    render(<App />);
    await toggleToolA();
    const alert = await screen.findByTestId("op-failure");
    expect(alert).toHaveTextContent(OP_FAILURE_TITLE);
    expect(alert).toHaveTextContent(ORIGIN_REFUSED_TEXT);
    // The region was in the page before the failure, so it is announced.
    expect(screen.getByTestId("op-failure-region")).toContainElement(alert);
  });

  it("shows the server's reason, and the operator can dismiss it", async () => {
    refusal = { status: 500, body: { error: "internal error" } };
    render(<App />);
    await toggleToolA();
    const alert = await screen.findByTestId("op-failure");
    expect(alert).toHaveTextContent("internal error");
    await userEvent.click(
      within(alert).getByRole("button", { name: "Dismiss the failure" }),
    );
    expect(screen.queryByTestId("op-failure")).toBeNull();
  });

  it("says nothing for a change the view was already showing", async () => {
    refusal = {
      status: 422,
      body: { error: "nothing to change: package tool-a.x86_64 is excluded" },
    };
    render(<App />);
    await toggleToolA();
    await waitFor(() =>
      expect(
        vi.mocked(fetch).mock.calls.some(([, init]) => init?.method === "POST"),
      ).toBe(true),
    );
    expect(screen.queryByTestId("op-failure")).toBeNull();
  });

  it("leaves a failure its row shows to the row", async () => {
    refusal = { status: 500, body: { error: "internal error" } };
    render(<App />);
    await screen.findByRole("heading", { level: 2, name: "Packages" });
    const baseos = await screen.findByTestId("repo-bar-row-baseos");
    await userEvent.click(within(baseos).getByRole("switch"));
    expect(await screen.findByTestId("repo-failure-baseos")).toHaveTextContent(
      "internal error",
    );
    expect(screen.queryByTestId("op-failure")).toBeNull();
  });

  it("shows a refused Undo", async () => {
    refusal = { status: 403, body: { error: "origin not allowed" } };
    render(<App />);
    await screen.findByRole("heading", { level: 2, name: "Packages" });
    fireEvent.keyDown(document, { key: "z", ctrlKey: true });
    expect(await screen.findByTestId("op-failure")).toHaveTextContent(
      ORIGIN_REFUSED_TEXT,
    );
  });
});
