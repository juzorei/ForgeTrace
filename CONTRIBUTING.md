# Contributing

Thanks for your interest in ForgeTrace.

## Guidelines

- Write code, templates, SQL, copy and UI yourself.
- Describe new features through behavior and public APIs (GitHub, Gitea, Forgejo).
- Do not add third-party vendored JavaScript libraries; keep the UI server-side with inline SVG.

## Process

1. Open an issue describing the problem or idea.
2. Submit a small PR with tests.
3. Make sure the following pass:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Style

- Rust 2021, `anyhow::Result` at boundaries, no `unwrap()` in library code.
- New providers implement `forgetrace_core::ForgeProvider`.
- Schema changes must use idempotent migrations.
- Commit messages: short imperative mood (`add gitea pagination`, `fix traffic merge`).
