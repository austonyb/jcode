//! HOPSOFT: `jcode --hopsoft [FEATURE]` prints what the hopsoft fork adds.
//!
//! The text is `docs/hopsoft/`, embedded at build time, so the docs stay the
//! single source of truth. On a terminal a light pass renders the markdown
//! (bold headings, dim code fences, link targets dropped); piped output is the
//! raw markdown, so `jcode --hopsoft | glow -` and grepping both work.

use std::io::{self, IsTerminal, Write};

/// One fork feature: the `--hopsoft <slug>` name, a title, and its doc.
pub(crate) struct Feature {
    pub slug: &'static str,
    pub title: &'static str,
    pub doc_path: &'static str,
    pub doc: &'static str,
}

macro_rules! feature {
    ($slug:literal, $title:literal, $path:literal) => {
        Feature {
            slug: $slug,
            title: $title,
            doc_path: $path,
            doc: include_str!(concat!("../../docs/hopsoft/", $path)),
        }
    };
}

/// Every user-facing fork feature, in the README's order. The coverage test
/// fails when a doc linked from `docs/hopsoft/README.md` is missing here.
pub(crate) const FEATURES: &[Feature] = &[
    feature!(
        "file-picker",
        "File picker (Ctrl+O)",
        "file-picker/README.md"
    ),
    feature!("pre-send", "pre_send rewrite hook", "pre-send-hook.md"),
    feature!(
        "swarm-prompt-overlay",
        "Swarm prompt overlay",
        "swarm-prompt-overlay.md"
    ),
    feature!(
        "gateway-routing",
        "Gateway profile routing",
        "gateway-profile-routing.md"
    ),
    feature!(
        "profile-catalog",
        "Profile catalog search",
        "profile-catalog-search.md"
    ),
    feature!(
        "tool-call-expansion",
        "Tool call expansion",
        "tool-call-expansion.md"
    ),
    feature!(
        "nested-swarm",
        "Nested swarm spawning and waiting status",
        "nested-swarm.md"
    ),
    feature!(
        "project-models",
        "Project model policy",
        "project-models.md"
    ),
    feature!(
        "clear-mcp",
        "/clear MCP isolation",
        "clear-mcp-isolation.md"
    ),
    feature!(
        "session-affinity",
        "Fireworks session affinity",
        "session-affinity.md"
    ),
];

const README: &str = include_str!("../../docs/hopsoft/README.md");
const FORK: &str = include_str!("../../docs/hopsoft/fork.md");

/// Everything the fork adds that a user can type, set, or press.
const REFERENCE: &str = r#"## Reference

### Command line

- `jcode --hopsoft` prints this overview.
- `jcode --hopsoft <feature>` prints one feature's full doc.
- `jcode --hopsoft fork` prints the fork maintenance guide.
- `scripts/hopsoft install` builds and installs the fork; `scripts/hopsoft --help` lists options.

### Keys and slash commands

- `Ctrl+O` toggles the file picker (remote mode). `Ctrl+T` stays upstream's queue-mode toggle.
- `/tool-call-expansion [on|off|show]` toggles full tool-row commands and saves the default.

### Config keys (`~/.jcode/config.toml`)

- `[agents] swarm_max_spawn_depth = 1`: deepest spawn-tree level (0 disables, clamped to 2).
- `[hooks] pre_send = "<command>"`: rewrite or gate each outgoing user message.
- `[hooks] pre_send_timeout_ms = 5000`: fail-open timeout for `pre_send`.
- `[display] tool_call_expansion = false`: render full bash and nushell commands on tool rows.
- `[providers.<name>] session_affinity_header = "x-session-affinity"`: per-session cache affinity (`""` opts out).
- `[providers.<name>] session_affinity_body_field = "prompt_cache_key"`: the same session id as a body field (DeepInfra).
- `[agents] swarm_model_allowlist` entries accept `*` and `prefix*` patterns.

### Environment

- `JCODE_SWARM_MAX_SPAWN_DEPTH` overrides `agents.swarm_max_spawn_depth`.
- `JCODE_HOOK_PRE_SEND` overrides `hooks.pre_send` (empty disables it).
- `JCODE_HOOK_PRE_SEND_TIMEOUT_MS` overrides `hooks.pre_send_timeout_ms`.

### Files

- `.ai.models.toml` `[jcode]` (project, then parents, then global): `primary`, `background`, `swarm`.
- `./.jcode/swarm-prompt-overlay.md` and `~/.jcode/swarm-prompt-overlay.md`: appended to the swarm prompt.
"#;

