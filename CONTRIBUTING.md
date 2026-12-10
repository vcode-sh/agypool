# Contributing to agypool

Thank you for your interest in contributing to `agypool`!

## Guiding Principles

1. **Stay strictly at the ACP boundary**: `agypool` routes sessions across unmodified official `antigravity` binaries. Do **not** add OAuth token extraction, private endpoint scraping, or raw prompt-cloaking shims.
2. **Never break native client features**: ACP JSON-RPC payloads other than session lifecycle inspection (`session/new`, `session/resume`, `session/load`) and passive error observation must pass through unmodified.
3. **Zero credential leaks**: never commit tokens, account directories, personal emails, local paths, or real `config.toml` files.
4. **English everywhere**: all code, comments, commit messages, CLI output, logs, and documentation must be written in English.

## Development Setup

1. Install the Rust toolchain via [rustup](https://rustup.rs/) (Edition 2024).
2. Run local checks:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

## Pull Request Checklist

- [ ] Code is formatted with `cargo fmt --all`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes with zero warnings
- [ ] `cargo test --workspace` passes (with unit tests for new routing, quota, or protocol logic)
- [ ] `CHANGELOG.md` updated under `[Unreleased]` for user-visible changes (short, light, plain-English ELI5 style — no internal jargon)
- [ ] Verified `git status` and `git diff` contain no secrets, tokens, emails, or personal machine paths

## Reporting Issues

Use the GitHub issue templates in `.github/ISSUE_TEMPLATE/`. Please redact any account emails, OAuth tokens, and local usernames before posting logs.
