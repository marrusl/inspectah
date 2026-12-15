import { describe, it, expect, vi } from "vitest";
import { useState } from "react";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Button, Modal, ModalBody, ModalHeader } from "@patternfly/react-core";
import type { ServerConnection } from "../../hooks/useServerConnection";
import {
  NO_ANSWER_TEXT,
  RESTORED_TEXT,
  ServerConnectionNotice,
  changesPausedReason,
  useConnectionBanner,
} from "../ServerConnectionNotice";

type ConnectionState = Omit<ServerConnection, "checkNow">;

const CONNECTED: ConnectionState = {
  status: "connected",
  outage: 0,
  checkingNow: false,
  failedManualChecks: 0,
};
const LOST: ConnectionState = { ...CONNECTED, status: "disconnected", outage: 1 };

/** Where AppShell puts the banner: the top of the page. */
function Page() {
  const banner = useConnectionBanner();
  return (
    <div data-testid="page">
      {banner}
      <button type="button">Behind</button>
    </div>
  );
}

/**
 * `extra` renders beside the page; given as a function, it renders afresh on
 * every update, as the app's own dialogs do when the connection changes.
 */
function setup(initial: ConnectionState, extra?: React.ReactNode | (() => React.ReactNode)) {
  const checkNow = vi.fn();
  const onReload = vi.fn();
  const ui = (state: ConnectionState) => (
    <ServerConnectionNotice connection={{ ...state, checkNow }} onReload={onReload}>
      <Page />
      {typeof extra === "function" ? extra() : extra}
    </ServerConnectionNotice>
  );
  const view = render(ui(initial));
  return {
    checkNow,
    onReload,
    update: (state: ConnectionState) => view.rerender(ui(state)),
  };
}

const lostDialog = () =>
  screen.queryByRole("dialog", { name: /Lost connection to inspectah refine$/ });
const banner = () => screen.queryByTestId("server-connection-banner");

