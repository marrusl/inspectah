/**
 * The toolbar save status and the page alert (autosave spec § 2.5, § 3),
 * driven through the page's save state module as the client drives it.
 * Both apps render these same pieces; the app tests cover placement.
 */
import { describe, it, expect, vi } from "vitest";
import { useRef } from "react";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { AutosaveState } from "../../api/types";
import { recordView } from "../../api/autosaveState";
import { StatsBar } from "../StatsBar";
import {
  AUTOSAVE_DETAILS_ID,
  AutosaveAlert,
  AutosaveAnnouncer,
  SAVED_ANNOUNCEMENT,
  useAutosaveAlert,
} from "../AutosaveAlert";
import { mockStats } from "../../test-utils/mockStats";

const PATH = "/scans/.inspectah-session-web.json";
const PERMANENT: AutosaveState = {
  state: "failed",
  path: PATH,
  error: "Permission denied (os error 13)",
  retrying: false,
};
const RETRYING: AutosaveState = {
  state: "failed",
  path: PATH,
  error: "Is a directory (os error 21)",
  retrying: true,
};
const PERMANENT_TITLE = "Not saved: refine cannot write the session file";
const RETRYING_TITLE = "Not saved: refine could not write the session file";

let generation = 0;
/** Deliver a view carrying `autosave`, as the client does. */
function receive(autosave: AutosaveState) {
  act(() => recordView({ generation: ++generation, autosave }));
}

function renderStatsBar() {
  return render(
    <StatsBar
      stats={mockStats({ can_undo: true })}
      onUndo={vi.fn()}
      onRedo={vi.fn()}
      onExport={vi.fn()}
      isPending={false}
    />,
  );
}

/** An app's main content container, with the alert and the announcer. */
function Page() {
  const alert = useAutosaveAlert();
  const mainRef = useRef<HTMLDivElement>(null);
  return (
    <>
      <div ref={mainRef} tabIndex={-1} data-testid="main">
        <AutosaveAlert alert={alert} focusTargetRef={mainRef} />
        <button type="button">elsewhere</button>
      </div>
      <AutosaveAnnouncer announcement={alert.announcement} />
    </>
  );
}

const toggle = () => screen.getByRole("button", { name: /^Not saved:/ });
const announced = () => screen.getByTestId("autosave-announcement").textContent;

