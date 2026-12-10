# Changelog

All notable changes to `agypool` are listed here in plain, human-friendly English so anyone can see what changed in 10 seconds.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Pool multiple Antigravity accounts together**: point T3 Code (or any ACP client like Zed/Neovim) to `agypool` and use multiple Google Antigravity (`agy`) accounts seamlessly — no token hacking, just the official `antigravity` CLI running in separate isolated folders.
- **Smart account routing (5 modes)**: automatically pick the best account for each new chat using `round-robin`, `weighted-round-robin`, `soonest-reset-first`, `most-remaining`, or `fill-first`, tracking Gemini and Claude/GPT (`3p`) limits separately.
- **Sticky chats**: once a chat starts on an account, resuming it later always returns to that same account so history and prompt caches stay intact.
- **Live quota bars & unified usage in T3 Code**: a background daemon checks your accounts' limits and exposes them to T3 Code (`GET /t3/usage-limits` and `agypool usage --json`), while `agypool t3-env` connects every account's history into T3 Code's Usage tab.
- **Simple management commands**: add or import accounts (`account add`, `account import-t3`), check and auto-fix setup (`doctor --fix`), inspect live status (`status`, `refresh`), reload settings without dropping chats (`reload`), clear cooldowns/pauses (`account clear-cooldown`, `clear-tos-pause`), and install a Linux background service (`service install`).

- **Short setup guides**: a plain-English README plus guides for T3 Code setup, troubleshooting, how agypool works, and other ACP apps (in `docs/`).

### Improved

- **Fast, lightweight pass-through**: forwards ACP messages without rewriting or re-parsing payloads, caches the `antigravity` version check (~2 ms), and polls multiple accounts' quotas in parallel.
- **Automatic error protection**: when an account hits a rate limit, needs re-login, or triggers a TOS warning, `agypool` stops routing new chats there automatically while keeping your other accounts working.
- **Automated CI & release builds**: runs formatting, linting, security hygiene, and end-to-end tests on Linux, and builds release archives for Linux (`x64`, `arm64`) and Apple Silicon macOS (`arm64`).

### Fixed

- **True per-account login & session isolation**: `agypool account add` and `agypool acp` now pass each account's own `--gemini-dir` and `--app-data-dir` to `antigravity`, preventing logins from landing in `~/.gemini` and preventing T3 Code's single-profile flags from leaking across pooled accounts.
- **T3 Code now accepts `agypool`**: T3 Code only runs a custom Antigravity binary named `agy` or `antigravity`, so it rejected `agypool` as "not the agy CLI". `agypool doctor --fix` and `agypool service install` now create an `antigravity` shortcut at `~/.local/share/agypool/bin/antigravity`; paste that path into T3 Code.
- **No more surprise Antigravity IDE windows**: T3 Code checks usage with its own private `HOME`. `agypool` used to follow that fake `HOME`, lose track of its daemon, and launch whatever `antigravity` was on `PATH` — on many machines that is the Antigravity desktop IDE, which then opened a Google sign-in that could never finish (`localhost:<port>` refused). `agypool` now always uses your real home folder (override with `AGYPOOL_HOME`) and never treats the desktop IDE as the Antigravity CLI.
- **Knows which model each chat uses**: T3 Code picks the model only after a chat starts, so every chat used to be recorded as `unknown`. `agypool` now records the exact model (e.g. `gemini-4-carbon`) and reasoning level (`low` … `xhigh`) of every chat. See them with the new `agypool sessions` command.
- **One full limit no longer blocks a whole account**: when the model isn't known yet, an account stays available as long as either its Gemini or its Claude/GPT limit still has room.
- **Tidier limit bars in T3 Code**: T3 Code's limits popover cuts labels short and never says which account a bar belongs to. Bars now read `Primary Gemini 5h`, `Secondary Claude/GPT 7d` and so on, and T3 Code's own Antigravity bars are named `Pool Gemini` / `Pool Claude/GPT` (the most any single account still has, i.e. what your next new chat can use).
- **Clearer account errors in `agypool status`**: when an account fails quota polling (for example, Google asks to verify the account in a browser), `agypool` automatically marks it `needs_reauth`, skips it for new chats, and shows the exact message/link in `agypool status`.

