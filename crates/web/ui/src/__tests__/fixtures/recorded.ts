/// <reference types="vite/client" />
/**
 * The bodies `crates/web/tests/system_tuning_fixtures_test.rs` records
 * from the real router, by session and endpoint:
 * `system-tuning/<session>.<endpoint>.json`. A test that needs a real row
 * reads it here rather than building one by hand.
 */
import type { ReferenceSection, ViewResponse } from "../../api/types";

const RECORDED = import.meta.glob<{ default: unknown }>("./system-tuning/*.json", {
  eager: true,
});

function recorded(file: string): unknown {
  const entry = RECORDED[`./system-tuning/${file}`];
  if (!entry) throw new Error(`no recorded fixture ${file}`);
  return entry.default;
}

/** A recorded `/api/view` body; a fresh copy, so a test may change it. */
export function recordedView(session: string): ViewResponse {
  return structuredClone(recorded(`${session}.view.json`)) as ViewResponse;
}

/** A recorded `/api/snapshot/sections` body. */
export function recordedSections(session: string): ReferenceSection[] {
  return structuredClone(recorded(`${session}.sections.json`)) as ReferenceSection[];
}

/** A recorded `/api/op` answer, named `<session>-<op>.op.json`. */
export function recordedOp(name: string): ViewResponse {
  return structuredClone(recorded(`${name}.op.json`)) as ViewResponse;
}
