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
- [x] Record each session's model, reasoning level (`thought_level`) and model family: defaults from the `session/new` result, explicit picks from `session/set_config_option` / `session/set_model` (T3 Code never names the model in `session/new`)
- [x] Route sessions with an unknown model family to any account that still has quota in at least one family

### 1.5 Diagnostics & Verification
- [x] Implement `agypool doctor` & `agypool doctor --fix` (checks binary resolution, `antigravity` version, account token isolation & symlink repair, daemon socket, HTTP quota endpoint)
- [x] Automated end-to-end test suite (`crates/agypool-cli/tests/acp_e2e.rs`) exercising real `agypool` binary, daemon, mock `antigravity`, round-robin, cross-account `session/resume`, `usage --json`, and `/t3/usage-limits`
- [x] `antigravity`-named shim (`~/.local/share/agypool/bin/antigravity`) created by `doctor --fix` / `service install`, because T3 Code only accepts a custom binary named `agy` or `antigravity`
- [x] Anchor every agypool path to the real user home (`getpwuid`, override `AGYPOOL_HOME`), because T3 Code runs its usage probe with a private `HOME`; never accept the Electron desktop IDE as the official CLI
- [x] `agypool sessions`: newest sessions with account, model family, model and reasoning level
- [ ] Live verification inside T3 Code with 2 real signed-in accounts:
  - [x] T3 Code accepts the shim; models load; new threads alternate across both accounts (`round-robin`)
  - [x] Daemon polls both accounts; `GET /t3/usage-limits` returns both; T3 Code's usage probe reaches the daemon through the shim
  - [x] Model, reasoning level and family recorded for Gemini Neon/Carbon/Hydrogen and Claude Opus/Sonnet sessions
  - [x] Follow-up message in an existing thread (`session/resume` after T3 Code restarts the runtime) returns to the owning account: 8 old Gemini and Claude threads resumed on their own account, conversation files written only there
  - [x] **Usage → Limits** shows every account's bars (labels shortened to `Primary Gemini 5h` etc. after the first live check, since T3 Code truncates labels and hides the account)
  - [x] **Usage** tab counts tokens from both accounts (`ANTIGRAVITY_DATA_DIR`)
  - [ ] Quota exhaustion on one account moves new threads to the other (observed live, not only in tests)

---

## Phase 2 — Hardening & Open-Source Release

- [x] Linux `systemd` user unit generator & installer (`agypool service install`, `~/.config/systemd/user/agypoold.service`)
- [x] CI workflow (`ubuntu-latest`: fmt, clippy, unit/E2E tests, repo hygiene, MSRV 1.90) & GitHub Release workflow building Linux (`x64`, `arm64`). macOS was removed from CI while macOS is unsupported (hosted macOS arm64 runners also never picked up jobs on this repo) archives
- [ ] macOS support. Verified on a real Mac (2026-12-10): build and all tests pass, and an account without a login does NOT fall back to the Keychain login (`AGY_ACP_FORCE_FILE_STORAGE=1` is honored at runtime). Blocker: `antigravity acp --login` ignores it on macOS and saves to the shared login Keychain, replacing T3 Code's login, so `account add` is refused on macOS. Needs a safe file-based login path, then a `launchd` plist in `service install`
- [ ] Windows IPC support (named pipes / loopback transport) and a `windows x64` release target
- [ ] Optional mid-session failover flag (opt-in transcript handoff to a healthy account when an active session hits 100% mid-turn)
- [x] Short plain-English docs: README, `docs/t3-code.md`, `docs/troubleshooting.md`, `docs/how-it-works.md`, `docs/other-clients.md`
- [x] Verify Zed live (Zed 1.31, custom agent server: new chat routed to an account, prompt answered)
- [ ] Verify Neovim live and drop its "untested" note in `docs/other-clients.md`
- [x] Cut `v0.1.0` (Linux x64 + arm64). The macOS runner never started on this private repo, so the Mac build is attached later, after a live test on a real Mac

---

## Phase 3 — Optional CLIProxyAPI Integration

- [ ] Evaluate adding `crates/agypool-cpa-plugin` (`cdylib` targeting CLIProxyAPI v8 C ABI `ABIVersion = 1`)
- [ ] Share `agypoold`'s account registry, quota cache, and cooldown state so CLIProxyAPI users get unified status/limits without duplicating logins
- [ ] Keep core `agypool` 100% standalone so CPA ABI updates never break T3 Code
