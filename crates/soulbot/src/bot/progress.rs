//! The goal's progress on disk, so a restarted bot goes on where it stopped (finished steps of
//! a sequence, blocks mined so far, the spot of a building) instead of starting over.

use std::path::PathBuf;

use serde_json::{Value, json};

#[derive(Debug)]
pub(super) struct ProgressFile {
    path: PathBuf,
    goal: Value,
    last: Option<Value>,
}

impl ProgressFile {
    /// Opens the file of a bot; returns the saved progress when it belongs to the same goal.
    pub(super) fn load(path: PathBuf, goal: &Value) -> (Self, Option<Value>) {
        let saved = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(|v| v.get("goal") == Some(goal))
            .and_then(|v| v.get("progress").cloned())
            .filter(|p| !p.is_null());
        let file = Self {
            path,
            goal: goal.clone(),
            last: saved.clone(),
        };
        (file, saved)
    }

    /// A new goal: older progress does not apply.
    pub(super) fn set_goal(&mut self, goal: &Value) {
        self.goal = goal.clone();
        self.last = None;
        self.write(None);
    }

    /// Writes the progress when it changed (via a temporary file, so a crash never leaves a
    /// half-written one).
    pub(super) fn save(&mut self, progress: Option<Value>) {
        if progress == self.last {
            return;
        }
        self.write(progress.as_ref());
        self.last = progress;
    }

    fn write(&self, progress: Option<&Value>) {
        let text = json!({"goal": self.goal, "progress": progress}).to_string();
        let tmp = self.path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }
}
