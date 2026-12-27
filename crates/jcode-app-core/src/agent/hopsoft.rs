//! HOPSOFT: `pre_send` hook wiring for Agent turn loops.
//!
//! Extracted from `turn_streaming_mpsc.rs` to keep the fork delta isolated.
//! Inherent `impl Agent` blocks may split across files within the crate, so
//! callers (`turn_loops.rs`, `turn_streaming_mpsc.rs`) need no changes.
//! The hook implementation itself lives in `jcode-base/src/hopsoft/pre_send.rs`.

use super::*;

impl Agent {
    /// Locate the last user-role message's final text block.
    ///
    /// Returns `(message_index, block_index, text)`. The `pre_send` rewrite
    /// targets the LAST text block rather than concatenating every block,
    /// because a user message carries images and a trailing text block, and a
    /// rewrite must replace exactly the block it was shown.
    pub(super) fn last_user_text_block(messages: &[Message]) -> Option<(usize, usize, String)> {
        let (message_index, message) = messages.iter().enumerate().rev().find(|(_, message)| {
            message.role == Role::User && !message.is_internal_system_reminder()
        })?;
        let (block_index, text) =
            message
                .content
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, block)| match block {
                    ContentBlock::Text { text, .. } => Some((index, text.clone())),
                    _ => None,
                })?;
        Some((message_index, block_index, text))
    }

    /// Whether the outgoing prompt is the opening request of a turn, used to set
    /// `JCODE_HOOK_TURN_FIRST` for the `pre_send` hook chain.
    ///
    /// The opening request of a turn is one whose newest *genuine* user message
    /// is a fresh prompt, not a tool-continuation. jcode threads an internal
    /// `<system-reminder>` (session context, injected memory, recovery notes) as
    /// user-role messages, and those are noise for this question: a turn that
    /// carries only a system-reminder and the user's prompt is still the opening
    /// request. So we scan newest-first, skip internal system-reminders, and
    /// decide on the first real user message we reach: a tool result means we are
    /// mid tool-round (not the opening request); plain text means we are.
    ///
    /// This is deliberately NOT `!messages_end_with_tool_result`: that helper
    /// treats *any* system-reminder anywhere as tool-continuation context, which
    /// is correct for the empty-response recovery path that also consumes it but
    /// wrong here, because the session-context system-reminder rides along on
    /// every request and would force `TURN_FIRST` to `0` on every genuine first
    /// turn (observed: a hook gated on `TURN_FIRST` never fired).
    pub(super) fn pre_send_is_first_request_of_turn(messages: &[Message]) -> bool {
        for message in messages.iter().rev() {
            if message.role != Role::User {
                continue;
            }
            if message.is_internal_system_reminder() {
                continue;
            }
            let has_tool_result = message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolResult { .. }));
            return !has_tool_result;
        }
        // No genuine user message at all (only system-reminders, or empty): treat
        // as the opening request so a first-turn injection is not suppressed.
        true
    }

    /// Run the `pre_send` hook chain and apply any rewrite to a local copy of
    /// the outgoing messages.
    ///
    /// Returns `Err` when a hook blocks. On rewrite this returns an owned
    /// `Vec<Message>` that the caller sends INSTEAD of its own slice; the
    /// session is deliberately untouched so the stored transcript keeps what
    /// the user actually typed and the injection cannot accumulate.
    pub(super) async fn apply_pre_send_hook(
        &self,
        send_messages: &[Message],
        is_first_request_of_turn: bool,
    ) -> Result<Option<Vec<Message>>> {
        if !crate::hooks::hook_configured("pre_send") {
            return Ok(None);
        }
        let Some((message_index, block_index, text)) = Self::last_user_text_block(send_messages)
        else {
            return Ok(None);
        };

        let decision = crate::hooks::run_pre_send_hook(
            &self.session.id,
            self.working_dir(),
            send_messages.len(),
            &text,
            is_first_request_of_turn,
        )
        .await;

        match decision {
            crate::hooks::PreSendDecision::Allow => Ok(None),
            crate::hooks::PreSendDecision::Block { reason } => {
                logging::info(&format!(
                    "pre_send hook blocked request for session {}: {reason}",
                    self.session.id
                ));
                Err(anyhow::anyhow!(
                    "Request blocked by pre_send hook: {reason}"
                ))
            }
            crate::hooks::PreSendDecision::Rewrite { text } => {
                let mut rewritten = send_messages.to_vec();
                if let Some(ContentBlock::Text { text: slot, .. }) = rewritten
                    .get_mut(message_index)
                    .and_then(|message| message.content.get_mut(block_index))
                {
                    *slot = text;
                }
                Ok(Some(rewritten))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_text(text: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }]
            .into(),
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    fn tool_result(id: &str, content: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: id.to_string(),
                content: content.to_string(),
                is_error: None,
            }]
            .into(),
            timestamp: None,
            tool_duration_ms: Some(1),
        }
    }

    #[test]
    fn pre_send_target_skips_trailing_internal_reminder() {
        let messages = vec![
            user_text("actual prompt"),
            user_text("<system-reminder>Relevant memory</system-reminder>"),
        ];
        assert_eq!(
            Agent::last_user_text_block(&messages),
            Some((0, 0, "actual prompt".to_string()))
        );
    }

    #[test]
    fn pre_send_target_ignores_only_internal_reminders() {
        assert!(
            Agent::last_user_text_block(&[user_text("<system-reminder>context</system-reminder>")])
                .is_none()
        );
    }

    // `pre_send` TURN_FIRST predicate. Unlike `messages_end_with_tool_result`,
    // an internal `<system-reminder>` riding on the prompt must not suppress the
    // opening request of a turn.
    #[test]
    fn pre_send_first_request_true_for_plain_first_prompt() {
        let messages = vec![user_text("add a --dry-run flag")];
        assert!(Agent::pre_send_is_first_request_of_turn(&messages));
    }

    #[test]
    fn pre_send_first_request_true_despite_leading_system_reminder() {
        // The session-context reminder jcode injects as message 0 must not flip
        // the opening request to a tool-continuation (the original bug).
        let messages = vec![
            user_text("<system-reminder>Session Context ...</system-reminder>"),
            user_text("test. are you working?"),
        ];
        assert!(Agent::pre_send_is_first_request_of_turn(&messages));
    }

    #[test]
    fn pre_send_first_request_false_mid_tool_round() {
        let messages = vec![
            user_text("do the thing"),
            tool_result("functions.read:0", "file contents"),
        ];
        assert!(!Agent::pre_send_is_first_request_of_turn(&messages));
    }

    #[test]
    fn pre_send_first_request_skips_trailing_memory_reminder_after_tool_result() {
        // Memory lands as a trailing system-reminder after tool results; the
        // newest genuine user message is still the tool result, so this remains
        // a tool-continuation, not an opening request.
        let messages = vec![
            user_text("do the thing"),
            tool_result("functions.read:0", "file contents"),
            user_text("<system-reminder>Relevant memory</system-reminder>"),
        ];
        assert!(!Agent::pre_send_is_first_request_of_turn(&messages));
    }

    #[test]
    fn pre_send_first_request_true_for_only_system_reminders() {
        let messages = vec![user_text("<system-reminder>context</system-reminder>")];
        assert!(Agent::pre_send_is_first_request_of_turn(&messages));
    }
}
