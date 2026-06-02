use std::{fs, path::Path};

use anyhow::{Context, Result};
use cli_memory_core::{
    models::{MessageRole, TranscriptMessage},
    ProviderKind,
};
use serde_json::Value;

use super::ImportedTranscript;

pub fn import_antigravity_cli(path: impl AsRef<Path>) -> Result<ImportedTranscript> {
    let path = path.as_ref();
    let conversation_id = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();

    let mut messages = Vec::new();
    let mut seen_texts = std::collections::BTreeSet::new();

    for name in ["task.md", "implementation_plan.md", "walkthrough.md"] {
        let candidate = path.join(name);
        if !candidate.exists() {
            continue;
        }

        push_artifact_message(&candidate, &mut messages, &mut seen_texts)?;
        push_artifact_summary(&candidate, &mut messages, &mut seen_texts)?;
    }

    // Parse transcript.jsonl if it exists
    let transcript_path = path.join(".system_generated/logs/transcript.jsonl");
    if transcript_path.exists() {
        import_transcript(&transcript_path, &mut messages, &mut seen_texts)?;
    }

    Ok(ImportedTranscript {
        provider: ProviderKind::AntigravityCli,
        conversation_id,
        messages,
    })
}

fn import_transcript(
    path: &Path,
    messages: &mut Vec<TranscriptMessage>,
    seen_texts: &mut std::collections::BTreeSet<String>,
) -> Result<()> {
    let content = fs::read_to_string(path).with_context(|| {
        format!(
            "failed to read Antigravity CLI transcript at {}",
            path.display()
        )
    })?;

    for raw_line in content.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }

        let line: Value = match serde_json::from_str(raw_line) {
            Ok(value) => value,
            Err(_) => continue,
        };

        let step_type = line.get("type").and_then(Value::as_str).unwrap_or_default();

        match step_type {
            "USER_INPUT" => {
                let content = line
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let text = extract_user_request(content);
                if !text.is_empty() && seen_texts.insert(text.clone()) {
                    messages.push(TranscriptMessage {
                        message_id: format!("msg-{}", messages.len() + 1),
                        role: MessageRole::User,
                        content: text,
                    });
                }
            }
            "PLANNER_RESPONSE" => {
                // Extract agent text reply
                if let Some(content) = line
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    if seen_texts.insert(content.to_owned()) {
                        messages.push(TranscriptMessage {
                            message_id: format!("msg-{}", messages.len() + 1),
                            role: MessageRole::Assistant,
                            content: content.to_owned(),
                        });
                    }
                }

                // Extract tool names from tool_calls
                if let Some(tool_calls) = line.get("tool_calls").and_then(Value::as_array) {
                    for call in tool_calls {
                        let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
                        if name.is_empty() {
                            continue;
                        }
                        let summary = summarize_antigravity_tool(name, call.get("args"));
                        let text = if summary.is_empty() {
                            name.to_owned()
                        } else {
                            format!("{name}: {summary}")
                        };
                        if seen_texts.insert(text.clone()) {
                            messages.push(TranscriptMessage {
                                message_id: format!("msg-{}", messages.len() + 1),
                                role: MessageRole::Tool,
                                content: text,
                            });
                        }
                    }
                }
            }
            "RUN_COMMAND" => {
                let command = line
                    .get("command")
                    .or_else(|| line.get("CommandLine"))
                    .and_then(Value::as_str)
                    .map(|text| text.trim_matches('"').trim())
                    .filter(|text| !text.is_empty());
                if let Some(command) = command {
                    let text = format!("run_command: {command}");
                    if seen_texts.insert(text.clone()) {
                        messages.push(TranscriptMessage {
                            message_id: format!("msg-{}", messages.len() + 1),
                            role: MessageRole::Tool,
                            content: text,
                        });
                    }
                }
            }
            _ => {
                // Skip: LIST_DIRECTORY, VIEW_FILE, CONVERSATION_HISTORY, GENERIC, etc.
            }
        }
    }

    Ok(())
}

