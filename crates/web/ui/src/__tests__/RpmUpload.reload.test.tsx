/// <reference types="vite/client" />
/**
 * An RPM uploaded in an earlier page load, through the whole application.
 * The server marks an uploaded package both `uploaded` and
 * `repoless_cached`, so the row has to read the first flag to tell an
 * operator's upload from an RPM the host's dnf cache supplied. `fetch` is
 * the only thing replaced.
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

interface ViewPackage {
  entry: Record<string, unknown> & { name: string };
}

/**
 * The repo host's view at `generation`, with tool-a as given and tool-b
 * found in the host's dnf cache, as the server reports each.
 */
function viewWith(
  toolA: Record<string, unknown>,
  generation = 0,
  recording = "repos.view",
): { generation: number } {
  const view = fixture(recording) as {
    generation: number;
    packages: ViewPackage[];
  };
  view.generation = generation;
  for (const pkg of view.packages) {
    if (pkg.entry.name === "tool-a") {
      Object.assign(pkg.entry, {
        repoless_annotation: "No repo source: upload the RPM",
        ...toolA,
      });
    }
    if (pkg.entry.name === "tool-b") {
      Object.assign(pkg.entry, {
        repoless_annotation: "No repo source: cached RPM bundled",
        repoless_cached: true,
        cache_path: "/var/cache/dnf/tool-b-1.0-1.el9.x86_64.rpm",
      });
    }
  }
  return view;
}

const UPLOADED = {
  repoless_cached: true,
  uploaded: true,
  cache_path: "/uploads/tool-a-1.0-1.el9.x86_64.rpm",
};
const NOT_UPLOADED = { repoless_cached: false };
/** What the server restores when an upload had displaced a dnf-cache RPM. */
const HOST_CACHED = {
  repoless_cached: true,
  uploaded: false,
  cache_path: "/var/cache/dnf/tool-a-1.0-1.el9.x86_64.rpm",
};

/** The single host's two lists: the recording that has tool-a there, and its row. */
const LISTS = [
  ["the main list", "repos.view", "package-row-tool-a.x86_64"],
  ["From excluded repos", "repos-excluded.view", "excluded-package-row-tool-a.x86_64"],
] as const;

let routes: Record<string, unknown>;
const deletes: string[] = [];

