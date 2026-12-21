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
  matched_name: "nginx",
  matched_arch: "x86_64",
  status: "matched",
  generation: 1,
};

/** Unmatched response from POST /api/upload-rpm. */
const unmatchedResponse = {
  uploaded: 1,
  matched: null,
  matched_name: null,
  matched_arch: null,
  status: "unmatched",
  generation: 4,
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
    expect(result.current.getRowState({ name: "custom-tool", arch: "x86_64" })).toBe(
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
    expect(result.current.getRowState({ name: "my-agent", arch: "x86_64" })).toBe("needs_upload");
  });

  it("returns undefined for non-repoless packages", () => {
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([]);
    });
    expect(result.current.getRowState({ name: "normal-package", arch: "x86_64" })).toBeUndefined();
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
      await result.current.uploadRpm(mockFile);
    });
    // Verify POST was called
    expect(mockFetch).toHaveBeenCalledWith(
      "/api/upload-rpm",
      expect.objectContaining({ method: "POST" }),
    );
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe(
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
      await result.current.uploadRpm(mockFile);
    });
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe(
      "uploaded_excluded",
    );
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({ removed: "nginx.x86_64", status: "removed", generation: 2 }),
    });
    let generation = 0;
    await act(async () => {
      generation = await result.current.removeUpload({ name: "nginx", arch: "x86_64" });
    });
    // The page holds this as the oldest view it will show.
    expect(generation).toBe(2);
    // Verify DELETE was called with the correct URL and method
    expect(mockFetch).toHaveBeenCalledWith(
      "/api/upload-rpm/nginx/x86_64",
      expect.objectContaining({ method: "DELETE" }),
    );
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe("needs_upload");
  });

  it("counts the server's uploaded flag, so an upload survives a reload", () => {
    // The server marks an uploaded package both uploaded and cached; only
    // the first tells it apart from an RPM the host's dnf cache supplied.
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual resolution",
          repoless_cached: true,
          uploaded: true,
        },
        {
          name: "custom-tool",
          arch: "x86_64",
          repoless_annotation: "No repo source: cached RPM bundled",
          repoless_cached: true,
        },
      ]);
    });
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe(
      "uploaded_excluded",
    );
    expect(result.current.getRowState({ name: "custom-tool", arch: "x86_64" })).toBe(
      "cached_excluded",
    );
    expect(result.current.needsUploadCount).toBe(0);
  });

  it("removing an upload from an earlier page load asks for an upload again", async () => {
    // The view still says cached, because the upload set that flag; until
    // the next view says otherwise, the row must not claim a host-cache RPM.
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        {
          name: "nginx",
          arch: "x86_64",
          repoless_annotation: "manual resolution",
          repoless_cached: true,
          uploaded: true,
        },
      ]);
    });
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({ removed: "nginx.x86_64", status: "removed", generation: 1 }),
    });
    await act(async () => {
      await result.current.removeUpload({ name: "nginx", arch: "x86_64" });
    });
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe("needs_upload");
    expect(result.current.needsUploadCount).toBe(1);
  });

  it("takes a later view's word over an earlier one's uploaded flag", () => {
    const { result } = renderHook(() => useRpmUpload());
    const entry = {
      name: "nginx",
      arch: "x86_64",
      repoless_annotation: "manual resolution",
      repoless_cached: true,
      uploaded: true,
    };
    act(() => {
      result.current.initFromBackend([entry]);
    });
    act(() => {
      result.current.initFromBackend([
        { ...entry, repoless_cached: false, uploaded: false },
      ]);
    });
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe("needs_upload");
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
      await result.current.uploadRpm(mockFile);
    });
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe(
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
        await result.current.removeUpload({ name: "nginx", arch: "x86_64" });
      }),
    ).rejects.toThrow("Remove upload failed");
    // State should remain uploaded_excluded since DELETE failed
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe(
      "uploaded_excluded",
    );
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
      await result.current.uploadRpm(mockFile);
    });
    expect(result.current.needsUploadCount).toBe(2);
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
      matchResult = await result.current.uploadRpm(mockFile);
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
      await result.current.uploadRpm(mockFile);
    });
    expect(result.current.hasUnmatchedUploads).toBe(true);
    expect(result.current.unmatchedUploads).toContain(
      "wrong-package-1.0-1.el9.x86_64.rpm",
    );
    // Staged, but no package's: the row the client meant still needs an RPM.
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe("needs_upload");
    expect(result.current.needsUploadCount).toBe(1);
  });

  // The server identifies a file by its RPM header, so the package it
  // names can differ from any package the filename suggests.
  it("marks the package the server matched uploaded, not another", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        uploaded: 1,
        matched: "bar.x86_64",
        matched_name: "bar",
        matched_arch: "x86_64",
        status: "matched",
      }),
    });
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        { name: "foo", arch: "x86_64", repoless_annotation: "manual", repoless_cached: false },
        { name: "bar", arch: "x86_64", repoless_annotation: "manual", repoless_cached: false },
      ]);
    });
    const mockFile = new File(["rpm"], "foo_current_x86_64.rpm");
    await act(async () => {
      await result.current.uploadRpm(mockFile);
    });
    expect(result.current.getRowState({ name: "bar", arch: "x86_64" })).toBe("uploaded_excluded");
    expect(result.current.getRowState({ name: "foo", arch: "x86_64" })).toBe("needs_upload");
    expect(result.current.needsUploadPackages).toEqual(["foo.x86_64"]);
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
    expect(result.current.getRowState({ name: "glibc", arch: "x86_64" })).toBe("needs_upload");
    expect(result.current.getRowState({ name: "glibc", arch: "i686" })).toBe("needs_upload");
    expect(result.current.needsUploadCount).toBe(2);
  });

  describe.each([
    { label: "the matched package first", matchedFirst: true },
    { label: "the matched package second", matchedFirst: false },
  ])("two packages that join to one name.arch, $label", ({ matchedFirst }) => {
    // `custom-tool.x86` for `noarch` and `custom-tool` for `x86.noarch`
    // both spell `custom-tool.x86.noarch`.
    const matched = { name: "custom-tool.x86", arch: "noarch" };
    const other = { name: "custom-tool", arch: "x86.noarch" };
    const entries = (uploaded: boolean) => {
      const m = {
        ...matched,
        repoless_annotation: "manual",
        repoless_cached: uploaded,
        uploaded,
      };
      const o = { ...other, repoless_annotation: "manual", repoless_cached: false };
      return matchedFirst ? [m, o] : [o, m];
    };
    const response = {
      uploaded: 1,
      matched: "custom-tool.x86.noarch",
      matched_name: matched.name,
      matched_arch: matched.arch,
      status: "matched",
      generation: 1,
    };

    it("credits only the matched package, before and after a refetch", async () => {
      mockFetch.mockResolvedValueOnce({ ok: true, json: async () => response });
      const { result } = renderHook(() => useRpmUpload());
      act(() => result.current.initFromBackend(entries(false)));
      expect(result.current.needsUploadCount).toBe(2);

      await act(async () => {
        await result.current.uploadRpm(new File(["rpm"], "custom-tool.rpm"));
      });
      expect(result.current.getRowState(matched)).toBe("uploaded_excluded");
      expect(result.current.getRowState(other)).toBe("needs_upload");
      expect(result.current.needsUploadCount).toBe(1);
      expect(result.current.needsUploadPackages).toEqual(["custom-tool.x86.noarch"]);

      act(() => result.current.initFromBackend(entries(true)));
      expect(result.current.getRowState(matched)).toBe("uploaded_excluded");
      expect(result.current.getRowState(other)).toBe("needs_upload");
      expect(result.current.needsUploadCount).toBe(1);
    });

    it("removes the other package's upload by its own name and arch", async () => {
      const { result } = renderHook(() => useRpmUpload());
      act(() => result.current.initFromBackend(entries(true)));
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 404,
        statusText: "Not Found",
        json: async () => ({ error: "no uploaded RPM" }),
      });
      await expect(
        act(async () => {
          await result.current.removeUpload(other);
        }),
      ).rejects.toThrow("Remove upload failed (404)");
      expect(mockFetch).toHaveBeenLastCalledWith(
        "/api/upload-rpm/custom-tool/x86.noarch",
        expect.objectContaining({ method: "DELETE" }),
      );
      expect(result.current.getRowState(matched)).toBe("uploaded_excluded");

      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: async () => ({ status: "removed", generation: 2 }),
      });
      await act(async () => {
        await result.current.removeUpload(matched);
      });
      expect(mockFetch).toHaveBeenLastCalledWith(
        "/api/upload-rpm/custom-tool.x86/noarch",
        expect.objectContaining({ method: "DELETE" }),
      );
      expect(result.current.getRowState(matched)).toBe("needs_upload");
      expect(result.current.getRowState(other)).toBe("needs_upload");
    });

    it("credits no package from a response without the matched name and arch", async () => {
      const { matched_name: _n, matched_arch: _a, ...joinedOnly } = response;
      mockFetch.mockResolvedValueOnce({ ok: true, json: async () => joinedOnly });
      const { result } = renderHook(() => useRpmUpload());
      act(() => result.current.initFromBackend(entries(false)));
      await act(async () => {
        await result.current.uploadRpm(new File(["rpm"], "custom-tool.rpm"));
      });
      expect(result.current.getRowState(matched)).toBe("needs_upload");
      expect(result.current.getRowState(other)).toBe("needs_upload");
      expect(result.current.needsUploadCount).toBe(2);
    });
  });

  it("removes a package whose name needs encoding in the request path", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({ status: "removed", generation: 1 }),
    });
    const { result } = renderHook(() => useRpmUpload());
    await act(async () => {
      await result.current.removeUpload({ name: "a/b?c", arch: "noarch" });
    });
    expect(mockFetch).toHaveBeenCalledWith(
      "/api/upload-rpm/a%2Fb%3Fc/noarch",
      expect.objectContaining({ method: "DELETE" }),
    );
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
        result.current.uploadRpm(mockFile),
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
      result.current.uploadRpm(mockFile),
    ).rejects.toThrow("already staged");
    expect(result.current.getRowState({ name: "nginx", arch: "x86_64" })).toBe("needs_upload");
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
    await expect(result.current.removeUpload({ name: "nginx", arch: "x86_64" })).rejects.toThrow(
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
      .removeUpload({ name: "nginx", arch: "x86_64" })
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
      result.current.uploadRpm(mockFile),
    ).rejects.toThrow("Upload failed (502): Bad Gateway");
  });

  it("uploadFiles posts every file past a refusal and reports what the server made of each", async () => {
    mockFetch
      .mockResolvedValueOnce({
        ok: true,
        json: async () => ({
          uploaded: 1,
          matched: "bar.x86_64",
          matched_name: "bar",
          matched_arch: "x86_64",
          status: "matched",
          generation: 3,
        }),
      })
      .mockResolvedValueOnce({
        ok: false,
        status: 413,
        statusText: "",
        json: async () => ({ error: "failed to read stream" }),
      })
      .mockResolvedValueOnce({ ok: true, json: async () => unmatchedResponse });
    const { result } = renderHook(() => useRpmUpload());
    act(() => {
      result.current.initFromBackend([
        { name: "foo", arch: "x86_64", repoless_annotation: "manual", repoless_cached: false },
        { name: "bar", arch: "x86_64", repoless_annotation: "manual", repoless_cached: false },
      ]);
    });
    const a = new File(["rpm"], "foo_current_x86_64.rpm");
    const b = new File(["rpm"], "b-1-1.el9.x86_64.rpm");
    const c = new File(["rpm"], "download.rpm");
    let batch: Awaited<ReturnType<typeof result.current.uploadFiles>> = {
      outcomes: [],
      generation: null,
    };
    const onAccepted = vi.fn();
    await act(async () => {
      batch = await result.current.uploadFiles([a, b, c], onAccepted);
    });
    expect(mockFetch).toHaveBeenCalledTimes(3);
    // Each accepted file's generation, as it answered and before the next
    // file was sent; the refused file has none.
    expect(onAccepted.mock.calls).toEqual([[3], [4]]);
    expect(onAccepted.mock.invocationCallOrder[0]).toBeLessThan(
      mockFetch.mock.invocationCallOrder[1],
    );
    // The highest generation an accepted file answered with.
    expect(batch.generation).toBe(4);
    expect(batch.outcomes).toEqual([
      { file: a, status: "matched", matched: "bar.x86_64" },
      { file: b, status: "refused", message: "Upload failed (413): failed to read stream" },
      { file: c, status: "unmatched" },
    ]);
    expect(result.current.getRowState({ name: "bar", arch: "x86_64" })).toBe("uploaded_excluded");
    expect(result.current.getRowState({ name: "foo", arch: "x86_64" })).toBe("needs_upload");
  });

  it("uploadFiles reports a request that never reached the server", async () => {
    mockFetch.mockRejectedValueOnce(new TypeError("Failed to fetch"));
    const { result } = renderHook(() => useRpmUpload());
    const a = new File(["rpm"], "a-1-1.el9.x86_64.rpm");
    let batch: Awaited<ReturnType<typeof result.current.uploadFiles>> = {
      outcomes: [],
      generation: 0,
    };
    await act(async () => {
      batch = await result.current.uploadFiles([a]);
    });
    expect(batch.outcomes).toEqual([
      { file: a, status: "refused", message: "Failed to fetch" },
    ]);
    // Nothing reached the server, so no view is out of date.
    expect(batch.generation).toBeNull();
  });
});
