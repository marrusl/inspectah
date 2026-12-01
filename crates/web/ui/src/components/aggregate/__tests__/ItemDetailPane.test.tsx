import { describe, it, expect } from "vitest";
import { render, screen, within } from "@testing-library/react";
import { ItemDetailPane } from "../ItemDetailPane";
import {
  aggregate3View,
  fleetRowsView,
  recordedRow,
  rowsOf,
  softwareView,
  twoHostView,
} from "./recordedRows";

describe("ItemDetailPane", () => {
  it("renders base fields for a recorded package row", () => {
    const item = recordedRow(aggregate3View, "packages", "httpd");

    render(<ItemDetailPane item={item} />);

    // "Package" appears as both the dt label and the Kind dd value
    const packageTexts = screen.getAllByText("Package");
    expect(packageTexts.length).toBe(2);
    expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();
    expect(screen.getByText("on 2/3, included on 2")).toBeInTheDocument();
  });

  it("shows the server's host counts, edits included", () => {
    // The recorded twenty-host fleet: jq on every host, a leaf on fifteen,
    // three of those included by an edit.
    render(<ItemDetailPane item={recordedRow(fleetRowsView, "packages", "jq")} />);
    expect(screen.getByText("on 20/20, included on 15, 3 by an edit")).toBeInTheDocument();
  });

  it("shows each triage bucket the server sends", () => {
    const shown = new Map<string, string>();
    for (const item of aggregate3View.sections.flatMap(rowsOf)) {
      const { unmount } = render(<ItemDetailPane item={item} />);
      const triage = screen.getByText("Triage").nextElementSibling;
      shown.set(item.triage.bucket, triage?.textContent ?? "");
      unmount();
    }
    expect(Object.fromEntries(shown)).toEqual({
      baseline: "Baseline",
      site: "Site",
      investigate: "Investigate",
    });
  });

  it("lists the row's fleet advisories by their catalog label and sentence", () => {
    // The recorded two-host fleet: each host has its own version of the
    // file, so the selected one ties 1/1.
    const item = recordedRow(twoHostView, "configs", "/etc/sysctl.d/90-x.conf");
    const [tied] = item.advisories;
    expect(tied.key).toBe("tied_winner");
    const winner = (tied.winner_hosts_list as string[])[0];

    render(<ItemDetailPane item={item} />);

    const list = screen.getByTestId("item-detail-advisories");
    expect(within(list).getByText("Advisories")).toBeInTheDocument();
    expect(within(list).getByText("Tied winner")).toBeInTheDocument();
    expect(list).toHaveTextContent(
      `The variant on ${winner} is selected by rule, tied 1/2 with 1 other variant.`,
    );
  });

  it("lists no advisories on a recorded row that has none", () => {
    render(<ItemDetailPane item={recordedRow(aggregate3View, "configs", "/etc/sysconfig/network")} />);
    expect(screen.queryByTestId("item-detail-advisories")).not.toBeInTheDocument();
  });

  it("names a unit item by its unit and shows its kind", () => {
    const item = recordedRow(aggregate3View, "units", "httpd.service");

    render(<ItemDetailPane item={item} />);

    expect(screen.getByText("httpd.service")).toBeInTheDocument();
    expect(screen.getByText("Unit")).toBeInTheDocument();
  });

  it("renders base fields for a recorded path item", () => {
    const item = recordedRow(softwareView, "unmanaged_files", "/opt/app/server");

    render(<ItemDetailPane item={item} />);

    expect(screen.getByText("Path")).toBeInTheDocument();
    expect(screen.getByText("/opt/app/server")).toBeInTheDocument();
    expect(screen.getByText("on 3/3, included on 3")).toBeInTheDocument();
  });

  describe("language_packages section", () => {
    // The recorded fleet's pip virtual environment, with a requirements.txt.
    const langItem = recordedRow(softwareView, "language_packages", "/opt/app/venv");

    it("renders full package list in detail pane", () => {
      render(<ItemDetailPane item={langItem} sectionId="language_packages" />);

      const table = screen.getByTestId("detail-package-table");
      expect(table).toBeInTheDocument();

      // Check header row
      expect(within(table).getByText("Package")).toBeInTheDocument();
      expect(within(table).getByText("Version")).toBeInTheDocument();

      // Check package rows
      expect(within(table).getByText("flask")).toBeInTheDocument();
      expect(within(table).getByText("2.3.3")).toBeInTheDocument();
      expect(within(table).getByText("requests")).toBeInTheDocument();
      expect(within(table).getByText("2.31.0")).toBeInTheDocument();
    });

    it("renders confidence level", () => {
      render(<ItemDetailPane item={langItem} sectionId="language_packages" />);

      const el = screen.getByTestId("detail-confidence");
      expect(el).toHaveTextContent("high");
    });

    it("renders manifest basis", () => {
      render(<ItemDetailPane item={langItem} sectionId="language_packages" />);

      expect(
        screen.getByText("from requirements.txt"),
      ).toBeInTheDocument();
    });

    it("omits manifest basis when the server sends none", () => {
      // The recorded npm project has no manifest file.
      const item = recordedRow(softwareView, "language_packages", "/opt/web");
      expect(item.section_metadata).not.toHaveProperty("manifest_basis");

      render(<ItemDetailPane item={item} sectionId="language_packages" />);

      expect(screen.queryByTestId("detail-manifest-basis")).not.toBeInTheDocument();
    });

    it("does not render package table without sectionId", () => {
      render(<ItemDetailPane item={langItem} />);

      expect(screen.queryByTestId("detail-package-table")).not.toBeInTheDocument();
    });
  });

  describe("unmanaged_files section", () => {
    // The recorded fleet's ELF binary under /opt, owned by uid and gid 1000.
    const unmanagedItem = recordedRow(softwareView, "unmanaged_files", "/opt/app/server");

    it("renders provenance signals in detail pane", () => {
      render(
        <ItemDetailPane item={unmanagedItem} sectionId="unmanaged_files" />,
      );

      const prov = screen.getByTestId("detail-provenance");
      expect(prov).toBeInTheDocument();

      // Check key provenance fields
      expect(within(prov).getByText("Permissions")).toBeInTheDocument();
      expect(within(prov).getByText("0755")).toBeInTheDocument();
      expect(within(prov).getByText("UID")).toBeInTheDocument();
      // UID and GID both have value 1000 — verify both are present
      const thousandTexts = within(prov).getAllByText("1000");
      expect(thousandTexts.length).toBe(2);
    });

    it("renders last modified as human-readable date", () => {
      render(
        <ItemDetailPane item={unmanagedItem} sectionId="unmanaged_files" />,
      );

      const prov = screen.getByTestId("detail-provenance");
      // 1700000000 = 2023-11-14T22:13:20Z
      expect(within(prov).getByText("Last modified")).toBeInTheDocument();
      // Just check the date is rendered (locale-dependent, check year)
      expect(within(prov).getByTestId("detail-last-modified")).toHaveTextContent(
        "2023",
      );
    });

    it("renders writable mount indicator", () => {
      render(
        <ItemDetailPane item={unmanagedItem} sectionId="unmanaged_files" />,
      );

      const prov = screen.getByTestId("detail-provenance");
      expect(within(prov).getByText("Writable mount")).toBeInTheDocument();
      // "Yes" appears for both writable_mount and service_working_dir
      const yesTexts = within(prov).getAllByText("Yes");
      expect(yesTexts.length).toBeGreaterThanOrEqual(1);
    });

    it("renders service working dir indicator", () => {
      render(
        <ItemDetailPane item={unmanagedItem} sectionId="unmanaged_files" />,
      );

      const prov = screen.getByTestId("detail-provenance");
      expect(within(prov).getByText("Service working dir")).toBeInTheDocument();
    });

    it("renders GID field", () => {
      render(
        <ItemDetailPane item={unmanagedItem} sectionId="unmanaged_files" />,
      );

      const prov = screen.getByTestId("detail-provenance");
      expect(within(prov).getByText("GID")).toBeInTheDocument();
    });

    it("renders file type label", () => {
      render(
        <ItemDetailPane item={unmanagedItem} sectionId="unmanaged_files" />,
      );

      const el = screen.getByTestId("detail-file-type");
      expect(el).toHaveTextContent("Elf Binary");
    });

    it("renders human-readable file size", () => {
      render(
        <ItemDetailPane item={unmanagedItem} sectionId="unmanaged_files" />,
      );

      const el = screen.getByTestId("detail-file-size");
      // 1048576 bytes = 1.0 MB
      expect(el).toHaveTextContent("1.0 MB");
    });

    it("shows /var warning when under_var is true", () => {
      // The recorded data file the scan marked as under /var.
      const varItem = recordedRow(softwareView, "unmanaged_files", "/opt/splunk/var/data.db");

      render(
        <ItemDetailPane item={varItem} sectionId="unmanaged_files" />,
      );

      const warning = screen.getByTestId("detail-var-warning");
      expect(warning).toBeInTheDocument();
      expect(warning).toHaveTextContent("/var");
    });

    it("omits /var warning when under_var is false", () => {
      render(
        <ItemDetailPane item={unmanagedItem} sectionId="unmanaged_files" />,
      );

      expect(
        screen.queryByTestId("detail-var-warning"),
      ).not.toBeInTheDocument();
    });

    it("does not render provenance without sectionId", () => {
      render(<ItemDetailPane item={unmanagedItem} />);

      expect(
        screen.queryByTestId("detail-provenance"),
      ).not.toBeInTheDocument();
    });
  });
});
