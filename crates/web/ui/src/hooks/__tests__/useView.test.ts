import { recordedBaselineSummary } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, waitFor, act } from "@testing-library/react";
import { useView } from "../useView";
import type { ViewResponse } from "../../api/types";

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

beforeEach(() => {
  vi.restoreAllMocks();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("useView", () => {
  it("returns loading initially", () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(
      () => new Promise(() => {}), // never resolves
    );
    const { result } = renderHook(() => useView());
    expect(result.current.loading).toBe(true);
    expect(result.current.data).toBeNull();
    expect(result.current.error).toBeNull();
  });

  it("returns data on success", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue({
      ok: true,
      json: () => Promise.resolve(MOCK_VIEW),
    } as Response);

    const { result } = renderHook(() => useView());
    await waitFor(() => expect(result.current.loading).toBe(false));

    expect(result.current.data).toEqual(MOCK_VIEW);
    expect(result.current.error).toBeNull();
  });

  it("returns error on failure", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue({
      ok: false,
      status: 500,
      json: () => Promise.resolve({ error: "server error" }),
    } as unknown as Response);

    const { result } = renderHook(() => useView());
    await waitFor(() => expect(result.current.loading).toBe(false));

    expect(result.current.data).toBeNull();
    expect(result.current.error).toBeTruthy();
  });

  it("refetch triggers a new fetch", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue({
      ok: true,
      json: () => Promise.resolve(MOCK_VIEW),
    } as Response);

    const { result } = renderHook(() => useView());
    await waitFor(() => expect(result.current.loading).toBe(false));

    expect(fetchSpy).toHaveBeenCalledTimes(1);

    act(() => {
      result.current.refetch();
    });

    await waitFor(() => expect(fetchSpy).toHaveBeenCalledTimes(2));
  });

  it("publish shows a view at once, and a fetch already out cannot replace it", async () => {
    let answer: (view: ViewResponse) => void = () => {};
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(
      () =>
        new Promise((resolve) => {
          answer = (view) =>
            resolve({
              ok: true,
              json: () => Promise.resolve(view),
            } as Response);
        }),
    );

    const { result } = renderHook(() => useView());
    const published = { ...MOCK_VIEW, generation: 5 };
    act(() => {
      result.current.publish(published);
    });
    expect(result.current.data).toEqual(published);
    expect(result.current.loading).toBe(false);

    await act(async () => answer({ ...MOCK_VIEW, generation: 4 }));
    expect(result.current.data).toEqual(published);
    expect(result.current.loading).toBe(false);
    expect(fetchSpy).toHaveBeenCalledTimes(1);
  });

  it("an older publish arriving after a newer fetch leaves the newer view shown", async () => {
    const answers = holdFetches();
    const { result } = renderHook(() => useView());
    await act(async () => answers[0]({ ...MOCK_VIEW, generation: 42 }));

    act(() => result.current.invalidate());
    await waitFor(() => expect(answers).toHaveLength(2));
    const newer = { ...MOCK_VIEW, generation: 43, containerfile_preview: "43" };
    await act(async () => answers[1](newer));
    expect(result.current.data).toEqual(newer);

    act(() => {
      result.current.publish({ ...MOCK_VIEW, generation: 42 });
    });
    expect(result.current.data).toEqual(newer);
  });

  // A refused repo op's recovery reaches the view through `invalidate`
  // (App passes MainContent `onViewUpdate={() => view.invalidate()}`), as
  // the next op's update does, so the two fetches can answer either way
  // round.
  it("an older fetch answering after a newer one leaves the newer view shown", async () => {
    const answers = holdFetches();
    const { result } = renderHook(() => useView());
    await act(async () => answers[0]({ ...MOCK_VIEW, generation: 9 }));

    act(() => result.current.invalidate());
    await waitFor(() => expect(answers).toHaveLength(2));
    act(() => result.current.invalidate());
    await waitFor(() => expect(answers).toHaveLength(3));

    const newer = { ...MOCK_VIEW, generation: 11, containerfile_preview: "11" };
    await act(async () => answers[2](newer));
    await act(async () =>
      answers[1]({ ...MOCK_VIEW, generation: 10, containerfile_preview: "10" }),
    );
    expect(result.current.data).toEqual(newer);
    expect(result.current.loading).toBe(false);
  });

  it("a newer fetch answering after a publish replaces the published view", async () => {
    const answers = holdFetches();
    const { result } = renderHook(() => useView());
    await act(async () => answers[0]({ ...MOCK_VIEW, generation: 41 }));

    act(() => result.current.invalidate());
    await waitFor(() => expect(answers).toHaveLength(2));
    act(() => {
      result.current.publish({ ...MOCK_VIEW, generation: 42 });
    });

    const newer = { ...MOCK_VIEW, generation: 43, containerfile_preview: "43" };
    await act(async () => answers[1](newer));
    expect(result.current.data).toEqual(newer);
    expect(result.current.loading).toBe(false);
  });

  it("at an equal generation, a fetch started before the last fetch or publish does not replace it", async () => {
    const answers = holdFetches();
    const { result } = renderHook(() => useView());
    await act(async () => answers[0]({ ...MOCK_VIEW, generation: 7 }));

    act(() => result.current.invalidate());
    await waitFor(() => expect(answers).toHaveLength(2));
    const published = {
      ...MOCK_VIEW,
      generation: 7,
      containerfile_preview: "published",
    };
    act(() => {
      result.current.publish(published);
    });

    await act(async () =>
      answers[1]({
        ...MOCK_VIEW,
        generation: 7,
        containerfile_preview: "fetched",
      }),
    );
    expect(result.current.data).toEqual(published);
  });

  // A change the server answered at generation 2 (an RPM removal) is on
  // screen from the page's own state. A view requested before it, at
  // generation 1, must not bring the old state back, even when the
  // refetch after the change failed and that late view is all there is.
  it("a view older than a change's generation never replaces the view on screen or clears the fetch error", async () => {
    const { answers, fail } = holdFetchesOrFail();
    const { result } = renderHook(() => useView());
    const shown = { ...MOCK_VIEW, generation: 0, containerfile_preview: "0" };
    await act(async () => answers[0](shown));

    act(() => result.current.invalidate());
    await waitFor(() => expect(answers).toHaveLength(2));
    act(() => result.current.invalidateAt(2));
    await waitFor(() => expect(answers).toHaveLength(3));
    await act(async () => fail[2]());
    expect(result.current.error).toBeTruthy();

    await act(async () =>
      answers[1]({ ...MOCK_VIEW, generation: 1, containerfile_preview: "1" }),
    );
    expect(result.current.data).toEqual(shown);
    expect(result.current.error).toBeTruthy();
    expect(result.current.loading).toBe(false);
  });

  it("a view at a change's generation or later is shown", async () => {
    const answers = holdFetches();
    const { result } = renderHook(() => useView());
    await act(async () => answers[0]({ ...MOCK_VIEW, generation: 0 }));

    act(() => result.current.invalidateAt(2));
    await waitFor(() => expect(answers).toHaveLength(2));
    const fresh = { ...MOCK_VIEW, generation: 2, containerfile_preview: "2" };
    await act(async () => answers[1](fresh));
    expect(result.current.data).toEqual(fresh);
  });

  it("publish cannot show a view older than a change's generation", async () => {
    const answers = holdFetches();
    const { result } = renderHook(() => useView());
    const shown = { ...MOCK_VIEW, generation: 0 };
    await act(async () => answers[0](shown));

    act(() => result.current.invalidateAt(3));
    act(() => {
      result.current.publish({ ...MOCK_VIEW, generation: 2 });
    });
    expect(result.current.data).toEqual(shown);
  });
});

/**
 * Hold every view request; `answers[i]` answers the i-th one and
 * `fail[i]` refuses it with a 500.
 */
function holdFetchesOrFail(): {
  answers: ((view: ViewResponse) => void)[];
  fail: (() => void)[];
} {
  const answers: ((view: ViewResponse) => void)[] = [];
  const fail: (() => void)[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(
    () =>
      new Promise((resolve) => {
        answers.push((view) =>
          resolve({
            ok: true,
            json: () => Promise.resolve(view),
          } as Response),
        );
        fail.push(() =>
          resolve({
            ok: false,
            status: 500,
            json: () => Promise.resolve({ error: "internal error" }),
          } as unknown as Response),
        );
      }),
  );
  return { answers, fail };
}

/** Hold every view request; `answers[i]` answers the i-th one. */
function holdFetches(): ((view: ViewResponse) => void)[] {
  const answers: ((view: ViewResponse) => void)[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(
    () =>
      new Promise((resolve) => {
        answers.push((view) =>
          resolve({
            ok: true,
            json: () => Promise.resolve(view),
          } as Response),
        );
      }),
  );
  return answers;
}
