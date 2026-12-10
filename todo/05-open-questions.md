# Open Questions & Design Decisions

## Resolved

1. **[Resolved] T3 Code ACP Session Lifecycle Trace**:
   - Verified against T3 Code's `AcpSessionRuntime.ts` (`initialize` -> `authenticate` -> `session/new` | `session/resume` | `session/load`).
   - Implemented a zero-copy JSON-RPC multiplexer (`crates/agypool-cli/src/acp_proxy.rs`) that routes each `sessionId` to its owning account worker, replays the client's `initialize` frame deterministically via a `oneshot` handshake, and evicts idle initial workers once a session binds elsewhere.

2. **[Resolved] Importing Existing T3 Code Antigravity Account**:
   - Implemented `agypool account import-t3 <id>` in Phase 1 so existing signed-in T3 Code users can onboard in one command without a fresh browser login.

3. **[Resolved] Default Routing Strategy**:
   - Implemented all 5 first-class strategies (`round-robin`, `weighted-round-robin`, `soonest-reset-first`, `most-remaining`, `fill-first`); `round-robin` is the default in `config.example.toml`.

## Still Open

4. **[Open] T3 Code `fs.exists(tokenPath)` Gate in `antigravityUsageLimits.ts`**:
   - Research shows `antigravityUsageLimits.ts` only short-circuits to `SIGN_IN_MESSAGE` when `!hasToken && authMethod !== "oauth-personal"`, so `oauth-personal` should still invoke `agypool usage --json`.
   - **Action needed**: verify empirically during Phase 1 live testing on a real T3 Code instance with 2 signed-in accounts.

5. **[Open] Mid-Session Quota Exhaustion Handling (Phase 2)**:
   - Phase 1 default (implemented): mark the account exhausted in the daemon immediately so all subsequent new sessions route to healthy accounts, while returning the authentic upstream ACP error on the active turn (zero hidden prompt mutation).
   - **Action needed**: decide in Phase 2 whether an opt-in `mid_session_handoff` mode is worth maintaining or better left to T3 Code's native portable handoff.
