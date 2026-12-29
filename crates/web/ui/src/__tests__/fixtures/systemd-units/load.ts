/// <reference types="vite/client" />
/**
 * The units section's Vitest fixtures (spec § 10.1), and where they came
 * from. Every test reads them through this file.
 *
 * Every file here is recorded from the real router by
 * `crates/web/tests/e2e_fixtures_test.rs`: the six unit fields of a view
 * (unit_states, unit_dropins, default_target, mount_findings, manual_links,
 * undetermined_installs), each from a small snapshot built in
 * `crates/web/tests/units_presets.rs` or `e2e_presets.rs`. Re-record with
 * `UPDATE_E2E_FIXTURES=1 cargo test -p inspectah-web --test integration
 * e2e_fixtures_test::` and read the diff.
 *
 * kitchen-sink.units.json (`kitchen_sink_units`): the units section of a
 * driftify kitchen-sink scan of RHEL 10.2, with the `/etc` files its plan
 * reads. 19 unit rows, 4 drop-ins, 1 default target, 2 manual links, 1
 * undetermined install and 0 mount findings.
 *
 * stock10.units.json and stock9.units.json (`stock_unit_hosts`): the stock
 * host records of run R4 in process-docs/skills/real-host-validation-runs.md
 * (multi-user.target on both; RHEL 9 adds NetworkManager-wait-online.service,
 * enabled against a disable preset, carried).
 *
 * planted.units.json (`planted_units`): the kitchen-sink records, one record
 * per case the scan lacks (`*-demo` names), and a default target whose
 * replacement file the export does not stage. The `dup-*` records, the
 * orphan drop-in and the file at limits-demo.slice's drop-in directory are
 * inputs no single scan writes, planted so the server's answer to them is
 * recorded. `u8_after_include` holds the same six fields after the POST
 * /api/op that includes install-dropin-demo.service's [Install] drop-in,
 * the view U8's mocked applyOp returns.
 *
 * One planted row is not recorded, because no host can hold it: the unit
 * row of data-demo.mount, the name the planted mount finding, undetermined
 * install and manual link also hold. A host's mount unit is either a
 * packaged one with a state change or the administrator's, reported as a
 * mount finding, never both. `withSharedUnitRow` seeds it from the recorded
 * watch-demo.path row (a local unit enabled against its preset, as the
 * mount is) and changes only the name, kind and unit file.
 */
import type { UnitFields } from "../../../components/unitOutcome";

export type UnitFixtureName = "kitchen-sink" | "planted" | "stock10" | "stock9";

/** planted.units.json's extra key: the U8 view after the include. */
const AFTER_INCLUDE_KEY = "u8_after_include";

const FIXTURES = import.meta.glob<{ default: unknown }>("./*.units.json", { eager: true });

/** A fresh copy of the fixture's top level, so a test may change it freely. */
function raw(name: UnitFixtureName): Record<string, unknown> {
  const entry = FIXTURES[`./${name}.units.json`];
  if (!entry) throw new Error(`no units fixture ${name}.units.json`);
  return JSON.parse(JSON.stringify(entry.default)) as Record<string, unknown>;
}

/** The name four kinds of planted record share. */
const SHARED_UNIT = "data-demo.mount";
/** The recorded row the shared unit row is seeded from, and the row it follows. */
const SHARED_SEED = "watch-demo.path";
const SHARED_AFTER = "limits-demo.slice";

/** Adds the unit row of {@link SHARED_UNIT} no host can record (see the header). */
function withSharedUnitRow(fields: Record<string, unknown>): UnitFields {
  const units = fields as unknown as UnitFields;
  const seed = units.unit_states.find((r) => r.unit === SHARED_SEED);
  const at = units.unit_states.findIndex((r) => r.unit === SHARED_AFTER);
  if (!seed || at < 0) throw new Error(`planted.units.json has no ${SHARED_SEED} or ${SHARED_AFTER} row`);
  units.unit_states.splice(at + 1, 0, {
    ...seed,
    unit: SHARED_UNIT,
    kind: "mount",
    unit_file_path: `/etc/systemd/system/${SHARED_UNIT}`,
  });
  return units;
}

/** The six unit fields of a fixture (`planted` without its U8 after view). */
export function loadUnitFields(name: UnitFixtureName): UnitFields {
  const fields = raw(name);
  if (name !== "planted") return fields as unknown as UnitFields;
  delete fields[AFTER_INCLUDE_KEY];
  return withSharedUnitRow(fields);
}

/** The six unit fields U8's mocked applyOp returns: planted, drop-in included. */
export function loadPlantedAfterInclude(): UnitFields {
  const after = raw("planted")[AFTER_INCLUDE_KEY];
  if (!after) throw new Error(`planted.units.json has no ${AFTER_INCLUDE_KEY}`);
  return withSharedUnitRow(after as Record<string, unknown>);
}

/**
 * kitchen-sink with a link row and an undetermined install whose install
 * file the export leaves out, each a recorded row with its name, cause and
 * lines changed: the server then sends one `# Omitted:` line, which does not
 * give the row's cause.
 */
export function withFilesLeftOut(): UnitFields {
  const fields = loadUnitFields("kitchen-sink");
  const link = fields.manual_links.find((l) => l.relation === "wants");
  const [install] = fields.undetermined_installs;
  if (!link || !install) throw new Error("kitchen-sink.units.json has no wants link or undetermined install");
  const leftOut = (unit: string) => {
    const file = `/etc/systemd/system/${unit}.d/10-install.conf`;
    return { unit, advisories: [`# Omitted: ${unit} links (excluded from the export: ${file})`], not_applied: [file] };
  };
  fields.manual_links.push({ ...link, ...leftOut("left-out-link.service"), cause: "host_install_only" });
  fields.undetermined_installs.push({ ...install, ...leftOut("left-out-install.service") });
  return fields;
}
