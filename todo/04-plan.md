# Implementation Plan & Roadmap

## Phase 0 — Repository Scaffold (Completed)

- [x] Initialize Git repository with strict `.gitignore` guarding secrets, OAuth files, local configs, DBs, and sockets
- [x] Add open-source governance files (`LICENSE`, `README.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `CHANGELOG.md`, `AGENTS.md`, `.github/` templates & CI)
- [x] Document verified research, architecture, and open questions in `todo/`
- [x] Create compiling Rust workspace skeleton (`agypool-core`, `agypool-store`, `agypool-daemon`, `agypool-cli`)

---

## Phase 1 — Core MVP (100% Native T3 Code Multi-Account)

### 1.1 Runtime & Account Isolation (`agypool-daemon` + `agypool-cli`)
- [x] Implement official `antigravity` binary resolver:
  1. `config.toml` `runtime.binary_path`
  2. T3 Code `~/.t3/tools/antigravity-acp/<platform>/active.json`
  3. `PATH` lookup (with self-binary cycle guard)
- [x] Implement Linux CA bundle auto-detection (matching `resolveAntigravityCaBundle`)
- [x] Implement `agypool account add <id>` & `agypool account import-t3 <id>`:
  - Creates `gemini-home` & `usage-home` with `0700` permissions
  - Symlinks global `~/.gemini/{AGENTS.md,GEMINI.md,skills,config/skills.json,config/mcp_config.json}`
  - Symlinks `usage-home/.gemini/antigravity-cli/antigravity-oauth-token` → `gemini-home/antigravity-acp/antigravity-oauth-token`
  - Runs interactive `antigravity acp --login` with `SSH_CONNECTION`, `AGY_ACP_FORCE_FILE_STORAGE=1`, `GEMINI_HOME`
- [x] Implement operational CLI commands: `account list/enable/disable/remove/clear-cooldown`, `status`, `refresh`, `reload` (live config reload without dropping sessions), `clear-tos-pause`
- [x] Implement `agypool t3-env` (prints exact `ANTIGRAVITY_DATA_DIR` string for T3 Code Usage history)

### 1.2 Persistence & Routing (`agypool-store` + `agypool-core`)
- [x] Implement SQLite WAL store (`accounts`, `sessions`, `quota_snapshots`, `router_state`)
- [x] Implement all 5 routing strategies (`round-robin`, `weighted-round-robin`, `soonest-reset-first`, `most-remaining`, `fill-first`) with `model_family_aware` bucket filtering
- [x] Comprehensive unit tests covering staggered resets, weighted distribution, exhausted 5h vs weekly windows, `gemini` vs `3p` family isolation, cooldown expiry, and TOS pause windows

### 1.3 Background Quota Poller & HTTP Quota Source (`agypool-daemon`)
- [x] Bounded concurrent background poller (`JoinSet`, concurrency 4) running `antigravity usage --json` per account via isolated `usage-home`
- [x] Parse exact `antigravity` 1.5.22+ `usage --json` payload into `QuotaSnapshot`
- [x] Expose loopback HTTP endpoint `GET /t3/usage-limits` matching T3 Code's `UsageLimitSources` (`version: 1`) schema with optional Bearer auth
- [x] Expose `GET /health` and `GET /status` (redacted JSON)
- [x] Implement `agypool usage --json` returning aggregated best-available limits for T3 Code's native provider probe
- [x] Cache upstream `antigravity --version` lookup in daemon (~1.9 ms warm pass-through)

### 1.4 Transparent ACP Multiplexer (`agypool-cli`)
- [x] Verify exact T3 Code ACP startup frame sequence (`initialize` -> `authenticate` -> `session/new` | `session/resume` | `session/load`) via T3 Code `AcpSessionRuntime.ts`
- [x] Implement `agypool --version` and `agypool acp --help` fast pass-through
- [x] Implement `agypool acp` zero-copy JSON-RPC multiplexer (`RawValue` envelope peeking):
  - Deterministic `oneshot` `initialize` replay handshake onto the selected/owning account's `antigravity acp` child, with idle initial worker eviction
  - Persist `sessionId -> accountId` on `session/new` response
  - Route `session/resume` / `session/load` strictly to owning account
  - Forward all remaining JSON-RPC requests/notifications/responses 1:1 untouched
  - Passively detect quota/429, auth expiry, and structured `TOS_VIOLATION` errors and report to daemon
  - Clean child teardown via `kill_on_drop(true)` on stdin EOF
- [x] Auto-start `agypool daemon` seamlessly if Unix socket is not yet listening

### 1.5 Diagnostics & Verification
- [x] Implement `agypool doctor` & `agypool doctor --fix` (checks binary resolution, `antigravity` version, account token isolation & symlink repair, daemon socket, HTTP quota endpoint)
- [x] Automated end-to-end test suite (`crates/agypool-cli/tests/acp_e2e.rs`) exercising real `agypool` binary, daemon, mock `antigravity`, round-robin, cross-account `session/resume`, `usage --json`, and `/t3/usage-limits`
- [ ] Live verification inside T3 Code desktop/web with 2 real signed-in Google AI Ultra accounts

---

## Phase 2 — Hardening & Open-Source Release

- [x] Linux `systemd` user unit generator & installer (`agypool service install`, `~/.config/systemd/user/agypoold.service`)
- [x] CI workflow (`ubuntu-latest`: fmt, clippy, unit/E2E tests, repo hygiene, MSRV 1.90) & GitHub Release workflow building Linux (`x64`, `arm64`) and macOS Apple Silicon (`arm64`) archives
- [ ] macOS `launchd` plist template in `agypool service install`
- [ ] Windows IPC support (named pipes / loopback transport) and remaining release targets (`macos x64`, `windows x64`)
- [ ] Optional mid-session failover flag (opt-in transcript handoff to a healthy account when an active session hits 100% mid-turn)
- [ ] Full English documentation: T3 Code setup guide, Zed/Neovim ACP setup guide, troubleshooting FAQ
- [ ] Cut initial `v0.1.0` tagged release after live T3 Code verification

---

## Phase 3 — Optional CLIProxyAPI Integration

- [ ] Evaluate adding `crates/agypool-cpa-plugin` (`cdylib` targeting CLIProxyAPI v8 C ABI `ABIVersion = 1`)
- [ ] Share `agypoold`'s account registry, quota cache, and cooldown state so CLIProxyAPI users get unified status/limits without duplicating logins
- [ ] Keep core `agypool` 100% standalone so CPA ABI updates never break T3 Code
