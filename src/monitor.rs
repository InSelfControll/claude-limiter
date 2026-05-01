use anyhow::Result;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::time::{sleep, Duration, interval};

use crate::config::Config;
use crate::detector::RateLimitDetector;
use crate::session::{ClaudeSession, SessionManager};
use crate::telegram::TelegramNotifier;
use crate::usage::UsageClient;

pub struct SessionMonitor {
    pub detector: RateLimitDetector,
    pub session_manager: SessionManager,
    pub config: Arc<Config>,
    pub usage_client: UsageClient,
    pub telegram: TelegramNotifier,
    state: Arc<Mutex<MonitorState>>,
}

#[derive(Debug, Default)]
struct MonitorState {
    rate_limited: bool,
    current_session_id: Option<String>,
    current_pid: Option<u32>,
    context_usage: Option<f64>,
    usage_resets_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl SessionMonitor {
    pub fn new(config: Arc<Config>) -> Self {
        let detector = RateLimitDetector::new(Arc::clone(&config));
        let session_manager = SessionManager::new(
            Some(&config.sessions_dir),
            Some(&config.state_dir),
        );
        let usage_client = UsageClient::new(config.usage.clone());
        let telegram = TelegramNotifier::new(config.telegram.clone());
        Self {
            detector,
            session_manager,
            config,
            usage_client,
            telegram,
            state: Arc::new(Mutex::new(MonitorState::default())),
        }
    }

    /// Main entry point: wraps the `claude` CLI process, monitors stderr for rate limits,
    /// polls the Anthropic usage API for five_hour utilization, and auto-resumes after the limit resets.
    pub async fn run_claude(&mut self, claude_args: Vec<String>) -> Result<()> {
        // Pre-load the OAuth token
        if let Err(e) = self.usage_client.load_token() {
            eprintln!(
                "[claude-limiter] Warning: could not load OAuth token: {}. Usage API polling disabled.",
                e
            );
        }

        // Pre-flight: check usage BEFORE launching claude, so we don't corrupt the TUI
        if let Some(token) = &self.usage_client.token {
            let mut preflight_client = UsageClient::new(self.config.usage.clone());
            preflight_client.token = Some(token.clone());
            match preflight_client.fetch_five_hour().await {
                Ok(Some((utilization, resets_at))) => {
                    let msg = format!(
                        "[claude-limiter] five_hour utilization: {:.1}% | resets_at: {} | threshold: {:.1}%",
                        utilization, resets_at, self.config.usage.usage_threshold
                    );
                    println!("{}", msg);
                    self.telegram.send(&msg).await.ok();
                    if utilization >= self.config.usage.usage_threshold {
                        let wait_secs = UsageClient::seconds_until_reset(resets_at);
                        if wait_secs > 0 {
                            let hours = wait_secs / 3600;
                            let minutes = (wait_secs % 3600) / 60;
                            let seconds = wait_secs % 60;
                            println!(
                                "[claude-limiter] Already rate-limited. Waiting {}h {}m {}s until reset at {}...",
                                hours, minutes, seconds, resets_at
                            );
                            self.telegram
                                .notify_waiting("pre-flight", hours, minutes, seconds, &resets_at.to_rfc3339())
                                .await;
                            sleep(Duration::from_secs(wait_secs)).await;
                        }
                    }
                }
                Ok(None) => {
                    println!("[claude-limiter] Usage API: no five_hour data returned");
                }
                Err(e) => {
                    eprintln!("[claude-limiter] Usage API pre-flight check failed: {}", e);
                    self.telegram.notify_error(&e.to_string()).await;
                }
            }
        }

        loop {
            self.session_manager.clear_rate_limit().ok();
            {
                let mut st = self.state.lock().await;
                st.rate_limited = false;
                st.current_session_id = None;
                st.current_pid = None;
                st.context_usage = None;
                st.usage_resets_at = None;
            }

            let mut cmd = Command::new(&self.config.claude_path);
            cmd.stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::piped());

            for arg in &claude_args {
                cmd.arg(arg);
            }

            let mut child = cmd.spawn()?;
            let pid = child.id().unwrap_or(0);
            {
                let mut st = self.state.lock().await;
                st.current_pid = Some(pid);
            }

            // Give claude a moment to write its session file
            sleep(Duration::from_secs(2)).await;

            // Discover the session associated with this PID (silent — no println, TUI is active)
            let session = self.discover_session_for_pid(pid).await;
            if let Some(ref s) = session {
                let mut st = self.state.lock().await;
                st.current_session_id = Some(s.session_id.clone());
            }

            // --- Background Tasks ---

            // 1. stderr reader (fallback rate-limit detection) — scans silently, no TUI corruption
            let stderr = child.stderr.take().expect("stderr piped");
            let state_clone = Arc::clone(&self.state);
            let config_clone = Arc::clone(&self.config);
            let stderr_handle = tokio::spawn(async move {
                let reader = BufReader::new(stderr);
                let mut lines = reader.lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    // Do NOT print stderr lines — they corrupt the TUI.
                    // Only scan silently for rate limit / context usage patterns.
                    let mut detector = RateLimitDetector::new(Arc::clone(&config_clone));
                    if let Some(event) = detector.detect(&line) {
                        let mut st = state_clone.lock().await;
                        st.rate_limited = true;
                        if st.current_session_id.is_none() {
                            st.current_session_id = event.session_id.clone();
                        }
                    }

                    if let Some(usage) = detector.extract_context_usage(&line) {
                        let mut st = state_clone.lock().await;
                        st.context_usage = Some(usage);
                    }
                }
            });

            // 2. session poller
            let state_clone2 = Arc::clone(&self.state);
            let sessions_dir = self.config.sessions_dir.clone();
            let poll_interval = self.config.poll_interval_seconds;
            let poll_handle = tokio::spawn(async move {
                let mut ticker = interval(Duration::from_secs(poll_interval));
                loop {
                    ticker.tick().await;

                    if let Ok(entries) = tokio::fs::read_dir(&sessions_dir).await {
                        let mut entries = entries;
                        while let Ok(Some(entry)) = entries.next_entry().await {
                            let path = entry.path();
                            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                                if let Ok(content) = tokio::fs::read_to_string(&path).await {
                                    if let Ok(raw) = serde_json::from_str::<serde_json::Value>(&content) {
                                        if let Some(sid) = raw.get("sessionId").and_then(|v| v.as_str()) {
                                            let mut st = state_clone2.lock().await;
                                            if st.current_session_id.is_none() {
                                                st.current_session_id = Some(sid.to_string());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            });

            // 3. usage API poller
            let state_clone3 = Arc::clone(&self.state);
            let usage_poll_secs = self.config.usage.usage_poll_seconds;
            let mut usage_client = UsageClient::new(self.config.usage.clone());
            // Try to copy token from main client
            if self.usage_client.token.is_some() {
                usage_client.token.clone_from(&self.usage_client.token);
            }
            let usage_handle = tokio::spawn(async move {
                if usage_client.token.is_none() {
                    return;
                }
                let mut ticker = interval(Duration::from_secs(usage_poll_secs));
                // Skip first tick — pre-flight already checked usage right before this
                ticker.tick().await;
                loop {
                    ticker.tick().await;

                    match usage_client.fetch_five_hour().await {
                        Ok(Some((utilization, resets_at))) => {
                            {
                                let mut st = state_clone3.lock().await;
                                st.context_usage = Some(utilization);
                                st.usage_resets_at = Some(resets_at);
                            }

                            if utilization >= usage_client.config.usage_threshold {
                                // Silent rate-limit signal — do NOT print here (corrupts TUI).
                                // The stop/resume messages are printed outside the background task.
                                {
                                    let mut st = state_clone3.lock().await;
                                    st.rate_limited = true;
                                }
                                return;
                            }
                        }
                        Ok(None) => {}
                        Err(_) => {
                            // Silent — do not corrupt the TUI with background error messages.
                        }
                    }
                }
            });

            // Wait for either claude to exit OR the usage poller to signal rate limit
            let mut claude_exited = false;
            loop {
                tokio::select! {
                    status = child.wait() => {
                        println!("[claude-limiter] claude exited with status: {}", status?);
                        claude_exited = true;
                        break;
                    }
                    _ = sleep(Duration::from_secs(2)) => {
                        let should_stop = {
                            let st = self.state.lock().await;
                            st.rate_limited
                        };
                        if should_stop {
                            // Kill claude child so we can wait and resume
                            println!("[claude-limiter] Stopping claude to wait for rate limit reset...");
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            break;
                        }
                    }
                }
            }

            // Cancel background tasks
            stderr_handle.abort();
            poll_handle.abort();
            usage_handle.abort();

            if claude_exited {
                // Normal exit — no need to resume
                break;
            }

            // Rate limited by usage API — wait and resume
            let session_id = {
                let st = self.state.lock().await;
                st.current_session_id.clone()
            };

            let resets_at = {
                let st = self.state.lock().await;
                st.usage_resets_at
            };

            if let Some(ref sid) = session_id {
                let _ = self
                    .session_manager
                    .mark_rate_limited(sid, self.config.default_limit_hours);
            }

            let context_usage = {
                let st = self.state.lock().await;
                st.context_usage
            };

            // Telegram: rate limit detected
            if let Some(ref sid) = session_id {
                let resets_str = resets_at.map(|d| d.to_rfc3339()).unwrap_or_default();
                self.telegram
                    .notify_rate_limit(sid, context_usage.unwrap_or(0.0), &resets_str)
                    .await;
            }

            if let Some(resets) = resets_at {
                let wait_secs = UsageClient::seconds_until_reset(resets);
                if wait_secs > 0 {
                    let hours = wait_secs / 3600;
                    let minutes = (wait_secs % 3600) / 60;
                    let seconds = wait_secs % 60;
                    println!(
                        "[claude-limiter] Waiting {}h {}m {}s until rate limit resets at {}...",
                        hours, minutes, seconds, resets
                    );
                    // Telegram: waiting
                    if let Some(ref sid) = session_id {
                        self.telegram
                            .notify_waiting(sid, hours, minutes, seconds, &resets.to_rfc3339())
                            .await;
                    }
                    sleep(Duration::from_secs(wait_secs)).await;
                }
            } else {
                // Fallback to default limit if no resets_at from API
                let wait_secs = self.session_manager.seconds_until_resume();
                if wait_secs > 0 {
                    println!(
                        "[claude-limiter] Waiting {}s until rate limit resets...",
                        wait_secs
                    );
                    sleep(Duration::from_secs(wait_secs)).await;
                }
            }

            // Resume the session
            if let Some(ref sid) = session_id {
                let cwd = self
                    .session_manager
                    .find_session_by_id(sid)
                    .map(|s| s.cwd.to_string_lossy().to_string())
                    .unwrap_or_else(|| ".".to_string());
                self.resume_session(sid).await?;
                // Telegram: resumed
                self.telegram.notify_resumed(sid, &cwd).await;
            }

            // After resume, loop back to start claude again
            continue;
        }

        Ok(())
    }

    /// Resume a specific session by ID using `claude --resume <sessionId>`
    async fn resume_session(&self, session_id: &str) -> Result<()> {
        println!(
            "[claude-limiter] Resuming session {}...",
            session_id
        );

        let cwd = self
            .session_manager
            .find_session_by_id(session_id)
            .map(|s| s.cwd)
            .or_else(|| {
                self.session_manager
                    .state
                    .sessions
                    .get(session_id)
                    .map(|s| s.cwd.clone())
            })
            .unwrap_or_else(|| PathBuf::from("."));

        println!(
            "[claude-limiter] Starting claude --resume {} in {}",
            session_id,
            cwd.display()
        );

        let mut cmd = Command::new(&self.config.claude_path);
        cmd.arg("--resume")
            .arg(session_id)
            .current_dir(&cwd)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());

        let mut child = cmd.spawn()?;
        let _ = child.wait().await?;

        Ok(())
    }

    async fn discover_session_for_pid(&self, pid: u32) -> Option<ClaudeSession> {
        for _ in 0..6 {
            let sessions = self.session_manager.discover_sessions();
            for session in sessions {
                if session.pid == pid {
                    return Some(session);
                }
            }
            sleep(Duration::from_secs(1)).await;
        }
        None
    }

    /// Manual wait-and-resume
    pub async fn wait_and_resume(&mut self, session_id: Option<&str>) -> Result<()> {
        let target_id = session_id
            .map(|s| s.to_string())
            .or_else(|| self.session_manager.state.current_session_id.clone())
            .or_else(|| {
                self.session_manager
                    .find_latest_session()
                    .map(|s| s.session_id)
            });

        let sid = match target_id {
            Some(s) => s,
            None => {
                println!("[claude-limiter] No session found to resume");
                return Ok(());
            }
        };

        // Try to get resets_at from usage API if token is available
        let mut usage_client = UsageClient::new(self.config.usage.clone());
        if usage_client.load_token().is_ok() {
            if let Ok(Some((_, resets_at))) = usage_client.fetch_five_hour().await {
                let wait_secs = UsageClient::seconds_until_reset(resets_at);
                if wait_secs > 0 {
                    let hours = wait_secs / 3600;
                    let minutes = (wait_secs % 3600) / 60;
                    let seconds = wait_secs % 60;
                    println!(
                        "[claude-limiter] Waiting {}h {}m {}s until rate limit resets at {} for session {}...",
                        hours, minutes, seconds, resets_at, sid
                    );
                    sleep(Duration::from_secs(wait_secs)).await;
                }
                self.resume_session(&sid).await?;
                return Ok(());
            }
        }

        // Fallback to saved resume_at
        let wait_secs = self.session_manager.seconds_until_resume();
        if wait_secs > 0 {
            let hours = wait_secs / 3600;
            let minutes = (wait_secs % 3600) / 60;
            let seconds = wait_secs % 60;
            println!(
                "[claude-limiter] Waiting {}h {}m {}s until rate limit resets for session {}...",
                hours, minutes, seconds, sid
            );
            sleep(Duration::from_secs(wait_secs)).await;
        }

        self.resume_session(&sid).await
    }

    /// Return current monitor status as JSON
    pub async fn get_status(&self) -> serde_json::Value {
        let state = self.state.lock().await;
        let sessions = self.session_manager.discover_sessions();
        let events = &self.detector.events;

        let mut status = serde_json::json!({
            "active_sessions": sessions.len(),
            "rate_limit_events": events.len(),
            "current_session_id": state.current_session_id,
            "current_pid": state.current_pid,
            "context_usage": state.context_usage,
            "usage_resets_at": state.usage_resets_at.map(|d| d.to_rfc3339()),
            "rate_limited": state.rate_limited,
            "default_limit_hours": self.config.default_limit_hours,
            "usage_threshold": self.config.usage.usage_threshold,
        });

        if let Some(ref sid) = state.current_session_id {
            if let Some(session) = sessions.iter().find(|s| s.session_id == *sid) {
                status["session"] = serde_json::json!({
                    "pid": session.pid,
                    "cwd": session.cwd,
                    "version": session.version,
                    "status": session.status,
                });
            }
        }

        if let Some(event) = events.last() {
            let remaining = RateLimitDetector::seconds_until_resume(event);
            status["rate_limit_remaining_seconds"] = serde_json::json!(remaining);
            status["rate_limit_remaining_hours"] = serde_json::json!(remaining / 3600.0);
        }

        status
    }
}
