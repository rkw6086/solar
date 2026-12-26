//! Pages of Orbit-scoped data for an authenticated Relay request.
use crate::{
    checklist::Item, engine::Engine, model::Routine, secret_vault::VaultKind, skills::Skill,
    validation::validate_id,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const PAGE_SIZE: usize = 20;
// The checklist travels with the newest history page. Reducing the message
// count on retry cannot help if the goal archive alone fills the envelope.
const MAX_CHECKLIST_BYTES: usize = 2 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SecretReference<'a> {
    id: String,
    name: String,
    kind: VaultKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    can_reveal: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_name: Option<String>,
    orbit_id: &'a str,
}

impl Routine {
    pub fn strip_host_metadata(&mut self) {
        self.project_id = None;
        self.observed_signature = None;
    }
}

impl Engine {
    pub fn relay_memories_page(
        &self,
        orbit_id: &str,
        before: Option<&str>,
        shared: impl Fn(&str) -> bool,
    ) -> Result<Value, String> {
        self.ensure_running()?;
        let memories = self
            .memories(Some(orbit_id), None)?
            .into_iter()
            .filter(|memory| {
                memory.project_ids().is_empty()
                    && shared_audience(&memory.orbit_ids(), orbit_id, &shared)
            });
        resource_page(memories, before, |memory| &memory.id)
    }

    pub fn relay_skills_page(
        &self,
        orbit_id: &str,
        before: Option<&str>,
        shared: impl Fn(&str) -> bool,
    ) -> Result<Value, String> {
        self.ensure_running()?;
        let skills = self
            .store
            .list::<Skill>("skills")?
            .into_iter()
            .filter(|skill| {
                skill
                    .relay_orbit_audience()
                    .is_some_and(|audience| shared_audience(audience, orbit_id, &shared))
            });
        resource_page(skills, before, Skill::id)
    }

    pub fn relay_routines_page(
        &self,
        orbit_id: &str,
        before: Option<&str>,
    ) -> Result<Value, String> {
        self.ensure_running()?;
        let routines = self
            .store
            .list::<Routine>("routines")?
            .into_iter()
            .filter(|routine| routine.orbit_id == orbit_id)
            .map(|mut routine| {
                routine.strip_host_metadata();
                routine
            });
        resource_page(routines, before, |routine| &routine.id)
    }

    pub fn relay_secrets_page(
        &self,
        orbit_id: &str,
        before: Option<&str>,
    ) -> Result<Value, String> {
        self.ensure_running()?;
        let references =
            self.vault
                .relay_references(orbit_id)?
                .into_iter()
                .map(|(entry, revision)| SecretReference {
                    id: entry.id,
                    name: entry.name,
                    kind: entry.kind,
                    can_reveal: revision.as_ref().map(|_| entry.kind != VaultKind::Otp),
                    file_name: entry.file_name.filter(|_| revision.is_some()),
                    revision,
                    orbit_id,
                });
        let mut page = resource_page(references, before, |entry| &entry.id)?;
        page["canManageSecrets"] = json!(true);
        Ok(page)
    }

    pub fn require_relay_routine(&self, orbit_id: &str, routine_id: &str) -> Result<(), String> {
        validate_id(routine_id)?;
        self.store
            .get::<Routine>("routines", routine_id)?
            .filter(|routine| routine.orbit_id == orbit_id)
            .map(|_| ())
            .ok_or_else(|| "That routine does not belong to this Orbit.".into())
    }

    pub fn relay_checklist(
        &self,
        conversation_id: &str,
        permits_orbit: impl Fn(&str) -> bool,
        permits_thread: impl Fn(&str) -> bool,
    ) -> Result<(Vec<Value>, bool), String> {
        checklist_snapshot(
            self.get_thread_tasks(conversation_id)?,
            permits_orbit,
            permits_thread,
        )
    }
}

