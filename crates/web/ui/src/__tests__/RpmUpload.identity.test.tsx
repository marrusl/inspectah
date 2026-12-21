/// <reference types="vite/client" />
/**
 * Two packages whose name and arch join to the same `name.arch`, through
 * the whole application: `custom-tool.x86` for `noarch` and `custom-tool`
 * for `x86.noarch` both spell `custom-tool.x86.noarch`. The server records
 * an upload by the pair, so the page has to as well: its row state, its
 * needs-upload count and its removal request. `fetch` is the only thing
 * replaced.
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
import userEvent from "@testing-library/user-event";
import App from "../App";

const FIXTURES = import.meta.glob<{ default: unknown }>(
  "./fixtures/system-tuning/repos*.json",
  { eager: true },
);

function fixture(name: string): unknown {
  const entry = FIXTURES[`./fixtures/system-tuning/${name}.json`];
  if (!entry) throw new Error(`no recorded fixture ${name}.json`);
  return structuredClone(entry.default);
}

/** Both rows display, and are labelled, by this one string. */
const JOINED = "custom-tool.x86.noarch";
/** The package an upload matches in these tests. */
const MATCHED = { name: "custom-tool.x86", arch: "noarch" };
/** The package whose name and arch join to the same string. */
const OTHER = { name: "custom-tool", arch: "x86.noarch" };

type Which = "matched" | "other";

const UPLOADED = {
  repoless_cached: true,
  uploaded: true,
  cache_path: "/uploads/custom-tool.rpm",
};
const NOT_UPLOADED = { repoless_cached: false, uploaded: false };

interface ViewPackage {
  entry: Record<string, unknown> & { name: string };
}

/**
 * The repo host's view, with tool-a replaced by the two colliding
 * packages in `order`, and the ones named in `uploaded` uploaded.
 */
function view(
  order: Which[],
  uploaded: Which[],
  generation: number,
): { generation: number } {
  const v = fixture("repos.view") as {
    generation: number;
    packages: ViewPackage[];
  };
  v.generation = generation;
  const at = v.packages.findIndex((p) => p.entry.name === "tool-a");
  const template = v.packages[at];
  const rows = order.map((which) => {
    const pkg = structuredClone(template);
    Object.assign(pkg.entry, which === "matched" ? MATCHED : OTHER, {
      repoless_annotation: "No repo source: upload the RPM",
      ...(uploaded.includes(which) ? UPLOADED : NOT_UPLOADED),
    });
    return pkg;
  });
  v.packages.splice(at, 1, ...rows);
  return v;
}

const MATCHED_RESPONSE = {
  uploaded: 1,
  matched: JOINED,
  matched_name: MATCHED.name,
  matched_arch: MATCHED.arch,
  status: "matched",
  generation: 1,
};

/** A view request the test answers when it chooses. */
type Held = (view: unknown) => void;

const deletes: string[] = [];
/** Bodies of the package ops the page sent; none is ever answered. */
const ops: unknown[] = [];

/**
 * Serve `first` as the page's first view and hold every later view
 * request. An upload answers with `uploadBody`, a removal with the next
 * generation.
 */
function serve(first: unknown, uploadBody: unknown = MATCHED_RESPONSE): Held[] {
  const held: Held[] = [];
  let firstServed = false;
  deletes.length = 0;
  ops.length = 0;
  const routes: Record<string, unknown> = {
    "/api/health": fixture("repos.health"),
    "/api/groups": fixture("repos.groups"),
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      if (url === "/api/upload-rpm" && init?.method === "POST") {
        return { ok: true, status: 200, json: async () => uploadBody };
      }
      if (url.startsWith("/api/upload-rpm/") && init?.method === "DELETE") {
        deletes.push(url);
        return {
          ok: true,
          status: 200,
          json: async () => ({ status: "removed", generation: 2 }),
        };
      }
      if (url === "/api/op" && init?.method === "POST") {
        ops.push(JSON.parse(String(init.body)));
        return new Promise(() => {});
      }
      if (url === "/api/view") {
        if (!firstServed) {
          firstServed = true;
          return { ok: true, status: 200, json: async () => first };
        }
        return new Promise((resolve) => {
          held.push((v) =>
            resolve({ ok: true, status: 200, json: async () => v }),
          );
        });
      }
      if (!(url in routes)) {
        return { ok: false, status: 404, json: async () => ({ error: url }) };
      }
      return { ok: true, status: 200, json: async () => routes[url] };
    }),
  );
  return held;
}

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  vi.unstubAllGlobals();
});

/** The colliding rows, in the snapshot's order. */
function rows(order: Which[]): Record<Which, HTMLElement> {
  const found = screen.getAllByTestId(`package-row-${JOINED}`);
  expect(found).toHaveLength(2);
  return {
    [order[0]]: found[0],
    [order[1]]: found[1],
  } as Record<Which, HTMLElement>;
}

async function uploadThrough(row: HTMLElement) {
  await userEvent.click(
    await within(row).findByRole("button", { name: `Upload RPM for ${JOINED}` }),
  );
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(dialog.querySelector('input[type="file"]')!, {
    target: {
      files: [
        new File(["rpm"], "custom-tool-1.0-1.el9.noarch.rpm", {
          type: "application/x-rpm",
        }),
      ],
    },
  });
  await userEvent.click(
    within(dialog).getByRole("button", { name: "Confirm upload" }),
  );
  await userEvent.click(
    await within(dialog).findByRole("button", { name: "Done" }),
  );
}

