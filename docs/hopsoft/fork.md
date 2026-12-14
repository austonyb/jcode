# Maintaining the Hopsoft Fork

How the fork stays alive against a moving `origin/master`. Read this before syncing upstream or adding a feature.

## The rule

Fork code lives in `hopsoft/`-named locations.
Shared files get touched only at minimal integration points,
each marked `// HOPSOFT:`. This keeps the merge surface small and greppable.

```
crates/jcode-tui/src/tui/app/hopsoft/   # feature code
docs/hopsoft/                           # these docs
scripts/hopsoft                         # build/install executable (single file)
```

A path cannot be both a directory and an executable, so `scripts/hopsoft` is a single self-contained nu script.
If more scripts are needed, use sibling files (`scripts/hopsoft-foo.nu`), never a `scripts/hopsoft/` directory.

## Current delta

| Feature | Code | Integration points in shared files |
|---|---|---|
| File picker (Ctrl+O) | `tui/app/hopsoft/{mod,app_ext,file_picker}.rs` | `app.rs` (mod decl + field), `tui_lifecycle.rs` (2 constructor inits), `remote/key_handling/key_events.rs` (Ctrl+O handler + visible-picker input gate), `run_shell.rs` (render call in `draw_full`) |
| `pre_send` rewrite hook | `jcode-base/src/hopsoft/pre_send.rs`, `jcode-app-core/src/agent/hopsoft.rs` | `hooks.rs` (match arm + re-export + `pub(crate)` on 3 shared helpers), `jcode-config-types/src/lib.rs` (`HooksConfig` fields), `jcode-base/src/config/env_overrides.rs` + `default_file.rs` + `config_tests.rs`, call sites in `turn_loops.rs` + `turn_streaming_mpsc.rs`, `mod` decls in `jcode-base/src/lib.rs` + `agent.rs` |
| Gateway profile routing | inline fixes (no isolated module) | `jcode-base/src/provider/catalog_remote_routes.rs`: live-catalog matching in `named_provider_profile_route_for_model_in` (profile resolution ahead of the OpenRouter fallback is upstream now) |
| `/clear` respawns per-session MCP | inline fix (no isolated module), upstream candidate | `jcode-app-core/src/tool/mod.rs`: `Registry.mcp_manager` slot; `register_mcp_tools_for_dir` retires the previous manager (drops its proxies, shuts down owned clients, releases pool handles) and skips publishing late connections of a retired one. `server/client_session.rs::handle_clear_session` re-registers MCP for the new session id and working dir (`mcp_pool` passed from `client_lifecycle.rs`). Test: `client_session_tests/clear.rs` |
| Fireworks session affinity | inline feature (no isolated module), upstream candidate | `jcode-provider-openrouter-runtime`: `OpenRouterProvider.{bound_session_id,session_affinity_header,session_affinity_body_field}`, `set_session_id`, `fork_concrete`, `session_affinity`, `apply_session_affinity_body_field` (after the `extra_body` merge in `complete`); header helpers in `request_headers.rs`; threaded through `openrouter_sse_stream.rs`. `jcode-config-types/src/lib.rs`: `NamedProviderConfig.{session_affinity_header,session_affinity_body_field}`. Tests: `openrouter_wire_tests.rs`, `reasoning_display_defaults_tests.rs`, `jcode-base/src/provider/tests/session_binding.rs` |
| `swarm-prompt-overlay.md` | `jcode-base/src/hopsoft/swarm_prompt_overlay.rs` (logic + tests) | `jcode-base/src/prompt.rs` (marked wrapper in `load_swarm_prompt`; upstream body in `load_swarm_prompt_base`), `jcode-tui/src/tui/app/input_help.rs` (marked help text) |
| Tool call expansion | `jcode-tui/src/tui/ui_messages/hopsoft.rs` (render logic + tests) + display config field | `jcode-config-types/src/display.rs` (field + default, marked), `jcode-base/src/config/config_file.rs` (setter, marked), `jcode-tui/src/tui/app/commands.rs` (slash command dispatch, marked), `jcode-tui/src/tui/ui_messages.rs` (marked submodule decl), `jcode-tui/src/tui/ui_messages_tool_rendering.rs` (two call sites), `jcode-tui-messages/src/cache.rs` (expansion flag in the render-cache key). Execution time is upstream's (`tool_usage_spans`, `RemoteDiff::take_tool_duration`, `RenderedMessage.tool_duration_ms`); the fork's own timing was dropped as subsumed. |
| Nested swarm spawning | `jcode-base/src/hopsoft/nested_swarm.rs` (policy: clamp, refusal wording, depth arithmetic), `jcode-app-core/src/server/hopsoft/nested_swarm.rs` (server gate: live depth from the report-back chain) | `comm_session.rs` (the `spawn` gate, `check_spawn_permission` call, per-member spawn context in the startup message), `jcode-base/src/prompt.rs` (`adapt_swarm_prompt` call in `load_swarm_prompt`), `comm_control.rs` (depth-0 `check_plan_spawn_permission` before the `assign_next`/`fill_slots` auto-spawn), `jcode-config-types/src/lib.rs` (`AgentsConfig.swarm_max_spawn_depth` field + default fn), `lib_agents_defaults.rs` (`Default` init), `jcode-base/src/config/env_overrides.rs` (`JCODE_SWARM_MAX_SPAWN_DEPTH`), `default_file.rs` (shipped default), `display_summary.rs` (`jcode config` shows the clamped value) |
| Nested swarm `waiting` status | `jcode-app-core/src/server/hopsoft/swarm_waiting.rs` (turn-end decision, race guard, settle sweep, tests) | turn ends in `live_turn.rs`, `comm_session.rs`, `client_lifecycle.rs` (call swap); `swarm.rs` (report-back and crash notification also fire on leaving `waiting`); `client_session.rs` (attach keeps `waiting`); `swarm_persistence.rs` (recovery maps `waiting` to `ready`); `server.rs` (settle sweep spawn); TUI status maps in `jcode-tui/src/tui/info_widget_swarm_background.rs`, `jcode-tui/src/tui/app/remote/swarm_status_core.rs`. Docs: `nested-swarm.md` |
| Project model policy | `jcode-base/src/hopsoft/project_models.rs` (reads `.ai.models.toml` `[jcode]`: lookup, schema, cache, merge, tests), `jcode-app-core/src/server/hopsoft/project_models.rs` (new-session default model), `jcode-config-types/src/hopsoft.rs` (allowlist patterns, tests) | `jcode-config-types/src/lib_agents_defaults.rs` (pattern match in `validate_swarm_model_request`), `comm_session.rs` (spawn validates against project policy), `client_lifecycle.rs` (two new-session subscribe hooks), `tool/communicate.rs` (tool-call validation), `tool/swarm_model_schema.rs` (pattern schema + test), `jcode-base/src/sidecar.rs` (memory model). Docs: `project-models.md` |
| `jcode --hopsoft` help | `src/cli/hopsoft_help.rs` (feature registry, terminal markdown pass, coverage tests) | `src/cli/args.rs` (`--hopsoft [FEATURE]` field), `src/cli/startup.rs` (early exit right after `Args::parse`, before any startup side effect), `src/cli/mod.rs` (`mod` decl) |

