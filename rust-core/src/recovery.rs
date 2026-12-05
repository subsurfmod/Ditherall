//! Autosave, Crash Recovery & Recent Projects Service (Studio Redesign Part I §§4.1, 9, ST-07).
//! Stores snapshots under XDG_STATE_HOME/undithered/recovery/<project-id>/<session-id>/
//! without ever overwriting manual user saves.

use crate::project_io::{
    atomic_write_verified, load_project_staged, save_dith_atomic, DithProjectFile, LoadedProject,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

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
    pub max_revision: u64,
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
            max_revision: 0,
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
    pub max_revision: u64,
    pub index: RecoveryIndex,
}

/// Restrict recovery path segments to safe single-component identifiers (prevents path traversal).
fn sanitize_path_segment(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s == "." || s == ".." || s.contains('/') || s.contains('\\') || s.contains('\0') {
        return None;
    }
    Some(
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
            .collect(),
    )
}

impl RecoverySession {
    pub fn new(state_dir: &Path, project_id: &str, title: &str, original_path: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        let safe_pid = sanitize_path_segment(project_id)
            .unwrap_or_else(crate::project_io::generate_project_id);
        let session_id = format!("sess-{:x}-{:x}-{:x}", std::process::id(), nanos & 0xFFFF_FFFF, seq);
        let root_dir = state_dir.join("recovery").join(&safe_pid).join(&session_id);
        Self {
            root_dir,
            project_id: safe_pid.clone(),
            session_id: session_id.clone(),
            generation: 0,
            max_revision: 0,
            index: RecoveryIndex {
                project_id: safe_pid,
                session_id,
                title: title.to_string(),
                original_path: original_path.to_string(),
                clean_exit: false,
                dismissed: false,
                max_revision: 0,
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
        // REC-03 / ENG-T17: Monotonic revision guard against out-of-order concurrent autosaves!
        if !self.index.snapshots.is_empty() && current_rev < self.max_revision {
            return Err(format!(
                "Out-of-order autosave rejected: candidate revision {} is older than latest snapshot revision {}",
                current_rev, self.max_revision
            ));
        }

        // Also check on-disk index in case another concurrent writer already committed a newer revision
        let idx_path = self.root_dir.join("recovery-index.json");
        let mut disk_max_gen = self.generation;
        if let Ok(raw) = std::fs::read_to_string(&idx_path) {
            if let Ok(disk_idx) = serde_json::from_str::<RecoveryIndex>(&raw) {
                let disk_rev = disk_idx
                    .snapshots
                    .iter()
                    .map(|s| s.revision)
                    .max()
                    .unwrap_or(0)
                    .max(disk_idx.max_revision);
                if !disk_idx.snapshots.is_empty() && current_rev < disk_rev {
                    return Err(format!(
                        "Out-of-order autosave rejected: candidate revision {} is older than on-disk snapshot revision {}",
                        current_rev, disk_rev
                    ));
                }
                for ds in &disk_idx.snapshots {
                    disk_max_gen = disk_max_gen.max(ds.generation);
                }
            }
        }

        std::fs::create_dir_all(&self.root_dir)
            .map_err(|e| format!("create recovery dir: {e}"))?;

        let next_gen = disk_max_gen + 1;
        let fname = format!("{:06}_rev{:06}.dith", next_gen, current_rev);
        let dest = self.root_dir.join(&fname);

        // Stage & verify new snapshot on disk BEFORE mutating generation/index or pruning older snapshots!
        let mut candidate_proj = proj.clone();
        candidate_proj.revision = current_rev.to_string();
        let receipt = save_dith_atomic(&dest, &candidate_proj)?;

        self.generation = next_gen;
        self.max_revision = self.max_revision.max(current_rev);
        self.index.title = proj.title.clone();
        self.index.original_path = original_path.to_string();
        self.index.clean_exit = false;
        self.index.dismissed = false;
        self.index.max_revision = self.max_revision;
        self.index.snapshots.push(RecoverySnapshotEntry {
            generation: next_gen,
            filename: fname,
            revision: current_rev,
            manual_base_revision: manual_base_rev,
            timestamp_unix: now_unix_secs(),
            hash: receipt.sha256_hint,
        });

        // Sort snapshots monotonically by (revision, generation) before pruning
        self.index
            .snapshots
            .sort_by_key(|s| (s.revision, s.generation));

        // Rotate oldest snapshots in memory, persist updated index FIRST, then delete evicted files.
        let keep = retention.max(1);
        let mut to_delete: Vec<String> = Vec::new();
        while self.index.snapshots.len() > keep {
            // Confirm at least one snapshot strictly newer than index 0 is valid on disk before evicting index 0
            let has_valid_newer = self.index.snapshots[1..]
                .iter()
                .rev()
                .any(|s| {
                    sanitize_path_segment(&s.filename)
                        .map(|n| load_project_staged(&self.root_dir.join(n)).is_ok())
                        .unwrap_or(false)
                });
            if !has_valid_newer {
                break;
            }
            let old = self.index.snapshots.remove(0);
            to_delete.push(old.filename);
        }

        self.save_index()?;
        for fname in to_delete {
            if let Some(safe_name) = sanitize_path_segment(&fname) {
                let _ = std::fs::remove_file(self.root_dir.join(safe_name));
            }
        }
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
            if let Ok(raw) = std::fs::read_to_string(&idx_path) {
                if let Ok(mut idx) = serde_json::from_str::<RecoveryIndex>(&raw) {
                    if idx.clean_exit || idx.dismissed {
                        continue;
                    }
                    // Order monotonically by (revision, generation) so newest revision is always inspected first
                    idx.snapshots.sort_by_key(|s| (s.revision, s.generation));
                    let mut corrupt_skipped = 0usize;
                    let mut recovered_from_index = false;
                    let dir_pid = p_ent.file_name().to_string_lossy().into_owned();
                    let dir_sid = s_ent.file_name().to_string_lossy().into_owned();
                    for snap in idx.snapshots.iter().rev() {
                        let Some(safe_fname) = sanitize_path_segment(&snap.filename) else {
                            corrupt_skipped += 1;
                            continue;
                        };
                        let sp = s_path.join(safe_fname);
                        if load_project_staged(&sp).is_ok() {
                            found.push(RecoverableSession {
                                project_id: dir_pid.clone(),
                                session_id: dir_sid.clone(),
                                title: idx.title.clone(),
                                original_path: idx.original_path.clone(),
                                latest_snapshot_path: sp.display().to_string(),
                                revision: snap.revision,
                                manual_base_revision: snap.manual_base_revision,
                                unsaved_revisions: snap
                                    .revision
                                    .saturating_sub(snap.manual_base_revision)
                                    .max(1),
                                timestamp_unix: snap.timestamp_unix,
                                corrupt_skipped,
                            });
                            recovered_from_index = true;
                            break;
                        } else {
                            corrupt_skipped += 1;
                        }
                    }
                    if recovered_from_index {
                        continue;
                    }
                    // Fall through to orphan .dith scan if indexed snapshots were missing/corrupt
                }
            }

            // Orphaned snapshot fallback if `recovery-index.json` itself was missing or interrupted mid-write
            let Ok(files) = std::fs::read_dir(&s_path) else {
                continue;
            };
            let mut dith_files: Vec<PathBuf> = files
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().and_then(|s| s.to_str()) == Some("dith")
                        && !p
                            .file_name()
                            .map(|n| n.to_string_lossy().starts_with('.'))
                            .unwrap_or(true)
                })
                .collect();
            if dith_files.is_empty() {
                continue;
            }
            dith_files.sort();
            let mut corrupt_skipped = 0usize;
            for sp in dith_files.iter().rev() {
                if let Ok(loaded) = load_project_staged(sp) {
                    let rev = loaded.project.revision.parse::<u64>().unwrap_or(1);
                    let pid = p_ent.file_name().to_string_lossy().into_owned();
                    let sid = s_ent.file_name().to_string_lossy().into_owned();
                    let ts = std::fs::metadata(sp)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    found.push(RecoverableSession {
                        project_id: pid,
                        session_id: sid,
                        title: loaded.project.title,
                        original_path: String::new(),
                        latest_snapshot_path: sp.display().to_string(),
                        revision: rev,
                        manual_base_revision: 0,
                        unsaved_revisions: rev.max(1),
                        timestamp_unix: ts,
                        corrupt_skipped,
                    });
                    break;
                } else {
                    corrupt_skipped += 1;
                }
            }
        }
    }
    found.sort_by(|a, b| {
        b.timestamp_unix
            .cmp(&a.timestamp_unix)
            .then_with(|| b.revision.cmp(&a.revision))
    });
    found
}

