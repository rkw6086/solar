use super::RunContext;
use crate::{
    engine::Engine,
    model::{Memory, id, now},
};
use serde::Deserialize;
use serde_json::{Value, json};
use solar_agent_core::ToolDefinition;
use solar_providers::MEMORY_EMBEDDING_MODEL;
use solar_tools::ToolOutput;
use std::{collections::HashMap, time::Duration};

const RESULT_LIMIT: usize = 30;
const MAX_SEMANTIC_DISTANCE: f32 = 0.72;

pub(super) fn save_definition() -> ToolDefinition {
    ToolDefinition {
        name: "memory_save".into(),
        description: "Save a durable fact or preference. Create a private memory with {\"content\":\"…\"}. To edit, use the id returned by memory_search or memory_save as memoryId and send the replacement content. Omit sharing fields to keep the existing audience. Only change scope or audience when asked. Delegated tasks may save only private notes for themselves.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "content": {"type":"string","minLength":1,"maxLength":16000,"description":"Complete new or replacement memory text, up to 16,000 UTF-8 bytes."},
                "memoryId": {"type":["string","null"],"description":"Existing memory id returned by search or save. Omit, use null, or leave blank to create."},
                "scope": {"type":["string","null"],"enum":["system","sprite","project",null],"description":"system shares with every Sprite. sprite shares with selected Sprites. project shares with selected projects."},
                "spriteIds": {"type":["array","null"],"items":{"type":"string"},"description":"Sprite IDs from orbit_list, including yourself. Omit to keep an existing Sprite audience. Defaults to yourself on creation."},
                "projectIds": {"type":["array","null"],"items":{"type":"string"},"description":"Accessible project IDs from project_list. Omit to retain the current audience, use the conversation's project, or use the sole accessible project in a direct message."}
            },
            "required": ["content"],
            "additionalProperties": false
        }),
    }
}

pub(super) fn model_memory(memory: &Memory) -> Value {
    json!({
        "id": memory.id,
        "spriteIds": memory.sprite_ids(),
        "projectIds": memory.project_ids(),
        "content": memory.content,
        "createdAt": memory.created_at,
    })
}

#[derive(PartialEq, Eq)]
enum Scope {
    System,
    Sprite,
    Project,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveMemoryArgs {
    content: String,
    #[serde(alias = "id")]
    memory_id: Option<String>,
    scope: Option<String>,
    #[serde(default, deserialize_with = "audience")]
    sprite_ids: Vec<String>,
    #[serde(default, deserialize_with = "audience")]
    project_ids: Vec<String>,
    shared: Option<bool>,
}

// Optional audience fields may arrive as null or an empty placeholder from a provider.
// A nonempty audience must be an array of IDs.
fn audience<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Audience {
        Ids(Vec<String>),
        Placeholder(String),
    }
    match Option::<Audience>::deserialize(input)? {
        Some(Audience::Ids(ids)) => Ok(ids
            .into_iter()
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .collect()),
        None => Ok(Vec::new()),
        Some(Audience::Placeholder(blank)) if blank.trim().is_empty() => Ok(Vec::new()),
        Some(Audience::Placeholder(_)) => Err(serde::de::Error::custom(
            "Use an array of IDs for a memory audience",
        )),
    }
}

impl Engine {
    pub(super) fn memories_for_task(&self, ctx: &RunContext) -> Result<Vec<Memory>, String> {
        let projects: Vec<_> = self
            .accessible_projects(ctx)?
            .into_iter()
            .map(|p| p.id)
            .collect();
        Ok(self
            .store
            .list::<Memory>("memories")?
            .into_iter()
            .filter(|memory| {
                ctx.ancestry
                    .iter()
                    .all(|sprite_id| memory.visible_to(sprite_id, &projects))
            })
            .collect())
    }

    pub(super) async fn search_task_memories(
        &self,
        ctx: &RunContext,
        query: &str,
    ) -> Result<Vec<Memory>, String> {
        let query = query.trim();
        if query.is_empty() {
            let mut memories = self.memories_for_task(ctx)?;
            memories.truncate(RESULT_LIMIT);
            return Ok(memories);
        }
        let query = &query[..query.floor_char_boundary(4_096)];
        let embedder = &self.memory_index.embedder;
        let embedding = if embedder.is_ready() {
            tokio::select! {
                biased;
                _ = ctx.token.cancelled() => return Err("Cancelled".into()),
                result = tokio::time::timeout(
                    Duration::from_secs(3),
                    embedder.embed(vec![query.to_owned()]),
                ) => {
                    result.ok().and_then(Result::ok).and_then(|mut embeddings| embeddings.pop())
                }
            }
        } else {
            None
        };
        // Determine visibility after inference so changes to access or memory
        // sharing while the query was running are reflected in both searches.
        let eligible = self.memories_for_task(ctx)?;
        Ok(self.rank_task_memories(&eligible, query, embedding.as_deref()))
    }

