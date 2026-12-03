//! Task planning for one Sprite in one conversation. Solar assigns item IDs and dates.
use crate::{
    engine::{Engine, validate_text},
    store::Store,
};
use serde::{Deserialize, Serialize};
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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    steps: Option<Vec<Edit>>,
    #[serde(default, rename = "followThrough")]
    _follow_through: bool,
}

pub(crate) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "task_checklist".into(),
        description: "Read your tasks in this conversation with {}. Send steps to add or update tasks. Add with a title. Update by the returned id, sending only changed fields. Omitted tasks are preserved. Use completed for verified work and blocked when missing information or access prevents progress. At the next local day Solar clears completed tasks and promotes unfinished ones to high priority. Use task_delegate with an item's id to work in a linked sub-thread.".into(),
        input_schema: json!({
            "type":"object", "properties":{
              "followThrough":{"type":"boolean","description":"Set true to keep executing actionable tasks during this run when the user authorized the work. Omit for a plan or status request."},
              "steps":{
                "type":"array", "maxItems":MAX_BATCH, "items":{
                    "type":"object","properties":{
                        "id":{"type":"string","description":"Use the returned item id to update an existing task."},
                        "title":{"type":"string","description":"Short, specific task title. Required for a new task."},
                        "status":{"type":"string","enum":["pending","in_progress","completed","blocked"]},
                        "priority":{"type":"string","enum":["high","normal"]}
                    },"additionalProperties":false
                }
            }},"additionalProperties":false
        }),
    }
}

fn apply(
    store: &Store,
    conversation: &str,
    sprite: &str,
    args: &Value,
    day: &str,
) -> Result<(Vec<Item>, bool), String> {
    let mut edits = serde_json::from_value::<Args>(args.clone())
        .map_err(|error| format!("Invalid task checklist: {error}"))?
        .steps
        .unwrap_or_default();
    if edits.len() > MAX_BATCH {
        return Err(format!("Update at most {MAX_BATCH} tasks per call."));
    }
    for edit in &mut edits {
        if let Some(title) = &mut edit.title {
            *title = title.trim().to_owned();
            validate_text(title, "Task title", 300)?;
        }
        if edit.id.is_none() && edit.title.is_none() {
            return Err("Supply a title for a new task or the id of an existing task.".into());
        }
        if edit.status.as_deref().is_some_and(|status| {
            !matches!(status, "pending" | "in_progress" | "completed" | "blocked")
        }) || edit
            .priority
            .as_deref()
            .is_some_and(|priority| !matches!(priority, "high" | "normal"))
        {
            return Err("Choose a supported task status and priority.".into());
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
