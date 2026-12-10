# System Architecture

## High-Level Design

`agypool` ships as a **single Rust binary** (`agypool`) with two roles:

1. **CLI / ACP Shim (`agypool`)** — invoked directly by T3 Code (as `Binary path`) or by the user (`agypool account ...`, `agypool doctor`, `agypool daemon`). Startup latency target: **< 2 ms**.
2. **Resident Daemon (`agypool daemon` / auto-spawned background daemon)** — owns mutable state (SQLite WAL), routing decisions, quota polling, cooldowns, and the loopback HTTP Quota Source server.

```text
T3 Code / Any ACP Client
   │
   │  stdio JSON-RPC (ACP) | --version | acp --help | usage --json
   ▼
agypool (shim process, one per T3 Code invocation)
   │
   ├── Unix Domain Socket IPC ──► agypool daemon
   │                                ├── SQLite WAL (sessions, accounts, quotas, cooldowns)
   │                                ├── Routing Engine (round-robin / soonest-reset-first / most-remaining / fill-first)
   │                                ├── Quota Poller (`antigravity usage --json` per account)
   │                                └── HTTP Server (127.0.0.1:8318/t3/usage-limits)
   │
   └── Spawns unmodified `antigravity acp` (PR_SET_PDEATHSIG on Linux)
       with isolated GEMINI_HOME + SSH_CONNECTION + AGY_ACP_FORCE_FILE_STORAGE=1
       + symlinked user ~/.gemini/{AGENTS.md,GEMINI.md,skills,config/*}
```

---

## Crate Layout

- `crates/agypool-core`: Pure domain types and zero-I/O business logic (config schema, account state, quota buckets, model-family classification, routing strategies, ACP JSON-RPC frame parser/classifier, error classifiers). Easy to unit test deterministically.
- `crates/agypool-store`: SQLite WAL persistence (`rusqlite` / `sqlx`), schema migrations, atomic `session_id -> account_id` bindings, quota snapshots, cooldown persistence.
- `crates/agypool-daemon`: Tokio async daemon — Unix socket IPC server, background `antigravity usage --json` poller, account filesystem manager (isolation + symlinks + `usage-home` token sync), loopback HTTP server for T3 Code's `HTTP Quota Source` and health/status endpoints.
- `crates/agypool-cli`: Entrypoint binary — fast command dispatch (`--version`, `acp`, `usage`, `login`, `daemon`, `account`, `t3-env`, `doctor`), transparent ACP stdio proxy loop, auto-start daemon bootstrap.

*(Phase 3 optional crate: `crates/agypool-cpa-plugin` — `cdylib` implementing CLIProxyAPI v8 C ABI backed by the same `agypoold` IPC socket.)*

---

## ACP Proxy Protocol Flow (Zero-Mutation Pass-Through)

1. T3 Code launches `agypool acp [args...]`.
2. **Pre-session buffering (fast path)**:
   - Before spawning a child `antigravity acp`, `agypool` needs to know whether T3 Code is calling `session/new` or `session/resume` / `session/load`.
   - Wait: ACP clients send `initialize` (and possibly `authenticate`) *before* `session/new` or `session/resume`!
   - **Clean solution (zero latency & exact compatibility):**
     - **Option 1 (Preferred — Lazy bind on `session/new` vs `session/resume`, OR pre-warmed worker pool per account):**
       - Daemon maintains or shim answers `initialize`? **No** — never fake `initialize`, because T3 Code inspects `agentInfo.version`, `agentCapabilities._meta.antigravity`, and supported models returned by the real `antigravity acp`!
       - Instead, how does T3 Code spawn ACP processes? Let's verify in Phase 1 step 1 with a 10-line trace of T3 Code's exact ACP startup sequence:
         - If T3 Code spawns **one `agy acp` process per session** (or passes session resume immediately after `initialize`):
           - On `initialize`: forward to a healthy default account worker (or pick the routed account upfront for new sessions), **OR** hold `initialize` only if needed? Better: keep a **warm per-account `agy acp` worker** OR inspect `session/resume` / `session/load`!
           - **Crucial insight**: if `agypool` spawns a worker for Account A during `initialize`, and the very next message is `session/resume(id=X)` where `X` belongs to Account B, **a multiplexer inside `agypool` (or daemon) can transparently route JSON-RPC frames to Account B's `agy acp` worker** (which has already completed `initialize` with the exact same `initialize` params replayed!) and forward the response back to T3 Code on stdout!
           - That means:
             - `initialize` succeeds immediately with real `antigravity` capabilities.
             - `session/new` routes to the account chosen by the routing engine (e.g. `round-robin` / `soonest-reset-first`), spawns/reuses that account's `agy acp`, and records `sessionId -> accountId` in SQLite.
             - `session/resume` / `session/load` looks up `sessionId -> accountId` in SQLite, ensures that account's `agy acp` worker is initialized (replaying the exact client `initialize` request once), and forwards `session/resume` to the **exact owning account**!
             - Subsequent `session/prompt`, `session/cancel`, tool permission callbacks, and server notifications route by `sessionId` 1:1 without touching a single byte of payload!