    fn rank_task_memories(
        &self,
        eligible: &[Memory],
        query: &str,
        embedding: Option<&[f32]>,
    ) -> Vec<Memory> {
        let mut keywords = self
            .store
            .rank_memory_keywords(eligible, query, RESULT_LIMIT)
            .unwrap_or_default();
        if keywords.is_empty() {
            // Preserve partial-word searches when FTS has no token match.
            let query = query.to_lowercase();
            let terms: Vec<_> = query.split_whitespace().take(12).collect();
            keywords = eligible
                .iter()
                .filter(|memory| {
                    let content = memory.content.to_lowercase();
                    terms.iter().any(|term| content.contains(term))
                })
                .take(RESULT_LIMIT)
                .map(|memory| memory.id.clone())
                .collect();
        }
        let semantic = embedding
            .and_then(|embedding| {
                self.store
                    .rank_memory_embeddings(
                        eligible,
                        MEMORY_EMBEDDING_MODEL,
                        embedding,
                        RESULT_LIMIT,
                    )
                    .ok()
            })
            .unwrap_or_default();
        let positions: HashMap<_, _> = eligible
            .iter()
            .enumerate()
            .map(|(index, memory)| (memory.id.as_str(), index))
            .collect();
        // Reciprocal ranks combine lexical and semantic scores on comparable
        // scales and favor memories found by both.
        let mut scores = HashMap::new();
        let semantic = semantic
            .iter()
            .filter(|(_, distance)| *distance <= MAX_SEMANTIC_DISTANCE)
            .map(|(id, _)| id);
        for (rank, id) in keywords.iter().enumerate().chain(semantic.enumerate()) {
            if let Some(&index) = positions.get(id.as_str()) {
                *scores.entry(index).or_insert(0.0) += 1.0_f64 / (10 + rank) as f64;
            }
        }
        let mut ranked: Vec<_> = scores.into_iter().collect();
        ranked.sort_unstable_by(|(left_index, left), (right_index, right)| {
            right
                .total_cmp(left)
                .then_with(|| left_index.cmp(right_index))
        });
        ranked
            .into_iter()
            .take(RESULT_LIMIT)
            .map(|(index, _)| eligible[index].clone())
            .collect()
    }