describe("ServerConnectionNotice", () => {
  it("shows nothing while connected", () => {
    setup(CONNECTED);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(banner()).toBeNull();
  });

  it("opens a dialog named for the lost connection, with Check now and a close button", async () => {
    const { checkNow } = setup(LOST);
    const dialog = lostDialog()!;
    expect(dialog).toHaveAccessibleDescription(/not answering/);
    expect(within(dialog).getByRole("button", { name: /close/i })).toBeInTheDocument();
    await userEvent.click(within(dialog).getByRole("button", { name: "Check now" }));
    expect(checkNow).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["Escape", async () => userEvent.keyboard("{Escape}")],
    ["the close button", async () => userEvent.click(within(lostDialog()!).getByRole("button", { name: /close/i }))],
  ])("%s turns the dialog into a persistent warning banner", async (_how, dismiss) => {
    const { checkNow } = setup(LOST);
    await dismiss();
    expect(lostDialog()).toBeNull();
    const shown = banner()!;
    expect(shown).toHaveTextContent(/Lost connection to inspectah refine/);
    expect(shown).toHaveTextContent(/Changes are paused/);
    await userEvent.click(within(shown).getByRole("button", { name: "Check now" }));
    expect(checkNow).toHaveBeenCalledTimes(1);
  });

  it("returns focus where it was when the dialog is dismissed", async () => {
    const { update } = setup(CONNECTED);
    const behind = screen.getByRole("button", { name: "Behind" });
    behind.focus();
    update(LOST);
    // The focus trap moves focus in one task after it opens.
    await waitFor(() =>
      expect(lostDialog()).toContainElement(document.activeElement as HTMLElement),
    );
    await userEvent.keyboard("{Escape}");
    expect(behind).toHaveFocus();
  });

  it("keeps the dismissal for the rest of the outage and opens again for the next one", async () => {
    const { update } = setup(LOST);
    await userEvent.keyboard("{Escape}");
    update({ ...LOST, failedManualChecks: 3 });
    expect(lostDialog()).toBeNull();
    update({ ...LOST, status: "restored" });
    expect(screen.queryByRole("dialog")).toBeNull();
    update({ ...LOST, status: "disconnected", outage: 2 });
    expect(lostDialog()).not.toBeNull();
  });

  it("Escape over another dialog closes only this one", async () => {
    function Underneath() {
      const [open, setOpen] = useState(true);
      return (
        <Modal isOpen={open} onClose={() => setOpen(false)} aria-labelledby="under-title">
          <ModalHeader title="Upload an RPM" labelId="under-title" />
          <ModalBody>
            <Button>Choose file</Button>
          </ModalBody>
        </Modal>
      );
    }
    const { update } = setup(CONNECTED, <Underneath />);
    screen.getByRole("button", { name: "Choose file" }).focus();
    update(LOST);
    await userEvent.keyboard("{Escape}");
    expect(lostDialog()).toBeNull();
    expect(screen.getByRole("dialog", { name: "Upload an RPM" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Choose file" })).toHaveFocus();
  });

  describe("over another dialog", () => {
    /** The element `el` is hidden from screen readers by, if any. */
    const hiddenBy = (el: Element) => el.closest('[aria-hidden="true"]');
    const underDialog = () => screen.getByRole("dialog", { name: "Upload an RPM", hidden: true });
    const page = () => screen.getByTestId("page");

    function Underneath() {
      const [open, setOpen] = useState(true);
      return (
        <Modal isOpen={open} onClose={() => setOpen(false)} aria-labelledby="under-title">
          <ModalHeader title="Upload an RPM" labelId="under-title" />
          <ModalBody>
            <Button>Choose file</Button>
            <Button onClick={() => setOpen(false)}>Done</Button>
          </ModalBody>
        </Modal>
      );
    }

    async function openOverUnderneath() {
      const { update } = setup(CONNECTED, () => <Underneath />);
      screen.getByRole("button", { name: "Choose file" }).focus();
      // The rerender reaches the dialog underneath too, as a status change
      // reaches the app's dialogs.
      update(LOST);
      const notice = screen.getByRole("dialog", {
        name: /Lost connection to inspectah refine$/,
        hidden: true,
      });
      await waitFor(() => expect(hiddenBy(notice)).toBeNull());
      expect(hiddenBy(underDialog())).not.toBeNull();
      expect(hiddenBy(page())).not.toBeNull();
    }

    it("is the only dialog a screen reader can reach while it is open", async () => {
      await openOverUnderneath();
    });

    it.each([
      ["Escape", async () => userEvent.keyboard("{Escape}")],
      [
        "the close button",
        async () => userEvent.click(within(lostDialog()!).getByRole("button", { name: /close/i })),
      ],
    ])("%s gives the dialog underneath back, with the page still hidden until it closes", async (_how, dismiss) => {
      await openOverUnderneath();
      await dismiss();
      expect(lostDialog()).toBeNull();

      await waitFor(() => expect(hiddenBy(underDialog())).toBeNull());
      expect(hiddenBy(page())).not.toBeNull();
      expect(screen.getByRole("button", { name: "Choose file" })).toHaveFocus();
      // The page keeps the scroll lock an open dialog puts on it.
      expect(document.body).toHaveClass("pf-v6-c-backdrop__open");

      await userEvent.click(screen.getByRole("button", { name: "Done" }));
      await waitFor(() => expect(hiddenBy(page())).toBeNull());
      expect(screen.queryByRole("dialog")).toBeNull();
    });
  });

  it("shows Checking… while a check the operator asked for is waiting", () => {
    const { update } = setup(LOST);
    update({ ...LOST, checkingNow: true });
    expect(within(lostDialog()!).getByRole("button", { name: /Checking…/ })).toBeInTheDocument();
  });

  it("announces a failed Check now inside the dialog while it is open, and in the banner once dismissed", async () => {
    const { update } = setup(LOST);
    update({ ...LOST, failedManualChecks: 1 });
    expect(within(lostDialog()!).getByRole("status")).toHaveTextContent(NO_ANSWER_TEXT);

    await userEvent.keyboard("{Escape}");
    update({ ...LOST, failedManualChecks: 2 });
    expect(within(banner()!).getByRole("status")).toHaveTextContent(NO_ANSWER_TEXT);
  });

  it("says nothing about failed automatic checks", () => {
    const { update } = setup(LOST);
    update({ ...LOST, outage: 1 });
    expect(within(lostDialog()!).getByRole("status")).toHaveTextContent("");
  });

  it("asks for a reload in the open dialog when the server answers again, keeping focus on its button", async () => {
    const { update, onReload } = setup(LOST);
    const button = within(lostDialog()!).getByRole("button", { name: "Check now" });
    await waitFor(() => expect(button).toHaveFocus());
    update({ ...LOST, status: "restored" });

    const dialog = screen.getByRole("dialog", { name: /Connection restored$/ });
    expect(within(dialog).getByRole("status")).toHaveTextContent(RESTORED_TEXT);
    const reload = within(dialog).getByRole("button", { name: "Reload" });
    expect(reload).toHaveFocus();
    await userEvent.click(reload);
    expect(onReload).toHaveBeenCalledTimes(1);

    // Closing it leaves the reload prompt in the banner.
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(banner()).toHaveTextContent(RESTORED_TEXT);
  });

  it("asks for a reload in the banner when the server answers again after a dismissal", async () => {
    const { update, onReload } = setup(LOST);
    await userEvent.keyboard("{Escape}");
    update({ ...LOST, status: "restored" });
    expect(screen.queryByRole("dialog")).toBeNull();
    const shown = banner()!;
    expect(within(shown).getByRole("status")).toHaveTextContent(RESTORED_TEXT);
    await userEvent.click(within(shown).getByRole("button", { name: "Reload" }));
    expect(onReload).toHaveBeenCalledTimes(1);
  });
});

describe("changesPausedReason", () => {
  it("pauses changes in every state but connected", () => {
    expect(changesPausedReason("connected")).toBeNull();
    expect(changesPausedReason("disconnected")).toMatch(/not answering/);
    expect(changesPausedReason("restored")).toMatch(/reload/i);
  });
});
