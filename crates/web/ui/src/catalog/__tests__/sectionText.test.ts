import { describe, expect, it } from "vitest";
import {
  SECTION_EMPTY_STATES,
  STORAGE_INTRO,
  sectionName,
  subsectionName,
} from "../sectionText";
import type { SectionGroupMeta } from "../../api/types";

const RECORDED_GROUPS = import.meta.glob<{ default: SectionGroupMeta[] }>(
  "../../__tests__/fixtures/system-tuning/*.groups.json",
  { eager: true },
);

describe("sectionText", () => {
  it("resolves every new section and group name", () => {
    expect(sectionName("storage")).toBe("Mount points");
    expect(sectionName("var_directories")).toBe("/var directories");
    expect(subsectionName("storage", { id: "fstab" })).toBe("fstab entries");
    expect(subsectionName("storage", { id: "mounted" })).toBe("Mounted at scan time");
    expect(subsectionName("storage", { id: "lvm" })).toBe("LVM volumes");
    expect(subsectionName("storage", { id: "credentials" })).toBe("Mount credentials");
  });

  it("prefers its own text over the server's, then the server's, then the id", () => {
    expect(sectionName("storage", "Storage")).toBe("Mount points");
    expect(sectionName("network", "Network")).toBe("Network");
    expect(sectionName("unknown_section")).toBe("unknown_section");
    expect(
      subsectionName("network", { id: "connections", display_name: "Connections" }),
    ).toBe("Connections");
    expect(subsectionName("network", { id: "proxy" })).toBe("proxy");
  });

  it("holds the intro line and the per-section empty texts", () => {
    expect(STORAGE_INTRO).toBe(
      "Read-only: how the scanned host mounted its filesystems, for planning the deployment. Nothing here needs a decision.",
    );
    expect(SECTION_EMPTY_STATES.storage).toEqual({
      zero_drift: {
        title: "No mounts recorded",
        body: "This snapshot records no fstab entries, mounted filesystems or LVM volumes.",
      },
      data_unavailable: {
        title: "Storage data unavailable",
        body: "This snapshot has no storage data.",
      },
    });
    expect(SECTION_EMPTY_STATES.var_directories).toEqual({
      zero_drift: {
        title: "No /var directories recorded",
        body: "No /var directory records in this snapshot.",
      },
      data_unavailable: {
        title: "Storage data unavailable",
        body: "This snapshot has no storage data.",
      },
    });
  });

  it("names every section the recorded groups send without a label", () => {
    const files = Object.entries(RECORDED_GROUPS);
    expect(files.length).toBeGreaterThan(0);
    for (const [file, mod] of files) {
      for (const group of mod.default) {
        for (const section of group.sections) {
          if (section.label !== undefined) continue;
          expect(sectionName(section.id), `${file}: ${section.id}`).not.toBe(section.id);
        }
      }
    }
  });
});
