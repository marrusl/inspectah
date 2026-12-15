import { describe, it, expect, beforeEach, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import { useState } from "react";
import {
  DEFAULT_SECTION,
  initialSectionFromHash,
  useSectionHistory,
} from "../useSectionHistory";

/** The section the app shows, driven by the hook as the apps drive it. */
function useHarness(known: readonly string[] | null) {
  const [section, setSection] = useState(initialSectionFromHash);
  useSectionHistory(section, setSection, known);
  return { section, setSection };
}

/** Go back or forward the way the browser does: hash first, then popstate. */
function traverse(hash: string) {
  window.history.replaceState(null, "", hash || window.location.pathname);
  window.dispatchEvent(new PopStateEvent("popstate"));
}

const KNOWN = ["packages", "config", "units"];

beforeEach(() => {
  window.history.replaceState(null, "", "/");
});

describe("initialSectionFromHash", () => {
  it("opens the section a pasted #<section> URL names", () => {
    window.history.replaceState(null, "", "/#units");
    expect(initialSectionFromHash()).toBe("units");
  });

  it("opens the default section with no hash", () => {
    expect(initialSectionFromHash()).toBe(DEFAULT_SECTION);
  });
});

describe("useSectionHistory", () => {
  it("records the first section in place, adding no history entry", () => {
    const before = window.history.length;
    renderHook(() => useHarness(KNOWN));
    expect(window.location.hash).toBe("#packages");
    expect(window.history.length).toBe(before);
  });

  it("adds one history entry per section change", () => {
    const push = vi.spyOn(window.history, "pushState");
    const { result } = renderHook(() => useHarness(KNOWN));
    act(() => result.current.setSection("config"));
    act(() => result.current.setSection("units"));
    expect(push.mock.calls.map((c) => c[2])).toEqual(["#config", "#units"]);
    expect(window.location.hash).toBe("#units");
    push.mockRestore();
  });

  it("follows Back and Forward without adding entries of its own", () => {
    const { result } = renderHook(() => useHarness(KNOWN));
    act(() => result.current.setSection("config"));
    const push = vi.spyOn(window.history, "pushState");

    act(() => traverse("#packages"));
    expect(result.current.section).toBe("packages");
    act(() => traverse("#config"));
    expect(result.current.section).toBe("config");
    expect(push).not.toHaveBeenCalled();
    push.mockRestore();
  });

  it("follows a hash typed into the address bar", () => {
    const { result } = renderHook(() => useHarness(KNOWN));
    act(() => {
      window.history.replaceState(null, "", "#units");
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    expect(result.current.section).toBe("units");
  });

  it("goes to the default section when history reaches an entry with no hash", () => {
    window.history.replaceState(null, "", "/#config");
    const { result } = renderHook(() => useHarness(KNOWN));
    const push = vi.spyOn(window.history, "pushState");
    act(() => traverse(""));
    expect(result.current.section).toBe(DEFAULT_SECTION);
    expect(window.location.hash).toBe("#packages");
    // Forward must survive: a push here would cut it off.
    expect(push).not.toHaveBeenCalled();
    push.mockRestore();
  });

  it("replaces an unknown section from the URL with the default, in place", () => {
    window.history.replaceState(null, "", "/#no_such_section");
    const push = vi.spyOn(window.history, "pushState");
    const { result, rerender } = renderHook(
      ({ known }) => useHarness(known),
      { initialProps: { known: null as readonly string[] | null } },
    );
    // Until the section list loads, the URL's section is taken as given.
    expect(result.current.section).toBe("no_such_section");
    rerender({ known: KNOWN });
    expect(result.current.section).toBe(DEFAULT_SECTION);
    expect(window.location.hash).toBe("#packages");
    expect(push).not.toHaveBeenCalled();
    push.mockRestore();
  });

  it("ignores Back to an unknown section by showing the default", () => {
    const { result } = renderHook(() => useHarness(KNOWN));
    act(() => result.current.setSection("config"));
    const push = vi.spyOn(window.history, "pushState");
    act(() => traverse("#bogus"));
    expect(result.current.section).toBe(DEFAULT_SECTION);
    expect(push).not.toHaveBeenCalled();
    push.mockRestore();
  });

  it("keeps pushing after a Back to the section already shown", () => {
    const { result } = renderHook(() => useHarness(KNOWN));
    act(() => traverse("#packages"));
    const push = vi.spyOn(window.history, "pushState");
    act(() => result.current.setSection("units"));
    expect(push).toHaveBeenCalledTimes(1);
    push.mockRestore();
  });
});

describe("useSectionHistory, Back to an entry with no hash while on the default", () => {
  it("writes the default's hash in place and keeps pushing afterwards", () => {
    const { result } = renderHook(() => useHarness(KNOWN));
    act(() => traverse(""));
    expect(window.location.hash).toBe("#packages");
    const push = vi.spyOn(window.history, "pushState");
    act(() => result.current.setSection("config"));
    expect(push).toHaveBeenCalledTimes(1);
    push.mockRestore();
  });
});
