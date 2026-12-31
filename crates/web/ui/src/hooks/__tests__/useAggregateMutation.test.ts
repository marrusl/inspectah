import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, act, waitFor } from "@testing-library/react";
import { useAggregateMutation } from "../useAggregateMutation";
import type { AggregateViewResponse, RefinementOp } from "../../api/types";
import namesDifferJson from "../../__tests__/fixtures/system-tuning/kernel-arguments-aggregate-names-differ.refusal.json";

const MOCK_AGGREGATE_VIEW: AggregateViewResponse = {
  generation: 1,
  autosave: { state: "none" },
  can_undo: true,
  can_redo: false,
  containerfile_preview: "FROM ubi9\n",
  session_is_sensitive: false,
  stats: {},
  batch_exclude_targets: {},
  fcontext_rules: [],
  repo_files: [],
  summary: {
    host_count: 3,
    actionable_variant_items: [],
    variants_without_picker: {},
    leaf_authority_hosts: null,
    leaf_total_hosts: null,
  },
  sections: [],
  repo_groups: [],
  repo_conflict_count: 0,
  machine_state: [],
  machine_state_steps: [],
  machine_state_notices: [],
  users_groups: [],
  not_carried_packages: [],
  not_carried_notice: null,
  sysctl: { state: "aggregate" },
};

const MOCK_AGGREGATE_VIEW_2: AggregateViewResponse = {
  ...MOCK_AGGREGATE_VIEW,
  generation: 2,
};

beforeEach(() => {
  vi.restoreAllMocks();
});

afterEach(() => {
  vi.restoreAllMocks();
});

/** Build a fetch mock that routes by URL. */
function mockFetch(routes: Record<string, () => Promise<Response>>) {
  return vi.spyOn(globalThis, "fetch").mockImplementation((input) => {
    const url = typeof input === "string" ? input : input.toString();
    for (const [pattern, handler] of Object.entries(routes)) {
      if (url.includes(pattern)) return handler();
    }
    return Promise.resolve({
      ok: false,
      status: 404,
      json: () => Promise.resolve({ error: "not found" }),
    } as unknown as Response);
  });
}