/** Only the matched row is uploaded; the other still needs its RPM. */
function expectOnlyMatchedUploaded(order: Which[]) {
  const r = rows(order);
  expect(within(r.matched).getByText("RPM provided")).toBeInTheDocument();
  expect(within(r.other).queryByText("RPM provided")).toBeNull();
  expect(
    within(r.other).getByRole("button", { name: `Upload RPM for ${JOINED}` }),
  ).toBeInTheDocument();
  expect(
    within(r.other).queryByRole("button", { name: /Remove uploaded RPM/ }),
  ).toBeNull();
  expect(
    screen.getByRole("button", { name: /^Upload RPMs \(1\)/ }),
  ).toBeInTheDocument();
}

const ORDERS: { label: string; order: Which[] }[] = [
  { label: "the matched package first", order: ["matched", "other"] },
  { label: "the matched package second", order: ["other", "matched"] },
];

describe.each(ORDERS)("two packages that join to one name.arch, $label", ({ order }) => {
  it("an upload credits only the package the server matched, before and after a refetch", async () => {
    const held = serve(view(order, [], 0));
    render(<App />);
    await screen.findAllByTestId(`package-row-${JOINED}`);
    expect(
      await screen.findByRole("button", { name: /^Upload RPMs \(2\)/ }),
    ).toBeInTheDocument();

    // Through the other row's control: the server names the package its
    // header matched, whichever row the dialog was opened from.
    await uploadThrough(rows(order).other);
    expectOnlyMatchedUploaded(order);

    await waitFor(() => expect(held.length).toBeGreaterThan(0));
    await act(async () => held[held.length - 1](view(order, ["matched"], 1)));
    expectOnlyMatchedUploaded(order);
  });

  it("each row's Remove names its own package", async () => {
    serve(view(order, ["matched", "other"], 0));
    render(<App />);
    await screen.findAllByTestId(`package-row-${JOINED}`);

    await userEvent.click(
      await within(rows(order).other).findByRole("button", {
        name: `Remove uploaded RPM for ${JOINED}`,
      }),
    );
    expect(deletes).toEqual(["/api/upload-rpm/custom-tool/x86.noarch"]);
    // Until the server's next view, the matched row keeps its upload.
    const r = rows(order);
    expect(within(r.matched).getByText("RPM provided")).toBeInTheDocument();
    await waitFor(() =>
      expect(
        within(rows(order).other).getByRole("button", {
          name: `Upload RPM for ${JOINED}`,
        }),
      ).toBeInTheDocument(),
    );

    await userEvent.click(
      within(rows(order).matched).getByRole("button", {
        name: `Remove uploaded RPM for ${JOINED}`,
      }),
    );
    expect(deletes).toEqual([
      "/api/upload-rpm/custom-tool/x86.noarch",
      "/api/upload-rpm/custom-tool.x86/noarch",
    ]);
  });

  it("a response without the matched name and arch credits no row", async () => {
    const { matched_name: _n, matched_arch: _a, ...joinedOnly } =
      MATCHED_RESPONSE;
    serve(view(order, [], 0), joinedOnly);
    render(<App />);
    await screen.findAllByTestId(`package-row-${JOINED}`);

    await uploadThrough(rows(order).matched);
    const r = rows(order);
    expect(within(r.matched).queryByText("RPM provided")).toBeNull();
    expect(within(r.other).queryByText("RPM provided")).toBeNull();
    expect(
      screen.getByRole("button", { name: /^Upload RPMs \(2\)/ }),
    ).toBeInTheDocument();
  });

  it("each row's toggle sends its own package and holds only its own control", async () => {
    serve(view(order, ["matched", "other"], 0));
    render(<App />);
    await screen.findAllByTestId(`package-row-${JOINED}`);

    await userEvent.click(
      within(rows(order).other).getByRole("checkbox", { name: JOINED }),
    );
    await waitFor(() => expect(ops).toHaveLength(1));
    expect(ops[0]).toMatchObject({
      op: "SetInclude",
      target: { item_id: { kind: "Package", key: OTHER } },
    });
    const r = rows(order);
    expect(within(r.other).getByRole("checkbox", { name: JOINED })).toBeDisabled();
    expect(
      within(r.matched).getByRole("checkbox", { name: JOINED }),
    ).not.toBeDisabled();

    await userEvent.click(
      within(r.matched).getByRole("checkbox", { name: JOINED }),
    );
    await waitFor(() => expect(ops).toHaveLength(2));
    expect(ops[1]).toMatchObject({
      target: { item_id: { kind: "Package", key: MATCHED } },
    });
  });

  it("closing the upload dialog returns focus to the button that opened it", async () => {
    serve(view(order, [], 0));
    render(<App />);
    await screen.findAllByTestId(`package-row-${JOINED}`);

    const trigger = within(rows(order).other).getByRole("button", {
      name: `Upload RPM for ${JOINED}`,
    });
    await userEvent.click(trigger);
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(trigger).toHaveFocus();
  });
});

it("a package name with a quote opens its upload dialog and gets focus back", async () => {
  const quoted = 'say"hi';
  const v = view(["matched"], [], 0) as unknown as { packages: ViewPackage[] };
  const pkg = v.packages.find((p) => p.entry.name === MATCHED.name)!;
  pkg.entry.name = quoted;
  serve(v);
  render(<App />);

  const trigger = await screen.findByRole("button", {
    name: `Upload RPM for ${quoted}.${MATCHED.arch}`,
  });
  await userEvent.click(trigger);
  const dialog = await screen.findByRole("dialog");
  await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(trigger).toHaveFocus();
});
