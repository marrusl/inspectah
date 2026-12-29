// The English catalog: display text for every wire key.
//
// The refine API carries stable keys and typed data, never display text;
// the UI turns a key into text here. `en.json` is a byte-equal copy of
// `crates/core/src/catalog/en.json` (a Rust test holds them equal), bundled
// into the build, so nothing is fetched at run time. The rendering rules
// below match the Rust lookup in `crates/core/src/catalog/mod.rs`, and both
// render `__tests__/fixtures/contract/catalog-render.json`.
//
// A placeholder is `{field}`. A number prints as is, a flag through the
// entry's `variants` map for that field, a string through that map when
// the entry has one and as is otherwise, an object tagged `kind` through its `variants` template, and a
// list through `formatList`, each object item through the entry's `items`
// template for the field. A message that omits a field named in the
// entry's `without` map takes that sentence in place of `sentence`. A
// `without` key may name several fields joined by `+`: it applies when the
// message omits every one, and the applying key naming the most fields
// wins (the Rust tests rule out a tie).

import raw from "./en.json";

interface CatalogEntry {
  label: string;
  sentence: string | { one: string; other: string };
  plural_on?: string;
  variants?: Record<string, Record<string, string>>;
  items?: Record<string, string>;
  without?: Record<string, string>;
}

/** A serialized reason (tag `kind`) or advisory (tag `key`). */
export interface CatalogMessage {
  kind?: string;
  key?: string;
  [field: string]: unknown;
}

/** Which generic label an unknown key falls back to. */
export type CatalogKeySet = "advisory" | "reason";

const CATALOG: Record<string, CatalogEntry> = raw;

/** Most list items a sentence names before "and N more". */
const LIST_SHOWN = 3;

const FALLBACK_LABEL: Record<CatalogKeySet, string> = {
  advisory: "Advisory",
  reason: "Reason",
};

/** `{name}` placeholders: the same character set the Rust scanner takes. */
const PLACEHOLDER = /\{([a-z0-9_]+)\}/g;

const loggedUnknown = new Set<string>();

function entryFor(key: string): CatalogEntry | undefined {
  return Object.prototype.hasOwnProperty.call(CATALOG, key) ? CATALOG[key] : undefined;
}

function logUnknown(key: string): void {
  if (loggedUnknown.has(key)) return;
  loggedUnknown.add(key);
  console.warn(`inspectah catalog: no entry for wire key "${key}"`);
}

/** True when the catalog has an entry for `key`. */
export function isCatalogKey(key: string): boolean {
  return entryFor(key) !== undefined;
}

/**
 * The label for a wire name. An unknown key returns "Advisory" or
 * "Reason", by `set`, and is logged once; show the wire name beside it in
 * code style (`isCatalogKey` tells the caller when).
 */
export function catalogLabel(key: string, set: CatalogKeySet = "advisory"): string {
  const entry = entryFor(key);
  if (entry === undefined) {
    logUnknown(key);
    return FALLBACK_LABEL[set];
  }
  return entry.label;
}

/** Up to three items, then "and N more": `a, b and c`, `a, b, c and 2 more`. */
export function formatList(items: string[]): string {
  if (items.length === 0) return "";
  if (items.length === 1) return items[0];
  if (items.length <= LIST_SHOWN) {
    return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
  }
  return `${items.slice(0, LIST_SHOWN).join(", ")} and ${items.length - LIST_SHOWN} more`;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function render(entry: CatalogEntry, template: string, fields: Record<string, unknown>): string {
  return template.replace(PLACEHOLDER, (whole, name: string) =>
    Object.prototype.hasOwnProperty.call(fields, name)
      ? renderValue(entry, name, fields[name])
      : whole,
  );
}

function renderValue(entry: CatalogEntry, field: string, value: unknown): string {
  const variant = (tag: unknown): string | undefined =>
    typeof tag === "string" ? entry.variants?.[field]?.[tag] : undefined;
  if (typeof value === "string") return variant(value) ?? value;
  if (typeof value === "boolean") return variant(String(value)) ?? String(value);
  if (typeof value === "number") return String(value);
  if (Array.isArray(value)) {
    const template = entry.items?.[field];
    return formatList(
      value.map((item) =>
        isObject(item) && template !== undefined
          ? render(entry, template, item)
          : renderValue(entry, field, item),
      ),
    );
  }
  if (isObject(value)) {
    const template = variant(value.kind);
    return template !== undefined ? render(entry, template, value) : JSON.stringify(value);
  }
  return JSON.stringify(value);
}

/** The `without` entry a message takes: of the keys whose every field the
 * message omits, the one naming the most fields. */
function withoutSentence(
  entry: CatalogEntry,
  message: CatalogMessage,
): [string, string] | undefined {
  let best: [string, string] | undefined;
  for (const [key, text] of Object.entries(entry.without ?? {})) {
    const fields = key.split("+");
    if (fields.some((field) => Object.prototype.hasOwnProperty.call(message, field))) continue;
    if (best === undefined || fields.length > best[0].split("+").length) best = [key, text];
  }
  return best;
}

/**
 * The sentence for a serialized reason or advisory. Its tag picks the
 * entry and its fields fill the placeholders. An unknown key returns the
 * generic label ("Advisory" for a `key` tag, "Reason" for a `kind` tag) and
 * is logged once.
 */
export function catalogSentence(message: CatalogMessage): string {
  const isAdvisory = typeof message.key === "string";
  const key = isAdvisory ? message.key : message.kind;
  const set: CatalogKeySet = isAdvisory ? "advisory" : "reason";
  const entry = typeof key === "string" ? entryFor(key) : undefined;
  if (key === undefined || entry === undefined) {
    logUnknown(key ?? "(untagged)");
    return FALLBACK_LABEL[set];
  }
  const omitted = withoutSentence(entry, message);
  let template: string;
  if (omitted !== undefined) {
    template = omitted[1];
  } else if (typeof entry.sentence === "string") {
    template = entry.sentence;
  } else {
    const count = entry.plural_on !== undefined ? message[entry.plural_on] : undefined;
    template = count === 1 ? entry.sentence.one : entry.sentence.other;
  }
  return render(entry, template, message);
}