3. **Passive Error Observation**:
   - Inspect incoming stderr / JSON-RPC error objects without modifying them:
     - Quota exhaustion / 429 → trigger immediate `usage --json` refresh for that account and update cooldown in daemon.
     - Structured `TOS_VIOLATION` → mark account `disabled`, record appeal URL if present, optionally arm pool-wide `tos_pause_window`.
     - Auth expired / verification challenge → mark account `needs_reauth` so new sessions skip it until resolved.
4. **Process Lifetime Safety**:
   - On Linux: set `PR_SET_PDEATHSIG(SIGTERM)` on every spawned `antigravity acp` child so crashes or T3 Code shutdowns never leak orphan runtimes.

---

## Account Filesystem Layout (Zero Keyring Collisions)

```text
~/.local/share/agypool/
├── agypoold.sock                       # 0600 Unix socket
├── state.sqlite                        # 0600 SQLite WAL (sessions, accounts, quotas, cooldowns)
└── accounts/
    ├── primary/
    │   ├── gemini-home/                # Passed as GEMINI_HOME to `antigravity acp`
    │   │   ├── AGENTS.md -> ~/.gemini/AGENTS.md
    │   │   ├── GEMINI.md -> ~/.gemini/GEMINI.md
    │   │   ├── skills -> ~/.gemini/skills
    │   │   ├── config/
    │   │   │   ├── skills.json -> ~/.gemini/config/skills.json
    │   │   │   └── mcp_config.json -> ~/.gemini/config/mcp_config.json
    │   │   └── antigravity-acp/
    │   │       ├── antigravity-oauth-token   # Isolated file token (via SSH_CONNECTION + AGY_ACP_FORCE_FILE_STORAGE=1)
    │   │       └── ... (conversations/history scanned by T3 via ANTIGRAVITY_DATA_DIR)
    │   └── usage-home/                 # Passed as HOME to `antigravity usage --json`
    │       └── .gemini/antigravity-cli/
    │           └── antigravity-oauth-token -> ../../../gemini-home/antigravity-acp/antigravity-oauth-token
    └── secondary/
        └── ...
```

Notice the symlink from `usage-home/.gemini/antigravity-cli/antigravity-oauth-token` directly to `gemini-home/antigravity-acp/antigravity-oauth-token`! Token refreshes performed by `antigravity acp` are immediately visible to `antigravity usage --json` with zero stale-copy drift!

---

## Routing Engine Rules

Eligible accounts for a request targeting model family `F` (`gemini` | `3p` | `unknown`):

1. Account is `enabled == true` and `status == active` (not `disabled`, not `tos_violated`, not `needs_reauth`).
2. Pool-wide `tos_pause_until` is not active.
3. Account is not in transient cooldown (`cooldown_until <= now`).
4. For family `F` (when `model_family_aware = true`), neither the `5h` nor `weekly` quota bucket for `F` is exhausted (`used_percent < 100` or `resets_at <= now`).

Selection among eligible accounts:
- **`round-robin`**: monotonic cursor persisted in daemon, advancing per `session/new` across eligible accounts (ideal for parallel threads & staggered resets).
- **`soonest-reset-first`**: smallest non-null `resets_at` among eligible accounts (burns expiring quota first, inspired by Theo's hub guide; ties broken by round-robin).
- **`most-remaining`**: highest `min(remaining_5h, remaining_weekly)` for family `F`.
- **`fill-first`**: lowest `priority` number (highest priority) first until exhausted.

---

## Data Persistence (SQLite WAL Schema)

- `accounts`: `id`, `label`, `enabled`, `status` (`active`|`needs_reauth`|`tos_disabled`), `priority`, `weight`, `cooldown_until`, `last_error`, `created_at`, `updated_at`
- `sessions`: `session_id` (PK), `account_id` (FK), `model_family`, `created_at`, `last_used_at`
- `quota_snapshots`: `account_id`, `bucket_id`, `group_name`, `family`, `window_kind`, `used_percent`, `remaining_fraction`, `resets_at`, `checked_at`
- `router_state`: `key` (PK), `value` (e.g., `rr_cursor`, `tos_pause_until`)
