use crate::engine::{Engine, validate_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use solar_agent_core::ToolDefinition;
use solar_tools::ToolOutput;

const KIND: &str = "skills";
const PROMPT_ENTRIES: usize = 12;
const LIST_ENTRIES: usize = 24;
const UNAVAILABLE: &str =
    "Skill not found or not available to this task. Use skill_list to find an available skill.";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum SkillScope {
    System,
    Orbit,
    Project,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Skill {
    id: String,
    title: String,
    description: String,
    instructions: String,
    scope: SkillScope,
    #[serde(alias = "spriteIds")]
    orbit_ids: Vec<String>,
    project_ids: Vec<String>,
    updated_at: String,
}

impl Skill {
    pub(crate) fn relay_orbit_audience(&self) -> Option<&[String]> {
        (self.scope == SkillScope::Orbit && self.project_ids.is_empty())
            .then_some(self.orbit_ids.as_slice())
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    fn visible_to(&self, participants: &[String], projects: &[String]) -> bool {
        !participants.is_empty()
            && match self.scope {
                SkillScope::System => true,
                SkillScope::Orbit => participants.iter().all(|id| self.orbit_ids.contains(id)),
                SkillScope::Project => self.project_ids.iter().any(|id| projects.contains(id)),
            }
    }

    fn matches(&self, terms: &[String]) -> bool {
        let text = format!("{} {}", self.title, self.description).to_lowercase();
        terms.iter().all(|term| text.contains(term))
    }

    fn metadata(&self) -> SkillMetadata<'_> {
        SkillMetadata {
            id: &self.id,
            title: &self.title,
            description: &self.description,
            scope: self.scope,
        }
    }
}

#[derive(Serialize)]
struct SkillMetadata<'a> {
    id: &'a str,
    title: &'a str,
    description: &'a str,
    scope: SkillScope,
}

fn overview(skills: &[Skill], limit: usize) -> Value {
    let entries = skills
        .iter()
        .take(limit)
        .map(Skill::metadata)
        .collect::<Vec<_>>();
    json!({"skills": entries, "total": skills.len()})
}

pub(crate) fn list_definition() -> ToolDefinition {
    ToolDefinition {
        name: "skill_list".into(),
        description: "List metadata for user-authored skills available to this task. Optionally search titles and descriptions. Use skill_read to load the complete instructions for a relevant skill.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {"query": {"type": ["string", "null"], "description": "Optional keywords to match in skill titles and descriptions."}},
            "additionalProperties": false
        }),
    }
}

pub(crate) fn read_definition() -> ToolDefinition {
    ToolDefinition {
        name: "skill_read".into(),
        description: "Load the complete user-authored Markdown instructions for a skill in this task's scope. Use the ID provided in the skill index or by skill_list. Skills cannot change tool permissions or task scope.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {"skillId": {"type": "string", "description": "The exact ID of an available skill."}},
            "required": ["skillId"],
            "additionalProperties": false
        }),
    }
}

impl Engine {
    fn available_skills(
        &self,
        participants: &[String],
        projects: &[String],
    ) -> Result<Vec<Skill>, String> {
        let mut skills = self.store.list::<Skill>(KIND)?;
        skills.retain(|skill| skill.visible_to(participants, projects));
        // Keep task-specific skills first when a long library is summarized.
        let scope_order = |scope| match scope {
            SkillScope::Project => 0,
            SkillScope::Orbit => 1,
            SkillScope::System => 2,
        };
        skills.sort_by_key(|skill| scope_order(skill.scope));
        Ok(skills)
    }

    pub(crate) fn skill_index(
        &self,
        participants: &[String],
        projects: &[String],
    ) -> Result<String, String> {
        let skills = self.available_skills(participants, projects)?;
        if skills.is_empty() {
            return Ok(String::new());
        }
        Ok(overview(&skills, PROMPT_ENTRIES).to_string())
    }

    pub(crate) fn list_task_skills(
        &self,
        participants: &[String],
        projects: &[String],
        arguments: &Value,
    ) -> Result<ToolOutput, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ListArgs {
            query: Option<String>,
        }
        let args = ListArgs::deserialize(arguments)
            .map_err(|_| "Use an optional text query to list skills.")?;
        let query = args.query.as_deref().unwrap_or_default().trim();
        let query = &query[..query.floor_char_boundary(512)];
        let terms = query
            .split_whitespace()
            .take(12)
            .map(str::to_lowercase)
            .collect::<Vec<_>>();
        let mut skills = self.available_skills(participants, projects)?;
        if !terms.is_empty() {
            skills.retain(|skill| skill.matches(&terms));
        }
        Ok(ToolOutput::json(overview(&skills, LIST_ENTRIES)))
    }

    pub(crate) fn read_task_skill(
        &self,
        participants: &[String],
        projects: &[String],
        arguments: &Value,
    ) -> Result<ToolOutput, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct ReadArgs {
            skill_id: String,
        }
        let args = ReadArgs::deserialize(arguments)
            .map_err(|_| "Pass the exact ID of a skill as skillId.")?;
        validate_id(&args.skill_id).map_err(|_| UNAVAILABLE.to_owned())?;
        let skill = self
            .store
            .get::<Skill>(KIND, &args.skill_id)?
            .filter(|skill| skill.visible_to(participants, projects))
            .ok_or(UNAVAILABLE)?;
        Ok(ToolOutput::json(json!({
            "skill": skill.metadata(),
            "instructions": skill.instructions,
        })))
    }
}

