/**
 * A failed Users request is kept by MainContent, by username, so it
 * outlives the user card, which unmounts on a section switch. What it must
 * not outlive is the user record it was about: a reset replaces every
 * record, and a user that leaves the view and comes back is a new record.
 * A failure from before either of those is no longer true of the card.
 */
import { decidedRow, recordedAccount } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach } from "vitest";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { MainContent } from "../MainContent";
import type { MainContentProps } from "../MainContent";
import type { UserDecision, ViewResponse } from "../../api/types";
import * as client from "../../api/client";
import { emptyView } from "../../test-utils/emptyView";
import * as crypt from "../../utils/crypt";

vi.mock("../../api/client", () => ({
  applyOp: vi.fn(),
  ungroupGroup: vi.fn(),
  setLocalUserDelivery: vi.fn(),
  setUserPassword: vi.fn(),
}));

vi.mock("../../utils/crypt", () => ({
  sha512Crypt: vi.fn(),
}));

const ALICE: UserDecision = {
  ...recordedAccount(),
  name: "alice",
  uid: 1000,
  gid: 1000,
  shell: "/bin/bash",
  home: "/home/alice",
  ...decidedRow(true),
  classification: "interactive",
  password_choice: "new",
};

const BOB: UserDecision = {
  ...ALICE,
  name: "bob",
  uid: 1001,
  gid: 1001,
  home: "/home/bob",
};

const PASSWORD_FAILURE = "Failed to set password. Please try again.";

function view(users: UserDecision[]): ViewResponse {
  return emptyView({ users_groups_decisions: users });
}

function baseProps(): MainContentProps {
  return {
    activeSection: "users_groups",
    loading: false,
    viewData: view([ALICE, BOB]),
    sections: null,
    onViewUpdate: vi.fn(),
    onMutationError: vi.fn(),
    sectionSearchOpen: false,
    onSectionSearchClose: vi.fn(),
  };
}

/** Holds each call to `mock` open; settles the latest one on demand. */
function hold(mock: {
  mockImplementation: (impl: () => Promise<ViewResponse>) => unknown;
}) {
  let fail: (err: Error) => void = () => {};
  let succeed: () => void = () => {};
  mock.mockImplementation(
    () =>
      new Promise<ViewResponse>((resolve, reject) => {
        fail = reject;
        succeed = () => resolve(view([ALICE, BOB]));
      }),
  );
  return {
    fail: () => fail(new Error("connection reset")),
    succeed: () => succeed(),
  };
}

/** Opens alice's card and password options if they are closed. */
function openPasswordForm() {
  const expand = screen.queryByRole("button", { name: "Expand alice details" });
  if (expand) fireEvent.click(expand);
  if (!screen.queryByLabelText("Password")) {
    fireEvent.click(
      screen.getAllByRole("button", { name: /Password options/ })[0],
    );
  }
}

/**
 * Alice's "No password" option, with her password form opened first. It is
 * disabled while a request on alice is in flight.
 */
function aliceNoPassword() {
  openPasswordForm();
  return screen.getByRole("radio", { name: "No password" });
}

/** Fills in and submits a new password for alice. */
async function submitNewPassword() {
  openPasswordForm();
  for (const label of ["Password", "Confirm password"]) {
    fireEvent.change(screen.getByLabelText(label), {
      target: { value: "hunter2" },
    });
  }
  await act(async () =>
    screen.getByRole("button", { name: "Set password" }).click(),
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(crypt.sha512Crypt).mockResolvedValue("$6$salt$hash");
});

