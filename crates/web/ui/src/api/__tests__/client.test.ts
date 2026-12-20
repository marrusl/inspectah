import { recordedBaselineSummary, recordedConfig, recordedContextItem, recordedPackage } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach } from "vitest";
import type {
  ViewResponse,
  ReferenceSection,
  AnnotatedTimelineEntry,
  ChangesSummary,
  HealthResponse,
  RefinementOp,
} from "../types";
import { ApiError } from "../types";

// Import will be resolved after client.ts is created
import {
  fetchHealth,
  fetchView,
  fetchSections,
  fetchOps,
  fetchChanges,
  fetchViewed,
  applyOp,
  undo,
  redo,
  markViewed,
  exportTarball,
  dispositionFilename,
} from "../client";

// --- Test fixtures ---

const mockHealth: HealthResponse = {
  status: "ok",
  host: {
    hostname: "test-host",
    os_name: "Red Hat Enterprise Linux",
    os_version: "9.4",
    os_id: "rhel",
    system_type: "package-mode",
    schema_version: 14,
  },
  completeness: "full",
  policy: { distro_repos: ["baseos", "appstream", "crb"] },
  aggregate: null,
  session_is_sensitive: false,
};

const mockView: ViewResponse = {
  packages: [
    {
      ...recordedPackage(),
      entry: { ...recordedPackage().entry, name: "httpd", version: "2.4.57", release: "11.el9", arch: "x86_64", state: "added", source_repo: "appstream" },
      attention: [
        {
          level: "needs_review",
          reason: "package_user_added",
          detail: null,
        },
      ],
      triage: {
        triage: { mode: "single_host" as const, investigate: null },
        primary_reason: "package_user_added" as const,
        annotations: [],
      },
    },
  ],
  config_files: [
    {
      ...recordedConfig(),
      entry: { ...recordedConfig().entry, path: "/etc/httpd/conf/httpd.conf", kind: "rpm_owned_modified", category: "other", content: "ServerRoot /etc/httpd", rpm_va_flags: "5", package: "httpd", diff_against_rpm: "--- a\n+++ b" },
      attention: [
        {
          level: "needs_review",
          reason: "config_modified",
          detail: "Modified from RPM default",
        },
      ],
      triage: {
        triage: { mode: "single_host" as const, investigate: null },
        primary_reason: "config_modified" as const,
        annotations: [],
      },
    },
  ],
  containerfile_preview:
    "FROM registry.redhat.io/rhel9:latest\nRUN dnf install -y httpd",
  baseline_summary: recordedBaselineSummary(),
  stats: {
    sections: [
      { kind: "package", total: 10, included: 8, excluded: 2, informational: 0 },
      { kind: "config", total: 5, included: 4, excluded: 1, informational: 0 },
    ],
    needs_review_count: 3,
    ops_applied: 1,
    can_undo: true,
    can_redo: false,
  },
  generation: 1,
  autosave: { state: "none" },
  repo_groups: [
    {
      section_id: "appstream",
      provenance: "verified",
      is_distro: true,
      tier: "distro",
      package_count: 1,
      effective_member_count: 1,
      effective_included: 0,
      effective_unlisted: 0,
      control: "none",
      kept: true,
      carriage_count: 0,
      carriage_included: 0,
      owns: [],
    },
  ],
  repo_owned: [],
  version_changes: [],
  unit_states: [],
  unit_dropins: [],
  mount_findings: [],
  manual_links: [],
  undetermined_installs: [],
  quadlets: [],
  flatpaks: [],
  declined_generated: [],
  generated_timers: [],
  sysctl: { state: "unavailable", reason: "not collected" },
  tuned: [],
  kernel_arguments: [],
  users_groups_decisions: [],
  local_user_delivery: "provisioning",
  credentials_in_image: { hashes: false, keys: false },
  image_users_without_login: [],
  package_groups: [],
  session_is_sensitive: false,
  not_carried_packages: [],
  not_carried_notice: null,
  machine_state: [],
  machine_state_steps: [],
  machine_state_notices: [],
  batch_exclude_targets: {},
};

const mockSections: ReferenceSection[] = [
  {
    id: "units",
    display_name: "Systemd Services",
    items: [
      {
        ...recordedContextItem("scheduled_tasks", "cron:etc/cron.d/backup"),
        id: "httpd.service",
        title: "httpd.service",
        subtitle: "enabled",
        detail: "Apache HTTP Server",
        searchable_text: "httpd.service enabled Apache HTTP Server",
      },
    ],
  },
];

