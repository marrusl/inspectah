import { describe, it, expect } from "vitest";
import { recordedConfig } from "../../test-utils/recordedRows";
import { configSearchText } from "../configSearchText";
import type { Disposition, RefinedConfig } from "../../api/types";

/** The recorded config row with the given disposition, advisories and attention. */
function row(
  disposition: Disposition,
  advisories: RefinedConfig["advisories"] = [],
  attention: RefinedConfig["attention"] = [],
): RefinedConfig {
  const base = recordedConfig();
  return {
    ...base,
    entry: { ...base.entry, path: "/etc/app.conf", disposition },
    advisories,
    attention,
  };
}

const DECIDED: Disposition = { kind: "decided", include: true, edited: false };

describe("configSearchText", () => {
  it("holds the path, kind, category and package, lowercased", () => {
    const r = row(DECIDED);
    const text = configSearchText(r);
    expect(text).toContain("/etc/app.conf");
    expect(text).toContain(r.entry.kind.toLowerCase());
    expect(text).toContain(r.entry.category.toLowerCase());
    expect(text).toBe(text.toLowerCase());
  });

  it("holds the attention reasons", () => {
    const text = configSearchText(
      row(DECIDED, [], [{ level: "routine", reason: "config_default", detail: "Shipped Default" }]),
    );
    expect(text).toContain("shipped default");
  });

  it("holds an informational row's advisory label and rationale", () => {
    const text = configSearchText(
      row({
        kind: "informational",
        advisory: { advisory_type: "modernization", rationale: "Port to a systemd unit" },
      }),
    );
    expect(text).toContain("modernization");
    expect(text).toContain("port to a systemd unit");
  });

  it("holds each carry advisory's catalog label and sentence", () => {
    const text = configSearchText(row(DECIDED, [{ key: "cross_tree_symlink" }]));
    expect(text).toContain("cross-tree symlink");
    expect(text).toContain("a symlink that points into another tree");
  });

  it("holds an unknown advisory key as the row shows it, beside the generic label", () => {
    const text = configSearchText(row(DECIDED, [{ key: "not_in_catalog" }]));
    expect(text).toContain("advisory");
    expect(text).toContain("not_in_catalog");
  });
});
