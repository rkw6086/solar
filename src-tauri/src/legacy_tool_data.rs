//! Upgrade Solar-owned tool metadata inside historical messages and recovery journals.
//! Third-party tool payloads, free text, and signed provider content are opaque.
use serde_json::Value;
use std::collections::HashMap;

fn fields(value: &mut Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for (old, new) in [
        ("orbitId", "spriteId"),
        ("orbitIds", "spriteIds"),
        ("leadOrbitId", "leadSpriteId"),
    ] {
        if let Some(id) = object.remove(old) {
            object.entry(new).or_insert(id);
            changed = true;
        }
    }
    changed
}

fn arguments(name: &str, args: &mut Value) -> bool {
    if !matches!(name, "memory_save" | "orbit_delegate") {
        return false;
    }
    let mut changed = fields(args);
    if name == "memory_save" && args["scope"] == "orbit" {
        args["scope"] = "sprite".into();
        changed = true;
    }
    changed
}

fn receipt(name: &str, value: &mut Value) -> bool {
    if !matches!(
        name,
        "memory_save"
            | "memory_search"
            | "routine_create"
            | "routine_update"
            | "routine_list"
            | "routine_run"
            | "orbit_list"
    ) {
        return false;
    }
    match value {
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= fields(item);
            }
            changed
        }
        Value::String(text) => {
            let Ok(mut record) = serde_json::from_str::<Value>(text) else {
                return false;
            };
            if !matches!(record, Value::Object(_) | Value::Array(_)) || !receipt(name, &mut record)
            {
                return false;
            }
            *text = record.to_string();
            true
        }
        _ => fields(value),
    }
}

fn chat_row(row: &mut Value) -> bool {
    if row["role"] != "tool" {
        return false;
    }
    if let Some(card) = row.get_mut("toolActivity").filter(|card| card.is_object()) {
        let name = card["name"].as_str().unwrap_or_default().to_owned();
        let mut changed = card
            .get_mut("arguments")
            .is_some_and(|args| arguments(&name, args));
        changed |= card
            .get_mut("output")
            .is_some_and(|output| receipt(&name, output));
        return changed;
    }
    // Early chats stored a tool name and its output on consecutive lines.
    if let Some((name, output)) = row["content"]
        .as_str()
        .and_then(|text| text.split_once('\n'))
    {
        let mut record = Value::String(output.into());
        if receipt(name, &mut record) {
            row["content"] = format!("{name}\n{}", record.as_str().unwrap()).into();
            return true;
        }
    }
    false
}

// Follow the protocol containers of Solar's transcript, Rig journal, and older
// provider journals. Never recursively visit a tool's input, output or metadata.
fn protocol(node: &mut Value, calls: &mut HashMap<String, String>) -> bool {
    if let Some(items) = node.as_array_mut() {
        let mut changed = false;
        for item in items {
            changed |= protocol(item, calls);
        }
        return changed;
    }
    let Some(object) = node.as_object_mut() else {
        return false;
    };
    if object.get("type").is_some_and(|kind| kind != "toolresult") {
        return false;
    }
    let signed = object.get("signature").is_some_and(|s| !s.is_null());
    if let Some(function) = object.get_mut("function")
        && let Some(name) = function["name"].as_str().map(str::to_owned)
    {
        let changed = !signed
            && function
                .get_mut("arguments")
                .is_some_and(|a| arguments(&name, a));
        if let Some(id) = object.get("id").and_then(Value::as_str) {
            calls.insert(id.into(), name);
        }
        return changed;
    }
    if let Some(name) = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
        && let Some(id) = object
            .get("tool_use_id")
            .or_else(|| object.get("id"))
            .and_then(Value::as_str)
    {
        calls.insert(id.into(), name.clone());
        return ["input", "arguments"].iter().any(|key| {
            object
                .get_mut(*key)
                .is_some_and(|input| arguments(&name, input))
        });
    }
    let result_id = if object.get("type").and_then(Value::as_str) == Some("toolresult") {
        object.get("id")
    } else {
        object.get("tool_use_id").or_else(|| object.get("call_id"))
    };
    if let Some(name) = result_id
        .and_then(Value::as_str)
        .and_then(|id| calls.get(id))
        && let Some(content) = object.get_mut("content")
    {
        if let Some(parts) = content.as_array_mut() {
            let mut changed = false;
            for part in parts {
                let field = match part["type"].as_str() {
                    Some("text") => "text",
                    Some("json") => "value",
                    _ => continue,
                };
                changed |= part.get_mut(field).is_some_and(|data| receipt(name, data));
            }
            return changed;
        }
        return receipt(name, content);
    }
    // Visit calls before their corresponding results, including pending batches.
    let mut changed = false;
    for key in [
        "run",
        "rig_run",
        "chat_history",
        "new_messages",
        "transcript",
        "tool_result_archive",
        "content",
        "MultiPart",
        "ToolUse",
        "ToolResult",
        "state",
        "ResolvingModel",
        "turn",
        "assistant_content",
        "tool_calls",
        "ResolvingToolCalls",
        "AwaitingAdvance",
        "items",
        "ExecutingTools",
        "tool_call",
        "AwaitingTools",
        "batch",
        "calls",
        "call",
        "Resolved",
        "preresolved_result",
        "effects",
        "result",
        "preresolved",
    ] {
        if let Some(child) = object.get_mut(key) {
            changed |= protocol(child, calls);
        }
    }
    changed
}

