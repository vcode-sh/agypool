# Security Policy

## Scope & Security Design

`agypool` manages multiple local Google Antigravity (`agy`) account profiles and exposes a local IPC socket and optional loopback HTTP quota endpoint for T3 Code.

Core security invariants:

1. **No OAuth token extraction**: `agypool` never parses, decrypts, logs, or transmits Google OAuth tokens. Authentication remains inside the official `antigravity` CLI.
2. **Loopback-only by default**: the HTTP Quota Source endpoint binds strictly to `127.0.0.1` unless explicitly configured otherwise, and never exposes tokens or raw filesystem paths.
3. **Restrictive file permissions**: account directories, state databases, and Unix domain sockets are created with owner-only permissions (`0700` / `0600` on Unix).
4. **Redacted diagnostics**: logs and `agypool doctor` output must never print bearer tokens, raw credentials, or sensitive headers.

## Reporting a Vulnerability

Please do **not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through **GitHub Security Advisories** ("Report a vulnerability" in the repository's Security tab). Include reproduction steps, affected versions, and potential impact. We aim to acknowledge reports within 72 hours.
