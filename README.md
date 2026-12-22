# ForgeTrace

Self-hosted repository analytics for **GitHub**, **Gitea** and **Forgejo** in a single Rust binary.

GitHub keeps traffic history for only 14 days. ForgeTrace stores daily snapshots in SQLite and keeps stars, forks, issues, pull requests, releases and traffic history indefinitely.

## Features

- Multiple GitHub, Gitea and Forgejo instances in one config.
- Daily UTC snapshots: stars, forks, watchers, open issues, open PRs, releases and asset downloads.
- GitHub traffic: views, clones, referrers and popular paths.
- Server-rendered dashboard, repository pages, JSON API and SVG badges/cards.
- Single binary, SQLite database, Docker support.

## Build

```bash
cargo build --release -p forgetrace-cli
cp forgetrace.toml.example forgetrace.toml
```

## Run

```bash
export FORGETRACE_GITHUB_TOKEN="..."
# optional: export FORGETRACE_API_TOKEN="..."

./target/release/forgetrace --config forgetrace.toml migrate
./target/release/forgetrace --config forgetrace.toml sync
./target/release/forgetrace --config forgetrace.toml serve
```

Open http://127.0.0.1:8080.

## Configuration

See `forgetrace.toml.example`. Each `[[instances]]` entry has `name`, `kind` (`github`, `gitea` or `forgejo`), `base_url`, `token_env` (or `token`) and optional `owners`. `include_globs` and `exclude_globs` match `owner/repo`.

## HTTP API

| Method | Path | Description |
| --- | --- | --- |
| GET | `/` | Dashboard |
| GET | `/repos/{id}` | Repository page |
| GET | `/api/repos` | Repository list |
| GET | `/api/repos/{id}` | Repository details, daily history, traffic, releases |
| GET | `/api/repos/{id}/series?metric=stars&days=90` | Time series |
| GET | `/api/sync` | Recent sync runs |
| POST | `/api/sync` | Run sync (`X-API-Token` when configured) |
| GET | `/health` | Health check |
| GET | `/badge/{id}/stars.svg` | Stars badge |
| GET | `/badge/{id}/views.svg?days=30` | Views badge |
| GET | `/badge/{id}/downloads.svg` | Downloads badge |
| GET | `/card/{id}/card.svg` | Repository card |

Supported metrics: `stars`, `forks`, `open_issues`, `open_prs`, `traffic_views`, `traffic_unique_views`, `traffic_clones`, `traffic_unique_clones`.

## Provider notes

- **GitHub**: 5000 requests/hour per token; traffic endpoints require push access; traffic window is 14 days.
- **Gitea / Forgejo**: no traffic API; pagination limit is 50; `license` and `licenses` shapes are normalized.

## Limitations

- No traffic data for Gitea/Forgejo.
- No retroactive star history before the first sync.
- No full filter UI, RBAC, PostgreSQL, alerts or webhooks.

## License

AGPL-3.0-only. See `LICENSE`.
