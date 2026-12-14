import { describe, it, expect, vi, beforeEach } from "vitest";
import { renderHook, act } from "@testing-library/react";
import { useRpmUpload } from "../useRpmUpload";
import { ApiError } from "../../api/types";

// Mock fetch for POST /api/upload-rpm
const mockFetch = vi.fn();
globalThis.fetch = mockFetch;

/** Default matched response from POST /api/upload-rpm. */
const matchedResponse = {
  uploaded: 1,
  matched: "nginx.x86_64",
  status: "matched",
};

/** Unmatched response from POST /api/upload-rpm. */
const unmatchedResponse = {
  uploaded: 1,
  matched: null,
  status: "unmatched",
};

beforeEach(() => {
  mockFetch.mockReset();
  mockFetch.mockResolvedValue({
    ok: true,
    json: async () => matchedResponse,
  });
});

describe("useRpmUpload", () => {
  it("derives cached_excluded state from backend fields", () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "custom-tool",
          arch: "x86_64",
          repoless_annotation: "No repo source: cached RPM bundled",
          repoless_cached: true,
        },
      ]);
    });
    expect(result.current.getRowState("custom-tool.x86_64")).toBe(
      "cached_excluded",
    );
  });

  it("derives needs_upload state from backend fields when not cached", () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "my-agent",
          arch: "x86_64",
          repoless_annotation: "No repo source: manual resolution needed",
          repoless_cached: false,
        },
      ]);
    });
    expect(result.current.getRowState("my-agent.x86_64")).toBe("needs_upload");
  });

  it("returns undefined for non-repoless packages", () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([]);
    });
    expect(result.current.getRowState("normal-package.x86_64")).toBeUndefined();
  });

  it("uploadRpm calls POST /api/upload-rpm and transitions state", async () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual resolution",
          repoless_cached: false,
        },
      ]);
    });
    const mockFile = new File(["rpm-content"], "nginx-1.24-1.el9.x86_64.rpm", {
      type: "application/x-rpm",
    });
    await act(async () => {
      await result.current.uploadRpm("nginx.x86_64", mockFile);
    });
    // Verify POST was called
    expect(mockFetch).toHaveBeenCalledWith(
      "/api/upload-rpm",
      expect.objectContaining({ method: "POST" }),
    );
    expect(result.current.getRowState("nginx.x86_64")).toBe(
      "uploaded_excluded",
    );
  });

  it("removeUpload calls DELETE and transitions back to needs_upload", async () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual resolution",
          repoless_cached: false,
        },
      ]);
    });
    const mockFile = new File(["rpm-content"], "nginx-1.24-1.el9.x86_64.rpm");
    await act(async () => {
      await result.current.uploadRpm("nginx.x86_64", mockFile);
    });
    expect(result.current.getRowState("nginx.x86_64")).toBe(
      "uploaded_excluded",
    );
    mockFetch.mockResolvedValueOnce({ ok: true, json: async () => ({}) });
    await act(async () => {
      await result.current.removeUpload("nginx.x86_64");
    });
    // Verify DELETE was called with the correct URL and method
    expect(mockFetch).toHaveBeenCalledWith(
      "/api/upload-rpm/nginx.x86_64",
      expect.objectContaining({ method: "DELETE" }),
    );
    expect(result.current.getRowState("nginx.x86_64")).toBe("needs_upload");
  });

  it("removeUpload does not clear state on DELETE failure", async () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual resolution",
          repoless_cached: false,
        },
      ]);
    });
    const mockFile = new File(["rpm-content"], "nginx-1.24-1.el9.x86_64.rpm");
    await act(async () => {
      await result.current.uploadRpm("nginx.x86_64", mockFile);
    });
    expect(result.current.getRowState("nginx.x86_64")).toBe(
      "uploaded_excluded",
    );
    mockFetch.mockResolvedValueOnce({
      ok: false,
      status: 404,
      statusText: "Not Found",
      json: async () => ({ error: "no uploaded RPM for nginx.x86_64" }),
    });
    await expect(
      act(async () => {
        await result.current.removeUpload("nginx.x86_64");
      }),
    ).rejects.toThrow("Remove upload failed");
    // State should remain uploaded_excluded since DELETE failed
    expect(result.current.getRowState("nginx.x86_64")).toBe(
      "uploaded_excluded",
    );
  });

  it("validateFilename accepts matching NEVRA", () => {
    const { result } = renderHook(() => useRpmUpload());
    expect(
      result.current.validateFilename(
        "nginx",
        "x86_64",
        "nginx-1.24-1.el9.x86_64.rpm",
      ),
    ).toEqual({ valid: true });
  });

  it("validateFilename rejects wrong package name", () => {
    const { result } = renderHook(() => useRpmUpload());
    const validation = result.current.validateFilename(
      "nginx",
      "x86_64",
      "httpd-2.4-1.el9.x86_64.rpm",
    );
    expect(validation.valid).toBe(false);
    expect(validation.error).toContain("nginx");
  });

  it("validateFilename rejects non-.rpm extension", () => {
    const { result } = renderHook(() => useRpmUpload());
    const validation = result.current.validateFilename(
      "nginx",
      "x86_64",
      "nginx-1.24-1.el9.x86_64.tar.gz",
    );
    expect(validation.valid).toBe(false);
    expect(validation.error).toContain(".rpm");
  });

  it("needsUploadCount counts packages still needing uploads", async () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
        {
          name: "custom-agent",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
        {
          name: "my-tool",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
      ]);
    });
    expect(result.current.needsUploadCount).toBe(3);
    const mockFile = new File(["rpm"], "nginx-1.0-1.el9.x86_64.rpm");
    await act(async () => {
      await result.current.uploadRpm("nginx.x86_64", mockFile);
    });
    expect(result.current.needsUploadCount).toBe(2);
  });

  it("batchMatch matches files to packages by name.arch", () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
        {
          name: "custom-agent",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
      ]);
    });
    const files = [
      new File(["rpm1"], "nginx-1.24-1.el9.x86_64.rpm"),
      new File(["rpm2"], "custom-agent-2.0-1.el9.x86_64.rpm"),
      new File(["rpm3"], "unrelated-3.0-1.el9.x86_64.rpm"),
    ];
    let matchResult: ReturnType<typeof result.current.batchMatch>;
    act(() => {
      matchResult = result.current.batchMatch(files);
    });
    expect(matchResult!.matched).toHaveLength(2);
    expect(matchResult!.unmatched).toHaveLength(1);
    expect(matchResult!.conflicts).toHaveLength(0);
  });

  it("batchMatch detects conflicts when multiple files match same package", () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
      ]);
    });
    const files = [
      new File(["rpm1"], "nginx-1.24-1.el9.x86_64.rpm"),
      new File(["rpm2"], "nginx-1.25-1.el9.x86_64.rpm"),
    ];
    let matchResult: ReturnType<typeof result.current.batchMatch>;
    act(() => {
      matchResult = result.current.batchMatch(files);
    });
    expect(matchResult!.conflicts).toHaveLength(1);
    expect(matchResult!.conflicts[0].packageName).toBe("nginx.x86_64");
    expect(matchResult!.conflicts[0].files).toHaveLength(2);
  });

  it("uploadRpm returns match result from backend", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => matchedResponse,
    });
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
      ]);
    });
    const mockFile = new File(["rpm"], "nginx-1.24-1.el9.x86_64.rpm");
    let matchResult: Awaited<ReturnType<typeof result.current.uploadRpm>>;
    await act(async () => {
      matchResult = await result.current.uploadRpm("nginx.x86_64", mockFile);
    });
    expect(matchResult!.status).toBe("matched");
    expect(matchResult!.matched).toBe("nginx.x86_64");
    expect(result.current.hasUnmatchedUploads).toBe(false);
  });

  it("tracks unmatched uploads when backend returns unmatched status", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => unmatchedResponse,
    });
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
      ]);
    });
    const mockFile = new File(["rpm"], "wrong-package-1.0-1.el9.x86_64.rpm");
    await act(async () => {
      await result.current.uploadRpm("nginx.x86_64", mockFile);
    });
    expect(result.current.hasUnmatchedUploads).toBe(true);
    expect(result.current.unmatchedUploads).toContain(
      "wrong-package-1.0-1.el9.x86_64.rpm",
    );
  });

  it("disambiguates multilib packages with same name but different arch", () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "glibc",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
        {
          name: "glibc",
          arch: "i686",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
      ]);
    });
    expect(result.current.getRowState("glibc.x86_64")).toBe("needs_upload");
    expect(result.current.getRowState("glibc.i686")).toBe("needs_upload");
    expect(result.current.needsUploadCount).toBe(2);

    const files = [
      new File(["rpm1"], "glibc-2.34-1.el9.x86_64.rpm"),
      new File(["rpm2"], "glibc-2.34-1.el9.i686.rpm"),
    ];
    let matchResult: ReturnType<typeof result.current.batchMatch>;
    act(() => {
      matchResult = result.current.batchMatch(files);
    });
    expect(matchResult!.matched).toHaveLength(2);
    expect(matchResult!.unmatched).toHaveLength(0);
    expect(matchResult!.conflicts).toHaveLength(0);
  });

  // Every refusal the upload routes can return carries its reason in a
  // JSON `error` field, and the reason is the whole value of the status
  // distinction: "Conflict" alone does not tell an operator whether the
  // file is already staged or came from their own dnf cache.
  const refusals = [
    {
      what: "a filename the allowlist rejects",
      status: 400,
      error: 'filename rejected: "../etc/passwd" is not a bare filename',
    },
    {
      what: "a package that is already staged",
      status: 409,
      error: "nginx-1.24-1.el9.x86_64.rpm is already staged for nginx.x86_64",
    },
    {
      what: "a snapshot pointing outside the upload directory",
      status: 409,
      error:
        "nginx.x86_64 records a staged file outside the upload directory; nothing was staged",
    },
    {
      what: "a body over the route limit",
      status: 413,
      error: "failed to read stream",
    },
  ];

  it.each(refusals)(
    "uploadRpm surfaces the server's reason and status for $what",
    async ({ status, error }) => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status,
        statusText: "",
        json: async () => ({ error }),
      });
      const { result } = renderHook(() => useRpmUpload());
      const mockFile = new File(["rpm"], "nginx-1.24-1.el9.x86_64.rpm");
      await expect(
        result.current.uploadRpm("nginx.x86_64", mockFile),
      ).rejects.toThrow(`Upload failed (${status}): ${error}`);
    },
  );

  it("uploadRpm leaves the row untouched when the upload is refused", async () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual",
          repoless_cached: false,
        },
      ]);
    });
    mockFetch.mockResolvedValueOnce({
      ok: false,
      status: 409,
      statusText: "Conflict",
      json: async () => ({ error: "already staged" }),
    });
    const mockFile = new File(["rpm"], "nginx-1.24-1.el9.x86_64.rpm");
    await expect(
      result.current.uploadRpm("nginx.x86_64", mockFile),
    ).rejects.toThrow("already staged");
    expect(result.current.getRowState("nginx.x86_64")).toBe("needs_upload");
  });

  it("removeUpload surfaces the server's reason for a cached-only package", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: false,
      status: 409,
      statusText: "Conflict",
      json: async () => ({
        error:
          "only uploads can be removed; nginx.x86_64 is cached from the host's dnf cache",
      }),
    });
    const { result } = renderHook(() => useRpmUpload());
    await expect(result.current.removeUpload("nginx.x86_64")).rejects.toThrow(
      "Remove upload failed (409): only uploads can be removed; " +
        "nginx.x86_64 is cached from the host's dnf cache",
    );
  });

  // The page classifies a refusal by its status and body (the origin
  // guard's 403 gets its own guidance), so the error keeps both as well as
  // the message the upload dialogs show.
  it("removeUpload keeps the refusal's status and body", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: false,
      status: 403,
      statusText: "Forbidden",
      json: async () => ({ error: "origin not allowed" }),
    });
    const { result } = renderHook(() => useRpmUpload());
    const err = await result.current
      .removeUpload("nginx.x86_64")
      .then(() => null, (e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(err).toMatchObject({
      status: 403,
      body: { error: "origin not allowed" },
      message: "Remove upload failed (403): origin not allowed",
    });
  });

  it("falls back to the status line when the body is not JSON", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: false,
      status: 502,
      statusText: "Bad Gateway",
      json: async () => {
        throw new SyntaxError("Unexpected token < in JSON at position 0");
      },
    });
    const { result } = renderHook(() => useRpmUpload());
    const mockFile = new File(["rpm"], "nginx-1.24-1.el9.x86_64.rpm");
    await expect(
      result.current.uploadRpm("nginx.x86_64", mockFile),
    ).rejects.toThrow("Upload failed (502): Bad Gateway");
  });

  it("applyBatchMatch posts every file past a refusal and returns the failures", async () => {
    mockFetch
      .mockResolvedValueOnce({ ok: true, json: async () => matchedResponse })
      .mockResolvedValueOnce({
        ok: false,
        status: 413,
        statusText: "",
        json: async () => ({ error: "failed to read stream" }),
      })
      .mockResolvedValueOnce({ ok: true, json: async () => matchedResponse });
    const { result } = renderHook(() => useRpmUpload());
    const a = new File(["rpm"], "a-1-1.el9.x86_64.rpm");
    const b = new File(["rpm"], "b-1-1.el9.x86_64.rpm");
    const c = new File(["rpm"], "c-1-1.el9.x86_64.rpm");
    let failures: Awaited<ReturnType<typeof result.current.applyBatchMatch>> = [];
    await act(async () => {
      failures = await result.current.applyBatchMatch([
        { packageName: "a.x86_64", file: a },
        { packageName: "b.x86_64", file: b },
        { packageName: "c.x86_64", file: c },
      ]);
    });
    expect(mockFetch).toHaveBeenCalledTimes(3);
    expect(failures).toEqual([
      {
        packageName: "b.x86_64",
        file: b,
        message: "Upload failed (413): failed to read stream",
      },
    ]);
  });

  it("applyBatchMatch reports a request that never reached the server", async () => {
    mockFetch.mockRejectedValueOnce(new TypeError("Failed to fetch"));
    const { result } = renderHook(() => useRpmUpload());
    const a = new File(["rpm"], "a-1-1.el9.x86_64.rpm");
    let failures: Awaited<ReturnType<typeof result.current.applyBatchMatch>> = [];
    await act(async () => {
      failures = await result.current.applyBatchMatch([
        { packageName: "a.x86_64", file: a },
      ]);
    });
    expect(failures).toEqual([
      { packageName: "a.x86_64", file: a, message: "Failed to fetch" },
    ]);
  });
});
