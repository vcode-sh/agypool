# Open Questions & Design Decisions to Verify

1. **T3 Code ACP Session Lifecycle Trace (Verify before coding `agypool acp`)**:
   - Does T3 Code spawn one `antigravity acp` process per active thread, or multiplex multiple sessions over one `antigravity acp` stdio process?
   - Either way, our session-aware JSON-RPC multiplexer handles both (by routing each `sessionId` to its owning account worker and replaying the client's `initialize` frame once per spawned worker), but tracing live traffic first will confirm exact edge cases around `authenticate`, `session/list`, and server-initiated requests.

2. **T3 Code `fs.exists(tokenPath)` Gate in `antigravityUsageLimits.ts`**:
   - For `oauth-personal`, does T3 Code run `<binaryPath> usage --json` even if `<t3-profile>/antigravity-acp/antigravity-oauth-token` does not exist?
   - Research shows `antigravityUsageLimits.ts` only short-circuits to `SIGN_IN_MESSAGE` when `!hasToken && authMethod !== "oauth-personal"`, so `oauth-personal` should still invoke `agypool usage --json`. Verify empirically on the live T3 Code server.

3. **Importing Existing T3 Code Antigravity Account**:
   - Should `agypool account import-t3` support importing an existing signed-in T3 Code Antigravity profile (copying/linking its `antigravity-oauth-token` without requiring a fresh browser login)?
   - Worth adding in Phase 1 so onboarding existing T3 Code users takes one command.

4. **Default Routing Strategy**:
   - `round-robin` (best for parallel multi-thread velocity across accounts with staggered resets) vs `soonest-reset-first` (best for maximizing quota utilization before windows expire).
   - Both will be first-class in Phase 1; `round-robin` is currently the default in `config.example.toml`.

5. **Mid-Session Quota Exhaustion Handling**:
   - Phase 1 default: mark account exhausted in daemon immediately so all subsequent new sessions route to healthy accounts, while returning the authentic upstream ACP error on the active turn (zero hidden prompt mutation).
   - Phase 2 opt-in: evaluate whether an explicit `mid_session_handoff` mode is worth maintaining or better left to T3 Code's native portable handoff.
