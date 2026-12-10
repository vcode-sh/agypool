# How it works

## The pieces

| Piece | Job |
|---|---|
| `agypool acp` | What your app runs instead of `antigravity acp`. It passes messages through untouched and only decides which account gets each chat. |
| `agypoold` | Small background helper. Remembers which chat belongs to which account (SQLite), checks every account's limits every 60 s, and serves the limit bars to T3 Code. |
| Official `antigravity` | Does all the real work, one copy per account, each in its own folder. Logins are made and used only by this program. agypool just keeps each account's login file in that account's folder (`account import-t3` copies T3 Code's existing one there) and never sends it anywhere. |

## A chat's life

1. Your app starts a chat. agypool asks the helper for an account and starts that account's `antigravity`.
2. The chat's id is saved with its account.
3. Later messages, or reopening the chat after a restart, go to the same account by that id.
4. If Google answers "limit reached" or "sign in again", agypool tells the helper and that account stops getting **new** chats until it's fine again. A terms-of-service warning is treated more carefully: the **whole pool** stops taking new chats for 6 hours (`tos_pause_window_secs`; `agypool clear-tos-pause` ends it early). Running chats are never switched to another account.

## Choosing an account

Set `[routing] strategy` in `config.toml`:

| Strategy | In plain words |
|---|---|
| `round-robin` (default) | Take turns |
| `weighted-round-robin` | Take turns, bigger accounts more often (`weight`) |
| `soonest-reset-first` | Use the account whose limit resets soonest |
| `most-remaining` | Use the account with the most limit left |
| `fill-first` | Use accounts in priority order, the next one only when full |

Google keeps **two separate limits** per account: Gemini models, and Claude/GPT models. An account is skipped only when the limit you'd need is full. T3 Code picks the model a moment after the chat starts, so at that point agypool keeps any account that still has room in *either* pool. Each chat's real model and reasoning level are recorded as soon as the app picks them (`agypool sessions`).

## Where things live

| Path | What |
|---|---|
| `~/.config/agypool/config.toml` | Your settings (optional) |
| `~/.local/share/agypool/accounts/<id>/` | One folder per account: its Antigravity home and chat history |
| `~/.local/share/agypool/state.sqlite` | Chat → account map, limits, cooldowns |
| `~/.local/share/agypool/agypoold.sock` | How `agypool` talks to the helper |
| `~/.local/share/agypool/bin/antigravity` | The shortcut T3 Code needs |

These paths always come from your **real** home folder, even when an app changes `HOME` for the programs it starts (T3 Code does this when it checks limits). To use a different base folder, set `AGYPOOL_HOME`.

## What agypool doesn't do

- It doesn't move a running chat to another account. A chat that hits its limit mid-answer gets Google's normal error.
- It doesn't change prompts, tools or answers.
- It doesn't turn Antigravity into an OpenAI/Anthropic-style API.
