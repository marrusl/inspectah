/// <reference types="vite/client" />
/**
 * A personal crontab's switch on the Scheduled Tasks page: which rows have
 * one, the op it sends, what a failed request leaves on the row, and where
 * focus goes once a request settles.
 *
 * Mounts `App` against the recorded `row-families` host, whose cron rows
 * are a file under `/etc`, a crontab the export carries and one it cannot
 * carry. `fetch` is the only thing replaced.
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
import type { ViewResponse } from "../api/types";
import { recordedOp, recordedSections, recordedView } from "./fixtures/recorded";

const RECORDED = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/row-families.{groups,health}.json",
  { eager: true },
);
const body = (name: string) =>
  RECORDED[`./fixtures/system-tuning/row-families.${name}.json`].default;

const CRONTAB = "var/spool/cron/appuser";
const SWITCH = `Carry /${CRONTAB}`;
const OP_URL = "/api/op";
const FAILURE = "The change was not saved: connection reset";

interface Reply {
  status: number;
  body: unknown;
}
const refused: Reply = { status: 500, body: { error: "connection reset" } };

let view: ViewResponse;
let ops: unknown[];
/** How many times the page asked for the view. */
let viewRequests: number;
/** What a view request gets instead of the view, while set. */
let interceptView: (() => Promise<Reply>) | undefined;
/** Settles the op request in flight. */
let settle: (reply: Reply) => void;

beforeEach(() => {
  view = recordedView("row-families");
  // One applied op, so Undo and Reset to defaults are offered.
  view.stats = { ...view.stats, ops_applied: 1, can_undo: true };
  ops = [];
  viewRequests = 0;
  interceptView = undefined;
  settle = () => {
    throw new Error("no op is in flight");
  };
  vi.spyOn(console, "error").mockImplementation(() => {});
  const newer = (change: object = {}): ViewResponse => ({
    ...view,
    generation: view.generation + 1,
    ...change,
  });
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      const answer = (reply: Reply) => ({
        ok: reply.status === 200,
        status: reply.status,
        json: async () => reply.body,
      });
      if (url === OP_URL) {
        ops.push(JSON.parse(String(init?.body)));
        const reply = await new Promise<Reply>((resolve) => {
          settle = resolve;
        });
        if (reply.status === 200) view = reply.body as ViewResponse;
        return answer(reply);
      }
      if (url === "/api/view") {
        viewRequests += 1;
        if (interceptView) return answer(await interceptView());
      }
      const routes: Record<string, () => unknown> = {
        "/api/health": () => body("health"),
        "/api/groups": () => body("groups"),
        "/api/view": () => view,
        "/api/snapshot/sections": () => recordedSections("row-families"),
        "/api/viewed": () => ({ ids: [] }),
        "/api/ops": () => [],
        "/api/undo": () =>
          (view = newer({ stats: { ...view.stats, can_redo: true } })),
        "/api/redo": () => (view = newer()),
        "/api/batch-toggle/scheduled_tasks": () =>
          (view = recordedOp("row-families-crontab-excluded")),
        "/api/reset": () => (view = newer()),
      };
      return url in routes
        ? answer({ status: 200, body: routes[url]() })
        : answer({ status: 404, body: { error: url } });
    }),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const link = (name: RegExp) => screen.findByRole("link", { name });
const crontabSwitch = () => screen.findByRole("checkbox", { name: SWITCH });

async function openScheduledTasks() {
  fireEvent.click(await link(/^Scheduled Tasks/));
  const control = await crontabSwitch();
  // Opening the section moves focus to its heading, a frame later.
  await waitFor(() =>
    expect(screen.getByRole("heading", { level: 2, name: "Scheduled Tasks" })).toHaveFocus(),
  );
  return control;
}

async function press(control: HTMLElement) {
  control.focus();
  await act(async () => control.click());
  expect(control).toBeDisabled();
}

