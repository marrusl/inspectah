import { describe, it, expect } from "vitest";
import { formatTriageReason, lockedReasonLabel, reasonLabelColor } from "../attentionUtils";

describe("lockedReasonLabel (§ 9.3, § 7 string 24)", () => {
  it("names the image-mode lock in words", () => {
    expect(lockedReasonLabel("service-image-mode-incompatible")).toBe("Incompatible with image mode");
  });

  it.each([null, undefined])("is LOCKED for a %s reason", (reason) => {
    expect(lockedReasonLabel(reason)).toBe("LOCKED");
  });

  it("gives any other reason as it is", () => {
    expect(lockedReasonLabel("held by the base image")).toBe("held by the base image");
  });
});

describe("formatTriageReason (§ 3.5)", () => {
  it("labels the unresolved redaction hint from the catalog", () => {
    expect(formatTriageReason("unresolved_redaction_hint")).toBe("Unresolved redaction hint");
  });

  it("keeps the local label for a reason with no catalog key", () => {
    expect(formatTriageReason("config_modified")).toBe("Modified");
  });
});

describe("reasonLabelColor: a config reason pill is coloured by its reason", () => {
  it.each([
    ["config_modified", "blue"],
    ["config_unowned", "purple"],
    ["config_orphaned", "orange"],
  ] as const)("colours %s %s", (reason, color) => {
    expect(reasonLabelColor(reason, "informational")).toBe(color);
  });

  it.each(["config_modified", "config_unowned", "config_orphaned"] as const)(
    "keeps %s red when it needs review",
    (reason) => {
      expect(reasonLabelColor(reason, "needs_review")).toBe("red");
    },
  );

  it.each([
    ["config_default", "informational", "blue"],
    ["config_baseline_match", "informational", "blue"],
    ["config_default", "routine", "green"],
    ["unresolved_redaction_hint", "needs_review", "red"],
    ["sensitive_path", "informational", "blue"],
    ["package_user_added", "informational", "blue"],
  ] as const)("leaves %s at %s on its attention colour", (reason, level, color) => {
    expect(reasonLabelColor(reason, level)).toBe(color);
  });

  it("falls back to the attention colour with no reason or a custom one", () => {
    expect(reasonLabelColor(undefined, "informational")).toBe("blue");
    expect(reasonLabelColor({ custom: "x" }, "routine")).toBe("green");
  });
});
