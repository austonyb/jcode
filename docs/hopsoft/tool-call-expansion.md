# Tool call expansion

A hopsoft fork display feature that trades a compact transcript for a
complete one. When on, every bash tool row (and every `mcp__nushell__evaluate`
row, the `nu --mcp` evaluator) shows its full command soft-wrapped across
lines instead of a middle-truncated single line.
Execution time is not part of the fork:
upstream shows a duration beside the token count on every tool row (`tool_usage_spans`), on or off.

## Why

The compact tool row exists to keep the transcript dense: a bash row prints a
one-line summary and drops anything that does not fit the terminal width. That
is the right default for skimming a session, and the wrong one for auditing
one.
When you are tracing what a command actually did, truncation forces you to reopen the raw tool output.

Expansion turns the transcript into the source of truth for that question.
The full command is there to read, wrapped not truncated.
It costs vertical space, so it stays off by default and is a per-user choice rather than a fork-wide behavior change.

## How

The feature is a single boolean under `[display]`:

```toml
# ~/.jcode/config.toml
[display]
tool_call_expansion = true
```

Or toggle it at runtime with a slash command, which persists the change as the
new default and applies it to the current session immediately:

```
/tool-call-expansion on
/tool-call-expansion off
/tool-call-expansion        # prints the current state and a reminder of what it does
```

One thing changes when it is on:

- **Bash rows render the full command.** The `$`-prefixed command is written
  soft-wrapped across as many lines as it needs beneath the tool row, at a four
  column indent, so a long pipeline reads top to bottom instead of being
  middle-truncated to one line. This covers every place a bash call appears:
  a top-level `bash` row, each `bash` subcall nested in a `batch` row (six
  column indent, under its own subcall line), and a bash subcall still running
  in the live batch progress card. The nushell MCP evaluator gets the same
  treatment: `mcp__nushell__evaluate` rows and batch subcalls render the full
  pipeline carried in the tool's `input` argument.

Only bash and the nushell evaluator get the full-command rendering; other
tools have no wrapped command to show. Bash is recognized by name in any
spelling that reaches the TUI unnormalized (`bash`, `Bash`, `functions.bash`,
`shell`, `shell_exec`), since `batch` subcall names bypass provider-side name
mapping.

### Execution time is upstream's

The fork once carried its own duration badge:
client-side timing in `hopsoft::tool_timing`, a stored `tool_duration_ms` flow, and a `format_execution_time` formatter.
Upstream master later shipped the same capability for every tool row, expansion on or off:
`RemoteDiff` times live remote calls, `RenderedMessage.tool_duration_ms` carries the stored value,
and `tool_usage_spans` renders it beside the token count (`400ms, 1 tok`).
Under the fork's drop-if-subsumed rule, the fork's timing was removed when the fork was rebased over that upstream
(2026-10-24).

## Examples

Off, a long bash row is collapsed to one line:

```
  bash  query the catalog                                  4.3s, 1.2k tok
```

On, the same row reads in full:

```
  bash  query the catalog                                  4.3s, 1.2k tok
    $ nu -c 'use ~/.config/nushell/modules/brain;
      brain search "caching policy" | to tsv | first 20'
```

Bash run inside `batch`, which is how agents issue most commands, expands the
same way under each subcall:

```
  ✓ batch · Gather context                                    1.5s, 2.1k tok
    ✓ bash · Check user config · 40 tok
      $ grep -n -A3 'tool_call' ~/.jcode/config.toml
    ✓ agentgrep · Find usages · 1.9k tok
```

A nushell evaluator call renders its pipeline the same way, top-level or
nested in `batch`:

```
  ✓ mcp__nushell__evaluate · Recent large logs                  900ms, 340 tok
    $ ls **/*.log | where size > 1mb | sort-by modified | last 5
```

## Limitations

- **Bash and nushell only for the wrapped command.** The full-command
  rendering keys off the bash tool name and the `mcp__nushell__evaluate` MCP
  alias. Other tools have no wrapped body.

## Diagnosis notes (2026-10-02)

The first cut of this feature looked broken in practice ("only summaries,
even with expansion on"). The top-level bash path worked, but agents rarely
call bash at top level: they batch it, and `batch` subcall rows went through
`render_batch_subcall_line`, which never consulted the flag. The live remote
`ToolDone` path also hard-coded `duration_secs: None`, so freshly finished
rows had no runtime either. A third cause only showed up when rendering a real
session through the real TUI: every display message has its tool input
compacted before it is stored (`compact_tool_input_for_display` in
`app/state_ui_storage.rs`), and that cut bash commands to 160 bytes. Under
expansion, long commands therefore rendered as a wrapped stub. With expansion
on, the fork now keeps up to 8 KiB of the command
(`app/hopsoft/tool_call_expansion.rs`). With it off, the upstream 160-byte
compaction is unchanged. Regression tests live in `ui_messages/hopsoft.rs`,
`app/hopsoft/`, and `app/tests/hopsoft_tool_call_expansion.rs` (which drives
the real remote event handler from `ToolStart` to `ToolDone`).

Verified by resuming a real recorded session in the built TUI (isolated
`JCODE_HOME` and `JCODE_RUNTIME_DIR`, in tmux): with expansion on, batch bash
subcalls showed their full multi-line commands and top-level rows showed
runtimes. With it off, the same session rendered the compact one-line rows
with no `$` bodies. Resume rebuilds rows from the full stored tool input, so
sessions recorded before this fix also show their full commands.

The nushell evaluator coverage was verified the same way (2026-10-06): a
crafted session with a top-level `mcp__nushell__evaluate` call and a batch
nesting an evaluator subcall resumed with expansion on, rendering the full
pipeline under each row with the duration badge (`4.3s` top-level, `0.9s` on
the batch), and the compact form with it off. A second pass resumed a real
recorded session containing a 1068-byte multiline evaluator call: the full
pipeline rendered wrapped under the row, every line preserved, with the
stored runtime as the badge (`18s`).

## Code

- Config field and default: `crates/jcode-config-types/src/display.rs`
- Setter: `Config::set_tool_call_expansion` in
  `crates/jcode-base/src/config/config_file.rs`
- Slash command: `handle_tool_call_expansion_command` in
  `crates/jcode-tui/src/tui/app/commands.rs`
- Render logic (command extraction for bash spellings and the nushell MCP evaluator, wrapped command) and its tests:
  `crates/jcode-tui/src/tui/ui_messages/hopsoft.rs`. The shared MCP tool-name
  constant lives beside the flag in `crates/jcode-tui/src/tui/ui_tools.rs`
  (`MCP_NUSHELL_EVALUATE`), since the renderer and the display-input
  compaction cannot see each other's modules.
- Render call sites: `render_tool_message` (top-level row and batch subcalls)
  in `crates/jcode-tui/src/tui/ui_messages.rs`, and
  `prepare_active_batch_progress` (live batch card) in
  `crates/jcode-tui/src/tui/ui_prepare.rs`
- Stored-command limit under expansion: `crates/jcode-tui/src/tui/app/hopsoft/tool_call_expansion.rs`
