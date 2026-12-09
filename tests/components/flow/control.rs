use mrc_flow::control::{Context, Intent, Outputs, evaluate, reduce, resolve};
use mrc_flow::template::{Condition, Expression, Node, StopOutcome, parse_template};
use serde_json::{Map, Value, json};

fn node(value: Value) -> Node {
    serde_json::from_value(value).unwrap()
}
fn expression(value: Value) -> Expression {
    serde_json::from_value(value).unwrap()
}
fn condition(value: Value) -> Condition {
    serde_json::from_value(value).unwrap()
}
fn operation(id: &str, request: Value) -> Value {
    json!({"kind":"operation","id":id,"op":"run","request":request})
}
fn literal(value: Value) -> Value {
    json!({"type":"literal","value":value})
}
fn output(id: &str) -> Value {
    json!({"type":"output","operation":id,"slot":"result"})
}
fn validate(root: Value, bindings: &Map<String, Value>) -> Result<(), &'static str> {
    parse_template(
        &serde_json::to_vec(&json!({"version":1,"id":"test","root":root})).unwrap(),
        bindings,
    )
    .map(|_| ())
    .map_err(|e| e.0)
}
fn context<'a>(bindings: &'a Map<String, Value>, outputs: &'a Outputs) -> Context<'a> {
    Context {
        bindings,
        outputs,
        item: None,
    }
}

#[test]
fn sequence_allows_earlier_outputs_and_rejects_forward_reference() {
    let b = Map::new();
    let first = operation("first", literal(json!({})));
    let second = operation("second", output("first"));
    assert_eq!(
        validate(
            json!({"kind":"sequence","id":"root","steps":[first,second]}),
            &b
        ),
        Ok(())
    );
    assert_eq!(
        validate(operation("first", output("later")), &b),
        Err("output_unavailable")
    );
}

#[test]
fn branch_outputs_do_not_escape_but_enclosing_outputs_are_visible() {
    let branch = json!({"kind":"branch","id":"branch","test":{"kind":"eq","left":literal(json!(1)),"right":literal(json!(1))},
        "then":operation("inside",output("before")),"else":{"kind":"sequence","id":"empty","steps":[]}});
    let b = Map::new();
    let root = json!({"kind":"sequence","id":"root","steps":[operation("before",literal(json!({}))),branch]});
    assert_eq!(validate(root.clone(), &b), Ok(()));
    let mut bad = root;
    bad["steps"]
        .as_array_mut()
        .unwrap()
        .push(operation("after", output("inside")));
    assert_eq!(validate(bad, &b), Err("output_unavailable"));
}

#[test]
fn iteration_has_item_but_no_exported_outputs() {
    let item = json!({"type":"item","path":[]});
    let b = Map::new();
    assert_eq!(
        validate(operation("outside", item.clone()), &b),
        Err("item_outside_iteration")
    );
    let body = operation("inside", item);
    let each = json!({"kind":"forEach","id":"each","items":literal(json!([{}])),"body":body});
    assert_eq!(validate(each.clone(), &b), Ok(()));
    assert_eq!(
        validate(
            json!({"kind":"sequence","id":"root","steps":[each,operation("after",output("inside"))]}),
            &b
        ),
        Err("output_unavailable")
    );
}

#[test]
fn rejects_duplicate_ids_missing_bindings_and_unknown_contract_fields() {
    let b = Map::new();
    let op = operation("same", literal(json!({})));
    assert_eq!(
        validate(
            json!({"kind":"sequence","id":"root","steps":[op.clone(),op]}),
            &b
        ),
        Err("duplicate_id")
    );
    assert_eq!(
        validate(
            operation("one", json!({"type":"binding","name":"absent"})),
            &b
        ),
        Err("binding_missing")
    );
    let mut bad = operation("one", literal(json!({})));
    bad["fallback"] = json!(true);
    assert_eq!(validate(bad, &b), Err("template_invalid"));
    assert_eq!(
        validate(
            json!({"kind":"operation","id":"one","op":"shell","request":literal(json!({}))}),
            &b
        ),
        Err("template_invalid")
    );
}

