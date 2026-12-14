// HOPSOFT: `display.tool_call_expansion` through the real remote event
// handler. Drives ToolStart -> ToolInput -> ToolExec -> ToolDone the way a
// server-attached TUI receives them, then checks the stored transcript row
// and its rendered form.

fn hopsoft_drive_remote_batch_bash(app: &mut App, command: &str, exec_delay_ms: u64) {
    // Unique per call: the client-side timing map is process-wide, and tests
    // run in parallel.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let id = format!(
        "hopsoft_batch_{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let id = id.as_str();
    let mut remote = crate::tui::backend::RemoteConnection::dummy();
    let input = serde_json::json!({
        "intent": "Gather context",
        "tool_calls": [
            { "tool": "bash", "intent": "Run the long command", "command": command }
        ]
    })
    .to_string();
    app.handle_server_event(
        crate::protocol::ServerEvent::ToolStart {
            id: id.to_string(),
            name: "batch".to_string(),
        },
        &mut remote,
    );
    app.handle_server_event(
        crate::protocol::ServerEvent::ToolInput {
            id: None,
            delta: input,
        },
        &mut remote,
    );
    app.handle_server_event(
        crate::protocol::ServerEvent::ToolExec {
            id: id.to_string(),
            name: "batch".to_string(),
        },
        &mut remote,
    );
    std::thread::sleep(std::time::Duration::from_millis(exec_delay_ms));
    app.handle_server_event(
        crate::protocol::ServerEvent::ToolDone {
            id: id.to_string(),
            name: "batch".to_string(),
            output: "--- [1] bash ---\nok\n\nCompleted: 1 succeeded, 0 failed".to_string(),
            error: None,
        },
        &mut remote,
    );
}

#[test]
fn hopsoft_remote_batch_bash_row_keeps_full_command_and_live_duration() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    crate::tui::ui::tools_ui::tests_tool_call_expansion_override::set(true);

    // Longer than the 160-byte upstream compaction limit.
    let command = format!(
        "cd ~/.jcode/sessions && ls -t session_*.json | head -500 | while read f; do {} done; echo END_OF_COMMAND",
        "jq -c '.messages[]?' \"$f\"; ".repeat(8)
    );
    assert!(command.len() > 160);
    hopsoft_drive_remote_batch_bash(&mut app, &command, 120);

    let row = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "tool")
        .expect("tool row")
        .clone();
    let stored = row.tool_data.as_ref().unwrap().input["tool_calls"][0]["command"]
        .as_str()
        .unwrap()
        .to_string();
    let secs = row.duration_secs;

    let rendered: Vec<String> =
        crate::tui::ui::render_tool_message(&row, 120, crate::config::DiffDisplayMode::Off)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
    crate::tui::ui::tools_ui::tests_tool_call_expansion_override::set(false);

    assert_eq!(stored, command, "stored command must not be compacted");
    let secs = secs.expect("live duration recorded at ToolDone");
    assert!(secs >= 0.1, "duration reflects exec time: {secs}");
    let joined = rendered.join("\n");
    assert!(
        joined.contains("END_OF_COMMAND"),
        "full command rendered:\n{joined}"
    );
    assert!(rendered[0].contains('s'), "badge on batch row:\n{joined}");
}

#[test]
fn hopsoft_remote_batch_bash_row_stays_compact_when_expansion_off() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    crate::tui::ui::tools_ui::tests_tool_call_expansion_override::set(false);

    let command = format!("echo {} END_OF_COMMAND", "x".repeat(300));
    hopsoft_drive_remote_batch_bash(&mut app, &command, 0);

    let row = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "tool")
        .expect("tool row")
        .clone();
    let stored = row.tool_data.as_ref().unwrap().input["tool_calls"][0]["command"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        stored.len() <= 160,
        "upstream compaction preserved when off"
    );
    let rendered: Vec<String> =
        crate::tui::ui::render_tool_message(&row, 120, crate::config::DiffDisplayMode::Off)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
    assert!(
        !rendered.iter().any(|l| l.trim_start().starts_with("$ ")),
        "no expanded body when off: {rendered:?}"
    );
}

/// The nushell MCP evaluator (`nu --mcp`) gets the same live treatment as
/// bash: the full pipeline survives compaction into the stored row, renders
/// soft-wrapped under expansion, and the row carries the live duration.
#[test]
fn hopsoft_remote_mcp_nushell_row_keeps_full_pipeline_and_live_duration() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    crate::tui::ui::tools_ui::tests_tool_call_expansion_override::set(true);

    // Longer than the 160-byte upstream compaction limit.
    let pipeline = format!(
        "ls **/*.rs | where size > 1kb | {} get name | first 20",
        "sort-by modified | ".repeat(12)
    );
    assert!(pipeline.len() > 160);

    let id = "hopsoft_mcp_nushell_row";
    let mut remote = crate::tui::backend::RemoteConnection::dummy();
    let name = crate::tui::ui::tools_ui::MCP_NUSHELL_EVALUATE;
    let input = serde_json::json!({ "input": pipeline }).to_string();
    app.handle_server_event(
        crate::protocol::ServerEvent::ToolStart {
            id: id.to_string(),
            name: name.to_string(),
        },
        &mut remote,
    );
    app.handle_server_event(
        crate::protocol::ServerEvent::ToolInput { id: None, delta: input },
        &mut remote,
    );
    app.handle_server_event(
        crate::protocol::ServerEvent::ToolExec {
            id: id.to_string(),
            name: name.to_string(),
        },
        &mut remote,
    );
    std::thread::sleep(std::time::Duration::from_millis(120));
    app.handle_server_event(
        crate::protocol::ServerEvent::ToolDone {
            id: id.to_string(),
            name: name.to_string(),
            output: "rows".to_string(),
            error: None,
        },
        &mut remote,
    );

    let row = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "tool")
        .expect("tool row")
        .clone();
    let stored = row.tool_data.as_ref().unwrap().input["input"]
        .as_str()
        .unwrap()
        .to_string();
    let secs = row.duration_secs;

    let rendered: Vec<String> =
        crate::tui::ui::render_tool_message(&row, 120, crate::config::DiffDisplayMode::Off)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
    crate::tui::ui::tools_ui::tests_tool_call_expansion_override::set(false);

    assert_eq!(stored, pipeline, "stored pipeline must not be compacted");
    let secs = secs.expect("live duration recorded at ToolDone");
    assert!(secs >= 0.1, "duration reflects exec time: {secs}");
    let joined = rendered.join("\n");
    // The pipeline wraps across lines, so assert the head and the tail, both
    // of which survive a mid-pipeline line break.
    assert!(
        joined.contains("$ ls **/*.rs | where size > 1kb"),
        "full pipeline rendered:\n{joined}"
    );
    assert!(
        joined.contains("first 20"),
        "wrapped pipeline keeps its tail:\n{joined}"
    );
    assert!(rendered[0].contains('s'), "badge on the row:\n{joined}");
}