describe("toolbar save status", () => {
  it("shows nothing before any change is saved", () => {
    renderStatsBar();
    receive({ state: "none" });
    expect(screen.queryByText("Changes saved")).toBeNull();
    expect(screen.queryByText("Not saved")).toBeNull();
  });

  it("says Changes saved, before Undo, hidden below the lg breakpoint", () => {
    renderStatsBar();
    receive({ state: "saved" });
    const text = screen.getByText("Changes saved");
    const item = text.closest(".pf-v6-c-toolbar__item")!;
    expect(item).toHaveClass("pf-m-hidden");
    expect(item).toHaveClass("pf-m-visible-on-lg");
    expect(within(item as HTMLElement).queryByRole("button")).toBeNull();
    // The icon's outer svg; PatternFly nests its paths in inner ones.
    expect(item.querySelector("svg")).toHaveAttribute("aria-hidden", "true");
    const undo = screen.getByRole("button", { name: "Undo" });
    expect(
      item.compareDocumentPosition(undo) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("shows a Not saved warning label at every width while saving fails", () => {
    renderStatsBar();
    receive(PERMANENT);
    const label = screen.getByText("Not saved");
    expect(label.closest(".pf-v6-c-label")).toHaveClass("pf-m-warning");
    const item = label.closest(".pf-v6-c-toolbar__item")!;
    expect(item).not.toHaveClass("pf-m-hidden");
    expect(within(item as HTMLElement).queryByRole("button")).toBeNull();
    expect(screen.queryByText("Changes saved")).toBeNull();
  });
});

describe("page alert", () => {
  it("is absent until saving fails", () => {
    render(<Page />);
    receive({ state: "saved" });
    expect(screen.queryByRole("button", { name: /^Not saved:/ })).toBeNull();
  });

  it("titles a permanent failure in an h2, opens expanded, and has no close button", () => {
    render(<Page />);
    receive(PERMANENT);
    const button = toggle();
    expect(button).toHaveAccessibleName(PERMANENT_TITLE);
    expect(button.closest("h2")).not.toBeNull();
    expect(button).toHaveAttribute("aria-expanded", "true");
    expect(button).toHaveAttribute("aria-controls", AUTOSAVE_DETAILS_ID);
    const details = document.getElementById(AUTOSAVE_DETAILS_ID)!;
    expect(details).toHaveTextContent(
      `Path: ${PATH}. Error: Permission denied (os error 13). Your changes still apply, ` +
        "but until refine can write this file they are lost when refine stops. Export " +
        "before you stop refine (Ctrl+Shift+E). To have later changes saved, run refine " +
        "on the exported tarball in a directory you can write to. Export needs a " +
        "connection to refine: if a connection notice is showing, follow it first.",
    );
    expect(within(details).getByText(PATH).tagName).toBe("CODE");
    const alert = button.closest(".pf-v6-c-alert")!;
    expect(alert).toHaveClass("pf-m-warning");
    expect(alert).toHaveClass("pf-m-inline");
    expect(within(alert as HTMLElement).getAllByRole("button")).toEqual([button]);
  });

  it("titles a retrying failure and says the next change tries again", () => {
    render(<Page />);
    receive(RETRYING);
    expect(toggle()).toHaveAccessibleName(RETRYING_TITLE);
    expect(document.getElementById(AUTOSAVE_DETAILS_ID)).toHaveTextContent(
      `Path: ${PATH}. Error: Is a directory (os error 21). refine tries again on your ` +
        "next change. Until a save succeeds, your latest changes are lost when refine " +
        "stops. If this keeps happening, export before you stop refine (Ctrl+Shift+E) " +
        "and run refine on the exported tarball in a directory you can write to. Export " +
        "needs a connection to refine: if a connection notice is showing, follow it first.",
    );
  });

  it("toggles with Enter and Space, keeping focus on the button", async () => {
    const user = userEvent.setup();
    render(<Page />);
    receive(PERMANENT);
    toggle().focus();
    await user.keyboard("{Enter}");
    expect(toggle()).toHaveAttribute("aria-expanded", "false");
    expect(document.getElementById(AUTOSAVE_DETAILS_ID)).toBeNull();
    expect(toggle()).toHaveFocus();
    await user.keyboard(" ");
    expect(toggle()).toHaveAttribute("aria-expanded", "true");
    expect(document.getElementById(AUTOSAVE_DETAILS_ID)).not.toBeNull();
    expect(toggle()).toHaveFocus();
  });

  it("remembers a collapse per failure, across a recovery, and opens a new failure", async () => {
    const user = userEvent.setup();
    render(<Page />);
    receive(PERMANENT);
    await user.click(toggle());
    expect(toggle()).toHaveAttribute("aria-expanded", "false");

    // A later view with the same failure keeps it collapsed.
    receive(PERMANENT);
    expect(toggle()).toHaveAttribute("aria-expanded", "false");

    // Saved, then the same failure again: still collapsed.
    receive({ state: "saved" });
    expect(screen.queryByRole("button", { name: /^Not saved:/ })).toBeNull();
    receive(PERMANENT);
    expect(toggle()).toHaveAttribute("aria-expanded", "false");

    // Another failure is new information: expanded.
    receive(RETRYING);
    expect(toggle()).toHaveAttribute("aria-expanded", "true");
  });

  it("keeps a retrying failure collapsed and unannounced while each attempt fails the same way", async () => {
    // The server reports the io error alone, so every attempt at one
    // persistent failure carries the same text.
    const NO_SPACE: AutosaveState = {
      state: "failed",
      path: PATH,
      error: "No space left on device (os error 28)",
      retrying: true,
    };
    const user = userEvent.setup();
    render(<Page />);
    receive(NO_SPACE);
    await user.click(toggle());
    const region = screen.getByTestId("autosave-announcement");
    const child = region.firstElementChild;

    // Each later change retries and fails again: a new view, same failure.
    receive({ ...NO_SPACE });
    receive({ ...NO_SPACE });
    expect(toggle()).toHaveAttribute("aria-expanded", "false");
    expect(region.firstElementChild).toBe(child);

    // A different error on the same file is a new failure.
    receive({ ...NO_SPACE, error: "Input/output error (os error 5)" });
    expect(toggle()).toHaveAttribute("aria-expanded", "true");
    expect(announced()).toBe(RETRYING_TITLE);
    expect(region.firstElementChild).not.toBe(child);
  });
});

describe("announcements", () => {
  it("are not made by the alert itself, which is no live region", () => {
    render(<Page />);
    receive(PERMANENT);
    expect(toggle().closest("[aria-live]")).toBeNull();
    const region = screen.getByTestId("autosave-announcement");
    expect(region).toHaveAttribute("role", "status");
    expect(region).toHaveAttribute("aria-live", "polite");
    expect(region).toHaveAttribute("aria-atomic", "true");
    expect(region).toHaveClass("inspectah-sr-only");
  });

  it("say the title when saving starts to fail, from nothing received", () => {
    render(<Page />);
    receive(PERMANENT);
    expect(announced()).toBe(PERMANENT_TITLE);
  });

  it.each([
    ["none", { state: "none" } as AutosaveState],
    ["saved", { state: "saved" } as AutosaveState],
  ])("say the title when saving fails after %s", (_name, before) => {
    render(<Page />);
    receive(before);
    expect(announced()).toBe("");
    receive(RETRYING);
    expect(announced()).toBe(RETRYING_TITLE);
  });

  it("say nothing for the same failure again", () => {
    render(<Page />);
    receive(PERMANENT);
    const region = screen.getByTestId("autosave-announcement");
    const child = region.firstElementChild;
    receive(PERMANENT);
    expect(region.firstElementChild).toBe(child);
  });

  it("say another failure's title, even in the same words", () => {
    render(<Page />);
    receive(PERMANENT);
    const region = screen.getByTestId("autosave-announcement");
    const child = region.firstElementChild;
    receive({ ...PERMANENT, error: "Read-only file system (os error 30)" });
    expect(announced()).toBe(PERMANENT_TITLE);
    expect(region.firstElementChild).not.toBe(child);
  });

  it("say Changes saved on recovery, and nothing for ordinary saves", () => {
    render(<Page />);
    receive({ state: "saved" });
    receive({ state: "saved" });
    expect(announced()).toBe("");
    receive(RETRYING);
    receive({ state: "saved" });
    expect(announced()).toBe(SAVED_ANNOUNCEMENT);
  });

  it("say the title each time a failure returns", () => {
    render(<Page />);
    receive(PERMANENT);
    receive({ state: "saved" });
    receive(PERMANENT);
    expect(announced()).toBe(PERMANENT_TITLE);
  });

  it("say nothing when the operator expands or collapses", async () => {
    const user = userEvent.setup();
    render(<Page />);
    receive(PERMANENT);
    const region = screen.getByTestId("autosave-announcement");
    const child = region.firstElementChild;
    await user.click(toggle());
    await user.click(toggle());
    expect(region.firstElementChild).toBe(child);
  });
});

describe("focus when the alert goes away", () => {
  it("moves to the main content when the alert's button held it", () => {
    render(<Page />);
    receive(PERMANENT);
    toggle().focus();
    receive({ state: "saved" });
    expect(screen.getByTestId("main")).toHaveFocus();
  });

  it("stays where it was when it was elsewhere", () => {
    render(<Page />);
    receive(PERMANENT);
    const elsewhere = screen.getByRole("button", { name: "elsewhere" });
    elsewhere.focus();
    receive({ state: "saved" });
    expect(elsewhere).toHaveFocus();
  });
});
