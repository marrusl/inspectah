import { recordedConfig } from "../../test-utils/recordedRows";
import { describe, it, expect } from "vitest";
import { render, screen } from "@testing-library/react";
import { ConfigDetail } from "../ConfigDetail";
import type { RefinedConfig } from "../../api/types";

describe("ConfigDetail", () => {
  const createMockConfig = (content: string): RefinedConfig => {
    return {
      ...recordedConfig(),
      entry: { ...recordedConfig().entry, path: "/etc/test.conf", kind: "rpm_owned_modified", category: "other", content, package: "test-package" },
      triage: {
        triage: { mode: "single_host", baseline: null },
        primary_reason: "config_modified",
        annotations: [],
      },
    };
  };

  it("renders full content for long files (>500 chars)", () => {
    const longContent = "a".repeat(600);
    const config = createMockConfig(longContent);

    const { container } = render(<ConfigDetail config={config} />);

    const preElement = container.querySelector("pre");
    expect(preElement).toBeInTheDocument();
    expect(preElement?.textContent).toBe(longContent);
    expect(preElement?.textContent).not.toContain("...");
  });

  it("renders full content for short files (<500 chars)", () => {
    const shortContent = "b".repeat(200);
    const config = createMockConfig(shortContent);

    const { container } = render(<ConfigDetail config={config} />);

    const preElement = container.querySelector("pre");
    expect(preElement).toBeInTheDocument();
    expect(preElement?.textContent).toBe(shortContent);
  });

  it("renders config without content field", () => {
    const config: RefinedConfig = {
      ...recordedConfig(),
      entry: { ...recordedConfig().entry, path: "/etc/empty.conf", kind: "rpm_owned_modified", category: "other", content: "", package: "test-package" },
      triage: {
        triage: { mode: "single_host", baseline: null },
        primary_reason: "config_modified",
        annotations: [],
      },
    };

    render(<ConfigDetail config={config} />);

    // Should show path but no content section for empty content
    expect(screen.getByText("/etc/empty.conf")).toBeInTheDocument();
  });
});

describe("ConfigDetail: attention pill colour", () => {
  it("colours each attention pill by its reason, as the row's pill is", () => {
    const config: RefinedConfig = {
      ...recordedConfig(),
      entry: { ...recordedConfig().entry, path: "/etc/x.conf", kind: "unowned", category: "other", content: "a=1\n", package: null },
      attention: [
        { level: "informational", reason: "config_unowned", detail: null },
        { level: "needs_review", reason: "config_orphaned", detail: null },
      ],
    };
    render(<ConfigDetail config={config} />);
    const pill = (text: string) => {
      const labels = screen
        .getAllByText(text)
        .map((el) => el.closest(".pf-v6-c-label"))
        .filter((el): el is Element => el !== null);
      expect(labels, `one label holds ${text}`).toHaveLength(1);
      return labels[0];
    };
    expect(pill("Unowned")).toHaveClass("pf-m-purple");
    expect(pill("Orphaned")).toHaveClass("pf-m-red");
  });
});
