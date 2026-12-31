/**
 * Portal navigation tests.
 *
 * Proves that calling the portal navigation (banner/search → expand variant)
 * twice with the same target keeps the variant view open (doesn't toggle shut)
 * (#3), and that a target the user navigated away from is not revealed when
 * they come back to its section.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import {
  render,
  screen,
  waitFor,
  act,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import type {
  AggregateViewResponse,
  AggregateHealthInfo,
  HealthResponse,
} from "../../../api/types";
import { bannerView, recordedRow } from "./recordedRows";

// ---------------------------------------------------------------------------
// Module mocks
// ---------------------------------------------------------------------------

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: (...args: unknown[]) =>
    mockFetchAggregateView(...(args as [])),
  // A recorded diff body (`e2e_fixtures_test`); no case here reads it.
  fetchAggregateDiff: async () =>
    (await import("../../../../e2e/fixtures/post-responses/aggregate-diff/success.json")).default,
}));

vi.mock("../../../api/client", () => ({
  applyOp: vi.fn().mockResolvedValue({}),
  undo: vi.fn().mockResolvedValue({}),
  redo: vi.fn().mockResolvedValue({}),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

// ---------------------------------------------------------------------------
// localStorage stub
// ---------------------------------------------------------------------------

function createStorageStub(): Storage {
  let store: Record<string, string> = {};
  return {
    getItem: (key: string) => store[key] ?? null,
    setItem: (key: string, value: string) => {
      store[key] = value;
    },
    removeItem: (key: string) => {
      delete store[key];
    },
    clear: () => {
      store = {};
    },
    get length() {
      return Object.keys(store).length;
    },
    key: (index: number) => Object.keys(store)[index] ?? null,
  };
}

if (typeof globalThis.localStorage === "undefined") {
  Object.defineProperty(globalThis, "localStorage", {
    value: createStorageStub(),
    writable: true,
  });
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

// The banner fleet's hosts: two, so no zones.
const MOCK_AGGREGATE: AggregateHealthInfo = {
  host_count: 2,
  hostnames: ["ban-a.example.com", "ban-b.example.com"],
  zones_active: false,
  variant_count: 1,
  label: "test-aggregate",
  merged_at: "2025-01-01T00:00:00Z",
};

const MOCK_HEALTH: HealthResponse = {
  status: "ok",
  host: {
    hostname: "host1",
    os_name: "RHEL",
    os_version: "9.4",
    os_id: "rhel",
    system_type: "physical",
    schema_version: 1,
  },
  completeness: "full",
  policy: { distro_repos: [] },
  aggregate: MOCK_AGGREGATE,
  session_is_sensitive: false,
};

/**
 * The recorded banner view (`e2e_fixtures_test`): two hosts, flat. Its one
 * actionable variant item is `/etc/app/z.conf`, listed in Configuration
 * Files after `/etc/app/a.conf`; System Tuning renders through the same
 * section content.
 */
function makeAggregateViewWithVariants(): AggregateViewResponse {
  return structuredClone(bannerView);
}

/** The target's `data-item-id`, as the server sends its id. */
const TARGET_ID = JSON.stringify(
  recordedRow(bannerView, "config", "/etc/app/z.conf").item_id,
);
const TARGET_SELECTOR = `[data-item-id='${TARGET_ID}']`;

/** The banner's link to the target. */
const NAVIGATE = /navigate to \/etc\/app\/z\.conf/i;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  mockFetchAggregateView.mockReset();
  localStorage.clear();
});

/**
 * The sidebar's link labelled `label`, once `/api/groups` has answered: the
 * sidebar lists the sent sections flat until then and regroups them after,
 * replacing every link.
 */
async function sidebarLink(label: string): Promise<HTMLElement> {
  const sidebar = await screen.findByTestId("aggregate-sidebar");
  await waitFor(() => expect(sidebar.querySelector("section")).not.toBeNull());
  return within(sidebar).getByRole("link", { name: new RegExp(`^${label} `) });
}

describe("portal idempotency", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("calling banner navigate twice with same target keeps variant view open", async () => {
    const view = makeAggregateViewWithVariants();
    mockFetchAggregateView.mockResolvedValue(view);
    const scroll = vi.spyOn(Element.prototype, "scrollIntoView");

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);

    // Wait for aggregate content
    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });

    // Navigate to the config section so the banner shows the config item
    const configNav = await sidebarLink("Configuration Files");
    await userEvent.click(configNav);

    // AggregateBanner should be visible with actionable variants for this section
    const banner = screen.getByTestId("aggregate-banner");
    expect(banner).toBeInTheDocument();

    // Find the banner navigate button by its aria-label (config path)
    const navButton = screen.getByRole("button", {
      name: NAVIGATE,
    });
    expect(navButton).toBeInTheDocument();

    // First click — should open the variant view via portal navigation
    await act(async () => {
      navButton.click();
    });

    // Wait for variant view to appear and the first reveal to finish
    await waitFor(() => {
      expect(screen.getByTestId("variant-view")).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(scroll).toHaveBeenCalledTimes(1);
    });

    // Second click — same target, should keep variant view open (not toggle shut)
    await act(async () => {
      navButton.click();
    });

    // Wait for the second click's own reveal frame, so it runs while the
    // tree is still mounted rather than racing teardown.
    await waitFor(() => {
      expect(scroll).toHaveBeenCalledTimes(2);
    });

    // Variant view must still be visible — NOT toggled shut
    expect(screen.getByTestId("variant-view")).toBeInTheDocument();
  });
});

