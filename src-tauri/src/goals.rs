//! A goal lives in its owner's database. A thread can point to an existing goal,
//! but a pointer never grants permission to read a different audience's tasks.
use super::{
    Edit, Engine, Goal, GoalEdit, Item, MAX_NOTE_BYTES, MISSING_ITEM, ToolOutput, Value, json,
    local_day, parse_args, validate_text,
};
use crate::model::{Conversation, id, now};
use std::collections::HashSet;

const FOCUS: &str = "task_goal_focus";
const NO_GOAL: &str =
    "Invalid task checklist: goal unavailable here. Use listGoals to find this Orbit’s goals.";

#[derive(serde::Serialize, serde::Deserialize)]
struct Focus {
    id: String,
    // Sprite-era profiles stored the owner as `sprite`.
    #[serde(alias = "sprite")]
    orbit: String,
    origin: String,
}

fn same_scope(chat: &Conversation, other: &Conversation) -> bool {
    chat.id == other.id
        || (direct(chat)
            && direct(other)
            && chat.orbit_ids == other.orbit_ids
            && chat.lead_orbit_id == other.lead_orbit_id
            && chat.project_id == other.project_id)
}

fn direct(chat: &Conversation) -> bool {
    chat.orbit_ids.len() == 1
        && chat.routine_id.is_none()
        && !chat.routine_run
        && chat.parent_conversation_id.is_none()
        && chat.delegation_ancestry.is_empty()
}

impl Item {
    pub(crate) fn goal_id(&self) -> Option<&str> {
        self.goal.as_ref().map(|g| g.id.as_str())
    }
}

impl Goal {
    fn apply(&mut self, edit: GoalEdit) -> Result<(), String> {
        if let Some(title) = edit.title {
            validate_text(title.trim(), "Goal title", 160)
                .map_err(|e| format!("Invalid task checklist: {e}"))?;
            self.title = title.trim().to_owned();
        }
        for (field, text) in [
            (&mut self.objective, edit.objective),
            (&mut self.success_criteria, edit.success_criteria),
            (&mut self.summary, edit.summary),
        ] {
            if let Some(text) = text {
                if text.len() > MAX_NOTE_BYTES {
                    return Err(format!(
                        "Invalid task checklist: goal notes must fit in {MAX_NOTE_BYTES} UTF-8 bytes each."
                    ));
                }
                *field = text.trim().to_owned();
            }
        }
        if let Some(priority) = edit.priority {
            if !matches!(priority.as_str(), "normal" | "high") {
                return Err("Invalid task checklist: goal priority must be high or normal.".into());
            }
            self.priority = priority;
        }
        Ok(())
    }
}

pub(crate) struct ChecklistRequest {
    pub goal: Option<Goal>,
    pub items: Vec<Item>,
    pub edits: Vec<Edit>,
    pub write: bool,
    directory: bool,
}

impl ChecklistRequest {
    pub(crate) fn activate_goal(&mut self) -> Result<(), String> {
        if self.goal.as_ref().is_some_and(|g| g.status == "paused") {
            return Err(
                "Invalid task checklist: this goal is paused. Wait for the user to resume it."
                    .into(),
            );
        }
        self.edits.extend(
            self.items
                .iter()
                .filter(|item| matches!(item.status.as_str(), "pending" | "in_progress"))
                .map(|item| Edit {
                    id: Some(item.id.clone()),
                    ..Default::default()
                }),
        );
        self.write = true;
        Ok(())
    }
}

impl Engine {
    fn task_thread(&self, thread: &str) -> Result<Conversation, String> {
        self.store
            .get("conversations", thread)?
            .ok_or_else(|| "This thread no longer exists.".into())
    }

    // Only direct chats with exactly the same audience and project can share
    // a working set. A Team, routine run or child has a private scope.
    fn other_goal_items(&self, chat: &Conversation) -> Result<Vec<Item>, String> {
        if !direct(chat) {
            return Ok(Vec::new());
        }
        let threads: Vec<_> = self
            .store
            .list::<Conversation>("conversations")?
            .into_iter()
            .filter(|c| c.id != chat.id && same_scope(chat, c))
            .map(|c| c.id)
            .collect();
        if threads.is_empty() {
            return Ok(Vec::new());
        }
        self.store.owner_goal_items(&chat.lead_orbit_id, &threads)
    }

