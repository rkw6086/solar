//! Task planning for one Sprite in one conversation. Solar assigns item IDs and dates.
use crate::{
    engine::{Engine, validate_text},
    store::Store,
};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::{Value, json};
use solar_agent_core::ToolDefinition;
use solar_tools::ToolOutput;

const MAX_BATCH: usize = 32;

pub(crate) fn local_day() -> String {
    chrono::Local::now().date_naive().to_string()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Item {
    pub id: String,
    pub sprite_id: String,
    pub title: String,
    pub status: String,
    pub priority: String,
    pub carryover: bool,
    pub created_at: String,
    pub thread_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    pub id: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    // Models can echo a returned item. Its owner, dates and links belong to Solar.
    #[serde(rename = "spriteId")]
    _sprite_id: Option<IgnoredAny>,
    #[serde(rename = "carryover")]
    _carryover: Option<IgnoredAny>,
    #[serde(rename = "createdAt")]
    _created_at: Option<IgnoredAny>,
    #[serde(rename = "threadId")]
    _thread_id: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    steps: Option<Vec<Edit>>,
    #[serde(rename = "followThrough")]
    _follow_through: Option<bool>,
}

pub(crate) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "task_checklist".into(),
        description: "Read your tasks in this conversation with {}. To add a task, send its title and omit id or set id to null. Solar assigns the id. To update a task, use an id from this Sprite’s current checklist and send the changed fields. Omitted tasks are preserved. Use completed for verified work and blocked when missing information or access prevents progress. At the next local day Solar clears completed tasks and promotes unfinished ones to high priority. Use task_delegate with an item's id to work in a linked sub-thread.".into(),
        input_schema: json!({
            "type":"object", "properties":{
              "followThrough":{"type":["boolean","null"],"description":"Set true to keep executing actionable tasks during this run when the user authorized the work. Omit or set to null for a plan or status request."},
              "steps":{
                "type":["array","null"], "maxItems":MAX_BATCH, "items":{
                    "type":"object","properties":{
                        "id":{"type":["string","null"],"description":"Omit or use null to create. For updates, copy the exact id returned by task_checklist in this thread."},
                        "title":{"type":["string","null"],"description":"Required for a new task. Use a short title of at most 300 UTF-8 bytes."},
                        "status":{"type":["string","null"],"enum":["pending","in_progress","completed","blocked",null]},
                        "priority":{"type":["string","null"],"enum":["high","normal",null]}
                    },"additionalProperties":false
                }
            }},"additionalProperties":false
        }),
    }
}

/// Diagnostics and retry policy use stable categories, without copying task
/// titles, identifiers, raw arguments or provider error text into remote logs.
pub(crate) fn failure_kind(error: &str) -> &'static str {
    if error.starts_with("Invalid task checklist:") {
        return "invalid_arguments";
    }
    let step_error = |prefix: &str, separator: &str| {
        let (number, message) = error.strip_prefix(prefix)?.split_once(separator)?;
        number.parse::<usize>().ok().map(|_| message)
    };
    if let Some(message) = step_error("Step ", " needs a ") {
        return match message {
            "status of pending, in_progress, completed, or blocked." => "invalid_status",
            "priority of high or normal." => "invalid_priority",
            _ => "invalid_arguments",
        };
    }
    if step_error("Title for step ", " must contain between 1 and ").is_some() {
        return "invalid_title";
    }
    let error = step_error("Checklist step ", " failed. ").unwrap_or(error);
    match error {
        "Update at most 32 tasks per call." => "batch_too_large",
        "This thread no longer exists." => "thread_unavailable",
        "This Sprite is not in this thread." | "Sprite no longer exists" => "scope",
        "Cancelled" => "cancelled",
        error
            if error.starts_with("Task not found in this Sprite’s checklist for this thread.") =>
        {
            "missing_item"
        }
        _ => "storage_error",
    }
}

fn apply(
    store: &Store,
    conversation: &str,
    sprite: &str,
    args: &Value,
    day: &str,
) -> Result<(Vec<Item>, bool), String> {
    let mut edits = Args::deserialize(args)
        .map_err(|error| format!("Invalid task checklist: {error}"))?
        .steps
        .unwrap_or_default();
    if edits.len() > MAX_BATCH {
        return Err(format!("Update at most {MAX_BATCH} tasks per call."));
    }
    for (index, edit) in edits.iter_mut().enumerate() {
        edit.id = edit
            .id
            .take()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        if let Some(title) = &mut edit.title {
            *title = title.trim().to_owned();
            validate_text(title, &format!("Title for step {}", index + 1), 300)?;
        }
        if edit.id.is_none() && edit.title.is_none() {
            return Err(format!(
                "Step {} needs a title to create a task, or an id from this Sprite’s checklist to update one.",
                index + 1
            ));
        }
        if edit.status.as_deref().is_some_and(|status| {
            !matches!(status, "pending" | "in_progress" | "completed" | "blocked")
        }) {
            return Err(format!(
                "Step {} needs a status of pending, in_progress, completed, or blocked.",
                index + 1
            ));
        }
        if edit
            .priority
            .as_deref()
            .is_some_and(|priority| !matches!(priority, "high" | "normal"))
        {
            return Err(format!(
                "Step {} needs a priority of high or normal.",
                index + 1
            ));
        }
    }
    store.edit_checklist(conversation, sprite, &edits, day)
}

