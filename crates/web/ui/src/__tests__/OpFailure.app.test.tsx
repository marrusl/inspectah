/// <reference types="vite/client" />
/**
 * A change the server refuses is shown on the page, not only logged: a
 * package include (a direct request from MainContent) and an Undo (App's
 * own mutation queue), each refused with the status the server sends.
 * Mounts `App` against the recorded repo host; `fetch` is the only thing
 * replaced.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";
import { OP_FAILURE_TITLE, ORIGIN_REFUSED_TEXT } from "../components/OpFailureAlert";

const FIXTURES = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/*.json",
  { eager: true },
);

function fixture(name: string): unknown {
  const entry = FIXTURES[`./fixtures/system-tuning/${name}.json`];
  if (!entry) throw new Error(`no recorded fixture ${name}.json`);
  return structuredClone(entry.default);
}

/**
 * What the server answers each change with, a POST or a DELETE: a status
 * and a JSON body. An RPM upload is the one change it accepts.
 */
let refusal: { status: number; body: { error: string } };

/**
 * Called with the URL before each POST is answered; the answer waits for
 * it. A test holds a request open by returning a promise it settles
 * later.
 */
let beforePostAnswer: (url: string) => Promise<void> = async () => {};

/** POST URLs the server applies, answering with the served view. */
let applied: ReadonlySet<string> = new Set();

/** A recorded view, for a test to change before it is served. */
type RecordedView = {
  stats: { ops_applied: number };
  language_packages: { method: string }[];
};

/**
 * Serve a recorded layout, with the view of `view` when it is another,
 * changed by `edit` when given.
 */
function serve(
  layout = "repos",
  view = layout,
  edit: (view: RecordedView) => void = () => {},
) {
  const served = fixture(`${view}.view`) as RecordedView;
  edit(served);
  const routes: Record<string, unknown> = {
    "/api/health": fixture(`${layout}.health`),
    "/api/groups": fixture(`${layout}.groups`),
    "/api/view": served,
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      if (url === "/api/upload-rpm" && init?.method === "POST") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            uploaded: 1,
            matched: "site-tool.x86_64",
            matched_name: "site-tool",
            matched_arch: "x86_64",
            status: "matched",
            generation: 0,
          }),
        };
      }
      if (init?.method === "POST" || init?.method === "DELETE") {
        await beforePostAnswer(url);
        if (applied.has(url)) {
          return { ok: true, status: 200, json: async () => served };
        }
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
  beforePostAnswer = async () => {};
  applied = new Set();
  serve();
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** Open a section from its sidebar link. */
async function openSection(label: string) {
  const nav = await screen.findByRole("navigation", { name: "Sections" });
  await userEvent.click(
    await within(nav).findByRole("link", { name: new RegExp(`^${label}( |$)`) }),
  );
}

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

  it("shows a configuration refusal that lands after the operator left the section", async () => {
    serve("files-no-tuned");
    refusal = { status: 500, body: { error: "internal error" } };
    let answer: () => void = () => {};
    beforePostAnswer = async (url) => {
      if (url !== "/api/op") return;
      await new Promise<void>((resolve) => {
        answer = resolve;
      });
    };
    render(<App />);
    await openSection("Configuration Files");
    await userEvent.click(
      await screen.findByLabelText("Toggle /etc/sysctl.d/90-tuning.conf"),
    );
    await openSection("Packages");
    await screen.findByRole("heading", { level: 2, name: "Packages" });

    await act(async () => answer());
    const alert = await screen.findByTestId("op-failure");
    expect(alert).toHaveTextContent("internal error");

    await openSection("Configuration Files");
    await screen.findByLabelText("Toggle /etc/sysctl.d/90-tuning.conf");
    expect(screen.getByTestId("op-failure")).toHaveTextContent("internal error");
    // The page alert is the one place that says it.
    expect(screen.getAllByText(/internal error/)).toHaveLength(1);
  });

  it("shows a configuration refusal once, in the page alert", async () => {
    serve("files-no-tuned");
    refusal = { status: 403, body: { error: "origin not allowed" } };
    render(<App />);
    await openSection("Configuration Files");
    await userEvent.click(
      await screen.findByLabelText("Toggle /etc/sysctl.d/90-tuning.conf"),
    );
    const alert = await screen.findByTestId("op-failure");
    expect(alert).toHaveTextContent(ORIGIN_REFUSED_TEXT);
    expect(screen.queryByText(/origin not allowed/)).toBeNull();
  });

  it("names the cause when the server refuses an uploaded RPM's removal for the page's origin", async () => {
    serve("repos", "repos-excluded");
    refusal = { status: 403, body: { error: "origin not allowed" } };
    render(<App />);
    await screen.findByRole("heading", { level: 2, name: "Packages" });
    await userEvent.click(
      await screen.findByRole("button", { name: "Upload RPM for site-tool.x86_64" }),
    );
    const dialog = await screen.findByRole("dialog");
    fireEvent.change(dialog.querySelector('input[type="file"]')!, {
      target: {
        files: [
          new File(["rpm"], "site-tool-1.0-1.el9.x86_64.rpm", {
            type: "application/x-rpm",
          }),
        ],
      },
    });
    await userEvent.click(within(dialog).getByRole("button", { name: "Confirm upload" }));
    await userEvent.click(await within(dialog).findByRole("button", { name: "Done" }));

    await userEvent.click(
      await screen.findByRole("button", { name: /^Remove uploaded RPM for site-tool/ }),
    );
    const alert = await screen.findByTestId("op-failure");
    expect(alert).toHaveTextContent(ORIGIN_REFUSED_TEXT);
    expect(alert).not.toHaveTextContent("origin not allowed");
  });

  it("shows a refused reset", async () => {
    // Reset is offered once the session holds a change.
    serve("repos", "repos", (view) => {
      view.stats.ops_applied = 1;
    });
    refusal = { status: 500, body: { error: "internal error" } };
    render(<App />);
    await screen.findByRole("heading", { level: 2, name: "Packages" });
    await userEvent.click(await screen.findByTestId("reset-defaults-btn"));
    await userEvent.click(await screen.findByTestId("reset-confirm-yes"));
    expect(await screen.findByTestId("op-failure")).toHaveTextContent(
      "internal error",
    );
  });
});

