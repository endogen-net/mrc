use serde_json::{json, Value};

pub fn definitions(component: &str) -> Vec<Value> {
    let integer = json!({"type":"integer","minimum":1});
    let title = json!({"type":"string","maxLength":160,"x-max-utf8-bytes":160});
    let summary = json!({"type":"string","maxLength":480,"x-max-utf8-bytes":480});
    let body = json!({"type":"string","maxLength":16384,"x-max-utf8-bytes":16384});
    let tool = |name: &str, description: &str, props: Value, required: &[&str]| {
        json!({"version":1,"name":name,"description":description,
               "parameters":{"type":"object","properties":props,"required":required,"additionalProperties":false}})
    };
    if component == "mrc-tool-compare" {
        let reference = json!({"type":"object","properties":{"pad":{"type":"string","enum":["run","goal"]},
            "id":integer,"revision":integer,"field":{"type":"string","enum":["title","summary","body","progress","prospect"]}},
            "required":["pad","id"],"additionalProperties":false});
        let artifact = mrc_wire_artifact::artifact::retrieval_arguments(true).schema();
        let operand = json!({"anyOf":[
            {"type":"object","properties":{"text":{"type":"string"}},"required":["text"],"additionalProperties":false},
            {"type":"object","properties":{"scratch":reference},"required":["scratch"],"additionalProperties":false},
            {"type":"object","properties":{"artifact":artifact},"required":["artifact"],"additionalProperties":false}
        ]});
        return vec![tool("compare","Compare inline text (up to 65536 UTF-8 bytes per side), Scratch fields at chosen revisions or UTF-8 Artifact ranges on character boundaries. Returns equality, changed line ranges and a bounded excerpt.",json!({"left":operand,"right":operand}),&["left","right"])];
    }
    let goal = component == "mrc-goal-scratch";
    let prefix = if goal {"goal_scratch"} else {"run_scratch"};
    let use_case = if goal {
        "Leave a finding for later Runs on this Goal. Give it a searchable title and a one- or two-sentence summary. Put deeper evidence or Artifact references in the optional body. Use for self-initiated handoffs."
    } else {
        "Keep a finding, working value, or open question you expect to need again in this Run. The current note stays visible on later Turns even after the supporting tool results leave the window. A short conclusion with the decisive values or evidence references can save repeating an investigation. Revise it when new evidence changes it."
    };
    let mut fields = json!({"title":title,"body":body});
    let required = if goal { fields["summary"]=summary; vec!["title","summary"] } else {vec!["title","body"]};
    let mut result = vec![tool(&format!("{prefix}_write"),use_case,fields.clone(),&required)];
    if !goal {
        let field = json!({"type":"string","maxLength":16384,"x-max-utf8-bytes":16384});
        let mut update = tool("run_progress_update",
            "Keep your place in a Run when the work changes direction or you find yourself retracing earlier steps. Progress records what is settled for the requested outcome. Prospect holds as much of the route ahead as is useful now. Replace either field as the work changes. Omit a field to keep it or send an empty string to clear it. Later Turns see the latest entry. Use its ID with run_scratch_read or run_scratch_history for earlier versions.",
            json!({"progress":field,"prospect":field}), &[]);
        update["parameters"]["anyOf"] = json!([{"required":["progress"]},{"required":["prospect"]}]);
        result.push(update);
    }
    fields["id"]=integer.clone(); fields["expected_revision"]=integer.clone();
    let revise_description = if goal {
        "Update one or more fields of an existing entry and preserve omitted fields. Supply the revision you read. Earlier versions remain accessible."
    } else {
        "When new evidence changes a working note, update the affected fields using the ID and revision already shown in context. The revised note appears on the next Turn. Earlier versions remain available through history."
    };
    let mut revise=tool(&format!("{prefix}_revise"),revise_description,fields,&["id","expected_revision"]);
    let editable=if goal {vec!["title","summary","body"]} else {vec!["title","body"]};
    revise["parameters"]["anyOf"]=Value::Array(editable.iter().map(|field|json!({"required":[field]})).collect());
    result.push(revise);
    result.push(tool(&format!("{prefix}_retire"),"Remove this entry from the current view. Prior revisions stay available.",json!({"id":integer,"expected_revision":integer}),&["id","expected_revision"]));
    let mut read=json!({"id":integer,"revision":integer});
    if !goal { read["pad_revision"]=integer.clone(); read["turn"]=integer.clone(); }
    let mut read_tool = tool(&format!("{prefix}_read"), if goal {
        "Read the full Goal entry by ID, optionally at an exact entry revision."
    } else {
        "Read the current pad or one entry by id. For a past view use either turn (end of Turn), pad_revision (exact pad sequence) or revision (requires id)."
    }, read, if goal { &["id"] } else { &[] });
    if !goal {
        let parameters = &mut read_tool["parameters"];
        parameters["dependentRequired"] = json!({"revision":["id"]});
        parameters["not"] = json!({"anyOf":[
            {"required":["turn","pad_revision"]},
            {"required":["turn","revision"]},
            {"required":["pad_revision","revision"]}
        ]});
    }
    result.push(read_tool);
    result.push(tool(&format!("{prefix}_history"),"List an entry's revisions, origin and retirement. Page backwards using before_revision.",json!({"id":integer,"before_revision":integer}),&["id"]));
    if goal {
        result.push(tool("goal_scratch_list","Browse current or explicitly retired entries by most recent change. Pass next_cursor as before to page.",json!({"before":integer,"retired":{"type":"boolean"}}),&[]));
        result.push(tool("goal_scratch_search","Search up to 16 literal terms anywhere in this Goal, including outside the initial index. Matches literal terms across title, summary and body. Pass next_cursor as before to page.",json!({"query":{"type":"string","minLength":1,"maxLength":256,"x-max-utf8-bytes":256},"before":integer,"retired":{"type":"boolean"}}),&["query"]));
    }
    result
}
