# Technical Research Notes (Verified December 2026)

All findings below were verified directly against live source code (`pingdotgg/t3code`, `router-for-me/CLIProxyAPI`, `cheaper-inference/OmniRoute`, `adeebahmad01/cliproxy-antigravity`, `longafterx/cpa-agy-relay`) and a real `antigravity` **1.5.28** Linux binary.

---

## 1. Google Antigravity Terms of Service (Section 6 — Late Nov / Dec 2026 Update)

- **Permitted**: running the **unmodified** Antigravity harness through supported interfaces:
  - Wrapping with a third-party UI via **Agent Client Protocol (ACP)** (explicitly blessed for T3 Code).
  - Calling `agy` as a tool or subagent from another harness.
  - Headless CLI (`agy -p`) and official customization mechanisms (MCP, skills, rules, hooks, plugins).
- **Prohibited**:
  - Extracting or using Antigravity OAuth credentials directly inside third-party software outside the official runtime.
  - Modifying/bypassing the runtime or *"repurposing the Antigravity harness as a raw model proxy for an external agent loop or inference backend"*.
  - Sharing, pooling, or reselling an individual subscription across multiple users.
- **Enforcement Scope**: Section 6 violations affect **Antigravity (and shared Gemini CLI) access only** with an appeal path, and have no impact on the broader Google account (Gmail, Drive, Photos, YouTube). General Google anti-fraud/anti-bot account locks (e.g., reactivating dormant alts, datacenter VPN spikes) remain independent.

---

## 2. Official `antigravity` CLI Contract (Measured on v1.5.28)

### Key Subcommands & Flags

- `antigravity --version` → prints semver (e.g. `1.5.28`). T3 Code requires `>= 1.5.1` (and `>= 1.5.22` for `usage`).
- `antigravity acp --help` → confirms ACP stdio server flags:
  - `--stdio` (default JSON-RPC stdio transport)
  - `--gemini-dir` / `--gemini_dir` (default `.gemini`)
  - `--app-data-dir` / `--app_data_dir` (default `antigravity-cli`)
  - `--process-per-session`
  - `--login` (interactive terminal/browser OAuth flow, then exits)
  - `--sandbox`, `--dangerously-skip-permissions`, `--add-dir`, `--agent`, `--log-file`
- `antigravity usage --json` → outputs quota JSON for the signed-in account.

### Critical Isolation Quirks (Verified in T3 Code `antigravityAuthSupport.ts` & `antigravityUsageLimits.ts`)

1. **OS Keyring Override Quirk**:
   - `antigravity` 1.5.x ignores `AGY_ACP_FORCE_FILE_STORAGE=1` and writes all Google logins to a **single shared OS keyring entry** unless it believes it is running over SSH.
   - T3 Code works around this by always setting:
     - `SSH_CONNECTION=127.0.0.1 0 127.0.0.1 0` (when unset)
     - `AGY_ACP_FORCE_FILE_STORAGE=1`
     - `AGY_CLI_DISABLE_AUTO_UPDATE=true`
     - `GEMINI_HOME=<isolated profile directory>`
   - Credential file path under file storage: `<GEMINI_HOME>/antigravity-acp/antigravity-oauth-token`.
2. **`usage --json` Ignores `GEMINI_HOME`**:
   - `antigravity usage --json` reads credentials from `$HOME/.gemini/antigravity-cli/antigravity-oauth-token`, ignoring `GEMINI_HOME`.
   - T3 Code creates a per-profile `usage-home/.gemini/antigravity-cli/antigravity-oauth-token` and invokes `usage --json` with `HOME=<usage-home>` + `SSH_CONNECTION` + `AGY_ACP_FORCE_FILE_STORAGE=1`.
3. **CA Bundle on Linux**:
   - Bundled Python/runtime components can fail TLS lookups on some Linux distros unless `SSL_CERT_FILE` points to the system CA bundle (e.g. `/etc/ssl/certs/ca-certificates.crt`).
4. **Shared User Config (`~/.gemini`)**:
   - Isolating `GEMINI_HOME` isolates credentials, so global user config (`AGENTS.md`, `GEMINI.md`, `config/skills.json`, `config/mcp_config.json`, plus skill directories) must be symlinked from the real `~/.gemini` into each account profile so all accounts see the same skills, rules, and MCP servers.

---

## 3. T3 Code Integration Seams (`pingdotgg/t3code`)

### A. Managed Runtime Discovery

- T3 Code stores its auto-updated managed binary metadata at:
  `~/.t3/tools/antigravity-acp/<platform-arch>/active.json`
  (e.g. `linux-x64/versions/<sha>/antigravity`).
- `agypool` should resolve the underlying `antigravity` binary in this order:
  1. Explicit `runtime.binary_path` in `config.toml`
  2. T3 Code's `active.json` (so T3 Code's built-in updater keeps `antigravity` current automatically!)
  3. `agy` or `antigravity` found on `PATH` (excluding `agypool` itself to prevent recursion).

### B. Native `antigravityUsageLimits.ts` Schema (`usage --json`)

