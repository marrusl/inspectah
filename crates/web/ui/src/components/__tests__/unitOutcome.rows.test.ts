/**
 * What each units row shows, decided on the model before anything renders
 * it (spec § 6.5, § 6.6 items 2 to 7, 9, 10 and 12, § 6.7, § 6.9 rows 1
 * and 2, § 9.3).
 */
import { decidedRow, lockedRow } from "../../test-utils/recordedRows";
import { describe, it, expect } from "vitest";
import { catalogSentence } from "../../catalog/catalog";
import type {
  DeclinedView,
  DropInDecisionDto,
  ManualLinkView,
  MountFindingDto,
  ServiceDecisionDto,
  TriageTag,
  UndeterminedInstallView,
} from "../../api/types";
import {
  GROUP_DESCRIPTIONS,
  QUIET_HOST_SENTENCES,
  causeName,
  defaultTargetPresentation,
  dropinRowPresentation,
  keyFields,
  reportedRowLabels,
  unitRowKeySet,
  unitRowPresentation,
  type UnitRowContext,
} from "../unitOutcome";
import { loadUnitFields } from "../../__tests__/fixtures/systemd-units/load";

const kitchenSink = loadUnitFields("kitchen-sink");
const planted = loadUnitFields("planted");

const httpd = kitchenSink.unit_states.find((r) => r.unit === "httpd.service")!;
const httpdDropin = kitchenSink.unit_dropins.find(
  (d) => d.path === "/etc/systemd/system/httpd.service.d/override.conf",
)!;

/** A triage tag in a bucket, with a primary reason. */
function triage(bucket: string, primary_reason: string): TriageTag {
  return {
    triage: { mode: "single_host", [bucket]: null },
    primary_reason,
    annotations: [],
  } as unknown as TriageTag;
}

const UNKNOWN_ORIGIN = triage("investigate", "service_unknown_origin");
const NON_DEFAULT_STATE = triage("investigate", "service_non_default_state");
const ROUTINE = triage("baseline", "service_unknown_origin");

function unit(over: Partial<ServiceDecisionDto>): ServiceDecisionDto {
  return { ...httpd, ...over };
}

function dropin(over: Partial<DropInDecisionDto>): DropInDecisionDto {
  return { ...httpdDropin, ...over };
}

const NO_KEYS: ReadonlySet<string> = new Set();
const NO_PATHS: ReadonlySet<string> = new Set();

function ctx(over: Partial<UnitRowContext> = {}): UnitRowContext {
  return { groupId: "services", unitRowKeys: NO_KEYS, configPaths: NO_PATHS, ...over };
}

const DECLINED: Record<DeclinedView["renders"], DeclinedView> = {
  fixme: { renders: "fixme", reason: { kind: "tmp_mount_needed" }, commands: [] },
  advisory: { renders: "advisory", reason: { kind: "also_enables", members: ["a.socket"] }, commands: [] },
  omitted: { renders: "omitted", reason: { kind: "timer_unit_not_known" }, commands: [] },
};

describe("the outcome label (§ 6.6 item 2, string 15)", () => {
  const NOT_CARRIED = { text: "Not carried", color: "grey" };

  it.each<DeclinedView["renders"]>(["fixme", "advisory", "omitted"])(
    "labels a declined row Not carried in one colour, whatever comment it renders as: %s",
    (renders) => {
      expect(unitRowPresentation(unit({ declined: DECLINED[renders] }), ctx()).outcome).toEqual(NOT_CARRIED);
    },
  );

  it("gives an undeclined row none, and the default target the same label when declined", () => {
    expect(unitRowPresentation(unit({ declined: undefined }), ctx()).outcome).toBeNull();
    expect(defaultTargetPresentation(planted.default_target!).outcome).toEqual(NOT_CARRIED);
    expect(defaultTargetPresentation(kitchenSink.default_target!).outcome).toBeNull();
  });
});

describe("a unit row's triage badge (§ 6.6 item 3)", () => {
  it("shows no badge for the non-default state reason", () => {
    expect(unitRowPresentation(unit({ triage: NON_DEFAULT_STATE }), ctx()).triageBadge).toBeNull();
  });

  it("shows any other reason as before, coloured by its level", () => {
    expect(unitRowPresentation(unit({ triage: UNKNOWN_ORIGIN }), ctx()).triageBadge).toEqual({
      text: "No package",
      color: "red",
    });
  });

  it("shows no badge for a routine reason, nor on a locked row", () => {
    expect(unitRowPresentation(unit({ triage: ROUTINE }), ctx()).triageBadge).toBeNull();
    expect(
      unitRowPresentation(unit({ triage: UNKNOWN_ORIGIN, ...lockedRow() }), ctx()).triageBadge,
    ).toBeNull();
  });
});

