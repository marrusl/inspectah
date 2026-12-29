import { recordedBaselineSummary } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, act, waitFor } from "@testing-library/react";
import { useMutation } from "../useMutation";
import type { ViewResponse, RefinementOp } from "../../api/types";

const MOCK_VIEW: ViewResponse = {
  packages: [],
  config_files: [],
  containerfile_preview: "FROM ubi9\n",
  baseline_summary: recordedBaselineSummary(),
  stats: {
    sections: [
      { kind: "package", total: 10, included: 8, excluded: 2, informational: 0 },
      { kind: "config", total: 5, included: 3, excluded: 2, informational: 0 },
    ],
    needs_review_count: 3,
    ops_applied: 1,
    can_undo: true,
    can_redo: false,
  },
  generation: 1,
  autosave: { state: "none" },
  repo_groups: [],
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
  cron_files: [],
  local_timers: [],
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

beforeEach(() => {
  vi.restoreAllMocks();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("useMutation", () => {
  it("calls applyOp and triggers onSuccess", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue({
      ok: true,
      json: () => Promise.resolve(MOCK_VIEW),
    } as Response);

    const onSuccess = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() => useMutation(onSuccess, onError));

    const op: RefinementOp = {
      op: "ExcludePackage",
      target: { name: "httpd", arch: "x86_64" },
    };

    act(() => {
      result.current.mutate(op);
    });

    await waitFor(() =>
      expect(onSuccess).toHaveBeenCalledWith(MOCK_VIEW, "op"),
    );
    expect(onError).not.toHaveBeenCalled();
  });

  it("calls undo endpoint", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue({
      ok: true,
      json: () => Promise.resolve(MOCK_VIEW),
    } as Response);

    const onSuccess = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() => useMutation(onSuccess, onError));

    act(() => {
      result.current.undo();
    });

    await waitFor(() =>
      expect(onSuccess).toHaveBeenCalledWith(MOCK_VIEW, "undo"),
    );
    expect(fetchSpy).toHaveBeenCalledWith("/api/undo", expect.any(Object));
  });

  it("calls redo endpoint", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue({
      ok: true,
      json: () => Promise.resolve(MOCK_VIEW),
    } as Response);

    const onSuccess = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() => useMutation(onSuccess, onError));

    act(() => {
      result.current.redo();
    });

    await waitFor(() =>
      expect(onSuccess).toHaveBeenCalledWith(MOCK_VIEW, "redo"),
    );
    expect(fetchSpy).toHaveBeenCalledWith("/api/redo", expect.any(Object));
  });

  it("clears queue and calls onError on failure", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue({
      ok: false,
      status: 500,
      json: () => Promise.resolve({ error: "fail" }),
    } as unknown as Response);

    const onSuccess = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() => useMutation(onSuccess, onError));

    act(() => {
      result.current.mutate({
        op: "ExcludePackage",
        target: { name: "httpd", arch: "x86_64" },
      });
    });

    await waitFor(() => expect(onError).toHaveBeenCalled());
    expect(onSuccess).not.toHaveBeenCalled();
  });

  it("queues mutations sequentially", async () => {
    let callCount = 0;
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => {
      callCount++;
      return {
        ok: true,
        json: () => Promise.resolve({ ...MOCK_VIEW, generation: callCount }),
      } as Response;
    });

    const onSuccess = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() => useMutation(onSuccess, onError));

    act(() => {
      result.current.mutate({
        op: "ExcludePackage",
        target: { name: "a", arch: "x86_64" },
      });
      result.current.mutate({
        op: "ExcludePackage",
        target: { name: "b", arch: "x86_64" },
      });
    });

    await waitFor(() => expect(onSuccess).toHaveBeenCalledTimes(2));
  });
});
