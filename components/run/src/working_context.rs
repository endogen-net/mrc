//! Run-owned projection for model input only. Recording and carry-forward keep originals.
use mrc_wire_provider::turn::Entry;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default, Serialize)]
pub(crate) struct Section {
    items: usize,
    bytes: usize,
}

/// A contiguous suffix of whole items. Once a newer item cannot fit, no
/// smaller, older item may fill the gap. A fresh batch is shown once.
struct Budget {
    remaining: usize,
    outside: bool,
}

impl Budget {
    fn new(bytes: usize) -> Self {
        Self { remaining: bytes, outside: false }
    }

    fn take(&mut self, size: usize) -> bool {
        self.outside |= size > self.remaining;
        self.remaining = self.remaining.saturating_sub(size);
        !self.outside
    }
}

#[derive(Serialize, Default)]
pub(crate) struct Interactions {
    limit: usize,
    available: usize,
    recent: usize,
    fresh_overflow_items: usize,
    recalled_items: usize,
    #[serde(skip)]
    recent_ids: HashSet<String>,
}

impl Interactions {
    // Run appends results in execution order. On the reverse walk their IDs
    // are known before we visit the calls, even with steering between results.
    pub fn include_result(&mut self, id: &str, fresh: bool, recall: bool) -> bool {
        self.available += 1;
        if self.available <= self.limit {
            self.recent += 1;
        } else if fresh {
            self.fresh_overflow_items += 1;
        } else {
            self.recalled_items += usize::from(recall);
            return recall;
        }
        self.recent_ids.insert(id.to_owned());
        true
    }
}

#[derive(Serialize, Default)]
pub(crate) struct Calls {
    budget_bytes: usize,
    full: Section,
    referenced: Section,
    fresh_overflow_items: usize,
    recalled_items: usize,
    #[serde(skip)]
    reference_ids: HashSet<String>,
}

impl Calls {
    pub fn is_reference(&self, id: &str) -> bool {
        self.reference_ids.contains(id)
    }
}

/// A new selection is built for each request, including an oversize-recall retry.
pub(crate) struct ToolWindows {
    pub calls: Calls,
    pub interactions: Interactions,
    budget: Budget,
}

impl ToolWindows {
    pub fn new(call_bytes: usize, limit: usize) -> Self {
        Self {
            calls: Calls { budget_bytes: call_bytes, ..Default::default() },
            interactions: Interactions { limit, ..Default::default() },
            budget: Budget::new(call_bytes),
        }
    }

    /// The boolean indicates an omission under automatic selection, including
    /// an item temporarily restored by explicit recall.
    pub fn call(&mut self, item: &Value, turn: usize, fresh: bool, recall: bool) -> (Option<Value>, bool) {
        let id = item["call_id"].as_str().unwrap_or_default();
        let recent = self.interactions.recent_ids.contains(id);
        if !recent && !recall {
            return (None, true);
        }
        // Past the boundary, avoid serializing long arguments just to omit them.
        let bytes = if self.budget.outside && !fresh && !recall {
            0
        } else {
            serde_json::to_vec(item).expect("native call serializes").len()
        };
        let fits = recent && self.budget.take(bytes);
        let omitted = !fits && !fresh;
        if !omitted || recall {
            self.calls.fresh_overflow_items += usize::from(fresh && !fits);
            self.calls.recalled_items += usize::from(omitted);
            self.calls.full.items += 1;
            self.calls.full.bytes += bytes;
            return (Some(item.clone()), omitted);
        }
        let reference = mrc_wire_provider::turn::call_reference(item, turn);
        self.calls.reference_ids.insert(id.to_owned());
        self.calls.referenced.items += 1;
        self.calls.referenced.bytes += serde_json::to_vec(&reference).expect("call reference serializes").len();
        (Some(reference), true)
    }
}

#[derive(Serialize)]
struct ResultSizes {
    median_bytes: usize,
    max_bytes: usize,
}