/// Entry point for `--hopsoft`. `None` (bare flag) prints the overview.
pub(crate) fn run(topic: Option<&str>) -> anyhow::Result<()> {
    let text = match topic {
        None | Some("" | "all" | "overview") => overview(),
        Some(slug) => match topic_doc(slug) {
            Some(doc) => doc.to_string(),
            None => {
                eprintln!("Unknown hopsoft feature `{slug}`.\n\n{}", topics());
                std::process::exit(2);
            }
        },
    };
    let rendered = if io::stdout().is_terminal() && color_allowed() {
        render_terminal(&text)
    } else {
        text
    };
    let mut out = io::stdout().lock();
    // A closed pipe (`| head`) is not an error worth reporting.
    let _ = out.write_all(rendered.as_bytes());
    let _ = out.flush();
    Ok(())
}

fn topic_doc(slug: &str) -> Option<&'static str> {
    if slug == "fork" {
        return Some(FORK);
    }
    FEATURES.iter().find(|f| f.slug == slug).map(|f| f.doc)
}

fn topics() -> String {
    let width = FEATURES.iter().map(|f| f.slug.len()).max().unwrap_or(0);
    let mut s = String::from("Features (jcode --hopsoft <feature>):\n");
    for f in FEATURES {
        s.push_str(&format!("  {:width$}  {}\n", f.slug, f.title));
    }
    s.push_str(&format!(
        "  {:width$}  {}\n",
        "fork", "Fork maintenance guide"
    ));
    s
}

/// The README table's "What it adds" cell for a feature's doc.
fn readme_summary(doc_path: &str) -> Option<&'static str> {
    let link = format!("]({doc_path})");
    README
        .lines()
        .find(|line| line.starts_with('|') && line.contains(&link))
        .and_then(|row| row.trim().trim_matches('|').rsplit('|').next())
        .map(str::trim)
}

fn overview() -> String {
    // The README's intro, then the features keyed by their `--hopsoft` names
    // (the README table's file links mean nothing in a terminal), then the
    // reference of everything a user can type, set, or press.
    let intro = README
        .split("\n## Features")
        .next()
        .unwrap_or(README)
        .trim_end();
    let mut features =
        String::from("## Features\n\nRun `jcode --hopsoft <feature>` for the full doc.\n\n");
    for f in FEATURES {
        features.push_str(&format!("- `{}` **{}**", f.slug, f.title));
        if let Some(summary) = readme_summary(f.doc_path) {
            features.push_str(&format!(": {summary}"));
        }
        features.push('\n');
    }
    features.push_str(
        "- `fork` **Fork maintenance**: the isolation rule, syncing upstream, adding a feature\n",
    );
    format!("{intro}\n\n{features}\n{REFERENCE}")
}

fn color_allowed() -> bool {
    std::env::var_os("NO_COLOR").is_none() && std::env::var_os("JCODE_NO_COLOR").is_none()
}

const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const CYAN: &str = "\x1b[36m";
const UNDERLINE: &str = "\x1b[4m";
const RESET: &str = "\x1b[0m";

