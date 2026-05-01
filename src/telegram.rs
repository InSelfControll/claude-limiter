use anyhow::Result;
use std::process::Stdio;
use tokio::process::Command;

const DEFAULT_TELEGRAM_COMMAND: &str = "telegram-send";
const DEFAULT_TELEGRAM_ENABLED: bool = false;

fn default_telegram_command() -> String {
    DEFAULT_TELEGRAM_COMMAND.to_string()
}

fn default_telegram_enabled() -> bool {
    DEFAULT_TELEGRAM_ENABLED
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TelegramConfig {
    #[serde(default = "default_telegram_enabled")]
    pub enabled: bool,
    #[serde(default = "default_telegram_command")]
    pub command: String,
}

impl Default for TelegramConfig {
    fn default() -> Self {
        Self {
            enabled: DEFAULT_TELEGRAM_ENABLED,
            command: DEFAULT_TELEGRAM_COMMAND.to_string(),
        }
    }
}

pub struct TelegramNotifier {
    config: TelegramConfig,
}

impl TelegramNotifier {
    pub fn new(config: TelegramConfig) -> Self {
        Self { config }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    pub async fn send(&self, message: &str) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        // Split command string for shell execution.
        // E.g. "ssh vps telegram-send" -> ["ssh", "vps", "telegram-send"]
        // E.g. "telegram-send" -> ["telegram-send"]
        let parts = shlex::split(&self.config.command)
            .unwrap_or_else(|| vec![self.config.command.clone()]);

        if parts.is_empty() {
            anyhow::bail!("telegram command is empty");
        }

        let mut cmd = Command::new(&parts[0]);
        for part in &parts[1..] {
            cmd.arg(part);
        }
        cmd.arg(message)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let output = cmd.output().await?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!(
                "telegram-send failed ({}): {}",
                output.status,
                stderr.trim()
            );
        }

        Ok(())
    }

    pub async fn notify_rate_limit(
        &self,
        session_id: &str,
        utilization: f64,
        resets_at: &str,
    ) {
        let msg = format!(
            "[claude-limiter] Rate limit detected!\nSession: {}\nfive_hour utilization: {:.1}%\nResets at: {}",
            session_id, utilization, resets_at
        );
        if let Err(e) = self.send(&msg).await {
            eprintln!("[claude-limiter] Telegram notification failed: {}", e);
        }
    }

    pub async fn notify_waiting(
        &self,
        session_id: &str,
        hours: u64,
        minutes: u64,
        seconds: u64,
        resets_at: &str,
    ) {
        let msg = format!(
            "[claude-limiter] Waiting for rate limit reset...\nSession: {}\nWait time: {}h {}m {}s\nResets at: {}",
            session_id, hours, minutes, seconds, resets_at
        );
        if let Err(e) = self.send(&msg).await {
            eprintln!("[claude-limiter] Telegram notification failed: {}", e);
        }
    }

    pub async fn notify_resumed(&self,
        session_id: &str,
        cwd: &str,
    ) {
        let msg = format!(
            "[claude-limiter] Session resumed!\nSession: {}\nCWD: {}",
            session_id, cwd
        );
        if let Err(e) = self.send(&msg).await {
            eprintln!("[claude-limiter] Telegram notification failed: {}", e);
        }
    }

    pub async fn notify_error(&self,
        error: &str,
    ) {
        let msg = format!("[claude-limiter] Error:\n{}", error);
        if let Err(e) = self.send(&msg).await {
            eprintln!("[claude-limiter] Telegram notification failed: {}", e);
        }
    }
}
