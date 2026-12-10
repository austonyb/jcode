# Swarm prompt overlay

`swarm-prompt-overlay.md` files append extra guidance to the swarm prompt without
replacing the resolved base, so the built-in routing policy keeps tracking upstream.

Upstream `swarm-prompt.md` has replace semantics: project `./.jcode/swarm-prompt.md`,
then global `~/.jcode/swarm-prompt.md`, then the built-in default; first nonblank wins.
Overlays run after that resolution and always append, project first:

1. `./.jcode/swarm-prompt-overlay.md`
2. `~/.jcode/swarm-prompt-overlay.md`

Missing, empty, or whitespace-only overlays are skipped; content is trimmed and joined
to the base with one blank line.

Use the overlay for standing additions (for example the discipline/framework composition
contract from `~/.agents/`) and reach for `swarm-prompt.md` only when you intend to
replace the built-in routing guidance outright.

## Code

- Logic and tests: `crates/jcode-base/src/hopsoft/swarm_prompt_overlay.rs`
- Integration point: `crates/jcode-base/src/prompt.rs`, one marked `// HOPSOFT:` wrapper
  in `load_swarm_prompt`; the upstream body lives in `load_swarm_prompt_base`
- Help text: `crates/jcode-tui/src/tui/app/input_help.rs` (`/swarm-prompt` entry, marked)