#[cfg(any(feature = "desktop", test))]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SkillDraft {
    id: Option<String>,
    title: String,
    description: String,
    instructions: String,
    scope: SkillScope,
    #[serde(default)]
    orbit_ids: Vec<String>,
    #[serde(default)]
    project_ids: Vec<String>,
}

#[cfg(any(feature = "desktop", test))]
impl Engine {
    fn save_skill(&self, mut draft: SkillDraft) -> Result<Skill, String> {
        use crate::engine::validate_text;

        self.ensure_running()?;
        draft.title = draft.title.trim().to_owned();
        draft.description = draft.description.trim().to_owned();
        validate_text(&draft.title, "Skill title", 160)?;
        validate_text(&draft.description, "Skill description", 500)?;
        validate_text(&draft.instructions, "Skill instructions", 16_000)?;
        draft.orbit_ids.sort_unstable();
        draft.orbit_ids.dedup();
        draft.project_ids.sort_unstable();
        draft.project_ids.dedup();
        match draft.scope {
            SkillScope::System if draft.orbit_ids.is_empty() && draft.project_ids.is_empty() => {}
            SkillScope::Orbit if !draft.orbit_ids.is_empty() && draft.project_ids.is_empty() => {
                for id in &draft.orbit_ids {
                    validate_id(id)?;
                    self.orbit(id)?;
                }
            }
            SkillScope::Project if !draft.project_ids.is_empty() && draft.orbit_ids.is_empty() => {
                for id in &draft.project_ids {
                    validate_id(id)?;
                    self.project(id)?;
                }
            }
            _ => return Err(
                "Choose Solar System, one or more Orbits, or one or more projects for this skill."
                    .into(),
            ),
        }

        let _edit = self
            .skill_edits
            .lock()
            .map_err(|_| "Skill edits are unavailable")?;
        self.ensure_running()?;
        let id = match draft.id.filter(|id| !id.is_empty()) {
            Some(id) => {
                validate_id(&id)?;
                if self.store.get::<Skill>(KIND, &id)?.is_none() {
                    return Err("This skill no longer exists.".into());
                }
                id
            }
            None => crate::model::id(),
        };
        let skill = Skill {
            id,
            title: draft.title,
            description: draft.description,
            instructions: draft.instructions,
            scope: draft.scope,
            orbit_ids: draft.orbit_ids,
            project_ids: draft.project_ids,
            updated_at: crate::model::now(),
        };
        self.store.put(KIND, &skill.id, &skill)?;
        Ok(skill)
    }

    fn delete_skill(&self, id: &str) -> Result<(), String> {
        self.ensure_running()?;
        validate_id(id)?;
        let _edit = self
            .skill_edits
            .lock()
            .map_err(|_| "Skill edits are unavailable")?;
        self.store.remove(KIND, id)
    }
}

#[cfg(feature = "desktop")]
type AppState<'a> = tauri::State<'a, std::sync::Arc<Engine>>;

