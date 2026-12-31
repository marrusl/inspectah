import { decidedRow, recordedFlatpak, recordedQuadlet } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
// Rendered with a real pending guard, as its owner supplies one in the app.
import { ContainerSectionWithGuard as ContainerSection } from "../../test-utils/withPendingGuard";
import type { QuadletDecisionDto, FlatpakDecisionDto } from "../../api/types";
import { emptyView } from "../../test-utils/emptyView";

// Mock the applyOp client
vi.mock("../../api/client", () => ({
  applyOp: vi.fn(),
}));

import { applyOp } from "../../api/client";
const mockApplyOp = vi.mocked(applyOp);

function makeQuadlet(
  overrides: Partial<QuadletDecisionDto> = {},
): QuadletDecisionDto {
  return {
    ...recordedQuadlet(),
    path: "/etc/containers/systemd/myapp.container",
    name: "myapp.container",
    image: "quay.io/org/myapp:latest",
    triage: {
      triage: { mode: "single_host", baseline: null },
      primary_reason: "quadlet_user_deployed",
      annotations: [],
    },
    ...decidedRow(true),
    ...overrides,
  };
}

function makeFlatpak(
  overrides: Partial<FlatpakDecisionDto> = {},
): FlatpakDecisionDto {
  return {
    ...recordedFlatpak(),
    app_id: "org.mozilla.firefox",
    remote: "flathub",
    branch: "stable",
    triage: {
      triage: { mode: "single_host", baseline: null },
      primary_reason: "flatpak_provisioned_on_first_boot",
      annotations: [],
    },
    ...decidedRow(true),
    ...overrides,
  };
}

