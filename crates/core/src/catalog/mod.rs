//! The English catalog: display text for every wire key.
//!
//! The snapshot and the refine API carry stable keys and typed data,
//! never display text (§ 3.5 of the aggregate contract convergence spec).
//! Each surface turns a key into text here. The keys are the wire names
//! of [`DefaultReason`](crate::defaults::reasons::DefaultReason),
//! [`LockReason`](crate::defaults::reasons::LockReason),
//! [`ReportAdvisoryType`](crate::types::advisory::ReportAdvisoryType) and
//! [`CarryAdvisory`](crate::types::advisory::CarryAdvisory),
//! [`ConfigWarning`](crate::types::config::ConfigWarning),
//! [`InputWarning`](crate::aggregate::validate::InputWarning),
//! [`ScanRefusal`](crate::baseline::ScanRefusal),
//! [`DnfMetadataWarning`](crate::types::rpm::DnfMetadataWarning),
//! [`DnfHistoryWarning`](crate::types::rpm::DnfHistoryWarning),
//! [`FleetNotice`](crate::aggregate::notices::FleetNotice),
//! [`FleetCounts`](crate::types::aggregate::FleetCounts),
//! [`VariantDetail`](crate::types::aggregate::VariantDetail),
//! [`ComparisonNote`](crate::types::aggregate::ComparisonNote),
//! [`VersionNote`](crate::types::aggregate::VersionNote),
//! [`DeclinedReason`](crate::types::declined::DeclinedReason),
//! [`DeclinedWarning`](crate::types::declined::DeclinedWarning),
//! [`FindingReason`](crate::types::unit_finding::FindingReason) and the
//! scheduled task outcomes ([`task_outcome`](crate::types::task_outcome)),
//! one entry each. The one triage reason with a key,
//! `inspectah_pipeline::classify::TriageReason::UnresolvedRedactionHint`,
//! shares the carry advisory's entry.
//!
//! `en.json` has a byte-equal copy at `crates/web/ui/src/catalog/en.json`,
//! so each build reads only its own tree; a test holds the two equal, and
//! the TypeScript lookup in `catalog.ts` follows the rendering rules below
//! exactly. Both render the shared fixture
//! `crates/web/ui/src/__tests__/fixtures/contract/catalog-render.json`.
//!
//! An entry:
//!
//! - `label`: the short name in an advisory or reason list.
//! - `sentence`: the text on the row and in the reports, either one
//!   string or `one` and `other` forms chosen by the count field
//!   `plural_on` being 1.
//! - `without` (optional): per optional field, the sentence used when the
//!   message omits that field, in place of `sentence`. A key may name
//!   several fields joined by `+` (`directories+pinned_id`): it applies
//!   when the message omits every one, and the applying key that names
//!   the most fields wins.
//! - `variants` (optional): per field, the text for each value of an enum
//!   field, for `true` and `false` of a flag, or, for a field holding an object tagged `kind`, a template
//!   rendered with that object's fields.
//! - `items` (optional): per list field whose items are objects, the
//!   template each item is rendered with.
//!
//! A placeholder is `{field}`. A number prints as is, a string or a flag
//! through its `variants` map when the field has one and as is otherwise,
//! and a list through [`format_list`].

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Most list items a sentence names before "and N more".
const LIST_SHOWN: usize = 3;

/// The embedded English catalog.
static CATALOG: LazyLock<BTreeMap<String, Entry>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("en.json"))
        .expect("the embedded catalog parses: the catalog tests load it on every run")
});

/// One wire key's display text.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    label: String,
    sentence: Sentence,
    #[serde(default)]
    plural_on: Option<String>,
    #[serde(default)]
    variants: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    items: BTreeMap<String, String>,
    #[serde(default)]
    without: BTreeMap<String, String>,
}

/// A sentence, with plural forms when the entry names a count field.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Sentence {
    Plain(String),
    Plural { one: String, other: String },
}

fn catalog() -> &'static BTreeMap<String, Entry> {
    &CATALOG
}

/// The label for a wire name, or `None` for a name the catalog lacks.
pub fn label(wire_name: &str) -> Option<&'static str> {
    catalog().get(wire_name).map(|entry| entry.label.as_str())
}

/// The sentence for a serialized reason or advisory: its tag `key` or
/// `kind` picks the entry, and its fields fill the placeholders.
///
/// The Rust renderers cannot meet an unknown key, because their keys are
/// enum variants and the catalog tests cover every one. Should one get
/// through anyway, the wire name is returned, and a placeholder with no
/// field is left as written, so nothing is silently dropped.
pub fn sentence<T: Serialize>(message: &T) -> String {
    sentence_with(message, &str::to_string)
}