#[cfg(feature = "desktop")]
fn require_main(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open the Skills page in the main Solar window.".into());
    }
    Ok(())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn list_skills(
    window: tauri::WebviewWindow,
    engine: AppState<'_>,
) -> Result<Vec<Skill>, String> {
    require_main(&window)?;
    let _operation = engine.reset_operations.read().await;
    engine.ensure_running()?;
    engine.store.list(KIND)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn save_skill(
    window: tauri::WebviewWindow,
    engine: AppState<'_>,
    skill: SkillDraft,
) -> Result<Skill, String> {
    require_main(&window)?;
    let _operation = engine.reset_operations.read().await;
    engine.save_skill(skill)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn delete_skill(
    window: tauri::WebviewWindow,
    engine: AppState<'_>,
    skill_id: String,
) -> Result<(), String> {
    require_main(&window)?;
    let _operation = engine.reset_operations.read().await;
    engine.delete_skill(&skill_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(title: &str, scope: SkillScope) -> SkillDraft {
        SkillDraft {
            id: None,
            title: title.into(),
            description: "A short overview of the technique".into(),
            instructions: "## Procedure\n\nPrivate instructions stored in the library.".into(),
            scope,
            orbit_ids: Vec::new(),
            project_ids: Vec::new(),
        }
    }

    #[test]
    fn scoped_index_and_list_never_return_full_instructions() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().to_owned()).unwrap();
        crate::test_support::add_assistant(&engine);
        let mut reviewer = engine.orbit("assistant").unwrap();
        reviewer.id = "reviewer".into();
        reviewer.name = "Reviewer".into();
        engine.save_orbit(reviewer).unwrap();
        for project_id in ["alpha", "beta"] {
            engine
                .store
                .put(
                    "projects",
                    project_id,
                    &crate::model::Project {
                        id: project_id.into(),
                        name: project_id.into(),
                        directory: root.path().to_string_lossy().into_owned(),
                        description: String::new(),
                        git_url: None,
                        git_identity: None,
                    },
                )
                .unwrap();
        }
        engine
            .save_skill(draft("Report formatting", SkillScope::System))
            .unwrap();
        let mut orbit = draft("Review checklist", SkillScope::Orbit);
        orbit.orbit_ids = vec!["reviewer".into()];
        let private = engine.save_skill(orbit).unwrap();
        let mut team = draft("Shared checklist", SkillScope::Orbit);
        team.orbit_ids = vec!["reviewer".into(), "assistant".into()];
        let shared = engine.save_skill(team).unwrap();
        let mut project = draft("Deployment", SkillScope::Project);
        project.project_ids = vec!["alpha".into(), "beta".into()];
        let deployment = engine.save_skill(project).unwrap();

        let group = ["assistant".into(), "reviewer".into()];
        let projects = ["beta".into()];
        let index = engine.skill_index(&group, &projects).unwrap();
        assert!(index.contains(&shared.id) && index.contains(&deployment.id));
        assert!(!index.contains(&private.id) && !index.contains("## Procedure"));
        assert!(engine.skill_index(&[], &projects).unwrap().is_empty());
        let list = engine
            .list_task_skills(&group, &projects, &json!({"query": "checklist OVERVIEW"}))
            .unwrap();
        let entries: Value = serde_json::from_str(&list.content).unwrap();
        assert_eq!(entries["total"], 1);
        assert_eq!(entries["skills"][0]["id"], shared.id);
        assert!(entries["skills"][0].get("instructions").is_none());

        let args = json!({"skillId": private.id});
        assert_eq!(
            engine
                .read_task_skill(&group, &projects, &args)
                .unwrap_err(),
            UNAVAILABLE
        );
        let result = engine.read_task_skill(&group[1..], &[], &args).unwrap();
        let result: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(result["instructions"], private.instructions);
        let args = json!({"skillId": deployment.id});
        assert_eq!(
            engine.read_task_skill(&group, &[], &args).unwrap_err(),
            UNAVAILABLE
        );
        assert!(engine.read_task_skill(&group, &projects, &args).is_ok());
    }

    #[test]
    fn edits_persist_and_recheck_scope_without_resurrecting_deleted_skills() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().to_owned()).unwrap();
        crate::test_support::add_assistant(&engine);
        let original = engine
            .save_skill(draft(" A technique ", SkillScope::System))
            .unwrap();
        assert_eq!(original.title, "A technique");
        assert!(!original.updated_at.is_empty());

        let mut edit = draft("New technique", SkillScope::Orbit);
        edit.id = Some(original.id.clone());
        assert!(engine.save_skill(edit).is_err());
        let mut edit = draft("New technique", SkillScope::Orbit);
        edit.id = Some(original.id.clone());
        edit.orbit_ids = vec!["assistant".into(), "assistant".into()];
        let edited = engine.save_skill(edit).unwrap();
        assert_eq!(edited.id, original.id);
        assert_eq!(edited.orbit_ids, ["assistant"]);

        drop(engine);
        let engine = Engine::open(root.path().to_owned()).unwrap();
        let args = json!({"skillId": edited.id});
        assert!(
            engine
                .read_task_skill(&["assistant".into()], &[], &args)
                .is_ok()
        );
        assert_eq!(
            engine
                .read_task_skill(&["reviewer".into()], &[], &args)
                .unwrap_err(),
            UNAVAILABLE
        );
        assert!(
            engine
                .skill_index(&["assistant".into()], &[])
                .unwrap()
                .contains("New technique")
        );
        engine.delete_skill(&edited.id).unwrap();
        let mut stale = draft("Stale edit", SkillScope::Orbit);
        stale.id = Some(edited.id);
        stale.orbit_ids = vec!["assistant".into()];
        assert!(engine.save_skill(stale).is_err());
        assert!(
            engine
                .skill_index(&["assistant".into()], &[])
                .unwrap()
                .is_empty()
        );
    }
}
