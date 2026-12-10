# Idea & Product Vision

## Problem Statement

Developers running multiple Google AI Pro / Ultra subscriptions with Google Antigravity (`agy`) inside ACP-native clients like **T3 Code** currently face an uncomfortable choice:

1. **Manual instance juggling in T3 Code**: creating separate Antigravity provider instances works natively, but T3 Code only offers a single `default -> fallback` pair for *new* threads — no `round-robin` distribution across parallel threads, no `soonest-reset-first` routing across staggered reset dates, and no unified pool view.
2. **HTTP `/v1/*` OAuth proxies (CLIProxyAPI built-in HTTP executor, OmniRoute)**: extract Google OAuth tokens and replay requests directly against `cloudcode-pa.googleapis.com`. This violates Antigravity Terms of Service Section 6 and routinely triggers `403 PERMISSION_DENIED` (`TOS_VIOLATION`) ban waves.
3. **CLI-backed HTTP `/v1/*` plugins (`cliproxy-antigravity`, `cpa-agy-relay`)**: avoid OAuth extraction by spawning `agy`, **but** force Antigravity back into `/v1/chat/completions` or `/v1/responses`. In T3 Code, that means routing through a *different* harness (Claude Code / Codex), stripping `agy`'s own tools, emulating tool calls via prompt text or MCP relays, losing native Antigravity features (`/plan`, `/goal`, native subagents, native audio/video/PDF attachments), and still colliding with the Section 6 prohibition against *"repurposing the Antigravity harness as a raw model proxy for an external agent loop or inference backend"*.

## Core Idea: Route at the ACP Boundary, Not HTTP `/v1`

Instead of translating `ACP -> HTTP /v1 -> tool emulation -> ACP`, **`agypool`** operates strictly as a **transparent ACP Multi-Account Router**:

- T3 Code keeps using its **100% native Antigravity provider**, simply pointing `Binary path` to `agypool`.
- For every **new ACP session** (`session/new`), `agypool` asks its lightweight local daemon (`agypoold`) to choose the best eligible account (`round-robin`, `weighted-round-robin`, `soonest-reset-first`, `most-remaining`, or `fill-first`, aware of Antigravity's separate `gemini` and `3p` quota pools) and spawns the **unmodified official `antigravity acp` binary** in that account's isolated `GEMINI_HOME`.
- Once created, `sessionId -> accountId` is persisted in SQLite WAL so every `session/resume` / `session/load` returns to the exact same account — preserving prompt caches, subagent affinity, and cryptographic session state.
- Every other JSON-RPC frame passes through **1:1 unmodified**.
- Per-account 5-hour and weekly quota bars appear natively in T3 Code via T3 Code's built-in **HTTP Quota Source** (`GET /t3/usage-limits`), and token/cost history across all accounts flows cleanly into T3 Code's **Usage** tab via `ANTIGRAVITY_DATA_DIR`.

## Why Open-Source?

Nothing in the open-source ecosystem currently solves multi-account Antigravity routing **natively in the ACP layer**. `agypool` works with **any** ACP client (T3 Code, Zed, Neovim, custom IDE integrations), stays strictly within the documented `agy` ACP interface, adds ~1–2 ms overhead in Rust, and can later offer an optional CLIProxyAPI C ABI plugin sharing the exact same account pool and quota engine.

## Non-Goals

- Never extract, decrypt, or replay Google OAuth tokens outside the official `antigravity` binary.
- Never implement prompt cloaking, system-prompt rewriting, or fake client fingerprints.
- Never silently mutate user prompts or tool schemas.
- Never pool one personal subscription across multiple different human users.