/** Presses the switch and fails its request. */
async function failOnce() {
  render(<App />);
  const control = await openScheduledTasks();
  await press(control);
  await act(async () => settle(refused));
  expect(await screen.findByText(FAILURE)).toBeInTheDocument();
  return control;
}

describe("a personal crontab's switch", () => {
  it("is on the crontab the export can carry, and on no other row", async () => {
    render(<App />);
    expect(await openScheduledTasks()).toBeChecked();
    expect(screen.getAllByRole("checkbox")).toHaveLength(1);
    // The control: the rows with no switch are on the page.
    for (const id of ["cron:etc/cron.d/backup", "cron:var/spool/cron/batch"]) {
      expect(screen.getByTestId(`context-item-${id}`)).toBeInTheDocument();
    }
    expect(
      within(await link(/^Scheduled Tasks/)).getByLabelText("1 decisions"),
    ).toBeInTheDocument();
  });

  it("sends its crontab's op and shows the answer", async () => {
    render(<App />);
    const control = await openScheduledTasks();
    await press(control);
    expect(ops).toEqual([
      {
        kind: "Op",
        op: "SetInclude",
        target: {
          item_id: { kind: "CronJob", key: { path: CRONTAB } },
          include: false,
          acknowledged: false,
        },
      },
    ]);
    // Nothing moves until the server answers.
    expect(control).toBeChecked();
    await act(async () =>
      settle({ status: 200, body: recordedOp("row-families-crontab-excluded") }),
    );
    await waitFor(() => expect(control).not.toBeChecked());
    expect(control).toBeEnabled();
  });

  // The answer to the change is the view to show: another request for it
  // can be slow or fail, and the switch is enabled by then.
  it.each([
    { later: "is not answered", reply: () => new Promise<Reply>(() => {}) },
    { later: "fails", reply: async () => refused },
  ])("shows the answer when a later view request $later", async ({ reply }) => {
    render(<App />);
    const control = await openScheduledTasks();
    await press(control);
    interceptView = reply;
    await act(async () =>
      settle({ status: 200, body: recordedOp("row-families-crontab-excluded") }),
    );
    await waitFor(() => expect(control).toBeEnabled());
    expect(control).not.toBeChecked();
  });

  it("shows the unresolved credential hint beside it", async () => {
    const row = view.cron_files.find((c) => c.path === CRONTAB);
    row?.advisories?.push({ key: "unresolved_redaction_hint" });
    render(<App />);
    const control = await openScheduledTasks();
    expect(screen.getByText("Unresolved redaction hint")).toBeInTheDocument();
    expect(control).toHaveAccessibleDescription(
      /Redaction flagged a possible secret in this file/,
    );
  });
});

describe("Exclude all on Scheduled Tasks", () => {
  const MENU = "Actions for Scheduled Tasks";

  it("switches the crontab off on the page", async () => {
    render(<App />);
    const control = await openScheduledTasks();
    fireEvent.click(screen.getByRole("button", { name: MENU }));
    await act(async () =>
      (await screen.findByTestId("exclude-all-scheduled_tasks"))
        .querySelector("button")!
        .click(),
    );
    await waitFor(() => expect(control).not.toBeChecked());
    expect(ops).toEqual([]);
  });

  it("is not offered on a host with no crontab to switch off", async () => {
    view.cron_files = view.cron_files.filter((c) => c.disposition === undefined);
    view.batch_exclude_targets.scheduled_tasks = 0;
    render(<App />);
    fireEvent.click(await link(/^Scheduled Tasks/));
    expect(await screen.findByRole("list", { name: "Cron jobs" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: MENU })).toBeNull();
    expect(
      screen.getByRole("button", { name: "Actions for Systemd units" }),
    ).toBeInTheDocument();
  });
});

