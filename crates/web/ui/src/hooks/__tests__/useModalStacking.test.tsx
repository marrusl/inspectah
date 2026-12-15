/**
 * `useModalStacking`'s lifecycle against PatternFly's real Modal: it leaves
 * a single dialog to PatternFly, leaves Popper portals alone, keeps the
 * newest dialog the only one reachable when the one underneath renders
 * again, lets the scroll lock go with the last dialog, and stops acting
 * once its owner unmounts.
 */
import { describe, it, expect, vi, afterEach } from "vitest";
import { act, render } from "@testing-library/react";
import { Modal, ModalBody, ModalHeader } from "@patternfly/react-core";
import { useModalStacking } from "../useModalStacking";

const BACKDROP_OPEN_CLASS = "pf-v6-c-backdrop__open";

function Stacking() {
  useModalStacking();
  return null;
}

function Dialog({ name, note = "" }: { name: string; note?: string }) {
  return (
    <Modal isOpen onClose={() => {}} aria-labelledby={`${name}-title`}>
      <ModalHeader title={name} labelId={`${name}-title`} />
      <ModalBody>{note}</ModalBody>
    </Modal>
  );
}

/** The page, the hook's owner when `stacking`, and the dialogs named. */
function Page({
  stacking = true,
  dialogs,
  note = "",
}: {
  stacking?: boolean;
  dialogs: string[];
  note?: string;
}) {
  return (
    <>
      <main data-testid="page">page</main>
      {stacking && <Stacking />}
      {dialogs.map((name) => (
        <Dialog key={name} name={name} note={name === dialogs[0] ? note : ""} />
      ))}
    </>
  );
}

/** Rounds of tasks to wait: a Modal renders again once mounted. */
const SETTLE_ROUNDS = 3;

/** Let React's follow-up renders and the observers' callbacks run. */
async function settle() {
  for (let i = 0; i < SETTLE_ROUNDS; i++) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
}

/** The body child holding the dialog named `name`. */
function bodyChildOf(name: string): Element {
  const title = document.getElementById(`${name}-title`);
  if (!title) throw new Error(`no dialog ${name}`);
  let el: Element = title;
  while (el.parentElement !== document.body) el = el.parentElement!;
  return el;
}

const pageChild = (container: HTMLElement) => container;

/**
 * Every `aria-hidden` and scroll lock write made while `run` runs, as
 * `[method, args]`, in order.
 */
async function writesDuring(run: () => Promise<void>): Promise<string[]> {
  const writes: string[] = [];
  const set = Element.prototype.setAttribute;
  const remove = Element.prototype.removeAttribute;
  const add = DOMTokenList.prototype.add;
  vi.spyOn(Element.prototype, "setAttribute").mockImplementation(function (
    this: Element,
    name: string,
    value: string,
  ) {
    if (name === "aria-hidden") writes.push(`set ${value}`);
    return set.call(this, name, value);
  });
  vi.spyOn(Element.prototype, "removeAttribute").mockImplementation(function (
    this: Element,
    name: string,
  ) {
    if (name === "aria-hidden") writes.push("remove");
    return remove.call(this, name);
  });
  vi.spyOn(DOMTokenList.prototype, "add").mockImplementation(function (
    this: DOMTokenList,
    ...tokens: string[]
  ) {
    if (tokens.includes(BACKDROP_OPEN_CLASS)) writes.push("lock");
    return add.apply(this, tokens);
  });
  try {
    await run();
  } finally {
    vi.restoreAllMocks();
  }
  return writes;
}

afterEach(() => {
  document.body.classList.remove(BACKDROP_OPEN_CLASS);
});

