use std::{fs, path::Path};

use anyhow::{Context, Result};
use cli_memory_core::{
    ProviderKind,
    models::{MessageRole, TranscriptMessage},
};
use serde_json::Value;

use super::{ImportedTranscript, path_stem};

pub fn import_copilot(path: impl AsRef<Path>) -> Result<ImportedTranscript> {
    let path = path.as_ref();
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read Copilot transcript at {}", path.display()))?;

    let mut conversation_id = None;
    let mut messages = Vec::new();

    for raw_line in content.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }

        let line: Value = serde_json::from_str(raw_line)
            .with_context(|| format!("failed to parse Copilot JSONL line in {}", path.display()))?;

        match line.get("type").and_then(Value::as_str) {
            Some("session.start") => {
                conversation_id = line
                    .get("data")
                    .and_then(|value| value.get("sessionId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(conversation_id);
            }
            Some("user") => {
                if let Some(text) = extract_text(&line) {
                    messages.push(TranscriptMessage {
                        message_id: format!("msg-{}", messages.len() + 1),
                        role: MessageRole::User,
                        content: text,
                    });
                }
            }
            Some("user.message") => {
                if let Some(text) = extract_text(&line) {
                    messages.push(TranscriptMessage {
                        message_id: format!("msg-{}", messages.len() + 1),
                        role: MessageRole::User,
                        content: text,
                    });
                }
            }
            Some("assistant") | Some("gemini") | Some("agent.message") => {
                if let Some(text) = extract_text(&line) {
                    messages.push(TranscriptMessage {
                        message_id: format!("msg-{}", messages.len() + 1),
                        role: MessageRole::Assistant,
                        content: text,
                    });
                }
            }
            Some("assistant.message") => {
                if let Some(text) = extract_text(&line) {
                    if !text.is_empty() {
                        messages.push(TranscriptMessage {
                            message_id: format!("msg-{}", messages.len() + 1),
                            role: MessageRole::Assistant,
                            content: text,
                        });
                    }
                }
                // Extract tool names from toolRequests
                if let Some(tool_requests) = line
                    .get("data")
                    .and_then(|d| d.get("toolRequests"))
                    .and_then(Value::as_array)
                {
                    for req in tool_requests {
                        let name = req.get("name").and_then(Value::as_str).unwrap_or_default();
                        if name.is_empty() || name == "report_intent" {
                            continue;
                        }
                        let summary = summarize_copilot_tool(name, req);
                        messages.push(TranscriptMessage {
                            message_id: format!("msg-{}", messages.len() + 1),
                            role: MessageRole::Tool,
                            content: format!("{name}: {summary}"),
                        });
                    }
                }
            }
            Some("skill.invoked") => {
                let skill_name = line
                    .get("data")
                    .and_then(|d| d.get("skillName").or_else(|| d.get("name")))
                    .and_then(Value::as_str)
                    .unwrap_or("skill");
                messages.push(TranscriptMessage {
                    message_id: format!("msg-{}", messages.len() + 1),
                    role: MessageRole::Tool,
                    content: format!("skill: {skill_name}"),
                });
            }
            _ => {}
        }
    }

    Ok(ImportedTranscript {
        provider: ProviderKind::Copilot,
        conversation_id: conversation_id.unwrap_or_else(|| path_stem(path)),
        messages,
    })
}

fn extract_text(line: &Value) -> Option<String> {
    if let Some(text) = line
        .get("content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return Some(text.to_owned());
    }

    if let Some(text) = line
        .get("data")
        .and_then(|value| value.get("content"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return Some(text.to_owned());
    }

    if let Some(text) = line
        .get("data")
        .and_then(|value| value.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return Some(text.to_owned());
    }

    if let Some(items) = line
        .get("data")
        .and_then(|value| value.get("content"))
        .and_then(Value::as_array)
    {
        let text = items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str).map(str::trim))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !text.is_empty() {
            return Some(text);
        }
    }

    None
}

fn summarize_copilot_tool(name: &str, req: &Value) -> String {
    let args = req.get("arguments");
    match name {
        "bash" | "read_bash" => args
            .and_then(|a| a.get("command"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "view" => args
            .and_then(|a| a.get("path").or_else(|| a.get("file")))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "glob" => args
            .and_then(|a| a.get("pattern"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "rg" => args
            .and_then(|a| a.get("pattern").or_else(|| a.get("query")))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "apply_patch" => "patch".to_owned(),
        "skill" => args
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => args
            .and_then(|a| {
                a.get("query")
                    .or_else(|| a.get("command"))
                    .or_else(|| a.get("path"))
            })
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    }
}
