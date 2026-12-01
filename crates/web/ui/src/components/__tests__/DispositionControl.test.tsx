import { describe, it, expect, vi } from "vitest";
import { createRef } from "react";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {
  DispositionControl,
  fleetCountText,
  hasDispositionNotes,
  type DispositionControlHandle,
} from "../DispositionControl";
import {
  aggregate3View,
  fleetRowsView,
  recordedRow,
} from "../aggregate/__tests__/recordedRows";
import {
  decidedRow,
  lockedRow,
  recordedConfig,
  recordedDropIn,
  recordedPackage,
  recordedLanguageEnv,
} from "../../test-utils/recordedRows";
import { catalogLabel, catalogSentence } from "../../catalog/catalog";
import type { ItemId } from "../../api/types";

const ITEM: ItemId = { kind: "Package", key: { name: "localtool", arch: "x86_64" } };

function renderControl(
  fields: Pick<
    Parameters<typeof DispositionControl>[0],
    "disposition" | "level" | "advisories"
  >,
  extra: Partial<Parameters<typeof DispositionControl>[0]> = {},
) {
  const onChange = vi.fn();
  const user = userEvent.setup();
  const utils = render(
    <DispositionControl
      {...fields}
      itemId={ITEM}
      label="Toggle row"
      pending={false}
      onChange={onChange}
      {...extra}
    />,
  );
  return { onChange, user, ...utils };
}

