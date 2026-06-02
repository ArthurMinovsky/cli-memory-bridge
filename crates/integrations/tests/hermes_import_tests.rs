use cli_memory_core::{ProviderKind, models::MessageRole};
use cli_memory_integrations::import_hermes;

#[test]
fn hermes_importer_extracts_jsonl_messages() {
    let transcript = import_hermes(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/hermes/minimal-session.jsonl"
    ))
    .expect("Hermes fixture should import");

    assert_eq!(transcript.provider, ProviderKind::Hermes);
    assert_eq!(transcript.conversation_id, "hermes-conv-1");
    assert_eq!(transcript.messages.len(), 2);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
}

#[test]
fn hermes_importer_filters_noise_and_extracts_tools() {
    let transcript = import_hermes(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/hermes/noisy-session.jsonl"
    ))
    .expect("Hermes noisy fixture should import");

    assert_eq!(transcript.provider, ProviderKind::Hermes);
    assert_eq!(transcript.conversation_id, "hermes-noisy-1");
    // Should have: user text, assistant text + tool_calls, assistant text
    // Should NOT have: system message, tool role results
    // Expected:
    //   msg1: User "Fix the login bug."
    //   msg2: Assistant "I'll investigate the login issue."
    //   msg3: Tool "bash: grep -r login src/"
    //   msg4: Tool "read_file: src/auth.rs"
    //   msg5: Assistant "The fix has been applied."

    assert_eq!(transcript.messages.len(), 5);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[0].content, "Fix the login bug.");
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
    assert_eq!(
        transcript.messages[1].content,
        "I'll investigate the login issue."
    );
    assert_eq!(transcript.messages[2].role, MessageRole::Tool);
    assert_eq!(transcript.messages[2].content, "bash: grep -r login src/");
    assert_eq!(transcript.messages[3].role, MessageRole::Tool);
    assert_eq!(transcript.messages[3].content, "read_file: src/auth.rs");
    assert_eq!(transcript.messages[4].role, MessageRole::Assistant);
    assert_eq!(transcript.messages[4].content, "The fix has been applied.");

    // System prompt should NOT be present
    let all_content: String = transcript
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!all_content.contains("helpful coding assistant"));
    // Tool results should NOT be present
    assert!(!all_content.contains("fn login()"));
}