// Mock data for /api/ops endpoint (AnnotatedTimelineEntry[])
const mockOpsResponse: AnnotatedTimelineEntry[] = [
  {
    kind: "Op" as const,
    op: "ExcludePackage" as const,
    target: { name: "nano", arch: "x86_64" },
    active: true,
  },
  {
    kind: "Op" as const,
    op: "IncludePackage" as const,
    target: { name: "nano", arch: "x86_64" },
    active: false,
  },
];

// fetchOps now returns AnnotatedTimelineEntry[] directly (no filtering)
const mockOps = mockOpsResponse;

const mockChanges: ChangesSummary = {
  packages_included: [],
  packages_excluded: [{ name: "nano", arch: "x86_64" }],
  configs_included: [],
  configs_excluded: ["/etc/nanorc"],
  repos_excluded: [],
  variants_changed: 0,
  is_dirty: true,
};

// --- Test helpers ---

function mockFetchSuccess(body: unknown, status = 200): void {
  vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
    new Response(JSON.stringify(body), {
      status,
      headers: { "Content-Type": "application/json" },
    }),
  );
}

function mockFetchNoContent(): void {
  vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
    new Response(null, { status: 204 }),
  );
}

function mockFetchError(status: number, error: string): void {
  vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
    new Response(JSON.stringify({ error }), {
      status,
      headers: { "Content-Type": "application/json" },
    }),
  );
}

function mockFetchBlob(data: ArrayBuffer, exportWarnings = "[]"): void {
  vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
    new Response(data, {
      status: 200,
      headers: {
        "Content-Type": "application/gzip",
        "Content-Disposition": 'attachment; filename="export.tar.gz"',
        "x-export-warnings": exportWarnings,
      },
    }),
  );
}

function lastFetchCall(): { url: string; init: RequestInit } {
  const calls = vi.mocked(globalThis.fetch).mock.calls;
  const [url, init] = calls[calls.length - 1];
  return { url: url as string, init: init as RequestInit };
}

// --- Tests ---

beforeEach(() => {
  vi.restoreAllMocks();
});

describe("GET endpoints", () => {
  describe("fetchHealth", () => {
    it("sends GET to /api/health and returns typed response", async () => {
      mockFetchSuccess(mockHealth);
      const result = await fetchHealth();
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/health");
      expect(init.method).toBe("GET");
      expect(result).toEqual(mockHealth);
    });

    it("throws ApiError on server error", async () => {
      mockFetchError(500, "internal server error");
      try {
        await fetchHealth();
        expect.fail("should have thrown");
      } catch (e) {
        expect(e).toBeInstanceOf(ApiError);
        expect((e as ApiError).status).toBe(500);
        expect((e as ApiError).body.error).toBe("internal server error");
      }
    });
  });

  describe("fetchView", () => {
    it("sends GET to /api/view and returns ViewResponse", async () => {
      mockFetchSuccess(mockView);
      const result = await fetchView();
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/view");
      expect(init.method).toBe("GET");
      expect(result).toEqual(mockView);
      expect(result.packages).toHaveLength(1);
      expect(result.stats.can_undo).toBe(true);
    });
  });

  describe("fetchSections", () => {
    it("sends GET to /api/snapshot/sections and returns ReferenceSection[]", async () => {
      mockFetchSuccess(mockSections);
      const result = await fetchSections();
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/snapshot/sections");
      expect(init.method).toBe("GET");
      expect(result).toEqual(mockSections);
      expect(result[0].items[0].searchable_text).toContain("httpd");
    });
  });

  describe("fetchOps", () => {
    it("sends GET to /api/ops and returns AnnotatedTimelineEntry[]", async () => {
      mockFetchSuccess(mockOpsResponse);
      const result = await fetchOps();
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/ops");
      expect(init.method).toBe("GET");
      expect(result).toEqual(mockOps);
      expect(result[0].active).toBe(true);
      expect(result[1].active).toBe(false);
    });
  });

  describe("fetchChanges", () => {
    it("sends GET to /api/changes and returns ChangesSummary", async () => {
      mockFetchSuccess(mockChanges);
      const result = await fetchChanges();
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/changes");
      expect(init.method).toBe("GET");
      expect(result.is_dirty).toBe(true);
      expect(result.packages_excluded).toHaveLength(1);
    });
  });

  describe("fetchViewed", () => {
    it("sends GET to /api/viewed and returns id list", async () => {
      const viewedData = {
        ids: ["packages:httpd.x86_64", "units:sshd.service"],
      };
      mockFetchSuccess(viewedData);
      const result = await fetchViewed();
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/viewed");
      expect(init.method).toBe("GET");
      expect(result.ids).toHaveLength(2);
    });
  });
});