describe("a personal crontab's failed request", () => {
  it("keeps the last confirmed state and shows the error in one polite region", async () => {
    const control = await failOnce();
    expect(control).toBeEnabled();
    expect(control).toBeChecked();
    expect(screen.getAllByText(FAILURE)).toHaveLength(1);
    expect(screen.getByText(FAILURE).closest("[aria-live]")).toHaveAttribute(
      "aria-live",
      "polite",
    );
  });

  it("is still there after leaving the section and returning", async () => {
    await failOnce();
    fireEvent.click(await link(/^Containers/));
    await waitFor(() => expect(screen.queryByText(FAILURE)).toBeNull());
    await openScheduledTasks();
    expect(screen.getByText(FAILURE)).toBeInTheDocument();
  });

  it("is there on return when it failed while another section was open", async () => {
    render(<App />);
    await press(await openScheduledTasks());
    fireEvent.click(await link(/^Containers/));
    await waitFor(() =>
      expect(screen.queryByRole("checkbox", { name: SWITCH })).toBeNull(),
    );
    await act(async () => settle(refused));
    const control = await openScheduledTasks();
    expect(screen.getByText(FAILURE)).toBeInTheDocument();
    expect(control).toBeEnabled();
    expect(control).toBeChecked();
    expect(control).not.toHaveFocus();
  });

  it("is cleared by a retry", async () => {
    await press(await failOnce());
    expect(screen.queryByText(FAILURE)).toBeNull();
  });

  it("is cleared by Undo, and by Redo", async () => {
    const control = await failOnce();
    await act(async () => screen.getByRole("button", { name: "Undo" }).click());
    await waitFor(() => expect(screen.queryByText(FAILURE)).toBeNull());

    await press(control);
    await act(async () => settle(refused));
    expect(await screen.findByText(FAILURE)).toBeInTheDocument();
    await act(async () => screen.getByRole("button", { name: "Redo" }).click());
    await waitFor(() => expect(screen.queryByText(FAILURE)).toBeNull());
  });

  it("is cleared by a reset", async () => {
    await failOnce();
    fireEvent.click(screen.getByTestId("reset-defaults-btn"));
    await act(async () => screen.getByTestId("reset-confirm-yes").click());
    await waitFor(() => expect(screen.queryByText(FAILURE)).toBeNull());
  });

  it("says a stale row had nothing to change, and shows the server's state", async () => {
    render(<App />);
    const control = await openScheduledTasks();
    await press(control);
    view = {
      ...recordedOp("row-families-crontab-excluded"),
      generation: view.generation + 1,
    };
    viewRequests = 0;
    await act(async () =>
      settle({
        status: 422,
        body: { error: "nothing to change: the crontab is already left out" },
      }),
    );
    expect(
      await screen.findByText("Nothing to change: the crontab is already left out."),
    ).toBeInTheDocument();
    await waitFor(() => expect(control).not.toBeChecked());
    expect(viewRequests).toBe(1);
  });
});

describe.each([
  {
    outcome: "succeeds",
    reply: (): Reply => ({
      status: 200,
      body: recordedOp("row-families-crontab-excluded"),
    }),
  },
  { outcome: "fails", reply: () => refused },
])("focus after a request that $outcome", ({ reply }) => {
  it("goes back to the switch when nothing else took it", async () => {
    render(<App />);
    const control = await openScheduledTasks();
    await press(control);
    // A browser drops a disabled control's focus; jsdom does not.
    control.blur();
    await act(async () => settle(reply()));
    await waitFor(() => expect(control).toBeEnabled());
    expect(control).toHaveFocus();
  });

  it("stays away when another element took it, even one that let it go", async () => {
    render(<App />);
    const control = await openScheduledTasks();
    await press(control);
    const elsewhere = await link(/^Containers/);
    elsewhere.focus();
    elsewhere.blur();
    expect(document.body).toHaveFocus();
    await act(async () => settle(reply()));
    await waitFor(() => expect(control).toBeEnabled());
    expect(document.body).toHaveFocus();
  });
});
