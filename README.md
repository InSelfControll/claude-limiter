# Claude Limiter

Automatic session rate limit detection and resumption for the Claude Code CLI (`claude`).
Written in Rust for minimal resource usage and maximum performance.

## Features

- **Anthropic Usage API Polling**: Reads your OAuth token from `~/.claude/.credentials.json` and polls `https://api.anthropic.com/api/oauth/usage` every 10 seconds
- **97% Threshold**: When `five_hour.utilization` reaches 97%, the tool automatically pauses `claude`, waits until `resets_at` (UTC), then resumes the exact session
- **Session Discovery**: Automatically discovers active Claude Code sessions by reading `~/.claude/sessions/*.json`
- **Fallback Detection**: Also monitors `claude` stderr output for rate limit messages as a secondary detection method
- **Session-Aware Resume**: Saves the exact Claude-generated `sessionId` and resumes with `claude --resume <sessionId>` after the limit resets
- **Process Wrapping**: Runs `claude` as a subprocess while preserving the interactive TUI (stdin/stdout inherited, stderr monitored)
- **Telegram Notifications**: Optional alerts sent via `telegram-send` when rate limits are hit and sessions are resumed

## Installation

### From Source (glibc — works on build machine only)

```bash
git clone https://github.com/random-projects/claude-limiter.git
cd claude-limiter
cargo build --release
```

The binary will be at `target/release/claude-limiter`.

### Install to PATH

```bash
cargo install --path .
```

### Portable / Static Binary (5 options)

If you see `GLIBC_2.39 not found` on older systems, pick one of these:

#### Option 1: `cargo-zigbuild` (recommended — zero system deps)

Zig bundles its own musl toolchain. No `musl-tools`, no Docker, no root.

```bash
# Install once
cargo install cargo-zigbuild

# Build static binary
just build-zig
# or: cargo zigbuild --release --target x86_64-unknown-linux-musl

# Output: target/x86_64-unknown-linux-musl/release/claude-limiter
```

#### Option 2: `cross` (container-based)

Uses Docker/Podman automatically. No host dependencies.

```bash
# Install once
cargo install cross

# Build static binary
just build-cross
# or: cross build --release --target x86_64-unknown-linux-musl

# Output: target/x86_64-unknown-linux-musl/release/claude-limiter
```

#### Option 3: Podman/Docker direct

No Rust tooling on host needed — builds inside a container.

```bash
just build-podman
# or manually:
podman run --rm -it \
    -v "$PWD":/src:Z -w /src \
    ghcr.io/cross-rs/x86_64-unknown-linux-musl:main \
    cargo build --release --target x86_64-unknown-linux-musl
```

#### Option 4: Old glibc compatibility

Builds inside an Ubuntu 20.04 container so the binary works on anything with glibc >= 2.31.

```bash
just build-old-glibc
```

#### Option 5: musl with system packages

Requires `musl-tools` and the musl target.

```bash
just install-musl-deps-debian
just install-musl-target
just build-musl
```

## Usage

### Wrap `claude` with monitoring

The most natural way to use it — just prefix your normal `claude` command:

```bash
# All of these do the same thing
claude-limiter
claude-limiter run
claude-limiter claude
claude-limiter monitor

# Pass any flags you normally pass to claude
claude-limiter claude --model sonnet --verbose
claude-limiter run -- --model sonnet
claude-limiter monitor -- /some/project
```

When `five_hour.utilization` hits 97%:
1. `claude-limiter` stops the running `claude` process gracefully
2. It saves the exact `sessionId` from the session file
3. It waits until the `resets_at` timestamp returned by the API (UTC time)
4. It restarts `claude` with `--resume <sessionId>` in the correct working directory

### List Active Sessions

```bash
claude-limiter sessions
```

Shows all sessions discovered from `~/.claude/sessions/`.

### Manual Resume

```bash
# Resume the last rate-limited session after waiting for the limit to reset
claude-limiter resume

# Resume a specific session by ID
claude-limiter resume --session-id 3e888799-c531-4df3-995c-3cf02ee32353
```

### Status

```bash
claude-limiter status
```

Shows the current monitor state, active sessions, API usage context, and any pending rate limits.

### Test Detection

```bash
claude-limiter detect "Current session rate limit reached. Try again in 5 hours."
```

### Telegram Notifications

Enable notifications on the command line:

```bash
claude-limiter --telegram --telegram-cmd "ssh vps telegram-send" claude --model sonnet
```

Or via config:

```json
{
    "telegram": {
        "enabled": true,
        "command": "ssh vps telegram-send"
    }
}
```

Test sending a message:

```bash
claude-limiter telegram "Hello from claude-limiter"
```

## How It Works

1. **Launch**: `claude-limiter run` spawns `claude` with inherited stdin/stdout (so the TUI works) and piped stderr
2. **API Polling**: A background task reads `~/.claude/.credentials.json`, extracts the OAuth token, and polls the Anthropic usage API every 10 seconds
3. **Threshold Check**: When `five_hour.utilization >= 97%`, the tool signals a rate limit
4. **Graceful Stop**: The `claude` child process is stopped so you don't waste API quota
5. **Wait**: The tool sleeps until the exact `resets_at` time (parsed as UTC) from the API response
6. **Resume**: Restarts `claude` using the exact `sessionId` via `claude --resume <sessionId>` in the original `cwd`

## Configuration

Create a config file at `~/.claude_limiter/config.json`:

```bash
claude-limiter init-config
```

Example `~/.claude_limiter/config.json`:

```json
{
    "default_limit_hours": 5,
    "default_limit_seconds": 18000,
    "auto_resume": true,
    "poll_interval_seconds": 5,
    "claude_path": "claude",
    "sessions_dir": "~/.claude/sessions",
    "state_dir": "~/.claude_limiter",
    "usage": {
        "credentials_path": "~/.claude/.credentials.json",
        "usage_api_url": "https://api.anthropic.com/api/oauth/usage",
        "usage_threshold": 97.0,
        "usage_poll_seconds": 10
    },
    "telegram": {
        "enabled": false,
        "command": "telegram-send"
    }
}
```

### Config Options

| Option | Default | Description |
|---|---|---|
| `usage.credentials_path` | `~/.claude/.credentials.json` | Path to Claude Code credentials file |
| `usage.usage_api_url` | `https://api.anthropic.com/api/oauth/usage` | Anthropic usage API endpoint |
| `usage.usage_threshold` | `97.0` | five_hour utilization percentage that triggers a pause |
| `usage.usage_poll_seconds` | `10` | How often to poll the usage API (seconds) |
| `poll_interval_seconds` | `5` | How often to scan `~/.claude/sessions/` for new sessions |
| `telegram.enabled` | `false` | Enable Telegram notifications |
| `telegram.command` | `telegram-send` | Command to send Telegram messages |

## State Files

The tool stores state in `~/.claude_limiter/`:

- `session_state.json` - Current session state, rate limit status, and resume schedule
- `rate_limit_events.jsonl` - Log of detected rate limit events

## Development

```bash
# Run tests
cargo test

# Build release binary (glibc, local only)
cargo build --release

# Build static binary with zig (no system deps)
just build-zig

# Build static binary in podman container
just build-podman

# Build static binary with cross
just build-cross

# Format code
cargo fmt

# Run clippy
cargo clippy
```

## License

MIT
