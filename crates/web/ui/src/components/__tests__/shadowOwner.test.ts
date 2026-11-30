import { decidedRow, recordedDropIn } from "../../test-utils/recordedRows";
import { describe, it, expect } from "vitest";
import { resolveShadowOwner, buildShadowOwners } from "../shadowOwner";
import type {
  ConfigFileEntry,
  DropInDecisionDto,
  TriageTag,
} from "../../api/types";

const TRIAGE: TriageTag = {
  triage: { mode: "single_host", site: null },
  primary_reason: "service_drop_in_present",
  annotations: [],
};

const DROPIN_PATH = "/etc/systemd/system/sshd.service.d/override.conf";

function configEntry(overrides: Partial<ConfigFileEntry> = {}): ConfigFileEntry {
  return {
    path: DROPIN_PATH,
    kind: "unowned",
    category: "other",
    content: "",
    rpm_va_flags: null,
    package: null,
    diff_against_rpm: null,
    disposition: { kind: "informational" },
    aggregate: null,
    ...overrides,
  };
}

function dropin(overrides: Partial<DropInDecisionDto> = {}): DropInDecisionDto {
  return {
    ...recordedDropIn(),
    unit: "sshd.service",
    path: DROPIN_PATH,
    triage: TRIAGE,
    ...decidedRow(true),
    config_paths: [overrides.path ?? DROPIN_PATH],
    ...overrides,
  };
}

describe("resolveShadowOwner", () => {
  it("returns null for an entry that owns its own decision", () => {
    expect(
      resolveShadowOwner(
        configEntry({ disposition: { kind: "decided", include: true, edited: false } }),
        [dropin()],
      ),
    ).toBeNull();
  });

  it("names the Systemd units owner and routes to it by its row key", () => {
    const owner = resolveShadowOwner(
      configEntry({ shadowed_by: "units" }),
      [dropin()],
    );
    expect(owner).not.toBeNull();
    expect(owner!.label).toBe("Controlled in Systemd units");
    expect(owner!.target).toEqual({
      sectionId: "units",
      itemId: `["dropin","${DROPIN_PATH}"]`,
    });
  });

  it("reports the drop-in owner's own include state", () => {
    const included = resolveShadowOwner(
      configEntry({ shadowed_by: "units" }),
      [dropin({ ...decidedRow(true) })],
    );
    expect(included!.state).toEqual({ text: "Owner included", included: true });

    const excluded = resolveShadowOwner(
      configEntry({ shadowed_by: "units" }),
      [dropin({ ...decidedRow(false) })],
    );
    expect(excluded!.state).toEqual({
      text: "Owner excluded",
      included: false,
    });
  });

  it("joins on the exact path, not a prefix", () => {
    const owner = resolveShadowOwner(
      configEntry({ shadowed_by: "units" }),
      [dropin({ path: `${DROPIN_PATH}.bak` })],
    );
    // Label still names the owning surface — the shadow is real — but there
    // is no row to route to or report state for.
    expect(owner!.target).toBeNull();
    expect(owner!.state).toBeNull();
  });

  it("joins an ostree scan's relative path through the drop-in's config_paths", () => {
    // The server compares by destination, so the absolute drop-in shadows
    // the relative config row and lists that row's spelling.
    const relative = DROPIN_PATH.slice(1);
    const owner = resolveShadowOwner(
      configEntry({ path: relative, shadowed_by: "units" }),
      [dropin({ config_paths: [relative] })],
    );
    expect(owner!.target).toEqual({
      sectionId: "units",
      itemId: `["dropin","${DROPIN_PATH}"]`,
    });
    // The drop-in's own path alone does not join a row it does not list.
    expect(
      resolveShadowOwner(configEntry({ path: relative, shadowed_by: "units" }), [
        dropin({ config_paths: [] }),
      ])!.target,
    ).toBeNull();
  });

  it("explains where the decision went", () => {
    const services = resolveShadowOwner(
      configEntry({ shadowed_by: "units" }),
      [dropin()],
    );
    expect(services!.explanation).toBe(
      "The Systemd units row for this same path carries the file into the image. Decide it there.",
    );
  });
});

describe("buildShadowOwners", () => {
  it("keys owners by config path and skips unshadowed entries", () => {
    const owners = buildShadowOwners(
      [
        { level: "plain", advisories: [], entry: configEntry({ shadowed_by: "units" }), triage: TRIAGE },
        { level: "plain", advisories: [], entry: configEntry({ path: "/etc/hosts" }), triage: TRIAGE },
      ],
      [dropin()],
    );
    expect([...owners.keys()]).toEqual([DROPIN_PATH]);
  });
});
