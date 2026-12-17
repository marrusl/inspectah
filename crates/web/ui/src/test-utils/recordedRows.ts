// Rows recorded from the real router (`row-families` and the machine-state
// sessions, recorded by `crates/web/tests/system_tuning_fixtures_test.rs`),
// one accessor per row family. A test seeds its row from the recorded row
// of the same family and overrides only the fields it is testing, so a
// field the server sends and the test did not think of is still there,
// as the server sends it (convergence spec § 9.4).
//
// Every accessor returns a fresh copy, so a test may change it.
import type {
  CarryAdvisory,
  ContextItem,
  DefaultTargetView,
  Disposition,
  DropInDecisionDto,
  FlatpakDecisionDto,
  GeneratedTimerDto,
  LanguagePackageEnv,
  MachineStateRowDto,
  OverrideLevel,
  QuadletDecisionDto,
  RefinedConfig,
  RefinedPackage,
  ServiceDecisionDto,
  TunedDecisionDto,
  UnmanagedFileItem,
  UserDecision,
  BaselineSummary,
  ViewResponse,
} from "../api/types";
import type { DecisionItemKind } from "../components/DecisionItem";
import { recordedSections, recordedView } from "../__tests__/fixtures/recorded";

const VIEW: ViewResponse = recordedView("row-families");
const SECTIONS = recordedSections("row-families");

function found<T>(row: T | undefined | null, what: string): T {
  if (row === undefined || row === null) throw new Error(`row-families has no ${what}`);
  return structuredClone(row);
}

/** The recorded view's baseline summary, which every single-host view sends. */
export function recordedBaselineSummary(): BaselineSummary {
  return structuredClone(VIEW.baseline_summary);
}

/** The decision fields every single-host row DTO sends. */
export interface RowDecisionFields {
  disposition: Disposition;
  level: OverrideLevel;
  advisories: CarryAdvisory[];
}

function decisionOf(row: RowDecisionFields): RowDecisionFields {
  return {
    disposition: structuredClone(row.disposition),
    level: row.level,
    advisories: structuredClone(row.advisories),
  };
}

/**
 * The decision fields of a recorded decided row at `plain`, with no reason,
 * no edit and no advisory: the included unit, or the excluded flatpak. For
 * a test whose subject is the row's decision.
 */
export function decidedRow(include: boolean): RowDecisionFields {
  return include ? decisionOf(recordedUnit("httpd.service")) : decisionOf(recordedFlatpak());
}

/** The decision fields of the recorded locked unit (`incompatible_service`). */
export function lockedRow(): RowDecisionFields {
  return decisionOf(recordedUnit("kdump.service"));
}

/** A recorded package row: `httpd` (included) or `localtool` (`warn`). */
export function recordedPackage(name: "httpd" | "localtool" = "httpd"): RefinedPackage {
  return found(
    VIEW.packages.find((p) => p.entry.name === name),
    `package ${name}`,
  );
}

/**
 * A recorded config row: `decided` (an included kernel-module file),
 * `shadowed` (informational, decided by its Systemd units drop-in row) or
 * `advisory` (informational, with a modernization advisory).
 */
export function recordedConfig(
  kind: "decided" | "shadowed" | "advisory" = "decided",
): RefinedConfig {
  const pick = (c: RefinedConfig) =>
    kind === "shadowed"
      ? c.entry.shadowed_by === "units"
      : kind === "advisory"
        ? c.entry.disposition.kind === "informational" && c.entry.disposition.advisory !== undefined
        : c.entry.disposition.kind === "decided";
  return found(VIEW.config_files.find(pick), `${kind} config row`);
}

/** A package or config row as `DecisionItem` takes it. */
export function recordedDecisionItem(type: "package" | "config"): DecisionItemKind {
  return type === "package"
    ? { type, data: recordedPackage() }
    : { type, data: recordedConfig() };
}

/** A recorded unit state row: `httpd.service` (included) or `kdump.service` (locked). */
export function recordedUnit(
  name: "httpd.service" | "kdump.service" = "httpd.service",
): ServiceDecisionDto {
  return found(
    VIEW.unit_states.find((u) => u.unit === name),
    `unit ${name}`,
  );
}

/** A recorded drop-in row: an ordinary drop-in, or the full shadow. */
export function recordedDropIn(kind: "drop_in" | "full_shadow" = "drop_in"): DropInDecisionDto {
  return found(
    VIEW.unit_dropins.find((d) =>
      kind === "full_shadow" ? d.shadow_type === "full_shadow" : d.shadow_type !== "full_shadow",
    ),
    `${kind} drop-in`,
  );
}

/** The recorded default target row. */
export function recordedDefaultTarget(): DefaultTargetView {
  return found(VIEW.default_target, "default target");
}

/** The recorded quadlet row. */
export function recordedQuadlet(): QuadletDecisionDto {
  return found(VIEW.quadlets[0], "quadlet");
}

/** The recorded flatpak row, excluded. */
export function recordedFlatpak(): FlatpakDecisionDto {
  return found(VIEW.flatpaks[0], "flatpak");
}

/** The recorded tuned selection row. */
export function recordedTuned(): TunedDecisionDto {
  return found(VIEW.tuned[0], "tuned row");
}

/** The recorded language environment row (npm, low confidence, excluded). */
export function recordedLanguageEnv(): LanguagePackageEnv {
  return found(VIEW.language_packages?.[0], "language environment");
}

/** The recorded unmanaged file row. */
export function recordedUnmanagedFile(): UnmanagedFileItem {
  return found(VIEW.unmanaged_files?.[0]?.items[0], "unmanaged file");
}

/** The recorded generated timer row, included. */
export function recordedGeneratedTimer(): GeneratedTimerDto {
  return found(VIEW.generated_timers[0], "generated timer");
}

/** The recorded account row. */
export function recordedAccount(): UserDecision {
  return found(VIEW.users_groups_decisions[0], "account");
}

/** A recorded reference row, by section and row id. */
export function recordedContextItem(sectionId: string, id: string): ContextItem {
  const section = SECTIONS.find((s) => s.id === sectionId);
  const rows = [...(section?.items ?? []), ...(section?.subsections ?? []).flatMap((s) => s.items)];
  return found(
    rows.find((r) => r.id === id),
    `${sectionId} row ${id}`,
  );
}

/** A recorded machine-state row of the `machine-state` session, by path. */
export function recordedMachineStateRow(path: string): MachineStateRowDto {
  return found(
    recordedView("machine-state").machine_state.find((r) => r.path === path),
    `machine-state row ${path}`,
  );
}
