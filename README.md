# ForgeTrace

[![CI](https://github.com/juzorei/ForgeTrace/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/juzorei/ForgeTrace/actions/workflows/ci.yml)
[![License: AGPL-3.0-only](https://img.shields.io/badge/license-AGPL--3.0--only-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)

Self-hosted repository analytics for **GitHub**, **Gitea** and **Forgejo** in a single Rust binary.

GitHub exposes traffic statistics for only 14 days. ForgeTrace captures daily snapshots into SQLite and keeps stars, forks, issues, pull requests, releases, release downloads and traffic history indefinitely.

## Why ForgeTrace

- One dashboard for repositories across GitHub, Gitea and Forgejo.
- Long-term history that survives the 14-day GitHub traffic window.
- Small footprint: one binary and one SQLite file, no external queue or database.
- Automation-friendly: JSON API, SVG badges and a protected manual sync endpoint.

## Features

- Multiple instances of GitHub, Gitea and Forgejo in one config, with optional owner allow-lists.
- Daily UTC snapshots: stars, forks, watchers, open issues and open pull requests.
- GitHub traffic: views, unique views, clones, unique clones, referrers and popular paths.
- Releases and release assets with daily cumulative download snapshots.
- Server-rendered dashboard and repository pages with inline SVG charts.
- Dashboard search, filters and sorting for repositories, including 30-day star deltas.
- JSON API for repository lists, repository details, time series and sync history.
- SVG badges for stars, views and downloads, plus repository cards.
- Scheduled sync, startup sync and manual `POST /api/sync`.
- Explicit GitHub rate-limit errors, per-repository error isolation and 30-second HTTP timeouts.

## Installation

### Prebuilt binaries

GitHub Releases provide archives for Linux x86_64 and Windows x86_64:

- `forgetrace-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz`
- `forgetrace-vX.Y.Z-x86_64-pc-windows-msvc.zip`
- `forgetrace-vX.Y.Z-SHA256SUMS.txt`

Download the archive for your platform from the [Releases](https://github.com/juzorei/ForgeTrace/releases) page, verify it against the checksums file, extract it, and place `forgetrace` (`forgetrace.exe` on Windows) on your `PATH`. Each archive contains the binary, `README.md`, `LICENSE`, `CHANGELOG.md` and `forgetrace.toml.example`.

### Build from source

ForgeTrace requires Rust 1.89 or newer.

```bash
git clone https://github.com/juzorei/ForgeTrace.git
cd ForgeTrace
cargo build --release --locked -p forgetrace-cli
```

The binary is written to `target/release/forgetrace` (`target\release\forgetrace.exe` on Windows).

## Quick start

```bash
cp forgetrace.toml.example forgetrace.toml
```

Edit `forgetrace.toml` to configure your instances, base URLs, owners and storage paths. Then export the tokens referenced by `token_env`:

```bash
export FORGETRACE_GITHUB_TOKEN="ghp_..."
export FORGETRACE_CODEBERG_TOKEN="..."
export FORGETRACE_API_TOKEN="change-me"   # optional, protects POST /api/sync
```

Run migrations, take an initial snapshot and start the server:

```bash
./target/release/forgetrace --config forgetrace.toml migrate
./target/release/forgetrace --config forgetrace.toml sync
./target/release/forgetrace --config forgetrace.toml serve
```

Open <http://127.0.0.1:8080>. Logging defaults to `info` and can be adjusted with `RUST_LOG`.

## CLI

```text
forgetrace [--config <path>] <command>
```

`--config` defaults to `forgetrace.toml` and can also be set with the `FORGETRACE_CONFIG` environment variable.

| Command | Description |
| --- | --- |
| `serve` | Apply migrations and run the HTTP server with the periodic sync scheduler. The first sync runs at startup; shutdown is graceful on Ctrl-C / SIGTERM. |
| `sync` | Run one sync pass for all configured instances, print a JSON summary and exit non-zero if any repository or instance failed. |
| `migrate` | Apply database migrations and exit. |
| `version` | Print the binary version. `--version` / `-V` is also supported. |

## Configuration

See [`forgetrace.toml.example`](forgetrace.toml.example) for a complete annotated example.

```toml
listen = "0.0.0.0:8080"
database = "data/forgetrace.db"
sync_interval = "1h"
api_token_env = "FORGETRACE_API_TOKEN"
include_forks = false
include_archived = false
include_globs = ["acme/*"]
exclude_globs = ["acme/legacy-*"]

[[instances]]
name = "github"
kind = "github"
base_url = "https://api.github.com"
token_env = "FORGETRACE_GITHUB_TOKEN"
owners = ["my-user", "my-org"]

[[instances]]
name = "codeberg"
kind = "forgejo"
base_url = "https://codeberg.org/api/v1"
token_env = "FORGETRACE_CODEBERG_TOKEN"
owners = ["my-org"]
```

Top-level options:

| Option | Default | Description |
| --- | --- | --- |
| `listen` | `0.0.0.0:8080` | HTTP bind address. |
| `database` | `data/forgetrace.db` | SQLite file path; parent directories are created automatically. |
| `sync_interval` | `1h` | Delay between scheduled syncs. Accepts seconds or `s`, `m`, `h`, `d` units (for example `30m`, `6h`, `1d`). |
| `api_token_env` | unset | Environment variable holding the token required by `POST /api/sync` via `X-API-Token`. |
| `include_forks` | `false` | Include forked repositories. |
| `include_archived` | `false` | Include archived repositories. |
| `include_globs` | `[]` | Only include repositories whose `owner/repo` matches one of these globs. |
| `exclude_globs` | `[]` | Exclude repositories whose `owner/repo` matches one of these globs. |

Each `[[instances]]` entry requires a unique `name`, a `kind` (`github`, `gitea` or `forgejo`), a `base_url` and either `token_env` (recommended) or an inline `token`. `owners` is optional; when it is omitted, all repositories visible to the token are listed. For Gitea/Forgejo, `base_url` may be given with or without the `/api/v1` suffix.

Configuration is validated at startup: at least one instance is required, instance names must be unique, and referenced token environment variables must be set and non-empty.

## HTTP API

| Method | Path | Description |
| --- | --- | --- |
| GET | `/` | Dashboard |
| GET | `/repos/{id}` | Repository page |
| GET | `/api/repos` | Filtered, sorted repository list (see parameters below) |
| GET | `/api/repos/{id}` | Repository details, daily history, traffic, referrers, paths and releases |
| GET | `/api/repos/{id}/series?metric=stars&days=90` | Time series (`metric` defaults to `stars`; `days` defaults to `90` and is clamped to `1..=3650`) |
| GET | `/api/sync` | Recent sync runs (up to 50) |
| POST | `/api/sync` | Trigger a sync for all instances (`X-API-Token` header required when `api_token_env` is configured) |
| GET | `/health` | Health check |
| GET | `/badge/{id}/stars.svg` | Stars badge |
| GET | `/badge/{id}/views.svg?days=30` | Views badge (`days` defaults to `30`, clamped to `1..=3650`; shows `N/A` without traffic data) |
| GET | `/badge/{id}/downloads.svg` | Total release asset downloads badge |
| GET | `/card/{id}/card.svg` | Repository card |

Available series metrics: `stars`, `forks`, `open_issues`, `open_prs`, `traffic_views`, `traffic_unique_views`, `traffic_clones`, `traffic_unique_clones`.

### Repository list parameters

`GET /api/repos` accepts optional query parameters. Invalid values return `400 Bad Request` with a JSON error body.

| Parameter | Description |
| --- | --- |
| `q` | Case-insensitive substring search in `full_name` and `description`. |
| `provider` | Filter by provider: `github`, `gitea` or `forgejo`. |
| `language` | Case-insensitive exact language match. |
| `min_stars` | Minimum current stars (`>=`). |
| `min_forks` | Minimum current forks (`>=`). |
| `archived` | Filter by archived state: `true` or `false`. |
| `sort` | Sort key: `stars` (default), `forks`, `name`, `updated` (repository `updated_at`) or `delta` (`stars_30d_delta`); `NULL` values sort last. |
| `order` | Sort direction: `asc` or `desc` (default `desc`). |
| `limit` | Maximum number of results, from `1` to `500`. |

The dashboard at `/` accepts the same filters and sorting through its search form or query string, for example `/?q=rust&min_stars=10&sort=stars&order=desc`.

## Deployment

### Docker

```bash
docker build -t forgetrace .
docker run -d --name forgetrace \
  -p 8080:8080 \
  -v "$PWD/forgetrace.toml:/etc/forgetrace/forgetrace.toml:ro" \
  -v forgetrace-data:/data \
  -e FORGETRACE_GITHUB_TOKEN="ghp_..." \
  forgetrace
```

The image is based on `debian:bookworm-slim`, runs as the unprivileged `forgetrace` user (UID 10001), exposes port 8080 and stores data in the `/data` volume. The default command is `serve --config /etc/forgetrace/forgetrace.toml`. Set `database` in your config to a path inside `/data` (for example `/data/forgetrace.db`).

For production, place ForgeTrace behind a reverse proxy that terminates TLS and restricts access to the dashboard and API, especially if repository metadata is sensitive. Set `api_token_env` to protect `POST /api/sync`.

## Architecture

```text
crates/
  forgetrace-core/    domain models, config, ForgeProvider trait, sync engine
  forgetrace-store/   SQLite schema, migrations, queries
  forgetrace-github/  GitHub API provider
  forgetrace-gitea/   Gitea / Forgejo API provider
  forgetrace-web/     Axum routes, maud UI, JSON API, SVG
  forgetrace-cli/     forgetrace binary
```

Startup, scheduled and manual HTTP syncs share one lock in each `serve` process. A new pass waits for the current one to finish across all instances. Separate `forgetrace sync` processes do not share this lock.

ForgeTrace identifies repositories by `(instance, external_id)`. A rename keeps the same local ID and history. If a repository is recreated under the same name with a different provider ID, both records remain in the list with separate histories. The dashboard and repository page show the local `#id` next to the instance name. Use the numeric `id` from `/api/repos` for details, charts and badges. Opening an older database automatically removes the unique-name constraint while preserving IDs and related records.

Each repository's snapshot uses the UTC day when its counters were fetched, even if a sync crosses midnight. Traffic and counters merge by `(repo_id, day)`. A later traffic-only row stays in the daily series without replacing the latest counter snapshot used for filters, sorting, badges and 30-day deltas. SQLite uses WAL mode, foreign keys and a 5-second busy timeout.

## Provider notes

- **GitHub**: 5000 requests/hour per token; traffic requires push access and covers a 14-day window. `open_issues_count` includes PRs, so sync counts and subtracts open PRs only for repositories that pass the fork, archive and name filters. If the total or PR list is invalid, incomplete or inconsistent, the repository sync fails before writing a snapshot. The previous counts remain unchanged. Rate-limited responses (HTTP 429, HTTP 403 with `Retry-After`, or `X-RateLimit-Remaining: 0`) produce explicit errors.
- **Gitea / Forgejo**: no traffic API; pagination limit is 50; `license` and `licenses` shapes are normalized. Repository IDs are instance-local, so the storage key is `(instance, external_id)`.

Sync failures are isolated per repository: a failing repository is recorded in the sync summary and the remaining repositories still sync. Failed traffic or release fetches for a repository are logged and degrade gracefully rather than aborting the repository snapshot.

## Limitations

- No traffic data for Gitea/Forgejo (their API does not expose it).
- No retroactive star history before the first sync.
- No automatic retry/backoff for failed provider requests; rate-limited runs fail explicitly and the next scheduled sync or manual trigger can retry.
- No saved filter presets, full-text search index, RBAC, PostgreSQL, alerts or webhooks yet.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The test suite uses `wiremock` for provider HTTP mocking, `tempfile` for temporary SQLite databases and `tower::ServiceExt` for web route tests.

## License

AGPL-3.0-only. See [`LICENSE`](LICENSE).
