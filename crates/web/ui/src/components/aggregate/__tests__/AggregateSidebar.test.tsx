import { describe, it, expect, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateSidebar } from "../AggregateSidebar";
import { aggregate3View, softwareView } from "./recordedRows";

// The recorded fleets' sections: Review sections with decided rows, and
// an empty System Tuning section under Reference.
const SECTIONS = [
  ...aggregate3View.sections,
  ...softwareView.sections.filter((s) => s.id !== "system_tuning"),
];

describe("AggregateSidebar", () => {
  it("gives every section entry link semantics and keyboard activation", async () => {
    const onSelect = vi.fn();
    render(
      <AggregateSidebar
        sections={SECTIONS}
        activeSection="packages"
        onSelect={onSelect}
        ackState={{} as never}
      />,
    );
    const nav = screen.getByRole("navigation", { name: "Aggregate sections" });
    for (const section of SECTIONS) {
      const link = within(nav).getByRole("link", {
        name: new RegExp(`^${section.display_name} `),
      });
      link.focus();
      expect(link).toHaveFocus();
      await userEvent.keyboard("{Enter}");
      expect(onSelect).toHaveBeenLastCalledWith(section.id);
    }
    expect(onSelect).toHaveBeenCalledTimes(SECTIONS.length);
    expect(window.location.hash).toBe("");
  });
});
