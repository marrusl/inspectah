/**
 * Section search in the units section (spec § 6.12, § 6.9 row 5, § 6.4
 * counts, § 9.2). U24.
 *
 * Mounts `App` with `fetch` as the only thing replaced, opens the units
 * section, and opens section search with `/` as an operator does.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";
import type { ReferenceSection, ViewResponse } from "../api/types";
import { emptyView } from "../test-utils/emptyView";
import {
  groupUnits,
  keyFields,
  showGroups,
  shownRowCount,
  type FilterValue,
  type UnitFields,
} from "../components/unitOutcome";
import { loadUnitFields, withFilesLeftOut } from "./fixtures/systemd-units/load";

const kitchenSink = loadUnitFields("kitchen-sink");

const NO_MATCH_TITLE = "No items match your search";
const STRING_14 = "No units match this filter.";

/** A word of cups.service's reason, and of no other field of its row. */
const DECLINED_WORD = "socket";
/** Words of the upholds link's advisory line, and of no other row. */
const ADVISORY_WORDS = "restart loop";
/** sshd.service's orphan full shadow: its path, which no other row's text holds. */
const SSHD_ORPHAN_PATH = "/etc/systemd/system/sshd.service";
const SSHD_ORPHAN_KEY = JSON.stringify(["dropin", SSHD_ORPHAN_PATH]);
const planted = loadUnitFields("planted");
const REQUIRES_LINK_KEY = JSON.stringify(["manual_link", "requires", "multi-user.target", "multi-link-demo.service"]);
const FOREIGN_INSTALL_KEY = JSON.stringify(["undetermined_install", "demo.service"]);
const DATA_MOUNT_KEY = JSON.stringify(["mount_finding", "data-demo.mount"]);
const UPHELD_LINK_KEY = JSON.stringify(["manual_link", "upholds", "multi-user.target", "driftify-upheld.service"]);

const HEALTH = {
  status: "ready",
  host: {
    hostname: "testhost",
    os_name: "RHEL",
    os_version: "10.2",
    os_id: "rhel",
    system_type: "physical",
    schema_version: 1,
  },
  completeness: "full",
  policy: { distro_repos: ["baseos", "appstream"] },
};

const GROUPS = [
  {
    slug: "system",
    label: "System",
    sections: [{ id: "units", label: "Systemd units", is_triage: true }],
    has_actionable_sections: true,
  },
];

const SECTIONS: ReferenceSection[] = [];

/** Requests the app sent that would change the session. */
let mutatingRequests: string[] = [];

