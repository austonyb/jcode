//! HOPSOFT: tool-call-expansion render logic.
//!
//! The `display.tool_call_expansion` config flag makes tool rows render more
//! than the compact one-line summary: the full wrapped bash or nushell command.
//! Execution time is upstream's own duration badge. This module owns that pure
//! render logic so the fork feature
//! and its tests live together here, isolated from the shared `render_tool_message`
//! code path.

use super::*;

/// Indent for the command body under a top-level tool row (`  ✓ bash`).
pub(crate) const TOOL_ROW_COMMAND_INDENT: usize = 4;
/// Indent for the command body under a `batch` subcall row (`    ✓ bash`).
pub(crate) const BATCH_SUBCALL_COMMAND_INDENT: usize = 6;

/// The non-empty bash command a tool call will run, or `None` for any other
/// tool. Accepts the name spellings that reach the TUI unnormalized, notably
/// `batch` subcalls, which bypass provider-side name mapping (`Bash`,
/// `functions.bash`, `shell`).
fn bash_command(tc: &ToolCall) -> Option<&str> {
    let name = tc.name.strip_prefix("functions.").unwrap_or(&tc.name);
    let name = tools_ui::resolve_display_tool_name(name);
    let is_bash = name.eq_ignore_ascii_case("bash") || name == "shell";
    if !is_bash {
        return None;
    }
    tc.input
        .get("command")
        .and_then(|v| v.as_str())
        .filter(|command| !command.trim().is_empty())
}

/// The full command body expansion renders for a tool row, or `None` for a
/// tool with no command body to show. Covers bash (in any spelling) and the
/// nushell MCP evaluator, whose pipeline arrives in the `input` argument.
pub(crate) fn expanded_command(tc: &ToolCall) -> Option<&str> {
    if let Some(command) = bash_command(tc) {
        return Some(command);
    }
    if tc.name == tools_ui::MCP_NUSHELL_EVALUATE {
        return tc
            .input
            .get("input")
            .and_then(|v| v.as_str())
            .filter(|code| !code.trim().is_empty());
    }
    None
}

