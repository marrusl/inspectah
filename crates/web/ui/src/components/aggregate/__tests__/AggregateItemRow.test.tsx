import { describe, it, expect, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {
  AggregateItemRow,
  formatFileType,
  formatSize,
  itemDisplayName,
} from "../AggregateItemRow";
import type { AggregateItem } from "../../../api/types";
import {
  aggregate3View,
  fleetRowsView,
  kernelArgumentsView,
  recordedRow,
  reposView,
  rowsOf,
  softwareView,
} from "./recordedRows";

/** The recorded `aggregate-3` row for `/etc/sysconfig/network`: included, on every host. */
const network = () => recordedRow(aggregate3View, "config", "/etc/sysconfig/network");
/** The recorded `aggregate-3` row for `/etc/chrony.conf`: two versions. */
const chrony = () => recordedRow(aggregate3View, "config", "/etc/chrony.conf");
/** The recorded `aggregate-3` row for `httpd`: on two hosts of three, excluded. */
const httpd = () => recordedRow(aggregate3View, "packages", "httpd");

function renderRow(item: AggregateItem, extra: Partial<Parameters<typeof AggregateItemRow>[0]> = {}) {
  const onToggle = vi.fn();
  const onExpandVariant = vi.fn();
  render(
    <AggregateItemRow
      item={item}
      onToggle={onToggle}
      onExpandVariant={onExpandVariant}
      {...extra}
    />,
  );
  return { onToggle, onExpandVariant };
}

describe("AggregateItemRow", () => {
  it("names a recorded package row by name and arch", () => {
    renderRow(httpd());
    expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();
  });

  it("names a recorded Configuration row by its path", () => {
    renderRow(network());
    expect(screen.getByText("/etc/sysconfig/network")).toBeInTheDocument();
  });

  it("shows the server's host counts: on 20/20, included on 15, 3 by an edit", () => {
    // The recorded twenty-host fleet: jq on every host, a leaf on fifteen,
    // three of those included by an edit.
    renderRow(recordedRow(fleetRowsView, "packages", "jq"));
    expect(screen.getByTestId("disposition-fleet")).toHaveTextContent(
      "on 20/20, included on 15, 3 by an edit",
    );
  });

  it("shows the excluded row's reason from the catalog beside its switch", () => {
    renderRow(httpd());
    const row = screen.getByTestId("aggregate-item-row");
    expect(within(row).getByTestId("disposition-reason-label")).toHaveTextContent(
      "Not on every host",
    );
    expect(within(row).getByRole("checkbox", { name: "httpd.x86_64" })).not.toBeChecked();
  });

  it("switches the counts' display without opening or toggling the row", async () => {
    const { onToggle, onExpandVariant } = renderRow(network());
    await userEvent.click(screen.getByTestId("disposition-fleet"));
    expect(onToggle).not.toHaveBeenCalled();
    expect(onExpandVariant).not.toHaveBeenCalled();
  });

  it("renders the variant count of a recorded row with two versions", () => {
    renderRow(chrony());
    expect(screen.getByText("2 versions")).toBeInTheDocument();
  });

  it("does not render a variant indicator on a row with one version", () => {
    renderRow(network());
    expect(screen.queryByText(/versions/)).not.toBeInTheDocument();
  });

  it("renders a switch by the disposition alone, in a section the old flag called non-decision", () => {
    // Non-RPM Software was a reference section; its recorded rows are decided.
    const venv = recordedRow(softwareView, "non_rpm_software", "/opt/app/venv");
    expect(venv.disposition.kind).toBe("decided");
    renderRow(venv, { sectionId: "non_rpm_software" });
    expect(screen.getByRole("checkbox", { name: "/opt/app/venv" })).toBeChecked();
  });

  it("renders no switch on an informational row", () => {
    // The recorded drop-in file the units section decides.
    const dropIn = recordedRow(
      fleetRowsView,
      "config",
      "/etc/systemd/system/httpd.service.d/override.conf",
    );
    expect(dropIn.disposition.kind).toBe("informational");
    renderRow(dropIn);
    expect(screen.queryByRole("checkbox")).toBeNull();
    expect(screen.getByTestId("disposition-fleet")).toHaveTextContent("on 20/20, included on 0");
  });

  // A fleet quadlet row whose unit the export does not copy says why, as
  // the single-host row does, with the server's text as given. No recorded
  // fleet holds a quadlet, so the case gives a recorded row a quadlet's id.
  describe("a withheld quadlet row", () => {
    const UNDER_LINK =
      "/etc/containers/systemd is a symbolic link to /usr/share/containers/systemd in the base image, and a COPY into it would replace the link; the file is in the build context under base-links/ and is not copied";
    const quadlet = (withheld?: AggregateItem["withheld"]): AggregateItem => ({
      ...network(),
      item_id: { kind: "Quadlet", key: { path: "/etc/containers/systemd/app.container" } },
      withheld,
    });

    it("shows the reason on the row, tied to it", () => {
      renderRow(quadlet({ outcome: "withheld", why: "UnderBaseLink", text: UNDER_LINK }));
      const row = screen.getByTestId("aggregate-item-row");
      const note = within(row).getByTestId("aggregate-item-withheld");
      expect(note.textContent).toBe(UNDER_LINK);
      expect(row.getAttribute("aria-describedby")).toBe(note.id);
    });

    it("shows a refused path's text the same way", () => {
      renderRow(quadlet({ outcome: "refused", rule: "Traversal", text: "path traversal detected" }));
      expect(screen.getByTestId("aggregate-item-withheld").textContent).toBe(
        "path traversal detected",
      );
    });

    it("shows nothing on a row the export copies", () => {
      renderRow(quadlet());
      expect(screen.getByTestId("aggregate-item-row")).not.toHaveAttribute("aria-describedby");
      expect(screen.queryByTestId("aggregate-item-withheld")).not.toBeInTheDocument();
    });
  });

  it("sets data-item-id attribute", () => {
    const item = httpd();
    renderRow(item);
    const row = screen.getByTestId("aggregate-item-row");
    expect(row).toHaveAttribute("data-item-id", JSON.stringify(item.item_id));
  });

  it("sends the include the switch asks for, with no acknowledgement on a plain row", async () => {
    const item = httpd();
    const { onToggle, onExpandVariant } = renderRow(item);
    await userEvent.click(screen.getByRole("checkbox", { name: "httpd.x86_64" }));
    expect(onToggle).toHaveBeenCalledWith(item.item_id, true, false);
    expect(onExpandVariant).not.toHaveBeenCalled();
  });

  it("toggles on Space at the switch without opening the row", async () => {
    const item = network();
    const { onToggle, onExpandVariant } = renderRow(item);
    screen.getByRole("checkbox", { name: "/etc/sysconfig/network" }).focus();
    await userEvent.keyboard(" ");
    expect(onToggle).toHaveBeenCalledWith(item.item_id, false, false);
    expect(onExpandVariant).not.toHaveBeenCalled();
  });

  it("calls onExpandVariant when variant indicator clicked", async () => {
    const item = chrony();
    const { onExpandVariant } = renderRow(item);
    await userEvent.click(screen.getByText("2 versions"));
    expect(onExpandVariant).toHaveBeenCalledWith(item.item_id);
  });

  it("renders no attention badge on a recorded row of any bucket", () => {
    const rows = aggregate3View.sections.flatMap(rowsOf);
    expect(new Set(rows.map((r) => r.triage.bucket))).toEqual(
      new Set(["baseline", "site", "investigate"]),
    );
    for (const item of rows) {
      const { unmount } = render(
        <AggregateItemRow item={item} onToggle={vi.fn()} />,
      );
      expect(screen.queryByTestId("attention-badge")).not.toBeInTheDocument();
      unmount();
    }
  });

  // --- Section-aware metadata rendering ---

  describe("language_packages section metadata", () => {
    // The recorded fleet's pip virtual environment, with a requirements.txt.
    const langItem = recordedRow(softwareView, "language_packages", "/opt/app/venv");

    it("renders ecosystem label for language package items", () => {
      render(
        <AggregateItemRow
          item={langItem}
          onToggle={vi.fn()}
          sectionId="language_packages"
        />,
      );

      expect(screen.getByTestId("section-meta-ecosystem")).toHaveTextContent(
        "pip",
      );
    });

    it("renders green confidence badge for high confidence", () => {
      render(
        <AggregateItemRow
          item={langItem}
          onToggle={vi.fn()}
          sectionId="language_packages"
        />,
      );

      const badge = screen.getByTestId("section-meta-confidence");
      expect(badge).toHaveTextContent("high");
      expect(badge).toHaveClass("aggregate-item-row__confidence--high");
    });

    it("renders orange confidence badge for medium confidence", () => {
      // The recorded npm project, found at medium confidence.
      const medItem = recordedRow(softwareView, "language_packages", "/opt/web");

      render(
        <AggregateItemRow
          item={medItem}
          onToggle={vi.fn()}
          sectionId="language_packages"
        />,
      );

      const badge = screen.getByTestId("section-meta-confidence");
      expect(badge).toHaveTextContent("medium");
      expect(badge).toHaveClass("aggregate-item-row__confidence--medium");
    });

    it("renders package count badge", () => {
      render(
        <AggregateItemRow
          item={langItem}
          onToggle={vi.fn()}
          sectionId="language_packages"
        />,
      );

      expect(screen.getByTestId("section-meta-pkg-count")).toHaveTextContent(
        "2 packages",
      );
    });

    it("renders manifest basis subtitle when present", () => {
      render(
        <AggregateItemRow
          item={langItem}
          onToggle={vi.fn()}
          sectionId="language_packages"
        />,
      );

      expect(
        screen.getByTestId("section-meta-manifest-basis"),
      ).toHaveTextContent("requirements.txt");
    });

    it("omits manifest basis when the server sends none", () => {
      // The recorded npm project has no manifest file.
      const noManifest = recordedRow(softwareView, "language_packages", "/opt/web");

      render(
        <AggregateItemRow
          item={noManifest}
          onToggle={vi.fn()}
          sectionId="language_packages"
        />,
      );

      expect(
        screen.queryByTestId("section-meta-manifest-basis"),
      ).not.toBeInTheDocument();
    });

    it("does not render language metadata when sectionId is not language_packages", () => {
      render(
        <AggregateItemRow
          item={langItem}
          onToggle={vi.fn()}
          sectionId="packages"
        />,
      );

      expect(
        screen.queryByTestId("section-meta-ecosystem"),
      ).not.toBeInTheDocument();
    });
  });

  describe("unmanaged_files section metadata", () => {
    // The recorded fleet's ELF binary under /opt, and its data file the
    // scan marked as under /var.
    const fileItem = recordedRow(softwareView, "unmanaged_files", "/opt/app/server");
    const varItem = recordedRow(softwareView, "unmanaged_files", "/opt/splunk/var/data.db");

    it("renders file type label for unmanaged file items", () => {
      render(
        <AggregateItemRow
          item={fileItem}
          onToggle={vi.fn()}
          sectionId="unmanaged_files"
        />,
      );

      expect(screen.getByTestId("section-meta-file-type")).toHaveTextContent(
        "ELF Binary",
      );
    });

    it("renders size badge", () => {
      render(
        <AggregateItemRow
          item={fileItem}
          onToggle={vi.fn()}
          sectionId="unmanaged_files"
        />,
      );

      expect(screen.getByTestId("section-meta-size")).toHaveTextContent(
        "1.0 MB",
      );
    });

    it("renders /var warning icon when under /var", () => {
      render(
        <AggregateItemRow
          item={varItem}
          onToggle={vi.fn()}
          sectionId="unmanaged_files"
        />,
      );

      expect(
        screen.getByTestId("section-meta-var-warning"),
      ).toBeInTheDocument();
    });

    it("does not render /var warning when not under /var", () => {
      render(
        <AggregateItemRow
          item={fileItem}
          onToggle={vi.fn()}
          sectionId="unmanaged_files"
        />,
      );

      expect(
        screen.queryByTestId("section-meta-var-warning"),
      ).not.toBeInTheDocument();
    });

    it("does not render file metadata when sectionId is not unmanaged_files", () => {
      render(
        <AggregateItemRow
          item={fileItem}
          onToggle={vi.fn()}
          sectionId="packages"
        />,
      );

      expect(
        screen.queryByTestId("section-meta-file-type"),
      ).not.toBeInTheDocument();
    });
  });

  describe("formatFileType", () => {
    it("maps known file types to display names", () => {
      expect(formatFileType("elf_binary")).toBe("ELF Binary");
      expect(formatFileType("shell_script")).toBe("Shell Script");
      expect(formatFileType("data")).toBe("Data");
      expect(formatFileType("text")).toBe("Text");
      expect(formatFileType("symlink")).toBe("Symlink");
      expect(formatFileType("directory")).toBe("Directory");
    });

    it("title-cases unknown file types", () => {
      expect(formatFileType("python_script")).toBe("Python Script");
      expect(formatFileType("custom_type")).toBe("Custom Type");
    });
  });

  describe("keyboard interaction", () => {
    it("Enter expands details", async () => {
      const item = network();
      const { onExpandVariant } = renderRow(item);
      screen.getByTestId("aggregate-item-row").focus();
      await userEvent.keyboard("{Enter}");
      expect(onExpandVariant).toHaveBeenCalledWith(item.item_id);
    });

    it("Space toggles the row and does not open it", async () => {
      const item = network();
      const { onToggle, onExpandVariant } = renderRow(item);
      screen.getByTestId("aggregate-item-row").focus();
      await userEvent.keyboard(" ");
      expect(onToggle).toHaveBeenCalledWith(item.item_id, false, false);
      expect(onExpandVariant).not.toHaveBeenCalled();
    });

    it("Escape closes expanded details", async () => {
      const item = network();
      const { onExpandVariant } = renderRow(item, { isExpanded: true });
      screen.getByTestId("aggregate-item-row").focus();
      await userEvent.keyboard("{Escape}");
      expect(onExpandVariant).toHaveBeenCalledWith(item.item_id);
    });
  });

  describe("formatSize", () => {
    it("formats bytes", () => {
      expect(formatSize(500)).toBe("500 B");
    });

    it("formats kilobytes", () => {
      expect(formatSize(2048)).toBe("2 KB");
    });

    it("formats megabytes", () => {
      expect(formatSize(2400000)).toBe("2.3 MB");
    });

    it("formats gigabytes", () => {
      expect(formatSize(1500000000)).toBe("1.4 GB");
    });
  });

  describe("a row another section decides", () => {
    // The recorded two-host fleet's repo file, which the repo toggle decides.
    const repoFile = () => recordedRow(reposView, "config", "/etc/yum.repos.d/custom.repo");

    it("offers no switch and does not open", async () => {
      const item = repoFile();
      expect(item.shadowed_by).toBe("repositories");
      const { onExpandVariant } = renderRow(item, {
        repoOwners: new Map([["/etc/yum.repos.d/custom.repo", "custom"]]),
        onNavigateToRepo: vi.fn(),
      });
      expect(screen.queryByRole("checkbox")).toBeNull();
      await userEvent.click(screen.getByTestId("aggregate-item-row").firstElementChild!);
      screen.getByTestId("aggregate-item-row").focus();
      await userEvent.keyboard("{Enter}");
      expect(onExpandVariant).not.toHaveBeenCalled();
    });

    it("follows its repo link without opening the row, by mouse or Enter", async () => {
      const onNavigateToRepo = vi.fn();
      const { onExpandVariant } = renderRow(repoFile(), {
        repoOwners: new Map([["/etc/yum.repos.d/custom.repo", "custom"]]),
        onNavigateToRepo,
      });
      const link = screen.getByRole("button", { name: "Go to repo custom" });
      await userEvent.click(link);
      link.focus();
      await userEvent.keyboard("{Enter}");
      expect(onNavigateToRepo).toHaveBeenCalledTimes(2);
      expect(onNavigateToRepo).toHaveBeenCalledWith("custom");
      expect(onExpandVariant).not.toHaveBeenCalled();
    });

    it("names the units section for a drop-in's file, with no repo link", () => {
      // The recorded twenty-host fleet's drop-in for httpd.service.
      const item = recordedRow(
        fleetRowsView,
        "config",
        "/etc/systemd/system/httpd.service.d/override.conf",
      );
      expect(item.shadowed_by).toBe("units");
      renderRow(item, { repoOwners: new Map(), onNavigateToRepo: vi.fn() });
      expect(screen.queryByRole("checkbox")).toBeNull();
      expect(screen.getByTestId("shadow-owner-badge")).toHaveTextContent(
        "Controlled in Systemd units",
      );
      expect(screen.queryByTestId("shadow-owner-link")).toBeNull();
    });
  });
});

describe("a compose file whose version its configuration row decides", () => {
  const compose = (extra: Partial<AggregateItem> = {}): AggregateItem => ({
    ...chrony(),
    item_id: { kind: "Compose", key: { path: "etc/app/compose.yml" } },
    ...extra,
  });

  it("says where the version is chosen and offers no choice", async () => {
    const { onExpandVariant } = renderRow(
      compose({ version_note: { kind: "version_chosen_in_configuration" } }),
    );
    const row = screen.getByTestId("aggregate-item-row");
    expect(row).toHaveAccessibleDescription(
      "Its version is the one chosen in Configuration Files. See its row there.",
    );
    expect(within(row).getByText("2 versions")).toBeInTheDocument();
    expect(within(row).queryByRole("button", { name: /versions of/ })).toBeNull();
    row.focus();
    await userEvent.keyboard("{Enter}");
    expect(onExpandVariant).not.toHaveBeenCalled();
    // Whether the export has the file is still decided here.
    expect(within(row).getByRole("checkbox")).toBeInTheDocument();
  });

  it("keeps the choice with no configuration row", () => {
    renderRow(compose());
    expect(
      screen.getByRole("button", { name: "2 versions of etc/app/compose.yml" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("aggregate-item-version-note")).toBeNull();
  });
});

describe("itemDisplayName", () => {
  it("names a kernel argument row by its argument name", () => {
    expect(itemDisplayName({ kind: "KernelArgument", key: { name: "hugepages" } })).toBe(
      "hugepages",
    );
  });
});

describe("a fleet kernel argument row (kernel argument rows spec § 7, Fleet)", () => {
  const kernelRow = (name: string) => recordedRow(kernelArgumentsView, "system_tuning", name);

  it("is named by its selected value's text, with the typed label when the value was typed", () => {
    renderRow(kernelRow("hugepages"));
    const row = screen.getByTestId("aggregate-item-row");
    expect(within(row).getByText("hugepages=16 hugepages=1500")).toBeInTheDocument();
    expect(within(row).getByText("Typed in refine")).toBeInTheDocument();
    expect(within(row).getByRole("checkbox", { name: "hugepages=16 hugepages=1500" })).toBeChecked();
  });

  it("names a value a host holds without the typed label", () => {
    renderRow(kernelRow("nosmt"));
    const row = screen.getByTestId("aggregate-item-row");
    expect(within(row).getByText("nosmt")).toBeInTheDocument();
    expect(within(row).queryByText("Typed in refine")).toBeNull();
  });

  it("discloses a one-value row's chooser from a named button, with no variant count", async () => {
    const { onExpandVariant } = renderRow(kernelRow("nosmt"));
    const row = screen.getByTestId("aggregate-item-row");
    const disclosure = within(row).getByRole("button", { name: "nosmt value" });
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    expect(disclosure).toHaveTextContent("Value");
    expect(within(row).queryByText(/versions/)).toBeNull();
    await userEvent.click(disclosure);
    expect(onExpandVariant).toHaveBeenCalledTimes(1);
    expect(onExpandVariant).toHaveBeenCalledWith(kernelRow("nosmt").item_id);
  });

  it("marks a one-value row's disclosure expanded while its chooser is open", () => {
    renderRow(kernelRow("nosmt"), { isExpanded: true });
    expect(screen.getByRole("button", { name: "nosmt value" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
  });

  it("keeps the variant count on a row whose hosts hold more than one value", () => {
    renderRow(kernelRow("hugepages"));
    const row = screen.getByTestId("aggregate-item-row");
    expect(within(row).getByRole("button", { name: /3 versions/ })).toBeInTheDocument();
    expect(within(row).queryByRole("button", { name: "hugepages value" })).toBeNull();
  });

  it("shows the reason in place of the switch while its selected value cannot be written", () => {
    renderRow(kernelRow("opt"));
    const row = screen.getByTestId("aggregate-item-row");
    expect(within(row).getByText('opt=a"b')).toBeInTheDocument();
    expect(within(row).queryByRole("checkbox")).toBeNull();
    expect(within(row).getByTestId("disposition-reason-label")).toHaveTextContent(
      "Cannot be written",
    );
  });
});