T3 Code executes `<binaryPath> usage --json` and validates:

```json
{
  "status": "SUCCESS",
  "command": {
    "name": "usage",
    "data": {
      "groups": [
        {
          "name": "Gemini",
          "buckets": [
            {
              "id": "gemini-5h",
              "name": "5-hour",
              "window": "5h",
              "remaining_fraction": 0.85,
              "reset_time": "2026-12-10T18:00:00Z"
            },
            {
              "id": "gemini-weekly",
              "name": "Weekly",
              "window": "weekly",
              "remaining_fraction": 0.62,
              "reset_time": "2026-12-15T00:00:00Z"
            }
          ]
        }
      ]
    }
  }
}
```

- Window types mapped by T3 Code: `"5h"` → `session` (300 min), `"weekly"` → `weekly` (10080 min).
- Bucket pool prefixes (`packages/shared/src/usageLimits.ts`): `gemini-*` and `3p-*` (Claude/GPT) are metered independently!
- Note: `makeAntigravityUsageProbe` checks `fs.exists(tokenPath)` inside T3's instance profile directory before running `usage --json` for `oauth-business`, and runs `usage --json` for `oauth-personal`.

### C. Native HTTP Quota Source (`UsageLimitSources.ts`)

T3 Code natively supports `Settings → Providers → Usage providers → Add HTTP source` (`kind: "http"`):

```json
{
  "version": 1,
  "accounts": [
    {
      "id": "work",
      "label": "Antigravity · work",
      "providerInstanceId": "antigravity",
      "windows": [
        {
          "id": "gemini-5h",
          "kind": "session",
          "label": "Gemini · 5-hour",
          "usedPercent": 15,
          "resetsAt": "2026-12-10T18:00:00Z"
        },
        {
          "id": "gemini-weekly",
          "kind": "weekly",
          "label": "Gemini · Weekly",
          "usedPercent": 38,
          "resetsAt": "2026-12-15T00:00:00Z"
        }
      ]
    }
  ]
}
```

- Supports optional `Authorization: Bearer <token>` header.
- Binding `providerInstanceId: "antigravity"` attaches per-account limits to the Antigravity instance in **Usage → Limits** and Thread Details.
- T3 Code's `cliproxyApi.ts` does **not** currently read Antigravity limits from CLIProxyAPI hubs, making HTTP Quota Source the cleanest native path.

### D. Token & Cost History (`AntigravityUsage.ts`)

- T3 Code scans conversation protobuf/SQLite history from:
  1. `ANTIGRAVITY_DATA_DIR` (comma-separated list of directories in the provider instance environment!)
  2. `<stateDir>/providers/antigravity/<sha256(instanceId)>/antigravity-acp`
- Exposing all account `antigravity-acp` directories via `ANTIGRAVITY_DATA_DIR` guarantees 100% accurate token/cost/cache tracking in T3 Code's **Usage** view.

### E. T3 Code Native Fallback Limitation

- `resolveNewThreadModelSelection` (`packages/shared/src/usageLimits.ts`) only switches to `fallbackModelSelection` when starting a **new thread** and only supports one default→fallback pair (not multi-account `round-robin` or `soonest-reset-first`). Active threads never auto-switch (PR `#43439` was closed unmerged).

---

## 4. Existing Ecosystem Comparison

| Project | Transport | Tool Handling | Native T3 Antigravity? | ToS Section 6 Risk |
| :--- | :--- | :--- | :--- | :--- |
| CLIProxyAPI built-in Antigravity | Direct HTTP OAuth (`cloudcode-pa`) | HTTP `/v1/*` | No | High (OAuth extraction + active `TOS_VIOLATION` waves) |
| OmniRoute (stable) | Direct HTTP OAuth | HTTP `/v1/*` | No | High (same as above; ACP PRs `#20315`/`#22461` unmerged & still raw `/v1` proxy) |
| `adeebahmad01/cliproxy-antigravity` | Official `agy` (`print` / `acp`) | Text-emulated `tool_calls`, disables `agy` tools | No | Medium (no OAuth extraction, but raw model proxy) |
| `longafterx/cpa-agy-relay` | Official `agy acp` | Local MCP relay (`cmd/mcp-relay`) + `/v1/responses` | No | Medium (better tools than text emulation, still raw model proxy) |
| **`agypool` (this project)** | **Official `agy acp` (1:1 JSON-RPC pass-through)** | **Native `agy` tools untouched** | **Yes (100% native via `Binary path`)** | **Minimal (uses documented ACP interface without modifying runtime or proxying raw models)** |

---

## 5. CLIProxyAPI v8 Integration Surface

- CLIProxyAPI v8 exposes a stable **C ABI** (`sdk/pluginabi/types.go`: `ABIVersion = 1`, `SchemaVersion = 12`) plus a REST **Management API v8** (`/v8/management`).
- Because Rust can compile to a `cdylib` targeting the C ABI, Phase 3 can optionally ship a thin CLIProxyAPI plugin sharing `agypoold`'s account registry, quota cache, and cooldown state without ever coupling core T3 Code usage to CPA internals.
