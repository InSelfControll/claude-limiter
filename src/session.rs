use anyhow::Result;
use chrono::{DateTime, Local, TimeDelta};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::default_state_dir;

/// Represents a Claude Code session discovered from ~/.claude/sessions/<pid>.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeSession {
    pub pid: u32,
    pub session_id: String,
    pub cwd: PathBuf,
    pub started_at: i64,
    pub proc_start: String,
    pub version: String,
    pub kind: String,
    pub entrypoint: String,
    pub status: String,
    pub updated_at: i64,
}

impl ClaudeSession {
    pub fn from_file(path: &Path) -> Result<Option<Self>> {
        let content = fs::read_to_string(path)?;
        let raw: serde_json::Value = serde_json::from_str(&content)?;

        // Some session files might be empty or missing fields
        let pid = match raw.get("pid").and_then(|v| v.as_u64()) {
            Some(p) => p as u32,
            None => return Ok(None),
        };

        let session_id = raw
            .get("sessionId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if session_id.is_empty() {
            return Ok(None);
        }

        let cwd = raw
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));

        Ok(Some(ClaudeSession {
            pid,
            session_id,
            cwd,
            started_at: raw
                .get("startedAt")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            proc_start: raw
                .get("procStart")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            version: raw
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            kind: raw
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("interactive")
                .to_string(),
            entrypoint: raw
                .get("entrypoint")
                .and_then(|v| v.as_str())
                .unwrap_or("cli")
                .to_string(),
            status: raw
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            updated_at: raw
                .get("updatedAt")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
        }))
    }

    pub fn is_active(&self) -> bool {
        // Check if process still exists
        #[cfg(unix)]
        {
            Path::new(&format!("/proc/{}", self.pid)).exists()
        }
        #[cfg(not(unix))]
        {
            self.status == "running" || self.status == "idle"
        }
    }
}

/// Global session state tracked by claude-limiter
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionState {
    pub sessions: HashMap<String, SavedSession>,
    pub current_session_id: Option<String>,
    pub rate_limited: bool,
    pub rate_limited_at: Option<String>,
    pub resume_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSession {
    pub session_id: String,
    pub pid: u32,
    pub cwd: PathBuf,
    pub started_at: i64,
    pub status: String,
    pub rate_limited_at: Option<String>,
    pub resume_at: Option<String>,
    pub version: String,
}

impl SavedSession {
    pub fn from_claude(session: &ClaudeSession) -> Self {
        Self {
            session_id: session.session_id.clone(),
            pid: session.pid,
            cwd: session.cwd.clone(),
            started_at: session.started_at,
            status: session.status.clone(),
            rate_limited_at: None,
            resume_at: None,
            version: session.version.clone(),
        }
    }
}

pub struct SessionManager {
    sessions_dir: PathBuf,
    state_file: PathBuf,
    pub state: SessionState,
}

impl SessionManager {
    pub fn new(sessions_dir: Option<&Path>, state_dir: Option<&Path>) -> Self {
        let sdir = sessions_dir
            .map(|p| p.to_path_buf())
            .unwrap_or_else(default_sessions_dir);
        let stdir = state_dir
            .map(|p| p.to_path_buf())
            .unwrap_or_else(default_state_dir);
        fs::create_dir_all(&stdir).ok();
        let state_file = stdir.join("session_state.json");

        let mut manager = Self {
            sessions_dir: sdir,
            state_file,
            state: SessionState::default(),
        };
        manager.load().ok();
        manager
    }

    fn load(&mut self) -> Result<()> {
        if !self.state_file.exists() {
            return Ok(());
        }
        let content = fs::read_to_string(&self.state_file)?;
        self.state = serde_json::from_str(&content)?;
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        let content = serde_json::to_string_pretty(&self.state)?;
        fs::write(&self.state_file, content)?;
        Ok(())
    }

    /// Scan ~/.claude/sessions/ for active sessions
    pub fn discover_sessions(&self) -> Vec<ClaudeSession> {
        let mut sessions = Vec::new();
        if !self.sessions_dir.exists() {
            return sessions;
        }
        let entries = match fs::read_dir(&self.sessions_dir) {
            Ok(e) => e,
            Err(_) => return sessions,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                if let Ok(Some(session)) = ClaudeSession::from_file(&path) {
                    sessions.push(session);
                }
            }
        }
        sessions
    }

    pub fn find_latest_session(&self) -> Option<ClaudeSession> {
        self.discover_sessions()
            .into_iter()
            .max_by_key(|s| s.started_at)
    }

    pub fn find_session_by_id(&self, session_id: &str) -> Option<ClaudeSession> {
        self.discover_sessions()
            .into_iter()
            .find(|s| s.session_id == session_id)
    }

    pub fn mark_rate_limited(&mut self, session_id: &str, limit_hours: u64) -> Result<()> {
        let now = Local::now();
        let resume_at = now + TimeDelta::hours(limit_hours as i64);

        if let Some(saved) = self.state.sessions.get_mut(session_id) {
            saved.rate_limited_at = Some(now.to_rfc3339());
            saved.resume_at = Some(resume_at.to_rfc3339());
            saved.status = "rate_limited".to_string();
        } else if let Some(session) = self.find_session_by_id(session_id) {
            let mut saved = SavedSession::from_claude(&session);
            saved.rate_limited_at = Some(now.to_rfc3339());
            saved.resume_at = Some(resume_at.to_rfc3339());
            saved.status = "rate_limited".to_string();
            self.state.sessions.insert(session_id.to_string(), saved);
        }

        self.state.current_session_id = Some(session_id.to_string());
        self.state.rate_limited = true;
        self.state.rate_limited_at = Some(now.to_rfc3339());
        self.state.resume_at = Some(resume_at.to_rfc3339());
        self.save()?;
        Ok(())
    }

    pub fn clear_rate_limit(&mut self) -> Result<()> {
        self.state.rate_limited = false;
        self.state.rate_limited_at = None;
        self.state.resume_at = None;
        self.save()?;
        Ok(())
    }

    pub fn seconds_until_resume(&self) -> u64 {
        match &self.state.resume_at {
            Some(at) => {
                let resume_dt = match DateTime::parse_from_rfc3339(at) {
                    Ok(dt) => dt.with_timezone(&Local),
                    Err(_) => return 0,
                };
                let remaining = (resume_dt - Local::now()).num_seconds();
                remaining.max(0) as u64
            }
            None => 0,
        }
    }

    pub fn sessions_dir(&self) -> &Path {
        &self.sessions_dir
    }

    pub fn state_file(&self) -> &Path {
        &self.state_file
    }
}

