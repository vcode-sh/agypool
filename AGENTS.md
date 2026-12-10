# agypool — Repository Instructions for Coding Agents

## Language Policy

Write everything in English: code, identifiers, comments, CLI output, logs, docs, tests, commit messages, and PR descriptions.
Keep `CHANGELOG.md` short, light, and human-friendly (ELI5 plain English — explain what changed for users without internal code jargon).

## Architecture Invariants

1. **ACP-native pass-through**: `agypool` intercepts only session lifecycle messages (`session/new`, `session/resume`, `session/load`) and passively observes upstream error frames. Never rewrite prompts, inject cloaking text, or emulate tools over HTTP `/v1/*`.
2. **No token handling**: never read, parse, log, or replay OAuth tokens directly. Let the official `antigravity` binary manage sign-in and upstream HTTP communication inside each account's isolated `GEMINI_HOME`.
3. **T3 Code compatibility**: preserve full compatibility with T3 Code's `AntigravityDriver`, `antigravityUsageLimits` (`usage --json`), `AntigravityUsage` (`ANTIGRAVITY_DATA_DIR`), and `UsageLimitSources` (`kind: "http"`, schema `version: 1`).
4. **Open-source hygiene**: never hardcode personal machine paths, usernames, emails, API keys, or local tokens anywhere in the repository (including `todo/` and tests).

## Verification Commands

Run before committing changes:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
