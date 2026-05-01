use chrono::{DateTime, Local, TimeDelta};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Arc;

use crate::config::Config;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RateLimitEvent {
    pub timestamp: String,
    pub message: String,
    pub resume_after: String,
    pub detected_at: f64,
    pub session_id: Option<String>,
}

pub struct RateLimitDetector {
    patterns: Vec<Regex>,
    session_id_patterns: Vec<Regex>,
    context_usage_patterns: Vec<Regex>,
    time_patterns: Vec<Regex>,
    pub events: Vec<RateLimitEvent>,
    pub config: Arc<Config>,
}

impl RateLimitDetector {
    pub fn new(config: Arc<Config>) -> Self {
        // Patterns that indicate Claude Code session rate limits
        let patterns = vec![
            Regex::new(r"(?i)rate.?limit").unwrap(),
            Regex::new(r"(?i)too.?many.?requests").unwrap(),
            Regex::new(r"(?i)quota.?exceeded").unwrap(),
            Regex::new(r"(?i)throttled").unwrap(),
            Regex::new(r"(?i)session.?limit").unwrap(),
            Regex::new(r"(?i)usage.?limit").unwrap(),
            Regex::new(r"(?i)try.?again.?in").unwrap(),
            Regex::new(r"(?i)available.?after").unwrap(),
            Regex::new(r"(?i)5\s*hours").unwrap(),
            Regex::new(r"(?i)anthropic.*limit").unwrap(),
            Regex::new(r"(?i)api.*limit").unwrap(),
            Regex::new(r"(?i)context.*limit").unwrap(),
            Regex::new(r"(?i)token.*limit").unwrap(),
            Regex::new(r"(?i)current.*session.*rate").unwrap(),
        ];

        // Patterns to extract session IDs from output
        let session_id_patterns = vec![
            Regex::new(r"(?i)session\s*id[\s:]*([a-f0-9\-]+)").unwrap(),
            Regex::new(r"(?i)session[\s:]*([a-f0-9\-]{36})").unwrap(),
            Regex::new(r"(?i)current\s+session[\s:]*([a-f0-9\-]+)").unwrap(),
        ];

        // Patterns to detect context usage
        let context_usage_patterns = vec![
            Regex::new(r"(?i)context\s*usage[\s:]*(\d+)%").unwrap(),
            Regex::new(r"(?i)session\s*context[\s:]*(\d+)%").unwrap(),
            Regex::new(r"(?i)(\d+)%\s*context\s*used").unwrap(),
            Regex::new(r"(?i)context[\s:]*(\d+)/100").unwrap(),
        ];

        let time_patterns = vec![
            Regex::new(r"(\d+)\s*hours?").unwrap(),
            Regex::new(r"(\d+)\s*minutes?").unwrap(),
            Regex::new(r"(\d+)\s*seconds?").unwrap(),
            Regex::new(r"(\d+):(\d+):(\d+)").unwrap(),
            Regex::new(r"after\s+(\d+:\d+(?::\d+)?)").unwrap(),
        ];

        Self {
            patterns,
            session_id_patterns,
            context_usage_patterns,
            time_patterns,
            events: Vec::new(),
            config,
        }
    }

    pub fn detect(&mut self, text: &str) -> Option<RateLimitEvent> {
        for pattern in &self.patterns {
            if pattern.is_match(text) {
                let resume_time = self.extract_resume_time(text);
                let session_id = self.extract_session_id(text);
                let event = RateLimitEvent {
                    timestamp: Local::now().to_rfc3339(),
                    message: text.trim().to_string(),
                    resume_after: resume_time.to_rfc3339(),
                    detected_at: Self::now_secs(),
                    session_id,
                };
                self.events.push(event.clone());
                let _ = self.save_event(&event);
                return Some(event);
            }
        }
        None
    }

    pub fn extract_session_id(&self,
        text: &str) -> Option<String> {
        for pattern in &self.session_id_patterns {
            if let Some(caps) = pattern.captures(text) {
                if let Some(m) = caps.get(1) {
                    let id = m.as_str().to_string();
                    if id.len() >= 10 {
                        return Some(id);
                    }
                }
            }
        }
        None
    }

    pub fn extract_context_usage(&self,
        text: &str) -> Option<f64> {
        for pattern in &self.context_usage_patterns {
            if let Some(caps) = pattern.captures(text) {
                if let Some(m) = caps.get(1) {
                    if let Ok(val) = m.as_str().parse::<f64>() {
                        return Some(val.clamp(0.0, 100.0));
                    }
                }
            }
        }
        None
    }