describe("user failures end with the user record", () => {
  it("keeps a failure across a new view that still has the user", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await submitNewPassword();
    await act(async () => held.fail());
    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();

    rerender(<MainContent {...props} viewData={view([ALICE, BOB])} />);
    rerender(<MainContent {...props} activeSection="packages" />);
    rerender(<MainContent {...props} viewData={view([ALICE, BOB])} />);

    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();
  });

  it("clears a shown failure on reset", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await submitNewPassword();
    await act(async () => held.fail());
    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();

    rerender(<MainContent {...props} resetCounter={1} />);

    expect(screen.queryByText(PASSWORD_FAILURE)).toBeNull();
  });

  it("drops a failure from a request that was in flight across a reset", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await submitNewPassword();

    rerender(<MainContent {...props} resetCounter={1} />);
    await act(async () => held.fail());

    expect(screen.queryByText(PASSWORD_FAILURE)).toBeNull();
    await waitFor(() => expect(aliceNoPassword()).toBeEnabled());
  });

  it("does not show an old failure on a user that left the view and came back", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await submitNewPassword();
    await act(async () => held.fail());
    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();

    rerender(<MainContent {...props} viewData={view([BOB])} />);
    expect(screen.queryByTestId("user-card-alice")).toBeNull();
    rerender(<MainContent {...props} viewData={view([ALICE, BOB])} />);

    expect(screen.getByTestId("user-card-alice")).toBeInTheDocument();
    expect(screen.queryByText(PASSWORD_FAILURE)).toBeNull();
  });

  it("drops a failure from a request sent before the user left and came back", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await submitNewPassword();

    rerender(<MainContent {...props} viewData={view([BOB])} />);
    rerender(<MainContent {...props} viewData={view([ALICE, BOB])} />);
    await act(async () => held.fail());

    expect(screen.queryByText(PASSWORD_FAILURE)).toBeNull();
  });
});

/**
 * Undo and Redo keep the user in the view but can replace their record.
 * A failure about the record that step replaced is no longer true of the
 * card; a failure on a user the step did not touch still is.
 */
describe("user failures across Undo and Redo", () => {
  it("clears a shown failure when the step changes that user", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await submitNewPassword();
    await act(async () => held.fail());
    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();

    rerender(<MainContent {...props} historyChange={{ users: ["alice"] }} />);

    expect(screen.queryByText(PASSWORD_FAILURE)).toBeNull();
  });

  it("keeps a failure when the step changes only another user", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await submitNewPassword();
    await act(async () => held.fail());

    rerender(<MainContent {...props} historyChange={{ users: ["bob"] }} />);

    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();
  });

  it("drops a failure from a request in flight across a step that changes the user, and records the next one", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await submitNewPassword();

    rerender(<MainContent {...props} historyChange={{ users: ["alice"] }} />);
    await act(async () => held.fail());

    expect(screen.queryByText(PASSWORD_FAILURE)).toBeNull();
    await waitFor(() => expect(aliceNoPassword()).toBeEnabled());

    await submitNewPassword();
    await act(async () => held.fail());
    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();
  });
});

/**
 * A failure opens the card and its password form so the operator sees it.
 * Closing either is the operator acknowledging it, so the failure must not
 * open them again when the card mounts after a section switch.
 */
describe.each([
  {
    dismissal: "collapsing the card",
    dismiss: () =>
      fireEvent.click(
        screen.getByRole("button", { name: "Collapse alice details" }),
      ),
  },
  {
    dismissal: "collapsing the password options",
    dismiss: () =>
      fireEvent.click(
        screen.getAllByRole("button", { name: /Password options/ })[0],
      ),
  },
])("a failure dismissed by $dismissal", ({ dismiss }) => {
  it("stays dismissed across a rerender and a section switch, and a new failure opens the form again", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await submitNewPassword();
    await act(async () => held.fail());
    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();

    dismiss();
    expect(screen.queryByLabelText("Password")).toBeNull();

    rerender(<MainContent {...props} viewData={view([ALICE, BOB])} />);
    expect(screen.queryByLabelText("Password")).toBeNull();
    rerender(<MainContent {...props} activeSection="packages" />);
    rerender(<MainContent {...props} />);

    expect(screen.queryByLabelText("Password")).toBeNull();
    expect(screen.queryByText(PASSWORD_FAILURE)).toBeNull();
    openPasswordForm();
    expect(screen.queryByText(PASSWORD_FAILURE)).toBeNull();

    await submitNewPassword();
    dismiss();
    expect(screen.queryByLabelText("Password")).toBeNull();
    await act(async () => held.fail());

    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();
  });
});