    fn inherited_item(&self, child: &Conversation) -> Result<Option<Item>, String> {
        let (Some(parent), Some(item_id), [.., owner, target]) = (
            &child.parent_conversation_id,
            &child.parent_item_id,
            child.delegation_ancestry.as_slice(),
        ) else {
            return Ok(None);
        };
        let Some(origin) = self.store.get::<Conversation>("conversations", parent)? else {
            return Ok(None);
        };
        if target != &child.lead_orbit_id
            || !origin.permits_responder(owner)
            || !origin.orbit_ids.contains(target)
            || child.project_id != origin.project_id
            || !child.orbit_ids.iter().all(|s| origin.orbit_ids.contains(s))
        {
            return Ok(None);
        }
        let mut linked = self
            .store
            .owner_goal_items(owner, std::slice::from_ref(parent))?
            .into_iter()
            .find(|i| &i.id == item_id && i.thread_id.as_ref() == Some(&child.id));
        if let Some(item) = &mut linked {
            if let Some(goal) = &mut item.goal {
                goal.inherited = true;
            }
            item.job_id = None;
        }
        Ok(linked)
    }

    pub(crate) fn focus_goal(&self, thread: &str, orbit: &str, goal: &Goal) -> Result<(), String> {
        self.store.put(
            FOCUS,
            thread,
            &Focus {
                id: goal.id.clone(),
                origin: goal.conversation_id.clone(),
                orbit: orbit.to_string(),
            },
        )
    }

    // The collapsed header needs counts, not years of prompts and evidence.
    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn get_current_goal(&self, thread: &str) -> Result<Option<Goal>, String> {
        let chat = self.task_thread(thread)?;
        if let Some(focus) = self.store.get::<Focus>(FOCUS, thread)?
            && chat.orbit_ids.contains(&focus.orbit)
            && (focus.origin == thread
                || self
                    .store
                    .get::<Conversation>("conversations", &focus.origin)?
                    .is_some_and(|other| same_scope(&chat, &other)))
            && let Some(mut goal) =
                self.store
                    .goal_summary(&focus.origin, &focus.orbit, &focus.id)?
        {
            goal.current = true;
            return Ok(Some(goal));
        }
        Ok(self
            .inherited_item(&chat)?
            .and_then(|i| i.goal)
            .map(|mut g| {
                g.current = true;
                g
            }))
    }

    pub(crate) fn get_thread_tasks(&self, thread: &str) -> Result<Vec<Item>, String> {
        let chat = self.task_thread(thread)?;
        let (mut items, _) = self.store.visible_checklist(thread, &local_day())?;
        items.extend(self.other_goal_items(&chat)?);
        items.extend(self.inherited_item(&chat)?);
        self.decorate_task_jobs(thread, &mut items)?;
        let saved = self.store.get::<Focus>(FOCUS, thread)?.map(|f| f.id);
        let focus = saved
            .filter(|id| items.iter().any(|i| i.goal_id() == Some(id)))
            .or_else(|| {
                items
                    .iter()
                    .filter_map(|i| i.goal.as_ref())
                    .find(|g| g.inherited)
                    .map(|g| g.id.clone())
            });
        for goal in items.iter_mut().filter_map(|item| item.goal.as_mut()) {
            goal.current = focus.as_ref() == Some(&goal.id);
        }
        // Stable sorting keeps the existing priority order within each list.
        items.sort_by(|a, b| {
            let rank = |item: &Item| {
                item.goal
                    .as_ref()
                    .map_or((false, item.status != "completed", false), |g| {
                        (g.current, g.status != "completed", g.priority == "high")
                    })
            };
            rank(b).cmp(&rank(a)).then_with(|| {
                b.goal
                    .as_ref()
                    .map(|g| &g.updated_at)
                    .cmp(&a.goal.as_ref().map(|g| &g.updated_at))
            })
        });
        Ok(items)
    }

    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn selected_goal(
        &self,
        thread: &str,
        goal_id: &str,
    ) -> Result<(String, Goal), String> {
        self.get_thread_tasks(thread)?
            .into_iter()
            .find_map(|i| {
                i.goal
                    .filter(|g| !g.inherited && g.id == goal_id)
                    .map(|g| (i.orbit_id, g))
            })
            .ok_or_else(|| NO_GOAL.into())
    }

    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn set_current_goal(&self, thread: &str, goal_id: &str) -> Result<(), String> {
        self.ensure_running()?;
        let (orbit, goal) = self.selected_goal(thread, goal_id)?;
        self.focus_goal(thread, &orbit, &goal)?;
        self.changed();
        Ok(())
    }

