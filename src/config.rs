use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::telegram::TelegramConfig;
use crate::usage::UsageConfig;

const DEFAULT_LIMIT_HOURS: u64 = 5;
const DEFAULT_LIMIT_SECONDS: u64 = DEFAULT_LIMIT_HOURS * 3600;
const DEFAULT_POLL_INTERVAL_SECONDS: u64 = 5;

fn default_claude_path() -> PathBuf {
    PathBuf::from("claude")
}

fn default_claude_home() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".claude")
}

fn default_sessions_dir() -> PathBuf {
    default_claude_home().join("sessions")
}

pub fn default_state_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".claude_limiter")
}

fn default_limit_hours() -> u64 {
    DEFAULT_LIMIT_HOURS
}

fn default_limit_seconds() -> u64 {
    DEFAULT_LIMIT_SECONDS
}

fn default_auto_resume() -> bool {
    true
}

fn default_poll_interval_seconds() -> u64 {
    DEFAULT_POLL_INTERVAL_SECONDS
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_limit_hours")]
    pub default_limit_hours: u64,
    #[serde(default = "default_limit_seconds")]
    pub default_limit_seconds: u64,
    #[serde(default = "default_auto_resume")]
    pub auto_resume: bool,
    #[serde(default = "default_poll_interval_seconds")]
    pub poll_interval_seconds: u64,
    #[serde(default = "default_claude_path")]
    pub claude_path: PathBuf,
    #[serde(default = "default_sessions_dir")]
    pub sessions_dir: PathBuf,
    #[serde(default = "default_state_dir")]
    pub state_dir: PathBuf,
    #[serde(default)]
    pub usage: UsageConfig,
    #[serde(default)]
    pub telegram: TelegramConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_limit_hours: DEFAULT_LIMIT_HOURS,
            default_limit_seconds: DEFAULT_LIMIT_SECONDS,
            auto_resume: true,
            poll_interval_seconds: DEFAULT_POLL_INTERVAL_SECONDS,
            claude_path: default_claude_path(),
            sessions_dir: default_sessions_dir(),
            state_dir: default_state_dir(),
            usage: UsageConfig::default(),
            telegram: TelegramConfig::default(),
        }
    }
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        match path {
            Some(p) if p.exists() => {
                let content = fs::read_to_string(p)?;
                let mut config: Config = serde_json::from_str(&content)?;
                config.default_limit_seconds = config.default_limit_hours * 3600;
                Ok(config)
            }
            _ => Ok(Config::default()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let content = serde_json::to_string_pretty(self)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, content)?;
        Ok(())
    }
}
