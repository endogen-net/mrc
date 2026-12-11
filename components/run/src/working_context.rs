//! Run-owned projection for model input only. Recording and carry-forward keep originals.
use mrc_wire_provider::turn::Entry;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Default, Serialize)]
pub(crate) struct Section {
    items: usize,
    bytes: usize,
}
#[derive(Serialize)]
struct ResultSizes {
    median_bytes: usize,
    max_bytes: usize,
}

#[derive(Serialize)]
pub(crate) struct Window {
    limit: usize,
    #[serde(skip)]
    referenced_indices: Vec<usize>,
    full: Section,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_result_sizes: Option<ResultSizes>,
    referenced: Section,
    /// Older bodies kept because no usable retrieval path is available.
    unavailable_items: usize,
    /// Fresh batch results outside the normal window, shown at least once.
    fresh_overflow_items: usize,
}

/// Keep the newest `limit` results, and every result not yet presented to the model.
/// Use only Execute's explicit public retrieval arguments, never inferred store paths.
pub(crate) fn apply(
    context: &mut [Entry],
    limit: usize,
    fresh_from: usize,
    retrieval_available: bool,
) -> Window {
    let mut older = context
        .iter()
        .filter(|e| matches!(e, Entry::ToolResult { .. }))
        .count()
        .saturating_sub(limit);
    let mut window = Window {
        limit,
        referenced_indices: Vec::new(),
        full: Section::default(),
        full_result_sizes: None,
        referenced: Section::default(),
        unavailable_items: 0,
        fresh_overflow_items: 0,
    };
    let mut full_sizes = Vec::new();
    for (index, entry) in context.iter_mut().enumerate() {
        let Entry::ToolResult { output, .. } = entry else {
            continue;
        };
        let outside = older > 0;
        older = older.saturating_sub(1);
        let mut referenced = false;
        if outside && index >= fresh_from {
            window.fresh_overflow_items += 1;
        } else if outside {
            let retrieval = if retrieval_available {
                retrieval(output)
            } else {
                None
            };
            if let Some(retrieval) = retrieval {
                *output = json!({
                    "output_omitted": true,
                    "reference": {"retrieve_response": retrieval},
                    "note": "Older tool result retained in Artifact. Pass reference.retrieve_response to artifact_retrieve for one result. If artifact_retrieve_many is available, pass several reference.retrieve_response objects in its items array."
                });
                referenced = true;
                window.referenced_indices.push(index);
            } else {
                window.unavailable_items += 1;
            }
        }
        let section = if referenced {
            &mut window.referenced
        } else {
            &mut window.full
        };
        section.items += 1;
        let bytes = serde_json::to_vec(entry)
            .expect("prepared tool result serializes")
            .len();
        section.bytes += bytes;
        if !referenced {
            full_sizes.push(bytes);
        }
    }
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
    pub(crate) fn is_reference(&self, index: usize) -> bool {
        self.referenced_indices.binary_search(&index).is_ok()
    }
}

