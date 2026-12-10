# `pre_send` Rewrite Hook

A hopsoft fork feature: a synchronous hook that runs **before each request is
sent to the LLM provider**. It can send unchanged, block the request, or
**rewrite the outgoing user message**. Wired into the core agent dispatch
loops, so the daemon streaming path (TUI via server, desktop, swarm, headless)
and the non-streaming path (CLI single-message, REPL, overnight) behave
identically.

Everything else about hooks (observer/gate contract, config, recursion guard)
is upstream, in `docs/HOOKS.md`. What follows is only the fork's addition.

## Configuration

```toml
# ~/.jcode/config.toml
[hooks]
pre_send = ["~/.jcode/hooks/pre-send"]
pre_send_timeout_ms = 5000
```

Env overrides (always win; empty value disables):
`JCODE_HOOK_PRE_SEND`, `JCODE_HOOK_PRE_SEND_TIMEOUT_MS`.

## Contract

- The hook receives the **full text of the last user message on stdin** and
  `JCODE_HOOK_MESSAGE_COUNT`.
- `JCODE_HOOK_TURN_FIRST` is `1` only on the **first provider request of a
  turn**, and `0` on the tool-follow-up requests within that turn. Injecting on
  every request would repeat the same text once per tool round.
- **Exit 0**: send unchanged.
- **Exit 2**: block the request. stderr (trimmed, capped at 2000 chars) becomes
  the turn error.
- **Exit 10**: rewrite. **stdout replaces the last user message text** (capped
  at 64 KB). Writing nothing is treated as exit 0, so a silent hook can never
  delete the user's message.
- **Anything else fails open** with a logged warning: other exit codes,
  timeout, missing binary, spawn errors.

A rewrite applies to the **provider request only**. It is never written back to
the session, so the stored transcript keeps what the user actually typed, the
rewrite cannot accumulate across turns, and `/rewind` is unaffected. Because the
change lands at the tail of the prompt, it does not invalidate the cached
prefix.

With several commands configured, each sees the previous one's rewrite on
stdin, so rewriters compose. A block short-circuits the chain.

## Example: append a standing instruction to every turn

```bash
#!/usr/bin/env bash
# ~/.jcode/hooks/pre-send
message=$(cat)
[ "$JCODE_HOOK_TURN_FIRST" = 1 ] || exit 0        # once per turn, not per request
note="Use the cognizing skill and the brain when you need info."
case "$message" in *"$note"*) exit 0 ;; esac      # idempotent on resume/retry
printf '%s\n\n%s' "$message" "$note"
exit 10
```

## Code

The hook implementation lives in `crates/jcode-base/src/hopsoft/pre_send.rs`
(re-exported through `crate::hooks` so callers are unchanged). The `Agent`
wiring lives in `crates/jcode-app-core/src/agent/hopsoft.rs`. Integration
points in shared files: the `"pre_send"` arm in `hook_commands`
(`jcode-base/src/hooks.rs`), the `HooksConfig` fields
(`jcode-config-types/src/lib.rs`), env overrides, and the call sites in
`turn_loops.rs` / `turn_streaming_mpsc.rs`, all marked `// HOPSOFT:` where
they're fork-specific.