describe("useAggregateMutation", () => {
  it("calls applyOp then re-fetches aggregate view", async () => {
    mockFetch({
      "/api/op": () =>
        Promise.resolve({
          ok: true,
          json: () => Promise.resolve({}), // ignored
        } as Response),
      "/api/aggregate/view": () =>
        Promise.resolve({
          ok: true,
          json: () => Promise.resolve(MOCK_AGGREGATE_VIEW),
        } as Response),
    });

    const onViewUpdate = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() =>
      useAggregateMutation(onViewUpdate, onError),
    );

    const op: RefinementOp = {
      op: "ExcludePackage",
      target: { name: "httpd", arch: "x86_64" },
    };

    act(() => {
      result.current.mutate(op);
    });

    await waitFor(() =>
      expect(onViewUpdate).toHaveBeenCalledWith(MOCK_AGGREGATE_VIEW),
    );
    expect(onError).not.toHaveBeenCalled();
    expect(result.current.lastConfirmedView.current).toBe(MOCK_AGGREGATE_VIEW);
  });

  it("clears queue on mutation failure", async () => {
    mockFetch({
      "/api/op": () =>
        Promise.resolve({
          ok: false,
          status: 500,
          json: () => Promise.resolve({ error: "server error" }),
        } as unknown as Response),
    });

    const onViewUpdate = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() =>
      useAggregateMutation(onViewUpdate, onError),
    );

    act(() => {
      result.current.mutate({
        op: "ExcludePackage",
        target: { name: "httpd", arch: "x86_64" },
      });
    });

    await waitFor(() => expect(onError).toHaveBeenCalled());
    expect(onViewUpdate).not.toHaveBeenCalled();
    expect(result.current.isPending).toBe(false);
  });

  it("holds lastConfirmedView on refetch failure", async () => {
    let aggregateCallCount = 0;
    mockFetch({
      "/api/op": () =>
        Promise.resolve({
          ok: true,
          json: () => Promise.resolve({}),
        } as Response),
      "/api/aggregate/view": () => {
        aggregateCallCount++;
        if (aggregateCallCount === 1) {
          // First refetch fails
          return Promise.resolve({
            ok: false,
            status: 500,
            json: () => Promise.resolve({ error: "view unavailable" }),
          } as unknown as Response);
        }
        // Retry succeeds
        return Promise.resolve({
          ok: true,
          json: () => Promise.resolve(MOCK_AGGREGATE_VIEW),
        } as Response);
      },
    });

    const onViewUpdate = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() =>
      useAggregateMutation(onViewUpdate, onError),
    );

    act(() => {
      result.current.mutate({
        op: "ExcludePackage",
        target: { name: "httpd", arch: "x86_64" },
      });
    });

    // Refetch fails — refetchError set, no onViewUpdate
    await waitFor(() => expect(result.current.refetchError).toBeTruthy());
    expect(onViewUpdate).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();

    // Retry succeeds
    await act(async () => {
      await result.current.retry();
    });

    expect(result.current.refetchError).toBeNull();
    expect(onViewUpdate).toHaveBeenCalledWith(MOCK_AGGREGATE_VIEW);
    expect(result.current.lastConfirmedView.current).toBe(MOCK_AGGREGATE_VIEW);
  });

  it("queues mutations sequentially", async () => {
    const callOrder: string[] = [];

    mockFetch({
      "/api/op": () => {
        callOrder.push("op");
        return Promise.resolve({
          ok: true,
          json: () => Promise.resolve({}),
        } as Response);
      },
      "/api/aggregate/view": () => {
        callOrder.push("aggregate");
        return Promise.resolve({
          ok: true,
          json: () =>
            Promise.resolve(
              callOrder.filter((c) => c === "aggregate").length === 1
                ? MOCK_AGGREGATE_VIEW
                : MOCK_AGGREGATE_VIEW_2,
            ),
        } as Response);
      },
    });

    const onViewUpdate = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() =>
      useAggregateMutation(onViewUpdate, onError),
    );

    act(() => {
      result.current.mutate({
        op: "ExcludePackage",
        target: { name: "httpd", arch: "x86_64" },
      });
      result.current.mutate({
        op: "ExcludePackage",
        target: { name: "nginx", arch: "x86_64" },
      });
    });

    await waitFor(() => expect(onViewUpdate).toHaveBeenCalledTimes(2));

    // Each op is followed by a aggregate refetch: op, aggregate, op, aggregate
    expect(callOrder).toEqual(["op", "aggregate", "op", "aggregate"]);
  });

  it("calls undo endpoint then re-fetches aggregate view", async () => {
    const fetchSpy = mockFetch({
      "/api/undo": () =>
        Promise.resolve({
          ok: true,
          json: () => Promise.resolve({}),
        } as Response),
      "/api/aggregate/view": () =>
        Promise.resolve({
          ok: true,
          json: () => Promise.resolve(MOCK_AGGREGATE_VIEW),
        } as Response),
    });

    const onViewUpdate = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() =>
      useAggregateMutation(onViewUpdate, onError),
    );

    act(() => {
      result.current.undo();
    });

    await waitFor(() =>
      expect(onViewUpdate).toHaveBeenCalledWith(MOCK_AGGREGATE_VIEW),
    );
    expect(fetchSpy).toHaveBeenCalledWith("/api/undo", expect.any(Object));
  });

  it("calls redo endpoint then re-fetches aggregate view", async () => {
    const fetchSpy = mockFetch({
      "/api/redo": () =>
        Promise.resolve({
          ok: true,
          json: () => Promise.resolve({}),
        } as Response),
      "/api/aggregate/view": () =>
        Promise.resolve({
          ok: true,
          json: () => Promise.resolve(MOCK_AGGREGATE_VIEW),
        } as Response),
    });

    const onViewUpdate = vi.fn();
    const onError = vi.fn();
    const { result } = renderHook(() =>
      useAggregateMutation(onViewUpdate, onError),
    );

    act(() => {
      result.current.redo();
    });

    await waitFor(() =>
      expect(onViewUpdate).toHaveBeenCalledWith(MOCK_AGGREGATE_VIEW),
    );
    expect(fetchSpy).toHaveBeenCalledWith("/api/redo", expect.any(Object));
  });

  it("resolves an op to whether the server applied or refused it, and hands a refused op to onError", async () => {
    // The fleet's refusal of an edit naming another argument, recorded
    // through the router (`kernel_arguments_aggregate_ops`).
    const { _status: status, ...refusal } = namesDifferJson;
    let refuse = true;
    mockFetch({
      "/api/op": () =>
        Promise.resolve(
          refuse
            ? ({
                ok: false,
                status,
                json: () => Promise.resolve(refusal),
              } as unknown as Response)
            : ({ ok: true, json: () => Promise.resolve({}) } as Response),
        ),
      "/api/aggregate/view": () =>
        Promise.resolve({
          ok: true,
          json: () => Promise.resolve(MOCK_AGGREGATE_VIEW),
        } as Response),
    });
    const onError = vi.fn();
    const { result } = renderHook(() => useAggregateMutation(vi.fn(), onError));
    const edit: RefinementOp = {
      op: "EditVariant",
      target: {
        item_id: { kind: "KernelArgument", key: { name: "hugepages" } },
        content: "nosmt",
        based_on: null,
      },
    };

    let outcome: string | undefined;
    await act(async () => {
      outcome = await result.current.mutate(edit);
    });
    expect(outcome).toBe("refused");
    expect(onError).toHaveBeenCalledTimes(1);
    const [err, op] = onError.mock.calls[0];
    expect(op).toBe(edit);
    expect((err as Error).message).toBe(
      "Type only hugepages, once or more, as a kernel command line writes it.",
    );

    refuse = false;
    await act(async () => {
      outcome = await result.current.mutate(edit);
    });
    expect(outcome).toBe("applied");
    expect(onError).toHaveBeenCalledTimes(1);
  });

  const EXCLUDE_ALL = "/api/batch-toggle/config";

  /** Routes the queue's requests, recording each POST in `sent`. */
  function serve(sent: string[], answers: Record<string, () => Response | Promise<Response>>) {
    const ok = (body: unknown) => ({ ok: true, json: () => Promise.resolve(body) }) as Response;
    const route = (path: string) => () => {
      sent.push(path);
      return Promise.resolve(answers[path]?.() ?? ok({}));
    };
    mockFetch({
      "/api/op": route("/api/op"),
      "/api/reset": route("/api/reset"),
      [EXCLUDE_ALL]: route(EXCLUDE_ALL),
      "/api/aggregate/view": () => {
        const answer = answers["/api/aggregate/view"]?.();
        return Promise.resolve(answer ?? ok(MOCK_AGGREGATE_VIEW_2));
      },
    });
  }
  const refusal = (status: number, error: string) =>
    ({ ok: false, status, json: () => Promise.resolve({ error }) }) as unknown as Response;
  const EXCLUDE: RefinementOp = {
    op: "ExcludePackage",
    target: { name: "httpd", arch: "x86_64" },
  };

  it("sends a reset after the op in flight, then shows the view after both", async () => {
    const sent: string[] = [];
    serve(sent, {});
    const onViewUpdate = vi.fn();
    const { result } = renderHook(() => useAggregateMutation(onViewUpdate, vi.fn()));
    let outcome: string | undefined;
    await act(async () => {
      void result.current.mutate(EXCLUDE);
      outcome = await result.current.reset();
    });
    expect(sent).toEqual(["/api/op", "/api/reset"]);
    expect(outcome).toBe("applied");
    expect(onViewUpdate).toHaveBeenLastCalledWith(MOCK_AGGREGATE_VIEW_2);
  });

  it.each([
    ["is refused", "/api/op", "refused"],
    ["is applied but its refresh fails", "/api/aggregate/view", "applied"],
  ])("still sends a queued reset when the op in flight %s", async (_, failing, firstOutcome) => {
    // The first op's `failing` request is held until another op and the
    // reset are queued behind it, then fails.
    const sent: string[] = [];
    let fail: (() => void) | undefined;
    serve(sent, {
      [failing]: () => {
        if (fail !== undefined) {
          return { ok: true, json: () => Promise.resolve(MOCK_AGGREGATE_VIEW_2) } as Response;
        }
        return new Promise<Response>((resolve) => {
          fail = () => resolve(refusal(500, "down"));
        });
      },
    });
    const onViewUpdate = vi.fn();
    const { result } = renderHook(() => useAggregateMutation(onViewUpdate, vi.fn()));
    let queued: Promise<string>[] = [];
    act(() => {
      queued = [
        result.current.mutate(EXCLUDE),
        result.current.mutate(EXCLUDE),
        result.current.reset(),
      ];
    });
    await waitFor(() => expect(fail).toBeDefined());
    expect(sent).toEqual(["/api/op"]);

    await act(async () => {
      fail!();
      await Promise.all(queued);
    });
    expect(await Promise.all(queued)).toEqual([firstOutcome, "dropped", "applied"]);
    expect(sent).toEqual(["/api/op", "/api/reset"]);
    expect(onViewUpdate).toHaveBeenLastCalledWith(MOCK_AGGREGATE_VIEW_2);
    expect(result.current.refetchError).toBeNull();
  });

  it("keeps a failed refresh on record while a later op is refused, until a refresh works", async () => {
    let viewDown = true;
    let refuse = false;
    const ok = { ok: true, json: () => Promise.resolve(MOCK_AGGREGATE_VIEW_2) } as Response;
    serve([], {
      "/api/op": () => (refuse ? refusal(409, "no") : ok),
      "/api/aggregate/view": () => (viewDown ? refusal(500, "down") : ok),
    });
    const { result } = renderHook(() => useAggregateMutation(vi.fn(), vi.fn()));
    await act(async () => void (await result.current.mutate(EXCLUDE)));
    expect(result.current.refetchError).toBe("down");

    refuse = true;
    await act(async () => expect(await result.current.mutate(EXCLUDE)).toBe("refused"));
    expect(result.current.refetchError).toBe("down");

    viewDown = false;
    await act(async () => result.current.retry());
    await act(async () => expect(await result.current.mutate(EXCLUDE)).toBe("refused"));
    expect(result.current.refetchError).toBeNull();
  });

  describe("Exclude all", () => {
    it("waits for the change in flight, and a reset waits for it", async () => {
      const sent: string[] = [];
      const held: Record<string, () => void> = {};
      const hold = (path: string) => () =>
        new Promise<Response>((resolve) => {
          held[path] = () => resolve({ ok: true, json: () => Promise.resolve({}) } as Response);
        });
      serve(sent, { "/api/op": hold("/api/op"), [EXCLUDE_ALL]: hold(EXCLUDE_ALL) });
      const onViewUpdate = vi.fn();
      const { result } = renderHook(() => useAggregateMutation(onViewUpdate, vi.fn()));
      let done: Promise<unknown> | undefined;
      act(() => {
        void result.current.mutate(EXCLUDE);
        void result.current.excludeAll("config");
        done = result.current.reset();
      });
      await waitFor(() => expect(held["/api/op"]).toBeDefined());
      expect(sent).toEqual(["/api/op"]);
      await act(async () => held["/api/op"]());
      await waitFor(() => expect(held[EXCLUDE_ALL]).toBeDefined());
      expect(sent).toEqual(["/api/op", EXCLUDE_ALL]);
      // The answer is the single-host view: only the fleet's own is shown.
      expect(onViewUpdate.mock.calls).toEqual([[MOCK_AGGREGATE_VIEW_2]]);
      await act(async () => {
        held[EXCLUDE_ALL]();
        await done;
      });
      expect(sent).toEqual(["/api/op", EXCLUDE_ALL, "/api/reset"]);
    });

    it("rejects with the refusal, which the page is told of, and drops what waited", async () => {
      const sent: string[] = [];
      serve(sent, { [EXCLUDE_ALL]: () => refusal(422, "nothing to change: all excluded") });
      const onError = vi.fn();
      const { result } = renderHook(() => useAggregateMutation(vi.fn(), onError));
      await act(async () => {
        const excluded = result.current.excludeAll("config");
        const behind = result.current.mutate(EXCLUDE);
        await expect(excluded).rejects.toMatchObject({ status: 422 });
        expect(await behind).toBe("dropped");
      });
      expect(sent).toEqual([EXCLUDE_ALL]);
      expect(onError).toHaveBeenCalledTimes(1);
      expect(onError.mock.calls[0][0]).toMatchObject({ status: 422 });
    });

    it("rejects when an earlier refusal dropped it, never sent", async () => {
      const sent: string[] = [];
      serve(sent, { "/api/op": () => refusal(409, "no") });
      const { result } = renderHook(() => useAggregateMutation(vi.fn(), vi.fn()));
      await act(async () => {
        void result.current.mutate(EXCLUDE);
        await expect(result.current.excludeAll("config")).rejects.toThrow();
      });
      expect(sent).toEqual(["/api/op"]);
    });
  });

  describe("RPM changes", () => {
    /** An upload or a removal, held until `answer` or `refuse` is called. */
    function held() {
      let answer: (value: string) => void = () => {};
      let refuse: (err: Error) => void = () => {};
      const send = vi.fn(
        () =>
          new Promise<string>((resolve, reject) => {
            answer = resolve;
            refuse = reject;
          }),
      );
      return { send, answer: (v: string) => answer(v), refuse: (e: Error) => refuse(e) };
    }

    it("runs between the changes around it, each with the view after it", async () => {
      const sent: string[] = [];
      serve(sent, {});
      const onViewUpdate = vi.fn();
      const { result } = renderHook(() => useAggregateMutation(onViewUpdate, vi.fn()));
      const rpm = held();
      let answer: Promise<string>;
      act(() => {
        void result.current.mutate(EXCLUDE);
        answer = result.current.changeRpms(rpm.send);
        void result.current.reset();
      });
      await waitFor(() => expect(rpm.send).toHaveBeenCalledTimes(1));
      expect(sent).toEqual(["/api/op"]);
      expect(onViewUpdate).toHaveBeenCalledTimes(1);
      expect(result.current.isPending).toBe(true);
      await act(async () => {
        rpm.answer("matched");
        await answer;
      });
      await waitFor(() => expect(result.current.isPending).toBe(false));
      await expect(answer!).resolves.toBe("matched");
      expect(sent).toEqual(["/api/op", "/api/reset"]);
      expect(onViewUpdate).toHaveBeenCalledTimes(3);
    });

    it("hands its refusal to the caller alone, and drops nothing behind it", async () => {
      const sent: string[] = [];
      serve(sent, {});
      const onError = vi.fn();
      const { result } = renderHook(() => useAggregateMutation(vi.fn(), onError));
      const rpm = held();
      let answer: Promise<string>;
      let change: Promise<string>;
      act(() => {
        answer = result.current.changeRpms(rpm.send);
        change = result.current.mutate(EXCLUDE);
      });
      await act(async () => {
        rpm.refuse(new Error("wrong package"));
        await expect(answer).rejects.toThrow("wrong package");
        await change;
      });
      await expect(change!).resolves.toBe("applied");
      expect(sent).toEqual(["/api/op"]);
      expect(onError).not.toHaveBeenCalled();
    });

    it("still answers when only the refresh after it failed, and sends what is behind it", async () => {
      const sent: string[] = [];
      let views = 0;
      serve(sent, {
        "/api/aggregate/view": () =>
          ++views === 1
            ? refusal(500, "down")
            : ({ ok: true, json: async () => MOCK_AGGREGATE_VIEW_2 } as Response),
      });
      const { result } = renderHook(() => useAggregateMutation(vi.fn(), vi.fn()));
      const messages: (string | null)[] = [];
      await act(async () => {
        const answer = result.current.changeRpms(async () => "matched");
        const change = result.current.mutate(EXCLUDE);
        await expect(answer).resolves.toBe("matched");
        messages.push(await change);
      });
      expect(messages).toEqual(["applied"]);
      expect(result.current.refetchError).toBeNull();

      views = 0;
      await act(async () => void (await result.current.changeRpms(async () => "matched")));
      expect(result.current.refetchError).toBe("down");
    });

    it("is sent although a change ahead of it is refused", async () => {
      serve([], { "/api/op": () => refusal(422, "no") });
      const { result } = renderHook(() => useAggregateMutation(vi.fn(), vi.fn()));
      await act(async () => {
        void result.current.mutate(EXCLUDE);
        await expect(result.current.changeRpms(async () => "matched")).resolves.toBe("matched");
      });
    });
  });

  describe("Retry", () => {
    const json = (body: unknown) =>
      ({ ok: true, json: () => Promise.resolve(body) }) as Response;

    /**
     * A hook whose first change was applied and its refresh failed with
     * "down". Every later view request is held in `held` until answered,
     * and `sent` lists the requests other than those for the view.
     */
    async function afterFailedRefresh(answers: Parameters<typeof serve>[1] = {}) {
      const sent: string[] = [];
      const held: ((response: Response) => void)[] = [];
      let hold = false;
      serve(sent, {
        "/api/op": () => (hold && answers["/api/op"]?.()) || json({}),
        "/api/aggregate/view": () =>
          hold
            ? new Promise<Response>((resolve) => held.push(resolve))
            : refusal(500, "down"),
      });
      const onViewUpdate = vi.fn();
      const { result } = renderHook(() => useAggregateMutation(onViewUpdate, vi.fn()));
      await act(async () => void (await result.current.mutate(EXCLUDE)));
      expect(result.current.refetchError).toBe("down");
      hold = true;
      sent.length = 0;
      return { result, sent, held, onViewUpdate };
    }

    it("keeps the message while it runs, until a refresh works", async () => {
      const { result, held, onViewUpdate } = await afterFailedRefresh();
      act(() => void result.current.retry());
      expect(result.current.isPending).toBe(true);
      expect(result.current.refetchError).toBe("down");

      await act(async () => held[0](json(MOCK_AGGREGATE_VIEW_2)));
      expect(result.current.isPending).toBe(false);
      expect(result.current.refetchError).toBeNull();
      expect(onViewUpdate).toHaveBeenLastCalledWith(MOCK_AGGREGATE_VIEW_2);
    });

    it.each([
      ["works", () => json(MOCK_AGGREGATE_VIEW_2), null],
      ["fails", () => refusal(500, "down again"), "down again"],
    ])(
      "that fails still sends a change queued behind it, whose refresh %s",
      async (_, answer, message) => {
        const { result, sent, held } = await afterFailedRefresh();
        let change: Promise<string> | undefined;
        act(() => {
          void result.current.retry();
          change = result.current.mutate(EXCLUDE);
        });
        expect(sent).toEqual([]);
        await act(async () => held[0](refusal(500, "still down")));
        expect(sent).toEqual(["/api/op"]);
        expect(held).toHaveLength(2);

        await act(async () => held[1](answer()));
        await expect(change!).resolves.toBe("applied");
        expect(result.current.refetchError).toBe(message);
      },
    );

    it.each([
      ["works", () => json(MOCK_AGGREGATE_VIEW_2), null],
      ["fails", () => refusal(500, "still down"), "still down"],
    ])("that %s sets the message a refused change leaves", async (_, answer, message) => {
      const { result, sent, held } = await afterFailedRefresh({
        "/api/op": () => refusal(409, "no"),
      });
      let change: Promise<string> | undefined;
      act(() => {
        void result.current.retry();
        change = result.current.mutate(EXCLUDE);
      });
      expect(sent).toEqual([]);
      await act(async () => held[0](answer()));
      await expect(change!).resolves.toBe("refused");
      expect(result.current.refetchError).toBe(message);
    });

    it.each([
      ["works", () => json(MOCK_AGGREGATE_VIEW_2), true],
      ["fails", () => refusal(500, "still down"), false],
    ])("that %s answers whether it did", async (_, answer, refreshed) => {
      const { result, held } = await afterFailedRefresh();
      let retried: Promise<boolean> | undefined;
      act(() => void (retried = result.current.retry()));
      await act(async () => held[0](answer()));
      await expect(retried!).resolves.toBe(refreshed);
    });

    it("clicked twice sends one request at a time, and the last one counts", async () => {
      const { result, held } = await afterFailedRefresh();
      act(() => {
        void result.current.retry();
        void result.current.retry();
      });
      expect(held).toHaveLength(1);
      await act(async () => held[0](refusal(500, "still down")));
      expect(held).toHaveLength(2);
      await act(async () => held[1](json(MOCK_AGGREGATE_VIEW_2)));
      expect(result.current.isPending).toBe(false);
      expect(result.current.refetchError).toBeNull();
    });

    it("is still sent when a change ahead of it is refused", async () => {
      const { result, held } = await afterFailedRefresh({
        "/api/op": () => refusal(409, "no"),
      });
      act(() => {
        void result.current.mutate(EXCLUDE);
        void result.current.retry();
      });
      await waitFor(() => expect(held).toHaveLength(1));
      await act(async () => held[0](json(MOCK_AGGREGATE_VIEW_2)));
      expect(result.current.refetchError).toBeNull();
    });
  });

  it("takes a reset with nothing to undo as done, and refuses any other failure", async () => {
    const sent: string[] = [];
    let answer = refusal(409, "nothing to undo");
    serve(sent, { "/api/reset": () => answer });
    const onError = vi.fn();
    const onViewUpdate = vi.fn();
    const { result } = renderHook(() => useAggregateMutation(onViewUpdate, onError));
    await act(async () => expect(await result.current.reset()).toBe("applied"));
    expect(onViewUpdate).toHaveBeenCalledWith(MOCK_AGGREGATE_VIEW_2);
    expect(onError).not.toHaveBeenCalled();

    answer = refusal(500, "down");
    await act(async () => expect(await result.current.reset()).toBe("refused"));
    expect(onError).toHaveBeenCalledTimes(1);
  });

  it("resolves an op an earlier failure dropped from the queue as dropped, never sent", async () => {
    // The first op is held until the second is queued behind it, then
    // fails: the second never reaches the server.
    let failFirst: () => void = () => {};
    const opBodies: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation((input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      if (!url.includes("/api/op")) {
        return Promise.reject(new Error(`unexpected request to ${url}`));
      }
      opBodies.push(JSON.parse(String(init?.body)));
      return new Promise<Response>((resolve) => {
        failFirst = () =>
          resolve({
            ok: false,
            status: 500,
            json: () => Promise.resolve({ error: "server error" }),
          } as unknown as Response);
      });
    });
    const onError = vi.fn();
    const { result } = renderHook(() => useAggregateMutation(vi.fn(), onError));
    const toggle: RefinementOp = {
      op: "SetInclude",
      target: {
        item_id: { kind: "KernelArgument", key: { name: "nosmt" } },
        include: false,
      },
    };
    const edit: RefinementOp = {
      op: "EditVariant",
      target: {
        item_id: { kind: "KernelArgument", key: { name: "hugepages" } },
        content: "hugepages=32 hugepages=1500",
        based_on: null,
      },
    };

    let first: Promise<string> | undefined;
    let second: Promise<string> | undefined;
    act(() => {
      first = result.current.mutate(toggle);
      second = result.current.mutate(edit);
    });
    await waitFor(() => expect(opBodies).toHaveLength(1));
    await act(async () => {
      failFirst();
      await first;
    });

    await expect(first!).resolves.toBe("refused");
    await expect(second!).resolves.toBe("dropped");
    expect(opBodies).toEqual([{ kind: "Op", ...toggle }]);
    // Only the op the server answered is handed to onError.
    expect(onError).toHaveBeenCalledTimes(1);
    expect(onError.mock.calls[0][1]).toBe(toggle);
  });
});
