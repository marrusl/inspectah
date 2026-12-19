/**
 * The users section's one delivery switch (spec § 0): Provisioning by
 * default, Image with a "not recommended for production" warning, and a
 * notice, said once, when Image puts a preserved password hash into an
 * image layer. That notice follows the view's `credentials_in_image.hashes`,
 * which Rust derives from the users plan the audit reports read, never the
 * password choices alone. The user cards have no per-user include or strategy.
 * Rendered through MainContent, the owner of the section's guards.
 */
import { decidedRow, recordedAccount } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { MainContent } from "../MainContent";
import type { MainContentProps } from "../MainContent";
import type {
  LocalUserDelivery,
  UserDecision,
  ViewResponse,
} from "../../api/types";
import { ApiError } from "../../api/types";
import * as client from "../../api/client";
import { catalogSentence } from "../../catalog/catalog";
import { emptyView } from "../../test-utils/emptyView";

vi.mock("../../api/client", () => ({
  applyOp: vi.fn(),
  ungroupGroup: vi.fn(),
  setLocalUserDelivery: vi.fn(),
  setUserPassword: vi.fn(),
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
  password_choice: "none",
};

const BOB: UserDecision = { ...ALICE, name: "bob", uid: 1001, gid: 1001 };

const PRODUCTION_WARNING = /not recommended for production/i;
const HASH_NOTICE = /written into an image layer/i;
const DELIVERY_FAILURE =
  "Failed to change local user delivery. Please try again.";

function view(
  delivery: LocalUserDelivery,
  users: UserDecision[] = [ALICE, BOB],
  preservedHashInImage = false,
): ViewResponse {
  return emptyView({
    users_groups_decisions: users,
    local_user_delivery: delivery,
    credentials_in_image: { hashes: preservedHashInImage, keys: false },
  });
}

function props(viewData: ViewResponse): MainContentProps {
  return {
    activeSection: "users_groups",
    loading: false,
    viewData,
    sections: null,
    onViewUpdate: vi.fn(),
    onMutationError: vi.fn(),
    sectionSearchOpen: false,
    onSectionSearchClose: vi.fn(),
  };
}

describe("UsersGroupsSection local user delivery", () => {
  beforeEach(() => {
    vi.mocked(client.setLocalUserDelivery).mockReset();
  });

  it("renders the switch with Provisioning selected and no warning", () => {
    render(<MainContent {...props(view("provisioning"))} />);
    expect(screen.getByRole("radio", { name: /^Provisioning/ })).toBeChecked();
    expect(screen.getByRole("radio", { name: /^Image/ })).not.toBeChecked();
    expect(screen.queryByRole("alert", { name: PRODUCTION_WARNING })).toBeNull();
  });

  // The Containerfile users block skips an account the base image holds and
  // one a package in the image creates, so neither choice may promise
  // every local user.
  it("the delivery descriptions say which local users each one creates", () => {
    render(<MainContent {...props(view("provisioning"))} />);
    expect(
      screen.getByText(
        "The kickstart and blueprint create each local user the base image lacks. The Containerfile creates none.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "The Containerfile also creates each local user the base image lacks, unless a package in the image creates it. Not recommended for production.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/every local user/)).toBeNull();
  });

  it("choosing Image sends the switch and the view shows the warning", async () => {
    const imageView = view("image");
    vi.mocked(client.setLocalUserDelivery).mockResolvedValue(imageView);
    const base = props(view("provisioning"));
    const { rerender } = render(<MainContent {...base} />);

    await act(async () => {
      fireEvent.click(screen.getByRole("radio", { name: /^Image/ }));
    });
    expect(client.setLocalUserDelivery).toHaveBeenCalledTimes(1);
    expect(client.setLocalUserDelivery).toHaveBeenCalledWith("image");
    expect(base.onViewUpdate).toHaveBeenCalledWith(imageView);

    rerender(<MainContent {...base} viewData={imageView} />);
    expect(screen.getByRole("radio", { name: /^Image/ })).toBeChecked();
    expect(
      screen.getByText(PRODUCTION_WARNING, { selector: "h4, h4 *" }),
    ).toBeInTheDocument();
  });

  // A refusal from the catalog will not pass on a retry, so the switch
  // shows the catalog's sentence. The endpoint sends no catalog refusal
  // today; the check is on any catalog key, so a live one stands in.
  it("a catalog refusal shows its sentence and stays on Provisioning", async () => {
    vi.mocked(client.setLocalUserDelivery).mockRejectedValue(
      new ApiError(422, { error: "batch_not_accepted" }),
    );
    const base = props(view("provisioning"));
    render(<MainContent {...base} />);

    await act(async () => {
      fireEvent.click(screen.getByRole("radio", { name: /^Image/ }));
    });
    const sentence = catalogSentence({ kind: "batch_not_accepted" });
    expect(sentence).not.toBe("Reason");
    expect(screen.getByTestId("local-user-delivery-failure")).toHaveTextContent(
      sentence,
    );
    expect(screen.queryByText(DELIVERY_FAILURE)).toBeNull();
    expect(base.onViewUpdate).not.toHaveBeenCalled();
    expect(screen.getByRole("radio", { name: /^Provisioning/ })).toBeChecked();
    expect(screen.getByRole("radio", { name: /^Image/ })).not.toBeChecked();
  });

  // Rows: (case, the rejection). A failure that is not a refusal from the
  // catalog may pass on a retry, so it keeps the generic message.
  it.each([
    ["a network failure", new TypeError("Failed to fetch")],
    ["a server error with no refusal key", new ApiError(500, { error: "internal error" })],
  ])("%s keeps the generic message", async (_case, err) => {
    vi.mocked(client.setLocalUserDelivery).mockRejectedValue(err);
    render(<MainContent {...props(view("provisioning"))} />);

    await act(async () => {
      fireEvent.click(screen.getByRole("radio", { name: /^Image/ }));
    });
    expect(screen.getByTestId("local-user-delivery-failure")).toHaveTextContent(
      DELIVERY_FAILURE,
    );
    expect(screen.getByRole("radio", { name: /^Provisioning/ })).toBeChecked();
  });

  // Rows: (case, delivery, alice's and bob's password choices, the view's
  // credentials_in_image.hashes as Rust projects it for that case). The notice
  // shows, once, exactly when the flag is true.
  type Choice = UserDecision["password_choice"];
  const hashRows: [string, LocalUserDelivery, Choice, Choice, boolean][] = [
    ["an accepted preserve user", "image", "preserve", "none", true],
    ["a refused preserve user only", "image", "preserve", "none", false],
    ["a preserve user with no crypt hash", "image", "preserve", "none", false],
    ["accepted and refused preserve users", "image", "preserve", "preserve", true],
    ["provisioning", "provisioning", "preserve", "preserve", false],
    ["no preserve user", "image", "none", "new", false],
  ];
  it.each(hashRows)(
    "%s (%s): the hash notice shows only when the view says so",
    (_case, delivery, aliceChoice, bobChoice, written) => {
      const alice = { ...ALICE, password_choice: aliceChoice };
      const bob = { ...BOB, password_choice: bobChoice };
      render(
        <MainContent {...props(view(delivery, [alice, bob], written))} />,
      );
      expect(screen.queryAllByText(HASH_NOTICE)).toHaveLength(written ? 1 : 0);
    },
  );

  it("a user card has no include checkbox and no strategy fieldset", () => {
    render(<MainContent {...props(view("image"))} />);
    expect(
      screen.queryByRole("checkbox", { name: "Include alice" }),
    ).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Expand alice details" }));
    expect(
      screen.queryByRole("group", { name: /Containerfile strategy/ }),
    ).toBeNull();
    expect(screen.queryByRole("radio", { name: "useradd" })).toBeNull();
    expect(screen.queryByRole("radio", { name: "Skip" })).toBeNull();
  });
});