function serve(view: ViewResponse) {
  const routes: Record<string, unknown> = {
    "/api/health": HEALTH,
    "/api/groups": GROUPS,
    "/api/view": view,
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
}

beforeEach(() => {
  mutatingRequests = [];
});

afterEach(() => {
  vi.unstubAllGlobals();
  expect(mutatingRequests).toEqual([]);
});

/** Mounts `App` on the units section with these unit fields. */
async function openUnits(fields: UnitFields) {
  serve(emptyView({ ...fields }));
  render(<App />);
  const nav = await screen.findByRole("navigation", { name: "Sections" });
  await userEvent.click(await within(nav).findByRole("link", { name: /^Systemd units/ }));
  await screen.findByTestId("service-section");
  // Let the section's own focus on opening settle before `/` is pressed.
  await act(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
}

/** Opens section search with `/`. */
async function openSearch(): Promise<HTMLInputElement> {
  await userEvent.keyboard("/");
  return (await screen.findByRole("textbox", { name: "Filter section items" })) as HTMLInputElement;
}

async function search(query: string): Promise<HTMLInputElement> {
  const box = await openSearch();
  await userEvent.clear(box);
  if (query !== "") await userEvent.type(box, query);
  return box;
}

function bar(): HTMLElement {
  return screen.getByRole("group", { name: "Show" });
}

function barTexts(): string[] {
  return within(bar())
    .getAllByRole("button")
    .map((b) => b.textContent ?? "");
}

async function selectFilter(label: string) {
  await userEvent.click(within(bar()).getByRole("button", { name: new RegExp(`^${label} \\d+$`) }));
}

/** The search box's result count, 0 when it shows none. */
function resultCount(): number {
  const text = within(screen.getByTestId("section-search")).queryByText(/^\d+ match(es)?$/)?.textContent;
  return text ? Number.parseInt(text, 10) : 0;
}

/** shownRowCount on the model, with no pins. */
function modelCount(fields: UnitFields, filter: FilterValue, query: string): number {
  return shownRowCount(
    showGroups(groupUnits(keyFields(fields)), { filter, query, pins: new Set() }),
  );
}

function rows(): HTMLElement[] {
  return Array.from(
    screen.getByTestId("service-section").querySelectorAll<HTMLElement>('[role="row"]'),
  );
}

function rowKeys(): string[] {
  return rows().map((r) => r.getAttribute("data-unit-key") ?? "");
}

function groupTitles(): string[] {
  return Array.from(document.querySelectorAll('[id^="unit-group-title-"]')).map(
    (el) => el.textContent ?? "",
  );
}

function header(title: string): HTMLElement {
  const titleEl = Array.from(document.querySelectorAll('[id^="unit-group-title-"]')).find(
    (el) => el.textContent === title,
  );
  expect(titleEl, `no group titled ${title}`).toBeDefined();
  return titleEl!.closest("button") as HTMLElement;
}

/** The count badge's text in a header, or null when it has none. */
function headerCount(title: string): string | null {
  return header(title).querySelector(".pf-v6-c-badge")?.textContent ?? null;
}

function follows(a: Node, b: Node): boolean {
  return (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
}

describe("U24: section search in the units section (§ 6.12, § 9.2)", () => {
  it("opens on / between the heading and the filter bar", async () => {
    await openUnits(kitchenSink);
    const box = await openSearch();
    const heading = screen.getByRole("heading", { level: 2, name: "Systemd units" });
    expect(follows(heading, box)).toBe(true);
    expect(follows(box, bar())).toBe(true);
    expect(box).toHaveFocus();
  });

  it("finds a unit row by a word of its reason or of a command", async () => {
    await openUnits(kitchenSink);
    await search("systemctl disable -- cups.socket");
    expect(rows().map((r) => r.getAttribute("data-testid"))).toEqual(["service-item-cups.service"]);
    await search(DECLINED_WORD);
    expect(screen.getByTestId("service-item-cups.service")).toBeInTheDocument();
    expect(screen.queryByTestId("service-item-httpd.service")).not.toBeInTheDocument();
  });

  it("finds a parent by a drop-in path and shows all its drop-ins", async () => {
    await openUnits(kitchenSink);
    await search("override.conf");
    const httpd = screen.getByTestId("service-group-httpd.service");
    expect(within(httpd).getAllByTestId(/^dropin-item-/)).toHaveLength(2);
  });

  it("finds a reported row by a word of its advisory line, and only it", async () => {
    await openUnits(kitchenSink);
    await search(ADVISORY_WORDS);
    expect(rows().map((r) => r.getAttribute("data-unit-key"))).toEqual([UPHELD_LINK_KEY]);
  });

  it.each(["cups", DECLINED_WORD, "override.conf", "enabled", ADVISORY_WORDS])(
    "gives the search box shownRowCount as its result count (%s)",
    async (query) => {
      await openUnits(kitchenSink);
      await search(query);
      const expected = modelCount(kitchenSink, "all", query);
      expect(expected).toBeGreaterThan(0);
      expect(resultCount()).toBe(expected);
    },
  );

  it("does not find an excluded unit by the note its row hides, and finds the carried one", async () => {
    const note = "not enabled alongside it";
    const fields = loadUnitFields("kitchen-sink");
    const cups = fields.unit_states.find((r) => r.unit === "cups.service")!;
    delete cups.declined;
    cups.disposition = { kind: "decided", include: false, edited: false };
    fields.unit_states.push({
      ...cups,
      unit: "carried-also.service",
      disposition: { kind: "decided", include: true, edited: false },
    });
    await openUnits(fields);
    expect(screen.getByTestId("service-item-cups.service")).not.toHaveTextContent(note);
    await search(note);
    expect(rowKeys()).toEqual([JSON.stringify(["unit_state", "carried-also.service"])]);
    expect(rows()[0]).toHaveTextContent(note);
  });

  it.each([
    ["only this host's files name it", ["manual_link", "wants", "multi-user.target", "left-out-link.service"]],
    ["install settings not understood", ["undetermined_install", "left-out-install.service"]],
  ])("finds the row labelled %s, and none while every install file is exported", async (label, key) => {
    await openUnits(withFilesLeftOut());
    await search(label);
    expect(rowKeys()).toEqual([JSON.stringify(key)]);
    cleanup();
    await openUnits(kitchenSink);
    await search(label);
    expect(rows()).toHaveLength(0);
    expect(screen.getByText(NO_MATCH_TITLE)).toBeInTheDocument();
  });

  it("counts orphan drop-ins in the result count", async () => {
    await openUnits(kitchenSink);
    // sshd.service is an orphan drop-in: one row, with no outcome.
    await search("sshd");
    expect(rows()).toHaveLength(1);
    expect(resultCount()).toBe(1);
  });

  it("finds a link by its relation phrase: required by shows the requires link and no wants link", async () => {
    await openUnits(planted);
    await search("required by");
    const keys = rowKeys();
    expect(keys).toContain(REQUIRES_LINK_KEY);
    expect(keys.filter((k) => k.startsWith('["manual_link","wants"'))).toEqual([]);
  });

  it("finds an undetermined install by its reason as its line words it", async () => {
    await openUnits(planted);
    await search("does not admit");
    expect(rowKeys()).toContain(FOREIGN_INSTALL_KEY);
  });

  it("finds the administrator's mount finding by its mount point", async () => {
    await openUnits(planted);
    await search("/data/demo");
    expect(rowKeys()).toContain(DATA_MOUNT_KEY);
  });

  it("drops the Services badge while only the orphan drop-in is shown, and brings it back (U37 b)", async () => {
    await openUnits(kitchenSink);
    const box = await search(SSHD_ORPHAN_PATH);
    // Asserted first: the query matches the orphan's path and nothing else.
    expect(rows().map((r) => r.getAttribute("data-unit-key"))).toEqual([SSHD_ORPHAN_KEY]);
    expect(groupTitles()).toEqual(["Services"]);
    expect(headerCount("Services")).toBeNull();
    expect(header("Services")).toHaveAccessibleName("Services, 5 not carried");

    await userEvent.clear(box);
    expect(headerCount("Services")).toBe("11");
    expect(header("Services")).toHaveAccessibleName("Services 11, 5 not carried");
  });

  it("shows the search empty state, not string 14, when a query matches nothing under a filter", async () => {
    await openUnits(kitchenSink);
    await selectFilter("Not carried");
    const box = await search("zzz-matches-nothing");
    expect(screen.getByText(NO_MATCH_TITLE)).toBeInTheDocument();
    expect(screen.queryByText(STRING_14)).not.toBeInTheDocument();
    expect(rows()).toHaveLength(0);
    await userEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(box.value).toBe("");
    expect(screen.queryByText(NO_MATCH_TITLE)).not.toBeInTheDocument();
    expect(screen.getByTestId("service-item-cups.service")).toBeInTheDocument();
  });

  it("Clear filter hands its focus to the search box (§ 6.13)", async () => {
    await openUnits(kitchenSink);
    const box = await search("zzz-matches-nothing");
    await userEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(box.value).toBe("");
    expect(screen.queryByRole("button", { name: "Clear filter" })).not.toBeInTheDocument();
    expect(box).toHaveFocus();
  });

  it("Clear filter leaves focus where it is when it did not have it", async () => {
    await openUnits(kitchenSink);
    const box = await search("zzz-matches-nothing");
    const followUp = within(bar()).getByRole("button", { name: /^Not carried \d+$/ });
    act(() => followUp.focus());
    // A pointer that does not move focus, as Safari's click on a button.
    fireEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(box.value).toBe("");
    expect(followUp).toHaveFocus();
  });

  it("finds each of two links on one row key by its own advisory sentinel (§ 6.12 true duplicates)", async () => {
    const FIRST = "first-twin-sentinel";
    const SECOND = "second-twin-sentinel";
    const fields = loadUnitFields("planted");
    const twins = fields.manual_links.filter((l) => l.unit === "dup-link-demo.service");
    expect(twins).toHaveLength(2);
    twins[0].advisories = [...twins[0].advisories, `# ${FIRST}`];
    twins[1].advisories = [...twins[1].advisories, `# ${SECOND}`];
    const key = JSON.stringify(["manual_link", "wants", "multi-user.target", "dup-link-demo.service"]);
    await openUnits(fields);
    for (const [own, twin] of [
      [FIRST, SECOND],
      [SECOND, FIRST],
    ]) {
      await search(own);
      const shown = rows();
      expect(shown.map((r) => r.getAttribute("data-unit-key")), own).toEqual([key]);
      expect(shown[0].textContent).toContain(own);
      expect(shown[0].textContent).not.toContain(twin);
      expect(resultCount()).toBe(1);
    }
  });

  it("combines with the filter: a carried row's query under Not carried shows only the empty state", async () => {
    await openUnits(kitchenSink);
    await selectFilter("Not carried");
    await search("cockpit");
    expect(rows()).toHaveLength(0);
    expect(screen.getByText(NO_MATCH_TITLE)).toBeInTheDocument();
    expect(screen.queryByText(STRING_14)).not.toBeInTheDocument();
  });

  it("leaves the bar's counts as they are with no query", async () => {
    await openUnits(kitchenSink);
    const before = barTexts();
    await search("cups");
    expect(rows().length).toBeLessThan(modelCount(kitchenSink, "all", ""));
    expect(barTexts()).toEqual(before);
  });

  it("focuses the first shown row on ArrowDown from the box", async () => {
    await openUnits(kitchenSink);
    await search(DECLINED_WORD);
    await userEvent.keyboard("{ArrowDown}");
    expect(screen.getByTestId("service-item-cups.service")).toHaveFocus();
  });

  it("focuses a reported row on ArrowDown when only reported rows are shown", async () => {
    await openUnits(kitchenSink);
    await search(ADVISORY_WORDS);
    await userEvent.keyboard("{ArrowDown}");
    expect(document.activeElement?.getAttribute("data-unit-key")).toBe(UPHELD_LINK_KEY);
  });
});
