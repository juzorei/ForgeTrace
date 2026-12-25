# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- GitHub sync skips PR requests for repositories excluded by the sync filters.
- When GitHub issue and PR counts cannot be separated reliably, including when a `rel="next"` link leads to an empty page, only the affected repository fails and its previous snapshot stays intact.
- Scheduled and manual HTTP syncs now wait for one another within the server process.
- An automatic SQLite migration preserves repository IDs, traffic and release history when a new repository reuses a name. Renames still follow the provider ID.
- Snapshot dates now follow each repository's UTC capture time. Later traffic-only rows no longer hide current counters or change filters and 30-day deltas.

## [1.0.0] - 2026-12-23

### Added

- Multi-instance configuration for GitHub, Gitea and Forgejo, with per-instance `base_url`, token environment variables, optional owner allow-lists and repository include/exclude globs.
- Daily UTC repository snapshots for stars, forks, watchers, open issues and open pull requests.
- GitHub traffic capture: views, unique views, clones, unique clones, referrers and popular paths, including backfill of the available 14-day window.
- Release and release-asset tracking with daily cumulative download snapshots.
- SQLite persistence with WAL mode, foreign keys, idempotent schema creation and history merging by `(repo_id, day)`.
- Sync run history with per-instance status, repository counts and error summaries.
- Server-rendered dashboard with search, provider/language/stars/forks/archived filters, sorting (including 30-day star delta) and limit controls.
- Repository pages with inline SVG sparkline charts, traffic tables, referrers, paths, releases and asset downloads.
- JSON API for filtered/sorted repository lists, repository details, metric time series, sync run history and a protected manual sync endpoint (`X-API-Token` with constant-time comparison).
- SVG badges for stars, views and downloads, plus SVG repository cards.
- CLI with `serve`, `sync`, `migrate` and `version` commands, `--config` / `FORGETRACE_CONFIG` support and JSON summary output from `sync`.
- Scheduled sync with startup sync, graceful shutdown, 30-second HTTP timeouts and explicit GitHub rate-limit detection (HTTP 429, HTTP 403 with `Retry-After`, or `X-RateLimit-Remaining: 0`).
- Per-repository error isolation and graceful degradation when traffic or release fetches fail.
- 30 automated tests covering config parsing, sync engine behavior, GitHub/Gitea providers (with `wiremock`), SQLite queries, API filters, authentication and SVG endpoints.
- Docker image based on `rust:1.89-slim-bookworm` for building and `debian:bookworm-slim` for runtime, running as an unprivileged user.
- GitHub Actions CI for Linux and Windows (format, clippy, tests) plus a Rust 1.89 MSRV check, and a release workflow that builds Linux/Windows x86_64 archives with SHA-256 checksums.

[Unreleased]: https://github.com/juzorei/ForgeTrace/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/juzorei/ForgeTrace/releases/tag/v1.0.0