fn default_sessions_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".claude")
        .join("sessions")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_session_manager_discovery() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions_dir = tmp.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();

        let session_json = serde_json::json!({
            "pid": 12345,
            "sessionId": "test-session-uuid",
            "cwd": "/home/user/project",
            "startedAt": 1777320000000i64,
            "procStart": "198909",
            "version": "2.1.0",
            "kind": "interactive",
            "entrypoint": "cli",
            "status": "running",
            "updatedAt": 1777320000000i64
        });
        fs::write(
            sessions_dir.join("12345.json"),
            serde_json::to_string(&session_json).unwrap(),
        )
        .unwrap();

        let manager = SessionManager::new(Some(&sessions_dir), Some(tmp.path()));
        let sessions = manager.discover_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "test-session-uuid");
        assert_eq!(sessions[0].pid, 12345);
    }

    #[test]
    fn test_mark_rate_limited() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions_dir = tmp.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();

        let session_json = serde_json::json!({
            "pid": 12345,
            "sessionId": "test-session-uuid",
            "cwd": "/home/user/project",
            "startedAt": 1777320000000i64,
            "procStart": "198909",
            "version": "2.1.0",
            "kind": "interactive",
            "entrypoint": "cli",
            "status": "running",
            "updatedAt": 1777320000000i64
        });
        fs::write(
            sessions_dir.join("12345.json"),
            serde_json::to_string(&session_json).unwrap(),
        )
        .unwrap();

        let mut manager = SessionManager::new(Some(&sessions_dir), Some(tmp.path()));
        manager.mark_rate_limited("test-session-uuid", 5).unwrap();

        assert!(manager.state.rate_limited);
        assert_eq!(
            manager.state.current_session_id,
            Some("test-session-uuid".to_string())
        );
        assert!(manager.state.resume_at.is_some());
        assert!(manager.seconds_until_resume() <= 5 * 3600);
        assert!(manager.seconds_until_resume() > 4 * 3600);
    }
}
