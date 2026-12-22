# ForgeTrace

[![CI](https://github.com/juzorei/ForgeTrace/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/juzorei/ForgeTrace/actions/workflows/ci.yml)
[![License: AGPL-3.0-only](https://img.shields.io/badge/license-AGPL--3.0--only-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)

Self-hosted repository analytics for **GitHub**, **Gitea** and **Forgejo** in a single Rust binary.

GitHub exposes traffic statistics for only 14 days. ForgeTrace captures daily snapshots into SQLite and keeps stars, forks, issues, pull requests, releases, release downloads and traffic history indefinitely.

## Why ForgeTrace

- One dashboard for repositories across GitHub, Gitea and Forgejo.
- Long-term history that survives the 14-day GitHub traffic window.
- Small footprint: one binary and one SQLite file, no external queue or database.
- Automation-friendly: JSON API, SVG badges and a protected manual sync endpoint.

## Features

- Multiple instances of GitHub, Gitea and Forgejo in one config.
- Daily UTC snapshots: stars, forks, watchers, open issues, open PRs.
- GitHub traffic: views, unique views, clones, unique clones, referrers and popular paths.
- Releases and release assets with daily cumulative download snapshots.
- Server-rendered dashboard and repository pages with inline SVG charts.
- Dashboard search, filters and sorting for repositories.
- JSON API, SVG badges and repository cards.
- Scheduled sync, startup sync and manual `POST /api/sync`.

## Quick start

```bash
git clone https://github.com/juzorei/ForgeTrace.git
cd ForgeTrace

cargo build --release -p forgetrace-cli
cp forgetrace.toml.example forgetrace.toml
```

Set tokens:

```bash
export FORGETRACE_GITHUB_TOKEN="ghp_..."
export FORGETRACE_CODEBERG_TOKEN="..."
export FORGETRACE_API_TOKEN="change-me"   # optional, protects POST /api/sync
```

Run:

```bash
./target/release/forgetrace --config forgetrace.toml migrate
./target/release/forgetrace --config forgetrace.toml sync
./target/release/forgetrace --config forgetrace.toml serve
```

Open <http://127.0.0.1:8080>.

## Configuration

See [`forgetrace.toml.example`](forgetrace.toml.example).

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
```

`include_globs` and `exclude_globs` match `owner/repo`.

## HTTP API

| Method | Path | Description |
| --- | --- | --- |
| GET | `/` | Dashboard |
| GET | `/repos/{id}` | Repository page |
| GET | `/api/repos` | Filtered, sorted repository list (see parameters below) |
| GET | `/api/repos/{id}` | Details, daily history, traffic, releases |
| GET | `/api/repos/{id}/series?metric=stars&days=90` | Time series |
| GET | `/api/sync` | Recent sync runs |
| POST | `/api/sync` | Trigger sync (`X-API-Token` when configured) |
| GET | `/health` | Health check |
| GET | `/badge/{id}/stars.svg` | Stars badge |
| GET | `/badge/{id}/views.svg?days=30` | Views badge |
| GET | `/badge/{id}/downloads.svg` | Downloads badge |
| GET | `/card/{id}/card.svg` | Repository card |

Metrics: `stars`, `forks`, `open_issues`, `open_prs`, `traffic_views`, `traffic_unique_views`, `traffic_clones`, `traffic_unique_clones`.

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

Each sync run stores one row per repository per UTC day. Traffic-only history rows and counter snapshots are merged by `(repo_id, day)`.

## Provider notes

- **GitHub**: 5000 requests/hour per token; traffic requires push access; 14-day window. `open_issues_count` includes PRs, so open PRs are counted separately and subtracted.
- **Gitea / Forgejo**: no traffic API; pagination limit is 50; `license` and `licenses` shapes are normalized. Repository IDs are instance-local, so the storage key is `(instance, external_id)`.

## Limitations

- No traffic data for Gitea/Forgejo (their API does not expose it).
- No retroactive star history before the first sync.
- No saved filter presets, full-text search index, RBAC, PostgreSQL, alerts or webhooks yet.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## License

AGPL-3.0-only. See [`LICENSE`](LICENSE).