    // Keep project grants and goal ownership intact without copying the
    // original conversation's messages, model context or execution request.
    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn open_goal_thread(
        &self,
        thread: &str,
        goal_id: &str,
    ) -> Result<Conversation, String> {
        self.ensure_running()?;
        let _guard = self
            .conversation_creation
            .lock()
            .map_err(|_| "Conversation lock unavailable")?;
        let source = self.task_thread(thread)?;
        if !direct(&source) {
            return Err("Only direct chats can open a separate goal thread.".into());
        }
        let (orbit, goal) = self.selected_goal(thread, goal_id)?;
        if goal.status == "completed" {
            return Err("This goal is already complete.".into());
        }
        self.validate_conversation_members(
            &source.orbit_ids,
            &orbit,
            source.project_id.as_deref(),
        )?;
        let conversation = Conversation {
            id: id(),
            title: goal.title.clone(),
            created_at: now(),
            main_thread: false,
            latest_assistant_at: None,
            objective: String::new(),
            ..source
        };
        let focus = Focus {
            id: goal.id,
            origin: goal.conversation_id,
            orbit,
        };
        self.store.put_batch(vec![
            (
                "conversations",
                conversation.id.clone(),
                json!(conversation),
            ),
            (FOCUS, conversation.id.clone(), json!(focus)),
        ])?;
        self.changed();
        Ok(conversation)
    }

