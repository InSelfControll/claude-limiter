use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

const USAGE_API_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const ANTHROPIC_BETA: &str = "oauth-2025-04-20";
const USER_AGENT: &str = "claude-code/0.2.29";
const DEFAULT_USAGE_THRESHOLD: f64 = 97.0;
const DEFAULT_USAGE_POLL_SECONDS: u64 = 900;

fn default_credentials_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".claude")
        .join(".credentials.json")
}

fn default_usage_api_url() -> String {
    USAGE_API_URL.to_string()
}

fn default_usage_threshold() -> f64 {
    DEFAULT_USAGE_THRESHOLD
}

fn default_usage_poll_seconds() -> u64 {
    DEFAULT_USAGE_POLL_SECONDS
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageConfig {
    #[serde(default = "default_credentials_path")]
    pub credentials_path: PathBuf,
    #[serde(default = "default_usage_api_url")]
    pub usage_api_url: String,
    #[serde(default = "default_usage_threshold")]
    pub usage_threshold: f64,
    #[serde(default = "default_usage_poll_seconds")]
    pub usage_poll_seconds: u64,
}

impl Default for UsageConfig {
    fn default() -> Self {
        Self {
            credentials_path: default_credentials_path(),
            usage_api_url: default_usage_api_url(),
            usage_threshold: DEFAULT_USAGE_THRESHOLD,
            usage_poll_seconds: DEFAULT_USAGE_POLL_SECONDS,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credentials {
    #[serde(rename = "claudeAiOauth")]
    pub claude_ai_oauth: ClaudeAiOauth,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeAiOauth {
    #[serde(rename = "accessToken")]
    pub access_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageResponse {
    #[serde(flatten)]
    pub windows: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageWindow {
    pub utilization: f64,
    #[serde(with = "rfc3339_utc")]
    pub resets_at: DateTime<Utc>,
}

mod rfc3339_utc {
    use chrono::{DateTime, Utc};
    use serde::{self, Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(dt: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&dt.to_rfc3339())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<DateTime<Utc>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        DateTime::parse_from_rfc3339(&s)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(serde::de::Error::custom)
    }
}

pub struct UsageClient {
    pub config: UsageConfig,
    client: reqwest::Client,
    pub token: Option<String>,
}

impl UsageClient {
    pub fn new(config: UsageConfig) -> Self {
        Self {
            config,
            client: reqwest::Client::new(),
            token: None,
        }
    }

    /// Read the OAuth token from ~/.claude/.credentials.json
    pub fn load_token(&mut self) -> Result<()> {
        let content = std::fs::read_to_string(&self.config.credentials_path)
            .with_context(|| {
                format!(
                    "Failed to read credentials from {}",
                    self.config.credentials_path.display()
                )
            })?;
        let creds: Credentials = serde_json::from_str(&content)
            .with_context(|| "Failed to parse credentials JSON")?;
        self.token = Some(creds.claude_ai_oauth.access_token);
        Ok(())
    }

    pub async fn fetch_usage(&self) -> Result<UsageResponse> {
        let token = self
            .token
            .as_ref()
            .context("OAuth token not loaded. Call load_token() first.")?;

        let resp = self
            .client
            .get(&self.config.usage_api_url)
            .header("Authorization", format!("Bearer {}", token))
            .header("anthropic-beta", ANTHROPIC_BETA)
            .header("User-Agent", USER_AGENT)
            .send()
            .await
            .with_context(|| "HTTP request to usage API failed")?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Usage API returned {}: {}", status, body);
        }

        let usage: UsageResponse = resp
            .json()
            .await
            .with_context(|| "Failed to parse usage API response")?;
        Ok(usage)
    }

    /// Fetch only the `five_hour` window. Returns (utilization, resets_at_utc).
    pub async fn fetch_five_hour(&self) -> Result<Option<(f64, DateTime<Utc>)>> {
        let usage = self.fetch_usage().await?;
        match usage.windows.get("five_hour") {
            Some(Value::Object(_)) => {
                let window: UsageWindow = serde_json::from_value(usage.windows["five_hour"].clone())
                    .context("Failed to parse five_hour window")?;
                Ok(Some((window.utilization, window.resets_at)))
            }
            _ => Ok(None),
        }
    }

    /// Check if five_hour utilization is at or above the threshold.
    /// Returns `Some(resets_at)` if threshold is reached, `None` otherwise.
    pub async fn is_threshold_reached(&self,
    ) -> Result<Option<DateTime<Utc>>> {
        match self.fetch_five_hour().await? {
            Some((utilization, resets_at)) => {
                if utilization >= self.config.usage_threshold {
                    Ok(Some(resets_at))
                } else {
                    Ok(None)
                }
            }
            None => Ok(None),
        }
    }

    /// Seconds until the `resets_at` time (UTC). Returns 0 if already passed.
    pub fn seconds_until_reset(resets_at: DateTime<Utc>) -> u64 {
        let now_utc = Utc::now();
        let remaining = (resets_at - now_utc).num_seconds();
        remaining.max(0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    #[test]
    fn test_seconds_until_reset() {
        let future = Utc::now() + TimeDelta::hours(2);
        let secs = UsageClient::seconds_until_reset(future);
        assert!(secs > 7190 && secs <= 7200);

        let past = Utc::now() - TimeDelta::hours(1);
        let secs = UsageClient::seconds_until_reset(past);
        assert_eq!(secs, 0);
    }

    #[test]
    fn test_parse_usage_response() {
        let json = r#"{
            "five_hour": {
                "utilization": 97.0,
                "resets_at": "2026-04-27T23:00:00.354474+00:00"
            },
            "seven_day": {
                "utilization": 23.0,
                "resets_at": "2026-05-03T22:00:00.213492+00:00"
            },
            "seven_day_oauth_apps": null,
            "seven_day_opus": null,
            "extra_usage": {
                "is_enabled": false,
                "monthly_limit": null,
                "used_credits": null,
                "utilization": null,
                "currency": null
            }
        }"#;
        let resp: UsageResponse = serde_json::from_str(json).unwrap();
        let window_val = resp.windows.get("five_hour").unwrap();
        let window: UsageWindow = serde_json::from_value(window_val.clone()).unwrap();
        assert_eq!(window.utilization, 97.0);
    }
}