fn extract_user_request(content: &str) -> String {
    // Extract text between <USER_REQUEST> tags if present
    if let Some(start) = content.find("<USER_REQUEST>") {
        let after_tag = &content[start + "<USER_REQUEST>".len()..];
        if let Some(end) = after_tag.find("</USER_REQUEST>") {
            return after_tag[..end].trim().to_owned();
        }
    }
    // Fallback: return the content as-is if no tags
    content.trim().to_owned()
}

fn summarize_antigravity_tool(name: &str, args: Option<&Value>) -> String {
    let Some(args) = args else {
        return String::new();
    };
    match name {
        "run_command" => args
            .get("CommandLine")
            .and_then(Value::as_str)
            .map(|s| s.trim_matches('"').to_owned())
            .unwrap_or_default(),
        "view_file" => args
            .get("AbsolutePath")
            .and_then(Value::as_str)
            .map(|s| s.trim_matches('"').to_owned())
            .unwrap_or_default(),
        "list_dir" => args
            .get("DirectoryPath")
            .and_then(Value::as_str)
            .map(|s| s.trim_matches('"').to_owned())
            .unwrap_or_default(),
        "grep_search" => args
            .get("Query")
            .and_then(Value::as_str)
            .map(|s| s.trim_matches('"').to_owned())
            .unwrap_or_default(),
        "replace_file_content" | "multi_replace_file_content" | "write_to_file" => args
            .get("TargetFile")
            .and_then(Value::as_str)
            .map(|s| s.trim_matches('"').to_owned())
            .unwrap_or_default(),
        "invoke_subagent" => "subagent".to_owned(),
        _ => String::new(),
    }
}

fn push_artifact_message(
    candidate: &Path,
    messages: &mut Vec<TranscriptMessage>,
    seen_texts: &mut std::collections::BTreeSet<String>,
) -> Result<()> {
    let content = fs::read_to_string(candidate).with_context(|| {
        format!(
            "failed to read Antigravity CLI artifact at {}",
            candidate.display()
        )
    })?;
    let text = content.trim();
    if text.is_empty() || !seen_texts.insert(text.to_owned()) {
        return Ok(());
    }

    let role = if candidate.file_name().and_then(|name| name.to_str()) == Some("task.md") {
        MessageRole::User
    } else {
        MessageRole::Assistant
    };
    messages.push(TranscriptMessage {
        message_id: format!("msg-{}", messages.len() + 1),
        role,
        content: text.to_owned(),
    });

    Ok(())
}

fn push_artifact_summary(
    candidate: &Path,
    messages: &mut Vec<TranscriptMessage>,
    seen_texts: &mut std::collections::BTreeSet<String>,
) -> Result<()> {
    let metadata = candidate.with_extension(format!(
        "{}.metadata.json",
        candidate
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
    ));
    if !metadata.exists() {
        return Ok(());
    }

    let content = fs::read_to_string(&metadata).with_context(|| {
        format!(
            "failed to read Antigravity CLI metadata at {}",
            metadata.display()
        )
    })?;
    let value: Value = serde_json::from_str(&content).with_context(|| {
        format!(
            "failed to parse Antigravity CLI metadata at {}",
            metadata.display()
        )
    })?;
    let Some(summary) = value
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    else {
        return Ok(());
    };

    let artifact_type = value
        .get("artifactType")
        .and_then(Value::as_str)
        .unwrap_or("ARTIFACT_TYPE_OTHER");
    let text = format!("Summary ({artifact_type}): {summary}");
    if !seen_texts.insert(text.clone()) {
        return Ok(());
    }

    messages.push(TranscriptMessage {
        message_id: format!("msg-{}", messages.len() + 1),
        role: MessageRole::Assistant,
        content: text,
    });
    Ok(())
}
