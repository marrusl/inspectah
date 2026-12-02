import { describe, it, expect } from "vitest";
import { buildAggregateSearchSections } from "../../AggregateApp";
import type { AggregateSection, AggregateViewResponse } from "../../../api/types";
import { aggregate3View, recordedRow, softwareView } from "./recordedRows";

// The recorded fleets (convergence spec § 9.4): the software fleet's
// language environments and unmanaged files carry the section metadata
// the server sends, and the aggregate-3 fleet's units carry none.

/** `sectionId` of `view`, cut to the one recorded row whose key holds `key`. */
function sectionWith(
  view: AggregateViewResponse,
  sectionId: string,
  key: string,
): AggregateSection {
  const section = view.sections.find((s) => s.id === sectionId);
  if (!section) throw new Error(`no ${sectionId} section in the recording`);
  return {
    id: section.id,
    display_name: section.display_name,
    items: [recordedRow(view, sectionId, key)],
  };
}

function searchText(section: AggregateSection): string {
  const [result] = buildAggregateSearchSections([section]);
  expect(result.id).toBe(section.id);
  expect(result.items).toHaveLength(1);
  return result.items[0].searchable_text;
}

describe("buildAggregateSearchSections", () => {
  it("includes a language environment's metadata in its search text", () => {
    const section = sectionWith(softwareView, "language_packages", "/opt/app/venv");
    expect(section.items![0].section_metadata).toMatchObject({
      kind: "language_env",
      ecosystem: "pip",
      manifest_basis: "requirements.txt",
    });
    const text = searchText(section);
    expect(text).toContain("pip");
    expect(text).toContain("/opt/app/venv");
    expect(text).toContain("flask");
    expect(text).toContain("requests");
    expect(text).toContain("requirements.txt");
  });

  it("includes an unmanaged file's metadata in its search text", () => {
    const section = sectionWith(softwareView, "unmanaged_files", "/opt/app/server");
    expect(section.items![0].section_metadata).toMatchObject({
      kind: "unmanaged_file",
      file_type: "elf_binary",
    });
    const text = searchText(section);
    expect(text).toContain("/opt/app/server");
    expect(text).toContain("elf_binary");
  });

  it("falls back to the display name when a row has no metadata", () => {
    const section = sectionWith(softwareView, "language_packages", "/opt/web");
    delete section.items![0].section_metadata;
    expect(searchText(section)).toContain("npm:/opt/web");
  });

  it("does not add to the search text of a section with no metadata", () => {
    const section = sectionWith(aggregate3View, "units", "httpd.service");
    expect(section.items![0].section_metadata).toBeUndefined();
    expect(searchText(section)).toBe("httpd.service");
  });
});