#[test]
fn validates_definition_node_and_depth_limits() {
    let b = Map::new();
    let huge = vec![b' '; 262_145];
    assert_eq!(parse_template(&huge, &b).unwrap_err().0, "definition_size");
    let steps: Vec<_> = (0..256)
        .map(|i| operation(&format!("op{i}"), literal(json!({}))))
        .collect();
    assert_eq!(
        validate(json!({"kind":"sequence","id":"root","steps":steps}), &b),
        Err("node_limit")
    );
    let mut root = operation("leaf", literal(json!({})));
    for i in 0..13 {
        root = json!({"kind":"sequence","id":format!("level{i}"),"steps":[root]});
    }
    assert_eq!(validate(root, &b), Err("node_depth"));
}

#[test]
fn validates_expression_and_condition_limits() {
    let b = Map::new();
    let mut e = literal(json!({}));
    for _ in 0..13 {
        e = json!({"type":"select","from":e,"path":[]});
    }
    assert_eq!(validate(operation("one", e), &b), Err("expression_depth"));
    let branch = |test| json!({"kind":"branch","id":"root","test":test,"then":{"kind":"sequence","id":"yes","steps":[]},"else":{"kind":"sequence","id":"no","steps":[]}});
    assert_eq!(
        validate(branch(json!({"kind":"all","conditions":[]})), &b),
        Err("condition_count")
    );
    let long = json!({"type":"select","from":literal(json!({})),"path":vec!["key";17]});
    assert_eq!(validate(operation("one", long), &b), Err("path_limit"));
    let mut c = json!({"kind":"eq","left":literal(json!(1)),"right":literal(json!(1))});
    for _ in 0..13 {
        c = json!({"kind":"all","conditions":[c]});
    }
    assert_eq!(validate(branch(c), &b), Err("condition_depth"));
}

#[test]
fn resolves_bindings_outputs_items_and_selection_without_interpreting_literals() {
    let bindings = json!({"input":{"rows":[{"text":"hello"}]}})
        .as_object()
        .unwrap()
        .clone();
    let mut outputs = Outputs::new();
    outputs.insert(
        "draft".into(),
        json!({"result":{"status":"final"}})
            .as_object()
            .unwrap()
            .clone(),
    );
    let ctx = context(&bindings, &outputs);
    assert_eq!(resolve(&expression(json!({"type":"select","from":{"type":"binding","name":"input"},"path":["rows",0,"text"]})),ctx).unwrap(),json!("hello"));
    assert_eq!(
        resolve(&expression(output("draft")), ctx).unwrap(),
        json!({"status":"final"})
    );
    let item = json!({"text":"inner"});
    assert_eq!(
        resolve(
            &expression(json!({"type":"item","path":["text"]})),
            Context {
                item: Some(&item),
                ..ctx
            }
        )
        .unwrap(),
        json!("inner")
    );
    let raw = json!({"type":"binding","name":"not-an-expression"});
    assert_eq!(
        resolve(&expression(literal(raw.clone())), ctx).unwrap(),
        raw
    );
    assert_eq!(
        resolve(
            &expression(json!({"type":"select","from":literal(json!({})),"path":["missing"]})),
            ctx
        )
        .unwrap_err()
        .0,
        "selection_missing"
    );
    assert_eq!(
        resolve(
            &expression(json!({"type":"select","from":literal(json!([1])),"path":["0"]})),
            ctx
        )
        .unwrap_err()
        .0,
        "selection_missing"
    );
}

