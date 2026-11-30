// The decision fields of recorded rows (`row-families`, recorded from the
// real router by `system_tuning_fixtures_test.rs`), for a test that varies
// one row's decision: a decided row as the server sends it, included or
// excluded, and a row locked as the server locks one.
import type { CarryAdvisory, Disposition, OverrideLevel } from "../api/types";
import { recordedView } from "../__tests__/fixtures/recorded";

export interface RowDecisionFields {
  disposition: Disposition;
  level: OverrideLevel;
  advisories: CarryAdvisory[];
}

const VIEW = recordedView("row-families");

function fieldsOf(row: RowDecisionFields | undefined, what: string): RowDecisionFields {
  if (!row) throw new Error(`row-families has no ${what}`);
  return {
    disposition: structuredClone(row.disposition),
    level: row.level,
    advisories: structuredClone(row.advisories),
  };
}

/** The recorded unit row `name`. */
export function recordedUnit(name: string) {
  const row = VIEW.unit_states.find((u) => u.unit === name);
  if (!row) throw new Error(`row-families has no unit ${name}`);
  return structuredClone(row);
}

/**
 * A decided row at `plain` with no reason, no edit and no advisory: the
 * recorded included unit, or the recorded excluded flatpak.
 */
export function decidedRow(include: boolean): RowDecisionFields {
  return include
    ? fieldsOf(VIEW.unit_states.find((u) => u.unit === "httpd.service"), "included unit")
    : fieldsOf(VIEW.flatpaks[0], "excluded flatpak");
}

/** The recorded locked unit's fields: locked as an `incompatible_service`. */
export function lockedRow(): RowDecisionFields {
  return fieldsOf(VIEW.unit_states.find((u) => u.unit === "kdump.service"), "locked unit");
}
