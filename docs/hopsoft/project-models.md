# Project model policy

jcode reads the `[jcode]` section of `.ai.models.toml`, the cross-harness model file `ai models` writes,
for each session based on the session's working directory.
It applies no matter which client or shell started the shared server.

## Why

jcode reads `~/.jcode/config.toml` and the `JCODE_*` environment once, when the server process starts.
A client that joins a running server never sends its own `JCODE_MODEL`,
and `jcode --model` prints "flags only apply when starting a new server".
So a project's model choice applied only when that project's own launch also spawned the server,
and every other session silently got the server's default.

## The file

The file is optional at every scope.
With no file anywhere, no `[jcode]` section, or a file that does not parse,
jcode behaves exactly as upstream does, using `~/.jcode/config.toml`.

```toml
[jcode]
primary    = "ollama-proxy:deepseek-v4-pro"     # model for new sessions
background = "ollama-proxy:deepseek-v4-flash"   # memory sidecar model
swarm      = ["ollama-proxy", "local-rx-proxy:qwen*"] # swarm allowlist, enforced
```

- Each key is optional and overrides the global config only when present.
- `primary` and `background` each name one model.
  Older files still read: a list role uses its first entry,
  `main` means `primary`, and `providers` means `swarm` (`swarm` wins when both are present).
- A `swarm` entry without a `:` allows every model under that prefix,
  so `ollama-proxy` means `ollama-proxy:*`.
  An entry with a `:` is used as written, so `claude-oauth:claude-fable-5` is exact
  and `local-rx-proxy:qwen*` is a pattern.
  An empty list states no constraint.
- Legacy prefixes fold to the `<provider>-<channel>` names jcode routes on, in `primary`,
  `background`, and `swarm` (bare or `prefix:model`), and in a requested swarm spawn model:
  `ollama-cloud` to `ollama-proxy`, `hf` to `huggingface-proxy`, `vultr` to `vultr-proxy`,
  `local-rx` to `local-rx-proxy`, `openrouter-gw` to `openrouter-proxy`,
  `deepinfra-gw` to `deepinfra-proxy`, `fireworks-gw` to `fireworks-proxy`,
  and `grok-build` to `grok-oauth`.
- A wrong type, such as a number, yields no value rather than an error.

## Which file applies

First hit wins:

1. the nearest `.ai.models.toml` at or above the working directory, stopping below `$HOME`;
2. the main checkout's file, when the directory is a linked git worktree,
   since the file is gitignored and so absent from the worktree;
3. `~/.ai.models.toml`, the machine-wide default.

A project file overrides the home file entirely; the two are not merged.
Edits take effect for the next new session without restarting the server,
because the file is re-read when its mtime changes.

## Behavior

- **New sessions** switch to `primary` at subscribe time.
  A resumed or attached session keeps its own model, and so does a spawned worker,
  which attaches by `--resume` with its swarm model already set.
- **The memory sidecar** uses `background`, below any per-session `/subagent_model` override.
- **Swarm spawns** validate a requested `model` against `swarm`.
  A `swarm` list turns agent model selection on; with none, the global `[agents]` policy applies.
- **Allowlist patterns.** An `agents.swarm_model_allowlist` entry in the global config may also be an exact id,
  `*` for any model, or a prefix ending in `*`.
  When any entry is a pattern, the swarm tool's `model` parameter describes the patterns instead of
  listing an `enum`, so a gateway with thousands of models does not bloat the tool schema.
  The advertised schema comes from the global config; the project policy is enforced when the tool runs.

## Code

- `crates/jcode-config-types/src/hopsoft.rs`: allowlist pattern matching and tests
- `crates/jcode-base/src/hopsoft/project_models.rs`: file lookup, schema, cache, merge, and tests
- `crates/jcode-app-core/src/server/hopsoft/project_models.rs`: new-session default model
- Marked hooks: `jcode-config-types/src/lib_agents_defaults.rs` (`validate_swarm_model_request`),
  `server/comm_session.rs` (spawn validation), `server/client_lifecycle.rs` (two new-session subscribe paths),
  `tool/communicate.rs` (tool-call validation), `tool/swarm_model_schema.rs` (pattern schema and its test),
  and `jcode-base/src/sidecar.rs` (memory model)
- The schema mirrors `ai models` in `~/.config/nushell/modules/ai/models.nu`; change both together.
