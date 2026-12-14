/// <reference types="vite/client" />
/**
 * A single host's kernel argument row through an edit, an Undo, a Redo
 * and a reset, driven from the editor and the page's own controls
 * (kernel argument rows spec § 7, Acceptance).
 *
 * Mounts `App` against the recorded argument-rows host. `fetch` is the
 * only thing replaced, and each mutating request is answered with the
 * router's recorded answer to that step
 * (`system_tuning_fixtures_test::kernel_arguments_ops_and_history`), which
 * is also the view the session serves after it.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";

const FIXTURES = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/kernel-arguments*.json",
  { eager: true },
);

function fixture(name: string): unknown {
  const entry = FIXTURES[`./fixtures/system-tuning/${name}.json`];
  if (!entry) throw new Error(`no recorded fixture ${name}.json`);
  return structuredClone(entry.default);
}

/** Each mutating request, in order, with the recorded answer it gets. */
const STEPS: Record<string, string> = {
  "/api/op": "kernel-arguments-edited.op",
  "/api/undo": "kernel-arguments-undone.view",
  "/api/redo": "kernel-arguments-redone.view",
  "/api/reset": "kernel-arguments-reset.view",
};

let sent: { url: string; body: unknown }[] = [];
const last = () => sent[sent.length - 1];

function serve() {
  let view = fixture("kernel-arguments.view");
  const routes: Record<string, () => unknown> = {
    "/api/health": () => fixture("kernel-arguments.health"),
    "/api/groups": () => fixture("kernel-arguments.groups"),
    "/api/view": () => view,
    "/api/snapshot/sections": () => [],
    "/api/viewed": () => ({ ids: [] }),
    "/api/ops": () => [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      if ((init?.method ?? "GET") === "POST" && url in STEPS) {
        sent.push({ url, body: JSON.parse(String(init?.body)) });
        view = fixture(STEPS[url]);
        return { ok: true, status: 200, json: async () => view };
      }
      const route = routes[url];
      if (!route) return { ok: false, status: 404, json: async () => ({ error: url }) };
      return { ok: true, status: 200, json: async () => route() };
    }),
  );
}

beforeEach(() => {
  sent = [];
  serve();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const row = () => screen.getByTestId("kernel-argument-hugepages");

/** The row shows `selected`, with the typed label when it is typed. */
async function expectSelection(selected: string, typed: boolean) {
  await waitFor(() => expect(within(row()).getAllByText(selected).length).toBeGreaterThan(0));
  expect(within(row()).queryByText("Typed in refine") !== null).toBe(typed);
  // The host's own value is always shown.
  expect(within(row()).getByText("hugepages=4 hugepages=1500")).toBeInTheDocument();
}

/** Open the editor, read its draft, and cancel. */
async function draft(): Promise<string> {
  const user = userEvent.setup();
  await user.click(within(row()).getByRole("button", { name: "Edit hugepages value" }));
  const field = within(row()).getByRole("textbox", { name: "New hugepages value" });
  const value = (field as HTMLInputElement).value;
  await user.keyboard("{Escape}");
  return value;
}

async function press(name: string) {
  await waitFor(() => expect(screen.getByRole("button", { name })).toBeEnabled());
  await act(async () => screen.getByRole("button", { name }).click());
}

describe("a kernel argument row through an edit, an Undo, a Redo and a reset", () => {
  it("shows each recorded state and opens the editor on it", async () => {
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("link", { name: /^System Tuning / }));
    await expectSelection("hugepages=8 hugepages=1500", true);
    expect(await draft()).toBe("hugepages=8 hugepages=1500");

    await user.click(within(row()).getByRole("button", { name: "Edit hugepages value" }));
    const field = within(row()).getByRole("textbox", { name: "New hugepages value" });
    await user.clear(field);
    await user.type(field, "hugepages=16 hugepages=1500{Enter}");
    expect(last()).toEqual({
      url: "/api/op",
      body: {
        kind: "Op",
        op: "EditVariant",
        target: {
          item_id: { kind: "KernelArgument", key: { name: "hugepages" } },
          content: "hugepages=16 hugepages=1500",
          based_on: null,
        },
      },
    });
    await expectSelection("hugepages=16 hugepages=1500", true);
    expect(await draft()).toBe("hugepages=16 hugepages=1500");

    await press("Undo");
    await waitFor(() => expect(last()?.url).toBe("/api/undo"));
    await expectSelection("hugepages=8 hugepages=1500", true);
    expect(await draft()).toBe("hugepages=8 hugepages=1500");

    await press("Redo");
    await waitFor(() => expect(last()?.url).toBe("/api/redo"));
    await expectSelection("hugepages=16 hugepages=1500", true);
    expect(await draft()).toBe("hugepages=16 hugepages=1500");

    await user.click(screen.getByTestId("reset-defaults-btn"));
    await act(async () => screen.getByTestId("reset-confirm-yes").click());
    await waitFor(() => expect(last()?.url).toBe("/api/reset"));
    await expectSelection("hugepages=4 hugepages=1500", false);
    expect(within(row()).getAllByText("hugepages=4 hugepages=1500")).toHaveLength(1);
    expect(await draft()).toBe("hugepages=4 hugepages=1500");
  });
});