fn retrieval(output: &Value) -> Option<Value> {
    // Arbitrary results without an Execute delivery envelope remain untouched.
    output.get("output")?;
    let args = output.get("reference")?.get("retrieve_response")?.clone();
    // Validation normalizes paths to Artifact-private byte arrays. Retain the public
    // wire representation, not that admitted internal form.
    let mut checked = args.clone();
    mrc_wire_artifact::artifact::retrieval_arguments(true)
        .normalize(&mut checked)
        .ok()?;
    Some(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrc_wire_provider::turn::{Message, Role};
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
    fn recent_window_preserves_identity_other_entries_and_original_history() {
        let mut original = vec![Entry::Message {
            message: Message {
                role: Role::User,
                content: "prompt".into(),
            },
        }];
        original.push(Entry::Continuation {
            continuation: json!({"opaque": "unchanged"}),
        });
        original.extend((0..35).map(result));
        let encoded = serde_json::to_value(&original).unwrap();
        let mut context = original.clone();
        let stats = apply(&mut context, 32, original.len(), true);
        assert_eq!(stats.full.items, 32);
        assert_eq!(stats.referenced.items, 3);
        assert_eq!(
            serde_json::to_value(&context[..2]).unwrap(),
            serde_json::to_value(&original[..2]).unwrap()
        );
        for (n, entry) in context[2..].iter().enumerate() {
            let Entry::ToolResult { id, .. } = entry else {
                unreachable!()
            };
            assert_eq!(id, &format!("call-{n}"));
            if n < 3 {
                assert_eq!(value(entry)["output_omitted"], true);
                assert_eq!(
                    value(entry)["reference"]["retrieve_response"],
                    value(&original[n + 2])["reference"]["retrieve_response"]
                );
            } else {
                assert_eq!(value(entry), value(&original[n + 2]));
            }
        }
        assert_eq!(serde_json::to_value(&original).unwrap(), encoded);
        let measured: usize = context[2..]
            .iter()
            .map(|e| serde_json::to_vec(e).unwrap().len())
            .sum();
        assert_eq!(stats.full.bytes + stats.referenced.bytes, measured);
    }
    #[test]
    fn no_byte_cutoff_or_hidden_count_reduction() {
        let mut context: Vec<_> = (0..33).map(result).collect();
        if let Entry::ToolResult { output, .. } = &mut context[1] {
            output["output"]["content"] = json!("界".repeat(150_000));
        }
        let complete = value(&context[1]).clone();
        let stats = apply(&mut context, 32, 33, true);
        assert_eq!(stats.full.items, 32);
        assert_eq!(value(&context[1]), &complete);
        assert!(stats.full.bytes > 400_000);
    }
    #[test]
    fn fresh_batch_is_seen_once_even_when_larger_than_window() {
        let original: Vec<_> = (0..6).map(result).collect();
        let mut first = original.clone();
        let stats = apply(&mut first, 2, 2, true);
        assert_eq!(stats.full.items, 4);
        assert_eq!(stats.fresh_overflow_items, 2);
        let mut next = original;
        let stats = apply(&mut next, 2, 6, true);
        assert_eq!(stats.full.items, 2);
        assert_eq!(stats.referenced.items, 4);
    }
    #[test]
    fn unavailable_or_invalid_retrieval_never_discards_bodies() {
        let mut context: Vec<_> = (0..4).map(result).collect();
        if let Entry::ToolResult { output, .. } = &mut context[0] {
            output["reference"] = Value::Null;
        }
        if let Entry::ToolResult { output, .. } = &mut context[1] {
            output["reference"]["retrieve_response"]["relative_path"] = json!("../unsafe");
        }
        let original = serde_json::to_value(&context).unwrap();
        let stats = apply(&mut context, 1, 4, false);
        assert_eq!(stats.full.items, 4);
        assert_eq!(serde_json::to_value(&context).unwrap(), original);
        let stats = apply(&mut context, 1, 4, true);
        assert_eq!(stats.full.items, 3);
        assert_eq!(stats.unavailable_items, 2);
        assert_eq!(stats.referenced.items, 1);
    }
    #[test]
    fn distribution_measures_only_full_serialized_entries() {
        for count in [0, 1, 2, 5, 6] {
            let mut context: Vec<_> = (0..count).map(result).collect();
            for (n, entry) in context.iter_mut().enumerate() {
                if let Entry::ToolResult { output, .. } = entry {
                    output["output"]["content"] = json!("x".repeat(n * 101));
                }
            }
            let stats = apply(&mut context, 3, count, true);
            let mut lengths: Vec<_> = context
                .iter()
                .rev()
                .take(3)
                .map(|entry| serde_json::to_vec(entry).unwrap().len())
                .collect();
            lengths.sort_unstable();
            if lengths.is_empty() {
                assert!(stats.full_result_sizes.is_none());
                assert!(
                    serde_json::to_value(&stats)
                        .unwrap()
                        .get("full_result_sizes")
                        .is_none()
                );
            } else {
                let distribution = stats.full_result_sizes.unwrap();
                assert_eq!(distribution.max_bytes, *lengths.last().unwrap());
                assert_eq!(
                    distribution.median_bytes,
                    (lengths[(lengths.len() - 1) / 2] + lengths[lengths.len() / 2]) / 2
                );
                assert_eq!(stats.full.bytes, lengths.iter().sum::<usize>());
            }
        }
    }
}