pub(super) fn migrate(kind: &str, value: &mut Value) -> bool {
    match kind {
        "messages" | "model_inputs" => chat_row(value),
        "model_contexts" | "history" | "runs" => protocol(value, &mut HashMap::new()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn migrates_correlated_receipts_and_preserves_user_and_mcp_content() {
        let data = r#"{"orbitId":"literal","content":"keep orbitIds verbatim"}"#;
        let mut messages = json!([
            {"role":"User","content":{"Text":data}},
            {"role":"Assistant","content":{"MultiPart":[
                {"ToolUse":{"tool_use_id":"save","name":"memory_save","input":{"orbitIds":["a"],"scope":"orbit","content":data}}},
                {"ToolUse":{"tool_use_id":"external","name":"mcp__foo__save","input":{"orbitIds":["unrelated"]}}},
                {"Reasoning":{"text":data,"signature":"orbitId"}}
            ]}},
            {"role":"User","content":{"MultiPart":[
                {"ToolResult":{"tool_use_id":"save","content":data}},
                {"ToolResult":{"tool_use_id":"external","content":data}}
            ]}}
        ]);
        assert!(migrate("model_contexts", &mut messages));
        assert_eq!(messages[0]["content"]["Text"], data);
        let parts = &messages[1]["content"]["MultiPart"];
        assert_eq!(
            parts[0]["ToolUse"]["input"],
            json!({"spriteIds":["a"],"scope":"sprite","content":data})
        );
        assert_eq!(
            parts[1]["ToolUse"]["input"],
            json!({"orbitIds":["unrelated"]})
        );
        assert_eq!(
            parts[2]["Reasoning"],
            json!({"text":data,"signature":"orbitId"})
        );
        let results = &messages[2]["content"]["MultiPart"];
        let saved: Value =
            serde_json::from_str(results[0]["ToolResult"]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            saved,
            json!({"spriteId":"literal","content":"keep orbitIds verbatim"})
        );
        assert_eq!(results[1]["ToolResult"]["content"], data);
        assert!(!migrate("model_contexts", &mut messages));
    }

    #[test]
    fn migrates_rig_journal_and_old_chat_cards() {
        let raw = r#"{"orbitId":"a","title":"Old routine"}"#;
        let mut journal = json!({"run":{"rig_run":{
            "chat_history":[{"role":"assistant","content":[{"id":"act","function":{"name":"routine_create","arguments":{}}}]}],
            "new_messages":[{"role":"user","content":[{"type":"toolresult","id":"act","content":[{"type":"text","text":raw}]}]}]
        }}});
        assert!(migrate("runs", &mut journal));
        let text = journal
            .pointer("/run/rig_run/new_messages/0/content/0/content/0/text")
            .unwrap()
            .as_str()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap()["spriteId"],
            "a"
        );
        for mut card in [
            json!({"role":"tool","content":format!("routine_create\n{raw}")}),
            json!({"role":"tool","toolActivity":{"name":"routine_create","output":raw}}),
        ] {
            assert!(migrate("messages", &mut card));
            assert!(!migrate("messages", &mut card));
        }
    }
}
