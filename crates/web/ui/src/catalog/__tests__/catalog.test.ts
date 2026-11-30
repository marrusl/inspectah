// The TypeScript catalog lookup against the fixture the Rust lookup also
// renders (§ 3.5 of the aggregate contract convergence spec), so the two
// cannot disagree on a sentence.

import { afterEach, describe, expect, it, vi } from "vitest";

import fixture from "../../__tests__/fixtures/contract/catalog-render.json";
import { catalogLabel, catalogSentence, formatList, isCatalogKey } from "../catalog";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("catalogSentence", () => {
  it.each(fixture.sentences.map((c) => [c.sentence, c.message] as const))(
    "renders %s",
    (expected, message) => {
      expect(catalogSentence(message)).toBe(expected);
    },
  );
});

describe("formatList", () => {
  it.each(fixture.lists.map((c) => [c.text, c.items] as const))("renders %j", (text, items) => {
    expect(formatList(items)).toBe(text);
  });

  it("names three items, then counts the rest", () => {
    expect(formatList(["a", "b", "c"])).toBe("a, b and c");
    expect(formatList(["a", "b", "c", "d", "e"])).toBe("a, b, c and 2 more");
  });
});

describe("catalogLabel", () => {
  it("reads the label for a wire name", () => {
    expect(catalogLabel("tied_winner")).toBe("Tied winner");
    expect(catalogLabel("cross_tree_symlink")).toBe("Cross-tree symlink");
    expect(isCatalogKey("full_shadow")).toBe(true);
  });

  it("falls back to a generic label for an unknown key and logs it once", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    expect(isCatalogKey("label_test_unknown")).toBe(false);
    expect(catalogLabel("label_test_unknown")).toBe("Advisory");
    expect(catalogLabel("label_test_unknown", "reason")).toBe("Reason");
    expect(warn).toHaveBeenCalledTimes(1);
    expect(warn.mock.calls[0].join(" ")).toContain("label_test_unknown");
  });

  it("falls back by tag for an unknown message, and logs it once", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    expect(catalogSentence({ key: "sentence_test_unknown" })).toBe("Advisory");
    expect(catalogSentence({ kind: "sentence_test_unknown_reason" })).toBe("Reason");
    expect(catalogSentence({ key: "sentence_test_unknown" })).toBe("Advisory");
    expect(warn).toHaveBeenCalledTimes(2);
  });
});