/**
 * A pin is a direct request with no row message of its own, so a refusal
 * is shown on the page, and the pin list announces success only for a pin
 * the server applied. The recorded npm environment is a lockfile one;
 * served as `npm global`, its packages get their pin controls.
 */
describe("a pin", () => {
  const PIN_ONE = "Pin express to version 4.18.2";
  const PIN_ALL = "Pin all packages in npm globals /opt/node-app";

  async function openNpmGlobals() {
    serve("row-families", "row-families", (view) => {
      view.language_packages[0].method = "npm global";
    });
    render(<App />);
    await openSection("Language Packages");
    await userEvent.click(
      await screen.findByRole("button", {
        name: "Expand package list for /opt/node-app",
      }),
    );
  }

  /** Hold every POST until the returned function is called. */
  function holdPosts(): () => void {
    let answer: () => void = () => {};
    beforePostAnswer = async () => {
      await new Promise<void>((resolve) => {
        answer = resolve;
      });
    };
    return () => answer();
  }

  const announcer = () => screen.getByTestId("lang-pkg-announcement");

  /** The control the operator uses for one package, or for all of them. */
  async function pinControl(name: string) {
    return name === PIN_ONE
      ? screen.findByRole("checkbox", { name })
      : screen.findByRole("button", { name });
  }

  it.each([
    ["one package", PIN_ONE, "/api/set-package-pin", "Pinned express 4.18.2"],
    [
      "all packages",
      PIN_ALL,
      "/api/set-bulk-package-pin",
      "Pinned 1 package in npm globals",
    ],
  ])(
    "is announced for %s once the server applies it",
    async (_, name, url, announced) => {
      applied = new Set([url]);
      await openNpmGlobals();
      const answer = holdPosts();
      await userEvent.click(await pinControl(name));
      await waitFor(() =>
        expect(
          vi.mocked(fetch).mock.calls.some(([u]) => u === url),
        ).toBe(true),
      );
      expect(announcer()).toBeEmptyDOMElement();

      await act(async () => answer());
      await waitFor(() => expect(announcer()).toHaveTextContent(announced));
      expect(screen.queryByTestId("op-failure")).toBeNull();
    },
  );

  it.each([
    ["one package", PIN_ONE, { status: 500, body: { error: "internal error" } }, "internal error"],
    [
      "all packages",
      PIN_ALL,
      { status: 403, body: { error: "origin not allowed" } },
      ORIGIN_REFUSED_TEXT,
    ],
  ])(
    "is shown on the page for %s when refused, and not announced",
    async (_, name, answeredWith, shown) => {
      refusal = answeredWith;
      await openNpmGlobals();
      const answer = holdPosts();
      await userEvent.click(await pinControl(name));
      expect(announcer()).toBeEmptyDOMElement();

      await act(async () => answer());
      expect(await screen.findByTestId("op-failure")).toHaveTextContent(shown);
      expect(announcer()).toBeEmptyDOMElement();
    },
  );
});