/** Carry advisories a unit row can send, by wire key. */
const NEEDS_UNIT = { key: "target_needs_unit", action: "mask" };
const ALSO_OFF = { key: "also_member_off" };
const READS_UNKNOWN = { key: "instance_reads_unknown" };

describe("notes about a command the row would not get", () => {
  it("drops both notes from an excluded row and keeps its others", () => {
    const row = unit({ ...decidedRow(false), advisories: [ALSO_OFF, NEEDS_UNIT, READS_UNKNOWN] });
    expect(unitRowPresentation(row, ctx()).advisories).toEqual([READS_UNKNOWN]);
  });

  it("keeps both on an included, carried row", () => {
    const row = unit({ ...decidedRow(true), advisories: [ALSO_OFF, NEEDS_UNIT] });
    expect(unitRowPresentation(row, ctx()).advisories).toEqual([ALSO_OFF, NEEDS_UNIT]);
  });
});

describe("one reason per row (§ 6.6 item 4)", () => {
  it("hands the control no advisory on a declined row, which shows its declined text", () => {
    const p = unitRowPresentation(unit({ declined: DECLINED.advisory, advisories: [ALSO_OFF] }), ctx());
    expect(p.advisories).toEqual([]);
  });

  it("hands the control an unlocked, undeclined row's advisories, in the order sent", () => {
    expect(unitRowPresentation(unit({ advisories: [ALSO_OFF, READS_UNKNOWN] }), ctx()).advisories).toEqual([
      ALSO_OFF,
      READS_UNKNOWN,
    ]);
    expect(unitRowPresentation(unit({ advisories: [] }), ctx()).advisories).toEqual([]);
  });

  it("hands the control no advisory on a locked row, whose lock shows its reason", () => {
    const p = unitRowPresentation(unit({ ...lockedRow(), advisories: [ALSO_OFF] }), ctx());
    expect(p.advisories).toEqual([]);
  });
});

describe("a locked unit row (§ 9.3, string 24)", () => {
  it("is locked and not toggleable; its lock is the control's", () => {
    const packagekit = planted.unit_states.find((r) => r.unit === "packagekit.service")!;
    const p = unitRowPresentation(packagekit, ctx());
    expect(p.locked).toBe(true);
    expect(p.toggleable).toBe(false);
  });

  it("names an unlocked row's switch Toggle <unit>", () => {
    const p = unitRowPresentation(unit(decidedRow(true)), ctx());
    expect(p.locked).toBe(false);
    expect(p.toggleable).toBe(true);
    expect(p.toggleLabel).toBe("Toggle httpd.service");
  });
});

describe("Also= members link to their own row (§ 6.6 item 5)", () => {
  it("links a member with a unit row and leaves one without as code", () => {
    const cups = kitchenSink.unit_states.find((r) => r.unit === "cups.service")!;
    const p = unitRowPresentation(cups, ctx({ unitRowKeys: unitRowKeySet(keyFields(kitchenSink)) }));
    expect(p.alsoMembers).toEqual([
      { unit: "cups.socket", state: "not enabled on the host", linked: true },
      { unit: "cups.path", state: "enabled on the host", linked: false },
    ]);
  });

  it("holds every unit row's key, and no other row's", () => {
    const keyed = keyFields(planted);
    const keys = unitRowKeySet(keyed);
    expect([...keys].sort()).toEqual([...new Set(keyed.unitStates.map((k) => k.rowKey))].sort());
  });
});

describe("required_config paths link to their config row (§ 6.6 item 7)", () => {
  it("links a path config_files holds, leaves the rest as code, and data paths plain", () => {
    const p = unitRowPresentation(
      unit({ required_config: ["/etc/a.conf", "/etc/b.conf"], data_paths: ["/etc/a.conf", "/var/lib/x"] }),
      ctx({ configPaths: new Set(["/etc/a.conf"]) }),
    );
    expect(p.requiredConfig).toEqual([
      { path: "/etc/a.conf", linked: true },
      { path: "/etc/b.conf", linked: false },
    ]);
    expect(p.dataPaths).toEqual([
      { path: "/etc/a.conf", linked: false },
      { path: "/var/lib/x", linked: false },
    ]);
  });
});

describe("the package word (§ 6.6 item 9)", () => {
  it("shows the package, else the fragment word", () => {
    expect(unitRowPresentation(unit({ owning_package: "httpd" }), ctx()).packageWord).toBe("httpd");
    expect(
      unitRowPresentation(unit({ owning_package: null, fragment: "shadowed" }), ctx()).packageWord,
    ).toBe("shadowed");
  });
});

describe("the kind chip (§ 6.6 item 10)", () => {
  it("shows the kind in Other units only", () => {
    const slice = unit({ unit: "limits-demo.slice", kind: "slice" });
    expect(unitRowPresentation(slice, ctx({ groupId: "other_units" })).kindChip).toBe("slice");
    for (const groupId of ["services", "sockets", "timers", "paths"] as const) {
      expect(unitRowPresentation(slice, ctx({ groupId })).kindChip, groupId).toBeNull();
    }
  });
});