describe("useModalStacking", () => {
  it("makes no write of its own while a single dialog opens, renders and closes", async () => {
    const scenario = (stacking: boolean) => async () => {
      const { container, rerender, unmount } = render(
        <Page stacking={stacking} dialogs={["one"]} />,
      );
      await settle();
      rerender(<Page stacking={stacking} dialogs={["one"]} note="again" />);
      await settle();
      rerender(<Page stacking={stacking} dialogs={[]} />);
      await settle();
      unmount();
      container.remove();
    };
    const patternflyAlone = await writesDuring(scenario(false));
    const withHook = await writesDuring(scenario(true));
    expect(withHook).toEqual(patternflyAlone);
  });

  it("leaves the page to PatternFly while a single dialog is open", async () => {
    // PatternFly's own writes already match what the hook would write, so
    // only a change the hook watches, made after they settle, shows
    // whether it acts on a single dialog.
    const { container } = render(<Page dialogs={["one"]} />);
    await settle();
    expect(pageChild(container)).toHaveAttribute("aria-hidden", "true");

    pageChild(container).removeAttribute("aria-hidden");
    await settle();
    expect(pageChild(container)).not.toHaveAttribute("aria-hidden");

    const sibling = document.createElement("div");
    try {
      document.body.appendChild(sibling);
      await settle();
      expect(sibling).not.toHaveAttribute("aria-hidden");
    } finally {
      sibling.remove();
    }
  });

  it("leaves a Popper portal alone when one opens over stacked dialogs", async () => {
    // A menu or tooltip opened from the newest dialog portals to the body
    // after PatternFly's last write; hiding it would hide the menu the
    // operator is using.
    render(<Page dialogs={["under", "over"]} />);
    await settle();
    const popper = document.createElement("div");
    popper.setAttribute("data-popper-placement", "bottom");
    try {
      document.body.appendChild(popper);
      await settle();
      expect(popper).not.toHaveAttribute("aria-hidden");
      expect(bodyChildOf("over")).not.toHaveAttribute("aria-hidden");
    } finally {
      popper.remove();
    }
  });

  it("keeps the newest dialog reachable when the one underneath renders again", async () => {
    const { container, rerender } = render(<Page dialogs={["under", "over"]} />);
    await settle();
    rerender(<Page dialogs={["under", "over"]} note="rendered again" />);
    await settle();
    expect(bodyChildOf("over")).not.toHaveAttribute("aria-hidden");
    expect(bodyChildOf("under")).toHaveAttribute("aria-hidden", "true");
    expect(pageChild(container)).toHaveAttribute("aria-hidden", "true");
  });

  it("gives the dialog underneath back on close, and lets the scroll lock go with the last", async () => {
    const { container, rerender } = render(<Page dialogs={["under", "over"]} />);
    await settle();

    rerender(<Page dialogs={["under"]} />);
    await settle();
    expect(bodyChildOf("under")).not.toHaveAttribute("aria-hidden");
    expect(pageChild(container)).toHaveAttribute("aria-hidden", "true");
    expect(document.body).toHaveClass(BACKDROP_OPEN_CLASS);

    rerender(<Page dialogs={[]} />);
    await settle();
    expect(pageChild(container)).not.toHaveAttribute("aria-hidden");
    expect(document.body).not.toHaveClass(BACKDROP_OPEN_CLASS);
  });

  it("acts no more once its owner unmounts", async () => {
    const { rerender } = render(<Page dialogs={["under", "over"]} />);
    await settle();
    rerender(<Page stacking={false} dialogs={["under", "over"]} />);
    await settle();
    const writes = await writesDuring(async () => {
      rerender(<Page stacking={false} dialogs={["under", "over"]} note="rendered again" />);
      await settle();
    });
    // PatternFly alone, as the hook works around: the render of the dialog
    // underneath hides the newer one, and nothing undoes it.
    expect(bodyChildOf("over")).toHaveAttribute("aria-hidden", "true");
    expect(writes).not.toContain("remove");

    // A body child added with both dialogs still open is not hidden: the
    // observer of the body's children has stopped too.
    const sibling = document.createElement("div");
    try {
      document.body.appendChild(sibling);
      await settle();
      expect(sibling).not.toHaveAttribute("aria-hidden");
    } finally {
      sibling.remove();
    }
  });
});
