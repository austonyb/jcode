# Hopsoft Fork

A long-lived fork of jcode tracking `origin/master`. Fork deviations live in `hopsoft/`-named locations;
the few that must touch shared files are marked `// HOPSOFT:`. Keeping the merge surface small and greppable is the
reason the fork stays alive against a moving upstream, and it is the contract every new feature here follows.

## Why

Forking an actively developed tool is a maintenance bet.
The cost is not writing the feature, it is re-merging it every time upstream moves.
The fork pays that cost down by isolating its changes behind one rule: all new logic goes in `hopsoft/` files,
and shared-file edits stay at minimal integration points, each a single marked line.
That keeps a rebase onto `origin/master` resolvable in one pass and makes every deviation greppable.

## Features

| Feature | Doc | What it adds |
|---|---|---|
| File picker (Ctrl+O) | [file-picker/README.md](file-picker/README.md) | Fuzzy file picker overlay modeled on Claude Code's `@path` references |
| `pre_send` rewrite hook | [pre-send-hook.md](pre-send-hook.md) | Synchronous hook that can rewrite the outgoing user message before it reaches the LLM |
| Swarm prompt overlay | [swarm-prompt-overlay.md](swarm-prompt-overlay.md) | Appends guidance to the swarm prompt instead of replacing the built-in routing policy |
| Gateway profile routing | [gateway-profile-routing.md](gateway-profile-routing.md) | Routes models listed by a live-catalog gateway to that profile, not OpenRouter |
| Profile catalog search | [profile-catalog-search.md](profile-catalog-search.md) | `/model <profile>` lists a non-active catalog-only gateway's models, and matches `profile:model` |
| Tool call expansion | [tool-call-expansion.md](tool-call-expansion.md) | Display the full wrapped bash or nushell command on tool rows |
| Nested swarm spawning | [nested-swarm.md](nested-swarm.md) | `agents.swarm_max_spawn_depth` lets a swarm opt into one nested spawn level beyond upstream's root-only fan-out |
| Project model policy | [project-models.md](project-models.md) | jcode reads the `[jcode]` section of `.ai.models.toml` per session: new-session model, memory model, and an enforced `swarm` allowlist |
| `/clear` MCP isolation | [clear-mcp-isolation.md](clear-mcp-isolation.md) | `/clear` shuts down the old session's `shared: false` MCP servers and respawns them in the new session's working dir |
| Fireworks session affinity | [session-affinity.md](session-affinity.md) | Sends the jcode session id as `x-session-affinity` to `api.fireworks.ai`, or under a profile's `session_affinity_header` (`""` opts out) |

Run `jcode --hopsoft` for this overview in the terminal, or `jcode --hopsoft <feature>` for one feature's full doc.

## Fork maintenance

For the isolation pattern, syncing with upstream, adding a feature, and reverting to upstream, read [fork.md](fork.md).

## Quick reference

Build and install:

```nu
scripts/hopsoft install         # release build + install
scripts/hopsoft build --dev     # fast selfdev build, no install
scripts/hopsoft --help          # all options
```

Find every fork deviation in shared files:

```nu
rg "HOPSOFT:" crates/
```
