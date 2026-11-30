// A refusal whose `error` is a catalog key renders the catalog's sentence;
// the wire body stays key-only, and any other `error` shows as sent.

import { describe, it, expect } from "vitest";
import { ApiError, errorText } from "../types";
import { catalogSentence } from "../../catalog/catalog";
import { machineStateFailure } from "../../components/MainContent";

const ROW_LOCKED_BODY = {
  error: "row_locked",
  item_id: { kind: "Config", key: { path: "/etc/a.conf" } },
};
const LOCKS_CONTRADICTED_BODY = {
  error: "locks_contradicted",
  violation: { kind: "not_locked", item: { kind: "unit", unit: "packagekit.service" } },
};

describe("refusal text", () => {
  it.each([
    ["row_locked", ROW_LOCKED_BODY],
    ["locks_contradicted", LOCKS_CONTRADICTED_BODY],
  ])("renders %s through the catalog and keeps the typed body", (key, body) => {
    const err = new ApiError(422, body);
    const sentence = catalogSentence({ kind: key });
    expect(sentence).not.toBe("Reason");
    expect(err.message).toBe(sentence);
    expect(err.message).not.toContain(key);
    expect(err.body).toEqual(body);
  });

  it("shows any other error as the server sent it", () => {
    expect(errorText({ error: "unknown target: /etc/x" })).toBe("unknown target: /etc/x");
  });

  it("a locked row's refused change says why, not the key", () => {
    const failure = machineStateFailure(new ApiError(422, ROW_LOCKED_BODY));
    expect(failure.kind).toBe("failed");
    expect(failure.text).toBe(
      `The change was not saved: ${catalogSentence({ kind: "row_locked" })}`,
    );
    expect(failure.text).not.toContain("row_locked");
  });
});
