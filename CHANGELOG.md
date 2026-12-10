# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Initial Rust workspace scaffold (`agypool-core`, `agypool-store`, `agypool-daemon`, `agypool-cli`) targeting Rust Edition 2024 with latest dependencies (`tokio 1.54`, `axum 0.8`, `rusqlite 0.44`, `clap 4.6`, `toml 1.2`, `dirs 7.0`).
- Open-source repository structure (`LICENSE`, `README.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, GitHub issue/PR templates, CI and release workflows).
- Strict `.gitignore` rules guarding local configs, OAuth tokens, account homes, databases, and runtime sockets.
- Phase 1 MVP implementation:
  - Official `antigravity` binary auto-discovery (explicit path → T3 Code `active.json` → `PATH` with cycle guard) and Linux CA bundle resolution.
  - Isolated per-account `GEMINI_HOME` + `SSH_CONNECTION` + `AGY_ACP_FORCE_FILE_STORAGE=1` setup with symlinked `~/.gemini` skills/rules/MCP config and synced `usage-home` token links.
  - SQLite WAL persistence for accounts, ACP `session_id -> account_id` affinity, quota snapshots, cooldowns, and pool-wide TOS pause windows.
  - Multi-account routing engine (`round-robin`, `weighted-round-robin`, `soonest-reset-first`, `most-remaining`, `fill-first`) with `gemini` vs `3p` model-family awareness.
  - Resident daemon (`agypool daemon`) with Unix socket IPC, bounded concurrent `antigravity usage --json` poller (`JoinSet`, concurrency 4), cached binary `--version` lookup (~1.9 ms warm), live `reload` without restart, and T3 Code native HTTP Quota Source (`GET /t3/usage-limits`, `version: 1`).
  - Transparent zero-copy ACP JSON-RPC stdio multiplexer (`agypool acp`) using `serde_json::value::RawValue` envelope peeking, deterministic `oneshot` `initialize` replay handshake, idle initial worker eviction, passive quota/TOS error observation, and CLI commands (`account add/import-t3/list/enable/disable/remove/clear-cooldown`, `clear-tos-pause`, `reload`, `service install`, `t3-env`, `status`, `refresh`, `doctor --fix`).
  - Optimized `[profile.release]` (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`).
- Real end-to-end ACP multiplexer + daemon + HTTP Quota Source integration test suite (`crates/agypool-cli/tests/acp_e2e.rs`).
- Documented `config.example.toml` and technical planning docs under `todo/`.
