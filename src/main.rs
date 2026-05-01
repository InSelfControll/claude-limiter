use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::sync::Arc;

use claude_limiter::config::Config;
use claude_limiter::detector::RateLimitDetector;
use claude_limiter::monitor::SessionMonitor;
use claude_limiter::session::SessionManager;
use claude_limiter::telegram::TelegramNotifier;

#[derive(Parser)]
#[command(name = "claude-limiter")]
#[command(about = "Automatic Claude Code session rate limit detector and resumer")]
#[command(version = "1.0.0")]
struct Cli {
    #[arg(short, long, help = "Path to configuration file")]
    config: Option<PathBuf>,

    #[arg(long, help = "Claude Code binary path")]
    claude_path: Option<PathBuf>,

    #[arg(long, help = "Claude Code sessions directory")]
    sessions_dir: Option<PathBuf>,

    #[arg(long, help = "State directory for claude-limiter")]
    state_dir: Option<PathBuf>,

    #[arg(long, help = "Enable Telegram notifications")]
    telegram: bool,

    #[arg(long, help = "Telegram-send command (e.g., \"telegram-send\" or \"ssh vps telegram-send\")")]
    telegram_cmd: Option<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    #[command(
        about = "Run claude with automatic rate-limit detection and resume",
        aliases = ["claude", "monitor", "m"]
    )]
    Run {
        #[arg(long, help = "Enable Telegram notifications")]
        telegram: bool,
        #[arg(long, help = "Telegram-send command (e.g., \"telegram-send\" or \"ssh vps telegram-send\")")]
        telegram_cmd: Option<String>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, help = "Extra arguments passed to claude")]
        args: Vec<String>,
    },
    #[command(about = "Wait for rate limit to reset, then resume the session")]
    Resume {
        #[arg(long, help = "Specific session ID to resume")]
        session_id: Option<String>,
    },
    #[command(about = "List discovered Claude Code sessions")]
    Sessions,
    #[command(about = "Show current monitor status")]
    Status,
    #[command(about = "Test rate limit detection on input text")]
    Detect {
        #[arg(help = "Text to analyze")]
        text: String,
    },
    #[command(about = "Generate a default config file")]
    InitConfig {
        #[arg(help = "Output path", default_value = "~/.claude_limiter/config.json")]
        path: PathBuf,
    },
    #[command(about = "Send a test Telegram message")]
    Telegram {
        #[arg(help = "Message to send")]
        message: String,
    },
}

fn expand_home(path: PathBuf) -> PathBuf {
    if let Some(stripped) = path.to_str().and_then(|s| s.strip_prefix("~/")) {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join(stripped)
    } else {
        path
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    let mut config = Config::load(cli.config.as_deref())?;
    if let Some(p) = cli.claude_path {
        config.claude_path = p;
    }
    if let Some(d) = cli.sessions_dir {
        config.sessions_dir = d;
    }
    if let Some(d) = cli.state_dir {
        config.state_dir = d;
    }
    if cli.telegram {
        config.telegram.enabled = true;
    }
    if let Some(cmd) = cli.telegram_cmd {
        config.telegram.command = cmd;
    }
    let config = Arc::new(config);

    match cli.command {
        Some(Commands::Run { telegram, telegram_cmd, args }) => {
            let mut config = Arc::try_unwrap(Arc::clone(&config))
                .unwrap_or_else(|arc| (*arc).clone());
            if telegram {
                config.telegram.enabled = true;
            }
            if let Some(cmd) = telegram_cmd {
                config.telegram.command = cmd;
            }
            let config = Arc::new(config);
            let mut monitor = SessionMonitor::new(Arc::clone(&config));
            monitor.run_claude(args).await?;
        }
        Some(Commands::Resume { session_id }) => {
            let mut monitor = SessionMonitor::new(Arc::clone(&config));
            monitor.wait_and_resume(session_id.as_deref()).await?;
        }
        Some(Commands::Sessions) => {
            let manager = SessionManager::new(
                Some(&config.sessions_dir),
                Some(&config.state_dir),
            );
            let sessions = manager.discover_sessions();
            if sessions.is_empty() {
                println!("No active Claude Code sessions found in {}", config.sessions_dir.display());
            } else {
                println!("Discovered {} session(s):\n", sessions.len());
                for s in sessions {
                    let active = if s.is_active() { "active" } else { "inactive" };
                    println!(
                        "  {}\n    pid: {}\n    cwd: {}\n    version: {}\n    status: {} ({}\n    started: {}\n",
                        s.session_id,
                        s.pid,
                        s.cwd.display(),
                        s.version,
                        s.status,
                        active,
                        chrono::DateTime::from_timestamp_millis(s.started_at)
                            .map(|d| d.to_rfc3339())
                            .unwrap_or_default(),
                    );
                }
            }
        }
        Some(Commands::Status) => {
            let monitor = SessionMonitor::new(Arc::clone(&config));
            let status = monitor.get_status().await;
            println!("{}", serde_json::to_string_pretty(&status)?);
        }
        Some(Commands::Detect { text }) => {
            let mut monitor = SessionMonitor::new(Arc::clone(&config));
            let event = monitor.detector.detect(&text);
            if let Some(event) = event {
                println!("Rate limit detected!");
                println!("Resume after: {}", event.resume_after);
                let seconds = RateLimitDetector::seconds_until_resume(&event);
                println!("Seconds until resume: {:.0}", seconds);
                if let Some(sid) = event.session_id {
                    println!("Session ID: {}", sid);
                }
            } else {
                println!("No rate limit detected in text");
            }
        }
        Some(Commands::InitConfig { path }) => {
            let out = expand_home(path);
            std::fs::create_dir_all(out.parent().unwrap_or(PathBuf::from(".").as_path()))?;
            config.save(&out)?;
            println!("Config written to: {}", out.display());
        }
        Some(Commands::Telegram { message }) => {
            let notifier = TelegramNotifier::new(config.telegram.clone());
            notifier.send(&message).await?;
            println!("Telegram message sent.");
        }
        None => {
            // Default behavior: run claude with no extra args
            let mut monitor = SessionMonitor::new(Arc::clone(&config));
            monitor.run_claude(vec![]).await?;
        }
    }

    Ok(())
}