/// A light markdown pass for terminals: headings bold, fenced code dim and
/// indented, inline code cyan, `**bold**` bold, link targets dropped, and
/// table separator rows removed. It never reflows text.
fn render_terminal(md: &str) -> String {
    let mut out = String::with_capacity(md.len() + md.len() / 8);
    let mut in_fence = false;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            out.push_str(&format!("    {DIM}{line}{RESET}\n"));
            continue;
        }
        let hashes = line.chars().take_while(|c| *c == '#').count();
        if hashes > 0 && line[hashes..].starts_with(' ') {
            let style = if hashes == 1 {
                format!("{BOLD}{UNDERLINE}")
            } else {
                BOLD.to_string()
            };
            let title = inline(line[hashes + 1..].trim(), &style);
            out.push_str(&format!("{style}{title}{RESET}\n"));
            continue;
        }
        if is_table_separator(line) {
            continue;
        }
        out.push_str(&inline(line, ""));
        out.push('\n');
    }
    out
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// Inline spans: `code`, **bold**, and [text](target) -> text. `outer` is the
/// style in effect around the line (a heading's bold), re-applied after each
/// span's reset so a code span cannot end the heading's style early.
fn inline(line: &str, outer: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(c) = rest.chars().next() {
        if c == '`'
            && let Some(end) = rest[1..].find('`')
        {
            out.push_str(&format!("{CYAN}{}{RESET}{outer}", &rest[1..1 + end]));
            rest = &rest[end + 2..];
            continue;
        }
        if rest.starts_with("**")
            && let Some(end) = rest[2..].find("**")
        {
            let bold = format!("{outer}{BOLD}");
            out.push_str(&format!(
                "{BOLD}{}{RESET}{outer}",
                inline(&rest[2..2 + end], &bold)
            ));
            rest = &rest[end + 4..];
            continue;
        }
        if c == '['
            && let Some(close) = rest.find("](")
            && let Some(paren) = rest[close + 2..].find(')')
            && !rest[1..close].contains('[')
        {
            out.push_str(&inline(&rest[1..close], outer));
            rest = &rest[close + 2 + paren + 1..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `.md` the README links to under docs/hopsoft must be a feature
    /// here (fork.md is the maintenance topic), so a new feature doc cannot
    /// ship without `--hopsoft` help.
    #[test]
    fn every_readme_linked_doc_is_a_feature() {
        let linked: Vec<&str> = README
            .split("](")
            .skip(1)
            .filter_map(|s| s.split(')').next())
            .map(|target| target.split('#').next().unwrap_or(target))
            .filter(|target| target.ends_with(".md") && !target.contains("://"))
            .collect();
        assert!(!linked.is_empty());
        for target in linked {
            if target == "fork.md" {
                continue;
            }
            assert!(
                FEATURES.iter().any(|f| f.doc_path == target),
                "docs/hopsoft/README.md links {target}, but FEATURES has no entry for it"
            );
        }
    }

    #[test]
    fn every_feature_is_in_the_readme_table() {
        for f in FEATURES {
            assert!(
                README.contains(&format!("]({})", f.doc_path)),
                "{} is not linked from docs/hopsoft/README.md",
                f.doc_path
            );
            assert!(!f.doc.trim().is_empty(), "{} is empty", f.doc_path);
        }
    }

    /// The reference names every knob the fork adds; adding one to the
    /// code without listing it here fails this test.
    #[test]
    fn reference_lists_every_fork_config_key_and_env_var() {
        for needle in [
            "swarm_max_spawn_depth",
            "pre_send",
            "pre_send_timeout_ms",
            "tool_call_expansion",
            "session_affinity_header",
            "session_affinity_body_field",
            "swarm_model_allowlist",
            "JCODE_SWARM_MAX_SPAWN_DEPTH",
            "JCODE_HOOK_PRE_SEND",
            "JCODE_HOOK_PRE_SEND_TIMEOUT_MS",
            "Ctrl+O",
            "/tool-call-expansion",
            ".ai.models.toml",
            "swarm-prompt-overlay.md",
        ] {
            assert!(REFERENCE.contains(needle), "reference is missing {needle}");
        }
    }

    #[test]
    fn slugs_are_unique_and_resolve() {
        for (i, f) in FEATURES.iter().enumerate() {
            assert!(
                FEATURES[i + 1..].iter().all(|g| g.slug != f.slug),
                "{}",
                f.slug
            );
            assert_eq!(topic_doc(f.slug), Some(f.doc));
        }
        assert_eq!(topic_doc("fork"), Some(FORK));
        assert_eq!(topic_doc("nope"), None);
    }

    #[test]
    fn overview_lists_every_feature_with_its_readme_summary() {
        let text = overview();
        for f in FEATURES {
            let summary = readme_summary(f.doc_path)
                .unwrap_or_else(|| panic!("no README row for {}", f.doc_path));
            assert!(!summary.is_empty() && !summary.contains(".md"), "{summary}");
            assert!(text.contains(&format!("- `{}` **{}**: {summary}", f.slug, f.title)));
        }
        assert!(text.contains("## Reference"));
        assert!(
            !text.contains("| Feature |"),
            "the file-link table is replaced"
        );
        assert!(!text.contains("## Fork maintenance"));
    }

    #[test]
    fn terminal_pass_styles_without_losing_text() {
        let md = "# Title\n\nUse `jcode` and **bold** with [docs](a.md).\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n```toml\nkey = 1\n```\n";
        let out = render_terminal(md);
        assert!(out.contains(&format!("{BOLD}{UNDERLINE}Title{RESET}")));
        assert!(out.contains(&format!("{CYAN}jcode{RESET}")));
        assert!(out.contains(&format!("{BOLD}bold{RESET}")));
        assert!(out.contains("with docs."), "{out}");
        assert!(!out.contains("a.md"));
        assert!(!out.contains("|---|"));
        assert!(out.contains("| 1 | 2 |"));
        assert!(out.contains(&format!("    {DIM}key = 1{RESET}")));
        assert!(!out.contains("```"));
    }

    #[test]
    fn code_span_in_heading_keeps_the_heading_bold_after_it() {
        let out = render_terminal("## The `x` part\n");
        assert_eq!(out, format!("{BOLD}The {CYAN}x{RESET}{BOLD} part{RESET}\n"));
    }

    #[test]
    fn terminal_pass_leaves_unbalanced_markers_alone() {
        let out = render_terminal("a ` b ** c [d\n");
        assert_eq!(out, "a ` b ** c [d\n");
    }
}