describe("DispositionControl", () => {
  it("offers a switch on a decided row, checked by its include", async () => {
    const { onChange, user } = renderControl(decidedRow(true));
    const sw = screen.getByRole("checkbox", { name: "Toggle row" });
    expect(sw).toBeChecked();
    await user.click(sw);
    expect(onChange).toHaveBeenCalledWith(false, false);
  });

  it("includes a plain excluded row with no acknowledgement", async () => {
    const { onChange, user } = renderControl(decidedRow(false));
    await user.click(screen.getByRole("checkbox", { name: "Toggle row" }));
    expect(onChange).toHaveBeenCalledWith(true, false);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("disables the switch while a request is pending", () => {
    renderControl(decidedRow(true), { pending: true });
    expect(screen.getByRole("checkbox", { name: "Toggle row" })).toBeDisabled();
  });

  it("shows a lock with its catalog reason, and no switch, on a locked row", () => {
    const locked = lockedRow();
    renderControl(locked);
    expect(screen.queryByRole("checkbox")).toBeNull();
    expect(screen.getByTestId("disposition-lock")).toHaveTextContent(
      catalogLabel("incompatible_service", "reason"),
    );
    expect(screen.getByTestId("disposition-reason")).toHaveTextContent(
      catalogSentence({ kind: "incompatible_service" }),
    );
  });

  it("shows neither a switch nor a lock on an informational row", () => {
    const row = recordedConfig("shadowed");
    renderControl({ disposition: row.entry.disposition, level: row.level, advisories: row.advisories });
    expect(screen.queryByRole("checkbox")).toBeNull();
    expect(screen.queryByTestId("disposition-lock")).toBeNull();
    expect(hasDispositionNotes(row.entry.disposition, row.advisories)).toBe(false);
  });

  it("shows a decided row's default reason from the catalog", () => {
    const env = recordedLanguageEnv();
    renderControl({ disposition: env.disposition, level: env.level, advisories: env.advisories });
    expect(screen.getByTestId("disposition-reason-label")).toHaveTextContent("Low confidence");
    const reason = screen.getByTestId("disposition-reason");
    expect(reason).toHaveTextContent(catalogSentence({ kind: "low_confidence" }));
    // The switch is described by the reason.
    const sw = screen.getByRole("checkbox", { name: "Toggle row" });
    const described = (sw.getAttribute("aria-describedby") ?? "").split(" ");
    expect(described.some((id) => document.getElementById(id)?.contains(reason))).toBe(true);
  });

  it("lists carry advisories under the heading Advisories, each with its sentence", () => {
    const shadow = recordedDropIn("full_shadow");
    renderControl({ disposition: shadow.disposition, level: shadow.level, advisories: shadow.advisories });
    const list = screen.getByRole("list", { name: "Advisories" });
    const items = within(list).getAllByRole("listitem");
    expect(items).toHaveLength(1);
    expect(items[0]).toHaveTextContent(catalogLabel("full_shadow"));
    expect(items[0]).toHaveTextContent(catalogSentence({ key: "full_shadow" }));
  });

  it("lists an informational row's stored advisory with its rationale", () => {
    const row = recordedConfig("advisory");
    renderControl({ disposition: row.entry.disposition, level: row.level, advisories: row.advisories });
    const list = screen.getByRole("list", { name: "Advisories" });
    const advisory = row.entry.disposition.kind === "informational" ? row.entry.disposition.advisory : undefined;
    expect(within(list).getByRole("listitem")).toHaveTextContent(catalogLabel("modernization"));
    expect(within(list).getByRole("listitem")).toHaveTextContent(advisory?.rationale ?? "missing");
  });

  it("opens the confirmation for a warn include and acknowledges only from it", async () => {
    const pkg = recordedPackage("localtool");
    const { onChange, user } = renderControl({
      disposition: pkg.entry.disposition,
      level: pkg.level,
      advisories: pkg.advisories,
    });
    const sw = screen.getByRole("checkbox", { name: "Toggle row" });
    await user.click(sw);
    expect(onChange).not.toHaveBeenCalled();
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveTextContent(catalogSentence({ kind: "unknown_provenance" }));
    await user.click(within(dialog).getByRole("button", { name: "Include in image" }));
    expect(onChange).toHaveBeenCalledWith(true, true);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("sends nothing when the warn confirmation is cancelled", async () => {
    const pkg = recordedPackage("localtool");
    const { onChange, user } = renderControl({
      disposition: pkg.entry.disposition,
      level: pkg.level,
      advisories: pkg.advisories,
    });
    await user.click(screen.getByRole("checkbox", { name: "Toggle row" }));
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(onChange).not.toHaveBeenCalled();
    expect(screen.getByRole("checkbox", { name: "Toggle row" })).toHaveFocus();
  });

  it("uses the row's own confirmation wording when given", async () => {
    const pkg = recordedPackage("localtool");
    const { user } = renderControl(
      { disposition: pkg.entry.disposition, level: pkg.level, advisories: pkg.advisories },
      { confirmation: { title: "Include this thing?", body: <p>Because.</p> } },
    );
    await user.click(screen.getByRole("checkbox", { name: "Toggle row" }));
    expect(screen.getByRole("dialog", { name: "Include this thing?" })).toHaveTextContent("Because.");
  });

  it("excludes a warn row without asking", async () => {
    const pkg = recordedPackage("localtool");
    const { onChange, user } = renderControl({
      disposition: { ...pkg.entry.disposition, include: true } as typeof pkg.entry.disposition,
      level: pkg.level,
      advisories: pkg.advisories,
    });
    await user.click(screen.getByRole("checkbox", { name: "Toggle row" }));
    expect(onChange).toHaveBeenCalledWith(false, false);
  });

  it("lets the row request the switch's change, the confirmation included", () => {
    const pkg = recordedPackage("localtool");
    const ref = createRef<DispositionControlHandle>();
    const onChange = vi.fn();
    render(
      <DispositionControl
        ref={ref}
        disposition={pkg.entry.disposition}
        level={pkg.level}
        advisories={pkg.advisories}
        label="Toggle row"
        pending={false}
        onChange={onChange}
      />,
    );
    act(() => ref.current?.requestChange());
    expect(onChange).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("shows a fleet row's hosts, its includes and its edits, as the server counts them", () => {
    // The recorded twenty-host fleet: jq on every host, a leaf on fifteen,
    // three of those included by an edit.
    const jq = recordedRow(fleetRowsView, "packages", "jq");
    renderControl(jq, { fleet: jq.prevalence });
    expect(screen.getByTestId("disposition-fleet")).toHaveTextContent(
      "on 20/20, included on 15, 3 by an edit",
    );
  });

  it("shows the counts as percents of the fleet in the percent display", () => {
    const jq = recordedRow(fleetRowsView, "packages", "jq");
    expect(fleetCountText(jq.prevalence, "percent")).toBe(
      "on 100%, included on 75%, 3 by an edit",
    );
    const httpd = recordedRow(aggregate3View, "packages", "httpd");
    expect(fleetCountText(httpd.prevalence, "percent")).toBe("on 67%, included on 67%");
  });

  it("leaves the edit clause out when no host edited the row", () => {
    // The recorded aggregate-3 fleet: httpd on two hosts of three, untouched.
    const httpd = recordedRow(aggregate3View, "packages", "httpd");
    expect(fleetCountText(httpd.prevalence)).toBe("on 2/3, included on 2");
  });
});
