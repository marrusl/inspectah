import { decidedRow, lockedRow } from "../../test-utils/recordedRows";
import { render, screen, fireEvent, within } from "@testing-library/react";
import { describe, it, expect, vi } from "vitest";
import { ExcludedZone } from "../ExcludedZone";
import { findPackageRow } from "../packageRow";
import { rpmUploadKey } from "../../hooks/useRpmUpload";

const NGINX = { name: "nginx", arch: "x86_64" };

describe("ExcludedZone", () => {
  it("renders nothing when never toggled", () => {
    const { container } = render(
      <ExcludedZone mode="single" packages={[]} hasEverToggled={false} onToggle={vi.fn()} />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("shows empty state with header and message after toggle and re-enable", () => {
    render(
      <ExcludedZone mode="single" packages={[]} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    expect(
      screen.getByText(/from excluded repos · 0 packages/i),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/no packages from excluded repos/i),
    ).toBeInTheDocument();
  });

  it("shows excluded packages with strikethrough", () => {
    const pkgs = [
      { name: "nginx", repo: "epel", ...decidedRow(false) },
      { name: "jq", repo: "epel", ...decidedRow(false) },
    ];
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    expect(screen.getByText("nginx")).toBeInTheDocument();
    expect(screen.getByText("jq")).toBeInTheDocument();
    expect(screen.getByText("nginx")).toHaveStyle({
      textDecoration: "line-through",
    });
    expect(
      screen.getByText(/from excluded repos · 2 packages/i),
    ).toBeInTheDocument();
  });

  it("renders a checkbox per package reflecting its own include state", () => {
    const pkgs = [
      { name: "nginx", repo: "epel", ...decidedRow(false) },
      { name: "jq", repo: "epel", ...decidedRow(true) },
    ];
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    expect(
      screen.getByRole("checkbox", { name: "nginx" }),
    ).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: "jq" })).toBeChecked();
  });

  it("drops the strikethrough for an individually re-included package", () => {
    const pkgs = [{ name: "jq", repo: "epel", ...decidedRow(true) }];
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    expect(screen.getByText("jq")).toHaveStyle({ textDecoration: "none" });
  });

  it("calls onToggle with the package name and the include when its checkbox is clicked", () => {
    const onToggle = vi.fn();
    const pkgs = [{ name: "nginx", repo: "epel", ...decidedRow(false) }];
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={onToggle} />,
    );
    fireEvent.click(screen.getByRole("checkbox", { name: "nginx" }));
    expect(onToggle).toHaveBeenCalledWith("nginx", true, false, undefined);
  });

  it("clicking the package name toggles the checkbox via the <label> association", () => {
    const onToggle = vi.fn();
    const pkgs = [{ name: "nginx", repo: "epel", ...decidedRow(false) }];
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={onToggle} />,
    );
    fireEvent.click(screen.getByText("nginx"));
    expect(onToggle).toHaveBeenCalledWith("nginx", true, false, undefined);
  });

  it("replaces the checkbox with an Upload RPM button when the package needs an upload", () => {
    const pkgs = [{ name: "nginx", identity: NGINX, repo: "epel", ...decidedRow(false) }];
    render(
      <ExcludedZone
        mode="single"
        packages={pkgs}
        hasEverToggled={true}
        onToggle={vi.fn()}
        rpmRowStates={{ [rpmUploadKey(NGINX)]: "needs_upload" }}
      />,
    );
    expect(
      screen.queryByRole("checkbox", { name: "nginx" }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Upload RPM for nginx" }),
    ).toBeInTheDocument();
  });

  it.each([
    ["needs_upload", "RPM needed"],
    ["uploaded_included", "RPM provided"],
    ["cached_included", "RPM from host cache"],
  ] as const)("says where a single host's RPM comes from: %s", (state, label) => {
    render(
      <ExcludedZone
        mode="single"
        packages={[{ name: "nginx", identity: NGINX, repo: "epel", ...decidedRow(true) }]}
        hasEverToggled={true}
        onToggle={vi.fn()}
        rpmRowStates={{ [rpmUploadKey(NGINX)]: state }}
      />,
    );
    expect(
      within(screen.getByTestId("excluded-package-row-nginx")).getByText(label),
    ).toBeVisible();
  });

  it("calls onUploadClick with the package's name and arch when the Upload RPM button is clicked", () => {
    const onUploadClick = vi.fn();
    const pkgs = [{ name: "nginx", identity: NGINX, repo: "epel", ...decidedRow(false) }];
    render(
      <ExcludedZone
        mode="single"
        packages={pkgs}
        hasEverToggled={true}
        onToggle={vi.fn()}
        rpmRowStates={{ [rpmUploadKey(NGINX)]: "needs_upload" }}
        onUploadClick={onUploadClick}
      />,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "Upload RPM for nginx" }),
    );
    expect(onUploadClick).toHaveBeenCalledWith(
      NGINX,
      screen.getByRole("button", { name: "Upload RPM for nginx" }),
    );
  });

  it("clicking the package name does not activate the Upload RPM button", () => {
    const onUploadClick = vi.fn();
    const pkgs = [{ name: "nginx", identity: NGINX, repo: "epel", ...decidedRow(false) }];
    render(
      <ExcludedZone
        mode="single"
        packages={pkgs}
        hasEverToggled={true}
        onToggle={vi.fn()}
        rpmRowStates={{ [rpmUploadKey(NGINX)]: "needs_upload" }}
        onUploadClick={onUploadClick}
      />,
    );
    fireEvent.click(screen.getByText("nginx"));
    expect(onUploadClick).not.toHaveBeenCalled();
  });

  it("excluded count header has aria-live for dynamic announcements", () => {
    const pkgs = [{ name: "nginx", repo: "epel", ...decidedRow(false) }];
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    const header = screen.getByText(/from excluded repos · 1 package\b/i);
    expect(header).toHaveAttribute("aria-live", "polite");
  });

  it("singular count reads '1 package', not '1 packages'", () => {
    const pkgs = [{ name: "nginx", repo: "epel", ...decidedRow(false) }];
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    expect(
      screen.getByText(/from excluded repos · 1 package$/i),
    ).toBeInTheDocument();
  });

  it("collapses when 50+ packages with expander", () => {
    const pkgs = Array.from({ length: 55 }, (_, i) => ({
      name: `pkg-${i}`,
      repo: "epel",
      ...decidedRow(false),
    }));
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    expect(screen.getByText(/show 55 excluded/i)).toBeInTheDocument();
  });

  it("expander button has aria-controls pointing to content region", () => {
    const pkgs = Array.from({ length: 55 }, (_, i) => ({
      name: `pkg-${i}`,
      repo: "epel",
      ...decidedRow(false),
    }));
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    const expander = screen.getByRole("button", { name: /show 55 excluded/i });
    expect(expander).toHaveAttribute("aria-expanded", "false");
    expect(expander).toHaveAttribute("aria-controls", "excluded-zone-content");
  });

  it("content region is visible after expanding", () => {
    const pkgs = Array.from({ length: 55 }, (_, i) => ({
      name: `pkg-${i}`,
      repo: "epel",
      ...decidedRow(false),
    }));
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    const contentRegion = document.getElementById("excluded-zone-content");
    expect(contentRegion).toBeInTheDocument();
    expect(contentRegion).toHaveAttribute("hidden");

    fireEvent.click(screen.getByRole("button", { name: /show 55 excluded/i }));

    expect(contentRegion).not.toHaveAttribute("hidden");
    expect(screen.getByText("pkg-0")).toBeInTheDocument();
  });

  it("expander stays mounted after expand with aria-expanded='true'", () => {
    const pkgs = Array.from({ length: 55 }, (_, i) => ({
      name: `pkg-${i}`,
      repo: "epel",
      ...decidedRow(false),
    }));
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );

    fireEvent.click(screen.getByRole("button", { name: /show 55 excluded/i }));

    const expander = screen.getByRole("button", {
      name: /hide 55 excluded/i,
    });
    expect(expander).toBeInTheDocument();
    expect(expander).toHaveAttribute("aria-expanded", "true");
    expect(expander).toHaveAttribute("aria-controls", "excluded-zone-content");
  });

  it("focus remains on expander after toggling", () => {
    const pkgs = Array.from({ length: 55 }, (_, i) => ({
      name: `pkg-${i}`,
      repo: "epel",
      ...decidedRow(false),
    }));
    render(
      <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
    );

    const expandBtn = screen.getByRole("button", { name: /show 55 excluded/i });
    expandBtn.focus();
    fireEvent.click(expandBtn);

    // After expand, the button is still mounted (now "Hide") and retains focus
    const collapseBtn = screen.getByRole("button", {
      name: /hide 55 excluded/i,
    });
    expect(collapseBtn).toHaveFocus();
  });

  it("empty state renders excluded-zone testid for spatial consistency", () => {
    render(
      <ExcludedZone mode="single" packages={[]} hasEverToggled={true} onToggle={vi.fn()} />,
    );
    expect(screen.getByTestId("excluded-zone")).toBeInTheDocument();
  });

  // What a search hit focuses in a row with no checkbox (`findPackageRow`).
  it("offers a revealed row's Upload button on a single host", () => {
    render(
      <ExcludedZone
        mode="single"
        packages={[
          { name: "nginx.x86_64", identity: NGINX, repo: "epel", ...decidedRow(false) },
        ]}
        hasEverToggled={true}
        onToggle={vi.fn()}
        rpmRowStates={{ [rpmUploadKey(NGINX)]: "needs_upload" }}
      />,
    );
    findPackageRow("nginx.x86_64")!.focusTarget.focus();
    expect(screen.getByRole("button", { name: "Upload RPM for nginx.x86_64" })).toHaveFocus();
    expect(findPackageRow("htop.x86_64")).toBeNull();
  });

  it("offers a revealed fleet row's switch, or the row itself when it is locked", () => {
    const prevalence = {
      count: 1,
      total: 2,
      included_on: 0,
      edited_on: 0,
      explicit_on: 0,
      no_decision: 0,
      reasons: [],
    };
    render(
      <ExcludedZone
        mode="aggregate"
        packages={[
          { name: "nginx.x86_64", identity: NGINX, repo: "epel", prevalence, ...decidedRow(false) },
          { name: "jq.x86_64", repo: "epel", prevalence, ...lockedRow() },
        ]}
        hasEverToggled={true}
        onToggle={vi.fn()}
        rpmRowStates={{ [rpmUploadKey(NGINX)]: "needs_upload" }}
      />,
    );
    findPackageRow("nginx.x86_64")!.focusTarget.focus();
    expect(screen.getByRole("checkbox", { name: "nginx.x86_64" })).toHaveFocus();
    // Not its host counts, which are a button too.
    findPackageRow("jq.x86_64")!.focusTarget.focus();
    expect(screen.getByTestId("excluded-package-row-jq.x86_64")).toHaveFocus();
  });

  describe("two packages whose name and arch join to one string", () => {
    const JOINED = "custom-tool.x86.noarch";
    const A = { name: "custom-tool.x86", arch: "noarch" };
    const B = { name: "custom-tool", arch: "x86.noarch" };
    const pkgs = [
      { name: JOINED, identity: A, repo: "epel", ...decidedRow(false) },
      { name: JOINED, identity: B, repo: "epel", ...decidedRow(false) },
    ];

    it("keys each row by its own package", () => {
      const errors = vi.spyOn(console, "error").mockImplementation(() => {});
      try {
        render(
          <ExcludedZone mode="single" packages={pkgs} hasEverToggled={true} onToggle={vi.fn()} />,
        );
        const duplicateKey = errors.mock.calls.some((args) =>
          args.some((a) => String(a).includes("same key")),
        );
        expect(duplicateKey).toBe(false);
      } finally {
        errors.mockRestore();
      }
    });

    it("toggles and holds each row by its own package", () => {
      const onToggle = vi.fn();
      render(
        <ExcludedZone
          mode="single"
          packages={pkgs}
          hasEverToggled={true}
          onToggle={onToggle}
          pendingKeys={new Set([rpmUploadKey(A)])}
        />,
      );
      const [first, second] = screen.getAllByRole("checkbox", { name: JOINED });
      expect(first).toBeDisabled();
      expect(second).not.toBeDisabled();
      fireEvent.click(second);
      expect(onToggle).toHaveBeenCalledWith(JOINED, true, false, B);
    });
  });
});