Note: client terminal env passthrough (`with_client_terminal_env` et al.) is **upstream**, not a fork delta,
verified against origin/master 2026-08-27.

## Syncing with upstream

The branch is one squashed commit on top of `origin/master`. To sync:

```nu
git fetch origin
git branch -f hopsoft-pre-sync         # breadcrumb of current state (-f: repeat syncs)
git checkout -B hopsoft origin/master
git merge --squash hopsoft-pre-sync    # resolve conflicts once, here
git commit                             # reuse/adapt the squashed message
scripts/hopsoft build --dev            # verify before calling it done
```

Notes:

- `git config rerere.enabled true` is set, so repeat conflict resolutions replay automatically.
- `hopsoft-pre-squash` is the permanent archive of the granular pre-squash history.
  Never push it unscanned.
- If upstream implements a fork feature, prefer deleting ours:
  drop-if-subsumed beats maintaining a parallel implementation.

## Adding a feature

1. Put all logic in a new module under the nearest `hopsoft/` directory.
2. If it needs `App` methods, add an extension trait in `hopsoft/app_ext.rs` rather than editing `impl App` blocks in
   shared files.
3. Keep integration points to single lines where possible, each marked `// HOPSOFT:`.
4. For state shared with async handlers, use `Arc<RwLock<T>>` and make render paths sync (`try_read`),
   since draw closures cannot await.
5. Document it as `docs/hopsoft/<feature>.md`, link it from `README.md`,
   and add it to `FEATURES` in `src/cli/hopsoft_help.rs` so `jcode --hopsoft` shows it.
   The coverage test fails until all three agree.

## Reverting to upstream

```nu
rg -l "HOPSOFT:" crates/    # files with integration points to revert
```

Delete the `hopsoft/` code directories, then remove the marked lines from those files.
Build to confirm.
