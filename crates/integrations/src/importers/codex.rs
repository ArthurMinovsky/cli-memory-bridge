use std::{fs, path::Path};

use anyhow::{Context, Result};
use cli_memory_core::{
    ProviderKind,
    models::{MessageRole, TranscriptMessage},
};
use serde_json::Value;

use super::{ImportedTranscript, message_role};

pub fn import_codex(path: impl AsRef<Path>) -> Result<ImportedTranscript> {
    let path = path.as_ref();
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read Codex transcript at {}", path.display()))?;

    let mut conversation_id = None;
    let mut messages = Vec::new();

    for raw_line in content.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }

        let line: Value = serde_json::from_str(raw_line)
            .with_context(|| format!("failed to parse Codex JSONL line in {}", path.display()))?;

        match line.get("type").and_then(Value::as_str) {
            Some("session_meta") => {
                conversation_id = line
                    .get("payload")
                    .and_then(|payload| payload.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(conversation_id);
            }
            Some("response_item") => {
                let payload = line
                    .get("payload")
                    .context("Codex response_item missing payload")?;
                match payload.get("type").and_then(Value::as_str) {
                    Some("message") => {
                        let Some(role) = payload.get("role").and_then(Value::as_str) else {
                            continue;
                        };
                        let Some(role) = message_role(role) else {
                            continue;
                        };

                        let text = payload
                            .get("content")
                            .and_then(Value::as_array)
                            .map(|content| extract_codex_text(content))
                            .unwrap_or_default();

                        if text.is_empty() {
                            continue;
                        }

                        if matches!(role, MessageRole::User | MessageRole::System)
                            && is_context_boilerplate(&text)
                        {
                            continue;
                        }

                        messages.push(TranscriptMessage {
                            message_id: format!("msg-{}", messages.len() + 1),
                            role,
                            content: text,
                        });
                    }
                    Some("function_call") => {
                        let name = payload
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        let summary = summarize_codex_tool(name, payload.get("arguments"));
                        if !summary.is_empty() {
                            messages.push(TranscriptMessage {
                                message_id: format!("msg-{}", messages.len() + 1),
                                role: MessageRole::Tool,
                                content: format!("{name}: {summary}"),
                            });
                        }
                    }
                    Some("custom_tool_call") => {
                        let name = payload
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        messages.push(TranscriptMessage {
                            message_id: format!("msg-{}", messages.len() + 1),
                            role: MessageRole::Tool,
                            content: name.to_owned(),
                        });
                    }
                    Some("web_search_call") => {
                        let query = payload
                            .get("action")
                            .and_then(|a| a.get("query"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if !query.is_empty() {
                            messages.push(TranscriptMessage {
                                message_id: format!("msg-{}", messages.len() + 1),
                                role: MessageRole::Tool,
                                content: format!("web_search: {query}"),
                            });
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    Ok(ImportedTranscript {
        provider: ProviderKind::Codex,
        conversation_id: conversation_id.unwrap_or_else(|| path_stem(path)),
        messages,
    })
}

fn extract_codex_text(content: &[Value]) -> String {
    content
        .iter()
        .filter_map(|block| match block.get("type").and_then(Value::as_str) {
            Some("input_text") | Some("output_text") => {
                block.get("text").and_then(Value::as_str).map(str::trim)
            }
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn summarize_codex_tool(name: &str, arguments: Option<&Value>) -> String {
    let Some(arguments) = arguments else {
        return String::new();
    };
    // Codex function_call arguments are a JSON string, not a parsed object
    let args_str = arguments.as_str().unwrap_or_default();
    let parsed: Result<Value, _> = serde_json::from_str(args_str);
    let parsed = match parsed {
        Ok(value) => value,
        Err(_) => return String::new(),
    };

    match name {
        "exec_command" => {
            let command = parsed
                .get("cmd")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if is_noise_tool_content(&command) {
                String::new()
            } else {
                command
            }
        }
        "apply_patch" => name.to_owned(),
        "write_stdin" => String::new(),
        "send_input" => name.to_owned(),
        "spawn_agent" | "wait_agent" | "close_agent" => {
            let id = parsed
                .get("agent_id")
                .or_else(|| parsed.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if id.is_empty() {
                name.to_owned()
            } else {
                format!("{name}({id})")
            }
        }
        "update_plan" => {
            let title = parsed
                .get("title")
                .or_else(|| parsed.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if title.is_empty() {
                name.to_owned()
            } else {
                format!("plan: {title}")
            }
        }
        _ => parsed
            .get("query")
            .or_else(|| parsed.get("url"))
            .or_else(|| parsed.get("cmd"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    }
}

fn is_context_boilerplate(content: &str) -> bool {
    let normalized = content.trim_start();
    normalized.starts_with("# AGENTS.md instructions")
        || normalized.starts_with("AGENTS.md instructions")
        || normalized.starts_with("<environment_context>")
        || (normalized.contains("<INSTRUCTIONS>")
            && normalized.contains("</INSTRUCTIONS>")
            && normalized.contains("<environment_context>"))
}

fn is_noise_tool_content(content: &str) -> bool {
    let normalized = content.trim().to_lowercase();
    normalized == "write_stdin"
        || normalized.starts_with("write_stdin:")
        || is_skill_file_read(&normalized)
}

fn is_skill_file_read(normalized: &str) -> bool {
    normalized.contains("skill.md")
        && (normalized.contains("/skills/")
            || normalized.contains(".agents/skills")
            || normalized.contains(".codex/skills")
            || normalized.contains(".claude/skills"))
}

fn path_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_owned()
}
