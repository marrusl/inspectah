/**
 * The Not carried group inside the packages view, against a stubbed fetch
 * so the assertion is on the request body the server actually receives.
 *
 * The fake server applies the projection contract
 * (process-docs/skills/not-carried-auto-packages.md, Refine projection
 * contract): an include removes the row and adds the package to `packages`
 * as an included decision; a re-exclude puts the row back.
 */
import { recordedPackage, recordedBaselineSummary } from "../../test-utils/recordedRows";
import { useState } from "react";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {
  MainContent,
  leftUnchangedMessage,
  leftUnchangedRefusal,
} from "../MainContent";
import { ApiError } from "../../api/types";
import type {
  NotCarriedRow,
  RefinedPackage,
  ViewResponse,
} from "../../api/types";
import { mockStats } from "../../test-utils/mockStats";

const FIREWALLD: NotCarriedRow = {
  item_id: { kind: "Package", key: { name: "firewalld", arch: "noarch" } },
  display_name: "firewalld",
  source_repo: "baseos",
  enabled_units: ["firewalld.service"],
  owns_enabled_unit: true,
  changed_files: false,
  notable: true,
};
const PYTHON3_FIREWALL: NotCarriedRow = {
  item_id: {
    kind: "Package",
    key: { name: "python3-firewall", arch: "noarch" },
  },
  display_name: "python3-firewall",
  source_repo: "baseos",
  enabled_units: [],
  owns_enabled_unit: false,
  changed_files: false,
  notable: false,
};

function packageFor(row: NotCarriedRow, include: boolean): RefinedPackage {
  return {
    ...recordedPackage(),
    entry: { ...recordedPackage().entry, name: row.item_id.key.name, version: "1.3.4", release: "1.el10", arch: row.item_id.key.arch, state: "added", disposition: { kind: "decided", include, edited: false }, source_repo: row.source_repo },
    triage: {
      triage: { mode: "single_host", baseline: null },
      primary_reason: "package_baseline_match",
      annotations: [],
    },
  } as RefinedPackage;
}

function makeView(
  rows: NotCarriedRow[],
  packages: RefinedPackage[],
): ViewResponse {
  return {
    packages,
    config_files: [],
    containerfile_preview: "",
    baseline_summary: recordedBaselineSummary(),
    stats: mockStats(),
    generation: 1,
    autosave: { state: "none" },
    repo_groups: [],
    repo_owned: [],
    version_changes: [],
    unit_states: [],
    unit_dropins: [],
    mount_findings: [],
    manual_links: [],
    undetermined_installs: [],
    quadlets: [],
    flatpaks: [],
    declined_generated: [],
    cron_files: [],
    local_timers: [],
    sysctl: { state: "unavailable", reason: "not collected" },
    tuned: [],
    kernel_arguments: [],
    users_groups_decisions: [],
    local_user_delivery: "provisioning",
    credentials_in_image: { hashes: false, keys: false },
    image_users_without_login: [],
    package_groups: [],
    session_is_sensitive: false,
    not_carried_packages: rows,
    not_carried_notice: null,
    machine_state: [],
    machine_state_steps: [],
    machine_state_notices: [],
    batch_exclude_targets: {},
  };
}

const ORIGINAL_ROWS = [FIREWALLD, PYTHON3_FIREWALL];

/** Applies SetInclude on a listed package the way the server does. */
function fakeServer() {
  const bodies: unknown[] = [];
  const fetchImpl = vi.fn(async (url: string, init?: RequestInit) => {
    if (url !== "/api/op") throw new Error(`unexpected fetch: ${url}`);
    const body = JSON.parse(String(init?.body));
    bodies.push(body);
    const { include } = body.target;
    // Included: the row leaves the list (python3-firewall stays: the known
    // limit) and firewalld is an included, changed decision. Re-excluded:
    // back to the original list, and the leaf filter drops the package.
    const view = include
      ? makeView([PYTHON3_FIREWALL], [packageFor(FIREWALLD, true)])
      : makeView(ORIGINAL_ROWS, []);
    return { ok: true, json: async () => view } as Response;
  });
  return { fetchImpl, bodies };
}

