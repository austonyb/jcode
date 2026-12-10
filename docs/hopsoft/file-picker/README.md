# File Picker (Ctrl+O)

A fuzzy file picker overlay for the TUI, modeled on Claude Code's `@path` file
references. Press Ctrl+O, type to filter, Enter inserts the selected file or
directory path at the prompt cursor.

## Usage

| Key | Action |
|---|---|
| Ctrl+O | Toggle the picker ("open"); yields to the model picker's own Ctrl+O while that picker is showing |
| (type) | Filter by fuzzy match |
| `Ctrl+J`/`Ctrl+K`, arrows | Move selection |
| PageUp/PageDown | Jump by 10 |
| Ctrl+U | Clear the query |
| Enter | Insert the file or directory path at cursor and close |
| Esc, Ctrl+C | Close without inserting |

## What it searches

In walk order:

- `~/.brain/{behaviors,disciplines,frameworks,knowledge}/` (user scope)
- `./.brain/{behaviors,disciplines,frameworks,knowledge}/` (project scope)
- `~/.agents/skills/`
- The session working directory (recursive)

Behaviors, disciplines, and frameworks moved from `~/.agents/` to `.brain/`, so
`~/.agents/{disciplines,frameworks}` are no longer searched.

Entries are files **and directories**. Directories render in light blue and
display and insert with a trailing `/` (for example
`~/.brain/disciplines/coordination-discipline/`), and each brain root is itself
selectable. User-scope (`~/...`) entries insert as absolute paths; workspace and
project-brain entries insert relative to the session working directory.

Hidden files and directories stay searchable (for example `.env` and
`.github/workflows/ci.yml`); only well-known machine-generated and VCS-internal
trees are pruned (`.git`, `node_modules`, `target`, and the rest of
`IGNORED_DIRS`). Capped at 20,000 entries (files plus directories). The scan
runs on first open and is cached for the session (reopening after an empty
result rescans).

Directories are deduplicated by their canonical (symlink-resolved) path, so a
directory symlink that resolves back into an already-visited tree is walked
and listed once instead of re-emitting the same entries as noise. A directory
is listed exactly when it is descended, so pruned trees and skipped aliases
never appear. Symlinked *files* are still collected, since the
`~/.agents/skills` tree links real files in.

Two rules keep the dedup from hiding the entries you actually want:

- **In-root aliases are skipped.** A directory symlink whose target is inside
  the same walk root (a project's `.claude -> .agents` or `.opencode -> .agents`)
  is never followed, so the real `.agents/` always owns its files. Previously
  whichever name `read_dir` returned first claimed the tree; on APFS that was
  often `.opencode`, so project `.agents/` files showed only as
  `.opencode/...`. A link into a pruned tree (`latest -> build/out`) is still
  followed, since that is the only route to those files.
- **Brain and skills roots are walked first.** They are scanned before the
  workspace, so they claim their canonical trees (a workspace link into them is
  not duplicated) and a huge workspace such as `$HOME` cannot spend the whole
  20,000-entry budget before they are reached. A root an earlier root already
  claimed is skipped, so launching from `~` (where `./.brain` *is* `~/.brain`)
  lists each brain entry once, under `~/.brain/...`.

Every open resets the query, selection, and scroll, so each launch starts fresh
rather than resuming the previous session's filter.

## Architecture

All logic lives in `crates/jcode-tui/src/tui/app/hopsoft/`:

- `file_picker.rs`: `FilePickerState`, which owns scanning, filtering (via the
  `jcode_fuzzy` crate), key handling, and overlay rendering
- `app_ext.rs`: the `FilePickerExtension` trait on `App` for toggle, input
  routing, and render
- `mod.rs`: module root and re-exports

Integration points in shared files, each marked `// HOPSOFT:`:

| File | Integration |
|---|---|
| `app.rs` | `mod hopsoft;` and the `file_picker` field on `App` |
| `tui_lifecycle.rs` | field init in both `App` constructors |
| `remote/key_handling/key_events.rs` | Ctrl+O toggle; while visible the picker consumes all input |
| `run_shell.rs` | render call at the end of `draw_full` |

The render call is synchronous (`try_read` on the picker lock) because
`terminal.draw` closures cannot await. A contended lock skips the overlay for
one frame instead of blocking the draw loop. Selection insertion delegates to
the canonical `insert_input_text`, so picker insertions get undo state,
scroll-follow, and tab-completion reset for free.

## Limitations

- **Remote mode only.** The key handler lives in `remote/key_handling/key_events.rs`;
  local mode (`run_ambient_visible`) has no Ctrl+O binding.
- **Why not Ctrl+T.** The picker used Ctrl+T until 2026-11-05,
  when upstream claimed it for queue mode (with hotkey feedback and tests).
  Ctrl+O was free in normal input;
  upstream uses it only inside the model picker (save default).
- **No repaint during spinner-only frames.** While a turn streams, the
  single-cell spinner fast path skips full redraws. The static overlay needs no
  repaints; if artifacts appear, force `needs_redraw` while the picker is
  visible.