    pub(super) fn save_task_memory(
        &self,
        ctx: &RunContext,
        value: &Value,
    ) -> Result<ToolOutput, String> {
        let args: SaveMemoryArgs =
            serde_json::from_value(value.clone()).map_err(|e| format!("Invalid memory: {e}"))?;
        let memory_id = args
            .memory_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let mut memory = if let Some(memory_id) = memory_id {
            self.memories_for_task(ctx)?
                .into_iter()
                .find(|memory| memory.id == memory_id)
                .ok_or("Memory not found or unavailable to this task. Use memory_search and pass a returned id as memoryId to update it. Omit memoryId to create a new memory.")?
        } else {
            Memory {
                id: id(),
                sprite_ids: vec![ctx.task.sprite_id.clone()],
                project_ids: vec![],
                sprite_id: None,
                project_id: None,
                content: String::new(),
                created_at: now(),
            }
        };
        let projects: Vec<_> = self
            .accessible_projects(ctx)?
            .into_iter()
            .map(|p| p.id)
            .collect();
        let scope = match args.scope.as_deref().map(str::trim) {
            Some("sprite") => Some(Scope::Sprite),
            Some("system") => Some(Scope::System),
            Some("project") => Some(Scope::Project),
            None | Some("") => {
                if args.shared == Some(true) || !args.project_ids.is_empty() {
                    Some(Scope::Project)
                } else if !args.sprite_ids.is_empty() {
                    Some(Scope::Sprite)
                } else {
                    None
                }
            }
            _ => return Err("Memory scope must be system, sprite, or project".into()),
        };
        if (!args.sprite_ids.is_empty() && scope != Some(Scope::Sprite))
            || (!args.project_ids.is_empty() && scope != Some(Scope::Project))
        {
            return Err("Memory scope and audience IDs must agree".into());
        }
        if let Some(scope) = scope {
            let mut orbits = Vec::new();
            let mut attached_projects = Vec::new();
            match scope {
                Scope::Sprite => {
                    orbits = if args.sprite_ids.is_empty() {
                        memory.sprite_ids()
                    } else {
                        args.sprite_ids
                    };
                    if orbits.is_empty() {
                        orbits.push(ctx.task.sprite_id.clone());
                    }
                }
                Scope::Project => {
                    attached_projects = if args.project_ids.is_empty() {
                        memory.project_ids()
                    } else {
                        args.project_ids
                    };
                    if attached_projects.is_empty() {
                        let project = match (
                            &ctx.conversation.project_id,
                            ctx.conversation.sprite_ids.as_slice(),
                            projects.as_slice(),
                        ) {
                            (Some(project), _, _) | (None, [_], [project]) => project,
                            _ => return Err("Use project_list and pass the intended accessible project ID in projectIds".into()),
                        };
                        attached_projects.push(project.clone());
                    }
                }
                Scope::System => {}
            }
            memory.sprite_ids = orbits;
            memory.project_ids = attached_projects;
            memory.sprite_id = None;
            memory.project_id = None;
        }
        if memory.project_ids().iter().any(|id| !projects.contains(id)) {
            return Err(
                "Every project attached to this memory must be available to this task".into(),
            );
        }
        let sprite_ids = memory.sprite_ids();
        if !sprite_ids.is_empty() && !sprite_ids.contains(&ctx.task.sprite_id) {
            return Err("Shared Sprite memories must include the Sprite saving them".into());
        }
        if ctx.ancestry.len() > 1
            && (sprite_ids != vec![ctx.task.sprite_id.clone()] || !memory.project_ids().is_empty())
        {
            return Err(
                "Delegated tasks may only save private notes for the current Sprite".into(),
            );
        }
        memory.content = args.content;
        let saved = self.save_memory(memory)?;
        Ok(ToolOutput::json(model_memory(&saved)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Project, Task};
    use serde_json::json;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn model_records_expose_singular_recipients_as_a_list() {
        let stored: Memory = serde_json::from_value(json!({
            "id":"old", "spriteId":"assistant", "projectId":null, "content":"Stored fact", "createdAt":"then"
        })).unwrap();
        assert_eq!(
            model_memory(&stored),
            json!({
                "id":"old", "spriteIds":["assistant"], "projectIds":[], "content":"Stored fact", "createdAt":"then"
            })
        );
    }

    fn context(engine: &Arc<Engine>, orbit: &str) -> RunContext {
        let conversation = engine
            .create_conversation(vec![orbit.into()], orbit.into(), "Memory test".into(), None)
            .unwrap();
        RunContext {
            task: Task {
                id: id(),
                conversation_id: conversation.id.clone(),
                sprite_id: orbit.into(),
                status: "running".into(),
                summary: String::new(),
                error: None,
                created_at: now(),
                user_message_id: None,
                can_resume: false,
                resumed_from_task_id: None,
                automatic_resume: false,
            },
            conversation,
            origin: orbit.into(),
            ancestry: vec![orbit.into()],
            history: vec![],
            pending_prompt: None,
            token: CancellationToken::new(),
            user_message_id: None,
            progress: Default::default(),
            children: Default::default(),
            model_origin: None,
        }
    }
    #[test]
    fn create_accepts_optional_placeholders_and_updates_keep_the_original_audience() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let mut other = engine.orbit("assistant").unwrap();
        other.id = "other".into();
        engine.save_orbit(other).unwrap();
        let ctx = context(&engine, "assistant");
        let save = |args: Value| -> Value {
            serde_json::from_str(&engine.save_task_memory(&ctx, &args).unwrap().content).unwrap()
        };
        let private = save(
            json!({"id":"  ","content":"Private","scope":null,"spriteIds":null,"projectIds":"","shared":false}),
        );
        assert_eq!(private["spriteIds"], json!(["assistant"]));
        assert!(private.get("orbitIds").is_none());
        assert!(private.get("orbitId").is_none());
        let global = save(json!({"content":"System","scope":"system","shared":true}));
        let edited = save(
            json!({"id":global["id"],"content":"Revised","scope":"","spriteIds":["  "],"projectIds":[],"shared":false}),
        );
        assert_eq!(edited["id"], global["id"]);
        assert_eq!(edited["spriteIds"], json!([]));
        assert_eq!(edited["projectIds"], json!([]));
        let shared =
            save(json!({"content":"Shared","scope":"sprite","spriteIds":["assistant","other"]}));
        let edited = save(
            json!({"memoryId":shared["id"],"content":"Still shared","scope":"sprite","spriteIds":[],"shared":false}),
        );
        assert_eq!(edited["spriteIds"], json!(["assistant", "other"]));
        let before = engine.store.list::<Memory>("memories").unwrap().len();
        let error = engine
            .save_task_memory(&ctx, &json!({"id":"nonexistent","content":"Unexpected"}))
            .unwrap_err();
        assert!(error.contains("memory_search"));
        assert_eq!(
            engine.store.list::<Memory>("memories").unwrap().len(),
            before
        );
        assert!(
            engine
                .save_task_memory(
                    &ctx,
                    &json!({"scope":"system","spriteIds":"assistant","content":"Unexpected"})
                )
                .is_err()
        );
    }

    #[test]
    fn project_default_requires_an_unambiguous_direct_message() {
        let root = tempfile::tempdir().unwrap();
        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        for (id, directory) in [("one", one.path()), ("two", two.path())] {
            engine
                .save_project(Project {
                    git_url: None,
                    git_identity: None,
                    id: id.into(),
                    name: id.into(),
                    directory: directory.display().to_string(),
                    description: String::new(),
                })
                .unwrap();
        }
        let mut orbit = engine.orbit("assistant").unwrap();
        orbit.project_ids = vec!["one".into()];
        engine.save_orbit(orbit.clone()).unwrap();
        let ctx = context(&engine, "assistant");
        let args = json!({"scope":"project","projectIds":null,"content":"Project fact"});
        let saved: Memory =
            serde_json::from_str(&engine.save_task_memory(&ctx, &args).unwrap().content).unwrap();
        assert_eq!(saved.project_ids(), ["one"]);
        orbit.project_ids.push("two".into());
        engine.save_orbit(orbit).unwrap();
        let error = engine.save_task_memory(&ctx, &args).unwrap_err();
        assert!(error.contains("project_list"));
        let edited: Memory = serde_json::from_str(
            &engine
                .save_task_memory(
                    &ctx,
                    &json!({"id":saved.id,"scope":"project","content":"Edited","projectIds":null}),
                )
                .unwrap()
                .content,
        )
        .unwrap();
        assert_eq!(edited.project_ids(), ["one"]);
    }

    #[test]
    fn shared_memories_are_visible_updatable_and_scope_checked() {
        let root = tempfile::tempdir().unwrap();
        let project_folder = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let mut other = engine.orbit("assistant").unwrap();
        other.id = "other".into();
        engine.save_orbit(other).unwrap();
        let first = context(&engine, "assistant");
        let second = context(&engine, "other");
        let save = engine
            .save_task_memory(
                &first,
                &json!({"scope":"system","content":"Use friendly explanations"}),
            )
            .unwrap();
        let global: Memory = serde_json::from_str(&save.content).unwrap();
        assert!(
            engine
                .memories_for_task(&second)
                .unwrap()
                .iter()
                .any(|m| m.id == global.id)
        );
        engine
            .save_task_memory(
                &second,
                &json!({"memoryId":global.id,"content":"Use concise, friendly explanations"}),
            )
            .unwrap();
        assert_eq!(
            engine
                .store
                .get::<Memory>("memories", &global.id)
                .unwrap()
                .unwrap()
                .content,
            "Use concise, friendly explanations"
        );
        engine.save_task_memory(&first, &json!({"scope":"sprite","spriteIds":["assistant","other"],"content":"Shared preference"})).unwrap();
        let private = engine
            .save_task_memory(&first, &json!({"content":"Private preference"}))
            .unwrap();
        let private_record: Value = serde_json::from_str(&private.content).unwrap();
        assert_eq!(engine.memories_for_task(&second).unwrap().len(), 2);
        let prompt = engine
            .system_prompt(&engine.orbit("other").unwrap(), &second)
            .unwrap();
        let visible = json!({"memoryId":global.id,"content":"Use concise, friendly explanations"});
        assert!(
            prompt
                .lines()
                .any(|line| serde_json::from_str::<Value>(line)
                    .is_ok_and(|record| record == visible))
        );
        assert!(!prompt.contains(private_record["id"].as_str().unwrap()));
        assert!(!prompt.contains("Private preference"));
        engine
            .save_project(Project {
                git_url: None,
                git_identity: None,
                id: "secret".into(),
                name: "Secret".into(),
                directory: project_folder.path().display().to_string(),
                description: String::new(),
            })
            .unwrap();
        assert!(
            engine
                .save_task_memory(
                    &first,
                    &json!({"scope":"project","projectIds":["secret"],"content":"Forbidden"})
                )
                .is_err()
        );
        let mut delegated = first;
        delegated.ancestry.push("other".into());
        assert!(
            engine
                .save_task_memory(
                    &delegated,
                    &json!({"scope":"system","content":"Do not publish this"})
                )
                .is_err()
        );
        assert!(engine.save_task_memory(&delegated, &json!({"scope":"sprite","spriteIds":["assistant","other"],"content":"Do not broaden"})).is_err());
    }

    #[test]
    fn project_memories_can_share_across_multiple_authorized_projects() {
        let root = tempfile::tempdir().unwrap();
        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        for (id, path) in [("one", one.path()), ("two", two.path())] {
            engine
                .save_project(Project {
                    git_url: None,
                    git_identity: None,
                    id: id.into(),
                    name: id.into(),
                    directory: path.display().to_string(),
                    description: String::new(),
                })
                .unwrap();
        }
        let mut orbit = engine.orbit("assistant").unwrap();
        orbit.project_ids = vec!["one".into(), "two".into()];
        engine.save_orbit(orbit.clone()).unwrap();
        orbit.id = "other".into();
        orbit.project_ids = vec!["two".into()];
        engine.save_orbit(orbit).unwrap();
        let first = context(&engine, "assistant");
        let second = context(&engine, "other");
        engine.save_task_memory(&first, &json!({"scope":"project","projectIds":["one","two"],"content":"Shared architecture"})).unwrap();
        assert_eq!(engine.memories_for_task(&second).unwrap().len(), 1);
        let shared = engine.memories_for_task(&second).unwrap().remove(0);
        assert!(engine.save_task_memory(&second, &json!({"memoryId":shared.id,"content":"Cannot modify the inaccessible project too"})).is_err());
    }
    #[test]
    fn delegated_memory_reads_require_every_ancestor_and_writes_stay_private() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let mut other = engine.orbit("assistant").unwrap();
        other.id = "other".into();
        engine.save_orbit(other).unwrap();
        let parent = context(&engine, "assistant");
        let child = context(&engine, "other");
        engine
            .save_task_memory(&child, &json!({"content":"Child private fact"}))
            .unwrap();
        engine
            .save_task_memory(
                &parent,
                &json!({"scope":"sprite","spriteIds":["assistant","other"],"content":"Joint fact"}),
            )
            .unwrap();
        let system: Memory = serde_json::from_str(
            &engine
                .save_task_memory(&parent, &json!({"scope":"system","content":"Public fact"}))
                .unwrap()
                .content,
        )
        .unwrap();
        let mut delegated = child;
        delegated.ancestry = vec!["assistant".into(), "other".into()];
        let visible = engine.memories_for_task(&delegated).unwrap();
        assert_eq!(visible.len(), 2);
        assert!(!visible.iter().any(|m| m.content == "Child private fact"));
        assert!(
            engine
                .save_task_memory(
                    &delegated,
                    &json!({"memoryId":system.id,"content":"Do not publish delegated work"})
                )
                .is_err()
        );
        assert!(
            engine
                .save_task_memory(&delegated, &json!({"content":"A private child note"}))
                .is_ok()
        );
    }

