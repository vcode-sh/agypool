# Other ACP apps (Zed, Neovim, …)

> [!NOTE]
> Only T3 Code has been tested so far. Other apps should work the same way. Please open an issue with what you find.

Any app that can run an ACP agent as a command can use agypool. Replace

```text
antigravity acp
```

with

```text
/home/<you>/.local/bin/agypool acp
```

agypool starts its background helper on its own if it isn't running. Only T3 Code needs the special `antigravity`-named path; other apps can call `agypool` directly.

## Zed (untested)

In Zed's `settings.json`, add a custom agent server:

```json
{
  "agent_servers": {
    "Antigravity (agypool)": {
      "command": "/home/<you>/.local/bin/agypool",
      "args": ["acp"]
    }
  }
}
```

## Neovim (untested)

Use a plugin that supports ACP agents (for example CodeCompanion's ACP adapters). Configure it to run `agypool` with the argument `acp`, the same way you would configure `antigravity acp`.

## Limits outside T3 Code

The per-account limit bars are T3 Code specific. Everywhere else, use:

```bash
agypool status                 # every account's limits
agypool usage --json           # machine-readable pool summary
curl http://127.0.0.1:8318/t3/usage-limits
```
