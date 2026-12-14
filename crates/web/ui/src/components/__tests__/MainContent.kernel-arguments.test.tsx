/**
 * A single host's kernel argument rows in System Tuning (kernel argument
 * rows spec § 7, Single host), rendered through `MainContent`, their
 * guard's and failures' owner, on the recorded argument-rows host.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MainContent } from "../MainContent";
import type { MainContentProps } from "../MainContent";
import type { ViewResponse } from "../../api/types";
import { ApiError } from "../../api/types";
import * as client from "../../api/client";
import { recordedOp, recordedView } from "../../__tests__/fixtures/recorded";
import { catalogSentence } from "../../catalog/catalog";

vi.mock("../../api/client", () => ({
  applyOp: vi.fn(),
  ungroupGroup: vi.fn(),
  setLocalUserDelivery: vi.fn(),
  setUserPassword: vi.fn(),
}));

/** The recorded host: `hugepages` typed as `hugepages=8 hugepages=1500`. */
const recorded = () => recordedView("kernel-arguments");
/** The router's answers to ops on the recorded host. */
const nosmtExcluded = () => recordedOp("kernel-arguments-nosmt-excluded");
const hugepagesEdited = () => recordedOp("kernel-arguments-edited");
const hugepagesDiscarded = () => recordedOp("kernel-arguments-discarded");

function baseProps(viewData: ViewResponse = recorded()): MainContentProps {
  return {
    activeSection: "system_tuning",
    loading: false,
    viewData,
    sections: null,
    onViewUpdate: vi.fn(),
    onMutationError: vi.fn(),
    sectionSearchOpen: false,
    onSectionSearchClose: vi.fn(),
  };
}

/** Holds each call to `applyOp` open; settles the latest one on demand. */
function hold() {
  let reject: (err: Error) => void = () => {};
  let resolve: (view: ViewResponse) => void = () => {};
  vi.mocked(client.applyOp).mockImplementation(
    () =>
      new Promise<ViewResponse>((res, rej) => {
        resolve = res;
        reject = rej;
      }),
  );
  return { fail: (err: Error) => reject(err), succeed: (view: ViewResponse) => resolve(view) };
}

const refused = (key: string, name: string, fields: Record<string, string> = {}) =>
  new ApiError(422, {
    error: key,
    item_id: { kind: "KernelArgument", key: { name } },
    ...fields,
  } as { error: string });

beforeEach(() => {
  vi.clearAllMocks();
});

