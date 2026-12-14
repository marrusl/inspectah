// e2e/helpers/recorded-rows.ts
//
// Rows of the `row-families` recording (`crates/web/tests/
// system_tuning_fixtures_test.rs`), one row of every single-host family as
// the real router sends it. A spec that needs a row the presets do not
// hold seeds it from here and overrides only the fields it is about.
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";

const RECORDING = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
  "src",
  "__tests__",
  "fixtures",
  "system-tuning",
  "row-families.view.json",
);

type Row = Record<string, any>;

function view(): Row {
  return JSON.parse(fs.readFileSync(RECORDING, "utf-8"));
}

/** The recorded quadlet row. */
export function recordedQuadlet(): Row {
  return view().quadlets[0];
}

/** The recorded ordinary (not full-shadow) drop-in row. */
export function recordedDropIn(): Row {
  return view().unit_dropins.find((d: Row) => d.shadow_type !== "full_shadow");
}

/** The recorded unmanaged file row. */
export function recordedUnmanagedFile(): Row {
  return view().unmanaged_files[0].items[0];
}

/** The recorded language environment row (npm, `/opt/node-app`). */
export function recordedLanguageEnv(): Row {
  return view().language_packages[0];
}

/** The recorded included package row (`httpd`). */
export function recordedPackage(): Row {
  return view().packages.find((p: Row) => p.entry.name === "httpd");
}
