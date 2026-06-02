use cli_memory_core::{models::MessageRole, ProviderKind};
use cli_memory_integrations::import_antigravity_cli;
use std::fs;

#[test]
fn antigravity_importer_extracts_markdown_artifacts() {
    let transcript = import_antigravity_cli(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/antigravity-cli/session-1"
    ))
    .expect("Antigravity CLI fixture should import");

    assert_eq!(transcript.provider, ProviderKind::AntigravityCli);
    assert_eq!(transcript.conversation_id, "session-1");
    assert_eq!(transcript.messages.len(), 3);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
    assert_eq!(transcript.messages[2].role, MessageRole::Assistant);
    assert!(transcript.messages[1]
        .content
        .contains("Summary (ARTIFACT_TYPE_OTHER):"));
}

#[test]
fn antigravity_importer_parses_transcript_jsonl() {
    let dir = tempfile::tempdir().expect("temporary directory should be created");
    let session_dir = dir.path().join("session-2");
    let logs_dir = session_dir.join(".system_generated/logs");
    fs::create_dir_all(&logs_dir).expect("Antigravity logs directory should be created");
    fs::write(
        logs_dir.join("transcript.jsonl"),
        concat!(
            "{\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>Build the API endpoint.</USER_REQUEST>\"}\n",
            "{\"type\":\"PLANNER_RESPONSE\",\"content\":\"I will create the API endpoint.\",\"tool_calls\":[{\"name\":\"run_command\",\"args\":{\"CommandLine\":\"cargo test -p api\"}}]}\n",
            "{\"type\":\"RUN_COMMAND\",\"content\":\"Permission granted\\nfile1.rs\\nfile2.rs\"}\n",
            "{\"type\":\"LIST_DIRECTORY\",\"content\":\"file1.rs\\nfile2.rs\"}\n",
            "{\"type\":\"VIEW_FILE\",\"content\":\"raw file contents\"}\n",
            "{\"type\":\"CONVERSATION_HISTORY\",\"content\":\"old turns\"}\n",
            "{\"type\":\"PLANNER_RESPONSE\",\"content\":\"The API endpoint is ready.\"}\n",
        ),
    )
    .expect("Antigravity transcript fixture should be written");

    let transcript = import_antigravity_cli(&session_dir)
        .expect("Antigravity CLI transcript fixture should import");

    assert_eq!(transcript.provider, ProviderKind::AntigravityCli);
    assert_eq!(transcript.conversation_id, "session-2");
    // Should have:
    // 1. USER_INPUT (extracted from XML tags)
    // 2. PLANNER_RESPONSE text
    // 3. run_command tool call
    // 4. PLANNER_RESPONSE text ("The API endpoint is ready.")
    // Should NOT have: CONVERSATION_HISTORY, LIST_DIRECTORY, VIEW_FILE, GENERIC
    assert_eq!(transcript.messages.len(), 4);

    // Find user message
    let user_msgs: Vec<_> = transcript
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .collect();
    assert!(!user_msgs.is_empty());
    assert_eq!(user_msgs[0].content, "Build the API endpoint.");

    // Find assistant messages
    let assistant_msgs: Vec<_> = transcript
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .collect();
    assert!(assistant_msgs.len() >= 2);
    assert_eq!(assistant_msgs[0].content, "I will create the API endpoint.");
    assert_eq!(assistant_msgs[1].content, "The API endpoint is ready.");

    // Find tool messages
    let tool_msgs: Vec<_> = transcript
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .collect();
    assert!(!tool_msgs.is_empty());
    // Should have the run_command tool call
    assert!(tool_msgs.iter().any(|m| m.content.contains("run_command")));

    // Should NOT contain raw command output, directory listings, or file contents.
    let all_content: String = transcript
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!all_content.contains("file1.rs"));
    assert!(!all_content.contains("Permission granted"));
}