function serve(view: unknown, afterDelete: unknown) {
  routes = {
    "/api/health": fixture("repos.health"),
    "/api/groups": fixture("repos.groups"),
    "/api/view": view,
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  deletes.length = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      if (url.startsWith("/api/upload-rpm/") && init?.method === "DELETE") {
        deletes.push(url);
        routes["/api/view"] = afterDelete;
        return {
          ok: true,
          status: 200,
          json: async () => ({
            removed: "tool-a.x86_64",
            status: "removed",
            generation: (afterDelete as { generation: number }).generation,
          }),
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
});
afterEach(() => {
  vi.unstubAllGlobals();
});

describe("an RPM uploaded before the page loaded", () => {
  it("reads as provided, with its removal control, beside a host-cache RPM", async () => {
    serve(viewWith(UPLOADED), viewWith(NOT_UPLOADED, 1));
    render(<App />);

    const uploaded = await screen.findByTestId("package-row-tool-a.x86_64");
    expect(await within(uploaded).findByText("RPM provided")).toBeInTheDocument();
    expect(
      within(uploaded).getByRole("button", {
        name: "Remove uploaded RPM for tool-a.x86_64",
      }),
    ).toBeInTheDocument();
    expect(within(uploaded).queryByText("RPM from host cache")).toBeNull();

    const cached = screen.getByTestId("package-row-tool-b.x86_64");
    expect(within(cached).getByText("RPM from host cache")).toBeInTheDocument();
    expect(within(cached).queryByText("RPM provided")).toBeNull();
    expect(
      within(cached).queryByRole("button", { name: /Remove uploaded RPM/ }),
    ).toBeNull();
  });

  it.each([
    ["shows both versions when they differ", { uploaded_version: "2.0-1.el9" }, true],
    // The server sends no uploaded version when the two are the same.
    ["shows no version when they are the same", {}, false],
  ])("%s, under From excluded repos", async (_, version, shown) => {
    const included = { disposition: { kind: "decided", include: true, edited: true } };
    serve(viewWith({ ...UPLOADED, ...included, ...version }, 0, "repos-excluded.view"), null);
    render(<App />);

    const row = await screen.findByTestId("excluded-package-row-tool-a.x86_64");
    expect(await within(row).findByText("RPM provided")).toBeVisible();
    if (shown) expect(row).toHaveTextContent("Uploaded: 2.0-1.el9 (installed: 1.0)");
    else expect(row).not.toHaveTextContent("Uploaded:");
    expect(within(row).getByRole("checkbox")).toHaveAccessibleName("tool-a.x86_64");
  });

  it("asks for an upload again once the server has removed it", async () => {
    serve(viewWith(UPLOADED), viewWith(NOT_UPLOADED, 1));
    render(<App />);

    const row = await screen.findByTestId("package-row-tool-a.x86_64");
    await userEvent.click(
      await within(row).findByRole("button", {
        name: "Remove uploaded RPM for tool-a.x86_64",
      }),
    );
    expect(deletes).toEqual(["/api/upload-rpm/tool-a/x86_64"]);
    // The view the page loaded still says cached, for the upload; only the
    // server knows the package had no RPM before it.
    await waitFor(() =>
      expect(
        within(screen.getByTestId("package-row-tool-a.x86_64")).getByRole(
          "button",
          { name: "Upload RPM for tool-a.x86_64" },
        ),
      ).toBeInTheDocument(),
    );
    expect(
      within(screen.getByTestId("package-row-tool-a.x86_64")).queryByText(
        "RPM from host cache",
      ),
    ).toBeNull();
    expect(
      within(screen.getByTestId("package-row-tool-b.x86_64")).getByText(
        "RPM from host cache",
      ),
    ).toBeInTheDocument();
  });

  // The main list and "From excluded repos" share the label, its Remove
  // button and what a removal does with the focus the button held.
  it.each(LISTS)("removes an upload in %s from the keyboard, and keeps the focus there", async (_, recording, testId) => {
    serve(viewWith(UPLOADED, 0, recording), viewWith(NOT_UPLOADED, 1, recording));
    render(<App />);

    const row = await screen.findByTestId(testId);
    const remove = await within(row).findByRole("button", {
      name: "Remove uploaded RPM for tool-a.x86_64",
    });
    const checkbox = within(row).getByRole("checkbox");
    const checked = (checkbox as HTMLInputElement).checked;
    remove.focus();
    await userEvent.keyboard("{Enter}");
    expect(deletes).toEqual(["/api/upload-rpm/tool-a/x86_64"]);
    expect(checked).toBe((checkbox as HTMLInputElement).checked);

    await within(screen.getByTestId(testId)).findByRole("button", {
      name: "Upload RPM for tool-a.x86_64",
    });
    expect(screen.getByTestId(testId)).toHaveTextContent("RPM needed");
    await waitFor(() => expect(screen.getByTestId(testId)).toHaveFocus());
  });

  // The page's own state can only say "no upload". The host-cache RPM the
  // upload had displaced is the server's to report, in the view the page
  // fetches after the removal.
  it("shows the host-cache RPM an upload displaced once the server removes the upload", async () => {
    serve(viewWith(UPLOADED), viewWith(HOST_CACHED, 1));
    render(<App />);

    const row = await screen.findByTestId("package-row-tool-a.x86_64");
    await userEvent.click(
      await within(row).findByRole("button", {
        name: "Remove uploaded RPM for tool-a.x86_64",
      }),
    );
    expect(
      await within(
        screen.getByTestId("package-row-tool-a.x86_64"),
      ).findByText("RPM from host cache"),
    ).toBeInTheDocument();
    expect(
      within(screen.getByTestId("package-row-tool-a.x86_64")).queryByRole(
        "button",
        { name: /Remove uploaded RPM/ },
      ),
    ).toBeNull();
  });
});

/** A view request the test answers, or refuses, when it chooses. */
interface HeldView {
  answer: (view: unknown) => void;
  fail: () => void;
}

/**
 * Serve `first` as the page's first view and hold every later view
 * request in the returned list. An upload of tool-a and its removal
 * answer at the generations given, as the server's would. `uploadBody`,
 * when given, answers the nth upload (from 0) instead, and may hold it.
 */
function serveHeld(
  first: unknown,
  generations: { upload: number; remove: number },
  uploadBody?: (nth: number) => Promise<unknown>,
): HeldView[] {
  const held: HeldView[] = [];
  let firstServed = false;
  let uploads = 0;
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
        const nth = uploads++;
        const body = uploadBody
          ? await uploadBody(nth)
          : {
              uploaded: 1,
              matched: "tool-a.x86_64",
              matched_name: "tool-a",
              matched_arch: "x86_64",
              status: "matched",
              generation: generations.upload,
            };
        return { ok: true, status: 200, json: async () => body };
      }
      if (url.startsWith("/api/upload-rpm/") && init?.method === "DELETE") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            removed: "tool-a.x86_64",
            status: "removed",
            generation: generations.remove,
          }),
        };
      }
      if (url === "/api/view") {
        if (!firstServed) {
          firstServed = true;
          return { ok: true, status: 200, json: async () => first };
        }
        return new Promise((resolve) => {
          held.push({
            answer: (view) =>
              resolve({ ok: true, status: 200, json: async () => view }),
            fail: () =>
              resolve({
                ok: false,
                status: 500,
                json: async () => ({ error: "internal error" }),
              }),
          });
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

/** tool-a's row, as it is now. */
function toolARow(): HTMLElement {
  return screen.getByTestId("package-row-tool-a.x86_64");
}

/** Upload an RPM for tool-a through its row's dialog. */
async function uploadToolA() {
  await userEvent.click(
    await within(toolARow()).findByRole("button", {
      name: "Upload RPM for tool-a.x86_64",
    }),
  );
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(dialog.querySelector('input[type="file"]')!, {
    target: {
      files: [
        new File(["rpm"], "tool-a-1.0-1.el9.x86_64.rpm", {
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

async function removeToolA() {
  await userEvent.click(
    await within(toolARow()).findByRole("button", {
      name: "Remove uploaded RPM for tool-a.x86_64",
    }),
  );
}

// A view the page asked for before a change, answering after it, carries
// the server's state from before the change. When the refetch after the
// change fails, that late view is the only one that arrives, and it must
// not undo the change on screen.
describe("a view requested before an RPM change answers after it", () => {
  it("does not bring back an upload the server has removed", async () => {
    const held = serveHeld(viewWith(NOT_UPLOADED, 0), {
      upload: 1,
      remove: 2,
    });
    render(<App />);
    await screen.findByTestId("package-row-tool-a.x86_64");

    await uploadToolA();
    await waitFor(() => expect(held).toHaveLength(1));
    await removeToolA();
    await waitFor(() => expect(held).toHaveLength(2));
    await act(async () => held[1].fail());
    await act(async () => held[0].answer(viewWith(UPLOADED, 1)));

    expect(
      within(toolARow()).getByRole("button", {
        name: "Upload RPM for tool-a.x86_64",
      }),
    ).toBeInTheDocument();
    expect(
      within(toolARow()).queryByRole("button", { name: /Remove uploaded RPM/ }),
    ).toBeNull();
  });

  it("does not take back an upload the server has accepted", async () => {
    const held = serveHeld(viewWith(UPLOADED, 0), { remove: 1, upload: 2 });
    render(<App />);
    await screen.findByTestId("package-row-tool-a.x86_64");

    await removeToolA();
    await waitFor(() => expect(held).toHaveLength(1));
    await uploadToolA();
    await waitFor(() => expect(held).toHaveLength(2));
    await act(async () => held[1].fail());
    await act(async () => held[0].answer(viewWith(NOT_UPLOADED, 1)));

    expect(
      within(toolARow()).getByRole("button", {
        name: "Remove uploaded RPM for tool-a.x86_64",
      }),
    ).toBeInTheDocument();
    expect(
      within(toolARow()).queryByRole("button", {
        name: "Upload RPM for tool-a.x86_64",
      }),
    ).toBeNull();
  });

  // Each file of a batch changes the row as the server accepts it, so the
  // floor has to rise then too, not once the last file has answered.
  it("does not take back a batch file's upload while a later file is pending", async () => {
    let answerSecond: (body: unknown) => void = () => {};
    const second = new Promise<unknown>((resolve) => {
      answerSecond = resolve;
    });
    const held = serveHeld(
      viewWith(UPLOADED, 0),
      { remove: 1, upload: 2 },
      (nth) =>
        nth === 0
          ? Promise.resolve({
              uploaded: 1,
              matched: "tool-a.x86_64",
              matched_name: "tool-a",
              matched_arch: "x86_64",
              status: "matched",
              generation: 2,
            })
          : second,
    );
    render(<App />);
    await screen.findByTestId("package-row-tool-a.x86_64");

    await removeToolA();
    await waitFor(() => expect(held).toHaveLength(1));

    await userEvent.click(
      await screen.findByRole("button", { name: /^Upload RPMs \(/ }),
    );
    const dialog = await screen.findByRole("dialog");
    fireEvent.change(dialog.querySelector('input[type="file"]')!, {
      target: {
        files: [
          new File(["rpm"], "tool-a-1.0-1.el9.x86_64.rpm", {
            type: "application/x-rpm",
          }),
          new File(["rpm"], "other-1.0-1.el9.x86_64.rpm", {
            type: "application/x-rpm",
          }),
        ],
      },
    });
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Confirm upload" }),
    );
    // The first file is accepted and the second is still on its way.
    await waitFor(() =>
      expect(
        vi
          .mocked(fetch)
          .mock.calls.filter(([url]) => url === "/api/upload-rpm"),
      ).toHaveLength(2),
    );

    await act(async () => held[0].answer(viewWith(NOT_UPLOADED, 1)));
    await act(async () =>
      answerSecond({
        uploaded: 1,
        matched: null,
        status: "unmatched",
        generation: 2,
      }),
    );
    await waitFor(() => expect(held).toHaveLength(2));
    await act(async () => held[1].fail());
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));

    expect(
      within(toolARow()).getByRole("button", {
        name: "Remove uploaded RPM for tool-a.x86_64",
      }),
    ).toBeInTheDocument();
    expect(
      within(toolARow()).queryByRole("button", {
        name: "Upload RPM for tool-a.x86_64",
      }),
    ).toBeNull();
  });
});

// Until the view after a removal arrives, the row offers an upload. The
// view puts the checkbox back when the host's own RPM is there again.
describe.each(LISTS)("a removal in %s, before the view after it", (_, recording, testId) => {
  const row = () => screen.getByTestId(testId);
  const removeButton = () =>
    within(row()).findByRole("button", { name: "Remove uploaded RPM for tool-a.x86_64" });
  /** The live regions that say something of tool-a. */
  const said = () =>
    [...document.querySelectorAll('[role="status"], [aria-live="polite"]')]
      .map((el) => el.textContent ?? "")
      .filter((text) => text.includes("tool-a"));

  async function removeWithViewHeld(): Promise<HeldView> {
    const held = serveHeld(viewWith(UPLOADED, 0, recording), { upload: 9, remove: 1 });
    render(<App />);
    await screen.findByTestId(testId);
    (await removeButton()).focus();
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(held).toHaveLength(1));
    expect(row()).toHaveTextContent("RPM needed");
    return held[0];
  }

  it("keeps the focus on the row when the host's own RPM is back", async () => {
    const next = await removeWithViewHeld();
    await waitFor(() => expect(row()).toHaveFocus());
    await act(async () => next.answer(viewWith(HOST_CACHED, 1, recording)));

    expect(row()).toHaveTextContent("RPM from host cache");
    expect(within(row()).getByRole("checkbox")).toBeInTheDocument();
    expect(row()).toHaveFocus();
  });

  it("leaves the focus where the operator moved it", async () => {
    const next = await removeWithViewHeld();
    await waitFor(() => expect(row()).toHaveFocus());
    const elsewhere = screen.getByTestId(testId.replace("tool-a", "tool-b"));
    elsewhere.focus();
    await act(async () => next.answer(viewWith(HOST_CACHED, 1, recording)));

    expect(row()).toHaveTextContent("RPM from host cache");
    expect(elsewhere).toHaveFocus();
  });

  it.each([
    ["the host's own RPM is back", HOST_CACHED],
    ["the package has no RPM", NOT_UPLOADED],
  ])("is announced once when %s", async (_case, after) => {
    const next = await removeWithViewHeld();
    await waitFor(() => expect(said()).toEqual(["RPM removed for tool-a.x86_64"]));
    await act(async () => next.answer(viewWith(after, 1, recording)));
    expect(said()).toEqual(["RPM removed for tool-a.x86_64"]);
  });

  it("is announced as an error when the server refuses it", async () => {
    serve(viewWith(UPLOADED, 0, recording), null);
    const answer = vi.mocked(fetch).getMockImplementation()!;
    vi.mocked(fetch).mockImplementation(async (url, init) =>
      init?.method === "DELETE"
        ? ({
            ok: false,
            status: 500,
            json: async () => ({ error: "disk full" }),
          } as Response)
        : answer(url, init),
    );
    vi.spyOn(console, "error").mockImplementation(() => {});
    render(<App />);
    await screen.findByTestId(testId);
    const remove = await removeButton();
    remove.focus();
    await userEvent.keyboard("{Enter}");

    expect(await screen.findByText(/disk full/)).toBeInTheDocument();
    expect(screen.queryByText(/RPM removed/)).toBeNull();
    expect(remove).toHaveFocus();
  });
});
