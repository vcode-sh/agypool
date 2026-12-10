# Open Questions & Design Decisions

## Resolved

1. **[Resolved] T3 Code ACP Session Lifecycle Trace**:
   - Verified against T3 Code's `AcpSessionRuntime.ts` (`initialize` -> `authenticate` -> `session/new` | `session/resume` | `session/load`).
   - Implemented a zero-copy JSON-RPC multiplexer (`crates/agypool-cli/src/acp_proxy.rs`) that routes each `sessionId` to its owning account worker, replays the client's `initialize` frame deterministically via a `oneshot` handshake, and evicts idle initial workers once a session binds elsewhere.

2. **[Resolved] Importing Existing T3 Code Antigravity Account**:
   - Implemented `agypool account import-t3 <id>` in Phase 1 so existing signed-in T3 Code users can onboard in one command without a fresh browser login.

3. **[Resolved] Default Routing Strategy**:
   - Implemented all 5 first-class strategies (`round-robin`, `weighted-round-robin`, `soonest-reset-first`, `most-remaining`, `fill-first`); `round-robin` is the default in `config.example.toml`.

4. **[Resolved] T3 Code usage probe reaches `agypool usage --json`**:
   - Observed live on 2026-12-10: T3 Code runs `<binary> usage --json` through the shim, with `HOME` set to its own private `usage-home`.
   - That `HOME` override is why agypool now resolves its paths from the real user home (`getpwuid`, or `AGYPOOL_HOME`) instead of `$HOME`.

5. **[Resolved] How T3 Code selects models**:
   - T3 Code sends `session/new` without a model, then `session/set_config_option` with `configId: "model"` and/or `configId: "thought_level"` a few milliseconds later, and only for non-default choices. The default appears in the `session/new` result's `configOptions`.
   - On `session/resume`, Antigravity resets the session to its defaults (Gemini 4 Neon, `high`) and T3 Code re-sends its picks with `set_config_option`. The resume result therefore does not describe the thread's model and must not be recorded.
   - Consequence: the account must be chosen before the model is known. agypool records the real model afterwards and keeps an account routable while either family still has quota. Moving a fresh session to another account after a model switch would need session-id aliasing; deferred.

## Still Open

6. **[Open] Mid-Session Quota Exhaustion Handling (Phase 2)**:
   - Phase 1 default (implemented): mark the account exhausted in the daemon immediately so all subsequent new sessions route to healthy accounts, while returning the authentic upstream ACP error on the active turn (zero hidden prompt mutation).
   - **Action needed**: decide in Phase 2 whether an opt-in `mid_session_handoff` mode is worth maintaining or better left to T3 Code's native portable handoff.
