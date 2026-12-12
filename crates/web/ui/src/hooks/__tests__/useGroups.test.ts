import { describe, it, expect, vi, afterEach } from "vitest";
import { renderHook, waitFor } from "@testing-library/react";
import { useGroups } from "../useGroups";
import type { SectionGroupMeta } from "../../api/types";
// The groups endpoint's body, recorded from a real session: all eight.
import RECORDED_GROUPS from "../../__tests__/fixtures/system-tuning/repos.groups.json";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("useGroups", () => {
  it("leaves out the Secrets & Subscription group, which renders nothing yet", async () => {
    const recorded = RECORDED_GROUPS as SectionGroupMeta[];
    expect(recorded.map((g) => g.slug)).toContain("secrets");
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      new Response(JSON.stringify(recorded), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );

    const { result } = renderHook(() => useGroups());

    await waitFor(() => expect(result.current.data).not.toBeNull());
    expect(result.current.data!.map((g) => g.slug)).toEqual(
      recorded.map((g) => g.slug).filter((slug) => slug !== "secrets"),
    );
    expect(result.current.data).toHaveLength(7);
  });
});
