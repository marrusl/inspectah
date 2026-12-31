import { describe, it, expect, vi, afterEach } from "vitest";
import { render, screen, within, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { NotCarriedGroup } from "../NotCarriedGroup";
import type { NotCarriedRow } from "../../api/types";
import { rpmUploadKey } from "../../hooks/useRpmUpload";

function row(
  name: string,
  arch: string,
  units: string[],
  display_name = name,
): NotCarriedRow {
  return {
    item_id: { kind: "Package", key: { name, arch } },
    display_name,
    source_repo: "baseos",
    enabled_units: units,
    owns_enabled_unit: units.length > 0,
    changed_files: false,
    notable: units.length > 0,
  };
}

// Server order: unit owners first, then the rest. "rhc" sorts after
// "firewalld" but before "python3-firewall"; "atop" would sort first if
// the client re-sorted by name.
const ROWS: NotCarriedRow[] = [
  row("firewalld", "noarch", ["firewalld.service"]),
  row("rhc", "x86_64", ["rhcd.service"]),
  row("python3-firewall", "noarch", []),
  row("atop", "x86_64", []),
];

const REST_LINE = /no enabled unit and no changed files/;

/** Expands the group and, when there is one, the count line of the rest. */
async function renderExpanded(rows: NotCarriedRow[], onInclude = vi.fn()) {
  const user = userEvent.setup();
  render(<NotCarriedGroup rows={rows} onInclude={onInclude} />);
  await user.click(screen.getByRole("button", { name: /not carried/i }));
  const rest = screen.queryByRole("button", { name: REST_LINE });
  if (rest) await user.click(rest);
  return { user, onInclude };
}

function notableRowsShown(): string[] {
  return screen
    .getAllByTestId(/^not-carried-row-/)
    .map((el) => el.getAttribute("data-testid") ?? "");
}

describe("NotCarriedGroup", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("renders nothing when the list is empty", () => {
    const { container } = render(
      <NotCarriedGroup rows={[]} onInclude={vi.fn()} />,
    );
    expect(container).toBeEmptyDOMElement();
    expect(screen.queryByTestId("not-carried-group")).toBeNull();
  });

  it("counts the rows and the unit owners in the toggle", () => {
    render(<NotCarriedGroup rows={ROWS} onInclude={vi.fn()} />);
    const toggle = screen.getByRole("button", { name: /not carried/i });
    expect(toggle).toHaveTextContent("Not carried (4)");
    expect(toggle).toHaveTextContent("2 own an enabled unit");
  });

  it("starts collapsed and expands on the toggle", async () => {
    const user = userEvent.setup();
    render(<NotCarriedGroup rows={ROWS} onInclude={vi.fn()} />);
    const toggle = screen.getByRole("button", { name: /not carried/i });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(
      screen.queryByRole("button", { name: "Include firewalld" }),
    ).toBeNull();
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(
      screen.getByRole("button", { name: "Include firewalld" }),
    ).toBeVisible();
  });

  it("renders the rows in array order without re-sorting", async () => {
    await renderExpanded(ROWS);
    expect(notableRowsShown()).toEqual([
      "not-carried-row-firewalld.noarch",
      "not-carried-row-rhc.x86_64",
      "not-carried-row-python3-firewall.noarch",
      "not-carried-row-atop.x86_64",
    ]);
  });

  it("names the notable rows and counts the rest in one collapsed line", async () => {
    const user = userEvent.setup();
    render(<NotCarriedGroup rows={ROWS} onInclude={vi.fn()} />);
    await user.click(screen.getByRole("button", { name: /not carried/i }));

    expect(notableRowsShown()).toEqual([
      "not-carried-row-firewalld.noarch",
      "not-carried-row-rhc.x86_64",
    ]);
    const rest = screen.getByRole("button", { name: REST_LINE });
    expect(rest).toHaveTextContent(
      "2 other packages with no enabled unit and no changed files",
    );
    expect(rest).toHaveAttribute("aria-expanded", "false");
    expect(
      screen.queryByRole("button", { name: "Include atop" }),
    ).toBeNull();
  });

  it("reveals the rest, each with Include, from the count line", async () => {
    const user = userEvent.setup();
    const onInclude = vi.fn();
    render(<NotCarriedGroup rows={ROWS} onInclude={onInclude} />);
    await user.click(screen.getByRole("button", { name: /not carried/i }));
    const rest = screen.getByRole("button", { name: REST_LINE });
    await user.click(rest);

    expect(rest).toHaveAttribute("aria-expanded", "true");
    expect(notableRowsShown()).toEqual([
      "not-carried-row-firewalld.noarch",
      "not-carried-row-rhc.x86_64",
      "not-carried-row-python3-firewall.noarch",
      "not-carried-row-atop.x86_64",
    ]);
    await user.click(screen.getByRole("button", { name: "Include atop" }));
    expect(onInclude).toHaveBeenCalledWith(ROWS[3]);
  });

  it("says package for a rest of one", async () => {
    const user = userEvent.setup();
    render(<NotCarriedGroup rows={ROWS.slice(0, 3)} onInclude={vi.fn()} />);
    await user.click(screen.getByRole("button", { name: /not carried/i }));
    expect(screen.getByRole("button", { name: REST_LINE })).toHaveTextContent(
      "1 other package with no enabled unit and no changed files",
    );
  });

  it("shows only the count line when no row is notable", async () => {
    const user = userEvent.setup();
    render(<NotCarriedGroup rows={ROWS.slice(2)} onInclude={vi.fn()} />);
    await user.click(screen.getByRole("button", { name: /not carried/i }));
    expect(screen.queryAllByTestId(/^not-carried-row-/)).toHaveLength(0);
    // Nothing is named, so the line does not say "other".
    expect(screen.getByRole("button", { name: REST_LINE })).toHaveTextContent(
      "2 packages with no enabled unit and no changed files",
    );
  });

  it("shows no count line when every row is notable", async () => {
    await renderExpanded(ROWS.slice(0, 2));
    expect(notableRowsShown()).toHaveLength(2);
    expect(screen.queryByText(REST_LINE)).toBeNull();
  });

  it("reads notability from the flag, not from the units", async () => {
    // A row with changed files and no unit is notable; the server decides.
    const changed: NotCarriedRow = {
      ...row("chrony", "x86_64", []),
      changed_files: true,
      notable: true,
    };
    const user = userEvent.setup();
    render(
      <NotCarriedGroup rows={[changed, ROWS[3]]} onInclude={vi.fn()} />,
    );
    await user.click(screen.getByRole("button", { name: /not carried/i }));
    expect(notableRowsShown()).toEqual(["not-carried-row-chrony.x86_64"]);
  });

  it("marks a row with changed files, and only such rows", async () => {
    const changed: NotCarriedRow = {
      ...row("chrony", "x86_64", ["chronyd.service"]),
      changed_files: true,
    };
    await renderExpanded([changed, ROWS[0], ROWS[3]]);
    const chrony = screen.getByTestId("not-carried-row-chrony.x86_64");
    expect(
      within(chrony).getByTestId("not-carried-changed-label"),
    ).toHaveTextContent("Has changed files");
    expect(
      within(
        screen.getByTestId("not-carried-row-firewalld.noarch"),
      ).queryByTestId("not-carried-changed-label"),
    ).toBeNull();
    expect(
      within(screen.getByTestId("not-carried-row-atop.x86_64")).queryByTestId(
        "not-carried-changed-label",
      ),
    ).toBeNull();
  });

  it("shows the display name and source repo on every row", async () => {
    await renderExpanded([
      row("glibc", "i686", [], "glibc.i686"),
      row("glibc", "x86_64", [], "glibc.x86_64"),
    ]);
    const i686 = screen.getByTestId("not-carried-row-glibc.i686");
    expect(within(i686).getByText("glibc.i686")).toBeInTheDocument();
    expect(within(i686).getByText("baseos")).toBeInTheDocument();
  });

  it("marks unit owners and lists their units, and only them", async () => {
    await renderExpanded(ROWS);
    const owner = screen.getByTestId("not-carried-row-firewalld.noarch");
    const plain = screen.getByTestId("not-carried-row-python3-firewall.noarch");

    expect(owner).toHaveClass("inspectah-not-carried__row--owner");
    expect(within(owner).getByText("firewalld.service")).toBeInTheDocument();
    expect(
      within(owner).getByTestId("not-carried-owner-label"),
    ).toBeInTheDocument();

    expect(plain).not.toHaveClass("inspectah-not-carried__row--owner");
    expect(within(plain).queryByTestId("not-carried-owner-label")).toBeNull();
  });

  it("reads ownership from the flag, not from the unit list", async () => {
    // The server's flag is the definition; a client must not re-derive it.
    const flagged: NotCarriedRow = {
      ...row("cronie", "x86_64", []),
      owns_enabled_unit: true,
    };
    await renderExpanded([flagged]);
    expect(screen.getByTestId("not-carried-row-cronie.x86_64")).toHaveClass(
      "inspectah-not-carried__row--owner",
    );
  });

  it("includes a row with one click, passing the row back", async () => {
    const { user, onInclude } = await renderExpanded(ROWS);
    await user.click(screen.getByRole("button", { name: "Include rhc" }));
    expect(onInclude).toHaveBeenCalledTimes(1);
    expect(onInclude).toHaveBeenCalledWith(ROWS[1]);
  });

  it("disables Include while a change is pending", async () => {
    const user = userEvent.setup();
    render(<NotCarriedGroup rows={ROWS} onInclude={vi.fn()} isPending />);
    await user.click(screen.getByRole("button", { name: /not carried/i }));
    expect(
      screen.getByRole("button", { name: "Include firewalld" }),
    ).toBeDisabled();
  });

  // An enabled-unit owner is carried by default, so on a single host only an
  // excluded or held one is listed, and on a fleet also one that some host
  // lacks or leaves out; including a package also takes the
  // packages it needs off the list. The help must not describe the old rules.
  it("explains which unit owners are listed and what including does", async () => {
    await renderExpanded(ROWS);
    const help = screen.getByTestId("not-carried-help");
    expect(help).toHaveTextContent(
      /on a single host, a package that owns an enabled unit .* carried by default unless it is held back/i,
    );
    // The fleet's own default leaves one out with no exclusion and no hold.
    expect(help).toHaveTextContent(/on a fleet, .* not every host has or includes it/i);
    expect(help).not.toHaveTextContent(/only if you excluded it/i);
    expect(help).toHaveTextContent(/repo disabled on the host/i);
    expect(help).toHaveTextContent(/gives each held package's reason/i);
    expect(help).toHaveTextContent(
      /adds it to the install list, lets dnf resolve its dependencies/i,
    );
    // Including a held package does not clear its hold: a prerequisite only a
    // disabled repo provides still fails to resolve, so the help says so.
    expect(help).toHaveTextContent(
      /for held packages, resolve the reason shown in the Containerfile first/i,
    );
    expect(help).not.toHaveTextContent(/packages it needs to the image/i);
    expect(screen.queryByText(/stay listed/i)).toBeNull();
  });

  it("expands on reveal and reports it was revealed", async () => {
    const scroll = vi.spyOn(Element.prototype, "scrollIntoView");
    const onRevealed = vi.fn();
    render(
      <NotCarriedGroup
        rows={ROWS}
        onInclude={vi.fn()}
        reveal
        onRevealed={onRevealed}
      />,
    );
    expect(
      screen.getByRole("button", { name: /not carried/i }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(onRevealed).toHaveBeenCalledTimes(1);
    // The review link promises all of them, so the rest opens too.
    expect(
      screen.getByRole("button", { name: REST_LINE }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(
      screen.getByRole("button", { name: "Include atop" }),
    ).toBeVisible();

    // The reveal scrolls the group into view and focuses its toggle two
    // frames later; wait for it so it runs while mounted, not after teardown.
    const toggle = screen.getByRole("button", { name: /not carried/i });
    await waitFor(() => expect(toggle).toHaveFocus());
    expect(scroll).toHaveBeenCalledTimes(1);
  });

  // Including a package takes its row off the list with the view the
  // request answers with, so the focused Include button leaves the page;
  // focus must not fall to the body. The real order: the request is
  // pending, the new view drops the row, then the request settles.
  describe("focus after Include removes its row", () => {
    const notable = row("firewalld", "noarch", ["firewalld.service"]);
    const rest = ["python3-firewall", "atop", "zsh"].map((n) =>
      row(n, "noarch", []),
    );

    function page(rows: NotCarriedRow[], pending: string[] = []) {
      return (
        <div>
          <h2>Packages</h2>
          <NotCarriedGroup
            rows={rows}
            onInclude={() => {}}
            pendingKeys={new Set(pending)}
          />
        </div>
      );
    }

    /**
     * Presses Include on `name` from the keyboard, then plays the request
     * out: pending, the view `after` (unchanged on failure), and settled.
     */
    async function includeByKeyboard(
      rows: NotCarriedRow[],
      name: string,
      after: NotCarriedRow[],
    ) {
      const user = userEvent.setup();
      const { rerender } = render(page(rows));
      await user.click(screen.getByRole("button", { name: /not carried/i }));
      const restToggle = screen.queryByRole("button", { name: REST_LINE });
      if (restToggle) await user.click(restToggle);
      const button = screen.getByRole("button", { name: `Include ${name}` });
      button.focus();
      await user.keyboard("{Enter}");
      const key = rpmUploadKey({ name, arch: "noarch" });
      // Chromium drops focus to the body when the focused button is
      // disabled for the pending request; jsdom does not, so do it here
      // (jsdom's blur() ignores a button already disabled).
      button.blur();
      rerender(page(rows, [key]));
      rerender(page(after, [key]));
      rerender(page(after));
      return { rerender };
    }

    it("moves to the next Include in the list when a middle row leaves", async () => {
      const rows = [notable, ...rest];
      await includeByKeyboard(rows, "atop", rows.filter((r) => r !== rest[1]));
      expect(
        screen.getByRole("button", { name: "Include zsh" }),
      ).toHaveFocus();
    });

    it("moves to the previous Include when the last row of its list leaves", async () => {
      const rows = [notable, ...rest];
      await includeByKeyboard(rows, "zsh", rows.filter((r) => r !== rest[2]));
      expect(
        screen.getByRole("button", { name: "Include atop" }),
      ).toHaveFocus();
    });

    it("moves to the group toggle when the last rest row takes its disclosure", async () => {
      await includeByKeyboard([notable, rest[1]], "atop", [notable]);
      expect(screen.queryByRole("button", { name: REST_LINE })).toBeNull();
      expect(
        screen.getByRole("button", { name: /not carried/i }),
      ).toHaveFocus();
    });

    it("moves to the rest toggle when the last notable row leaves", async () => {
      await includeByKeyboard([notable, rest[1]], "firewalld", [rest[1]]);
      expect(
        screen.getByRole("button", { name: REST_LINE }),
      ).toHaveFocus();
    });

    it("moves to the section heading when the last row overall leaves", async () => {
      await includeByKeyboard([rest[1]], "atop", []);
      expect(screen.queryByTestId("not-carried-group")).toBeNull();
      expect(
        screen.getByRole("heading", { name: "Packages" }),
      ).toHaveFocus();
    });

    it("keeps focus on Include when the request fails and the row stays", async () => {
      const rows = [notable, ...rest];
      await includeByKeyboard(rows, "atop", rows);
      const button = screen.getByRole("button", { name: "Include atop" });
      expect(button).toBeEnabled();
      expect(button).toHaveFocus();
    });

    it("leaves a failed row's Include alone when another request settles", async () => {
      const rows = [notable, ...rest];
      const { rerender } = await includeByKeyboard(rows, "atop", rows);
      // Elsewhere in the view, a package switch is disabled for its own
      // request and drops focus to the body.
      screen.getByRole("button", { name: "Include atop" }).blur();
      rerender(page(rows, [rpmUploadKey({ name: "other", arch: "x86_64" })]));
      rerender(page(rows));
      expect(document.body).toHaveFocus();
    });

    it("does not take focus back from a control the user moved to", async () => {
      const rows = [notable, ...rest];
      const user = userEvent.setup();
      const { rerender } = render(page(rows));
      await user.click(screen.getByRole("button", { name: /not carried/i }));
      await user.click(screen.getByRole("button", { name: REST_LINE }));
      await user.click(screen.getByRole("button", { name: "Include atop" }));
      const elsewhere = screen.getByRole("button", { name: "Include zsh" });
      elsewhere.focus();
      rerender(page(rows.filter((r) => r !== rest[1])));
      expect(elsewhere).toHaveFocus();
      // The tracked row is gone, so a later removal moves nothing either.
      expect(
        screen.getByRole("button", { name: "Include python3-firewall" }),
      ).not.toHaveFocus();
    });

    // A refetch can bring the list without the row after the request settled.
    it.each([
      { moved: false, says: "moves on" },
      { moved: true, says: "stays away" },
    ])("$says when the row leaves with a later view (operator moved on: $moved)", async ({ moved }) => {
      const user = userEvent.setup();
      const both = [notable, row("rhc", "noarch", ["rhcd.service"])];
      const { rerender } = render(page(both));
      await user.click(screen.getByRole("button", { name: /not carried/i }));
      const button = screen.getByRole("button", { name: "Include firewalld" });
      button.focus();
      await user.keyboard("{Enter}");
      button.blur();
      const key = rpmUploadKey({ name: "firewalld", arch: "noarch" });
      rerender(page(both, [key]));
      if (moved) {
        const toggle = screen.getByRole("button", { name: /not carried/i });
        toggle.focus();
        toggle.blur();
      }
      // Settled, with the list as it was.
      rerender(page(both));
      if (!moved) expect(button).toHaveFocus();
      rerender(page(both.slice(1)));
      const next = screen.getByRole("button", { name: "Include rhc" });
      if (moved) expect(document.body).toHaveFocus();
      else expect(next).toHaveFocus();
    });
  });
});