describe("POST mutation endpoints", () => {
  describe("applyOp", () => {
    it("sends POST to /api/op with RefinementOp body", async () => {
      mockFetchSuccess(mockView);
      const op: RefinementOp = {
        op: "ExcludePackage",
        target: { name: "nano", arch: "x86_64" },
      };
      const result = await applyOp(op);
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/op");
      expect(init.method).toBe("POST");
      expect(init.headers).toEqual(
        expect.objectContaining({ "Content-Type": "application/json" }),
      );
      // applyOp wraps the RefinementOp in a TimelineEntry
      expect(JSON.parse(init.body as string)).toEqual({ kind: "Op", ...op });
      expect(result).toEqual(mockView);
    });

    it("sends ExcludeConfig op correctly", async () => {
      mockFetchSuccess(mockView);
      const op: RefinementOp = {
        op: "ExcludeConfig",
        target: { path: "/etc/httpd/conf/httpd.conf" },
      };
      await applyOp(op);
      const { init } = lastFetchCall();
      const body = JSON.parse(init.body as string);
      expect(body.kind).toBe("Op");
      expect(body.op).toBe("ExcludeConfig");
      expect(body.target.path).toBe("/etc/httpd/conf/httpd.conf");
    });

    it("throws ApiError on 422 unknown target", async () => {
      mockFetchError(422, "unknown target: nonexistent.x86_64");
      const op: RefinementOp = {
        op: "ExcludePackage",
        target: { name: "nonexistent", arch: "x86_64" },
      };
      try {
        await applyOp(op);
        expect.fail("should have thrown");
      } catch (e) {
        expect(e).toBeInstanceOf(ApiError);
        expect((e as ApiError).status).toBe(422);
        expect((e as ApiError).body.error).toContain("unknown target");
      }
    });
  });

  describe("undo", () => {
    it("sends POST to /api/undo with empty body", async () => {
      mockFetchSuccess(mockView);
      const result = await undo();
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/undo");
      expect(init.method).toBe("POST");
      expect(init.headers).toEqual(
        expect.objectContaining({ "Content-Type": "application/json" }),
      );
      expect(JSON.parse(init.body as string)).toEqual({});
      expect(result).toEqual(mockView);
    });

    it("throws ApiError on 409 nothing to undo", async () => {
      mockFetchError(409, "nothing to undo");
      try {
        await undo();
        expect.fail("should have thrown");
      } catch (e) {
        expect(e).toBeInstanceOf(ApiError);
        expect((e as ApiError).status).toBe(409);
      }
    });
  });

  describe("redo", () => {
    it("sends POST to /api/redo with empty body", async () => {
      mockFetchSuccess(mockView);
      const result = await redo();
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/redo");
      expect(init.method).toBe("POST");
      expect(JSON.parse(init.body as string)).toEqual({});
      expect(result).toEqual(mockView);
    });

    it("throws ApiError on 409 nothing to redo", async () => {
      mockFetchError(409, "nothing to redo");
      try {
        await redo();
        expect.fail("should have thrown");
      } catch (e) {
        expect(e).toBeInstanceOf(ApiError);
        expect((e as ApiError).status).toBe(409);
      }
    });
  });

  describe("markViewed", () => {
    it("sends POST to /api/viewed with id body and handles 204", async () => {
      mockFetchNoContent();
      await markViewed("packages:httpd.x86_64");
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/viewed");
      expect(init.method).toBe("POST");
      expect(JSON.parse(init.body as string)).toEqual({
        id: "packages:httpd.x86_64",
      });
    });

    it("does not throw on 204 No Content", async () => {
      mockFetchNoContent();
      await expect(
        markViewed("units:sshd.service"),
      ).resolves.toBeUndefined();
    });
  });

  describe("exportTarball", () => {
    it("sends POST to /api/tarball with generation and returns Blob", async () => {
      const tarData = new Uint8Array([0x1f, 0x8b, 0x08, 0x00]).buffer;
      mockFetchBlob(tarData);
      const result = await exportTarball(7);
      const { url, init } = lastFetchCall();
      expect(url).toBe("/api/tarball");
      expect(init.method).toBe("POST");
      expect(JSON.parse(init.body as string)).toEqual({ generation: 7 });
      expect(result.blob).toBeInstanceOf(Blob);
      expect(result.blob.size).toBe(4);
      expect(result.warnings).toEqual([]);
    });

    it("returns the parsed x-export-warnings entries", async () => {
      const tarData = new Uint8Array([0x1f, 0x8b, 0x08, 0x00]).buffer;
      mockFetchBlob(
        tarData,
        JSON.stringify([
          { kind: "notice", text: "1 package that owns a unit enabled on the source host is not carried: cronie." },
          { kind: "failure", text: "epel-release.noarch: staged RPM not verified, not exported" },
        ]),
      );
      const result = await exportTarball(7);
      expect(result.warnings).toEqual([
        { kind: "notice", text: "1 package that owns a unit enabled on the source host is not carried: cronie." },
        { kind: "failure", text: "epel-release.noarch: staged RPM not verified, not exported" },
      ]);
    });

    it("returns the file name the server's Content-Disposition gives", async () => {
      mockFetchBlob(new Uint8Array([0x1f]).buffer);
      const result = await exportTarball(7);
      expect(result.filename).toBe("export.tar.gz");
    });

    it("returns no file name when the server sends none", async () => {
      vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
        new Response(new Uint8Array([0x1f]).buffer, {
          status: 200,
          headers: { "x-export-warnings": "[]" },
        }),
      );
      const result = await exportTarball(7);
      expect(result.filename).toBeNull();
    });

    it("throws ApiError on 409 stale generation", async () => {
      mockFetchError(409, "stale generation: expected 7, got 5");
      try {
        await exportTarball(5);
        expect.fail("should have thrown");
      } catch (e) {
        expect(e).toBeInstanceOf(ApiError);
        expect((e as ApiError).status).toBe(409);
        expect((e as ApiError).body.error).toContain("stale generation");
      }
    });
  });
});

