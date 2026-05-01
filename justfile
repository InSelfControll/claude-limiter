# Claude Limiter - Just commands
# https://github.com/casey/just

# Default recipe: build a glibc-linked release binary
default:
    cargo build --release

# Run tests
test:
    cargo test

# Run clippy
lint:
    cargo clippy

# Format code
fmt:
    cargo fmt

# ---------------------------------------------------------------------------
# Build Option 1: Native glibc (default, works on this machine only)
# ---------------------------------------------------------------------------
build-native:
    cargo build --release

# ---------------------------------------------------------------------------
# Build Option 2: cargo-zigbuild (static musl, NO root/system deps required)
# Install once: cargo install cargo-zigbuild
# ---------------------------------------------------------------------------
build-zig:
    cargo zigbuild --release --target x86_64-unknown-linux-musl

build-zig-strip: build-zig
    strip target/x86_64-unknown-linux-musl/release/claude-limiter

install-zigbuild:
    cargo install cargo-zigbuild

# ---------------------------------------------------------------------------
# Build Option 3: Podman/Docker cross-build (container, NO host deps at all)
# Requires: podman or docker installed
# ---------------------------------------------------------------------------
build-podman:
    podman run --rm -it \
        -v "$PWD":/src:Z \
        -w /src \
        ghcr.io/cross-rs/x86_64-unknown-linux-musl:main \
        cargo build --release --target x86_64-unknown-linux-musl

build-docker:
    docker run --rm -it \
        -v "$PWD":/src \
        -w /src \
        ghcr.io/cross-rs/x86_64-unknown-linux-musl:main \
        cargo build --release --target x86_64-unknown-linux-musl

# ---------------------------------------------------------------------------
# Build Option 4: cross crate (container-based, uses Docker/Podman)
# Install once: cargo install cross
# ---------------------------------------------------------------------------
build-cross:
    cross build --release --target x86_64-unknown-linux-musl

install-cross:
    cargo install cross

# ---------------------------------------------------------------------------
# Build Option 5: Old glibc compatibility (target Ubuntu 20.04 / glibc 2.31)
# Uses a container with an older glibc so the binary works on older systems.
# ---------------------------------------------------------------------------
build-old-glibc:
    podman run --rm -it \
        -v "$PWD":/src:Z \
        -w /src \
        docker.io/library/ubuntu:20.04 \
        bash -c "apt-get update && apt-get install -y curl build-essential && curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && . ~/.cargo/env && cargo build --release && strip target/release/claude-limiter"

# ---------------------------------------------------------------------------
# Legacy musl (requires musl-tools system package)
# ---------------------------------------------------------------------------
build-musl:
    cargo build --release --target x86_64-unknown-linux-musl

build-musl-strip: build-musl
    strip target/x86_64-unknown-linux-musl/release/claude-limiter

install-musl-target:
    rustup target add x86_64-unknown-linux-musl

install-musl-deps-debian:
    sudo apt-get update
    sudo apt-get install -y musl-tools

install-musl-deps-arch:
    sudo pacman -S musl

# ---------------------------------------------------------------------------
# Convenience aliases for running the tool
# ---------------------------------------------------------------------------
run *ARGS:
    cargo run --release -- run {{ARGS}}

claude *ARGS:
    cargo run --release -- claude {{ARGS}}

monitor *ARGS:
    cargo run --release -- monitor {{ARGS}}

status:
    cargo run --release -- status

sessions:
    cargo run --release -- sessions

init-config:
    cargo run --release -- init-config

# ---------------------------------------------------------------------------
# Clean / inspect
# ---------------------------------------------------------------------------
clean:
    cargo clean

check-deps:
    ldd target/release/claude-limiter || true
    echo "---"
    echo "If GLIBC errors occur on other machines, use one of:"
    echo "  just build-zig        # static binary, no system deps"
    echo "  just build-podman     # container build"
    echo "  just build-cross      # cross container build"
    echo "  just build-old-glibc  # compatible with older systems"