describe("ContainerSection", () => {
  const onViewUpdate = vi.fn();
  const onMutationError = vi.fn();

  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("renders empty state when no quadlets or flatpaks", () => {
    render(
      <ContainerSection
        quadlets={[]}
        flatpaks={[]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );
    expect(
      screen.getByText(/No quadlet or flatpak items detected/),
    ).toBeInTheDocument();
  });

  it("renders quadlet with lifecycle badge", () => {
    render(
      <ContainerSection
        quadlets={[makeQuadlet()]}
        flatpaks={[]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );
    expect(screen.getByText("myapp.container")).toBeInTheDocument();
    expect(screen.getByText("Quadlet")).toBeInTheDocument();
    expect(screen.getByText("Image content")).toBeInTheDocument();
    expect(screen.getByText("quay.io/org/myapp:latest")).toBeInTheDocument();
  });

  // An included unit the export does not copy (it sits under a base
  // directory link, or its path was refused) says why, with the server's
  // text as given, and its hint no longer says it is image content.
  const UNDER_LINK =
    "/etc/containers/systemd is a symbolic link to /usr/share/containers/systemd in the base image, and a COPY into it would replace the link; the file is in the build context under base-links/ and is not copied";

  it.each([
    ["withheld", { outcome: "withheld", why: "UnderBaseLink", text: UNDER_LINK }],
    ["refused", { outcome: "refused", rule: "Traversal", text: "path traversal detected" }],
  ] as const)("a %s quadlet row shows why it is not copied", (_case, withheld) => {
    render(
      <ContainerSection
        quadlets={[makeQuadlet({ withheld })]}
        flatpaks={[]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );
    const row = screen.getByTestId(
      "quadlet-item-/etc/containers/systemd/myapp.container",
    );
    const note = screen.getByTestId(
      "withheld-quadlet-/etc/containers/systemd/myapp.container",
    );
    expect(note.textContent).toBe(withheld.text);
    expect(row.getAttribute("aria-describedby")).toBe(note.id);
    expect(screen.getByRole("checkbox", { name: "Toggle myapp.container" })).toBeChecked();
    expect(screen.queryByText("Image content")).not.toBeInTheDocument();
    expect(screen.getByText("Not copied")).toBeInTheDocument();
  });

  it("a copied quadlet row has no withheld note", () => {
    render(
      <ContainerSection
        quadlets={[makeQuadlet()]}
        flatpaks={[]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );
    const row = screen.getByTestId(
      "quadlet-item-/etc/containers/systemd/myapp.container",
    );
    expect(row).not.toHaveAttribute("aria-describedby");
    expect(
      screen.queryByTestId("withheld-quadlet-/etc/containers/systemd/myapp.container"),
    ).not.toBeInTheDocument();
    expect(screen.queryByText("Not copied")).not.toBeInTheDocument();
  });

  it("renders flatpak with 'First boot' badge", () => {
    render(
      <ContainerSection
        quadlets={[]}
        flatpaks={[makeFlatpak()]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );
    expect(screen.getByText("org.mozilla.firefox")).toBeInTheDocument();
    expect(screen.getByText("Flatpak")).toBeInTheDocument();
    expect(screen.getByText("First boot")).toBeInTheDocument();
    expect(screen.getByText("flathub/stable")).toBeInTheDocument();
  });

  it("toggle sends correct SetInclude with Quadlet ItemId", async () => {
    const updatedView = emptyView();
    mockApplyOp.mockResolvedValueOnce(updatedView);

    render(
      <ContainerSection
        quadlets={[makeQuadlet({ ...decidedRow(true) })]}
        flatpaks={[]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );

    const checkbox = screen.getByRole("checkbox", {
      name: /Toggle myapp\.container/,
    });
    await userEvent.click(checkbox);

    expect(mockApplyOp).toHaveBeenCalledWith({
      op: "SetInclude",
      target: {
        item_id: {
          kind: "Quadlet",
          key: { path: "/etc/containers/systemd/myapp.container" },
        },
        include: false,
      },
    });
  });

  it("toggle sends correct SetInclude with Flatpak ItemId", async () => {
    const updatedView = emptyView();
    mockApplyOp.mockResolvedValueOnce(updatedView);

    render(
      <ContainerSection
        quadlets={[]}
        flatpaks={[makeFlatpak({ ...decidedRow(true) })]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );

    const checkbox = screen.getByRole("checkbox", {
      name: /Toggle org\.mozilla\.firefox/,
    });
    await userEvent.click(checkbox);

    expect(mockApplyOp).toHaveBeenCalledWith({
      op: "SetInclude",
      target: {
        item_id: {
          kind: "Flatpak",
          key: {
            app_id: "org.mozilla.firefox",
            remote: "flathub",
            branch: "stable",
          },
        },
        include: false,
      },
    });
  });

  it("excluded quadlet shows unchecked state", () => {
    render(
      <ContainerSection
        quadlets={[makeQuadlet({ ...decidedRow(false) })]}
        flatpaks={[]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );

    const checkbox = screen.getByRole("checkbox", {
      name: /Toggle myapp\.container/,
    });
    expect(checkbox).not.toBeChecked();
  });

  it("excluded flatpak shows unchecked state", () => {
    render(
      <ContainerSection
        quadlets={[]}
        flatpaks={[makeFlatpak({ ...decidedRow(false) })]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );

    const checkbox = screen.getByRole("checkbox", {
      name: /Toggle org\.mozilla\.firefox/,
    });
    expect(checkbox).not.toBeChecked();
  });

  it("renders both quadlets and flatpaks together", () => {
    render(
      <ContainerSection
        quadlets={[makeQuadlet()]}
        flatpaks={[makeFlatpak()]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );

    expect(screen.getByText("myapp.container")).toBeInTheDocument();
    expect(screen.getByText("org.mozilla.firefox")).toBeInTheDocument();
    expect(screen.getByText("Quadlet")).toBeInTheDocument();
    expect(screen.getByText("Flatpak")).toBeInTheDocument();
  });

  it("expands quadlet row to show unit file content", async () => {
    const unitContent =
      "[Container]\nImage=quay.io/org/myapp:latest\nPublishPort=8080:80";
    render(
      <ContainerSection
        quadlets={[makeQuadlet({ content: unitContent })]}
        flatpaks={[]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );

    // Content should not be visible initially
    expect(screen.queryByTestId("quadlet-content")).not.toBeInTheDocument();

    // Click the row name to expand (entire row main area is clickable)
    await userEvent.click(screen.getByText("myapp.container"));

    // Content should now be visible in a <pre> block
    const contentBlock = screen.getByTestId("quadlet-content");
    expect(contentBlock).toBeInTheDocument();
    expect(contentBlock.tagName).toBe("PRE");
    expect(contentBlock).toHaveTextContent(
      "[Container] Image=quay.io/org/myapp:latest PublishPort=8080:80",
    );
  });

  it("does not show expand indicator when quadlet has no content", () => {
    render(
      <ContainerSection
        quadlets={[makeQuadlet({ content: null })]}
        flatpaks={[]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );

    // No chevron indicator or cursor:pointer when content is absent
    expect(screen.queryByText(/Unit/)).not.toBeInTheDocument();
    const row = screen.getByRole("row", { name: /myapp\.container/ });
    expect(row).not.toHaveAttribute("aria-expanded");
  });

  it("collapses quadlet content on second click", async () => {
    const unitContent = "[Container]\nImage=test:latest";
    render(
      <ContainerSection
        quadlets={[makeQuadlet({ content: unitContent })]}
        flatpaks={[]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );

    await userEvent.click(screen.getByText("myapp.container"));
    expect(screen.getByTestId("quadlet-content")).toBeInTheDocument();

    // Click row name again to collapse
    await userEvent.click(screen.getByText("myapp.container"));
    expect(screen.queryByTestId("quadlet-content")).not.toBeInTheDocument();
  });

  it("j, k, G and g move between quadlet and flatpak rows", async () => {
    const user = userEvent.setup();
    render(
      <ContainerSection
        quadlets={[
          makeQuadlet(),
          makeQuadlet({
            path: "/etc/containers/systemd/myapp.network",
            name: "myapp.network",
          }),
        ]}
        flatpaks={[makeFlatpak()]}
        onViewUpdate={onViewUpdate}
        onMutationError={onMutationError}
      />,
    );

    const first = screen.getByRole("row", { name: "myapp.container" });
    const second = screen.getByRole("row", { name: "myapp.network" });
    const flatpak = screen.getByRole("row", { name: "org.mozilla.firefox" });

    first.focus();
    await user.keyboard("j");
    expect(second).toHaveFocus();
    await user.keyboard("j");
    expect(flatpak).toHaveFocus();
    await user.keyboard("k");
    expect(second).toHaveFocus();
    await user.keyboard("g");
    expect(first).toHaveFocus();
    await user.keyboard("G");
    expect(flatpak).toHaveFocus();
  });

  it.each(
    ["ctrlKey", "metaKey", "altKey"].flatMap((modifier) =>
      ["myapp.container", "org.mozilla.firefox"].flatMap((name) =>
        [
          { label: "x", key: "x" },
          { label: "Space", key: " " },
        ].map(({ label, key }) => ({ modifier, name, label, key })),
      ),
    ),
  )(
    "$label with $modifier held leaves $name alone",
    ({ modifier, name, key }) => {
      render(
        <ContainerSection
          quadlets={[makeQuadlet()]}
          flatpaks={[makeFlatpak()]}
          onViewUpdate={onViewUpdate}
          onMutationError={onMutationError}
        />,
      );

      const row = screen.getByRole("row", { name });
      row.focus();
      // fireEvent returns false when a handler called preventDefault.
      const notPrevented = fireEvent.keyDown(row, { key, [modifier]: true });
      expect(mockApplyOp).not.toHaveBeenCalled();
      expect(notPrevented).toBe(true);
    },
  );

  it.each(["myapp.container", "org.mozilla.firefox"])(
    "a held Space on %s toggles it once, and never scrolls",
    async (name) => {
      mockApplyOp.mockResolvedValue(emptyView());
      render(
        <ContainerSection
          quadlets={[makeQuadlet()]}
          flatpaks={[makeFlatpak()]}
          onViewUpdate={onViewUpdate}
          onMutationError={onMutationError}
        />,
      );
      const row = screen.getByRole("row", { name });
      expect(fireEvent.keyDown(row, { key: " " })).toBe(false);
      await vi.waitFor(() => expect(onViewUpdate).toHaveBeenCalled());
      expect(fireEvent.keyDown(row, { key: " ", repeat: true })).toBe(false);
      expect(mockApplyOp).toHaveBeenCalledTimes(1);
    },
  );
});