pub fn load_recovery_snapshot(snapshot_path: &Path) -> Result<LoadedProject, String> {
    load_project_staged(snapshot_path)
}

pub fn dismiss_recovery_session(state_dir: &Path, project_id: &str, session_id: &str) -> bool {
    let (Some(safe_pid), Some(safe_sid)) = (
        sanitize_path_segment(project_id),
        sanitize_path_segment(session_id),
    ) else {
        return false;
    };
    let s_dir = state_dir.join("recovery").join(&safe_pid).join(&safe_sid);
    if !s_dir.is_dir() {
        return false;
    }
    let idx_path = s_dir.join("recovery-index.json");
    let mut idx = std::fs::read_to_string(&idx_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<RecoveryIndex>(&raw).ok())
        .unwrap_or_else(|| RecoveryIndex {
            project_id: safe_pid,
            session_id: safe_sid,
            title: "Dismissed".into(),
            original_path: String::new(),
            clean_exit: false,
            dismissed: true,
            max_revision: 0,
            snapshots: Vec::new(),
        });
    idx.dismissed = true;
    if let Ok(bytes) = serde_json::to_vec_pretty(&idx) {
        return atomic_write_verified(&idx_path, &bytes).is_ok();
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

fn load_recent_projects_checked(config_dir: &Path) -> Result<Vec<RecentProjectEntry>, String> {
    let path = config_dir.join("recent.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("read recent.json: {e}")),
    };
    serde_json::from_str::<Vec<RecentProjectEntry>>(&raw)
        .map_err(|e| format!("parse recent.json: {e}"))
}

pub fn load_recent_projects(config_dir: &Path, limit: usize) -> Vec<RecentProjectEntry> {
    let Ok(mut list) = load_recent_projects_checked(config_dir) else {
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
    let mut list = load_recent_projects_checked(config_dir)?;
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
    let mut list = load_recent_projects_checked(config_dir)?;
    list.retain(|e| e.path != proj_path);
    save_recent_projects(config_dir, &list)
}

pub fn toggle_pin_recent_project(config_dir: &Path, proj_path: &str) -> Result<bool, String> {
    let mut list = load_recent_projects_checked(config_dir)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_autosave_revision_guard_and_retention_protection() {
        let dir = std::env::temp_dir().join(format!(
            "undithered_rec_unit_{}_{}",
            std::process::id(),
            SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let state_dir = dir.join("state");
        let mut proj = DithProjectFile::default();
        proj.project_id = "proj-monotonic".into();
        proj.title = "Rev5".into();

        let mut sess = RecoverySession::new(&state_dir, &proj.project_id, &proj.title, "");
        let p5 = sess.write_snapshot(&proj, 5, 1, "", 2).expect("rev 5 snapshot");
        assert!(
            p5.file_name().unwrap().to_string_lossy().contains("rev000005"),
            "Filename must carry monotonic revision metadata"
        );

        // Out-of-order older revision (rev 3 < rev 5) MUST be rejected without replacing rev 5!
        let mut stale = proj.clone();
        stale.title = "Stale Rev3".into();
        assert!(
            sess.write_snapshot(&stale, 3, 1, "", 2).is_err(),
            "REC-03: stale revision 3 must be rejected after revision 5"
        );

        // Advance to rev 8 with retention == 2, then rev 9 with retention == 1
        proj.title = "Rev8".into();
        let p8 = sess.write_snapshot(&proj, 8, 1, "", 2).expect("rev 8 snapshot");
        assert!(p5.exists() && p8.exists(), "retention=2 keeps rev 5 and rev 8");

        // Corrupt rev 8 on disk -> scan_recoverable_sessions MUST fall back to valid rev 5!
        std::fs::write(&p8, b"{ corrupt power loss").unwrap();
        let found = scan_recoverable_sessions(&state_dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].revision, 5);
        assert_eq!(found[0].corrupt_skipped, 1);

        // Writing valid rev 9 with retention == 1 leaves exactly 1 valid newest snapshot (rev 9)
        proj.title = "Rev9".into();
        let p9 = sess.write_snapshot(&proj, 9, 1, "", 1).expect("rev 9 snapshot");
        assert!(p9.exists());
        let found_after = scan_recoverable_sessions(&state_dir);
        assert_eq!(found_after.len(), 1);
        assert_eq!(found_after[0].revision, 9);
        assert_eq!(found_after[0].title, "Rev9");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
