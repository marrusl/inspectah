// Tests for the table filter in crates/pipeline/assets/report.js, the
// script embedded in the HTML report. They run the production file under
// Node's built-in test runner with a stub of the few DOM calls it makes.
//
//   node --test crates/pipeline/tests/js/report_filter.test.mjs
//
// `cargo test -p inspectah-pipeline` runs them too (`report_js_test.rs`),
// so the pre-commit hook and CI do.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";

const REPORT_JS = readFileSync(
  new URL("../../assets/report.js", import.meta.url),
  "utf8",
);

// The filter data as `script_safe_json` embeds it: every non-ASCII
// character as a `\uXXXX` escape, so the page holds no hidden character
// raw and `JSON.parse` decodes the exact value.
function embeddedJson(data) {
  return JSON.stringify(data).replace(
    /[\u0080-￿]/g,
    (c) => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"),
  );
}

// A package table with one row per name, its filter box and count, and
// just enough `document` and `window` for report.js to wire them up.
function loadReport(names) {
  const packages = names.map((name) => ({
    name,
    version: "1.0",
    release: "1.el10",
    arch: "x86_64",
    repo: "appstream",
  }));
  const rows = packages.map(() => ({ style: { display: "" } }));
  const countEl = { textContent: "" };
  let noResults = null;
  let onInput = null;
  let onReady = null;

  const input = {
    value: "",
    addEventListener: (type, fn) => {
      if (type === "input") onInput = fn;
    },
    getAttribute: (name) => (name === "data-section" ? "packages" : null),
    closest: (sel) =>
      sel === ".report-filter"
        ? { querySelector: (s) => (s === ".filter-count" ? countEl : null) }
        : null,
  };
  const table = {
    querySelectorAll: (sel) => (sel === "tbody tr" ? rows : []),
    parentElement: {
      querySelector: (sel) => (sel === ".filter-no-results" ? noResults : null),
      appendChild: (el) => {
        noResults = el;
      },
    },
  };
  const document = {
    addEventListener: (type, fn) => {
      if (type === "DOMContentLoaded") onReady = fn;
    },
    getElementById: (id) =>
      id === "report-filter-data" ? { textContent: embeddedJson({ packages }) } : null,
    querySelectorAll: (sel) => (sel === ".report-filter input" ? [input] : []),
    querySelector: (sel) => (sel === '[data-filterable="packages"]' ? table : null),
    createElement: () => ({ setAttribute: () => {}, style: {} }),
  };
  const window = { location: { hash: "" }, addEventListener: () => {} };

  runInNewContext(REPORT_JS, { document, window });
  assert.ok(onReady, "report.js must wait for DOMContentLoaded");
  onReady();
  assert.ok(onInput, "report.js must listen for input on the filter box");

  return {
    type(query) {
      input.value = query;
      onInput();
    },
    shown: () =>
      rows.flatMap((row, i) => (row.style.display === "none" ? [] : [names[i]])),
    count: () => countEl.textContent,
    noResultsShown: () => noResults !== null && noResults.style.display !== "none",
  };
}

// Ten rows, so the report would render the filter box for this table.
const OTHERS = Array.from({ length: 9 }, (_, i) => `pkg${i}`);

test("a name copied from the report matches its row", () => {
  const report = loadReport(["vim‮", ...OTHERS]);
  // What the HTML report displays for the name: `vim\u{202e}`.
  report.type("vim\\u{202e}");
  assert.deepEqual(report.shown(), ["vim‮"]);
  assert.equal(report.count(), "Showing 1 of 10");
  assert.equal(report.noResultsShown(), false);
});

test("the raw value still matches", () => {
  const report = loadReport(["vim‮", ...OTHERS]);
  report.type("vim‮");
  assert.deepEqual(report.shown(), ["vim‮"]);
  assert.equal(report.count(), "Showing 1 of 10");
});

test("each escaped character matches in its displayed form", () => {
  // Both ends of every range `comment::needs_escape` covers, the newline
  // aside: the report keeps it as a line break, as `multiline_text` does.
  const codePoints = [
    0x0, 0x8, 0xb, 0xc, 0xd, 0x1b, 0x1f, 0x7f, 0x85, 0x9f, 0xad, 0x61c,
    0x200b, 0x200e, 0x200f, 0x2028, 0x2029, 0x202a, 0x202e, 0x2060, 0x2064,
    0x2066, 0x2069, 0xfeff,
  ];
  const names = codePoints.map((cp) => `p${cp}${String.fromCodePoint(cp)}x`);
  const report = loadReport(names);
  codePoints.forEach((cp, i) => {
    report.type(`p${cp}\\u{${cp.toString(16)}}x`);
    assert.deepEqual(report.shown(), [names[i]], `U+${cp.toString(16)}`);
  });
});

test("characters the report shows as they are have no escaped form", () => {
  // Tab, the zero-width non-joiner and the zero-width joiner display raw.
  const names = ["a\tb", "a‌b", "a‍b", ...OTHERS.slice(3)];
  const report = loadReport(names);
  for (const [i, escaped] of ["a\\u{9}b", "a\\u{200c}b", "a\\u{200d}b"].entries()) {
    report.type(escaped);
    assert.deepEqual(report.shown(), [], escaped);
    assert.equal(report.noResultsShown(), true, escaped);
    report.type(names[i]);
    assert.deepEqual(report.shown(), [names[i]], JSON.stringify(names[i]));
  }
});
