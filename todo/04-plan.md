# Implementation Plan & Roadmap

## Phase 0 — Repository Scaffold (Completed)

- [x] Initialize Git repository with strict `.gitignore` guarding secrets, OAuth files, local configs, DBs, and sockets
- [x] Add open-source governance files (`LICENSE`, `README.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `CHANGELOG.md`, `AGENTS.md`, `.github/` templates & CI)
- [x] Document verified research, architecture, and open questions in `todo/`
- [x] Create compiling Rust workspace skeleton (`agypool-core`, `agypool-store`, `agypool-daemon`, `agypool-cli`)

---

## Phase 1 — Core MVP (100% Native T3 Code Multi-Account)

### 1.1 Runtime & Account Isolation (`agypool-daemon` + `agypool-cli`)
- [ ] Implement official `antigravity` binary resolver:
  1. `config.toml` `runtime.binary_path`
  2. T3 Code `~/.t3/tools/antigravity-acp/<platform>/active.json`
  3. `PATH` lookup (with self-binary cycle guard)
- [ ] Implement Linux CA bundle auto-detection (matching `resolveAntigravityCaBundle`)
- [ ] Implement `agypool account add <id>`:
  - Creates `gemini-home` & `usage-home` with `0700` permissions
  - Symlinks global `~/.gemini/{AGENTS.md,GEMINI.md,skills,config/skills.json,config/mcp_config.json}`
  - Symlinks `usage-home/.gemini/antigravity-cli/antigravity-oauth-token` → `gemini-home/antigravity-acp/antigravity-oauth-token`
  - Runs interactive `antigravity acp --login` with `SSH_CONNECTION`, `AGY_ACP_FORCE_FILE_STORAGE=1`, `GEMINI_HOME`
- [ ] Implement `agypool account list`, `enable`, `disable`, `remove`, `status`
- [ ] Implement `agypool t3-env` (prints exact `ANTIGRAVITY_DATA_DIR` string for T3 Code Usage history)

### 1.2 Persistence & Routing (`agypool-store` + `agypool-core`)
- [ ] Implement SQLite WAL store (`accounts`, `sessions`, `quota_snapshots`, `router_state`)
- [ ] Implement all 4 routing strategies (`round-robin`, `soonest-reset-first`, `most-remaining`, `fill-first`) with `model_family_aware` bucket filtering
- [ ] Comprehensive unit tests covering staggered resets, exhausted 5h vs weekly windows, `gemini` vs `3p` family isolation, cooldown expiry, and TOS pause windows

### 1.3 Background Quota Poller & HTTP Quota Source (`agypool-daemon`)
- [ ] Background poller running `antigravity usage --json` per account via isolated `usage-home`
- [ ] Parse exact `antigravity` 1.5.22+ `usage --json` payload into `QuotaSnapshot`
- [ ] Expose loopback HTTP endpoint `GET /t3/usage-limits` matching T3 Code's `UsageLimitSources` (`version: 1`) schema with optional Bearer auth
- [ ] Expose `GET /health` and `GET /status` (redacted JSON)
- [ ] Implement `agypool usage --json` returning aggregated best-available limits for T3 Code's native provider probe

### 1.4 Transparent ACP Multiplexer (`agypool-cli`)
- [ ] Verify exact T3 Code ACP startup frame sequence (`initialize` -> `authenticate` -> `session/new` | `session/resume` | `session/load`) via live trace against `antigravity` 1.5.28
- [ ] Implement `agypool --version` and `agypool acp --help` fast pass-through
- [ ] Implement `agypool acp` JSON-RPC multiplexer:
  - Replay `initialize` transparently onto the selected/owning account's `antigravity acp` child
  - Persist `sessionId -> accountId` on `session/new` response
  - Route `session/resume` / `session/load` strictly to owning account
  - Forward all remaining JSON-RPC requests/notifications/responses 1:1
  - Passively detect quota/429, auth expiry, and structured `TOS_VIOLATION` errors and report to daemon
  - Enforce `PR_SET_PDEATHSIG(SIGTERM)` on Linux so no orphan `antigravity` processes remain
- [ ] Auto-start `agypool daemon` seamlessly if Unix socket is not yet listening

### 1.5 Diagnostics & Verification
- [ ] Implement `agypool doctor` (checks binary resolution, `antigravity` version >= 1.5.22, account token isolation, symlink integrity, daemon socket, HTTP quota endpoint, `ANTIGRAVITY_DATA_DIR` setup)
- [ ] End-to-end verification in real T3 Code with 2 Antigravity accounts:
  - Parallel threads distribute across Account 1 and Account 2
  - Existing threads resume cleanly on their originating account after T3 restart
  - `Usage → Limits` shows individual 5h/weekly bars for both accounts
  - `Usage` (Cost & Tokens) counts usage from both accounts
  - Native `/plan`, `/goal`, subagents, skills, MCP, and file attachments work identically to stock Antigravity

---

## Phase 2 — Hardening & Open-Source Release

- [ ] Systemd user unit (`agypoold.service`) and macOS `launchd` plist templates
- [ ] Optional mid-session failover flag (opt-in transcript handoff to a healthy account when an active session hits 100% mid-turn)
- [ ] Cross-platform CI & GitHub Release workflow (Linux x64/arm64, macOS arm64/x64, Windows x64)
- [ ] Full English documentation: T3 Code setup guide, Zed/Neovim ACP setup guide, troubleshooting FAQ

---

## Phase 3 — Optional CLIProxyAPI Integration

- [ ] Evaluate adding `crates/agypool-cpa-plugin` (`cdylib` targeting CLIProxyAPI v8 C ABI `ABIVersion = 1`)
- [ ] Share `agypoold`'s account registry, quota cache, and cooldown state so CLIProxyAPI users get unified status/limits without duplicating logins
- [ ] Keep core `agypool` 100% standalone so CPA ABI updates never break T3 Code