fn checklist_snapshot(
    items: Vec<Item>,
    permits_orbit: impl Fn(&str) -> bool,
    permits_thread: impl Fn(&str) -> bool,
) -> Result<(Vec<Value>, bool), String> {
    // A delegated thread can inherit a goal. Authorize its source separately
    // from the task owner and the optional link to its working thread.
    let mut permissions = HashMap::new();
    let mut allowed = |id: &str| {
        *permissions
            .entry(id.to_owned())
            .or_insert_with(|| permits_thread(id))
    };
    // Keep the board's current-first ordering when an archive must be trimmed.
    let mut snapshot = Vec::new();
    let mut encoded = Vec::new();
    let mut bytes = 2; // JSON array brackets
    for mut item in items {
        if !permits_orbit(&item.orbit_id)
            || item
                .goal
                .as_ref()
                .is_some_and(|goal| !allowed(&goal.conversation_id))
        {
            continue;
        }
        // Job control is local to the desktop hosting this run.
        item.job_id = None;
        item.job_paused = false;
        if item.thread_id.as_deref().is_some_and(|id| !allowed(id)) {
            item.thread_id = None;
        }
        let row = serde_json::to_value(item).map_err(|error| error.to_string())?;
        encoded.clear();
        serde_json::to_writer(&mut encoded, &row).map_err(|error| error.to_string())?;
        bytes += usize::from(!snapshot.is_empty()) + encoded.len();
        if bytes > MAX_CHECKLIST_BYTES {
            return Ok((snapshot, true));
        }
        snapshot.push(row);
    }
    Ok((snapshot, false))
}

fn shared_audience(audience: &[String], orbit_id: &str, shared: &impl Fn(&str) -> bool) -> bool {
    audience.iter().any(|id| id == orbit_id) && audience.iter().all(|id| shared(id))
}

fn resource_page<T: Serialize>(
    items: impl Iterator<Item = T>,
    before: Option<&str>,
    id: impl Fn(&T) -> &str,
) -> Result<Value, String> {
    let (items, next_cursor) = page_items(items, before, id)?;
    Ok(json!({"kind": "orbitResources", "items": items, "nextCursor": next_cursor}))
}