describe("a drop-in row (§ 6.6 items 3 and 6, string 23)", () => {
  const parent = unit(decidedRow(true));

  it("shows Unit excluded while its parent is excluded, with no triage badge, and cannot toggle", () => {
    const p = dropinRowPresentation(dropin({ triage: UNKNOWN_ORIGIN }), unit({ ...decidedRow(false) }));
    expect(p.parentExcluded).toBe(true);
    expect(p.dimmed).toBe(true);
    expect(p.unitExcluded).toBe(true);
    expect(p.triageBadge).toBeNull();
    expect(p.toggleable).toBe(false);
  });

  it("keeps its triage badge under an included parent, even the non-default state reason", () => {
    const p = dropinRowPresentation(dropin({ triage: UNKNOWN_ORIGIN }), parent);
    expect(p.unitExcluded).toBe(false);
    expect(p.triageBadge).toEqual({ text: "No package", color: "red" });
    expect(dropinRowPresentation(dropin({ triage: ROUTINE }), parent).triageBadge).toBeNull();
    expect(dropinRowPresentation(dropin({ triage: NON_DEFAULT_STATE }), parent).triageBadge).not.toBeNull();
  });

  it("is locked by its own lock or its parent's, showing its own reason in words", () => {
    const own = dropinRowPresentation(dropin(lockedRow()), parent);
    expect(own.locked).toBe(true);
    expect(own.dimmed).toBe(true);
    expect(own.toggleable).toBe(false);
    expect(own.lockedLabel).toBe("Incompatible service");
    expect(own.toggleLabel).toBe(`${httpdDropin.path} (locked: Incompatible service)`);
    const byParent = dropinRowPresentation(dropin(decidedRow(true)), unit(lockedRow()));
    expect(byParent.locked).toBe(true);
    expect(byParent.dimmed).toBe(true);
    expect(byParent.lockedLabel).toBe("LOCKED");
    expect(byParent.toggleLabel).toBe(`${httpdDropin.path} (locked: cannot toggle)`);
  });

  it("shows no Unit excluded and no triage badge on a locked drop-in under an excluded parent", () => {
    const p = dropinRowPresentation(dropin({ ...lockedRow(), triage: UNKNOWN_ORIGIN }), unit({ ...decidedRow(false) }));
    expect(p.unitExcluded).toBe(false);
    expect(p.triageBadge).toBeNull();
  });

  it("names an unlocked drop-in Toggle <path>", () => {
    const p = dropinRowPresentation(dropin({}), parent);
    expect(p.toggleable).toBe(true);
    expect(p.dimmed).toBe(false);
    expect(p.lockedLabel).toBeNull();
    expect(p.toggleLabel).toBe(`Toggle ${httpdDropin.path}`);
  });

  it("marks one of its parent's install drop-ins, and the full shadow with its catalog sentence", () => {
    const path = "/etc/systemd/system/install-dropin-demo.service.d/install.conf";
    const installParent = planted.unit_states.find((r) => r.unit === "install-dropin-demo.service")!;
    expect(dropinRowPresentation(dropin({ path }), installParent).installDropIn).toBe(true);
    expect(dropinRowPresentation(dropin({}), installParent).installDropIn).toBe(false);
    const shadow = kitchenSink.unit_dropins.find((d) => d.shadow_type === "full_shadow")!;
    // The sentence is the one the server's `full_shadow` advisory names.
    expect(shadow.advisories).toEqual([{ key: "full_shadow" }]);
    const p = dropinRowPresentation(shadow, null);
    expect(p.fullShadow).toBe(true);
    expect(p.shadowRationale).toBe(catalogSentence({ key: "full_shadow" }));
    expect(
      dropinRowPresentation(
        dropin({ shadow_type: "full_shadow", advisories: [{ key: "full_shadow" }] }),
        parent,
      ),
    ).toMatchObject({ fullShadow: true, shadowRationale: catalogSentence({ key: "full_shadow" }) });
    expect(dropinRowPresentation(dropin({}), parent)).toMatchObject({ fullShadow: false, shadowRationale: null });
  });

  it("shows a full shadow no Drop-in badge beside its own, and any other triage badge", () => {
    const shadow = { shadow_type: "full_shadow" as const, advisories: [{ key: "full_shadow" }] };
    const dropIn = triage("site", "service_drop_in_present");
    expect(dropinRowPresentation(dropin({ ...shadow, triage: dropIn }), parent).triageBadge).toBeNull();
    expect(dropinRowPresentation(dropin({ ...shadow, triage: UNKNOWN_ORIGIN }), parent).triageBadge).toEqual({
      text: "No package",
      color: "red",
    });
    // Control: a plain drop-in keeps it.
    expect(dropinRowPresentation(dropin({ triage: dropIn }), parent).triageBadge?.text).toBe("Drop-in");
  });

  it("treats an orphan drop-in as under no excluded or locked parent", () => {
    const p = dropinRowPresentation(dropin({ triage: UNKNOWN_ORIGIN }), null);
    expect(p).toMatchObject({
      parentExcluded: false,
      unitExcluded: false,
      locked: false,
      toggleable: true,
      installDropIn: false,
      triageBadge: { text: "No package", color: "red" },
    });
  });
});

