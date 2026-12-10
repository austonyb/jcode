//! HOPSOFT: `pre_send` rewrite hook — runs synchronously before each request
//! is sent to the LLM provider. It can send unchanged, block the request, or
//! rewrite the outgoing user message. Fork-only feature; see
//! `docs/hopsoft/pre-send-hook.md`.

use crate::hooks::{
    BLOCK_REASON_LIMIT, HookEvent, build_hook_process, hook_commands, truncate_bytes,
};

/// Outcome of the `pre_send` hook chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreSendDecision {
    /// Send the request unchanged.
    Allow,
    /// Abort the turn; `reason` is surfaced as the error.
    Block { reason: String },
    /// Replace the outgoing last user message text with `text`.
    ///
    /// The replacement applies to the provider request only. It is never
    /// written back to the session, so the stored transcript keeps what the
    /// user actually typed and a rewrite cannot accumulate across turns.
    Rewrite { text: String },
}

/// Maximum bytes accepted from a `pre_send` hook's stdout as replacement text.
/// A runaway hook should not be able to blow out the context window.
const REWRITE_OUTPUT_LIMIT: usize = 64 * 1024;

/// Run the `pre_send` hook chain before a request is sent to the LLM provider.
///
/// The hook receives `JCODE_HOOK_MESSAGE_COUNT`, `JCODE_HOOK_TURN_FIRST`
/// ("1" on the first provider request of a turn, else "0"), and the full
/// outgoing user message on **stdin**. Contract:
///
/// - exit 0: send unchanged
/// - exit 2: block; stderr becomes the turn error
/// - exit 10: rewrite; **stdout replaces the last user message text**
/// - anything else (other exits, timeout, spawn failure): fail open
///
/// With several commands configured, each sees the previous one's rewrite on
/// stdin, so rewriters compose. A block short-circuits the chain.
pub async fn run_pre_send_hook(
    session_id: &str,
    working_dir: Option<&str>,
    message_count: usize,
    last_user_text: &str,
    is_first_request_of_turn: bool,
) -> PreSendDecision {
    let command_lines = hook_commands("pre_send");
    if command_lines.is_empty() {
        return PreSendDecision::Allow;
    }

    let timeout_ms = crate::config::config().hooks.pre_send_timeout_ms;
    let mut current = last_user_text.to_string();
    let mut rewritten = false;

    for command_line in command_lines {
        let mut event = HookEvent::new("pre_send")
            .session_id(session_id)
            .field("MESSAGE_COUNT", message_count.to_string())
            .field(
                "TURN_FIRST",
                if is_first_request_of_turn { "1" } else { "0" },
            );
        if let Some(cwd) = working_dir {
            event = event.cwd(cwd);
        }

        match run_pre_send_command(&command_line, &event, &current, timeout_ms).await {
            PreSendDecision::Allow => {}
            PreSendDecision::Block { reason } => return PreSendDecision::Block { reason },
            PreSendDecision::Rewrite { text } => {
                current = text;
                rewritten = true;
            }
        }
    }

    if rewritten {
        PreSendDecision::Rewrite { text: current }
    } else {
        PreSendDecision::Allow
    }
}

