use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Default)]
pub(crate) struct ProjectObservationTracker(Mutex<HashMap<uuid::Uuid, Observation>>);

struct Observation {
    roots: Vec<PathBuf>,
    overlapping: Vec<PathBuf>,
}

pub(crate) struct ActiveObservation<'a> {
    tracker: &'a ProjectObservationTracker,
    id: uuid::Uuid,
}

impl ProjectObservationTracker {
    pub(crate) fn begin(&self, roots: impl Iterator<Item = PathBuf>) -> ActiveObservation<'_> {
        let id = uuid::Uuid::new_v4();
        let roots = roots
            .filter_map(|root| root.canonicalize().ok())
            .collect::<Vec<_>>();
        if let Ok(mut active) = self.0.lock() {
            let mut overlapping = Vec::new();
            for observation in active.values_mut() {
                // A shared subtree may have been changed by either operation.
                // Independent worktrees can still be attributed during parallel runs.
                for root in &roots {
                    for other in &observation.roots {
                        let shared = if root.starts_with(other) {
                            root
                        } else if other.starts_with(root) {
                            other
                        } else {
                            continue;
                        };
                        observation.overlapping.push(shared.clone());
                        overlapping.push(shared.clone());
                    }
                }
            }
            active.insert(id, Observation { roots, overlapping });
        }
        ActiveObservation { tracker: self, id }
    }
}

impl ActiveObservation<'_> {
    pub(crate) fn is_uncontested(&self, path: &Path) -> bool {
        self.tracker
            .0
            .lock()
            .ok()
            .and_then(|active| {
                active.get(&self.id).map(|observation| {
                    !observation
                        .overlapping
                        .iter()
                        .any(|root| path.starts_with(root))
                })
            })
            .unwrap_or(false)
    }
}

impl Drop for ActiveObservation<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.tracker.0.lock() {
            active.remove(&self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_snapshots_exclude_only_the_shared_subtree_from_attribution() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project_a = root.join("alpha");
        let project_b = root.join("beta");
        let overlapping = project_a.join("nested");
        std::fs::create_dir_all(&overlapping).unwrap();
        std::fs::create_dir(&project_b).unwrap();
        let tracker = ProjectObservationTracker::default();
        let first = tracker.begin([project_a.clone()].into_iter());
        let independent = tracker.begin([project_b.clone()].into_iter());
        let second = tracker.begin([overlapping.clone()].into_iter());
        assert!(first.is_uncontested(&project_a.join("outside.txt")));
        assert!(independent.is_uncontested(&project_b.join("another.txt")));
        assert!(!first.is_uncontested(&overlapping.join("file")));
        assert!(!second.is_uncontested(&overlapping.join("file")));
        drop(second);
        assert!(!first.is_uncontested(&overlapping.join("file")));
        drop(first);
        let next = tracker.begin([overlapping.clone()].into_iter());
        assert!(next.is_uncontested(&overlapping.join("file")));
    }
}