describe("error handling", () => {
  it("includes status code in ApiError", async () => {
    mockFetchError(400, "bad request");
    try {
      await fetchView();
      expect.fail("should have thrown");
    } catch (e) {
      expect(e).toBeInstanceOf(ApiError);
      const apiErr = e as ApiError;
      expect(apiErr.status).toBe(400);
      expect(apiErr.body).toEqual({ error: "bad request" });
      expect(apiErr.message).toBe("bad request");
    }
  });

  it("ApiError extends Error", () => {
    const err = new ApiError(404, { error: "not found" });
    expect(err).toBeInstanceOf(Error);
    expect(err.name).toBe("ApiError");
    expect(err.message).toBe("not found");
  });
});

describe("dispositionFilename", () => {
  it.each<[string, string | null, string | null]>([
    ["no header", null, null],
    ["quoted", 'attachment; filename="host.tar.gz"', "host.tar.gz"],
    ["unquoted", "attachment; filename=host.tar.gz", "host.tar.gz"],
    ["uppercase parameter name", 'attachment; FILENAME="host.tar.gz"', "host.tar.gz"],
    ["spaces around =", 'attachment; filename = "host.tar.gz" ', "host.tar.gz"],
    ["a parameter that only ends in filename", 'attachment; xfilename="evil.sh"', null],
    [
      "the real parameter after a lookalike",
      'attachment; xfilename="evil.sh"; filename="host.tar.gz"',
      "host.tar.gz",
    ],
    [
      "a quoted value holding ; and a lookalike",
      'attachment; note="a; filename=evil.sh"; filename="host.tar.gz"',
      "host.tar.gz",
    ],
    ["escaped quote in a quoted value", 'attachment; filename="a\\"b.tar.gz"', 'a"b.tar.gz'],
    ["RFC 5987 UTF-8", "attachment; filename*=UTF-8''h%C3%B6st.tar.gz", "höst.tar.gz"],
    ["RFC 5987 charset in lowercase", "attachment; filename*=utf-8'en'host.tar.gz", "host.tar.gz"],
    ["RFC 5987 ISO-8859-1", "attachment; filename*=ISO-8859-1''h%F6st.tar.gz", "höst.tar.gz"],
    [
      "filename* preferred over filename",
      "attachment; filename=\"plain.tar.gz\"; filename*=UTF-8''star.tar.gz",
      "star.tar.gz",
    ],
    [
      "filename when filename* cannot be decoded",
      "attachment; filename*=UTF-8''bad%E0.tar.gz; filename=\"plain.tar.gz\"",
      "plain.tar.gz",
    ],
    [
      "filename when filename* names an unknown charset",
      "attachment; filename*=KOI8-R''x.tar.gz; filename=plain.tar.gz",
      "plain.tar.gz",
    ],
    ["path components stripped", 'attachment; filename="../../odd/host.tar.gz"', "host.tar.gz"],
    ["backslash path stripped", 'attachment; filename="..\\\\odd\\\\host.tar.gz"', "host.tar.gz"],
    [
      "encoded path in filename*",
      "attachment; filename*=UTF-8''..%2F..%2Fhost.tar.gz",
      "host.tar.gz",
    ],
    ["leading dots stripped", 'attachment; filename=".host.tar.gz"', "host.tar.gz"],
    ["nothing safe left", 'attachment; filename="../.."', null],
    ["empty value", 'attachment; filename=""', null],
    ["control characters dropped", "attachment; filename*=UTF-8''ho%0Ast.tar.gz", "host.tar.gz"],
  ])("%s", (_name, header, expected) => {
    expect(dispositionFilename(header)).toBe(expected);
  });
});