/**
 * A failed "No password" or "Keep existing" choice shows on the card,
 * where it is visible with the card closed, since it does not come from
 * the new-password form. The card is the only place it shows: it is not
 * also reported to `onMutationError` for the page.
 */
describe.each([
  {
    action: "password option",
    mock: () => vi.mocked(client.setUserPassword),
    prepare: openPasswordForm,
    trigger: () => screen.getByRole("radio", { name: "No password" }).click(),
    message: "Failed to change the password option. Please try again.",
  },
])("a failed $action", ({ mock, prepare, trigger, message }) => {
  it.each([
    { where: "while the card is mounted", away: false },
    { where: "while on another section", away: true },
  ])(
    "shows on the card $where, and a successful retry clears it",
    async ({ away }) => {
      const held = hold(mock());
      const props = baseProps();
      const { rerender } = render(<MainContent {...props} />);

      prepare();
      await act(async () => trigger());
      if (away) rerender(<MainContent {...props} activeSection="packages" />);
      await act(async () => held.fail());
      if (away) rerender(<MainContent {...props} />);

      expect(screen.getByText(message)).toBeVisible();
      expect(props.onMutationError).not.toHaveBeenCalled();
      await waitFor(() => expect(aliceNoPassword()).toBeEnabled());

      prepare();
      await act(async () => trigger());
      expect(screen.queryByText(message)).toBeNull();
      await act(async () => held.succeed());

      await waitFor(() => expect(aliceNoPassword()).toBeEnabled());
      expect(screen.queryByText(message)).toBeNull();
      expect(mock()).toHaveBeenCalledTimes(2);
    },
  );
});

/**
 * A failure can land while the operator's focus is elsewhere, so each one
 * is announced from the card's polite live region, which is in the page
 * for as long as the card is, before the failure is: that is what makes a
 * screen reader announce the change. A new-password failure also shows in
 * the password form, which can open with it, so that copy is not live.
 * One announcer per card, so the failure is announced once.
 */
