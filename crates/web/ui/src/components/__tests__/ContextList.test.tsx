import { describe, it, expect } from "vitest";
import { render, screen } from "@testing-library/react";
import { ContextList } from "../ContextList";
import type { ReferenceSection } from "../../api/types";
import { recordedSections } from "../../__tests__/fixtures/recorded";
import { SECTION_EMPTY_STATES } from "../../catalog/sectionText";

describe("ContextList", () => {
  const mockSection: ReferenceSection = {
    id: "units",
    display_name: "Services",
    items: [
      {
        id: "svc-1",
        title: "httpd.service",
        subtitle: "Apache HTTP Server",
        detail: "Loaded: loaded\nActive: active (running)",
        searchable_text: "httpd apache",
      },
      {
        id: "svc-2",
        title: "sshd.service",
        subtitle: "OpenSSH Server",
        detail: null,
        searchable_text: "sshd ssh",
      },
    ],
  };

  it("renders section items as DataList", () => {
    render(<ContextList section={mockSection} />);
    expect(screen.getByText("httpd.service")).toBeInTheDocument();
    expect(screen.getByText("sshd.service")).toBeInTheDocument();
  });

  it("renders DataList without selection capability", () => {
    const { container } = render(<ContextList section={mockSection} />);
    // DataList should not have selectable items
    const checkboxes = container.querySelectorAll('input[type="checkbox"]');
    expect(checkboxes).toHaveLength(0);
  });

  it("applies muted left border styling", () => {
    const { container } = render(<ContextList section={mockSection} />);
    const dataList = container.querySelector('[role="list"]');
    expect(dataList).toHaveStyle({
      borderLeft: expect.stringContaining(
        "var(--pf-t--global--border--color--default)",
      ),
    });
  });

  it("renders EmptyState when section has no items", () => {
    const emptySection: ReferenceSection = {
      id: "units",
      display_name: "Services",
      items: [],
    };
    render(<ContextList section={emptySection} />);
    expect(
      screen.getByText(/No Services data in this snapshot/i),
    ).toBeInTheDocument();
  });

  it("shows correct empty state message for each section", () => {
    const sections = [
      { id: "containers", display_name: "Containers" },
      { id: "users_groups", display_name: "Users & Groups" },
      { id: "network", display_name: "Network" },
    ];

    sections.forEach((section) => {
      const emptySection: ReferenceSection = { ...section, items: [] };
      const { unmount } = render(<ContextList section={emptySection} />);
      expect(
        screen.getByText(new RegExp(`No ${section.display_name} data`, "i")),
      ).toBeInTheDocument();
      unmount();
    });
  });

  it("renders all items in order", () => {
    render(<ContextList section={mockSection} />);
    const items = screen.getAllByRole("listitem");
    expect(items).toHaveLength(2);
  });

  it("renders subsections after main items", () => {
    const section: ReferenceSection = {
      id: "units",
      display_name: "Services",
      items: [
        {
          id: "firewalld.service",
          title: "firewalld.service",
          subtitle: "enabled (diverges from preset: disable)",
          detail: null,
          searchable_text: "firewalld",
        },
      ],
      subsections: [
        {
          id: "service_advisories",
          display_name: "Service Advisories",
          items: [
            {
              id: "custom-app.service",
              title: "custom-app.service",
              subtitle: "package 'custom-app': package unreachable",
              detail: null,
              searchable_text:
                "custom-app.service advisory custom-app package unreachable",
            },
          ],
        },
      ],
    };

    render(<ContextList section={section} />);

    expect(screen.getByText("firewalld.service")).toBeInTheDocument();
    expect(screen.getByText("Service Advisories")).toBeInTheDocument();
    expect(screen.getByText("custom-app.service")).toBeInTheDocument();
  });

  it("does not show empty state when only subsections exist", () => {
    const section: ReferenceSection = {
      id: "units",
      display_name: "Services",
      items: [],
      subsections: [
        {
          id: "service_warnings",
          display_name: "Service Warnings",
          items: [
            {
              id: "linked.service",
              title: "linked.service",
              subtitle: "linked (warning)",
              detail:
                "unit linked.service has state 'linked' - linked unit requires manual handling",
              searchable_text: "linked warning",
            },
          ],
        },
      ],
    };

    render(<ContextList section={section} />);

    expect(
      screen.queryByText(/No Services data in this snapshot/i),
    ).not.toBeInTheDocument();
    expect(screen.getByText("Service Warnings")).toBeInTheDocument();
    expect(screen.getByText("linked.service")).toBeInTheDocument();
  });

  it("renders subsection labels as h3 inside a section with aria-labelledby", () => {
    const section: ReferenceSection = {
      id: "network",
      display_name: "Network",
      items: [],
      subsections: [
        {
          id: "connections",
          display_name: "Connections",
          items: [
            {
              id: "eth0",
              title: "eth0",
              subtitle: null,
              detail: null,
              searchable_text: "eth0",
            },
          ],
        },
      ],
    };
    render(<ContextList section={section} />);
    const heading = screen.getByRole("heading", {
      level: 3,
      name: "Connections",
    });
    expect(heading).toBeInTheDocument();
    const sectionEl = heading.closest("section");
    expect(sectionEl).toHaveAttribute(
      "aria-labelledby",
      "subsection-connections",
    );
    expect(heading).toHaveAttribute("id", "subsection-connections");
  });

  it("subsection region contains its list items", () => {
    const section: ReferenceSection = {
      id: "network",
      display_name: "Network",
      items: [],
      subsections: [
        {
          id: "connections",
          display_name: "Connections",
          items: [
            {
              id: "eth0",
              title: "eth0",
              subtitle: null,
              detail: null,
              searchable_text: "eth0",
            },
          ],
        },
      ],
    };
    render(<ContextList section={section} />);
    const region = screen.getByRole("list", {
      name: "Connections context items",
    });
    expect(region).toBeInTheDocument();
  });
  // The Mount points section as the real router sends it (`mounts`,
  // recorded by `system_tuning_fixtures_test.rs`): four groups, LVM empty.
  const mounts = () => recordedSections("mounts").find((s) => s.id === "storage")!;

  it("renders a sent empty group as its heading and a line, with no list", () => {
    render(<ContextList section={mounts()} />);
    const lvm = screen.getByRole("heading", { level: 3, name: "LVM volumes" });
    const region = lvm.closest("section")!;
    expect(region).toHaveTextContent("No entries recorded in this snapshot.");
    expect(region.querySelector('[role="list"]')).toBeNull();
  });

  it("takes group names from the catalog, in the server's order", () => {
    render(<ContextList section={mounts()} />);
    expect(
      screen.getAllByRole("heading", { level: 3 }).map((h) => h.textContent),
    ).toEqual([
      "fstab entries",
      "Mounted at scan time",
      "LVM volumes",
      "Mount credentials",
    ]);
    expect(
      screen.getByRole("list", { name: "fstab entries context items" }),
    ).toBeInTheDocument();
  });

  it("counts rows, not groups, to decide whether the section is empty", () => {
    const section: ReferenceSection = {
      id: "storage",
      display_name: "Storage",
      items: [],
      subsections: [
        { id: "fstab", items: [] },
        { id: "mounted", items: [] },
        { id: "lvm", items: [] },
      ],
      empty_reason: "zero_drift",
    };
    render(
      <ContextList section={section} emptyStates={SECTION_EMPTY_STATES.storage} />,
    );
    expect(screen.getByText("No mounts recorded")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { level: 3, name: "fstab entries" })).toBeNull();
  });

  it("shows the section's own empty text for each empty reason", () => {
    for (const [reason, text] of [
      ["zero_drift", SECTION_EMPTY_STATES.storage.zero_drift!],
      ["data_unavailable", SECTION_EMPTY_STATES.storage.data_unavailable!],
    ] as const) {
      const { unmount } = render(
        <ContextList
          section={{ id: "storage", display_name: "Storage", items: [], empty_reason: reason }}
          emptyStates={SECTION_EMPTY_STATES.storage}
        />,
      );
      expect(screen.getByText(text.title)).toBeInTheDocument();
      expect(screen.getByText(text.body)).toBeInTheDocument();
      unmount();
    }
  });

  it("falls back to the generic empty text under the resolved name", () => {
    render(
      <ContextList
        section={{ id: "storage", items: [], empty_reason: "other" }}
        emptyStates={SECTION_EMPTY_STATES.storage}
      />,
    );
    expect(
      screen.getByText("No Mount points data in this snapshot"),
    ).toBeInTheDocument();
  });
});
