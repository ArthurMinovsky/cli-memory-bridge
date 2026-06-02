use cli_memory_core::{ProviderKind, models::MessageRole};
use cli_memory_integrations::import_zed;

#[test]
fn zed_importer_extracts_summary_and_messages() {
    let transcript = import_zed(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/zed/minimal-session.zed.json"
    ))
    .expect("Zed fixture should import");

    assert_eq!(transcript.provider, ProviderKind::Zed);
    assert_eq!(transcript.conversation_id, "zed-conv-1");
    assert_eq!(transcript.messages.len(), 3);
    assert_eq!(transcript.messages[0].role, MessageRole::System);
    assert_eq!(transcript.messages[1].role, MessageRole::User);
    assert_eq!(transcript.messages[2].role, MessageRole::Assistant);
}

#[test]
fn zed_importer_skips_summary_only_conversations() {
    let transcript = import_zed(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/zed/summary-only.zed.json"
    ))
    .expect("Zed summary-only fixture should parse");

    assert_eq!(transcript.provider, ProviderKind::Zed);
    assert_eq!(transcript.conversation_id, "zed-summary-only");
    assert!(transcript.messages.is_empty());
}

#[test]
fn zed_importer_filters_noise_and_extracts_tools() {
    let transcript = import_zed(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/zed/noisy-session.zed.json"
    ))
    .expect("Zed noisy fixture should import");

    assert_eq!(transcript.provider, ProviderKind::Zed);
    assert_eq!(transcript.conversation_id, "zed-noisy-1");
    // Should have: summary (System), user text, assistant text + tool_calls, assistant text
    // Should NOT have: system role message ("helpful coding assistant")
    // Expected:
    //   msg1: System "Summary: Fix login bug"
    //   msg2: User "Fix the login bug."
    //   msg3: Assistant "I'll look at the auth module."
    //   msg4: Tool "terminal: grep -r login src/"
    //   msg5: Tool "read_file: src/auth.rs"
    //   msg6: Assistant "The fix has been applied."

    assert_eq!(transcript.messages.len(), 6);
    assert_eq!(transcript.messages[0].role, MessageRole::System);
    assert!(transcript.messages[0].content.contains("Summary:"));
    assert_eq!(transcript.messages[1].role, MessageRole::User);
    assert_eq!(transcript.messages[1].content, "Fix the login bug.");
    assert_eq!(transcript.messages[2].role, MessageRole::Assistant);
    assert_eq!(
        transcript.messages[2].content,
        "I'll look at the auth module."
    );
    assert_eq!(transcript.messages[3].role, MessageRole::Tool);
    assert_eq!(
        transcript.messages[3].content,
        "terminal: grep -r login src/"
    );
    assert_eq!(transcript.messages[4].role, MessageRole::Tool);
    assert_eq!(transcript.messages[4].content, "read_file: src/auth.rs");
    assert_eq!(transcript.messages[5].role, MessageRole::Assistant);
    assert_eq!(transcript.messages[5].content, "The fix has been applied.");

    // System prompt should NOT be present
    let all_content: String = transcript
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!all_content.contains("helpful coding assistant"));
}
