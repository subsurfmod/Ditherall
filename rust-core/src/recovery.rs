//! Autosave, Crash Recovery & Recent Projects Service (Studio Redesign Part I §§4.1, 9, ST-07).
//! Stores snapshots under XDG_STATE_HOME/undithered/recovery/<project-id>/<session-id>/
//! without ever overwriting manual user saves.

use crate::project_io::{
    atomic_write_verified, load_project_staged, save_dith_atomic, DithProjectFile, LoadedProject,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoverySnapshotEntry {
    pub generation: u64,
    pub filename: String,
    pub revision: u64,
    pub manual_base_revision: u64,
    pub timestamp_unix: u64,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecoveryIndex {
    pub project_id: String,
    pub session_id: String,
    pub title: String,
    pub original_path: String,
    pub clean_exit: bool,
    pub dismissed: bool,
    pub snapshots: Vec<RecoverySnapshotEntry>,
}

impl Default for RecoveryIndex {
    fn default() -> Self {
        Self {
            project_id: String::new(),
            session_id: String::new(),
            title: "Untitled".into(),
            original_path: String::new(),
            clean_exit: false,
            dismissed: false,
            snapshots: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoverableSession {
    pub project_id: String,
    pub session_id: String,
    pub title: String,
    pub original_path: String,
    pub latest_snapshot_path: String,
    pub revision: u64,
    pub manual_base_revision: u64,
    pub unsaved_revisions: u64,
    pub timestamp_unix: u64,
    pub corrupt_skipped: usize,
}

pub struct RecoverySession {
    pub root_dir: PathBuf,
    pub project_id: String,
    pub session_id: String,
    pub generation: u64,
    pub index: RecoveryIndex,
}

impl RecoverySession {
    pub fn new(state_dir: &Path, project_id: &str, title: &str, original_path: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let safe_pid = if project_id.trim().is_empty() {
            crate::project_io::generate_project_id()
        } else {
            project_id.trim().to_string()
        };
        let session_id = format!("sess-{:x}-{:x}", std::process::id(), nanos & 0xFFFF_FFFF);
        let root_dir = state_dir.join("recovery").join(&safe_pid).join(&session_id);
        Self {
            root_dir,
            project_id: safe_pid.clone(),
            session_id: session_id.clone(),
            generation: 0,
            index: RecoveryIndex {
                project_id: safe_pid,
                session_id,
                title: title.to_string(),
                original_path: original_path.to_string(),
                clean_exit: false,
                dismissed: false,
                snapshots: Vec::new(),
            },
        }
    }

    pub fn write_snapshot(
        &mut self,
        proj: &DithProjectFile,
        current_rev: u64,
        manual_base_rev: u64,
        original_path: &str,
        retention: usize,
    ) -> Result<PathBuf, String> {
        std::fs::create_dir_all(&self.root_dir)
            .map_err(|e| format!("create recovery dir: {e}"))?;
        self.generation += 1;
        let fname = format!("{:06}.dith", self.generation);
        let dest = self.root_dir.join(&fname);
        let receipt = save_dith_atomic(&dest, proj)?;

        self.index.title = proj.title.clone();
        self.index.original_path = original_path.to_string();
        self.index.clean_exit = false;
        self.index.dismissed = false;
        self.index.snapshots.push(RecoverySnapshotEntry {
            generation: self.generation,
            filename: fname,
            revision: current_rev,
            manual_base_revision: manual_base_rev,
            timestamp_unix: now_unix_secs(),
            hash: receipt.sha256_hint,
        });

        // Rotate oldest snapshots while ALWAYS keeping at least 1 newest known-good snapshot!
        let keep = retention.max(1);
        while self.index.snapshots.len() > keep {
            let old = self.index.snapshots.remove(0);
            let _ = std::fs::remove_file(self.root_dir.join(&old.filename));
        }

        self.save_index()?;
        Ok(dest)
    }

    pub fn mark_clean_exit(&mut self) {
        if !self.root_dir.exists() {
            return;
        }
        self.index.clean_exit = true;
        let _ = self.save_index();
    }

    fn save_index(&self) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&self.index)
            .map_err(|e| format!("serialize recovery index: {e}"))?;
        atomic_write_verified(&self.root_dir.join("recovery-index.json"), &bytes)?;
        Ok(())
    }
}

/// Scan `<state_dir>/recovery/*/*` for recoverable sessions from unclean exits or unsaved edits.
/// Automatically skips corrupt newest snapshots and falls back to the latest valid snapshot!
pub fn scan_recoverable_sessions(state_dir: &Path) -> Vec<RecoverableSession> {
    let rec_root = state_dir.join("recovery");
    let mut found = Vec::new();
    let Ok(proj_dirs) = std::fs::read_dir(&rec_root) else {
        return found;
    };
    for p_ent in proj_dirs.flatten() {
        let Ok(sess_dirs) = std::fs::read_dir(p_ent.path()) else {
            continue;
        };
        for s_ent in sess_dirs.flatten() {
            let s_path = s_ent.path();
            let idx_path = s_path.join("recovery-index.json");
            let Ok(raw) = std::fs::read_to_string(&idx_path) else {
                continue;
            };
            let Ok(idx) = serde_json::from_str::<RecoveryIndex>(&raw) else {
                continue;
            };
            if idx.clean_exit || idx.dismissed || idx.snapshots.is_empty() {
                continue;
            }
            // Walk newest -> oldest until we find a verified parseable snapshot
            let mut corrupt_skipped = 0usize;
            for snap in idx.snapshots.iter().rev() {
                let sp = s_path.join(&snap.filename);
                if load_project_staged(&sp).is_ok() {
                    found.push(RecoverableSession {
                        project_id: idx.project_id.clone(),
                        session_id: idx.session_id.clone(),
                        title: idx.title.clone(),
                        original_path: idx.original_path.clone(),
                        latest_snapshot_path: sp.display().to_string(),
                        revision: snap.revision,
                        manual_base_revision: snap.manual_base_revision,
                        unsaved_revisions: snap.revision.saturating_sub(snap.manual_base_revision).max(1),
                        timestamp_unix: snap.timestamp_unix,
                        corrupt_skipped,
                    });
                    break;
                } else {
                    corrupt_skipped += 1;
                }
            }
        }
    }
    found.sort_by(|a, b| b.timestamp_unix.cmp(&a.timestamp_unix));
    found
}

pub fn load_recovery_snapshot(snapshot_path: &Path) -> Result<LoadedProject, String> {
    load_project_staged(snapshot_path)
}

pub fn dismiss_recovery_session(state_dir: &Path, project_id: &str, session_id: &str) -> bool {
    let s_dir = state_dir.join("recovery").join(project_id).join(session_id);
    let idx_path = s_dir.join("recovery-index.json");
    if let Ok(raw) = std::fs::read_to_string(&idx_path) {
        if let Ok(mut idx) = serde_json::from_str::<RecoveryIndex>(&raw) {
            idx.dismissed = true;
            if let Ok(bytes) = serde_json::to_vec_pretty(&idx) {
                let _ = atomic_write_verified(&idx_path, &bytes);
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Recent Projects Registry (<config_dir>/recent.json)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentProjectEntry {
    pub path: String,
    pub title: String,
    pub workspace: String,
    pub last_opened_unix: u64,
    pub pinned: bool,
    pub missing: bool,
}

impl Default for RecentProjectEntry {
    fn default() -> Self {
        Self {
            path: String::new(),
            title: "Untitled".into(),
            workspace: "image".into(),
            last_opened_unix: 0,
            pinned: false,
            missing: false,
        }
    }
}

pub fn load_recent_projects(config_dir: &Path, limit: usize) -> Vec<RecentProjectEntry> {
    let path = config_dir.join("recent.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(mut list) = serde_json::from_str::<Vec<RecentProjectEntry>>(&raw) else {
        return Vec::new();
    };
    for e in &mut list {
        e.missing = !Path::new(&e.path).exists();
    }
    list.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.last_opened_unix.cmp(&a.last_opened_unix))
    });
    list.truncate(limit.max(1));
    list
}

fn save_recent_projects(config_dir: &Path, list: &[RecentProjectEntry]) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| format!("create config dir: {e}"))?;
    let bytes = serde_json::to_vec_pretty(list).map_err(|e| format!("serialize recent: {e}"))?;
    atomic_write_verified(&config_dir.join("recent.json"), &bytes)?;
    Ok(())
}

pub fn record_recent_project(
    config_dir: &Path,
    proj_path: &str,
    title: &str,
    workspace: &str,
    limit: usize,
) -> Result<(), String> {
    if proj_path.is_empty() {
        return Ok(());
    }
    let mut list = load_recent_projects(config_dir, 50);
    let was_pinned = list
        .iter()
        .find(|e| e.path == proj_path)
        .map(|e| e.pinned)
        .unwrap_or(false);
    list.retain(|e| e.path != proj_path);
    list.insert(
        0,
        RecentProjectEntry {
            path: proj_path.to_string(),
            title: title.to_string(),
            workspace: workspace.to_string(),
            last_opened_unix: now_unix_secs(),
            pinned: was_pinned,
            missing: !Path::new(proj_path).exists(),
        },
    );
    list.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.last_opened_unix.cmp(&a.last_opened_unix))
    });
    list.truncate(limit.clamp(1, 50));
    save_recent_projects(config_dir, &list)
}

pub fn remove_recent_project(config_dir: &Path, proj_path: &str) -> Result<(), String> {
    let mut list = load_recent_projects(config_dir, 50);
    list.retain(|e| e.path != proj_path);
    save_recent_projects(config_dir, &list)
}

pub fn toggle_pin_recent_project(config_dir: &Path, proj_path: &str) -> Result<bool, String> {
    let mut list = load_recent_projects(config_dir, 50);
    let mut pinned_now = false;
    for e in &mut list {
        if e.path == proj_path {
            e.pinned = !e.pinned;
            pinned_now = e.pinned;
        }
    }
    save_recent_projects(config_dir, &list)?;
    Ok(pinned_now)
}