    #[tokio::test]
    async fn memory_search_combines_keyword_and_semantic_hits_with_current_scope() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let mut other = engine.orbit("assistant").unwrap();
        other.id = "other".into();
        engine.save_orbit(other).unwrap();
        let ctx = context(&engine, "assistant");
        let restricted = context(&engine, "other");
        for (scope, content, embedding) in [
            (&ctx, "Billing checklist", None),
            (&ctx, "Invoices go out on Fridays", Some([0.8, 0.6])),
            (&ctx, "Garden planting schedule", Some([0.0, 1.0])),
            (&restricted, "Private billing procedure", Some([1.0, 0.0])),
        ] {
            let value = engine
                .save_task_memory(scope, &json!({"content":content}))
                .unwrap();
            let memory_id = serde_json::from_str::<Value>(&value.content).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned();
            if let Some(embedding) = embedding {
                let stored: Memory = engine.store.get("memories", &memory_id).unwrap().unwrap();
                assert!(
                    engine
                        .store
                        .save_memory_embedding(&stored, MEMORY_EMBEDDING_MODEL, &embedding)
                        .unwrap()
                );
            }
        }
        let lexical = engine.search_task_memories(&ctx, "billing").await.unwrap();
        assert_eq!(lexical.len(), 1);
        assert_eq!(lexical[0].content, "Billing checklist");

        let eligible = engine.memories_for_task(&ctx).unwrap();
        let combined = engine.rank_task_memories(&eligible, "billing", Some(&[1.0, 0.0]));
        let hits: Vec<_> = combined
            .iter()
            .map(|memory| memory.content.as_str())
            .collect();
        assert_eq!(hits.len(), 2);
        assert!(hits.contains(&"Billing checklist"));
        assert!(hits.contains(&"Invoices go out on Fridays"));
    }
}