/// [`sentence`], with every value the message substitutes passed through
/// `escape` for the surface that prints it: each string a field holds,
/// each list item and each field of an object rendered through a template.
/// The catalog's own text, `variants` mappings included, is not escaped.
/// The Markdown audit passes a code-span helper, so a host path is literal
/// text there; the HTML report escapes through its template engine and
/// uses [`sentence`].
pub fn sentence_with<T: Serialize>(message: &T, escape: &dyn Fn(&str) -> String) -> String {
    let Ok(Value::Object(fields)) = serde_json::to_value(message) else {
        return String::new();
    };
    let Some(key) = ["key", "kind"]
        .into_iter()
        .find_map(|tag| fields.get(tag).and_then(Value::as_str))
    else {
        return String::new();
    };
    let Some(entry) = catalog().get(key) else {
        return key.to_string();
    };
    let omitted = without_sentence(entry, |field| fields.contains_key(field));
    let template = match (omitted, &entry.sentence) {
        (Some((_, text)), _) => text,
        (None, Sentence::Plain(text)) => text,
        (None, Sentence::Plural { one, other }) => {
            let count = entry
                .plural_on
                .as_deref()
                .and_then(|field| fields.get(field))
                .and_then(Value::as_u64);
            if count == Some(1) { one } else { other }
        }
    };
    render(entry, template, &fields, escape)
}

/// The `without` sentence a message takes, with its key: of the keys
/// whose every field the message omits (`has` is false for each), the
/// one naming the most fields; the first of those in key order on a tie,
/// which the catalog tests rule out. `None` when no key applies.
fn without_sentence(entry: &Entry, has: impl Fn(&str) -> bool) -> Option<(&String, &String)> {
    let mut best: Option<(&String, &String)> = None;
    for (key, text) in &entry.without {
        let fields = key.split('+').count();
        if key.split('+').any(&has) {
            continue;
        }
        if best.is_none_or(|(b, _)| fields > b.split('+').count()) {
            best = Some((key, text));
        }
    }
    best
}

/// Up to three items, then "and N more": `a`, `a and b`, `a, b and c`,
/// `a, b, c and 2 more`.
pub fn format_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [shown @ .., last] if items.len() <= LIST_SHOWN => {
            format!("{} and {last}", shown.join(", "))
        }
        _ => format!(
            "{} and {} more",
            items[..LIST_SHOWN].join(", "),
            items.len() - LIST_SHOWN
        ),
    }
}

/// The placeholder names in `template`, in order of first use.
#[cfg(test)]
fn placeholders(template: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    scan(template, |piece| {
        if let Piece::Placeholder(name) = piece {
            out.insert(name.to_string());
        }
    });
    out
}

/// A run of literal text, or a `{name}` placeholder.
enum Piece<'a> {
    Text(&'a str),
    Placeholder(&'a str),
}

/// Split `template` into text and placeholders. A placeholder is `{`, one
/// or more of `[a-z0-9_]`, then `}`; any other brace is text.
fn scan<'a>(template: &'a str, mut each: impl FnMut(Piece<'a>)) {
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let len = after
            .bytes()
            .take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        if len > 0 && after.as_bytes().get(len) == Some(&b'}') {
            each(Piece::Text(&rest[..open]));
            each(Piece::Placeholder(&after[..len]));
            rest = &after[len + 1..];
        } else {
            each(Piece::Text(&rest[..=open]));
            rest = after;
        }
    }
    each(Piece::Text(rest));
}

/// Fill `template`'s placeholders from `fields`.
fn render(
    entry: &Entry,
    template: &str,
    fields: &Map<String, Value>,
    escape: &dyn Fn(&str) -> String,
) -> String {
    let mut out = String::new();
    scan(template, |piece| match piece {
        Piece::Text(text) => out.push_str(text),
        Piece::Placeholder(name) => match fields.get(name) {
            Some(value) => out.push_str(&render_value(entry, name, value, escape)),
            None => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        },
    });
    out
}

/// One field's text, by the rules in the module doc.
fn render_value(
    entry: &Entry,
    field: &str,
    value: &Value,
    escape: &dyn Fn(&str) -> String,
) -> String {
    let variant = |tag: &str| entry.variants.get(field).and_then(|map| map.get(tag));
    match value {
        Value::String(s) => variant(s).cloned().unwrap_or_else(|| escape(s)),
        Value::Number(n) => n.to_string(),
        Value::Object(object) => {
            let tagged = object.get("kind").and_then(Value::as_str).and_then(variant);
            match tagged {
                Some(template) => render(entry, template, object, escape),
                None => escape(&value.to_string()),
            }
        }
        Value::Array(items) => {
            let rendered: Vec<String> = items
                .iter()
                .map(|item| match (item, entry.items.get(field)) {
                    (Value::Object(object), Some(template)) => {
                        render(entry, template, object, escape)
                    }
                    _ => render_value(entry, field, item, escape),
                })
                .collect();
            format_list(&rendered)
        }
        Value::Bool(flag) => variant(if *flag { "true" } else { "false" })
            .cloned()
            .unwrap_or_else(|| flag.to_string()),
        Value::Null => value.to_string(),
    }
}

#[cfg(test)]
mod tests;
