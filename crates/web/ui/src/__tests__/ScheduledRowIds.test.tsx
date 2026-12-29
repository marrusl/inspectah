/**
 * Scheduled rows that share a name are distinct rows (spec § 11.1). The
 * server gives each row an id of its kind and its source, so no two rows
 * share a key or search entry, and search and reveal land on the
 * row searched for.
 *
 * Mounts `App` with `fetch` as the only thing replaced. The ids are the
 * ones the server sends: see `api_test::each_scheduled_row_has_its_own_id`.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";
import type { ContextItem, ReferenceSection } from "../api/types";
import { emptyView } from "../test-utils/emptyView";

/** The ids the server sends: each row's kind and source. */
const ETC_TIMER_ID = "timer:/etc/systemd/system/backup.timer";
const VENDOR_TIMER_ID = "timer:/usr/lib/systemd/system/backup.timer";
/**
 * A timer template and two of its instances, each instance described from
 * the template's file, so all three record one path: see
 * `api_test::a_timer_template_and_its_instances_have_their_own_ids`.
 */
const WORKER_TEMPLATE_PATH = "etc/systemd/system/worker@.timer";
const WORKER_TEMPLATE_ID = `timer:${WORKER_TEMPLATE_PATH}`;
const WORKER_A_ID = `timer-instance:${JSON.stringify([WORKER_TEMPLATE_PATH, "worker@a"])}`;
const WORKER_B_ID = `timer-instance:${JSON.stringify([WORKER_TEMPLATE_PATH, "worker@b"])}`;

/** A timer row; its name is in its search text. */
function timer(id: string, name: string, searchable_text = `${name} daily timer`): ContextItem {
  return {
    id,
    title: name,
    subtitle: "daily",
    detail: null,
    searchable_text,
    unit: `${name}.timer`,
    unit_row: false,
  };
}

/**
 * Rows that share a name or a path: a shadowed timer's `/etc` and vendor
 * descriptions, and a timer template beside its instances.
 */
const SECTIONS: ReferenceSection[] = [
  {
    id: "scheduled_tasks",
    display_name: "Scheduled Tasks",
    items: [],
    subsections: [
      {
        id: "local_timers",
        items: [
          timer(ETC_TIMER_ID, "backup", "backup daily local backup timer"),
          timer(WORKER_TEMPLATE_ID, "worker@"),
          timer(WORKER_A_ID, "worker@a"),
          timer(WORKER_B_ID, "worker@b"),
        ],
      },
      {
        id: "from_packages",
        items: [timer(VENDOR_TIMER_ID, "backup", "backup weekly vendor backup timer")],
      },
    ],
  },
];

const HEALTH = {
  status: "ready",
  host: {
    hostname: "testhost",
    os_name: "RHEL",
    os_version: "9.4",
    os_id: "rhel",
    system_type: "physical",
    schema_version: 1,
  },
  completeness: "full",
  policy: { distro_repos: ["baseos", "appstream"] },
};

const GROUPS = [
  {
    slug: "services-scheduling",
    label: "Services & Scheduling",
    sections: [
      { id: "units", label: "Services", is_triage: true },
      { id: "scheduled_tasks", label: "Scheduled Tasks", is_triage: false },
    ],
    has_actionable_sections: true,
  },
];

/** Requests the app sent that would change the session. */
let mutatingRequests: string[] = [];

beforeEach(() => {
  mutatingRequests = [];
  const routes: Record<string, unknown> = {
    "/api/health": HEALTH,
    "/api/groups": GROUPS,
    "/api/view": emptyView(),
    "/api/snapshot/sections": SECTIONS,
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      const method = init?.method ?? "GET";
      if (method !== "GET" && url !== "/api/viewed") {
        mutatingRequests.push(`${method} ${url}`);
      }
      if (!(url in routes)) {
        return { ok: false, status: 404, json: async () => ({ error: url }) };
      }
      return { ok: true, status: 200, json: async () => routes[url] };
    }),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
  expect(mutatingRequests).toEqual([]);
});

/** Open Scheduled Tasks and return its rows. */
async function scheduledRows() {
  render(<App />);
  const nav = await screen.findByRole("navigation", { name: "Sections" });
  await userEvent.click(
    await within(nav).findByRole("link", { name: /^Scheduled Tasks/ }),
  );
  fireEvent.click(await screen.findByRole("button", { name: /^From packages/ }));
  return ["Local timers", /^From packages/].flatMap((name) =>
    within(screen.getByRole("list", { name })).getAllByRole("listitem"),
  );
}

/** Search all sections for `query`, select its one result. */
async function searchAndSelect(query: string) {
  const input = await screen.findByLabelText("Search all sections");
  await userEvent.type(input, query);
  const results = await screen.findByTestId("global-search-results");
  const options = within(results).getAllByRole("option");
  expect(options).toHaveLength(1);
  await userEvent.click(options[0]);
}

describe("scheduled rows that share a name", () => {
  it("are distinct rows", async () => {
    const rows = await scheduledRows();
    expect(rows.map((r) => r.getAttribute("data-testid"))).toEqual([
      `context-item-${ETC_TIMER_ID}`,
      `context-item-${WORKER_TEMPLATE_ID}`,
      `context-item-${WORKER_A_ID}`,
      `context-item-${WORKER_B_ID}`,
      `context-item-${VENDOR_TIMER_ID}`,
    ]);
  });

  it("search reaches and focuses the vendor description of a shadowed timer", async () => {
    render(<App />);
    await searchAndSelect("vendor backup");
    const row = await screen.findByTestId(`context-item-${VENDOR_TIMER_ID}`);
    await waitFor(() => expect(row).toHaveFocus());
    expect(
      screen.getByTestId(`context-item-${ETC_TIMER_ID}`),
    ).not.toHaveFocus();
  });

  it.each([
    ["worker@a", WORKER_A_ID],
    ["worker@b", WORKER_B_ID],
  ])(
    "search reaches and focuses instance %s's own row, not its template's",
    async (query, id) => {
      render(<App />);
      await searchAndSelect(query);
      const row = await screen.findByTestId(`context-item-${id}`);
      await waitFor(() => expect(row).toHaveFocus());
      for (const other of [WORKER_TEMPLATE_ID, WORKER_A_ID, WORKER_B_ID]) {
        if (other !== id) {
          expect(screen.getByTestId(`context-item-${other}`)).not.toHaveFocus();
        }
      }
    },
  );
});
