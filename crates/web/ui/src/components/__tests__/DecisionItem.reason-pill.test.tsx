import { recordedConfig } from "../../test-utils/recordedRows";
import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { DecisionItem } from "../DecisionItem";
import type { RefinedConfig, TriageTag, TriageReason } from "../../api/types";

// A config row's reason pill is coloured by its reason, so Unowned and
// Modified read as different at a glance; a row that needs review stays red.

function tag(reason: TriageReason, bucket: "site" | "investigate"): TriageTag {
  return {
    triage: bucket === "site"
      ? { mode: "single_host", site: null }
      : { mode: "single_host", investigate: null },
    primary_reason: reason,
    annotations: [],
  } as TriageTag;
}

function renderRow(reason: TriageReason, bucket: "site" | "investigate") {
  const t = tag(reason, bucket);
  const cfg: RefinedConfig = {
    ...recordedConfig(),
    entry: { ...recordedConfig().entry, path: `/etc/${reason}.conf`, category: "other", content: "a=1\n", package: null },
    triage: t,
  };
  render(
    <DecisionItem
      item={{ type: "config", data: cfg }}
      triageTag={t}
      rowIndex={1}
      isViewed={false}
      isPending={false}
      onToggleInclude={vi.fn()}
      onMarkViewed={vi.fn()}
    />,
  );
}

function pillColour(text: string): string | undefined {
  const label = screen.getByText(text).closest(".pf-v6-c-label");
  expect(label, `no label holds ${text}`).not.toBeNull();
  return [...label!.classList].find((c) =>
    ["red", "blue", "green", "purple", "orange", "teal", "grey"].some((k) => c === `pf-m-${k}`),
  );
}

describe("DecisionItem: config reason pill colour", () => {
  it.each([
    ["config_modified", "Modified", "pf-m-blue"],
    ["config_unowned", "Unowned", "pf-m-purple"],
    ["config_orphaned", "Orphaned", "pf-m-orange"],
  ] as const)("renders %s as %s in %s", (reason, text, cls) => {
    renderRow(reason, "site");
    expect(pillColour(text)).toBe(cls);
  });

  it("keeps a row that needs review red", () => {
    renderRow("unresolved_redaction_hint", "investigate");
    expect(pillColour("Unresolved redaction hint")).toBe("pf-m-red");
  });
});
