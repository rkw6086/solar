use crate::{
    engine::{Engine, validate_id},
    model::{Conversation, Orbit, Project, ProjectDenial, Task, id},
    project_location::{
        clone_repository, git_remote, local_git_identity, resolve, verify_checkout,
    },
    sharing::project_mount,
};
use std::{
    collections::BTreeSet,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

const DENIALS: &str = "project_denials";

impl Engine {
    pub(crate) fn projects_for_orbits(&self, orbits: &[Orbit]) -> Result<Vec<Project>, String> {
        let projects = self.store.list::<Project>("projects")?;
        let denied = self.current_project_denials(&projects)?;
        Ok(projects
            .into_iter()
            .filter(|project| {
                orbits.iter().all(|orbit| {
                    orbit.project_ids.contains(&project.id)
                        && !denied.iter().any(|entry| {
                            entry.project_id == project.id && entry.orbit_id == orbit.id
                        })
                })
            })
            .collect())
    }

    pub(crate) fn prepare_project(&self, mut project: Project) -> Result<Project, String> {
        if project.id.is_empty() {
            project.id = id();
        }
        validate_id(&project.id)?;
        if let Some(url) = project
            .git_url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
        {
            let remote = git_remote(url)?;
            project.name = remote.name;
            project.git_url = Some(remote.url);
            project.git_identity = Some(remote.identity);
            project.directory.clear();
        } else {
            if !Path::new(&project.directory).is_absolute() {
                return Err("Choose an absolute local project folder".into());
            }
            let location = resolve(&project.directory)?;
            self.validate_share_source(&location.directory)?;
            project.name = location.name;
            project.directory = location.directory;
            project.git_url = None;
            project.git_identity = if location.is_git_root {
                local_git_identity(Path::new(&project.directory))
            } else {
                None
            };
        }
        Ok(project)
    }

    pub(crate) fn project_denials(&self) -> Result<Vec<ProjectDenial>, String> {
        Ok(self
            .store
            .list::<Vec<ProjectDenial>>(DENIALS)?
            .into_iter()
            .flatten()
            .collect())
    }

    pub(crate) fn current_project_denials(
        &self,
        projects: &[Project],
    ) -> Result<Vec<ProjectDenial>, String> {
        let mut visible = Vec::new();
        let mut seen = BTreeSet::new();
        for denied in self.project_denials()? {
            for project in projects
                .iter()
                .filter(|project| same_source(&denied, project))
            {
                if seen.insert((denied.orbit_id.clone(), project.id.clone())) {
                    visible.push(ProjectDenial {
                        project_id: project.id.clone(),
                        ..denied.clone()
                    });
                }
            }
        }
        Ok(visible)
    }

    fn orbit_project_denials(&self, orbit_id: &str) -> Result<Vec<ProjectDenial>, String> {
        Ok(self.store.get(DENIALS, orbit_id)?.unwrap_or_default())
    }

    pub(crate) fn store_project_denials(
        &self,
        orbit_id: &str,
        entries: &[ProjectDenial],
    ) -> Result<(), String> {
        if entries.is_empty() {
            self.store.remove(DENIALS, orbit_id)
        } else {
            self.store.put(DENIALS, orbit_id, &entries)
        }
    }

    pub(crate) fn project_denial_changes(
        &self,
        previous: &Orbit,
        current: &Orbit,
    ) -> Result<Option<(Vec<ProjectDenial>, Vec<ProjectDenial>)>, String> {
        if previous.project_ids == current.project_ids {
            return Ok(None);
        }
        let old = self.orbit_project_denials(&current.id)?;
        let mut next = old.clone();
        for project_id in previous
            .project_ids
            .iter()
            .filter(|id| !current.project_ids.contains(id))
        {
            let project = self.project(project_id)?;
            self.record_project_denial(&mut next, &current.id, &project)?;
        }
        for project_id in current
            .project_ids
            .iter()
            .filter(|id| !previous.project_ids.contains(id))
        {
            let project = with_git_identity(self.project(project_id)?);
            next.retain(|denial| !same_source(denial, &project));
        }
        Ok((old != next).then_some((old, next)))
    }

    pub fn set_project_orbit_access(
        &self,
        project_id: &str,
        orbit_id: &str,
        allowed: bool,
    ) -> Result<Orbit, String> {
        self.ensure_running()?;
        let mut writes = self
            .orbit_write
            .lock()
            .map_err(|_| "Orbit storage unavailable")?;
        self.ensure_running()?;
        let project = with_git_identity(self.project(project_id)?);
        let mut orbit = self.orbit(orbit_id)?;
        let assigned = orbit.project_ids.iter().any(|id| id == project_id);
        if assigned != allowed {
            if allowed {
                orbit.project_ids.push(project_id.to_owned());
            } else {
                orbit.project_ids.retain(|id| id != project_id);
            }
            orbit = self.save_orbit_inner(orbit)?;
            *writes.entry(orbit.id.clone()).or_default() += 1;
        } else {
            let previous = self.orbit_project_denials(orbit_id)?;
            let mut next = previous.clone();
            if allowed {
                next.retain(|denial| !same_source(denial, &project));
            } else {
                self.record_project_denial(&mut next, orbit_id, &project)?;
            }
            if previous != next {
                self.store_project_denials(orbit_id, &next)?;
                if !allowed {
                    self.cancel_project_access_tasks(orbit_id)?;
                }
                *writes.entry(orbit_id.to_owned()).or_default() += 1;
                self.changed();
            }
        }
        Ok(orbit)
    }

    fn record_project_denial(
        &self,
        entries: &mut Vec<ProjectDenial>,
        orbit_id: &str,
        project: &Project,
    ) -> Result<(), String> {
        let project = with_git_identity(project.clone());
        record_denial(entries, orbit_id, &project);
        if let Some(identity) = &project.git_identity {
            // Local project records written by older Solar builds have no saved origin.
            for mut alias in self
                .store
                .list::<Project>("projects")?
                .into_iter()
                .filter(|alias| {
                    alias.id != project.id
                        && alias.git_url.is_none()
                        && alias.git_identity.is_none()
                })
            {
                if local_git_identity(Path::new(&alias.directory)).as_ref() == Some(identity) {
                    alias.git_identity = Some(identity.clone());
                    record_denial(entries, orbit_id, &alias);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn cancel_project_access_tasks(&self, orbit_id: &str) -> Result<(), String> {
        self.invalidate_workspace_sessions();
        let participant_threads = self
            .store
            .list::<Conversation>("conversations")?
            .into_iter()
            .filter(|chat| {
                chat.orbit_ids
                    .iter()
                    .chain(&chat.delegation_ancestry)
                    .any(|id| id == orbit_id)
            })
            .map(|chat| chat.id)
            .collect::<BTreeSet<_>>();
        let active = self
            .active
            .lock()
            .map_err(|_| "Task state unavailable")?
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for task_id in active {
            if self.task(&task_id)?.is_some_and(|task: Task| {
                task.orbit_id == orbit_id || participant_threads.contains(&task.conversation_id)
            }) {
                self.stop_task(&task_id)?;
            }
        }
        Ok(())
    }

    pub(crate) fn denied_project_git_identities(
        &self,
        orbit_ids: &[String],
    ) -> Result<Vec<String>, String> {
        let entries = self
            .project_denials()?
            .into_iter()
            .filter(|entry| orbit_ids.contains(&entry.orbit_id))
            .collect::<Vec<_>>();
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let mut identities = entries
            .iter()
            .filter_map(|entry| entry.git_identity.clone())
            .collect::<BTreeSet<_>>();
        for project in self.store.list::<Project>("projects")? {
            if entries.iter().any(|deny| same_source(deny, &project))
                && let Some(identity) = project.git_identity
            {
                identities.insert(identity);
            }
        }
        Ok(identities.into_iter().collect())
    }

    pub(crate) fn denied_project_roots(
        &self,
        orbit_ids: &[String],
    ) -> Result<Vec<PathBuf>, String> {
        let entries = self
            .project_denials()?
            .into_iter()
            .filter(|entry| orbit_ids.contains(&entry.orbit_id))
            .collect::<Vec<_>>();
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let mut roots = BTreeSet::<PathBuf>::new();
        let mut checkout_ids = BTreeSet::<&str>::new();
        for denied in &entries {
            if let Some(directory) = &denied.directory {
                roots.insert(directory.into());
            } else {
                checkout_ids.insert(&denied.project_id);
            }
        }
        let projects = self.store.list::<Project>("projects")?;
        for project in &projects {
            if entries.iter().any(|denied| same_source(denied, project)) {
                if project.git_url.is_some() {
                    checkout_ids.insert(&project.id);
                } else {
                    roots.insert((&project.directory).into());
                }
            }
        }
        if !checkout_ids.is_empty() {
            // Retired Orbits can leave workspaces on disk alongside active ones.
            let storage = self
                .data_dir
                .canonicalize()
                .map_err(|error| error.to_string())?;
            for entry in
                std::fs::read_dir(storage.join("orbits")).map_err(|error| error.to_string())?
            {
                let folder = entry.map_err(|error| error.to_string())?;
                if !folder
                    .file_type()
                    .map_err(|error| error.to_string())?
                    .is_dir()
                {
                    continue;
                }
                let workspace = folder.path().join("workspace");
                for id in &checkout_ids {
                    roots.insert(workspace.join("projects").join(id));
                    roots.insert(workspace.join("projects/.solar-checkouts").join(id));
                }
            }
        }
        Ok(roots.into_iter().collect())
    }

    pub(crate) fn project_directory_for_orbit(
        &self,
        project: &Project,
        orbit_id: &str,
    ) -> Result<PathBuf, String> {
        if project.git_url.is_none() {
            return self.approved_source(&project.directory);
        }
        validate_id(&project.id)?;
        let workspace = self.workspace(orbit_id)?;
        let directory = workspace.join(project_mount(project));
        real_checkout_directory(&workspace.join("projects"))?;
        real_checkout_directory(&directory)?;
        Ok(directory)
    }

    pub(crate) fn add_project_for_agent(
        &self,
        orbit_ids: &[String],
        requesting_orbit_id: &str,
        directory: Option<String>,
        git_url: Option<String>,
        cancellation: &CancellationToken,
    ) -> Result<Project, String> {
        if !orbit_ids.iter().any(|id| id == requesting_orbit_id) {
            return Err("The requesting Orbit is outside this task's project authority".into());
        }
        self.ensure_running()?;
        let directory = match (directory, git_url.as_ref()) {
            (Some(directory), None) if !directory.trim().is_empty() => {
                let path = Path::new(&directory);
                if path.is_absolute() {
                    directory
                } else {
                    let resolved = if let Ok(relative) = path.strip_prefix("~") {
                        std::env::var_os("HOME")
                            .or_else(|| std::env::var_os("USERPROFILE"))
                            .map(|home| PathBuf::from(home).join(relative))
                            .ok_or("The account home folder is unavailable")?
                    } else {
                        self.workspace(requesting_orbit_id)?.join(path)
                    };
                    resolved
                        .to_str()
                        .ok_or("Project folders must have a UTF-8 path")?
                        .to_owned()
                }
            }
            (None, Some(url)) if !url.trim().is_empty() => String::new(),
            _ => return Err("Provide either directory or gitUrl for a project".into()),
        };
        let candidate = self.prepare_project(Project {
            id: String::new(),
            name: String::new(),
            directory,
            description: String::new(),
            git_url,
            git_identity: None,
        })?;
        let project = {
            let mut writes = self
                .orbit_write
                .lock()
                .map_err(|_| "Orbit storage unavailable")?;
            self.ensure_running()?;
            if cancellation.is_cancelled() {
                return Err("Cancelled".into());
            }
            self.ensure_agent_project_allowed(orbit_ids, &candidate)?;
            let previous = self
                .store
                .list::<Project>("projects")?
                .into_iter()
                .find(|project| {
                    if candidate.git_url.is_some() {
                        project.git_url.is_some() && project.git_identity == candidate.git_identity
                    } else {
                        project.git_url.is_none() && project.directory == candidate.directory
                    }
                });
            let project = previous.clone().unwrap_or(candidate);
            self.ensure_agent_project_allowed(orbit_ids, &project)?;
            let mut changes = Vec::new();
            for id in orbit_ids.iter().collect::<BTreeSet<_>>() {
                let orbit = self.orbit(id)?;
                if !orbit.project_ids.contains(&project.id) {
                    let mut updated = orbit.clone();
                    updated.project_ids.push(project.id.clone());
                    changes.push((orbit, updated));
                }
            }
            if previous.is_none() {
                self.store.put("projects", &project.id, &project)?;
            }
            for (index, (_, orbit)) in changes.iter().enumerate() {
                if let Err(error) = self.save_orbit_inner(orbit.clone()) {
                    for (original, _) in &changes[..index] {
                        let _ = self.store.put("orbits", &original.id, original);
                        let _ = self.sync_workspace(&original.id);
                    }
                    if previous.is_none() {
                        let _ = self.store.remove("projects", &project.id);
                    }
                    return Err(error);
                }
            }
            for (_, updated) in &changes {
                *writes.entry(updated.id.clone()).or_default() += 1;
            }
            if previous.is_none() && changes.is_empty() {
                self.changed();
            }
            project
        };
        if let Some(url) = project.git_url.as_deref() {
            self.checkout_project(&project, url, requesting_orbit_id, orbit_ids, cancellation)?;
        }
        Ok(project)
    }

    fn ensure_agent_project_allowed(
        &self,
        orbit_ids: &[String],
        project: &Project,
    ) -> Result<(), String> {
        let denied = self.project_denials()?.into_iter().any(|denial| {
            orbit_ids.contains(&denial.orbit_id)
                && (same_source(&denial, project)
                    || denial.directory.as_ref().is_some_and(|denied| {
                        project.git_url.is_none() && overlapping_paths(denied, &project.directory)
                    }))
        });
        if denied {
            return Err("The user blocked this project for an Orbit in this task. Project tools cannot restore that access.".into());
        }
        Ok(())
    }

    fn checkout_project(
        &self,
        project: &Project,
        url: &str,
        orbit_id: &str,
        orbit_ids: &[String],
        cancellation: &CancellationToken,
    ) -> Result<(), String> {
        let directory = self.project_directory_for_orbit(project, orbit_id)?;
        let identity = project
            .git_identity
            .as_deref()
            .ok_or("Git project identity is unavailable")?;
        if directory.exists() {
            return verify_checkout(&directory, identity);
        }
        let parent = directory
            .parent()
            .ok_or("The checkout folder is unavailable")?;
        create_checkout_directory(parent)?;
        let stage_root = parent.join(".solar-checkouts");
        create_checkout_directory(&stage_root)?;
        let stage_root = stage_root.join(&project.id);
        create_checkout_directory(&stage_root)?;
        let staging = stage_root.join(id());
        std::fs::create_dir(&staging)
            .map_err(|error| format!("Could not stage the Git checkout: {error}"))?;
        let result = (|| {
            clone_repository(url, &staging, cancellation)?;
            let _writes = self
                .orbit_write
                .lock()
                .map_err(|_| "Orbit storage unavailable")?;
            if cancellation.is_cancelled() {
                return Err("Cancelled".into());
            }
            self.ensure_running()?;
            let current = self.project(&project.id)?;
            if current.git_identity.as_deref() != Some(identity)
                || !self.orbit(orbit_id)?.project_ids.contains(&project.id)
            {
                return Err("The project or Orbit access changed during checkout".into());
            }
            self.ensure_agent_project_allowed(orbit_ids, &current)?;
            let current_directory = self.project_directory_for_orbit(&current, orbit_id)?;
            if current_directory != directory {
                return Err("The checkout folder changed during setup".into());
            }
            if directory.exists() {
                return verify_checkout(&directory, identity);
            }
            std::fs::rename(&staging, &directory)
                .map_err(|error| format!("Could not finish the Git checkout: {error}"))?;
            self.changed();
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(staging);
        result
    }
}

fn real_checkout_directory(directory: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => {
            Err("Managed Git checkout paths must be real folders inside the Orbit workspace".into())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Could not check the project folder: {error}")),
    }
}

fn create_checkout_directory(directory: &Path) -> Result<(), String> {
    match std::fs::create_dir(directory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            real_checkout_directory(directory)
        }
        Err(error) => Err(format!("Could not create the projects folder: {error}")),
    }
}

fn same_source(denial: &ProjectDenial, project: &Project) -> bool {
    denial.project_id == project.id
        || denial
            .directory
            .as_ref()
            .is_some_and(|directory| project.git_url.is_none() && &project.directory == directory)
        || denial
            .git_identity
            .as_ref()
            .is_some_and(|identity| project.git_identity.as_ref() == Some(identity))
}

fn with_git_identity(mut project: Project) -> Project {
    if project.git_identity.is_none() {
        project.git_identity = match project.git_url.as_deref() {
            Some(url) => git_remote(url).ok().map(|remote| remote.identity),
            None => local_git_identity(Path::new(&project.directory)),
        };
    }
    project
}

fn overlapping_paths(a: &str, b: &str) -> bool {
    let (a, b) = (Path::new(a), Path::new(b));
    a.starts_with(b) || b.starts_with(a)
}

fn record_denial(entries: &mut Vec<ProjectDenial>, orbit_id: &str, project: &Project) {
    let record = ProjectDenial {
        project_id: project.id.clone(),
        orbit_id: orbit_id.to_owned(),
        directory: project.git_url.is_none().then(|| project.directory.clone()),
        git_identity: project.git_identity.clone(),
    };
    if !entries.contains(&record) {
        entries.push(record);
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn set_project_orbit_access(
    window: tauri::WebviewWindow,
    engine: tauri::State<'_, std::sync::Arc<Engine>>,
    project_id: String,
    orbit_id: String,
    allowed: bool,
) -> Result<Orbit, String> {
    if window.label() != "main" {
        return Err("Manage projects in the main Solar window".into());
    }
    let engine = engine.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        engine.set_project_orbit_access(&project_id, &orbit_id, allowed)
    })
    .await
    .map_err(|_| "Could not update project access".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::add_assistant;

    fn git(directory: &Path, args: &[&str]) {
        assert!(
            std::process::Command::new("git")
                .current_dir(directory)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    fn draft(id: &str, directory: &Path, git_url: Option<&str>) -> Project {
        Project {
            id: id.into(),
            name: String::new(),
            directory: directory.to_str().unwrap().to_owned(),
            description: String::new(),
            git_url: git_url.map(str::to_owned),
            git_identity: None,
        }
    }

    #[test]
    fn project_access_default_grant_and_explicit_revocation_survive_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("local");
        let nested = directory.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let profile = temp.path().join("solar");
        let assistant = ["assistant".to_owned()];
        let token = CancellationToken::new();
        let engine = Engine::open(profile.clone()).unwrap();
        add_assistant(&engine);
        let project = engine
            .add_project_for_agent(
                &assistant,
                "assistant",
                Some(directory.to_str().unwrap().into()),
                None,
                &token,
            )
            .unwrap();
        let mount = engine
            .workspace("assistant")
            .unwrap()
            .join(project_mount(&project));
        assert_eq!(
            mount.canonicalize().unwrap(),
            directory.canonicalize().unwrap()
        );
        assert!(engine.denied_project_roots(&assistant).unwrap().is_empty());
        let mut orbit = engine.orbit("assistant").unwrap();
        orbit.project_ids.clear();
        engine.save_orbit(orbit).unwrap();
        assert!(!mount.exists());
        assert_eq!(
            engine.denied_project_roots(&assistant).unwrap(),
            [directory.canonicalize().unwrap()]
        );
        engine.store.remove("projects", &project.id).unwrap();
        drop(engine);

        let engine = Engine::open(profile).unwrap();
        let denied = engine
            .add_project_for_agent(
                &assistant,
                "assistant",
                Some(nested.to_str().unwrap().into()),
                None,
                &token,
            )
            .unwrap_err();
        assert!(denied.contains("user blocked"));
        let registered = engine
            .save_project(draft("new-id", &directory, None))
            .unwrap();
        assert!(
            engine
                .add_project_for_agent(
                    &assistant,
                    "assistant",
                    Some(directory.to_str().unwrap().into()),
                    None,
                    &token,
                )
                .is_err()
        );
        engine
            .set_project_orbit_access(&registered.id, "assistant", true)
            .unwrap();
        assert!(engine.denied_project_roots(&assistant).unwrap().is_empty());
        let again = engine
            .add_project_for_agent(
                &assistant,
                "assistant",
                Some(directory.to_str().unwrap().into()),
                None,
                &token,
            )
            .unwrap();
        assert_eq!(registered.id, again.id);
    }

    #[test]
    fn remote_denial_blocks_every_managed_checkout_and_git_origin_alias() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path().join("solar")).unwrap();
        add_assistant(&engine);
        let mut second = engine.orbit("assistant").unwrap();
        second.id = "second".into();
        second.name = "Second".into();
        engine.save_orbit(second).unwrap();
        let local = temp.path().join("old-local-clone");
        std::fs::create_dir(&local).unwrap();
        git(&local, &["init", "-q"]);
        git(
            &local,
            &[
                "remote",
                "add",
                "origin",
                "ssh://git@github.com/Example/Project",
            ],
        );
        let mut legacy = engine.save_project(draft("legacy", &local, None)).unwrap();
        legacy.git_identity = None;
        engine.store.put("projects", &legacy.id, &legacy).unwrap();
        let project = engine
            .save_project(draft(
                "remote",
                Path::new(""),
                Some("https://github.com/Example/Project.git"),
            ))
            .unwrap();
        let checkout = engine
            .project_directory_for_orbit(&project, "second")
            .unwrap();
        assert!(!checkout.exists());
        assert!(checkout.starts_with(engine.workspace("second").unwrap()));
        engine
            .set_project_orbit_access(&project.id, "second", true)
            .unwrap();
        // Seed a genuine working repository so the test covers reuse without a network dependency.
        std::fs::create_dir_all(&checkout).unwrap();
        git(&checkout, &["init", "-q"]);
        git(
            &checkout,
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:example/project.git",
            ],
        );
        let token = CancellationToken::new();
        let reused = engine
            .add_project_for_agent(
                &["second".into()],
                "second",
                None,
                Some("git@github.com:example/project.git".into()),
                &token,
            )
            .unwrap();
        assert_eq!(reused.id, project.id);

        engine
            .set_project_orbit_access(&project.id, "assistant", false)
            .unwrap();
        let assistant = ["assistant".to_owned()];
        assert!(
            engine
                .denied_project_roots(&assistant)
                .unwrap()
                .contains(&checkout)
        );
        assert!(
            engine
                .denied_project_roots(&assistant)
                .unwrap()
                .contains(&local.canonicalize().unwrap())
        );
        assert_eq!(
            engine.denied_project_git_identities(&assistant).unwrap(),
            ["github.com/example/project"]
        );
        for (directory, git_url) in [
            (Some(local.to_str().unwrap().to_owned()), None),
            (None, Some("git@github.com:example/project.git".into())),
        ] {
            assert!(
                engine
                    .add_project_for_agent(&assistant, "assistant", directory, git_url, &token)
                    .unwrap_err()
                    .contains("user blocked")
            );
        }
        assert!(
            engine
                .denied_project_roots(&["second".into()])
                .unwrap()
                .is_empty()
        );
        engine.delete_orbit("second").unwrap();
        assert!(
            engine
                .denied_project_roots(&assistant)
                .unwrap()
                .contains(&checkout)
        );
        assert!(checkout.join(".git").is_dir());
    }

    #[test]
    fn explicit_project_block_stops_runs_involving_the_orbit() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("local");
        std::fs::create_dir(&directory).unwrap();
        let engine = Engine::open(temp.path().join("solar")).unwrap();
        add_assistant(&engine);
        let mut second = engine.orbit("assistant").unwrap();
        second.id = "teammate".into();
        engine.save_orbit(second).unwrap();
        let project = engine
            .save_project(draft("local", &directory, None))
            .unwrap();
        let group = engine
            .create_conversation(
                vec!["teammate".into(), "assistant".into()],
                "teammate".into(),
                "Group".into(),
                None,
            )
            .unwrap();
        let main = engine.open_main_thread("teammate").unwrap();
        let mut tokens = Vec::new();
        for (id, thread) in [("group", group), ("unrelated", main)] {
            let task = Task {
                id: id.into(),
                conversation_id: thread.id,
                orbit_id: "teammate".into(),
                status: "running".into(),
                summary: String::new(),
                error: None,
                created_at: crate::model::now(),
                user_message_id: None,
                can_resume: false,
                resumed_from_task_id: None,
                automatic_resume: false,
            };
            engine.store.put("tasks", &task.id, &task).unwrap();
            let token = CancellationToken::new();
            engine.active.lock().unwrap().insert(task.id, token.clone());
            tokens.push(token);
        }
        engine
            .set_project_orbit_access(&project.id, "assistant", false)
            .unwrap();
        assert!(tokens[0].is_cancelled());
        assert!(!tokens[1].is_cancelled());
    }
}
