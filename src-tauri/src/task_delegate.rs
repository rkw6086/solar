use super::{RunContext, SpriteRunLock};
use crate::{
    engine::{Engine, validate_text},
    model::{AppEvent, Conversation, Message, Task, now},
};
use serde::Deserialize;
use serde_json::{Value, json};
use solar_agent_core::ToolDefinition;
use solar_tools::ToolOutput;
use std::{sync::Arc, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Args {
    item_id: Option<String>,
    sprite_id: Option<String>,
    brief: Option<String>,
}

pub(super) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "task_delegate".into(),
        description: "Delegate one saved checklist item to a linked thread. Use the itemId returned by task_checklist. A new item defaults to yourself, or choose a Team member with spriteId. A repeated call reports the original run status and any error. It reuses the original assignee and does not launch work again. Review completed results before updating task_checklist. Follow the returned next step for unfinished work.".into(),
        input_schema: json!({"type":"object","properties":{
            "itemId":{"type":"string","minLength":1,"description":"The saved id of an item on this Sprite's checklist in the current thread."},
            "spriteId":{"type":["string","null"],"description":"Optional teammate for a new delegation."},
            "brief":{"type":["string","null"],"maxLength":16000,"description":"Optional instructions for a new delegation."}
        },"required":["itemId"],"additionalProperties":false}),
    }
}

fn delegation_receipt(task: &Task, existing: bool, answer: Option<&str>) -> ToolOutput {
    let next = match task.status.as_str() {
        "completed" => {
            "Review the result with thread_read using conversationId. Mark the parent checklist item completed only if the requested work is verified."
        }
        "queued" | "running" => {
            "The original run is still active. Use thread_read with conversationId to review progress."
        }
        "waiting" => {
            "The original run is waiting for approval. Ask the user to review the pending request in Solar."
        }
        "failed" | "cancelled" | "interrupted" => {
            "Review the linked thread with thread_read using conversationId and check which actions finished. Address the cause and continue any remaining permitted work in the parent. If a new run in the child is needed, ask the user to open that thread and send a follow-up. Keep the checklist blocked until the work can proceed. Repeating task_delegate reports this original run."
        }
        _ => {
            "Use thread_read with conversationId to check the linked work before updating the checklist."
        }
    };
    let mut receipt = json!({
        "conversationId":task.conversation_id,"taskId":task.id,"spriteId":task.sprite_id,
        "status":task.status,"existing":existing,"next":next
    });
    if let Some(text) = answer.filter(|_| task.status == "completed") {
        receipt["result"] = json!(text.chars().take(16_000).collect::<String>());
    }
    if matches!(task.status.as_str(), "failed" | "cancelled" | "interrupted") {
        let error = task
            .error
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(match task.status.as_str() {
                "cancelled" => "The delegated run was cancelled.",
                "interrupted" => "Solar stopped before the delegated run finished.",
                _ => "The delegated run failed. Its record contains no additional error detail.",
            });
        receipt["error"] = json!(error.chars().take(16_000).collect::<String>());
    }
    ToolOutput::json(receipt)
}

