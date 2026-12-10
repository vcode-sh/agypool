# agypool

**Native ACP multi-account router and quota aggregator for Google Antigravity (`agy`).**

`agypool` lets ACP-native coding clients — such as **T3 Code**, Zed, and Neovim — seamlessly use multiple Google Antigravity accounts with automatic routing, strict session affinity, live quota polling, and per-account usage limits **without** extracting OAuth tokens, emulating tools over HTTP `/v1/*`, or turning `agy` into a raw model proxy.

> [!NOTE]
> `agypool` Phase 1 MVP (`v0.1.0-dev`) is implemented and tested end-to-end against `antigravity` 1.5.28. See [`todo/`](./todo/) for the verified technical research, architecture, and roadmap.

## Why ACP-native?

Existing multi-account wrappers translate Antigravity (`agy`) into an OpenAI/Anthropic HTTP endpoint (`/v1/chat/completions` or `/v1/responses`), forcing coding agents to run an extra harness on top, emulate tool calls, lose native Antigravity capabilities, and blur the boundary with Google Antigravity Terms of Service Section 6 (which forbids repurposing the harness as a raw model proxy for an external agent loop while explicitly permitting running the unmodified `agy` harness via ACP).

`agypool` stays strictly at the **ACP protocol boundary**:

```text
T3 Code (native Antigravity provider, Binary path = agypool's `antigravity` shim)
        │
        │  100% native ACP (JSON-RPC stdio) + `usage --json`
        ▼
    agypool (thin Rust CLI shim, ~1–2 ms startup)
        │  ◄── Unix Socket IPC ──► agypoold (daemon)
        │                            • SQLite WAL: sessionId -> accountId
        │                            • Routing: round-robin / weighted-round-robin / soonest-reset-first / most-remaining / fill-first
        │                            • Model-family aware (gemini vs 3p Claude/GPT)
        │                            • Background `agy usage --json` poller & cooldowns
        │                            • HTTP Quota Source (/t3/usage-limits) for T3 Code
        ▼
  Unmodified official `antigravity acp` processes (isolated GEMINI_HOME per account)
```

### Key Properties

- **100% native Antigravity experience in T3 Code**: native file edits, shell, `/plan`, `/goal`, subagents, prompt steering, MCP servers, skills, and multimodal attachments (images, PDFs, audio, video).
- **Zero token extraction**: authentication, token storage, and upstream requests remain exclusively inside Google's official `antigravity` CLI.
- **Session affinity**: once `session/new` selects an account, `sessionId -> accountId` is persisted in SQLite WAL so `session/resume` and `session/load` always return to the originating account (preserving prompt caches and cryptographic session state).
- **Smart multi-account routing**: supports `round-robin` (parallel threads across accounts), `weighted-round-robin`, `soonest-reset-first`, `most-remaining`, and `fill-first`, aware of Antigravity's separate `gemini` and `3p` (Claude/GPT) quota buckets.
- **Full Usage & Limits visibility in T3 Code**:
  - Exposes a T3 Code-compatible **HTTP Quota Source** (`GET /t3/usage-limits`) showing every account's 5-hour and weekly bars in **Usage → Limits**.
  - Aggregates `agypool usage --json` for T3 Code's native provider probe.
  - Prints the `ANTIGRAVITY_DATA_DIR` paths so T3 Code's **Usage** tab tracks 100% of token/cost history across all pooled accounts.
- **CLIProxyAPI ecosystem friendly**: designed to live cleanly alongside CLIProxyAPI without breaking Claude/Codex hubs, with an optional Phase 3 C ABI (`cdylib`) plugin planned.

## Project Status & Roadmap

- [x] Research T3 Code (`AntigravityDriver`, `AntigravityUsage`, `UsageLimitSources`), `antigravity` 1.5.28 CLI/ACP contract, and CLIProxyAPI v8 plugin ABI
- [x] Repository scaffold, open-source governance, and Rust workspace layout (Edition 2024)
- [x] **Phase 1 (MVP)**: `agypoold` daemon, SQLite WAL store, account isolation (`GEMINI_HOME` + `SSH_CONNECTION` + `usage-home`), zero-copy `agypool` ACP pass-through shim, concurrent `usage --json` poller, HTTP Quota Source (`/t3/usage-limits`), `doctor --fix`, Linux `systemd` service installer, and real E2E ACP tests *(pending live 2-account T3 Code verification)*
- [ ] **Phase 2 (Hardening & OSS Release)**: macOS `launchd` service template, Windows IPC & remaining release targets (`macos x64`, `windows x64`), optional mid-session handoff, setup/FAQ docs, and `v0.1.0` release
- [ ] **Phase 3 (Optional CLIProxyAPI Integration)**: native C ABI (`cdylib`) plugin sharing the `agypoold` account pool

See [`todo/04-plan.md`](./todo/04-plan.md) for the full breakdown.

## Quickstart (T3 Code)

1. Build and install `agypool`:
   ```bash
   cargo build --release
   cp target/release/agypool ~/.local/bin/agypool
   ```
2. Add your accounts (each gets an isolated `GEMINI_HOME` + `usage-home` with shared `~/.gemini` skills/MCP symlinks):
   ```bash
   # Import an existing signed-in T3 Code Antigravity profile:
   agypool account import-t3 primary

   # Sign in a second account via the official `antigravity acp --login`:
   agypool account add secondary
   ```
3. Verify and optionally install the user systemd service:
   ```bash
   agypool doctor --fix
   agypool status
   agypool service install --dry-run   # drop --dry-run to install ~/.config/systemd/user/agypoold.service
   ```
   Operational CLI helpers: `agypool reload` (live config reload without restart), `agypool account clear-cooldown <id>`, `agypool clear-tos-pause`, `agypool refresh`, `agypool sessions` (which account, model and reasoning level each recent chat used).
4. Connect T3 Code:
   - **Settings → Providers → Antigravity → Binary path**: `~/.local/share/agypool/bin/antigravity` — the shim `agypool doctor --fix` creates. T3 Code only accepts a binary named `agy` or `antigravity`, so pointing it at `~/.local/bin/agypool` fails with *"The custom Antigravity executable is missing or not executable, or it is not the agy CLI."*
   - **Settings → Providers → Antigravity → Environment variables**: add the `ANTIGRAVITY_DATA_DIR=...` line printed by `agypool t3-env` (so T3 Code's **Usage** tab counts 100% of tokens/costs across all accounts)
   - **Settings → Providers → Usage providers → Add HTTP source**: `http://127.0.0.1:8318/t3/usage-limits` (displays per-account 5-hour and weekly quota bars in **Usage → Limits**)

## Configuration

Copy [`config.example.toml`](./config.example.toml) to `~/.config/agypool/config.toml` and adjust as needed (never commit your local `config.toml` or account directories).

## Development

Requires Rust 1.90+ (Edition 2024; verified on Rust 1.100.1).

```bash
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Contributing & Security

- Please read [`CONTRIBUTING.md`](./CONTRIBUTING.md) and [`CODE_OF_CONDUCT.md`](./CODE_OF_CONDUCT.md) before opening a PR.
- Security guidelines and disclosure instructions are in [`SECURITY.md`](./SECURITY.md).

## Disclaimer

`agypool` is an independent open-source project and is not affiliated with, endorsed by, or sponsored by Google, T3 Code, or CLIProxyAPI. Users are solely responsible for complying with the terms of service applicable to their accounts.

## License

MIT — see [`LICENSE`](./LICENSE).
