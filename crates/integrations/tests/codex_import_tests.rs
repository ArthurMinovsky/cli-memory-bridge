use cli_memory_core::models::MessageRole;
use cli_memory_integrations::import_codex;
use std::fs;

#[test]
fn codex_importer_extracts_messages() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/codex/minimal-session.jsonl"
    );

    let transcript = import_codex(path).expect("Codex fixture should import");

    assert_eq!(transcript.provider.as_slug(), "codex");
    assert_eq!(
        transcript.conversation_id,
        "019e3c95-ac82-7402-bb65-f9bf46673f1f"
    );
    assert_eq!(transcript.messages.len(), 2);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[0].content, "How do I install this?");
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
    assert_eq!(transcript.messages[1].content, "Use uv pip install -e .");
}

#[test]
fn codex_importer_falls_back_to_file_stem_without_session_meta() {
    let dir = tempfile::tempdir().expect("temporary directory should be created");
    let path = dir.path().join("fallback-session.jsonl");
    fs::write(
        &path,
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Recovered.\"}]}}\n",
    )
    .expect("fixture should be written");

    let transcript = import_codex(&path).expect("Codex temp fixture should import");

    assert_eq!(transcript.conversation_id, "fallback-session");
    assert_eq!(transcript.messages.len(), 1);
    assert_eq!(transcript.messages[0].content, "Recovered.");
}

#[test]
fn codex_importer_filters_noise_and_extracts_tools() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/codex/noisy-session.jsonl"
    );

    let transcript = import_codex(path).expect("Codex noisy fixture should import");

    assert_eq!(transcript.conversation_id, "codex-noisy-1");
    // Should have: user message, assistant message, function_call tool, web_search tool, custom_tool_call
    // Should NOT have: event_msg, turn_context, developer message, reasoning, function_call_output, custom_tool_call_output
    assert_eq!(transcript.messages.len(), 5);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[0].content, "Build the feature.");
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
    assert_eq!(transcript.messages[1].content, "I will start building.");
    assert_eq!(transcript.messages[2].role, MessageRole::Tool);
    assert_eq!(
        transcript.messages[2].content,
        "exec_command: cat README.md"
    );
    assert_eq!(transcript.messages[3].role, MessageRole::Tool);
    assert_eq!(
        transcript.messages[3].content,
        "web_search: rust serde json parsing"
    );
    assert_eq!(transcript.messages[4].role, MessageRole::Tool);
    assert_eq!(transcript.messages[4].content, "apply_patch");
}

#[test]
fn codex_importer_filters_agents_boilerplate_skill_reads_and_write_stdin() {
    let dir = tempfile::tempdir().expect("temporary directory should be created");
    let path = dir.path().join("codex-filtered.jsonl");
    fs::write(
        &path,
        concat!(
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"codex-filtered-1\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"# AGENTS.md instructions for /Users/aminovsky\\n<INSTRUCTIONS>noise</INSTRUCTIONS>\\n<environment_context>noise</environment_context>\"}]}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Real prompt.\"}]}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Real reply.\"}]}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"write_stdin\",\"arguments\":\"{}\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"exec_command\",\"arguments\":\"{\\\"cmd\\\":\\\"cat /Users/aminovsky/.agents/skills/test-driven-development/SKILL.md\\\"}\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"exec_command\",\"arguments\":\"{\\\"cmd\\\":\\\"cargo test -p cli-memory-engine\\\"}\"}}\n"
        ),
    )
    .expect("fixture should be written");

    let transcript = import_codex(&path).expect("Codex temp fixture should import");

    assert_eq!(transcript.conversation_id, "codex-filtered-1");
    assert_eq!(transcript.messages.len(), 3);
    assert_eq!(transcript.messages[0].role, MessageRole::User);
    assert_eq!(transcript.messages[0].content, "Real prompt.");
    assert_eq!(transcript.messages[1].role, MessageRole::Assistant);
    assert_eq!(transcript.messages[1].content, "Real reply.");
    assert_eq!(transcript.messages[2].role, MessageRole::Tool);
    assert_eq!(
        transcript.messages[2].content,
        "exec_command: cargo test -p cli-memory-engine"
    );
}
