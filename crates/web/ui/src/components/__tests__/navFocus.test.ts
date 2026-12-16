/**
 * The number-key focus retry: it waits for the active section's sidebar
 * link to leave a collapsed group, and gives way to anything newer that
 * happens between its tries.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { focusActiveNavItem } from "../navFocus";

/** Animation frame callbacks held back until `nextFrame` runs one. */
let heldFrames: FrameRequestCallback[] = [];

/** Run the frames scheduled so far, but not the ones they schedule. */
function nextFrame() {
  const frames = heldFrames;
  heldFrames = [];
  for (const frame of frames) frame(performance.now());
}

/** The active section's link, inside a collapsed (hidden) subnav. */
function renderCollapsedNav() {
  document.body.innerHTML = `
    <nav aria-label="Section navigation">
      <section id="storage-subnav" hidden>
        <a href="#storage" aria-current="page">Mount points</a>
      </section>
    </nav>
    <input aria-label="Search all sections" />
    <button type="button">Elsewhere</button>
  `;
  return {
    link: document.querySelector<HTMLElement>("a")!,
    input: document.querySelector<HTMLElement>("input")!,
    button: document.querySelector<HTMLElement>("button")!,
    expand: () => document.getElementById("storage-subnav")!.removeAttribute("hidden"),
  };
}

beforeEach(() => {
  heldFrames = [];
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
    heldFrames.push(cb);
    return heldFrames.length;
  });
});

afterEach(() => {
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
});

describe("focusActiveNavItem", () => {
  it("focuses the link once its group shows it", () => {
    const { link, expand } = renderCollapsedNav();
    focusActiveNavItem(5);
    expect(link).not.toHaveFocus();
    expand();
    nextFrame();
    expect(link).toHaveFocus();
  });

  it("leaves focus in a text field that took it after an unsuccessful try", () => {
    const { input, expand } = renderCollapsedNav();
    focusActiveNavItem(5);
    input.focus();
    expand();
    nextFrame();
    expect(input).toHaveFocus();
    expect(heldFrames).toHaveLength(0);
  });

  it("leaves focus on any other element that took it after an unsuccessful try", () => {
    const { button, expand } = renderCollapsedNav();
    focusActiveNavItem(5);
    button.focus();
    expand();
    nextFrame();
    expect(button).toHaveFocus();
  });

  it("still retries when focus fell to the body", () => {
    const { link, button, expand } = renderCollapsedNav();
    button.focus();
    focusActiveNavItem(5);
    button.blur();
    expand();
    nextFrame();
    expect(link).toHaveFocus();
  });

  it("stops when a modal opens between tries", () => {
    const { link, expand } = renderCollapsedNav();
    focusActiveNavItem(5);
    const modal = document.createElement("div");
    modal.setAttribute("aria-modal", "true");
    document.body.append(modal);
    expand();
    nextFrame();
    expect(link).not.toHaveFocus();
    expect(heldFrames).toHaveLength(0);
  });

  it("stops when the request is cancelled by a newer navigation", () => {
    const { link, expand } = renderCollapsedNav();
    const cancel = focusActiveNavItem(5);
    cancel();
    expand();
    nextFrame();
    expect(link).not.toHaveFocus();
  });

  it("gives up after its last frame", () => {
    const { link, expand } = renderCollapsedNav();
    focusActiveNavItem(2);
    nextFrame();
    nextFrame();
    expect(heldFrames).toHaveLength(0);
    expand();
    expect(link).not.toHaveFocus();
  });
});
