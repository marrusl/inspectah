import { describe, it, expect } from "vitest";
import { render, screen, within } from "@testing-library/react";
import { ItemDetailPane } from "../ItemDetailPane";
import type { AggregateItem, ItemId } from "../../../api/types";

function makeItem(
  overrides: Partial<AggregateItem> & { item_id: ItemId },
): AggregateItem {
  return {
    disposition: { kind: "decided" as const, include: true, edited: false },
    level: "plain" as const,
    advisories: [],
    triage: { bucket: "baseline" as const, reason: "context_item" },
    prevalence: { count: 2, total: 3, included_on: 0, edited_on: 0, no_decision: 0, reasons: [] },
    source_repo: "",
    ...overrides,
  };
}

describe("ItemDetailPane", () => {
  it("renders base fields for a package item", () => {
    const item = makeItem({
      item_id: { kind: "Package", key: { name: "httpd", arch: "x86_64" } },
    });

    render(<ItemDetailPane item={item} />);

    // "Package" appears as both the dt label and the Kind dd value
    const packageTexts = screen.getAllByText("Package");
    expect(packageTexts.length).toBe(2);
    expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();
    expect(screen.getByText("2/3 hosts")).toBeInTheDocument();
  });

  it("lists the row's fleet advisories by their catalog label and sentence", () => {
    const item = makeItem({
      item_id: { kind: "Config", key: { path: "/etc/sysctl.d/99-driftify.conf" } },
      advisories: [
        { key: "tied_winner", winner_hosts_list: ["web1"], winner_hosts: 1, total: 2, tied_count: 1 },
      ],
    });

    render(<ItemDetailPane item={item} />);

    const list = screen.getByTestId("item-detail-advisories");
    expect(within(list).getByText("Advisories")).toBeInTheDocument();
    expect(within(list).getByText("Tied winner")).toBeInTheDocument();
    expect(list).toHaveTextContent(
      "The variant on web1 is selected by rule, tied 1/2 with 1 other variant.",
    );
  });

  it("lists no advisories on a row that has none", () => {
    render(
      <ItemDetailPane
        item={makeItem({ item_id: { kind: "Config", key: { path: "/etc/a.conf" } } })}
      />,
    );
    expect(screen.queryByTestId("item-detail-advisories")).not.toBeInTheDocument();
  });

  it("names a unit item by its unit and shows its kind", () => {
    const item = makeItem({
      item_id: { kind: "Unit", key: { unit: "httpd.service" } },
    });

    render(<ItemDetailPane item={item} />);

    expect(screen.getByText("httpd.service")).toBeInTheDocument();
    expect(screen.getByText("Unit")).toBeInTheDocument();
  });

  it("renders base fields for a path item", () => {
    const item = makeItem({
      item_id: {
        kind: "UnmanagedFile",
        key: { path: "/opt/app/server" },
      },
    });

    render(<ItemDetailPane item={item} />);

    expect(screen.getByText("Path")).toBeInTheDocument();
    expect(screen.getByText("/opt/app/server")).toBeInTheDocument();
  });

  describe("language_packages section", () => {
    const langItem = makeItem({
      item_id: {
        kind: "LanguageEnv",
        key: { ecosystem: "pip", path: "/opt/app/venv" },
      },
      section_metadata: {
        kind: "language_env" as const,
        ecosystem: "pip",
        confidence: "high",
        package_count: 2,
        manifest_basis: "requirements.txt",
        packages: [
          { name: "flask", detected_version: "2.3.3", pinned: false },
          { name: "requests", detected_version: "2.31.0", pinned: false },
        ],
      },
    });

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

    it("omits manifest basis when null", () => {
      const item = makeItem({
        item_id: {
          kind: "LanguageEnv",
          key: { ecosystem: "pip", path: "/opt/app/venv" },
        },
        section_metadata: {
          kind: "language_env" as const,
          ecosystem: "pip",
          confidence: "medium",
          package_count: 0,
          manifest_basis: null,
          packages: [],
        },
      });

      render(<ItemDetailPane item={item} sectionId="language_packages" />);

      expect(screen.queryByTestId("detail-manifest-basis")).not.toBeInTheDocument();
    });

    it("does not render package table without sectionId", () => {
      render(<ItemDetailPane item={langItem} />);

      expect(screen.queryByTestId("detail-package-table")).not.toBeInTheDocument();
    });
  });

  describe("unmanaged_files section", () => {
    const unmanagedItem = makeItem({
      item_id: {
        kind: "UnmanagedFile",
        key: { path: "/opt/app/server" },
      },
      section_metadata: {
        kind: "unmanaged_file" as const,
        file_type: "elf_binary",
        size: 1048576,
        under_var: false,
        provenance: {
          last_modified: 1700000000,
          uid: 1000,
          gid: 1000,
          permissions: "rwxr-xr-x",
          writable_mount: true,
          mutability: false,
          service_working_dir: true,
        },
      },
    });

    it("renders provenance signals in detail pane", () => {
      render(
        <ItemDetailPane item={unmanagedItem} sectionId="unmanaged_files" />,
      );

      const prov = screen.getByTestId("detail-provenance");
      expect(prov).toBeInTheDocument();

      // Check key provenance fields
      expect(within(prov).getByText("Permissions")).toBeInTheDocument();
      expect(within(prov).getByText("rwxr-xr-x")).toBeInTheDocument();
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
      const varItem = makeItem({
        item_id: {
          kind: "UnmanagedFile",
          key: { path: "/var/lib/splunk/data" },
        },
        section_metadata: {
          kind: "unmanaged_file" as const,
          file_type: "elf_binary",
          size: 52000000,
          under_var: true,
          provenance: {
            last_modified: 1700000000,
            uid: 1001,
            gid: 1001,
            permissions: "0755",
            writable_mount: true,
            mutability: true,
            service_working_dir: false,
          },
        },
      });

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
