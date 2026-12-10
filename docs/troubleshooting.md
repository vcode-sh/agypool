# Troubleshooting

Start here every time:

```bash
agypool doctor --fix
agypool status
```

`doctor` also reads T3 Code's settings (it never changes them). Its `[t3]` lines flag a Binary path T3 Code rejects, a missing, duplicated or outdated `ANTIGRAVITY_DATA_DIR`, and a missing limits source.

## T3 Code says "not the agy CLI"

The Binary path must end in `antigravity`, not `agypool`. Use the path from `agypool doctor --fix` (normally `~/.local/share/agypool/bin/antigravity`). See [T3 Code setup](./t3-code.md#1-point-t3-code-at-agypool).

## A browser window or the Antigravity desktop app opens by itself

Old agypool builds could start the **Antigravity desktop app** by mistake, because it is also called `antigravity`. Its sign-in then failed with *"Unable to connect … localhost:&lt;port&gt;"*, and Ubuntu logged a crash for it. Update agypool. Current builds never start the desktop app.

Don't finish a sign-in started like that. Your accounts are signed in through agypool already.

## An account shows `needs_reauth` or an "eligibility" error

`agypool status` prints Google's message and, if Google wants it, a verification link. Open the link while signed in to **that** Google account. Then:

```bash
agypool refresh
agypool status        # the account should be [active] again
```

If the login itself expired, sign in again with `agypool account add <id>`.

## New chats never go to one account

- `agypool status`: is it `[active]` and `enabled=true`?
- A full limit pauses it until reset. To clear a pause early: `agypool account clear-cooldown <id>`.
- With `fill-first` routing, other accounts are used only when the first is full. The default is `round-robin` (take turns).

## No account takes new chats at all

`agypool status` may show a pool-wide pause: after a terms-of-service warning from Google, agypool stops all new chats for 6 hours to protect your accounts. Read the warning first. If you're sure it's fine, `agypool clear-tos-pause` ends the pause.

## The Usage tab shows nothing from agypool's accounts

Check **Settings → Providers → Antigravity → Environment variables**:

- There must be exactly **one** `ANTIGRAVITY_DATA_DIR`. With two, T3 Code uses the last.
- Its value must be the **output** of `agypool t3-env` (paths), not the text `agypool t3-env`.

## Limit bars are missing or old

- `agypool refresh`, then wait a few seconds.
- `curl http://127.0.0.1:8318/t3/usage-limits` should list every account.
- Nothing listening? The helper isn't running: `agypool service install` (Linux), or start it with `agypool daemon`.

## macOS: "signing in accounts is not supported on macOS yet"

On macOS, Antigravity's login command saves the login to the shared login Keychain and ignores agypool's request to keep it in the account's own folder. Signing in through agypool would therefore **replace** the login that T3 Code and other Antigravity apps on that Mac use, without creating a separate account. agypool refuses to do that until a safe way exists.

If an older build already did this to you, sign in again from T3 Code (Settings → Providers → Antigravity) with the account it should use.

## Where are the logs?

```bash
journalctl --user -u agypoold.service -n 50     # Linux background helper
```

Each chat's Antigravity log is wherever your app tells Antigravity to write it. In T3 Code that is `~/.t3/userdata/providers/antigravity/<id>/antigravity-acp/log/`.

## Starting over with one account

```bash
agypool account disable <id>          # keep it, stop using it
agypool account remove <id> --purge   # delete it and its files
```
