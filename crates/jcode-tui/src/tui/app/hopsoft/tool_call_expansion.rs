//! HOPSOFT: storage-side support for `display.tool_call_expansion`.
//!
//! Display messages have their tool input compacted before they are kept in
//! the transcript (`compact_tool_input_for_display`), and that compaction cut
//! bash commands to 160 bytes and dropped the nushell MCP evaluator's
//! pipeline (`mcp__nushell__evaluate`'s `input` argument) outright. That suits
//! the compact one-line summary, but under expansion the renderer shows the
//! whole command, so a long command rendered as a truncated stub (or nothing).
//! This keeps much more of it when expansion is on, with a ceiling so a
//! pathological heredoc cannot bloat the transcript.

/// Bytes of a bash command kept in a display message when expansion is off.
/// Matches the upstream compaction limit, which the one-line summary needs.
const COMPACT_LIMIT: usize = 160;

/// Bytes kept when expansion is on. Large enough for any realistic command
/// line, small enough that thousands of tool rows stay cheap.
const EXPANDED_LIMIT: usize = 8 * 1024;

/// How many bytes of a bash command a stored display message keeps.
pub(crate) fn stored_bash_command_limit() -> usize {
    if crate::tui::ui::tools_ui::show_tool_call_expansion() {
        EXPANDED_LIMIT
    } else {
        COMPACT_LIMIT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::ui::tools_ui::tests_tool_call_expansion_override as expansion;

    #[test]
    fn limit_follows_expansion_flag() {
        expansion::set(false);
        assert_eq!(stored_bash_command_limit(), COMPACT_LIMIT);
        expansion::set(true);
        assert_eq!(stored_bash_command_limit(), EXPANDED_LIMIT);
        expansion::set(false);
    }

    /// The real regression: a long batch bash subcall survived compaction
    /// only as its first 160 bytes, so the expanded row showed a stub.
    #[test]
    fn compaction_keeps_long_batch_bash_command_under_expansion() {
        let long = format!(
            "cd ~/.jcode/sessions && {}",
            "jq -c '.messages[]' | ".repeat(20)
        );
        assert!(long.len() > COMPACT_LIMIT);
        let mut message = crate::tui::DisplayMessage {
            role: "tool".to_string(),
            content: "--- [1] bash ---\nok\n\nCompleted: 1 succeeded, 0 failed".to_string(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: Some(crate::message::ToolCall {
                id: "b".to_string(),
                name: "batch".to_string(),
                input: serde_json::json!({
                    "tool_calls": [{ "tool": "bash", "intent": "x", "command": long }]
                }),
                intent: None,
                thought_signature: None,
            }),
        };

        expansion::set(true);
        let mut expanded = message.clone();
        crate::tui::app::state_ui_storage::compact_display_message_tool_data(&mut expanded);
        expansion::set(false);
        crate::tui::app::state_ui_storage::compact_display_message_tool_data(&mut message);

        let command = |m: &crate::tui::DisplayMessage| {
            m.tool_data.as_ref().unwrap().input["tool_calls"][0]["command"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(
            command(&expanded),
            long,
            "expansion keeps the whole command"
        );
        assert!(
            command(&message).len() <= COMPACT_LIMIT,
            "off stays compact"
        );
    }

    /// The nushell MCP evaluator (`nu --mcp`) carries its pipeline in `input`,
    /// which the generic compaction arm dropped outright. It now gets the same
    /// expansion-aware retention as a bash command.
    #[test]
    fn compaction_keeps_mcp_nushell_pipeline_under_expansion() {
        let long = format!("open data.json | {}", "where size > 1mb | ".repeat(20));
        assert!(long.len() > COMPACT_LIMIT);
        let make = || crate::tui::DisplayMessage {
            role: "tool".to_string(),
            content: "ok".to_string(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: Some(crate::message::ToolCall {
                id: "m".to_string(),
                name: "mcp__nushell__evaluate".to_string(),
                input: serde_json::json!({ "input": long }),
                intent: None,
                thought_signature: None,
            }),
        };
        let mut expanded = make();
        let mut compact = make();

        expansion::set(true);
        crate::tui::app::state_ui_storage::compact_display_message_tool_data(&mut expanded);
        expansion::set(false);
        crate::tui::app::state_ui_storage::compact_display_message_tool_data(&mut compact);

        let pipeline = |m: &crate::tui::DisplayMessage| {
            m.tool_data.as_ref().unwrap().input["input"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(
            pipeline(&expanded),
            long,
            "expansion keeps the whole pipeline"
        );
        assert!(
            pipeline(&compact).len() <= COMPACT_LIMIT,
            "off stays compact"
        );

        // Messages are compacted at push time and again when display messages
        // are replaced for storage, so a second pass must be a no-op.
        let mut twice = expanded.clone();
        expansion::set(true);
        crate::tui::app::state_ui_storage::compact_display_message_tool_data(&mut twice);
        expansion::set(false);
        assert_eq!(pipeline(&twice), long, "second compaction pass is a no-op");
    }

    /// Same retention one level down: an evaluator call nested in `batch`
    /// compacts through the same per-subcall path.
    #[test]
    fn compaction_keeps_batch_nested_mcp_nushell_pipeline_under_expansion() {
        let long = format!("ls | {}", "where name =~ rs | ".repeat(20));
        assert!(long.len() > COMPACT_LIMIT);
        let mut message = crate::tui::DisplayMessage {
            role: "tool".to_string(),
            content: "--- [1] mcp__nushell__evaluate ---\nok\n\nCompleted: 1 succeeded, 0 failed"
                .to_string(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: Some(crate::message::ToolCall {
                id: "b".to_string(),
                name: "batch".to_string(),
                input: serde_json::json!({
                    "tool_calls": [
                        { "tool": "mcp__nushell__evaluate", "intent": "x", "input": long }
                    ]
                }),
                intent: None,
                thought_signature: None,
            }),
        };

        expansion::set(true);
        crate::tui::app::state_ui_storage::compact_display_message_tool_data(&mut message);
        expansion::set(false);

        let kept = message.tool_data.as_ref().unwrap().input["tool_calls"][0]["input"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(kept, long, "expansion keeps the nested pipeline");
    }

    /// Same retention for the canonical batch subcall shape, where the
    /// pipeline sits inside a nested `parameters` object rather than flat
    /// beside `tool`.
    #[test]
    fn compaction_keeps_canonical_shaped_mcp_nushell_subcall_under_expansion() {
        let long = format!("open x.toml | {}", "get key | ".repeat(30));
        assert!(long.len() > COMPACT_LIMIT);
        let mut message = crate::tui::DisplayMessage {
            role: "tool".to_string(),
            content: "--- [1] mcp__nushell__evaluate ---\nok\n\nCompleted: 1 succeeded, 0 failed"
                .to_string(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: Some(crate::message::ToolCall {
                id: "b".to_string(),
                name: "batch".to_string(),
                input: serde_json::json!({
                    "tool_calls": [
                        {
                            "tool": "mcp__nushell__evaluate",
                            "parameters": { "intent": "x", "input": long }
                        }
                    ]
                }),
                intent: None,
                thought_signature: None,
            }),
        };

        expansion::set(true);
        crate::tui::app::state_ui_storage::compact_display_message_tool_data(&mut message);
        expansion::set(false);

        let kept = message.tool_data.as_ref().unwrap().input["tool_calls"][0]["input"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(kept, long, "expansion keeps the canonical-shape pipeline");
    }
}