#[derive(Serialize)]
pub(crate) struct Window {
    budget_bytes: usize,
    #[serde(skip)]
    referenced_indices: Vec<usize>,
    #[serde(skip)]
    missing_indices: Vec<usize>,
    full: Section,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_result_sizes: Option<ResultSizes>,
    referenced: Section,
    /// Omitted results that had no reference at the producing boundary.
    unavailable_items: usize,
    /// Fresh batch results outside the normal window, shown at least once.
    fresh_overflow_items: usize,
}

fn result_bytes(id: &str, output: &Value) -> usize {
    serde_json::to_vec(&mrc_wire_provider::turn::provider_result(id, output))
        .expect("provider tool result serializes").len()
}

// Only the projected copy is compacted. Execute products, State evidence and
// the full Artifact protocol response retain the original exchange.
fn model_result(delivery: &mut Value) {
    let Some(reference) = delivery.get_mut("reference").and_then(Value::as_object_mut) else { return; };
    reference.remove("index_hints");
    reference.remove("exchange");
    if reference.get("retrieve_response").is_some_and(|v| !v.is_null()) {
        reference.remove("artifact_id");
    }
    // Only the capture receiver sets this field for an exec delivery.
    let Some(streams) = reference.remove("streams") else { return; };
    for name in ["stdout", "stderr"] {
        if let Some(locator) = streams.get(name) {
            reference.insert(format!("retrieve_{name}"), locator.clone());
        }
    }
    for name in ["stdout", "stderr"] {
        let Some(stream) = delivery.pointer_mut(&format!("/output/{name}")).and_then(Value::as_object_mut) else { continue; };
        if let Some(retained) = stream.get_mut("retained").and_then(Value::as_object_mut) {
            if retained.get("complete") == Some(&Value::Bool(true))
                && retained.get("write_error").is_none_or(Value::is_null) {
                stream.remove("retained");
            } else {
                retained.remove("path");
            }
        }
    }
}

/// Window only the results produced during this Run. Keep their original positions.
pub(crate) fn apply(context: &mut [Entry], budget_bytes: usize, fresh_from: usize, initial: usize) -> Window {
    let mut window = Window {
        budget_bytes, missing_indices: Vec::new(), referenced_indices: Vec::new(), full: Section::default(),
        full_result_sizes: None, referenced: Section::default(), unavailable_items: 0,
        fresh_overflow_items: 0,
    };
    let mut budget = Budget::new(budget_bytes);
    let mut full_sizes = Vec::new();
    for (index, entry) in context.iter_mut().enumerate().skip(initial).rev() {
        let Entry::ToolResult { id, output } = entry else { continue };
        model_result(output);
        // Past the boundary an older body cannot re-enter this projection.
        let size = if budget.outside && index < fresh_from { 0 } else { result_bytes(id, output) };
        let fits = budget.take(size);
        if fits || index >= fresh_from {
            window.fresh_overflow_items += usize::from(!fits);
            window.full.items += 1;
            window.full.bytes += size;
            full_sizes.push(size);
        } else {
            // Artifact owns its locator. Forward it unchanged, without probing storage.
            match output.get("reference").filter(|r| !r["retrieve_response"].is_null()) {
                Some(reference) => {
                    *output = json!({"output_omitted":true,"reference":reference});
                    window.referenced.items += 1;
                    window.referenced.bytes += result_bytes(id, output);
                    window.referenced_indices.push(index);
                }
                None => {
                    window.missing_indices.push(index);
                    window.unavailable_items += 1;
                    *output = json!({"output_omitted":true,"error":{"code":"artifact_reference_unavailable",
                        "message":"No Artifact reference was supplied for this result."}});
                }
            }
        }
    }
    window.referenced_indices.reverse();
    window.missing_indices.reverse();
    full_sizes.sort_unstable();
    if let Some(&max_bytes) = full_sizes.last() {
        let upper = full_sizes.len() / 2;
        let lower = (full_sizes.len() - 1) / 2;
        // Even populations use the midpoint, rounded down to a whole byte.
        window.full_result_sizes = Some(ResultSizes {
            median_bytes: full_sizes[lower] + (full_sizes[upper] - full_sizes[lower]) / 2,
            max_bytes,
        });
    }
    window
}