describe("the default target (§ 6.5)", () => {
  it("names its checkbox Toggle <target>, or <target> (locked) when locked", () => {
    const target = kitchenSink.default_target!;
    expect(defaultTargetPresentation(target)).toMatchObject({
      toggleLabel: "Toggle graphical.target",
      toggleable: true,
      locked: false,
    });
    expect(defaultTargetPresentation({ ...target, ...lockedRow() })).toMatchObject({
      toggleLabel: "graphical.target (locked)",
      toggleable: false,
      locked: true,
    });
  });
});

describe("a reported row's words (§ 6.6 item 12, § 6.7, strings 17 and 18)", () => {
  const link: ManualLinkView = {
    unit: "a.service",
    relation: "upholds",
    parent: "b.target",
    cause: "static_unit",
    note: { reason: { kind: "link_tied_to_device" }, commands: [] },
  };
  const undetermined: UndeterminedInstallView = {
    unit: "c.service",
    reason: "upheld_by",
    install_files: [],
    note: { reason: { kind: "install_settings_unknown", trouble: "upheld_by" }, commands: [] },
  } as UndeterminedInstallView;
  const mount = planted.mount_findings[0] as MountFindingDto;

  it("gives a link its relation phrase and its cause label", () => {
    expect(reportedRowLabels({ kind: "manual_link", data: link })).toEqual({
      detail: "upheld by",
      cause: "Not carried",
    });
  });

  it.each<UndeterminedInstallView["reason"]>(["upheld_by", "specifier", "foreign_name", "unreadable"])(
    "says an undetermined install's files hold its install settings, whatever the reason: %s",
    (reason) => {
      const data = { ...undetermined, reason, install_files: ["/etc/systemd/system/c.service"] };
      expect(reportedRowLabels({ kind: "undetermined_install", data })).toEqual({
        detail: "install settings in",
        cause: "Not carried",
      });
    },
  );

  it("gives an undetermined install with no install file no words that would need one", () => {
    expect(reportedRowLabels({ kind: "undetermined_install", data: undetermined })).toEqual({
      detail: null,
      cause: "Not carried",
    });
  });

  it("keeps the cause in the label when an install file is left out, since the note does not give it", () => {
    const file = "/etc/systemd/system/c.service";
    const data = { ...undetermined, install_files: [file], not_applied: [file] };
    expect(reportedRowLabels({ kind: "undetermined_install", data }).cause).toBe(
      "Not carried: install settings not understood",
    );
  });

  it("gives a mount finding its kind, and Not carried unless the image matches the source host", () => {
    expect(reportedRowLabels({ kind: "mount_finding", data: mount })).toEqual({
      detail: mount.kind,
      cause: "Not carried",
    });
    const reason = { kind: "mount_enabled_renamed", unit: "var-srv.mount", link: "/srv", step: "nothing" } as const;
    const enabled = { ...mount, note: { reason, commands: [] } };
    expect(reportedRowLabels({ kind: "mount_finding", data: enabled })).toEqual({
      detail: mount.kind,
      cause: null,
    });
    const offCause = (copied: boolean) => {
      const note = { reason: { kind: "mount_off", copied } as const, commands: [] };
      return reportedRowLabels({ kind: "mount_finding", data: { ...mount, note } }).cause;
    };
    expect(offCause(true)).toBeNull();
    expect(offCause(false)).toBe("Not carried");
  });

  it("names a link's cause by its wire word, undetermined for the object form", () => {
    expect(causeName("static_unit")).toBe("static_unit");
    expect(causeName({ undetermined: { reason: "upheld_by" } } as never)).toBe("undetermined");
  });
});

describe("group descriptions and quiet-host sentences (§ 6.7, § 6.9 rows 1 and 2, strings 6, 12, 13)", () => {
  it("describes Other links and mounts, and no other group", () => {
    expect(GROUP_DESCRIPTIONS).toEqual({
      reported:
        "These rows have no box. Each one says what to add, if anything.",
    });
  });

  it("gives each quiet host its sentence", () => {
    expect(QUIET_HOST_SENTENCES).toEqual({
      with_target: "No other unit differs from its preset, and no drop-in was found.",
      without_target: "No unit differs from its preset, and no drop-in was found.",
    });
  });
});
