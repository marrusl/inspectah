// The decision fields a single-host row DTO sends (convergence spec
// § 9.2), for tests that build a row by hand: a decided row, or one locked
// with a reason.
import type { CarryAdvisory, Disposition, OverrideLevel } from "../api/types";

export interface RowDecisionFields {
  disposition: Disposition;
  level: OverrideLevel;
  advisories: CarryAdvisory[];
}

/** A decided row at `plain`, with no reason, no edit and no advisory. */
export function decidedRow(include: boolean): RowDecisionFields {
  return {
    disposition: { kind: "decided", include, edited: false },
    level: "plain",
    advisories: [],
  };
}

/** A row locked with `reason`, the lock a unit state row carries by default. */
export function lockedRow(reason = "incompatible_service"): RowDecisionFields {
  return {
    disposition: { kind: "locked", reason: { kind: reason } },
    level: "locked",
    advisories: [],
  };
}
