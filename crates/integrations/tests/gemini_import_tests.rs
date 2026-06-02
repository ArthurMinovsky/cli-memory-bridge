use cli_memory_core::{models::MessageRole, ProviderKind};
use cli_memory_integrations::import_gemini;

#[test]
fn gemini_importer_extracts_user_and_assistant_messages() {
    let transcript = import_gemini(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/gemini/minimal-session.json"
    ))
    .expect("Gemini fixture should import");

    assert_eq!(transcript.provider, ProviderKind::Gemini);
    assert_eq!(transcript.conversation_id, "gemini-conv-1");
    assert_eq!(transcript.messages.len(), 2);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
}

#[test]
fn gemini_json_importer_skips_system_entries() {
    let dir = tempfile::tempdir().expect("temporary directory should be created");
    let path = dir.path().join("entries-session.json");
    std::fs::write(
        &path,
        r#"{
          "sessionId": "gemini-entries",
          "entries": [
            {"role": "system", "content": "Use this hidden config."},
            {"role": "user", "content": "Explain the cache."},
            {"role": "assistant", "content": "The cache stores extracted messages."}
          ]
        }"#,
    )
    .expect("Gemini entries fixture should be written");

    let transcript = import_gemini(&path).expect("Gemini entries fixture should import");

    assert_eq!(transcript.conversation_id, "gemini-entries");
    assert_eq!(transcript.messages.len(), 2);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[0].content, "Explain the cache.");
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
    assert_eq!(
        transcript.messages[1].content,
        "The cache stores extracted messages."
    );
}

#[test]
fn gemini_jsonl_importer_skips_system_and_info_events() {
    let dir = tempfile::tempdir().expect("temporary directory should be created");
    let path = dir.path().join("events-session.jsonl");
    std::fs::write(
        &path,
        concat!(
            "{\"sessionId\":\"gemini-jsonl\",\"type\":\"system\",\"content\":\"hidden config\"}\n",
            "{\"sessionId\":\"gemini-jsonl\",\"type\":\"info\",\"content\":\"hook progress\"}\n",
            "{\"sessionId\":\"gemini-jsonl\",\"type\":\"user\",\"content\":\"Show the task.\"}\n",
            "{\"sessionId\":\"gemini-jsonl\",\"type\":\"assistant\",\"content\":\"Here is the task.\"}\n",
        ),
    )
    .expect("Gemini JSONL fixture should be written");

    let transcript = import_gemini(&path).expect("Gemini JSONL fixture should import");

    assert_eq!(transcript.conversation_id, "gemini-jsonl");
    assert_eq!(transcript.messages.len(), 2);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[0].content, "Show the task.");
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
    assert_eq!(transcript.messages[1].content, "Here is the task.");
}
