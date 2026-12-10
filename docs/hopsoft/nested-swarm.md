# Nested swarm spawning

An opt-in config value that lets a swarm grow one level deeper than upstream's root-only fan-out.
It defaults to upstream's exact behavior.

## Why

Upstream refuses every spawn from a non-root session unconditionally:
see the "Root-only spawning" section of `docs/SWARM_ARCHITECTURE.md`.
That keeps a swarm's shape bounded and simple, but it also means a sub-coordinator can never create its own workers;
everything a user wants spawned has to go through the root.
The fork turns the permitted spawn depth into a configuration value instead of a hardcoded refusal, so a user can opt
into one nested level without changing the default for anyone who does not.

## The key

`agents.swarm_max_spawn_depth` (unsigned integer) is the deepest spawn-tree depth at which a new member may be created.
The root session that first spawns in a repo is depth 0.

- `0` disables spawning entirely, for every session including the root.
  Rather than rejecting this at config load, it is honored as written:
  every spawn is refused with a message naming the key, so a user can turn swarming off without touching prompts
  or tooling.
- `1` (the default) permits only the root to spawn: a depth-0 requester creates depth-1 members, which may not spawn.
  This reproduces upstream's behavior exactly, including the wording of the refusal a depth-1 member gets back.
- `2` permits one nested level: depth-1 sub-coordinators create depth-2 workers, which themselves may not spawn.

Set it like any other `[agents]` value:

```toml
[agents]
swarm_max_spawn_depth = 2
```

or override it per process with `JCODE_SWARM_MAX_SPAWN_DEPTH`, matching the idiom `JCODE_SWARM_MAX_CONCURRENT_AGENTS`
already uses.
`jcode config` shows the effective, clamped value, not the raw configured one.

## The hard clamp

A larger configured value never enables deeper recursion: anything above `2` clamps to `2` in code.
The clamp is surfaced rather than silent.
When the configured value exceeds the ceiling, the clamp note is appended to the refusal message a blocked spawn
receives, and `jcode config` displays the clamped value rather than the raw one.
A user who sets `swarm_max_spawn_depth = 9` sees `2` in effect everywhere that matters, not a number that quietly does
nothing.

The ceiling exists because a deeper tree multiplies worker count and token spend without a coordination story for the
shared swarm plan, which stays restricted to a depth-0 requester at every setting:
see below.

## What stays restricted to a depth-0 requester

Shared swarm-plan operations and the member creation they drive are restricted to a requester at depth 0:
`assign_task`, `assign_next`, `fill_slots`, `task_control`, `approve_plan`, `reject_plan`, and the coordinator slot.
This is not the same as "only the root can claim the coordinator slot": self-promotion and transfer exist in code, so a
disconnected or headless coordinator's slot can be claimed or handed off.
The restriction is an explicit depth-0 check on the operation itself, not an accident of who happens to hold the slot.

The reason is structural, not a policy preference that might loosen later:
there is exactly one `VersionedPlan` per `swarm_id`.
Allowing a non-root requester to assign tasks, spawn through the plan's auto-assign path, or mutate the plan would let
multiple coordinators race on that single shared plan and make it incoherent.
Raising `agents.swarm_max_spawn_depth` does not change this.
A depth-1 sub-coordinator still manages its own subtree the way nested owners already do:
spawn prompts, direct messages, subtree broadcast, and stop, never the shared plan.

## Which spawn paths are gated by depth

Every path that creates a new member on its own, not through the shared plan, honors `agents.swarm_max_spawn_depth`:

- `spawn`
- `launch` / `run_plan`, which create members through the same spawn path

A path that creates a member as a side effect of a plan operation, the `assign_next`/`fill_slots` auto-spawn,
consults its own gate, `check_plan_spawn_permission`.
It refuses any requester below depth 0, whoever holds the coordinator slot, then applies the ordinary limit,
so raising the spawn-depth key never loosens it and `0` still disables it.

## Depth is live, not stored

Depth is evaluated from the live report-back chain (`report_back_to_session_id`) at spawn time, not from a field set
once at creation.
When a mid-tree member leaves, its direct children are reparented onto their live grandparent, falling back to the
coordinator, else they become roots, exactly as described in `docs/SWARM_ARCHITECTURE.md`.
Evaluating the chain at spawn time means a reparented child's spawn permission always reflects its current position in
the tree, never a depth it was assigned before reparenting.

Members are told their own depth and spawn permission so their prompt and tool text stay accurate under whatever
`agents.swarm_max_spawn_depth` is set to, without a static sentence that could contradict the config.
With nesting enabled, each new member's startup message carries a short note naming its depth and whether it may spawn,
and the built-in swarm prompt's root-only sentence is replaced by a generic one that defers to that note.
At the default neither happens, so every prompt is byte-identical to upstream,
and a user-authored swarm prompt that lacks the built-in sentence is never rewritten.

## Resource implications

