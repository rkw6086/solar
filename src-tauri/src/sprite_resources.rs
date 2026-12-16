//! Pages of Sprite-scoped data for an authenticated Relay request.
use crate::{
    engine::Engine, model::Routine, secret_vault::VaultKind, skills::Skill, validation::validate_id,
};
use serde::Serialize;
use serde_json::{Value, json};

const PAGE_SIZE: usize = 20;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SecretReference<'a> {
    id: String,
    name: String,
    kind: VaultKind,
    sprite_id: &'a str,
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
        sprite_id: &str,
        before: Option<&str>,
        shared: impl Fn(&str) -> bool,
    ) -> Result<Value, String> {
        self.ensure_running()?;
        let memories = self
            .memories(Some(sprite_id), None)?
            .into_iter()
            .filter(|memory| {
                memory.project_ids().is_empty()
                    && shared_audience(&memory.sprite_ids(), sprite_id, &shared)
            });
        resource_page(memories, before, |memory| &memory.id)
    }

    pub fn relay_skills_page(
        &self,
        sprite_id: &str,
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
                    .relay_sprite_audience()
                    .is_some_and(|audience| shared_audience(audience, sprite_id, &shared))
            });
        resource_page(skills, before, Skill::id)
    }

    pub fn relay_routines_page(
        &self,
        sprite_id: &str,
        before: Option<&str>,
    ) -> Result<Value, String> {
        self.ensure_running()?;
        let routines = self
            .store
            .list::<Routine>("routines")?
            .into_iter()
            .filter(|routine| routine.sprite_id == sprite_id)
            .map(|mut routine| {
                routine.strip_host_metadata();
                routine
            });
        resource_page(routines, before, |routine| &routine.id)
    }

    pub fn relay_secrets_page(
        &self,
        sprite_id: &str,
        before: Option<&str>,
    ) -> Result<Value, String> {
        self.ensure_running()?;
        let references = self
            .vault
            .available_for(&[sprite_id.to_owned()])?
            .into_iter()
            .map(|entry| SecretReference {
                id: entry.id,
                name: entry.name,
                kind: entry.kind,
                sprite_id,
            });
        resource_page(references, before, |entry| &entry.id)
    }

    pub fn require_relay_routine(&self, sprite_id: &str, routine_id: &str) -> Result<(), String> {
        validate_id(routine_id)?;
        self.store
            .get::<Routine>("routines", routine_id)?
            .filter(|routine| routine.sprite_id == sprite_id)
            .map(|_| ())
            .ok_or_else(|| "That routine does not belong to this Sprite.".into())
    }

    pub fn relay_checklist(
        &self,
        conversation_id: &str,
        permits_sprite: impl Fn(&str) -> bool,
        permits_thread: impl Fn(&str) -> bool,
    ) -> Result<Value, String> {
        let items: Vec<_> = self
            .get_thread_tasks(conversation_id)?
            .into_iter()
            .filter(|item| permits_sprite(&item.sprite_id))
            .map(|mut item| {
                // Job control is local to the desktop hosting this run.
                item.job_id = None;
                item.job_paused = false;
                if item
                    .thread_id
                    .as_deref()
                    .is_some_and(|id| !permits_thread(id))
                {
                    item.thread_id = None;
                }
                item
            })
            .collect();
        serde_json::to_value(items).map_err(|error| error.to_string())
    }
}

fn shared_audience(audience: &[String], sprite_id: &str, shared: &impl Fn(&str) -> bool) -> bool {
    audience.iter().any(|id| id == sprite_id) && audience.iter().all(|id| shared(id))
}

fn resource_page<T: Serialize>(
    items: impl Iterator<Item = T>,
    before: Option<&str>,
    id: impl Fn(&T) -> &str,
) -> Result<Value, String> {
    let (items, next_cursor) = page_items(items, before, id)?;
    Ok(json!({"kind": "spriteResources", "items": items, "nextCursor": next_cursor}))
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
                    sprite_id: "assistant".into(),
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
        for (id, scope, sprites, projects) in [
            ("own", "sprite", vec!["assistant"], vec![]),
            ("mixed", "sprite", vec!["assistant", "unshared"], vec![]),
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
                        sprite_ids: sprites.iter().map(|id| (*id).into()).collect(),
                        project_ids: projects.iter().map(|id| (*id).into()).collect(),
                        sprite_id: None,
                        project_id: None,
                        content: id.into(),
                        created_at: String::new(),
                    },
                )
                .unwrap();
            engine.store.put("skills", id, &json!({
                "id": id, "title": id, "description": "", "instructions": "Example",
                "scope": scope, "spriteIds": sprites, "projectIds": projects, "updatedAt": "",
            })).unwrap();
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
