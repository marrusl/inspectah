import "@testing-library/jest-dom";
import { beforeEach } from "vitest";
import { resetAutosaveState } from "./api/autosaveState";

// The apps open the section the URL's hash names and record every section
// change in it. jsdom keeps one URL per test file, so each test starts from
// a URL with no hash, as a fresh page load would.
beforeEach(() => {
  window.history.replaceState(null, "", "/");
});

// The page's save state lives in a module, which a page load starts empty.
// Each test starts the same way.
beforeEach(() => {
  resetAutosaveState();
});

// Mock window.matchMedia for jsdom (used by ContainerfilePanel auto-collapse)
Object.defineProperty(window, "matchMedia", {
  writable: true,
  value: (query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  }),
});

// jsdom does not implement scrollIntoView, which every reveal calls (often
// from an animation frame, where a missing method surfaces as an unhandled
// error after the test that scheduled it). Tests that assert on scrolling
// spy on this baseline with vi.spyOn and restore it afterwards.
if (typeof Element.prototype.scrollIntoView !== "function") {
  Element.prototype.scrollIntoView = function scrollIntoView() {};
}