describe("single-host kernel argument rows", () => {
  it("sends SetInclude from the row's switch and shows the next view's state", async () => {
    const after = nosmtExcluded();
    vi.mocked(client.applyOp).mockResolvedValue(after);
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    const toggle = screen.getByRole("checkbox", { name: "Include nosmt" });
    expect(toggle).toBeChecked();
    await userEvent.click(toggle);
    expect(client.applyOp).toHaveBeenCalledWith({
      op: "SetInclude",
      target: { item_id: { kind: "KernelArgument", key: { name: "nosmt" } }, include: false },
    });
    await waitFor(() => expect(props.onViewUpdate).toHaveBeenCalledWith(after));
    rerender(<MainContent {...props} viewData={after} />);
    expect(screen.getByRole("checkbox", { name: "Include nosmt" })).not.toBeChecked();
  });

  it("sends an edit and a discard through the editor, and shows each answer", async () => {
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    const row = () => screen.getByTestId("kernel-argument-hugepages");
    const openDraft = async () => {
      await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
      return (screen.getByRole("textbox", { name: "New hugepages value" }) as HTMLInputElement)
        .value;
    };

    vi.mocked(client.applyOp).mockResolvedValue(hugepagesEdited());
    await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" });
    await userEvent.clear(field);
    await userEvent.type(field, "hugepages=16 hugepages=1500{Enter}");
    expect(client.applyOp).toHaveBeenLastCalledWith({
      op: "EditVariant",
      target: {
        item_id: { kind: "KernelArgument", key: { name: "hugepages" } },
        content: "hugepages=16 hugepages=1500",
        based_on: null,
      },
    });
    await waitFor(() => expect(props.onViewUpdate).toHaveBeenCalledWith(hugepagesEdited()));
    rerender(<MainContent {...props} viewData={hugepagesEdited()} />);
    await waitFor(() =>
      expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull(),
    );
    expect(within(row()).getByText("hugepages=16 hugepages=1500")).toBeInTheDocument();
    expect(within(row()).getByText("Typed in refine")).toBeInTheDocument();
    expect(await openDraft()).toBe("hugepages=16 hugepages=1500");

    vi.mocked(client.applyOp).mockResolvedValue(hugepagesDiscarded());
    await userEvent.click(screen.getByRole("button", { name: "Discard typed hugepages value" }));
    expect(client.applyOp).toHaveBeenLastCalledWith({
      op: "DiscardVariant",
      target: {
        item_id: { kind: "KernelArgument", key: { name: "hugepages" } },
        variant: hugepagesEdited().kernel_arguments.find((r) => r.name === "hugepages")!.selected
          .hash,
      },
    });
    await waitFor(() => expect(props.onViewUpdate).toHaveBeenCalledWith(hugepagesDiscarded()));
    rerender(<MainContent {...props} viewData={hugepagesDiscarded()} />);
    await waitFor(() =>
      expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull(),
    );
    expect(within(row()).queryByText("Typed in refine")).toBeNull();
    expect(within(row()).getAllByText("hugepages=4 hugepages=1500")).toHaveLength(1);
    expect(await openDraft()).toBe("hugepages=4 hugepages=1500");
  });

  it("shows a refused SetInclude on the row's failure line", async () => {
    const held = hold();
    render(<MainContent {...baseProps()} />);
    await userEvent.click(screen.getByRole("checkbox", { name: "Include nosmt" }));
    await act(async () => held.fail(refused("kernel_argument_value_unwritable", "nosmt")));
    const line = screen.getByTestId("kernel-argument-failure-nosmt");
    expect(
      within(line).getByText(
        `Could not exclude nosmt: ${catalogSentence({ kind: "kernel_argument_value_unwritable" })}`,
      ),
    ).toBeInTheDocument();
    expect(line.getAttribute("aria-live")).toBe("polite");
    // The switch is enabled again for a retry.
    expect(screen.getByRole("checkbox", { name: "Include nosmt" })).toBeEnabled();
  });

  it("shows a refused edit in the editor, with the name filled in", async () => {
    const held = hold();
    render(<MainContent {...baseProps()} />);
    await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" });
    await userEvent.clear(field);
    await userEvent.type(field, "nosmt{Enter}");
    await act(async () =>
      held.fail(refused("kernel_argument_names_differ", "hugepages", { name: "hugepages" })),
    );
    expect(field.getAttribute("aria-invalid")).toBe("true");
    const described = document.getElementById(field.getAttribute("aria-describedby") ?? "");
    expect(
      within(described!).getByText(
        "Type only hugepages, once or more, as a kernel command line writes it.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("kernel-argument-failure-hugepages")?.textContent).toBe("");
  });

  it("drops kept failures after an undo, a redo or a reset", async () => {
    for (const step of ["history", "reset"] as const) {
      const held = hold();
      const props = baseProps();
      const { rerender, unmount } = render(<MainContent {...props} />);
      await userEvent.click(screen.getByRole("checkbox", { name: "Include nosmt" }));
      await act(async () => held.fail(new Error("connection reset")));
      expect(screen.getByTestId("kernel-argument-failure-nosmt").textContent).not.toBe("");
      rerender(
        <MainContent
          {...props}
          {...(step === "history" ? { historyChange: { users: [] } } : { resetCounter: 1 })}
        />,
      );
      expect(screen.getByTestId("kernel-argument-failure-nosmt").textContent).toBe("");
      unmount();
    }
  });

  it("sends one request for two quick toggles, and re-enables after a failure", async () => {
    const held = hold();
    render(<MainContent {...baseProps()} />);
    const toggle = screen.getByRole("checkbox", { name: "Include nosmt" });
    await act(async () => {
      toggle.click();
      toggle.click();
    });
    expect(client.applyOp).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("checkbox", { name: "Include nosmt" })).toBeDisabled();
    await act(async () => held.fail(new Error("connection reset")));
    expect(screen.getByRole("checkbox", { name: "Include nosmt" })).toBeEnabled();
  });

  describe("an edit or discard answered while the operator is away", () => {
    const NAMES_DIFFER = "Type only hugepages, once or more, as a kernel command line writes it.";
    const DISCARD_REFUSED = catalogSentence({
      kind: "kernel_argument_discard_unwritable",
      name: "hugepages",
      value: "hugepages=4 hugepages=1500",
    });
    const flows = [
      {
        kind: "edit",
        draft: "nosmt",
        refusal: () => refused("kernel_argument_names_differ", "hugepages", { name: "hugepages" }),
        sentence: NAMES_DIFFER,
        start: async () => {
          await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
          const field = screen.getByRole("textbox", { name: "New hugepages value" });
          await userEvent.clear(field);
          await userEvent.type(field, "nosmt{Enter}");
        },
      },
      {
        kind: "discard",
        // A refused discard leaves the typed value selected and in the field.
        draft: "hugepages=8 hugepages=1500",
        refusal: () =>
          refused("kernel_argument_discard_unwritable", "hugepages", {
            name: "hugepages",
            value: "hugepages=4 hugepages=1500",
          }),
        sentence: DISCARD_REFUSED,
        start: async () => {
          await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
          await userEvent.click(
            screen.getByRole("button", { name: "Discard typed hugepages value" }),
          );
        },
      },
    ] as const;

    const field = () =>
      screen.getByRole("textbox", { name: "New hugepages value" }) as HTMLInputElement;
    const described = () =>
      document.getElementById(field().getAttribute("aria-describedby") ?? "")!;

    for (const flow of flows) {
      it(`shows a refused ${flow.kind} that landed while away, the editor open on its draft`, async () => {
        const held = hold();
        const props = baseProps();
        const { rerender } = render(<MainContent {...props} />);
        await flow.start();
        rerender(<MainContent {...props} activeSection="containers" />);
        await act(async () => held.fail(flow.refusal()));
        rerender(<MainContent {...props} />);

        expect(field().value).toBe(flow.draft);
        expect(field()).toBeEnabled();
        expect(field().getAttribute("aria-invalid")).toBe("true");
        expect(within(described()).getByText(flow.sentence)).toBeInTheDocument();
      });

      it(`${flow.kind}: keeps the request in flight open on return, then announces its refusal`, async () => {
        const held = hold();
        const props = baseProps();
        const { rerender } = render(<MainContent {...props} />);
        await flow.start();
        rerender(<MainContent {...props} activeSection="containers" />);
        rerender(<MainContent {...props} />);

        // The editor is open on the draft that was sent, disabled until the
        // answer, and its live region is already in the page.
        expect(field().value).toBe(flow.draft);
        expect(field()).toBeDisabled();
        const region = described();
        expect(region.getAttribute("aria-live")).toBe("polite");
        expect(region.textContent).toBe("");

        await act(async () => held.fail(flow.refusal()));
        expect(field()).toBeEnabled();
        expect(field().value).toBe(flow.draft);
        expect(field().getAttribute("aria-invalid")).toBe("true");
        expect(described()).toBe(region);
        expect(within(region).getByText(flow.sentence)).toBeInTheDocument();
      });
    }

    it("closes for good once the operator cancels a kept refusal", async () => {
      const held = hold();
      const props = baseProps();
      const { rerender } = render(<MainContent {...props} />);
      await flows[0].start();
      rerender(<MainContent {...props} activeSection="containers" />);
      await act(async () => held.fail(flows[0].refusal()));
      rerender(<MainContent {...props} />);
      await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
      rerender(<MainContent {...props} activeSection="containers" />);
      rerender(<MainContent {...props} />);
      expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull();
      expect(screen.getByRole("button", { name: "Edit hugepages value" })).toBeEnabled();
    });

    it("closes once an edit still in flight on return is applied", async () => {
      const held = hold();
      const props = baseProps();
      const { rerender } = render(<MainContent {...props} />);
      await flows[0].start();
      rerender(<MainContent {...props} activeSection="containers" />);
      rerender(<MainContent {...props} />);
      expect(field()).toBeDisabled();
      await act(async () => held.succeed(hugepagesEdited()));
      expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull();
      expect(screen.getByRole("button", { name: "Edit hugepages value" })).toBeEnabled();
    });

    it("comes back closed after an applied edit", async () => {
      const held = hold();
      const props = baseProps();
      const { rerender } = render(<MainContent {...props} />);
      await flows[0].start();
      rerender(<MainContent {...props} activeSection="containers" />);
      await act(async () => held.succeed(hugepagesEdited()));
      rerender(<MainContent {...props} />);
      expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull();
    });
  });

  it("keeps the guard across a section switch while a request is in flight", async () => {
    const held = hold();
    const props = baseProps();
    const { rerender } = render(<MainContent {...props} />);
    await userEvent.click(screen.getByRole("checkbox", { name: "Include nosmt" }));
    rerender(<MainContent {...props} activeSection="containers" />);
    rerender(<MainContent {...props} />);
    expect(screen.getByRole("checkbox", { name: "Include nosmt" })).toBeDisabled();
    await act(async () => held.succeed(nosmtExcluded()));
    expect(screen.getByRole("checkbox", { name: "Include nosmt" })).toBeEnabled();
  });
});