    fn extract_resume_time(&self,
        text: &str) -> DateTime<Local> {
        let now = Local::now();
        let lower = text.to_lowercase();

        for pattern in &self.time_patterns {
            if let Some(caps) = pattern.captures(text) {
                if caps.len() == 4 {
                    if let (Ok(h), Ok(m), Ok(s)) = (
                        caps[1].parse::<i64>(),
                        caps[2].parse::<i64>(),
                        caps[3].parse::<i64>(),
                    ) {
                        return now
                            + TimeDelta::hours(h)
                            + TimeDelta::minutes(m)
                            + TimeDelta::seconds(s);
                    }
                } else if caps.len() >= 2 {
                    if let Ok(value) = caps[1].parse::<i64>() {
                        if lower.contains("hour") {
                            return now + TimeDelta::hours(value);
                        } else if lower.contains("minute") {
                            return now + TimeDelta::minutes(value);
                        } else if lower.contains("second") {
                            return now + TimeDelta::seconds(value);
                        }
                    }
                }
            }
        }

        now + TimeDelta::seconds(self.config.default_limit_seconds as i64)
    }

    fn save_event(&self,
        event: &RateLimitEvent) -> anyhow::Result<()> {
        let log_dir = &self.config.state_dir;
        fs::create_dir_all(log_dir)?;
        let log_file = log_dir.join("rate_limit_events.jsonl");
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_file)?;
        writeln!(file, "{}", serde_json::to_string(event)?)?;
        Ok(())
    }

    pub fn seconds_until_resume(event: &RateLimitEvent) -> f64 {
        let resume_dt = match DateTime::parse_from_rfc3339(&event.resume_after) {
            Ok(dt) => dt.with_timezone(&Local),
            Err(_) => return 0.0,
        };
        let remaining = (resume_dt - Local::now()).num_seconds() as f64;
        remaining.max(0.0)
    }

    fn now_secs() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> Arc<Config> {
        Arc::new(Config::default())
    }

    #[test]
    fn test_detects_rate_limit_in_text() {
        let mut detector = RateLimitDetector::new(test_config());
        let text = "You have reached the rate limit. Please try again in 5 hours.";
        let event = detector.detect(text);
        assert!(event.is_some());
    }

    #[test]
    fn test_detects_context_limit() {
        let mut detector = RateLimitDetector::new(test_config());
        let text = "Current session context limit reached.";
        let event = detector.detect(text);
        assert!(event.is_some());
    }

    #[test]
    fn test_extracts_session_id() {
        let detector = RateLimitDetector::new(test_config());
        let text = "Current session: bea5d4de-ce07-415f-b596-7184251e360a";
        let id = detector.extract_session_id(text);
        assert_eq!(id, Some("bea5d4de-ce07-415f-b596-7184251e360a".to_string()));
    }

    #[test]
    fn test_extracts_context_usage() {
        let detector = RateLimitDetector::new(test_config());
        let text = "Session context usage: 97%";
        let usage = detector.extract_context_usage(text);
        assert_eq!(usage, Some(97.0));
    }

    #[test]
    fn test_no_false_positives() {
        let mut detector = RateLimitDetector::new(test_config());
        let text = "This is a normal response with nothing unusual.";
        let event = detector.detect(text);
        assert!(event.is_none());
    }

    #[test]
    fn test_extracts_resume_time() {
        let mut detector = RateLimitDetector::new(test_config());
        let text = "Rate limited. Try again in 3 hours.";
        let event = detector.detect(text).unwrap();
        let resume_dt = DateTime::parse_from_rfc3339(&event.resume_after)
            .unwrap()
            .with_timezone(&Local);
        let now = Local::now();
        assert!(resume_dt > now);
        assert!(resume_dt < now + TimeDelta::hours(6));
    }

    #[test]
    fn test_seconds_until_resume() {
        let config = test_config();
        let event = RateLimitEvent {
            timestamp: Local::now().to_rfc3339(),
            message: "test".to_string(),
            resume_after: (Local::now() + TimeDelta::hours(2)).to_rfc3339(),
            detected_at: 0.0,
            session_id: None,
        };
        let secs = RateLimitDetector::seconds_until_resume(&event);
        assert!(secs > 7190.0);
        assert!(secs <= 7200.0);
    }
}
