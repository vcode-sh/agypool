# Changelog

All notable changes to `agypool` are listed here in plain, human-friendly English so anyone can see what changed in 10 seconds.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1] - 2026-12-10

### Added

- **`doctor` checks your T3 Code settings**: it flags a Binary path T3 Code won't accept, a missing, duplicated or outdated `ANTIGRAVITY_DATA_DIR` (T3 Code silently uses only the last one), and a missing limits source. It only reads T3 Code's settings, never changes them.
- **Works in Zed**: tested with Zed's custom agent servers. The setup is in `docs/other-clients.md`.

### Fixed

- **macOS: adding accounts is blocked for now**: on a Mac, Antigravity saved agypool logins to the shared macOS Keychain and replaced the login T3 Code uses, instead of creating a separate account. `agypool account add` now refuses on macOS and explains why.

## [0.1.0] - 2026-12-10

First release. Tested live in T3 Code with two Google accounts.

### Added

- **Use several Antigravity accounts as one**: point T3 Code (or another ACP app) at `agypool`, and your chats are spread across all your Google Antigravity accounts. Each account runs Google's own, unmodified `antigravity` program in its own folder.
- **Chats stay on their account**: a follow-up in an old chat, even after a restart, goes back to the account that started it, so history and context stay intact.
- **Smart account picking**: take turns (default), or prefer the account with the most quota left, the soonest reset, a weighted share, or a fixed order. Gemini and Claude/GPT limits are tracked separately.
- **Full accounts are skipped automatically**: when an account hits its limit or needs to sign in again, new chats go elsewhere until it recovers. A terms-of-service warning pauses the whole pool for 6 hours, to be safe.
- **Every account's limits in T3 Code**: bars like `Primary Gemini 5h` and `Secondary Claude/GPT 7d` in **Usage → Limits**, and token and cost history from all accounts in the **Usage** tab.
- **See what each chat used**: `agypool sessions` lists recent chats with their account, model and reasoning level.
- **Easy setup and repair**: `account add` / `account import-t3` to add accounts, `doctor --fix` to check and fix the setup (including the `antigravity` shortcut T3 Code needs), `status`, `refresh`, `reload`, and `service install` for a Linux background service.
- **Short guides**: T3 Code setup, troubleshooting, how it works, and other ACP apps, in `docs/`.
- **Downloads**: ready-to-run builds for Linux (x64, arm64). A macOS build will be added after it's tested on a real Mac; until then, build from source.

[Unreleased]: https://github.com/vcode-sh/agypool/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/vcode-sh/agypool/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/vcode-sh/agypool/releases/tag/v0.1.0