describe("superseded portal target", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  /** Hold animation frames so a reveal stays pending until flushed. */
  function holdAnimationFrames() {
    const held = new Map<number, FrameRequestCallback>();
    let nextId = 1;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextId++;
      held.set(id, cb);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      held.delete(id);
    });
    return {
      get pending() {
        return held.size;
      },
      /** Run held frames, including any they schedule, until none remain. */
      flush() {
        while (held.size > 0) {
          const batch = [...held.values()];
          held.clear();
          act(() => {
            for (const cb of batch) cb(0);
          });
        }
      },
      release() {
        vi.mocked(window.requestAnimationFrame).mockRestore();
        vi.mocked(window.cancelAnimationFrame).mockRestore();
      },
    };
  }

  it("does not reveal a target the user left before its reveal ran", async () => {
    mockFetchAggregateView.mockResolvedValue(makeAggregateViewWithVariants());
    const scroll = vi.spyOn(Element.prototype, "scrollIntoView");
    const user = userEvent.setup();

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);
    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });
    await user.click(await sidebarLink("Configuration Files"));

    // Navigate from the banner, but hold the reveal frame so the user can
    // leave the section before it runs.
    const frames = holdAnimationFrames();
    await act(async () => {
      screen
        .getByRole("button", { name: NAVIGATE })
        .click();
    });
    expect(frames.pending).toBeGreaterThan(0);

    // Leave for Packages, which unmounts the section and cancels the
    // reveal, then come back.
    await user.click(await sidebarLink("Packages"));
    await user.click(await sidebarLink("Configuration Files"));
    frames.flush();

    // The returning section must not reveal the abandoned target.
    expect(scroll).not.toHaveBeenCalled();
    expect(document.querySelector(".inspectah-highlight")).toBeNull();

    // A fresh banner request afterwards still reveals its target.
    frames.release();
    await act(async () => {
      screen
        .getByRole("button", { name: NAVIGATE })
        .click();
    });
    const target = document.querySelector(TARGET_SELECTOR);
    expect(target).not.toBeNull();
    await waitFor(() => {
      expect(scroll).toHaveBeenCalledTimes(1);
    });
    expect(scroll.mock.contexts[0]).toBe(target!.firstElementChild);
    expect(target).toHaveClass("inspectah-highlight");
  });

  it("does not reveal a left target when the section content stayed mounted", async () => {
    // System Tuning renders through the same section content, and the
    // section's first row is another file, so the focus a section change
    // gives its first row never lands on the target.
    mockFetchAggregateView.mockResolvedValue(makeAggregateViewWithVariants());
    const scroll = vi.spyOn(Element.prototype, "scrollIntoView");
    const focus = vi.spyOn(HTMLElement.prototype, "focus");
    const user = userEvent.setup();

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);
    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });
    await user.click(await sidebarLink("Configuration Files"));
    const sectionEl = screen.getByTestId("aggregate-section");
    const targetSelector = TARGET_SELECTOR;

    // Navigate from the banner, but hold the reveal frame so the user can
    // leave the section before it runs.
    const frames = holdAnimationFrames();
    await act(async () => {
      screen
        .getByRole("button", { name: NAVIGATE })
        .click();
    });
    expect(frames.pending).toBeGreaterThan(0);

    // Leave for System Tuning and come back. Neither move unmounts the section
    // content, so nothing tears the queued reveal down.
    await user.click(await sidebarLink("System Tuning"));
    expect(screen.getByTestId("aggregate-section")).toBe(sectionEl);
    await user.click(await sidebarLink("Configuration Files"));
    expect(screen.getByTestId("aggregate-section")).toBe(sectionEl);
    // Let the section change's own first-row focus land before the frames.
    await waitFor(() => {
      const first = document.querySelector(
        '[data-testid="aggregate-content"] [data-testid="aggregate-item-row"]',
      );
      expect(first).not.toBeNull();
      expect(first).not.toHaveAttribute("data-item-id", TARGET_ID);
      expect(document.activeElement).toBe(first);
    });
    const target = document.querySelector(targetSelector);
    expect(target).not.toBeNull();
    focus.mockClear();
    frames.flush();

    // The abandoned target is not scrolled to, highlighted or focused.
    expect(scroll).not.toHaveBeenCalled();
    expect(document.querySelector(".inspectah-highlight")).toBeNull();
    expect(focus.mock.contexts).not.toContain(target);

    // A fresh banner request afterwards still reveals its target.
    frames.release();
    await act(async () => {
      screen
        .getByRole("button", { name: NAVIGATE })
        .click();
    });
    await waitFor(() => {
      expect(scroll).toHaveBeenCalledTimes(1);
    });
    const revealed = document.querySelector(targetSelector);
    expect(scroll.mock.contexts[0]).toBe(revealed!.firstElementChild);
    expect(revealed).toHaveClass("inspectah-highlight");
    await waitFor(() => {
      expect(document.activeElement).toBe(revealed);
    });
  });
});
