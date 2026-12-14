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
const PKG = { kind: "Package", key: { name: "mytool", arch: "x86_64" } };
const WARN_UNACKNOWLEDGED_BODY = { error: "warn_unacknowledged", item_id: PKG };
const WARN_ROWS_LEFT_UNCHANGED_BODY = {
  error: "warn_rows_left_unchanged",
  item_ids: [PKG],
};
const BATCH_NOT_ACCEPTED_BODY = { error: "batch_not_accepted" };
const BULK_INCLUDE_NOT_ACCEPTED_BODY = { error: "bulk_include_not_accepted" };
const LOCKS_CONTRADICTED_BODY = {
  error: "locks_contradicted",
  violation: { kind: "not_locked", item: { kind: "unit", unit: "packagekit.service" } },
};

describe("refusal text", () => {
  it.each([
    ["row_locked", ROW_LOCKED_BODY],
    ["locks_contradicted", LOCKS_CONTRADICTED_BODY],
    ["warn_unacknowledged", WARN_UNACKNOWLEDGED_BODY],
    ["warn_rows_left_unchanged", WARN_ROWS_LEFT_UNCHANGED_BODY],
    ["batch_not_accepted", BATCH_NOT_ACCEPTED_BODY],
    ["bulk_include_not_accepted", BULK_INCLUDE_NOT_ACCEPTED_BODY],
  ])("renders %s through the catalog and keeps the typed body", (key, body) => {
    const err = new ApiError(422, body);
    const sentence = catalogSentence({ kind: key });
    expect(sentence).not.toBe("Reason");
    expect(err.message).toBe(sentence);
    expect(err.message).not.toContain(key);
    expect(err.body).toEqual(body);
  });

  it("fills a refusal's sentence from its typed fields", () => {
    const item_id = { kind: "KernelArgument", key: { name: "hugepages" } };
    expect(
      errorText({ error: "kernel_argument_names_differ", item_id, name: "hugepages" } as {
        error: string;
      }),
    ).toBe("Type only hugepages, once or more, as a kernel command line writes it.");
    const discard = {
      error: "kernel_argument_discard_unwritable",
      item_id: { kind: "KernelArgument", key: { name: "opt" } },
      name: "opt",
      value: 'opt=a"b',
    };
    const err = new ApiError(422, discard);
    expect(err.message).toBe(
      'Discarding would return opt to opt=a"b, which cannot be written while the argument is included. Exclude it first, then discard.',
    );
    expect(err.message).not.toContain("{");
    expect(err.body).toEqual(discard);
  });

  it("renders a refusal key with no fields as before", () => {
    expect(
      errorText({
        error: "kernel_argument_unclosed_quote",
        item_id: { kind: "KernelArgument", key: { name: "audit" } },
      } as { error: string }),
    ).toBe("A double quote is not closed. Close it or remove it.");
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