describe("user failures are announced", () => {
  /** The live regions and alerts the element sits in. */
  function announcers(el: HTMLElement): Element[] {
    const found: Element[] = [];
    for (let at: Element | null = el; at; at = at.parentElement) {
      const role = at.getAttribute("role");
      if (at.hasAttribute("aria-live") || role === "alert" || role === "status")
        found.push(at);
    }
    return found;
  }

  /** Every live region and alert in the card. */
  function cardAnnouncers(username: string): Element[] {
    return Array.from(
      screen
        .getByTestId(`user-card-${username}`)
        .querySelectorAll('[aria-live], [role="alert"], [role="status"]'),
    );
  }

  /** The announcement for a new-password failure on alice. */
  const PASSWORD_ANNOUNCEMENT = `New password for alice: ${PASSWORD_FAILURE}`;

  it("announces a new-password failure in the card's live region, not the form", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    render(<MainContent {...baseProps()} />);
    await submitNewPassword();
    const region = screen.getByTestId("user-failure-alice");
    expect(region).toHaveAttribute("aria-live", "polite");
    expect(region).toHaveTextContent("");

    await act(async () => held.fail());

    expect(region).toHaveTextContent(PASSWORD_ANNOUNCEMENT);
    expect(cardAnnouncers("alice")).toEqual([region]);
    const shown = screen.getByText(PASSWORD_FAILURE);
    expect(shown).toBeVisible();
    expect(announcers(shown)).toEqual([]);
  });

  it("announces a new-password failure that lands after the operator closed the form", async () => {
    const held = hold(vi.mocked(client.setUserPassword));
    render(<MainContent {...baseProps()} />);
    await submitNewPassword();
    fireEvent.click(
      screen.getAllByRole("button", { name: /Password options/ })[0],
    );
    expect(screen.queryByLabelText("Password")).toBeNull();
    const region = screen.getByTestId("user-failure-alice");
    expect(region).toHaveAttribute("aria-live", "polite");
    expect(region).toHaveTextContent("");

    await act(async () => held.fail());

    // The form opens again to show it, and the region that was already in
    // the page is the one that announces it.
    expect(screen.getByText(PASSWORD_FAILURE)).toBeVisible();
    expect(screen.getByTestId("user-failure-alice")).toBe(region);
    expect(region).toHaveTextContent(PASSWORD_ANNOUNCEMENT);
    expect(cardAnnouncers("alice")).toEqual([region]);
  });

  it("announces the form's own check from the card's live region while the form shows it", () => {
    render(<MainContent {...baseProps()} />);
    openPasswordForm();
    const region = screen.getByTestId("user-failure-alice");
    fireEvent.change(screen.getByLabelText("Password"), {
      target: { value: "hunter2" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Set password" }));

    expect(region).toHaveTextContent(
      "New password for alice: Passwords do not match.",
    );
    expect(announcers(screen.getByText("Passwords do not match."))).toEqual(
      [],
    );

    fireEvent.click(
      screen.getAllByRole("button", { name: /Password options/ })[0],
    );
    expect(region).toHaveTextContent("");
  });

  it("announces a password-option failure in the card's live region", async () => {
    const message = "Failed to change the password option. Please try again.";
    const held = hold(vi.mocked(client.setUserPassword));
    render(<MainContent {...baseProps()} />);
    const region = screen.getByTestId("user-failure-alice");
    expect(region).toHaveAttribute("aria-live", "polite");
    expect(region).toHaveTextContent("");

    const noPassword = aliceNoPassword();
    await act(async () => noPassword.click());
    await act(async () => held.fail());

    const text = screen.getByText(message);
    expect(region).toContainElement(text);
    expect(announcers(text)).toEqual([region]);
  });
});

/**
 * The delivery switch's failure is kept by MainContent with its guard, so
 * it survives a section switch, is announced from the switch's live
 * region, and a reset or an Undo or Redo ends it.
 */
describe("a failed local user delivery change", () => {
  const MESSAGE = "Failed to change local user delivery. Please try again.";
  const image = () => screen.getByRole("radio", { name: /^Image/ });

  it("shows under the switch after a section switch, and a retry clears it", async () => {
    const held = hold(vi.mocked(client.setLocalUserDelivery));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    const region = screen.getByTestId("local-user-delivery-failure");
    expect(region).toHaveAttribute("aria-live", "polite");

    await act(async () => image().click());
    rerender(<MainContent {...props} activeSection="packages" />);
    await act(async () => held.fail());
    rerender(<MainContent {...props} />);

    expect(screen.getByTestId("local-user-delivery-failure")).toHaveTextContent(
      MESSAGE,
    );
    expect(props.onMutationError).not.toHaveBeenCalled();
    await waitFor(() => expect(image()).toBeEnabled());

    await act(async () => image().click());
    expect(screen.queryByText(MESSAGE)).toBeNull();
    await act(async () => held.succeed());
    await waitFor(() => expect(image()).toBeEnabled());
    expect(screen.queryByText(MESSAGE)).toBeNull();
  });

  it.each([
    { by: "a reset", change: { resetCounter: 1 } },
    { by: "an Undo or Redo", change: { historyChange: { users: [] } } },
  ])("is ended by $by", async ({ change }) => {
    const held = hold(vi.mocked(client.setLocalUserDelivery));
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await act(async () => image().click());
    await act(async () => held.fail());
    expect(screen.getByText(MESSAGE)).toBeVisible();

    rerender(<MainContent {...props} {...change} />);
    expect(screen.queryByText(MESSAGE)).toBeNull();
  });
});
