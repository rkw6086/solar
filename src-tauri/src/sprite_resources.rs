//! Pages of Sprite-scoped data for an authenticated Relay request.
use crate::{engine::Engine, skills::Skill, validation::validate_id};
use serde::Serialize;
use serde_json::{Value, json};

const PAGE_SIZE: usize = 20;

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
}

fn shared_audience(audience: &[String], sprite_id: &str, shared: &impl Fn(&str) -> bool) -> bool {
    audience.iter().any(|id| id == sprite_id) && audience.iter().all(|id| shared(id))
}

fn resource_page<T: Serialize>(
    items: impl Iterator<Item = T>,
    before: Option<&str>,
    id: impl Fn(&T) -> &str,
) -> Result<Value, String> {
    if let Some(cursor) = before {
        validate_id(cursor)?;
    }
    let mut items: Vec<_> = items
        .filter(|item| before.is_none_or(|cursor| id(item) < cursor))
        .collect();
    items.sort_unstable_by(|left, right| id(right).cmp(id(left)));
    let has_more = items.len() > PAGE_SIZE;
    items.truncate(PAGE_SIZE);
    let next_cursor = has_more.then(|| id(&items[PAGE_SIZE - 1]));
    Ok(json!({"kind": "spriteResources", "items": items, "nextCursor": next_cursor}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Memory, test_support::add_assistant};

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