pub(crate) fn page_items<T>(
    items: impl Iterator<Item = T>,
    before: Option<&str>,
    id: impl Fn(&T) -> &str,
) -> Result<(Vec<T>, Option<String>), String> {
    if let Some(cursor) = before {
        validate_id(cursor)?;
    }
    let mut items: Vec<_> = items
        .filter(|item| before.is_none_or(|cursor| id(item) < cursor))
        .collect();
    items.sort_unstable_by(|left, right| id(right).cmp(id(left)));
    let has_more = items.len() > PAGE_SIZE;
    items.truncate(PAGE_SIZE);
    let next_cursor = has_more.then(|| id(&items[PAGE_SIZE - 1]).to_owned());
    Ok((items, next_cursor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Memory, test_support::add_assistant};

    fn goal_item() -> Item {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::open_headless(data.path().into()).unwrap();
        add_assistant(&engine);
        let thread = engine.open_main_thread("assistant").unwrap();
        engine
            .execute_checklist(
                &thread.id,
                "assistant",
                &json!({"goal":{"title":"Review report"},"steps":[{"title":"Review dates"}]}),
            )
            .unwrap();
        engine.get_thread_tasks(&thread.id).unwrap().remove(0)
    }

    #[test]
    fn relay_goals_require_a_shared_origin_and_strip_host_controls_and_private_links() {
        let mut item = goal_item();
        let origin = item.goal.as_ref().unwrap().conversation_id.clone();
        item.goal.as_mut().unwrap().inherited = true;
        item.job_id = Some("host-job".into());
        item.job_paused = true;
        item.thread_id = Some("private-link".into());
        let mut private = item.clone();
        private.goal.as_mut().unwrap().conversation_id = "private-origin".into();
        let mut other = item.clone();
        other.orbit_id = "other".into();
        let (rows, truncated) = checklist_snapshot(
            vec![private, other, item],
            |id| id == "assistant",
            |id| id == origin,
        )
        .unwrap();
        assert!(!truncated);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["goal"]["title"], "Review report");
        assert_eq!(rows[0]["goal"]["conversationId"], origin);
        assert_eq!(rows[0]["goal"]["inherited"], true);
        for key in ["threadId", "jobId", "jobPaused"] {
            assert!(rows[0][key].is_null());
        }
    }

    #[test]
    fn relay_limits_the_encoded_archive_while_retaining_the_current_goal() {
        let current = goal_item();
        let mut archived = current.clone();
        let goal = archived.goal.as_mut().unwrap();
        goal.current = false;
        goal.status = "completed".into();
        goal.id = "previous".into();
        // Escaped newlines take twice the original byte count on the wire.
        archived.prompt = "\n".repeat(16_000);
        let mut items = vec![archived; 80];
        items.insert(0, current);
        let (rows, truncated) = checklist_snapshot(items, |_| true, |_| true).unwrap();
        assert!(truncated);
        assert_eq!(rows[0]["goal"]["current"], true);
        assert!(rows.len() > 1);
        assert!(serde_json::to_vec(&rows).unwrap().len() <= MAX_CHECKLIST_BYTES);
    }

    #[test]
    fn relay_routine_pages_require_the_owner_and_strip_host_metadata() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::open_headless(data.path().into()).unwrap();
        add_assistant(&engine);
        engine
            .store
            .put(
                "routines",
                "report",
                &Routine {
                    id: "report".into(),
                    title: "Weekly report".into(),
                    cron: "0 9 * * MON".into(),
                    orbit_id: "assistant".into(),
                    prompt: "Summarize the week".into(),
                    interval_minutes: 1,
                    enabled: true,
                    project_id: Some("private-project".into()),
                    trigger: "cron".into(),
                    last_run_at: None,
                    observed_signature: Some("private-signature".into()),
                },
            )
            .unwrap();

        let own = engine.relay_routines_page("assistant", None).unwrap();
        assert_eq!(own["items"][0]["id"], "report");
        assert!(own["items"][0]["projectId"].is_null());
        assert!(own["items"][0]["observedSignature"].is_null());
        let other = engine.relay_routines_page("unrelated", None).unwrap();
        assert_eq!(other["items"], json!([]));
        assert!(engine.require_relay_routine("unrelated", "report").is_err());
        engine.require_relay_routine("assistant", "report").unwrap();
    }

    #[test]
    fn relay_resources_exclude_system_project_and_partially_shared_audiences() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::open_headless(data.path().into()).unwrap();
        add_assistant(&engine);
        for (id, scope, orbits, projects) in [
            ("own", "orbit", vec!["assistant"], vec![]),
            ("mixed", "orbit", vec!["assistant", "unshared"], vec![]),
            ("system", "system", vec![], vec![]),
            ("project", "project", vec![], vec!["project-id"]),
        ] {
            engine
                .store
                .put(
                    "memories",
                    id,
                    &Memory {
                        id: id.into(),
                        orbit_ids: orbits.iter().map(|id| (*id).into()).collect(),
                        project_ids: projects.iter().map(|id| (*id).into()).collect(),
                        orbit_id: None,
                        project_id: None,
                        content: id.into(),
                        created_at: String::new(),
                    },
                )
                .unwrap();
            engine
                .store
                .put(
                    "skills",
                    id,
                    &json!({
                        "id": id, "title": id, "description": "", "instructions": "Example",
                        "scope": scope, "orbitIds": orbits, "projectIds": projects, "updatedAt": "",
                    }),
                )
                .unwrap();
        }

        for page in [
            engine
                .relay_memories_page("assistant", None, |id| id == "assistant")
                .unwrap(),
            engine
                .relay_skills_page("assistant", None, |id| id == "assistant")
                .unwrap(),
        ] {
            let items = page["items"].as_array().unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0]["id"], "own");
        }
        assert_eq!(
            engine
                .relay_memories_page("assistant", None, |_| true)
                .unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn resource_pages_are_bounded_and_never_repeat_the_cursor() {
        let ids: Vec<_> = (0..=25).map(|n| format!("resource-{n:02}")).collect();
        let first = resource_page(ids.iter(), None, |id| id).unwrap();
        assert_eq!(first["items"].as_array().unwrap().len(), PAGE_SIZE);
        let second = resource_page(ids.iter(), first["nextCursor"].as_str(), |id| id).unwrap();
        assert_eq!(
            second["items"],
            json!([
                "resource-05",
                "resource-04",
                "resource-03",
                "resource-02",
                "resource-01",
                "resource-00"
            ])
        );
        assert!(second["nextCursor"].is_null());
    }
}