/// Render the full command body for a tool row, soft-wrapped across lines.
///
/// This replaces the compact middle-truncation behavior when
/// `display.tool_call_expansion` is on, so long commands read as-is instead of
/// being dropped or truncated to a single line. `indent` aligns the body under
/// its row: [`TOOL_ROW_COMMAND_INDENT`] or [`BATCH_SUBCALL_COMMAND_INDENT`].
pub(crate) fn render_expanded_command_lines(
    command: &str,
    row_width: usize,
    indent: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let detail_width = row_width.saturating_sub(indent).max(1);
    let full = format!("$ {}", command.trim());
    for wrapped in render_plaintext_lines(&full, detail_width) {
        let text = super::line_plain_text(&wrapped);
        let detail_line = Line::from(vec![
            Span::raw(" ".repeat(indent)),
            Span::styled(text, Style::default().fg(dim_color())),
        ]);
        lines.push(super::truncate_line_with_ellipsis_to_width(
            &detail_line,
            row_width,
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A long command soft-wraps across multiple lines rather than truncating.
    #[test]
    fn render_expanded_command_wraps_not_truncates() {
        let command = "cargo test --package jcode --lib some::long::test::path -- --nocapture";
        let lines = render_expanded_command_lines(command, 40, TOOL_ROW_COMMAND_INDENT);
        let rendered: Vec<String> = lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let joined = rendered.join("\n");

        assert!(joined.contains("cargo test"), "got: {joined}");
        assert!(joined.contains("--nocapture"), "tail preserved: {joined}");
        assert!(!joined.contains('…'), "wraps, not truncates: {joined}");
        assert!(lines.len() > 1, "wraps to multiple lines: {joined}");
    }

    fn plain_lines(lines: &[Line<'static>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    struct ExpansionGuard;
    impl ExpansionGuard {
        fn on() -> Self {
            tools_ui::tests_tool_call_expansion_override::set(true);
            Self
        }
    }
    impl Drop for ExpansionGuard {
        fn drop(&mut self) {
            tools_ui::tests_tool_call_expansion_override::set(false);
        }
    }

    /// A top-level bash row with an intent shows the full command beneath it.
    #[test]
    fn expansion_renders_full_command_for_top_level_bash_with_intent() {
        let _guard = ExpansionGuard::on();
        let msg = DisplayMessage {
            role: "tool".to_string(),
            content: "ok".to_string(),
            tool_calls: vec![],
            duration_secs: Some(4.3),
            title: None,
            tool_data: Some(ToolCall {
                id: "call_1".to_string(),
                name: "bash".to_string(),
                input: serde_json::json!({
                    "command": "git log --oneline -5 && git status --short",
                    "intent": "Recent commits"
                }),
                intent: Some("Recent commits".to_string()),
                thought_signature: None,
            }),
        };
        let rendered = plain_lines(&render_tool_message(
            &msg,
            100,
            crate::config::DiffDisplayMode::Off,
        ));
        let joined = rendered.join("\n");
        assert!(
            joined.contains("$ git log --oneline -5 && git status --short"),
            "{joined}"
        );
        assert!(rendered[0].contains("4.3s"), "{joined}");
    }

    /// A bash subcall nested in `batch` shows its full command beneath its
    /// subcall row. This was the gap: agents run most bash through `batch`, and
    /// subcall rows only ever rendered the intent summary.
    #[test]
    fn expansion_renders_full_command_for_batch_bash_subcalls() {
        let _guard = ExpansionGuard::on();
        let msg = DisplayMessage {
            role: "tool".to_string(),
            content: "--- [1] bash ---\nfirst\n\n--- [2] agentgrep ---\nhit\n\nCompleted: 2 succeeded, 0 failed".to_string(),
            tool_calls: vec![],
            duration_secs: Some(1.2),
            title: None,
            tool_data: Some(ToolCall {
                id: "call_batch".to_string(),
                name: "batch".to_string(),
                input: serde_json::json!({
                    "intent": "Gather context",
                    "tool_calls": [
                        {
                            "tool": "bash",
                            "intent": "Check user config",
                            "command": "grep -n -A3 'tool_call' ~/.jcode/config.toml; readlink -f ~/.local/bin/jcode"
                        },
                        {
                            "tool": "agentgrep",
                            "intent": "Find usages",
                            "query": "tool_call_expansion"
                        }
                    ]
                }),
                intent: Some("Gather context".to_string()),
                thought_signature: None,
            }),
        };
        let rendered = plain_lines(&render_tool_message(
            &msg,
            160,
            crate::config::DiffDisplayMode::Off,
        ));
        let joined = rendered.join("\n");
        assert!(
            joined.contains(
                "$ grep -n -A3 'tool_call' ~/.jcode/config.toml; readlink -f ~/.local/bin/jcode"
            ),
            "{joined}"
        );
        // Non-bash subcalls get no command body.
        assert_eq!(joined.matches("$ ").count(), 1, "{joined}");
        // The body sits under its own subcall row, not after the batch.
        let bash_row = rendered.iter().position(|l| l.contains("✓ bash")).unwrap();
        assert!(rendered[bash_row + 1].contains("$ grep"), "{joined}");
    }

    /// With expansion off, batch subcalls keep the compact one-line form.
    #[test]
    fn batch_bash_subcalls_stay_compact_when_expansion_off() {
        let msg = DisplayMessage {
            role: "tool".to_string(),
            content: "--- [1] bash ---\nfirst\n\nCompleted: 1 succeeded, 0 failed".to_string(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: Some(ToolCall {
                id: "call_batch".to_string(),
                name: "batch".to_string(),
                input: serde_json::json!({
                    "tool_calls": [
                        { "tool": "bash", "intent": "List", "command": "ls -la" }
                    ]
                }),
                intent: None,
                thought_signature: None,
            }),
        };
        let rendered = plain_lines(&render_tool_message(
            &msg,
            120,
            crate::config::DiffDisplayMode::Off,
        ));
        assert!(!rendered.join("\n").contains("$ ls"), "{rendered:?}");
    }

    /// Multiline commands (heredocs, `\` continuations) keep every line.
    #[test]
    fn expanded_command_keeps_every_line_of_a_multiline_command() {
        let command = "cat <<'EOF' > out.txt\nfirst line\nsecond line\nEOF\nwc -l out.txt";
        let rendered = plain_lines(&render_expanded_command_lines(
            command,
            80,
            TOOL_ROW_COMMAND_INDENT,
        ));
        let joined = rendered.join("\n");
        for part in [
            "$ cat <<'EOF'",
            "first line",
            "second line",
            "EOF",
            "wc -l out.txt",
        ] {
            assert!(joined.contains(part), "missing {part:?}:\n{joined}");
        }
        assert!(!joined.contains('…'), "no truncation:\n{joined}");
    }

    /// At a very narrow width every line stays within the row and the
    /// command's tail is still reachable (wrapped, not dropped).
    #[test]
    fn expanded_command_fits_narrow_rows_without_losing_the_tail() {
        let command = "git log --oneline --graph --decorate --all -- crates/jcode-tui END";
        for width in [12usize, 20, 33] {
            let rendered = plain_lines(&render_expanded_command_lines(
                command,
                width,
                BATCH_SUBCALL_COMMAND_INDENT,
            ));
            for line in &rendered {
                assert!(
                    unicode_width::UnicodeWidthStr::width(line.as_str()) <= width,
                    "width {width} overflow: {line:?}"
                );
            }
            assert!(
                rendered.join("").contains("END"),
                "width {width} lost the tail: {rendered:?}"
            );
        }
    }

    /// A failed bash subcall still shows its command, which is what you need
    /// to diagnose the failure.
    #[test]
    fn expansion_shows_command_for_failed_batch_subcall() {
        let _guard = ExpansionGuard::on();
        let msg = DisplayMessage {
            role: "tool".to_string(),
            content: "--- [1] bash ---\nError: exit code 2\n\n--- [2] bash ---\nok\n\nCompleted: 1 succeeded, 1 failed".to_string(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: Some(ToolCall {
                id: "b".to_string(),
                name: "batch".to_string(),
                input: serde_json::json!({
                    "tool_calls": [
                        { "tool": "Bash", "intent": "Fails", "command": "false && echo FAILED_CMD" },
                        { "tool": "bash", "intent": "Works", "command": "echo OK_CMD" }
                    ]
                }),
                intent: None,
                thought_signature: None,
            }),
        };
        let rendered = plain_lines(&render_tool_message(
            &msg,
            120,
            crate::config::DiffDisplayMode::Off,
        ));
        let joined = rendered.join("\n");
        // The subcall's name is displayed as written (`Bash`), not normalized.
        let failed_row = rendered
            .iter()
            .position(|l| l.contains("✗ Bash"))
            .expect(&joined);
        assert!(
            rendered[failed_row + 1].contains("$ false && echo FAILED_CMD"),
            "{joined}"
        );
        assert!(joined.contains("$ echo OK_CMD"), "{joined}");
    }

    /// Unnormalized subcall names (OAuth PascalCase, function namespaces)
    /// still count as bash.
    #[test]
    fn bash_command_accepts_unnormalized_bash_names() {
        for name in ["bash", "Bash", "functions.bash", "shell_exec", "shell"] {
            let tc = ToolCall {
                id: String::new(),
                name: name.to_string(),
                input: serde_json::json!({ "command": "echo hi" }),
                intent: None,
                thought_signature: None,
            };
            assert_eq!(bash_command(&tc), Some("echo hi"), "name={name}");
        }
        let read = ToolCall {
            id: String::new(),
            name: "read".to_string(),
            input: serde_json::json!({ "command": "echo hi" }),
            intent: None,
            thought_signature: None,
        };
        assert_eq!(bash_command(&read), None);
    }

    /// The nushell MCP evaluator (`nu --mcp`) carries the pipeline it runs in
    /// its `input` argument; that pipeline is an expandable command body.
    /// Other MCP tools have no command body, so they keep the bare row.
    #[test]
    fn expanded_command_covers_mcp_nushell_evaluate() {
        let eval = ToolCall {
            id: String::new(),
            name: tools_ui::MCP_NUSHELL_EVALUATE.to_string(),
            input: serde_json::json!({ "input": "ls | where size > 1mb" }),
            intent: None,
            thought_signature: None,
        };
        assert_eq!(expanded_command(&eval), Some("ls | where size > 1mb"));

        let mut blank = eval.clone();
        blank.input = serde_json::json!({ "input": "   " });
        assert_eq!(expanded_command(&blank), None);

        let mut other_mcp = eval.clone();
        other_mcp.name = "mcp__github__create_issue".to_string();
        other_mcp.input = serde_json::json!({ "input": "not a pipeline" });
        assert_eq!(expanded_command(&other_mcp), None);
    }

    /// A top-level nushell evaluator row with an intent shows the full
    /// pipeline beneath it, plus the duration badge on the row itself.
    #[test]
    fn expansion_renders_full_pipeline_for_mcp_nushell_evaluate() {
        let _guard = ExpansionGuard::on();
        let msg = DisplayMessage {
            role: "tool".to_string(),
            content: "true".to_string(),
            tool_calls: vec![],
            duration_secs: Some(0.4),
            title: None,
            tool_data: Some(ToolCall {
                id: "call_nu".to_string(),
                name: tools_ui::MCP_NUSHELL_EVALUATE.to_string(),
                input: serde_json::json!({
                    "input": "open ~/.jcode/config.toml | get display.tool_call_expansion"
                }),
                intent: Some("Read the flag".to_string()),
                thought_signature: None,
            }),
        };
        let rendered = plain_lines(&render_tool_message(
            &msg,
            100,
            crate::config::DiffDisplayMode::Off,
        ));
        let joined = rendered.join("\n");
        assert!(
            joined.contains("$ open ~/.jcode/config.toml | get display.tool_call_expansion"),
            "{joined}"
        );
        assert!(rendered[0].contains("400ms"), "{joined}");
    }

    /// A nushell evaluator subcall nested in `batch` shows its full pipeline
    /// beneath its own subcall row, same as a bash subcall.
    #[test]
    fn expansion_renders_full_pipeline_for_batch_mcp_subcall() {
        let _guard = ExpansionGuard::on();
        let msg = DisplayMessage {
            role: "tool".to_string(),
            content: "--- [1] mcp__nushell__evaluate ---\nrows\n\nCompleted: 1 succeeded, 0 failed"
                .to_string(),
            tool_calls: vec![],
            duration_secs: Some(0.9),
            title: None,
            tool_data: Some(ToolCall {
                id: "call_batch".to_string(),
                name: "batch".to_string(),
                input: serde_json::json!({
                    "tool_calls": [
                        {
                            "tool": "mcp__nushell__evaluate",
                            "intent": "Recent large logs",
                            "input": "ls **/*.log | where size > 1mb | sort-by modified | last 5"
                        }
                    ]
                }),
                intent: Some("Gather context".to_string()),
                thought_signature: None,
            }),
        };
        let rendered = plain_lines(&render_tool_message(
            &msg,
            120,
            crate::config::DiffDisplayMode::Off,
        ));
        let joined = rendered.join("\n");
        assert!(
            joined.contains("$ ls **/*.log | where size > 1mb | sort-by modified | last 5"),
            "{joined}"
        );
        // The body sits under its own subcall row, not after the batch row.
        let sub_row = rendered
            .iter()
            .position(|l| l.contains("✓ mcp__nushell__evaluate"))
            .expect(&joined);
        assert!(rendered[sub_row + 1].contains("$ ls **/*.log"), "{joined}");
    }
}