function Harness({
  initial,
  onMutationError = (err) => {
    throw err;
  },
}: {
  initial: ViewResponse;
  onMutationError?: (err: Error) => void;
}) {
  const [viewData, setViewData] = useState(initial);
  return (
    <MainContent
      activeSection="packages"
      loading={false}
      viewData={viewData}
      sections={null}
      onViewUpdate={setViewData}
      onMutationError={onMutationError}
      sectionSearchOpen={false}
      onSectionSearchClose={vi.fn()}
    />
  );
}

let server: ReturnType<typeof fakeServer>;
beforeEach(() => {
  server = fakeServer();
  vi.stubGlobal("fetch", server.fetchImpl);
});
afterEach(() => {
  vi.unstubAllGlobals();
});

/** Expands the group and the count line of the rows that are not notable. */
async function expandGroup(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: /not carried/i }));
  const rest = screen.queryByRole("button", {
    name: /no enabled unit and no changed files/,
  });
  if (rest) await user.click(rest);
}

describe("MainContent: the Not carried group", () => {
  it("shows no group when the list is empty", () => {
    render(<Harness initial={makeView([], [])} />);
    expect(screen.queryByTestId("not-carried-group")).toBeNull();
  });

  it("renders the group in the packages view", () => {
    render(<Harness initial={makeView(ORIGINAL_ROWS, [])} />);
    expect(screen.getByTestId("not-carried-group")).toBeInTheDocument();
  });

  it("sends the contract's SetInclude op body and the row leaves the group", async () => {
    const user = userEvent.setup();
    render(<Harness initial={makeView(ORIGINAL_ROWS, [])} />);
    await expandGroup(user);

    await user.click(screen.getByRole("button", { name: "Include firewalld" }));

    expect(server.bodies).toEqual([
      {
        kind: "Op",
        op: "SetInclude",
        target: {
          item_id: {
            kind: "Package",
            key: { name: "firewalld", arch: "noarch" },
          },
          include: true,
          acknowledged: false,
        },
      },
    ]);
    await waitFor(() =>
      expect(
        screen.queryByTestId("not-carried-row-firewalld.noarch"),
      ).toBeNull(),
    );
    // The known limit: its dependency is still listed.
    expect(
      screen.getByTestId("not-carried-row-python3-firewall.noarch"),
    ).toBeInTheDocument();
    // And it is now an included row in the package list.
    expect(
      screen.getByRole("checkbox", { name: "firewalld.noarch" }),
    ).toBeChecked();
  });

  it("re-excluding from the package's own row brings the row back", async () => {
    const user = userEvent.setup();
    render(<Harness initial={makeView(ORIGINAL_ROWS, [])} />);
    await expandGroup(user);
    await user.click(screen.getByRole("button", { name: "Include firewalld" }));
    const checkbox = await screen.findByRole("checkbox", {
      name: "firewalld.noarch",
    });

    await user.click(checkbox);

    expect(server.bodies[1]).toEqual({
      kind: "Op",
      op: "SetInclude",
      target: {
        item_id: {
          kind: "Package",
          key: { name: "firewalld", arch: "noarch" },
        },
        include: false,
        acknowledged: false,
      },
    });
    const group = await screen.findByTestId("not-carried-group");
    await waitFor(() =>
      expect(
        within(group).getByTestId("not-carried-row-firewalld.noarch"),
      ).toBeInTheDocument(),
    );
  });

  it("sends one request for a double click and re-enables Include after a failure", async () => {
    // Hold the request open so the second click lands while it is in flight.
    const bodies: unknown[] = [];
    let fail: (err: Error) => void = () => {};
    vi.stubGlobal(
      "fetch",
      vi.fn((_url: string, init?: RequestInit) => {
        bodies.push(JSON.parse(String(init?.body)));
        return new Promise<Response>((_resolve, reject) => {
          fail = reject;
        });
      }),
    );
    const onMutationError = vi.fn();
    const user = userEvent.setup();
    render(
      <Harness
        initial={makeView(ORIGINAL_ROWS, [])}
        onMutationError={onMutationError}
      />,
    );
    await expandGroup(user);
    const include = screen.getByRole("button", { name: "Include firewalld" });

    await user.dblClick(include);

    expect(bodies).toHaveLength(1);
    expect(include).toBeDisabled();
    // Only the row in flight is held; the others stay clickable.
    expect(
      screen.getByRole("button", { name: "Include python3-firewall" }),
    ).toBeEnabled();

    fail(new Error("connection reset"));

    await waitFor(() => expect(include).toBeEnabled());
    expect(onMutationError).toHaveBeenCalledTimes(1);
  });

  it("ignores a second click that lands before the button re-renders", async () => {
    const bodies: unknown[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((_url: string, init?: RequestInit) => {
        bodies.push(JSON.parse(String(init?.body)));
        return new Promise<Response>(() => {});
      }),
    );
    const user = userEvent.setup();
    render(<Harness initial={makeView(ORIGINAL_ROWS, [])} />);
    await expandGroup(user);
    const include = screen.getByRole("button", { name: "Include firewalld" });

    // Both clicks inside one act: React has not re-rendered, so the button is
    // still enabled in the DOM when the second click arrives.
    act(() => {
      include.click();
      include.click();
    });

    expect(bodies).toHaveLength(1);
  });
});

