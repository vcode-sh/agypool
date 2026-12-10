# agypool

**Use several Google Antigravity accounts as one, inside T3 Code (and other ACP apps).**

You have more than one Antigravity account. Your coding app only knows how to use one. `agypool` sits in between: every new chat goes to one of your accounts, every old chat goes back to the account it started on, and you can see every account's limits in one place.

Your logins stay on your machine and are only ever used by Google's own, unmodified `antigravity` program. Each account gets its own folder; `agypool` never sends tokens anywhere or calls Google itself. It only decides *which* account gets each chat.

> [!NOTE]
> Early but working: tested live in T3 Code with two accounts (new chats, resumed chats, Gemini and Claude models, limits and usage). Linux is supported today. macOS builds but hasn't been tested live yet and has no background-service installer. No release binaries yet, so you build it yourself (one command).

## How it works (30 seconds)

```text
T3 Code  ──►  agypool  ──►  account "primary"   (official antigravity)
                   │  └──►  account "secondary" (official antigravity)
                   └── agypoold (small background helper):
                       remembers which chat lives where, checks limits every minute
```

- **New chat** → the next account in line (by default they take turns).
- **Old chat** → always the same account, so history and context stay intact.
- **An account hits its limit** → new chats skip it until it resets.

More detail: [How it works](./docs/how-it-works.md).

## Quick start

You need [Rust](https://rustup.rs) 1.90 or newer.

```bash
# 1. Build and install
cargo build --release
cp target/release/agypool ~/.local/bin/agypool

# 2. Add accounts
agypool account import-t3 primary          # reuse the account already signed in to T3 Code
agypool account add secondary              # sign in another Google account (opens a link)

# 3. Check everything and start the background helper
agypool doctor --fix
agypool service install                    # Linux: starts automatically from now on
agypool status
```

Then connect T3 Code. It takes three settings: [T3 Code setup](./docs/t3-code.md).

## Everyday commands

| Command | What it does |
|---|---|
| `agypool status` | Accounts, their limits, and any problems |
| `agypool sessions` | Recent chats: which account, model and reasoning level |
| `agypool refresh` | Re-check limits right now |
| `agypool doctor --fix` | Find and fix setup problems |
| `agypool account list` / `enable` / `disable` / `remove` | Manage accounts |
| `agypool account clear-cooldown <id>` | Let a paused account take chats again |
| `agypool reload` | Apply `config.toml` changes without restarting |

Something wrong? See [Troubleshooting](./docs/troubleshooting.md).

## Other apps

Any app that speaks ACP (Agent Client Protocol) can run `agypool acp` instead of `antigravity acp`. See [Other ACP apps](./docs/other-clients.md).

## Settings

Defaults work for most people. To change the routing strategy, polling interval or ports, copy [`config.example.toml`](./config.example.toml) to `~/.config/agypool/config.toml`. Every option is explained inside.

## Why not just a proxy?

Many multi-account tools turn Antigravity into a plain "chat completions" API. That loses Antigravity's own tools (file edits, shell, plans, subagents, MCP, skills), and Google's terms forbid using the harness as a raw model proxy. `agypool` keeps the official program doing all the work and only routes chats between accounts.

## Development

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Roadmap and research notes: [`todo/`](./todo/). Contributing: [`CONTRIBUTING.md`](./CONTRIBUTING.md). Security: [`SECURITY.md`](./SECURITY.md).

## Disclaimer

`agypool` is an independent open-source project, not affiliated with Google, T3 Code or CLIProxyAPI. You are responsible for following the terms of service of your accounts.

## License

MIT. See [`LICENSE`](./LICENSE).
