// Rewrites a closed schema's dispositions in place to the current
// `Disposition` format, so a refusal test can load the closed version's
// payload at the current version and prove that the version gate, and
// not the disposition format, is what refuses it. Included by path from
// each crate that has such a test.

/// Rewrites every `disposition` and `tuned_disposition` under `value` from
/// the schema-34 names (`actionable`, `advisory`, `inventory`,
/// `machine_state`) to the current ones, and drops a row's `locked` flag.
pub fn current_dispositions(value: &mut serde_json::Value) {
    use serde_json::{Value, json};
    match value {
        Value::Object(fields) => {
            fields.remove("locked");
            for (key, field) in fields.iter_mut() {
                let old = (key == "disposition" || key == "tuned_disposition")
                    .then(|| field.get("kind").and_then(Value::as_str).map(str::to_owned))
                    .flatten();
                let new = match old.as_deref() {
                    Some("actionable") => Some(
                        json!({"kind": "decided", "include": field["include"], "edited": false}),
                    ),
                    Some("machine_state") => Some(json!({
                        "kind": "decided", "include": field["include"],
                        "reason": {"kind": "machine_state", "member": field["member"]},
                        "edited": false,
                    })),
                    Some("advisory") => Some(json!({
                        "kind": "informational",
                        "advisory": {"advisory_type": field["advisory_type"],
                                     "rationale": field["rationale"]},
                    })),
                    Some("inventory") => Some(json!({"kind": "informational"})),
                    _ => None,
                };
                match new {
                    Some(new) => *field = new,
                    None => current_dispositions(field),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(current_dispositions),
        _ => {}
    }
}