impl Window {
    pub(crate) fn is_missing(&self, index: usize) -> bool {
        self.missing_indices.binary_search(&index).is_ok()
    }
    pub(crate) fn is_reference(&self, index: usize) -> bool {
        self.referenced_indices.binary_search(&index).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn result(n: usize) -> Entry {
        Entry::ToolResult {
            id: format!("call-{n}"),
            output: json!({
                "output": {"content": format!("body-{n}"), "next_offset": 123},
                "reference": {"retrieve_response": {
                    "store_root": "/evidence", "artifact_id": "12345678-1234-4234-8234-123456789abc",
                    "relative_path": format!("tool-calls/{n}/protocol.stdout"), "offset": 0, "max_bytes": 4096
                }}
            }),
        }
    }
    fn value(entry: &Entry) -> &Value {
        let Entry::ToolResult { output, .. } = entry else {
            panic!("tool result")
        };
        output
    }
    #[test]
    fn exact_boundary_and_one_byte_less() {
        let original: Vec<_> = (0..5).map(result).collect();
        let size = |i: usize| result_bytes(&format!("call-{i}"), value(&original[i]));
        let budget = size(3) + size(4);
        for (limit, expected) in [(budget, 2), (budget - 1, 1)] {
            let mut view = original.clone();
            let window = apply(&mut view, limit, 5, 1);
            assert_eq!(window.full.items, expected);
            assert_eq!(window.referenced.items, 4 - expected);
            assert_eq!(value(&view[0]), value(&original[0]));
            assert_eq!(value(&view[1])["reference"], value(&original[1])["reference"]);
        }
    }

    #[test]
    fn fresh_batch_may_overflow_once_and_missing_reference_is_reported() {
        let mut original: Vec<_> = (0..4).map(result).collect();
        if let Entry::ToolResult { output, .. } = &mut original[0] { *output=json!({"body":"secret"}); }
        let mut first=original.clone();
        let fresh=apply(&mut first, 1, 1, 0);
        assert_eq!((fresh.full.items,fresh.fresh_overflow_items,fresh.unavailable_items),(3,3,1));
        assert_eq!(value(&first[0])["error"]["code"],"artifact_reference_unavailable");
        let later=apply(&mut original, 1, 4, 0);
        assert_eq!((later.full.items,later.referenced.items,later.unavailable_items),(0,3,1));
    }
}

#[test]
fn model_delivery_keeps_real_stream_receipts_and_unrelated_product_fields() {
    let original = json!({"output":{"stdout":{"retained":{"complete":true,"path":"/tmp/gone"}},
        "stderr":{"retained":{"complete":false,"write_error":"disk","path":"/tmp/gone"}},
        "exchange":"tool data","process_settled":false},
        "reference":{"artifact_id":"duplicate","exchange":{"old":1},"index_hints":[{}],
        "streams":{"stdout":{"relative_path":"stdout.bin"}},"retrieve_response":{"relative_path":"protocol.stdout"}}});
    let mut input=vec![Entry::ToolResult{id:"c".into(),output:original.clone()}];
    let full=apply(&mut input,10000,0,0);
    let Entry::ToolResult{id,output}=&input[0] else {unreachable!()};
    assert_eq!(full.full.bytes,result_bytes(id,output));
    assert_eq!(output["output"]["exchange"],"tool data");
    assert_eq!(output["output"]["stderr"]["retained"],json!({"complete":false,"write_error":"disk"}));
    assert!(!output.to_string().contains("/tmp/gone"));
    assert!(original.to_string().contains("/tmp/gone"));
    let expected=json!({"retrieve_response":{"relative_path":"protocol.stdout"},"retrieve_stdout":{"relative_path":"stdout.bin"}});
    assert_eq!(output["reference"],expected);
    let mut input=vec![Entry::ToolResult{id:"c".into(),output:original}];
    apply(&mut input,1,1,0);
    let Entry::ToolResult{output,..}=&input[0] else {unreachable!()};
    assert_eq!(*output,json!({"output_omitted":true,"reference":expected}));
}
