# syntax=docker/dockerfile:1
#
# One image, one origin: the Rust binary serves the API and the SvelteKit SPA.
# Tests are not run here. `make check` is the local and CI gate; this file only
# packages a build that already passed it.

# ---- 1. Frontend: the static SPA ----
FROM node:26-alpine AS frontend
WORKDIR /app/frontend

# The lockfile is copied alone so dependencies cache independently of source
# edits. `npm ci` is used instead of `npm install`: it installs exactly what the
# lockfile pins and fails if package.json and the lockfile disagree.
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci

COPY frontend/ ./
RUN npm run build

# ---- 2. Backend: the release binaries ----
# Pinned to the minor this workspace builds and tests with, and to the exact
# image that minor resolved to. `1-bookworm` silently rolls forward, and even a
# minor tag gets repointed for patch releases and base-image rebuilds, so the
# digest is the only reference that always resolves to the same image. Bump it
# deliberately, never implicitly.
#
# `rust-toolchain.toml` pins the exact Rust release (`1.98.1`), matching the
# base image minor below so local, CI, and container builds use the same compiler.
FROM rust:1.98-bookworm@sha256:93ce27a88655056a51dbdd8f5f2d7ddc071c7b0070fb288a37b5a285fc83971e AS backend
WORKDIR /app

# The `sqlx::query!` macros are checked against the committed `.sqlx/` cache
# instead of a live database. Without this the build would need a running
# Postgres, which the image does not have.
ENV SQLX_OFFLINE=true

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .sqlx ./.sqlx
COPY migrations ./migrations
COPY src ./src

# `--locked` fails instead of silently resolving versions the lockfile does not
# hold, so the image matches the Cargo.lock under review. BuildKit caches cargo
# registries and target artifacts across rebuilds; the binaries are copied out
# to `/out` because cache mounts are not part of the committed image layer.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/target \
    cargo build --release --locked --bin organox --bin create-user --bin migrate \
 && mkdir -p /out \
 && cp target/release/organox target/release/create-user target/release/migrate /out/

# ---- 3. Runtime ----
FROM debian:bookworm-slim AS runtime

# `ca-certificates` for outbound TLS, `curl` for the compose healthcheck. The
# process runs unprivileged: a server reachable from the LAN has no reason to be
# root inside its container.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /app --shell /usr/sbin/nologin organox

WORKDIR /app

COPY --from=backend /out/organox /usr/local/bin/organox
# Shipped for out-of-band owner password recovery. Initial setup runs in the
# browser at `/setup`; no user password ever lives in the environment.
COPY --from=backend /out/create-user /usr/local/bin/create-user
# One-shot migration step, run by compose before the server starts.
COPY --from=backend /out/migrate /usr/local/bin/migrate

# Default `APP_FRONTEND_DIR` is relative (`frontend/build`), so this path
# matches the server's default under its working directory.
COPY --from=frontend /app/frontend/build ./frontend/build

USER organox
ENV APP_BIND_ADDR=0.0.0.0:3000
EXPOSE 3000

ENTRYPOINT ["organox"]
