# `/clear` MCP isolation

`/clear` starts a fresh session,
so per-session MCP servers (`shared: false`) restart with it
instead of carrying the old session's process, working directory, and state across.

## Why

`/clear` builds the new agent on the old session's tool `Registry`.
Upstream never re-registers MCP there,
so a `shared: false` server kept running as the old session:
same process, same cwd, same in-memory state, under the new session id.

## Behavior

- On `/clear`, jcode registers MCP again for the new session id and its working directory.
- Registering retires the previous manager:
  its tool proxies are dropped, its owned clients shut down,
  and its pool handles are released under the old session id.
- A late connection from a retired manager is never published into the new session.
- Shared (pooled) servers are unaffected and keep serving every session.
- A connection that never registered MCP (subscribe opted out) skips the work entirely.

The clear timing log line reports the cost as `mcp_register=<ms>`.

## Configuration

None. It applies to every `shared: false` server in your MCP config.

## Code

- `crates/jcode-app-core/src/tool/mod.rs`:
  the `Registry.mcp_manager` slot and retire-on-register.
- `crates/jcode-app-core/src/server/client_session.rs`:
  `handle_clear_session` re-registers, with `mcp_pool` passed from `client_lifecycle.rs`.
- Test: `crates/jcode-app-core/src/server/client_session_tests/clear.rs`.

An upstream candidate: an inline fix rather than an isolated `hopsoft/` module.
