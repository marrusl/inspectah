// The TypeScript bucket function against the fixture core's `bucket` also
// reads (§ 3.3 of the aggregate contract convergence spec), so the two
// cannot disagree on any variant.

import { describe, expect, it } from "vitest";

import fixture from "../../__tests__/fixtures/contract/disposition-buckets.json";
import { bucketOf, type Bucket } from "../disposition";
import type { Disposition } from "../types";

const cases = fixture as { disposition: Disposition; bucket: Bucket }[];

describe("bucketOf", () => {
  it("reads a fixture holding every bucket", () => {
    expect(new Set(cases.map((c) => c.bucket))).toEqual(
      new Set(["included", "excluded", "informational"]),
    );
  });

  it.each(cases.map((c) => [JSON.stringify(c.disposition), c.disposition, c.bucket] as const))(
    "buckets %s",
    (_label, disposition, bucket) => {
      expect(bucketOf(disposition)).toBe(bucket);
    },
  );
});