impl Engine {
    pub(crate) fn execute_checklist(
        &self,
        conversation: &str,
        sprite: &str,
        arguments: &Value,
    ) -> Result<ToolOutput, String> {
        let (items, changed) = apply(&self.store, conversation, sprite, arguments, &local_day())?;
        if changed {
            self.changed();
        }
        Ok(ToolOutput::json(json!({"steps":items})))
    }

    pub(crate) fn get_thread_tasks(&self, conversation: &str) -> Result<Vec<Item>, String> {
        let (items, changed) = self.store.visible_checklist(conversation, &local_day())?;
        if changed {
            self.changed();
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::add_assistant;

    #[test]
    fn model_can_round_trip_returned_steps_without_changing_their_owner_dates_or_links() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().into()).unwrap();
        add_assistant(&engine);
        let thread = engine.open_main_thread("assistant").unwrap();
        let call = |args: Value| -> Result<Value, String> {
            let output = engine.execute_checklist(&thread.id, "assistant", &args)?;
            serde_json::from_str(&output.content).map_err(|e| e.to_string())
        };
        let added = call(json!({"followThrough":null,"steps":[
            {"id":"  ","title":"Review totals","status":null,"priority":null},
            {"id":null,"title":"Check units"}
        ]}))
        .unwrap();
        let first = &added["steps"][0];
        let id = first["id"].as_str().unwrap();
        let (child, _) = engine
            .store
            .reserve_checklist_thread(&thread.id, "assistant", id, "assistant")
            .unwrap();
        let mut echoed = call(json!({"followThrough":null,"steps":null})).unwrap();
        assert_eq!(echoed["steps"][0]["threadId"], child);
        echoed["steps"][0]["status"] = json!("completed");
        echoed["steps"][0]["priority"] = json!("high");
        let saved = call(echoed.clone()).unwrap();
        assert_eq!(saved, echoed);

        echoed["steps"][0]["spriteId"] = json!("outsider");
        echoed["steps"][0]["carryover"] = json!(true);
        echoed["steps"][0]["createdAt"] = json!("1970-01-01");
        echoed["steps"][0]["threadId"] = Value::Null;
        assert_eq!(call(echoed).unwrap(), saved);
        let retry = json!({"steps":[{
            "id":"","title":"Review totals","status":"pending","priority":"normal"
        }]});
        assert_eq!(call(retry).unwrap(), saved);

        let bad_batch = json!({"steps":[
            {"id":id,"status":"pending"},
            {"id":"invented-id","title":"Must not be created"}
        ]});
        let error = call(bad_batch).unwrap_err();
        assert!(
            error.contains("step 2") && error.contains("this thread"),
            "{error}"
        );
        assert_eq!(failure_kind(&error), "missing_item");
        assert_eq!(call(json!({})).unwrap(), saved);
        assert!(call(json!({"steps":[{"id":id,"dueDate":"tomorrow"}]})).is_err());
        assert_eq!(call(json!({})).unwrap(), saved);
        let by_title =
            call(json!({"steps":[{"title":"Check units","status":"completed","priority":"high"}]}))
                .unwrap();
        let units = by_title["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["title"] == "Check units")
            .unwrap();
        assert_eq!(units["status"], "completed");
        assert_eq!(units["priority"], "high");
    }

    #[test]
    fn failures_report_content_free_categories_from_real_handler_errors() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().into()).unwrap();
        add_assistant(&engine);
        let thread = engine.open_main_thread("assistant").unwrap();
        for (args, expected) in [
            (
                json!({"followThrough":"Task not found"}),
                "invalid_arguments",
            ),
            (
                json!({"steps":[{"id":null,"title":null}]}),
                "invalid_arguments",
            ),
            (json!({"steps":[{"title":"  "}]}), "invalid_title"),
            (
                json!({"steps":[{"title":"x","status":"?"}]}),
                "invalid_status",
            ),
            (
                json!({"steps":[{"title":"x","priority":"?"}]}),
                "invalid_priority",
            ),
            (
                json!({"steps":vec![json!({"title":"x"});MAX_BATCH + 1]}),
                "batch_too_large",
            ),
            (
                json!({"steps":[{"id":"unknown","status":"completed"}]}),
                "missing_item",
            ),
        ] {
            let error = engine
                .execute_checklist(&thread.id, "assistant", &args)
                .unwrap_err();
            assert_eq!(failure_kind(&error), expected, "{error}");
        }
        let missing = engine
            .execute_checklist("missing-thread", "assistant", &json!({}))
            .unwrap_err();
        let forbidden = engine
            .execute_checklist(&thread.id, "outsider", &json!({}))
            .unwrap_err();
        assert_eq!(failure_kind(&missing), "thread_unavailable");
        assert_eq!(failure_kind(&forbidden), "scope");
        assert_eq!(failure_kind("database is locked"), "storage_error");
    }

    #[test]
    fn checklist_schema_allows_null_for_optional_provider_arguments() {
        let properties = definition().input_schema["properties"].clone();
        let fields = &properties["steps"]["items"]["properties"];
        for schema in [
            &properties["steps"],
            &properties["followThrough"],
            &fields["id"],
            &fields["title"],
            &fields["status"],
            &fields["priority"],
        ] {
            assert!(schema["type"].as_array().unwrap().contains(&json!("null")));
        }
        for field in ["status", "priority"] {
            assert!(
                fields[field]["enum"]
                    .as_array()
                    .unwrap()
                    .contains(&Value::Null)
            );
        }
    }

    #[test]
    fn local_date_rollover_preserves_ids_links_and_only_unfinished_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().into()).unwrap();
        add_assistant(&engine);
        let mut other = engine.orbit("assistant").unwrap();
        other.id = "other".into();
        other.name = "Other".into();
        engine.save_orbit(other).unwrap();
        let group = engine
            .create_conversation(
                vec!["assistant".into(), "other".into()],
                "assistant".into(),
                "Demo".into(),
                None,
            )
            .unwrap();
        let today = chrono::Local::now().date_naive();
        let day = today.to_string();
        let next = today.succ_opt().unwrap().to_string();
        let (saved,_) = apply(&engine.store, &group.id,"assistant", &json!({"steps":[
            {"title":"Research part A"},{"title":"Already finished","status":"completed"},{"title":"Check with owner","status":"blocked"}
        ]}),&day).unwrap();
        let first = &saved[0].id;
        let (child, _) = engine
            .store
            .reserve_checklist_thread(&group.id, "assistant", first, "other")
            .unwrap();
        assert_eq!(
            engine
                .store
                .reserve_checklist_thread(&group.id, "assistant", first, "other")
                .unwrap()
                .0,
            child
        );
        assert!(
            engine
                .store
                .reserve_checklist_thread(&group.id, "assistant", first, "assistant")
                .is_err()
        );
        assert!(
            engine
                .store
                .reserve_checklist_thread(&group.id, "assistant", &saved[1].id, "other")
                .is_err()
        );
        drop(engine);
        let engine = Engine::open(dir.path().into()).unwrap();
        let store = &engine.store;
        assert_eq!(engine.get_thread_tasks(&group.id).unwrap().len(), 3);
        assert!(
            apply(store, &group.id, "other", &json!({}), &day)
                .unwrap()
                .0
                .is_empty()
        );
        let direct = engine.open_main_thread("assistant").unwrap();
        assert!(
            apply(store, &direct.id, "assistant", &json!({}), &day)
                .unwrap()
                .0
                .is_empty()
        );

        assert!(store.rollover_checklists(&next).unwrap());
        assert!(!store.rollover_checklists(&next).unwrap());
        let (tasks, _) = apply(
            store,
            &group.id,
            "assistant",
            &json!({"steps":[{"title":"Today's work","priority":"high"}]}),
            &next,
        )
        .unwrap();
        assert_eq!(
            tasks.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
            ["Research part A", "Check with owner", "Today's work"]
        );
        assert_eq!(tasks[0].thread_id.as_deref(), Some(child.as_str()));
        assert!(
            tasks[..2]
                .iter()
                .all(|t| t.priority == "high" && t.carryover)
        );
        assert!(!tasks[2].carryover);
        assert_eq!(&tasks[0].id, first);
        let rejected =
            json!({"steps":[{"title":"Rolled back too"},{"id":saved[1].id,"status":"pending"}]});
        assert!(apply(store, &group.id, "assistant", &rejected, &next).is_err());
        assert_eq!(
            apply(store, &group.id, "assistant", &json!({}), &next)
                .unwrap()
                .0
                .len(),
            3
        );
        assert!(
            apply(
                store,
                &group.id,
                "other",
                &json!({"steps":[{"id":first,"status":"completed"}]}),
                &next
            )
            .is_err()
        );
        let (items, _) = apply(
            store,
            &group.id,
            "assistant",
            &json!({"steps":[{"id":first,"status":"completed","priority":"normal"}]}),
            &next,
        )
        .unwrap();
        assert_eq!(items[0].status, "completed");
        assert_eq!(items[0].priority, "high");
        let (items, _) = apply(
            store,
            &group.id,
            "assistant",
            &json!({"steps":[{"title":"Today's work"}]}),
            &next,
        )
        .unwrap();
        assert_eq!(items.len(), 3, "a retried addition must reuse its item ID");
    }
}
