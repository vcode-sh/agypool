# T3 Code setup

Three settings, about two minutes. Do the [Quick start](../README.md#quick-start) first.

## 1. Point T3 Code at agypool

**Settings → Providers → Antigravity → Binary path:**

```text
/home/<you>/.local/share/agypool/bin/antigravity
```

`agypool doctor --fix` creates this file and prints the exact path under *T3 Code configuration summary*.

Why not `~/.local/bin/agypool`? T3 Code only accepts a program **named** `agy` or `antigravity`. Anything else gets *"The custom Antigravity executable is missing or not executable, or it is not the agy CLI."* The file above is just a shortcut to `agypool` with an accepted name.

✅ **You should see:** Antigravity's models load as usual. No sign-in prompt, because your accounts are already signed in through agypool.

## 2. Count usage from every account

**Settings → Providers → Antigravity → Environment variables.** Run this in a terminal:

```bash
agypool t3-env
```

It prints one line such as `ANTIGRAVITY_DATA_DIR=/home/<you>/.local/share/agypool/accounts/primary/...,...`. Add a variable with:

- **Name:** `ANTIGRAVITY_DATA_DIR`
- **Value:** everything after the `=`

Paste the **output**, not the command itself. Keep only **one** `ANTIGRAVITY_DATA_DIR` entry: if there are two, T3 Code uses the last one.

✅ **You should see:** the **Usage** tab counts tokens and costs from all accounts.

## 3. Show every account's limits

**Settings → Providers → Usage providers → Add HTTP source:**

```text
http://127.0.0.1:8318/t3/usage-limits
```

✅ **You should see:** in **Usage → Limits** and a thread's limits popover:

| Bar | Means |
|---|---|
| `Primary Gemini 5h` / `Primary Gemini 7d` | That account's Gemini limit, 5-hour and weekly |
| `Primary Claude/GPT 5h` / `… 7d` | That account's Claude/GPT limit (a separate pool at Google) |
| `Pool Gemini · 5-hour`, `Pool Claude/GPT · …` | T3 Code's own Antigravity bars: the most any single account still has, i.e. what your next new chat can use |

The popover shortens labels, so each bar starts with the account name.

## Good to know

- **New chats take turns** between accounts. Check with `agypool sessions`.
- **Old chats stay put.** A follow-up in an old thread always goes to the account that started it.
- **Models are picked after a chat starts.** T3 Code opens the chat first and chooses the model a moment later, so agypool picks the account before it knows the model. If you choose Claude and that account's Claude limit is already full, that one chat gets a limit error and agypool pauses the account for new chats. Start a new chat and it lands on another account.
- **Don't sign in from T3 Code.** If T3 Code ever asks you to sign in to Antigravity, run `agypool status` instead. To fix an account, use `agypool account add <id>` (it replaces the login).