impl Engine {
    pub(super) async fn delegate_checklist_item(
        self: &Arc<Self>,
        ctx: &RunContext,
        args: &Value,
    ) -> Result<ToolOutput, String> {
        let args: Args = serde_json::from_value(args.clone())
            .map_err(|e| format!("Invalid checklist delegation: {e}"))?;
        let Some(item_id) = args
            .item_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err("Supply a saved itemId from task_checklist to delegate a task.".into());
        };
        let owner = &ctx.task.sprite_id;
        let requested_target = args
            .sprite_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let saved_target = if requested_target.is_none() {
            self.store
                .checklist_assignee(&ctx.conversation.id, owner, item_id)?
        } else {
            None
        };
        let target = requested_target
            .or(saved_target.as_deref())
            .unwrap_or(owner);
        if !ctx.conversation.sprite_ids.iter().any(|id| id == target) {
            return Err("Choose yourself or a Sprite already in this conversation.".into());
        }
        if ctx.ancestry.len() >= 3
            || (target != owner && ctx.ancestry.iter().any(|id| id == target))
        {
            return Err("This delegation would create a cycle or exceed the depth limit.".into());
        }
        let scope = self.scope_orbits(ctx)?;
        let actor = self.orbit(target)?;
        if !actor.enabled
            || ctx
                .conversation
                .project_id
                .as_ref()
                .is_some_and(|p| !actor.project_ids.contains(p))
        {
            return Err(
                "Choose an enabled Sprite with access to the parent thread’s project.".into(),
            );
        }
        let brief = args
            .brief
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(brief) = brief {
            validate_text(brief, "Task brief", 16_000)?;
        }
        if ctx.token.is_cancelled() {
            return Err("Cancelled".into());
        }
        let (child_id, title) =
            self.store
                .reserve_checklist_thread(&ctx.conversation.id, owner, item_id, target)?;
        let created_at = now();
        let mut ancestry = ctx.ancestry.clone();
        ancestry.push(target.into());
        let conversation = Conversation {
            id: child_id.clone(),
            title: title.clone(),
            objective: String::new(),
            sprite_ids: ctx.conversation.sprite_ids.clone(),
            lead_sprite_id: target.into(),
            project_id: ctx.conversation.project_id.clone(),
            created_at: created_at.clone(),
            main_thread: false,
            parent_conversation_id: Some(ctx.conversation.id.clone()),
            parent_item_id: Some(item_id.to_owned()),
            delegation_ancestry: ancestry.clone(),
            routine_id: None,
            routine_run: false,
        };
        let source = scope.last().ok_or("Delegating Sprite is unavailable")?;
        let mut content = format!("{} delegated this checklist item: {title}", source.name);
        if let Some(brief) = brief {
            content.push_str("\n\n");
            content.push_str(brief);
        }
        let message = Message {
            id: format!("brief-{child_id}"),
            conversation_id: child_id.clone(),
            sprite_id: Some(owner.clone()),
            role: "system".into(),
            content,
            created_at: created_at.clone(),
            attachments: vec![],
            tool_activity: None,
            task_id: None,
        };
        let mut task = Task {
            id: format!("item-{child_id}"),
            conversation_id: child_id.clone(),
            sprite_id: target.into(),
            status: "queued".into(),
            summary: format!("Delegated to {}", actor.name),
            error: None,
            created_at,
            user_message_id: Some(message.id.clone()),
            can_resume: false,
            resumed_from_task_id: None,
            automatic_resume: false,
        };
        let token = ctx.token.child_token();
        {
            let mut active = self.active.lock().map_err(|_| "Task lock unavailable")?;
            let claimed = self
                .store
                .claim_task_thread(&conversation, &task)
                .inspect_err(|_| {
                    let _ = self
                        .store
                        .recover_unclaimed_checklist_threads(Some((owner, &child_id)));
                })?;
            if let Some(previous) = claimed {
                return Ok(delegation_receipt(&previous, true, None));
            }
            let prepared = if token.is_cancelled() {
                Err("Cancelled".into())
            } else {
                self.store.save_delegated_brief(&message)
            };
            if let Err(error) = prepared {
                drop(active);
                let result = self.finish_task(&mut task, Err(error), false, Duration::ZERO);
                return self.finished_delegation_receipt(&task.id, &child_id, result);
            }
            active.insert(task.id.clone(), token.clone());
        }
        let _ = self.events.send(AppEvent::Message(message.clone()));
        let _ = self.events.send(AppEvent::Task(task.clone()));
        self.changed();
        // The parent's run is suspended at this tool call and retains the Sprite lock.
        // A teammate uses the ordinary nonblocking specialist lock to avoid cycles.
        let mode = if target == owner {
            SpriteRunLock::HeldByParent
        } else {
            SpriteRunLock::TrySpecialist
        };
        let task_id = task.id.clone();
        let result = self
            .clone()
            .run_agent_locked(
                RunContext {
                    task,
                    conversation,
                    origin: ctx.origin.clone(),
                    ancestry,
                    history: vec![],
                    pending_prompt: None,
                    progress: Default::default(),
                    token,
                    user_message_id: Some(message.id),
                    model_origin: None,
                },
                mode,
            )
            .await;
        if target != owner {
            let _ = self.stop_screen_share(target).await;
        }
        self.finished_delegation_receipt(&task_id, &child_id, result)
    }

    fn finished_delegation_receipt(
        &self,
        task_id: &str,
        child_id: &str,
        result: Result<String, String>,
    ) -> Result<ToolOutput, String> {
        let saved: Task = self.store.get("tasks", task_id)?.ok_or(
            "The delegated run record is unavailable. Review its linked thread before continuing.",
        )?;
        // The run can fail to persist its final state or to finish housekeeping.
        // Only a terminal record can confirm what happened in the child thread.
        if let Err(error) = &result
            && !matches!(
                saved.status.as_str(),
                "failed" | "cancelled" | "interrupted"
            )
        {
            return Err(format!(
                "Could not confirm the delegated result in thread {child_id}: {error}. Review the thread before continuing."
            ));
        }
        Ok(delegation_receipt(&saved, false, result.as_deref().ok()))
    }

    pub(crate) fn block_interrupted_checklist_item(&self, task: &Task) -> Result<(), String> {
        if !matches!(task.status.as_str(), "cancelled" | "interrupted" | "failed")
            || task.id.strip_prefix("item-") != Some(&task.conversation_id)
        {
            return Ok(());
        }
        let Some(child) = self
            .store
            .get::<Conversation>("conversations", &task.conversation_id)?
        else {
            return Ok(());
        };
        let (Some(parent), Some(item), [.., owner, _target]) = (
            child.parent_conversation_id,
            child.parent_item_id,
            child.delegation_ancestry.as_slice(),
        ) else {
            return Ok(());
        };
        if self
            .store
            .block_checklist_thread(&parent, owner, &item, &child.id)?
        {
            let guidance = match task.error.as_deref() {
                Some("Choose a model for this Sprite in its settings") => {
                    "Choose a model in the delegated Sprite’s settings. Open the linked thread and send a follow-up to continue."
                }
                Some("Connect a model provider in Settings first") => {
                    "Connect a model provider in Settings. Open the linked thread and send a follow-up to continue."
                }
                Some(error) if error.starts_with("That Sprite is busy.") => {
                    "The delegated Sprite was busy. When it is available, open the linked thread and send a follow-up."
                }
                _ => "Open its linked thread to review which actions finished before continuing.",
            };
            self.message(
                &parent,
                Some(task.sprite_id.clone()),
                "system",
                format!(
                    "Checklist task “{}” {}. {guidance}",
                    child.title, task.status
                ),
            )?;
            self.changed();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::add_assistant;

    #[test]
    fn replay_distinguishes_interruption_cancellation_and_pending_approval() {
        let mut task = Task {
            id: "item-child".into(),
            conversation_id: "child".into(),
            sprite_id: "assistant".into(),
            status: "interrupted".into(),
            summary: "Stopped".into(),
            error: Some("Solar stopped before this task finished.".into()),
            created_at: now(),
            user_message_id: None,
            can_resume: false,
            resumed_from_task_id: None,
            automatic_resume: false,
        };
        let receipt = |task: &Task| -> Value {
            serde_json::from_str(&delegation_receipt(task, true, None).content).unwrap()
        };
        let interrupted = receipt(&task);
        assert_eq!(interrupted["status"], "interrupted");
        assert_eq!(interrupted["error"], task.error.as_deref().unwrap());
        task.status = "cancelled".into();
        task.error = None;
        let cancelled = receipt(&task);
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(cancelled["error"], "The delegated run was cancelled.");
        task.status = "waiting".into();
        let waiting = receipt(&task);
        assert_eq!(waiting["status"], "waiting");
        assert!(
            waiting["next"]
                .as_str()
                .unwrap()
                .contains("pending request")
        );
        assert!(waiting.get("error").is_none());
        assert!(waiting.get("result").is_none());
    }

    #[test]
    fn restarting_an_unclaimed_checklist_item_restores_its_status_and_reuses_its_id() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        add_assistant(&engine);
        let main = engine.open_main_thread("assistant").unwrap();
        engine
            .execute_checklist(
                &main.id,
                "assistant",
                &json!({"steps":[{"title":"Inspect chart"}]}),
            )
            .unwrap();
        let item = engine.get_thread_tasks(&main.id).unwrap().remove(0);
        let (reserved, _) = engine
            .store
            .reserve_checklist_thread(&main.id, "assistant", &item.id, "assistant")
            .unwrap();
        drop(engine);
        let engine = Engine::open(root.path().into()).unwrap();
        let recovered = engine.get_thread_tasks(&main.id).unwrap().remove(0);
        assert_eq!(recovered.status, "pending");
        assert_eq!(recovered.thread_id.as_deref(), Some(reserved.as_str()));
        assert_eq!(
            engine
                .store
                .reserve_checklist_thread(&main.id, "assistant", &item.id, "assistant")
                .unwrap()
                .0,
            reserved
        );
        assert_eq!(
            engine.get_thread_tasks(&main.id).unwrap()[0].status,
            "in_progress"
        );
        assert!(engine.bootstrap().unwrap().tasks.is_empty());
    }
}
