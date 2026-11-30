import { describe, it, expect } from "vitest";
import { formatTriageReason, lockedReasonLabel } from "../attentionUtils";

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
