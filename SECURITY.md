# Security Policy

## Reporting a vulnerability

Please do **not** open a public issue for security problems. Use the
repository's private **Security → Advisories → Report a vulnerability**
workflow (GitHub private vulnerability reporting) or contact the maintainer
through the repository profile.

Include:

- affected version / commit;
- reproduction steps;
- impact assessment;
- any suggested fix.

## Scope

ForgeTrace stores provider tokens only in environment variables and never
logs them. SQLite data contains repository metadata and aggregated traffic
statistics; the database file should be protected with filesystem permissions.

The HTTP API is intended for a trusted network or behind a reverse proxy.
Set `api_token_env` to protect `POST /api/sync`, and restrict access to the
dashboard if repository metadata is sensitive.
