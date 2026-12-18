//! Goal-scoped planning. Solar assigns goal, item and execution IDs independently.
#[path = "goals.rs"]
mod goals;
use crate::{
    engine::{Engine, validate_text},
    store::Store,
};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::{Value, json};
use solar_agent_core::ToolDefinition;
use solar_tools::ToolOutput;

pub(crate) const MISSING_ITEM: &str = "Task not found in this Sprite’s checklist for this thread. Call task_checklist with {} and use an id from the same goal. To create a task, send a title and omit id.";
const MAX_BATCH: usize = 32;
const MAX_PROMPT_BYTES: usize = 16_000;
const MAX_NOTE_BYTES: usize = 4_000;
const MAX_DEPENDENCIES: usize = 32;

pub(crate) fn local_day() -> String {
    chrono::Local::now().date_naive().to_string()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Goal {
    pub id: String,
    pub title: String,
    pub objective: String,
    pub success_criteria: String,
    pub priority: String,
    pub status: String,
    pub summary: String,
    pub created_at: String,
    pub updated_at: String,
    pub conversation_id: String,
    pub completed: usize,
    pub total: usize,
    pub current: bool,
    pub inherited: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct GoalEdit {
    title: Option<String>,
    objective: Option<String>,
    success_criteria: Option<String>,
    priority: Option<String>,
    summary: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Item {
    pub id: String,
    pub sprite_id: String,
    pub title: String,
    pub prompt: String,
    pub success_criteria: String,
    pub progress: String,
    pub verification: String,
    pub depends_on: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub job_paused: bool,
    pub status: String,
    pub priority: String,
    pub carryover: bool,
    pub created_at: String,
    pub thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<Goal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_day: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Edit {
    pub id: Option<String>,
    pub title: Option<String>,
    pub prompt: Option<String>,
    pub success_criteria: Option<String>,
    pub progress: Option<String>,
    pub verification: Option<String>,
    pub depends_on: Option<Vec<String>>,
    pub status: Option<String>,
    pub priority: Option<String>,
    // Models can echo a returned item. Its owner, dates and links belong to Solar.
    #[serde(rename = "spriteId")]
    _sprite_id: Option<IgnoredAny>,
    #[serde(rename = "carryover")]
    _carryover: Option<IgnoredAny>,
    #[serde(rename = "createdAt")]
    _created_at: Option<IgnoredAny>,
    #[serde(rename = "completedDay")]
    _completed_day: Option<IgnoredAny>,
    #[serde(rename = "threadId")]
    _thread_id: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(rename = "goalId")]
    goal_id: Option<String>,
    goal: Option<GoalEdit>,
    #[serde(rename = "listGoals")]
    list_goals: Option<bool>,
    steps: Option<Vec<Edit>>,
    #[serde(rename = "followThrough")]
    _follow_through: Option<bool>,
}

pub(crate) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "task_checklist".into(),
        description: "Use a separate goal for each multi-step request. Read the current goal with {}, find past goals with listGoals:true, or read/continue one with goalId. Start a new goal with goal and steps, omitting goalId. Include goalId for edits to an existing goal. Add steps with a title, prompt and successCriteria, omitting id. Update by exact step id. Null and omitted fields are preserved. Record progress and verification. Mark verified work completed, or use blocked when missing access or information. Use task_delegate with a step id for linked work.".into(),
        input_schema: json!({
            "type":"object", "properties":{
              "listGoals":{"type":["boolean","null"],"description":"Read the goal directory, including archived goals. Do not include edits."},
              "goalId":{"type":["string","null"],"description":"Saved goal ID for a follow-up. Never invent IDs."},
              "goal":{"type":["object","null"],"additionalProperties":false,"properties":{
                  "title":{"type":["string","null"],"maxLength":160,"description":"Short name of the outcome."},
                  "objective":{"type":["string","null"],"maxLength":MAX_NOTE_BYTES},
                  "successCriteria":{"type":["string","null"],"maxLength":MAX_NOTE_BYTES},
                  "priority":{"type":["string","null"],"enum":["normal","high",null]},
                  "summary":{"type":["string","null"],"maxLength":MAX_NOTE_BYTES,"description":"Completion summary with evidence, limitations and outcome."}
              }},
              "followThrough":{"type":["boolean","null"],"description":"Set true for each goal the user wants executed. With goalId and no steps, this activates all unfinished, unblocked tasks in that saved goal. To execute a subset, include only those step IDs. Set false for planning only. Omit to read or to keep the current authorization."},
              "steps":{
                "type":["array","null"], "maxItems":MAX_BATCH, "items":{
                    "type":"object","properties":{
                        "id":{"type":["string","null"],"description":"Omit or use null to create. For updates, copy the exact id returned by task_checklist in this thread."},
                        "title":{"type":["string","null"],"description":"Required for a new task. Use a short title of at most 300 UTF-8 bytes."},
                        "prompt":{"type":["string","null"],"maxLength":MAX_PROMPT_BYTES,"description":"Self-contained instructions, scope, constraints and required context. Never include credentials. Defaults to the title. At most 16000 UTF-8 bytes."},
                        "successCriteria":{"type":["string","null"],"maxLength":MAX_NOTE_BYTES,"description":"How to tell the task is done, including checks to perform. At most 4000 UTF-8 bytes."},
                        "progress":{"type":["string","null"],"maxLength":MAX_NOTE_BYTES,"description":"Verified progress, next step or reason for a blocker. At most 4000 UTF-8 bytes."},
                        "verification":{"type":["string","null"],"maxLength":MAX_NOTE_BYTES,"description":"Evidence and check results supporting completion. At most 4000 UTF-8 bytes."},
                        "dependsOn":{"type":["array","null"],"maxItems":MAX_DEPENDENCIES,"items":{"type":"string"},"description":"Existing task IDs on this checklist that must finish first. Use [] to clear."},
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
        error if error.starts_with("Invalid task checklist:") => "invalid_arguments",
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

fn apply_job(
    store: &Store,
    conversation: &str,
    sprite: &str,
    args: &Value,
    day: &str,
    job_id: Option<&str>,
) -> Result<(Vec<Item>, bool), String> {
    let args = parse_args(args)?;
    store.edit_job_checklist(
        conversation,
        sprite,
        &args.steps.unwrap_or_default(),
        day,
        job_id,
    )
}

fn parse_args(args: &Value) -> Result<Args, String> {
    let mut args =
        Args::deserialize(args).map_err(|error| format!("Invalid task checklist: {error}"))?;
    let edits = args.steps.get_or_insert_with(Vec::new);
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
        for (field, value, limit) in [
            ("prompt", &mut edit.prompt, MAX_PROMPT_BYTES),
            (
                "successCriteria",
                &mut edit.success_criteria,
                MAX_NOTE_BYTES,
            ),
            ("progress", &mut edit.progress, MAX_NOTE_BYTES),
            ("verification", &mut edit.verification, MAX_NOTE_BYTES),
        ] {
            if let Some(text) = value {
                *text = text.trim().to_owned();
                if text.len() > limit {
                    return Err(format!(
                        "Invalid task checklist: {field} for step {} exceeds {limit} UTF-8 bytes.",
                        index + 1
                    ));
                }
            }
        }
        if let Some(deps) = &mut edit.depends_on {
            if deps.len() > MAX_DEPENDENCIES {
                return Err(format!(
                    "Invalid task checklist: at most {MAX_DEPENDENCIES} dependencies per step."
                ));
            }
            let mut seen = std::collections::HashSet::new();
            for id in deps {
                *id = id.trim().to_owned();
                if crate::validation::validate_id(id).is_err() || !seen.insert(id.as_str()) {
                    return Err(format!(
                        "Invalid task checklist: dependsOn for step {} must contain distinct saved task IDs.",
                        index + 1
                    ));
                }
            }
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
    Ok(args)
}

impl Engine {
    #[cfg(test)]
    pub(crate) fn execute_checklist(
        &self,
        conversation: &str,
        sprite: &str,
        arguments: &Value,
    ) -> Result<ToolOutput, String> {
        if arguments.get("goal").is_some() || arguments.get("goalId").is_some() {
            let request = self.prepare_checklist(conversation, sprite, arguments, None)?;
            return self.save_checklist(conversation, sprite, request, None);
        }
        self.execute_job_checklist(conversation, sprite, arguments, None)
    }

    pub(crate) fn execute_job_checklist(
        &self,
        conversation: &str,
        sprite: &str,
        arguments: &Value,
        job_id: Option<&str>,
    ) -> Result<ToolOutput, String> {
        let (mut items, changed) = apply_job(
            &self.store,
            conversation,
            sprite,
            arguments,
            &local_day(),
            job_id,
        )?;
        if changed {
            self.changed();
        }
        // Control of a job belongs to Solar, not the model or a saved prompt.
        for item in &mut items {
            item.job_id = None;
            item.job_paused = false;
        }
        Ok(ToolOutput::json(json!({"steps":items})))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::add_assistant;

    fn apply(
        store: &Store,
        conversation: &str,
        sprite: &str,
        args: &Value,
        day: &str,
    ) -> Result<(Vec<Item>, bool), String> {
        apply_job(store, conversation, sprite, args, day, None)
    }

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
        echoed["steps"][0]["completedDay"] = json!(local_day());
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
                json!({"steps":[{"title":"x","prompt":"☀".repeat(MAX_PROMPT_BYTES / 3 + 1)}]}),
                "invalid_arguments",
            ),
            (
                json!({"steps":[{"title":"x","progress":"x".repeat(MAX_NOTE_BYTES + 1)}]}),
                "invalid_arguments",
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
            &properties["goal"],
            &properties["goalId"],
            &properties["listGoals"],
            &properties["followThrough"],
            &fields["id"],
            &fields["title"],
            &fields["prompt"],
            &fields["successCriteria"],
            &fields["progress"],
            &fields["verification"],
            &fields["dependsOn"],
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
    fn exact_title_retries_never_adopt_instructions_from_an_unrelated_job() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().into()).unwrap();
        add_assistant(&engine);
        let thread = engine.open_main_thread("assistant").unwrap().id;
        let args = json!({"steps":[{"title":"Test the app"}]});
        let old = json!({"steps":[{"title":"Test the app","prompt":"Earlier project."}]});
        engine
            .execute_checklist(&thread, "assistant", &old)
            .unwrap();
        for job in ["one", "one", "two", "two"] {
            engine
                .execute_job_checklist(&thread, "assistant", &args, Some(job))
                .unwrap();
        }
        let (items, _) = engine
            .store
            .visible_checklist(&thread, &local_day())
            .unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].prompt, "Earlier project.");
        assert!(items[0].job_id.is_none());
        for (item, job) in items[1..].iter().zip(["one", "two"]) {
            assert_eq!(item.job_id.as_deref(), Some(job));
            assert_eq!(item.prompt, "Test the app");
        }
    }

    #[test]
    fn task_details_survive_restart_and_only_authorized_edits_join_a_job() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().into()).unwrap();
        add_assistant(&engine);
        let thread = engine.open_main_thread("assistant").unwrap().id;
        let old = engine
            .execute_checklist(
                &thread,
                "assistant",
                &json!({"steps":[
                    {"title":"Legacy task"}, {"title":"Another plan"}
                ]}),
            )
            .unwrap();
        let old: Value = serde_json::from_str(&old.content).unwrap();
        let legacy = &old["steps"][0]["id"];
        let path = engine
            .store
            .orbit_dir("assistant")
            .unwrap()
            .join("orbit.sqlite");
        drop(engine);
        // Simulate the previous schema, which only had thread_checklists.
        rusqlite::Connection::open(path)
            .unwrap()
            .execute_batch(
                "DROP TABLE thread_checklist_dependencies; DROP TABLE thread_checklist_details;",
            )
            .unwrap();
        let engine = Engine::open(dir.path().into()).unwrap();
        let execute = |args: Value| {
            engine.execute_job_checklist(&thread, "assistant", &args, Some("current-job"))
        };
        execute(json!({"followThrough":true})).unwrap();
        let items = engine.get_thread_tasks(&thread).unwrap();
        assert!(items.iter().all(|item| item.job_id.is_none()));
        assert_eq!(items[0].prompt, "Legacy task");
        let saved = execute(json!({"steps":[
            {"id":legacy, "prompt":"Inspect the widget.", "progress":"Build succeeded",
             "successCriteria":"It blinks.", "verification":"Compiled."},
            {"title":"Check again","dependsOn":[legacy]},
            {"id":old["steps"][1]["id"]},
            {"title":"Finished before","status":"completed"}
        ]}))
        .unwrap();
        assert!(!saved.content.contains("jobId") && !saved.content.contains("jobPaused"));
        assert!(execute(json!({"steps":[{"id":legacy, "jobId":"forged"}]})).is_err());
        engine
            .execute_checklist(
                &thread,
                "assistant",
                &json!({"steps":[
                    {"id":legacy, "status":"in_progress", "progress":"Running tests", "prompt":null}
                ]}),
            )
            .unwrap();
        drop(engine);
        let engine = Engine::open(dir.path().into()).unwrap();
        let (items, _) = engine
            .store
            .visible_checklist(&thread, &local_day())
            .unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].prompt, "Inspect the widget.");
        assert_eq!(items[0].progress, "Running tests");
        assert_eq!(items[0].verification, "Compiled.");
        assert_eq!(items[0].success_criteria, "It blinks.");
        assert_eq!(items[2].depends_on, [items[0].id.clone()]);
        assert_eq!(items[0].job_id.as_deref(), Some("current-job"));
        assert_eq!(items[2].job_id.as_deref(), Some("current-job"));
        assert!(items[1].job_id.is_none() && items[3].job_id.is_none());
    }

    #[test]
    fn dependencies_are_scoped_acyclic_and_keep_completed_prerequisites() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("test.sqlite")).unwrap();
        for id in ["one", "two"] {
            store
                .put(
                    "conversations",
                    id,
                    &json!({
                        "id":id,"title":"Chat","spriteIds":["first","other"],
                        "leadSpriteId":"first","createdAt":"today"
                    }),
                )
                .unwrap();
        }
        let day = local_day();
        let new = json!({"steps":[{"title":"First"},{"title":"Second"},{"title":"Third"}]});
        let (saved, _) = apply(&store, "one", "first", &new, &day).unwrap();
        let a = &saved[0].id;
        let b = &saved[1].id;
        let c = &saved[2].id;
        let edit = |steps: Value| apply(&store, "one", "first", &json!({"steps":steps}), &day);
        edit(json!([{"id":b,"dependsOn":[a]},{"id":c,"dependsOn":[a,b]}])).unwrap();
        let err = edit(json!([{"id":b,"status":"completed"}])).unwrap_err();
        assert!(err.contains("prerequisites"));
        for (thread, sprite) in [("one", "other"), ("two", "first")] {
            let (outside, _) = apply(&store, thread, sprite, &new, &day).unwrap();
            assert!(edit(json!([{"id":a,"dependsOn":[outside[0].id]}])).is_err());
        }
        for deps in [json!([a]), json!([c]), json!([b, b]), json!(["unknown"])] {
            let err = edit(json!([{"id":a, "progress":"not saved","dependsOn":deps}])).unwrap_err();
            assert_eq!(failure_kind(&err), "invalid_arguments");
        }
        let items = edit(json!([])).unwrap().0;
        assert!(items[0].progress.is_empty() && items[0].depends_on.is_empty());
        assert!(
            store
                .reserve_checklist_thread("one", "first", b, "first")
                .is_err()
        );
        edit(json!([{"id":a,"status":"completed"}])).unwrap();
        assert!(
            store
                .reserve_checklist_thread("one", "first", b, "first")
                .is_ok()
        );
        let items = edit(json!([])).unwrap().0;
        assert_eq!(items.len(), 3);
        assert_eq!(items[1].depends_on, std::slice::from_ref(a));
        assert_eq!(items[2].depends_on, [a.clone(), b.clone()]);
        let (items, _) = edit(json!([{"id":b,"dependsOn":[c]}, {"id":c,"dependsOn":[]}])).unwrap();
        assert_eq!(items[1].depends_on, std::slice::from_ref(c));
        assert!(items[2].depends_on.is_empty());
    }

    #[test]
    fn day_change_preserves_legacy_history_priorities_and_links() {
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

        let (tasks, _) = apply(
            store,
            &group.id,
            "assistant",
            &json!({"steps":[{"title":"Today's work","priority":"high"}]}),
            &next,
        )
        .unwrap();
        assert_eq!(tasks.len(), 4);
        assert_eq!(tasks[0].title, "Today's work");
        let original = tasks.iter().find(|item| &item.id == first).unwrap();
        assert_eq!(original.thread_id.as_deref(), Some(child.as_str()));
        assert_eq!(original.priority, "normal");
        assert!(!original.carryover);
        assert!(
            tasks
                .iter()
                .any(|item| item.id == saved[1].id && item.completed_day.as_ref() == Some(&day))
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
        let original = items.iter().find(|item| &item.id == first).unwrap();
        assert_eq!(original.status, "completed");
        assert_eq!(original.priority, "normal");
        let (items, _) = apply(
            store,
            &group.id,
            "assistant",
            &json!({"steps":[{"title":"Today's work"}]}),
            &next,
        )
        .unwrap();
        assert_eq!(items.len(), 4, "a retried addition must reuse its item ID");
    }
}