Raising the limit grows the tree, not just its depth.
`MAX_SWARM_MEMBERS`, the hard cap, and `agents.swarm_max_concurrent_agents`, the configurable live-agent budget, still
bound the whole tree across every depth, not per level, so a sub-coordinator's workers count against the same ceiling as
the root's.
Within that ceiling, each nested level multiplies cost:
a sub-coordinator is itself an agent consuming tokens and turns, on top of whatever it spawns, so a tree two levels deep
spends roughly the cost of a flat root-only swarm plus the sub-coordinators' own overhead.
Completion reports still flow to the immediate spawner (`report_back_to_session_id`), not all the way to the root, so a
user watching only the root loses visibility into a depth-2 worker's progress until its depth-1 parent reports up.

## A sub-coordinator waits as `waiting`, not `ready`

`await_members` is always background, so a sub-coordinator waits on its workers by ending its turn.
Upstream marks every successful turn end `ready` and forwards that turn's last text to the spawner as a completion
report, and `ready` is in `await_members`' default done set, so the root's wait used to resolve the first time a
sub-coordinator paused, with an interim status line as its "final" report.

At a successful turn end the fork now checks the member's report-back subtree first, via `swarm_descendants`.
That helper is fork-owned in `swarm_waiting.rs`, since upstream dropped its copy in 598bc8eda.
When the member has a parent and any descendant is still unfinished,
meaning `running`, `running_stale`, `queued`, `spawned`, or itself `waiting`, it becomes `waiting` instead:

- `waiting` is not in the default done set, so the parent's `await_members` keeps waiting.
- No completion notification goes to the spawner.
- The turn's text goes to `detail`, as `waiting on 2 members: fox, wolf | <interim text>`,
  and `latest_completion_report` keeps the last real report.
- A wake (its own await resolving, or a DM) moves it back to `running` as usual.
- Its last turn, ending with nothing unfinished below it, sets `ready` and forwards the real report.
  That report is what the root's await resolves on.

A `blocked` worker counts as finished, so its coordinator surfaces the block rather than hiding it behind `waiting`.
The root has no parent and never enters `waiting`.
A depth-1 worker in a flat swarm has no descendants,
so flat swarms and the default depth behave exactly as upstream.

Edges:

- Race: a worker can finish in the instant before its sub-coordinator's turn ends.
  A pending background await whose explicit `session_ids` all lie inside the member's own subtree also holds it in
  `waiting`, since that await is about to wake it.
  An await with no ids watches the whole swarm, ancestors included, and does not count.
- Settling: a sub-coordinator that ended its turn without awaiting would sit in `waiting` once its workers finish,
  because a child's report reaches the parent's screen but not its model.
  A sweep wakes such a member once per waiting episode, 30s after its subtree finished,
  so it can write its final report.
- Leaving `waiting` for `ready`, `failed`, `stopped`, or `crashed` notifies the parent,
  exactly as leaving `running` does.
  A worker's crash still notifies its waiting sub-coordinator.
- The stall watchdog only judges `running` members, so a waiting member is never flagged as stalled.
- Reparenting: when a sub-coordinator leaves, its workers move to the grandparent,
  which then gets their reports directly.
  A member whose last worker was reparented away has nothing unfinished below it, and settles.
- A client attach never resets a `waiting` member to `ready`, and a persisted `waiting` member is recovered after a
  restart the same way as an idle `ready` one.
- The TUI shows `waiting` with the paused glyph and a "Waiting" label, ranked with active members in the dock.

This replaces the `FINAL <label>` / `INTERIM` report convention the prompts used to carry.

## Code

- Policy (clamp, refusal wording, depth arithmetic):
  `crates/jcode-base/src/hopsoft/nested_swarm.rs`
- Server-side gates, the live depth lookup from the report-back chain, `check_spawn_permission` for `spawn`, and
  `check_plan_spawn_permission` for the plan auto-spawn:
  `crates/jcode-app-core/src/server/hopsoft/nested_swarm.rs`
- The `waiting` status, its turn-end decision, the race guard, and the settle sweep:
  `crates/jcode-app-core/src/server/hopsoft/swarm_waiting.rs`
- Integration points, each marked `// HOPSOFT:`:
  `comm_session.rs` (the `spawn` gate), `comm_control.rs` (the depth-0 gate before the `assign_next` auto-spawn),
  `jcode-config-types/src/lib.rs` (`AgentsConfig` field), and `jcode-base/src/config/env_overrides.rs`,
  `default_file.rs`, `display_summary.rs` (env override, default file, `jcode config` display); for `waiting`:
  the three turn ends (`live_turn.rs`, `comm_session.rs`, `client_lifecycle.rs`), the report-back notification rule in
  `swarm.rs`, `client_session.rs` (attach), `swarm_persistence.rs` (recovery), `server.rs` (settle sweep), and the TUI
  status maps in `info_widget_swarm_background.rs` and `swarm_status_core.rs`;
  upstream's `swarm_gallery.rs` maps `waiting` natively.