/**
 * A package with no repo source is at `warn`: its include waits on a
 * confirmation, and only the confirmation sends `acknowledged: true`
 * (spec § 9.1). Without it the server refuses the include.
 */
describe("MainContent: including a package with no repo source", () => {
  function unknownSource(): RefinedPackage {
    const pkg = packageFor(FIREWALLD, false);
    pkg.entry.disposition = {
      kind: "decided",
      include: false,
      reason: { kind: "unknown_provenance" },
      edited: false,
    };
    return pkg;
  }

  it("asks first, sends nothing on Cancel, and acknowledges on confirm", async () => {
    const user = userEvent.setup();
    render(<Harness initial={makeView(ORIGINAL_ROWS, [unknownSource()])} />);
    await expandGroup(user);

    await user.click(screen.getByRole("button", { name: "Include firewalld" }));
    const dialog = await screen.findByTestId("package-confirm");
    expect(within(dialog).getByText("firewalld.noarch")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(server.bodies).toEqual([]);

    await user.click(screen.getByRole("button", { name: "Include firewalld" }));
    await user.click(
      within(await screen.findByTestId("package-confirm")).getByRole("button", {
        name: "Include in image",
      }),
    );
    expect(server.bodies).toEqual([
      {
        kind: "Op",
        op: "SetInclude",
        target: {
          item_id: {
            kind: "Package",
            key: { name: "firewalld", arch: "noarch" },
          },
          include: true,
          acknowledged: true,
        },
      },
    ]);
  });
});

describe("leftUnchangedMessage", () => {
  it("names each package a cascade left out, and is null for none", () => {
    expect(leftUnchangedMessage(undefined)).toBeNull();
    expect(leftUnchangedMessage([])).toBeNull();
    expect(
      leftUnchangedMessage([
        { kind: "Package", key: { name: "mytool", arch: "x86_64" } },
      ]),
    ).toBe(
      "1 package needs confirmation and stayed excluded: mytool.x86_64. Include each from its row.",
    );
  });
});

describe("leftUnchangedRefusal", () => {
  it("reads the rows from a warn_rows_left_unchanged refusal only", () => {
    const pkg = { kind: "Package", key: { name: "mytool", arch: "x86_64" } } as const;
    expect(
      leftUnchangedRefusal(
        new ApiError(422, { error: "warn_rows_left_unchanged", item_ids: [pkg] } as {
          error: string;
        }),
      ),
    ).toEqual([pkg]);
    expect(
      leftUnchangedRefusal(new ApiError(422, { error: "row_locked" })),
    ).toBeNull();
    expect(leftUnchangedRefusal(new Error("x"))).toBeNull();
  });
});