#[test]
fn conditions_use_scalar_equality_without_coercion_or_short_circuit() {
    let b = Map::new();
    let o = Outputs::new();
    let ctx = context(&b, &o);
    let eq = |a, b| json!({"kind":"eq","left":literal(a),"right":literal(b)});
    assert!(evaluate(&condition(eq(json!(1), json!(1.0))), ctx).unwrap());
    assert!(!evaluate(&condition(eq(json!("a"), json!("b"))), ctx).unwrap());
    for (a, b) in [
        (json!(1), json!("1")),
        (Value::Null, Value::Null),
        (json!({}), json!({})),
    ] {
        assert_eq!(
            evaluate(&condition(eq(a, b)), ctx).unwrap_err().0,
            "condition_type"
        );
    }
    let all = condition(
        json!({"kind":"all","conditions":[eq(json!(true),json!(false)),eq(Value::Null,Value::Null)]}),
    );
    assert_eq!(evaluate(&all, ctx).unwrap_err().0, "condition_type");
}

#[test]
fn reducer_emits_sequential_and_isolated_branch_intents() {
    let b = Map::new();
    let o = Outputs::new();
    let ctx = context(&b, &o);
    let seq = node(
        json!({"kind":"sequence","id":"root","steps":[operation("a",literal(json!({}))),operation("b",literal(json!({})))]}),
    );
    let intents = reduce(&seq, ctx).unwrap();
    assert!(
        matches!(&intents[..],[Intent::Enter{node:a,isolated:false,..},Intent::Enter{node:b,isolated:false,..}] if a.id()=="a" && b.id()=="b")
    );
    let branch = node(
        json!({"kind":"branch","id":"root","test":{"kind":"eq","left":literal(json!(1)),"right":literal(json!(2))},"then":operation("yes",literal(json!({}))),"else":operation("no",literal(json!({})))}),
    );
    assert!(
        matches!(&reduce(&branch,ctx).unwrap()[..],[Intent::Enter{node,isolated:true,..}] if node.id()=="no")
    );
}

#[test]
fn iteration_captures_each_item_and_enforces_resolved_limit() {
    let b = Map::new();
    let o = Outputs::new();
    let ctx = context(&b, &o);
    let each = |items| {
        node(
            json!({"kind":"forEach","id":"root","items":literal(items),"body":operation("body",json!({"type":"item","path":[]}))}),
        )
    };
    let small = each(json!([{"n":1},{"n":2}]));
    let intents = reduce(&small, ctx).unwrap();
    assert!(
        matches!(&intents[..],[Intent::Enter{item:Some(a),isolated:true,..},Intent::Enter{item:Some(b),isolated:true,..}] if a["n"]==1 && b["n"]==2)
    );
    assert!(reduce(&each(json!([])), ctx).unwrap().is_empty());
    assert_eq!(
        reduce(&each(json!(vec![0; 101])), ctx).unwrap_err().0,
        "iteration_limit"
    );
    assert_eq!(
        reduce(&each(json!("not-array")), ctx).unwrap_err().0,
        "items_not_array"
    );
}

#[test]
fn operation_and_stop_intents_have_no_effects_and_reject_request_credentials() {
    let b = Map::new();
    let o = Outputs::new();
    let ctx = context(&b, &o);
    let op = node(operation("draft", literal(json!({"version":1}))));
    assert!(
        matches!(&reduce(&op,ctx).unwrap()[..],[Intent::Execute{request,..}] if request["version"]==1)
    );
    let bad = node(operation(
        "draft",
        literal(json!({"config":{"credentials":"secret"}})),
    ));
    assert_eq!(reduce(&bad, ctx).unwrap_err().0, "run_request_credentials");
    let scalar = node(operation("draft", literal(json!(1))));
    assert_eq!(
        reduce(&scalar, ctx).unwrap_err().0,
        "run_request_not_object"
    );
    let stop = node(json!({"kind":"stop","id":"end","outcome":"blocked","reason":"review_needed"}));
    assert!(matches!(
        &reduce(&stop, ctx).unwrap()[..],
        [Intent::Stop {
            outcome: StopOutcome::Blocked,
            reason: "review_needed"
        }]
    ));
}
