# Build stage (cargo-chef: dependency layer cached unless Cargo.toml/Cargo.lock change)
FROM rust:slim-bookworm AS chef

WORKDIR /app

# Install build dependencies (pkg-config needed for some crates; no openssl needed — rusqlite is bundled)
RUN apt-get update && apt-get install -y \
    pkg-config \
    && rm -rf /var/lib/apt/lists/* \
    && cargo install cargo-chef --locked

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
# Build dependencies only
RUN cargo chef cook --release --locked --recipe-path recipe.json
# Copy real source and build
COPY . .
RUN cargo build --release --locked --bin gym-tracker-bot

# Runtime stage — slim image with only what's needed to run
FROM debian:bookworm-slim

WORKDIR /app

RUN apt-get update && apt-get install -y \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Copy binary from builder
COPY --from=builder /app/target/release/gym-tracker-bot /app/gym-tracker-bot

# Persistent data directory (mount a volume here)
RUN mkdir -p /app/data

ENV DATABASE_PATH=/app/data/gym_tracker.db
ENV RUST_LOG=gym_tracker_bot=info,poise=warn,serenity=warn

CMD ["./gym-tracker-bot"]