async fn run_pre_send_command(
    command_line: &str,
    event: &HookEvent,
    stdin_payload: &str,
    timeout_ms: u64,
) -> PreSendDecision {
    let session_id = event.session_id.as_deref().unwrap_or("unknown");
    let std_cmd = match build_hook_process(command_line, event) {
        Ok(cmd) => cmd,
        Err(error) => {
            crate::logging::warn(&format!(
                "Hook 'pre_send' command '{command_line}' is invalid: {error} (allowing)"
            ));
            return PreSendDecision::Allow;
        }
    };

    let mut cmd = tokio::process::Command::from(std_cmd);
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            crate::logging::warn(&format!(
                "Hook 'pre_send' command '{command_line}' failed to start: {error} (allowing)"
            ));
            return PreSendDecision::Allow;
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        let _ = stdin.write_all(stdin_payload.as_bytes()).await;
        drop(stdin);
    }

    let timeout = std::time::Duration::from_millis(timeout_ms.max(1));
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            crate::logging::warn(&format!(
                "Hook 'pre_send' command '{command_line}' failed: {error} (allowing)"
            ));
            return PreSendDecision::Allow;
        }
        Err(_elapsed) => {
            crate::logging::warn(&format!(
                "Hook 'pre_send' command '{command_line}' timed out after {}ms (allowing)",
                timeout.as_millis()
            ));
            return PreSendDecision::Allow;
        }
    };

    match output.status.code() {
        Some(0) => PreSendDecision::Allow,
        Some(2) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = stderr.trim();
            let reason = if reason.is_empty() {
                "blocked by pre_send hook".to_string()
            } else {
                truncate_bytes(reason, BLOCK_REASON_LIMIT).to_string()
            };
            crate::logging::info(&format!(
                "Hook 'pre_send' blocked request for session {session_id}: {reason}"
            ));
            PreSendDecision::Block { reason }
        }
        Some(10) => {
            let text = String::from_utf8_lossy(&output.stdout);
            // An empty rewrite would silently delete the user's message, which
            // is never what a prepend/append hook means. Treat it as a no-op.
            if text.trim().is_empty() {
                crate::logging::warn(&format!(
                    "Hook 'pre_send' command '{command_line}' asked to rewrite but wrote nothing (allowing unchanged)"
                ));
                return PreSendDecision::Allow;
            }
            PreSendDecision::Rewrite {
                text: truncate_bytes(&text, REWRITE_OUTPUT_LIMIT).to_string(),
            }
        }
        other => {
            crate::logging::warn(&format!(
                "Hook 'pre_send' command '{command_line}' exited with {other:?} (expected 0=allow, 2=block, 10=rewrite; allowing)"
            ));
            PreSendDecision::Allow
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[cfg(unix)]
    fn write_executable_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod script");
        path
    }

    /// Test-only config helper for the `pre_send` gate env override.
    #[cfg(unix)]
    fn pre_send_test_config(hook: &str, timeout_ms: u64) -> impl Drop + use<> {
        struct EnvReset(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                for (key, previous) in self.0.drain(..) {
                    match previous {
                        Some(value) => crate::env::set_var(key, value),
                        None => crate::env::remove_var(key),
                    }
                }
            }
        }
        let reset = EnvReset(vec![
            (
                "JCODE_HOOK_PRE_SEND",
                std::env::var_os("JCODE_HOOK_PRE_SEND"),
            ),
            (
                "JCODE_HOOK_PRE_SEND_TIMEOUT_MS",
                std::env::var_os("JCODE_HOOK_PRE_SEND_TIMEOUT_MS"),
            ),
        ]);
        crate::env::set_var("JCODE_HOOK_PRE_SEND", hook);
        crate::env::set_var("JCODE_HOOK_PRE_SEND_TIMEOUT_MS", timeout_ms.to_string());
        reset
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pre_send_hook_allows_blocks_and_rewrites() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::TempDir::new().expect("temp dir");

        // Allowing hook: receives the raw message text on stdin, exits 0.
        let record = temp.path().join("pre-send-stdin.txt");
        let allow = write_executable_script(
            temp.path(),
            "allow.sh",
            &format!(
                "#!/bin/sh\ncat > {}\nexit 0\n",
                crate::terminal_launch::sh_escape(&record.to_string_lossy())
            ),
        );
        {
            let _env = pre_send_test_config(&allow.to_string_lossy(), 5000);
            let decision = run_pre_send_hook("ses_g", None, 7, "hello world", true).await;
            assert_eq!(decision, PreSendDecision::Allow);
            let recorded = std::fs::read_to_string(&record).expect("stdin should be recorded");
            assert_eq!(recorded, "hello world");
        }

        // Rewriting hook: exit 10, stdout replaces the message text.
        let prepend = write_executable_script(
            temp.path(),
            "prepend.sh",
            "#!/bin/sh\nprintf 'NOTE: '\ncat\nexit 10\n",
        );
        {
            let _env = pre_send_test_config(&prepend.to_string_lossy(), 5000);
            let decision = run_pre_send_hook("ses_g", None, 2, "do the thing", true).await;
            assert_eq!(
                decision,
                PreSendDecision::Rewrite {
                    text: "NOTE: do the thing".to_string()
                }
            );
        }

        // A rewrite that writes nothing must not delete the message.
        let empty = write_executable_script(temp.path(), "empty.sh", "#!/bin/sh\nexit 10\n");
        {
            let _env = pre_send_test_config(&empty.to_string_lossy(), 5000);
            let decision = run_pre_send_hook("ses_g", None, 1, "keep me", true).await;
            assert_eq!(decision, PreSendDecision::Allow);
        }

        // Blocking hook: exits 2, stderr becomes the reason.
        let block = write_executable_script(
            temp.path(),
            "block.sh",
            "#!/bin/sh\necho 'blocked: content policy' >&2\nexit 2\n",
        );
        {
            let _env = pre_send_test_config(&block.to_string_lossy(), 5000);
            let decision = run_pre_send_hook("ses_g", None, 3, "sensitive", true).await;
            assert_eq!(
                decision,
                PreSendDecision::Block {
                    reason: "blocked: content policy".to_string()
                }
            );
        }

        // Fails open on timeout.
        let hang = write_executable_script(temp.path(), "hang.sh", "#!/bin/sh\nsleep 30\n");
        {
            let _env = pre_send_test_config(&hang.to_string_lossy(), 200);
            let decision = run_pre_send_hook("ses_g", None, 1, "x", true).await;
            assert_eq!(decision, PreSendDecision::Allow);
        }
    }

    /// Two rewriters chain: the second sees the first's output on stdin.
    #[cfg(unix)]
    #[tokio::test]
    async fn pre_send_rewrites_compose_across_commands() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::TempDir::new().expect("temp dir");
        let first = write_executable_script(
            temp.path(),
            "first.sh",
            "#!/bin/sh\nprintf 'A:'\ncat\nexit 10\n",
        );
        let second = write_executable_script(
            temp.path(),
            "second.sh",
            "#!/bin/sh\ncat\nprintf ':B'\nexit 10\n",
        );
        let commands = serde_json::to_string(&vec![
            first.to_string_lossy().into_owned(),
            second.to_string_lossy().into_owned(),
        ])
        .expect("serialize hook command array");
        let _env = pre_send_test_config(&commands, 5000);

        let decision = run_pre_send_hook("ses_chain", None, 1, "msg", true).await;

        assert_eq!(
            decision,
            PreSendDecision::Rewrite {
                text: "A:msg:B".to_string()
            }
        );
    }
}