    pub(crate) fn prepare_checklist(
        &self,
        thread: &str,
        orbit: &str,
        args: &Value,
        run_goal: Option<&str>,
    ) -> Result<ChecklistRequest, String> {
        let args = parse_args(args)?;
        let edits = args.steps.unwrap_or_default();
        let directory = args.list_goals.unwrap_or(false);
        let explicit = args
            .goal_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let write = args.goal.is_some() || !edits.is_empty();
        if directory && (write || explicit.is_some() || args._follow_through.is_some()) {
            return Err("Invalid task checklist: call listGoals on its own.".into());
        }
        let chat = self.task_thread(thread)?;
        if !chat.permits_responder(orbit) || !chat.orbit_ids.iter().any(|s| s == orbit) {
            return Err("This Orbit is not in this thread.".into());
        }
        let (mut items, _) = self
            .store
            .edit_checklist(thread, orbit, &[], &local_day())?;
        let focus = self
            .store
            .get::<Focus>(FOCUS, thread)?
            .filter(|f| f.orbit == orbit)
            .map(|f| f.id);
        let selected = explicit.or(run_goal).or(focus.as_deref());
        if directory
            || selected.is_some_and(|id| !items.iter().any(|i| i.goal_id() == Some(id)))
            || edits
                .iter()
                .filter_map(|e| e.id.as_ref())
                .any(|id| !items.iter().any(|i| &i.id == id))
        {
            items.extend(self.other_goal_items(&chat)?);
        }
        if directory {
            return Ok(ChecklistRequest {
                goal: None,
                items,
                edits,
                write,
                directory,
            });
        }
        // Exact item IDs can recover a forgotten goal ID. Never guess from a
        // matching title, or let a batch join tasks from different goals.
        let mut inferred = None;
        for (index, id) in edits
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.id.as_ref().map(|id| (i, id)))
        {
            let item = items
                .iter()
                .find(|i| &i.id == id)
                .ok_or_else(|| format!("Checklist step {} failed. {MISSING_ITEM}", index + 1))?;
            if inferred
                .replace(item.goal_id())
                .is_some_and(|prior| prior != item.goal_id())
                || explicit.is_some_and(|g| Some(g) != item.goal_id())
            {
                return Err(MISSING_ITEM.into());
            }
        }
        let lookup = |id: &str| {
            items
                .iter()
                .filter_map(|i| i.goal.as_ref())
                .find(|g| g.id == id)
                .cloned()
        };
        let existing = if let Some(id) = explicit {
            Some(lookup(id).ok_or(NO_GOAL)?)
        } else if let Some(id) = inferred {
            id.and_then(lookup)
        } else if let Some(id) = run_goal {
            let goal = lookup(id).ok_or(NO_GOAL)?;
            // A retried creation in the same run is idempotent.
            let new_title = args.goal.as_ref().and_then(|g| g.title.as_deref());
            (!new_title.is_some_and(|title| title.trim() != goal.title)).then_some(goal)
        } else if write {
            None
        } else {
            focus.as_deref().and_then(lookup)
        };
        let mut goal = existing;
        if write && goal.is_none() && inferred.is_none() {
            let first = edits.first().ok_or("Invalid task checklist: include steps for a new goal, or goalId to edit an existing one.")?;
            let title = first.title.clone().unwrap_or_default();
            goal = Some(Goal {
                id: id(),
                conversation_id: thread.to_owned(),
                created_at: now(),
                title: title.clone(),
                objective: title,
                success_criteria: first.success_criteria.clone().unwrap_or_default(),
                priority: "normal".into(),
                status: "active".into(),
                ..Default::default()
            });
        }
        if let Some(g) = goal.as_mut() {
            if write && g.status == "paused" {
                return Err(
                    "Invalid task checklist: this goal is paused. Wait for the user to resume it."
                        .into(),
                );
            }
            if let Some(edit) = args.goal {
                if g.total == 0 && edit.title.is_some() && edit.objective.is_none() {
                    g.objective = edit.title.clone().unwrap_or_default().trim().to_string();
                }
                g.apply(edit)?;
            }
        } else if args.goal.is_some() {
            return Err(NO_GOAL.into());
        }
        items.retain(|i| i.goal_id() == goal.as_ref().map(|g| g.id.as_str()));
        Ok(ChecklistRequest {
            goal,
            items,
            edits,
            write,
            directory,
        })
    }

    pub(crate) fn save_checklist(
        &self,
        thread: &str,
        orbit: &str,
        request: ChecklistRequest,
        job: Option<&str>,
    ) -> Result<ToolOutput, String> {
        let ChecklistRequest {
            goal,
            mut items,
            edits,
            write,
            directory,
        } = request;
        if directory {
            let mut seen = HashSet::new();
            let mut goals: Vec<_> = items
                .iter()
                .filter_map(|i| i.goal.as_ref())
                .filter(|g| seen.insert(&g.id))
                .collect();
            goals.sort_by_key(|g| (g.status == "completed", std::cmp::Reverse(&g.updated_at)));
            let entries:Vec<_> = goals.iter().take(100).map(|g| json!({
                "id":g.id,"title":g.title,"status":g.status,"priority":g.priority,"completed":g.completed,"total":g.total
            })).collect();
            return Ok(ToolOutput::json(
                json!({"goals":entries,"total":goals.len()}),
            ));
        }
        if write {
            let origin = goal.as_ref().map_or(thread, |g| &g.conversation_id);
            (items, _) = self.store.edit_goal_checklist(
                origin,
                orbit,
                &edits,
                &local_day(),
                job,
                goal.as_ref(),
            )?;
            items.retain(|i| i.goal_id() == goal.as_ref().map(|g| g.id.as_str()));
            if let Some(goal) = &goal {
                self.focus_goal(thread, orbit, goal)?;
            }
            self.changed();
        }
        // Omit host control fields and send goal metadata just once.
        let mut result = json!({});
        if let Some(g) = items.first().and_then(|item| item.goal.as_ref()) {
            result["goal"] = json!({"id":g.id,"title":g.title,"objective":g.objective,
                "successCriteria":g.success_criteria,"summary":g.summary,"priority":g.priority,
                "status":g.status,"completed":g.completed,"total":g.total});
        }
        for item in &mut items {
            item.job_id = None;
            item.job_paused = false;
            item.goal = None;
        }
        result["steps"] = json!(items);
        Ok(ToolOutput::json(result))
    }
}
