use cli_memory_core::{ProviderKind, models::MessageRole};
use cli_memory_integrations::import_opencode;

#[test]
fn opencode_importer_extracts_messages() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/opencode/minimal-session.json"
    );

    let transcript = import_opencode(path).expect("OpenCode fixture should import");

    assert_eq!(transcript.provider, ProviderKind::OpenCode);
    assert_eq!(transcript.conversation_id, "opencode-conv-1");
    assert_eq!(transcript.messages.len(), 2);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
}

#[test]
fn opencode_importer_filters_noise_and_extracts_tools() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/opencode/noisy-session.json"
    );

    let transcript = import_opencode(path).expect("OpenCode noisy fixture should import");

    assert_eq!(transcript.provider, ProviderKind::OpenCode);
    assert_eq!(transcript.conversation_id, "opencode-noisy-1");
    // Should have: user text (x2), assistant text parts, tool-invocation parts
    // Should NOT have: system message, tool-result parts, source parts
    // Expected messages:
    //   msg1: user "Fix the login bug."
    //   msg2: assistant text "I'll investigate the login issue." (from parts)
    //   msg3: tool bash: grep -r login src/
    //   msg4: assistant text "Found the issue in auth.rs." (from parts)
    //   msg5: tool read: src/auth.rs
    //   msg6: tool edit: src/auth.rs
    //   msg7: user "Thanks, looks good!"

    assert!(transcript.messages.len() >= 5);

    // Check no system messages
    assert!(
        !transcript
            .messages
            .iter()
            .any(|m| m.content.contains("helpful coding assistant")),
        "System prompt should be filtered"
    );

    // Find user messages
    let user_msgs: Vec<_> = transcript
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .collect();
    assert_eq!(user_msgs.len(), 2);
    assert_eq!(user_msgs[0].content, "Fix the login bug.");
    assert_eq!(user_msgs[1].content, "Thanks, looks good!");

    // Find tool messages
    let tool_msgs: Vec<_> = transcript
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .collect();
    assert!(tool_msgs.len() >= 3);
    assert!(
        tool_msgs
            .iter()
            .any(|m| m.content.contains("bash: grep -r login src/"))
    );
    assert!(
        tool_msgs
            .iter()
            .any(|m| m.content.contains("read: src/auth.rs"))
    );
    assert!(
        tool_msgs
            .iter()
            .any(|m| m.content.contains("edit: src/auth.rs"))
    );

    // Should NOT contain raw tool results
    let all_content: String = transcript
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!all_content.contains("fn login()"));
    assert!(!all_content.contains("internal source reference"));
}
