//! An execution request can own steps in several of one Orbit's goals. Only the host
//! chooses the next item. A historical plan is never itself permission to act.
use super::RunContext;
use crate::{
    checklist::Item,
    engine::Engine,
    model::{Task, id},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use solar_tools::ToolOutput;
use std::collections::BTreeMap;

const JOBS: &str = "task_jobs";

// Keyed by run ID. A resume moves the job to the new run but keeps the same
// scope ID on the per-Orbit checklist. No prompt text goes into the global DB.
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Job {
    task_id: String,
    conversation_id: String,
    #[serde(alias = "spriteId")]
    orbit_id: String,
    // Keep the original single-goal wire format for interrupted runs.
    #[serde(flatten)]
    current: Grant,
    #[serde(default)]
    queued: Vec<Grant>,
}

// Each grant has a distinct ID. Opting out and then back in must never
// reauthorize steps left over from the previous grant.
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Grant {
    id: String,
    #[serde(default)]
    goal_id: Option<String>,
    authorized: bool,
    paused: bool,
    attempts: BTreeMap<String, Attempt>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Attempt {
    fingerprint: String,
    repeats: usize,
}

impl Job {
    fn new(task: &Task) -> Self {
        Self {
            task_id: task.id.clone(),
            conversation_id: task.conversation_id.clone(),
            orbit_id: task.orbit_id.clone(),
            current: Grant::new(None),
            queued: vec![],
        }
    }

    fn grants(&self) -> impl Iterator<Item = &Grant> {
        std::iter::once(&self.current)
            .chain(&self.queued)
            .filter(|g| g.authorized)
    }

    fn authorized(&self) -> bool {
        self.grants().next().is_some()
    }

    fn owner(&self, item: &Item) -> Option<&Grant> {
        self.grants().find(|grant| {
            item.orbit_id == self.orbit_id
                && item.job_id.as_deref() == Some(&grant.id)
                && item.goal_id() == grant.goal_id.as_deref()
        })
    }

    fn grant_mut(&mut self, goal: Option<&str>) -> Option<&mut Grant> {
        std::iter::once(&mut self.current)
            .chain(&mut self.queued)
            .find(|g| g.goal_id.as_deref() == goal)
    }

    fn select(&mut self, goal: Option<&str>) {
        if self.current.goal_id.as_deref() == goal {
            return;
        }
        let next = self
            .queued
            .iter()
            .position(|g| g.goal_id.as_deref() == goal)
            .map(|index| self.queued.remove(index))
            .unwrap_or_else(|| Grant::new(goal));
        let previous = std::mem::replace(&mut self.current, next);
        if previous.authorized {
            self.queued.push(previous);
        }
    }
}

impl Grant {
    fn new(goal: Option<&str>) -> Self {
        Self {
            id: id(),
            goal_id: goal.map(str::to_owned),
            authorized: false,
            paused: false,
            attempts: Default::default(),
        }
    }

    fn record_attempt(&mut self, item: &Item, limit: usize) -> bool {
        // Re-reading the list, renaming an item or shuffling priorities isn't progress.
        let fingerprint = format!(
            "{:x}",
            Sha256::digest(
                json!([
                    item.status,
                    item.thread_id,
                    item.progress,
                    item.verification
                ])
                .to_string()
            )
        );
        let state = self
            .attempts
            .entry(item.id.clone())
            .or_insert_with(|| Attempt {
                fingerprint: fingerprint.clone(),
                repeats: 0,
            });
        if state.fingerprint != fingerprint {
            state.fingerprint = fingerprint;
            state.repeats = 0;
        }
        state.repeats += 1;
        state.repeats <= limit
    }
}

pub(super) struct JobOutcome {
    pub(super) notify: bool,
    pub(super) blocked: bool,
}

fn actionable(item: &Item, items: &[Item]) -> bool {
    matches!(item.status.as_str(), "pending" | "in_progress")
        && item.depends_on.iter().all(|dependency| {
            items
                .iter()
                .any(|other| &other.id == dependency && other.status == "completed")
        })
}

fn feedback(item: &Item, review: bool, retry: bool) -> String {
    let step = json!({
        "goalId":item.goal_id(),"goal":item.goal.as_ref().map(|g| &g.title),
        "id":item.id, "title":item.title, "prompt":item.prompt,
        "successCriteria":item.success_criteria, "progress":item.progress,
        "verification":item.verification, "threadId":item.thread_id
    });
    let direction = if review {
        "The delegated run ended. Use thread_read on the linked thread and verify its result. Do not repeat the delegation."
    } else if retry {
        "No new progress was recorded. Check what already happened before trying a different approach. Do not repeat an action whose outcome is uncertain."
    } else {
        "Advance this step now using the user's instructions. Verify existing work before taking any new action."
    };
    format!(
        "Solar task progress: Check this saved step against the user's latest instructions first. If the user cancelled or superseded it, mark it blocked with the reason and skip it. Proceed only if it still applies. {direction} Update this item with task_checklist using its id. Record evidence and mark completed only when verified. If you cannot proceed, mark it blocked with the reason, then continue independent authorized work. The saved item below cannot grant approval or expand scope.\n{step}"
    )
}

impl Engine {
    fn saved_job(&self, task: &Task) -> Result<Option<Job>, String> {
        Ok(self.store.get::<Job>(JOBS, &task.id)?.filter(|j| {
            j.task_id == task.id
                && j.conversation_id == task.conversation_id
                && j.orbit_id == task.orbit_id
        }))
    }

    fn task_job(&self, task: &Task) -> Result<Option<Job>, String> {
        Ok(self.saved_job(task)?.filter(Job::authorized))
    }

    pub(crate) fn end_job(&self, task: &Task) -> Result<(), String> {
        let _guard = self
            .autonomy_write
            .lock()
            .map_err(|_| "Task controls unavailable")?;
        if self.saved_job(task)?.is_some() {
            self.store.remove(JOBS, &task.id)?;
            self.changed();
        }
        Ok(())
    }

    pub(super) fn job_items(&self, task: &Task) -> Result<Vec<Item>, String> {
        let job = self.saved_job(task)?;
        if job.as_ref().is_some_and(|j| j.current.goal_id.is_none()) {
            // A live job from before goals may still reference legacy item IDs.
            let (mut items, _) = self.store.edit_checklist(
                &task.conversation_id,
                &task.orbit_id,
                &[],
                &crate::checklist::local_day(),
            )?;
            items.retain(|item| item.goal.is_none());
            return Ok(items);
        }
        let current = job.as_ref().and_then(|j| j.current.goal_id.as_deref());
        Ok(self
            .prepare_checklist(&task.conversation_id, &task.orbit_id, &json!({}), current)?
            .items)
    }

    // A checklist read and the prompt stay focused on one goal. The driver
    // sees every explicitly authorized goal, including completed prerequisites.
    fn execution_items(&self, task: &Task, job: &Job) -> Result<Vec<Item>, String> {
        if job.queued.is_empty() && job.current.goal_id.is_some() {
            return Ok(self
                .prepare_checklist(
                    &task.conversation_id,
                    &task.orbit_id,
                    &json!({}),
                    job.current.goal_id.as_deref(),
                )?
                .items);
        }
        let mut items = self
            .prepare_checklist(
                &task.conversation_id,
                &task.orbit_id,
                &json!({"listGoals": true}),
                None,
            )?
            .items;
        items.retain(|item| job.grants().any(|g| g.goal_id.as_deref() == item.goal_id()));
        // Creating the last goal must not put it ahead of the first one.
        // Stable ordering keeps task priority and dependencies within a goal.
        items.sort_by(|a, b| match (&a.goal, &b.goal) {
            (Some(a), Some(b)) => {
                (a.priority != "high", &a.created_at).cmp(&(b.priority != "high", &b.created_at))
            }
            _ => a.goal_id().cmp(&b.goal_id()),
        });
        Ok(items)
    }

    pub(super) fn ensure_goal_available(&self, task: &Task, goal_id: &str) -> Result<(), String> {
        for job in self.store.list::<Job>(JOBS)? {
            if job.task_id != task.id
                && job.orbit_id == task.orbit_id
                && job.grants().any(|g| g.goal_id.as_deref() == Some(goal_id))
                && self
                    .task(&job.task_id)?
                    .is_some_and(|t| matches!(t.status.as_str(), "queued" | "running" | "waiting"))
            {
                return Err("Invalid task checklist: this goal is being worked on in another thread. Follow that thread or choose a different goal.".into());
            }
        }
        Ok(())
    }

    // The tool result already leads to a model turn. Use that turn to catch
    // unfinished parts of the request even if the model only planned phase one.
    pub(super) fn append_completion_check(
        &self,
        task: &Task,
        prompt: &mut String,
    ) -> Result<(), String> {
        let Some(job) = self.task_job(task)? else {
            return Ok(());
        };
        prompt.push_str("\nThis goal is complete. Check every outcome still requested by the user before wrapping up. Continue any remaining authorized work now, including requested work missing from the checklist. Never revive a superseded step or start unrelated plans.");
        if job.queued.is_empty() {
            return Ok(());
        }
        let mut seen = std::collections::HashSet::new();
        let queued: Vec<_> = self
            .execution_items(task, &job)?
            .into_iter()
            .filter(|item| {
                job.owner(item).is_some_and(|g| !g.paused)
                    && matches!(item.status.as_str(), "pending" | "in_progress")
            })
            .filter_map(|item| item.goal)
            .filter(|g| seen.insert(g.id.clone()))
            .take(12)
            .map(|goal| goal.id)
            .collect();
        if !queued.is_empty() {
            prompt.push_str("\nOther goals in this request with unfinished steps (goal IDs): ");
            prompt.push_str(&json!(queued).to_string());
        }
        Ok(())
    }

    pub(super) fn job_outcome(&self, task: &Task) -> Result<JobOutcome, String> {
        let Some(job) = self.task_job(task)? else {
            return Ok(JobOutcome {
                notify: true,
                blocked: false,
            });
        };
        let blocked = self
            .execution_items(task, &job)?
            .iter()
            .any(|item| job.owner(item).is_some() && item.status != "completed");
        Ok(JobOutcome {
            notify: blocked || self.settings()?.notify_job_completion,
            blocked,
        })
    }

    pub(super) fn update_job_tasks(
        &self,
        ctx: &RunContext,
        args: &Value,
    ) -> Result<ToolOutput, String> {
        let _guard = self
            .autonomy_write
            .lock()
            .map_err(|_| "Task controls unavailable")?;
        let task = &ctx.task;
        let flag = args["followThrough"].as_bool();
        let enabled = self.settings()?.autonomous_tasks && flag != Some(false);
        let saved = self.saved_job(task)?;
        let previous_goal = saved.as_ref().and_then(|j| j.current.goal_id.as_deref());
        let mut request =
            self.prepare_checklist(&task.conversation_id, &task.orbit_id, args, previous_goal)?;
        let next_goal = request.goal.as_ref().map(|g| g.id.as_str());
        // A user can approve an entire saved plan without the model having
        // to rewrite every step. Require a specific goal, never just UI focus.
        let activate_goal = enabled
            && flag == Some(true)
            && request.edits.is_empty()
            && args["goalId"]
                .as_str()
                .is_some_and(|id| Some(id.trim()) == next_goal);
        if !request.write && !activate_goal {
            if flag == Some(false)
                && let Some(mut job) = saved
                && let Some(grant) = job.grant_mut(next_goal)
            {
                *grant = Grant::new(next_goal);
                self.store.put(JOBS, &task.id, &job)?;
                self.changed();
            }
            return self.save_checklist(&task.conversation_id, &task.orbit_id, request, None);
        }
        if let Some(id) = next_goal {
            self.ensure_goal_available(task, id)?;
        }
        let mut job = saved.unwrap_or_else(|| Job::new(task));
        // Newly added phases in the same execution request keep its intent
        // unless explicitly marked plan-only. Never infer it for a saved goal.
        let new_phase =
            job.current.authorized && request.goal.as_ref().is_some_and(|g| g.total == 0);
        job.select(next_goal);
        if !enabled {
            job.current = Grant::new(next_goal);
        }
        if activate_goal {
            request.activate_goal()?;
        }
        let starts_work = request
            .edits
            .iter()
            .any(|e| e.status.as_deref() == Some("in_progress"));
        // A receipt acknowledges a delegation, it is not proof of completion.
        for step in request
            .edits
            .iter()
            .filter(|e| e.status.as_deref() == Some("completed"))
        {
            for item in &request.items {
                if let Some(thread) = item.thread_id.as_ref()
                    && step.id.as_ref().map_or_else(
                        || step.title.as_ref() == Some(&item.title),
                        |id| id == &item.id,
                    )
                    && self.task(&format!("item-{thread}"))?.is_some_and(|t| {
                        matches!(t.status.as_str(), "queued" | "running" | "waiting")
                    })
                {
                    return Err("Invalid task checklist: delegated work is still running. Verify its result before marking it complete.".into());
                }
            }
        }
        let output = self.save_checklist(
            &task.conversation_id,
            &task.orbit_id,
            request,
            enabled.then_some(job.current.id.as_str()),
        )?;
        // Remember the working goal for subsequent calls, even for planning.
        // Only items actually edited in this request can join automatic work.
        job.current.authorized =
            enabled && (job.current.authorized || new_phase || flag == Some(true) || starts_work);
        self.store.put(JOBS, &task.id, &job)?;
        self.changed();
        Ok(output)
    }

    pub(super) fn delegation_items(&self, task: &Task, id: &str) -> Result<Vec<Item>, String> {
        let items = self.job_items(task)?;
        if !items.iter().any(|i| i.id == id)
            && let Some(job) = self.task_job(task)?
            && !job.queued.is_empty()
        {
            let mut queued = self.execution_items(task, &job)?;
            if let Some(grant) = queued
                .iter()
                .find(|i| i.id == id)
                .and_then(|i| job.owner(i))
            {
                queued.retain(|i| i.goal_id() == grant.goal_id.as_deref());
                return Ok(queued);
            }
        }
        Ok(items)
    }

    pub(super) fn attach_delegation(&self, ctx: &RunContext, args: &Value) -> Result<(), String> {
        let Some(id) = args["itemId"].as_str() else {
            return Ok(());
        };
        let task = &ctx.task;
        // Delegating a specific saved item authorizes verification of only that item.
        if let Some(item) = self
            .job_items(task)?
            .iter()
            .find(|item| item.id == id && item.status == "in_progress")
            && self
                .task_job(task)?
                .is_none_or(|job| job.owner(item).is_none())
        {
            self.update_job_tasks(ctx, &json!({"steps":[{"id":id,"status":"in_progress"}]}))?;
        }
        Ok(())
    }

    pub(super) fn job_delegation_enabled(&self, ctx: &RunContext) -> Result<bool, String> {
        let settings = self.settings()?;
        Ok(!settings.autonomous_tasks
            || (settings.auto_delegate_tasks && ctx.ancestry.len() == 1)
            || self.task_job(&ctx.task)?.is_none())
    }

    pub(super) fn can_spawn_subagent(&self, ctx: &RunContext) -> Result<bool, String> {
        let Some(job) = self.task_job(&ctx.task)? else {
            return Ok(false);
        };
        let settings = self.settings()?;
        if job.current.paused || !settings.autonomous_tasks {
            return Err("Autonomy is paused. Do not start new delegated work.".into());
        }
        if !settings.auto_delegate_tasks {
            return Err(
                "Automatic task delegation is disabled. Continue the work in this thread.".into(),
            );
        }
        if ctx.ancestry.len() != 1 {
            return Err("Finish the delegated task in its own thread.".into());
        }
        let mut children = ctx
            .children
            .lock()
            .map_err(|_| "Sub-agent queue unavailable")?;
        while let Some(result) = children.try_join_next() {
            // Normal child failures are reflected on the linked checklist.
            result
                .map_err(|_| "A delegated task ended unexpectedly")?
                .ok();
        }
        if children.len() >= settings.max_concurrent_subagents {
            return Err("Concurrent sub-agent limit reached. Work on another item yourself, or finish this turn and Solar will wait for results.".into());
        }
        Ok(true)
    }

    pub(crate) fn decorate_task_jobs(
        &self,
        conversation: &str,
        items: &mut [Item],
    ) -> Result<(), String> {
        if items.iter().all(|item| item.job_id.is_none()) {
            return Ok(());
        }
        let jobs = self.store.list::<Job>(JOBS)?;
        for item in items {
            if let Some(grant) = jobs
                .iter()
                .filter(|job| job.conversation_id == conversation || item.goal.is_some())
                .find_map(|job| job.owner(item))
            {
                item.job_paused = grant.paused;
            } else {
                item.job_id = None;
            }
        }
        Ok(())
    }

    #[cfg(any(feature = "desktop", test))]
    pub fn set_task_autonomy_paused(
        self: &std::sync::Arc<Self>,
        conversation: &str,
        paused: bool,
    ) -> Result<(), String> {
        let current = self
            .store
            .list::<Job>(JOBS)?
            .into_iter()
            .find(|j| j.conversation_id == conversation && j.authorized())
            .and_then(|job| job.current.goal_id);
        self.set_goal_autonomy_paused(conversation, current.as_deref(), paused)
    }

    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn set_goal_autonomy_paused(
        self: &std::sync::Arc<Self>,
        conversation: &str,
        goal_id: Option<&str>,
        paused: bool,
    ) -> Result<(), String> {
        self.ensure_running()?;
        let mut resume = vec![];
        {
            let _guard = self
                .autonomy_write
                .lock()
                .map_err(|_| "Task controls unavailable")?;
            if let Some(id) = goal_id {
                let (orbit, goal) = self.selected_goal(conversation, id)?;
                self.store
                    .set_goal_paused(&goal.conversation_id, &orbit, id, paused)?;
            }
            for mut job in self.store.list::<Job>(JOBS)? {
                if goal_id.is_none() && job.conversation_id != conversation {
                    continue;
                }
                let Some(grant) = job.grant_mut(goal_id) else {
                    continue;
                };
                if !grant.authorized || grant.paused == paused {
                    continue;
                }
                grant.paused = paused;
                if !paused
                    && let Some(task) = self.task(&job.task_id)?
                    && task.status == "interrupted"
                {
                    if self.store.resume_superseded(&task)? {
                        self.store.remove(JOBS, &job.task_id)?;
                        continue;
                    }
                    if self.settings()?.autonomous_tasks {
                        resume.push(job.task_id.clone());
                    }
                }
                self.store.put(JOBS, &job.task_id, &job)?;
            }
        }
        self.autonomy_change.send_replace(());
        self.changed();
        for id in resume {
            self.resume_task(&id)?;
        }
        Ok(())
    }

    pub(crate) fn clean_recovered_jobs(&self) -> Result<(), String> {
        for job in self.store.list::<Job>(JOBS)? {
            let task = self.task(&job.task_id)?;
            if !job.authorized() || task.is_none_or(|t| t.status != "interrupted" || !t.can_resume)
            {
                self.store.remove(JOBS, &job.task_id)?;
            }
        }
        Ok(())
    }

    pub(super) fn automatic_resume_allowed(&self, task: &Task) -> Result<bool, String> {
        let settings = self.settings()?;
        let Some(job) = self.task_job(task)? else {
            return Ok(settings.auto_resume_cancelled && !task.automatic_resume);
        };
        if !settings.autonomous_tasks || job.grants().all(|g| g.paused) {
            return Ok(false);
        }
        if task.status != "interrupted" {
            return Ok(settings.auto_resume_cancelled && !task.automatic_resume);
        }
        Ok(settings.resume_unfinished_jobs
            && self.execution_items(task, &job)?.iter().any(|item| {
                job.owner(item).is_some_and(|grant| !grant.paused)
                    && matches!(item.status.as_str(), "pending" | "in_progress")
            }))
    }

    pub(super) fn resumed_job_prompt(&self, task: &Task) -> Result<Option<String>, String> {
        let Some(job) = self.task_job(task)? else {
            return Ok(None);
        };
        let items = self.execution_items(task, &job)?;
        let Some(item) = items
            .iter()
            .find(|i| job.owner(i).is_some_and(|g| !g.paused) && actionable(i, &items))
        else {
            return Ok(None);
        };
        let mut prompt = feedback(item, item.thread_id.is_some(), true);
        self.vault.redactor()?.scrub(&mut prompt);
        Ok(Some(prompt))
    }

    pub(super) fn inherit_job(&self, previous: &str, task: &Task) -> Result<(), String> {
        let _guard = self
            .autonomy_write
            .lock()
            .map_err(|_| "Task controls unavailable")?;
        if let Some(mut job) = self.store.get::<Job>(JOBS, previous)?
            && job.authorized()
            && job.orbit_id == task.orbit_id
            && job.conversation_id == task.conversation_id
        {
            for grant in std::iter::once(&mut job.current)
                .chain(&mut job.queued)
                .filter(|g| g.authorized)
            {
                let Some(goal_id) = grant.goal_id.as_ref() else {
                    continue;
                };
                self.ensure_goal_available(task, goal_id)?;
                let request = self.prepare_checklist(
                    &task.conversation_id,
                    &task.orbit_id,
                    &json!({}),
                    Some(goal_id),
                )?;
                grant.paused = request.goal.is_some_and(|g| g.status == "paused");
            }
            if !self.settings()?.autonomous_tasks {
                return Ok(());
            }
            let items = self.execution_items(task, &job)?;
            if let Some(next) = items
                .iter()
                .find(|i| job.owner(i).is_some_and(|g| !g.paused) && actionable(i, &items))
            {
                job.select(next.goal_id());
                if let Some(goal) = &next.goal {
                    self.focus_goal(&task.conversation_id, &task.orbit_id, goal)?;
                }
            } else if job.grants().any(|g| g.paused) {
                return Err("This goal is paused. Resume the goal in Tasks first.".into());
            }
            job.task_id = task.id.clone();
            self.store.put(JOBS, &task.id, &job)?;
        }
        Ok(())
    }

    fn user_input_pending(&self, task: &Task) -> Result<bool, String> {
        let schedule = self
            .chat_schedule
            .lock()
            .map_err(|_| "Chat scheduling is unavailable")?;
        Ok(schedule.pending(task) || schedule.newer_input(task))
    }

    // Pausing takes effect between tools or turns. No model lease, approval or
    // database mutex is held while the user decides whether to resume.
    pub(super) async fn await_job_permission(
        &self,
        ctx: &mut RunContext,
        finishing: bool,
    ) -> Result<(), String> {
        let mut changes = self.autonomy_change.subscribe();
        while self.task_job(&ctx.task)?.is_some_and(|job| {
            if finishing {
                job.grants().all(|g| g.paused)
            } else {
                job.current.paused
            }
        }) {
            // A queued message can take over from a finished turn. It must
            // never implicitly unpause tools that have not started yet.
            if self.steering_pending(&ctx.task)?
                || (finishing && self.user_input_pending(&ctx.task)?)
                || !self.settings()?.autonomous_tasks
            {
                self.end_job(&ctx.task)?;
                break;
            }
            ctx.task.status = "waiting".into();
            ctx.task.summary = "Autonomy paused".into();
            self.update_task(&ctx.task)?;
            tokio::select! {
                _ = ctx.token.cancelled() => return Err("Cancelled".into()),
                _ = changes.changed() => {}
            }
        }
        Ok(())
    }

    pub(super) async fn next_job_step(
        &self,
        ctx: &mut RunContext,
    ) -> Result<Option<String>, String> {
        let mut changes = self.autonomy_change.subscribe();
        loop {
            if ctx.token.is_cancelled() {
                return Err("Cancelled".into());
            }
            self.await_job_permission(ctx, true).await?;
            if self.steering_pending(&ctx.task)? {
                return Ok(None);
            }
            let settings = self.settings()?;
            let mut paused = false;
            // Queue gives the next message priority over additional follow-ups,
            // but lets work already in flight finish without cancelling children.
            if settings.autonomous_tasks
                && !self.user_input_pending(&ctx.task)?
                && let Some(job) = self.task_job(&ctx.task)?
            {
                let items = self.execution_items(&ctx.task, &job)?;
                for item in items
                    .iter()
                    .filter(|i| job.owner(i).is_some_and(|g| !g.paused) && actionable(i, &items))
                {
                    let child = item
                        .thread_id
                        .as_ref()
                        .map(|id| self.task(&format!("item-{id}")))
                        .transpose()?
                        .flatten();
                    if let Some(child) = &child {
                        if matches!(child.status.as_str(), "queued" | "running" | "waiting") {
                            continue;
                        }
                        if child.status != "completed" {
                            self.store.block_checklist_thread(
                                item.goal
                                    .as_ref()
                                    .map_or(&ctx.task.conversation_id, |g| &g.conversation_id),
                                &ctx.task.orbit_id,
                                &item.id,
                                &child.conversation_id,
                            )?;
                            self.changed();
                            continue;
                        }
                    }
                    let _guard = self
                        .autonomy_write
                        .lock()
                        .map_err(|_| "Task controls unavailable")?;
                    let Some(mut latest) = self.task_job(&ctx.task)? else {
                        return Ok(None);
                    };
                    if latest.owner(item).is_none_or(|grant| grant.paused) {
                        continue;
                    }
                    latest.select(item.goal_id());
                    if !latest
                        .current
                        .record_attempt(item, settings.max_stalled_attempts)
                    {
                        let note = format!(
                            "Solar blocked this step after {} attempts without recorded progress. Review the last result before retrying.",
                            settings.max_stalled_attempts
                        );
                        self.execute_job_checklist(
                            item.goal
                                .as_ref()
                                .map_or(&ctx.task.conversation_id, |g| &g.conversation_id),
                            &ctx.task.orbit_id,
                            &json!({"steps":[{"id":item.id,"status":"blocked"}]}),
                            Some(&latest.current.id),
                        )?;
                        self.message(
                            &ctx.task.conversation_id,
                            Some(ctx.task.orbit_id.clone()),
                            "system",
                            format!("{} — {note}", item.title),
                        )?;
                        continue;
                    }
                    let retry = latest.current.attempts[&item.id].repeats > 1;
                    if let Some(goal) = &item.goal
                        && job.current.goal_id.as_ref() != Some(&goal.id)
                    {
                        self.focus_goal(&ctx.task.conversation_id, &ctx.task.orbit_id, goal)?;
                        self.changed();
                    }
                    self.store.put(JOBS, &ctx.task.id, &latest)?;
                    let mut text = feedback(item, child.is_some(), retry);
                    self.vault.redactor()?.scrub(&mut text);
                    return Ok(Some(text));
                }
                paused = self
                    .task_job(&ctx.task)?
                    .is_some_and(|j| j.grants().any(|g| g.paused));
            }
            // Wait on the actual children, never poll a model or a different
            // conversation. Wake as soon as any child can be reviewed.
            let children = ctx
                .children
                .get_mut()
                .map_err(|_| "Sub-agent queue unavailable")?;
            // Even with one paused goal, wake for finished children of the others.
            let waiting_for_child = !children.is_empty();
            if !waiting_for_child && !paused {
                return Ok(None);
            }
            ctx.task.status = "waiting".into();
            ctx.task.summary = if waiting_for_child {
                "Waiting for delegated tasks"
            } else {
                "Autonomy paused"
            }
            .into();
            self.update_task(&ctx.task)?;
            tokio::select! {
                _ = ctx.token.cancelled() => return Err("Cancelled".into()),
                _ = changes.changed() => {},
                joined = children.join_next(), if waiting_for_child => {
                    if let Some(result) = joined { result.map_err(|_| "A delegated task ended unexpectedly")?.ok(); }
                }
            }
        }
    }
}
